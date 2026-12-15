# AgentDesk

**AgentDesk** is a local-first desktop workspace for personal AI agents that runs official, locally installed CLIs — **Claude Code** (`claude`), **Antigravity CLI** (`agy`), and optionally **Gemini CLI** (`gemini`) — as isolated child processes inside your own project workspaces.

Built with **Tauri 2 (Rust)**, **React**, **TypeScript**, **Tailwind CSS**, and **SQLite**, AgentDesk gives you an OpenBot-style multi-agent workflow (agents, shared channels, `@mention` delegation, per-call approval gates, activity logs, workspace memory, skills/MCP management, and capped scheduled tasks) while staying strictly within Anthropic's and Google's terms of service — with **zero** external messaging or notification bots.

> **Agents:** read [`docs/AGENTDESK_GUIDE.md`](docs/AGENTDESK_GUIDE.md) for every feature, how to use it, the MCP tools and the rules you run under.

---

## Table of Contents

- [Quick Start & Setup](#quick-start--setup)
  - [1. Prerequisites](#1-prerequisites)
  - [2. Install Official CLIs](#2-install-official-clis)
  - [3. Sign In via Each CLI's Own Flow](#3-sign-in-via-each-clis-own-flow)
  - [4. Run in Development & Production](#4-run-in-development--production)
  - [5. Language Switching (English / Thai)](#5-language-switching-english--thai)
  - [6. Local Data Storage](#6-local-data-storage)
- [Feature Overview](#feature-overview)
- [How AgentDesk Stays Within the Providers' Terms](#how-agentdesk-stays-within-the-providers-terms)
  - [Compliance Mapping (Code & Automated Tests)](#compliance-mapping-code--automated-tests)
  - [Two-Layer Workspace Isolation](#two-layer-workspace-isolation)
  - [Provider Terms of Service](#provider-terms-of-service)
- [Windows Installer Build Guide](#windows-installer-build-guide)
  - [Local Build (PowerShell)](#local-build-powershell)
  - [GitHub Actions CI & Releases](#github-actions-ci--releases)
- [Verification & Tests](#verification--tests)

---

## Quick Start & Setup

### 1. Prerequisites

| Tool | Required Version | Notes |
| --- | --- | --- |
| **Node.js & npm** | Node.js `>= 20`, npm `>= 10` | Frontend build (`Vite` + `TypeScript`) and Tauri CLI |
| **Rust & Cargo** | Stable toolchain (`rustup`) | Tauri 2 desktop backend, SQLite, CLI process management |
| **Windows: WebView2 & Build Tools** | Microsoft Edge WebView2 Runtime + Visual Studio C++ Build Tools | WebView2 is preinstalled on Windows 11 and modern Windows 10; install the Evergreen Runtime if missing |
| **macOS** *(dev/build)* | Xcode Command Line Tools (`xcode-select --install`) | Required by Tauri / Rust linker |
| **Linux** *(dev/build)* | Standard Tauri 2 system libraries (`libwebkit2gtk-4.1-dev`, `libssl-dev`, `librsvg2-dev`, `patchelf`) | See [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) |

### 2. Install Official CLIs

AgentDesk **never bundles, patches, or modifies** any provider CLI. Install the official CLIs directly from their publishers and make sure they are available on your `PATH`:

- **Claude Code (`claude`)** — [Official Claude Code documentation](https://docs.anthropic.com/en/docs/claude-code/overview)
  - **Windows (PowerShell):**
    ```powershell
    irm https://claude.ai/install.ps1 | iex
    ```
  - **macOS / Linux:**
    ```bash
    curl -fsSL https://claude.ai/install.sh | bash
    ```
  - Verify: `claude --version`

- **Antigravity CLI (`agy`)** — [Official Antigravity documentation](https://antigravity.google)
  - Install from [antigravity.google](https://antigravity.google) and ensure `agy` is on your `PATH`.
  - Verify: `agy --version`

- **Gemini CLI (`gemini`, optional)** — [Official Gemini CLI repository](https://github.com/google-gemini/gemini-cli)
  - Configure with your own `GEMINI_API_KEY` environment variable or API key in Settings.

> If a CLI is not detected on `PATH`, AgentDesk's **Backend Status Bar** displays the missing status along with the official install command and documentation link.

### 3. Sign In via Each CLI's Own Flow

Authentication happens **exclusively inside each CLI's own login flow**. AgentDesk never asks for your subscription password, never handles OAuth callbacks, and never reads CLI credential files.

You can either sign in from your terminal before launching AgentDesk, or click **Sign in** in AgentDesk's Backend Status Bar to open a native OS terminal (`Windows Terminal` / `PowerShell` on Windows, `Terminal.app` on macOS):

- **Claude Code:**
  ```bash
  claude
  # or: claude auth login
  # check status: claude auth status
  ```
- **Antigravity CLI (`agy`):**
  ```bash
  agy acp --login
  # check quota: agy usage --json
  ```
- **Optional API-Key Adapter (off by default):**
  - Open **Settings → API Keys** to store an Anthropic Console or Google AI Studio API key securely in your OS Keychain / Windows Credential Manager (never stored in plaintext SQLite).

### 4. Run in Development & Production

```bash
# 1. Install frontend dependencies
npm install

# 2. Launch AgentDesk in development mode (Vite + Tauri 2)
npm run tauri dev

# 3. Build a production desktop bundle for your current OS
npm run tauri build
```

For Windows installers (`.exe` NSIS and `.msi`), see the [Windows Installer Build Guide](#windows-installer-build-guide).

### 5. Language Switching (English / Thai)

AgentDesk ships with full **English (`EN`)** and **Thai (`TH`)** translations out of the box:

- Use the quick **`EN / TH`** toggle in the app UI, or
- Open **Settings → General → Language** to switch between English and Thai at any time. Your selection is persisted locally in SQLite.

### 6. Local Data Storage

All application state (agents, channels, threads, messages, activity logs, schedules, inbox items, and settings) is stored locally in a single SQLite database inside your standard OS app-data directory:

- **Windows:** `%APPDATA%\AgentDesk\agentdesk.db`
- **macOS:** `~/Library/Application Support/AgentDesk/agentdesk.db`
- **Linux:** `~/.local/share/AgentDesk/agentdesk.db`

---

## Feature Overview

- **3-Column Dark Workspace:**
  - **Left Sidebar:** Agents (`+ New agent` wizard), Direct Threads, Shared Channels, Inbox (with unread badge), and Settings / Compliance.
  - **Main Chat Pane:** Live streaming markdown & syntax-highlighted code blocks, safe workspace file/image attachments (copied into `<workspace>/.agentdesk/attachments/`), **Stop** (cleanly terminates the active child CLI process), **Retry**, **Fork thread** (`--fork-session` on Claude Code; context-seeded session on `agy`), and inline **Approve / Deny** cards.
  - **Right Panel:** Switchable **Activity**, **Memory**, and **Files** tabs.
  - **Keyboard Shortcuts & Status Bar:** `Ctrl+K` / `Cmd+K` command palette, `Ctrl+S` / `Cmd+S` to save memory notes, and a live **Backend Status Bar** showing CLI presence, version, login state, and quota/rate-limit status.

- **Agents & Workspaces:**
  - Each agent has a name, avatar, role prompt, backend (`Claude Code`, `agy`, optional `Gemini CLI` or `API-Key`), model, per-tool toggles, and a dedicated **workspace folder** — the only writable directory for that agent.

- **Shared Channels & `@mention` Delegation:**
  - Group multiple agents into shared channels. Each agent keeps an isolated CLI session per `(channel_id, agent_id)` and receives only the delta of messages from other participants since its last turn.
  - Mention `@<agent-name>` to assign a task; agents may also `@mention` each other to delegate work.
  - Mentions are parsed strictly from finalized assistant turns (never streaming partials), self-mentions are ignored, every message is labeled with its agent name and backend, and a configurable **hop guard (default: 3 hops)** pauses delegation chains and asks the user before continuing.
  - Optional per-channel toggle: **Require user approval before agent-to-agent handoff**.

- **Approval Gate & Autonomous Mode:**
  - **Standard Mode (default):** Read-only tools (`Read`, `Glob`, `Grep`, `LS`, and optionally `WebSearch` / `WebFetch`) can be auto-approved per agent; side-effect tools (`Edit`, `Write`, `Bash`/`Shell`, MCP writes, deletes) always display a per-call **Approve / Deny** card.
  - **Autonomous Mode (per-agent toggle, OFF by default):** Allows an individual agent to auto-approve routine workspace tool calls (clearly badged in the chat header). **AgentDesk's Compliance Path Guard remains enforced at all times** — even in Autonomous Mode, any attempt to access CLI credential/OAuth/keychain paths or write outside the workspace is automatically denied.

- **Activity Log, Workspace Memory & Files:**
  - **Activity Log:** Records every prompt, tool call, approval decision, and result with timestamp, agent, backend, and token/cost telemetry when reported. Supports filtering, search, and JSON export.
  - **Memory Tab:** Edits the backend's native workspace notes file directly (`CLAUDE.md` for Claude Code agents, `AGENTS.md` for `agy` and other agents).
  - **Files Tab:** Read-only browser for files inside the agent's workspace (all paths validated by the Compliance Path Guard).

- **Skills & MCP CLI Manager:**
  - Inspect, add, remove, and toggle MCP servers strictly through each CLI's own management commands (`claude mcp ...`, `agy mcp ...`) and browse/edit workspace skill files without hand-editing CLI credential files.

- **Scheduled Tasks & In-App Inbox:**
  - Schedule recurring cron-style agent prompts while AgentDesk is running, governed by strict compliance caps (**default: 5 scheduled runs/day** app-wide and **default: 2 concurrent CLI sessions**).
  - Missed runs while the app was closed are skipped (no catch-up bursts). Raising the daily cap above 5 shows a banner recommending the optional **API-Key adapter** for heavy automation.
  - Completed runs and rate-limit notices land in both the target thread and the in-app **Inbox**.

- **Optional API-Key Adapter (Off by Default):**
  - Supports direct **Anthropic Console** and **Google AI Studio** API keys stored securely in your OS Keychain / Windows Credential Manager (never plaintext SQLite, never returned raw to the frontend) for heavier or always-on workflows.

- **Local Desktop Notifications & Optional System Tray (Zero External Bots):**
  - **Strictly zero external notification or messaging bots:** AgentDesk contains no Telegram, LINE, WhatsApp, Discord, Slack, email, SMS, or webhook bots or SDKs (enforced by automated Rust dependency audits).
  - **Local PC/Laptop OS notifications only:** Optional native desktop alerts via Tauri's local notification plugin, individually toggleable in Settings (Approval needed, Scheduled task completed, Rate limit hit), paired with in-app unread badges and agent status dots.
  - **Optional System Tray:** Choose whether closing the window minimizes quietly to the System Tray (so scheduled tasks continue running locally) or exits immediately. Quitting cleanly terminates all active child CLI processes.

---

## Running a mech-agent-kit repo (Dispatch & Worktrees)

For a game repo that follows mech-agent-kit (`AGENTS.md`, `docs/PARALLEL.md`, `docs/STATUS.md`, `docs/tasks/`), open **Dispatch & Worktrees** in the sidebar and pick the repo's main checkout.

- **Wave & worktrees:** AgentDesk reads `docs/STATUS.md` and the task files (it never writes them) and proposes the next wave: no overlapping `Touches`, every `Depends on` merged, at most `STUDIO_SLOTS` Studio tasks, implementers within "Implementers allowed now", fewer than 4 PRs waiting. **Go** creates `../mech-wt/<task>` on the task branch, leases its Studio slot (Rojo port `3487<n>`) and, with a template agent selected, a worktree-scoped implementer whose role prompt has `T-XXX` replaced. **Remove** never uses `--force`; the branch is kept and the Studio lease is released with the worktree.
- **Pull requests:** open PRs via your own `gh` sign-in, with CI state and blockers. Merge one at a time (squash) when CI is green and there is no conflict; `claude-required` PRs also need the "reviewed" tick. Agents cannot run `gh pr merge` themselves.
- **Agents today:** turns, busy time, tokens and errors per agent; **Pause** stops new turns for an agent until resumed.
- **Daily summary:** a Thai summary of agents, tasks and PRs, added to the Inbox.

Guards that apply to every agent, autonomous mode included: no force-push, push to `main`, `git reset --hard`, `git clean -f`, `branch -D`, `gh pr merge`, `rojo upload` or Roblox Open Cloud calls. These are command-line checks, so keep GitHub branch protection on `main` as well. The Memory tab and Projects refuse to edit `AGENTS.md`/`CLAUDE.md` in such a repo. Settings → Usage caps holds the concurrency cap (set it to about 6 for 3 implementers + reviewer) and the hang watchdog. Add Roblox Studio MCP for Claude Code with scope **user** so every worktree sees it.

## How AgentDesk Stays Within the Providers' Terms

AgentDesk is designed as a **personal, single-user local GUI wrapper** around the official CLIs installed on your own computer. Every hard compliance requirement is enforced in Rust code and verified by automated unit tests on every build and CI run.

### Compliance Mapping (Code & Automated Tests)

| Compliance Rule | How AgentDesk Enforces It | Rust Implementation | Automated Unit Tests |
| --- | --- | --- | --- |
| **Zero credential or OAuth touching** | Hard-blocks reading, copying, parsing, storing, or forwarding any CLI credential/token/OAuth/SSH/keychain path (`~/.claude/*credentials*`, `~/.claude.json`, `~/.config/claude*`, `~/.gemini/*`, `~/.antigravity/*`, `%APPDATA%\Claude`, Windows Credential Manager, macOS Keychains, Linux keyrings, symlinks, and shell commands targeting them) across File APIs, Memory APIs, Attachments, and the Approval Gate. | [`src-tauri/src/compliance/path_guard.rs`](src-tauri/src/compliance/path_guard.rs) (`blocked_credential_reason`, `is_blocked_credential_path`, `check_tool_input_compliance`), [`src-tauri/src/compliance/workspace_fs.rs`](src-tauri/src/compliance/workspace_fs.rs) | `test_blocked_credential_paths_cross_platform`, `test_allowed_normal_workspace_paths`, `test_check_tool_input_compliance_blocks_credentials_and_outside_writes` |
| **Official CLIs only; never proxy or modify binaries** | Spawns the user's own `claude` (`-p --output-format stream-json --input-format stream-json --verbose --permission-prompts host`) and `agy` (`acp --stdio --sandbox --add-dir`, with documented `stream-json` fallback) child processes. Each CLI runs its own agent loop; AgentDesk never calls model endpoints with subscription credentials, never spoofs headers, never bundles/patches CLI binaries, and never passes `--dangerously-skip-permissions`. | [`src-tauri/src/backends/claude.rs`](src-tauri/src/backends/claude.rs), [`src-tauri/src/backends/claude_parser.rs`](src-tauri/src/backends/claude_parser.rs), [`src-tauri/src/backends/agy.rs`](src-tauri/src/backends/agy.rs), [`src-tauri/src/backends/agy_parser.rs`](src-tauri/src/backends/agy_parser.rs) | `backends::claude::tests::*`, `backends::claude_parser::tests::*`, `backends::agy::tests::*`, `backends::agy_parser::tests::*` |
| **CLI-native login flow only** | Clicking "Sign in" opens a native OS terminal (`Windows Terminal`/`PowerShell` or `Terminal.app`) running the CLI's own login command (`claude` / `agy acp --login`). AgentDesk never intercepts tokens or credentials. | [`src-tauri/src/backends/terminal_login.rs`](src-tauri/src/backends/terminal_login.rs), [`src-tauri/src/backends/claude.rs`](src-tauri/src/backends/claude.rs), [`src-tauri/src/backends/agy.rs`](src-tauri/src/backends/agy.rs) | `backends::terminal_login::tests::*` |
| **Strict workspace write containment** | Rejects `..` path traversal, out-of-workspace writes, and symlink escapes; enforces the Compliance Path Guard **first** on every tool permission request (`can_use_tool` / `session/request_permission`) — **even when Autonomous Mode is enabled**. | [`src-tauri/src/compliance/path_guard.rs`](src-tauri/src/compliance/path_guard.rs) (`validate_workspace_path`, `check_tool_input_compliance`), [`src-tauri/src/backends/claude.rs`](src-tauri/src/backends/claude.rs), [`src-tauri/src/backends/agy.rs`](src-tauri/src/backends/agy.rs) | `test_validate_workspace_path_containment_traversal_and_symlinks`, `test_check_tool_input_compliance_blocks_credentials_and_outside_writes` |
| **Respect rate & usage limits (zero auto-retry loops, zero account switching)** | When a CLI reports a usage or rate limit, AgentDesk immediately pauses that agent (or backend) in `UsageLimiter`, displays the reset time, refuses new runs until reset/manual clear, and never runs automatic retry loops or account rotation. | [`src-tauri/src/compliance/limits.rs`](src-tauri/src/compliance/limits.rs) (`UsageLimiter::pause_agent`, `pause_backend`, `try_acquire_session_at`), [`src-tauri/src/backends/claude.rs`](src-tauri/src/backends/claude.rs), [`src-tauri/src/backends/agy.rs`](src-tauri/src/backends/agy.rs) | `test_rate_limit_pause_refuses_runs_until_reset`, `test_backend_wide_rate_limit_pause` |
| **Personal single-user caps ("ordinary individual use")** | Enforces an RAII-backed concurrency cap (**default: 2** active subscription CLI sessions) and a UTC daily scheduled-task cap (**default: 5 runs/day**, configurable 1–20). Raising the daily cap above 5 triggers an in-app banner recommending the optional API-Key adapter. No multi-account rotation, pooling, or serving external users. | [`src-tauri/src/compliance/limits.rs`](src-tauri/src/compliance/limits.rs) (`UsageLimiter`, `SessionPermit`, `DEFAULT_CONCURRENCY_CAP`, `DEFAULT_DAILY_SCHEDULE_CAP`, `API_KEY_BANNER_THRESHOLD`) | `test_concurrency_cap_and_raii_release`, `test_daily_schedule_cap_rollover_and_api_key_banner` |
| **Delegation loop protection** | Shared-channel `@mention` routing parses only finalized turns, ignores self-mentions, and enforces a max-hops limit (default: 3) to prevent runaway agent loops. | [`src-tauri/src/compliance/mention.rs`](src-tauri/src/compliance/mention.rs) | `compliance::mention::tests::*` |
| **Zero external messaging / notification-bot SDKs** | Audits both `src-tauri/Cargo.toml` and `package.json` against a comprehensive deny-list of messaging/bot SDKs (`telegram`, `teloxide`, `telegraf`, `@line/bot-sdk`, `whatsapp`, `discord`, `slack`, `twilio`, `nodemailer`, `sendgrid`, `lettre`, `pushover`, `firebase-admin`, `web-push`, etc.). | [`src-tauri/src/compliance/deps_audit.rs`](src-tauri/src/compliance/deps_audit.rs) (`audit_cargo_toml`, `audit_package_json`, `BANNED_BOT_DEPENDENCIES`) | `test_real_cargo_toml_has_zero_messaging_or_bot_sdks`, `test_real_package_json_has_zero_messaging_or_bot_sdks`, `test_audit_helpers_catch_synthetic_violations` |
| **Clean branding (no provider trademarks in app identity)** | Verifies `tauri.conf.json` (`productName`, `identifier`, window titles) contains none of `claude`, `anthropic`, `gemini`, or `google`. Plain descriptive text inside the UI (e.g., "Runs Claude Code") is used instead. | [`src-tauri/src/compliance/deps_audit.rs`](src-tauri/src/compliance/deps_audit.rs) (`audit_tauri_conf`, `FORBIDDEN_TRADEMARKS`) | `test_real_tauri_conf_has_zero_forbidden_provider_trademarks`, `test_audit_helpers_catch_synthetic_violations` |

### Two-Layer Workspace Isolation

AgentDesk isolates each agent without requiring Docker:

1. **Layer 1 (AgentDesk Rust Compliance Guard):** Canonical path validation (`validate_workspace_path`) and cross-platform credential deny-list (`blocked_credential_reason` / `check_tool_input_compliance`) run on every File API call, Memory API call, Attachment copy, and CLI tool permission request (`can_use_tool` / `session/request_permission`).
2. **Layer 2 (Official CLI Sandbox Flags):** Each CLI child process is launched with `cwd = <workspace>` and its documented isolation flags (`--add-dir <workspace>`, `--permission-prompts host`, `--permission-mode`, `--allowedTools` / `--disallowedTools` / `--restricted` for `claude`; `--sandbox` and `--add-dir <workspace>` for `agy`).

### Provider Terms of Service

You can review all compliance rules and links directly inside the app under **Settings → Compliance**, or visit the providers' official terms pages:

- **Anthropic Consumer Terms of Service:** https://www.anthropic.com/legal/consumer-terms
- **Anthropic Commercial Terms of Service:** https://www.anthropic.com/legal/commercial-terms
- **Anthropic Usage Policy:** https://www.anthropic.com/legal/aup
- **Google Terms of Service:** https://policies.google.com/terms
- **Google Gemini API / AI Studio Terms:** https://ai.google.dev/gemini-api/terms

---

## Windows Installer Build Guide

AgentDesk targets Windows first and produces both **NSIS Setup (`.exe`)** and **Windows Installer (`.msi`)** packages via Tauri 2.

### Local Build (PowerShell)

1. Ensure **Node.js**, **Rust (`rustup`)**, **Visual Studio C++ Build Tools**, and **Microsoft Edge WebView2 Runtime** are installed.
2. Open PowerShell in the repository root and run:

   ```powershell
   # Run full TypeScript + Vitest + Rust compliance & unit test suite
   .\scripts\check-all.ps1

   # Verify prerequisites, run tests, and build NSIS (.exe) + MSI (.msi) installers
   .\scripts\build-windows.ps1
   ```

   Optional flags for `scripts\build-windows.ps1`:
   - `-SkipTests` — Skip `npm test` and `cargo test` for faster local packaging iterations.
   - `-SkipInstall` — Skip automatic `npm ci` / `npm install` check when `node_modules` is already populated.

3. Built Windows installers are written to:
   - **NSIS installer (`.exe`):** `src-tauri\target\release\bundle\nsis\AgentDesk_<version>_x64-setup.exe`
   - **MSI installer (`.msi`):** `src-tauri\target\release\bundle\msi\AgentDesk_<version>_x64_en-US.msi`

### GitHub Actions CI & Releases

The repository includes [`.github/workflows/release-windows.yml`](.github/workflows/release-windows.yml), which runs automatically on:

- **Pull Requests** to `main` / `master` — runs the `verify` job (`npm ci`, `npm run build`, `npm test`, and `cargo test`, including compliance, banned-dependency, and trademark audits) and verifies the Windows bundle build.
- **Manual Runs (`workflow_dispatch`)** — runs `verify` followed by `build-windows` on `windows-latest` and uploads `.exe` (NSIS) and `.msi` installer artifacts.
- **Version Tags (`v*`, e.g., `v0.1.0`)** — runs `verify`, builds the Windows `.exe` and `.msi` installers on `windows-latest`, uploads workflow artifacts, and creates a draft GitHub Release with the installers attached.

---

## Verification & Tests

Run the full verification suite on macOS, Linux, or Windows:

```bash
# Frontend typecheck + production build
npm run build

# Frontend Vitest suite
npm test

# Rust compile check + full unit & compliance test suite
cargo check --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml
```

On Windows, you can run all four checks in one command with:

```powershell
.\scripts\check-all.ps1
```
