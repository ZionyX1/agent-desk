//! OS Keychain / Credential Manager secret storage for optional API keys.
//!
//! Security & compliance invariants:
//! - API keys are NEVER stored in plaintext SQLite or workspace files.
//! - Raw API keys are NEVER returned in [`ApiKeyStatus`] or IPC payloads.
//! - Uses native OS secret storage without adding third-party crates:
//!   - macOS: `security` CLI (`security -i` stdin so secrets never appear in `ps` args)
//!   - Windows: PowerShell DPAPI (`CurrentUser` encrypted blob in `%LOCALAPPDATA%\AgentDesk\keychain`)
//!   - Linux: `secret-tool` (Freedesktop Secret Service, piping secret via stdin)

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::backends::format_exit_code;
use crate::models::{ApiKeyProvider, ApiKeyStatus};

pub const KEYCHAIN_SERVICE: &str = "com.agentdesk.app.apikeys";
const KEYCHAIN_OP_TIMEOUT: Duration = Duration::from_secs(15);

pub fn account_for_provider(provider: ApiKeyProvider) -> &'static str {
    match provider {
        ApiKeyProvider::Anthropic => "anthropic_api_key",
        ApiKeyProvider::GoogleAiStudio => "google_ai_studio_api_key",
    }
}

/// Abstract secret storage backend (implemented by [`OsSecretStore`] and [`MemorySecretStore`]).
pub trait SecretStore: Send + Sync {
    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, String>;
    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), String>;
    fn delete_secret(&self, service: &str, account: &str) -> Result<(), String>;
}

/// In-memory secret store for deterministic unit tests.
#[derive(Default)]
pub struct MemorySecretStore {
    entries: RwLock<HashMap<(String, String), String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemorySecretStore {
    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, String> {
        let map = self
            .entries
            .read()
            .map_err(|_| "Secret store lock poisoned".to_string())?;
        Ok(map.get(&(service.to_string(), account.to_string())).cloned())
    }

    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        let mut map = self
            .entries
            .write()
            .map_err(|_| "Secret store lock poisoned".to_string())?;
        map.insert((service.to_string(), account.to_string()), secret.to_string());
        Ok(())
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<(), String> {
        let mut map = self
            .entries
            .write()
            .map_err(|_| "Secret store lock poisoned".to_string())?;
        map.remove(&(service.to_string(), account.to_string()));
        Ok(())
    }
}

/// Native OS Keychain / Credential Manager store.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsSecretStore;

impl OsSecretStore {
    pub fn new() -> Self {
        Self
    }
}

impl SecretStore for OsSecretStore {
    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, String> {
        os_get_secret(service, account)
    }

    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        os_set_secret(service, account, secret)
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<(), String> {
        os_delete_secret(service, account)
    }
}

// ============================================================================
// High-Level Provider API Key Helpers (NEVER leak raw keys in status structs)
// ============================================================================

/// Returns non-sensitive configuration statuses for all supported API key providers.
pub fn list_api_key_statuses(store: &dyn SecretStore) -> Vec<ApiKeyStatus> {
    [ApiKeyProvider::Anthropic, ApiKeyProvider::GoogleAiStudio]
        .into_iter()
        .map(|provider| {
            let configured = store
                .get_secret(KEYCHAIN_SERVICE, account_for_provider(provider))
                .ok()
                .flatten()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            ApiKeyStatus {
                provider,
                configured,
                label: provider.display_label().to_string(),
            }
        })
        .collect()
}

/// Validates and stores an API key in the OS Keychain, returning non-sensitive status.
pub fn set_api_key(
    store: &dyn SecretStore,
    provider: ApiKeyProvider,
    api_key: &str,
) -> Result<ApiKeyStatus, String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("API key cannot be empty".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("API key must not contain whitespace or control characters".to_string());
    }

    store.set_secret(KEYCHAIN_SERVICE, account_for_provider(provider), trimmed)?;
    Ok(ApiKeyStatus {
        provider,
        configured: true,
        label: provider.display_label().to_string(),
    })
}

