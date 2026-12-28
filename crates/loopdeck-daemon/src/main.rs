//! Offline Loupedeck Live S daemon: CLI (`init`, `validate`, `run`), hot-reload, and device loop.

#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod vendor;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use loopdeck_device::{discover_ports, DeviceError, LiveSConnection, OpenOptions};
use loopdeck_ipc::{discover_plugins, unknown_capabilities, PluginEvent, PluginManager, PluginTileUpdate};
use loopdeck_proto::{live_s_slot_rect, DisplayType};
use loopdeck_render::{parse_hex_color, DirtyTracker, TileRenderer, TileSpec};
use loopdeck_runtime::{
    foreground_process_name, write_starter_configs, ActionExecutor, ActionSpec, ConfigStore,
    PluginTileOverride, RuntimeEffect, RuntimeState, SystemActionExecutor, TrayPluginAction,
};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use tracing::{debug, error, info, warn};

const DEFAULT_CONFIG_PATH: &str = "config/config.toml";

#[derive(Parser, Debug)]
#[command(
    name = "loopdeck-core",
    about = "100% offline Loupedeck Live S daemon (account-free Rust replacement)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Generate starter `config.toml` and sample profiles (`default.toml`, `vscode.toml`).
    Init {
        #[arg(long, default_value = "config")]
        dir: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Parse and validate `config.toml`, all profiles, action references, and font loading.
    Validate {
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        config: PathBuf,
    },
    /// Run the offline daemon (connects to Live S, draws tiles, watches apps and config edits).
    Run {
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        config: PathBuf,
        #[arg(long)]
        port: Option<String>,
        /// Run without the Windows notification-area menu.
        #[arg(long)]
        no_tray: bool,
    },
}

struct ActionJob {
    action: ActionSpec,
    clicks: i32,
    foreground_app: Option<String>,
}

/// Takes the next job, folding in directly following steps of the same volume action.
///
/// Some audio drivers block a volume change for hundreds of milliseconds (measured: up to 0.9 s
/// on a USB microphone). Without this every dial detent waits its own turn and the volume keeps
/// moving long after the dial stopped. Only steps in the same direction are merged, so clamping
/// at 0% / 100% gives the same result as running them one by one.
fn take_next_job(queue: &mut VecDeque<ActionJob>) -> Option<ActionJob> {
    let mut job = queue.pop_front()?;
    if matches!(
        job.action,
        ActionSpec::AudioVolumeStep { .. }
            | ActionSpec::AudioInputVolumeStep { .. }
            | ActionSpec::AudioAppVolumeStep { .. }
    ) {
        while let Some(next) = queue.pop_front_if(|n| {
            n.action == job.action
                && n.foreground_app == job.foreground_app
                && n.clicks.signum() == job.clicks.signum()
        }) {
            job.clicks = job.clicks.saturating_add(next.clicks);
        }
    }
    Some(job)
}

fn main() {
    tracing_subscriber::fmt()
        // No colour codes in log files.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let code = match cli.command {
        Command::Init { dir, force } => match cmd_init(&dir, force) {
            Ok(()) => 0,
            Err(e) => {
                error!("{e}");
                1
            }
        },
        Command::Validate { config } => match cmd_validate(&config) {
            Ok(()) => 0,
            Err(e) => {
                error!("{e}");
                1
            }
        },
        Command::Run {
            config,
            port,
            no_tray,
        } => match cmd_run(&config, port.as_deref(), no_tray) {
            Ok(()) => 0,
            Err(e) => {
                error!("{e}");
                1
            }
        },
    };
    std::process::exit(code);
}

fn cmd_init(dir: &Path, force: bool) -> Result<(), String> {
    write_starter_configs(dir, force).map_err(|e| e.to_string())?;
    info!(
        "starter configs written under {} (config.toml, profiles/default.toml, profiles/vscode.toml)",
        dir.display()
    );
    Ok(())
}

fn cmd_validate(config: &Path) -> Result<(), String> {
    let store = ConfigStore::load(config).map_err(|e| e.to_string())?;
    check_restart_targets(&store)?;
    for warning in store.warnings() {
        warn!("{warning}");
    }
    let renderer = TileRenderer::new(store.app.device.font_path.as_deref());
    let mut profile_names: Vec<&str> = store.profiles.keys().map(String::as_str).collect();
    profile_names.sort();

    info!(
        "validated {}: {} profile(s) [{}], default='{}', system_font={}",
        config.display(),
        store.profiles.len(),
        profile_names.join(", "),
        store.app.runtime.default_profile,
        renderer.has_system_font()
    );
    Ok(())
}

