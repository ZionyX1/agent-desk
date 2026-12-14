//! Optional direct API-key backend adapter (OFF by default).
//!
//! Supports direct API access with the user's own keys stored in the OS Keychain
//! ([`crate::backends::keychain::SecretStore`]):
//! - Anthropic Console API (`https://api.anthropic.com/v1/messages`, SSE streaming)
//! - Google AI Studio API (`https://generativelanguage.googleapis.com/v1beta/models/<model>:streamGenerateContent?alt=sse`)
//!
//! Compliance invariants:
//! - OFF by default (`enabled: Arc<AtomicBool>` synced from `AppSettings.api_key_adapter_enabled`).
//! - NEVER reads CLI OAuth/subscription credentials (`~/.claude/*`, `~/.gemini/*`, `~/.antigravity/*`).
//! - API keys are passed strictly via stdin (`curl -K -`), NEVER in process argv or temp files.
//! - Pauses immediately on HTTP 429 / rate-limit errors with zero automatic retry loops.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value as JsonValue};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch, Mutex, RwLock};
use uuid::Uuid;

use crate::backends::format_exit_code;
use crate::backends::keychain::{get_api_key_async, list_api_key_statuses_async, SecretStore};
use crate::backends::{BackendAdapter, BackendError, ComplianceCheckFn, TurnHandle, TurnRequest};
use crate::models::{
    ApiKeyProvider, ApprovalDecision, BackendKind, BackendStatus, Message, MessageRole,
    StreamEvent, ToolApprovalRequest, UsageInfo,
};

pub const API_KEY_DOCS_URL: &str = "https://console.anthropic.com";
pub const ANTHROPIC_MESSAGES_URL: &str = "https://api.anthropic.com/v1/messages";
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";
const HTTP_STATUS_MARKER: &str = "__AGENTDESK_HTTP_STATUS__:";
const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(6);
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

pub const DEFAULT_API_KEY_MODELS: &[&str] = &[
    "claude-sonnet-4-5-20250929",
    "claude-opus-4-5-20251101",
    "claude-haiku-4-5-20251001",
    "gemini-2.5-pro",
    "gemini-2.5-flash",
];

// ============================================================================
// Provider Routing, Request Builders & SSE Parsers (Pure, Unit-Tested)
// ============================================================================

/// Selects the API-key provider based on the requested model name.
pub fn resolve_provider_for_model(model: &str) -> (ApiKeyProvider, String) {
    let trimmed = model.trim();
    if trimmed.is_empty() || trimmed == "default" {
        return (
            ApiKeyProvider::Anthropic,
            DEFAULT_API_KEY_MODELS[0].to_string(),
        );
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("gemini") || lower.starts_with("models/gemini") {
        let clean = trimmed.strip_prefix("models/").unwrap_or(trimmed);
        (ApiKeyProvider::GoogleAiStudio, clean.to_string())
    } else {
        (ApiKeyProvider::Anthropic, trimmed.to_string())
    }
}

/// Builds the Google AI Studio SSE streaming endpoint URL for `model`.
pub fn google_ai_stream_url(model: &str) -> String {
    format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:streamGenerateContent?alt=sse",
        model
    )
}

/// Builds Anthropic Messages API SSE request JSON body.
pub fn build_anthropic_request_body(
    model: &str,
    role_prompt: &str,
    user_prompt: &str,
) -> JsonValue {
    let mut body = json!({
        "model": model,
        "max_tokens": 4096,
        "stream": true,
        "messages": [
            {
                "role": "user",
                "content": user_prompt
            }
        ]
    });
    let sys = role_prompt.trim();
    if !sys.is_empty() {
        body["system"] = json!(sys);
    }
    body
}

/// Builds Google AI Studio `streamGenerateContent` JSON body.
pub fn build_google_ai_request_body(role_prompt: &str, user_prompt: &str) -> JsonValue {
    let mut body = json!({
        "contents": [
            {
                "role": "user",
                "parts": [
                    { "text": user_prompt }
                ]
            }
        ]
    });
    let sys = role_prompt.trim();
    if !sys.is_empty() {
        body["systemInstruction"] = json!({
            "parts": [
                { "text": sys }
            ]
        });
    }
    body
}

#[derive(Debug, Clone, PartialEq)]
pub enum ApiKeyStreamChunk {
    TextDelta(String),
    ThinkingDelta(String),
    UsageDelta {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cache_read_tokens: Option<u64>,
        cache_write_tokens: Option<u64>,
    },
    Error {
        message: String,
        is_rate_limit: bool,
    },
}

/// Parses a single SSE `data: ...` payload from Anthropic Messages API.
pub fn parse_anthropic_sse_data(data: &str) -> Option<ApiKeyStreamChunk> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return None;
    }
    let val: JsonValue = serde_json::from_str(trimmed).ok()?;
    let ev_type = val.get("type").and_then(|v| v.as_str())?;

    match ev_type {
        "message_start" => {
            let u = val.get("message")?.get("usage")?;
            Some(ApiKeyStreamChunk::UsageDelta {
                input_tokens: u.get("input_tokens").and_then(|v| v.as_u64()),
                output_tokens: u.get("output_tokens").and_then(|v| v.as_u64()),
                cache_read_tokens: u.get("cache_read_input_tokens").and_then(|v| v.as_u64()),
                cache_write_tokens: u
                    .get("cache_creation_input_tokens")
                    .and_then(|v| v.as_u64()),
            })
        }
        "content_block_delta" => {
            let delta = val.get("delta")?;
            match delta.get("type").and_then(|v| v.as_str()) {
                Some("text_delta") => {
                    let text = delta.get("text").and_then(|v| v.as_str())?.to_string();
                    Some(ApiKeyStreamChunk::TextDelta(text))
                }
                Some("thinking_delta") => {
                    let th = delta.get("thinking").and_then(|v| v.as_str())?.to_string();
                    Some(ApiKeyStreamChunk::ThinkingDelta(th))
                }
                _ => None,
            }
        }
        "message_delta" => {
            let u = val.get("usage")?;
            Some(ApiKeyStreamChunk::UsageDelta {
                input_tokens: u.get("input_tokens").and_then(|v| v.as_u64()),
                output_tokens: u.get("output_tokens").and_then(|v| v.as_u64()),
                cache_read_tokens: None,
                cache_write_tokens: None,
            })
        }
        "error" => {
            let err = val.get("error").unwrap_or(&JsonValue::Null);
            let err_type = err.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let message = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Anthropic API error")
                .to_string();
            let is_rate_limit = err_type.contains("rate_limit")
                || err_type.contains("overloaded")
                || message.to_ascii_lowercase().contains("rate limit");
            Some(ApiKeyStreamChunk::Error {
                message,
                is_rate_limit,
            })
        }
        _ => None,
    }
}

