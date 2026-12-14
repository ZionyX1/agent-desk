import React, { useEffect, useRef, useState } from "react";
import { AlertTriangle, Hash, ShieldCheck, X } from "lucide-react";
import { useAppStore } from "@/lib/store";
import {
  getAvatarStyle,
  getBackendBadgeClass,
  getBackendShortLabel,
} from "@/lib/format";

export const ChannelModal: React.FC = () => {
  const {
    channelModalOpen,
    editingChannel,
    closeChannelModal,
    agents,
    createChannel,
    updateChannel,
    t,
  } = useAppStore();

  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [selectedAgentIds, setSelectedAgentIds] = useState<string[]>([]);
  const [requireHandoffApproval, setRequireHandoffApproval] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const submittingRef = useRef(false);
  const agentsRef = useRef(agents);
  agentsRef.current = agents;
  const initKeyRef = useRef<string | null>(null);

  // Initialize form ONLY when modal opens or editing target changes — NOT on background AGENT_STATUS updates
  useEffect(() => {
    if (!channelModalOpen) {
      initKeyRef.current = null;
      return;
    }
    const key = editingChannel ? `edit:${editingChannel.id}` : "create";
    if (initKeyRef.current === key) return;
    initKeyRef.current = key;

    setError(null);
    if (editingChannel) {
      setName(editingChannel.name);
      setDescription(editingChannel.description);
      setSelectedAgentIds(editingChannel.agentIds);
      setRequireHandoffApproval(editingChannel.requireHandoffApproval);
    } else {
      setName("");
      setDescription("");
      setSelectedAgentIds(agentsRef.current.map((a) => a.id));
      setRequireHandoffApproval(true);
    }
  }, [channelModalOpen, editingChannel]);

  if (!channelModalOpen) return null;

  const toggleMember = (agentId: string) => {
    setSelectedAgentIds((prev) =>
      prev.includes(agentId)
        ? prev.filter((id) => id !== agentId)
        : [...prev, agentId],
    );
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (submittingRef.current) return;
    const cleanedName = name.trim().replace(/^#+/, "");
    if (!cleanedName) {
      setError(t("channelModal.validation.nameRequired"));
      return;
    }
    if (selectedAgentIds.length === 0) {
      setError(t("channelModal.validation.membersRequired"));
      return;
    }

    submittingRef.current = true;
    setSubmitting(true);
    setError(null);
    try {
      if (editingChannel) {
        await updateChannel({
          id: editingChannel.id,
          name: cleanedName,
          description: description.trim(),
          agentIds: selectedAgentIds,
          requireHandoffApproval,
        });
      } else {
        await createChannel({
          name: cleanedName,
          description: description.trim(),
          agentIds: selectedAgentIds,
          requireHandoffApproval,
        });
      }
      closeChannelModal();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={closeChannelModal}
    >
      <div
        className="flex max-h-[88vh] w-full max-w-lg flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-4">
          <div className="flex items-start gap-2.5">
            <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-indigo-500/15 text-indigo-300 ring-1 ring-indigo-500/35">
              <Hash className="h-4 w-4" />
            </div>
            <div>
              <h2 className="text-base font-semibold text-slate-100">
                {editingChannel
                  ? t("channelModal.editTitle")
                  : t("channelModal.createTitle")}
              </h2>
              <p className="mt-0.5 text-xs text-slate-400">
                {t("channelModal.subtitle")}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={closeChannelModal}
            className="rounded-lg p-1.5 text-slate-400 hover:bg-desk-panel hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Form */}
        <form
          onSubmit={(e) => void handleSubmit(e)}
          className="flex flex-1 flex-col overflow-hidden"
        >
          <div className="flex-1 overflow-y-auto px-5 py-4 space-y-4">
            <div>
              <label className="mb-1.5 block text-xs font-medium text-slate-300">
                {t("channelModal.nameLabel")}
              </label>
              <div className="relative">
                <Hash className="pointer-events-none absolute left-3 top-2.5 h-3.5 w-3.5 text-slate-500" />
                <input
                  type="text"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder={t("channelModal.namePlaceholder")}
                  className="w-full rounded-lg border border-desk-border bg-desk-bg py-2 pl-8 pr-3 text-sm text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                />
              </div>
            </div>

            <div>
              <label className="mb-1.5 block text-xs font-medium text-slate-300">
                {t("channelModal.descLabel")}
              </label>
              <input
                type="text"
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder={t("channelModal.descPlaceholder")}
                className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-xs text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
              />
            </div>

            {/* Member Agents */}
            <div>
              <label className="mb-2 block text-xs font-medium text-slate-300">
                {t("channelModal.membersLabel")}
              </label>
              {agents.length === 0 ? (
                <div className="rounded-lg border border-dashed border-desk-border bg-desk-bg/50 p-3 text-xs text-slate-500">
                  {t("channelModal.noAgents")}
                </div>
              ) : (
                <div className="space-y-1.5 max-h-48 overflow-y-auto pr-1">
                  {agents.map((agent) => {
                    const checked = selectedAgentIds.includes(agent.id);
                    const av = getAvatarStyle(agent.avatar);
                    return (
                      <label
                        key={agent.id}
                        className={`flex items-center justify-between gap-3 rounded-lg border px-3 py-2 cursor-pointer transition ${
                          checked
                            ? "border-indigo-500/50 bg-indigo-500/10"
                            : "border-desk-border bg-desk-bg/60 hover:border-slate-600"
                        }`}
                      >
                        <div className="flex items-center gap-2.5 min-w-0">
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={() => toggleMember(agent.id)}
                            className="h-3.5 w-3.5 rounded border-desk-border bg-desk-panel text-indigo-500 focus:ring-indigo-500"
                          />
                          <div
                            className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-xs ring-1 ${av.bgClass} ${av.ringClass}`}
                          >
                            {av.emoji}
                          </div>
                          <span className="truncate text-xs font-medium text-slate-100">
                            {agent.name}
                          </span>
                        </div>
                        <span
                          className={`shrink-0 rounded border px-1.5 py-0 text-[10px] font-medium leading-4 ${getBackendBadgeClass(agent.backend)}`}
                        >
                          {getBackendShortLabel(agent.backend)}
                        </span>
                      </label>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Require Handoff Approval Toggle */}
            <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-3.5">
              <label className="flex items-start justify-between gap-3 cursor-pointer">
                <div className="flex items-start gap-2">
                  <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-400" />
                  <div>
                    <div className="text-xs font-medium text-slate-100">
                      {t("channelModal.requireApprovalLabel")}
                    </div>
                    <div className="mt-0.5 text-[11px] text-slate-400">
                      {t("channelModal.requireApprovalDesc")}
                    </div>
                  </div>
                </div>
                <input
                  type="checkbox"
                  checked={requireHandoffApproval}
                  onChange={(e) => setRequireHandoffApproval(e.target.checked)}
                  className="mt-1 h-4 w-4 rounded border-desk-border bg-desk-panel text-indigo-500"
                />
              </label>
            </div>
          </div>

          {/* Pinned Error Banner above Footer (always visible regardless of scroll) */}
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
              onClick={closeChannelModal}
              className="rounded-lg border border-desk-border bg-desk-panel px-3.5 py-1.5 text-xs font-medium text-slate-300 hover:text-white"
            >
              {t("common.cancel")}
            </button>
            <button
              type="submit"
              disabled={submitting || agents.length === 0}
              className="rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-semibold text-white transition hover:bg-indigo-500 disabled:opacity-45"
            >
              {editingChannel
                ? t("channelModal.saveButton")
                : t("channelModal.createButton")}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
