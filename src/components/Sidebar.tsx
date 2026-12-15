import React, { useState } from "react";
import {
  CalendarClock,
  FolderKanban,
  GitBranch,
  GitFork,
  Hash,
  Inbox,
  Layers,
  MessageSquare,
  Pencil,
  Plus,
  Search,
  Settings,
  ShieldCheck,
  Sparkles,
  Trash2,
} from "lucide-react";
import { useAppStore } from "@/lib/store";
import {
  getAvatarStyle,
  getBackendBadgeClass,
  formatAgentModel,
  getBackendShortLabel,
  getStatusDotClass,
} from "@/lib/format";
import type { Channel, Project } from "@/types/ipc";
import { BrandMark } from "./BrandMark";
import {
  DeleteConfirmModal,
  type DeleteConfirmTarget,
} from "./DeleteConfirmModal";

export const Sidebar: React.FC = () => {
  const {
    projects,
    selectedProjectId,
    agents,
    selectedAgentId,
    channels,
    selectedChannelId,
    threads,
    selectedThreadId,
    schedules,
    unreadInboxCount,
    settings,
    sharedSkillsOpen,
    selectProject,
    selectAgent,
    selectChannel,
    selectThread,
    deleteAgent,
    createThread,
    forkThread,
    deleteThread,
    openCreateProjectWizard,
    openEditProjectWizard,
    openSharedSkills,
    openCreateAgentWizard,
    openEditAgentWizard,
    openCreateChannelModal,
    openEditChannelModal,
    openSettings,
    setCommandPaletteOpen,
    setInboxOpen,
    setSchedulesOpen,
    setDispatchOpen,
    setSkillsMcpOpen,
    toggleLocale,
    t,
  } = useAppStore();

  const [deleteTarget, setDeleteTarget] = useState<DeleteConfirmTarget | null>(
    null,
  );

  const agentThreads = threads.filter(
    (th) => th.kind === "direct" && th.agentId === selectedAgentId,
  );

  const handleDeleteProject = (e: React.MouseEvent, project: Project) => {
    e.stopPropagation();
    setDeleteTarget({ kind: "project", project });
  };

  const handleDeleteAgent = (e: React.MouseEvent, id: string, name: string) => {
    e.stopPropagation();
    if (window.confirm(t("sidebar.confirmDeleteAgent", { name }))) {
      void deleteAgent(id);
    }
  };

  const handleDeleteChannel = (e: React.MouseEvent, channel: Channel) => {
    e.stopPropagation();
    setDeleteTarget({ kind: "channel", channel });
  };

  const handleDeleteThread = (e: React.MouseEvent, id: string, title: string) => {
    e.stopPropagation();
    if (window.confirm(t("sidebar.confirmDeleteThread", { title }))) {
      void deleteThread(id);
    }
  };

  return (
    <aside className="flex h-full w-64 shrink-0 flex-col border-r border-desk-border bg-desk-surface select-none">
      {/* Top Header: Brand + EN/TH Toggle + Command Palette */}
      <div className="flex items-center justify-between border-b border-desk-border px-3 py-2.5">
        <div className="flex items-center gap-2 min-w-0">
          <BrandMark className="h-6 w-6 shrink-0" />
          <span className="truncate text-sm font-semibold tracking-tight text-slate-100">
            {t("app.name")}
          </span>
        </div>

        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => void toggleLocale()}
            title={t("app.language.switchTooltip")}
            className="flex items-center rounded-md border border-desk-border bg-desk-panel px-1.5 py-1 text-[11px] font-medium text-slate-300 transition hover:border-indigo-500/50 hover:text-white"
          >
            <span
              className={
                settings.locale === "en"
                  ? "text-indigo-300 font-semibold"
                  : "text-slate-500"
              }
            >
              EN
            </span>
            <span className="mx-1 text-slate-600">/</span>
            <span
              className={
                settings.locale === "th"
                  ? "text-indigo-300 font-semibold"
                  : "text-slate-500"
              }
            >
              TH
            </span>
          </button>

          <button
            type="button"
            onClick={() => setCommandPaletteOpen(true)}
            title={`${t("sidebar.commandPalette")} (⌘K / Ctrl+K)`}
            className="flex items-center gap-1 rounded-md border border-desk-border bg-desk-panel px-1.5 py-1 text-[11px] text-slate-400 transition hover:border-indigo-500/50 hover:text-slate-200"
          >
            <Search className="h-3 w-3" />
            <span className="font-mono text-[10px]">⌘K</span>
          </button>
        </div>
      </div>

      {/* Scrollable Middle: Projects + Agents + Shared Channels + Direct Threads + Workspace Tools */}
      <div className="flex-1 overflow-y-auto px-2 py-3 space-y-5">
        {/* Projects Section (M4 — Top of Sidebar) */}
        <section>
          <div className="mb-1.5 flex items-center justify-between px-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
              {t("sidebar.projects")}
            </span>
            <button
              type="button"
              onClick={openCreateProjectWizard}
              className="flex items-center gap-1 rounded-md bg-indigo-600/25 px-2 py-0.5 text-[11px] font-medium text-indigo-200 transition hover:bg-indigo-600/40 hover:text-white"
            >
              <Plus className="h-3 w-3" />
              {t("sidebar.newProject")}
            </button>
          </div>

          {projects.length === 0 ? (
            <div className="rounded-lg border border-dashed border-desk-border bg-desk-bg/40 p-3 text-center text-xs text-slate-500">
              {t("sidebar.noProjects")}
            </div>
          ) : (
            <ul className="space-y-1">
              {projects.map((project) => {
                const isSelected =
                  !sharedSkillsOpen && selectedProjectId === project.id;
                const projChannel = project.channelId
                  ? channels.find((c) => c.id === project.channelId)
                  : undefined;
                const projThread = project.channelId
                  ? threads.find((th) => th.channelId === project.channelId)
                  : undefined;
                const teamCount = Math.max(
                  1,
                  projChannel?.agentIds.length ?? (project.leadAgentId ? 1 : 0),
                );
                const isRunning = projThread?.isRunning ?? false;

                return (
                  <li key={project.id}>
                    <div
                      role="button"
                      tabIndex={0}
                      onClick={() => void selectProject(project.id)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          void selectProject(project.id);
                        }
                      }}
                      className={`group flex items-center gap-2 rounded-lg px-2 py-2 transition cursor-pointer ${
                        isSelected
                          ? "bg-indigo-600/20 text-indigo-100 ring-1 ring-indigo-500/45"
                          : "text-slate-300 hover:bg-desk-panel/70"
                      }`}
                    >
                      <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-indigo-500/15 text-indigo-300 ring-1 ring-indigo-500/30">
                        {isRunning ? (
                          <span className="h-2 w-2 rounded-full bg-emerald-400 animate-pulse" />
                        ) : (
                          <FolderKanban className="h-3.5 w-3.5" />
                        )}
                      </div>

                      <div className="min-w-0 flex-1">
                        <div className="truncate text-xs font-semibold text-slate-100">
                          {project.name}
                        </div>
                        <div className="mt-0.5 flex items-center gap-1.5">
                          <span
                            className={`inline-flex items-center rounded border px-1 py-0 text-[9px] font-medium leading-4 ${getBackendBadgeClass(project.leadBackend)}`}
                          >
                            {getBackendShortLabel(project.leadBackend)}
                          </span>
                          <span className="rounded bg-desk-bg px-1.5 py-0 text-[10px] text-slate-400">
                            {t("sidebar.projectTeamCount", { count: teamCount })}
                          </span>
                        </div>
                      </div>

                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition group-hover:opacity-100">
                        <button
                          type="button"
                          title={t("sidebar.projectSharedSkills")}
                          onClick={(e) => {
                            e.stopPropagation();
                            openSharedSkills(project.workspacePath);
                          }}
                          className="rounded p-1 text-slate-400 hover:bg-desk-bg hover:text-cyan-300"
                        >
                          <Layers className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          title={t("sidebar.editProject")}
                          onClick={(e) => {
                            e.stopPropagation();
                            openEditProjectWizard(project);
                          }}
                          className="rounded p-1 text-slate-400 hover:bg-desk-bg hover:text-slate-100"
                        >
                          <Pencil className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          title={t("sidebar.deleteProject")}
                          onClick={(e) => handleDeleteProject(e, project)}
                          className="rounded p-1 text-slate-400 hover:bg-rose-500/15 hover:text-rose-300"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        {/* Agents Section */}
        <section>
          <div className="mb-1.5 flex items-center justify-between px-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
              {t("sidebar.agents")}
            </span>
            <button
              type="button"
              onClick={openCreateAgentWizard}
              className="flex items-center gap-1 rounded-md bg-indigo-600/20 px-2 py-0.5 text-[11px] font-medium text-indigo-300 transition hover:bg-indigo-600/35 hover:text-indigo-200"
            >
              <Plus className="h-3 w-3" />
              {t("sidebar.newAgent")}
            </button>
          </div>

          {agents.length === 0 ? (
            <div className="rounded-lg border border-dashed border-desk-border bg-desk-bg/40 p-3 text-center text-xs text-slate-500">
              {t("sidebar.noAgents")}
            </div>
          ) : (
            <ul className="space-y-1">
              {agents.map((agent) => {
                const isSelected =
                  !sharedSkillsOpen &&
                  !selectedChannelId &&
                  agent.id === selectedAgentId;
                const avatar = getAvatarStyle(agent.avatar);
                return (
                  <li key={agent.id}>
                    <div
                      role="button"
                      tabIndex={0}
                      onClick={() => void selectAgent(agent.id)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          void selectAgent(agent.id);
                        }
                      }}
                      className={`group flex items-center gap-2.5 rounded-lg px-2 py-2 transition cursor-pointer ${
                        isSelected
                          ? "bg-desk-panel text-slate-100 ring-1 ring-indigo-500/40"
                          : "text-slate-300 hover:bg-desk-panel/60"
                      }`}
                    >
                      <div className="relative shrink-0">
                        <div
                          className={`flex h-8 w-8 items-center justify-center rounded-lg text-sm ring-1 ${avatar.bgClass} ${avatar.ringClass}`}
                        >
                          {avatar.emoji}
                        </div>
                        <span
                          title={t(`status.${agent.status}`)}
                          className={`absolute -bottom-0.5 -right-0.5 h-2.5 w-2.5 rounded-full ring-2 ring-desk-surface ${getStatusDotClass(agent.status)}`}
                        />
                      </div>

                      <div className="min-w-0 flex-1">
                        <div className="flex items-center justify-between gap-1">
                          <span className="truncate text-xs font-medium text-slate-100">
                            {agent.name}
                          </span>
                        </div>
                        <div className="mt-0.5 flex items-center gap-1.5">
                          <span
                            className={`inline-flex items-center rounded border px-1.5 py-0 text-[10px] font-medium leading-4 ${getBackendBadgeClass(agent.backend)}`}
                          >
                            {getBackendShortLabel(agent.backend)}
                          </span>
                          <span
                            title={formatAgentModel(agent.model)}
                            className="min-w-0 truncate font-mono text-[10px] text-slate-500"
                          >
                            {formatAgentModel(agent.model)}
                          </span>
                          {agent.autonomousMode && (
                            <span
                              title={t("chat.autonomousBadge")}
                              className="inline-flex h-4 items-center rounded bg-amber-500/15 px-1 text-[9px] font-semibold text-amber-300"
                            >
                              AUTO
                            </span>
                          )}
                        </div>
                      </div>

                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition group-hover:opacity-100">
                        <button
                          type="button"
                          title={t("sidebar.editAgent")}
                          onClick={(e) => {
                            e.stopPropagation();
                            openEditAgentWizard(agent);
                          }}
                          className="rounded p-1 text-slate-400 hover:bg-desk-bg hover:text-slate-100"
                        >
                          <Pencil className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          title={t("sidebar.deleteAgent")}
                          onClick={(e) => handleDeleteAgent(e, agent.id, agent.name)}
                          className="rounded p-1 text-slate-400 hover:bg-rose-500/15 hover:text-rose-300"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        {/* Shared Channels Section (Live in Milestone 2) */}
        <section>
          <div className="mb-1.5 flex items-center justify-between px-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
              {t("sidebar.channels")}
            </span>
            <button
              type="button"
              onClick={openCreateChannelModal}
              className="flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-medium text-slate-400 transition hover:bg-desk-panel hover:text-slate-100"
            >
              <Plus className="h-3 w-3" />
              {t("sidebar.newChannel")}
            </button>
          </div>

          {channels.length === 0 ? (
            <div className="rounded-lg border border-dashed border-desk-border bg-desk-bg/40 p-2.5 text-center text-[11px] text-slate-500">
              {t("sidebar.noChannels")}
            </div>
          ) : (
            <ul className="space-y-0.5">
              {channels.map((ch) => {
                const isSelected = !sharedSkillsOpen && ch.id === selectedChannelId;
                const chanThread = threads.find((th) => th.channelId === ch.id);
                const unread = chanThread?.unreadCount ?? 0;
                const running = chanThread?.isRunning ?? false;

                return (
                  <li key={ch.id}>
                    <div
                      role="button"
                      tabIndex={0}
                      onClick={() => void selectChannel(ch.id)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          void selectChannel(ch.id);
                        }
                      }}
                      className={`group flex items-center gap-2 rounded-lg px-2 py-1.5 text-xs transition cursor-pointer ${
                        isSelected
                          ? "bg-indigo-600/20 text-indigo-100 ring-1 ring-indigo-500/40"
                          : "text-slate-300 hover:bg-desk-panel/70"
                      }`}
                    >
                      {running ? (
                        <span className="h-2 w-2 shrink-0 rounded-full bg-emerald-400 animate-pulse" />
                      ) : (
                        <Hash className="h-3.5 w-3.5 shrink-0 text-indigo-400/80" />
                      )}

                      <span className="min-w-0 flex-1 truncate font-medium">
                        {ch.name}
                      </span>

                      <span className="shrink-0 rounded bg-desk-bg px-1.5 py-0 text-[10px] text-slate-500">
                        {ch.agentIds.length}
                      </span>

                      {unread > 0 && (
                        <span className="shrink-0 rounded-full bg-indigo-500 px-1.5 py-0.2 text-[10px] font-semibold text-white">
                          {unread}
                        </span>
                      )}

                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition group-hover:opacity-100">
                        <button
                          type="button"
                          title={t("sidebar.editChannel")}
                          onClick={(e) => {
                            e.stopPropagation();
                            openEditChannelModal(ch);
                          }}
                          className="rounded p-1 text-slate-400 hover:bg-desk-bg hover:text-slate-100"
                        >
                          <Pencil className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          title={t("sidebar.deleteChannel")}
                          onClick={(e) => handleDeleteChannel(e, ch)}
                          className="rounded p-1 text-slate-400 hover:bg-rose-500/15 hover:text-rose-300"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        {/* Direct Threads Section */}
        <section>
          <div className="mb-1.5 flex items-center justify-between px-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
              {t("sidebar.threads")}
            </span>
            {selectedAgentId && (
              <button
                type="button"
                onClick={() => void createThread(selectedAgentId)}
                className="flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-medium text-slate-400 transition hover:bg-desk-panel hover:text-slate-100"
              >
                <Plus className="h-3 w-3" />
                {t("sidebar.newThread")}
              </button>
            )}
          </div>

          {!selectedAgentId ? (
            <p className="px-2 text-xs text-slate-500">
              {t("sidebar.selectAgentForThreads")}
            </p>
          ) : agentThreads.length === 0 ? (
            <div className="rounded-lg border border-dashed border-desk-border bg-desk-bg/40 p-3 text-center text-xs text-slate-500">
              {t("sidebar.noThreads")}
            </div>
          ) : (
            <ul className="space-y-0.5">
              {agentThreads.map((th) => {
                const isSelected =
                  !sharedSkillsOpen &&
                  !selectedChannelId &&
                  th.id === selectedThreadId;
                return (
                  <li key={th.id}>
                    <div
                      role="button"
                      tabIndex={0}
                      onClick={() => void selectThread(th.id)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          void selectThread(th.id);
                        }
                      }}
                      className={`group flex items-center gap-2 rounded-lg px-2 py-1.5 text-xs transition cursor-pointer ${
                        isSelected
                          ? "bg-indigo-600/20 text-indigo-100"
                          : "text-slate-300 hover:bg-desk-panel/70"
                      }`}
                    >
                      {th.isRunning ? (
                        <span className="h-2 w-2 shrink-0 rounded-full bg-emerald-400 animate-pulse" />
                      ) : th.parentThreadId ? (
                        <GitFork className="h-3.5 w-3.5 shrink-0 text-indigo-400/80" />
                      ) : (
                        <MessageSquare className="h-3.5 w-3.5 shrink-0 text-slate-500" />
                      )}

                      <span className="min-w-0 flex-1 truncate">{th.title}</span>

                      {th.unreadCount > 0 && (
                        <span className="shrink-0 rounded-full bg-indigo-500 px-1.5 py-0.2 text-[10px] font-semibold text-white">
                          {th.unreadCount}
                        </span>
                      )}

                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition group-hover:opacity-100">
                        <button
                          type="button"
                          title={t("sidebar.forkThread")}
                          onClick={(e) => {
                            e.stopPropagation();
                            void forkThread(th.id);
                          }}
                          className="rounded p-1 text-slate-400 hover:bg-desk-bg hover:text-indigo-300"
                        >
                          <GitFork className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          title={t("sidebar.deleteThread")}
                          onClick={(e) => handleDeleteThread(e, th.id, th.title)}
                          className="rounded p-1 text-slate-400 hover:bg-rose-500/15 hover:text-rose-300"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        {/* Workspace Utilities: Inbox, Scheduled Tasks, Skills & MCP */}
        <section className="border-t border-desk-border/70 pt-3">
          <div className="space-y-1">
            <button
              type="button"
              onClick={() => setInboxOpen(true)}
              className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-xs font-medium text-slate-300 transition hover:bg-desk-panel hover:text-white"
            >
              <span className="flex items-center gap-2">
                <Inbox className="h-3.5 w-3.5 text-indigo-400" />
                {t("sidebar.inbox")}
              </span>
              {unreadInboxCount > 0 && (
                <span className="rounded-full bg-indigo-500 px-1.5 py-0.2 text-[10px] font-semibold text-white">
                  {unreadInboxCount}
                </span>
              )}
            </button>

            <button
              type="button"
              onClick={() => setSchedulesOpen(true)}
              className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-xs font-medium text-slate-300 transition hover:bg-desk-panel hover:text-white"
            >
              <span className="flex items-center gap-2">
                <CalendarClock className="h-3.5 w-3.5 text-amber-400" />
                {t("sidebar.schedules")}
              </span>
              {schedules.length > 0 && (
                <span className="rounded bg-desk-panel px-1.5 py-0 text-[10px] font-mono text-slate-400 border border-desk-border">
                  {schedules.length}
                </span>
              )}
            </button>

            <button
              type="button"
              onClick={() => openSharedSkills()}
              className={`flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-xs font-medium transition ${
                sharedSkillsOpen
                  ? "bg-cyan-500/15 text-cyan-200 ring-1 ring-cyan-500/35"
                  : "text-slate-300 hover:bg-desk-panel hover:text-white"
              }`}
            >
              <span className="flex items-center gap-2">
                <Layers className="h-3.5 w-3.5 text-cyan-400" />
                {t("sidebar.sharedSkills")}
              </span>
            </button>

            <button
              type="button"
              onClick={() => setDispatchOpen(true)}
              className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-xs font-medium text-slate-300 transition hover:bg-desk-panel hover:text-white"
            >
              <span className="flex items-center gap-2">
                <GitBranch className="h-3.5 w-3.5 text-emerald-400" />
                {t("sidebar.dispatch")}
              </span>
            </button>

            <button
              type="button"
              onClick={() => setSkillsMcpOpen(true)}
              className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-xs font-medium text-slate-300 transition hover:bg-desk-panel hover:text-white"
            >
              <span className="flex items-center gap-2">
                <Sparkles className="h-3.5 w-3.5 text-cyan-400" />
                {t("sidebar.skillsMcp")}
              </span>
            </button>
          </div>
        </section>
      </div>

      {/* Bottom Footer: Settings & Compliance */}
      <div className="border-t border-desk-border p-2">
        <button
          type="button"
          onClick={() => openSettings("general")}
          className="flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-xs font-medium text-slate-300 transition hover:bg-desk-panel hover:text-white"
        >
          <span className="flex items-center gap-2">
            <Settings className="h-3.5 w-3.5 text-slate-400" />
            {t("sidebar.settingsCompliance")}
          </span>
          <ShieldCheck className="h-3.5 w-3.5 text-emerald-400/80" />
        </button>
      </div>

      <DeleteConfirmModal
        target={deleteTarget}
        onClose={() => setDeleteTarget(null)}
      />
    </aside>
  );
};
