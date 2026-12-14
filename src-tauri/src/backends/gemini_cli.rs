//! Optional Gemini CLI backend adapter (`gemini --output-format stream-json`).
//!
//! Configured strictly with the user's own `GEMINI_API_KEY` (from environment or
//! OS Keychain `ApiKeyProvider::GoogleAiStudio`).
//!
//! Compliance invariants:
//! - NEVER reads `~/.gemini/*` OAuth/credential files.
//! - NEVER bundles, patches, or modifies the `gemini` CLI binary.
//! - Injects `GEMINI_API_KEY` strictly into the child process environment (never argv/logs).
//! - Pauses cleanly on rate-limit / quota exhaustion with zero automatic retry loops.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value as JsonValue};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch, Mutex, RwLock};
use uuid::Uuid;

use crate::backends::agy_parser::format_agy_turn_prompt;
use crate::backends::keychain::{get_api_key_async, SecretStore};
use crate::backends::terminal_login::open_login_terminal_for_backend_async;
use crate::backends::{BackendAdapter, BackendError, ComplianceCheckFn, TurnHandle, TurnRequest};
use crate::models::{
    ApiKeyProvider, ApprovalDecision, BackendKind, BackendStatus, Message, MessageRole,
    StreamEvent, ToolApprovalRequest, ToolCallInfo, ToolCategory, UsageInfo,
};

pub const GEMINI_CLI_INSTALL_COMMAND: &str = "npm install -g @google/gemini-cli";
pub const GEMINI_CLI_DOCS_URL: &str = "https://github.com/google-gemini/gemini-cli";

pub const DEFAULT_GEMINI_CLI_MODELS: &[&str] = &[
    "gemini-2.5-pro",
    "gemini-2.5-flash",
    "gemini-2.0-flash",
];

const STATUS_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_secs(3);
const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(6);
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const STDERR_CAP_BYTES: usize = 16 * 1024;

// ============================================================================
// Binary Detection & CLI Arg Builder
// ============================================================================

pub fn find_gemini_binary() -> Option<PathBuf> {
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
        vec!["gemini.cmd", "gemini.exe", "gemini.bat", "gemini"]
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec!["gemini"]
    }
}

