//! Shared Channel `@mention` parser, agent resolver, delta-context formatter,
//! and delegation hop-depth / manual handoff approval gate (DESIGN.md §2.7).

use std::collections::HashSet;

use crate::models::{Agent, Message, MessageRole};

/// Extracts `@name` and `@"Agent Name"` mention tokens from finalized assistant/user text.
///
/// Strictly ignores:
/// - Fenced code blocks (` ```...``` ` and ` ~~~...~~~ `)
/// - Inline code spans (`` `...` ``)
/// - Email addresses (`alice@example.com`, `foo.bar+1@company.org`)
pub fn extract_mentions(text: &str) -> Vec<String> {
    let cleaned = strip_code_regions(text);
    let chars: Vec<char> = cleaned.chars().collect();
    let len = chars.len();
    let mut mentions = Vec::new();
    let mut i = 0;

    while i < len {
        if chars[i] != '@' {
            i += 1;
            continue;
        }

        // Check boundary before `@` to exclude email addresses and identifiers like `foo@bar`
        if i > 0 && is_email_local_char(chars[i - 1]) {
            i += 1;
            continue;
        }

        if i + 1 >= len {
            break;
        }

        // Form 1: Quoted mention @"Agent Name"
        if chars[i + 1] == '"' {
            let mut j = i + 2;
            let mut token = String::new();
            let mut closed = false;
            while j < len {
                let c = chars[j];
                if c == '"' {
                    closed = true;
                    break;
                }
                if c == '\n' || c == '\r' {
                    break;
                }
                token.push(c);
                j += 1;
            }
            if closed {
                let trimmed = token.trim();
                if !trimmed.is_empty() {
                    mentions.push(trimmed.to_string());
                }
                i = j + 1;
                continue;
            }
            i += 1;
            continue;
        }

        // Form 2: Unquoted mention @name (supports ASCII + Unicode e.g. Thai, `-`, `_`)
        if is_mention_start_char(chars[i + 1]) {
            let mut j = i + 1;
            let mut token = String::new();
            while j < len && is_mention_body_char(chars[j]) {
                token.push(chars[j]);
                j += 1;
            }
            // Strip any trailing hyphens/underscores that aren't part of the token name
            let trimmed = token.trim_end_matches('-');
            if !trimmed.is_empty() {
                mentions.push(trimmed.to_string());
            }
            i = j;
            continue;
        }

        i += 1;
    }

    mentions
}

fn is_email_local_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

fn is_mention_start_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_mention_body_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_')
}

