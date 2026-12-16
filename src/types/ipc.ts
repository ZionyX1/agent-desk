/**
 * Canonical IPC data contracts shared 1-to-1 with `src-tauri/src/models.rs`.
 *
 * Serialization rules:
 * - Struct fields use `camelCase`.
 * - Enum string values use `snake_case`.
 * - `StreamEvent` is a discriminated union tagged by `type` (`snake_case`).
 */

// ============================================================================
// Canonical Tauri Event Names
// ============================================================================

export const TAURI_EVENTS = {
  STREAM: "agentdesk://stream-event",
  BACKEND_STATUS: "agentdesk://backend-status",
  AGENT_STATUS: "agentdesk://agent-status",
  ACTIVITY_LOGGED: "agentdesk://activity-logged",
  COMPLIANCE_UPDATED: "agentdesk://compliance-updated",
  INBOX_UPDATED: "agentdesk://inbox-updated",
  SCHEDULES_UPDATED: "agentdesk://schedules-updated",
  PROJECTS_UPDATED: "agentdesk://projects-updated",
  AGENTS_UPDATED: "agentdesk://agents-updated",
} as const;

// ============================================================================
// Canonical Tauri Command Names
// ============================================================================

export const TAURI_COMMANDS = {
  // Agents
  LIST_AGENTS: "list_agents",
  GET_AGENT: "get_agent",
  CREATE_AGENT: "create_agent",
  UPDATE_AGENT: "update_agent",
  DELETE_AGENT: "delete_agent",
  RESUME_RATE_LIMITED_AGENT: "resume_rate_limited_agent",

  // Threads & Chat
  LIST_THREADS: "list_threads",
  CREATE_THREAD: "create_thread",
  DELETE_THREAD: "delete_thread",
  GET_THREAD_MESSAGES: "get_thread_messages",
  SEND_MESSAGE: "send_message",
  STOP_THREAD: "stop_thread",
  RETRY_LAST_TURN: "retry_last_turn",
  FORK_THREAD: "fork_thread",
  MARK_THREAD_READ: "mark_thread_read",

  // Approvals
  RESPOND_TOOL_APPROVAL: "respond_tool_approval",
  LIST_PENDING_APPROVALS: "list_pending_approvals",

  // Backends & Auth
  GET_BACKEND_STATUSES: "get_backend_statuses",
  REFRESH_BACKEND_STATUS: "refresh_backend_status",
  OPEN_BACKEND_LOGIN: "open_backend_login",
  LIST_BACKEND_MODELS: "list_backend_models",
  GET_BACKEND_QUOTAS: "get_backend_quotas",

  // Shared Channels & @mention Handoffs (Milestone 2)
  LIST_CHANNELS: "list_channels",
  GET_CHANNEL: "get_channel",
  CREATE_CHANNEL: "create_channel",
  UPDATE_CHANNEL: "update_channel",
  DELETE_CHANNEL: "delete_channel",
  GET_CHANNEL_THREAD: "get_channel_thread",
  SEND_CHANNEL_MESSAGE: "send_channel_message",
  RESPOND_CHANNEL_HANDOFF: "respond_channel_handoff",
  LIST_PENDING_HANDOFFS: "list_pending_handoffs",

  // Workspace, Memory & Attachments
  READ_AGENT_MEMORY: "read_agent_memory",
  WRITE_AGENT_MEMORY: "write_agent_memory",
  LIST_WORKSPACE_FILES: "list_workspace_files",
  READ_WORKSPACE_FILE: "read_workspace_file",
  STAGE_ATTACHMENTS: "stage_attachments",

  // Activity Log
  LIST_ACTIVITY_LOG: "list_activity_log",
  EXPORT_ACTIVITY_LOG_JSON: "export_activity_log_json",

  // Settings & Compliance
  GET_SETTINGS: "get_settings",
  UPDATE_SETTINGS: "update_settings",
  GET_COMPLIANCE_STATUS: "get_compliance_status",

  // MCP Servers & Skills (Milestone 3)
  LIST_MCP_SERVERS: "list_mcp_servers",
  ADD_MCP_SERVER: "add_mcp_server",
  REMOVE_MCP_SERVER: "remove_mcp_server",
  TOGGLE_MCP_SERVER: "toggle_mcp_server",
  LIST_WORKSPACE_SKILLS: "list_workspace_skills",
  READ_WORKSPACE_SKILL: "read_workspace_skill",
  SAVE_WORKSPACE_SKILL: "save_workspace_skill",
  DELETE_WORKSPACE_SKILL: "delete_workspace_skill",

  // Scheduled Tasks & Inbox (Milestone 3)
  LIST_SCHEDULES: "list_schedules",
  CREATE_SCHEDULE: "create_schedule",
  UPDATE_SCHEDULE: "update_schedule",
  DELETE_SCHEDULE: "delete_schedule",
  RUN_SCHEDULE_NOW: "run_schedule_now",
  LIST_INBOX: "list_inbox",
  MARK_INBOX_READ: "mark_inbox_read",
  MARK_ALL_INBOX_READ: "mark_all_inbox_read",
  DELETE_INBOX_ITEM: "delete_inbox_item",

  // Optional API-Key Keychain Storage (Milestone 3)
  LIST_API_KEY_STATUSES: "list_api_key_statuses",
  SET_API_KEY: "set_api_key",
  DELETE_API_KEY: "delete_api_key",

  // Projects, Autonomous Team Planning & Shared Skills (Milestone 4)
  LIST_PROJECTS: "list_projects",
  GET_PROJECT: "get_project",
  CREATE_PROJECT: "create_project",
  UPDATE_PROJECT: "update_project",
  DELETE_PROJECT: "delete_project",
  LAUNCH_PROJECT_LEAD: "launch_project_lead",
  RESPOND_TEAM_PLAN: "respond_team_plan",
  LIST_PENDING_TEAM_PLANS: "list_pending_team_plans",
  LIST_SHARED_SKILLS: "list_shared_skills",
  SAVE_SHARED_SKILL: "save_shared_skill",
  DELETE_SHARED_SKILL: "delete_shared_skill",
  SYNC_ALL_SHARED_SKILLS: "sync_all_shared_skills",

  // Orchestration: dispatch waves + per-task git worktrees (mech-agent-kit PARALLEL.md)
  PLAN_DISPATCH_WAVE: "plan_dispatch_wave",
  LIST_TASK_WORKTREES: "list_task_worktrees",
  CREATE_TASK_WORKTREE: "create_task_worktree",
  REMOVE_TASK_WORKTREE: "remove_task_worktree",
  LIST_STUDIO_LEASES: "list_studio_leases",
  RELEASE_STUDIO_SLOT: "release_studio_slot",
  LIST_PULL_REQUESTS: "list_pull_requests",
  MERGE_PULL_REQUEST: "merge_pull_request",
  UPDATE_PULL_REQUEST_BRANCH: "update_pull_request_branch",
  SET_AGENT_PAUSED: "set_agent_paused",
  AGENT_USAGE_SUMMARY: "agent_usage_summary",
  CREATE_DAILY_SUMMARY: "create_daily_summary",
} as const;

