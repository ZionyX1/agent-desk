import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  BookOpen,
  CalendarClock,
  FolderKanban,
  FolderTree,
  Gauge,
  Globe,
  Hash,
  Inbox,
  KeyRound,
  Layers,
  MessageSquare,
  Plus,
  Search,
  Settings,
  ShieldCheck,
  Sparkles,
} from "lucide-react";
import { useAppStore } from "@/lib/store";
import { getAvatarStyle, getBackendShortLabel } from "@/lib/format";

interface PaletteItem {
  id: string;
  group: string;
  label: string;
  subtitle?: string;
  icon: React.ReactNode;
  onSelect: () => void;
}

export const CommandPalette: React.FC = () => {
  const {
    commandPaletteOpen,
    setCommandPaletteOpen,
    projects,
    agents,
    channels,
    threads,
    selectedAgentId,
    selectProject,
    selectAgent,
    selectChannel,
    selectThread,
    openCreateProjectWizard,
    openSharedSkills,
    openCreateAgentWizard,
    openCreateChannelModal,
    createThread,
    toggleLocale,
    openSettings,
    setInboxOpen,
    setSchedulesOpen,
    setSkillsMcpOpen,
    setRightPanelOpen,
    setRightPanelTab,
    t,
  } = useAppStore();

  const [query, setQuery] = useState("");
  const [selectedIdx, setSelectedIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (commandPaletteOpen) {
      setQuery("");
      setSelectedIdx(0);
      setTimeout(() => inputRef.current?.focus(), 10);
    }
  }, [commandPaletteOpen]);

  const items = useMemo<PaletteItem[]>(() => {
    const closeAnd = (fn: () => void) => () => {
      setCommandPaletteOpen(false);
      fn();
    };

    const list: PaletteItem[] = [
      {
        id: "act-new-project",
        group: t("palette.group.actions"),
        label: t("palette.action.newProject"),
        icon: <FolderKanban className="h-4 w-4 text-indigo-400" />,
        onSelect: closeAnd(() => openCreateProjectWizard()),
      },
      {
        id: "act-shared-skills",
        group: t("palette.group.actions"),
        label: t("palette.action.openSharedSkills"),
        icon: <Layers className="h-4 w-4 text-cyan-400" />,
        onSelect: closeAnd(() => openSharedSkills()),
      },
      {
        id: "act-new-agent",
        group: t("palette.group.actions"),
        label: t("palette.action.newAgent"),
        icon: <Plus className="h-4 w-4 text-indigo-400" />,
        onSelect: closeAnd(() => openCreateAgentWizard()),
      },
      {
        id: "act-new-channel",
        group: t("palette.group.actions"),
        label: t("palette.action.newChannel"),
        icon: <Hash className="h-4 w-4 text-cyan-400" />,
        onSelect: closeAnd(() => openCreateChannelModal()),
      },
      ...(selectedAgentId
        ? [
            {
              id: "act-new-thread",
              group: t("palette.group.actions"),
              label: t("palette.action.newThread"),
              icon: <MessageSquare className="h-4 w-4 text-emerald-400" />,
              onSelect: closeAnd(() => void createThread(selectedAgentId)),
            },
          ]
        : []),
      {
        id: "act-toggle-locale",
        group: t("palette.group.actions"),
        label: t("palette.action.toggleLocale"),
        icon: <Globe className="h-4 w-4 text-sky-400" />,
        onSelect: closeAnd(() => void toggleLocale()),
      },
      {
        id: "act-inbox",
        group: t("palette.group.actions"),
        label: t("palette.action.openInbox"),
        icon: <Inbox className="h-4 w-4 text-indigo-400" />,
        onSelect: closeAnd(() => setInboxOpen(true)),
      },
      {
        id: "act-schedules",
        group: t("palette.group.actions"),
        label: t("palette.action.openSchedules"),
        icon: <CalendarClock className="h-4 w-4 text-amber-400" />,
        onSelect: closeAnd(() => setSchedulesOpen(true)),
      },
      {
        id: "act-skills-mcp",
        group: t("palette.group.actions"),
        label: t("palette.action.openSkillsMcp"),
        icon: <Sparkles className="h-4 w-4 text-cyan-400" />,
        onSelect: closeAnd(() => setSkillsMcpOpen(true)),
      },
      {
        id: "act-settings",
        group: t("palette.group.actions"),
        label: t("palette.action.openSettings"),
        icon: <Settings className="h-4 w-4 text-slate-400" />,
        onSelect: closeAnd(() => openSettings("general")),
      },
      {
        id: "act-api-keys",
        group: t("palette.group.actions"),
        label: t("palette.action.openApiKeys"),
        icon: <KeyRound className="h-4 w-4 text-amber-300" />,
        onSelect: closeAnd(() => openSettings("apiKeys")),
      },
      {
        id: "act-usage-caps",
        group: t("palette.group.actions"),
        label: t("palette.action.openUsageCaps"),
        icon: <Gauge className="h-4 w-4 text-amber-400" />,
        onSelect: closeAnd(() => openSettings("usageCaps")),
      },
      {
        id: "act-compliance",
        group: t("palette.group.actions"),
        label: t("palette.action.openCompliance"),
        icon: <ShieldCheck className="h-4 w-4 text-emerald-400" />,
        onSelect: closeAnd(() => openSettings("compliance")),
      },
      {
        id: "panel-activity",
        group: t("palette.group.panels"),
        label: t("palette.action.tabActivity"),
        icon: <Activity className="h-4 w-4 text-slate-400" />,
        onSelect: closeAnd(() => {
          setRightPanelOpen(true);
          setRightPanelTab("activity");
        }),
      },
      {
        id: "panel-memory",
        group: t("palette.group.panels"),
        label: t("palette.action.tabMemory"),
        icon: <BookOpen className="h-4 w-4 text-slate-400" />,
        onSelect: closeAnd(() => {
          setRightPanelOpen(true);
          setRightPanelTab("memory");
        }),
      },
      {
        id: "panel-files",
        group: t("palette.group.panels"),
        label: t("palette.action.tabFiles"),
        icon: <FolderTree className="h-4 w-4 text-slate-400" />,
        onSelect: closeAnd(() => {
          setRightPanelOpen(true);
          setRightPanelTab("files");
        }),
      },
    ];

    for (const project of projects) {
      list.push({
        id: `project-${project.id}`,
        group: t("palette.group.projects"),
        label: project.name,
        subtitle: `${getBackendShortLabel(project.leadBackend)} · ${project.workspacePath}`,
        icon: <FolderKanban className="h-3.5 w-3.5 text-indigo-400" />,
        onSelect: closeAnd(() => void selectProject(project.id)),
      });
    }

    for (const agent of agents) {
      const av = getAvatarStyle(agent.avatar);
      list.push({
        id: `agent-${agent.id}`,
        group: t("palette.group.agents"),
        label: agent.name,
        subtitle: `${getBackendShortLabel(agent.backend)} · ${agent.workspacePath}`,
        icon: <span className="text-sm">{av.emoji}</span>,
        onSelect: closeAnd(() => void selectAgent(agent.id)),
      });
    }

    for (const ch of channels) {
      list.push({
        id: `channel-${ch.id}`,
        group: t("palette.group.channels"),
        label: `#${ch.name}`,
        subtitle:
          ch.description ||
          t("sidebar.membersCount", { count: ch.agentIds.length }),
        icon: <Hash className="h-3.5 w-3.5 text-indigo-400" />,
        onSelect: closeAnd(() => void selectChannel(ch.id)),
      });
    }

    for (const th of threads) {
      if (th.kind === "channel") continue;
      const agent = agents.find((a) => a.id === th.agentId);
      list.push({
        id: `thread-${th.id}`,
        group: t("palette.group.threads"),
        label: th.title,
        subtitle: agent?.name,
        icon: <MessageSquare className="h-3.5 w-3.5 text-slate-400" />,
        onSelect: closeAnd(() => void selectThread(th.id)),
      });
    }

    return list;
  }, [
    projects,
    agents,
    channels,
    createThread,
    openCreateProjectWizard,
    openSharedSkills,
    openCreateAgentWizard,
    openCreateChannelModal,
    openSettings,
    selectProject,
    selectAgent,
    selectChannel,
    selectThread,
    selectedAgentId,
    setCommandPaletteOpen,
    setInboxOpen,
    setSchedulesOpen,
    setSkillsMcpOpen,
    setRightPanelOpen,
    setRightPanelTab,
    t,
    threads,
    toggleLocale,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (item) =>
        item.label.toLowerCase().includes(q) ||
        item.group.toLowerCase().includes(q) ||
        (item.subtitle?.toLowerCase().includes(q) ?? false),
    );
  }, [items, query]);

  useEffect(() => {
    setSelectedIdx(0);
  }, [query]);

  if (!commandPaletteOpen) return null;

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      setCommandPaletteOpen(false);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIdx((idx) => (filtered.length === 0 ? 0 : (idx + 1) % filtered.length));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIdx((idx) =>
        filtered.length === 0 ? 0 : (idx - 1 + filtered.length) % filtered.length,
      );
    } else if (e.key === "Enter" && filtered[selectedIdx]) {
      e.preventDefault();
      filtered[selectedIdx].onSelect();
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center bg-black/65 pt-[12vh] p-4 backdrop-blur-sm"
      onClick={() => setCommandPaletteOpen(false)}
    >
      <div
        className="flex max-h-[68vh] w-full max-w-lg flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Search Input */}
        <div className="flex items-center gap-2.5 border-b border-desk-border px-4 py-3">
          <Search className="h-4 w-4 text-slate-400" />
          <input
            ref={inputRef}
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder={t("palette.placeholder")}
            className="flex-1 bg-transparent text-sm text-slate-100 placeholder-slate-500 focus:outline-none"
          />
          <kbd className="rounded border border-desk-border bg-desk-panel px-1.5 py-0.5 font-mono text-[10px] text-slate-400">
            ESC
          </kbd>
        </div>

        {/* Results */}
        <div className="flex-1 overflow-y-auto p-2">
          {filtered.length === 0 ? (
            <div className="py-8 text-center text-xs text-slate-500">
              {t("palette.noResults")}
            </div>
          ) : (
            <ul className="space-y-0.5">
              {filtered.map((item, idx) => {
                const isActive = idx === selectedIdx;
                const showGroupHeader =
                  idx === 0 || filtered[idx - 1].group !== item.group;
                return (
                  <React.Fragment key={item.id}>
                    {showGroupHeader && (
                      <li className="px-2.5 pt-2 pb-1 text-[10px] font-semibold uppercase tracking-wider text-slate-500">
                        {item.group}
                      </li>
                    )}
                    <li>
                      <button
                        type="button"
                        onMouseEnter={() => setSelectedIdx(idx)}
                        onClick={item.onSelect}
                        className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-xs transition ${
                          isActive
                            ? "bg-indigo-600/25 text-white"
                            : "text-slate-300 hover:bg-desk-panel"
                        }`}
                      >
                        <span className="flex h-5 w-5 shrink-0 items-center justify-center">
                          {item.icon}
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="truncate font-medium">{item.label}</div>
                          {item.subtitle && (
                            <div className="truncate text-[10px] text-slate-500">
                              {item.subtitle}
                            </div>
                          )}
                        </div>
                      </button>
                    </li>
                  </React.Fragment>
                );
              })}
            </ul>
          )}
        </div>

        {/* Footer Hints */}
        <div className="border-t border-desk-border bg-desk-panel/40 px-4 py-2 text-[10px] text-slate-500">
          {t("palette.shortcutHint")}
        </div>
      </div>
    </div>
  );
};
