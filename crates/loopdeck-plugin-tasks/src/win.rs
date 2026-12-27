//! Thin Win32 wrappers: enumerate Alt+Tab windows, fetch icons, activate and close windows.
//! All decision logic lives in `model` / `icon`; nothing here is exercised by unit tests.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::mem::size_of;

    use windows::core::{GUID, HSTRING};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, SIZE, WPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, SHGetPropertyStoreForWindow, PROPERTYKEY,
    };
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetClassLongPtrW, GetClassNameW, GetForegroundWindow,
        GetIconInfo, GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW,
        SendMessageTimeoutW, SetForegroundWindow, ShowWindow, GCLP_HICON, GCLP_HICONSM, GWL_EXSTYLE,
        GW_OWNER, HICON, ICONINFO, SMTO_ABORTIFHUNG, SMTO_BLOCK, SW_RESTORE, WM_CLOSE, WM_GETICON,
        WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    use crate::icon;
    use crate::model::{is_alt_tab_window, WindowAttrs, WindowEntry};

    fn hwnd_from(id: u64) -> HWND {
        HWND(id as usize as *mut c_void)
    }

    fn hwnd_id(h: HWND) -> u64 {
        h.0 as usize as u64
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

    fn class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        let n = unsafe { GetClassNameW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    fn is_cloaked(hwnd: HWND) -> bool {
        let mut cloaked: u32 = 0;
        let ok = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut c_void,
                size_of::<u32>() as u32,
            )
        };
        ok.is_ok() && cloaked != 0
    }

    fn attrs_of(hwnd: HWND, title: &str) -> WindowAttrs {
        let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        WindowAttrs {
            visible: unsafe { IsWindowVisible(hwnd) }.as_bool(),
            cloaked: is_cloaked(hwnd),
            has_title: !title.trim().is_empty(),
            ex_tool_window: ex & WS_EX_TOOLWINDOW.0 != 0,
            ex_app_window: ex & WS_EX_APPWINDOW.0 != 0,
            ex_no_activate: ex & WS_EX_NOACTIVATE.0 != 0,
            has_owner: unsafe { GetWindow(hwnd, GW_OWNER) }
                .map(|h| !h.0.is_null())
                .unwrap_or(false),
            own_process: pid == std::process::id(),
            class_name: class_name(hwnd),
        }
    }

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<HWND>);
        list.push(hwnd);
        BOOL(1)
    }

    /// Alt+Tab windows in z-order (top-most first).
    pub fn enumerate() -> Vec<WindowEntry> {
        let mut all: Vec<HWND> = Vec::new();
        let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut Vec<HWND> as isize)) };
        let fg = unsafe { GetForegroundWindow() };
        let mut out = Vec::new();
        for hwnd in all {
            // Cheap rejects first: most top-level windows are invisible helpers.
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                continue;
            }
            let title = window_title(hwnd);
            if !is_alt_tab_window(&attrs_of(hwnd, &title)) {
                continue;
            }
            out.push(WindowEntry {
                hwnd: hwnd_id(hwnd),
                title,
                foreground: hwnd == fg,
                minimized: unsafe { IsIconic(hwnd) }.as_bool(),
            });
        }
        out
    }

    pub fn window_exists(id: u64) -> bool {
        unsafe { IsWindow(hwnd_from(id)) }.as_bool()
    }

    fn icon_handle(hwnd: HWND) -> Option<HICON> {
        for kind in [1usize, 2, 0] {
            // ICON_BIG, ICON_SMALL2, ICON_SMALL; time-boxed so a hung app cannot stall us.
            let mut result = 0usize;
            let ok = unsafe {
                SendMessageTimeoutW(
                    hwnd,
                    WM_GETICON,
                    WPARAM(kind),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    100,
                    Some(&mut result),
                )
            };
            if ok.0 != 0 && result != 0 {
                return Some(HICON(result as *mut c_void));
            }
        }
        for idx in [GCLP_HICON, GCLP_HICONSM] {
            let h = unsafe { GetClassLongPtrW(hwnd, idx) };
            if h != 0 {
                return Some(HICON(h as *mut c_void));
            }
        }
        None
    }

    fn read_bitmap_bgra(hbm: HBITMAP, w: i32, h: i32) -> Option<Vec<u8>> {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let hdc = unsafe { GetDC(HWND::default()) };
        let lines = unsafe {
            GetDIBits(
                hdc,
                hbm,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };
        unsafe { ReleaseDC(HWND::default(), hdc) };
        (lines == h).then_some(buf)
    }

    /// PNG of the window's icon (shrunk to at most 64 px), if it has a colour icon.
    /// Store apps (Calculator, Settings) have no window icon; theirs comes from the app itself.
    pub fn window_icon_png(id: u64) -> Option<Vec<u8>> {
        let hwnd = hwnd_from(id);
        win32_icon_png(hwnd).or_else(|| store_app_icon_png(hwnd))
    }

    fn bitmap_size(hbm: HBITMAP) -> Option<(i32, i32)> {
        let mut bm = BITMAP::default();
        let got = unsafe {
            GetObjectW(
                HGDIOBJ(hbm.0),
                size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut BITMAP as *mut c_void),
            )
        };
        (got != 0 && bm.bmWidth > 0 && bm.bmHeight > 0).then_some((bm.bmWidth, bm.bmHeight))
    }

    /// `System.AppUserModel.ID`, which Store app windows carry as a window property.
    fn app_user_model_id(hwnd: HWND) -> Option<String> {
        const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
            fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
            pid: 5,
        };
        let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd) }.ok()?;
        let id = unsafe { store.GetValue(&PKEY_APP_USER_MODEL_ID) }.ok()?.to_string();
        (!id.is_empty()).then_some(id)
    }

    fn store_app_icon_png(hwnd: HWND) -> Option<Vec<u8>> {
        // Repeated calls on this thread are harmless and only report "already initialized".
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let path = HSTRING::from(format!("shell:AppsFolder\\{}", app_user_model_id(hwnd)?));
        let factory: IShellItemImageFactory =
            unsafe { SHCreateItemFromParsingName(&path, None) }.ok()?;
        let edge = icon::MAX_EDGE as i32;
        let hbm = unsafe { factory.GetImage(SIZE { cx: edge, cy: edge }, SIIGBF_ICONONLY) }.ok()?;
        let png = bitmap_size(hbm).and_then(|(w, h)| {
            let mut bgra = read_bitmap_bgra(hbm, w, h)?;
            icon::unpremultiply(&mut bgra);
            icon::encode_icon_png(w as u32, h as u32, icon::bgra_to_rgba(&bgra, None))
        });
        let _ = unsafe { DeleteObject(HGDIOBJ(hbm.0)) };
        png
    }

    fn win32_icon_png(hwnd: HWND) -> Option<Vec<u8>> {
        let hicon = icon_handle(hwnd)?;
        let mut info = ICONINFO::default();
        unsafe { GetIconInfo(hicon, &mut info) }.ok()?;
        let result = (|| {
            if info.hbmColor.is_invalid() {
                return None; // monochrome icon: not worth drawing
            }
            let (w, h) = bitmap_size(info.hbmColor)?;
            let color = read_bitmap_bgra(info.hbmColor, w, h)?;
            let mask = if info.hbmMask.is_invalid() {
                None
            } else {
                read_bitmap_bgra(info.hbmMask, w, h)
            };
            let rgba = icon::bgra_to_rgba(&color, mask.as_deref());
            icon::encode_icon_png(w as u32, h as u32, rgba)
        })();
        unsafe {
            if !info.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
            }
            if !info.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            }
        }
        result
    }

    /// Restores (if minimized) and foregrounds a window, borrowing the foreground thread's input
    /// queue the same way the runtime's `focus_window` does.
    pub fn activate(id: u64) -> Result<(), String> {
        let hwnd = hwnd_from(id);
        if !unsafe { IsWindow(hwnd) }.as_bool() {
            return Err("window no longer exists".to_owned());
        }
        if unsafe { IsIconic(hwnd) }.as_bool() {
            let _ = unsafe { ShowWindow(hwnd, SW_RESTORE) };
        }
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
            Err("SetForegroundWindow refused".to_owned())
        }
    }

    /// Asks the window to close (`WM_CLOSE`, the same as its close button).
    pub fn close(id: u64) -> Result<(), String> {
        let hwnd = hwnd_from(id);
        if !unsafe { IsWindow(hwnd) }.as_bool() {
            return Err("window no longer exists".to_owned());
        }
        unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) }.map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
mod imp {
    use crate::model::WindowEntry;

    pub fn enumerate() -> Vec<WindowEntry> {
        Vec::new()
    }
    pub fn window_exists(_id: u64) -> bool {
        false
    }
    pub fn window_icon_png(_id: u64) -> Option<Vec<u8>> {
        None
    }
    pub fn activate(_id: u64) -> Result<(), String> {
        Err("windows only".to_owned())
    }
    pub fn close(_id: u64) -> Result<(), String> {
        Err("windows only".to_owned())
    }
}

pub use imp::{activate, close, enumerate, window_exists, window_icon_png};
