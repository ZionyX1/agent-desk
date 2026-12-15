import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  FileCode2,
  Plus,
  RefreshCw,
  Save,
  Server,
  ShieldCheck,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import {
  TAURI_COMMANDS,
  type BackendKind,
  type McpServerEntry,
  type SkillEntry,
} from "@/types/ipc";
import { useAppStore } from "@/lib/store";
import { invokeCommand } from "@/lib/tauri";
import { getBackendShortLabel } from "@/lib/format";

export const SkillsMcpModal: React.FC = () => {
  const { skillsMcpOpen, setSkillsMcpOpen, agents, selectedAgentId, t } =
    useAppStore();

  const [tab, setTab] = useState<"mcp" | "skills">("mcp");

  // MCP State
  const [mcpBackend, setMcpBackend] = useState<BackendKind>("claude_code");
  const [mcpServers, setMcpServers] = useState<McpServerEntry[]>([]);
  const [mcpLoading, setMcpLoading] = useState(false);
  const [mcpError, setMcpError] = useState<string | null>(null);
  const [newServerName, setNewServerName] = useState("");
  const [newTransport, setNewTransport] = useState("stdio");
  // Claude Code only. "user" makes the server visible from every task worktree.
  const [newScope, setNewScope] = useState<"local" | "user" | "project">("user");
  const [newCommandOrUrl, setNewCommandOrUrl] = useState("");
  const [newArgs, setNewArgs] = useState("");
  const [addingServer, setAddingServer] = useState(false);
  const [busyServerKey, setBusyServerKey] = useState<string | null>(null);

  // Skills State
  const [skillAgentId, setSkillAgentId] = useState<string>("");
  const [skills, setSkills] = useState<SkillEntry[]>([]);
  const [skillsLoading, setSkillsLoading] = useState(false);
  const [skillsError, setSkillsError] = useState<string | null>(null);
  const [selectedSkill, setSelectedSkill] = useState<SkillEntry | null>(null);
  const [creatingNewSkill, setCreatingNewSkill] = useState(false);
  const [skillNameDraft, setSkillNameDraft] = useState("");
  const [skillContentDraft, setSkillContentDraft] = useState("");
  const [savingSkill, setSavingSkill] = useState(false);
  const [deletingSkillPath, setDeletingSkillPath] = useState<string | null>(null);

  const wasOpenRef = useRef(false);
  const agentsRef = useRef(agents);
  agentsRef.current = agents;
  const mcpReqIdRef = useRef(0);
  const skillsReqIdRef = useRef(0);
  const skillReadReqIdRef = useRef(0);
  const addingServerRef = useRef(false);
  const savingSkillRef = useRef(false);

  const loadMcp = useCallback(async (backend: BackendKind) => {
    const reqId = ++mcpReqIdRef.current;
    setMcpLoading(true);
    setMcpError(null);
    try {
      const list = await invokeCommand(TAURI_COMMANDS.LIST_MCP_SERVERS, {
        backend,
        workspacePath: null,
      });
      if (reqId !== mcpReqIdRef.current) return;
      setMcpServers(list);
    } catch (err) {
      if (reqId === mcpReqIdRef.current) {
        setMcpError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (reqId === mcpReqIdRef.current) {
        setMcpLoading(false);
      }
    }
  }, []);

  const loadSkills = useCallback(async (agentId: string) => {
    if (!agentId) return;
    const reqId = ++skillsReqIdRef.current;
    setSkillsLoading(true);
    setSkillsError(null);
    try {
      const list = await invokeCommand(TAURI_COMMANDS.LIST_WORKSPACE_SKILLS, {
        agentId,
      });
      if (reqId !== skillsReqIdRef.current) return;
      setSkills(list);
    } catch (err) {
      if (reqId === skillsReqIdRef.current) {
        setSkillsError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (reqId === skillsReqIdRef.current) {
        setSkillsLoading(false);
      }
    }
  }, []);

  // Initialize selected agent ONLY when modal opens (false -> true) so AGENT_STATUS updates never wipe selection/drafts
  useEffect(() => {
    if (skillsMcpOpen && !wasOpenRef.current) {
      const defaultAgent = selectedAgentId ?? agentsRef.current[0]?.id ?? "";
      setSkillAgentId(defaultAgent);
      setSelectedSkill(null);
      setCreatingNewSkill(false);
      setMcpError(null);
      setSkillsError(null);
      if (defaultAgent) {
        void loadSkills(defaultAgent);
      }
    }
    wasOpenRef.current = skillsMcpOpen;
  }, [skillsMcpOpen, selectedAgentId, loadSkills]);

  // Load MCP servers when modal is open or mcpBackend changes (single source of truth, no duplicate call)
  useEffect(() => {
    if (!skillsMcpOpen) return;
    void loadMcp(mcpBackend);
  }, [skillsMcpOpen, mcpBackend, loadMcp]);

  if (!skillsMcpOpen) return null;

  const handleAddServer = async (e: React.FormEvent) => {
    e.preventDefault();
    if (addingServerRef.current) return;
    if (!newServerName.trim() || !newCommandOrUrl.trim()) return;
    addingServerRef.current = true;
    setAddingServer(true);
    setMcpError(null);
    try {
      const parsedArgs = newArgs
        .trim()
        .split(/\s+/)
        .filter(Boolean);
      await invokeCommand(TAURI_COMMANDS.ADD_MCP_SERVER, {
        input: {
          backend: mcpBackend,
          name: newServerName.trim(),
          transport: newTransport,
          commandOrUrl: newCommandOrUrl.trim(),
          args: parsedArgs,
          workspacePath: null,
          scope: mcpBackend === "claude_code" ? newScope : null,
        },
      });
      setNewServerName("");
      setNewCommandOrUrl("");
      setNewArgs("");
      await loadMcp(mcpBackend);
    } catch (err) {
      setMcpError(err instanceof Error ? err.message : String(err));
    } finally {
      addingServerRef.current = false;
      setAddingServer(false);
    }
  };

  const handleRemoveServer = async (name: string) => {
    const key = `${mcpBackend}:${name}`;
    if (busyServerKey === key) return;
    setBusyServerKey(key);
    setMcpError(null);
    try {
      await invokeCommand(TAURI_COMMANDS.REMOVE_MCP_SERVER, {
        backend: mcpBackend,
        name,
        workspacePath: null,
      });
      await loadMcp(mcpBackend);
    } catch (err) {
      setMcpError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyServerKey(null);
    }
  };

  const handleToggleServer = async (entry: McpServerEntry) => {
    const key = `${entry.backend}:${entry.name}`;
    if (busyServerKey === key) return;
    setBusyServerKey(key);
    setMcpError(null);
    try {
      await invokeCommand(TAURI_COMMANDS.TOGGLE_MCP_SERVER, {
        backend: entry.backend,
        name: entry.name,
        enabled: !entry.enabled,
      });
      await loadMcp(mcpBackend);
    } catch (err) {
      setMcpError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyServerKey(null);
    }
  };

  const handleSelectSkill = async (entry: SkillEntry) => {
    const reqId = ++skillReadReqIdRef.current;
    setCreatingNewSkill(false);
    setSelectedSkill(entry);
    setSkillNameDraft(entry.name);
    setSkillsError(null);
    try {
      const content = await invokeCommand(TAURI_COMMANDS.READ_WORKSPACE_SKILL, {
        agentId: skillAgentId,
        relativePath: entry.relativePath,
      });
      if (reqId !== skillReadReqIdRef.current) return;
      setSkillContentDraft(content);
    } catch (err) {
      if (reqId === skillReadReqIdRef.current) {
        setSkillsError(err instanceof Error ? err.message : String(err));
      }
    }
  };

  const handleStartNewSkill = () => {
    setSelectedSkill(null);
    setCreatingNewSkill(true);
    setSkillNameDraft("");
    setSkillContentDraft(
      "---\nname: new-skill\ndescription: Workspace skill instructions\n---\n\n# Instructions\n",
    );
  };

  const handleSaveSkill = async () => {
    if (savingSkillRef.current) return;
    if (!skillAgentId || !skillNameDraft.trim()) return;
    savingSkillRef.current = true;
    setSavingSkill(true);
    setSkillsError(null);
    try {
      const saved = await invokeCommand(TAURI_COMMANDS.SAVE_WORKSPACE_SKILL, {
        input: {
          agentId: skillAgentId,
          name: skillNameDraft.trim(),
          content: skillContentDraft,
          backendDir: selectedSkill?.backendDir ?? null,
        },
      });
      setCreatingNewSkill(false);
      setSelectedSkill(saved);
      await loadSkills(skillAgentId);
    } catch (err) {
      setSkillsError(err instanceof Error ? err.message : String(err));
    } finally {
      savingSkillRef.current = false;
      setSavingSkill(false);
    }
  };

  const handleDeleteSkill = async (entry: SkillEntry) => {
    if (deletingSkillPath === entry.relativePath) return;
    setDeletingSkillPath(entry.relativePath);
    setSkillsError(null);
    try {
      await invokeCommand(TAURI_COMMANDS.DELETE_WORKSPACE_SKILL, {
        agentId: skillAgentId,
        relativePath: entry.relativePath,
      });
      if (selectedSkill?.relativePath === entry.relativePath) {
        setSelectedSkill(null);
        setSkillContentDraft("");
      }
      await loadSkills(skillAgentId);
    } catch (err) {
      setSkillsError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingSkillPath(null);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={() => setSkillsMcpOpen(false)}
    >
      <div
        className="flex max-h-[88vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-4">
          <div className="flex items-start gap-2.5">
            <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-indigo-500/15 text-indigo-300 ring-1 ring-indigo-500/35">
              <Sparkles className="h-4 w-4" />
            </div>
            <div>
              <h2 className="text-base font-semibold text-slate-100">
                {t("skillsMcp.title")}
              </h2>
              <p className="mt-0.5 text-xs text-slate-400">
                {t("skillsMcp.subtitle")}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={() => setSkillsMcpOpen(false)}
            className="rounded-lg p-1.5 text-slate-400 hover:bg-desk-panel hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Tabs */}
        <div className="flex border-b border-desk-border bg-desk-bg/50 px-5 pt-2 gap-1">
          <button
            type="button"
            onClick={() => setTab("mcp")}
            className={`flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
              tab === "mcp"
                ? "border-indigo-500 text-indigo-200"
                : "border-transparent text-slate-400 hover:text-slate-200"
            }`}
          >
            <Server className="h-3.5 w-3.5" />
            {t("skillsMcp.tabMcp")}
          </button>
          <button
            type="button"
            onClick={() => setTab("skills")}
            className={`flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
              tab === "skills"
                ? "border-indigo-500 text-indigo-200"
                : "border-transparent text-slate-400 hover:text-slate-200"
            }`}
          >
            <FileCode2 className="h-3.5 w-3.5" />
            {t("skillsMcp.tabSkills")}
          </button>
        </div>

        {/* Body */}
        <div className="flex-1 overflow-y-auto p-5">
          {tab === "mcp" ? (
            <div className="space-y-4">
              <div className="flex items-start gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/[0.06] px-3 py-2 text-[11px] text-emerald-300/90">
                <ShieldCheck className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-400" />
                <span>{t("skillsMcp.cliNotice")}</span>
              </div>

              {/* CLI Selector */}
              <div className="flex items-center justify-between gap-2">
                <div className="flex gap-1.5">
                  {(["claude_code", "agy"] as const).map((bk) => (
                    <button
                      key={bk}
                      type="button"
                      onClick={() => {
                        setMcpBackend(bk);
                      }}
                      className={`rounded-lg border px-3 py-1.5 text-xs font-medium transition ${
                        mcpBackend === bk
                          ? "border-indigo-500 bg-indigo-500/15 text-indigo-200"
                          : "border-desk-border bg-desk-bg text-slate-400 hover:text-slate-200"
                      }`}
                    >
                      {getBackendShortLabel(bk)}
                    </button>
                  ))}
                </div>

                <button
                  type="button"
                  onClick={() => void loadMcp(mcpBackend)}
                  className="rounded-lg border border-desk-border bg-desk-panel p-1.5 text-slate-400 hover:text-white"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${mcpLoading ? "animate-spin" : ""}`}
                  />
                </button>
              </div>

              {mcpError && (
                <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
                  {mcpError}
                </div>
              )}

              {/* Server List */}
              {mcpServers.length === 0 ? (
                <div className="rounded-xl border border-dashed border-desk-border bg-desk-bg/40 p-6 text-center text-xs text-slate-500">
                  {t("skillsMcp.noServers", {
                    backend: getBackendShortLabel(mcpBackend),
                  })}
                </div>
              ) : (
                <ul className="space-y-2">
                  {mcpServers.map((srv) => (
                    <li
                      key={`${srv.backend}-${srv.name}`}
                      className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-desk-border bg-desk-bg/70 px-3.5 py-2.5 text-xs"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-2">
                          <span className="font-mono font-semibold text-slate-100">
                            {srv.name}
                          </span>
                          <span className="rounded bg-desk-panel px-1.5 py-0.5 font-mono text-[10px] text-indigo-300 border border-desk-border">
                            {srv.transport}
                          </span>
                          {srv.status && (
                            <span className="text-[10px] text-slate-400">
                              {srv.status}
                            </span>
                          )}
                        </div>
                        <div className="mt-1 truncate font-mono text-[11px] text-slate-400">
                          {srv.commandOrUrl}{" "}
                          {srv.args.length > 0 ? srv.args.join(" ") : ""}
                        </div>
                      </div>

                      <div className="flex shrink-0 items-center gap-1.5">
                        {mcpBackend === "agy" ? (
                          <button
                            type="button"
                            disabled={busyServerKey === `${srv.backend}:${srv.name}`}
                            onClick={() => void handleToggleServer(srv)}
                            className={`rounded-md px-2 py-1 text-[10px] font-semibold disabled:opacity-45 ${
                              srv.enabled
                                ? "bg-emerald-500/15 text-emerald-300 border border-emerald-500/35"
                                : "bg-desk-panel text-slate-400 border border-desk-border"
                            }`}
                          >
                            {srv.enabled
                              ? t("common.enabled")
                              : t("common.disabled")}
                          </button>
                        ) : (
                          <span
                            title={t("skillsMcp.toggleUnsupported")}
                            className="rounded-md bg-desk-panel px-2 py-1 text-[10px] text-slate-500"
                          >
                            {t("common.enabled")}
                          </span>
                        )}

                        <button
                          type="button"
                          disabled={busyServerKey === `${mcpBackend}:${srv.name}`}
                          onClick={() => void handleRemoveServer(srv.name)}
                          className="rounded-lg p-1.5 text-slate-400 hover:bg-rose-500/15 hover:text-rose-300 disabled:opacity-45"
                          title={t("skillsMcp.removeServer")}
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </li>
                  ))}
                </ul>
              )}

              {/* Add Server Form */}
              <form
                onSubmit={(e) => void handleAddServer(e)}
                className="rounded-xl border border-desk-border bg-desk-bg/60 p-4 space-y-3"
              >
                <div className="text-xs font-semibold text-slate-200">
                  {t("skillsMcp.addServer")} ({getBackendShortLabel(mcpBackend)})
                </div>

                <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                  <div>
                    <label className="mb-1 block text-[11px] text-slate-400">
                      {t("skillsMcp.serverName")}
                    </label>
                    <input
                      type="text"
                      value={newServerName}
                      onChange={(e) => setNewServerName(e.target.value)}
                      placeholder={t("skillsMcp.serverNamePlaceholder")}
                      className="w-full rounded-lg border border-desk-border bg-desk-surface px-2.5 py-1.5 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                    />
                  </div>

                  <div>
                    <label className="mb-1 block text-[11px] text-slate-400">
                      {t("skillsMcp.transport")}
                    </label>
                    <select
                      value={newTransport}
                      onChange={(e) => setNewTransport(e.target.value)}
                      className="w-full rounded-lg border border-desk-border bg-desk-surface px-2.5 py-1.5 text-xs text-slate-100 focus:border-indigo-500 focus:outline-none"
                    >
                      <option value="stdio">stdio</option>
                      <option value="http">http</option>
                      <option value="sse">sse</option>
                    </select>
                  </div>

                  {mcpBackend === "claude_code" && (
                    <div>
                      <label className="mb-1 block text-[11px] text-slate-400">
                        {t("skillsMcp.scope")}
                      </label>
                      <select
                        value={newScope}
                        onChange={(e) => setNewScope(e.target.value as "local" | "user" | "project")}
                        title={t("skillsMcp.scopeHint")}
                        className="w-full rounded-lg border border-desk-border bg-desk-surface px-2.5 py-1.5 text-xs text-slate-100 focus:border-indigo-500 focus:outline-none"
                      >
                        <option value="user">user</option>
                        <option value="local">local</option>
                        <option value="project">project</option>
                      </select>
                    </div>
                  )}

                  <div>
                    <label className="mb-1 block text-[11px] text-slate-400">
                      {t("skillsMcp.commandOrUrl")}
                    </label>
                    <input
                      type="text"
                      value={newCommandOrUrl}
                      onChange={(e) => setNewCommandOrUrl(e.target.value)}
                      placeholder={t("skillsMcp.commandOrUrlPlaceholder")}
                      className="w-full rounded-lg border border-desk-border bg-desk-surface px-2.5 py-1.5 font-mono text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                    />
                  </div>
                </div>

                <div className="flex flex-wrap items-end gap-2">
                  <div className="flex-1 min-w-[200px]">
                    <label className="mb-1 block text-[11px] text-slate-400">
                      {t("skillsMcp.argsLabel")}
                    </label>
                    <input
                      type="text"
                      value={newArgs}
                      onChange={(e) => setNewArgs(e.target.value)}
                      placeholder={t("skillsMcp.argsPlaceholder")}
                      className="w-full rounded-lg border border-desk-border bg-desk-surface px-2.5 py-1.5 font-mono text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                    />
                  </div>

                  <button
                    type="submit"
                    disabled={
                      addingServer ||
                      !newServerName.trim() ||
                      !newCommandOrUrl.trim()
                    }
                    className="flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-45"
                  >
                    <Plus className="h-3.5 w-3.5" />
                    {t("skillsMcp.addServer")}
                  </button>
                </div>
              </form>
            </div>
          ) : (
            /* WORKSPACE SKILLS TAB */
            <div className="space-y-4">
              <div className="flex items-start gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/[0.06] px-3 py-2 text-[11px] text-emerald-300/90">
                <ShieldCheck className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-400" />
                <span>{t("skillsMcp.skillsBoundaryNote")}</span>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2">
                <select
                  value={skillAgentId}
                  onChange={(e) => {
                    setSkillAgentId(e.target.value);
                    setSelectedSkill(null);
                    setCreatingNewSkill(false);
                    void loadSkills(e.target.value);
                  }}
                  className="rounded-lg border border-desk-border bg-desk-bg px-3 py-1.5 text-xs text-slate-100 focus:border-indigo-500 focus:outline-none"
                >
                  {agents.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name} ({getBackendShortLabel(a.backend)})
                    </option>
                  ))}
                </select>

                <button
                  type="button"
                  disabled={!skillAgentId}
                  onClick={handleStartNewSkill}
                  className="flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-40"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t("skillsMcp.newSkill")}
                </button>
              </div>

              {skillsError && (
                <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
                  {skillsError}
                </div>
              )}

              <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
                {/* Skills List */}
                <div className="rounded-xl border border-desk-border bg-desk-bg/60 p-2.5 space-y-1 max-h-80 overflow-y-auto">
                  {skillsLoading ? (
                    <div className="py-6 text-center text-xs text-slate-500">
                      {t("common.loading")}
                    </div>
                  ) : skills.length === 0 ? (
                    <div className="py-6 text-center text-xs text-slate-500">
                      {t("skillsMcp.noSkills")}
                    </div>
                  ) : (
                    skills.map((sk) => {
                      const active =
                        !creatingNewSkill &&
                        selectedSkill?.relativePath === sk.relativePath;
                      return (
                        <div
                          key={sk.relativePath}
                          className={`group flex items-center justify-between gap-1 rounded-lg px-2.5 py-2 text-xs cursor-pointer ${
                            active
                              ? "bg-indigo-600/20 text-indigo-100"
                              : "text-slate-300 hover:bg-desk-panel"
                          }`}
                          onClick={() => void handleSelectSkill(sk)}
                        >
                          <div className="min-w-0 flex-1">
                            <div className="truncate font-mono font-medium">
                              {sk.name}
                            </div>
                            {sk.description && (
                              <div className="truncate text-[10px] text-slate-500">
                                {sk.description}
                              </div>
                            )}
                          </div>
                          <button
                            type="button"
                            disabled={deletingSkillPath === sk.relativePath}
                            title={t("skillsMcp.deleteSkill")}
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleDeleteSkill(sk);
                            }}
                            className="rounded p-1 text-slate-500 opacity-0 group-hover:opacity-100 hover:text-rose-300 disabled:opacity-40"
                          >
                            <Trash2 className="h-3 w-3" />
                          </button>
                        </div>
                      );
                    })
                  )}
                </div>

                {/* Skill Editor */}
                <div className="sm:col-span-2 rounded-xl border border-desk-border bg-desk-bg/60 p-3 space-y-2.5">
                  {selectedSkill || creatingNewSkill ? (
                    <>
                      <div>
                        <label className="mb-1 block text-[11px] text-slate-400">
                          {t("skillsMcp.skillName")}
                        </label>
                        <input
                          type="text"
                          value={skillNameDraft}
                          disabled={!creatingNewSkill}
                          onChange={(e) => setSkillNameDraft(e.target.value)}
                          placeholder={t("skillsMcp.skillNamePlaceholder")}
                          className="w-full rounded-lg border border-desk-border bg-desk-surface px-2.5 py-1.5 font-mono text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none disabled:opacity-70"
                        />
                      </div>

                      <div>
                        <label className="mb-1 block text-[11px] text-slate-400">
                          {t("skillsMcp.skillContent")}
                        </label>
                        <textarea
                          rows={10}
                          value={skillContentDraft}
                          onChange={(e) => setSkillContentDraft(e.target.value)}
                          placeholder={t("skillsMcp.skillContentPlaceholder")}
                          spellCheck={false}
                          className="w-full resize-none rounded-lg border border-desk-border bg-desk-surface p-2.5 font-mono text-xs text-slate-200 focus:border-indigo-500 focus:outline-none"
                        />
                      </div>

                      <div className="flex justify-end">
                        <button
                          type="button"
                          disabled={savingSkill || !skillNameDraft.trim()}
                          onClick={() => void handleSaveSkill()}
                          className="flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-45"
                        >
                          <Save className="h-3.5 w-3.5" />
                          {t("skillsMcp.saveSkill")}
                        </button>
                      </div>
                    </>
                  ) : (
                    <div className="flex h-64 items-center justify-center text-center text-xs text-slate-500">
                      {t("skillsMcp.selectSkillHint")}
                    </div>
                  )}
                </div>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
