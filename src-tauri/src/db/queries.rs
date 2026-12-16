//! Typed SQLite CRUD queries matching `crate::models`.

use chrono::Utc;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, OptionalExtension, Row};
use uuid::Uuid;

use crate::models::{
    ActivityFilter, ActivityKind, ActivityLogEntry, Agent, AgentStatus, AgentToolConfig,
    AppSettings, BackendKind, Channel, ChannelAgentSession, CreateAgentInput, CreateChannelInput,
    CreateProjectInput, CreateScheduleInput, CreateThreadInput, InboxItem, Message,
    MessageAttachment, MessageRole, Project, Schedule, Thread, ThreadKind, ToolCallInfo,
    UpdateAgentInput, UpdateChannelInput, UpdateProjectInput, UpdateScheduleInput, UsageInfo,
};

use super::{Database, DbError, DbResult};

const APP_SETTINGS_KEY: &str = "app_settings";

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

fn parse_backend(s: &str) -> DbResult<BackendKind> {
    BackendKind::from_str_lossy(s)
        .ok_or_else(|| DbError::InvalidData(format!("Unknown backend kind: {s}")))
}

fn parse_agent_status(s: &str) -> AgentStatus {
    match s {
        "idle" => AgentStatus::Idle,
        "running" => AgentStatus::Running,
        "waiting_approval" => AgentStatus::WaitingApproval,
        "rate_limited" => AgentStatus::RateLimited,
        "error" => AgentStatus::Error,
        _ => AgentStatus::Idle,
    }
}

fn thread_kind_to_str(kind: ThreadKind) -> &'static str {
    match kind {
        ThreadKind::Direct => "direct",
        ThreadKind::Channel => "channel",
    }
}

fn parse_thread_kind(s: &str) -> ThreadKind {
    match s {
        "channel" => ThreadKind::Channel,
        _ => ThreadKind::Direct,
    }
}

fn message_role_to_str(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::System => "system",
        MessageRole::Tool => "tool",
    }
}

fn parse_message_role(s: &str) -> DbResult<MessageRole> {
    match s {
        "user" => Ok(MessageRole::User),
        "assistant" => Ok(MessageRole::Assistant),
        "system" => Ok(MessageRole::System),
        "tool" => Ok(MessageRole::Tool),
        other => Err(DbError::InvalidData(format!("Unknown message role: {other}"))),
    }
}

fn parse_activity_kind(s: &str) -> DbResult<ActivityKind> {
    match s {
        "prompt" => Ok(ActivityKind::Prompt),
        "response" => Ok(ActivityKind::Response),
        "tool_call" => Ok(ActivityKind::ToolCall),
        "tool_result" => Ok(ActivityKind::ToolResult),
        "approval" => Ok(ActivityKind::Approval),
        "rate_limit" => Ok(ActivityKind::RateLimit),
        "error" => Ok(ActivityKind::Error),
        "system" => Ok(ActivityKind::System),
        "schedule" => Ok(ActivityKind::Schedule),
        other => Err(DbError::InvalidData(format!(
            "Unknown activity kind: {other}"
        ))),
    }
}

