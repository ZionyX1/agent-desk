import React, { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AlertTriangle, ArrowLeftRight, ArrowRight, Loader2, X } from "lucide-react";
import type { Agent, BackendKind } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import { getBackendBadgeClass, getBackendShortLabel } from "@/lib/format";
import { extractErrorMessage } from "@/lib/errors";

const SWITCHABLE: BackendKind[] = ["claude_code", "agy", "gemini_cli", "api_key"];

interface SwitchBackendModalProps {
  agent: Agent | null;
  onClose: () => void;
}

/** Confirm step for moving an agent to another backend (guards against a misclick). */
export const SwitchBackendModal: React.FC<SwitchBackendModalProps> = ({ agent, onClose }) => {
  const { backendStatuses, settings, threads, updateAgent, t } = useAppStore();
  const [target, setTarget] = useState<BackendKind | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submittingRef = useRef(false);

  const options = SWITCHABLE.filter((kind) => {
    if (!agent || kind === agent.backend) return false;
    if (kind === "api_key") return settings.apiKeyAdapterEnabled;
    return backendStatuses.some((s) => s.backend === kind && s.installed);
  });

  useEffect(() => {
    setError(null);
    setSubmitting(false);
    setTarget(options[0] ?? null);
    // Reset only when a different agent opens the dialog.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agent?.id]);

  if (!agent) return null;

  const running = threads.some((th) => th.agentId === agent.id && th.isRunning);
  const targetStatus = backendStatuses.find((s) => s.backend === target);
  const notSignedIn = target !== null && target !== "api_key" && targetStatus && !targetStatus.authenticated;

  const close = () => {
    if (!submittingRef.current) onClose();
  };

  const confirm = async () => {
    if (!target || running || submittingRef.current) return;
    submittingRef.current = true;
    setSubmitting(true);
    setError(null);
    try {
      await updateAgent({ id: agent.id, backend: target, model: "" });
      onClose();
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  const content = (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={close}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="switch-backend-title"
        className="flex max-h-[88vh] w-full max-w-md flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-4">
          <div className="flex min-w-0 items-start gap-3">
            <div className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-amber-500/15 text-amber-300 ring-1 ring-amber-500/35">
              <ArrowLeftRight className="h-4 w-4" />
            </div>
            <div className="min-w-0">
              <h2 id="switch-backend-title" className="break-words text-sm font-semibold text-slate-100">
                {t("switchBackend.title", { name: agent.name })}
              </h2>
              <p className="mt-1 text-xs leading-relaxed text-slate-400">{t("switchBackend.subtitle")}</p>
            </div>
          </div>
          <button
            type="button"
            onClick={close}
            disabled={submitting}
            aria-label={t("common.close")}
            className="ml-2 shrink-0 rounded-lg p-1.5 text-slate-400 transition hover:bg-desk-panel hover:text-white disabled:opacity-40"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex-1 space-y-3 overflow-y-auto px-5 py-4">
          {options.length === 0 ? (
            <p className="text-xs text-slate-400">{t("switchBackend.noOptions")}</p>
          ) : (
            <>
              <div className="flex flex-wrap items-center gap-2 text-xs">
                <span className={`rounded border px-1.5 py-0.5 font-medium ${getBackendBadgeClass(agent.backend)}`}>
                  {getBackendShortLabel(agent.backend)}
                </span>
                <ArrowRight className="h-3.5 w-3.5 text-slate-500" />
                {options.map((kind) => (
                  <button
                    key={kind}
                    type="button"
                    aria-pressed={target === kind}
                    disabled={submitting}
                    onClick={() => setTarget(kind)}
                    className={`rounded border px-2 py-0.5 font-medium transition ${
                      target === kind
                        ? `${getBackendBadgeClass(kind)} ring-1 ring-current`
                        : "border-desk-border text-slate-400 hover:text-slate-200"
                    }`}
                  >
                    {getBackendShortLabel(kind)}
                  </button>
                ))}
              </div>

              <ul className="list-disc space-y-1.5 pl-5 text-xs leading-relaxed text-slate-300">
                <li>{t("switchBackend.pointSession")}</li>
                <li>{t("switchBackend.pointCarry")}</li>
                <li>{t("switchBackend.pointModel")}</li>
                <li>{t("switchBackend.pointMemory")}</li>
              </ul>

              {running && (
                <p className="flex items-start gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-200">
                  <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                  {t("switchBackend.running")}
                </p>
              )}
              {notSignedIn && (
                <p className="flex items-start gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                  <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                  {t("switchBackend.notSignedIn", { backend: getBackendShortLabel(target!) })}
                </p>
              )}
            </>
          )}
          {error && (
            <p className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-200">{error}</p>
          )}
        </div>

        <div className="flex justify-end gap-2 border-t border-desk-border px-5 py-3">
          <button
            type="button"
            onClick={close}
            disabled={submitting}
            className="rounded-lg px-3 py-1.5 text-xs font-medium text-slate-300 transition hover:bg-desk-panel hover:text-white disabled:opacity-40"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            onClick={() => void confirm()}
            disabled={!target || running || submitting}
            className="flex items-center gap-1.5 rounded-lg bg-amber-500/85 px-3 py-1.5 text-xs font-semibold text-slate-950 transition hover:bg-amber-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {submitting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            {target
              ? t("switchBackend.confirm", { backend: getBackendShortLabel(target) })
              : t("switchBackend.confirmNone")}
          </button>
        </div>
      </div>
    </div>
  );

  return createPortal(content, document.body);
};