export type TauriCommandName =
  (typeof TAURI_COMMANDS)[keyof typeof TAURI_COMMANDS];

// ============================================================================
// Core Enums
// ============================================================================

export type BackendKind = "claude_code" | "agy" | "gemini_cli" | "api_key";

export type Locale = "en" | "th";

export type ThemeMode = "dark" | "light";

export type AgentStatus =
  | "idle"
  | "running"
  | "waiting_approval"
  | "rate_limited"
  | "error";

export type ThreadKind = "direct" | "channel";

export type MessageRole = "user" | "assistant" | "system" | "tool";

export type ToolCategory = "read_only" | "side_effect";

export type ApprovalStatus =
  | "pending"
  | "approved"
  | "denied"
  | "auto_approved"
  | "compliance_blocked";

export type ApprovalDecisionKind = "approve" | "deny";

export type ActivityKind =
  | "prompt"
  | "response"
  | "tool_call"
  | "tool_result"
  | "approval"
  | "rate_limit"
  | "error"
  | "system"
  | "schedule";

export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

// ============================================================================
// Agent & Tool Configuration
// ============================================================================

export interface AgentToolConfig {
  allowFilesRead: boolean;
  allowFilesWrite: boolean;
  allowShell: boolean;
  allowWeb: boolean;
  allowMcp: boolean;
  allowedTools: string[];
  disallowedTools: string[];
}

