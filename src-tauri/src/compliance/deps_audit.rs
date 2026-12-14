//! Automated compliance audits for banned dependencies and forbidden provider trademarks.
//!
//! Enforces DESIGN.md §2.2 & §2.10:
//! - ZERO external messaging/notification-bot SDKs in `Cargo.toml` or `package.json`
//! - ZERO forbidden provider trademarks ("claude", "anthropic", "gemini", "google")
//!   in `tauri.conf.json` productName, identifier, or window titles.

use serde_json::Value as JsonValue;

/// Messaging and notification-bot SDK identifiers forbidden across Rust and JS manifests.
pub const BANNED_BOT_DEPENDENCIES: &[&str] = &[
    "telegram",
    "teloxide",
    "telegraf",
    "grammy",
    "node-telegram-bot-api",
    "line-bot",
    "@line/bot-sdk",
    "whatsapp",
    "whatsapp-web",
    "baileys",
    "discord",
    "serenity",
    "twilight",
    "discord.js",
    "slack",
    "@slack/bolt",
    "@slack/web-api",
    "twilio",
    "nodemailer",
    "sendgrid",
    "@sendgrid/mail",
    "mailgun",
    "postmark",
    "lettre",
    "pushover",
    "firebase-admin",
    "web-push",
    "onesignal",
    "pusher",
    "webhook-bot",
    "botbuilder",
    "matrix-sdk",
    "wechaty",
    "feishu",
    "lark-oapi",
    "dingtalk",
];

/// Provider trademarks forbidden in AgentDesk's productName, bundle identifier, and window title.
pub const FORBIDDEN_TRADEMARKS: &[&str] = &["claude", "anthropic", "gemini", "google"];

fn matches_banned_dep(dep_name: &str) -> Option<&'static str> {
    let lower = dep_name.trim().to_lowercase();
    for &banned in BANNED_BOT_DEPENDENCIES {
        if lower == banned || lower.contains(banned) {
            return Some(banned);
        }
    }
    None
}

/// Parses dependency keys from a `Cargo.toml` file and returns any banned dependency violations.
pub fn audit_cargo_toml(cargo_toml_content: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let mut in_dep_section = false;

    for raw_line in cargo_toml_content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = &line[1..line.len() - 1].trim().to_lowercase();
            in_dep_section = header == "dependencies"
                || header == "dev-dependencies"
                || header == "build-dependencies"
                || header.ends_with(".dependencies")
                || header.ends_with(".dev-dependencies")
                || header.ends_with(".build-dependencies");

            // Also handle `[dependencies.foo]` table syntax
            if let Some(sub) = header
                .strip_prefix("dependencies.")
                .or_else(|| header.strip_prefix("dev-dependencies."))
                .or_else(|| header.strip_prefix("build-dependencies."))
            {
                if let Some(banned) = matches_banned_dep(sub) {
                    violations.push(format!("Cargo.toml dependency `{sub}` matches banned SDK `{banned}`"));
                }
            }
            continue;
        }

        if in_dep_section {
            if let Some((key, _)) = line.split_once('=') {
                let dep = key.trim().trim_matches('"').trim_matches('\'');
                if let Some(banned) = matches_banned_dep(dep) {
                    violations.push(format!(
                        "Cargo.toml dependency `{dep}` matches banned SDK `{banned}`"
                    ));
                }
            }
        }
    }

    violations
}

/// Parses dependency keys from `package.json` and returns any banned dependency violations.
pub fn audit_package_json(package_json_content: &str) -> Result<Vec<String>, serde_json::Error> {
    let doc: JsonValue = serde_json::from_str(package_json_content)?;
    let mut violations = Vec::new();

    for section in [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ] {
        if let Some(obj) = doc.get(section).and_then(|v| v.as_object()) {
            for dep in obj.keys() {
                if let Some(banned) = matches_banned_dep(dep) {
                    violations.push(format!(
                        "package.json `{section}` dependency `{dep}` matches banned SDK `{banned}`"
                    ));
                }
            }
        }
    }

    Ok(violations)
}

