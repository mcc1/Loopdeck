//! Win32 foreground window process lookup (automatic profile switching) and window focusing.

/// True when `actual` (an exe basename such as `Code.exe`) matches `target`; case-insensitive,
/// and a missing `.exe` suffix on either side is ignored.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn process_name_matches(target: &str, actual: &str) -> bool {
    let norm = |s: &str| {
        let lower = s.trim().to_ascii_lowercase();
        lower.strip_suffix(".exe").map(str::to_owned).unwrap_or(lower)
    };
    let target = norm(target);
    !target.is_empty() && target == norm(actual)
}

/// True when `title` contains `needle` (case-insensitive); an empty needle matches anything.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn title_contains(title: &str, needle: &str) -> bool {
    needle.is_empty() || title.to_lowercase().contains(&needle.to_lowercase())
}

/// Host process that owns the top-level window of every UWP app.
const APPLICATION_FRAME_HOST: &str = "ApplicationFrameHost.exe";

/// True when `name` is the UWP frame host (`ApplicationFrameHost.exe`), whose top-level window
/// hides the real app process in a child window.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_application_frame_host(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case(APPLICATION_FRAME_HOST)
}

/// First process id in `child_pids` that differs from the frame host's own `host_pid`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn pick_real_app_pid(host_pid: u32, child_pids: &[u32]) -> Option<u32> {
    child_pids.iter().copied().find(|&pid| pid != 0 && pid != host_pid)
}

