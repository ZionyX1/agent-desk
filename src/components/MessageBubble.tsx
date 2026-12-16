import React, { useEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import {
  AlertCircle,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  FileText,
  Image as ImageIcon,
  User,
  Wrench,
} from "lucide-react";
import type { Agent, Message, ToolCallInfo } from "@/types/ipc";
import { useAppStore, type StreamingDraft } from "@/lib/store";
import {
  formatBytes,
  formatCost,
  formatTimeShort,
  formatTokens,
  getAvatarStyle,
  getBackendBadgeClass,
  getBackendShortLabel,
} from "@/lib/format";
import { safeJsonStringify } from "@/lib/errors";
import { MarkdownErrorBoundary } from "./ErrorBoundary";
import { ErrorRecoveryActions } from "./ErrorRecoveryActions";

interface CodeBlockProps {
  className?: string;
  children?: React.ReactNode;
}

const CodeBlock: React.FC<CodeBlockProps> = ({ className, children }) => {
  const { t } = useAppStore();
  const [copied, setCopied] = useState(false);

  const match = /language-(\w+)/.exec(className || "");
  const lang = match ? match[1] : "";
  const rawCode = String(children ?? "").replace(/\n$/, "");

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(rawCode);
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    } catch {
      // ignore clipboard errors
    }
  };

  return (
    <div className="my-2.5 overflow-hidden rounded-lg border border-desk-border bg-[#090b10]">
      <div className="flex items-center justify-between border-b border-desk-border/80 bg-desk-panel/70 px-3 py-1.5 text-[11px]">
        <span className="font-mono text-slate-400">{lang || "code"}</span>
        <button
          type="button"
          onClick={() => void handleCopy()}
          className="flex items-center gap-1 rounded px-1.5 py-0.5 text-slate-400 transition hover:bg-desk-bg hover:text-slate-100"
        >
          {copied ? (
            <>
              <Check className="h-3 w-3 text-emerald-400" />
              <span className="text-emerald-300">{t("common.copied")}</span>
            </>
          ) : (
            <>
              <Copy className="h-3 w-3" />
              <span>{t("common.copy")}</span>
            </>
          )}
        </button>
      </div>
      <pre className="overflow-x-auto p-3 font-mono text-xs leading-relaxed text-slate-200">
        <code>{rawCode}</code>
      </pre>
    </div>
  );
};

interface ToolCallCollapsibleProps {
  toolCall: ToolCallInfo;
}

