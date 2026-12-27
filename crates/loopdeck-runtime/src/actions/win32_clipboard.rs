//! Thin Win32 clipboard access (`CF_UNICODETEXT` only) for `builtin.clipboard.transform` and
//! clipboard-based `builtin.key.text`. Text transforms live in `text_ops` and are pure.
//!
//! Password managers mark what they copy as private so clipboard histories skip it. Rewriting the
//! clipboard drops that mark, so callers read it with the text and pass it back to `set_text`.

#[cfg(windows)]
mod imp {
    use std::thread;
    use std::time::Duration;

    use windows::core::w;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HMENU, HWND_MESSAGE, WINDOW_EX_STYLE, WS_OVERLAPPED,
    };

    const CF_UNICODETEXT: u32 = 13;

    /// Owns a message-only window: `SetClipboardData` fails after `EmptyClipboard` when the
    /// clipboard was opened without an owner window.
    struct Session {
        owner: HWND,
    }

    impl Session {
        fn open() -> Result<Self, String> {
            let owner = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    HMENU::default(),
                    HINSTANCE::default(),
                    None,
                )
            }
            .map_err(|e| format!("CreateWindowExW(clipboard owner): {e}"))?;

            // Another process may hold the clipboard for a few milliseconds.
            let mut last = String::new();
            for _ in 0..10 {
                match unsafe { OpenClipboard(owner) } {
                    Ok(()) => return Ok(Self { owner }),
                    Err(e) => {
                        last = e.to_string();
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            }
            let _ = unsafe { DestroyWindow(owner) };
            Err(format!("OpenClipboard: {last}"))
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let _ = unsafe { CloseClipboard() };
            let _ = unsafe { DestroyWindow(self.owner) };
        }
    }

    fn exclude_format() -> u32 {
        unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) }
    }

    /// Whether the open clipboard asks history tools to skip it.
    fn is_private() -> bool {
        let available = |f: u32| f != 0 && unsafe { IsClipboardFormatAvailable(f) }.is_ok();
        if available(exclude_format()) || available(unsafe { RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")) }) {
            return true;
        }
        let flag = unsafe { RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")) };
        if !available(flag) {
            return false;
        }
        // A DWORD: 0 means "keep out of the history". Unreadable counts as 0.
        let Ok(handle) = (unsafe { GetClipboardData(flag) }) else {
            return true;
        };
        let hglobal = HGLOBAL(handle.0);
        let ptr = unsafe { GlobalLock(hglobal) } as *const u32;
        if ptr.is_null() {
            return true;
        }
        let private = unsafe { GlobalSize(hglobal) } < 4 || unsafe { ptr.read_unaligned() } == 0;
        let _ = unsafe { GlobalUnlock(hglobal) };
        private
    }

    /// The clipboard text, and whether the clipboard is marked private.
    pub fn get_text() -> Result<(Option<String>, bool), String> {
        let _session = Session::open()?;
        let private = is_private();
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
            return Ok((None, private));
        }
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) }
            .map_err(|e| format!("GetClipboardData: {e}"))?;
        let hglobal = HGLOBAL(handle.0);
        let ptr = unsafe { GlobalLock(hglobal) } as *const u16;
        if ptr.is_null() {
            return Err("GlobalLock(clipboard) failed".to_owned());
        }
        let max_units = unsafe { GlobalSize(hglobal) } / 2;
        let mut len = 0usize;
        while len < max_units && unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) });
        let _ = unsafe { GlobalUnlock(hglobal) };
        Ok((Some(text), private))
    }

    /// Replaces the clipboard with `text`; `private` keeps it out of clipboard histories.
    pub fn set_text(text: &str, private: bool) -> Result<(), String> {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let _session = Session::open()?;
        unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard: {e}"))?;
        if private {
            // Any content works for this format. Set first: text is never there without the mark.
            set_data(exclude_format(), &[0, 0])?;
        }
        set_data(CF_UNICODETEXT, &units)
    }

    fn set_data(format: u32, units: &[u16]) -> Result<(), String> {
        let bytes = units.len() * 2;
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }
            .map_err(|e| format!("GlobalAlloc: {e}"))?;
        let ptr = unsafe { GlobalLock(hglobal) } as *mut u16;
        if ptr.is_null() {
            let _ = unsafe { GlobalFree(hglobal) };
            return Err("GlobalLock(new clipboard buffer) failed".to_owned());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
            let _ = GlobalUnlock(hglobal);
        }
        if let Err(e) = unsafe { SetClipboardData(format, HANDLE(hglobal.0)) } {
            let _ = unsafe { GlobalFree(hglobal) };
            return Err(format!("SetClipboardData: {e}"));
        }
        // The system owns the memory now.
        Ok(())
    }

    pub fn clear() -> Result<(), String> {
        let _session = Session::open()?;
        unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard: {e}"))
    }
}

#[cfg(not(windows))]
mod imp {
    const UNSUPPORTED: &str = "clipboard access is only available on Windows";

    pub fn get_text() -> Result<(Option<String>, bool), String> {
        Err(UNSUPPORTED.to_owned())
    }

    pub fn set_text(_text: &str, _private: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }

    pub fn clear() -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
}

pub use imp::{clear, get_text, set_text};