/// Executable basename of `program`, accepting `/` and `\` separators on any platform
/// (`C:\Tools\app.exe` -> `app.exe`).
pub(crate) fn exe_basename(program: &str) -> &str {
    let trimmed = program.trim().trim_matches('"');
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, MAX_PATH};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumChildWindows, EnumWindows, GetForegroundWindow, GetWindowLongW, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow,
        ShowWindow, GWL_EXSTYLE, SW_RESTORE, WS_EX_TOOLWINDOW,
    };

    use super::{
        is_application_frame_host, pick_real_app_pid, process_name_matches, title_contains,
    };

    /// Returns the executable basename (e.g., `"Code.exe"`) of the current foreground window.
    pub fn foreground_process_name() -> Option<String> {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return None;
        }
        window_process_name(hwnd)
    }

    /// The programs with a window the user can switch to, each once, named as
    /// [`foreground_process_name`] names them.
    pub fn window_process_names() -> Vec<String> {
        let mut windows: Vec<HWND> = Vec::new();
        let _ = unsafe { EnumWindows(Some(collect_window), LPARAM(&mut windows as *mut Vec<HWND> as isize)) };
        let mut names: Vec<String> = windows.into_iter().filter_map(window_process_name).collect();
        names.sort_by_key(|name| name.to_lowercase());
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        names
    }

    unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let tool = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        if IsWindowVisible(hwnd).as_bool() && !tool && GetWindowTextLengthW(hwnd) > 0 {
            (*(lparam.0 as *mut Vec<HWND>)).push(hwnd);
        }
        BOOL(1)
    }

    fn window_process_name(hwnd: HWND) -> Option<String> {
        let mut pid: u32 = 0;
        let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let host = process_basename(pid)?;
        if is_application_frame_host(&host) {
            // UWP apps are hosted by ApplicationFrameHost.exe; the real app owns a child window.
            if let Some(real) = uwp_app_process(hwnd, pid) {
                return Some(real);
            }
        }
        Some(host)
    }

    unsafe extern "system" fn collect_child_pid(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let pids = &mut *(lparam.0 as *mut Vec<u32>);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pids.push(pid);
        BOOL(1)
    }

    /// Process basename of the first child window of `frame` owned by a process other than the
    /// frame host (`host_pid`).
    fn uwp_app_process(frame: HWND, host_pid: u32) -> Option<String> {
        let mut pids: Vec<u32> = Vec::new();
        let _ = unsafe {
            EnumChildWindows(frame, Some(collect_child_pid), LPARAM(&mut pids as *mut Vec<u32> as isize))
        };
        process_basename(pick_real_app_pid(host_pid, &pids)?)
    }

    fn process_basename(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        };
        let _ = unsafe { CloseHandle(handle) };
        ok.ok()?;

        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }

    fn window_title(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..copied.max(0) as usize])
    }

    struct Search<'a> {
        process: &'a str,
        title: &'a str,
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = &mut *(lparam.0 as *mut Search);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        // Skip tool windows (tray helpers, tooltips) and untitled windows.
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return BOOL(1);
        }
        let title = window_title(hwnd);
        if title.is_empty() || !title_contains(&title, search.title) {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        match process_basename(pid) {
            Some(name) if process_name_matches(search.process, &name) => {
                search.found = Some(hwnd);
                BOOL(0) // stop enumeration
            }
            _ => BOOL(1),
        }
    }

    fn find_window(process: &str, title_contains: &str) -> Option<HWND> {
        let mut search = Search {
            process,
            title: title_contains,
            found: None,
        };
        // EnumWindows reports an error when the callback stops early; the result is in `found`.
        let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut search as *mut Search as isize)) };
        search.found
    }

    /// Focuses a visible window of `process` when one exists: `Ok(true)` when focused,
    /// `Ok(false)` when the process has no visible window, `Err` when Windows refused the focus.
    pub fn focus_if_running(process: &str) -> Result<bool, String> {
        match find_window(process, "") {
            Some(hwnd) => bring_to_front(hwnd, process).map(|()| true),
            None => Ok(false),
        }
    }

    /// Brings the first (top-most in Z-order) visible window of `process` whose title contains
    /// `title_contains` to the foreground, restoring it if minimized.
    pub fn focus_window(process: &str, title_contains: &str) -> Result<(), String> {
        let hwnd = find_window(process, title_contains).ok_or_else(|| {
            if title_contains.is_empty() {
                format!("no visible window found for process '{process}'")
            } else {
                format!("no visible window found for process '{process}' with title containing '{title_contains}'")
            }
        })?;
        bring_to_front(hwnd, process)
    }

    fn bring_to_front(hwnd: HWND, process: &str) -> Result<(), String> {
        if unsafe { IsIconic(hwnd) }.as_bool() {
            let _ = unsafe { ShowWindow(hwnd, SW_RESTORE) };
        }
        // Windows only lets the foreground thread hand over focus: borrow its input queue.
        let fg = unsafe { GetForegroundWindow() };
        let fg_thread = unsafe { GetWindowThreadProcessId(fg, None) };
        let me = unsafe { GetCurrentThreadId() };
        let attached = fg_thread != 0
            && fg_thread != me
            && unsafe { AttachThreadInput(me, fg_thread, true) }.as_bool();
        let _ = unsafe { BringWindowToTop(hwnd) };
        let ok = unsafe { SetForegroundWindow(hwnd) }.as_bool();
        if attached {
            let _ = unsafe { AttachThreadInput(me, fg_thread, false) };
        }
        if ok {
            Ok(())
        } else {
            Err(format!("SetForegroundWindow refused for process '{process}'"))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn foreground_process_name() -> Option<String> {
        None
    }

    pub fn window_process_names() -> Vec<String> {
        Vec::new()
    }

    pub fn focus_window(_process: &str, _title_contains: &str) -> Result<(), String> {
        Err("window focusing is only available on Windows".to_owned())
    }

    pub fn focus_if_running(_process: &str) -> Result<bool, String> {
        Ok(false)
    }
}

pub use imp::{focus_if_running, focus_window, foreground_process_name, window_process_names};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_names_match_case_insensitively_with_optional_exe() {
        assert!(process_name_matches("code.exe", "Code.exe"));
        assert!(process_name_matches("Code", "CODE.EXE"));
        assert!(process_name_matches(" chrome.exe ", "chrome"));
        assert!(!process_name_matches("code", "code-insiders.exe"));
        assert!(!process_name_matches("", ""));
    }

    #[test]
    fn title_filter_is_case_insensitive_substring() {
        assert!(title_contains("README.md - Visual Studio Code", "visual studio"));
        assert!(title_contains("anything", ""));
        assert!(!title_contains("Notepad", "word"));
    }

    #[test]
    fn uwp_frame_host_is_detected_and_real_app_pid_skips_the_host() {
        assert!(is_application_frame_host("ApplicationFrameHost.exe"));
        assert!(is_application_frame_host(" applicationframehost.EXE "));
        assert!(!is_application_frame_host("CalculatorApp.exe"));
        assert_eq!(pick_real_app_pid(10, &[10, 0, 42, 77]), Some(42));
        assert_eq!(pick_real_app_pid(10, &[10, 10]), None);
        assert_eq!(pick_real_app_pid(10, &[]), None);
    }

    #[test]
    fn exe_basename_handles_both_separators_and_quotes() {
        assert_eq!(exe_basename(r"C:\Program Files\App\app.exe"), "app.exe");
        assert_eq!(exe_basename("/usr/bin/tool"), "tool");
        assert_eq!(exe_basename("\"C:\\x\\calc.exe\""), "calc.exe");
        assert_eq!(exe_basename("notepad"), "notepad");
    }
}
