//! Autonomous Team Lead protocol, fenced team-plan parser, and compliance sanitizer
//! for Milestone 4 Projects.
//!
//! Enforces:
//! - Strict `project.allowed_backends` membership (and disabled `api_key` clamping)
//! - Maximum specialist agent count cap (`MAX_AGENTS_PER_TEAM_PLAN = 6`)
//! - Agent name sanitization, non-empty fallback, deduplication, and provider trademark stripping
//! - Workspace credential/OAuth path-guard validation

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::models::{Agent, BackendKind, Project, ProposedAgentSpec, ProposedDelegation};

use super::deps_audit::FORBIDDEN_TRADEMARKS;
use super::path_guard::blocked_credential_reason;
use super::ComplianceError;

/// Maximum number of specialist agents a single team plan may create.
pub const MAX_AGENTS_PER_TEAM_PLAN: usize = 6;

/// Canonical fenced-block tag recognized by `extract_team_plan`.
pub const TEAM_PLAN_FENCE_TAG: &str = "agentdesk-team-plan";

/// Raw team plan parsed from a Team Lead assistant's fenced ```` ```agentdesk-team-plan ```` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawTeamPlan {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub agents: Vec<ProposedAgentSpec>,
    #[serde(default, alias = "initial_delegations")]
    pub initial_delegations: Vec<ProposedDelegation>,
}

/// Sanitized and compliance-validated team plan ready for approval or agent provisioning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidatedTeamPlan {
    pub summary: String,
    pub agents: Vec<ProposedAgentSpec>,
    pub initial_delegations: Vec<ProposedDelegation>,
    pub warnings: Vec<String>,
}

fn default_true() -> bool {
    true
}

/// Lenient internal representation accepting both `camelCase` and `snake_case` LLM JSON variants
/// as well as omitted optional fields before converting into `RawTeamPlan`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LenientRawTeamPlan {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    agents: Vec<LenientProposedAgentSpec>,
    #[serde(default, alias = "initial_delegations")]
    initial_delegations: Vec<LenientProposedDelegation>,
}

fn parse_lenient_backend(raw: &str) -> Result<BackendKind, String> {
    let normalized = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    match normalized.as_str() {
        "claude_code" | "claude" | "claudecode" | "claude_cli" => Ok(BackendKind::ClaudeCode),
        "agy" | "antigravity" | "antigravity_cli" | "agy_cli" => Ok(BackendKind::Agy),
        "gemini_cli" | "gemini" | "geminicli" => Ok(BackendKind::GeminiCli),
        "api_key" | "apikey" | "api" => Ok(BackendKind::ApiKey),
        _ => Err(format!(
            "unknown backend `{raw}` (expected one of: `claude_code`, `agy`, `gemini_cli`, `api_key`)"
        )),
    }
}

fn deserialize_lenient_backend<'de, D>(deserializer: D) -> Result<BackendKind, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    parse_lenient_backend(&raw).map_err(serde::de::Error::custom)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LenientProposedAgentSpec {
    #[serde(default)]
    name: String,
    #[serde(default)]
    avatar: String,
    #[serde(default, alias = "role_prompt")]
    role_prompt: String,
    #[serde(deserialize_with = "deserialize_lenient_backend")]
    backend: BackendKind,
    #[serde(default)]
    model: String,
    #[serde(
        default = "default_true",
        alias = "allow_file_read",
        alias = "allowFilesRead",
        alias = "allow_files_read"
    )]
    allow_file_read: bool,
    #[serde(
        default = "default_true",
        alias = "allow_file_write",
        alias = "allowFilesWrite",
        alias = "allow_files_write"
    )]
    allow_file_write: bool,
    #[serde(default, alias = "allow_shell")]
    allow_shell: bool,
    #[serde(default, alias = "allow_web")]
    allow_web: bool,
    #[serde(default, alias = "allow_mcp")]
    allow_mcp: bool,
    #[serde(default = "default_true", alias = "auto_approve_readonly")]
    auto_approve_readonly: bool,
    #[serde(default, alias = "autonomous_mode")]
    autonomous_mode: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LenientProposedDelegation {
    #[serde(default, alias = "agent_name")]
    agent_name: String,
    #[serde(default)]
    task: String,
}

impl From<LenientRawTeamPlan> for RawTeamPlan {
    fn from(raw: LenientRawTeamPlan) -> Self {
        Self {
            summary: raw.summary,
            agents: raw
                .agents
                .into_iter()
                .map(|a| ProposedAgentSpec {
                    name: a.name,
                    avatar: a.avatar,
                    role_prompt: a.role_prompt,
                    backend: a.backend,
                    model: a.model,
                    allow_file_read: a.allow_file_read,
                    allow_file_write: a.allow_file_write,
                    allow_shell: a.allow_shell,
                    allow_web: a.allow_web,
                    allow_mcp: a.allow_mcp,
                    auto_approve_readonly: a.auto_approve_readonly,
                    autonomous_mode: a.autonomous_mode,
                })
                .collect(),
            initial_delegations: raw
                .initial_delegations
                .into_iter()
                .map(|d| ProposedDelegation {
                    agent_name: d.agent_name,
                    task: d.task,
                })
                .collect(),
        }
    }
}

fn backend_strength_note(backend: BackendKind) -> &'static str {
    match backend {
        BackendKind::ClaudeCode => {
            "deep backend implementation, systems architecture, debugging, and refactoring"
        }
        BackendKind::Agy => {
            "UI/frontend engineering, multimodal/design work, parallel feature modules, and independent cross-model QA review"
        }
        BackendKind::GeminiCli => {
            "large-context codebase analysis, documentation, CLI tooling, and parallel verification"
        }
        BackendKind::ApiKey => {
            "focused API-backed specialist tasks, lightweight automation, and secondary review"
        }
    }
}

