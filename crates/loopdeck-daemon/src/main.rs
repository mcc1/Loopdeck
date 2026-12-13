//! Offline Loupedeck Live S daemon: CLI (`init`, `validate`, `run`), hot-reload, and device loop.

#[cfg(windows)]
mod tray;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use loopdeck_device::{discover_ports, DeviceError, LiveSConnection, OpenOptions};
use loopdeck_ipc::{PluginEvent, PluginManager, PluginTileUpdate};
use loopdeck_proto::{live_s_slot_rect, DisplayType};
use loopdeck_render::{parse_hex_color, DirtyTracker, TileRenderer, TileSpec};
use loopdeck_runtime::{
    foreground_process_name, write_starter_configs, ActionExecutor, ActionSpec, ConfigStore,
    PluginTileOverride, RuntimeEffect, RuntimeState, SystemActionExecutor,
};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use tracing::{error, info, warn};

const DEFAULT_CONFIG_PATH: &str = "config/config.toml";

#[derive(Parser, Debug)]
#[command(
    name = "loopdeck-daemon",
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

fn main() {
    tracing_subscriber::fmt()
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
        let menu_entries = store
            .app
            .ipc
            .tray_actions
            .iter()
            .filter(|_| store.app.ipc.enabled)
            .map(|entry| entry.label.clone())
            .collect();
        Some((tray::Tray::start(menu_entries)?, config_dir))
    };
    #[cfg(windows)]
    let mut paused = false;
    #[cfg(not(windows))]
    let paused = {
        let _ = no_tray;
        false
    };

    // Background worker thread for Win32 SendInput / WASAPI / process launch.
    let (action_tx, action_rx) = mpsc::channel::<ActionJob>();
    let worker_handle = thread::Builder::new()
        .name("action-worker".to_owned())
        .spawn(move || {
            let executor = SystemActionExecutor;
            while let Ok(job) = action_rx.recv() {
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
                            conn = None;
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
                            (&plugin_mgr, store.app.ipc.tray_actions.get(index))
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
                match connect_live_s(port_override.as_deref()) {
                    Ok((port_name, mut new_conn)) => {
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
                        }
                    }
                    Err(e) => {
                        tracing::debug!("waiting for Live S device: {e}");
                    }
                }
            } else {
                thread::sleep(Duration::from_millis(30));
            }
        }

        // 2. Drain hardware input events (30ms read timeout paces the loop cleanly).
        if let Some((port_name, active_conn)) = conn.as_mut() {
            if let Some(raw_ev) = active_conn.recv_event_timeout(Duration::from_millis(30)) {
                let effects = state.handle_event(&raw_ev.parsed, Instant::now());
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
            } else if active_conn.is_disconnected() {
                warn!("serial connection lost on {port_name}; will reconnect");
                conn = None;
            }
        }

        // 3. Foreground process polling + idle screensaver tick (every 250ms).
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

            let tick_effects = state.tick(now);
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
                    }
                }
            }
        }

        // 4. Apply config reload when due.
        if let Some(deadline) = pending_reload_at {
            if Instant::now() >= deadline {
                pending_reload_at = None;
                match ConfigStore::load(config_path) {
                    Ok(new_store) => {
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
            while let Some(ev) = mgr.try_recv_event() {
                let plugin_effects = match ev {
                    PluginEvent::Connected { plugin_id, .. } => {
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
                        let ov = tile_override_from_ipc(update);
                        state.handle_plugin_tile_update(&plugin_id, &action_id, ov)
                    }
                    PluginEvent::AdjustmentValue {
                        plugin_id,
                        adjustment_id,
                        display_value,
                        ..
                    } => {
                        tracing::debug!(
                            "plugin '{plugin_id}' adjustment '{adjustment_id}' = {display_value}"
                        );
                        Vec::new()
                    }
                };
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
    }

    info!("shutting down loopdeck-daemon...");
    if let Some(mgr) = plugin_mgr {
        mgr.shutdown();
    }
    drop(conn); // Sends 100ms serial break cleanly on Live S.
    drop(action_tx);
    let _ = worker_handle.join();
    Ok(())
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

fn connect_live_s(port_override: Option<&str>) -> Result<(String, LiveSConnection), String> {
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

    let conn = LiveSConnection::open(&port_name, OpenOptions::default()).map_err(|e| e.to_string())?;
    Ok((port_name, conn))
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
            | RuntimeEffect::RequestPluginTileRender { .. } => {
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
                        conn.update_image(DisplayType::TouchDirect, 0, 0, 0, 480, 270, &frame)?;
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
                conn.update_image(DisplayType::TouchDirect, 0, 0, 0, 480, 270, &black)?;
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
