# AgentDesk: complete usage guide (for agents)

This guide tells an AI agent everything AgentDesk can do and how to use it. Read it when you:

- run **inside** AgentDesk as one of its agents (Claude Code, agy, Gemini CLI or API-key backend),
- **drive** AgentDesk from outside through its local MCP server (for example a Claude Code "Dispatcher" session),
- help the user **operate** AgentDesk, or answer questions about it.

For building, testing and packaging the app itself, see `README.md`. For the current state of the Windows work, see `../HANDOFF.md`.

Facts here come from the source code (December 2026, branch `fix/wave1-orchestration`). When the code and this guide disagree, the code wins.

---

## Contents

1. [What AgentDesk is](#1-what-agentdesk-is)
2. [Core concepts](#2-core-concepts)
3. [Setup and starting the app](#3-setup-and-starting-the-app)
4. [Screen layout](#4-screen-layout)
5. [Features and how to use them](#5-features-and-how-to-use-them)
6. [If you are an agent running inside AgentDesk](#6-if-you-are-an-agent-running-inside-agentdesk)
7. [Driving AgentDesk over MCP](#7-driving-agentdesk-over-mcp)
8. [Limits, defaults and guards](#8-limits-defaults-and-guards)
9. [Troubleshooting](#9-troubleshooting)
10. [Appendix: IPC commands and source map](#10-appendix-ipc-commands-and-source-map)

---

## 1. What AgentDesk is

AgentDesk is a local, single-user desktop app (Tauri 2 + Rust + React + SQLite) that runs the **official CLIs** installed on the user's computer as child processes:

| Backend id | CLI | Notes |
| --- | --- | --- |
| `claude_code` | `claude` (Claude Code) | Headless `stream-json` session; permissions are routed to AgentDesk. |
| `agy` | `agy` (Antigravity CLI) | `agy acp --stdio --sandbox --add-dir <workspace>`; `stream-json` fallback. |
| `gemini_cli` | `gemini` (Gemini CLI) | Optional; shown only when installed or used. Uses the user's `GEMINI_API_KEY`. |
| `api_key` | none (direct API) | Optional adapter, **off by default**. Anthropic Console / Google AI Studio keys kept in the OS keychain. |

AgentDesk never bundles or patches a CLI, never reads CLI credentials, never calls model APIs with subscription credentials, and never retries automatically after a rate limit. Each CLI runs its own agent loop. AgentDesk adds workspaces, approvals, channels, projects, schedules, logs and orchestration around it.

---

## 2. Core concepts

| Concept | Meaning |
| --- | --- |
| **Agent** | A named persona: avatar, role prompt, backend, model, **workspace folder**, tool toggles, approval mode. |
| **Workspace** | The one folder an agent may write to. All file access is checked against it. |
| **Direct thread** | A 1:1 conversation between the user and one agent. It keeps its own CLI session (resumable, forkable). |
| **Shared channel** | A group chat with several agents. Agents are addressed with `@mention` and may delegate to each other. |
| **Project** | A workspace + allowed CLIs + a **Team Lead** agent + shared rules + a linked shared channel. The Lead can propose and create specialist agents. |
| **Team plan** | A JSON block a Team Lead emits to create specialist agents (section 6.4). |
| **Approval** | A per-call Approve/Deny card for a tool request (unless auto-approved). |
| **Autonomous mode** | Per-agent switch that auto-approves tool calls in the workspace. The compliance guards still apply. |
| **Automated mode** | App-wide switch in the status bar. Every agent behaves as autonomous, and channel handoffs and Team Lead plans apply without asking. The guards, caps and max hops still apply. |
| **Schedule** | A cron prompt sent to an agent while the app is running. |
| **Inbox** | In-app list of schedule results, rate-limit notices, cap alerts and daily summaries. |
| **Task worktree** | A git worktree `../mech-wt/T-XXX` created for one task of a mech-agent-kit game repo (section 5.13). |

Agent statuses: `idle`, `running`, `waiting_approval`, `rate_limited`, `error`. An agent can also be **paused** from "Agents today", which blocks new turns.

---

## 3. Setup and starting the app

### 3.1 Required tools

| Tool | Needed for |
| --- | --- |
| Node.js >= 20, npm >= 10 | Frontend build, Tauri CLI |
| Rust stable (`rustup`, `cargo`) | Backend build |
| Windows: WebView2 Runtime + Visual Studio C++ Build Tools | Tauri on Windows |
| git | Always; worktrees |
| `claude` and/or `agy` (optional `gemini`) | The agents themselves (at least one) |
| `gh` (signed in with `gh auth login`) | Pull requests tab, PR merge queue |
| Game repo toolchain: `rokit` (pins `rojo`, `wally`, `selene`, `stylua`, `lune`), git LFS, Roblox Studio + Rojo plugin + Studio MCP, Blender | Only the mech-agent-kit game workflow; the game repo's `AGENTS.md` is the source of truth |

### 3.2 Start

From `D:\workshop\agentdesk`:

```powershell
powershell -ExecutionPolicy Bypass -File .\start-agentdesk.ps1             # check tools, npm install, tests, tauri dev
powershell -ExecutionPolicy Bypass -File .\start-agentdesk.ps1 -SkipTests  # faster
```

Or from `agent-desk/`: `npm install`, then `npm run tauri dev`. The dev frontend runs at `http://localhost:1420/`. Opening that URL in a normal browser shows a **mock** UI ("Browser preview mode"); live CLI sessions only work in the desktop window.

If `cargo` is "missing" although it is installed, the shell was opened before `~/.cargo/bin` was added to PATH. Open a new terminal.

### 3.3 Sign in

Authentication only happens in each CLI's own login flow. In the status bar, click **Sign in via Terminal** next to a backend, or run it yourself:

- Claude Code: `claude` (or `claude auth login`; check with `claude auth status`)
- agy: `agy acp --login` (check with `agy usage --json`)

### 3.4 Data location

Everything (agents, threads, messages, channels, projects, schedules, inbox, activity, settings) is in one SQLite file:

- Windows `%APPDATA%\AgentDesk\agentdesk.db`
- macOS `~/Library/Application Support/AgentDesk/agentdesk.db`
- Linux `~/.local/share/AgentDesk/agentdesk.db`

API keys are in the OS keychain / Windows Credential Manager, never in SQLite.

---

## 4. Screen layout

```
+-------------+------------------------------------+------------------+
| Sidebar     | Chat pane                          | Right panel      |
| Projects    | header: agent, workspace, badges,  | Activity         |
| Shared      |   Fork, toggle right panel         | Memory           |
|  Skills     | messages (markdown, tool calls,    | Files            |
| Agents      |   approval/handoff/team-plan cards)|                  |
| Threads     | composer: attach, Send / Stop,     |                  |
| Channels    |   Retry                            |                  |
| Inbox       |                                    |                  |
| Schedules   |                                    |                  |
| Skills&MCP  |                                    |                  |
| Dispatch    |                                    |                  |
| Settings    |                                    |                  |
+-------------+------------------------------------+------------------+
| Status bar: backend pills (version, login, quota) | Active n/cap | Usage |
+---------------------------------------------------------------------+
```

---

## 5. Features and how to use them

### 5.1 Agents

**Create:** Sidebar → Agents → **New Agent** (or `Ctrl+K` → "Create New Agent").

| Field | Notes |
| --- | --- |
| Agent Name | Required. Used for `@mentions`; names with spaces are mentioned as `@"Agent Name"`. |
| Avatar | Emoji/preset. |
| Role Prompt | System instructions. For Claude Code it is passed with `--append-system-prompt`. |
| CLI Backend | `claude_code`, `agy`, `gemini_cli` (if installed), `api_key` (if enabled). |
| Model | Alias or model id the CLI accepts (`default`, `sonnet`, `opus`, …); the list comes from the CLI. |
| Workspace Folder | Required. The only writable path for this agent. |
| Allowed CLI Tools | Files Read, Files Write, Shell/Bash, Web Search & Fetch, MCP Tools. Turned into CLI flags (`--allowedTools` / `--disallowedTools` for Claude Code). |
| Auto-approve read-only tools | Read, Glob, Grep, LS and web lookups run without a card. |
| Autonomous Mode | Auto-approves everything inside the workspace. Off by default. A badge shows in the chat header. |

The wizard shows the agent's **memory file**: `CLAUDE.md` for Claude Code, `AGENTS.md` for agy, Gemini CLI and API-key agents (in the workspace root).

**Edit / delete:** hover the agent in the sidebar → Edit agent / Delete agent (deleting also deletes its threads).

### 5.2 Direct threads and chat

- **New thread:** select an agent → Direct Threads → **New Thread**, or just type in the composer.
- **Send:** `Enter`. New line: `Shift+Enter`. Starter prompts appear in an empty thread.
- **Attach files:** paperclip button. Files are copied into `<workspace>/.agentdesk/attachments/` after the path guard checks them.
- **Stop:** ends the running turn and kills the whole CLI process tree (`taskkill /T /F` on Windows).
- **Retry:** re-runs the last user turn. Rate-limit and concurrency checks happen **before** the old reply is deleted, so a refused retry loses nothing.
- **Fork:** copies the thread into a new branch. Claude Code uses `--resume … --fork-session`; agy gets a context-seeded new session.
- Messages render markdown, code, thinking blocks, tool calls with arguments/output, and token usage (`in / out`).
- Delete a thread from the sidebar (hover → Delete thread).

**Switch backend** (the ⇄ button next to the backend badge in a direct chat's header) moves the agent to another installed backend, e.g. Claude Code → agy. A confirm dialog lists what happens. Name, role, workspace and threads stay; the old CLI sessions of all its threads and channels are cleared; the model resets to the new CLI's default; memory moves to that backend's notes file. The next message in each direct thread is sent with the last 20 messages (capped at about 12,000 characters) so the new backend can continue. Channels get only the usual delta. Switching is refused while the agent is running a turn. Changing the backend in **Edit agent** does the same and shows a warning.

### 5.3 Approvals

When an agent requests a tool, AgentDesk decides in this order:

1. **Compliance guard first, always:** credential paths, writes outside the workspace and destructive commands (section 8.3) are denied with status *Blocked by Compliance Guard*. Autonomous mode cannot override this.
2. **Autonomous mode on for the agent, or Automated mode on for the app:** approve (*Auto-approved*).
3. **Read-only tool and auto-approve read-only on:** approve.
4. **Otherwise:** show a **Permission Required** card with the tool, category (Read-only / Side effect), target paths and JSON arguments. The user clicks **Approve** or **Deny** (with an optional reason). There is no "always allow" in standard mode.

While a card waits, the agent status is `waiting_approval`, and an OS notification appears if enabled. Approvals cannot be answered over MCP.

### 5.4 Shared channels and @mentions

**Create:** Sidebar → Shared Channels → **New Channel**: name, description, member agents (at least one), and the option **Require user approval before agent-to-agent handoff**.

**Use:**

- Type `@` in the composer (or click a member chip) to mention an agent. Only mentioned agents run.
- Agents may `@mention` each other in their **final** reply to delegate. Mentions inside code blocks, inline code and e-mail addresses are ignored. Self-mentions are ignored. Matching is case-insensitive and accepts `@code-reviewer` / `@code_reviewer` for "Code Reviewer".
- Each agent keeps its own CLI session per channel and receives only the **delta** of new channel messages since its last turn (format in section 6.2).
- **Hop guard:** a chain of agent-to-agent handoffs is limited to **Max Agent Delegation Depth** (default 3, per user message). Beyond that, or when the channel requires approval, an **Agent Handoff Request** card appears (*Hop n / max*, reason, excerpt) with **Approve Handoff** / **Stop Delegation**.

### 5.5 Projects and the Team Lead

**Create:** Sidebar → Projects → **New Project** (or `Ctrl+K` → "Create New Project").

| Field | Notes |
| --- | --- |
| Project Name, Short Description | |
| Workspace Folder | Locked after creation. Every agent in the project is confined to it. |
| Allowed CLIs | At least one. Specialists may only use these backends. |
| Lead CLI / Lead Model | Backend and model for the Team Lead. |
| Project Prompt / Goal | What the team should build. |
| Shared Project Rules | Written to **both** `CLAUDE.md` and `AGENTS.md` in the workspace, so every CLI follows the same rules. |
| Auto-create agents & start delegating | On: a valid team plan creates agents at once. Off: a **Team Plan Proposal** card waits for approval. |
| Launch Team Lead right after creating | Sends the project prompt to the Lead in the project channel. |

Creating a project makes a **"<Project> Lead"** agent (read + write files, no shell/web/MCP, auto-approve read-only) and a linked shared channel. The Lead's role prompt is generated from the project (goal, rules, allowed backends with models, current members, team-plan protocol) and refreshed when the team changes.

Project header actions: **Edit Project & Rules** (re-syncs rules), **Shared Skills**, **Re-run Lead** (asks the Lead to re-analyse and coordinate).

**Team Plan Proposal card:** lists the summary, proposed specialists (backend, model, tools) and initial delegations. **Approve & Create Team** creates the agents, adds them to the channel and sends the delegations; **Reject** discards the plan.

Deleting a project never deletes workspace files. It removes the linked channel and history, and optionally deletes agents used only by this project.

### 5.6 Right panel: Activity, Memory, Files

- **Activity:** every prompt, response, tool call/result, approval, rate limit, error, system and schedule event with time, agent, backend, tokens and cost. Filter by type and agent, search, **Export JSON**.
- **Memory:** edits the agent's native memory file (`CLAUDE.md` or `AGENTS.md`) in its workspace. `Ctrl+S` saves; a missing file is created on save. In a mech-agent-kit repo, editing `AGENTS.md`/`CLAUDE.md` is refused.
- **Files:** read-only browser of the agent's workspace. Blocked paths show a *Blocked* badge; large files are truncated (preview limit 512 KB).

### 5.7 Skills & MCP Manager

Sidebar → **Skills & MCP**.

- **MCP Servers tab:** list, add, remove MCP servers per backend. AgentDesk only calls the CLI's own commands (`claude mcp …`, `agy mcp …`); it never edits CLI config files. Fields: name, transport, command or URL, arguments, **scope** (`user` = every folder and git worktree, recommended for Roblox Studio MCP; `local` = this folder only). Enable/disable toggles work for agy only.
- **Workspace Skills tab:** create, edit, delete `SKILL.md` files inside the selected agent's workspace (`.claude/skills`, `.gemini/skills`, `.agents/skills`).

### 5.8 Shared Skills (all CLIs)

Sidebar → **Shared Skills**. Pick a project/workspace, then create a skill (name → folder slug, description, markdown body). **Save & Sync to All CLIs** writes it to `.agents/skills/`, `.claude/skills/` and `.gemini/skills/` in that workspace so Claude Code, agy and Gemini CLI share it. Badges show "Synced across all 3 CLIs" or "Missing on some CLIs"; **Sync All to CLIs** fixes drift. Nothing is written to `~/.claude` or `~/.gemini`.

### 5.9 Scheduled tasks and Inbox

Sidebar → **Scheduled Tasks** → **New Schedule**: task name, agent, cron expression (**5-field, UTC**; presets Daily 9:00, Every 6h, Weekdays 8:00), prompt, enabled. **Run Now** runs immediately (still counted against the caps).

- Runs only while AgentDesk is running (keep it in the tray if needed).
- Missed runs while the app was closed are **skipped**, with no catch-up burst.
- App-wide daily cap: default 5 runs/day (range 1–20). Above 5, a banner recommends the API-key adapter.
- Results land in the target thread **and** the Inbox.

**Inbox:** filter All / Unread, Mark read, Mark all read, **Open Thread**. It also receives rate-limit notices, cap alerts and the Thai daily summary.

### 5.10 Status bar and usage quota

- One pill per backend: status dot (green logged in, amber not logged in, red missing/error/rate-limited), name, version, login state, quota badge (wide windows only), **Install** button when missing, **Sign in via Terminal** when logged out.
- **Hover a Claude or agy pill** to see the remaining quota, e.g. `Remaining: 5h: 50% · weekly: 77%`. Hovering also refreshes quotas (at most every 30 s).
  - agy: read from `agy usage --json`.
  - Claude Code: taken from the `rate_limit_event` the CLI sends during each turn, so it is unknown until a Claude agent has run a turn since the app started, and is not saved across restarts.
- Refresh button: re-detects CLIs, login and quota.
- Right side: **Automated / Manual** switch, **Active n / cap** (click → Usage Caps) and **Usage: OK** or **Rate limited (countdown)**.
- **Automated mode** (click **Manual** to turn it on; it shows amber **Automated** while on, and every chat header shows the autonomous badge). Saved in Settings, off by default. While on:
  - every agent auto-approves tool calls, as if its own Autonomous mode were on;
  - `@mention` handoffs skip the channel's "Require user approval before handoff" toggle;
  - a Team Lead's team plan is applied straight away even if the project requires plan approval.
  - Still enforced: the path guard and destructive-command guard, rate-limit pauses (no retry loops), the concurrency and daily caps, and the max delegation depth (raise it in Settings if chains stop at the hop limit).
  - Requests that were already waiting when you switched it on stay waiting; answer them by hand.

### 5.11 Settings & Compliance

Sidebar → **Settings & Compliance**.

| Tab | Contents |
| --- | --- |
| General | Language EN/TH; local OS notifications (master, approval needed, scheduled task completed, rate limit hit); minimize to System Tray on close. |
| Usage Caps | Concurrency cap (default 2, 1–10); daily scheduled-task cap (default 5, 1–20); max delegation depth (default 3, 1–10); hang watchdog (default 300 s, 60–3600 s). |
| API Keys (Optional) | Enable the API-key adapter; save/remove Anthropic Console and Google AI Studio keys (stored in the OS keychain, never shown again). |
| Compliance | The six compliance rules, provider terms links, live counters (active sessions, daily runs). |

The **hang watchdog** stops a turn that produces no output for that long. Raise it for long silent builds or Studio playtests.

### 5.12 Command palette and shortcuts

- `Ctrl+K` / `Cmd+K`: command palette. Search projects, agents, channels, threads; quick actions (new project/agent/channel/thread, toggle language, open settings/API keys/inbox/schedules/Skills & MCP/compliance/usage caps, show Activity/Memory/Files). `↑↓` navigate, `Enter` select, `Esc` close.
- `Ctrl+S` / `Cmd+S`: save memory file.
- `Enter` send, `Shift+Enter` new line.
- Language: `EN / TH` toggle in the UI, or Settings → General.

### 5.13 Dispatch & Worktrees (mech-agent-kit game repos)

For a game repo that follows mech-agent-kit (`AGENTS.md`, `docs/PARALLEL.md`, `docs/STATUS.md`, `docs/tasks/T-*.md`). Sidebar → **Dispatch & Worktrees** → choose the repo's **main checkout**.

**Tab "Wave & worktrees":**

1. **Plan wave** reads `docs/STATUS.md` and the task files (read-only) and proposes the tasks that may start now, with reasons for the ones held back. Rules:
   - `Touches` of tasks running together must not overlap (a directory prefix counts as overlap);
   - every `Depends on` task is `done`/merged;
   - at most `STUDIO_SLOTS` (default 2) running tasks need Studio;
   - implementers running <= "Implementers allowed now" (default 3);
   - fewer than 4 PRs waiting for review.
   A task whose worktree already exists counts as running.
2. Pick an **Implementer template agent** (optional). Its role prompt should contain `T-XXX`, which is replaced by the task id.
3. **Go: create worktree** creates `../mech-wt/<task>` on the task branch (`task/T-XXX-<slug>`), leases a Studio slot if needed (slot *n* → Rojo port `3487n`), and, with a template, creates a new agent that works only in that worktree. Tasks owned by Claude show "run it in your Claude Code session" instead.
4. **Remove** deletes a worktree only when all work is committed (never `--force`); the branch is kept and the Studio lease is released. **Release slot** frees a lease by hand.

AgentDesk **never edits `docs/STATUS.md`**. After Go, the Dispatcher or the human marks the task in-progress and claims the Studio slot there.

**Tab "Pull requests":** open PRs through the user's `gh` login, with CI state, mergeability, blockers and review tier. **Merge** (squash, one at a time) is allowed only with green CI and no conflict. PRs tagged `claude-required`, `contract`, `security`, `save-data`, `monetization`, `networking` or `architecture` also need the **"Claude and I reviewed this"** tick. **Lane K PRs** (task lane `K` in its spec, i.e. contracts Claude writes) additionally need an **independent approved review of the current head commit**: the latest `request_review` thread for that PR and commit (title `Review PR #N T-XXX @<sha7>`) must end with `VERDICT: approved`, from an agent that is not a task agent and did not write the PR. Until then the PR shows a `lane K:` blocker and Merge is disabled; once approved it shows "Independent review: <agent> approved @<sha7>". A new push changes the head, so it needs a new review. Every merge also passes `--match-head-commit`, so GitHub refuses it if the branch moved after the check. **Update branch** brings a PR up to date. After a merge: update STATUS.md and remove the worktree.

**Tab "Agents today":** turns, busy time, tokens in/out and errors per agent. **Pause** stops new turns (a running turn finishes); **Resume** allows them again. **Daily summary (Thai)** adds a summary of agents, tasks and PRs to the Inbox.

---

## 6. If you are an agent running inside AgentDesk

### 6.1 Your environment

- Your working directory is your **workspace**. You may only write inside it. When you run in a task worktree, that worktree is your workspace (agy also gets `--add-dir` for the main repo's `.git` so commits work).
- Your role prompt is the agent's Role Prompt (or the generated Team Lead prompt). Persistent notes for you live in `CLAUDE.md` (Claude Code) or `AGENTS.md` (other backends) in the workspace root.
- Side-effect tools may need the human to approve each call. A denial is a normal outcome: adjust the plan or ask the user; do not retry the same call in a loop.
- Attachments the user sends are in `<workspace>/.agentdesk/attachments/`.
- You do **not** get the AgentDesk MCP token: the AgentDesk MCP server answers 401 to agents it spawned.

### 6.2 What you receive in a shared channel

Each turn starts with a delta block like:

```
[Shared Channel: #build-room]
You are Coder (backend: claude_code).
Channel peers you may delegate to via @mention: @Reviewer (agy), @"Docs Writer" (gemini_cli).
Only @mention a peer when handing off a task; never @mention yourself.

--- New channel messages since your last turn ---
[User]: @Coder please add the login form
[Reviewer [agy]]: ...
--- End of delta ---
```

### 6.3 Delegating with @mentions

- Write `@Name` (or `@"Name With Spaces"`) in your **final** answer to hand a task to a peer. Say clearly what they should do.
- Mentions inside code blocks or inline code are ignored, so do not put handoffs there. Mention a peer only when you want them to act.
- The chain stops at the delegation depth limit (default 3) or when the channel requires approval; the user then approves or stops the handoff.

### 6.4 Team Lead: the team-plan protocol

If you are a project's Team Lead, create specialist agents by emitting **one** fenced block tagged `agentdesk-team-plan` with JSON:

````
```agentdesk-team-plan
{
  "summary": "Short plan summary",
  "agents": [
    {
      "name": "BackendEngineer",
      "avatar": "🦀",
      "rolePrompt": "Implement core services and unit tests following the shared rules.",
      "backend": "claude_code",
      "model": "sonnet",
      "allowFileRead": true,
      "allowFileWrite": true,
      "allowShell": true,
      "allowWeb": false,
      "allowMcp": false,
      "autoApproveReadonly": true,
      "autonomousMode": false
    }
  ],
  "initialDelegations": [
    { "agentName": "BackendEngineer", "task": "Scaffold the API module" }
  ]
}
```
````

Rules:

1. At most **6** agents per plan.
2. Unique, mention-friendly names without provider brands (no "Claude", "Anthropic", "Gemini", "Google").
3. `backend` must be one of the project's allowed backends (`claude_code`, `agy`, `gemini_cli`, `api_key`; aliases like `claude` or `antigravity` are accepted). With several allowed backends, spread specialists across them.
4. `autonomousMode: false` unless the user asked; least-privilege tools.
5. snake_case keys are also accepted. Omitted fields default to read/write on, shell/web/MCP off, auto-approve read-only on.
6. An invalid block produces an error message; fix it and emit the block again.
7. Do not recreate a role an existing member covers; delegate to them with `@Name`.

### 6.5 Commands you must not run

These are refused by the guard, even in autonomous mode (details in section 8.3): force-push, push to `main`, deleting remote branches, `git reset --hard`, `git clean -f`, `git branch -D`, forced checkout or worktree removal, history rewriting, `gh pr merge`, mutating `gh api` calls, `rojo upload`, Roblox Open Cloud publish/DataStore calls, and any access to CLI credential files. Open a PR instead and let the human merge it from AgentDesk.

### 6.6 Rate limits

When your CLI reports a usage limit, AgentDesk pauses you and shows the reset time. There is no automatic retry and no account switching. Do not try to work around it; the user resumes you after the reset.

---

## 7. Driving AgentDesk over MCP

AgentDesk includes a local MCP server so an external client (for example Claude Code acting as the Dispatcher) can control it.

### 7.1 Enable it

```powershell
powershell -ExecutionPolicy Bypass -File agent-desk\scripts\setup-mcp.ps1           # create token + register in Claude Code
powershell -ExecutionPolicy Bypass -File agent-desk\scripts\setup-mcp.ps1 -Rotate   # new token
powershell -ExecutionPolicy Bypass -File agent-desk\scripts\setup-mcp.ps1 -Remove   # unregister + delete token
```

- The token (>= 32 chars) lives in the user env var `AGENTDESK_MCP_TOKEN`; the port defaults to `47821` (`AGENTDESK_MCP_PORT` to change).
- Claude Code is registered as server `agentdesk` (scope `user`) at `http://127.0.0.1:47821/mcp` with header `Authorization: Bearer ${AGENTDESK_MCP_TOKEN}`. The token is never written into `~/.claude.json`.
- After setup: open a **new** terminal, restart AgentDesk, then restart Claude Code and check `/mcp`.
- The server only starts when the token is set **when AgentDesk starts**, and only while AgentDesk is running. "ECONNREFUSED" means AgentDesk is not running or was started without the token.
- Transport: Streamable HTTP, JSON responses only, `127.0.0.1` only; Host/Origin checked; protocol versions `2025-11-25`, `2025-06-18`, `2025-03-26`.

### 7.2 Tools

| Tool | Arguments | Does |
| --- | --- | --- |
| `list_agents` | none | Agents: id, name, backend, model, workspacePath, status, autonomousMode, paused. |
| `list_threads` | `agent_id?` | Threads, optionally for one agent. |
| `get_thread_messages` | `thread_id`, `limit?` (1–200, default 20) | Last messages, oldest first. |
| `list_pending_approvals` | `thread_id?` | Approvals waiting for the human (read-only). |
| `agent_usage_summary` | none | Today's turns, tokens, cost per agent and paused state. |
| `plan_dispatch_wave` | `repo_path` | Tasks that may start now and why others are held (never writes). |
| `list_task_worktrees` | `repo_path` | `../mech-wt/T-XXX` worktrees with branch and dirty state. |
| `list_pull_requests` | `repo_path` | Open PRs with CI state, mergeability, review tier (via `gh`). |
| `dispatch_task` | `repo_path`, `task_id`, `template_agent_id?` | Same as **Go**: re-plans, creates the worktree and (with template) the agent. Does **not** start a turn. |
| `create_agent` | `name`, `backend`, `workspace_path`, `role_prompt?`, `model?`, `allow_shell?`, `allow_web?`, `allow_mcp?`, `auto_approve_readonly?` | Creates an agent (file read/write on; shell, web, MCP off unless set). Never autonomous; use Automated mode or the agent editor for that. Refuses a duplicate name and returns the existing id. The window refreshes its agent list. |
| `request_review` | `repo_path`, `pr_number`, `reviewer_agent_id`, `instructions?` | Starts a review of an open PR in a **new** thread of the reviewer, with a standard prompt that ends in `VERDICT: approved` or `VERDICT: changes requested`. **Refused when the reviewer wrote the PR**: its workspace is inside that task's `mech-wt/<task>` worktree, its name carries the task id (`agy-impl · T-003`), or it has the PR's branch checked out. Refusals are logged in Activity. |
| `send_message` | `content`, `thread_id` **or** `agent_id` | Review guard: a message that asks for a review or approval (e.g. "review PR #12", "you are the reviewer") is refused when sent into an existing thread (reviews need a fresh session) or to a task agent (implementers never review). Relaying findings ("fix these review findings") is allowed. Otherwise: starts a turn and returns at once with `threadId`, `messageId`. With `agent_id` a new thread is created. |
| `stop_thread` | `thread_id` | Stops the running turn (kills the process tree). |

`repo_path` is the absolute path of the game repo's **main checkout** (the one with `docs/STATUS.md`), not a worktree.

### 7.3 Typical loop

1. `plan_dispatch_wave(repo_path)` → pick a task from the wave.
2. `dispatch_task(repo_path, task_id, template_agent_id)` → note the new agent id.
3. `send_message(agent_id=…, content="Start T-001 …")` → note `threadId`.
4. Poll `get_thread_messages(threadId)` until the turn finishes; check `list_pending_approvals` if it stalls (the human must answer in the window).
5. `list_pull_requests(repo_path)` → tell the human which PR is ready. The human merges and updates STATUS.md.

### 7.4 Not available over MCP (by design)

Merging PRs, answering tool approvals or handoffs, editing or deleting agents, turning on an agent's Autonomous mode, deleting threads/worktrees, settings, API keys, memory files and MCP configuration. Every MCP turn still goes through pause, concurrency cap, rate limits and all compliance guards, and MCP actions are written to the Activity log.

---

## 8. Limits, defaults and guards

### 8.1 Defaults

| Setting | Default | Range |
| --- | --- | --- |
| Concurrency cap (CLI sessions at once) | 2 | 1–10 |
| Daily scheduled runs (app-wide, UTC day) | 5 | 1–20 |
| Max delegation depth (hops per user message) | 3 | 1–10 |
| Hang watchdog (no-output timeout) | 300 s | 60–3600 s |
| Automated mode | off | on / off |
| Team plan size | 6 agents | fixed |
| `STUDIO_SLOTS` (if STATUS.md does not say) | 2 | from STATUS.md |
| Implementers allowed now (if STATUS.md does not say) | 3 | from STATUS.md |
| PRs waiting before dispatch stops | 4 | fixed |
| MCP port | 47821 | `AGENTDESK_MCP_PORT` |
| Rate-limit pause without a reset time | 15 min | fixed |

For the mech game workflow, set the concurrency cap to about 6 (3 implementers + reviewer) and the watchdog longer than the longest playtest.

### 8.2 Path guard

Applied to file APIs, memory, attachments and every tool request:

- Writes must stay inside the workspace; `..` traversal and symlink escapes are rejected.
- Credential and OAuth locations are blocked for read and write: `~/.claude/*credentials*`, `~/.claude.json`, `~/.config/claude*`, `~/.gemini/*`, `~/.antigravity/*`, `%APPDATA%\Claude`, SSH keys, OS keychains / Credential Manager, including shell commands that target them.

### 8.3 Destructive-command guard

Shell commands from any agent are checked per segment. Refused:

| Tool | Refused |
| --- | --- |
| `git push` | `--force*`, `--mirror`, `--delete`, `--prune`, `+refspec` / `:branch`, direct push to `main` |
| `git` | `reset --hard/--merge/--keep`, `clean -f`, `branch -D` / `-d --force`, `checkout`/`switch` `-f`/`--discard-changes`, `worktree remove --force`, `filter-branch`/`filter-repo`, `reflog expire/delete`, `update-ref -d`, `stash clear` |
| `gh` | `pr merge` (incl. `--admin`), `repo delete`, `release delete`, `api` with `-X/--method DELETE/PUT/PATCH` |
| Roblox | `rojo upload`, `rbxcloud publish/delete/datastore…`, `mantle deploy/destroy`, any `curl`/`wget`/`Invoke-WebRequest` to `apis.roblox.com` |

These are command-line checks, so keep GitHub branch protection on `main` as well.

### 8.4 Other compliance rules

- Official, unmodified CLIs only; never `--dangerously-skip-permissions`.
- No external messaging or notification bots (checked by a dependency audit); notifications are local OS notifications only.
- No provider trademarks in the app identity or in generated agent names.
- Single user, own accounts; no account rotation or pooling.
- Secrets are redacted from logs.

---

## 9. Troubleshooting

| Symptom | Cause / fix |
| --- | --- |
| Backend pill red, "Install …" | CLI not on PATH. Install it, open a new terminal, restart AgentDesk, click Refresh. |
| "Sign in via Terminal" shown | CLI not logged in. Click it and finish the CLI's own login, then Refresh. |
| Composer disabled, "Paused due to rate limit" | Provider limit reached. Wait for the countdown, then **Dismiss & Try Again**. |
| Turn never starts | Concurrency cap reached (`Active n/cap`), agent paused in "Agents today", or daily schedule cap used. |
| Turn stopped by itself after minutes of silence | Hang watchdog. Raise it in Usage Caps. |
| Agent stuck in `waiting_approval` | Answer the approval card in the window (cannot be done over MCP). |
| Tool call "Blocked by Compliance Guard" | Path outside workspace, credential path, or destructive command. Change the approach. |
| Team plan rejected / could not be parsed | Fix the `agentdesk-team-plan` JSON (allowed backends, <= 6 agents) and emit it again. |
| Claude quota shows "not known yet" | No Claude turn since AgentDesk started. Run any Claude agent turn. |
| MCP `ECONNREFUSED` | AgentDesk not running, or started without `AGENTDESK_MCP_TOKEN` in its environment. |
| MCP `401` | Wrong or missing token. Expected for agents spawned by AgentDesk. |
| `agy` problems on Windows | Make sure `agy` resolves to `agy.exe`, not a `.cmd` wrapper. |
| Worktree Remove refused | Uncommitted work in the worktree. Commit first. |
| PR Merge disabled | CI not green, conflict, another merge running, or review tick missing for tagged PRs. |

Errors also appear as toasts with recovery buttons (Retry, Re-run Lead, Sign in, Open Settings / API Keys / Usage Caps, Edit Agent, Refresh CLIs) and in the Activity log.

---

## 10. Appendix: IPC commands and source map

### 10.1 Tauri commands (frontend → Rust)

| Area | Commands |
| --- | --- |
| Agents | `list_agents`, `get_agent`, `create_agent`, `update_agent`, `delete_agent`, `resume_rate_limited_agent`, `set_agent_paused` |
| Threads & chat | `list_threads`, `create_thread`, `delete_thread`, `get_thread_messages`, `send_message`, `stop_thread`, `retry_last_turn`, `fork_thread`, `mark_thread_read`, `stage_attachments` |
| Approvals | `respond_tool_approval`, `list_pending_approvals` |
| Backends | `get_backend_statuses`, `refresh_backend_status`, `open_backend_login`, `list_backend_models`, `get_backend_quotas` |
| Channels | `list_channels`, `get_channel`, `create_channel`, `update_channel`, `delete_channel`, `get_channel_thread`, `send_channel_message`, `respond_channel_handoff`, `list_pending_handoffs` |
| Memory & files | `read_agent_memory`, `write_agent_memory`, `list_workspace_files`, `read_workspace_file` |
| Activity | `list_activity_log`, `export_activity_log_json` |
| Settings | `get_settings`, `update_settings`, `get_compliance_status`, `list_api_key_statuses`, `set_api_key`, `delete_api_key` |
| MCP & skills | `list_mcp_servers`, `add_mcp_server`, `remove_mcp_server`, `toggle_mcp_server`, `list_workspace_skills`, `read_workspace_skill`, `save_workspace_skill`, `delete_workspace_skill`, `list_shared_skills`, `save_shared_skill`, `delete_shared_skill`, `sync_all_shared_skills` |
| Schedules & inbox | `list_schedules`, `create_schedule`, `update_schedule`, `delete_schedule`, `run_schedule_now`, `list_inbox`, `mark_inbox_read`, `mark_all_inbox_read`, `delete_inbox_item` |
| Projects | `list_projects`, `get_project`, `create_project`, `update_project`, `delete_project`, `launch_project_lead`, `respond_team_plan`, `list_pending_team_plans` |
| Dispatch | `plan_dispatch_wave`, `list_task_worktrees`, `create_task_worktree`, `remove_task_worktree`, `list_studio_leases`, `release_studio_slot`, `list_pull_requests`, `merge_pull_request`, `update_pull_request_branch`, `agent_usage_summary`, `create_daily_summary` |

### 10.2 Where things live

| Topic | Files (under `agent-desk/`) |
| --- | --- |
| Tauri commands | `src-tauri/src/commands.rs`, registered in `src-tauri/src/lib.rs` |
| Data model, settings defaults | `src-tauri/src/models.rs`, `src-tauri/src/db/` |
| Backends | `src-tauri/src/backends/` (`claude.rs`, `claude_parser.rs`, `agy.rs`, `agy_parser.rs`, `gemini_cli.rs`, `api_key.rs`, `terminal_login.rs`) |
| Compliance | `src-tauri/src/compliance/` (`path_guard.rs`, `limits.rs`, `mention.rs`, `team_plan.rs`, `cron.rs`, `redact.rs`, `deps_audit.rs`) |
| Orchestration | `src-tauri/src/orchestration/` (`tasks.rs`, `worktree.rs`, `github.rs`, `summary.rs`) |
| MCP server | `src-tauri/src/mcp_server.rs`, `scripts/setup-mcp.ps1` |
| UI | `src/components/` (one file per screen/modal), state in `src/lib/store.tsx` |
| UI text (EN/TH) | `src/i18n/en.ts`, `src/i18n/th.ts` |