/// Rejects `internal.plugin.restart` actions naming a plugin that no manifest under `plugins_dir`
/// defines (skipped when the IPC server is disabled, since no plugin runs then).
fn check_restart_targets(store: &ConfigStore) -> Result<(), String> {
    if !store.app.ipc.enabled {
        return Ok(());
    }
    let known: HashSet<String> = discover_plugins(&store.app.ipc.plugins_dir)
        .into_iter()
        .map(|p| p.manifest.id)
        .collect();
    let unknown: Vec<String> = store
        .plugin_restart_ids()
        .into_iter()
        .filter(|id| !known.contains(id))
        .collect();
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "internal.plugin.restart references unknown plugin id(s): {} (known: {})",
            unknown.join(", "),
            {
                let mut ids: Vec<&str> = known.iter().map(String::as_str).collect();
                ids.sort();
                ids.join(", ")
            }
        ))
    }
}

/// Problems with what a plugin registered versus what profiles, tray entries and its manifest
/// expect.
fn plugin_problems(
    store: &ConfigStore,
    plugin_id: &str,
    actions: &[String],
    adjustments: &[String],
    capabilities: &[String],
) -> Vec<String> {
    let mut problems = store.plugin_ref_problems(plugin_id, actions, adjustments);
    problems.extend(unknown_capabilities(capabilities).into_iter().map(|cap| {
        format!("plugin '{plugin_id}' manifest declares unknown capability '{cap}'")
    }));
    problems
}

/// Logs `problems` for `plugin_id` unless the same list was already logged for it.
fn warn_plugin_problems_once(
    warned: &mut HashMap<String, Vec<String>>,
    plugin_id: &str,
    problems: Vec<String>,
) {
    if problems.is_empty() {
        warned.remove(plugin_id);
        return;
    }
    if warned.get(plugin_id) == Some(&problems) {
        return;
    }
    for problem in &problems {
        warn!("{problem}");
    }
    warned.insert(plugin_id.to_owned(), problems);
}

