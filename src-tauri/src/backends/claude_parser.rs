//! Pure, deterministic parsers and NDJSON wire-protocol builders for Claude Code CLI.
//!
//! Verified against live `claude` v2.1.339 wire protocol:
//! `claude -p --output-format stream-json --input-format stream-json --verbose
//!  --include-partial-messages --permission-prompts host --permission-prompt-tool stdio`
//!
//! Compliance invariants:
//! - NEVER reads any credential/token file.
//! - NEVER extracts, stores, or logs PII (`email`, `orgId`, `orgName`, tokens) from `auth status`.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{json, Value as JsonValue};

use crate::models::{
    AgentToolConfig, BackendKind, BackendQuota, MessageAttachment, ToolCategory, UsageInfo,
};

// ============================================================================
// Version & Auth Status Parsers
// ============================================================================

/// Parses `claude --version` stdout (e.g. `"2.1.339 (Claude Code)\n"` -> `Some("2.1.339")`).
pub fn parse_claude_version(stdout: &str) -> Option<String> {
    let first_line = stdout.lines().find(|l| !l.trim().is_empty())?.trim();
    let first_token = first_line.split_whitespace().next()?;
    if first_token
        .chars()
        .next()
        .map(|c| c.is_ascii_digit())
        .unwrap_or(false)
    {
        Some(first_token.to_string())
    } else {
        Some(first_line.to_string())
    }
}

/// Non-PII summary parsed from `claude auth status` JSON output.
/// Deliberately omits `email`, `orgId`, `orgName`, and any credential/token fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeAuthStatus {
    pub logged_in: bool,
    pub auth_method: Option<String>,
    pub api_provider: Option<String>,
    pub subscription_type: Option<String>,
    pub plan_tier: Option<String>,
    pub login_expires_at: Option<String>,
    /// Non-sensitive display label (e.g. `"claude.ai (pro)"`). Never contains email/orgId/PII.
    pub account_label: Option<String>,
}

/// Internal wire struct that intentionally deserializes ONLY non-PII fields.
/// Unknown fields such as `email`, `orgId`, `orgName` are silently discarded by serde.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAuthStatus {
    #[serde(default)]
    logged_in: bool,
    #[serde(default)]
    auth_method: Option<String>,
    #[serde(default)]
    api_provider: Option<String>,
    #[serde(default)]
    subscription_type: Option<String>,
    #[serde(default)]
    plan_tier: Option<String>,
    #[serde(default)]
    login_expires_at: Option<String>,
}

/// Parses `claude auth status` output.
///
/// Protocol rule: ALWAYS attempt JSON parsing of stdout even when `exit_code` is `Some(1)`
/// (logged-out state returns exit code 1 with `{"loggedIn":false,...}`).
/// Authenticated is `true` iff `exit_code == Some(0) && loggedIn == true`.
pub fn parse_auth_status(
    exit_code: Option<i32>,
    stdout: &str,
) -> Result<ClaudeAuthStatus, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err("Empty output from `claude auth status`".to_string());
    }

    let raw: RawAuthStatus = serde_json::from_str(trimmed)
        .map_err(|e| format!("Failed to parse `claude auth status` JSON: {}", e))?;

    let logged_in = exit_code == Some(0) && raw.logged_in;
    let auth_method = raw.auth_method.filter(|s| !s.is_empty() && s != "none");
    let tier = raw
        .plan_tier
        .clone()
        .or_else(|| raw.subscription_type.clone())
        .filter(|s| !s.is_empty() && s != "none");

    let account_label = if logged_in {
        match (&auth_method, &tier) {
            (Some(method), Some(plan)) => Some(format!("{} ({})", method, plan)),
            (Some(method), None) => Some(method.clone()),
            (None, Some(plan)) => Some(plan.clone()),
            (None, None) => raw.api_provider.clone(),
        }
    } else {
        None
    };

    Ok(ClaudeAuthStatus {
        logged_in,
        auth_method,
        api_provider: raw.api_provider,
        subscription_type: raw.subscription_type,
        plan_tier: raw.plan_tier,
        login_expires_at: raw.login_expires_at,
        account_label,
    })
}

// ============================================================================
// Stdin NDJSON Builders (Host -> Claude CLI)
// ============================================================================

/// Builds the mandatory `initialize` handshake line sent on stdin right after spawning
/// `claude` with `--permission-prompts host --permission-prompt-tool stdio`.
pub fn build_initialize_request(request_id: &str) -> String {
    json!({
        "type": "control_request",
        "request_id": request_id,
        "request": {
            "subtype": "initialize"
        }
    })
    .to_string()
}

/// Builds the `user` turn NDJSON line sent on stdin.
/// Any staged workspace attachments are cleanly referenced with their workspace-contained
/// `stored_path` so Claude Code can inspect them with its own tools.
pub fn build_user_message(text: &str, attachments: &[MessageAttachment]) -> String {
    let content = if attachments.is_empty() {
        text.to_string()
    } else {
        let mut combined = text.to_string();
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str("\n[Attached workspace files]\n");
        for att in attachments {
            let kind = if att.is_image { "image" } else { "file" };
            combined.push_str(&format!(
                "- {} ({}, {}): {}\n",
                att.original_name, kind, att.mime_type, att.stored_path
            ));
        }
        combined
    };

    json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": content
        }
    })
    .to_string()
}

/// Builds an `allow` `control_response` NDJSON line replying to a `can_use_tool` request.
pub fn build_permission_allow_response(request_id: &str, updated_input: &JsonValue) -> String {
    let input_obj = if updated_input.is_object() {
        updated_input.clone()
    } else {
        json!({})
    };

    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {
                "behavior": "allow",
                "updatedInput": input_obj
            }
        }
    })
    .to_string()
}

