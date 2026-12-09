//! System launchers (`builtin.sys.launch`, `builtin.sys.open_url`, `builtin.sys.open_path`).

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

#[cfg(windows)]
fn open_with_shell(target: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    Command::new("cmd")
        .args(["/C", "start", "", target])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to open '{target}': {e}"))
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
