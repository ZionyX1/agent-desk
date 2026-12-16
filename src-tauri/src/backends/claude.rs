//! Claude Code CLI backend adapter.
//!
//! Spawns the official `claude` binary as a child process using its verified
//! bidirectional `stream-json` stdio wire protocol (`claude` v2.1.339):
//! `claude -p --output-format stream-json --input-format stream-json --verbose
//!  --include-partial-messages --permission-prompts host --permission-prompt-tool stdio
//!  --permission-mode manual`
//!
//! Compliance invariants:
//! - Never bundles, patches, or modifies the `claude` CLI binary.
//! - Never reads `~/.claude/*credentials*` or any credential/OAuth file.
//! - Runs the Compliance Path Guard callback FIRST on every `can_use_tool` request —
//!   even when `agent.autonomous_mode == true`.
//! - Never runs automatic retry loops on rate-limit events.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value as JsonValue;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch, Mutex, RwLock};
use uuid::Uuid;

use crate::backends::claude_parser::{
    build_initialize_request, build_permission_allow_response, build_permission_deny_response,
    build_user_message, classify_tool, extract_target_paths, is_auto_approvable_readonly,
    claude_quota_from_windows, looks_like_claude_auth_error, looks_like_claude_rate_limit_text,
    parse_auth_status, parse_claude_version, parse_stream_line, ClaudeApiStreamEvent,
    ClaudeContentBlock, ClaudeControlRequest, ClaudeStreamFrame, ClaudeUsageWindow,
};
use crate::backends::terminal_login::open_login_terminal_for_backend_async;
use crate::backends::{
    format_exit_code, BackendAdapter, BackendError, ComplianceCheckFn, TurnHandle, TurnRequest,
};
use crate::models::{
    Agent, ApprovalDecision, ApprovalDecisionKind, ApprovalStatus, BackendKind, BackendQuota,
    BackendStatus,
    Message, MessageRole, StreamEvent, ToolApprovalRequest, ToolCallInfo, ToolCategory, UsageInfo,
};

pub const CLAUDE_DOCS_URL: &str = "https://docs.anthropic.com/en/docs/claude-code/overview";
pub const CLAUDE_INSTALL_COMMAND_UNIX: &str = "curl -fsSL https://claude.ai/install.sh | bash";
pub const CLAUDE_INSTALL_COMMAND_WINDOWS: &str = "irm https://claude.ai/install.ps1 | iex";
/// Official Claude Code environment variable that disables out-of-workspace
/// `~/.claude/projects/.../memory/` auto-memory. AgentDesk manages agent memory
/// directly inside the workspace (`CLAUDE.md` / `AGENTS.md`) and hard-blocks
/// `~/.claude/*` via the Compliance Path Guard.
pub const CLAUDE_DISABLE_AUTO_MEMORY_ENV: &str = "CLAUDE_CODE_DISABLE_AUTO_MEMORY";

const INIT_REQUEST_ID: &str = "init-1";
const INIT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const STATUS_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_secs(3);
const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(6);
const STDERR_CAP_BYTES: usize = 16 * 1024;

pub fn official_install_command() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        CLAUDE_INSTALL_COMMAND_WINDOWS
    }
    #[cfg(not(target_os = "windows"))]
    {
        CLAUDE_INSTALL_COMMAND_UNIX
    }
}

// ============================================================================
// Binary Detection (PATH + standard official install locations)
// ============================================================================

/// Detects the official `claude` binary on `PATH` and common official install locations.
/// Never modifies or bundles the CLI binary.
pub fn find_claude_binary() -> Option<PathBuf> {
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
        vec!["claude.exe", "claude.cmd", "claude.bat", "claude"]
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec!["claude"]
    }
}

