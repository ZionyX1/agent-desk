import React, { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  FileCode2,
  FolderOpen,
  Lock,
  ShieldAlert,
  X,
} from "lucide-react";
import type { AgentToolConfig, BackendKind } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import {
  AVATAR_PRESETS,
  encodeAvatar,
  getMemoryFileNameForBackend,
  parseAvatar,
} from "@/lib/format";
import { pickWorkspaceDirectory } from "@/lib/tauri";

const FALLBACK_MODELS: Record<BackendKind, string[]> = {
  claude_code: ["default", "sonnet", "opus", "haiku"],
  agy: [
    "gemini-4-neon-high",
    "gemini-4-neon-medium",
    "gemini-4-carbon-high",
    "claude-sonnet-5-5-medium",
  ],
  gemini_cli: ["gemini-2.5-pro", "gemini-2.5-flash"],
  api_key: ["claude-sonnet-4-5", "gemini-2.5-pro"],
};

const BACKEND_OPTIONS: BackendKind[] = [
  "claude_code",
  "agy",
  "gemini_cli",
  "api_key",
];

export const AgentWizardModal: React.FC = () => {
  const {
    wizardOpen,
    editingAgent,
    settings,
    closeAgentWizard,
    createAgent,
    updateAgent,
    listBackendModels,
    openSettings,
    t,
  } = useAppStore();

  const [name, setName] = useState("");
  const [avatarEmoji, setAvatarEmoji] = useState("⚡");
  const [avatarColorIdx, setAvatarColorIdx] = useState(0);
  const [rolePrompt, setRolePrompt] = useState("");
  const [backend, setBackend] = useState<BackendKind>("claude_code");
  const [model, setModel] = useState("default");
  const [modelPresets, setModelPresets] = useState<string[]>(
    FALLBACK_MODELS.claude_code,
  );
  const [loadingModels, setLoadingModels] = useState(false);
  const [workspacePath, setWorkspacePath] = useState("");

  const [allowFilesRead, setAllowFilesRead] = useState(true);
  const [allowFilesWrite, setAllowFilesWrite] = useState(true);
  const [allowShell, setAllowShell] = useState(false);
  const [allowWeb, setAllowWeb] = useState(false);
  const [allowMcp, setAllowMcp] = useState(false);

  const [autoApproveReadonly, setAutoApproveReadonly] = useState(true);
  const [autonomousMode, setAutonomousMode] = useState(false);

  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);

  useEffect(() => {
    if (!wizardOpen) return;
    setError(null);
    if (editingAgent) {
      const parsed = parseAvatar(editingAgent.avatar);
      setName(editingAgent.name);
      setAvatarEmoji(parsed.emoji);
      setAvatarColorIdx(parsed.colorIdx);
      setRolePrompt(editingAgent.rolePrompt);
      setBackend(editingAgent.backend);
      setModel(editingAgent.model || "default");
      setWorkspacePath(editingAgent.workspacePath);
      setAllowFilesRead(editingAgent.toolConfig.allowFilesRead);
      setAllowFilesWrite(editingAgent.toolConfig.allowFilesWrite);
      setAllowShell(editingAgent.toolConfig.allowShell);
      setAllowWeb(editingAgent.toolConfig.allowWeb);
      setAllowMcp(editingAgent.toolConfig.allowMcp);
      setAutoApproveReadonly(editingAgent.autoApproveReadonly);
      setAutonomousMode(editingAgent.autonomousMode);
    } else {
      setName("");
      setAvatarEmoji("⚡");
      setAvatarColorIdx(0);
      setRolePrompt(
        "You are a focused personal workspace assistant. Keep all modifications clean, minimal, and inside the project workspace.",
      );
      setBackend("claude_code");
      setModel("default");
      setWorkspacePath("");
      setAllowFilesRead(true);
      setAllowFilesWrite(true);
      setAllowShell(false);
      setAllowWeb(false);
      setAllowMcp(false);
      setAutoApproveReadonly(true);
      setAutonomousMode(false);
    }
  }, [wizardOpen, editingAgent]);

  // Fetch available models whenever wizard opens or backend changes
  useEffect(() => {
    if (!wizardOpen) return;
    let cancelled = false;
    setLoadingModels(true);

    void listBackendModels(backend).then((models) => {
      if (cancelled) return;
      const list =
        models.length > 0 ? models.slice(0, 8) : FALLBACK_MODELS[backend];
      setModelPresets(list);
      setLoadingModels(false);
    });

    return () => {
      cancelled = true;
    };
  }, [wizardOpen, backend, listBackendModels]);

  if (!wizardOpen) return null;

  const handleSelectBackend = (nextBackend: BackendKind) => {
    if (nextBackend === backend) return;
    setBackend(nextBackend);
    if (!editingAgent) {
      if (nextBackend === "agy") setModel("gemini-4-neon-high");
      else if (nextBackend === "gemini_cli") setModel("gemini-2.5-pro");
      else if (nextBackend === "api_key") setModel("claude-sonnet-4-5");
      else setModel("default");
    }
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
      setError(t("wizard.validation.nameRequired"));
      return;
    }
    if (!trimmedWs) {
      setError(t("wizard.validation.workspaceRequired"));
      return;
    }

    const toolConfig: AgentToolConfig = {
      allowFilesRead,
      allowFilesWrite,
      allowShell,
      allowWeb,
      allowMcp,
      // Keep allowedTools empty so CLI never bypasses host permission checks & Compliance Path Guard.
      allowedTools: [],
      disallowedTools: [],
    };

    submittingRef.current = true;
    setSubmitting(true);
    setError(null);
    try {
      const encodedAvatar = encodeAvatar(avatarEmoji, avatarColorIdx);
      if (editingAgent) {
        await updateAgent({
          id: editingAgent.id,
          name: trimmedName,
          avatar: encodedAvatar,
          rolePrompt: rolePrompt.trim(),
          backend,
          model: model.trim() || "default",
          workspacePath: trimmedWs,
          toolConfig,
          autoApproveReadonly,
          autonomousMode,
        });
      } else {
        await createAgent({
          name: trimmedName,
          avatar: encodedAvatar,
          rolePrompt: rolePrompt.trim(),
          backend,
          model: model.trim() || "default",
          workspacePath: trimmedWs,
          toolConfig,
          autoApproveReadonly,
          autonomousMode,
        });
      }
      closeAgentWizard();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  const memoryFileName = getMemoryFileNameForBackend(backend);

  const toolItems: Array<{
    key: string;
    label: string;
    desc: string;
    checked: boolean;
    onChange: (v: boolean) => void;
  }> = [
    {
      key: "filesRead",
      label: t("wizard.tool.filesRead"),
      desc: t("wizard.tool.filesReadDesc"),
      checked: allowFilesRead,
      onChange: setAllowFilesRead,
    },
    {
      key: "filesWrite",
      label: t("wizard.tool.filesWrite"),
      desc: t("wizard.tool.filesWriteDesc"),
      checked: allowFilesWrite,
      onChange: setAllowFilesWrite,
    },
    {
      key: "shell",
      label: t("wizard.tool.shell"),
      desc: t("wizard.tool.shellDesc"),
      checked: allowShell,
      onChange: setAllowShell,
    },
    {
      key: "web",
      label: t("wizard.tool.web"),
      desc: t("wizard.tool.webDesc"),
      checked: allowWeb,
      onChange: setAllowWeb,
    },
    {
      key: "mcp",
      label: t("wizard.tool.mcp"),
      desc: t("wizard.tool.mcpDesc"),
      checked: allowMcp,
      onChange: setAllowMcp,
    },
  ];

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={closeAgentWizard}
    >
      <div
        className="flex max-h-[90vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-4">
          <div>
            <h2 className="text-base font-semibold text-slate-100">
              {editingAgent ? t("wizard.editTitle") : t("wizard.createTitle")}
            </h2>
            <p className="mt-0.5 text-xs text-slate-400">{t("wizard.subtitle")}</p>
          </div>
          <button
            type="button"
            onClick={closeAgentWizard}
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
          <div className="flex-1 overflow-y-auto px-5 py-4 space-y-5">
            {/* Name + Avatar */}
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
              <div className="sm:col-span-2">
                <label className="mb-1.5 block text-xs font-medium text-slate-300">
                  {t("wizard.nameLabel")}
                </label>
                <input
                  type="text"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder={t("wizard.namePlaceholder")}
                  className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-sm text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                />
              </div>

              <div>
                <label className="mb-1.5 block text-xs font-medium text-slate-300">
                  {t("wizard.avatarLabel")}
                </label>
                <div className="flex flex-wrap gap-1.5">
                  {AVATAR_PRESETS.map((preset, idx) => {
                    const selected =
                      preset.emoji === avatarEmoji && idx === avatarColorIdx;
                    return (
                      <button
                        key={preset.emoji}
                        type="button"
                        onClick={() => {
                          setAvatarEmoji(preset.emoji);
                          setAvatarColorIdx(idx);
                        }}
                        className={`flex h-8 w-8 items-center justify-center rounded-lg text-sm ring-1 transition ${
                          preset.bgClass
                        } ${
                          selected
                            ? "ring-2 ring-indigo-400 scale-105"
                            : `${preset.ringClass} opacity-75 hover:opacity-100`
                        }`}
                      >
                        {preset.emoji}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>

            {/* Backend Selector */}
            <div>
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <label className="block text-xs font-medium text-slate-300">
                  {t("wizard.backendLabel")}
                </label>
                <span className="inline-flex items-center gap-1 rounded-md border border-desk-border bg-desk-bg px-2 py-0.5 font-mono text-[10px] text-slate-300">
                  <FileCode2 className="h-3 w-3 text-indigo-400" />
                  {t("wizard.memoryFileNote", { file: memoryFileName })}
                </span>
              </div>
              <div className="grid grid-cols-2 gap-2">
                {BACKEND_OPTIONS.map((kind) => {
                  const isApiKeyLocked =
                    kind === "api_key" && !settings.apiKeyAdapterEnabled;
                  const isSelected = backend === kind;
                  const label = t(`backend.${kind}`);
                  return (
                    <div
                      key={kind}
                      role="button"
                      tabIndex={isApiKeyLocked ? -1 : 0}
                      onClick={() => !isApiKeyLocked && handleSelectBackend(kind)}
                      onKeyDown={(e) => {
                        if (
                          !isApiKeyLocked &&
                          (e.key === "Enter" || e.key === " ")
                        ) {
                          e.preventDefault();
                          handleSelectBackend(kind);
                        }
                      }}
                      className={`flex flex-col items-start rounded-lg border p-2.5 text-left transition ${
                        isApiKeyLocked
                          ? "border-desk-border/60 bg-desk-bg/40 opacity-75"
                          : isSelected
                            ? "cursor-pointer border-indigo-500 bg-indigo-500/10"
                            : "cursor-pointer border-desk-border bg-desk-bg hover:border-slate-600"
                      }`}
                    >
                      <div className="flex w-full items-center justify-between gap-2">
                        <span className="text-xs font-semibold text-slate-100">
                          {label}
                        </span>
                        {isApiKeyLocked ? (
                          <span className="inline-flex items-center gap-1 rounded bg-desk-panel px-1.5 py-0.5 text-[10px] text-slate-400">
                            <Lock className="h-2.5 w-2.5" />
                            {t("backend.optional")}
                          </span>
                        ) : (
                          <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-300">
                            {t("backend.activeInM1")}
                          </span>
                        )}
                      </div>
                      {isApiKeyLocked && (
                        <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[10px] text-slate-500">
                          <span>{t("backend.apiKeyDisabledHint")}</span>
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              closeAgentWizard();
                              openSettings("apiKeys");
                            }}
                            className="font-medium text-indigo-400 hover:text-indigo-300 underline"
                          >
                            {t("backend.openApiKeySettings")}
                          </button>
                        </div>
                      )}
                      {kind === "gemini_cli" && (
                        <span className="mt-1 text-[10px] text-slate-500">
                          {t("backend.geminiKeyHint")}
                        </span>
                      )}
                    </div>
                  );
                })}
              </div>
              {editingAgent && backend !== editingAgent.backend && (
                <p className="mt-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-[11px] leading-relaxed text-amber-200">
                  {t("switchBackend.editWarning")}
                </p>
              )}
            </div>

            {/* Model + Workspace Folder */}
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div>
                <div className="mb-1.5 flex items-center justify-between">
                  <label className="block text-xs font-medium text-slate-300">
                    {t("wizard.modelLabel")}
                  </label>
                  {loadingModels && (
                    <span className="text-[10px] text-indigo-300">
                      {t("wizard.loadingModels")}
                    </span>
                  )}
                </div>
                <div className="mb-1.5 flex flex-wrap gap-1.5">
                  {modelPresets.slice(0, 6).map((preset) => (
                    <button
                      key={preset}
                      type="button"
                      onClick={() => setModel(preset)}
                      className={`rounded-md border px-2 py-0.5 font-mono text-[10px] font-medium transition ${
                        model === preset
                          ? "border-indigo-500 bg-indigo-500/15 text-indigo-200"
                          : "border-desk-border bg-desk-bg text-slate-400 hover:text-slate-200"
                      }`}
                    >
                      {preset}
                    </button>
                  ))}
                </div>
                <input
                  type="text"
                  value={model}
                  onChange={(e) => setModel(e.target.value)}
                  placeholder={t("wizard.modelPlaceholder")}
                  className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-1.5 font-mono text-xs text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                />
                <p className="mt-1 text-[11px] text-slate-500">
                  {t("wizard.modelHelp")}
                </p>
              </div>

              <div>
                <label className="mb-1.5 block text-xs font-medium text-slate-300">
                  {t("wizard.workspaceLabel")}
                </label>
                <div className="flex gap-1.5">
                  <input
                    type="text"
                    value={workspacePath}
                    onChange={(e) => setWorkspacePath(e.target.value)}
                    placeholder={t("wizard.workspacePlaceholder")}
                    className="min-w-0 flex-1 rounded-lg border border-desk-border bg-desk-bg px-3 py-2 font-mono text-xs text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                  />
                  <button
                    type="button"
                    onClick={() => void handleBrowse()}
                    className="flex shrink-0 items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-3 py-2 text-xs font-medium text-slate-200 transition hover:border-indigo-500/50 hover:text-white"
                  >
                    <FolderOpen className="h-3.5 w-3.5" />
                    {t("common.browse")}
                  </button>
                </div>
                <p className="mt-1 text-[11px] text-slate-500">
                  {t("wizard.workspaceHelp")}
                </p>
              </div>
            </div>

            {/* Role Prompt */}
            <div>
              <label className="mb-1.5 block text-xs font-medium text-slate-300">
                {t("wizard.rolePromptLabel")}
              </label>
              <textarea
                rows={3}
                value={rolePrompt}
                onChange={(e) => setRolePrompt(e.target.value)}
                placeholder={t("wizard.rolePromptPlaceholder")}
                className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-xs text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
              />
            </div>

            {/* Tool Toggles */}
            <div>
              <label className="mb-2 block text-xs font-medium text-slate-300">
                {t("wizard.toolsLabel")}
              </label>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                {toolItems.map((item) => (
                  <label
                    key={item.key}
                    className="flex items-start gap-2.5 rounded-lg border border-desk-border bg-desk-bg/60 p-2.5 cursor-pointer hover:border-slate-600"
                  >
                    <input
                      type="checkbox"
                      checked={item.checked}
                      onChange={(e) => item.onChange(e.target.checked)}
                      className="mt-0.5 h-3.5 w-3.5 rounded border-desk-border bg-desk-panel text-indigo-500 focus:ring-indigo-500"
                    />
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-slate-200">
                        {item.label}
                      </div>
                      <div className="text-[11px] text-slate-500">{item.desc}</div>
                    </div>
                  </label>
                ))}
              </div>
            </div>

            {/* Permissions & Autonomous Mode */}
            <div className="space-y-2.5 rounded-xl border border-desk-border bg-desk-bg/60 p-3.5">
              <div className="text-xs font-semibold text-slate-200">
                {t("wizard.approvalsSection")}
              </div>

              <label className="flex items-start justify-between gap-3 cursor-pointer">
                <div>
                  <div className="text-xs font-medium text-slate-200">
                    {t("wizard.autoApproveReadonly")}
                  </div>
                  <div className="text-[11px] text-slate-500">
                    {t("wizard.autoApproveReadonlyDesc")}
                  </div>
                </div>
                <input
                  type="checkbox"
                  checked={autoApproveReadonly}
                  onChange={(e) => setAutoApproveReadonly(e.target.checked)}
                  className="mt-1 h-4 w-4 rounded border-desk-border bg-desk-panel text-indigo-500 focus:ring-indigo-500"
                />
              </label>

              <div className="border-t border-desk-border/70 pt-2.5">
                <label className="flex items-start justify-between gap-3 cursor-pointer">
                  <div>
                    <div className="flex items-center gap-1.5 text-xs font-medium text-amber-200">
                      <ShieldAlert className="h-3.5 w-3.5 text-amber-400" />
                      {t("wizard.autonomousMode")}
                    </div>
                    <div className="text-[11px] text-slate-400">
                      {t("wizard.autonomousModeDesc")}
                    </div>
                  </div>
                  <input
                    type="checkbox"
                    checked={autonomousMode}
                    onChange={(e) => setAutonomousMode(e.target.checked)}
                    className="mt-1 h-4 w-4 rounded border-amber-500/50 bg-desk-panel text-amber-500 focus:ring-amber-500"
                  />
                </label>

                {autonomousMode && (
                  <div className="mt-2.5 rounded-lg border border-amber-500/35 bg-amber-500/10 p-2.5 text-[11px] text-amber-200/90">
                    <div className="font-semibold text-amber-300">
                      {t("wizard.autonomousWarningTitle")}
                    </div>
                    <p className="mt-0.5 leading-relaxed">
                      {t("wizard.autonomousWarningBody")}
                    </p>
                  </div>
                )}
              </div>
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
              onClick={closeAgentWizard}
              className="rounded-lg border border-desk-border bg-desk-panel px-3.5 py-1.5 text-xs font-medium text-slate-300 transition hover:text-white"
            >
              {t("common.cancel")}
            </button>
            <button
              type="submit"
              disabled={submitting}
              className="rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-semibold text-white transition hover:bg-indigo-500 disabled:opacity-50"
            >
              {editingAgent ? t("wizard.saveButton") : t("wizard.createButton")}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
