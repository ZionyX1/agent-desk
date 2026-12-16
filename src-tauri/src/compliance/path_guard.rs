//! Strict canonical path validation, cross-platform credential deny-list,
//! and tool-input compliance guard (Layer 1 of AgentDesk's two-layer isolation).

use serde_json::Value as JsonValue;
use std::path::{Component, Path, PathBuf};

use crate::models::ToolCategory;

use super::ComplianceError;

/// Exact/segment-based check for CLI credential, OAuth, token, SSH, and OS keychain paths
/// across Windows, macOS, and Linux.
///
/// Returns `Some(reason)` if the path is blocked, or `None` if allowed.
pub fn blocked_credential_reason(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    if let Some(reason) = check_normalized_credential_str(&raw) {
        return Some(reason);
    }

    // Check against real OS user directories (home, config, data) when available.
    if let Some(reason) = check_against_real_user_dirs(path) {
        return Some(reason);
    }

    // If the path exists or is a symlink on disk, also check its resolved target
    // so symlinks pointing into blocked credential directories are always caught.
    if let Ok(canonical) = std::fs::canonicalize(path) {
        if canonical != path {
            let canon_str = canonical.to_string_lossy();
            if let Some(reason) = check_normalized_credential_str(&canon_str) {
                return Some(format!("symlink resolves to blocked path ({reason})"));
            }
            if let Some(reason) = check_against_real_user_dirs(&canonical) {
                return Some(format!("symlink resolves to blocked path ({reason})"));
            }
        }
    } else if let Ok(link_target) = std::fs::read_link(path) {
        let resolved_link = if link_target.is_absolute() {
            link_target
        } else {
            path.parent()
                .map(|p| p.join(&link_target))
                .unwrap_or(link_target)
        };
        let target_str = resolved_link.to_string_lossy();
        if let Some(reason) = check_normalized_credential_str(&target_str) {
            return Some(format!("dangling symlink targets blocked path ({reason})"));
        }
    }

    None
}

/// Returns `true` if `path` matches any blocked CLI credential, OAuth, token, SSH,
/// or OS keychain location on Windows, macOS, or Linux.
pub fn is_blocked_credential_path(path: &Path) -> bool {
    blocked_credential_reason(path).is_some()
}

fn normalize_for_matching(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s.to_lowercase()
}

fn check_against_real_user_dirs(path: &Path) -> Option<String> {
    let norm_path = normalize_for_matching(&path.to_string_lossy());

    if let Some(home) = dirs::home_dir() {
        let home_norm = normalize_for_matching(&home.to_string_lossy());
        let blocked_home_rel = [
            (".claude", "Claude CLI config/credentials directory"),
            (".claude.json", "Claude CLI state/auth file"),
            (".config/claude", "Claude CLI XDG config directory"),
            (".gemini", "Gemini CLI config/OAuth directory"),
            (".antigravity", "Antigravity CLI config/OAuth directory"),
            (".config/antigravity", "Antigravity CLI config directory"),
            (".config/gcloud", "Google Cloud CLI credentials directory"),
            (".ssh", "SSH keys directory"),
            (".gnupg", "GPG keyring directory"),
            (".aws", "AWS credentials directory"),
            (".netrc", "netrc credentials file"),
            ("library/keychains", "macOS Keychain directory"),
            ("library/application support/claude", "macOS Claude app data"),
            (
                "library/application support/antigravity",
                "macOS Antigravity app data",
            ),
            (".local/share/keyrings", "Linux desktop keyrings"),
        ];

        for (rel, reason) in blocked_home_rel {
            let prefix = format!("{home_norm}/{rel}");
            if norm_path == prefix || norm_path.starts_with(&format!("{prefix}/")) {
                return Some(reason.to_string());
            }
        }
        // Also catch `~/.config/claude*` prefix (e.g., `~/.config/claude-code`)
        let cfg_claude_prefix = format!("{home_norm}/.config/claude");
        if norm_path.starts_with(&cfg_claude_prefix) {
            return Some("Claude CLI XDG config directory".to_string());
        }
    }

    for dir_opt in [dirs::config_dir(), dirs::data_dir(), dirs::data_local_dir()] {
        if let Some(base) = dir_opt {
            let base_norm = normalize_for_matching(&base.to_string_lossy());
            for (sub, reason) in [
                ("claude", "OS app-data Claude directory"),
                ("antigravity", "OS app-data Antigravity directory"),
                ("gemini", "OS app-data Gemini directory"),
                ("google/gemini", "OS app-data Google Gemini directory"),
            ] {
                let prefix = format!("{base_norm}/{sub}");
                if norm_path == prefix || norm_path.starts_with(&format!("{prefix}/")) {
                    return Some(reason.to_string());
                }
            }
        }
    }

    None
}

