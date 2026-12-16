//! SQLite database layer for AgentDesk.
//!
//! Stores application state in the standard OS app-data directory (`AgentDesk/agentdesk.db`)
//! with WAL mode and foreign key enforcement enabled.

pub mod queries;
pub mod schema;

use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("{entity} not found: {id}")]
    NotFound { entity: &'static str, id: String },

    #[error("Invalid database value: {0}")]
    InvalidData(String),

    #[error("Database connection lock poisoned")]
    LockPoisoned,
}

pub type DbResult<T> = Result<T, DbError>;

/// Returns the standard OS app-data SQLite database path:
/// - Windows: `%APPDATA%\AgentDesk\agentdesk.db`
/// - macOS: `~/Library/Application Support/AgentDesk/agentdesk.db`
/// - Linux: `~/.local/share/AgentDesk/agentdesk.db`
pub fn default_db_path() -> PathBuf {
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("AgentDesk").join("agentdesk.db")
}

/// Thread-safe handle to the AgentDesk SQLite database.
#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    path: Option<PathBuf>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("path", &self.path)
            .finish()
    }
}

impl Database {
    /// Opens (or creates) the SQLite database at the default OS app-data location
    /// and runs idempotent migrations.
    pub fn open_default() -> DbResult<Self> {
        let path = default_db_path();
        Self::open_at(&path)
    }