/// Parses a single SSE `data: ...` payload from Google AI Studio (`streamGenerateContent?alt=sse`).
pub fn parse_google_ai_sse_data(data: &str) -> Vec<ApiKeyStreamChunk> {
    let mut chunks = Vec::new();
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return chunks;
    }
    let Ok(val) = serde_json::from_str::<JsonValue>(trimmed) else {
        return chunks;
    };

    if let Some(err) = val.get("error") {
        let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        let status = err.get("status").and_then(|v| v.as_str()).unwrap_or("");
        let message = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Google AI Studio API error")
            .to_string();
        let is_rate_limit = code == 429
            || status.eq_ignore_ascii_case("RESOURCE_EXHAUSTED")
            || message.to_ascii_lowercase().contains("quota")
            || message.to_ascii_lowercase().contains("rate limit");
        chunks.push(ApiKeyStreamChunk::Error {
            message,
            is_rate_limit,
        });
        return chunks;
    }

    if let Some(parts) = val
        .get("candidates")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|c0| c0.get("content"))
        .and_then(|ct| ct.get("parts"))
        .and_then(|p| p.as_array())
    {
        for part in parts {
            let is_thought = part
                .get("thought")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                if !text.is_empty() {
                    if is_thought {
                        chunks.push(ApiKeyStreamChunk::ThinkingDelta(text.to_string()));
                    } else {
                        chunks.push(ApiKeyStreamChunk::TextDelta(text.to_string()));
                    }
                }
            }
        }
    }

    if let Some(um) = val.get("usageMetadata") {
        chunks.push(ApiKeyStreamChunk::UsageDelta {
            input_tokens: um.get("promptTokenCount").and_then(|v| v.as_u64()),
            output_tokens: um.get("candidatesTokenCount").and_then(|v| v.as_u64()),
            cache_read_tokens: um.get("cachedContentTokenCount").and_then(|v| v.as_u64()),
            cache_write_tokens: None,
        });
    }

    chunks
}

/// Escapes a string value for a `curl -K -` config file double-quoted parameter.
pub fn escape_curl_config_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// Builds a `curl -K -` stdin config containing URL, headers (with API key), and JSON body
/// so secrets NEVER appear in argv or temp files.
pub fn build_curl_stdin_config(req: &HttpStreamRequest) -> String {
    let mut cfg = String::new();
    cfg.push_str("request = \"POST\"\n");
    cfg.push_str(&format!("url = \"{}\"\n", escape_curl_config_value(&req.url)));
    for (k, v) in &req.headers {
        cfg.push_str(&format!(
            "header = \"{}: {}\"\n",
            escape_curl_config_value(k),
            escape_curl_config_value(v)
        ));
    }
    cfg.push_str(&format!(
        "data-raw = \"{}\"\n",
        escape_curl_config_value(&req.body_json)
    ));
    cfg
}

// ============================================================================
// Streaming HTTP Transport Abstraction (Curl in Production, Mock in Tests)
// ============================================================================

#[derive(Debug, Clone)]
pub struct HttpStreamRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpStreamResponse {
    pub status: u16,
    pub retry_after_iso: Option<String>,
}

/// Parses an HTTP `Retry-After` or rate-limit reset header value (delta seconds,
/// RFC3339 timestamp, or HTTP-date / RFC2822) into a normalized RFC3339 UTC string.
pub fn parse_retry_after_header(value: &str) -> Option<String> {
    parse_retry_after_header_at(value, Utc::now())
}

pub fn parse_retry_after_header_at(value: &str, now: DateTime<Utc>) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 1. Delta seconds (e.g. "120" or "45s")
    let secs_candidate = trimmed.strip_suffix('s').unwrap_or(trimmed).trim();
    if let Ok(secs) = secs_candidate.parse::<i64>() {
        if secs > 0 {
            let clamped = secs.min(86_400 * 7);
            let target = now + chrono::Duration::seconds(clamped);
            return Some(target.to_rfc3339_opts(SecondsFormat::Secs, true));
        }
    }
    // 2. Floating-point delta seconds (e.g. "12.5s" from Google retryDelay)
    if let Ok(secs_f) = secs_candidate.parse::<f64>() {
        if secs_f.is_finite() && secs_f > 0.0 {
            let clamped = (secs_f.ceil() as i64).clamp(1, 86_400 * 7);
            let target = now + chrono::Duration::seconds(clamped);
            return Some(target.to_rfc3339_opts(SecondsFormat::Secs, true));
        }
    }
    // 3. RFC3339 timestamp (e.g. Anthropic `anthropic-ratelimit-requests-reset`)
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(
            dt.with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::Secs, true),
        );
    }
    // 4. HTTP-date / RFC2822 (e.g. "Tue, 08 Dec 2026 10:30:00 GMT")
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(
            dt.with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::Secs, true),
        );
    }
    None
}

