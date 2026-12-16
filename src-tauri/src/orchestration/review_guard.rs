//! Code-level guard: an agent never reviews a PR it wrote.
//!
//! An agent counts as an author of a task/PR when any of these hold:
//! - its workspace is inside that task's worktree (`…/mech-wt/<TASK-ID>…`), which is where
//!   `dispatch_task` puts implementers;
//! - its name carries the task id (`agy-impl · T-001`, the dispatch naming);
//! - its workspace is a git checkout whose current branch is the PR's head branch.
//!
//! Used by the MCP `request_review` tool (hard check before a review starts) and by MCP
//! `send_message` (refuses review requests sent to task agents, which are authors by definition).

use std::path::{Component, Path};
use std::sync::OnceLock;

use regex::Regex;

use crate::models::Agent;

fn task_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b([TB]-\d{3,4})\b").expect("valid regex"))
}

/// Task ids mentioned in a text (`T-001`, `B-014`), in order, without duplicates.
pub fn task_ids_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in task_id_re().captures_iter(text) {
        let id = c[1].to_ascii_uppercase();
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The task id of the `mech-wt/<dir>` folder that contains `workspace`, if any
/// (`D:\w\mech-wt\T-001-neon\src` → `T-001`).
pub fn worktree_task_of(workspace: &Path) -> Option<String> {
    let parts: Vec<String> = workspace
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    parts
        .windows(2)
        .find(|w| w[0].eq_ignore_ascii_case("mech-wt"))
        .and_then(|w| task_ids_in(&w[1]).into_iter().next())
}

/// Task id carried in a dispatch-style agent name (`agy-impl · T-001`).
pub fn name_task_of(name: &str) -> Option<String> {
    name.rsplit_once('·')
        .and_then(|(_, tail)| task_ids_in(tail).into_iter().next())
}

/// A task agent: created for one task (works in its worktree or carries its id in the name).
pub fn task_of_agent(agent: &Agent) -> Option<String> {
    worktree_task_of(Path::new(&agent.workspace_path)).or_else(|| name_task_of(&agent.name))
}

/// Current branch of a checkout (`refs/heads/<branch>` in HEAD), for a normal or linked worktree.
pub fn checkout_branch(workspace: &Path) -> Option<String> {
    let head_file = match crate::orchestration::worktree::linked_worktree_private_gitdir(workspace) {
        Some(dir) => dir.join("HEAD"),
        None => workspace.join(".git").join("HEAD"),
    };
    let head = std::fs::read_to_string(head_file).ok()?;
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_string)
}

/// `Some(reason)` when `reviewer` wrote the PR (task `task_id`, head branch `pr_branch`).
pub fn self_review_reason(
    reviewer: &Agent,
    task_id: Option<&str>,
    pr_branch: &str,
    reviewer_branch: Option<&str>,
) -> Option<String> {
    let task = task_id.map(str::to_ascii_uppercase);
    if let (Some(t), Some(own)) = (&task, worktree_task_of(Path::new(&reviewer.workspace_path))) {
        if *t == own {
            return Some(format!(
                "`{}` works in the {t} worktree, so it wrote this PR. A different agent must review it.",
                reviewer.name
            ));
        }
    }
    if let (Some(t), Some(own)) = (&task, name_task_of(&reviewer.name)) {
        if *t == own {
            return Some(format!(
                "`{}` is the {t} task agent, so it wrote this PR. A different agent must review it.",
                reviewer.name
            ));
        }
    }
    if let Some(b) = reviewer_branch {
        if !pr_branch.is_empty() && b == pr_branch {
            return Some(format!(
                "`{}` has branch `{b}` checked out, the PR's own branch, so it wrote this PR. \
                 A different agent must review it.",
                reviewer.name
            ));
        }
    }
    None
}

