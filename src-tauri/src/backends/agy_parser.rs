//! Pure, deterministic parsers and wire-protocol builders for Antigravity CLI (`agy`).
//!
//! Verified against live `agy` v1.5.24 on macOS:
//! - Primary transport: ACP JSON-RPC 2.0 over stdio (`agy acp --stdio --sandbox --add-dir <ws>`)
//! - Headless fallback: `agy --output-format stream-json --sandbox --add-dir <ws> -p "<prompt>"`
//! - Auth & Quota check: `agy usage --json`
//! - Models list: `agy models`
//!
//! Compliance invariants:
//! - NEVER reads any credential/OAuth file (`~/.gemini/*`, `~/.antigravity/*`, etc.).
//! - NEVER extracts, stores, or logs PII.
//! - Echoes server JSON-RPC `id` verbatim (`serde_json::Value`) in `session/request_permission` replies.

use serde_json::{json, Value as JsonValue};
use std::collections::BTreeMap;

use crate::backends::claude_parser::extract_target_paths;
use crate::backends::format_exit_code;
use crate::models::{
    AgentToolConfig, BackendKind, BackendQuota, MessageAttachment, QuotaGroup, ToolCategory, UsageInfo,
};

pub const DEFAULT_AGY_MODELS: &[&str] = &[
    "gemini-4-neon-high",
    "gemini-4-neon-medium",
    "gemini-4-carbon-high",
    "gemini-4-hydrogen-high",
    "claude-sonnet-5-5-medium",
    "claude-opus-5-5-high",
];

// ============================================================================
// Version, Usage/Quota (`agy usage --json`), and Models (`agy models`) Parsers
// ============================================================================

/// Parses `agy --version` stdout (e.g. `"1.5.24\n"` -> `Some("1.5.24")`).
pub fn parse_agy_version(stdout: &str) -> Option<String> {
    let first_line = stdout.lines().find(|l| !l.trim().is_empty())?.trim();
    let token = first_line.split_whitespace().next()?;
    Some(token.trim_start_matches('v').to_string())
}

/// Result of parsing `agy usage --json` (serves as both auth and quota check).
#[derive(Debug, Clone, PartialEq)]
pub struct AgyUsageParseResult {
    pub authenticated: bool,
    pub quota: BackendQuota,
    pub error: Option<String>,
}

/// Parses `agy usage --json` output.
///
/// Protocol rules (verified against `agy` v1.5.24):
/// - Logged out returns exit 1 with `"Error: Please sign in to view account usage..."`.
/// - Logged in returns exit 0 with `{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[...]}}}`.
/// - Quota exhaustion occurs when any bucket has `remaining_fraction <= 0.0`.
/// - Placeholder epoch `"1970-01-01T00:00:00Z"` when `remaining_fraction >= 1.0` is ignored.
pub fn parse_agy_usage_json(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<AgyUsageParseResult, String> {
    let combined = format!("{}\n{}", stdout, stderr);
    let lower = combined.to_lowercase();

    if exit_code != Some(0) {
        if lower.contains("please sign in")
            || lower.contains("sign in")
            || lower.contains("not authenticated")
            || lower.contains("unauthenticated")
            || lower.contains("login")
        {
            return Ok(AgyUsageParseResult {
                authenticated: false,
                quota: BackendQuota {
                    backend: BackendKind::Agy,
                    summary: "Not signed in".to_string(),
                    remaining_fraction: None,
                    reset_at: None,
                    is_exhausted: false,
                    groups: Vec::new(),
                },
                error: None,
            });
        }
        let msg = combined.trim().to_string();
        return Err(if msg.is_empty() {
            format!("`agy usage --json` failed ({})", format_exit_code(exit_code))
        } else {
            msg
        });
    }

    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err("Empty output from `agy usage --json`".to_string());
    }

    let val: JsonValue = serde_json::from_str(trimmed)
        .map_err(|e| format!("Failed to parse `agy usage --json`: {}", e))?;

    let status_str = val.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if !status_str.eq_ignore_ascii_case("SUCCESS") {
        let err_msg = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("agy usage reported non-success status")
            .to_string();
        return Ok(AgyUsageParseResult {
            authenticated: false,
            quota: BackendQuota {
                backend: BackendKind::Agy,
                summary: "Unavailable".to_string(),
                remaining_fraction: None,
                reset_at: None,
                is_exhausted: false,
                groups: Vec::new(),
            },
            error: Some(err_msg),
        });
    }

    let groups = val
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .and_then(|g| g.as_array());

    let mut quota_groups: Vec<QuotaGroup> = Vec::new();
    for (idx, group) in groups.into_iter().flatten().enumerate() {
        let Some(buckets) = group.get("buckets").and_then(|b| b.as_array()) else {
            continue;
        };
        let name = group
            .get("name")
            .and_then(|v| v.as_str())
            .map(short_group_name)
            .unwrap_or_else(|| format!("Group {}", idx + 1));
        let mut by_window: BTreeMap<String, f64> = BTreeMap::new();
        let mut group_min: Option<f64> = None;
        let mut exhausted = false;
        let mut exhausted_reset: Option<String> = None;
        let mut any_reset: Option<String> = None;
        for bucket in buckets {
            // A disabled bucket (e.g. the 5h window while the weekly one is spent) does not apply.
            if bucket.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let Some(frac) = bucket.get("remaining_fraction").and_then(|v| v.as_f64()) else {
                continue;
            };
            let clamped = frac.clamp(0.0, 1.0);
            group_min = Some(group_min.map_or(clamped, |p| p.min(clamped)));
            let window = bucket
                .get("window")
                .and_then(|v| v.as_str())
                .unwrap_or("quota")
                .to_string();
            by_window
                .entry(window)
                .and_modify(|v| *v = v.min(clamped))
                .or_insert(clamped);
            let reset_time = bucket
                .get("reset_time")
                .and_then(|v| v.as_str())
                .filter(|ts| is_valid_reset_time(ts, clamped))
                .map(String::from);
            if clamped <= 1e-6 {
                exhausted = true;
                if let Some(ref ts) = reset_time {
                    exhausted_reset = pick_earlier_iso(exhausted_reset, ts);
                }
            } else if let Some(ref ts) = reset_time {
                any_reset = pick_earlier_iso(any_reset, ts);
            }
        }
        if by_window.is_empty() {
            continue;
        }
        quota_groups.push(QuotaGroup {
            name,
            summary: window_summary(by_window),
            remaining_fraction: group_min,
            reset_at: if exhausted { exhausted_reset.or(any_reset) } else { any_reset },
            is_exhausted: exhausted,
        });
    }

    let is_exhausted = !quota_groups.is_empty() && quota_groups.iter().all(|g| g.is_exhausted);
    let summary = match quota_groups.as_slice() {
        [] => "Active".to_string(),
        [only] => only.summary.clone(),
        many => many
            .iter()
            .map(|g| format!("{}: {}", g.name, g.summary))
            .collect::<Vec<_>>()
            .join(" | "),
    };
    // Backend-level reset: when everything is spent, the first group to come back; otherwise the
    // earliest reset of any group.
    let reset_at = quota_groups
        .iter()
        .filter_map(|g| g.reset_at.clone())
        .fold(None, |acc: Option<String>, ts| pick_earlier_iso(acc, &ts));

    Ok(AgyUsageParseResult {
        authenticated: true,
        quota: BackendQuota {
            backend: BackendKind::Agy,
            summary,
            remaining_fraction: quota_groups
                .iter()
                .filter_map(|g| g.remaining_fraction)
                .reduce(f64::min),
            reset_at,
            is_exhausted,
            groups: quota_groups,
        },
        error: None,
    })
}

