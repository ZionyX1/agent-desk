import React from "react";
import { Activity, BookOpen, FolderTree } from "lucide-react";
import { useAppStore, type RightPanelTab } from "@/lib/store";
import { ActivityTab } from "./ActivityTab";
import { MemoryTab } from "./MemoryTab";
import { FilesTab } from "./FilesTab";

export const RightPanel: React.FC = () => {
  const {
    rightPanelOpen,
    rightPanelTab,
    setRightPanelTab,
    activityLogs,
    t,
  } = useAppStore();

  if (!rightPanelOpen) return null;

  const tabs: Array<{
    id: RightPanelTab;
    label: string;
    icon: React.ReactNode;
    badge?: number;
  }> = [
    {
      id: "activity",
      label: t("rightPanel.activity"),
      icon: <Activity className="h-3.5 w-3.5" />,
      badge: activityLogs.length,
    },
    {
      id: "memory",
      label: t("rightPanel.memory"),
      icon: <BookOpen className="h-3.5 w-3.5" />,
    },
    {
      id: "files",
      label: t("rightPanel.files"),
      icon: <FolderTree className="h-3.5 w-3.5" />,
    },
  ];

  return (
    <aside className="flex h-full w-80 shrink-0 flex-col border-l border-desk-border bg-desk-surface">
      {/* Tab Bar */}
      <div className="flex h-12 shrink-0 items-center border-b border-desk-border px-2 gap-1">
        {tabs.map((tab) => {
          const active = rightPanelTab === tab.id;
          return (
            <button
              key={tab.id}
              type="button"
              onClick={() => setRightPanelTab(tab.id)}
              className={`flex flex-1 items-center justify-center gap-1.5 rounded-lg py-1.5 text-xs font-medium transition ${
                active
                  ? "bg-desk-panel text-indigo-200 ring-1 ring-indigo-500/35"
                  : "text-slate-400 hover:bg-desk-panel/50 hover:text-slate-200"
              }`}
            >
              {tab.icon}
              <span>{tab.label}</span>
              {tab.badge !== undefined && tab.badge > 0 && (
                <span className="rounded-full bg-desk-bg px-1.5 py-0 text-[10px] font-mono text-slate-400">
                  {tab.badge > 99 ? "99+" : tab.badge}
                </span>
              )}
            </button>
          );
        })}
      </div>

      {/* Active Tab Body */}
      <div className="min-h-0 flex-1 overflow-hidden">
        {rightPanelTab === "activity" && <ActivityTab />}
        {rightPanelTab === "memory" && <MemoryTab />}
        {rightPanelTab === "files" && <FilesTab />}
      </div>
    </aside>
  );
};
