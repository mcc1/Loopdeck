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
        BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowLongW, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow,
        ShowWindow, GWL_EXSTYLE, SW_RESTORE, WS_EX_TOOLWINDOW,
    };

    use super::{process_name_matches, title_contains};

    /// Returns the executable basename (e.g., `"Code.exe"`) of the current foreground window.
    pub fn foreground_process_name() -> Option<String> {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        process_basename(pid)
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

    /// Brings the first (top-most in Z-order) visible window of `process` whose title contains
    /// `title_contains` to the foreground, restoring it if minimized.
    pub fn focus_window(process: &str, title_contains: &str) -> Result<(), String> {
        let mut search = Search {
            process,
            title: title_contains,
            found: None,
        };
        // EnumWindows reports an error when the callback stops early; the result is in `found`.
        let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut search as *mut Search as isize)) };
        let hwnd = search.found.ok_or_else(|| {
            if title_contains.is_empty() {
                format!("no visible window found for process '{process}'")
            } else {
                format!("no visible window found for process '{process}' with title containing '{title_contains}'")
            }
        })?;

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

    pub fn focus_window(_process: &str, _title_contains: &str) -> Result<(), String> {
        Err("window focusing is only available on Windows".to_owned())
    }
}

pub use imp::{focus_window, foreground_process_name};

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
}