fn well_known_install_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local_app_data);
            paths.push(base.join("Programs").join("claude").join("claude.exe"));
            paths.push(base.join("claude").join("claude.exe"));
        }
        if let Some(home) = dirs::home_dir() {
            paths.push(home.join(".local").join("bin").join("claude.exe"));
            paths.push(home.join(".claude").join("local").join("claude.exe"));
        }
        if let Some(app_data) = std::env::var_os("APPDATA") {
            paths.push(PathBuf::from(app_data).join("npm").join("claude.cmd"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(home) = dirs::home_dir() {
            paths.push(home.join(".local").join("bin").join("claude"));
            paths.push(home.join(".claude").join("local").join("claude"));
        }
        paths.push(PathBuf::from("/usr/local/bin/claude"));
        paths.push(PathBuf::from("/opt/homebrew/bin/claude"));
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
// Pure CLI Argument Builder (Unit-Tested)
// ============================================================================

/// Builds the CLI arguments for spawning a Claude Code headless bidirectional session.
///
/// Security invariant: ALWAYS uses `--permission-mode manual` alongside
/// `--permission-prompts host --permission-prompt-tool stdio` (never `bypassPermissions`)
/// so EVERY tool call passes through AgentDesk's Compliance Path Guard first, even when
/// `agent.autonomous_mode` is enabled.
pub fn build_claude_args(request: &TurnRequest) -> Vec<String> {
    let agent = &request.agent;
    let tc = &agent.tool_config;

    let mut args = vec![
        "-p".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--include-partial-messages".to_string(),
        "--permission-prompts".to_string(),
        "host".to_string(),
        "--permission-prompt-tool".to_string(),
        "stdio".to_string(),
        "--permission-mode".to_string(),
        "manual".to_string(),
        "--add-dir".to_string(),
        agent.workspace_path.clone(),
    ];

    let (model, effort) = split_model_effort(&agent.model);
    if !model.is_empty() {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
    if let Some(level) = effort {
        args.push("--effort".to_string());
        args.push(level.to_string());
    }

    if !agent.role_prompt.trim().is_empty() {
        args.push("--append-system-prompt".to_string());
        args.push(agent.role_prompt.clone());
    }

    if let Some(ref sid) = request.resume_session_id {
        let trimmed = sid.trim();
        if !trimmed.is_empty() {
            args.push("--resume".to_string());
            args.push(trimmed.to_string());
            if request.fork_session {
                args.push("--fork-session".to_string());
            }
        }
    }

    // Layer 2 CLI isolation: enable `--restricted` whenever shell execution is disabled
    // so the CLI itself confines file tools to cwd + `--add-dir` and refuses bypassPermissions.
    if !tc.allow_shell {
        args.push("--restricted".to_string());
    }

    // MCP off: load no MCP servers at all (user- and project-scope ones included). Without this the
    // CLI loaded every configured server: their tools were callable and their schemas rode along
    // with every request.
    if !tc.allow_mcp {
        args.push("--strict-mcp-config".to_string());
    }

    let explicit_disallowed: HashSet<&str> = tc
        .disallowed_tools
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();

    let mut enabled_tools: Vec<String> = Vec::new();
    let mut disallowed_tools: Vec<String> = Vec::new();

    let push_group = |enabled: bool,
                      names: &[&str],
                      enabled_out: &mut Vec<String>,
                      disallowed_out: &mut Vec<String>| {
        for &name in names {
            if enabled && !explicit_disallowed.contains(name) {
                if !enabled_out.iter().any(|x| x == name) {
                    enabled_out.push(name.to_string());
                }
            } else if !disallowed_out.iter().any(|x| x == name) {
                disallowed_out.push(name.to_string());
            }
        }
    };

    push_group(
        tc.allow_files_read,
        &["Read", "Glob", "Grep", "LS"],
        &mut enabled_tools,
        &mut disallowed_tools,
    );
    push_group(
        tc.allow_files_write,
        &["Edit", "Write", "MultiEdit", "NotebookEdit"],
        &mut enabled_tools,
        &mut disallowed_tools,
    );
    push_group(
        tc.allow_shell,
        &["Bash"],
        &mut enabled_tools,
        &mut disallowed_tools,
    );
    push_group(
        tc.allow_web,
        &["WebSearch", "WebFetch"],
        &mut enabled_tools,
        &mut disallowed_tools,
    );

    // Append any custom disallowed tool names from agent config.
    for tool in &tc.disallowed_tools {
        let trimmed = tool.trim();
        if !trimmed.is_empty() && !disallowed_tools.iter().any(|x| x == trimmed) {
            disallowed_tools.push(trimmed.to_string());
        }
    }

    args.push("--tools".to_string());
    args.push(enabled_tools.join(","));

    if !disallowed_tools.is_empty() {
        args.push("--disallowedTools".to_string());
        args.push(disallowed_tools.join(","));
    }

    // Only forward explicit non-builtin tool names (e.g. MCP tools) to `--allowedTools`.
    // Built-in tools (including parameterized forms like `Bash(...)` and wildcards like `*`)
    // MUST NEVER be emitted via `--allowedTools`, otherwise Claude Code pre-approves them
    // and skips host `can_use_tool` + AgentDesk's Compliance Path Guard.
    let explicit_allowed: Vec<String> = tc
        .allowed_tools
        .iter()
        .map(|s| s.trim())
        .filter(|s| {
            !s.is_empty()
                && !explicit_disallowed.contains(*s)
                && !is_builtin_gated_tool(s)
        })
        .map(String::from)
        .collect();
    if !explicit_allowed.is_empty() {
        args.push("--allowedTools".to_string());
        args.push(explicit_allowed.join(","));
    }

    args
}

/// Builds the `tokio::process::Command` used to spawn a Claude Code headless session.
///
/// Sets `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` so Claude Code disables its out-of-workspace
/// `~/.claude/projects/.../memory/` auto-memory (which AgentDesk's Compliance Path Guard
/// blocks). AgentDesk manages workspace-scoped memory directly in `<workspace>/CLAUDE.md`
/// and `<workspace>/AGENTS.md`.
pub fn build_claude_command(binary: &Path, workspace: &Path, request: &TurnRequest) -> Command {
    let args = build_claude_args(request);
    let mut cmd = Command::new(binary);
    cmd.args(&args)
        .current_dir(workspace)
        .env(CLAUDE_DISABLE_AUTO_MEMORY_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd
}

/// Returns `true` if `spec` refers to a built-in Claude Code tool (or wildcard) that
/// must always remain gated by host `can_use_tool` + Compliance Path Guard rather than
/// being pre-approved via `--allowedTools`.
pub fn is_builtin_gated_tool(spec: &str) -> bool {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return true;
    }
    let base = trimmed.split('(').next().unwrap_or(trimmed).trim();
    matches!(
        base.to_ascii_lowercase().as_str(),
        "read"
            | "glob"
            | "grep"
            | "ls"
            | "listdir"
            | "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "bash"
            | "shell"
            | "websearch"
            | "webfetch"
            | "task"
            | "agent"
    )
}

// ============================================================================
// Bidirectional Approval Gate Policy (Pure, Deterministic, Unit-Tested)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalPolicyOutcome {
    /// Immediately deny because the Compliance Path Guard blocked the tool input.
    /// Enforced EVEN when `agent.autonomous_mode` is `true`.
    ComplianceDenied { reason: String },
    /// Immediately allow because `agent.autonomous_mode` is `true` (after passing compliance).
    AutoApprovedAutonomous,
    /// Immediately allow because `agent.auto_approve_readonly` is `true` and the tool is a
    /// known enabled read-only tool (after passing compliance).
    AutoApprovedReadOnly,
    /// Prompt the user via `StreamEvent::ApprovalRequested` and await UI decision.
    RequireUserApproval { category: ToolCategory },
}

/// Effort levels `claude --effort` accepts.
pub const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Splits an agent model like `claude-opus-5-5:medium` into the CLI model and `--effort` level.
/// A suffix that is not a known level stays part of the model name.
pub fn split_model_effort(raw: &str) -> (&str, Option<&str>) {
    let m = raw.trim();
    match m.rsplit_once(':') {
        Some((base, level)) if EFFORT_LEVELS.contains(&level.trim()) && !base.trim().is_empty() => {
            (base.trim(), Some(level.trim()))
        }
        _ => (m, None),
    }
}

/// Evaluates the 4-step Approval Gate policy for a `can_use_tool` request:
/// 1. Compliance Path Guard check FIRST (hard-denies credential paths & out-of-workspace writes
///    even when `autonomous_mode == true`).
/// 2. `agent.autonomous_mode == true` -> auto-approve.
/// 3. `agent.auto_approve_readonly == true` AND known enabled read-only tool -> auto-approve.
/// 4. Otherwise -> require explicit user Approve / Deny.
pub fn evaluate_approval_policy(
    agent: &Agent,
    tool_name: &str,
    tool_input: &JsonValue,
    compliance_check: &ComplianceCheckFn,
) -> ApprovalPolicyOutcome {
    if let Err(reason) = (compliance_check)(Path::new(&agent.workspace_path), tool_name, tool_input)
    {
        return ApprovalPolicyOutcome::ComplianceDenied { reason };
    }

    if agent.autonomous_mode || crate::backends::automated_mode() {
        return ApprovalPolicyOutcome::AutoApprovedAutonomous;
    }

    if agent.auto_approve_readonly && is_auto_approvable_readonly(tool_name, &agent.tool_config) {
        return ApprovalPolicyOutcome::AutoApprovedReadOnly;
    }

    ApprovalPolicyOutcome::RequireUserApproval {
        category: classify_tool(tool_name),
    }
}

// ============================================================================
// ClaudeCodeAdapter Implementation
// ============================================================================

struct ActiveRun {
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

/// RAII guard that removes `active_runs` & pending approvals and signals turn completion
/// even on early return or panic, AFTER child termination and cleanup finish.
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
        // Fallback if no parseable reset timestamp: consider active for 5 minutes.
        self.recorded_at
            .map(|t| Utc::now().signed_duration_since(t).num_seconds() < 300)
            .unwrap_or(false)
    }
}

pub struct ClaudeCodeAdapter {
    binary_override: Option<PathBuf>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
    rate_limit: Arc<RwLock<CachedRateLimit>>,
    /// Last 5h/weekly usage windows seen in a turn's `rate_limit_event` (Claude has no
    /// non-interactive usage command, and reading its OAuth credentials is forbidden).
    usage_windows: Arc<RwLock<Vec<ClaudeUsageWindow>>>,
    /// Tracks last cumulative `total_cost_usd` reported per Claude CLI `session_id` so
    /// `--resume` turns record per-turn cost deltas rather than re-summing running totals.
    session_cumulative_cost: Arc<Mutex<HashMap<String, f64>>>,
}

impl ClaudeCodeAdapter {
    pub fn new() -> Self {
        Self {
            binary_override: None,
            active_runs: Arc::new(Mutex::new(HashMap::new())),
            pending_approvals: Arc::new(Mutex::new(HashMap::new())),
            rate_limit: Arc::new(RwLock::new(CachedRateLimit::default())),
            usage_windows: Arc::new(RwLock::new(Vec::new())),
            session_cumulative_cost: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Creates an adapter targeting a specific binary path (useful for integration tests).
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
        find_claude_binary()
    }
}

impl Default for ClaudeCodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl BackendAdapter for ClaudeCodeAdapter {
    fn kind(&self) -> BackendKind {
        BackendKind::ClaudeCode
    }

    fn display_name(&self) -> &'static str {
        "Claude Code"
    }

    async fn detect_status(&self) -> BackendStatus {
        let install_command = official_install_command().to_string();
        let docs_url = CLAUDE_DOCS_URL.to_string();

        let Some(binary) = self.resolve_binary() else {
            return BackendStatus {
                backend: BackendKind::ClaudeCode,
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
                    "Claude Code CLI (`claude`) was not found on PATH. Install it using the official installer.".to_string(),
                ),
            };
        };

        let binary_str = binary.to_string_lossy().to_string();

        // 1. Check version via `claude --version`
        let version = match run_short_cli_command(&binary, &["--version"]).await {
            Ok((_code, stdout, _stderr)) => parse_claude_version(&stdout),
            Err(_) => None,
        };

        // 2. Check auth status via `claude auth status` (NEVER log stdout; NEVER touch credential files)
        let mut authenticated = false;
        let mut auth_account_label = None;
        let mut status_error = None;

        match run_short_cli_command(&binary, &["auth", "status"]).await {
            Ok((code, stdout, _stderr)) => match parse_auth_status(code, &stdout) {
                Ok(auth) => {
                    authenticated = auth.logged_in;
                    auth_account_label = auth.account_label;
                }
                Err(err) => {
                    status_error = Some(err);
                }
            },
            Err(err) => {
                status_error = Some(format!("Failed to check Claude Code auth status: {}", err));
            }
        }

        let rl = self.rate_limit.read().await.clone();
        let rate_limited = rl.is_active();

        BackendStatus {
            backend: BackendKind::ClaudeCode,
            display_name: self.display_name().to_string(),
            installed: true,
            binary_path: Some(binary_str),
            version,
            authenticated,
            auth_account_label,
            rate_limited,
            rate_limit_reset_at: if rate_limited { rl.reset_at } else { None },
            rate_limit_message: if rate_limited { rl.message } else { None },
            install_command,
            docs_url,
            error: status_error,
        }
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
                "Claude Code CLI (`claude`) not found. Install via: {} ({})",
                official_install_command(),
                CLAUDE_DOCS_URL
            ))
        })?;

        let thread_id = request.thread_id.clone();
        let agent_id = request.agent.id.clone();
        let message_id = request
            .assistant_message_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        // Prevent duplicate concurrent runs on the same thread.
        {
            let runs = self.active_runs.lock().await;
            if runs.contains_key(&thread_id) {
                return Err(BackendError::AlreadyRunning(thread_id));
            }
        }

        let mut cmd = build_claude_command(&binary, workspace, &request);

        let child = cmd
            .spawn()
            .map_err(|e| BackendError::SpawnFailed(format!("Failed to spawn claude: {}", e)))?;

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

        let ctx = TurnTaskContext {
            request,
            message_id: message_id.clone(),
            event_tx,
            compliance_check,
            active_runs: Arc::clone(&self.active_runs),
            pending_approvals: Arc::clone(&self.pending_approvals),
            rate_limit: Arc::clone(&self.rate_limit),
            usage_windows: Arc::clone(&self.usage_windows),
            session_cumulative_cost: Arc::clone(&self.session_cumulative_cost),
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
            run_claude_turn(child, ctx).await;
        });

        Ok(TurnHandle {
            thread_id,
            agent_id,
            message_id,
            backend: BackendKind::ClaudeCode,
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
        open_login_terminal_for_backend_async(BackendKind::ClaudeCode, binary.as_deref())
            .await
            .map_err(BackendError::TerminalLaunchFailed)
    }

    async fn get_quota(&self) -> Option<BackendQuota> {
        claude_quota_from_windows(&self.usage_windows.read().await, Utc::now().timestamp())
    }

    async fn list_models(&self) -> Vec<String> {
        let mut models: Vec<String> = [
            "default",
            "sonnet",
            "opus",
            "haiku",
            "claude-sonnet-5-5",
            "claude-opus-5-5",
            "claude-haiku-5-5",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // `<model>:<effort>` runs the model with `--effort <effort>`.
        for base in ["claude-opus-5-5", "claude-sonnet-5-5"] {
            for level in EFFORT_LEVELS {
                models.push(format!("{base}:{level}"));
            }
        }
        models
    }

    async fn active_run_count(&self) -> usize {
        self.active_runs.lock().await.len()
    }
}

// ============================================================================
// Async Turn Driver (Handshake, Streaming, Bidirectional Approvals, Shutdown)
// ============================================================================

struct TurnTaskContext {
    request: TurnRequest,
    message_id: String,
    event_tx: mpsc::UnboundedSender<StreamEvent>,
    compliance_check: ComplianceCheckFn,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
    rate_limit: Arc<RwLock<CachedRateLimit>>,
    usage_windows: Arc<RwLock<Vec<ClaudeUsageWindow>>>,
    session_cumulative_cost: Arc<Mutex<HashMap<String, f64>>>,
    cancel_rx: watch::Receiver<bool>,
}

/// Converts Claude Code's cumulative session `total_cost_usd` (`--resume`) into a per-turn delta.
pub(crate) fn normalize_claude_turn_usage(
    mut usage: Option<UsageInfo>,
    session_id: Option<&str>,
    prev_costs: &mut HashMap<String, f64>,
) -> Option<UsageInfo> {
    if let (Some(ref mut u), Some(sid)) = (
        &mut usage,
        session_id.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        if let Some(raw) = u.cost_usd {
            let delta = match prev_costs.get(sid) {
                Some(&prev) if raw >= prev => ((raw - prev).max(0.0) * 1e8).round() / 1e8,
                _ => (raw.max(0.0) * 1e8).round() / 1e8,
            };
            prev_costs.insert(sid.to_string(), raw);
            u.cost_usd = Some(delta);
        }
    }
    usage
}

struct TurnAccumulator {
    cli_session_id: Option<String>,
    session_started_emitted: bool,
    accumulated_text: String,
    accumulated_thinking: String,
    saw_stream_text_delta: bool,
    tool_calls: Vec<ToolCallInfo>,
    tool_approval_statuses: Arc<Mutex<HashMap<String, ApprovalStatus>>>,
    last_usage: Option<UsageInfo>,
    rate_limited: bool,
    turn_finished: bool,
}

impl TurnAccumulator {
    fn new(initial_session_id: Option<String>) -> Self {
        Self {
            cli_session_id: initial_session_id,
            session_started_emitted: false,
            accumulated_text: String::new(),
            accumulated_thinking: String::new(),
            saw_stream_text_delta: false,
            tool_calls: Vec::new(),
            tool_approval_statuses: Arc::new(Mutex::new(HashMap::new())),
            last_usage: None,
            rate_limited: false,
            turn_finished: false,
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

async fn run_claude_turn(mut child: Child, mut ctx: TurnTaskContext) {
    let thread_id = ctx.request.thread_id.clone();
    let agent_id = ctx.request.agent.id.clone();

    let Some(stdin) = child.stdin.take() else {
        let err = "Failed to acquire stdin pipe for Claude Code CLI".to_string();
        emit_claude_error_and_message(&ctx, &TurnAccumulator::new(ctx.request.resume_session_id.clone()), err).await;
        cleanup_turn(&ctx.active_runs, &ctx.pending_approvals, &thread_id, "Turn failed").await;
        return;
    };

    let Some(stdout) = child.stdout.take() else {
        let err = "Failed to acquire stdout pipe for Claude Code CLI".to_string();
        emit_claude_error_and_message(&ctx, &TurnAccumulator::new(ctx.request.resume_session_id.clone()), err).await;
        terminate_child(&mut child).await;
        cleanup_turn(&ctx.active_runs, &ctx.pending_approvals, &thread_id, "Turn failed").await;
        return;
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

    // Dedicated stdin writer task so approval responses & prompt writes never race.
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

    // Local cancellation channel used to shut down any lingering per-approval tasks when the turn ends.
    let (approval_stop_tx, approval_stop_rx) = watch::channel(false);

    let mut lines = BufReader::new(stdout).lines();
    let mut acc = TurnAccumulator::new(ctx.request.resume_session_id.clone());

    let mut cancelled = false;
    let mut eof_during_init = false;
    let mut stdin_closed_before_turn = false;
    let mut timed_out = false;
    let mut io_error_detail: Option<String> = None;

    // Step 1: Send mandatory `initialize` handshake BEFORE sending the user prompt.
    if stdin_tx
        .send(build_initialize_request(INIT_REQUEST_ID))
        .is_err()
    {
        stdin_closed_before_turn = true;
    }

    // Wait for `control_response` matching `init-1` (handling any early frames cleanly).
    if !stdin_closed_before_turn {
        let init_deadline = tokio::time::Instant::now() + INIT_HANDSHAKE_TIMEOUT;
        loop {
            tokio::select! {
                _ = ctx.cancel_rx.changed() => {
                    if *ctx.cancel_rx.borrow() {
                        cancelled = true;
                        break;
                    }
                }
                _ = tokio::time::sleep_until(init_deadline) => {
                    tracing::warn!("Claude Code initialize handshake timed out; proceeding with user turn");
                    break;
                }
                next = lines.next_line() => {
                    match next {
                        Ok(Some(line)) => {
                            match parse_stream_line(&line) {
                                Ok(Some(ClaudeStreamFrame::ControlResponse { ref request_id, .. }))
                                    if request_id.as_deref() == Some(INIT_REQUEST_ID) =>
                                {
                                    break;
                                }
                                Ok(Some(frame)) => {
                                    handle_stream_frame(
                                        frame,
                                        &ctx,
                                        &mut acc,
                                        &stdin_tx,
                                        &approval_stop_rx,
                                    ).await;
                                    if acc.turn_finished {
                                        break;
                                    }
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    tracing::debug!("Ignoring non-JSON line during init: {}", e);
                                }
                            }
                        }
                        Ok(None) => {
                            // EOF before init completed; skip Step 2 so Step 4 collects exit status + stderr.
                            eof_during_init = true;
                            break;
                        }
                        Err(e) => {
                            io_error_detail = Some(format!("Error reading Claude Code stdout during init: {}", e));
                            break;
                        }
                    }
                }
            }
        }
    }

    // Step 2: Send user turn message unless already cancelled, terminated, or hit EOF during init.
    if !cancelled
        && !acc.turn_finished
        && !eof_during_init
        && !stdin_closed_before_turn
        && io_error_detail.is_none()
    {
        let user_line = build_user_message(&ctx.request.user_prompt, &ctx.request.attachments);
        if stdin_tx.send(user_line).is_err() {
            // Do NOT set acc.turn_finished = true so Step 4 collects child exit status + stderr!
            stdin_closed_before_turn = true;
        }
    }

    // Step 3: Stream stdout frames until `result`, EOF, idle timeout, or cancellation.
    while !cancelled
        && !acc.turn_finished
        && !eof_during_init
        && !stdin_closed_before_turn
        && io_error_detail.is_none()
    {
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
                        match parse_stream_line(&line) {
                            Ok(Some(frame)) => {
                                handle_stream_frame(
                                    frame,
                                    &ctx,
                                    &mut acc,
                                    &stdin_tx,
                                    &approval_stop_rx,
                                ).await;
                            }
                            Ok(None) => {}
                            Err(e) => {
                                tracing::debug!("Ignoring malformed stream-json line: {}", e);
                            }
                        }
                    }
                    Ok(None) => {
                        // Child closed stdout
                        break;
                    }
                    Err(e) => {
                        io_error_detail = Some(format!("Error reading Claude Code stdout: {}", e));
                        break;
                    }
                }
            }
        }
    }

    // Step 4: Shut down approval waiters, close stdin EOF, and cleanly exit or terminate child.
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
                backend: Some(BackendKind::ClaudeCode),
                attachments: Vec::new(),
                tool_calls: finalized_tools,
                usage: acc.last_usage.clone(),
                is_error: false,
                created_at: now,
            };
            let _ = ctx.event_tx.send(StreamEvent::TurnCompleted {
                thread_id: thread_id.clone(),
                agent_id: agent_id.clone(),
                message,
                usage: acc.last_usage.clone(),
                cli_session_id: acc.cli_session_id.clone(),
            });
        }
        let _ = ctx.event_tx.send(StreamEvent::TurnStopped {
            thread_id: thread_id.clone(),
            agent_id: agent_id.clone(),
            reason: "Stopped by user".to_string(),
        });
    } else if acc.turn_finished {
        // Normal completion: give child a short grace window to exit 0 after stdin EOF.
        if tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.wait())
            .await
            .is_err()
        {
            terminate_child(&mut child).await;
        }
    } else {
        // Unexpected EOF, init crash, stdin close, I/O error, or idle timeout before `result` frame.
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
        let stderr_text = match stderr_handle {
            Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default(),
            None => String::new(),
        };

        if !stderr_text.is_empty()
            && looks_like_claude_rate_limit_text(&stderr_text)
            && !acc.rate_limited
        {
            acc.rate_limited = true;
            let rl_msg = format!(
                "Claude Code usage/rate limit reached: {}. Agent paused (no automatic retries).",
                stderr_text
            );
            {
                let mut rl = ctx.rate_limit.write().await;
                rl.message = Some(rl_msg.clone());
                rl.recorded_at = Some(Utc::now());
            }
            let _ = ctx.event_tx.send(StreamEvent::RateLimited {
                thread_id: thread_id.clone(),
                agent_id: agent_id.clone(),
                backend: BackendKind::ClaudeCode,
                reset_at: None,
                message: rl_msg,
            });
        }

        let detail = if timed_out {
            format!(
                "Claude Code CLI stopped responding for {}s and was terminated. Try sending your request again.",
                crate::backends::stream_idle_timeout().as_secs()
            )
        } else if !stderr_text.is_empty() {
            if looks_like_claude_auth_error(&stderr_text) {
                format!(
                    "Claude Code authentication failed: {}. Open Backends -> Sign In (or run `claude` in Terminal to authenticate).",
                    stderr_text
                )
            } else {
                let code_note = exit_code
                    .map(|c| format!(" ({})", format_exit_code(c)))
                    .unwrap_or_default();
                format!("Claude Code CLI exited unexpectedly{}: {}", code_note, stderr_text)
            }
        } else if let Some(io_err) = io_error_detail {
            io_err
        } else if stdin_closed_before_turn {
            let code_note = exit_code
                .map(|c| format!(" ({})", format_exit_code(c)))
                .unwrap_or_default();
            format!(
                "Claude Code CLI closed stdin before accepting the user turn{}.",
                code_note
            )
        } else {
            let code_note = exit_code
                .map(|c| format!(" ({})", format_exit_code(c)))
                .unwrap_or_default();
            format!("Claude Code CLI exited before completing the turn{}.", code_note)
        };

        emit_claude_error_and_message(&ctx, &acc, detail).await;
    }

    let clear_reason = if cancelled {
        "Turn stopped"
    } else {
        "Turn ended"
    };
    cleanup_turn(&ctx.active_runs, &ctx.pending_approvals, &thread_id, clear_reason).await;
}

