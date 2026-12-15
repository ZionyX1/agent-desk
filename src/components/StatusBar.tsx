import React, { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Download,
  ExternalLink,
  KeyRound,
  RefreshCw,
  ShieldAlert,
  Terminal,
  X,
  XCircle,
  Zap,
} from "lucide-react";
import type { BackendKind, BackendStatus, QuotaGroup } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import { formatCountdown, getBackendShortLabel } from "@/lib/format";

const DISPLAY_BACKENDS: BackendKind[] = ["claude_code", "agy"];

/** A model group at or below this remaining share is shown as "low". */
const LOW_QUOTA = 0.05;

function groupLevel(g: QuotaGroup): "out" | "low" | "ok" {
  if (g.isExhausted) return "out";
  if (g.remainingFraction !== null && g.remainingFraction <= LOW_QUOTA) return "low";
  return "ok";
}

const DEFAULT_INSTALL_INFO: Record<
  BackendKind,
  { command: string; docsUrl: string }
> = {
  claude_code: {
    command: "npm install -g @anthropic-ai/claude-code",
    docsUrl: "https://docs.anthropic.com/en/docs/claude-code/overview",
  },
  agy: {
    command: "Install Antigravity CLI (agy) from official docs",
    docsUrl: "https://antigravity.google/docs",
  },
  gemini_cli: {
    command: "npm install -g @google/gemini-cli",
    docsUrl: "https://github.com/google-gemini/gemini-cli",
  },
  api_key: {
    command: "Configure API key in Settings",
    docsUrl: "https://docs.anthropic.com",
  },
};

