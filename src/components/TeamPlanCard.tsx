import React, { useRef, useState } from "react";
import {
  ArrowRight,
  Check,
  Crown,
  ShieldAlert,
  Users,
  X,
} from "lucide-react";
import type { ProposedAgentSpec, TeamPlanProposal } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import {
  getAvatarStyle,
  getBackendBadgeClass,
  getBackendShortLabel,
} from "@/lib/format";

interface TeamPlanCardProps {
  proposal: TeamPlanProposal;
}

export const TeamPlanCard: React.FC<TeamPlanCardProps> = ({ proposal }) => {
  const { respondTeamPlan, t } = useAppStore();
  const [submitting, setSubmitting] = useState(false);
  const inFlightRef = useRef(false);

  const handleDecision = async (approve: boolean) => {
    if (inFlightRef.current) return;
    inFlightRef.current = true;
    setSubmitting(true);
    try {
      await respondTeamPlan(proposal.requestId, proposal.projectId, approve);
    } finally {
      inFlightRef.current = false;
      setSubmitting(false);
    }
  };

  const renderToolPills = (spec: ProposedAgentSpec) => {
    const pills: string[] = [];
    if (spec.allowFileRead) pills.push(t("teamPlan.tool.read"));
    if (spec.allowFileWrite) pills.push(t("teamPlan.tool.write"));
    if (spec.allowShell) pills.push(t("teamPlan.tool.shell"));
    if (spec.allowWeb) pills.push(t("teamPlan.tool.web"));
    if (spec.allowMcp) pills.push(t("teamPlan.tool.mcp"));
    return pills;
  };

  return (
    <div className="my-3 rounded-xl border border-amber-500/45 bg-amber-500/[0.06] p-4 shadow-lg">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2.5">
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-amber-500/20 text-amber-300 ring-1 ring-amber-500/40">
            <Users className="h-4 w-4" />
          </div>
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-semibold text-amber-200">
                {t("teamPlan.title")}
              </span>
              <span className="rounded-full border border-amber-500/35 bg-amber-500/15 px-2 py-0.5 text-[10px] font-semibold text-amber-200">
                {t("teamPlan.agentCount", { count: proposal.agents.length })}
              </span>
            </div>
            <div className="mt-0.5 flex items-center gap-1.5 text-[11px] text-slate-300">
              <Crown className="h-3 w-3 text-amber-400" />
              <span>
                {t("teamPlan.subtitle", { lead: proposal.leadAgentName })}
              </span>
            </div>
          </div>
        </div>
      </div>

      {/* Summary */}
      {proposal.summary && (
        <div className="mt-3 rounded-lg border border-desk-border bg-desk-bg/80 p-3 text-xs">
          <div className="text-[10px] font-semibold uppercase tracking-wider text-slate-500">
            {t("teamPlan.summaryLabel")}
          </div>
          <p className="mt-1 leading-relaxed text-slate-200">
            {proposal.summary}
          </p>
        </div>
      )}

      {/* Proposed Specialist Agents */}
      <div className="mt-3 space-y-2">
        <div className="text-[10px] font-semibold uppercase tracking-wider text-slate-400">
          {t("teamPlan.agentsLabel")}
        </div>
        <div className="grid grid-cols-1 gap-2">
          {proposal.agents.map((spec, idx) => {
            const avatar = getAvatarStyle(spec.avatar);
            const tools = renderToolPills(spec);
            return (
              <div
                key={`${spec.name}-${idx}`}
                className="rounded-xl border border-desk-border bg-desk-bg/85 p-3"
              >
                <div className="flex items-start gap-2.5">
                  <div
                    className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-sm ring-1 ${avatar.bgClass} ${avatar.ringClass}`}
                  >
                    {avatar.emoji}
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-xs font-semibold text-slate-100">
                        {spec.name}
                      </span>
                      <span
                        className={`inline-flex items-center rounded border px-1.5 py-0 text-[10px] font-medium leading-4 ${getBackendBadgeClass(spec.backend)}`}
                      >
                        {getBackendShortLabel(spec.backend)}
                      </span>
                      {spec.model && (
                        <span className="rounded border border-desk-border bg-desk-panel px-1.5 py-0 font-mono text-[10px] leading-4 text-slate-300">
                          {spec.model}
                        </span>
                      )}
                      {spec.autonomousMode && (
                        <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/15 px-1.5 py-0 text-[9px] font-semibold leading-4 text-amber-300">
                          <ShieldAlert className="h-2.5 w-2.5" />
                          AUTO
                        </span>
                      )}
                    </div>

                    {spec.rolePrompt && (
                      <p className="mt-1 line-clamp-2 text-[11px] leading-relaxed text-slate-400">
                        {spec.rolePrompt}
                      </p>
                    )}

                    {tools.length > 0 && (
                      <div className="mt-2 flex flex-wrap gap-1">
                        {tools.map((tool) => (
                          <span
                            key={tool}
                            className="rounded bg-desk-panel px-1.5 py-0.5 text-[10px] text-slate-300 border border-desk-border/80"
                          >
                            {tool}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      </div>

      {/* Initial Delegations */}
      {proposal.initialDelegations.length > 0 && (
        <div className="mt-3 rounded-lg border border-desk-border bg-desk-bg/75 p-3">
          <div className="text-[10px] font-semibold uppercase tracking-wider text-slate-400">
            {t("teamPlan.delegationsLabel")}
          </div>
          <ul className="mt-1.5 space-y-1.5">
            {proposal.initialDelegations.map((del, idx) => (
              <li
                key={`${del.agentName}-${idx}`}
                className="flex items-start gap-1.5 text-xs text-slate-300"
              >
                <ArrowRight className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-400" />
                <span>
                  <span className="font-semibold text-indigo-300">
                    @{del.agentName}
                  </span>{" "}
                  — {del.task}
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}

      {/* Action Buttons */}
      <div className="mt-3.5 flex items-center justify-end gap-2">
        <button
          type="button"
          disabled={submitting}
          onClick={() => void handleDecision(false)}
          className="flex items-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/15 px-3.5 py-1.5 text-xs font-semibold text-rose-200 transition hover:bg-rose-500/25 disabled:opacity-50"
        >
          <X className="h-3.5 w-3.5" />
          {t("teamPlan.rejectButton")}
        </button>
        <button
          type="button"
          disabled={submitting}
          onClick={() => void handleDecision(true)}
          className="flex items-center gap-1.5 rounded-lg bg-emerald-600 px-3.5 py-1.5 text-xs font-semibold text-white transition hover:bg-emerald-500 disabled:opacity-50"
        >
          <Check className="h-3.5 w-3.5" />
          {t("teamPlan.approveButton")}
        </button>
      </div>
    </div>
  );
};