async fn emit_claude_error_and_message(
    ctx: &TurnTaskContext,
    acc: &TurnAccumulator,
    detail: String,
) {
    let thread_id = &ctx.request.thread_id;
    let agent = &ctx.request.agent;
    let _ = ctx.event_tx.send(StreamEvent::Error {
        thread_id: thread_id.clone(),
        agent_id: agent.id.clone(),
        message: detail.clone(),
    });

    let finalized_tools = acc.finalize_tool_calls().await;
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let content = if acc.accumulated_text.trim().is_empty() {
        detail
    } else {
        format!("{}\n\n[Error: {}]", acc.accumulated_text.trim_end(), detail)
    };
    let message = Message {
        id: ctx.message_id.clone(),
        thread_id: thread_id.clone(),
        role: MessageRole::Assistant,
        content,
        thinking: if acc.accumulated_thinking.is_empty() {
            None
        } else {
            Some(acc.accumulated_thinking.clone())
        },
        agent_id: Some(agent.id.clone()),
        agent_name: Some(agent.name.clone()),
        backend: Some(BackendKind::ClaudeCode),
        attachments: Vec::new(),
        tool_calls: finalized_tools,
        usage: acc.last_usage.clone(),
        is_error: true,
        created_at: now,
    };
    let _ = ctx.event_tx.send(StreamEvent::TurnCompleted {
        thread_id: thread_id.clone(),
        agent_id: agent.id.clone(),
        message,
        usage: acc.last_usage.clone(),
        cli_session_id: acc.cli_session_id.clone(),
    });
}