#[async_trait]
pub trait HttpStreamTransport: Send + Sync {
    async fn stream_post(
        &self,
        request: HttpStreamRequest,
        line_tx: mpsc::UnboundedSender<String>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<HttpStreamResponse, String>;
}

/// Production streaming transport using system `curl -sS -N -i --http1.1 -K -`.
#[derive(Debug, Default, Clone, Copy)]
pub struct CurlStreamTransport;

#[async_trait]
impl HttpStreamTransport for CurlStreamTransport {
    async fn stream_post(
        &self,
        request: HttpStreamRequest,
        line_tx: mpsc::UnboundedSender<String>,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<HttpStreamResponse, String> {
        let mut cmd = Command::new("curl");
        cmd.args([
            "-sS",
            "-N",
            "-i",
            "--http1.1",
            "-w",
            &format!("\n{}%{{http_code}}\n", HTTP_STATUS_MARKER),
            "-K",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn curl for API-key request: {}", e))?;

        let cfg = build_curl_stdin_config(&request);
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(cfg.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }

        let Some(stdout) = child.stdout.take() else {
            terminate_child(&mut child).await;
            return Err("curl stdout unavailable".to_string());
        };
        let stderr_handle = child.stderr.take().map(|mut stderr| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 2048];
                while let Ok(n) = stderr.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() < 16 * 1024 {
                        let take = (16 * 1024 - buf.len()).min(n);
                        buf.extend_from_slice(&chunk[..take]);
                    }
                }
                String::from_utf8_lossy(&buf).trim().to_string()
            })
        });

        let mut lines = BufReader::new(stdout).lines();
        let mut http_status: u16 = 0;
        let mut in_headers = true;
        let mut header_block_status: Option<u16> = None;
        let mut retry_after_header: Option<String> = None;
        let mut rl_reset_header: Option<String> = None;

        loop {
            let idle_sleep = tokio::time::sleep(STREAM_IDLE_TIMEOUT);
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        terminate_child(&mut child).await;
                        return Err("cancelled".to_string());
                    }
                }
                _ = idle_sleep => {
                    terminate_child(&mut child).await;
                    return Err(format!(
                        "API-key streaming request timed out after {}s with no response data.",
                        STREAM_IDLE_TIMEOUT.as_secs()
                    ));
                }
                next = lines.next_line() => {
                    match next {
                        Ok(Some(line)) => {
                            if let Some(code_str) = line.strip_prefix(HTTP_STATUS_MARKER) {
                                if let Ok(code) = code_str.trim().parse::<u16>() {
                                    http_status = code;
                                }
                                continue;
                            }
                            if in_headers {
                                let trimmed = line.trim_end_matches('\r');
                                if trimmed.starts_with("HTTP/") {
                                    header_block_status = trimmed
                                        .split_whitespace()
                                        .nth(1)
                                        .and_then(|s| s.parse::<u16>().ok());
                                    continue;
                                }
                                if trimmed.is_empty() {
                                    if matches!(header_block_status, Some(100..=199)) {
                                        header_block_status = None;
                                    } else {
                                        in_headers = false;
                                    }
                                    continue;
                                }
                                if let Some((name, val)) = trimmed.split_once(':') {
                                    match name.trim().to_ascii_lowercase().as_str() {
                                        "retry-after" => {
                                            retry_after_header = Some(val.trim().to_string());
                                        }
                                        "anthropic-ratelimit-requests-reset"
                                        | "anthropic-ratelimit-tokens-reset"
                                        | "x-ratelimit-reset" => {
                                            if rl_reset_header.is_none() {
                                                rl_reset_header = Some(val.trim().to_string());
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            } else {
                                let _ = line_tx.send(line);
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            terminate_child(&mut child).await;
                            return Err(format!("Error reading SSE stream: {}", e));
                        }
                    }
                }
            }
        }

        let exit_status = match tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.wait()).await {
            Ok(Ok(st)) => Some(st.code()),
            Ok(Err(_)) => None,
            Err(_) => {
                terminate_child(&mut child).await;
                None
            }
        };

        if http_status == 0 {
            let err_msg = match stderr_handle {
                Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default(),
                None => String::new(),
            };
            if !err_msg.is_empty() {
                return Err(format!("API-key HTTP request failed: {}", err_msg));
            }
            let exit_detail = exit_status
                .map(|c| format!(" ({})", format_exit_code(c)))
                .unwrap_or_default();
            return Err(format!(
                "API-key HTTP request failed before receiving a response (HTTP status 0{}). Check network connectivity and TLS/proxy settings.",
                exit_detail
            ));
        }

        let retry_after_iso = retry_after_header
            .as_deref()
            .and_then(parse_retry_after_header)
            .or_else(|| rl_reset_header.as_deref().and_then(parse_retry_after_header));

        Ok(HttpStreamResponse {
            status: http_status,
            retry_after_iso,
        })
    }
}

// ============================================================================
// ApiKeyAdapter Implementation
// ============================================================================

struct ActiveRun {
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

struct DoneGuard {
    done_tx: watch::Sender<bool>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    thread_id: String,
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        if let Ok(mut runs) = self.active_runs.try_lock() {
            runs.remove(&self.thread_id);
        } else {
            let active_runs = Arc::clone(&self.active_runs);
            let thread_id = self.thread_id.clone();
            tokio::spawn(async move {
                active_runs.lock().await.remove(&thread_id);
            });
        }
        let _ = self.done_tx.send(true);
    }
}

