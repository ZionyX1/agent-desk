use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{oneshot, watch, RwLock};
use uuid::Uuid;

use crate::backends::keychain::SecretStore;
use crate::backends::{BackendManager, ComplianceCheckFn};
use crate::compliance::{self, UsageLimiter};
use crate::db::Database;
use crate::models::{
    ActivityKind, ActivityLogEntry, AppSettings, ChannelHandoffRequest, InboxItem, TeamPlanProposal,
};

/// Pending agent-to-agent handoff awaiting user confirmation.
pub struct PendingHandoffEntry {
    pub request: ChannelHandoffRequest,
    pub tx: oneshot::Sender<bool>,
}

/// Tracks an active turn event pump keyed by `thread_id` so retries/stops can await
/// full pump exit (including `SessionPermit` release) and a dying pump can never
/// clobber a newly started run's state.
pub struct ActiveTurnPump {
    pub run_id: Uuid,
    pub done_rx: watch::Receiver<bool>,
}

/// Tracks an active shared-channel orchestration keyed by canonical `thread_id`
/// with a unique `run_id` so a dying orchestration can never cancel or clear state
/// belonging to a newly started channel run.
pub struct ActiveChannelRun {
    pub run_id: Uuid,
    pub cancel_tx: watch::Sender<bool>,
    pub done_rx: watch::Receiver<bool>,
}

/// Shared application state managed by Tauri.
#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub limiter: UsageLimiter,
    pub backends: Arc<BackendManager>,
    pub settings: Arc<RwLock<AppSettings>>,
    /// Thread IDs created via `fork_thread` whose first turn should pass `--fork-session`.
    pub forked_pending_threads: Arc<RwLock<HashSet<String>>>,
    /// Pending channel handoff requests keyed by `request_id`.
    pub pending_handoffs: Arc<RwLock<HashMap<String, PendingHandoffEntry>>>,
    /// Pending project team plan proposals keyed by `request_id`.
    pub pending_team_plans: Arc<RwLock<HashMap<String, TeamPlanProposal>>>,
    /// Active shared-channel orchestration handles keyed by canonical `thread_id`.
    pub channel_cancel_tokens: Arc<RwLock<HashMap<String, ActiveChannelRun>>>,
    /// Active turn event pumps keyed by `thread_id` (direct, scheduled, and channel agent turns).
    pub active_turn_pumps: Arc<RwLock<HashMap<String, ActiveTurnPump>>>,
    /// Cancellation broadcast for the background cron scheduler loop (signaled on Quit/Exit).
    pub scheduler_cancel_tx: watch::Sender<bool>,
    /// Agents the user paused: no new turns start until resumed (running turns finish).
    pub paused_agents: Arc<std::sync::Mutex<HashSet<String>>>,
}

impl AppState {
    /// Initializes production application state backed by SQLite in the standard OS app-data directory.
    pub fn new() -> Result<Self, String> {
        let db = Database::open_default().map_err(|e| format!("Failed to open database: {e}"))?;
        Ok(Self::with_database(db))
    }

