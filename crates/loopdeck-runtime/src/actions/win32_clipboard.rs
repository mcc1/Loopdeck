//! Thin Win32 clipboard access (`CF_UNICODETEXT` only) for `builtin.clipboard.transform` and
//! clipboard-based `builtin.key.text`. Text transforms live in `text_ops` and are pure.

#[cfg(windows)]
mod imp {
    use std::thread;
    use std::time::Duration;

    use windows::core::w;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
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

    pub fn get_text() -> Result<Option<String>, String> {
        let _session = Session::open()?;
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
            return Ok(None);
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
        Ok(Some(text))
    }

    pub fn set_text(text: &str) -> Result<(), String> {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = units.len() * 2;
        let _session = Session::open()?;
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
        unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard: {e}"))?;
        if let Err(e) = unsafe { SetClipboardData(CF_UNICODETEXT, HANDLE(hglobal.0)) } {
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

    pub fn get_text() -> Result<Option<String>, String> {
        Err(UNSUPPORTED.to_owned())
    }

    pub fn set_text(_text: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }

    pub fn clear() -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
}

pub use imp::{clear, get_text, set_text};
