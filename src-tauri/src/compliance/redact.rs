//! Masks secrets before they are persisted in the Activity Log or exported as JSON.
//!
//! Tool inputs (shell commands, MCP arguments) are logged for auditability. Agents working with
//! GitHub, Roblox Open Cloud, or API keys may put tokens on a command line, so every string in
//! the summary and the JSON detail is passed through these patterns first.

use regex::Regex;
use serde_json::Value as JsonValue;
use std::sync::OnceLock;

const MASK: &str = "[REDACTED]";

fn patterns() -> &'static [Regex] {
    static RE: OnceLock<Vec<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        [
            // GitHub tokens
            r"\bgh[pousr]_[A-Za-z0-9]{20,}\b",
            r"\bgithub_pat_[A-Za-z0-9_]{20,}\b",
            // Anthropic / OpenAI style keys
            r"\bsk-(?:ant-)?[A-Za-z0-9_\-]{16,}",
            // Google API keys
            r"\bAIza[0-9A-Za-z_\-]{30,}",
            // Roblox .ROBLOSECURITY cookie
            r"_\|WARNING:-DO-NOT-SHARE-THIS[^\s'\x22]*",
            // JWT-like bearer tokens
            r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("valid redaction regex"))
        .collect()
    })
}

fn kv_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)((?:x-api-key|authorization|api[_-]?key|access[_-]?token|auth[_-]?token|secret|password|passwd|roblosecurity)["']?\s*[:=]\s*["']?(?:bearer\s+)?|\bbearer\s+)([^\s"',;]{8,})"#,
        )
        .expect("valid redaction regex")
    })
}

/// Returns `text` with known secret shapes replaced by `[REDACTED]`.
pub fn redact_secrets(text: &str) -> String {
    let mut out = text.to_string();
    for re in patterns() {
        if re.is_match(&out) {
            out = re.replace_all(&out, MASK).into_owned();
        }
    }
    if kv_pattern().is_match(&out) {
        out = kv_pattern()
            .replace_all(&out, |c: &regex::Captures| format!("{}{}", &c[1], MASK))
            .into_owned();
    }
    out
}

/// Recursively redacts every string in a JSON value (keys named like secrets are masked whole).
pub fn redact_json(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::String(s) => JsonValue::String(redact_secrets(s)),
        JsonValue::Array(items) => JsonValue::Array(items.iter().map(redact_json).collect()),
        JsonValue::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(k, v)| {
                    let lk = k.to_ascii_lowercase();
                    let secret_key = [
                        "token",
                        "secret",
                        "password",
                        "api_key",
                        "apikey",
                        "authorization",
                    ]
                    .iter()
                    .any(|s| lk.contains(s))
                        && !lk.contains("tokens"); // keep usage counters like input_tokens
                    if secret_key && v.is_string() {
                        (k.clone(), JsonValue::String(MASK.to_string()))
                    } else {
                        (k.clone(), redact_json(v))
                    }
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_common_tokens_in_commands() {
        let cmd = "GH_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123 gh pr create && curl -H 'x-api-key: ABCDEFGHIJKLMNOP' https://apis.roblox.com";
        let r = redact_secrets(cmd);
        assert!(!r.contains("ghp_abcdefghijklmnopqrstuvwxyz0123"), "{r}");
        assert!(!r.contains("ABCDEFGHIJKLMNOP"), "{r}");
        assert!(r.contains("gh pr create"));
        assert!(redact_secrets("key sk-ant-api03-AAAAAAAAAAAAAAAAAAAA").contains(MASK));
        assert!(redact_secrets("AIzaSyA1234567890abcdefghijklmnopqrstu").contains(MASK));
        assert_eq!(
            redact_secrets("git commit -m \"T-002: spike\""),
            "git commit -m \"T-002: spike\""
        );
        assert_eq!(
            redact_secrets("keep secret handling simple"),
            "keep secret handling simple"
        );
        assert!(redact_secrets("Authorization: Bearer abcdefghijklmnop").contains(MASK));
    }

    #[test]
    fn masks_json_detail_but_keeps_token_counters() {
        let v = json!({
            "input": { "command": "export GITHUB_TOKEN=github_pat_11AAAAAAAAAAAAAAAAAAAAAA_bbbbbbbbbb", "apiKey": "plain-secret" },
            "input_tokens": 1200,
            "note": "rojo build -o build.rbxl"
        });
        let r = redact_json(&v);
        let s = r.to_string();
        assert!(!s.contains("github_pat_11"), "{s}");
        assert!(!s.contains("plain-secret"), "{s}");
        assert_eq!(r["input_tokens"], 1200);
        assert_eq!(r["note"], "rojo build -o build.rbxl");
    }
}