export const StatusBar: React.FC = () => {
  const {
    agents,
    backendStatuses,
    backendQuotas,
    complianceStatus,
    settings,
    apiKeyStatuses,
    refreshAllBackends,
    refreshBackendQuotas,
    openBackendLogin,
    openSettings,
    updateSettings,
    reportError,
    t,
  } = useAppStore();

  const [refreshing, setRefreshing] = useState(false);
  const [installModalBackend, setInstallModalBackend] =
    useState<BackendStatus | null>(null);
  const [copiedCmd, setCopiedCmd] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const lastQuotaFetchMs = useRef(0);

  // Hovering a backend pill refreshes quotas (throttled: `agy usage` spawns a CLI process).
  const handlePillHover = () => {
    if (Date.now() - lastQuotaFetchMs.current < 30_000) return;
    lastQuotaFetchMs.current = Date.now();
    void refreshBackendQuotas();
  };

  const activeBackends: BackendKind[] = [...DISPLAY_BACKENDS];
  const geminiStatus = backendStatuses.find((b) => b.backend === "gemini_cli");
  if (
    geminiStatus?.installed ||
    geminiStatus?.authenticated ||
    agents.some((a) => a.backend === "gemini_cli")
  ) {
    activeBackends.push("gemini_cli");
  }
  if (
    settings.apiKeyAdapterEnabled ||
    apiKeyStatuses.some((k) => k.configured)
  ) {
    activeBackends.push("api_key");
  }

  const visibleStatuses = activeBackends.map((kind) => {
    const found = backendStatuses.find((b) => b.backend === kind);
    if (found) return found;
    return {
      backend: kind,
      displayName: getBackendShortLabel(kind),
      installed: false,
      binaryPath: null,
      version: null,
      authenticated: false,
      authAccountLabel: null,
      rateLimited: false,
      rateLimitResetAt: null,
      rateLimitMessage: null,
      installCommand: DEFAULT_INSTALL_INFO[kind].command,
      docsUrl: DEFAULT_INSTALL_INFO[kind].docsUrl,
      error: null,
    } satisfies BackendStatus;
  });

  const anyRateLimitResetAt =
    visibleStatuses.find((s) => s.rateLimitResetAt)?.rateLimitResetAt ??
    backendQuotas.find((q) => q.isExhausted && q.resetAt)?.resetAt ??
    Object.values(complianceStatus.rateLimitedAgents)[0] ??
    null;

  // Model groups that are spent or nearly spent, per backend (shown on the right of the bar).
  const groupAlerts = backendQuotas.flatMap((q) =>
    (q.groups ?? [])
      .filter((g) => groupLevel(g) !== "ok")
      .map((g) => ({ backend: q.backend, group: g, level: groupLevel(g) })),
  );
  const needsTick = Boolean(anyRateLimitResetAt) || groupAlerts.some((a) => a.group.resetAt);

  useEffect(() => {
    if (!needsTick) return;
    const id = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(id);
  }, [needsTick]);

  const countdown = formatCountdown(anyRateLimitResetAt, nowMs);

  const handleRefreshAll = async () => {
    setRefreshing(true);
    try {
      await refreshAllBackends();
    } finally {
      setRefreshing(false);
    }
  };

  const handleCopyInstallCmd = async (cmd: string) => {
    try {
      await navigator.clipboard.writeText(cmd);
      setCopiedCmd(true);
      setTimeout(() => setCopiedCmd(false), 1800);
    } catch {
      // ignore clipboard errors
    }
  };

  const anyRateLimited =
    visibleStatuses.some((s) => s.rateLimited) ||
    backendQuotas.some((q) => q.isExhausted) ||
    Object.keys(complianceStatus.rateLimitedAgents).length > 0;

  return (
    <>
      <footer className="flex h-8 shrink-0 items-center justify-between gap-2 border-t border-desk-border bg-desk-surface px-3 text-[11px] text-slate-400 select-none overflow-x-auto">
        {/* Left: Multi-Backend Status Pills (Claude Code + agy) */}
        <div className="flex items-center gap-2.5 min-w-0">
          {visibleStatuses.map((status, idx) => {
            const quota = backendQuotas.find((q) => q.backend === status.backend);
            const shortName = getBackendShortLabel(status.backend);
            const isApiKey = status.backend === "api_key";
            const dotClass = status.error
              ? "bg-rose-500"
              : !status.installed
                ? isApiKey
                  ? "bg-amber-400"
                  : "bg-rose-500"
                : status.rateLimited || quota?.isExhausted
                  ? "bg-rose-400"
                  : status.authenticated
                    ? "bg-emerald-400"
                    : "bg-amber-400";
            const groups = quota?.groups ?? [];
            const quotaLine = isApiKey || !status.installed
              ? null
              : quota && groups.length > 0
                ? [
                    t("statusBar.quotaRemaining", { summary: "" }).trim(),
                    ...groups.map((g) => {
                      const left = formatCountdown(g.resetAt, nowMs);
                      return `  • ${g.name}: ${g.summary}${
                        groupLevel(g) !== "ok" && left
                          ? ` (${t("statusBar.quotaResetsIn", { countdown: left })})`
                          : ""
                      }`;
                    }),
                  ].join("\n")
                : quota
                  ? t("statusBar.quotaRemaining", { summary: quota.summary })
                  : status.backend === "claude_code" && status.authenticated
                    ? t("statusBar.quotaUnknown")
                    : null;
            const pillTitle = [
              [
                shortName,
                status.version ? `v${status.version}` : null,
                status.binaryPath ? status.binaryPath : null,
                status.error ? `${t("statusBar.backendError")}: ${status.error}` : null,
              ]
                .filter(Boolean)
                .join(" • "),
              quotaLine,
            ]
              .filter(Boolean)
              .join("\n");

            return (
              <React.Fragment key={status.backend}>
                {idx > 0 && <span className="text-slate-700">|</span>}

                <div
                  title={pillTitle}
                  onMouseEnter={isApiKey ? undefined : handlePillHover}
                  className="flex items-center gap-1.5 shrink-0"
                >
                  <span className={`h-2 w-2 rounded-full ${dotClass}`} />
                  <span className="font-medium text-slate-200">{shortName}</span>

                  {status.error && (
                    <button
                      type="button"
                      title={status.error}
                      onClick={() =>
                        reportError(`${shortName}: ${status.error}`, {
                          backend: status.backend,
                        })
                      }
                      className="flex items-center gap-0.5 rounded bg-rose-500/20 border border-rose-500/35 px-1.5 py-0.5 text-[10px] font-medium text-rose-200 transition hover:bg-rose-500/30"
                    >
                      <AlertTriangle className="h-2.5 w-2.5 shrink-0 text-rose-400" />
                      <span>{t("statusBar.backendError")}</span>
                    </button>
                  )}

                  {isApiKey ? (
                    status.installed && status.authenticated ? (
                      <button
                        type="button"
                        onClick={() => openSettings("apiKeys")}
                        className="flex items-center gap-1 text-emerald-300/90 transition hover:text-emerald-200"
                      >
                        <CheckCircle2 className="h-3 w-3" />
                        <span className="hidden xl:inline">
                          {t("settings.apiKeys.configured")}
                        </span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        onClick={() => openSettings("apiKeys")}
                        className="flex items-center gap-1 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-200 transition hover:bg-amber-500/25"
                      >
                        <KeyRound className="h-3 w-3" />
                        {status.installed
                          ? t("schedules.openApiKeys")
                          : t("backend.openApiKeySettings")}
                      </button>
                    )
                  ) : status.installed ? (
                    <>
                      {status.version && (
                        <span className="hidden lg:inline font-mono text-[10px] text-slate-500">
                          {status.version.split(" ")[0]}
                        </span>
                      )}

                      {status.authenticated ? (
                        <span className="flex items-center gap-1 text-emerald-300/90">
                          <CheckCircle2 className="h-3 w-3" />
                          <span className="hidden xl:inline">
                            {t("statusBar.loggedIn")}
                          </span>
                        </span>
                      ) : (
                        <button
                          type="button"
                          onClick={() => void openBackendLogin(status.backend)}
                          className="flex items-center gap-1 rounded bg-indigo-600/25 px-1.5 py-0.5 text-[10px] font-medium text-indigo-200 transition hover:bg-indigo-600/40"
                        >
                          <Terminal className="h-3 w-3" />
                          {t("statusBar.signInTerminal")}
                        </button>
                      )}

                      {quota && groups.length > 0
                        ? groups.map((g) => {
                            const level = groupLevel(g);
                            return (
                              <span
                                key={g.name}
                                className={`hidden md:inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-mono text-[10px] ${
                                  level === "out"
                                    ? "bg-rose-500/15 text-rose-300"
                                    : level === "low"
                                      ? "bg-amber-500/15 text-amber-200"
                                      : "bg-desk-panel text-cyan-200/90 border border-desk-border"
                                }`}
                              >
                                <span className="font-sans font-medium">{g.name}</span>
                                {level === "out" ? t("statusBar.quotaExhausted") : g.summary}
                              </span>
                            );
                          })
                        : quota && (
                            <span
                              className={`hidden md:inline-flex items-center rounded px-1.5 py-0.5 font-mono text-[10px] ${
                                quota.isExhausted
                                  ? "bg-rose-500/15 text-rose-300"
                                  : "bg-desk-panel text-cyan-200/90 border border-desk-border"
                              }`}
                            >
                              {quota.isExhausted
                                ? t("statusBar.quotaExhausted")
                                : quota.summary}
                            </span>
                          )}
                    </>
                  ) : (
                    <button
                      type="button"
                      onClick={() => setInstallModalBackend(status)}
                      className="flex items-center gap-1 rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-medium text-rose-300 transition hover:bg-rose-500/25"
                    >
                      <Download className="h-3 w-3" />
                      {t("statusBar.installCli", { backend: shortName })}
                    </button>
                  )}
                </div>
              </React.Fragment>
            );
          })}

          <button
            type="button"
            onClick={() => void handleRefreshAll()}
            title={t("statusBar.refreshTooltip")}
            className="rounded p-1 text-slate-500 transition hover:bg-desk-panel hover:text-slate-200"
          >
            <RefreshCw className={`h-3 w-3 ${refreshing ? "animate-spin" : ""}`} />
          </button>
        </div>

        {/* Right: Active Concurrency & Usage Limit State */}
        <div className="flex items-center gap-2.5 shrink-0">
          <button
            type="button"
            aria-pressed={settings.automatedMode}
            onClick={() =>
              void updateSettings({ ...settings, automatedMode: !settings.automatedMode })
            }
            title={t(
              settings.automatedMode
                ? "statusBar.automatedOnTooltip"
                : "statusBar.automatedOffTooltip",
            )}
            className={
              settings.automatedMode
                ? "flex items-center gap-1 rounded border border-amber-500/40 bg-amber-500/20 px-1.5 py-0.5 font-medium text-amber-200 transition hover:bg-amber-500/30"
                : "flex items-center gap-1 rounded px-1.5 py-0.5 text-slate-400 transition hover:bg-desk-panel hover:text-white"
            }
          >
            <Zap className="h-3 w-3" />
            {t(settings.automatedMode ? "statusBar.automatedOn" : "statusBar.automatedOff")}
          </button>

          <span className="text-slate-700">|</span>

          <button
            type="button"
            onClick={() => openSettings("usageCaps")}
            className="rounded px-1.5 py-0.5 text-slate-300 transition hover:bg-desk-panel hover:text-white"
          >
            {t("statusBar.concurrency", {
              active: complianceStatus.activeSessions,
              cap: complianceStatus.concurrencyCap,
            })}
          </button>

          <span className="text-slate-700">|</span>

          {anyRateLimited ? (
            <span className="flex items-center gap-1 font-medium text-rose-300">
              <ShieldAlert className="h-3.5 w-3.5" />
              {t("statusBar.usageRateLimited", {
                countdown: countdown || "…",
              })}
            </span>
          ) : groupAlerts.length > 0 ? (
            <span className="flex items-center gap-1.5">
              {groupAlerts.map(({ backend, group, level }) => {
                const left = formatCountdown(group.resetAt, nowMs);
                return (
                  <span
                    key={`${backend}:${group.name}`}
                    title={`${getBackendShortLabel(backend)} · ${group.name}: ${group.summary}`}
                    className={`flex items-center gap-1 font-medium ${
                      level === "out" ? "text-rose-300" : "text-amber-200"
                    }`}
                  >
                    <ShieldAlert className="h-3.5 w-3.5" />
                    {t(level === "out" ? "statusBar.groupExhausted" : "statusBar.groupLow", {
                      group: `${getBackendShortLabel(backend)} ${group.name}`,
                      summary: group.summary,
                      countdown: left ?? "…",
                    })}
                  </span>
                );
              })}
            </span>
          ) : visibleStatuses.every((s) => !s.installed) ? (
            <span className="flex items-center gap-1 text-rose-400">
              <XCircle className="h-3 w-3" />
              {t("statusBar.notInstalled")}
            </span>
          ) : (
            <span className="text-emerald-400/90">{t("statusBar.usageOk")}</span>
          )}
        </div>
      </footer>

      {/* Install Instructions Modal (Dynamic per Backend) */}
      {installModalBackend && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
          onClick={() => setInstallModalBackend(null)}
        >
          <div
            className="w-full max-w-md rounded-2xl border border-desk-border bg-desk-surface p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-start justify-between">
              <h3 className="text-sm font-semibold text-slate-100">
                {t("statusBar.installModalTitle", {
                  backend: getBackendShortLabel(installModalBackend.backend),
                })}
              </h3>
              <button
                type="button"
                onClick={() => setInstallModalBackend(null)}
                className="rounded p-1 text-slate-400 hover:bg-desk-panel hover:text-white"
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            <p className="mt-2 text-xs leading-relaxed text-slate-400">
              {t("statusBar.installModalDesc", {
                backend: getBackendShortLabel(installModalBackend.backend),
              })}
            </p>

            {installModalBackend.error && (
              <div className="mt-3 flex items-start gap-2 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-[11px] text-rose-200">
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-rose-400" />
                <span className="break-words">{installModalBackend.error}</span>
              </div>
            )}

            <div className="mt-4">
              <div className="mb-1 text-[11px] font-medium text-slate-400">
                {t("statusBar.installCommandLabel")}
              </div>
              <div className="flex items-center justify-between gap-2 rounded-lg border border-desk-border bg-desk-bg px-3 py-2 font-mono text-xs text-indigo-200">
                <span className="truncate">
                  {installModalBackend.installCommand ||
                    DEFAULT_INSTALL_INFO[installModalBackend.backend].command}
                </span>
                <button
                  type="button"
                  onClick={() =>
                    void handleCopyInstallCmd(
                      installModalBackend.installCommand ||
                        DEFAULT_INSTALL_INFO[installModalBackend.backend].command,
                    )
                  }
                  className="flex shrink-0 items-center gap-1 rounded bg-desk-panel px-2 py-1 text-[11px] text-slate-300 hover:text-white"
                >
                  {copiedCmd ? (
                    <>
                      <Check className="h-3 w-3 text-emerald-400" />
                      {t("common.copied")}
                    </>
                  ) : (
                    <>
                      <Copy className="h-3 w-3" />
                      {t("common.copy")}
                    </>
                  )}
                </button>
              </div>
            </div>

            <div className="mt-5 flex items-center justify-between">
              <a
                href={
                  installModalBackend.docsUrl ||
                  DEFAULT_INSTALL_INFO[installModalBackend.backend].docsUrl
                }
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex items-center gap-1.5 text-xs font-medium text-indigo-400 hover:text-indigo-300"
              >
                <ExternalLink className="h-3.5 w-3.5" />
                {t("statusBar.openDocs")}
              </a>

              <button
                type="button"
                onClick={() => {
                  void handleRefreshAll();
                  setInstallModalBackend(null);
                }}
                className="rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
              >
                {t("common.refresh")}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
};
