//! Diagnostic CLI for Phase 2 read-only port discovery and Live S COM5 protocol verification.

use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};

use loopdeck_device::{discover_ports, LiveSConnection, OpenOptions};
use loopdeck_proto::{
    encode_solid_rgb565, encode_solid_rgb888, live_s_slot_rect, ControlCode, DisplayType,
};

#[derive(Debug, Parser)]
#[command(name = "loopdeck-probe", about = "Loupedeck Live S hardware probe tool")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Enumerate attached Loupedeck / Razer USB serial ports (read-only; does not open ports).
    List,

    /// Connect to a port and run baseline handshake & capability queries.
    Check {
        #[arg(long)]
        port: String,
        #[arg(long)]
        dtr: Option<bool>,
        #[arg(long)]
        rts: Option<bool>,
        #[arg(long)]
        skip_auth: bool,
    },

    /// Stream and decode raw hardware button, encoder, and touch events.
    Events {
        #[arg(long)]
        port: String,
        #[arg(long, default_value_t = 20)]
        seconds: u64,
        #[arg(long)]
        dtr: Option<bool>,
        #[arg(long)]
        rts: Option<bool>,
    },

    /// Paint RGB test tiles on slots 0..2 and RGB LEDs on RoundButton1..4.
    Display {
        #[arg(long)]
        port: String,
        #[arg(long, value_enum, default_value_t = PixelMode::Rgb565Le)]
        mode: PixelMode,
        #[arg(long, default_value_t = 7)]
        backlight: u8,
        #[arg(long)]
        dtr: Option<bool>,
        #[arg(long)]
        rts: Option<bool>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PixelMode {
    Rgb565Le,
    Rgb565Be,
    Rgb888,
}

fn format_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn make_opts(dtr: Option<bool>, rts: Option<bool>) -> OpenOptions {
    OpenOptions {
        dtr,
        rts,
        ..OpenOptions::default()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::List => {
            let ports = discover_ports()?;
            if ports.is_empty() {
                println!("No Loupedeck / Razer USB serial ports found.");
            } else {
                for p in ports {
                    let tag = if p.is_live_s { " [Live S]" } else { "" };
                    println!(
                        "{}{} VID={:04X} PID={:04X} product={:?} mfr={:?} serial={:?}",
                        p.port_name, tag, p.vid, p.pid, p.product, p.manufacturer, p.serial_number
                    );
                }
            }
        }

        Commands::Check {
            port,
            dtr,
            rts,
            skip_auth,
        } => {
            let conn = LiveSConnection::open(&port, make_opts(dtr, rts))?;
            let status_line = conn.upgrade_response_header().lines().next().unwrap_or("");
            println!("HTTP Upgrade: {status_line}");

            let challenge: [u8; 16] = *b"LOOPDECK_PROBE01";
            let ok = conn.loopback(&challenge)?;
            println!("0x0E Loopback: {}", if ok { "PASS" } else { "FAIL" });

            let fw = conn.firmware_version()?;
            println!(
                "0x07 Firmware: Core={}.{}.{} IO={}.{}.{} BT={}.{}.{}",
                fw.core[0], fw.core[1], fw.core[2],
                fw.io[0], fw.io[1], fw.io[2],
                fw.bt[0], fw.bt[1], fw.bt[2]
            );

            let serial = conn.serial_number()?;
            println!("0x03 SerialNumber: {serial}");

            let hw = conn.hardware_info()?;
            println!(
                "0x0D HardwareInfo: DeviceType=0x{:02X} CpuId=0x{:08X} DbgMcuReg=0x{:08X} McuId={}",
                hw.device_type,
                hw.cpu_id,
                hw.dbg_mcu_reg,
                format_hex(&hw.mcu_id)
            );

            let st = conn.self_test_report()?;
            println!(
                "0x04 SelfTestReport: raw=0x{:08X} has_advanced_haptics={} supports_rgb888={}",
                st.raw_flags,
                st.has_advanced_haptics(),
                st.supports_rgb888()
            );

            if !skip_auth {
                let auth_challenge: [u8; 16] = [
                    0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87,
                    0x98, 0xA9, 0xBA, 0xCB, 0xDC, 0xED, 0xFE, 0x0F,
                ];
                let digest = conn.authenticate_raw(&auth_challenge)?;
                println!("0x1C Authenticate digest: {}", format_hex(&digest));
            } else {
                println!("0x1C Authenticate: skipped (--skip-auth)");
            }
        }

        Commands::Events {
            port,
            seconds,
            dtr,
            rts,
        } => {
            let conn = LiveSConnection::open(&port, make_opts(dtr, rts))?;
            println!("Listening for events on {port} for {seconds}s (press keys / turn dials / touch tiles)...");
            let deadline = Instant::now() + Duration::from_secs(seconds);
            while Instant::now() < deadline {
                if let Some(ev) = conn.recv_event_timeout(Duration::from_millis(200)) {
                    println!("raw=[{}] -> {:?}", format_hex(&ev.raw), ev.parsed);
                }
            }
        }

        Commands::Display {
            port,
            mode,
            backlight,
            dtr,
            rts,
        } => {
            let conn = LiveSConnection::open(&port, make_opts(dtr, rts))?;
            let haptic_resp = conn.map_haptic_buttons_live_s()?;
            println!("0x2D MapHapticButtons resp=[{}]", format_hex(&haptic_resp));

            conn.set_backlight(backlight)?;
            println!("0x09 SetBacklight level={}", backlight.min(10));

            let leds = [
                (ControlCode::RoundButton1.to_u8(), 255, 0, 0),
                (ControlCode::RoundButton2.to_u8(), 0, 255, 0),
                (ControlCode::RoundButton3.to_u8(), 0, 0, 255),
                (ControlCode::RoundButton4.to_u8(), 255, 255, 255),
            ];
            conn.set_rgb(&leds, 100)?;
            println!("0x02 SetRgb applied to RoundButton1..4 (R, G, B, W)");

            let samples: [(u8, (u8, u8, u8), &str); 3] = [
                (0, (255, 0, 0), "RED"),
                (1, (0, 255, 0), "GREEN"),
                (2, (0, 0, 255), "BLUE"),
            ];
            for (slot, (r, g, b), name) in samples {
                let (x, y, w, h) = live_s_slot_rect(slot).expect("valid slot");
                let (display_type, pixels) = match mode {
                    PixelMode::Rgb565Le => {
                        (DisplayType::TouchDirect, encode_solid_rgb565(r, g, b, w, h, false))
                    }
                    PixelMode::Rgb565Be => {
                        (DisplayType::TouchDirect, encode_solid_rgb565(r, g, b, w, h, true))
                    }
                    PixelMode::Rgb888 => {
                        (DisplayType::TouchDirect888, encode_solid_rgb888(r, g, b, w, h))
                    }
                };
                conn.update_image(display_type, 0, x, y, w, h, &pixels)?;
                println!("0x10 UpdateImage slot={slot} ({name}) at ({x},{y}) {w}x{h} mode={mode:?}");
            }
        }
    }

    Ok(())
}