export interface Agent {
  id: string;
  name: string;
  avatar: string;
  rolePrompt: string;
  backend: BackendKind;
  model: string;
  workspacePath: string;
  memoryFilePath: string;
  toolConfig: AgentToolConfig;
  autoApproveReadonly: boolean;
  /** Per-agent autonomous mode (OFF by default). Compliance Path Guard ALWAYS stays active. */
  autonomousMode: boolean;
  status: AgentStatus;
  rateLimitResetAt: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface CreateAgentInput {
  name: string;
  avatar: string;
  rolePrompt: string;
  backend: BackendKind;
  model?: string;
  workspacePath: string;
  toolConfig?: AgentToolConfig;
  autoApproveReadonly?: boolean;
  autonomousMode?: boolean;
}

export interface UpdateAgentInput {
  id: string;
  name?: string;
  avatar?: string;
  rolePrompt?: string;
  backend?: BackendKind;
  model?: string;
  workspacePath?: string;
  toolConfig?: AgentToolConfig;
  autoApproveReadonly?: boolean;
  autonomousMode?: boolean;
}

// ============================================================================
// Threads, Messages, Attachments, Tool Calls & Usage
// ============================================================================

export interface Thread {
  id: string;
  title: string;
  kind: ThreadKind;
  agentId: string | null;
  channelId: string | null;
  cliSessionId: string | null;
  parentThreadId: string | null;
  unreadCount: number;
  isRunning: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface CreateThreadInput {
  agentId: string;
  title?: string | null;
}

export interface MessageAttachment {
  id: string;
  originalName: string;
  storedPath: string;
  mimeType: string;
  sizeBytes: number;
  isImage: boolean;
}

export interface ToolCallInfo {
  id: string;
  name: string;
  input: JsonValue;
  output: string | null;
  isError: boolean;
  category: ToolCategory;
  approvalStatus: ApprovalStatus | null;
}

export interface UsageInfo {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number | null;
  cacheWriteTokens: number | null;
  costUsd: number | null;
  durationMs: number | null;
}

export interface Message {
  id: string;
  threadId: string;
  role: MessageRole;
  content: string;
  thinking: string | null;
  agentId: string | null;
  agentName: string | null;
  backend: BackendKind | null;
  attachments: MessageAttachment[];
  toolCalls: ToolCallInfo[];
  usage: UsageInfo | null;
  isError: boolean;
  createdAt: string;
}

export interface SendMessageInput {
  threadId: string;
  content: string;
  attachments?: MessageAttachment[];
}

// ============================================================================
// Approval Gate
// ============================================================================

export interface ToolApprovalRequest {
  requestId: string;
  threadId: string;
  agentId: string;
  agentName: string;
  backend: BackendKind;
  toolName: string;
  toolInput: JsonValue;
  category: ToolCategory;
  description: string;
  targetPaths: string[];
  status: ApprovalStatus;
  createdAt: string;
}

export interface ApprovalDecision {
  requestId: string;
  threadId: string;
  decision: ApprovalDecisionKind;
  reason?: string | null;
}

// ============================================================================
// Activity Log
// ============================================================================

export interface ActivityLogEntry {
  id: string;
  timestamp: string;
  kind: ActivityKind;
  agentId: string | null;
  agentName: string | null;
  threadId: string | null;
  backend: BackendKind | null;
  summary: string;
  detail: JsonValue | null;
  inputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
}

export interface ActivityFilter {
  agentId?: string | null;
  threadId?: string | null;
  backend?: BackendKind | null;
  kind?: ActivityKind | null;
  search?: string | null;
  limit?: number | null;
  offset?: number | null;
}

// ============================================================================
// Backends & Compliance Status
// ============================================================================

export interface BackendStatus {
  backend: BackendKind;
  displayName: string;
  installed: boolean;
  binaryPath: string | null;
  version: string | null;
  authenticated: boolean;
  /** Non-sensitive account label if reported by CLI status (never tokens). */
  authAccountLabel: string | null;
  rateLimited: boolean;
  rateLimitResetAt: string | null;
  rateLimitMessage: string | null;
  installCommand: string;
  docsUrl: string;
  error: string | null;
}

export interface QuotaGroup {
  /** e.g. "Gemini", "Claude and GPT" */
  name: string;
  /** e.g. "5h: 100% · weekly: 0%" */
  summary: string;
  remainingFraction: number | null;
  resetAt: string | null;
  isExhausted: boolean;
}

export interface BackendQuota {
  backend: BackendKind;
  summary: string;
  remainingFraction: number | null;
  resetAt: string | null;
  /** True only when every model group is exhausted. */
  isExhausted: boolean;
  /** Per model-group quota (agy); empty when the CLI reports one pool. */
  groups?: QuotaGroup[];
}

export interface ComplianceStatus {
  activeSessions: number;
  concurrencyCap: number;
  dailyScheduledRunsUsed: number;
  dailyScheduleCap: number;
  showApiKeyBanner: boolean;
  rateLimitedAgents: Record<string, string>;
}

// ============================================================================
// Settings
// ============================================================================

export interface NotificationSettings {
  enabled: boolean;
  onApprovalNeeded: boolean;
  onTaskCompleted: boolean;
  onRateLimitHit: boolean;
}

export interface AppSettings {
  locale: Locale;
  theme: ThemeMode;
  concurrencyCap: number;
  dailyScheduleCap: number;
  maxDelegationDepth: number;
  minimizeToTray: boolean;
  notifications: NotificationSettings;
  apiKeyAdapterEnabled: boolean;
  /** Seconds a CLI turn may stay silent before it is stopped as hung (60–3600). */
  streamIdleTimeoutSecs: number;
  /** App-wide Automated mode: auto-approve tools, handoffs and Team Lead plans (guards stay on). */
  automatedMode: boolean;
  /** Game repo main checkout AgentDesk auto-merges PRs for in Automated mode (empty = off). */
  autoMergeRepoPath: string;
}

// ============================================================================
// Workspace Files & Memory
// ============================================================================

export interface WorkspaceFileEntry {
  name: string;
  path: string;
  isDir: boolean;
  sizeBytes: number;
  modifiedAt: string | null;
  isBlocked: boolean;
}

export interface WorkspaceFileContent {
  path: string;
  absolutePath: string;
  content: string;
  sizeBytes: number;
  truncated: boolean;
}

export interface MemoryFileContent {
  agentId: string;
  fileName: string;
  absolutePath: string;
  content: string;
  exists: boolean;
}

// ============================================================================
// Streaming Events
// ============================================================================

export type StreamEvent =
  | {
      type: "session_started";
      threadId: string;
      agentId: string;
      cliSessionId: string;
    }
  | {
      type: "text_delta";
      threadId: string;
      agentId: string;
      messageId: string;
      delta: string;
    }
  | {
      type: "thinking_delta";
      threadId: string;
      agentId: string;
      messageId: string;
      delta: string;
    }
  | {
      type: "tool_use";
      threadId: string;
      agentId: string;
      messageId: string;
      toolCall: ToolCallInfo;
    }
  | {
      type: "tool_result";
      threadId: string;
      agentId: string;
      messageId: string;
      toolCallId: string;
      output: string;
      isError: boolean;
    }
  | {
      type: "approval_requested";
      request: ToolApprovalRequest;
    }
  | {
      type: "approval_resolved";
      requestId: string;
      threadId: string;
      status: ApprovalStatus;
      reason: string | null;
    }
  | {
      type: "rate_limited";
      threadId: string;
      agentId: string;
      backend: BackendKind;
      resetAt: string | null;
      message: string;
    }
  | {
      type: "turn_completed";
      threadId: string;
      agentId: string;
      message: Message;
      usage: UsageInfo | null;
      cliSessionId: string | null;
    }
  | {
      type: "turn_stopped";
      threadId: string;
      agentId: string;
      reason: string;
    }
  | {
      type: "error";
      threadId: string;
      agentId: string;
      message: string;
    }
  | {
      type: "agent_turn_started";
      threadId: string;
      agentId: string;
      agentName: string;
      backend: BackendKind;
      messageId: string;
    }
  | {
      type: "handoff_requested";
      request: ChannelHandoffRequest;
    }
  | {
      type: "handoff_resolved";
      requestId: string;
      channelId: string;
      approved: boolean;
      reason: string | null;
    }
  | {
      type: "team_plan_proposed";
      proposal: TeamPlanProposal;
    }
  | {
      type: "team_plan_resolved";
      requestId: string;
      projectId: string;
      approved: boolean;
      createdAgents: Agent[];
      reason: string | null;
    };

export interface AgentStatusEvent {
  agentId: string;
  status: AgentStatus;
  rateLimitResetAt: string | null;
}

// ============================================================================
// Milestone 2 & 3 Models (Channels, Schedules, Inbox)
// ============================================================================

export interface Channel {
  id: string;
  name: string;
  description: string;
  agentIds: string[];
  requireHandoffApproval: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface CreateChannelInput {
  name: string;
  description?: string;
  agentIds?: string[];
  requireHandoffApproval?: boolean;
}

export interface UpdateChannelInput {
  id: string;
  name?: string | null;
  description?: string | null;
  agentIds?: string[] | null;
  requireHandoffApproval?: boolean | null;
}

export interface SendChannelMessageInput {
  channelId: string;
  content: string;
  attachments?: MessageAttachment[];
}

export interface ChannelHandoffRequest {
  requestId: string;
  channelId: string;
  threadId: string;
  fromAgentId: string;
  fromAgentName: string;
  toAgentId: string;
  toAgentName: string;
  promptExcerpt: string;
  hopDepth: number;
  maxHops: number;
  reason: string;
  createdAt: string;
}

export interface ChannelHandoffDecision {
  requestId: string;
  channelId: string;
  approve: boolean;
}

export interface ChannelAgentSession {
  channelId: string;
  agentId: string;
  cliSessionId: string | null;
  lastSeenMessageId: string | null;
  updatedAt: string;
}

export interface Schedule {
  id: string;
  name: string;
  agentId: string;
  threadId: string | null;
  prompt: string;
  cronExpr: string;
  enabled: boolean;
  lastRunAt: string | null;
  nextRunAt: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface InboxItem {
  id: string;
  kind: string;
  title: string;
  body: string;
  agentId: string | null;
  threadId: string | null;
  read: boolean;
  createdAt: string;
}

// ============================================================================
// Milestone 3 Models (MCP Servers, Skills, Schedules Input, Optional API Keys)
// ============================================================================

export interface McpServerEntry {
  name: string;
  backend: BackendKind;
  transport: string;
  commandOrUrl: string;
  args: string[];
  enabled: boolean;
  scope: string | null;
  status: string | null;
}

export interface AddMcpServerInput {
  backend: BackendKind;
  name: string;
  transport: string;
  commandOrUrl: string;
  args?: string[];
  workspacePath?: string | null;
  /** Claude Code only: "local" (default, one folder), "user" (all folders/worktrees), "project". */
  scope?: "local" | "user" | "project" | null;
}

// ============================================================================
// Orchestration (dispatch waves + task worktrees)
// ============================================================================

export type TaskOwner = "implementer" | "claude" | "human";

export interface WaveEntry {
  taskId: string;
  title: string;
  lane: string;
  owner: TaskOwner;
  reviewTier: string;
  needsStudio: boolean;
  studioSlot: string | null;
  rojoPort: number | null;
  branch: string;
  touches: string[];
}

export interface HeldBack {
  taskId: string;
  reason: string;
}

export interface WavePlan {
  date: string;
  implementersAllowed: number;
  studioSlots: number;
  implementersRunning: number;
  prsAwaitingReview: number;
  running: string[];
  entries: WaveEntry[];
  heldBack: HeldBack[];
  warnings: string[];
  summaryText: string;
}

export interface WorktreeInfo {
  path: string;
  head: string | null;
  branch: string | null;
  taskId: string | null;
  isMain: boolean;
  locked: boolean;
  prunable: boolean;
}

export interface CreateTaskWorktreeInput {
  repoPath: string;
  taskId: string;
  templateAgentId?: string | null;
}

export interface StudioLease {
  slot: string;
  rojoPort: number;
  since: string;
}

export type CiState = "success" | "pending" | "failure" | "none";

export interface PullRequestInfo {
  number: number;
  title: string;
  branch: string;
  base: string;
  taskId: string | null;
  url: string;
  labels: string[];
  isDraft: boolean;
  mergeable: string;
  mergeState: string;
  ci: CiState;
  failingChecks: string[];
  needsHumanReview: boolean;
  readyToMerge: boolean;
  blockers: string[];
  /** Head commit of the PR branch. */
  headSha?: string;
  /** Lane K: "<reviewer> approved @<sha7>" once an independent review approved this head. */
  independentReview?: string | null;
}

export interface AgentUsageRow {
  agentId: string;
  agentName: string;
  backend: string | null;
  status: string | null;
  paused: boolean;
  turns: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens?: number;
  costUsd: number;
  busyMs: number;
  errors: number;
  rateLimits: number;
  lastActivity: string | null;
}

export interface CreatedTaskWorktree {
  worktree: WorktreeInfo;
  agent: Agent | null;
  studioSlot: string | null;
  rojoPort: number | null;
}

export interface SkillEntry {
  id: string;
  name: string;
  description: string;
  relativePath: string;
  absolutePath: string;
  backendDir: string;
  sizeBytes: number;
}

export interface SaveSkillInput {
  agentId: string;
  name: string;
  content: string;
  backendDir?: string | null;
}

export interface CreateScheduleInput {
  name: string;
  agentId: string;
  threadId?: string | null;
  prompt: string;
  cronExpr: string;
  enabled?: boolean;
}

export interface UpdateScheduleInput {
  id: string;
  name?: string | null;
  prompt?: string | null;
  cronExpr?: string | null;
  enabled?: boolean | null;
}

export type ApiKeyProvider = "anthropic" | "google_ai_studio";

/** Non-sensitive status of an optional OS Keychain API key (NEVER exposes raw key material). */
export interface ApiKeyStatus {
  provider: ApiKeyProvider;
  configured: boolean;
  label: string;
}

// ============================================================================
// Milestone 4 Models (Projects, Autonomous Team Planning, Shared Skills)
// ============================================================================

export interface Project {
  id: string;
  name: string;
  description: string;
  workspacePath: string;
  projectPrompt: string;
  sharedRules: string;
  allowedBackends: BackendKind[];
  leadBackend: BackendKind;
  leadModel: string;
  leadAgentId: string | null;
  channelId: string | null;
  requireTeamPlanApproval: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface CreateProjectInput {
  name: string;
  description?: string;
  workspacePath: string;
  projectPrompt?: string;
  sharedRules?: string;
  allowedBackends?: BackendKind[];
  leadBackend: BackendKind;
  leadModel?: string;
  requireTeamPlanApproval?: boolean;
  autoLaunch?: boolean;
}

export interface UpdateProjectInput {
  id: string;
  name?: string | null;
  description?: string | null;
  projectPrompt?: string | null;
  sharedRules?: string | null;
  allowedBackends?: BackendKind[] | null;
  leadBackend?: BackendKind | null;
  leadModel?: string | null;
  requireTeamPlanApproval?: boolean | null;
}

export interface ProposedAgentSpec {
  name: string;
  avatar: string;
  rolePrompt: string;
  backend: BackendKind;
  model: string;
  allowFileRead: boolean;
  allowFileWrite: boolean;
  allowShell: boolean;
  allowWeb: boolean;
  allowMcp: boolean;
  autoApproveReadonly: boolean;
  autonomousMode: boolean;
}

export interface ProposedDelegation {
  agentName: string;
  task: string;
}

export interface TeamPlanProposal {
  requestId: string;
  projectId: string;
  channelId: string;
  threadId: string;
  leadAgentId: string;
  leadAgentName: string;
  agents: ProposedAgentSpec[];
  initialDelegations: ProposedDelegation[];
  summary: string;
  createdAt: string;
}

export interface TeamPlanDecision {
  requestId: string;
  projectId: string;
  approve: boolean;
}

export interface SharedProjectSkill {
  slug: string;
  name: string;
  description: string;
  content: string;
  syncedDirs: string[];
  allClisSynced: boolean;
  updatedAt: string | null;
}

export interface SaveSharedSkillInput {
  workspacePath: string;
  slug?: string | null;
  name: string;
  description?: string;
  content: string;
}

// ============================================================================
// IPC Command Argument & Return Map (for typed invoke wrappers)
// ============================================================================

export interface TauriCommandMap {
  // Agents
  list_agents: { args: Record<string, never>; result: Agent[] };
  get_agent: { args: { agentId: string }; result: Agent };
  create_agent: { args: { input: CreateAgentInput }; result: Agent };
  update_agent: { args: { input: UpdateAgentInput }; result: Agent };
  delete_agent: { args: { agentId: string }; result: void };
  resume_rate_limited_agent: { args: { agentId: string }; result: Agent };

