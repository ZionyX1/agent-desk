//! Git worktree management for the "one task = one branch = one worktree" rule
//! (mech-agent-kit AGENTS.md §4, PARALLEL.md §4).
//!
//! Safety rules:
//! - Only runs `git` with an argument vector (never through a shell).
//! - Never passes `--force`: `git worktree remove` refuses when the worktree has uncommitted or
//!   untracked changes, so an agent's unfinished work is never deleted by AgentDesk.
//! - Never deletes branches; the branch survives worktree removal so work can be resumed.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::process::Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// PARALLEL.md §4: `git worktree add ../mech-wt/T-0xx -b task/T-0xx-name main`.
pub const WORKTREES_DIR_NAME: &str = "mech-wt";
pub const DEFAULT_BASE_BRANCH: &str = "main";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeInfo {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub task_id: Option<String>,
    pub is_main: bool,
    pub locked: bool,
    pub prunable: bool,
}

fn task_id_in(s: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\b([TB]-\d{3,4})\b").expect("valid regex"));
    re.captures(s).map(|c| c[1].to_string())
}

/// Validates a task id (`T-002`, `B-014`).
pub fn validate_task_id(raw: &str) -> Result<String, String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[TB]-\d{3,4}$").expect("valid regex"));
    let t = raw.trim();
    if re.is_match(t) {
        Ok(t.to_string())
    } else {
        Err(format!("Invalid task id `{t}` (expected e.g. T-002)"))
    }
}

/// Validates a branch name for use as a single `git` argument.
pub fn validate_branch_name(raw: &str) -> Result<String, String> {
    let b = raw.trim();
    let ok = !b.is_empty()
        && !b.starts_with('-')
        && !b.starts_with('/')
        && !b.ends_with('/')
        && !b.ends_with(".lock")
        && !b.contains("..")
        && !b.contains("//")
        && b.len() <= 120
        && b.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if !ok {
        return Err(format!("Invalid branch name `{b}`"));
    }
    if matches!(b, "main" | "master" | "HEAD") {
        return Err(format!(
            "Refusing to use protected branch `{b}` for a task worktree"
        ));
    }
    Ok(b.to_string())
}

/// `<repo>/../mech-wt`
pub fn worktrees_root(repo: &Path) -> PathBuf {
    repo.parent()
        .map(|p| p.join(WORKTREES_DIR_NAME))
        .unwrap_or_else(|| repo.join(WORKTREES_DIR_NAME))
}

/// `<repo>/../mech-wt/<task_id>`
pub fn worktree_path_for(repo: &Path, task_id: &str) -> PathBuf {
    worktrees_root(repo).join(task_id)
}

/// For a *linked* worktree (whose `.git` is a file `gitdir: <main>/.git/worktrees/<name>`),
/// returns the shared git directory (`<main>/.git`). Commits made inside a linked worktree
/// write objects and refs there, so a sandboxed CLI must be allowed to reach it.
/// Returns `None` for a normal checkout or a non-git folder. Pure file reads, no `git` process.
pub fn linked_worktree_common_dir(workspace: &Path) -> Option<PathBuf> {
    let dot_git = workspace.join(".git");
    let meta = std::fs::symlink_metadata(&dot_git).ok()?;
    if !meta.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir_raw = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("gitdir:"))?
        .trim();
    let gitdir = if Path::new(gitdir_raw).is_absolute() {
        PathBuf::from(gitdir_raw)
    } else {
        workspace.join(gitdir_raw)
    };
    let commondir_raw = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    let commondir_raw = commondir_raw.trim();
    let common = if Path::new(commondir_raw).is_absolute() {
        PathBuf::from(commondir_raw)
    } else {
        gitdir.join(commondir_raw)
    };
    let canon = std::fs::canonicalize(&common).ok()?;
    if canon.is_dir() {
        Some(strip_verbatim_prefix(canon))
    } else {
        None
    }
}