fn cmd_run(config_path: &Path, cli_port: Option<&str>, no_tray: bool) -> Result<(), String> {
    if !config_path.exists() && config_path == Path::new(DEFAULT_CONFIG_PATH) {
        let dir = config_path.parent().unwrap_or_else(|| Path::new("config"));
        info!(
            "{} not found, generating starter configs in {}",
            config_path.display(),
            dir.display()
        );
        write_starter_configs(dir, false).map_err(|e| e.to_string())?;
    }

    let store = ConfigStore::load(config_path).map_err(|e| e.to_string())?;
    check_restart_targets(&store)?;
    for warning in store.warnings() {
        warn!("{warning}");
    }
    let mut current_store = store.clone();
    let mut state = RuntimeState::new(store.clone(), Instant::now());
    let mut renderer = TileRenderer::new(store.app.device.font_path.as_deref());
    let mut dirty = DirtyTracker::new();
    let mut shadow_tiles: [TileSpec; 15] = std::array::from_fn(|_| TileSpec::default());

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    ctrlc::set_handler(move || {
        stop_flag.store(true, Ordering::SeqCst);
    })
    .map_err(|e| format!("failed to install Ctrl+C handler: {e}"))?;

    #[cfg(windows)]
    let tray = if no_tray {
        None
    } else {
        let config_dir = std::path::absolute(&store.config_dir)
            .map_err(|err| format!("failed to resolve config folder: {err}"))?;
        let menu_entries = tray_menu_labels(&store.app.ipc.tray_actions, store.app.ipc.enabled);
        let tray = tray::Tray::start(menu_entries)?;
        // Set by `Loopdeck.exe`.
        if std::env::var_os("LOOPDECK_AFTER_CRASH").is_some() {
            tray.tell_restarted();
        }
        Some((tray, config_dir))
    };
    #[cfg(windows)]
    let mut paused = false;
    #[cfg(not(windows))]
    let paused = {
        let _ = no_tray;
        false
    };

    let mut tray_actions: Vec<TrayPluginAction> = store.app.ipc.tray_actions.clone();
    let ipc_enabled_active = store.app.ipc.enabled;
    let ipc_listen_active = store.app.ipc.listen.clone();
    // Per-plugin registration state for the "unregistered action" warnings (once per change).
    let mut plugin_caps: HashMap<String, Vec<String>> = HashMap::new();
    let mut registered: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    let mut warned_problems: HashMap<String, Vec<String>> = HashMap::new();
    if store.app.ipc.enabled {
        plugin_caps = plugin_capability_map(&store.app.ipc.plugins_dir);
    }

    // Background worker thread for Win32 SendInput / WASAPI / process launch.
    let (action_tx, action_rx) = mpsc::channel::<ActionJob>();
    let worker_handle = thread::Builder::new()
        .name("action-worker".to_owned())
        .spawn(move || {
            let executor = SystemActionExecutor;
            let mut queue = VecDeque::new();
            loop {
                if queue.is_empty() {
                    match action_rx.recv() {
                        Ok(job) => queue.push_back(job),
                        Err(_) => break,
                    }
                }
                queue.extend(action_rx.try_iter());
                let Some(job) = take_next_job(&mut queue) else {
                    continue;
                };
                if let Err(err) = executor.execute(
                    &job.action,
                    job.clicks,
                    job.foreground_app.as_deref(),
                ) {
                    warn!("action execution error: {err}");
                }
            }
        })
        .map_err(|e| format!("failed to spawn action worker: {e}"))?;

    // File watcher for hot-reloading config.toml and profiles/*.toml.
    let (fs_tx, fs_rx) = mpsc::channel::<()>();
    let _watcher = start_config_watcher(&store.config_dir, fs_tx);

    // Optional Choice A out-of-process plugin IPC server + supervisor.
    let plugin_mgr = if store.app.ipc.enabled {
        match PluginManager::start(&store.app.ipc.listen, &store.app.ipc.plugins_dir) {
            Ok(mgr) => {
                info!(
                    "loopdeck-ipc listening on {} (plugins_dir={})",
                    mgr.ws_url(),
                    store.app.ipc.plugins_dir.display()
                );
                Some(mgr)
            }
            Err(err) => {
                warn!("failed to start loopdeck-ipc server: {err}");
                None
            }
        }
    } else {
        None
    };

    let mut conn: Option<(String, LiveSConnection)> = None;
    // Pausing closes the port without a break, so the next open must send it first. So does the
    // first open: whatever used the device before may have left its WebSocket open.
    let mut reopen_with_break = true;
    let mut led_resends: Vec<Instant> = Vec::new();
    let mut last_connect_error: Option<String> = None;
    let mut vendor_holds_port = false;
    // One reminder until the next successful connection.
    let mut vendor_reminded = false;
    let mut last_reconnect_try = Instant::now() - Duration::from_secs(60);
    let mut last_fg_poll = Instant::now();
    let mut last_fg_name: Option<String> = None;
    let mut pending_reload_at: Option<Instant> = None;
    let mut active_font_path = store.app.device.font_path.clone();
    let mut reconnect_ms = store.app.device.reconnect_interval_ms.max(250);
    let mut port_override = resolve_port_setting(cli_port, &store.app.device.port);

    info!("loopdeck-daemon started (profile='{}', press Ctrl+C to exit)", state.active_profile());

    while !stop.load(Ordering::Relaxed) {
        // Watcher notifications are debounced, while an explicit tray reload is immediate.
        while fs_rx.try_recv().is_ok() {
            pending_reload_at = Some(Instant::now() + Duration::from_millis(250));
        }

        #[cfg(windows)]
        if let Some((tray, config_dir)) = &tray {
            use tray::{TrayCommand, TrayStatus};
            while let Some(command) = tray.next_command() {
                match command {
                    TrayCommand::OpenSettings => {
                        let started = std::env::current_exe().and_then(|exe| {
                            std::process::Command::new(exe.with_file_name("loopdeck-settings.exe"))
                                .arg("--config")
                                .arg(std::path::absolute(config_path)?)
                                .spawn()
                        });
                        if let Err(err) = started {
                            warn!("failed to open the settings window: {err}");
                        }
                    }
                    TrayCommand::OpenConfig => {
                        if let Err(err) = std::process::Command::new("explorer.exe")
                            .arg(config_dir)
                            .spawn()
                        {
                            warn!("failed to open config folder: {err}");
                        }
                    }
                    TrayCommand::Reload => pending_reload_at = Some(Instant::now()),
                    TrayCommand::TogglePause => {
                        paused = !paused;
                        if paused {
                            reopen_with_break = darken(&mut conn).is_some_and(|c| {
                                c.close_without_break();
                                true
                            });
                            info!("Live S paused");
                        } else {
                            last_reconnect_try = Instant::now()
                                .checked_sub(Duration::from_millis(reconnect_ms))
                                .unwrap_or(last_reconnect_try);
                            info!("resuming Live S");
                        }
                    }
                    TrayCommand::Exit => stop.store(true, Ordering::Relaxed),
                    TrayCommand::PluginAction(index) => {
                        if let (Some(manager), Some(entry)) =
                            (&plugin_mgr, tray_actions.get(index))
                        {
                            manager.invoke_action(
                                &entry.plugin,
                                &entry.action,
                                &Default::default(),
                                "press",
                            );
                        }
                    }
                }
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
            tray.set_status(if paused {
                TrayStatus::Paused
            } else if conn.is_some() {
                TrayStatus::Connected
            } else if vendor_holds_port {
                TrayStatus::PortInUse
            } else {
                TrayStatus::Waiting
            });
        }

        // 1. Ensure device connection.
        if paused {
            thread::sleep(Duration::from_millis(30));
        } else if conn.is_none() {
            let now = Instant::now();
            if now.duration_since(last_reconnect_try) >= Duration::from_millis(reconnect_ms) {
                last_reconnect_try = now;
                match connect_live_s(port_override.as_deref(), reopen_with_break) {
                    Ok((port_name, mut new_conn)) => {
                        reopen_with_break = false;
                        last_connect_error = None;
                        vendor_holds_port = false;
                        vendor_reminded = false;
                        if let Err(e) = new_conn.map_haptic_buttons_live_s() {
                            warn!("haptic button mapping failed on {port_name}: {e}");
                        }
                        info!("connected to Loupedeck Live S on {port_name}");
                        dirty.invalidate_all();
                        let initial = state.handle_device_connected(Instant::now());
                        if let Err(e) = apply_effects(
                            &mut new_conn,
                            &initial,
                            &mut renderer,
                            &mut dirty,
                            &mut shadow_tiles,
                            &action_tx,
                            plugin_mgr.as_ref(),
                            state.current_foreground_app(),
                        ) {
                            warn!("initial sync failed on {port_name}: {e}");
                        } else {
                            conn = Some((port_name, new_conn));
                            let now = Instant::now();
                            led_resends = LED_RESENDS.iter().map(|&d| now + d).collect();
                        }
                    }
                    Err(ConnectError { message: e, vendor_holds_port: held }) => {
                        vendor_holds_port = held;
                        if held && !vendor_reminded {
                            vendor_reminded = true;
                            warn!("LogiPluginService is using the Live S; end it in Task Manager and disable it under Startup apps");
                            #[cfg(windows)]
                            if let Some((tray, _)) = &tray {
                                tray.remind_port_in_use();
                            }
                        }
                        // Retried every second or so: report each distinct reason once.
                        if last_connect_error.as_deref() != Some(e.as_str()) {
                            warn!("waiting for Live S device: {e}");
                            last_connect_error = Some(e);
                        }
                    }
                }
            } else {
                thread::sleep(Duration::from_millis(30));
            }
        }

        // 2. Drain hardware input events (the read timeout paces the loop).
        if let Some((port_name, active_conn)) = conn.as_mut() {
            let mut effects = Vec::new();
            let first = active_conn.recv_event_timeout(INPUT_WAIT);
            let got_event = first.is_some();
            let mut next = first;
            // Handle everything that queued up during the last draw, then draw once.
            for _ in 0..MAX_EVENTS_PER_PASS {
                let Some(raw_ev) = next else { break };
                effects.extend(state.handle_event(&raw_ev.parsed, Instant::now()));
                next = active_conn.recv_event_timeout(Duration::ZERO);
            }
            if let Some(raw_ev) = next {
                effects.extend(state.handle_event(&raw_ev.parsed, Instant::now()));
            }
            effects.extend(state.poll_long_press(Instant::now()));
            if !effects.is_empty() {
                let effects = coalesce_renders(effects);
                if let Err(e) = apply_effects(
                    active_conn,
                    &effects,
                    &mut renderer,
                    &mut dirty,
                    &mut shadow_tiles,
                    &action_tx,
                    plugin_mgr.as_ref(),
                    state.current_foreground_app(),
                ) {
                    warn!("device I/O error on {port_name}: {e}");
                    conn = None;
                }
            } else if !got_event && active_conn.is_disconnected() {
                warn!("serial connection lost on {port_name}; will reconnect");
                conn = None;
            }
        }

        if led_resends.first().is_some_and(|&at| Instant::now() >= at) {
            led_resends.remove(0);
            if let Some((port_name, active_conn)) = conn.as_mut() {
                if let RuntimeEffect::SetLeds(leds) = state.leds_effect() {
                    if let Err(e) = active_conn.set_rgb(&leds, 100) {
                        warn!("device I/O error on {port_name}: {e}");
                        conn = None;
                    }
                }
            }
        }

        // 3. Foreground process polling (every 250ms).
        let now = Instant::now();
        if now.duration_since(last_fg_poll) >= Duration::from_millis(250) {
            last_fg_poll = now;
            #[cfg(windows)]
            let tray_in_foreground = tray.as_ref().is_some_and(|(tray, _)| tray.owns_foreground());
            #[cfg(not(windows))]
            let tray_in_foreground = false;
            let fg = foreground_process_name();
            if !tray_in_foreground && fg != last_fg_name {
                last_fg_name = fg.clone();
                let effects = state.handle_foreground_app(fg.as_deref(), now);
                if let Some((_, active_conn)) = conn.as_mut() {
                    if let Err(e) = apply_effects(
                        active_conn,
                        &effects,
                        &mut renderer,
                        &mut dirty,
                        &mut shadow_tiles,
                        &action_tx,
                        plugin_mgr.as_ref(),
                        state.current_foreground_app(),
                    ) {
                        warn!("device write error during profile switch: {e}");
                        conn = None;
                    }
                }
            }
        }

        // Idle screensaver: decides by itself when a frame is due.
        let tick_effects = state.tick(Instant::now());
        if !tick_effects.is_empty() {
            if let Some((_, active_conn)) = conn.as_mut() {
                if let Err(e) = apply_effects(
                    active_conn,
                    &tick_effects,
                    &mut renderer,
                    &mut dirty,
                    &mut shadow_tiles,
                    &action_tx,
                    plugin_mgr.as_ref(),
                    state.current_foreground_app(),
                ) {
                    warn!("device write error during screensaver tick: {e}");
                    conn = None;
                } else {
                    // The write is synchronous: only now may the next frame be scheduled,
                    // so a slow link drops frames instead of queueing them.
                    state.screensaver_frame_done(Instant::now());
                }
            }
        }

        // 4. Apply config reload when due.
        if let Some(deadline) = pending_reload_at {
            if Instant::now() >= deadline {
                pending_reload_at = None;
                let loaded = ConfigStore::load(config_path)
                    .map_err(|e| e.to_string())
                    .and_then(|s| check_restart_targets(&s).map(|()| s));
                match loaded {
                    Ok(new_store) => {
                        for warning in new_store.warnings() {
                            warn!("{warning}");
                        }
                        if new_store.app.ipc.enabled != ipc_enabled_active
                            || new_store.app.ipc.listen != ipc_listen_active
                        {
                            warn!(
                                "[ipc] enabled/listen changed; restart required for the new \
                                 setting to take effect (the plugin list and tray actions \
                                 were reloaded)"
                            );
                        }
                        // Plugin list and tray entries are hot-reloadable; faulted plugins
                        // get another chance.
                        if let Some(mgr) = plugin_mgr.as_ref() {
                            plugin_caps = plugin_capability_map(&new_store.app.ipc.plugins_dir);
                            mgr.apply_plugins(discover_plugins(&new_store.app.ipc.plugins_dir));
                        }
                        tray_actions = new_store.app.ipc.tray_actions.clone();
                        #[cfg(windows)]
                        if let Some((tray, _)) = &tray {
                            tray.set_plugin_actions(tray_menu_labels(
                                &tray_actions,
                                ipc_enabled_active,
                            ));
                        }
                        state.clear_plugin_faults();
                        current_store = new_store.clone();
                        for (id, (actions, adjustments)) in &registered {
                            let problems = plugin_problems(
                                &current_store,
                                id,
                                actions,
                                adjustments,
                                plugin_caps.get(id).map_or(&[][..], Vec::as_slice),
                            );
                            warn_plugin_problems_once(&mut warned_problems, id, problems);
                        }
                        if new_store.app.device.font_path != active_font_path {
                            active_font_path = new_store.app.device.font_path.clone();
                            renderer = TileRenderer::new(active_font_path.as_deref());
                            dirty.invalidate_all();
                        }
                        reconnect_ms = new_store.app.device.reconnect_interval_ms.max(250);
                        port_override = resolve_port_setting(cli_port, &new_store.app.device.port);

                        let effects = state.reload_config(new_store, Instant::now());
                        info!("reloaded config cleanly (active_profile='{}')", state.active_profile());
                        if let Some((_, active_conn)) = conn.as_mut() {
                            dirty.invalidate_all();
                            if let Err(e) = apply_effects(
                                active_conn,
                                &effects,
                                &mut renderer,
                                &mut dirty,
                                &mut shadow_tiles,
                                &action_tx,
                                plugin_mgr.as_ref(),
                                state.current_foreground_app(),
                            ) {
                                warn!("device refresh failed after config reload: {e}");
                                conn = None;
                            }
                        }
                    }
                    Err(e) => {
                        warn!("config reload ignored due to validation/parse error: {e}");
                    }
                }
            }
        }

        // 5. Drain out-of-process plugin IPC events and update visible tiles.
        if let Some(mgr) = plugin_mgr.as_ref() {
            // Collect the whole burst first so a fast dial draws only the latest value.
            let mut plugin_effects = Vec::new();
            while let Some(ev) = mgr.try_recv_event() {
                plugin_effects.extend(match ev {
                    PluginEvent::Connected {
                        plugin_id,
                        actions,
                        adjustments,
                    } => {
                        let problems = plugin_problems(
                            &current_store,
                            &plugin_id,
                            &actions,
                            &adjustments,
                            plugin_caps.get(&plugin_id).map_or(&[][..], Vec::as_slice),
                        );
                        warn_plugin_problems_once(&mut warned_problems, &plugin_id, problems);
                        registered.insert(plugin_id.clone(), (actions, adjustments));
                        state.handle_plugin_connected(&plugin_id)
                    }
                    PluginEvent::Disconnected { plugin_id } => {
                        warn!("plugin '{plugin_id}' disconnected");
                        Vec::new()
                    }
                    PluginEvent::Faulted { plugin_id, reason } => {
                        warn!("plugin '{plugin_id}' faulted: {reason}");
                        state.handle_plugin_fault(&plugin_id)
                    }
                    PluginEvent::TileUpdate(update) => {
                        let action_id = update.action_id.clone();
                        let plugin_id = update.plugin_id.clone();
                        let params = update.params.clone();
                        let ov = tile_override_from_ipc(update);
                        state.handle_plugin_tile_update_for(
                            &plugin_id,
                            &action_id,
                            params.as_ref(),
                            ov,
                        )
                    }
                    PluginEvent::AdjustmentValue {
                        plugin_id,
                        adjustment_id,
                        params,
                        display_value,
                        ..
                    } => {
                        tracing::debug!(
                            "plugin '{plugin_id}' adjustment '{adjustment_id}' = {display_value}"
                        );
                        state.handle_adjustment_value(
                            &plugin_id,
                            &adjustment_id,
                            params.as_ref(),
                            &display_value,
                        )
                    }
                });
            }
            let plugin_effects = coalesce_renders(plugin_effects);
            if !plugin_effects.is_empty() {
                if let Some((_, active_conn)) = conn.as_mut() {
                    if let Err(e) = apply_effects(
                        active_conn,
                        &plugin_effects,
                        &mut renderer,
                        &mut dirty,
                        &mut shadow_tiles,
                        &action_tx,
                        Some(mgr),
                        state.current_foreground_app(),
                    ) {
                        warn!("device write error during plugin tile update: {e}");
                        conn = None;
                    }
                } else {
                    for eff in &plugin_effects {
                        dispatch_ipc_effect(eff, Some(mgr));
                    }
                }
            }
        }
    }

    info!("shutting down loopdeck-daemon...");
    if let Some(mgr) = plugin_mgr {
        mgr.shutdown();
    }
    drop(darken(&mut conn)); // Dropping sends the 100ms serial break cleanly on Live S.
    drop(action_tx);
    let _ = worker_handle.join();
    Ok(())
}

/// Tray menu labels of `[[ipc.tray_actions]]` (none while the IPC server is disabled).
fn tray_menu_labels(entries: &[TrayPluginAction], ipc_enabled: bool) -> Vec<String> {
    entries
        .iter()
        .filter(|_| ipc_enabled)
        .map(|entry| entry.label.clone())
        .collect()
}

fn plugin_capability_map(plugins_dir: &Path) -> HashMap<String, Vec<String>> {
    discover_plugins(plugins_dir)
        .into_iter()
        .map(|p| (p.manifest.id, p.manifest.capabilities))
        .collect()
}

fn resolve_port_setting(cli_port: Option<&str>, cfg_port: &str) -> Option<String> {
    if let Some(p) = cli_port {
        let trimmed = p.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("auto") {
            return Some(trimmed.to_owned());
        }
    }
    let trimmed = cfg_port.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

struct ConnectError {
    message: String,
    /// The device is plugged in, its port cannot be opened, and Logitech's service is running.
    vendor_holds_port: bool,
}

impl From<String> for ConnectError {
    fn from(message: String) -> Self {
        Self { message, vendor_holds_port: false }
    }
}

#[cfg(windows)]
fn vendor_holds(port_name: &str) -> bool {
    vendor::is_running(vendor::SERVICE_EXE)
        && discover_ports()
            .is_ok_and(|ports| ports.iter().any(|p| p.port_name.eq_ignore_ascii_case(port_name)))
}

#[cfg(not(windows))]
fn vendor_holds(_port_name: &str) -> bool {
    false
}

fn connect_live_s(
    port_override: Option<&str>,
    break_before_upgrade: bool,
) -> Result<(String, LiveSConnection), ConnectError> {
    let port_name = if let Some(port) = port_override {
        port.to_owned()
    } else {
        let ports = discover_ports().map_err(|e| e.to_string())?;
        let chosen = ports
            .iter()
            .find(|p| p.is_live_s)
            .or_else(|| ports.first())
            .ok_or_else(|| "no supported Loupedeck USB serial port found".to_owned())?;
        chosen.port_name.clone()
    };

    let conn = LiveSConnection::open(
        &port_name,
        OpenOptions {
            break_before_upgrade,
            ..Default::default()
        },
    )
    .map_err(|e| ConnectError {
        // Any other error means the port did open, so nobody else has it.
        vendor_holds_port: matches!(e, DeviceError::Serial(_)) && vendor_holds(&port_name),
        message: e.to_string(),
    })?;
    Ok((port_name, conn))
}

/// Longest wait for device input per pass; plugin tile updates are only looked at in between.
const INPUT_WAIT: Duration = Duration::from_millis(5);

/// When to send the LED colours again after connecting: the left round button doubles as the
/// device's status light, and the firmware turns it green shortly after the WebSocket opens.
const LED_RESENDS: [Duration; 2] = [Duration::from_millis(200), Duration::from_millis(1_000)];

/// Events handled before the panel is redrawn; bounds the pause under continuous input.
const MAX_EVENTS_PER_PASS: usize = 64;

/// Turns the panel and all LEDs off and hands the connection back for closing. Without this the
/// device keeps showing the last frame until its own timeout.
fn darken(conn: &mut Option<(String, LiveSConnection)>) -> Option<LiveSConnection> {
    let (port_name, active) = conn.take()?;
    let black = TileRenderer::render_blank_screen_rgb565_le();
    let leds = [7u8, 8, 9, 10].map(|id| (id, 0, 0, 0));
    let result = active
        .set_rgb(&leds, 100)
        .and_then(|()| active.set_backlight(0))
        .and_then(|()| active.update_screen(&black));
    if let Err(e) = result {
        warn!("could not darken {port_name} before closing: {e}");
    }
    Some(active)
}

/// Merges tile redraws of one batch into the last one, so turning a dial through several pages
/// draws only the final page. Full-screen effects are never crossed.
fn coalesce_renders(effects: Vec<RuntimeEffect>) -> Vec<RuntimeEffect> {
    let mut out: Vec<Option<RuntimeEffect>> = Vec::with_capacity(effects.len());
    let mut last_render: Option<usize> = None;
    for effect in effects {
        match effect {
            RuntimeEffect::RenderTiles(new) => {
                let mut merged = match last_render.and_then(|i| out[i].take()) {
                    Some(RuntimeEffect::RenderTiles(old)) => old,
                    _ => Vec::new(),
                };
                merged.retain(|(slot, _)| !new.iter().any(|(s, _)| s == slot));
                merged.extend(new);
                last_render = Some(out.len());
                out.push(Some(RuntimeEffect::RenderTiles(merged)));
            }
            other => {
                if matches!(
                    other,
                    RuntimeEffect::BlankScreen | RuntimeEffect::ScreensaverFrame(_)
                ) {
                    last_render = None;
                }
                out.push(Some(other));
            }
        }
    }
    out.into_iter().flatten().collect()
}

fn apply_effects(
    conn: &mut LiveSConnection,
    effects: &[RuntimeEffect],
    renderer: &mut TileRenderer,
    dirty: &mut DirtyTracker,
    shadow_tiles: &mut [TileSpec; 15],
    action_tx: &mpsc::Sender<ActionJob>,
    plugin_mgr: Option<&PluginManager>,
    foreground_app: Option<&str>,
) -> Result<(), DeviceError> {
    for effect in effects {
        match effect {
            RuntimeEffect::ExecuteAction { action, clicks } => {
                let _ = action_tx.send(ActionJob {
                    action: action.clone(),
                    clicks: *clicks,
                    foreground_app: foreground_app.map(str::to_owned),
                });
            }
            RuntimeEffect::InvokePluginAction { .. }
            | RuntimeEffect::InvokePluginAdjustment { .. }
            | RuntimeEffect::RequestPluginTileRender { .. }
            | RuntimeEffect::RestartPlugin { .. } => {
                dispatch_ipc_effect(effect, plugin_mgr);
            }
            RuntimeEffect::RenderTiles(updates) => {
                for (slot, spec) in updates {
                    if (*slot as usize) < 15 {
                        shadow_tiles[*slot as usize] = spec.clone();
                    }
                }
                let changed = dirty.diff_and_update(shadow_tiles);
                match changed.len() {
                    0 => {}
                    1 => {
                        let slot = changed[0];
                        if let Some((x, y, w, h)) = live_s_slot_rect(slot) {
                            let pixels = renderer.render_tile_rgb565_le(&shadow_tiles[slot as usize]);
                            conn.update_image(DisplayType::TouchDirect, 0, x, y, w, h, &pixels)?;
                        }
                    }
                    _ => {
                        let frame = renderer.render_screen_rgb565_le(shadow_tiles);
                        conn.update_screen(&frame)?;
                    }
                }
            }
            RuntimeEffect::SetLeds(leds) => {
                conn.set_rgb(leds, 100)?;
            }
            RuntimeEffect::SetBacklight(level) => {
                conn.set_backlight(*level)?;
            }
            RuntimeEffect::BlankScreen => {
                dirty.invalidate_all();
                let black = TileRenderer::render_blank_screen_rgb565_le();
                conn.update_screen(&black)?;
            }
            RuntimeEffect::ScreensaverFrame(frame) => {
                // The screensaver overwrites the panel, so the tile cache no longer matches it.
                dirty.invalidate_all();
                let start = Instant::now();
                conn.update_screen(frame)?;
                debug!("screensaver frame written in {:?}", start.elapsed());
            }
            RuntimeEffect::Vibrate(waveform) => {
                conn.vibrate(*waveform)?;
            }
        }
    }
    Ok(())
}

fn dispatch_ipc_effect(effect: &RuntimeEffect, plugin_mgr: Option<&PluginManager>) {
    let Some(mgr) = plugin_mgr else {
        return;
    };
    match effect {
        RuntimeEffect::InvokePluginAction {
            plugin,
            action,
            params,
            event,
        } => mgr.invoke_action(plugin, action, params, event),
        RuntimeEffect::InvokePluginAdjustment {
            plugin,
            adjustment,
            params,
            delta,
        } => mgr.invoke_adjustment(plugin, adjustment, params, *delta),
        RuntimeEffect::RequestPluginTileRender {
            plugin,
            action,
            params,
        } => mgr.request_tile_render(plugin, action, params),
        RuntimeEffect::RestartPlugin { plugin } => mgr.restart_plugin(plugin),
        _ => {}
    }
}

fn tile_override_from_ipc(u: PluginTileUpdate) -> PluginTileOverride {
    PluginTileOverride {
        label: u.text,
        sublabel: u.subtext,
        fg: u.fg_color.as_deref().and_then(|c| parse_hex_color(c).ok()),
        bg: u.bg_color.as_deref().and_then(|c| parse_hex_color(c).ok()),
        accent: u
            .accent_color
            .as_deref()
            .and_then(|c| parse_hex_color(c).ok()),
        badge: u.badge,
        icon_bytes: u.icon_bytes,
    }
}

fn start_config_watcher(config_dir: &Path, tx: mpsc::Sender<()>) -> Option<RecommendedWatcher> {
    let watcher_res = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
        if let Ok(event) = res {
            let touches_toml = event
                .paths
                .iter()
                .any(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"));
            if touches_toml {
                let _ = tx.send(());
            }
        }
    });

    match watcher_res {
        Ok(mut watcher) => {
            if let Err(e) = watcher.watch(config_dir, RecursiveMode::Recursive) {
                warn!("failed to watch {} for hot reload: {e}", config_dir.display());
                return None;
            }
            Some(watcher)
        }
        Err(e) => {
            warn!("failed to create file watcher: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_volume_steps_merge_only_with_same_action_and_direction() {
        let mic = ActionSpec::AudioInputVolumeStep { delta: 0.02 };
        let wheel = ActionSpec::MouseWheel {
            delta: 120,
            horizontal: false,
            modifiers: Vec::new(),
        };
        let mut queue: VecDeque<ActionJob> = [
            (&mic, 1),
            (&mic, 2),
            (&mic, 1),
            (&mic, -1),
            (&wheel, 1),
            (&wheel, 1),
            (&mic, 1),
        ]
        .into_iter()
        .map(|(action, clicks)| ActionJob {
            action: action.clone(),
            clicks,
            foreground_app: None,
        })
        .collect();
        let mut ran = Vec::new();
        while let Some(job) = take_next_job(&mut queue) {
            ran.push((job.action == mic, job.clicks));
        }
        assert_eq!(ran, [(true, 4), (true, -1), (false, 1), (false, 1), (true, 1)]);
    }

    #[test]
    fn coalesce_renders_keeps_only_the_final_tiles_and_respects_blank() {
        let tile = |label: &str| TileSpec {
            label: label.to_owned(),
            ..Default::default()
        };
        let render = |items: &[(u8, &str)]| {
            RuntimeEffect::RenderTiles(items.iter().map(|(s, l)| (*s, tile(l))).collect())
        };
        let out = coalesce_renders(vec![
            render(&[(0, "a"), (1, "b")]),
            RuntimeEffect::SetBacklight(3),
            render(&[(0, "c")]),
            RuntimeEffect::BlankScreen,
            render(&[(2, "d")]),
        ]);
        let shape: Vec<String> = out
            .iter()
            .map(|e| match e {
                RuntimeEffect::RenderTiles(t) => {
                    t.iter().map(|(s, t)| format!("{s}{}", t.label)).collect::<Vec<_>>().join(",")
                }
                RuntimeEffect::BlankScreen => "blank".to_owned(),
                RuntimeEffect::SetBacklight(n) => format!("light{n}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(shape, ["light3", "1b,0c", "blank", "2d"]);
    }

    #[test]
    fn plugin_problems_combine_unregistered_refs_and_unknown_capabilities_and_warn_once() {
        let dir = std::env::temp_dir().join(format!("loopdeck_daemon_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_starter_configs(&dir, true).unwrap();
        let store = ConfigStore::load(&dir.join("config.toml")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let caps = vec!["actions".to_owned(), "warp".to_owned()];
        // The starter profile binds clock/stopwatch/counter; register only two of them.
        let problems = plugin_problems(
            &store,
            "clock",
            &["clock".to_owned(), "stopwatch".to_owned()],
            &[],
            &caps,
        );
        assert!(problems.iter().any(|p| p.contains("clock/counter")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("'warp'")), "{problems:?}");
        assert!(!problems.iter().any(|p| p.contains("clock/clock'")));

        let mut warned = HashMap::new();
        warn_plugin_problems_once(&mut warned, "clock", problems.clone());
        assert_eq!(warned.get("clock"), Some(&problems));
        // A clean registration clears the record so a later regression warns again.
        warn_plugin_problems_once(&mut warned, "clock", Vec::new());
        assert!(warned.is_empty());
    }
}