  // Threads & Chat
  list_threads: { args: { agentId?: string | null }; result: Thread[] };
  create_thread: { args: { input: CreateThreadInput }; result: Thread };
  delete_thread: { args: { threadId: string }; result: void };
  get_thread_messages: {
    args: { threadId: string; limit?: number; beforeId?: string | null };
    result: Message[];
  };
  send_message: { args: { input: SendMessageInput }; result: Message };
  stop_thread: { args: { threadId: string }; result: void };
  retry_last_turn: { args: { threadId: string }; result: Message };
  fork_thread: { args: { threadId: string; title?: string | null }; result: Thread };
  mark_thread_read: { args: { threadId: string }; result: void };

  // Approvals
  respond_tool_approval: { args: { decision: ApprovalDecision }; result: void };
  list_pending_approvals: {
    args: { threadId?: string | null };
    result: ToolApprovalRequest[];
  };

  // Backends & Auth
  get_backend_statuses: { args: Record<string, never>; result: BackendStatus[] };
  refresh_backend_status: { args: { backend: BackendKind }; result: BackendStatus };
  open_backend_login: { args: { backend: BackendKind }; result: void };
  list_backend_models: { args: { backend: BackendKind }; result: string[] };
  get_backend_quotas: { args: Record<string, never>; result: BackendQuota[] };

