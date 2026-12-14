import { describe, expect, it } from "vitest";
import {
  buildAppError,
  classifyError,
  extractErrorMessage,
  inferBackendFromError,
  isApiKeyAuthError,
  isStaleRequestError,
  pruneThreadTransientState,
  safeJsonStringify,
} from "@/lib/errors";
import { en, th, translate } from "@/i18n";
import type {
  ChannelHandoffRequest,
  TeamPlanProposal,
  Thread,
  ToolApprovalRequest,
} from "@/types/ipc";

describe("error classification and recovery metadata", () => {
  it("classifies auth, installation, caps, api key, rate limit, model, and workspace errors", () => {
    expect(classifyError("Claude Code CLI is not authenticated. Please sign in.")).toBe("auth");
    expect(classifyError("HTTP 401 Unauthorized: login required")).toBe("auth");
    expect(classifyError("Binary not found: agy is not installed")).toBe("not_installed");
    expect(classifyError("Concurrency cap reached (2/2 active sessions)")).toBe("concurrency_cap");
    expect(classifyError("Daily schedule cap reached (5/5 scheduled runs)")).toBe("schedule_cap");
    expect(classifyError("API Key adapter is disabled in Settings")).toBe("api_key_disabled");
    expect(classifyError("HTTP 429 Too Many Requests: rate limit exceeded")).toBe("rate_limit");
    expect(classifyError("Invalid model 'claude-99': model not found")).toBe("invalid_model");
    expect(classifyError("Workspace directory does not exist: /tmp/missing")).toBe("missing_workspace");
    expect(classifyError("Unexpected JSON parse failure")).toBe("unknown");
  });

  it("infers backend from error message when not explicitly provided", () => {
    expect(inferBackendFromError("Claude Code session expired")).toBe("claude_code");
    expect(inferBackendFromError("agy CLI returned exit code 1")).toBe("agy");
    expect(inferBackendFromError("gemini-cli auth token invalid")).toBe("gemini_cli");
    expect(inferBackendFromError("API key missing")).toBe("api_key");
    expect(
      inferBackendFromError(
        "Anthropic API returned HTTP 401. Check or update your Anthropic API key in Settings -> API Keys.",
      ),
    ).toBe("api_key");
    expect(inferBackendFromError("Generic failure", "agy")).toBe("agy");
    expect(inferBackendFromError("Generic failure")).toBeNull();
  });

  it("routes API key HTTP 401/403 auth errors to API Keys settings instead of CLI terminal login", () => {
    const msg =
      "Anthropic API returned HTTP 401. Check or update your Anthropic API key in Settings -> API Keys.";
    expect(classifyError(msg)).toBe("auth");
    expect(isApiKeyAuthError(msg, inferBackendFromError(msg), "api_key")).toBe(true);
    expect(isApiKeyAuthError("HTTP 401 Unauthorized", null, "api_key")).toBe(true);
    expect(
      isApiKeyAuthError(
        "Claude Code CLI is not authenticated. Please sign in.",
        "claude_code",
        "claude_code",
      ),
    ).toBe(false);
  });

  it("builds structured AppError objects cleanly from Error, strings, and unknown values", () => {
    const appErr = buildAppError(new Error("agy rate limit reached (429)"), {
      agentId: "agent-1",
      threadId: "thread-1",
    });
    expect(appErr.kind).toBe("rate_limit");
    expect(appErr.backend).toBe("agy");
    expect(appErr.agentId).toBe("agent-1");
    expect(appErr.threadId).toBe("thread-1");
    expect(appErr.message).toContain("429");
    expect(extractErrorMessage({ message: "Structured IPC rejection" })).toBe(
      "Structured IPC rejection",
    );
  });

  it("detects stale/expired approval, handoff, and team plan request errors", () => {
    expect(isStaleRequestError("Approval request req-1 not found")).toBe(true);
    expect(isStaleRequestError(new Error("Handoff request already resolved"))).toBe(true);
    expect(isStaleRequestError("Request expired after timeout")).toBe(true);
    expect(isStaleRequestError("Session exited before approval")).toBe(true);
    expect(isStaleRequestError("Permission denied writing to disk")).toBe(false);
  });
});

