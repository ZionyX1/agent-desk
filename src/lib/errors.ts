import type {
  BackendKind,
  ChannelHandoffRequest,
  TeamPlanProposal,
  Thread,
  ToolApprovalRequest,
} from "@/types/ipc";

export type ErrorRecoveryKind =
  | "auth"
  | "not_installed"
  | "concurrency_cap"
  | "schedule_cap"
  | "api_key_disabled"
  | "rate_limit"
  | "invalid_model"
  | "missing_workspace"
  | "unknown";

export interface AppError {
  id: string;
  message: string;
  kind: ErrorRecoveryKind;
  agentId?: string | null;
  threadId?: string | null;
  backend?: BackendKind | null;
  timestamp: number;
}

export interface ErrorContextInput {
  agentId?: string | null;
  threadId?: string | null;
  backend?: BackendKind | null;
}

/**
 * Safely convert any unknown error value into a non-empty human-readable message.
 */
export function extractErrorMessage(err: unknown): string {
  if (err instanceof Error) {
    return err.message || err.name || "Unknown error";
  }
  if (typeof err === "string") {
    return err.trim() || "Unknown error";
  }
  if (err && typeof err === "object" && "message" in err) {
    const msg = (err as { message?: unknown }).message;
    if (typeof msg === "string" && msg.trim()) {
      return msg;
    }
  }
  try {
    const s = String(err);
    return s && s !== "[object Object]" ? s : safeJsonStringify(err, 0);
  } catch {
    return "Unknown error";
  }
}

/**
 * Safely serialize arbitrary values (circular objects, BigInt, Symbols, throwing getters)
 * into JSON without ever crashing React render paths.
 */
export function safeJsonStringify(value: unknown, space = 2): string {
  if (value === undefined) return "undefined";
  if (typeof value === "string") return value;
  try {
    const seen = new WeakSet<object>();
    const result = JSON.stringify(
      value,
      (_key, val: unknown) => {
        if (typeof val === "bigint") {
          return val.toString();
        }
        if (typeof val === "symbol") {
          return val.toString();
        }
        if (typeof val === "function") {
          return `[Function ${(val as { name?: string }).name || "anonymous"}]`;
        }
        if (val !== null && typeof val === "object") {
          if (seen.has(val)) {
            return "[Circular]";
          }
          seen.add(val);
        }
        return val;
      },
      space,
    );
    return result ?? String(value);
  } catch {
    try {
      return String(value);
    } catch {
      return "[Unserializable value]";
    }
  }
}

/**
 * Classify an error string into a structured recovery category so the UI can show
 * one-click contextual recovery buttons.
 */
export function classifyError(
  message: string,
  _backend?: BackendKind | null,
): ErrorRecoveryKind {
  const text = (message || "").trim();
  if (!text) return "unknown";

  if (
    /api[\s_-]?key.*(disabled|not enabled|not configured|missing|required|opt[- ]?in)|enable.*api[\s_-]?key|api_key.*adapter/i.test(
      text,
    )
  ) {
    return "api_key_disabled";
  }

  if (
    /sign\s*in|not authenticated|unauthenticated|unauthorized|login required|please log\s*in|auth.*(expired|invalid|failed|required)|401\b|invalid_grant|re-?authenticate/i.test(
      text,
    )
  ) {
    return "auth";
  }

  if (
    /not installed|cli not found|binary not found|command not found|executable.*not found|enoent.*(claude|agy|gemini)|cannot find.*(cli|binary)/i.test(
      text,
    )
  ) {
    return "not_installed";
  }

  if (
    /daily.*(schedule|run).*cap|schedule.*(cap|limit)|daily.*cap.*reached|scheduled runs.*limit/i.test(
      text,
    )
  ) {
    return "schedule_cap";
  }

  if (
    /concurrency.*(cap|limit)|max.*concurrent|active sessions.*cap|concurrent.*sessions|session.*cap.*reached/i.test(
      text,
    )
  ) {
    return "concurrency_cap";
  }

  if (
    /rate[\s_-]?limit|quota.*(exceeded|exhausted|limit|hit)|too many requests|\b429\b|overloaded|usage limit/i.test(
      text,
    )
  ) {
    return "rate_limit";
  }

  if (
    /invalid model|unknown model|model.*not found|unsupported model|model.*does not exist|model.*not available/i.test(
      text,
    )
  ) {
    return "invalid_model";
  }

  if (
    /workspace.*(not found|does not exist|missing|invalid|inaccessible|not a directory)|directory does not exist/i.test(
      text,
    )
  ) {
    return "missing_workspace";
  }

  return "unknown";
}

/**
 * Infer which CLI/backend an error message refers to when no explicit backend was attached.
 */