/// "Gemini Models" -> "Gemini", "Claude and GPT models" -> "Claude and GPT".
fn short_group_name(raw: &str) -> String {
    let t = raw.trim();
    let lower = t.to_ascii_lowercase();
    if lower.ends_with(" models") && t.len() > 7 {
        t[..t.len() - 7].trim_end().to_string()
    } else {
        t.to_string()
    }
}

/// "5h: 89% · weekly: 97%" (5h first, then weekly, then any other window).
fn window_summary(mut by_window: BTreeMap<String, f64>) -> String {
    let pct = |f: f64| (f * 100.0).round() as u32;
    let mut parts: Vec<String> = Vec::new();
    if let Some(f) = by_window.remove("5h") {
        parts.push(format!("5h: {}%", pct(f)));
    }
    if let Some(f) = by_window.remove("weekly") {
        parts.push(format!("weekly: {}%", pct(f)));
    }
    for (win, f) in by_window {
        parts.push(format!("{}: {}%", win, pct(f)));
    }
    parts.join(" · ")
}

fn is_valid_reset_time(ts: &str, remaining_fraction: f64) -> bool {
    let trimmed = ts.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Ignore epoch 1970-01-01 placeholder timestamps (especially when remaining_fraction == 1.0).
    if trimmed.starts_with("1970-01-01") {
        return false;
    }
    if remaining_fraction >= 1.0 && trimmed.starts_with("0001-01-01") {
        return false;
    }
    true
}

fn pick_earlier_iso(current: Option<String>, candidate: &str) -> Option<String> {
    match current {
        None => Some(candidate.to_string()),
        Some(prev) => {
            if candidate < prev.as_str() {
                Some(candidate.to_string())
            } else {
                Some(prev)
            }
        }
    }
}

/// Parses `agy models` plain-text stdout into model IDs, stripping any `\r` spinner prefixes.
pub fn parse_agy_models_output(stdout: &str) -> Vec<String> {
    let mut models = Vec::new();
    for raw_line in stdout.lines() {
        // Strip terminal spinner carriage-return updates (keep text after the last `\r`).
        let line = raw_line.rsplit('\r').next().unwrap_or(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("error:")
            || lower.starts_with("warning:")
            || lower.starts_with("available models")
            || lower.starts_with("model ")
            || line.starts_with("---")
            || line.starts_with("===")
        {
            continue;
        }

        let Some(first_token) = line.split_whitespace().next() else {
            continue;
        };
        if is_valid_model_id(first_token) && !models.iter().any(|m| m == first_token) {
            models.push(first_token.to_string());
        }
    }
    models
}

fn is_valid_model_id(token: &str) -> bool {
    if token.len() < 3 {
        return false;
    }
    let valid_chars = token
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
    valid_chars && token.contains('-') && token.chars().next().unwrap().is_ascii_alphanumeric()
}

// ============================================================================
// ACP JSON-RPC 2.0 Builders (Host -> `agy acp --stdio`)
// ============================================================================

/// Builds ACP JSON-RPC 2.0 `initialize` request.
pub fn build_acp_initialize(id: u64) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": {
                    "readTextFile": false,
                    "writeTextFile": false
                },
                "terminal": false
            },
            "clientInfo": {
                "name": "AgentDesk",
                "version": "0.1.0"
            }
        }
    })
    .to_string()
}