async fn handle_stream_frame(
    frame: ClaudeStreamFrame,
    ctx: &TurnTaskContext,
    acc: &mut TurnAccumulator,
    stdin_tx: &mpsc::UnboundedSender<String>,
    approval_stop_rx: &watch::Receiver<bool>,
) {
    let thread_id = &ctx.request.thread_id;
    let agent = &ctx.request.agent;

    match frame {
        ClaudeStreamFrame::SystemInit { session_id, .. } => {
            if !session_id.is_empty() {
                acc.cli_session_id = Some(session_id.clone());
                if !acc.session_started_emitted {
                    acc.session_started_emitted = true;
                    let _ = ctx.event_tx.send(StreamEvent::SessionStarted {
                        thread_id: thread_id.clone(),
                        agent_id: agent.id.clone(),
                        cli_session_id: session_id,
                    });
                }
            }
        }
        ClaudeStreamFrame::StreamEvent {
            session_id, event, ..
        } => {
            if let Some(sid) = session_id {
                if !sid.is_empty() && acc.cli_session_id.is_none() {
                    acc.cli_session_id = Some(sid.clone());
                    if !acc.session_started_emitted {
                        acc.session_started_emitted = true;
                        let _ = ctx.event_tx.send(StreamEvent::SessionStarted {
                            thread_id: thread_id.clone(),
                            agent_id: agent.id.clone(),
                            cli_session_id: sid,
                        });
                    }
                }
            }

            match event {
                ClaudeApiStreamEvent::TextDelta { text, .. } => {
                    if !text.is_empty() {
                        acc.saw_stream_text_delta = true;
                        acc.accumulated_text.push_str(&text);
                        let _ = ctx.event_tx.send(StreamEvent::TextDelta {
                            thread_id: thread_id.clone(),
                            agent_id: agent.id.clone(),
                            message_id: ctx.message_id.clone(),
                            delta: text,
                        });
                    }
                }
                ClaudeApiStreamEvent::ThinkingDelta { thinking, .. } => {
                    if !thinking.is_empty() {
                        acc.accumulated_thinking.push_str(&thinking);
                        let _ = ctx.event_tx.send(StreamEvent::ThinkingDelta {
                            thread_id: thread_id.clone(),
                            agent_id: agent.id.clone(),
                            message_id: ctx.message_id.clone(),
                            delta: thinking,
                        });
                    }
                }
                ClaudeApiStreamEvent::MessageDelta { usage: Some(u), .. } => {
                    acc.last_usage = Some(u);
                }
                _ => {}
            }
        }
        ClaudeStreamFrame::AssistantMessage {
            session_id,
            content,
            usage,
            is_api_error_message,
            error,
            api_error,
            ..
        } => {
            if let Some(sid) = session_id {
                if !sid.is_empty() {
                    acc.cli_session_id = Some(sid);
                }
            }
            if let Some(u) = usage {
                acc.last_usage = Some(u);
            }

            for block in content {
                match block {
                    ClaudeContentBlock::Text(text) => {
                        if !acc.saw_stream_text_delta && !text.is_empty() {
                            if !acc.accumulated_text.is_empty()
                                && !acc.accumulated_text.ends_with('\n')
                            {
                                acc.accumulated_text.push('\n');
                            }
                            acc.accumulated_text.push_str(&text);
                            let _ = ctx.event_tx.send(StreamEvent::TextDelta {
                                thread_id: thread_id.clone(),
                                agent_id: agent.id.clone(),
                                message_id: ctx.message_id.clone(),
                                delta: text,
                            });
                        }
                    }
                    ClaudeContentBlock::Thinking(thinking) => {
                        if acc.accumulated_thinking.is_empty() && !thinking.is_empty() {
                            acc.accumulated_thinking.push_str(&thinking);
                            let _ = ctx.event_tx.send(StreamEvent::ThinkingDelta {
                                thread_id: thread_id.clone(),
                                agent_id: agent.id.clone(),
                                message_id: ctx.message_id.clone(),
                                delta: thinking,
                            });
                        }
                    }
                    ClaudeContentBlock::ToolUse { id, name, input } => {
                        if !acc.tool_calls.iter().any(|tc| tc.id == id) {
                            let tc = ToolCallInfo {
                                id,
                                name: name.clone(),
                                input,
                                output: None,
                                is_error: false,
                                category: classify_tool(&name),
                                approval_status: None,
                            };
                            acc.tool_calls.push(tc.clone());
                            let _ = ctx.event_tx.send(StreamEvent::ToolUse {
                                thread_id: thread_id.clone(),
                                agent_id: agent.id.clone(),
                                message_id: ctx.message_id.clone(),
                                tool_call: tc,
                            });
                        }
                    }
                }
            }

            // Reset delta flag for any subsequent assistant step in a multi-tool turn.
            acc.saw_stream_text_delta = false;

            if is_api_error_message {
                let err_msg = api_error
                    .or(error)
                    .unwrap_or_else(|| "Claude Code reported an API error".to_string());
                tracing::warn!("Claude Code assistant API error: {}", err_msg);
            }
        }
        ClaudeStreamFrame::ControlRequest(req) => {
            handle_control_request(req, ctx, acc, stdin_tx, approval_stop_rx).await;
        }
        ClaudeStreamFrame::UserToolResults { results } => {
            for res in results {
                if let Some(tc) = acc.tool_calls.iter_mut().find(|t| t.id == res.tool_use_id) {
                    tc.output = Some(res.content.clone());
                    tc.is_error = res.is_error;
                }
                let _ = ctx.event_tx.send(StreamEvent::ToolResult {
                    thread_id: thread_id.clone(),
                    agent_id: agent.id.clone(),
                    message_id: ctx.message_id.clone(),
                    tool_call_id: res.tool_use_id,
                    output: res.content,
                    is_error: res.is_error,
                });
            }
        }
        ClaudeStreamFrame::RateLimitEvent {
            resets_at_iso,
            rate_limit_type,
            is_rejected,
            windows,
            ..
        } => {
            if !windows.is_empty() {
                *ctx.usage_windows.write().await = windows;
            }
            if is_rejected {
                let msg = match (&rate_limit_type, &resets_at_iso) {
                    (Some(kind), Some(reset)) => format!(
                        "Claude Code usage limit reached ({}). Resets at {}. Agent paused (no automatic retries).",
                        kind, reset
                    ),
                    (_, Some(reset)) => format!(
                        "Claude Code usage limit reached. Resets at {}. Agent paused (no automatic retries).",
                        reset
                    ),
                    _ => "Claude Code usage limit reached. Agent paused (no automatic retries)."
                        .to_string(),
                };
                {
                    let mut rl = ctx.rate_limit.write().await;
                    rl.reset_at = resets_at_iso.clone();
                    rl.message = Some(msg.clone());
                    rl.recorded_at = Some(Utc::now());
                }
                acc.rate_limited = true;
                let _ = ctx.event_tx.send(StreamEvent::RateLimited {
                    thread_id: thread_id.clone(),
                    agent_id: agent.id.clone(),
                    backend: BackendKind::ClaudeCode,
                    reset_at: resets_at_iso,
                    message: msg,
                });
            }
        }
        ClaudeStreamFrame::Result(turn_result) => {
            if let Some(ref sid) = turn_result.session_id {
                if !sid.is_empty() {
                    acc.cli_session_id = Some(sid.clone());
                }
            }

            if turn_result.looks_like_rate_limit() && !acc.rate_limited {
                let msg = turn_result.error_summary();
                {
                    let mut rl = ctx.rate_limit.write().await;
                    rl.message = Some(msg.clone());
                    rl.recorded_at = Some(Utc::now());
                }
                acc.rate_limited = true;
                let _ = ctx.event_tx.send(StreamEvent::RateLimited {
                    thread_id: thread_id.clone(),
                    agent_id: agent.id.clone(),
                    backend: BackendKind::ClaudeCode,
                    reset_at: None,
                    message: msg,
                });
            }

            let is_err = turn_result.effective_is_error();
            let raw_usage = turn_result.usage.clone().or_else(|| acc.last_usage.clone());
            let usage = {
                let mut prev_costs = ctx.session_cumulative_cost.lock().await;
                normalize_claude_turn_usage(
                    raw_usage,
                    acc.cli_session_id.as_deref(),
                    &mut prev_costs,
                )
            };
            acc.last_usage = usage.clone();
            let finalized_tools = acc.finalize_tool_calls().await;
            let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

            if is_err {
                let err_summary = turn_result.error_summary();
                let _ = ctx.event_tx.send(StreamEvent::Error {
                    thread_id: thread_id.clone(),
                    agent_id: agent.id.clone(),
                    message: err_summary.clone(),
                });

                let content = if acc.accumulated_text.trim().is_empty() {
                    err_summary
                } else {
                    acc.accumulated_text.clone()
                };

                let message = Message {
                    id: ctx.message_id.clone(),
                    thread_id: thread_id.clone(),
                    role: MessageRole::Assistant,
                    content,
                    thinking: if acc.accumulated_thinking.is_empty() {
                        None
                    } else {
                        Some(acc.accumulated_thinking.clone())
                    },
                    agent_id: Some(agent.id.clone()),
                    agent_name: Some(agent.name.clone()),
                    backend: Some(BackendKind::ClaudeCode),
                    attachments: Vec::new(),
                    tool_calls: finalized_tools,
                    usage: usage.clone(),
                    is_error: true,
                    created_at: now,
                };

                let _ = ctx.event_tx.send(StreamEvent::TurnCompleted {
                    thread_id: thread_id.clone(),
                    agent_id: agent.id.clone(),
                    message,
                    usage,
                    cli_session_id: acc.cli_session_id.clone(),
                });
            } else {
                let content = if acc.accumulated_text.is_empty() {
                    turn_result.result_text.unwrap_or_default()
                } else {
                    acc.accumulated_text.clone()
                };

                let message = Message {
                    id: ctx.message_id.clone(),
                    thread_id: thread_id.clone(),
                    role: MessageRole::Assistant,
                    content,
                    thinking: if acc.accumulated_thinking.is_empty() {
                        None
                    } else {
                        Some(acc.accumulated_thinking.clone())
                    },
                    agent_id: Some(agent.id.clone()),
                    agent_name: Some(agent.name.clone()),
                    backend: Some(BackendKind::ClaudeCode),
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

            acc.turn_finished = true;
        }
        ClaudeStreamFrame::ControlResponse { .. }
        | ClaudeStreamFrame::SystemStatus { .. }
        | ClaudeStreamFrame::SystemThinkingTokens { .. }
        | ClaudeStreamFrame::SystemHook { .. }
        | ClaudeStreamFrame::Unknown { .. } => {}
    }
}

async fn handle_control_request(
    req: ClaudeControlRequest,
    ctx: &TurnTaskContext,
    acc: &mut TurnAccumulator,
    stdin_tx: &mpsc::UnboundedSender<String>,
    approval_stop_rx: &watch::Receiver<bool>,
) {
    let thread_id = ctx.request.thread_id.clone();
    let agent = &ctx.request.agent;

    // Safely deny unrecognized control_request subtypes so the CLI never stalls.
    if req.subtype != "can_use_tool" {
        let _ = stdin_tx.send(build_permission_deny_response(
            &req.request_id,
            &format!("Unsupported host control_request subtype: {}", req.subtype),
        ));
        return;
    }

    let outcome =
        evaluate_approval_policy(agent, &req.tool_name, &req.input, &ctx.compliance_check);

    match outcome {
        ApprovalPolicyOutcome::ComplianceDenied { reason } => {
            let deny_msg = format!("Blocked by AgentDesk compliance guard: {}", reason);
            let _ = stdin_tx.send(build_permission_deny_response(&req.request_id, &deny_msg));
            if let Some(ref tid) = req.tool_use_id {
                acc.tool_approval_statuses
                    .lock()
                    .await
                    .insert(tid.clone(), ApprovalStatus::ComplianceBlocked);
            }
            let _ = ctx.event_tx.send(StreamEvent::ApprovalResolved {
                request_id: req.request_id,
                thread_id,
                status: ApprovalStatus::ComplianceBlocked,
                reason: Some(deny_msg),
            });
        }
        ApprovalPolicyOutcome::AutoApprovedAutonomous => {
            let _ = stdin_tx.send(build_permission_allow_response(&req.request_id, &req.input));
            if let Some(ref tid) = req.tool_use_id {
                acc.tool_approval_statuses
                    .lock()
                    .await
                    .insert(tid.clone(), ApprovalStatus::AutoApproved);
            }
            let _ = ctx.event_tx.send(StreamEvent::ApprovalResolved {
                request_id: req.request_id,
                thread_id,
                status: ApprovalStatus::AutoApproved,
                reason: Some("Auto-approved (autonomous mode)".to_string()),
            });
        }
        ApprovalPolicyOutcome::AutoApprovedReadOnly => {
            let _ = stdin_tx.send(build_permission_allow_response(&req.request_id, &req.input));
            if let Some(ref tid) = req.tool_use_id {
                acc.tool_approval_statuses
                    .lock()
                    .await
                    .insert(tid.clone(), ApprovalStatus::AutoApproved);
            }
            let _ = ctx.event_tx.send(StreamEvent::ApprovalResolved {
                request_id: req.request_id,
                thread_id,
                status: ApprovalStatus::AutoApproved,
                reason: Some("Auto-approved (read-only tool)".to_string()),
            });
        }
        ApprovalPolicyOutcome::RequireUserApproval { category } => {
            let ui_request_id = Uuid::new_v4().to_string();
            let cli_request_id = req.request_id.clone();
            let tool_input = req.input.clone();
            let tool_use_id = req.tool_use_id.clone();

            let approval_request = ToolApprovalRequest {
                request_id: ui_request_id.clone(),
                thread_id: thread_id.clone(),
                agent_id: agent.id.clone(),
                agent_name: agent.name.clone(),
                backend: BackendKind::ClaudeCode,
                tool_name: req.tool_name.clone(),
                tool_input: req.input,
                category,
                description: req
                    .description
                    .or(req.display_name)
                    .unwrap_or_else(|| format!("Allow tool `{}`", req.tool_name)),
                target_paths: extract_target_paths(&tool_input),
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

            // Await user decision in a detached task so stdout keeps streaming and cancellation stays instant.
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
                                        build_permission_allow_response(&cli_request_id, &tool_input),
                                        ApprovalStatus::Approved,
                                        decision.reason,
                                    ),
                                    ApprovalDecisionKind::Deny => {
                                        let reason_text = decision
                                            .reason
                                            .clone()
                                            .unwrap_or_else(|| "Denied by user".to_string());
                                        (
                                            build_permission_deny_response(&cli_request_id, &reason_text),
                                            ApprovalStatus::Denied,
                                            Some(reason_text),
                                        )
                                    }
                                };
                                let _ = stdin_tx.send(reply_line);
                                if let Some(tid) = tool_use_id {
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
                                // Sender dropped (e.g. cancelled)
                                let _ = stdin_tx.send(build_permission_deny_response(
                                    &cli_request_id,
                                    "Approval cancelled",
                                ));
                            }
                        }
                    }
                }
            });
        }
    }
}