  // Shared Channels & @mention Handoffs (Milestone 2)
  list_channels: { args: Record<string, never>; result: Channel[] };
  get_channel: { args: { channelId: string }; result: Channel };
  create_channel: { args: { input: CreateChannelInput }; result: Channel };
  update_channel: { args: { input: UpdateChannelInput }; result: Channel };
  delete_channel: {
    args: { channelId: string; deleteAgents?: boolean };
    result: string[];
  };
  get_channel_thread: { args: { channelId: string }; result: Thread };
  send_channel_message: {
    args: { input: SendChannelMessageInput };
    result: Message;
  };
  respond_channel_handoff: {
    args: { decision: ChannelHandoffDecision };
    result: void;
  };
  list_pending_handoffs: {
    args: { channelId?: string | null };
    result: ChannelHandoffRequest[];
  };

  // Workspace, Memory & Attachments
  read_agent_memory: { args: { agentId: string }; result: MemoryFileContent };
  write_agent_memory: {
    args: { agentId: string; content: string };
    result: MemoryFileContent;
  };
  list_workspace_files: {
    args: { agentId: string; relativeDir?: string | null };
    result: WorkspaceFileEntry[];
  };
  read_workspace_file: {
    args: { agentId: string; relativePath: string };
    result: WorkspaceFileContent;
  };
  stage_attachments: {
    args: { agentId: string; sourcePaths: string[] };
    result: MessageAttachment[];
  };