fn well_known_install_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(app_data) = std::env::var_os("APPDATA") {
            paths.push(PathBuf::from(app_data).join("npm").join("gemini.cmd"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(home) = dirs::home_dir() {
            paths.push(home.join(".local").join("bin").join("gemini"));
        }
        paths.push(PathBuf::from("/usr/local/bin/gemini"));
        paths.push(PathBuf::from("/opt/homebrew/bin/gemini"));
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

/// Builds headless `gemini --output-format stream-json [--model <m>] -p "<prompt>"` args.
pub fn build_gemini_cli_args(request: &TurnRequest, formatted_prompt: &str) -> Vec<String> {
    let mut args = vec![
        "--output-format".to_string(),
        "stream-json".to_string(),
    ];

    let model = request.agent.model.trim();
    if !model.is_empty() && model != "default" {
        args.push("--model".to_string());
        args.push(model.to_string());
    }

    args.push("-p".to_string());
    args.push(formatted_prompt.to_string());
    args
}

// ============================================================================
// Pure Gemini CLI `stream-json` Parser (Unit-Tested)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum GeminiCliFrame {
    Init {
        session_id: String,
        model: Option<String>,
    },
    Message {
        role: String,
        content: String,
        is_delta: bool,
    },
    ToolUse {
        tool_id: String,
        tool_name: String,
        parameters: JsonValue,
    },
    ToolResult {
        tool_id: String,
        output: String,
        is_error: bool,
    },
    Error {
        message: String,
        is_rate_limit: bool,
    },
    Result {
        status: String,
        response: Option<String>,
        error: Option<String>,
        usage: Option<UsageInfo>,
    },
    Unknown(String),
}

pub fn parse_gemini_cli_version(stdout: &str) -> Option<String> {
    let first = stdout.lines().find(|l| !l.trim().is_empty())?.trim();
    let token = first.split_whitespace().last().unwrap_or(first);
    Some(token.trim_start_matches('v').to_string())
}

/// Parses a single NDJSON line emitted by `gemini --output-format stream-json`.
pub fn parse_gemini_cli_line(line: &str) -> Result<Option<GeminiCliFrame>, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let val: JsonValue = serde_json::from_str(trimmed)
        .map_err(|e| format!("Invalid gemini stream-json line: {}", e))?;

    let frame_type = val
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    let frame = match frame_type {
        "init" => GeminiCliFrame::Init {
            session_id: val
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            model: val.get("model").and_then(|v| v.as_str()).map(String::from),
        },
        "message" => GeminiCliFrame::Message {
            role: val
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("assistant")
                .to_string(),
            content: val
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            is_delta: val.get("delta").and_then(|v| v.as_bool()).unwrap_or(false),
        },
        "tool_use" => GeminiCliFrame::ToolUse {
            tool_id: val
                .get("tool_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            tool_name: val
                .get("tool_name")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string(),
            parameters: val
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({})),
        },
        "tool_result" => {
            let status = val.get("status").and_then(|v| v.as_str()).unwrap_or("success");
            let is_error = status.eq_ignore_ascii_case("error")
                || status.eq_ignore_ascii_case("failed");
            let output = val
                .get("output")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            GeminiCliFrame::ToolResult {
                tool_id: val
                    .get("tool_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                output,
                is_error,
            }
        }
        "error" => {
            let message = val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Gemini CLI error")
                .to_string();
            let is_rate_limit = looks_like_gemini_rate_limit(&message);
            GeminiCliFrame::Error {
                message,
                is_rate_limit,
            }
        }
        "result" => {
            let status = val
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("success")
                .to_string();
            let response = val
                .get("response")
                .and_then(|v| v.as_str())
                .map(String::from);
            let error = val.get("error").and_then(|e| {
                e.as_str()
                    .map(String::from)
                    .or_else(|| e.get("message").and_then(|m| m.as_str()).map(String::from))
            });
            let usage = val.get("stats").and_then(|s| {
                if !s.is_object() {
                    return None;
                }
                Some(UsageInfo {
                    input_tokens: s.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                    output_tokens: s.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                    cache_read_tokens: s.get("cached").and_then(|v| v.as_u64()),
                    cache_write_tokens: None,
                    cost_usd: None,
                    duration_ms: s.get("duration_ms").and_then(|v| v.as_u64()),
                })
            });
            GeminiCliFrame::Result {
                status,
                response,
                error,
                usage,
            }
        }
        other => GeminiCliFrame::Unknown(other.to_string()),
    };

    Ok(Some(frame))
}

pub fn looks_like_gemini_rate_limit(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("quota")
        || lower.contains("resource_exhausted")
        || lower.contains("too many requests")
}

// ============================================================================
// GeminiCliAdapter Implementation
// ============================================================================

struct ActiveRun {
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

struct DoneGuard {
    done_tx: watch::Sender<bool>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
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
        let _ = self.done_tx.send(true);
    }
}

#[derive(Debug, Clone, Default)]
struct CachedRateLimit {
    message: Option<String>,
    recorded_at: Option<DateTime<Utc>>,
}

impl CachedRateLimit {
    fn is_active(&self) -> bool {
        self.message.is_some()
            && self
                .recorded_at
                .map(|t| Utc::now().signed_duration_since(t).num_seconds() < 300)
                .unwrap_or(false)
    }
}

pub struct GeminiCliAdapter {
    binary_override: Option<PathBuf>,
    secret_store: Arc<dyn SecretStore>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    rate_limit: Arc<RwLock<CachedRateLimit>>,
}

impl GeminiCliAdapter {
    pub fn new(secret_store: Arc<dyn SecretStore>) -> Self {
        Self {
            binary_override: None,
            secret_store,
            active_runs: Arc::new(Mutex::new(HashMap::new())),
            rate_limit: Arc::new(RwLock::new(CachedRateLimit::default())),
        }
    }

    pub fn with_binary(path: PathBuf, secret_store: Arc<dyn SecretStore>) -> Self {
        Self {
            binary_override: Some(path),
            ..Self::new(secret_store)
        }
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(ref p) = self.binary_override {
            if is_executable_file(p) {
                return Some(p.clone());
            }
            return None;
        }
        find_gemini_binary()
    }

    /// Resolves `GEMINI_API_KEY` from process env or OS Keychain (NEVER reads `~/.gemini` OAuth files!).
    /// Runs OS Keychain lookups via `spawn_blocking` and propagates Keychain errors cleanly.
    async fn resolve_gemini_api_key(&self) -> Result<Option<String>, String> {
        if let Ok(env_key) = std::env::var("GEMINI_API_KEY") {
            let trimmed = env_key.trim();
            if !trimmed.is_empty() {
                return Ok(Some(trimmed.to_string()));
            }
        }
        get_api_key_async(Arc::clone(&self.secret_store), ApiKeyProvider::GoogleAiStudio).await
    }
}

#[async_trait]
impl BackendAdapter for GeminiCliAdapter {
    fn kind(&self) -> BackendKind {
        BackendKind::GeminiCli
    }

    fn display_name(&self) -> &'static str {
        "Gemini CLI"
    }

    async fn detect_status(&self) -> BackendStatus {
        let Some(binary) = self.resolve_binary() else {
            return BackendStatus {
                backend: BackendKind::GeminiCli,
                display_name: self.display_name().to_string(),
                installed: false,
                binary_path: None,
                version: None,
                authenticated: false,
                auth_account_label: None,
                rate_limited: false,
                rate_limit_reset_at: None,
                rate_limit_message: None,
                install_command: GEMINI_CLI_INSTALL_COMMAND.to_string(),
                docs_url: GEMINI_CLI_DOCS_URL.to_string(),
                error: Some(
                    "Gemini CLI (`gemini`) was not found on PATH. Install via npm or configure GEMINI_API_KEY.".to_string(),
                ),
            };
        };

        let version = match run_short_cli_command(&binary, &["--version"]).await {
            Ok((Some(0), stdout, _)) => parse_gemini_cli_version(&stdout),
            _ => None,
        };

        let (has_key, key_err) = match self.resolve_gemini_api_key().await {
            Ok(opt) => (opt.is_some(), None),
            Err(e) => (
                false,
                Some(format!("Failed to read GEMINI_API_KEY from OS Keychain: {}", e)),
            ),
        };
        let rl = self.rate_limit.read().await.clone();
        let rate_limited = rl.is_active();

        BackendStatus {
            backend: BackendKind::GeminiCli,
            display_name: self.display_name().to_string(),
            installed: true,
            binary_path: Some(binary.to_string_lossy().to_string()),
            version,
            authenticated: has_key,
            auth_account_label: if has_key {
                Some("GEMINI_API_KEY".to_string())
            } else {
                None
            },
            rate_limited,
            rate_limit_reset_at: None,
            rate_limit_message: if rate_limited { rl.message } else { None },
            install_command: GEMINI_CLI_INSTALL_COMMAND.to_string(),
            docs_url: GEMINI_CLI_DOCS_URL.to_string(),
            error: if let Some(err) = key_err {
                Some(err)
            } else if !has_key {
                Some("Set GEMINI_API_KEY or store a Google AI Studio key in Settings -> API Keys.".to_string())
            } else {
                None
            },
        }
    }

    async fn list_models(&self) -> Vec<String> {
        DEFAULT_GEMINI_CLI_MODELS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    async fn start_turn(
        &self,
        request: TurnRequest,
        event_tx: mpsc::UnboundedSender<StreamEvent>,
        _compliance_check: ComplianceCheckFn,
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
                "Gemini CLI (`gemini`) not found. Install via: {} ({})",
                GEMINI_CLI_INSTALL_COMMAND, GEMINI_CLI_DOCS_URL
            ))
        })?;

        let api_key = self
            .resolve_gemini_api_key()
            .await
            .map_err(|e| {
                BackendError::ProtocolError(format!(
                    "Failed to read Google AI Studio API key from OS Keychain: {}",
                    e
                ))
            })?
            .ok_or_else(|| {
                BackendError::ProtocolError(
                    "GEMINI_API_KEY is not configured. Set GEMINI_API_KEY or add a Google AI Studio key in Settings -> API Keys."
                        .to_string(),
                )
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

        let formatted_prompt = format_agy_turn_prompt(
            &request.user_prompt,
            &request.agent.role_prompt,
            true,
            &request.attachments,
        );
        let args = build_gemini_cli_args(&request, &formatted_prompt);

        let mut cmd = Command::new(&binary);
        cmd.args(&args)
            .current_dir(workspace)
            .env("GEMINI_API_KEY", api_key)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.active_runs.lock().await.remove(&thread_id);
                return Err(BackendError::SpawnFailed(format!(
                    "Failed to spawn gemini CLI: {}",
                    e
                )));
            }
        };

        let active_runs = Arc::clone(&self.active_runs);
        let guard_runs = Arc::clone(&self.active_runs);
        let guard_tid = thread_id.clone();
        let rate_limit = Arc::clone(&self.rate_limit);
        let msg_id_clone = message_id.clone();

        tokio::spawn(async move {
            let _done_guard = DoneGuard {
                done_tx,
                active_runs: guard_runs,
                thread_id: guard_tid,
            };
            run_gemini_cli_turn(
                child,
                request,
                msg_id_clone,
                event_tx,
                active_runs,
                rate_limit,
                cancel_rx,
            )
            .await;
        });

        Ok(TurnHandle {
            thread_id,
            agent_id,
            message_id,
            backend: BackendKind::GeminiCli,
        })
    }

    async fn respond_approval(&self, decision: ApprovalDecision) -> Result<(), BackendError> {
        Err(BackendError::ApprovalNotFound(decision.request_id))
    }

    async fn list_pending_approvals(&self, _thread_id: Option<&str>) -> Vec<ToolApprovalRequest> {
        Vec::new()
    }

    async fn cancel_run(&self, thread_id: &str) -> Result<(), BackendError> {
        let run = {
            let runs = self.active_runs.lock().await;
            runs.get(thread_id)
                .map(|r| (r.cancel_tx.clone(), r.done_rx.clone()))
        };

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
        open_login_terminal_for_backend_async(BackendKind::GeminiCli, binary.as_deref())
            .await
            .map_err(BackendError::TerminalLaunchFailed)
    }

    async fn active_run_count(&self) -> usize {
        self.active_runs.lock().await.len()
    }
}

