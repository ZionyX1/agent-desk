import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeftRight,
  AtSign,
  CheckCircle2,
  Crown,
  FileText,
  Folder,
  FolderKanban,
  GitFork,
  Hash,
  Image as ImageIcon,
  KeyRound,
  Layers,
  PanelRightClose,
  PanelRightOpen,
  Paperclip,
  Pencil,
  Play,
  Plus,
  RotateCcw,
  Send,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Square,
  Timer,
  X,
} from "lucide-react";
import { TAURI_COMMANDS, type Agent, type MessageAttachment } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import {
  compactPath,
  formatCountdown,
  formatTimeShort,
  getAvatarStyle,
  getBackendBadgeClass,
  formatAgentModel,
  getBackendShortLabel,
  getStatusDotClass,
} from "@/lib/format";
import { invokeCommand, pickAttachmentFiles } from "@/lib/tauri";
import { MessageBubble } from "./MessageBubble";
import { ApprovalCard } from "./ApprovalCard";
import { HandoffCard } from "./HandoffCard";
import { TeamPlanCard } from "./TeamPlanCard";
import { SwitchBackendModal } from "./SwitchBackendModal";

function formatMentionToken(name: string): string {
  return /\s/.test(name) ? `@"${name}" ` : `@${name} `;
}

export const ChatPane: React.FC = () => {
  const [switchingAgent, setSwitchingAgent] = useState<Agent | null>(null);
  const {
    projects,
    agents,
    selectedAgent,
    selectedChannel,
    selectedThread,
    messagesByThread,
    hasOlderByThread,
    loadOlderMessages,
    streamingByThread,
    pendingApprovals,
    pendingHandoffs,
    pendingTeamPlans,
    teamPlanBanner,
    clearTeamPlanBanner,
    rateLimitByAgent,
    dismissRateLimit,
    settings,
    rightPanelOpen,
    setRightPanelOpen,
    openCreateProjectWizard,
    openEditProjectWizard,
    openSharedSkills,
    launchProjectLead,
    openCreateAgentWizard,
    openEditAgentWizard,
    openEditChannelModal,
    openSettings,
    createThread,
    forkThread,
    sendMessage,
    sendChannelMessage,
    stopThread,
    retryLastTurn,
    reportError,
    t,
  } = useAppStore();

  const [draft, setDraft] = useState("");
  const [cursorPos, setCursorPos] = useState(0);
  const [attachments, setAttachments] = useState<MessageAttachment[]>([]);
  const [staging, setStaging] = useState(false);
  const [sending, setSending] = useState(false);
  const [launchingLead, setLaunchingLead] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [mentionIdx, setMentionIdx] = useState(0);
  const [mentionDismissed, setMentionDismissed] = useState(false);

  const bottomRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const sendingRef = useRef(false);
  const launchingLeadRef = useRef(false);
  const retryingRef = useRef(false);

  const isChannelMode = Boolean(selectedChannel);

  const activeProject = useMemo(() => {
    if (!isChannelMode || !selectedChannel) return null;
    return projects.find((p) => p.channelId === selectedChannel.id) ?? null;
  }, [isChannelMode, projects, selectedChannel]);

  const channelMembers = useMemo<Agent[]>(() => {
    if (!selectedChannel) return [];
    return selectedChannel.agentIds
      .map((id) => agents.find((a) => a.id === id))
      .filter((a): a is Agent => Boolean(a));
  }, [agents, selectedChannel]);

  // Threads load lazily (newest page first); older pages are fetched from the backend on demand.
  const threadMessages = selectedThread
    ? (messagesByThread[selectedThread.id] ?? [])
    : [];
  const hasOlder = selectedThread ? Boolean(hasOlderByThread[selectedThread.id]) : false;
  const [loadingOlder, setLoadingOlder] = useState(false);
  const showOlder = async () => {
    if (!selectedThread || loadingOlder) return;
    const el = feedRef.current;
    const prevHeight = el?.scrollHeight ?? 0;
    setLoadingOlder(true);
    stickToBottomRef.current = false;
    await loadOlderMessages(selectedThread.id);
    setLoadingOlder(false);
    // Keep the reader's place: the page grew above the current view.
    requestAnimationFrame(() => {
      if (el) el.scrollTop += el.scrollHeight - prevHeight;
    });
  };
  const streamingDraft = selectedThread
    ? streamingByThread[selectedThread.id]
    : undefined;
  const threadApprovals = selectedThread
    ? pendingApprovals.filter((p) => p.threadId === selectedThread.id)
    : [];
  const channelHandoffs = selectedChannel
    ? pendingHandoffs.filter((h) => h.channelId === selectedChannel.id)
    : [];
  const channelTeamPlans = useMemo(() => {
    if (!selectedChannel) return [];
    return pendingTeamPlans.filter(
      (p) =>
        p.channelId === selectedChannel.id ||
        (activeProject !== null && p.projectId === activeProject.id),
    );
  }, [activeProject, pendingTeamPlans, selectedChannel]);

  const activeTeamPlanBanner =
    activeProject && teamPlanBanner?.projectId === activeProject.id
      ? teamPlanBanner
      : null;

  const isRunning = Boolean(
    selectedThread?.isRunning || streamingDraft || channelHandoffs.length > 0,
  );

  const activeRateLimit = !isChannelMode && selectedAgent
    ? rateLimitByAgent[selectedAgent.id] ??
      (selectedAgent.status === "rate_limited"
        ? {
            threadId: selectedThread?.id ?? "",
            agentId: selectedAgent.id,
            backend: selectedAgent.backend,
            resetAt: selectedAgent.rateLimitResetAt,
            message: "",
          }
        : null)
    : null;

  const channelRateLimits = useMemo(() => {
    if (!isChannelMode) return [];
    const list: Array<{
      agent: Agent;
      resetAt: string | null;
      message: string;
    }> = [];
    for (const member of channelMembers) {
      const notice = rateLimitByAgent[member.id];
      if (notice) {
        list.push({
          agent: member,
          resetAt: notice.resetAt,
          message: notice.message,
        });
      } else if (member.status === "rate_limited") {
        list.push({
          agent: member,
          resetAt: member.rateLimitResetAt,
          message: "",
        });
      }
    }
    return list;
  }, [channelMembers, isChannelMode, rateLimitByAgent]);

  const directRateLimitExpired = Boolean(
    activeRateLimit?.resetAt &&
      !Number.isNaN(Date.parse(activeRateLimit.resetAt)) &&
      nowMs >= Date.parse(activeRateLimit.resetAt),
  );

  // Composer is blocked only while an active direct-mode rate limit hasn't reached its reset time
  const composerBlockedByRateLimit = Boolean(
    activeRateLimit && !directRateLimitExpired,
  );

  const hasAnyResetAt = Boolean(
    activeRateLimit?.resetAt || channelRateLimits.some((r) => Boolean(r.resetAt)),
  );

  useEffect(() => {
    if (!hasAnyResetAt) return;
    setNowMs(Date.now());
    const id = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(id);
  }, [hasAnyResetAt]);

  // Follow the bottom only while the user is already there, with instant scrolls: restarting a
  // smooth scroll on every streamed chunk made the feed stutter and pulled readers back down.
  const feedRef = useRef<HTMLDivElement | null>(null);
  const feedInnerRef = useRef<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef(true);
  const scrollFeedToBottom = () => {
    const el = feedRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  };
  useEffect(() => {
    stickToBottomRef.current = true;
    scrollFeedToBottom();
  }, [selectedThread?.id]);
  useEffect(() => {
    const inner = feedInnerRef.current;
    if (!inner || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      if (stickToBottomRef.current) scrollFeedToBottom();
    });
    ro.observe(inner);
    return () => ro.disconnect();
  }, []);
  useEffect(() => {
    if (stickToBottomRef.current) scrollFeedToBottom();
  }, [
    selectedThread?.id,
    threadMessages.length,
    streamingDraft?.content,
    streamingDraft?.toolCalls.length,
    threadApprovals.length,
    channelHandoffs.length,
    channelTeamPlans.length,
  ]);

  // @mention autocomplete detection in Shared Channels
  const mentionQuery = useMemo(() => {
    if (!isChannelMode || mentionDismissed) return null;
    const beforeCursor = draft.slice(0, cursorPos);
    const match = /(^|\s)@([^\s@"]*)$/.exec(beforeCursor);
    if (!match) return null;
    return {
      query: match[2],
      startIndex: beforeCursor.length - match[2].length - 1,
    };
  }, [cursorPos, draft, isChannelMode, mentionDismissed]);

  const mentionMatches = useMemo(() => {
    if (!mentionQuery) return [];
    const q = mentionQuery.query.toLowerCase();
    return channelMembers.filter(
      (a) =>
        a.name.toLowerCase().includes(q) ||
        a.name.toLowerCase().replace(/\s+/g, "-").includes(q),
    );
  }, [channelMembers, mentionQuery]);

  useEffect(() => {
    setMentionIdx(0);
  }, [mentionQuery?.query]);

  const insertMentionFromAutocomplete = (agent: Agent) => {
    if (!mentionQuery) return;
    const token = formatMentionToken(agent.name);
    const before = draft.slice(0, mentionQuery.startIndex);
    const after = draft.slice(cursorPos);
    const next = `${before}${token}${after}`;
    const nextPos = before.length + token.length;
    setDraft(next);
    setCursorPos(nextPos);
    setMentionDismissed(false);
    setTimeout(() => {
      textareaRef.current?.focus();
      textareaRef.current?.setSelectionRange(nextPos, nextPos);
    }, 0);
  };

  const appendMemberChipMention = (agent: Agent) => {
    const token = formatMentionToken(agent.name);
    const prefix = draft && !/\s$/.test(draft) ? `${draft} ` : draft;
    const next = `${prefix}${token}`;
    setDraft(next);
    setCursorPos(next.length);
    setTimeout(() => {
      textareaRef.current?.focus();
      textareaRef.current?.setSelectionRange(next.length, next.length);
    }, 0);
  };

  const handleAttach = async () => {
    const stageAgent = isChannelMode ? channelMembers[0] : selectedAgent;
    if (!stageAgent || staging) return;
    let paths: string[] = [];
    try {
      paths = await pickAttachmentFiles();
    } catch (err) {
      reportError(err, { agentId: stageAgent.id });
      return;
    }
    if (paths.length === 0) return;
    setStaging(true);
    try {
      const staged = await invokeCommand(TAURI_COMMANDS.STAGE_ATTACHMENTS, {
        agentId: stageAgent.id,
        sourcePaths: paths,
      });
      setAttachments((prev) => [...prev, ...staged]);
    } catch (err) {
      reportError(err, { agentId: stageAgent.id });
    } finally {
      setStaging(false);
    }
  };

  const handleRemoveAttachment = (id: string) => {
    setAttachments((prev) => prev.filter((a) => a.id !== id));
  };

  const handleSend = async () => {
    if (
      sendingRef.current ||
      composerBlockedByRateLimit ||
      (!draft.trim() && attachments.length === 0) ||
      isRunning
    ) {
      return;
    }
    if (!isChannelMode && !selectedAgent) return;
    if (isChannelMode && !selectedChannel) return;

    const text = draft;
    const files = attachments;

    sendingRef.current = true;
    setSending(true);
    try {
      const ok = isChannelMode
        ? await sendChannelMessage(text, files)
        : await sendMessage(text, files);
      if (ok) {
        setDraft("");
        setCursorPos(0);
        setAttachments([]);
        setMentionDismissed(false);
      }
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  };

  const handleStarterPrompt = async (text: string) => {
    if (sendingRef.current || isRunning || composerBlockedByRateLimit) return;
    sendingRef.current = true;
    setSending(true);
    try {
      await sendMessage(text);
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  };

  const handleRerunLead = async () => {
    if (!activeProject || launchingLeadRef.current || isRunning || sendingRef.current) {
      return;
    }
    launchingLeadRef.current = true;
    setLaunchingLead(true);
    try {
      await launchProjectLead(activeProject.id);
    } finally {
      launchingLeadRef.current = false;
      setLaunchingLead(false);
    }
  };

  const lastUserMessage = useMemo(() => {
    for (let i = threadMessages.length - 1; i >= 0; i -= 1) {
      if (threadMessages[i].role === "user") return threadMessages[i];
    }
    return null;
  }, [threadMessages]);

  const handleRetry = async () => {
    if (retryingRef.current || sendingRef.current || isRunning) return;
    retryingRef.current = true;
    setRetrying(true);
    try {
      if (isChannelMode) {
        if (lastUserMessage) {
          await sendChannelMessage(
            lastUserMessage.content,
            lastUserMessage.attachments,
          );
        } else if (activeProject) {
          await launchProjectLead(activeProject.id);
        }
      } else if (selectedThread) {
        await retryLastTurn(selectedThread.id);
      }
    } finally {
      retryingRef.current = false;
      setRetrying(false);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (mentionQuery && mentionMatches.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setMentionIdx((idx) => (idx + 1) % mentionMatches.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setMentionIdx(
          (idx) => (idx - 1 + mentionMatches.length) % mentionMatches.length,
        );
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        insertMentionFromAutocomplete(mentionMatches[mentionIdx] ?? mentionMatches[0]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setMentionDismissed(true);
        return;
      }
    }

    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void handleSend();
    }
  };

  const hasUserTurn = threadMessages.some((m) => m.role === "user");
  const countdown = formatCountdown(activeRateLimit?.resetAt ?? null, nowMs);

  // Empty State: No Agent & No Channel Selected
  if (!isChannelMode && !selectedAgent) {
    return (
      <main className="flex flex-1 flex-col items-center justify-center bg-desk-bg px-6 text-center">
        <div className="max-w-md rounded-2xl border border-desk-border bg-desk-surface p-8 shadow-xl">
          <div className="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-xl bg-indigo-500/15 text-indigo-300 ring-1 ring-indigo-500/35">
            <Sparkles className="h-6 w-6" />
          </div>
          <h2 className="text-lg font-semibold text-slate-100">
            {t("chat.emptyNoAgentTitle")}
          </h2>
          <p className="mt-2 text-xs leading-relaxed text-slate-400">
            {t("chat.emptyNoAgentDesc")}
          </p>
          <div className="mt-5 flex flex-wrap items-center justify-center gap-2">
            <button
              type="button"
              onClick={openCreateProjectWizard}
              className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-4 py-2 text-xs font-semibold text-white transition hover:bg-indigo-500"
            >
              <FolderKanban className="h-4 w-4" />
              {t("sidebar.newProject")}
            </button>
            <button
              type="button"
              onClick={openCreateAgentWizard}
              className="inline-flex items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-4 py-2 text-xs font-semibold text-slate-200 transition hover:border-indigo-500/50 hover:text-white"
            >
              <Plus className="h-4 w-4" />
              {t("sidebar.newAgent")}
            </button>
          </div>
        </div>
      </main>
    );
  }

  const directAvatar = selectedAgent ? getAvatarStyle(selectedAgent.avatar) : null;

  const resolveAgentForMessage = (agentId: string | null): Agent | null => {
    if (agentId) {
      const found = agents.find((a) => a.id === agentId);
      if (found) return found;
    }
    return isChannelMode ? null : selectedAgent;
  };

  return (
    <main className="flex min-w-0 flex-1 flex-col bg-desk-bg">
      {/* Header: Shared Channel Mode vs Direct Agent Mode */}
      {isChannelMode && selectedChannel ? (
        <header className="shrink-0 border-b border-desk-border bg-desk-surface/70">
          {/* Sleek Project Context Strip when viewing a Project's canonical Shared Channel */}
          {activeProject && (
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-indigo-500/25 bg-indigo-500/[0.08] px-4 py-2">
              <div className="flex min-w-0 flex-wrap items-center gap-2">
                <span className="inline-flex items-center gap-1 rounded-md bg-indigo-500/20 px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wider text-indigo-200 border border-indigo-500/35">
                  <FolderKanban className="h-3 w-3" />
                  {t("projectHeader.badge")}
                </span>
                <span className="truncate text-xs font-semibold text-slate-100">
                  {activeProject.name}
                </span>
                <span
                  title={activeProject.workspacePath}
                  className="hidden md:inline-flex items-center gap-1 font-mono text-[11px] text-slate-400"
                >
                  <Folder className="h-3 w-3 shrink-0" />
                  {compactPath(activeProject.workspacePath, 34)}
                </span>
                <div className="flex flex-wrap items-center gap-1">
                  {activeProject.allowedBackends.map((bk) => (
                    <span
                      key={bk}
                      title={t("projectHeader.allowedClis")}
                      className={`inline-flex items-center rounded border px-1.5 py-0 text-[10px] font-medium leading-4 ${getBackendBadgeClass(bk)}`}
                    >
                      {getBackendShortLabel(bk)}
                    </span>
                  ))}
                </div>
              </div>

              <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => openSharedSkills(activeProject.workspacePath)}
                  className="inline-flex items-center gap-1 rounded-lg border border-cyan-500/35 bg-cyan-500/10 px-2 py-1 text-[11px] font-medium text-cyan-200 transition hover:bg-cyan-500/20"
                >
                  <Layers className="h-3 w-3" />
                  <span>{t("projectHeader.sharedSkills")}</span>
                </button>
                <button
                  type="button"
                  onClick={() => openEditProjectWizard(activeProject)}
                  className="inline-flex items-center gap-1 rounded-lg border border-desk-border bg-desk-panel px-2 py-1 text-[11px] font-medium text-slate-200 transition hover:border-indigo-500/50 hover:text-white"
                >
                  <Pencil className="h-3 w-3" />
                  <span>{t("projectHeader.editRules")}</span>
                </button>
                <button
                  type="button"
                  disabled={isRunning || launchingLead || sending}
                  onClick={() => void handleRerunLead()}
                  title={t("projectHeader.rerunLeadTooltip")}
                  className="inline-flex items-center gap-1 rounded-lg bg-amber-500/20 border border-amber-500/40 px-2.5 py-1 text-[11px] font-semibold text-amber-200 transition hover:bg-amber-500/30 disabled:opacity-45"
                >
                  <Play className="h-3 w-3 fill-current" />
                  <span>{t("projectHeader.rerunLead")}</span>
                </button>
              </div>
            </div>
          )}

          <div className="px-4 py-2.5">
          <div className="flex items-center justify-between gap-3">
            <div className="flex min-w-0 items-center gap-2.5">
              <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-indigo-500/20 text-indigo-300 ring-1 ring-indigo-500/35">
                <Hash className="h-4 w-4" />
              </div>
              <div className="min-w-0">
                <div className="flex items-center gap-2">
                  <h1 className="truncate text-sm font-semibold text-slate-100">
                    #{selectedChannel.name}
                  </h1>
                  {selectedChannel.requireHandoffApproval && (
                    <span className="hidden sm:inline-flex items-center gap-1 rounded-full border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 text-[10px] font-medium text-emerald-300">
                      <ShieldCheck className="h-3 w-3" />
                      {t("channel.handoffApprovalOn")}
                    </span>
                  )}
                  {streamingDraft?.agentName && (
                    <span className="inline-flex items-center gap-1.5 rounded-full bg-indigo-500/15 px-2 py-0.5 text-[10px] font-medium text-indigo-200 animate-pulse">
                      <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                      {t("channel.streamingAgent", {
                        agent: streamingDraft.agentName,
                      })}
                    </span>
                  )}
                </div>
                {selectedChannel.description && (
                  <p className="truncate text-[11px] text-slate-400">
                    {selectedChannel.description}
                  </p>
                )}
              </div>
            </div>

            <div className="flex shrink-0 items-center gap-1.5">
              <button
                type="button"
                onClick={() => openEditChannelModal(selectedChannel)}
                className="flex items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-2.5 py-1.5 text-xs font-medium text-slate-300 transition hover:border-indigo-500/50 hover:text-white"
              >
                <Pencil className="h-3.5 w-3.5" />
                <span className="hidden sm:inline">{t("channel.editButton")}</span>
              </button>

              <button
                type="button"
                onClick={() => setRightPanelOpen(!rightPanelOpen)}
                title={t("chat.toggleRightPanel")}
                className="rounded-lg border border-desk-border bg-desk-panel p-1.5 text-slate-400 transition hover:border-indigo-500/50 hover:text-white"
              >
                {rightPanelOpen ? (
                  <PanelRightClose className="h-4 w-4" />
                ) : (
                  <PanelRightOpen className="h-4 w-4" />
                )}
              </button>
            </div>
          </div>

          {/* Clickable Member Agent Chips (with Team Lead crown badge) */}
          <div className="mt-2 flex flex-wrap items-center gap-1.5">
            {channelMembers.length === 0 ? (
              <span className="text-[11px] text-slate-500">
                {t("channel.noMembersHint")}
              </span>
            ) : (
              channelMembers.map((member) => {
                const av = getAvatarStyle(member.avatar);
                const isLead = activeProject?.leadAgentId === member.id;
                return (
                  <button
                    key={member.id}
                    type="button"
                    onClick={() => appendMemberChipMention(member)}
                    title={t("channel.memberChipTooltip", { name: member.name })}
                    className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] text-slate-200 transition hover:border-indigo-500/50 hover:bg-desk-panel ${
                      isLead
                        ? "border-amber-500/45 bg-amber-500/10"
                        : "border-desk-border bg-desk-bg/80"
                    }`}
                  >
                    <span
                      className={`h-1.5 w-1.5 rounded-full ${getStatusDotClass(member.status)}`}
                    />
                    {isLead && (
                      <Crown className="h-3 w-3 shrink-0 text-amber-400" />
                    )}
                    <span>{av.emoji}</span>
                    <span className="font-medium">@{member.name}</span>
                    {isLead && (
                      <span className="rounded bg-amber-500/20 px-1 py-0 text-[9px] font-semibold leading-4 text-amber-200">
                        {t("projectHeader.leadBadge")}
                      </span>
                    )}
                    <span
                      className={`rounded border px-1 py-0 text-[9px] leading-4 ${getBackendBadgeClass(member.backend)}`}
                    >
                      {getBackendShortLabel(member.backend)}
                    </span>
                  </button>
                );
              })
            )}
          </div>
          </div>
        </header>
      ) : selectedAgent && directAvatar ? (
        <header className="flex h-12 shrink-0 items-center justify-between gap-3 border-b border-desk-border bg-desk-surface/70 px-4">
          <div className="flex min-w-0 items-center gap-2.5">
            <div
              className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-xs ring-1 ${directAvatar.bgClass} ${directAvatar.ringClass}`}
            >
              {directAvatar.emoji}
            </div>

            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h1 className="truncate text-sm font-semibold text-slate-100">
                  {selectedAgent.name}
                </h1>
                <span
                  className={`inline-flex shrink-0 items-center rounded border px-1.5 py-0 text-[10px] font-medium leading-4 ${getBackendBadgeClass(selectedAgent.backend)}`}
                >
                  {getBackendShortLabel(selectedAgent.backend)}
                </span>
                <span
                  title={selectedAgent.model || "default"}
                  className="shrink-0 font-mono text-[11px] text-slate-400"
                >
                  {formatAgentModel(selectedAgent.model)}
                </span>
                <button
                  type="button"
                  onClick={() => setSwitchingAgent(selectedAgent)}
                  title={t("switchBackend.button")}
                  aria-label={t("switchBackend.button")}
                  className="shrink-0 rounded p-0.5 text-slate-500 transition hover:bg-desk-panel hover:text-slate-200"
                >
                  <ArrowLeftRight className="h-3 w-3" />
                </button>

                {(selectedAgent.autonomousMode || settings.automatedMode) && (
                  <span
                    title={t("chat.autonomousBadgeTooltip")}
                    className="inline-flex shrink-0 items-center gap-1 rounded-full border border-amber-500/40 bg-amber-500/15 px-2 py-0.5 text-[10px] font-semibold text-amber-300"
                  >
                    <ShieldAlert className="h-3 w-3" />
                    {t("chat.autonomousBadge")}
                  </span>
                )}
              </div>

              <div className="flex items-center gap-1.5 text-[11px] text-slate-500">
                <Folder className="h-3 w-3 shrink-0" />
                <span
                  title={selectedAgent.workspacePath}
                  className="truncate font-mono"
                >
                  {compactPath(selectedAgent.workspacePath, 48)}
                </span>
                {selectedThread?.parentThreadId && (
                  <span className="ml-1 inline-flex items-center gap-0.5 text-indigo-400">
                    <GitFork className="h-2.5 w-2.5" />
                    {t("chat.forkedFrom")}
                  </span>
                )}
              </div>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {selectedThread && (
              <button
                type="button"
                onClick={() => void forkThread(selectedThread.id)}
                title={t("chat.forkTooltip")}
                className="flex items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-2.5 py-1.5 text-xs font-medium text-slate-300 transition hover:border-indigo-500/50 hover:text-white"
              >
                <GitFork className="h-3.5 w-3.5" />
                <span className="hidden sm:inline">{t("chat.forkButton")}</span>
              </button>
            )}

            <button
              type="button"
              onClick={() => setRightPanelOpen(!rightPanelOpen)}
              title={t("chat.toggleRightPanel")}
              className="rounded-lg border border-desk-border bg-desk-panel p-1.5 text-slate-400 transition hover:border-indigo-500/50 hover:text-white"
            >
              {rightPanelOpen ? (
                <PanelRightClose className="h-4 w-4" />
              ) : (
                <PanelRightOpen className="h-4 w-4" />
              )}
            </button>
          </div>
        </header>
      ) : null}

      {/* Direct Rate-Limit Paused Banner */}
      {activeRateLimit && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs">
          <div className="flex items-start gap-2 text-rose-200">
            <Timer className="mt-0.5 h-4 w-4 shrink-0 text-rose-400" />
            <div>
              <div className="font-semibold text-rose-200">
                {t("chat.rateLimitTitle")}
              </div>
              <div className="mt-0.5 text-[11px] text-rose-300/85">
                {directRateLimitExpired
                  ? t("chat.rateLimitResetReached")
                  : activeRateLimit.message || t("chat.rateLimitComplianceNote")}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 text-xs text-rose-200">
            {!directRateLimitExpired && countdown && (
              <span className="rounded-md border border-rose-500/40 bg-rose-950/60 px-2.5 py-1 font-mono font-semibold">
                {t("chat.rateLimitResetIn", { countdown })}
              </span>
            )}
            {!directRateLimitExpired && activeRateLimit.resetAt && (
              <span className="font-mono text-[11px] text-rose-300/80">
                {t("chat.rateLimitResetAt", {
                  time: formatTimeShort(activeRateLimit.resetAt, settings.locale),
                })}
              </span>
            )}
            <button
              type="button"
              onClick={() => void dismissRateLimit(activeRateLimit.agentId)}
              className={
                directRateLimitExpired
                  ? "inline-flex items-center gap-1 rounded-md bg-emerald-600/90 px-2.5 py-1 text-[11px] font-semibold text-white transition hover:bg-emerald-500"
                  : "inline-flex items-center gap-1 rounded-md border border-rose-400/40 bg-rose-950/50 px-2.5 py-1 text-[11px] font-medium text-rose-100 transition hover:bg-rose-900/60"
              }
            >
              <RotateCcw className="h-3 w-3" />
              {t("chat.rateLimitDismissAndRetry")}
            </button>
            {selectedAgent && (
              <button
                type="button"
                onClick={() => openEditAgentWizard(selectedAgent)}
                className="inline-flex items-center gap-1 rounded-md border border-rose-400/40 bg-rose-950/50 px-2 py-1 text-[11px] font-medium text-rose-100 transition hover:bg-rose-900/60"
              >
                <Pencil className="h-3 w-3" />
                {t("error.action.editAgent")}
              </button>
            )}
            <button
              type="button"
              onClick={() => openSettings("apiKeys")}
              className="inline-flex items-center gap-1 rounded-md border border-rose-400/40 bg-rose-950/50 px-2 py-1 text-[11px] font-medium text-rose-100 transition hover:bg-rose-900/60"
            >
              <KeyRound className="h-3 w-3" />
              {t("error.action.openApiKeys")}
            </button>
          </div>
        </div>
      )}

      {/* Channel / Project Rate-Limit Non-Blocking Banner */}
      {isChannelMode && channelRateLimits.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-amber-500/35 bg-amber-500/10 px-4 py-2 text-xs text-amber-100">
          <div className="flex items-start gap-2">
            <Timer className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />
            <div>
              <div className="font-semibold text-amber-200">
                {t("chat.channelRateLimitTitle", {
                  agents: channelRateLimits.map((r) => `@${r.agent.name}`).join(", "),
                })}
              </div>
              <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11px] text-amber-200/85">
                {channelRateLimits.map((entry) => {
                  const entryCd = formatCountdown(entry.resetAt, nowMs);
                  const expired = Boolean(
                    entry.resetAt &&
                      !Number.isNaN(Date.parse(entry.resetAt)) &&
                      nowMs >= Date.parse(entry.resetAt),
                  );
                  return (
                    <span
                      key={entry.agent.id}
                      className="inline-flex items-center gap-1.5 rounded-md border border-amber-500/35 bg-amber-950/40 px-2 py-0.5"
                    >
                      <span className="font-medium">@{entry.agent.name}</span>
                      {!expired && entryCd && (
                        <span className="font-mono text-amber-200">
                          {t("chat.rateLimitResetIn", { countdown: entryCd })}
                        </span>
                      )}
                      <button
                        type="button"
                        onClick={() => void dismissRateLimit(entry.agent.id)}
                        className={
                          expired
                            ? "font-semibold text-emerald-300 underline hover:text-emerald-200"
                            : "text-amber-200 underline hover:text-white"
                        }
                      >
                        {t("chat.rateLimitDismissAndRetry")}
                      </button>
                      <button
                        type="button"
                        onClick={() => openEditAgentWizard(entry.agent)}
                        className="text-amber-300 underline hover:text-white"
                      >
                        {t("error.action.editAgent")}
                      </button>
                    </span>
                  );
                })}
              </div>
            </div>
          </div>

          <button
            type="button"
            onClick={() => openSettings("apiKeys")}
            className="inline-flex shrink-0 items-center gap-1 rounded-md border border-amber-400/40 bg-amber-950/50 px-2 py-1 text-[11px] font-medium text-amber-100 transition hover:bg-amber-900/60"
          >
            <KeyRound className="h-3 w-3" />
            {t("error.action.openApiKeys")}
          </button>
        </div>
      )}

      {/* Team Plan Resolved Confirmation Banner */}
      {activeTeamPlanBanner && (
        <div
          className={`flex items-center justify-between gap-2 border-b px-4 py-2 text-xs ${
            activeTeamPlanBanner.approved
              ? "border-emerald-500/35 bg-emerald-500/12 text-emerald-200"
              : "border-amber-500/35 bg-amber-500/12 text-amber-200"
          }`}
        >
          <div className="flex items-center gap-2 min-w-0">
            <CheckCircle2
              className={`h-4 w-4 shrink-0 ${
                activeTeamPlanBanner.approved
                  ? "text-emerald-400"
                  : "text-amber-400"
              }`}
            />
            <span className="truncate">
              {activeTeamPlanBanner.approved
                ? activeTeamPlanBanner.createdCount > 0
                  ? t("teamPlan.bannerApproved", {
                      count: activeTeamPlanBanner.createdCount,
                      names: activeTeamPlanBanner.createdNames.join(", "),
                    })
                  : t("teamPlan.bannerApprovedEmpty")
                : t("teamPlan.bannerRejected", {
                    reason: activeTeamPlanBanner.reason
                      ? ` (${activeTeamPlanBanner.reason})`
                      : "",
                  })}
            </span>
          </div>
          <button
            type="button"
            onClick={clearTeamPlanBanner}
            title={t("error.dismiss")}
            className="shrink-0 rounded p-1 opacity-80 hover:bg-white/10 hover:opacity-100"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* Message Feed */}
      <div
        ref={feedRef}
        onScroll={(e) => {
          const el = e.currentTarget;
          stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
        }}
        className="flex-1 overflow-y-auto px-4 py-4"
      >
        <div ref={feedInnerRef} className="mx-auto max-w-3xl">
          {isChannelMode && selectedChannel ? (
            threadMessages.length === 0 && !streamingDraft ? (
              <div className="my-10 rounded-2xl border border-desk-border bg-desk-surface/60 p-6 text-center">
                <div className="mx-auto mb-3 flex h-11 w-11 items-center justify-center rounded-xl bg-indigo-500/15 text-indigo-300 ring-1 ring-indigo-500/35">
                  <Hash className="h-5 w-5" />
                </div>
                <h3 className="text-sm font-semibold text-slate-100">
                  {t("channel.emptyTitle", { name: selectedChannel.name })}
                </h3>
                <p className="mt-1 text-xs text-slate-400">
                  {t("channel.emptyDesc")}
                </p>
              </div>
            ) : (
              <>
                {hasOlder && (
                  <div className="mb-3 flex justify-center">
                    <button
                      type="button"
                      disabled={loadingOlder}
                      onClick={() => void showOlder()}
                      className="rounded-full border border-desk-border bg-desk-surface px-3 py-1 text-xs text-slate-300 hover:bg-desk-panel disabled:opacity-50"
                    >
                      {t("chat.loadOlder")}
                    </button>
                  </div>
                )}
                {threadMessages.map((msg) => (
                  <MessageBubble
                    key={msg.id}
                    message={msg}
                    agent={resolveAgentForMessage(msg.agentId)}
                    onRetry={
                      msg.isError && !isRunning && !sending && !retrying
                        ? handleRetry
                        : undefined
                    }
                  />
                ))}

                {streamingDraft && (
                  <MessageBubble
                    streamingDraft={streamingDraft}
                    agent={resolveAgentForMessage(streamingDraft.agentId)}
                  />
                )}
              </>
            )
          ) : !selectedThread && selectedAgent ? (
            <div className="my-12 rounded-2xl border border-dashed border-desk-border bg-desk-surface/50 p-8 text-center">
              <h3 className="text-sm font-semibold text-slate-200">
                {t("chat.emptyNoThreadTitle")}
              </h3>
              <p className="mt-1.5 text-xs text-slate-400">
                {t("chat.emptyNoThreadDesc", { agent: selectedAgent.name })}
              </p>
              <button
                type="button"
                onClick={() => void createThread(selectedAgent.id)}
                className="mt-4 inline-flex items-center gap-1.5 rounded-lg bg-indigo-600/90 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
              >
                <Plus className="h-3.5 w-3.5" />
                {t("sidebar.newThread")}
              </button>
            </div>
          ) : threadMessages.length === 0 && !streamingDraft && selectedAgent && directAvatar ? (
            <div className="my-10 rounded-2xl border border-desk-border bg-desk-surface/60 p-6 text-center">
              <div
                className={`mx-auto mb-3 flex h-11 w-11 items-center justify-center rounded-xl text-lg ring-1 ${directAvatar.bgClass} ${directAvatar.ringClass}`}
              >
                {directAvatar.emoji}
              </div>
              <h3 className="text-sm font-semibold text-slate-100">
                {t("chat.emptyMessagesTitle", {
                  workspace: compactPath(selectedAgent.workspacePath, 42),
                })}
              </h3>
              <p className="mt-1 text-xs text-slate-400">
                {t("chat.emptyMessagesDesc", { agent: selectedAgent.name })}
              </p>

              <div className="mt-5 grid grid-cols-1 gap-2 sm:grid-cols-3">
                {(
                  [
                    "chat.starterPrompt1",
                    "chat.starterPrompt2",
                    "chat.starterPrompt3",
                  ] as const
                ).map((promptKey) => {
                  const text = t(promptKey);
                  return (
                    <button
                      key={promptKey}
                      type="button"
                      disabled={sending || isRunning || composerBlockedByRateLimit}
                      onClick={() => void handleStarterPrompt(text)}
                      className="rounded-xl border border-desk-border bg-desk-bg/80 p-3 text-left text-xs text-slate-300 transition hover:border-indigo-500/50 hover:bg-desk-panel hover:text-white disabled:opacity-45"
                    >
                      {text}
                    </button>
                  );
                })}
              </div>
            </div>
          ) : (
            <>
              {hasOlder && (
                  <div className="mb-3 flex justify-center">
                    <button
                      type="button"
                      disabled={loadingOlder}
                      onClick={() => void showOlder()}
                      className="rounded-full border border-desk-border bg-desk-surface px-3 py-1 text-xs text-slate-300 hover:bg-desk-panel disabled:opacity-50"
                    >
                      {t("chat.loadOlder")}
                    </button>
                  </div>
                )}
                {threadMessages.map((msg) => (
                <MessageBubble
                  key={msg.id}
                  message={msg}
                  agent={resolveAgentForMessage(msg.agentId)}
                  onRetry={
                    msg.isError &&
                    !isRunning &&
                    !sending &&
                    !retrying &&
                    !composerBlockedByRateLimit
                      ? handleRetry
                      : undefined
                  }
                />
              ))}

              {streamingDraft && (
                <MessageBubble
                  streamingDraft={streamingDraft}
                  agent={resolveAgentForMessage(streamingDraft.agentId)}
                />
              )}
            </>
          )}

          {/* Inline Pending Tool Approval Cards */}
          {threadApprovals.map((req) => (
            <ApprovalCard key={req.requestId} request={req} />
          ))}

          {/* Inline Pending Channel Handoff Cards */}
          {channelHandoffs.map((req) => (
            <HandoffCard key={req.requestId} request={req} />
          ))}

          {/* Inline Pending Autonomous Team Plan Proposals */}
          {channelTeamPlans.map((proposal) => (
            <TeamPlanCard key={proposal.requestId} proposal={proposal} />
          ))}

          <div ref={bottomRef} />
        </div>
      </div>

      {/* Composer with @mention Autocomplete */}
      <div className="shrink-0 border-t border-desk-border bg-desk-surface/70 px-4 py-3">
        <div className="relative mx-auto max-w-3xl">
          {/* @mention Autocomplete Popover */}
          {mentionQuery && mentionMatches.length > 0 && (
            <div className="absolute bottom-full left-0 z-30 mb-2 w-72 overflow-hidden rounded-xl border border-desk-border bg-desk-surface shadow-2xl">
              <div className="flex items-center gap-1.5 border-b border-desk-border bg-desk-panel/70 px-3 py-1.5 text-[10px] font-semibold uppercase tracking-wider text-slate-400">
                <AtSign className="h-3 w-3 text-indigo-400" />
                {t("channel.mentionHint")}
              </div>
              <ul className="max-h-48 overflow-y-auto p-1">
                {mentionMatches.map((member, idx) => {
                  const av = getAvatarStyle(member.avatar);
                  const active = idx === mentionIdx;
                  return (
                    <li key={member.id}>
                      <button
                        type="button"
                        onMouseDown={(e) => {
                          e.preventDefault();
                          insertMentionFromAutocomplete(member);
                        }}
                        onMouseEnter={() => setMentionIdx(idx)}
                        className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition ${
                          active
                            ? "bg-indigo-600/25 text-white"
                            : "text-slate-300 hover:bg-desk-panel"
                        }`}
                      >
                        <span className="flex items-center gap-2 min-w-0">
                          <span>{av.emoji}</span>
                          <span className="truncate font-medium">
                            {member.name}
                          </span>
                        </span>
                        <span
                          className={`shrink-0 rounded border px-1 py-0 text-[9px] leading-4 ${getBackendBadgeClass(member.backend)}`}
                        >
                          {getBackendShortLabel(member.backend)}
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            </div>
          )}

          {/* Attached File Chips */}
          {attachments.length > 0 && (
            <div className="mb-2 flex flex-wrap gap-1.5">
              {attachments.map((att) => (
                <span
                  key={att.id}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-indigo-500/30 bg-indigo-500/10 px-2.5 py-1 text-xs text-indigo-200"
                >
                  {att.isImage ? (
                    <ImageIcon className="h-3.5 w-3.5" />
                  ) : (
                    <FileText className="h-3.5 w-3.5" />
                  )}
                  <span className="max-w-[180px] truncate">{att.originalName}</span>
                  <button
                    type="button"
                    onClick={() => handleRemoveAttachment(att.id)}
                    title={t("chat.removeAttachment")}
                    className="rounded p-0.5 text-indigo-300 hover:bg-indigo-500/20 hover:text-white"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </span>
              ))}
            </div>
          )}

          <div className="flex items-end gap-2 rounded-xl border border-desk-border bg-desk-bg p-2 focus-within:border-indigo-500/60">
            {/* Attach Button */}
            <button
              type="button"
              disabled={
                staging ||
                sending ||
                composerBlockedByRateLimit ||
                (isChannelMode && channelMembers.length === 0)
              }
              onClick={() => void handleAttach()}
              title={t("chat.attachFiles")}
              className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-slate-400 transition hover:bg-desk-panel hover:text-slate-100 disabled:opacity-40"
            >
              <Paperclip className="h-4 w-4" />
            </button>

            {/* Prompt Input */}
            <textarea
              ref={textareaRef}
              rows={1}
              value={draft}
              disabled={composerBlockedByRateLimit || sending}
              onChange={(e) => {
                setDraft(e.target.value);
                setCursorPos(e.target.selectionStart ?? e.target.value.length);
                setMentionDismissed(false);
              }}
              onClick={(e) =>
                setCursorPos(e.currentTarget.selectionStart ?? draft.length)
              }
              onKeyUp={(e) =>
                setCursorPos(e.currentTarget.selectionStart ?? draft.length)
              }
              onKeyDown={handleKeyDown}
              placeholder={
                composerBlockedByRateLimit
                  ? t("chat.composerDisabledRateLimit")
                  : isChannelMode && selectedChannel
                    ? t("channel.composerPlaceholder", {
                        name: selectedChannel.name,
                      })
                    : selectedAgent
                      ? t("chat.composerPlaceholder", {
                          agent: selectedAgent.name,
                        })
                      : t("chat.composerNoAgent")
              }
              className="max-h-36 min-h-[32px] flex-1 resize-none bg-transparent py-1.5 text-sm text-slate-100 placeholder-slate-500 focus:outline-none disabled:opacity-50"
            />

            {/* Action Buttons: Retry / Stop / Send */}
            <div className="flex shrink-0 items-center gap-1.5">
              {selectedThread &&
                hasUserTurn &&
                !isRunning &&
                !sending &&
                !composerBlockedByRateLimit && (
                  <button
                    type="button"
                    disabled={retrying}
                    onClick={() => void handleRetry()}
                    title={t("chat.retryTooltip")}
                    className="flex h-8 items-center gap-1 rounded-lg border border-desk-border bg-desk-panel px-2.5 text-xs font-medium text-slate-300 transition hover:border-indigo-500/50 hover:text-white disabled:opacity-45"
                  >
                    <RotateCcw className="h-3.5 w-3.5" />
                    <span className="hidden sm:inline">{t("chat.retry")}</span>
                  </button>
                )}

              {isRunning && selectedThread ? (
                <button
                  type="button"
                  onClick={() => void stopThread(selectedThread.id)}
                  className="flex h-8 items-center gap-1.5 rounded-lg bg-rose-600 px-3 text-xs font-semibold text-white transition hover:bg-rose-500"
                >
                  <Square className="h-3 w-3 fill-current" />
                  <span>{t("chat.stop")}</span>
                </button>
              ) : (
                <button
                  type="button"
                  disabled={
                    sending ||
                    composerBlockedByRateLimit ||
                    (!draft.trim() && attachments.length === 0)
                  }
                  onClick={() => void handleSend()}
                  className="flex h-8 items-center gap-1.5 rounded-lg bg-indigo-600 px-3 text-xs font-semibold text-white transition hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-40"
                >
                  <Send className="h-3.5 w-3.5" />
                  <span>{t("chat.send")}</span>
                </button>
              )}
            </div>
          </div>
        </div>
      </div>
      <SwitchBackendModal agent={switchingAgent} onClose={() => setSwitchingAgent(null)} />
    </main>
  );
};