  // Activity Log
  list_activity_log: {
    args: { filter?: ActivityFilter | null };
    result: ActivityLogEntry[];
  };
  export_activity_log_json: {
    args: { filter?: ActivityFilter | null };
    result: string;
  };

  // Settings & Compliance
  get_settings: { args: Record<string, never>; result: AppSettings };
  update_settings: { args: { settings: AppSettings }; result: AppSettings };
  get_compliance_status: {
    args: Record<string, never>;
    result: ComplianceStatus;
  };

  // MCP Servers & Skills (Milestone 3)
  list_mcp_servers: {
    args: { backend: BackendKind; workspacePath?: string | null };
    result: McpServerEntry[];
  };
  add_mcp_server: {
    args: { input: AddMcpServerInput };
    result: McpServerEntry;
  };
  remove_mcp_server: {
    args: { backend: BackendKind; name: string; workspacePath?: string | null };
    result: void;
  };
  toggle_mcp_server: {
    args: { backend: BackendKind; name: string; enabled: boolean };
    result: void;
  };
  list_workspace_skills: {
    args: { agentId: string };
    result: SkillEntry[];
  };
  read_workspace_skill: {
    args: { agentId: string; relativePath: string };
    result: string;
  };
  save_workspace_skill: {
    args: { input: SaveSkillInput };
    result: SkillEntry;
  };
  delete_workspace_skill: {
    args: { agentId: string; relativePath: string };
    result: void;
  };