/// Builds a `deny` `control_response` NDJSON line replying to a `can_use_tool` request.
pub fn build_permission_deny_response(request_id: &str, reason: &str) -> String {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {
                "behavior": "deny",
                "message": reason
            }
        }
    })
    .to_string()
}

// ============================================================================
// Stdout NDJSON Frame Types & Parser (Claude CLI -> Host)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeApiStreamEvent {
    MessageStart {
        message_id: Option<String>,
        model: Option<String>,
    },
    ContentBlockStart {
        index: usize,
        block_type: String,
        tool_id: Option<String>,
        tool_name: Option<String>,
    },
    TextDelta {
        index: usize,
        text: String,
    },
    ThinkingDelta {
        index: usize,
        thinking: String,
    },
    InputJsonDelta {
        index: usize,
        partial_json: String,
    },
    ContentBlockStop {
        index: usize,
    },
    MessageDelta {
        stop_reason: Option<String>,
        usage: Option<UsageInfo>,
    },
    MessageStop,
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeContentBlock {
    Text(String),
    Thinking(String),
    ToolUse {
        id: String,
        name: String,
        input: JsonValue,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeControlRequest {
    pub request_id: String,
    pub subtype: String,
    pub tool_name: String,
    pub display_name: Option<String>,
    pub input: JsonValue,
    pub description: Option<String>,
    pub tool_use_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeToolResultBlock {
    pub tool_use_id: String,
    pub content: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionDenial {
    pub tool_name: String,
    pub tool_use_id: Option<String>,
    pub tool_input: JsonValue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeTurnResult {
    pub subtype: String,
    pub is_error: bool,
    pub terminal_reason: Option<String>,
    pub api_error: Option<String>,
    pub api_error_status: Option<u16>,
    pub result_text: Option<String>,
    pub errors: Vec<String>,
    pub session_id: Option<String>,
    pub usage: Option<UsageInfo>,
    pub num_turns: Option<u32>,
    pub stop_reason: Option<String>,
    pub permission_denials: Vec<PermissionDenial>,
}

impl ClaudeTurnResult {
    /// Always checks `is_error`, `terminal_reason`, `api_error`, `errors`, AND `subtype`.
    /// Prevents the CLI gotcha where unauthenticated failure emits `subtype: "success"` with
    /// `is_error: true`, `terminal_reason: "api_error"`, `api_error: "no_credential"`.
    pub fn effective_is_error(&self) -> bool {
        self.is_error
            || self.subtype.starts_with("error")
            || self.api_error.is_some()
            || !self.errors.is_empty()
            || matches!(
                self.terminal_reason.as_deref(),
                Some("api_error") | Some("budget_exhausted") | Some("error")
            )
    }

    /// Produces a clear, non-sensitive error description for UI and Activity Log.
    pub fn error_summary(&self) -> String {
        let base = if !self.errors.is_empty() {
            self.errors.join("; ")
        } else if let Some(ref api_err) = self.api_error {
            if let Some(ref txt) = self.result_text {
                if !txt.trim().is_empty() {
                    format!("{} ({})", txt.trim(), api_err)
                } else {
                    format!("CLI API error: {}", api_err)
                }
            } else {
                format!("CLI API error: {}", api_err)
            }
        } else if let Some(ref txt) = self.result_text {
            if !txt.trim().is_empty() {
                txt.trim().to_string()
            } else if let Some(ref reason) = self.terminal_reason {
                format!("Turn ended with error ({})", reason)
            } else {
                format!("Turn ended with error ({})", self.subtype)
            }
        } else if let Some(ref reason) = self.terminal_reason {
            format!("Turn ended with error ({})", reason)
        } else {
            format!("Turn ended with error ({})", self.subtype)
        };

        if self.looks_like_auth_error() {
            format!(
                "{}. Open Backends -> Sign In (or run `claude` in Terminal to authenticate).",
                base.trim_end_matches('.')
            )
        } else {
            base
        }
    }

    /// Detects whether the result indicates an authentication / missing credential error.
    pub fn looks_like_auth_error(&self) -> bool {
        if self.api_error_status == Some(401) {
            return true;
        }
        let haystack = format!(
            "{} {} {}",
            self.api_error.as_deref().unwrap_or(""),
            self.result_text.as_deref().unwrap_or(""),
            self.errors.join(" ")
        );
        looks_like_claude_auth_error(&haystack)
    }

    /// Detects whether the result indicates a rate / usage limit error.
    pub fn looks_like_rate_limit(&self) -> bool {
        if self.api_error_status == Some(429) {
            return true;
        }
        let haystack = format!(
            "{} {} {}",
            self.api_error.as_deref().unwrap_or(""),
            self.result_text.as_deref().unwrap_or(""),
            self.errors.join(" ")
        );
        looks_like_claude_rate_limit_text(&haystack)
    }
}

/// Detects authentication/credential error phrases from Claude Code CLI output or stderr.
pub fn looks_like_claude_auth_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("no_credential")
        || lower.contains("authentication_failed")
        || lower.contains("authentication_error")
        || lower.contains("not logged in")
        || lower.contains("please sign in")
        || lower.contains("invalid api key")
        || lower.contains("unauthorized")
        || lower.contains("oauth token has expired")
        || lower.contains("login required")
}

/// Detects rate/usage limit phrases from Claude Code CLI output or stderr.
pub fn looks_like_claude_rate_limit_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("rate_limit")
        || lower.contains("rate limit")
        || lower.contains("usage limit")
        || lower.contains("quota exceeded")
        || lower.contains("too many requests")
        || lower.contains("429")
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeStreamFrame {
    ControlResponse {
        request_id: Option<String>,
        subtype: String,
        claude_code_version: Option<String>,
        current_permission_mode: Option<String>,
        raw: JsonValue,
    },
    SystemInit {
        session_id: String,
        cwd: Option<String>,
        model: Option<String>,
        tools: Vec<String>,
        permission_mode: Option<String>,
        claude_code_version: Option<String>,
    },
    SystemStatus {
        status: Option<String>,
        session_id: Option<String>,
    },
    SystemThinkingTokens {
        estimated_tokens: Option<u64>,
        estimated_tokens_delta: Option<u64>,
    },
    SystemHook {
        subtype: String,
    },
    StreamEvent {
        session_id: Option<String>,
        parent_tool_use_id: Option<String>,
        api_message_id: Option<String>,
        event: ClaudeApiStreamEvent,
    },
    AssistantMessage {
        session_id: Option<String>,
        message_id: Option<String>,
        model: Option<String>,
        content: Vec<ClaudeContentBlock>,
        usage: Option<UsageInfo>,
        is_api_error_message: bool,
        error: Option<String>,
        api_error: Option<String>,
    },
    ControlRequest(ClaudeControlRequest),
    UserToolResults {
        results: Vec<ClaudeToolResultBlock>,
    },
    RateLimitEvent {
        status: String,
        resets_at: Option<i64>,
        resets_at_iso: Option<String>,
        rate_limit_type: Option<String>,
        is_rejected: bool,
        /// Per-window usage from `unifiedWindows` (e.g. `five_hour`, `seven_day`).
        windows: Vec<ClaudeUsageWindow>,
    },
    Result(ClaudeTurnResult),
    Unknown {
        frame_type: String,
        raw: JsonValue,
    },
}

/// Parses a single stdout NDJSON line from Claude Code CLI.
/// Returns `Ok(None)` for blank lines, `Ok(Some(frame))` for valid JSON frames,
/// or `Err(...)` for malformed JSON.
pub fn parse_stream_line(line: &str) -> Result<Option<ClaudeStreamFrame>, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let val: JsonValue =
        serde_json::from_str(trimmed).map_err(|e| format!("Invalid stream-json line: {}", e))?;

    let frame_type = val
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    let frame = match frame_type {
        "control_response" => parse_control_response(&val),
        "system" => parse_system_frame(&val),
        "stream_event" => parse_stream_event_frame(&val),
        "assistant" => parse_assistant_frame(&val),
        "control_request" => parse_control_request_frame(&val)?,
        "user" => parse_user_frame(&val),
        "rate_limit_event" => parse_rate_limit_frame(&val),
        "result" => parse_result_frame(&val),
        other => ClaudeStreamFrame::Unknown {
            frame_type: other.to_string(),
            raw: val,
        },
    };

    Ok(Some(frame))
}

fn parse_control_response(val: &JsonValue) -> ClaudeStreamFrame {
    let outer = val.get("response").unwrap_or(&JsonValue::Null);
    let request_id = outer
        .get("request_id")
        .and_then(|v| v.as_str())
        .map(String::from);
    let subtype = outer
        .get("subtype")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let inner = outer.get("response").unwrap_or(&JsonValue::Null);
    let claude_code_version = inner
        .get("claude_code_version")
        .and_then(|v| v.as_str())
        .map(String::from);
    let current_permission_mode = inner
        .get("current_permission_mode")
        .and_then(|v| v.as_str())
        .map(String::from);

    ClaudeStreamFrame::ControlResponse {
        request_id,
        subtype,
        claude_code_version,
        current_permission_mode,
        raw: val.clone(),
    }
}

fn parse_system_frame(val: &JsonValue) -> ClaudeStreamFrame {
    let subtype = val
        .get("subtype")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    match subtype {
        "init" => {
            let session_id = val
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let cwd = val.get("cwd").and_then(|v| v.as_str()).map(String::from);
            let model = val.get("model").and_then(|v| v.as_str()).map(String::from);
            let tools = val
                .get("tools")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let permission_mode = val
                .get("permissionMode")
                .and_then(|v| v.as_str())
                .map(String::from);
            let claude_code_version = val
                .get("claude_code_version")
                .and_then(|v| v.as_str())
                .map(String::from);

            ClaudeStreamFrame::SystemInit {
                session_id,
                cwd,
                model,
                tools,
                permission_mode,
                claude_code_version,
            }
        }
        "status" => ClaudeStreamFrame::SystemStatus {
            status: val.get("status").and_then(|v| v.as_str()).map(String::from),
            session_id: val
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(String::from),
        },
        "thinking_tokens" => ClaudeStreamFrame::SystemThinkingTokens {
            estimated_tokens: val.get("estimated_tokens").and_then(|v| v.as_u64()),
            estimated_tokens_delta: val.get("estimated_tokens_delta").and_then(|v| v.as_u64()),
        },
        "hook_started" | "hook_response" => ClaudeStreamFrame::SystemHook {
            subtype: subtype.to_string(),
        },
        other => ClaudeStreamFrame::Unknown {
            frame_type: format!("system:{}", other),
            raw: val.clone(),
        },
    }
}

fn parse_stream_event_frame(val: &JsonValue) -> ClaudeStreamFrame {
    let session_id = val
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(String::from);
    let parent_tool_use_id = val
        .get("parent_tool_use_id")
        .and_then(|v| v.as_str())
        .map(String::from);
    let api_message_id = val
        .get("api_message_id")
        .and_then(|v| v.as_str())
        .map(String::from);

    let ev = val.get("event").unwrap_or(&JsonValue::Null);
    let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("unknown");

    let event = match ev_type {
        "message_start" => {
            let msg = ev.get("message").unwrap_or(&JsonValue::Null);
            ClaudeApiStreamEvent::MessageStart {
                message_id: msg.get("id").and_then(|v| v.as_str()).map(String::from),
                model: msg.get("model").and_then(|v| v.as_str()).map(String::from),
            }
        }
        "content_block_start" => {
            let index = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let cb = ev.get("content_block").unwrap_or(&JsonValue::Null);
            let block_type = cb
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let tool_id = cb.get("id").and_then(|v| v.as_str()).map(String::from);
            let tool_name = cb.get("name").and_then(|v| v.as_str()).map(String::from);
            ClaudeApiStreamEvent::ContentBlockStart {
                index,
                block_type,
                tool_id,
                tool_name,
            }
        }
        "content_block_delta" => {
            let index = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let delta = ev.get("delta").unwrap_or(&JsonValue::Null);
            let delta_type = delta.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match delta_type {
                "text_delta" => ClaudeApiStreamEvent::TextDelta {
                    index,
                    text: delta
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                },
                "thinking_delta" => ClaudeApiStreamEvent::ThinkingDelta {
                    index,
                    thinking: delta
                        .get("thinking")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                },
                "input_json_delta" => ClaudeApiStreamEvent::InputJsonDelta {
                    index,
                    partial_json: delta
                        .get("partial_json")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                },
                other => ClaudeApiStreamEvent::Other(format!("delta:{}", other)),
            }
        }
        "content_block_stop" => {
            let index = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            ClaudeApiStreamEvent::ContentBlockStop { index }
        }
        "message_delta" => {
            let stop_reason = ev
                .get("delta")
                .and_then(|d| d.get("stop_reason"))
                .and_then(|v| v.as_str())
                .map(String::from);
            let usage = ev.get("usage").and_then(|u| parse_usage_object(u, None, None));
            ClaudeApiStreamEvent::MessageDelta { stop_reason, usage }
        }
        "message_stop" => ClaudeApiStreamEvent::MessageStop,
        other => ClaudeApiStreamEvent::Other(other.to_string()),
    };

    ClaudeStreamFrame::StreamEvent {
        session_id,
        parent_tool_use_id,
        api_message_id,
        event,
    }
}

fn parse_assistant_frame(val: &JsonValue) -> ClaudeStreamFrame {
    let session_id = val
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(String::from);
    let msg = val.get("message").unwrap_or(&JsonValue::Null);
    let message_id = msg.get("id").and_then(|v| v.as_str()).map(String::from);
    let model = msg.get("model").and_then(|v| v.as_str()).map(String::from);
    let usage = msg.get("usage").and_then(|u| parse_usage_object(u, None, None));

    let mut content = Vec::new();
    if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
        for item in arr {
            match item.get("type").and_then(|v| v.as_str()) {
                Some("text") => {
                    if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                        content.push(ClaudeContentBlock::Text(t.to_string()));
                    }
                }
                Some("thinking") => {
                    if let Some(th) = item.get("thinking").and_then(|v| v.as_str()) {
                        content.push(ClaudeContentBlock::Thinking(th.to_string()));
                    }
                }
                Some("tool_use") => {
                    let id = item
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                        .to_string();
                    let input = item.get("input").cloned().unwrap_or_else(|| json!({}));
                    content.push(ClaudeContentBlock::ToolUse { id, name, input });
                }
                _ => {}
            }
        }
    }

    let is_api_error_message = val
        .get("is_api_error_message")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let error = val.get("error").and_then(|v| v.as_str()).map(String::from);
    let api_error = val
        .get("api_error")
        .and_then(|v| v.as_str())
        .map(String::from);

    ClaudeStreamFrame::AssistantMessage {
        session_id,
        message_id,
        model,
        content,
        usage,
        is_api_error_message,
        error,
        api_error,
    }
}

fn parse_control_request_frame(val: &JsonValue) -> Result<ClaudeStreamFrame, String> {
    let request_id = val
        .get("request_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "control_request missing request_id".to_string())?
        .to_string();

    let req = val.get("request").unwrap_or(&JsonValue::Null);
    let subtype = req
        .get("subtype")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let tool_name = req
        .get("tool_name")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let display_name = req
        .get("display_name")
        .and_then(|v| v.as_str())
        .map(String::from);
    let input = req.get("input").cloned().unwrap_or_else(|| json!({}));
    let description = req
        .get("description")
        .and_then(|v| v.as_str())
        .map(String::from);
    let tool_use_id = req
        .get("tool_use_id")
        .and_then(|v| v.as_str())
        .map(String::from);

    Ok(ClaudeStreamFrame::ControlRequest(ClaudeControlRequest {
        request_id,
        subtype,
        tool_name,
        display_name,
        input,
        description,
        tool_use_id,
    }))
}

fn parse_user_frame(val: &JsonValue) -> ClaudeStreamFrame {
    let mut results = Vec::new();
    if let Some(arr) = val
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_array())
    {
        for item in arr {
            if item.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                let tool_use_id = item
                    .get("tool_use_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let is_error = item
                    .get("is_error")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let content = extract_tool_result_text(item.get("content"));
                results.push(ClaudeToolResultBlock {
                    tool_use_id,
                    content,
                    is_error,
                });
            }
        }
    }

    ClaudeStreamFrame::UserToolResults { results }
}

fn extract_tool_result_text(content: Option<&JsonValue>) -> String {
    match content {
        None | Some(JsonValue::Null) => String::new(),
        Some(JsonValue::String(s)) => s.clone(),
        Some(JsonValue::Array(arr)) => {
            let mut parts = Vec::new();
            for block in arr {
                if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                    parts.push(text.to_string());
                } else if let Some(s) = block.as_str() {
                    parts.push(s.to_string());
                }
            }
            parts.join("\n")
        }
        Some(other) => other.to_string(),
    }
}

