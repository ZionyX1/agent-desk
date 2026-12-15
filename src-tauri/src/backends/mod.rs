//! Backend adapter trait, manager, and registry for local official CLIs
//! and optional user-configured API-key access.
//!
//! All model access in AgentDesk flows through a [`BackendAdapter`]:
//! - [`claude::ClaudeCodeAdapter`] (official `claude` CLI)
//! - [`agy::AgyAdapter`] (official `agy` CLI via ACP + headless fallback)
//! - [`gemini_cli::GeminiCliAdapter`] (official `gemini` CLI via `GEMINI_API_KEY`)
//! - [`api_key::ApiKeyAdapter`] (optional direct API-key adapter, OFF by default)

pub mod agy;
pub mod agy_parser;
pub mod api_key;
pub mod claude;
pub mod claude_parser;
pub mod gemini_cli;
pub mod keychain;
pub mod mcp_cli;
pub mod terminal_login;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};

use crate::backends::agy::AgyAdapter;
use crate::backends::api_key::ApiKeyAdapter;
use crate::backends::claude::ClaudeCodeAdapter;
use crate::backends::gemini_cli::GeminiCliAdapter;
use crate::backends::keychain::{OsSecretStore, SecretStore};
use crate::models::{
    Agent, ApprovalDecision, BackendKind, BackendQuota, BackendStatus, MessageAttachment,
    StreamEvent, ToolApprovalRequest,
};

/// Callback checking whether a tool invocation's inputs comply with workspace
/// containment and credential/OAuth path deny-list rules.
///
/// Arguments: `(workspace_root, tool_name, tool_input)`.
/// Returns `Ok(())` when compliant, or `Err(reason)` when blocked by compliance.
pub type ComplianceCheckFn =
    Arc<dyn Fn(&Path, &str, &JsonValue) -> Result<(), String> + Send + Sync>;

/// Permissive compliance check callback intended ONLY for isolated unit tests
/// that do not supply a real compliance guard. Production wiring must pass
/// `crate::compliance::check_tool_input_compliance`.
pub fn permissive_compliance_check() -> ComplianceCheckFn {
    Arc::new(|_workspace: &Path, _tool_name: &str, _input: &JsonValue| Ok(()))
}

/// Parameters for starting a streaming turn on a backend adapter.
#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub thread_id: String,
    pub agent: Agent,
    pub user_prompt: String,
    pub attachments: Vec<MessageAttachment>,
    /// Existing CLI session ID to resume (e.g. `--resume <id>`), if any.
    pub resume_session_id: Option<String>,
    /// When `true` alongside `resume_session_id`, forks the CLI session (`--fork-session`).
    pub fork_session: bool,
    /// Optional pre-generated message ID for the assistant turn; if `None`, adapter generates a UUID.
    pub assistant_message_id: Option<String>,
}

/// Handle returned immediately after a streaming turn child process has been spawned.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnHandle {
    pub thread_id: String,
    pub agent_id: String,
    pub message_id: String,
    pub backend: BackendKind,
}

/// Returns a human-readable display name for a [`BackendKind`].
pub fn backend_display_name(kind: BackendKind) -> &'static str {
    match kind {
        BackendKind::ClaudeCode => "Claude Code",
        BackendKind::Agy => "Antigravity CLI (agy)",
        BackendKind::GeminiCli => "Gemini CLI",
        BackendKind::ApiKey => "Direct API Key",
    }
}

static STREAM_IDLE_TIMEOUT_SECS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(crate::models::DEFAULT_STREAM_IDLE_TIMEOUT_SECS as u64);

