# AgentDesk — Finalized Design Specification

> Derived from `PROMPT.md` and finalized via `/grill-me` on 2026-12-08.
> Project directory: `rowboat-bot` | App name: **AgentDesk** (`com.agentdesk.app`)

---

## 1. Environment & Verified CLI Capabilities (macOS Dev Host)

- **Host toolchain detected:** `node v23.11.0`, `npm 10.9.2`, `git 2.50.1`. `rustc`/`cargo` not yet installed (install via `rustup` before building Tauri).
- **Installed CLIs:**
  - `claude` v2.1.339 (`/Users/aum/.local/bin/claude`)
    - Supports `-p --output-format stream-json --input-format stream-json --verbose`, `--include-partial-messages`, `--model`, `--append-system-prompt`, `--resume <session-id>`, `--fork-session`, `--add-dir`, `--permission-mode`, `--permission-prompts host`, `--allowedTools`, `--disallowedTools`, `--tools`, `--restricted`.
    - Subcommands: `claude auth status`, `claude auth login`, `claude mcp list|add|add-json|remove|get`.
  - `agy` v1.5.24 (`/Users/aum/.local/bin/agy`)
    - Supports `agy acp --stdio` (Agent Client Protocol JSON-RPC over stdio; flags: `--add-dir`, `--agent`, `--sandbox`, `--login`) and headless `agy -p --output-format stream-json --input-format stream-json` (`--resume`/`--conversation`, `--model`, `--mode`, `--sandbox`).
    - Subcommands: `agy usage --json`, `agy mcp list|add|remove|enable|disable`, `agy models`, `agy agents`.
    - **Important:** `agy` does not expose `--append-system-prompt`; pass agent role prompt at session start / first turn (and use workspace `AGENTS.md` for persistent memory) without modifying any CLI binary or config files.
  - `gemini` CLI: not installed on dev host (implement adapter behind `Backend` trait + test via mocked streams).

---

## 2. Settled Design Decisions

### 2.1 Desktop Stack & Packaging
- **Framework:** Tauri 2 (Rust backend) + React + TypeScript + Tailwind CSS.
- **Database:** SQLite (`rusqlite` / SQLx in Rust), stored in standard OS app-data directory:
  - Windows: `%APPDATA%\AgentDesk\agentdesk.db`
  - macOS: `~/Library/Application Support/AgentDesk/agentdesk.db`
  - Linux: `~/.local/share/AgentDesk/agentdesk.db`
- **Packaging:** Windows first (`.msi` / NSIS `.exe` via Windows build scripts + GitHub Actions workflow), with macOS/Linux dev & build support.

### 2.2 Branding & Naming
- App name & window title: **AgentDesk** (bundle ID `com.agentdesk.app`); repo/folder stays `rowboat-bot`.
- Strictly **no** "Claude", "Claude Code", "Anthropic", "Gemini", or "Google" in the app name, icon, or logo. Plain descriptive text (e.g. "Runs Claude Code") is allowed.

### 2.3 Internationalization (i18n) & UI
- **Bilingual UI (English / Thai)** switchable from day one (Settings + quick toggle), with dark theme by default.
- **3-column layout:** Left sidebar (Agents, Direct Threads, Shared Channels, Inbox, Settings/Compliance) | Main chat pane (streaming markdown, code blocks, attachments, Stop, Retry, Fork, Approval cards) | Right panel (`Activity` / `Memory` / `Files` tabs).
- `Ctrl+K` / `Cmd+K` command palette, keyboard shortcuts, and Backend Status Bar (CLI installed?, version, logged in?, rate-limit/quota state).

### 2.4 Backend Architecture & Adapters
All model access flows through a Rust `BackendAdapter` trait spawning official CLIs as child processes (each CLI runs its own agent loop; AgentDesk sends tasks in and renders events out):
1. **Claude Code adapter (Milestone 1):** Detects `claude` on PATH, spawns headless `stream-json` bidirectional session, parses streaming text/thinking/tool calls/tool results/usage/cost/rate-limit events, handles host permission prompts (`control_request` / `control_response`), supports `--resume` and `--fork-session`.
2. **Google `agy` adapter (Milestone 2):** Detects `agy` on PATH, prefers `agy acp --stdio` (ACP JSON-RPC including `session/request_permission`), with documented headless `agy -p --output-format stream-json` fallback. Reads quota via `agy usage --json`.
3. **Optional API-key adapter (Milestone 3, OFF by default):** Direct Anthropic Console / Google AI Studio API keys stored in OS Keychain / Windows Credential Manager (never plaintext SQLite). Recommended via UI banner for heavy automation.
4. **Optional Gemini CLI adapter (Milestone 3):** Conforms to `BackendAdapter` using `GEMINI_API_KEY`, verified with mock-stream unit tests.

