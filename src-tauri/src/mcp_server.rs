//! Local MCP server so an external Dispatcher (Claude Code, or any MCP client) can drive AgentDesk.
//!
//! - Streamable HTTP, JSON responses only (no SSE), at `http://127.0.0.1:<port>/mcp`.
//! - Off unless `AGENTDESK_MCP_TOKEN` (>= 32 chars) is set when AgentDesk starts. The token is read
//!   once and removed from this process's environment, so the CLIs AgentDesk spawns never inherit
//!   it: a client registered with header `Authorization: Bearer ${AGENTDESK_MCP_TOKEN}` works from
//!   the user's own shell but gets 401 inside AgentDesk agents.
//! - Every turn still goes through the normal gates (pause, concurrency cap, rate limits,
//!   compliance + destructive-command guards); `dispatch_task` re-plans the wave like the Go button.
//! - `request_review` starts a review in a new thread and refuses a reviewer that wrote the PR;
//!   `send_message` refuses review requests to task agents and review requests in an old thread.
//! - `create_project` creates a project (Team Lead + channel), optionally with shell for the Lead.
//! - `create_agent` adds an agent (never autonomous; shell/web/MCP off unless asked; duplicate
//!   names refused).
//! - Deliberately NOT exposed: merging PRs, answering tool approvals, deleting or editing agents,
//!   deleting threads/worktrees, settings, API keys, memory and MCP configuration.

use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::State as AxState,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands;
use crate::orchestration::review_guard;
use crate::models::{
    ActivityKind, ActivityLogEntry, AgentToolConfig, BackendKind, CreateAgentInput, CreateProjectInput,
    CreateThreadInput, SendChannelMessageInput, UpdateAgentInput,
    SendMessageInput, EVENT_ACTIVITY_LOGGED, EVENT_AGENTS_UPDATED,
};
use crate::state::AppState;

pub const TOKEN_ENV: &str = "AGENTDESK_MCP_TOKEN";
pub const PORT_ENV: &str = "AGENTDESK_MCP_PORT";
pub const DEFAULT_PORT: u16 = 47821;
const MIN_TOKEN_LEN: usize = 32;
/// Newest first; an unknown client version gets the newest.
const SUPPORTED_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const DEFAULT_MESSAGE_LIMIT: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpConfig {
    token: String,
    port: u16,
}

/// Reads and REMOVES the token from the environment. Call first thing in `run()`, before any
/// thread or child process exists. `Ok(None)` = server disabled.
pub fn take_config_from_env() -> Result<Option<McpConfig>, String> {
    let token = std::env::var(TOKEN_ENV).ok();
    std::env::remove_var(TOKEN_ENV);
    let port = std::env::var(PORT_ENV).ok();
    parse_config(token.as_deref(), port.as_deref())
}

fn parse_config(token: Option<&str>, port: Option<&str>) -> Result<Option<McpConfig>, String> {
    let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if token.len() < MIN_TOKEN_LEN {
        return Err(format!(
            "{TOKEN_ENV} must be at least {MIN_TOKEN_LEN} characters; MCP server not started"
        ));
    }
    let port = match port.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => p
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(|| format!("{PORT_ENV}=`{p}` is not a valid port; MCP server not started"))?,
        None => DEFAULT_PORT,
    };
    Ok(Some(McpConfig {
        token: token.to_string(),
        port,
    }))
}

#[derive(Clone)]
struct Ctx {
    app: AppHandle,
    token: Arc<str>,
    port: u16,
}

/// Binds 127.0.0.1 only and serves until the app exits. Problems go to the Activity Log.
pub async fn serve(app: AppHandle, cfg: McpConfig) {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], cfg.port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            log_activity(
                &app,
                ActivityKind::Error,
                format!("MCP server could not listen on {addr}: {e}"),
                None,
            );
            return;
        }
    };
    log_activity(
        &app,
        ActivityKind::System,
        format!("MCP server listening on http://{addr}/mcp"),
        None,
    );
    let ctx = Ctx {
        app: app.clone(),
        token: Arc::from(cfg.token),
        port: cfg.port,
    };
    let router = Router::new()
        .route(
            "/mcp",
            post(handle_post).get(method_not_allowed).delete(method_not_allowed),
        )
        .with_state(ctx);
    if let Err(e) = axum::serve(listener, router).await {
        log_activity(&app, ActivityKind::Error, format!("MCP server stopped: {e}"), None);
    }
}

