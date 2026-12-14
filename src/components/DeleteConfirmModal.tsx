import React, { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  FolderKanban,
  Hash,
  Info,
  Loader2,
  ShieldCheck,
  Trash2,
  X,
} from "lucide-react";
import type { Agent, Channel, Project } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import {
  getAvatarStyle,
  getBackendBadgeClass,
  getBackendShortLabel,
} from "@/lib/format";
import { extractErrorMessage } from "@/lib/errors";

export type DeleteConfirmTarget =
  | { kind: "project"; project: Project }
  | { kind: "channel"; channel: Channel };

export interface AgentCleanupBreakdown {
  exclusiveAgents: Agent[];
  sharedAgents: Agent[];
}

/**
 * Partition a project's or channel's member agents into:
 * - `exclusiveAgents`: agents NOT referenced by any other remaining project (`leadAgentId`)
 *   or remaining channel (`agentIds`).
 * - `sharedAgents`: agents still referenced elsewhere and therefore guaranteed to be kept.
 *
 * Mirrors the exact Rust + browser mock exclusive-agent deletion logic 1-to-1.
 */
export function computeAgentCleanupBreakdown(
  target: DeleteConfirmTarget,
  projects: Project[],
  channels: Channel[],
  agents: Agent[],
): AgentCleanupBreakdown {
  const candidateIds: string[] = [];
  const seenCandidates = new Set<string>();
  const addCandidate = (id: string | null | undefined) => {
    if (id && !seenCandidates.has(id)) {
      seenCandidates.add(id);
      candidateIds.push(id);
    }
  };

  let excludedProjectId: string | null = null;
  let excludedChannelId: string | null = null;

  if (target.kind === "project") {
    const project = target.project;
    excludedProjectId = project.id;
    excludedChannelId = project.channelId ?? null;
    addCandidate(project.leadAgentId);
    if (project.channelId) {
      const linkedChannel = channels.find((c) => c.id === project.channelId);
      if (linkedChannel) {
        for (const aid of linkedChannel.agentIds) {
          addCandidate(aid);
        }
      }
    }
  } else {
    const channel = target.channel;
    excludedChannelId = channel.id;
    for (const aid of channel.agentIds) {
      addCandidate(aid);
    }
  }

  const referencedElsewhere = new Set<string>();
  for (const project of projects) {
    if (project.id === excludedProjectId) continue;
    if (project.leadAgentId) {
      referencedElsewhere.add(project.leadAgentId);
    }
  }
  for (const channel of channels) {
    if (channel.id === excludedChannelId) continue;
    for (const aid of channel.agentIds) {
      referencedElsewhere.add(aid);
    }
  }

  const agentMap = new Map(agents.map((a) => [a.id, a]));
  const exclusiveAgents: Agent[] = [];
  const sharedAgents: Agent[] = [];

  for (const id of candidateIds) {
    const agent = agentMap.get(id);
    if (!agent) continue;
    if (referencedElsewhere.has(id)) {
      sharedAgents.push(agent);
    } else {
      exclusiveAgents.push(agent);
    }
  }

  return { exclusiveAgents, sharedAgents };
}

interface DeleteConfirmModalProps {
  target: DeleteConfirmTarget | null;
  onClose: () => void;
}

