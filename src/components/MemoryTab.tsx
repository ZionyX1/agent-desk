import React, { useEffect, useRef, useState } from "react";
import { AlertTriangle, Check, FileCode2, RefreshCw, Save } from "lucide-react";
import { useAppStore } from "@/lib/store";
import {
  compactPath,
  getBackendShortLabel,
  getMemoryFileNameForBackend,
} from "@/lib/format";

export const MemoryTab: React.FC = () => {
  const {
    selectedAgent,
    memoryByAgent,
    loadAgentMemory,
    saveAgentMemory,
    t,
  } = useAppStore();

  const [draft, setDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [justSaved, setJustSaved] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const savingRef = useRef(false);

  const memoryRecord = selectedAgent ? memoryByAgent[selectedAgent.id] : null;
  const savedContent = memoryRecord?.content ?? "";
  const isDirty = draft !== savedContent;

  useEffect(() => {
    if (!selectedAgent) return;
    if (!memoryByAgent[selectedAgent.id]) {
      void loadAgentMemory(selectedAgent.id);
    }
  }, [selectedAgent, memoryByAgent, loadAgentMemory]);

  useEffect(() => {
    setDraft(savedContent);
    setSaveError(null);
  }, [selectedAgent?.id, savedContent]);

  if (!selectedAgent) {
    return (
      <div className="flex h-full items-center justify-center p-6 text-center text-xs text-slate-500">
        {t("memory.noAgent")}
      </div>
    );
  }

  const fileName =
    memoryRecord?.fileName ?? getMemoryFileNameForBackend(selectedAgent.backend);
  const absPath = memoryRecord?.absolutePath ?? selectedAgent.memoryFilePath;

  const handleSave = async () => {
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    setSaveError(null);
    setJustSaved(false);
    try {
      const saved = await saveAgentMemory(selectedAgent.id, draft);
      if (saved) {
        setJustSaved(true);
        setTimeout(() => setJustSaved(false), 1800);
      } else {
        setSaveError(t("memory.saveFailed"));
      }
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
      e.preventDefault();
      if (isDirty && !saving && !savingRef.current) void handleSave();
    }
  };

  return (
    <div className="flex h-full flex-col">
      {/* Header */}
      <div className="border-b border-desk-border p-3 space-y-2">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 min-w-0">
            <FileCode2 className="h-4 w-4 shrink-0 text-indigo-400" />
            <span className="truncate font-mono text-xs font-semibold text-slate-100">
              {fileName}
            </span>
            {isDirty && (
              <span
                title={t("memory.unsaved")}
                className="h-2 w-2 shrink-0 rounded-full bg-amber-400"
              />
            )}
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => void loadAgentMemory(selectedAgent.id)}
              title={t("common.refresh")}
              className="rounded-lg border border-desk-border bg-desk-panel p-1.5 text-slate-400 transition hover:text-white"
            >
              <RefreshCw className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              disabled={!isDirty || saving}
              onClick={() => void handleSave()}
              title={t("memory.saveShortcut")}
              className="flex items-center gap-1 rounded-lg bg-indigo-600 px-2.5 py-1 text-xs font-medium text-white transition hover:bg-indigo-500 disabled:opacity-40"
            >
              {justSaved ? (
                <>
                  <Check className="h-3.5 w-3.5 text-emerald-300" />
                  <span>{t("common.saved")}</span>
                </>
              ) : (
                <>
                  <Save className="h-3.5 w-3.5" />
                  <span>{t("common.save")}</span>
                </>
              )}
            </button>
          </div>
        </div>

        <div className="text-[11px] text-slate-400">
          <div>
            {t("memory.fileNote", {
              backend: getBackendShortLabel(selectedAgent.backend),
            })}
          </div>
          <div
            title={absPath}
            className="mt-0.5 truncate font-mono text-[10px] text-slate-500"
          >
            {compactPath(absPath, 42)}
          </div>
        </div>

        {memoryRecord && !memoryRecord.exists && (
          <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-amber-200/90">
            {t("memory.notCreatedYet")}
          </div>
        )}

        {saveError && (
          <div className="flex items-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-300">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
            <span>{saveError}</span>
          </div>
        )}
      </div>

      {/* Markdown Editor */}
      <div className="flex-1 p-3">
        <textarea
          value={draft}
          onChange={(e) => {
            setDraft(e.target.value);
            if (saveError) setSaveError(null);
          }}
          onKeyDown={handleKeyDown}
          placeholder={t("memory.placeholder")}
          spellCheck={false}
          className="h-full w-full resize-none rounded-xl border border-desk-border bg-desk-bg p-3 font-mono text-xs leading-relaxed text-slate-200 placeholder-slate-600 focus:border-indigo-500 focus:outline-none"
        />
      </div>

      {/* Footer Indicator */}
      <div className="flex items-center justify-between border-t border-desk-border px-3 py-1.5 text-[10px] text-slate-500">
        <span>
          {isDirty
            ? t("memory.unsaved")
            : justSaved
              ? t("memory.savedSuccess")
              : t("memory.saveShortcut")}
        </span>
        <span className="font-mono">{draft.length} chars</span>
      </div>
    </div>
  );
};
