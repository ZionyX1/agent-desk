import React, { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  CalendarClock,
  KeyRound,
  Pencil,
  Play,
  Plus,
  Trash2,
  X,
} from "lucide-react";
import type { Schedule } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import {
  formatDateTime,
  getBackendBadgeClass,
  getBackendShortLabel,
} from "@/lib/format";

export const SchedulesModal: React.FC = () => {
  const {
    schedulesOpen,
    setSchedulesOpen,
    schedules,
    agents,
    complianceStatus,
    settings,
    refreshSchedules,
    createSchedule,
    updateSchedule,
    deleteSchedule,
    runScheduleNow,
    openSettings,
    t,
  } = useAppStore();

  const [formOpen, setFormOpen] = useState(false);
  const [editing, setEditing] = useState<Schedule | null>(null);
  const [name, setName] = useState("");
  const [agentId, setAgentId] = useState("");
  const [cronExpr, setCronExpr] = useState("0 9 * * *");
  const [prompt, setPrompt] = useState("");
  const [enabled, setEnabled] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [runningId, setRunningId] = useState<string | null>(null);
  const [togglingId, setTogglingId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const savingRef = useRef(false);

  useEffect(() => {
    if (schedulesOpen) {
      void refreshSchedules();
      setFormOpen(false);
      setEditing(null);
      setError(null);
      setListError(null);
    }
  }, [schedulesOpen, refreshSchedules]);

  if (!schedulesOpen) return null;

  const openCreate = () => {
    setEditing(null);
    setName("");
    setAgentId(agents[0]?.id ?? "");
    setCronExpr("0 9 * * *");
    setPrompt("");
    setEnabled(true);
    setError(null);
    setFormOpen(true);
  };

  const openEdit = (sched: Schedule) => {
    setEditing(sched);
    setName(sched.name);
    setAgentId(sched.agentId);
    setCronExpr(sched.cronExpr);
    setPrompt(sched.prompt);
    setEnabled(sched.enabled);
    setError(null);
    setFormOpen(true);
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (savingRef.current) return;
    if (!name.trim() || !agentId || !cronExpr.trim() || !prompt.trim()) {
      setError(t("schedules.validation.required"));
      return;
    }
    savingRef.current = true;
    setSaving(true);
    setError(null);
    try {
      if (editing) {
        await updateSchedule({
          id: editing.id,
          name: name.trim(),
          cronExpr: cronExpr.trim(),
          prompt: prompt.trim(),
          enabled,
        });
      } else {
        await createSchedule({
          name: name.trim(),
          agentId,
          cronExpr: cronExpr.trim(),
          prompt: prompt.trim(),
          enabled,
        });
      }
      setFormOpen(false);
      setEditing(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  };

  const handleToggleEnabled = async (sched: Schedule) => {
    if (togglingId === sched.id) return;
    setTogglingId(sched.id);
    setListError(null);
    try {
      await updateSchedule({
        id: sched.id,
        enabled: !sched.enabled,
      });
    } catch (err) {
      setListError(err instanceof Error ? err.message : String(err));
    } finally {
      setTogglingId(null);
    }
  };

  const handleDeleteSchedule = async (id: string) => {
    if (deletingId === id) return;
    setDeletingId(id);
    setListError(null);
    try {
      await deleteSchedule(id);
    } finally {
      setDeletingId(null);
    }
  };

  const handleRunNow = async (id: string) => {
    if (runningId === id) return;
    setRunningId(id);
    setListError(null);
    try {
      const result = await runScheduleNow(id);
      if (!result) {
        setListError(t("error.generic"));
      }
    } finally {
      setRunningId(null);
    }
  };

  const hasSubscriptionSchedule = schedules.some((s) => {
    const ag = agents.find((a) => a.id === s.agentId);
    return ag && (ag.backend === "claude_code" || ag.backend === "agy");
  });

  const showApiKeyRecommendation =
    complianceStatus.showApiKeyBanner ||
    settings.dailyScheduleCap > 5 ||
    (hasSubscriptionSchedule && !settings.apiKeyAdapterEnabled);

  const capPct = Math.min(
    100,
    Math.round(
      (complianceStatus.dailyScheduledRunsUsed /
        Math.max(1, complianceStatus.dailyScheduleCap)) *
        100,
    ),
  );

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={() => setSchedulesOpen(false)}
    >
      <div
        className="flex max-h-[88vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-4">
          <div className="flex items-start gap-2.5">
            <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-indigo-500/15 text-indigo-300 ring-1 ring-indigo-500/35">
              <CalendarClock className="h-4 w-4" />
            </div>
            <div>
              <h2 className="text-base font-semibold text-slate-100">
                {t("schedules.title")}
              </h2>
              <p className="mt-0.5 text-xs text-slate-400">
                {t("schedules.subtitle")}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={() => setSchedulesOpen(false)}
            className="rounded-lg p-1.5 text-slate-400 hover:bg-desk-panel hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Daily Cap Meter + New Button */}
        <div className="border-b border-desk-border bg-desk-bg/50 px-5 py-3 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex-1 min-w-[200px]">
              <div className="flex items-center justify-between text-[11px] font-medium text-slate-300">
                <span>
                  {t("schedules.dailyCapMeter", {
                    used: complianceStatus.dailyScheduledRunsUsed,
                    cap: complianceStatus.dailyScheduleCap,
                  })}
                </span>
                <span className="font-mono text-slate-500">{capPct}%</span>
              </div>
              <div className="mt-1 h-1.5 w-full overflow-hidden rounded-full bg-desk-panel">
                <div
                  className={`h-full transition-all ${
                    capPct >= 100
                      ? "bg-rose-500"
                      : capPct >= 75
                        ? "bg-amber-400"
                        : "bg-indigo-500"
                  }`}
                  style={{ width: `${capPct}%` }}
                />
              </div>
            </div>

            {!formOpen && (
              <button
                type="button"
                disabled={agents.length === 0}
                onClick={openCreate}
                className="flex shrink-0 items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-semibold text-white transition hover:bg-indigo-500 disabled:opacity-40"
              >
                <Plus className="h-3.5 w-3.5" />
                {t("schedules.newTask")}
              </button>
            )}
          </div>

          {showApiKeyRecommendation && (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-200">
              <div className="flex items-start gap-2 min-w-0 flex-1">
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-400" />
                <div>
                  <span className="font-semibold text-amber-300">
                    {t("schedules.subscriptionBannerTitle")}:{" "}
                  </span>
                  <span className="text-amber-200/90">
                    {t("schedules.subscriptionBannerBody")}
                  </span>
                </div>
              </div>
              <button
                type="button"
                onClick={() => {
                  setSchedulesOpen(false);
                  openSettings("apiKeys");
                }}
                className="flex shrink-0 items-center gap-1 rounded-md border border-amber-500/40 bg-amber-500/15 px-2.5 py-1 text-[11px] font-medium text-amber-200 hover:bg-amber-500/25"
              >
                <KeyRound className="h-3 w-3" />
                {t("schedules.openApiKeys")}
              </button>
            </div>
          )}
        </div>

        {/* Body: Create/Edit Form OR Schedule List */}
        <div className="flex-1 overflow-y-auto p-5">
          {!formOpen && listError && (
            <div className="mb-3 flex items-center justify-between gap-2 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
              <div className="flex items-center gap-2 min-w-0">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                <span>{listError}</span>
              </div>
              <button
                type="button"
                onClick={() => setListError(null)}
                className="rounded p-0.5 text-rose-300 hover:text-white"
              >
                <X className="h-3 w-3" />
              </button>
            </div>
          )}
          {formOpen ? (
            <form onSubmit={(e) => void handleSave(e)} className="space-y-4">
              <div className="text-sm font-semibold text-slate-100">
                {editing ? t("schedules.editTask") : t("schedules.newTask")}
              </div>

              {error && (
                <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
                  {error}
                </div>
              )}

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block text-xs font-medium text-slate-300">
                    {t("schedules.nameLabel")}
                  </label>
                  <input
                    type="text"
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    placeholder={t("schedules.namePlaceholder")}
                    className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                  />
                </div>

                <div>
                  <label className="mb-1 block text-xs font-medium text-slate-300">
                    {t("schedules.agentLabel")}
                  </label>
                  <select
                    value={agentId}
                    disabled={Boolean(editing)}
                    onChange={(e) => setAgentId(e.target.value)}
                    className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-xs text-slate-100 focus:border-indigo-500 focus:outline-none disabled:opacity-60"
                  >
                    {agents.map((a) => (
                      <option key={a.id} value={a.id}>
                        {a.name} ({getBackendShortLabel(a.backend)})
                      </option>
                    ))}
                  </select>
                </div>
              </div>

              <div>
                <div className="mb-1 flex flex-wrap items-center justify-between gap-2">
                  <label className="text-xs font-medium text-slate-300">
                    {t("schedules.cronLabel")}
                  </label>
                  <div className="flex items-center gap-1.5">
                    {(
                      [
                        { label: t("schedules.presetDaily9am"), expr: "0 9 * * *" },
                        { label: t("schedules.presetEvery6h"), expr: "0 */6 * * *" },
                        {
                          label: t("schedules.presetWeekdays8am"),
                          expr: "0 8 * * 1-5",
                        },
                      ] as const
                    ).map((p) => (
                      <button
                        key={p.expr}
                        type="button"
                        onClick={() => setCronExpr(p.expr)}
                        className="rounded border border-desk-border bg-desk-panel px-2 py-0.5 text-[10px] text-slate-300 hover:border-indigo-500/50 hover:text-white"
                      >
                        {p.label}
                      </button>
                    ))}
                  </div>
                </div>
                <input
                  type="text"
                  value={cronExpr}
                  onChange={(e) => setCronExpr(e.target.value)}
                  placeholder={t("schedules.cronPlaceholder")}
                  className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 font-mono text-xs text-slate-100 focus:border-indigo-500 focus:outline-none"
                />
              </div>

              <div>
                <label className="mb-1 block text-xs font-medium text-slate-300">
                  {t("schedules.promptLabel")}
                </label>
                <textarea
                  rows={3}
                  value={prompt}
                  onChange={(e) => setPrompt(e.target.value)}
                  placeholder={t("schedules.promptPlaceholder")}
                  className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                />
              </div>

              <label className="flex items-center gap-2 text-xs text-slate-200 cursor-pointer">
                <input
                  type="checkbox"
                  checked={enabled}
                  onChange={(e) => setEnabled(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-desk-border bg-desk-panel text-indigo-500"
                />
                <span>{t("schedules.enabledLabel")}</span>
              </label>

              <div className="flex justify-end gap-2 pt-2">
                <button
                  type="button"
                  onClick={() => {
                    setFormOpen(false);
                    setEditing(null);
                  }}
                  className="rounded-lg border border-desk-border bg-desk-panel px-3.5 py-1.5 text-xs text-slate-300 hover:text-white"
                >
                  {t("common.cancel")}
                </button>
                <button
                  type="submit"
                  disabled={saving}
                  className="rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-50"
                >
                  {t("common.save")}
                </button>
              </div>
            </form>
          ) : schedules.length === 0 ? (
            <div className="py-12 text-center text-xs text-slate-500">
              {t("schedules.empty")}
            </div>
          ) : (
            <ul className="space-y-2.5">
              {schedules.map((sched) => {
                const agent = agents.find((a) => a.id === sched.agentId);
                return (
                  <li
                    key={sched.id}
                    className="rounded-xl border border-desk-border bg-desk-bg/65 p-3.5"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-xs font-semibold text-slate-100">
                            {sched.name}
                          </span>
                          <span className="rounded bg-desk-panel px-2 py-0.5 font-mono text-[10px] text-indigo-300 border border-desk-border">
                            {sched.cronExpr}
                          </span>
                          {agent && (
                            <span
                              className={`rounded border px-1.5 py-0 text-[10px] leading-4 ${getBackendBadgeClass(agent.backend)}`}
                            >
                              {agent.name} · {getBackendShortLabel(agent.backend)}
                            </span>
                          )}
                        </div>
                        <p className="mt-1.5 text-xs text-slate-300">
                          {sched.prompt}
                        </p>
                        <div className="mt-2 flex flex-wrap gap-3 text-[10px] text-slate-500">
                          <span>
                            {sched.lastRunAt
                              ? t("schedules.lastRun", {
                                  time: formatDateTime(
                                    sched.lastRunAt,
                                    settings.locale,
                                  ),
                                })
                              : t("schedules.neverRan")}
                          </span>
                          {sched.nextRunAt && sched.enabled && (
                            <span>
                              {t("schedules.nextRun", {
                                time: formatDateTime(
                                  sched.nextRunAt,
                                  settings.locale,
                                ),
                              })}
                            </span>
                          )}
                        </div>
                      </div>

                      <div className="flex shrink-0 items-center gap-1.5">
                        <button
                          type="button"
                          disabled={togglingId === sched.id}
                          onClick={() => void handleToggleEnabled(sched)}
                          className={`rounded-md px-2 py-1 text-[10px] font-semibold transition disabled:opacity-45 ${
                            sched.enabled
                              ? "bg-emerald-500/15 text-emerald-300 border border-emerald-500/35"
                              : "bg-desk-panel text-slate-400 border border-desk-border"
                          }`}
                        >
                          {sched.enabled
                            ? t("common.enabled")
                            : t("common.disabled")}
                        </button>

                        <button
                          type="button"
                          disabled={runningId === sched.id}
                          onClick={() => void handleRunNow(sched.id)}
                          className="flex items-center gap-1 rounded-lg bg-indigo-600/25 px-2.5 py-1 text-[11px] font-medium text-indigo-200 hover:bg-indigo-600/40 disabled:opacity-50"
                        >
                          <Play className="h-3 w-3" />
                          {runningId === sched.id
                            ? t("schedules.runningNow")
                            : t("schedules.runNow")}
                        </button>

                        <button
                          type="button"
                          title={t("common.edit")}
                          onClick={() => openEdit(sched)}
                          className="rounded-lg p-1.5 text-slate-400 hover:bg-desk-panel hover:text-white"
                        >
                          <Pencil className="h-3.5 w-3.5" />
                        </button>

                        <button
                          type="button"
                          disabled={deletingId === sched.id}
                          title={t("common.delete")}
                          onClick={() => void handleDeleteSchedule(sched.id)}
                          className="rounded-lg p-1.5 text-slate-400 hover:bg-rose-500/15 hover:text-rose-300 disabled:opacity-45"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </div>
    </div>
  );
};
