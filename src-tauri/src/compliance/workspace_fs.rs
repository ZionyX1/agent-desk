//! Safe workspace filesystem, memory-file, and attachment staging operations.
//!
//! Every operation is strictly gated by `crate::compliance::path_guard`.

use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use uuid::Uuid;

use crate::models::{
    BackendKind, MemoryFileContent, MessageAttachment, SaveSharedSkillInput, SharedProjectSkill,
    SkillEntry, WorkspaceFileContent, WorkspaceFileEntry,
};

use super::path_guard::{blocked_credential_reason, validate_workspace_path};
use super::ComplianceError;

/// Default preview read limit (512 KiB) to keep UI responsive.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 512 * 1024;

/// Workspace-relative directory where staged attachments are copied.
pub const ATTACHMENTS_REL_DIR: &str = ".agentdesk/attachments";

/// Workspace-only skill folders allowed by AgentDesk (NEVER global `~/.claude` or `~/.gemini`).
pub const ALLOWED_SKILL_DIRS: &[&str] = &[".claude/skills", ".gemini/skills", ".agents/skills"];

/// Canonical cross-CLI workspace skill directories kept in lockstep by Milestone 4 Shared Skills
/// (strictly workspace-relative; NEVER touches global `~/.claude` or `~/.gemini`).
pub const SHARED_SKILL_SYNC_DIRS: &[&str] = &[".agents/skills", ".claude/skills", ".gemini/skills"];

/// Start marker for the AgentDesk-managed project rules block in `CLAUDE.md` and `AGENTS.md`.
pub const PROJECT_RULES_START_MARKER: &str = "<!-- agentdesk:project-rules:start -->";

/// End marker for the AgentDesk-managed project rules block in `CLAUDE.md` and `AGENTS.md`.
pub const PROJECT_RULES_END_MARKER: &str = "<!-- agentdesk:project-rules:end -->";

/// Lists entries in `workspace_root` (or a subdirectory `relative_dir` inside it).
/// Any entry pointing outside the workspace (via symlink) or matching a blocked
/// credential path is marked `is_blocked = true` without reading its target metadata.
pub fn list_workspace_files(
    workspace_root: &Path,
    relative_dir: Option<&str>,
) -> Result<Vec<WorkspaceFileEntry>, ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;

    let target_dir = match relative_dir {
        Some(rel) if !rel.trim().is_empty() && rel.trim() != "." => {
            validate_workspace_path(&canon_ws, Path::new(rel.trim()), false)?
        }
        _ => canon_ws.clone(),
    };

    if !target_dir.is_dir() {
        return Err(ComplianceError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("not a directory: {}", target_dir.display()),
        )));
    }

    let mut entries = Vec::new();
    for entry_res in std::fs::read_dir(&target_dir)? {
        let entry = entry_res?;
        let name = entry.file_name().to_string_lossy().to_string();
        let entry_path = entry.path();

        let rel_path = entry_path
            .strip_prefix(&canon_ws)
            .unwrap_or(&entry_path)
            .to_string_lossy()
            .replace('\\', "/");

        let is_valid = validate_workspace_path(&canon_ws, &entry_path, false).is_ok();
        if !is_valid {
            entries.push(WorkspaceFileEntry {
                name,
                path: rel_path,
                is_dir: false,
                size_bytes: 0,
                modified_at: None,
                is_blocked: true,
            });
            continue;
        }

        let meta = std::fs::metadata(&entry_path)?;
        let modified_at = meta
            .modified()
            .ok()
            .map(|t| DateTime::<Utc>::from(t).to_rfc3339());

        entries.push(WorkspaceFileEntry {
            name,
            path: rel_path,
            is_dir: meta.is_dir(),
            size_bytes: if meta.is_dir() { 0 } else { meta.len() },
            modified_at,
            is_blocked: false,
        });
    }

    // Directories first, then alphabetical (case-insensitive)
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(entries)
}

/// Reads a text file strictly inside `workspace_root`, enforcing a byte limit.
pub fn read_workspace_file(
    workspace_root: &Path,
    relative_path: &str,
    max_bytes: Option<u64>,
) -> Result<WorkspaceFileContent, ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;
    let validated = validate_workspace_path(&canon_ws, Path::new(relative_path), false)?;

    let meta = std::fs::metadata(&validated)?;
    if meta.is_dir() {
        return Err(ComplianceError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("cannot read directory as file: {relative_path}"),
        )));
    }

    let size_bytes = meta.len();
    let limit = max_bytes.unwrap_or(DEFAULT_MAX_FILE_BYTES);
    let truncated = size_bytes > limit;

    let mut file = File::open(&validated)?;
    let to_read = size_bytes.min(limit) as usize;
    let mut buf = vec![0u8; to_read];
    let mut total_read = 0usize;
    while total_read < to_read {
        let n = file.read(&mut buf[total_read..])?;
        if n == 0 {
            break;
        }
        total_read += n;
    }
    buf.truncate(total_read);

    let content = String::from_utf8_lossy(&buf).into_owned();
    let rel = validated
        .strip_prefix(&canon_ws)
        .unwrap_or(&validated)
        .to_string_lossy()
        .replace('\\', "/");

    Ok(WorkspaceFileContent {
        path: rel,
        absolute_path: validated.to_string_lossy().to_string(),
        content,
        size_bytes,
        truncated,
    })
}

/// Resolves and validates the backend's native workspace memory file:
/// - `CLAUDE.md` for `BackendKind::ClaudeCode`
/// - `AGENTS.md` for `BackendKind::Agy`, `BackendKind::GeminiCli`, `BackendKind::ApiKey`
pub fn resolve_memory_file(
    workspace_root: &Path,
    backend: BackendKind,
) -> Result<PathBuf, ComplianceError> {
    let filename = backend.native_memory_filename();
    validate_workspace_path(workspace_root, Path::new(filename), true)
}

/// Reads the agent's native workspace memory file (`CLAUDE.md` or `AGENTS.md`).
pub fn read_memory_file(
    agent_id: &str,
    workspace_root: &Path,
    backend: BackendKind,
) -> Result<MemoryFileContent, ComplianceError> {
    let path = resolve_memory_file(workspace_root, backend)?;
    let file_name = backend.native_memory_filename().to_string();

    if path.exists() {
        let content = std::fs::read_to_string(&path)?;
        Ok(MemoryFileContent {
            agent_id: agent_id.to_string(),
            file_name,
            absolute_path: path.to_string_lossy().to_string(),
            content,
            exists: true,
        })
    } else {
        Ok(MemoryFileContent {
            agent_id: agent_id.to_string(),
            file_name,
            absolute_path: path.to_string_lossy().to_string(),
            content: String::new(),
            exists: false,
        })
    }
}

