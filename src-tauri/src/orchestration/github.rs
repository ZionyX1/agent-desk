//! GitHub pull requests and the merge queue, through the official `gh` CLI.
//!
//! AgentDesk never reads or stores a GitHub token: every call runs the user's own `gh`, which
//! uses its own sign-in (`gh auth login`). Merging is a human click in AgentDesk, one PR at a
//! time (PARALLEL.md §5), and agents are blocked from running `gh pr merge` themselves.
//!
//! A PR is mergeable from AgentDesk only when it is not a draft, every CI check passed, and
//! GitHub reports no conflict. PRs whose task is `claude-required` (or carries one of its tags)
//! also need an explicit "I reviewed this" confirmation.

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::Mutex;

const GH_TIMEOUT: Duration = Duration::from_secs(60);
const PR_FIELDS: &str =
    "number,title,headRefName,headRefOid,baseRefName,isDraft,labels,mergeable,mergeStateStatus,statusCheckRollup,url";

/// Review-tier tags that require the human to merge (PARALLEL.md §6).
pub const HUMAN_MERGE_TAGS: &[&str] = &[
    "claude-required",
    "contract",
    "security",
    "save-data",
    "monetization",
    "networking",
    "architecture",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CiState {
    Success,
    Pending,
    Failure,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestInfo {
    pub number: u64,
    pub title: String,
    pub branch: String,
    pub base: String,
    pub task_id: Option<String>,
    pub url: String,
    pub labels: Vec<String>,
    pub is_draft: bool,
    pub mergeable: String,
    pub merge_state: String,
    pub ci: CiState,
    pub failing_checks: Vec<String>,
    pub needs_human_review: bool,
    pub ready_to_merge: bool,
    pub blockers: Vec<String>,
    /// Head commit of the PR branch (`headRefOid`).
    #[serde(default)]
    pub head_sha: String,
    /// Lane K only: "<reviewer> approved @<sha7>" when an independent review approved this head.
    #[serde(default)]
    pub independent_review: Option<String>,
}

fn s(v: &JsonValue, k: &str) -> String {
    v.get(k)
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string()
}

/// Summarizes `statusCheckRollup` (CheckRun + StatusContext entries).
pub fn summarize_checks(rollup: &JsonValue) -> (CiState, Vec<String>) {
    let Some(items) = rollup.as_array() else {
        return (CiState::None, Vec::new());
    };
    if items.is_empty() {
        return (CiState::None, Vec::new());
    }
    let mut failing = Vec::new();
    let mut pending = false;
    for it in items {
        let name = {
            let n = s(it, "name");
            if n.is_empty() {
                s(it, "context")
            } else {
                n
            }
        };
        let conclusion = s(it, "conclusion").to_ascii_uppercase();
        let status = s(it, "status").to_ascii_uppercase();
        let state = s(it, "state").to_ascii_uppercase();
        let failed = matches!(
            conclusion.as_str(),
            "FAILURE" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" | "STALE"
        ) || matches!(state.as_str(), "FAILURE" | "ERROR");
        if failed {
            failing.push(name);
            continue;
        }
        let is_check_run = !status.is_empty();
        if (is_check_run && status != "COMPLETED")
            || matches!(state.as_str(), "PENDING" | "EXPECTED")
        {
            pending = true;
        }
    }
    if !failing.is_empty() {
        (CiState::Failure, failing)
    } else if pending {
        (CiState::Pending, failing)
    } else {
        (CiState::Success, failing)
    }
}

fn task_id_in(s: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\b([TB]-\d{3,4})\b").expect("valid regex"));
    re.captures(s).map(|c| c[1].to_string())
}

/// Builds a `PullRequestInfo` from one `gh pr list/view --json` object.
/// `task_tiers` maps task id → its `Review tier` text from the task file.
pub fn parse_pull_request(v: &JsonValue, task_tiers: &HashMap<String, String>) -> PullRequestInfo {
    let branch = s(v, "headRefName");
    let title = s(v, "title");
    let labels: Vec<String> = v
        .get("labels")
        .and_then(|l| l.as_array())
        .map(|arr| {
            arr.iter()
                .map(|l| s(l, "name"))
                .filter(|n| !n.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let task_id = task_id_in(&branch).or_else(|| task_id_in(&title));
    let (ci, failing_checks) =
        summarize_checks(v.get("statusCheckRollup").unwrap_or(&JsonValue::Null));
    let is_draft = v.get("isDraft").and_then(|x| x.as_bool()).unwrap_or(false);
    let mergeable = s(v, "mergeable");
    let merge_state = s(v, "mergeStateStatus");

    let tier = task_id
        .as_ref()
        .and_then(|t| task_tiers.get(t))
        .map(|t| t.to_ascii_lowercase())
        .unwrap_or_default();
    let needs_human_review = labels
        .iter()
        .any(|l| HUMAN_MERGE_TAGS.contains(&l.to_ascii_lowercase().as_str()))
        || HUMAN_MERGE_TAGS.iter().any(|t| tier.contains(t));

    let mut blockers = Vec::new();
    if is_draft {
        blockers.push("draft PR".to_string());
    }
    match ci {
        CiState::Failure => blockers.push(format!("CI failed: {}", failing_checks.join(", "))),
        CiState::Pending => blockers.push("CI still running".to_string()),
        CiState::None => blockers.push("no CI checks reported (is T-007 merged?)".to_string()),
        CiState::Success => {}
    }
    match mergeable.as_str() {
        "MERGEABLE" => {}
        "CONFLICTING" => blockers.push("merge conflict: send back to the implementer".to_string()),
        _ => blockers.push("GitHub has not computed mergeability yet".to_string()),
    }
    if merge_state == "BEHIND" {
        blockers.push("branch is behind main: update the branch first".to_string());
    }
    if s(v, "baseRefName") != "main" && !s(v, "baseRefName").is_empty() {
        blockers.push(format!("targets `{}`, not main", s(v, "baseRefName")));
    }

    PullRequestInfo {
        number: v.get("number").and_then(|x| x.as_u64()).unwrap_or(0),
        title,
        branch,
        base: s(v, "baseRefName"),
        task_id,
        url: s(v, "url"),
        labels,
        is_draft,
        mergeable,
        merge_state,
        ci,
        failing_checks,
        needs_human_review,
        ready_to_merge: blockers.is_empty(),
        blockers,
        head_sha: s(v, "headRefOid"),
        independent_review: None,
    }
}

async fn run_gh(repo: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("gh");
    cmd.args(args)
        .current_dir(repo)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = tokio::time::timeout(GH_TIMEOUT, cmd.output())
        .await
        .map_err(|_| format!("`gh {}` timed out", args.join(" ")))?
        .map_err(|e| {
            format!("Failed to run GitHub CLI `gh` (install it and run `gh auth login`): {e}")
        })?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(format!(
            "`gh {}` failed: {}",
            args.join(" "),
            crate::compliance::redact_secrets(String::from_utf8_lossy(&out.stderr).trim())
        ))
    }
}

/// Open PRs of the repo at `repo` (the GitHub remote `gh` resolves from that folder).
pub async fn list_pull_requests(
    repo: &Path,
    task_tiers: &HashMap<String, String>,
) -> Result<Vec<PullRequestInfo>, String> {
    let out = run_gh(
        repo,
        &[
            "pr", "list", "--state", "open", "--limit", "50", "--json", PR_FIELDS,
        ],
    )
    .await?;
    let v: JsonValue =
        serde_json::from_str(&out).map_err(|e| format!("Unexpected `gh pr list` output: {e}"))?;
    Ok(v.as_array()
        .map(|arr| {
            arr.iter()
                .map(|p| parse_pull_request(p, task_tiers))
                .collect()
        })
        .unwrap_or_default())
}

/// The blocker added when a PR reports no CI checks at all.
pub fn is_missing_ci_blocker(b: &str) -> bool {
    b.starts_with("no CI checks reported")
}

/// True when `origin/main` of `repo` has any GitHub Actions workflow file (CI exists).
/// True when `head_sha` does not contain the current tip of `main`. A PR like that passed CI
/// against an old base, so merging it can break main even with every check green.
/// Errors count as behind (the merge waits rather than risk main).
pub async fn is_behind_main(repo: &Path, head_sha: &str) -> bool {
    let endpoint = format!("repos/{{owner}}/{{repo}}/compare/main...{head_sha}");
    match run_gh(repo, &["api", &endpoint, "--jq", ".behind_by"]).await {
        Ok(out) => out.trim().parse::<u64>().map_or(true, |n| n > 0),
        Err(_) => true,
    }
}

/// `OPEN`, `MERGED` or `CLOSED` for PR `number`; None when gh fails.
pub async fn pr_state(repo: &Path, number: u64) -> Option<String> {
    run_gh(repo, &["pr", "view", &number.to_string(), "--json", "state", "--jq", ".state"])
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Merges the base branch into a PR branch on GitHub (`gh pr update-branch`, merge commit).
pub async fn update_branch(repo: &Path, number: u64) -> Result<(), String> {
    run_gh(repo, &["pr", "update-branch", &number.to_string()]).await.map(|_| ())
}

/// If `head_sha` is a merge commit whose first parent is the reviewed branch tip and whose
/// second parent is already on `main` (exactly what `update_branch` creates), returns that first
/// parent so its reviews can count for `head_sha`. Anything else returns None.
pub async fn main_merge_parent(repo: &Path, head_sha: &str) -> Option<String> {
    let commit = format!("repos/{{owner}}/{{repo}}/commits/{head_sha}");
    // Only GitHub's own clean merge (committer web-flow) qualifies: a hand-made merge commit
    // could hide new code in its conflict resolution.
    let info = run_gh(
        repo,
        &["api", &commit, "--jq", "[.committer.login // \"\"] + [.parents[].sha] | join(\" \")"],
    )
    .await
    .ok()?;
    let parts: Vec<&str> = info.split_whitespace().collect();
    let [committer, branch_tip, from_main] = parts.as_slice() else {
        return None;
    };
    if *committer != "web-flow" {
        return None;
    }
    // main must contain the second parent: compare(from_main...main) is "ahead" or "identical".
    let cmp = format!("repos/{{owner}}/{{repo}}/compare/{from_main}...main");
    let status = run_gh(repo, &["api", &cmp, "--jq", ".status"]).await.ok()?;
    matches!(status.trim(), "ahead" | "identical").then(|| branch_tip.to_string())
}

pub async fn repo_has_workflows(repo: &Path) -> bool {
    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        cmd.args(args).current_dir(repo).stdin(Stdio::null()).kill_on_drop(true);
        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd
    };
    let _ = tokio::time::timeout(GH_TIMEOUT, git(&["fetch", "-q", "origin", "main"]).output()).await;
    let out = tokio::time::timeout(
        GH_TIMEOUT,
        git(&["ls-tree", "-r", "--name-only", "origin/main", "--", ".github/workflows"]).output(),
    )
    .await
    .unwrap_or_else(|_| Err(std::io::Error::other("git timed out")));
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .any(|l| l.ends_with(".yml") || l.ends_with(".yaml")),
        // Unknown: assume CI exists so a missing-check PR is never merged blindly.
        _ => true,
    }
}

/// One PR, re-read from GitHub now.
pub async fn view_pull_request(
    repo: &Path,
    number: u64,
    task_tiers: &HashMap<String, String>,
) -> Result<PullRequestInfo, String> {
    let n = number.to_string();
    let out = run_gh(repo, &["pr", "view", &n, "--json", PR_FIELDS]).await?;
    let v: JsonValue =
        serde_json::from_str(&out).map_err(|e| format!("Unexpected `gh pr view` output: {e}"))?;
    Ok(parse_pull_request(&v, task_tiers))
}

fn merge_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Merges one PR (squash) after re-checking it right now. Only one merge runs at a time.
pub async fn merge_pull_request(
    repo: &Path,
    number: u64,
    human_confirmed: bool,
    task_tiers: &HashMap<String, String>,
    expected_head: Option<&str>,
    allow_missing_ci: bool,
) -> Result<PullRequestInfo, String> {
    let _queue = merge_lock()
        .try_lock()
        .map_err(|_| "Another merge is in progress; merges run one at a time.".to_string())?;
    let n = number.to_string();
    let out = run_gh(repo, &["pr", "view", &n, "--json", PR_FIELDS]).await?;
    let v: JsonValue =
        serde_json::from_str(&out).map_err(|e| format!("Unexpected `gh pr view` output: {e}"))?;
    let pr = parse_pull_request(&v, task_tiers);
    let blocking: Vec<&String> = pr
        .blockers
        .iter()
        .filter(|b| !(allow_missing_ci && is_missing_ci_blocker(b)))
        .collect();
    if !blocking.is_empty() {
        return Err(format!(
            "PR #{number} cannot be merged: {}",
            blocking.iter().map(|b| b.as_str()).collect::<Vec<_>>().join("; ")
        ));
    }
    if pr.needs_human_review && !human_confirmed {
        return Err(format!(
            "PR #{number} is claude-required: confirm that Claude and you reviewed it before merging."
        ));
    }
    if let Some(expected) = expected_head.filter(|h| !h.is_empty()) {
        if pr.head_sha != expected {
            return Err(format!(
                "PR #{number} got new commits since it was checked; review it again before merging."
            ));
        }
    }
    if pr.head_sha.is_empty() {
        run_gh(repo, &["pr", "merge", &n, "--squash"]).await?;
    } else {
        // GitHub refuses the merge if the branch moved after this check.
        run_gh(repo, &["pr", "merge", &n, "--squash", "--match-head-commit", &pr.head_sha]).await?;
    }
    Ok(pr)
}

/// Asks GitHub to bring a PR branch up to date with main (GitHub does the merge/rebase on its
/// side, so nobody force-pushes).
pub async fn update_pull_request_branch(repo: &Path, number: u64) -> Result<(), String> {
    let n = number.to_string();
    run_gh(repo, &["pr", "update-branch", &n]).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr(checks: JsonValue, labels: &[&str], mergeable: &str) -> JsonValue {
        json!({
            "number": 12, "title": "T-002: movement spike", "headRefName": "spike/T-002-movement",
            "baseRefName": "main", "isDraft": false, "mergeable": mergeable, "mergeStateStatus": "CLEAN",
            "labels": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>(),
            "statusCheckRollup": checks, "url": "https://github.com/o/r/pull/12"
        })
    }

    #[test]
    fn summarizes_check_runs_and_status_contexts() {
        let ok = json!([{"__typename":"CheckRun","name":"check","status":"COMPLETED","conclusion":"SUCCESS"},
                        {"__typename":"StatusContext","context":"lint","state":"SUCCESS"}]);
        assert_eq!(summarize_checks(&ok).0, CiState::Success);
        let pending = json!([{"name":"check","status":"IN_PROGRESS","conclusion":""}]);
        assert_eq!(summarize_checks(&pending).0, CiState::Pending);
        let bad = json!([{"name":"check","status":"COMPLETED","conclusion":"FAILURE"},
                         {"context":"x","state":"PENDING"}]);
        assert_eq!(
            summarize_checks(&bad),
            (CiState::Failure, vec!["check".to_string()])
        );
        assert_eq!(summarize_checks(&json!([])).0, CiState::None);
    }

    #[test]
    fn ready_only_when_green_and_mergeable() {
        let green = json!([{"name":"check","status":"COMPLETED","conclusion":"SUCCESS"}]);
        let tiers = HashMap::new();
        let p = parse_pull_request(&pr(green.clone(), &[], "MERGEABLE"), &tiers);
        assert_eq!(p.task_id.as_deref(), Some("T-002"));
        assert!(p.ready_to_merge, "{:?}", p.blockers);
        assert!(!p.needs_human_review);

        let p2 = parse_pull_request(&pr(green.clone(), &[], "CONFLICTING"), &tiers);
        assert!(!p2.ready_to_merge);
        let p3 = parse_pull_request(&pr(json!([]), &[], "MERGEABLE"), &tiers);
        assert!(p3.blockers.iter().any(|b| b.contains("no CI")));
    }

    #[test]
    fn claude_required_from_label_or_task_tier() {
        let green = json!([{"name":"check","status":"COMPLETED","conclusion":"SUCCESS"}]);
        let p = parse_pull_request(
            &pr(green.clone(), &["claude-required"], "MERGEABLE"),
            &HashMap::new(),
        );
        assert!(p.needs_human_review);
        let mut tiers = HashMap::new();
        tiers.insert(
            "T-002".to_string(),
            "architecture (Claude writes ADR-001)".to_string(),
        );
        let p2 = parse_pull_request(&pr(green, &[], "MERGEABLE"), &tiers);
        assert!(p2.needs_human_review);
    }
}
