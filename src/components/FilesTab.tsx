import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  Check,
  ChevronRight,
  Copy,
  File,
  Folder,
  Lock,
  RefreshCw,
  ShieldCheck,
} from "lucide-react";
import {
  TAURI_COMMANDS,
  type WorkspaceFileContent,
  type WorkspaceFileEntry,
} from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import { invokeCommand } from "@/lib/tauri";
import { formatBytes } from "@/lib/format";
import { copyTextSafe } from "@/lib/errors";

export const FilesTab: React.FC = () => {
  const { selectedAgent, t } = useAppStore();

  const [currentDir, setCurrentDir] = useState<string>("");
  const [entries, setEntries] = useState<WorkspaceFileEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [preview, setPreview] = useState<WorkspaceFileContent | null>(null);
  const [copied, setCopied] = useState(false);
  const requestIdRef = useRef(0);

  const loadDir = useCallback(
    async (agentId: string, relDir: string) => {
      const reqId = ++requestIdRef.current;
      setLoading(true);
      setError(null);
      try {
        const list = await invokeCommand(TAURI_COMMANDS.LIST_WORKSPACE_FILES, {
          agentId,
          relativeDir: relDir || null,
        });
        if (reqId !== requestIdRef.current) return;
        const sorted = [...list].sort((a, b) => {
          if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
          return a.name.localeCompare(b.name);
        });
        setEntries(sorted);
      } catch (err) {
        if (reqId === requestIdRef.current) {
          setError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        if (reqId === requestIdRef.current) {
          setLoading(false);
        }
      }
    },
    [],
  );

  useEffect(() => {
    requestIdRef.current += 1;
    setCurrentDir("");
    setPreview(null);
    setEntries([]);
    setError(null);
    if (selectedAgent) {
      void loadDir(selectedAgent.id, "");
    }
  }, [selectedAgent?.id, loadDir]);

  if (!selectedAgent) {
    return (
      <div className="flex h-full items-center justify-center p-6 text-center text-xs text-slate-500">
        {t("files.noAgent")}
      </div>
    );
  }

  const handleEntryClick = async (entry: WorkspaceFileEntry) => {
    if (entry.isBlocked) return;
    if (entry.isDir) {
      setPreview(null);
      setCurrentDir(entry.path);
      await loadDir(selectedAgent.id, entry.path);
      return;
    }
    const reqId = ++requestIdRef.current;
    setLoading(true);
    setError(null);
    try {
      const content = await invokeCommand(TAURI_COMMANDS.READ_WORKSPACE_FILE, {
        agentId: selectedAgent.id,
        relativePath: entry.path,
      });
      if (reqId !== requestIdRef.current) return;
      setPreview(content);
    } catch (err) {
      if (reqId === requestIdRef.current) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (reqId === requestIdRef.current) {
        setLoading(false);
      }
    }
  };

  const navigateToSegment = async (idx: number) => {
    setPreview(null);
    if (idx < 0) {
      setCurrentDir("");
      await loadDir(selectedAgent.id, "");
      return;
    }
    const segs = currentDir.split("/").filter(Boolean);
    const nextDir = segs.slice(0, idx + 1).join("/");
    setCurrentDir(nextDir);
    await loadDir(selectedAgent.id, nextDir);
  };

  const handleCopyPreview = async () => {
    if (!preview) return;
    const ok = await copyTextSafe(preview.content);
    if (ok) {
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    }
  };

  const segments = currentDir ? currentDir.split("/").filter(Boolean) : [];

  return (
    <div className="flex h-full flex-col">
      {/* Workspace-Only Boundary Notice */}
      <div className="border-b border-desk-border bg-emerald-500/[0.06] px-3 py-2 text-[11px] text-emerald-300/90 flex items-start gap-2">
        <ShieldCheck className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-400" />
        <span>{t("files.boundaryNotice")}</span>
      </div>

      {/* Breadcrumb Bar */}
      <div className="flex items-center justify-between gap-2 border-b border-desk-border px-3 py-2 text-xs">
        <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto font-mono text-[11px]">
          <button
            type="button"
            onClick={() => void navigateToSegment(-1)}
            className="shrink-0 text-indigo-300 hover:underline"
          >
            {t("files.root")}
          </button>
          {segments.map((seg, idx) => (
            <React.Fragment key={`${seg}-${idx}`}>
              <ChevronRight className="h-3 w-3 shrink-0 text-slate-600" />
              <button
                type="button"
                onClick={() => void navigateToSegment(idx)}
                className="shrink-0 text-slate-300 hover:text-white hover:underline"
              >
                {seg}
              </button>
            </React.Fragment>
          ))}
        </div>

        <button
          type="button"
          onClick={() => void loadDir(selectedAgent.id, currentDir)}
          title={t("common.refresh")}
          className="shrink-0 rounded p-1 text-slate-400 hover:bg-desk-panel hover:text-white"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
        </button>
      </div>

      {error && (
        <div className="mx-3 mt-2 rounded-lg border border-rose-500/40 bg-rose-500/10 px-2.5 py-2 text-[11px] text-rose-300">
          {error}
        </div>
      )}

      {/* Content Area: Preview OR File List */}
      <div className="flex-1 overflow-y-auto p-3">
        {preview ? (
          <div className="flex h-full flex-col">
            <div className="mb-2 flex items-center justify-between gap-2">
              <button
                type="button"
                onClick={() => setPreview(null)}
                className="flex items-center gap-1 text-xs text-indigo-300 hover:text-indigo-200"
              >
                <ArrowLeft className="h-3.5 w-3.5" />
                {t("files.backToList")}
              </button>

              <button
                type="button"
                onClick={() => void handleCopyPreview()}
                className="flex items-center gap-1 rounded border border-desk-border bg-desk-panel px-2 py-0.5 text-[11px] text-slate-300 hover:text-white"
              >
                {copied ? (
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

            <div className="mb-1.5 flex items-center justify-between font-mono text-[11px] text-slate-400">
              <span className="truncate">{preview.path}</span>
              <span className="shrink-0">{formatBytes(preview.sizeBytes)}</span>
            </div>

            {preview.truncated && (
              <div className="mb-2 rounded border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[10px] text-amber-300">
                {t("files.truncatedNotice")}
              </div>
            )}

            <pre className="flex-1 overflow-auto rounded-xl border border-desk-border bg-[#090b10] p-3 font-mono text-[11px] leading-relaxed text-slate-200">
              {preview.content}
            </pre>
          </div>
        ) : entries.length === 0 ? (
          <div className="mt-8 text-center text-xs text-slate-500">
            {loading ? t("common.loading") : t("files.emptyDir")}
          </div>
        ) : (
          <ul className="space-y-1">
            {entries.map((entry) => (
              <li key={entry.path}>
                <button
                  type="button"
                  disabled={entry.isBlocked}
                  onClick={() => void handleEntryClick(entry)}
                  title={entry.isBlocked ? t("files.blockedHint") : entry.path}
                  className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition ${
                    entry.isBlocked
                      ? "cursor-not-allowed bg-rose-500/5 text-slate-500 opacity-75"
                      : "text-slate-200 hover:bg-desk-panel"
                  }`}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    {entry.isBlocked ? (
                      <Lock className="h-3.5 w-3.5 shrink-0 text-rose-400" />
                    ) : entry.isDir ? (
                      <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-400" />
                    ) : (
                      <File className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                    )}
                    <span className="truncate font-mono text-[11px]">
                      {entry.name}
                    </span>
                  </div>

                  {entry.isBlocked ? (
                    <span className="shrink-0 rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-medium text-rose-300">
                      {t("files.blockedBadge")}
                    </span>
                  ) : !entry.isDir ? (
                    <span className="shrink-0 font-mono text-[10px] text-slate-500">
                      {formatBytes(entry.sizeBytes)}
                    </span>
                  ) : (
                    <ChevronRight className="h-3.5 w-3.5 shrink-0 text-slate-600" />
                  )}
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
};