fn parse_rate_limit_frame(val: &JsonValue) -> ClaudeStreamFrame {
    let info = val.get("rate_limit_info").unwrap_or(&JsonValue::Null);
    let status = info
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let rate_limit_type = info
        .get("rateLimitType")
        .and_then(|v| v.as_str())
        .map(String::from);

    let mut resets_at = info.get("resetsAt").and_then(|v| v.as_i64());
    let mut any_window_rejected = false;
    let mut usage_windows = Vec::new();

    if let Some(windows) = info.get("unifiedWindows").and_then(|v| v.as_object()) {
        for (name, win) in windows {
            let rejected = win.get("status").and_then(|v| v.as_str()) == Some("rejected");
            let win_resets_at = win.get("resetsAt").and_then(|v| v.as_i64());
            if rejected {
                any_window_rejected = true;
                if resets_at.is_none() {
                    resets_at = win_resets_at;
                }
            }
            if let Some(utilization) = win.get("utilization").and_then(|v| v.as_f64()) {
                usage_windows.push(ClaudeUsageWindow {
                    name: name.clone(),
                    utilization: utilization.clamp(0.0, 1.0),
                    resets_at: win_resets_at,
                    rejected,
                });
            }
        }
    }

    let resets_at_iso = resets_at.and_then(epoch_seconds_to_iso);
    let is_rejected = status == "rejected" || any_window_rejected;

    ClaudeStreamFrame::RateLimitEvent {
        status,
        resets_at,
        resets_at_iso,
        rate_limit_type,
        is_rejected,
        windows: usage_windows,
    }
}

