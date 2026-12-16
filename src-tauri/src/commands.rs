use chrono::Utc;
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::backends::{keychain, mcp_cli, TurnRequest};
use crate::compliance::{self, ComplianceError, RateLimitPause, SessionPermit};
use crate::db::{Database, DbError};
use crate::models::{
    ActivityFilter, ActivityKind, ActivityLogEntry, AddMcpServerInput, Agent, AgentStatus,
    AgentStatusEvent, AgentToolConfig, ApiKeyProvider, ApiKeyStatus, AppSettings, ApprovalDecision,
    ApprovalStatus, BackendKind, BackendQuota, BackendStatus, Channel, ChannelHandoffDecision,
    ChannelHandoffRequest, ComplianceStatus, CreateAgentInput, CreateChannelInput,
    CreateProjectInput, CreateScheduleInput, CreateThreadInput, InboxItem, McpServerEntry,
    MemoryFileContent, Message, MessageAttachment, MessageRole, Project, SaveSharedSkillInput,
    SaveSkillInput, Schedule, SendChannelMessageInput, SendMessageInput, SharedProjectSkill,
    SkillEntry, StreamEvent, TeamPlanDecision, TeamPlanProposal, Thread, ToolApprovalRequest,
    ToolCallInfo, UpdateAgentInput, UpdateChannelInput, UpdateProjectInput, UpdateScheduleInput,
    WorkspaceFileContent, WorkspaceFileEntry, EVENT_ACTIVITY_LOGGED, EVENT_AGENT_STATUS,
    EVENT_BACKEND_STATUS, EVENT_COMPLIANCE_UPDATED, EVENT_INBOX_UPDATED, EVENT_PROJECTS_UPDATED,
    EVENT_SCHEDULES_UPDATED, EVENT_STREAM,
};
use crate::state::AppState;

// ============================================================================
// Internal Helpers
// ============================================================================

/// RAII guard that guarantees a `watch::Sender<bool>` completion signal is sent
/// (`true`) when a background turn pump or channel orchestration exits (even on panic).
struct DoneSignalGuard(Option<watch::Sender<bool>>);

impl DoneSignalGuard {
    fn new(tx: watch::Sender<bool>) -> Self {
        Self(Some(tx))
    }
}

impl Drop for DoneSignalGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(true);
        }
    }
}

/// How long a queued channel delegation waits for a free session slot before it is skipped.
const CHANNEL_SLOT_WAIT: Duration = Duration::from_secs(30 * 60);
const CHANNEL_SLOT_POLL: Duration = Duration::from_secs(2);

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

/// Validates workspace path string syntax & compliance credential deny-list without requiring
/// the directory to already exist on disk (used when creating a new project folder).
fn validate_agent_workspace(workspace_path: &str) -> Result<(), String> {
    let trimmed = workspace_path.trim();
    if trimmed.is_empty() {
        return Err("Workspace path cannot be empty".to_string());
    }
    let path = Path::new(trimmed);
    if let Some(reason) = compliance::blocked_credential_reason(path) {
        return Err(format!(
            "Workspace path `{trimmed}` is blocked by compliance rules: {reason}"
        ));
    }
    Ok(())
}

/// Strictly validates that an agent/MCP workspace path is non-empty, non-credential,
/// contains no `..` traversal, and exists as a directory on disk.
fn validate_existing_agent_workspace(workspace_path: &str) -> Result<(), String> {
    let trimmed = workspace_path.trim();
    compliance::validate_workspace_dir(Path::new(trimmed))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Formats a clean, human-readable rate-limit error message with agent name, reset time,
/// and pause reason (never exposing Rust `Debug` `{:?}` formatting or raw UUIDs).
fn format_agent_rate_limit_error(agent_name: &str, pause: &RateLimitPause) -> String {
    let reset = pause.display_reset();
    let detail = pause.message.trim();
    if detail.is_empty() {
        format!(
            "Agent `{agent_name}` is paused due to usage/rate limits (resets at {reset}). No automatic retries are performed; wait for reset or resume the agent manually."
        )
    } else {
        format!(
            "Agent `{agent_name}` is paused due to usage/rate limits (resets at {reset}): {detail}. No automatic retries are performed; wait for reset or resume the agent manually."
        )
    }
}

/// Formats a `ComplianceError` using the human-readable `agent_name` for rate-limit pauses.
fn format_compliance_error_for_agent(
    agent_name: &str,
    err: ComplianceError,
    state: &AppState,
    agent_id: &str,
    backend: BackendKind,
) -> String {
    match err {
        ComplianceError::AgentRateLimited {
            reset_at, message, ..
        } => {
            if let Some(pause) = state.limiter.get_pause(agent_id, Some(backend)) {
                return format_agent_rate_limit_error(agent_name, &pause);
            }
            let reset_part = match reset_at.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(r) => format!(" (resets at {r})"),
                None => String::new(),
            };
            let detail_part = match message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(m) => format!(": {m}"),
                None => String::new(),
            };
            format!(
                "Agent `{agent_name}` is paused due to usage/rate limits{reset_part}{detail_part}. No automatic retries are performed; wait for reset or resume the agent manually."
            )
        }
        other => other.to_string(),
    }
}

/// Returns `true` when an error message indicates a CLI/API authentication failure so we can
/// refresh `EVENT_BACKEND_STATUS` and clear stale "Authenticated" badges in the UI.
fn looks_like_auth_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("please sign in")
        || lower.contains("not authenticated")
        || lower.contains("authentication_failed")
        || lower.contains("authentication failed")
        || lower.contains("authentication error")
        || lower.contains("no_credential")
        || lower.contains("invalid api key")
        || lower.contains("api key is not configured")
        || lower.contains("login required")
        || lower.contains("unauthorized")
        || (lower.contains("auth") && (lower.contains("expired") || lower.contains("sign in")))
}

/// Persists a visible `MessageRole::System` error notice into a thread and records an
/// `ActivityLogEntry` (pure DB helper also exercisable in unit tests without an `AppHandle`).
#[allow(clippy::too_many_arguments)]
fn persist_channel_system_error_in_db(
    state: &AppState,
    thread_id: &str,
    agent_id: Option<&str>,
    agent_name: Option<&str>,
    backend: Option<BackendKind>,
    activity_kind: ActivityKind,
    message: &str,
    detail: Option<serde_json::Value>,
) -> (Message, Option<ActivityLogEntry>) {
    let now = now_iso();
    let notice = Message {
        id: Uuid::new_v4().to_string(),
        thread_id: thread_id.to_string(),
        role: MessageRole::System,
        content: message.to_string(),
        thinking: None,
        agent_id: agent_id.map(ToString::to_string),
        agent_name: agent_name.map(ToString::to_string),
        backend,
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        is_error: true,
        created_at: now.clone(),
    };
    let saved_msg = state
        .db
        .insert_message(&notice)
        .unwrap_or_else(|_| notice.clone());
    let _ = state.db.increment_thread_unread(thread_id);

    let activity = state
        .db
        .insert_activity(&ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now,
            kind: activity_kind,
            agent_id: agent_id.map(ToString::to_string),
            agent_name: agent_name.map(ToString::to_string),
            thread_id: Some(thread_id.to_string()),
            backend,
            summary: message.to_string(),
            detail,
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        })
        .ok();

    (saved_msg, activity)
}

/// Persists a visible `MessageRole::System` (`is_error: true`) notice into a thread, emits it
/// live via `StreamEvent::TurnCompleted` + `StreamEvent::Error`, and broadcasts the Activity Log entry.
#[allow(clippy::too_many_arguments)]
fn emit_and_persist_channel_system_error(
    app: &AppHandle,
    state: &AppState,
    thread_id: &str,
    agent_id: &str,
    agent_name: Option<&str>,
    backend: Option<BackendKind>,
    activity_kind: ActivityKind,
    message: &str,
    detail: Option<serde_json::Value>,
) {
    let (saved_msg, activity) = persist_channel_system_error_in_db(
        state,
        thread_id,
        if agent_id.is_empty() {
            None
        } else {
            Some(agent_id)
        },
        agent_name,
        backend,
        activity_kind,
        message,
        detail,
    );

    if let Some(entry) = activity {
        let _ = app.emit(EVENT_ACTIVITY_LOGGED, entry);
    }
    let _ = app.emit(
        EVENT_STREAM,
        StreamEvent::TurnCompleted {
            thread_id: thread_id.to_string(),
            agent_id: agent_id.to_string(),
            message: saved_msg,
            usage: None,
            cli_session_id: None,
        },
    );
    let _ = app.emit(
        EVENT_STREAM,
        StreamEvent::Error {
            thread_id: thread_id.to_string(),
            agent_id: agent_id.to_string(),
            message: message.to_string(),
        },
    );
}

/// Evaluates an `agentdesk-team-plan` fenced block (if present in `content`) using
/// `extract_team_plan_result` + `validate_and_sanitize_team_plan`.
/// Returns:
/// - `None` when no `agentdesk-team-plan` fence is present in `content`.
/// - `Some(Ok(validated))` when parsed and validated cleanly.
/// - `Some(Err(actionable_message))` when malformed, unclosed, empty, or rejected by compliance.
fn evaluate_team_plan_from_message(
    content: &str,
    project: &Project,
    api_key_adapter_enabled: bool,
    lead_agent_name: &str,
) -> Option<Result<compliance::ValidatedTeamPlan, String>> {
    match compliance::extract_team_plan_result(content)? {
        Ok(raw_plan) => match compliance::validate_and_sanitize_team_plan(
            raw_plan,
            project,
            api_key_adapter_enabled,
            compliance::MAX_AGENTS_PER_TEAM_PLAN,
        ) {
            Ok(validated) => Some(Ok(validated)),
            Err(err) => Some(Err(format!(
                "Team plan rejected ({err}). Ask {lead_agent_name} to fix and re-emit a valid ```agentdesk-team-plan JSON block, or add specialist agents manually."
            ))),
        },
        Err(err) => Some(Err(format!(
            "Team plan could not be parsed ({err}). Ask {lead_agent_name} to re-emit a valid ```agentdesk-team-plan JSON block, or add specialist agents manually."
        ))),
    }
}

fn emit_agent_status(
    app: &AppHandle,
    agent_id: &str,
    status: AgentStatus,
    reset_at: Option<String>,
) {
    let payload = AgentStatusEvent {
        agent_id: agent_id.to_string(),
        status,
        rate_limit_reset_at: reset_at,
    };
    let _ = app.emit(EVENT_AGENT_STATUS, payload);
}

fn emit_compliance_status(app: &AppHandle, state: &AppState) {
    let status = state.limiter.status();
    let _ = app.emit(EVENT_COMPLIANCE_UPDATED, status);
}

pub(crate) fn emit_schedules_updated(app: &AppHandle, state: &AppState) {
    if let Ok(list) = state.db.list_schedules() {
        let _ = app.emit(EVENT_SCHEDULES_UPDATED, list);
    }
}

pub(crate) fn emit_projects_updated(app: &AppHandle, state: &AppState) {
    if let Ok(list) = state.db.list_projects() {
        let _ = app.emit(EVENT_PROJECTS_UPDATED, list);
    }
}

fn insert_and_emit_inbox(app: &AppHandle, state: &AppState, item: InboxItem) -> InboxItem {
    let saved = state
        .db
        .insert_inbox_item(&item)
        .unwrap_or_else(|_| item.clone());
    let _ = app.emit(EVENT_INBOX_UPDATED, &saved);
    saved
}

fn replace_and_emit_inbox(app: &AppHandle, state: &AppState, item: InboxItem) -> InboxItem {
    let _ = state.db.delete_inbox_item(&item.id);
    insert_and_emit_inbox(app, state, item)
}

async fn emit_refreshed_backend_status(app: &AppHandle, state: &AppState, backend: BackendKind) {
    let status = apply_rate_limit_overlay(state, state.backends.detect_status(backend).await);
    let _ = app.emit(EVENT_BACKEND_STATUS, &status);
}

fn record_activity(app: &AppHandle, state: &AppState, entry: ActivityLogEntry) {
    if let Ok(saved) = state.db.insert_activity(&entry) {
        let _ = app.emit(EVENT_ACTIVITY_LOGGED, saved);
    }
}

fn send_local_notification(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

async fn should_fork_session(state: &AppState, thread: &Thread) -> bool {
    if state
        .forked_pending_threads
        .read()
        .await
        .contains(&thread.id)
    {
        return thread.cli_session_id.is_some();
    }
    // Survives app restarts: if thread was forked from a parent and still holds the parent's session ID.
    if let (Some(parent_id), Some(child_sid)) = (&thread.parent_thread_id, &thread.cli_session_id) {
        if let Ok(parent) = state.db.get_thread(parent_id) {
            if parent.cli_session_id.as_deref() == Some(child_sid.as_str()) {
                return true;
            }
        }
    }
    false
}

/// Overlay live rate-limit pause state onto a `BackendStatus`.
fn apply_rate_limit_overlay(state: &AppState, mut status: BackendStatus) -> BackendStatus {
    if !status.rate_limited {
        if let Some(pause) = state.limiter.get_pause("", Some(status.backend)) {
            status.rate_limited = true;
            status.rate_limit_reset_at = Some(pause.display_reset());
            status.rate_limit_message = Some(pause.message);
        }
    }
    status
}

/// Outcome returned by `pump_turn_events` when a single agent turn finishes.
struct TurnPumpOutcome {
    completed_message: Option<Message>,
    cli_session_id: Option<String>,
    rate_limited: bool,
    stopped: bool,
}

/// Shared turn launcher used by `send_message` (acquires permit then launches).
async fn launch_turn(
    app: AppHandle,
    state: AppState,
    thread: Thread,
    agent: Agent,
    user_prompt: String,
    attachments: Vec<MessageAttachment>,
) -> Result<(), String> {
    // 1. Enforce concurrency cap + rate-limit pause before spawning any child process.
    let permit = state
        .acquire_session(&agent, &thread.id)
        .map_err(|e| {
            format_compliance_error_for_agent(&agent.name, e, &state, &agent.id, agent.backend)
        })?;

    launch_turn_with_permit(app, state, thread, agent, user_prompt, attachments, permit).await
}

/// Shared turn launcher using a pre-acquired `SessionPermit` (used by `launch_turn` and
/// `retry_last_turn` so retries verify cap/rate-limit BEFORE deleting conversation history).
async fn launch_turn_with_permit(
    app: AppHandle,
    state: AppState,
    thread: Thread,
    agent: Agent,
    user_prompt: String,
    attachments: Vec<MessageAttachment>,
    permit: SessionPermit,
) -> Result<(), String> {
    // 1. Register a unique turn pump run_id so dying pumps can never clobber this run.
    let (run_id, done_tx) = state.register_turn_pump(&thread.id).await;

    // 2. Mark thread running & agent running in DB + notify UI.
    let _ = state.db.update_thread_running(&thread.id, true);
    let _ = state
        .db
        .update_agent_status(&agent.id, AgentStatus::Running, None);
    emit_agent_status(&app, &agent.id, AgentStatus::Running, None);
    emit_compliance_status(&app, &state);

    // 3. Log prompt activity.
    record_activity(
        &app,
        &state,
        ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_iso(),
            kind: ActivityKind::Prompt,
            agent_id: Some(agent.id.clone()),
            agent_name: Some(agent.name.clone()),
            thread_id: Some(thread.id.clone()),
            backend: Some(agent.backend),
            summary: truncate_str(&user_prompt, 140),
            detail: Some(json!({
                "promptLength": user_prompt.len(),
                "attachmentCount": attachments.len(),
            })),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        },
    );

    // 4. Determine resume/fork flags and spawn child turn on backend adapter.
    let fork_session = should_fork_session(&state, &thread).await;
    let user_prompt = if thread.cli_session_id.is_none() {
        match state.db.list_messages_by_thread(&thread.id) {
            Ok(history) => with_backend_switch_context(&history, &agent, &user_prompt),
            Err(_) => user_prompt,
        }
    } else {
        user_prompt
    };
    let request = TurnRequest {
        thread_id: thread.id.clone(),
        agent: agent.clone(),
        user_prompt,
        attachments,
        resume_session_id: thread.cli_session_id.clone(),
        fork_session,
        assistant_message_id: None,
    };

    let (event_tx, event_rx) = mpsc::unbounded_channel::<StreamEvent>();
    if let Err(err) = state.backends.start_turn(request, event_tx).await {
        // Clean rollback if spawning fails immediately.
        drop(permit);
        let is_latest = state.finish_turn_pump(&thread.id, run_id).await;
        if is_latest {
            let _ = state.db.update_thread_running(&thread.id, false);
            let _ = state
                .db
                .update_agent_status(&agent.id, AgentStatus::Error, None);
            emit_agent_status(&app, &agent.id, AgentStatus::Error, None);
        }
        let _ = done_tx.send(true);
        emit_compliance_status(&app, &state);

        record_activity(
            &app,
            &state,
            ActivityLogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: now_iso(),
                kind: ActivityKind::Error,
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                thread_id: Some(thread.id.clone()),
                backend: Some(agent.backend),
                summary: format!("Failed to start turn: {err}"),
                detail: None,
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            },
        );
        return Err(err.to_string());
    }

    // 5. Spawn async event pump owning `permit` and `(run_id, done_tx)` until turn completes/stops.
    tokio::spawn(async move {
        let _ = pump_turn_events(
            app,
            state,
            permit,
            agent,
            thread.id,
            event_rx,
            true,
            true,
            Some((run_id, done_tx)),
        )
        .await;
    });

    Ok(())
}

/// Consumes `StreamEvent`s from a running turn, forwards them to the Tauri event bus,
/// persists session IDs (for direct threads), messages, and activity logs, enforces rate-limit
/// pauses, preserves partial output/errors if the stream ends without `TurnCompleted`, sends
/// optional local OS notifications, and releases the `SessionPermit` before notifying exit.
#[allow(clippy::too_many_arguments)]
async fn pump_turn_events(
    app: AppHandle,
    state: AppState,
    permit: SessionPermit,
    agent: Agent,
    thread_id: String,
    mut event_rx: mpsc::UnboundedReceiver<StreamEvent>,
    update_thread_session: bool,
    clear_thread_running_on_finish: bool,
    run_guard: Option<(Uuid, watch::Sender<bool>)>,
) -> TurnPumpOutcome {
    let (run_id, done_tx) = match run_guard {
        Some((rid, tx)) => (Some(rid), Some(tx)),
        None => (None, None),
    };
    // Declare `_done_guard` BEFORE moving `permit` so even on early abort/panic, `permit`
    // is ALWAYS dropped (releasing the concurrency slot) before `done_tx` signals exit.
    let done_guard = done_tx.map(DoneSignalGuard::new);
    let permit = permit;

    let mut rate_limited = false;
    let mut rate_limit_reset_at: Option<String> = None;
    let mut completed = false;
    let mut had_error = false;
    let mut stopped = false;
    let mut captured_session_id: Option<String> = None;
    let mut completed_message: Option<Message> = None;

    // Accumulate streamed state so partial output & crash errors can be persisted if the
    // stream closes without emitting `StreamEvent::TurnCompleted`.
    let mut streamed_message_id: Option<String> = None;
    let mut streamed_text = String::new();
    let mut streamed_thinking = String::new();
    let mut streamed_tool_calls: Vec<ToolCallInfo> = Vec::new();
    let mut last_error_message: Option<String> = None;
    let mut auth_refresh_triggered = false;

    while let Some(event) = event_rx.recv().await {
        // Always forward the raw StreamEvent to the frontend first for lowest latency.
        let _ = app.emit(EVENT_STREAM, &event);

        match event {
            StreamEvent::SessionStarted {
                thread_id: tid,
                cli_session_id,
                ..
            } => {
                captured_session_id = Some(cli_session_id.clone());
                if update_thread_session {
                    let _ = state
                        .db
                        .update_thread_session_id(&tid, Some(&cli_session_id));
                    state.forked_pending_threads.write().await.remove(&tid);
                }
            }
            StreamEvent::TextDelta {
                message_id, delta, ..
            } => {
                if streamed_message_id.is_none() && !message_id.is_empty() {
                    streamed_message_id = Some(message_id);
                }
                streamed_text.push_str(&delta);
            }
            StreamEvent::ThinkingDelta {
                message_id, delta, ..
            } => {
                if streamed_message_id.is_none() && !message_id.is_empty() {
                    streamed_message_id = Some(message_id);
                }
                streamed_thinking.push_str(&delta);
            }
            StreamEvent::ToolUse {
                thread_id: tid,
                agent_id,
                message_id,
                tool_call,
                ..
            } => {
                if streamed_message_id.is_none() && !message_id.is_empty() {
                    streamed_message_id = Some(message_id);
                }
                streamed_tool_calls.push(tool_call.clone());
                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::ToolCall,
                        agent_id: Some(agent_id),
                        agent_name: Some(agent.name.clone()),
                        thread_id: Some(tid),
                        backend: Some(agent.backend),
                        summary: format!("Tool call: {}", tool_call.name),
                        detail: Some(json!({
                            "toolCallId": tool_call.id,
                            "toolName": tool_call.name,
                            "category": tool_call.category,
                            "input": tool_call.input,
                        })),
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );
            }
            StreamEvent::ToolResult {
                thread_id: tid,
                agent_id,
                tool_call_id,
                output,
                is_error,
                ..
            } => {
                if let Some(tc) = streamed_tool_calls
                    .iter_mut()
                    .rev()
                    .find(|tc| tc.id == tool_call_id)
                {
                    tc.output = Some(output.clone());
                    tc.is_error = is_error;
                }
                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::ToolResult,
                        agent_id: Some(agent_id),
                        agent_name: Some(agent.name.clone()),
                        thread_id: Some(tid),
                        backend: Some(agent.backend),
                        summary: if is_error {
                            format!("Tool failed ({tool_call_id})")
                        } else {
                            format!("Tool completed ({tool_call_id})")
                        },
                        detail: Some(json!({
                            "toolCallId": tool_call_id,
                            "isError": is_error,
                            "outputPreview": truncate_str(&output, 500),
                        })),
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );
            }
            StreamEvent::ApprovalRequested { request } => {
                let _ = state
                    .db
                    .update_agent_status(&agent.id, AgentStatus::WaitingApproval, None);
                emit_agent_status(&app, &agent.id, AgentStatus::WaitingApproval, None);

                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::Approval,
                        agent_id: Some(request.agent_id.clone()),
                        agent_name: Some(request.agent_name.clone()),
                        thread_id: Some(request.thread_id.clone()),
                        backend: Some(request.backend),
                        summary: format!("Approval requested: {}", request.tool_name),
                        detail: Some(json!({
                            "requestId": request.request_id,
                            "toolName": request.tool_name,
                            "category": request.category,
                            "targetPaths": request.target_paths,
                            "status": "pending",
                        })),
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );

                // Local PC/Laptop OS notification ONLY when explicitly enabled in settings.
                let settings = state.settings.read().await.clone();
                if settings.notifications.enabled && settings.notifications.on_approval_needed {
                    send_local_notification(
                        &app,
                        &format!("AgentDesk — Approval needed ({})", request.agent_name),
                        &format!(
                            "Tool `{}` requested permission: {}",
                            request.tool_name,
                            truncate_str(&request.description, 120)
                        ),
                    );
                }
            }
            StreamEvent::ApprovalResolved {
                request_id,
                thread_id: tid,
                status,
                reason,
            } => {
                if !rate_limited {
                    let _ = state
                        .db
                        .update_agent_status(&agent.id, AgentStatus::Running, None);
                    emit_agent_status(&app, &agent.id, AgentStatus::Running, None);
                }

                let summary = match status {
                    ApprovalStatus::ComplianceBlocked => format!(
                        "Compliance blocked tool request ({request_id}): {}",
                        reason.as_deref().unwrap_or("policy violation")
                    ),
                    ApprovalStatus::AutoApproved => {
                        format!("Auto-approved tool request ({request_id})")
                    }
                    ApprovalStatus::Approved => format!("User approved tool request ({request_id})"),
                    ApprovalStatus::Denied => format!("User denied tool request ({request_id})"),
                    ApprovalStatus::Pending => format!("Tool request pending ({request_id})"),
                };

                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::Approval,
                        agent_id: Some(agent.id.clone()),
                        agent_name: Some(agent.name.clone()),
                        thread_id: Some(tid),
                        backend: Some(agent.backend),
                        summary,
                        detail: Some(json!({
                            "requestId": request_id,
                            "status": status,
                            "reason": reason,
                        })),
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );
            }
            StreamEvent::RateLimited {
                thread_id: tid,
                agent_id,
                backend,
                reset_at,
                message,
            } => {
                rate_limited = true;

                // Pause agent in UsageLimiter and DB — strictly zero auto-retry.
                state.limiter.pause_agent(
                    &agent_id,
                    Some(backend),
                    reset_at.as_deref(),
                    message.clone(),
                );
                let effective_reset = state
                    .limiter
                    .get_pause(&agent_id, Some(backend))
                    .map(|p| p.display_reset())
                    .or_else(|| reset_at.clone());
                rate_limit_reset_at = effective_reset.clone();

                let _ = state.db.update_agent_status(
                    &agent_id,
                    AgentStatus::RateLimited,
                    effective_reset.clone(),
                );
                emit_agent_status(
                    &app,
                    &agent_id,
                    AgentStatus::RateLimited,
                    effective_reset.clone(),
                );
                emit_compliance_status(&app, &state);

                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::RateLimit,
                        agent_id: Some(agent_id),
                        agent_name: Some(agent.name.clone()),
                        thread_id: Some(tid),
                        backend: Some(backend),
                        summary: format!("Rate limit reached — agent paused: {message}"),
                        detail: Some(json!({
                            "resetAt": effective_reset,
                            "message": message,
                        })),
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );

                // Local OS notification ONLY when explicitly enabled in settings.
                let settings = state.settings.read().await.clone();
                if settings.notifications.enabled && settings.notifications.on_rate_limit_hit {
                    let reset_label = effective_reset
                        .as_deref()
                        .map(|r| format!(" Resets at {r}."))
                        .unwrap_or_default();
                    send_local_notification(
                        &app,
                        &format!("AgentDesk — Usage limit hit ({})", agent.name),
                        &format!("Agent paused.{reset_label}"),
                    );
                }
            }
            StreamEvent::TurnCompleted {
                thread_id: tid,
                agent_id,
                mut message,
                usage,
                cli_session_id,
            } => {
                completed = true;
                if let Some(sid) = cli_session_id.as_deref() {
                    captured_session_id = Some(sid.to_string());
                    if update_thread_session {
                        let _ = state.db.update_thread_session_id(&tid, Some(sid));
                        state.forked_pending_threads.write().await.remove(&tid);
                    }
                }
                // Ensure speaker identity + backend are always labeled on persisted assistant turns.
                if message.agent_id.is_none() {
                    message.agent_id = Some(agent.id.clone());
                }
                if message.agent_name.is_none() {
                    message.agent_name = Some(agent.name.clone());
                }
                if message.backend.is_none() {
                    message.backend = Some(agent.backend);
                }

                let saved = state
                    .db
                    .insert_message(&message)
                    .unwrap_or_else(|_| message.clone());
                let _ = state.db.increment_thread_unread(&tid);

                if saved.is_error && !auth_refresh_triggered && looks_like_auth_error(&saved.content)
                {
                    auth_refresh_triggered = true;
                    let app_clone = app.clone();
                    let state_clone = state.clone();
                    let backend = agent.backend;
                    tokio::spawn(async move {
                        emit_refreshed_backend_status(&app_clone, &state_clone, backend).await;
                    });
                }

                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::Response,
                        agent_id: Some(agent_id),
                        agent_name: Some(agent.name.clone()),
                        thread_id: Some(tid),
                        backend: Some(agent.backend),
                        summary: truncate_str(&saved.content, 140),
                        detail: Some(json!({
                            "messageId": saved.id,
                            "isError": saved.is_error,
                            "toolCalls": saved.tool_calls.len(),
                            "durationMs": usage.as_ref().and_then(|u| u.duration_ms),
                            "cacheReadTokens": usage.as_ref().and_then(|u| u.cache_read_tokens),
                            "cacheWriteTokens": usage.as_ref().and_then(|u| u.cache_write_tokens),
                        })),
                        input_tokens: usage.as_ref().map(|u| u.input_tokens),
                        output_tokens: usage.as_ref().map(|u| u.output_tokens),
                        cost_usd: usage.as_ref().and_then(|u| u.cost_usd),
                    },
                );

                completed_message = Some(saved);
            }
            StreamEvent::TurnStopped {
                thread_id: tid,
                agent_id,
                reason,
            } => {
                stopped = true;
                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::System,
                        agent_id: Some(agent_id),
                        agent_name: Some(agent.name.clone()),
                        thread_id: Some(tid),
                        backend: Some(agent.backend),
                        summary: format!("Turn stopped: {reason}"),
                        detail: None,
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );
            }
            StreamEvent::Error {
                thread_id: tid,
                agent_id,
                message,
            } => {
                had_error = true;
                last_error_message = Some(message.clone());
                if !auth_refresh_triggered && looks_like_auth_error(&message) {
                    auth_refresh_triggered = true;
                    let app_clone = app.clone();
                    let state_clone = state.clone();
                    let backend = agent.backend;
                    tokio::spawn(async move {
                        emit_refreshed_backend_status(&app_clone, &state_clone, backend).await;
                    });
                }
                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::Error,
                        agent_id: Some(agent_id),
                        agent_name: Some(agent.name.clone()),
                        thread_id: Some(tid),
                        backend: Some(agent.backend),
                        summary: message,
                        detail: None,
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );
            }
            StreamEvent::AgentTurnStarted { message_id, .. } => {
                if !message_id.is_empty() {
                    streamed_message_id = Some(message_id);
                }
            }
            StreamEvent::HandoffRequested { .. }
            | StreamEvent::HandoffResolved { .. }
            | StreamEvent::TeamPlanProposed { .. }
            | StreamEvent::TeamPlanResolved { .. } => {
                // Emitted to frontend above; channel & project orchestration manage lifecycle.
            }
        }
    }

    // Defense-in-depth persistence: if the stream closed WITHOUT `TurnCompleted`, preserve any
    // streamed partial output / tool calls or unexpected crash error so switching threads or
    // reloading never loses work or hides what failed.
    if !completed {
        let has_partial = !streamed_text.trim().is_empty() || !streamed_tool_calls.is_empty();
        let fallback_payload: Option<(String, bool, bool)> = if had_error {
            let err_text = last_error_message
                .clone()
                .unwrap_or_else(|| "Turn failed with an unknown error.".to_string());
            let content = if !streamed_text.trim().is_empty() {
                format!("{}\n\n[Error: {}]", streamed_text.trim_end(), err_text)
            } else {
                err_text
            };
            Some((content, true, false))
        } else if stopped {
            if has_partial {
                let content = if !streamed_text.trim().is_empty() {
                    format!("{}\n\n_(Stopped by user)_", streamed_text.trim_end())
                } else {
                    "_(Stopped by user)_".to_string()
                };
                Some((content, false, false))
            } else {
                None
            }
        } else if rate_limited {
            if has_partial {
                let content = if !streamed_text.trim().is_empty() {
                    format!(
                        "{}\n\n_(Paused due to usage/rate limit)_",
                        streamed_text.trim_end()
                    )
                } else {
                    "_(Paused due to usage/rate limit)_".to_string()
                };
                Some((content, true, false))
            } else {
                None
            }
        } else {
            // Stream closed silently without TurnCompleted, TurnStopped, RateLimited, or Error.
            let content = if !streamed_text.trim().is_empty() {
                format!(
                    "{}\n\n[Error: Turn ended unexpectedly before completing.]",
                    streamed_text.trim_end()
                )
            } else {
                format!(
                    "Turn for `{}` ended unexpectedly without producing a response. Check backend CLI status and try again.",
                    agent.name
                )
            };
            had_error = true;
            Some((content, true, true))
        };

        if let Some((content, is_error, emit_error_event)) = fallback_payload {
            let fallback_msg = Message {
                id: streamed_message_id.unwrap_or_else(|| Uuid::new_v4().to_string()),
                thread_id: thread_id.clone(),
                role: MessageRole::Assistant,
                content: content.clone(),
                thinking: if streamed_thinking.trim().is_empty() {
                    None
                } else {
                    Some(streamed_thinking)
                },
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                backend: Some(agent.backend),
                attachments: Vec::new(),
                tool_calls: streamed_tool_calls,
                usage: None,
                is_error,
                created_at: now_iso(),
            };
            let saved = state
                .db
                .insert_message(&fallback_msg)
                .unwrap_or_else(|_| fallback_msg.clone());
            let _ = state.db.increment_thread_unread(&thread_id);
            let _ = app.emit(
                EVENT_STREAM,
                StreamEvent::TurnCompleted {
                    thread_id: thread_id.clone(),
                    agent_id: agent.id.clone(),
                    message: saved.clone(),
                    usage: None,
                    cli_session_id: captured_session_id.clone(),
                },
            );
            if emit_error_event {
                let _ = app.emit(
                    EVENT_STREAM,
                    StreamEvent::Error {
                        thread_id: thread_id.clone(),
                        agent_id: agent.id.clone(),
                        message: content.clone(),
                    },
                );
                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::Error,
                        agent_id: Some(agent.id.clone()),
                        agent_name: Some(agent.name.clone()),
                        thread_id: Some(thread_id.clone()),
                        backend: Some(agent.backend),
                        summary: content,
                        detail: None,
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );
            }
            completed_message = Some(saved);
        }
    }

    // Release concurrency permit BEFORE finalizing DB/UI state or notifying waiters.
    drop(permit);

    // Guard final cleanup by `run_id` so a dying pump can NEVER clobber a newly started run!
    let is_latest = match run_id {
        Some(rid) => state.finish_turn_pump(&thread_id, rid).await,
        None => true,
    };

    if is_latest {
        if clear_thread_running_on_finish {
            let _ = state.db.update_thread_running(&thread_id, false);
        }

        let (final_status, final_reset) = if rate_limited {
            let reset = state
                .limiter
                .get_pause(&agent.id, Some(agent.backend))
                .map(|p| p.display_reset())
                .or(rate_limit_reset_at);
            (AgentStatus::RateLimited, reset)
        } else if let Some(pause) = state.limiter.get_pause(&agent.id, Some(agent.backend)) {
            (AgentStatus::RateLimited, Some(pause.display_reset()))
        } else if had_error && !completed {
            (AgentStatus::Error, None)
        } else {
            (AgentStatus::Idle, None)
        };

        let _ = state
            .db
            .update_agent_status(&agent.id, final_status, final_reset.clone());
        emit_agent_status(&app, &agent.id, final_status, final_reset);
    }

    emit_compliance_status(&app, &state);
    drop(done_guard);

    TurnPumpOutcome {
        completed_message,
        cli_session_id: captured_session_id,
        rate_limited,
        stopped,
    }
}

