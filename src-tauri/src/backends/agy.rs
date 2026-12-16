//! Antigravity CLI (`agy`) backend adapter.
//!
//! Primary transport: ACP JSON-RPC 2.0 over stdio
//!   `agy acp --stdio --sandbox --add-dir <workspace>`
//! Headless fallback (if ACP handshake fails):
//!   `agy --output-format stream-json --sandbox --add-dir <workspace> [--resume <id>] [--model <m>] -p "<prompt>"`
//!
//! Compliance invariants:
//! - Never passes `--dangerously-skip-permissions`.
//! - Never bundles, patches, or modifies the `agy` CLI binary or its config files.
//! - Never reads `~/.gemini/*`, `~/.antigravity/*`, or any credential/OAuth file.
//! - Runs AgentDesk's Compliance Path Guard FIRST on every `session/request_permission`
//!   (inspecting `tool_name`, `rawInput`/`args`, AND every `locations[].path`) —
//!   hard-denying violations EVEN when `agent.autonomous_mode == true`.
//! - Pauses cleanly on quota exhaustion / rate-limit errors with zero automatic retry loops.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value as JsonValue};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch, Mutex, RwLock};
use uuid::Uuid;

use crate::backends::agy_parser::{
    build_acp_cancel, build_acp_initialize, build_acp_permission_response, build_acp_prompt,
    build_acp_session_fork, build_acp_session_new, build_acp_session_resume, build_acp_set_model,
    classify_acp_tool, format_agy_auth_error, format_agy_turn_prompt,
    is_acp_auto_approvable_readonly, looks_like_agy_auth_error, looks_like_agy_rate_limit,
    parse_acp_line, parse_acp_prompt_usage, parse_agy_models_output, parse_agy_usage_json,
    parse_agy_version, parse_headless_line, AcpFrame, AcpPermissionRequest, AcpSessionUpdate,
    AgyHeadlessFrame, DEFAULT_AGY_MODELS,
};
use crate::backends::claude::ApprovalPolicyOutcome;
use crate::backends::terminal_login::open_login_terminal_for_backend_async;
use crate::backends::{
    format_exit_code, BackendAdapter, BackendError, ComplianceCheckFn, TurnHandle, TurnRequest,
};
use crate::models::{
    Agent, ApprovalDecision, ApprovalDecisionKind, ApprovalStatus, BackendKind, BackendQuota,
    BackendStatus, Message, MessageRole, StreamEvent, ToolApprovalRequest, ToolCallInfo, UsageInfo,
};

pub const AGY_DOCS_URL: &str = "https://antigravity.google";
pub const AGY_INSTALL_COMMAND: &str = "Install Antigravity CLI (agy) from https://antigravity.google";

const ACP_INIT_TIMEOUT: Duration = Duration::from_secs(15);
const ACP_SESSION_TIMEOUT: Duration = Duration::from_secs(20);
const STATUS_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const RATE_LIMIT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_secs(3);
const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(6);
const STDERR_CAP_BYTES: usize = 16 * 1024;

// ============================================================================
// Binary Detection (PATH + standard official install locations)
// ============================================================================

/// Detects the official `agy` binary on `PATH` and standard install locations.
/// Never modifies or bundles the CLI binary.
pub fn find_agy_binary() -> Option<PathBuf> {
    let candidates = candidate_binary_names();

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in &candidates {
                let full = dir.join(name);
                if is_executable_file(&full) {
                    return Some(full);
                }
            }
        }
    }

    for path in well_known_install_paths() {
        if is_executable_file(&path) {
            return Some(path);
        }
    }

    None
}

fn candidate_binary_names() -> Vec<&'static str> {
    #[cfg(target_os = "windows")]
    {
        vec!["agy.exe", "agy.cmd", "agy.bat", "agy"]
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec!["agy"]
    }
}