/// One subscription usage window reported by Claude Code `rate_limit_event` frames.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeUsageWindow {
    pub name: String,
    /// Fraction used, 0.0..=1.0.
    pub utilization: f64,
    pub resets_at: Option<i64>,
    pub rejected: bool,
}

/// Builds a quota summary (same `5h: N% · weekly: N%` remaining format as agy) from the
/// last seen usage windows. A window whose reset time has passed counts as fully remaining.
pub fn claude_quota_from_windows(windows: &[ClaudeUsageWindow], now_epoch: i64) -> Option<BackendQuota> {
    if windows.is_empty() {
        return None;
    }
    let mut live: Vec<(String, f64, Option<i64>, bool)> = windows
        .iter()
        .map(|w| {
            let expired = w.resets_at.is_some_and(|r| r <= now_epoch);
            let remaining = if expired { 1.0 } else { 1.0 - w.utilization };
            let label = match w.name.as_str() {
                "five_hour" => "5h".to_string(),
                "seven_day" => "weekly".to_string(),
                other => other.to_string(),
            };
            (label, remaining, w.resets_at.filter(|_| !expired), w.rejected && !expired)
        })
        .collect();
    let rank = |label: &str| match label {
        "5h" => 0,
        "weekly" => 1,
        _ => 2,
    };
    live.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then(a.0.cmp(&b.0)));

    let summary = live
        .iter()
        .map(|(label, rem, _, _)| format!("{}: {}%", label, (rem * 100.0).round() as u32))
        .collect::<Vec<_>>()
        .join(" · ");
    let is_exhausted = live.iter().any(|(_, rem, _, rejected)| *rejected || *rem <= 1e-6);
    let reset_at = live
        .iter()
        .filter(|(_, rem, _, rejected)| !is_exhausted || *rejected || *rem <= 1e-6)
        .filter_map(|(_, _, reset, _)| *reset)
        .min()
        .and_then(epoch_seconds_to_iso);

    Some(BackendQuota {
        backend: BackendKind::ClaudeCode,
        summary,
        remaining_fraction: live.iter().map(|(_, rem, _, _)| *rem).reduce(f64::min),
        reset_at,
        is_exhausted,
        groups: Vec::new(),
    })
}