// ============================================================================
// Shared Channel @mention Orchestration
// ============================================================================

struct ChannelQueueItem {
    target_agent: Agent,
    hop_depth: u32,
    from_agent: Option<(String, String)>,
    prompt_excerpt: String,
}

/// Resolves initial target agents for a user message in a shared channel.
/// Falls back to the first member agent if the user omitted any `@mention`.
fn resolve_initial_channel_targets(content: &str, members: &[Agent]) -> Vec<Agent> {
    let mut targets = compliance::resolve_mentioned_agents(content, members, None);
    if targets.is_empty() {
        if let Some(first) = members.first() {
            targets.push(first.clone());
        }
    }
    targets
}

/// Handoff hops allowed per chain in Automated mode (no confirmation dialogs there).
const AUTOMATED_MAX_HOPS: u32 = 30;

/// Marks an AgentDesk-generated retry so a retry never triggers another retry.
const AUTO_RETRY_MARK: &str = "[AgentDesk auto-retry]";

/// True when `content` @mentions `agent` (plain or quoted handle).
fn mentions_agent(content: &str, agent: &Agent) -> bool {
    content.contains(&format!("@{}", agent.name)) || content.contains(&format!("@\"{}\"", agent.name))
}

/// A queued "Review PR #N at <sha>" for `agent` that is already settled: the PR is merged or
/// closed, or this agent already posted a verdict at that head. Stale queue items otherwise make
/// reviewers redo finished reviews (a large share of the quota in long automated runs).
async fn stale_review_request(
    state: &AppState,
    repo: &str,
    channel_thread_id: &str,
    delta_messages: &[Message],
    agent: &Agent,
) -> Option<String> {
    let latest = delta_messages
        .iter()
        .rev()
        .find(|m| m.agent_id.as_deref() != Some(agent.id.as_str()) && mentions_agent(&m.content, agent))?;
    let re = regex::Regex::new(r"(?i)Review\s+PR\s*#(\d+)\s+at\s+`?([0-9a-f]{7,40})").ok()?;
    let caps = re.captures(&latest.content)?;
    let number: u64 = caps[1].parse().ok()?;
    let sha7: String = caps[2].chars().take(7).collect::<String>().to_ascii_lowercase();
    let header = format!("reviewed pr #{number} at {sha7}");
    let already = state
        .db
        .list_messages_by_thread(channel_thread_id)
        .unwrap_or_default()
        .iter()
        .any(|m| {
            m.agent_id.as_deref() == Some(agent.id.as_str())
                && m.content.to_ascii_lowercase().contains(&header)
                && m.content.contains("VERDICT:")
        });
    if already {
        return Some(format!("already posted a verdict for PR #{number} at {sha7}"));
    }
    if !repo.is_empty() {
        if let Some(pr_state) = crate::orchestration::github::pr_state(Path::new(repo), number).await {
            if pr_state != "OPEN" {
                return Some(format!("PR #{number} is {}", pr_state.to_ascii_lowercase()));
            }
        }
    }
    None
}

fn mcp_tools_lost(reply: &str) -> bool {
    regex::Regex::new(
        r"(?i)unknown tool|mcp[^\n]{0,60}(missing|not (found|loaded|available|connected))|(\bno\b|without|ไม่มี)[^\n]{0,40}mcp tools",
    )
    .map(|re| re.is_match(reply))
    .unwrap_or(false)
}

fn turn_delivered(reply: &str) -> bool {
    regex::Regex::new(r"(?i)VERDICT:|PR\s*#\d+\s+at\s+`?[0-9a-f]{7}")
        .map(|re| re.is_match(reply))
        .unwrap_or(false)
}

#[cfg(test)]
mod auto_retry_tests {
    #[test]
    fn detectors() {
        assert!(super::mcp_tools_lost("blocked: `blender` MCP tools are missing from this session"));
        assert!(super::mcp_tools_lost("call_mcp_tool -> unknown tool: \"call_mcp_tool\""));
        assert!(!super::mcp_tools_lost("Studio playtest passed, 0 errors"));
        assert!(super::mcp_tools_lost("เซสชันไม่มี Roblox Studio MCP tools (`list_roblox_studios`)"));
        assert!(super::mcp_tools_lost("this session has no Roblox Studio MCP tools"));
        assert!(super::turn_delivered("Reviewed PR #12 at abcdef1\nVERDICT: approved"));
        assert!(super::turn_delivered("@\"Mech Game Lead\" PR #85 at 6dc83f8"));
        assert!(!super::turn_delivered("Step 6: I will write the review body"));
    }
}

/// Why a finished turn should be retried once in a fresh state, if at all: the agent's CLI session
/// lost its MCP tools (an agy-internal restart), or one of its tool calls was blocked by the
/// compliance guard (agy then ends the turn instead of continuing).
fn auto_retry_reason(state: &AppState, agent: &Agent, reply: &str, turn_started: &str) -> Option<(bool, String)> {
    if agent.tool_config.allow_mcp && mcp_tools_lost(reply) {
        return Some((
            true,
            "your previous session lost its MCP tools; AgentDesk started a fresh session. Continue your task from where it stopped and finish it in this turn.".to_string(),
        ));
    }
    // A turn that still delivered (a verdict or a PR) needs no retry even if a call was refused.
    if turn_delivered(reply) {
        return None;
    }
    let blocked = state
        .db
        .query_activity_log(&ActivityFilter {
            agent_id: Some(agent.id.clone()),
            search: Some("Compliance blocked".to_string()),
            limit: Some(3),
            ..Default::default()
        })
        .unwrap_or_default()
        .into_iter()
        .find(|e| e.timestamp.as_str() >= turn_started)?;
    Some((
        false,
        format!(
            "one of your tool calls was refused by the AgentDesk compliance guard ({}). That refusal is final: do not repeat or work around it. Finish your task with steps the rules allow (files stay in your workspace or a mech-wt worktree, never under .gemini or credential paths); if the task cannot be done within the rules, report blocked with the reason.",
            truncate_str(&blocked.summary, 160)
        ),
    ))
}

#[allow(clippy::too_many_arguments)]
/// Live channel runs that accept new messages while they run, keyed by channel thread id.
fn channel_inboxes(
) -> &'static std::sync::Mutex<HashMap<String, mpsc::UnboundedSender<Vec<ChannelQueueItem>>>> {
    static INBOXES: std::sync::OnceLock<
        std::sync::Mutex<HashMap<String, mpsc::UnboundedSender<Vec<ChannelQueueItem>>>>,
    > = std::sync::OnceLock::new();
    INBOXES.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// What one channel hop produced: delegations to queue next, and whether the whole run must stop.
struct ChannelHopResult {
    follow_ups: Vec<ChannelQueueItem>,
    stop: bool,
}

/// Shared context of one channel run, cloned into every hop task.
#[derive(Clone)]
struct ChannelHopCtx {
    app: AppHandle,
    state: AppState,
    initial_channel: Channel,
    thread: Thread,
    members: Vec<Agent>,
    user_attachments: Vec<MessageAttachment>,
    cancel_rx: watch::Receiver<bool>,
    /// Work threads with a CLI turn in flight, so a channel Stop can cancel them.
    active_work_threads: std::sync::Arc<std::sync::Mutex<HashSet<String>>>,
}

/// The agent's own thread for work delegated in `channel` (created on first use).
fn channel_work_thread(state: &AppState, channel: &Channel, agent: &Agent) -> Result<Thread, String> {
    let title = format!("#{} · work", channel.name);
    if let Some(t) = state
        .db
        .list_threads(Some(&agent.id))
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|t| t.title == title && t.channel_id.is_none())
    {
        return Ok(t);
    }
    state
        .db
        .create_thread(CreateThreadInput {
            agent_id: agent.id.clone(),
            title: Some(title),
        })
        .map_err(|e| e.to_string())
}

/// Single-step session context ceiling (~80k tokens) above which a shared-channel agent rotates
/// to a fresh CLI session instead of paying 200k–500k context tokens on every subsequent tool step.
const CHANNEL_SESSION_ROTATE_CONTEXT_TOKENS: u64 = 80_000;
const ROTATION_CARRY_MESSAGES: usize = 2;
const ROTATION_CARRY_CHARS_PER_MSG: usize = 1_200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelSessionPolicy {
    KeepExisting,
    FreshForReview,
    RotateBloated,
}

fn evaluate_channel_session_policy(
    work_history: &[Message],
    delta_messages: &[Message],
    target_agent: &Agent,
) -> ChannelSessionPolicy {
    // Reviews must always run in a fresh, unbiased session without dragging prior PR diffs along.
    let asks_for_review = delta_messages.iter().any(|m| {
        m.agent_id.as_deref() != Some(target_agent.id.as_str())
            && (m.role == MessageRole::User
                || compliance::mention::message_mentions_agent(&m.content, &target_agent.name))
            && crate::orchestration::review_guard::looks_like_review_request(&m.content)
    });
    if asks_for_review {
        return ChannelSessionPolicy::FreshForReview;
    }

    // Estimate the single-step context window from the latest completed turn in the work thread.
    if let Some(last_turn) = work_history
        .iter()
        .rev()
        .find(|m| m.role == MessageRole::Assistant && !m.is_error && m.usage.is_some())
    {
        if let Some(ref u) = last_turn.usage {
            let steps = (last_turn.tool_calls.len() as u64).saturating_add(1);
            let total_prompt = u
                .input_tokens
                .saturating_add(u.cache_read_tokens.unwrap_or(0))
                .saturating_add(u.cache_write_tokens.unwrap_or(0));
            if total_prompt / steps >= CHANNEL_SESSION_ROTATE_CONTEXT_TOKENS {
                return ChannelSessionPolicy::RotateBloated;
            }
        }
    }

    ChannelSessionPolicy::KeepExisting
}

fn with_channel_rotation_context(work_history: &[Message], delta_prompt: &str) -> String {
    let recent: Vec<String> = work_history
        .iter()
        .rev()
        .filter(|m| m.role == MessageRole::Assistant && !m.is_error && !m.content.trim().is_empty())
        .take(ROTATION_CARRY_MESSAGES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|m| format!("- {}", truncate_str(m.content.trim(), ROTATION_CARRY_CHARS_PER_MSG)))
        .collect();
    if recent.is_empty() {
        return delta_prompt.to_string();
    }
    format!(
        "[AgentDesk] Started a fresh CLI session to shed old tool-call context bloat. Your most recent channel replies (oldest first):\n{}\n\n{delta_prompt}",
        recent.join("\n")
    )
}

fn enqueue_channel_items_deduped(
    queue: &mut VecDeque<ChannelQueueItem>,
    incoming: impl IntoIterator<Item = ChannelQueueItem>,
) {
    for item in incoming {
        if let Some(existing) = queue
            .iter_mut()
            .find(|q| q.target_agent.id == item.target_agent.id)
        {
            if item.hop_depth < existing.hop_depth {
                existing.hop_depth = item.hop_depth;
                existing.from_agent = item.from_agent;
                existing.prompt_excerpt = item.prompt_excerpt;
            }
        } else {
            queue.push_back(item);
        }
    }
}

/// Copies an agent's final reply from its work thread into the channel thread and shows it there.
/// Tool-call payloads, raw thinking, and usage stay only on `work_thread` so SQLite never stores
/// multi-megabyte tool outputs twice.
fn mirror_reply_into_channel(
    app: &AppHandle,
    state: &AppState,
    channel_thread_id: &str,
    agent_id: &str,
    work_msg: Message,
) -> Message {
    let copy = Message {
        id: Uuid::new_v4().to_string(),
        thread_id: channel_thread_id.to_string(),
        thinking: None,
        tool_calls: Vec::new(),
        usage: None,
        created_at: now_iso(),
        ..work_msg.clone()
    };
    match state.db.insert_message(&copy) {
        Ok(saved) => {
            let _ = app.emit(
                EVENT_STREAM,
                StreamEvent::TurnCompleted {
                    thread_id: channel_thread_id.to_string(),
                    agent_id: agent_id.to_string(),
                    message: saved.clone(),
                    usage: None,
                    cli_session_id: None,
                },
            );
            saved
        }
        Err(_) => work_msg,
    }
}

