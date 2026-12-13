//! System launchers and session actions (`builtin.sys.launch`, `open_url`, `open_path`,
//! `open_uri`, `lock_workstation`) plus the local clock used by `builtin.key.text` variables.

use super::text_ops::LocalTime;

use std::process::{Command, Stdio};

/// Spawns a local executable without waiting for it to exit.
pub fn launch_program(program: &str, args: &[String], cwd: Option<&str>) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to launch '{program}': {e}"))
}

/// Opens a URL using the operating system default handler.
pub fn open_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(format!("open_url only accepts http:// or https:// URLs: {trimmed}"));
    }
    open_with_shell(trimmed)
}

/// Opens a local file or folder path using the operating system default handler.
pub fn open_path(path: &str) -> Result<(), String> {
    open_with_shell(path)
}

/// URI schemes `builtin.sys.open_uri` may hand to the shell (everything else is rejected).
pub const OPEN_URI_ALLOWED_SCHEMES: [&str; 4] = ["ms-settings:", "ms-screenclip:", "shell:", "calculator:"];

/// Checks `uri` against the allow-list (case-insensitive scheme, no control characters) and
/// returns the trimmed value.
pub fn check_open_uri(uri: &str) -> Result<&str, String> {
    let trimmed = uri.trim();
    if trimmed.chars().any(char::is_control) {
        return Err("open_uri value contains control characters".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if OPEN_URI_ALLOWED_SCHEMES.iter().any(|s| lower.starts_with(s)) {
        Ok(trimmed)
    } else {
        Err(format!(
            "open_uri only accepts these schemes: {}; got '{trimmed}'",
            OPEN_URI_ALLOWED_SCHEMES.join(", ")
        ))
    }
}

/// Opens an allow-listed non-http URI (`ms-settings:`, `ms-screenclip:`, `shell:`, `calculator:`).
pub fn open_uri(uri: &str) -> Result<(), String> {
    open_with_shell(check_open_uri(uri)?)
}

/// Locks the interactive session (same as Win+L).
#[cfg(windows)]
pub fn lock_workstation() -> Result<(), String> {
    use windows::Win32::System::Shutdown::LockWorkStation;
    unsafe { LockWorkStation() }.map_err(|e| format!("LockWorkStation: {e}"))
}

#[cfg(not(windows))]
pub fn lock_workstation() -> Result<(), String> {
    Err("LockWorkStation is only available on Windows".to_owned())
}

/// Reads the local wall clock.
#[cfg(windows)]
pub fn local_time() -> Result<LocalTime, String> {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    Ok(LocalTime {
        year: st.wYear,
        month: st.wMonth,
        day: st.wDay,
        weekday: st.wDayOfWeek,
        hour: st.wHour,
        minute: st.wMinute,
        second: st.wSecond,
    })
}

#[cfg(not(windows))]
pub fn local_time() -> Result<LocalTime, String> {
    Err("local time lookup is only available on Windows".to_owned())
}

#[cfg(windows)]
fn open_with_shell(target: &str) -> Result<(), String> {
    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    // ShellExecuteW takes the target verbatim (no cmd.exe), so `&` in URLs is not special.
    let file = HSTRING::from(target);
    let result = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            &file,
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // Per the Win32 docs, values greater than 32 mean success.
    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!("failed to open '{target}': ShellExecuteW returned {code}"));
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_with_shell(target: &str) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to open '{target}': {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_url_rejects_non_http_schemes() {
        assert!(open_url("file:///C:/Windows/notepad.exe").is_err());
        assert!(open_url("calc.exe").is_err());
    }

    #[test]
    fn open_uri_accepts_only_allow_listed_schemes() {
        assert_eq!(check_open_uri(" ms-settings:display "), Ok("ms-settings:display"));
        assert_eq!(check_open_uri("MS-SCREENCLIP:"), Ok("MS-SCREENCLIP:"));
        assert!(check_open_uri("shell:Downloads").is_ok());
        assert!(check_open_uri("calculator:").is_ok());
        for bad in [
            "https://example.com",
            "file:///C:/Windows/notepad.exe",
            "calc.exe",
            "ms-settings",
            "javascript:alert(1)",
            "ms-settings:\nx",
            "",
        ] {
            assert!(check_open_uri(bad).is_err(), "{bad}");
        }
    }
}