/// Writes the agent's native workspace memory file (`CLAUDE.md` or `AGENTS.md`),
/// validated strictly by `path_guard`.
pub fn write_memory_file(
    agent_id: &str,
    workspace_root: &Path,
    backend: BackendKind,
    content: &str,
) -> Result<MemoryFileContent, ComplianceError> {
    let path = resolve_memory_file(workspace_root, backend)?;
    std::fs::write(&path, content)?;

    Ok(MemoryFileContent {
        agent_id: agent_id.to_string(),
        file_name: backend.native_memory_filename().to_string(),
        absolute_path: path.to_string_lossy().to_string(),
        content: content.to_string(),
        exists: true,
    })
}

fn sanitize_filename(name: &str) -> String {
    let sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches('.');
    if trimmed.is_empty() {
        "attachment.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

fn guess_mime_and_image(path: &Path) -> (&'static str, bool) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "png" => ("image/png", true),
        "jpg" | "jpeg" => ("image/jpeg", true),
        "gif" => ("image/gif", true),
        "webp" => ("image/webp", true),
        "svg" => ("image/svg+xml", true),
        "bmp" => ("image/bmp", true),
        "pdf" => ("application/pdf", false),
        "md" | "markdown" => ("text/markdown", false),
        "txt" | "log" => ("text/plain", false),
        "json" => ("application/json", false),
        "yaml" | "yml" => ("application/yaml", false),
        "toml" => ("application/toml", false),
        "csv" => ("text/csv", false),
        "html" | "htm" => ("text/html", false),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "java" | "c" | "cpp" | "h" => {
            ("text/plain", false)
        }
        _ => ("application/octet-stream", false),
    }
}

/// Safely copies a user-selected attachment into `<workspace>/.agentdesk/attachments/`.
///
/// Hard-blocks any source path matching the credential/OAuth/SSH/keychain deny-list
/// (both raw path and canonical symlink target).
pub fn copy_attachment_to_workspace(
    workspace_root: &Path,
    source_path: &Path,
) -> Result<MessageAttachment, ComplianceError> {
    // 1. Reject blocked credential source paths BEFORE touching the file
    if let Some(reason) = blocked_credential_reason(source_path) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: source_path.to_string_lossy().to_string(),
            reason,
        });
    }

    let canon_source = std::fs::canonicalize(source_path)?;
    if let Some(reason) = blocked_credential_reason(&canon_source) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: source_path.to_string_lossy().to_string(),
            reason,
        });
    }

    let source_meta = std::fs::metadata(&canon_source)?;
    if !source_meta.is_file() {
        return Err(ComplianceError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("attachment source is not a file: {}", source_path.display()),
        )));
    }

    // 2. Validate & create `<workspace>/.agentdesk/attachments`
    let attachments_dir =
        validate_workspace_path(workspace_root, Path::new(ATTACHMENTS_REL_DIR), true)?;
    std::fs::create_dir_all(&attachments_dir)?;
    // Keep AgentDesk's working files out of the project's git history without editing the
    // project's own `.gitignore`.
    if let Some(agentdesk_dir) = attachments_dir.parent() {
        let ignore = agentdesk_dir.join(".gitignore");
        if !ignore.exists() {
            let _ = std::fs::write(&ignore, "# Created by AgentDesk\n*\n");
        }
    }

    // 3. Build unique destination inside attachments dir and validate again
    let id = Uuid::new_v4().to_string();
    let original_name = canon_source
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "attachment".to_string());
    let safe_name = sanitize_filename(&original_name);
    let dest_rel = Path::new(ATTACHMENTS_REL_DIR).join(format!("{id}_{safe_name}"));
    let dest_path = validate_workspace_path(workspace_root, &dest_rel, true)?;

    std::fs::copy(&canon_source, &dest_path)?;

    let (mime_type, is_image) = guess_mime_and_image(&canon_source);
    Ok(MessageAttachment {
        id,
        original_name,
        stored_path: dest_path.to_string_lossy().to_string(),
        mime_type: mime_type.to_string(),
        size_bytes: source_meta.len(),
        is_image,
    })
}

/// Copies multiple attachments into `<workspace>/.agentdesk/attachments/`.
pub fn copy_attachments_to_workspace(
    workspace_root: &Path,
    source_paths: &[PathBuf],
) -> Result<Vec<MessageAttachment>, ComplianceError> {
    let mut staged = Vec::with_capacity(source_paths.len());
    for src in source_paths {
        staged.push(copy_attachment_to_workspace(workspace_root, src)?);
    }
    Ok(staged)
}

// ============================================================================
// Workspace-Only Skills Management (Milestone 3)
// ============================================================================

fn default_skill_dir_for_backend(backend: BackendKind) -> &'static str {
    match backend {
        BackendKind::ClaudeCode => ".claude/skills",
        BackendKind::GeminiCli => ".gemini/skills",
        BackendKind::Agy | BackendKind::ApiKey => ".agents/skills",
    }
}

fn validate_skill_dir_name(raw: &str) -> Result<&'static str, ComplianceError> {
    let normalized = raw.trim().replace('\\', "/");
    let trimmed = normalized.trim_matches('/');
    for &allowed in ALLOWED_SKILL_DIRS {
        if trimmed == allowed {
            return Ok(allowed);
        }
    }
    Err(ComplianceError::OutsideWorkspace {
        path: raw.to_string(),
        workspace: format!("allowed workspace skill dirs: {}", ALLOWED_SKILL_DIRS.join(", ")),
    })
}

fn validate_skill_relative_path(relative_path: &str) -> Result<(&'static str, String), ComplianceError> {
    let normalized = relative_path.trim().replace('\\', "/");
    if normalized.is_empty() || normalized.starts_with('/') || normalized.starts_with('~') {
        return Err(ComplianceError::OutsideWorkspace {
            path: relative_path.to_string(),
            workspace: format!("allowed workspace skill dirs: {}", ALLOWED_SKILL_DIRS.join(", ")),
        });
    }
    if normalized.split('/').any(|seg| seg == "..") {
        return Err(ComplianceError::PathTraversal {
            path: relative_path.to_string(),
        });
    }

    for &dir in ALLOWED_SKILL_DIRS {
        let prefix = format!("{dir}/");
        if let Some(rest) = normalized.strip_prefix(&prefix) {
            let parts: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
            if parts.len() >= 2 && parts.last().map(|s| s.eq_ignore_ascii_case("SKILL.md")).unwrap_or(false) {
                return Ok((dir, normalized));
            }
        }
    }

    Err(ComplianceError::OutsideWorkspace {
        path: relative_path.to_string(),
        workspace: format!(
            "must target `<dir>/<skill-slug>/SKILL.md` under {}",
            ALLOWED_SKILL_DIRS.join(", ")
        ),
    })
}