describe("safeJsonStringify", () => {
  it("serializes normal objects, primitives, and strings", () => {
    expect(safeJsonStringify({ a: 1, b: "ok" }, 0)).toBe('{"a":1,"b":"ok"}');
    expect(safeJsonStringify("already a string")).toBe("already a string");
    expect(safeJsonStringify(undefined)).toBe("undefined");
  });

  it("handles circular references, BigInt, Symbols, and functions without throwing", () => {
    const circular: Record<string, unknown> = {
      name: "tool",
      count: 42n,
      sym: Symbol("tag"),
      fn: function runTool() {},
    };
    circular.self = circular;

    const out = safeJsonStringify(circular, 2);
    expect(out).toContain('"name": "tool"');
    expect(out).toContain('"count": "42"');
    expect(out).toContain('"self": "[Circular]"');
    expect(out).toContain("Symbol(tag)");
    expect(out).toContain("[Function runTool]");
  });

  it("recovers safely when an object getter throws during serialization", () => {
    const hostile = {
      get boom() {
        throw new Error("getter exploded");
      },
      toString() {
        return "[HostileObject]";
      },
    };
    expect(() => safeJsonStringify(hostile)).not.toThrow();
    expect(safeJsonStringify(hostile)).toBe("[HostileObject]");
  });
});