### 2.5 Hard Compliance Rules & Two-Layer Sandbox
Enforced in Rust code + covered by automated unit tests:
- **Zero credential touching:** Hard-block reading, copying, parsing, storing, or forwarding any CLI credential/token/OAuth path (`~/.claude/*credentials*`, `~/.claude.json` auth fields, `~/.config/claude*`, `~/.gemini/*`, `~/.antigravity/*`, OS credential caches) across File APIs, Memory APIs, Attachment copier, and Approval Gate.
- **No direct model API calls with subscription credentials**, no header spoofing, no using CLIs as raw model proxies, no patching/modifying CLI binaries or login methods.
- **Personal single-user only:** No multi-account rotation, pooling, or serving external users.
- **Two-layer workspace isolation (no Docker required):**
  - Layer 1 (AgentDesk): Strict canonical path containment to the agent's workspace root + hard-blocked credential deny-list in File/Memory/Attachment APIs and Approval Gate filter.
  - Layer 2 (CLI): Launch with `cwd = <workspace>`, `--add-dir <workspace>`, and tool/permission/sandbox flags (`--restricted`, `--disallowedTools`, `--allowedTools`, `--permission-mode` for `claude`; `--sandbox` for `agy`).
- **Rate-limit handling:** Detect CLI usage/rate-limit responses, immediately pause that agent, display reset time, and NEVER run automatic retry loops or account switching.
- **Settings → Compliance page:** Lists all compliance rules + links to current Anthropic and Google terms.

### 2.6 Approval Gate & Autonomous Mode
- **Default mode:**
  - Read-only tools (`Read`, `Glob`, `Grep`, `LS`, `WebSearch`, `WebFetch` when toggled on) can be auto-approved per agent.
  - Side-effect actions (`Edit`, `Write`, `Bash`/`Shell`, MCP writes, deletes) always show an Approve / Deny card per call (no blanket "Always allow" button in standard mode).
- **Autonomous mode (per-agent toggle, OFF by default):**
  - Explicit per-agent switch allowing the agent to auto-approve tool calls without prompting (clearly badged in the chat header).
  - **Compliance Path Guard ALWAYS stays active** even in autonomous mode: any tool request targeting blocked credential/OAuth paths or writes outside the workspace is automatically denied.
- **Automated mode (app-wide toggle in the status bar, OFF by default):** treats every agent as autonomous, skips the per-channel handoff approval and the per-project team-plan approval. The Path Guard, rate-limit pause (no retry loops), concurrency/daily caps and max delegation depth stay enforced.

### 2.7 Shared Channels & `@mention` Routing (Milestone 2)
- Each agent maintains an isolated CLI session per `(channel_id, agent_id)`.
- When an agent is invoked in a shared channel, AgentDesk injects only the delta of messages from other participants since that agent's last turn.
- `@<agent-name>` mentions are parsed only from finalized assistant turns (never streaming partials); self-mentions are ignored.
- **Max delegation depth = 3 hops** per user message (configurable in Settings); exceeding it pauses and asks the user to continue.
- Per-channel toggle: "Require user approval before agent-to-agent handoff".
- Every message is labeled with its agent name and backend.

### 2.8 Memory, Attachments & Thread Actions
- **Memory tab:** Edits the backend's native workspace notes file directly (`CLAUDE.md` for Claude Code agents, `AGENTS.md` for `agy`/other agents).
- **Attachments:** Selected files/images are validated by the Compliance Path Guard, copied into `<workspace>/.agentdesk/attachments/`, and passed to the CLI.
- **Thread controls:**
  - `Stop`: cleanly terminates the active child process (SIGTERM / Windows job-object termination, fallback kill).
  - `Retry`: re-runs the last user turn cleanly.
  - `Fork thread`: creates a new thread preserving chat history and forks the CLI session (`--fork-session` on Claude Code; new session seeded with context summary on `agy`).