fn slugify_skill_name(name: &str) -> Result<String, ComplianceError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(ComplianceError::PathTraversal {
            path: name.to_string(),
        });
    }

    let mut slug = String::new();
    let mut prev_dash = false;
    for c in trimmed.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
            prev_dash = false;
        } else if matches!(c, '-' | '_' | ' ') {
            if !slug.is_empty() && !prev_dash {
                slug.push(if c == '_' { '_' } else { '-' });
                prev_dash = true;
            }
        }
    }
    let slug = slug.trim_matches(|c| c == '-' || c == '_').to_string();
    if slug.is_empty() {
        return Err(ComplianceError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid skill name `{name}`: must contain ASCII letters or digits"),
        )));
    }
    Ok(slug)
}

fn parse_skill_frontmatter(content: &str, fallback_slug: &str) -> (String, String) {
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;

    let normalized = content.replace("\r\n", "\n");
    let mut body = normalized.as_str();

    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some(end_idx) = rest.find("\n---") {
            let fm = &rest[..end_idx];
            body = &rest[end_idx + 4..];
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_lowercase();
                    let val = v.trim().trim_matches('"').trim_matches('\'').trim();
                    if val.is_empty() {
                        continue;
                    }
                    if key == "name" {
                        name = Some(val.to_string());
                    } else if key == "description" {
                        description = Some(val.to_string());
                    }
                }
            }
        }
    }

    let resolved_name = name.unwrap_or_else(|| fallback_slug.to_string());
    let resolved_desc = description.unwrap_or_else(|| {
        body.lines()
            .map(|l| l.trim())
            .find(|l| !l.is_empty() && !l.starts_with('#') && *l != "---")
            .unwrap_or("")
            .chars()
            .take(160)
            .collect()
    });

    (resolved_name, resolved_desc)
}

/// Lists all workspace-local skills (`*/SKILL.md`) under `.claude/skills`, `.gemini/skills`,
/// and `.agents/skills` strictly inside `workspace_root` (NEVER reads global `~/.claude` or `~/.gemini`).
pub fn list_workspace_skills(
    workspace_root: &Path,
    backend: BackendKind,
) -> Result<Vec<SkillEntry>, ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;
    let preferred_dir = default_skill_dir_for_backend(backend);
    let mut skills = Vec::new();

    for &dir in ALLOWED_SKILL_DIRS {
        let dir_rel = Path::new(dir);
        let Ok(validated_dir) = validate_workspace_path(&canon_ws, dir_rel, false) else {
            continue;
        };
        if !validated_dir.is_dir() {
            continue;
        }

        let Ok(read_dir) = std::fs::read_dir(&validated_dir) else {
            continue;
        };

        for entry_res in read_dir {
            let Ok(entry) = entry_res else {
                continue;
            };
            let slug = entry.file_name().to_string_lossy().to_string();
            let skill_rel = format!("{dir}/{slug}/SKILL.md");
            let Ok(validated_skill) = validate_workspace_path(&canon_ws, Path::new(&skill_rel), false) else {
                continue;
            };
            let Ok(meta) = std::fs::metadata(&validated_skill) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }

            let content = read_workspace_file(&canon_ws, &skill_rel, Some(DEFAULT_MAX_FILE_BYTES))
                .map(|c| c.content)
                .unwrap_or_default();
            let (parsed_name, description) = parse_skill_frontmatter(&content, &slug);

            skills.push(SkillEntry {
                id: skill_rel.clone(),
                name: parsed_name,
                description,
                relative_path: skill_rel,
                absolute_path: validated_skill.to_string_lossy().to_string(),
                backend_dir: dir.to_string(),
                size_bytes: meta.len(),
            });
        }
    }

    skills.sort_by(|a, b| {
        let a_pref = a.backend_dir == preferred_dir;
        let b_pref = b.backend_dir == preferred_dir;
        b_pref
            .cmp(&a_pref)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });

    Ok(skills)
}

/// Reads a workspace-local skill `SKILL.md` strictly inside `<workspace>/.{claude,gemini,agents}/skills/`.
pub fn read_workspace_skill(
    workspace_root: &Path,
    relative_path: &str,
) -> Result<String, ComplianceError> {
    let (_, normalized) = validate_skill_relative_path(relative_path)?;
    let content = read_workspace_file(workspace_root, &normalized, Some(DEFAULT_MAX_FILE_BYTES))?;
    Ok(content.content)
}

/// Saves (creates or updates) a workspace-local skill at `<workspace>/<dir>/<slug>/SKILL.md`,
/// strictly validated via `path_guard::validate_workspace_path`.
pub fn save_workspace_skill(
    workspace_root: &Path,
    backend: BackendKind,
    name: &str,
    content: &str,
    backend_dir: Option<&str>,
) -> Result<SkillEntry, ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;
    let dir = match backend_dir {
        Some(raw) if !raw.trim().is_empty() => validate_skill_dir_name(raw)?,
        _ => default_skill_dir_for_backend(backend),
    };
    let slug = slugify_skill_name(name)?;
    let rel_dir = format!("{dir}/{slug}");
    let rel_file = format!("{dir}/{slug}/SKILL.md");

    let target_dir = validate_workspace_path(&canon_ws, Path::new(&rel_dir), true)?;
    let target_file = validate_workspace_path(&canon_ws, Path::new(&rel_file), true)?;

    std::fs::create_dir_all(&target_dir)?;
    std::fs::write(&target_file, content)?;

    let meta = std::fs::metadata(&target_file)?;
    let (parsed_name, description) = parse_skill_frontmatter(content, &slug);

    Ok(SkillEntry {
        id: rel_file.clone(),
        name: parsed_name,
        description,
        relative_path: rel_file,
        absolute_path: target_file.to_string_lossy().to_string(),
        backend_dir: dir.to_string(),
        size_bytes: meta.len(),
    })
}

/// Deletes a workspace-local skill strictly inside `<workspace>/.{claude,gemini,agents}/skills/`.
/// Removes the `SKILL.md` file and cleans up its `<slug>` directory if empty.
pub fn delete_workspace_skill(
    workspace_root: &Path,
    relative_path: &str,
) -> Result<(), ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;
    let (_, normalized) = validate_skill_relative_path(relative_path)?;
    let validated = validate_workspace_path(&canon_ws, Path::new(&normalized), false)?;

    let meta = std::fs::metadata(&validated)?;
    if !meta.is_file() {
        return Err(ComplianceError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("skill path is not a file: {relative_path}"),
        )));
    }

    std::fs::remove_file(&validated)?;

    // Clean up empty `<slug>` directory without removing the parent `skills` folder
    if let Some(parent) = validated.parent() {
        if let Ok(mut iter) = std::fs::read_dir(parent) {
            if iter.next().is_none() {
                let _ = std::fs::remove_dir(parent);
            }
        }
    }

    Ok(())
}