/// Replaces fenced code blocks (` ``` ` / ` ~~~ `) and inline backtick code spans
/// with spaces so `@mentions` inside code are never routed.
fn strip_code_regions(text: &str) -> String {
    let mut without_fences = String::with_capacity(text.len());
    let mut in_fence: Option<(char, usize)> = None;

    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some((fence_ch, fence_len)) = in_fence {
            let count = trimmed.chars().take_while(|&c| c == fence_ch).count();
            let rest = trimmed[count * fence_ch.len_utf8()..].trim();
            if count >= fence_len && rest.is_empty() {
                in_fence = None;
            }
            without_fences.push('\n');
            continue;
        }

        let first = trimmed.chars().next();
        if matches!(first, Some('`') | Some('~')) {
            let ch = first.unwrap();
            let count = trimmed.chars().take_while(|&c| c == ch).count();
            if count >= 3 {
                in_fence = Some((ch, count));
                without_fences.push('\n');
                continue;
            }
        }

        without_fences.push_str(line);
    }

    // Strip inline backtick spans (`...`, ``...``, etc.)
    let chars: Vec<char> = without_fences.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(without_fences.len());
    let mut i = 0;

    while i < len {
        if chars[i] == '`' {
            let mut tick_count = 0;
            while i + tick_count < len && chars[i + tick_count] == '`' {
                tick_count += 1;
            }
            // Find matching closing run of exact length `tick_count`
            let mut j = i + tick_count;
            let mut found_end = None;
            while j < len {
                if chars[j] == '`' {
                    let mut close_count = 0;
                    while j + close_count < len && chars[j + close_count] == '`' {
                        close_count += 1;
                    }
                    if close_count == tick_count {
                        found_end = Some(j + close_count);
                        break;
                    }
                    j += close_count;
                } else {
                    j += 1;
                }
            }

            if let Some(end_idx) = found_end {
                out.push(' ');
                i = end_idx;
            } else {
                // Unmatched backticks: emit literally
                for _ in 0..tick_count {
                    out.push('`');
                }
                i += tick_count;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }

    out
}

fn normalize_slug(name: &str, sep: char) -> String {
    let mut out = String::new();
    let mut prev_sep = false;

    for c in name.trim().chars() {
        if c.is_alphanumeric() {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
            prev_sep = false;
        } else if c.is_whitespace() || c == '-' || c == '_' {
            if !out.is_empty() && !prev_sep {
                out.push(sep);
                prev_sep = true;
            }
        }
    }

    while out.ends_with(sep) {
        out.pop();
    }
    out
}

fn mention_matches_agent(mention_raw: &str, agent_name: &str) -> bool {
    let m_exact = mention_raw.trim().to_lowercase();
    let a_exact = agent_name.trim().to_lowercase();
    if m_exact.is_empty() || a_exact.is_empty() {
        return false;
    }
    if m_exact == a_exact {
        return true;
    }

    let m_hyphen = normalize_slug(mention_raw, '-');
    let a_hyphen = normalize_slug(agent_name, '-');
    if !m_hyphen.is_empty() && m_hyphen == a_hyphen {
        return true;
    }

    let m_under = normalize_slug(mention_raw, '_');
    let a_under = normalize_slug(agent_name, '_');
    !m_under.is_empty() && m_under == a_under
}

/// Resolves mentioned agents from `text` against `channel_agents`:
/// - Case-insensitive match by exact name, hyphen slug (`@code-reviewer`), or underscore slug (`@code_reviewer`)
/// - Deduplicated in first-mention order
/// - STRICTLY filters out `sender_agent_id` (no self-mentions)
pub fn resolve_mentioned_agents(
    text: &str,
    channel_agents: &[Agent],
    sender_agent_id: Option<&str>,
) -> Vec<Agent> {
    let raw_mentions = extract_mentions(text);
    let mut seen_ids = HashSet::new();
    let mut resolved = Vec::new();

    for token in raw_mentions {
        if let Some(agent) = channel_agents
            .iter()
            .find(|a| mention_matches_agent(&token, &a.name))
        {
            if sender_agent_id == Some(agent.id.as_str()) {
                continue;
            }
            if seen_ids.insert(agent.id.clone()) {
                resolved.push(agent.clone());
            }
        }
    }

    resolved
}

/// Returns `true` when `text` explicitly `@mentions` `agent_name` (outside code blocks/spans).
pub fn message_mentions_agent(text: &str, agent_name: &str) -> bool {
    extract_mentions(text)
        .iter()
        .any(|token| mention_matches_agent(token, agent_name))
}

/// Returns `true` when `delta_messages` contains at least one unseen `User` or peer `Assistant`
/// message (ignoring `target_agent`'s own mirrored replies and `System`/`Tool` notices).
pub fn has_actionable_delta(delta_messages: &[Message], target_agent: &Agent) -> bool {
    delta_messages.iter().any(|m| {
        matches!(m.role, MessageRole::User | MessageRole::Assistant)
            && m.agent_id.as_deref() != Some(target_agent.id.as_str())
    })
}

/// Max characters of one directly relevant channel message (`User` or `@target_agent`).
const DELTA_MESSAGE_MAX_CHARS: usize = 6_000;
/// Head/tail split when truncating a long message so trailing `@mention` handoffs & PR SHAs survive.
const DELTA_HEAD_CHARS: usize = 2_400;
const DELTA_TAIL_CHARS: usize = 3_600;
/// Compact 1-line digest cap for peer-to-peer messages shown only to the channel's lead coordinator.
const LEAD_PEER_DIGEST_CHARS: usize = 220;
const LEAD_MAX_PEER_DIGESTS: usize = 6;
/// Max characters of all formatted delta messages together (newest kept first).
const DELTA_TOTAL_MAX_CHARS: usize = 20_000;

fn truncate_head_tail(body: &str, max_chars: usize, head_chars: usize, tail_chars: usize) -> String {
    let total = body.chars().count();
    if total <= max_chars {
        return body.to_string();
    }
    let head: String = body.chars().take(head_chars).collect();
    let tail: String = body
        .chars()
        .skip(total.saturating_sub(tail_chars))
        .collect();
    let omitted = total.saturating_sub(head_chars + tail_chars);
    format!("{head}\n  [... {omitted} chars omitted; message truncated ...]\n{tail}")
}

fn compact_one_line(body: &str, max_chars: usize) -> String {
    let single: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        single
    } else {
        let cut: String = single.chars().take(max_chars).collect();
        format!("{cut}…")
    }
}

