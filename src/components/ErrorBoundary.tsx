import React from "react";
import { AlertOctagon, AlertTriangle, Check, Copy, RotateCw } from "lucide-react";
import type { Locale } from "@/types/ipc";
import { translate } from "@/i18n";
import { copyTextSafe } from "@/lib/errors";

interface ErrorBoundaryProps {
  children: React.ReactNode;
  locale?: Locale;
}

interface ErrorBoundaryState {
  hasError: boolean;
  error: Error | null;
  componentStack: string;
  copied: boolean;
  locale: Locale;
}

function detectFallbackLocale(explicit?: Locale): Locale {
  if (explicit) return explicit;
  try {
    if (typeof navigator !== "undefined" && /^th\b/i.test(navigator.language)) {
      return "th";
    }
  } catch {
    // ignore
  }
  return "en";
}

export class ErrorBoundary extends React.Component<
  ErrorBoundaryProps,
  ErrorBoundaryState
> {
  constructor(props: ErrorBoundaryProps) {
    super(props);
    this.state = {
      hasError: false,
      error: null,
      componentStack: "",
      copied: false,
      locale: detectFallbackLocale(props.locale),
    };
  }

  static getDerivedStateFromError(error: Error): Partial<ErrorBoundaryState> {
    return {
      hasError: true,
      error,
    };
  }

  componentDidCatch(error: Error, info: React.ErrorInfo): void {
    this.setState({
      error,
      componentStack: info.componentStack ?? "",
    });
    // eslint-disable-next-line no-console
    console.error("[AgentDesk ErrorBoundary]", error, info.componentStack);
  }

  handleReload = (): void => {
    try {
      window.location.reload();
    } catch {
      this.setState({ hasError: false, error: null, componentStack: "" });
    }
  };

  handleCopyDetails = async (): Promise<void> => {
    const { error, componentStack } = this.state;
    const payload = [
      `Error: ${error?.message ?? "Unknown render error"}`,
      error?.stack ? `\nStack:\n${error.stack}` : "",
      componentStack ? `\nComponent Stack:${componentStack}` : "",
    ]
      .filter(Boolean)
      .join("\n");
    const ok = await copyTextSafe(payload);
    if (ok) {
      this.setState({ copied: true });
      setTimeout(() => {
        this.setState({ copied: false });
      }, 2000);
    }
  };

  render(): React.ReactNode {
    if (!this.state.hasError) {
      return this.props.children;
    }

    const { error, componentStack, copied, locale } = this.state;
    const t = (key: Parameters<typeof translate>[1]) => translate(locale, key);

    return (
      <div className="flex h-screen w-screen flex-col items-center justify-center bg-[#0d1017] p-6 text-slate-100">
        <div className="w-full max-w-xl rounded-2xl border border-rose-500/40 bg-[#141824] p-6 shadow-2xl">
          <div className="flex items-start justify-between gap-3">
            <div className="flex items-start gap-3">
              <div className="mt-0.5 flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-rose-500/15 text-rose-400 ring-1 ring-rose-500/35">
                <AlertOctagon className="h-5 w-5" />
              </div>
              <div>
                <h1 className="text-base font-semibold text-slate-100">
                  {t("errorBoundary.title")}
                </h1>
                <p className="mt-1 text-xs leading-relaxed text-slate-400">
                  {t("errorBoundary.subtitle")}
                </p>
              </div>
            </div>

            <div className="flex shrink-0 rounded-lg border border-slate-700/70 bg-[#0d1017] p-0.5 text-[10px]">
              <button
                type="button"
                onClick={() => this.setState({ locale: "en" })}
                className={`rounded px-2 py-0.5 font-medium ${
                  locale === "en"
                    ? "bg-indigo-600 text-white"
                    : "text-slate-400 hover:text-white"
                }`}
              >
                EN
              </button>
              <button
                type="button"
                onClick={() => this.setState({ locale: "th" })}
                className={`rounded px-2 py-0.5 font-medium ${
                  locale === "th"
                    ? "bg-indigo-600 text-white"
                    : "text-slate-400 hover:text-white"
                }`}
              >
                TH
              </button>
            </div>
          </div>

          <div className="mt-4">
            <div className="mb-1 text-[10px] font-semibold uppercase tracking-wider text-slate-500">
              {t("errorBoundary.detailsLabel")}
            </div>
            <pre className="max-h-52 overflow-auto rounded-xl border border-rose-500/25 bg-[#090b10] p-3 font-mono text-[11px] leading-relaxed text-rose-200 whitespace-pre-wrap break-words">
              {error?.message || "Unknown error"}
              {componentStack ? `\n${componentStack.trim()}` : ""}
            </pre>
          </div>

          <div className="mt-5 flex flex-wrap items-center justify-end gap-2">
            <button
              type="button"
              onClick={() => void this.handleCopyDetails()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-[#1a2030] px-3.5 py-2 text-xs font-medium text-slate-200 transition hover:border-indigo-500/60 hover:text-white"
            >
              {copied ? (
                <>
                  <Check className="h-3.5 w-3.5 text-emerald-400" />
                  <span className="text-emerald-300">
                    {t("errorBoundary.copied")}
                  </span>
                </>
              ) : (
                <>
                  <Copy className="h-3.5 w-3.5" />
                  <span>{t("errorBoundary.copyDetails")}</span>
                </>
              )}
            </button>

            <button
              type="button"
              onClick={this.handleReload}
              className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-4 py-2 text-xs font-semibold text-white transition hover:bg-indigo-500"
            >
              <RotateCw className="h-3.5 w-3.5" />
              <span>{t("errorBoundary.reload")}</span>
            </button>
          </div>
        </div>
      </div>
    );
  }
}

interface MarkdownErrorBoundaryProps {
  content: string;
  rawFallbackLabel: string;
  children: React.ReactNode;
}

interface MarkdownErrorBoundaryState {
  hasError: boolean;
}

export class MarkdownErrorBoundary extends React.Component<
  MarkdownErrorBoundaryProps,
  MarkdownErrorBoundaryState
> {
  constructor(props: MarkdownErrorBoundaryProps) {
    super(props);
    this.state = { hasError: false };
  }

  static getDerivedStateFromError(): MarkdownErrorBoundaryState {
    return { hasError: true };
  }

  componentDidUpdate(prevProps: MarkdownErrorBoundaryProps): void {
    if (this.state.hasError && prevProps.content !== this.props.content) {
      this.setState({ hasError: false });
    }
  }

  componentDidCatch(error: Error): void {
    // eslint-disable-next-line no-console
    console.warn("[MarkdownErrorBoundary] Falling back to raw text:", error);
  }

  render(): React.ReactNode {
    if (this.state.hasError) {
      return (
        <div className="space-y-1.5">
          <div className="inline-flex items-center gap-1 rounded-md border border-amber-500/35 bg-amber-500/10 px-2 py-0.5 text-[10px] font-medium text-amber-200">
            <AlertTriangle className="h-3 w-3 shrink-0 text-amber-400" />
            <span>{this.props.rawFallbackLabel}</span>
          </div>
          <pre className="whitespace-pre-wrap break-words font-sans text-xs leading-relaxed text-slate-200">
            {this.props.content}
          </pre>
        </div>
      );
    }
    return this.props.children;
  }
}
