//! Thread-safe usage caps and rate-limit pause enforcement.
//!
//! Enforces:
//! - Active subscription CLI concurrency cap (default 2)
//! - App-wide daily scheduled-task cap (default 5/day, API-key banner when > 5)
//! - Per-agent / per-backend rate-limit pause map (`resets_at`, strictly ZERO auto-retry loops)

use chrono::{DateTime, Duration, NaiveDate, Utc};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::models::{BackendKind, ComplianceStatus};

use super::ComplianceError;

pub const DEFAULT_CONCURRENCY_CAP: u32 = 2;
pub const DEFAULT_DAILY_SCHEDULE_CAP: u32 = 5;
pub const API_KEY_BANNER_THRESHOLD: u32 = 5;
/// Bounded fallback pause duration (15 minutes) used when a rate-limit event has no parseable
/// `reset_at` timestamp, ensuring agents are never permanently wedged until app restart.
pub const DEFAULT_RATE_LIMIT_FALLBACK_SECS: i64 = 15 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitPause {
    pub reset_at: Option<DateTime<Utc>>,
    pub reset_at_raw: Option<String>,
    pub backend: Option<BackendKind>,
    pub message: String,
    pub paused_at: DateTime<Utc>,
}

impl RateLimitPause {
    /// Returns the effective UTC timestamp at which this pause expires.
    /// When `reset_at` is `None` (missing or unparseable), falls back to 15 minutes after `paused_at`.
    pub fn effective_reset_at(&self) -> DateTime<Utc> {
        self.reset_at
            .unwrap_or_else(|| self.paused_at + Duration::seconds(DEFAULT_RATE_LIMIT_FALLBACK_SECS))
    }

    pub fn is_expired_at(&self, now: DateTime<Utc>) -> bool {
        now >= self.effective_reset_at()
    }

    /// Returns clean, human-readable reset text (never Rust `Debug` `Some(...)`/`None`).
    /// Falls back to the RFC3339 bounded 15-minute expiry timestamp when no raw reset text is set.
    pub fn display_reset(&self) -> String {
        if let Some(raw) = self
            .reset_at_raw
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            raw.to_string()
        } else if let Some(dt) = self.reset_at {
            dt.to_rfc3339()
        } else {
            self.effective_reset_at().to_rfc3339()
        }
    }
}

#[derive(Debug)]
struct LimiterInner {
    concurrency_cap: u32,
    active_sessions: u32,
    daily_schedule_cap: u32,
    daily_schedule_date: NaiveDate,
    daily_scheduled_runs_used: u32,
    agent_pauses: HashMap<String, RateLimitPause>,
    backend_pauses: HashMap<BackendKind, RateLimitPause>,
}

/// RAII permit representing one active CLI session slot.
/// Dropping the permit automatically releases the concurrency slot.
#[derive(Debug)]
pub struct SessionPermit {
    inner: Arc<Mutex<LimiterInner>>,
    pub agent_id: String,
    pub thread_id: String,
    released: bool,
}

impl SessionPermit {
    /// Explicitly releases the permit early (idempotent).
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut guard = self.inner.lock().unwrap_or_else(|e| {
            tracing::error!("UsageLimiter lock poisoned; recovering");
            e.into_inner()
        });
        guard.active_sessions = guard.active_sessions.saturating_sub(1);
    }
}

impl Drop for SessionPermit {
    fn drop(&mut self) {
        self.release_inner();
    }
}

/// Thread-safe limiter enforcing concurrency caps, daily schedule caps, and rate-limit pauses.
#[derive(Debug, Clone)]
pub struct UsageLimiter {
    inner: Arc<Mutex<LimiterInner>>,
}

impl Default for UsageLimiter {
    fn default() -> Self {
        Self::new(DEFAULT_CONCURRENCY_CAP, DEFAULT_DAILY_SCHEDULE_CAP)
    }
}

