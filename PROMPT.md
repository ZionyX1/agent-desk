Build a desktop GUI app called "AgentDesk": a local-first personal AI agent workspace
whose workflow feels like OpenBot (agents, channels, @mentions, approvals, activity
log), but with NO notification bot of any kind. All model access goes through the
OFFICIAL CLIs installed on my computer, run as child processes, in a way that stays
within Anthropic's and Google's terms.

## Tech stack
- Tauri 2 + React + TypeScript + Tailwind (Electron only if Tauri blocks you)
- Rust/Node backend that spawns and manages CLI child processes
- SQLite for agents, threads, activity log, memory, schedules
- Windows first, macOS/Linux should also work

## Model backends = local CLIs only (the most important section)
Create a "Backend" interface with these adapters:

1. Claude Code adapter
   - Detect the `claude` binary on PATH (show version; if missing, show the official
     install command and a link to the docs; never bundle, patch or modify it).
   - Run it as installed, in headless mode:
     `claude -p --output-format stream-json --input-format stream-json --verbose`
     with `--model`, `--append-system-prompt` (agent role), `--resume <session-id>`
     for thread continuity, `--add-dir` for the workspace, and `--permission-mode`/
     `--allowedTools` derived from the agent's tool toggles.
   - Parse the JSON stream to render text, tool calls, tool results, cost/usage.
   - Login: if the CLI reports that it isn't logged in, show a button that opens a
     terminal running `claude` so the user signs in through Claude Code's OWN flow.

2. Google adapter (Antigravity CLI `agy`)
   - Detect `agy` on PATH. Drive it ONLY through its documented interfaces:
     Agent Client Protocol (ACP) preferred, otherwise its documented headless mode
     (`agy -p --output-format json`).
   - Login happens only inside agy's own sign-in flow, opened in a terminal.
   - Optional alternative: Gemini CLI configured with my own GEMINI_API_KEY.

3. Optional "API key" adapter (off by default) for Anthropic Console / AI Studio keys,
   recommended in the UI for heavy or always-on automation.

## Hard compliance rules (enforce in code, add tests for them)
- NEVER read, copy, parse, store or forward any CLI credential/token file
  (e.g. ~/.claude/*credentials*, agy/gemini OAuth caches). Treat those paths as
  off-limits in the file tools too.
- NEVER call Anthropic or Google model endpoints directly with subscription
  credentials, spoof client headers, or use a CLI as a raw model proxy for my own
  agent loop: each CLI runs its own agent loop; AgentDesk only sends the task in and
  renders what comes out.
- Never modify, patch or disable any part of the CLI binaries, including their
  login methods.
- Personal use only: one user, my own accounts. No multi-account rotation, no
  sharing/pooling, no serving other people, no reselling.
- Respect usage limits: when a CLI reports a rate/usage limit, pause that agent and
  show the reset time. No automatic retry loops, no switching accounts to get
  around limits.
- Concurrency cap (default 2 running CLI sessions) and a scheduled-task cap
  (default: a few runs per day, user-configurable) so subscription use stays
  "ordinary individual use". Show a banner suggesting the API-key adapter for
  heavy automation.
- Don't use "Claude", "Claude Code", "Anthropic", "Gemini" or "Google" names/logos
  in the app name or icon; plain text like "runs Claude Code" is fine.
- Settings page "Compliance" lists these rules plus links to the current terms.

## OpenBot-style workflow
1. Left sidebar: Agents (name, avatar, role prompt, backend + model, allowed tools,
   workspace folder) and Channels/Threads. "+ New agent" wizard.
2. Main pane: chat with the selected agent: streaming, markdown, code blocks,
   attachments, Stop button (kills the child process cleanly), Retry, Fork thread.
3. Shared channels: @mention an agent to hand it a task; an agent may @mention
   another agent to delegate (AgentDesk routes the message to that agent's CLI
   session). Label each message with its agent and backend.
4. Tools are the CLIs' own tools (files, shell, web, MCP), toggled per agent and
   passed through as CLI flags/config. Workspace folder is the only writable path.
5. Approval gate: when a CLI asks for permission (Claude Code permission prompts
   via stream-json / a permission-prompt MCP tool; ACP permission requests for agy),
   show an Approve / Deny card in the chat. Read-only actions can be auto-approved
   per agent; side effects always ask.
6. Activity log: every prompt, tool call, approval and result with time, agent,
   backend, tokens/cost if reported. Filter, search, export JSON.
7. Memory: per-agent notes file (e.g. AGENTS.md / CLAUDE.md in the agent's workspace)
   editable in a side panel.
8. Skills/MCP: UI to manage each CLI's MCP servers and skills folders using the
   CLIs' own config commands.
9. Scheduled tasks: cron-like runs of an agent prompt while the app is open,
   subject to the caps above. Results land in the thread and an in-app "Inbox".

## NO notifications (strict)
- No Telegram, LINE, WhatsApp, Discord, Slack, email, SMS or webhook bots.
- No OS push/toast notifications, no mobile push, no tray pop-ups.
- Only in-app signals: unread badge on Inbox/threads and a status dot per agent.
- Don't include any notification library or messaging-bot SDK in dependencies.

## UI
- Dark theme by default, 3-column layout (sidebar | chat | right panel with
  Activity / Memory / Files tabs), Ctrl+K command palette, keyboard shortcuts.
- Backend status bar: CLI found? version, logged in?, usage-limit state.

## Deliverables
- Full source, README with setup (install CLIs, sign in, run app), and a
  "How AgentDesk stays within the providers' terms" section.
- Unit tests for the stream-json/ACP parsers and the compliance rules.
- Build scripts for a Windows installer.
Start by scaffolding the project and the Backend interface with the Claude Code
adapter working end to end, then add agy, then the rest.