fn well_known_install_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local_app_data);
            paths.push(base.join("Programs").join("agy").join("agy.exe"));
            paths.push(base.join("agy").join("bin").join("agy.exe"));
            paths.push(base.join("agy").join("agy.exe"));
        }
        if let Some(home) = dirs::home_dir() {
            paths.push(home.join(".local").join("bin").join("agy.exe"));
        }
        if let Some(app_data) = std::env::var_os("APPDATA") {
            paths.push(PathBuf::from(app_data).join("npm").join("agy.cmd"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(home) = dirs::home_dir() {
            paths.push(home.join(".local").join("bin").join("agy"));
        }
        paths.push(PathBuf::from("/usr/local/bin/agy"));
        paths.push(PathBuf::from("/opt/homebrew/bin/agy"));
    }
    paths
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

// ============================================================================
// Pure CLI Argument Builders (Unit-Tested)
// ============================================================================

/// Builds arguments for primary ACP JSON-RPC stdio transport.
/// Security invariant: ALWAYS passes `--sandbox` and NEVER passes
/// `--dangerously-skip-permissions`, so every side-effect tool call routes
/// through `session/request_permission` + AgentDesk Compliance Path Guard.
pub fn build_agy_acp_args(request: &TurnRequest) -> Vec<String> {
    let mut args = vec![
        "acp".to_string(),
        "--stdio".to_string(),
        "--sandbox".to_string(),
        "--add-dir".to_string(),
        request.agent.workspace_path.clone(),
    ];
    push_linked_worktree_git_dir(&mut args, &request.agent.workspace_path);
    args
}

/// When the agent workspace is a linked git worktree (`../mech-wt/T-0xx`), `git commit` inside
/// it writes objects/refs to the main checkout's `.git` folder. Under `--sandbox` that folder is
/// outside the workspace, so it is added as an extra directory. Only the shared `.git` folder is
/// added, never the main checkout's working files.
fn push_linked_worktree_git_dir(args: &mut Vec<String>, workspace_path: &str) {
    if let Some(common) =
        crate::orchestration::linked_worktree_common_dir(Path::new(workspace_path))
    {
        if crate::compliance::blocked_credential_reason(&common).is_none() {
            args.push("--add-dir".to_string());
            args.push(common.to_string_lossy().to_string());
        }
    }
}

/// Builds arguments for documented headless `stream-json` fallback mode.
/// Critical flag order (verified against `agy` v1.5.24): `--output-format stream-json`
/// MUST appear BEFORE `-p "<prompt>"` because `-p` consumes the following argument as prompt text.
pub fn build_agy_headless_args(request: &TurnRequest, formatted_prompt: &str) -> Vec<String> {
    let mut args = vec![
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--sandbox".to_string(),
        "--add-dir".to_string(),
        request.agent.workspace_path.clone(),
    ];
    push_linked_worktree_git_dir(&mut args, &request.agent.workspace_path);

    if !request.agent.model.trim().is_empty() {
        args.push("--model".to_string());
        args.push(request.agent.model.trim().to_string());
    }

    if let Some(ref sid) = request.resume_session_id {
        let trimmed = sid.trim();
        if !trimmed.is_empty() && !request.fork_session {
            args.push("--resume".to_string());
            args.push(trimmed.to_string());
        }
    }

    args.push("-p".to_string());
    args.push(formatted_prompt.to_string());
    args
}

// ============================================================================
// 4-Step Approval Policy for `agy` ACP `session/request_permission`
// ============================================================================

/// Evaluates the 4-step Approval Gate policy for an `agy` ACP permission request:
/// 1. Compliance Path Guard FIRST on `enriched_input_for_compliance()` AND every
///    individual `locations[].path` — hard-denies EVEN when `agent.autonomous_mode == true`.
/// 2. `agent.autonomous_mode == true` -> auto-approve.
/// 3. `agent.auto_approve_readonly == true` AND known enabled read-only tool/kind -> auto-approve.
/// 4. Otherwise -> require explicit user Approve / Deny.
pub fn evaluate_agy_approval_policy(
    agent: &Agent,
    req: &AcpPermissionRequest,
    compliance_check: &ComplianceCheckFn,
) -> ApprovalPolicyOutcome {
    let workspace = Path::new(&agent.workspace_path);

    let enriched = req.enriched_input_for_compliance();
    if let Err(reason) = (compliance_check)(workspace, &req.tool_name, &enriched) {
        return ApprovalPolicyOutcome::ComplianceDenied { reason };
    }

    // Explicitly verify every individual location path as well so multi-location requests
    // can never sneak a blocked credential or out-of-workspace path in `locations[1..]`.
    for loc in &req.locations {
        let loc_json = json!({ "file_path": loc });
        if let Err(reason) = (compliance_check)(workspace, &req.tool_name, &loc_json) {
            return ApprovalPolicyOutcome::ComplianceDenied { reason };
        }
    }

    if let Err(reason) = check_agy_tool_config_allowed(&agent.tool_config, req) {
        return ApprovalPolicyOutcome::ComplianceDenied { reason };
    }

    if agent.autonomous_mode || crate::backends::automated_mode() {
        return ApprovalPolicyOutcome::AutoApprovedAutonomous;
    }

    if agent.auto_approve_readonly
        && is_acp_auto_approvable_readonly(
            &req.tool_name,
            req.tool_kind.as_deref(),
            &agent.tool_config,
        )
    {
        return ApprovalPolicyOutcome::AutoApprovedReadOnly;
    }

    ApprovalPolicyOutcome::RequireUserApproval {
        category: classify_acp_tool(&req.tool_name, req.tool_kind.as_deref()),
    }
}

/// Enforces `agent.tool_config` capability toggles (`allow_mcp`, `allow_web`, `allow_shell`,
/// `allow_files_write`, `allow_files_read`, `disallowed_tools`) and blocks transient in-process
/// `schedule` timers before autonomous/automated auto-approval.
fn check_agy_tool_config_allowed(
    tc: &crate::models::AgentToolConfig,
    req: &AcpPermissionRequest,
) -> Result<(), String> {
    let name_trimmed = req.tool_name.trim();
    let lower_name = name_trimmed.to_ascii_lowercase();
    let lower_kind = req
        .tool_kind
        .as_deref()
        .map(|k| k.trim().to_ascii_lowercase());

    if tc
        .disallowed_tools
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .any(|d| d.eq_ignore_ascii_case(name_trimmed))
    {
        return Err(format!(
            "Tool `{}` is disallowed by this agent's tool configuration.",
            name_trimmed
        ));
    }

    if lower_name == "schedule" {
        return Err(
            "Tool `schedule` is disabled in AgentDesk turns (use AgentDesk Scheduled Tasks instead)."
                .to_string(),
        );
    }

    let is_mcp = lower_name.starts_with("mcp_")
        || lower_name.starts_with("mcp__")
        || matches!(
            lower_name.as_str(),
            "call_mcp_tool" | "list_resources" | "read_resource"
        );
    if is_mcp && !tc.allow_mcp {
        return Err(format!(
            "MCP tool `{}` is disabled for this agent (`allow_mcp = false`).",
            name_trimmed
        ));
    }

    let is_web = matches!(lower_kind.as_deref(), Some("fetch"))
        || matches!(
            lower_name.as_str(),
            "websearch" | "search_web" | "webfetch" | "read_url_content"
        );
    if is_web && !tc.allow_web {
        return Err(format!(
            "Web tool `{}` is disabled for this agent (`allow_web = false`).",
            name_trimmed
        ));
    }

    let is_shell = matches!(lower_kind.as_deref(), Some("execute") | Some("shell"))
        || matches!(
            lower_name.as_str(),
            "run_command" | "bash" | "sh" | "powershell" | "cmd" | "send_command_input"
        );
    if is_shell && !tc.allow_shell {
        return Err(format!(
            "Shell tool `{}` is disabled for this agent (`allow_shell = false`).",
            name_trimmed
        ));
    }

    let is_write = matches!(
        lower_kind.as_deref(),
        Some("edit") | Some("write") | Some("delete") | Some("move")
    ) || matches!(
        lower_name.as_str(),
        "write"
            | "write_file"
            | "write_to_file"
            | "edit"
            | "edit_file"
            | "multi_edit"
            | "multiedit"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "delete_file"
            | "notebookedit"
    );
    if is_write && !tc.allow_files_write {
        return Err(format!(
            "File write tool `{}` is disabled for this agent (`allow_files_write = false`).",
            name_trimmed
        ));
    }

    let is_file_read = matches!(lower_kind.as_deref(), Some("read") | Some("search"))
        || matches!(
            lower_name.as_str(),
            "read"
                | "read_file"
                | "view_file"
                | "view_file_outline"
                | "view_code_item"
                | "glob"
                | "find_by_name"
                | "grep"
                | "grep_search"
                | "ls"
                | "list_dir"
                | "listdir"
        );
    if is_file_read && !tc.allow_files_read {
        return Err(format!(
            "File read tool `{}` is disabled for this agent (`allow_files_read = false`).",
            name_trimmed
        ));
    }

    Ok(())
}

// ============================================================================
// AgyAdapter Implementation
// ============================================================================

struct ActiveRun {
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

struct DoneGuard {
    done_tx: watch::Sender<bool>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
    thread_id: String,
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        if let Ok(mut runs) = self.active_runs.try_lock() {
            runs.remove(&self.thread_id);
        } else {
            let active_runs = Arc::clone(&self.active_runs);
            let thread_id = self.thread_id.clone();
            tokio::spawn(async move {
                active_runs.lock().await.remove(&thread_id);
            });
        }
        if let Ok(mut pending) = self.pending_approvals.try_lock() {
            let removed = drain_pending_approvals_locked(&mut pending, &self.thread_id);
            emit_resolved_for_cleared(removed, "Turn ended");
        } else {
            let pending = Arc::clone(&self.pending_approvals);
            let thread_id = self.thread_id.clone();
            tokio::spawn(async move {
                clear_pending_approvals_for_thread(&pending, &thread_id, "Turn ended").await;
            });
        }
        let _ = self.done_tx.send(true);
    }
}

struct PendingApproval {
    request: ToolApprovalRequest,
    responder: oneshot::Sender<ApprovalDecision>,
    event_tx: mpsc::UnboundedSender<StreamEvent>,
}

#[derive(Debug, Clone, Default)]
struct CachedRateLimit {
    reset_at: Option<String>,
    message: Option<String>,
    recorded_at: Option<DateTime<Utc>>,
}

impl CachedRateLimit {
    fn is_active(&self) -> bool {
        if self.message.is_none() && self.reset_at.is_none() {
            return false;
        }
        if let Some(ref iso) = self.reset_at {
            if let Ok(dt) = DateTime::parse_from_rfc3339(iso) {
                return dt.with_timezone(&Utc) > Utc::now();
            }
        }
        self.recorded_at
            .map(|t| Utc::now().signed_duration_since(t).num_seconds() < 300)
            .unwrap_or(false)
    }
}

pub struct AgyAdapter {
    binary_override: Option<PathBuf>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
    rate_limit: Arc<RwLock<CachedRateLimit>>,
}

impl AgyAdapter {
    pub fn new() -> Self {
        Self {
            binary_override: None,
            active_runs: Arc::new(Mutex::new(HashMap::new())),
            pending_approvals: Arc::new(Mutex::new(HashMap::new())),
            rate_limit: Arc::new(RwLock::new(CachedRateLimit::default())),
        }
    }

    /// Creates an adapter targeting a specific binary path (useful for mock-ACP tests).
    pub fn with_binary(path: PathBuf) -> Self {
        Self {
            binary_override: Some(path),
            ..Self::new()
        }
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(ref p) = self.binary_override {
            if is_executable_file(p) {
                return Some(p.clone());
            }
            return None;
        }
        find_agy_binary()
    }
}

impl Default for AgyAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl BackendAdapter for AgyAdapter {
    fn kind(&self) -> BackendKind {
        BackendKind::Agy
    }

    fn display_name(&self) -> &'static str {
        "Antigravity CLI (agy)"
    }

    async fn detect_status(&self) -> BackendStatus {
        let install_command = AGY_INSTALL_COMMAND.to_string();
        let docs_url = AGY_DOCS_URL.to_string();

        let Some(binary) = self.resolve_binary() else {
            return BackendStatus {
                backend: BackendKind::Agy,
                display_name: self.display_name().to_string(),
                installed: false,
                binary_path: None,
                version: None,
                authenticated: false,
                auth_account_label: None,
                rate_limited: false,
                rate_limit_reset_at: None,
                rate_limit_message: None,
                install_command,
                docs_url,
                error: Some(
                    "Antigravity CLI (`agy`) was not found on PATH. Install it using the official docs."
                        .to_string(),
                ),
            };
        };

        let binary_str = binary.to_string_lossy().to_string();

        let version = match run_short_cli_command(&binary, &["--version"]).await {
            Ok((_code, stdout, _stderr)) => parse_agy_version(&stdout),
            Err(_) => None,
        };

        let mut authenticated = false;
        let mut auth_account_label = None;
        let mut quota_exhausted = false;
        let mut quota_reset_at = None;
        let mut quota_message = None;

        let status_error = match run_short_cli_command(&binary, &["usage", "--json"]).await {
            Ok((code, stdout, stderr)) => match parse_agy_usage_json(code, &stdout, &stderr) {
                Ok(parsed) => {
                    authenticated = parsed.authenticated;
                    if authenticated {
                        auth_account_label = Some("Signed in".to_string());
                    }
                    if parsed.quota.is_exhausted {
                        quota_exhausted = true;
                        quota_reset_at = parsed.quota.reset_at.clone();
                        quota_message = Some(format!(
                            "agy quota exhausted ({}). Agent paused (no automatic retries).",
                            parsed.quota.summary
                        ));
                    }
                    parsed.error
                }
                Err(err) => Some(err),
            },
            Err(err) => Some(format!("Failed to check agy usage status: {}", err)),
        };

        let rl = self.rate_limit.read().await.clone();
        let cached_rl = rl.is_active();
        let rate_limited = quota_exhausted || cached_rl;

        BackendStatus {
            backend: BackendKind::Agy,
            display_name: self.display_name().to_string(),
            installed: true,
            binary_path: Some(binary_str),
            version,
            authenticated,
            auth_account_label,
            rate_limited,
            rate_limit_reset_at: if quota_exhausted {
                quota_reset_at
            } else if cached_rl {
                rl.reset_at
            } else {
                None
            },
            rate_limit_message: if quota_exhausted {
                quota_message
            } else if cached_rl {
                rl.message
            } else {
                None
            },
            install_command,
            docs_url,
            error: status_error,
        }
    }

    async fn get_quota(&self) -> Option<BackendQuota> {
        let binary = self.resolve_binary()?;
        let (code, stdout, stderr) = run_short_cli_command(&binary, &["usage", "--json"])
            .await
            .ok()?;
        let parsed = parse_agy_usage_json(code, &stdout, &stderr).ok()?;
        if !parsed.authenticated {
            return None;
        }
        Some(parsed.quota)
    }

    async fn list_models(&self) -> Vec<String> {
        if let Some(binary) = self.resolve_binary() {
            if let Ok((Some(0), stdout, _stderr)) = run_short_cli_command(&binary, &["models"]).await
            {
                let parsed = parse_agy_models_output(&stdout);
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
        DEFAULT_AGY_MODELS.iter().map(|s| (*s).to_string()).collect()
    }

    async fn start_turn(
        &self,
        request: TurnRequest,
        event_tx: mpsc::UnboundedSender<StreamEvent>,
        compliance_check: ComplianceCheckFn,
    ) -> Result<TurnHandle, BackendError> {
        let workspace = Path::new(&request.agent.workspace_path);
        if !workspace.exists() || !workspace.is_dir() {
            return Err(BackendError::InvalidWorkspace(format!(
                "Workspace directory does not exist: {}",
                request.agent.workspace_path
            )));
        }

        let binary = self.resolve_binary().ok_or_else(|| {
            BackendError::BinaryNotFound(format!(
                "Antigravity CLI (`agy`) not found. {} ({})",
                AGY_INSTALL_COMMAND, AGY_DOCS_URL
            ))
        })?;

        let thread_id = request.thread_id.clone();
        let agent_id = request.agent.id.clone();
        let message_id = request
            .assistant_message_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);

        {
            let mut runs = self.active_runs.lock().await;
            if runs.contains_key(&thread_id) {
                return Err(BackendError::AlreadyRunning(thread_id));
            }
            runs.insert(
                thread_id.clone(),
                ActiveRun {
                    cancel_tx,
                    done_rx,
                },
            );
        }

        let ctx = AgyTurnContext {
            binary,
            request,
            message_id: message_id.clone(),
            event_tx,
            compliance_check,
            active_runs: Arc::clone(&self.active_runs),
            pending_approvals: Arc::clone(&self.pending_approvals),
            rate_limit: Arc::clone(&self.rate_limit),
            cancel_rx,
        };

        let guard_runs = Arc::clone(&self.active_runs);
        let guard_pending = Arc::clone(&self.pending_approvals);
        let guard_tid = thread_id.clone();

        tokio::spawn(async move {
            let _done_guard = DoneGuard {
                done_tx,
                active_runs: guard_runs,
                pending_approvals: guard_pending,
                thread_id: guard_tid,
            };
            run_agy_turn_with_fallback(ctx).await;
        });

        Ok(TurnHandle {
            thread_id,
            agent_id,
            message_id,
            backend: BackendKind::Agy,
        })
    }

    async fn respond_approval(&self, decision: ApprovalDecision) -> Result<(), BackendError> {
        let pending = {
            let mut map = self.pending_approvals.lock().await;
            map.remove(&decision.request_id)
        };

        let Some(entry) = pending else {
            return Err(BackendError::ApprovalNotFound(decision.request_id));
        };

        let _ = entry.responder.send(decision);
        Ok(())
    }

    async fn list_pending_approvals(&self, thread_id: Option<&str>) -> Vec<ToolApprovalRequest> {
        let map = self.pending_approvals.lock().await;
        map.values()
            .filter(|entry| {
                thread_id
                    .map(|tid| entry.request.thread_id == tid)
                    .unwrap_or(true)
            })
            .map(|entry| entry.request.clone())
            .collect()
    }

    async fn cancel_run(&self, thread_id: &str) -> Result<(), BackendError> {
        let run = {
            let runs = self.active_runs.lock().await;
            runs.get(thread_id)
                .map(|r| (r.cancel_tx.clone(), r.done_rx.clone()))
        };

        clear_pending_approvals_for_thread(&self.pending_approvals, thread_id, "Turn stopped")
            .await;

        if let Some((tx, mut done_rx)) = run {
            let _ = tx.send(true);
            let _ = tokio::time::timeout(
                CANCEL_WAIT_TIMEOUT,
                done_rx.wait_for(|&finished| finished),
            )
            .await;
        }
        Ok(())
    }

    async fn cancel_all(&self) {
        let runs: Vec<(watch::Sender<bool>, watch::Receiver<bool>)> = {
            let map = self.active_runs.lock().await;
            map.values()
                .map(|r| (r.cancel_tx.clone(), r.done_rx.clone()))
                .collect()
        };

        let removed_all: Vec<PendingApproval> = {
            let mut pending = self.pending_approvals.lock().await;
            pending.drain().map(|(_, v)| v).collect()
        };
        emit_resolved_for_cleared(removed_all, "Application shutting down");

        for (tx, _) in &runs {
            let _ = tx.send(true);
        }

        let mut join_set = tokio::task::JoinSet::new();
        for (_, mut done_rx) in runs {
            join_set.spawn(async move {
                let _ = done_rx.wait_for(|&finished| finished).await;
            });
        }

        let _ = tokio::time::timeout(CANCEL_WAIT_TIMEOUT, async move {
            while join_set.join_next().await.is_some() {}
        })
        .await;
    }

    async fn open_login_terminal(&self) -> Result<(), BackendError> {
        let binary = self.resolve_binary();
        open_login_terminal_for_backend_async(BackendKind::Agy, binary.as_deref())
            .await
            .map_err(BackendError::TerminalLaunchFailed)
    }

    async fn active_run_count(&self) -> usize {
        self.active_runs.lock().await.len()
    }
}

// ============================================================================
// Async Turn Driver: Primary ACP JSON-RPC + Headless Stream-JSON Fallback
// ============================================================================

struct AgyTurnContext {
    binary: PathBuf,
    request: TurnRequest,
    message_id: String,
    event_tx: mpsc::UnboundedSender<StreamEvent>,
    compliance_check: ComplianceCheckFn,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
    rate_limit: Arc<RwLock<CachedRateLimit>>,
    cancel_rx: watch::Receiver<bool>,
}

enum AcpAttemptOutcome {
    Completed,
    FallbackToHeadless(String),
}

async fn run_agy_turn_with_fallback(mut ctx: AgyTurnContext) {
    let thread_id = ctx.request.thread_id.clone();

    match run_agy_acp_turn(&mut ctx).await {
        AcpAttemptOutcome::Completed => {}
        AcpAttemptOutcome::FallbackToHeadless(reason) => {
            tracing::warn!(
                "agy ACP handshake unavailable ({}); falling back to headless stream-json mode",
                reason
            );
            run_agy_headless_turn(&mut ctx).await;
        }
    }

    cleanup_turn(&ctx.active_runs, &ctx.pending_approvals, &thread_id, "Turn ended").await;
}

struct AcpAccumulator {
    cli_session_id: Option<String>,
    accumulated_text: String,
    accumulated_thinking: String,
    tool_calls: Vec<ToolCallInfo>,
    tool_approval_statuses: Arc<Mutex<HashMap<String, ApprovalStatus>>>,
    rate_limited: bool,
}

impl AcpAccumulator {
    fn new(initial_session_id: Option<String>) -> Self {
        Self {
            cli_session_id: initial_session_id,
            accumulated_text: String::new(),
            accumulated_thinking: String::new(),
            tool_calls: Vec::new(),
            tool_approval_statuses: Arc::new(Mutex::new(HashMap::new())),
            rate_limited: false,
        }
    }

    async fn finalize_tool_calls(&self) -> Vec<ToolCallInfo> {
        let statuses = self.tool_approval_statuses.lock().await;
        self.tool_calls
            .iter()
            .cloned()
            .map(|mut tc| {
                if let Some(st) = statuses.get(&tc.id) {
                    tc.approval_status = Some(*st);
                }
                tc
            })
            .collect()
    }
}

async fn run_agy_acp_turn(ctx: &mut AgyTurnContext) -> AcpAttemptOutcome {
    let thread_id = ctx.request.thread_id.clone();
    let agent_id = ctx.request.agent.id.clone();
    let workspace = Path::new(&ctx.request.agent.workspace_path);

    let acp_args = build_agy_acp_args(&ctx.request);
    let mut cmd = Command::new(&ctx.binary);
    cmd.args(&acp_args)
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return AcpAttemptOutcome::FallbackToHeadless(format!("spawn failed: {}", e));
        }
    };

    let Some(stdin) = child.stdin.take() else {
        terminate_child(&mut child).await;
        return AcpAttemptOutcome::FallbackToHeadless("stdin unavailable".to_string());
    };
    let Some(stdout) = child.stdout.take() else {
        terminate_child(&mut child).await;
        return AcpAttemptOutcome::FallbackToHeadless("stdout unavailable".to_string());
    };

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 2048];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                if buf.len() < STDERR_CAP_BYTES {
                    let take = (STDERR_CAP_BYTES - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    });

    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
    let stdin_writer_task = tokio::spawn(async move {
        let mut stdin = stdin;
        while let Some(line) = stdin_rx.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdin.write_all(b"\n").await.is_err() {
                break;
            }
            if stdin.flush().await.is_err() {
                break;
            }
        }
        let _ = stdin.shutdown().await;
    });

    let (approval_stop_tx, approval_stop_rx) = watch::channel(false);
    let mut lines = BufReader::new(stdout).lines();

    // 1. ACP `initialize` handshake (id = 1)
    if stdin_tx.send(build_acp_initialize(1)).is_err() {
        let _ = approval_stop_tx.send(true);
        drop(stdin_tx);
        terminate_child(&mut child).await;
        return AcpAttemptOutcome::FallbackToHeadless("stdin closed on initialize".to_string());
    }

    let init_ok = wait_for_rpc_response(&mut lines, &mut ctx.cancel_rx, 1, ACP_INIT_TIMEOUT).await;
    match init_ok {
        RpcWaitOutcome::Cancelled => {
            let _ = approval_stop_tx.send(true);
            drop(stdin_tx);
            terminate_child(&mut child).await;
            let _ = ctx.event_tx.send(StreamEvent::TurnStopped {
                thread_id,
                agent_id,
                reason: "Stopped by user".to_string(),
            });
            return AcpAttemptOutcome::Completed;
        }
        RpcWaitOutcome::Response(Ok(_init_result)) => {}
        RpcWaitOutcome::Response(Err(rpc_err)) => {
            let _ = approval_stop_tx.send(true);
            drop(stdin_tx);
            terminate_child(&mut child).await;
            let stderr_text = collect_stderr(stderr_handle).await;
            let combined = combine_detail(&rpc_err.message, &stderr_text);
            if looks_like_agy_auth_error(&combined, Some(rpc_err.code)) {
                emit_agy_error_and_message(ctx, None, None, Vec::new(), None, None, format_agy_auth_error(&combined));
                return AcpAttemptOutcome::Completed;
            }
            if looks_like_agy_rate_limit(&combined, Some(rpc_err.code)) {
                emit_agy_rate_limit_and_error(ctx, &combined, None, None, Vec::new(), None, None).await;
                return AcpAttemptOutcome::Completed;
            }
            return AcpAttemptOutcome::FallbackToHeadless(format!(
                "ACP initialize error {}: {}",
                rpc_err.code, rpc_err.message
            ));
        }
        RpcWaitOutcome::Failed(reason) => {
            let _ = approval_stop_tx.send(true);
            drop(stdin_tx);
            terminate_child(&mut child).await;
            let stderr_text = collect_stderr(stderr_handle).await;
            if looks_like_agy_auth_error(&stderr_text, None) {
                emit_agy_error_and_message(ctx, None, None, Vec::new(), None, None, format_agy_auth_error(&stderr_text));
                return AcpAttemptOutcome::Completed;
            }
            if looks_like_agy_rate_limit(&stderr_text, None) {
                emit_agy_rate_limit_and_error(ctx, &stderr_text, None, None, Vec::new(), None, None).await;
                return AcpAttemptOutcome::Completed;
            }
            return AcpAttemptOutcome::FallbackToHeadless(reason);
        }
    }

    // 2. ACP `session/new`, `session/resume`, or `session/fork` (id = 2)
    let mut next_id: u64 = 2;
    let session_req_id = next_id;
    next_id += 1;

    let had_resume_session = ctx
        .request
        .resume_session_id
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let mut created_fresh_session = !had_resume_session;

    let session_cmd = match ctx.request.resume_session_id.as_deref().map(str::trim) {
        Some(sid) if !sid.is_empty() && ctx.request.fork_session => {
            build_acp_session_fork(session_req_id, sid, &ctx.request.agent.workspace_path)
        }
        Some(sid) if !sid.is_empty() => {
            build_acp_session_resume(session_req_id, sid, &ctx.request.agent.workspace_path)
        }
        _ => build_acp_session_new(session_req_id, &ctx.request.agent.workspace_path),
    };

    let _ = stdin_tx.send(session_cmd);
    let session_id = match wait_for_rpc_response(
        &mut lines,
        &mut ctx.cancel_rx,
        session_req_id,
        ACP_SESSION_TIMEOUT,
    )
    .await
    {
        RpcWaitOutcome::Cancelled => {
            let _ = approval_stop_tx.send(true);
            drop(stdin_tx);
            terminate_child(&mut child).await;
            let _ = ctx.event_tx.send(StreamEvent::TurnStopped {
                thread_id,
                agent_id,
                reason: "Stopped by user".to_string(),
            });
            return AcpAttemptOutcome::Completed;
        }
        RpcWaitOutcome::Response(Ok(res)) => res
            .get("sessionId")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or_else(|| {
                // Only reuse resume_session_id when session/resume succeeded without echoing sessionId.
                if had_resume_session && !ctx.request.fork_session {
                    ctx.request.resume_session_id.clone()
                } else {
                    None
                }
            }),
        RpcWaitOutcome::Response(Err(rpc_err))
            if looks_like_agy_auth_error(&rpc_err.message, Some(rpc_err.code)) =>
        {
            let _ = approval_stop_tx.send(true);
            drop(stdin_tx);
            terminate_child(&mut child).await;
            emit_agy_error_and_message(
                ctx,
                None,
                None,
                Vec::new(),
                None,
                None,
                format_agy_auth_error(&rpc_err.message),
            );
            return AcpAttemptOutcome::Completed;
        }
        RpcWaitOutcome::Response(Err(_)) if had_resume_session => {
            // Resume/fork failed (e.g. session expired): fall back cleanly to `session/new`
            // and mark `created_fresh_session = true` so `role_prompt` is re-injected.
            created_fresh_session = true;
            let fallback_id = next_id;
            next_id += 1;
            let _ = stdin_tx.send(build_acp_session_new(
                fallback_id,
                &ctx.request.agent.workspace_path,
            ));
            match wait_for_rpc_response(
                &mut lines,
                &mut ctx.cancel_rx,
                fallback_id,
                ACP_SESSION_TIMEOUT,
            )
            .await
            {
                RpcWaitOutcome::Cancelled => {
                    let _ = approval_stop_tx.send(true);
                    drop(stdin_tx);
                    terminate_child(&mut child).await;
                    let _ = ctx.event_tx.send(StreamEvent::TurnStopped {
                        thread_id,
                        agent_id,
                        reason: "Stopped by user".to_string(),
                    });
                    return AcpAttemptOutcome::Completed;
                }
                RpcWaitOutcome::Response(Ok(res)) => res
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                RpcWaitOutcome::Response(Err(fb_err))
                    if looks_like_agy_auth_error(&fb_err.message, Some(fb_err.code)) =>
                {
                    let _ = approval_stop_tx.send(true);
                    drop(stdin_tx);
                    terminate_child(&mut child).await;
                    emit_agy_error_and_message(
                        ctx,
                        None,
                        None,
                        Vec::new(),
                        None,
                        None,
                        format_agy_auth_error(&fb_err.message),
                    );
                    return AcpAttemptOutcome::Completed;
                }
                RpcWaitOutcome::Response(Err(_)) | RpcWaitOutcome::Failed(_) => None,
            }
        }
        RpcWaitOutcome::Response(Err(rpc_err)) => {
            let _ = approval_stop_tx.send(true);
            drop(stdin_tx);
            terminate_child(&mut child).await;
            if looks_like_agy_rate_limit(&rpc_err.message, Some(rpc_err.code)) {
                emit_agy_rate_limit_and_error(
                    ctx,
                    &rpc_err.message,
                    None,
                    None,
                    Vec::new(),
                    None,
                    None,
                )
                .await;
            } else {
                emit_agy_error_and_message(
                    ctx,
                    None,
                    None,
                    Vec::new(),
                    None,
                    None,
                    format!("agy ACP session error: {}", rpc_err.message),
                );
            }
            return AcpAttemptOutcome::Completed;
        }
        RpcWaitOutcome::Failed(reason) => {
            let _ = approval_stop_tx.send(true);
            drop(stdin_tx);
            terminate_child(&mut child).await;
            let stderr_text = collect_stderr(stderr_handle).await;
            if looks_like_agy_auth_error(&stderr_text, None) {
                emit_agy_error_and_message(
                    ctx,
                    None,
                    None,
                    Vec::new(),
                    None,
                    None,
                    format_agy_auth_error(&stderr_text),
                );
                return AcpAttemptOutcome::Completed;
            }
            if looks_like_agy_rate_limit(&stderr_text, None) {
                emit_agy_rate_limit_and_error(ctx, &stderr_text, None, None, Vec::new(), None, None).await;
                return AcpAttemptOutcome::Completed;
            }
            return AcpAttemptOutcome::FallbackToHeadless(format!("session creation: {}", reason));
        }
    };

    let Some(active_session_id) = session_id else {
        let _ = approval_stop_tx.send(true);
        drop(stdin_tx);
        terminate_child(&mut child).await;
        let stderr_text = collect_stderr(stderr_handle).await;
        if looks_like_agy_auth_error(&stderr_text, None) {
            emit_agy_error_and_message(
                ctx,
                None,
                None,
                Vec::new(),
                None,
                None,
                format_agy_auth_error(&stderr_text),
            );
            return AcpAttemptOutcome::Completed;
        }
        return AcpAttemptOutcome::FallbackToHeadless("ACP session/new returned no sessionId".into());
    };

    let _ = ctx.event_tx.send(StreamEvent::SessionStarted {
        thread_id: thread_id.clone(),
        agent_id: agent_id.clone(),
        cli_session_id: active_session_id.clone(),
    });

    // 3. Optional `session/set_model` when the agent configures a specific model.
    let model = ctx.request.agent.model.trim().to_string();
    if !model.is_empty() && model != "default" {
        let set_model_id = next_id;
        next_id += 1;
        let _ = stdin_tx.send(build_acp_set_model(set_model_id, &active_session_id, &model));
        match wait_for_rpc_response(
            &mut lines,
            &mut ctx.cancel_rx,
            set_model_id,
            Duration::from_secs(5),
        )
        .await
        {
            RpcWaitOutcome::Response(Ok(_)) => {}
            RpcWaitOutcome::Cancelled => {
                let _ = stdin_tx.send(build_acp_cancel(&active_session_id));
                let _ = approval_stop_tx.send(true);
                drop(stdin_tx);
                terminate_child(&mut child).await;
                let _ = ctx.event_tx.send(StreamEvent::TurnStopped {
                    thread_id,
                    agent_id,
                    reason: "Stopped by user".to_string(),
                });
                return AcpAttemptOutcome::Completed;
            }
            RpcWaitOutcome::Response(Err(rpc_err)) => {
                let _ = approval_stop_tx.send(true);
                drop(stdin_tx);
                terminate_child(&mut child).await;
                let detail = if looks_like_agy_auth_error(&rpc_err.message, Some(rpc_err.code)) {
                    format_agy_auth_error(&rpc_err.message)
                } else {
                    format!(
                        "agy rejected model `{}`: {}. Select a supported model in Agent Settings.",
                        model, rpc_err.message
                    )
                };
                emit_agy_error_and_message(
                    ctx,
                    None,
                    None,
                    Vec::new(),
                    None,
                    Some(active_session_id),
                    detail,
                );
                return AcpAttemptOutcome::Completed;
            }
            RpcWaitOutcome::Failed(reason) => {
                let _ = approval_stop_tx.send(true);
                drop(stdin_tx);
                terminate_child(&mut child).await;
                let stderr_text = collect_stderr(stderr_handle).await;
                let detail = if !stderr_text.is_empty() {
                    if looks_like_agy_auth_error(&stderr_text, None) {
                        format_agy_auth_error(&stderr_text)
                    } else {
                        format!("agy failed while selecting model `{}`: {}", model, stderr_text)
                    }
                } else {
                    format!("agy failed while selecting model `{}`: {}", model, reason)
                };
                emit_agy_error_and_message(
                    ctx,
                    None,
                    None,
                    Vec::new(),
                    None,
                    Some(active_session_id),
                    detail,
                );
                return AcpAttemptOutcome::Completed;
            }
        }
    }

    // 4. Send `session/prompt` (injecting agent role prompt cleanly whenever a fresh session was created).
    let prompt_id = next_id;
    let is_first_turn = created_fresh_session;
    let formatted_prompt = format_agy_turn_prompt(
        &ctx.request.user_prompt,
        &ctx.request.agent.role_prompt,
        is_first_turn,
        &ctx.request.attachments,
    );
    if stdin_tx
        .send(build_acp_prompt(prompt_id, &active_session_id, &formatted_prompt))
        .is_err()
    {
        let _ = approval_stop_tx.send(true);
        drop(stdin_tx);
        terminate_child(&mut child).await;
        let stderr_text = collect_stderr(stderr_handle).await;
        let detail = if !stderr_text.is_empty() {
            if looks_like_agy_auth_error(&stderr_text, None) {
                format_agy_auth_error(&stderr_text)
            } else {
                format!("agy ACP closed stdin before accepting prompt: {}", stderr_text)
            }
        } else {
            "agy ACP closed stdin before accepting prompt".to_string()
        };
        emit_agy_error_and_message(
            ctx,
            None,
            None,
            Vec::new(),
            None,
            Some(active_session_id),
            detail,
        );
        return AcpAttemptOutcome::Completed;
    }

    // 5. Stream `session/update` & `session/request_permission` until `session/prompt` response.
    let mut acc = AcpAccumulator::new(Some(active_session_id.clone()));
    let mut cancelled = false;
    let mut turn_finished = false;
    let mut timed_out = false;
    let mut io_error_detail: Option<String> = None;

    while !cancelled && !turn_finished {
        let idle_sleep = tokio::time::sleep(crate::backends::stream_idle_timeout());
        tokio::select! {
            _ = ctx.cancel_rx.changed() => {
                if *ctx.cancel_rx.borrow() {
                    cancelled = true;
                    break;
                }
            }
            _ = idle_sleep => {
                if has_pending_approval_for_thread(&ctx.pending_approvals, &thread_id).await {
                    // Watchdog paused while waiting on user tool approval.
                    continue;
                }
                timed_out = true;
                break;
            }
            next = lines.next_line() => {
                match next {
                    Ok(Some(line)) => {
                        match parse_acp_line(&line) {
                            Ok(Some(AcpFrame::SessionUpdate { update, .. })) => {
                                handle_acp_session_update(update, ctx, &mut acc);
                            }
                            Ok(Some(AcpFrame::PermissionRequest(perm_req))) => {
                                handle_acp_permission_request(
                                    perm_req,
                                    ctx,
                                    &acc,
                                    &stdin_tx,
                                    &approval_stop_rx,
                                ).await;
                            }
                            Ok(Some(AcpFrame::Response { id, result, error }))
                                if rpc_id_matches(&id, prompt_id) =>
                            {
                                handle_acp_prompt_response(result, error, ctx, &mut acc).await;
                                turn_finished = true;
                            }
                            Ok(Some(_)) | Ok(None) => {}
                            Err(e) => {
                                tracing::debug!("Ignoring non-JSON-RPC line from agy ACP: {}", e);
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        io_error_detail = Some(format!("Error reading agy ACP stdout: {}", e));
                        break;
                    }
                }
            }
        }
    }

    // 6. Shutdown: send `session/cancel` if cancelled, close stdin EOF, terminate or await exit.
    if cancelled {
        let _ = stdin_tx.send(build_acp_cancel(&active_session_id));
    }

    let _ = approval_stop_tx.send(true);
    drop(stdin_tx);
    let _ = tokio::time::timeout(Duration::from_secs(1), stdin_writer_task).await;

    if cancelled {
        terminate_child(&mut child).await;
        if !acc.accumulated_text.trim().is_empty() || !acc.tool_calls.is_empty() {
            let finalized_tools = acc.finalize_tool_calls().await;
            let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            let message = Message {
                id: ctx.message_id.clone(),
                thread_id: thread_id.clone(),
                role: MessageRole::Assistant,
                content: acc.accumulated_text.clone(),
                thinking: if acc.accumulated_thinking.is_empty() {
                    None
                } else {
                    Some(acc.accumulated_thinking.clone())
                },
                agent_id: Some(ctx.request.agent.id.clone()),
                agent_name: Some(ctx.request.agent.name.clone()),
                backend: Some(BackendKind::Agy),
                attachments: Vec::new(),
                tool_calls: finalized_tools,
                usage: None,
                is_error: false,
                created_at: now,
            };
            let _ = ctx.event_tx.send(StreamEvent::TurnCompleted {
                thread_id: thread_id.clone(),
                agent_id: agent_id.clone(),
                message,
                usage: None,
                cli_session_id: acc.cli_session_id.clone(),
            });
        }
        let _ = ctx.event_tx.send(StreamEvent::TurnStopped {
            thread_id,
            agent_id,
            reason: "Stopped by user".to_string(),
        });
    } else if turn_finished {
        if tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.wait())
            .await
            .is_err()
        {
            terminate_child(&mut child).await;
        }
    } else {
        let exit_code = if timed_out {
            terminate_child(&mut child).await;
            None
        } else {
            match tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.wait()).await {
                Ok(Ok(status)) => Some(status.code()),
                Ok(Err(_)) => None,
                Err(_) => {
                    terminate_child(&mut child).await;
                    None
                }
            }
        };
        let stderr_text = collect_stderr(stderr_handle).await;
        let finalized_tools = acc.finalize_tool_calls().await;
        let partial_text = if acc.accumulated_text.trim().is_empty() {
            None
        } else {
            Some(acc.accumulated_text.clone())
        };
        let partial_thinking = if acc.accumulated_thinking.is_empty() {
            None
        } else {
            Some(acc.accumulated_thinking.clone())
        };

        if !stderr_text.is_empty()
            && looks_like_agy_rate_limit(&stderr_text, None)
            && !acc.rate_limited
        {
            acc.rate_limited = true;
            emit_agy_rate_limit_and_error(
                ctx,
                &stderr_text,
                partial_text,
                partial_thinking,
                finalized_tools,
                None,
                acc.cli_session_id.clone(),
            )
            .await;
        } else {
            let detail = if timed_out {
                format!(
                    "Antigravity CLI (agy) stopped responding for {}s and was terminated. Try sending your request again.",
                    crate::backends::stream_idle_timeout().as_secs()
                )
            } else if !stderr_text.is_empty() {
                if looks_like_agy_auth_error(&stderr_text, None) {
                    format_agy_auth_error(&stderr_text)
                } else {
                    let code_note = exit_code
                        .map(|c| format!(" ({})", format_exit_code(c)))
                        .unwrap_or_default();
                    format!("agy ACP exited unexpectedly{}: {}", code_note, stderr_text)
                }
            } else if let Some(io_err) = io_error_detail {
                io_err
            } else {
                let code_note = exit_code
                    .map(|c| format!(" ({})", format_exit_code(c)))
                    .unwrap_or_default();
                format!("agy ACP exited before completing the turn{}.", code_note)
            };
            emit_agy_error_and_message(
                ctx,
                partial_text,
                partial_thinking,
                finalized_tools,
                None,
                acc.cli_session_id.clone(),
                detail,
            );
        }
    }

    AcpAttemptOutcome::Completed
}