/// True when a message asks the recipient to review or approve work (not when it relays findings).
pub fn looks_like_review_request(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?ix)
            \b(?:re-?)?review\s+(?:this|the|my|your|its|that|our)?\s*
                (?:pr\b|pull\s+request|\#\d+|[tb]-\d{3,4}|changes|diff|code|branch)
            | \bapprove\s+(?:this|the|my|your|its|that)?\s*(?:pr\b|pull\s+request|\#\d+|[tb]-\d{3,4}|changes)
            | \byou\s+are\s+(?:the\s+|an?\s+)?(?:agy\s+)?reviewer\b
            | \bcode\s+review\s+(?:of|for)\b
            | รีวิว\s*(?:pr|งาน|โค้ด|[tb]-\d{3,4}|\#\d+)
            ",
        )
        .expect("valid regex")
    });
    re.is_match(text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Approved,
    ChangesRequested,
}

/// The last `VERDICT: approved` / `VERDICT: changes requested` line of a review reply.
pub fn parse_verdict(text: &str) -> Option<Verdict> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?im)^\W*verdict\W*:\W*(approved|changes\s+requested)\b").expect("valid regex")
    });
    re.captures_iter(text).last().map(|c| {
        if c[1].eq_ignore_ascii_case("approved") {
            Verdict::Approved
        } else {
            Verdict::ChangesRequested
        }
    })
}

pub fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// Title of the thread `request_review` opens; it pins the reviewed head commit.
pub fn review_thread_title(number: u64, task: &str, head_sha: &str) -> String {
    format!("Review PR #{number} {task} @{}", short_sha(head_sha))
}

/// True when `title` is a review thread of PR `number` at `head_sha` (older heads do not count).
pub fn is_review_thread_for(title: &str, number: u64, head_sha: &str) -> bool {
    !head_sha.is_empty()
        && title.starts_with(&format!("Review PR #{number} "))
        && title.trim_end().ends_with(&format!("@{}", short_sha(head_sha)))
}

/// A review written in a channel counts for PR `number` at `head_sha` only if it names both,
/// e.g. "Reviewed PR #12 at abcdef1".
pub fn message_reviews_pr(content: &str, number: u64, head_sha: &str) -> bool {
    if head_sha.is_empty() {
        return false;
    }
    // A "Reviewed PR #N at <sha>" header names the reviewed PR exactly; other PRs mentioned as
    // context in the same message must not count (a #51 approval that mentioned #62 once
    // auto-merged #62).
    let header = Regex::new(r"(?i)\bReviewed\s+PR\s*#(\d+)\s+at\s+`?([0-9a-f]{7,40})").expect("valid regex");
    let headers: Vec<(u64, String)> = header
        .captures_iter(content)
        .filter_map(|c| Some((c[1].parse().ok()?, c[2].to_ascii_lowercase())))
        .collect();
    let head = head_sha.to_ascii_lowercase();
    if !headers.is_empty() {
        return headers
            .iter()
            .any(|(n, sha)| *n == number && (head.starts_with(sha.as_str()) || sha.starts_with(&head)));
    }
    // No header: only a message about this single PR counts.
    let any_pr = Regex::new(r"(?i)\bPR\s*#(\d+)\b").expect("valid regex");
    let mut prs = any_pr.captures_iter(content).filter_map(|c| c[1].parse::<u64>().ok());
    let only_this = prs.all(|n| n == number);
    let pr_re = Regex::new(&format!(r"(?i)\bPR\s*#{number}\b")).expect("valid regex");
    only_this && pr_re.is_match(content) && content.contains(short_sha(head_sha))
}

#[derive(Debug)]
pub struct ReviewRecord {
    pub reviewer: Agent,
    pub reviewer_branch: Option<String>,
    pub verdict: Verdict,
    /// RFC 3339 time of the verdict message.
    pub at: String,
}