/// Audits `tauri.conf.json` for forbidden provider trademarks in `productName`, `identifier`,
/// and window titles.
pub fn audit_tauri_conf(tauri_conf_content: &str) -> Result<Vec<String>, serde_json::Error> {
    let doc: JsonValue = serde_json::from_str(tauri_conf_content)?;
    let mut violations = Vec::new();

    let mut fields_to_check: Vec<(&str, String)> = Vec::new();
    if let Some(name) = doc.get("productName").and_then(|v| v.as_str()) {
        fields_to_check.push(("productName", name.to_string()));
    }
    if let Some(id) = doc.get("identifier").and_then(|v| v.as_str()) {
        fields_to_check.push(("identifier", id.to_string()));
    }
    if let Some(windows) = doc
        .get("app")
        .and_then(|a| a.get("windows"))
        .and_then(|w| w.as_array())
    {
        for w in windows {
            if let Some(title) = w.get("title").and_then(|t| t.as_str()) {
                fields_to_check.push(("app.windows[].title", title.to_string()));
            }
        }
    }

    for (field, val) in fields_to_check {
        let lower = val.to_lowercase();
        for &tm in FORBIDDEN_TRADEMARKS {
            if lower.contains(tm) {
                violations.push(format!(
                    "tauri.conf.json `{field}` (`{val}`) contains forbidden trademark `{tm}`"
                ));
            }
        }
    }

    Ok(violations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn manifest_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn test_real_cargo_toml_has_zero_messaging_or_bot_sdks() {
        let path = manifest_dir().join("Cargo.toml");
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let violations = audit_cargo_toml(&content);
        assert!(
            violations.is_empty(),
            "Banned messaging/bot dependencies found in Cargo.toml: {violations:#?}"
        );
    }

    #[test]
    fn test_real_package_json_has_zero_messaging_or_bot_sdks() {
        let path = manifest_dir().parent().unwrap().join("package.json");
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let violations = audit_package_json(&content).unwrap();
        assert!(
            violations.is_empty(),
            "Banned messaging/bot dependencies found in package.json: {violations:#?}"
        );
    }

    #[test]
    fn test_real_tauri_conf_has_zero_forbidden_provider_trademarks() {
        let path = manifest_dir().join("tauri.conf.json");
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let violations = audit_tauri_conf(&content).unwrap();
        assert!(
            violations.is_empty(),
            "Forbidden provider trademarks found in tauri.conf.json: {violations:#?}"
        );

        let doc: JsonValue = serde_json::from_str(&content).unwrap();
        assert_eq!(doc["productName"], "AgentDesk");
        assert_eq!(doc["identifier"], "com.agentdesk.app");
    }

    #[test]
    fn test_audit_helpers_catch_synthetic_violations() {
        let bad_cargo = r#"
[package]
name = "test"
[dependencies]
teloxide = "0.13"
serenity = "0.12"
"#;
        let v_cargo = audit_cargo_toml(bad_cargo);
        assert_eq!(v_cargo.len(), 2);

        let bad_pkg = r#"{
  "dependencies": {
    "telegraf": "^4.0.0",
    "@line/bot-sdk": "^9.0.0",
    "nodemailer": "^6.9.0",
    "twilio": "^5.0.0"
  }
}"#;
        let v_pkg = audit_package_json(bad_pkg).unwrap();
        assert_eq!(v_pkg.len(), 4);

        let bad_tauri = r#"{
  "productName": "ClaudeDesk",
  "identifier": "com.google.gemini.app",
  "app": { "windows": [{ "title": "Anthropic Studio" }] }
}"#;
        let v_tauri = audit_tauri_conf(bad_tauri).unwrap();
        assert!(v_tauri.len() >= 3);
    }
}
