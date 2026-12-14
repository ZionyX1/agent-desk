//! Official CLI wrappers for managing MCP servers (`claude mcp ...` and `agy mcp ...`).
//!
//! Compliance invariant:
//! - Strictly invokes each CLI's own `mcp` subcommands (`list`, `add`, `remove`, `enable`, `disable`).
//! - NEVER reads, writes, or parses private CLI credential/config files (`~/.claude.json`, `~/.gemini/*`, etc.).

use serde_json::Value as JsonValue;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

use crate::backends::agy::find_agy_binary;
use crate::backends::claude::find_claude_binary;
use crate::backends::{backend_display_name, format_exit_code};
use crate::models::{AddMcpServerInput, BackendKind, McpServerEntry};

const MCP_CMD_TIMEOUT: Duration = Duration::from_secs(20);

// ============================================================================
// Validation & Pure CLI Argument Builders
// ============================================================================

/// Validates an MCP server identifier (rejects empty names, spaces, shell metachars, and leading `-`).
pub fn validate_mcp_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("MCP server name cannot be empty".to_string());
    }
    if trimmed.starts_with('-') {
        return Err("MCP server name cannot start with '-'".to_string());
    }
    if trimmed.len() > 80 {
        return Err("MCP server name is too long (max 80 characters)".to_string());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(
            "MCP server name may only contain letters, digits, '-', '_', and '.'".to_string(),
        );
    }
    Ok(trimmed.to_string())
}

/// Validates MCP transport (`stdio`, `http`, or `sse`).
pub fn validate_mcp_transport(transport: &str) -> Result<&'static str, String> {
    match transport.trim().to_ascii_lowercase().as_str() {
        "" | "stdio" => Ok("stdio"),
        "http" | "streamable-http" => Ok("http"),
        "sse" => Ok("sse"),
        other => Err(format!(
            "Unsupported MCP transport '{}'; expected stdio, http, or sse",
            other
        )),
    }
}

/// Validates a Claude Code MCP config scope (`local`, `user`, `project`).
pub fn validate_mcp_scope(scope: &str) -> Result<&'static str, String> {
    match scope.trim().to_ascii_lowercase().as_str() {
        "local" => Ok("local"),
        "user" | "global" => Ok("user"),
        "project" => Ok("project"),
        other => Err(format!(
            "Unsupported MCP scope '{other}'; expected local, user, or project"
        )),
    }
}

/// Builds `claude mcp add ...` arguments for the official Claude Code CLI.
pub fn build_claude_mcp_add_args(input: &AddMcpServerInput) -> Result<Vec<String>, String> {
    let name = validate_mcp_name(&input.name)?;
    let transport = validate_mcp_transport(&input.transport)?;
    let target = input.command_or_url.trim();
    if target.is_empty() {
        return Err("Command or URL cannot be empty".to_string());
    }

    let mut args = vec!["mcp".to_string(), "add".to_string()];
    if let Some(scope) = input.scope.as_deref().filter(|s| !s.trim().is_empty()) {
        args.push("--scope".to_string());
        args.push(validate_mcp_scope(scope)?.to_string());
    }
    args.extend([
        "--transport".to_string(),
        transport.to_string(),
        name,
    ]);

    if transport == "stdio" {
        args.push("--".to_string());
        args.push(target.to_string());
        for a in &input.args {
            if !a.is_empty() {
                args.push(a.clone());
            }
        }
    } else {
        args.push(target.to_string());
    }

    Ok(args)
}

/// Builds `agy mcp add ...` arguments for the official Antigravity CLI (`agy`).
pub fn build_agy_mcp_add_args(input: &AddMcpServerInput) -> Result<Vec<String>, String> {
    let name = validate_mcp_name(&input.name)?;
    let transport = validate_mcp_transport(&input.transport)?;
    let target = input.command_or_url.trim();
    if target.is_empty() {
        return Err("Command or URL cannot be empty".to_string());
    }

    let mut args = vec![
        "mcp".to_string(),
        "add".to_string(),
        "--transport".to_string(),
        transport.to_string(),
        name,
    ];

    if transport == "stdio" {
        args.push("--".to_string());
        args.push(target.to_string());
        for a in &input.args {
            if !a.is_empty() {
                args.push(a.clone());
            }
        }
    } else {
        args.push(target.to_string());
    }

    Ok(args)
}

