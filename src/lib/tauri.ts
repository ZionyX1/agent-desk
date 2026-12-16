import {
  TAURI_COMMANDS,
  TAURI_EVENTS,
  type ActivityFilter,
  type ActivityLogEntry,
  type AddMcpServerInput,
  type Agent,
  type AgentStatusEvent,
  type ApiKeyProvider,
  type ApiKeyStatus,
  type AppSettings,
  type ApprovalDecision,
  type BackendKind,
  type BackendQuota,
  type BackendStatus,
  type Channel,
  type ChannelHandoffDecision,
  type ChannelHandoffRequest,
  type ComplianceStatus,
  type CreateAgentInput,
  type CreateChannelInput,
  type CreateProjectInput,
  type CreateScheduleInput,
  type CreateThreadInput,
  type InboxItem,
  type McpServerEntry,
  type MemoryFileContent,
  type Message,
  type MessageAttachment,
  type Project,
  type ProposedAgentSpec,
  type SaveSharedSkillInput,
  type SaveSkillInput,
  type Schedule,
  type SendChannelMessageInput,
  type SendMessageInput,
  type SharedProjectSkill,
  type SkillEntry,
  type StreamEvent,
  type TauriCommandMap,
  type TauriCommandName,
  type TeamPlanDecision,
  type TeamPlanProposal,
  type Thread,
  type ToolApprovalRequest,
  type UpdateAgentInput,
  type UpdateChannelInput,
  type UpdateProjectInput,
  type UpdateScheduleInput,
  type WorkspaceFileContent,
  type WorkspaceFileEntry,
} from "@/types/ipc";

export interface TauriEventPayloadMap {
  [TAURI_EVENTS.STREAM]: StreamEvent;
  [TAURI_EVENTS.BACKEND_STATUS]: BackendStatus;
  [TAURI_EVENTS.AGENT_STATUS]: AgentStatusEvent;
  [TAURI_EVENTS.ACTIVITY_LOGGED]: ActivityLogEntry;
  [TAURI_EVENTS.COMPLIANCE_UPDATED]: ComplianceStatus;
  [TAURI_EVENTS.INBOX_UPDATED]: InboxItem;
  [TAURI_EVENTS.SCHEDULES_UPDATED]: Schedule[];
  [TAURI_EVENTS.PROJECTS_UPDATED]: Project[];
  [TAURI_EVENTS.AGENTS_UPDATED]: Agent[];
}

export type TauriEventName = keyof TauriEventPayloadMap;
export type UnlistenFn = () => void;

export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    "__TAURI_INTERNALS__" in (window as unknown as Record<string, unknown>)
  );
}

// ============================================================================
// Typed IPC Invoke & Event Subscription
// ============================================================================

export async function invokeCommand<K extends TauriCommandName>(
  command: K,
  args?: TauriCommandMap[K]["args"],
): Promise<TauriCommandMap[K]["result"]> {
  if (isTauriRuntime()) {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<TauriCommandMap[K]["result"]>(
      command,
      (args ?? {}) as Record<string, unknown>,
    );
  }
  return mockInvoke(command, args);
}

export async function listenEvent<E extends TauriEventName>(
  eventName: E,
  handler: (payload: TauriEventPayloadMap[E]) => void,
): Promise<UnlistenFn> {
  if (isTauriRuntime()) {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<TauriEventPayloadMap[E]>(eventName, (evt) => {
      handler(evt.payload);
    });
  }
  return mockListen(eventName, handler);
}

// ============================================================================
// Dialog & Local OS Notification Helpers
// ============================================================================

export async function pickWorkspaceDirectory(
  defaultPath?: string,
): Promise<string | null> {
  if (isTauriRuntime()) {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({
      directory: true,
      multiple: false,
      defaultPath: defaultPath || undefined,
    });
    return typeof selected === "string" ? selected : null;
  }
  if (typeof window !== "undefined" && typeof window.prompt === "function") {
    const chosen = window.prompt(
      "Workspace folder path (browser preview):",
      defaultPath || "/Users/demo/projects/workspace",
    );
    return chosen && chosen.trim() ? chosen.trim() : null;
  }
  return defaultPath || "/Users/demo/projects/workspace";
}

export async function pickAttachmentFiles(): Promise<string[]> {
  if (isTauriRuntime()) {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({
      directory: false,
      multiple: true,
    });
    if (!selected) return [];
    return Array.isArray(selected) ? selected : [selected];
  }
  return ["/Users/demo/projects/workspace/src/index.ts"];
}

export async function sendLocalNotification(
  title: string,
  body: string,
): Promise<void> {
  if (!isTauriRuntime()) return;
  try {
    const notif = await import("@tauri-apps/plugin-notification");
    let granted = await notif.isPermissionGranted();
    if (!granted) {
      const permission = await notif.requestPermission();
      granted = permission === "granted";
    }
    if (granted) {
      notif.sendNotification({ title, body });
    }
  } catch {
    // Non-fatal if OS notification permission is declined
  }
}

// ============================================================================
// In-Memory Mock Backend (Browser Preview & Unit Tests)
// ============================================================================

type MockListener = (payload: unknown) => void;

interface MockState {
  projects: Project[];
  pendingTeamPlans: Record<string, TeamPlanProposal>;
  sharedSkills: Record<string, SharedProjectSkill[]>;
  agents: Agent[];
  channels: Channel[];
  threads: Thread[];
  messages: Record<string, Message[]>;
  pendingApprovals: Record<string, ToolApprovalRequest>;
  approvalResolvers: Record<string, (decision: ApprovalDecision) => void>;
  pendingHandoffs: Record<string, ChannelHandoffRequest>;
  handoffResolvers: Record<string, (decision: ChannelHandoffDecision) => void>;
  activityLogs: ActivityLogEntry[];
  memoryFiles: Record<string, string>;
  backendStatuses: BackendStatus[];
  backendQuotas: BackendQuota[];
  mcpServers: McpServerEntry[];
  workspaceSkills: Record<string, { entry: SkillEntry; content: string }[]>;
  schedules: Schedule[];
  inboxItems: InboxItem[];
  apiKeysConfigured: Record<ApiKeyProvider, boolean>;
  dailyScheduledRunsUsed: number;
  settings: AppSettings;
  activeTimers: Record<string, ReturnType<typeof setTimeout>[]>;
  listeners: Record<string, Set<MockListener>>;
}

function nowIso(): string {
  return new Date().toISOString();
}

function makeId(prefix: string): string {
  return `${prefix}-${Math.random().toString(36).slice(2, 10)}`;
}

const ALL_SHARED_SKILL_DIRS = [
  ".agents/skills",
  ".claude/skills",
  ".gemini/skills",
] as const;

function normalizeWorkspacePath(path: string): string {
  return path.trim().replace(/[\\/]+$/, "");
}

function slugifyName(raw: string): string {
  const slug = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-_]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return slug || "untitled";
}

function defaultModelForBackend(backend: BackendKind): string {
  switch (backend) {
    case "agy":
      return "gemini-4-neon-high";
    case "gemini_cli":
      return "gemini-2.5-pro";
    case "api_key":
      return "claude-sonnet-4-5";
    case "claude_code":
    default:
      return "sonnet";
  }
}