export const DeleteConfirmModal: React.FC<DeleteConfirmModalProps> = ({
  target,
  onClose,
}) => {
  const { projects, channels, agents, deleteProject, deleteChannel, t } =
    useAppStore();

  const [deleteExclusiveAgents, setDeleteExclusiveAgents] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submittingRef = useRef(false);
  const initKeyRef = useRef<string | null>(null);

  // Resolve live target from store so member list stays accurate if updated
  const resolvedTarget = useMemo<DeleteConfirmTarget | null>(() => {
    if (!target) return null;
    if (target.kind === "project") {
      const live = projects.find((p) => p.id === target.project.id);
      return { kind: "project", project: live ?? target.project };
    }
    const live = channels.find((c) => c.id === target.channel.id);
    return { kind: "channel", channel: live ?? target.channel };
  }, [target, projects, channels]);

  const breakdown = useMemo<AgentCleanupBreakdown>(() => {
    if (!resolvedTarget) {
      return { exclusiveAgents: [], sharedAgents: [] };
    }
    return computeAgentCleanupBreakdown(
      resolvedTarget,
      projects,
      channels,
      agents,
    );
  }, [resolvedTarget, projects, channels, agents]);

  const targetKey = resolvedTarget
    ? resolvedTarget.kind === "project"
      ? `project:${resolvedTarget.project.id}`
      : `channel:${resolvedTarget.channel.id}`
    : null;

  // Initialize checkbox default ONLY when modal opens or target changes
  // Project -> default CHECKED (true), Shared Channel -> default UNCHECKED (false)
  useEffect(() => {
    if (!resolvedTarget || !targetKey) {
      initKeyRef.current = null;
      return;
    }
    if (initKeyRef.current === targetKey) return;
    initKeyRef.current = targetKey;

    setError(null);
    setSubmitting(false);
    submittingRef.current = false;
    setDeleteExclusiveAgents(resolvedTarget.kind === "project");
  }, [resolvedTarget, targetKey]);

  // Close on Escape key unless currently submitting
  useEffect(() => {
    if (!resolvedTarget) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !submittingRef.current) {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [resolvedTarget, onClose]);

  if (!resolvedTarget) return null;

  const { exclusiveAgents, sharedAgents } = breakdown;
  const hasExclusive = exclusiveAgents.length > 0;
  const isProject = resolvedTarget.kind === "project";
  const itemName = isProject
    ? resolvedTarget.project.name
    : resolvedTarget.channel.name;

  const title = isProject
    ? t("deleteModal.projectTitle", { name: itemName })
    : t("deleteModal.channelTitle", { name: itemName });

  const warningText = isProject
    ? t("deleteModal.projectWarning")
    : t("deleteModal.channelWarning");

  const exclusiveLabel =
    exclusiveAgents.length === 1
      ? t("deleteModal.deleteExclusiveSingle", { count: 1 })
      : t("deleteModal.deleteExclusivePlural", {
          count: exclusiveAgents.length,
        });

  const sharedNames = sharedAgents.map((a) => a.name).join(", ");
  const sharedKeptText =
    sharedAgents.length === 1
      ? t("deleteModal.sharedKeptSingle", { count: 1, names: sharedNames })
      : t("deleteModal.sharedKeptPlural", {
          count: sharedAgents.length,
          names: sharedNames,
        });

  const handleClose = () => {
    if (submittingRef.current) return;
    onClose();
  };

  const handleConfirm = async () => {
    if (submittingRef.current) return;
    submittingRef.current = true;
    setSubmitting(true);
    setError(null);
    try {
      const shouldDeleteAgents = hasExclusive && deleteExclusiveAgents;
      if (resolvedTarget.kind === "project") {
        await deleteProject(resolvedTarget.project.id, shouldDeleteAgents);
      } else {
        await deleteChannel(resolvedTarget.channel.id, shouldDeleteAgents);
      }
      onClose();
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  const modalContent = (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={handleClose}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="delete-confirm-modal-title"
        className="flex max-h-[88vh] w-full max-w-md flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-4">
          <div className="flex items-start gap-3 min-w-0">
            <div className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-rose-500/15 text-rose-300 ring-1 ring-rose-500/35">
              {isProject ? (
                <FolderKanban className="h-4 w-4" />
              ) : (
                <Hash className="h-4 w-4" />
              )}
            </div>
            <div className="min-w-0">
              <h2
                id="delete-confirm-modal-title"
                className="break-words text-sm font-semibold text-slate-100"
              >
                {title}
              </h2>
              <p className="mt-1 text-xs leading-relaxed text-slate-400">
                {warningText}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={handleClose}
            disabled={submitting}
            aria-label={t("common.close")}
            className="ml-2 shrink-0 rounded-lg p-1.5 text-slate-400 transition hover:bg-desk-panel hover:text-white disabled:opacity-40"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="flex-1 overflow-y-auto px-5 py-4 space-y-3">
          {hasExclusive ? (
            <label
              className={`block rounded-xl border p-3.5 transition cursor-pointer ${
                deleteExclusiveAgents
                  ? "border-rose-500/45 bg-rose-500/10"
                  : "border-desk-border bg-desk-bg/60 hover:border-slate-600"
              } ${submitting ? "pointer-events-none opacity-60" : ""}`}
            >
              <div className="flex items-start gap-2.5">
                <input
                  type="checkbox"
                  checked={deleteExclusiveAgents}
                  disabled={submitting}
                  onChange={(e) => setDeleteExclusiveAgents(e.target.checked)}
                  className="mt-0.5 h-4 w-4 shrink-0 rounded border-desk-border bg-desk-panel text-rose-500 focus:ring-rose-500"
                />
                <div className="min-w-0 flex-1">
                  <div className="text-xs font-semibold text-slate-100">
                    {exclusiveLabel}
                  </div>
                  <p className="mt-0.5 text-[11px] leading-relaxed text-slate-400">
                    {t("deleteModal.deleteExclusiveDesc")}
                  </p>
                </div>
              </div>

              {/* Exclusive agent pills */}
              <div className="mt-3 flex flex-wrap gap-1.5 pl-6">
                {exclusiveAgents.map((agent) => {
                  const avatar = getAvatarStyle(agent.avatar);
                  return (
                    <span
                      key={agent.id}
                      className="inline-flex max-w-full items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel/90 px-2 py-1 text-[11px] text-slate-200"
                    >
                      <span
                        className={`flex h-4 w-4 shrink-0 items-center justify-center rounded text-[10px] ring-1 ${avatar.bgClass} ${avatar.ringClass}`}
                      >
                        {avatar.emoji}
                      </span>
                      <span className="truncate font-medium">{agent.name}</span>
                      <span
                        className={`shrink-0 rounded border px-1 py-0 text-[9px] font-medium leading-3.5 ${getBackendBadgeClass(agent.backend)}`}
                      >
                        {getBackendShortLabel(agent.backend)}
                      </span>
                    </span>
                  );
                })}
              </div>
            </label>
          ) : (
            <div className="flex items-start gap-2.5 rounded-xl border border-desk-border bg-desk-bg/50 px-3.5 py-3 text-xs text-slate-400">
              <Info className="mt-0.5 h-4 w-4 shrink-0 text-slate-500" />
              <span className="leading-relaxed">
                {t("deleteModal.noExclusiveAgents")}
              </span>
            </div>
          )}

          {/* Shared agents reassuring note */}
          {sharedAgents.length > 0 && (
            <div className="flex items-start gap-2.5 rounded-xl border border-emerald-500/20 bg-emerald-500/5 px-3.5 py-2.5 text-xs text-slate-300">
              <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-400" />
              <span className="break-words leading-relaxed text-slate-400">
                {sharedKeptText}
              </span>
            </div>
          )}
        </div>

        {/* Inline Error Banner */}
        {error && (
          <div className="flex items-center gap-2 border-t border-rose-500/40 bg-rose-500/10 px-5 py-2.5 text-xs text-rose-300">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            <span className="break-words">{error}</span>
          </div>
        )}

        {/* Footer */}
        <div className="flex items-center justify-end gap-2 border-t border-desk-border bg-desk-panel/50 px-5 py-3">
          <button
            type="button"
            onClick={handleClose}
            disabled={submitting}
            className="rounded-lg border border-desk-border bg-desk-panel px-3.5 py-1.5 text-xs font-medium text-slate-300 transition hover:text-white disabled:opacity-45"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            onClick={() => void handleConfirm()}
            disabled={submitting}
            className="inline-flex items-center gap-1.5 rounded-lg bg-rose-600 px-4 py-1.5 text-xs font-semibold text-white transition hover:bg-rose-500 disabled:opacity-50"
          >
            {submitting ? (
              <>
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                <span>{t("deleteModal.deleting")}</span>
              </>
            ) : (
              <>
                <Trash2 className="h-3.5 w-3.5" />
                <span>
                  {isProject
                    ? t("deleteModal.confirmProject")
                    : t("deleteModal.confirmChannel")}
                </span>
              </>
            )}
          </button>
        </div>
      </div>
    </div>
  );

  if (typeof document !== "undefined") {
    return createPortal(modalContent, document.body);
  }
  return modalContent;
};