impl UsageLimiter {
    pub fn new(concurrency_cap: u32, daily_schedule_cap: u32) -> Self {
        Self {
            inner: Arc::new(Mutex::new(LimiterInner {
                concurrency_cap: concurrency_cap.clamp(1, 10),
                active_sessions: 0,
                daily_schedule_cap: daily_schedule_cap.clamp(1, 20),
                daily_schedule_date: Utc::now().date_naive(),
                daily_scheduled_runs_used: 0,
                agent_pauses: HashMap::new(),
                backend_pauses: HashMap::new(),
            })),
        }
    }

    fn lock_inner(&self) -> MutexGuard<'_, LimiterInner> {
        self.inner.lock().unwrap_or_else(|e| {
            tracing::error!("UsageLimiter lock poisoned; recovering");
            e.into_inner()
        })
    }

    /// Updates caps from persisted `AppSettings`.
    pub fn update_caps(&self, concurrency_cap: u32, daily_schedule_cap: u32) {
        let mut guard = self.lock_inner();
        guard.concurrency_cap = concurrency_cap.clamp(1, 10);
        guard.daily_schedule_cap = daily_schedule_cap.clamp(1, 20);
    }

    /// Attempts to acquire an active CLI session slot for `agent_id` on `thread_id`.
    ///
    /// Fails immediately (no waiting/retry loops) if:
    /// 1. The agent or its backend is currently rate-limit paused.
    /// 2. The concurrency cap is already reached.
    pub fn try_acquire_session(
        &self,
        agent_id: &str,
        backend: Option<BackendKind>,
        thread_id: &str,
    ) -> Result<SessionPermit, ComplianceError> {
        self.try_acquire_session_at(agent_id, backend, thread_id, Utc::now())
    }

    pub fn try_acquire_session_at(
        &self,
        agent_id: &str,
        backend: Option<BackendKind>,
        thread_id: &str,
        now: DateTime<Utc>,
    ) -> Result<SessionPermit, ComplianceError> {
        let mut guard = self.lock_inner();
        Self::prune_expired_pauses(&mut guard, now);

        if let Some(pause) = guard.agent_pauses.get(agent_id) {
            return Err(ComplianceError::AgentRateLimited {
                agent_id: agent_id.to_string(),
                reset_at: Some(pause.display_reset()),
                message: Some(pause.message.clone()),
            });
        }

        if let Some(bk) = backend {
            if let Some(pause) = guard.backend_pauses.get(&bk) {
                return Err(ComplianceError::AgentRateLimited {
                    agent_id: agent_id.to_string(),
                    reset_at: Some(pause.display_reset()),
                    message: Some(pause.message.clone()),
                });
            }
        }

        if guard.active_sessions >= guard.concurrency_cap {
            return Err(ComplianceError::ConcurrencyCapReached {
                active: guard.active_sessions,
                cap: guard.concurrency_cap,
            });
        }

        guard.active_sessions += 1;
        Ok(SessionPermit {
            inner: Arc::clone(&self.inner),
            agent_id: agent_id.to_string(),
            thread_id: thread_id.to_string(),
            released: false,
        })
    }

    /// Consumes one scheduled-task run against today's UTC daily cap.
    /// Automatically resets the counter on UTC date rollover.
    pub fn try_consume_scheduled_run(&self) -> Result<u32, ComplianceError> {
        self.try_consume_scheduled_run_on(Utc::now().date_naive())
    }

    pub fn try_consume_scheduled_run_on(&self, today: NaiveDate) -> Result<u32, ComplianceError> {
        let mut guard = self.lock_inner();
        if guard.daily_schedule_date != today {
            guard.daily_schedule_date = today;
            guard.daily_scheduled_runs_used = 0;
        }
        if guard.daily_scheduled_runs_used >= guard.daily_schedule_cap {
            return Err(ComplianceError::DailyScheduleCapReached {
                used: guard.daily_scheduled_runs_used,
                cap: guard.daily_schedule_cap,
            });
        }
        guard.daily_scheduled_runs_used += 1;
        Ok(guard.daily_scheduled_runs_used)
    }

    /// Refunds one scheduled-task run against today's UTC daily cap (saturating at 0).
    /// Used when a scheduled run fails to start immediately so daily quota is not wasted.
    pub fn refund_scheduled_run(&self) -> u32 {
        self.refund_scheduled_run_on(Utc::now().date_naive())
    }

    pub fn refund_scheduled_run_on(&self, today: NaiveDate) -> u32 {
        let mut guard = self.lock_inner();
        if guard.daily_schedule_date != today {
            guard.daily_schedule_date = today;
            guard.daily_scheduled_runs_used = 0;
            return 0;
        }
        guard.daily_scheduled_runs_used = guard.daily_scheduled_runs_used.saturating_sub(1);
        guard.daily_scheduled_runs_used
    }

    /// Marks an agent as rate-limited until `reset_at` (RFC3339 string or descriptive text).
    /// While paused, all new session attempts for this agent are refused (zero auto-retry loops).
    pub fn pause_agent(
        &self,
        agent_id: &str,
        backend: Option<BackendKind>,
        reset_at: Option<&str>,
        message: impl Into<String>,
    ) {
        self.pause_agent_at(agent_id, backend, reset_at, message, Utc::now());
    }

    pub fn pause_agent_at(
        &self,
        agent_id: &str,
        backend: Option<BackendKind>,
        reset_at: Option<&str>,
        message: impl Into<String>,
        now: DateTime<Utc>,
    ) {
        let parsed = reset_at
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok().map(|dt| dt.with_timezone(&Utc)));
        let pause = RateLimitPause {
            reset_at: parsed,
            reset_at_raw: reset_at.map(|s| s.to_string()),
            backend,
            message: message.into(),
            paused_at: now,
        };
        let mut guard = self.lock_inner();
        guard.agent_pauses.insert(agent_id.to_string(), pause);
    }

    /// Marks an entire backend as rate-limited until `reset_at`.
    pub fn pause_backend(
        &self,
        backend: BackendKind,
        reset_at: Option<&str>,
        message: impl Into<String>,
    ) {
        self.pause_backend_at(backend, reset_at, message, Utc::now());
    }

    pub fn pause_backend_at(
        &self,
        backend: BackendKind,
        reset_at: Option<&str>,
        message: impl Into<String>,
        now: DateTime<Utc>,
    ) {
        let parsed = reset_at
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok().map(|dt| dt.with_timezone(&Utc)));
        let pause = RateLimitPause {
            reset_at: parsed,
            reset_at_raw: reset_at.map(|s| s.to_string()),
            backend: Some(backend),
            message: message.into(),
            paused_at: now,
        };
        let mut guard = self.lock_inner();
        guard.backend_pauses.insert(backend, pause);
    }

    pub fn clear_agent_pause(&self, agent_id: &str) {
        let mut guard = self.lock_inner();
        guard.agent_pauses.remove(agent_id);
    }

    pub fn clear_backend_pause(&self, backend: BackendKind) {
        let mut guard = self.lock_inner();
        guard.backend_pauses.remove(&backend);
    }

    /// Returns the active pause for `agent_id` (or its `backend`), automatically clearing expired pauses.
    pub fn get_pause(
        &self,
        agent_id: &str,
        backend: Option<BackendKind>,
    ) -> Option<RateLimitPause> {
        self.get_pause_at(agent_id, backend, Utc::now())
    }

    pub fn get_pause_at(
        &self,
        agent_id: &str,
        backend: Option<BackendKind>,
        now: DateTime<Utc>,
    ) -> Option<RateLimitPause> {
        let mut guard = self.lock_inner();
        Self::prune_expired_pauses(&mut guard, now);

        if let Some(pause) = guard.agent_pauses.get(agent_id) {
            return Some(pause.clone());
        }
        if let Some(bk) = backend {
            if let Some(pause) = guard.backend_pauses.get(&bk) {
                return Some(pause.clone());
            }
        }
        None
    }

    pub fn active_sessions(&self) -> u32 {
        self.lock_inner().active_sessions
    }

    pub fn daily_scheduled_runs_used(&self) -> u32 {
        let mut guard = self.lock_inner();
        let today = Utc::now().date_naive();
        if guard.daily_schedule_date != today {
            guard.daily_schedule_date = today;
            guard.daily_scheduled_runs_used = 0;
        }
        guard.daily_scheduled_runs_used
    }

    /// Returns a snapshot suitable for IPC (`get_compliance_status`).
    pub fn status(&self) -> ComplianceStatus {
        let now = Utc::now();
        let mut guard = self.lock_inner();
        Self::prune_expired_pauses(&mut guard, now);

        let today = now.date_naive();
        if guard.daily_schedule_date != today {
            guard.daily_schedule_date = today;
            guard.daily_scheduled_runs_used = 0;
        }

        let mut rate_limited_agents: HashMap<String, String> = guard
            .agent_pauses
            .iter()
            .map(|(k, v)| (k.clone(), v.display_reset()))
            .collect();

        for (bk, pause) in &guard.backend_pauses {
            rate_limited_agents.insert(format!("backend:{}", bk.as_str()), pause.display_reset());
        }

        ComplianceStatus {
            active_sessions: guard.active_sessions,
            concurrency_cap: guard.concurrency_cap,
            daily_scheduled_runs_used: guard.daily_scheduled_runs_used,
            daily_schedule_cap: guard.daily_schedule_cap,
            show_api_key_banner: guard.daily_schedule_cap > API_KEY_BANNER_THRESHOLD,
            rate_limited_agents,
        }
    }

    fn prune_expired_pauses(guard: &mut LimiterInner, now: DateTime<Utc>) {
        guard.agent_pauses.retain(|_, pause| !pause.is_expired_at(now));
        guard
            .backend_pauses
            .retain(|_, pause| !pause.is_expired_at(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn test_concurrency_cap_and_raii_release() {
        let limiter = UsageLimiter::default();
        assert_eq!(limiter.status().concurrency_cap, 2);

        let p1 = limiter
            .try_acquire_session("agent-1", Some(BackendKind::ClaudeCode), "t1")
            .unwrap();
        let p2 = limiter
            .try_acquire_session("agent-2", Some(BackendKind::ClaudeCode), "t2")
            .unwrap();
        assert_eq!(limiter.active_sessions(), 2);

        // 3rd concurrent session is rejected immediately
        let err = limiter
            .try_acquire_session("agent-3", Some(BackendKind::ClaudeCode), "t3")
            .unwrap_err();
        assert!(matches!(
            err,
            ComplianceError::ConcurrencyCapReached { active: 2, cap: 2 }
        ));

        // Dropping p1 frees a slot
        drop(p1);
        assert_eq!(limiter.active_sessions(), 1);
        let p3 = limiter
            .try_acquire_session("agent-3", Some(BackendKind::ClaudeCode), "t3")
            .unwrap();
        assert_eq!(limiter.active_sessions(), 2);

        p2.release();
        p3.release();
        assert_eq!(limiter.active_sessions(), 0);
    }

    #[test]
    fn test_daily_schedule_cap_rollover_and_api_key_banner() {
        let limiter = UsageLimiter::default();
        let day1 = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let day2 = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();

        assert!(!limiter.status().show_api_key_banner);

        for i in 1..=5 {
            assert_eq!(limiter.try_consume_scheduled_run_on(day1).unwrap(), i);
        }

        // 6th run on same day fails
        let err = limiter.try_consume_scheduled_run_on(day1).unwrap_err();
        assert!(matches!(
            err,
            ComplianceError::DailyScheduleCapReached { used: 5, cap: 5 }
        ));

        // Next UTC day resets counter
        assert_eq!(limiter.try_consume_scheduled_run_on(day2).unwrap(), 1);

        // Raising daily cap above 5 activates API-key recommendation banner
        limiter.update_caps(2, 10);
        assert!(limiter.status().show_api_key_banner);
    }

    #[test]
    fn test_rate_limit_pause_refuses_runs_until_reset() {
        let limiter = UsageLimiter::default();
        let now = Utc::now();
        let future_reset = (now + Duration::minutes(30)).to_rfc3339();

        limiter.pause_agent(
            "agent-1",
            Some(BackendKind::ClaudeCode),
            Some(&future_reset),
            "Claude Code usage limit reached",
        );

        // Refuses runs while paused (no retry loop)
        let err = limiter
            .try_acquire_session_at("agent-1", Some(BackendKind::ClaudeCode), "t1", now)
            .unwrap_err();
        assert!(matches!(
            err,
            ComplianceError::AgentRateLimited { ref agent_id, .. } if agent_id == "agent-1"
        ));

        // Other agents unaffected
        let _p_other = limiter
            .try_acquire_session_at("agent-2", Some(BackendKind::ClaudeCode), "t2", now)
            .unwrap();

        // Status exposes paused agent
        assert!(limiter.status().rate_limited_agents.contains_key("agent-1"));

        // After reset time passes, pause automatically clears
        let after_reset = now + Duration::minutes(31);
        let _p_resumed = limiter
            .try_acquire_session_at("agent-1", Some(BackendKind::ClaudeCode), "t1", after_reset)
            .unwrap();
        assert!(limiter
            .get_pause_at("agent-1", Some(BackendKind::ClaudeCode), after_reset)
            .is_none());
    }

    #[test]
    fn test_backend_wide_rate_limit_pause() {
        let limiter = UsageLimiter::default();
        let now = Utc::now();
        let future_reset = (now + Duration::hours(1)).to_rfc3339();

        limiter.pause_backend(
            BackendKind::Agy,
            Some(&future_reset),
            "Antigravity quota exceeded",
        );

        let err = limiter
            .try_acquire_session_at("agent-agy", Some(BackendKind::Agy), "t1", now)
            .unwrap_err();
        assert!(matches!(err, ComplianceError::AgentRateLimited { .. }));

        // Different backend still works
        let _ok = limiter
            .try_acquire_session_at("agent-claude", Some(BackendKind::ClaudeCode), "t2", now)
            .unwrap();

        limiter.clear_backend_pause(BackendKind::Agy);
        let _ok2 = limiter
            .try_acquire_session_at("agent-agy", Some(BackendKind::Agy), "t1", now)
            .unwrap();
    }

    #[test]
    fn test_rate_limit_fallback_expiry_when_reset_at_none_or_unparseable() {
        let limiter = UsageLimiter::default();
        let t0 = Utc::now();

        // 1. reset_at == None should NOT wedge agent forever; auto-expires at 15 minutes
        limiter.pause_agent_at(
            "agent-no-reset",
            Some(BackendKind::Agy),
            None,
            "Quota exceeded",
            t0,
        );

        let pause = limiter
            .get_pause_at("agent-no-reset", Some(BackendKind::Agy), t0)
            .expect("pause should be active immediately");
        assert!(pause.reset_at.is_none());
        let displayed = pause.display_reset();
        assert!(!displayed.contains("Some(") && !displayed.contains("None"));
        assert!(!displayed.contains("manual_resume_required"));
        assert!(DateTime::parse_from_rfc3339(&displayed).is_ok());

        // Still paused at 14m59s
        let almost = t0 + Duration::seconds(DEFAULT_RATE_LIMIT_FALLBACK_SECS - 1);
        assert!(!pause.is_expired_at(almost));
        assert!(limiter
            .try_acquire_session_at("agent-no-reset", Some(BackendKind::Agy), "t1", almost)
            .is_err());

        // Expired at 15m00s
        let expired = t0 + Duration::seconds(DEFAULT_RATE_LIMIT_FALLBACK_SECS);
        assert!(pause.is_expired_at(expired));
        let _permit = limiter
            .try_acquire_session_at("agent-no-reset", Some(BackendKind::Agy), "t1", expired)
            .expect("pause with None reset_at must auto-expire after 15m fallback");
        assert!(limiter
            .get_pause_at("agent-no-reset", Some(BackendKind::Agy), expired)
            .is_none());

        // 2. Unparseable non-RFC3339 reset_at string preserves clean display text and also expires at 15m
        limiter.pause_agent_at(
            "agent-raw-reset",
            Some(BackendKind::GeminiCli),
            Some("in a few minutes"),
            "Too many requests",
            t0,
        );
        let raw_pause = limiter
            .get_pause_at("agent-raw-reset", Some(BackendKind::GeminiCli), t0)
            .expect("pause should be active");
        assert!(raw_pause.reset_at.is_none());
        assert_eq!(raw_pause.display_reset(), "in a few minutes");
        assert!(!raw_pause.is_expired_at(almost));
        assert!(raw_pause.is_expired_at(expired));
        assert!(limiter
            .get_pause_at("agent-raw-reset", Some(BackendKind::GeminiCli), expired)
            .is_none());
    }

    #[test]
    fn test_refund_scheduled_run_and_saturation() {
        let limiter = UsageLimiter::default();
        let day1 = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let day2 = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();

        assert_eq!(limiter.refund_scheduled_run_on(day1), 0);
        assert_eq!(limiter.try_consume_scheduled_run_on(day1).unwrap(), 1);
        assert_eq!(limiter.try_consume_scheduled_run_on(day1).unwrap(), 2);

        // Refunding decrements cleanly and saturates at 0
        assert_eq!(limiter.refund_scheduled_run_on(day1), 1);
        assert_eq!(limiter.refund_scheduled_run_on(day1), 0);
        assert_eq!(limiter.refund_scheduled_run_on(day1), 0);

        // Can still consume full cap of 5 after refunding failed starts
        for i in 1..=5 {
            assert_eq!(limiter.try_consume_scheduled_run_on(day1).unwrap(), i);
        }
        assert!(limiter.try_consume_scheduled_run_on(day1).is_err());

        // Refund frees 1 slot so next run succeeds
        assert_eq!(limiter.refund_scheduled_run_on(day1), 4);
        assert_eq!(limiter.try_consume_scheduled_run_on(day1).unwrap(), 5);

        // Refund on next day resets cleanly to 0
        assert_eq!(limiter.refund_scheduled_run_on(day2), 0);

        // Current-day convenience method works without panicking
        let _ = limiter.try_consume_scheduled_run().unwrap();
        assert_eq!(limiter.refund_scheduled_run(), 0);
    }

    #[test]
    fn test_compliance_error_display_messages_clean_and_actionable() {
        let cap_msg = ComplianceError::ConcurrencyCapReached { active: 2, cap: 2 }.to_string();
        assert!(cap_msg.contains("2/2 active sessions"));
        assert!(cap_msg.contains("Settings"));
        assert!(cap_msg.to_lowercase().contains("stop"));

        let rl_some = ComplianceError::AgentRateLimited {
            agent_id: "agent-1".to_string(),
            reset_at: Some("2026-12-08T12:00:00Z".to_string()),
            message: Some("Quota reached.".to_string()),
        }
        .to_string();
        assert!(!rl_some.contains("Some("));
        assert!(!rl_some.contains("None"));
        assert!(rl_some.contains("2026-12-08T12:00:00Z"));
        assert!(rl_some.contains("Quota reached."));

        let rl_none = ComplianceError::AgentRateLimited {
            agent_id: "agent-2".to_string(),
            reset_at: None,
            message: None,
        }
        .to_string();
        assert!(!rl_none.contains("Some("));
        assert!(!rl_none.contains("None"));
        assert!(rl_none.contains("15 minutes"));
    }

    #[test]
    fn test_usage_limiter_recovers_from_poisoned_lock() {
        let limiter = UsageLimiter::default();
        let inner_clone = Arc::clone(&limiter.inner);

        let handle = std::thread::spawn(move || {
            let _guard = inner_clone.lock().unwrap();
            panic!("intentional lock poison for test");
        });
        assert!(handle.join().is_err());

        // All operations must recover instead of panicking on poisoned mutex
        assert_eq!(limiter.active_sessions(), 0);
        limiter.update_caps(3, 6);
        assert_eq!(limiter.status().concurrency_cap, 3);

        let permit = limiter
            .try_acquire_session("agent-1", Some(BackendKind::ClaudeCode), "t1")
            .unwrap();
        assert_eq!(limiter.active_sessions(), 1);
        drop(permit);
        assert_eq!(limiter.active_sessions(), 0);

        assert_eq!(limiter.try_consume_scheduled_run().unwrap(), 1);
        assert_eq!(limiter.refund_scheduled_run(), 0);
        limiter.pause_agent("agent-1", None, None, "limit");
        assert!(limiter.get_pause("agent-1", None).is_some());
        limiter.clear_agent_pause("agent-1");
        assert!(limiter.get_pause("agent-1", None).is_none());
    }
}