// ============================================================================
// Pure Output Parsers (Unit-Tested)
// ============================================================================

/// Parses stdout from `claude mcp list`.
///
/// Handles standard Claude Code formats such as:
/// - `filesystem: npx -y @modelcontextprotocol/server-filesystem /ws - ✓ Connected`
/// - `docs: https://mcp.example.com/sse (SSE) - ✓ Connected`
/// - `github: https://api.githubcopilot.com/mcp/ (HTTP) - ✗ Failed to connect`
/// - `No MCP servers configured. Use \`claude mcp add\` to add a server.`
pub fn parse_claude_mcp_list(stdout: &str) -> Vec<McpServerEntry> {
    let mut entries = Vec::new();
    for raw_line in stdout.lines() {
        let line = raw_line.rsplit('\r').next().unwrap_or(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("checking mcp")
            || lower.starts_with("no mcp servers")
            || lower.starts_with("tip:")
            || lower.starts_with("error:")
        {
            continue;
        }

        let Some((name_part, rest_raw)) = line.split_once(':') else {
            continue;
        };
        let name = name_part.trim().trim_start_matches(['-', '*', '•']).trim();
        if name.is_empty() || name.contains(' ') {
            continue;
        }

        // Split optional trailing health/status suffix (` - ✓ Connected` or ` - ✗ Failed...`)
        let (spec_part, status) = if let Some(idx) = rest_raw.rfind(" - ") {
            let suffix = rest_raw[idx + 3..].trim();
            if suffix.contains('✓')
                || suffix.contains('✗')
                || suffix.to_ascii_lowercase().contains("connected")
                || suffix.to_ascii_lowercase().contains("failed")
                || suffix.to_ascii_lowercase().contains("disconnected")
                || suffix.to_ascii_lowercase().contains("disabled")
            {
                (rest_raw[..idx].trim(), Some(suffix.to_string()))
            } else {
                (rest_raw.trim(), None)
            }
        } else {
            (rest_raw.trim(), None)
        };

        let enabled = status
            .as_deref()
            .map(|s| !s.to_ascii_lowercase().contains("disabled"))
            .unwrap_or(true);

        // Detect optional `(HTTP)` / `(SSE)` / `(stdio)` tag
        let (clean_spec, explicit_transport) = strip_transport_tag(spec_part);
        let tokens: Vec<String> = clean_spec
            .split_whitespace()
            .map(String::from)
            .collect();
        if tokens.is_empty() {
            continue;
        }

        let command_or_url = tokens[0].clone();
        let args = tokens[1..].to_vec();
        let transport = explicit_transport.unwrap_or_else(|| {
            if command_or_url.starts_with("http://") || command_or_url.starts_with("https://") {
                if command_or_url.to_ascii_lowercase().contains("sse") {
                    "sse".to_string()
                } else {
                    "http".to_string()
                }
            } else {
                "stdio".to_string()
            }
        });

        entries.push(McpServerEntry {
            name: name.to_string(),
            backend: BackendKind::ClaudeCode,
            transport,
            command_or_url,
            args,
            enabled,
            scope: None,
            status,
        });
    }
    entries
}

/// Parses stdout from `agy mcp list` (supports JSON output as well as human-readable table/list lines).
pub fn parse_agy_mcp_list(stdout: &str) -> Vec<McpServerEntry> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 1. Try JSON shape first if `agy mcp list` outputs JSON.
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<JsonValue>(trimmed) {
            let arr_opt = val.as_array().or_else(|| {
                val.get("servers")
                    .or_else(|| val.get("mcpServers"))
                    .and_then(|v| v.as_array())
            });
            if let Some(arr) = arr_opt {
                let mut parsed = Vec::new();
                for item in arr {
                    let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let command_or_url = item
                        .get("command")
                        .or_else(|| item.get("url"))
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let args = item
                        .get("args")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    let transport = item
                        .get("transport")
                        .or_else(|| item.get("type"))
                        .and_then(|v| v.as_str())
                        .unwrap_or_else(|| {
                            if command_or_url.starts_with("http") {
                                "http"
                            } else {
                                "stdio"
                            }
                        })
                        .to_ascii_lowercase();
                    let enabled = item
                        .get("enabled")
                        .and_then(|v| v.as_bool())
                        .unwrap_or_else(|| {
                            !item
                                .get("disabled")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                        });
                    let scope = item
                        .get("scope")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    let status = item
                        .get("status")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    parsed.push(McpServerEntry {
                        name: name.to_string(),
                        backend: BackendKind::Agy,
                        transport,
                        command_or_url,
                        args,
                        enabled,
                        scope,
                        status,
                    });
                }
                return parsed;
            }
        }
    }

    // 2. Parse human-readable table or `name: command ...` lines.
    let mut entries = Vec::new();
    for raw_line in stdout.lines() {
        let line = raw_line.rsplit('\r').next().unwrap_or(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("no mcp")
            || lower.starts_with("configured mcp")
            || lower.starts_with("name ")
            || lower.starts_with("error:")
            || line.starts_with("---")
            || line.starts_with("===")
        {
            continue;
        }

        // Format A: `name: command args... [enabled|disabled]`
        // Guard against splitting on `://` inside URLs in whitespace-delimited table rows!
        if let Some((left, right)) = line.split_once(':') {
            let left_trimmed = left
                .trim()
                .trim_start_matches(['✓', '✗', '●', '○', '-', '*', '•', ' ']);
            let (left_name_only, _) = strip_transport_tag(left_trimmed);
            let is_colon_format = !right.starts_with("//")
                && !left_name_only.trim().is_empty()
                && !left_name_only.trim().contains(' ');

            if is_colon_format {
                let mut enabled = true;
                let mut name_clean = left.trim().to_string();
                if name_clean.starts_with('✗') || name_clean.starts_with("○") {
                    enabled = false;
                }
                name_clean = name_clean
                    .trim_start_matches(['✓', '✗', '●', '○', '-', '*', '•', ' '])
                    .to_string();
                let (name_only, tag_transport) = strip_transport_tag(&name_clean);
                let name = name_only.trim();

                let mut spec = right.trim().to_string();
                let mut status = None;
                if spec.to_ascii_lowercase().contains("[disabled]")
                    || spec.to_ascii_lowercase().contains("(disabled)")
                {
                    enabled = false;
                    status = Some("disabled".to_string());
                    spec = spec
                        .replace("[disabled]", "")
                        .replace("(disabled)", "")
                        .replace("[DISABLED]", "")
                        .trim()
                        .to_string();
                } else if spec.to_ascii_lowercase().contains("[enabled]")
                    || spec.to_ascii_lowercase().contains("(enabled)")
                {
                    enabled = true;
                    status = Some("enabled".to_string());
                    spec = spec
                        .replace("[enabled]", "")
                        .replace("(enabled)", "")
                        .replace("[ENABLED]", "")
                        .trim()
                        .to_string();
                }

                let (clean_spec, spec_transport) = strip_transport_tag(&spec);
                let tokens: Vec<String> =
                    clean_spec.split_whitespace().map(String::from).collect();
                if tokens.is_empty() {
                    continue;
                }
                let command_or_url = tokens[0].clone();
                let args = tokens[1..].to_vec();
                let transport = tag_transport.or(spec_transport).unwrap_or_else(|| {
                    if command_or_url.starts_with("http://")
                        || command_or_url.starts_with("https://")
                    {
                        "http".to_string()
                    } else {
                        "stdio".to_string()
                    }
                });

                entries.push(McpServerEntry {
                    name: name.to_string(),
                    backend: BackendKind::Agy,
                    transport,
                    command_or_url,
                    args,
                    enabled,
                    scope: None,
                    status,
                });
                continue;
            }
        }

        // Format B: Whitespace-delimited table row: `<name> <enabled|disabled> <stdio|http|sse> <cmd/url> [args...]`
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 3 {
            let name = cols[0];
            let mut idx = 1;
            let mut enabled = true;
            let mut status = None;
            if matches!(cols[idx].to_ascii_lowercase().as_str(), "enabled" | "disabled") {
                enabled = cols[idx].eq_ignore_ascii_case("enabled");
                status = Some(cols[idx].to_ascii_lowercase());
                idx += 1;
            }
            let mut transport = "stdio".to_string();
            if idx < cols.len()
                && matches!(
                    cols[idx].to_ascii_lowercase().as_str(),
                    "stdio" | "http" | "sse"
                )
            {
                transport = cols[idx].to_ascii_lowercase();
                idx += 1;
            }
            if idx < cols.len() {
                let command_or_url = cols[idx].to_string();
                let args = cols[idx + 1..].iter().map(|s| (*s).to_string()).collect();
                entries.push(McpServerEntry {
                    name: name.to_string(),
                    backend: BackendKind::Agy,
                    transport,
                    command_or_url,
                    args,
                    enabled,
                    scope: None,
                    status,
                });
            }
        }
    }

    entries
}