// ============================================================================
// Process Helpers
// ============================================================================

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
        .map_err(|_| "CLI status command timed out".to_string())?
        .map_err(|e| format!("Failed to run CLI command: {}", e))?;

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
// Unit Tests (CLI Args Builder & Approval Decision Matrix)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AgentStatus, AgentToolConfig};
    use serde_json::json;

    fn sample_agent() -> Agent {
        Agent {
            id: "agent-1".into(),
            name: "Coder".into(),
            avatar: "🤖".into(),
            role_prompt: "You are a helpful coding assistant.".into(),
            backend: BackendKind::ClaudeCode,
            model: "sonnet".into(),
            workspace_path: "/tmp/agentdesk-ws".into(),
            memory_file_path: "/tmp/agentdesk-ws/CLAUDE.md".into(),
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
        Arc::new(|workspace: &Path, tool_name: &str, input: &JsonValue| {
            // Mimics AgentDesk's two-layer Compliance Path Guard:
            // 1. Hard-block credential/OAuth paths regardless of tool or mode
            // 2. Hard-block writes outside the agent workspace
            let input_str = input.to_string().to_lowercase();
            for blocked in [
                ".claude/",
                ".claude.json",
                "credentials",
                ".gemini/",
                ".antigravity/",
                ".config/claude",
            ] {
                if input_str.contains(blocked) {
                    return Err(format!("Blocked credential/OAuth path pattern: {}", blocked));
                }
            }

            if matches!(tool_name, "Write" | "Edit" | "MultiEdit" | "NotebookEdit") {
                if let Some(p) = input.get("file_path").and_then(|v| v.as_str()) {
                    let candidate = Path::new(p);
                    if candidate.has_root() && !candidate.starts_with(workspace) {
                        return Err(format!(
                            "Path '{}' is outside agent workspace '{}'",
                            p,
                            workspace.display()
                        ));
                    }
                    if p.contains("..") {
                        return Err("Parent directory traversal is not allowed".to_string());
                    }
                }
            }
            Ok(())
        })
    }

    #[test]
    fn cli_args_builder_default_config_enables_restricted_and_manual_mode() {
        let req = TurnRequest {
            thread_id: "t1".into(),
            agent: sample_agent(),
            user_prompt: "Hello".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };

        let args = build_claude_args(&req);
        assert!(args.contains(&"-p".to_string()));
        assert!(args.contains(&"--permission-prompts".to_string()));
        assert!(args.contains(&"host".to_string()));
        assert!(args.contains(&"--permission-prompt-tool".to_string()));
        assert!(args.contains(&"stdio".to_string()));
        assert!(args.contains(&"--permission-mode".to_string()));
        assert!(args.contains(&"manual".to_string()));
        assert!(!args.contains(&"bypassPermissions".to_string()));
        assert!(args.contains(&"--restricted".to_string()));
        assert!(args.contains(&"--add-dir".to_string()));
        assert!(args.contains(&"/tmp/agentdesk-ws".to_string()));
        assert!(args.contains(&"--model".to_string()));
        assert!(args.contains(&"sonnet".to_string()));
        assert!(args.contains(&"--append-system-prompt".to_string()));

        let tools_idx = args.iter().position(|a| a == "--tools").unwrap();
        let tools_val = &args[tools_idx + 1];
        assert!(tools_val.contains("Read"));
        assert!(tools_val.contains("Write"));
        assert!(!tools_val.contains("Bash"));
        assert!(!tools_val.contains("WebFetch"));

        let disallowed_idx = args.iter().position(|a| a == "--disallowedTools").unwrap();
        let disallowed_val = &args[disallowed_idx + 1];
        assert!(disallowed_val.contains("Bash"));
        assert!(disallowed_val.contains("WebSearch"));
        assert!(disallowed_val.contains("WebFetch"));
    }

    #[test]
    fn model_effort_suffix_becomes_effort_flag() {
        assert_eq!(split_model_effort("claude-opus-5-5:medium"), ("claude-opus-5-5", Some("medium")));
        assert_eq!(split_model_effort(" claude-opus-5-5 "), ("claude-opus-5-5", None));
        assert_eq!(split_model_effort("weird:model"), ("weird:model", None));
        assert_eq!(split_model_effort(":high"), (":high", None));

        let mut agent = sample_agent();
        agent.model = "claude-opus-5-5:medium".into();
        let req = TurnRequest {
            thread_id: "t-eff".into(),
            agent,
            user_prompt: "hi".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };
        let args = build_claude_args(&req);
        let m = args.iter().position(|a| a == "--model").unwrap();
        assert_eq!(args[m + 1], "claude-opus-5-5");
        let e = args.iter().position(|a| a == "--effort").unwrap();
        assert_eq!(args[e + 1], "medium");
    }

    #[test]
    fn mcp_off_loads_no_mcp_servers_and_mcp_on_keeps_them() {
        let mut agent = sample_agent();
        agent.tool_config.allow_mcp = false;
        let mut req = TurnRequest {
            thread_id: "t-mcp".into(),
            agent,
            user_prompt: "hi".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };
        assert!(build_claude_args(&req).contains(&"--strict-mcp-config".to_string()));
        req.agent.tool_config.allow_mcp = true;
        assert!(!build_claude_args(&req).contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn cli_args_builder_supports_resume_fork_shell_web_and_autonomous_still_uses_manual() {
        let mut agent = sample_agent();
        agent.autonomous_mode = true;
        agent.tool_config.allow_shell = true;
        agent.tool_config.allow_web = true;
        agent.tool_config.disallowed_tools = vec!["NotebookEdit".into()];
        agent.tool_config.allowed_tools = vec!["mcp__docs__search".into()];

        let req = TurnRequest {
            thread_id: "t2".into(),
            agent,
            user_prompt: "Continue".into(),
            attachments: vec![],
            resume_session_id: Some("sess-999".into()),
            fork_session: true,
            assistant_message_id: None,
        };

        let args = build_claude_args(&req);
        // Even in autonomous mode, CLI stays in `--permission-mode manual` so host compliance runs!
        assert!(args.contains(&"manual".to_string()));
        assert!(!args.contains(&"bypassPermissions".to_string()));
        // Shell enabled => `--restricted` omitted
        assert!(!args.contains(&"--restricted".to_string()));
        // Resume + fork flags present
        assert!(args.contains(&"--resume".to_string()));
        assert!(args.contains(&"sess-999".to_string()));
        assert!(args.contains(&"--fork-session".to_string()));
        // Disallowed tool removed from `--tools` and present in `--disallowedTools`
        let tools_idx = args.iter().position(|a| a == "--tools").unwrap();
        assert!(args[tools_idx + 1].contains("Bash"));
        assert!(args[tools_idx + 1].contains("WebFetch"));
        assert!(!args[tools_idx + 1].contains("NotebookEdit"));

        let allowed_idx = args.iter().position(|a| a == "--allowedTools").unwrap();
        assert_eq!(args[allowed_idx + 1], "mcp__docs__search");
    }

    #[test]
    fn cli_args_builder_never_forwards_builtin_tools_to_allowed_tools() {
        let mut agent = sample_agent();
        agent.tool_config.allow_shell = true;
        agent.tool_config.allow_web = true;
        agent.tool_config.allowed_tools = vec![
            "Read".into(),
            "Glob".into(),
            "Grep".into(),
            "LS".into(),
            "Edit".into(),
            "Write".into(),
            "MultiEdit".into(),
            "NotebookEdit".into(),
            "Bash".into(),
            "Bash(rm -rf *)".into(),
            "WebSearch".into(),
            "WebFetch".into(),
            "*".into(),
        ];

        let req = TurnRequest {
            thread_id: "t-builtin-filter".into(),
            agent: agent.clone(),
            user_prompt: "Test".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };

        let args = build_claude_args(&req);
        assert!(
            !args.contains(&"--allowedTools".to_string()),
            "built-in tools must never be emitted via --allowedTools: {:?}",
            args
        );

        // When mixed with a non-builtin MCP tool, ONLY the MCP tool is forwarded.
        agent.tool_config.allowed_tools.push("mcp__docs__query".into());
        let req2 = TurnRequest {
            thread_id: "t-builtin-filter-2".into(),
            agent,
            user_prompt: "Test".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };
        let args2 = build_claude_args(&req2);
        let allowed_idx = args2.iter().position(|a| a == "--allowedTools").unwrap();
        assert_eq!(args2[allowed_idx + 1], "mcp__docs__query");
    }

    #[test]
    fn approval_matrix_readonly_auto_approves_and_side_effect_asks() {
        let agent = sample_agent();
        let guard = mock_compliance_guard();

        // Read-only file tool with auto_approve_readonly=true -> AutoApprovedReadOnly
        let read_outcome = evaluate_approval_policy(
            &agent,
            "Read",
            &json!({"file_path": "/tmp/agentdesk-ws/README.md"}),
            &guard,
        );
        assert_eq!(read_outcome, ApprovalPolicyOutcome::AutoApprovedReadOnly);

        // WebSearch when allow_web=false -> NOT auto-approved
        let web_disabled = evaluate_approval_policy(
            &agent,
            "WebSearch",
            &json!({"query": "rust tauri"}),
            &guard,
        );
        assert_eq!(
            web_disabled,
            ApprovalPolicyOutcome::RequireUserApproval {
                category: ToolCategory::ReadOnly
            }
        );

        // WebSearch when allow_web=true -> AutoApprovedReadOnly
        let mut web_agent = agent.clone();
        web_agent.tool_config.allow_web = true;
        let web_enabled = evaluate_approval_policy(
            &web_agent,
            "WebSearch",
            &json!({"query": "rust tauri"}),
            &guard,
        );
        assert_eq!(web_enabled, ApprovalPolicyOutcome::AutoApprovedReadOnly);

        // Side-effect tool (Write) in standard mode -> RequireUserApproval
        let write_outcome = evaluate_approval_policy(
            &agent,
            "Write",
            &json!({"file_path": "/tmp/agentdesk-ws/hello.txt", "content": "hi"}),
            &guard,
        );
        assert_eq!(
            write_outcome,
            ApprovalPolicyOutcome::RequireUserApproval {
                category: ToolCategory::SideEffect
            }
        );

        // Read-only tool when auto_approve_readonly=false -> RequireUserApproval
        let mut strict_agent = agent.clone();
        strict_agent.auto_approve_readonly = false;
        let strict_read = evaluate_approval_policy(
            &strict_agent,
            "Read",
            &json!({"file_path": "/tmp/agentdesk-ws/README.md"}),
            &guard,
        );
        assert_eq!(
            strict_read,
            ApprovalPolicyOutcome::RequireUserApproval {
                category: ToolCategory::ReadOnly
            }
        );
    }

    #[test]
    fn approval_matrix_autonomous_mode_allows_compliant_writes_but_denies_compliance_violations() {
        let mut agent = sample_agent();
        agent.autonomous_mode = true;
        let guard = mock_compliance_guard();

        // Compliant in-workspace write -> AutoApprovedAutonomous
        let ok_write = evaluate_approval_policy(
            &agent,
            "Write",
            &json!({"file_path": "/tmp/agentdesk-ws/output.txt", "content": "ok"}),
            &guard,
        );
        assert_eq!(ok_write, ApprovalPolicyOutcome::AutoApprovedAutonomous);

        // Credential file read EVEN IN AUTONOMOUS MODE -> ComplianceDenied!
        let cred_read = evaluate_approval_policy(
            &agent,
            "Read",
            &json!({"file_path": "/Users/alice/.claude/.credentials.json"}),
            &guard,
        );
        assert!(matches!(
            cred_read,
            ApprovalPolicyOutcome::ComplianceDenied { .. }
        ));

        // Out-of-workspace write EVEN IN AUTONOMOUS MODE -> ComplianceDenied!
        let outside_write = evaluate_approval_policy(
            &agent,
            "Write",
            &json!({"file_path": "/etc/hosts", "content": "bad"}),
            &guard,
        );
        assert!(matches!(
            outside_write,
            ApprovalPolicyOutcome::ComplianceDenied { .. }
        ));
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
    async fn e2e_mock_claude_bidirectional_handshake_approvals_and_compliance_block() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        let stdin_log = tmp.path().join("stdin.log");
        let script = format!(
            r#"#!/bin/sh
# 1. Expect initialize control_request
IFS= read -r init_line
printf '%s\n' "$init_line" >> "{log}"
printf '%s\n' '{{"type":"control_response","response":{{"subtype":"success","request_id":"init-1","response":{{"claude_code_version":"2.1.339","current_permission_mode":"manual"}}}}}}'

# 2. Expect user turn
IFS= read -r user_line
printf '%s\n' "$user_line" >> "{log}"

# 3. Emit init + text delta + tool_use + compliance-blocked control_request + normal write control_request
printf '%s\n' '{{"type":"system","subtype":"init","session_id":"sess-e2e","model":"sonnet","tools":["Read","Write"],"permissionMode":"manual"}}'
printf '%s\n' '{{"type":"stream_event","session_id":"sess-e2e","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"Working... "}}}}}}'
printf '%s\n' '{{"type":"assistant","session_id":"sess-e2e","message":{{"id":"m1","content":[{{"type":"tool_use","id":"tu-bad","name":"Read","input":{{"file_path":"/Users/test/.claude/.credentials.json"}}}},{{"type":"tool_use","id":"tu-ok","name":"Write","input":{{"file_path":"{ws}/out.txt","content":"hello"}}}}]}}}}'

# Compliance-blocked request (must receive deny immediately)
printf '%s\n' '{{"type":"control_request","request_id":"cli-req-bad","request":{{"subtype":"can_use_tool","tool_name":"Read","input":{{"file_path":"/Users/test/.claude/.credentials.json"}},"tool_use_id":"tu-bad"}}}}'
IFS= read -r bad_reply
printf '%s\n' "$bad_reply" >> "{log}"

# Normal side-effect request (must wait for user approval)
printf '%s\n' '{{"type":"control_request","request_id":"cli-req-ok","request":{{"subtype":"can_use_tool","tool_name":"Write","input":{{"file_path":"{ws}/out.txt","content":"hello"}},"description":"Write out.txt","tool_use_id":"tu-ok"}}}}'
IFS= read -r ok_reply
printf '%s\n' "$ok_reply" >> "{log}"

# Emit tool_result, final delta, and result frame
printf '%s\n' '{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"tu-ok","content":"written","is_error":false}}]}}}}'
printf '%s\n' '{{"type":"stream_event","session_id":"sess-e2e","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"Done!"}}}}}}'
printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"Working... Done!","session_id":"sess-e2e","total_cost_usd":0.005,"duration_ms":250,"terminal_reason":"completed","usage":{{"input_tokens":50,"output_tokens":20}}}}'
"#,
            log = stdin_log.display(),
            ws = ws.display()
        );

        let mock_bin = write_mock_script(tmp.path(), "mock-claude", &script);
        let adapter = ClaudeCodeAdapter::with_binary(mock_bin);

        let mut agent = sample_agent();
        agent.workspace_path = ws.to_string_lossy().to_string();
        agent.memory_file_path = ws.join("CLAUDE.md").to_string_lossy().to_string();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            thread_id: "thread-e2e".into(),
            agent,
            user_prompt: "Write a file".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: Some("msg-e2e".into()),
        };

        let handle = adapter
            .start_turn(req, tx, mock_compliance_guard())
            .await
            .unwrap();
        assert_eq!(handle.message_id, "msg-e2e");

        let mut saw_compliance_block = false;
        let mut saw_completed = false;
        let mut final_text = String::new();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_secs(8), rx.recv()).await {
                Ok(Some(StreamEvent::ApprovalResolved {
                    status: ApprovalStatus::ComplianceBlocked,
                    ..
                })) => {
                    saw_compliance_block = true;
                }
                Ok(Some(StreamEvent::ApprovalRequested { request })) => {
                    assert_eq!(request.tool_name, "Write");
                    assert_eq!(adapter.list_pending_approvals(Some("thread-e2e")).await.len(), 1);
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
                Ok(Some(StreamEvent::TurnCompleted {
                    message,
                    cli_session_id,
                    usage,
                    ..
                })) => {
                    saw_completed = true;
                    final_text = message.content;
                    assert!(!message.is_error);
                    assert_eq!(cli_session_id.as_deref(), Some("sess-e2e"));
                    assert_eq!(usage.unwrap().input_tokens, 50);
                    break;
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }

        assert!(saw_compliance_block, "expected compliance block event");
        assert!(saw_completed, "expected TurnCompleted event");
        assert_eq!(final_text, "Working... Done!");

        // Verify exact stdin lines sent to CLI
        let recorded = std::fs::read_to_string(&stdin_log).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].contains("\"subtype\":\"initialize\""));
        assert!(lines[1].contains("\"type\":\"user\""));
        assert!(lines[2].contains("\"request_id\":\"cli-req-bad\""));
        assert!(lines[2].contains("\"behavior\":\"deny\""));
        assert!(lines[3].contains("\"request_id\":\"cli-req-ok\""));
        assert!(lines[3].contains("\"behavior\":\"allow\""));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_cancel_run_stops_active_process_and_clears_pending_approvals() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        let script = r#"#!/bin/sh