#[derive(Debug, Clone, Default)]
struct CachedRateLimit {
    reset_at: Option<String>,
    message: Option<String>,
    recorded_at: Option<DateTime<Utc>>,
}

impl CachedRateLimit {
    fn is_active(&self) -> bool {
        if self.message.is_none() && self.reset_at.is_none() {
            return false;
        }
        if let Some(ref iso) = self.reset_at {
            if let Ok(dt) = DateTime::parse_from_rfc3339(iso) {
                return dt.with_timezone(&Utc) > Utc::now();
            }
        }
        self.recorded_at
            .map(|t| Utc::now().signed_duration_since(t).num_seconds() < 300)
            .unwrap_or(false)
    }
}

pub struct ApiKeyAdapter {
    enabled: Arc<AtomicBool>,
    secret_store: Arc<dyn SecretStore>,
    transport: Arc<dyn HttpStreamTransport>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    rate_limit: Arc<RwLock<CachedRateLimit>>,
}

impl ApiKeyAdapter {
    /// Creates an `ApiKeyAdapter` (OFF by default per DESIGN.md §2.4).
    pub fn new(secret_store: Arc<dyn SecretStore>) -> Self {
        Self::with_transport_and_store(secret_store, Arc::new(CurlStreamTransport), false)
    }

    pub fn with_transport_and_store(
        secret_store: Arc<dyn SecretStore>,
        transport: Arc<dyn HttpStreamTransport>,
        enabled: bool,
    ) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
            secret_store,
            transport,
            active_runs: Arc::new(Mutex::new(HashMap::new())),
            rate_limit: Arc::new(RwLock::new(CachedRateLimit::default())),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn secret_store(&self) -> Arc<dyn SecretStore> {
        Arc::clone(&self.secret_store)
    }
}

#[async_trait]
impl BackendAdapter for ApiKeyAdapter {
    fn kind(&self) -> BackendKind {
        BackendKind::ApiKey
    }

