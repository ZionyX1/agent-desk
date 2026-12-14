import React, { useEffect, useState } from "react";
import { AlertCircle, ChevronDown, ChevronUp, Info, X } from "lucide-react";
import { AppStoreProvider, useAppStore } from "@/lib/store";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { ErrorRecoveryActions } from "@/components/ErrorRecoveryActions";
import { Sidebar } from "@/components/Sidebar";
import { ChatPane } from "@/components/ChatPane";
import { RightPanel } from "@/components/RightPanel";
import { StatusBar } from "@/components/StatusBar";
import { AgentWizardModal } from "@/components/AgentWizardModal";
import { ProjectWizardModal } from "@/components/ProjectWizardModal";
import { SharedSkillsPage } from "@/components/SharedSkillsPage";
import { ChannelModal } from "@/components/ChannelModal";
import { SettingsModal } from "@/components/SettingsModal";
import { CommandPalette } from "@/components/CommandPalette";
import { InboxPanel } from "@/components/InboxPanel";
import { SchedulesModal } from "@/components/SchedulesModal";
import { SkillsMcpModal } from "@/components/SkillsMcpModal";
import { DispatchModal } from "@/components/DispatchModal";

const WorkspaceShell: React.FC = () => {
  const {
    isMockMode,
    activeError,
    errorQueueCount,
    clearError,
    sharedSkillsOpen,
    selectedThread,
    selectedChannel,
    selectedProject,
    messagesByThread,
    retryLastTurn,
    sendChannelMessage,
    launchProjectLead,
    t,
  } = useAppStore();

  const [errorExpanded, setErrorExpanded] = useState(false);

  useEffect(() => {
    setErrorExpanded(false);
  }, [activeError?.id]);

  const canExpandError = Boolean(
    activeError &&
      (activeError.message.length > 140 || activeError.message.includes("\n")),
  );

  const buildBannerRetry = (): (() => Promise<void>) | undefined => {
    if (!activeError) return undefined;
    const threadId = activeError.threadId ?? selectedThread?.id ?? null;
    if (!threadId) return undefined;
    const msgs = messagesByThread[threadId] ?? [];
    const lastUserMsg = [...msgs].reverse().find((m) => m.role === "user");

    if (selectedChannel && selectedThread?.id === threadId) {
      if (lastUserMsg) {
        return async () => {
          clearError();
          await sendChannelMessage(
            lastUserMsg.content,
            lastUserMsg.attachments,
          );
        };
      }
      if (selectedProject) {
        return async () => {
          clearError();
          await launchProjectLead(selectedProject.id);
        };
      }
      return undefined;
    }

    if (lastUserMsg) {
      return async () => {
        clearError();
        await retryLastTurn(threadId);
      };
    }
    return undefined;
  };

  return (
    <div className="flex h-screen w-screen flex-col overflow-hidden bg-desk-bg text-slate-100">
      {/* Subtle Browser Preview Indicator when running outside Tauri */}
      {isMockMode && (
        <div className="flex shrink-0 items-center justify-center gap-2 border-b border-indigo-500/25 bg-indigo-500/10 px-3 py-1 text-[11px] text-indigo-200">
          <Info className="h-3.5 w-3.5 shrink-0 text-indigo-400" />
          <span>{t("app.mockBanner")}</span>
        </div>
      )}

      {/* Global Error Toast Banner (z-[60] so never hidden behind z-50 modals) */}
      {activeError && (
        <div
          role="alert"
          className="fixed inset-x-0 top-0 z-[60] border-b border-rose-500/45 bg-[#241019]/95 px-4 py-2.5 text-xs text-rose-100 shadow-2xl backdrop-blur-md"
        >
          <div className="mx-auto flex max-w-6xl items-start justify-between gap-3">
            <div className="flex min-w-0 flex-1 items-start gap-2.5">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-400" />
              <div className="min-w-0 flex-1 space-y-2">
                <div className="flex flex-wrap items-center gap-2">
                  <div
                    className={`min-w-0 flex-1 break-words leading-relaxed ${
                      errorExpanded
                        ? "max-h-48 overflow-y-auto whitespace-pre-wrap font-mono text-[11px]"
                        : "line-clamp-2 whitespace-pre-wrap"
                    }`}
                  >
                    {activeError.message}
                  </div>
                  {errorQueueCount > 1 && (
                    <span className="shrink-0 rounded-full border border-rose-400/40 bg-rose-500/20 px-2 py-0.5 text-[10px] font-semibold text-rose-200">
                      {t("error.moreCount", { count: errorQueueCount - 1 })}
                    </span>
                  )}
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  {canExpandError && (
                    <button
                      type="button"
                      onClick={() => setErrorExpanded((v) => !v)}
                      className="inline-flex items-center gap-1 rounded-md border border-rose-400/30 bg-rose-950/60 px-2 py-0.5 text-[11px] font-medium text-rose-200 transition hover:bg-rose-900/70"
                    >
                      {errorExpanded ? (
                        <>
                          <ChevronUp className="h-3 w-3" />
                          <span>{t("error.showLess")}</span>
                        </>
                      ) : (
                        <>
                          <ChevronDown className="h-3 w-3" />
                          <span>{t("error.showMore")}</span>
                        </>
                      )}
                    </button>
                  )}

                  <ErrorRecoveryActions
                    message={activeError.message}
                    kind={activeError.kind}
                    backend={activeError.backend}
                    agentId={activeError.agentId}
                    onRetry={buildBannerRetry()}
                    compact
                  />
                </div>
              </div>
            </div>

            <button
              type="button"
              onClick={clearError}
              title={t("error.dismiss")}
              className="shrink-0 rounded p-1 text-rose-300 hover:bg-rose-500/25 hover:text-white"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>
      )}

      {/* 3-Column Desktop Workspace (or Dedicated Full-Panel Shared Skills Page) */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <Sidebar />
        {sharedSkillsOpen ? (
          <SharedSkillsPage />
        ) : (
          <>
            <ChatPane />
            <RightPanel />
          </>
        )}
      </div>

      {/* Bottom Backend & Compliance Status Bar */}
      <StatusBar />

      {/* Modals & Command Palette */}
      <ProjectWizardModal />
      <AgentWizardModal />
      <ChannelModal />
      <InboxPanel />
      <SchedulesModal />
      <SkillsMcpModal />
      <DispatchModal />
      <SettingsModal />
      <CommandPalette />
    </div>
  );
};

export function App() {
  return (
    <ErrorBoundary>
      <AppStoreProvider>
        <WorkspaceShell />
      </AppStoreProvider>
    </ErrorBoundary>
  );
}

export default App;
