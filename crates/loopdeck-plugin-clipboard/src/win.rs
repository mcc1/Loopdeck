//! Win32 clipboard reads and writes plus the Ctrl+V keystroke.

/// What the clipboard holds right now.
#[derive(Debug, PartialEq, Eq)]
pub enum Content {
    Text(String),
    /// The registered "PNG" format.
    Png(Vec<u8>),
    /// `CF_DIB`, which Windows also provides for programs that copy a plain bitmap.
    Dib(Vec<u8>),
    /// Marked by the source app as not to be recorded (password managers do this).
    Private,
    /// Neither text nor a picture, or too large to keep.
    Other,
}

#[cfg(windows)]
mod imp {
    use std::mem::size_of;
    use std::thread;
    use std::time::Duration;

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY, VK_CONTROL, VK_V,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HMENU, HWND_MESSAGE, WINDOW_EX_STYLE, WS_OVERLAPPED,
    };

    use super::Content;
    use crate::model;

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIB: u32 = 8;
    /// Raw picture data above this is not read.
    const MAX_PICTURE_DATA: usize = 512 * 1024 * 1024;

    /// Open clipboard with an owner window (`SetClipboardData` needs one).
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
            for _ in 0..10 {
                if unsafe { OpenClipboard(owner) }.is_ok() {
                    return Ok(Self { owner });
                }
                thread::sleep(Duration::from_millis(20));
            }
            let _ = unsafe { DestroyWindow(owner) };
            Err("the clipboard is in use by another program".to_owned())
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let _ = unsafe { CloseClipboard() };
            let _ = unsafe { DestroyWindow(self.owner) };
        }
    }

    /// Changes whenever anything is copied; needs no open clipboard.
    pub fn sequence() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    fn format(name: PCWSTR) -> u32 {
        unsafe { RegisterClipboardFormatW(name) }
    }

    fn available(format: u32) -> bool {
        format != 0 && unsafe { IsClipboardFormatAvailable(format) }.is_ok()
    }

    /// Runs `f` on the bytes of one format of the open clipboard.
    fn with_data<T>(format: u32, f: impl FnOnce(*const u8, usize) -> T) -> Option<T> {
        let hglobal = HGLOBAL(unsafe { GetClipboardData(format) }.ok()?.0);
        let ptr = unsafe { GlobalLock(hglobal) } as *const u8;
        if ptr.is_null() {
            return None;
        }
        let out = f(ptr, unsafe { GlobalSize(hglobal) });
        let _ = unsafe { GlobalUnlock(hglobal) };
        Some(out)
    }

    fn read_open() -> Content {
        let excluded = available(format(w!("ExcludeClipboardContentFromMonitorProcessing")))
            || available(format(w!("Clipboard Viewer Ignore")));
        let flag_format = format(w!("CanIncludeInClipboardHistory"));
        let flag = if available(flag_format) {
            // An unreadable flag counts as "do not keep".
            Some(
                with_data(flag_format, |p, n| {
                    if n >= 4 { unsafe { p.cast::<u32>().read_unaligned() } } else { 0 }
                })
                .unwrap_or(0),
            )
        } else {
            None
        };
        if !model::may_record(excluded, flag) {
            return Content::Private;
        }
        // Text wins: spreadsheets and word processors add a picture of the copied text.
        if !available(CF_UNICODETEXT) {
            let bytes = |f| {
                with_data(f, |p, n| {
                    (n <= MAX_PICTURE_DATA).then(|| unsafe { std::slice::from_raw_parts(p, n) }.to_vec())
                })
                .flatten()
            };
            let png = format(w!("PNG"));
            return if available(png) {
                bytes(png).map_or(Content::Other, Content::Png)
            } else if available(CF_DIB) {
                bytes(CF_DIB).map_or(Content::Other, Content::Dib)
            } else {
                Content::Other
            };
        }
        with_data(CF_UNICODETEXT, |p, bytes| {
            let p = p.cast::<u16>();
            let max = bytes / 2;
            let mut len = 0;
            while len < max && unsafe { *p.add(len) } != 0 {
                len += 1;
                if len > model::MAX_TEXT_UNITS {
                    return Content::Other;
                }
            }
            Content::Text(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) }))
        })
        .unwrap_or(Content::Other)
    }

    /// Current content with the sequence number it belongs to.
    pub fn read() -> Result<(u32, Content), String> {
        let _session = Session::open()?;
        Ok((sequence(), read_open()))
    }

    fn set_data(format: u32, bytes: &[u8]) -> Result<(), String> {
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }.map_err(|e| format!("GlobalAlloc: {e}"))?;
        let ptr = unsafe { GlobalLock(hglobal) } as *mut u8;
        if ptr.is_null() {
            let _ = unsafe { GlobalFree(hglobal) };
            return Err("GlobalLock failed".to_owned());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            let _ = GlobalUnlock(hglobal);
        }
        if let Err(e) = unsafe { SetClipboardData(format, HANDLE(hglobal.0)) } {
            let _ = unsafe { GlobalFree(hglobal) };
            return Err(format!("SetClipboardData: {e}"));
        }
        // The system owns the memory now.
        Ok(())
    }

    /// Replaces the clipboard with these formats; returns the sequence number after the change.
    fn replace(formats: &[(u32, &[u8])]) -> Result<u32, String> {
        {
            let _session = Session::open()?;
            unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard: {e}"))?;
            for (format, bytes) in formats {
                set_data(*format, bytes)?;
            }
        }
        Ok(sequence())
    }

    pub fn set_text(text: &str) -> Result<u32, String> {
        let bytes: Vec<u8> = text.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
        replace(&[(CF_UNICODETEXT, &bytes)])
    }

    /// Offers the picture as PNG (keeps transparency) and as `CF_DIB` (what most programs read).
    pub fn set_picture(png: &[u8], dib: &[u8]) -> Result<u32, String> {
        replace(&[(format(w!("PNG")), png), (CF_DIB, dib)])
    }

    /// Sends Ctrl+V to the focused window.
    pub fn send_paste() -> Result<(), String> {
        let key = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() },
            },
        };
        let down = KEYBD_EVENT_FLAGS(0);
        let inputs = [
            key(VK_CONTROL, down),
            key(VK_V, down),
            key(VK_V, KEYEVENTF_KEYUP),
            key(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        if sent as usize == inputs.len() {
            Ok(())
        } else {
            Err(format!("SendInput sent {sent} of {} events", inputs.len()))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Content;

    pub fn sequence() -> u32 {
        0
    }

    pub fn read() -> Result<(u32, Content), String> {
        Ok((0, Content::Other))
    }

    pub fn set_text(_text: &str) -> Result<u32, String> {
        Err("clipboard access is only available on Windows".to_owned())
    }

    pub fn set_picture(_png: &[u8], _dib: &[u8]) -> Result<u32, String> {
        Err("clipboard access is only available on Windows".to_owned())
    }

    pub fn send_paste() -> Result<(), String> {
        Err("clipboard access is only available on Windows".to_owned())
    }
}

pub use imp::{read, send_paste, sequence, set_picture, set_text};