fn parse_result_frame(val: &JsonValue) -> ClaudeStreamFrame {
    let subtype = val
        .get("subtype")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let is_error = val
        .get("is_error")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let terminal_reason = val
        .get("terminal_reason")
        .and_then(|v| v.as_str())
        .map(String::from);
    let api_error = val
        .get("api_error")
        .and_then(|v| v.as_str())
        .map(String::from);
    let api_error_status = val
        .get("api_error_status")
        .and_then(|v| v.as_u64())
        .map(|n| n as u16);
    let result_text = val
        .get("result")
        .and_then(|v| v.as_str())
        .map(String::from);
    let errors = val
        .get("errors")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let session_id = val
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(String::from);
    let cost_usd = val.get("total_cost_usd").and_then(|v| v.as_f64());
    let duration_ms = val.get("duration_ms").and_then(|v| v.as_u64());
    let num_turns = val
        .get("num_turns")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    let stop_reason = val
        .get("stop_reason")
        .and_then(|v| v.as_str())
        .map(String::from);

    let usage = val
        .get("usage")
        .and_then(|u| parse_usage_object(u, cost_usd, duration_ms))
        .or_else(|| parse_model_usage_map(val.get("modelUsage"), cost_usd, duration_ms));

    let permission_denials = val
        .get("permission_denials")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|item| PermissionDenial {
                    tool_name: item
                        .get("tool_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                        .to_string(),
                    tool_use_id: item
                        .get("tool_use_id")
                        .and_then(|v| v.as_str())
                        .map(String::from),
                    tool_input: item
                        .get("tool_input")
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                })
                .collect()
        })
        .unwrap_or_default();

    ClaudeStreamFrame::Result(ClaudeTurnResult {
        subtype,
        is_error,
        terminal_reason,
        api_error,
        api_error_status,
        result_text,
        errors,
        session_id,
        usage,
        num_turns,
        stop_reason,
        permission_denials,
    })
}

