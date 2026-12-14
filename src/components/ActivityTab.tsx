import React, { useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Download,
  RefreshCw,
  Search,
} from "lucide-react";
import type { ActivityKind } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import {
  formatCost,
  formatDateTime,
  formatTokens,
  getBackendBadgeClass,
  getBackendShortLabel,
} from "@/lib/format";
import { copyTextSafe, extractErrorMessage, safeJsonStringify } from "@/lib/errors";

const ACTIVITY_KINDS: ActivityKind[] = [
  "prompt",
  "response",
  "tool_call",
  "tool_result",
  "approval",
  "rate_limit",
  "error",
  "system",
  "schedule",
];

function getKindBadgeClass(kind: ActivityKind): string {
  switch (kind) {
    case "prompt":
      return "bg-indigo-500/15 text-indigo-300";
    case "response":
      return "bg-emerald-500/15 text-emerald-300";
    case "tool_call":
    case "tool_result":
      return "bg-sky-500/15 text-sky-300";
    case "approval":
      return "bg-amber-500/15 text-amber-300";
    case "rate_limit":
    case "error":
      return "bg-rose-500/15 text-rose-300";
    case "schedule":
      return "bg-violet-500/15 text-violet-300";
    case "system":
    default:
      return "bg-slate-700/50 text-slate-300";
  }
}