fn handle_acp_session_update(
    update: AcpSessionUpdate,
    ctx: &AgyTurnContext,
    acc: &mut AcpAccumulator,
) {
    let thread_id = &ctx.request.thread_id;
    let agent_id = &ctx.request.agent.id;

    match update {
        AcpSessionUpdate::AgentMessageChunk(text) => {
            if !text.is_empty() {
                acc.accumulated_text.push_str(&text);
                let _ = ctx.event_tx.send(StreamEvent::TextDelta {
                    thread_id: thread_id.clone(),
                    agent_id: agent_id.clone(),
                    message_id: ctx.message_id.clone(),
                    delta: text,
                });
            }
        }
        AcpSessionUpdate::AgentThoughtChunk(thinking) => {
            if !thinking.is_empty() {
                acc.accumulated_thinking.push_str(&thinking);
                let _ = ctx.event_tx.send(StreamEvent::ThinkingDelta {
                    thread_id: thread_id.clone(),
                    agent_id: agent_id.clone(),
                    message_id: ctx.message_id.clone(),
                    delta: thinking,
                });
            }
        }
        AcpSessionUpdate::ToolCall {
            tool_call_id,
            name,
            kind,
            input,
            ..
        } => {
            if !acc.tool_calls.iter().any(|tc| tc.id == tool_call_id) {
                let tc = ToolCallInfo {
                    id: tool_call_id,
                    name: name.clone(),
                    input,
                    output: None,
                    is_error: false,
                    category: classify_acp_tool(&name, kind.as_deref()),
                    approval_status: None,
                };
                acc.tool_calls.push(tc.clone());
                let _ = ctx.event_tx.send(StreamEvent::ToolUse {
                    thread_id: thread_id.clone(),
                    agent_id: agent_id.clone(),
                    message_id: ctx.message_id.clone(),
                    tool_call: tc,
                });
            }
        }
        AcpSessionUpdate::ToolCallUpdate {
            tool_call_id,
            status,
            output,
            is_error,
            ..
        } => {
            if status == "completed" || status == "failed" || status == "error" {
                let output_str = output.unwrap_or_default();
                if let Some(tc) = acc.tool_calls.iter_mut().find(|t| t.id == tool_call_id) {
                    tc.output = Some(output_str.clone());
                    tc.is_error = is_error;
                }
                let _ = ctx.event_tx.send(StreamEvent::ToolResult {
                    thread_id: thread_id.clone(),
                    agent_id: agent_id.clone(),
                    message_id: ctx.message_id.clone(),
                    tool_call_id,
                    output: output_str,
                    is_error,
                });
            }
        }
        AcpSessionUpdate::UsageUpdate { .. } | AcpSessionUpdate::Other(_) => {}
    }
}