    fn display_name(&self) -> &'static str {
        "Direct API Key (Optional)"
    }

    async fn detect_status(&self) -> BackendStatus {
        let enabled = self.is_enabled();
        let (statuses, keychain_err) =
            match list_api_key_statuses_async(Arc::clone(&self.secret_store)).await {
                Ok(s) => (s, None),
                Err(e) => (Vec::new(), Some(e)),
            };
        let configured_providers: Vec<&str> = statuses
            .iter()
            .filter(|s| s.configured)
            .map(|s| match s.provider {
                ApiKeyProvider::Anthropic => "Anthropic",
                ApiKeyProvider::GoogleAiStudio => "Google AI Studio",
            })
            .collect();

        let authenticated = enabled && !configured_providers.is_empty();
        let auth_account_label = if configured_providers.is_empty() {
            None
        } else {
            Some(configured_providers.join(" + "))
        };

        let rl = self.rate_limit.read().await.clone();
        let rate_limited = rl.is_active();

        let error = if !enabled {
            Some("Optional adapter is off by default; enable it in Settings -> API Keys.".to_string())
        } else if let Some(err) = keychain_err {
            Some(err)
        } else if configured_providers.is_empty() {
            Some("No API key stored in OS Keychain; add a key in Settings -> API Keys.".to_string())
        } else {
            None
        };

        BackendStatus {
            backend: BackendKind::ApiKey,
            display_name: self.display_name().to_string(),
            installed: enabled,
            binary_path: Some("OS Keychain".to_string()),
            version: Some("Direct SSE".to_string()),
            authenticated,
            auth_account_label,
            rate_limited,
            rate_limit_reset_at: if rate_limited { rl.reset_at } else { None },
            rate_limit_message: if rate_limited { rl.message } else { None },
            install_command: "Enable API-Key Adapter & add a key in Settings -> API Keys"
                .to_string(),
            docs_url: API_KEY_DOCS_URL.to_string(),
            error,
        }
    }

    async fn list_models(&self) -> Vec<String> {
        DEFAULT_API_KEY_MODELS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    async fn start_turn(
        &self,
        request: TurnRequest,
        event_tx: mpsc::UnboundedSender<StreamEvent>,
        _compliance_check: ComplianceCheckFn,
    ) -> Result<TurnHandle, BackendError> {
        if !self.is_enabled() {
            return Err(BackendError::ProtocolError(
                "Optional API-Key adapter is disabled. Enable it in Settings -> API Keys."
                    .to_string(),
            ));
        }

        let (provider, resolved_model) = resolve_provider_for_model(&request.agent.model);
        let api_key = get_api_key_async(Arc::clone(&self.secret_store), provider)
            .await
            .map_err(BackendError::ProtocolError)?
            .ok_or_else(|| {
                BackendError::ProtocolError(format!(
                    "No {} key configured in OS Keychain. Add your key in Settings -> API Keys.",
                    provider.display_label()
                ))
            })?;

        let thread_id = request.thread_id.clone();
        let agent_id = request.agent.id.clone();
        let message_id = request
            .assistant_message_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);

        {
            let mut runs = self.active_runs.lock().await;
            if runs.contains_key(&thread_id) {
                return Err(BackendError::AlreadyRunning(thread_id));
            }
            runs.insert(
                thread_id.clone(),
                ActiveRun {
                    cancel_tx,
                    done_rx,
                },
            );
        }

        let transport = Arc::clone(&self.transport);
        let active_runs = Arc::clone(&self.active_runs);
        let rate_limit = Arc::clone(&self.rate_limit);
        let msg_id_clone = message_id.clone();

        let guard_runs = Arc::clone(&self.active_runs);
        let guard_tid = thread_id.clone();

        tokio::spawn(async move {
            let _done_guard = DoneGuard {
                done_tx,
                active_runs: guard_runs,
                thread_id: guard_tid,
            };
            run_api_key_turn(
                provider,
                resolved_model,
                api_key,
                request,
                msg_id_clone,
                event_tx,
                transport,
                active_runs,
                rate_limit,
                cancel_rx,
            )
            .await;
        });

        Ok(TurnHandle {
            thread_id,
            agent_id,
            message_id,
            backend: BackendKind::ApiKey,
        })
    }

    async fn respond_approval(&self, decision: ApprovalDecision) -> Result<(), BackendError> {
        Err(BackendError::ApprovalNotFound(decision.request_id))
    }

    async fn list_pending_approvals(&self, _thread_id: Option<&str>) -> Vec<ToolApprovalRequest> {
        Vec::new()
    }

    async fn cancel_run(&self, thread_id: &str) -> Result<(), BackendError> {
        let run = {
            let runs = self.active_runs.lock().await;
            runs.get(thread_id)
                .map(|r| (r.cancel_tx.clone(), r.done_rx.clone()))
        };

        if let Some((tx, mut done_rx)) = run {
            let _ = tx.send(true);
            let _ = tokio::time::timeout(
                CANCEL_WAIT_TIMEOUT,
                done_rx.wait_for(|&finished| finished),
            )
            .await;
        }
        Ok(())
    }

    async fn cancel_all(&self) {
        let runs: Vec<(watch::Sender<bool>, watch::Receiver<bool>)> = {
            let map = self.active_runs.lock().await;
            map.values()
                .map(|r| (r.cancel_tx.clone(), r.done_rx.clone()))
                .collect()
        };

        for (tx, _) in &runs {
            let _ = tx.send(true);
        }

        let mut join_set = tokio::task::JoinSet::new();
        for (_, mut done_rx) in runs {
            join_set.spawn(async move {
                let _ = done_rx.wait_for(|&finished| finished).await;
            });
        }
        let _ = tokio::time::timeout(CANCEL_WAIT_TIMEOUT, async move {
            while join_set.join_next().await.is_some() {}
        })
        .await;
    }

    async fn open_login_terminal(&self) -> Result<(), BackendError> {
        Err(BackendError::TerminalLaunchFailed(
            "Direct API-Key adapter uses OS Keychain keys; configure them in Settings -> API Keys."
                .to_string(),
        ))
    }

    async fn active_run_count(&self) -> usize {
        self.active_runs.lock().await.len()
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_api_key_turn(
    provider: ApiKeyProvider,
    model: String,
    api_key: String,
    request: TurnRequest,
    message_id: String,
    event_tx: mpsc::UnboundedSender<StreamEvent>,
    transport: Arc<dyn HttpStreamTransport>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    rate_limit: Arc<RwLock<CachedRateLimit>>,
    cancel_rx: watch::Receiver<bool>,
) {
    let thread_id = request.thread_id.clone();
    let agent = &request.agent;

    let mut prompt_text = request.user_prompt.clone();
    if !request.attachments.is_empty() {
        prompt_text.push_str("\n\n[Attached files]\n");
        for att in &request.attachments {
            prompt_text.push_str(&format!("- {} ({})\n", att.original_name, att.stored_path));
        }
    }

    let http_req = match provider {
        ApiKeyProvider::Anthropic => HttpStreamRequest {
            url: ANTHROPIC_MESSAGES_URL.to_string(),
            headers: vec![
                ("content-type".to_string(), "application/json".to_string()),
                ("x-api-key".to_string(), api_key),
                (
                    "anthropic-version".to_string(),
                    ANTHROPIC_API_VERSION.to_string(),
                ),
            ],
            body_json: build_anthropic_request_body(&model, &agent.role_prompt, &prompt_text)
                .to_string(),
        },
        ApiKeyProvider::GoogleAiStudio => HttpStreamRequest {
            url: google_ai_stream_url(&model),
            headers: vec![
                ("content-type".to_string(), "application/json".to_string()),
                ("x-goog-api-key".to_string(), api_key),
            ],
            body_json: build_google_ai_request_body(&agent.role_prompt, &prompt_text).to_string(),
        },
    };

    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
    let transport_cancel = cancel_rx.clone();
    let transport_handle =
        tokio::spawn(async move { transport.stream_post(http_req, line_tx, transport_cancel).await });

    let mut accumulated_text = String::new();
    let mut accumulated_thinking = String::new();
    let mut usage = UsageInfo::default();
    let mut saw_usage = false;
    let mut raw_error_body = String::new();
    let mut sse_error: Option<(String, bool)> = None;

    while let Some(line) = line_rx.recv().await {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') || trimmed.starts_with("event:") {
            continue;
        }
        if let Some(data) = trimmed.strip_prefix("data:") {
            let chunks: Vec<ApiKeyStreamChunk> = match provider {
                ApiKeyProvider::Anthropic => parse_anthropic_sse_data(data).into_iter().collect(),
                ApiKeyProvider::GoogleAiStudio => parse_google_ai_sse_data(data),
            };
            for chunk in chunks {
                match chunk {
                    ApiKeyStreamChunk::TextDelta(delta) => {
                        if !delta.is_empty() {
                            accumulated_text.push_str(&delta);
                            let _ = event_tx.send(StreamEvent::TextDelta {
                                thread_id: thread_id.clone(),
                                agent_id: agent.id.clone(),
                                message_id: message_id.clone(),
                                delta,
                            });
                        }
                    }
                    ApiKeyStreamChunk::ThinkingDelta(delta) => {
                        if !delta.is_empty() {
                            accumulated_thinking.push_str(&delta);
                            let _ = event_tx.send(StreamEvent::ThinkingDelta {
                                thread_id: thread_id.clone(),
                                agent_id: agent.id.clone(),
                                message_id: message_id.clone(),
                                delta,
                            });
                        }
                    }
                    ApiKeyStreamChunk::UsageDelta {
                        input_tokens,
                        output_tokens,
                        cache_read_tokens,
                        cache_write_tokens,
                    } => {
                        saw_usage = true;
                        if let Some(i) = input_tokens {
                            usage.input_tokens = i;
                        }
                        if let Some(o) = output_tokens {
                            usage.output_tokens = o;
                        }
                        if cache_read_tokens.is_some() {
                            usage.cache_read_tokens = cache_read_tokens;
                        }
                        if cache_write_tokens.is_some() {
                            usage.cache_write_tokens = cache_write_tokens;
                        }
                    }
                    ApiKeyStreamChunk::Error {
                        message,
                        is_rate_limit,
                    } => {
                        sse_error = Some((message, is_rate_limit));
                    }
                }
            }
        } else if raw_error_body.len() < 4096 {
            raw_error_body.push_str(trimmed);
        }
    }

    let transport_res = transport_handle
        .await
        .unwrap_or_else(|e| Err(format!("Transport task failed: {}", e)));

    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let final_usage = if saw_usage { Some(usage) } else { None };

    if *cancel_rx.borrow() {
        if !accumulated_text.trim().is_empty() {
            let message = Message {
                id: message_id,
                thread_id: thread_id.clone(),
                role: MessageRole::Assistant,
                content: accumulated_text,
                thinking: if accumulated_thinking.is_empty() {
                    None
                } else {
                    Some(accumulated_thinking)
                },
                agent_id: Some(agent.id.clone()),
                agent_name: Some(agent.name.clone()),
                backend: Some(BackendKind::ApiKey),
                attachments: Vec::new(),
                tool_calls: Vec::new(),
                usage: final_usage.clone(),
                is_error: false,
                created_at: now,
            };
            let _ = event_tx.send(StreamEvent::TurnCompleted {
                thread_id: thread_id.clone(),
                agent_id: agent.id.clone(),
                message,
                usage: final_usage,
                cli_session_id: None,
            });
        }
        let _ = event_tx.send(StreamEvent::TurnStopped {
            thread_id: thread_id.clone(),
            agent_id: agent.id.clone(),
            reason: "Stopped by user".to_string(),
        });
        active_runs.lock().await.remove(&thread_id);
        return;
    }

    let mut error_detail: Option<(String, bool, Option<String>)> =
        sse_error.map(|(m, rl)| (m, rl, None));
    let json_retry_after = extract_json_retry_after(&raw_error_body);

    match transport_res {
        Ok(resp) if resp.status == 429 => {
            let reset_at = resp.retry_after_iso.or(json_retry_after);
            let parsed_msg = extract_json_error_message(&raw_error_body);
            let msg = match (&parsed_msg, &reset_at) {
                (Some(detail), Some(reset)) => format!(
                    "{} returned HTTP 429 rate limit ({detail}). Resets at {reset}. Agent paused (no automatic retries).",
                    provider.display_label()
                ),
                (Some(detail), None) => format!(
                    "{} returned HTTP 429 rate limit ({detail}). Agent paused (no automatic retries).",
                    provider.display_label()
                ),
                (None, Some(reset)) => format!(
                    "{} returned HTTP 429 rate limit. Resets at {reset}. Agent paused (no automatic retries).",
                    provider.display_label()
                ),
                (None, None) => format!(
                    "{} returned HTTP 429 rate limit. Agent paused (no automatic retries).",
                    provider.display_label()
                ),
            };
            error_detail = Some((msg, true, reset_at));
        }
        Ok(resp) if resp.status == 0 => {
            if error_detail.is_none() {
                error_detail = Some((
                    format!(
                        "{} HTTP request failed with status 0 (no HTTP response received). Check network connectivity and API endpoint.",
                        provider.display_label()
                    ),
                    false,
                    None,
                ));
            }
        }
        Ok(resp) if !(200..300).contains(&resp.status) => {
            if error_detail.is_none() {
                let parsed_msg = extract_json_error_message(&raw_error_body).unwrap_or_else(|| {
                    format!("{} returned HTTP {}", provider.display_label(), resp.status)
                });
                let is_rl = resp.status == 429
                    || parsed_msg.to_ascii_lowercase().contains("rate limit")
                    || parsed_msg.to_ascii_lowercase().contains("quota");
                let formatted = if resp.status == 401 || resp.status == 403 {
                    format!(
                        "{parsed_msg}. Check or update your {} key in Settings -> API Keys.",
                        provider.display_label()
                    )
                } else {
                    parsed_msg
                };
                let reset_at = if is_rl {
                    resp.retry_after_iso.or(json_retry_after)
                } else {
                    None
                };
                error_detail = Some((formatted, is_rl, reset_at));
            }
        }
        Ok(resp) => {
            if let Some((_, true, ref mut reset_at)) = error_detail {
                if reset_at.is_none() {
                    *reset_at = resp.retry_after_iso.or(json_retry_after);
                }
            }
        }
        Err(e) => {
            if error_detail.is_none() {
                error_detail = Some((e, false, None));
            }
        }
    }

    if let Some((err_msg, is_rate_limit, reset_at)) = error_detail {
        if is_rate_limit {
            {
                let mut rl = rate_limit.write().await;
                rl.reset_at = reset_at.clone();
                rl.message = Some(err_msg.clone());
                rl.recorded_at = Some(Utc::now());
            }
            let _ = event_tx.send(StreamEvent::RateLimited {
                thread_id: thread_id.clone(),
                agent_id: agent.id.clone(),
                backend: BackendKind::ApiKey,
                reset_at,
                message: err_msg.clone(),
            });
        }
        let _ = event_tx.send(StreamEvent::Error {
            thread_id: thread_id.clone(),
            agent_id: agent.id.clone(),
            message: err_msg.clone(),
        });

        let content = if accumulated_text.trim().is_empty() {
            err_msg
        } else {
            format!("{}\n\n[Error: {}]", accumulated_text.trim_end(), err_msg)
        };
        let message = Message {
            id: message_id,
            thread_id: thread_id.clone(),
            role: MessageRole::Assistant,
            content,
            thinking: if accumulated_thinking.is_empty() {
                None
            } else {
                Some(accumulated_thinking)
            },
            agent_id: Some(agent.id.clone()),
            agent_name: Some(agent.name.clone()),
            backend: Some(BackendKind::ApiKey),
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            usage: final_usage.clone(),
            is_error: true,
            created_at: now,
        };
        let _ = event_tx.send(StreamEvent::TurnCompleted {
            thread_id: thread_id.clone(),
            agent_id: agent.id.clone(),
            message,
            usage: final_usage,
            cli_session_id: None,
        });
    } else {
        let message = Message {
            id: message_id,
            thread_id: thread_id.clone(),
            role: MessageRole::Assistant,
            content: accumulated_text,
            thinking: if accumulated_thinking.is_empty() {
                None
            } else {
                Some(accumulated_thinking)
            },
            agent_id: Some(agent.id.clone()),
            agent_name: Some(agent.name.clone()),
            backend: Some(BackendKind::ApiKey),
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            usage: final_usage.clone(),
            is_error: false,
            created_at: now,
        };
        let _ = event_tx.send(StreamEvent::TurnCompleted {
            thread_id: thread_id.clone(),
            agent_id: agent.id.clone(),
            message,
            usage: final_usage,
            cli_session_id: None,
        });
    }

    active_runs.lock().await.remove(&thread_id);
}