/// Deletes an API key from the OS Keychain, returning updated non-sensitive status.
pub fn delete_api_key(
    store: &dyn SecretStore,
    provider: ApiKeyProvider,
) -> Result<ApiKeyStatus, String> {
    store.delete_secret(KEYCHAIN_SERVICE, account_for_provider(provider))?;
    Ok(ApiKeyStatus {
        provider,
        configured: false,
        label: provider.display_label().to_string(),
    })
}

/// Retrieves the stored API key for backend request execution (never expose to IPC).
pub fn get_api_key(
    store: &dyn SecretStore,
    provider: ApiKeyProvider,
) -> Result<Option<String>, String> {
    Ok(store
        .get_secret(KEYCHAIN_SERVICE, account_for_provider(provider))?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty()))
}

/// Async non-blocking wrapper around [`list_api_key_statuses`] that runs OS Keychain
/// subprocesses on Tokio's blocking pool with a bounded timeout.
pub async fn list_api_key_statuses_async(
    store: Arc<dyn SecretStore>,
) -> Result<Vec<ApiKeyStatus>, String> {
    tokio::time::timeout(
        KEYCHAIN_OP_TIMEOUT,
        tokio::task::spawn_blocking(move || list_api_key_statuses(store.as_ref())),
    )
    .await
    .map_err(|_| {
        "Timed out reading API key statuses from OS Keychain (check if a Keychain unlock prompt is waiting)."
            .to_string()
    })?
    .map_err(|e| format!("OS Keychain lookup task failed: {}", e))
}

/// Async non-blocking wrapper around [`get_api_key`] that runs OS Keychain
/// subprocesses on Tokio's blocking pool with a bounded timeout.
pub async fn get_api_key_async(
    store: Arc<dyn SecretStore>,
    provider: ApiKeyProvider,
) -> Result<Option<String>, String> {
    tokio::time::timeout(
        KEYCHAIN_OP_TIMEOUT,
        tokio::task::spawn_blocking(move || get_api_key(store.as_ref(), provider)),
    )
    .await
    .map_err(|_| {
        format!(
            "Timed out reading {} key from OS Keychain (check if a Keychain unlock prompt is waiting).",
            provider.display_label()
        )
    })?
    .map_err(|e| format!("OS Keychain lookup task failed: {}", e))?
}

/// Interprets Linux `secret-tool lookup` exit status and output cleanly.
/// Exit 1 with empty stderr indicates item not found (`Ok(None)`); any stderr or other
/// non-zero exit status is propagated as an explicit error.
pub fn interpret_secret_tool_lookup_output(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<Option<String>, String> {
    if exit_code == Some(0) {
        let val = stdout.trim().to_string();
        return Ok(if val.is_empty() { None } else { Some(val) });
    }
    let err = stderr.trim();
    if exit_code == Some(1) && err.is_empty() {
        return Ok(None);
    }
    if err.is_empty() {
        Err(format!(
            "Linux secret-tool lookup failed ({})",
            format_exit_code(exit_code)
        ))
    } else {
        Err(format!(
            "Linux secret-tool lookup failed ({}): {}",
            format_exit_code(exit_code),
            err
        ))
    }
}

/// Interprets Linux `secret-tool clear` exit status and stderr cleanly.
pub fn interpret_secret_tool_clear_output(
    exit_code: Option<i32>,
    stderr: &str,
) -> Result<(), String> {
    if exit_code == Some(0) {
        return Ok(());
    }
    let err = stderr.trim();
    if exit_code == Some(1) && err.is_empty() {
        return Ok(());
    }
    if err.is_empty() {
        Err(format!(
            "Linux secret-tool clear failed ({})",
            format_exit_code(exit_code)
        ))
    } else {
        Err(format!(
            "Linux secret-tool clear failed ({}): {}",
            format_exit_code(exit_code),
            err
        ))
    }
}

// ============================================================================
// Platform Keychain Implementations
// ============================================================================

#[cfg(target_os = "macos")]
fn os_get_secret(service: &str, account: &str) -> Result<Option<String>, String> {
    use std::process::{Command, Stdio};

    let output = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", service, "-a", account, "-w"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to invoke macOS security CLI: {}", e))?;

    if output.status.success() {
        let val = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Ok(if val.is_empty() { None } else { Some(val) });
    }
    // Exit 44 = errSecItemNotFound
    if output.status.code() == Some(44) {
        return Ok(None);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.to_lowercase().contains("could not be found") {
        return Ok(None);
    }
    Err(format!("macOS Keychain lookup failed: {}", stderr))
}