async fn handle_acp_permission_request(
    req: AcpPermissionRequest,
    ctx: &AgyTurnContext,
    acc: &AcpAccumulator,
    stdin_tx: &mpsc::UnboundedSender<String>,
    approval_stop_rx: &watch::Receiver<bool>,
) {
    let thread_id = ctx.request.thread_id.clone();
    let agent = &ctx.request.agent;

    let outcome = evaluate_agy_approval_policy(agent, &req, &ctx.compliance_check);

    match outcome {
        ApprovalPolicyOutcome::ComplianceDenied { reason } => {
            let deny_msg = format!("Blocked by AgentDesk compliance guard: {}", reason);
            let reply = build_acp_permission_response(&req.id, req.reject_option_id().as_deref());
            let _ = stdin_tx.send(reply);

            if let Some(ref tid) = req.tool_call_id {
                acc.tool_approval_statuses
                    .lock()
                    .await
                    .insert(tid.clone(), ApprovalStatus::ComplianceBlocked);
            }
            let _ = ctx.event_tx.send(StreamEvent::ApprovalResolved {
                request_id: req.id.to_string(),
                thread_id,
                status: ApprovalStatus::ComplianceBlocked,
                reason: Some(deny_msg),
            });
        }
        ApprovalPolicyOutcome::AutoApprovedAutonomous => {
            let allow_opt = req.allow_option_id();
            let _ = stdin_tx.send(build_acp_permission_response(&req.id, Some(&allow_opt)));
            if let Some(ref tid) = req.tool_call_id {
                acc.tool_approval_statuses
                    .lock()
                    .await
                    .insert(tid.clone(), ApprovalStatus::AutoApproved);
            }
            let _ = ctx.event_tx.send(StreamEvent::ApprovalResolved {
                request_id: req.id.to_string(),
                thread_id,
                status: ApprovalStatus::AutoApproved,
                reason: Some("Auto-approved (autonomous mode)".to_string()),
            });
        }
        ApprovalPolicyOutcome::AutoApprovedReadOnly => {
            let allow_opt = req.allow_option_id();
            let _ = stdin_tx.send(build_acp_permission_response(&req.id, Some(&allow_opt)));
            if let Some(ref tid) = req.tool_call_id {
                acc.tool_approval_statuses
                    .lock()
                    .await
                    .insert(tid.clone(), ApprovalStatus::AutoApproved);
            }
            let _ = ctx.event_tx.send(StreamEvent::ApprovalResolved {
                request_id: req.id.to_string(),
                thread_id,
                status: ApprovalStatus::AutoApproved,
                reason: Some("Auto-approved (read-only tool)".to_string()),
            });
        }
        ApprovalPolicyOutcome::RequireUserApproval { category } => {
            let ui_request_id = Uuid::new_v4().to_string();
            let rpc_id = req.id.clone();
            let allow_opt = req.allow_option_id();
            let reject_opt = req.reject_option_id();
            let tool_call_id = req.tool_call_id.clone();
            let target_paths = req.all_target_paths();

            let approval_request = ToolApprovalRequest {
                request_id: ui_request_id.clone(),
                thread_id: thread_id.clone(),
                agent_id: agent.id.clone(),
                agent_name: agent.name.clone(),
                backend: BackendKind::Agy,
                tool_name: req.tool_name.clone(),
                tool_input: req.input,
                category,
                description: req
                    .title
                    .unwrap_or_else(|| format!("Allow tool `{}`", req.tool_name)),
                target_paths,
                status: ApprovalStatus::Pending,
                created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            };

            let (tx, rx) = oneshot::channel::<ApprovalDecision>();
            {
                let mut map = ctx.pending_approvals.lock().await;
                map.insert(
                    ui_request_id.clone(),
                    PendingApproval {
                        request: approval_request.clone(),
                        responder: tx,
                        event_tx: ctx.event_tx.clone(),
                    },
                );
            }

            let _ = ctx.event_tx.send(StreamEvent::ApprovalRequested {
                request: approval_request,
            });

            let stdin_tx = stdin_tx.clone();
            let event_tx = ctx.event_tx.clone();
            let pending_approvals = Arc::clone(&ctx.pending_approvals);
            let tool_statuses = Arc::clone(&acc.tool_approval_statuses);
            let mut stop_rx = approval_stop_rx.clone();

            tokio::spawn(async move {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if let Some(removed) = pending_approvals.lock().await.remove(&ui_request_id) {
                            emit_resolved_for_cleared(vec![removed], "Turn stopped or ended");
                        }
                    }
                    res = rx => {
                        match res {
                            Ok(decision) => {
                                let (reply_line, status, reason) = match decision.decision {
                                    ApprovalDecisionKind::Approve => (
                                        build_acp_permission_response(&rpc_id, Some(&allow_opt)),
                                        ApprovalStatus::Approved,
                                        decision.reason,
                                    ),
                                    ApprovalDecisionKind::Deny => {
                                        let reason_text = decision
                                            .reason
                                            .clone()
                                            .unwrap_or_else(|| "Denied by user".to_string());
                                        (
                                            build_acp_permission_response(&rpc_id, reject_opt.as_deref()),
                                            ApprovalStatus::Denied,
                                            Some(reason_text),
                                        )
                                    }
                                };
                                let _ = stdin_tx.send(reply_line);
                                if let Some(tid) = tool_call_id {
                                    tool_statuses.lock().await.insert(tid, status);
                                }
                                let _ = event_tx.send(StreamEvent::ApprovalResolved {
                                    request_id: ui_request_id,
                                    thread_id,
                                    status,
                                    reason,
                                });
                            }
                            Err(_) => {
                                let _ = stdin_tx.send(build_acp_permission_response(&rpc_id, None));
                            }
                        }
                    }
                }
            });
        }
    }
}