async fn method_not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn handle_post(AxState(ctx): AxState<Ctx>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(status) = authorize(&headers, &ctx.token, ctx.port) {
        return status.into_response();
    }
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return json_response(rpc_error(Value::Null, -32700, &format!("Parse error: {e}"))),
    };
    match route(&msg) {
        Route::Notification => StatusCode::ACCEPTED.into_response(),
        Route::Reply(v) => json_response(v),
        Route::CallTool { id, name, args } => {
            let result = match call_tool(&ctx.app, &name, &args).await {
                Ok(v) => tool_result(&v, false),
                Err(e) => tool_result(&Value::String(e), true),
            };
            json_response(json!({"jsonrpc": "2.0", "id": id, "result": result}))
        }
    }
}

fn json_response(v: Value) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        v.to_string(),
    )
        .into_response()
}

/// Host check blocks DNS rebinding, Origin check blocks browser pages, then the bearer token.
fn authorize(headers: &HeaderMap, token: &str, port: u16) -> Result<(), StatusCode> {
    let get = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    let host = get(header::HOST).unwrap_or("");
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return Err(StatusCode::FORBIDDEN);
    }
    if let Some(origin) = get(header::ORIGIN) {
        let ok = ["http://127.0.0.1", "http://localhost"]
            .iter()
            .any(|p| origin == *p || origin.starts_with(&format!("{p}:")));
        if !ok {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    let presented = get(header::AUTHORIZATION)
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if constant_time_eq(presented.as_bytes(), token.as_bytes()) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, PartialEq)]
enum Route {
    Notification,
    Reply(Value),
    CallTool { id: Value, name: String, args: Value },
}

