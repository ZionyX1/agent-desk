import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  TAURI_COMMANDS,
  TAURI_EVENTS,
  type ActivityFilter,
  type ActivityLogEntry,
  type Agent,
  type ApiKeyProvider,
  type ApiKeyStatus,
  type AppSettings,
  type ApprovalDecisionKind,
  type BackendKind,
  type BackendQuota,
  type BackendStatus,
  type Channel,
  type ChannelHandoffRequest,
  type ComplianceStatus,
  type CreateAgentInput,
  type CreateChannelInput,
  type CreateProjectInput,
  type CreateScheduleInput,
  type InboxItem,
  type Locale,
  type MemoryFileContent,
  type Message,
  type MessageAttachment,
  type Project,
  type Schedule,
  type StreamEvent,
  type TeamPlanProposal,
  type Thread,
  type ToolApprovalRequest,
  type ToolCallInfo,
  type UpdateAgentInput,
  type UpdateChannelInput,
  type UpdateProjectInput,
  type UpdateScheduleInput,
} from "@/types/ipc";
import { createTranslator, type TranslationKey } from "@/i18n";
import {
  invokeCommand,
  isTauriRuntime,
  listenEvent,
} from "./tauri";
import {
  buildAppError,
  extractErrorMessage,
  isStaleRequestError,
  type AppError,
  type ErrorContextInput,
} from "./errors";

export type RightPanelTab = "activity" | "memory" | "files";
export type SettingsTab = "general" | "usageCaps" | "apiKeys" | "compliance";

export interface StreamingDraft {
  messageId: string;
  agentId: string;
  agentName?: string;
  backend?: BackendKind;
  content: string;
  thinking: string;
  toolCalls: ToolCallInfo[];
}

export interface RateLimitNotice {
  threadId: string;
  agentId: string;
  backend: BackendKind;
  resetAt: string | null;
  message: string;
}

export interface TeamPlanBanner {
  requestId: string;
  projectId: string;
  approved: boolean;
  createdCount: number;
  createdNames: string[];
  reason: string | null;
}

const DEFAULT_SETTINGS: AppSettings = {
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
};

const DEFAULT_COMPLIANCE: ComplianceStatus = {
  activeSessions: 0,
  concurrencyCap: 2,
  dailyScheduledRunsUsed: 0,
  dailyScheduleCap: 5,
  showApiKeyBanner: false,
  rateLimitedAgents: {},
};

interface AppStoreValue {
  // Environment
  isMockMode: boolean;
  isLoading: boolean;
  errorBanner: string | null;
  activeError: AppError | null;
  errorQueueCount: number;
  reportError: (err: unknown, ctx?: ErrorContextInput) => void;
  clearError: () => void;
  dismissAllErrors: () => void;
  dismissRateLimit: (agentId: string) => Promise<void>;

  // Domain State
  projects: Project[];
  selectedProjectId: string | null;
  selectedProject: Project | null;
  pendingTeamPlans: TeamPlanProposal[];
  teamPlanBanner: TeamPlanBanner | null;
  clearTeamPlanBanner: () => void;

  agents: Agent[];
  selectedAgentId: string | null;
  selectedAgent: Agent | null;

  channels: Channel[];
  selectedChannelId: string | null;
  selectedChannel: Channel | null;

  threads: Thread[];
  selectedThreadId: string | null;
  selectedThread: Thread | null;

  messagesByThread: Record<string, Message[]>;
  hasOlderByThread: Record<string, boolean>;
  loadOlderMessages: (threadId: string) => Promise<void>;
  streamingByThread: Record<string, StreamingDraft>;
  pendingApprovals: ToolApprovalRequest[];
  pendingHandoffs: ChannelHandoffRequest[];
  rateLimitByAgent: Record<string, RateLimitNotice>;

  backendStatuses: BackendStatus[];
  backendQuotas: BackendQuota[];
  complianceStatus: ComplianceStatus;
  settings: AppSettings;

  schedules: Schedule[];
  inboxItems: InboxItem[];
  unreadInboxCount: number;
  apiKeyStatuses: ApiKeyStatus[];

  activityLogs: ActivityLogEntry[];
  activityFilter: ActivityFilter;
  setActivityFilter: (next: ActivityFilter) => void;

  memoryByAgent: Record<string, MemoryFileContent>;

  // UI Modal & Panel State
  rightPanelOpen: boolean;
  setRightPanelOpen: (open: boolean) => void;
  rightPanelTab: RightPanelTab;
  setRightPanelTab: (tab: RightPanelTab) => void;

  wizardOpen: boolean;
  editingAgent: Agent | null;
  openCreateAgentWizard: () => void;
  openEditAgentWizard: (agent: Agent) => void;
  closeAgentWizard: () => void;

  channelModalOpen: boolean;
  editingChannel: Channel | null;
  openCreateChannelModal: () => void;
  openEditChannelModal: (channel: Channel) => void;
  closeChannelModal: () => void;

  settingsOpen: boolean;
  settingsTab: SettingsTab;
  openSettings: (tab?: SettingsTab) => void;
  closeSettings: () => void;

  commandPaletteOpen: boolean;
  setCommandPaletteOpen: (open: boolean) => void;

  inboxOpen: boolean;
  setInboxOpen: (open: boolean) => void;
  schedulesOpen: boolean;
  setSchedulesOpen: (open: boolean) => void;
  dispatchOpen: boolean;
  setDispatchOpen: (open: boolean) => void;
  reloadAgents: () => Promise<void>;
  skillsMcpOpen: boolean;
  setSkillsMcpOpen: (open: boolean) => void;

  projectWizardOpen: boolean;
  editingProject: Project | null;
  openCreateProjectWizard: () => void;
  openEditProjectWizard: (project: Project) => void;
  closeProjectWizard: () => void;

  sharedSkillsOpen: boolean;
  sharedSkillsWorkspacePath: string | null;
  openSharedSkills: (workspacePath?: string | null) => void;
  closeSharedSkills: () => void;

  // Actions
  selectProject: (projectId: string) => Promise<void>;
  createProject: (input: CreateProjectInput) => Promise<Project>;
  updateProject: (input: UpdateProjectInput) => Promise<Project>;
  deleteProject: (projectId: string, deleteAgents?: boolean) => Promise<string[]>;
  launchProjectLead: (
    projectId: string,
    prompt?: string | null,
  ) => Promise<Message | null>;
  respondTeamPlan: (
    requestId: string,
    projectId: string,
    approve: boolean,
  ) => Promise<Agent[]>;

  selectAgent: (agentId: string) => Promise<void>;
  selectThread: (threadId: string) => Promise<boolean>;
  selectChannel: (channelId: string) => Promise<void>;
  createAgent: (input: CreateAgentInput) => Promise<Agent>;
  updateAgent: (input: UpdateAgentInput) => Promise<Agent>;
  deleteAgent: (agentId: string) => Promise<void>;

  createChannel: (input: CreateChannelInput) => Promise<Channel>;
  updateChannel: (input: UpdateChannelInput) => Promise<Channel>;
  deleteChannel: (channelId: string, deleteAgents?: boolean) => Promise<string[]>;
  sendChannelMessage: (
    content: string,
    attachments?: MessageAttachment[],
  ) => Promise<boolean>;
  respondHandoff: (
    requestId: string,
    channelId: string,
    approve: boolean,
  ) => Promise<void>;

  createThread: (agentId?: string, title?: string) => Promise<Thread | null>;
  deleteThread: (threadId: string) => Promise<void>;
  forkThread: (threadId: string, title?: string) => Promise<Thread | null>;
  sendMessage: (
    content: string,
    attachments?: MessageAttachment[],
  ) => Promise<boolean>;
  stopThread: (threadId: string) => Promise<void>;
  retryLastTurn: (threadId: string) => Promise<void>;

  respondApproval: (
    requestId: string,
    threadId: string,
    decision: ApprovalDecisionKind,
    reason?: string,
  ) => Promise<void>;

  refreshBackendStatus: (backend: BackendKind) => Promise<void>;
  refreshAllBackends: () => Promise<void>;
  /** Re-reads 5h/weekly quota for all backends without re-detecting CLIs. */
  refreshBackendQuotas: () => Promise<void>;
  openBackendLogin: (backend: BackendKind) => Promise<void>;
  listBackendModels: (backend: BackendKind) => Promise<string[]>;

  loadAgentMemory: (agentId: string) => Promise<MemoryFileContent | null>;
  saveAgentMemory: (agentId: string, content: string) => Promise<MemoryFileContent | null>;

  refreshActivityLog: (filterOverride?: ActivityFilter) => Promise<void>;
  exportActivityJson: () => Promise<string | null>;

  updateSettings: (next: AppSettings) => Promise<boolean>;
  toggleLocale: () => Promise<void>;
  setLocale: (locale: Locale) => Promise<void>;

  refreshSchedules: () => Promise<void>;
  createSchedule: (input: CreateScheduleInput) => Promise<Schedule>;
  updateSchedule: (input: UpdateScheduleInput) => Promise<Schedule>;
  deleteSchedule: (scheduleId: string) => Promise<void>;
  runScheduleNow: (scheduleId: string) => Promise<InboxItem | null>;

  refreshInbox: () => Promise<void>;
  markInboxRead: (itemId: string) => Promise<void>;
  markAllInboxRead: () => Promise<void>;
  deleteInboxItem: (itemId: string) => Promise<void>;

  refreshApiKeyStatuses: () => Promise<void>;
  setApiKey: (provider: ApiKeyProvider, apiKey: string) => Promise<ApiKeyStatus>;
  deleteApiKey: (provider: ApiKeyProvider) => Promise<ApiKeyStatus>;

  // Translator
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
}

const AppStoreContext = createContext<AppStoreValue | null>(null);

const MESSAGE_PAGE_SIZE = 60;