async fn handle_acp_prompt_response(
    result: Option<JsonValue>,
    error: Option<crate::backends::agy_parser::AcpRpcError>,
    ctx: &AgyTurnContext,
    acc: &mut AcpAccumulator,
) {
    let thread_id = &ctx.request.thread_id;
    let agent = &ctx.request.agent;
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let finalized_tools = acc.finalize_tool_calls().await;

    if let Some(err) = error {
        let partial_text = if acc.accumulated_text.trim().is_empty() {
            None
        } else {
            Some(acc.accumulated_text.clone())
        };
        let partial_thinking = if acc.accumulated_thinking.is_empty() {
            None
        } else {
            Some(acc.accumulated_thinking.clone())
        };

        if looks_like_agy_rate_limit(&err.message, Some(err.code)) && !acc.rate_limited {
            acc.rate_limited = true;
            emit_agy_rate_limit_and_error(
                ctx,
                &err.message,
                partial_text,
                partial_thinking,
                finalized_tools,
                None,
                acc.cli_session_id.clone(),
            )
            .await;
            return;
        }

        let formatted_err = if looks_like_agy_auth_error(&err.message, Some(err.code)) {
            format_agy_auth_error(&err.message)
        } else {
            err.message
        };

        emit_agy_error_and_message(
            ctx,
            partial_text,
            partial_thinking,
            finalized_tools,
            None,
            acc.cli_session_id.clone(),
            formatted_err,
        );
        return;
    }

    let usage = result.as_ref().and_then(parse_acp_prompt_usage);
    let message = Message {
        id: ctx.message_id.clone(),
        thread_id: thread_id.clone(),
        role: MessageRole::Assistant,
        content: acc.accumulated_text.clone(),
        thinking: if acc.accumulated_thinking.is_empty() {
            None
        } else {
            Some(acc.accumulated_thinking.clone())
        },
        agent_id: Some(agent.id.clone()),
        agent_name: Some(agent.name.clone()),
        backend: Some(BackendKind::Agy),
        attachments: Vec::new(),
        tool_calls: finalized_tools,
        usage: usage.clone(),
        is_error: false,
        created_at: now,
    };

    let _ = ctx.event_tx.send(StreamEvent::TurnCompleted {
        thread_id: thread_id.clone(),
        agent_id: agent.id.clone(),
        message,
        usage,
        cli_session_id: acc.cli_session_id.clone(),
    });
}

// ============================================================================
// Documented Headless Fallback (`agy --output-format stream-json ... -p`)
// ============================================================================

async fn run_agy_headless_turn(ctx: &mut AgyTurnContext) {
    let thread_id = ctx.request.thread_id.clone();
    let agent = &ctx.request.agent;
    let workspace = Path::new(&agent.workspace_path);

    let is_first_turn = ctx
        .request
        .resume_session_id
        .as_deref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true);
    let formatted_prompt = format_agy_turn_prompt(
        &ctx.request.user_prompt,
        &agent.role_prompt,
        is_first_turn,
        &ctx.request.attachments,
    );

    let args = build_agy_headless_args(&ctx.request, &formatted_prompt);
    let mut cmd = Command::new(&ctx.binary);
    cmd.args(&args)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            emit_agy_error_and_message(
                ctx,
                None,
                None,
                Vec::new(),
                None,
                ctx.request.resume_session_id.clone(),
                format!("Failed to spawn agy headless fallback: {}", e),
            );
            return;
        }
    };

    let Some(stdout) = child.stdout.take() else {
        terminate_child(&mut child).await;
        emit_agy_error_and_message(
            ctx,
            None,
            None,
            Vec::new(),
            None,
            ctx.request.resume_session_id.clone(),
            "Failed to acquire stdout pipe for agy headless fallback".to_string(),
        );
        return;
    };

    // Always drain stderr (capped at STDERR_CAP_BYTES) so pipe buffers can never deadlock
    // and auth/crash diagnostics are never silently swallowed.
    let stderr_handle = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 2048];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                if buf.len() < STDERR_CAP_BYTES {
                    let take = (STDERR_CAP_BYTES - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    });

    let mut lines = BufReader::new(stdout).lines();
    let mut cli_session_id = ctx.request.resume_session_id.clone();
    let mut accumulated_text = String::new();
    let mut accumulated_thinking = String::new();
    let mut last_usage: Option<UsageInfo> = None;
    let mut turn_finished = false;
    let mut cancelled = false;
    let mut timed_out = false;
    let mut io_error_detail: Option<String> = None;
    let mut raw_stdout_fallback = String::new();

    while !cancelled && !turn_finished {
        let idle_sleep = tokio::time::sleep(crate::backends::stream_idle_timeout());
        tokio::select! {
            _ = ctx.cancel_rx.changed() => {
                if *ctx.cancel_rx.borrow() {
                    cancelled = true;
                    break;
                }
            }
            _ = idle_sleep => {
                timed_out = true;
                break;
            }
            next = lines.next_line() => {
                match next {
                    Ok(Some(line)) => {
                        match parse_headless_line(&line) {
                            Ok(Some(AgyHeadlessFrame::Init { conversation_id, .. })) => {
                                if !conversation_id.is_empty() {
                                    cli_session_id = Some(conversation_id.clone());
                                    let _ = ctx.event_tx.send(StreamEvent::SessionStarted {
                                        thread_id: thread_id.clone(),
                                        agent_id: agent.id.clone(),
                                        cli_session_id: conversation_id,
                                    });
                                }
                            }
                            Ok(Some(AgyHeadlessFrame::StepUpdate {
                                conversation_id,
                                text_delta,
                                thinking_delta,
                                usage,
                                ..
                            })) => {
                                if let Some(cid) = conversation_id {
                                    if !cid.is_empty() && cli_session_id.is_none() {
                                        cli_session_id = Some(cid);
                                    }
                                }
                                if let Some(delta) = text_delta {
                                    if !delta.is_empty() {
                                        accumulated_text.push_str(&delta);
                                        let _ = ctx.event_tx.send(StreamEvent::TextDelta {
                                            thread_id: thread_id.clone(),
                                            agent_id: agent.id.clone(),
                                            message_id: ctx.message_id.clone(),
                                            delta,
                                        });
                                    }
                                }
                                if let Some(th) = thinking_delta {
                                    if !th.is_empty() {
                                        accumulated_thinking.push_str(&th);
                                        let _ = ctx.event_tx.send(StreamEvent::ThinkingDelta {
                                            thread_id: thread_id.clone(),
                                            agent_id: agent.id.clone(),
                                            message_id: ctx.message_id.clone(),
                                            delta: th,
                                        });
                                    }
                                }
                                if let Some(u) = usage {
                                    last_usage = Some(u);
                                }
                            }
                            Ok(Some(AgyHeadlessFrame::Result {
                                conversation_id,
                                status,
                                response,
                                error,
                                usage,
                                ..
                            })) => {
                                if let Some(cid) = conversation_id {
                                    if !cid.is_empty() {
                                        cli_session_id = Some(cid);
                                    }
                                }
                                let is_err = !status.eq_ignore_ascii_case("SUCCESS") || error.is_some();
                                let final_usage = usage.or(last_usage.clone());
                                let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

                                if is_err {
                                    let err_msg = error.unwrap_or_else(|| {
                                        format!("agy headless turn ended with status {}", status)
                                    });
                                    let partial_text = if accumulated_text.trim().is_empty() {
                                        None
                                    } else {
                                        Some(accumulated_text.clone())
                                    };
                                    let partial_thinking = if accumulated_thinking.is_empty() {
                                        None
                                    } else {
                                        Some(accumulated_thinking.clone())
                                    };
                                    if looks_like_agy_rate_limit(&err_msg, None) {
                                        emit_agy_rate_limit_and_error(
                                            ctx,
                                            &err_msg,
                                            partial_text,
                                            partial_thinking,
                                            Vec::new(),
                                            final_usage,
                                            cli_session_id.clone(),
                                        )
                                        .await;
                                    } else {
                                        let formatted = if looks_like_agy_auth_error(&err_msg, None) {
                                            format_agy_auth_error(&err_msg)
                                        } else {
                                            err_msg
                                        };
                                        emit_agy_error_and_message(
                                            ctx,
                                            partial_text,
                                            partial_thinking,
                                            Vec::new(),
                                            final_usage,
                                            cli_session_id.clone(),
                                            formatted,
                                        );
                                    }
                                } else {
                                    let content = if accumulated_text.is_empty() {
                                        response.unwrap_or_default()
                                    } else {
                                        accumulated_text.clone()
                                    };
                                    let message = Message {
                                        id: ctx.message_id.clone(),
                                        thread_id: thread_id.clone(),
                                        role: MessageRole::Assistant,
                                        content,
                                        thinking: if accumulated_thinking.is_empty() {
                                            None
                                        } else {
                                            Some(accumulated_thinking.clone())
                                        },
                                        agent_id: Some(agent.id.clone()),
                                        agent_name: Some(agent.name.clone()),
                                        backend: Some(BackendKind::Agy),
                                        attachments: Vec::new(),
                                        tool_calls: Vec::new(),
                                        usage: final_usage.clone(),
                                        is_error: false,
                                        created_at: now,
                                    };
                                    let _ = ctx.event_tx.send(StreamEvent::TurnCompleted {
                                        thread_id: thread_id.clone(),
                                        agent_id: agent.id.clone(),
                                        message,
                                        usage: final_usage,
                                        cli_session_id: cli_session_id.clone(),
                                    });
                                }
                                turn_finished = true;
                            }
                            Ok(Some(AgyHeadlessFrame::Unknown { .. })) | Ok(None) => {}
                            Err(e) => {
                                let trimmed = line.trim();
                                if !trimmed.is_empty() && raw_stdout_fallback.len() < 4096 {
                                    if !raw_stdout_fallback.is_empty() {
                                        raw_stdout_fallback.push('\n');
                                    }
                                    raw_stdout_fallback.push_str(trimmed);
                                }
                                tracing::debug!("Ignoring malformed headless line: {}", e);
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        io_error_detail = Some(format!("Error reading agy headless stdout: {}", e));
                        break;
                    }
                }
            }
        }
    }

    if cancelled {
        terminate_child(&mut child).await;
        if !accumulated_text.trim().is_empty() {
            let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            let message = Message {
                id: ctx.message_id.clone(),
                thread_id: thread_id.clone(),
                role: MessageRole::Assistant,
                content: accumulated_text,
                thinking: if accumulated_thinking.is_empty() {
                    None
                } else {
                    Some(accumulated_thinking)
                },
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                backend: Some(BackendKind::Agy),
                attachments: Vec::new(),
                tool_calls: Vec::new(),
                usage: last_usage.clone(),
                is_error: false,
                created_at: now,
            };
            let _ = ctx.event_tx.send(StreamEvent::TurnCompleted {
                thread_id: thread_id.clone(),
                agent_id: agent.id.clone(),
                message,
                usage: last_usage,
                cli_session_id,
            });
        }
        let _ = ctx.event_tx.send(StreamEvent::TurnStopped {
            thread_id,
            agent_id: agent.id.clone(),
            reason: "Stopped by user".to_string(),
        });
    } else if turn_finished {
        if tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.wait())
            .await
            .is_err()
        {
            terminate_child(&mut child).await;
        }
    } else {
        // Headless exited / crashed / timed out before emitting a `result` frame.
        let exit_code = if timed_out {
            terminate_child(&mut child).await;
            None
        } else {
            match tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.wait()).await {
                Ok(Ok(status)) => Some(status.code()),
                Ok(Err(_)) => None,
                Err(_) => {
                    terminate_child(&mut child).await;
                    None
                }
            }
        };
        let stderr_text = collect_stderr(stderr_handle).await;
        let combined_diag = combine_detail(&stderr_text, &raw_stdout_fallback);
        let partial_text = if accumulated_text.trim().is_empty() {
            None
        } else {
            Some(accumulated_text)
        };
        let partial_thinking = if accumulated_thinking.is_empty() {
            None
        } else {
            Some(accumulated_thinking)
        };

        if !combined_diag.is_empty() && looks_like_agy_auth_error(&combined_diag, None) {
            emit_agy_error_and_message(
                ctx,
                partial_text,
                partial_thinking,
                Vec::new(),
                last_usage,
                cli_session_id,
                format_agy_auth_error(&combined_diag),
            );
        } else if !combined_diag.is_empty() && looks_like_agy_rate_limit(&combined_diag, None) {
            emit_agy_rate_limit_and_error(
                ctx,
                &combined_diag,
                partial_text,
                partial_thinking,
                Vec::new(),
                last_usage,
                cli_session_id,
            )
            .await;
        } else {
            let detail = if timed_out {
                format!(
                    "Antigravity CLI (agy) stopped responding for {}s and was terminated. Try sending your request again.",
                    crate::backends::stream_idle_timeout().as_secs()
                )
            } else if !combined_diag.is_empty() {
                let code_note = exit_code
                    .map(|c| format!(" ({})", format_exit_code(c)))
                    .unwrap_or_default();
                format!("Antigravity CLI (agy) exited unexpectedly{}: {}", code_note, combined_diag)
            } else if let Some(io_err) = io_error_detail {
                io_err
            } else {
                let code_note = exit_code
                    .map(|c| format!(" ({})", format_exit_code(c)))
                    .unwrap_or_default();
                format!(
                    "Antigravity CLI (agy) exited before completing the turn{}.",
                    code_note
                )
            };
            emit_agy_error_and_message(
                ctx,
                partial_text,
                partial_thinking,
                Vec::new(),
                last_usage,
                cli_session_id,
                detail,
            );
        }
    }
}