fn format_speaker(msg: &Message) -> String {
    match msg.role {
        MessageRole::User => "User".to_string(),
        MessageRole::Assistant => {
            let name = msg.agent_name.as_deref().unwrap_or("Assistant");
            match msg.backend {
                Some(b) => format!("{name} [{}]", b.as_str()),
                None => name.to_string(),
            }
        }
        MessageRole::System => "System".to_string(),
        MessageRole::Tool => "Tool".to_string(),
    }
}

/// Formats only the unseen, relevant delta messages in a shared channel for `target_agent`,
/// stripping self-echoes and unrelated peer chatter while preserving trailing handoff instructions.
pub fn format_delta_context(
    channel_name: &str,
    delta_messages: &[Message],
    target_agent: &Agent,
    channel_agents: &[Agent],
) -> String {
    let mut out = String::new();
    out.push_str(&format!("[Shared Channel: #{channel_name}]\n"));
    out.push_str(&format!(
        "You are {} (backend: {}).\n",
        target_agent.name,
        target_agent.backend.as_str()
    ));

    let peers: Vec<String> = channel_agents
        .iter()
        .filter(|a| a.id != target_agent.id)
        .map(|a| {
            let handle = if a.name.contains(char::is_whitespace) {
                format!("@\"{}\"", a.name)
            } else {
                format!("@{}", a.name)
            };
            format!("{handle} ({})", a.backend.as_str())
        })
        .collect();

    if peers.is_empty() {
        out.push_str("Peers in channel: none.\n");
    } else {
        out.push_str(&format!(
            "Channel peers you may delegate to via @mention: {}.\n",
            peers.join(", ")
        ));
        out.push_str(
            "Only @mention a peer when handing off a task; never @mention yourself.\n",
        );
    }
    out.push_str(
        "Keep channel replies concise (<= 1,200 chars: status, PR/commit/file refs, blockers, and any @mention handoff). Put detailed logs or tables in files or PR descriptions, not in the channel.\n",
    );

    // Channel lead (first member in channel order, e.g. Project Team Lead) gets brief 1-line digests
    // of peer-to-peer traffic; specialists only receive User messages and messages mentioning them.
    let is_channel_lead = channel_agents
        .first()
        .is_some_and(|first| first.id == target_agent.id)
        && channel_agents.len() > 1;

    // Exclude own mirrored replies and internal System/Tool notices.
    let candidates: Vec<&Message> = delta_messages
        .iter()
        .filter(|m| {
            matches!(m.role, MessageRole::User | MessageRole::Assistant)
                && m.agent_id.as_deref() != Some(target_agent.id.as_str())
        })
        .collect();

    out.push_str("\n--- New channel messages since your last turn ---\n");
    if candidates.is_empty() {
        out.push_str("(No new messages.)\n");
        out.push_str("--- End of delta ---\n");
        return out;
    }

    let is_direct = |m: &&Message| -> bool {
        m.role == MessageRole::User || message_mentions_agent(&m.content, &target_agent.name)
    };

    let mut direct_msgs: Vec<&Message> = candidates.iter().copied().filter(is_direct).collect();
    let mut unrelated_msgs: Vec<&Message> =
        candidates.iter().copied().filter(|m| !is_direct(m)).collect();

    // Fallback (e.g. Team Plan JSON initial delegation where the Lead did not write prose `@agent`):
    // keep the single newest peer message so the assignee never wakes up to an empty prompt.
    if direct_msgs.is_empty() {
        if let Some(newest_peer) = unrelated_msgs.pop() {
            direct_msgs.push(newest_peer);
        }
    }

    let omitted_unrelated = if is_channel_lead {
        unrelated_msgs.len().saturating_sub(LEAD_MAX_PEER_DIGESTS)
    } else {
        unrelated_msgs.len()
    };

    // Budget newest relevant messages first so older backlog never crowds out the latest instruction.
    let mut kept_direct = 0usize;
    let mut used_chars = 0usize;
    for msg in direct_msgs.iter().rev() {
        let len = msg.content.trim().chars().count().min(DELTA_MESSAGE_MAX_CHARS) + 64;
        if kept_direct > 0 && used_chars + len > DELTA_TOTAL_MAX_CHARS {
            break;
        }
        used_chars += len;
        kept_direct += 1;
    }
    let skipped_older_direct = direct_msgs.len() - kept_direct;

    if skipped_older_direct > 0 || omitted_unrelated > 0 {
        out.push_str(&format!(
            "({} older messages and {} unrelated peer messages omitted to keep this prompt short; ask in the channel if you need them.)\n",
            skipped_older_direct, omitted_unrelated
        ));
    }

    if is_channel_lead && !unrelated_msgs.is_empty() {
        let start = unrelated_msgs.len().saturating_sub(LEAD_MAX_PEER_DIGESTS);
        for msg in &unrelated_msgs[start..] {
            let speaker = format_speaker(msg);
            let digest = compact_one_line(msg.content.trim(), LEAD_PEER_DIGEST_CHARS);
            out.push_str(&format!("[{speaker} (peer activity summary)]: {digest}\n"));
        }
    }

    for msg in &direct_msgs[skipped_older_direct..] {
        let speaker = format_speaker(msg);
        let body = truncate_head_tail(
            msg.content.trim(),
            DELTA_MESSAGE_MAX_CHARS,
            DELTA_HEAD_CHARS,
            DELTA_TAIL_CHARS,
        );
        out.push_str(&format!("[{speaker}]: {body}\n"));
        if !msg.attachments.is_empty() {
            let names: Vec<&str> = msg
                .attachments
                .iter()
                .map(|a| a.original_name.as_str())
                .collect();
            out.push_str(&format!("  (Attachments: {})\n", names.join(", ")));
        }
    }
    out.push_str("--- End of delta ---\n");

    out
}