async fn run_gemini_cli_turn(
    mut child: Child,
    request: TurnRequest,
    message_id: String,
    event_tx: mpsc::UnboundedSender<StreamEvent>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    rate_limit: Arc<RwLock<CachedRateLimit>>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let thread_id = request.thread_id.clone();
    let agent = &request.agent;

    let Some(stdout) = child.stdout.take() else {
        terminate_child(&mut child).await;
        active_runs.lock().await.remove(&thread_id);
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

    let mut lines = BufReader::new(stdout).lines();
    let mut cli_session_id = request.resume_session_id.clone();
    let mut accumulated_text = String::new();
    let mut tool_calls: Vec<ToolCallInfo> = Vec::new();
    let mut turn_finished = false;
    let mut cancelled = false;
    let mut timed_out = false;
    let mut saw_rate_limit = false;

    while !cancelled && !turn_finished {
        let idle_sleep = tokio::time::sleep(STREAM_IDLE_TIMEOUT);
        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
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
                        match parse_gemini_cli_line(&line) {
                            Ok(Some(GeminiCliFrame::Init { session_id, .. })) => {
                                if !session_id.is_empty() {
                                    cli_session_id = Some(session_id.clone());
                                    let _ = event_tx.send(StreamEvent::SessionStarted {
                                        thread_id: thread_id.clone(),
                                        agent_id: agent.id.clone(),
                                        cli_session_id: session_id,
                                    });
                                }
                            }
                            Ok(Some(GeminiCliFrame::Message { role, content, .. })) => {
                                if role == "assistant" && !content.is_empty() {
                                    accumulated_text.push_str(&content);
                                    let _ = event_tx.send(StreamEvent::TextDelta {
                                        thread_id: thread_id.clone(),
                                        agent_id: agent.id.clone(),
                                        message_id: message_id.clone(),
                                        delta: content,
                                    });
                                }
                            }
                            Ok(Some(GeminiCliFrame::ToolUse { tool_id, tool_name, parameters })) => {
                                let tc = ToolCallInfo {
                                    id: tool_id,
                                    name: tool_name,
                                    input: parameters,
                                    output: None,
                                    is_error: false,
                                    category: ToolCategory::SideEffect,
                                    approval_status: None,
                                };
                                tool_calls.push(tc.clone());
                                let _ = event_tx.send(StreamEvent::ToolUse {
                                    thread_id: thread_id.clone(),
                                    agent_id: agent.id.clone(),
                                    message_id: message_id.clone(),
                                    tool_call: tc,
                                });
                            }
                            Ok(Some(GeminiCliFrame::ToolResult { tool_id, output, is_error })) => {
                                if let Some(tc) = tool_calls.iter_mut().find(|t| t.id == tool_id) {
                                    tc.output = Some(output.clone());
                                    tc.is_error = is_error;
                                }
                                let _ = event_tx.send(StreamEvent::ToolResult {
                                    thread_id: thread_id.clone(),
                                    agent_id: agent.id.clone(),
                                    message_id: message_id.clone(),
                                    tool_call_id: tool_id,
                                    output,
                                    is_error,
                                });
                            }
                            Ok(Some(GeminiCliFrame::Error { message, is_rate_limit })) => {
                                if is_rate_limit && !saw_rate_limit {
                                    saw_rate_limit = true;
                                    let mut rl = rate_limit.write().await;
                                    rl.message = Some(message.clone());
                                    rl.recorded_at = Some(Utc::now());
                                    let _ = event_tx.send(StreamEvent::RateLimited {
                                        thread_id: thread_id.clone(),
                                        agent_id: agent.id.clone(),
                                        backend: BackendKind::GeminiCli,
                                        reset_at: None,
                                        message: message.clone(),
                                    });
                                }
                                let _ = event_tx.send(StreamEvent::Error {
                                    thread_id: thread_id.clone(),
                                    agent_id: agent.id.clone(),
                                    message,
                                });
                            }
                            Ok(Some(GeminiCliFrame::Result { status, response, error, usage })) => {
                                let is_err = !status.eq_ignore_ascii_case("success") || error.is_some();
                                let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
                                if is_err {
                                    let err_msg = error.unwrap_or_else(|| {
                                        format!("Gemini CLI ended with status {}", status)
                                    });
                                    if looks_like_gemini_rate_limit(&err_msg) && !saw_rate_limit {
                                        saw_rate_limit = true;
                                        let mut rl = rate_limit.write().await;
                                        rl.message = Some(err_msg.clone());
                                        rl.recorded_at = Some(Utc::now());
                                        let _ = event_tx.send(StreamEvent::RateLimited {
                                            thread_id: thread_id.clone(),
                                            agent_id: agent.id.clone(),
                                            backend: BackendKind::GeminiCli,
                                            reset_at: None,
                                            message: err_msg.clone(),
                                        });
                                    }
                                    let _ = event_tx.send(StreamEvent::Error {
                                        thread_id: thread_id.clone(),
                                        agent_id: agent.id.clone(),
                                        message: err_msg.clone(),
                                    });
                                    let content = if accumulated_text.trim().is_empty() {
                                        err_msg
                                    } else {
                                        accumulated_text.clone()
                                    };
                                    let message = Message {
                                        id: message_id.clone(),
                                        thread_id: thread_id.clone(),
                                        role: MessageRole::Assistant,
                                        content,
                                        thinking: None,
                                        agent_id: Some(agent.id.clone()),
                                        agent_name: Some(agent.name.clone()),
                                        backend: Some(BackendKind::GeminiCli),
                                        attachments: Vec::new(),
                                        tool_calls: tool_calls.clone(),
                                        usage: usage.clone(),
                                        is_error: true,
                                        created_at: now,
                                    };
                                    let _ = event_tx.send(StreamEvent::TurnCompleted {
                                        thread_id: thread_id.clone(),
                                        agent_id: agent.id.clone(),
                                        message,
                                        usage,
                                        cli_session_id: cli_session_id.clone(),
                                    });
                                } else {
                                    let content = if accumulated_text.is_empty() {
                                        response.unwrap_or_default()
                                    } else {
                                        accumulated_text.clone()
                                    };
                                    let message = Message {
                                        id: message_id.clone(),
                                        thread_id: thread_id.clone(),
                                        role: MessageRole::Assistant,
                                        content,
                                        thinking: None,
                                        agent_id: Some(agent.id.clone()),
                                        agent_name: Some(agent.name.clone()),
                                        backend: Some(BackendKind::GeminiCli),
                                        attachments: Vec::new(),
                                        tool_calls: tool_calls.clone(),
                                        usage: usage.clone(),
                                        is_error: false,
                                        created_at: now,
                                    };
                                    let _ = event_tx.send(StreamEvent::TurnCompleted {
                                        thread_id: thread_id.clone(),
                                        agent_id: agent.id.clone(),
                                        message,
                                        usage,
                                        cli_session_id: cli_session_id.clone(),
                                    });
                                }
                                turn_finished = true;
                            }
                            Ok(Some(GeminiCliFrame::Unknown(_))) | Ok(None) | Err(_) => {}
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = event_tx.send(StreamEvent::Error {
                            thread_id: thread_id.clone(),
                            agent_id: agent.id.clone(),
                            message: format!("Error reading gemini CLI stdout: {}", e),
                        });
                        break;
                    }
                }
            }
        }
    }

    if cancelled {
        terminate_child(&mut child).await;
        if !accumulated_text.trim().is_empty() || !tool_calls.is_empty() {
            let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            let message = Message {
                id: message_id.clone(),
                thread_id: thread_id.clone(),
                role: MessageRole::Assistant,
                content: accumulated_text,
                thinking: None,
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                backend: Some(BackendKind::GeminiCli),
                attachments: Vec::new(),
                tool_calls,
                usage: None,
                is_error: false,
                created_at: now,
            };
            let _ = event_tx.send(StreamEvent::TurnCompleted {
                thread_id: thread_id.clone(),
                agent_id: agent.id.clone(),
                message,
                usage: None,
                cli_session_id: cli_session_id.clone(),
            });
        }
        let _ = event_tx.send(StreamEvent::TurnStopped {
            thread_id: thread_id.clone(),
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
        if timed_out {
            terminate_child(&mut child).await;
        } else if tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.wait())
            .await
            .is_err()
        {
            terminate_child(&mut child).await;
        }
        let stderr_text = match stderr_handle {
            Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default(),
            None => String::new(),
        };
        if !stderr_text.is_empty() && looks_like_gemini_rate_limit(&stderr_text) && !saw_rate_limit
        {
            {
                let mut rl = rate_limit.write().await;
                rl.message = Some(stderr_text.clone());
                rl.recorded_at = Some(Utc::now());
            }
            let _ = event_tx.send(StreamEvent::RateLimited {
                thread_id: thread_id.clone(),
                agent_id: agent.id.clone(),
                backend: BackendKind::GeminiCli,
                reset_at: None,
                message: stderr_text.clone(),
            });
        }
        let detail = if timed_out {
            format!(
                "Gemini CLI stopped responding for {}s and was terminated. Try sending your request again.",
                STREAM_IDLE_TIMEOUT.as_secs()
            )
        } else if !stderr_text.is_empty() {
            let lower = stderr_text.to_ascii_lowercase();
            if lower.contains("api_key_invalid")
                || lower.contains("invalid api key")
                || lower.contains("unauthorized")
                || lower.contains("permission_denied")
            {
                format!(
                    "Gemini CLI authentication failed: {}. Check your GEMINI_API_KEY or Google AI Studio key in Settings -> API Keys.",
                    stderr_text
                )
            } else {
                format!("Gemini CLI exited unexpectedly: {}", stderr_text)
            }
        } else {
            "Gemini CLI exited before completing the turn".to_string()
        };
        let _ = event_tx.send(StreamEvent::Error {
            thread_id: thread_id.clone(),
            agent_id: agent.id.clone(),
            message: detail.clone(),
        });

        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let content = if accumulated_text.trim().is_empty() {
            detail
        } else {
            format!("{}\n\n[Error: {}]", accumulated_text.trim_end(), detail)
        };
        let message = Message {
            id: message_id,
            thread_id: thread_id.clone(),
            role: MessageRole::Assistant,
            content,
            thinking: None,
            agent_id: Some(agent.id.clone()),
            agent_name: Some(agent.name.clone()),
            backend: Some(BackendKind::GeminiCli),
            attachments: Vec::new(),
            tool_calls,
            usage: None,
            is_error: true,
            created_at: now,
        };
        let _ = event_tx.send(StreamEvent::TurnCompleted {
            thread_id: thread_id.clone(),
            agent_id: agent.id.clone(),
            message,
            usage: None,
            cli_session_id,
        });
    }

    active_runs.lock().await.remove(&thread_id);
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
        .map_err(|_| "gemini CLI command timed out".to_string())?
        .map_err(|e| format!("Failed to invoke gemini CLI: {}", e))?;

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

// ============================================================================
// Unit & Mock-Stream Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::keychain::{set_api_key, MemorySecretStore};
    use crate::backends::permissive_compliance_check;
    use crate::models::{Agent, AgentStatus, AgentToolConfig};

    fn sample_gemini_agent(ws: &str) -> Agent {
        Agent {
            id: "a-gem".into(),
            name: "Gemini CLI".into(),
            avatar: "💎".into(),
            role_prompt: "Be helpful.".into(),
            backend: BackendKind::GeminiCli,
            model: "gemini-2.5-pro".into(),
            workspace_path: ws.into(),
            memory_file_path: format!("{}/AGENTS.md", ws),
            tool_config: AgentToolConfig::default(),
            auto_approve_readonly: true,
            autonomous_mode: false,
            status: AgentStatus::Idle,
            rate_limit_reset_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn parse_gemini_cli_stream_json_frames() {
        let init = r#"{"type":"init","session_id":"gem-1","model":"gemini-2.5-pro"}"#;
        assert!(matches!(
            parse_gemini_cli_line(init).unwrap().unwrap(),
            GeminiCliFrame::Init { session_id, .. } if session_id == "gem-1"
        ));

        let msg = r#"{"type":"message","role":"assistant","content":"Hello ","delta":true}"#;
        assert!(matches!(
            parse_gemini_cli_line(msg).unwrap().unwrap(),
            GeminiCliFrame::Message { content, is_delta: true, .. } if content == "Hello "
        ));

        let res = r#"{"type":"result","status":"success","stats":{"input_tokens":30,"output_tokens":12,"cached":5,"duration_ms":400}}"#;
        match parse_gemini_cli_line(res).unwrap().unwrap() {
            GeminiCliFrame::Result { status, usage, .. } => {
                assert_eq!(status, "success");
                let u = usage.unwrap();
                assert_eq!(u.input_tokens, 30);
                assert_eq!(u.output_tokens, 12);
                assert_eq!(u.cache_read_tokens, Some(5));
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_mock_gemini_cli_injects_keychain_env_and_streams() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "0.9.0"
  exit 0
fi
if [ -z "$GEMINI_API_KEY" ]; then
  printf '%s\n' '{"type":"error","message":"Missing GEMINI_API_KEY"}'
  exit 1
fi
printf '%s\n' '{"type":"init","session_id":"gem-sess-1","model":"gemini-2.5-pro"}'
printf '%s\n' '{"type":"message","role":"assistant","content":"Hello from ","delta":true}'
printf '%s\n' '{"type":"message","role":"assistant","content":"Gemini CLI!","delta":true}'
printf '%s\n' '{"type":"result","status":"success","stats":{"input_tokens":44,"output_tokens":11,"duration_ms":210}}'
"#;
        let bin = tmp.path().join("mock-gemini");
        std::fs::write(&bin, script).unwrap();
        let mut perms = std::fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).unwrap();

        let store = Arc::new(MemorySecretStore::new());
        set_api_key(store.as_ref(), ApiKeyProvider::GoogleAiStudio, "AIzaMockKey123").unwrap();

        let adapter = GeminiCliAdapter::with_binary(bin, store);
        let status = adapter.detect_status().await;
        assert!(status.installed);
        assert!(status.authenticated);
        assert_eq!(status.version.as_deref(), Some("0.9.0"));

        let (tx, mut rx) = mpsc::unbounded_channel();
        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-gem".into(),
                    agent: sample_gemini_agent(&ws.to_string_lossy()),
                    user_prompt: "Say hello".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                permissive_compliance_check(),
            )
            .await
            .unwrap();

        let mut final_msg = None;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(4), rx.recv()).await {
            if let StreamEvent::TurnCompleted {
                message,
                usage,
                cli_session_id,
                ..
            } = ev
            {
                final_msg = Some((message, usage, cli_session_id));
                break;
            }
        }
        let (msg, usage, sid) = final_msg.unwrap();
        assert!(!msg.is_error);
        assert_eq!(msg.content, "Hello from Gemini CLI!");
        assert_eq!(sid.as_deref(), Some("gem-sess-1"));
        assert_eq!(usage.unwrap().input_tokens, 44);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gemini_cli_propagates_keychain_errors_instead_of_swallowing() {
        use std::os::unix::fs::PermissionsExt;

        struct FailingStore;
        impl SecretStore for FailingStore {
            fn get_secret(&self, _service: &str, _account: &str) -> Result<Option<String>, String> {
                Err("Keychain is locked by OS".to_string())
            }
            fn set_secret(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
                Err("locked".to_string())
            }
            fn delete_secret(&self, _: &str, _: &str) -> Result<(), String> {
                Err("locked".to_string())
            }
        }

        // Only run the assertion when GEMINI_API_KEY env var is not overriding Keychain
        if std::env::var("GEMINI_API_KEY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
        {
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let bin = tmp.path().join("mock-gemini-kc");
        std::fs::write(&bin, "#!/bin/sh\necho 0.9.0\n").unwrap();
        let mut perms = std::fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).unwrap();

        let adapter = GeminiCliAdapter::with_binary(bin, Arc::new(FailingStore));
        let status = adapter.detect_status().await;
        assert!(
            status
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Keychain is locked by OS"),
            "detect_status should surface Keychain error, got: {:?}",
            status.error
        );

        let (tx, _rx) = mpsc::unbounded_channel();
        let err = adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-gem-kc-err".into(),
                    agent: sample_gemini_agent(&ws.to_string_lossy()),
                    user_prompt: "hi".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                permissive_compliance_check(),
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("Keychain is locked by OS"),
            "start_turn must propagate Keychain error, got: {}",
            err
        );
    }
}