    /// Initializes an ephemeral in-memory fallback state when opening the persistent SQLite database
    /// fails, seeding a visible unread Inbox warning + Activity Log error so the user immediately
    /// knows changes will not be saved across restarts.
    pub fn new_in_memory_fallback(reason: &str) -> Self {
        let db = Database::open_in_memory().expect("in-memory SQLite database must open");
        let state = Self::with_database(db);
        let now = Utc::now().to_rfc3339();
        let body = format!(
            "AgentDesk could not open its persistent SQLite database ({reason}) and fell back to temporary in-memory storage. Changes made in this session will NOT be saved when you quit. Check disk permissions and free space, then restart AgentDesk."
        );
        let _ = state.db.insert_inbox_item(&InboxItem {
            id: Uuid::new_v4().to_string(),
            kind: "error".to_string(),
            title: "Database fallback: running in temporary in-memory mode".to_string(),
            body: body.clone(),
            agent_id: None,
            thread_id: None,
            read: false,
            created_at: now.clone(),
        });
        let _ = state.db.insert_activity(&ActivityLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now,
            kind: ActivityKind::Error,
            agent_id: None,
            agent_name: None,
            thread_id: None,
            backend: None,
            summary: body,
            detail: None,
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
        });
        state
    }

    /// Initializes application state with an explicit `Database` instance (used by production & tests).
    pub fn with_database(db: Database) -> Self {
        let compliance_check: ComplianceCheckFn = Arc::new(|ws: &Path, tool: &str, input| {
            compliance::check_tool_input_compliance(ws, tool, input).map_err(|e| e.to_string())
        });
        let backends = Arc::new(BackendManager::new(compliance_check));
        Self::build_with_parts(db, backends)
    }

    /// Initializes application state with an explicit `Database` and `SecretStore` (for deterministic tests).
    pub fn with_database_and_secret_store(db: Database, secret_store: Arc<dyn SecretStore>) -> Self {
        let compliance_check: ComplianceCheckFn = Arc::new(|ws: &Path, tool: &str, input| {
            compliance::check_tool_input_compliance(ws, tool, input).map_err(|e| e.to_string())
        });
        let backends = Arc::new(BackendManager::with_secret_store(
            compliance_check,
            secret_store,
        ));
        Self::build_with_parts(db, backends)
    }

    fn build_with_parts(db: Database, backends: Arc<BackendManager>) -> Self {
        // Clear any stale `is_running = 1` thread flags and stale non-Idle agent statuses
        // (`running`, `waiting_approval`, `rate_limited`) left behind by an unclean crash or restart.
        if let Ok(threads) = db.list_threads(None) {
            for thread in threads {
                if thread.is_running {
                    let _ = db.update_thread_running(&thread.id, false);
                }
            }
        }
        let _ = db.reset_stale_agent_statuses();

        let settings = db.get_settings().unwrap_or_default();
        let limiter = UsageLimiter::new(settings.concurrency_cap, settings.daily_schedule_cap);
        backends.set_api_key_adapter_enabled(settings.api_key_adapter_enabled);
        crate::backends::set_stream_idle_timeout_secs(settings.stream_idle_timeout_secs);
        crate::backends::set_automated_mode(settings.automated_mode);

        let (scheduler_cancel_tx, _) = watch::channel(false);

        Self {
            db,
            limiter,
            backends,
            settings: Arc::new(RwLock::new(settings)),
            forked_pending_threads: Arc::new(RwLock::new(HashSet::new())),
            pending_handoffs: Arc::new(RwLock::new(HashMap::new())),
            pending_team_plans: Arc::new(RwLock::new(HashMap::new())),
            channel_cancel_tokens: Arc::new(RwLock::new(HashMap::new())),
            active_turn_pumps: Arc::new(RwLock::new(HashMap::new())),
            scheduler_cancel_tx,
            paused_agents: Arc::new(std::sync::Mutex::new(HashSet::new())),
        }
    }

    /// Single entry point for starting a CLI turn: refuses agents the user paused, then applies
    /// the concurrency cap and rate-limit pauses.
    pub fn acquire_session(
        &self,
        agent: &crate::models::Agent,
        thread_id: &str,
    ) -> Result<compliance::SessionPermit, compliance::ComplianceError> {
        if self.is_agent_paused(&agent.id) {
            return Err(compliance::ComplianceError::AgentPausedByUser {
                agent_name: agent.name.clone(),
            });
        }
        self.limiter
            .try_acquire_session(&agent.id, Some(agent.backend), thread_id)
    }

    pub fn is_agent_paused(&self, agent_id: &str) -> bool {
        self.paused_agents
            .lock()
            .map(|set| set.contains(agent_id))
            .unwrap_or(false)
    }

    /// Pauses (`true`) or resumes (`false`) an agent. Returns the new paused state.
    pub fn set_agent_paused(&self, agent_id: &str, paused: bool) -> bool {
        if let Ok(mut set) = self.paused_agents.lock() {
            if paused {
                set.insert(agent_id.to_string());
            } else {
                set.remove(agent_id);
            }
        }
        self.is_agent_paused(agent_id)
    }

    /// Synchronizes in-memory settings, `UsageLimiter` caps, and optional API-key adapter toggle.
    pub async fn sync_settings(&self, settings: AppSettings) {
        self.limiter
            .update_caps(settings.concurrency_cap, settings.daily_schedule_cap);
        self.backends
            .set_api_key_adapter_enabled(settings.api_key_adapter_enabled);
        crate::backends::set_stream_idle_timeout_secs(settings.stream_idle_timeout_secs);
        crate::backends::set_automated_mode(settings.automated_mode);
        let mut guard = self.settings.write().await;
        *guard = settings;
    }

    /// Subscribes a receiver for background scheduler shutdown notifications.
    pub fn subscribe_scheduler_cancel(&self) -> watch::Receiver<bool> {
        self.scheduler_cancel_tx.subscribe()
    }

    /// Signals the background scheduler loop to exit cleanly.
    pub fn stop_scheduler(&self) {
        let _ = self.scheduler_cancel_tx.send(true);
    }

    // ------------------------------------------------------------------------
    // Active Turn Pump Lifecycle (run_id-guarded)
    // ------------------------------------------------------------------------

    /// Registers a new active turn pump for `thread_id`, returning its unique `run_id`
    /// and a `done_tx` sender that MUST be signaled (`true`) after the pump releases its
    /// `SessionPermit` and finalizes state.
    pub async fn register_turn_pump(&self, thread_id: &str) -> (Uuid, watch::Sender<bool>) {
        let run_id = Uuid::new_v4();
        let (done_tx, done_rx) = watch::channel(false);
        self.active_turn_pumps
            .write()
            .await
            .insert(thread_id.to_string(), ActiveTurnPump { run_id, done_rx });
        (run_id, done_tx)
    }

    /// Finalizes a turn pump for `thread_id` ONLY if `run_id` still matches the latest
    /// registered pump. Returns `true` when this pump is still current (safe to clear
    /// `thread.is_running` and finalize `agent.status`), or `false` if a newer run has
    /// superseded it.
    pub async fn finish_turn_pump(&self, thread_id: &str, run_id: Uuid) -> bool {
        let mut map = self.active_turn_pumps.write().await;
        if map
            .get(thread_id)
            .map(|entry| entry.run_id == run_id)
            .unwrap_or(false)
        {
            map.remove(thread_id);
            true
        } else {
            false
        }
    }

    /// Returns `true` if `thread_id` currently has a registered active turn pump.
    pub async fn has_active_turn_pump(&self, thread_id: &str) -> bool {
        self.active_turn_pumps.read().await.contains_key(thread_id)
    }

    /// Waits (up to `timeout`) for the currently registered turn pump on `thread_id`
    /// to finish exiting and release its `SessionPermit`.
    pub async fn wait_for_turn_pump_exit(&self, thread_id: &str, timeout: Duration) {
        let maybe_rx = self
            .active_turn_pumps
            .read()
            .await
            .get(thread_id)
            .map(|entry| entry.done_rx.clone());
        if let Some(mut rx) = maybe_rx {
            if !*rx.borrow() {
                let _ = tokio::time::timeout(timeout, rx.wait_for(|done| *done)).await;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Active Shared-Channel Orchestration Lifecycle (run_id-guarded)
    // ------------------------------------------------------------------------

    /// Atomically registers a new shared-channel orchestration for `thread_id`.
    /// Returns `Err(())` if another orchestration is already active on `thread_id`.
    pub async fn register_channel_run(
        &self,
        thread_id: &str,
    ) -> Result<(Uuid, watch::Receiver<bool>, watch::Sender<bool>), ()> {
        let mut map = self.channel_cancel_tokens.write().await;
        if map.contains_key(thread_id) {
            return Err(());
        }
        let run_id = Uuid::new_v4();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);
        map.insert(
            thread_id.to_string(),
            ActiveChannelRun {
                run_id,
                cancel_tx,
                done_rx,
            },
        );
        Ok((run_id, cancel_rx, done_tx))
    }

    /// Returns `true` if `thread_id` currently has an active shared-channel orchestration.
    pub async fn has_active_channel_run(&self, thread_id: &str) -> bool {
        self.channel_cancel_tokens
            .read()
            .await
            .contains_key(thread_id)
    }

    /// Waits (up to `timeout`) for any active shared-channel orchestration on `thread_id` to exit.
    pub async fn wait_for_channel_run_exit(&self, thread_id: &str, timeout: Duration) {
        let maybe_rx = self
            .channel_cancel_tokens
            .read()
            .await
            .get(thread_id)
            .map(|entry| entry.done_rx.clone());
        if let Some(mut rx) = maybe_rx {
            if !*rx.borrow() {
                let _ = tokio::time::timeout(timeout, rx.wait_for(|done| *done)).await;
            }
        }
    }

    /// Finalizes a shared-channel orchestration ONLY if its `run_id` still matches the active
    /// entry in `channel_cancel_tokens`. Returns `(was_current, cancelled_handoffs)`:
    /// - When `was_current == true`, the token was removed and any leftover pending handoffs
    ///   were cancelled; caller should clear `thread.is_running = false`.
    /// - When `was_current == false`, a newer channel run has superseded this one (or it was
    ///   already cancelled by `stop_thread`), so neither the newer run's token, nor its pending
    ///   handoffs, nor `thread.is_running` are touched.
    pub async fn finish_channel_run(
        &self,
        thread_id: &str,
        channel_id: Option<&str>,
        run_id: Uuid,
    ) -> (bool, Vec<ChannelHandoffRequest>) {
        let removed = {
            let mut map = self.channel_cancel_tokens.write().await;
            if map
                .get(thread_id)
                .map(|entry| entry.run_id == run_id)
                .unwrap_or(false)
            {
                map.remove(thread_id)
            } else {
                None
            }
        };

        let Some(entry) = removed else {
            return (false, Vec::new());
        };

        let _ = entry.cancel_tx.send(true);
        let cancelled = self.drain_pending_handoffs(thread_id, channel_id).await;
        (true, cancelled)
    }

    async fn drain_pending_handoffs(
        &self,
        thread_id: &str,
        channel_id: Option<&str>,
    ) -> Vec<ChannelHandoffRequest> {
        let mut map = self.pending_handoffs.write().await;
        let keys_to_remove: Vec<String> = map
            .iter()
            .filter(|(_, entry)| {
                entry.request.thread_id == thread_id
                    || channel_id
                        .map(|cid| entry.request.channel_id == cid)
                        .unwrap_or(false)
            })
            .map(|(k, _)| k.clone())
            .collect();

        let mut cancelled = Vec::with_capacity(keys_to_remove.len());
        for key in keys_to_remove {
            if let Some(entry) = map.remove(&key) {
                let _ = entry.tx.send(false);
                cancelled.push(entry.request);
            }
        }
        cancelled
    }

    /// Registers a pending channel handoff and returns a receiver for the user's decision.
    pub async fn register_pending_handoff(
        &self,
        request: ChannelHandoffRequest,
    ) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        let request_id = request.request_id.clone();
        self.pending_handoffs
            .write()
            .await
            .insert(request_id, PendingHandoffEntry { request, tx });
        rx
    }

    /// Resolves a pending channel handoff by `request_id`.
    pub async fn resolve_pending_handoff(
        &self,
        request_id: &str,
        approve: bool,
    ) -> Result<ChannelHandoffRequest, String> {
        let entry = self
            .pending_handoffs
            .write()
            .await
            .remove(request_id)
            .ok_or_else(|| format!("Handoff request `{request_id}` not found or already resolved"))?;
        let _ = entry.tx.send(approve);
        Ok(entry.request)
    }

    /// Lists pending handoffs (optionally filtered by `channel_id`), ordered oldest first.
    pub async fn list_pending_handoffs(
        &self,
        channel_id: Option<&str>,
    ) -> Vec<ChannelHandoffRequest> {
        let map = self.pending_handoffs.read().await;
        let mut items: Vec<ChannelHandoffRequest> = map
            .values()
            .filter(|entry| match channel_id {
                Some(cid) => entry.request.channel_id == cid,
                None => true,
            })
            .map(|entry| entry.request.clone())
            .collect();
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        items
    }

    /// Cancels an active shared-channel orchestration loop for `thread_id` and rejects any
    /// matching pending handoff requests. Returns `(cancelled_requests, done_rx)` so callers
    /// that need to await orchestration exit can wait on `done_rx`.
    pub async fn cancel_channel_orchestration_with_rx(
        &self,
        thread_id: &str,
        channel_id: Option<&str>,
    ) -> (Vec<ChannelHandoffRequest>, Option<watch::Receiver<bool>>) {
        let done_rx = if let Some(entry) = self.channel_cancel_tokens.write().await.remove(thread_id)
        {
            let _ = entry.cancel_tx.send(true);
            Some(entry.done_rx)
        } else {
            None
        };

        let cancelled = self.drain_pending_handoffs(thread_id, channel_id).await;
        (cancelled, done_rx)
    }

    /// Cancels an active shared-channel orchestration loop for `thread_id` and rejects any
    /// matching pending handoff requests. Returns the cancelled requests for event emission.
    pub async fn cancel_channel_orchestration(
        &self,
        thread_id: &str,
        channel_id: Option<&str>,
    ) -> Vec<ChannelHandoffRequest> {
        self.cancel_channel_orchestration_with_rx(thread_id, channel_id)
            .await
            .0
    }

    /// Cancels all active shared-channel orchestration loops and pending handoffs (used on Quit).
    pub async fn cancel_all_channels(&self) {
        let tokens: Vec<watch::Sender<bool>> = self
            .channel_cancel_tokens
            .write()
            .await
            .drain()
            .map(|(_, entry)| entry.cancel_tx)
            .collect();
        for tx in tokens {
            let _ = tx.send(true);
        }

        let entries: Vec<PendingHandoffEntry> = self
            .pending_handoffs
            .write()
            .await
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        for entry in entries {
            let _ = entry.tx.send(false);
        }

        self.pending_team_plans.write().await.clear();
    }

    /// Registers a pending project team plan proposal keyed by `request_id`.
    pub async fn register_pending_team_plan(&self, proposal: TeamPlanProposal) {
        let request_id = proposal.request_id.clone();
        self.pending_team_plans
            .write()
            .await
            .insert(request_id, proposal);
    }

    /// Removes and returns a pending project team plan proposal by `request_id`.
    pub async fn take_pending_team_plan(
        &self,
        request_id: &str,
    ) -> Result<TeamPlanProposal, String> {
        self.pending_team_plans
            .write()
            .await
            .remove(request_id)
            .ok_or_else(|| {
                format!("Team plan proposal `{request_id}` not found or already resolved")
            })
    }

    /// Lists pending project team plan proposals (optionally filtered by `project_id`), ordered oldest first.
    pub async fn list_pending_team_plans(
        &self,
        project_id: Option<&str>,
    ) -> Vec<TeamPlanProposal> {
        let map = self.pending_team_plans.read().await;
        let mut items: Vec<TeamPlanProposal> = map
            .values()
            .filter(|proposal| match project_id {
                Some(pid) => proposal.project_id == pid,
                None => true,
            })
            .cloned()
            .collect();
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        items
    }

    /// Clears and returns all pending team plan proposals for a given `project_id`.
    pub async fn clear_pending_team_plans_for_project(
        &self,
        project_id: &str,
    ) -> Vec<TeamPlanProposal> {
        let mut map = self.pending_team_plans.write().await;
        let keys: Vec<String> = map
            .iter()
            .filter(|(_, proposal)| proposal.project_id == project_id)
            .map(|(k, _)| k.clone())
            .collect();
        let mut removed = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(proposal) = map.remove(&key) {
                removed.push(proposal);
            }
        }
        removed
    }

    /// Clears and returns all pending team plan proposals authored by `agent_id`.
    pub async fn clear_pending_team_plans_for_agent(
        &self,
        agent_id: &str,
    ) -> Vec<TeamPlanProposal> {
        let mut map = self.pending_team_plans.write().await;
        let keys: Vec<String> = map
            .iter()
            .filter(|(_, proposal)| proposal.lead_agent_id == agent_id)
            .map(|(k, _)| k.clone())
            .collect();
        let mut removed = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(proposal) = map.remove(&key) {
                removed.push(proposal);
            }
        }
        removed
    }
}

#[cfg(test)]
mod pause_tests {
    use super::*;
    use crate::models::{Agent, AgentStatus, AgentToolConfig, BackendKind};

    #[test]
    fn paused_agent_cannot_start_a_turn_until_resumed() {
        let state = AppState::with_database(Database::open_in_memory().unwrap());
        let agent = Agent {
            id: "a1".into(),
            name: "agy Implementer · T-002".into(),
            avatar: String::new(),
            role_prompt: String::new(),
            backend: BackendKind::Agy,
            model: String::new(),
            workspace_path: "/tmp".into(),
            memory_file_path: String::new(),
            tool_config: AgentToolConfig::default(),
            auto_approve_readonly: true,
            autonomous_mode: false,
            status: AgentStatus::Idle,
            rate_limit_reset_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert!(state.set_agent_paused("a1", true));
        assert!(matches!(
            state.acquire_session(&agent, "t1"),
            Err(compliance::ComplianceError::AgentPausedByUser { .. })
        ));
        assert!(!state.set_agent_paused("a1", false));
        let permit = state.acquire_session(&agent, "t1").expect("runs after resume");
        drop(permit);
    }
}