function createInitialMockState(): MockState {
  const created = nowIso();
  const sampleAgentId = "agent-coder-1";
  const sampleAgyAgentId = "agent-research-2";
  const samplePosLeadId = "agent-pos-lead-1";
  const sampleThreadId = "thread-welcome-1";
  const sampleChannelId = "channel-build-1";
  const sampleChannelThreadId = "thread-channel-build-1";
  const samplePosProjectId = "project-pos-demo-1";
  const samplePosChannelId = "channel-project-smart-pos";
  const samplePosChannelThreadId = "thread-project-smart-pos";
  const samplePosWorkspace = "/Users/demo/projects/smart-pos";

  const sampleAgent: Agent = {
    id: sampleAgentId,
    name: "Workspace Coder",
    avatar: "⚡|0",
    rolePrompt:
      "You are a focused local software engineer working strictly inside the assigned project workspace.",
    backend: "claude_code",
    model: "sonnet",
    workspacePath: "/Users/demo/projects/agentdesk-demo",
    memoryFilePath: "/Users/demo/projects/agentdesk-demo/CLAUDE.md",
    toolConfig: {
      allowFilesRead: true,
      allowFilesWrite: true,
      allowShell: true,
      allowWeb: false,
      allowMcp: false,
      allowedTools: [],
      disallowedTools: [],
    },
    autoApproveReadonly: true,
    autonomousMode: false,
    status: "idle",
    rateLimitResetAt: null,
    createdAt: created,
    updatedAt: created,
  };

  const sampleAgyAgent: Agent = {
    id: sampleAgyAgentId,
    name: "Research Analyst",
    avatar: "🧭|2",
    rolePrompt:
      "You are a concise architecture & research analyst using the official agy CLI inside the workspace.",
    backend: "agy",
    model: "gemini-4-neon-high",
    workspacePath: "/Users/demo/projects/agentdesk-demo",
    memoryFilePath: "/Users/demo/projects/agentdesk-demo/AGENTS.md",
    toolConfig: {
      allowFilesRead: true,
      allowFilesWrite: false,
      allowShell: false,
      allowWeb: true,
      allowMcp: false,
      allowedTools: [],
      disallowedTools: [],
    },
    autoApproveReadonly: true,
    autonomousMode: false,
    status: "idle",
    rateLimitResetAt: null,
    createdAt: created,
    updatedAt: created,
  };

  const samplePosLead: Agent = {
    id: samplePosLeadId,
    name: "POS Team Lead",
    avatar: "🧭|4",
    rolePrompt:
      "You are the Team Lead for Smart POS App. Plan architecture, assemble specialist agents using only allowed CLIs, and delegate tasks cleanly.",
    backend: "claude_code",
    model: "sonnet",
    workspacePath: samplePosWorkspace,
    memoryFilePath: `${samplePosWorkspace}/CLAUDE.md`,
    toolConfig: {
      allowFilesRead: true,
      allowFilesWrite: true,
      allowShell: true,
      allowWeb: true,
      allowMcp: false,
      allowedTools: [],
      disallowedTools: [],
    },
    autoApproveReadonly: true,
    autonomousMode: false,
    status: "idle",
    rateLimitResetAt: null,
    createdAt: created,
    updatedAt: created,
  };

  const samplePosChannel: Channel = {
    id: samplePosChannelId,
    name: "smart-pos-app",
    description: "Point-of-Sale app team channel (barcode checkout, inventory & PromptPay QR)",
    agentIds: [samplePosLeadId],
    requireHandoffApproval: false,
    createdAt: created,
    updatedAt: created,
  };

  const samplePosChannelThread: Thread = {
    id: samplePosChannelThreadId,
    title: "#smart-pos-app",
    kind: "channel",
    agentId: null,
    channelId: samplePosChannelId,
    cliSessionId: null,
    parentThreadId: null,
    unreadCount: 0,
    isRunning: false,
    createdAt: created,
    updatedAt: created,
  };

  const samplePosProject: Project = {
    id: samplePosProjectId,
    name: "Smart POS App",
    description:
      "Local-first retail POS with barcode cart checkout, stock sync, and PromptPay QR receipts",
    workspacePath: samplePosWorkspace,
    projectPrompt:
      "Build a fast TypeScript + React POS application with barcode cart checkout, real-time inventory deduction, PromptPay QR receipt printing, and a daily sales dashboard.",
    sharedRules:
      "# Smart POS Shared Project Rules\n- Keep all code strictly inside the project workspace.\n- Use strict TypeScript, Tailwind CSS, and Vitest unit tests for cart/tax math.\n- Never store payment credentials or secrets in source files.\n",
    allowedBackends: ["claude_code", "agy"],
    leadBackend: "claude_code",
    leadModel: "sonnet",
    leadAgentId: samplePosLeadId,
    channelId: samplePosChannelId,
    requireTeamPlanApproval: false,
    createdAt: created,
    updatedAt: created,
  };

  const sampleChannel: Channel = {
    id: sampleChannelId,
    name: "build-room",
    description: "Multi-agent workspace coordination via @mentions",
    agentIds: [sampleAgentId, sampleAgyAgentId],
    requireHandoffApproval: true,
    createdAt: created,
    updatedAt: created,
  };

  const sampleChannelThread: Thread = {
    id: sampleChannelThreadId,
    title: "#build-room",
    kind: "channel",
    agentId: null,
    channelId: sampleChannelId,
    cliSessionId: null,
    parentThreadId: null,
    unreadCount: 0,
    isRunning: false,
    createdAt: created,
    updatedAt: created,
  };

  const sampleThread: Thread = {
    id: sampleThreadId,
    title: "Architecture & Workspace Review",
    kind: "direct",
    agentId: sampleAgentId,
    channelId: null,
    cliSessionId: "mock-session-001",
    parentThreadId: null,
    unreadCount: 0,
    isRunning: false,
    createdAt: created,
    updatedAt: created,
  };

  const welcomeMessage: Message = {
    id: "msg-welcome-1",
    threadId: sampleThreadId,
    role: "assistant",
    content:
      "Ready inside `/Users/demo/projects/agentdesk-demo`.\n\nTry sending a message to preview live streaming:\n- Ask anything for a markdown + code block response\n- Include **`edit`** or **`run`** to test an inline **Approve / Deny** permission card\n- Type **`/ratelimit`** to preview the compliance rate-limit pause banner",
    thinking:
      "Verified workspace root boundary and loaded CLAUDE.md conventions.",
    agentId: sampleAgentId,
    agentName: sampleAgent.name,
    backend: "claude_code",
    attachments: [],
    toolCalls: [
      {
        id: "tc-init-1",
        name: "LS",
        input: { path: "." },
        output: "README.md\nCLAUDE.md\nsrc/\npackage.json",
        isError: false,
        category: "read_only",
        approvalStatus: "auto_approved",
      },
    ],
    usage: {
      inputTokens: 412,
      outputTokens: 96,
      cacheReadTokens: 120,
      cacheWriteTokens: 0,
      costUsd: 0.0024,
      durationMs: 1240,
    },
    isError: false,
    createdAt: created,
  };

  const initialActivity: ActivityLogEntry[] = [
    {
      id: "act-init-1",
      timestamp: created,
      kind: "system",
      agentId: sampleAgentId,
      agentName: sampleAgent.name,
      threadId: sampleThreadId,
      backend: "claude_code",
      summary: "Session initialized inside workspace boundary",
      detail: { workspace: sampleAgent.workspacePath, model: sampleAgent.model },
      inputTokens: null,
      outputTokens: null,
      costUsd: null,
    },
    {
      id: "act-init-2",
      timestamp: created,
      kind: "tool_call",
      agentId: sampleAgentId,
      agentName: sampleAgent.name,
      threadId: sampleThreadId,
      backend: "claude_code",
      summary: "LS (auto_approved — read_only)",
      detail: { path: "." },
      inputTokens: 412,
      outputTokens: 96,
      costUsd: 0.0024,
    },
  ];

  const backendStatuses: BackendStatus[] = [
    {
      backend: "claude_code",
      displayName: "Claude Code",
      installed: true,
      binaryPath: "/usr/local/bin/claude",
      version: "2.1.339 (Claude Code)",
      authenticated: true,
      authAccountLabel: "claude.ai (pro)",
      rateLimited: false,
      rateLimitResetAt: null,
      rateLimitMessage: null,
      installCommand: "npm install -g @anthropic-ai/claude-code",
      docsUrl: "https://docs.anthropic.com/en/docs/claude-code/overview",
      error: null,
    },
    {
      backend: "agy",
      displayName: "Antigravity CLI (agy)",
      installed: true,
      binaryPath: "/usr/local/bin/agy",
      version: "1.5.24",
      authenticated: true,
      authAccountLabel: "oauth-personal",
      rateLimited: false,
      rateLimitResetAt: null,
      rateLimitMessage: null,
      installCommand: "See Antigravity CLI docs",
      docsUrl: "https://antigravity.google/docs",
      error: null,
    },
    {
      backend: "gemini_cli",
      displayName: "Gemini CLI",
      installed: false,
      binaryPath: null,
      version: null,
      authenticated: false,
      authAccountLabel: null,
      rateLimited: false,
      rateLimitResetAt: null,
      rateLimitMessage: null,
      installCommand: "npm install -g @google/gemini-cli",
      docsUrl: "https://github.com/google-gemini/gemini-cli",
      error: null,
    },
    {
      backend: "api_key",
      displayName: "API Key",
      installed: true,
      binaryPath: null,
      version: "keychain",
      authenticated: false,
      authAccountLabel: null,
      rateLimited: false,
      rateLimitResetAt: null,
      rateLimitMessage: null,
      installCommand: "Enable in Settings → API Keys",
      docsUrl: "https://docs.anthropic.com",
      error: null,
    },
  ];

  const backendQuotas: BackendQuota[] = [
    {
      backend: "agy",
      summary: "Gemini: 5h: 89% · weekly: 97% | Claude and GPT: weekly: 0%",
      remainingFraction: 0,
      resetAt: new Date(Date.now() + 2 * 60 * 60 * 1000).toISOString(),
      isExhausted: false,
      groups: [
        {
          name: "Gemini",
          summary: "5h: 89% · weekly: 97%",
          remainingFraction: 0.89,
          resetAt: new Date(Date.now() + 4 * 60 * 60 * 1000).toISOString(),
          isExhausted: false,
        },
        {
          name: "Claude and GPT",
          summary: "weekly: 0%",
          remainingFraction: 0,
          resetAt: new Date(Date.now() + 2 * 60 * 60 * 1000).toISOString(),
          isExhausted: true,
        },
      ],
    },
  ];

  return {
    projects: [samplePosProject],
    pendingTeamPlans: {},
    sharedSkills: {
      [samplePosWorkspace]: [
        {
          slug: "pos-receipt-standard",
          name: "POS Receipt Standard",
          description:
            "Formatting rules for 80mm thermal receipts, VAT 7% rounding, and PromptPay QR payload generation",
          content:
            "---\nname: POS Receipt Standard\ndescription: Formatting rules for 80mm thermal receipts, VAT 7% rounding, and PromptPay QR payload generation\n---\n\n# POS Receipt Standard\n\n- Calculate VAT 7% using integer satang arithmetic to avoid floating-point drift.\n- Print SKU, quantity, unit price, discount, and net total aligned to 42 characters.\n- Include PromptPay QR payload verified against EMVCo CRC-16.\n",
          syncedDirs: [...ALL_SHARED_SKILL_DIRS],
          allClisSynced: true,
          updatedAt: created,
        },
        {
          slug: "ui-design-tokens",
          name: "UI Design Tokens",
          description:
            "Touch-friendly button sizing and keyboard shortcut standards for cashier screens",
          content:
            "---\nname: UI Design Tokens\ndescription: Touch-friendly button sizing and keyboard shortcut standards for cashier screens\n---\n\n# Cashier UI Guidelines\n\n- Primary checkout touch targets must be at least 48x48px.\n- Support F2 (Search SKU), F8 (Hold Order), and F12 (Complete Sale).\n",
          syncedDirs: [".agents/skills", ".claude/skills"],
          allClisSynced: false,
          updatedAt: created,
        },
      ],
      "/Users/demo/projects/agentdesk-demo": [
        {
          slug: "code-review-checklist",
          name: "Code Review Checklist",
          description: "Structured security and TypeScript review checklist",
          content:
            "---\nname: Code Review Checklist\ndescription: Structured security and TypeScript review checklist\n---\n\n# Checklist\n- Verify strict types\n- Check workspace path safety\n",
          syncedDirs: [...ALL_SHARED_SKILL_DIRS],
          allClisSynced: true,
          updatedAt: created,
        },
      ],
    },
    agents: [sampleAgent, sampleAgyAgent, samplePosLead],
    channels: [sampleChannel, samplePosChannel],
    threads: [sampleThread, sampleChannelThread, samplePosChannelThread],
    messages: {
      [sampleThreadId]: [welcomeMessage],
      [sampleChannelThreadId]: [
        {
          id: "msg-chan-welcome-1",
          threadId: sampleChannelThreadId,
          role: "assistant",
          content:
            "Shared channel **#build-room** is ready. Tag `@\"Workspace Coder\"` (Claude Code) or `@\"Research Analyst\"` (agy) to route tasks.",
          thinking: null,
          agentId: sampleAgyAgentId,
          agentName: sampleAgyAgent.name,
          backend: "agy",
          attachments: [],
          toolCalls: [],
          usage: null,
          isError: false,
          createdAt: created,
        },
      ],
      [samplePosChannelThreadId]: [
        {
          id: "msg-pos-welcome-1",
          threadId: samplePosChannelThreadId,
          role: "assistant",
          content:
            "Project **Smart POS App** is ready in `/Users/demo/projects/smart-pos`.\n\nShared rules are synced to both `CLAUDE.md` and `AGENTS.md`. Click **Re-run Lead** above or message me here to assemble specialist agents and start building!",
          thinking: null,
          agentId: samplePosLeadId,
          agentName: samplePosLead.name,
          backend: "claude_code",
          attachments: [],
          toolCalls: [],
          usage: null,
          isError: false,
          createdAt: created,
        },
      ],
    },
    pendingApprovals: {},
    approvalResolvers: {},
    pendingHandoffs: {},
    handoffResolvers: {},
    activityLogs: initialActivity,
    memoryFiles: {
      [sampleAgentId]:
        "# CLAUDE.md\n\n## Project Conventions\n- Keep all edits strictly within the workspace root.\n- Write concise TypeScript with unit tests.\n- Never touch credential or OAuth files.\n",
      [sampleAgyAgentId]:
        "# AGENTS.md\n\n## Research Guidelines\n- Inspect workspace files read-only and summarize findings clearly.\n",
      [samplePosLeadId]:
        "# Smart POS Shared Project Rules\n- Keep all code strictly inside the project workspace.\n- Use strict TypeScript, Tailwind CSS, and Vitest unit tests for cart/tax math.\n- Never store payment credentials or secrets in source files.\n",
    },
    backendStatuses,
    backendQuotas,
    mcpServers: [
      {
        name: "context-docs",
        backend: "claude_code",
        transport: "stdio",
        commandOrUrl: "npx",
        args: ["-y", "@modelcontextprotocol/server-memory"],
        enabled: true,
        scope: "project",
        status: "connected",
      },
      {
        name: "workspace-search",
        backend: "agy",
        transport: "stdio",
        commandOrUrl: "npx",
        args: ["-y", "@modelcontextprotocol/server-filesystem"],
        enabled: true,
        scope: "user",
        status: "enabled",
      },
    ],
    workspaceSkills: {
      [sampleAgentId]: [
        {
          entry: {
            id: "skill-review-1",
            name: "code-review-checklist",
            description: "Structured security and TypeScript review checklist",
            relativePath: ".claude/skills/code-review-checklist/SKILL.md",
            absolutePath:
              "/Users/demo/projects/agentdesk-demo/.claude/skills/code-review-checklist/SKILL.md",
            backendDir: ".claude/skills",
            sizeBytes: 162,
          },
          content:
            "---\nname: code-review-checklist\ndescription: Structured security and TypeScript review checklist\n---\n\n# Checklist\n- Verify strict types\n- Check workspace path safety\n",
        },
      ],
    },
    schedules: [
      {
        id: "sched-morning-1",
        name: "Morning Workspace Digest",
        agentId: sampleAgentId,
        threadId: sampleThreadId,
        prompt: "Summarize git status and open TODOs inside this workspace.",
        cronExpr: "0 9 * * 1-5",
        enabled: true,
        lastRunAt: created,
        nextRunAt: new Date(Date.now() + 24 * 60 * 60 * 1000).toISOString(),
        createdAt: created,
        updatedAt: created,
      },
    ],
    inboxItems: [
      {
        id: "inbox-welcome-1",
        kind: "schedule",
        title: "Morning Workspace Digest completed",
        body: "Workspace clean — 0 failing tests, 2 minor TODO comments noted in src/index.ts.",
        agentId: sampleAgentId,
        threadId: sampleThreadId,
        read: false,
        createdAt: created,
      },
    ],
    apiKeysConfigured: {
      anthropic: false,
      google_ai_studio: false,
    },
    dailyScheduledRunsUsed: 1,
    settings: {
      locale: "en",
      theme: "dark",
      concurrencyCap: 2,
      dailyScheduleCap: 5,
      maxDelegationDepth: 3,
      minimizeToTray: true,
      notifications: {
        enabled: true,
        onApprovalNeeded: true,
        onTaskCompleted: true,
        onRateLimitHit: true,
      },
      apiKeyAdapterEnabled: false,
      streamIdleTimeoutSecs: 300,
      automatedMode: false,
      autoMergeRepoPath: "",
    },
    activeTimers: {},
    listeners: {},
  };
}