fn combine_detail(primary: &str, secondary: &str) -> String {
    let p = primary.trim();
    let s = secondary.trim();
    match (p.is_empty(), s.is_empty()) {
        (true, true) => String::new(),
        (false, true) => p.to_string(),
        (true, false) => s.to_string(),
        (false, false) => {
            if p.contains(s) {
                p.to_string()
            } else {
                format!("{}\n{}", p, s)
            }
        }
    }
}

async fn collect_stderr(handle: Option<tokio::task::JoinHandle<String>>) -> String {
    match handle {
        Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => String::new(),
    }
}

async fn fetch_agy_reset_at(binary: &Path) -> Option<String> {
    let mut cmd = Command::new(binary);
    cmd.args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = tokio::time::timeout(RATE_LIMIT_PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let parsed = parse_agy_usage_json(output.status.code(), &stdout, &stderr).ok()?;
    parsed.quota.reset_at
}

fn emit_agy_error_and_message(
    ctx: &AgyTurnContext,
    partial_text: Option<String>,
    partial_thinking: Option<String>,
    tool_calls: Vec<ToolCallInfo>,
    usage: Option<UsageInfo>,
    cli_session_id: Option<String>,
    detail: String,
) {
    let thread_id = &ctx.request.thread_id;
    let agent = &ctx.request.agent;
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

    let _ = ctx.event_tx.send(StreamEvent::Error {
        thread_id: thread_id.clone(),
        agent_id: agent.id.clone(),
        message: detail.clone(),
    });

    let content = match partial_text {
        Some(text) if !text.trim().is_empty() => {
            format!("{}\n\n[Error: {}]", text.trim_end(), detail)
        }
        _ => detail,
    };

    let message = Message {
        id: ctx.message_id.clone(),
        thread_id: thread_id.clone(),
        role: MessageRole::Assistant,
        content,
        thinking: partial_thinking,
        agent_id: Some(agent.id.clone()),
        agent_name: Some(agent.name.clone()),
        backend: Some(BackendKind::Agy),
        attachments: Vec::new(),
        tool_calls,
        usage: usage.clone(),
        is_error: true,
        created_at: now,
    };

    let _ = ctx.event_tx.send(StreamEvent::TurnCompleted {
        thread_id: thread_id.clone(),
        agent_id: agent.id.clone(),
        message,
        usage,
        cli_session_id,
    });
}

#[allow(clippy::too_many_arguments)]
async fn emit_agy_rate_limit_and_error(
    ctx: &AgyTurnContext,
    raw_reason: &str,
    partial_text: Option<String>,
    partial_thinking: Option<String>,
    tool_calls: Vec<ToolCallInfo>,
    usage: Option<UsageInfo>,
    cli_session_id: Option<String>,
) {
    let reset_at = fetch_agy_reset_at(&ctx.binary).await;
    let msg = match &reset_at {
        Some(reset) => format!(
            "agy usage/rate limit reached: {}. Resets at {}. Agent paused (no automatic retries).",
            raw_reason.trim(),
            reset
        ),
        None => format!(
            "agy usage/rate limit reached: {}. Agent paused (no automatic retries).",
            raw_reason.trim()
        ),
    };
    {
        let mut rl = ctx.rate_limit.write().await;
        rl.reset_at = reset_at.clone();
        rl.message = Some(msg.clone());
        rl.recorded_at = Some(Utc::now());
    }
    let _ = ctx.event_tx.send(StreamEvent::RateLimited {
        thread_id: ctx.request.thread_id.clone(),
        agent_id: ctx.request.agent.id.clone(),
        backend: BackendKind::Agy,
        reset_at,
        message: msg.clone(),
    });
    emit_agy_error_and_message(
        ctx,
        partial_text,
        partial_thinking,
        tool_calls,
        usage,
        cli_session_id,
        msg,
    );
}

// ============================================================================
// RPC Wait & Process Helpers
// ============================================================================

enum RpcWaitOutcome {
    Response(Result<JsonValue, crate::backends::agy_parser::AcpRpcError>),
    Cancelled,
    Failed(String),
}

async fn wait_for_rpc_response<R: tokio::io::AsyncBufRead + Unpin>(
    lines: &mut tokio::io::Lines<R>,
    cancel_rx: &mut watch::Receiver<bool>,
    expected_id: u64,
    timeout: Duration,
) -> RpcWaitOutcome {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return RpcWaitOutcome::Cancelled;
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                return RpcWaitOutcome::Failed(format!("timed out waiting for ACP response id={}", expected_id));
            }
            next = lines.next_line() => {
                match next {
                    Ok(Some(line)) => {
                        match parse_acp_line(&line) {
                            Ok(Some(AcpFrame::Response { id, result, error }))
                                if rpc_id_matches(&id, expected_id) =>
                            {
                                if let Some(err) = error {
                                    return RpcWaitOutcome::Response(Err(err));
                                }
                                return RpcWaitOutcome::Response(Ok(result.unwrap_or(JsonValue::Null)));
                            }
                            Ok(_) => {}
                            Err(_) => {}
                        }
                    }
                    Ok(None) => {
                        return RpcWaitOutcome::Failed("ACP stdout reached EOF before response".to_string());
                    }
                    Err(e) => {
                        return RpcWaitOutcome::Failed(format!("ACP stdout I/O error: {}", e));
                    }
                }
            }
        }
    }
}

fn rpc_id_matches(id: &JsonValue, expected: u64) -> bool {
    if id.as_u64() == Some(expected) {
        return true;
    }
    if let Some(s) = id.as_str() {
        return s == expected.to_string();
    }
    false
}