/// Builds ACP JSON-RPC 2.0 `session/new` request.
pub fn build_acp_session_new(id: u64, cwd: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/new",
        "params": {
            "cwd": cwd,
            "mcpServers": []
        }
    })
    .to_string()
}

/// Builds ACP JSON-RPC 2.0 `session/resume` request.
pub fn build_acp_session_resume(id: u64, session_id: &str, cwd: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/resume",
        "params": {
            "sessionId": session_id,
            "cwd": cwd,
            "mcpServers": []
        }
    })
    .to_string()
}

/// Builds ACP JSON-RPC 2.0 `session/fork` request.
pub fn build_acp_session_fork(id: u64, session_id: &str, cwd: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/fork",
        "params": {
            "sessionId": session_id,
            "cwd": cwd,
            "mcpServers": []
        }
    })
    .to_string()
}

/// Builds ACP JSON-RPC 2.0 `session/set_model` request.
pub fn build_acp_set_model(id: u64, session_id: &str, model_id: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/set_model",
        "params": {
            "sessionId": session_id,
            "modelId": model_id
        }
    })
    .to_string()
}

/// Formats the user prompt for `agy`, cleanly injecting agent `role_prompt` on the
/// first turn of a session (since `agy` has no `--append-system-prompt` CLI flag)
/// plus workspace attachment references, without modifying any CLI config files.
pub fn format_agy_turn_prompt(
    user_prompt: &str,
    role_prompt: &str,
    is_first_turn: bool,
    attachments: &[MessageAttachment],
) -> String {
    let mut out = String::new();
    let trimmed_role = role_prompt.trim();
    if is_first_turn && !trimmed_role.is_empty() {
        out.push_str("[Agent Role Instructions]\n");
        out.push_str(trimmed_role);
        out.push_str("\n\n[User Request]\n");
    }
    out.push_str(user_prompt);

    if !attachments.is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("\n[Attached workspace files]\n");
        for att in attachments {
            let kind = if att.is_image { "image" } else { "file" };
            out.push_str(&format!(
                "- {} ({}, {}): {}\n",
                att.original_name, kind, att.mime_type, att.stored_path
            ));
        }
    }
    out
}

/// Builds ACP JSON-RPC 2.0 `session/prompt` request.
pub fn build_acp_prompt(id: u64, session_id: &str, formatted_prompt: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/prompt",
        "params": {
            "sessionId": session_id,
            "prompt": [
                {
                    "type": "text",
                    "text": formatted_prompt
                }
            ]
        }
    })
    .to_string()
}

/// Builds ACP JSON-RPC 2.0 permission response echoing `id` verbatim (`serde_json::Value`).
/// When `selected_option_id` is `Some(opt)`, replies with `outcome: "selected"`;
/// otherwise replies with `outcome: "cancelled"`.
pub fn build_acp_permission_response(
    id: &JsonValue,
    selected_option_id: Option<&str>,
) -> String {
    let outcome = match selected_option_id {
        Some(opt) => json!({
            "outcome": "selected",
            "optionId": opt
        }),
        None => json!({
            "outcome": "cancelled"
        }),
    };

    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "outcome": outcome
        }
    })
    .to_string()
}

/// Builds ACP JSON-RPC 2.0 `session/cancel` notification.
pub fn build_acp_cancel(session_id: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": {
            "sessionId": session_id
        }
    })
    .to_string()
}

// ============================================================================
// ACP JSON-RPC 2.0 Stdout Frame Parser (`agy acp --stdio` -> Host)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct AcpRpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<JsonValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AcpPermissionRequest {
    /// Verbatim JSON-RPC `id` from `agy` (frequently a JSON string like `"1"`).
    pub id: JsonValue,
    pub session_id: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_name: String,
    pub tool_kind: Option<String>,
    pub title: Option<String>,
    pub input: JsonValue,
    pub locations: Vec<String>,
    pub options: Vec<AcpPermissionOption>,
}

impl AcpPermissionRequest {
    /// Picks the `allow_once` option ID (never `allow_always`).
    pub fn allow_option_id(&self) -> String {
        if let Some(opt) = self.options.iter().find(|o| o.kind == "allow_once") {
            return opt.option_id.clone();
        }
        if let Some(opt) = self
            .options
            .iter()
            .find(|o| o.option_id.eq_ignore_ascii_case("allow"))
        {
            return opt.option_id.clone();
        }
        "allow".to_string()
    }

    /// Picks the `reject_once` option ID if advertised by the server.
    pub fn reject_option_id(&self) -> Option<String> {
        if let Some(opt) = self.options.iter().find(|o| o.kind == "reject_once") {
            return Some(opt.option_id.clone());
        }
        if let Some(opt) = self.options.iter().find(|o| {
            o.option_id.eq_ignore_ascii_case("deny")
                || o.option_id.eq_ignore_ascii_case("reject")
        }) {
            return Some(opt.option_id.clone());
        }
        None
    }

    /// Collects all unique target paths from both `locations` and `input`.
    pub fn all_target_paths(&self) -> Vec<String> {
        let mut paths = self.locations.clone();
        for p in extract_target_paths(&self.input) {
            if !paths.iter().any(|existing| existing == &p) {
                paths.push(p);
            }
        }
        paths
    }