let mockState: MockState = createInitialMockState();

export function __resetMockBackend(): void {
  for (const timers of Object.values(mockState.activeTimers)) {
    timers.forEach((t) => clearTimeout(t));
  }
  mockState = createInitialMockState();
}

function mockEmit<E extends TauriEventName>(
  eventName: E,
  payload: TauriEventPayloadMap[E],
): void {
  const set = mockState.listeners[eventName];
  if (!set) return;
  for (const listener of set) {
    listener(payload);
  }
}

function mockListen<E extends TauriEventName>(
  eventName: E,
  handler: (payload: TauriEventPayloadMap[E]) => void,
): UnlistenFn {
  if (!mockState.listeners[eventName]) {
    mockState.listeners[eventName] = new Set();
  }
  const wrapped = handler as MockListener;
  mockState.listeners[eventName].add(wrapped);
  return () => {
    mockState.listeners[eventName]?.delete(wrapped);
  };
}

function logMockActivity(entry: Omit<ActivityLogEntry, "id" | "timestamp">): void {
  const full: ActivityLogEntry = {
    ...entry,
    id: makeId("act"),
    timestamp: nowIso(),
  };
  mockState.activityLogs = [full, ...mockState.activityLogs];
  mockEmit(TAURI_EVENTS.ACTIVITY_LOGGED, full);
}

function emitComplianceSnapshot(): void {
  const activeSessions = mockState.threads.filter((t) => t.isRunning).length;
  const rateLimitedAgents: Record<string, string> = {};
  for (const a of mockState.agents) {
    if (a.status === "rate_limited" && a.rateLimitResetAt) {
      rateLimitedAgents[a.id] = a.rateLimitResetAt;
    }
  }
  mockEmit(TAURI_EVENTS.COMPLIANCE_UPDATED, {
    activeSessions,
    concurrencyCap: mockState.settings.concurrencyCap,
    dailyScheduledRunsUsed: 1,
    dailyScheduleCap: mockState.settings.dailyScheduleCap,
    showApiKeyBanner: mockState.settings.dailyScheduleCap > 5,
    rateLimitedAgents,
  });
}

function setMockAgentStatus(
  agentId: string,
  status: Agent["status"],
  rateLimitResetAt: string | null = null,
): void {
  mockState.agents = mockState.agents.map((a) =>
    a.id === agentId ? { ...a, status, rateLimitResetAt, updatedAt: nowIso() } : a,
  );
  mockEmit(TAURI_EVENTS.AGENT_STATUS, { agentId, status, rateLimitResetAt });
}

const MOCK_WORKSPACE_FILES: Record<string, WorkspaceFileEntry[]> = {
  "": [
    { name: "CLAUDE.md", path: "CLAUDE.md", isDir: false, sizeBytes: 184, modifiedAt: nowIso(), isBlocked: false },
    { name: "README.md", path: "README.md", isDir: false, sizeBytes: 1420, modifiedAt: nowIso(), isBlocked: false },
    { name: "package.json", path: "package.json", isDir: false, sizeBytes: 612, modifiedAt: nowIso(), isBlocked: false },
    { name: "src", path: "src", isDir: true, sizeBytes: 0, modifiedAt: nowIso(), isBlocked: false },
    { name: ".env.credentials", path: ".env.credentials", isDir: false, sizeBytes: 128, modifiedAt: nowIso(), isBlocked: true },
  ],
  src: [
    { name: "index.ts", path: "src/index.ts", isDir: false, sizeBytes: 420, modifiedAt: nowIso(), isBlocked: false },
    { name: "utils.ts", path: "src/utils.ts", isDir: false, sizeBytes: 310, modifiedAt: nowIso(), isBlocked: false },
  ],
};

const MOCK_FILE_CONTENTS: Record<string, string> = {
  "README.md":
    "# AgentDesk Demo Workspace\n\nThis is a sandboxed project folder.\n\n- Workspace-only writes\n- Compliance Path Guard active\n",
  "package.json":
    '{\n  "name": "agentdesk-demo",\n  "version": "1.0.0",\n  "private": true\n}\n',
  "src/index.ts":
    'export function greetWorkspace(name: string): string {\n  return `Hello from ${name}`;\n}\n',
  "src/utils.ts":
    "export function sum(values: number[]): number {\n  return values.reduce((acc, v) => acc + v, 0);\n}\n",
};

function clearThreadTimers(threadId: string): void {
  const timers = mockState.activeTimers[threadId];
  if (timers) {
    timers.forEach((t) => clearTimeout(t));
    delete mockState.activeTimers[threadId];
  }
}

function scheduleThreadTimer(
  threadId: string,
  fn: () => void,
  delayMs: number,
): void {
  if (!mockState.activeTimers[threadId]) {
    mockState.activeTimers[threadId] = [];
  }
  const timer = setTimeout(fn, delayMs);
  mockState.activeTimers[threadId].push(timer);
}

function runMockTurn(thread: Thread, agent: Agent, userPrompt: string): void {
  clearThreadTimers(thread.id);
  thread.isRunning = true;
  setMockAgentStatus(agent.id, "running", null);
  emitComplianceSnapshot();

  const assistantMsgId = makeId("msg");
  const lower = userPrompt.toLowerCase();

  // Simulate rate-limit pause if user types /ratelimit
  if (lower.includes("/ratelimit")) {
    scheduleThreadTimer(
      thread.id,
      () => {
        const resetAt = new Date(Date.now() + 45 * 60 * 1000).toISOString();
        thread.isRunning = false;
        setMockAgentStatus(agent.id, "rate_limited", resetAt);
        mockEmit(TAURI_EVENTS.STREAM, {
          type: "rate_limited",
          threadId: thread.id,
          agentId: agent.id,
          backend: agent.backend,
          resetAt,
          message: "5-hour usage window reached. Agent paused without auto-retry.",
        });
        logMockActivity({
          kind: "rate_limit",
          agentId: agent.id,
          agentName: agent.name,
          threadId: thread.id,
          backend: agent.backend,
          summary: "Rate limit hit — agent paused until reset",
          detail: { resetAt },
          inputTokens: null,
          outputTokens: null,
          costUsd: null,
        });
        emitComplianceSnapshot();
      },
      250,
    );
    return;
  }

  const needsApproval =
    !agent.autonomousMode &&
    (lower.includes("edit") || lower.includes("run") || lower.includes("write") || lower.includes("bash"));

  const finalizeAssistant = (
    finalText: string,
    thinkingText: string,
    toolCalls: Message["toolCalls"],
  ) => {
    const usage = {
      inputTokens: 640,
      outputTokens: Math.max(48, Math.round(finalText.length / 4)),
      cacheReadTokens: 180,
      cacheWriteTokens: 0,
      costUsd: 0.0038,
      durationMs: 1450,
    };
    const finalMessage: Message = {
      id: assistantMsgId,
      threadId: thread.id,
      role: "assistant",
      content: finalText,
      thinking: thinkingText,
      agentId: agent.id,
      agentName: agent.name,
      backend: agent.backend,
      attachments: [],
      toolCalls,
      usage,
      isError: false,
      createdAt: nowIso(),
    };
    mockState.messages[thread.id] = [
      ...(mockState.messages[thread.id] ?? []),
      finalMessage,
    ];
    thread.isRunning = false;
    thread.updatedAt = nowIso();
    setMockAgentStatus(agent.id, "idle", null);
    mockEmit(TAURI_EVENTS.STREAM, {
      type: "turn_completed",
      threadId: thread.id,
      agentId: agent.id,
      message: finalMessage,
      usage,
      cliSessionId: thread.cliSessionId ?? "mock-session-001",
    });
    logMockActivity({
      kind: "response",
      agentId: agent.id,
      agentName: agent.name,
      threadId: thread.id,
      backend: agent.backend,
      summary: finalText.slice(0, 96),
      detail: { messageId: assistantMsgId },
      inputTokens: usage.inputTokens,
      outputTokens: usage.outputTokens,
      costUsd: usage.costUsd,
    });
    emitComplianceSnapshot();
  };

  const thinkingText = `Inspecting ${agent.workspacePath} for: "${userPrompt.slice(0, 60)}"`;

  scheduleThreadTimer(
    thread.id,
    () => {
      mockEmit(TAURI_EVENTS.STREAM, {
        type: "thinking_delta",
        threadId: thread.id,
        agentId: agent.id,
        messageId: assistantMsgId,
        delta: thinkingText,
      });
    },
    140,
  );

  if (needsApproval) {
    scheduleThreadTimer(
      thread.id,
      () => {
        const reqId = makeId("apr");
        const toolCallId = makeId("tc");
        const req: ToolApprovalRequest = {
          requestId: reqId,
          threadId: thread.id,
          agentId: agent.id,
          agentName: agent.name,
          backend: agent.backend,
          toolName: lower.includes("run") || lower.includes("bash") ? "Bash" : "Edit",
          toolInput:
            lower.includes("run") || lower.includes("bash")
              ? { command: "npm test", cwd: agent.workspacePath }
              : {
                  file_path: `${agent.workspacePath}/src/index.ts`,
                  old_string: "Hello from",
                  new_string: "Welcome to",
                },
          category: "side_effect",
          description:
            lower.includes("run") || lower.includes("bash")
              ? "Execute `npm test` inside the agent workspace."
              : "Modify `src/index.ts` inside the agent workspace.",
          targetPaths: [`${agent.workspacePath}/src/index.ts`],
          status: "pending",
          createdAt: nowIso(),
        };
        mockState.pendingApprovals[reqId] = req;
        setMockAgentStatus(agent.id, "waiting_approval", null);
        mockEmit(TAURI_EVENTS.STREAM, {
          type: "tool_use",
          threadId: thread.id,
          agentId: agent.id,
          messageId: assistantMsgId,
          toolCall: {
            id: toolCallId,
            name: req.toolName,
            input: req.toolInput,
            output: null,
            isError: false,
            category: "side_effect",
            approvalStatus: "pending",
          },
        });
        mockEmit(TAURI_EVENTS.STREAM, {
          type: "approval_requested",
          request: req,
        });

        mockState.approvalResolvers[reqId] = (decision) => {
          delete mockState.pendingApprovals[reqId];
          delete mockState.approvalResolvers[reqId];
          const approved = decision.decision === "approve";
          const status = approved ? "approved" : "denied";
          mockEmit(TAURI_EVENTS.STREAM, {
            type: "approval_resolved",
            requestId: reqId,
            threadId: thread.id,
            status,
            reason: decision.reason ?? null,
          });
          setMockAgentStatus(agent.id, "running", null);
          const output = approved
            ? `Successfully executed ${req.toolName} within workspace.`
            : `User denied ${req.toolName}${decision.reason ? `: ${decision.reason}` : ""}.`;
          mockEmit(TAURI_EVENTS.STREAM, {
            type: "tool_result",
            threadId: thread.id,
            agentId: agent.id,
            messageId: assistantMsgId,
            toolCallId,
            output,
            isError: !approved,
          });
          logMockActivity({
            kind: "approval",
            agentId: agent.id,
            agentName: agent.name,
            threadId: thread.id,
            backend: agent.backend,
            summary: `${req.toolName} ${status}`,
            detail: { requestId: reqId, reason: decision.reason ?? null },
            inputTokens: null,
            outputTokens: null,
            costUsd: null,
          });
          const text = approved
            ? `Completed **${req.toolName}** inside \`${agent.workspacePath}\`.\n\n\`\`\`ts\nexport function greetWorkspace(name: string): string {\n  return \`Welcome to \${name}\`;\n}\n\`\`\``
            : `Understood — skipped **${req.toolName}**${decision.reason ? ` (${decision.reason})` : ""}. Let me know how you'd like to proceed.`;
          scheduleThreadTimer(
            thread.id,
            () => {
              mockEmit(TAURI_EVENTS.STREAM, {
                type: "text_delta",
                threadId: thread.id,
                agentId: agent.id,
                messageId: assistantMsgId,
                delta: text,
              });
              finalizeAssistant(text, thinkingText, [
                {
                  id: toolCallId,
                  name: req.toolName,
                  input: req.toolInput,
                  output,
                  isError: !approved,
                  category: "side_effect",
                  approvalStatus: status,
                },
              ]);
            },
            180,
          );
        };
      },
      300,
    );
    return;
  }

  const chunks = [
    `I reviewed your request (**"${userPrompt.slice(0, 80)}"**) inside \`${agent.workspacePath}\`.\n\n`,
    "### Summary\n",
    "- Workspace isolation is active (only files under your workspace are accessible).\n",
    "- Running via official **Claude Code** CLI protocol.\n\n",
    "```ts\nexport function status(): string {\n  return \"AgentDesk workspace ready\";\n}\n```",
  ];

  chunks.forEach((chunk, idx) => {
    scheduleThreadTimer(
      thread.id,
      () => {
        mockEmit(TAURI_EVENTS.STREAM, {
          type: "text_delta",
          threadId: thread.id,
          agentId: agent.id,
          messageId: assistantMsgId,
          delta: chunk,
        });
      },
      260 + idx * 140,
    );
  });

  scheduleThreadTimer(
    thread.id,
    () => {
      finalizeAssistant(chunks.join(""), thinkingText, []);
    },
    260 + chunks.length * 140 + 100,
  );
}