/// Windows `canonicalize` returns `\\?\C:\...`; CLIs expect a plain `C:\...` path.
fn strip_verbatim_prefix(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if !rest.starts_with("UNC\\") {
            return PathBuf::from(rest.to_string());
        }
    }
    p
}

/// The private git dir of a linked worktree (`<main>/.git/worktrees/<name>`). Git deletes it
/// when the worktree is removed, so anything AgentDesk stores there is released with it.
pub fn linked_worktree_private_gitdir(workspace: &Path) -> Option<PathBuf> {
    let dot_git = workspace.join(".git");
    if !std::fs::symlink_metadata(&dot_git).ok()?.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let raw = text.lines().find_map(|l| l.trim().strip_prefix("gitdir:"))?.trim();
    let dir = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        workspace.join(raw)
    };
    dir.is_dir().then_some(dir)
}

const STUDIO_LEASE_FILE: &str = "agentdesk-studio-slot.json";

/// A Studio slot held by a task worktree (PARALLEL.md §4: slot n ↔ Rojo port 3487n).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioLease {
    pub slot: String,
    pub rojo_port: u16,
    pub since: String,
}

/// Records the worktree's Studio slot. Lives in the worktree's private git dir, so removing
/// the worktree releases the slot automatically, even after a crash.
pub fn write_studio_lease(workspace: &Path, lease: &StudioLease) -> Result<(), String> {
    let dir = linked_worktree_private_gitdir(workspace)
        .ok_or_else(|| format!("{} is not a linked git worktree", workspace.display()))?;
    let json = serde_json::to_string_pretty(lease).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(STUDIO_LEASE_FILE), json).map_err(|e| e.to_string())
}