fn strip_transport_tag(s: &str) -> (String, Option<String>) {
    let mut text = s.trim().to_string();
    for (tag, norm) in [
        ("(HTTP)", "http"),
        ("(http)", "http"),
        ("(SSE)", "sse"),
        ("(sse)", "sse"),
        ("(stdio)", "stdio"),
        ("(STDIO)", "stdio"),
    ] {
        if let Some(idx) = text.find(tag) {
            text.replace_range(idx..idx + tag.len(), "");
            return (text.trim().to_string(), Some(norm.to_string()));
        }
    }
    (text, None)
}

// ============================================================================
// Async CLI Execution Wrappers
// ============================================================================

fn resolve_mcp_cli_binary(backend: BackendKind) -> Result<PathBuf, String> {
    match backend {
        BackendKind::ClaudeCode => find_claude_binary()
            .ok_or_else(|| "Claude Code CLI (`claude`) was not found on PATH.".to_string()),
        BackendKind::Agy => find_agy_binary()
            .ok_or_else(|| "Antigravity CLI (`agy`) was not found on PATH.".to_string()),
        BackendKind::GeminiCli | BackendKind::ApiKey => Err(format!(
            "MCP server management via CLI is supported for Claude Code and Antigravity CLI (agy), not {}.",
            backend_display_name(backend)
        )),
    }
}