async fn run_short_cli_command(
    binary: &Path,
    args: &[&str],
) -> Result<(Option<i32>, String, String), String> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = tokio::time::timeout(STATUS_COMMAND_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "agy status command timed out".to_string())?
        .map_err(|e| format!("Failed to run agy command: {}", e))?;

    Ok((
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

async fn terminate_child(child: &mut Child) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();

            if tokio::time::timeout(Duration::from_millis(1500), child.wait())
                .await
                .is_ok()
            {
                return;
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(pid) = child.id() {
            crate::backends::kill_process_tree(pid);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

async fn has_pending_approval_for_thread(
    pending: &Arc<Mutex<HashMap<String, PendingApproval>>>,
    thread_id: &str,
) -> bool {
    let map = pending.lock().await;
    map.values().any(|entry| entry.request.thread_id == thread_id)
}

fn drain_pending_approvals_locked(
    map: &mut HashMap<String, PendingApproval>,
    thread_id: &str,
) -> Vec<PendingApproval> {
    let keys: Vec<String> = map
        .iter()
        .filter(|(_, entry)| entry.request.thread_id == thread_id)
        .map(|(k, _)| k.clone())
        .collect();
    let mut removed = Vec::with_capacity(keys.len());
    for k in keys {
        if let Some(entry) = map.remove(&k) {
            removed.push(entry);
        }
    }
    removed
}

fn emit_resolved_for_cleared(removed: Vec<PendingApproval>, reason: &str) {
    for entry in removed {
        let _ = entry.event_tx.send(StreamEvent::ApprovalResolved {
            request_id: entry.request.request_id,
            thread_id: entry.request.thread_id,
            status: ApprovalStatus::Denied,
            reason: Some(reason.to_string()),
        });
    }
}

async fn clear_pending_approvals_for_thread(
    pending: &Arc<Mutex<HashMap<String, PendingApproval>>>,
    thread_id: &str,
    reason: &str,
) {
    let removed = {
        let mut map = pending.lock().await;
        drain_pending_approvals_locked(&mut map, thread_id)
    };
    emit_resolved_for_cleared(removed, reason);
}

async fn cleanup_turn(
    active_runs: &Arc<Mutex<HashMap<String, ActiveRun>>>,
    pending: &Arc<Mutex<HashMap<String, PendingApproval>>>,
    thread_id: &str,
    reason: &str,
) {
    active_runs.lock().await.remove(thread_id);
    clear_pending_approvals_for_thread(pending, thread_id, reason).await;
}

// ============================================================================
// Unit & Mock-ACP Async E2E Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::agy_parser::AcpPermissionOption;
    use crate::models::{AgentStatus, AgentToolConfig, ToolCategory};

    fn sample_agy_agent(ws: &str) -> Agent {
        Agent {
            id: "agent-agy".into(),
            name: "Gemini Worker".into(),
            avatar: "⚡".into(),
            role_prompt: "You are a concise researcher.".into(),
            backend: BackendKind::Agy,
            model: "gemini-4-neon-high".into(),
            workspace_path: ws.into(),
            memory_file_path: format!("{}/AGENTS.md", ws),
            tool_config: AgentToolConfig::default(),
            auto_approve_readonly: true,
            autonomous_mode: false,
            status: AgentStatus::Idle,
            rate_limit_reset_at: None,
            created_at: "2026-12-08T00:00:00Z".into(),
            updated_at: "2026-12-08T00:00:00Z".into(),
        }
    }

    fn mock_compliance_guard() -> ComplianceCheckFn {
        Arc::new(|workspace: &Path, _tool_name: &str, input: &JsonValue| {
            let s = input.to_string().to_lowercase();
            for blocked in [
                ".claude/",
                ".gemini/",
                ".antigravity/",
                "credentials",
                "oauth",
            ] {
                if s.contains(blocked) {
                    return Err(format!("Blocked credential path: {}", blocked));
                }
            }
            if let Some(p) = input.get("file_path").and_then(|v| v.as_str()) {
                let candidate = Path::new(p);
                if candidate.has_root() && !candidate.starts_with(workspace) {
                    return Err(format!("Path outside workspace: {}", p));
                }
            }
            Ok(())
        })
    }

    #[test]
    fn acp_and_headless_arg_builders_respect_sandbox_and_flag_order() {
        let req = TurnRequest {
            thread_id: "t1".into(),
            agent: sample_agy_agent("/tmp/agy-ws"),
            user_prompt: "Hello".into(),
            attachments: vec![],
            resume_session_id: Some("conv-42".into()),
            fork_session: false,
            assistant_message_id: None,
        };

        let acp_args = build_agy_acp_args(&req);
        assert_eq!(
            acp_args,
            vec!["acp", "--stdio", "--sandbox", "--add-dir", "/tmp/agy-ws"]
        );
        assert!(!acp_args.contains(&"--dangerously-skip-permissions".to_string()));

        let headless_args = build_agy_headless_args(&req, "Hello world");
        let fmt_pos = headless_args
            .iter()
            .position(|a| a == "--output-format")
            .unwrap();
        let p_pos = headless_args.iter().position(|a| a == "-p").unwrap();
        assert!(
            fmt_pos < p_pos,
            "--output-format MUST come before -p prompt"
        );
        assert_eq!(headless_args[p_pos + 1], "Hello world");
        assert!(headless_args.contains(&"--sandbox".to_string()));
        assert!(headless_args.contains(&"--resume".to_string()));
        assert!(headless_args.contains(&"conv-42".to_string()));
    }

    #[test]
    fn approval_policy_checks_locations_even_in_autonomous_mode() {
        let mut agent = sample_agy_agent("/tmp/agy-ws");
        let guard = mock_compliance_guard();

        // 1. Read-only tool -> AutoApprovedReadOnly
        let read_req = AcpPermissionRequest {
            id: json!("1"),
            session_id: Some("s1".into()),
            tool_call_id: Some("tc-1".into()),
            tool_name: "read_file".into(),
            tool_kind: Some("read".into()),
            title: Some("Read README".into()),
            input: json!({}),
            locations: vec!["/tmp/agy-ws/README.md".into()],
            options: vec![AcpPermissionOption {
                option_id: "allow".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        };
        assert_eq!(
            evaluate_agy_approval_policy(&agent, &read_req, &guard),
            ApprovalPolicyOutcome::AutoApprovedReadOnly
        );

        // 2. Side-effect edit in standard mode -> RequireUserApproval
        let edit_req = AcpPermissionRequest {
            id: json!("2"),
            session_id: Some("s1".into()),
            tool_call_id: Some("tc-2".into()),
            tool_name: "write_to_file".into(),
            tool_kind: Some("edit".into()),
            title: Some("Write file".into()),
            input: json!({}),
            locations: vec!["/tmp/agy-ws/out.txt".into()],
            options: vec![],
        };
        assert_eq!(
            evaluate_agy_approval_policy(&agent, &edit_req, &guard),
            ApprovalPolicyOutcome::RequireUserApproval {
                category: ToolCategory::SideEffect
            }
        );

        // 3. Autonomous mode allows compliant write, STILL DENIES blocked locations[].path!
        agent.autonomous_mode = true;
        assert_eq!(
            evaluate_agy_approval_policy(&agent, &edit_req, &guard),
            ApprovalPolicyOutcome::AutoApprovedAutonomous
        );

        let cred_loc_req = AcpPermissionRequest {
            id: json!("3"),
            session_id: Some("s1".into()),
            tool_call_id: Some("tc-3".into()),
            tool_name: "read_file".into(),
            tool_kind: Some("read".into()),
            title: Some("Read OAuth".into()),
            input: json!({}),
            locations: vec![
                "/tmp/agy-ws/ok.txt".into(),
                "/Users/alice/.gemini/oauth_creds.json".into(),
            ],
            options: vec![],
        };
        assert!(matches!(
            evaluate_agy_approval_policy(&agent, &cred_loc_req, &guard),
            ApprovalPolicyOutcome::ComplianceDenied { .. }
        ));

        let outside_loc_req = AcpPermissionRequest {
            id: json!("4"),
            session_id: Some("s1".into()),
            tool_call_id: Some("tc-4".into()),
            tool_name: "write_to_file".into(),
            tool_kind: Some("edit".into()),
            title: Some("Write outside".into()),
            input: json!({}),
            locations: vec!["/etc/hosts".into()],
            options: vec![],
        };
        assert!(matches!(
            evaluate_agy_approval_policy(&agent, &outside_loc_req, &guard),
            ApprovalPolicyOutcome::ComplianceDenied { .. }
        ));
    }

    #[test]
    fn approval_policy_enforces_tool_config_and_blocks_schedule_even_in_autonomous_mode() {
        let mut agent = sample_agy_agent("/tmp/agy-ws");
        agent.autonomous_mode = true;
        agent.tool_config = AgentToolConfig {
            allow_files_read: true,
            allow_files_write: false,
            allow_shell: false,
            allow_web: false,
            allow_mcp: false,
            allowed_tools: vec![],
            disallowed_tools: vec!["custom_secret_tool".into()],
        };
        let guard = mock_compliance_guard();

        let mk_req = |name: &str, kind: Option<&str>| AcpPermissionRequest {
            id: json!("1"),
            session_id: Some("s1".into()),
            tool_call_id: Some("tc-1".into()),
            tool_name: name.into(),
            tool_kind: kind.map(String::from),
            title: None,
            input: json!({}),
            locations: vec![],
            options: vec![],
        };

        assert_eq!(
            evaluate_agy_approval_policy(&agent, &mk_req("read_file", Some("read")), &guard),
            ApprovalPolicyOutcome::AutoApprovedAutonomous
        );
        for blocked in [
            mk_req("schedule", None),
            mk_req("search_web", Some("fetch")),
            mk_req("call_mcp_tool", None),
            mk_req("run_command", Some("execute")),
            mk_req("write_file", Some("edit")),
            mk_req("custom_secret_tool", None),
        ] {
            assert!(
                matches!(
                    evaluate_agy_approval_policy(&agent, &blocked, &guard),
                    ApprovalPolicyOutcome::ComplianceDenied { .. }
                ),
                "expected tool `{}` to be denied by tool_config",
                blocked.tool_name
            );
        }
    }

    #[cfg(unix)]
    fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_acp_streaming_string_id_permissions_and_compliance_block() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let stdin_log = tmp.path().join("acp_stdin.log");

        let script = format!(
            r#"#!/bin/sh
# 1. initialize
IFS= read -r l1
printf '%s\n' "$l1" >> "{log}"
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Mock ACP","version":"1.5.24"}}}}}}'

# 2. session/new
IFS= read -r l2
printf '%s\n' "$l2" >> "{log}"
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"acp-sess-1"}}}}'

# 3. session/set_model
IFS= read -r l3
printf '%s\n' "$l3" >> "{log}"
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{}}}}'

# 4. session/prompt
IFS= read -r l4
printf '%s\n' "$l4" >> "{log}"

# Emit thought + text + tool_call + compliance-blocked permission + user-gated permission
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"Planning..."}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Working "}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"tool_call","toolCallId":"tc-ok","name":"write_to_file","kind":"edit","rawInput":{{"path":"{ws}/a.txt"}}}}}}}}'

# Compliance-blocked permission with STRING id "1"
printf '%s\n' '{{"jsonrpc":"2.0","id":"1","method":"session/request_permission","params":{{"sessionId":"acp-sess-1","toolCall":{{"toolCallId":"tc-bad","name":"read_file","kind":"read","locations":[{{"path":"/Users/test/.gemini/oauth_creds.json"}}]}},"options":[{{"optionId":"allow","name":"Allow","kind":"allow_once"}},{{"optionId":"deny","name":"Deny","kind":"reject_once"}}]}} }}'
IFS= read -r bad_reply
printf '%s\n' "$bad_reply" >> "{log}"

# Normal side-effect permission with STRING id "2"
printf '%s\n' '{{"jsonrpc":"2.0","id":"2","method":"session/request_permission","params":{{"sessionId":"acp-sess-1","toolCall":{{"toolCallId":"tc-ok","name":"write_to_file","kind":"edit","title":"Write a.txt","locations":[{{"path":"{ws}/a.txt"}}]}},"options":[{{"optionId":"allow","name":"Allow","kind":"allow_once"}},{{"optionId":"deny","name":"Deny","kind":"reject_once"}}]}} }}'
IFS= read -r ok_reply
printf '%s\n' "$ok_reply" >> "{log}"

printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"tool_call_update","toolCallId":"tc-ok","status":"completed","rawOutput":"saved"}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"done!"}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":4,"result":{{"stopReason":"end_turn","usage":{{"inputTokens":90,"outputTokens":30}}}}}}'
"#,
            log = stdin_log.display(),
            ws = ws.display()
        );

        let mock_bin = write_mock_script(tmp.path(), "mock-agy", &script);
        let adapter = AgyAdapter::with_binary(mock_bin);

        let agent = sample_agy_agent(&ws.to_string_lossy());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            thread_id: "t-acp-e2e".into(),
            agent,
            user_prompt: "Create a.txt".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: Some("msg-acp-1".into()),
        };

        adapter
            .start_turn(req, tx, mock_compliance_guard())
            .await
            .unwrap();

        let mut saw_compliance_block = false;
        let mut saw_completed = false;
        let mut final_content = String::new();

        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            match ev {
                StreamEvent::ApprovalResolved {
                    status: ApprovalStatus::ComplianceBlocked,
                    ..
                } => saw_compliance_block = true,
                StreamEvent::ApprovalRequested { request } => {
                    assert_eq!(request.backend, BackendKind::Agy);
                    assert_eq!(request.tool_name, "write_to_file");
                    adapter
                        .respond_approval(ApprovalDecision {
                            request_id: request.request_id,
                            thread_id: request.thread_id,
                            decision: ApprovalDecisionKind::Approve,
                            reason: None,
                        })
                        .await
                        .unwrap();
                }
                StreamEvent::TurnCompleted {
                    message,
                    usage,
                    cli_session_id,
                    ..
                } => {
                    saw_completed = true;
                    final_content = message.content;
                    assert!(!message.is_error);
                    assert_eq!(message.thinking.as_deref(), Some("Planning..."));
                    assert_eq!(cli_session_id.as_deref(), Some("acp-sess-1"));
                    assert_eq!(usage.unwrap().input_tokens, 90);
                    break;
                }
                _ => {}
            }
        }

        assert!(saw_compliance_block);
        assert!(saw_completed);
        assert_eq!(final_content, "Working done!");

        let recorded = std::fs::read_to_string(&stdin_log).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines.len(), 6);
        // Role prompt injected cleanly on first turn
        assert!(lines[3].contains("[Agent Role Instructions]"));
        // Verbatim string ID "1" denied
        let bad_json: JsonValue = serde_json::from_str(lines[4]).unwrap();
        assert_eq!(bad_json["id"], json!("1"));
        assert_eq!(bad_json["result"]["outcome"]["optionId"], "deny");
        // Verbatim string ID "2" allowed
        let ok_json: JsonValue = serde_json::from_str(lines[5]).unwrap();
        assert_eq!(ok_json["id"], json!("2"));
        assert_eq!(ok_json["result"]["outcome"]["optionId"], "allow");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_acp_cancel_and_headless_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        // 1. Test `session/cancel` + awaited cleanup
        let cancel_log = tmp.path().join("cancel.log");
        let hang_script = format!(
            r#"#!/bin/sh
IFS= read -r _
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}'
IFS= read -r _
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"acp-cancel-1"}}}}'
IFS= read -r _
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{}}}}'
IFS= read -r _
printf '%s\n' '{{"jsonrpc":"2.0","id":"9","method":"session/request_permission","params":{{"sessionId":"acp-cancel-1","toolCall":{{"toolCallId":"tc-w","name":"write_to_file","kind":"edit","locations":[{{"path":"{ws}/x.txt"}}]}},"options":[{{"optionId":"allow","name":"Allow","kind":"allow_once"}}]}} }}'
IFS= read -r cancel_line
printf '%s\n' "$cancel_line" >> "{log}"
sleep 10
"#,
            ws = ws.display(),
            log = cancel_log.display()
        );
        let hang_bin = write_mock_script(tmp.path(), "mock-agy-hang", &hang_script);
        let adapter = AgyAdapter::with_binary(hang_bin);
        let (tx, mut rx) = mpsc::unbounded_channel();

        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-agy-cancel".into(),
                    agent: sample_agy_agent(&ws.to_string_lossy()),
                    user_prompt: "slow".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                mock_compliance_guard(),
            )
            .await
            .unwrap();

        let mut saw_stopped = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(4), rx.recv()).await {
            match ev {
                StreamEvent::ApprovalRequested { .. } => {
                    adapter.cancel_run("t-agy-cancel").await.unwrap();
                    assert_eq!(adapter.active_run_count().await, 0);
                }
                StreamEvent::TurnStopped { .. } => {
                    saw_stopped = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_stopped);
        assert!(adapter
            .list_pending_approvals(Some("t-agy-cancel"))
            .await
            .is_empty());

        // 2. Test automatic fallback to headless stream-json when `acp` fails
        let fallback_script = r#"#!/bin/sh
if [ "$1" = "acp" ]; then
  exit 1
fi
printf '%s\n' '{"event":"init","conversation_id":"headless-conv-1","init":{"cwd":".","tools":[]}}'
printf '%s\n' '{"event":"step_update","step_update":{"conversation_id":"headless-conv-1","step_index":1,"state":"ACTIVE","text_delta":"Fallback works!"}}'
printf '%s\n' '{"event":"result","result":{"conversation_id":"headless-conv-1","status":"SUCCESS","response":"Fallback works!","duration_seconds":0.5,"usage":{"input_tokens":10,"output_tokens":5}}}'
"#;
        let fb_bin = write_mock_script(tmp.path(), "mock-agy-fb", fallback_script);
        let fb_adapter = AgyAdapter::with_binary(fb_bin);
        let (tx2, mut rx2) = mpsc::unbounded_channel();

        fb_adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-agy-fb".into(),
                    agent: sample_agy_agent(&ws.to_string_lossy()),
                    user_prompt: "hi".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx2,
                mock_compliance_guard(),
            )
            .await
            .unwrap();

        let mut got_fallback_result = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx2.recv()).await {
            if let StreamEvent::TurnCompleted {
                message,
                cli_session_id,
                ..
            } = ev
            {
                assert_eq!(message.content, "Fallback works!");
                assert_eq!(cli_session_id.as_deref(), Some("headless-conv-1"));
                got_fallback_result = true;
                break;
            }
        }
        assert!(got_fallback_result);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_agy_status_quota_and_models() {
        let tmp = tempfile::tempdir().unwrap();
        let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.5.24"
  exit 0
fi
if [ "$1" = "usage" ] && [ "$2" = "--json" ]; then
  echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini","buckets":[{"id":"g-5h","window":"5h","remaining_fraction":0.85,"reset_time":"2026-12-08T14:00:00Z"},{"id":"g-wk","window":"weekly","remaining_fraction":0.95,"reset_time":"2026-12-15T00:00:00Z"}]}]}}}'
  exit 0
fi
if [ "$1" = "models" ]; then
  printf '⠋ Loading...\rgemini-4-neon-high   Gemini 4 Neon High\nclaude-sonnet-5-5-medium   Claude Sonnet 5.5\n'
  exit 0
fi
exit 1
"#;
        let mock_bin = write_mock_script(tmp.path(), "mock-agy-status", script);
        let adapter = AgyAdapter::with_binary(mock_bin);

        let status = adapter.detect_status().await;
        assert!(status.installed);
        assert_eq!(status.version.as_deref(), Some("1.5.24"));
        assert!(status.authenticated);
        assert!(!status.rate_limited);

        let quota = adapter.get_quota().await.unwrap();
        assert_eq!(quota.backend, BackendKind::Agy);
        assert_eq!(quota.summary, "5h: 85% · weekly: 95%");
        assert!(!quota.is_exhausted);

        let models = adapter.list_models().await;
        assert_eq!(
            models,
            vec!["gemini-4-neon-high", "claude-sonnet-5-5-medium"]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_acp_resume_fallback_reinjects_role_prompt_and_never_reuses_dead_id() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let stdin_log = tmp.path().join("resume_fb.log");

        // Case 1: session/resume returns Err -> falls back to session/new -> role_prompt MUST be injected!
        let script1 = format!(
            r#"#!/bin/sh
IFS= read -r l1
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}'
# id=2: session/resume -> error (expired)
IFS= read -r l2
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"error":{{"code":-32001,"message":"session expired"}}}}'
# id=3: fallback session/new -> ok with fresh session id
IFS= read -r l3
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"sessionId":"acp-fresh-99"}}}}'
# id=4: session/set_model
IFS= read -r l4
printf '%s\n' '{{"jsonrpc":"2.0","id":4,"result":{{}}}}'
# id=5: session/prompt -> log it so we assert role_prompt was injected
IFS= read -r l5
printf '%s\n' "$l5" >> "{log}"
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-fresh-99","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Recovered!"}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":5,"result":{{"stopReason":"end_turn"}}}}'
"#,
            log = stdin_log.display()
        );
        let bin1 = write_mock_script(tmp.path(), "mock-agy-resume-fb", &script1);
        let adapter1 = AgyAdapter::with_binary(bin1);
        let (tx1, mut rx1) = mpsc::unbounded_channel();

        adapter1
            .start_turn(
                TurnRequest {
                    thread_id: "t-resume-fb".into(),
                    agent: sample_agy_agent(&ws.to_string_lossy()),
                    user_prompt: "Continue work".into(),
                    attachments: vec![],
                    resume_session_id: Some("dead-sess-0".into()),
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx1,
                mock_compliance_guard(),
            )
            .await
            .unwrap();

        let mut completed_sid = None;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx1.recv()).await {
            if let StreamEvent::TurnCompleted { cli_session_id, .. } = ev {
                completed_sid = cli_session_id;
                break;
            }
        }
        assert_eq!(completed_sid.as_deref(), Some("acp-fresh-99"));
        let prompt_line = std::fs::read_to_string(&stdin_log).unwrap();
        assert!(
            prompt_line.contains("[Agent Role Instructions]"),
            "role_prompt must be re-injected when session/resume falls back to session/new"
        );

        // Case 2: BOTH session/resume AND fallback session/new error -> must NOT reuse dead-sess-0;
        // falls back cleanly to headless mode!
        let script2 = r#"#!/bin/sh
if [ "$1" = "acp" ]; then
  IFS= read -r _
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
  IFS= read -r _
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32001,"message":"expired"}}'
  IFS= read -r _
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"error":{"code":-32002,"message":"new failed"}}'
  exit 0
fi
printf '%s\n' '{"event":"init","conversation_id":"headless-fresh-7","init":{"cwd":".","tools":[]}}'
printf '%s\n' '{"event":"result","result":{"conversation_id":"headless-fresh-7","status":"SUCCESS","response":"Headless recovery"}}'
"#;
        let bin2 = write_mock_script(tmp.path(), "mock-agy-both-fail", script2);
        let adapter2 = AgyAdapter::with_binary(bin2);
        let (tx2, mut rx2) = mpsc::unbounded_channel();

        adapter2
            .start_turn(
                TurnRequest {
                    thread_id: "t-both-fail".into(),
                    agent: sample_agy_agent(&ws.to_string_lossy()),
                    user_prompt: "Recover".into(),
                    attachments: vec![],
                    resume_session_id: Some("dead-sess-0".into()),
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx2,
                mock_compliance_guard(),
            )
            .await
            .unwrap();

        let mut recovered_sid = None;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx2.recv()).await {
            if let StreamEvent::TurnCompleted {
                cli_session_id,
                message,
                ..
            } = ev
            {
                assert_eq!(message.content, "Headless recovery");
                recovered_sid = cli_session_id;
                break;
            }
        }
        assert_eq!(recovered_sid.as_deref(), Some("headless-fresh-7"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_agy_acp_auth_error_skips_headless_fallback_and_emits_guidance() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let headless_marker = tmp.path().join("headless_invoked");

        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "acp" ]; then
  IFS= read -r _
  printf '%s\n' '{{"jsonrpc":"2.0","id":1,"error":{{"code":-32000,"message":"Error: Please sign in to continue"}}}}'
  exit 1
fi
echo "called" > "{marker}"
exit 1
"#,
            marker = headless_marker.display()
        );
        let bin = write_mock_script(tmp.path(), "mock-agy-unauth", &script);
        let adapter = AgyAdapter::with_binary(bin);
        let (tx, mut rx) = mpsc::unbounded_channel();

        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-agy-unauth".into(),
                    agent: sample_agy_agent(&ws.to_string_lossy()),
                    user_prompt: "Hello".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                mock_compliance_guard(),
            )
            .await
            .unwrap();

        let mut error_msg = None;
        let mut completed_err = None;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            match ev {
                StreamEvent::Error { message, .. } => error_msg = Some(message),
                StreamEvent::TurnCompleted { message, .. } => {
                    completed_err = Some(message);
                    break;
                }
                _ => {}
            }
        }

        assert!(
            !headless_marker.exists(),
            "headless fallback must NOT be invoked when ACP initialize returns an explicit auth error"
        );
        let err = error_msg.expect("expected StreamEvent::Error");
        assert!(
            err.contains("agy acp --login"),
            "expected actionable login guidance, got: {}",
            err
        );
        let msg = completed_err.expect("expected persisted error TurnCompleted");
        assert!(msg.is_error);
        assert!(msg.content.contains("agy acp --login"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_agy_headless_crash_drains_stderr_and_populates_rate_limit_reset() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        // Case 1: ACP fails generically -> headless writes stderr and exits 1 without result frame
        let crash_script = r#"#!/bin/sh
if [ "$1" = "acp" ]; then
  exit 1
fi
echo "Fatal headless crash: broken sandbox mount" >&2
exit 1
"#;
        let crash_bin = write_mock_script(tmp.path(), "mock-agy-headless-crash", crash_script);
        let adapter = AgyAdapter::with_binary(crash_bin);
        let (tx, mut rx) = mpsc::unbounded_channel();

        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-agy-hl-crash".into(),
                    agent: sample_agy_agent(&ws.to_string_lossy()),
                    user_prompt: "Run".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                mock_compliance_guard(),
            )
            .await
            .unwrap();

        let mut err_seen = None;
        let mut completed = None;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            match ev {
                StreamEvent::Error { message, .. } => err_seen = Some(message),
                StreamEvent::TurnCompleted { message, .. } => {
                    completed = Some(message);
                    break;
                }
                _ => {}
            }
        }
        let err = err_seen.expect("expected StreamEvent::Error for headless crash");
        assert!(err.contains("Fatal headless crash: broken sandbox mount"));
        let msg = completed.expect("expected TurnCompleted(is_error=true) for headless crash");
        assert!(msg.is_error);
        assert!(msg.content.contains("Fatal headless crash: broken sandbox mount"));

        // Case 2: Headless hits rate limit on stderr -> probes `agy usage --json` for reset_at
        let rl_script = r#"#!/bin/sh
if [ "$1" = "usage" ] && [ "$2" = "--json" ]; then
  echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini","buckets":[{"id":"g-5h","window":"5h","remaining_fraction":0.0,"reset_time":"2026-12-08T19:30:00Z"}]}]}}}'
  exit 0
fi
if [ "$1" = "acp" ]; then
  exit 1
fi
echo "Error 429: quota exhausted for model" >&2
exit 1
"#;
        let rl_bin = write_mock_script(tmp.path(), "mock-agy-hl-rl", rl_script);
        let rl_adapter = AgyAdapter::with_binary(rl_bin);
        let (tx2, mut rx2) = mpsc::unbounded_channel();

        rl_adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-agy-hl-rl".into(),
                    agent: sample_agy_agent(&ws.to_string_lossy()),
                    user_prompt: "Run".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx2,
                mock_compliance_guard(),
            )
            .await
            .unwrap();

        let mut rl_reset = None;
        let mut saw_completed_err = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx2.recv()).await {
            match ev {
                StreamEvent::RateLimited { reset_at, .. } => rl_reset = reset_at,
                StreamEvent::TurnCompleted { message, .. } => {
                    saw_completed_err = message.is_error;
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(rl_reset.as_deref(), Some("2026-12-08T19:30:00Z"));
        assert!(saw_completed_err);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_agy_set_model_rejection_and_cancel_approval_resolution() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        // Case 1: session/set_model returns JSON-RPC error -> emits actionable model error
        let bad_model_script = r#"#!/bin/sh
IFS= read -r _
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r _
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"acp-bad-model"}}'
IFS= read -r _
printf '%s\n' '{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"unknown model id"}}'
exit 0
"#;
        let bin = write_mock_script(tmp.path(), "mock-agy-bad-model", bad_model_script);
        let adapter = AgyAdapter::with_binary(bin);
        let (tx, mut rx) = mpsc::unbounded_channel();

        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-agy-bad-model".into(),
                    agent: sample_agy_agent(&ws.to_string_lossy()),
                    user_prompt: "Hi".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                mock_compliance_guard(),
            )
            .await
            .unwrap();

        let mut err_msg = None;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            if let StreamEvent::Error { message, .. } = ev {
                err_msg = Some(message);
                break;
            }
        }
        let err = err_msg.expect("expected StreamEvent::Error on rejected model");
        assert!(err.contains("rejected model"));
        assert!(err.contains("unknown model id"));
    }
}