fn check_normalized_credential_str(raw: &str) -> Option<String> {
    let norm = normalize_for_matching(raw);
    if norm.is_empty() {
        return None;
    }

    // Split into path segments for precise matching without false-positives on e.g. `CLAUDE.md`
    let segments: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }

    let filename = *segments.last().unwrap_or(&"");

    // 1. Exact sensitive credential filenames anywhere on disk
    let blocked_filenames = [
        ".credentials.json",
        ".claude.json",
        "oauth_creds.json",
        "google_accounts.json",
        "application_default_credentials.json",
        ".netrc",
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "id_dsa",
    ];
    if blocked_filenames.contains(&filename) {
        return Some(format!("blocked credential file `{filename}`"));
    }

    // 2. Unexpanded env-var / tilde prefixes across Unix & Windows
    let home_markers = [
        "~",
        "$home",
        "${home}",
        "%userprofile%",
        "$userprofile",
    ];
    if segments.len() >= 2 && home_markers.contains(&segments[0]) {
        let seg1 = segments[1];
        if seg1 == ".claude"
            || seg1 == ".claude.json"
            || seg1 == ".gemini"
            || seg1 == ".antigravity"
            || seg1 == ".ssh"
            || seg1 == ".gnupg"
            || seg1 == ".aws"
            || seg1 == ".netrc"
        {
            return Some(format!("blocked home credential location `{}/{}`", segments[0], seg1));
        }
        if seg1 == ".config" && segments.len() >= 3 {
            let seg2 = segments[2];
            if seg2.starts_with("claude")
                || seg2 == "gemini"
                || seg2 == "antigravity"
                || seg2 == "gcloud"
            {
                return Some(format!("blocked CLI config directory `.config/{seg2}`"));
            }
        }
    }

    let appdata_markers = ["%appdata%", "%localappdata%", "$appdata", "$localappdata"];
    if segments.len() >= 2 && appdata_markers.contains(&segments[0]) {
        let seg1 = segments[1];
        if seg1.starts_with("claude") || seg1 == "gemini" || seg1 == "antigravity" {
            return Some(format!("blocked Windows AppData CLI directory `{}/{}`", segments[0], seg1));
        }
        if seg1 == "google" && segments.get(2) == Some(&"gemini") {
            return Some("blocked Windows AppData Google Gemini directory".to_string());
        }
        if seg1 == "microsoft"
            && matches!(segments.get(2), Some(&"credentials") | Some(&"vault"))
        {
            return Some("blocked Windows Credential Manager store".to_string());
        }
    }

    // 3. Segment-level rules catching absolute paths on macOS, Linux, and Windows
    //    (e.g. /Users/alice/.claude/..., /home/bob/.gemini/..., C:/Users/alice/.antigravity/...)
    for (idx, &seg) in segments.iter().enumerate() {
        // Hidden CLI credential directories
        if seg == ".claude" {
            // Block `~/.claude` under user home (including `~/.claude/skills`) and any
            // credential/auth/token file under `.claude`, while allowing project-local
            // `<workspace>/.claude/skills/...` directories.
            let is_user_home_parent = (idx >= 2 && matches!(segments[idx - 2], "users" | "home"))
                || (idx >= 1 && segments[idx - 1] == "root");
            let is_workspace_skills =
                !is_user_home_parent && segments.get(idx + 1) == Some(&"skills");
            let has_sensitive_tail = segments[idx + 1..].iter().any(|s| {
                s.contains("credential")
                    || s.contains("token")
                    || s.contains("oauth")
                    || s.contains("auth")
                    || s.contains("session")
                    || s.contains("secret")
                    || s.contains("key")
            });
            if is_user_home_parent || !is_workspace_skills || has_sensitive_tail {
                return Some("blocked Claude CLI credentials/config directory (`.claude`)".to_string());
            }
        }

        if seg == ".gemini" {
            // Block `~/.gemini/*` globally (including `~/.gemini/skills`) and all non-skills
            // `.gemini` paths, while allowing project-local `<workspace>/.gemini/skills/...`.
            let is_user_home_parent = (idx >= 2 && matches!(segments[idx - 2], "users" | "home"))
                || (idx >= 1 && segments[idx - 1] == "root");
            let is_workspace_skills =
                !is_user_home_parent && segments.get(idx + 1) == Some(&"skills");
            let has_sensitive_tail = segments[idx + 1..].iter().any(|s| {
                s.contains("credential")
                    || s.contains("oauth")
                    || s.contains("token")
                    || s.contains("secret")
                    || s.contains("google_accounts")
            });
            if is_user_home_parent || !is_workspace_skills || has_sensitive_tail {
                return Some("blocked Gemini CLI OAuth/config directory (`.gemini`)".to_string());
            }
        }

        if seg == ".antigravity" {
            return Some("blocked Antigravity CLI OAuth/config directory (`.antigravity`)".to_string());
        }

        if seg == ".ssh" {
            return Some("blocked SSH keys directory (`.ssh`)".to_string());
        }

        if seg == ".gnupg" {
            return Some("blocked GPG keyring directory (`.gnupg`)".to_string());
        }

        if seg == ".aws" {
            return Some("blocked AWS credentials directory (`.aws`)".to_string());
        }

        // `.config/claude*`, `.config/gcloud`, `.config/antigravity`, `.config/gemini`
        if seg == ".config" {
            if let Some(&next) = segments.get(idx + 1) {
                if next.starts_with("claude")
                    || next == "gcloud"
                    || next == "antigravity"
                    || next == "gemini"
                {
                    return Some(format!("blocked CLI config directory `.config/{next}`"));
                }
            }
        }

        // Windows AppData/Roaming/... or AppData/Local/...
        if seg == "appdata" {
            if let Some(&tier) = segments.get(idx + 1) {
                if tier == "roaming" || tier == "local" {
                    if let Some(&app) = segments.get(idx + 2) {
                        if app.starts_with("claude") || app == "antigravity" || app == "gemini" {
                            return Some(format!("blocked Windows AppData `{tier}/{app}`"));
                        }
                        if app == "google" && segments.get(idx + 3) == Some(&"gemini") {
                            return Some("blocked Windows AppData Google Gemini directory".to_string());
                        }
                        if app == "microsoft"
                            && matches!(segments.get(idx + 3), Some(&"credentials") | Some(&"vault"))
                        {
                            return Some("blocked Windows Credential Manager store".to_string());
                        }
                    }
                }
            }
        }

        // macOS ~/Library/Keychains and ~/Library/Application Support/{Claude,Antigravity}
        if seg == "library" {
            if let Some(&next) = segments.get(idx + 1) {
                if next == "keychains" {
                    return Some("blocked macOS Keychains directory".to_string());
                }
                if next == "application support" {
                    if let Some(&app) = segments.get(idx + 2) {
                        if app.starts_with("claude") || app == "antigravity" || app == "gemini" {
                            return Some(format!("blocked macOS Application Support `{app}`"));
                        }
                    }
                }
            }
        }

        // Linux ~/.local/share/keyrings
        if seg == ".local"
            && segments.get(idx + 1) == Some(&"share")
            && segments.get(idx + 2) == Some(&"keyrings")
        {
            return Some("blocked Linux desktop keyrings directory".to_string());
        }
    }

    None
}

fn contains_parent_traversal(path: &Path) -> bool {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return true;
    }
    // Also catch Windows-style `..` traversal when evaluated on Unix
    let raw = path.to_string_lossy();
    raw.split(['/', '\\']).any(|seg| seg == "..")
}

/// Validates that `workspace_root` is a non-empty, existing, non-credential directory on disk
/// with no `..` traversal, returning its canonical path.
pub fn validate_workspace_dir(workspace_root: &Path) -> Result<PathBuf, ComplianceError> {
    let raw = workspace_root.to_string_lossy();
    if raw.trim().is_empty() {
        return Err(ComplianceError::InvalidWorkspace {
            path: String::new(),
            reason: "workspace directory path is empty".to_string(),
        });
    }

    if contains_parent_traversal(workspace_root) {
        return Err(ComplianceError::PathTraversal {
            path: raw.to_string(),
        });
    }

    if let Some(reason) = blocked_credential_reason(workspace_root) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: raw.to_string(),
            reason,
        });
    }

    let canon_ws = std::fs::canonicalize(workspace_root).map_err(|e| {
        let reason = if e.kind() == std::io::ErrorKind::NotFound {
            "workspace directory does not exist on disk".to_string()
        } else {
            e.to_string()
        };
        ComplianceError::InvalidWorkspace {
            path: raw.to_string(),
            reason,
        }
    })?;

    if !canon_ws.is_dir() {
        return Err(ComplianceError::InvalidWorkspace {
            path: raw.to_string(),
            reason: "workspace path exists but is not a directory".to_string(),
        });
    }

    if let Some(reason) = blocked_credential_reason(&canon_ws) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: canon_ws.to_string_lossy().to_string(),
            reason,
        });
    }

    Ok(canon_ws)
}