  // Scheduled Tasks & Inbox (Milestone 3)
  list_schedules: { args: Record<string, never>; result: Schedule[] };
  create_schedule: { args: { input: CreateScheduleInput }; result: Schedule };
  update_schedule: { args: { input: UpdateScheduleInput }; result: Schedule };
  delete_schedule: { args: { scheduleId: string }; result: void };
  run_schedule_now: { args: { scheduleId: string }; result: InboxItem };
  list_inbox: { args: { unreadOnly?: boolean | null }; result: InboxItem[] };
  mark_inbox_read: { args: { itemId: string }; result: void };
  mark_all_inbox_read: { args: Record<string, never>; result: void };
  delete_inbox_item: { args: { itemId: string }; result: void };

  // Optional API-Key Keychain Storage (Milestone 3)
  list_api_key_statuses: { args: Record<string, never>; result: ApiKeyStatus[] };
  set_api_key: {
    args: { provider: ApiKeyProvider; apiKey: string };
    result: ApiKeyStatus;
  };
  delete_api_key: {
    args: { provider: ApiKeyProvider };
    result: ApiKeyStatus;
  };

  // Projects, Autonomous Team Planning & Shared Skills (Milestone 4)
  list_projects: { args: Record<string, never>; result: Project[] };
  get_project: { args: { projectId: string }; result: Project };
  create_project: { args: { input: CreateProjectInput }; result: Project };
  update_project: { args: { input: UpdateProjectInput }; result: Project };
  delete_project: {
    args: { projectId: string; deleteAgents?: boolean };
    result: string[];
  };
  launch_project_lead: {
    args: { projectId: string; prompt?: string | null };
    result: Message;
  };
  respond_team_plan: { args: { decision: TeamPlanDecision }; result: Agent[] };
  list_pending_team_plans: {
    args: { projectId?: string | null };
    result: TeamPlanProposal[];
  };
  list_shared_skills: {
    args: { workspacePath: string };
    result: SharedProjectSkill[];
  };
  save_shared_skill: {
    args: { input: SaveSharedSkillInput };
    result: SharedProjectSkill;
  };
  delete_shared_skill: {
    args: { workspacePath: string; slug: string };
    result: void;
  };
  sync_all_shared_skills: {
    args: { workspacePath: string };
    result: SharedProjectSkill[];
  };
  plan_dispatch_wave: {
    args: { repoPath: string };
    result: WavePlan;
  };
  list_task_worktrees: {
    args: { repoPath: string };
    result: WorktreeInfo[];
  };
  create_task_worktree: {
    args: { input: CreateTaskWorktreeInput };
    result: CreatedTaskWorktree;
  };
  remove_task_worktree: {
    args: { repoPath: string; taskId: string };
    result: void;
  };
  list_studio_leases: {
    args: { repoPath: string };
    result: [string, StudioLease][];
  };
  release_studio_slot: {
    args: { repoPath: string; taskId: string };
    result: boolean;
  };
  list_pull_requests: {
    args: { repoPath: string };
    result: PullRequestInfo[];
  };
  merge_pull_request: {
    args: { repoPath: string; number: number; humanConfirmed: boolean };
    result: PullRequestInfo;
  };
  update_pull_request_branch: {
    args: { repoPath: string; number: number };
    result: void;
  };
  set_agent_paused: {
    args: { agentId: string; paused: boolean };
    result: boolean;
  };
  agent_usage_summary: {
    args: Record<string, never>;
    result: AgentUsageRow[];
  };
  create_daily_summary: {
    args: { repoPath: string | null };
    result: InboxItem;
  };
}