fn row_to_agent(row: &Row<'_>) -> rusqlite::Result<Agent> {
    let backend_str: String = row.get("backend")?;
    let tool_config_json: String = row.get("tool_config_json")?;
    let status_str: String = row.get("status")?;
    let auto_approve_readonly: i64 = row.get("auto_approve_readonly")?;
    let autonomous_mode: i64 = row.get("autonomous_mode")?;

    let backend = BackendKind::from_str_lossy(&backend_str).unwrap_or(BackendKind::ClaudeCode);
    let tool_config: AgentToolConfig = serde_json::from_str(&tool_config_json).unwrap_or_default();

    Ok(Agent {
        id: row.get("id")?,
        name: row.get("name")?,
        avatar: row.get("avatar")?,
        role_prompt: row.get("role_prompt")?,
        backend,
        model: row.get("model")?,
        workspace_path: row.get("workspace_path")?,
        memory_file_path: row.get("memory_file_path")?,
        tool_config,
        auto_approve_readonly: auto_approve_readonly != 0,
        autonomous_mode: autonomous_mode != 0,
        status: parse_agent_status(&status_str),
        rate_limit_reset_at: row.get("rate_limit_reset_at")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn row_to_thread(row: &Row<'_>) -> rusqlite::Result<Thread> {
    let kind_str: String = row.get("kind")?;
    let unread_count: i64 = row.get("unread_count")?;
    let is_running: i64 = row.get("is_running")?;

    Ok(Thread {
        id: row.get("id")?,
        title: row.get("title")?,
        kind: parse_thread_kind(&kind_str),
        agent_id: row.get("agent_id")?,
        channel_id: row.get("channel_id")?,
        cli_session_id: row.get("cli_session_id")?,
        parent_thread_id: row.get("parent_thread_id")?,
        unread_count: unread_count.max(0) as u32,
        is_running: is_running != 0,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn row_to_message(row: &Row<'_>) -> rusqlite::Result<Message> {
    let role_str: String = row.get("role")?;
    let backend_str: Option<String> = row.get("backend")?;
    let attachments_json: String = row.get("attachments_json")?;
    let tool_calls_json: String = row.get("tool_calls_json")?;
    let usage_json: Option<String> = row.get("usage_json")?;
    let is_error: i64 = row.get("is_error")?;

    let role = parse_message_role(&role_str).unwrap_or(MessageRole::System);
    let backend = backend_str.and_then(|s| BackendKind::from_str_lossy(&s));
    let attachments: Vec<MessageAttachment> =
        serde_json::from_str(&attachments_json).unwrap_or_default();
    let tool_calls: Vec<ToolCallInfo> = serde_json::from_str(&tool_calls_json).unwrap_or_default();
    let usage: Option<UsageInfo> = usage_json.and_then(|s| serde_json::from_str(&s).ok());

    Ok(Message {
        id: row.get("id")?,
        thread_id: row.get("thread_id")?,
        role,
        content: row.get("content")?,
        thinking: row.get("thinking")?,
        agent_id: row.get("agent_id")?,
        agent_name: row.get("agent_name")?,
        backend,
        attachments,
        tool_calls,
        usage,
        is_error: is_error != 0,
        created_at: row.get("created_at")?,
    })
}

fn row_to_activity(row: &Row<'_>) -> rusqlite::Result<ActivityLogEntry> {
    let kind_str: String = row.get("kind")?;
    let backend_str: Option<String> = row.get("backend")?;
    let detail_json: Option<String> = row.get("detail_json")?;
    let input_tokens: Option<i64> = row.get("input_tokens")?;
    let output_tokens: Option<i64> = row.get("output_tokens")?;

    let kind = parse_activity_kind(&kind_str).unwrap_or(ActivityKind::System);
    let backend = backend_str.and_then(|s| BackendKind::from_str_lossy(&s));
    let detail = detail_json.and_then(|s| serde_json::from_str(&s).ok());

    Ok(ActivityLogEntry {
        id: row.get("id")?,
        timestamp: row.get("timestamp")?,
        kind,
        agent_id: row.get("agent_id")?,
        agent_name: row.get("agent_name")?,
        thread_id: row.get("thread_id")?,
        backend,
        summary: row.get("summary")?,
        detail,
        input_tokens: input_tokens.map(|v| v.max(0) as u64),
        output_tokens: output_tokens.map(|v| v.max(0) as u64),
        cost_usd: row.get("cost_usd")?,
    })
}

impl Database {
    // ========================================================================
    // Agents CRUD
    // ========================================================================

    pub fn create_agent(&self, input: CreateAgentInput) -> DbResult<Agent> {
        let conn = self.lock_conn()?;
        let id = Uuid::new_v4().to_string();
        let now = now_rfc3339();
        let memory_file_path = input
            .backend
            .resolve_memory_path(&input.workspace_path)
            .to_string_lossy()
            .to_string();
        let tool_config_json = serde_json::to_string(&input.tool_config)?;

        let agent = Agent {
            id: id.clone(),
            name: input.name,
            avatar: input.avatar,
            role_prompt: input.role_prompt,
            backend: input.backend,
            model: input.model,
            workspace_path: input.workspace_path,
            memory_file_path,
            tool_config: input.tool_config,
            auto_approve_readonly: input.auto_approve_readonly,
            autonomous_mode: input.autonomous_mode,
            status: AgentStatus::Idle,
            rate_limit_reset_at: None,
            created_at: now.clone(),
            updated_at: now,
        };

        conn.execute(
            "INSERT INTO agents (
                id, name, avatar, role_prompt, backend, model,
                workspace_path, memory_file_path, tool_config_json,
                auto_approve_readonly, autonomous_mode, status,
                rate_limit_reset_at, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                agent.id,
                agent.name,
                agent.avatar,
                agent.role_prompt,
                agent.backend.as_str(),
                agent.model,
                agent.workspace_path,
                agent.memory_file_path,
                tool_config_json,
                if agent.auto_approve_readonly { 1 } else { 0 },
                if agent.autonomous_mode { 1 } else { 0 },
                agent.status.as_str(),
                agent.rate_limit_reset_at,
                agent.created_at,
                agent.updated_at,
            ],
        )?;

        Ok(agent)
    }

    pub fn list_agents(&self) -> DbResult<Vec<Agent>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, avatar, role_prompt, backend, model,
                    workspace_path, memory_file_path, tool_config_json,
                    auto_approve_readonly, autonomous_mode, status,
                    rate_limit_reset_at, created_at, updated_at
             FROM agents
             ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([], row_to_agent)?;
        let mut agents = Vec::new();
        for row in rows {
            agents.push(row?);
        }
        Ok(agents)
    }

    pub fn get_agent(&self, agent_id: &str) -> DbResult<Agent> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, avatar, role_prompt, backend, model,
                    workspace_path, memory_file_path, tool_config_json,
                    auto_approve_readonly, autonomous_mode, status,
                    rate_limit_reset_at, created_at, updated_at
             FROM agents
             WHERE id = ?1",
            [agent_id],
            row_to_agent,
        )
        .optional()?
        .ok_or_else(|| DbError::NotFound {
            entity: "agent",
            id: agent_id.to_string(),
        })
    }

    pub fn update_agent(&self, input: UpdateAgentInput) -> DbResult<Agent> {
        let existing = self.get_agent(&input.id)?;
        let updated_backend = input.backend.unwrap_or(existing.backend);
        let updated_workspace = input.workspace_path.unwrap_or(existing.workspace_path);
        let updated_memory_path = updated_backend
            .resolve_memory_path(&updated_workspace)
            .to_string_lossy()
            .to_string();

        let updated = Agent {
            id: existing.id,
            name: input.name.unwrap_or(existing.name),
            avatar: input.avatar.unwrap_or(existing.avatar),
            role_prompt: input.role_prompt.unwrap_or(existing.role_prompt),
            backend: updated_backend,
            model: input.model.unwrap_or(existing.model),
            workspace_path: updated_workspace,
            memory_file_path: updated_memory_path,
            tool_config: input.tool_config.unwrap_or(existing.tool_config),
            auto_approve_readonly: input
                .auto_approve_readonly
                .unwrap_or(existing.auto_approve_readonly),
            autonomous_mode: input.autonomous_mode.unwrap_or(existing.autonomous_mode),
            status: existing.status,
            rate_limit_reset_at: existing.rate_limit_reset_at,
            created_at: existing.created_at,
            updated_at: now_rfc3339(),
        };

        let tool_config_json = serde_json::to_string(&updated.tool_config)?;
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE agents SET
                name = ?1,
                avatar = ?2,
                role_prompt = ?3,
                backend = ?4,
                model = ?5,
                workspace_path = ?6,
                memory_file_path = ?7,
                tool_config_json = ?8,
                auto_approve_readonly = ?9,
                autonomous_mode = ?10,
                updated_at = ?11
             WHERE id = ?12",
            params![
                updated.name,
                updated.avatar,
                updated.role_prompt,
                updated.backend.as_str(),
                updated.model,
                updated.workspace_path,
                updated.memory_file_path,
                tool_config_json,
                if updated.auto_approve_readonly { 1 } else { 0 },
                if updated.autonomous_mode { 1 } else { 0 },
                updated.updated_at,
                updated.id,
            ],
        )?;

        Ok(updated)
    }

    pub fn update_agent_status(
        &self,
        agent_id: &str,
        status: AgentStatus,
        rate_limit_reset_at: Option<String>,
    ) -> DbResult<Agent> {
        let now = now_rfc3339();
        {
            let conn = self.lock_conn()?;
            let affected = conn.execute(
                "UPDATE agents
                 SET status = ?1, rate_limit_reset_at = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![status.as_str(), rate_limit_reset_at, now, agent_id],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    entity: "agent",
                    id: agent_id.to_string(),
                });
            }
        }
        self.get_agent(agent_id)
    }

    /// Per-agent totals from the Activity Log since `since_rfc3339` (UTC, RFC 3339).
    pub fn agent_usage_since(
        &self,
        since_rfc3339: &str,
    ) -> DbResult<Vec<crate::orchestration::summary::AgentUsageRow>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT a.agent_id,
                    COALESCE(MAX(ag.name), MAX(a.agent_name), a.agent_id),
                    MAX(a.backend),
                    MAX(ag.status),
                    SUM(CASE WHEN a.kind = 'prompt' THEN 1 ELSE 0 END),
                    COALESCE(SUM(a.input_tokens), 0),
                    COALESCE(SUM(a.output_tokens), 0),
                    COALESCE(SUM(CASE WHEN a.kind = 'response'
                        THEN CAST(json_extract(a.detail_json, '$.cacheReadTokens') AS INTEGER) END), 0),
                    COALESCE(SUM(a.cost_usd), 0.0),
                    COALESCE(SUM(CASE WHEN a.kind = 'response'
                        THEN CAST(json_extract(a.detail_json, '$.durationMs') AS INTEGER) END), 0),
                    SUM(CASE WHEN a.kind = 'error' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN a.kind = 'rate_limit' THEN 1 ELSE 0 END),
                    MAX(a.timestamp)
             FROM activity_log a
             LEFT JOIN agents ag ON ag.id = a.agent_id
             WHERE a.agent_id IS NOT NULL AND a.timestamp >= ?1
             GROUP BY a.agent_id
             ORDER BY MAX(a.timestamp) DESC",
        )?;
        let rows = stmt.query_map([since_rfc3339], |r| {
            Ok(crate::orchestration::summary::AgentUsageRow {
                agent_id: r.get(0)?,
                agent_name: r.get(1)?,
                backend: r.get(2)?,
                status: r.get(3)?,
                paused: false,
                turns: r.get::<_, i64>(4)?.max(0) as u64,
                input_tokens: r.get::<_, i64>(5)?.max(0) as u64,
                output_tokens: r.get::<_, i64>(6)?.max(0) as u64,
                cache_read_tokens: r.get::<_, i64>(7)?.max(0) as u64,
                cost_usd: r.get(8)?,
                busy_ms: r.get::<_, i64>(9)?.max(0) as u64,
                errors: r.get::<_, i64>(10)?.max(0) as u64,
                rate_limits: r.get::<_, i64>(11)?.max(0) as u64,
                last_activity: r.get(12)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Resets stale non-idle agent statuses (`running`, `waiting_approval`, `rate_limited`)
    /// left over from an unclean shutdown or expired session back to `idle` and clears
    /// `rate_limit_reset_at`. Returns the number of affected rows.
    pub fn reset_stale_agent_statuses(&self) -> DbResult<usize> {
        let conn = self.lock_conn()?;
        let now = now_rfc3339();
        let affected = conn.execute(
            "UPDATE agents
             SET status = 'idle', rate_limit_reset_at = NULL, updated_at = ?1
             WHERE status IN ('running', 'waiting_approval', 'rate_limited')",
            params![now],
        )?;
        Ok(affected)
    }

    pub fn delete_agent(&self, agent_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM agents WHERE id = ?1", [agent_id])?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "agent",
                id: agent_id.to_string(),
            });
        }
        Ok(())
    }

    // ========================================================================
    // Threads CRUD & Fork
    // ========================================================================

    pub fn create_thread(&self, input: CreateThreadInput) -> DbResult<Thread> {
        // Ensure agent exists before inserting thread.
        let _ = self.get_agent(&input.agent_id)?;

        let id = Uuid::new_v4().to_string();
        let now = now_rfc3339();
        let title = input
            .title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "New Thread".to_string());

        let thread = Thread {
            id,
            title,
            kind: ThreadKind::Direct,
            agent_id: Some(input.agent_id),
            channel_id: None,
            cli_session_id: None,
            parent_thread_id: None,
            unread_count: 0,
            is_running: false,
            created_at: now.clone(),
            updated_at: now,
        };

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO threads (
                id, title, kind, agent_id, channel_id, cli_session_id,
                parent_thread_id, unread_count, is_running, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                thread.id,
                thread.title,
                thread_kind_to_str(thread.kind),
                thread.agent_id,
                thread.channel_id,
                thread.cli_session_id,
                thread.parent_thread_id,
                thread.unread_count as i64,
                if thread.is_running { 1 } else { 0 },
                thread.created_at,
                thread.updated_at,
            ],
        )?;

        Ok(thread)
    }

    pub fn list_threads(&self, agent_id: Option<&str>) -> DbResult<Vec<Thread>> {
        let conn = self.lock_conn()?;
        let mut threads = Vec::new();
        if let Some(aid) = agent_id {
            let mut stmt = conn.prepare(
                "SELECT id, title, kind, agent_id, channel_id, cli_session_id,
                        parent_thread_id, unread_count, is_running, created_at, updated_at
                 FROM threads
                 WHERE agent_id = ?1
                 ORDER BY updated_at DESC, rowid DESC",
            )?;
            let rows = stmt.query_map([aid], row_to_thread)?;
            for row in rows {
                threads.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, title, kind, agent_id, channel_id, cli_session_id,
                        parent_thread_id, unread_count, is_running, created_at, updated_at
                 FROM threads
                 ORDER BY updated_at DESC, rowid DESC",
            )?;
            let rows = stmt.query_map([], row_to_thread)?;
            for row in rows {
                threads.push(row?);
            }
        }
        Ok(threads)
    }

    pub fn get_thread(&self, thread_id: &str) -> DbResult<Thread> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, title, kind, agent_id, channel_id, cli_session_id,
                    parent_thread_id, unread_count, is_running, created_at, updated_at
             FROM threads
             WHERE id = ?1",
            [thread_id],
            row_to_thread,
        )
        .optional()?
        .ok_or_else(|| DbError::NotFound {
            entity: "thread",
            id: thread_id.to_string(),
        })
    }

    pub fn update_thread_session_id(
        &self,
        thread_id: &str,
        cli_session_id: Option<&str>,
    ) -> DbResult<Thread> {
        let now = now_rfc3339();
        {
            let conn = self.lock_conn()?;
            let affected = conn.execute(
                "UPDATE threads
                 SET cli_session_id = ?1, updated_at = ?2
                 WHERE id = ?3",
                params![cli_session_id, now, thread_id],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    entity: "thread",
                    id: thread_id.to_string(),
                });
            }
        }
        self.get_thread(thread_id)
    }

    /// Drops every stored CLI session of an agent (direct threads and channel sessions).
    /// Used when the agent moves to another backend: the old session ids mean nothing there.
    pub fn clear_agent_cli_sessions(&self, agent_id: &str) -> DbResult<usize> {
        let now = now_rfc3339();
        let conn = self.lock_conn()?;
        let threads = conn.execute(
            "UPDATE threads SET cli_session_id = NULL, updated_at = ?1
             WHERE agent_id = ?2 AND cli_session_id IS NOT NULL",
            params![now, agent_id],
        )?;
        let channels = conn.execute(
            "UPDATE channel_agent_sessions SET cli_session_id = NULL, updated_at = ?1
             WHERE agent_id = ?2 AND cli_session_id IS NOT NULL",
            params![now, agent_id],
        )?;
        Ok(threads + channels)
    }

    pub fn update_thread_title(&self, thread_id: &str, title: &str) -> DbResult<Thread> {
        let now = now_rfc3339();
        {
            let conn = self.lock_conn()?;
            let affected = conn.execute(
                "UPDATE threads
                 SET title = ?1, updated_at = ?2
                 WHERE id = ?3",
                params![title, now, thread_id],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    entity: "thread",
                    id: thread_id.to_string(),
                });
            }
        }
        self.get_thread(thread_id)
    }

    pub fn update_thread_running(&self, thread_id: &str, is_running: bool) -> DbResult<()> {
        let now = now_rfc3339();
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE threads
             SET is_running = ?1, updated_at = ?2
             WHERE id = ?3",
            params![if is_running { 1 } else { 0 }, now, thread_id],
        )?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "thread",
                id: thread_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn increment_thread_unread(&self, thread_id: &str) -> DbResult<u32> {
        let now = now_rfc3339();
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE threads
             SET unread_count = unread_count + 1, updated_at = ?1
             WHERE id = ?2",
            params![now, thread_id],
        )?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "thread",
                id: thread_id.to_string(),
            });
        }
        let count: i64 = conn.query_row(
            "SELECT unread_count FROM threads WHERE id = ?1",
            [thread_id],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u32)
    }

    pub fn mark_thread_read(&self, thread_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE threads SET unread_count = 0 WHERE id = ?1",
            [thread_id],
        )?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "thread",
                id: thread_id.to_string(),
            });
        }
        Ok(())
    }

    /// Forks an existing thread and clones its full message history into a new thread atomically.
    ///
    /// Pass `forked_cli_session_id` if the backend already produced a forked session ID;
    /// otherwise pass `None` and update later via `update_thread_session_id`.
    pub fn fork_thread(
        &self,
        source_thread_id: &str,
        title: Option<String>,
        forked_cli_session_id: Option<String>,
    ) -> DbResult<Thread> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let source: Thread = tx
            .query_row(
                "SELECT id, title, kind, agent_id, channel_id, cli_session_id,
                        parent_thread_id, unread_count, is_running, created_at, updated_at
                 FROM threads
                 WHERE id = ?1",
                [source_thread_id],
                row_to_thread,
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound {
                entity: "thread",
                id: source_thread_id.to_string(),
            })?;

        let new_thread_id = Uuid::new_v4().to_string();
        let now = now_rfc3339();
        let new_title = title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("{} (Fork)", source.title));

        let forked = Thread {
            id: new_thread_id.clone(),
            title: new_title,
            kind: source.kind,
            agent_id: source.agent_id.clone(),
            channel_id: source.channel_id.clone(),
            cli_session_id: forked_cli_session_id,
            parent_thread_id: Some(source.id.clone()),
            unread_count: 0,
            is_running: false,
            created_at: now.clone(),
            updated_at: now,
        };

        tx.execute(
            "INSERT INTO threads (
                id, title, kind, agent_id, channel_id, cli_session_id,
                parent_thread_id, unread_count, is_running, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                forked.id,
                forked.title,
                thread_kind_to_str(forked.kind),
                forked.agent_id,
                forked.channel_id,
                forked.cli_session_id,
                forked.parent_thread_id,
                0i64,
                0i64,
                forked.created_at,
                forked.updated_at,
            ],
        )?;

        let source_messages: Vec<Message> = {
            let mut stmt = tx.prepare(
                "SELECT id, thread_id, role, content, thinking, agent_id, agent_name,
                        backend, attachments_json, tool_calls_json, usage_json,
                        is_error, created_at
                 FROM messages
                 WHERE thread_id = ?1
                 ORDER BY rowid ASC",
            )?;
            let rows = stmt.query_map([source_thread_id], row_to_message)?;
            let mut msgs = Vec::new();
            for row in rows {
                msgs.push(row?);
            }
            msgs
        };

        for msg in source_messages {
            let cloned_id = Uuid::new_v4().to_string();
            let attachments_json = serde_json::to_string(&msg.attachments)?;
            // Tool inputs/results can carry tokens typed on a command line: mask before storing.
            let tool_calls_json = crate::compliance::redact_json(&serde_json::to_value(&msg.tool_calls)?).to_string();
            let usage_json = msg
                .usage
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;

            tx.execute(
                "INSERT INTO messages (
                    id, thread_id, role, content, thinking, agent_id, agent_name,
                    backend, attachments_json, tool_calls_json, usage_json,
                    is_error, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    cloned_id,
                    new_thread_id,
                    message_role_to_str(msg.role),
                    msg.content,
                    msg.thinking,
                    msg.agent_id,
                    msg.agent_name,
                    msg.backend.map(|b| b.as_str()),
                    attachments_json,
                    tool_calls_json,
                    usage_json,
                    if msg.is_error { 1 } else { 0 },
                    msg.created_at,
                ],
            )?;
        }

        tx.commit()?;
        Ok(forked)
    }

    pub fn delete_thread(&self, thread_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM threads WHERE id = ?1", [thread_id])?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "thread",
                id: thread_id.to_string(),
            });
        }
        Ok(())
    }

    // ========================================================================
    // Messages CRUD
    // ========================================================================

    pub fn insert_message(&self, message: &Message) -> DbResult<Message> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id = ?1)",
            [&message.thread_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(DbError::NotFound {
                entity: "thread",
                id: message.thread_id.clone(),
            });
        }

        let mut saved = message.clone();
        if saved.id.trim().is_empty() {
            saved.id = Uuid::new_v4().to_string();
        }
        if saved.created_at.trim().is_empty() {
            saved.created_at = now_rfc3339();
        }

        let attachments_json = serde_json::to_string(&saved.attachments)?;
        // Tool inputs/results can carry tokens typed on a command line: mask before storing.
        let tool_calls_json = crate::compliance::redact_json(&serde_json::to_value(&saved.tool_calls)?).to_string();
        let usage_json = saved
            .usage
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        tx.execute(
            "INSERT INTO messages (
                id, thread_id, role, content, thinking, agent_id, agent_name,
                backend, attachments_json, tool_calls_json, usage_json,
                is_error, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                saved.id,
                saved.thread_id,
                message_role_to_str(saved.role),
                saved.content,
                saved.thinking,
                saved.agent_id,
                saved.agent_name,
                saved.backend.map(|b| b.as_str()),
                attachments_json,
                tool_calls_json,
                usage_json,
                if saved.is_error { 1 } else { 0 },
                saved.created_at,
            ],
        )?;

        tx.execute(
            "UPDATE threads SET updated_at = ?1 WHERE id = ?2",
            params![now_rfc3339(), saved.thread_id],
        )?;

        tx.commit()?;
        Ok(saved)
    }

    pub fn list_messages_by_thread(&self, thread_id: &str) -> DbResult<Vec<Message>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, role, content, thinking, agent_id, agent_name,
                    backend, attachments_json, tool_calls_json, usage_json,
                    is_error, created_at
             FROM messages
             WHERE thread_id = ?1
             ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map([thread_id], row_to_message)?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(row?);
        }
        Ok(messages)
    }

    /// One page of a thread, oldest first: the newest `limit` messages, or the `limit` messages
    /// right before `before_id`. Lets the UI open a long channel without loading its whole history.
    pub fn list_messages_page(
        &self,
        thread_id: &str,
        limit: u32,
        before_id: Option<&str>,
    ) -> DbResult<Vec<Message>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, role, content, thinking, agent_id, agent_name,
                    backend, attachments_json, tool_calls_json, usage_json,
                    is_error, created_at
             FROM messages
             WHERE thread_id = ?1
               AND (?2 IS NULL OR rowid < (SELECT rowid FROM messages WHERE id = ?2))
             ORDER BY rowid DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![thread_id, before_id, limit], row_to_message)?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(row?);
        }
        messages.reverse();
        Ok(messages)
    }

    pub fn get_message(&self, message_id: &str) -> DbResult<Message> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, thread_id, role, content, thinking, agent_id, agent_name,
                    backend, attachments_json, tool_calls_json, usage_json,
                    is_error, created_at
             FROM messages
             WHERE id = ?1",
            [message_id],
            row_to_message,
        )
        .optional()?
        .ok_or_else(|| DbError::NotFound {
            entity: "message",
            id: message_id.to_string(),
        })
    }

    /// Deletes all messages in `thread_id` that were inserted strictly after `after_message_id`.
    /// Intended for retrying the last user turn cleanly without duplicating earlier responses.
    pub fn delete_messages_after(
        &self,
        thread_id: &str,
        after_message_id: &str,
    ) -> DbResult<usize> {
        let conn = self.lock_conn()?;
        let pivot_rowid: Option<i64> = conn
            .query_row(
                "SELECT rowid FROM messages WHERE id = ?1 AND thread_id = ?2",
                params![after_message_id, thread_id],
                |row| row.get(0),
            )
            .optional()?;

        let pivot_rowid = pivot_rowid.ok_or_else(|| DbError::NotFound {
            entity: "message",
            id: after_message_id.to_string(),
        })?;

        let deleted = conn.execute(
            "DELETE FROM messages WHERE thread_id = ?1 AND rowid > ?2",
            params![thread_id, pivot_rowid],
        )?;

        conn.execute(
            "UPDATE threads SET updated_at = ?1 WHERE id = ?2",
            params![now_rfc3339(), thread_id],
        )?;

        Ok(deleted)
    }

    pub fn delete_message(&self, message_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM messages WHERE id = ?1", [message_id])?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "message",
                id: message_id.to_string(),
            });
        }
        Ok(())
    }

    // ========================================================================
    // Activity Log
    // ========================================================================

    pub fn insert_activity(&self, entry: &ActivityLogEntry) -> DbResult<ActivityLogEntry> {
        let conn = self.lock_conn()?;
        let mut saved = entry.clone();
        if saved.id.trim().is_empty() {
            saved.id = Uuid::new_v4().to_string();
        }
        if saved.timestamp.trim().is_empty() {
            saved.timestamp = now_rfc3339();
        }
        // Never persist tokens/keys that agents put on command lines or in MCP arguments.
        saved.summary = crate::compliance::redact_secrets(&saved.summary);
        saved.detail = saved.detail.as_ref().map(crate::compliance::redact_json);

        let detail_json = saved
            .detail
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        conn.execute(
            "INSERT INTO activity_log (
                id, timestamp, kind, agent_id, agent_name, thread_id,
                backend, summary, detail_json, input_tokens, output_tokens, cost_usd
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                saved.id,
                saved.timestamp,
                saved.kind.as_str(),
                saved.agent_id,
                saved.agent_name,
                saved.thread_id,
                saved.backend.map(|b| b.as_str()),
                saved.summary,
                detail_json,
                saved.input_tokens.map(|v| v as i64),
                saved.output_tokens.map(|v| v as i64),
                saved.cost_usd,
            ],
        )?;

        Ok(saved)
    }

    pub fn query_activity_log(&self, filter: &ActivityFilter) -> DbResult<Vec<ActivityLogEntry>> {
        let conn = self.lock_conn()?;

        let mut sql = String::from(
            "SELECT id, timestamp, kind, agent_id, agent_name, thread_id,
                    backend, summary, detail_json, input_tokens, output_tokens, cost_usd
             FROM activity_log
             WHERE 1 = 1",
        );
        let mut bind_values: Vec<SqlValue> = Vec::new();

        if let Some(ref agent_id) = filter.agent_id {
            sql.push_str(" AND agent_id = ?");
            bind_values.push(SqlValue::Text(agent_id.clone()));
        }
        if let Some(ref thread_id) = filter.thread_id {
            sql.push_str(" AND thread_id = ?");
            bind_values.push(SqlValue::Text(thread_id.clone()));
        }
        if let Some(backend) = filter.backend {
            sql.push_str(" AND backend = ?");
            bind_values.push(SqlValue::Text(backend.as_str().to_string()));
        }
        if let Some(kind) = filter.kind {
            sql.push_str(" AND kind = ?");
            bind_values.push(SqlValue::Text(kind.as_str().to_string()));
        }
        if let Some(ref search) = filter.search {
            let trimmed = search.trim();
            if !trimmed.is_empty() {
                let pattern = format!("%{}%", trimmed.to_lowercase());
                sql.push_str(
                    " AND (LOWER(summary) LIKE ? OR LOWER(COALESCE(agent_name, '')) LIKE ? OR LOWER(COALESCE(detail_json, '')) LIKE ?)",
                );
                bind_values.push(SqlValue::Text(pattern.clone()));
                bind_values.push(SqlValue::Text(pattern.clone()));
                bind_values.push(SqlValue::Text(pattern));
            }
        }

        sql.push_str(" ORDER BY timestamp DESC, rowid DESC");

        match (filter.limit, filter.offset) {
            (Some(limit), Some(offset)) => {
                sql.push_str(" LIMIT ? OFFSET ?");
                bind_values.push(SqlValue::Integer(limit as i64));
                bind_values.push(SqlValue::Integer(offset as i64));
            }
            (Some(limit), None) => {
                sql.push_str(" LIMIT ?");
                bind_values.push(SqlValue::Integer(limit as i64));
            }
            (None, Some(offset)) => {
                sql.push_str(" LIMIT -1 OFFSET ?");
                bind_values.push(SqlValue::Integer(offset as i64));
            }
            (None, None) => {}
        }

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind_values), row_to_activity)?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(entries)
    }

    pub fn export_activity_log_json(&self, filter: &ActivityFilter) -> DbResult<String> {
        let entries = self.query_activity_log(filter)?;
        let json = serde_json::to_string_pretty(&entries)?;
        Ok(json)
    }

    // ========================================================================
    // Settings
    // ========================================================================

    pub fn get_settings(&self) -> DbResult<AppSettings> {
        let conn = self.lock_conn()?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [APP_SETTINGS_KEY],
                |row| row.get(0),
            )
            .optional()?;

        match raw {
            Some(json) => {
                let settings: AppSettings = serde_json::from_str(&json)?;
                Ok(settings)
            }
            None => Ok(AppSettings::default()),
        }
    }

    pub fn update_settings(&self, settings: &AppSettings) -> DbResult<AppSettings> {
        let mut sanitized = settings.clone();
        sanitized.concurrency_cap = sanitized.concurrency_cap.clamp(1, 10);
        sanitized.daily_schedule_cap = sanitized.daily_schedule_cap.clamp(1, 20);
        sanitized.max_delegation_depth = sanitized.max_delegation_depth.clamp(1, 10);
        sanitized.stream_idle_timeout_secs = sanitized.stream_idle_timeout_secs.clamp(60, 3600);

        let json = serde_json::to_string(&sanitized)?;
        let now = now_rfc3339();

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO settings (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                 value = excluded.value,
                 updated_at = excluded.updated_at",
            params![APP_SETTINGS_KEY, json, now],
        )?;

        Ok(sanitized)
    }

    pub fn get_setting_raw(&self, key: &str) -> DbResult<Option<String>> {
        let conn = self.lock_conn()?;
        let raw = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw)
    }

    pub fn set_setting_raw(&self, key: &str, value: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO settings (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                 value = excluded.value,
                 updated_at = excluded.updated_at",
            params![key, value, now_rfc3339()],
        )?;
        Ok(())
    }

    // ========================================================================
    // Shared Channels & Per-(Channel, Agent) Delta Sessions (Milestone 2)
    // ========================================================================

    /// Creates a new Shared Channel and atomically creates its canonical `Thread`
    /// (`kind = ThreadKind::Channel`, `channel_id = Some(channel.id)`).
    pub fn create_channel(&self, input: CreateChannelInput) -> DbResult<Channel> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(DbError::InvalidData(
                "Channel name cannot be empty".to_string(),
            ));
        }

        let agent_ids = dedup_strings(input.agent_ids);
        let id = Uuid::new_v4().to_string();
        let thread_id = Uuid::new_v4().to_string();
        let now = now_rfc3339();
        let agent_ids_json = serde_json::to_string(&agent_ids)?;

        let channel = Channel {
            id: id.clone(),
            name: name.clone(),
            description: input.description.trim().to_string(),
            agent_ids,
            require_handoff_approval: input.require_handoff_approval,
            created_at: now.clone(),
            updated_at: now.clone(),
        };

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO channels (
                id, name, description, agent_ids_json, require_handoff_approval,
                created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                channel.id,
                channel.name,
                channel.description,
                agent_ids_json,
                if channel.require_handoff_approval { 1 } else { 0 },
                channel.created_at,
                channel.updated_at,
            ],
        )?;

        tx.execute(
            "INSERT INTO threads (
                id, title, kind, agent_id, channel_id, cli_session_id,
                parent_thread_id, unread_count, is_running, created_at, updated_at
            ) VALUES (?1, ?2, ?3, NULL, ?4, NULL, NULL, 0, 0, ?5, ?6)",
            params![
                thread_id,
                channel.name,
                thread_kind_to_str(ThreadKind::Channel),
                channel.id,
                now,
                now,
            ],
        )?;

        tx.commit()?;
        Ok(channel)
    }

    pub fn list_channels(&self) -> DbResult<Vec<Channel>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, description, agent_ids_json, require_handoff_approval,
                    created_at, updated_at
             FROM channels
             ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([], row_to_channel)?;
        let mut channels = Vec::new();
        for row in rows {
            channels.push(row?);
        }
        Ok(channels)
    }

    pub fn get_channel(&self, channel_id: &str) -> DbResult<Channel> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, description, agent_ids_json, require_handoff_approval,
                    created_at, updated_at
             FROM channels
             WHERE id = ?1",
            [channel_id],
            row_to_channel,
        )
        .optional()?
        .ok_or_else(|| DbError::NotFound {
            entity: "channel",
            id: channel_id.to_string(),
        })
    }

    pub fn update_channel(&self, input: UpdateChannelInput) -> DbResult<Channel> {
        let existing = self.get_channel(&input.id)?;
        let updated_name = match input.name {
            Some(n) => {
                let trimmed = n.trim().to_string();
                if trimmed.is_empty() {
                    return Err(DbError::InvalidData(
                        "Channel name cannot be empty".to_string(),
                    ));
                }
                trimmed
            }
            None => existing.name.clone(),
        };

        let updated = Channel {
            id: existing.id,
            name: updated_name,
            description: input
                .description
                .map(|d| d.trim().to_string())
                .unwrap_or(existing.description),
            agent_ids: input
                .agent_ids
                .map(dedup_strings)
                .unwrap_or(existing.agent_ids),
            require_handoff_approval: input
                .require_handoff_approval
                .unwrap_or(existing.require_handoff_approval),
            created_at: existing.created_at,
            updated_at: now_rfc3339(),
        };

        let agent_ids_json = serde_json::to_string(&updated.agent_ids)?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "UPDATE channels SET
                name = ?1,
                description = ?2,
                agent_ids_json = ?3,
                require_handoff_approval = ?4,
                updated_at = ?5
             WHERE id = ?6",
            params![
                updated.name,
                updated.description,
                agent_ids_json,
                if updated.require_handoff_approval { 1 } else { 0 },
                updated.updated_at,
                updated.id,
            ],
        )?;

        tx.execute(
            "UPDATE threads SET title = ?1, updated_at = ?2
             WHERE channel_id = ?3 AND kind = 'channel'",
            params![updated.name, updated.updated_at, updated.id],
        )?;

        tx.commit()?;
        Ok(updated)
    }

    /// Deletes a channel and cascades cleanly to its canonical thread, messages,
    /// and per-`(channel, agent)` sessions via SQLite `ON DELETE CASCADE`.
    pub fn delete_channel(&self, channel_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM channels WHERE id = ?1", [channel_id])?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "channel",
                id: channel_id.to_string(),
            });
        }
        Ok(())
    }

    /// Returns the canonical `Thread` (`kind = ThreadKind::Channel`) for `channel_id`,
    /// creating it atomically if missing.
    pub fn get_or_create_channel_thread(&self, channel_id: &str) -> DbResult<Thread> {
        let channel = self.get_channel(channel_id)?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        if let Some(existing) = tx
            .query_row(
                "SELECT id, title, kind, agent_id, channel_id, cli_session_id,
                        parent_thread_id, unread_count, is_running, created_at, updated_at
                 FROM threads
                 WHERE channel_id = ?1 AND kind = 'channel'
                 ORDER BY rowid ASC
                 LIMIT 1",
                [channel_id],
                row_to_thread,
            )
            .optional()?
        {
            tx.commit()?;
            return Ok(existing);
        }

        let now = now_rfc3339();
        let thread = Thread {
            id: Uuid::new_v4().to_string(),
            title: channel.name,
            kind: ThreadKind::Channel,
            agent_id: None,
            channel_id: Some(channel_id.to_string()),
            cli_session_id: None,
            parent_thread_id: None,
            unread_count: 0,
            is_running: false,
            created_at: now.clone(),
            updated_at: now,
        };

        tx.execute(
            "INSERT INTO threads (
                id, title, kind, agent_id, channel_id, cli_session_id,
                parent_thread_id, unread_count, is_running, created_at, updated_at
            ) VALUES (?1, ?2, ?3, NULL, ?4, NULL, NULL, 0, 0, ?5, ?6)",
            params![
                thread.id,
                thread.title,
                thread_kind_to_str(thread.kind),
                thread.channel_id,
                thread.created_at,
                thread.updated_at,
            ],
        )?;

        tx.commit()?;
        Ok(thread)
    }

    pub fn get_channel_agent_session(
        &self,
        channel_id: &str,
        agent_id: &str,
    ) -> DbResult<Option<ChannelAgentSession>> {
        let conn = self.lock_conn()?;
        let session = conn
            .query_row(
                "SELECT channel_id, agent_id, cli_session_id, last_seen_message_id, updated_at
                 FROM channel_agent_sessions
                 WHERE channel_id = ?1 AND agent_id = ?2",
                params![channel_id, agent_id],
                row_to_channel_agent_session,
            )
            .optional()?;
        Ok(session)
    }

    pub fn upsert_channel_agent_session(
        &self,
        channel_id: &str,
        agent_id: &str,
        cli_session_id: Option<&str>,
        last_seen_message_id: Option<&str>,
    ) -> DbResult<ChannelAgentSession> {
        let now = now_rfc3339();
        let session = ChannelAgentSession {
            channel_id: channel_id.to_string(),
            agent_id: agent_id.to_string(),
            cli_session_id: cli_session_id.map(|s| s.to_string()),
            last_seen_message_id: last_seen_message_id.map(|s| s.to_string()),
            updated_at: now,
        };

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO channel_agent_sessions (
                channel_id, agent_id, cli_session_id, last_seen_message_id, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(channel_id, agent_id) DO UPDATE SET
                cli_session_id = excluded.cli_session_id,
                last_seen_message_id = excluded.last_seen_message_id,
                updated_at = excluded.updated_at",
            params![
                session.channel_id,
                session.agent_id,
                session.cli_session_id,
                session.last_seen_message_id,
                session.updated_at,
            ],
        )?;

        Ok(session)
    }

    /// Returns messages in `thread_id` strictly after `after_message_id` in chronological order,
    /// or all messages in `thread_id` if `after_message_id` is `None` or not found in that thread.
    pub fn list_channel_messages_since(
        &self,
        thread_id: &str,
        after_message_id: Option<&str>,
    ) -> DbResult<Vec<Message>> {
        let conn = self.lock_conn()?;

        let pivot_rowid: Option<i64> = match after_message_id {
            Some(mid) => conn
                .query_row(
                    "SELECT rowid FROM messages WHERE id = ?1 AND thread_id = ?2",
                    params![mid, thread_id],
                    |row| row.get(0),
                )
                .optional()?,
            None => None,
        };

        let mut messages = Vec::new();
        if let Some(pivot) = pivot_rowid {
            let mut stmt = conn.prepare(
                "SELECT id, thread_id, role, content, thinking, agent_id, agent_name,
                        backend, attachments_json, tool_calls_json, usage_json,
                        is_error, created_at
                 FROM messages
                 WHERE thread_id = ?1 AND rowid > ?2
                 ORDER BY rowid ASC",
            )?;
            let rows = stmt.query_map(params![thread_id, pivot], row_to_message)?;
            for row in rows {
                messages.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, thread_id, role, content, thinking, agent_id, agent_name,
                        backend, attachments_json, tool_calls_json, usage_json,
                        is_error, created_at
                 FROM messages
                 WHERE thread_id = ?1
                 ORDER BY rowid ASC",
            )?;
            let rows = stmt.query_map([thread_id], row_to_message)?;
            for row in rows {
                messages.push(row?);
            }
        }

        Ok(messages)
    }

    // ========================================================================
    // Scheduled Tasks CRUD (Milestone 3)
    // ========================================================================

    pub fn list_schedules(&self) -> DbResult<Vec<Schedule>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, agent_id, thread_id, prompt, cron_expr, enabled,
                    last_run_at, next_run_at, created_at, updated_at
             FROM schedules
             ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([], row_to_schedule)?;
        let mut schedules = Vec::new();
        for row in rows {
            schedules.push(row?);
        }
        Ok(schedules)
    }

    pub fn get_schedule(&self, schedule_id: &str) -> DbResult<Schedule> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, agent_id, thread_id, prompt, cron_expr, enabled,
                    last_run_at, next_run_at, created_at, updated_at
             FROM schedules
             WHERE id = ?1",
            [schedule_id],
            row_to_schedule,
        )
        .optional()?
        .ok_or_else(|| DbError::NotFound {
            entity: "schedule",
            id: schedule_id.to_string(),
        })
    }

    pub fn create_schedule(
        &self,
        input: CreateScheduleInput,
        next_run_at: Option<String>,
    ) -> DbResult<Schedule> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(DbError::InvalidData(
                "Schedule name cannot be empty".to_string(),
            ));
        }
        let prompt = input.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(DbError::InvalidData(
                "Schedule prompt cannot be empty".to_string(),
            ));
        }
        let cron_expr = input.cron_expr.trim().to_string();
        if cron_expr.is_empty() {
            return Err(DbError::InvalidData(
                "Schedule cron expression cannot be empty".to_string(),
            ));
        }

        // Ensure target agent exists before creating schedule
        let _ = self.get_agent(&input.agent_id)?;
        if let Some(ref tid) = input.thread_id {
            let _ = self.get_thread(tid)?;
        }

        let now = now_rfc3339();
        let schedule = Schedule {
            id: Uuid::new_v4().to_string(),
            name,
            agent_id: input.agent_id,
            thread_id: input.thread_id,
            prompt,
            cron_expr,
            enabled: input.enabled,
            last_run_at: None,
            next_run_at,
            created_at: now.clone(),
            updated_at: now,
        };

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO schedules (
                id, name, agent_id, thread_id, prompt, cron_expr, enabled,
                last_run_at, next_run_at, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                schedule.id,
                schedule.name,
                schedule.agent_id,
                schedule.thread_id,
                schedule.prompt,
                schedule.cron_expr,
                if schedule.enabled { 1 } else { 0 },
                schedule.last_run_at,
                schedule.next_run_at,
                schedule.created_at,
                schedule.updated_at,
            ],
        )?;

        Ok(schedule)
    }

    pub fn update_schedule(
        &self,
        input: UpdateScheduleInput,
        next_run_at: Option<Option<String>>,
    ) -> DbResult<Schedule> {
        let existing = self.get_schedule(&input.id)?;

        let name = match input.name {
            Some(n) => {
                let t = n.trim().to_string();
                if t.is_empty() {
                    return Err(DbError::InvalidData(
                        "Schedule name cannot be empty".to_string(),
                    ));
                }
                t
            }
            None => existing.name,
        };
        let prompt = match input.prompt {
            Some(p) => {
                let t = p.trim().to_string();
                if t.is_empty() {
                    return Err(DbError::InvalidData(
                        "Schedule prompt cannot be empty".to_string(),
                    ));
                }
                t
            }
            None => existing.prompt,
        };
        let cron_expr = match input.cron_expr {
            Some(c) => {
                let t = c.trim().to_string();
                if t.is_empty() {
                    return Err(DbError::InvalidData(
                        "Schedule cron expression cannot be empty".to_string(),
                    ));
                }
                t
            }
            None => existing.cron_expr,
        };

        let updated = Schedule {
            id: existing.id,
            name,
            agent_id: existing.agent_id,
            thread_id: existing.thread_id,
            prompt,
            cron_expr,
            enabled: input.enabled.unwrap_or(existing.enabled),
            last_run_at: existing.last_run_at,
            next_run_at: match next_run_at {
                Some(new_val) => new_val,
                None => existing.next_run_at,
            },
            created_at: existing.created_at,
            updated_at: now_rfc3339(),
        };

        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE schedules SET
                name = ?1,
                prompt = ?2,
                cron_expr = ?3,
                enabled = ?4,
                next_run_at = ?5,
                updated_at = ?6
             WHERE id = ?7",
            params![
                updated.name,
                updated.prompt,
                updated.cron_expr,
                if updated.enabled { 1 } else { 0 },
                updated.next_run_at,
                updated.updated_at,
                updated.id,
            ],
        )?;

        Ok(updated)
    }

    pub fn mark_schedule_ran(
        &self,
        schedule_id: &str,
        last_run_at: &str,
        next_run_at: Option<&str>,
        thread_id: Option<&str>,
    ) -> DbResult<Schedule> {
        let now = now_rfc3339();
        {
            let conn = self.lock_conn()?;
            let affected = conn.execute(
                "UPDATE schedules SET
                    last_run_at = ?1,
                    next_run_at = ?2,
                    thread_id = COALESCE(?3, thread_id),
                    updated_at = ?4
                 WHERE id = ?5",
                params![last_run_at, next_run_at, thread_id, now, schedule_id],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    entity: "schedule",
                    id: schedule_id.to_string(),
                });
            }
        }
        self.get_schedule(schedule_id)
    }

    pub fn delete_schedule(&self, schedule_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM schedules WHERE id = ?1", [schedule_id])?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "schedule",
                id: schedule_id.to_string(),
            });
        }
        Ok(())
    }

    // ========================================================================
    // Inbox CRUD (Milestone 3)
    // ========================================================================

    pub fn insert_inbox_item(&self, item: &InboxItem) -> DbResult<InboxItem> {
        let mut saved = item.clone();
        if saved.id.trim().is_empty() {
            saved.id = Uuid::new_v4().to_string();
        }
        if saved.created_at.trim().is_empty() {
            saved.created_at = now_rfc3339();
        }

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO inbox (
                id, kind, title, body, agent_id, thread_id, read, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                saved.id,
                saved.kind,
                saved.title,
                saved.body,
                saved.agent_id,
                saved.thread_id,
                if saved.read { 1 } else { 0 },
                saved.created_at,
            ],
        )?;

        Ok(saved)
    }

    pub fn list_inbox(&self, unread_only: bool) -> DbResult<Vec<InboxItem>> {
        let conn = self.lock_conn()?;
        let sql = if unread_only {
            "SELECT id, kind, title, body, agent_id, thread_id, read, created_at
             FROM inbox
             WHERE read = 0
             ORDER BY created_at DESC, rowid DESC"
        } else {
            "SELECT id, kind, title, body, agent_id, thread_id, read, created_at
             FROM inbox
             ORDER BY created_at DESC, rowid DESC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_inbox_item)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    pub fn mark_inbox_read(&self, item_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("UPDATE inbox SET read = 1 WHERE id = ?1", [item_id])?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "inbox_item",
                id: item_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn mark_all_inbox_read(&self) -> DbResult<()> {
        let conn = self.lock_conn()?;
        conn.execute("UPDATE inbox SET read = 1 WHERE read = 0", [])?;
        Ok(())
    }

    pub fn delete_inbox_item(&self, item_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM inbox WHERE id = ?1", [item_id])?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "inbox_item",
                id: item_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn unread_inbox_count(&self) -> DbResult<u32> {
        let conn = self.lock_conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM inbox WHERE read = 0",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u32)
    }

    // ========================================================================
    // Projects CRUD (Milestone 4)
    // ========================================================================

    pub fn create_project(
        &self,
        input: CreateProjectInput,
        lead_agent_id: Option<String>,
        channel_id: Option<String>,
    ) -> DbResult<Project> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(DbError::InvalidData(
                "Project name cannot be empty".to_string(),
            ));
        }
        let workspace_path = input.workspace_path.trim().to_string();
        if workspace_path.is_empty() {
            return Err(DbError::InvalidData(
                "Project workspace path cannot be empty".to_string(),
            ));
        }

        let mut allowed_backends = dedup_backends(input.allowed_backends);
        if allowed_backends.is_empty() {
            allowed_backends.push(input.lead_backend);
        }

        let id = Uuid::new_v4().to_string();
        let now = now_rfc3339();
        let allowed_backends_json = serde_json::to_string(&allowed_backends)?;

        let project = Project {
            id,
            name,
            description: input.description.trim().to_string(),
            workspace_path,
            project_prompt: input.project_prompt.trim().to_string(),
            shared_rules: input.shared_rules,
            allowed_backends,
            lead_backend: input.lead_backend,
            lead_model: input.lead_model.trim().to_string(),
            lead_agent_id,
            channel_id,
            require_team_plan_approval: input.require_team_plan_approval,
            created_at: now.clone(),
            updated_at: now,
        };

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO projects (
                id, name, description, workspace_path, project_prompt, shared_rules,
                allowed_backends_json, lead_backend, lead_model, lead_agent_id,
                channel_id, require_team_plan_approval, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                project.id,
                project.name,
                project.description,
                project.workspace_path,
                project.project_prompt,
                project.shared_rules,
                allowed_backends_json,
                project.lead_backend.as_str(),
                project.lead_model,
                project.lead_agent_id,
                project.channel_id,
                if project.require_team_plan_approval { 1 } else { 0 },
                project.created_at,
                project.updated_at,
            ],
        )?;

        Ok(project)
    }

    pub fn list_projects(&self) -> DbResult<Vec<Project>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, description, workspace_path, project_prompt, shared_rules,
                    allowed_backends_json, lead_backend, lead_model, lead_agent_id,
                    channel_id, require_team_plan_approval, created_at, updated_at
             FROM projects
             ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([], row_to_project)?;
        let mut projects = Vec::new();
        for row in rows {
            projects.push(row?);
        }
        Ok(projects)
    }

    pub fn get_project(&self, project_id: &str) -> DbResult<Project> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, description, workspace_path, project_prompt, shared_rules,
                    allowed_backends_json, lead_backend, lead_model, lead_agent_id,
                    channel_id, require_team_plan_approval, created_at, updated_at
             FROM projects
             WHERE id = ?1",
            [project_id],
            row_to_project,
        )
        .optional()?
        .ok_or_else(|| DbError::NotFound {
            entity: "project",
            id: project_id.to_string(),
        })
    }

    pub fn get_project_by_channel(&self, channel_id: &str) -> DbResult<Option<Project>> {
        let conn = self.lock_conn()?;
        let project = conn
            .query_row(
                "SELECT id, name, description, workspace_path, project_prompt, shared_rules,
                        allowed_backends_json, lead_backend, lead_model, lead_agent_id,
                        channel_id, require_team_plan_approval, created_at, updated_at
                 FROM projects
                 WHERE channel_id = ?1
                 ORDER BY rowid ASC
                 LIMIT 1",
                [channel_id],
                row_to_project,
            )
            .optional()?;
        Ok(project)
    }

    pub fn update_project(&self, input: UpdateProjectInput) -> DbResult<Project> {
        let existing = self.get_project(&input.id)?;

        let name = match input.name {
            Some(n) => {
                let trimmed = n.trim().to_string();
                if trimmed.is_empty() {
                    return Err(DbError::InvalidData(
                        "Project name cannot be empty".to_string(),
                    ));
                }
                trimmed
            }
            None => existing.name,
        };

        let lead_backend = input.lead_backend.unwrap_or(existing.lead_backend);
        let allowed_backends = match input.allowed_backends {
            Some(backends) => {
                let mut deduped = dedup_backends(backends);
                if deduped.is_empty() {
                    deduped.push(lead_backend);
                }
                deduped
            }
            None => existing.allowed_backends,
        };

        let updated = Project {
            id: existing.id,
            name,
            description: input
                .description
                .map(|d| d.trim().to_string())
                .unwrap_or(existing.description),
            workspace_path: existing.workspace_path,
            project_prompt: input
                .project_prompt
                .map(|p| p.trim().to_string())
                .unwrap_or(existing.project_prompt),
            shared_rules: input.shared_rules.unwrap_or(existing.shared_rules),
            allowed_backends,
            lead_backend,
            lead_model: input
                .lead_model
                .map(|m| m.trim().to_string())
                .unwrap_or(existing.lead_model),
            lead_agent_id: existing.lead_agent_id,
            channel_id: existing.channel_id,
            require_team_plan_approval: input
                .require_team_plan_approval
                .unwrap_or(existing.require_team_plan_approval),
            created_at: existing.created_at,
            updated_at: now_rfc3339(),
        };

        let allowed_backends_json = serde_json::to_string(&updated.allowed_backends)?;
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE projects SET
                name = ?1,
                description = ?2,
                project_prompt = ?3,
                shared_rules = ?4,
                allowed_backends_json = ?5,
                lead_backend = ?6,
                lead_model = ?7,
                require_team_plan_approval = ?8,
                updated_at = ?9
             WHERE id = ?10",
            params![
                updated.name,
                updated.description,
                updated.project_prompt,
                updated.shared_rules,
                allowed_backends_json,
                updated.lead_backend.as_str(),
                updated.lead_model,
                if updated.require_team_plan_approval { 1 } else { 0 },
                updated.updated_at,
                updated.id,
            ],
        )?;

        Ok(updated)
    }

    pub fn set_project_links(
        &self,
        project_id: &str,
        lead_agent_id: Option<&str>,
        channel_id: Option<&str>,
    ) -> DbResult<Project> {
        let now = now_rfc3339();
        {
            let conn = self.lock_conn()?;
            let affected = conn.execute(
                "UPDATE projects
                 SET lead_agent_id = ?1, channel_id = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![lead_agent_id, channel_id, now, project_id],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    entity: "project",
                    id: project_id.to_string(),
                });
            }
        }
        self.get_project(project_id)
    }

    pub fn delete_project(&self, project_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute("DELETE FROM projects WHERE id = ?1", [project_id])?;
        if affected == 0 {
            return Err(DbError::NotFound {
                entity: "project",
                id: project_id.to_string(),
            });
        }
        Ok(())
    }

    // Keep parse_backend used/tested if needed externally
    pub fn validate_backend_str(s: &str) -> DbResult<BackendKind> {
        parse_backend(s)
    }
}