// ============================================================================
// Milestone 4: Dual Project Rules Sync & Cross-CLI Shared Skills
// ============================================================================

fn build_managed_project_rules_block(project_name: &str, shared_rules: &str) -> String {
    let title = project_name.trim();
    let heading = if title.is_empty() {
        "## Project Rules".to_string()
    } else {
        format!("## Project Rules: {title}")
    };
    let rules_body = shared_rules.trim();
    if rules_body.is_empty() {
        format!("{PROJECT_RULES_START_MARKER}\n{heading}\n{PROJECT_RULES_END_MARKER}")
    } else {
        format!(
            "{PROJECT_RULES_START_MARKER}\n{heading}\n\n{rules_body}\n{PROJECT_RULES_END_MARKER}"
        )
    }
}

fn upsert_managed_block(existing: &str, managed_block: &str) -> String {
    if let Some(start_idx) = existing.find(PROJECT_RULES_START_MARKER) {
        let search_after = start_idx + PROJECT_RULES_START_MARKER.len();
        if let Some(rel_end) = existing[search_after..].find(PROJECT_RULES_END_MARKER) {
            let end_idx = search_after + rel_end + PROJECT_RULES_END_MARKER.len();
            let mut out = String::with_capacity(existing.len() + managed_block.len());
            out.push_str(&existing[..start_idx]);
            out.push_str(managed_block);
            out.push_str(&existing[end_idx..]);
            return out;
        }
    }

    if existing.trim().is_empty() {
        return format!("{managed_block}\n");
    }

    let mut out = String::with_capacity(existing.len() + managed_block.len() + 4);
    out.push_str(existing);
    if existing.ends_with("\n\n") {
        // already separated by a blank line
    } else if existing.ends_with('\n') {
        out.push('\n');
    } else {
        out.push_str("\n\n");
    }
    out.push_str(managed_block);
    out.push('\n');
    out
}

/// Synchronizes a project's shared rules into BOTH `<workspace>/CLAUDE.md` and
/// `<workspace>/AGENTS.md` inside an AgentDesk-managed block delimited by
/// `<!-- agentdesk:project-rules:start -->` and `<!-- agentdesk:project-rules:end -->`,
/// preserving all user content outside those markers.
/// `true` when `workspace` is a mech-agent-kit style repo (or one of its task worktrees), where
/// `AGENTS.md` / `CLAUDE.md` are shared, git-tracked rules that must only change through a
/// task + PR, never from AgentDesk's Memory tab or project-rule sync.
pub fn is_shared_rules_repo(workspace: &Path) -> bool {
    workspace.join("docs").join("PARALLEL.md").is_file()
        || (workspace.join("AGENTS.md").is_file() && workspace.join("docs").join("STATUS.md").is_file())
}

pub fn sync_project_rules_to_workspace(
    workspace_root: &Path,
    project_name: &str,
    shared_rules: &str,
) -> Result<Vec<PathBuf>, ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;
    let managed_block = build_managed_project_rules_block(project_name, shared_rules);

    let targets = [
        validate_workspace_path(&canon_ws, Path::new("CLAUDE.md"), true)?,
        validate_workspace_path(&canon_ws, Path::new("AGENTS.md"), true)?,
    ];

    for path in &targets {
        let updated = if path.exists() {
            let existing = std::fs::read_to_string(path)?;
            upsert_managed_block(&existing, &managed_block)
        } else {
            format!("{managed_block}\n")
        };
        std::fs::write(path, updated)?;
    }

    Ok(targets.to_vec())
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    } else if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].replace("''", "'")
    } else {
        trimmed.to_string()
    }
}

fn format_yaml_scalar(value: &str) -> String {
    let single_line = value.replace(['\r', '\n'], " ");
    let trimmed = single_line.trim();
    if trimmed.is_empty() {
        return "\"\"".to_string();
    }
    let needs_quotes = trimmed.contains(':')
        || trimmed.contains('#')
        || trimmed.contains('"')
        || trimmed.contains('\'')
        || trimmed.starts_with(['-', '?', '[', ']', '{', '}', ',', '&', '*', '!', '|', '>', '%', '@', '`']);
    if needs_quotes {
        let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        trimmed.to_string()
    }
}

/// Parses optional YAML frontmatter (`name`, `description`) and returns `(name, description, body)`.
fn parse_skill_frontmatter_and_body(
    content: &str,
    fallback_slug: &str,
) -> (String, String, String) {
    let normalized = content.replace("\r\n", "\n");
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut body = normalized.as_str();

    if let Some(after_open) = normalized.strip_prefix("---\n") {
        let mut offset = 0usize;
        let mut closing_range: Option<(usize, usize)> = None;
        for line in after_open.split_inclusive('\n') {
            let trimmed = line.trim();
            if trimmed == "---" {
                closing_range = Some((offset, offset + line.len()));
                break;
            }
            offset += line.len();
        }
        if let Some((fm_end, body_start)) = closing_range {
            let fm = &after_open[..fm_end];
            body = &after_open[body_start..];
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_lowercase();
                    let val = unquote_yaml_scalar(v);
                    if val.is_empty() {
                        continue;
                    }
                    if key == "name" {
                        name = Some(val);
                    } else if key == "description" {
                        description = Some(val);
                    }
                }
            }
        }
    }

    let clean_body = body.trim_start_matches('\n').trim_end().to_string();
    let resolved_name = name.unwrap_or_else(|| fallback_slug.to_string());
    let resolved_desc = description.unwrap_or_else(|| {
        clean_body
            .lines()
            .map(|l| l.trim())
            .find(|l| !l.is_empty() && !l.starts_with('#') && *l != "---")
            .unwrap_or("")
            .chars()
            .take(160)
            .collect()
    });

    (resolved_name, resolved_desc, clean_body)
}

fn format_shared_skill_markdown(name: &str, description: &str, body: &str) -> String {
    let (_, _, stripped_body) = parse_skill_frontmatter_and_body(body, name);
    let yaml_name = format_yaml_scalar(name);
    let yaml_desc = format_yaml_scalar(description);
    if stripped_body.is_empty() {
        format!("---\nname: {yaml_name}\ndescription: {yaml_desc}\n---\n")
    } else {
        format!("---\nname: {yaml_name}\ndescription: {yaml_desc}\n---\n\n{stripped_body}\n")
    }
}