const ToolCallCollapsible: React.FC<ToolCallCollapsibleProps> = ({ toolCall }) => {
  const { t } = useAppStore();
  const [open, setOpen] = useState(false);

  const statusBadgeClass = (() => {
    switch (toolCall.approvalStatus) {
      case "approved":
      case "auto_approved":
        return "bg-emerald-500/15 text-emerald-300";
      case "denied":
      case "compliance_blocked":
        return "bg-rose-500/15 text-rose-300";
      case "pending":
        return "bg-amber-500/15 text-amber-300";
      default:
        return "bg-slate-700/40 text-slate-400";
    }
  })();

  return (
    <div className="rounded-lg border border-desk-border bg-desk-bg/70 text-xs">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="flex w-full items-center justify-between gap-2 px-3 py-2 text-left hover:bg-desk-panel/40"
      >
        <div className="flex items-center gap-2 min-w-0">
          {open ? (
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-slate-500" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-slate-500" />
          )}
          <Wrench className="h-3.5 w-3.5 shrink-0 text-indigo-400" />
          <span className="font-mono font-medium text-slate-200 truncate">
            {toolCall.name}
          </span>
          <span className="rounded bg-desk-panel px-1.5 py-0.5 text-[10px] text-slate-400">
            {t(`approval.category.${toolCall.category}`)}
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          {toolCall.approvalStatus && (
            <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${statusBadgeClass}`}>
              {t(`approval.status.${toolCall.approvalStatus}`)}
            </span>
          )}
          {toolCall.isError && (
            <span className="rounded bg-rose-500/20 px-1.5 py-0.5 text-[10px] font-medium text-rose-300">
              {t("chat.toolError")}
            </span>
          )}
        </div>
      </button>

      {open && (
        <div className="border-t border-desk-border/80 px-3 py-2.5 space-y-2">
          <div>
            <div className="mb-1 text-[10px] font-semibold uppercase tracking-wider text-slate-500">
              {t("chat.toolInput")}
            </div>
            <pre className="max-h-40 overflow-auto rounded bg-[#090b10] p-2 font-mono text-[11px] text-slate-300">
              {safeJsonStringify(toolCall.input, 2)}
            </pre>
          </div>
          {toolCall.output !== null && (
            <div>
              <div className="mb-1 text-[10px] font-semibold uppercase tracking-wider text-slate-500">
                {t("chat.toolOutput")}
              </div>
              <pre
                className={`max-h-52 overflow-auto rounded p-2 font-mono text-[11px] whitespace-pre-wrap ${
                  toolCall.isError
                    ? "bg-rose-950/40 text-rose-200 border border-rose-500/30"
                    : "bg-[#090b10] text-slate-300"
                }`}
              >
                {toolCall.output}
              </pre>
            </div>
          )}
        </div>
      )}
    </div>
  );
};

/**
 * Streams arrive in bursty chunks; reveal them at a steady pace instead so text flows.
 * Speed scales with the backlog, so the display never lags far behind. Finished messages
 * render immediately.
 */
function useSmoothText(target: string, active: boolean): string {
  const [shown, setShown] = useState(target);
  const shownRef = useRef(target);
  const targetRef = useRef(target);
  targetRef.current = target;

  useEffect(() => {
    if (!active) {
      shownRef.current = targetRef.current;
      setShown(targetRef.current);
      return;
    }
    let raf = 0;
    let last = performance.now();
    let lastPaint = 0;
    const tick = (now: number) => {
      const goal = targetRef.current;
      let cur = shownRef.current;
      if (!goal.startsWith(cur)) cur = ""; // draft was replaced, restart from the new text
      const backlog = goal.length - cur.length;
      if (backlog > 0) {
        const dt = Math.min(now - last, 100);
        // ~60 chars/s minimum, otherwise drain the backlog in about 0.6 s.
        const step = Math.max(1, Math.round((Math.max(60, backlog / 0.6) * dt) / 1000));
        cur = goal.slice(0, cur.length + step);
        shownRef.current = cur;
        // Markdown re-render is the costly part: repaint at most ~40 times per second.
        if (now - lastPaint > 25 || cur.length === goal.length) {
          lastPaint = now;
          setShown(cur);
        }
      }
      last = now;
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [active]);

  return active ? shown : target;
}

const MARKDOWN_COMPONENTS = {
  pre({ children }: { children?: React.ReactNode }) {
    return <>{children}</>;
  },
  code({ className, children, ...props }: { className?: string; children?: React.ReactNode }) {
    const text = String(children ?? "");
    const isBlock = Boolean(className) || text.includes("\n");
    if (isBlock) {
      return <CodeBlock className={className}>{children}</CodeBlock>;
    }
    return (
      <code className={className} {...props}>
        {children}
      </code>
    );
  },
};

/**
 * Markdown parsing is the expensive part of a bubble. The app store re-renders every bubble on
 * each activity event (several per second while agents run), so only re-parse when the text
 * itself changes.
 */
const MarkdownBody = React.memo(function MarkdownBody({
  content,
  rawFallbackLabel,
}: {
  content: string;
  rawFallbackLabel: string;
}) {
  return (
    <MarkdownErrorBoundary content={content} rawFallbackLabel={rawFallbackLabel}>
      <ReactMarkdown remarkPlugins={[remarkGfm]} components={MARKDOWN_COMPONENTS}>
        {content}
      </ReactMarkdown>
    </MarkdownErrorBoundary>
  );
});

interface MessageBubbleProps {
  message?: Message;
  streamingDraft?: StreamingDraft;
  agent: Agent | null;
  onRetry?: () => void | Promise<void>;
}

export const MessageBubble: React.FC<MessageBubbleProps> = ({
  message,
  streamingDraft,
  agent,
  onRetry,
}) => {
  const { settings, t } = useAppStore();
  const [thinkingOpen, setThinkingOpen] = useState(false);

  const isStreaming = Boolean(streamingDraft);
  const role = isStreaming ? "assistant" : (message?.role ?? "assistant");
  const isUser = role === "user";
  const rawContent = isStreaming ? (streamingDraft?.content ?? "") : (message?.content ?? "");
  const content = useSmoothText(rawContent, isStreaming);
  const thinking = isStreaming
    ? (streamingDraft?.thinking || null)
    : (message?.thinking ?? null);
  const toolCalls = isStreaming
    ? (streamingDraft?.toolCalls ?? [])
    : (message?.toolCalls ?? []);
  const attachments = message?.attachments ?? [];
  const usage = message?.usage ?? null;
  const isError = message?.isError ?? false;

  const displayName = isUser
    ? t("chat.you")
    : (streamingDraft?.agentName ?? message?.agentName ?? agent?.name ?? t("chat.system"));
  const displayBackend =
    streamingDraft?.backend ?? message?.backend ?? agent?.backend ?? null;
  const avatarStyle = agent ? getAvatarStyle(agent.avatar) : null;
  const costFormatted = usage ? formatCost(usage.costUsd) : null;

  return (
    <div
      className={`group flex gap-3 py-3 ${
        isUser ? "flex-row-reverse" : "flex-row"
      }`}
    >
      {/* Avatar */}
      <div className="shrink-0 pt-0.5">
        {isUser ? (
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-slate-700/60 text-slate-200 ring-1 ring-slate-600/60">
            <User className="h-4 w-4" />
          </div>
        ) : (
          <div
            className={`flex h-8 w-8 items-center justify-center rounded-lg text-sm ring-1 ${
              avatarStyle
                ? `${avatarStyle.bgClass} ${avatarStyle.ringClass}`
                : "bg-indigo-500/20 text-indigo-300 ring-indigo-500/40"
            }`}
          >
            {avatarStyle?.emoji ?? "⚡"}
          </div>
        )}
      </div>

      {/* Content Column */}
      <div
        className={`min-w-0 max-w-[85%] flex-1 ${
          isUser ? "flex flex-col items-end" : ""
        }`}
      >
        {/* Header Metadata (Agent + Backend Label + Timestamp) */}
        <div
          className={`mb-1 flex flex-wrap items-center gap-2 text-xs ${
            isUser ? "justify-end" : "justify-start"
          }`}
        >
          <span className="font-semibold text-slate-200">{displayName}</span>

          {!isUser && displayBackend && (
            <span
              className={`inline-flex items-center rounded border px-1.5 py-0 text-[10px] font-medium leading-4 ${getBackendBadgeClass(displayBackend)}`}
            >
              {getBackendShortLabel(displayBackend)}
            </span>
          )}

          {isStreaming ? (
            <span className="text-[11px] text-indigo-400 animate-pulse">
              {t("chat.streaming")}
            </span>
          ) : (
            message?.createdAt && (
              <span className="text-[11px] text-slate-500">
                {formatTimeShort(message.createdAt, settings.locale)}
              </span>
            )
          )}
        </div>

        {/* Bubble Card */}
        <div
          className={`min-w-0 max-w-full overflow-hidden rounded-2xl px-4 py-3 [overflow-wrap:anywhere] ${
            isUser
              ? "bg-indigo-600/20 border border-indigo-500/35 text-slate-100"
              : isError
                ? "bg-rose-950/35 border border-rose-500/40 text-rose-100"
                : "bg-desk-surface border border-desk-border text-slate-100"
          }`}
        >
          {isError && (
            <div className="mb-2 flex items-center gap-1.5 text-xs font-medium text-rose-300">
              <AlertCircle className="h-3.5 w-3.5" />
              {t("error.generic")}
            </div>
          )}

          {/* Attachments */}
          {attachments.length > 0 && (
            <div className="mb-2.5 flex flex-wrap gap-1.5">
              {attachments.map((att) => (
                <div
                  key={att.id}
                  className="flex items-center gap-1.5 rounded-lg border border-desk-border bg-desk-bg/80 px-2.5 py-1 text-[11px] text-slate-300"
                >
                  {att.isImage ? (
                    <ImageIcon className="h-3.5 w-3.5 text-indigo-400" />
                  ) : (
                    <FileText className="h-3.5 w-3.5 text-slate-400" />
                  )}
                  <span className="max-w-[180px] truncate">{att.originalName}</span>
                  <span className="text-slate-500">{formatBytes(att.sizeBytes)}</span>
                </div>
              ))}
            </div>
          )}

          {/* Collapsible Thinking */}
          {thinking && (
            <div className="mb-2.5 rounded-lg border border-desk-border/80 bg-desk-bg/60">
              <button
                type="button"
                onClick={() => setThinkingOpen((v) => !v)}
                className="flex w-full items-center gap-1.5 px-2.5 py-1.5 text-[11px] font-medium text-slate-400 hover:text-slate-200"
              >
                {thinkingOpen ? (
                  <ChevronDown className="h-3 w-3" />
                ) : (
                  <ChevronRight className="h-3 w-3" />
                )}
                <Brain className="h-3 w-3 text-violet-400" />
                <span>{t("chat.thinking")}</span>
              </button>
              {thinkingOpen && (
                <div className="border-t border-desk-border/70 px-3 py-2 text-xs whitespace-pre-wrap text-slate-400 italic">
                  {thinking}
                </div>
              )}
            </div>
          )}

          {/* Tool Calls */}
          {toolCalls.length > 0 && (
            <div className="mb-2.5 space-y-1.5">
              {toolCalls.map((tc) => (
                <ToolCallCollapsible key={tc.id} toolCall={tc} />
              ))}
            </div>
          )}

          {/* Markdown Body */}
          {content ? (
            <div className="markdown-body">
              <MarkdownBody content={content} rawFallbackLabel={t("chat.rawTextFallback")} />
              {isStreaming && <span className="streaming-cursor" />}
            </div>
          ) : isStreaming ? (
            <div className="flex items-center gap-1.5 text-xs text-slate-400">
              <span className="streaming-cursor" />
            </div>
          ) : null}

          {isError && (
            <div className="mt-3 border-t border-rose-500/30 pt-2.5">
              <ErrorRecoveryActions
                message={content || t("error.generic")}
                backend={displayBackend}
                agentId={message?.agentId ?? agent?.id ?? null}
                onRetry={onRetry}
                compact
              />
            </div>
          )}
        </div>

        {/* Usage / Cost Pill */}
        {!isUser && usage && (
          <div className="mt-1.5 flex flex-wrap items-center gap-2 text-[10px] text-slate-500">
            <span className="rounded-full border border-desk-border bg-desk-surface px-2 py-0.5 font-mono">
              {t("chat.tokensUsage", {
                input: formatTokens(usage.inputTokens),
                output: formatTokens(usage.outputTokens),
              })}
            </span>
            {(usage.cacheReadTokens ?? 0) > 0 && (
              <span className="rounded-full border border-desk-border bg-desk-surface px-2 py-0.5 font-mono text-sky-300/80">
                cache {formatTokens(usage.cacheReadTokens ?? 0)}
              </span>
            )}
            {costFormatted && (
              <span className="rounded-full border border-desk-border bg-desk-surface px-2 py-0.5 font-mono text-emerald-400/80">
                {costFormatted}
              </span>
            )}
            {usage.durationMs !== null && (
              <span className="font-mono">
                {(usage.durationMs / 1000).toFixed(1)}s
              </span>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