#[cfg(target_os = "macos")]
fn os_set_secret(service: &str, account: &str, secret: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    // Pipe command via `security -i` stdin so the secret NEVER appears in `ps` argv!
    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to invoke macOS security CLI: {}", e))?;

    if let Some(mut stdin) = child.stdin.take() {
        let escape = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let cmd_line = format!(
            "add-generic-password -U -s \"{}\" -a \"{}\" -w \"{}\"\n",
            escape(service),
            escape(account),
            escape(secret)
        );
        stdin
            .write_all(cmd_line.as_bytes())
            .map_err(|e| format!("Failed to write Keychain command: {}", e))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for macOS security CLI: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("macOS Keychain store failed: {}", stderr));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn os_delete_secret(service: &str, account: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};

    let output = Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-s", service, "-a", account])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to invoke macOS security CLI: {}", e))?;

    if output.status.success() || output.status.code() == Some(44) {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.to_lowercase().contains("could not be found") {
        return Ok(());
    }
    Err(format!("macOS Keychain delete failed: {}", stderr))
}

#[cfg(target_os = "windows")]
fn windows_dpapi_blob_path(service: &str, account: &str) -> Result<std::path::PathBuf, String> {
    let base = dirs::data_local_dir()
        .ok_or_else(|| "Could not locate Windows LOCALAPPDATA directory".to_string())?;
    let safe_name = format!(
        "{}_{}.dpapi",
        service.replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
        account.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
    );
    Ok(base.join("AgentDesk").join("keychain").join(safe_name))
}

#[cfg(target_os = "windows")]
fn os_get_secret(service: &str, account: &str) -> Result<Option<String>, String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let path = windows_dpapi_blob_path(service, account)?;
    if !path.exists() {
        return Ok(None);
    }

    let script = format!(
        "$enc = Get-Content -Raw -Path '{}'; if (-not $enc) {{ exit 0 }}; \
         $sec = ConvertTo-SecureString $enc.Trim(); \
         $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec); \
         try {{ [System.Runtime.InteropServices.Marshal]::PtrToStringAuto($bstr) }} \
         finally {{ [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr) }}",
        path.to_string_lossy().replace('\'', "''")
    );

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to read Windows DPAPI secret: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("Windows DPAPI decrypt failed: {}", stderr));
    }
    let val = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(if val.is_empty() { None } else { Some(val) })
}