/// Runs one queued agent turn of a channel run (handoff gate, delta context, session, team plan,
/// @mention routing). Hops of different agents run concurrently; see `run_channel_orchestration`.
async fn run_channel_hop(ctx: ChannelHopCtx, item: ChannelQueueItem) -> ChannelHopResult {
    let ChannelHopCtx {
        app,
        state,
        initial_channel,
        thread,
        members,
        user_attachments,
        mut cancel_rx,
        active_work_threads,
    } = ctx;
    let mut follow_ups: Vec<ChannelQueueItem> = Vec::new();
    if *cancel_rx.borrow() {
        return ChannelHopResult { follow_ups, stop: true };
    }

    // Refresh channel config, member roster, and settings for each hop.
    let channel = state
        .db
        .get_channel(&initial_channel.id)
        .unwrap_or_else(|_| initial_channel.clone());
    let refreshed_members: Vec<Agent> = channel
        .agent_ids
        .iter()
        .filter_map(|aid| state.db.get_agent(aid).ok())
        .collect();
    let members = if refreshed_members.is_empty() {
        members.clone()
    } else {
        refreshed_members
    };
    let settings = state.settings.read().await.clone();

    // 1. Agent-to-agent handoff gate (manual approval or max_delegation_depth guard).
    if let Some((from_id, from_name)) = &item.from_agent {
        // Automated mode never waits for a human: handoffs pass up to AUTOMATED_MAX_HOPS, and a
        // chain that goes past it is ended (logged) instead of hanging on a confirmation dialog.
        if settings.automated_mode {
            let limit = AUTOMATED_MAX_HOPS.max(settings.max_delegation_depth);
            if item.hop_depth > limit {
                record_activity(
                    &app,
                    &state,
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::System,
                        agent_id: Some(item.target_agent.id.clone()),
                        agent_name: Some(item.target_agent.name.clone()),
                        thread_id: Some(thread.id.clone()),
                        backend: Some(item.target_agent.backend),
                        summary: format!(
                            "Automated mode: handoff {} -> @{} dropped at hop {}/{}; post in the channel to start a new chain",
                            from_name, item.target_agent.name, item.hop_depth, limit
                        ),
                        detail: Some(json!({ "channelId": channel.id })),
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );
                return ChannelHopResult { follow_ups, stop: false };
            }
        } else if let Some(reason) = compliance::check_handoff_gate(
            channel.require_handoff_approval,
            item.hop_depth,
            settings.max_delegation_depth,
        ) {
            let req = ChannelHandoffRequest {
                request_id: Uuid::new_v4().to_string(),
                channel_id: channel.id.clone(),
                thread_id: thread.id.clone(),
                from_agent_id: from_id.clone(),
                from_agent_name: from_name.clone(),
                to_agent_id: item.target_agent.id.clone(),
                to_agent_name: item.target_agent.name.clone(),
                prompt_excerpt: truncate_str(&item.prompt_excerpt, 200),
                hop_depth: item.hop_depth,
                max_hops: settings.max_delegation_depth,
                reason: reason.clone(),
                created_at: now_iso(),
            };

            let rx = state.register_pending_handoff(req.clone()).await;
            let _ = app.emit(
                EVENT_STREAM,
                StreamEvent::HandoffRequested {
                    request: req.clone(),
                },
            );

            record_activity(
                &app,
                &state,
                ActivityLogEntry {
                    id: Uuid::new_v4().to_string(),
                    timestamp: now_iso(),
                    kind: ActivityKind::Approval,
                    agent_id: Some(item.target_agent.id.clone()),
                    agent_name: Some(item.target_agent.name.clone()),
                    thread_id: Some(thread.id.clone()),
                    backend: Some(item.target_agent.backend),
                    summary: format!(
                        "Handoff confirmation requested: {} -> @{} (hop {}/{})",
                        from_name,
                        item.target_agent.name,
                        item.hop_depth,
                        settings.max_delegation_depth
                    ),
                    detail: Some(json!({
                        "requestId": req.request_id,
                        "channelId": channel.id,
                        "reason": reason,
                    })),
                    input_tokens: None,
                    output_tokens: None,
                    cost_usd: None,
                },
            );

            if settings.notifications.enabled && settings.notifications.on_approval_needed {
                send_local_notification(
                    &app,
                    &format!("AgentDesk — Handoff approval (#{})", channel.name),
                    &format!(
                        "{} wants to delegate to @{} (hop {}/{})",
                        from_name,
                        item.target_agent.name,
                        item.hop_depth,
                        settings.max_delegation_depth
                    ),
                );
            }

            let approved = tokio::select! {
                decision = rx => decision.unwrap_or(false),
                _ = cancel_rx.changed() => false,
            };

            if *cancel_rx.borrow() {
                return ChannelHopResult { follow_ups, stop: true };
            }
            if !approved {
                return ChannelHopResult { follow_ups, stop: false };
            }
        }
    }

    // 2. Load isolated per-(channel, agent) session and unseen delta messages.
    let session = state
        .db
        .get_channel_agent_session(&channel.id, &item.target_agent.id)
        .ok()
        .flatten();
    let after_msg_id = session
        .as_ref()
        .and_then(|s| s.last_seen_message_id.as_deref());
    let delta_messages = state
        .db
        .list_channel_messages_since(&thread.id, after_msg_id)
        .unwrap_or_default();
    // Snapshot the last channel message ID read BEFORE this turn starts so parallel replies posted
    // while this agent is busy are never skipped on its next turn.
    let snapshot_last_seen_id = delta_messages.last().map(|m| m.id.clone());

    // Skip ghost turns when an already-initialized session has zero unseen peer/user messages
    // (e.g. only its own mirrored reply or system notices arrived since `after_msg_id`).
    if after_msg_id.is_some()
        && !compliance::mention::has_actionable_delta(&delta_messages, &item.target_agent)
    {
        if let Some(ref snap_id) = snapshot_last_seen_id {
            let prior_sid = session.as_ref().and_then(|s| s.cli_session_id.as_deref());
            let _ = state.db.upsert_channel_agent_session(
                &channel.id,
                &item.target_agent.id,
                prior_sid,
                Some(snap_id.as_str()),
            );
        }
        return ChannelHopResult { follow_ups, stop: false };
    }

    // Settled review requests (PR merged/closed, or verdict already posted) are skipped.
    if let Some(reason) = stale_review_request(
        &state,
        settings.auto_merge_repo_path.trim(),
        &thread.id,
        &delta_messages,
        &item.target_agent,
    )
    .await
    {
        if let Some(ref snap_id) = snapshot_last_seen_id {
            let prior_sid = session.as_ref().and_then(|s| s.cli_session_id.as_deref());
            let _ = state.db.upsert_channel_agent_session(
                &channel.id,
                &item.target_agent.id,
                prior_sid,
                Some(snap_id.as_str()),
            );
        }
        record_activity(
            &app,
            &state,
            ActivityLogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: now_iso(),
                kind: ActivityKind::System,
                agent_id: Some(item.target_agent.id.clone()),
                agent_name: Some(item.target_agent.name.clone()),
                thread_id: Some(thread.id.clone()),
                backend: Some(item.target_agent.backend),
                summary: format!("Skipped a stale review request for @{}: {reason}", item.target_agent.name),
                detail: Some(json!({ "channelId": channel.id })),
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            },
        );
        return ChannelHopResult { follow_ups, stop: false };
    }
    let turn_started = now_iso();

    let delta_prompt = compliance::format_delta_context(
        &channel.name,
        &delta_messages,
        &item.target_agent,
        &members,
    );

    // 3. Enforce pause, concurrency cap and rate-limit pauses (zero auto-retry on limits!).
    //    A full concurrency cap is not a provider limit: the delegation waits in line for a
    //    free session slot (bounded, cancellable) instead of being dropped.
    // The CLI turn runs in the agent's own work thread so several agents can run at once
    // (adapters track one run per thread id); its final reply is mirrored into the channel.
    let work_thread = match channel_work_thread(&state, &channel, &item.target_agent) {
        Ok(t) => t,
        Err(err) => {
            emit_and_persist_channel_system_error(
                &app,
                &state,
                &thread.id,
                &item.target_agent.id,
                Some(&item.target_agent.name),
                Some(item.target_agent.backend),
                ActivityKind::Error,
                &format!("Could not open a work thread for @{}: {err}", item.target_agent.name),
                Some(json!({ "channelId": channel.id })),
            );
            return ChannelHopResult { follow_ups, stop: false };
        }
    };
    let mut acquired = state.acquire_session(&item.target_agent, &work_thread.id);
    if matches!(acquired, Err(ComplianceError::ConcurrencyCapReached { .. })) {
        emit_and_persist_channel_system_error(
            &app,
            &state,
            &thread.id,
            &item.target_agent.id,
            Some(&item.target_agent.name),
            Some(item.target_agent.backend),
            ActivityKind::System,
            &format!(
                "@{} is queued: all session slots are busy. It starts when one frees up (up to {} minutes).",
                item.target_agent.name,
                CHANNEL_SLOT_WAIT.as_secs() / 60
            ),
            Some(json!({ "channelId": channel.id, "hopDepth": item.hop_depth, "queued": true })),
        );
        let deadline = tokio::time::Instant::now() + CHANNEL_SLOT_WAIT;
        while matches!(acquired, Err(ComplianceError::ConcurrencyCapReached { .. }))
            && tokio::time::Instant::now() < deadline
        {
            tokio::select! {
                _ = tokio::time::sleep(CHANNEL_SLOT_POLL) => {}
                _ = cancel_rx.changed() => {}
            }
            if *cancel_rx.borrow() {
                break;
            }
            acquired = state.acquire_session(&item.target_agent, &work_thread.id);
        }
        if *cancel_rx.borrow() {
            return ChannelHopResult { follow_ups, stop: true };
        }
    }
    let permit = match acquired {
        Ok(permit) => permit,
        Err(err) => {
            let is_rate_limit = matches!(err, ComplianceError::AgentRateLimited { .. });
            let reason = format_compliance_error_for_agent(
                &item.target_agent.name,
                err,
                &state,
                &item.target_agent.id,
                item.target_agent.backend,
            );
            let err_msg = format!(
                "Channel turn skipped for @{}: {reason}",
                item.target_agent.name
            );
            emit_and_persist_channel_system_error(
                &app,
                &state,
                &thread.id,
                &item.target_agent.id,
                Some(&item.target_agent.name),
                Some(item.target_agent.backend),
                if is_rate_limit {
                    ActivityKind::RateLimit
                } else {
                    ActivityKind::Error
                },
                &err_msg,
                Some(json!({ "channelId": channel.id, "hopDepth": item.hop_depth })),
            );
            // Skip ONLY this agent cleanly; remaining queued agents continue without deadlock.
            return ChannelHopResult { follow_ups, stop: false };
        }
    };

    let work_history = state
        .db
        .list_messages_by_thread(&work_thread.id)
        .unwrap_or_default();
    let stored_cli_session = session.as_ref().and_then(|s| s.cli_session_id.clone());
    let (prior_cli_session, effective_prompt) = if stored_cli_session.is_some() {
        match evaluate_channel_session_policy(&work_history, &delta_messages, &item.target_agent) {
            ChannelSessionPolicy::KeepExisting => (stored_cli_session, delta_prompt.clone()),
            ChannelSessionPolicy::FreshForReview => (None, delta_prompt.clone()),
            ChannelSessionPolicy::RotateBloated => (
                None,
                with_channel_rotation_context(&work_history, &delta_prompt),
            ),
        }
    } else {
        (None, delta_prompt.clone())
    };

    // 4. Register turn pump, mark agent running, and emit `AgentTurnStarted` so UI shows who is speaking.
    // Show the delegated instructions in the work thread, above the agent's reply.
    let _ = state.db.insert_message(&Message {
        id: Uuid::new_v4().to_string(),
        thread_id: work_thread.id.clone(),
        role: MessageRole::User,
        content: format!(
            "[from #{}{}]

{}",
            channel.name,
            item.from_agent
                .as_ref()
                .map(|(_, n)| format!(" · {n}"))
                .unwrap_or_default(),
            effective_prompt
        ),
        thinking: None,
        agent_id: None,
        agent_name: None,
        backend: None,
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        is_error: false,
        created_at: now_iso(),
    });
    let (turn_run_id, turn_done_tx) = state.register_turn_pump(&work_thread.id).await;
    let _ = state.db.update_thread_running(&work_thread.id, true);
    if let Ok(mut set) = active_work_threads.lock() {
        set.insert(work_thread.id.clone());
    }
    let assistant_msg_id = Uuid::new_v4().to_string();
    let _ =
        state
            .db
            .update_agent_status(&item.target_agent.id, AgentStatus::Running, None);
    emit_agent_status(&app, &item.target_agent.id, AgentStatus::Running, None);
    emit_compliance_status(&app, &state);

    let _ = app.emit(
        EVENT_STREAM,
        StreamEvent::AgentTurnStarted {
            thread_id: work_thread.id.clone(),
            agent_id: item.target_agent.id.clone(),
            agent_name: item.target_agent.name.clone(),
            backend: item.target_agent.backend,
            message_id: assistant_msg_id.clone(),
        },
    );

    let request = TurnRequest {
        thread_id: work_thread.id.clone(),
        agent: item.target_agent.clone(),
        user_prompt: effective_prompt,
        attachments: if item.hop_depth == 0 {
            user_attachments.clone()
        } else {
            Vec::new()
        },
        resume_session_id: prior_cli_session.clone(),
        fork_session: false,
        assistant_message_id: Some(assistant_msg_id),
    };

    let (event_tx, event_rx) = mpsc::unbounded_channel::<StreamEvent>();
    if let Err(err) = state.backends.start_turn(request, event_tx).await {
        drop(permit);
        let is_latest = state.finish_turn_pump(&work_thread.id, turn_run_id).await;
        let _ = state.db.update_thread_running(&work_thread.id, false);
        if let Ok(mut set) = active_work_threads.lock() {
            set.remove(&work_thread.id);
        }
        if is_latest {
            let _ = state.db.update_agent_status(
                &item.target_agent.id,
                AgentStatus::Error,
                None,
            );
            emit_agent_status(&app, &item.target_agent.id, AgentStatus::Error, None);
        }
        let _ = turn_done_tx.send(true);
        emit_compliance_status(&app, &state);

        let err_msg = format!(
            "Failed to start channel turn for @{}: {err}",
            item.target_agent.name
        );
        emit_and_persist_channel_system_error(
            &app,
            &state,
            &thread.id,
            &item.target_agent.id,
            Some(&item.target_agent.name),
            Some(item.target_agent.backend),
            ActivityKind::Error,
            &err_msg,
            Some(json!({ "channelId": channel.id })),
        );
        return ChannelHopResult { follow_ups, stop: false };
    }

    // 5. Pump this agent's turn to completion (isolated per-channel-agent session).
    let outcome = pump_turn_events(
        app.clone(),
        state.clone(),
        permit,
        item.target_agent.clone(),
        work_thread.id.clone(),
        event_rx,
        false,
        true,
        Some((turn_run_id, turn_done_tx)),
    )
    .await;
    if let Ok(mut set) = active_work_threads.lock() {
        set.remove(&work_thread.id);
    }

    if outcome.stopped || *cancel_rx.borrow() {
        return ChannelHopResult { follow_ups, stop: true };
    }

    // 6. Persist updated per-(channel, agent) session and route finalized `@mentions`.
    if let Some(work_msg) = outcome.completed_message {
        let completed_msg =
            mirror_reply_into_channel(&app, &state, &thread.id, &item.target_agent.id, work_msg);
        let final_sid = outcome.cli_session_id.or(prior_cli_session);
        // Advance `last_seen_message_id` to `snapshot_last_seen_id` (the last channel message read
        // BEFORE this turn ran), NOT `completed_msg.id`, so messages posted by peers in parallel
        // while this turn was running are never skipped!
        let next_last_seen = if !completed_msg.is_error && !outcome.rate_limited {
            snapshot_last_seen_id
                .as_deref()
                .or(after_msg_id)
                .or(Some(completed_msg.id.as_str()))
        } else {
            after_msg_id
        };
        let retry = if item.prompt_excerpt.starts_with(AUTO_RETRY_MARK) || outcome.rate_limited {
            None
        } else {
            auto_retry_reason(&state, &item.target_agent, &completed_msg.content, &turn_started)
        };
        // A session that lost its MCP tools is dropped so the retry starts a fresh CLI session.
        let keep_sid = match &retry {
            Some((true, _)) => None,
            _ => final_sid.as_deref(),
        };
        let _ = state.db.upsert_channel_agent_session(
            &channel.id,
            &item.target_agent.id,
            keep_sid,
            next_last_seen,
        );
        if let Some((_, note)) = retry {
            let handle = if item.target_agent.name.contains(char::is_whitespace) {
                format!("@\"{}\"", item.target_agent.name)
            } else {
                format!("@{}", item.target_agent.name)
            };
            let content = format!("{AUTO_RETRY_MARK} {handle} {note}");
            let _ = state.db.insert_message(&Message {
                id: Uuid::new_v4().to_string(),
                thread_id: thread.id.clone(),
                role: MessageRole::User,
                content: content.clone(),
                thinking: None,
                agent_id: None,
                agent_name: Some("AgentDesk".to_string()),
                backend: None,
                attachments: Vec::new(),
                tool_calls: Vec::new(),
                usage: None,
                is_error: false,
                created_at: now_iso(),
            });
            follow_ups.push(ChannelQueueItem {
                target_agent: item.target_agent.clone(),
                hop_depth: item.hop_depth + 1,
                from_agent: None,
                prompt_excerpt: content,
            });
        }

        if !completed_msg.is_error && !outcome.rate_limited {
            let mut pause_for_team_plan_approval = false;
            let mut delegated_agent_ids: HashSet<String> = HashSet::new();
            let mut active_members = members.clone();

            // Milestone 4: Detect & process Team Lead's `agentdesk-team-plan` block.
            if let Ok(Some(project)) = state.db.get_project_by_channel(&channel.id) {
                if project.lead_agent_id.as_deref() == Some(item.target_agent.id.as_str()) {
                    if let Some(plan_result) = evaluate_team_plan_from_message(
                        &completed_msg.content,
                        &project,
                        settings.api_key_adapter_enabled,
                        &item.target_agent.name,
                    ) {
                        match plan_result {
                            Ok(validated) => {
                                if !project.require_team_plan_approval
                                    || settings.automated_mode
                                {
                                    match apply_team_plan_agents(&state, &project, &validated)
                                        .await
                                    {
                                        Ok(created_agents) => {
                                            let request_id = Uuid::new_v4().to_string();
                                            let reason = if validated.warnings.is_empty() {
                                                None
                                            } else {
                                                Some(validated.warnings.join(" "))
                                            };
                                            let _ = app.emit(
                                                EVENT_STREAM,
                                                StreamEvent::TeamPlanResolved {
                                                    request_id,
                                                    project_id: project.id.clone(),
                                                    approved: true,
                                                    created_agents: created_agents.clone(),
                                                    reason,
                                                },
                                            );
                                            emit_projects_updated(&app, &state);
                                            record_activity(
                                                &app,
                                                &state,
                                                ActivityLogEntry {
                                                    id: Uuid::new_v4().to_string(),
                                                    timestamp: now_iso(),
                                                    kind: ActivityKind::System,
                                                    agent_id: Some(
                                                        item.target_agent.id.clone(),
                                                    ),
                                                    agent_name: Some(
                                                        item.target_agent.name.clone(),
                                                    ),
                                                    thread_id: Some(thread.id.clone()),
                                                    backend: Some(item.target_agent.backend),
                                                    summary: format!(
                                                        "Team plan applied: created {} specialist(s) for {}",
                                                        created_agents.len(),
                                                        project.name
                                                    ),
                                                    detail: Some(json!({
                                                        "projectId": project.id,
                                                        "createdAgents": created_agents
                                                            .iter()
                                                            .map(|a| &a.name)
                                                            .collect::<Vec<_>>(),
                                                        "warnings": validated.warnings,
                                                    })),
                                                    input_tokens: None,
                                                    output_tokens: None,
                                                    cost_usd: None,
                                                },
                                            );

                                            // Reload members so delegations & @mentions resolve the new specialists.
                                            if let Ok(refreshed_ch) =
                                                state.db.get_channel(&channel.id)
                                            {
                                                let reloaded: Vec<Agent> = refreshed_ch
                                                    .agent_ids
                                                    .iter()
                                                    .filter_map(|aid| {
                                                        state.db.get_agent(aid).ok()
                                                    })
                                                    .collect();
                                                if !reloaded.is_empty() {
                                                    active_members = reloaded;
                                                }
                                            }

                                            // Enqueue validated initial delegations (deduplicated).
                                            for del in &validated.initial_delegations {
                                                if let Some(target) = find_member_by_name(
                                                    &active_members,
                                                    &del.agent_name,
                                                    Some(&item.target_agent.id),
                                                ) {
                                                    if delegated_agent_ids
                                                        .insert(target.id.clone())
                                                    {
                                                        follow_ups.push(ChannelQueueItem {
                                                            target_agent: target,
                                                            hop_depth: item.hop_depth + 1,
                                                            from_agent: Some((
                                                                item.target_agent.id.clone(),
                                                                item.target_agent.name.clone(),
                                                            )),
                                                            prompt_excerpt: del.task.clone(),
                                                        });
                                                    }
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            let err_msg =
                                                format!("Failed to apply team plan: {err}");
                                            emit_and_persist_channel_system_error(
                                                &app,
                                                &state,
                                                &thread.id,
                                                &item.target_agent.id,
                                                Some(&item.target_agent.name),
                                                Some(item.target_agent.backend),
                                                ActivityKind::Error,
                                                &err_msg,
                                                Some(json!({ "projectId": project.id })),
                                            );
                                        }
                                    }
                                } else {
                                    // Approval required: register pending proposal and pause until user responds.
                                    let proposal = TeamPlanProposal {
                                        request_id: Uuid::new_v4().to_string(),
                                        project_id: project.id.clone(),
                                        channel_id: channel.id.clone(),
                                        thread_id: thread.id.clone(),
                                        lead_agent_id: item.target_agent.id.clone(),
                                        lead_agent_name: item.target_agent.name.clone(),
                                        agents: validated.agents,
                                        initial_delegations: validated.initial_delegations,
                                        summary: validated.summary,
                                        created_at: now_iso(),
                                    };
                                    state.register_pending_team_plan(proposal.clone()).await;
                                    let _ = app.emit(
                                        EVENT_STREAM,
                                        StreamEvent::TeamPlanProposed {
                                            proposal: proposal.clone(),
                                        },
                                    );
                                    record_activity(
                                        &app,
                                        &state,
                                        ActivityLogEntry {
                                            id: Uuid::new_v4().to_string(),
                                            timestamp: now_iso(),
                                            kind: ActivityKind::Approval,
                                            agent_id: Some(item.target_agent.id.clone()),
                                            agent_name: Some(item.target_agent.name.clone()),
                                            thread_id: Some(thread.id.clone()),
                                            backend: Some(item.target_agent.backend),
                                            summary: format!(
                                                "Team plan approval requested ({} specialist(s)) for {}",
                                                proposal.agents.len(),
                                                project.name
                                            ),
                                            detail: Some(json!({
                                                "requestId": proposal.request_id,
                                                "projectId": project.id,
                                                "warnings": validated.warnings,
                                            })),
                                            input_tokens: None,
                                            output_tokens: None,
                                            cost_usd: None,
                                        },
                                    );
                                    if settings.notifications.enabled
                                        && settings.notifications.on_approval_needed
                                    {
                                        send_local_notification(
                                            &app,
                                            &format!(
                                                "AgentDesk — Team plan approval ({})",
                                                project.name
                                            ),
                                            &format!(
                                                "{} proposed {} specialist agent(s). Review and approve to create the team.",
                                                item.target_agent.name,
                                                proposal.agents.len()
                                            ),
                                        );
                                    }
                                    pause_for_team_plan_approval = true;
                                }
                            }
                            Err(err_msg) => {
                                emit_and_persist_channel_system_error(
                                    &app,
                                    &state,
                                    &thread.id,
                                    &item.target_agent.id,
                                    Some(&item.target_agent.name),
                                    Some(item.target_agent.backend),
                                    ActivityKind::Error,
                                    &err_msg,
                                    Some(json!({ "projectId": project.id })),
                                );
                            }
                        }
                    }
                }
            }

            if !pause_for_team_plan_approval {
                let mentioned_peers = compliance::resolve_mentioned_agents(
                    &completed_msg.content,
                    &active_members,
                    Some(&item.target_agent.id),
                );
                for peer in mentioned_peers {
                    if delegated_agent_ids.insert(peer.id.clone()) {
                        follow_ups.push(ChannelQueueItem {
                            target_agent: peer,
                            hop_depth: item.hop_depth + 1,
                            from_agent: Some((
                                item.target_agent.id.clone(),
                                item.target_agent.name.clone(),
                            )),
                            prompt_excerpt: completed_msg.content.clone(),
                        });
                    }
                }
            }
        }
    }
    ChannelHopResult { follow_ups, stop: false }
}

async fn run_channel_orchestration(
    app: AppHandle,
    state: AppState,
    initial_channel: Channel,
    thread: Thread,
    members: Vec<Agent>,
    initial_targets: Vec<Agent>,
    user_prompt: String,
    user_attachments: Vec<MessageAttachment>,
    run_id: Uuid,
    mut cancel_rx: watch::Receiver<bool>,
    done_tx: watch::Sender<bool>,
) {
    let done_guard = DoneSignalGuard::new(done_tx);
    let mut queue: VecDeque<ChannelQueueItem> = VecDeque::new();
    enqueue_channel_items_deduped(
        &mut queue,
        initial_targets.into_iter().map(|target_agent| ChannelQueueItem {
            target_agent,
            hop_depth: 0,
            from_agent: None,
            prompt_excerpt: user_prompt.clone(),
        }),
    );

    // Agents run concurrently (each in its own work thread); one agent handles one hop at a time.
    let active_work_threads: std::sync::Arc<std::sync::Mutex<HashSet<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(HashSet::new()));
    let ctx = ChannelHopCtx {
        app: app.clone(),
        state: state.clone(),
        initial_channel: initial_channel.clone(),
        thread: thread.clone(),
        members: members.clone(),
        user_attachments: user_attachments.clone(),
        cancel_rx: cancel_rx.clone(),
        active_work_threads: active_work_threads.clone(),
    };
    let mut running: tokio::task::JoinSet<ChannelHopResult> = tokio::task::JoinSet::new();
    let mut busy: HashMap<tokio::task::Id, String> = HashMap::new();
    let mut stop = false;
    // Messages posted while this run is active join its queue instead of being refused.
    let (inbox_tx, mut inbox_rx) = mpsc::unbounded_channel::<Vec<ChannelQueueItem>>();
    if let Ok(mut map) = channel_inboxes().lock() {
        map.insert(thread.id.clone(), inbox_tx);
    }
    let mut inbox_open = true;
    loop {
        if *cancel_rx.borrow() {
            stop = true;
        }
        while let Ok(items) = inbox_rx.try_recv() {
            enqueue_channel_items_deduped(&mut queue, items);
        }
        if !stop {
            let mut waiting: VecDeque<ChannelQueueItem> = VecDeque::new();
            while let Some(item) = queue.pop_front() {
                if busy.values().any(|a| *a == item.target_agent.id) {
                    enqueue_channel_items_deduped(&mut waiting, std::iter::once(item));
                    continue;
                }
                let agent_id = item.target_agent.id.clone();
                let handle = running.spawn(run_channel_hop(ctx.clone(), item));
                busy.insert(handle.id(), agent_id);
            }
            queue = waiting;
        }
        if running.is_empty() {
            if inbox_open {
                // Close the inbox, then take anything that arrived meanwhile.
                if let Ok(mut map) = channel_inboxes().lock() {
                    map.remove(&thread.id);
                }
                inbox_open = false;
                while let Ok(items) = inbox_rx.try_recv() {
                    enqueue_channel_items_deduped(&mut queue, items);
                }
                if !stop && !queue.is_empty() {
                    continue;
                }
            }
            break;
        }
        tokio::select! {
            Some(items) = inbox_rx.recv(), if inbox_open => {
                enqueue_channel_items_deduped(&mut queue, items);
            }
            joined = running.join_next_with_id() => {
                match joined {
                    Some(Ok((id, result))) => {
                        busy.remove(&id);
                        if result.stop {
                            stop = true;
                        } else {
                            enqueue_channel_items_deduped(&mut queue, result.follow_ups);
                        }
                    }
                    Some(Err(err)) => {
                        busy.remove(&err.id());
                    }
                    None => {}
                }
            }
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    stop = true;
                    let ids: Vec<String> = active_work_threads
                        .lock()
                        .map(|s| s.iter().cloned().collect())
                        .unwrap_or_default();
                    for id in ids {
                        let _ = state.backends.cancel_run(&id).await;
                    }
                }
            }
        }
    }

    if let Ok(mut map) = channel_inboxes().lock() {
        map.remove(&thread.id);
    }

    // Finalize channel run state cleanly — guarded by `run_id` so a dying orchestration
    // can NEVER cancel or clear `is_running` for a newer channel run!
    let (was_current, cancelled_handoffs) = state
        .finish_channel_run(&thread.id, Some(&initial_channel.id), run_id)
        .await;
    for req in cancelled_handoffs {
        let _ = app.emit(
            EVENT_STREAM,
            StreamEvent::HandoffResolved {
                request_id: req.request_id,
                channel_id: req.channel_id,
                approved: false,
                reason: Some("Channel orchestration ended".to_string()),
            },
        );
    }
    if was_current {
        let _ = state.db.update_thread_running(&thread.id, false);
    }
    emit_compliance_status(&app, &state);
    drop(done_guard);
}

// ============================================================================
// Agents
// ============================================================================

fn reconcile_agent_rate_limit_status(state: &AppState, agent: &mut Agent) {
    if let Some(pause) = state.limiter.get_pause(&agent.id, Some(agent.backend)) {
        agent.status = AgentStatus::RateLimited;
        agent.rate_limit_reset_at = Some(pause.display_reset());
    } else if agent.status == AgentStatus::RateLimited {
        // Rate-limit pause has expired or been cleared in UsageLimiter — clear stale SQLite status.
        let _ = state
            .db
            .update_agent_status(&agent.id, AgentStatus::Idle, None);
        agent.status = AgentStatus::Idle;
        agent.rate_limit_reset_at = None;
    }
}

fn list_agents_core(state: &AppState) -> Result<Vec<Agent>, String> {
    let mut agents = state.db.list_agents().map_err(|e| e.to_string())?;
    for agent in &mut agents {
        reconcile_agent_rate_limit_status(state, agent);
    }
    Ok(agents)
}

fn get_agent_core(state: &AppState, agent_id: &str) -> Result<Agent, String> {
    let mut agent = state.db.get_agent(agent_id).map_err(|e| e.to_string())?;
    reconcile_agent_rate_limit_status(state, &mut agent);
    Ok(agent)
}

fn create_agent_core(state: &AppState, input: CreateAgentInput) -> Result<Agent, String> {
    validate_existing_agent_workspace(&input.workspace_path)?;
    state.db.create_agent(input).map_err(|e| e.to_string())
}

fn update_agent_core(state: &AppState, mut input: UpdateAgentInput) -> Result<Agent, String> {
    if let Some(ws) = input.workspace_path.as_deref() {
        validate_existing_agent_workspace(ws)?;
    }
    let existing = state.db.get_agent(&input.id).map_err(|e| e.to_string())?;
    let switching = input.backend.is_some_and(|b| b != existing.backend);
    if switching {
        let threads = state
            .db
            .list_threads(Some(&existing.id))
            .map_err(|e| e.to_string())?;
        if threads.iter().any(|t| t.is_running) {
            return Err(format!(
                "`{}` is running a turn. Stop it before switching backend.",
                existing.name
            ));
        }
        // A model id from the old CLI is meaningless on the new one: fall back to its default.
        if input.model.is_none() {
            input.model = Some(String::new());
        }
    }
    let updated = state.db.update_agent(input).map_err(|e| e.to_string())?;
    if switching {
        state
            .db
            .clear_agent_cli_sessions(&updated.id)
            .map_err(|e| e.to_string())?;
    }
    Ok(updated)
}

const CARRY_MAX_MESSAGES: usize = 20;
const CARRY_MAX_CHARS_PER_MESSAGE: usize = 1_500;
const CARRY_MAX_TOTAL_CHARS: usize = 12_000;

/// After an agent moves to another backend its old CLI session is gone. When the thread has no
/// session yet and holds replies from a different backend, prefix the prompt with the recent
/// conversation (oldest first, capped) so the new backend can continue the work.
fn with_backend_switch_context(history: &[Message], agent: &Agent, prompt: &str) -> String {
    let previous_backend = history.iter().rev().find_map(|m| match (m.role, m.backend) {
        (MessageRole::Assistant, Some(b)) if b != agent.backend => Some(b),
        _ => None,
    });
    let Some(previous_backend) = previous_backend else {
        return prompt.to_string();
    };

    let mut msgs: Vec<&Message> = history
        .iter()
        .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
        .filter(|m| !m.is_error && !m.content.trim().is_empty())
        .collect();
    // The current prompt is already stored as the last user message.
    if msgs
        .last()
        .is_some_and(|m| m.role == MessageRole::User && m.content.trim() == prompt.trim())
    {
        msgs.pop();
    }
    if msgs.is_empty() {
        return prompt.to_string();
    }
    let start = msgs.len().saturating_sub(CARRY_MAX_MESSAGES);
    let mut lines: Vec<String> = msgs[start..]
        .iter()
        .map(|m| {
            let who = match m.role {
                MessageRole::User => "User".to_string(),
                _ => format!(
                    "Assistant ({})",
                    m.backend
                        .map(crate::backends::backend_display_name)
                        .unwrap_or("unknown backend")
                ),
            };
            format!("{who}: {}", truncate_str(m.content.trim(), CARRY_MAX_CHARS_PER_MESSAGE))
        })
        .collect();
    // Keep the newest messages when the whole block is too long.
    while lines.len() > 1
        && lines.iter().map(|l| l.chars().count() + 2).sum::<usize>() > CARRY_MAX_TOTAL_CHARS
    {
        lines.remove(0);
    }

    format!(
        "[AgentDesk] This conversation was running on {from}; it now continues on {to}. \
The previous session is not available here, so these are the most recent messages (oldest first). \
Use them as context; the files in the workspace are unchanged.\n\
--- Previous conversation ---\n{body}\n--- End of previous conversation ---\n\n{prompt}",
        from = crate::backends::backend_display_name(previous_backend),
        to = crate::backends::backend_display_name(agent.backend),
        body = lines.join("\n\n"),
    )
}

#[tauri::command]
pub async fn list_agents(state: State<'_, AppState>) -> Result<Vec<Agent>, String> {
    list_agents_core(state.inner())
}

#[tauri::command]
pub async fn get_agent(state: State<'_, AppState>, agent_id: String) -> Result<Agent, String> {
    get_agent_core(state.inner(), &agent_id)
}

#[tauri::command]
pub async fn create_agent(
    state: State<'_, AppState>,
    input: CreateAgentInput,
) -> Result<Agent, String> {
    create_agent_core(state.inner(), input)
}

#[tauri::command]
pub async fn update_agent(
    app: AppHandle,
    state: State<'_, AppState>,
    input: UpdateAgentInput,
) -> Result<Agent, String> {
    let before = state.db.get_agent(&input.id).ok().map(|a| a.backend);
    let updated = update_agent_core(state.inner(), input)?;
    if let Some(from) = before.filter(|b| *b != updated.backend) {
        record_activity(
            &app,
            state.inner(),
            ActivityLogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: now_iso(),
                kind: ActivityKind::System,
                agent_id: Some(updated.id.clone()),
                agent_name: Some(updated.name.clone()),
                thread_id: None,
                backend: Some(updated.backend),
                summary: format!(
                    "Switched `{}` from {} to {}. Old CLI sessions cleared; the next message in each thread carries the recent conversation.",
                    updated.name,
                    crate::backends::backend_display_name(from),
                    crate::backends::backend_display_name(updated.backend)
                ),
                detail: None,
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            },
        );
    }
    Ok(updated)
}

#[tauri::command]
pub async fn resume_rate_limited_agent(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: String,
) -> Result<Agent, String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    state.limiter.clear_agent_pause(&agent.id);
    state.limiter.clear_backend_pause(agent.backend);

    let _ = state
        .db
        .update_agent_status(&agent.id, AgentStatus::Idle, None);
    emit_agent_status(&app, &agent.id, AgentStatus::Idle, None);
    emit_compliance_status(&app, state.inner());

    record_activity(
        &app,
        state.inner(),
        ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_iso(),
            kind: ActivityKind::System,
            agent_id: Some(agent.id.clone()),
            agent_name: Some(agent.name.clone()),
            thread_id: None,
            backend: Some(agent.backend),
            summary: format!("Manually resumed rate-limited agent `{}`", agent.name),
            detail: None,
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        },
    );

    get_agent_core(state.inner(), &agent.id)
}

#[tauri::command]
pub async fn delete_agent(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: String,
) -> Result<(), String> {
    // 1. Cancel any running direct threads belonging to this agent before deletion.
    if let Ok(threads) = state.db.list_threads(Some(&agent_id)) {
        for thread in threads {
            if thread.is_running || state.has_active_turn_pump(&thread.id).await {
                let _ = state.backends.cancel_run(&thread.id).await;
                state
                    .wait_for_turn_pump_exit(&thread.id, Duration::from_secs(3))
                    .await;
            }
        }
    }

    // 2. Cancel any active shared-channel orchestrations where this agent is participating.
    if let Ok(channels) = state.db.list_channels() {
        let all_threads = state.db.list_threads(None).unwrap_or_default();
        for channel in channels {
            if !channel.agent_ids.iter().any(|aid| aid == &agent_id) {
                continue;
            }
            for thread in all_threads
                .iter()
                .filter(|t| t.channel_id.as_deref() == Some(channel.id.as_str()))
            {
                if thread.is_running
                    || state.has_active_channel_run(&thread.id).await
                    || state.has_active_turn_pump(&thread.id).await
                {
                    let (cancelled, done_rx) = state
                        .cancel_channel_orchestration_with_rx(&thread.id, Some(&channel.id))
                        .await;
                    for req in cancelled {
                        let _ = app.emit(
                            EVENT_STREAM,
                            StreamEvent::HandoffResolved {
                                request_id: req.request_id,
                                channel_id: req.channel_id,
                                approved: false,
                                reason: Some("Participant agent deleted".to_string()),
                            },
                        );
                    }
                    let _ = state.backends.cancel_run(&thread.id).await;
                    if let Some(mut rx) = done_rx {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(3), rx.wait_for(|d| *d)).await;
                    }
                    state
                        .wait_for_turn_pump_exit(&thread.id, Duration::from_secs(3))
                        .await;
                    if !state.has_active_channel_run(&thread.id).await {
                        let _ = state.db.update_thread_running(&thread.id, false);
                    }
                }
            }
        }
    }

    // 3. Clear any pending team plan proposals authored by this agent.
    let cancelled_plans = state.clear_pending_team_plans_for_agent(&agent_id).await;
    for plan in cancelled_plans {
        let _ = app.emit(
            EVENT_STREAM,
            StreamEvent::TeamPlanResolved {
                request_id: plan.request_id,
                project_id: plan.project_id,
                approved: false,
                created_agents: Vec::new(),
                reason: Some("Lead agent deleted".to_string()),
            },
        );
    }

    state.limiter.clear_agent_pause(&agent_id);
    state.db.delete_agent(&agent_id).map_err(|e| e.to_string())
}

// ============================================================================
// Threads & Chat
// ============================================================================