/// Builds the system/role prompt for a project's Team Lead agent.
///
/// Includes:
/// - Project goal, description, workspace path, and shared rules
/// - Exact `project.allowed_backends` and their available models
/// - Multi-CLI staffing distribution guidance when multiple distinct backends are allowed
/// - Current channel members so the lead avoids duplicates and can delegate via `@mention`
/// - Exact fenced ```` ```agentdesk-team-plan ```` JSON protocol specification
pub fn build_team_lead_system_prompt(
    project: &Project,
    available_models: &HashMap<BackendKind, Vec<String>>,
    existing_members: &[Agent],
) -> String {
    let mut out = String::new();

    out.push_str(&format!(
        "You are the Team Lead orchestrator for project \"{}\".\n",
        project.name.trim()
    ));
    out.push_str(&format!(
        "Workspace root: `{}` (strictly stay inside this workspace; never access CLI credential, OAuth, SSH, or keychain paths).\n\n",
        project.workspace_path.trim()
    ));

    if !project.description.trim().is_empty() {
        out.push_str("## Project Description\n");
        out.push_str(project.description.trim());
        out.push_str("\n\n");
    }

    out.push_str("## Project Goal & Instructions\n");
    if project.project_prompt.trim().is_empty() {
        out.push_str("Coordinate planning, specialist staffing, implementation, and review for this workspace.\n\n");
    } else {
        out.push_str(project.project_prompt.trim());
        out.push_str("\n\n");
    }

    if !project.shared_rules.trim().is_empty() {
        out.push_str("## Shared Project Rules (synced to CLAUDE.md and AGENTS.md)\n");
        out.push_str(project.shared_rules.trim());
        out.push_str("\n\n");
    }

    let mut distinct_backends: Vec<BackendKind> = Vec::new();
    for &backend in &project.allowed_backends {
        if !distinct_backends.contains(&backend) {
            distinct_backends.push(backend);
        }
    }

    out.push_str("## Allowed Backends & Available Models\n");
    out.push_str("You MUST ONLY assign backends from the list below (never pick a backend outside this list):\n");
    if distinct_backends.is_empty() {
        out.push_str(&format!(
            "- `{}` (default lead backend)\n",
            project.lead_backend.as_str()
        ));
    } else {
        for backend in &distinct_backends {
            let models = available_models
                .get(backend)
                .map(|m| m.as_slice())
                .unwrap_or(&[]);
            if models.is_empty() {
                out.push_str(&format!("- `{}`: (backend default model)\n", backend.as_str()));
            } else {
                out.push_str(&format!(
                    "- `{}`: {}\n",
                    backend.as_str(),
                    models.join(", ")
                ));
            }
        }
    }

    if distinct_backends.len() > 1 {
        let backend_list = distinct_backends
            .iter()
            .map(|b| format!("`{}`", b.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str("\n### Multi-CLI Distribution & Staffing Rule\n");
        out.push_str(&format!(
            "The user explicitly enabled multiple CLI backends ({backend_list}) so work is balanced across providers—both to protect each subscription's usage quota and to gain cross-model strengths and review diversity.\n"
        ));
        out.push_str(&format!(
            "- When proposing 2 or more specialist agents, **do NOT assign every specialist to your own backend (`{}`)**.\n",
            project.lead_backend.as_str()
        ));
        out.push_str(&format!(
            "- Actively distribute specialist roles roughly evenly across **all** allowed backends ({backend_list}), assigning complementary domains (such as UI/frontend, QA/cross-model review, documentation/deploy, or independent feature modules) to other allowed CLIs with appropriate model IDs from the list above.\n"
        ));
        out.push_str("- Neutral backend strengths to guide role placement:\n");
        for &backend in &distinct_backends {
            out.push_str(&format!(
                "  - `{}`: {}\n",
                backend.as_str(),
                backend_strength_note(backend)
            ));
        }
    }
    out.push('\n');

    out.push_str("## Existing Channel Members\n");
    if existing_members.is_empty() {
        out.push_str("- None yet (you may propose specialist agents using the team-plan block below).\n\n");
    } else {
        for member in existing_members {
            let model_label = if member.model.trim().is_empty() {
                "default"
            } else {
                member.model.trim()
            };
            let handle = if member.name.contains(char::is_whitespace) {
                format!("@\"{}\"", member.name)
            } else {
                format!("@{}", member.name)
            };
            let role_preview: String = member
                .role_prompt
                .lines()
                .map(|l| l.trim())
                .find(|l| !l.is_empty())
                .unwrap_or("No role prompt")
                .chars()
                .take(120)
                .collect();
            out.push_str(&format!(
                "- {} (`{}` / `{}`): {}\n",
                handle,
                member.backend.as_str(),
                model_label,
                role_preview
            ));
        }
        out.push_str("Avoid recreating specialists that already cover a role; delegate directly with `@Name` instead.\n\n");
    }

    let first_model_for = |backend: BackendKind| -> &str {
        available_models
            .get(&backend)
            .and_then(|m| m.first())
            .map(|s| s.as_str())
            .unwrap_or("")
    };

    let approval_note = if project.require_team_plan_approval {
        "Team plan approval is ENABLED: the user will review and approve your proposed team before agents are created."
    } else {
        "Team plan approval is DISABLED: validated specialists in your team plan will be created automatically."
    };

    out.push_str("## Team Plan Protocol\n");
    out.push_str(&format!(
        "When you need to create specialist agents (at most {MAX_AGENTS_PER_TEAM_PLAN} per plan), emit a single fenced JSON block tagged `{TEAM_PLAN_FENCE_TAG}`:\n\n"
    ));

    if distinct_backends.len() > 1 {
        let first_backend = distinct_backends[0];
        let first_model = first_model_for(first_backend);
        let second_backend = distinct_backends[1];
        let second_model = first_model_for(second_backend);

        out.push_str(&format!(
            "```{TEAM_PLAN_FENCE_TAG}\n\
{{\n\
  \"summary\": \"Brief summary of the proposed multi-CLI specialist team and execution plan\",\n\
  \"agents\": [\n\
    {{\n\
      \"name\": \"BackendEngineer\",\n\
      \"avatar\": \"🦀\",\n\
      \"rolePrompt\": \"Implement core services, architecture, and unit tests following shared project rules.\",\n\
      \"backend\": \"{}\",\n\
      \"model\": \"{}\",\n\
      \"allowFileRead\": true,\n\
      \"allowFileWrite\": true,\n\
      \"allowShell\": true,\n\
      \"allowWeb\": false,\n\
      \"allowMcp\": false,\n\
      \"autoApproveReadonly\": true,\n\
      \"autonomousMode\": false\n\
    }},\n\
    {{\n\
      \"name\": \"FrontendAndQA\",\n\
      \"avatar\": \"🎨\",\n\
      \"rolePrompt\": \"Build UI/frontend views and perform independent cross-model QA review.\",\n\
      \"backend\": \"{}\",\n\
      \"model\": \"{}\",\n\
      \"allowFileRead\": true,\n\
      \"allowFileWrite\": true,\n\
      \"allowShell\": true,\n\
      \"allowWeb\": false,\n\
      \"allowMcp\": false,\n\
      \"autoApproveReadonly\": true,\n\
      \"autonomousMode\": false\n\
    }}\n\
  ],\n\
  \"initialDelegations\": [\n\
    {{\n\
      \"agentName\": \"BackendEngineer\",\n\
      \"task\": \"Inspect the repository layout and implement core backend services for the first milestone.\"\n\
    }},\n\
    {{\n\
      \"agentName\": \"FrontendAndQA\",\n\
      \"task\": \"Implement the corresponding UI components and prepare independent QA checks.\"\n\
    }}\n\
  ]\n\
}}\n\
```\n\n",
            first_backend.as_str(),
            first_model,
            second_backend.as_str(),
            second_model
        ));
    } else {
        let example_backend = distinct_backends
            .first()
            .copied()
            .unwrap_or(project.lead_backend);
        let example_model = first_model_for(example_backend);

        out.push_str(&format!(
            "```{TEAM_PLAN_FENCE_TAG}\n\
{{\n\
  \"summary\": \"Brief summary of the proposed specialist team and execution plan\",\n\
  \"agents\": [\n\
    {{\n\
      \"name\": \"BackendEngineer\",\n\
      \"avatar\": \"🦀\",\n\
      \"rolePrompt\": \"Implement core services and unit tests following shared project rules.\",\n\
      \"backend\": \"{}\",\n\
      \"model\": \"{}\",\n\
      \"allowFileRead\": true,\n\
      \"allowFileWrite\": true,\n\
      \"allowShell\": true,\n\
      \"allowWeb\": false,\n\
      \"allowMcp\": false,\n\
      \"autoApproveReadonly\": true,\n\
      \"autonomousMode\": false\n\
    }}\n\
  ],\n\
  \"initialDelegations\": [\n\
    {{\n\
      \"agentName\": \"BackendEngineer\",\n\
      \"task\": \"Inspect the repository layout and implement the first milestone.\"\n\
    }}\n\
  ]\n\
}}\n\
```\n\n",
            example_backend.as_str(),
            example_model
        ));
    }

    out.push_str("Team Plan Rules:\n");
    out.push_str(&format!(
        "1. Propose at most {MAX_AGENTS_PER_TEAM_PLAN} specialist agents per `{TEAM_PLAN_FENCE_TAG}` block.\n"
    ));
    out.push_str("2. Use concise, unique, mention-friendly agent names (do NOT include provider brand names like Claude, Anthropic, Gemini, or Google in agent names).\n");
    if distinct_backends.len() > 1 {
        out.push_str("3. Only use `backend` values listed in Allowed Backends above, and distribute multi-agent teams across all allowed backends rather than assigning every specialist to a single backend.\n");
    } else {
        out.push_str("3. Only use `backend` values listed in Allowed Backends above.\n");
    }
    out.push_str("4. Set `autonomousMode: false` unless explicitly requested; follow least-privilege tool permissions.\n");
    out.push_str(&format!("5. {approval_note}\n"));

    out
}

/// Parses a fenced ```` ```agentdesk-team-plan ```` JSON block from finalized assistant output,
/// surfacing parse errors whenever an `agentdesk-team-plan` fence is detected.
///
/// - Strictly ignores all non-tagged or differently-tagged code blocks (e.g., ```` ``` ````,
///   ```` ```json ````, ```` ```rust ````) and returns `None` if no `agentdesk-team-plan` fence exists.
/// - Returns `Some(Err(ComplianceError::InvalidTeamPlan { .. }))` if an `agentdesk-team-plan`
///   fence is unclosed, empty, contains malformed JSON, or specifies an unknown backend.
/// - Accepts lenient field/backend aliases (e.g. `"claude"` / `"claude-code"`, `"antigravity"`,
///   `"gemini"` / `"gemini-cli"`, `"api-key"`).
/// - If multiple `agentdesk-team-plan` blocks appear, returns the result of the last block.
pub fn extract_team_plan_result(text: &str) -> Option<Result<RawTeamPlan, ComplianceError>> {
    let normalized = text.replace("\r\n", "\n");
    let mut in_fence: Option<(char, usize, bool)> = None;
    let mut buffer = String::new();
    let mut last_result: Option<Result<RawTeamPlan, ComplianceError>> = None;

    for line in normalized.lines() {
        let trimmed = line.trim_start();
        if let Some((fence_ch, fence_len, is_team_plan)) = in_fence {
            let close_count = trimmed.chars().take_while(|&c| c == fence_ch).count();
            let rest = trimmed[close_count * fence_ch.len_utf8()..].trim();
            if close_count >= fence_len && rest.is_empty() {
                if is_team_plan {
                    last_result = Some(parse_team_plan_json(&buffer));
                    buffer.clear();
                }
                in_fence = None;
                continue;
            }
            if is_team_plan {
                buffer.push_str(line);
                buffer.push('\n');
            }
            continue;
        }

        if let Some(ch @ ('`' | '~')) = trimmed.chars().next() {
            let count = trimmed.chars().take_while(|&c| c == ch).count();
            if count >= 3 {
                let info = trimmed[count * ch.len_utf8()..].trim();
                // Strictly require backtick fence tagged exactly `agentdesk-team-plan`
                let is_team_plan = ch == '`' && info.eq_ignore_ascii_case(TEAM_PLAN_FENCE_TAG);
                in_fence = Some((ch, count, is_team_plan));
                if is_team_plan {
                    buffer.clear();
                }
            }
        }
    }

    if matches!(in_fence, Some((_, _, true))) {
        last_result = Some(Err(ComplianceError::InvalidTeamPlan {
            reason: format!(
                "Detected an unclosed ```{TEAM_PLAN_FENCE_TAG} code block (missing closing ``` fence). Ask the Team Lead to emit a complete fenced JSON block."
            ),
        }));
    }

    last_result
}

/// Parses a fenced ```` ```agentdesk-team-plan ```` JSON block from finalized assistant output.
///
/// Backward-compatible wrapper around [`extract_team_plan_result`] that discards parse errors.
pub fn extract_team_plan(text: &str) -> Option<RawTeamPlan> {
    extract_team_plan_result(text).and_then(Result::ok)
}

fn parse_team_plan_json(raw_json: &str) -> Result<RawTeamPlan, ComplianceError> {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        return Err(ComplianceError::InvalidTeamPlan {
            reason: format!(
                "Empty ```{TEAM_PLAN_FENCE_TAG} block; expected a JSON object with `summary` and non-empty `agents`."
            ),
        });
    }
    if let Ok(strict) = serde_json::from_str::<RawTeamPlan>(trimmed) {
        return Ok(strict);
    }
    serde_json::from_str::<LenientRawTeamPlan>(trimmed)
        .map(RawTeamPlan::from)
        .map_err(|err| ComplianceError::InvalidTeamPlan {
            reason: format!("Failed to parse ```{TEAM_PLAN_FENCE_TAG} JSON: {err}"),
        })
}

fn contains_parent_traversal(path_str: &str) -> bool {
    path_str.split(['/', '\\']).any(|seg| seg == "..")
}

/// Removes forbidden provider trademarks case-insensitively from a candidate agent name.
fn strip_forbidden_trademarks(input: &str) -> (String, bool) {
    let mut current = input.to_string();
    let mut stripped_any = false;

    for &trademark in FORBIDDEN_TRADEMARKS {
        loop {
            let lower = current.to_lowercase();
            let Some(pos) = lower.find(trademark) else {
                break;
            };
            // All FORBIDDEN_TRADEMARKS are pure ASCII; verify byte boundary safety before slicing.
            let end = pos + trademark.len();
            if !current.is_char_boundary(pos) || !current.is_char_boundary(end) {
                break;
            }
            let mut next = String::with_capacity(current.len());
            next.push_str(&current[..pos]);
            next.push(' ');
            next.push_str(&current[end..]);
            current = next;
            stripped_any = true;
        }
    }

    (current, stripped_any)
}

fn sanitize_agent_name(raw_name: &str) -> (String, bool, bool) {
    let trimmed = raw_name.trim().trim_start_matches('@').trim();
    let (without_tm, had_trademark) = strip_forbidden_trademarks(trimmed);

    let mut cleaned = String::with_capacity(without_tm.len());
    let mut prev_space = false;
    for ch in without_tm.chars() {
        if ch.is_alphanumeric() || matches!(ch, '-' | '_') {
            cleaned.push(ch);
            prev_space = false;
        } else if ch.is_whitespace() {
            if !cleaned.is_empty() && !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        }
    }

    let cleaned = cleaned
        .trim_matches(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .chars()
        .take(48)
        .collect::<String>()
        .trim_end_matches(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .to_string();

    if cleaned.is_empty() {
        ("Specialist".to_string(), had_trademark, true)
    } else {
        (cleaned, had_trademark, false)
    }
}

/// Validates and sanitizes a `RawTeamPlan` against project policy and AgentDesk compliance rules.
///
/// Guarantees:
/// - `project.workspace_path` is non-empty, has no `..` traversal, and is NOT a blocked credential path
/// - `project.allowed_backends` is non-empty (and has at least one enabled backend)
/// - Any agent requesting a disallowed backend or disabled `api_key` backend is clamped to
///   `project.lead_backend` (or first enabled allowed backend) with a warning
/// - Agent count is capped at `max_agents` (e.g. `MAX_AGENTS_PER_TEAM_PLAN = 6`) with a warning
/// - Agent names are non-empty, sanitized, stripped of forbidden provider trademarks, and deduplicated
/// - `initial_delegations` agent names are remapped to match sanitized/deduplicated names
pub fn validate_and_sanitize_team_plan(
    raw: RawTeamPlan,
    project: &Project,
    api_key_adapter_enabled: bool,
    max_agents: usize,
) -> Result<ValidatedTeamPlan, ComplianceError> {
    // 1. Validate project workspace path is safe and not a blocked credential location.
    let ws_trimmed = project.workspace_path.trim();
    if ws_trimmed.is_empty() {
        return Err(ComplianceError::InvalidWorkspace {
            path: String::new(),
            reason: "project workspace path is empty".to_string(),
        });
    }
    if contains_parent_traversal(ws_trimmed) {
        return Err(ComplianceError::PathTraversal {
            path: ws_trimmed.to_string(),
        });
    }
    if let Some(reason) = blocked_credential_reason(Path::new(ws_trimmed)) {
        return Err(ComplianceError::BlockedCredentialPath {
            path: ws_trimmed.to_string(),
            reason,
        });
    }

    // 2. Enforce non-empty allowed_backends and determine safe fallback backend.
    if project.allowed_backends.is_empty() {
        return Err(ComplianceError::InvalidTeamPlan {
            reason: "project has no allowed_backends configured".to_string(),
        });
    }

    let effective_allowed: Vec<BackendKind> = project
        .allowed_backends
        .iter()
        .copied()
        .filter(|b| *b != BackendKind::ApiKey || api_key_adapter_enabled)
        .collect();

    if effective_allowed.is_empty() {
        return Err(ComplianceError::InvalidTeamPlan {
            reason: "project has no enabled allowed backends (api_key adapter is disabled)"
                .to_string(),
        });
    }

    let fallback_backend = if effective_allowed.contains(&project.lead_backend) {
        project.lead_backend
    } else {
        effective_allowed[0]
    };

    let mut warnings = Vec::new();

    // 3. Reject empty plans and enforce max_agents cap.
    let mut incoming_agents = raw.agents;
    if incoming_agents.is_empty() {
        return Err(ComplianceError::InvalidTeamPlan {
            reason: "Team plan must propose at least one specialist agent (`agents` array is empty)."
                .to_string(),
        });
    }
    if max_agents == 0 {
        return Err(ComplianceError::InvalidTeamPlan {
            reason: "Team plan maximum agent cap is 0; cannot provision specialist agents."
                .to_string(),
        });
    }
    if incoming_agents.len() > max_agents {
        warnings.push(format!(
            "Team plan proposed {} agents; capped to maximum of {max_agents}.",
            incoming_agents.len()
        ));
        incoming_agents.truncate(max_agents);
    }

    // 4. Sanitize, deduplicate, and enforce backend policy per proposed agent.
    let mut sanitized_agents = Vec::with_capacity(incoming_agents.len());
    let mut used_names_lower: HashSet<String> = HashSet::new();
    let mut name_remap: HashMap<String, String> = HashMap::new();

    for mut spec in incoming_agents {
        let original_name = spec.name.trim().to_string();
        let (base_name, had_trademark, was_empty) = sanitize_agent_name(&original_name);

        if had_trademark {
            warnings.push(format!(
                "Removed forbidden provider trademark from proposed agent name `{original_name}` -> `{base_name}`."
            ));
        } else if was_empty {
            warnings.push(format!(
                "Replaced empty proposed agent name with `{base_name}`."
            ));
        }

        let mut final_name = base_name.clone();
        if !used_names_lower.insert(final_name.to_lowercase()) {
            let mut suffix = 2usize;
            loop {
                let candidate = format!("{base_name}-{suffix}");
                if used_names_lower.insert(candidate.to_lowercase()) {
                    warnings.push(format!(
                        "Deduplicated proposed agent name `{base_name}` -> `{candidate}`."
                    ));
                    final_name = candidate;
                    break;
                }
                suffix += 1;
            }
        }

        if !original_name.is_empty() {
            name_remap
                .entry(original_name.trim_start_matches('@').to_lowercase())
                .or_insert_with(|| final_name.clone());
        }
        name_remap
            .entry(base_name.to_lowercase())
            .or_insert_with(|| final_name.clone());

        spec.name = final_name;

        // Enforce backend allow-list and api_key adapter toggle.
        if spec.backend == BackendKind::ApiKey && !api_key_adapter_enabled {
            warnings.push(format!(
                "Agent `{}` requested disabled `api_key` backend; clamped to `{}`.",
                spec.name,
                fallback_backend.as_str()
            ));
            spec.backend = fallback_backend;
            spec.model.clear();
        } else if !effective_allowed.contains(&spec.backend) {
            warnings.push(format!(
                "Agent `{}` requested disallowed backend `{}`; clamped to `{}`.",
                spec.name,
                spec.backend.as_str(),
                fallback_backend.as_str()
            ));
            spec.backend = fallback_backend;
            spec.model.clear();
        } else {
            spec.model = spec.model.trim().to_string();
        }

        if spec.avatar.trim().is_empty() {
            spec.avatar = "🤖".to_string();
        } else {
            spec.avatar = spec.avatar.trim().to_string();
        }

        spec.role_prompt = spec.role_prompt.trim().to_string();
        if spec.role_prompt.is_empty() {
            spec.role_prompt = format!(
                "Specialist agent {} for project {}.",
                spec.name,
                project.name.trim()
            );
        }

        sanitized_agents.push(spec);
    }

    // 5. Sanitize & remap initial delegations.
    let mut sanitized_delegations = Vec::with_capacity(raw.initial_delegations.len());
    for del in raw.initial_delegations {
        let task = del.task.trim().to_string();
        let raw_target = del.agent_name.trim().trim_start_matches('@').trim();
        if raw_target.is_empty() || task.is_empty() {
            warnings.push("Dropped incomplete initial delegation with empty target or task.".to_string());
            continue;
        }
        let resolved_name = name_remap
            .get(&raw_target.to_lowercase())
            .cloned()
            .unwrap_or_else(|| raw_target.to_string());
        sanitized_delegations.push(ProposedDelegation {
            agent_name: resolved_name,
            task,
        });
    }

    Ok(ValidatedTeamPlan {
        summary: raw.summary.trim().to_string(),
        agents: sanitized_agents,
        initial_delegations: sanitized_delegations,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AgentStatus, AgentToolConfig};

    fn sample_project(workspace_path: &str, allowed_backends: Vec<BackendKind>) -> Project {
        Project {
            id: "proj-1".to_string(),
            name: "Checkout Rewrite".to_string(),
            description: "Modernize checkout API and UI".to_string(),
            workspace_path: workspace_path.to_string(),
            project_prompt: "Design, implement, and test the new checkout flow.".to_string(),
            shared_rules: "Always write unit tests and avoid unwrap() in production code.".to_string(),
            allowed_backends,
            lead_backend: BackendKind::ClaudeCode,
            lead_model: "claude-sonnet-4-5".to_string(),
            lead_agent_id: Some("lead-1".to_string()),
            channel_id: Some("ch-1".to_string()),
            require_team_plan_approval: true,
            created_at: "2026-12-08T00:00:00Z".to_string(),
            updated_at: "2026-12-08T00:00:00Z".to_string(),
        }
    }

    fn sample_agent(id: &str, name: &str, backend: BackendKind) -> Agent {
        Agent {
            id: id.to_string(),
            name: name.to_string(),
            avatar: "🤖".to_string(),
            role_prompt: "Reviews pull requests thoroughly.".to_string(),
            backend,
            model: "gemini-2.5-pro".to_string(),
            workspace_path: "/tmp/checkout".to_string(),
            memory_file_path: format!("/tmp/checkout/{}", backend.native_memory_filename()),
            tool_config: AgentToolConfig::default(),
            auto_approve_readonly: true,
            autonomous_mode: false,
            status: AgentStatus::Idle,
            rate_limit_reset_at: None,
            created_at: "2026-12-08T00:00:00Z".to_string(),
            updated_at: "2026-12-08T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn test_build_team_lead_system_prompt_includes_project_models_members_and_protocol() {
        let project = sample_project(
            "/tmp/checkout",
            vec![BackendKind::ClaudeCode, BackendKind::Agy],
        );
        let mut models = HashMap::new();
        models.insert(
            BackendKind::ClaudeCode,
            vec!["claude-sonnet-4-5".to_string(), "claude-opus-4-1".to_string()],
        );
        models.insert(BackendKind::Agy, vec!["gemini-2.5-pro".to_string()]);
        models.insert(BackendKind::GeminiCli, vec!["gemini-2.5-flash".to_string()]);

        let existing = vec![sample_agent("a1", "Code Reviewer", BackendKind::Agy)];
        let prompt = build_team_lead_system_prompt(&project, &models, &existing);

        assert!(prompt.contains("Checkout Rewrite"));
        assert!(prompt.contains("Always write unit tests"));
        assert!(prompt.contains("`claude_code`: claude-sonnet-4-5, claude-opus-4-1"));
        assert!(prompt.contains("`agy`: gemini-2.5-pro"));
        // Disallowed backend must NOT be advertised in allowed list
        assert!(!prompt.contains("`gemini_cli`:"));
        assert!(prompt.contains("@\"Code Reviewer\""));
        assert!(prompt.contains("```agentdesk-team-plan"));
        assert!(prompt.contains("Team plan approval is ENABLED"));
    }

    #[test]
    fn test_extract_team_plan_parses_tagged_block_and_ignores_non_tagged_blocks() {
        let non_tagged = r#"
Here is a JSON snippet:
```json
{
  "summary": "Should be ignored",
  "agents": [
    { "name": "Ghost", "rolePrompt": "Ignored", "backend": "claude_code" }
  ]
}
```
And a plain code block:
```
{ "summary": "Also ignored", "agents": [] }
```
"#;
        assert!(extract_team_plan(non_tagged).is_none());

        // Tagged block with minimal/lenient fields (missing avatar, tool booleans, snake_case aliases)
        let tagged = r#"
I propose the following specialist team:

```json
{"not_a_team_plan": true}
```

```agentdesk-team-plan
{
  "summary": "Build API and UI in parallel",
  "agents": [
    {
      "name": "ApiBuilder",
      "role_prompt": "Implement Rust endpoints",
      "backend": "claude_code"
    },
    {
      "name": "UiCrafter",
      "avatar": "🎨",
      "rolePrompt": "Build React views",
      "backend": "agy",
      "allowShell": true
    }
  ],
  "initial_delegations": [
    { "agent_name": "ApiBuilder", "task": "Scaffold routes" }
  ]
}
```
"#;
        let plan = extract_team_plan(tagged).expect("should parse tagged team-plan block");
        assert_eq!(plan.summary, "Build API and UI in parallel");
        assert_eq!(plan.agents.len(), 2);
        assert_eq!(plan.agents[0].name, "ApiBuilder");
        assert!(plan.agents[0].allow_file_read);
        assert!(plan.agents[0].allow_file_write);
        assert!(!plan.agents[0].allow_shell);
        assert!(plan.agents[0].auto_approve_readonly);
        assert!(!plan.agents[0].autonomous_mode);
        assert_eq!(plan.agents[1].name, "UiCrafter");
        assert!(plan.agents[1].allow_shell);
        assert_eq!(plan.initial_delegations.len(), 1);
        assert_eq!(plan.initial_delegations[0].agent_name, "ApiBuilder");
    }

    #[test]
    fn test_validate_and_sanitize_enforces_backends_cap_names_trademarks_and_workspace() {
        let project = sample_project(
            "/tmp/checkout",
            vec![BackendKind::ClaudeCode, BackendKind::Agy],
        );

        let make_spec = |name: &str, backend: BackendKind| ProposedAgentSpec {
            name: name.to_string(),
            avatar: String::new(),
            role_prompt: String::new(),
            backend,
            model: "custom-model".to_string(),
            allow_file_read: true,
            allow_file_write: true,
            allow_shell: false,
            allow_web: false,
            allow_mcp: false,
            auto_approve_readonly: true,
            autonomous_mode: false,
        };

        let raw = RawTeamPlan {
            summary: "  Team plan  ".to_string(),
            agents: vec![
                make_spec("Claude Reviewer", BackendKind::GeminiCli), // disallowed backend + trademark
                make_spec("Google Gemini", BackendKind::ApiKey),      // disabled api_key + pure trademarks -> Specialist
                make_spec("   ", BackendKind::Agy),                   // empty -> Specialist-2
                make_spec("Builder", BackendKind::ClaudeCode),
                make_spec("builder", BackendKind::Agy),               // duplicate -> builder-2
                make_spec("QA", BackendKind::ClaudeCode),
                make_spec("OverflowAgent", BackendKind::ClaudeCode),  // exceeds cap of 6
            ],
            initial_delegations: vec![
                ProposedDelegation {
                    agent_name: "@Claude Reviewer".to_string(),
                    task: "Audit diff".to_string(),
                },
                ProposedDelegation {
                    agent_name: "".to_string(),
                    task: "Invalid".to_string(),
                },
            ],
        };

        let validated =
            validate_and_sanitize_team_plan(raw, &project, false, MAX_AGENTS_PER_TEAM_PLAN)
                .expect("should sanitize valid plan");

        assert_eq!(validated.summary, "Team plan");
        assert_eq!(validated.agents.len(), MAX_AGENTS_PER_TEAM_PLAN);

        // Agent 0: trademark stripped, disallowed GeminiCli clamped to lead_backend (ClaudeCode), model cleared
        assert_eq!(validated.agents[0].name, "Reviewer");
        assert_eq!(validated.agents[0].backend, BackendKind::ClaudeCode);
        assert!(validated.agents[0].model.is_empty());
        assert_eq!(validated.agents[0].avatar, "🤖");
        assert!(!validated.agents[0].role_prompt.is_empty());

        // Agent 1: pure trademarks stripped -> Specialist, disabled ApiKey clamped to ClaudeCode
        assert_eq!(validated.agents[1].name, "Specialist");
        assert_eq!(validated.agents[1].backend, BackendKind::ClaudeCode);

        // Agent 2: empty name -> Specialist-2, allowed Agy preserved
        assert_eq!(validated.agents[2].name, "Specialist-2");
        assert_eq!(validated.agents[2].backend, BackendKind::Agy);
        assert_eq!(validated.agents[2].model, "custom-model");

        // Agent 3 & 4: deduplicated case-insensitively
        assert_eq!(validated.agents[3].name, "Builder");
        assert_eq!(validated.agents[4].name, "builder-2");
        assert_eq!(validated.agents[5].name, "QA");

        // Zero forbidden trademarks remain in any sanitized agent name
        for a in &validated.agents {
            let lower = a.name.to_lowercase();
            for &tm in FORBIDDEN_TRADEMARKS {
                assert!(
                    !lower.contains(tm),
                    "agent name `{}` still contains forbidden trademark `{tm}`",
                    a.name
                );
            }
        }

        // Delegation remapped to sanitized name & incomplete delegation dropped
        assert_eq!(validated.initial_delegations.len(), 1);
        assert_eq!(validated.initial_delegations[0].agent_name, "Reviewer");
        assert!(!validated.warnings.is_empty());
    }

    #[test]
    fn test_validate_and_sanitize_errors_on_empty_backends_or_credential_workspace() {
        let empty_backends_project = sample_project("/tmp/checkout", vec![]);
        let raw = RawTeamPlan {
            summary: "Test".to_string(),
            agents: vec![],
            initial_delegations: vec![],
        };
        let err = validate_and_sanitize_team_plan(
            raw.clone(),
            &empty_backends_project,
            false,
            MAX_AGENTS_PER_TEAM_PLAN,
        )
        .unwrap_err();
        assert!(matches!(err, ComplianceError::InvalidTeamPlan { .. }));

        // Blocked credential workspace path rejected
        let cred_project = sample_project("/Users/alice/.claude", vec![BackendKind::ClaudeCode]);
        let err2 = validate_and_sanitize_team_plan(
            raw.clone(),
            &cred_project,
            false,
            MAX_AGENTS_PER_TEAM_PLAN,
        )
        .unwrap_err();
        assert!(matches!(err2, ComplianceError::BlockedCredentialPath { .. }));

        // Project allowing ONLY api_key when api_key_adapter_enabled is false -> error
        let api_only_project = sample_project("/tmp/checkout", vec![BackendKind::ApiKey]);
        let err3 = validate_and_sanitize_team_plan(
            raw,
            &api_only_project,
            false,
            MAX_AGENTS_PER_TEAM_PLAN,
        )
        .unwrap_err();
        assert!(matches!(err3, ComplianceError::InvalidTeamPlan { .. }));
    }

    #[test]
    fn team_lead_prompt_encourages_multi_cli_distribution_when_multiple_backends_allowed() {
        let project = sample_project(
            "/tmp/checkout",
            vec![BackendKind::ClaudeCode, BackendKind::Agy],
        );
        let mut models = HashMap::new();
        models.insert(
            BackendKind::ClaudeCode,
            vec!["claude-opus-4-1".to_string(), "claude-sonnet-4-5".to_string()],
        );
        models.insert(
            BackendKind::Agy,
            vec!["gemini-2.5-pro".to_string(), "gemini-2.5-flash".to_string()],
        );

        let prompt = build_team_lead_system_prompt(&project, &models, &[]);

        assert!(prompt.contains("### Multi-CLI Distribution & Staffing Rule"));
        assert!(prompt.contains("do NOT assign every specialist to your own backend (`claude_code`)"));
        assert!(prompt.contains("usage quota"));
        assert!(prompt.contains("cross-model strengths"));
        assert!(prompt.contains("\"backend\": \"claude_code\""));
        assert!(prompt.contains("\"model\": \"claude-opus-4-1\""));
        assert!(prompt.contains("\"backend\": \"agy\""));
        assert!(prompt.contains("\"model\": \"gemini-2.5-pro\""));
        assert!(!prompt.contains("`gemini_cli`:"));
        assert!(!prompt.contains("`api_key`:"));

        // Verify the embedded fenced team-plan example itself parses cleanly with 2 distinct backends
        let example_plan = extract_team_plan(&prompt)
            .expect("multi-CLI prompt example should parse as a valid team plan");
        assert_eq!(example_plan.agents.len(), 2);
        assert_eq!(example_plan.agents[0].backend, BackendKind::ClaudeCode);
        assert_eq!(example_plan.agents[0].model, "claude-opus-4-1");
        assert_eq!(example_plan.agents[1].backend, BackendKind::Agy);
        assert_eq!(example_plan.agents[1].model, "gemini-2.5-pro");
        assert_eq!(example_plan.initial_delegations.len(), 2);
    }

    #[test]
    fn team_lead_prompt_single_backend_keeps_single_example() {
        let mut models = HashMap::new();
        models.insert(
            BackendKind::ClaudeCode,
            vec!["claude-sonnet-4-5".to_string()],
        );
        models.insert(BackendKind::Agy, vec!["gemini-2.5-pro".to_string()]);

        for allowed in [
            vec![BackendKind::ClaudeCode],
            vec![BackendKind::ClaudeCode, BackendKind::ClaudeCode],
        ] {
            let project = sample_project("/tmp/checkout", allowed);
            let prompt = build_team_lead_system_prompt(&project, &models, &[]);

            assert!(!prompt.contains("### Multi-CLI Distribution & Staffing Rule"));
            assert!(!prompt.contains("do NOT assign every specialist to your own backend"));
            assert!(!prompt.contains("\"backend\": \"agy\""));
            assert!(prompt.contains("\"backend\": \"claude_code\""));
            assert!(prompt.contains("\"model\": \"claude-sonnet-4-5\""));

            let example_plan = extract_team_plan(&prompt)
                .expect("single-backend prompt example should parse as a valid team plan");
            assert_eq!(example_plan.agents.len(), 1);
            assert_eq!(example_plan.agents[0].backend, BackendKind::ClaudeCode);
            assert_eq!(example_plan.agents[0].model, "claude-sonnet-4-5");
            assert_eq!(example_plan.initial_delegations.len(), 1);
        }
    }

    #[test]
    fn test_extract_team_plan_result_surfaces_malformed_unclosed_empty_and_unknown_backend() {
        // Non-tagged blocks still return None (not an error)
        assert!(extract_team_plan_result("```json\n{\"foo\": 1}\n```").is_none());

        // Malformed JSON inside tagged fence returns Some(Err(InvalidTeamPlan))
        let malformed = "```agentdesk-team-plan\n{ \"summary\": \"Broken\", \"agents\": [ \n```";
        let res = extract_team_plan_result(malformed);
        assert!(matches!(
            res,
            Some(Err(ComplianceError::InvalidTeamPlan { .. }))
        ));
        // Backward-compatible wrapper still returns None
        assert!(extract_team_plan(malformed).is_none());

        // Unclosed fence returns Some(Err(InvalidTeamPlan))
        let unclosed = "Here is the plan:\n```agentdesk-team-plan\n{\"summary\":\"Cut off\",\"agents\":[{\"name\":\"A\",\"backend\":\"claude_code\"}]}";
        match extract_team_plan_result(unclosed) {
            Some(Err(ComplianceError::InvalidTeamPlan { reason })) => {
                assert!(reason.to_lowercase().contains("unclosed"));
            }
            other => panic!("expected unclosed InvalidTeamPlan error, got {other:?}"),
        }

        // Empty tagged block returns Some(Err(InvalidTeamPlan))
        let empty = "```agentdesk-team-plan\n   \n```";
        assert!(matches!(
            extract_team_plan_result(empty),
            Some(Err(ComplianceError::InvalidTeamPlan { .. }))
        ));

        // Truly unknown backend returns actionable Some(Err(InvalidTeamPlan))
        let unknown_backend = r#"
```agentdesk-team-plan
{
  "summary": "Bad backend",
  "agents": [
    { "name": "Worker", "rolePrompt": "Work", "backend": "openai-gpt" }
  ]
}
```
"#;
        match extract_team_plan_result(unknown_backend) {
            Some(Err(ComplianceError::InvalidTeamPlan { reason })) => {
                assert!(reason.contains("openai-gpt"));
                assert!(reason.contains("claude_code"));
            }
            other => panic!("expected unknown backend error, got {other:?}"),
        }
    }

    #[test]
    fn test_extract_team_plan_accepts_lenient_backend_aliases() {
        let aliased = r#"
```agentdesk-team-plan
{
  "summary": "Aliased backends",
  "agents": [
    { "name": "A1", "role_prompt": "Backend", "backend": "claude" },
    { "name": "A2", "role_prompt": "Backend 2", "backend": "Claude-Code" },
    { "name": "A3", "role_prompt": "UI", "backend": "antigravity" },
    { "name": "A4", "role_prompt": "Docs", "backend": "gemini" },
    { "name": "A5", "role_prompt": "CLI", "backend": "gemini-cli" },
    { "name": "A6", "role_prompt": "API", "backend": "api-key" }
  ]
}
```
"#;
        let plan = extract_team_plan_result(aliased)
            .expect("should detect team plan block")
            .expect("should parse all lenient backend aliases");
        assert_eq!(plan.agents.len(), 6);
        assert_eq!(plan.agents[0].backend, BackendKind::ClaudeCode);
        assert_eq!(plan.agents[1].backend, BackendKind::ClaudeCode);
        assert_eq!(plan.agents[2].backend, BackendKind::Agy);
        assert_eq!(plan.agents[3].backend, BackendKind::GeminiCli);
        assert_eq!(plan.agents[4].backend, BackendKind::GeminiCli);
        assert_eq!(plan.agents[5].backend, BackendKind::ApiKey);
    }

    #[test]
    fn test_validate_and_sanitize_rejects_empty_agents() {
        let project = sample_project(
            "/tmp/checkout",
            vec![BackendKind::ClaudeCode, BackendKind::Agy],
        );
        let raw = RawTeamPlan {
            summary: "Empty team".to_string(),
            agents: vec![],
            initial_delegations: vec![],
        };
        let err = validate_and_sanitize_team_plan(raw, &project, false, MAX_AGENTS_PER_TEAM_PLAN)
            .unwrap_err();
        match err {
            ComplianceError::InvalidTeamPlan { reason } => {
                assert!(reason.to_lowercase().contains("empty"));
            }
            other => panic!("expected InvalidTeamPlan for empty agents, got {other:?}"),
        }
    }
}