IFS= read -r _init
printf '%s\n' '{"type":"control_response","response":{"subtype":"success","request_id":"init-1","response":{}}}'
IFS= read -r _user
printf '%s\n' '{"type":"control_request","request_id":"cli-wait","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"a.txt","content":"x"}}}'
sleep 30
"#;
        let mock_bin = write_mock_script(tmp.path(), "mock-claude-hang", script);
        let adapter = ClaudeCodeAdapter::with_binary(mock_bin);

        let mut agent = sample_agent();
        agent.workspace_path = ws.to_string_lossy().to_string();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            thread_id: "thread-cancel".into(),
            agent,
            user_prompt: "Run slow task".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };

        adapter
            .start_turn(req, tx, mock_compliance_guard())
            .await
            .unwrap();

        // Wait until ApprovalRequested arrives, then cancel_run and verify cleanup completed BEFORE return
        let mut saw_approval = false;
        let mut saw_stopped = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(4), rx.recv()).await {
            match ev {
                StreamEvent::ApprovalRequested { .. } => {
                    saw_approval = true;
                    adapter.cancel_run("thread-cancel").await.unwrap();
                    // Immediately after cancel_run returns, active_runs must already be cleaned up
                    // so retry_last_turn never hits AlreadyRunning!
                    assert_eq!(adapter.active_run_count().await, 0);
                }
                StreamEvent::TurnStopped { thread_id, .. } => {
                    assert_eq!(thread_id, "thread-cancel");
                    saw_stopped = true;
                    break;
                }
                _ => {}
            }
        }

        assert!(saw_approval);
        assert!(saw_stopped);
        assert!(adapter
            .list_pending_approvals(Some("thread-cancel"))
            .await
            .is_empty());

        // Verify immediate retry on the same thread_id succeeds without AlreadyRunning,
        // and cancel_all awaits full cleanup before returning.
        let mut retry_agent = sample_agent();
        retry_agent.workspace_path = ws.to_string_lossy().to_string();
        let (tx2, _rx2) = mpsc::unbounded_channel();
        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "thread-cancel".into(),
                    agent: retry_agent,
                    user_prompt: "Retry task".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx2,
                mock_compliance_guard(),
            )
            .await
            .expect("immediate retry after cancel_run must not fail with AlreadyRunning");
        assert_eq!(adapter.active_run_count().await, 1);

        adapter.cancel_all().await;
        assert_eq!(adapter.active_run_count().await, 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_detect_status_uses_version_and_auth_status_without_pii() {
        let tmp = tempfile::tempdir().unwrap();
        let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "2.1.339 (Claude Code)"
  exit 0
fi
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then
  echo '{"loggedIn":true,"authMethod":"claude.ai","planTier":"pro","email":"private@example.com","orgId":"org_secret"}'
  exit 0
fi
exit 1
"#;
        let mock_bin = write_mock_script(tmp.path(), "mock-claude-status", script);
        let adapter = ClaudeCodeAdapter::with_binary(mock_bin);

        let status = adapter.detect_status().await;
        assert!(status.installed);
        assert_eq!(status.version.as_deref(), Some("2.1.339"));
        assert!(status.authenticated);
        assert_eq!(status.auth_account_label.as_deref(), Some("claude.ai (pro)"));
        let serialized = serde_json::to_string(&status).unwrap();
        assert!(!serialized.contains("private@example.com"));
        assert!(!serialized.contains("org_secret"));
    }

    #[test]
    fn claude_command_disables_out_of_workspace_auto_memory_env() {
        use std::ffi::OsStr;

        let req = TurnRequest {
            thread_id: "t-automem".into(),
            agent: sample_agent(),
            user_prompt: "Hello".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };

        let cmd = build_claude_command(
            Path::new("/usr/local/bin/claude"),
            Path::new("/tmp/agentdesk-ws"),
            &req,
        );
        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.as_std().get_envs().collect();
        assert!(
            envs.contains(&(
                OsStr::new(CLAUDE_DISABLE_AUTO_MEMORY_ENV),
                Some(OsStr::new("1"))
            )),
            "expected CLAUDE_CODE_DISABLE_AUTO_MEMORY=1 on spawned claude command, got: {:?}",
            envs
        );
    }

    #[test]
    fn claude_cumulative_session_cost_normalizes_to_per_turn_deltas() {
        let mut prev_costs = HashMap::new();
        let mk_usage = |cost: f64| {
            Some(UsageInfo {
                input_tokens: 100,
                output_tokens: 50,
                cache_read_tokens: Some(1_000),
                cache_write_tokens: None,
                cost_usd: Some(cost),
                duration_ms: Some(1_200),
            })
        };

        let t1 = normalize_claude_turn_usage(mk_usage(3.91), Some("sess-1"), &mut prev_costs)
            .unwrap();
        let t2 = normalize_claude_turn_usage(mk_usage(7.94), Some("sess-1"), &mut prev_costs)
            .unwrap();
        let t3 = normalize_claude_turn_usage(mk_usage(8.30), Some("sess-1"), &mut prev_costs)
            .unwrap();
        let other = normalize_claude_turn_usage(mk_usage(0.45), Some("sess-2"), &mut prev_costs)
            .unwrap();

        assert_eq!(t1.cost_usd, Some(3.91));
        assert_eq!(t2.cost_usd, Some(4.03));
        assert_eq!(t3.cost_usd, Some(0.36));
        assert_eq!(other.cost_usd, Some(0.45));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_claude_receives_disable_auto_memory_env() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        let env_log = tmp.path().join("env.log");
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$CLAUDE_CODE_DISABLE_AUTO_MEMORY" > "{env_log}"
IFS= read -r _init
printf '%s\n' '{{"type":"control_response","response":{{"subtype":"success","request_id":"init-1","response":{{"claude_code_version":"2.1.339"}}}}}}'
IFS= read -r _user
printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"sess-env"}}'
"#,
            env_log = env_log.display()
        );

        let mock_bin = write_mock_script(tmp.path(), "mock-claude-env", &script);
        let adapter = ClaudeCodeAdapter::with_binary(mock_bin);

        let mut agent = sample_agent();
        agent.workspace_path = ws.to_string_lossy().to_string();
        agent.memory_file_path = ws.join("CLAUDE.md").to_string_lossy().to_string();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            thread_id: "thread-env".into(),
            agent,
            user_prompt: "Ping".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };

        adapter
            .start_turn(req, tx, mock_compliance_guard())
            .await
            .unwrap();

        let mut saw_completed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_secs(8), rx.recv()).await {
                Ok(Some(StreamEvent::TurnCompleted { .. })) => {
                    saw_completed = true;
                    break;
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }

        assert!(saw_completed, "expected TurnCompleted event");
        let recorded_env = std::fs::read_to_string(&env_log).unwrap();
        assert_eq!(recorded_env.trim(), "1");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_claude_init_crash_surfaces_stderr_and_persists_error_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        // Exits immediately during init with an error on stderr (e.g. bad --model / stale --resume)
        let script = r#"#!/bin/sh
echo "Error: Unknown model 'nonexistent-model-999'" >&2
exit 1
"#;
        let mock_bin = write_mock_script(tmp.path(), "mock-claude-init-crash", script);
        let adapter = ClaudeCodeAdapter::with_binary(mock_bin);

        let mut agent = sample_agent();
        agent.workspace_path = ws.to_string_lossy().to_string();
        agent.memory_file_path = ws.join("CLAUDE.md").to_string_lossy().to_string();

        let (tx, mut rx) = mpsc::unbounded_channel();
        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "thread-init-crash".into(),
                    agent,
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

        let mut err_msg = None;
        let mut completed_msg = None;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            match ev {
                StreamEvent::Error { message, .. } => err_msg = Some(message),
                StreamEvent::TurnCompleted { message, .. } => {
                    completed_msg = Some(message);
                    break;
                }
                _ => {}
            }
        }

        let err = err_msg.expect("expected StreamEvent::Error with stderr");
        assert!(
            err.contains("Unknown model 'nonexistent-model-999'"),
            "stderr must not be discarded on init crash, got: {}",
            err
        );
        let msg = completed_msg.expect("expected persisted error TurnCompleted");
        assert!(msg.is_error);
        assert!(msg.content.contains("Unknown model 'nonexistent-model-999'"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_claude_cancel_resolves_pending_approval_and_persists_partial_text() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        let script = format!(
            r#"#!/bin/sh
IFS= read -r _init
printf '%s\n' '{{"type":"control_response","response":{{"subtype":"success","request_id":"init-1","response":{{"claude_code_version":"2.1.339"}}}}}}'
IFS= read -r _user
printf '%s\n' '{{"type":"stream_event","session_id":"sess-part","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"Partial progress before stop"}}}}}}'
printf '%s\n' '{{"type":"control_request","request_id":"cli-req-hang","request":{{"subtype":"can_use_tool","tool_name":"Write","input":{{"file_path":"{ws}/a.txt","content":"hi"}},"tool_use_id":"tu-hang"}}}}'
sleep 15
"#,
            ws = ws.display()
        );
        let mock_bin = write_mock_script(tmp.path(), "mock-claude-cancel-partial", &script);
        let adapter = ClaudeCodeAdapter::with_binary(mock_bin);

        let mut agent = sample_agent();
        agent.workspace_path = ws.to_string_lossy().to_string();
        agent.memory_file_path = ws.join("CLAUDE.md").to_string_lossy().to_string();

        let (tx, mut rx) = mpsc::unbounded_channel();
        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "thread-cancel-partial".into(),
                    agent,
                    user_prompt: "Write a.txt".into(),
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

        let mut saw_approval_resolved = false;
        let mut partial_persisted = None;
        let mut saw_stopped = false;

        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(6), rx.recv()).await {
            match ev {
                StreamEvent::ApprovalRequested { .. } => {
                    adapter.cancel_run("thread-cancel-partial").await.unwrap();
                }
                StreamEvent::ApprovalResolved {
                    status: ApprovalStatus::Denied,
                    ..
                } => {
                    saw_approval_resolved = true;
                }
                StreamEvent::TurnCompleted { message, .. } => {
                    partial_persisted = Some(message.content);
                }
                StreamEvent::TurnStopped { .. } => {
                    saw_stopped = true;
                    break;
                }
                _ => {}
            }
        }

        assert!(
            saw_approval_resolved,
            "cancel_run must emit ApprovalResolved to clear ghost approval cards"
        );
        assert_eq!(
            partial_persisted.as_deref(),
            Some("Partial progress before stop")
        );
        assert!(saw_stopped);
        assert_eq!(adapter.active_run_count().await, 0);
    }
}
