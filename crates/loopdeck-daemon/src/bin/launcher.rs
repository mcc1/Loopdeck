//! Runs `loopdeck-core.exe` from the same folder without a console window (used at sign-in).
//!
//! All arguments go to the daemon. Its output is written to
//! `%LOCALAPPDATA%\Loopdeck\logs\daemon.log`; the log of the previous run is `daemon.old.log`.
//! A second start does nothing while the first one is running. A daemon that crashes is started
//! again, unless it keeps crashing.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    std::process::exit(match win::run() {
        Ok(code) => code,
        Err(message) => {
            win::show_error(&message);
            1
        }
    });
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Loopdeck is only needed on Windows; run loopdeck-core instead");
    std::process::exit(1);
}

#[cfg(windows)]
mod win {
    use std::fs::File;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    #[allow(dead_code)] // Shared with the tray menu.
    #[path = "../../tray/locale.rs"]
    mod locale;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// Lets Windows release the serial port, and the plugins notice that the daemon is gone.
    const RESTART_DELAY: Duration = Duration::from_secs(2);
    /// More crashes than this within [`CRASH_WINDOW`] would only go on.
    const MAX_RESTARTS: usize = 3;
    const CRASH_WINDOW: Duration = Duration::from_secs(600);

    /// A Rust panic or a Windows exception. Not an error the daemon reported itself (1), nor the
    /// user ending it with Task Manager (1), `Stop-Process` (-1) or Ctrl+C.
    fn is_crash(code: i32) -> bool {
        const CTRL_C: u32 = 0xC000_013A;
        code == 101 || ((0xC000_0000..0xD000_0000).contains(&(code as u32)) && code as u32 != CTRL_C)
    }

    /// Runs `start` until it ends without a crash and returns its exit code; `None` if it crashed
    /// too often. `start` is told whether it follows a crash.
    fn keep_running(
        mut start: impl FnMut(bool) -> Result<i32, String>,
        delay: Duration,
    ) -> Result<Option<i32>, String> {
        let mut crashes: Vec<Instant> = Vec::new();
        loop {
            let code = start(!crashes.is_empty())?;
            if !is_crash(code) {
                return Ok(Some(code));
            }
            crashes.retain(|at| at.elapsed() < CRASH_WINDOW);
            crashes.push(Instant::now());
            if crashes.len() > MAX_RESTARTS {
                return Ok(None);
            }
            std::thread::sleep(delay);
        }
    }

    pub fn run() -> Result<i32, String> {
        // Held until this process ends, which is when the daemon has ended.
        let mutex = unsafe { CreateMutexW(None, false, w!("Local\\LoopdeckBackground")) }
            .map_err(|e| format!("CreateMutex: {e}"))?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Ok(0);
        }

        let exe = std::env::current_exe().map_err(|e| format!("own path: {e}"))?;
        let daemon = exe.with_file_name("loopdeck-core.exe");
        // One log for all restarts, so that the reason of the first crash is kept.
        let mut log = open_log()?;
        let output = |log: &File| log.try_clone().map_err(|e| format!("log: {e}"));
        let start = |after_crash: bool| {
            let mut command = Command::new(&daemon);
            if after_crash {
                let _ = writeln!(log, "Loopdeck.exe: the program crashed; starting it again");
                command.env("LOOPDECK_AFTER_CRASH", "1");
            }
            let mut child = command
                .args(std::env::args_os().skip(1))
                .stdin(Stdio::null())
                .stdout(output(&log)?)
                .stderr(output(&log)?)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("Cannot start {}: {e}", daemon.display()))?;
            let status = child.wait().map_err(|e| format!("wait: {e}"))?;
            Ok(status.code().unwrap_or(1))
        };
        match keep_running(start, RESTART_DELAY)? {
            Some(code) => Ok(code),
            None => {
                // The user can start Loopdeck again while the message is still open.
                let _ = unsafe { CloseHandle(mutex) };
                let text = locale::MenuLanguage::windows_preference().text();
                Err(unsafe { text.gave_up.to_string() }.unwrap_or_default())
            }
        }
    }

    fn open_log() -> Result<File, String> {
        let base = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
        let dir = PathBuf::from(base).join("Loopdeck").join("logs");
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join("daemon.log");
        // Missing on the first run.
        let _ = std::fs::rename(&path, dir.join("daemon.old.log"));
        File::create(&path).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn show_error(message: &str) {
        unsafe { MessageBoxW(None, &HSTRING::from(message), w!("Loopdeck"), MB_OK | MB_ICONERROR) };
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Runs real processes that end with these codes, one after the other.
        fn run(codes: &[i32]) -> (Option<i32>, Vec<bool>) {
            let mut starts = Vec::new();
            let end = keep_running(
                |after_crash| {
                    let code = codes[starts.len()];
                    starts.push(after_crash);
                    let status = Command::new("cmd").args(["/c", "exit", &code.to_string()]).status();
                    Ok(status.map_err(|e| e.to_string())?.code().unwrap())
                },
                Duration::ZERO,
            );
            (end.unwrap(), starts)
        }

        #[test]
        fn a_crash_starts_it_again() {
            assert_eq!(run(&[101, 0]), (Some(0), vec![false, true]));
            // Access violation, then a panic while another one was handled.
            assert_eq!(run(&[0xC000_0005_u32 as i32, 0xC000_0409_u32 as i32, 0]).1.len(), 3);
        }

        #[test]
        fn an_exit_or_an_ended_process_stays_ended() {
            for code in [0, 1, -1, 0xC000_013A_u32 as i32] {
                assert_eq!(run(&[code]), (Some(code), vec![false]), "{code}");
            }
        }

        #[test]
        fn it_gives_up_when_every_start_crashes() {
            assert_eq!(run(&[101; 9]), (None, vec![false, true, true, true]));
        }
    }
}