export function inferBackendFromError(
  message: string,
  explicit?: BackendKind | null,
): BackendKind | null {
  if (explicit) return explicit;
  const text = message || "";
  // Check explicit API-key phrasing before provider names (e.g. "Anthropic API key in Settings -> API Keys")
  if (/api[\s_-]?key|settings\s*->\s*api\s*keys/i.test(text)) {
    return "api_key";
  }
  if (/\bclaude[\s_-]?code\b|\bclaude\b|anthropic/i.test(text)) {
    return "claude_code";
  }
  if (/\bagy\b|antigravity/i.test(text)) {
    return "agy";
  }
  if (/\bgemini[\s_-]?cli\b|\bgemini\b/i.test(text)) {
    return "gemini_cli";
  }
  return null;
}

/**
 * Determine whether an auth error should direct the user to Settings -> API Keys
 * rather than launching a CLI terminal sign-in flow.
 */
export function isApiKeyAuthError(
  message: string,
  effectiveBackend: BackendKind | null,
  agentBackend?: BackendKind | null,
): boolean {
  if (effectiveBackend === "api_key") return true;
  if (!effectiveBackend && agentBackend === "api_key") return true;
  return /settings\s*->\s*api\s*keys/i.test(message || "");
}

export function buildAppError(
  err: unknown,
  ctx?: ErrorContextInput,
): AppError {
  const message = extractErrorMessage(err);
  const backend = inferBackendFromError(message, ctx?.backend ?? null);
  const kind = classifyError(message, backend);
  return {
    id: `err-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
    message,
    kind,
    agentId: ctx?.agentId ?? null,
    threadId: ctx?.threadId ?? null,
    backend,
    timestamp: Date.now(),
  };
}

/**
 * Detect IPC errors indicating that a pending approval, handoff, or team plan
 * request has expired, was already resolved, or its session exited.
 */
export function isStaleRequestError(err: unknown): boolean {
  const message = extractErrorMessage(err);
  return /not found|expired|already resolved|no pending|timed out|timeout|unknown request|does not exist|no longer active|session.*(ended|closed|stopped|exited)/i.test(
    message,
  );
}

/**
 * Pure state-pruning helper used by AppStoreProvider whenever a thread errors,
 * stops, hits rate limit, completes, or is deleted so ghost cards and stuck
 * spinners can never persist.
 */
export interface ThreadTransientSnapshot<TStreaming = unknown> {
  threads: Thread[];
  streamingByThread: Record<string, TStreaming>;
  pendingApprovals: ToolApprovalRequest[];
  pendingHandoffs: ChannelHandoffRequest[];
  pendingTeamPlans: TeamPlanProposal[];
}

export interface PruneThreadOptions {
  /** Keep handoffs intact (e.g., on normal turn_completed when a handoff is pending). */
  keepHandoffs?: boolean;
  /** Keep team plans intact (e.g., on normal turn_completed when a plan awaits approval). */
  keepTeamPlans?: boolean;
  /** Remove the thread from threads[] (e.g., on deleteThread). */
  removeThread?: boolean;
  /** Also clear handoffs/plans matching this channelId. */
  channelId?: string | null;
}

export function pruneThreadTransientState<TStreaming>(
  state: ThreadTransientSnapshot<TStreaming>,
  threadId: string,
  options: PruneThreadOptions = {},
): ThreadTransientSnapshot<TStreaming> {
  const targetThread = state.threads.find((th) => th.id === threadId);
  const effectiveChannelId = options.channelId ?? targetThread?.channelId ?? null;

  const threads = options.removeThread
    ? state.threads.filter((th) => th.id !== threadId)
    : state.threads.map((th) =>
        th.id === threadId ? { ...th, isRunning: false } : th,
      );

  let streamingByThread = state.streamingByThread;
  if (threadId in state.streamingByThread) {
    streamingByThread = { ...state.streamingByThread };
    delete streamingByThread[threadId];
  }

  const pendingApprovals = state.pendingApprovals.filter(
    (p) => p.threadId !== threadId,
  );

  const pendingHandoffs = options.keepHandoffs
    ? state.pendingHandoffs
    : state.pendingHandoffs.filter(
        (h) =>
          h.threadId !== threadId &&
          (!effectiveChannelId || h.channelId !== effectiveChannelId),
      );

  const pendingTeamPlans = options.keepTeamPlans
    ? state.pendingTeamPlans
    : state.pendingTeamPlans.filter(
        (plan) =>
          plan.threadId !== threadId &&
          (!effectiveChannelId || plan.channelId !== effectiveChannelId),
      );

  return {
    threads,
    streamingByThread,
    pendingApprovals,
    pendingHandoffs,
    pendingTeamPlans,
  };
}

/**
 * Safe clipboard copy helper with textarea fallback for WebViews where navigator.clipboard
 * might reject.
 */
export async function copyTextSafe(text: string): Promise<boolean> {
  try {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // fall through to legacy copy
  }
  try {
    if (typeof document !== "undefined") {
      const el = document.createElement("textarea");
      el.value = text;
      el.setAttribute("readonly", "");
      el.style.position = "fixed";
      el.style.opacity = "0";
      document.body.appendChild(el);
      el.select();
      const ok = document.execCommand("copy");
      document.body.removeChild(el);
      return ok;
    }
  } catch {
    // ignore
  }
  return false;
}