export const AppStoreProvider: React.FC<{ children: React.ReactNode }> = ({
  children,
}) => {
  const isMockMode = !isTauriRuntime();

  const [isLoading, setIsLoading] = useState(true);
  const [errorQueue, setErrorQueue] = useState<AppError[]>([]);
  const activeError = errorQueue[0] ?? null;
  const errorBanner = activeError?.message ?? null;
  const errorQueueCount = errorQueue.length;

  const [projects, setProjects] = useState<Project[]>([]);
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [pendingTeamPlans, setPendingTeamPlans] = useState<TeamPlanProposal[]>(
    [],
  );
  const [teamPlanBanner, setTeamPlanBanner] = useState<TeamPlanBanner | null>(
    null,
  );

  const [agents, setAgents] = useState<Agent[]>([]);
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);

  const [channels, setChannels] = useState<Channel[]>([]);
  const [selectedChannelId, setSelectedChannelId] = useState<string | null>(null);

  const [threads, setThreads] = useState<Thread[]>([]);
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(null);

  const [messagesByThread, setMessagesByThread] = useState<
    Record<string, Message[]>
  >({});
  const messagesByThreadRef = useRef(messagesByThread);
  messagesByThreadRef.current = messagesByThread;
  const [hasOlderByThread, setHasOlderByThread] = useState<Record<string, boolean>>({});
  const [streamingByThread, setStreamingByThread] = useState<
    Record<string, StreamingDraft>
  >({});
  const [pendingApprovals, setPendingApprovals] = useState<
    ToolApprovalRequest[]
  >([]);
  const [pendingHandoffs, setPendingHandoffs] = useState<
    ChannelHandoffRequest[]
  >([]);
  const [rateLimitByAgent, setRateLimitByAgent] = useState<
    Record<string, RateLimitNotice>
  >({});

  const [backendStatuses, setBackendStatuses] = useState<BackendStatus[]>([]);
  const [backendQuotas, setBackendQuotas] = useState<BackendQuota[]>([]);
  const [complianceStatus, setComplianceStatus] =
    useState<ComplianceStatus>(DEFAULT_COMPLIANCE);
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);

  const [schedules, setSchedules] = useState<Schedule[]>([]);
  const [inboxItems, setInboxItems] = useState<InboxItem[]>([]);
  const [apiKeyStatuses, setApiKeyStatuses] = useState<ApiKeyStatus[]>([]);

  const [activityLogs, setActivityLogs] = useState<ActivityLogEntry[]>([]);
  const [activityFilter, setActivityFilter] = useState<ActivityFilter>({});
  const [memoryByAgent, setMemoryByAgent] = useState<
    Record<string, MemoryFileContent>
  >({});

  // UI state
  const [rightPanelOpen, setRightPanelOpen] = useState(true);
  const [rightPanelTab, setRightPanelTab] = useState<RightPanelTab>("activity");
  const [wizardOpen, setWizardOpen] = useState(false);
  const [editingAgent, setEditingAgent] = useState<Agent | null>(null);
  const [channelModalOpen, setChannelModalOpen] = useState(false);
  const [editingChannel, setEditingChannel] = useState<Channel | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [inboxOpen, setInboxOpen] = useState(false);
  const [schedulesOpen, setSchedulesOpen] = useState(false);
  const [dispatchOpen, setDispatchOpen] = useState(false);
  const [skillsMcpOpen, setSkillsMcpOpen] = useState(false);
  const [projectWizardOpen, setProjectWizardOpen] = useState(false);
  const [editingProject, setEditingProject] = useState<Project | null>(null);
  const [sharedSkillsOpen, setSharedSkillsOpen] = useState(false);
  const [sharedSkillsWorkspacePath, setSharedSkillsWorkspacePath] = useState<
    string | null
  >(null);

  const selectedThreadIdRef = useRef<string | null>(selectedThreadId);
  selectedThreadIdRef.current = selectedThreadId;

  const projectsRef = useRef<Project[]>(projects);
  projectsRef.current = projects;

  const agentsRef = useRef<Agent[]>(agents);
  agentsRef.current = agents;

  const threadsRef = useRef<Thread[]>(threads);
  threadsRef.current = threads;

  const settingsRef = useRef<AppSettings>(settings);
  settingsRef.current = settings;

  const selectionReqIdRef = useRef(0);
  const memoryReqIdRef = useRef(0);
  const activityReqIdRef = useRef(0);

  const clearTeamPlanBanner = useCallback(() => setTeamPlanBanner(null), []);

  const reportError = useCallback((err: unknown, ctx?: ErrorContextInput) => {
    const appErr = buildAppError(err, ctx);
    setErrorQueue((prev) => {
      const latest = prev[prev.length - 1];
      if (
        latest &&
        latest.message === appErr.message &&
        appErr.timestamp - latest.timestamp < 2000
      ) {
        return prev;
      }
      return [...prev.slice(-9), appErr];
    });
  }, []);

  const clearError = useCallback(() => {
    setErrorQueue((prev) => prev.slice(1));
  }, []);

  const dismissAllErrors = useCallback(() => {
    setErrorQueue([]);
  }, []);

  const dismissRateLimit = useCallback(
    async (agentId: string) => {
      try {
        const updated = await invokeCommand(
          TAURI_COMMANDS.RESUME_RATE_LIMITED_AGENT,
          { agentId },
        );
        setAgents((prev) =>
          prev.map((a) => (a.id === updated.id ? updated : a)),
        );
        setRateLimitByAgent((prev) => {
          if (!(agentId in prev)) return prev;
          const next = { ...prev };
          delete next[agentId];
          return next;
        });
      } catch (err) {
        reportError(err, { agentId });
      }
    },
    [reportError],
  );

  const clearThreadTransientState = useCallback(
    (
      threadId: string,
      options?: {
        keepHandoffs?: boolean;
        keepTeamPlans?: boolean;
        channelId?: string | null;
      },
    ) => {
      const targetThread = threadsRef.current.find((th) => th.id === threadId);
      const effectiveChannelId =
        options?.channelId ?? targetThread?.channelId ?? null;

      setStreamingByThread((prev) => {
        if (!(threadId in prev)) return prev;
        const next = { ...prev };
        delete next[threadId];
        return next;
      });
      setThreads((prev) =>
        prev.map((th) =>
          th.id === threadId ? { ...th, isRunning: false } : th,
        ),
      );
      setPendingApprovals((prev) =>
        prev.filter((p) => p.threadId !== threadId),
      );
      if (!options?.keepHandoffs) {
        setPendingHandoffs((prev) =>
          prev.filter(
            (h) =>
              h.threadId !== threadId &&
              (!effectiveChannelId || h.channelId !== effectiveChannelId),
          ),
        );
      }
      if (!options?.keepTeamPlans) {
        setPendingTeamPlans((prev) =>
          prev.filter(
            (plan) =>
              plan.threadId !== threadId &&
              (!effectiveChannelId || plan.channelId !== effectiveChannelId),
          ),
        );
      }
    },
    [],
  );

  const t = useMemo(() => createTranslator(settings.locale), [settings.locale]);

  // Threads load lazily: the newest page first, older pages only when the user asks for them.
  const loadThreadMessages = useCallback(
    async (threadId: string): Promise<boolean> => {
      try {
        const msgs = await invokeCommand(TAURI_COMMANDS.GET_THREAD_MESSAGES, {
          threadId,
          limit: MESSAGE_PAGE_SIZE,
        });
        setMessagesByThread((prev) => ({ ...prev, [threadId]: msgs }));
        setHasOlderByThread((prev) => ({ ...prev, [threadId]: msgs.length >= MESSAGE_PAGE_SIZE }));
        return true;
      } catch (err) {
        reportError(err, { threadId });
        return false;
      }
    },
    [reportError],
  );

  const loadOlderMessages = useCallback(
    async (threadId: string): Promise<void> => {
      const oldest = messagesByThreadRef.current[threadId]?.[0];
      if (!oldest) return;
      try {
        const older = await invokeCommand(TAURI_COMMANDS.GET_THREAD_MESSAGES, {
          threadId,
          limit: MESSAGE_PAGE_SIZE,
          beforeId: oldest.id,
        });
        setMessagesByThread((prev) => {
          const current = prev[threadId] ?? [];
          const known = new Set(current.map((m) => m.id));
          return { ...prev, [threadId]: [...older.filter((m) => !known.has(m.id)), ...current] };
        });
        setHasOlderByThread((prev) => ({
          ...prev,
          [threadId]: older.length >= MESSAGE_PAGE_SIZE,
        }));
      } catch (err) {
        reportError(err, { threadId });
      }
    },
    [reportError],
  );

  const loadAgentMemory = useCallback(
    async (agentId: string): Promise<MemoryFileContent | null> => {
      const reqId = ++memoryReqIdRef.current;
      try {
        const mem = await invokeCommand(TAURI_COMMANDS.READ_AGENT_MEMORY, {
          agentId,
        });
        if (reqId === memoryReqIdRef.current) {
          setMemoryByAgent((prev) => ({ ...prev, [agentId]: mem }));
        }
        return mem;
      } catch (err) {
        reportError(err, { agentId });
        return null;
      }
    },
    [reportError],
  );

  const saveAgentMemory = useCallback(
    async (
      agentId: string,
      content: string,
    ): Promise<MemoryFileContent | null> => {
      try {
        const mem = await invokeCommand(TAURI_COMMANDS.WRITE_AGENT_MEMORY, {
          agentId,
          content,
        });
        setMemoryByAgent((prev) => ({ ...prev, [agentId]: mem }));
        return mem;
      } catch (err) {
        reportError(err, { agentId });
        return null;
      }
    },
    [reportError],
  );

  const refreshActivityLog = useCallback(
    async (filterOverride?: ActivityFilter) => {
      const reqId = ++activityReqIdRef.current;
      try {
        const activeFilter = filterOverride ?? activityFilter;
        const list = await invokeCommand(TAURI_COMMANDS.LIST_ACTIVITY_LOG, {
          filter: activeFilter,
        });
        if (reqId === activityReqIdRef.current) {
          setActivityLogs(list);
        }
      } catch (err) {
        reportError(err);
      }
    },
    [activityFilter, reportError],
  );

  // Initial bootstrap
  useEffect(() => {
    let cancelled = false;

    async function bootstrap() {
      setIsLoading(true);
      const bootstrapWarnings: string[] = [];
      const captureCore = <T,>(label: string, promise: Promise<T>, fallback: T): Promise<T> =>
        promise.catch((err) => {
          bootstrapWarnings.push(`${label}: ${extractErrorMessage(err)}`);
          return fallback;
        });

      try {
        const [
          loadedSettings,
          loadedProjects,
          loadedPendingPlans,
          loadedAgents,
          loadedChannels,
          loadedBackends,
          loadedQuotas,
          loadedCompliance,
          loadedApprovals,
          loadedHandoffs,
          loadedActivity,
          loadedAllThreads,
          loadedSchedules,
          loadedInbox,
          loadedApiKeys,
        ] = await Promise.all([
          invokeCommand(TAURI_COMMANDS.GET_SETTINGS),
          captureCore(
            "projects",
            invokeCommand(TAURI_COMMANDS.LIST_PROJECTS),
            [] as Project[],
          ),
          captureCore(
            "team plans",
            invokeCommand(TAURI_COMMANDS.LIST_PENDING_TEAM_PLANS, {
              projectId: null,
            }),
            [] as TeamPlanProposal[],
          ),
          invokeCommand(TAURI_COMMANDS.LIST_AGENTS),
          invokeCommand(TAURI_COMMANDS.LIST_CHANNELS),
          invokeCommand(TAURI_COMMANDS.GET_BACKEND_STATUSES),
          invokeCommand(TAURI_COMMANDS.GET_BACKEND_QUOTAS).catch(
            () => [] as BackendQuota[],
          ),
          invokeCommand(TAURI_COMMANDS.GET_COMPLIANCE_STATUS),
          invokeCommand(TAURI_COMMANDS.LIST_PENDING_APPROVALS, {
            threadId: null,
          }),
          captureCore(
            "handoffs",
            invokeCommand(TAURI_COMMANDS.LIST_PENDING_HANDOFFS, {
              channelId: null,
            }),
            [] as ChannelHandoffRequest[],
          ),
          invokeCommand(TAURI_COMMANDS.LIST_ACTIVITY_LOG, { filter: null }),
          invokeCommand(TAURI_COMMANDS.LIST_THREADS, { agentId: null }),
          captureCore(
            "schedules",
            invokeCommand(TAURI_COMMANDS.LIST_SCHEDULES),
            [] as Schedule[],
          ),
          captureCore(
            "inbox",
            invokeCommand(TAURI_COMMANDS.LIST_INBOX, { unreadOnly: false }),
            [] as InboxItem[],
          ),
          invokeCommand(TAURI_COMMANDS.LIST_API_KEY_STATUSES).catch(
            () => [] as ApiKeyStatus[],
          ),
        ]);

        if (cancelled) return;

        if (bootstrapWarnings.length > 0) {
          reportError(
            `Partial load warning (${bootstrapWarnings.join("; ")})`,
          );
        }

        setSettings(loadedSettings);
        setProjects(loadedProjects);
        setPendingTeamPlans(loadedPendingPlans);
        setAgents(loadedAgents);
        setChannels(loadedChannels);
        setBackendStatuses(loadedBackends);
        setBackendQuotas(loadedQuotas);
        setComplianceStatus(loadedCompliance);
        setPendingApprovals(loadedApprovals);
        setPendingHandoffs(loadedHandoffs);
        setActivityLogs(loadedActivity);
        setThreads(loadedAllThreads);
        setSchedules(loadedSchedules);
        setInboxItems(loadedInbox);
        setApiKeyStatuses(loadedApiKeys);

        if (loadedAgents.length > 0) {
          const firstAgent = loadedAgents[0];
          setSelectedAgentId(firstAgent.id);
          const agentThreads = loadedAllThreads.filter(
            (th) => th.kind === "direct" && th.agentId === firstAgent.id,
          );
          if (agentThreads.length > 0) {
            const firstThread = agentThreads[0];
            setSelectedThreadId(firstThread.id);
            const msgs = await invokeCommand(
              TAURI_COMMANDS.GET_THREAD_MESSAGES,
              { threadId: firstThread.id, limit: MESSAGE_PAGE_SIZE },
            );
            if (!cancelled) {
              setMessagesByThread((prev) => ({
                ...prev,
                [firstThread.id]: msgs,
              }));
              setHasOlderByThread((prev) => ({
                ...prev,
                [firstThread.id]: msgs.length >= MESSAGE_PAGE_SIZE,
              }));
            }
          }
          const mem = await invokeCommand(TAURI_COMMANDS.READ_AGENT_MEMORY, {
            agentId: firstAgent.id,
          });
          if (!cancelled) {
            setMemoryByAgent((prev) => ({ ...prev, [firstAgent.id]: mem }));
          }
        }
      } catch (err) {
        if (!cancelled) reportError(err);
      } finally {
        if (!cancelled) setIsLoading(false);
      }
    }

    void bootstrap();
    return () => {
      cancelled = true;
    };
  }, [reportError]);

  // Subscribe to all Tauri events
  useEffect(() => {
    const unlisteners: Array<() => void> = [];
    let disposed = false;

    const handleStreamEvent = (evt: StreamEvent) => {
      switch (evt.type) {
        case "session_started":
          setThreads((prev) =>
            prev.map((th) =>
              th.id === evt.threadId
                ? { ...th, cliSessionId: evt.cliSessionId, isRunning: true }
                : th,
            ),
          );
          break;

        case "text_delta":
          setThreads((prev) =>
            prev.map((th) =>
              th.id === evt.threadId ? { ...th, isRunning: true } : th,
            ),
          );
          setStreamingByThread((prev) => {
            const existing = prev[evt.threadId] ?? {
              messageId: evt.messageId,
              agentId: evt.agentId,
              content: "",
              thinking: "",
              toolCalls: [],
            };
            return {
              ...prev,
              [evt.threadId]: {
                ...existing,
                messageId: evt.messageId,
                content: existing.content + evt.delta,
              },
            };
          });
          break;

        case "thinking_delta":
          setThreads((prev) =>
            prev.map((th) =>
              th.id === evt.threadId ? { ...th, isRunning: true } : th,
            ),
          );
          setStreamingByThread((prev) => {
            const existing = prev[evt.threadId] ?? {
              messageId: evt.messageId,
              agentId: evt.agentId,
              content: "",
              thinking: "",
              toolCalls: [],
            };
            return {
              ...prev,
              [evt.threadId]: {
                ...existing,
                messageId: evt.messageId,
                thinking: existing.thinking + evt.delta,
              },
            };
          });
          break;

        case "tool_use":
          setStreamingByThread((prev) => {
            const existing = prev[evt.threadId] ?? {
              messageId: evt.messageId,
              agentId: evt.agentId,
              content: "",
              thinking: "",
              toolCalls: [],
            };
            const idx = existing.toolCalls.findIndex(
              (tc) => tc.id === evt.toolCall.id,
            );
            const nextCalls =
              idx >= 0
                ? existing.toolCalls.map((tc, i) =>
                    i === idx ? evt.toolCall : tc,
                  )
                : [...existing.toolCalls, evt.toolCall];
            return {
              ...prev,
              [evt.threadId]: {
                ...existing,
                toolCalls: nextCalls,
              },
            };
          });
          break;

        case "tool_result":
          setStreamingByThread((prev) => {
            const existing = prev[evt.threadId];
            if (!existing) return prev;
            const nextCalls = existing.toolCalls.map((tc) =>
              tc.id === evt.toolCallId
                ? { ...tc, output: evt.output, isError: evt.isError }
                : tc,
            );
            return {
              ...prev,
              [evt.threadId]: { ...existing, toolCalls: nextCalls },
            };
          });
          break;

        case "approval_requested":
          setPendingApprovals((prev) => {
            if (prev.some((p) => p.requestId === evt.request.requestId)) {
              return prev;
            }
            return [...prev, evt.request];
          });
          break;

        case "approval_resolved":
          setPendingApprovals((prev) =>
            prev.filter((p) => p.requestId !== evt.requestId),
          );
          break;

        case "rate_limited":
          clearThreadTransientState(evt.threadId);
          setRateLimitByAgent((prev) => ({
            ...prev,
            [evt.agentId]: {
              threadId: evt.threadId,
              agentId: evt.agentId,
              backend: evt.backend,
              resetAt: evt.resetAt,
              message: evt.message,
            },
          }));
          break;

        case "turn_completed":
          clearThreadTransientState(evt.threadId, {
            keepHandoffs: true,
            keepTeamPlans: true,
          });
          setMessagesByThread((prev) => {
            const existing = prev[evt.threadId] ?? [];
            const alreadyPresent = existing.some((m) => m.id === evt.message.id);
            const updated = alreadyPresent
              ? existing.map((m) => (m.id === evt.message.id ? evt.message : m))
              : [...existing, evt.message];
            return { ...prev, [evt.threadId]: updated };
          });
          setThreads((prev) =>
            prev.map((th) =>
              th.id === evt.threadId
                ? {
                    ...th,
                    isRunning: false,
                    cliSessionId: evt.cliSessionId ?? th.cliSessionId,
                    updatedAt: evt.message.createdAt,
                    unreadCount:
                      selectedThreadIdRef.current === evt.threadId
                        ? 0
                        : th.unreadCount + 1,
                  }
                : th,
            ),
          );
          break;

        case "turn_stopped":
          clearThreadTransientState(evt.threadId);
          break;

        case "error": {
          clearThreadTransientState(evt.threadId);
          const errThread = threadsRef.current.find(
            (th) => th.id === evt.threadId,
          );
          const resolvedAgentId = evt.agentId || errThread?.agentId || null;
          const errAgent = resolvedAgentId
            ? agentsRef.current.find((a) => a.id === resolvedAgentId)
            : null;
          reportError(evt.message, {
            threadId: evt.threadId,
            agentId: errAgent?.id ?? resolvedAgentId,
            backend: errAgent?.backend ?? null,
          });
          break;
        }

        case "agent_turn_started":
          setThreads((prev) => {
            if (!prev.some((th) => th.id === evt.threadId)) {
              // A thread created by the backend (e.g. a channel work thread): load it.
              void invokeCommand(TAURI_COMMANDS.LIST_THREADS, { agentId: null })
                .then((all) => {
                  if (!disposed) setThreads(all);
                })
                .catch(() => undefined);
              return prev;
            }
            return prev.map((th) =>
              th.id === evt.threadId ? { ...th, isRunning: true } : th,
            );
          });
          setStreamingByThread((prev) => ({
            ...prev,
            [evt.threadId]: {
              messageId: evt.messageId,
              agentId: evt.agentId,
              agentName: evt.agentName,
              backend: evt.backend,
              content: "",
              thinking: "",
              toolCalls: [],
            },
          }));
          break;

        case "handoff_requested":
          setPendingHandoffs((prev) => {
            if (prev.some((h) => h.requestId === evt.request.requestId)) {
              return prev;
            }
            return [...prev, evt.request];
          });
          setThreads((prev) =>
            prev.map((th) =>
              th.id === evt.request.threadId ? { ...th, isRunning: true } : th,
            ),
          );
          break;

        case "handoff_resolved":
          setPendingHandoffs((prev) =>
            prev.filter((h) => h.requestId !== evt.requestId),
          );
          setThreads((prev) =>
            prev.map((th) =>
              th.channelId === evt.channelId
                ? { ...th, isRunning: evt.approved }
                : th,
            ),
          );
          break;

        case "team_plan_proposed":
          setPendingTeamPlans((prev) => {
            if (prev.some((p) => p.requestId === evt.proposal.requestId)) {
              return prev;
            }
            return [...prev, evt.proposal];
          });
          break;

        case "team_plan_resolved":
          setPendingTeamPlans((prev) =>
            prev.filter((p) => p.requestId !== evt.requestId),
          );
          if (evt.createdAgents.length > 0) {
            setAgents((prev) => {
              const map = new Map(prev.map((a) => [a.id, a]));
              for (const created of evt.createdAgents) {
                map.set(created.id, created);
              }
              return Array.from(map.values());
            });
          }
          setTeamPlanBanner({
            requestId: evt.requestId,
            projectId: evt.projectId,
            approved: evt.approved,
            createdCount: evt.createdAgents.length,
            createdNames: evt.createdAgents.map((a) => a.name),
            reason: evt.reason,
          });
          void Promise.all([
            invokeCommand(TAURI_COMMANDS.LIST_AGENTS).catch(() => null),
            invokeCommand(TAURI_COMMANDS.LIST_CHANNELS).catch(() => null),
            invokeCommand(TAURI_COMMANDS.LIST_PROJECTS).catch(() => null),
          ]).then(([nextAgents, nextChannels, nextProjects]) => {
            if (disposed) return;
            if (nextAgents) setAgents(nextAgents);
            if (nextChannels) setChannels(nextChannels);
            if (nextProjects) setProjects(nextProjects);
          });
          break;
      }
    };

    async function subscribeAll() {
      try {
        const subs = await Promise.all([
          listenEvent(TAURI_EVENTS.STREAM, handleStreamEvent),
          listenEvent(TAURI_EVENTS.BACKEND_STATUS, (status) => {
            setBackendStatuses((prev) => {
              const exists = prev.some((b) => b.backend === status.backend);
              return exists
                ? prev.map((b) => (b.backend === status.backend ? status : b))
                : [...prev, status];
            });
          }),
          listenEvent(TAURI_EVENTS.AGENT_STATUS, (evt) => {
            setAgents((prev) =>
              prev.map((a) =>
                a.id === evt.agentId
                  ? {
                      ...a,
                      status: evt.status,
                      rateLimitResetAt: evt.rateLimitResetAt,
                    }
                  : a,
              ),
            );
            if (evt.status !== "rate_limited") {
              setRateLimitByAgent((prev) => {
                if (!(evt.agentId in prev)) return prev;
                const next = { ...prev };
                delete next[evt.agentId];
                return next;
              });
            }
          }),
          listenEvent(TAURI_EVENTS.ACTIVITY_LOGGED, (entry) => {
            setActivityLogs((prev) => {
              if (prev.some((e) => e.id === entry.id)) return prev;
              return [entry, ...prev].slice(0, 500);
            });
          }),
          listenEvent(TAURI_EVENTS.COMPLIANCE_UPDATED, (status) => {
            setComplianceStatus(status);
          }),
          listenEvent(TAURI_EVENTS.INBOX_UPDATED, (item) => {
            setInboxItems((prev) => {
              const exists = prev.some((i) => i.id === item.id);
              return exists
                ? prev.map((i) => (i.id === item.id ? item : i))
                : [item, ...prev];
            });
          }),
          listenEvent(TAURI_EVENTS.SCHEDULES_UPDATED, (nextSchedules) => {
            setSchedules(nextSchedules);
          }),
          listenEvent(TAURI_EVENTS.PROJECTS_UPDATED, (nextProjects) => {
            setProjects(nextProjects);
          }),
          listenEvent(TAURI_EVENTS.AGENTS_UPDATED, (nextAgents) => {
            setAgents(nextAgents);
          }),
        ]);

        if (disposed) {
          subs.forEach((fn) => fn());
        } else {
          unlisteners.push(...subs);
        }
      } catch (err) {
        if (!disposed) {
          reportError(err);
        }
      }
    }

    void subscribeAll();

    return () => {
      disposed = true;
      unlisteners.forEach((fn) => fn());
    };
  }, [clearThreadTransientState, reportError]);

  // Re-fetch activity logs when filter changes
  useEffect(() => {
    void refreshActivityLog(activityFilter);
  }, [activityFilter, refreshActivityLog]);

  // Global keyboard shortcuts (Ctrl+K / Cmd+K)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setCommandPaletteOpen((open) => !open);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  // Actions
  const selectAgent = useCallback(
    async (agentId: string) => {
      const reqId = ++selectionReqIdRef.current;
      setSharedSkillsOpen(false);
      setSelectedProjectId(null);
      setSelectedChannelId(null);
      setSelectedAgentId(agentId);
      void loadAgentMemory(agentId);
      const agentThreads = threadsRef.current.filter(
        (th) => th.kind === "direct" && th.agentId === agentId,
      );
      if (agentThreads.length > 0) {
        const nextThread = agentThreads[0];
        setSelectedThreadId(nextThread.id);
        await loadThreadMessages(nextThread.id);
        if (reqId !== selectionReqIdRef.current) return;
        if (nextThread.unreadCount > 0) {
          try {
            await invokeCommand(TAURI_COMMANDS.MARK_THREAD_READ, {
              threadId: nextThread.id,
            });
            setThreads((prev) =>
              prev.map((th) =>
                th.id === nextThread.id ? { ...th, unreadCount: 0 } : th,
              ),
            );
          } catch (err) {
            reportError(err, { threadId: nextThread.id, agentId });
          }
        }
      } else {
        setSelectedThreadId(null);
      }
    },
    [loadAgentMemory, loadThreadMessages, reportError],
  );

  const selectThread = useCallback(
    async (threadId: string): Promise<boolean> => {
      const target = threadsRef.current.find((th) => th.id === threadId);
      if (!target) {
        reportError(t("inbox.threadNotFound"), { threadId });
        return false;
      }

      const reqId = ++selectionReqIdRef.current;
      const loaded = await loadThreadMessages(threadId);
      if (reqId !== selectionReqIdRef.current) return false;
      if (!loaded) {
        return false;
      }

      setSharedSkillsOpen(false);
      if (target.kind === "channel" && target.channelId) {
        setSelectedChannelId(target.channelId);
        const ownerProject = projectsRef.current.find(
          (p) => p.channelId === target.channelId,
        );
        setSelectedProjectId(ownerProject?.id ?? null);
      } else {
        setSelectedProjectId(null);
        setSelectedChannelId(null);
        if (target.agentId && target.agentId !== selectedAgentId) {
          setSelectedAgentId(target.agentId);
          void loadAgentMemory(target.agentId);
        }
      }
      setSelectedThreadId(threadId);
      if (target.unreadCount > 0) {
        try {
          await invokeCommand(TAURI_COMMANDS.MARK_THREAD_READ, { threadId });
          setThreads((prev) =>
            prev.map((th) =>
              th.id === threadId ? { ...th, unreadCount: 0 } : th,
            ),
          );
        } catch (err) {
          reportError(err, { threadId });
        }
      }
      return true;
    },
    [loadAgentMemory, loadThreadMessages, reportError, selectedAgentId, t],
  );

  const selectChannel = useCallback(
    async (channelId: string) => {
      const reqId = ++selectionReqIdRef.current;
      setSharedSkillsOpen(false);
      setSelectedChannelId(channelId);
      const ownerProject = projectsRef.current.find(
        (p) => p.channelId === channelId,
      );
      setSelectedProjectId(ownerProject?.id ?? null);
      if (ownerProject?.leadAgentId) {
        setSelectedAgentId(ownerProject.leadAgentId);
        void loadAgentMemory(ownerProject.leadAgentId);
      }
      try {
        const chanThread = await invokeCommand(
          TAURI_COMMANDS.GET_CHANNEL_THREAD,
          { channelId },
        );
        if (reqId !== selectionReqIdRef.current) return;
        setThreads((prev) => {
          const exists = prev.some((th) => th.id === chanThread.id);
          return exists
            ? prev.map((th) => (th.id === chanThread.id ? chanThread : th))
            : [...prev, chanThread];
        });
        setSelectedThreadId(chanThread.id);
        await loadThreadMessages(chanThread.id);
        if (reqId !== selectionReqIdRef.current) return;
        if (chanThread.unreadCount > 0) {
          await invokeCommand(TAURI_COMMANDS.MARK_THREAD_READ, {
            threadId: chanThread.id,
          });
          setThreads((prev) =>
            prev.map((th) =>
              th.id === chanThread.id ? { ...th, unreadCount: 0 } : th,
            ),
          );
        }
      } catch (err) {
        if (reqId === selectionReqIdRef.current) {
          reportError(err);
        }
      }
    },
    [loadAgentMemory, loadThreadMessages, reportError],
  );

  const selectProject = useCallback(
    async (projectId: string) => {
      setSharedSkillsOpen(false);
      const proj = projectsRef.current.find((p) => p.id === projectId);
      setSelectedProjectId(projectId);
      if (!proj) return;
      if (proj.leadAgentId) {
        setSelectedAgentId(proj.leadAgentId);
        void loadAgentMemory(proj.leadAgentId);
      }
      if (proj.channelId) {
        await selectChannel(proj.channelId);
        setSelectedProjectId(projectId);
      } else if (proj.leadAgentId) {
        setSelectedChannelId(null);
      }
    },
    [loadAgentMemory, selectChannel],
  );

  const createProject = useCallback(
    async (input: CreateProjectInput): Promise<Project> => {
      const created = await invokeCommand(TAURI_COMMANDS.CREATE_PROJECT, {
        input,
      });
      const [nextProjects, nextAgents, nextChannels, nextThreads, nextPlans] =
        await Promise.all([
          invokeCommand(TAURI_COMMANDS.LIST_PROJECTS).catch(() => null),
          invokeCommand(TAURI_COMMANDS.LIST_AGENTS).catch(() => null),
          invokeCommand(TAURI_COMMANDS.LIST_CHANNELS).catch(() => null),
          invokeCommand(TAURI_COMMANDS.LIST_THREADS, { agentId: null }).catch(
            () => null,
          ),
          invokeCommand(TAURI_COMMANDS.LIST_PENDING_TEAM_PLANS, {
            projectId: null,
          }).catch(() => null),
        ]);
      if (nextProjects) {
        setProjects(nextProjects);
        projectsRef.current = nextProjects;
      } else {
        setProjects((prev) => [
          created,
          ...prev.filter((p) => p.id !== created.id),
        ]);
      }
      if (nextAgents) setAgents(nextAgents);
      if (nextChannels) setChannels(nextChannels);
      if (nextThreads) setThreads(nextThreads);
      if (nextPlans) setPendingTeamPlans(nextPlans);

      setSharedSkillsOpen(false);
      setSelectedProjectId(created.id);
      if (created.leadAgentId) {
        setSelectedAgentId(created.leadAgentId);
        void loadAgentMemory(created.leadAgentId);
      }
      if (created.channelId) {
        await selectChannel(created.channelId);
        setSelectedProjectId(created.id);
      }
      return created;
    },
    [loadAgentMemory, selectChannel],
  );

  const updateProject = useCallback(
    async (input: UpdateProjectInput): Promise<Project> => {
      const updated = await invokeCommand(TAURI_COMMANDS.UPDATE_PROJECT, {
        input,
      });
      setProjects((prev) =>
        prev.map((p) => (p.id === updated.id ? updated : p)),
      );
      const [nextAgents, nextChannels] = await Promise.all([
        invokeCommand(TAURI_COMMANDS.LIST_AGENTS).catch(() => null),
        invokeCommand(TAURI_COMMANDS.LIST_CHANNELS).catch(() => null),
      ]);
      if (nextAgents) setAgents(nextAgents);
      if (nextChannels) setChannels(nextChannels);
      if (updated.leadAgentId) {
        void loadAgentMemory(updated.leadAgentId);
      }
      return updated;
    },
    [loadAgentMemory],
  );

  const purgeDeletedResources = useCallback(
    (options: {
      deletedProjectId?: string | null;
      removedChannelId?: string | null;
      deletedAgentIds: string[];
    }) => {
      const deletedProjectId = options.deletedProjectId ?? null;
      const removedChannelId = options.removedChannelId ?? null;
      const deletedAgentIds = options.deletedAgentIds;
      const deletedAgentSet = new Set(deletedAgentIds);

      const remainingAgents =
        deletedAgentIds.length > 0
          ? agentsRef.current.filter((a) => !deletedAgentSet.has(a.id))
          : agentsRef.current;

      const removedThreadIds = threadsRef.current
        .filter(
          (th) =>
            (removedChannelId !== null && th.channelId === removedChannelId) ||
            (th.agentId !== null && deletedAgentSet.has(th.agentId)),
        )
        .map((th) => th.id);
      const removedThreadSet = new Set(removedThreadIds);
      const remainingThreads = threadsRef.current.filter(
        (th) => !removedThreadSet.has(th.id),
      );

      if (deletedProjectId || removedChannelId || deletedAgentIds.length > 0) {
        const nextProjects = projectsRef.current
          .filter((p) => p.id !== deletedProjectId)
          .map((p) => {
            const clearChannel =
              removedChannelId !== null && p.channelId === removedChannelId;
            const clearLead =
              p.leadAgentId !== null && deletedAgentSet.has(p.leadAgentId);
            if (!clearChannel && !clearLead) return p;
            return {
              ...p,
              channelId: clearChannel ? null : p.channelId,
              leadAgentId: clearLead ? null : p.leadAgentId,
            };
          });
        projectsRef.current = nextProjects;
        setProjects(nextProjects);
      }

      if (deletedAgentIds.length > 0) {
        agentsRef.current = remainingAgents;
        setAgents(remainingAgents);
        setRateLimitByAgent((prev) => {
          let changed = false;
          const next = { ...prev };
          for (const aid of deletedAgentIds) {
            if (aid in next) {
              delete next[aid];
              changed = true;
            }
          }
          return changed ? next : prev;
        });
        setMemoryByAgent((prev) => {
          let changed = false;
          const next = { ...prev };
          for (const aid of deletedAgentIds) {
            if (aid in next) {
              delete next[aid];
              changed = true;
            }
          }
          return changed ? next : prev;
        });
        setSchedules((prev) =>
          prev.filter((s) => !deletedAgentSet.has(s.agentId)),
        );
      }

      if (removedChannelId !== null || deletedAgentIds.length > 0) {
        setChannels((prev) =>
          prev
            .filter((c) => c.id !== removedChannelId)
            .map((c) =>
              deletedAgentIds.length > 0
                ? {
                    ...c,
                    agentIds: c.agentIds.filter(
                      (id) => !deletedAgentSet.has(id),
                    ),
                  }
                : c,
            ),
        );
      }

      if (removedThreadIds.length > 0) {
        threadsRef.current = remainingThreads;
        setThreads(remainingThreads);
        setMessagesByThread((prev) => {
          const next = { ...prev };
          for (const tid of removedThreadIds) delete next[tid];
          return next;
        });
      }

      if (removedThreadIds.length > 0 || deletedAgentIds.length > 0) {
        setStreamingByThread((prev) => {
          let changed = false;
          const next = { ...prev };
          for (const [tid, draft] of Object.entries(prev)) {
            if (removedThreadSet.has(tid) || deletedAgentSet.has(draft.agentId)) {
              delete next[tid];
              changed = true;
            }
          }
          return changed ? next : prev;
        });
        setPendingApprovals((prev) =>
          prev.filter(
            (p) =>
              !removedThreadSet.has(p.threadId) &&
              !deletedAgentSet.has(p.agentId),
          ),
        );
      }

      setPendingHandoffs((prev) =>
        prev.filter(
          (h) =>
            (removedChannelId === null || h.channelId !== removedChannelId) &&
            !removedThreadSet.has(h.threadId) &&
            !deletedAgentSet.has(h.fromAgentId) &&
            !deletedAgentSet.has(h.toAgentId),
        ),
      );

      setPendingTeamPlans((prev) =>
        prev.filter(
          (plan) =>
            (deletedProjectId === null ||
              plan.projectId !== deletedProjectId) &&
            (removedChannelId === null ||
              plan.channelId !== removedChannelId) &&
            !removedThreadSet.has(plan.threadId) &&
            !deletedAgentSet.has(plan.leadAgentId),
        ),
      );

      if (deletedProjectId) {
        setTeamPlanBanner((prev) =>
          prev?.projectId === deletedProjectId ? null : prev,
        );
      }

      const wasSelectedAgentDeleted =
        selectedAgentId !== null && deletedAgentSet.has(selectedAgentId);
      const nextAgentId = wasSelectedAgentDeleted
        ? (remainingAgents[0]?.id ?? null)
        : selectedAgentId;

      if (wasSelectedAgentDeleted) {
        setSelectedAgentId(nextAgentId);
        if (nextAgentId) {
          void loadAgentMemory(nextAgentId);
        }
      }

      const wasViewingDeletedChannel =
        removedChannelId !== null && selectedChannelId === removedChannelId;
      const wasViewingDeletedProject =
        (deletedProjectId !== null && selectedProjectId === deletedProjectId) ||
        wasViewingDeletedChannel;
      const wasSelectedThreadDeleted =
        selectedThreadIdRef.current !== null &&
        removedThreadSet.has(selectedThreadIdRef.current);

      if (wasViewingDeletedProject || wasViewingDeletedChannel) {
        setSelectedProjectId(null);
        setSelectedChannelId(null);
        const fallbackThread = nextAgentId
          ? (remainingThreads.find(
              (th) => th.kind === "direct" && th.agentId === nextAgentId,
            ) ?? null)
          : null;
        setSelectedThreadId(fallbackThread?.id ?? null);
        if (fallbackThread) {
          void loadThreadMessages(fallbackThread.id);
        }
      } else if (wasSelectedAgentDeleted || wasSelectedThreadDeleted) {
        if (!selectedChannelId || wasSelectedThreadDeleted) {
          const fallbackThread = nextAgentId
            ? (remainingThreads.find(
                (th) => th.kind === "direct" && th.agentId === nextAgentId,
              ) ?? null)
            : null;
          setSelectedThreadId(fallbackThread?.id ?? null);
          if (fallbackThread) {
            void loadThreadMessages(fallbackThread.id);
          }
        }
      }
    },
    [
      loadAgentMemory,
      loadThreadMessages,
      selectedAgentId,
      selectedChannelId,
      selectedProjectId,
    ],
  );

  const deleteProject = useCallback(
    async (projectId: string, deleteAgents?: boolean): Promise<string[]> => {
      const target = projectsRef.current.find((p) => p.id === projectId);
      const removedChannelId = target?.channelId ?? null;
      const deletedAgentIds = await invokeCommand(
        TAURI_COMMANDS.DELETE_PROJECT,
        {
          projectId,
          ...(deleteAgents !== undefined ? { deleteAgents } : {}),
        },
      );
      purgeDeletedResources({
        deletedProjectId: projectId,
        removedChannelId,
        deletedAgentIds: deletedAgentIds ?? [],
      });
      return deletedAgentIds ?? [];
    },
    [purgeDeletedResources],
  );

  const launchProjectLead = useCallback(
    async (
      projectId: string,
      prompt?: string | null,
    ): Promise<Message | null> => {
      const proj = projectsRef.current.find((p) => p.id === projectId);
      const chanThread = proj?.channelId
        ? threadsRef.current.find((th) => th.channelId === proj.channelId)
        : undefined;
      if (chanThread) {
        setThreads((prev) =>
          prev.map((th) =>
            th.id === chanThread.id ? { ...th, isRunning: true } : th,
          ),
        );
      }
      try {
        const userMessage = await invokeCommand(
          TAURI_COMMANDS.LAUNCH_PROJECT_LEAD,
          { projectId, prompt: prompt ?? null },
        );
        setThreads((prev) =>
          prev.map((th) =>
            th.id === userMessage.threadId ? { ...th, isRunning: true } : th,
          ),
        );
        setMessagesByThread((prev) => {
          const existing = prev[userMessage.threadId] ?? [];
          if (existing.some((m) => m.id === userMessage.id)) return prev;
          return {
            ...prev,
            [userMessage.threadId]: [...existing, userMessage],
          };
        });
        await loadThreadMessages(userMessage.threadId);
        return userMessage;
      } catch (err) {
        if (chanThread) {
          setThreads((prev) =>
            prev.map((th) =>
              th.id === chanThread.id ? { ...th, isRunning: false } : th,
            ),
          );
        }
        reportError(err, {
          agentId: proj?.leadAgentId ?? null,
          threadId: chanThread?.id ?? null,
          backend: proj?.leadBackend ?? null,
        });
        return null;
      }
    },
    [loadThreadMessages, reportError],
  );

  const respondTeamPlan = useCallback(
    async (
      requestId: string,
      projectId: string,
      approve: boolean,
    ): Promise<Agent[]> => {
      try {
        const createdAgents = await invokeCommand(
          TAURI_COMMANDS.RESPOND_TEAM_PLAN,
          { decision: { requestId, projectId, approve } },
        );
        setPendingTeamPlans((prev) =>
          prev.filter((plan) => plan.requestId !== requestId),
        );
        const [nextAgents, nextChannels, nextProjects] = await Promise.all([
          invokeCommand(TAURI_COMMANDS.LIST_AGENTS).catch(() => null),
          invokeCommand(TAURI_COMMANDS.LIST_CHANNELS).catch(() => null),
          invokeCommand(TAURI_COMMANDS.LIST_PROJECTS).catch(() => null),
        ]);
        if (nextAgents) setAgents(nextAgents);
        if (nextChannels) setChannels(nextChannels);
        if (nextProjects) setProjects(nextProjects);
        return createdAgents;
      } catch (err) {
        if (isStaleRequestError(err)) {
          setPendingTeamPlans((prev) =>
            prev.filter((plan) => plan.requestId !== requestId),
          );
        } else {
          void invokeCommand(TAURI_COMMANDS.LIST_PENDING_TEAM_PLANS, {
            projectId: null,
          })
            .then((fresh) => setPendingTeamPlans(fresh))
            .catch(() => {});
        }
        reportError(err);
        return [];
      }
    },
    [reportError],
  );

  const createChannel = useCallback(
    async (input: CreateChannelInput): Promise<Channel> => {
      const created = await invokeCommand(TAURI_COMMANDS.CREATE_CHANNEL, {
        input,
      });
      setChannels((prev) => [...prev, created]);
      await selectChannel(created.id);
      return created;
    },
    [selectChannel],
  );

  const updateChannel = useCallback(
    async (input: UpdateChannelInput): Promise<Channel> => {
      const updated = await invokeCommand(TAURI_COMMANDS.UPDATE_CHANNEL, {
        input,
      });
      setChannels((prev) =>
        prev.map((c) => (c.id === updated.id ? updated : c)),
      );
      setThreads((prev) =>
        prev.map((th) =>
          th.channelId === updated.id
            ? { ...th, title: `#${updated.name}` }
            : th,
        ),
      );
      return updated;
    },
    [],
  );

  const deleteChannel = useCallback(
    async (channelId: string, deleteAgents?: boolean): Promise<string[]> => {
      const deletedAgentIds = await invokeCommand(
        TAURI_COMMANDS.DELETE_CHANNEL,
        {
          channelId,
          ...(deleteAgents !== undefined ? { deleteAgents } : {}),
        },
      );
      purgeDeletedResources({
        removedChannelId: channelId,
        deletedAgentIds: deletedAgentIds ?? [],
      });
      return deletedAgentIds ?? [];
    },
    [purgeDeletedResources],
  );

  const sendChannelMessage = useCallback(
    async (
      content: string,
      attachments?: MessageAttachment[],
    ): Promise<boolean> => {
      const trimmed = content.trim();
      if (!trimmed && (!attachments || attachments.length === 0)) return false;
      if (!selectedChannelId) return false;

      let threadId = selectedThreadId;
      if (!threadId) {
        try {
          const chanThread = await invokeCommand(
            TAURI_COMMANDS.GET_CHANNEL_THREAD,
            { channelId: selectedChannelId },
          );
          threadId = chanThread.id;
          setThreads((prev) => {
            const exists = prev.some((th) => th.id === chanThread.id);
            return exists
              ? prev.map((th) => (th.id === chanThread.id ? chanThread : th))
              : [...prev, chanThread];
          });
          setSelectedThreadId(chanThread.id);
        } catch (err) {
          reportError(err);
          return false;
        }
      }

      try {
        setThreads((prev) =>
          prev.map((th) =>
            th.id === threadId ? { ...th, isRunning: true } : th,
          ),
        );
        const userMessage = await invokeCommand(
          TAURI_COMMANDS.SEND_CHANNEL_MESSAGE,
          {
            input: {
              channelId: selectedChannelId,
              content: trimmed,
              attachments:
                attachments && attachments.length > 0 ? attachments : undefined,
            },
          },
        );
        setMessagesByThread((prev) => {
          const existing = prev[userMessage.threadId] ?? [];
          if (existing.some((m) => m.id === userMessage.id)) return prev;
          return {
            ...prev,
            [userMessage.threadId]: [...existing, userMessage],
          };
        });
        return true;
      } catch (err) {
        setThreads((prev) =>
          prev.map((th) =>
            th.id === threadId ? { ...th, isRunning: false } : th,
          ),
        );
        reportError(err, { threadId });
        return false;
      }
    },
    [reportError, selectedChannelId, selectedThreadId],
  );

  const respondHandoff = useCallback(
    async (requestId: string, channelId: string, approve: boolean) => {
      try {
        await invokeCommand(TAURI_COMMANDS.RESPOND_CHANNEL_HANDOFF, {
          decision: { requestId, channelId, approve },
        });
        setPendingHandoffs((prev) =>
          prev.filter((h) => h.requestId !== requestId),
        );
      } catch (err) {
        if (isStaleRequestError(err)) {
          setPendingHandoffs((prev) =>
            prev.filter((h) => h.requestId !== requestId),
          );
          setThreads((prev) =>
            prev.map((th) =>
              th.channelId === channelId ? { ...th, isRunning: false } : th,
            ),
          );
        } else {
          void invokeCommand(TAURI_COMMANDS.LIST_PENDING_HANDOFFS, {
            channelId: null,
          })
            .then((fresh) => setPendingHandoffs(fresh))
            .catch(() => {});
        }
        reportError(err);
      }
    },
    [reportError],
  );

  const reloadAgents = useCallback(async () => {
    try {
      const list = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
      setAgents(list);
    } catch (err) {
      reportError(err);
    }
  }, [reportError]);

  const createAgent = useCallback(
    async (input: CreateAgentInput): Promise<Agent> => {
      const created = await invokeCommand(TAURI_COMMANDS.CREATE_AGENT, {
        input,
      });
      setAgents((prev) => [...prev, created]);
      setSelectedChannelId(null);
      setSelectedAgentId(created.id);
      try {
        const initialThread = await invokeCommand(
          TAURI_COMMANDS.CREATE_THREAD,
          {
            input: { agentId: created.id, title: null },
          },
        );
        setThreads((prev) => [initialThread, ...prev]);
        setSelectedThreadId(initialThread.id);
        setMessagesByThread((prev) => ({ ...prev, [initialThread.id]: [] }));
      } catch (err) {
        setSelectedThreadId(null);
        reportError(
          t("wizard.agentCreatedThreadWarning", {
            error: extractErrorMessage(err),
          }),
          { agentId: created.id, backend: created.backend },
        );
      }
      void loadAgentMemory(created.id);
      return created;
    },
    [loadAgentMemory, reportError, t],
  );

  const updateAgent = useCallback(
    async (input: UpdateAgentInput): Promise<Agent> => {
      const updated = await invokeCommand(TAURI_COMMANDS.UPDATE_AGENT, {
        input,
      });
      setAgents((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
      void loadAgentMemory(updated.id);
      return updated;
    },
    [loadAgentMemory],
  );

  const deleteAgent = useCallback(
    async (agentId: string) => {
      try {
        await invokeCommand(TAURI_COMMANDS.DELETE_AGENT, { agentId });
        const removedThreadIds = threadsRef.current
          .filter((th) => th.agentId === agentId)
          .map((th) => th.id);
        const removedSet = new Set(removedThreadIds);
        const remainingAgents = agentsRef.current.filter(
          (a) => a.id !== agentId,
        );
        const remainingThreads = threadsRef.current.filter(
          (th) => th.agentId !== agentId,
        );
        setAgents(remainingAgents);
        setThreads(remainingThreads);
        setChannels((prev) =>
          prev.map((c) => ({
            ...c,
            agentIds: c.agentIds.filter((id) => id !== agentId),
          })),
        );
        setRateLimitByAgent((prev) => {
          if (!(agentId in prev)) return prev;
          const next = { ...prev };
          delete next[agentId];
          return next;
        });
        setMemoryByAgent((prev) => {
          if (!(agentId in prev)) return prev;
          const next = { ...prev };
          delete next[agentId];
          return next;
        });
        setPendingApprovals((prev) =>
          prev.filter(
            (p) => p.agentId !== agentId && !removedSet.has(p.threadId),
          ),
        );
        setPendingHandoffs((prev) =>
          prev.filter(
            (h) =>
              h.fromAgentId !== agentId &&
              h.toAgentId !== agentId &&
              !removedSet.has(h.threadId),
          ),
        );
        setPendingTeamPlans((prev) =>
          prev.filter((plan) => !removedSet.has(plan.threadId)),
        );
        if (removedThreadIds.length > 0) {
          setMessagesByThread((prev) => {
            const next = { ...prev };
            for (const tid of removedThreadIds) delete next[tid];
            return next;
          });
          setStreamingByThread((prev) => {
            const next = { ...prev };
            for (const tid of removedThreadIds) delete next[tid];
            return next;
          });
        }
        if (selectedAgentId === agentId) {
          const fallback = remainingAgents[0] ?? null;
          setSelectedAgentId(fallback?.id ?? null);
          const fallbackThread = fallback
            ? remainingThreads.find(
                (th) => th.kind === "direct" && th.agentId === fallback.id,
              ) ?? null
            : null;
          setSelectedThreadId(fallbackThread?.id ?? null);
          if (fallbackThread) {
            void loadThreadMessages(fallbackThread.id);
          }
        }
      } catch (err) {
        reportError(err, { agentId });
      }
    },
    [loadThreadMessages, reportError, selectedAgentId],
  );

  const createThread = useCallback(
    async (agentId?: string, title?: string): Promise<Thread | null> => {
      const targetAgentId = agentId ?? selectedAgentId;
      if (!targetAgentId) return null;
      try {
        const created = await invokeCommand(TAURI_COMMANDS.CREATE_THREAD, {
          input: { agentId: targetAgentId, title: title ?? null },
        });
        setThreads((prev) => [created, ...prev]);
        setSelectedChannelId(null);
        setSelectedAgentId(targetAgentId);
        setSelectedThreadId(created.id);
        setMessagesByThread((prev) => ({ ...prev, [created.id]: [] }));
        return created;
      } catch (err) {
        reportError(err);
        return null;
      }
    },
    [reportError, selectedAgentId],
  );

  const deleteThread = useCallback(
    async (threadId: string) => {
      try {
        await invokeCommand(TAURI_COMMANDS.DELETE_THREAD, { threadId });
        clearThreadTransientState(threadId);
        const remaining = threadsRef.current.filter((th) => th.id !== threadId);
        setThreads(remaining);
        setMessagesByThread((prev) => {
          const next = { ...prev };
          delete next[threadId];
          return next;
        });
        if (selectedThreadId === threadId) {
          const nextForAgent =
            remaining.find((th) => th.agentId === selectedAgentId) ?? null;
          setSelectedThreadId(nextForAgent?.id ?? null);
          if (nextForAgent) {
            void loadThreadMessages(nextForAgent.id);
          }
        }
      } catch (err) {
        reportError(err, { threadId });
      }
    },
    [
      clearThreadTransientState,
      loadThreadMessages,
      reportError,
      selectedAgentId,
      selectedThreadId,
    ],
  );

  const forkThread = useCallback(
    async (threadId: string, title?: string): Promise<Thread | null> => {
      try {
        const forked = await invokeCommand(TAURI_COMMANDS.FORK_THREAD, {
          threadId,
          title: title ?? null,
        });
        setThreads((prev) => [forked, ...prev]);
        setSelectedThreadId(forked.id);
        await loadThreadMessages(forked.id);
        return forked;
      } catch (err) {
        reportError(err);
        return null;
      }
    },
    [loadThreadMessages, reportError],
  );

  const sendMessage = useCallback(
    async (
      content: string,
      attachments?: MessageAttachment[],
    ): Promise<boolean> => {
      const trimmed = content.trim();
      if (!trimmed && (!attachments || attachments.length === 0)) return false;
      if (!selectedAgentId) return false;

      const targetAgent = agentsRef.current.find(
        (a) => a.id === selectedAgentId,
      );

      let threadId = selectedThreadId;
      if (!threadId) {
        const created = await createThread(selectedAgentId);
        if (!created) return false;
        threadId = created.id;
      }

      try {
        setThreads((prev) =>
          prev.map((th) =>
            th.id === threadId ? { ...th, isRunning: true } : th,
          ),
        );
        const userMessage = await invokeCommand(TAURI_COMMANDS.SEND_MESSAGE, {
          input: {
            threadId,
            content: trimmed,
            attachments:
              attachments && attachments.length > 0 ? attachments : undefined,
          },
        });
        setMessagesByThread((prev) => {
          const existing = prev[threadId] ?? [];
          if (existing.some((m) => m.id === userMessage.id)) return prev;
          return { ...prev, [threadId]: [...existing, userMessage] };
        });
        // Update thread title if it was default
        setThreads((prev) =>
          prev.map((th) =>
            th.id === threadId &&
            (th.title === "New Thread" || !th.title.trim())
              ? { ...th, title: trimmed.slice(0, 44) }
              : th,
          ),
        );
        return true;
      } catch (err) {
        setThreads((prev) =>
          prev.map((th) =>
            th.id === threadId ? { ...th, isRunning: false } : th,
          ),
        );
        reportError(err, {
          agentId: selectedAgentId,
          threadId,
          backend: targetAgent?.backend ?? null,
        });
        return false;
      }
    },
    [createThread, reportError, selectedAgentId, selectedThreadId],
  );

  const stopThread = useCallback(
    async (threadId: string) => {
      try {
        await invokeCommand(TAURI_COMMANDS.STOP_THREAD, { threadId });
      } catch (err) {
        reportError(err, { threadId });
      } finally {
        clearThreadTransientState(threadId);
      }
    },
    [clearThreadTransientState, reportError],
  );

  const retryLastTurn = useCallback(
    async (threadId: string) => {
      const targetThread = threadsRef.current.find((th) => th.id === threadId);
      const targetAgent = targetThread?.agentId
        ? agentsRef.current.find((a) => a.id === targetThread.agentId)
        : null;
      try {
        clearThreadTransientState(threadId);
        setThreads((prev) =>
          prev.map((th) =>
            th.id === threadId ? { ...th, isRunning: true } : th,
          ),
        );
        const lastUserMsg = await invokeCommand(TAURI_COMMANDS.RETRY_LAST_TURN, {
          threadId,
        });
        setMessagesByThread((prev) => {
          const existing = prev[threadId] ?? [];
          const idx = existing.findIndex((m) => m.id === lastUserMsg.id);
          if (idx === -1) return prev;
          return {
            ...prev,
            [threadId]: existing.slice(0, idx + 1),
          };
        });
      } catch (err) {
        setThreads((prev) =>
          prev.map((th) =>
            th.id === threadId ? { ...th, isRunning: false } : th,
          ),
        );
        reportError(err, {
          threadId,
          agentId: targetAgent?.id ?? null,
          backend: targetAgent?.backend ?? null,
        });
      }
    },
    [clearThreadTransientState, reportError],
  );

  const respondApproval = useCallback(
    async (
      requestId: string,
      threadId: string,
      decision: ApprovalDecisionKind,
      reason?: string,
    ) => {
      try {
        await invokeCommand(TAURI_COMMANDS.RESPOND_TOOL_APPROVAL, {
          decision: {
            requestId,
            threadId,
            decision,
            reason: reason?.trim() ? reason.trim() : null,
          },
        });
        setPendingApprovals((prev) =>
          prev.filter((p) => p.requestId !== requestId),
        );
      } catch (err) {
        if (isStaleRequestError(err)) {
          setPendingApprovals((prev) =>
            prev.filter((p) => p.requestId !== requestId),
          );
        } else {
          void invokeCommand(TAURI_COMMANDS.LIST_PENDING_APPROVALS, {
            threadId: null,
          })
            .then((fresh) => setPendingApprovals(fresh))
            .catch(() => {});
        }
        reportError(err, { threadId });
      }
    },
    [reportError],
  );

  const refreshBackendStatus = useCallback(
    async (backend: BackendKind) => {
      try {
        const status = await invokeCommand(
          TAURI_COMMANDS.REFRESH_BACKEND_STATUS,
          { backend },
        );
        setBackendStatuses((prev) => {
          const exists = prev.some((b) => b.backend === status.backend);
          return exists
            ? prev.map((b) => (b.backend === status.backend ? status : b))
            : [...prev, status];
        });
        const quotas = await invokeCommand(
          TAURI_COMMANDS.GET_BACKEND_QUOTAS,
        ).catch(() => null);
        if (quotas) setBackendQuotas(quotas);
      } catch (err) {
        reportError(err);
      }
    },
    [reportError],
  );

  const refreshAllBackends = useCallback(async () => {
    try {
      const [statuses, quotas] = await Promise.all([
        invokeCommand(TAURI_COMMANDS.GET_BACKEND_STATUSES),
        invokeCommand(TAURI_COMMANDS.GET_BACKEND_QUOTAS).catch(
          () => [] as BackendQuota[],
        ),
      ]);
      setBackendStatuses(statuses);
      setBackendQuotas(quotas);
    } catch (err) {
      reportError(err);
    }
  }, [reportError]);

  const refreshBackendQuotas = useCallback(async () => {
    // Background hover refresh: keep the last known quotas if the call fails.
    const quotas = await invokeCommand(TAURI_COMMANDS.GET_BACKEND_QUOTAS).catch(
      () => null,
    );
    if (quotas) setBackendQuotas(quotas);
  }, []);

  const openBackendLogin = useCallback(
    async (backend: BackendKind) => {
      try {
        await invokeCommand(TAURI_COMMANDS.OPEN_BACKEND_LOGIN, { backend });
      } catch (err) {
        reportError(err);
      }
    },
    [reportError],
  );

  const listBackendModels = useCallback(
    async (backend: BackendKind): Promise<string[]> => {
      try {
        return await invokeCommand(TAURI_COMMANDS.LIST_BACKEND_MODELS, {
          backend,
        });
      } catch {
        return [];
      }
    },
    [],
  );

  const exportActivityJson = useCallback(async (): Promise<string | null> => {
    try {
      return await invokeCommand(TAURI_COMMANDS.EXPORT_ACTIVITY_LOG_JSON, {
        filter: activityFilter,
      });
    } catch (err) {
      reportError(err);
      return null;
    }
  }, [activityFilter, reportError]);

  const updateSettings = useCallback(
    async (next: AppSettings): Promise<boolean> => {
      try {
        const saved = await invokeCommand(TAURI_COMMANDS.UPDATE_SETTINGS, {
          settings: next,
        });
        setSettings(saved);
        const compliance = await invokeCommand(
          TAURI_COMMANDS.GET_COMPLIANCE_STATUS,
        );
        setComplianceStatus(compliance);
        return true;
      } catch (err) {
        reportError(err);
        return false;
      }
    },
    [reportError],
  );

  const setLocale = useCallback(
    async (locale: Locale) => {
      const prev = settingsRef.current;
      const next: AppSettings = { ...prev, locale };
      setSettings(next);
      try {
        const saved = await invokeCommand(TAURI_COMMANDS.UPDATE_SETTINGS, {
          settings: next,
        });
        setSettings(saved);
      } catch (err) {
        setSettings(prev);
        reportError(err);
      }
    },
    [reportError],
  );

  const toggleLocale = useCallback(async () => {
    const nextLocale: Locale = settingsRef.current.locale === "en" ? "th" : "en";
    await setLocale(nextLocale);
  }, [setLocale]);

  const refreshSchedules = useCallback(async () => {
    try {
      const list = await invokeCommand(TAURI_COMMANDS.LIST_SCHEDULES);
      setSchedules(list);
    } catch (err) {
      reportError(err);
    }
  }, [reportError]);

  const createSchedule = useCallback(
    async (input: CreateScheduleInput): Promise<Schedule> => {
      const created = await invokeCommand(TAURI_COMMANDS.CREATE_SCHEDULE, {
        input,
      });
      setSchedules((prev) => [
        created,
        ...prev.filter((s) => s.id !== created.id),
      ]);
      return created;
    },
    [],
  );

  const updateSchedule = useCallback(
    async (input: UpdateScheduleInput): Promise<Schedule> => {
      const updated = await invokeCommand(TAURI_COMMANDS.UPDATE_SCHEDULE, {
        input,
      });
      setSchedules((prev) =>
        prev.map((s) => (s.id === updated.id ? updated : s)),
      );
      return updated;
    },
    [],
  );

  const deleteSchedule = useCallback(
    async (scheduleId: string) => {
      try {
        await invokeCommand(TAURI_COMMANDS.DELETE_SCHEDULE, { scheduleId });
        setSchedules((prev) => prev.filter((s) => s.id !== scheduleId));
      } catch (err) {
        reportError(err);
      }
    },
    [reportError],
  );

  const runScheduleNow = useCallback(
    async (scheduleId: string): Promise<InboxItem | null> => {
      try {
        const item = await invokeCommand(TAURI_COMMANDS.RUN_SCHEDULE_NOW, {
          scheduleId,
        });
        setInboxItems((prev) => [
          item,
          ...prev.filter((i) => i.id !== item.id),
        ]);
        const [nextSchedules, nextCompliance] = await Promise.all([
          invokeCommand(TAURI_COMMANDS.LIST_SCHEDULES).catch(() => null),
          invokeCommand(TAURI_COMMANDS.GET_COMPLIANCE_STATUS).catch(() => null),
        ]);
        if (nextSchedules) setSchedules(nextSchedules);
        if (nextCompliance) setComplianceStatus(nextCompliance);
        return item;
      } catch (err) {
        reportError(err);
        return null;
      }
    },
    [reportError],
  );

  const refreshInbox = useCallback(async () => {
    try {
      const list = await invokeCommand(TAURI_COMMANDS.LIST_INBOX, {
        unreadOnly: false,
      });
      setInboxItems(list);
    } catch (err) {
      reportError(err);
    }
  }, [reportError]);

  const markInboxRead = useCallback(
    async (itemId: string) => {
      try {
        await invokeCommand(TAURI_COMMANDS.MARK_INBOX_READ, { itemId });
        setInboxItems((prev) =>
          prev.map((i) => (i.id === itemId ? { ...i, read: true } : i)),
        );
      } catch (err) {
        reportError(err);
      }
    },
    [reportError],
  );

  const markAllInboxRead = useCallback(async () => {
    try {
      await invokeCommand(TAURI_COMMANDS.MARK_ALL_INBOX_READ);
      setInboxItems((prev) => prev.map((i) => ({ ...i, read: true })));
    } catch (err) {
      reportError(err);
    }
  }, [reportError]);

  const deleteInboxItem = useCallback(
    async (itemId: string) => {
      try {
        await invokeCommand(TAURI_COMMANDS.DELETE_INBOX_ITEM, { itemId });
        setInboxItems((prev) => prev.filter((i) => i.id !== itemId));
      } catch (err) {
        reportError(err);
      }
    },
    [reportError],
  );

  const refreshApiKeyStatuses = useCallback(async () => {
    try {
      const list = await invokeCommand(TAURI_COMMANDS.LIST_API_KEY_STATUSES);
      setApiKeyStatuses(list);
    } catch (err) {
      reportError(err);
    }
  }, [reportError]);

  const setApiKey = useCallback(
    async (provider: ApiKeyProvider, apiKey: string): Promise<ApiKeyStatus> => {
      const updated = await invokeCommand(TAURI_COMMANDS.SET_API_KEY, {
        provider,
        apiKey,
      });
      setApiKeyStatuses((prev) => {
        const exists = prev.some((k) => k.provider === updated.provider);
        return exists
          ? prev.map((k) => (k.provider === updated.provider ? updated : k))
          : [...prev, updated];
      });
      void refreshAllBackends();
      return updated;
    },
    [refreshAllBackends],
  );

  const deleteApiKey = useCallback(
    async (provider: ApiKeyProvider): Promise<ApiKeyStatus> => {
      const updated = await invokeCommand(TAURI_COMMANDS.DELETE_API_KEY, {
        provider,
      });
      setApiKeyStatuses((prev) =>
        prev.map((k) => (k.provider === updated.provider ? updated : k)),
      );
      void refreshAllBackends();
      return updated;
    },
    [refreshAllBackends],
  );

  const unreadInboxCount = useMemo(
    () => inboxItems.filter((i) => !i.read).length,
    [inboxItems],
  );

  const selectedProject = useMemo(() => {
    if (selectedProjectId) {
      const found = projects.find((p) => p.id === selectedProjectId);
      if (found) return found;
    }
    if (selectedChannelId) {
      return projects.find((p) => p.channelId === selectedChannelId) ?? null;
    }
    return null;
  }, [projects, selectedChannelId, selectedProjectId]);

  const selectedAgent = useMemo(
    () => agents.find((a) => a.id === selectedAgentId) ?? null,
    [agents, selectedAgentId],
  );

  const selectedChannel = useMemo(
    () => channels.find((c) => c.id === selectedChannelId) ?? null,
    [channels, selectedChannelId],
  );

  const selectedThread = useMemo(
    () => threads.find((th) => th.id === selectedThreadId) ?? null,
    [threads, selectedThreadId],
  );

  const openCreateAgentWizard = useCallback(() => {
    setEditingAgent(null);
    setWizardOpen(true);
  }, []);

  const openEditAgentWizard = useCallback((agent: Agent) => {
    setEditingAgent(agent);
    setWizardOpen(true);
  }, []);

  const closeAgentWizard = useCallback(() => {
    setWizardOpen(false);
    setEditingAgent(null);
  }, []);

  const openCreateChannelModal = useCallback(() => {
    setEditingChannel(null);
    setChannelModalOpen(true);
  }, []);

  const openEditChannelModal = useCallback((channel: Channel) => {
    setEditingChannel(channel);
    setChannelModalOpen(true);
  }, []);

  const closeChannelModal = useCallback(() => {
    setChannelModalOpen(false);
    setEditingChannel(null);
  }, []);

  const openSettings = useCallback((tab: SettingsTab = "general") => {
    setSettingsTab(tab);
    setSettingsOpen(true);
  }, []);

  const closeSettings = useCallback(() => {
    setSettingsOpen(false);
  }, []);

  const openCreateProjectWizard = useCallback(() => {
    setEditingProject(null);
    setProjectWizardOpen(true);
  }, []);

  const openEditProjectWizard = useCallback((project: Project) => {
    setEditingProject(project);
    setProjectWizardOpen(true);
  }, []);

  const closeProjectWizard = useCallback(() => {
    setProjectWizardOpen(false);
    setEditingProject(null);
  }, []);

  const openSharedSkills = useCallback((workspacePath?: string | null) => {
    setSharedSkillsWorkspacePath(workspacePath ?? null);
    setSharedSkillsOpen(true);
  }, []);

  const closeSharedSkills = useCallback(() => {
    setSharedSkillsOpen(false);
  }, []);

  const value: AppStoreValue = {
    isMockMode,
    isLoading,
    errorBanner,
    activeError,
    errorQueueCount,
    reportError,
    clearError,
    dismissAllErrors,
    dismissRateLimit,
    projects,
    selectedProjectId,
    selectedProject,
    pendingTeamPlans,
    teamPlanBanner,
    clearTeamPlanBanner,
    agents,
    selectedAgentId,
    selectedAgent,
    channels,
    selectedChannelId,
    selectedChannel,
    threads,
    selectedThreadId,
    selectedThread,
    messagesByThread,
    hasOlderByThread,
    loadOlderMessages,
    streamingByThread,
    pendingApprovals,
    pendingHandoffs,
    rateLimitByAgent,
    backendStatuses,
    backendQuotas,
    complianceStatus,
    settings,
    schedules,
    inboxItems,
    unreadInboxCount,
    apiKeyStatuses,
    activityLogs,
    activityFilter,
    setActivityFilter,
    memoryByAgent,
    rightPanelOpen,
    setRightPanelOpen,
    rightPanelTab,
    setRightPanelTab,
    wizardOpen,
    editingAgent,
    openCreateAgentWizard,
    openEditAgentWizard,
    closeAgentWizard,
    channelModalOpen,
    editingChannel,
    openCreateChannelModal,
    openEditChannelModal,
    closeChannelModal,
    settingsOpen,
    settingsTab,
    openSettings,
    closeSettings,
    commandPaletteOpen,
    setCommandPaletteOpen,
    inboxOpen,
    setInboxOpen,
    schedulesOpen,
    setSchedulesOpen,
    dispatchOpen,
    setDispatchOpen,
    reloadAgents,
    skillsMcpOpen,
    setSkillsMcpOpen,
    projectWizardOpen,
    editingProject,
    openCreateProjectWizard,
    openEditProjectWizard,
    closeProjectWizard,
    sharedSkillsOpen,
    sharedSkillsWorkspacePath,
    openSharedSkills,
    closeSharedSkills,
    selectProject,
    createProject,
    updateProject,
    deleteProject,
    launchProjectLead,
    respondTeamPlan,
    selectAgent,
    selectThread,
    selectChannel,
    createAgent,
    updateAgent,
    deleteAgent,
    createChannel,
    updateChannel,
    deleteChannel,
    sendChannelMessage,
    respondHandoff,
    createThread,
    deleteThread,
    forkThread,
    sendMessage,
    stopThread,
    retryLastTurn,
    respondApproval,
    refreshBackendStatus,
    refreshAllBackends,
    refreshBackendQuotas,
    openBackendLogin,
    listBackendModels,
    loadAgentMemory,
    saveAgentMemory,
    refreshActivityLog,
    exportActivityJson,
    updateSettings,
    toggleLocale,
    setLocale,
    refreshSchedules,
    createSchedule,
    updateSchedule,
    deleteSchedule,
    runScheduleNow,
    refreshInbox,
    markInboxRead,
    markAllInboxRead,
    deleteInboxItem,
    refreshApiKeyStatuses,
    setApiKey,
    deleteApiKey,
    t,
  };

  return (
    <AppStoreContext.Provider value={value}>
      {children}
    </AppStoreContext.Provider>
  );
};

export function useAppStore(): AppStoreValue {
  const ctx = useContext(AppStoreContext);
  if (!ctx) {
    throw new Error("useAppStore must be used inside AppStoreProvider");
  }
  return ctx;
}
