//! Cross-platform native terminal launcher for official CLI login flows.
//!
//! Launches the official CLI binary (e.g. `claude` or `agy acp --login`) directly
//! inside a visible OS terminal window so authentication occurs strictly within
//! the CLI's own sign-in flow. AgentDesk never intercepts credentials or tokens.

use std::path::Path;
use std::process::Command;
#[cfg(target_os = "macos")]
use std::process::Stdio;
#[cfg(target_os = "macos")]
use std::time::Duration;

use crate::backends::format_exit_code;
use crate::models::BackendKind;

#[cfg(target_os = "macos")]
const OSASCRIPT_TIMEOUT: Duration = Duration::from_secs(8);

/// Describes a native OS terminal command that can be executed (and unit-tested
/// without spawning an interactive GUI window).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLaunchPlan {
    pub program: String,
    pub args: Vec<String>,
}

/// Returns the official interactive login command `(binary, args)` for a backend.
pub fn login_command_for_backend(
    backend: BackendKind,
    binary_override: Option<&Path>,
) -> Result<(String, Vec<String>), String> {
    let override_str = binary_override.map(|p| p.to_string_lossy().to_string());
    match backend {
        BackendKind::ClaudeCode => {
            let bin = override_str.unwrap_or_else(|| "claude".to_string());
            Ok((bin, Vec::new()))
        }
        BackendKind::Agy => {
            let bin = override_str.unwrap_or_else(|| "agy".to_string());
            Ok((bin, vec!["acp".to_string(), "--login".to_string()]))
        }
        BackendKind::GeminiCli => {
            let bin = override_str.unwrap_or_else(|| "gemini".to_string());
            Ok((bin, Vec::new()))
        }
        BackendKind::ApiKey => Err(
            "API-key backend does not use CLI terminal login; configure your API key in Settings."
                .to_string(),
        ),
    }
}

/// Quotes a single token for a POSIX shell (`sh`/`zsh`/`bash`) using single quotes.
pub fn posix_shell_quote(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    let safe = arg.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':' | '=' | '@' | '+')
    });
    if safe {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// Builds a POSIX command line string from a binary and argument list.
pub fn format_posix_command(program: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(posix_shell_quote(program));
    for arg in args {
        parts.push(posix_shell_quote(arg));
    }
    parts.join(" ")
}

/// Escapes a string literal for embedding inside double-quoted AppleScript.
pub fn escape_applescript_string(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// Builds the macOS `osascript` plan to open `Terminal.app` running the target command.
pub fn build_macos_launch_plan(program: &str, args: &[String]) -> TerminalLaunchPlan {
    let shell_cmd = format_posix_command(program, args);
    let escaped = escape_applescript_string(&shell_cmd);
    let script = format!(
        "tell application \"Terminal\"\nactivate\ndo script \"{}\"\nend tell",
        escaped
    );
    TerminalLaunchPlan {
        program: "osascript".to_string(),
        args: vec!["-e".to_string(), script],
    }
}

/// Quotes a token for PowerShell (`& 'path' 'arg'`).
pub fn powershell_single_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "''"))
}

/// Builds candidate Windows terminal launch plans in preference order:
/// Windows Terminal (`wt.exe`), PowerShell (`powershell.exe`), then `cmd.exe`.
pub fn build_windows_launch_plans(program: &str, args: &[String]) -> Vec<TerminalLaunchPlan> {
    let mut wt_args = vec![
        "new-tab".to_string(),
        "--title".to_string(),
        "AgentDesk CLI Sign In".to_string(),
        "cmd".to_string(),
        "/K".to_string(),
        program.to_string(),
    ];
    wt_args.extend(args.iter().cloned());

    let mut ps_parts = vec!["&".to_string(), powershell_single_quote(program)];
    for arg in args {
        ps_parts.push(powershell_single_quote(arg));
    }
    let ps_command = ps_parts.join(" ");

    let mut cmd_args = vec!["/C".to_string(), "start".to_string(), "cmd".to_string(), "/K".to_string(), program.to_string()];
    cmd_args.extend(args.iter().cloned());

    vec![
        TerminalLaunchPlan {
            program: "wt.exe".to_string(),
            args: wt_args,
        },
        TerminalLaunchPlan {
            program: "powershell.exe".to_string(),
            args: vec![
                "-NoExit".to_string(),
                "-Command".to_string(),
                ps_command,
            ],
        },
        TerminalLaunchPlan {
            program: "cmd.exe".to_string(),
            args: cmd_args,
        },
    ]
}