fn validate_shared_skill_slug(raw: &str) -> Result<String, ComplianceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ComplianceError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "skill slug cannot be empty",
        )));
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(ComplianceError::PathTraversal {
            path: raw.to_string(),
        });
    }
    if let Some(reason) = blocked_credential_reason(Path::new(trimmed)) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: raw.to_string(),
            reason,
        });
    }
    if trimmed.starts_with('.') {
        return Err(ComplianceError::PathTraversal {
            path: raw.to_string(),
        });
    }

    let slug = slugify_skill_name(trimmed)?;
    if let Some(reason) = blocked_credential_reason(Path::new(&slug)) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: slug,
            reason,
        });
    }
    Ok(slug)
}

struct AccumulatedSharedSkill {
    slug: String,
    name: String,
    description: String,
    body: String,
    raw_content: String,
    synced_dirs: Vec<String>,
    canonical_mtime: Option<SystemTime>,
    latest_mtime: Option<SystemTime>,
}

fn collect_shared_skills(
    canon_ws: &Path,
) -> Result<BTreeMap<String, AccumulatedSharedSkill>, ComplianceError> {
    let mut map: BTreeMap<String, AccumulatedSharedSkill> = BTreeMap::new();

    for &dir in SHARED_SKILL_SYNC_DIRS {
        let Ok(validated_dir) = validate_workspace_path(canon_ws, Path::new(dir), false) else {
            continue;
        };
        if !validated_dir.is_dir() {
            continue;
        }
        let Ok(read_dir) = std::fs::read_dir(&validated_dir) else {
            continue;
        };

        for entry_res in read_dir {
            let Ok(entry) = entry_res else {
                continue;
            };
            let slug = entry.file_name().to_string_lossy().to_string();
            let skill_rel = format!("{dir}/{slug}/SKILL.md");
            let Ok(validated_skill) =
                validate_workspace_path(canon_ws, Path::new(&skill_rel), false)
            else {
                continue;
            };
            let Ok(meta) = std::fs::metadata(&validated_skill) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }

            let raw_content = read_workspace_file(canon_ws, &skill_rel, Some(DEFAULT_MAX_FILE_BYTES))
                .map(|c| c.content)
                .unwrap_or_default();
            let (parsed_name, parsed_desc, parsed_body) =
                parse_skill_frontmatter_and_body(&raw_content, &slug);
            let mtime = meta.modified().ok();

            if let Some(existing) = map.get_mut(&slug) {
                if !existing.synced_dirs.iter().any(|d| d == dir) {
                    existing.synced_dirs.push(dir.to_string());
                }
                let is_newer = match (mtime, existing.canonical_mtime) {
                    (Some(cur), Some(prev)) => cur > prev,
                    (Some(_), None) => true,
                    _ => false,
                };
                if is_newer {
                    existing.name = parsed_name;
                    existing.description = parsed_desc;
                    existing.body = parsed_body;
                    existing.raw_content = raw_content;
                    existing.canonical_mtime = mtime;
                }
                if match (mtime, existing.latest_mtime) {
                    (Some(cur), Some(prev)) => cur > prev,
                    (Some(_), None) => true,
                    _ => false,
                } {
                    existing.latest_mtime = mtime;
                }
            } else {
                map.insert(
                    slug.clone(),
                    AccumulatedSharedSkill {
                        slug,
                        name: parsed_name,
                        description: parsed_desc,
                        body: parsed_body,
                        raw_content,
                        synced_dirs: vec![dir.to_string()],
                        canonical_mtime: mtime,
                        latest_mtime: mtime,
                    },
                );
            }
        }
    }

    Ok(map)
}

/// Lists all workspace-local shared skills merged across `.agents/skills`, `.claude/skills`,
/// and `.gemini/skills`, reporting `synced_dirs`, `all_clis_synced` (`synced_dirs.len() == 3`),
/// and clean canonical markdown body content.
pub fn list_shared_skills(workspace_root: &Path) -> Result<Vec<SharedProjectSkill>, ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;
    let map = collect_shared_skills(&canon_ws)?;

    let mut skills: Vec<SharedProjectSkill> = map
        .into_values()
        .map(|acc| {
            let all_clis_synced = acc.synced_dirs.len() == SHARED_SKILL_SYNC_DIRS.len();
            let updated_at = acc
                .latest_mtime
                .map(|t| DateTime::<Utc>::from(t).to_rfc3339());
            SharedProjectSkill {
                slug: acc.slug,
                name: acc.name,
                description: acc.description,
                content: acc.body,
                synced_dirs: acc.synced_dirs,
                all_clis_synced,
                updated_at,
            }
        })
        .collect();

    skills.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.slug.cmp(&b.slug))
    });

    Ok(skills)
}

/// Validates a shared skill slug and saves identical YAML-frontmatter `SKILL.md` files
/// into ALL 3 workspace CLI skill directories (`.agents/skills`, `.claude/skills`, `.gemini/skills`).
///
/// Strictly confined to `<workspace>` via `validate_workspace_path`; NEVER touches global
/// `~/.claude` or `~/.gemini` or credential paths.
pub fn save_shared_skill(
    workspace_root: &Path,
    input: &SaveSharedSkillInput,
) -> Result<SharedProjectSkill, ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;

    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err(ComplianceError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "skill name cannot be empty",
        )));
    }

    let slug = match input.slug.as_deref() {
        Some(raw) if !raw.trim().is_empty() => validate_shared_skill_slug(raw)?,
        _ => validate_shared_skill_slug(&name)?,
    };

    // Validate ALL 3 target directories & files BEFORE writing anything so a blocked
    // slug (e.g. containing credential/token keywords) never creates partial files.
    let mut validated_targets = Vec::with_capacity(SHARED_SKILL_SYNC_DIRS.len());
    for &dir in SHARED_SKILL_SYNC_DIRS {
        let rel_dir = format!("{dir}/{slug}");
        let rel_file = format!("{dir}/{slug}/SKILL.md");
        let target_dir = validate_workspace_path(&canon_ws, Path::new(&rel_dir), true)?;
        let target_file = validate_workspace_path(&canon_ws, Path::new(&rel_file), true)?;
        validated_targets.push((dir, target_dir, target_file));
    }

    let description = input.description.trim().to_string();
    let formatted = format_shared_skill_markdown(&name, &description, &input.content);
    let (_, _, canonical_body) = parse_skill_frontmatter_and_body(&formatted, &slug);

    let mut latest_mtime: Option<SystemTime> = None;
    for (_, target_dir, target_file) in &validated_targets {
        std::fs::create_dir_all(target_dir)?;
        std::fs::write(target_file, &formatted)?;
        if let Ok(meta) = std::fs::metadata(target_file) {
            if let Ok(mtime) = meta.modified() {
                latest_mtime = Some(match latest_mtime {
                    Some(prev) if prev > mtime => prev,
                    _ => mtime,
                });
            }
        }
    }

    Ok(SharedProjectSkill {
        slug,
        name,
        description,
        content: canonical_body,
        synced_dirs: SHARED_SKILL_SYNC_DIRS
            .iter()
            .map(|d| (*d).to_string())
            .collect(),
        all_clis_synced: true,
        updated_at: latest_mtime.map(|t| DateTime::<Utc>::from(t).to_rfc3339()),
    })
}

