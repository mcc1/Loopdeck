//! Runs `loopdeck-daemon.exe` from the same folder without a console window (used at sign-in).
//!
//! All arguments go to the daemon. Its output is written to
//! `%LOCALAPPDATA%\Loopdeck\logs\daemon.log`; the log of the previous run is `daemon.old.log`.
//! A second start does nothing while the first one is running.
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
    eprintln!("loopdeck-background is only needed on Windows; run loopdeck-daemon instead");
    std::process::exit(1);
}

#[cfg(windows)]
mod win {
    use std::fs::File;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub fn run() -> Result<i32, String> {
        // Held until this process ends, which is when the daemon has ended.
        let _mutex = unsafe { CreateMutexW(None, false, w!("Local\\LoopdeckBackground")) }
            .map_err(|e| format!("CreateMutex: {e}"))?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Ok(0);
        }

        let exe = std::env::current_exe().map_err(|e| format!("own path: {e}"))?;
        let daemon = exe.with_file_name("loopdeck-daemon.exe");
        let log = open_log()?;
        let errors = log.try_clone().map_err(|e| format!("log: {e}"))?;
        let mut child = Command::new(&daemon)
            .args(std::env::args_os().skip(1))
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(errors)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Cannot start {}: {e}", daemon.display()))?;
        let status = child.wait().map_err(|e| format!("wait: {e}"))?;
        Ok(status.code().unwrap_or(1))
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
}