fn parse_usage_object(
    u: &JsonValue,
    cost_usd: Option<f64>,
    duration_ms: Option<u64>,
) -> Option<UsageInfo> {
    if !u.is_object() {
        return None;
    }
    let input_tokens = u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let output_tokens = u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let cache_read_tokens = u.get("cache_read_input_tokens").and_then(|v| v.as_u64());
    let cache_write_tokens = u
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_u64());

    Some(UsageInfo {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        cost_usd,
        duration_ms,
    })
}

fn parse_model_usage_map(
    map_val: Option<&JsonValue>,
    fallback_cost_usd: Option<f64>,
    duration_ms: Option<u64>,
) -> Option<UsageInfo> {
    let map = map_val?.as_object()?;
    if map.is_empty() {
        return None;
    }
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut cache_read = 0u64;
    let mut cache_write = 0u64;
    let mut total_cost = 0.0f64;
    let mut has_cost = false;

    for (_model, entry) in map {
        input_tokens += entry
            .get("inputTokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        output_tokens += entry
            .get("outputTokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        cache_read += entry
            .get("cacheReadInputTokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        cache_write += entry
            .get("cacheCreationInputTokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if let Some(c) = entry.get("costUSD").and_then(|v| v.as_f64()) {
            total_cost += c;
            has_cost = true;
        }
    }

    Some(UsageInfo {
        input_tokens,
        output_tokens,
        cache_read_tokens: if cache_read > 0 { Some(cache_read) } else { None },
        cache_write_tokens: if cache_write > 0 {
            Some(cache_write)
        } else {
            None
        },
        cost_usd: fallback_cost_usd.or(if has_cost { Some(total_cost) } else { None }),
        duration_ms,
    })
}

pub fn epoch_seconds_to_iso(secs: i64) -> Option<String> {
    DateTime::<Utc>::from_timestamp(secs, 0)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Secs, true))
}

// ============================================================================
// Tool Classification & Target Path Extraction Helpers
// ============================================================================

/// Classifies a Claude Code tool name into `ReadOnly` vs `SideEffect`.
pub fn classify_tool(tool_name: &str) -> ToolCategory {
    match tool_name {
        "Read" | "Glob" | "Grep" | "LS" | "ListDir" | "WebSearch" | "WebFetch" => {
            ToolCategory::ReadOnly
        }
        _ => ToolCategory::SideEffect,
    }
}

/// Returns `true` iff the tool is a known read-only tool AND its corresponding tool group
/// is enabled in `tool_config` (`allow_files_read` for file reads, `allow_web` for web tools).
pub fn is_auto_approvable_readonly(tool_name: &str, tool_config: &AgentToolConfig) -> bool {
    match tool_name {
        "Read" | "Glob" | "Grep" | "LS" | "ListDir" => tool_config.allow_files_read,
        "WebSearch" | "WebFetch" => tool_config.allow_web,
        _ => false,
    }
}

/// Extracts candidate file/directory paths from a tool's JSON input for display on
/// Approval cards and audit logs.
pub fn extract_target_paths(tool_input: &JsonValue) -> Vec<String> {
    let mut paths = Vec::new();
    let Some(obj) = tool_input.as_object() else {
        return paths;
    };

    const SINGLE_PATH_KEYS: &[&str] = &[
        "file_path",
        "path",
        "notebook_path",
        "target_file",
        "destination",
        "src",
        "dest",
        "directory",
        "cwd",
    ];

    for key in SINGLE_PATH_KEYS {
        if let Some(s) = obj.get(*key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !paths.iter().any(|p| p == trimmed) {
                paths.push(trimmed.to_string());
            }
        }
    }

    if let Some(arr) = obj.get("paths").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() && !paths.iter().any(|p| p == trimmed) {
                    paths.push(trimmed.to_string());
                }
            }
        }
    }

    paths
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_extracts_semver() {
        assert_eq!(
            parse_claude_version("2.1.339 (Claude Code)\n"),
            Some("2.1.339".to_string())
        );
        assert_eq!(parse_claude_version("  \n"), None);
        assert_eq!(
            parse_claude_version("custom-dev-build"),
            Some("custom-dev-build".to_string())
        );
    }

    #[test]
    fn parse_auth_status_logged_in_strips_pii() {
        let raw_json = r#"{
            "loggedIn": true,
            "authMethod": "claude.ai",
            "apiProvider": "firstParty",
            "loginExpiresAt": "2026-12-31T00:00:00Z",
            "subscriptionType": "pro",
            "planTier": "pro",
            "storedClaudeAiLogin": true,
            "email": "secret-user@example.com",
            "orgId": "org_123456789",
            "orgName": "Secret Corp"
        }"#;

        let status = parse_auth_status(Some(0), raw_json).unwrap();
        assert!(status.logged_in);
        assert_eq!(status.auth_method.as_deref(), Some("claude.ai"));
        assert_eq!(status.plan_tier.as_deref(), Some("pro"));
        assert_eq!(status.account_label.as_deref(), Some("claude.ai (pro)"));

        // Verify zero PII leaks into Debug representation or account_label
        let debug_str = format!("{:?}", status);
        assert!(!debug_str.contains("secret-user@example.com"));
        assert!(!debug_str.contains("org_123456789"));
        assert!(!debug_str.contains("Secret Corp"));
    }

    #[test]
    fn parse_auth_status_logged_out_exit_1_still_parses_cleanly() {
        let raw_json = r#"{
            "loggedIn": false,
            "authMethod": "none",
            "apiProvider": "firstParty",
            "loginExpiresAt": null
        }"#;

        let status = parse_auth_status(Some(1), raw_json).unwrap();
        assert!(!status.logged_in);
        assert_eq!(status.auth_method, None);
        assert_eq!(status.account_label, None);
    }

    #[test]
    fn parse_auth_status_requires_exit_zero_for_logged_in() {
        let raw_json = r#"{"loggedIn": true, "authMethod": "claude.ai"}"#;
        let status = parse_auth_status(Some(1), raw_json).unwrap();
        assert!(!status.logged_in);
        assert_eq!(status.account_label, None);
    }

    #[test]
    fn parse_auth_status_rejects_malformed_or_empty() {
        assert!(parse_auth_status(Some(1), "").is_err());
        assert!(parse_auth_status(Some(0), "not json at all").is_err());
    }

    #[test]
    fn stdin_builders_match_verified_wire_protocol() {
        let init: JsonValue = serde_json::from_str(&build_initialize_request("init-1")).unwrap();
        assert_eq!(init["type"], "control_request");
        assert_eq!(init["request_id"], "init-1");
        assert_eq!(init["request"]["subtype"], "initialize");

        let msg: JsonValue = serde_json::from_str(&build_user_message("Hello", &[])).unwrap();
        assert_eq!(msg["type"], "user");
        assert_eq!(msg["message"]["role"], "user");
        assert_eq!(msg["message"]["content"], "Hello");

        let att = MessageAttachment {
            id: "a1".into(),
            original_name: "notes.txt".into(),
            stored_path: "/ws/.agentdesk/attachments/notes.txt".into(),
            mime_type: "text/plain".into(),
            size_bytes: 42,
            is_image: false,
        };
        let msg_with_att: JsonValue =
            serde_json::from_str(&build_user_message("Read this", &[att])).unwrap();
        let content_str = msg_with_att["message"]["content"].as_str().unwrap();
        assert!(content_str.contains("Read this"));
        assert!(content_str.contains("/ws/.agentdesk/attachments/notes.txt"));

        let allow: JsonValue = serde_json::from_str(&build_permission_allow_response(
            "req-9",
            &json!({"file_path": "README.md"}),
        ))
        .unwrap();
        assert_eq!(allow["type"], "control_response");
        assert_eq!(allow["response"]["subtype"], "success");
        assert_eq!(allow["response"]["request_id"], "req-9");
        assert_eq!(allow["response"]["response"]["behavior"], "allow");
        assert_eq!(
            allow["response"]["response"]["updatedInput"]["file_path"],
            "README.md"
        );

        let deny: JsonValue = serde_json::from_str(&build_permission_deny_response(
            "req-10",
            "Blocked by compliance",
        ))
        .unwrap();
        assert_eq!(deny["response"]["request_id"], "req-10");
        assert_eq!(deny["response"]["response"]["behavior"], "deny");
        assert_eq!(
            deny["response"]["response"]["message"],
            "Blocked by compliance"
        );
    }

    #[test]
    fn parse_system_init_and_control_response() {
        let cr_line = r#"{"type":"control_response","response":{"subtype":"success","request_id":"init-1","response":{"claude_code_version":"2.1.339","current_permission_mode":"manual"}}}"#;
        match parse_stream_line(cr_line).unwrap().unwrap() {
            ClaudeStreamFrame::ControlResponse {
                request_id,
                subtype,
                claude_code_version,
                current_permission_mode,
                ..
            } => {
                assert_eq!(request_id.as_deref(), Some("init-1"));
                assert_eq!(subtype, "success");
                assert_eq!(claude_code_version.as_deref(), Some("2.1.339"));
                assert_eq!(current_permission_mode.as_deref(), Some("manual"));
            }
            other => panic!("unexpected frame: {:?}", other),
        }

        let init_line = r#"{"type":"system","subtype":"init","session_id":"sess-abc","cwd":"/tmp/ws","model":"claude-sonnet-5-5","tools":["Read","Write"],"permissionMode":"manual","claude_code_version":"2.1.339"}"#;
        match parse_stream_line(init_line).unwrap().unwrap() {
            ClaudeStreamFrame::SystemInit {
                session_id,
                tools,
                permission_mode,
                ..
            } => {
                assert_eq!(session_id, "sess-abc");
                assert_eq!(tools, vec!["Read", "Write"]);
                assert_eq!(permission_mode.as_deref(), Some("manual"));
            }
            other => panic!("unexpected frame: {:?}", other),
        }
    }

    #[test]
    fn parse_stream_event_deltas_text_thinking_and_tool_json() {
        let text_line = r#"{"type":"stream_event","session_id":"s1","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello "}}}"#;
        match parse_stream_line(text_line).unwrap().unwrap() {
            ClaudeStreamFrame::StreamEvent {
                event: ClaudeApiStreamEvent::TextDelta { index: 0, text },
                ..
            } => assert_eq!(text, "Hello "),
            other => panic!("unexpected: {:?}", other),
        }

        let thinking_line = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Let me think"}}}"#;
        match parse_stream_line(thinking_line).unwrap().unwrap() {
            ClaudeStreamFrame::StreamEvent {
                event:
                    ClaudeApiStreamEvent::ThinkingDelta {
                        index: 0,
                        thinking,
                    },
                ..
            } => assert_eq!(thinking, "Let me think"),
            other => panic!("unexpected: {:?}", other),
        }

        let tool_json_line = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"file_path\":"}}}"#;
        match parse_stream_line(tool_json_line).unwrap().unwrap() {
            ClaudeStreamFrame::StreamEvent {
                event:
                    ClaudeApiStreamEvent::InputJsonDelta {
                        index: 1,
                        partial_json,
                    },
                ..
            } => assert_eq!(partial_json, "{\"file_path\":"),
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn parse_assistant_tool_use_and_user_tool_result() {
        let asst_line = r#"{"type":"assistant","session_id":"s1","message":{"id":"msg_1","model":"claude-sonnet-5-5","content":[{"type":"text","text":"Checking file"},{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"README.md"}}],"usage":{"input_tokens":100,"output_tokens":25}}}"#;
        match parse_stream_line(asst_line).unwrap().unwrap() {
            ClaudeStreamFrame::AssistantMessage {
                content,
                usage,
                is_api_error_message,
                ..
            } => {
                assert!(!is_api_error_message);
                assert_eq!(content.len(), 2);
                assert_eq!(
                    content[1],
                    ClaudeContentBlock::ToolUse {
                        id: "toolu_01".into(),
                        name: "Read".into(),
                        input: json!({"file_path": "README.md"}),
                    }
                );
                assert_eq!(usage.unwrap().input_tokens, 100);
            }
            other => panic!("unexpected: {:?}", other),
        }

        let user_line = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_01","content":[{"type":"text","text":"file contents"}],"is_error":false}]}}"#;
        match parse_stream_line(user_line).unwrap().unwrap() {
            ClaudeStreamFrame::UserToolResults { results } => {
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].tool_use_id, "toolu_01");
                assert_eq!(results[0].content, "file contents");
                assert!(!results[0].is_error);
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn parse_control_request_can_use_tool() {
        let req_line = r#"{"type":"control_request","request_id":"perm-42","request":{"subtype":"can_use_tool","tool_name":"Write","display_name":"Write File","input":{"file_path":"hello.txt","content":"hi"},"description":"Write hello.txt","tool_use_id":"toolu_99"}}"#;
        match parse_stream_line(req_line).unwrap().unwrap() {
            ClaudeStreamFrame::ControlRequest(req) => {
                assert_eq!(req.request_id, "perm-42");
                assert_eq!(req.subtype, "can_use_tool");
                assert_eq!(req.tool_name, "Write");
                assert_eq!(req.tool_use_id.as_deref(), Some("toolu_99"));
                assert_eq!(extract_target_paths(&req.input), vec!["hello.txt"]);
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn parse_rate_limit_event_rejected_and_allowed() {
        let rejected = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1800000000,"rateLimitType":"five_hour","unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":1800000000,"status":"rejected"}}}}"#;
        match parse_stream_line(rejected).unwrap().unwrap() {
            ClaudeStreamFrame::RateLimitEvent {
                status,
                resets_at,
                resets_at_iso,
                rate_limit_type,
                is_rejected,
                ..
            } => {
                assert_eq!(status, "rejected");
                assert!(is_rejected);
                assert_eq!(resets_at, Some(1800000000));
                assert!(resets_at_iso.unwrap().starts_with("2027-01-15T"));
                assert_eq!(rate_limit_type.as_deref(), Some("five_hour"));
            }
            other => panic!("unexpected: {:?}", other),
        }

        let allowed = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour"}}"#;
        match parse_stream_line(allowed).unwrap().unwrap() {
            ClaudeStreamFrame::RateLimitEvent { is_rejected, .. } => {
                assert!(!is_rejected);
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn rate_limit_event_windows_build_5h_and_weekly_quota() {
        // Real frame shape captured from Claude Code stream-json (Dec 2026).
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1797249600,"rateLimitType":"five_hour","unifiedWindows":{"seven_day":{"utilization":0.23,"resetsAt":1797814800,"status":"allowed"},"five_hour":{"utilization":0.5,"resetsAt":1797249600,"status":"allowed"}}}}"#;
        let windows = match parse_stream_line(line).unwrap().unwrap() {
            ClaudeStreamFrame::RateLimitEvent { windows, .. } => windows,
            other => panic!("unexpected: {:?}", other),
        };
        assert_eq!(windows.len(), 2);

        let q = claude_quota_from_windows(&windows, 1797240000).unwrap();
        assert_eq!(q.summary, "5h: 50% · weekly: 77%");
        assert!(!q.is_exhausted);
        assert_eq!(q.remaining_fraction, Some(0.5));

        // After the 5h window resets, it shows as full again.
        let q = claude_quota_from_windows(&windows, 1797250000).unwrap();
        assert_eq!(q.summary, "5h: 100% · weekly: 77%");

        assert!(claude_quota_from_windows(&[], 0).is_none());
    }

    #[test]
    fn parse_result_success_vs_is_error_true_with_subtype_success_gotcha() {
        let ok_line = r#"{"type":"result","subtype":"success","is_error":false,"result":"All done","session_id":"sess-1","total_cost_usd":0.0123,"duration_ms":1450,"num_turns":2,"terminal_reason":"completed","usage":{"input_tokens":500,"output_tokens":120,"cache_read_input_tokens":50,"cache_creation_input_tokens":10}}"#;
        match parse_stream_line(ok_line).unwrap().unwrap() {
            ClaudeStreamFrame::Result(res) => {
                assert!(!res.effective_is_error());
                assert_eq!(res.result_text.as_deref(), Some("All done"));
                assert_eq!(res.session_id.as_deref(), Some("sess-1"));
                let usage = res.usage.unwrap();
                assert_eq!(usage.input_tokens, 500);
                assert_eq!(usage.output_tokens, 120);
                assert_eq!(usage.cache_read_tokens, Some(50));
                assert_eq!(usage.cache_write_tokens, Some(10));
                assert_eq!(usage.cost_usd, Some(0.0123));
                assert_eq!(usage.duration_ms, Some(1450));
            }
            other => panic!("unexpected: {:?}", other),
        }

        // Exact gotcha verified in #4: unauth failure emits subtype:"success" with is_error:true!
        let unauth_gotcha = r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in","session_id":"sess-2","terminal_reason":"api_error","api_error":"no_credential","api_error_status":401}"#;
        match parse_stream_line(unauth_gotcha).unwrap().unwrap() {
            ClaudeStreamFrame::Result(res) => {
                assert_eq!(res.subtype, "success");
                assert!(res.is_error);
                assert!(res.effective_is_error());
                assert!(res.error_summary().contains("no_credential"));
            }
            other => panic!("unexpected: {:?}", other),
        }
    }
}