fn dedup_backends(items: Vec<BackendKind>) -> Vec<BackendKind> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item) {
            out.push(item);
        }
    }
    out
}

fn dedup_strings(items: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = item.trim().to_string();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            out.push(trimmed);
        }
    }
    out
}

fn row_to_channel(row: &Row<'_>) -> rusqlite::Result<Channel> {
    let agent_ids_json: String = row.get("agent_ids_json")?;
    let require_handoff_approval: i64 = row.get("require_handoff_approval")?;
    let agent_ids: Vec<String> = serde_json::from_str(&agent_ids_json).unwrap_or_default();

    Ok(Channel {
        id: row.get("id")?,
        name: row.get("name")?,
        description: row.get("description")?,
        agent_ids,
        require_handoff_approval: require_handoff_approval != 0,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn row_to_channel_agent_session(row: &Row<'_>) -> rusqlite::Result<ChannelAgentSession> {
    Ok(ChannelAgentSession {
        channel_id: row.get("channel_id")?,
        agent_id: row.get("agent_id")?,
        cli_session_id: row.get("cli_session_id")?,
        last_seen_message_id: row.get("last_seen_message_id")?,
        updated_at: row.get("updated_at")?,
    })
}

fn row_to_schedule(row: &Row<'_>) -> rusqlite::Result<Schedule> {
    let enabled: i64 = row.get("enabled")?;
    Ok(Schedule {
        id: row.get("id")?,
        name: row.get("name")?,
        agent_id: row.get("agent_id")?,
        thread_id: row.get("thread_id")?,
        prompt: row.get("prompt")?,
        cron_expr: row.get("cron_expr")?,
        enabled: enabled != 0,
        last_run_at: row.get("last_run_at")?,
        next_run_at: row.get("next_run_at")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn row_to_inbox_item(row: &Row<'_>) -> rusqlite::Result<InboxItem> {
    let read: i64 = row.get("read")?;
    Ok(InboxItem {
        id: row.get("id")?,
        kind: row.get("kind")?,
        title: row.get("title")?,
        body: row.get("body")?,
        agent_id: row.get("agent_id")?,
        thread_id: row.get("thread_id")?,
        read: read != 0,
        created_at: row.get("created_at")?,
    })
}

fn row_to_project(row: &Row<'_>) -> rusqlite::Result<Project> {
    let allowed_backends_json: String = row.get("allowed_backends_json")?;
    let lead_backend_str: String = row.get("lead_backend")?;
    let require_team_plan_approval: i64 = row.get("require_team_plan_approval")?;

    let allowed_backends: Vec<BackendKind> =
        serde_json::from_str(&allowed_backends_json).unwrap_or_default();
    let lead_backend =
        BackendKind::from_str_lossy(&lead_backend_str).unwrap_or(BackendKind::ClaudeCode);

    Ok(Project {
        id: row.get("id")?,
        name: row.get("name")?,
        description: row.get("description")?,
        workspace_path: row.get("workspace_path")?,
        project_prompt: row.get("project_prompt")?,
        shared_rules: row.get("shared_rules")?,
        allowed_backends,
        lead_backend,
        lead_model: row.get("lead_model")?,
        lead_agent_id: row.get("lead_agent_id")?,
        channel_id: row.get("channel_id")?,
        require_team_plan_approval: require_team_plan_approval != 0,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}
