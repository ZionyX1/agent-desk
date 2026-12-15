import React, { useEffect, useState } from "react";
import {
  ClipboardList,
  AlertTriangle,
  ArrowUpRight,
  CalendarClock,
  Check,
  CheckCheck,
  Inbox,
  RefreshCw,
  ShieldAlert,
  Trash2,
  X,
} from "lucide-react";
import { useAppStore } from "@/lib/store";
import { formatDateTime } from "@/lib/format";

export const InboxPanel: React.FC = () => {
  const {
    inboxOpen,
    setInboxOpen,
    inboxItems,
    unreadInboxCount,
    agents,
    settings,
    refreshInbox,
    markInboxRead,
    markAllInboxRead,
    deleteInboxItem,
    selectThread,
    t,
  } = useAppStore();

  const [filter, setFilter] = useState<"all" | "unread">("all");
  const [refreshing, setRefreshing] = useState(false);
  const [markingAll, setMarkingAll] = useState(false);
  const [busyIds, setBusyIds] = useState<Record<string, boolean>>({});
  const [inlineError, setInlineError] = useState<string | null>(null);

  useEffect(() => {
    if (inboxOpen) {
      setInlineError(null);
      void refreshInbox();
    }
  }, [inboxOpen, refreshInbox]);

  if (!inboxOpen) return null;

  const displayed =
    filter === "unread" ? inboxItems.filter((i) => !i.read) : inboxItems;

  const setItemBusy = (id: string, busy: boolean) => {
    setBusyIds((prev) => {
      if (busy) return { ...prev, [id]: true };
      const next = { ...prev };
      delete next[id];
      return next;
    });
  };

  const handleRefresh = async () => {
    if (refreshing) return;
    setRefreshing(true);
    setInlineError(null);
    try {
      await refreshInbox();
    } finally {
      setRefreshing(false);
    }
  };

  const handleMarkAllRead = async () => {
    if (markingAll) return;
    setMarkingAll(true);
    setInlineError(null);
    try {
      await markAllInboxRead();
    } finally {
      setMarkingAll(false);
    }
  };

  const handleMarkRead = async (itemId: string) => {
    if (busyIds[itemId]) return;
    setItemBusy(itemId, true);
    setInlineError(null);
    try {
      await markInboxRead(itemId);
    } finally {
      setItemBusy(itemId, false);
    }
  };

  const handleDelete = async (itemId: string) => {
    if (busyIds[itemId]) return;
    setItemBusy(itemId, true);
    setInlineError(null);
    try {
      await deleteInboxItem(itemId);
    } finally {
      setItemBusy(itemId, false);
    }
  };

  const handleOpenThread = async (itemId: string, threadId: string) => {
    if (busyIds[itemId]) return;
    setItemBusy(itemId, true);
    setInlineError(null);
    try {
      const opened = await selectThread(threadId);
      if (opened) {
        await markInboxRead(itemId);
        setInboxOpen(false);
      } else {
        setInlineError(t("inbox.threadNotFound"));
      }
    } finally {
      setItemBusy(itemId, false);
    }
  };

  const renderKindIcon = (kind: string) => {
    switch (kind) {
      case "rate_limit":
        return <ShieldAlert className="h-4 w-4 text-rose-400" />;
      case "cap_reached":
        return <AlertTriangle className="h-4 w-4 text-amber-400" />;
      case "summary":
        return <ClipboardList className="h-4 w-4 text-emerald-400" />;
      case "schedule":
      default:
        return <CalendarClock className="h-4 w-4 text-indigo-400" />;
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={() => setInboxOpen(false)}
    >
      <div
        className="flex max-h-[86vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-desk-border bg-desk-surface shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between border-b border-desk-border px-5 py-4">
          <div className="flex items-start gap-2.5">
            <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-indigo-500/15 text-indigo-300 ring-1 ring-indigo-500/35">
              <Inbox className="h-4 w-4" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h2 className="text-base font-semibold text-slate-100">
                  {t("inbox.title")}
                </h2>
                {unreadInboxCount > 0 && (
                  <span className="rounded-full bg-indigo-500 px-2 py-0.5 text-[10px] font-semibold text-white">
                    {unreadInboxCount}
                  </span>
                )}
              </div>
              <p className="mt-0.5 text-xs text-slate-400">
                {t("inbox.subtitle")}
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={() => setInboxOpen(false)}
            className="rounded-lg p-1.5 text-slate-400 hover:bg-desk-panel hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Filter & Bulk Actions */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-desk-border bg-desk-bg/50 px-5 py-2.5">
          <div className="flex items-center gap-1 rounded-lg border border-desk-border bg-desk-surface p-0.5">
            <button
              type="button"
              onClick={() => setFilter("all")}
              className={`rounded-md px-3 py-1 text-xs font-medium transition ${
                filter === "all"
                  ? "bg-indigo-600 text-white"
                  : "text-slate-400 hover:text-white"
              }`}
            >
              {t("inbox.filterAll")} ({inboxItems.length})
            </button>
            <button
              type="button"
              onClick={() => setFilter("unread")}
              className={`rounded-md px-3 py-1 text-xs font-medium transition ${
                filter === "unread"
                  ? "bg-indigo-600 text-white"
                  : "text-slate-400 hover:text-white"
              }`}
            >
              {t("inbox.filterUnread")} ({unreadInboxCount})
            </button>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => void handleRefresh()}
              title={t("common.refresh")}
              className="rounded-lg border border-desk-border bg-desk-panel p-1.5 text-slate-400 hover:text-white"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${refreshing ? "animate-spin" : ""}`}
              />
            </button>
            {unreadInboxCount > 0 && (
              <button
                type="button"
                disabled={markingAll}
                onClick={() => void handleMarkAllRead()}
                className="flex items-center gap-1.5 rounded-lg border border-desk-border bg-desk-panel px-2.5 py-1.5 text-xs font-medium text-slate-200 hover:border-indigo-500/50 hover:text-white disabled:opacity-45"
              >
                <CheckCheck className="h-3.5 w-3.5 text-emerald-400" />
                {t("inbox.markAllRead")}
              </button>
            )}
          </div>
        </div>

        {inlineError && (
          <div className="mx-5 mt-3 flex items-center justify-between gap-2 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
            <div className="flex items-center gap-2 min-w-0">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
              <span>{inlineError}</span>
            </div>
            <button
              type="button"
              onClick={() => setInlineError(null)}
              className="rounded p-0.5 text-rose-300 hover:text-white"
            >
              <X className="h-3 w-3" />
            </button>
          </div>
        )}

        {/* List */}
        <div className="flex-1 overflow-y-auto p-4">
          {displayed.length === 0 ? (
            <div className="py-12 text-center text-xs text-slate-500">
              {filter === "unread" ? t("inbox.emptyUnread") : t("inbox.empty")}
            </div>
          ) : (
            <ul className="space-y-2.5">
              {displayed.map((item) => {
                const agent = item.agentId
                  ? agents.find((a) => a.id === item.agentId)
                  : null;
                return (
                  <li
                    key={item.id}
                    className={`rounded-xl border p-3.5 transition ${
                      item.read
                        ? "border-desk-border bg-desk-bg/45 opacity-80"
                        : "border-indigo-500/40 bg-indigo-500/[0.06]"
                    }`}
                  >
                    <div className="flex items-start justify-between gap-3">
                      <div className="flex items-start gap-2.5 min-w-0">
                        <div className="mt-0.5 shrink-0">
                          {renderKindIcon(item.kind)}
                        </div>
                        <div className="min-w-0">
                          <div className="flex flex-wrap items-center gap-2">
                            {!item.read && (
                              <span className="h-2 w-2 rounded-full bg-indigo-400" />
                            )}
                            <span className="text-xs font-semibold text-slate-100">
                              {item.title}
                            </span>
                            {agent && (
                              <span className="rounded bg-desk-panel px-1.5 py-0.5 text-[10px] text-slate-300 border border-desk-border">
                                {agent.name}
                              </span>
                            )}
                          </div>
                          <p className="mt-1 whitespace-pre-wrap text-xs leading-relaxed text-slate-300">
                            {item.body}
                          </p>
                          <div className="mt-2 text-[10px] text-slate-500">
                            {formatDateTime(item.createdAt, settings.locale)}
                          </div>
                        </div>
                      </div>

                      <div className="flex shrink-0 items-center gap-1">
                        {item.threadId && (
                          <button
                            type="button"
                            disabled={Boolean(busyIds[item.id])}
                            onClick={() =>
                              void handleOpenThread(item.id, item.threadId!)
                            }
                            className="flex items-center gap-1 rounded-lg border border-desk-border bg-desk-panel px-2 py-1 text-[11px] font-medium text-indigo-300 hover:border-indigo-500/50 hover:text-indigo-200 disabled:opacity-45"
                          >
                            <span>{t("inbox.openThread")}</span>
                            <ArrowUpRight className="h-3 w-3" />
                          </button>
                        )}
                        {!item.read && (
                          <button
                            type="button"
                            disabled={Boolean(busyIds[item.id])}
                            title={t("inbox.markRead")}
                            onClick={() => void handleMarkRead(item.id)}
                            className="rounded-lg p-1.5 text-slate-400 hover:bg-desk-panel hover:text-emerald-300 disabled:opacity-45"
                          >
                            <Check className="h-3.5 w-3.5" />
                          </button>
                        )}
                        <button
                          type="button"
                          disabled={Boolean(busyIds[item.id])}
                          title={t("common.delete")}
                          onClick={() => void handleDelete(item.id)}
                          className="rounded-lg p-1.5 text-slate-400 hover:bg-rose-500/15 hover:text-rose-300 disabled:opacity-45"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </div>
    </div>
  );
};