/// Lane K merge rule: the latest review by an agent that did not write the PR (and is not a
/// task agent) must say approved. Reviews by the author are ignored.
pub fn independent_approval<'a>(
    records: &'a [ReviewRecord],
    task_id: Option<&str>,
    pr_branch: &str,
) -> Result<&'a ReviewRecord, String> {
    let mut valid: Vec<&ReviewRecord> = records
        .iter()
        .filter(|r| {
            task_of_agent(&r.reviewer).is_none()
                && self_review_reason(&r.reviewer, task_id, pr_branch, r.reviewer_branch.as_deref())
                    .is_none()
        })
        .collect();
    let ignored = records.len() - valid.len();
    valid.sort_by(|a, b| a.at.cmp(&b.at));
    match valid.last() {
        Some(r) if r.verdict == Verdict::Approved => Ok(r),
        Some(r) => Err(format!(
            "the latest independent review (by `{}`) requested changes",
            r.reviewer.name
        )),
        None if ignored > 0 => Err(format!(
            "needs an approved review from an agent that did not write it ({ignored} review(s) by the author ignored); run request_review"
        )),
        None => Err(
            "needs an approved review of the current head commit from an agent that did not write it; run request_review"
                .to_string(),
        ),
    }
}

/// Auto-merge rule (Automated mode). `needed` independent approvers (2 for human-review tiers,
/// else 1) whose approvals come after the last independent "changes requested"; reviews by the
/// PR author (`author_agent_id`), task agents or the PR branch's own checkout do not count.
/// Returns the approvers' names.
pub fn auto_merge_approvers(
    records: &[ReviewRecord],
    task_id: Option<&str>,
    pr_branch: &str,
    author_agent_id: Option<&str>,
    needed: usize,
) -> Result<Vec<String>, String> {
    let mut valid: Vec<&ReviewRecord> = records
        .iter()
        .filter(|r| Some(r.reviewer.id.as_str()) != author_agent_id)
        .filter(|r| {
            task_of_agent(&r.reviewer).is_none()
                && self_review_reason(&r.reviewer, task_id, pr_branch, r.reviewer_branch.as_deref())
                    .is_none()
        })
        .collect();
    valid.sort_by(|a, b| a.at.cmp(&b.at));
    let after_last_rejection = match valid.iter().rposition(|r| r.verdict == Verdict::ChangesRequested) {
        Some(i) => &valid[i + 1..],
        None => &valid[..],
    };
    let mut approvers: Vec<String> = Vec::new();
    for r in after_last_rejection {
        if r.verdict == Verdict::Approved && !approvers.contains(&r.reviewer.name) {
            approvers.push(r.reviewer.name.clone());
        }
    }
    if approvers.len() >= needed {
        Ok(approvers)
    } else {
        Err(format!(
            "needs {needed} independent approval(s) on the current head, has {}",
            approvers.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, ws: &str) -> Agent {
        let mut a: Agent = serde_json::from_value(serde_json::json!({
            "id": "a", "name": name, "avatar": "", "rolePrompt": "", "backend": "agy", "model": "",
            "workspacePath": ws, "memoryFilePath": "", "toolConfig": {"allowFilesRead": true,
            "allowFilesWrite": true, "allowShell": true, "allowWeb": false, "allowMcp": false},
            "autoApproveReadonly": true, "autonomousMode": false, "status": "idle",
            "rateLimitResetAt": null, "createdAt": "x", "updatedAt": "x"
        }))
        .unwrap();
        a.name = name.into();
        a
    }

    #[test]
    fn finds_task_agents_by_worktree_and_name() {
        assert_eq!(worktree_task_of(Path::new(r"D:\workshop\mech\mech-wt\T-001")).as_deref(), Some("T-001"));
        assert_eq!(worktree_task_of(Path::new(r"D:\workshop\mech\mech-wt\T-001-neon\src")).as_deref(), Some("T-001"));
        assert_eq!(worktree_task_of(Path::new("/w/mech-wt/B-014")).as_deref(), Some("B-014"));
        assert_eq!(worktree_task_of(Path::new(r"D:\workshop\mech")), None);
        assert_eq!(worktree_task_of(Path::new(r"D:\workshop\mech\mech-kit")), None);
        assert_eq!(name_task_of("agy-impl · T-007").as_deref(), Some("T-007"));
        assert_eq!(name_task_of("agy-reviewer"), None);
    }

    #[test]
    fn refuses_the_author_and_allows_an_outsider() {
        let implementer = agent("agy-impl · T-003", r"D:\workshop\mech\mech-wt\T-003");
        let reviewer = agent("agy-reviewer", r"D:\workshop\mech");
        let renamed = agent("helper", r"D:\workshop\mech\mech-wt\T-003");
        let other_task = agent("agy-impl · T-004", r"D:\workshop\mech\mech-wt\T-004");

        assert!(self_review_reason(&implementer, Some("T-003"), "task/T-003-part-data", None).is_some());
        assert!(self_review_reason(&renamed, Some("t-003"), "task/T-003-part-data", None).is_some());
        assert!(self_review_reason(&reviewer, Some("T-003"), "task/T-003-part-data", None).is_none());
        assert!(self_review_reason(&other_task, Some("T-003"), "task/T-003-part-data", None).is_none());
        // Same branch checked out, even outside mech-wt, means it wrote the PR.
        assert!(self_review_reason(&reviewer, None, "spec/review-pass", Some("spec/review-pass")).is_some());
        assert!(self_review_reason(&reviewer, None, "spec/review-pass", Some("main")).is_none());
    }

    #[test]
    fn reads_the_last_verdict_line() {
        assert_eq!(parse_verdict("ok\nVERDICT: approved"), Some(Verdict::Approved));
        assert_eq!(parse_verdict("**Verdict:** changes requested"), Some(Verdict::ChangesRequested));
        assert_eq!(
            parse_verdict("VERDICT: changes requested\n...fixed...\nVERDICT: approved"),
            Some(Verdict::Approved)
        );
        assert_eq!(parse_verdict("I would approve this"), None);
    }

    #[test]
    fn review_threads_are_pinned_to_the_head_commit() {
        let t = review_thread_title(12, "T-009", "abcdef1234567");
        assert_eq!(t, "Review PR #12 T-009 @abcdef1");
        assert!(is_review_thread_for(&t, 12, "abcdef1234567"));
        assert!(!is_review_thread_for(&t, 12, "9999999aaaa"), "new push needs a new review");
        assert!(!is_review_thread_for(&t, 120, "abcdef1234567"));
        assert!(!is_review_thread_for(&t, 12, ""));
    }

    #[test]
    fn auto_merge_needs_independent_approvals_after_the_last_rejection() {
        let mk = |id: &str, name: &str, v: Verdict, at: &str| {
            let mut a = agent(name, r"D:\workshop\mech");
            a.id = id.into();
            ReviewRecord { reviewer: a, reviewer_branch: None, verdict: v, at: at.into() }
        };
        let br = "task/T-004-stat-calc";
        // One independent approval is enough for the default tier.
        let r = [mk("rev", "agy-reviewer", Verdict::Approved, "1")];
        assert_eq!(auto_merge_approvers(&r, Some("T-004"), br, Some("impl"), 1).unwrap(), vec!["agy-reviewer"]);
        // The author's own approval never counts.
        let r = [mk("impl", "agy-impl-1", Verdict::Approved, "1")];
        assert!(auto_merge_approvers(&r, Some("T-004"), br, Some("impl"), 1).is_err());
        // Risky tier needs two different approvers.
        let r = [mk("rev", "agy-reviewer", Verdict::Approved, "1"), mk("rev", "agy-reviewer", Verdict::Approved, "2")];
        assert!(auto_merge_approvers(&r, Some("T-004"), br, Some("impl"), 2).is_err());
        let r = [mk("rev", "agy-reviewer", Verdict::Approved, "1"), mk("lead", "Mech Game Lead", Verdict::Approved, "2")];
        assert_eq!(auto_merge_approvers(&r, Some("T-004"), br, Some("impl"), 2).unwrap().len(), 2);
        // A later "changes requested" cancels earlier approvals.
        let r = [mk("rev", "agy-reviewer", Verdict::Approved, "1"), mk("lead", "Mech Game Lead", Verdict::ChangesRequested, "2")];
        assert!(auto_merge_approvers(&r, Some("T-004"), br, Some("impl"), 1).is_err());
    }

    #[test]
    fn channel_reviews_must_name_pr_and_head() {
        assert!(message_reviews_pr("Reviewed PR #12 at abcdef1\nVERDICT: approved", 12, "abcdef1234"));
        assert!(!message_reviews_pr("Reviewed PR #12\nVERDICT: approved", 12, "abcdef1234"), "head missing");
        assert!(!message_reviews_pr("Reviewed PR #120 at abcdef1", 12, "abcdef1234"));
        assert!(!message_reviews_pr("Reviewed PR #12 at abcdef1", 12, ""));
        // A review of #51 that mentions #62 (and its sha) as context is not a review of #62.
        let other = "Reviewed PR #51 at c325ed5\nNote: PR #62 (`5221307`) opened meanwhile.\nVERDICT: approved";
        assert!(!message_reviews_pr(other, 62, "5221307aaaa"));
        assert!(message_reviews_pr(other, 51, "c325ed5bbbb"));
        // Without a header, a message mentioning several PRs counts for none of them.
        assert!(!message_reviews_pr("PR #62 at 5221307 and PR #51 look fine\nVERDICT: approved", 62, "5221307aaaa"));
        assert!(message_reviews_pr("PR #62 at 5221307 looks fine\nVERDICT: approved", 62, "5221307aaaa"));
    }

    #[test]
    fn lane_k_needs_latest_independent_approval() {
        let rec = |a: Agent, v: Verdict, at: &str| ReviewRecord {
            reviewer: a,
            reviewer_branch: None,
            verdict: v,
            at: at.into(),
        };
        let reviewer = || agent("agy-reviewer", r"D:\workshop\mech");
        let author = || agent("agy-impl · T-009", r"D:\workshop\mech\mech-wt\T-009");

        assert!(independent_approval(&[], Some("T-009"), "task/T-009-contracts").is_err());
        let only_author = [rec(author(), Verdict::Approved, "2026-12-15T01:00:00Z")];
        let err = independent_approval(&only_author, Some("T-009"), "task/T-009-contracts").unwrap_err();
        assert!(err.contains("by the author ignored"));

        let ok = [
            rec(reviewer(), Verdict::ChangesRequested, "2026-12-15T01:00:00Z"),
            rec(reviewer(), Verdict::Approved, "2026-12-15T02:00:00Z"),
            rec(author(), Verdict::ChangesRequested, "2026-12-15T03:00:00Z"),
        ];
        assert_eq!(
            independent_approval(&ok, Some("T-009"), "task/T-009-contracts").unwrap().at,
            "2026-12-15T02:00:00Z"
        );
        let reverted = [
            rec(reviewer(), Verdict::Approved, "2026-12-15T01:00:00Z"),
            rec(reviewer(), Verdict::ChangesRequested, "2026-12-15T02:00:00Z"),
        ];
        assert!(independent_approval(&reverted, Some("T-009"), "task/T-009-contracts").is_err());
    }

    #[test]
    fn spots_review_requests_but_not_relayed_findings() {
        for yes in [
            "Please review PR #12 for T-003",
            "review the changes in T-004",
            "Re-review this PR",
            "You are the agy reviewer for task T-002",
            "approve the PR if CI is green",
            "code review of the net runtime",
            "ช่วยรีวิวงาน T-003 หน่อย",
        ] {
            assert!(looks_like_review_request(yes), "should match: {yes}");
        }
        for no in [
            "Fix these review findings: src/x.luau:12 missing nil check",
            "The reviewer requested changes; address them and push",
            "Start T-003. Follow your role prompt.",
            "Review section of the task is filled in",
        ] {
            assert!(!looks_like_review_request(no), "should not match: {no}");
        }
    }
}
