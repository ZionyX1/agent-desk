import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Crown,
  FileCode2,
  FolderKanban,
  FolderOpen,
  Rocket,
  ShieldCheck,
  Sparkles,
  X,
} from "lucide-react";
import type { BackendKind } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import { getBackendBadgeClass, getBackendShortLabel } from "@/lib/format";
import { pickWorkspaceDirectory } from "@/lib/tauri";

const FALLBACK_MODELS: Record<BackendKind, string[]> = {
  claude_code: ["sonnet", "opus", "haiku", "default"],
  agy: [
    "gemini-4-neon-high",
    "gemini-4-neon-medium",
    "gemini-4-carbon-high",
    "claude-sonnet-5-5-medium",
  ],
  gemini_cli: ["gemini-2.5-pro", "gemini-2.5-flash"],
  api_key: ["claude-sonnet-4-5", "gemini-2.5-pro"],
};

function defaultModelFor(backend: BackendKind): string {
  return FALLBACK_MODELS[backend][0] ?? "default";
}

export const ProjectWizardModal: React.FC = () => {
  const {
    projectWizardOpen,
    editingProject,
    settings,
    backendStatuses,
    closeProjectWizard,
    createProject,
    updateProject,
    listBackendModels,
    t,
  } = useAppStore();

  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [workspacePath, setWorkspacePath] = useState("");
  const [allowedBackends, setAllowedBackends] = useState<BackendKind[]>([
    "claude_code",
    "agy",
  ]);
  const [leadBackend, setLeadBackend] = useState<BackendKind>("claude_code");
  const [leadModel, setLeadModel] = useState("sonnet");
  const [modelPresets, setModelPresets] = useState<string[]>(
    FALLBACK_MODELS.claude_code,
  );
  const [loadingModels, setLoadingModels] = useState(false);

  const [projectPrompt, setProjectPrompt] = useState("");
  const [sharedRules, setSharedRules] = useState("");
  // Default ON => requireTeamPlanApproval: false
  const [autoCreateAgents, setAutoCreateAgents] = useState(true);
  // Default ON on Create mode => autoLaunch: true
  const [autoLaunch, setAutoLaunch] = useState(true);

  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);

  const availableBackendChoices = useMemo<BackendKind[]>(() => {
    const base: BackendKind[] = ["claude_code", "agy", "gemini_cli"];
    if (
      settings.apiKeyAdapterEnabled ||
      editingProject?.allowedBackends.includes("api_key") ||
      editingProject?.leadBackend === "api_key"
    ) {
      base.push("api_key");
    }
    return base;
  }, [editingProject, settings.apiKeyAdapterEnabled]);

  useEffect(() => {
    if (!projectWizardOpen) return;
    setError(null);
    if (editingProject) {
      setName(editingProject.name);
      setDescription(editingProject.description);
      setWorkspacePath(editingProject.workspacePath);
      const allowed =
        editingProject.allowedBackends.length > 0
          ? editingProject.allowedBackends
          : [editingProject.leadBackend];
      setAllowedBackends(allowed);
      setLeadBackend(editingProject.leadBackend);
      setLeadModel(
        editingProject.leadModel || defaultModelFor(editingProject.leadBackend),
      );
      setProjectPrompt(editingProject.projectPrompt);
      setSharedRules(editingProject.sharedRules);
      setAutoCreateAgents(!editingProject.requireTeamPlanApproval);
      setAutoLaunch(false);
    } else {
      setName("");
      setDescription("");
      setWorkspacePath("");
      setAllowedBackends(["claude_code", "agy"]);
      setLeadBackend("claude_code");
      setLeadModel("sonnet");
      setProjectPrompt("");
      setSharedRules(
        "# Shared Project Rules\n- Keep all edits strictly inside the project workspace.\n- Write clean, well-typed code with tests.\n- Never touch credentials or secrets.\n",
      );
      setAutoCreateAgents(true);
      setAutoLaunch(true);
    }
  }, [projectWizardOpen, editingProject]);

  // Dynamically load available models for the selected Lead CLI
  useEffect(() => {
    if (!projectWizardOpen) return;
    let cancelled = false;
    setLoadingModels(true);

    void listBackendModels(leadBackend).then((models) => {
      if (cancelled) return;
      const list =
        models.length > 0 ? models.slice(0, 8) : FALLBACK_MODELS[leadBackend];
      setModelPresets(list);
      setLoadingModels(false);
    });

    return () => {
      cancelled = true;
    };
  }, [projectWizardOpen, leadBackend, listBackendModels]);

  if (!projectWizardOpen) return null;

  const toggleAllowedBackend = (kind: BackendKind) => {
    const isChecked = allowedBackends.includes(kind);
    if (isChecked) {
      if (allowedBackends.length <= 1) {
        setError(t("projectWizard.validation.allowedClisRequired"));
        return;
      }
      const nextAllowed = allowedBackends.filter((b) => b !== kind);
      setAllowedBackends(nextAllowed);
      setError(null);
      if (leadBackend === kind) {
        const fallbackLead = nextAllowed[0];
        setLeadBackend(fallbackLead);
        setLeadModel(defaultModelFor(fallbackLead));
      }
    } else {
      setAllowedBackends([...allowedBackends, kind]);
      setError(null);
    }
  };

  const handleSelectLeadBackend = (nextLead: BackendKind) => {
    if (!allowedBackends.includes(nextLead)) return;
    if (nextLead === leadBackend) return;
    setLeadBackend(nextLead);
    setLeadModel(defaultModelFor(nextLead));
  };

  const handleBrowse = async () => {
    try {
      const picked = await pickWorkspaceDirectory(workspacePath || undefined);
      if (picked) {
        setWorkspacePath(picked);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (submittingRef.current) return;
    const trimmedName = name.trim();
    const trimmedWs = workspacePath.trim();

    if (!trimmedName) {
      setError(t("projectWizard.validation.nameRequired"));
      return;
    }
    if (!editingProject && !trimmedWs) {
      setError(t("projectWizard.validation.workspaceRequired"));
      return;
    }
    if (allowedBackends.length === 0) {
      setError(t("projectWizard.validation.allowedClisRequired"));
      return;
    }

    const effectiveLeadBackend = allowedBackends.includes(leadBackend)
      ? leadBackend
      : allowedBackends[0];
    const effectiveLeadModel =
      leadModel.trim() || defaultModelFor(effectiveLeadBackend);

    submittingRef.current = true;
    setSubmitting(true);
    setError(null);
    try {
      if (editingProject) {
        await updateProject({
          id: editingProject.id,
          name: trimmedName,
          description: description.trim(),
          projectPrompt: projectPrompt.trim(),
          sharedRules,
          allowedBackends,
          leadBackend: effectiveLeadBackend,
          leadModel: effectiveLeadModel,
          requireTeamPlanApproval: !autoCreateAgents,
        });
      } else {
        await createProject({
          name: trimmedName,
          description: description.trim(),
          workspacePath: trimmedWs,
          projectPrompt: projectPrompt.trim(),
          sharedRules,
          allowedBackends,
          leadBackend: effectiveLeadBackend,
          leadModel: effectiveLeadModel,
          requireTeamPlanApproval: !autoCreateAgents,
          autoLaunch,
        });
      }
      closeProjectWizard();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={closeProjectWizard}
    >
      <div
        className="flex max-h-[92vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-4">
          <div className="flex items-start gap-2.5">
            <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-indigo-500/15 text-indigo-300 ring-1 ring-indigo-500/35">
              <FolderKanban className="h-4 w-4" />
            </div>
            <div>
              <h2 className="text-base font-semibold text-slate-100">
                {editingProject
                  ? t("projectWizard.editTitle")
                  : t("projectWizard.createTitle")}
              </h2>
              <p className="mt-0.5 text-xs text-slate-400">
                {t("projectWizard.subtitle")}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={closeProjectWizard}
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-desk-panel hover:text-slate-100"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Form Body */}
        <form
          onSubmit={(e) => void handleSubmit(e)}
          className="flex flex-1 flex-col overflow-hidden"
        >
          <div className="flex-1 space-y-5 overflow-y-auto px-5 py-4">
            {/* 1. Name, Description & Workspace Folder */}
            <div className="space-y-3">
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-slate-300">
                    {t("projectWizard.nameLabel")}
                  </label>
                  <input
                    type="text"
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    placeholder={t("projectWizard.namePlaceholder")}
                    className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-sm text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                  />
                </div>

                <div>
                  <label className="mb-1.5 block text-xs font-medium text-slate-300">
                    {t("projectWizard.descLabel")}
                  </label>
                  <input
                    type="text"
                    value={description}
                    onChange={(e) => setDescription(e.target.value)}
                    placeholder={t("projectWizard.descPlaceholder")}
                    className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-sm text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                  />
                </div>
              </div>

              <div>
                <label className="mb-1.5 block text-xs font-medium text-slate-300">
                  {t("projectWizard.workspaceLabel")}
                </label>
                <div className="flex gap-1.5">
                  <input
                    type="text"
                    value={workspacePath}
                    disabled={Boolean(editingProject)}
                    onChange={(e) => setWorkspacePath(e.target.value)}
                    placeholder={t("projectWizard.workspacePlaceholder")}
                    className="min-w-0 flex-1 rounded-lg border border-desk-border bg-desk-bg px-3 py-2 font-mono text-xs text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none disabled:opacity-65"
                  />
                  {!editingProject && (
                    <button
                      type="button"
                      onClick={() => void handleBrowse()}
                      className="flex shrink-0 items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-3 py-2 text-xs font-medium text-slate-200 transition hover:border-indigo-500/50 hover:text-white"
                    >
                      <FolderOpen className="h-3.5 w-3.5" />
                      {t("common.browse")}
                    </button>
                  )}
                </div>
                <p className="mt-1 text-[11px] text-slate-500">
                  {editingProject
                    ? t("projectWizard.workspaceLockedNote")
                    : t("projectWizard.workspaceHelp")}
                </p>
              </div>
            </div>

            {/* 2. Allowed CLIs for this Project */}
            <div>
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <label className="block text-xs font-medium text-slate-300">
                  {t("projectWizard.allowedClisLabel")}
                </label>
                <span className="text-[11px] text-slate-500">
                  {allowedBackends.length} / {availableBackendChoices.length}
                </span>
              </div>
              <p className="mb-2 text-[11px] text-slate-500">
                {t("projectWizard.allowedClisHint")}
              </p>

              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                {availableBackendChoices.map((kind) => {
                  const checked = allowedBackends.includes(kind);
                  const status = backendStatuses.find((b) => b.backend === kind);
                  const installed = status?.installed ?? true;
                  return (
                    <button
                      key={kind}
                      type="button"
                      onClick={() => toggleAllowedBackend(kind)}
                      className={`flex items-start justify-between gap-2 rounded-xl border p-3 text-left transition ${
                        checked
                          ? "border-indigo-500 bg-indigo-500/12 text-slate-100 ring-1 ring-indigo-500/30"
                          : "border-desk-border bg-desk-bg text-slate-400 hover:border-slate-600 hover:text-slate-200"
                      }`}
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5">
                          <span className="text-xs font-semibold">
                            {t(`backend.${kind}`)}
                          </span>
                        </div>
                        <div className="mt-1 flex items-center gap-1.5">
                          <span
                            className={`inline-flex items-center rounded border px-1.5 py-0 text-[10px] leading-4 ${getBackendBadgeClass(kind)}`}
                          >
                            {getBackendShortLabel(kind)}
                          </span>
                          <span
                            className={`text-[10px] ${
                              installed ? "text-emerald-400" : "text-slate-500"
                            }`}
                          >
                            {installed
                              ? t("projectWizard.cliInstalled")
                              : t("projectWizard.cliNotInstalled")}
                          </span>
                        </div>
                      </div>

                      <span
                        className={`mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded border ${
                          checked
                            ? "border-indigo-400 bg-indigo-500 text-white"
                            : "border-slate-600 bg-desk-panel"
                        }`}
                      >
                        {checked && <Check className="h-3 w-3" />}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>

            {/* 3. Team Lead (หัวหน้าทีม) */}
            <div className="space-y-3 rounded-xl border border-amber-500/25 bg-amber-500/[0.04] p-3.5">
              <div className="flex items-start gap-2">
                <div className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-amber-500/15 text-amber-300 ring-1 ring-amber-500/35">
                  <Crown className="h-3.5 w-3.5" />
                </div>
                <div>
                  <div className="text-xs font-semibold text-amber-200">
                    {t("projectWizard.leadSectionTitle")}
                  </div>
                  <p className="mt-0.5 text-[11px] text-slate-400">
                    {t("projectWizard.leadSectionSubtitle")}
                  </p>
                </div>
              </div>

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                {/* Lead CLI strictly constrained to Allowed CLIs */}
                <div>
                  <label className="mb-1.5 block text-[11px] font-medium text-slate-300">
                    {t("projectWizard.leadCliLabel")}
                  </label>
                  <div className="flex flex-wrap gap-1.5">
                    {allowedBackends.map((kind) => {
                      const active = leadBackend === kind;
                      return (
                        <button
                          key={kind}
                          type="button"
                          onClick={() => handleSelectLeadBackend(kind)}
                          className={`rounded-lg border px-2.5 py-1.5 text-xs font-medium transition ${
                            active
                              ? "border-amber-400/70 bg-amber-500/15 text-amber-200"
                              : "border-desk-border bg-desk-bg text-slate-400 hover:border-slate-600 hover:text-slate-200"
                          }`}
                        >
                          {getBackendShortLabel(kind)}
                        </button>
                      );
                    })}
                  </div>
                </div>

                {/* Lead Model Picker */}
                <div>
                  <div className="mb-1.5 flex items-center justify-between">
                    <label className="block text-[11px] font-medium text-slate-300">
                      {t("projectWizard.leadModelLabel")}
                    </label>
                    {loadingModels && (
                      <span className="text-[10px] text-indigo-300">
                        {t("wizard.loadingModels")}
                      </span>
                    )}
                  </div>
                  <div className="mb-1.5 flex flex-wrap gap-1">
                    {modelPresets.slice(0, 6).map((preset) => (
                      <button
                        key={preset}
                        type="button"
                        onClick={() => setLeadModel(preset)}
                        className={`rounded-md border px-2 py-0.5 font-mono text-[10px] font-medium transition ${
                          leadModel === preset
                            ? "border-amber-400/70 bg-amber-500/15 text-amber-200"
                            : "border-desk-border bg-desk-bg text-slate-400 hover:text-slate-200"
                        }`}
                      >
                        {preset}
                      </button>
                    ))}
                  </div>
                  <input
                    type="text"
                    value={leadModel}
                    onChange={(e) => setLeadModel(e.target.value)}
                    placeholder={t("wizard.modelPlaceholder")}
                    className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-1.5 font-mono text-xs text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                  />
                </div>
              </div>
            </div>

            {/* 4. Project Prompt / Goal */}
            <div>
              <label className="mb-1.5 block text-xs font-medium text-slate-300">
                {t("projectWizard.promptLabel")}
              </label>
              <textarea
                rows={3}
                value={projectPrompt}
                onChange={(e) => setProjectPrompt(e.target.value)}
                placeholder={t("projectWizard.promptPlaceholder")}
                className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-xs leading-relaxed text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
              />
            </div>

            {/* 5. Shared Project Rules */}
            <div>
              <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2">
                <label className="block text-xs font-medium text-slate-300">
                  {t("projectWizard.rulesLabel")}
                </label>
                <span className="inline-flex items-center gap-1 rounded-md border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 font-mono text-[10px] text-emerald-300">
                  <FileCode2 className="h-3 w-3" />
                  {t("projectWizard.rulesSyncBadge")}
                </span>
              </div>
              <textarea
                rows={4}
                value={sharedRules}
                onChange={(e) => setSharedRules(e.target.value)}
                placeholder={t("projectWizard.rulesPlaceholder")}
                spellCheck={false}
                className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 font-mono text-xs leading-relaxed text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
              />
              <p className="mt-1 flex items-start gap-1.5 text-[11px] text-emerald-300/80">
                <ShieldCheck className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-400" />
                <span>{t("projectWizard.rulesHelp")}</span>
              </p>
            </div>

            {/* 6. Automation & Launch Toggles */}
            <div className="space-y-3 rounded-xl border border-desk-border bg-desk-bg/60 p-3.5">
              <div className="text-xs font-semibold text-slate-200">
                {t("projectWizard.automationSection")}
              </div>

              <label className="flex cursor-pointer items-start justify-between gap-3">
                <div>
                  <div className="flex items-center gap-1.5 text-xs font-medium text-slate-100">
                    <Sparkles className="h-3.5 w-3.5 text-indigo-400" />
                    {t("projectWizard.autoCreateLabel")}
                  </div>
                  <div className="mt-0.5 text-[11px] text-slate-400">
                    {autoCreateAgents
                      ? t("projectWizard.autoCreateDescOn")
                      : t("projectWizard.autoCreateDescOff")}
                  </div>
                </div>
                <input
                  type="checkbox"
                  checked={autoCreateAgents}
                  onChange={(e) => setAutoCreateAgents(e.target.checked)}
                  className="mt-1 h-4 w-4 rounded border-desk-border bg-desk-panel text-indigo-500 focus:ring-indigo-500"
                />
              </label>

              {!editingProject && (
                <div className="border-t border-desk-border/70 pt-3">
                  <label className="flex cursor-pointer items-start justify-between gap-3">
                    <div>
                      <div className="flex items-center gap-1.5 text-xs font-medium text-slate-100">
                        <Rocket className="h-3.5 w-3.5 text-emerald-400" />
                        {t("projectWizard.autoLaunchLabel")}
                      </div>
                      <div className="mt-0.5 text-[11px] text-slate-400">
                        {t("projectWizard.autoLaunchDesc")}
                      </div>
                    </div>
                    <input
                      type="checkbox"
                      checked={autoLaunch}
                      onChange={(e) => setAutoLaunch(e.target.checked)}
                      className="mt-1 h-4 w-4 rounded border-desk-border bg-desk-panel text-emerald-500 focus:ring-emerald-500"
                    />
                  </label>
                </div>
              )}
            </div>
          </div>

          {/* Pinned Error Banner above Footer */}
          {error && (
            <div className="flex items-center gap-2 border-t border-rose-500/40 bg-rose-500/10 px-5 py-2.5 text-xs text-rose-300">
              <AlertTriangle className="h-4 w-4 shrink-0" />
              <span className="break-words">{error}</span>
            </div>
          )}

          {/* Footer */}
          <div className="flex items-center justify-end gap-2 border-t border-desk-border bg-desk-panel/50 px-5 py-3">
            <button
              type="button"
              onClick={closeProjectWizard}
              className="rounded-lg border border-desk-border bg-desk-panel px-3.5 py-1.5 text-xs font-medium text-slate-300 transition hover:text-white"
            >
              {t("common.cancel")}
            </button>
            <button
              type="submit"
              disabled={submitting}
              className="flex items-center gap-1.5 rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-semibold text-white transition hover:bg-indigo-500 disabled:opacity-50"
            >
              {!editingProject && autoLaunch && <Rocket className="h-3.5 w-3.5" />}
              {editingProject
                ? t("projectWizard.saveButton")
                : autoLaunch
                  ? t("projectWizard.createAndLaunchButton")
                  : t("projectWizard.createButton")}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
