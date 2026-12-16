import React, { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle,
  ClipboardList,
  ExternalLink,
  FolderOpen,
  GitBranch,
  GitMerge,
  Pause,
  Play,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import type {
  AgentUsageRow,
  PullRequestInfo,
  StudioLease,
  WavePlan,
  WorktreeInfo,
} from "@/types/ipc";
import { TAURI_COMMANDS } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import { formatTokens } from "@/lib/format";
import { invokeCommand, pickWorkspaceDirectory } from "@/lib/tauri";

const REPO_KEY = "agentdesk.dispatch.repoPath";
const TEMPLATE_KEY = "agentdesk.dispatch.templateAgentId";

function readPref(key: string): string {
  try {
    return window.localStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

function writePref(key: string, value: string) {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    /* storage unavailable: preference is just not remembered */
  }
}

function errText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * Dispatcher helper for the mech-agent-kit workflow: shows the wave computed from
 * docs/STATUS.md + docs/tasks/ and lets the human press "Go" per task, which creates
 * ../mech-wt/<task> on the task branch and (optionally) a worktree-scoped implementer agent.
 */
export const DispatchModal: React.FC = () => {
  const { dispatchOpen, setDispatchOpen, agents, reloadAgents, selectAgent, t } = useAppStore();

  const [repoPath, setRepoPath] = useState<string>(() => readPref(REPO_KEY));
  const [templateId, setTemplateId] = useState<string>(() => readPref(TEMPLATE_KEY));
  const [plan, setPlan] = useState<WavePlan | null>(null);
  const [worktrees, setWorktrees] = useState<WorktreeInfo[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [tab, setTab] = useState<"wave" | "prs" | "agents">("wave");
  const [leases, setLeases] = useState<Record<string, StudioLease>>({});
  const [prs, setPrs] = useState<PullRequestInfo[] | null>(null);
  const [confirmed, setConfirmed] = useState<Record<number, boolean>>({});
  const [usage, setUsage] = useState<AgentUsageRow[]>([]);

  const refresh = useCallback(async () => {
    const repo = repoPath.trim();
    if (!repo) return;
    setBusy("plan");
    setError(null);
    try {
      const [p, w, l] = await Promise.all([
        invokeCommand(TAURI_COMMANDS.PLAN_DISPATCH_WAVE, { repoPath: repo }),
        invokeCommand(TAURI_COMMANDS.LIST_TASK_WORKTREES, { repoPath: repo }),
        invokeCommand(TAURI_COMMANDS.LIST_STUDIO_LEASES, { repoPath: repo }),
      ]);
      setPlan(p);
      setWorktrees(w.filter((x) => !x.isMain));
      setLeases(Object.fromEntries(l));
      writePref(REPO_KEY, repo);
    } catch (err) {
      setPlan(null);
      setError(errText(err));
    } finally {
      setBusy(null);
    }
  }, [repoPath]);

  const loadPrs = useCallback(async () => {
    const repo = repoPath.trim();
    if (!repo) return;
    setBusy("prs");
    setError(null);
    try {
      setPrs(await invokeCommand(TAURI_COMMANDS.LIST_PULL_REQUESTS, { repoPath: repo }));
    } catch (err) {
      setPrs(null);
      setError(errText(err));
    } finally {
      setBusy(null);
    }
  }, [repoPath]);

  const loadUsage = useCallback(async () => {
    try {
      setUsage(await invokeCommand(TAURI_COMMANDS.AGENT_USAGE_SUMMARY));
    } catch (err) {
      setError(errText(err));
    }
  }, []);

  useEffect(() => {
    if (!dispatchOpen) return;
    if (tab === "prs") void loadPrs();
    if (tab === "agents") void loadUsage();
  }, [dispatchOpen, tab, loadPrs, loadUsage]);

  useEffect(() => {
    if (dispatchOpen) {
      setNotice(null);
      setError(null);
      if (repoPath.trim()) void refresh();
    }
    // Only when the modal opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dispatchOpen]);

  if (!dispatchOpen) return null;

  const go = async (taskId: string) => {
    setBusy(taskId);
    setError(null);
    setNotice(null);
    try {
      const res = await invokeCommand(TAURI_COMMANDS.CREATE_TASK_WORKTREE, {
        input: {
          repoPath: repoPath.trim(),
          taskId,
          templateAgentId: templateId || null,
        },
      });
      setNotice(
        t("dispatch.created", {
          path: res.worktree.path,
          branch: res.worktree.branch ?? "",
        }),
      );
      if (res.agent) {
        await reloadAgents();
        await selectAgent(res.agent.id);
      }
      await refresh();
    } catch (err) {
      setError(errText(err));
    } finally {
      setBusy(null);
    }
  };

  const remove = async (taskId: string) => {
    setBusy(`rm-${taskId}`);
    setError(null);
    try {
      await invokeCommand(TAURI_COMMANDS.REMOVE_TASK_WORKTREE, {
        repoPath: repoPath.trim(),
        taskId,
      });
      await refresh();
    } catch (err) {
      setError(errText(err));
    } finally {
      setBusy(null);
    }
  };

  const run = async (key: string, fn: () => Promise<void>) => {
    setBusy(key);
    setError(null);
    setNotice(null);
    try {
      await fn();
    } catch (err) {
      setError(errText(err));
    } finally {
      setBusy(null);
    }
  };

  const merge = (pr: PullRequestInfo) =>
    run(`merge-${pr.number}`, async () => {
      await invokeCommand(TAURI_COMMANDS.MERGE_PULL_REQUEST, {
        repoPath: repoPath.trim(),
        number: pr.number,
        humanConfirmed: Boolean(confirmed[pr.number]),
      });
      setNotice(t("dispatch.merged", { number: pr.number }));
      await loadPrs();
    });

  const updateBranch = (pr: PullRequestInfo) =>
    run(`upd-${pr.number}`, async () => {
      await invokeCommand(TAURI_COMMANDS.UPDATE_PULL_REQUEST_BRANCH, {
        repoPath: repoPath.trim(),
        number: pr.number,
      });
      await loadPrs();
    });

  const togglePause = (row: AgentUsageRow) =>
    run(`pause-${row.agentId}`, async () => {
      await invokeCommand(TAURI_COMMANDS.SET_AGENT_PAUSED, {
        agentId: row.agentId,
        paused: !row.paused,
      });
      await loadUsage();
    });

  const releaseSlot = (taskId: string) =>
    run(`rel-${taskId}`, async () => {
      await invokeCommand(TAURI_COMMANDS.RELEASE_STUDIO_SLOT, {
        repoPath: repoPath.trim(),
        taskId,
      });
      await refresh();
    });

  const dailySummary = () =>
    run("summary", async () => {
      await invokeCommand(TAURI_COMMANDS.CREATE_DAILY_SUMMARY, {
        repoPath: repoPath.trim() || null,
      });
      setNotice(t("dispatch.summaryCreated"));
    });

  const tabBtn = (id: "wave" | "prs" | "agents", label: string) => (
    <button
      type="button"
      onClick={() => {
        setTab(id);
        setError(null);
        setNotice(null);
      }}
      className={`rounded-md px-2.5 py-1 text-[11px] font-medium ${
        tab === id ? "bg-indigo-600 text-white" : "text-slate-300 hover:bg-desk-panel"
      }`}
    >
      {label}
    </button>
  );

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
      onClick={() => setDispatchOpen(false)}
    >
      <div
        className="flex max-h-[88vh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-3">
          <div>
            <h2 className="flex items-center gap-2 text-sm font-semibold text-white">
              <GitBranch className="h-4 w-4 text-emerald-400" />
              {t("dispatch.title")}
            </h2>
            <p className="mt-1 text-[11px] leading-relaxed text-slate-400">{t("dispatch.subtitle")}</p>
          </div>
          <button
            type="button"
            onClick={() => setDispatchOpen(false)}
            className="rounded p-1 text-slate-400 hover:bg-desk-panel hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="space-y-4 overflow-y-auto px-5 py-4 text-xs text-slate-200">
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="block">
              <span className="mb-1 block text-[11px] text-slate-400">{t("dispatch.repoLabel")}</span>
              <div className="flex gap-2">
                <input
                  value={repoPath}
                  onChange={(e) => setRepoPath(e.target.value)}
                  placeholder={t("dispatch.repoPlaceholder")}
                  className="min-w-0 flex-1 rounded-md border border-desk-border bg-desk-bg px-2 py-1.5 font-mono text-[11px] text-slate-100"
                />
                <button
                  type="button"
                  onClick={async () => {
                    const picked = await pickWorkspaceDirectory(repoPath || undefined);
                    if (picked) setRepoPath(picked);
                  }}
                  className="inline-flex items-center gap-1 rounded-md border border-desk-border px-2 text-[11px] text-slate-300 hover:bg-desk-panel"
                >
                  <FolderOpen className="h-3.5 w-3.5" />
                  {t("dispatch.pick")}
                </button>
              </div>
            </label>
            <label className="block">
              <span className="mb-1 block text-[11px] text-slate-400">{t("dispatch.templateLabel")}</span>
              <select
                value={templateId}
                onChange={(e) => {
                  setTemplateId(e.target.value);
                  writePref(TEMPLATE_KEY, e.target.value);
                }}
                className="w-full rounded-md border border-desk-border bg-desk-bg px-2 py-1.5 text-[11px] text-slate-100"
              >
                <option value="">{t("dispatch.noTemplate")}</option>
                {agents.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name} ({a.backend})
                  </option>
                ))}
              </select>
            </label>
          </div>
          <p className="text-[11px] leading-relaxed text-slate-500">{t("dispatch.templateHint")}</p>

          <div className="flex flex-wrap items-center gap-1 border-b border-desk-border pb-2">
            {tabBtn("wave", t("dispatch.tabWave"))}
            {tabBtn("prs", t("dispatch.tabPrs"))}
            {tabBtn("agents", t("dispatch.tabAgents"))}
            <button
              type="button"
              disabled={busy !== null}
              onClick={() => void dailySummary()}
              className="ml-auto inline-flex items-center gap-1 rounded-md border border-desk-border px-2.5 py-1 text-[11px] text-slate-300 hover:bg-desk-panel disabled:opacity-50"
            >
              <ClipboardList className="h-3.5 w-3.5" />
              {t("dispatch.dailySummary")}
            </button>
          </div>

          {tab === "wave" && (<>
          <button
            type="button"
            disabled={!repoPath.trim() || busy !== null}
            onClick={() => void refresh()}
            className="rounded-md bg-emerald-600 px-3 py-1.5 text-[11px] font-semibold text-white hover:bg-emerald-500 disabled:opacity-50"
          >
            {busy === "plan" ? t("dispatch.planning") : t("dispatch.plan")}
          </button>

          {error && (
            <div className="flex items-start gap-2 rounded-md border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-rose-200">
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span className="whitespace-pre-wrap break-words">{error}</span>
            </div>
          )}
          {notice && (
            <div className="rounded-md border border-emerald-500/40 bg-emerald-500/10 px-3 py-2 text-emerald-200">
              {notice}
            </div>
          )}

          {plan && (
            <section className="space-y-2">
              <div className="flex items-center justify-between">
                <h3 className="text-[11px] font-semibold uppercase tracking-wide text-slate-400">
                  {t("dispatch.wave")}
                </h3>
                <span className="text-[10px] text-slate-500">
                  {t("dispatch.limits", {
                    running: plan.implementersRunning,
                    allowed: plan.implementersAllowed,
                    prs: plan.prsAwaitingReview,
                    slots: plan.studioSlots,
                  })}
                </span>
              </div>
              <pre className="whitespace-pre-wrap rounded-md border border-desk-border bg-desk-bg p-2 font-mono text-[11px] text-slate-300">
                {plan.summaryText}
              </pre>
              {plan.entries.length === 0 && <p className="text-slate-400">{t("dispatch.empty")}</p>}
              <ul className="space-y-1.5">
                {plan.entries.map((e) => (
                  <li
                    key={e.taskId}
                    className="flex items-center justify-between gap-3 rounded-md border border-desk-border bg-desk-panel/40 px-3 py-2"
                  >
                    <div className="min-w-0">
                      <div className="font-semibold text-white">
                        {e.taskId} · {e.title}{" "}
                        <span className="font-normal text-slate-400">
                          (lane {e.lane}, {e.reviewTier || "default"})
                        </span>
                      </div>
                      <div className="truncate font-mono text-[10px] text-slate-400">
                        {e.branch} · {e.touches.join(", ")}
                      </div>
                      <div className="text-[10px] text-slate-400">
                        {e.studioSlot
                          ? t("dispatch.studio", { slot: e.studioSlot, port: e.rojoPort ?? "" })
                          : t("dispatch.noStudio")}
                      </div>
                    </div>
                    {e.owner === "claude" ? (
                      <span className="shrink-0 text-[10px] text-amber-300">{t("dispatch.claudeTask")}</span>
                    ) : (
                      <button
                        type="button"
                        disabled={busy !== null}
                        onClick={() => void go(e.taskId)}
                        className="inline-flex shrink-0 items-center gap-1 rounded-md bg-indigo-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-indigo-500 disabled:opacity-50"
                      >
                        <Play className="h-3 w-3" />
                        {busy === e.taskId ? t("dispatch.creating") : t("dispatch.go")}
                      </button>
                    )}
                  </li>
                ))}
              </ul>
              <p className="text-[10px] text-slate-500">{t("dispatch.statusNote")}</p>

              {plan.heldBack.length > 0 && (
                <div>
                  <h4 className="mb-1 text-[11px] font-semibold text-slate-400">{t("dispatch.heldBack")}</h4>
                  <ul className="space-y-0.5 text-[11px] text-slate-400">
                    {plan.heldBack.map((h) => (
                      <li key={h.taskId}>
                        <span className="font-mono text-slate-300">{h.taskId}</span> — {h.reason}
                      </li>
                    ))}
                  </ul>
                </div>
              )}
              {plan.warnings.length > 0 && (
                <div>
                  <h4 className="mb-1 text-[11px] font-semibold text-amber-300">{t("dispatch.warnings")}</h4>
                  <ul className="list-disc space-y-0.5 pl-4 text-[11px] text-amber-200/80">
                    {plan.warnings.map((w) => (
                      <li key={w}>{w}</li>
                    ))}
                  </ul>
                </div>
              )}
            </section>
          )}

          {repoPath.trim() && (plan || worktrees.length > 0) && (
            <section className="space-y-1.5">
              <h3 className="text-[11px] font-semibold uppercase tracking-wide text-slate-400">
                {t("dispatch.worktrees")}
              </h3>
              {worktrees.length === 0 && <p className="text-slate-500">{t("dispatch.noWorktrees")}</p>}
              {worktrees.map((w) => (
                <div
                  key={w.path}
                  className="flex items-center justify-between gap-3 rounded-md border border-desk-border px-3 py-1.5"
                >
                  <div className="min-w-0 font-mono text-[10px] text-slate-300">
                    <div className="truncate">{w.path}</div>
                    <div className="text-slate-500">
                      {w.branch ?? "(detached)"}
                      {w.taskId && leases[w.taskId]
                        ? ` · ${t("dispatch.studio", {
                            slot: leases[w.taskId].slot,
                            port: leases[w.taskId].rojoPort,
                          })}`
                        : ""}
                    </div>
                  </div>
                  {w.taskId && leases[w.taskId] && (
                    <button
                      type="button"
                      disabled={busy !== null}
                      onClick={() => void releaseSlot(w.taskId as string)}
                      className="shrink-0 rounded-md border border-desk-border px-2 py-0.5 text-[10px] text-slate-300 hover:bg-desk-panel disabled:opacity-50"
                    >
                      {t("dispatch.releaseSlot")}
                    </button>
                  )}
                  {w.taskId && (
                    <button
                      type="button"
                      title={t("dispatch.removeHint")}
                      disabled={busy !== null}
                      onClick={() => void remove(w.taskId as string)}
                      className="inline-flex shrink-0 items-center gap-1 rounded-md border border-desk-border px-2 py-0.5 text-[10px] text-slate-300 hover:bg-rose-500/20 hover:text-rose-200 disabled:opacity-50"
                    >
                      <Trash2 className="h-3 w-3" />
                      {t("dispatch.remove")}
                    </button>
                  )}
                </div>
              ))}
            </section>
          )}
          </>)}

          {tab !== "wave" && error && (
            <div className="flex items-start gap-2 rounded-md border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-rose-200">
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span className="whitespace-pre-wrap break-words">{error}</span>
            </div>
          )}
          {tab !== "wave" && notice && (
            <div className="rounded-md border border-emerald-500/40 bg-emerald-500/10 px-3 py-2 text-emerald-200">
              {notice}
            </div>
          )}

          {tab === "prs" && (
            <section className="space-y-2">
              <div className="flex items-center justify-between">
                <p className="text-[11px] text-slate-400">{t("dispatch.prsHint")}</p>
                <button
                  type="button"
                  disabled={!repoPath.trim() || busy !== null}
                  onClick={() => void loadPrs()}
                  className="inline-flex items-center gap-1 rounded-md border border-desk-border px-2 py-1 text-[11px] text-slate-300 hover:bg-desk-panel disabled:opacity-50"
                >
                  <RefreshCw className="h-3 w-3" />
                  {t("dispatch.refresh")}
                </button>
              </div>
              {prs && prs.length === 0 && <p className="text-slate-500">{t("dispatch.noPrs")}</p>}
              {(prs ?? []).map((pr) => (
                <div key={pr.number} className="space-y-1.5 rounded-md border border-desk-border bg-desk-panel/40 px-3 py-2">
                  <div className="flex items-center justify-between gap-3">
                    <div className="min-w-0">
                      <div className="truncate font-semibold text-white">
                        #{pr.number} {pr.title}
                      </div>
                      <div className="truncate font-mono text-[10px] text-slate-400">
                        {pr.branch} · CI {pr.ci}
                        {pr.needsHumanReview ? " · claude-required" : ""}
                      </div>
                    </div>
                    <a
                      href={pr.url}
                      target="_blank"
                      rel="noreferrer"
                      className="shrink-0 text-slate-400 hover:text-white"
                      title={pr.url}
                    >
                      <ExternalLink className="h-3.5 w-3.5" />
                    </a>
                  </div>
                  {pr.independentReview && (
                    <p className="text-[10px] text-emerald-300/90">
                      {t("dispatch.independentReview", { review: pr.independentReview })}
                    </p>
                  )}
                  {pr.blockers.length > 0 && (
                    <ul className="list-disc pl-4 text-[10px] text-amber-200/80">
                      {pr.blockers.map((b) => (
                        <li key={b}>{b}</li>
                      ))}
                    </ul>
                  )}
                  <div className="flex flex-wrap items-center gap-2">
                    {pr.needsHumanReview && (
                      <label className="flex items-center gap-1.5 text-[10px] text-amber-200">
                        <input
                          type="checkbox"
                          checked={Boolean(confirmed[pr.number])}
                          onChange={(e) =>
                            setConfirmed((prev) => ({ ...prev, [pr.number]: e.target.checked }))
                          }
                        />
                        {t("dispatch.confirmReviewed")}
                      </label>
                    )}
                    {pr.mergeState === "BEHIND" && (
                      <button
                        type="button"
                        disabled={busy !== null}
                        onClick={() => void updateBranch(pr)}
                        className="rounded-md border border-desk-border px-2 py-0.5 text-[10px] text-slate-300 hover:bg-desk-panel disabled:opacity-50"
                      >
                        {t("dispatch.updateBranch")}
                      </button>
                    )}
                    <button
                      type="button"
                      disabled={
                        busy !== null ||
                        !pr.readyToMerge ||
                        (pr.needsHumanReview && !confirmed[pr.number])
                      }
                      onClick={() => void merge(pr)}
                      className="ml-auto inline-flex items-center gap-1 rounded-md bg-emerald-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
                    >
                      <GitMerge className="h-3 w-3" />
                      {busy === `merge-${pr.number}` ? t("dispatch.merging") : t("dispatch.merge")}
                    </button>
                  </div>
                </div>
              ))}
            </section>
          )}

          {tab === "agents" && (
            <section className="space-y-2">
              <p className="text-[11px] text-slate-400">{t("dispatch.agentsHint")}</p>
              <div className="overflow-x-auto">
                <table className="w-full text-left text-[11px]">
                  <thead className="text-slate-400">
                    <tr>
                      <th className="py-1 pr-2 font-medium">{t("dispatch.colAgent")}</th>
                      <th className="py-1 pr-2 font-medium">{t("dispatch.colStatus")}</th>
                      <th className="py-1 pr-2 text-right font-medium">{t("dispatch.colTurns")}</th>
                      <th className="py-1 pr-2 text-right font-medium">{t("dispatch.colBusy")}</th>
                      <th className="py-1 pr-2 text-right font-medium">{t("dispatch.colTokens")}</th>
                      <th className="py-1 pr-2 text-right font-medium">{t("dispatch.colErrors")}</th>
                      <th className="py-1" />
                    </tr>
                  </thead>
                  <tbody>
                    {usage.map((u) => (
                      <tr key={u.agentId} className="border-t border-desk-border">
                        <td className="max-w-[14rem] truncate py-1.5 pr-2 text-slate-100">{u.agentName}</td>
                        <td className="py-1.5 pr-2 text-slate-400">
                          {u.paused ? t("dispatch.paused") : (u.status ?? "-")}
                        </td>
                        <td className="py-1.5 pr-2 text-right font-mono">{u.turns}</td>
                        <td className="py-1.5 pr-2 text-right font-mono">{Math.round(u.busyMs / 60000)}m</td>
                        <td className="py-1.5 pr-2 text-right font-mono">
                          {(u.inputTokens / 1000).toFixed(1)}k
                          {(u.cacheReadTokens ?? 0) > 0
                            ? ` (+${formatTokens(u.cacheReadTokens ?? 0)} cache)`
                            : ""}{" "}
                          / {(u.outputTokens / 1000).toFixed(1)}k
                        </td>
                        <td className="py-1.5 pr-2 text-right font-mono">
                          {u.errors + u.rateLimits}
                        </td>
                        <td className="py-1.5 text-right">
                          <button
                            type="button"
                            disabled={busy !== null}
                            onClick={() => void togglePause(u)}
                            className="inline-flex items-center gap-1 rounded-md border border-desk-border px-2 py-0.5 text-[10px] text-slate-300 hover:bg-desk-panel disabled:opacity-50"
                          >
                            {u.paused ? <Play className="h-3 w-3" /> : <Pause className="h-3 w-3" />}
                            {u.paused ? t("dispatch.resume") : t("dispatch.pause")}
                          </button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          )}
        </div>
      </div>
    </div>
  );
};
