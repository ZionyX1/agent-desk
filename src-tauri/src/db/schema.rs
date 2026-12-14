//! SQLite schema and idempotent migrations for AgentDesk.
//!
//! Covers Milestone 1 tables (`agents`, `threads`, `messages`, `activity_log`, `settings`),
//! Milestone 2/3 tables (`channels`, `channel_agent_sessions`, `schedules`, `inbox`),
//! and Milestone 4 tables (`projects`).

use chrono::Utc;
use rusqlite::Connection;

use super::DbResult;

struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "initial_schema",
    sql: r#"
        CREATE TABLE IF NOT EXISTS agents (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            avatar TEXT NOT NULL,
            role_prompt TEXT NOT NULL,
            backend TEXT NOT NULL,
            model TEXT NOT NULL DEFAULT '',
            workspace_path TEXT NOT NULL,
            memory_file_path TEXT NOT NULL,
            tool_config_json TEXT NOT NULL,
            auto_approve_readonly INTEGER NOT NULL DEFAULT 1,
            autonomous_mode INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'idle',
            rate_limit_reset_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS channels (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            agent_ids_json TEXT NOT NULL DEFAULT '[]',
            require_handoff_approval INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS threads (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            kind TEXT NOT NULL DEFAULT 'direct',
            agent_id TEXT REFERENCES agents(id) ON DELETE CASCADE,
            channel_id TEXT REFERENCES channels(id) ON DELETE CASCADE,
            cli_session_id TEXT,
            parent_thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
            unread_count INTEGER NOT NULL DEFAULT 0,
            is_running INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS messages (
            id TEXT PRIMARY KEY,
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            thinking TEXT,
            agent_id TEXT,
            agent_name TEXT,
            backend TEXT,
            attachments_json TEXT NOT NULL DEFAULT '[]',
            tool_calls_json TEXT NOT NULL DEFAULT '[]',
            usage_json TEXT,
            is_error INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS channel_agent_sessions (
            channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            cli_session_id TEXT,
            last_seen_message_id TEXT,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (channel_id, agent_id)
        );

        CREATE TABLE IF NOT EXISTS activity_log (
            id TEXT PRIMARY KEY,
            timestamp TEXT NOT NULL,
            kind TEXT NOT NULL,
            agent_id TEXT,
            agent_name TEXT,
            thread_id TEXT,
            backend TEXT,
            summary TEXT NOT NULL,
            detail_json TEXT,
            input_tokens INTEGER,
            output_tokens INTEGER,
            cost_usd REAL
        );

        CREATE TABLE IF NOT EXISTS schedules (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
            prompt TEXT NOT NULL,
            cron_expr TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            last_run_at TEXT,
            next_run_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS inbox (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            agent_id TEXT,
            thread_id TEXT,
            read INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_threads_agent_id ON threads(agent_id);
        CREATE INDEX IF NOT EXISTS idx_threads_channel_id ON threads(channel_id);
        CREATE INDEX IF NOT EXISTS idx_threads_updated_at ON threads(updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_messages_thread_id ON messages(thread_id);
        CREATE INDEX IF NOT EXISTS idx_activity_log_timestamp ON activity_log(timestamp DESC);
        CREATE INDEX IF NOT EXISTS idx_activity_log_agent_id ON activity_log(agent_id);
        CREATE INDEX IF NOT EXISTS idx_activity_log_thread_id ON activity_log(thread_id);
        CREATE INDEX IF NOT EXISTS idx_activity_log_kind ON activity_log(kind);
        CREATE INDEX IF NOT EXISTS idx_schedules_agent_id ON schedules(agent_id);
        CREATE INDEX IF NOT EXISTS idx_inbox_read_created ON inbox(read, created_at DESC);
    "#,
},
Migration {
    version: 2,
    name: "projects_table",
    sql: r#"
        CREATE TABLE IF NOT EXISTS projects (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            workspace_path TEXT NOT NULL,
            project_prompt TEXT NOT NULL DEFAULT '',
            shared_rules TEXT NOT NULL DEFAULT '',
            allowed_backends_json TEXT NOT NULL DEFAULT '[]',
            lead_backend TEXT NOT NULL,
            lead_model TEXT NOT NULL DEFAULT '',
            lead_agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
            channel_id TEXT REFERENCES channels(id) ON DELETE SET NULL,
            require_team_plan_approval INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_projects_channel_id ON projects(channel_id);
        CREATE INDEX IF NOT EXISTS idx_projects_lead_agent_id ON projects(lead_agent_id);
        CREATE INDEX IF NOT EXISTS idx_projects_created_at ON projects(created_at ASC);
    "#,
}];

/// Configures SQLite connection pragmas (WAL mode, foreign keys, busy timeout).
pub fn configure_connection(conn: &Connection) -> DbResult<()> {
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;
        PRAGMA busy_timeout = 5000;
        ",
    )?;
    Ok(())
}

/// Runs all pending schema migrations idempotently inside transactions.
pub fn run_migrations(conn: &mut Connection) -> DbResult<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at TEXT NOT NULL
        );
        ",
    )?;

    for migration in MIGRATIONS {
        let already_applied: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
            [migration.version],
            |row| row.get(0),
        )?;

        if already_applied {
            continue;
        }

        let tx = conn.transaction()?;
        tx.execute_batch(migration.sql)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![migration.version, migration.name, Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
    }

    Ok(())
}