#[cfg(target_os = "windows")]
fn os_set_secret(service: &str, account: &str, secret: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let path = windows_dpapi_blob_path(service, account)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create keychain directory: {}", e))?;
    }

    // Read secret from stdin so it never appears in process command line arguments.
    let script = format!(
        "$raw = [Console]::In.ReadToEnd().Trim(); \
         $sec = ConvertTo-SecureString $raw -AsPlainText -Force; \
         $enc = ConvertFrom-SecureString $sec; \
         Set-Content -NoNewline -Path '{}' -Value $enc",
        path.to_string_lossy().replace('\'', "''")
    );

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to invoke PowerShell DPAPI: {}", e))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(secret.as_bytes())
            .map_err(|e| format!("Failed to write secret to DPAPI stdin: {}", e))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for PowerShell DPAPI: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("Windows DPAPI encrypt failed: {}", stderr));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn os_delete_secret(service: &str, account: &str) -> Result<(), String> {
    let path = windows_dpapi_blob_path(service, account)?;
    if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| format!("Failed to remove DPAPI keychain file: {}", e))?;
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn os_get_secret(service: &str, account: &str) -> Result<Option<String>, String> {
    use std::process::{Command, Stdio};

    let output = Command::new("secret-tool")
        .args(["lookup", "service", service, "account", account])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to invoke Linux secret-tool: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    interpret_secret_tool_lookup_output(output.status.code(), &stdout, &stderr)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn os_set_secret(service: &str, account: &str, secret: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new("secret-tool")
        .args([
            "store",
            "--label=AgentDesk API Key",
            "service",
            service,
            "account",
            account,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to invoke Linux secret-tool: {}", e))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(secret.as_bytes())
            .map_err(|e| format!("Failed to write secret to secret-tool: {}", e))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for secret-tool: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("Linux secret-tool store failed: {}", stderr));
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn os_delete_secret(service: &str, account: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};

    let output = Command::new("secret-tool")
        .args(["clear", "service", service, "account", account])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to invoke Linux secret-tool: {}", e))?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    interpret_secret_tool_clear_output(output.status.code(), &stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_secret_store_lifecycle_and_never_leaks_raw_key() {
        let store = MemorySecretStore::new();

        let initial = list_api_key_statuses(&store);
        assert_eq!(initial.len(), 2);
        assert!(initial.iter().all(|s| !s.configured));

        let secret = "sk-ant-test-super-secret-value-12345";
        let st = set_api_key(&store, ApiKeyProvider::Anthropic, secret).unwrap();
        assert!(st.configured);
        assert_eq!(st.provider, ApiKeyProvider::Anthropic);

        // Status JSON must NEVER contain the raw secret
        let serialized = serde_json::to_string(&st).unwrap();
        assert!(!serialized.contains(secret));

        let stored = get_api_key(&store, ApiKeyProvider::Anthropic).unwrap();
        assert_eq!(stored.as_deref(), Some(secret));

        let after_del = delete_api_key(&store, ApiKeyProvider::Anthropic).unwrap();
        assert!(!after_del.configured);
        assert_eq!(
            get_api_key(&store, ApiKeyProvider::Anthropic).unwrap(),
            None
        );
    }

    #[test]
    fn set_api_key_rejects_empty_or_multiline_secrets() {
        let store = MemorySecretStore::new();
        assert!(set_api_key(&store, ApiKeyProvider::Anthropic, "   ").is_err());
        assert!(set_api_key(&store, ApiKeyProvider::GoogleAiStudio, "key\nwith-newline").is_err());
        assert!(set_api_key(&store, ApiKeyProvider::GoogleAiStudio, "key with space").is_err());
    }

    #[test]
    fn secret_tool_output_helpers_distinguish_not_found_from_errors() {
        // Exit 0 with secret -> Ok(Some)
        assert_eq!(
            interpret_secret_tool_lookup_output(Some(0), "sk-test\n", "").unwrap(),
            Some("sk-test".to_string())
        );
        // Exit 1 with empty stderr -> not found -> Ok(None)
        assert_eq!(
            interpret_secret_tool_lookup_output(Some(1), "", "").unwrap(),
            None
        );
        // Exit 1 with stderr -> explicit Err
        let err = interpret_secret_tool_lookup_output(Some(1), "", "Cannot autolaunch D-Bus")
            .unwrap_err();
        assert!(err.contains("Cannot autolaunch D-Bus"));
        // Exit 2 -> explicit Err
        assert!(interpret_secret_tool_lookup_output(Some(2), "", "").is_err());
        // Clear failure with stderr -> explicit Err
        let clear_err =
            interpret_secret_tool_clear_output(Some(1), "Keyring locked").unwrap_err();
        assert!(clear_err.contains("Keyring locked"));
    }
}