pub fn read_studio_lease(workspace: &Path) -> Option<StudioLease> {
    let dir = linked_worktree_private_gitdir(workspace)?;
    let text = std::fs::read_to_string(dir.join(STUDIO_LEASE_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Releases a slot early (task done with Studio but the worktree stays).
pub fn clear_studio_lease(workspace: &Path) -> Result<bool, String> {
    let Some(dir) = linked_worktree_private_gitdir(workspace) else {
        return Ok(false);
    };
    let f = dir.join(STUDIO_LEASE_FILE);
    if f.exists() {
        std::fs::remove_file(&f).map_err(|e| e.to_string())?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Parses `git worktree list --porcelain`.
pub fn parse_worktree_porcelain(text: &str) -> Vec<WorktreeInfo> {
    let mut out: Vec<WorktreeInfo> = Vec::new();
    let mut cur: Option<WorktreeInfo> = None;
    for line in text.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if let Some(w) = cur.take() {
                out.push(w);
            }
            cur = Some(WorktreeInfo {
                path: p.to_string(),
                head: None,
                branch: None,
                task_id: None,
                is_main: out.is_empty(),
                locked: false,
                prunable: false,
            });
            continue;
        }
        let Some(w) = cur.as_mut() else { continue };
        if let Some(h) = line.strip_prefix("HEAD ") {
            w.head = Some(h.to_string());
        } else if let Some(b) = line.strip_prefix("branch ") {
            w.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
        } else if line.starts_with("locked") {
            w.locked = true;
        } else if line.starts_with("prunable") {
            w.prunable = true;
        }
    }
    if let Some(w) = cur.take() {
        out.push(w);
    }
    for w in &mut out {
        if !w.is_main {
            let name = Path::new(&w.path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            w.task_id = task_id_in(&name).or_else(|| w.branch.as_deref().and_then(task_id_in));
        }
    }
    out
}

async fn run_git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .map_err(|_| format!("`git {}` timed out", args.join(" ")))?
        .map_err(|e| format!("Failed to run git (is it installed and on PATH?): {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(format!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Lists all worktrees of `repo` (first entry is the main checkout).
pub async fn list_worktrees(repo: &Path) -> Result<Vec<WorktreeInfo>, String> {
    let text = run_git(repo, &["worktree", "list", "--porcelain"]).await?;
    Ok(parse_worktree_porcelain(&text))
}

async fn branch_exists(repo: &Path, branch: &str) -> Result<bool, String> {
    let r = format!("refs/heads/{branch}");
    match run_git(repo, &["show-ref", "--verify", "--quiet", &r]).await {
        Ok(_) => Ok(true),
        Err(_) => Ok(false),
    }
}

/// Creates `<repo>/../mech-wt/<task_id>` on `branch` (new from `base`, or the existing branch
/// when resuming a task). Refuses if the folder already exists.
pub async fn create_task_worktree(
    repo: &Path,
    task_id: &str,
    branch: &str,
    base: &str,
) -> Result<WorktreeInfo, String> {
    let task_id = validate_task_id(task_id)?;
    let branch = validate_branch_name(branch)?;
    let base = base.trim();
    if base.is_empty() || base.starts_with('-') || base.contains("..") {
        return Err(format!("Invalid base branch `{base}`"));
    }

    let path = worktree_path_for(repo, &task_id);
    if path.exists() {
        return Err(format!(
            "Worktree folder `{}` already exists. Remove it first or reuse it.",
            path.display()
        ));
    }
    std::fs::create_dir_all(worktrees_root(repo))
        .map_err(|e| format!("Cannot create {}: {e}", worktrees_root(repo).display()))?;
    let path_str = path.to_string_lossy().to_string();

    if branch_exists(repo, &branch).await? {
        run_git(repo, &["worktree", "add", &path_str, &branch]).await?;
    } else {
        run_git(repo, &["worktree", "add", "-b", &branch, &path_str, base]).await?;
    }

    let list = list_worktrees(repo).await?;
    let canon = std::fs::canonicalize(&path).unwrap_or(path.clone());
    list.into_iter()
        .find(|w| {
            std::fs::canonicalize(&w.path)
                .map(|p| p == canon)
                .unwrap_or(false)
        })
        .ok_or_else(|| "Worktree was created but is not listed by git".to_string())
}

/// Removes the task worktree without `--force` (git refuses if there is uncommitted work).
/// The task branch is kept.
pub async fn remove_task_worktree(repo: &Path, task_id: &str) -> Result<(), String> {
    let task_id = validate_task_id(task_id)?;
    let list = list_worktrees(repo).await?;
    let expected = worktree_path_for(repo, &task_id);
    let expected_canon = std::fs::canonicalize(&expected).ok();
    let target = list
        .iter()
        .filter(|w| !w.is_main)
        .find(|w| {
            let canon = std::fs::canonicalize(&w.path).ok();
            (canon.is_some() && canon == expected_canon)
                || w.task_id.as_deref() == Some(task_id.as_str())
        })
        .ok_or_else(|| format!("No worktree found for {task_id}"))?;
    if target.locked {
        return Err(format!(
            "Worktree for {task_id} is locked; unlock it manually first"
        ));
    }
    run_git(repo, &["worktree", "remove", &target.path]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_ids_and_branches() {
        assert!(validate_task_id("T-002").is_ok());
        assert!(validate_task_id("B-0142").is_ok());
        assert!(validate_task_id("T-2").is_err());
        assert!(validate_task_id("T-002; rm -rf /").is_err());
        assert!(validate_branch_name("task/T-002-movement").is_ok());
        assert!(validate_branch_name("main").is_err());
        assert!(validate_branch_name("--force").is_err());
        assert!(validate_branch_name("a/../b").is_err());
        assert!(validate_branch_name("x y").is_err());
    }

    #[test]
    fn parses_porcelain() {
        let text = "worktree /r/mech\nHEAD abc\nbranch refs/heads/main\n\nworktree /r/mech-wt/T-002\nHEAD def\nbranch refs/heads/spike/T-002-movement\nlocked\n\nworktree /r/mech-wt/old\nHEAD 123\ndetached\nprunable gitdir file points to non-existent location\n";
        let w = parse_worktree_porcelain(text);
        assert_eq!(w.len(), 3);
        assert!(w[0].is_main);
        assert_eq!(w[0].task_id, None);
        assert_eq!(w[1].task_id.as_deref(), Some("T-002"));
        assert_eq!(w[1].branch.as_deref(), Some("spike/T-002-movement"));
        assert!(w[1].locked);
        assert!(w[2].prunable);
    }

    #[test]
    fn worktree_path_is_sibling_folder() {
        let p = worktree_path_for(Path::new("/home/u/mech"), "T-007");
        assert_eq!(p, PathBuf::from("/home/u/mech-wt/T-007"));
    }

    async fn git_ok(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn create_and_remove_real_worktree_without_force() {
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return; // git not installed on this machine
        }
        let root = tempdir().unwrap();
        let repo = root.path().join("mech");
        std::fs::create_dir_all(&repo).unwrap();
        git_ok(&repo, &["init", "-q", "-b", "main"]).await;
        git_ok(&repo, &["config", "user.email", "t@example.com"]).await;
        git_ok(&repo, &["config", "user.name", "t"]).await;
        std::fs::write(repo.join("README.md"), "x").unwrap();
        git_ok(&repo, &["add", "."]).await;
        git_ok(&repo, &["commit", "-q", "-m", "init"]).await;

        let w = create_task_worktree(&repo, "T-002", "spike/T-002-movement", "main")
            .await
            .unwrap();
        assert_eq!(w.task_id.as_deref(), Some("T-002"));
        assert_eq!(w.branch.as_deref(), Some("spike/T-002-movement"));
        let wt = worktree_path_for(&repo, "T-002");
        assert!(wt.join("README.md").exists());

        // Sandboxed CLIs must be able to reach the shared git dir of a linked worktree.
        let common = linked_worktree_common_dir(&wt).expect("linked worktree common dir");
        assert_eq!(
            std::fs::canonicalize(&common).unwrap(),
            std::fs::canonicalize(repo.join(".git")).unwrap()
        );
        assert!(!common.to_string_lossy().starts_with(r"\\?\"));
        assert!(linked_worktree_common_dir(&repo).is_none());

        // Studio slot lease lives in the worktree's private git dir.
        let lease = StudioLease { slot: "1".into(), rojo_port: 34871, since: "t".into() };
        write_studio_lease(&wt, &lease).unwrap();
        assert_eq!(read_studio_lease(&wt), Some(lease.clone()));
        assert!(write_studio_lease(&repo, &lease).is_err());

        // A second create for the same task is refused.
        assert!(
            create_task_worktree(&repo, "T-002", "spike/T-002-movement", "main")
                .await
                .is_err()
        );

        // Uncommitted work blocks removal (no --force).
        std::fs::write(wt.join("wip.luau"), "--!strict").unwrap();
        let err = remove_task_worktree(&repo, "T-002").await.unwrap_err();
        assert!(err.contains("failed"), "{err}");
        assert!(wt.exists());

        // After committing, removal works and the branch survives.
        git_ok(&wt, &["add", "."]).await;
        git_ok(
            &wt,
            &[
                "-c",
                "user.email=t@example.com",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                "T-002: wip",
            ],
        )
        .await;
        let private_dir = linked_worktree_private_gitdir(&wt).unwrap();
        remove_task_worktree(&repo, "T-002").await.unwrap();
        assert!(!wt.exists());
        assert!(!private_dir.exists(), "removing the worktree releases its Studio lease");
        assert!(branch_exists(&repo, "spike/T-002-movement").await.unwrap());

        // Re-creating resumes the existing branch.
        let w2 = create_task_worktree(&repo, "T-002", "spike/T-002-movement", "main")
            .await
            .unwrap();
        assert_eq!(w2.branch.as_deref(), Some("spike/T-002-movement"));
        assert_eq!(read_studio_lease(&wt), None);
        write_studio_lease(&wt, &lease).unwrap();
        assert!(clear_studio_lease(&wt).unwrap());
        assert_eq!(read_studio_lease(&wt), None);
        assert!(worktree_path_for(&repo, "T-002").join("wip.luau").exists());
    }
}