fn validate_optional_workspace(cwd: Option<&Path>) -> Result<Option<&Path>, String> {
    let Some(dir) = cwd else {
        return Ok(None);
    };
    if dir.to_string_lossy().trim().is_empty() {
        return Ok(None);
    }
    if !dir.exists() || !dir.is_dir() {
        return Err(format!(
            "Workspace directory does not exist: {}",
            dir.display()
        ));
    }
    Ok(Some(dir))
}

async fn run_mcp_command(
    binary: &Path,
    args: &[String],
    cwd: Option<&Path>,
) -> Result<(Option<i32>, String, String), String> {
    run_mcp_command_with_timeout(binary, args, cwd, MCP_CMD_TIMEOUT).await
}

async fn run_mcp_command_with_timeout(
    binary: &Path,
    args: &[String],
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<(Option<i32>, String, String), String> {
    let validated_cwd = validate_optional_workspace(cwd)?;

    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    if let Some(dir) = validated_cwd {
        cmd.current_dir(dir);
    }

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            format!(
                "MCP CLI command (`{}`) timed out after {}s; an MCP server may be hanging during health check.",
                args.join(" "),
                timeout.as_secs()
            )
        })?
        .map_err(|e| format!("Failed to invoke CLI MCP command: {}", e))?;

    Ok((
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

/// Lists configured MCP servers using `claude mcp list` or `agy mcp list`.
pub async fn list_mcp_servers(
    backend: BackendKind,
    workspace_path: Option<&Path>,
) -> Result<Vec<McpServerEntry>, String> {
    validate_optional_workspace(workspace_path)?;
    let binary = resolve_mcp_cli_binary(backend)?;
    let args = vec!["mcp".to_string(), "list".to_string()];
    let (code, stdout, stderr) = run_mcp_command(&binary, &args, workspace_path).await?;

    if code != Some(0) {
        let msg = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        if msg.to_ascii_lowercase().contains("no mcp servers") {
            return Ok(Vec::new());
        }
        return Err(if msg.is_empty() {
            format!("CLI `mcp list` failed ({})", format_exit_code(code))
        } else {
            msg
        });
    }

    Ok(match backend {
        BackendKind::ClaudeCode => parse_claude_mcp_list(&stdout),
        BackendKind::Agy => parse_agy_mcp_list(&stdout),
        _ => Vec::new(),
    })
}

/// Adds an MCP server strictly via `claude mcp add` or `agy mcp add`.
pub async fn add_mcp_server(input: &AddMcpServerInput) -> Result<McpServerEntry, String> {
    let cwd = input.workspace_path.as_deref().map(Path::new);
    validate_optional_workspace(cwd)?;
    let binary = resolve_mcp_cli_binary(input.backend)?;
    let args = match input.backend {
        BackendKind::ClaudeCode => build_claude_mcp_add_args(input)?,
        BackendKind::Agy => build_agy_mcp_add_args(input)?,
        other => {
            return Err(format!(
                "Adding MCP servers via CLI is not supported for {}.",
                backend_display_name(other)
            ));
        }
    };

    let (code, stdout, stderr) = run_mcp_command(&binary, &args, cwd).await?;
    if code != Some(0) {
        let msg = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        return Err(if msg.is_empty() {
            format!("CLI `mcp add` failed ({})", format_exit_code(code))
        } else {
            msg
        });
    }

    let transport = validate_mcp_transport(&input.transport)?.to_string();
    Ok(McpServerEntry {
        name: input.name.trim().to_string(),
        backend: input.backend,
        transport,
        command_or_url: input.command_or_url.trim().to_string(),
        args: input.args.clone(),
        enabled: true,
        scope: None,
        status: Some("configured".to_string()),
    })
}

/// Removes an MCP server strictly via `claude mcp remove` or `agy mcp remove`.
pub async fn remove_mcp_server(
    backend: BackendKind,
    name: &str,
    workspace_path: Option<&Path>,
) -> Result<(), String> {
    let valid_name = validate_mcp_name(name)?;
    validate_optional_workspace(workspace_path)?;
    let binary = resolve_mcp_cli_binary(backend)?;
    let args = vec!["mcp".to_string(), "remove".to_string(), valid_name];
    let (code, stdout, stderr) = run_mcp_command(&binary, &args, workspace_path).await?;
    if code != Some(0) {
        let msg = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        return Err(if msg.is_empty() {
            format!("CLI `mcp remove` failed ({})", format_exit_code(code))
        } else {
            msg
        });
    }
    Ok(())
}

/// Enables or disables an MCP server via `agy mcp enable|disable`.
/// Claude Code does not support `mcp enable|disable` via CLI and returns a clear message.
pub async fn toggle_mcp_server(
    backend: BackendKind,
    name: &str,
    enabled: bool,
) -> Result<(), String> {
    let valid_name = validate_mcp_name(name)?;
    match backend {
        BackendKind::Agy => {
            let binary = resolve_mcp_cli_binary(BackendKind::Agy)?;
            let action = if enabled { "enable" } else { "disable" };
            let args = vec!["mcp".to_string(), action.to_string(), valid_name];
            let (code, stdout, stderr) = run_mcp_command(&binary, &args, None).await?;
            if code != Some(0) {
                let msg = if !stderr.trim().is_empty() {
                    stderr.trim().to_string()
                } else {
                    stdout.trim().to_string()
                };
                return Err(if msg.is_empty() {
                    format!("`agy mcp {}` failed ({})", action, format_exit_code(code))
                } else {
                    msg
                });
            }
            Ok(())
        }
        BackendKind::ClaudeCode => Err(
            "Claude Code CLI does not expose an `mcp enable/disable` subcommand; remove or re-add the server instead."
                .to_string(),
        ),
        other => Err(format!(
            "Toggling MCP servers is not supported for {}.",
            backend_display_name(other)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_claude_mcp_list_handles_stdio_http_and_empty() {
        let sample = "\
Checking MCP server health...
filesystem: npx -y @modelcontextprotocol/server-filesystem /tmp/ws - ✓ Connected
docs: https://mcp.example.com/sse (SSE) - ✓ Connected
broken: https://bad.example.com/mcp (HTTP) - ✗ Failed to connect
";
        let entries = parse_claude_mcp_list(sample);
        assert_eq!(entries.len(), 3);

        assert_eq!(entries[0].name, "filesystem");
        assert_eq!(entries[0].transport, "stdio");
        assert_eq!(entries[0].command_or_url, "npx");
        assert_eq!(
            entries[0].args,
            vec!["-y", "@modelcontextprotocol/server-filesystem", "/tmp/ws"]
        );
        assert!(entries[0].enabled);

        assert_eq!(entries[1].name, "docs");
        assert_eq!(entries[1].transport, "sse");
        assert_eq!(entries[1].command_or_url, "https://mcp.example.com/sse");

        assert_eq!(entries[2].name, "broken");
        assert_eq!(entries[2].transport, "http");
        assert!(entries[2].status.as_deref().unwrap().contains("Failed"));

        assert!(parse_claude_mcp_list("No MCP servers configured.\n").is_empty());
    }

    #[test]
    fn parse_agy_mcp_list_handles_table_colon_and_json_formats() {
        let table = "\
NAME       STATUS    TRANSPORT  COMMAND
github     enabled   http       https://mcp.github.com
localfs    disabled  stdio      npx -y @mcp/fs /ws
";
        let entries = parse_agy_mcp_list(table);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "github");
        assert!(entries[0].enabled);
        assert_eq!(entries[0].transport, "http");
        assert_eq!(entries[1].name, "localfs");
        assert!(!entries[1].enabled);
        assert_eq!(entries[1].command_or_url, "npx");
        assert_eq!(entries[1].args, vec!["-y", "@mcp/fs", "/ws"]);

        let json_out = r#"[{"name":"db","transport":"stdio","command":"uvx","args":["mcp-sqlite"],"enabled":true}]"#;
        let json_entries = parse_agy_mcp_list(json_out);
        assert_eq!(json_entries.len(), 1);
        assert_eq!(json_entries[0].name, "db");
        assert_eq!(json_entries[0].command_or_url, "uvx");
    }

    #[test]
    fn mcp_add_arg_builders_validate_names_and_transports() {
        let good = AddMcpServerInput {
            backend: BackendKind::ClaudeCode,
            name: "my-mcp_1".into(),
            transport: "stdio".into(),
            command_or_url: "npx".into(),
            args: vec!["-y".into(), "@mcp/demo".into()],
            workspace_path: None,
            scope: None,
        };
        let args = build_claude_mcp_add_args(&good).unwrap();
        assert_eq!(
            args,
            vec!["mcp", "add", "--transport", "stdio", "my-mcp_1", "--", "npx", "-y", "@mcp/demo"]
        );

        let bad_name = AddMcpServerInput {
            name: "--evil".into(),
            ..good.clone()
        };
        assert!(build_claude_mcp_add_args(&bad_name).is_err());

        let user_scope = AddMcpServerInput {
            scope: Some("user".into()),
            ..good.clone()
        };
        let args = build_claude_mcp_add_args(&user_scope).unwrap();
        assert_eq!(&args[..6], &["mcp", "add", "--scope", "user", "--transport", "stdio"]);
        let bad_scope = AddMcpServerInput {
            scope: Some("everywhere".into()),
            ..good.clone()
        };
        assert!(build_claude_mcp_add_args(&bad_scope).is_err());

        let bad_transport = AddMcpServerInput {
            transport: "ftp".into(),
            ..good
        };
        assert!(build_agy_mcp_add_args(&bad_transport).is_err());
    }

    #[tokio::test]
    async fn mcp_cli_rejects_missing_workspace_and_formats_clean_errors() {
        let missing = Path::new("/nonexistent/agentdesk/workspace/path-does-not-exist");
        let list_err = list_mcp_servers(BackendKind::ClaudeCode, Some(missing))
            .await
            .unwrap_err();
        assert!(
            list_err.contains("Workspace directory does not exist"),
            "expected explicit missing workspace error, got: {}",
            list_err
        );

        let unsup_err = list_mcp_servers(BackendKind::GeminiCli, None)
            .await
            .unwrap_err();
        assert!(unsup_err.contains("Gemini CLI"));
        assert!(
            !unsup_err.contains("GeminiCli"),
            "error must not contain raw Debug enum name: {}",
            unsup_err
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let slow_bin = tmp.path().join("mock-slow-mcp");
            std::fs::write(&slow_bin, "#!/bin/sh\nsleep 5\n").unwrap();
            let mut perms = std::fs::metadata(&slow_bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&slow_bin, perms).unwrap();

            let timeout_err = run_mcp_command_with_timeout(
                &slow_bin,
                &["mcp".into(), "list".into()],
                Some(tmp.path()),
                Duration::from_millis(150),
            )
            .await
            .unwrap_err();
            assert!(
                timeout_err.contains("timed out"),
                "expected bounded timeout error, got: {}",
                timeout_err
            );
        }
    }
}