/// Builds candidate Linux terminal emulator launch plans in preference order.
pub fn build_linux_launch_plans(program: &str, args: &[String]) -> Vec<TerminalLaunchPlan> {
    let shell_cmd = format!(
        "{}; echo; echo 'Press Enter to close...'; read _",
        format_posix_command(program, args)
    );
    let sh_exec = vec!["sh".to_string(), "-lc".to_string(), shell_cmd];

    let emulators: &[(&str, &[&str])] = &[
        ("x-terminal-emulator", &["-e"]),
        ("gnome-terminal", &["--"]),
        ("konsole", &["-e"]),
        ("xfce4-terminal", &["-e"]),
        ("alacritty", &["-e"]),
        ("kitty", &["--"]),
        ("wezterm", &["start", "--"]),
        ("xterm", &["-e"]),
    ];

    emulators
        .iter()
        .map(|(emulator, prefix)| {
            let mut plan_args: Vec<String> = prefix.iter().map(|s| (*s).to_string()).collect();
            if *emulator == "xfce4-terminal" {
                // xfce4-terminal -e expects a single command string
                plan_args.push(format_posix_command("sh", &sh_exec[1..]));
            } else {
                plan_args.extend(sh_exec.iter().cloned());
            }
            TerminalLaunchPlan {
                program: (*emulator).to_string(),
                args: plan_args,
            }
        })
        .collect()
}

/// Formats the exact manual terminal command the user can run if automated launch fails.
pub fn format_manual_login_command(program: &str, args: &[String]) -> String {
    #[cfg(target_os = "windows")]
    {
        let mut parts = vec![program.to_string()];
        parts.extend(args.iter().cloned());
        parts.join(" ")
    }
    #[cfg(not(target_os = "windows"))]
    {
        format_posix_command(program, args)
    }
}

/// Interprets macOS `osascript` output into a clear user-facing error with manual fallback.
pub fn interpret_macos_osascript_output(
    exit_code: Option<i32>,
    stderr: &str,
    manual_cmd: &str,
) -> Result<(), String> {
    if exit_code == Some(0) {
        return Ok(());
    }
    let detail = stderr.trim();
    let lower = detail.to_ascii_lowercase();
    let is_automation_denied = detail.contains("-1743")
        || lower.contains("not authorized to send apple events")
        || lower.contains("not permitted")
        || lower.contains("permission");

    if is_automation_denied {
        return Err(format!(
            "macOS denied Automation permission to control Terminal.app ({detail}). \
             Grant Terminal access in System Settings -> Privacy & Security -> Automation, \
             or open Terminal manually and run: `{manual_cmd}`"
        ));
    }

    if detail.is_empty() {
        Err(format!(
            "Failed to open Terminal.app via osascript ({}). \
             Open Terminal manually and run: `{manual_cmd}`",
            format_exit_code(exit_code)
        ))
    } else {
        Err(format!(
            "Failed to open Terminal.app via osascript ({}): {detail}. \
             Open Terminal manually and run: `{manual_cmd}`",
            format_exit_code(exit_code)
        ))
    }
}

/// Launches the official CLI login command in a visible native OS terminal.
pub fn open_login_terminal_for_backend(
    backend: BackendKind,
    binary_override: Option<&Path>,
) -> Result<(), String> {
    let (program, args) = login_command_for_backend(backend, binary_override)?;
    launch_in_native_terminal(&program, &args)
}

/// Async wrapper around [`open_login_terminal_for_backend`] that runs on a blocking thread
/// so waiting on macOS `osascript` never stalls Tokio worker threads.
pub async fn open_login_terminal_for_backend_async(
    backend: BackendKind,
    binary_override: Option<&Path>,
) -> Result<(), String> {
    let override_owned = binary_override.map(|p| p.to_path_buf());
    tokio::task::spawn_blocking(move || {
        open_login_terminal_for_backend(backend, override_owned.as_deref())
    })
    .await
    .map_err(|e| format!("Failed to join login terminal launcher task: {}", e))?
}

