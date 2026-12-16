pub mod backends;
pub mod commands;
pub mod compliance;
pub mod db;
pub mod mcp_server;
pub mod models;
pub mod orchestration;
pub mod state;

use chrono::{DateTime, Utc};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, RunEvent, WindowEvent};
use tokio::sync::watch;

use crate::models::{UpdateScheduleInput, EVENT_INBOX_UPDATED};
use crate::state::AppState;

const SCHEDULER_TICK_SECS: u64 = 30;
const SCHEDULER_STARTUP_DELAY_SECS: u64 = 5;

fn shutdown_and_exit(app: tauri::AppHandle) {
    let state = app.state::<AppState>().inner().clone();
    state.stop_scheduler();
    tauri::async_runtime::spawn(async move {
        state.cancel_all_channels().await;
        state.backends.cancel_all().await;
        app.exit(0);
    });
}

/// Advances any overdue enabled schedules on startup strictly into the future so missed runs
/// while AgentDesk was closed are skipped with zero catch-up bursts (DESIGN.md §2.9).
fn skip_missed_schedules_on_startup(app: &tauri::AppHandle, state: &AppState) {
    let now = Utc::now();
    let schedules = match state.db.list_schedules() {
        Ok(list) => list,
        Err(_) => return,
    };

    let mut changed = false;
    for schedule in schedules {
        if !schedule.enabled {
            continue;
        }
        let is_missing_or_overdue = match schedule.next_run_at.as_deref() {
            None => true,
            Some(ts) => DateTime::parse_from_rfc3339(ts)
                .map(|dt| dt.with_timezone(&Utc) <= now)
                .unwrap_or(true),
        };
        if is_missing_or_overdue {
            if let Ok(next_dt) = compliance::next_run_after(&schedule.cron_expr, now) {
                let _ = state.db.update_schedule(
                    UpdateScheduleInput {
                        id: schedule.id.clone(),
                        name: None,
                        prompt: None,
                        cron_expr: None,
                        enabled: None,
                    },
                    Some(Some(next_dt.to_rfc3339())),
                );
                changed = true;
            }
        }
    }

    if changed {
        commands::emit_schedules_updated(app, state);
    }
}

/// Background cron scheduler loop ticking every 30s while AgentDesk is open.
/// Every 2 minutes: auto-merge pass (no-op unless Automated mode and an auto-merge repo are set).
async fn run_auto_merge_loop(
    app: tauri::AppHandle,
    state: AppState,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(120));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = interval.tick() => {
                if *cancel_rx.borrow() {
                    break;
                }
                commands::auto_merge_tick(&app, &state).await;
                commands::quota_resume_tick(&app, &state).await;
            }
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    break;
                }
            }
        }
    }
}