function createMockAgentsFromProposal(
  project: Project,
  specs: ProposedAgentSpec[],
): Agent[] {
  const ts = nowIso();
  const created: Agent[] = [];
  const channel = project.channelId
    ? mockState.channels.find((c) => c.id === project.channelId)
    : undefined;

  for (const spec of specs) {
    const allowedBackend = project.allowedBackends.includes(spec.backend)
      ? spec.backend
      : project.leadBackend;
    const existing = mockState.agents.find(
      (a) =>
        a.name.toLowerCase() === spec.name.toLowerCase() &&
        normalizeWorkspacePath(a.workspacePath) ===
          normalizeWorkspacePath(project.workspacePath),
    );
    if (existing) {
      if (channel && !channel.agentIds.includes(existing.id)) {
        channel.agentIds = [...channel.agentIds, existing.id];
      }
      continue;
    }

    const memFile = allowedBackend === "claude_code" ? "CLAUDE.md" : "AGENTS.md";
    const ws = normalizeWorkspacePath(project.workspacePath);
    const agent: Agent = {
      id: makeId("agent"),
      name: spec.name,
      avatar: spec.avatar || "🛠️|1",
      rolePrompt: spec.rolePrompt,
      backend: allowedBackend,
      model: spec.model || defaultModelForBackend(allowedBackend),
      workspacePath: ws,
      memoryFilePath: `${ws}/${memFile}`,
      toolConfig: {
        allowFilesRead: spec.allowFileRead,
        allowFilesWrite: spec.allowFileWrite,
        allowShell: spec.allowShell,
        allowWeb: spec.allowWeb,
        allowMcp: spec.allowMcp,
        allowedTools: [],
        disallowedTools: [],
      },
      autoApproveReadonly: spec.autoApproveReadonly,
      autonomousMode: spec.autonomousMode,
      status: "idle",
      rateLimitResetAt: null,
      createdAt: ts,
      updatedAt: ts,
    };
    mockState.agents = [...mockState.agents, agent];
    mockState.memoryFiles[agent.id] = project.sharedRules || `# ${memFile}\n`;
    created.push(agent);
    if (channel && !channel.agentIds.includes(agent.id)) {
      channel.agentIds = [...channel.agentIds, agent.id];
      channel.updatedAt = ts;
    }
  }

  return created;
}

function runMockProjectLead(
  project: Project,
  promptOverride?: string | null,
): Message {
  const channel = mockState.channels.find((c) => c.id === project.channelId);
  if (!channel) throw new Error(`Project channel not found: ${project.id}`);
  let thread = mockState.threads.find((t) => t.channelId === channel.id);
  const ts = nowIso();
  if (!thread) {
    thread = {
      id: makeId("thread"),
      title: `#${channel.name}`,
      kind: "channel",
      agentId: null,
      channelId: channel.id,
      cliSessionId: null,
      parentThreadId: null,
      unreadCount: 0,
      isRunning: false,
      createdAt: ts,
      updatedAt: ts,
    };
    mockState.threads = [...mockState.threads, thread];
    mockState.messages[thread.id] = [];
  }

  const leadAgent = mockState.agents.find((a) => a.id === project.leadAgentId);
  if (!leadAgent) throw new Error(`Project Team Lead not found: ${project.id}`);

  const kickoffContent =
    promptOverride?.trim() ||
    project.projectPrompt.trim() ||
    `Analyze project "${project.name}" and propose a specialist agent team.`;

  const userMsg: Message = {
    id: makeId("msg"),
    threadId: thread.id,
    role: "user",
    content: kickoffContent,
    thinking: null,
    agentId: null,
    agentName: null,
    backend: null,
    attachments: [],
    toolCalls: [],
    usage: null,
    isError: false,
    createdAt: ts,
  };
  mockState.messages[thread.id] = [
    ...(mockState.messages[thread.id] ?? []),
    userMsg,
  ];
  thread.updatedAt = ts;

  const secondaryBackend =
    project.allowedBackends.find((b) => b !== project.leadBackend) ??
    project.leadBackend;

  const proposedAgents: ProposedAgentSpec[] = [
    {
      name: "Frontend UI Engineer",
      avatar: "⚡|0",
      rolePrompt: `Build clean, responsive React + TypeScript interfaces for ${project.name} following the shared project rules.`,
      backend: project.leadBackend,
      model: project.leadModel || defaultModelForBackend(project.leadBackend),
      allowFileRead: true,
      allowFileWrite: true,
      allowShell: true,
      allowWeb: false,
      allowMcp: false,
      autoApproveReadonly: true,
      autonomousMode: false,
    },
    {
      name: "Backend & Data Engineer",
      avatar: "🛠️|1",
      rolePrompt: `Design state models, business logic, persistence, and unit tests for ${project.name} strictly inside the workspace.`,
      backend: secondaryBackend,
      model: defaultModelForBackend(secondaryBackend),
      allowFileRead: true,
      allowFileWrite: true,
      allowShell: true,
      allowWeb: true,
      allowMcp: false,
      autoApproveReadonly: true,
      autonomousMode: false,
    },
  ];

  const delegations = [
    {
      agentName: "Backend & Data Engineer",
      task: `Scaffold core data types, business rules, and unit tests for ${project.name}.`,
    },
    {
      agentName: "Frontend UI Engineer",
      task: `Implement primary screens and interactive flows for ${project.name}.`,
    },
  ];

  const leadMsgId = makeId("msg");
  const leadText = project.requireTeamPlanApproval
    ? `I analyzed **${project.name}** inside \`${project.workspacePath}\` and prepared a 2-specialist team plan using your allowed CLIs (\`${project.allowedBackends.join("`, `")}\`).\n\nPlease review and approve the **Team Plan** card below to create the specialist agents and begin delegation.`
    : `I analyzed **${project.name}** inside \`${project.workspacePath}\`, created **Frontend UI Engineer** and **Backend & Data Engineer**, and delegated initial tasks in **#${channel.name}**.`;

  mockEmit(TAURI_EVENTS.STREAM, {
    type: "agent_turn_started",
    threadId: thread.id,
    agentId: leadAgent.id,
    agentName: leadAgent.name,
    backend: leadAgent.backend,
    messageId: leadMsgId,
  });

  const assistantMsg: Message = {
    id: leadMsgId,
    threadId: thread.id,
    role: "assistant",
    content: leadText,
    thinking: `Reviewed project goal and allowed CLIs (${project.allowedBackends.join(", ")}).`,
    agentId: leadAgent.id,
    agentName: leadAgent.name,
    backend: leadAgent.backend,
    attachments: [],
    toolCalls: [],
    usage: {
      inputTokens: 520,
      outputTokens: 138,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      costUsd: 0.0029,
      durationMs: 920,
    },
    isError: false,
    createdAt: nowIso(),
  };

  mockState.messages[thread.id] = [
    ...(mockState.messages[thread.id] ?? []),
    assistantMsg,
  ];
  mockEmit(TAURI_EVENTS.STREAM, {
    type: "turn_completed",
    threadId: thread.id,
    agentId: leadAgent.id,
    message: assistantMsg,
    usage: assistantMsg.usage,
    cliSessionId: null,
  });

  const reqId = makeId("plan");
  if (project.requireTeamPlanApproval) {
    const proposal: TeamPlanProposal = {
      requestId: reqId,
      projectId: project.id,
      channelId: channel.id,
      threadId: thread.id,
      leadAgentId: leadAgent.id,
      leadAgentName: leadAgent.name,
      agents: proposedAgents,
      initialDelegations: delegations,
      summary: `Split ${project.name} into dedicated Frontend UI and Backend/Data workstreams inside ${project.workspacePath}.`,
      createdAt: nowIso(),
    };
    mockState.pendingTeamPlans[reqId] = proposal;
    mockEmit(TAURI_EVENTS.STREAM, {
      type: "team_plan_proposed",
      proposal,
    });
  } else {
    const createdAgents = createMockAgentsFromProposal(project, proposedAgents);
    mockEmit(TAURI_EVENTS.STREAM, {
      type: "team_plan_resolved",
      requestId: reqId,
      projectId: project.id,
      approved: true,
      createdAgents,
      reason: null,
    });
    mockEmit(TAURI_EVENTS.PROJECTS_UPDATED, [...mockState.projects]);
  }

  return userMsg;
}

function deleteExclusiveMockAgents(candidateIds: Iterable<string>): string[] {
  const uniqueCandidates: string[] = [];
  const seen = new Set<string>();
  for (const id of candidateIds) {
    if (id && !seen.has(id)) {
      seen.add(id);
      uniqueCandidates.push(id);
    }
  }
  if (uniqueCandidates.length === 0) return [];

  const referencedIds = new Set<string>();
  for (const project of mockState.projects) {
    if (project.leadAgentId) {
      referencedIds.add(project.leadAgentId);
    }
  }
  for (const channel of mockState.channels) {
    for (const aid of channel.agentIds) {
      referencedIds.add(aid);
    }
  }

  const existingAgentIds = new Set(mockState.agents.map((a) => a.id));
  const deletedAgentIds = uniqueCandidates.filter(
    (id) => existingAgentIds.has(id) && !referencedIds.has(id),
  );
  if (deletedAgentIds.length === 0) return [];

  const deletedSet = new Set(deletedAgentIds);
  mockState.agents = mockState.agents.filter((a) => !deletedSet.has(a.id));

  const removedThreadIds = mockState.threads
    .filter((t) => t.agentId !== null && deletedSet.has(t.agentId))
    .map((t) => t.id);
  const removedThreadSet = new Set(removedThreadIds);
  mockState.threads = mockState.threads.filter(
    (t) => !removedThreadSet.has(t.id),
  );

  for (const tid of removedThreadIds) {
    clearThreadTimers(tid);
    delete mockState.messages[tid];
  }
  for (const aid of deletedAgentIds) {
    delete mockState.memoryFiles[aid];
    delete mockState.workspaceSkills[aid];
  }
  mockState.schedules = mockState.schedules.filter(
    (s) => !deletedSet.has(s.agentId),
  );
  for (const [reqId, req] of Object.entries(mockState.pendingApprovals)) {
    if (deletedSet.has(req.agentId) || removedThreadSet.has(req.threadId)) {
      delete mockState.pendingApprovals[reqId];
      delete mockState.approvalResolvers[reqId];
    }
  }
  for (const [reqId, req] of Object.entries(mockState.pendingHandoffs)) {
    if (
      deletedSet.has(req.fromAgentId) ||
      deletedSet.has(req.toAgentId) ||
      removedThreadSet.has(req.threadId)
    ) {
      delete mockState.pendingHandoffs[reqId];
      delete mockState.handoffResolvers[reqId];
    }
  }
  emitComplianceSnapshot();
  return deletedAgentIds;
}