### 2.9 Scheduler, Usage Caps & Inbox (Milestone 3)
- **Concurrency cap:** Default **2** concurrent subscription CLI sessions (user-configurable).
- **Daily scheduled-task cap:** Default **5 runs/day** app-wide (configurable 1–20; raising above 5 displays a banner recommending the API-key adapter for heavy automation).
- **Missed runs:** Skipped if the app was closed (no catch-up bursts).
- **Limit/cap behavior:** Pause execution, never retry-loop, and log an entry in the in-app **Inbox** + thread.

### 2.10 Notifications, System Tray & Login *(Updated per User Clarification)*
- **Strictly NO external notification/messaging bots:** Zero Telegram, LINE, WhatsApp, Discord, Slack, email, SMS, or webhook bots or SDK dependencies (verified by dependency check/test).
- **Local PC/Laptop OS notifications ALLOWED:** Native desktop notifications (via Tauri notification plugin), toggleable per event in Settings (Approval needed, Scheduled task completed, Rate limit hit), alongside in-app unread badges and agent status dots.
- **System Tray (optional):** User-configurable close behavior (minimize quietly to System Tray so scheduled tasks continue running, or quit immediately). Quitting always cleanly terminates all child CLI processes.
- **Login flow:** Clicking "Sign in" opens a native OS terminal (`Windows Terminal`/`PowerShell` on Windows, `Terminal.app` on macOS) running `claude` / `agy acp --login` so authentication happens strictly through the CLI's own flow.

---

## 3. Execution Milestones

### Milestone 1 — Core App + Compliance + Claude Code E2E
1. Install Rust toolchain (`rustup`) on dev machine & scaffold Tauri 2 + React + TS + Tailwind + EN/TH i18n.
2. SQLite schema & migrations (`agents`, `channels`, `threads`, `messages`, `channel_agent_sessions`, `activity_log`, `schedules`, `inbox`, `settings`).
3. Compliance module (credential/workspace path guard, concurrency limiter, rate-limit pause tracker, banned-dependency audit) + comprehensive Rust unit tests.
4. `BackendAdapter` trait + full **Claude Code adapter** (`stream-json` parser, bidirectional approval gate, autonomous mode with compliance guard, `--resume`, `--fork-session`, Stop/Retry, auth status + native terminal login launcher) + parser unit tests.
5. 3-column dark UI: Left sidebar (Agents + "+ New agent" wizard + Direct Threads + Settings/Compliance), Main Chat pane (streaming, markdown/code, attachments, Approve/Deny cards, Stop/Retry/Fork), Right panel (Activity log with filter/search/JSON export, Memory `CLAUDE.md`/`AGENTS.md` editor, workspace Files browser), `Ctrl+K` command palette, local OS notification + System Tray toggle.

### Milestone 2 — `agy` ACP Adapter + Multi-Agent Shared Channels
1. **`agy` adapter:** ACP stdio JSON-RPC client (`agy acp --stdio`) with permission request/response handling + `agy -p --output-format stream-json` fallback + `agy usage --json` quota check + parser unit tests.
2. **Shared Channels:** Multi-agent channel CRUD, per-`(channel, agent)` session tracking, delta context injection, `@mention` parser & router with max-hops guard and optional manual handoff approval.
3. **Backend Status Bar:** Live CLI detection, version, auth status, and usage-limit state for all adapters.

### Milestone 3 — Skills/MCP + Scheduler/Inbox + Optional Backends + Packaging
1. **Skills & MCP UI:** Manage Claude Code and `agy` MCP servers and skills folders strictly via `claude mcp ...` / `agy mcp ...` CLI commands.
2. **Scheduled Tasks & Inbox:** Cron scheduler with daily/concurrency caps, missed-run skip policy, rate-limit pause, API-key banner, and Inbox view.
3. **Optional Adapters:** API-key adapter (Anthropic Console + Google AI Studio via OS Keychain, off by default) + Gemini CLI adapter (with mock-stream unit tests).
4. **Deliverables & Packaging:** Complete `README.md` (setup, CLI login, "How AgentDesk stays within the providers' terms"), Windows installer build scripts + GitHub Actions CI workflow (`.msi` / NSIS `.exe`).