async fn run_scheduler_loop(
    app: tauri::AppHandle,
    state: AppState,
    mut cancel_rx: watch::Receiver<bool>,
) {
    // Policy: skip any runs missed while the app was closed (no catch-up bursts).
    skip_missed_schedules_on_startup(&app, &state);

    // Brief startup settle delay before first tick.
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(SCHEDULER_STARTUP_DELAY_SECS)) => {}
        _ = cancel_rx.changed() => {
            if *cancel_rx.borrow() {
                return;
            }
        }
    }

    let mut interval = tokio::time::interval(Duration::from_secs(SCHEDULER_TICK_SECS));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = interval.tick() => {
                if *cancel_rx.borrow() {
                    break;
                }
                let now = Utc::now();
                let schedules = match state.db.list_schedules() {
                    Ok(list) => list,
                    Err(_) => continue,
                };

                for schedule in schedules {
                    if *cancel_rx.borrow() {
                        break;
                    }
                    if !schedule.enabled {
                        continue;
                    }
                    let due = match schedule.next_run_at.as_deref() {
                        Some(ts) => DateTime::parse_from_rfc3339(ts)
                            .map(|dt| dt.with_timezone(&Utc) <= now)
                            .unwrap_or(false),
                        None => false,
                    };
                    if !due {
                        continue;
                    }

                    // Advance `next_run_at` strictly into the future FIRST to prevent double-firing
                    // or catch-up bursts.
                    if let Ok(next_dt) = compliance::next_run_after(&schedule.cron_expr, now) {
                        let _ = state.db.update_schedule(
                            UpdateScheduleInput {
                                id: schedule.id.clone(),
                                name: None,
                                prompt: None,
                                cron_expr: None,
                                enabled: None,
                            },
                            Some(Some(next_dt.to_rfc3339())),
                        );
                        commands::emit_schedules_updated(&app, &state);
                    }

                    // Execute asynchronously so one schedule never stalls checking others.
                    let app_clone = app.clone();
                    let state_clone = state.clone();
                    tokio::spawn(async move {
                        let _ = commands::execute_schedule_run(
                            app_clone,
                            state_clone,
                            schedule,
                            false,
                        )
                        .await;
                    });
                }
            }
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    break;
                }
            }
        }
    }
}

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "show", "Show AgentDesk", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit AgentDesk", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("agentdesk-tray")
        .tooltip("AgentDesk")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            "quit" => {
                shutdown_and_exit(app.clone());
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Before any thread or child process exists: children must never inherit the MCP token.
    let mcp_config = mcp_server::take_config_from_env();
    let app_state = AppState::new().unwrap_or_else(|err| {
        tracing::error!(
            "Failed to open default AgentDesk database ({err}); falling back to in-memory database"
        );
        AppState::new_in_memory_fallback(&err)
    });

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(app_state)
        .setup(|app| {
            setup_tray(app)?;
            let state = app.state::<AppState>().inner().clone();
            if state.db.is_in_memory() {
                if let Ok(items) = state.db.list_inbox(true) {
                    for item in items {
                        let _ = app.emit(EVENT_INBOX_UPDATED, &item);
                    }
                }
            }
            let cancel_rx = state.subscribe_scheduler_cancel();
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(run_scheduler_loop(handle, state.clone(), cancel_rx));
            let auto_merge_cancel = state.subscribe_scheduler_cancel();
            tauri::async_runtime::spawn(run_auto_merge_loop(
                app.handle().clone(),
                state,
                auto_merge_cancel,
            ));
            match mcp_config {
                Ok(Some(cfg)) => {
                    tauri::async_runtime::spawn(mcp_server::serve(app.handle().clone(), cfg));
                }
                Ok(None) => {}
                Err(e) => mcp_server::log_activity(app.handle(), models::ActivityKind::Error, e, None),
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                let minimize_to_tray = state
                    .settings
                    .try_read()
                    .map(|s| s.minimize_to_tray)
                    .unwrap_or(false);
                api.prevent_close();
                if minimize_to_tray {
                    let _ = window.hide();
                } else {
                    shutdown_and_exit(window.app_handle().clone());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_agents,
            commands::get_agent,
            commands::create_agent,
            commands::update_agent,
            commands::delete_agent,
            commands::resume_rate_limited_agent,
            commands::list_threads,
            commands::create_thread,
            commands::delete_thread,
            commands::get_thread_messages,
            commands::send_message,
            commands::stop_thread,
            commands::retry_last_turn,
            commands::fork_thread,
            commands::mark_thread_read,
            commands::respond_tool_approval,
            commands::list_pending_approvals,
            commands::get_backend_statuses,
            commands::refresh_backend_status,
            commands::open_backend_login,
            commands::list_backend_models,
            commands::get_backend_quotas,
            commands::list_channels,
            commands::get_channel,
            commands::create_channel,
            commands::update_channel,
            commands::delete_channel,
            commands::get_channel_thread,
            commands::send_channel_message,
            commands::respond_channel_handoff,
            commands::list_pending_handoffs,
            commands::read_agent_memory,
            commands::write_agent_memory,
            commands::list_workspace_files,
            commands::read_workspace_file,
            commands::stage_attachments,
            commands::list_activity_log,
            commands::export_activity_log_json,
            commands::get_settings,
            commands::update_settings,
            commands::get_compliance_status,
            commands::list_mcp_servers,
            commands::add_mcp_server,
            commands::remove_mcp_server,
            commands::toggle_mcp_server,
            commands::list_workspace_skills,
            commands::read_workspace_skill,
            commands::save_workspace_skill,
            commands::delete_workspace_skill,
            commands::list_schedules,
            commands::create_schedule,
            commands::update_schedule,
            commands::delete_schedule,
            commands::run_schedule_now,
            commands::list_inbox,
            commands::mark_inbox_read,
            commands::mark_all_inbox_read,
            commands::delete_inbox_item,
            commands::list_api_key_statuses,
            commands::set_api_key,
            commands::delete_api_key,
            commands::list_projects,
            commands::get_project,
            commands::create_project,
            commands::update_project,
            commands::delete_project,
            commands::launch_project_lead,
            commands::respond_team_plan,
            commands::list_pending_team_plans,
            commands::list_shared_skills,
            commands::save_shared_skill,
            commands::delete_shared_skill,
            commands::sync_all_shared_skills,
            commands::plan_dispatch_wave,
            commands::list_task_worktrees,
            commands::create_task_worktree,
            commands::remove_task_worktree,
            commands::list_studio_leases,
            commands::release_studio_slot,
            commands::list_pull_requests,
            commands::merge_pull_request,
            commands::update_pull_request_branch,
            commands::set_agent_paused,
            commands::agent_usage_summary,
            commands::create_daily_summary,
        ])
        .build(tauri::generate_context!())
        .expect("error while building AgentDesk");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            // Final safety net (e.g. macOS Cmd+Q): stop scheduler and ensure zero orphan CLI child processes remain.
            let state = app_handle.state::<AppState>().inner().clone();
            state.stop_scheduler();
            tauri::async_runtime::block_on(async move {
                state.cancel_all_channels().await;
                state.backends.cancel_all().await;
            });
        }
    });
}