fn extract_json_error_message(raw: &str) -> Option<String> {
    let val: JsonValue = serde_json::from_str(raw).ok()?;
    val.get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
        .map(String::from)
}

fn extract_json_retry_after(raw: &str) -> Option<String> {
    let val: JsonValue = serde_json::from_str(raw).ok()?;
    // Google AI Studio error.details[].retryDelay (e.g. "45s")
    if let Some(details) = val
        .get("error")
        .and_then(|e| e.get("details"))
        .and_then(|d| d.as_array())
    {
        for item in details {
            if let Some(delay) = item.get("retryDelay").and_then(|v| v.as_str()) {
                if let Some(iso) = parse_retry_after_header(delay) {
                    return Some(iso);
                }
            }
        }
    }
    None
}

async fn terminate_child(child: &mut Child) {
    #[cfg(target_os = "windows")]
    {
        if let Some(pid) = child.id() {
            crate::backends::kill_process_tree(pid);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

// ============================================================================
// Unit & Mock-Transport Async Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::keychain::{set_api_key, MemorySecretStore};
    use crate::backends::permissive_compliance_check;
    use crate::models::{Agent, AgentStatus, AgentToolConfig};

    struct MockTransport {
        status: u16,
        retry_after_iso: Option<String>,
        lines: Vec<String>,
    }

    #[async_trait]
    impl HttpStreamTransport for MockTransport {
        async fn stream_post(
            &self,
            _request: HttpStreamRequest,
            line_tx: mpsc::UnboundedSender<String>,
            _cancel_rx: watch::Receiver<bool>,
        ) -> Result<HttpStreamResponse, String> {
            for l in &self.lines {
                let _ = line_tx.send(l.clone());
            }
            Ok(HttpStreamResponse {
                status: self.status,
                retry_after_iso: self.retry_after_iso.clone(),
            })
        }
    }

    fn sample_api_agent(model: &str) -> Agent {
        Agent {
            id: "a-api".into(),
            name: "Direct API".into(),
            avatar: "🔑".into(),
            role_prompt: "Be concise.".into(),
            backend: BackendKind::ApiKey,
            model: model.into(),
            workspace_path: "/tmp".into(),
            memory_file_path: "/tmp/AGENTS.md".into(),
            tool_config: AgentToolConfig::default(),
            auto_approve_readonly: true,
            autonomous_mode: false,
            status: AgentStatus::Idle,
            rate_limit_reset_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn provider_routing_and_sse_parsers_work_for_anthropic_and_google() {
        assert_eq!(
            resolve_provider_for_model("claude-sonnet-4-5-20250929").0,
            ApiKeyProvider::Anthropic
        );
        assert_eq!(
            resolve_provider_for_model("gemini-2.5-pro"),
            (ApiKeyProvider::GoogleAiStudio, "gemini-2.5-pro".to_string())
        );

        let ant_delta = parse_anthropic_sse_data(
            r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hello"}}"#,
        );
        assert_eq!(ant_delta, Some(ApiKeyStreamChunk::TextDelta("Hello".into())));

        let ant_usage = parse_anthropic_sse_data(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":42,"output_tokens":0}}}"#,
        );
        assert!(matches!(
            ant_usage,
            Some(ApiKeyStreamChunk::UsageDelta {
                input_tokens: Some(42),
                ..
            })
        ));

        let g_chunks = parse_google_ai_sse_data(
            r#"{"candidates":[{"content":{"parts":[{"text":"Hi from Gemini"}]}}],"usageMetadata":{"promptTokenCount":15,"candidatesTokenCount":7}}"#,
        );
        assert_eq!(g_chunks.len(), 2);
        assert_eq!(
            g_chunks[0],
            ApiKeyStreamChunk::TextDelta("Hi from Gemini".into())
        );
    }

    #[tokio::test]
    async fn api_key_adapter_blocks_when_disabled_and_streams_when_enabled() {
        let store = Arc::new(MemorySecretStore::new());
        set_api_key(store.as_ref(), ApiKeyProvider::Anthropic, "sk-ant-test-key").unwrap();

        let transport = Arc::new(MockTransport {
            status: 200,
            retry_after_iso: None,
            lines: vec![
                r#"data: {"type":"message_start","message":{"usage":{"input_tokens":20,"output_tokens":0}}}"#.into(),
                r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"Hello "}}"#.into(),
                r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"world!"}}"#.into(),
                r#"data: {"type":"message_delta","usage":{"output_tokens":5}}"#.into(),
            ],
        });

        let adapter = ApiKeyAdapter::with_transport_and_store(store, transport, false);
        assert!(!adapter.is_enabled());

        // OFF by default -> start_turn must reject!
        let (tx0, _rx0) = mpsc::unbounded_channel();
        let disabled_err = adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-disabled".into(),
                    agent: sample_api_agent("claude-sonnet-4-5-20250929"),
                    user_prompt: "Hi".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx0,
                permissive_compliance_check(),
            )
            .await;
        assert!(disabled_err.is_err());

        // Enable adapter -> streams cleanly
        adapter.set_enabled(true);
        let (tx, mut rx) = mpsc::unbounded_channel();
        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-ant".into(),
                    agent: sample_api_agent("claude-sonnet-4-5-20250929"),
                    user_prompt: "Hi".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                permissive_compliance_check(),
            )
            .await
            .unwrap();

        let mut completed = None;
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::TurnCompleted { message, usage, .. } = ev {
                completed = Some((message, usage));
                break;
            }
        }
        let (msg, usage) = completed.unwrap();
        assert!(!msg.is_error);
        assert_eq!(msg.content, "Hello world!");
        assert_eq!(usage.unwrap().input_tokens, 20);
    }

    #[tokio::test]
    async fn api_key_adapter_google_ai_429_pauses_with_rate_limited_event() {
        let store = Arc::new(MemorySecretStore::new());
        set_api_key(store.as_ref(), ApiKeyProvider::GoogleAiStudio, "AIzaTestKey").unwrap();

        let transport = Arc::new(MockTransport {
            status: 429,
            retry_after_iso: Some("2026-12-08T18:00:00Z".into()),
            lines: vec![],
        });
        let adapter = ApiKeyAdapter::with_transport_and_store(store, transport, true);

        let (tx, mut rx) = mpsc::unbounded_channel();
        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-429".into(),
                    agent: sample_api_agent("gemini-2.5-pro"),
                    user_prompt: "Hi".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                permissive_compliance_check(),
            )
            .await
            .unwrap();

        let mut saw_rate_limit = false;
        let mut saw_error_turn = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::RateLimited { backend, .. } => {
                    assert_eq!(backend, BackendKind::ApiKey);
                    saw_rate_limit = true;
                }
                StreamEvent::TurnCompleted { message, .. } => {
                    assert!(message.is_error);
                    saw_error_turn = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_rate_limit);
        assert!(saw_error_turn);
    }

    #[tokio::test]
    async fn api_key_adapter_http_status_zero_fails_with_error_and_parses_retry_after() {
        let store = Arc::new(MemorySecretStore::new());
        set_api_key(store.as_ref(), ApiKeyProvider::Anthropic, "sk-ant-test-key").unwrap();

        // Transport returns HTTP status 0 with empty lines (simulating network/TLS failure with empty stderr)
        let transport = Arc::new(MockTransport {
            status: 0,
            retry_after_iso: None,
            lines: vec![],
        });
        let adapter = ApiKeyAdapter::with_transport_and_store(store, transport, true);

        let (tx, mut rx) = mpsc::unbounded_channel();
        adapter
            .start_turn(
                TurnRequest {
                    thread_id: "t-status-0".into(),
                    agent: sample_api_agent("claude-sonnet-4-5-20250929"),
                    user_prompt: "Hi".into(),
                    attachments: vec![],
                    resume_session_id: None,
                    fork_session: false,
                    assistant_message_id: None,
                },
                tx,
                permissive_compliance_check(),
            )
            .await
            .unwrap();

        let mut saw_error = false;
        let mut completed_msg = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::Error { message, .. } => {
                    assert!(message.contains("status 0"));
                    saw_error = true;
                }
                StreamEvent::TurnCompleted { message, .. } => {
                    completed_msg = Some(message);
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_error, "HTTP status 0 must emit StreamEvent::Error");
        let msg = completed_msg.expect("expected TurnCompleted");
        assert!(
            msg.is_error,
            "HTTP status 0 must NEVER complete with is_error=false"
        );
        assert!(!msg.content.trim().is_empty());

        // Verify Retry-After / reset timestamp parsing across delta-seconds, RFC3339, and HTTP-date
        let fixed_now = DateTime::parse_from_rfc3339("2026-12-08T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            parse_retry_after_header_at("120", fixed_now).as_deref(),
            Some("2026-12-08T10:02:00Z")
        );
        assert_eq!(
            parse_retry_after_header_at("12.2s", fixed_now).as_deref(),
            Some("2026-12-08T10:00:13Z")
        );
        assert_eq!(
            parse_retry_after_header_at("2026-12-08T10:15:00Z", fixed_now).as_deref(),
            Some("2026-12-08T10:15:00Z")
        );
        assert_eq!(
            parse_retry_after_header_at("Tue, 08 Dec 2026 10:30:00 GMT", fixed_now).as_deref(),
            Some("2026-12-08T10:30:00Z")
        );
    }
}
