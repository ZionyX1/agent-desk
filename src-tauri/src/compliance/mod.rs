//! Compliance & two-layer workspace isolation module for AgentDesk.
//!
//! Enforces hard rules from DESIGN.md §2.5–§2.10:
//! - `path_guard`: canonical workspace containment, cross-platform credential/OAuth deny-list,
//!   and tool-input compliance validation (active even in autonomous mode).
//! - `limits`: thread-safe concurrency cap, daily scheduled-task cap, and rate-limit pause map.
//! - `workspace_fs`: safe workspace listing, bounded file reads, native memory file (`CLAUDE.md`/`AGENTS.md`)
//!   read/write, and safe attachment staging into `<workspace>/.agentdesk/attachments/`.
//! - `deps_audit`: automated checks ensuring zero messaging/notification-bot SDKs and zero
//!   forbidden provider trademarks in app branding.

pub mod cron;
pub mod deps_audit;
pub mod limits;
pub mod mention;
pub mod path_guard;
pub mod redact;
pub mod team_plan;
pub mod workspace_fs;

use thiserror::Error;

pub use cron::{next_run_after, validate_cron_expr, CronSchedule};
pub use limits::{
    RateLimitPause, SessionPermit, UsageLimiter, API_KEY_BANNER_THRESHOLD,
    DEFAULT_CONCURRENCY_CAP, DEFAULT_DAILY_SCHEDULE_CAP, DEFAULT_RATE_LIMIT_FALLBACK_SECS,
};
pub use mention::{
    check_handoff_gate, extract_mentions, format_delta_context, has_actionable_delta,
    message_mentions_agent, resolve_mentioned_agents,
};
pub use redact::{redact_json, redact_secrets};
pub use path_guard::{
    blocked_credential_reason, check_tool_input_compliance, classify_tool_category,
    extract_tool_paths, is_blocked_credential_path, validate_workspace_dir,
    validate_workspace_path,
};
pub use team_plan::{
    build_team_lead_system_prompt, extract_team_plan, extract_team_plan_result,
    validate_and_sanitize_team_plan, RawTeamPlan, ValidatedTeamPlan, MAX_AGENTS_PER_TEAM_PLAN,
    TEAM_PLAN_FENCE_TAG,
};
pub use workspace_fs::{
    copy_attachment_to_workspace, copy_attachments_to_workspace, is_shared_rules_repo, delete_shared_skill,
    delete_workspace_skill, list_shared_skills, list_workspace_files, list_workspace_skills,
    read_memory_file, read_workspace_file, read_workspace_skill, resolve_memory_file,
    save_shared_skill, save_workspace_skill, sync_all_shared_skills,
    sync_project_rules_to_workspace, write_memory_file, ALLOWED_SKILL_DIRS, ATTACHMENTS_REL_DIR,
    DEFAULT_MAX_FILE_BYTES, PROJECT_RULES_END_MARKER, PROJECT_RULES_START_MARKER,
    SHARED_SKILL_SYNC_DIRS,
};

#[derive(Debug, Error)]
pub enum ComplianceError {
    #[error("Compliance blocked credential/OAuth path `{path}`: {reason}")]
    BlockedCredentialPath { path: String, reason: String },

    #[error("Compliance blocked path traversal: `{path}`")]
    PathTraversal { path: String },

    #[error("Compliance blocked path outside workspace (`{workspace}`): `{path}`")]
    OutsideWorkspace { path: String, workspace: String },

    #[error("Invalid workspace `{path}`: {reason}")]
    InvalidWorkspace { path: String, reason: String },

    #[error("Concurrency cap reached ({active}/{cap} active sessions). Wait for an active turn to finish, stop another running thread, or increase Concurrency Cap in Settings.")]
    ConcurrencyCapReached { active: u32, cap: u32 },

    #[error("Daily scheduled-task cap reached ({used}/{cap} runs today). Increase Daily Schedule Cap in Settings or wait until UTC midnight.")]
    DailyScheduleCapReached { used: u32, cap: u32 },

    #[error("{}", format_rate_limit_error(.agent_id, .reset_at.as_deref(), .message.as_deref()))]
    AgentRateLimited {
        agent_id: String,
        reset_at: Option<String>,
        message: Option<String>,
    },

    #[error("File `{path}` exceeds maximum allowed size ({size_bytes} > {max_bytes} bytes)")]
    FileTooLarge {
        path: String,
        size_bytes: u64,
        max_bytes: u64,
    },

    #[error("Invalid cron expression `{expr}`: {reason}")]
    InvalidCronExpression { expr: String, reason: String },

    #[error("Invalid team plan: {reason}")]
    InvalidTeamPlan { reason: String },

    #[error("Agent `{agent_name}` is paused by you. Resume it in Dispatch & Worktrees to let it run again.")]
    AgentPausedByUser { agent_name: String },

    #[error("Compliance blocked destructive command `{command}`: {reason}. This action needs the human: ask in the task's Questions section instead of running it.")]
    DestructiveCommand { command: String, reason: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

fn format_rate_limit_error(
    agent_id: &str,
    reset_at: Option<&str>,
    message: Option<&str>,
) -> String {
    let reset_part = match reset_at.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => format!(" Resets at {r}."),
        None => " Pause auto-expires after 15 minutes or can be resumed manually.".to_string(),
    };
    let detail_part = match message.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => format!(" {m}"),
        None => String::new(),
    };
    format!(
        "Agent `{agent_id}` is paused due to usage/rate limits.{reset_part}{detail_part} No automatic retries are performed; wait for reset or resume the agent manually."
    )
}