    /// Opens (or creates) a SQLite database at the specified file path,
    /// creating parent directories as needed, enabling WAL + foreign keys,
    /// and running idempotent migrations.
    pub fn open_at(path: impl AsRef<Path>) -> DbResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(&path)?;
        schema::configure_connection(&conn)?;
        schema::run_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path: Some(path),
        })
    }

    /// Opens a fresh in-memory SQLite database with all migrations applied (for unit tests).
    pub fn open_in_memory() -> DbResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        schema::configure_connection(&conn)?;
        schema::run_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path: None,
        })
    }

    /// Returns the database file path, or `None` if opened in memory.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns `true` if this database is backed only by in-memory SQLite (ephemeral).
    pub fn is_in_memory(&self) -> bool {
        self.path.is_none()
    }

    /// Acquires the underlying SQLite connection lock.
    pub(crate) fn lock_conn(&self) -> DbResult<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| DbError::LockPoisoned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        ActivityFilter, ActivityKind, ActivityLogEntry, AgentStatus, AgentToolConfig, AppSettings,
        BackendKind, CreateAgentInput, CreateChannelInput, CreateProjectInput, CreateScheduleInput,
        CreateThreadInput, InboxItem, Locale, Message, MessageAttachment, MessageRole,
        NotificationSettings, ThemeMode, ThreadKind, ToolCallInfo, ToolCategory, UpdateAgentInput,
        UpdateChannelInput, UpdateProjectInput, UpdateScheduleInput, UsageInfo,
    };
    use serde_json::json;
    use tempfile::tempdir;

    fn sample_agent_input(workspace: &str) -> CreateAgentInput {
        CreateAgentInput {
            name: "Coder".to_string(),
            avatar: "🤖".to_string(),
            role_prompt: "You are a helpful Rust developer.".to_string(),
            backend: BackendKind::ClaudeCode,
            model: "claude-sonnet-4-5".to_string(),
            workspace_path: workspace.to_string(),
            tool_config: AgentToolConfig {
                allow_files_read: true,
                allow_files_write: true,
                allow_shell: true,
                allow_web: false,
                allow_mcp: false,
                allowed_tools: vec!["Read".to_string(), "Edit".to_string()],
                disallowed_tools: vec!["WebFetch".to_string()],
            },
            auto_approve_readonly: true,
            autonomous_mode: false,
        }
    }

    #[test]
    fn test_file_db_wal_foreign_keys_and_idempotent_migrations() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("nested").join("agentdesk.db");

        let db = Database::open_at(&db_path).unwrap();
        assert_eq!(db.path(), Some(db_path.as_path()));

        {
            let conn = db.lock_conn().unwrap();
            let journal_mode: String = conn
                .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
                .unwrap();
            assert_eq!(journal_mode.to_lowercase(), "wal");

            let fk_enabled: i64 = conn
                .query_row("PRAGMA foreign_keys;", [], |r| r.get(0))
                .unwrap();
            assert_eq!(fk_enabled, 1);

            // Verify all M1 + M2/M3 tables exist.
            let expected_tables = [
                "agents",
                "channels",
                "threads",
                "messages",
                "channel_agent_sessions",
                "activity_log",
                "schedules",
                "inbox",
                "settings",
                "projects",
                "schema_migrations",
            ];
            for table in expected_tables {
                let exists: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                        [table],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(exists, "Expected table `{table}` to exist");
            }
        }

        // Re-opening runs migrations idempotently without error.
        let db2 = Database::open_at(&db_path).unwrap();
        assert!(db2.list_agents().unwrap().is_empty());
    }

    #[test]
    fn test_agents_crud_and_memory_path_resolution() {
        let db = Database::open_in_memory().unwrap();
        let created = db.create_agent(sample_agent_input("/tmp/ws-alpha")).unwrap();
        assert_eq!(created.name, "Coder");
        assert_eq!(created.status, AgentStatus::Idle);
        assert!(created.memory_file_path.ends_with("CLAUDE.md"));
        assert!(!created.autonomous_mode);

        let fetched = db.get_agent(&created.id).unwrap();
        assert_eq!(fetched, created);

        let list = db.list_agents().unwrap();
        assert_eq!(list.len(), 1);

        // Update backend to Agy & workspace -> memory_file_path switches to AGENTS.md.
        let updated = db
            .update_agent(UpdateAgentInput {
                id: created.id.clone(),
                name: Some("Reviewer".to_string()),
                avatar: None,
                role_prompt: Some("Review carefully.".to_string()),
                backend: Some(BackendKind::Agy),
                model: Some("gemini-2.5-pro".to_string()),
                workspace_path: Some("/tmp/ws-beta".to_string()),
                tool_config: None,
                auto_approve_readonly: Some(false),
                autonomous_mode: Some(true),
            })
            .unwrap();
        assert_eq!(updated.name, "Reviewer");
        assert_eq!(updated.backend, BackendKind::Agy);
        assert!(updated.memory_file_path.ends_with("AGENTS.md"));
        assert!(!updated.auto_approve_readonly);
        assert!(updated.autonomous_mode);

        let rate_limited = db
            .update_agent_status(
                &created.id,
                AgentStatus::RateLimited,
                Some("2026-12-08T12:00:00Z".to_string()),
            )
            .unwrap();
        assert_eq!(rate_limited.status, AgentStatus::RateLimited);
        assert_eq!(
            rate_limited.rate_limit_reset_at.as_deref(),
            Some("2026-12-08T12:00:00Z")
        );

        db.delete_agent(&created.id).unwrap();
        assert!(matches!(
            db.get_agent(&created.id),
            Err(DbError::NotFound {
                entity: "agent",
                ..
            })
        ));
    }

    #[test]
    fn test_list_messages_page_returns_newest_pages_oldest_first() {
        let db = Database::open_in_memory().unwrap();
        let agent = db.create_agent(sample_agent_input("/tmp/ws")).unwrap();
        let thread = db
            .create_thread(CreateThreadInput { agent_id: agent.id.clone(), title: Some("t".into()) })
            .unwrap();
        for n in 0..5 {
            db.insert_message(&Message {
                id: format!("m{n}"),
                thread_id: thread.id.clone(),
                role: MessageRole::User,
                content: format!("msg {n}"),
                thinking: None,
                agent_id: None,
                agent_name: None,
                backend: None,
                attachments: vec![],
                tool_calls: vec![],
                usage: None,
                is_error: false,
                created_at: format!("2026-12-08T00:00:0{n}Z"),
            })
            .unwrap();
        }
        let ids = |v: Vec<Message>| v.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids(db.list_messages_page(&thread.id, 2, None).unwrap()), ["m3", "m4"]);
        assert_eq!(ids(db.list_messages_page(&thread.id, 2, Some("m3")).unwrap()), ["m1", "m2"]);
        assert_eq!(ids(db.list_messages_page(&thread.id, 2, Some("m1")).unwrap()), ["m0"]);
        assert!(db.list_messages_page(&thread.id, 2, Some("m0")).unwrap().is_empty());
    }

    #[test]
    fn test_threads_messages_fork_and_delete_after_for_retry() {
        let db = Database::open_in_memory().unwrap();
        let agent = db.create_agent(sample_agent_input("/tmp/ws")).unwrap();

        let thread = db
            .create_thread(CreateThreadInput {
                agent_id: agent.id.clone(),
                title: Some("Initial Task".to_string()),
            })
            .unwrap();
        assert_eq!(thread.title, "Initial Task");
        assert_eq!(thread.cli_session_id, None);

        let updated_thread = db
            .update_thread_session_id(&thread.id, Some("sess-abc-123"))
            .unwrap();
        assert_eq!(
            updated_thread.cli_session_id.as_deref(),
            Some("sess-abc-123")
        );

        // Insert user message, assistant message, and a follow-up tool message.
        let m1 = db
            .insert_message(&Message {
                id: "m1".to_string(),
                thread_id: thread.id.clone(),
                role: MessageRole::User,
                content: "Refactor parser".to_string(),
                thinking: None,
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                backend: Some(BackendKind::ClaudeCode),
                attachments: vec![MessageAttachment {
                    id: "att1".to_string(),
                    original_name: "spec.md".to_string(),
                    stored_path: "/tmp/ws/.agentdesk/attachments/att1_spec.md".to_string(),
                    mime_type: "text/markdown".to_string(),
                    size_bytes: 128,
                    is_image: false,
                }],
                tool_calls: vec![],
                usage: None,
                is_error: false,
                created_at: "2026-12-08T01:00:00Z".to_string(),
            })
            .unwrap();

        let _m2 = db
            .insert_message(&Message {
                id: "m2".to_string(),
                thread_id: thread.id.clone(),
                role: MessageRole::Assistant,
                content: "Working on it".to_string(),
                thinking: Some("Analyzing AST".to_string()),
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                backend: Some(BackendKind::ClaudeCode),
                attachments: vec![],
                tool_calls: vec![ToolCallInfo {
                    id: "tc1".to_string(),
                    name: "Read".to_string(),
                    input: json!({"file_path": "src/main.rs"}),
                    output: Some("fn main() {}".to_string()),
                    is_error: false,
                    category: ToolCategory::ReadOnly,
                    approval_status: None,
                }],
                usage: Some(UsageInfo {
                    input_tokens: 100,
                    output_tokens: 50,
                    cache_read_tokens: Some(20),
                    cache_write_tokens: None,
                    cost_usd: Some(0.002),
                    duration_ms: Some(450),
                }),
                is_error: false,
                created_at: "2026-12-08T01:00:05Z".to_string(),
            })
            .unwrap();

        let _m3 = db
            .insert_message(&Message {
                id: "m3".to_string(),
                thread_id: thread.id.clone(),
                role: MessageRole::Assistant,
                content: "Error occurred".to_string(),
                thinking: None,
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                backend: Some(BackendKind::ClaudeCode),
                attachments: vec![],
                tool_calls: vec![],
                usage: None,
                is_error: true,
                created_at: "2026-12-08T01:00:10Z".to_string(),
            })
            .unwrap();

        // Fork preserves all 3 messages with fresh IDs and sets parent_thread_id.
        let forked = db
            .fork_thread(&thread.id, None, Some("sess-fork-456".to_string()))
            .unwrap();
        assert_eq!(forked.title, "Initial Task (Fork)");
        assert_eq!(forked.parent_thread_id.as_deref(), Some(thread.id.as_str()));
        assert_eq!(forked.cli_session_id.as_deref(), Some("sess-fork-456"));

        let forked_msgs = db.list_messages_by_thread(&forked.id).unwrap();
        assert_eq!(forked_msgs.len(), 3);
        assert_eq!(forked_msgs[0].content, "Refactor parser");
        assert_eq!(forked_msgs[1].tool_calls.len(), 1);
        assert_ne!(forked_msgs[0].id, m1.id);

        // delete_messages_after on original thread removes m2 and m3 (for retry).
        let deleted_count = db.delete_messages_after(&thread.id, &m1.id).unwrap();
        assert_eq!(deleted_count, 2);
        let remaining = db.list_messages_by_thread(&thread.id).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, m1.id);

        // Forked thread still has all 3 messages intact.
        assert_eq!(db.list_messages_by_thread(&forked.id).unwrap().len(), 3);

        // Unread tracking
        assert_eq!(db.increment_thread_unread(&thread.id).unwrap(), 1);
        assert_eq!(db.increment_thread_unread(&thread.id).unwrap(), 2);
        db.mark_thread_read(&thread.id).unwrap();
        assert_eq!(db.get_thread(&thread.id).unwrap().unread_count, 0);

        // Delete thread cascades messages.
        db.delete_thread(&thread.id).unwrap();
        assert!(db.list_messages_by_thread(&thread.id).unwrap().is_empty());
    }

    #[test]
    fn test_activity_log_filter_search_and_export_json() {
        let db = Database::open_in_memory().unwrap();

        db.insert_activity(&ActivityLogEntry {
            id: "a1".to_string(),
            timestamp: "2026-12-08T01:00:00Z".to_string(),
            kind: ActivityKind::Prompt,
            agent_id: Some("agent-1".to_string()),
            agent_name: Some("Coder".to_string()),
            thread_id: Some("t1".to_string()),
            backend: Some(BackendKind::ClaudeCode),
            summary: "Fix SQLite schema".to_string(),
            detail: Some(json!({"chars": 42})),
            input_tokens: Some(120),
            output_tokens: None,
            cost_usd: None,
        })
        .unwrap();

        db.insert_activity(&ActivityLogEntry {
            id: "a2".to_string(),
            timestamp: "2026-12-08T01:01:00Z".to_string(),
            kind: ActivityKind::ToolCall,
            agent_id: Some("agent-1".to_string()),
            agent_name: Some("Coder".to_string()),
            thread_id: Some("t1".to_string()),
            backend: Some(BackendKind::ClaudeCode),
            summary: "Edit Cargo.toml".to_string(),
            detail: Some(json!({"tool": "Edit", "file_path": "src-tauri/Cargo.toml"})),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        })
        .unwrap();

        db.insert_activity(&ActivityLogEntry {
            id: "a3".to_string(),
            timestamp: "2026-12-08T01:02:00Z".to_string(),
            kind: ActivityKind::RateLimit,
            agent_id: Some("agent-2".to_string()),
            agent_name: Some("Planner".to_string()),
            thread_id: Some("t2".to_string()),
            backend: Some(BackendKind::Agy),
            summary: "Usage limit hit, paused until reset".to_string(),
            detail: Some(json!({"reset_at": "2026-12-08T02:00:00Z"})),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        })
        .unwrap();

        // Filter by kind
        let rate_limits = db
            .query_activity_log(&ActivityFilter {
                kind: Some(ActivityKind::RateLimit),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rate_limits.len(), 1);
        assert_eq!(rate_limits[0].id, "a3");

        // Search inside summary/detail (case-insensitive)
        let searched = db
            .query_activity_log(&ActivityFilter {
                search: Some("sqlite".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].id, "a1");

        // Pagination (newest first)
        let paged = db
            .query_activity_log(&ActivityFilter {
                limit: Some(2),
                offset: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(paged.len(), 2);
        assert_eq!(paged[0].id, "a2");
        assert_eq!(paged[1].id, "a1");

        // Export JSON round-trips cleanly
        let exported = db
            .export_activity_log_json(&ActivityFilter {
                agent_id: Some("agent-1".to_string()),
                ..Default::default()
            })
            .unwrap();
        let parsed: Vec<ActivityLogEntry> = serde_json::from_str(&exported).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "a2");
    }

    #[test]
    fn test_settings_defaults_and_clamping() {
        let db = Database::open_in_memory().unwrap();
        let defaults = db.get_settings().unwrap();
        assert_eq!(defaults.theme, ThemeMode::Dark);
        assert_eq!(defaults.locale, Locale::En);
        assert_eq!(defaults.concurrency_cap, 2);
        assert_eq!(defaults.daily_schedule_cap, 5);
        assert_eq!(defaults.max_delegation_depth, 3);
        assert!(defaults.notifications.enabled);
        assert!(!defaults.minimize_to_tray);
        assert!(!defaults.api_key_adapter_enabled);

        let updated = db
            .update_settings(&AppSettings {
                locale: Locale::Th,
                theme: ThemeMode::Dark,
                concurrency_cap: 99,
                daily_schedule_cap: 0,
                max_delegation_depth: 50,
                minimize_to_tray: true,
                notifications: NotificationSettings {
                    enabled: true,
                    on_approval_needed: true,
                    on_task_completed: false,
                    on_rate_limit_hit: true,
                },
                api_key_adapter_enabled: false,
                stream_idle_timeout_secs: 5,
                automated_mode: true,
                auto_merge_repo_path: String::new(),
            })
            .unwrap();

        assert_eq!(updated.locale, Locale::Th);
        assert_eq!(updated.concurrency_cap, 10);
        assert_eq!(updated.daily_schedule_cap, 1);
        assert_eq!(updated.max_delegation_depth, 10);
        assert!(updated.minimize_to_tray);
        assert!(!updated.notifications.on_task_completed);

        let reloaded = db.get_settings().unwrap();
        assert_eq!(reloaded, updated);
    }

    #[test]
    fn test_shared_channels_crud_sessions_delta_and_cascade() {
        let db = Database::open_in_memory().unwrap();
        let a1 = db.create_agent(sample_agent_input("/tmp/ws-1")).unwrap();
        let mut a2_input = sample_agent_input("/tmp/ws-2");
        a2_input.name = "Reviewer".to_string();
        a2_input.backend = BackendKind::Agy;
        let a2 = db.create_agent(a2_input).unwrap();

        // create_channel deduplicates agent_ids and atomically creates canonical ThreadKind::Channel thread
        let ch = db
            .create_channel(CreateChannelInput {
                name: "engineering".to_string(),
                description: "Build and review".to_string(),
                agent_ids: vec![a1.id.clone(), a2.id.clone(), a1.id.clone()],
                require_handoff_approval: false,
            })
            .unwrap();
        assert_eq!(ch.name, "engineering");
        assert_eq!(ch.agent_ids, vec![a1.id.clone(), a2.id.clone()]);
        assert!(!ch.require_handoff_approval);

        assert_eq!(db.list_channels().unwrap().len(), 1);
        assert_eq!(db.get_channel(&ch.id).unwrap(), ch);

        let thread = db.get_or_create_channel_thread(&ch.id).unwrap();
        assert_eq!(thread.kind, ThreadKind::Channel);
        assert_eq!(thread.channel_id.as_deref(), Some(ch.id.as_str()));
        assert_eq!(thread.agent_id, None);
        assert_eq!(thread.title, "engineering");

        // update_channel updates fields and syncs canonical thread title
        let updated = db
            .update_channel(UpdateChannelInput {
                id: ch.id.clone(),
                name: Some("core-eng".to_string()),
                description: Some("Updated desc".to_string()),
                agent_ids: Some(vec![a1.id.clone(), a2.id.clone()]),
                require_handoff_approval: Some(true),
            })
            .unwrap();
        assert_eq!(updated.name, "core-eng");
        assert!(updated.require_handoff_approval);
        assert_eq!(
            db.get_or_create_channel_thread(&ch.id).unwrap().title,
            "core-eng"
        );

        // Insert 3 channel messages
        let m1 = db
            .insert_message(&Message {
                id: "cm1".to_string(),
                thread_id: thread.id.clone(),
                role: MessageRole::User,
                content: "@Coder implement feature".to_string(),
                thinking: None,
                agent_id: None,
                agent_name: None,
                backend: None,
                attachments: vec![],
                tool_calls: vec![],
                usage: None,
                is_error: false,
                created_at: "2026-12-08T02:00:00Z".to_string(),
            })
            .unwrap();
        let m2 = db
            .insert_message(&Message {
                id: "cm2".to_string(),
                thread_id: thread.id.clone(),
                role: MessageRole::Assistant,
                content: "Done! @Reviewer please check".to_string(),
                thinking: None,
                agent_id: Some(a1.id.clone()),
                agent_name: Some(a1.name.clone()),
                backend: Some(BackendKind::ClaudeCode),
                attachments: vec![],
                tool_calls: vec![],
                usage: None,
                is_error: false,
                created_at: "2026-12-08T02:01:00Z".to_string(),
            })
            .unwrap();
        let m3 = db
            .insert_message(&Message {
                id: "cm3".to_string(),
                thread_id: thread.id.clone(),
                role: MessageRole::Assistant,
                content: "Looks good!".to_string(),
                thinking: None,
                agent_id: Some(a2.id.clone()),
                agent_name: Some(a2.name.clone()),
                backend: Some(BackendKind::Agy),
                attachments: vec![],
                tool_calls: vec![],
                usage: None,
                is_error: false,
                created_at: "2026-12-08T02:02:00Z".to_string(),
            })
            .unwrap();

        // Delta queries: None -> all 3, unknown ID -> all 3, after m1 -> [m2, m3], after m3 -> []
        assert_eq!(
            db.list_channel_messages_since(&thread.id, None).unwrap().len(),
            3
        );
        assert_eq!(
            db.list_channel_messages_since(&thread.id, Some("missing-id"))
                .unwrap()
                .len(),
            3
        );
        let since_m1 = db
            .list_channel_messages_since(&thread.id, Some(&m1.id))
            .unwrap();
        assert_eq!(since_m1.len(), 2);
        assert_eq!(since_m1[0].id, m2.id);
        assert_eq!(since_m1[1].id, m3.id);
        assert!(db
            .list_channel_messages_since(&thread.id, Some(&m3.id))
            .unwrap()
            .is_empty());

        // Per-(channel, agent) session upsert & get
        assert!(db
            .get_channel_agent_session(&ch.id, &a1.id)
            .unwrap()
            .is_none());
        let s1 = db
            .upsert_channel_agent_session(&ch.id, &a1.id, Some("cli-sess-1"), Some(&m2.id))
            .unwrap();
        assert_eq!(s1.cli_session_id.as_deref(), Some("cli-sess-1"));
        assert_eq!(s1.last_seen_message_id.as_deref(), Some(m2.id.as_str()));

        // Update existing session
        let s1_updated = db
            .upsert_channel_agent_session(&ch.id, &a1.id, Some("cli-sess-1"), Some(&m3.id))
            .unwrap();
        assert_eq!(
            s1_updated.last_seen_message_id.as_deref(),
            Some(m3.id.as_str())
        );
        assert_eq!(
            db.get_channel_agent_session(&ch.id, &a1.id).unwrap(),
            Some(s1_updated)
        );

        // Deleting channel cascades thread, messages, and channel_agent_sessions
        db.delete_channel(&ch.id).unwrap();
        assert!(matches!(
            db.get_channel(&ch.id),
            Err(DbError::NotFound {
                entity: "channel",
                ..
            })
        ));
        assert!(matches!(
            db.get_thread(&thread.id),
            Err(DbError::NotFound {
                entity: "thread",
                ..
            })
        ));
        assert!(db.list_messages_by_thread(&thread.id).unwrap().is_empty());
        assert!(db
            .get_channel_agent_session(&ch.id, &a1.id)
            .unwrap()
            .is_none());
    }

    #[test]
    fn test_schedules_and_inbox_crud() {
        let db = Database::open_in_memory().unwrap();
        let agent = db.create_agent(sample_agent_input("/tmp/ws-sched")).unwrap();
        let thread = db
            .create_thread(CreateThreadInput {
                agent_id: agent.id.clone(),
                title: Some("Scheduled Digest".to_string()),
            })
            .unwrap();

        // Create schedule
        let sched = db
            .create_schedule(
                CreateScheduleInput {
                    name: "Morning Summary".to_string(),
                    agent_id: agent.id.clone(),
                    thread_id: None,
                    prompt: "Summarize repo activity".to_string(),
                    cron_expr: "0 9 * * 1-5".to_string(),
                    enabled: true,
                },
                Some("2026-12-09T09:00:00Z".to_string()),
            )
            .unwrap();
        assert_eq!(sched.name, "Morning Summary");
        assert!(sched.enabled);
        assert_eq!(sched.next_run_at.as_deref(), Some("2026-12-09T09:00:00Z"));
        assert_eq!(db.list_schedules().unwrap().len(), 1);
        assert_eq!(db.get_schedule(&sched.id).unwrap(), sched);

        // Update schedule (disable + clear next_run_at)
        let updated = db
            .update_schedule(
                UpdateScheduleInput {
                    id: sched.id.clone(),
                    name: Some("Weekday Summary".to_string()),
                    prompt: None,
                    cron_expr: Some("0 8 * * 1-5".to_string()),
                    enabled: Some(false),
                },
                Some(None),
            )
            .unwrap();
        assert_eq!(updated.name, "Weekday Summary");
        assert_eq!(updated.cron_expr, "0 8 * * 1-5");
        assert!(!updated.enabled);
        assert_eq!(updated.next_run_at, None);

        // mark_schedule_ran records last_run_at, next_run_at, and attaches thread_id
        let ran = db
            .mark_schedule_ran(
                &sched.id,
                "2026-12-09T08:00:00Z",
                Some("2026-12-10T08:00:00Z"),
                Some(&thread.id),
            )
            .unwrap();
        assert_eq!(ran.last_run_at.as_deref(), Some("2026-12-09T08:00:00Z"));
        assert_eq!(ran.next_run_at.as_deref(), Some("2026-12-10T08:00:00Z"));
        assert_eq!(ran.thread_id.as_deref(), Some(thread.id.as_str()));

        // Passing thread_id = None preserves existing thread_id
        let ran2 = db
            .mark_schedule_ran(
                &sched.id,
                "2026-12-10T08:00:00Z",
                Some("2026-12-11T08:00:00Z"),
                None,
            )
            .unwrap();
        assert_eq!(ran2.thread_id.as_deref(), Some(thread.id.as_str()));

        // Delete schedule
        db.delete_schedule(&sched.id).unwrap();
        assert!(matches!(
            db.get_schedule(&sched.id),
            Err(DbError::NotFound {
                entity: "schedule",
                ..
            })
        ));

        // Inbox CRUD
        assert_eq!(db.unread_inbox_count().unwrap(), 0);
        let i1 = db
            .insert_inbox_item(&InboxItem {
                id: String::new(),
                kind: "schedule_result".to_string(),
                title: "Morning Summary completed".to_string(),
                body: "3 PRs merged.".to_string(),
                agent_id: Some(agent.id.clone()),
                thread_id: Some(thread.id.clone()),
                read: false,
                created_at: "2026-12-08T09:00:00Z".to_string(),
            })
            .unwrap();
        let i2 = db
            .insert_inbox_item(&InboxItem {
                id: String::new(),
                kind: "rate_limit".to_string(),
                title: "Rate limit hit".to_string(),
                body: "Paused until 10:00Z".to_string(),
                agent_id: Some(agent.id.clone()),
                thread_id: None,
                read: false,
                created_at: "2026-12-08T09:05:00Z".to_string(),
            })
            .unwrap();

        assert_eq!(db.unread_inbox_count().unwrap(), 2);
        let all = db.list_inbox(false).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, i2.id); // newest first

        db.mark_inbox_read(&i2.id).unwrap();
        assert_eq!(db.unread_inbox_count().unwrap(), 1);
        let unread = db.list_inbox(true).unwrap();
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].id, i1.id);

        db.mark_all_inbox_read().unwrap();
        assert_eq!(db.unread_inbox_count().unwrap(), 0);

        db.delete_inbox_item(&i1.id).unwrap();
        assert_eq!(db.list_inbox(false).unwrap().len(), 1);
    }

    #[test]
    fn test_projects_crud_links_and_channel_lookup() {
        let db = Database::open_in_memory().unwrap();
        let lead = db.create_agent(sample_agent_input("/tmp/ws-proj")).unwrap();
        let channel = db
            .create_channel(CreateChannelInput {
                name: "proj-alpha".to_string(),
                description: "Project Alpha channel".to_string(),
                agent_ids: vec![lead.id.clone()],
                require_handoff_approval: false,
            })
            .unwrap();

        // Reject empty project name or empty workspace path
        assert!(db
            .create_project(
                CreateProjectInput {
                    name: "   ".to_string(),
                    description: String::new(),
                    workspace_path: "/tmp/ws-proj".to_string(),
                    project_prompt: String::new(),
                    shared_rules: String::new(),
                    allowed_backends: vec![BackendKind::ClaudeCode],
                    lead_backend: BackendKind::ClaudeCode,
                    lead_model: String::new(),
                    require_team_plan_approval: true,
                    auto_launch: false,
                },
                None,
                None,
            )
            .is_err());

        assert!(db
            .create_project(
                CreateProjectInput {
                    name: "Alpha".to_string(),
                    description: String::new(),
                    workspace_path: "  ".to_string(),
                    project_prompt: String::new(),
                    shared_rules: String::new(),
                    allowed_backends: vec![BackendKind::ClaudeCode],
                    lead_backend: BackendKind::ClaudeCode,
                    lead_model: String::new(),
                    require_team_plan_approval: true,
                    auto_launch: false,
                },
                None,
                None,
            )
            .is_err());

        // Create project with duplicate backends -> deduplicated preserving order
        let created = db
            .create_project(
                CreateProjectInput {
                    name: "Alpha Engine".to_string(),
                    description: "Core Rust backend".to_string(),
                    workspace_path: "/tmp/ws-proj".to_string(),
                    project_prompt: "Build and test the API".to_string(),
                    shared_rules: "Always run cargo test.".to_string(),
                    allowed_backends: vec![
                        BackendKind::ClaudeCode,
                        BackendKind::Agy,
                        BackendKind::ClaudeCode,
                    ],
                    lead_backend: BackendKind::ClaudeCode,
                    lead_model: "claude-sonnet-4-5".to_string(),
                    require_team_plan_approval: true,
                    auto_launch: false,
                },
                None,
                None,
            )
            .unwrap();

        assert_eq!(created.name, "Alpha Engine");
        assert_eq!(
            created.allowed_backends,
            vec![BackendKind::ClaudeCode, BackendKind::Agy]
        );
        assert_eq!(created.lead_agent_id, None);
        assert_eq!(created.channel_id, None);
        assert!(created.require_team_plan_approval);
        assert_eq!(db.list_projects().unwrap().len(), 1);
        assert_eq!(db.get_project(&created.id).unwrap(), created);
        assert!(db.get_project_by_channel(&channel.id).unwrap().is_none());

        // Link lead agent and channel
        let linked = db
            .set_project_links(&created.id, Some(&lead.id), Some(&channel.id))
            .unwrap();
        assert_eq!(linked.lead_agent_id.as_deref(), Some(lead.id.as_str()));
        assert_eq!(linked.channel_id.as_deref(), Some(channel.id.as_str()));
        assert_eq!(
            db.get_project_by_channel(&channel.id).unwrap(),
            Some(linked.clone())
        );

        // Update project fields
        let updated = db
            .update_project(UpdateProjectInput {
                id: created.id.clone(),
                name: Some("Alpha Engine v2".to_string()),
                description: Some("Updated desc".to_string()),
                project_prompt: Some("Ship v2".to_string()),
                shared_rules: Some("Prefer zero warnings.".to_string()),
                allowed_backends: Some(vec![BackendKind::Agy, BackendKind::GeminiCli]),
                lead_backend: Some(BackendKind::Agy),
                lead_model: Some("gemini-2.5-pro".to_string()),
                require_team_plan_approval: Some(false),
            })
            .unwrap();
        assert_eq!(updated.name, "Alpha Engine v2");
        assert_eq!(
            updated.allowed_backends,
            vec![BackendKind::Agy, BackendKind::GeminiCli]
        );
        assert_eq!(updated.lead_backend, BackendKind::Agy);
        assert_eq!(updated.lead_model, "gemini-2.5-pro");
        assert!(!updated.require_team_plan_approval);
        // Existing links preserved across update_project
        assert_eq!(updated.lead_agent_id.as_deref(), Some(lead.id.as_str()));
        assert_eq!(updated.channel_id.as_deref(), Some(channel.id.as_str()));

        // Deleting linked channel sets project.channel_id to NULL cleanly (ON DELETE SET NULL)
        db.delete_channel(&channel.id).unwrap();
        let after_ch_delete = db.get_project(&created.id).unwrap();
        assert_eq!(after_ch_delete.channel_id, None);
        assert!(db.get_project_by_channel(&channel.id).unwrap().is_none());

        // Delete project
        db.delete_project(&created.id).unwrap();
        assert!(matches!(
            db.get_project(&created.id),
            Err(DbError::NotFound {
                entity: "project",
                ..
            })
        ));
        assert!(db.list_projects().unwrap().is_empty());
    }

    #[test]
    fn test_reset_stale_agent_statuses_and_is_in_memory() {
        let mem_db = Database::open_in_memory().unwrap();
        assert!(mem_db.is_in_memory());

        let dir = tempdir().unwrap();
        let file_db = Database::open_at(dir.path().join("test.db")).unwrap();
        assert!(!file_db.is_in_memory());

        let a_running = mem_db.create_agent(sample_agent_input("/tmp/ws1")).unwrap();
        let a_wait = mem_db.create_agent(sample_agent_input("/tmp/ws2")).unwrap();
        let a_rl = mem_db.create_agent(sample_agent_input("/tmp/ws3")).unwrap();
        let a_err = mem_db.create_agent(sample_agent_input("/tmp/ws4")).unwrap();
        let a_idle = mem_db.create_agent(sample_agent_input("/tmp/ws5")).unwrap();

        mem_db
            .update_agent_status(&a_running.id, AgentStatus::Running, None)
            .unwrap();
        mem_db
            .update_agent_status(&a_wait.id, AgentStatus::WaitingApproval, None)
            .unwrap();
        mem_db
            .update_agent_status(
                &a_rl.id,
                AgentStatus::RateLimited,
                Some("2026-12-08T12:00:00Z".to_string()),
            )
            .unwrap();
        mem_db
            .update_agent_status(&a_err.id, AgentStatus::Error, None)
            .unwrap();

        let reset_count = mem_db.reset_stale_agent_statuses().unwrap();
        assert_eq!(reset_count, 3);

        assert_eq!(mem_db.get_agent(&a_running.id).unwrap().status, AgentStatus::Idle);
        assert_eq!(mem_db.get_agent(&a_wait.id).unwrap().status, AgentStatus::Idle);
        let rl_after = mem_db.get_agent(&a_rl.id).unwrap();
        assert_eq!(rl_after.status, AgentStatus::Idle);
        assert_eq!(rl_after.rate_limit_reset_at, None);
        assert_eq!(mem_db.get_agent(&a_err.id).unwrap().status, AgentStatus::Error);
        assert_eq!(mem_db.get_agent(&a_idle.id).unwrap().status, AgentStatus::Idle);
    }
}
