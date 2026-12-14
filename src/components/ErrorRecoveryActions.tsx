import React, { useState } from "react";
import {
  Check,
  Copy,
  KeyRound,
  Pencil,
  RefreshCw,
  RotateCcw,
  Settings,
  Terminal,
} from "lucide-react";
import type { BackendKind } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import {
  classifyError,
  copyTextSafe,
  inferBackendFromError,
  isApiKeyAuthError,
  type ErrorRecoveryKind,
} from "@/lib/errors";

interface ErrorRecoveryActionsProps {
  message: string;
  kind?: ErrorRecoveryKind;
  backend?: BackendKind | null;
  agentId?: string | null;
  onRetry?: () => void | Promise<void>;
  onActionTaken?: () => void;
  compact?: boolean;
}

export const ErrorRecoveryActions: React.FC<ErrorRecoveryActionsProps> = ({
  message,
  kind,
  backend,
  agentId,
  onRetry,
  onActionTaken,
  compact = false,
}) => {
  const {
    agents,
    selectedAgent,
    openBackendLogin,
    openSettings,
    openEditAgentWizard,
    refreshAllBackends,
    t,
  } = useAppStore();

  const [copied, setCopied] = useState(false);
  const [busy, setBusy] = useState(false);

  const effectiveBackend = inferBackendFromError(message, backend ?? null);
  const effectiveKind = kind ?? classifyError(message, effectiveBackend);

  const targetAgent =
    (agentId ? agents.find((a) => a.id === agentId) : null) ??
    selectedAgent ??
    null;

  const useApiKeyAuth = isApiKeyAuthError(
    message,
    effectiveBackend,
    targetAgent?.backend ?? null,
  );

  const loginBackend: BackendKind =
    effectiveBackend && effectiveBackend !== "api_key"
      ? effectiveBackend
      : targetAgent && targetAgent.backend !== "api_key"
        ? targetAgent.backend
        : "claude_code";

  const btnClass = compact
    ? "inline-flex items-center gap-1 rounded-md border border-rose-400/35 bg-rose-950/60 px-2 py-0.5 text-[11px] font-medium text-rose-100 transition hover:border-rose-300/60 hover:bg-rose-900/70 disabled:opacity-50"
    : "inline-flex items-center gap-1 rounded-lg border border-rose-400/35 bg-rose-950/60 px-2.5 py-1 text-[11px] font-medium text-rose-100 transition hover:border-rose-300/60 hover:bg-rose-900/70 disabled:opacity-50";

  const handleCopy = async () => {
    const ok = await copyTextSafe(message);
    if (ok) {
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    }
  };

  const runAction = async (fn: () => void | Promise<void>) => {
    if (busy) return;
    setBusy(true);
    try {
      await fn();
      onActionTaken?.();
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-wrap items-center gap-1.5">
      {onRetry && (
        <button
          type="button"
          disabled={busy}
          onClick={() => void runAction(onRetry)}
          className={btnClass}
        >
          <RotateCcw className="h-3 w-3" />
          <span>{t("error.action.retry")}</span>
        </button>
      )}

      {effectiveKind === "auth" &&
        (useApiKeyAuth ? (
          <button
            type="button"
            disabled={busy}
            onClick={() => void runAction(() => openSettings("apiKeys"))}
            className={btnClass}
          >
            <KeyRound className="h-3 w-3" />
            <span>{t("error.action.openApiKeys")}</span>
          </button>
        ) : (
          <>
            <button
              type="button"
              disabled={busy}
              onClick={() =>
                void runAction(() => openBackendLogin(loginBackend))
              }
              className={btnClass}
            >
              <Terminal className="h-3 w-3" />
              <span>{t("error.action.signInTerminal")}</span>
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => void runAction(() => refreshAllBackends())}
              className={btnClass}
            >
              <RefreshCw className="h-3 w-3" />
              <span>{t("error.action.refreshBackends")}</span>
            </button>
          </>
        ))}

      {effectiveKind === "not_installed" && (
        <>
          <button
            type="button"
            disabled={busy}
            onClick={() => void runAction(() => refreshAllBackends())}
            className={btnClass}
          >
            <RefreshCw className="h-3 w-3" />
            <span>{t("error.action.refreshBackends")}</span>
          </button>
          {targetAgent && (
            <button
              type="button"
              disabled={busy}
              onClick={() =>
                void runAction(() => openEditAgentWizard(targetAgent))
              }
              className={btnClass}
            >
              <Pencil className="h-3 w-3" />
              <span>{t("error.action.editAgent")}</span>
            </button>
          )}
        </>
      )}

      {(effectiveKind === "concurrency_cap" ||
        effectiveKind === "schedule_cap") && (
        <button
          type="button"
          disabled={busy}
          onClick={() => void runAction(() => openSettings("usageCaps"))}
          className={btnClass}
        >
          <Settings className="h-3 w-3" />
          <span>{t("error.action.openUsageCaps")}</span>
        </button>
      )}

      {effectiveKind === "api_key_disabled" && (
        <button
          type="button"
          disabled={busy}
          onClick={() => void runAction(() => openSettings("apiKeys"))}
          className={btnClass}
        >
          <KeyRound className="h-3 w-3" />
          <span>{t("error.action.openApiKeys")}</span>
        </button>
      )}

      {effectiveKind === "rate_limit" && (
        <>
          {targetAgent && (
            <button
              type="button"
              disabled={busy}
              onClick={() =>
                void runAction(() => openEditAgentWizard(targetAgent))
              }
              className={btnClass}
            >
              <Pencil className="h-3 w-3" />
              <span>{t("error.action.editAgent")}</span>
            </button>
          )}
          <button
            type="button"
            disabled={busy}
            onClick={() => void runAction(() => openSettings("apiKeys"))}
            className={btnClass}
          >
            <KeyRound className="h-3 w-3" />
            <span>{t("error.action.openApiKeys")}</span>
          </button>
        </>
      )}

      {(effectiveKind === "invalid_model" ||
        effectiveKind === "missing_workspace") &&
        targetAgent && (
          <button
            type="button"
            disabled={busy}
            onClick={() =>
              void runAction(() => openEditAgentWizard(targetAgent))
            }
            className={btnClass}
          >
            <Pencil className="h-3 w-3" />
            <span>{t("error.action.editAgent")}</span>
          </button>
        )}

      <button
        type="button"
        onClick={() => void handleCopy()}
        className={btnClass}
      >
        {copied ? (
          <>
            <Check className="h-3 w-3 text-emerald-300" />
            <span className="text-emerald-200">{t("error.copied")}</span>
          </>
        ) : (
          <>
            <Copy className="h-3 w-3" />
            <span>{t("error.copy")}</span>
          </>
        )}
      </button>
    </div>
  );
};