/// Pure JSON-RPC routing (everything except running a tool).
fn route(msg: &Value) -> Route {
    if msg.is_array() {
        return Route::Reply(rpc_error(Value::Null, -32600, "Batch requests are not supported"));
    }
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        // A response or garbage: nothing to answer.
        return Route::Notification;
    };
    let Some(id) = msg.get("id").cloned() else {
        return Route::Notification;
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let ok = |result: Value| Route::Reply(json!({"jsonrpc": "2.0", "id": id.clone(), "result": result}));
    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| SUPPORTED_VERSIONS.contains(v))
                .unwrap_or(SUPPORTED_VERSIONS[0]);
            ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "agentdesk", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({"tools": tool_defs()})),
        "tools/call" => match params.get("name").and_then(Value::as_str) {
            Some(name) => Route::CallTool {
                id,
                name: name.to_string(),
                args: params.get("arguments").cloned().unwrap_or_else(|| json!({})),
            },
            None => Route::Reply(rpc_error(id, -32602, "tools/call needs `name`")),
        },
        other => Route::Reply(rpc_error(id, -32601, &format!("Method not found: {other}"))),
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_result(v: &Value, is_error: bool) -> Value {
    let text = match v {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

const INSTRUCTIONS: &str = "AgentDesk runs coding agents (Claude Code / agy) for the mech game repo. \
Typical loop: plan_dispatch_wave(repo_path) -> dispatch_task for a task in the wave -> send_message \
to the new agent (create_agent adds standing agents such as reviewers or dispatch templates) -> poll get_thread_messages -> list_pull_requests. A human merges PRs and answers \
tool approvals in the AgentDesk window; this server cannot. docs/STATUS.md is never written by AgentDesk.";

fn tool_defs() -> Value {
    let repo = json!({"type": "string", "description": "Absolute path of the game repo MAIN checkout (has docs/STATUS.md), not a worktree."});
    let read_only = json!({"readOnlyHint": true, "openWorldHint": false});
    json!([
        {
            "name": "list_agents",
            "description": "List AgentDesk agents: id, name, backend, model, workspace, status, paused.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": read_only,
        },
        {
            "name": "list_threads",
            "description": "List conversation threads, optionally for one agent.",
            "inputSchema": {"type": "object", "properties": {"agent_id": {"type": "string"}}},
            "annotations": read_only,
        },
        {
            "name": "get_thread_messages",
            "description": "Last messages of a thread (default 20), oldest first. Use it to follow an agent's progress after send_message.",
            "inputSchema": {"type": "object", "properties": {
                "thread_id": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 200}
            }, "required": ["thread_id"]},
            "annotations": read_only,
        },
        {
            "name": "list_pending_approvals",
            "description": "Tool approvals waiting for the human in the AgentDesk window (read-only; they cannot be answered here).",
            "inputSchema": {"type": "object", "properties": {"thread_id": {"type": "string"}}},
            "annotations": read_only,
        },
        {
            "name": "agent_usage_summary",
            "description": "Today's turns, tokens and cost per agent, plus paused state.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": read_only,
        },
        {
            "name": "plan_dispatch_wave",
            "description": "Read docs/STATUS.md + docs/tasks and return the tasks that may start now (and why others are held back). Never writes files.",
            "inputSchema": {"type": "object", "properties": {"repo_path": repo}, "required": ["repo_path"]},
            "annotations": read_only,
        },
        {
            "name": "list_task_worktrees",
            "description": "Task worktrees (../mech-wt/T-XXX) with branch and dirty state.",
            "inputSchema": {"type": "object", "properties": {"repo_path": repo}, "required": ["repo_path"]},
            "annotations": read_only,
        },
        {
            "name": "list_pull_requests",
            "description": "Open PRs with CI state, mergeability and review tier (via gh).",
            "inputSchema": {"type": "object", "properties": {"repo_path": repo}, "required": ["repo_path"]},
            "annotations": read_only,
        },
        {
            "name": "dispatch_task",
            "description": "Same as the Go button: re-plans the wave, creates ../mech-wt/<task_id> on the task branch and, with template_agent_id, a new agent that works only in that worktree. Does not start a turn: call send_message next.",
            "inputSchema": {"type": "object", "properties": {
                "repo_path": repo,
                "task_id": {"type": "string", "description": "e.g. T-001"},
                "template_agent_id": {"type": "string"}
            }, "required": ["repo_path", "task_id"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false},
        },
        {
            "name": "create_agent",
            "description": "Create an agent (e.g. agy-reviewer, or a template for dispatch_task). Never autonomous (the human enables that, or uses Automated mode). File read/write are on; shell, web and MCP tools are off unless set. Refuses a name that already exists and returns that agent's id instead.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "backend": {"type": "string", "enum": ["claude_code", "agy", "gemini_cli", "api_key"]},
                "workspace_path": {"type": "string", "description": "Absolute path of an existing directory the agent works in."},
                "role_prompt": {"type": "string", "description": "System role. For a dispatch_task template, include T-XXX (replaced by the task id)."},
                "model": {"type": "string", "description": "Model id; empty = the CLI default."},
                "allow_shell": {"type": "boolean"},
                "allow_web": {"type": "boolean"},
                "allow_mcp": {"type": "boolean", "description": "Let the agent use the CLI's MCP servers (e.g. blender, Roblox_Studio)."},
                "auto_approve_readonly": {"type": "boolean", "description": "Default true."}
            }, "required": ["name", "backend", "workspace_path"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false},
        },
        {
            "name": "create_project",
            "description": "Create an AgentDesk project: a Team Lead agent, a linked channel, and shared rules written to CLAUDE.md and AGENTS.md in the workspace. Optionally give the Lead shell access (git, gh) and launch it with the project prompt.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "workspace_path": {"type": "string", "description": "Existing folder; locked after creation."},
                "description": {"type": "string"},
                "project_prompt": {"type": "string", "description": "Goal sent to the Lead on launch."},
                "shared_rules": {"type": "string"},
                "allowed_backends": {"type": "array", "items": {"type": "string", "enum": ["claude_code", "agy", "gemini_cli", "api_key"]}},
                "lead_backend": {"type": "string", "enum": ["claude_code", "agy", "gemini_cli", "api_key"]},
                "lead_model": {"type": "string"},
                "require_team_plan_approval": {"type": "boolean", "description": "Default true."},
                "lead_allow_shell": {"type": "boolean", "description": "Default false."},
                "auto_launch": {"type": "boolean", "description": "Send the project prompt to the Lead now. Default false."}
            }, "required": ["name", "workspace_path", "allowed_backends", "lead_backend"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true},
        },
        {
            "name": "request_review",
            "description": "Start a review of an open PR in a NEW thread of reviewer_agent_id. Refused when that agent wrote the PR (works in the task's worktree, is the task agent, or has the PR branch checked out). Use this for every review.",
            "inputSchema": {"type": "object", "properties": {
                "repo_path": repo,
                "pr_number": {"type": "integer", "minimum": 1},
                "reviewer_agent_id": {"type": "string"},
                "instructions": {"type": "string", "description": "Extra review instructions (optional)."}
            }, "required": ["repo_path", "pr_number", "reviewer_agent_id"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true},
        },
        {
            "name": "send_channel_message",
            "description": "Post a message into a shared channel as the human, starting the normal channel routing (the channel's lead or @mentioned agents reply). Returns at once.",
            "inputSchema": {"type": "object", "properties": {
                "channel_id": {"type": "string"},
                "content": {"type": "string"}
            }, "required": ["channel_id", "content"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true},
        },
        {
            "name": "send_message",
            "description": "Send a prompt to an agent and start a turn (returns immediately). Pass thread_id to continue a thread, or agent_id to open a new one. Paused agents, the concurrency cap and all compliance guards still apply.",
            "inputSchema": {"type": "object", "properties": {
                "content": {"type": "string"},
                "thread_id": {"type": "string"},
                "agent_id": {"type": "string"}
            }, "required": ["content"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true},
        },
        {
            "name": "stop_thread",
            "description": "Stop the running turn of a thread (kills the CLI process tree).",
            "inputSchema": {"type": "object", "properties": {"thread_id": {"type": "string"}}, "required": ["thread_id"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false},
        },
    ])
}

fn arg(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn req(args: &Value, key: &str) -> Result<String, String> {
    arg(args, key).ok_or_else(|| format!("`{key}` is required"))
}

fn to_json<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn flag(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// Builds the agent from MCP arguments. Autonomous mode is never settable over MCP.
fn create_agent_input(args: &Value) -> Result<CreateAgentInput, String> {
    let backend: BackendKind = serde_json::from_value(Value::String(req(args, "backend")?))
        .map_err(|_| "`backend` must be one of claude_code, agy, gemini_cli, api_key".to_string())?;
    Ok(CreateAgentInput {
        name: req(args, "name")?,
        avatar: "🤖|0".to_string(),
        role_prompt: args.get("role_prompt").and_then(Value::as_str).unwrap_or("").to_string(),
        backend,
        model: arg(args, "model").unwrap_or_default(),
        workspace_path: req(args, "workspace_path")?,
        tool_config: AgentToolConfig {
            allow_shell: flag(args, "allow_shell", false),
            allow_web: flag(args, "allow_web", false),
            allow_mcp: flag(args, "allow_mcp", false),
            ..AgentToolConfig::default()
        },
        auto_approve_readonly: flag(args, "auto_approve_readonly", true),
        autonomous_mode: false,
    })
}

/// Tells an open AgentDesk window to reload its agent list.
async fn emit_agents_updated(app: &AppHandle) {
    if let Ok(agents) = commands::list_agents(app.state::<AppState>()).await {
        let _ = app.emit(EVENT_AGENTS_UPDATED, agents);
    }
}

async fn call_tool(app: &AppHandle, name: &str, args: &Value) -> Result<Value, String> {
    let st = || app.state::<AppState>();
    match name {
        "list_agents" => {
            let state = st();
            let agents = commands::list_agents(st()).await?;
            Ok(Value::Array(
                agents
                    .into_iter()
                    .map(|a| {
                        json!({
                            "id": a.id,
                            "name": a.name,
                            "backend": a.backend,
                            "model": a.model,
                            "workspacePath": a.workspace_path,
                            "status": a.status,
                            "autonomousMode": a.autonomous_mode,
                            "paused": state.is_agent_paused(&a.id),
                        })
                    })
                    .collect(),
            ))
        }
        "list_threads" => to_json(commands::list_threads(st(), arg(args, "agent_id")).await?),
        "get_thread_messages" => {
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, 200) as usize)
                .unwrap_or(DEFAULT_MESSAGE_LIMIT);
            let mut msgs = commands::get_thread_messages(st(), req(args, "thread_id")?, None, None).await?;
            let skip = msgs.len().saturating_sub(limit);
            to_json(msgs.split_off(skip))
        }
        "list_pending_approvals" => {
            to_json(commands::list_pending_approvals(st(), arg(args, "thread_id")).await?)
        }
        "agent_usage_summary" => to_json(commands::agent_usage_summary(st()).await?),
        "plan_dispatch_wave" => to_json(commands::plan_dispatch_wave(req(args, "repo_path")?).await?),
        "list_task_worktrees" => to_json(commands::list_task_worktrees(req(args, "repo_path")?).await?),
        "list_pull_requests" => to_json(commands::list_pull_requests(st(), req(args, "repo_path")?).await?),
        "dispatch_task" => {
            let input = commands::CreateTaskWorktreeInput {
                repo_path: req(args, "repo_path")?,
                task_id: req(args, "task_id")?,
                template_agent_id: arg(args, "template_agent_id"),
            };
            let summary = format!("MCP dispatch_task {}", input.task_id);
            let created = commands::create_task_worktree(st(), input).await?;
            log_activity(app, ActivityKind::System, summary, Some(to_json(&created)?));
            if created.agent.is_some() {
                emit_agents_updated(app).await;
            }
            to_json(created)
        }
        "create_agent" => {
            let input = create_agent_input(args)?;
            if let Some(existing) = commands::list_agents(st())
                .await?
                .into_iter()
                .find(|a| a.name.trim().eq_ignore_ascii_case(input.name.trim()))
            {
                return Err(format!(
                    "An agent named `{}` already exists (id {}). Use it, or pick another name.",
                    existing.name, existing.id
                ));
            }
            let agent = commands::create_agent(st(), input).await?;
            log_activity(
                app,
                ActivityKind::System,
                format!("MCP create_agent `{}` ({})", agent.name, agent.backend.as_str()),
                Some(json!({"agentId": agent.id, "workspacePath": agent.workspace_path})),
            );
            emit_agents_updated(app).await;
            Ok(json!({
                "id": agent.id,
                "name": agent.name,
                "backend": agent.backend,
                "model": agent.model,
                "workspacePath": agent.workspace_path,
                "toolConfig": agent.tool_config,
                "autonomousMode": agent.autonomous_mode,
            }))
        }
        "create_project" => {
            let backend_of = |v: &Value| -> Result<BackendKind, String> {
                serde_json::from_value(v.clone()).map_err(|_| format!("unknown backend {v}"))
            };
            let allowed_backends = args
                .get("allowed_backends")
                .and_then(Value::as_array)
                .ok_or("`allowed_backends` is required")?
                .iter()
                .map(backend_of)
                .collect::<Result<Vec<_>, _>>()?;
            let lead_backend = backend_of(args.get("lead_backend").ok_or("`lead_backend` is required")?)?;
            let text = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let input = CreateProjectInput {
                name: req(args, "name")?,
                description: text("description"),
                workspace_path: req(args, "workspace_path")?,
                project_prompt: text("project_prompt"),
                shared_rules: text("shared_rules"),
                allowed_backends,
                lead_backend,
                lead_model: text("lead_model"),
                require_team_plan_approval: flag(args, "require_team_plan_approval", true),
                // Launch only after the Lead's tools are set, below.
                auto_launch: false,
            };
            let project = commands::create_project(app.clone(), st(), input).await?;
            let lead_id = project.lead_agent_id.clone().ok_or("project has no lead agent")?;
            if flag(args, "lead_allow_shell", false) {
                let lead = st().db.get_agent(&lead_id).map_err(|e| e.to_string())?;
                st().db
                    .update_agent(UpdateAgentInput {
                        id: lead_id.clone(),
                        name: None,
                        avatar: None,
                        role_prompt: None,
                        backend: None,
                        model: None,
                        workspace_path: None,
                        tool_config: Some(AgentToolConfig { allow_shell: true, ..lead.tool_config }),
                        auto_approve_readonly: None,
                        autonomous_mode: None,
                    })
                    .map_err(|e| e.to_string())?;
            }
            log_activity(
                app,
                ActivityKind::System,
                format!("MCP create_project `{}` ({})", project.name, project.workspace_path),
                Some(json!({"projectId": project.id, "leadAgentId": lead_id})),
            );
            emit_agents_updated(app).await;
            let launched = if flag(args, "auto_launch", false) {
                Some(commands::launch_project_lead(app.clone(), st(), project.id.clone(), None).await?.id)
            } else {
                None
            };
            Ok(json!({
                "projectId": project.id,
                "leadAgentId": lead_id,
                "channelId": project.channel_id,
                "workspacePath": project.workspace_path,
                "launchedMessageId": launched,
            }))
        }
        "request_review" => {
            let repo_path = req(args, "repo_path")?;
            let number = args
                .get("pr_number")
                .and_then(Value::as_u64)
                .ok_or("`pr_number` is required")?;
            let reviewer_id = req(args, "reviewer_agent_id")?;
            let pr = commands::list_pull_requests(st(), repo_path.clone())
                .await?
                .into_iter()
                .find(|p| p.number == number)
                .ok_or_else(|| format!("PR #{number} is not an open PR in {repo_path}"))?;
            let reviewer = st().db.get_agent(&reviewer_id).map_err(|e| e.to_string())?;
            let reviewer_branch =
                review_guard::checkout_branch(std::path::Path::new(&reviewer.workspace_path));
            if let Some(reason) = review_guard::self_review_reason(
                &reviewer,
                pr.task_id.as_deref(),
                &pr.branch,
                reviewer_branch.as_deref(),
            ) {
                log_activity(
                    app,
                    ActivityKind::System,
                    format!("MCP request_review refused for PR #{number}: {reason}"),
                    Some(json!({"pr": number, "reviewerAgentId": reviewer.id})),
                );
                return Err(reason);
            }
            let task = pr.task_id.clone().unwrap_or_else(|| "(no task id)".to_string());
            let thread = commands::create_thread(
                st(),
                CreateThreadInput {
                    agent_id: reviewer.id.clone(),
                    title: Some(review_guard::review_thread_title(number, &task, &pr.head_sha)),
                },
            )
            .await?;
            let mut content = format!(
                "Review PR #{number} \"{title}\" (branch `{branch}`, head commit {sha}, task {task}) in the repo at {repo_path}.\n\
                 Read it with gh pr view {number} / gh pr diff {number} / gh pr checks {number} and the task spec. \
                 You did not write this PR; judge it only against the written criteria, cite file:line or \
                 command output for every finding and every OK, and treat anything you cannot verify as failed. \
                 Do not change the PR's code. End with exactly one line: VERDICT: approved or VERDICT: changes requested.",
                title = pr.title,
                branch = pr.branch,
                sha = review_guard::short_sha(&pr.head_sha),
            );
            if let Some(extra) = arg(args, "instructions") {
                content.push_str("\n\n");
                content.push_str(&extra);
            }
            log_activity(
                app,
                ActivityKind::System,
                format!("MCP request_review PR #{number} -> `{}` (new thread)", reviewer.name),
                Some(json!({"pr": number, "task": pr.task_id, "reviewerAgentId": reviewer.id, "threadId": thread.id})),
            );
            let msg = commands::send_message(
                app.clone(),
                st(),
                SendMessageInput {
                    thread_id: thread.id.clone(),
                    content,
                    attachments: Vec::new(),
                },
            )
            .await?;
            Ok(json!({
                "threadId": thread.id,
                "messageId": msg.id,
                "reviewer": reviewer.name,
                "note": "Review started in a new thread. Poll get_thread_messages(thread_id); the last line is the verdict.",
            }))
        }
        "send_channel_message" => {
            let channel_id = req(args, "channel_id")?;
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or("`content` is required")?
                .to_string();
            log_activity(
                app,
                ActivityKind::System,
                format!("MCP send_channel_message to channel {channel_id}"),
                Some(json!({"channelId": channel_id, "contentLength": content.len()})),
            );
            let msg = commands::send_channel_message(
                app.clone(),
                st(),
                SendChannelMessageInput { channel_id: channel_id.clone(), content, attachments: Vec::new() },
            )
            .await?;
            Ok(json!({"channelId": channel_id, "messageId": msg.id}))
        }
        "send_message" => {
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or("`content` is required")?
                .to_string();
            if review_guard::looks_like_review_request(&content) {
                if let Some(t) = arg(args, "thread_id") {
                    return Err(format!(
                        "Reviews must start in a NEW thread (a fresh session). Use request_review, \
                         or send_message with agent_id instead of thread_id {t}."
                    ));
                }
                if let Some(agent_id) = arg(args, "agent_id") {
                    let agent = st().db.get_agent(&agent_id).map_err(|e| e.to_string())?;
                    if let Some(task) = review_guard::task_of_agent(&agent) {
                        return Err(format!(
                            "`{}` is the {task} task agent; implementers never review. \
                             Use request_review with a reviewer that did not write the PR.",
                            agent.name
                        ));
                    }
                }
            }
            let thread_id = match (arg(args, "thread_id"), arg(args, "agent_id")) {
                (Some(t), _) => t,
                (None, Some(agent_id)) => {
                    commands::create_thread(st(), CreateThreadInput { agent_id, title: None })
                        .await?
                        .id
                }
                (None, None) => return Err("pass `thread_id` or `agent_id`".into()),
            };
            log_activity(
                app,
                ActivityKind::System,
                format!("MCP send_message to thread {thread_id}"),
                Some(json!({"threadId": thread_id, "contentLength": content.len()})),
            );
            let input = SendMessageInput {
                thread_id: thread_id.clone(),
                content,
                attachments: Vec::new(),
            };
            let msg = commands::send_message(app.clone(), st(), input).await?;
            Ok(json!({
                "threadId": thread_id,
                "messageId": msg.id,
                "note": "Turn started. Poll get_thread_messages(thread_id) for the reply.",
            }))
        }
        "stop_thread" => {
            let thread_id = req(args, "thread_id")?;
            log_activity(app, ActivityKind::System, format!("MCP stop_thread {thread_id}"), None);
            commands::stop_thread(app.clone(), st(), thread_id).await?;
            Ok(json!({"stopped": true}))
        }
        other => Err(format!("Unknown tool: {other}")),
    }
}

pub(crate) fn log_activity(app: &AppHandle, kind: ActivityKind, summary: String, detail: Option<Value>) {
    let state = app.state::<AppState>();
    let entry = ActivityLogEntry {
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        kind,
        agent_id: None,
        agent_name: None,
        thread_id: None,
        backend: None,
        summary,
        detail,
        input_tokens: None,
        output_tokens: None,
        cost_usd: None,
    };
    match state.db.insert_activity(&entry) {
        Ok(saved) => {
            let _ = app.emit(EVENT_ACTIVITY_LOGGED, &saved);
        }
        Err(e) => tracing::warn!("MCP activity log failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn headers(host: &str, origin: Option<&str>, auth: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_str(host).unwrap());
        if let Some(o) = origin {
            h.insert(header::ORIGIN, HeaderValue::from_str(o).unwrap());
        }
        if let Some(a) = auth {
            h.insert(header::AUTHORIZATION, HeaderValue::from_str(a).unwrap());
        }
        h
    }

    #[test]
    fn config_needs_long_token_and_valid_port() {
        assert_eq!(parse_config(None, None), Ok(None));
        assert_eq!(parse_config(Some("  "), None), Ok(None));
        assert!(parse_config(Some("short"), None).is_err());
        let cfg = parse_config(Some(TOKEN), None).unwrap().unwrap();
        assert_eq!(cfg.port, DEFAULT_PORT);
        assert_eq!(parse_config(Some(TOKEN), Some("5000")).unwrap().unwrap().port, 5000);
        assert!(parse_config(Some(TOKEN), Some("0")).is_err());
        assert!(parse_config(Some(TOKEN), Some("abc")).is_err());
    }

    #[test]
    fn take_config_removes_token_from_environment() {
        std::env::set_var(TOKEN_ENV, TOKEN);
        let cfg = take_config_from_env().unwrap().unwrap();
        assert_eq!(cfg.token, TOKEN);
        assert!(std::env::var(TOKEN_ENV).is_err());
    }

    #[test]
    fn authorize_checks_host_origin_and_token() {
        let bearer = format!("Bearer {TOKEN}");
        let ok = headers("127.0.0.1:47821", None, Some(&bearer));
        assert_eq!(authorize(&ok, TOKEN, 47821), Ok(()));
        let ok_local = headers("localhost:47821", Some("http://localhost:3000"), Some(&bearer));
        assert_eq!(authorize(&ok_local, TOKEN, 47821), Ok(()));

        let rebinding = headers("evil.example:47821", None, Some(&bearer));
        assert_eq!(authorize(&rebinding, TOKEN, 47821), Err(StatusCode::FORBIDDEN));
        let web_page = headers("127.0.0.1:47821", Some("https://evil.example"), Some(&bearer));
        assert_eq!(authorize(&web_page, TOKEN, 47821), Err(StatusCode::FORBIDDEN));
        let lookalike = headers("127.0.0.1:47821", Some("http://localhost.evil.example"), Some(&bearer));
        assert_eq!(authorize(&lookalike, TOKEN, 47821), Err(StatusCode::FORBIDDEN));

        for auth in [None, Some("Bearer wrong"), Some("Bearer ${AGENTDESK_MCP_TOKEN}"), Some(TOKEN)] {
            let h = headers("127.0.0.1:47821", None, auth);
            assert_eq!(authorize(&h, TOKEN, 47821), Err(StatusCode::UNAUTHORIZED), "{auth:?}");
        }
    }

    #[test]
    fn create_agent_input_defaults_and_never_autonomous() {
        let a = create_agent_input(&json!({
            "name": " agy-reviewer ", "backend": "agy", "workspace_path": "D:/w",
            "allow_mcp": true, "autonomous_mode": true
        }))
        .unwrap();
        assert_eq!(a.name, "agy-reviewer");
        assert_eq!(a.backend, BackendKind::Agy);
        assert!(!a.autonomous_mode);
        assert!(a.tool_config.allow_mcp && !a.tool_config.allow_shell && !a.tool_config.allow_web);
        assert!(a.tool_config.allow_files_read && a.auto_approve_readonly);
        assert!(create_agent_input(&json!({"name": "x", "backend": "gpt", "workspace_path": "D:/w"})).is_err());
        assert!(create_agent_input(&json!({"backend": "agy", "workspace_path": "D:/w"})).is_err());
    }

    #[test]
    fn initialize_negotiates_version() {
        let known = route(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}));
        let Route::Reply(v) = known else { panic!() };
        assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(v["result"]["serverInfo"]["name"], "agentdesk");

        let unknown = route(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}));
        let Route::Reply(v) = unknown else { panic!() };
        assert_eq!(v["result"]["protocolVersion"], SUPPORTED_VERSIONS[0]);
    }

    #[test]
    fn routing_handles_notifications_errors_and_tool_calls() {
        assert_eq!(
            route(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
            Route::Notification
        );
        let Route::Reply(v) = route(&json!({"jsonrpc":"2.0","id":7,"method":"nope"})) else { panic!() };
        assert_eq!(v["error"]["code"], -32601);
        let Route::Reply(v) = route(&json!([{"jsonrpc":"2.0","id":1,"method":"ping"}])) else { panic!() };
        assert_eq!(v["error"]["code"], -32600);
        assert_eq!(
            route(&json!({"jsonrpc":"2.0","id":"a","method":"tools/call","params":{"name":"list_agents"}})),
            Route::CallTool { id: json!("a"), name: "list_agents".into(), args: json!({}) }
        );
    }

    #[test]
    fn dangerous_operations_are_not_exposed() {
        let Route::Reply(v) = route(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})) else { panic!() };
        let names: Vec<&str> = v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 15);
        for banned in ["merge", "approval_respond", "respond", "delete", "remove", "settings", "api_key", "memory", "pause"] {
            assert!(
                !names.iter().any(|n| n.contains(banned) && *n != "list_pending_approvals"),
                "{banned} exposed in {names:?}"
            );
        }
    }
}