/// Validates that `target_path` resolves strictly within `workspace_root` and does NOT touch
/// any blocked credential/OAuth/keychain path.
///
/// - Rejects any `..` path traversal.
/// - Rejects symlinks (existing or dangling) that escape `workspace_root` or point to blocked paths.
/// - If `allow_missing_leaf` is `true`, non-existent leaf paths are permitted provided their
///   nearest existing ancestor canonicalizes inside `workspace_root`.
pub fn validate_workspace_path(
    workspace_root: &Path,
    target_path: &Path,
    allow_missing_leaf: bool,
) -> Result<PathBuf, ComplianceError> {
    let canon_ws = validate_workspace_dir(workspace_root)?;

    if contains_parent_traversal(target_path) {
        return Err(ComplianceError::PathTraversal {
            path: target_path.to_string_lossy().to_string(),
        });
    }

    if let Some(reason) = blocked_credential_reason(target_path) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: target_path.to_string_lossy().to_string(),
            reason,
        });
    }

    let joined = if target_path.is_absolute() {
        target_path.to_path_buf()
    } else if target_path.as_os_str().is_empty() || target_path == Path::new(".") {
        canon_ws.clone()
    } else {
        canon_ws.join(target_path)
    };

    if let Some(reason) = blocked_credential_reason(&joined) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: target_path.to_string_lossy().to_string(),
            reason,
        });
    }

    // Case 1: Path exists (or is a symlink, including a dangling symlink)
    if joined.symlink_metadata().is_ok() {
        match std::fs::canonicalize(&joined) {
            Ok(canon_target) => {
                if let Some(reason) = blocked_credential_reason(&canon_target) {
                    return Err(ComplianceError::BlockedCredentialPath {
                        path: target_path.to_string_lossy().to_string(),
                        reason,
                    });
                }
                if !canon_target.starts_with(&canon_ws) {
                    return Err(ComplianceError::OutsideWorkspace {
                        path: target_path.to_string_lossy().to_string(),
                        workspace: canon_ws.to_string_lossy().to_string(),
                    });
                }
                return Ok(canon_target);
            }
            Err(_) => {
                // Dangling symlink: inspect link target and reject escapes/blocked paths.
                if let Ok(link_target) = std::fs::read_link(&joined) {
                    let resolved_link = if link_target.is_absolute() {
                        link_target
                    } else {
                        joined
                            .parent()
                            .map(|p| p.join(&link_target))
                            .unwrap_or(link_target)
                    };
                    if let Some(reason) = blocked_credential_reason(&resolved_link) {
                        return Err(ComplianceError::BlockedCredentialPath {
                            path: target_path.to_string_lossy().to_string(),
                            reason,
                        });
                    }
                    return Err(ComplianceError::OutsideWorkspace {
                        path: target_path.to_string_lossy().to_string(),
                        workspace: canon_ws.to_string_lossy().to_string(),
                    });
                }
                return Err(ComplianceError::OutsideWorkspace {
                    path: target_path.to_string_lossy().to_string(),
                    workspace: canon_ws.to_string_lossy().to_string(),
                });
            }
        }
    }

    // Case 2: Path does not exist yet. Walk up until we find the nearest existing ancestor.
    let mut cursor = joined.as_path();
    let mut missing_tail: Vec<std::ffi::OsString> = Vec::new();

    while cursor.symlink_metadata().is_err() {
        if let Some(name) = cursor.file_name() {
            missing_tail.push(name.to_os_string());
        } else {
            return Err(ComplianceError::OutsideWorkspace {
                path: target_path.to_string_lossy().to_string(),
                workspace: canon_ws.to_string_lossy().to_string(),
            });
        }
        match cursor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
            _ => {
                return Err(ComplianceError::OutsideWorkspace {
                    path: target_path.to_string_lossy().to_string(),
                    workspace: canon_ws.to_string_lossy().to_string(),
                });
            }
        }
    }

    let canon_ancestor = std::fs::canonicalize(cursor).map_err(|_| {
        ComplianceError::OutsideWorkspace {
            path: target_path.to_string_lossy().to_string(),
            workspace: canon_ws.to_string_lossy().to_string(),
        }
    })?;

    if let Some(reason) = blocked_credential_reason(&canon_ancestor) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: target_path.to_string_lossy().to_string(),
            reason,
        });
    }

    if !canon_ancestor.starts_with(&canon_ws) {
        return Err(ComplianceError::OutsideWorkspace {
            path: target_path.to_string_lossy().to_string(),
            workspace: canon_ws.to_string_lossy().to_string(),
        });
    }

    let mut final_path = canon_ancestor;
    for component in missing_tail.into_iter().rev() {
        final_path.push(component);
    }

    if let Some(reason) = blocked_credential_reason(&final_path) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: target_path.to_string_lossy().to_string(),
            reason,
        });
    }

    if !final_path.starts_with(&canon_ws) {
        return Err(ComplianceError::OutsideWorkspace {
            path: target_path.to_string_lossy().to_string(),
            workspace: canon_ws.to_string_lossy().to_string(),
        });
    }

    if !allow_missing_leaf {
        return Err(ComplianceError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("path does not exist: {}", target_path.display()),
        )));
    }

    Ok(final_path)
}

/// Classifies a CLI tool name into `ReadOnly` vs `SideEffect` per DESIGN.md §2.6.
pub fn classify_tool_category(tool_name: &str) -> ToolCategory {
    let lower = tool_name.trim().to_lowercase();
    match lower.as_str() {
        "read" | "glob" | "grep" | "ls" | "websearch" | "webfetch" | "web_search"
        | "web_fetch" | "list_dir" | "find_files" | "read_file" | "view_file" | "search" => {
            ToolCategory::ReadOnly
        }
        _ => ToolCategory::SideEffect,
    }
}

fn is_write_or_mutating_tool(tool_name: &str) -> bool {
    let lower = tool_name.trim().to_lowercase();
    if matches!(
        lower.as_str(),
        "write"
            | "edit"
            | "multiedit"
            | "multi_edit"
            | "notebookedit"
            | "notebook_edit"
            | "write_file"
            | "edit_file"
            | "create_file"
            | "delete_file"
            | "remove_file"
            | "move_file"
            | "copy_file"
            | "patch"
            | "apply_patch"
            | "save_file"
    ) {
        return true;
    }

    // Catch MCP or custom tools with mutating verbs in their names
    let mutating_keywords = [
        "write", "edit", "delete", "remove", "create", "patch", "move", "rename", "mkdir",
        "chmod", "chown", "truncate",
    ];
    mutating_keywords.iter().any(|kw| lower.contains(kw))
}

fn is_shell_tool(tool_name: &str) -> bool {
    let lower = tool_name.trim().to_lowercase();
    matches!(
        lower.as_str(),
        "bash" | "shell" | "sh" | "zsh" | "powershell" | "cmd" | "run_command" | "exec" | "terminal"
    ) || lower.contains("bash")
        || lower.contains("shell")
        || lower.contains("exec")
}

const PATH_INPUT_KEYS: &[&str] = &[
    "file_path",
    "filepath",
    "path",
    "paths",
    "target_path",
    "target",
    "source_path",
    "source",
    "dest_path",
    "destination",
    "directory",
    "dir",
    "cwd",
    "working_directory",
    "notebook_path",
    "old_path",
    "new_path",
    "filename",
    "file",
    "files",
];

const COMMAND_INPUT_KEYS: &[&str] = &["command", "cmd", "script", "shell_command"];

/// Keys whose values are file *content* or edit text, never paths. agy's `edit_file` sends
/// `Edits: [{ Target: "<old code>", Replacement: "<new code>" }]`, and `target` is also a path
/// key, so without this a line like `require("../../src/x")` was blocked as path traversal.
const CONTENT_INPUT_KEYS: &[&str] = &[
    "edits",
    "content",
    "codecontent",
    "replacement",
    "replacementcontent",
    "targetcontent",
    "old_string",
    "new_string",
    "text",
];

/// Extracts all candidate file/directory paths from a tool's JSON input payload.
pub fn extract_tool_paths(input_json: &JsonValue) -> Vec<String> {
    let mut out = Vec::new();
    collect_paths_recursive(input_json, &mut out);
    out
}

/// A real path never holds a newline or a double quote (both invalid in Windows names);
/// such a value is code under a path-like key (e.g. an edit chunk's `Target`), not a path.
fn looks_like_code(s: &str) -> bool {
    s.contains('\n') || s.contains('"')
}