/// Spawns a visible native OS terminal running `program` with `args`.
pub fn launch_in_native_terminal(program: &str, args: &[String]) -> Result<(), String> {
    let manual_cmd = format_manual_login_command(program, args);

    #[cfg(target_os = "macos")]
    {
        let plan = build_macos_launch_plan(program, args);
        let mut child = Command::new(&plan.program)
            .args(&plan.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                format!(
                    "Failed to open Terminal.app via osascript: {}. Open Terminal manually and run: `{}`",
                    e, manual_cmd
                )
            })?;

        let deadline = std::time::Instant::now() + OSASCRIPT_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    let output = child.wait_with_output().map_err(|e| {
                        format!(
                            "Failed reading osascript output: {}. Open Terminal manually and run: `{}`",
                            e, manual_cmd
                        )
                    })?;
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    return interpret_macos_osascript_output(
                        output.status.code(),
                        &stderr,
                        &manual_cmd,
                    );
                }
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!(
                            "Timed out waiting for Terminal.app to open (check macOS Automation permission prompts), or open Terminal manually and run: `{}`",
                            manual_cmd
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => {
                    return Err(format!(
                        "Failed waiting for osascript: {}. Open Terminal manually and run: `{}`",
                        e, manual_cmd
                    ));
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let plans = build_windows_launch_plans(program, args);
        let mut last_err = String::new();
        for plan in plans {
            match Command::new(&plan.program).args(&plan.args).spawn() {
                Ok(_) => return Ok(()),
                Err(e) => {
                    last_err = format!("{}: {}", plan.program, e);
                }
            }
        }
        Err(format!(
            "Could not launch a Windows terminal (tried wt, powershell, cmd): {}. Open a terminal manually and run: `{}`",
            last_err, manual_cmd
        ))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let plans = build_linux_launch_plans(program, args);
        let mut last_err = String::new();
        for plan in plans {
            match Command::new(&plan.program).args(&plan.args).spawn() {
                Ok(_) => return Ok(()),
                Err(e) => {
                    last_err = format!("{}: {}", plan.program, e);
                }
            }
        }
        Err(format!(
            "Could not find a supported Linux terminal emulator (last error: {}). Open a terminal manually and run: `{}`",
            last_err, manual_cmd
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn login_command_matches_backend_spec() {
        let (bin, args) = login_command_for_backend(BackendKind::ClaudeCode, None).unwrap();
        assert_eq!(bin, "claude");
        assert!(args.is_empty());

        let custom = PathBuf::from("/Users/test/.local/bin/claude");
        let (bin, args) =
            login_command_for_backend(BackendKind::ClaudeCode, Some(custom.as_path())).unwrap();
        assert_eq!(bin, "/Users/test/.local/bin/claude");
        assert!(args.is_empty());

        let (bin, args) = login_command_for_backend(BackendKind::Agy, None).unwrap();
        assert_eq!(bin, "agy");
        assert_eq!(args, vec!["acp", "--login"]);

        assert!(login_command_for_backend(BackendKind::ApiKey, None).is_err());
    }

    #[test]
    fn macos_plan_escapes_paths_with_spaces_and_quotes() {
        let plan = build_macos_launch_plan(
            "/Users/my user/bin/claude",
            &["--flag".to_string(), "val\"quote".to_string()],
        );
        assert_eq!(plan.program, "osascript");
        assert_eq!(plan.args[0], "-e");
        assert!(plan.args[1].contains("tell application \"Terminal\""));
        assert!(plan.args[1].contains("'/Users/my user/bin/claude'"));
        assert!(plan.args[1].contains("\\\""));
    }

    #[test]
    fn windows_plans_include_wt_powershell_and_cmd() {
        let plans = build_windows_launch_plans("agy", &["acp".to_string(), "--login".to_string()]);
        let names: Vec<&str> = plans.iter().map(|p| p.program.as_str()).collect();
        assert_eq!(names, vec!["wt.exe", "powershell.exe", "cmd.exe"]);
        assert!(plans[0].args.contains(&"--login".to_string()));
        assert!(plans[1].args.iter().any(|a| a.contains("'agy' 'acp' '--login'")));
    }

    #[test]
    fn linux_plans_cover_common_emulators() {
        let plans = build_linux_launch_plans("claude", &[]);
        assert!(plans.iter().any(|p| p.program == "gnome-terminal"));
        assert!(plans.iter().any(|p| p.program == "konsole"));
        assert!(plans.iter().any(|p| p.program == "xterm"));
    }

    #[test]
    fn macos_osascript_error_includes_automation_hint_and_manual_fallback() {
        assert!(interpret_macos_osascript_output(Some(0), "", "agy acp --login").is_ok());

        let denied = interpret_macos_osascript_output(
            Some(1),
            "execution error: Not authorized to send Apple events to Terminal. (-1743)",
            "agy acp --login",
        )
        .unwrap_err();
        assert!(denied.contains("Automation"));
        assert!(denied.contains("agy acp --login"));

        let generic =
            interpret_macos_osascript_output(Some(1), "Terminal failed to launch", "claude")
                .unwrap_err();
        assert!(generic.contains("Terminal failed to launch"));
        assert!(generic.contains("claude"));
        assert!(!generic.contains("Some(1)"));
    }
}