/// How long a running CLI turn may stay silent before it is treated as hung (Settings).
pub fn stream_idle_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(
        STREAM_IDLE_TIMEOUT_SECS.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// Updates the idle watchdog used by every adapter (clamped to 60..=3600 seconds).
pub fn set_stream_idle_timeout_secs(secs: u32) {
    STREAM_IDLE_TIMEOUT_SECS.store(
        u64::from(secs.clamp(60, 3600)),
        std::sync::atomic::Ordering::Relaxed,
    );
}

static AUTOMATED_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// App-wide Automated mode (Settings): treats every agent as autonomous in the Approval Gate.
pub fn automated_mode() -> bool {
    AUTOMATED_MODE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_automated_mode(on: bool) {
    AUTOMATED_MODE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Terminates the whole process tree rooted at `pid` on Windows.
///
/// `Child::kill` only ends the direct child. On Windows the CLIs are often launched through
/// wrappers (`claude.cmd`, `agy.cmd`) that start `node` plus MCP server children (for example the
/// Roblox Studio MCP bridge); killing only the wrapper leaves those running and holding files
/// in the task worktree. `taskkill /T /F` ends the whole tree. No-op on other platforms, where
/// the adapters already send SIGTERM before `kill`.
pub fn kill_process_tree(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = pid;
    }
}

/// Formats an optional process exit code cleanly for user-facing error messages.
pub fn format_exit_code(code: Option<i32>) -> String {
    match code {
        Some(c) => format!("exit code {}", c),
        None => "terminated by signal".to_string(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("Backend `{}` is not registered or not yet enabled", backend_display_name(*.0))]
    UnsupportedBackend(BackendKind),
    #[error("CLI binary not found: {0}")]
    BinaryNotFound(String),
    #[error("Failed to spawn CLI process: {0}")]
    SpawnFailed(String),
    #[error("Protocol / I/O error: {0}")]
    ProtocolError(String),
    #[error("Thread `{0}` already has an active run")]
    AlreadyRunning(String),
    #[error("Approval request `{0}` not found or already resolved")]
    ApprovalNotFound(String),
    #[error("Invalid workspace path: {0}")]
    InvalidWorkspace(String),
    #[error("Failed to launch login terminal: {0}")]
    TerminalLaunchFailed(String),
}

impl From<BackendError> for String {
    fn from(err: BackendError) -> Self {
        err.to_string()
    }
}

/// Async trait implemented by every CLI / optional model backend adapter.
#[async_trait]
pub trait BackendAdapter: Send + Sync {
    /// Backend identifier.
    fn kind(&self) -> BackendKind;

    /// Plain descriptive name (e.g. `"Claude Code"`).
    fn display_name(&self) -> &'static str;

    /// Detects CLI installation, version, authentication status, and rate-limit state.
    /// Never reads credential/token files directly.
    async fn detect_status(&self) -> BackendStatus;

    /// Spawns a streaming turn and emits typed [`StreamEvent`]s to `event_tx`.
    async fn start_turn(
        &self,
        request: TurnRequest,
        event_tx: mpsc::UnboundedSender<StreamEvent>,
        compliance_check: ComplianceCheckFn,
    ) -> Result<TurnHandle, BackendError>;

    /// Delivers the user's Approve or Deny decision for a pending tool approval request.
    async fn respond_approval(&self, decision: ApprovalDecision) -> Result<(), BackendError>;

    /// Returns currently pending approval requests (optionally filtered by `thread_id`).
    async fn list_pending_approvals(&self, thread_id: Option<&str>) -> Vec<ToolApprovalRequest>;

    /// Cleanly stops an active turn for `thread_id` (closes stdin, terminates child process,
    /// clears pending approvals). No-op if the thread is not running.
    async fn cancel_run(&self, thread_id: &str) -> Result<(), BackendError>;

    /// Terminates all active child processes owned by this adapter (called on app quit).
    async fn cancel_all(&self);

    /// Opens a visible native OS terminal running the CLI's own interactive login flow.
    async fn open_login_terminal(&self) -> Result<(), BackendError>;

    /// Returns live quota summary for this backend if supported and authenticated.
    async fn get_quota(&self) -> Option<BackendQuota> {
        None
    }

    /// Returns selectable model IDs / aliases for this backend.
    async fn list_models(&self) -> Vec<String> {
        Vec::new()
    }

    /// Returns the number of currently active child sessions on this adapter.
    async fn active_run_count(&self) -> usize {
        0
    }
}

/// Central registry & coordinator over all configured [`BackendAdapter`]s.
pub struct BackendManager {
    adapters: HashMap<BackendKind, Arc<dyn BackendAdapter>>,
    compliance_check: ComplianceCheckFn,
    secret_store: Arc<dyn SecretStore>,
    api_key_adapter: Arc<ApiKeyAdapter>,
    thread_backends: RwLock<HashMap<String, BackendKind>>,
}

impl BackendManager {
    /// Creates a `BackendManager` pre-populated with all adapters (`ClaudeCodeAdapter`,
    /// `AgyAdapter`, `GeminiCliAdapter`, and `ApiKeyAdapter` OFF by default) using the
    /// native OS Keychain ([`OsSecretStore`]).
    pub fn new(compliance_check: ComplianceCheckFn) -> Self {
        Self::with_secret_store(compliance_check, Arc::new(OsSecretStore::new()))
    }

    /// Creates a `BackendManager` with an explicit [`SecretStore`] (useful for tests).
    pub fn with_secret_store(
        compliance_check: ComplianceCheckFn,
        secret_store: Arc<dyn SecretStore>,
    ) -> Self {
        let api_key_adapter = Arc::new(ApiKeyAdapter::new(Arc::clone(&secret_store)));
        let gemini_cli_adapter = Arc::new(GeminiCliAdapter::new(Arc::clone(&secret_store)));

        let mut manager = Self {
            adapters: HashMap::new(),
            compliance_check,
            secret_store,
            api_key_adapter: Arc::clone(&api_key_adapter),
            thread_backends: RwLock::new(HashMap::new()),
        };
        manager.register_adapter(Arc::new(ClaudeCodeAdapter::new()));
        manager.register_adapter(Arc::new(AgyAdapter::new()));
        manager.register_adapter(gemini_cli_adapter);
        manager.register_adapter(api_key_adapter);
        manager
    }

    /// Creates an empty manager (no pre-registered adapters) for custom registries or tests.
    pub fn empty(compliance_check: ComplianceCheckFn) -> Self {
        let secret_store: Arc<dyn SecretStore> = Arc::new(OsSecretStore::new());
        let api_key_adapter = Arc::new(ApiKeyAdapter::new(Arc::clone(&secret_store)));
        Self {
            adapters: HashMap::new(),
            compliance_check,
            secret_store,
            api_key_adapter,
            thread_backends: RwLock::new(HashMap::new()),
        }
    }

    /// Returns the shared OS Keychain [`SecretStore`].
    pub fn secret_store(&self) -> Arc<dyn SecretStore> {
        Arc::clone(&self.secret_store)
    }

    /// Enables or disables the optional direct API-key adapter (synced from `AppSettings`).
    pub fn set_api_key_adapter_enabled(&self, enabled: bool) {
        self.api_key_adapter.set_enabled(enabled);
    }

    /// Returns whether the optional direct API-key adapter is currently enabled.
    pub fn is_api_key_adapter_enabled(&self) -> bool {
        self.api_key_adapter.is_enabled()
    }

    /// Registers (or replaces) an adapter for its [`BackendKind`].
    /// M2 (`agy`) and M3 (`gemini_cli`, `api_key`) adapters register here without trait changes.
    pub fn register_adapter(&mut self, adapter: Arc<dyn BackendAdapter>) {
        self.adapters.insert(adapter.kind(), adapter);
    }

    /// Returns the registered adapter for `kind`, if present.
    pub fn adapter(&self, kind: BackendKind) -> Option<Arc<dyn BackendAdapter>> {
        self.adapters.get(&kind).cloned()
    }

    /// Returns all currently registered backend kinds.
    pub fn registered_kinds(&self) -> Vec<BackendKind> {
        self.adapters.keys().copied().collect()
    }

    /// Detects live status for a single backend (returning an informative unregistered
    /// status placeholder for future M2/M3 adapters not yet registered).
    pub async fn detect_status(&self, kind: BackendKind) -> BackendStatus {
        if let Some(adapter) = self.adapters.get(&kind) {
            return adapter.detect_status().await;
        }
        placeholder_status(kind)
    }

    /// Detects live status for all known backends in deterministic display order.
    pub async fn detect_all_statuses(&self) -> Vec<BackendStatus> {
        let order = [
            BackendKind::ClaudeCode,
            BackendKind::Agy,
            BackendKind::GeminiCli,
            BackendKind::ApiKey,
        ];
        let mut statuses = Vec::with_capacity(order.len());
        for kind in order {
            statuses.push(self.detect_status(kind).await);
        }
        statuses
    }

    /// Starts a streaming turn on the adapter matching `request.agent.backend`.
    pub async fn start_turn(
        &self,
        request: TurnRequest,
        event_tx: mpsc::UnboundedSender<StreamEvent>,
    ) -> Result<TurnHandle, BackendError> {
        let kind = request.agent.backend;
        let adapter = self
            .adapters
            .get(&kind)
            .cloned()
            .ok_or(BackendError::UnsupportedBackend(kind))?;

        let thread_id = request.thread_id.clone();
        let handle = adapter
            .start_turn(request, event_tx, Arc::clone(&self.compliance_check))
            .await?;

        self.thread_backends.write().await.insert(thread_id, kind);
        Ok(handle)
    }

    /// Delivers an Approve / Deny decision to the adapter holding `decision.request_id`.
    pub async fn respond_approval(&self, decision: ApprovalDecision) -> Result<(), BackendError> {
        // Fast path: check recorded backend for this thread first.
        let preferred_kind = {
            let map = self.thread_backends.read().await;
            map.get(&decision.thread_id).copied()
        };

        if let Some(kind) = preferred_kind {
            if let Some(adapter) = self.adapters.get(&kind) {
                match adapter.respond_approval(decision.clone()).await {
                    Ok(()) => return Ok(()),
                    Err(BackendError::ApprovalNotFound(_)) => {}
                    Err(e) => return Err(e),
                }
            }
        }

        // Fallback: scan remaining registered adapters.
        for (&kind, adapter) in &self.adapters {
            if Some(kind) == preferred_kind {
                continue;
            }
            match adapter.respond_approval(decision.clone()).await {
                Ok(()) => return Ok(()),
                Err(BackendError::ApprovalNotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }

        Err(BackendError::ApprovalNotFound(decision.request_id))
    }

    /// Lists all pending tool approvals across registered adapters (optionally filtered by thread).
    pub async fn list_pending_approvals(
        &self,
        thread_id: Option<&str>,
    ) -> Vec<ToolApprovalRequest> {
        let mut out = Vec::new();
        for adapter in self.adapters.values() {
            out.extend(adapter.list_pending_approvals(thread_id).await);
        }
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        out
    }

    /// Cancels an active turn on `thread_id`.
    ///
    /// Fans out `cancel_run` to all registered adapters (fast no-op when inactive)
    /// so backend switches on a shared channel can never miss the currently active adapter.
    pub async fn cancel_run(&self, thread_id: &str) -> Result<(), BackendError> {
        self.thread_backends.write().await.remove(thread_id);

        let mut join_set = tokio::task::JoinSet::new();
        for adapter in self.adapters.values() {
            let adapter = Arc::clone(adapter);
            let tid = thread_id.to_string();
            join_set.spawn(async move { adapter.cancel_run(&tid).await });
        }

        let mut first_err: Option<BackendError> = None;
        while let Some(res) = join_set.join_next().await {
            if let Ok(Err(err)) = res {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Terminates all running child CLI processes across all adapters (called on app quit).
    pub async fn cancel_all(&self) {
        self.thread_backends.write().await.clear();
        for adapter in self.adapters.values() {
            adapter.cancel_all().await;
        }
    }

    /// Opens the native OS login terminal for `kind`.
    pub async fn open_login_terminal(&self, kind: BackendKind) -> Result<(), BackendError> {
        if let Some(adapter) = self.adapters.get(&kind) {
            return adapter.open_login_terminal().await;
        }
        // Fallback to direct terminal launcher for known CLI kinds even before full adapter wiring.
        terminal_login::open_login_terminal_for_backend_async(kind, None)
            .await
            .map_err(BackendError::TerminalLaunchFailed)
    }

    /// Returns live quota summaries across all registered backends that expose quota data.
    pub async fn get_all_quotas(&self) -> Vec<BackendQuota> {
        let order = [
            BackendKind::ClaudeCode,
            BackendKind::Agy,
            BackendKind::GeminiCli,
            BackendKind::ApiKey,
        ];
        let mut out = Vec::new();
        for kind in order {
            if let Some(adapter) = self.adapters.get(&kind) {
                if let Some(quota) = adapter.get_quota().await {
                    out.push(quota);
                }
            }
        }
        out
    }

    /// Returns available model IDs / aliases for `kind`.
    pub async fn list_models(&self, kind: BackendKind) -> Vec<String> {
        if let Some(adapter) = self.adapters.get(&kind) {
            return adapter.list_models().await;
        }
        Vec::new()
    }

    /// Total number of currently running child CLI sessions across all registered adapters.
    pub async fn active_run_count(&self) -> usize {
        let mut total = 0;
        for adapter in self.adapters.values() {
            total += adapter.active_run_count().await;
        }
        total
    }
}

fn placeholder_status(kind: BackendKind) -> BackendStatus {
    match kind {
        BackendKind::ClaudeCode => BackendStatus {
            backend: kind,
            display_name: "Claude Code".to_string(),
            installed: false,
            binary_path: None,
            version: None,
            authenticated: false,
            auth_account_label: None,
            rate_limited: false,
            rate_limit_reset_at: None,
            rate_limit_message: None,
            install_command: claude::official_install_command().to_string(),
            docs_url: claude::CLAUDE_DOCS_URL.to_string(),
            error: Some("Claude Code adapter is not registered".to_string()),
        },
        BackendKind::Agy => BackendStatus {
            backend: kind,
            display_name: "Antigravity CLI (agy)".to_string(),
            installed: false,
            binary_path: None,
            version: None,
            authenticated: false,
            auth_account_label: None,
            rate_limited: false,
            rate_limit_reset_at: None,
            rate_limit_message: None,
            install_command: "Install Antigravity CLI (agy) from official docs".to_string(),
            docs_url: "https://antigravity.google".to_string(),
            error: Some("Coming in Milestone 2".to_string()),
        },
        BackendKind::GeminiCli => BackendStatus {
            backend: kind,
            display_name: "Gemini CLI".to_string(),
            installed: false,
            binary_path: None,
            version: None,
            authenticated: false,
            auth_account_label: None,
            rate_limited: false,
            rate_limit_reset_at: None,
            rate_limit_message: None,
            install_command: "npm install -g @google/gemini-cli".to_string(),
            docs_url: "https://github.com/google-gemini/gemini-cli".to_string(),
            error: Some("Coming in Milestone 3".to_string()),
        },
        BackendKind::ApiKey => BackendStatus {
            backend: kind,
            display_name: "Direct API Key (Optional)".to_string(),
            installed: false,
            binary_path: None,
            version: None,
            authenticated: false,
            auth_account_label: None,
            rate_limited: false,
            rate_limit_reset_at: None,
            rate_limit_message: None,
            install_command: "Configure your API key in Settings".to_string(),
            docs_url: "https://console.anthropic.com".to_string(),
            error: Some("Optional adapter (off by default; coming in Milestone 3)".to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::keychain::MemorySecretStore;

    #[tokio::test]
    async fn backend_manager_registers_all_four_adapters_and_api_key_is_off_by_default() {
        let manager = BackendManager::with_secret_store(
            permissive_compliance_check(),
            Arc::new(MemorySecretStore::new()),
        );
        assert!(manager.adapter(BackendKind::ClaudeCode).is_some());
        assert!(manager.adapter(BackendKind::Agy).is_some());
        assert!(manager.adapter(BackendKind::GeminiCli).is_some());
        assert!(manager.adapter(BackendKind::ApiKey).is_some());

        assert!(!manager.is_api_key_adapter_enabled());
        manager.set_api_key_adapter_enabled(true);
        assert!(manager.is_api_key_adapter_enabled());

        let claude_models = manager.list_models(BackendKind::ClaudeCode).await;
        assert!(claude_models.contains(&"sonnet".to_string()));
        assert!(claude_models.contains(&"opus".to_string()));

        let api_models = manager.list_models(BackendKind::ApiKey).await;
        assert!(api_models.iter().any(|m| m.starts_with("claude-")));
        assert!(api_models.iter().any(|m| m.starts_with("gemini-")));
    }

    #[tokio::test]
    async fn backend_manager_empty_rejects_unregistered_backend_turn() {
        let manager = BackendManager::empty(permissive_compliance_check());
        let (tx, _rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            thread_id: "t-unreg".into(),
            agent: Agent {
                id: "a1".into(),
                name: "Gemini".into(),
                avatar: "⚡".into(),
                role_prompt: String::new(),
                backend: BackendKind::GeminiCli,
                model: String::new(),
                workspace_path: "/tmp".into(),
                memory_file_path: "/tmp/AGENTS.md".into(),
                tool_config: Default::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
                status: Default::default(),
                rate_limit_reset_at: None,
                created_at: String::new(),
                updated_at: String::new(),
            },
            user_prompt: "hi".into(),
            attachments: vec![],
            resume_session_id: None,
            fork_session: false,
            assistant_message_id: None,
        };

        let err = manager.start_turn(req, tx).await.unwrap_err();
        assert!(matches!(
            err,
            BackendError::UnsupportedBackend(BackendKind::GeminiCli)
        ));
        assert!(err.to_string().contains("Gemini CLI"));
        assert!(!err.to_string().contains("GeminiCli"));
    }

    #[tokio::test]
    async fn backend_manager_cancel_run_fans_out_to_all_registered_adapters() {
        use tokio::sync::Mutex as TokioMutex;

        struct SpyAdapter {
            kind: BackendKind,
            cancelled_threads: Arc<TokioMutex<Vec<String>>>,
        }

        #[async_trait]
        impl BackendAdapter for SpyAdapter {
            fn kind(&self) -> BackendKind {
                self.kind
            }
            fn display_name(&self) -> &'static str {
                "Spy"
            }
            async fn detect_status(&self) -> BackendStatus {
                placeholder_status(self.kind)
            }
            async fn start_turn(
                &self,
                request: TurnRequest,
                _event_tx: mpsc::UnboundedSender<StreamEvent>,
                _compliance_check: ComplianceCheckFn,
            ) -> Result<TurnHandle, BackendError> {
                Ok(TurnHandle {
                    thread_id: request.thread_id,
                    agent_id: request.agent.id,
                    message_id: "m1".into(),
                    backend: self.kind,
                })
            }
            async fn respond_approval(
                &self,
                decision: ApprovalDecision,
            ) -> Result<(), BackendError> {
                Err(BackendError::ApprovalNotFound(decision.request_id))
            }
            async fn list_pending_approvals(
                &self,
                _thread_id: Option<&str>,
            ) -> Vec<ToolApprovalRequest> {
                Vec::new()
            }
            async fn cancel_run(&self, thread_id: &str) -> Result<(), BackendError> {
                self.cancelled_threads.lock().await.push(thread_id.to_string());
                Ok(())
            }
            async fn cancel_all(&self) {}
            async fn open_login_terminal(&self) -> Result<(), BackendError> {
                Ok(())
            }
        }

        let claude_cancelled = Arc::new(TokioMutex::new(Vec::new()));
        let agy_cancelled = Arc::new(TokioMutex::new(Vec::new()));

        let mut manager = BackendManager::empty(permissive_compliance_check());
        manager.register_adapter(Arc::new(SpyAdapter {
            kind: BackendKind::ClaudeCode,
            cancelled_threads: Arc::clone(&claude_cancelled),
        }));
        manager.register_adapter(Arc::new(SpyAdapter {
            kind: BackendKind::Agy,
            cancelled_threads: Arc::clone(&agy_cancelled),
        }));

        // Simulate stale `thread_backends` pointing to ClaudeCode while Agy is actually running on `t-shared`
        manager
            .thread_backends
            .write()
            .await
            .insert("t-shared".to_string(), BackendKind::ClaudeCode);

        manager.cancel_run("t-shared").await.unwrap();

        assert_eq!(*claude_cancelled.lock().await, vec!["t-shared".to_string()]);
        assert_eq!(
            *agy_cancelled.lock().await,
            vec!["t-shared".to_string()],
            "cancel_run must fan out to all adapters even when thread_backends points to another backend"
        );
    }
}