/// Checks whether an agent-to-agent handoff must pause for user confirmation.
///
/// Returns `Some(reason)` when:
/// - `require_handoff_approval` is `true`, OR
/// - `next_hop_depth > max_delegation_depth`
///
/// Returns `None` when the handoff may proceed automatically.
pub fn check_handoff_gate(
    require_handoff_approval: bool,
    next_hop_depth: u32,
    max_delegation_depth: u32,
) -> Option<String> {
    let exceeds_depth = next_hop_depth > max_delegation_depth;
    match (require_handoff_approval, exceeds_depth) {
        (true, true) => Some(format!(
            "Channel requires manual handoff approval and delegation hop {next_hop_depth} exceeds max depth ({max_delegation_depth})."
        )),
        (false, true) => Some(format!(
            "Delegation hop {next_hop_depth} exceeds max delegation depth ({max_delegation_depth}); user confirmation required to continue."
        )),
        (true, false) => Some(
            "Channel requires user approval before agent-to-agent handoff.".to_string(),
        ),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AgentStatus, AgentToolConfig, BackendKind};

    fn make_agent(id: &str, name: &str, backend: BackendKind) -> Agent {
        Agent {
            id: id.to_string(),
            name: name.to_string(),
            avatar: "🤖".to_string(),
            role_prompt: String::new(),
            backend,
            model: String::new(),
            workspace_path: "/tmp/ws".to_string(),
            memory_file_path: format!("/tmp/ws/{}", backend.native_memory_filename()),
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
    fn test_extract_mentions_ignores_code_blocks_inline_code_and_emails() {
        let text = r#"
Hey @Coder, please review this and loop in @"Code Reviewer" (cc @qa_bot).
Email alice.smith+dev@example.com or support@company.org should be ignored.
Inline code `@Ghost` and ``@DoubleGhost`` must be ignored.
```rust
// @CodeBlockAgent and @"Quoted Code Agent" must be ignored
let email = "dev@test.io";
```
~~~bash
echo @TildeAgent
~~~
After fence: @Deployer! And Thai @นักพัฒนา works too.
"#;

        let mentions = extract_mentions(text);
        assert_eq!(
            mentions,
            vec!["Coder", "Code Reviewer", "qa_bot", "Deployer", "นักพัฒนา"]
        );
    }

    #[test]
    fn test_resolve_mentioned_agents_slugs_dedup_and_no_self_mention() {
        let a_coder = make_agent("a1", "Coder", BackendKind::ClaudeCode);
        let a_reviewer = make_agent("a2", "Code Reviewer", BackendKind::Agy);
        let a_qa = make_agent("a3", "QA Bot", BackendKind::ClaudeCode);
        let agents = vec![a_coder.clone(), a_reviewer.clone(), a_qa.clone()];

        // Matches case-insensitively by exact name, hyphen slug, underscore slug;
        // deduplicates preserving first-mention order; strips self-mention (a1).
        let text = "Self @coder then @code-reviewer, @qa_bot, @\"CODE REVIEWER\", and @unknown";
        let resolved = resolve_mentioned_agents(text, &agents, Some("a1"));

        let ids: Vec<&str> = resolved.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["a2", "a3"]);

        // When sender is User (None), @coder IS included
        let from_user = resolve_mentioned_agents("@coder please check @code_reviewer", &agents, None);
        let user_ids: Vec<&str> = from_user.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(user_ids, vec!["a1", "a2"]);
    }

    #[test]
    fn test_format_delta_context_keeps_newest_within_budget() {
        let a = make_agent("a1", "agy-impl-2", BackendKind::Agy);
        let msg = |n: usize, content: String| Message {
            id: format!("m{n}"),
            thread_id: "t1".to_string(),
            role: MessageRole::User,
            content,
            thinking: None,
            agent_id: None,
            agent_name: None,
            backend: None,
            attachments: vec![],
            tool_calls: vec![],
            usage: None,
            is_error: false,
            created_at: "2026-12-08T01:00:00Z".to_string(),
        };
        let mut delta: Vec<Message> =
            (0..40).map(|n| msg(n, format!("old {n} {}", "x".repeat(3_000)))).collect();
        delta.push(msg(99, format!("NEWEST: start T-007 {}", "y".repeat(20_000))));
        let out = format_delta_context("mech", &delta, &a, &[a.clone()]);
        assert!(out.contains("NEWEST: start T-007"));
        assert!(out.contains("message truncated"));
        assert!(out.contains("older messages"));
        assert!(!out.contains("old 0 "));
        assert!(out.chars().count() < 26_000, "len {}", out.chars().count());
    }

    #[test]
    fn test_format_delta_context_strips_unrelated_peer_noise_and_preserves_trailing_handoff() {
        let lead = make_agent("lead", "Mech Lead", BackendKind::Agy);
        let impl2 = make_agent("impl2", "agy-impl-2", BackendKind::Agy);
        let modeler = make_agent("mod", "agy-modeler", BackendKind::Agy);
        let art_rev = make_agent("art", "agy-art-reviewer", BackendKind::Agy);
        let roster = vec![lead.clone(), impl2.clone(), modeler.clone(), art_rev.clone()];

        let peer_msg = |id: &str, aid: &str, name: &str, content: String| Message {
            id: id.to_string(),
            thread_id: "t1".to_string(),
            role: MessageRole::Assistant,
            content,
            thinking: None,
            agent_id: Some(aid.to_string()),
            agent_name: Some(name.to_string()),
            backend: Some(BackendKind::Agy),
            attachments: vec![],
            tool_calls: vec![],
            usage: None,
            is_error: false,
            created_at: "2026-12-15T09:00:00Z".to_string(),
        };

        // Lead assigns T-011 at the END of a long 12,000-char message, followed by three 15,000-char
        // unrelated 3D modeling messages between modeler and art-reviewer, plus impl2's own echo.
        let delta = vec![
            peer_msg(
                "m1",
                "lead",
                "Mech Lead",
                format!("Wave 2 status header\n{}\n@agy-impl-2 Start T-011 on branch task/T-011-sim", "z".repeat(12_000)),
            ),
            peer_msg("m2", "mod", "agy-modeler", format!("Blender mesh slot 5 {} @agy-art-reviewer review PR #19", "b".repeat(15_000))),
            peer_msg("m3", "art", "agy-art-reviewer", format!("Reviewed PR #19 {} @agy-modeler start slot 6", "r".repeat(15_000))),
            peer_msg("m4", "impl2", "agy-impl-2", "My own old mirrored reply that must not echo".to_string()),
        ];

        let for_specialist = format_delta_context("Mech Game", &delta, &impl2, &roster);
        assert!(for_specialist.contains("@agy-impl-2 Start T-011 on branch task/T-011-sim"), "trailing handoff must survive head+tail truncation");
        assert!(for_specialist.contains("Wave 2 status header"));
        assert!(!for_specialist.contains("Blender mesh slot 5"), "unrelated 3D chatter must be omitted for specialist");
        assert!(!for_specialist.contains("My own old mirrored reply"), "self-echo must be omitted");
        assert!(for_specialist.contains("2 unrelated peer messages omitted"));
        assert!(for_specialist.chars().count() < 8_000, "specialist prompt must stay tiny: {}", for_specialist.chars().count());

        // Channel lead gets compact 1-line summaries of peer-to-peer progress without 15k essays.
        let for_lead = format_delta_context("Mech Game", &delta, &lead, &roster);
        assert!(for_lead.contains("(peer activity summary)]: Blender mesh slot 5"));
        assert!(for_lead.chars().count() < 2_500, "lead digest must stay compact: {}", for_lead.chars().count());

        // Only self-messages or system messages -> not actionable (prevents ghost turns).
        let only_self = vec![peer_msg("m4", "impl2", "agy-impl-2", "ack".to_string())];
        assert!(!has_actionable_delta(&only_self, &impl2));
        assert!(has_actionable_delta(&delta, &impl2));
    }

    #[test]
    fn test_format_delta_context_labels_speakers_backends_and_peers() {
        let a_coder = make_agent("a1", "Coder", BackendKind::ClaudeCode);
        let a_reviewer = make_agent("a2", "Code Reviewer", BackendKind::Agy);
        let agents = vec![a_coder.clone(), a_reviewer.clone()];

        let delta = vec![
            Message {
                id: "m1".to_string(),
                thread_id: "t1".to_string(),
                role: MessageRole::User,
                content: "Build the ACP parser.".to_string(),
                thinking: None,
                agent_id: None,
                agent_name: None,
                backend: None,
                attachments: vec![],
                tool_calls: vec![],
                usage: None,
                is_error: false,
                created_at: "2026-12-08T01:00:00Z".to_string(),
            },
            Message {
                id: "m2".to_string(),
                thread_id: "t1".to_string(),
                role: MessageRole::Assistant,
                content: "Done! @\"Code Reviewer\" please audit.".to_string(),
                thinking: None,
                agent_id: Some("a1".to_string()),
                agent_name: Some("Coder".to_string()),
                backend: Some(BackendKind::ClaudeCode),
                attachments: vec![],
                tool_calls: vec![],
                usage: None,
                is_error: false,
                created_at: "2026-12-08T01:01:00Z".to_string(),
            },
        ];

        let formatted = format_delta_context("engineering", &delta, &a_reviewer, &agents);
        assert!(formatted.contains("#engineering"));
        assert!(formatted.contains("You are Code Reviewer (backend: agy)"));
        assert!(formatted.contains("@Coder (claude_code)"));
        assert!(!formatted.contains("delegate to via @mention: @\"Code Reviewer\""));
        assert!(formatted.contains("[User]: Build the ACP parser."));
        assert!(formatted.contains("[Coder [claude_code]]: Done! @\"Code Reviewer\" please audit."));
    }

    #[test]
    fn test_check_handoff_gate_rules() {
        // Automatic when manual approval is OFF and within max depth
        assert!(check_handoff_gate(false, 1, 3).is_none());
        assert!(check_handoff_gate(false, 3, 3).is_none());

        // Pauses when hop exceeds max depth
        let depth_reason = check_handoff_gate(false, 4, 3).expect("should pause on hop > max");
        assert!(depth_reason.contains("4"));
        assert!(depth_reason.contains("3"));

        // Pauses when channel requires manual handoff approval
        let manual_reason = check_handoff_gate(true, 1, 3).expect("should pause on manual approval");
        assert!(manual_reason.to_lowercase().contains("approval"));

        // Pauses with combined message when both trigger
        let both = check_handoff_gate(true, 5, 3).expect("should pause on both");
        assert!(both.contains("5"));
        assert!(both.to_lowercase().contains("approval"));
    }
}