describe("pruneThreadTransientState", () => {
  const makeThread = (id: string, isRunning: boolean, channelId: string | null = null): Thread => ({
    id,
    kind: channelId ? "channel" : "direct",
    agentId: channelId ? null : "agent-1",
    channelId,
    title: `Thread ${id}`,
    parentThreadId: null,
    cliSessionId: null,
    isRunning,
    unreadCount: 0,
    createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:00:00Z",
  });

  const makeApproval = (requestId: string, threadId: string): ToolApprovalRequest => ({
    requestId,
    threadId,
    agentId: "agent-1",
    agentName: "Lead",
    backend: "claude_code",
    toolName: "write_file",
    category: "side_effect",
    description: "Write file",
    toolInput: { path: "a.ts" },
    targetPaths: ["a.ts"],
    status: "pending",
    createdAt: "2026-01-01T00:00:00Z",
  });

  const makeHandoff = (requestId: string, threadId: string, channelId: string): ChannelHandoffRequest => ({
    requestId,
    channelId,
    threadId,
    fromAgentId: "agent-1",
    fromAgentName: "Lead",
    toAgentId: "agent-2",
    toAgentName: "Builder",
    hopDepth: 1,
    maxHops: 3,
    reason: "Build UI",
    promptExcerpt: "Please build POS UI",
    createdAt: "2026-01-01T00:00:00Z",
  });

  const makeTeamPlan = (requestId: string, threadId: string, channelId: string): TeamPlanProposal => ({
    requestId,
    projectId: "proj-1",
    channelId,
    threadId,
    leadAgentId: "agent-1",
    leadAgentName: "Lead",
    summary: "Spawn 2 specialists",
    agents: [],
    initialDelegations: [],
    createdAt: "2026-01-01T00:00:00Z",
  });

  it("clears streaming draft, resets isRunning, and purges ghost approvals/handoffs/plans for target thread only", () => {
    const initial = {
      threads: [
        makeThread("th-1", true, "chan-1"),
        makeThread("th-2", true, "chan-2"),
      ],
      streamingByThread: {
        "th-1": { content: "partial..." },
        "th-2": { content: "other..." },
      },
      pendingApprovals: [
        makeApproval("ap-1", "th-1"),
        makeApproval("ap-2", "th-2"),
      ],
      pendingHandoffs: [
        makeHandoff("ho-1", "th-1", "chan-1"),
        makeHandoff("ho-2", "th-2", "chan-2"),
      ],
      pendingTeamPlans: [
        makeTeamPlan("tp-1", "th-1", "chan-1"),
        makeTeamPlan("tp-2", "th-2", "chan-2"),
      ],
    };

    const next = pruneThreadTransientState(initial, "th-1");

    expect(next.threads.find((t) => t.id === "th-1")?.isRunning).toBe(false);
    expect(next.threads.find((t) => t.id === "th-2")?.isRunning).toBe(true);
    expect(next.streamingByThread["th-1"]).toBeUndefined();
    expect(next.streamingByThread["th-2"]).toEqual({ content: "other..." });
    expect(next.pendingApprovals.map((p) => p.requestId)).toEqual(["ap-2"]);
    expect(next.pendingHandoffs.map((h) => h.requestId)).toEqual(["ho-2"]);
    expect(next.pendingTeamPlans.map((p) => p.requestId)).toEqual(["tp-2"]);
  });

  it("supports keepHandoffs and keepTeamPlans on turn_completed while still clearing stale approvals", () => {
    const initial = {
      threads: [makeThread("th-1", true, "chan-1")],
      streamingByThread: { "th-1": { content: "done" } },
      pendingApprovals: [makeApproval("ap-1", "th-1")],
      pendingHandoffs: [makeHandoff("ho-1", "th-1", "chan-1")],
      pendingTeamPlans: [makeTeamPlan("tp-1", "th-1", "chan-1")],
    };

    const next = pruneThreadTransientState(initial, "th-1", {
      keepHandoffs: true,
      keepTeamPlans: true,
    });

    expect(next.streamingByThread["th-1"]).toBeUndefined();
    expect(next.pendingApprovals).toEqual([]);
    expect(next.pendingHandoffs.map((h) => h.requestId)).toEqual(["ho-1"]);
    expect(next.pendingTeamPlans.map((p) => p.requestId)).toEqual(["tp-1"]);
  });

  it("removes the thread when removeThread is true (delete flow)", () => {
    const initial = {
      threads: [makeThread("th-1", true), makeThread("th-2", false)],
      streamingByThread: { "th-1": { content: "wip" } },
      pendingApprovals: [makeApproval("ap-1", "th-1")],
      pendingHandoffs: [],
      pendingTeamPlans: [],
    };

    const next = pruneThreadTransientState(initial, "th-1", {
      removeThread: true,
    });

    expect(next.threads.map((t) => t.id)).toEqual(["th-2"]);
    expect(next.streamingByThread["th-1"]).toBeUndefined();
    expect(next.pendingApprovals).toEqual([]);
  });
});

describe("error recovery EN/TH i18n keys", () => {
  const requiredKeys = [
    "errorBoundary.title",
    "errorBoundary.subtitle",
    "errorBoundary.reload",
    "errorBoundary.copyDetails",
    "errorBoundary.copied",
    "chat.rawTextFallback",
    "error.copy",
    "error.copied",
    "error.action.retry",
    "error.action.signInTerminal",
    "error.action.openSettings",
    "error.action.openApiKeys",
    "error.action.openUsageCaps",
    "error.action.editAgent",
    "chat.channelRateLimitTitle",
    "chat.rateLimitDismissAndRetry",
    "statusBar.backendError",
    "inbox.threadNotFound",
  ] as const;

  it("provides non-empty EN and TH strings for all error-recovery UI keys", () => {
    for (const key of requiredKeys) {
      expect(en[key].trim().length).toBeGreaterThan(0);
      expect(th[key].trim().length).toBeGreaterThan(0);
    }
    expect(
      translate("en", "chat.channelRateLimitTitle", { agents: "@Lead" }),
    ).toContain("@Lead");
    expect(
      translate("th", "chat.channelRateLimitTitle", { agents: "@Lead" }),
    ).toContain("@Lead");
  });
});