    /// Builds a compliance-ready JSON object merging `input` and `locations` so
    /// `ComplianceCheckFn` inspects every referenced path.
    pub fn enriched_input_for_compliance(&self) -> JsonValue {
        let mut obj = match self.input.as_object() {
            Some(map) => map.clone(),
            None => {
                let mut m = serde_json::Map::new();
                if !self.input.is_null() {
                    m.insert("rawInput".to_string(), self.input.clone());
                }
                m
            }
        };

        if !self.locations.is_empty() {
            obj.insert("paths".to_string(), json!(self.locations));
            if !obj.contains_key("file_path") && !obj.contains_key("path") {
                obj.insert("file_path".to_string(), json!(self.locations[0]));
            }
        }
        JsonValue::Object(obj)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AcpSessionUpdate {
    AgentMessageChunk(String),
    AgentThoughtChunk(String),
    ToolCall {
        tool_call_id: String,
        name: String,
        title: Option<String>,
        kind: Option<String>,
        input: JsonValue,
        locations: Vec<String>,
        status: Option<String>,
    },
    ToolCallUpdate {
        tool_call_id: String,
        name: Option<String>,
        status: String,
        output: Option<String>,
        is_error: bool,
    },
    UsageUpdate {
        used: Option<u64>,
        size: Option<u64>,
    },
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AcpFrame {
    Response {
        id: JsonValue,
        result: Option<JsonValue>,
        error: Option<AcpRpcError>,
    },
    SessionUpdate {
        session_id: Option<String>,
        update: AcpSessionUpdate,
    },
    PermissionRequest(AcpPermissionRequest),
    Other {
        method: Option<String>,
        raw: JsonValue,
    },
}

/// Parses a single stdout JSON-RPC 2.0 line from `agy acp --stdio`.
pub fn parse_acp_line(line: &str) -> Result<Option<AcpFrame>, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let val: JsonValue =
        serde_json::from_str(trimmed).map_err(|e| format!("Invalid ACP JSON-RPC line: {}", e))?;

    let method = val.get("method").and_then(|v| v.as_str());
    let has_id = val.get("id").is_some();

    if let Some(m) = method {
        match m {
            "session/update" => Ok(Some(parse_acp_session_update(&val))),
            "session/request_permission" => Ok(Some(parse_acp_permission_request(&val)?)),
            other => Ok(Some(AcpFrame::Other {
                method: Some(other.to_string()),
                raw: val,
            })),
        }
    } else if has_id {
        let id = val.get("id").cloned().unwrap_or(JsonValue::Null);
        let result = val.get("result").cloned();
        let error = val.get("error").and_then(|e| {
            let code = e.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
            let message = e
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown ACP error")
                .to_string();
            let data = e.get("data").cloned();
            Some(AcpRpcError {
                code,
                message,
                data,
            })
        });
        Ok(Some(AcpFrame::Response { id, result, error }))
    } else {
        Ok(Some(AcpFrame::Other {
            method: None,
            raw: val,
        }))
    }
}

fn parse_acp_session_update(val: &JsonValue) -> AcpFrame {
    let params = val.get("params").unwrap_or(&JsonValue::Null);
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .map(String::from);
    let update = params.get("update").unwrap_or(&JsonValue::Null);
    let kind_str = update
        .get("sessionUpdate")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    let parsed = match kind_str {
        "agent_message_chunk" => {
            let text = extract_acp_text_content(update.get("content"));
            AcpSessionUpdate::AgentMessageChunk(text)
        }
        "agent_thought_chunk" => {
            let text = extract_acp_text_content(update.get("content"));
            AcpSessionUpdate::AgentThoughtChunk(text)
        }
        "tool_call" => {
            let tool_call_id = update
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let name = update
                .get("name")
                .and_then(|v| v.as_str())
                .or_else(|| update.get("title").and_then(|v| v.as_str()))
                .unwrap_or("tool")
                .to_string();
            let title = update
                .get("title")
                .and_then(|v| v.as_str())
                .map(String::from);
            let kind = update
                .get("kind")
                .and_then(|v| v.as_str())
                .map(String::from);
            let input = update
                .get("rawInput")
                .or_else(|| update.get("args"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let locations = extract_acp_locations(update.get("locations"));
            let status = update
                .get("status")
                .and_then(|v| v.as_str())
                .map(String::from);

            AcpSessionUpdate::ToolCall {
                tool_call_id,
                name,
                title,
                kind,
                input,
                locations,
                status,
            }
        }
        "tool_call_update" => {
            let tool_call_id = update
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let name = update
                .get("name")
                .and_then(|v| v.as_str())
                .map(String::from);
            let status = update
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("in_progress")
                .to_string();
            let is_error = status == "failed" || status == "error";
            let output = extract_acp_tool_output(update);
            AcpSessionUpdate::ToolCallUpdate {
                tool_call_id,
                name,
                status,
                output,
                is_error,
            }
        }
        "usage_update" => AcpSessionUpdate::UsageUpdate {
            used: update.get("used").and_then(|v| v.as_u64()),
            size: update.get("size").and_then(|v| v.as_u64()),
        },
        other => AcpSessionUpdate::Other(other.to_string()),
    };

    AcpFrame::SessionUpdate {
        session_id,
        update: parsed,
    }
}

fn parse_acp_permission_request(val: &JsonValue) -> Result<AcpFrame, String> {
    let id = val
        .get("id")
        .cloned()
        .ok_or_else(|| "session/request_permission missing id".to_string())?;
    let params = val.get("params").unwrap_or(&JsonValue::Null);
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .map(String::from);
    let tc = params.get("toolCall").unwrap_or(&JsonValue::Null);
    let tool_call_id = tc
        .get("toolCallId")
        .and_then(|v| v.as_str())
        .map(String::from);
    let tool_name = tc
        .get("name")
        .and_then(|v| v.as_str())
        .or_else(|| tc.get("title").and_then(|v| v.as_str()))
        .unwrap_or("unknown")
        .to_string();
    let tool_kind = tc.get("kind").and_then(|v| v.as_str()).map(String::from);
    let title = tc.get("title").and_then(|v| v.as_str()).map(String::from);
    let input = tc
        .get("rawInput")
        .or_else(|| tc.get("args"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let locations = extract_acp_locations(tc.get("locations"));

    let options = params
        .get("options")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|opt| {
                    let option_id = opt.get("optionId").and_then(|v| v.as_str())?.to_string();
                    let name = opt
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&option_id)
                        .to_string();
                    let kind = opt
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    Some(AcpPermissionOption {
                        option_id,
                        name,
                        kind,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(AcpFrame::PermissionRequest(AcpPermissionRequest {
        id,
        session_id,
        tool_call_id,
        tool_name,
        tool_kind,
        title,
        input,
        locations,
        options,
    }))
}

fn extract_acp_locations(val: Option<&JsonValue>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return out;
    };
    for item in arr {
        if let Some(p) = item.get("path").and_then(|v| v.as_str()) {
            let trimmed = p.trim();
            if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn extract_acp_text_content(content: Option<&JsonValue>) -> String {
    match content {
        None | Some(JsonValue::Null) => String::new(),
        Some(JsonValue::String(s)) => s.clone(),
        Some(JsonValue::Object(obj)) => obj
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        Some(JsonValue::Array(arr)) => arr
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        item.get("content")
                            .and_then(|c| c.get("text"))
                            .and_then(|v| v.as_str())
                    })
                    .or_else(|| item.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
    }
}

fn extract_acp_tool_output(update: &JsonValue) -> Option<String> {
    if let Some(raw) = update.get("rawOutput") {
        if !raw.is_null() {
            return Some(match raw {
                JsonValue::String(s) => s.clone(),
                other => other.to_string(),
            });
        }
    }
    if let Some(content) = update.get("content") {
        let text = extract_acp_text_content(Some(content));
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

/// Extracts `UsageInfo` from an ACP `session/prompt` result payload.
pub fn parse_acp_prompt_usage(result: &JsonValue) -> Option<UsageInfo> {
    let u = result.get("usage")?;
    if !u.is_object() {
        return None;
    }
    let input_tokens = u
        .get("inputTokens")
        .or_else(|| u.get("input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output_tokens = u
        .get("outputTokens")
        .or_else(|| u.get("output_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_read_tokens = u
        .get("cachedReadTokens")
        .or_else(|| u.get("cache_read_tokens"))
        .and_then(|v| v.as_u64());
    let cache_write_tokens = u
        .get("cachedWriteTokens")
        .or_else(|| u.get("cache_write_tokens"))
        .and_then(|v| v.as_u64());

    Some(UsageInfo {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        cost_usd: None,
        duration_ms: None,
    })
}

// ============================================================================
// Headless Fallback Parser (`agy --output-format stream-json ... -p "<prompt>"`)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum AgyHeadlessFrame {
    Init {
        conversation_id: String,
        cwd: Option<String>,
        tools: Vec<String>,
        permission_mode: Option<String>,
    },
    StepUpdate {
        conversation_id: Option<String>,
        step_index: Option<u64>,
        state: Option<String>,
        step_type: Option<String>,
        text_delta: Option<String>,
        thinking_delta: Option<String>,
        usage: Option<UsageInfo>,
    },
    Result {
        conversation_id: Option<String>,
        status: String,
        response: Option<String>,
        error: Option<String>,
        duration_ms: Option<u64>,
        num_turns: Option<u32>,
        usage: Option<UsageInfo>,
    },
    Unknown {
        event: String,
        raw: JsonValue,
    },
}

/// Parses a single stdout NDJSON line from headless `agy --output-format stream-json`.
/// Note: discriminator key is `"event"` (NOT `"type"`).
pub fn parse_headless_line(line: &str) -> Result<Option<AgyHeadlessFrame>, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let val: JsonValue = serde_json::from_str(trimmed)
        .map_err(|e| format!("Invalid agy headless stream-json line: {}", e))?;

    let event = val
        .get("event")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    let frame = match event {
        "init" => {
            let init = val.get("init").unwrap_or(&JsonValue::Null);
            let conversation_id = val
                .get("conversation_id")
                .or_else(|| init.get("conversation_id"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let cwd = init.get("cwd").and_then(|v| v.as_str()).map(String::from);
            let tools = init
                .get("tools")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let permission_mode = init
                .get("permission_mode")
                .and_then(|v| v.as_str())
                .map(String::from);
            AgyHeadlessFrame::Init {
                conversation_id,
                cwd,
                tools,
                permission_mode,
            }
        }
        "step_update" => {
            let su = val.get("step_update").unwrap_or(&JsonValue::Null);
            let conversation_id = su
                .get("conversation_id")
                .or_else(|| val.get("conversation_id"))
                .and_then(|v| v.as_str())
                .map(String::from);
            let step_index = su.get("step_index").and_then(|v| v.as_u64());
            let state = su.get("state").and_then(|v| v.as_str()).map(String::from);
            let step_type = su
                .get("step_type")
                .and_then(|v| v.as_str())
                .map(String::from);
            let text_delta = su
                .get("text_delta")
                .and_then(|v| v.as_str())
                .map(String::from);
            let thinking_delta = su
                .get("thinking_delta")
                .and_then(|v| v.as_str())
                .map(String::from);
            let usage = su.get("usage").and_then(|u| parse_headless_usage(u, None));
            AgyHeadlessFrame::StepUpdate {
                conversation_id,
                step_index,
                state,
                step_type,
                text_delta,
                thinking_delta,
                usage,
            }
        }
        "result" => {
            let res = val.get("result").unwrap_or(&JsonValue::Null);
            let conversation_id = res
                .get("conversation_id")
                .or_else(|| val.get("conversation_id"))
                .and_then(|v| v.as_str())
                .map(String::from);
            let status = res
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("UNKNOWN")
                .to_string();
            let response = res
                .get("response")
                .and_then(|v| v.as_str())
                .map(String::from);
            let error = res.get("error").and_then(|v| v.as_str()).map(String::from);
            let duration_ms = res
                .get("duration_seconds")
                .and_then(|v| v.as_f64())
                .map(|s| (s * 1000.0).round() as u64);
            let num_turns = res
                .get("num_turns")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let usage = res
                .get("usage")
                .and_then(|u| parse_headless_usage(u, duration_ms));

            AgyHeadlessFrame::Result {
                conversation_id,
                status,
                response,
                error,
                duration_ms,
                num_turns,
                usage,
            }
        }
        other => AgyHeadlessFrame::Unknown {
            event: other.to_string(),
            raw: val,
        },
    };

    Ok(Some(frame))
}

fn parse_headless_usage(u: &JsonValue, duration_ms: Option<u64>) -> Option<UsageInfo> {
    if !u.is_object() {
        return None;
    }
    let input_tokens = u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let output_tokens = u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let cache_read_tokens = u.get("cache_read_tokens").and_then(|v| v.as_u64());
    let cache_write_tokens = u.get("cache_write_tokens").and_then(|v| v.as_u64());
    Some(UsageInfo {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        cost_usd: None,
        duration_ms,
    })
}

// ============================================================================
// Tool Classification & Rate-Limit Detection Helpers
// ============================================================================

/// Classifies an `agy` ACP tool by its `kind` and `name`.
pub fn classify_acp_tool(tool_name: &str, tool_kind: Option<&str>) -> ToolCategory {
    if let Some(kind) = tool_kind {
        match kind.to_ascii_lowercase().as_str() {
            "read" | "search" | "fetch" | "think" => return ToolCategory::ReadOnly,
            "edit" | "write" | "execute" | "delete" | "move" | "shell" => {
                return ToolCategory::SideEffect;
            }
            _ => {}
        }
    }

    match tool_name.to_ascii_lowercase().as_str() {
        "read" | "read_file" | "view_file" | "view_file_outline" | "view_code_item" | "glob"
        | "find_by_name" | "grep" | "grep_search" | "ls" | "list_dir" | "listdir"
        | "websearch" | "search_web" | "webfetch" | "read_url_content" => ToolCategory::ReadOnly,
        _ => ToolCategory::SideEffect,
    }
}

/// Returns `true` iff the ACP tool is a known read-only tool AND its corresponding
/// capability toggle (`allow_files_read` or `allow_web`) is enabled.
pub fn is_acp_auto_approvable_readonly(
    tool_name: &str,
    tool_kind: Option<&str>,
    tool_config: &AgentToolConfig,
) -> bool {
    let lower_name = tool_name.to_ascii_lowercase();
    let lower_kind = tool_kind.map(|k| k.to_ascii_lowercase());

    // Explicit side-effect kinds can NEVER be auto-approved as read-only.
    if matches!(
        lower_kind.as_deref(),
        Some("edit") | Some("write") | Some("execute") | Some("delete") | Some("move")
    ) {
        return false;
    }

    let is_web = matches!(lower_kind.as_deref(), Some("fetch"))
        || matches!(
            lower_name.as_str(),
            "websearch" | "search_web" | "webfetch" | "read_url_content"
        );
    if is_web {
        return tool_config.allow_web;
    }

    let is_file_read = matches!(lower_kind.as_deref(), Some("read") | Some("search"))
        || matches!(
            lower_name.as_str(),
            "read"
                | "read_file"
                | "view_file"
                | "view_file_outline"
                | "view_code_item"
                | "glob"
                | "find_by_name"
                | "grep"
                | "grep_search"
                | "ls"
                | "list_dir"
                | "listdir"
        );
    if is_file_read {
        return tool_config.allow_files_read;
    }

    false
}

/// Detects whether an `agy` error/result message indicates an authentication failure.
pub fn looks_like_agy_auth_error(message: &str, code: Option<i64>) -> bool {
    if code == Some(401) {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    lower.contains("please sign in")
        || lower.contains("not signed in")
        || lower.contains("not authenticated")
        || lower.contains("unauthenticated")
        || lower.contains("authentication required")
        || lower.contains("authentication_required")
        || lower.contains("authentication failed")
        || lower.contains("auth_required")
        || lower.contains("login required")
        || lower.contains("unauthorized")
        || lower.contains("invalid credentials")
        || lower.contains("agy acp --login")
}

/// Formats an actionable authentication error message for `agy`.
pub fn format_agy_auth_error(detail: &str) -> String {
    let trimmed = detail.trim();
    if trimmed.is_empty() {
        "Antigravity CLI (agy) is not signed in. Please sign in via Terminal using 'agy acp --login' (or open Backends -> Sign In).".to_string()
    } else {
        format!(
            "Antigravity CLI (agy) authentication failed: {}. Please sign in via Terminal using 'agy acp --login' (or open Backends -> Sign In).",
            trimmed.trim_end_matches('.')
        )
    }
}

/// Detects whether an `agy` error/result message indicates a rate or quota limit.
pub fn looks_like_agy_rate_limit(message: &str, code: Option<i64>) -> bool {
    if code == Some(429) {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("usage limit")
        || lower.contains("quota exceeded")
        || lower.contains("quota exhausted")
        || lower.contains("resource_exhausted")
        || lower.contains("too many requests")
        || lower.contains("429")
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_agy_version_cleanly() {
        assert_eq!(parse_agy_version("1.5.24\n"), Some("1.5.24".to_string()));
        assert_eq!(parse_agy_version("v1.5.24 (macOS)"), Some("1.5.24".to_string()));
        assert_eq!(parse_agy_version("  \n"), None);
    }

    #[test]
    fn parse_agy_usage_json_active_ignores_epoch_placeholder() {
        let json = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.97, "reset_time": "2026-12-15T02:46:54Z"},
                                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.89, "reset_time": "2026-12-08T07:46:54Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0, "reset_time": "1970-01-01T00:00:00Z"}
                            ]
                        }
                    ]
                }
            }
        }"#;

        let res = parse_agy_usage_json(Some(0), json, "").unwrap();
        assert!(res.authenticated);
        assert!(!res.quota.is_exhausted);
        assert_eq!(res.quota.summary, "Gemini: 5h: 89% · weekly: 97% | Claude and GPT: weekly: 100%");
        assert_eq!(res.quota.groups.len(), 2);
        assert_eq!(res.quota.groups[0].name, "Gemini");
        assert!((res.quota.remaining_fraction.unwrap() - 0.89).abs() < 1e-6);
        assert_eq!(
            res.quota.reset_at.as_deref(),
            Some("2026-12-08T07:46:54Z"),
            "1970-01-01 placeholder must be ignored"
        );
    }

    #[test]
    fn parse_agy_usage_json_exhausted_picks_earliest_exhausted_reset() {
        let json = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [{
                        "name": "Gemini Models",
                        "buckets": [
                            {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.5, "reset_time": "2026-12-15T00:00:00Z"},
                            {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.0, "reset_time": "2026-12-08T12:00:00Z"}
                        ]
                    }]
                }
            }
        }"#;

        let res = parse_agy_usage_json(Some(0), json, "").unwrap();
        assert!(res.authenticated);
        assert!(res.quota.is_exhausted);
        assert_eq!(res.quota.summary, "5h: 0% · weekly: 50%");
        assert_eq!(res.quota.reset_at.as_deref(), Some("2026-12-08T12:00:00Z"));
    }

    #[test]
    fn parse_agy_usage_json_reports_each_group_and_only_all_spent_is_exhausted() {
        // Shape captured from agy 1.5.30 (2026-12-15): Claude/GPT weekly spent, Gemini weekly nearly spent.
        let json = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
                {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.0034,"reset_time":"2026-12-15T06:57:26Z"},
                {"id":"gemini-5h","window":"5h","remaining_fraction":1,"reset_time":"2026-12-15T07:34:36Z"}]},
            {"name":"Claude and GPT models","buckets":[
                {"id":"3p-weekly","window":"weekly","remaining_fraction":0,"reset_time":"2026-12-15T04:50:15Z"},
                {"id":"3p-5h","window":"5h","disabled":true,"remaining_fraction":1}]}]}}}"#;
        let q = parse_agy_usage_json(Some(0), json, "").unwrap().quota;
        assert!(!q.is_exhausted, "Gemini still has quota, so agy as a whole is not exhausted");
        assert_eq!(q.groups.len(), 2);
        let gem = &q.groups[0];
        assert_eq!(gem.name, "Gemini");
        assert_eq!(gem.summary, "5h: 100% · weekly: 0%");
        assert!(!gem.is_exhausted);
        let cg = &q.groups[1];
        assert_eq!(cg.name, "Claude and GPT");
        assert_eq!(cg.summary, "weekly: 0%", "disabled 5h bucket is skipped");
        assert!(cg.is_exhausted);
        assert_eq!(cg.reset_at.as_deref(), Some("2026-12-15T04:50:15Z"));

        // Both groups spent -> backend exhausted.
        let all_spent = json.replace("0.0034", "0");
        let q2 = parse_agy_usage_json(Some(0), &all_spent, "").unwrap().quota;
        assert!(q2.is_exhausted);
    }

    #[test]
    fn parse_agy_usage_json_logged_out_exit_1() {
        let out = "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.\n";
        let res = parse_agy_usage_json(Some(1), out, "").unwrap();
        assert!(!res.authenticated);
        assert!(!res.quota.is_exhausted);
    }

    #[test]
    fn parse_agy_models_strips_carriage_return_spinners() {
        let raw = "⠋ Fetching models...\rgemini-4-neon-high    Gemini 4 Neon High\n\
                   ⠙ Loading...\rgemini-4-carbon-medium  Gemini 4 Carbon Medium\n\
                   claude-sonnet-5-5-medium  Claude Sonnet 5.5\n\
                   gemini-4-neon-high  duplicate\n";
        let models = parse_agy_models_output(raw);
        assert_eq!(
            models,
            vec![
                "gemini-4-neon-high",
                "gemini-4-carbon-medium",
                "claude-sonnet-5-5-medium"
            ]
        );
    }

    #[test]
    fn acp_builders_preserve_verbatim_string_permission_id() {
        let init: JsonValue = serde_json::from_str(&build_acp_initialize(1)).unwrap();
        assert_eq!(init["jsonrpc"], "2.0");
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);

        let string_id = json!("1");
        let allow: JsonValue =
            serde_json::from_str(&build_acp_permission_response(&string_id, Some("allow")))
                .unwrap();
        assert_eq!(allow["id"], json!("1"), "string id must be echoed verbatim");
        assert_eq!(allow["result"]["outcome"]["outcome"], "selected");
        assert_eq!(allow["result"]["outcome"]["optionId"], "allow");

        let cancel_fallback: JsonValue =
            serde_json::from_str(&build_acp_permission_response(&string_id, None)).unwrap();
        assert_eq!(cancel_fallback["id"], json!("1"));
        assert_eq!(cancel_fallback["result"]["outcome"]["outcome"], "cancelled");

        let cancel_notif: JsonValue = serde_json::from_str(&build_acp_cancel("sess-1")).unwrap();
        assert_eq!(cancel_notif["method"], "session/cancel");
        assert_eq!(cancel_notif["params"]["sessionId"], "sess-1");
    }

