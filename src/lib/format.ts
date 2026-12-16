import type { AgentStatus, BackendKind, Locale } from "@/types/ipc";

export interface AvatarPreset {
  emoji: string;
  bgClass: string;
  ringClass: string;
}

export const AVATAR_PRESETS: AvatarPreset[] = [
  { emoji: "⚡", bgClass: "bg-indigo-500/20 text-indigo-300", ringClass: "ring-indigo-500/40" },
  { emoji: "🛠️", bgClass: "bg-emerald-500/20 text-emerald-300", ringClass: "ring-emerald-500/40" },
  { emoji: "🧭", bgClass: "bg-sky-500/20 text-sky-300", ringClass: "ring-sky-500/40" },
  { emoji: "🔍", bgClass: "bg-amber-500/20 text-amber-300", ringClass: "ring-amber-500/40" },
  { emoji: "📐", bgClass: "bg-violet-500/20 text-violet-300", ringClass: "ring-violet-500/40" },
  { emoji: "🧪", bgClass: "bg-teal-500/20 text-teal-300", ringClass: "ring-teal-500/40" },
  { emoji: "📝", bgClass: "bg-rose-500/20 text-rose-300", ringClass: "ring-rose-500/40" },
  { emoji: "🛡️", bgClass: "bg-cyan-500/20 text-cyan-300", ringClass: "ring-cyan-500/40" },
];

export function parseAvatar(raw: string): { emoji: string; colorIdx: number } {
  if (!raw) return { emoji: "⚡", colorIdx: 0 };
  const parts = raw.split("|");
  if (parts.length === 2) {
    const idx = Number.parseInt(parts[1], 10);
    return {
      emoji: parts[0] || "⚡",
      colorIdx: Number.isFinite(idx) && idx >= 0 && idx < AVATAR_PRESETS.length ? idx : 0,
    };
  }
  const presetIndex = AVATAR_PRESETS.findIndex((p) => p.emoji === raw);
  return {
    emoji: raw,
    colorIdx: presetIndex >= 0 ? presetIndex : 0,
  };
}

export function encodeAvatar(emoji: string, colorIdx: number): string {
  return `${emoji}|${colorIdx}`;
}

export function getAvatarStyle(raw: string): { emoji: string; bgClass: string; ringClass: string } {
  const { emoji, colorIdx } = parseAvatar(raw);
  const preset = AVATAR_PRESETS[colorIdx] ?? AVATAR_PRESETS[0];
  return {
    emoji,
    bgClass: preset.bgClass,
    ringClass: preset.ringClass,
  };
}

export function getStatusDotClass(status: AgentStatus): string {
  switch (status) {
    case "running":
      return "bg-emerald-400 animate-pulse shadow-[0_0_8px_rgba(52,211,153,0.7)]";
    case "waiting_approval":
      return "bg-amber-400 animate-pulse shadow-[0_0_8px_rgba(251,191,36,0.7)]";
    case "rate_limited":
      return "bg-rose-400";
    case "error":
      return "bg-red-500";
    case "idle":
    default:
      return "bg-slate-500";
  }
}

export function getBackendShortLabel(backend: BackendKind): string {
  switch (backend) {
    case "claude_code":
      return "Claude Code";
    case "agy":
      return "agy";
    case "gemini_cli":
      return "Gemini CLI";
    case "api_key":
      return "API Key";
  }
}

export function getBackendBadgeClass(backend: BackendKind): string {
  switch (backend) {
    case "claude_code":
      return "bg-indigo-500/15 text-indigo-300 border-indigo-500/30";
    case "agy":
      return "bg-cyan-500/15 text-cyan-300 border-cyan-500/30";
    case "gemini_cli":
      return "bg-sky-500/15 text-sky-300 border-sky-500/30";
    case "api_key":
      return "bg-amber-500/15 text-amber-300 border-amber-500/30";
  }
}

export function getMemoryFileNameForBackend(backend: BackendKind): string {
  return backend === "claude_code" ? "CLAUDE.md" : "AGENTS.md";
}

export function formatTimeShort(iso: string, locale: Locale): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString(locale === "th" ? "th-TH" : "en-US", {
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function formatDateTime(iso: string, locale: Locale): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(locale === "th" ? "th-TH" : "en-US", {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function formatCountdown(resetAtIso: string | null, nowMs: number): string | null {
  if (!resetAtIso) return null;
  const target = new Date(resetAtIso).getTime();
  if (Number.isNaN(target)) return null;
  const diffSec = Math.max(0, Math.floor((target - nowMs) / 1000));
  if (diffSec === 0) return "0m 00s";
  const hours = Math.floor(diffSec / 3600);
  const mins = Math.floor((diffSec % 3600) / 60);
  const secs = diffSec % 60;
  if (hours > 0) {
    return `${hours}h ${String(mins).padStart(2, "0")}m ${String(secs).padStart(2, "0")}s`;
  }
  return `${mins}m ${String(secs).padStart(2, "0")}s`;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function formatCost(costUsd: number | null): string | null {
  if (costUsd === null || costUsd === undefined) return null;
  if (costUsd < 0.0001) return "<$0.0001";
  if (costUsd < 0.01) return `$${costUsd.toFixed(4)}`;
  return `$${costUsd.toFixed(3)}`;
}

export function formatTokens(n: number): string {
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  return String(n);
}

export function compactPath(path: string, maxLen = 36): string {
  if (path.length <= maxLen) return path;
  const parts = path.split(/[\\/]/).filter(Boolean);
  if (parts.length <= 2) return `…${path.slice(-(maxLen - 1))}`;
  return `…/${parts.slice(-2).join("/")}`;
}

/** Agent model for display: `claude-opus-5-5:medium` -> `claude-opus-5-5 · medium`, empty -> `default`. */
const EFFORT_SUFFIX = /[-:](minimal|low|medium|high|xhigh|max)$/i;

/**
 * Short model label: family/version + effort, e.g. "gemini-4-neon-xhigh" -> "Neon | XHIGH",
 * "claude-opus-5-5:medium" -> "Opus 5.5 | MEDIUM". Unknown ids fall back to a tidied id.
 */
export function formatAgentModel(model: string | null | undefined): string {
  let m = (model ?? "").trim();
  if (!m) return "default";
  let effort = "";
  const e = EFFORT_SUFFIX.exec(m);
  if (e) {
    effort = e[1].toUpperCase();
    m = m.slice(0, e.index);
  }
  // Drop the vendor prefix ("claude-", "gemini-4-", "gpt-" stays meaningful so keep it).
  m = m.replace(/^claude-/i, "").replace(/^gemini-\d+(\.\d+)?-/i, "");
  // Join version digits with dots and capitalise words: "opus-5-5" -> "Opus 5.5".
  const name = m
    .split("-")
    .reduce<string[]>((parts, tok) => {
      const prev = parts[parts.length - 1];
      if (/^\d+$/.test(tok) && prev && /^\d+(\.\d+)*$/.test(prev)) {
        parts[parts.length - 1] = `${prev}.${tok}`;
      } else {
        parts.push(/^\d/.test(tok) ? tok : tok.charAt(0).toUpperCase() + tok.slice(1));
      }
      return parts;
    }, [])
    .join(" ");
  return effort ? `${name} | ${effort}` : name;
}