export const ActivityTab: React.FC = () => {
  const {
    agents,
    activityLogs,
    activityFilter,
    setActivityFilter,
    refreshActivityLog,
    exportActivityJson,
    settings,
    t,
  } = useAppStore();

  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [exported, setExported] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportError, setExportError] = useState<string | null>(null);

  const handleExport = async () => {
    if (exporting) return;
    setExporting(true);
    setExportError(null);
    try {
      const json = await exportActivityJson();
      if (json === null) {
        setExportError(t("activity.exportFailed"));
        return;
      }
      try {
        const blob = new Blob([json], { type: "application/json" });
        const url = URL.createObjectURL(blob);
        const link = document.createElement("a");
        link.href = url;
        link.download = `agentdesk-activity-${new Date().toISOString().slice(0, 10)}.json`;
        document.body.appendChild(link);
        link.click();
        document.body.removeChild(link);
        URL.revokeObjectURL(url);
        setExported(true);
        setTimeout(() => setExported(false), 1800);
      } catch (downloadErr) {
        // fallback copy to clipboard
        const copiedOk = await copyTextSafe(json);
        if (copiedOk) {
          setExported(true);
          setTimeout(() => setExported(false), 1800);
        } else {
          setExportError(
            `${t("activity.exportFailed")}: ${extractErrorMessage(downloadErr)}`,
          );
        }
      }
    } finally {
      setExporting(false);
    }
  };

  return (
    <div className="flex h-full flex-col">
      {/* Filters & Export Controls */}
      <div className="space-y-2 border-b border-desk-border p-3">
        <div className="flex items-center gap-1.5">
          <div className="relative flex-1">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-slate-500" />
            <input
              type="text"
              value={activityFilter.search ?? ""}
              onChange={(e) =>
                setActivityFilter({
                  ...activityFilter,
                  search: e.target.value || null,
                })
              }
              placeholder={t("activity.searchPlaceholder")}
              className="w-full rounded-lg border border-desk-border bg-desk-bg py-1.5 pl-8 pr-2.5 text-xs text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
            />
          </div>
          <button
            type="button"
            onClick={() => void refreshActivityLog()}
            title={t("common.refresh")}
            className="rounded-lg border border-desk-border bg-desk-panel p-1.5 text-slate-400 transition hover:text-white"
          >
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
        </div>

        <div className="flex items-center gap-1.5">
          <select
            value={activityFilter.kind ?? ""}
            onChange={(e) =>
              setActivityFilter({
                ...activityFilter,
                kind: (e.target.value as ActivityKind) || null,
              })
            }
            aria-label={t("activity.filterKind")}
            className="min-w-0 flex-1 rounded-lg border border-desk-border bg-desk-bg px-2 py-1 text-[11px] text-slate-300 focus:border-indigo-500 focus:outline-none"
          >
            <option value="">
              {t("activity.filterKind")}: {t("common.all")}
            </option>
            {ACTIVITY_KINDS.map((kind) => (
              <option key={kind} value={kind}>
                {t(`activity.kind.${kind}`)}
              </option>
            ))}
          </select>

          <select
            value={activityFilter.agentId ?? ""}
            onChange={(e) =>
              setActivityFilter({
                ...activityFilter,
                agentId: e.target.value || null,
              })
            }
            aria-label={t("activity.filterAgent")}
            className="min-w-0 flex-1 rounded-lg border border-desk-border bg-desk-bg px-2 py-1 text-[11px] text-slate-300 focus:border-indigo-500 focus:outline-none"
          >
            <option value="">
              {t("activity.filterAgent")}: {t("common.all")}
            </option>
            {agents.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name}
              </option>
            ))}
          </select>

          <button
            type="button"
            disabled={exporting}
            onClick={() => void handleExport()}
            className="flex shrink-0 items-center gap-1 rounded-lg border border-desk-border bg-desk-panel px-2 py-1 text-[11px] font-medium text-slate-300 transition hover:border-indigo-500/50 hover:text-white disabled:opacity-45"
          >
            {exported ? (
              <>
                <Check className="h-3 w-3 text-emerald-400" />
                <span className="text-emerald-300">{t("activity.exported")}</span>
              </>
            ) : (
              <>
                <Download className="h-3 w-3" />
                <span>{t("activity.exportJson")}</span>
              </>
            )}
          </button>
        </div>
        {exportError && (
          <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-300">
            {exportError}
          </div>
        )}
      </div>

      {/* Timeline List */}
      <div className="flex-1 overflow-y-auto p-3">
        {activityLogs.length === 0 ? (
          <div className="mt-8 text-center text-xs text-slate-500">
            {t("activity.empty")}
          </div>
        ) : (
          <ul className="space-y-2">
            {activityLogs.map((entry) => {
              const isExpanded = expandedId === entry.id;
              const cost = formatCost(entry.costUsd);
              return (
                <li
                  key={entry.id}
                  className="rounded-xl border border-desk-border bg-desk-bg/70 p-2.5 text-xs"
                >
                  <div className="flex flex-wrap items-center justify-between gap-1">
                    <div className="flex items-center gap-1.5">
                      <span
                        className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${getKindBadgeClass(entry.kind)}`}
                      >
                        {t(`activity.kind.${entry.kind}`)}
                      </span>
                      {entry.agentName && (
                        <span className="max-w-[110px] truncate font-medium text-slate-200">
                          {entry.agentName}
                        </span>
                      )}
                      {entry.backend && (
                        <span
                          className={`rounded border px-1 py-0 text-[9px] leading-4 ${getBackendBadgeClass(entry.backend)}`}
                        >
                          {getBackendShortLabel(entry.backend)}
                        </span>
                      )}
                    </div>
                    <span className="text-[10px] text-slate-500">
                      {formatDateTime(entry.timestamp, settings.locale)}
                    </span>
                  </div>

                  <p className="mt-1.5 text-xs text-slate-300 leading-relaxed">
                    {entry.summary}
                  </p>

                  <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 font-mono text-[10px] text-slate-500">
                      {entry.inputTokens !== null && entry.outputTokens !== null && (
                        <span>
                          {t("chat.tokensUsage", {
                            input: formatTokens(entry.inputTokens),
                            output: formatTokens(entry.outputTokens),
                          })}
                        </span>
                      )}
                      {cost && (
                        <span className="text-emerald-400/80">{cost}</span>
                      )}
                    </div>

                    {entry.detail !== null && (
                      <button
                        type="button"
                        onClick={() =>
                          setExpandedId(isExpanded ? null : entry.id)
                        }
                        className="flex items-center gap-0.5 text-[10px] text-slate-400 hover:text-indigo-300"
                      >
                        {isExpanded ? (
                          <ChevronDown className="h-3 w-3" />
                        ) : (
                          <ChevronRight className="h-3 w-3" />
                        )}
                        {t("activity.details")}
                      </button>
                    )}
                  </div>

                  {isExpanded && entry.detail !== null && (
                    <pre className="mt-2 max-h-40 overflow-auto rounded-lg bg-[#090b10] p-2 font-mono text-[10px] text-slate-400">
                      {safeJsonStringify(entry.detail, 2)}
                    </pre>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </div>
  );
};