#[tauri::command]
pub async fn list_threads(
    state: State<'_, AppState>,
    agent_id: Option<String>,
) -> Result<Vec<Thread>, String> {
    state
        .db
        .list_threads(agent_id.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn create_thread(
    state: State<'_, AppState>,
    input: CreateThreadInput,
) -> Result<Thread, String> {
    state.db.create_thread(input).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_thread(
    app: AppHandle,
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<(), String> {
    let (cancelled_handoffs, done_rx) = state
        .cancel_channel_orchestration_with_rx(&thread_id, None)
        .await;
    for req in cancelled_handoffs {
        let _ = app.emit(
            EVENT_STREAM,
            StreamEvent::HandoffResolved {
                request_id: req.request_id,
                channel_id: req.channel_id,
                approved: false,
                reason: Some("Thread deleted".to_string()),
            },
        );
    }
    let _ = state.backends.cancel_run(&thread_id).await;
    if let Some(mut rx) = done_rx {
        let _ = tokio::time::timeout(Duration::from_secs(3), rx.wait_for(|d| *d)).await;
    }
    state
        .wait_for_turn_pump_exit(&thread_id, Duration::from_secs(3))
        .await;
    state.forked_pending_threads.write().await.remove(&thread_id);
    state
        .db
        .delete_thread(&thread_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_thread_messages(
    state: State<'_, AppState>,
    thread_id: String,
    limit: Option<u32>,
    before_id: Option<String>,
) -> Result<Vec<Message>, String> {
    // Without a limit the whole thread is returned (older callers); the UI pages with a limit.
    match limit {
        Some(limit) => state
            .db
            .list_messages_page(&thread_id, limit.max(1), before_id.as_deref()),
        None => state.db.list_messages_by_thread(&thread_id),
    }
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    input: SendMessageInput,
) -> Result<Message, String> {
    let thread = state
        .db
        .get_thread(&input.thread_id)
        .map_err(|e| e.to_string())?;
    let agent_id = thread
        .agent_id
        .clone()
        .ok_or_else(|| "Thread has no assigned agent".to_string())?;
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;

    // Validate rate-limit pause BEFORE inserting the user message so failed sends don't pollute history.
    if let Some(pause) = state.limiter.get_pause(&agent.id, Some(agent.backend)) {
        return Err(format_agent_rate_limit_error(&agent.name, &pause));
    }

    let user_message = Message {
        id: Uuid::new_v4().to_string(),
        thread_id: thread.id.clone(),
        role: MessageRole::User,
        content: input.content.clone(),
        thinking: None,
        agent_id: Some(agent.id.clone()),
        agent_name: Some(agent.name.clone()),
        backend: Some(agent.backend),
        attachments: input.attachments.clone(),
        tool_calls: Vec::new(),
        usage: None,
        is_error: false,
        created_at: now_iso(),
    };

    let saved_user_msg = state
        .db
        .insert_message(&user_message)
        .map_err(|e| e.to_string())?;

    // Auto-title generic threads from first prompt.
    if thread.title == "New Thread" || thread.title.trim().is_empty() {
        let auto_title = truncate_str(input.content.trim(), 48);
        if !auto_title.is_empty() {
            let _ = state.db.update_thread_title(&thread.id, &auto_title);
        }
    }

    if let Err(err) = launch_turn(
        app,
        state.inner().clone(),
        thread,
        agent,
        input.content,
        input.attachments,
    )
    .await
    {
        // Roll back the unsent user message on immediate launch/cap failure so the user can retry cleanly.
        let _ = state.db.delete_message(&saved_user_msg.id);
        return Err(err);
    }

    Ok(saved_user_msg)
}

#[tauri::command]
pub async fn stop_thread(
    app: AppHandle,
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<(), String> {
    // Cancel any active shared-channel orchestration loop & pending handoffs first.
    let (cancelled_handoffs, channel_done_rx) = state
        .cancel_channel_orchestration_with_rx(&thread_id, None)
        .await;
    for req in cancelled_handoffs {
        let _ = app.emit(
            EVENT_STREAM,
            StreamEvent::HandoffResolved {
                request_id: req.request_id,
                channel_id: req.channel_id,
                approved: false,
                reason: Some("Stopped by user".to_string()),
            },
        );
    }

    state
        .backends
        .cancel_run(&thread_id)
        .await
        .map_err(|e| e.to_string())?;

    // Wait briefly for the cancelled channel orchestration and turn pump to exit and release
    // their `SessionPermit` before returning so an immediate retry/send never hits a stale cap.
    if let Some(mut rx) = channel_done_rx {
        let _ = tokio::time::timeout(Duration::from_secs(3), rx.wait_for(|done| *done)).await;
    }
    state
        .wait_for_turn_pump_exit(&thread_id, Duration::from_secs(3))
        .await;

    // Only clear `is_running` if no newer run has started on this thread in the meantime.
    if !state.has_active_channel_run(&thread_id).await
        && !state.has_active_turn_pump(&thread_id).await
    {
        let _ = state.db.update_thread_running(&thread_id, false);
        if let Ok(thread) = state.db.get_thread(&thread_id) {
            if let Some(agent_id) = thread.agent_id {
                if let Ok(agent) = state.db.get_agent(&agent_id) {
                    if state
                        .limiter
                        .get_pause(&agent.id, Some(agent.backend))
                        .is_none()
                    {
                        let _ = state
                            .db
                            .update_agent_status(&agent.id, AgentStatus::Idle, None);
                        emit_agent_status(&app, &agent.id, AgentStatus::Idle, None);
                    }
                }
            }
        }
    }
    emit_compliance_status(&app, state.inner());
    Ok(())
}

#[tauri::command]
pub async fn retry_last_turn(
    app: AppHandle,
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<Message, String> {
    let thread = state.db.get_thread(&thread_id).map_err(|e| e.to_string())?;
    let messages = state
        .db
        .list_messages_by_thread(&thread_id)
        .map_err(|e| e.to_string())?;
    let last_user_msg = messages
        .into_iter()
        .rev()
        .find(|m| m.role == MessageRole::User)
        .ok_or_else(|| "No previous user message found to retry".to_string())?;

    // Support retrying on shared channel threads cleanly as well as direct threads.
    if let Some(channel_id) = thread.channel_id.clone() {
        let channel = state
            .db
            .get_channel(&channel_id)
            .map_err(|e| e.to_string())?;
        let mut members = Vec::with_capacity(channel.agent_ids.len());
        for aid in &channel.agent_ids {
            if let Ok(agent) = state.db.get_agent(aid) {
                members.push(agent);
            }
        }
        if members.is_empty() {
            return Err(
                "Shared channel has no valid member agents. Add at least one agent first."
                    .to_string(),
            );
        }

        if thread.is_running
            || state.has_active_channel_run(&thread_id).await
            || state.has_active_turn_pump(&thread_id).await
        {
            let (cancelled_handoffs, done_rx) = state
                .cancel_channel_orchestration_with_rx(&thread_id, Some(&channel_id))
                .await;
            for req in cancelled_handoffs {
                let _ = app.emit(
                    EVENT_STREAM,
                    StreamEvent::HandoffResolved {
                        request_id: req.request_id,
                        channel_id: req.channel_id,
                        approved: false,
                        reason: Some("Retrying last turn".to_string()),
                    },
                );
            }
            let _ = state.backends.cancel_run(&thread_id).await;
            if let Some(mut rx) = done_rx {
                let _ = tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|d| *d)).await;
            }
            state
                .wait_for_turn_pump_exit(&thread_id, Duration::from_secs(5))
                .await;
        }

        let (run_id, cancel_rx, done_tx) = state
            .register_channel_run(&thread.id)
            .await
            .map_err(|_| {
                "This channel already has an active run; wait for completion or click Stop."
                    .to_string()
            })?;

        if let Err(err) = state
            .db
            .delete_messages_after(&thread_id, &last_user_msg.id)
        {
            let _ = state
                .finish_channel_run(&thread.id, Some(&channel.id), run_id)
                .await;
            let _ = done_tx.send(true);
            return Err(err.to_string());
        }

        let initial_targets = resolve_initial_channel_targets(&last_user_msg.content, &members);
        let _ = state.db.update_thread_running(&thread.id, true);

        tokio::spawn(run_channel_orchestration(
            app,
            state.inner().clone(),
            channel,
            thread,
            members,
            initial_targets,
            last_user_msg.content.clone(),
            last_user_msg.attachments.clone(),
            run_id,
            cancel_rx,
            done_tx,
        ));

        return Ok(last_user_msg);
    }

    let agent_id = thread
        .agent_id
        .clone()
        .ok_or_else(|| "Thread has no assigned agent".to_string())?;
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;

    // 1. Await BOTH adapter cancellation AND previous pump exit (releasing its SessionPermit)
    //    before checking rate-limit / acquiring the new permit.
    if thread.is_running || state.has_active_turn_pump(&thread_id).await {
        let _ = state.backends.cancel_run(&thread_id).await;
        state
            .wait_for_turn_pump_exit(&thread_id, Duration::from_secs(5))
            .await;
    }

    // 2. Check rate-limit pause AND acquire the new SessionPermit BEFORE deleting history so
    //    failed retries (rate-limit / concurrency cap) NEVER wipe previous assistant messages!
    if let Some(pause) = state.limiter.get_pause(&agent.id, Some(agent.backend)) {
        return Err(format_agent_rate_limit_error(&agent.name, &pause));
    }
    let permit = state
        .acquire_session(&agent, &thread.id)
        .map_err(|err| {
            format_compliance_error_for_agent(
                &agent.name,
                err,
                state.inner(),
                &agent.id,
                agent.backend,
            )
        })?;

    // 3. Remove previous assistant/tool messages after the last user message.
    //    (If DB delete fails, `permit` drops automatically and releases the slot.)
    state
        .db
        .delete_messages_after(&thread_id, &last_user_msg.id)
        .map_err(|e| e.to_string())?;

    launch_turn_with_permit(
        app,
        state.inner().clone(),
        thread,
        agent,
        last_user_msg.content.clone(),
        last_user_msg.attachments.clone(),
        permit,
    )
    .await?;

    Ok(last_user_msg)
}

#[tauri::command]
pub async fn fork_thread(
    state: State<'_, AppState>,
    thread_id: String,
    title: Option<String>,
) -> Result<Thread, String> {
    let original = state.db.get_thread(&thread_id).map_err(|e| e.to_string())?;
    let forked = state
        .db
        .fork_thread(&thread_id, title, original.cli_session_id.clone())
        .map_err(|e| e.to_string())?;

    if original.cli_session_id.is_some() {
        state
            .forked_pending_threads
            .write()
            .await
            .insert(forked.id.clone());
    }

    Ok(forked)
}

#[tauri::command]
pub async fn mark_thread_read(
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<(), String> {
    state
        .db
        .mark_thread_read(&thread_id)
        .map_err(|e| e.to_string())
}

// ============================================================================
// Approvals
// ============================================================================

#[tauri::command]
pub async fn respond_tool_approval(
    state: State<'_, AppState>,
    decision: ApprovalDecision,
) -> Result<(), String> {
    state
        .backends
        .respond_approval(decision)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_pending_approvals(
    state: State<'_, AppState>,
    thread_id: Option<String>,
) -> Result<Vec<ToolApprovalRequest>, String> {
    Ok(state
        .backends
        .list_pending_approvals(thread_id.as_deref())
        .await)
}

// ============================================================================
// Backends & Auth
// ============================================================================

#[tauri::command]
pub async fn get_backend_statuses(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<BackendStatus>, String> {
    let statuses: Vec<BackendStatus> = state
        .backends
        .detect_all_statuses()
        .await
        .into_iter()
        .map(|s| apply_rate_limit_overlay(state.inner(), s))
        .collect();
    for status in &statuses {
        let _ = app.emit(EVENT_BACKEND_STATUS, status);
    }
    Ok(statuses)
}

#[tauri::command]
pub async fn refresh_backend_status(
    app: AppHandle,
    state: State<'_, AppState>,
    backend: BackendKind,
) -> Result<BackendStatus, String> {
    let status = apply_rate_limit_overlay(
        state.inner(),
        state.backends.detect_status(backend).await,
    );
    let _ = app.emit(EVENT_BACKEND_STATUS, &status);
    Ok(status)
}

#[tauri::command]
pub async fn open_backend_login(
    state: State<'_, AppState>,
    backend: BackendKind,
) -> Result<(), String> {
    state
        .backends
        .open_login_terminal(backend)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_backend_models(
    state: State<'_, AppState>,
    backend: BackendKind,
) -> Result<Vec<String>, String> {
    Ok(state.backends.list_models(backend).await)
}

#[tauri::command]
pub async fn get_backend_quotas(state: State<'_, AppState>) -> Result<Vec<BackendQuota>, String> {
    Ok(state.backends.get_all_quotas().await)
}

// ============================================================================
// Shared Channels & @mention Handoffs (Milestone 2)
// ============================================================================

#[tauri::command]
pub async fn list_channels(state: State<'_, AppState>) -> Result<Vec<Channel>, String> {
    state.db.list_channels().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_channel(
    state: State<'_, AppState>,
    channel_id: String,
) -> Result<Channel, String> {
    state.db.get_channel(&channel_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn create_channel(
    state: State<'_, AppState>,
    input: CreateChannelInput,
) -> Result<Channel, String> {
    state.db.create_channel(input).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn update_channel(
    state: State<'_, AppState>,
    input: UpdateChannelInput,
) -> Result<Channel, String> {
    state.db.update_channel(input).map_err(|e| e.to_string())
}

/// Computes the ordered, deduplicated subset of `candidate_ids` that are NOT referenced by any
/// remaining project (`lead_agent_id`) or remaining channel (`agent_ids`), excluding the optional
/// project/channel currently being deleted.
fn find_exclusive_agents_to_delete(
    db: &Database,
    candidate_ids: &[String],
    excluding_project_id: Option<&str>,
    excluding_channel_id: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut deduped = Vec::with_capacity(candidate_ids.len());
    let mut seen = HashSet::new();
    for id in candidate_ids {
        if !id.is_empty() && seen.insert(id.as_str()) {
            deduped.push(id.clone());
        }
    }
    if deduped.is_empty() {
        return Ok(Vec::new());
    }

    let mut used_elsewhere = HashSet::new();
    for project in db.list_projects().map_err(|e| e.to_string())? {
        if excluding_project_id == Some(project.id.as_str()) {
            continue;
        }
        if let Some(lead_id) = project.lead_agent_id {
            used_elsewhere.insert(lead_id);
        }
    }
    for channel in db.list_channels().map_err(|e| e.to_string())? {
        if excluding_channel_id == Some(channel.id.as_str()) {
            continue;
        }
        for agent_id in channel.agent_ids {
            used_elsewhere.insert(agent_id);
        }
    }

    Ok(deduped
        .into_iter()
        .filter(|id| !used_elsewhere.contains(id))
        .collect())
}

/// Cleanly cancels active direct threads, pending team plans, and rate-limit pauses for each
/// `agent_id`, deletes the agent from SQLite, and returns the list of successfully deleted IDs.
async fn delete_agents_cleanly(
    app: Option<&AppHandle>,
    state: &AppState,
    agent_ids: &[String],
) -> Vec<String> {
    let mut deleted = Vec::with_capacity(agent_ids.len());

    for agent_id in agent_ids {
        if let Ok(threads) = state.db.list_threads(Some(agent_id)) {
            for thread in threads {
                if thread.is_running || state.has_active_turn_pump(&thread.id).await {
                    let _ = state.backends.cancel_run(&thread.id).await;
                    state
                        .wait_for_turn_pump_exit(&thread.id, Duration::from_secs(3))
                        .await;
                }
            }
        }

        let cancelled_plans = state.clear_pending_team_plans_for_agent(agent_id).await;
        if let Some(app_handle) = app {
            for plan in cancelled_plans {
                let _ = app_handle.emit(
                    EVENT_STREAM,
                    StreamEvent::TeamPlanResolved {
                        request_id: plan.request_id,
                        project_id: plan.project_id,
                        approved: false,
                        created_agents: Vec::new(),
                        reason: Some("Agent deleted".to_string()),
                    },
                );
            }
        }

        state.limiter.clear_agent_pause(agent_id);
        if state.db.delete_agent(agent_id).is_ok() {
            deleted.push(agent_id.clone());
        }
    }

    deleted
}

async fn delete_channel_core(
    app: Option<&AppHandle>,
    state: &AppState,
    channel_id: &str,
    delete_agents: bool,
) -> Result<Vec<String>, String> {
    let channel = state.db.get_channel(channel_id).map_err(|e| e.to_string())?;
    let candidate_agent_ids = channel.agent_ids;

    // Cancel any active run & pending handoffs on this channel's canonical thread before cascading delete.
    if let Ok(thread) = state.db.get_or_create_channel_thread(channel_id) {
        let cancelled = state
            .cancel_channel_orchestration(&thread.id, Some(channel_id))
            .await;
        if let Some(app_handle) = app {
            for req in cancelled {
                let _ = app_handle.emit(
                    EVENT_STREAM,
                    StreamEvent::HandoffResolved {
                        request_id: req.request_id,
                        channel_id: req.channel_id,
                        approved: false,
                        reason: Some("Channel deleted".to_string()),
                    },
                );
            }
        }
        let _ = state.backends.cancel_run(&thread.id).await;
    }

    state
        .db
        .delete_channel(channel_id)
        .map_err(|e| e.to_string())?;

    let deleted_agent_ids = if delete_agents {
        let exclusive_ids = find_exclusive_agents_to_delete(
            &state.db,
            &candidate_agent_ids,
            None,
            Some(channel_id),
        )?;
        let deleted = delete_agents_cleanly(app, state, &exclusive_ids).await;
        if let Some(app_handle) = app {
            emit_compliance_status(app_handle, state);
        }
        deleted
    } else {
        Vec::new()
    };

    Ok(deleted_agent_ids)
}

#[tauri::command]
pub async fn delete_channel(
    app: AppHandle,
    state: State<'_, AppState>,
    channel_id: String,
    delete_agents: Option<bool>,
) -> Result<Vec<String>, String> {
    delete_channel_core(
        Some(&app),
        state.inner(),
        &channel_id,
        delete_agents.unwrap_or(false),
    )
    .await
}

#[tauri::command]
pub async fn get_channel_thread(
    state: State<'_, AppState>,
    channel_id: String,
) -> Result<Thread, String> {
    state
        .db
        .get_or_create_channel_thread(&channel_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn send_channel_message(
    app: AppHandle,
    state: State<'_, AppState>,
    input: SendChannelMessageInput,
) -> Result<Message, String> {
    let channel = state
        .db
        .get_channel(&input.channel_id)
        .map_err(|e| e.to_string())?;
    let thread = state
        .db
        .get_or_create_channel_thread(&channel.id)
        .map_err(|e| e.to_string())?;

    // A run is active: add this message to its queue so people can post at any time.
    if state.has_active_channel_run(&thread.id).await {
        let inbox = channel_inboxes()
            .lock()
            .ok()
            .and_then(|m| m.get(&thread.id).cloned());
        if let Some(inbox) = inbox {
            let mut members = Vec::with_capacity(channel.agent_ids.len());
            for aid in &channel.agent_ids {
                if let Ok(agent) = state.db.get_agent(aid) {
                    members.push(agent);
                }
            }
            let targets = resolve_initial_channel_targets(&input.content, &members);
            let saved = state
                .db
                .insert_message(&Message {
                    id: Uuid::new_v4().to_string(),
                    thread_id: thread.id.clone(),
                    role: MessageRole::User,
                    content: input.content.clone(),
                    thinking: None,
                    agent_id: None,
                    agent_name: None,
                    backend: None,
                    attachments: input.attachments.clone(),
                    tool_calls: Vec::new(),
                    usage: None,
                    is_error: false,
                    created_at: now_iso(),
                })
                .map_err(|e| e.to_string())?;
            let items: Vec<ChannelQueueItem> = targets
                .iter()
                .cloned()
                .map(|target_agent| ChannelQueueItem {
                    target_agent,
                    hop_depth: 0,
                    from_agent: None,
                    prompt_excerpt: input.content.clone(),
                })
                .collect();
            if inbox.send(items).is_ok() {
                record_activity(
                    &app,
                    state.inner(),
                    ActivityLogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: now_iso(),
                        kind: ActivityKind::Prompt,
                        agent_id: None,
                        agent_name: Some(format!("#{}", channel.name)),
                        thread_id: Some(thread.id.clone()),
                        backend: None,
                        summary: truncate_str(&input.content, 140),
                        detail: Some(json!({
                            "channelId": channel.id,
                            "joinedActiveRun": true,
                            "initialTargets": targets.iter().map(|a| &a.name).collect::<Vec<_>>(),
                        })),
                        input_tokens: None,
                        output_tokens: None,
                        cost_usd: None,
                    },
                );
                return Ok(saved);
            }
            let _ = state.db.delete_message(&saved.id);
        }
        return Err(
            "This channel's run is finishing; send the message again in a moment.".to_string(),
        );
    }
    if thread.is_running {
        let _ = state.db.update_thread_running(&thread.id, false);
    }

    // Load member agents in channel order.
    let mut members = Vec::with_capacity(channel.agent_ids.len());
    for aid in &channel.agent_ids {
        if let Ok(agent) = state.db.get_agent(aid) {
            members.push(agent);
        }
    }
    if members.is_empty() {
        return Err(
            "Shared channel has no valid member agents. Add at least one agent first.".to_string(),
        );
    }

    let initial_targets = resolve_initial_channel_targets(&input.content, &members);

    // Atomically claim the channel run slot with a unique `run_id` BEFORE inserting user message.
    let (run_id, cancel_rx, done_tx) = state
        .register_channel_run(&thread.id)
        .await
        .map_err(|_| {
            "This channel already has an active run; wait for completion or click Stop.".to_string()
        })?;

    // Persist user message into the channel's canonical thread.
    let user_msg = Message {
        id: Uuid::new_v4().to_string(),
        thread_id: thread.id.clone(),
        role: MessageRole::User,
        content: input.content.clone(),
        thinking: None,
        agent_id: None,
        agent_name: None,
        backend: None,
        attachments: input.attachments.clone(),
        tool_calls: Vec::new(),
        usage: None,
        is_error: false,
        created_at: now_iso(),
    };
    let saved_user_msg = match state.db.insert_message(&user_msg) {
        Ok(msg) => msg,
        Err(err) => {
            let _ = state
                .finish_channel_run(&thread.id, Some(&channel.id), run_id)
                .await;
            let _ = done_tx.send(true);
            return Err(err.to_string());
        }
    };

    record_activity(
        &app,
        state.inner(),
        ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_iso(),
            kind: ActivityKind::Prompt,
            agent_id: None,
            agent_name: Some(format!("#{}", channel.name)),
            thread_id: Some(thread.id.clone()),
            backend: None,
            summary: truncate_str(&input.content, 140),
            detail: Some(json!({
                "channelId": channel.id,
                "initialTargets": initial_targets.iter().map(|a| &a.name).collect::<Vec<_>>(),
                "attachmentCount": input.attachments.len(),
            })),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        },
    );

    let _ = state.db.update_thread_running(&thread.id, true);

    tokio::spawn(run_channel_orchestration(
        app,
        state.inner().clone(),
        channel,
        thread,
        members,
        initial_targets,
        input.content,
        input.attachments,
        run_id,
        cancel_rx,
        done_tx,
    ));

    Ok(saved_user_msg)
}

#[tauri::command]
pub async fn respond_channel_handoff(
    app: AppHandle,
    state: State<'_, AppState>,
    decision: ChannelHandoffDecision,
) -> Result<(), String> {
    let req = state
        .resolve_pending_handoff(&decision.request_id, decision.approve)
        .await?;

    let reason = if decision.approve {
        None
    } else {
        Some("Stopped by user".to_string())
    };

    let _ = app.emit(
        EVENT_STREAM,
        StreamEvent::HandoffResolved {
            request_id: req.request_id.clone(),
            channel_id: req.channel_id.clone(),
            approved: decision.approve,
            reason: reason.clone(),
        },
    );

    record_activity(
        &app,
        state.inner(),
        ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_iso(),
            kind: ActivityKind::Approval,
            agent_id: Some(req.to_agent_id.clone()),
            agent_name: Some(req.to_agent_name.clone()),
            thread_id: Some(req.thread_id.clone()),
            backend: None,
            summary: if decision.approve {
                format!(
                    "User approved handoff: {} -> @{} (hop {}/{})",
                    req.from_agent_name, req.to_agent_name, req.hop_depth, req.max_hops
                )
            } else {
                format!(
                    "User stopped handoff: {} -> @{} (hop {}/{})",
                    req.from_agent_name, req.to_agent_name, req.hop_depth, req.max_hops
                )
            },
            detail: Some(json!({
                "requestId": req.request_id,
                "channelId": req.channel_id,
                "approved": decision.approve,
                "reason": reason,
            })),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        },
    );

    Ok(())
}

#[tauri::command]
pub async fn list_pending_handoffs(
    state: State<'_, AppState>,
    channel_id: Option<String>,
) -> Result<Vec<ChannelHandoffRequest>, String> {
    Ok(state.list_pending_handoffs(channel_id.as_deref()).await)
}

// ============================================================================
// Workspace, Memory & Attachments
// ============================================================================

#[tauri::command]
pub async fn read_agent_memory(
    state: State<'_, AppState>,
    agent_id: String,
) -> Result<MemoryFileContent, String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    compliance::read_memory_file(&agent.id, Path::new(&agent.workspace_path), agent.backend)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn write_agent_memory(
    state: State<'_, AppState>,
    agent_id: String,
    content: String,
) -> Result<MemoryFileContent, String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    if compliance::is_shared_rules_repo(Path::new(&agent.workspace_path)) {
        return Err("This workspace is a shared-rules repo (mech-agent-kit): AGENTS.md / CLAUDE.md are git-tracked project rules. Change them through a task and PR, not the Memory tab.".to_string());
    }
    compliance::write_memory_file(
        &agent.id,
        Path::new(&agent.workspace_path),
        agent.backend,
        &content,
    )
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_workspace_files(
    state: State<'_, AppState>,
    agent_id: String,
    relative_dir: Option<String>,
) -> Result<Vec<WorkspaceFileEntry>, String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    compliance::list_workspace_files(Path::new(&agent.workspace_path), relative_dir.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn read_workspace_file(
    state: State<'_, AppState>,
    agent_id: String,
    relative_path: String,
) -> Result<WorkspaceFileContent, String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    compliance::read_workspace_file(Path::new(&agent.workspace_path), &relative_path, None)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn stage_attachments(
    state: State<'_, AppState>,
    agent_id: String,
    source_paths: Vec<String>,
) -> Result<Vec<MessageAttachment>, String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    let paths: Vec<PathBuf> = source_paths.into_iter().map(PathBuf::from).collect();
    compliance::copy_attachments_to_workspace(Path::new(&agent.workspace_path), &paths)
        .map_err(|e| e.to_string())
}

// ============================================================================
// Activity Log
// ============================================================================

#[tauri::command]
pub async fn list_activity_log(
    state: State<'_, AppState>,
    filter: Option<ActivityFilter>,
) -> Result<Vec<ActivityLogEntry>, String> {
    let mut filter = filter.unwrap_or_default();
    // The panel shows at most 500 rows; without a limit every open shipped the whole log
    // (57k+ rows after a long automated run) to the UI. Export keeps the full log.
    if filter.limit.is_none() {
        filter.limit = Some(500);
    }
    state
        .db
        .query_activity_log(&filter)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn export_activity_log_json(
    state: State<'_, AppState>,
    filter: Option<ActivityFilter>,
) -> Result<String, String> {
    let filter = filter.unwrap_or_default();
    state
        .db
        .export_activity_log_json(&filter)
        .map_err(|e| e.to_string())
}

// ============================================================================
// Settings & Compliance
// ============================================================================

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    let settings = state.db.get_settings().map_err(|e| e.to_string())?;
    state.sync_settings(settings.clone()).await;
    Ok(settings)
}

#[tauri::command]
pub async fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let saved = state
        .db
        .update_settings(&settings)
        .map_err(|e| e.to_string())?;
    state.sync_settings(saved.clone()).await;
    emit_compliance_status(&app, state.inner());
    emit_refreshed_backend_status(&app, state.inner(), BackendKind::ApiKey).await;
    Ok(saved)
}

#[tauri::command]
pub async fn get_compliance_status(state: State<'_, AppState>) -> Result<ComplianceStatus, String> {
    Ok(state.limiter.status())
}

// ============================================================================
// MCP Servers & Skills (Milestone 3)
// ============================================================================

#[tauri::command]
pub async fn list_mcp_servers(
    state: State<'_, AppState>,
    backend: BackendKind,
    workspace_path: Option<String>,
) -> Result<Vec<McpServerEntry>, String> {
    let _ = state;
    if let Some(ws) = workspace_path.as_deref() {
        validate_existing_agent_workspace(ws)?;
    }
    mcp_cli::list_mcp_servers(backend, workspace_path.as_deref().map(Path::new)).await
}

#[tauri::command]
pub async fn add_mcp_server(
    state: State<'_, AppState>,
    input: AddMcpServerInput,
) -> Result<McpServerEntry, String> {
    let _ = state;
    if let Some(ws) = input.workspace_path.as_deref() {
        validate_existing_agent_workspace(ws)?;
    }
    mcp_cli::add_mcp_server(&input).await
}

#[tauri::command]
pub async fn remove_mcp_server(
    state: State<'_, AppState>,
    backend: BackendKind,
    name: String,
    workspace_path: Option<String>,
) -> Result<(), String> {
    let _ = state;
    if let Some(ws) = workspace_path.as_deref() {
        validate_existing_agent_workspace(ws)?;
    }
    mcp_cli::remove_mcp_server(backend, &name, workspace_path.as_deref().map(Path::new)).await
}

#[tauri::command]
pub async fn toggle_mcp_server(
    state: State<'_, AppState>,
    backend: BackendKind,
    name: String,
    enabled: bool,
) -> Result<(), String> {
    let _ = state;
    mcp_cli::toggle_mcp_server(backend, &name, enabled).await
}

#[tauri::command]
pub async fn list_workspace_skills(
    state: State<'_, AppState>,
    agent_id: String,
) -> Result<Vec<SkillEntry>, String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    compliance::list_workspace_skills(Path::new(&agent.workspace_path), agent.backend)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn read_workspace_skill(
    state: State<'_, AppState>,
    agent_id: String,
    relative_path: String,
) -> Result<String, String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    compliance::read_workspace_skill(Path::new(&agent.workspace_path), &relative_path)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_workspace_skill(
    state: State<'_, AppState>,
    input: SaveSkillInput,
) -> Result<SkillEntry, String> {
    let agent = state
        .db
        .get_agent(&input.agent_id)
        .map_err(|e| e.to_string())?;
    compliance::save_workspace_skill(
        Path::new(&agent.workspace_path),
        agent.backend,
        &input.name,
        &input.content,
        input.backend_dir.as_deref(),
    )
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_workspace_skill(
    state: State<'_, AppState>,
    agent_id: String,
    relative_path: String,
) -> Result<(), String> {
    let agent = state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    compliance::delete_workspace_skill(Path::new(&agent.workspace_path), &relative_path)
        .map_err(|e| e.to_string())
}

// ============================================================================
// Scheduled Tasks & Inbox (Milestone 3)
// ============================================================================

fn compute_next_run_for_create(cron_expr: &str, enabled: bool) -> Result<Option<String>, String> {
    compliance::validate_cron_expr(cron_expr).map_err(|e| e.to_string())?;
    if enabled {
        let next = compliance::next_run_after(cron_expr, Utc::now()).map_err(|e| e.to_string())?;
        Ok(Some(next.to_rfc3339()))
    } else {
        Ok(None)
    }
}

/// Shared scheduled-task executor used by both `run_schedule_now` and the background cron loop.
///
/// Compliance guarantees:
/// - Subscription CLI backends (`ClaudeCode`, `Agy`) consume the app-wide daily scheduled-task cap;
///   optional `ApiKey` and `GeminiCli` backends do NOT burn the subscription daily cap.
/// - Concurrency cap and rate-limit pauses are strictly enforced with zero auto-retry loops.
/// - Capped or rate-limited runs record an `InboxItem` (`cap_reached` / `rate_limit`) and return cleanly.
pub(crate) async fn execute_schedule_run(
    app: AppHandle,
    state: AppState,
    schedule: Schedule,
    emit_started_inbox: bool,
) -> Result<InboxItem, String> {
    let agent = state
        .db
        .get_agent(&schedule.agent_id)
        .map_err(|e| e.to_string())?;
    let settings = state.settings.read().await.clone();
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let next_run_str = if schedule.enabled {
        compliance::next_run_after(&schedule.cron_expr, now)
            .ok()
            .map(|dt| dt.to_rfc3339())
    } else {
        None
    };

    // 1. Check active rate-limit pause before consuming daily quota or spawning any process.
    if let Some(pause) = state.limiter.get_pause(&agent.id, Some(agent.backend)) {
        let reset_text = pause.display_reset();
        let detail = pause.message.trim();
        let body = if detail.is_empty() {
            format!(
                "Agent `{}` is paused due to usage/rate limits (resets at: {reset_text}). Scheduled run was skipped without retry.",
                agent.name
            )
        } else {
            format!(
                "Agent `{}` is paused due to usage/rate limits (resets at: {reset_text}): {detail}. Scheduled run was skipped without retry.",
                agent.name
            )
        };
        let item = insert_and_emit_inbox(
            &app,
            &state,
            InboxItem {
                id: Uuid::new_v4().to_string(),
                kind: "rate_limit".to_string(),
                title: format!("Scheduled task paused: {}", schedule.name),
                body: body.clone(),
                agent_id: Some(agent.id.clone()),
                thread_id: schedule.thread_id.clone(),
                read: false,
                created_at: now_str.clone(),
            },
        );
        record_activity(
            &app,
            &state,
            ActivityLogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: now_str,
                kind: ActivityKind::RateLimit,
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                thread_id: schedule.thread_id.clone(),
                backend: Some(agent.backend),
                summary: body.clone(),
                detail: Some(json!({ "scheduleId": schedule.id, "scheduleName": schedule.name })),
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            },
        );
        emit_compliance_status(&app, &state);
        if settings.notifications.enabled && settings.notifications.on_rate_limit_hit {
            send_local_notification(
                &app,
                &format!("AgentDesk — Scheduled task paused ({})", schedule.name),
                &body,
            );
        }
        return Ok(item);
    }

    // 2. Ensure target thread (reuse linked thread if present, else create a dedicated schedule thread).
    let thread = match schedule.thread_id.as_deref() {
        Some(tid) => match state.db.get_thread(tid) {
            Ok(existing) => existing,
            Err(_) => state
                .db
                .create_thread(CreateThreadInput {
                    agent_id: agent.id.clone(),
                    title: Some(format!("Schedule: {}", schedule.name)),
                })
                .map_err(|e| e.to_string())?,
        },
        None => state
            .db
            .create_thread(CreateThreadInput {
                agent_id: agent.id.clone(),
                title: Some(format!("Schedule: {}", schedule.name)),
            })
            .map_err(|e| e.to_string())?,
    };

    // 3. Enforce concurrency cap (+ rate-limit double-check) via SessionPermit.
    let permit = match state
        .acquire_session(&agent, &thread.id)
    {
        Ok(permit) => permit,
        Err(err) => {
            let kind = if matches!(err, ComplianceError::AgentRateLimited { .. }) {
                "rate_limit"
            } else {
                "cap_reached"
            };
            let formatted_err = format_compliance_error_for_agent(
                &agent.name,
                err,
                &state,
                &agent.id,
                agent.backend,
            );
            let body = format!(
                "Scheduled task `{}` did not run: {formatted_err}",
                schedule.name
            );
            let item = insert_and_emit_inbox(
                &app,
                &state,
                InboxItem {
                    id: Uuid::new_v4().to_string(),
                    kind: kind.to_string(),
                    title: format!("Scheduled task skipped: {}", schedule.name),
                    body: body.clone(),
                    agent_id: Some(agent.id.clone()),
                    thread_id: Some(thread.id.clone()),
                    read: false,
                    created_at: now_str.clone(),
                },
            );
            record_activity(
                &app,
                &state,
                ActivityLogEntry {
                    id: Uuid::new_v4().to_string(),
                    timestamp: now_str,
                    kind: ActivityKind::Schedule,
                    agent_id: Some(agent.id.clone()),
                    agent_name: Some(agent.name.clone()),
                    thread_id: Some(thread.id.clone()),
                    backend: Some(agent.backend),
                    summary: body.clone(),
                    detail: Some(json!({ "scheduleId": schedule.id, "reason": kind })),
                    input_tokens: None,
                    output_tokens: None,
                    cost_usd: None,
                },
            );
            emit_compliance_status(&app, &state);
            if settings.notifications.enabled && settings.notifications.on_rate_limit_hit {
                send_local_notification(
                    &app,
                    &format!("AgentDesk — Scheduled task skipped ({})", schedule.name),
                    &body,
                );
            }
            return Ok(item);
        }
    };

    // 4. Enforce app-wide daily scheduled-task cap for subscription CLI backends ONLY.
    let is_subscription_backend =
        matches!(agent.backend, BackendKind::ClaudeCode | BackendKind::Agy);
    if is_subscription_backend {
        if let Err(err) = state.limiter.try_consume_scheduled_run() {
            drop(permit);
            let body = format!(
                "{err}. Consider enabling the optional API-Key adapter in Settings for heavy automation."
            );
            let item = insert_and_emit_inbox(
                &app,
                &state,
                InboxItem {
                    id: Uuid::new_v4().to_string(),
                    kind: "cap_reached".to_string(),
                    title: format!("Daily schedule cap reached: {}", schedule.name),
                    body: body.clone(),
                    agent_id: Some(agent.id.clone()),
                    thread_id: Some(thread.id.clone()),
                    read: false,
                    created_at: now_str.clone(),
                },
            );
            record_activity(
                &app,
                &state,
                ActivityLogEntry {
                    id: Uuid::new_v4().to_string(),
                    timestamp: now_str,
                    kind: ActivityKind::Schedule,
                    agent_id: Some(agent.id.clone()),
                    agent_name: Some(agent.name.clone()),
                    thread_id: Some(thread.id.clone()),
                    backend: Some(agent.backend),
                    summary: body.clone(),
                    detail: Some(json!({ "scheduleId": schedule.id, "reason": "daily_cap" })),
                    input_tokens: None,
                    output_tokens: None,
                    cost_usd: None,
                },
            );
            emit_compliance_status(&app, &state);
            if settings.notifications.enabled && settings.notifications.on_rate_limit_hit {
                send_local_notification(
                    &app,
                    &format!("AgentDesk — Daily cap reached ({})", schedule.name),
                    &body,
                );
            }
            return Ok(item);
        }
    }

    // 5. Persist scheduled prompt message, update schedule metadata, and launch turn.
    let user_msg = Message {
        id: Uuid::new_v4().to_string(),
        thread_id: thread.id.clone(),
        role: MessageRole::User,
        content: schedule.prompt.clone(),
        thinking: None,
        agent_id: Some(agent.id.clone()),
        agent_name: Some(agent.name.clone()),
        backend: Some(agent.backend),
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        is_error: false,
        created_at: now_str.clone(),
    };
    let saved_user_msg = state.db.insert_message(&user_msg).ok();
    let _ = state.db.mark_schedule_ran(
        &schedule.id,
        &now_str,
        next_run_str.as_deref(),
        Some(&thread.id),
    );
    emit_schedules_updated(&app, &state);

    let (run_id, done_tx) = state.register_turn_pump(&thread.id).await;
    let _ = state.db.update_thread_running(&thread.id, true);
    let _ = state
        .db
        .update_agent_status(&agent.id, AgentStatus::Running, None);
    emit_agent_status(&app, &agent.id, AgentStatus::Running, None);
    emit_compliance_status(&app, &state);

    record_activity(
        &app,
        &state,
        ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_str.clone(),
            kind: ActivityKind::Schedule,
            agent_id: Some(agent.id.clone()),
            agent_name: Some(agent.name.clone()),
            thread_id: Some(thread.id.clone()),
            backend: Some(agent.backend),
            summary: format!(
                "Scheduled task `{}` triggered: {}",
                schedule.name,
                truncate_str(&schedule.prompt, 100)
            ),
            detail: Some(json!({ "scheduleId": schedule.id, "cronExpr": schedule.cron_expr })),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        },
    );

    let request = TurnRequest {
        thread_id: thread.id.clone(),
        agent: agent.clone(),
        user_prompt: schedule.prompt.clone(),
        attachments: Vec::new(),
        resume_session_id: thread.cli_session_id.clone(),
        fork_session: false,
        assistant_message_id: None,
    };

    let (event_tx, event_rx) = mpsc::unbounded_channel::<StreamEvent>();
    if let Err(err) = state.backends.start_turn(request, event_tx).await {
        drop(permit);
        // Refund today's daily schedule quota and delete the orphan user message so immediate
        // launch failures neither waste daily quota nor pollute the schedule thread.
        if is_subscription_backend {
            state.limiter.refund_scheduled_run();
        }
        if let Some(msg) = saved_user_msg {
            let _ = state.db.delete_message(&msg.id);
        }
        let is_latest = state.finish_turn_pump(&thread.id, run_id).await;
        if is_latest {
            let _ = state.db.update_thread_running(&thread.id, false);
            let _ = state
                .db
                .update_agent_status(&agent.id, AgentStatus::Error, None);
            emit_agent_status(&app, &agent.id, AgentStatus::Error, None);
        }
        let _ = done_tx.send(true);
        emit_compliance_status(&app, &state);

        let body = format!("Failed to start scheduled task `{}`: {err}", schedule.name);
        record_activity(
            &app,
            &state,
            ActivityLogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: now_iso(),
                kind: ActivityKind::Error,
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                thread_id: Some(thread.id.clone()),
                backend: Some(agent.backend),
                summary: body.clone(),
                detail: Some(json!({ "scheduleId": schedule.id })),
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            },
        );
        let item = insert_and_emit_inbox(
            &app,
            &state,
            InboxItem {
                id: Uuid::new_v4().to_string(),
                kind: "error".to_string(),
                title: format!("Scheduled task failed: {}", schedule.name),
                body: body.clone(),
                agent_id: Some(agent.id.clone()),
                thread_id: Some(thread.id.clone()),
                read: false,
                created_at: now_iso(),
            },
        );
        return Ok(item);
    }

    // Track a stable InboxItem ID so `run_schedule_now` returns immediately without blocking
    // on long turns or approval prompts, and completion updates the same InboxItem in-place.
    let inbox_id = Uuid::new_v4().to_string();
    let initial_item = InboxItem {
        id: inbox_id.clone(),
        kind: "schedule_result".to_string(),
        title: format!("Scheduled task running: {}", schedule.name),
        body: format!(
            "Running on {} ({}) — open the thread to view live progress.",
            agent.name,
            agent.backend.as_str()
        ),
        agent_id: Some(agent.id.clone()),
        thread_id: Some(thread.id.clone()),
        read: false,
        created_at: now_str,
    };
    let returned_item = if emit_started_inbox {
        insert_and_emit_inbox(&app, &state, initial_item)
    } else {
        initial_item
    };

    let schedule_name = schedule.name.clone();
    let agent_clone = agent.clone();
    let thread_id = thread.id.clone();
    tokio::spawn(async move {
        let outcome = pump_turn_events(
            app.clone(),
            state.clone(),
            permit,
            agent_clone.clone(),
            thread_id.clone(),
            event_rx,
            true,
            true,
            Some((run_id, done_tx)),
        )
        .await;

        let (kind, title, body) = if outcome.rate_limited {
            (
                "rate_limit".to_string(),
                format!("Scheduled task paused: {schedule_name}"),
                format!(
                    "Agent `{}` hit a usage/rate limit during scheduled run and was paused.",
                    agent_clone.name
                ),
            )
        } else if let Some(msg) = outcome.completed_message {
            if msg.is_error {
                (
                    "error".to_string(),
                    format!("Scheduled task failed: {schedule_name}"),
                    truncate_str(&msg.content, 400),
                )
            } else {
                (
                    "schedule_result".to_string(),
                    format!("Scheduled task completed: {schedule_name}"),
                    truncate_str(&msg.content, 400),
                )
            }
        } else if outcome.stopped {
            (
                "schedule_result".to_string(),
                format!("Scheduled task stopped: {schedule_name}"),
                "Run was stopped before completion.".to_string(),
            )
        } else {
            (
                "error".to_string(),
                format!("Scheduled task ended unexpectedly: {schedule_name}"),
                "Turn ended without producing a final message.".to_string(),
            )
        };

        let final_item = InboxItem {
            id: inbox_id,
            kind: kind.clone(),
            title: title.clone(),
            body: body.clone(),
            agent_id: Some(agent_clone.id.clone()),
            thread_id: Some(thread_id),
            read: false,
            created_at: now_iso(),
        };
        if emit_started_inbox {
            replace_and_emit_inbox(&app, &state, final_item);
        } else {
            insert_and_emit_inbox(&app, &state, final_item);
        }

        let current_settings = state.settings.read().await.clone();
        if current_settings.notifications.enabled
            && current_settings.notifications.on_task_completed
            && kind == "schedule_result"
        {
            send_local_notification(&app, &format!("AgentDesk — {title}"), &truncate_str(&body, 140));
        }
    });

    Ok(returned_item)
}

#[tauri::command]
pub async fn list_schedules(state: State<'_, AppState>) -> Result<Vec<Schedule>, String> {
    state.db.list_schedules().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn create_schedule(
    app: AppHandle,
    state: State<'_, AppState>,
    input: CreateScheduleInput,
) -> Result<Schedule, String> {
    // Ensure target agent exists before creating schedule.
    state
        .db
        .get_agent(&input.agent_id)
        .map_err(|e| e.to_string())?;
    let next_run_at = compute_next_run_for_create(&input.cron_expr, input.enabled)?;
    let created = state
        .db
        .create_schedule(input, next_run_at)
        .map_err(|e| e.to_string())?;
    emit_schedules_updated(&app, state.inner());
    Ok(created)
}

#[tauri::command]
pub async fn update_schedule(
    app: AppHandle,
    state: State<'_, AppState>,
    input: UpdateScheduleInput,
) -> Result<Schedule, String> {
    let existing = state
        .db
        .get_schedule(&input.id)
        .map_err(|e| e.to_string())?;
    let effective_cron = input
        .cron_expr
        .as_deref()
        .unwrap_or(&existing.cron_expr);
    let effective_enabled = input.enabled.unwrap_or(existing.enabled);

    compliance::validate_cron_expr(effective_cron).map_err(|e| e.to_string())?;

    let next_run_update = if !effective_enabled {
        Some(None)
    } else if input.cron_expr.is_some()
        || input.enabled == Some(true)
        || existing.next_run_at.is_none()
    {
        let next =
            compliance::next_run_after(effective_cron, Utc::now()).map_err(|e| e.to_string())?;
        Some(Some(next.to_rfc3339()))
    } else {
        None
    };

    let updated = state
        .db
        .update_schedule(input, next_run_update)
        .map_err(|e| e.to_string())?;
    emit_schedules_updated(&app, state.inner());
    Ok(updated)
}

#[tauri::command]
pub async fn delete_schedule(
    app: AppHandle,
    state: State<'_, AppState>,
    schedule_id: String,
) -> Result<(), String> {
    state
        .db
        .delete_schedule(&schedule_id)
        .map_err(|e| e.to_string())?;
    emit_schedules_updated(&app, state.inner());
    Ok(())
}

#[tauri::command]
pub async fn run_schedule_now(
    app: AppHandle,
    state: State<'_, AppState>,
    schedule_id: String,
) -> Result<InboxItem, String> {
    let schedule = state
        .db
        .get_schedule(&schedule_id)
        .map_err(|e| e.to_string())?;
    execute_schedule_run(app, state.inner().clone(), schedule, true).await
}

#[tauri::command]
pub async fn list_inbox(
    state: State<'_, AppState>,
    unread_only: Option<bool>,
) -> Result<Vec<InboxItem>, String> {
    state
        .db
        .list_inbox(unread_only.unwrap_or(false))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn mark_inbox_read(
    state: State<'_, AppState>,
    item_id: String,
) -> Result<(), String> {
    state
        .db
        .mark_inbox_read(&item_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn mark_all_inbox_read(state: State<'_, AppState>) -> Result<(), String> {
    state.db.mark_all_inbox_read().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_inbox_item(
    state: State<'_, AppState>,
    item_id: String,
) -> Result<(), String> {
    state
        .db
        .delete_inbox_item(&item_id)
        .map_err(|e| e.to_string())
}

// ============================================================================
// Optional API-Key Keychain Storage (Milestone 3)
// ============================================================================

#[tauri::command]
pub async fn list_api_key_statuses(
    state: State<'_, AppState>,
) -> Result<Vec<ApiKeyStatus>, String> {
    let store = state.backends.secret_store();
    tokio::task::spawn_blocking(move || keychain::list_api_key_statuses(store.as_ref()))
        .await
        .map_err(|e| format!("Failed to read Keychain status: {e}"))
}

#[tauri::command]
pub async fn set_api_key(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: ApiKeyProvider,
    api_key: String,
) -> Result<ApiKeyStatus, String> {
    let store = state.backends.secret_store();
    let status = tokio::task::spawn_blocking(move || {
        keychain::set_api_key(store.as_ref(), provider, &api_key)
    })
    .await
    .map_err(|e| format!("Failed to write Keychain secret: {e}"))??;

    // Broadcast updated status for optional API-key and Gemini CLI adapters.
    emit_refreshed_backend_status(&app, state.inner(), BackendKind::ApiKey).await;
    emit_refreshed_backend_status(&app, state.inner(), BackendKind::GeminiCli).await;
    Ok(status)
}

#[tauri::command]
pub async fn delete_api_key(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: ApiKeyProvider,
) -> Result<ApiKeyStatus, String> {
    let store = state.backends.secret_store();
    let status = tokio::task::spawn_blocking(move || {
        keychain::delete_api_key(store.as_ref(), provider)
    })
    .await
    .map_err(|e| format!("Failed to delete Keychain secret: {e}"))??;

    emit_refreshed_backend_status(&app, state.inner(), BackendKind::ApiKey).await;
    emit_refreshed_backend_status(&app, state.inner(), BackendKind::GeminiCli).await;
    Ok(status)
}

// ============================================================================
// Projects, Autonomous Team Planning & Shared Skills (Milestone 4)
// ============================================================================

fn validate_project_backends(
    allowed_backends: &[BackendKind],
    lead_backend: BackendKind,
    api_key_adapter_enabled: bool,
) -> Result<(), String> {
    if allowed_backends.is_empty() {
        return Err("Project must allow at least one CLI backend.".to_string());
    }
    if !allowed_backends.contains(&lead_backend) {
        return Err(format!(
            "Lead backend `{}` must be included in allowedBackends.",
            lead_backend.as_str()
        ));
    }
    if !api_key_adapter_enabled
        && (lead_backend == BackendKind::ApiKey || allowed_backends.contains(&BackendKind::ApiKey))
    {
        return Err(
            "API-Key backend is disabled in Settings; enable it before selecting it for a project."
                .to_string(),
        );
    }
    Ok(())
}

fn ensure_project_workspace_dir(workspace_path: &str) -> Result<PathBuf, String> {
    validate_agent_workspace(workspace_path)?;
    let trimmed = workspace_path.trim();
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(format!(
            "Workspace path `{trimmed}` cannot contain parent directory traversal (`..`)."
        ));
    }
    let path = Path::new(trimmed);
    if compliance::is_blocked_credential_path(path) {
        let reason = compliance::blocked_credential_reason(path)
            .unwrap_or_else(|| "blocked credential path".to_string());
        return Err(format!(
            "Workspace path `{trimmed}` is blocked by compliance rules: {reason}"
        ));
    }
    if path.exists() {
        if !path.is_dir() {
            return Err(format!(
                "Workspace path `{trimmed}` exists but is not a directory."
            ));
        }
    } else {
        std::fs::create_dir_all(path)
            .map_err(|e| format!("Failed to create workspace directory `{trimmed}`: {e}"))?;
    }
    Ok(path.to_path_buf())
}

fn find_member_by_name(
    members: &[Agent],
    target_name: &str,
    exclude_agent_id: Option<&str>,
) -> Option<Agent> {
    let clean = target_name.trim().trim_start_matches('@').trim();
    if clean.is_empty() {
        return None;
    }
    if let Some(exact) = members.iter().find(|a| {
        exclude_agent_id != Some(a.id.as_str()) && a.name.trim().eq_ignore_ascii_case(clean)
    }) {
        return Some(exact.clone());
    }
    let synthetic = format!("@\"{clean}\"");
    compliance::resolve_mentioned_agents(&synthetic, members, exclude_agent_id)
        .into_iter()
        .next()
}

async fn collect_allowed_backend_models(
    state: &AppState,
    allowed_backends: &[BackendKind],
) -> HashMap<BackendKind, Vec<String>> {
    let mut map = HashMap::with_capacity(allowed_backends.len());
    for &backend in allowed_backends {
        let models = state.backends.list_models(backend).await;
        map.insert(backend, models);
    }
    map
}

async fn refresh_project_lead_agent(state: &AppState, project: &Project) -> Result<(), String> {
    let Some(lead_id) = project.lead_agent_id.as_deref() else {
        return Ok(());
    };
    let Ok(lead_agent) = state.db.get_agent(lead_id) else {
        return Ok(());
    };

    let members: Vec<Agent> = match project.channel_id.as_deref() {
        Some(cid) => state
            .db
            .get_channel(cid)
            .map(|ch| {
                ch.agent_ids
                    .iter()
                    .filter_map(|aid| state.db.get_agent(aid).ok())
                    .collect()
            })
            .unwrap_or_else(|_| vec![lead_agent.clone()]),
        None => vec![lead_agent.clone()],
    };

    let models_map = collect_allowed_backend_models(state, &project.allowed_backends).await;
    let role_prompt = compliance::build_team_lead_system_prompt(project, &models_map, &members);

    state
        .db
        .update_agent(UpdateAgentInput {
            id: lead_agent.id,
            name: None,
            avatar: None,
            role_prompt: Some(role_prompt),
            backend: Some(project.lead_backend),
            model: Some(project.lead_model.clone()),
            workspace_path: None,
            tool_config: None,
            auto_approve_readonly: None,
            autonomous_mode: None,
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

async fn create_project_core(
    state: &AppState,
    input: CreateProjectInput,
) -> Result<Project, String> {
    if input.name.trim().is_empty() {
        return Err("Project name cannot be empty.".to_string());
    }

    let settings = state.settings.read().await.clone();
    validate_project_backends(
        &input.allowed_backends,
        input.lead_backend,
        settings.api_key_adapter_enabled,
    )?;

    let ws_path = ensure_project_workspace_dir(&input.workspace_path)?;

    // Sync shared project rules into BOTH `<workspace>/CLAUDE.md` and `<workspace>/AGENTS.md`.
    if compliance::is_shared_rules_repo(&ws_path) {
        return Err("This folder is a shared-rules repo (mech-agent-kit). AgentDesk Projects would write into its git-tracked AGENTS.md / CLAUDE.md; use Dispatch & Worktrees for this repo instead.".to_string());
    }
    compliance::sync_project_rules_to_workspace(&ws_path, &input.name, &input.shared_rules)
        .map_err(|e| e.to_string())?;

    // 1. Insert the project row first so we have canonical trimmed fields and ID.
    let project = state
        .db
        .create_project(input, None, None)
        .map_err(|e| e.to_string())?;

    // 2. Create the project's Team Lead Agent (strictly confined to project workspace, allowed_tools = []).
    let lead_agent_res = state.db.create_agent(CreateAgentInput {
        name: format!("{} Lead", project.name),
        avatar: "👑".to_string(),
        role_prompt: String::new(),
        backend: project.lead_backend,
        model: project.lead_model.clone(),
        workspace_path: project.workspace_path.clone(),
        tool_config: AgentToolConfig {
            allow_files_read: true,
            allow_files_write: true,
            allow_shell: false,
            allow_web: false,
            allow_mcp: false,
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
        },
        auto_approve_readonly: true,
        autonomous_mode: false,
    });
    let lead_agent = match lead_agent_res {
        Ok(agent) => agent,
        Err(err) => {
            let _ = state.db.delete_project(&project.id);
            return Err(format!("Failed to create project Team Lead agent: {err}"));
        }
    };

    // 3. Create the project's canonical Shared Channel containing the Lead Agent.
    let channel_res = state.db.create_channel(CreateChannelInput {
        name: project.name.clone(),
        description: if project.description.is_empty() {
            format!("Project channel for {}", project.name)
        } else {
            project.description.clone()
        },
        agent_ids: vec![lead_agent.id.clone()],
        require_handoff_approval: false,
    });
    let channel = match channel_res {
        Ok(ch) => ch,
        Err(err) => {
            let _ = state.db.delete_agent(&lead_agent.id);
            let _ = state.db.delete_project(&project.id);
            return Err(format!("Failed to create project channel: {err}"));
        }
    };

    // 4. Link both on Project and populate the Lead Agent's full Team Lead system prompt.
    let linked = state
        .db
        .set_project_links(&project.id, Some(&lead_agent.id), Some(&channel.id))
        .map_err(|e| e.to_string())?;

    let models_map = collect_allowed_backend_models(state, &linked.allowed_backends).await;
    let lead_role_prompt = compliance::build_team_lead_system_prompt(
        &linked,
        &models_map,
        std::slice::from_ref(&lead_agent),
    );
    state
        .db
        .update_agent(UpdateAgentInput {
            id: lead_agent.id,
            name: None,
            avatar: None,
            role_prompt: Some(lead_role_prompt),
            backend: None,
            model: None,
            workspace_path: None,
            tool_config: None,
            auto_approve_readonly: None,
            autonomous_mode: None,
        })
        .map_err(|e| e.to_string())?;

    Ok(linked)
}

async fn update_project_core(
    state: &AppState,
    input: UpdateProjectInput,
) -> Result<Project, String> {
    let existing = state.db.get_project(&input.id).map_err(|e| e.to_string())?;
    let next_lead_backend = input.lead_backend.unwrap_or(existing.lead_backend);
    let next_allowed_backends = input
        .allowed_backends
        .clone()
        .unwrap_or_else(|| existing.allowed_backends.clone());

    let settings = state.settings.read().await.clone();
    validate_project_backends(
        &next_allowed_backends,
        next_lead_backend,
        settings.api_key_adapter_enabled,
    )?;

    // The workspace cannot change on update, so check the existing one before writing.
    if compliance::is_shared_rules_repo(Path::new(existing.workspace_path.trim())) {
        return Err("This folder is a shared-rules repo (mech-agent-kit). AgentDesk Projects would write into its git-tracked AGENTS.md / CLAUDE.md; use Dispatch & Worktrees for this repo instead.".to_string());
    }

    let updated = state.db.update_project(input).map_err(|e| e.to_string())?;

    let ws_path = ensure_project_workspace_dir(&updated.workspace_path)?;
    compliance::sync_project_rules_to_workspace(&ws_path, &updated.name, &updated.shared_rules)
        .map_err(|e| e.to_string())?;

    refresh_project_lead_agent(state, &updated).await?;

    if let Some(channel_id) = updated.channel_id.as_deref() {
        if updated.name != existing.name || updated.description != existing.description {
            let _ = state.db.update_channel(UpdateChannelInput {
                id: channel_id.to_string(),
                name: Some(updated.name.clone()),
                description: Some(updated.description.clone()),
                agent_ids: None,
                require_handoff_approval: None,
            });
        }
    }

    Ok(updated)
}

/// Applies a validated team plan to SQLite: creates (or reuses by case-insensitive name)
/// specialist agents strictly confined to `project.workspace_path` with `allowed_tools = []`,
/// adds them to the project's shared channel, and refreshes the Team Lead's system prompt.
async fn apply_team_plan_agents(
    state: &AppState,
    project: &Project,
    plan: &compliance::ValidatedTeamPlan,
) -> Result<Vec<Agent>, String> {
    validate_agent_workspace(&project.workspace_path)?;

    let channel_id = project
        .channel_id
        .as_deref()
        .ok_or_else(|| "Project has no linked shared channel.".to_string())?;
    let channel = state.db.get_channel(channel_id).map_err(|e| e.to_string())?;

    let mut existing_by_lower: HashMap<String, Agent> = HashMap::new();
    for aid in &channel.agent_ids {
        if let Ok(agent) = state.db.get_agent(aid) {
            existing_by_lower.insert(agent.name.trim().to_lowercase(), agent);
        }
    }

    let mut next_channel_agent_ids = channel.agent_ids.clone();
    let mut created_agents: Vec<Agent> = Vec::new();

    for spec in &plan.agents {
        let key = spec.name.trim().to_lowercase();
        if existing_by_lower.contains_key(&key) {
            // Reuse existing channel member with the same name (avoid duplicates).
            continue;
        }

        // Defense-in-depth: clamp backend to project.allowed_backends even if caller skipped validation.
        let safe_backend = if project.allowed_backends.contains(&spec.backend) {
            spec.backend
        } else {
            project.lead_backend
        };

        let avatar = if spec.avatar.trim().is_empty() {
            "🤖".to_string()
        } else {
            spec.avatar.trim().to_string()
        };

        // ALWAYS force `workspace_path = project.workspace_path` and `allowed_tools = []`
        // so Compliance Path Guard & Approval Gate can NEVER be bypassed.
        let created = state
            .db
            .create_agent(CreateAgentInput {
                name: spec.name.clone(),
                avatar,
                role_prompt: spec.role_prompt.clone(),
                backend: safe_backend,
                model: spec.model.clone(),
                workspace_path: project.workspace_path.clone(),
                tool_config: AgentToolConfig {
                    allow_files_read: spec.allow_file_read,
                    allow_files_write: spec.allow_file_write,
                    allow_shell: spec.allow_shell,
                    allow_web: spec.allow_web,
                    allow_mcp: spec.allow_mcp,
                    allowed_tools: Vec::new(),
                    disallowed_tools: Vec::new(),
                },
                auto_approve_readonly: spec.auto_approve_readonly,
                autonomous_mode: spec.autonomous_mode,
            })
            .map_err(|e| e.to_string())?;

        next_channel_agent_ids.push(created.id.clone());
        existing_by_lower.insert(key, created.clone());
        created_agents.push(created);
    }

    state
        .db
        .update_channel(UpdateChannelInput {
            id: channel.id,
            name: None,
            description: None,
            agent_ids: Some(next_channel_agent_ids),
            require_handoff_approval: None,
        })
        .map_err(|e| e.to_string())?;

    refresh_project_lead_agent(state, project).await?;

    Ok(created_agents)
}

async fn dispatch_project_lead_turn(
    app: AppHandle,
    state: AppState,
    project: Project,
    prompt: String,
) -> Result<Message, String> {
    let channel_id = project
        .channel_id
        .as_deref()
        .ok_or_else(|| "Project has no linked shared channel.".to_string())?;
    let lead_agent_id = project
        .lead_agent_id
        .as_deref()
        .ok_or_else(|| "Project has no linked Team Lead agent.".to_string())?;

    let channel = state.db.get_channel(channel_id).map_err(|e| e.to_string())?;
    let lead_agent = state
        .db
        .get_agent(lead_agent_id)
        .map_err(|e| e.to_string())?;
    let thread = state
        .db
        .get_or_create_channel_thread(&channel.id)
        .map_err(|e| e.to_string())?;

    if state.has_active_channel_run(&thread.id).await {
        return Err(
            "This project channel already has an active run; wait for completion or click Stop."
                .to_string(),
        );
    }
    if thread.is_running {
        let _ = state.db.update_thread_running(&thread.id, false);
    }

    let mut members: Vec<Agent> = channel
        .agent_ids
        .iter()
        .filter_map(|aid| state.db.get_agent(aid).ok())
        .collect();
    if !members.iter().any(|a| a.id == lead_agent.id) {
        members.insert(0, lead_agent.clone());
    }

    let content = prompt.trim().to_string();
    if content.is_empty() {
        return Err("Prompt cannot be empty.".to_string());
    }

    let (run_id, cancel_rx, done_tx) = state
        .register_channel_run(&thread.id)
        .await
        .map_err(|_| {
            "This project channel already has an active run; wait for completion or click Stop."
                .to_string()
        })?;

    let user_msg = Message {
        id: Uuid::new_v4().to_string(),
        thread_id: thread.id.clone(),
        role: MessageRole::User,
        content: content.clone(),
        thinking: None,
        agent_id: None,
        agent_name: None,
        backend: None,
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        is_error: false,
        created_at: now_iso(),
    };
    let saved_user_msg = match state.db.insert_message(&user_msg) {
        Ok(msg) => msg,
        Err(err) => {
            let _ = state
                .finish_channel_run(&thread.id, Some(&channel.id), run_id)
                .await;
            let _ = done_tx.send(true);
            return Err(err.to_string());
        }
    };

    record_activity(
        &app,
        &state,
        ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_iso(),
            kind: ActivityKind::Prompt,
            agent_id: Some(lead_agent.id.clone()),
            agent_name: Some(lead_agent.name.clone()),
            thread_id: Some(thread.id.clone()),
            backend: Some(lead_agent.backend),
            summary: format!("Project Lead launched ({}): {}", project.name, truncate_str(&content, 100)),
            detail: Some(json!({
                "projectId": project.id,
                "channelId": channel.id,
            })),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        },
    );

    let _ = state.db.update_thread_running(&thread.id, true);

    tokio::spawn(run_channel_orchestration(
        app,
        state,
        channel,
        thread,
        members,
        vec![lead_agent],
        content,
        Vec::new(),
        run_id,
        cancel_rx,
        done_tx,
    ));

    Ok(saved_user_msg)
}

#[tauri::command]
pub async fn list_projects(state: State<'_, AppState>) -> Result<Vec<Project>, String> {
    state.db.list_projects().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_project(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<Project, String> {
    state.db.get_project(&project_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn create_project(
    app: AppHandle,
    state: State<'_, AppState>,
    input: CreateProjectInput,
) -> Result<Project, String> {
    let auto_launch = input.auto_launch;
    let project = create_project_core(state.inner(), input).await?;
    emit_projects_updated(&app, state.inner());

    if auto_launch && !project.project_prompt.trim().is_empty() {
        if let Err(err) = dispatch_project_lead_turn(
            app.clone(),
            state.inner().clone(),
            project.clone(),
            project.project_prompt.clone(),
        )
        .await
        {
            let err_msg = format!(
                "Project `{}` was created, but auto-launching the Team Lead failed: {err}. Click 'Re-run Lead' or send a message to retry.",
                project.name
            );
            let lead_id = project.lead_agent_id.clone().unwrap_or_default();
            if let Some(channel_id) = project.channel_id.as_deref() {
                if let Ok(thread) = state.db.get_or_create_channel_thread(channel_id) {
                    emit_and_persist_channel_system_error(
                        &app,
                        state.inner(),
                        &thread.id,
                        &lead_id,
                        Some(&format!("{} Lead", project.name)),
                        Some(project.lead_backend),
                        ActivityKind::Error,
                        &err_msg,
                        Some(json!({ "projectId": project.id, "autoLaunch": true })),
                    );
                } else {
                    let _ = app.emit(
                        EVENT_STREAM,
                        StreamEvent::Error {
                            thread_id: String::new(),
                            agent_id: lead_id,
                            message: err_msg,
                        },
                    );
                }
            }
        }
    }

    Ok(project)
}

#[tauri::command]
pub async fn update_project(
    app: AppHandle,
    state: State<'_, AppState>,
    input: UpdateProjectInput,
) -> Result<Project, String> {
    let updated = update_project_core(state.inner(), input).await?;
    emit_projects_updated(&app, state.inner());
    Ok(updated)
}

async fn delete_project_core(
    app: Option<&AppHandle>,
    state: &AppState,
    project_id: &str,
    delete_agents: bool,
) -> Result<Vec<String>, String> {
    let project = state.db.get_project(project_id).map_err(|e| e.to_string())?;

    // Collect candidate agent IDs (lead + linked channel members) BEFORE deleting project/channel.
    let mut candidate_agent_ids = Vec::new();
    if let Some(lead_id) = project.lead_agent_id.as_ref() {
        candidate_agent_ids.push(lead_id.clone());
    }
    if let Some(channel_id) = project.channel_id.as_deref() {
        if let Ok(channel) = state.db.get_channel(channel_id) {
            candidate_agent_ids.extend(channel.agent_ids);
        }
    }

    let cancelled_plans = state.clear_pending_team_plans_for_project(&project.id).await;
    if let Some(app_handle) = app {
        for plan in cancelled_plans {
            let _ = app_handle.emit(
                EVENT_STREAM,
                StreamEvent::TeamPlanResolved {
                    request_id: plan.request_id,
                    project_id: plan.project_id,
                    approved: false,
                    created_agents: Vec::new(),
                    reason: Some("Project deleted".to_string()),
                },
            );
        }
    }

    if let Some(channel_id) = project.channel_id.as_deref() {
        if let Ok(thread) = state.db.get_or_create_channel_thread(channel_id) {
            let cancelled = state
                .cancel_channel_orchestration(&thread.id, Some(channel_id))
                .await;
            if let Some(app_handle) = app {
                for req in cancelled {
                    let _ = app_handle.emit(
                        EVENT_STREAM,
                        StreamEvent::HandoffResolved {
                            request_id: req.request_id,
                            channel_id: req.channel_id,
                            approved: false,
                            reason: Some("Project deleted".to_string()),
                        },
                    );
                }
            }
            let _ = state.backends.cancel_run(&thread.id).await;
        }
    }

    state
        .db
        .delete_project(&project.id)
        .map_err(|e| e.to_string())?;

    if let Some(channel_id) = project.channel_id.as_deref() {
        let _ = state.db.delete_channel(channel_id);
    }

    let deleted_agent_ids = if delete_agents {
        let exclusive_ids = find_exclusive_agents_to_delete(
            &state.db,
            &candidate_agent_ids,
            Some(&project.id),
            project.channel_id.as_deref(),
        )?;
        let deleted = delete_agents_cleanly(app, state, &exclusive_ids).await;
        if let Some(app_handle) = app {
            emit_compliance_status(app_handle, state);
        }
        deleted
    } else {
        Vec::new()
    };

    if let Some(app_handle) = app {
        emit_projects_updated(app_handle, state);
    }
    Ok(deleted_agent_ids)
}

#[tauri::command]
pub async fn delete_project(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
    delete_agents: Option<bool>,
) -> Result<Vec<String>, String> {
    delete_project_core(
        Some(&app),
        state.inner(),
        &project_id,
        delete_agents.unwrap_or(false),
    )
    .await
}

#[tauri::command]
pub async fn launch_project_lead(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
    prompt: Option<String>,
) -> Result<Message, String> {
    let project = state.db.get_project(&project_id).map_err(|e| e.to_string())?;
    let effective_prompt = prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| project.project_prompt.trim().to_string());

    if effective_prompt.is_empty() {
        return Err("Project has no prompt to launch the Team Lead with.".to_string());
    }

    dispatch_project_lead_turn(app, state.inner().clone(), project, effective_prompt).await
}

#[tauri::command]
pub async fn respond_team_plan(
    app: AppHandle,
    state: State<'_, AppState>,
    decision: TeamPlanDecision,
) -> Result<Vec<Agent>, String> {
    let proposal = state.take_pending_team_plan(&decision.request_id).await?;
    if proposal.project_id != decision.project_id {
        state.register_pending_team_plan(proposal).await;
        return Err("Decision projectId does not match pending team plan proposal.".to_string());
    }

    if !decision.approve {
        let _ = app.emit(
            EVENT_STREAM,
            StreamEvent::TeamPlanResolved {
                request_id: proposal.request_id.clone(),
                project_id: proposal.project_id.clone(),
                approved: false,
                created_agents: Vec::new(),
                reason: Some("Rejected by user".to_string()),
            },
        );
        record_activity(
            &app,
            state.inner(),
            ActivityLogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: now_iso(),
                kind: ActivityKind::Approval,
                agent_id: Some(proposal.lead_agent_id.clone()),
                agent_name: Some(proposal.lead_agent_name.clone()),
                thread_id: Some(proposal.thread_id.clone()),
                backend: None,
                summary: "Team plan rejected by user".to_string(),
                detail: Some(json!({
                    "requestId": proposal.request_id,
                    "projectId": proposal.project_id,
                })),
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            },
        );
        return Ok(Vec::new());
    }

    let project = match state.db.get_project(&proposal.project_id) {
        Ok(p) => p,
        Err(err) => {
            if !matches!(err, DbError::NotFound { .. }) {
                state.register_pending_team_plan(proposal).await;
            }
            return Err(err.to_string());
        }
    };
    let settings = state.settings.read().await.clone();
    let raw_plan = compliance::RawTeamPlan {
        summary: proposal.summary.clone(),
        agents: proposal.agents.clone(),
        initial_delegations: proposal.initial_delegations.clone(),
    };
    let validated = match compliance::validate_and_sanitize_team_plan(
        raw_plan,
        &project,
        settings.api_key_adapter_enabled,
        compliance::MAX_AGENTS_PER_TEAM_PLAN,
    ) {
        Ok(v) => v,
        Err(err) => {
            state.register_pending_team_plan(proposal).await;
            return Err(err.to_string());
        }
    };

    let created_agents = match apply_team_plan_agents(state.inner(), &project, &validated).await {
        Ok(agents) => agents,
        Err(err) => {
            state.register_pending_team_plan(proposal).await;
            return Err(err);
        }
    };
    let reason = if validated.warnings.is_empty() {
        None
    } else {
        Some(validated.warnings.join(" "))
    };

    let _ = app.emit(
        EVENT_STREAM,
        StreamEvent::TeamPlanResolved {
            request_id: proposal.request_id.clone(),
            project_id: project.id.clone(),
            approved: true,
            created_agents: created_agents.clone(),
            reason,
        },
    );
    emit_projects_updated(&app, state.inner());

    record_activity(
        &app,
        state.inner(),
        ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_iso(),
            kind: ActivityKind::Approval,
            agent_id: Some(proposal.lead_agent_id.clone()),
            agent_name: Some(proposal.lead_agent_name.clone()),
            thread_id: Some(proposal.thread_id.clone()),
            backend: None,
            summary: format!(
                "Team plan approved: created {} specialist(s) for {}",
                created_agents.len(),
                project.name
            ),
            detail: Some(json!({
                "requestId": proposal.request_id,
                "projectId": project.id,
                "createdAgents": created_agents.iter().map(|a| &a.name).collect::<Vec<_>>(),
                "warnings": validated.warnings,
            })),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        },
    );

    // Dispatch validated initial delegations into the project's shared channel orchestration.
    if !validated.initial_delegations.is_empty() {
        if let Ok(channel) = state.db.get_channel(&proposal.channel_id) {
            if let Ok(thread) = state.db.get_or_create_channel_thread(&channel.id) {
                let members: Vec<Agent> = channel
                    .agent_ids
                    .iter()
                    .filter_map(|aid| state.db.get_agent(aid).ok())
                    .collect();

                let mut seen_ids = HashSet::new();
                let mut targets = Vec::new();
                let mut lines = Vec::new();
                for del in &validated.initial_delegations {
                    if let Some(target) = find_member_by_name(
                        &members,
                        &del.agent_name,
                        Some(&proposal.lead_agent_id),
                    ) {
                        if seen_ids.insert(target.id.clone()) {
                            lines.push(format!("- @{}: {}", target.name, del.task));
                            targets.push(target);
                        }
                    }
                }

                if !targets.is_empty() {
                    // If the Team Lead's orchestration is still winding down right as the user
                    // clicked Approve, await brief cleanup before attempting to claim the slot.
                    if state.has_active_channel_run(&thread.id).await {
                        state
                            .wait_for_channel_run_exit(&thread.id, Duration::from_secs(3))
                            .await;
                    }

                    match state.register_channel_run(&thread.id).await {
                        Ok((run_id, cancel_rx, done_tx)) => {
                            let dispatch_prompt = format!(
                                "Team plan approved. Proceeding with initial delegations:\n{}",
                                lines.join("\n")
                            );
                            let _ = state.db.update_thread_running(&thread.id, true);

                            tokio::spawn(run_channel_orchestration(
                                app,
                                state.inner().clone(),
                                channel,
                                thread,
                                members,
                                targets,
                                dispatch_prompt,
                                Vec::new(),
                                run_id,
                                cancel_rx,
                                done_tx,
                            ));
                        }
                        Err(()) => {
                            let target_names: Vec<String> =
                                targets.iter().map(|t| format!("@{}", t.name)).collect();
                            let notice = format!(
                                "Team plan approved ({} specialist(s) created), but initial delegations to {} could not start automatically because this channel currently has another active run. Mention them once the current run finishes.",
                                created_agents.len(),
                                target_names.join(", ")
                            );
                            emit_and_persist_channel_system_error(
                                &app,
                                state.inner(),
                                &thread.id,
                                &proposal.lead_agent_id,
                                Some(&proposal.lead_agent_name),
                                Some(project.lead_backend),
                                ActivityKind::System,
                                &notice,
                                Some(json!({
                                    "projectId": project.id,
                                    "requestId": proposal.request_id,
                                    "skippedDelegations": target_names,
                                })),
                            );
                        }
                    }
                }
            }
        }
    }

    Ok(created_agents)
}

#[tauri::command]
pub async fn list_pending_team_plans(
    state: State<'_, AppState>,
    project_id: Option<String>,
) -> Result<Vec<TeamPlanProposal>, String> {
    Ok(state.list_pending_team_plans(project_id.as_deref()).await)
}

#[tauri::command]
pub async fn list_shared_skills(
    state: State<'_, AppState>,
    workspace_path: String,
) -> Result<Vec<SharedProjectSkill>, String> {
    let _ = state;
    validate_agent_workspace(&workspace_path)?;
    compliance::list_shared_skills(Path::new(workspace_path.trim())).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_shared_skill(
    state: State<'_, AppState>,
    input: SaveSharedSkillInput,
) -> Result<SharedProjectSkill, String> {
    let _ = state;
    validate_agent_workspace(&input.workspace_path)?;
    compliance::save_shared_skill(Path::new(input.workspace_path.trim()), &input)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_shared_skill(
    state: State<'_, AppState>,
    workspace_path: String,
    slug: String,
) -> Result<(), String> {
    let _ = state;
    validate_agent_workspace(&workspace_path)?;
    compliance::delete_shared_skill(Path::new(workspace_path.trim()), &slug)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn sync_all_shared_skills(
    state: State<'_, AppState>,
    workspace_path: String,
) -> Result<Vec<SharedProjectSkill>, String> {
    let _ = state;
    validate_agent_workspace(&workspace_path)?;
    compliance::sync_all_shared_skills(Path::new(workspace_path.trim())).map_err(|e| e.to_string())
}

// ============================================================================
// Orchestration: dispatch-wave planning + per-task git worktrees (mech-agent-kit PARALLEL.md)
// ============================================================================

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskWorktreeInput {
    pub repo_path: String,
    pub task_id: String,
    /// Optional agent whose backend/model/role prompt/tools are copied into a new agent that
    /// works only inside the new worktree. `T-XXX` in its role prompt becomes the task id.
    pub template_agent_id: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedTaskWorktree {
    pub worktree: crate::orchestration::WorktreeInfo,
    pub agent: Option<Agent>,
    pub studio_slot: Option<String>,
    pub rojo_port: Option<u16>,
}

fn validated_repo_path(repo_path: &str) -> Result<PathBuf, String> {
    validate_existing_agent_workspace(repo_path)?;
    let repo = PathBuf::from(repo_path.trim());
    if !repo.join("docs").join("STATUS.md").is_file() {
        return Err(format!(
            "`{}` does not look like the game repo (docs/STATUS.md not found). Pick the main checkout, not a worktree.",
            repo.display()
        ));
    }
    if crate::orchestration::linked_worktree_common_dir(&repo).is_some() {
        return Err("Pick the main checkout of the game repo, not a task worktree.".to_string());
    }
    Ok(repo)
}

async fn plan_dispatch_wave_core(repo: &Path) -> Result<crate::orchestration::WavePlan, String> {
    let (tasks, board) = crate::orchestration::load_repo_tasks(repo)?;
    let worktrees = crate::orchestration::worktree::list_worktrees(repo)
        .await
        .unwrap_or_default();
    let mut wt_ids: HashSet<String> = HashSet::new();
    let mut leases: HashMap<String, String> = HashMap::new();
    for w in worktrees.iter().filter(|w| !w.is_main) {
        if let Some(id) = &w.task_id {
            wt_ids.insert(id.clone());
            if let Some(lease) = crate::orchestration::worktree::read_studio_lease(Path::new(&w.path)) {
                leases.insert(lease.slot, id.clone());
            }
        }
    }
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    Ok(crate::orchestration::plan_wave(&tasks, &board, &wt_ids, &leases, &date))
}

fn task_lanes(repo: &Path) -> HashMap<String, String> {
    crate::orchestration::load_repo_tasks(repo)
        .map(|(tasks, _)| tasks.into_iter().map(|t| (t.id, t.lane)).collect())
        .unwrap_or_default()
}

/// Verdicts from `request_review` threads of PR `number` at its current head commit.
fn review_records_for(
    state: &AppState,
    number: u64,
    head_sha: &str,
) -> Vec<crate::orchestration::review_guard::ReviewRecord> {
    use crate::orchestration::review_guard as rg;
    let Ok(threads) = state.db.list_threads(None) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for t in threads {
        let pinned = rg::is_review_thread_for(&t.title, number, head_sha);
        let Ok(msgs) = state.db.list_messages_by_thread(&t.id) else {
            continue;
        };
        for m in msgs.iter().filter(|m| m.role == MessageRole::Assistant && !m.is_error) {
            // request_review threads are pinned by title; elsewhere (channels) the reply itself
            // must name the PR and the head commit.
            if !pinned && !rg::message_reviews_pr(&m.content, number, head_sha) {
                continue;
            }
            let Some(verdict) = rg::parse_verdict(&m.content) else {
                continue;
            };
            let Some(agent_id) = m.agent_id.as_deref().or(t.agent_id.as_deref()) else {
                continue;
            };
            let Ok(reviewer) = state.db.get_agent(agent_id) else {
                continue;
            };
            let reviewer_branch = rg::checkout_branch(Path::new(&reviewer.workspace_path));
            records.push(rg::ReviewRecord { reviewer, reviewer_branch, verdict, at: m.created_at.clone() });
        }
    }
    records
}

/// The agent that first mentioned PR `number` (its PR link or "PR #N"): in channel work that is the
/// agent that opened it. Its own reviews never count.
fn find_pr_author_agent(state: &AppState, number: u64) -> Option<String> {
    let re = regex::Regex::new(&format!(r"(?i)(\bPR\s*#{number}\b|/pull/{number}\b)")).ok()?;
    let threads = state.db.list_threads(None).ok()?;
    let mut first: Option<(String, String)> = None;
    for t in threads {
        let Ok(msgs) = state.db.list_messages_by_thread(&t.id) else {
            continue;
        };
        for m in msgs.iter().filter(|m| m.role == MessageRole::Assistant && re.is_match(&m.content)) {
            let Some(agent) = m.agent_id.clone().or_else(|| t.agent_id.clone()) else {
                continue;
            };
            if first.as_ref().map_or(true, |(at, _)| m.created_at < *at) {
                first = Some((m.created_at.clone(), agent));
            }
        }
    }
    first.map(|(_, a)| a)
}

/// Lane K (contracts, written by Claude) PRs merge only after an independent approved review of
/// the current head. Adds a blocker or the approval note to `pr`.
fn apply_lane_k_review_gate(
    state: &AppState,
    lanes: &HashMap<String, String>,
    pr: &mut crate::orchestration::github::PullRequestInfo,
) {
    use crate::orchestration::review_guard as rg;
    let is_lane_k = pr
        .task_id
        .as_ref()
        .and_then(|t| lanes.get(t))
        .is_some_and(|l| l.trim().eq_ignore_ascii_case("K"));
    if !is_lane_k {
        return;
    }
    let author = find_pr_author_agent(state, pr.number);
    let records: Vec<rg::ReviewRecord> = review_records_for(state, pr.number, &pr.head_sha)
        .into_iter()
        .filter(|r| Some(&r.reviewer.id) != author.as_ref())
        .collect();
    match rg::independent_approval(&records, pr.task_id.as_deref(), &pr.branch) {
        Ok(r) => {
            pr.independent_review = Some(format!(
                "{} approved @{}",
                r.reviewer.name,
                rg::short_sha(&pr.head_sha)
            ));
        }
        Err(e) => {
            pr.blockers.push(format!("lane K: {e}"));
            pr.ready_to_merge = false;
        }
    }
}

/// True when `agent_id` is the Team Lead of any project.
fn is_project_lead(state: &AppState, agent_id: &str) -> bool {
    state
        .db
        .list_projects()
        .map(|ps| ps.iter().any(|p| p.lead_agent_id.as_deref() == Some(agent_id)))
        .unwrap_or(false)
}

/// One auto-merge pass (Automated mode on and `auto_merge_repo_path` set). AgentDesk itself merges an
/// open PR when: no blockers (a missing-CI blocker is ignored only while origin/main has no
/// workflows), lane K gate passed, and independent approvals of the current head exist: 1 for the
/// default tier, 2 different reviewers for human-review tiers. Authors' own reviews never count.
/// Automated mode: when a project's agents were paused by a backend quota, post one "resume"
/// message to the project channel after the quota resets, so the team does not sit idle until a
/// human notices. Runs on the same 2-minute loop as auto-merge.
pub async fn quota_resume_tick(app: &AppHandle, state: &AppState) {
    static PAUSED_UNTIL: std::sync::OnceLock<std::sync::Mutex<HashMap<String, String>>> =
        std::sync::OnceLock::new();
    let paused = PAUSED_UNTIL.get_or_init(Default::default);
    if !state.settings.read().await.automated_mode {
        return;
    }
    let now = chrono::Utc::now();
    let Ok(projects) = state.db.list_projects() else { return };
    for project in projects {
        let Some(channel_id) = project.channel_id.clone() else { continue };
        let Ok(channel) = state.db.get_channel(&channel_id) else { continue };
        // Latest future reset time among the channel's members (agents paused by quota).
        let latest_reset = channel
            .agent_ids
            .iter()
            .filter_map(|id| state.db.get_agent(id).ok())
            .filter_map(|a| a.rate_limit_reset_at)
            .filter_map(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
            .map(|t| t.with_timezone(&chrono::Utc))
            .filter(|t| *t > now)
            .max();
        let due = {
            let Ok(mut map) = paused.lock() else { return };
            if let Some(reset) = latest_reset {
                map.insert(channel_id.clone(), reset.to_rfc3339());
                None
            } else {
                match map.get(&channel_id).cloned() {
                    Some(reset) => {
                        let passed = chrono::DateTime::parse_from_rfc3339(&reset)
                            .map(|t| t.with_timezone(&chrono::Utc) + chrono::Duration::minutes(2) <= now)
                            .unwrap_or(true);
                        if passed {
                            map.remove(&channel_id);
                            Some(reset)
                        } else {
                            None
                        }
                    }
                    None => None,
                }
            }
        };
        let Some(reset) = due else { continue };
        let content = format!(
            "AgentDesk: the backend quota that paused this team has reset (paused until {reset}). Lead: resume the plan from the current state. Check open PRs and worktrees first and do not repeat finished work."
        );
        let _ = send_channel_message(
            app.clone(),
            tauri::Manager::state::<AppState>(app),
            SendChannelMessageInput { channel_id: channel_id.clone(), content, attachments: Vec::new() },
        )
        .await;
    }
}

pub async fn auto_merge_tick(app: &AppHandle, state: &AppState) {
    use crate::orchestration::{github, review_guard as rg};
    let settings = state.settings.read().await.clone();
    let repo_path = settings.auto_merge_repo_path.trim().to_string();
    if !settings.automated_mode || repo_path.is_empty() {
        return;
    }
    let Ok(repo) = validated_repo_path(&repo_path) else {
        return;
    };
    let tiers = task_review_tiers(&repo);
    let lanes = task_lanes(&repo);
    let Ok(prs) = github::list_pull_requests(&repo, &tiers).await else {
        return;
    };
    if prs.is_empty() {
        return;
    }
    let has_ci = github::repo_has_workflows(&repo).await;
    for mut pr in prs {
        apply_lane_k_review_gate(state, &lanes, &mut pr);
        if pr
            .blockers
            .iter()
            .any(|b| has_ci || !github::is_missing_ci_blocker(b))
        {
            continue;
        }
        let author = find_pr_author_agent(state, pr.number);
        // Two reviewers for risky tiers, and for anything a project Team Lead wrote (its specs,
        // ADRs, contracts): the Lead never reviews its own work, so two others must.
        let author_is_lead = author.as_deref().is_some_and(|a| is_project_lead(state, a));
        let needed = if pr.needs_human_review || author_is_lead { 2 } else { 1 };
        let approvers_at = |sha: &str| {
            let records = review_records_for(state, pr.number, sha);
            rg::auto_merge_approvers(
                &records,
                pr.task_id.as_deref(),
                &pr.branch,
                author.as_deref(),
                needed,
            )
        };
        // Approvals carry over pure "merge main into the branch" commits (made by the update
        // below, possibly several times while main moves): walk back through them to the last
        // commit someone actually reviewed. CI must still pass on the current head.
        let mut reviewed_sha = pr.head_sha.clone();
        let mut approvers = approvers_at(&reviewed_sha);
        for _ in 0..8 {
            if approvers.is_ok() {
                break;
            }
            let Some(base) = github::main_merge_parent(&repo, &reviewed_sha).await else {
                break;
            };
            reviewed_sha = base;
            approvers = approvers_at(&reviewed_sha);
        }
        let Ok(approvers) = approvers else {
            continue;
        };
        // Art PRs are accepted by the art reviewer, not by any non-author agent.
        if pr.branch.starts_with("art/")
            && !approvers.iter().any(|a| a.to_ascii_lowercase().contains("art-reviewer"))
        {
            continue;
        }
        // Green CI on a branch that is behind main proves nothing about main after the merge
        // (PR #32 broke main this way). Bring the branch up to date instead; the next tick sees
        // the new head once CI on it is green, and the approvals carry over (see above).
        if github::is_behind_main(&repo, &pr.head_sha).await {
            // One attempt per head commit, so a conflicting branch is not retried (and logged)
            // every tick.
            static TRIED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
                std::sync::OnceLock::new();
            let key = format!("{}@{}", pr.number, pr.head_sha);
            let first_try = TRIED
                .get_or_init(Default::default)
                .lock()
                .map(|mut s| s.insert(key))
                .unwrap_or(false);
            if !first_try {
                continue;
            }
            let updated = github::update_branch(&repo, pr.number).await;
            record_activity(
                app,
                state,
                ActivityLogEntry {
                    id: Uuid::new_v4().to_string(),
                    timestamp: now_iso(),
                    kind: ActivityKind::System,
                    agent_id: None,
                    agent_name: None,
                    thread_id: None,
                    backend: None,
                    summary: match &updated {
                        Ok(()) => format!(
                            "PR #{} is approved but behind main: merged main into its branch; it auto-merges once CI passes",
                            pr.number
                        ),
                        Err(e) => format!(
                            "PR #{} is approved but behind main and could not be updated (author must merge main): {e}",
                            pr.number
                        ),
                    },
                    detail: Some(json!({ "pr": pr.number, "head": pr.head_sha })),
                    input_tokens: None,
                    output_tokens: None,
                    cost_usd: None,
                },
            );
            continue;
        }
        let result =
            github::merge_pull_request(&repo, pr.number, true, &tiers, Some(&pr.head_sha), !has_ci).await;
        let (kind, summary) = match &result {
            Ok(_) => (
                ActivityKind::System,
                format!(
                    "Auto-merged PR #{} ({}) @{} — approved by {}",
                    pr.number,
                    pr.title,
                    rg::short_sha(&pr.head_sha),
                    approvers.join(", ")
                ),
            ),
            Err(e) => (ActivityKind::Error, format!("Auto-merge of PR #{} failed: {e}", pr.number)),
        };
        record_activity(
            app,
            state,
            ActivityLogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: now_iso(),
                kind,
                agent_id: None,
                agent_name: None,
                thread_id: None,
                backend: None,
                summary,
                detail: Some(json!({
                    "pr": pr.number, "branch": pr.branch, "head": pr.head_sha, "taskId": pr.task_id,
                    "approvers": approvers, "authorAgentId": author, "ciRequired": has_ci,
                })),
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            },
        );
        // One merge per pass: the next PRs are re-checked against the new main.
        if result.is_ok() {
            break;
        }
    }
}

fn task_review_tiers(repo: &Path) -> HashMap<String, String> {
    crate::orchestration::load_repo_tasks(repo)
        .map(|(tasks, _)| tasks.into_iter().map(|t| (t.id, t.review_tier)).collect())
        .unwrap_or_default()
}

/// Read-only: proposes the next wave from `docs/STATUS.md` + `docs/tasks/` (PARALLEL.md §3).
/// Never writes STATUS.md; the human approves the wave by creating the worktrees.
#[tauri::command]
pub async fn plan_dispatch_wave(
    repo_path: String,
) -> Result<crate::orchestration::WavePlan, String> {
    let repo = validated_repo_path(&repo_path)?;
    plan_dispatch_wave_core(&repo).await
}

#[tauri::command]
pub async fn list_task_worktrees(
    repo_path: String,
) -> Result<Vec<crate::orchestration::WorktreeInfo>, String> {
    let repo = validated_repo_path(&repo_path)?;
    crate::orchestration::worktree::list_worktrees(&repo).await
}

/// Human "go" for one task of the planned wave: re-checks the dispatch rules, creates
/// `../mech-wt/<task>` on the task branch, and optionally a worktree-scoped implementer agent.
#[tauri::command]
pub async fn create_task_worktree(
    state: State<'_, AppState>,
    input: CreateTaskWorktreeInput,
) -> Result<CreatedTaskWorktree, String> {
    let repo = validated_repo_path(&input.repo_path)?;
    let task_id = crate::orchestration::worktree::validate_task_id(&input.task_id)?;

    // Re-plan right now so a stale UI can never launch a conflicting task.
    let plan = plan_dispatch_wave_core(&repo).await?;
    let entry = match plan.entries.iter().find(|e| e.task_id == task_id) {
        Some(e) => e.clone(),
        None => {
            let why = plan
                .held_back
                .iter()
                .find(|h| h.task_id == task_id)
                .map(|h| h.reason.clone())
                .unwrap_or_else(|| "it is not `ready` in docs/STATUS.md".to_string());
            return Err(format!("{task_id} cannot start now: {why}"));
        }
    };
    if entry.owner == crate::orchestration::TaskOwner::Claude {
        return Err(format!(
            "{task_id} is a Claude (lane K) task; run it in your Claude Code session, not as an agy implementer."
        ));
    }

    let worktree = crate::orchestration::worktree::create_task_worktree(
        &repo,
        &task_id,
        &entry.branch,
        crate::orchestration::worktree::DEFAULT_BASE_BRANCH,
    )
    .await?;

    if let (Some(slot), Some(port)) = (&entry.studio_slot, entry.rojo_port) {
        crate::orchestration::worktree::write_studio_lease(
            Path::new(&worktree.path),
            &crate::orchestration::worktree::StudioLease {
                slot: slot.clone(),
                rojo_port: port,
                since: now_iso(),
            },
        )?;
    }

    let mut agent = None;
    if let Some(template_id) = input.template_agent_id.as_deref().filter(|s| !s.trim().is_empty()) {
        let template = state.db.get_agent(template_id).map_err(|e| e.to_string())?;
        let wt_path = worktree.path.clone();
        let mut role_prompt = template
            .role_prompt
            .replace("../mech-wt/T-XXX", &wt_path)
            .replace("T-XXX", &task_id);
        role_prompt.push_str(&format!(
            "\n\n[AgentDesk] Task {task_id} · branch `{}` · worktree `{wt_path}`.",
            entry.branch
        ));
        if let (Some(slot), Some(port)) = (&entry.studio_slot, entry.rojo_port) {
            role_prompt.push_str(&format!(
                " Studio slot {slot}: use `rojo serve --port {port}` and select ONLY your own Studio window before every MCP session."
            ));
        }
        let created = state
            .db
            .create_agent(CreateAgentInput {
                name: format!("{} · {task_id}", template.name.trim()),
                avatar: template.avatar.clone(),
                role_prompt,
                backend: template.backend,
                model: template.model.clone(),
                workspace_path: wt_path,
                tool_config: template.tool_config.clone(),
                auto_approve_readonly: template.auto_approve_readonly,
                autonomous_mode: template.autonomous_mode,
            })
            .map_err(|e| e.to_string())?;
        agent = Some(created);
    }

    Ok(CreatedTaskWorktree {
        worktree,
        agent,
        studio_slot: entry.studio_slot,
        rojo_port: entry.rojo_port,
    })
}

/// Removes `../mech-wt/<task>` WITHOUT `--force` (git refuses if work is uncommitted).
/// Refuses while an agent working in that worktree is still running.
#[tauri::command]
pub async fn remove_task_worktree(
    state: State<'_, AppState>,
    repo_path: String,
    task_id: String,
) -> Result<(), String> {
    let repo = validated_repo_path(&repo_path)?;
    let task_id = crate::orchestration::worktree::validate_task_id(&task_id)?;
    let wt = crate::orchestration::worktree::worktree_path_for(&repo, &task_id);
    let wt_canon = std::fs::canonicalize(&wt).ok();
    if let (Some(wt_canon), Ok(agents)) = (wt_canon, state.db.list_agents()) {
        for a in agents {
            let same = std::fs::canonicalize(&a.workspace_path)
                .map(|p| p == wt_canon)
                .unwrap_or(false);
            if same && !matches!(a.status, AgentStatus::Idle | AgentStatus::Error) {
                return Err(format!(
                    "Agent `{}` is still active in this worktree; stop it first.",
                    a.name
                ));
            }
        }
    }
    crate::orchestration::worktree::remove_task_worktree(&repo, &task_id).await
}

/// Studio slots currently leased by task worktrees (slot -> task id, port).
#[tauri::command]
pub async fn list_studio_leases(
    repo_path: String,
) -> Result<Vec<(String, crate::orchestration::worktree::StudioLease)>, String> {
    let repo = validated_repo_path(&repo_path)?;
    let worktrees = crate::orchestration::worktree::list_worktrees(&repo).await?;
    Ok(worktrees
        .iter()
        .filter(|w| !w.is_main)
        .filter_map(|w| {
            let id = w.task_id.clone()?;
            crate::orchestration::worktree::read_studio_lease(Path::new(&w.path)).map(|l| (id, l))
        })
        .collect())
}

/// Frees a task's Studio slot while keeping its worktree (removing the worktree also frees it).
#[tauri::command]
pub async fn release_studio_slot(repo_path: String, task_id: String) -> Result<bool, String> {
    let repo = validated_repo_path(&repo_path)?;
    let task_id = crate::orchestration::worktree::validate_task_id(&task_id)?;
    let wt = crate::orchestration::worktree::worktree_path_for(&repo, &task_id);
    crate::orchestration::worktree::clear_studio_lease(&wt)
}

#[tauri::command]
pub async fn list_pull_requests(
    state: State<'_, AppState>,
    repo_path: String,
) -> Result<Vec<crate::orchestration::github::PullRequestInfo>, String> {
    let repo = validated_repo_path(&repo_path)?;
    let tiers = task_review_tiers(&repo);
    let lanes = task_lanes(&repo);
    let mut prs = crate::orchestration::github::list_pull_requests(&repo, &tiers).await?;
    for pr in &mut prs {
        apply_lane_k_review_gate(state.inner(), &lanes, pr);
    }
    Ok(prs)
}

/// Human merge button: one PR at a time, CI green and conflict-free, and an explicit
/// confirmation for claude-required PRs. Logged in the Activity Log.
#[tauri::command]
pub async fn merge_pull_request(
    app: AppHandle,
    state: State<'_, AppState>,
    repo_path: String,
    number: u64,
    human_confirmed: bool,
) -> Result<crate::orchestration::github::PullRequestInfo, String> {
    let repo = validated_repo_path(&repo_path)?;
    let tiers = task_review_tiers(&repo);
    // Re-check now: lane K needs an independent approved review of this exact head commit.
    let mut current = crate::orchestration::github::view_pull_request(&repo, number, &tiers).await?;
    apply_lane_k_review_gate(state.inner(), &task_lanes(&repo), &mut current);
    if let Some(b) = current.blockers.iter().find(|b| b.starts_with("lane K:")) {
        return Err(format!("PR #{number} cannot be merged: {b}"));
    }
    let pr = crate::orchestration::github::merge_pull_request(
        &repo,
        number,
        human_confirmed,
        &tiers,
        Some(&current.head_sha),
        false,
    )
    .await?;
    record_activity(
        &app,
        &state,
        ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_iso(),
            kind: ActivityKind::System,
            agent_id: None,
            agent_name: None,
            thread_id: None,
            backend: None,
            summary: format!("Merged PR #{} ({})", pr.number, pr.title),
            detail: Some(json!({ "pr": pr.number, "branch": pr.branch, "taskId": pr.task_id, "humanConfirmed": human_confirmed })),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        },
    );
    Ok(pr)
}

#[tauri::command]
pub async fn update_pull_request_branch(repo_path: String, number: u64) -> Result<(), String> {
    let repo = validated_repo_path(&repo_path)?;
    crate::orchestration::github::update_pull_request_branch(&repo, number).await
}

/// Pause (no new turns until resumed; a running turn finishes) or resume one agent.
#[tauri::command]
pub async fn set_agent_paused(
    state: State<'_, AppState>,
    agent_id: String,
    paused: bool,
) -> Result<bool, String> {
    state.db.get_agent(&agent_id).map_err(|e| e.to_string())?;
    Ok(state.set_agent_paused(&agent_id, paused))
}

fn local_midnight_utc_rfc3339() -> String {
    let now = chrono::Local::now();
    let midnight = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|naive| naive.and_local_timezone(chrono::Local).earliest())
        .unwrap_or(now);
    midnight.with_timezone(&Utc).to_rfc3339()
}

fn agent_usage_today(state: &AppState) -> Result<Vec<crate::orchestration::summary::AgentUsageRow>, String> {
    let mut rows = state
        .db
        .agent_usage_since(&local_midnight_utc_rfc3339())
        .map_err(|e| e.to_string())?;
    let seen: HashSet<String> = rows.iter().map(|r| r.agent_id.clone()).collect();
    // Include idle agents too, so every agent can be paused from the same list.
    if let Ok(agents) = state.db.list_agents() {
        for a in agents.into_iter().filter(|a| !seen.contains(&a.id)) {
            rows.push(crate::orchestration::summary::AgentUsageRow {
                agent_id: a.id.clone(),
                agent_name: a.name.clone(),
                backend: Some(a.backend.as_str().to_string()),
                status: serde_json::to_value(a.status).ok().and_then(|v| v.as_str().map(String::from)),
                ..Default::default()
            });
        }
    }
    for r in &mut rows {
        r.paused = state.is_agent_paused(&r.agent_id);
    }
    Ok(rows)
}

/// Today's per-agent turns, busy time, tokens, cost, errors and paused state.
#[tauri::command]
pub async fn agent_usage_summary(
    state: State<'_, AppState>,
) -> Result<Vec<crate::orchestration::summary::AgentUsageRow>, String> {
    agent_usage_today(&state)
}

/// Builds today's summary in Thai (agents, tasks, PRs) and puts it in the Inbox.
#[tauri::command]
pub async fn create_daily_summary(
    app: AppHandle,
    state: State<'_, AppState>,
    repo_path: Option<String>,
) -> Result<InboxItem, String> {
    let usage = agent_usage_today(&state)?;
    let mut notes = Vec::new();
    let mut plan = None;
    let mut prs = None;
    if let Some(rp) = repo_path.as_deref().filter(|s| !s.trim().is_empty()) {
        match validated_repo_path(rp) {
            Ok(repo) => {
                match plan_dispatch_wave_core(&repo).await {
                    Ok(p) => plan = Some(p),
                    Err(e) => notes.push(format!("อ่าน STATUS.md ไม่ได้: {e}")),
                }
                match crate::orchestration::github::list_pull_requests(&repo, &task_review_tiers(&repo)).await {
                    Ok(list) => prs = Some(list),
                    Err(e) => notes.push(format!("อ่าน PR จาก GitHub ไม่ได้: {e}")),
                }
            }
            Err(e) => notes.push(e),
        }
    }
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    let body = crate::orchestration::summary::format_daily_summary_th(
        &date,
        &usage,
        plan.as_ref(),
        prs.as_deref(),
        &notes,
    );
    let item = InboxItem {
        id: Uuid::new_v4().to_string(),
        kind: "summary".to_string(),
        title: format!("สรุปประจำวัน {date}"),
        body,
        agent_id: None,
        thread_id: None,
        read: false,
        created_at: now_iso(),
    };
    Ok(insert_and_emit_inbox(&app, &state, item))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;

    fn sample_agent(id: &str, name: &str, backend: BackendKind) -> Agent {
        Agent {
            id: id.to_string(),
            name: name.to_string(),
            avatar: "🤖".to_string(),
            role_prompt: String::new(),
            backend,
            model: String::new(),
            workspace_path: "/tmp/ws".to_string(),
            memory_file_path: format!("/tmp/ws/{}", backend.native_memory_filename()),
            tool_config: AgentToolConfig::default(),
            auto_approve_readonly: true,
            autonomous_mode: false,
            status: AgentStatus::Idle,
            rate_limit_reset_at: None,
            created_at: "2026-12-08T00:00:00Z".to_string(),
            updated_at: "2026-12-08T00:00:00Z".to_string(),
        }
    }

    #[tokio::test]
    async fn app_state_wires_db_limiter_and_compliance_guard() {
        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        // Verify default settings & limiter caps sync.
        let status = state.limiter.status();
        assert_eq!(status.concurrency_cap, 2);
        assert_eq!(status.daily_schedule_cap, 5);
        assert!(!status.show_api_key_banner);

        let mut updated = state.db.get_settings().unwrap();
        updated.concurrency_cap = 3;
        updated.daily_schedule_cap = 8;
        let saved = state.db.update_settings(&updated).unwrap();
        state.sync_settings(saved).await;

        let status_after = state.limiter.status();
        assert_eq!(status_after.concurrency_cap, 3);
        assert_eq!(status_after.daily_schedule_cap, 8);
        assert!(status_after.show_api_key_banner);

        // Both Claude Code and agy adapters are registered in Milestone 2.
        assert!(state.backends.adapter(BackendKind::ClaudeCode).is_some());
        assert!(state.backends.adapter(BackendKind::Agy).is_some());
    }

    #[test]
    fn workspace_validation_rejects_credential_dirs() {
        assert!(validate_agent_workspace("/Users/alice/.claude").is_err());
        assert!(validate_agent_workspace("/Users/alice/.gemini").is_err());
        assert!(validate_agent_workspace("/tmp/agentdesk-project").is_ok());
    }

    #[test]
    fn initial_channel_targets_default_to_first_member_when_unmentioned() {
        let a1 = sample_agent("a1", "Coder", BackendKind::ClaudeCode);
        let a2 = sample_agent("a2", "Reviewer", BackendKind::Agy);
        let members = vec![a1.clone(), a2.clone()];

        let fallback = resolve_initial_channel_targets("Please inspect the build", &members);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].id, "a1");

        let targeted = resolve_initial_channel_targets("Hey @Reviewer check this", &members);
        assert_eq!(targeted.len(), 1);
        assert_eq!(targeted[0].id, "a2");
    }

    #[tokio::test]
    async fn pending_handoff_register_resolve_and_cancel_work_cleanly() {
        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        let req1 = ChannelHandoffRequest {
            request_id: "h-1".to_string(),
            channel_id: "ch-1".to_string(),
            thread_id: "th-1".to_string(),
            from_agent_id: "a1".to_string(),
            from_agent_name: "Coder".to_string(),
            to_agent_id: "a2".to_string(),
            to_agent_name: "Reviewer".to_string(),
            prompt_excerpt: "Please review PR".to_string(),
            hop_depth: 1,
            max_hops: 3,
            reason: "Manual approval enabled".to_string(),
            created_at: "2026-12-08T01:00:00Z".to_string(),
        };
        let rx1 = state.register_pending_handoff(req1.clone()).await;
        assert_eq!(state.list_pending_handoffs(Some("ch-1")).await.len(), 1);
        assert_eq!(state.list_pending_handoffs(Some("ch-other")).await.len(), 0);

        let resolved = state.resolve_pending_handoff("h-1", true).await.unwrap();
        assert_eq!(resolved.request_id, "h-1");
        assert!(rx1.await.unwrap());
        assert!(state.list_pending_handoffs(None).await.is_empty());

        // Cancel orchestration rejects pending handoffs and triggers watch channel.
        let (_run_id, cancel_rx, _done_tx) = state.register_channel_run("th-1").await.unwrap();
        let req2 = ChannelHandoffRequest {
            request_id: "h-2".to_string(),
            ..req1
        };
        let rx2 = state.register_pending_handoff(req2).await;

        let cancelled = state.cancel_channel_orchestration("th-1", None).await;
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].request_id, "h-2");
        assert!(*cancel_rx.borrow());
        assert!(!rx2.await.unwrap());
    }

    #[test]
    fn app_state_clears_stale_is_running_threads_on_startup() {
        let db = Database::open_in_memory().unwrap();
        let ch = db
            .create_channel(CreateChannelInput {
                name: "crash-recovery".to_string(),
                description: String::new(),
                agent_ids: Vec::new(),
                require_handoff_approval: false,
            })
            .unwrap();
        let th = db.get_or_create_channel_thread(&ch.id).unwrap();
        db.update_thread_running(&th.id, true).unwrap();
        assert!(db.get_thread(&th.id).unwrap().is_running);

        let state = AppState::with_database(db);
        assert!(!state.db.get_thread(&th.id).unwrap().is_running);
    }

    #[tokio::test]
    async fn m3_api_key_adapter_sync_and_keychain_statuses_via_memory_store() {
        use crate::backends::keychain::MemorySecretStore;
        use std::sync::Arc;

        let db = Database::open_in_memory().unwrap();
        let store = Arc::new(MemorySecretStore::new());
        let state = AppState::with_database_and_secret_store(db, store);

        // Optional API-key adapter starts OFF by default.
        assert!(!state.backends.is_api_key_adapter_enabled());
        assert!(state.backends.adapter(BackendKind::ApiKey).is_some());
        assert!(state.backends.adapter(BackendKind::GeminiCli).is_some());

        // Enabling via sync_settings flips BackendManager's flag.
        let mut settings = state.db.get_settings().unwrap();
        settings.api_key_adapter_enabled = true;
        let saved = state.db.update_settings(&settings).unwrap();
        state.sync_settings(saved).await;
        assert!(state.backends.is_api_key_adapter_enabled());

        // Keychain status round-trip never exposes raw key material.
        let before = keychain::list_api_key_statuses(state.backends.secret_store().as_ref());
        assert_eq!(before.len(), 2);
        assert!(before.iter().all(|s| !s.configured));

        let set_res = keychain::set_api_key(
            state.backends.secret_store().as_ref(),
            ApiKeyProvider::Anthropic,
            "sk-ant-test-secret-1234",
        )
        .unwrap();
        assert!(set_res.configured);
        assert!(!set_res.label.contains("sk-ant"));

        let del_res = keychain::delete_api_key(
            state.backends.secret_store().as_ref(),
            ApiKeyProvider::Anthropic,
        )
        .unwrap();
        assert!(!del_res.configured);
    }

    #[test]
    fn m3_schedule_cron_validation_and_inbox_crud_wiring() {
        let db = Database::open_in_memory().unwrap();
        let agent = db
            .create_agent(CreateAgentInput {
                name: "Scheduler".to_string(),
                avatar: "⏰".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: "/tmp/ws".to_string(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();

        // Invalid cron is rejected.
        assert!(compute_next_run_for_create("not a cron", true).is_err());

        // Valid enabled cron produces a strictly future next_run_at.
        let next = compute_next_run_for_create("0 9 * * *", true).unwrap();
        assert!(next.is_some());
        let parsed = chrono::DateTime::parse_from_rfc3339(next.as_deref().unwrap()).unwrap();
        assert!(parsed.with_timezone(&Utc) > Utc::now());

        let created = db
            .create_schedule(
                CreateScheduleInput {
                    name: "Morning Digest".to_string(),
                    agent_id: agent.id.clone(),
                    thread_id: None,
                    prompt: "Summarize repo changes".to_string(),
                    cron_expr: "0 9 * * *".to_string(),
                    enabled: true,
                },
                next,
            )
            .unwrap();
        assert_eq!(db.list_schedules().unwrap().len(), 1);
        assert_eq!(created.name, "Morning Digest");

        // Inbox CRUD
        let item = db
            .insert_inbox_item(&InboxItem {
                id: Uuid::new_v4().to_string(),
                kind: "schedule_result".to_string(),
                title: "Morning Digest complete".to_string(),
                body: "All checks green.".to_string(),
                agent_id: Some(agent.id),
                thread_id: None,
                read: false,
                created_at: now_iso(),
            })
            .unwrap();
        assert_eq!(db.list_inbox(true).unwrap().len(), 1);
        db.mark_inbox_read(&item.id).unwrap();
        assert_eq!(db.list_inbox(true).unwrap().len(), 0);
        db.delete_inbox_item(&item.id).unwrap();
        assert!(db.list_inbox(false).unwrap().is_empty());
    }

    #[tokio::test]
    async fn m4_create_and_update_project_syncs_dual_rules_and_links_lead_and_channel() {
        let ws = tempfile::tempdir().unwrap();
        let ws_str = ws.path().to_string_lossy().to_string();

        // Pre-seed user content in CLAUDE.md to verify managed-block preservation.
        std::fs::write(ws.path().join("CLAUDE.md"), "# User Notes\nKeep me intact.\n").unwrap();

        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        // Reject blocked credential workspace path.
        assert!(create_project_core(
            &state,
            CreateProjectInput {
                name: "Bad".to_string(),
                description: String::new(),
                workspace_path: "/Users/alice/.claude".to_string(),
                project_prompt: String::new(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ClaudeCode],
                lead_backend: BackendKind::ClaudeCode,
                lead_model: String::new(),
                require_team_plan_approval: false,
                auto_launch: false,
            }
        )
        .await
        .is_err());

        // Reject disabled api_key backend.
        assert!(create_project_core(
            &state,
            CreateProjectInput {
                name: "ApiKeyOff".to_string(),
                description: String::new(),
                workspace_path: ws_str.clone(),
                project_prompt: String::new(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ApiKey],
                lead_backend: BackendKind::ApiKey,
                lead_model: String::new(),
                require_team_plan_approval: false,
                auto_launch: false,
            }
        )
        .await
        .is_err());

        // Reject lead_backend outside allowed_backends.
        assert!(create_project_core(
            &state,
            CreateProjectInput {
                name: "Mismatch".to_string(),
                description: String::new(),
                workspace_path: ws_str.clone(),
                project_prompt: String::new(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ClaudeCode],
                lead_backend: BackendKind::Agy,
                lead_model: String::new(),
                require_team_plan_approval: false,
                auto_launch: false,
            }
        )
        .await
        .is_err());

        // Valid project creation syncs rules to BOTH CLAUDE.md & AGENTS.md, creates lead + channel.
        let created = create_project_core(
            &state,
            CreateProjectInput {
                name: "POS App".to_string(),
                description: "Point of sale system".to_string(),
                workspace_path: ws_str.clone(),
                project_prompt: "Build a local POS desktop app.".to_string(),
                shared_rules: "- Use TypeScript strict mode\n- Write unit tests".to_string(),
                allowed_backends: vec![BackendKind::ClaudeCode, BackendKind::Agy],
                lead_backend: BackendKind::ClaudeCode,
                lead_model: "sonnet".to_string(),
                require_team_plan_approval: false,
                auto_launch: false,
            },
        )
        .await
        .unwrap();

        let lead_id = created.lead_agent_id.as_ref().expect("lead_agent_id linked");
        let channel_id = created.channel_id.as_ref().expect("channel_id linked");

        let lead = state.db.get_agent(lead_id).unwrap();
        assert_eq!(lead.workspace_path, ws_str);
        assert_eq!(lead.backend, BackendKind::ClaudeCode);
        assert_eq!(lead.model, "sonnet");
        assert!(lead.tool_config.allowed_tools.is_empty());
        assert!(lead.auto_approve_readonly);
        assert!(!lead.autonomous_mode);
        assert!(lead.role_prompt.contains("POS App"));
        assert!(lead.role_prompt.contains("```agentdesk-team-plan"));

        let channel = state.db.get_channel(channel_id).unwrap();
        assert_eq!(channel.agent_ids, vec![lead_id.clone()]);

        let claude_md = std::fs::read_to_string(ws.path().join("CLAUDE.md")).unwrap();
        let agents_md = std::fs::read_to_string(ws.path().join("AGENTS.md")).unwrap();
        assert!(claude_md.contains("Keep me intact."));
        assert!(claude_md.contains("Use TypeScript strict mode"));
        assert!(agents_md.contains("Use TypeScript strict mode"));

        // Update project rules & lead backend -> re-syncs both files and updates lead agent.
        let updated = update_project_core(
            &state,
            UpdateProjectInput {
                id: created.id.clone(),
                name: None,
                description: None,
                project_prompt: None,
                shared_rules: Some("- Updated rule v2".to_string()),
                allowed_backends: None,
                lead_backend: Some(BackendKind::Agy),
                lead_model: Some("gemini-2.5-pro".to_string()),
                require_team_plan_approval: Some(true),
            },
        )
        .await
        .unwrap();
        assert!(updated.require_team_plan_approval);

        let lead_after = state.db.get_agent(lead_id).unwrap();
        assert_eq!(lead_after.backend, BackendKind::Agy);
        assert_eq!(lead_after.model, "gemini-2.5-pro");

        let claude_md_v2 = std::fs::read_to_string(ws.path().join("CLAUDE.md")).unwrap();
        let agents_md_v2 = std::fs::read_to_string(ws.path().join("AGENTS.md")).unwrap();
        assert!(claude_md_v2.contains("Keep me intact."));
        assert!(claude_md_v2.contains("Updated rule v2"));
        assert!(!claude_md_v2.contains("Use TypeScript strict mode"));
        assert!(agents_md_v2.contains("Updated rule v2"));
    }

    #[tokio::test]
    async fn m4_apply_team_plan_agents_enforces_workspace_backends_allowed_tools_and_reuses_existing()
    {
        let ws = tempfile::tempdir().unwrap();
        let ws_str = ws.path().to_string_lossy().to_string();

        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        let project = create_project_core(
            &state,
            CreateProjectInput {
                name: "Inventory".to_string(),
                description: String::new(),
                workspace_path: ws_str.clone(),
                project_prompt: "Build inventory tracker.".to_string(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ClaudeCode, BackendKind::Agy],
                lead_backend: BackendKind::ClaudeCode,
                lead_model: "sonnet".to_string(),
                require_team_plan_approval: false,
                auto_launch: false,
            },
        )
        .await
        .unwrap();

        let lead_output = r#"
Here is the team plan:

```agentdesk-team-plan
{
  "summary": "Staff frontend and backend specialists",
  "agents": [
    {
      "name": "BackendDev",
      "avatar": "🦀",
      "rolePrompt": "Implement Rust API.",
      "backend": "claude_code",
      "model": "sonnet",
      "allowFileRead": true,
      "allowFileWrite": true,
      "allowShell": true
    },
    {
      "name": "UiDesigner",
      "avatar": "🎨",
      "rolePrompt": "Design React components.",
      "backend": "gemini_cli",
      "model": "gemini-2.5-pro"
    }
  ],
  "initialDelegations": [
    { "agentName": "BackendDev", "task": "Scaffold DB schema" },
    { "agentName": "UiDesigner", "task": "Create dashboard wireframes" }
  ]
}
```
"#;
        let raw = compliance::extract_team_plan(lead_output).expect("extracts fenced team plan");
        let validated = compliance::validate_and_sanitize_team_plan(
            raw,
            &project,
            false,
            compliance::MAX_AGENTS_PER_TEAM_PLAN,
        )
        .unwrap();

        // Disallowed `gemini_cli` was clamped to `lead_backend` (`claude_code`) with warning.
        assert_eq!(validated.agents[1].backend, BackendKind::ClaudeCode);
        assert!(!validated.warnings.is_empty());

        let created = apply_team_plan_agents(&state, &project, &validated)
            .await
            .unwrap();
        assert_eq!(created.len(), 2);

        for agent in &created {
            assert_eq!(agent.workspace_path, ws_str);
            assert!(project.allowed_backends.contains(&agent.backend));
            assert!(
                agent.tool_config.allowed_tools.is_empty(),
                "allowed_tools must ALWAYS remain empty"
            );
        }

        let channel = state
            .db
            .get_channel(project.channel_id.as_deref().unwrap())
            .unwrap();
        assert_eq!(channel.agent_ids.len(), 3); // lead + 2 specialists

        // Lead agent's role_prompt now lists the newly added specialists.
        let refreshed_lead = state
            .db
            .get_agent(project.lead_agent_id.as_deref().unwrap())
            .unwrap();
        assert!(refreshed_lead.role_prompt.contains("@BackendDev"));
        assert!(refreshed_lead.role_prompt.contains("@UiDesigner"));

        // Re-applying identical plan reuses existing specialists (0 duplicates).
        let second = apply_team_plan_agents(&state, &project, &validated)
            .await
            .unwrap();
        assert!(second.is_empty());
        let channel_after = state
            .db
            .get_channel(project.channel_id.as_deref().unwrap())
            .unwrap();
        assert_eq!(channel_after.agent_ids.len(), 3);
    }

    #[tokio::test]
    async fn m4_pending_team_plans_and_shared_skills_wiring() {
        let ws = tempfile::tempdir().unwrap();
        let ws_str = ws.path().to_string_lossy().to_string();

        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        // AppState pending team plans lifecycle
        let proposal = TeamPlanProposal {
            request_id: "tp-1".to_string(),
            project_id: "proj-1".to_string(),
            channel_id: "ch-1".to_string(),
            thread_id: "th-1".to_string(),
            lead_agent_id: "lead-1".to_string(),
            lead_agent_name: "Lead".to_string(),
            agents: Vec::new(),
            initial_delegations: Vec::new(),
            summary: "Test plan".to_string(),
            created_at: "2026-12-08T01:00:00Z".to_string(),
        };
        state.register_pending_team_plan(proposal).await;
        assert_eq!(state.list_pending_team_plans(Some("proj-1")).await.len(), 1);
        assert_eq!(
            state.list_pending_team_plans(Some("proj-other")).await.len(),
            0
        );
        let taken = state.take_pending_team_plan("tp-1").await.unwrap();
        assert_eq!(taken.project_id, "proj-1");
        assert!(state.list_pending_team_plans(None).await.is_empty());

        // Cross-CLI shared skills save/list/sync/delete + credential path guard
        let saved = compliance::save_shared_skill(
            ws.path(),
            &SaveSharedSkillInput {
                workspace_path: ws_str.clone(),
                slug: None,
                name: "Deploy Checklist".to_string(),
                description: "Pre-release verification".to_string(),
                content: "# Steps\n- Run tests\n".to_string(),
            },
        )
        .unwrap();
        assert!(saved.all_clis_synced);
        assert_eq!(saved.synced_dirs.len(), 3);

        // Add a 1-CLI-only skill and verify sync_all_shared_skills propagates it to all 3 dirs.
        let one_dir = ws.path().join(".claude/skills/lint-fix");
        std::fs::create_dir_all(&one_dir).unwrap();
        std::fs::write(
            one_dir.join("SKILL.md"),
            "---\nname: Lint Fix\ndescription: Auto lint\n---\n\nRun linter.\n",
        )
        .unwrap();
        let before_sync = compliance::list_shared_skills(ws.path()).unwrap();
        let lint_before = before_sync.iter().find(|s| s.slug == "lint-fix").unwrap();
        assert!(!lint_before.all_clis_synced);

        let after_sync = compliance::sync_all_shared_skills(ws.path()).unwrap();
        assert!(after_sync.iter().all(|s| s.all_clis_synced));

        compliance::delete_shared_skill(ws.path(), "deploy-checklist").unwrap();
        let remaining = compliance::list_shared_skills(ws.path()).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].slug, "lint-fix");

        // Credential workspace paths are rejected.
        assert!(validate_agent_workspace("/Users/alice/.gemini").is_err());
    }

    #[tokio::test]
    async fn malformed_team_plan_surfaces_actionable_error_and_persists_channel_notice() {
        let ws = tempfile::tempdir().unwrap();
        let ws_str = ws.path().to_string_lossy().to_string();

        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        let project = create_project_core(
            &state,
            CreateProjectInput {
                name: "Alpha".to_string(),
                description: String::new(),
                workspace_path: ws_str,
                project_prompt: "Build Alpha".to_string(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ClaudeCode],
                lead_backend: BackendKind::ClaudeCode,
                lead_model: "sonnet".to_string(),
                require_team_plan_approval: true,
                auto_launch: false,
            },
        )
        .await
        .unwrap();

        let channel_id = project.channel_id.as_deref().unwrap();
        let lead_id = project.lead_agent_id.as_deref().unwrap();
        let thread = state.db.get_or_create_channel_thread(channel_id).unwrap();

        // 1. Broken JSON inside an `agentdesk-team-plan` fence must return Some(Err(...)), never None.
        let broken_json = "Here is the plan:\n```agentdesk-team-plan\n{ \"agents\": [ broken }\n```";
        let err_msg = evaluate_team_plan_from_message(broken_json, &project, false, "Alpha Lead")
            .expect("must detect malformed team plan fence instead of returning None")
            .expect_err("malformed JSON must return actionable error");
        assert!(err_msg.contains("Alpha Lead"));
        assert!(err_msg.contains("agentdesk-team-plan"));

        // 2. Empty `agents: []` must also be rejected with an actionable error.
        let empty_agents = "```agentdesk-team-plan\n{\"summary\":\"Empty\",\"agents\":[]}\n```";
        let empty_err =
            evaluate_team_plan_from_message(empty_agents, &project, false, "Alpha Lead")
                .expect("must detect team plan fence")
                .expect_err("empty agents array must be rejected");
        assert!(empty_err.contains("rejected"));

        // 3. Unclosed fence must also surface an error rather than silence.
        let unclosed = "```agentdesk-team-plan\n{\"summary\":\"Cut off\",\"agents\":[";
        assert!(
            evaluate_team_plan_from_message(unclosed, &project, false, "Alpha Lead")
                .expect("must detect unclosed fence")
                .is_err()
        );

        // 4. Persisting the error records BOTH a visible System error message in the channel
        //    and an ActivityLogEntry so the user never sees silent nothingness.
        let (saved_msg, saved_activity) = persist_channel_system_error_in_db(
            &state,
            &thread.id,
            Some(lead_id),
            Some("Alpha Lead"),
            Some(BackendKind::ClaudeCode),
            ActivityKind::Error,
            &err_msg,
            Some(json!({ "projectId": project.id })),
        );
        assert_eq!(saved_msg.role, MessageRole::System);
        assert!(saved_msg.is_error);
        assert_eq!(saved_msg.content, err_msg);
        assert!(saved_activity.is_some());

        let persisted_msgs = state.db.list_messages_by_thread(&thread.id).unwrap();
        assert_eq!(persisted_msgs.len(), 1);
        assert_eq!(persisted_msgs[0].role, MessageRole::System);
        assert!(persisted_msgs[0].is_error);
        assert_eq!(persisted_msgs[0].content, err_msg);

        let logs = state
            .db
            .query_activity_log(&ActivityFilter {
                thread_id: Some(thread.id.clone()),
                kind: Some(ActivityKind::Error),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].summary, err_msg);
    }

    #[tokio::test]
    async fn run_id_guarded_channel_cancellation_does_not_clobber_newer_run() {
        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        let ch = state
            .db
            .create_channel(CreateChannelInput {
                name: "race-check".to_string(),
                description: String::new(),
                agent_ids: Vec::new(),
                require_handoff_approval: true,
            })
            .unwrap();
        let thread = state.db.get_or_create_channel_thread(&ch.id).unwrap();

        // 1. Start channel run #1.
        let (run_id_1, cancel_rx_1, _done_tx_1) =
            state.register_channel_run(&thread.id).await.unwrap();
        state.db.update_thread_running(&thread.id, true).unwrap();

        // 2. User clicks Stop -> cancels run #1 and removes its entry immediately.
        let _ = state
            .cancel_channel_orchestration(&thread.id, Some(&ch.id))
            .await;
        assert!(*cancel_rx_1.borrow());

        // 3. Before run #1's task finishes exiting, user immediately sends a new message -> run #2.
        let (run_id_2, cancel_rx_2, _done_tx_2) =
            state.register_channel_run(&thread.id).await.unwrap();
        assert_ne!(run_id_1, run_id_2);
        state.db.update_thread_running(&thread.id, true).unwrap();

        let handoff_2 = ChannelHandoffRequest {
            request_id: "h-run2".to_string(),
            channel_id: ch.id.clone(),
            thread_id: thread.id.clone(),
            from_agent_id: "a1".to_string(),
            from_agent_name: "Coder".to_string(),
            to_agent_id: "a2".to_string(),
            to_agent_name: "Reviewer".to_string(),
            prompt_excerpt: "Review run 2".to_string(),
            hop_depth: 1,
            max_hops: 3,
            reason: "Manual approval enabled".to_string(),
            created_at: now_iso(),
        };
        let _rx_handoff_2 = state.register_pending_handoff(handoff_2).await;

        // 4. Dying run #1 executes its finalizer with stale `run_id_1`.
        let (was_current_1, cancelled_1) = state
            .finish_channel_run(&thread.id, Some(&ch.id), run_id_1)
            .await;
        assert!(!was_current_1, "stale run_id_1 must NOT match active run_id_2");
        assert!(
            cancelled_1.is_empty(),
            "stale run_id_1 must NOT cancel run_id_2's pending handoffs"
        );
        if was_current_1 {
            let _ = state.db.update_thread_running(&thread.id, false);
        }

        // Verify run #2 is completely intact!
        assert!(state.has_active_channel_run(&thread.id).await);
        assert!(
            !*cancel_rx_2.borrow(),
            "run #2 cancel_rx must remain uncancelled"
        );
        assert_eq!(state.list_pending_handoffs(Some(&ch.id)).await.len(), 1);
        assert!(
            state.db.get_thread(&thread.id).unwrap().is_running,
            "run #2 is_running must remain true"
        );

        // 5. When run #2 finishes normally with matching `run_id_2`, cleanup DOES run.
        let (was_current_2, cancelled_2) = state
            .finish_channel_run(&thread.id, Some(&ch.id), run_id_2)
            .await;
        assert!(was_current_2);
        assert_eq!(cancelled_2.len(), 1);
        assert!(!state.has_active_channel_run(&thread.id).await);
    }

    #[tokio::test]
    async fn run_id_guarded_turn_pump_does_not_clobber_newer_run() {
        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        let (run_id_1, done_tx_1) = state.register_turn_pump("th-direct").await;
        let (run_id_2, done_tx_2) = state.register_turn_pump("th-direct").await;
        assert_ne!(run_id_1, run_id_2);

        // Stale pump #1 finishing must NOT remove pump #2.
        assert!(!state.finish_turn_pump("th-direct", run_id_1).await);
        let _ = done_tx_1.send(true);
        assert!(state.has_active_turn_pump("th-direct").await);

        // Waiter for pump #2 wakes as soon as pump #2 finishes and signals `done_tx_2`.
        let state_clone = state.clone();
        let waiter = tokio::spawn(async move {
            state_clone
                .wait_for_turn_pump_exit("th-direct", Duration::from_secs(2))
                .await;
        });
        assert!(state.finish_turn_pump("th-direct", run_id_2).await);
        let _ = done_tx_2.send(true);
        waiter.await.unwrap();
        assert!(!state.has_active_turn_pump("th-direct").await);
    }

    #[test]
    fn create_and_update_agent_reject_nonexistent_workspace_directory() {
        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        let missing_path = format!(
            "/tmp/agentdesk-does-not-exist-{}",
            Uuid::new_v4()
        );
        let err = create_agent_core(
            &state,
            CreateAgentInput {
                name: "Ghost".to_string(),
                avatar: "👻".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: missing_path.clone(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            },
        )
        .expect_err("create_agent must reject nonexistent workspace directory");
        assert!(
            err.contains("does not exist"),
            "expected clear missing-directory error, got: {err}"
        );

        // Existing file (not directory) is also rejected.
        let ws = tempfile::tempdir().unwrap();
        let file_path = ws.path().join("not-a-dir.txt");
        std::fs::write(&file_path, "hello").unwrap();
        let file_err = create_agent_core(
            &state,
            CreateAgentInput {
                name: "FileWs".to_string(),
                avatar: "📄".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: file_path.to_string_lossy().to_string(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            },
        )
        .expect_err("create_agent must reject non-directory file path");
        assert!(
            file_err.contains("not a directory"),
            "expected not-a-directory error, got: {file_err}"
        );

        // Existing valid directory succeeds, and update_agent rejects switching to a missing dir.
        let created = create_agent_core(
            &state,
            CreateAgentInput {
                name: "ValidAgent".to_string(),
                avatar: "✅".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: ws.path().to_string_lossy().to_string(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            },
        )
        .expect("create_agent must accept existing workspace directory");

        let upd_err = update_agent_core(
            &state,
            UpdateAgentInput {
                id: created.id,
                name: None,
                avatar: None,
                role_prompt: None,
                backend: None,
                model: None,
                workspace_path: Some(missing_path),
                tool_config: None,
                auto_approve_readonly: None,
                autonomous_mode: None,
            },
        )
        .expect_err("update_agent must reject nonexistent workspace directory");
        assert!(upd_err.contains("does not exist"));
    }

    #[test]
    fn app_state_startup_clears_stale_agent_statuses_and_fallback_records_warning() {
        let db = Database::open_in_memory().unwrap();
        let a_running = db
            .create_agent(CreateAgentInput {
                name: "WasRunning".to_string(),
                avatar: "🏃".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: "/tmp".to_string(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();
        let a_limited = db
            .create_agent(CreateAgentInput {
                name: "WasLimited".to_string(),
                avatar: "⏸️".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::Agy,
                model: String::new(),
                workspace_path: "/tmp".to_string(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();

        db.update_agent_status(&a_running.id, AgentStatus::Running, None)
            .unwrap();
        db.update_agent_status(
            &a_limited.id,
            AgentStatus::RateLimited,
            Some("2026-12-08T12:00:00Z".to_string()),
        )
        .unwrap();

        let state = AppState::with_database(db);
        let r_after = state.db.get_agent(&a_running.id).unwrap();
        let l_after = state.db.get_agent(&a_limited.id).unwrap();
        assert_eq!(r_after.status, AgentStatus::Idle);
        assert_eq!(l_after.status, AgentStatus::Idle);
        assert!(l_after.rate_limit_reset_at.is_none());

        // Reconciling an agent with stale RateLimited in SQLite when limiter has no active pause
        // clears it back to Idle on list_agents / get_agent.
        state
            .db
            .update_agent_status(
                &a_limited.id,
                AgentStatus::RateLimited,
                Some("2020-01-01T00:00:00Z".to_string()),
            )
            .unwrap();
        let fetched = get_agent_core(&state, &a_limited.id).unwrap();
        assert_eq!(fetched.status, AgentStatus::Idle);
        assert!(fetched.rate_limit_reset_at.is_none());
        assert_eq!(
            state.db.get_agent(&a_limited.id).unwrap().status,
            AgentStatus::Idle
        );

        // Rate-limit error formatting uses human-readable name, pause message, and reset text
        // (zero Rust Debug `{:?}` like `Some(...)` or `None`).
        state.limiter.pause_agent(
            &a_limited.id,
            Some(BackendKind::Agy),
            None,
            "Quota reached for 5-hour window",
        );
        let pause = state
            .limiter
            .get_pause(&a_limited.id, Some(BackendKind::Agy))
            .unwrap();
        let formatted = format_agent_rate_limit_error(&a_limited.name, &pause);
        assert!(formatted.contains("WasLimited"));
        assert!(formatted.contains("Quota reached for 5-hour window"));
        assert!(!formatted.contains("Some("));
        assert!(!formatted.contains("None"));

        // In-memory DB fallback records a visible unread Inbox warning + Activity error.
        let fallback_state = AppState::new_in_memory_fallback("permission denied");
        assert!(fallback_state.db.is_in_memory());
        let unread_inbox = fallback_state.db.list_inbox(true).unwrap();
        assert_eq!(unread_inbox.len(), 1);
        assert_eq!(unread_inbox[0].kind, "error");
        assert!(unread_inbox[0].body.contains("in-memory"));
        assert!(unread_inbox[0].body.contains("permission denied"));
    }

    #[tokio::test]
    async fn delete_project_exclusive_agents_deletes_project_agents_but_keeps_shared_agents() {
        let ws_a = tempfile::tempdir().unwrap();
        let ws_b = tempfile::tempdir().unwrap();
        let ws_c = tempfile::tempdir().unwrap();

        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        // Create Project C to verify `delete_agents = false` leaves agents intact.
        let project_c = create_project_core(
            &state,
            CreateProjectInput {
                name: "Project C".to_string(),
                description: String::new(),
                workspace_path: ws_c.path().to_string_lossy().to_string(),
                project_prompt: "Keep lead".to_string(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ClaudeCode],
                lead_backend: BackendKind::ClaudeCode,
                lead_model: String::new(),
                require_team_plan_approval: false,
                auto_launch: false,
            },
        )
        .await
        .unwrap();
        let lead_c = project_c.lead_agent_id.clone().unwrap();
        let ch_c = project_c.channel_id.clone().unwrap();

        let deleted_when_false = delete_project_core(None, &state, &project_c.id, false)
            .await
            .unwrap();
        assert!(deleted_when_false.is_empty());
        assert!(state.db.get_project(&project_c.id).is_err());
        assert!(state.db.get_channel(&ch_c).is_err());
        assert!(
            state.db.get_agent(&lead_c).is_ok(),
            "lead agent must remain when delete_agents is false"
        );

        // Create Project A (to delete with `delete_agents = true`) and Project B (remaining).
        let project_a = create_project_core(
            &state,
            CreateProjectInput {
                name: "Project A".to_string(),
                description: String::new(),
                workspace_path: ws_a.path().to_string_lossy().to_string(),
                project_prompt: "Build A".to_string(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ClaudeCode],
                lead_backend: BackendKind::ClaudeCode,
                lead_model: String::new(),
                require_team_plan_approval: false,
                auto_launch: false,
            },
        )
        .await
        .unwrap();
        let lead_a = project_a.lead_agent_id.clone().unwrap();
        let ch_a = project_a.channel_id.clone().unwrap();

        let project_b = create_project_core(
            &state,
            CreateProjectInput {
                name: "Project B".to_string(),
                description: String::new(),
                workspace_path: ws_b.path().to_string_lossy().to_string(),
                project_prompt: "Build B".to_string(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ClaudeCode],
                lead_backend: BackendKind::ClaudeCode,
                lead_model: String::new(),
                require_team_plan_approval: false,
                auto_launch: false,
            },
        )
        .await
        .unwrap();
        let lead_b = project_b.lead_agent_id.clone().unwrap();

        let exclusive_spec = state
            .db
            .create_agent(CreateAgentInput {
                name: "ExclusiveSpec".to_string(),
                avatar: "🛠️".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: ws_a.path().to_string_lossy().to_string(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();
        let shared_channel_agent = state
            .db
            .create_agent(CreateAgentInput {
                name: "SharedChannelAgent".to_string(),
                avatar: "🤝".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: ws_a.path().to_string_lossy().to_string(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();
        let unrelated_agent = state
            .db
            .create_agent(CreateAgentInput {
                name: "Unrelated".to_string(),
                avatar: "🧭".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: ws_a.path().to_string_lossy().to_string(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();

        // Put `shared_channel_agent` in a separate standalone channel so it is shared elsewhere.
        let other_channel = state
            .db
            .create_channel(CreateChannelInput {
                name: "shared-room".to_string(),
                description: String::new(),
                agent_ids: vec![shared_channel_agent.id.clone()],
                require_handoff_approval: false,
            })
            .unwrap();

        // Populate Project A's channel with lead_a, exclusive_spec, shared_channel_agent, and lead_b.
        state
            .db
            .update_channel(UpdateChannelInput {
                id: ch_a.clone(),
                name: None,
                description: None,
                agent_ids: Some(vec![
                    lead_a.clone(),
                    exclusive_spec.id.clone(),
                    shared_channel_agent.id.clone(),
                    lead_b.clone(),
                ]),
                require_handoff_approval: None,
            })
            .unwrap();

        // Pause exclusive_spec in UsageLimiter to verify cascade delete clears limiter state.
        state.limiter.pause_agent(
            &exclusive_spec.id,
            Some(BackendKind::ClaudeCode),
            None,
            "rate limited",
        );
        assert!(state
            .limiter
            .get_pause(&exclusive_spec.id, Some(BackendKind::ClaudeCode))
            .is_some());

        let deleted_ids = delete_project_core(None, &state, &project_a.id, true)
            .await
            .unwrap();
        assert_eq!(
            deleted_ids,
            vec![lead_a.clone(), exclusive_spec.id.clone()],
            "must deduplicate and delete only agents exclusive to Project A"
        );

        // Project A, its channel, and its exclusive agents are gone; limiter pause is cleared.
        assert!(state.db.get_project(&project_a.id).is_err());
        assert!(state.db.get_channel(&ch_a).is_err());
        assert!(state.db.get_agent(&lead_a).is_err());
        assert!(state.db.get_agent(&exclusive_spec.id).is_err());
        assert!(state
            .limiter
            .get_pause(&exclusive_spec.id, Some(BackendKind::ClaudeCode))
            .is_none());

        // Shared and unrelated agents + other project/channel remain intact.
        assert!(state.db.get_agent(&shared_channel_agent.id).is_ok());
        assert!(state.db.get_agent(&lead_b).is_ok());
        assert!(state.db.get_agent(&unrelated_agent.id).is_ok());
        assert!(state.db.get_project(&project_b.id).is_ok());
        assert!(state.db.get_channel(&other_channel.id).is_ok());
    }

    #[tokio::test]
    async fn delete_channel_exclusive_agents_respects_flag_and_keeps_other_project_or_channel_agents(
    ) {
        let ws = tempfile::tempdir().unwrap();
        let ws_str = ws.path().to_string_lossy().to_string();

        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_database(db);

        let ch1_agent = state
            .db
            .create_agent(CreateAgentInput {
                name: "Ch1Only".to_string(),
                avatar: "1️⃣".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: ws_str.clone(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();
        let ch2_exclusive = state
            .db
            .create_agent(CreateAgentInput {
                name: "Ch2Exclusive".to_string(),
                avatar: "2️⃣".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: ws_str.clone(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();
        let shared_other_channel = state
            .db
            .create_agent(CreateAgentInput {
                name: "SharedOtherCh".to_string(),
                avatar: "🔁".to_string(),
                role_prompt: String::new(),
                backend: BackendKind::ClaudeCode,
                model: String::new(),
                workspace_path: ws_str.clone(),
                tool_config: AgentToolConfig::default(),
                auto_approve_readonly: true,
                autonomous_mode: false,
            })
            .unwrap();

        // Create a project whose lead agent will also participate in `channel_2`.
        let project = create_project_core(
            &state,
            CreateProjectInput {
                name: "Active Project".to_string(),
                description: String::new(),
                workspace_path: ws_str,
                project_prompt: "Run project".to_string(),
                shared_rules: String::new(),
                allowed_backends: vec![BackendKind::ClaudeCode],
                lead_backend: BackendKind::ClaudeCode,
                lead_model: String::new(),
                require_team_plan_approval: false,
                auto_launch: false,
            },
        )
        .await
        .unwrap();
        let project_lead = project.lead_agent_id.clone().unwrap();

        let channel_1 = state
            .db
            .create_channel(CreateChannelInput {
                name: "keep-agents-channel".to_string(),
                description: String::new(),
                agent_ids: vec![ch1_agent.id.clone()],
                require_handoff_approval: false,
            })
            .unwrap();

        // 1. `delete_agents = false` deletes channel only and preserves member agents.
        let deleted_false = delete_channel_core(None, &state, &channel_1.id, false)
            .await
            .unwrap();
        assert!(deleted_false.is_empty());
        assert!(state.db.get_channel(&channel_1.id).is_err());
        assert!(state.db.get_agent(&ch1_agent.id).is_ok());

        // 2. `delete_agents = true` deletes only exclusive agents and preserves agents used
        //    in another channel or as another project's lead.
        let channel_2 = state
            .db
            .create_channel(CreateChannelInput {
                name: "cascade-channel".to_string(),
                description: String::new(),
                agent_ids: vec![
                    ch2_exclusive.id.clone(),
                    shared_other_channel.id.clone(),
                    project_lead.clone(),
                ],
                require_handoff_approval: false,
            })
            .unwrap();
        let channel_3 = state
            .db
            .create_channel(CreateChannelInput {
                name: "remaining-channel".to_string(),
                description: String::new(),
                agent_ids: vec![shared_other_channel.id.clone()],
                require_handoff_approval: false,
            })
            .unwrap();

        state.limiter.pause_agent(
            &ch2_exclusive.id,
            Some(BackendKind::ClaudeCode),
            None,
            "quota hit",
        );

        let deleted_true = delete_channel_core(None, &state, &channel_2.id, true)
            .await
            .unwrap();
        assert_eq!(deleted_true, vec![ch2_exclusive.id.clone()]);
        assert!(state.db.get_channel(&channel_2.id).is_err());
        assert!(state.db.get_agent(&ch2_exclusive.id).is_err());
        assert!(state
            .limiter
            .get_pause(&ch2_exclusive.id, Some(BackendKind::ClaudeCode))
            .is_none());

        assert!(
            state.db.get_agent(&shared_other_channel.id).is_ok(),
            "agent used in another channel must be preserved"
        );
        assert!(
            state.db.get_agent(&project_lead).is_ok(),
            "agent serving as another project's lead must be preserved"
        );
        assert!(state.db.get_agent(&ch1_agent.id).is_ok());
        assert!(state.db.get_channel(&channel_3.id).is_ok());

        // 3. Deleting a channel where all members are still used elsewhere returns empty Vec.
        let channel_4 = state
            .db
            .create_channel(CreateChannelInput {
                name: "all-shared-channel".to_string(),
                description: String::new(),
                agent_ids: vec![shared_other_channel.id.clone(), project_lead.clone()],
                require_handoff_approval: false,
            })
            .unwrap();
        let deleted_none = delete_channel_core(None, &state, &channel_4.id, true)
            .await
            .unwrap();
        assert!(deleted_none.is_empty());
        assert!(state.db.get_agent(&shared_other_channel.id).is_ok());
        assert!(state.db.get_agent(&project_lead).is_ok());
    }
}

#[cfg(test)]
mod backend_switch_tests {
    use super::*;
    use crate::models::UsageInfo;

    fn msg(role: MessageRole, content: &str, backend: Option<BackendKind>) -> Message {
        Message {
            id: Uuid::new_v4().to_string(),
            thread_id: "t".into(),
            role,
            content: content.into(),
            thinking: None,
            agent_id: None,
            agent_name: None,
            backend,
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            usage: None,
            is_error: false,
            created_at: now_iso(),
        }
    }

    fn agent_on(backend: BackendKind) -> Agent {
        let mut a: Agent = serde_json::from_value(serde_json::json!({
            "id": "a", "name": "dev", "avatar": "", "rolePrompt": "", "backend": "agy", "model": "",
            "workspacePath": "D:/w", "memoryFilePath": "D:/w/AGENTS.md",
            "toolConfig": {"allowFilesRead": true, "allowFilesWrite": true, "allowShell": false,
                           "allowWeb": false, "allowMcp": false},
            "autoApproveReadonly": true, "autonomousMode": false, "status": "idle",
            "rateLimitResetAt": null, "createdAt": "x", "updatedAt": "x"
        }))
        .unwrap();
        a.backend = backend;
        a
    }

    #[test]
    fn carries_recent_conversation_after_a_backend_switch() {
        let history = vec![
            msg(MessageRole::User, "build the hangar", None),
            msg(MessageRole::Assistant, "done: hangar.luau", Some(BackendKind::ClaudeCode)),
            msg(MessageRole::User, "now add doors", None),
        ];
        let out = with_backend_switch_context(&history, &agent_on(BackendKind::Agy), "now add doors");
        assert!(out.starts_with("[AgentDesk] This conversation was running on Claude Code"));
        assert!(out.contains("User: build the hangar"));
        assert!(out.contains("Assistant (Claude Code): done: hangar.luau"));
        assert!(out.ends_with("\n\nnow add doors"));
        assert_eq!(out.matches("now add doors").count(), 1, "current prompt is not repeated in the history");
    }

    #[test]
    fn leaves_prompt_alone_when_backend_did_not_change() {
        let history = vec![
            msg(MessageRole::User, "hi", None),
            msg(MessageRole::Assistant, "hello", Some(BackendKind::Agy)),
            msg(MessageRole::User, "next", None),
        ];
        assert_eq!(with_backend_switch_context(&history, &agent_on(BackendKind::Agy), "next"), "next");
        assert_eq!(with_backend_switch_context(&[], &agent_on(BackendKind::Agy), "first"), "first");
    }

    #[test]
    fn caps_the_carried_history_and_keeps_the_newest() {
        let mut history = Vec::new();
        for i in 0..60 {
            history.push(msg(MessageRole::User, &format!("q{i} {}", "x".repeat(2_000)), None));
            history.push(msg(MessageRole::Assistant, &format!("a{i}"), Some(BackendKind::ClaudeCode)));
        }
        let out = with_backend_switch_context(&history, &agent_on(BackendKind::Agy), "go");
        assert!(out.chars().count() < CARRY_MAX_TOTAL_CHARS + 1_000);
        assert!(out.contains("a59"));
        assert!(!out.contains("a10"));
    }

    #[test]
    fn channel_queue_dedup_keeps_lowest_hop_and_session_policy_rotates_reviews_and_bloat() {
        let lead = agent_on(BackendKind::Agy);
        let mut q: VecDeque<ChannelQueueItem> = VecDeque::new();
        enqueue_channel_items_deduped(
            &mut q,
            vec![
                ChannelQueueItem {
                    target_agent: lead.clone(),
                    hop_depth: 2,
                    from_agent: Some(("r1".into(), "rev1".into())),
                    prompt_excerpt: "first report".into(),
                },
                ChannelQueueItem {
                    target_agent: lead.clone(),
                    hop_depth: 2,
                    from_agent: Some(("r2".into(), "rev2".into())),
                    prompt_excerpt: "second report".into(),
                },
                ChannelQueueItem {
                    target_agent: lead.clone(),
                    hop_depth: 0,
                    from_agent: None,
                    prompt_excerpt: "user message".into(),
                },
            ],
        );
        assert_eq!(q.len(), 1, "three concurrent wakeups for one agent collapse into one queued turn");
        assert_eq!(q[0].hop_depth, 0);

        let mut reviewer = agent_on(BackendKind::Agy);
        reviewer.id = "rev".into();
        reviewer.name = "agy-reviewer".into();
        let review_delta = vec![Message {
            agent_id: Some("lead".into()),
            ..msg(
                MessageRole::Assistant,
                "@agy-reviewer Please review PR #24 at b60d978",
                Some(BackendKind::Agy),
            )
        }];
        assert_eq!(
            evaluate_channel_session_policy(&[], &review_delta, &reviewer),
            ChannelSessionPolicy::FreshForReview
        );

        // Bloated session (~200k tokens on a 0-tool turn) triggers automatic session rotation.
        let mut bloated_reply = msg(MessageRole::Assistant, "Wave 1 dispatched.", Some(BackendKind::Agy));
        bloated_reply.usage = Some(UsageInfo {
            input_tokens: 10_000,
            output_tokens: 1_000,
            cache_read_tokens: Some(190_000),
            cache_write_tokens: None,
            cost_usd: None,
            duration_ms: None,
        });
        let normal_delta = vec![msg(MessageRole::User, "status?", None)];
        assert_eq!(
            evaluate_channel_session_policy(&[bloated_reply.clone()], &normal_delta, &lead),
            ChannelSessionPolicy::RotateBloated
        );
        let carried = with_channel_rotation_context(&[bloated_reply], "delta block");
        assert!(carried.contains("Wave 1 dispatched."));
        assert!(carried.ends_with("\n\ndelta block"));
    }
}
