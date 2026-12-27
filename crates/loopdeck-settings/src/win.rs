//! The few things asked of Windows directly.

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{GetLastError, BOOL, ERROR_ALREADY_EXISTS, HWND, LPARAM};
use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetPropW, GetWindowThreadProcessId, IsIconic, SetForegroundWindow, SetPropW,
    ShowWindow, SW_RESTORE,
};

use crate::catalog::Lang;

pub fn language() -> Lang {
    let mut buffer = vec![0u16; 1024];
    let (mut count, mut units) = (0, buffer.len() as u32);
    let read = unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, PWSTR(buffer.as_mut_ptr()), &mut units)
    };
    let tags = String::from_utf16_lossy(&buffer).to_ascii_lowercase();
    match tags.split('\0').next() {
        Some(tag) if read.is_ok() && tag.starts_with("zh") => Lang::Zh,
        _ => Lang::En,
    }
}

pub fn is_down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
}

pub fn has_focus() -> bool {
    let mut owner = 0;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut owner));
        owner == GetCurrentProcessId()
    }
}

/// The name both the mutex and the window of one configuration carry.
fn instance_name(config: &std::path::Path) -> HSTRING {
    let path = config.canonicalize().unwrap_or_else(|_| config.to_owned());
    let text = path.to_string_lossy().to_lowercase();
    // FNV-1a: stable between versions, and short enough for a mutex name.
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    HSTRING::from(format!("LoopdeckSettings-{hash:016x}"))
}

/// Claims the configuration for this window. When another window has it, that one comes to the
/// front and the result is false.
pub fn claim(config: &std::path::Path) -> bool {
    let name = instance_name(config);
    unsafe {
        // Kept open until the process ends.
        let mutex = CreateMutexW(None, false, &name);
        if mutex.is_err() || GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        let _ = EnumWindows(Some(raise_if_named), LPARAM(&name as *const HSTRING as isize));
    }
    false
}

unsafe extern "system" fn raise_if_named(window: HWND, name: LPARAM) -> BOOL {
    let name = unsafe { &*(name.0 as *const HSTRING) };
    unsafe {
        if GetPropW(window, name).is_invalid() {
            return true.into();
        }
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        let _ = SetForegroundWindow(window);
    }
    false.into()
}

/// Lets a later start find this window, which is in front when it opens.
pub fn mark_window(config: &std::path::Path) -> bool {
    has_focus()
        && unsafe {
            let window = GetForegroundWindow();
            SetPropW(window, &instance_name(config), windows::Win32::Foundation::HANDLE(window.0)).is_ok()
        }
}
