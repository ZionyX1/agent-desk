import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  Check,
  CheckCircle2,
  Folder,
  Layers,
  Plus,
  RefreshCw,
  Save,
  Search,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { TAURI_COMMANDS, type SharedProjectSkill } from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import { compactPath } from "@/lib/format";
import { invokeCommand } from "@/lib/tauri";

interface WorkspaceOption {
  workspacePath: string;
  label: string;
  isProject: boolean;
}

const CLI_DIR_SPECS = [
  { dir: ".claude/skills", labelKey: "sharedSkills.chipClaude" as const },
  { dir: ".gemini/skills", labelKey: "sharedSkills.chipGemini" as const },
  { dir: ".agents/skills", labelKey: "sharedSkills.chipAgents" as const },
] as const;

function slugPreviewFromName(raw: string): string {
  const s = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-_]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return s || "my-skill";
}

function normalizeWs(path: string): string {
  return path.trim().replace(/[\\/]+$/, "");
}

export const SharedSkillsPage: React.FC = () => {
  const {
    projects,
    agents,
    selectedProject,
    sharedSkillsWorkspacePath,
    closeSharedSkills,
    t,
  } = useAppStore();

  const workspaceOptions = useMemo<WorkspaceOption[]>(() => {
    const seen = new Set<string>();
    const list: WorkspaceOption[] = [];

    for (const p of projects) {
      const ws = normalizeWs(p.workspacePath);
      if (!ws || seen.has(ws)) continue;
      seen.add(ws);
      list.push({
        workspacePath: ws,
        label: `${p.name} — ${compactPath(ws, 42)}`,
        isProject: true,
      });
    }

    for (const a of agents) {
      const ws = normalizeWs(a.workspacePath);
      if (!ws || seen.has(ws)) continue;
      seen.add(ws);
      list.push({
        workspacePath: ws,
        label: `${a.name} — ${compactPath(ws, 42)}`,
        isProject: false,
      });
    }

    if (sharedSkillsWorkspacePath) {
      const ws = normalizeWs(sharedSkillsWorkspacePath);
      if (ws && !seen.has(ws)) {
        seen.add(ws);
        list.unshift({
          workspacePath: ws,
          label: compactPath(ws, 48),
          isProject: false,
        });
      }
    }

    return list;
  }, [agents, projects, sharedSkillsWorkspacePath]);

  const initialWorkspace = useMemo(() => {
    if (sharedSkillsWorkspacePath) return normalizeWs(sharedSkillsWorkspacePath);
    if (selectedProject?.workspacePath) {
      return normalizeWs(selectedProject.workspacePath);
    }
    return workspaceOptions[0]?.workspacePath ?? "";
  }, [selectedProject, sharedSkillsWorkspacePath, workspaceOptions]);

  const [workspacePath, setWorkspacePath] = useState(initialWorkspace);
  const [skills, setSkills] = useState<SharedProjectSkill[]>([]);
  const [loading, setLoading] = useState(false);
  const [syncingAll, setSyncingAll] = useState(false);
  const [saving, setSaving] = useState(false);
  const [deletingSlug, setDeletingSlug] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const loadReqIdRef = useRef(0);
  const savingRef = useRef(false);
  const syncingAllRef = useRef(false);

  const [selectedSlug, setSelectedSlug] = useState<string | null>(null);
  const [creatingNew, setCreatingNew] = useState(false);
  const [nameDraft, setNameDraft] = useState("");
  const [descDraft, setDescDraft] = useState("");
  const [bodyDraft, setBodyDraft] = useState("");

  // Sync when explicitly opened for a specific project workspace
  useEffect(() => {
    if (sharedSkillsWorkspacePath) {
      setWorkspacePath(normalizeWs(sharedSkillsWorkspacePath));
    }
  }, [sharedSkillsWorkspacePath]);

  // Fallback to first available workspace only if none is currently selected
  useEffect(() => {
    if (!workspacePath && initialWorkspace) {
      setWorkspacePath(initialWorkspace);
    }
  }, [initialWorkspace, workspacePath]);

  const loadSkills = useCallback(async (ws: string) => {
    const reqId = ++loadReqIdRef.current;
    if (!ws) {
      setSkills([]);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const list = await invokeCommand(TAURI_COMMANDS.LIST_SHARED_SKILLS, {
        workspacePath: ws,
      });
      if (reqId !== loadReqIdRef.current) return;
      setSkills(list);
    } catch (err) {
      if (reqId === loadReqIdRef.current) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (reqId === loadReqIdRef.current) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    setSelectedSlug(null);
    setCreatingNew(false);
    setNotice(null);
    void loadSkills(workspacePath);
  }, [workspacePath, loadSkills]);

  const unsyncedCount = useMemo(
    () => skills.filter((s) => !s.allClisSynced).length,
    [skills],
  );

  const filteredSkills = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return skills;
    return skills.filter(
      (sk) =>
        sk.name.toLowerCase().includes(q) ||
        sk.slug.toLowerCase().includes(q) ||
        sk.description.toLowerCase().includes(q),
    );
  }, [searchQuery, skills]);

  const selectedSkill = useMemo(
    () => skills.find((s) => s.slug === selectedSlug) ?? null,
    [selectedSlug, skills],
  );

  const handleSelectSkill = (skill: SharedProjectSkill) => {
    setCreatingNew(false);
    setSelectedSlug(skill.slug);
    setNameDraft(skill.name);
    setDescDraft(skill.description);
    setBodyDraft(skill.content);
    setError(null);
    setNotice(null);
  };

  const handleStartNew = () => {
    setSelectedSlug(null);
    setCreatingNew(true);
    setNameDraft("");
    setDescDraft("");
    setBodyDraft(
      "# Skill Instructions\n\nDescribe the standards, workflow, or checklist every CLI in this workspace should follow.\n",
    );
    setError(null);
    setNotice(null);
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (savingRef.current || !workspacePath) return;
    if (!nameDraft.trim()) {
      setError(t("sharedSkills.validation.nameRequired"));
      return;
    }
    savingRef.current = true;
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const saved = await invokeCommand(TAURI_COMMANDS.SAVE_SHARED_SKILL, {
        input: {
          workspacePath,
          slug: creatingNew ? null : selectedSlug,
          name: nameDraft.trim(),
          description: descDraft.trim(),
          content: bodyDraft,
        },
      });
      setCreatingNew(false);
      setSelectedSlug(saved.slug);
      setNameDraft(saved.name);
      setDescDraft(saved.description);
      setBodyDraft(saved.content);
      setNotice(t("sharedSkills.savedNotice"));
      await loadSkills(workspacePath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  };

  const handleDelete = async (skill: SharedProjectSkill) => {
    if (!workspacePath || deletingSlug === skill.slug) return;
    if (
      !window.confirm(t("sharedSkills.confirmDelete", { name: skill.name }))
    ) {
      return;
    }
    setDeletingSlug(skill.slug);
    setError(null);
    setNotice(null);
    try {
      await invokeCommand(TAURI_COMMANDS.DELETE_SHARED_SKILL, {
        workspacePath,
        slug: skill.slug,
      });
      if (selectedSlug === skill.slug) {
        setSelectedSlug(null);
        setCreatingNew(false);
        setNameDraft("");
        setDescDraft("");
        setBodyDraft("");
      }
      await loadSkills(workspacePath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingSlug(null);
    }
  };

  const handleSyncAll = async () => {
    if (syncingAllRef.current || !workspacePath) return;
    syncingAllRef.current = true;
    setSyncingAll(true);
    setError(null);
    setNotice(null);
    try {
      const synced = await invokeCommand(TAURI_COMMANDS.SYNC_ALL_SHARED_SKILLS, {
        workspacePath,
      });
      setSkills(synced);
      setNotice(t("sharedSkills.syncedAllSuccess"));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      syncingAllRef.current = false;
      setSyncingAll(false);
    }
  };

  return (
    <main className="flex min-w-0 flex-1 flex-col overflow-hidden bg-desk-bg">
      {/* Top Bar */}
      <header className="flex flex-wrap items-center justify-between gap-3 border-b border-desk-border bg-desk-surface/80 px-5 py-3">
        <div className="flex items-center gap-3 min-w-0">
          <button
            type="button"
            onClick={closeSharedSkills}
            className="flex items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-2.5 py-1.5 text-xs font-medium text-slate-300 transition hover:border-indigo-500/50 hover:text-white"
          >
            <ArrowLeft className="h-3.5 w-3.5" />
            <span>{t("sharedSkills.backToChat")}</span>
          </button>

          <div className="flex items-center gap-2 min-w-0">
            <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-cyan-500/15 text-cyan-300 ring-1 ring-cyan-500/35">
              <Layers className="h-4 w-4" />
            </div>
            <div className="min-w-0">
              <h1 className="truncate text-sm font-semibold text-slate-100">
                {t("sharedSkills.title")}
              </h1>
              <p className="truncate text-[11px] text-slate-400">
                {t("sharedSkills.subtitle")}
              </p>
            </div>
          </div>
        </div>

        {/* Workspace / Project Selector */}
        <div className="flex flex-wrap items-center gap-2">
          <div className="flex items-center gap-1.5">
            <Folder className="h-3.5 w-3.5 text-slate-400" />
            <label className="text-[11px] font-medium text-slate-400">
              {t("sharedSkills.workspaceLabel")}:
            </label>
            <select
              value={workspacePath}
              onChange={(e) => setWorkspacePath(e.target.value)}
              disabled={workspaceOptions.length === 0}
              className="max-w-xs rounded-lg border border-desk-border bg-desk-bg px-2.5 py-1.5 text-xs text-slate-100 focus:border-indigo-500 focus:outline-none disabled:opacity-50"
            >
              {workspaceOptions.length === 0 ? (
                <option value="">{t("common.none")}</option>
              ) : (
                workspaceOptions.map((opt) => (
                  <option key={opt.workspacePath} value={opt.workspacePath}>
                    {opt.label}
                  </option>
                ))
              )}
            </select>
          </div>

          <button
            type="button"
            onClick={() => void loadSkills(workspacePath)}
            disabled={!workspacePath || loading}
            title={t("common.refresh")}
            className="rounded-lg border border-desk-border bg-desk-panel p-1.5 text-slate-400 transition hover:border-indigo-500/50 hover:text-white disabled:opacity-40"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
          </button>
        </div>
      </header>

      {/* Main Content */}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden p-5 gap-4">
        {/* Cross-CLI Auto-Sync Explanation Banner */}
        <div className="flex shrink-0 items-start gap-2.5 rounded-xl border border-emerald-500/30 bg-emerald-500/[0.07] px-4 py-3 text-xs text-emerald-200/95">
          <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-400" />
          <div className="min-w-0">
            <div className="font-semibold text-emerald-200">
              {t("sharedSkills.syncBannerTitle")}
            </div>
            <p className="mt-0.5 text-[11px] leading-relaxed text-emerald-200/80">
              {t("sharedSkills.syncBannerBody")}
            </p>
          </div>
        </div>

        {/* Status / Error Notifications */}
        {error && (
          <div className="flex shrink-0 items-center gap-2 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            <span>{error}</span>
          </div>
        )}
        {notice && (
          <div className="flex shrink-0 items-center gap-2 rounded-lg border border-emerald-500/40 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-200">
            <CheckCircle2 className="h-4 w-4 shrink-0 text-emerald-400" />
            <span>{notice}</span>
          </div>
        )}

        {!workspacePath ? (
          <div className="flex flex-1 items-center justify-center rounded-2xl border border-dashed border-desk-border bg-desk-surface/40 p-8 text-center text-xs text-slate-400">
            {t("sharedSkills.noWorkspaces")}
          </div>
        ) : (
          <div className="grid min-h-0 flex-1 grid-cols-1 gap-4 lg:grid-cols-12">
            {/* Left Column: Skills List + Filter + Sync All */}
            <section className="flex min-h-0 flex-col rounded-2xl border border-desk-border bg-desk-surface/70 p-3.5 lg:col-span-5">
              <div className="flex flex-wrap items-center gap-2">
                <div className="relative min-w-0 flex-1">
                  <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-slate-500" />
                  <input
                    type="text"
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    placeholder={t("sharedSkills.searchPlaceholder")}
                    className="w-full rounded-lg border border-desk-border bg-desk-bg py-1.5 pl-8 pr-2.5 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                  />
                </div>

                <button
                  type="button"
                  onClick={handleStartNew}
                  className="flex shrink-0 items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-semibold text-white transition hover:bg-indigo-500"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t("sharedSkills.newSkill")}
                </button>
              </div>

              {/* Sync All Button when any skill is not synced across all 3 dirs */}
              {unsyncedCount > 0 && (
                <button
                  type="button"
                  disabled={syncingAll}
                  onClick={() => void handleSyncAll()}
                  className="mt-2.5 flex w-full items-center justify-center gap-1.5 rounded-lg border border-amber-500/45 bg-amber-500/15 px-3 py-2 text-xs font-semibold text-amber-200 transition hover:bg-amber-500/25 disabled:opacity-50"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${syncingAll ? "animate-spin" : ""}`}
                  />
                  {syncingAll
                    ? t("sharedSkills.syncingAll")
                    : t("sharedSkills.syncAllButton", { count: unsyncedCount })}
                </button>
              )}

              {/* List */}
              <div className="mt-3 min-h-0 flex-1 space-y-2 overflow-y-auto pr-0.5">
                {loading ? (
                  <div className="py-10 text-center text-xs text-slate-500">
                    {t("common.loading")}
                  </div>
                ) : skills.length === 0 ? (
                  <div className="rounded-xl border border-dashed border-desk-border bg-desk-bg/40 py-10 px-4 text-center text-xs text-slate-500">
                    {t("sharedSkills.emptyList")}
                  </div>
                ) : filteredSkills.length === 0 ? (
                  <div className="py-10 text-center text-xs text-slate-500">
                    {t("sharedSkills.noMatches")}
                  </div>
                ) : (
                  filteredSkills.map((sk) => {
                    const active = !creatingNew && selectedSlug === sk.slug;
                    return (
                      <div
                        key={sk.slug}
                        role="button"
                        tabIndex={0}
                        onClick={() => handleSelectSkill(sk)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            handleSelectSkill(sk);
                          }
                        }}
                        className={`group rounded-xl border p-3 transition cursor-pointer ${
                          active
                            ? "border-indigo-500/60 bg-indigo-600/15 ring-1 ring-indigo-500/30"
                            : "border-desk-border bg-desk-bg/70 hover:border-slate-600 hover:bg-desk-panel/60"
                        }`}
                      >
                        <div className="flex items-start justify-between gap-2">
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-xs font-semibold text-slate-100">
                              {sk.name}
                            </div>
                            <div className="truncate font-mono text-[10px] text-slate-500">
                              {sk.slug}/SKILL.md
                            </div>
                          </div>
                          <button
                            type="button"
                            disabled={deletingSlug === sk.slug}
                            title={t("sharedSkills.deleteButton")}
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleDelete(sk);
                            }}
                            className="rounded p-1 text-slate-500 opacity-0 transition group-hover:opacity-100 hover:bg-rose-500/15 hover:text-rose-300 disabled:opacity-40"
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        </div>

                        {sk.description && (
                          <p className="mt-1.5 line-clamp-2 text-[11px] text-slate-400">
                            {sk.description}
                          </p>
                        )}

                        {/* Per-CLI Sync Chips */}
                        <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
                          {CLI_DIR_SPECS.map((spec) => {
                            const present = sk.syncedDirs.includes(spec.dir);
                            return (
                              <span
                                key={spec.dir}
                                title={spec.dir}
                                className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[10px] font-medium ${
                                  present
                                    ? "border-emerald-500/35 bg-emerald-500/12 text-emerald-300"
                                    : "border-amber-500/35 bg-amber-500/10 text-amber-300/80"
                                }`}
                              >
                                {t(spec.labelKey)}
                                {present ? (
                                  <Check className="h-2.5 w-2.5" />
                                ) : (
                                  <span className="text-[9px]">•</span>
                                )}
                              </span>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })
                )}
              </div>
            </section>

            {/* Right Column: Create / Edit Form */}
            <section className="flex min-h-0 flex-col rounded-2xl border border-desk-border bg-desk-surface/70 p-4 lg:col-span-7">
              {creatingNew || selectedSkill ? (
                <form
                  onSubmit={(e) => void handleSave(e)}
                  className="flex min-h-0 flex-1 flex-col gap-3"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2 border-b border-desk-border pb-3">
                    <div>
                      <h2 className="text-sm font-semibold text-slate-100">
                        {creatingNew
                          ? t("sharedSkills.editorTitleNew")
                          : t("sharedSkills.editorTitleEdit")}
                      </h2>
                      <div className="mt-0.5 font-mono text-[11px] text-slate-500">
                        {t("sharedSkills.slugPreview", {
                          slug: creatingNew
                            ? slugPreviewFromName(nameDraft)
                            : (selectedSkill?.slug ?? ""),
                        })}
                      </div>
                    </div>

                    {selectedSkill && (
                      <span
                        className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-[10px] font-medium ${
                          selectedSkill.allClisSynced
                            ? "border-emerald-500/35 bg-emerald-500/10 text-emerald-300"
                            : "border-amber-500/35 bg-amber-500/10 text-amber-300"
                        }`}
                      >
                        {selectedSkill.allClisSynced
                          ? t("sharedSkills.allSyncedBadge")
                          : t("sharedSkills.needsSyncBadge")}
                      </span>
                    )}
                  </div>

                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <div>
                      <label className="mb-1 block text-xs font-medium text-slate-300">
                        {t("sharedSkills.nameLabel")}
                      </label>
                      <input
                        type="text"
                        value={nameDraft}
                        onChange={(e) => setNameDraft(e.target.value)}
                        placeholder={t("sharedSkills.namePlaceholder")}
                        className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                      />
                    </div>

                    <div>
                      <label className="mb-1 block text-xs font-medium text-slate-300">
                        {t("sharedSkills.descLabel")}
                      </label>
                      <input
                        type="text"
                        value={descDraft}
                        onChange={(e) => setDescDraft(e.target.value)}
                        placeholder={t("sharedSkills.descPlaceholder")}
                        className="w-full rounded-lg border border-desk-border bg-desk-bg px-3 py-2 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                      />
                    </div>
                  </div>

                  <div className="flex min-h-0 flex-1 flex-col">
                    <label className="mb-1 block text-xs font-medium text-slate-300">
                      {t("sharedSkills.bodyLabel")}
                    </label>
                    <textarea
                      value={bodyDraft}
                      onChange={(e) => setBodyDraft(e.target.value)}
                      placeholder={t("sharedSkills.bodyPlaceholder")}
                      spellCheck={false}
                      className="min-h-[220px] flex-1 resize-none rounded-xl border border-desk-border bg-desk-bg p-3 font-mono text-xs leading-relaxed text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                    />
                  </div>

                  <div className="flex items-center justify-between gap-2 border-t border-desk-border pt-3">
                    {selectedSkill && !creatingNew ? (
                      <button
                        type="button"
                        disabled={deletingSlug === selectedSkill.slug}
                        onClick={() => void handleDelete(selectedSkill)}
                        className="flex items-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/15 px-3 py-1.5 text-xs font-semibold text-rose-200 transition hover:bg-rose-500/25 disabled:opacity-50"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                        {t("sharedSkills.deleteButton")}
                      </button>
                    ) : (
                      <div />
                    )}

                    <button
                      type="submit"
                      disabled={saving || !nameDraft.trim()}
                      className="flex items-center gap-1.5 rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-semibold text-white transition hover:bg-indigo-500 disabled:opacity-45"
                    >
                      <Save className="h-3.5 w-3.5" />
                      {saving
                        ? t("sharedSkills.saving")
                        : t("sharedSkills.saveAndSync")}
                    </button>
                  </div>
                </form>
              ) : (
                <div className="flex flex-1 flex-col items-center justify-center gap-3 text-center">
                  <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-cyan-500/15 text-cyan-300 ring-1 ring-cyan-500/35">
                    <Layers className="h-6 w-6" />
                  </div>
                  <p className="max-w-sm text-xs leading-relaxed text-slate-400">
                    {t("sharedSkills.selectPrompt")}
                  </p>
                  <button
                    type="button"
                    onClick={handleStartNew}
                    className="flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3.5 py-2 text-xs font-semibold text-white transition hover:bg-indigo-500"
                  >
                    <Plus className="h-3.5 w-3.5" />
                    {t("sharedSkills.newSkill")}
                  </button>
                </div>
              )}
            </section>
          </div>
        )}
      </div>
    </main>
  );
};
