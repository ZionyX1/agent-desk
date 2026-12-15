use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

// ============================================================================
// Canonical Tauri Event & Command Constants
// ============================================================================

pub const EVENT_STREAM: &str = "agentdesk://stream-event";
pub const EVENT_BACKEND_STATUS: &str = "agentdesk://backend-status";
pub const EVENT_AGENT_STATUS: &str = "agentdesk://agent-status";
pub const EVENT_ACTIVITY_LOGGED: &str = "agentdesk://activity-logged";
pub const EVENT_COMPLIANCE_UPDATED: &str = "agentdesk://compliance-updated";
pub const EVENT_INBOX_UPDATED: &str = "agentdesk://inbox-updated";
pub const EVENT_SCHEDULES_UPDATED: &str = "agentdesk://schedules-updated";
pub const EVENT_PROJECTS_UPDATED: &str = "agentdesk://projects-updated";
/// Full agent list, emitted when agents are created outside the window (MCP).
pub const EVENT_AGENTS_UPDATED: &str = "agentdesk://agents-updated";

// ============================================================================
// Core Enums (serialized as snake_case strings across IPC & SQLite)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    ClaudeCode,
    Agy,
    GeminiCli,
    ApiKey,
}

impl BackendKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            BackendKind::ClaudeCode => "claude_code",
            BackendKind::Agy => "agy",
            BackendKind::GeminiCli => "gemini_cli",
            BackendKind::ApiKey => "api_key",
        }
    }

    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s {
            "claude_code" => Some(BackendKind::ClaudeCode),
            "agy" => Some(BackendKind::Agy),
            "gemini_cli" => Some(BackendKind::GeminiCli),
            "api_key" => Some(BackendKind::ApiKey),
            _ => None,
        }
    }

    /// Native workspace memory notes file name for each backend per DESIGN.md §2.8.
    pub fn native_memory_filename(&self) -> &'static str {
        match self {
            BackendKind::ClaudeCode => "CLAUDE.md",
            BackendKind::Agy | BackendKind::GeminiCli | BackendKind::ApiKey => "AGENTS.md",
        }
    }

    pub fn resolve_memory_path(&self, workspace_path: &str) -> PathBuf {
        Path::new(workspace_path).join(self.native_memory_filename())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Locale {
    En,
    Th,
}

impl Default for Locale {
    fn default() -> Self {
        Locale::En
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        ThemeMode::Dark
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Idle,
    Running,
    WaitingApproval,
    RateLimited,
    Error,
}

impl Default for AgentStatus {
    fn default() -> Self {
        AgentStatus::Idle
    }
}

impl AgentStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentStatus::Idle => "idle",
            AgentStatus::Running => "running",
            AgentStatus::WaitingApproval => "waiting_approval",
            AgentStatus::RateLimited => "rate_limited",
            AgentStatus::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadKind {
    Direct,
    Channel,
}

impl Default for ThreadKind {
    fn default() -> Self {
        ThreadKind::Direct
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    ReadOnly,
    SideEffect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    AutoApproved,
    ComplianceBlocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecisionKind {
    Approve,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Prompt,
    Response,
    ToolCall,
    ToolResult,
    Approval,
    RateLimit,
    Error,
    System,
    Schedule,
}

impl ActivityKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActivityKind::Prompt => "prompt",
            ActivityKind::Response => "response",
            ActivityKind::ToolCall => "tool_call",
            ActivityKind::ToolResult => "tool_result",
            ActivityKind::Approval => "approval",
            ActivityKind::RateLimit => "rate_limit",
            ActivityKind::Error => "error",
            ActivityKind::System => "system",
            ActivityKind::Schedule => "schedule",
        }
    }
}

// ============================================================================
// Agent & Tool Configuration
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolConfig {
    pub allow_files_read: bool,
    pub allow_files_write: bool,
    pub allow_shell: bool,
    pub allow_web: bool,
    pub allow_mcp: bool,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
}

impl Default for AgentToolConfig {
    fn default() -> Self {
        Self {
            allow_files_read: true,
            allow_files_write: true,
            allow_shell: false,
            allow_web: false,
            allow_mcp: false,
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub role_prompt: String,
    pub backend: BackendKind,
    pub model: String,
    pub workspace_path: String,
    pub memory_file_path: String,
    pub tool_config: AgentToolConfig,
    pub auto_approve_readonly: bool,
    /// Per-agent autonomous mode toggle (OFF by default).
    /// Compliance Path Guard ALWAYS stays active even when true.
    pub autonomous_mode: bool,
    pub status: AgentStatus,
    pub rate_limit_reset_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentInput {
    pub name: String,
    pub avatar: String,
    pub role_prompt: String,
    pub backend: BackendKind,
    #[serde(default)]
    pub model: String,
    pub workspace_path: String,
    #[serde(default)]
    pub tool_config: AgentToolConfig,
    #[serde(default = "default_true")]
    pub auto_approve_readonly: bool,
    #[serde(default)]
    pub autonomous_mode: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAgentInput {
    pub id: String,
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub role_prompt: Option<String>,
    pub backend: Option<BackendKind>,
    pub model: Option<String>,
    pub workspace_path: Option<String>,
    pub tool_config: Option<AgentToolConfig>,
    pub auto_approve_readonly: Option<bool>,
    pub autonomous_mode: Option<bool>,
}

fn default_true() -> bool {
    true
}

// ============================================================================
// Threads, Messages, Attachments, Tool Calls & Usage
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub kind: ThreadKind,
    pub agent_id: Option<String>,
    pub channel_id: Option<String>,
    pub cli_session_id: Option<String>,
    pub parent_thread_id: Option<String>,
    pub unread_count: u32,
    pub is_running: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateThreadInput {
    pub agent_id: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageAttachment {
    pub id: String,
    pub original_name: String,
    pub stored_path: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub is_image: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallInfo {
    pub id: String,
    pub name: String,
    pub input: JsonValue,
    pub output: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    pub category: ToolCategory,
    pub approval_status: Option<ApprovalStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageInfo {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub thread_id: String,
    pub role: MessageRole,
    pub content: String,
    pub thinking: Option<String>,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub backend: Option<BackendKind>,
    #[serde(default)]
    pub attachments: Vec<MessageAttachment>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallInfo>,
    pub usage: Option<UsageInfo>,
    #[serde(default)]
    pub is_error: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageInput {
    pub thread_id: String,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<MessageAttachment>,
}

// ============================================================================
// Approval Gate
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolApprovalRequest {
    pub request_id: String,
    pub thread_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub backend: BackendKind,
    pub tool_name: String,
    pub tool_input: JsonValue,
    pub category: ToolCategory,
    pub description: String,
    #[serde(default)]
    pub target_paths: Vec<String>,
    pub status: ApprovalStatus,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecision {
    pub request_id: String,
    pub thread_id: String,
    pub decision: ApprovalDecisionKind,
    pub reason: Option<String>,
}

// ============================================================================
// Activity Log
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityLogEntry {
    pub id: String,
    pub timestamp: String,
    pub kind: ActivityKind,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub thread_id: Option<String>,
    pub backend: Option<BackendKind>,
    pub summary: String,
    pub detail: Option<JsonValue>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityFilter {
    pub agent_id: Option<String>,
    pub thread_id: Option<String>,
    pub backend: Option<BackendKind>,
    pub kind: Option<ActivityKind>,
    pub search: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

// ============================================================================
// Backends & Compliance Status
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendStatus {
    pub backend: BackendKind,
    pub display_name: String,
    pub installed: bool,
    pub binary_path: Option<String>,
    pub version: Option<String>,
    pub authenticated: bool,
    /// Non-sensitive account label if reported by CLI status (never tokens/secrets).
    pub auth_account_label: Option<String>,
    pub rate_limited: bool,
    pub rate_limit_reset_at: Option<String>,
    pub rate_limit_message: Option<String>,
    pub install_command: String,
    pub docs_url: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendQuota {
    pub backend: BackendKind,
    pub summary: String,
    pub remaining_fraction: Option<f64>,
    pub reset_at: Option<String>,
    /// True only when every model group is exhausted (the backend cannot run anything).
    pub is_exhausted: bool,
    /// Per model-group quota (agy: "Gemini", "Claude and GPT"); empty when the CLI reports one pool.
    #[serde(default)]
    pub groups: Vec<QuotaGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaGroup {
    pub name: String,
    /// e.g. "5h: 100% · weekly: 0%"
    pub summary: String,
    pub remaining_fraction: Option<f64>,
    pub reset_at: Option<String>,
    pub is_exhausted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComplianceStatus {
    pub active_sessions: u32,
    pub concurrency_cap: u32,
    pub daily_scheduled_runs_used: u32,
    pub daily_schedule_cap: u32,
    pub show_api_key_banner: bool,
    pub rate_limited_agents: HashMap<String, String>,
}

// ============================================================================
// Settings (Local OS Notifications, System Tray, i18n, Caps)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationSettings {
    /// Master toggle for local PC/Laptop OS desktop notifications.
    pub enabled: bool,
    pub on_approval_needed: bool,
    pub on_task_completed: bool,
    pub on_rate_limit_hit: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            on_approval_needed: true,
            on_task_completed: true,
            on_rate_limit_hit: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub locale: Locale,
    pub theme: ThemeMode,
    /// Max concurrent subscription CLI sessions (default 2).
    pub concurrency_cap: u32,
    /// App-wide daily scheduled-task cap (default 5, range 1..=20).
    pub daily_schedule_cap: u32,
    /// Max @mention delegation hops per user message (default 3).
    pub max_delegation_depth: u32,
    /// Close-window behavior: minimize quietly to System Tray vs quit immediately.
    pub minimize_to_tray: bool,
    pub notifications: NotificationSettings,
    /// Optional API-key adapter (off by default per DESIGN.md §2.4).
    pub api_key_adapter_enabled: bool,
    /// Seconds a CLI turn may produce no output before it is treated as hung and stopped
    /// (default 300, range 60..=3600). Raise it for long silent builds or Studio playtests.
    #[serde(default = "default_stream_idle_timeout_secs")]
    pub stream_idle_timeout_secs: u32,
    /// App-wide Automated mode (off by default): every agent auto-approves tool calls, and
    /// channel handoffs and Team Lead plans apply without asking. The Path Guard, rate-limit
    /// pauses, concurrency/daily caps and max delegation depth stay enforced.
    #[serde(default)]
    pub automated_mode: bool,
    /// Game repo main checkout that AgentDesk auto-merges PRs for while Automated mode is on
    /// (empty = off). See `commands::auto_merge_tick`.
    #[serde(default)]
    pub auto_merge_repo_path: String,
}

pub const DEFAULT_STREAM_IDLE_TIMEOUT_SECS: u32 = 300;

fn default_stream_idle_timeout_secs() -> u32 {
    DEFAULT_STREAM_IDLE_TIMEOUT_SECS
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            locale: Locale::En,
            theme: ThemeMode::Dark,
            concurrency_cap: 2,
            daily_schedule_cap: 5,
            max_delegation_depth: 3,
            minimize_to_tray: false,
            notifications: NotificationSettings::default(),
            api_key_adapter_enabled: false,
            stream_idle_timeout_secs: DEFAULT_STREAM_IDLE_TIMEOUT_SECS,
            automated_mode: false,
            auto_merge_repo_path: String::new(),
        }
    }
}

// ============================================================================
// Workspace Files & Memory
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileEntry {
    pub name: String,
    /// Relative path inside the agent's workspace root.
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_at: Option<String>,
    pub is_blocked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileContent {
    pub path: String,
    pub absolute_path: String,
    pub content: String,
    pub size_bytes: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryFileContent {
    pub agent_id: String,
    pub file_name: String,
    pub absolute_path: String,
    pub content: String,
    pub exists: bool,
}

// ============================================================================
// Streaming Events (Backend -> Frontend via Tauri Event Bus)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    #[serde(rename_all = "camelCase")]
    SessionStarted {
        thread_id: String,
        agent_id: String,
        cli_session_id: String,
    },
    #[serde(rename_all = "camelCase")]
    TextDelta {
        thread_id: String,
        agent_id: String,
        message_id: String,
        delta: String,
    },
    #[serde(rename_all = "camelCase")]
    ThinkingDelta {
        thread_id: String,
        agent_id: String,
        message_id: String,
        delta: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolUse {
        thread_id: String,
        agent_id: String,
        message_id: String,
        tool_call: ToolCallInfo,
    },
    #[serde(rename_all = "camelCase")]
    ToolResult {
        thread_id: String,
        agent_id: String,
        message_id: String,
        tool_call_id: String,
        output: String,
        is_error: bool,
    },
    #[serde(rename_all = "camelCase")]
    ApprovalRequested { request: ToolApprovalRequest },
    #[serde(rename_all = "camelCase")]
    ApprovalResolved {
        request_id: String,
        thread_id: String,
        status: ApprovalStatus,
        reason: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    RateLimited {
        thread_id: String,
        agent_id: String,
        backend: BackendKind,
        reset_at: Option<String>,
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    TurnCompleted {
        thread_id: String,
        agent_id: String,
        message: Message,
        usage: Option<UsageInfo>,
        cli_session_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    TurnStopped {
        thread_id: String,
        agent_id: String,
        reason: String,
    },
    #[serde(rename_all = "camelCase")]
    Error {
        thread_id: String,
        agent_id: String,
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    AgentTurnStarted {
        thread_id: String,
        agent_id: String,
        agent_name: String,
        backend: BackendKind,
        message_id: String,
    },
    #[serde(rename_all = "camelCase")]
    HandoffRequested { request: ChannelHandoffRequest },
    #[serde(rename_all = "camelCase")]
    HandoffResolved {
        request_id: String,
        channel_id: String,
        approved: bool,
        reason: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    TeamPlanProposed { proposal: TeamPlanProposal },
    #[serde(rename_all = "camelCase")]
    TeamPlanResolved {
        request_id: String,
        project_id: String,
        approved: bool,
        #[serde(default)]
        created_agents: Vec<Agent>,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatusEvent {
    pub agent_id: String,
    pub status: AgentStatus,
    pub rate_limit_reset_at: Option<String>,
}

// ============================================================================
// Milestone 2 & 3 Schema Models (Channels, Schedules, Inbox)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub description: String,
    pub agent_ids: Vec<String>,
    pub require_handoff_approval: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateChannelInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub agent_ids: Vec<String>,
    #[serde(default)]
    pub require_handoff_approval: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChannelInput {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub agent_ids: Option<Vec<String>>,
    pub require_handoff_approval: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendChannelMessageInput {
    pub channel_id: String,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<MessageAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelHandoffRequest {
    pub request_id: String,
    pub channel_id: String,
    pub thread_id: String,
    pub from_agent_id: String,
    pub from_agent_name: String,
    pub to_agent_id: String,
    pub to_agent_name: String,
    pub prompt_excerpt: String,
    pub hop_depth: u32,
    pub max_hops: u32,
    pub reason: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelHandoffDecision {
    pub request_id: String,
    pub channel_id: String,
    pub approve: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelAgentSession {
    pub channel_id: String,
    pub agent_id: String,
    pub cli_session_id: Option<String>,
    pub last_seen_message_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: String,
    pub name: String,
    pub agent_id: String,
    pub thread_id: Option<String>,
    pub prompt: String,
    pub cron_expr: String,
    pub enabled: bool,
    pub last_run_at: Option<String>,
    pub next_run_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub agent_id: Option<String>,
    pub thread_id: Option<String>,
    pub read: bool,
    pub created_at: String,
}

// ============================================================================
// Milestone 3 Models (MCP Servers, Skills, Schedules Input, Optional API Keys)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerEntry {
    pub name: String,
    pub backend: BackendKind,
    pub transport: String,
    pub command_or_url: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub enabled: bool,
    pub scope: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddMcpServerInput {
    pub backend: BackendKind,
    pub name: String,
    pub transport: String,
    pub command_or_url: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub workspace_path: Option<String>,
    /// Claude Code config scope (`local` | `user` | `project`). `None` keeps the CLI default
    /// (`local`, which is tied to one folder path and is therefore NOT visible from other
    /// git worktrees). Use `user` for servers every task worktree needs, e.g. Roblox Studio MCP.
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub relative_path: String,
    pub absolute_path: String,
    pub backend_dir: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveSkillInput {
    pub agent_id: String,
    pub name: String,
    pub content: String,
    pub backend_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateScheduleInput {
    pub name: String,
    pub agent_id: String,
    pub thread_id: Option<String>,
    pub prompt: String,
    pub cron_expr: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateScheduleInput {
    pub id: String,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub cron_expr: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKeyProvider {
    Anthropic,
    GoogleAiStudio,
}

impl ApiKeyProvider {
    pub fn as_str(&self) -> &'static str {
        match self {
            ApiKeyProvider::Anthropic => "anthropic",
            ApiKeyProvider::GoogleAiStudio => "google_ai_studio",
        }
    }

    pub fn display_label(&self) -> &'static str {
        match self {
            ApiKeyProvider::Anthropic => "Anthropic Console API",
            ApiKeyProvider::GoogleAiStudio => "Google AI Studio API",
        }
    }
}

/// Non-sensitive status of an optional OS Keychain API key (NEVER exposes raw key material).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyStatus {
    pub provider: ApiKeyProvider,
    pub configured: bool,
    pub label: String,
}

// ============================================================================
// Milestone 4 Models (Projects, Autonomous Team Planning, Shared Skills)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub description: String,
    pub workspace_path: String,
    pub project_prompt: String,
    pub shared_rules: String,
    #[serde(default)]
    pub allowed_backends: Vec<BackendKind>,
    pub lead_backend: BackendKind,
    pub lead_model: String,
    pub lead_agent_id: Option<String>,
    pub channel_id: Option<String>,
    pub require_team_plan_approval: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProjectInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub workspace_path: String,
    #[serde(default)]
    pub project_prompt: String,
    #[serde(default)]
    pub shared_rules: String,
    #[serde(default)]
    pub allowed_backends: Vec<BackendKind>,
    pub lead_backend: BackendKind,
    #[serde(default)]
    pub lead_model: String,
    #[serde(default = "default_true")]
    pub require_team_plan_approval: bool,
    #[serde(default)]
    pub auto_launch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProjectInput {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub project_prompt: Option<String>,
    pub shared_rules: Option<String>,
    pub allowed_backends: Option<Vec<BackendKind>>,
    pub lead_backend: Option<BackendKind>,
    pub lead_model: Option<String>,
    pub require_team_plan_approval: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedAgentSpec {
    pub name: String,
    #[serde(default)]
    pub avatar: String,
    pub role_prompt: String,
    pub backend: BackendKind,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_true")]
    pub allow_file_read: bool,
    #[serde(default = "default_true")]
    pub allow_file_write: bool,
    #[serde(default)]
    pub allow_shell: bool,
    #[serde(default)]
    pub allow_web: bool,
    #[serde(default)]
    pub allow_mcp: bool,
    #[serde(default = "default_true")]
    pub auto_approve_readonly: bool,
    #[serde(default)]
    pub autonomous_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedDelegation {
    pub agent_name: String,
    pub task: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamPlanProposal {
    pub request_id: String,
    pub project_id: String,
    pub channel_id: String,
    pub thread_id: String,
    pub lead_agent_id: String,
    pub lead_agent_name: String,
    #[serde(default)]
    pub agents: Vec<ProposedAgentSpec>,
    #[serde(default)]
    pub initial_delegations: Vec<ProposedDelegation>,
    pub summary: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamPlanDecision {
    pub request_id: String,
    pub project_id: String,
    pub approve: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedProjectSkill {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub content: String,
    #[serde(default)]
    pub synced_dirs: Vec<String>,
    pub all_clis_synced: bool,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveSharedSkillInput {
    pub workspace_path: String,
    pub slug: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub content: String,
}