async function mockInvoke<K extends TauriCommandName>(
  command: K,
  rawArgs?: TauriCommandMap[K]["args"],
): Promise<TauriCommandMap[K]["result"]> {
  const args = (rawArgs ?? {}) as Record<string, unknown>;

  switch (command) {
    case TAURI_COMMANDS.LIST_AGENTS:
      return [...mockState.agents] as TauriCommandMap[K]["result"];

    case TAURI_COMMANDS.GET_AGENT: {
      const agent = mockState.agents.find((a) => a.id === args.agentId);
      if (!agent) throw new Error(`Agent not found: ${String(args.agentId)}`);
      return { ...agent } as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.CREATE_AGENT: {
      const input = args.input as CreateAgentInput;
      const ts = nowIso();
      const memFile = input.backend === "claude_code" ? "CLAUDE.md" : "AGENTS.md";
      const created: Agent = {
        id: makeId("agent"),
        name: input.name,
        avatar: input.avatar || "⚡|0",
        rolePrompt: input.rolePrompt,
        backend: input.backend,
        model: input.model || "default",
        workspacePath: input.workspacePath,
        memoryFilePath: `${input.workspacePath.replace(/\/$/, "")}/${memFile}`,
        toolConfig: input.toolConfig ?? {
          allowFilesRead: true,
          allowFilesWrite: true,
          allowShell: false,
          allowWeb: false,
          allowMcp: false,
          allowedTools: [],
          disallowedTools: [],
        },
        autoApproveReadonly: input.autoApproveReadonly ?? true,
        autonomousMode: input.autonomousMode ?? false,
        status: "idle",
        rateLimitResetAt: null,
        createdAt: ts,
        updatedAt: ts,
      };
      mockState.agents = [...mockState.agents, created];
      return created as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.UPDATE_AGENT: {
      const input = args.input as UpdateAgentInput;
      let updated: Agent | null = null;
      mockState.agents = mockState.agents.map((a) => {
        if (a.id !== input.id) return a;
        const nextBackend = input.backend ?? a.backend;
        const nextWs = input.workspacePath ?? a.workspacePath;
        const memFile = nextBackend === "claude_code" ? "CLAUDE.md" : "AGENTS.md";
        updated = {
          ...a,
          name: input.name ?? a.name,
          avatar: input.avatar ?? a.avatar,
          rolePrompt: input.rolePrompt ?? a.rolePrompt,
          backend: nextBackend,
          model: input.model ?? a.model,
          workspacePath: nextWs,
          memoryFilePath: `${nextWs.replace(/\/$/, "")}/${memFile}`,
          toolConfig: input.toolConfig ?? a.toolConfig,
          autoApproveReadonly: input.autoApproveReadonly ?? a.autoApproveReadonly,
          autonomousMode: input.autonomousMode ?? a.autonomousMode,
          updatedAt: nowIso(),
        };
        return updated;
      });
      if (!updated) throw new Error(`Agent not found: ${input.id}`);
      return updated as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_AGENT: {
      const agentId = String(args.agentId);
      mockState.agents = mockState.agents.filter((a) => a.id !== agentId);
      const removedThreads = mockState.threads
        .filter((t) => t.agentId === agentId)
        .map((t) => t.id);
      mockState.threads = mockState.threads.filter((t) => t.agentId !== agentId);
      for (const tid of removedThreads) {
        clearThreadTimers(tid);
        delete mockState.messages[tid];
      }
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.RESUME_RATE_LIMITED_AGENT: {
      const agentId = String(args.agentId);
      const found = mockState.agents.find((a) => a.id === agentId);
      if (!found) throw new Error(`Agent not found: ${agentId}`);
      setMockAgentStatus(agentId, "idle", null);
      emitComplianceSnapshot();
      const updated = mockState.agents.find((a) => a.id === agentId) ?? {
        ...found,
        status: "idle" as const,
        rateLimitResetAt: null,
      };
      return { ...updated } as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_THREADS: {
      const agentId = args.agentId as string | null | undefined;
      const list = agentId
        ? mockState.threads.filter((t) => t.agentId === agentId)
        : mockState.threads;
      return [...list] as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.CREATE_THREAD: {
      const input = args.input as CreateThreadInput;
      const ts = nowIso();
      const thread: Thread = {
        id: makeId("thread"),
        title: input.title?.trim() || "New Thread",
        kind: "direct",
        agentId: input.agentId,
        channelId: null,
        cliSessionId: null,
        parentThreadId: null,
        unreadCount: 0,
        isRunning: false,
        createdAt: ts,
        updatedAt: ts,
      };
      mockState.threads = [thread, ...mockState.threads];
      mockState.messages[thread.id] = [];
      return thread as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_THREAD: {
      const threadId = String(args.threadId);
      clearThreadTimers(threadId);
      mockState.threads = mockState.threads.filter((t) => t.id !== threadId);
      delete mockState.messages[threadId];
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.GET_THREAD_MESSAGES: {
      const threadId = String(args.threadId);
      let all = [...(mockState.messages[threadId] ?? [])];
      const beforeId = args.beforeId as string | null | undefined;
      if (beforeId) {
        const idx = all.findIndex((m) => m.id === beforeId);
        all = idx >= 0 ? all.slice(0, idx) : all;
      }
      const limit = args.limit as number | undefined;
      return (limit ? all.slice(-limit) : all) as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.SEND_MESSAGE: {
      const input = args.input as SendMessageInput;
      const thread = mockState.threads.find((t) => t.id === input.threadId);
      if (!thread) throw new Error(`Thread not found: ${input.threadId}`);
      const agent = mockState.agents.find((a) => a.id === thread.agentId);
      if (!agent) throw new Error("Agent not found for thread");

      const userMsg: Message = {
        id: makeId("msg"),
        threadId: thread.id,
        role: "user",
        content: input.content,
        thinking: null,
        agentId: null,
        agentName: null,
        backend: null,
        attachments: input.attachments ?? [],
        toolCalls: [],
        usage: null,
        isError: false,
        createdAt: nowIso(),
      };
      mockState.messages[thread.id] = [
        ...(mockState.messages[thread.id] ?? []),
        userMsg,
      ];
      if (thread.title === "New Thread") {
        thread.title = input.content.slice(0, 42);
      }
      thread.updatedAt = nowIso();

      logMockActivity({
        kind: "prompt",
        agentId: agent.id,
        agentName: agent.name,
        threadId: thread.id,
        backend: agent.backend,
        summary: input.content.slice(0, 96),
        detail: { attachments: (input.attachments ?? []).length },
        inputTokens: null,
        outputTokens: null,
        costUsd: null,
      });

      runMockTurn(thread, agent, input.content);
      return userMsg as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.STOP_THREAD: {
      const threadId = String(args.threadId);
      clearThreadTimers(threadId);
      const thread = mockState.threads.find((t) => t.id === threadId);
      if (thread) {
        thread.isRunning = false;
        if (thread.agentId) {
          setMockAgentStatus(thread.agentId, "idle", null);
          mockEmit(TAURI_EVENTS.STREAM, {
            type: "turn_stopped",
            threadId,
            agentId: thread.agentId,
            reason: "Stopped by user",
          });
        }
      }
      emitComplianceSnapshot();
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.RETRY_LAST_TURN: {
      const threadId = String(args.threadId);
      const thread = mockState.threads.find((t) => t.id === threadId);
      if (!thread) throw new Error(`Thread not found: ${threadId}`);
      const agent = mockState.agents.find((a) => a.id === thread.agentId);
      if (!agent) throw new Error("Agent not found");
      const msgs = mockState.messages[threadId] ?? [];
      let lastUserIdx = -1;
      for (let i = msgs.length - 1; i >= 0; i -= 1) {
        if (msgs[i].role === "user") {
          lastUserIdx = i;
          break;
        }
      }
      if (lastUserIdx === -1) throw new Error("No user turn to retry");
      const lastUser = msgs[lastUserIdx];
      mockState.messages[threadId] = msgs.slice(0, lastUserIdx + 1);
      runMockTurn(thread, agent, lastUser.content);
      return lastUser as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.FORK_THREAD: {
      const threadId = String(args.threadId);
      const title = args.title as string | null | undefined;
      const orig = mockState.threads.find((t) => t.id === threadId);
      if (!orig) throw new Error(`Thread not found: ${threadId}`);
      const ts = nowIso();
      const forked: Thread = {
        ...orig,
        id: makeId("thread"),
        title: title?.trim() || `${orig.title} (fork)`,
        parentThreadId: orig.id,
        unreadCount: 0,
        isRunning: false,
        createdAt: ts,
        updatedAt: ts,
      };
      mockState.threads = [forked, ...mockState.threads];
      mockState.messages[forked.id] = (mockState.messages[orig.id] ?? []).map((m) => ({
        ...m,
        id: makeId("msg"),
        threadId: forked.id,
      }));
      return forked as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.MARK_THREAD_READ: {
      const threadId = String(args.threadId);
      mockState.threads = mockState.threads.map((t) =>
        t.id === threadId ? { ...t, unreadCount: 0 } : t,
      );
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.RESPOND_TOOL_APPROVAL: {
      const decision = args.decision as ApprovalDecision;
      const resolver = mockState.approvalResolvers[decision.requestId];
      if (resolver) {
        resolver(decision);
      } else {
        delete mockState.pendingApprovals[decision.requestId];
      }
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_PENDING_APPROVALS: {
      const threadId = args.threadId as string | null | undefined;
      const list = Object.values(mockState.pendingApprovals);
      const filtered = threadId ? list.filter((p) => p.threadId === threadId) : list;
      return filtered as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.GET_BACKEND_STATUSES:
      return [...mockState.backendStatuses] as TauriCommandMap[K]["result"];

    case TAURI_COMMANDS.REFRESH_BACKEND_STATUS: {
      const backend = args.backend as BackendKind;
      const found =
        mockState.backendStatuses.find((b) => b.backend === backend) ??
        mockState.backendStatuses[0];
      mockEmit(TAURI_EVENTS.BACKEND_STATUS, found);
      return { ...found } as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.OPEN_BACKEND_LOGIN: {
      const backend = args.backend as BackendKind;
      mockState.backendStatuses = mockState.backendStatuses.map((b) =>
        b.backend === backend
          ? { ...b, authenticated: true, authAccountLabel: "local-terminal-auth" }
          : b,
      );
      const updated = mockState.backendStatuses.find((b) => b.backend === backend);
      if (updated) mockEmit(TAURI_EVENTS.BACKEND_STATUS, updated);
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.READ_AGENT_MEMORY: {
      const agentId = String(args.agentId);
      const agent = mockState.agents.find((a) => a.id === agentId);
      const fileName =
        agent?.backend === "claude_code" ? "CLAUDE.md" : "AGENTS.md";
      const content = mockState.memoryFiles[agentId] ?? "";
      const result: MemoryFileContent = {
        agentId,
        fileName,
        absolutePath:
          agent?.memoryFilePath ?? `/workspace/${fileName}`,
        content,
        exists: agentId in mockState.memoryFiles,
      };
      return result as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.WRITE_AGENT_MEMORY: {
      const agentId = String(args.agentId);
      const content = String(args.content ?? "");
      mockState.memoryFiles[agentId] = content;
      const agent = mockState.agents.find((a) => a.id === agentId);
      const fileName =
        agent?.backend === "claude_code" ? "CLAUDE.md" : "AGENTS.md";
      const result: MemoryFileContent = {
        agentId,
        fileName,
        absolutePath:
          agent?.memoryFilePath ?? `/workspace/${fileName}`,
        content,
        exists: true,
      };
      return result as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_WORKSPACE_FILES: {
      const relDir = String(args.relativeDir ?? "").replace(/^\/+|\/+$/g, "");
      const entries = MOCK_WORKSPACE_FILES[relDir] ?? [];
      return [...entries] as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.READ_WORKSPACE_FILE: {
      const agentId = String(args.agentId);
      const relPath = String(args.relativePath ?? "");
      if (relPath.includes("credential")) {
        throw new Error("Blocked by Compliance Path Guard: credential file access denied.");
      }
      const agent = mockState.agents.find((a) => a.id === agentId);
      const content =
        relPath === "CLAUDE.md" || relPath === "AGENTS.md"
          ? (mockState.memoryFiles[agentId] ?? "")
          : (MOCK_FILE_CONTENTS[relPath] ?? `// Preview of ${relPath}\n`);
      const res: WorkspaceFileContent = {
        path: relPath,
        absolutePath: `${agent?.workspacePath ?? "/workspace"}/${relPath}`,
        content,
        sizeBytes: content.length,
        truncated: false,
      };
      return res as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.STAGE_ATTACHMENTS: {
      const sourcePaths = (args.sourcePaths as string[]) ?? [];
      const staged: MessageAttachment[] = sourcePaths.map((p) => {
        const name = p.split(/[\\/]/).pop() || "file.txt";
        const isImg = /\.(png|jpe?g|gif|webp|svg)$/i.test(name);
        return {
          id: makeId("att"),
          originalName: name,
          storedPath: `.agentdesk/attachments/${name}`,
          mimeType: isImg ? "image/png" : "text/plain",
          sizeBytes: 2048,
          isImage: isImg,
        };
      });
      return staged as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_ACTIVITY_LOG: {
      const filter = args.filter as ActivityFilter | null | undefined;
      let list = [...mockState.activityLogs];
      if (filter?.agentId) list = list.filter((e) => e.agentId === filter.agentId);
      if (filter?.threadId) list = list.filter((e) => e.threadId === filter.threadId);
      if (filter?.backend) list = list.filter((e) => e.backend === filter.backend);
      if (filter?.kind) list = list.filter((e) => e.kind === filter.kind);
      if (filter?.search) {
        const q = filter.search.toLowerCase();
        list = list.filter(
          (e) =>
            e.summary.toLowerCase().includes(q) ||
            (e.agentName?.toLowerCase().includes(q) ?? false),
        );
      }
      if (filter?.limit) list = list.slice(0, filter.limit);
      return list as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.EXPORT_ACTIVITY_LOG_JSON: {
      const entries = await mockInvoke(TAURI_COMMANDS.LIST_ACTIVITY_LOG, {
        filter: (args.filter as ActivityFilter | null | undefined) ?? null,
      });
      return JSON.stringify(entries, null, 2) as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.GET_SETTINGS:
      return {
        ...mockState.settings,
        notifications: { ...mockState.settings.notifications },
      } as TauriCommandMap[K]["result"];

    case TAURI_COMMANDS.UPDATE_SETTINGS: {
      const next = args.settings as AppSettings;
      mockState.settings = {
        ...next,
        notifications: { ...next.notifications },
      };
      emitComplianceSnapshot();
      return {
        ...mockState.settings,
        notifications: { ...mockState.settings.notifications },
      } as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_BACKEND_MODELS: {
      const backend = args.backend as BackendKind;
      if (backend === "agy") {
        return [
          "gemini-4-neon-high",
          "gemini-4-neon-medium",
          "gemini-4-carbon-high",
          "gemini-4-hydrogen-high",
          "claude-sonnet-5-5-medium",
          "claude-opus-5-5-high",
        ] as TauriCommandMap[K]["result"];
      }
      if (backend === "gemini_cli") {
        return [
          "gemini-2.5-pro",
          "gemini-2.5-flash",
          "gemini-2.0-flash",
        ] as TauriCommandMap[K]["result"];
      }
      if (backend === "api_key") {
        return [
          "claude-sonnet-4-5",
          "claude-opus-4-1",
          "gemini-2.5-pro",
          "gemini-2.5-flash",
        ] as TauriCommandMap[K]["result"];
      }
      return ["default", "sonnet", "opus", "haiku"] as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.GET_BACKEND_QUOTAS:
      return [...mockState.backendQuotas] as TauriCommandMap[K]["result"];

    case TAURI_COMMANDS.LIST_CHANNELS:
      return [...mockState.channels] as TauriCommandMap[K]["result"];

    case TAURI_COMMANDS.GET_CHANNEL: {
      const channel = mockState.channels.find((c) => c.id === args.channelId);
      if (!channel) throw new Error(`Channel not found: ${String(args.channelId)}`);
      return { ...channel } as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.CREATE_CHANNEL: {
      const input = args.input as CreateChannelInput;
      const ts = nowIso();
      const channel: Channel = {
        id: makeId("channel"),
        name: input.name.trim(),
        description: input.description?.trim() ?? "",
        agentIds: input.agentIds ?? [],
        requireHandoffApproval: input.requireHandoffApproval ?? false,
        createdAt: ts,
        updatedAt: ts,
      };
      const chanThread: Thread = {
        id: makeId("thread"),
        title: `#${channel.name}`,
        kind: "channel",
        agentId: null,
        channelId: channel.id,
        cliSessionId: null,
        parentThreadId: null,
        unreadCount: 0,
        isRunning: false,
        createdAt: ts,
        updatedAt: ts,
      };
      mockState.channels = [...mockState.channels, channel];
      mockState.threads = [...mockState.threads, chanThread];
      mockState.messages[chanThread.id] = [];
      return channel as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.UPDATE_CHANNEL: {
      const input = args.input as UpdateChannelInput;
      let updated: Channel | null = null;
      mockState.channels = mockState.channels.map((c) => {
        if (c.id !== input.id) return c;
        updated = {
          ...c,
          name: input.name !== undefined && input.name !== null ? input.name.trim() : c.name,
          description:
            input.description !== undefined && input.description !== null
              ? input.description.trim()
              : c.description,
          agentIds:
            input.agentIds !== undefined && input.agentIds !== null
              ? input.agentIds
              : c.agentIds,
          requireHandoffApproval:
            input.requireHandoffApproval !== undefined &&
            input.requireHandoffApproval !== null
              ? input.requireHandoffApproval
              : c.requireHandoffApproval,
          updatedAt: nowIso(),
        };
        return updated;
      });
      if (!updated) throw new Error(`Channel not found: ${input.id}`);
      const nextName = (updated as Channel).name;
      mockState.threads = mockState.threads.map((t) =>
        t.channelId === input.id ? { ...t, title: `#${nextName}` } : t,
      );
      return updated as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_CHANNEL: {
      const channelId = String(args.channelId);
      const deleteAgents = args.deleteAgents === true;
      const targetChannel = mockState.channels.find((c) => c.id === channelId);
      const candidateAgentIds = targetChannel ? [...targetChannel.agentIds] : [];

      mockState.channels = mockState.channels.filter((c) => c.id !== channelId);
      mockState.projects = mockState.projects.map((p) =>
        p.channelId === channelId ? { ...p, channelId: null } : p,
      );
      const removedThreads = mockState.threads
        .filter((t) => t.channelId === channelId)
        .map((t) => t.id);
      const removedThreadSet = new Set(removedThreads);
      mockState.threads = mockState.threads.filter((t) => t.channelId !== channelId);
      for (const tid of removedThreads) {
        clearThreadTimers(tid);
        delete mockState.messages[tid];
      }
      for (const [reqId, req] of Object.entries(mockState.pendingApprovals)) {
        if (removedThreadSet.has(req.threadId)) {
          delete mockState.pendingApprovals[reqId];
          delete mockState.approvalResolvers[reqId];
        }
      }
      for (const [reqId, req] of Object.entries(mockState.pendingHandoffs)) {
        if (req.channelId === channelId || removedThreadSet.has(req.threadId)) {
          delete mockState.pendingHandoffs[reqId];
          delete mockState.handoffResolvers[reqId];
        }
      }
      for (const [reqId, plan] of Object.entries(mockState.pendingTeamPlans)) {
        if (plan.channelId === channelId || removedThreadSet.has(plan.threadId)) {
          delete mockState.pendingTeamPlans[reqId];
        }
      }
      const deletedAgentIds = deleteAgents
        ? deleteExclusiveMockAgents(candidateAgentIds)
        : [];
      return deletedAgentIds as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.GET_CHANNEL_THREAD: {
      const channelId = String(args.channelId);
      let thread = mockState.threads.find((t) => t.channelId === channelId);
      if (!thread) {
        const channel = mockState.channels.find((c) => c.id === channelId);
        const ts = nowIso();
        thread = {
          id: makeId("thread"),
          title: `#${channel?.name ?? "channel"}`,
          kind: "channel",
          agentId: null,
          channelId,
          cliSessionId: null,
          parentThreadId: null,
          unreadCount: 0,
          isRunning: false,
          createdAt: ts,
          updatedAt: ts,
        };
        mockState.threads = [...mockState.threads, thread];
        mockState.messages[thread.id] = [];
      }
      return { ...thread } as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.SEND_CHANNEL_MESSAGE: {
      const input = args.input as SendChannelMessageInput;
      const channel = mockState.channels.find((c) => c.id === input.channelId);
      if (!channel) throw new Error(`Channel not found: ${input.channelId}`);
      const thread = mockState.threads.find((t) => t.channelId === channel.id);
      if (!thread) throw new Error(`Channel thread not found: ${channel.id}`);

      const userMsg: Message = {
        id: makeId("msg"),
        threadId: thread.id,
        role: "user",
        content: input.content,
        thinking: null,
        agentId: null,
        agentName: null,
        backend: null,
        attachments: input.attachments ?? [],
        toolCalls: [],
        usage: null,
        isError: false,
        createdAt: nowIso(),
      };
      mockState.messages[thread.id] = [
        ...(mockState.messages[thread.id] ?? []),
        userMsg,
      ];
      thread.updatedAt = nowIso();

      const memberAgents = mockState.agents.filter((a) =>
        channel.agentIds.includes(a.id),
      );
      const lower = input.content.toLowerCase();
      const target =
        memberAgents.find(
          (a) =>
            lower.includes(`@${a.name.toLowerCase()}`) ||
            lower.includes(`@"${a.name.toLowerCase()}"`) ||
            lower.includes(`@${a.name.toLowerCase().replace(/\s+/g, "-")}`),
        ) ?? memberAgents[0];

      if (target) {
        const secondAgent = memberAgents.find((a) => a.id !== target.id) ?? null;
        const msgId = makeId("msg");
        thread.isRunning = true;
        setMockAgentStatus(target.id, "running", null);
        mockEmit(TAURI_EVENTS.STREAM, {
          type: "agent_turn_started",
          threadId: thread.id,
          agentId: target.id,
          agentName: target.name,
          backend: target.backend,
          messageId: msgId,
        });

        scheduleThreadTimer(
          thread.id,
          () => {
            const wantsHandoff = Boolean(secondAgent && lower.includes("handoff"));
            const replyText = wantsHandoff && secondAgent
              ? `Reviewed your request in **#${channel.name}**. Delegating follow-up to @"${secondAgent.name}" for verification.`
              : `Received in **#${channel.name}** via **${target.backend}**. Ready to collaborate with other channel members via \`@mention\`.`;
            mockEmit(TAURI_EVENTS.STREAM, {
              type: "text_delta",
              threadId: thread.id,
              agentId: target.id,
              messageId: msgId,
              delta: replyText,
            });
            const assistantMsg: Message = {
              id: msgId,
              threadId: thread.id,
              role: "assistant",
              content: replyText,
              thinking: null,
              agentId: target.id,
              agentName: target.name,
              backend: target.backend,
              attachments: [],
              toolCalls: [],
              usage: {
                inputTokens: 280,
                outputTokens: 64,
                cacheReadTokens: 0,
                cacheWriteTokens: 0,
                costUsd: 0.0012,
                durationMs: 740,
              },
              isError: false,
              createdAt: nowIso(),
            };
            mockState.messages[thread.id] = [
              ...(mockState.messages[thread.id] ?? []),
              assistantMsg,
            ];
            thread.isRunning = false;
            setMockAgentStatus(target.id, "idle", null);
            mockEmit(TAURI_EVENTS.STREAM, {
              type: "turn_completed",
              threadId: thread.id,
              agentId: target.id,
              message: assistantMsg,
              usage: assistantMsg.usage,
              cliSessionId: null,
            });

            if (wantsHandoff && secondAgent) {
              const reqId = makeId("ho");
              const req: ChannelHandoffRequest = {
                requestId: reqId,
                channelId: channel.id,
                threadId: thread.id,
                fromAgentId: target.id,
                fromAgentName: target.name,
                toAgentId: secondAgent.id,
                toAgentName: secondAgent.name,
                promptExcerpt: replyText,
                hopDepth: 1,
                maxHops: mockState.settings.maxDelegationDepth,
                reason: "Channel requires user approval before agent-to-agent handoff.",
                createdAt: nowIso(),
              };
              mockState.pendingHandoffs[reqId] = req;
              mockEmit(TAURI_EVENTS.STREAM, {
                type: "handoff_requested",
                request: req,
              });
              mockState.handoffResolvers[reqId] = (decision) => {
                delete mockState.pendingHandoffs[reqId];
                delete mockState.handoffResolvers[reqId];
                mockEmit(TAURI_EVENTS.STREAM, {
                  type: "handoff_resolved",
                  requestId: reqId,
                  channelId: channel.id,
                  approved: decision.approve,
                  reason: decision.approve ? null : "Stopped by user",
                });
                if (decision.approve) {
                  const hopMsgId = makeId("msg");
                  mockEmit(TAURI_EVENTS.STREAM, {
                    type: "agent_turn_started",
                    threadId: thread.id,
                    agentId: secondAgent.id,
                    agentName: secondAgent.name,
                    backend: secondAgent.backend,
                    messageId: hopMsgId,
                  });
                  scheduleThreadTimer(
                    thread.id,
                    () => {
                      const hopText = `Picked up handoff from **${target.name}** — verification complete inside workspace.`;
                      const hopMsg: Message = {
                        id: hopMsgId,
                        threadId: thread.id,
                        role: "assistant",
                        content: hopText,
                        thinking: null,
                        agentId: secondAgent.id,
                        agentName: secondAgent.name,
                        backend: secondAgent.backend,
                        attachments: [],
                        toolCalls: [],
                        usage: null,
                        isError: false,
                        createdAt: nowIso(),
                      };
                      mockState.messages[thread.id] = [
                        ...(mockState.messages[thread.id] ?? []),
                        hopMsg,
                      ];
                      mockEmit(TAURI_EVENTS.STREAM, {
                        type: "turn_completed",
                        threadId: thread.id,
                        agentId: secondAgent.id,
                        message: hopMsg,
                        usage: null,
                        cliSessionId: null,
                      });
                    },
                    260,
                  );
                }
              };
            }
          },
          280,
        );
      }

      return userMsg as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.RESPOND_CHANNEL_HANDOFF: {
      const decision = args.decision as ChannelHandoffDecision;
      const resolver = mockState.handoffResolvers[decision.requestId];
      if (resolver) {
        resolver(decision);
      } else {
        delete mockState.pendingHandoffs[decision.requestId];
        mockEmit(TAURI_EVENTS.STREAM, {
          type: "handoff_resolved",
          requestId: decision.requestId,
          channelId: decision.channelId,
          approved: decision.approve,
          reason: null,
        });
      }
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_PENDING_HANDOFFS: {
      const channelId = args.channelId as string | null | undefined;
      const list = Object.values(mockState.pendingHandoffs);
      const filtered = channelId
        ? list.filter((h) => h.channelId === channelId)
        : list;
      return filtered as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_MCP_SERVERS: {
      const backend = args.backend as BackendKind;
      return mockState.mcpServers.filter(
        (s) => s.backend === backend,
      ) as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.ADD_MCP_SERVER: {
      const input = args.input as AddMcpServerInput;
      const entry: McpServerEntry = {
        name: input.name.trim(),
        backend: input.backend,
        transport: input.transport || "stdio",
        commandOrUrl: input.commandOrUrl.trim(),
        args: input.args ?? [],
        enabled: true,
        scope: input.workspacePath ? "project" : "user",
        status: "configured",
      };
      mockState.mcpServers = [
        ...mockState.mcpServers.filter(
          (s) => !(s.backend === entry.backend && s.name === entry.name),
        ),
        entry,
      ];
      return entry as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.REMOVE_MCP_SERVER: {
      const backend = args.backend as BackendKind;
      const name = String(args.name);
      mockState.mcpServers = mockState.mcpServers.filter(
        (s) => !(s.backend === backend && s.name === name),
      );
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.TOGGLE_MCP_SERVER: {
      const backend = args.backend as BackendKind;
      const name = String(args.name);
      const enabled = Boolean(args.enabled);
      if (backend === "claude_code") {
        throw new Error("Enable/disable toggle is only supported on agy CLI.");
      }
      mockState.mcpServers = mockState.mcpServers.map((s) =>
        s.backend === backend && s.name === name
          ? { ...s, enabled, status: enabled ? "enabled" : "disabled" }
          : s,
      );
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_WORKSPACE_SKILLS: {
      const agentId = String(args.agentId);
      const items = mockState.workspaceSkills[agentId] ?? [];
      return items.map((i) => ({ ...i.entry })) as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.READ_WORKSPACE_SKILL: {
      const agentId = String(args.agentId);
      const rel = String(args.relativePath);
      const found = (mockState.workspaceSkills[agentId] ?? []).find(
        (i) => i.entry.relativePath === rel,
      );
      if (!found) throw new Error(`Skill not found: ${rel}`);
      return found.content as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.SAVE_WORKSPACE_SKILL: {
      const input = args.input as SaveSkillInput;
      const agent = mockState.agents.find((a) => a.id === input.agentId);
      const slug = input.name
        .trim()
        .toLowerCase()
        .replace(/[^a-z0-9-_]+/g, "-");
      const dir =
        input.backendDir ??
        (agent?.backend === "claude_code"
          ? ".claude/skills"
          : agent?.backend === "gemini_cli"
            ? ".gemini/skills"
            : ".agents/skills");
      const relPath = `${dir}/${slug}/SKILL.md`;
      const descMatch = /^description:\s*(.+)$/m.exec(input.content);
      const entry: SkillEntry = {
        id: `skill-${slug}`,
        name: slug,
        description: descMatch ? descMatch[1].trim() : "",
        relativePath: relPath,
        absolutePath: `${agent?.workspacePath ?? "/workspace"}/${relPath}`,
        backendDir: dir,
        sizeBytes: input.content.length,
      };
      const existing = mockState.workspaceSkills[input.agentId] ?? [];
      mockState.workspaceSkills[input.agentId] = [
        ...existing.filter((i) => i.entry.relativePath !== relPath),
        { entry, content: input.content },
      ];
      return entry as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_WORKSPACE_SKILL: {
      const agentId = String(args.agentId);
      const rel = String(args.relativePath);
      mockState.workspaceSkills[agentId] = (
        mockState.workspaceSkills[agentId] ?? []
      ).filter((i) => i.entry.relativePath !== rel);
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_SCHEDULES:
      return [...mockState.schedules] as TauriCommandMap[K]["result"];

    case TAURI_COMMANDS.CREATE_SCHEDULE: {
      const input = args.input as CreateScheduleInput;
      const ts = nowIso();
      const sched: Schedule = {
        id: makeId("sched"),
        name: input.name.trim(),
        agentId: input.agentId,
        threadId: input.threadId ?? null,
        prompt: input.prompt.trim(),
        cronExpr: input.cronExpr.trim(),
        enabled: input.enabled ?? true,
        lastRunAt: null,
        nextRunAt: new Date(Date.now() + 60 * 60 * 1000).toISOString(),
        createdAt: ts,
        updatedAt: ts,
      };
      mockState.schedules = [sched, ...mockState.schedules];
      mockEmit(TAURI_EVENTS.SCHEDULES_UPDATED, [...mockState.schedules]);
      return sched as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.UPDATE_SCHEDULE: {
      const input = args.input as UpdateScheduleInput;
      let updated: Schedule | null = null;
      mockState.schedules = mockState.schedules.map((s) => {
        if (s.id !== input.id) return s;
        updated = {
          ...s,
          name: input.name !== undefined && input.name !== null ? input.name : s.name,
          prompt:
            input.prompt !== undefined && input.prompt !== null
              ? input.prompt
              : s.prompt,
          cronExpr:
            input.cronExpr !== undefined && input.cronExpr !== null
              ? input.cronExpr
              : s.cronExpr,
          enabled:
            input.enabled !== undefined && input.enabled !== null
              ? input.enabled
              : s.enabled,
          updatedAt: nowIso(),
        };
        return updated;
      });
      if (!updated) throw new Error(`Schedule not found: ${input.id}`);
      mockEmit(TAURI_EVENTS.SCHEDULES_UPDATED, [...mockState.schedules]);
      return updated as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_SCHEDULE: {
      const id = String(args.scheduleId);
      mockState.schedules = mockState.schedules.filter((s) => s.id !== id);
      mockEmit(TAURI_EVENTS.SCHEDULES_UPDATED, [...mockState.schedules]);
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.RUN_SCHEDULE_NOW: {
      const id = String(args.scheduleId);
      const sched = mockState.schedules.find((s) => s.id === id);
      if (!sched) throw new Error(`Schedule not found: ${id}`);
      const ts = nowIso();
      const overCap =
        mockState.dailyScheduledRunsUsed >= mockState.settings.dailyScheduleCap;
      if (!overCap) {
        mockState.dailyScheduledRunsUsed += 1;
      }
      mockState.schedules = mockState.schedules.map((s) =>
        s.id === id ? { ...s, lastRunAt: ts, updatedAt: ts } : s,
      );
      const item: InboxItem = {
        id: makeId("inbox"),
        kind: overCap ? "cap_reached" : "schedule",
        title: overCap
          ? `${sched.name} paused — daily cap reached`
          : `${sched.name} completed`,
        body: overCap
          ? `Reached daily cap (${mockState.dailyScheduledRunsUsed}/${mockState.settings.dailyScheduleCap}). Consider enabling the optional API-Key adapter.`
          : `Executed prompt: "${sched.prompt.slice(0, 100)}"`,
        agentId: sched.agentId,
        threadId: sched.threadId,
        read: false,
        createdAt: ts,
      };
      mockState.inboxItems = [item, ...mockState.inboxItems];
      mockEmit(TAURI_EVENTS.SCHEDULES_UPDATED, [...mockState.schedules]);
      mockEmit(TAURI_EVENTS.INBOX_UPDATED, item);
      emitComplianceSnapshot();
      return item as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_INBOX: {
      const unreadOnly = Boolean(args.unreadOnly);
      const list = unreadOnly
        ? mockState.inboxItems.filter((i) => !i.read)
        : mockState.inboxItems;
      return [...list] as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.MARK_INBOX_READ: {
      const itemId = String(args.itemId);
      mockState.inboxItems = mockState.inboxItems.map((i) =>
        i.id === itemId ? { ...i, read: true } : i,
      );
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.MARK_ALL_INBOX_READ: {
      mockState.inboxItems = mockState.inboxItems.map((i) => ({
        ...i,
        read: true,
      }));
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_INBOX_ITEM: {
      const itemId = String(args.itemId);
      mockState.inboxItems = mockState.inboxItems.filter((i) => i.id !== itemId);
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_API_KEY_STATUSES: {
      const statuses: ApiKeyStatus[] = [
        {
          provider: "anthropic",
          configured: mockState.apiKeysConfigured.anthropic,
          label: "Anthropic Console",
        },
        {
          provider: "google_ai_studio",
          configured: mockState.apiKeysConfigured.google_ai_studio,
          label: "Google AI Studio",
        },
      ];
      return statuses as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.SET_API_KEY: {
      const provider = args.provider as ApiKeyProvider;
      const key = String(args.apiKey ?? "").trim();
      if (!key) throw new Error("API key cannot be empty.");
      mockState.apiKeysConfigured[provider] = true;
      mockState.backendStatuses = mockState.backendStatuses.map((b) =>
        b.backend === "api_key"
          ? { ...b, authenticated: true, authAccountLabel: "keychain" }
          : b,
      );
      const status: ApiKeyStatus = {
        provider,
        configured: true,
        label:
          provider === "anthropic" ? "Anthropic Console" : "Google AI Studio",
      };
      return status as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_API_KEY: {
      const provider = args.provider as ApiKeyProvider;
      mockState.apiKeysConfigured[provider] = false;
      const anyConfigured =
        mockState.apiKeysConfigured.anthropic ||
        mockState.apiKeysConfigured.google_ai_studio;
      mockState.backendStatuses = mockState.backendStatuses.map((b) =>
        b.backend === "api_key"
          ? {
              ...b,
              authenticated: anyConfigured,
              authAccountLabel: anyConfigured ? "keychain" : null,
            }
          : b,
      );
      const status: ApiKeyStatus = {
        provider,
        configured: false,
        label:
          provider === "anthropic" ? "Anthropic Console" : "Google AI Studio",
      };
      return status as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.GET_COMPLIANCE_STATUS: {
      const activeSessions = mockState.threads.filter((t) => t.isRunning).length;
      const rateLimitedAgents: Record<string, string> = {};
      for (const a of mockState.agents) {
        if (a.status === "rate_limited" && a.rateLimitResetAt) {
          rateLimitedAgents[a.id] = a.rateLimitResetAt;
        }
      }
      const status: ComplianceStatus = {
        activeSessions,
        concurrencyCap: mockState.settings.concurrencyCap,
        dailyScheduledRunsUsed: mockState.dailyScheduledRunsUsed,
        dailyScheduleCap: mockState.settings.dailyScheduleCap,
        showApiKeyBanner: mockState.settings.dailyScheduleCap > 5,
        rateLimitedAgents,
      };
      return status as TauriCommandMap[K]["result"];
    }

    // Milestone 4: Projects, Autonomous Team Planning & Cross-CLI Shared Skills
    case TAURI_COMMANDS.LIST_PROJECTS:
      return [...mockState.projects] as TauriCommandMap[K]["result"];

    case TAURI_COMMANDS.GET_PROJECT: {
      const projectId = String(args.projectId);
      const project = mockState.projects.find((p) => p.id === projectId);
      if (!project) throw new Error(`Project not found: ${projectId}`);
      return { ...project } as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.CREATE_PROJECT: {
      const input = args.input as CreateProjectInput;
      const name = input.name.trim();
      const ws = normalizeWorkspacePath(input.workspacePath);
      if (!name) throw new Error("Project name is required.");
      if (!ws) throw new Error("Workspace folder path is required.");

      const allowedBackends: BackendKind[] =
        input.allowedBackends && input.allowedBackends.length > 0
          ? [...new Set([...input.allowedBackends, input.leadBackend])]
          : [input.leadBackend];
      const leadModel =
        input.leadModel?.trim() || defaultModelForBackend(input.leadBackend);
      const ts = nowIso();

      const leadMemFile =
        input.leadBackend === "claude_code" ? "CLAUDE.md" : "AGENTS.md";
      const leadAgent: Agent = {
        id: makeId("agent"),
        name: `${name} Lead`,
        avatar: "🧭|4",
        rolePrompt: `You are the Team Lead for project "${name}". Plan the architecture, propose specialist agents strictly using the project's allowed CLIs (${allowedBackends.join(", ")}), and delegate work clearly.`,
        backend: input.leadBackend,
        model: leadModel,
        workspacePath: ws,
        memoryFilePath: `${ws}/${leadMemFile}`,
        toolConfig: {
          allowFilesRead: true,
          allowFilesWrite: true,
          allowShell: true,
          allowWeb: true,
          allowMcp: false,
          allowedTools: [],
          disallowedTools: [],
        },
        autoApproveReadonly: true,
        autonomousMode: false,
        status: "idle",
        rateLimitResetAt: null,
        createdAt: ts,
        updatedAt: ts,
      };
      mockState.agents = [...mockState.agents, leadAgent];
      mockState.memoryFiles[leadAgent.id] =
        input.sharedRules?.trim() || `# ${name} Shared Project Rules\n`;

      const channelName = slugifyName(name);
      const channel: Channel = {
        id: makeId("channel"),
        name: channelName,
        description: input.description?.trim() || input.projectPrompt?.trim() || "",
        agentIds: [leadAgent.id],
        requireHandoffApproval: false,
        createdAt: ts,
        updatedAt: ts,
      };
      const chanThread: Thread = {
        id: makeId("thread"),
        title: `#${channel.name}`,
        kind: "channel",
        agentId: null,
        channelId: channel.id,
        cliSessionId: null,
        parentThreadId: null,
        unreadCount: 0,
        isRunning: false,
        createdAt: ts,
        updatedAt: ts,
      };
      mockState.channels = [...mockState.channels, channel];
      mockState.threads = [...mockState.threads, chanThread];
      mockState.messages[chanThread.id] = [];

      const project: Project = {
        id: makeId("project"),
        name,
        description: input.description?.trim() ?? "",
        workspacePath: ws,
        projectPrompt: input.projectPrompt?.trim() ?? "",
        sharedRules: input.sharedRules?.trim() ?? "",
        allowedBackends,
        leadBackend: input.leadBackend,
        leadModel,
        leadAgentId: leadAgent.id,
        channelId: channel.id,
        requireTeamPlanApproval: input.requireTeamPlanApproval ?? false,
        createdAt: ts,
        updatedAt: ts,
      };
      mockState.projects = [project, ...mockState.projects];
      mockEmit(TAURI_EVENTS.PROJECTS_UPDATED, [...mockState.projects]);

      if (input.autoLaunch) {
        runMockProjectLead(project, project.projectPrompt);
      }

      return project as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.UPDATE_PROJECT: {
      const input = args.input as UpdateProjectInput;
      let updated: Project | null = null;
      const ts = nowIso();
      mockState.projects = mockState.projects.map((p) => {
        if (p.id !== input.id) return p;
        const nextLeadBackend = input.leadBackend ?? p.leadBackend;
        const rawAllowed = input.allowedBackends ?? p.allowedBackends;
        const nextAllowed = rawAllowed.includes(nextLeadBackend)
          ? rawAllowed
          : [...rawAllowed, nextLeadBackend];
        updated = {
          ...p,
          name: input.name !== undefined && input.name !== null ? input.name.trim() : p.name,
          description:
            input.description !== undefined && input.description !== null
              ? input.description.trim()
              : p.description,
          projectPrompt:
            input.projectPrompt !== undefined && input.projectPrompt !== null
              ? input.projectPrompt.trim()
              : p.projectPrompt,
          sharedRules:
            input.sharedRules !== undefined && input.sharedRules !== null
              ? input.sharedRules
              : p.sharedRules,
          allowedBackends: nextAllowed,
          leadBackend: nextLeadBackend,
          leadModel:
            input.leadModel !== undefined && input.leadModel !== null
              ? input.leadModel.trim() || defaultModelForBackend(nextLeadBackend)
              : p.leadModel,
          requireTeamPlanApproval:
            input.requireTeamPlanApproval !== undefined &&
            input.requireTeamPlanApproval !== null
              ? input.requireTeamPlanApproval
              : p.requireTeamPlanApproval,
          updatedAt: ts,
        };
        return updated;
      });
      if (!updated) throw new Error(`Project not found: ${input.id}`);
      const proj = updated as Project;
      if (proj.leadAgentId) {
        const leadMemFile =
          proj.leadBackend === "claude_code" ? "CLAUDE.md" : "AGENTS.md";
        mockState.agents = mockState.agents.map((a) =>
          a.id === proj.leadAgentId
            ? {
                ...a,
                backend: proj.leadBackend,
                model: proj.leadModel,
                memoryFilePath: `${proj.workspacePath}/${leadMemFile}`,
                updatedAt: ts,
              }
            : a,
        );
        mockState.memoryFiles[proj.leadAgentId] = proj.sharedRules;
      }
      mockEmit(TAURI_EVENTS.PROJECTS_UPDATED, [...mockState.projects]);
      return proj as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_PROJECT: {
      const projectId = String(args.projectId);
      const deleteAgents = args.deleteAgents === true;
      const target = mockState.projects.find((p) => p.id === projectId);
      const candidateAgentIds: string[] = [];
      if (target?.leadAgentId) {
        candidateAgentIds.push(target.leadAgentId);
      }
      if (target?.channelId) {
        const linkedChannel = mockState.channels.find(
          (c) => c.id === target.channelId,
        );
        if (linkedChannel) {
          candidateAgentIds.push(...linkedChannel.agentIds);
        }
      }

      mockState.projects = mockState.projects.filter((p) => p.id !== projectId);
      for (const [reqId, plan] of Object.entries(mockState.pendingTeamPlans)) {
        if (plan.projectId === projectId) {
          delete mockState.pendingTeamPlans[reqId];
        }
      }
      if (target?.channelId) {
        const channelId = target.channelId;
        mockState.channels = mockState.channels.filter((c) => c.id !== channelId);
        const removedThreads = mockState.threads
          .filter((t) => t.channelId === channelId)
          .map((t) => t.id);
        const removedThreadSet = new Set(removedThreads);
        mockState.threads = mockState.threads.filter((t) => t.channelId !== channelId);
        for (const tid of removedThreads) {
          clearThreadTimers(tid);
          delete mockState.messages[tid];
        }
        for (const [reqId, req] of Object.entries(mockState.pendingApprovals)) {
          if (removedThreadSet.has(req.threadId)) {
            delete mockState.pendingApprovals[reqId];
            delete mockState.approvalResolvers[reqId];
          }
        }
        for (const [reqId, req] of Object.entries(mockState.pendingHandoffs)) {
          if (req.channelId === channelId || removedThreadSet.has(req.threadId)) {
            delete mockState.pendingHandoffs[reqId];
            delete mockState.handoffResolvers[reqId];
          }
        }
      }
      const deletedAgentIds = deleteAgents
        ? deleteExclusiveMockAgents(candidateAgentIds)
        : [];
      mockEmit(TAURI_EVENTS.PROJECTS_UPDATED, [...mockState.projects]);
      return deletedAgentIds as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LAUNCH_PROJECT_LEAD: {
      const projectId = String(args.projectId);
      const prompt = (args.prompt as string | null | undefined) ?? null;
      const project = mockState.projects.find((p) => p.id === projectId);
      if (!project) throw new Error(`Project not found: ${projectId}`);
      const userMsg = runMockProjectLead(project, prompt);
      return userMsg as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.RESPOND_TEAM_PLAN: {
      const decision = args.decision as TeamPlanDecision;
      const proposal = mockState.pendingTeamPlans[decision.requestId];
      delete mockState.pendingTeamPlans[decision.requestId];

      let createdAgents: Agent[] = [];
      if (decision.approve && proposal) {
        const project = mockState.projects.find(
          (p) => p.id === decision.projectId,
        );
        if (project) {
          createdAgents = createMockAgentsFromProposal(project, proposal.agents);
        }
      }

      mockEmit(TAURI_EVENTS.STREAM, {
        type: "team_plan_resolved",
        requestId: decision.requestId,
        projectId: decision.projectId,
        approved: decision.approve,
        createdAgents,
        reason: decision.approve ? null : "Rejected by user",
      });
      if (createdAgents.length > 0) {
        mockEmit(TAURI_EVENTS.PROJECTS_UPDATED, [...mockState.projects]);
      }
      return createdAgents as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_PENDING_TEAM_PLANS: {
      const projectId = args.projectId as string | null | undefined;
      const list = Object.values(mockState.pendingTeamPlans);
      const filtered = projectId
        ? list.filter((p) => p.projectId === projectId)
        : list;
      return filtered as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.LIST_SHARED_SKILLS: {
      const ws = normalizeWorkspacePath(String(args.workspacePath ?? ""));
      const list = mockState.sharedSkills[ws] ?? [];
      return list.map((s) => ({
        ...s,
        syncedDirs: [...s.syncedDirs],
      })) as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.SAVE_SHARED_SKILL: {
      const input = args.input as SaveSharedSkillInput;
      const ws = normalizeWorkspacePath(input.workspacePath);
      if (!ws) throw new Error("Workspace path is required.");
      const name = input.name.trim();
      if (!name) throw new Error("Skill name is required.");
      const slug = input.slug?.trim() ? slugifyName(input.slug) : slugifyName(name);
      const saved: SharedProjectSkill = {
        slug,
        name,
        description: input.description?.trim() ?? "",
        content: input.content,
        syncedDirs: [...ALL_SHARED_SKILL_DIRS],
        allClisSynced: true,
        updatedAt: nowIso(),
      };
      const existing = mockState.sharedSkills[ws] ?? [];
      mockState.sharedSkills[ws] = [
        saved,
        ...existing.filter((s) => s.slug !== slug),
      ];
      return {
        ...saved,
        syncedDirs: [...saved.syncedDirs],
      } as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.DELETE_SHARED_SKILL: {
      const ws = normalizeWorkspacePath(String(args.workspacePath ?? ""));
      const slug = String(args.slug ?? "");
      mockState.sharedSkills[ws] = (mockState.sharedSkills[ws] ?? []).filter(
        (s) => s.slug !== slug,
      );
      return undefined as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.SYNC_ALL_SHARED_SKILLS: {
      const ws = normalizeWorkspacePath(String(args.workspacePath ?? ""));
      const ts = nowIso();
      const updated = (mockState.sharedSkills[ws] ?? []).map((s) => ({
        ...s,
        syncedDirs: [...ALL_SHARED_SKILL_DIRS],
        allClisSynced: true,
        updatedAt: ts,
      }));
      mockState.sharedSkills[ws] = updated;
      return updated.map((s) => ({
        ...s,
        syncedDirs: [...s.syncedDirs],
      })) as TauriCommandMap[K]["result"];
    }

    case TAURI_COMMANDS.PLAN_DISPATCH_WAVE:
    case TAURI_COMMANDS.LIST_TASK_WORKTREES:
    case TAURI_COMMANDS.CREATE_TASK_WORKTREE:
    case TAURI_COMMANDS.REMOVE_TASK_WORKTREE:
    case TAURI_COMMANDS.LIST_STUDIO_LEASES:
    case TAURI_COMMANDS.RELEASE_STUDIO_SLOT:
    case TAURI_COMMANDS.LIST_PULL_REQUESTS:
    case TAURI_COMMANDS.MERGE_PULL_REQUEST:
    case TAURI_COMMANDS.UPDATE_PULL_REQUEST_BRANCH:
    case TAURI_COMMANDS.SET_AGENT_PAUSED:
    case TAURI_COMMANDS.AGENT_USAGE_SUMMARY:
    case TAURI_COMMANDS.CREATE_DAILY_SUMMARY:
      throw new Error(
        "Dispatch and git worktrees need the AgentDesk desktop app (not available in browser preview).",
      );

    default:
      throw new Error(`Unsupported IPC command: ${String(command)}`);
  }
}
