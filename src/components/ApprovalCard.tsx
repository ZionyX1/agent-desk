import React, { useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  FolderLock,
  ShieldAlert,
  X,
} from "lucide-react";
import type { ToolApprovalRequest } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import { getBackendBadgeClass, getBackendShortLabel } from "@/lib/format";
import { safeJsonStringify } from "@/lib/errors";

interface ApprovalCardProps {
  request: ToolApprovalRequest;
}

export const ApprovalCard: React.FC<ApprovalCardProps> = ({ request }) => {
  const { respondApproval, t } = useAppStore();
  const [denyReason, setDenyReason] = useState("");
  const [argsExpanded, setArgsExpanded] = useState(true);
  const [submitting, setSubmitting] = useState(false);
  const inFlightRef = useRef(false);

  const handleDecision = async (decision: "approve" | "deny") => {
    if (inFlightRef.current) return;
    inFlightRef.current = true;
    setSubmitting(true);
    try {
      await respondApproval(
        request.requestId,
        request.threadId,
        decision,
        decision === "deny" ? denyReason : undefined,
      );
    } finally {
      inFlightRef.current = false;
      setSubmitting(false);
    }
  };

  return (
    <div className="my-3 rounded-xl border border-amber-500/45 bg-amber-500/[0.06] p-4 shadow-lg">
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex items-start gap-2.5">
          <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-amber-500/20 text-amber-300 ring-1 ring-amber-500/40">
            <ShieldAlert className="h-4 w-4" />
          </div>
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-semibold text-amber-200">
                {t("approval.title")}
              </span>
              <span className="rounded bg-desk-panel px-2 py-0.5 font-mono text-xs font-semibold text-slate-100 border border-desk-border">
                {request.toolName}
              </span>
              <span
                className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                  request.category === "side_effect"
                    ? "bg-rose-500/20 text-rose-300"
                    : "bg-sky-500/20 text-sky-300"
                }`}
              >
                {t(`approval.category.${request.category}`)}
              </span>
            </div>
            <p className="mt-0.5 text-xs text-slate-400">
              {t("approval.subtitle", { agent: request.agentName })}{" "}
              <span
                className={`ml-1 inline-flex items-center rounded border px-1.5 py-0 text-[10px] ${getBackendBadgeClass(request.backend)}`}
              >
                {getBackendShortLabel(request.backend)}
              </span>
            </p>
          </div>
        </div>
      </div>

      {/* Workspace Impact Summary */}
      <div className="mt-3 rounded-lg border border-desk-border bg-desk-bg/80 p-3 text-xs">
        <div className="text-[11px] font-medium text-slate-400">
          {t("approval.impactLabel")}
        </div>
        <p className="mt-1 text-slate-200">{request.description}</p>

        {request.targetPaths.length > 0 && (
          <div className="mt-2 border-t border-desk-border/70 pt-2">
            <div className="mb-1 flex items-center gap-1 text-[11px] text-slate-400">
              <FolderLock className="h-3 w-3 text-amber-400" />
              {t("approval.targetPaths")}
            </div>
            <ul className="space-y-0.5">
              {request.targetPaths.map((p) => (
                <li
                  key={p}
                  className="truncate font-mono text-[11px] text-indigo-200"
                >
                  {p}
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>

      {/* Arguments JSON */}
      <div className="mt-2.5">
        <button
          type="button"
          onClick={() => setArgsExpanded((v) => !v)}
          className="flex items-center gap-1 text-[11px] font-medium text-slate-400 hover:text-slate-200"
        >
          {argsExpanded ? (
            <ChevronDown className="h-3.5 w-3.5" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5" />
          )}
          {t("approval.arguments")}
        </button>
        {argsExpanded && (
          <pre className="mt-1.5 max-h-48 overflow-auto rounded-lg border border-desk-border bg-desk-bg p-2.5 font-mono text-[11px] text-slate-300">
            {safeJsonStringify(request.toolInput, 2)}
          </pre>
        )}
      </div>

      {/* Deny Reason + Approve / Deny Buttons (STRICT: No "Always allow" button) */}
      <div className="mt-3 flex flex-col gap-2.5 sm:flex-row sm:items-center">
        <input
          type="text"
          value={denyReason}
          onChange={(e) => setDenyReason(e.target.value)}
          placeholder={t("approval.denyReasonPlaceholder")}
          className="min-w-0 flex-1 rounded-lg border border-desk-border bg-desk-bg px-3 py-1.5 text-xs text-slate-200 placeholder-slate-500 focus:border-amber-500/60 focus:outline-none"
        />

        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            disabled={submitting}
            onClick={() => void handleDecision("deny")}
            className="flex items-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/15 px-3.5 py-1.5 text-xs font-semibold text-rose-200 transition hover:bg-rose-500/25 disabled:opacity-50"
          >
            <X className="h-3.5 w-3.5" />
            {t("approval.deny")}
          </button>
          <button
            type="button"
            disabled={submitting}
            onClick={() => void handleDecision("approve")}
            className="flex items-center gap-1.5 rounded-lg bg-emerald-600 px-3.5 py-1.5 text-xs font-semibold text-white transition hover:bg-emerald-500 disabled:opacity-50"
          >
            <Check className="h-3.5 w-3.5" />
            {t("approval.approve")}
          </button>
        </div>
      </div>

      <p className="mt-2 text-[10px] text-slate-500">
        {t("approval.noAlwaysAllowHint")}
      </p>
    </div>
  );
};
