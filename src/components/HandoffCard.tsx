import React, { useRef, useState } from "react";
import { ArrowRight, Check, GitMerge, OctagonX } from "lucide-react";
import type { ChannelHandoffRequest } from "@/types/ipc";
import { useAppStore } from "@/lib/store";

interface HandoffCardProps {
  request: ChannelHandoffRequest;
}

export const HandoffCard: React.FC<HandoffCardProps> = ({ request }) => {
  const { respondHandoff, t } = useAppStore();
  const [submitting, setSubmitting] = useState(false);
  const inFlightRef = useRef(false);

  const handleDecision = async (approve: boolean) => {
    if (inFlightRef.current) return;
    inFlightRef.current = true;
    setSubmitting(true);
    try {
      await respondHandoff(request.requestId, request.channelId, approve);
    } finally {
      inFlightRef.current = false;
      setSubmitting(false);
    }
  };

  const exceededHops = request.hopDepth > request.maxHops;

  return (
    <div className="my-3 rounded-xl border border-indigo-500/45 bg-indigo-500/[0.07] p-4 shadow-lg">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2.5">
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-indigo-500/20 text-indigo-300 ring-1 ring-indigo-500/40">
            <GitMerge className="h-4 w-4" />
          </div>
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-semibold text-indigo-200">
                {t("handoff.title")}
              </span>
              <span
                className={`rounded-full px-2 py-0.5 font-mono text-[10px] font-semibold ${
                  exceededHops
                    ? "bg-amber-500/20 text-amber-300 border border-amber-500/40"
                    : "bg-desk-panel text-slate-300 border border-desk-border"
                }`}
              >
                {t("handoff.hopBadge", {
                  hop: request.hopDepth,
                  max: request.maxHops,
                })}
              </span>
            </div>

            <div className="mt-1 flex flex-wrap items-center gap-1.5 text-xs font-medium text-slate-200">
              <span className="rounded bg-desk-bg px-2 py-0.5 border border-desk-border">
                {request.fromAgentName}
              </span>
              <ArrowRight className="h-3.5 w-3.5 text-indigo-400" />
              <span className="rounded bg-indigo-500/20 px-2 py-0.5 text-indigo-200 border border-indigo-500/35">
                @{request.toAgentName}
              </span>
            </div>
          </div>
        </div>
      </div>

      {/* Reason & Excerpt */}
      <div className="mt-3 space-y-2 rounded-lg border border-desk-border bg-desk-bg/80 p-3 text-xs">
        <div>
          <span className="text-[10px] font-semibold uppercase tracking-wider text-slate-500">
            {t("handoff.reasonLabel")}
          </span>
          <p className="mt-0.5 text-slate-300">{request.reason}</p>
        </div>

        {request.promptExcerpt && (
          <div className="border-t border-desk-border/70 pt-2">
            <span className="text-[10px] font-semibold uppercase tracking-wider text-slate-500">
              {t("handoff.excerptLabel")}
            </span>
            <p className="mt-0.5 line-clamp-3 text-slate-400 italic">
              “{request.promptExcerpt}”
            </p>
          </div>
        )}
      </div>

      {/* Action Buttons */}
      <div className="mt-3 flex items-center justify-end gap-2">
        <button
          type="button"
          disabled={submitting}
          onClick={() => void handleDecision(false)}
          className="flex items-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/15 px-3.5 py-1.5 text-xs font-semibold text-rose-200 transition hover:bg-rose-500/25 disabled:opacity-50"
        >
          <OctagonX className="h-3.5 w-3.5" />
          {t("handoff.stop")}
        </button>
        <button
          type="button"
          disabled={submitting}
          onClick={() => void handleDecision(true)}
          className="flex items-center gap-1.5 rounded-lg bg-emerald-600 px-3.5 py-1.5 text-xs font-semibold text-white transition hover:bg-emerald-500 disabled:opacity-50"
        >
          <Check className="h-3.5 w-3.5" />
          {t("handoff.approve")}
        </button>
      </div>
    </div>
  );
};