fn collect_paths_recursive(value: &JsonValue, out: &mut Vec<String>) {
    match value {
        JsonValue::Object(map) => {
            for (k, v) in map {
                let k_lower = k.to_lowercase();
                if CONTENT_INPUT_KEYS.contains(&k_lower.as_str()) {
                    continue;
                }
                if PATH_INPUT_KEYS.contains(&k_lower.as_str()) {
                    match v {
                        JsonValue::String(s) if !s.trim().is_empty() && !looks_like_code(s) => {
                            out.push(s.trim().to_string());
                        }
                        JsonValue::Array(arr) => {
                            for item in arr {
                                if let Some(s) = item.as_str() {
                                    if !s.trim().is_empty() && !looks_like_code(s) {
                                        out.push(s.trim().to_string());
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    collect_paths_recursive(v, out);
                }
            }
        }
        JsonValue::Array(arr) => {
            for item in arr {
                collect_paths_recursive(item, out);
            }
        }
        _ => {}
    }
}

fn collect_commands_recursive(value: &JsonValue, out: &mut Vec<String>) {
    match value {
        JsonValue::Object(map) => {
            for (k, v) in map {
                let k_lower = k.to_lowercase();
                if COMMAND_INPUT_KEYS.contains(&k_lower.as_str()) {
                    if let Some(s) = v.as_str() {
                        if !s.trim().is_empty() {
                            out.push(s.to_string());
                        }
                    }
                } else if k_lower == "args" || k_lower == "arguments" {
                    if let Some(arr) = v.as_array() {
                        let joined = arr
                            .iter()
                            .filter_map(|x| x.as_str())
                            .collect::<Vec<_>>()
                            .join(" ");
                        if !joined.trim().is_empty() {
                            out.push(joined);
                        }
                    }
                } else {
                    collect_commands_recursive(v, out);
                }
            }
        }
        JsonValue::Array(arr) => {
            for item in arr {
                collect_commands_recursive(item, out);
            }
        }
        _ => {}
    }
}

/// Splits a shell command string into whitespace/shell-operator separated tokens
/// while stripping surrounding single/double quotes.
fn tokenize_shell_command(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = cmd.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '\\' if !in_single => {
                // Keep backslash if followed by path char (Windows paths) or escape next char
                if let Some(&next) = chars.peek() {
                    if next == ' ' || next == '"' || next == '\'' {
                        current.push(chars.next().unwrap());
                    } else {
                        current.push(c);
                    }
                } else {
                    current.push(c);
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            ';' | '|' | '&' if !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push(c.to_string());
            }
            '>' if !in_single && !in_double => {
                // Handle `>>` and `1>`, `2>`, `&>`
                if current == "1" || current == "2" || current == "&" {
                    current.clear();
                } else if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                if chars.peek() == Some(&'>') {
                    chars.next();
                    tokens.push(">>".to_string());
                } else if chars.peek() == Some(&'|') {
                    chars.next();
                    tokens.push(">|".to_string());
                } else {
                    tokens.push(">".to_string());
                }
            }
            _ => current.push(c),
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

/// Maximum nesting depth for `bash -c "..."` / `powershell -Command "..."` re-inspection.
const MAX_NESTED_SHELL_DEPTH: usize = 3;

/// Returns `true` for a cmd.exe-style switch such as `/s`, `/q`, `/f`, `/?` (not a path).
fn is_cmd_switch(arg: &str) -> bool {
    let rest = match arg.strip_prefix('/') {
        Some(r) => r,
        None => return false,
    };
    !rest.is_empty()
        && rest.len() <= 3
        && rest.chars().all(|c| c.is_ascii_alphabetic() || c == '?' || c == ':')
}

fn destructive(command: &str, reason: &str) -> ComplianceError {
    ComplianceError::DestructiveCommand {
        command: command.chars().take(200).collect(),
        reason: reason.to_string(),
    }
}

/// Protected branch names that agents may never push to directly.
const PROTECTED_BRANCHES: &[&str] = &["main", "master"];

fn refspec_targets_protected_branch(refspec: &str) -> bool {
    let dest = refspec.rsplit(':').next().unwrap_or(refspec);
    let dest = dest.trim_start_matches('+');
    let dest = dest.strip_prefix("refs/heads/").unwrap_or(dest);
    PROTECTED_BRANCHES.contains(&dest)
}

/// Blocks destructive git / GitHub / Roblox-publishing commands for every agent, including
/// agents in autonomous mode (mech-agent-kit AGENTS.md §10–§11: no force-push, no
/// `git reset --hard`, no history rewriting, no publishing without the human).
///
/// This is a best-effort command-line check. It cannot see what a script file does when it
/// runs, so GitHub branch protection on `main` must stay enabled as the server-side guard.
fn check_destructive_segment(
    full_command: &str,
    cmd_name: &str,
    args: &[&str],
) -> Result<(), ComplianceError> {
    let lower_args: Vec<String> = args.iter().map(|a| a.to_ascii_lowercase()).collect();
    let has = |flag: &str| lower_args.iter().any(|a| a == flag);
    let has_prefix = |p: &str| lower_args.iter().any(|a| a.starts_with(p));

    match cmd_name {
        "git" | "git.exe" => {
            // Skip global options to find the subcommand (`git -C dir -c k=v push ...`).
            let mut i = 0;
            while i < lower_args.len() {
                let a = lower_args[i].as_str();
                if a == "-c" || a == "--git-dir" || a == "--work-tree" || a == "--namespace" {
                    i += 2;
                    continue;
                }
                if a.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            // `-C` is case-sensitive in git; `lower_args` lowered it to `-c`, which the
            // branch above already treats the same way (both take one value).
            let Some(sub) = lower_args.get(i).map(String::as_str) else {
                return Ok(());
            };
            let rest: Vec<&str> = lower_args[i + 1..].iter().map(String::as_str).collect();
            let orig_rest: &[&str] = &args[(i + 1).min(args.len())..];
            let rest_has = |f: &str| rest.iter().any(|a| *a == f);
            let short_flag_has = |c: char| {
                rest.iter().any(|a| {
                    a.starts_with('-') && !a.starts_with("--") && a[1..].chars().any(|x| x == c)
                })
            };
            match sub {
                "push" => {
                    if rest.iter().any(|a| {
                        a.starts_with("--force")
                            || *a == "--mirror"
                            || *a == "--delete"
                            || *a == "--prune"
                    }) || short_flag_has('f')
                        || short_flag_has('d')
                    {
                        return Err(destructive(
                            full_command,
                            "force-push / remote branch deletion is not allowed for agents",
                        ));
                    }
                    let positional: Vec<&&str> =
                        rest.iter().filter(|a| !a.starts_with('-')).collect();
                    // `git push origin +branch` or `git push origin :branch` (delete)
                    if positional
                        .iter()
                        .skip(1)
                        .any(|r| r.starts_with('+') || r.starts_with(':'))
                    {
                        return Err(destructive(
                            full_command,
                            "forced or deleting refspec is not allowed for agents",
                        ));
                    }
                    if positional.iter().skip(1).any(|r| refspec_targets_protected_branch(r)) {
                        return Err(destructive(
                            full_command,
                            "direct push to main is not allowed; open a PR and let the merge queue merge it",
                        ));
                    }
                }
                "reset" if rest_has("--hard") || rest_has("--merge") || rest_has("--keep") => {
                    return Err(destructive(full_command, "`git reset --hard` discards work"));
                }
                "clean" if rest_has("--force") || short_flag_has('f') => {
                    return Err(destructive(full_command, "`git clean -f` deletes untracked files"));
                }
                "branch"
                    if (rest_has("-d") || rest_has("--delete"))
                        && (rest_has("--force") || rest_has("-f"))
                        || orig_rest
                            .iter()
                            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('D')) =>
                {
                    return Err(destructive(full_command, "force-deleting a branch is not allowed"));
                }
                "checkout" | "switch" if rest_has("--force") || rest_has("-f") || rest_has("--discard-changes") => {
                    return Err(destructive(full_command, "forced checkout discards uncommitted work"));
                }
                "worktree" if rest.first() == Some(&"remove") && (rest_has("--force") || rest_has("-f")) => {
                    return Err(destructive(full_command, "forced worktree removal discards uncommitted work"));
                }
                "filter-branch" | "filter-repo" => {
                    return Err(destructive(full_command, "history rewriting is not allowed"));
                }
                "reflog" if rest.first() == Some(&"expire") || rest.first() == Some(&"delete") => {
                    return Err(destructive(full_command, "reflog deletion is not allowed"));
                }
                "update-ref" if rest_has("-d") => {
                    return Err(destructive(full_command, "deleting refs is not allowed"));
                }
                "stash" if rest.first() == Some(&"clear") => {
                    return Err(destructive(full_command, "`git stash clear` deletes stashed work"));
                }
                _ => {}
            }
        }
        "gh" | "gh.exe" => {
            let sub: Vec<&str> = lower_args
                .iter()
                .map(String::as_str)
                .filter(|a| !a.starts_with('-'))
                .take(2)
                .collect();
            if sub.first() == Some(&"pr") && sub.get(1) == Some(&"merge") {
                return Err(destructive(
                    full_command,
                    if has("--admin") {
                        "`gh pr merge --admin` bypasses branch protection"
                    } else {
                        "agents do not merge PRs; the human merges from AgentDesk's PR panel, one at a time"
                    },
                ));
            }
            if sub.get(1) == Some(&"delete") && matches!(sub.first(), Some(&"repo") | Some(&"release")) {
                return Err(destructive(full_command, "deleting GitHub repos/releases is not allowed"));
            }
            if sub.first() == Some(&"api")
                && lower_args.windows(2).any(|w| {
                    (w[0] == "-x" || w[0] == "--method") && matches!(w[1].as_str(), "delete" | "put" | "patch")
                })
            {
                return Err(destructive(
                    full_command,
                    "mutating `gh api` calls (DELETE/PUT/PATCH) need the human",
                ));
            }
        }
        "rojo" | "rojo.exe" if lower_args.first().map(String::as_str) == Some("upload") => {
            return Err(destructive(full_command, "publishing the place needs the human"));
        }
        "rbxcloud" | "rbxcloud.exe" if has("publish") || has("delete") || has_prefix("datastore") => {
            return Err(destructive(
                full_command,
                "Roblox Open Cloud publish / DataStore changes need the human",
            ));
        }
        "mantle" | "mantle.exe" if has("deploy") || has("destroy") => {
            return Err(destructive(full_command, "deploying the experience needs the human"));
        }
        _ => {}
    }

    // Any direct Roblox Open Cloud call (place publishing, DataStores, Developer Products)
    // from a shell tool is human-only.
    if matches!(
        cmd_name,
        "curl" | "curl.exe" | "wget" | "invoke-webrequest" | "invoke-restmethod" | "iwr" | "irm" | "http" | "xh"
    ) && lower_args.iter().any(|a| a.contains("apis.roblox.com"))
    {
        return Err(destructive(
            full_command,
            "Roblox Open Cloud API calls (publish, DataStores, products) need the human",
        ));
    }

    Ok(())
}

fn check_shell_command_compliance(workspace_root: &Path, command: &str) -> Result<(), ComplianceError> {
    check_shell_command_compliance_depth(workspace_root, command, 0)
}

fn check_shell_command_compliance_depth(
    workspace_root: &Path,
    command: &str,
    depth: usize,
) -> Result<(), ComplianceError> {
    let tokens = tokenize_shell_command(command);

    // 1. Check EVERY token (and `key=value` RHS like `of=/path` or `--file=/path`) for blocked credential paths
    for token in &tokens {
        let candidate = token.trim_matches(|c| c == '"' || c == '\'' || c == '`');
        if candidate.is_empty() {
            continue;
        }
        if let Some(reason) = blocked_credential_reason(Path::new(candidate)) {
            return Err(ComplianceError::BlockedCredentialPath {
                path: candidate.to_string(),
                reason,
            });
        }
        if let Some((_, rhs)) = candidate.split_once('=') {
            if let Some(reason) = blocked_credential_reason(Path::new(rhs)) {
                return Err(ComplianceError::BlockedCredentialPath {
                    path: rhs.to_string(),
                    reason,
                });
            }
        }
        // Check if relative path inside workspace is a symlink pointing to a blocked credential path
        if !candidate.starts_with('-') && !matches!(candidate, ">" | ">>" | ">|" | ";" | "|" | "&") {
            let joined = if Path::new(candidate).is_absolute() {
                PathBuf::from(candidate)
            } else {
                workspace_root.join(candidate)
            };
            if joined.symlink_metadata().is_ok() {
                if let Some(reason) = blocked_credential_reason(&joined) {
                    return Err(ComplianceError::BlockedCredentialPath {
                        path: candidate.to_string(),
                        reason,
                    });
                }
            }
        }
    }

    // 2. Check redirection targets (`> target`, `>> target`, `>| target`) for out-of-workspace writes
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if matches!(tok, ">" | ">>" | ">|") {
            if let Some(target) = tokens.get(i + 1) {
                let target_clean = target.trim();
                // Allow standard `/dev/null` sink
                if target_clean != "/dev/null"
                    && !target_clean.starts_with('&')
                    && !target_clean.is_empty()
                {
                    validate_workspace_path(workspace_root, Path::new(target_clean), true)?;
                }
            }
            i += 2;
            continue;
        }

        // Check `dd of=<target>`
        if let Some(of_target) = tok.strip_prefix("of=") {
            if of_target != "/dev/null" && !of_target.is_empty() {
                validate_workspace_path(workspace_root, Path::new(of_target), true)?;
            }
        }

        i += 1;
    }

    // 3. Check segments split by `;`, `|`, `&` for mutating shell commands writing outside workspace
    for segment in tokens.split(|t| matches!(t.as_str(), ";" | "|" | "&")) {
        if segment.is_empty() {
            continue;
        }
        // Skip env assignments like `FOO=bar` at start of command
        let mut cmd_idx = 0;
        while cmd_idx < segment.len() && segment[cmd_idx].contains('=') {
            cmd_idx += 1;
        }
        let Some(cmd_name_raw) = segment.get(cmd_idx) else {
            continue;
        };
        let cmd_name = Path::new(cmd_name_raw)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(cmd_name_raw)
            .to_lowercase();

        let args: Vec<&str> = segment[cmd_idx + 1..]
            .iter()
            .map(|s| s.as_str())
            .take_while(|s| !matches!(*s, ">" | ">>" | ">|"))
            .collect();

        // 3a. Destructive git / GitHub / publishing commands (always enforced).
        check_destructive_segment(command, &cmd_name, &args)?;

        // 3b. Re-inspect nested shells: `bash -c "..."`, `powershell -Command "..."`, `cmd /c ...`.
        if depth < MAX_NESTED_SHELL_DEPTH {
            let is_nested_shell = matches!(
                cmd_name.as_str(),
                "bash" | "sh" | "zsh" | "dash" | "bash.exe" | "sh.exe" | "pwsh" | "pwsh.exe"
                    | "powershell" | "powershell.exe" | "cmd" | "cmd.exe"
            );
            if is_nested_shell {
                if let Some(pos) = args.iter().position(|a| {
                    let l = a.to_ascii_lowercase();
                    l == "-c" || l == "-command" || l == "/c" || l == "/k" || l == "-encodedcommand" || l == "-ec"
                }) {
                    let flag = args[pos].to_ascii_lowercase();
                    if flag == "-encodedcommand" || flag == "-ec" {
                        return Err(destructive(
                            command,
                            "encoded PowerShell commands cannot be inspected",
                        ));
                    }
                    let inner = args[pos + 1..].join(" ");
                    if !inner.trim().is_empty() {
                        check_shell_command_compliance_depth(workspace_root, &inner, depth + 1)?;
                    }
                }
            }
        }

        match cmd_name.as_str() {
            // Windows cmd.exe / PowerShell deletes and writes (and their aliases).
            "del" | "erase" | "rd" | "remove-item" | "ri" | "rmdir.exe" | "set-content" | "add-content"
            | "out-file" | "new-item" | "ni" | "clear-content" => {
                let mut skip_next = false;
                for arg in args {
                    if skip_next {
                        skip_next = false;
                        continue;
                    }
                    let l = arg.to_ascii_lowercase();
                    // PowerShell parameters that take a non-path value.
                    if matches!(l.as_str(), "-value" | "-itemtype" | "-encoding" | "-filter" | "-include" | "-exclude") {
                        skip_next = true;
                        continue;
                    }
                    if arg.starts_with('-') || arg.is_empty() || is_cmd_switch(arg) {
                        continue;
                    }
                    validate_workspace_path(workspace_root, Path::new(arg), true)?;
                }
            }
            "copy" | "xcopy" | "robocopy" | "move" | "copy-item" | "cpi" | "move-item" | "mi"
            | "rename-item" | "rni" => {
                let positional: Vec<&str> = args
                    .into_iter()
                    .filter(|a| !a.starts_with('-') && !a.is_empty() && !is_cmd_switch(a))
                    .collect();
                if let Some(&dest) = positional.last() {
                    if positional.len() >= 2 {
                        validate_workspace_path(workspace_root, Path::new(dest), true)?;
                    }
                }
            }
            "rm" | "rmdir" | "touch" | "mkdir" | "truncate" | "chmod" | "chown" | "tee" => {
                for arg in args {
                    if arg.starts_with('-') || arg.is_empty() {
                        continue;
                    }
                    // For chmod/chown, skip mode/owner argument when it doesn't look like a path
                    if (cmd_name == "chmod" || cmd_name == "chown")
                        && !arg.contains('/')
                        && !arg.contains('\\')
                        && !arg.contains('.')
                    {
                        continue;
                    }
                    validate_workspace_path(workspace_root, Path::new(arg), true)?;
                }
            }
            "cp" | "mv" | "ln" => {
                // Destination is the last non-flag argument; also verify no source is blocked
                let positional: Vec<&str> = args
                    .into_iter()
                    .filter(|a| !a.starts_with('-') && !a.is_empty())
                    .collect();
                if let Some(&dest) = positional.last() {
                    if positional.len() >= 2 {
                        validate_workspace_path(workspace_root, Path::new(dest), true)?;
                    }
                }
            }
            "sed" => {
                let has_inplace = args.iter().any(|a| *a == "-i" || a.starts_with("-i"));
                if has_inplace {
                    if let Some(&target) = args.iter().rfind(|a| !a.starts_with('-')) {
                        validate_workspace_path(workspace_root, Path::new(target), true)?;
                    }
                }
            }
            _ => {}
        }
    }

    Ok(())
}

/// Enforces hard compliance rules on any tool call before approval or auto-execution
/// (stays active even when an agent has `autonomous_mode = true`).
///
/// Inspects `file_path`, `path`, `paths`, `command`, and related arguments:
/// 1. Blocks ANY access (read or write) to CLI credential/OAuth/token/SSH/keychain paths.
/// 2. Blocks ANY write/mutating tool or shell write command targeting paths outside `workspace_root`
///    or escaping via `..` traversal or symlinks.
pub fn check_tool_input_compliance(
    workspace_root: &Path,
    tool_name: &str,
    input_json: &JsonValue,
) -> Result<(), ComplianceError> {
    let extracted_paths = extract_tool_paths(input_json);
    let mutating = is_write_or_mutating_tool(tool_name);
    let is_shell = is_shell_tool(tool_name);

    for raw_path in &extracted_paths {
        let p = Path::new(raw_path);

        // Rule 1: Hard-block credential paths for ALL tools (read and write).
        if let Some(reason) = blocked_credential_reason(p) {
            return Err(ComplianceError::BlockedCredentialPath {
                path: raw_path.clone(),
                reason,
            });
        }

        // Also check symlink target if path is relative to workspace.
        if !p.is_absolute() {
            let joined = workspace_root.join(p);
            if let Some(reason) = blocked_credential_reason(&joined) {
                return Err(ComplianceError::BlockedCredentialPath {
                    path: raw_path.clone(),
                    reason,
                });
            }
        }

        // Rule 2: Reject path traversal on any path argument.
        if contains_parent_traversal(p) {
            return Err(ComplianceError::PathTraversal {
                path: raw_path.clone(),
            });
        }

        // Rule 3: For write/mutating tools (and shell `cwd`), enforce strict workspace containment.
        if mutating || is_shell {
            validate_workspace_path(workspace_root, p, true)?;
        }
    }

    // Rule 4: Inspect shell command strings for blocked credential access & out-of-workspace writes.
    let mut commands = Vec::new();
    collect_commands_recursive(input_json, &mut commands);
    for cmd in commands {
        check_shell_command_compliance(workspace_root, &cmd)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn test_edit_text_with_relative_require_is_not_a_path() {
        let ws = tempdir().unwrap();
        let file = ws.path().join("tests").join("spec.luau");
        let input = json!({
            "TargetFile": file.to_string_lossy(),
            "Edits": [{
                "Target": "local Parts = require(\"../../src/shared/Data/Parts\")",
                "Replacement": "local Balance = require(\"../../src/shared/Data/Balance\")"
            }]
        });
        assert!(check_tool_input_compliance(ws.path(), "edit_file", &input).is_ok());
        // Same code under a path key in another chunk shape (agy multi-replace) is not a path.
        let chunk = json!({
            "TargetFile": file.to_string_lossy(),
            "Chunks": [{ "Target": "local A = require(\"../../src/a\")\nlocal B = require(\"../../src/b\")" }]
        });
        assert!(check_tool_input_compliance(ws.path(), "edit_file", &chunk).is_ok());
        // A real traversal in a path argument is still blocked.
        let bad = json!({ "path": "../outside.txt" });
        assert!(check_tool_input_compliance(ws.path(), "edit_file", &bad).is_err());
    }

    #[test]
    fn test_blocked_credential_paths_cross_platform() {
        let blocked = [
            "~/.claude/.credentials.json",
            "~/.claude/credentials.json",
            "~/.claude/oauth_tokens.json",
            "~/.claude.json",
            "~/.config/claude/credentials.json",
            "~/.config/claude-code/auth.json",
            "~/.gemini/oauth_creds.json",
            "~/.gemini/settings.json",
            "~/.antigravity/auth.json",
            "~/.antigravity/tokens/session.json",
            r"%APPDATA%\Claude\credentials.json",
            r"%APPDATA%\Claude",
            r"%LOCALAPPDATA%\Antigravity\token.cache",
            r"%USERPROFILE%\.claude\.credentials.json",
            r"%USERPROFILE%\.claude",
            r"%USERPROFILE%\.gemini\oauth_creds.json",
            r"%USERPROFILE%\.antigravity\auth.json",
            r"C:\Users\Alice\AppData\Roaming\Claude\config.json",
            r"C:\Users\Alice\AppData\Local\Microsoft\Credentials\cred1",
            r"C:\Users\Alice\.claude\.credentials.json",
            "/Users/alice/.claude/.credentials.json",
            "/Users/alice/.claude.json",
            "/Users/alice/Library/Keychains/login.keychain-db",
            "/Users/alice/Library/Application Support/Claude/Cookies",
            "/home/bob/.gemini/google_accounts.json",
            "/home/bob/.local/share/keyrings/login.keyring",
            "/home/bob/.ssh/id_ed25519",
            "/home/bob/.aws/credentials",
            "/home/bob/.config/gcloud/application_default_credentials.json",
        ];

        for path_str in blocked {
            assert!(
                is_blocked_credential_path(Path::new(path_str)),
                "Expected credential path to be BLOCKED: {path_str}"
            );
        }
    }

    #[test]
    fn test_allowed_normal_workspace_paths() {
        let allowed = [
            "/tmp/workspace/CLAUDE.md",
            "/tmp/workspace/AGENTS.md",
            "/tmp/workspace/src/main.rs",
            "/tmp/workspace/src/backends/claude_code.rs",
            "/tmp/workspace/docs/gemini_notes.md",
            "CLAUDE.md",
            "AGENTS.md",
            "src/compliance/path_guard.rs",
        ];

        for path_str in allowed {
            assert!(
                !is_blocked_credential_path(Path::new(path_str)),
                "Expected normal workspace path to be ALLOWED: {path_str}"
            );
        }
    }

    /// On Windows `Path::is_absolute()` is false for root-relative (`\Windows\x`, `/etc/hosts`) and
    /// drive-relative (`C:x`) paths, so they must not be treated as workspace-relative.
    #[test]
    fn test_root_and_drive_relative_paths_are_not_inside_workspace() {
        let ws = tempdir().unwrap();
        let mut cases = vec!["/etc/hosts", "/agentdesk-guard-probe/new.txt"];
        if cfg!(windows) {
            cases.extend([
                r"\Windows\System32\drivers\etc\hosts",
                r"\agentdesk-guard-probe\new.txt",
                "C:agentdesk-guard-probe.txt",
                "Z:agentdesk-guard-probe.txt",
            ]);
        }
        for raw in cases {
            assert!(
                validate_workspace_path(ws.path(), Path::new(raw), true).is_err(),
                "validate_workspace_path accepted {raw}"
            );
            assert!(
                check_tool_input_compliance(
                    ws.path(),
                    "Write",
                    &serde_json::json!({"file_path": raw, "content": "x"})
                )
                .is_err(),
                "check_tool_input_compliance accepted Write to {raw}"
            );
        }
    }

    #[test]
    fn test_validate_workspace_path_containment_traversal_and_symlinks() {
        let ws = tempdir().unwrap();
        let outside = tempdir().unwrap();

        let inside_file = ws.path().join("notes.md");
        std::fs::write(&inside_file, "hello").unwrap();

        // Valid relative & absolute existing paths inside workspace
        let ok1 = validate_workspace_path(ws.path(), Path::new("notes.md"), false).unwrap();
        assert_eq!(ok1, std::fs::canonicalize(&inside_file).unwrap());

        let ok2 = validate_workspace_path(ws.path(), &inside_file, false).unwrap();
        assert_eq!(ok2, std::fs::canonicalize(&inside_file).unwrap());

        // Valid missing leaf when allow_missing_leaf = true
        let ok_new = validate_workspace_path(ws.path(), Path::new("sub/new_file.txt"), true).unwrap();
        assert!(ok_new.ends_with("sub/new_file.txt"));

        // Missing leaf rejected when allow_missing_leaf = false
        assert!(validate_workspace_path(ws.path(), Path::new("does_not_exist.txt"), false).is_err());

        // Path traversal rejected
        assert!(matches!(
            validate_workspace_path(ws.path(), Path::new("../outside.txt"), true),
            Err(ComplianceError::PathTraversal { .. })
        ));
        assert!(matches!(
            validate_workspace_path(ws.path(), Path::new(r"sub\..\..\outside.txt"), true),
            Err(ComplianceError::PathTraversal { .. })
        ));

        // Outside absolute path rejected
        let outside_file = outside.path().join("secret.txt");
        std::fs::write(&outside_file, "secret").unwrap();
        assert!(matches!(
            validate_workspace_path(ws.path(), &outside_file, true),
            Err(ComplianceError::OutsideWorkspace { .. })
        ));

        // Symlink inside workspace escaping to outside dir rejected
        #[cfg(unix)]
        {
            let escape_link = ws.path().join("escape_link.txt");
            std::os::unix::fs::symlink(&outside_file, &escape_link).unwrap();
            assert!(matches!(
                validate_workspace_path(ws.path(), Path::new("escape_link.txt"), true),
                Err(ComplianceError::OutsideWorkspace { .. })
            ));
        }
    }

    #[test]
    fn test_check_tool_input_compliance_blocks_credentials_and_outside_writes() {
        let ws = tempdir().unwrap();
        let outside = tempdir().unwrap();

        // 1. Read of credential path -> BLOCKED
        let res = check_tool_input_compliance(
            ws.path(),
            "Read",
            &json!({ "file_path": "~/.claude/.credentials.json" }),
        );
        assert!(matches!(res, Err(ComplianceError::BlockedCredentialPath { .. })));

        // 2. Read of workspace CLAUDE.md -> ALLOWED
        let res = check_tool_input_compliance(
            ws.path(),
            "Read",
            &json!({ "file_path": "CLAUDE.md" }),
        );
        assert!(res.is_ok());

        // 3. Write inside workspace -> ALLOWED
        let res = check_tool_input_compliance(
            ws.path(),
            "Write",
            &json!({ "file_path": "src/lib.rs", "content": "pub fn hi() {}" }),
        );
        assert!(res.is_ok());

        // 4. Write outside workspace -> BLOCKED
        let outside_target = outside.path().join("pwn.txt");
        let res = check_tool_input_compliance(
            ws.path(),
            "Write",
            &json!({ "file_path": outside_target.to_string_lossy() }),
        );
        assert!(matches!(res, Err(ComplianceError::OutsideWorkspace { .. })));

        // 5. Bash reading ~/.gemini/oauth_creds.json -> BLOCKED
        let res = check_tool_input_compliance(
            ws.path(),
            "Bash",
            &json!({ "command": "cat ~/.gemini/oauth_creds.json" }),
        );
        assert!(matches!(res, Err(ComplianceError::BlockedCredentialPath { .. })));

        // 6. Bash reading Windows %APPDATA%\Claude\credentials.json -> BLOCKED
        let res = check_tool_input_compliance(
            ws.path(),
            "Bash",
            &json!({ "command": r"type %APPDATA%\Claude\credentials.json" }),
        );
        assert!(matches!(res, Err(ComplianceError::BlockedCredentialPath { .. })));

        // 7. Bash redirecting output outside workspace -> BLOCKED
        let res = check_tool_input_compliance(
            ws.path(),
            "Bash",
            &json!({ "command": format!("echo hi > {}", outside_target.display()) }),
        );
        assert!(matches!(res, Err(ComplianceError::OutsideWorkspace { .. })));

        // 8. Bash redirecting output inside workspace -> ALLOWED
        let res = check_tool_input_compliance(
            ws.path(),
            "Bash",
            &json!({ "command": "echo hi > output.txt" }),
        );
        assert!(res.is_ok());

        // 9. Bash `rm` targeting outside path -> BLOCKED
        let res = check_tool_input_compliance(
            ws.path(),
            "Bash",
            &json!({ "command": format!("rm -f {}", outside_target.display()) }),
        );
        assert!(matches!(res, Err(ComplianceError::OutsideWorkspace { .. })));
    }

    #[test]
    fn test_claude_and_gemini_workspace_skills_boundary() {
        let ws = tempdir().unwrap();

        // Allowed: project-local workspace skills under .claude/skills and .gemini/skills
        assert!(!is_blocked_credential_path(&ws.path().join(".claude/skills/foo/SKILL.md")));
        assert!(!is_blocked_credential_path(&ws.path().join(".gemini/skills/bar/SKILL.md")));
        assert!(validate_workspace_path(
            ws.path(),
            Path::new(".claude/skills/foo/SKILL.md"),
            true
        )
        .is_ok());
        assert!(validate_workspace_path(
            ws.path(),
            Path::new(".gemini/skills/bar/SKILL.md"),
            true
        )
        .is_ok());

        // Blocked: sensitive filenames inside workspace .claude/skills or .gemini/skills
        let blocked_workspace_paths = [
            ws.path().join(".claude/skills/credentials.json"),
            ws.path().join(".claude/skills/oauth_token.txt"),
            ws.path().join(".claude/settings.json"),
            ws.path().join(".claude/settings.local.json"),
            ws.path().join(".gemini/skills/oauth_token.txt"),
            ws.path().join(".gemini/settings.json"),
        ];
        for p in &blocked_workspace_paths {
            assert!(
                is_blocked_credential_path(p),
                "Expected path to be BLOCKED: {}",
                p.display()
            );
            assert!(
                matches!(
                    validate_workspace_path(ws.path(), p, true),
                    Err(ComplianceError::BlockedCredentialPath { .. })
                ),
                "Expected validate_workspace_path to reject: {}",
                p.display()
            );
        }

        // Blocked: global ~/.claude/skills and ~/.gemini/skills
        let blocked_global_paths = [
            "~/.claude/skills/foo/SKILL.md",
            "~/.gemini/skills/bar/SKILL.md",
            "/Users/alice/.claude/skills/foo/SKILL.md",
            "/home/bob/.gemini/skills/bar/SKILL.md",
        ];
        for p in blocked_global_paths {
            assert!(
                is_blocked_credential_path(Path::new(p)),
                "Expected global skills path to be BLOCKED: {p}"
            );
        }
    }

    #[test]
    fn test_validate_workspace_dir_checks_existence_dir_and_credentials() {
        let ws = tempdir().unwrap();
        let canon = validate_workspace_dir(ws.path()).unwrap();
        assert!(canon.is_dir());

        // Missing directory produces a clear human-readable reason
        let missing = ws.path().join("definitely_does_not_exist_12345");
        match validate_workspace_dir(&missing) {
            Err(ComplianceError::InvalidWorkspace { reason, .. }) => {
                assert!(reason.contains("does not exist"));
            }
            other => panic!("expected InvalidWorkspace for missing dir, got {other:?}"),
        }

        // File path instead of directory
        let file_path = ws.path().join("not_a_dir.txt");
        std::fs::write(&file_path, "hello").unwrap();
        match validate_workspace_dir(&file_path) {
            Err(ComplianceError::InvalidWorkspace { reason, .. }) => {
                assert!(reason.contains("not a directory"));
            }
            other => panic!("expected InvalidWorkspace for file path, got {other:?}"),
        }

        // Empty path and traversal
        assert!(matches!(
            validate_workspace_dir(Path::new("   ")),
            Err(ComplianceError::InvalidWorkspace { .. })
        ));
        assert!(matches!(
            validate_workspace_dir(Path::new("/tmp/foo/../bar")),
            Err(ComplianceError::PathTraversal { .. })
        ));
    }

    #[test]
    fn test_destructive_git_github_and_publish_commands_are_blocked() {
        let ws = tempdir().unwrap();
        let bash = |cmd: &str| check_tool_input_compliance(ws.path(), "Bash", &json!({ "command": cmd }));
        let blocked = [
            "git push --force origin task/T-002-movement",
            "git push -f",
            "git push --force-with-lease origin HEAD",
            "git push origin main",
            "git push origin HEAD:main",
            "git push origin +task/T-002",
            "git push origin :task/T-002",
            "git push --delete origin task/T-002",
            "git -C ../mech-wt/T-003 push -f",
            "git reset --hard HEAD~1",
            "git reset --hard",
            "git clean -fdx",
            "git clean --force",
            "git branch -D task/T-004",
            "git checkout -f main",
            "git worktree remove --force ../mech-wt/T-002",
            "git filter-branch --tree-filter x HEAD",
            "git stash clear",
            "gh pr merge 12 --admin --squash",
            "gh pr merge 12 --squash",
            "gh repo delete owner/mech --yes",
            "gh api -X DELETE repos/o/r/git/refs/heads/main",
            "rojo upload --asset_id 1 --api_key k",
            "rbxcloud experience publish -p 1 -u 2",
            "curl -X POST https://apis.roblox.com/universes/v1/1/places/2/versions",
            "echo ok && git push --force",
            "bash -c \"git reset --hard\"",
            "powershell -Command \"git push -f\"",
            "pwsh -EncodedCommand ZQBjAGgAbwA=",
        ];
        for cmd in blocked {
            assert!(
                matches!(bash(cmd), Err(ComplianceError::DestructiveCommand { .. })),
                "expected DestructiveCommand for `{cmd}`, got {:?}",
                bash(cmd)
            );
        }

        let allowed = [
            "git status",
            "git add -A && git commit -m \"T-002: spike A\"",
            "git push -u origin task/T-002-movement",
            "git push origin HEAD",
            "git fetch origin && git rebase origin/main",
            "git branch -d task/T-001-setup",
            "git checkout -- src/client/HUD.luau",
            "gh pr create --fill --base main",
            "gh pr checks 12",
            "gh pr update-branch 12",
            "rojo build -o build.rbxl",
            "rojo serve --port 34871",
            "lune run tests/run.luau",
        ];
        for cmd in allowed {
            assert!(bash(cmd).is_ok(), "expected `{cmd}` to be allowed, got {:?}", bash(cmd));
        }
    }

    #[test]
    fn test_destructive_guard_applies_to_agy_style_shell_tools() {
        let ws = tempdir().unwrap();
        let res = check_tool_input_compliance(
            ws.path(),
            "run_command",
            &json!({ "command": "git push --force origin main" }),
        );
        assert!(matches!(res, Err(ComplianceError::DestructiveCommand { .. })));
    }

    #[test]
    fn test_windows_delete_and_copy_commands_respect_workspace() {
        let ws = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let out = outside.path().display().to_string();
        let bash = |cmd: String| check_tool_input_compliance(ws.path(), "Bash", &json!({ "command": cmd }));

        assert!(bash(format!("Remove-Item -Recurse -Force {out}")).is_err());
        assert!(bash(format!("rd /s /q {out}")).is_err());
        assert!(bash(format!("del /f /q {out}")).is_err());
        assert!(bash(format!("Copy-Item build.rbxl {out}")).is_err());
        assert!(bash(format!("Set-Content -Path {out} -Value x")).is_err());

        assert!(bash("Remove-Item -Recurse -Force build".to_string()).is_ok());
        assert!(bash("rd /s /q build".to_string()).is_ok());
        assert!(bash("Copy-Item build.rbxl test.rbxl".to_string()).is_ok());
        assert!(bash("Set-Content -Path notes.txt -Value hello".to_string()).is_ok());
    }
}
