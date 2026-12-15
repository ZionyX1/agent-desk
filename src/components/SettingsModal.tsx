import React, { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Bell,
  CheckCircle2,
  ExternalLink,
  Gauge,
  Globe,
  KeyRound,
  MonitorDown,
  ShieldCheck,
  Sliders,
  Trash2,
  X,
} from "lucide-react";
import type { ApiKeyProvider, AppSettings, Locale } from "@/types/ipc";
import { useAppStore, type SettingsTab } from "@/lib/store";

const ANTHROPIC_TERMS_URL = "https://www.anthropic.com/legal/consumer-terms";
const GOOGLE_TERMS_URL = "https://ai.google.dev/gemini-api/terms";

export const SettingsModal: React.FC = () => {
  const {
    settingsOpen,
    settingsTab,
    openSettings,
    closeSettings,
    settings,
    complianceStatus,
    apiKeyStatuses,
    updateSettings,
    refreshApiKeyStatuses,
    setApiKey,
    deleteApiKey,
    t,
  } = useAppStore();

  const [activeTab, setActiveTab] = useState<SettingsTab>(settingsTab);
  const [draft, setDraft] = useState<AppSettings>(settings);
  const [saving, setSaving] = useState(false);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [keyInputs, setKeyInputs] = useState<Record<ApiKeyProvider, string>>({
    anthropic: "",
    google_ai_studio: "",
  });
  const [keySaving, setKeySaving] = useState<ApiKeyProvider | null>(null);
  const [keyError, setKeyError] = useState<string | null>(null);

  const wasOpenRef = useRef(false);
  const sliderTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const latestSettingsRef = useRef(settings);
  latestSettingsRef.current = settings;
  const draftRef = useRef(draft);
  draftRef.current = draft;

  // Initialize form state ONLY on open transition (false -> true) so background updates don't wipe user edits
  useEffect(() => {
    if (settingsOpen && !wasOpenRef.current) {
      setActiveTab(settingsTab);
      setDraft({
        ...latestSettingsRef.current,
        notifications: { ...latestSettingsRef.current.notifications },
      });
      setSettingsError(null);
      setKeyError(null);
      void refreshApiKeyStatuses();
    } else if (!settingsOpen && sliderTimerRef.current) {
      clearTimeout(sliderTimerRef.current);
      sliderTimerRef.current = null;
    }
    wasOpenRef.current = settingsOpen;
  }, [settingsOpen, settingsTab, refreshApiKeyStatuses]);

  useEffect(() => {
    if (settingsOpen) {
      setActiveTab(settingsTab);
    }
  }, [settingsOpen, settingsTab]);

  useEffect(() => {
    return () => {
      if (sliderTimerRef.current) {
        clearTimeout(sliderTimerRef.current);
      }
    };
  }, []);

  if (!settingsOpen) return null;

  const persist = async (next: AppSettings) => {
    const previous = draftRef.current;
    setDraft(next);
    setSaving(true);
    setSettingsError(null);
    try {
      const ok = await updateSettings(next);
      if (!ok) {
        setDraft(previous);
        setSettingsError(t("error.generic"));
      }
    } finally {
      setSaving(false);
    }
  };

  const persistSliderDebounced = (next: AppSettings) => {
    setDraft(next);
    setSettingsError(null);
    if (sliderTimerRef.current) {
      clearTimeout(sliderTimerRef.current);
    }
    sliderTimerRef.current = setTimeout(() => {
      sliderTimerRef.current = null;
      void persist(next);
    }, 250);
  };

  const handleLocaleChange = (locale: Locale) => {
    void persist({ ...draft, locale });
  };

  const showApiKeyBanner =
    draft.dailyScheduleCap > 5 || complianceStatus.showApiKeyBanner;

  const complianceRules: Array<{ title: string; desc: string }> = [
    {
      title: t("settings.compliance.rule1Title"),
      desc: t("settings.compliance.rule1Desc"),
    },
    {
      title: t("settings.compliance.rule2Title"),
      desc: t("settings.compliance.rule2Desc"),
    },
    {
      title: t("settings.compliance.rule3Title"),
      desc: t("settings.compliance.rule3Desc"),
    },
    {
      title: t("settings.compliance.rule4Title"),
      desc: t("settings.compliance.rule4Desc"),
    },
    {
      title: t("settings.compliance.rule5Title"),
      desc: t("settings.compliance.rule5Desc"),
    },
    {
      title: t("settings.compliance.rule6Title"),
      desc: t("settings.compliance.rule6Desc"),
    },
  ];

  const tabItems: Array<{
    id: SettingsTab;
    label: string;
    icon: React.ReactNode;
  }> = [
    {
      id: "general",
      label: t("settings.tab.general"),
      icon: <Sliders className="h-3.5 w-3.5" />,
    },
    {
      id: "usageCaps",
      label: t("settings.tab.usageCaps"),
      icon: <Gauge className="h-3.5 w-3.5" />,
    },
    {
      id: "apiKeys",
      label: t("settings.tab.apiKeys"),
      icon: <KeyRound className="h-3.5 w-3.5" />,
    },
    {
      id: "compliance",
      label: t("settings.tab.compliance"),
      icon: <ShieldCheck className="h-3.5 w-3.5" />,
    },
  ];

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={closeSettings}
    >
      <div
        className="flex max-h-[88vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-desk-border px-5 py-3.5">
          <div className="flex items-center gap-2">
            <h2 className="text-base font-semibold text-slate-100">
              {t("settings.title")}
            </h2>
            {saving && (
              <span className="text-[11px] text-indigo-300">
                {t("common.loading")}
              </span>
            )}
          </div>
          <button
            type="button"
            onClick={closeSettings}
            className="rounded-lg p-1.5 text-slate-400 hover:bg-desk-panel hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Tabs */}
        <div className="flex border-b border-desk-border bg-desk-bg/50 px-5 pt-2 gap-1">
          {tabItems.map((tab) => {
            const active = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => {
                  setActiveTab(tab.id);
                  openSettings(tab.id);
                }}
                className={`flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
                  active
                    ? "border-indigo-500 text-indigo-200"
                    : "border-transparent text-slate-400 hover:text-slate-200"
                }`}
              >
                {tab.icon}
                {tab.label}
              </button>
            );
          })}
        </div>

        {/* Body */}
        <div className="flex-1 overflow-y-auto px-5 py-4 space-y-5">
          {/* GENERAL TAB */}
          {activeTab === "general" && (
            <>
              {/* Language Switch */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-4">
                <div className="flex items-center justify-between gap-4">
                  <div className="flex items-start gap-2.5">
                    <Globe className="mt-0.5 h-4 w-4 text-indigo-400" />
                    <div>
                      <div className="text-xs font-semibold text-slate-100">
                        {t("settings.languageLabel")}
                      </div>
                      <p className="mt-0.5 text-[11px] text-slate-400">
                        {t("settings.languageDesc")}
                      </p>
                    </div>
                  </div>
                  <div className="flex shrink-0 rounded-lg border border-desk-border bg-desk-surface p-0.5">
                    <button
                      type="button"
                      onClick={() => handleLocaleChange("en")}
                      className={`rounded-md px-3 py-1 text-xs font-medium transition ${
                        draft.locale === "en"
                          ? "bg-indigo-600 text-white"
                          : "text-slate-400 hover:text-white"
                      }`}
                    >
                      English (EN)
                    </button>
                    <button
                      type="button"
                      onClick={() => handleLocaleChange("th")}
                      className={`rounded-md px-3 py-1 text-xs font-medium transition ${
                        draft.locale === "th"
                          ? "bg-indigo-600 text-white"
                          : "text-slate-400 hover:text-white"
                      }`}
                    >
                      ไทย (TH)
                    </button>
                  </div>
                </div>
              </div>

              {/* Local Desktop OS Notifications */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-4 space-y-3">
                <div className="flex items-start gap-2.5">
                  <Bell className="mt-0.5 h-4 w-4 text-indigo-400" />
                  <div>
                    <div className="text-xs font-semibold text-slate-100">
                      {t("settings.notificationsTitle")}
                    </div>
                    <p className="mt-0.5 text-[11px] text-slate-400">
                      {t("settings.notificationsDesc")}
                    </p>
                  </div>
                </div>

                <div className="space-y-2.5 border-t border-desk-border/70 pt-3">
                  <label className="flex items-center justify-between gap-3 text-xs text-slate-200 cursor-pointer">
                    <span className="font-medium">
                      {t("settings.notificationsMaster")}
                    </span>
                    <input
                      type="checkbox"
                      checked={draft.notifications.enabled}
                      onChange={(e) =>
                        void persist({
                          ...draft,
                          notifications: {
                            ...draft.notifications,
                            enabled: e.target.checked,
                          },
                        })
                      }
                      className="h-4 w-4 rounded border-desk-border bg-desk-panel text-indigo-500"
                    />
                  </label>

                  <div
                    className={`space-y-2 pl-4 ${
                      draft.notifications.enabled ? "" : "opacity-45 pointer-events-none"
                    }`}
                  >
                    <label className="flex items-center justify-between gap-3 text-xs text-slate-300 cursor-pointer">
                      <span>{t("settings.notificationsApproval")}</span>
                      <input
                        type="checkbox"
                        checked={draft.notifications.onApprovalNeeded}
                        onChange={(e) =>
                          void persist({
                            ...draft,
                            notifications: {
                              ...draft.notifications,
                              onApprovalNeeded: e.target.checked,
                            },
                          })
                        }
                        className="h-3.5 w-3.5 rounded border-desk-border bg-desk-panel text-indigo-500"
                      />
                    </label>

                    <label className="flex items-center justify-between gap-3 text-xs text-slate-300 cursor-pointer">
                      <span>{t("settings.notificationsTask")}</span>
                      <input
                        type="checkbox"
                        checked={draft.notifications.onTaskCompleted}
                        onChange={(e) =>
                          void persist({
                            ...draft,
                            notifications: {
                              ...draft.notifications,
                              onTaskCompleted: e.target.checked,
                            },
                          })
                        }
                        className="h-3.5 w-3.5 rounded border-desk-border bg-desk-panel text-indigo-500"
                      />
                    </label>

                    <label className="flex items-center justify-between gap-3 text-xs text-slate-300 cursor-pointer">
                      <span>{t("settings.notificationsRateLimit")}</span>
                      <input
                        type="checkbox"
                        checked={draft.notifications.onRateLimitHit}
                        onChange={(e) =>
                          void persist({
                            ...draft,
                            notifications: {
                              ...draft.notifications,
                              onRateLimitHit: e.target.checked,
                            },
                          })
                        }
                        className="h-3.5 w-3.5 rounded border-desk-border bg-desk-panel text-indigo-500"
                      />
                    </label>
                  </div>
                </div>
              </div>

              {/* Minimize to System Tray */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-4">
                <label className="flex items-start justify-between gap-4 cursor-pointer">
                  <div className="flex items-start gap-2.5">
                    <MonitorDown className="mt-0.5 h-4 w-4 text-indigo-400" />
                    <div>
                      <div className="text-xs font-semibold text-slate-100">
                        {t("settings.trayMinimize")}
                      </div>
                      <p className="mt-0.5 text-[11px] text-slate-400">
                        {t("settings.trayMinimizeDesc")}
                      </p>
                    </div>
                  </div>
                  <input
                    type="checkbox"
                    checked={draft.minimizeToTray}
                    onChange={(e) =>
                      void persist({
                        ...draft,
                        minimizeToTray: e.target.checked,
                      })
                    }
                    className="mt-1 h-4 w-4 rounded border-desk-border bg-desk-panel text-indigo-500"
                  />
                </label>
              </div>
            </>
          )}

          {/* USAGE CAPS TAB */}
          {activeTab === "usageCaps" && (
            <div className="space-y-4">
              {/* Concurrency Cap */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-4">
                <div className="flex items-center justify-between gap-4">
                  <div>
                    <div className="text-xs font-semibold text-slate-100">
                      {t("settings.concurrencyCapLabel")}
                    </div>
                    <p className="mt-0.5 text-[11px] text-slate-400">
                      {t("settings.concurrencyCapDesc")}
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    <input
                      type="range"
                      min={1}
                      max={10}
                      value={draft.concurrencyCap}
                      onChange={(e) =>
                        persistSliderDebounced({
                          ...draft,
                          concurrencyCap: Number(e.target.value),
                        })
                      }
                      className="w-24 accent-indigo-500"
                    />
                    <span className="w-8 rounded border border-desk-border bg-desk-surface py-1 text-center font-mono text-xs font-semibold text-indigo-300">
                      {draft.concurrencyCap}
                    </span>
                  </div>
                </div>
              </div>

              {/* Stream idle timeout (hang watchdog) */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-4">
                <div className="flex items-center justify-between gap-4">
                  <div>
                    <div className="text-xs font-semibold text-slate-100">
                      {t("settings.idleTimeoutLabel")}
                    </div>
                    <p className="mt-0.5 text-[11px] text-slate-400">
                      {t("settings.idleTimeoutDesc")}
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    <input
                      type="range"
                      min={1}
                      max={60}
                      value={Math.round((draft.streamIdleTimeoutSecs ?? 300) / 60)}
                      onChange={(e) =>
                        persistSliderDebounced({
                          ...draft,
                          streamIdleTimeoutSecs: Number(e.target.value) * 60,
                        })
                      }
                      className="w-24 accent-indigo-500"
                    />
                    <span className="w-14 rounded border border-desk-border bg-desk-surface py-1 text-center font-mono text-xs font-semibold text-indigo-300">
                      {Math.round((draft.streamIdleTimeoutSecs ?? 300) / 60)} min
                    </span>
                  </div>
                </div>
              </div>

              {/* Daily Scheduled-Task Cap */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-4 space-y-3">
                <div className="flex items-center justify-between gap-4">
                  <div>
                    <div className="text-xs font-semibold text-slate-100">
                      {t("settings.dailyScheduleCapLabel")}
                    </div>
                    <p className="mt-0.5 text-[11px] text-slate-400">
                      {t("settings.dailyScheduleCapDesc")}
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    <input
                      type="range"
                      min={1}
                      max={20}
                      value={draft.dailyScheduleCap}
                      onChange={(e) =>
                        persistSliderDebounced({
                          ...draft,
                          dailyScheduleCap: Number(e.target.value),
                        })
                      }
                      className="w-24 accent-indigo-500"
                    />
                    <span className="w-8 rounded border border-desk-border bg-desk-surface py-1 text-center font-mono text-xs font-semibold text-indigo-300">
                      {draft.dailyScheduleCap}
                    </span>
                  </div>
                </div>

                {showApiKeyBanner && (
                  <div className="flex items-start gap-2.5 rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs text-amber-200">
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />
                    <div>
                      <div className="font-semibold text-amber-300">
                        {t("settings.apiKeyBannerTitle")}
                      </div>
                      <p className="mt-0.5 text-[11px] leading-relaxed text-amber-200/90">
                        {t("settings.apiKeyBannerBody")}
                      </p>
                    </div>
                  </div>
                )}
              </div>

              {/* Max Delegation Depth */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-4">
                <div className="flex items-center justify-between gap-4">
                  <div>
                    <div className="text-xs font-semibold text-slate-100">
                      {t("settings.maxDelegationLabel")}
                    </div>
                    <p className="mt-0.5 text-[11px] text-slate-400">
                      {t("settings.maxDelegationDesc")}
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    <input
                      type="range"
                      min={1}
                      max={10}
                      value={draft.maxDelegationDepth}
                      onChange={(e) =>
                        persistSliderDebounced({
                          ...draft,
                          maxDelegationDepth: Number(e.target.value),
                        })
                      }
                      className="w-24 accent-indigo-500"
                    />
                    <span className="w-8 rounded border border-desk-border bg-desk-surface py-1 text-center font-mono text-xs font-semibold text-indigo-300">
                      {draft.maxDelegationDepth}
                    </span>
                  </div>
                </div>
              </div>
            </div>
          )}

          {/* API KEYS TAB (OPTIONAL) */}
          {activeTab === "apiKeys" && (
            <div className="space-y-4">
              {/* Master Enable Toggle (OFF by default) */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-4">
                <label className="flex items-start justify-between gap-4 cursor-pointer">
                  <div className="flex items-start gap-2.5">
                    <KeyRound className="mt-0.5 h-4 w-4 text-amber-400" />
                    <div>
                      <div className="text-xs font-semibold text-slate-100">
                        {t("settings.apiKeys.enableTitle")}
                      </div>
                      <p className="mt-0.5 text-[11px] leading-relaxed text-slate-400">
                        {t("settings.apiKeys.enableDesc")}
                      </p>
                    </div>
                  </div>
                  <input
                    type="checkbox"
                    checked={draft.apiKeyAdapterEnabled}
                    onChange={(e) =>
                      void persist({
                        ...draft,
                        apiKeyAdapterEnabled: e.target.checked,
                      })
                    }
                    className="mt-1 h-4 w-4 rounded border-desk-border bg-desk-panel text-indigo-500"
                  />
                </label>
              </div>

              <div className="flex items-start gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/[0.06] px-3 py-2 text-[11px] text-emerald-300/90">
                <ShieldCheck className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-400" />
                <span>{t("settings.apiKeys.securityNote")}</span>
              </div>

              {keyError && (
                <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
                  {keyError}
                </div>
              )}

              {(
                [
                  {
                    provider: "anthropic" as ApiKeyProvider,
                    title: t("settings.apiKeys.providerAnthropic"),
                  },
                  {
                    provider: "google_ai_studio" as ApiKeyProvider,
                    title: t("settings.apiKeys.providerGoogle"),
                  },
                ] as const
              ).map(({ provider, title }) => {
                const status = apiKeyStatuses.find(
                  (k) => k.provider === provider,
                );
                const configured = status?.configured ?? false;
                return (
                  <div
                    key={provider}
                    className="rounded-xl border border-desk-border bg-desk-bg/60 p-4 space-y-2.5"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-slate-100">
                        {title}
                      </span>
                      {configured ? (
                        <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10px] font-semibold text-emerald-300 border border-emerald-500/35">
                          <CheckCircle2 className="h-3 w-3" />
                          {t("settings.apiKeys.configured")}
                        </span>
                      ) : (
                        <span className="rounded-full bg-desk-panel px-2 py-0.5 text-[10px] text-slate-400 border border-desk-border">
                          {t("settings.apiKeys.notConfigured")}
                        </span>
                      )}
                    </div>

                    <div className="flex items-center gap-2">
                      <input
                        type="password"
                        autoComplete="off"
                        value={keyInputs[provider]}
                        onChange={(e) =>
                          setKeyInputs((prev) => ({
                            ...prev,
                            [provider]: e.target.value,
                          }))
                        }
                        placeholder={t("settings.apiKeys.placeholder")}
                        className="min-w-0 flex-1 rounded-lg border border-desk-border bg-desk-surface px-3 py-1.5 font-mono text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                      />

                      <button
                        type="button"
                        disabled={
                          keySaving === provider || !keyInputs[provider].trim()
                        }
                        onClick={async () => {
                          setKeySaving(provider);
                          setKeyError(null);
                          try {
                            await setApiKey(provider, keyInputs[provider].trim());
                            setKeyInputs((prev) => ({ ...prev, [provider]: "" }));
                          } catch (err) {
                            setKeyError(
                              err instanceof Error ? err.message : String(err),
                            );
                          } finally {
                            setKeySaving(null);
                          }
                        }}
                        className="shrink-0 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-45"
                      >
                        {t("settings.apiKeys.saveKey")}
                      </button>

                      {configured && (
                        <button
                          type="button"
                          disabled={keySaving === provider}
                          onClick={async () => {
                            setKeySaving(provider);
                            setKeyError(null);
                            try {
                              await deleteApiKey(provider);
                            } catch (err) {
                              setKeyError(
                                err instanceof Error ? err.message : String(err),
                              );
                            } finally {
                              setKeySaving(null);
                            }
                          }}
                          className="flex shrink-0 items-center gap-1 rounded-lg border border-rose-500/40 bg-rose-500/15 px-2.5 py-1.5 text-xs font-medium text-rose-200 hover:bg-rose-500/25 disabled:opacity-45"
                        >
                          <Trash2 className="h-3 w-3" />
                          {t("settings.apiKeys.removeKey")}
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {/* COMPLIANCE TAB */}
          {activeTab === "compliance" && (
            <div className="space-y-4">
              {/* Live Guard Telemetry */}
              <div className="rounded-xl border border-emerald-500/30 bg-emerald-500/[0.06] p-3.5">
                <div className="flex items-center gap-2 text-xs font-semibold text-emerald-300">
                  <ShieldCheck className="h-4 w-4" />
                  {t("settings.compliance.liveStatus")}
                </div>
                <div className="mt-2 flex flex-wrap gap-4 font-mono text-[11px] text-emerald-200/90">
                  <span>
                    {t("settings.compliance.activeSessions", {
                      active: complianceStatus.activeSessions,
                      cap: complianceStatus.concurrencyCap,
                    })}
                  </span>
                  <span>
                    {t("settings.compliance.dailyRuns", {
                      used: complianceStatus.dailyScheduledRunsUsed,
                      cap: complianceStatus.dailyScheduleCap,
                    })}
                  </span>
                </div>
              </div>

              {/* Compliance Rules List */}
              <div>
                <h3 className="text-xs font-semibold text-slate-100">
                  {t("settings.complianceHeader")}
                </h3>
                <p className="mt-0.5 text-[11px] text-slate-400">
                  {t("settings.complianceIntro")}
                </p>

                <ul className="mt-3 space-y-2">
                  {complianceRules.map((rule) => (
                    <li
                      key={rule.title}
                      className="rounded-xl border border-desk-border bg-desk-bg/70 p-3"
                    >
                      <div className="text-xs font-semibold text-slate-100">
                        {rule.title}
                      </div>
                      <p className="mt-1 text-[11px] leading-relaxed text-slate-400">
                        {rule.desc}
                      </p>
                    </li>
                  ))}
                </ul>
              </div>

              {/* Provider Terms Links */}
              <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-3.5">
                <div className="text-xs font-semibold text-slate-200">
                  {t("settings.compliance.termsTitle")}
                </div>
                <div className="mt-2 flex flex-wrap gap-3">
                  <a
                    href={ANTHROPIC_TERMS_URL}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-3 py-1.5 text-xs font-medium text-indigo-300 transition hover:border-indigo-500/50 hover:text-indigo-200"
                  >
                    <ExternalLink className="h-3.5 w-3.5" />
                    {t("settings.compliance.anthropicTerms")}
                  </a>
                  <a
                    href={GOOGLE_TERMS_URL}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-3 py-1.5 text-xs font-medium text-indigo-300 transition hover:border-indigo-500/50 hover:text-indigo-200"
                  >
                    <ExternalLink className="h-3.5 w-3.5" />
                    {t("settings.compliance.googleTerms")}
                  </a>
                </div>
              </div>
            </div>
          )}
        </div>

        {/* Pinned Inline Error Banner above Footer */}
        {settingsError && (
          <div className="flex items-center justify-between gap-2 border-t border-rose-500/40 bg-rose-500/10 px-5 py-2 text-xs text-rose-300">
            <div className="flex items-center gap-2 min-w-0">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
              <span>{settingsError}</span>
            </div>
            <button
              type="button"
              onClick={() => setSettingsError(null)}
              className="rounded p-0.5 text-rose-300 hover:text-white"
            >
              <X className="h-3 w-3" />
            </button>
          </div>
        )}

        {/* Footer */}
        <div className="flex justify-end border-t border-desk-border bg-desk-panel/50 px-5 py-3">
          <button
            type="button"
            onClick={closeSettings}
            className="rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500"
          >
            {t("common.close")}
          </button>
        </div>
      </div>
    </div>
  );
};