/// Safely deletes `<slug>/SKILL.md` and cleans up its empty `<slug>` directory across
/// all 3 workspace CLI skill directories.
pub fn delete_shared_skill(workspace_root: &Path, slug: &str) -> Result<(), ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;
    let validated_slug = validate_shared_skill_slug(slug)?;

    // Pre-validate every target path with path_guard before mutating disk.
    for &dir in SHARED_SKILL_SYNC_DIRS {
        let rel_file = format!("{dir}/{validated_slug}/SKILL.md");
        let _ = validate_workspace_path(&canon_ws, Path::new(&rel_file), true)?;
    }

    for &dir in SHARED_SKILL_SYNC_DIRS {
        let rel_file = format!("{dir}/{validated_slug}/SKILL.md");
        let Ok(target_file) = validate_workspace_path(&canon_ws, Path::new(&rel_file), false)
        else {
            continue;
        };
        if let Ok(meta) = std::fs::metadata(&target_file) {
            if meta.is_file() {
                std::fs::remove_file(&target_file)?;
                if let Some(parent) = target_file.parent() {
                    if let Ok(mut iter) = std::fs::read_dir(parent) {
                        if iter.next().is_none() {
                            let _ = std::fs::remove_dir(parent);
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

/// Propagates any workspace skill present in 1 or 2 CLI skill directories into all 3
/// workspace CLI skill directories (`.agents/skills`, `.claude/skills`, `.gemini/skills`)
/// so every CLI sees an identical set of project skills.
pub fn sync_all_shared_skills(
    workspace_root: &Path,
) -> Result<Vec<SharedProjectSkill>, ComplianceError> {
    let canon_ws = validate_workspace_path(workspace_root, Path::new("."), false)?;
    let map = collect_shared_skills(&canon_ws)?;

    for acc in map.values() {
        let validated_slug = validate_shared_skill_slug(&acc.slug)?;

        // Validate all 3 target paths first.
        let mut targets = Vec::with_capacity(SHARED_SKILL_SYNC_DIRS.len());
        for &dir in SHARED_SKILL_SYNC_DIRS {
            let rel_dir = format!("{dir}/{validated_slug}");
            let rel_file = format!("{dir}/{validated_slug}/SKILL.md");
            let target_dir = validate_workspace_path(&canon_ws, Path::new(&rel_dir), true)?;
            let target_file = validate_workspace_path(&canon_ws, Path::new(&rel_file), true)?;
            targets.push((target_dir, target_file));
        }

        for (target_dir, target_file) in targets {
            let needs_write = match std::fs::read_to_string(&target_file) {
                Ok(existing) => existing != acc.raw_content,
                Err(_) => true,
            };
            if needs_write {
                std::fs::create_dir_all(&target_dir)?;
                std::fs::write(&target_file, &acc.raw_content)?;
            }
        }
    }

    list_shared_skills(&canon_ws)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_list_and_read_workspace_files_with_truncation_and_symlink_blocking() {
        let ws = tempdir().unwrap();
        let outside = tempdir().unwrap();

        std::fs::create_dir_all(ws.path().join("src")).unwrap();
        std::fs::write(ws.path().join("README.md"), "Hello AgentDesk!").unwrap();
        std::fs::write(ws.path().join("src/big.txt"), "A".repeat(200)).unwrap();

        let outside_secret = outside.path().join("secret.txt");
        std::fs::write(&outside_secret, "top secret").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside_secret, ws.path().join("escaped.txt")).unwrap();
        }

        let entries = list_workspace_files(ws.path(), None).unwrap();
        // Directories sorted first
        assert_eq!(entries[0].name, "src");
        assert!(entries[0].is_dir);

        let readme = entries.iter().find(|e| e.name == "README.md").unwrap();
        assert!(!readme.is_blocked);

        #[cfg(unix)]
        {
            let escaped = entries.iter().find(|e| e.name == "escaped.txt").unwrap();
            assert!(escaped.is_blocked);
            // Reading escaped symlink must fail
            assert!(read_workspace_file(ws.path(), "escaped.txt", None).is_err());
        }

        // Truncated read
        let content = read_workspace_file(ws.path(), "src/big.txt", Some(50)).unwrap();
        assert_eq!(content.content.len(), 50);
        assert_eq!(content.size_bytes, 200);
        assert!(content.truncated);

        // Traversal read fails
        assert!(matches!(
            read_workspace_file(ws.path(), "../secret.txt", None),
            Err(ComplianceError::PathTraversal { .. })
        ));
    }

    #[test]
    fn test_memory_file_resolution_read_and_write() {
        let ws = tempdir().unwrap();

        let claude_path = resolve_memory_file(ws.path(), BackendKind::ClaudeCode).unwrap();
        assert!(claude_path.ends_with("CLAUDE.md"));

        let agy_path = resolve_memory_file(ws.path(), BackendKind::Agy).unwrap();
        assert!(agy_path.ends_with("AGENTS.md"));

        let initial = read_memory_file("a1", ws.path(), BackendKind::ClaudeCode).unwrap();
        assert!(!initial.exists);
        assert_eq!(initial.file_name, "CLAUDE.md");
        assert!(initial.content.is_empty());

        let written = write_memory_file(
            "a1",
            ws.path(),
            BackendKind::ClaudeCode,
            "# Project Rules\nUse Rust 2021.",
        )
        .unwrap();
        assert!(written.exists);
        assert!(written.content.contains("Use Rust 2021."));

        let reread = read_memory_file("a1", ws.path(), BackendKind::ClaudeCode).unwrap();
        assert!(reread.exists);
        assert_eq!(reread.content, "# Project Rules\nUse Rust 2021.");
    }

    #[test]
    fn test_copy_attachment_allows_normal_and_blocks_credentials() {
        let ws = tempdir().unwrap();
        let src_dir = tempdir().unwrap();

        // Normal image attachment copies into `<workspace>/.agentdesk/attachments/`
        let img = src_dir.path().join("diagram.png");
        std::fs::write(&img, [0x89, 0x50, 0x4E, 0x47]).unwrap();

        let att = copy_attachment_to_workspace(ws.path(), &img).unwrap();
        assert_eq!(att.original_name, "diagram.png");
        assert_eq!(att.mime_type, "image/png");
        assert!(att.is_image);
        assert_eq!(att.size_bytes, 4);
        assert!(Path::new(&att.stored_path).exists());
        assert!(att.stored_path.contains(".agentdesk"));

        // Blocked credential filename rejected even inside a temp directory
        let fake_creds = src_dir.path().join(".credentials.json");
        std::fs::write(&fake_creds, r#"{"token":"secret"}"#).unwrap();
        let err = copy_attachment_to_workspace(ws.path(), &fake_creds).unwrap_err();
        assert!(matches!(err, ComplianceError::BlockedCredentialPath { .. }));

        // Blocked ~/.claude/.credentials.json rejected
        let err2 = copy_attachment_to_workspace(
            ws.path(),
            Path::new("~/.claude/.credentials.json"),
        )
        .unwrap_err();
        assert!(matches!(err2, ComplianceError::BlockedCredentialPath { .. }));
    }

    #[test]
    fn test_workspace_skills_crud_frontmatter_and_path_guard_safety() {
        let ws = tempdir().unwrap();

        // Save Claude, Gemini, and Agy skills inside workspace
        let s1 = save_workspace_skill(
            ws.path(),
            BackendKind::ClaudeCode,
            "Code Review",
            "---\nname: Code Review\ndescription: Audits Rust diffs carefully\n---\n# Steps\nCheck safety.",
            None,
        )
        .unwrap();
        assert_eq!(s1.backend_dir, ".claude/skills");
        assert_eq!(s1.relative_path, ".claude/skills/code-review/SKILL.md");
        assert_eq!(s1.name, "Code Review");
        assert_eq!(s1.description, "Audits Rust diffs carefully");

        let s2 = save_workspace_skill(
            ws.path(),
            BackendKind::GeminiCli,
            "SQL Helper",
            "# SQL Helper\nWrites safe parameterized SQLite queries.",
            None,
        )
        .unwrap();
        assert_eq!(s2.backend_dir, ".gemini/skills");
        assert_eq!(s2.relative_path, ".gemini/skills/sql-helper/SKILL.md");
        assert_eq!(s2.name, "sql-helper");
        assert_eq!(s2.description, "Writes safe parameterized SQLite queries.");

        let s3 = save_workspace_skill(
            ws.path(),
            BackendKind::Agy,
            "Release Notes",
            "---\ndescription: Generates changelogs\n---\nSummarize PRs.",
            None,
        )
        .unwrap();
        assert_eq!(s3.backend_dir, ".agents/skills");
        assert_eq!(s3.relative_path, ".agents/skills/release-notes/SKILL.md");

        // List prefers backend's native dir first and returns all 3 workspace skills
        let listed = list_workspace_skills(ws.path(), BackendKind::ClaudeCode).unwrap();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].backend_dir, ".claude/skills");

        // Read skill back
        let raw = read_workspace_skill(ws.path(), &s1.relative_path).unwrap();
        assert!(raw.contains("Audits Rust diffs carefully"));

        // Path-guard safety: traversal, arbitrary files, and global ~/.claude or ~/.gemini rejected
        assert!(read_workspace_skill(ws.path(), "../README.md").is_err());
        assert!(read_workspace_skill(ws.path(), "CLAUDE.md").is_err());
        assert!(read_workspace_skill(ws.path(), "~/.claude/skills/foo/SKILL.md").is_err());
        assert!(read_workspace_skill(ws.path(), "~/.gemini/skills/foo/SKILL.md").is_err());
        assert!(save_workspace_skill(
            ws.path(),
            BackendKind::ClaudeCode,
            "../escape",
            "bad",
            None,
        )
        .is_err());
        assert!(save_workspace_skill(
            ws.path(),
            BackendKind::ClaudeCode,
            "evil",
            "bad",
            Some("~/.claude/skills"),
        )
        .is_err());
        assert!(delete_workspace_skill(ws.path(), "README.md").is_err());
        assert!(delete_workspace_skill(ws.path(), ".claude/skills/../../outside/SKILL.md").is_err());

        // Delete removes SKILL.md and empty slug dir
        delete_workspace_skill(ws.path(), &s2.relative_path).unwrap();
        assert_eq!(
            list_workspace_skills(ws.path(), BackendKind::ClaudeCode)
                .unwrap()
                .len(),
            2
        );
        assert!(!ws.path().join(".gemini/skills/sql-helper").exists());
    }

    #[test]
    fn test_sync_project_rules_to_workspace_dual_managed_blocks_preserve_user_content() {
        let ws = tempdir().unwrap();

        // Pre-populate CLAUDE.md with user notes before syncing; leave AGENTS.md missing.
        let claude_initial = "# Personal Notes\nKeep my manual preferences.\n";
        std::fs::write(ws.path().join("CLAUDE.md"), claude_initial).unwrap();

        let paths = sync_project_rules_to_workspace(
            ws.path(),
            "Checkout Rewrite",
            "- Use strict TypeScript\n- Run cargo test before commit",
        )
        .unwrap();
        assert_eq!(paths.len(), 2);
        assert!(paths[0].ends_with("CLAUDE.md"));
        assert!(paths[1].ends_with("AGENTS.md"));

        let claude_after_1 = std::fs::read_to_string(ws.path().join("CLAUDE.md")).unwrap();
        let agents_after_1 = std::fs::read_to_string(ws.path().join("AGENTS.md")).unwrap();

        assert!(claude_after_1.starts_with(claude_initial));
        assert!(claude_after_1.contains(PROJECT_RULES_START_MARKER));
        assert!(claude_after_1.contains("## Project Rules: Checkout Rewrite"));
        assert!(claude_after_1.contains("Use strict TypeScript"));
        assert!(claude_after_1.contains(PROJECT_RULES_END_MARKER));

        assert!(agents_after_1.contains(PROJECT_RULES_START_MARKER));
        assert!(agents_after_1.contains("Run cargo test before commit"));
        assert!(agents_after_1.contains(PROJECT_RULES_END_MARKER));

        // Append user content AFTER the managed block in AGENTS.md, then re-sync updated rules.
        let agents_with_footer = format!("{agents_after_1}\n## User Footer\nDo not erase me.\n");
        std::fs::write(ws.path().join("AGENTS.md"), &agents_with_footer).unwrap();

        sync_project_rules_to_workspace(
            ws.path(),
            "Checkout Rewrite",
            "- Updated rule: zero warnings",
        )
        .unwrap();

        let claude_after_2 = std::fs::read_to_string(ws.path().join("CLAUDE.md")).unwrap();
        let agents_after_2 = std::fs::read_to_string(ws.path().join("AGENTS.md")).unwrap();

        // User header preserved, old rule replaced, marker count still 1
        assert!(claude_after_2.contains("Keep my manual preferences."));
        assert!(claude_after_2.contains("Updated rule: zero warnings"));
        assert!(!claude_after_2.contains("Use strict TypeScript"));
        assert_eq!(
            claude_after_2.matches(PROJECT_RULES_START_MARKER).count(),
            1
        );

        // User footer preserved in AGENTS.md
        assert!(agents_after_2.contains("Updated rule: zero warnings"));
        assert!(agents_after_2.contains("## User Footer\nDo not erase me."));
        assert_eq!(
            agents_after_2.matches(PROJECT_RULES_START_MARKER).count(),
            1
        );

        // Blocked credential workspace rejected
        let err = sync_project_rules_to_workspace(
            Path::new("/Users/alice/.claude"),
            "Bad",
            "rules",
        )
        .unwrap_err();
        assert!(matches!(err, ComplianceError::BlockedCredentialPath { .. }));
    }

    #[test]
    fn test_shared_skills_save_list_sync_delete_and_credential_blocking() {
        let ws = tempdir().unwrap();

        // 1. Save a shared skill -> written identically to all 3 CLI dirs
        let saved = save_shared_skill(
            ws.path(),
            &SaveSharedSkillInput {
                workspace_path: ws.path().to_string_lossy().to_string(),
                slug: None,
                name: "Rust: Safety Audit".to_string(),
                description: "Checks unsafe blocks & error handling".to_string(),
                content: "# Checklist\n- Avoid unwrap()\n- Validate paths".to_string(),
            },
        )
        .unwrap();

        assert_eq!(saved.slug, "rust-safety-audit");
        assert_eq!(saved.name, "Rust: Safety Audit");
        assert_eq!(saved.description, "Checks unsafe blocks & error handling");
        assert_eq!(
            saved.content,
            "# Checklist\n- Avoid unwrap()\n- Validate paths"
        );
        assert_eq!(saved.synced_dirs.len(), 3);
        assert!(saved.all_clis_synced);

        let contents: Vec<String> = SHARED_SKILL_SYNC_DIRS
            .iter()
            .map(|dir| {
                std::fs::read_to_string(
                    ws.path()
                        .join(dir)
                        .join("rust-safety-audit")
                        .join("SKILL.md"),
                )
                .unwrap()
            })
            .collect();
        assert_eq!(contents[0], contents[1]);
        assert_eq!(contents[1], contents[2]);
        assert!(contents[0].starts_with("---\n"));

        // 2. Create a skill in ONLY 1 CLI dir (.claude/skills) -> list reports partial sync
        let single_dir = ws.path().join(".claude/skills/sql-lint");
        std::fs::create_dir_all(&single_dir).unwrap();
        std::fs::write(
            single_dir.join("SKILL.md"),
            "---\nname: SQL Lint\ndescription: Parameterize SQLite queries\n---\n\nAlways use ?1 binds.\n",
        )
        .unwrap();

        let listed = list_shared_skills(ws.path()).unwrap();
        assert_eq!(listed.len(), 2);
        let sql_skill = listed.iter().find(|s| s.slug == "sql-lint").unwrap();
        assert_eq!(sql_skill.synced_dirs, vec![".claude/skills"]);
        assert!(!sql_skill.all_clis_synced);
        assert_eq!(sql_skill.content, "Always use ?1 binds.");

        // 3. sync_all_shared_skills propagates sql-lint into all 3 workspace CLI dirs
        let synced = sync_all_shared_skills(ws.path()).unwrap();
        assert_eq!(synced.len(), 2);
        for skill in &synced {
            assert!(skill.all_clis_synced);
            assert_eq!(skill.synced_dirs.len(), 3);
        }
        assert!(ws.path().join(".agents/skills/sql-lint/SKILL.md").exists());
        assert!(ws.path().join(".gemini/skills/sql-lint/SKILL.md").exists());

        // 4. Delete removes across all 3 dirs and cleans up empty slug folders
        delete_shared_skill(ws.path(), "rust-safety-audit").unwrap();
        for dir in SHARED_SKILL_SYNC_DIRS {
            assert!(!ws.path().join(dir).join("rust-safety-audit").exists());
        }
        assert_eq!(list_shared_skills(ws.path()).unwrap().len(), 1);

        // 5. Security/compliance blocking: traversal & sensitive credential slugs rejected
        assert!(matches!(
            save_shared_skill(
                ws.path(),
                &SaveSharedSkillInput {
                    workspace_path: ws.path().to_string_lossy().to_string(),
                    slug: Some("../escape".to_string()),
                    name: "Escape".to_string(),
                    description: String::new(),
                    content: "bad".to_string(),
                },
            ),
            Err(ComplianceError::PathTraversal { .. })
        ));

        for bad_slug in [".credentials.json", "oauth_creds.json", "id_rsa", "my-oauth-token"] {
            let err = save_shared_skill(
                ws.path(),
                &SaveSharedSkillInput {
                    workspace_path: ws.path().to_string_lossy().to_string(),
                    slug: Some(bad_slug.to_string()),
                    name: "Bad".to_string(),
                    description: String::new(),
                    content: "bad".to_string(),
                },
            )
            .unwrap_err();
            assert!(
                matches!(err, ComplianceError::BlockedCredentialPath { .. }),
                "expected BlockedCredentialPath for `{bad_slug}`, got {err:?}"
            );
            // Verify zero partial files were created in any dir
            for dir in SHARED_SKILL_SYNC_DIRS {
                assert!(!ws.path().join(dir).join(bad_slug).exists());
            }
        }

        assert!(delete_shared_skill(ws.path(), "../escape").is_err());
        assert!(delete_shared_skill(ws.path(), ".credentials.json").is_err());
    }

    #[test]
    fn shared_rules_repo_detection_and_self_ignoring_attachments() {
        let ws = tempdir().unwrap();
        assert!(!is_shared_rules_repo(ws.path()));
        std::fs::create_dir_all(ws.path().join("docs")).unwrap();
        std::fs::write(ws.path().join("docs").join("PARALLEL.md"), "# PARALLEL").unwrap();
        assert!(is_shared_rules_repo(ws.path()));

        let src_dir = tempdir().unwrap();
        let src = src_dir.path().join("note.txt");
        std::fs::write(&src, "hi").unwrap();
        copy_attachment_to_workspace(ws.path(), &src).unwrap();
        let ignore = ws.path().join(".agentdesk").join(".gitignore");
        assert_eq!(std::fs::read_to_string(ignore).unwrap(), "# Created by AgentDesk\n*\n");
    }
}