    #[test]
    fn parse_acp_streaming_updates_and_string_id_permission_request() {
        let chunk = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello from agy"}}}}"#;
        match parse_acp_line(chunk).unwrap().unwrap() {
            AcpFrame::SessionUpdate {
                session_id,
                update: AcpSessionUpdate::AgentMessageChunk(text),
            } => {
                assert_eq!(session_id.as_deref(), Some("s1"));
                assert_eq!(text, "Hello from agy");
            }
            other => panic!("unexpected: {:?}", other),
        }

        let thought = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Reasoning..."}}}}"#;
        match parse_acp_line(thought).unwrap().unwrap() {
            AcpFrame::SessionUpdate {
                update: AcpSessionUpdate::AgentThoughtChunk(text),
                ..
            } => assert_eq!(text, "Reasoning..."),
            other => panic!("unexpected: {:?}", other),
        }

        let perm = r#"{"jsonrpc":"2.0","id":"1","method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"tc-1","name":"write_to_file","kind":"edit","title":"Write notes.txt","locations":[{"path":"/ws/notes.txt"}],"rawInput":{"TargetFile":"/ws/notes.txt"}},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]}}"#;
        match parse_acp_line(perm).unwrap().unwrap() {
            AcpFrame::PermissionRequest(req) => {
                assert_eq!(req.id, json!("1"));
                assert_eq!(req.tool_name, "write_to_file");
                assert_eq!(req.tool_kind.as_deref(), Some("edit"));
                assert_eq!(req.locations, vec!["/ws/notes.txt"]);
                assert_eq!(req.allow_option_id(), "allow");
                assert_eq!(req.reject_option_id().as_deref(), Some("deny"));
                let enriched = req.enriched_input_for_compliance();
                assert_eq!(enriched["file_path"], "/ws/notes.txt");
            }
            other => panic!("unexpected: {:?}", other),
        }

        let prompt_resp = r#"{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn","usage":{"inputTokens":120,"outputTokens":45,"cachedReadTokens":30,"totalTokens":165}}}"#;
        match parse_acp_line(prompt_resp).unwrap().unwrap() {
            AcpFrame::Response {
                id,
                result: Some(res),
                error: None,
            } => {
                assert_eq!(id, json!(4));
                let usage = parse_acp_prompt_usage(&res).unwrap();
                assert_eq!(usage.input_tokens, 120);
                assert_eq!(usage.output_tokens, 45);
                assert_eq!(usage.cache_read_tokens, Some(30));
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn parse_headless_stream_json_events() {
        let init = r#"{"event":"init","conversation_id":"conv-1","init":{"cwd":"/ws","tools":["read_file"],"permission_mode":"request-review"}}"#;
        match parse_headless_line(init).unwrap().unwrap() {
            AgyHeadlessFrame::Init {
                conversation_id,
                tools,
                ..
            } => {
                assert_eq!(conversation_id, "conv-1");
                assert_eq!(tools, vec!["read_file"]);
            }
            other => panic!("unexpected: {:?}", other),
        }

        let step = r#"{"event":"step_update","step_update":{"conversation_id":"conv-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hi ","thinking_delta":"hmm"}}"#;
        match parse_headless_line(step).unwrap().unwrap() {
            AgyHeadlessFrame::StepUpdate {
                text_delta,
                thinking_delta,
                ..
            } => {
                assert_eq!(text_delta.as_deref(), Some("Hi "));
                assert_eq!(thinking_delta.as_deref(), Some("hmm"));
            }
            other => panic!("unexpected: {:?}", other),
        }

        let result = r#"{"event":"result","result":{"conversation_id":"conv-1","status":"SUCCESS","response":"Hi there","error":null,"duration_seconds":1.25,"num_turns":1,"usage":{"input_tokens":80,"output_tokens":15,"cache_read_tokens":5}}}"#;
        match parse_headless_line(result).unwrap().unwrap() {
            AgyHeadlessFrame::Result {
                conversation_id,
                status,
                response,
                duration_ms,
                usage,
                ..
            } => {
                assert_eq!(conversation_id.as_deref(), Some("conv-1"));
                assert_eq!(status, "SUCCESS");
                assert_eq!(response.as_deref(), Some("Hi there"));
                assert_eq!(duration_ms, Some(1250));
                assert_eq!(usage.unwrap().input_tokens, 80);
            }
            other => panic!("unexpected: {:?}", other),
        }
    }
}
