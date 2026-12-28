mod locale;

use std::cell::OnceCell;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};

use tracing::warn;
use windows::core::{w, Error, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::{Shell::*, WindowsAndMessaging::*};

use locale::MenuLanguage;

const ICON_MESSAGE: u32 = WM_APP + 1;
const REMIND_PORT_IN_USE: u32 = WM_APP + 2;
const TELL_RESTARTED: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;
const ICON_RETRY_TIMER: usize = 1;
const ICON_RETRY_MS: u32 = 2000;
const OPEN_CONFIG: usize = 1;
const RELOAD: usize = 2;
const TOGGLE_PAUSE: usize = 3;
const EXIT: usize = 4;
const OPEN_SETTINGS: usize = 5;
const FIRST_PLUGIN_ACTION: usize = 100;
const TRAY_ICON_SIZE: usize = include_bytes!("../assets/tray-icon.png").len();

// CreateIconFromResourceEx requires DWORD-aligned resource bytes.
#[repr(align(4))]
struct TrayIconBytes([u8; TRAY_ICON_SIZE]);
static TRAY_ICON_PNG: TrayIconBytes = TrayIconBytes(*include_bytes!("../assets/tray-icon.png"));

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Waiting,
    /// LogiPluginService has the serial port open.
    PortInUse,
    Connected,
    Paused,
}

pub enum TrayCommand {
    OpenSettings,
    OpenConfig,
    Reload,
    TogglePause,
    Exit,
    PluginAction(usize),
}

pub struct Tray {
    hwnd: isize,
    worker: Option<JoinHandle<()>>,
    commands: mpsc::Receiver<TrayCommand>,
    status: Arc<Mutex<TrayStatus>>,
    plugin_actions: Arc<Mutex<Vec<String>>>,
}

impl Tray {
    pub fn start(plugin_actions: Vec<String>) -> Result<Self, String> {
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (commands_tx, commands) = mpsc::channel();
        let status = Arc::new(Mutex::new(TrayStatus::Waiting));
        let ui_status = Arc::clone(&status);
        let plugin_actions = Arc::new(Mutex::new(plugin_actions));
        let ui_actions = Arc::clone(&plugin_actions);
        let worker = thread::Builder::new()
            .name("windows-tray".into())
            .spawn(
                move || match create_window(commands_tx, ui_status, ui_actions) {
                    Ok(hwnd) => {
                        if started_tx.send(Ok(hwnd.0 as isize)).is_err() {
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                            return;
                        }
                        let mut message = MSG::default();
                        unsafe {
                            loop {
                                match GetMessageW(&mut message, None, 0, 0).0 {
                                    -1 => {
                                        warn!("tray message loop failed: {}", Error::from_win32());
                                        let _ = DestroyWindow(hwnd);
                                        break;
                                    }
                                    0 => break,
                                    _ => {
                                        DispatchMessageW(&message);
                                    }
                                }
                            }
                        }
                    }
                    Err(error) => {
                        let _ = started_tx.send(Err(error));
                    }
                },
            )
            .map_err(|err| format!("failed to spawn tray thread: {err}"))?;
        let hwnd = started_rx
            .recv()
            .map_err(|err| format!("tray startup did not finish: {err}"))??;
        Ok(Self {
            hwnd,
            worker: Some(worker),
            commands,
            status,
            plugin_actions,
        })
    }

    /// Replaces the plugin command entries shown in the menu (hot reload of `[[ipc.tray_actions]]`).
    pub fn set_plugin_actions(&self, labels: Vec<String>) {
        *self.plugin_actions.lock().unwrap() = labels;
    }

    pub fn next_command(&self) -> Option<TrayCommand> {
        self.commands.try_recv().ok()
    }

    pub fn set_status(&self, status: TrayStatus) {
        *self.status.lock().unwrap() = status;
    }

    /// Shows a Windows notification asking the user to close LogiPluginService.
    pub fn remind_port_in_use(&self) {
        self.set_status(TrayStatus::PortInUse);
        unsafe {
            let _ = PostMessageW(HWND(self.hwnd as _), REMIND_PORT_IN_USE, WPARAM(0), LPARAM(0));
        }
    }

    /// Shows a Windows notification that Loopdeck had crashed and is running again.
    pub fn tell_restarted(&self) {
        unsafe {
            let _ = PostMessageW(HWND(self.hwnd as _), TELL_RESTARTED, WPARAM(0), LPARAM(0));
        }
    }

    pub fn owns_foreground(&self) -> bool {
        unsafe { GetForegroundWindow().0 as isize == self.hwnd }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(HWND(self.hwnd as _), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct WindowState {
    commands: mpsc::Sender<TrayCommand>,
    status: Arc<Mutex<TrayStatus>>,
    taskbar_created: u32,
    icon: HICON,
    plugin_actions: Arc<Mutex<Vec<String>>>,
}

impl Drop for WindowState {
    fn drop(&mut self) {
        // The window removes the notification icon before the tray thread exits.
        unsafe {
            let _ = DestroyIcon(self.icon);
        }
    }
}

thread_local! {
    static WINDOW_STATE: OnceCell<WindowState> = const { OnceCell::new() };
}

fn create_window(
    commands: mpsc::Sender<TrayCommand>,
    status: Arc<Mutex<TrayStatus>>,
    plugin_actions: Arc<Mutex<Vec<String>>>,
) -> Result<HWND, String> {
    unsafe {
        let instance = HINSTANCE(
            GetModuleHandleW(None)
                .map_err(|err| format!("failed to get tray module: {err}"))?
                .0,
        );
        let class_name = w!("LoopdeckTray");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!(
                "failed to register tray window: {}",
                Error::from_win32()
            ));
        }
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        let icon =
            CreateIconFromResourceEx(&TRAY_ICON_PNG.0, true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR)
                .map_err(|err| format!("failed to load Loopdeck tray icon: {err}"))?;
        WINDOW_STATE.with(|cell| {
            cell.get_or_init(|| WindowState {
                commands,
                status,
                taskbar_created,
                icon,
                plugin_actions,
            });
        });
        // A hidden top-level window receives Explorer's TaskbarCreated broadcast.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            w!("Loopdeck"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )
        .map_err(|err| format!("failed to create tray window: {err}"))?;
        // At sign-in the taskbar may not exist yet or be too busy to answer.
        if let Err(error) = add_icon(hwnd, icon) {
            warn!("{error}; trying again until it works");
            SetTimer(hwnd, ICON_RETRY_TIMER, ICON_RETRY_MS, None);
        }
        Ok(hwnd)
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        ..Default::default()
    }
}

fn add_icon(hwnd: HWND, handle: HICON) -> Result<(), String> {
    let mut icon = icon_data(hwnd);
    icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    icon.uCallbackMessage = ICON_MESSAGE;
    icon.hIcon = handle;
    for (slot, unit) in icon.szTip.iter_mut().zip("Loopdeck".encode_utf16()) {
        *slot = unit;
    }
    unsafe {
        if !Shell_NotifyIconW(NIM_ADD, &icon).as_bool() {
            // After a timeout the icon can exist anyway, and a second NIM_ADD would then fail.
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon);
            return Err("Windows could not add the Loopdeck notification icon".into());
        }
        icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if !Shell_NotifyIconW(NIM_SETVERSION, &icon).as_bool() {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon);
            return Err("Windows could not set the Loopdeck notification icon version".into());
        }
    }
    Ok(())
}

fn notice(hwnd: HWND, title: PCWSTR, help: PCWSTR) -> NOTIFYICONDATAW {
    let mut icon = icon_data(hwnd);
    icon.uFlags = NIF_INFO;
    icon.dwInfoFlags = NIIF_WARNING;
    // The last unit stays 0.
    unsafe {
        for (slot, unit) in icon.szInfoTitle[..63].iter_mut().zip(title.as_wide()) {
            *slot = *unit;
        }
        for (slot, unit) in icon.szInfo[..255].iter_mut().zip(help.as_wide()) {
            *slot = *unit;
        }
    }
    icon
}

fn show_notice(hwnd: HWND, title: PCWSTR, help: PCWSTR) {
    if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &notice(hwnd, title, help)) }.as_bool() {
        warn!("Windows could not show a notification");
    }
}

fn show_port_in_use(hwnd: HWND) {
    let text = MenuLanguage::windows_preference().text();
    show_notice(hwnd, text.in_use, text.in_use_help);
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        ICON_MESSAGE if lparam.0 as u16 == WM_CONTEXTMENU as u16 => {
            WINDOW_STATE.with(|cell| {
                if let Some(state) = cell.get() {
                    if let Err(err) = show_menu(hwnd, state) {
                        warn!("failed to show tray menu: {err}");
                    }
                }
            });
            LRESULT(0)
        }
        WM_COMMAND if lparam.0 == 0 => {
            let handled = WINDOW_STATE.with(|cell| {
                let Some(state) = cell.get() else {
                    return false;
                };
                let command = match wparam.0 {
                    OPEN_SETTINGS => TrayCommand::OpenSettings,
                    OPEN_CONFIG => TrayCommand::OpenConfig,
                    RELOAD => TrayCommand::Reload,
                    TOGGLE_PAUSE => TrayCommand::TogglePause,
                    EXIT => TrayCommand::Exit,
                    id if (FIRST_PLUGIN_ACTION..=u16::MAX as usize).contains(&id)
                        && id - FIRST_PLUGIN_ACTION < state.plugin_actions.lock().unwrap().len() =>
                    {
                        TrayCommand::PluginAction(id - FIRST_PLUGIN_ACTION)
                    }
                    _ => return false,
                };
                let _ = state.commands.send(command);
                true
            });
            if handled {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        REMIND_PORT_IN_USE => {
            show_port_in_use(hwnd);
            LRESULT(0)
        }
        TELL_RESTARTED => {
            let text = MenuLanguage::windows_preference().text();
            show_notice(hwnd, text.restarted, text.restarted_help);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = EndMenu();
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == ICON_RETRY_TIMER => {
            WINDOW_STATE.with(|cell| {
                if let Some(state) = cell.get() {
                    if add_icon(hwnd, state.icon).is_ok() {
                        let _ = KillTimer(hwnd, ICON_RETRY_TIMER);
                        // The reminder could not be shown while there was no icon.
                        if *state.status.lock().unwrap() == TrayStatus::PortInUse {
                            show_port_in_use(hwnd);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        _ => {
            WINDOW_STATE.with(|cell| {
                if let Some(state) = cell.get() {
                    if message != 0 && message == state.taskbar_created {
                        if let Err(err) = add_icon(hwnd, state.icon) {
                            warn!("failed to restore tray icon: {err}");
                        }
                    }
                }
            });
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
    }
}

fn show_menu(hwnd: HWND, state: &WindowState) -> windows::core::Result<()> {
    let status = *state.status.lock().unwrap();
    unsafe {
        // The shell does not define callback coordinates for WM_CONTEXTMENU.
        let icon = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            ..Default::default()
        };
        let anchor = match Shell_NotifyIconGetRect(&icon) {
            Ok(bounds) => POINT {
                x: bounds.left,
                y: bounds.top,
            },
            Err(_) => {
                let mut cursor = POINT::default();
                GetCursorPos(&mut cursor)?;
                cursor
            }
        };
        let menu = create_menu(
            status,
            MenuLanguage::windows_preference(),
            &state.plugin_actions.lock().unwrap(),
        )?;
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenuEx(
            menu,
            (TPM_RIGHTBUTTON | TPM_BOTTOMALIGN).0,
            anchor.x,
            anchor.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = Shell_NotifyIconW(NIM_SETFOCUS, &icon_data(hwnd));
        let _ = DestroyMenu(menu);
    }
    Ok(())
}

fn create_menu(
    status: TrayStatus,
    language: MenuLanguage,
    plugin_actions: &[String],
) -> windows::core::Result<HMENU> {
    let text = language.text();
    let (status_label, pause_label) = match status {
        TrayStatus::Waiting => (text.waiting, text.pause),
        TrayStatus::PortInUse => (text.in_use, text.pause),
        TrayStatus::Connected => (text.connected, text.pause),
        TrayStatus::Paused => (text.paused, text.resume),
    };
    unsafe {
        let menu = CreatePopupMenu()?;
        let populated = (|| {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, status_label)?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            AppendMenuW(menu, MF_STRING, OPEN_SETTINGS, text.open_settings)?;
            AppendMenuW(menu, MF_STRING, OPEN_CONFIG, text.open_config)?;
            AppendMenuW(menu, MF_STRING, RELOAD, text.reload)?;
            AppendMenuW(menu, MF_STRING, TOGGLE_PAUSE, pause_label)?;
            if !plugin_actions.is_empty() {
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                for (id, label) in (FIRST_PLUGIN_ACTION..=u16::MAX as usize).zip(plugin_actions) {
                    AppendMenuW(menu, MF_STRING, id, &HSTRING::from(label))?;
                }
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            AppendMenuW(menu, MF_STRING, EXIT, text.exit)
        })();
        if populated.is_err() {
            let _ = DestroyMenu(menu);
        }
        populated.map(|()| menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_fit_in_every_language() {
        use MenuLanguage::*;
        for language in [English, TraditionalChinese, Japanese, German] {
            let text = language.text();
            for (title, help) in [(text.in_use, text.in_use_help), (text.restarted, text.restarted_help)] {
                let notice = notice(HWND::default(), title, help);
                unsafe {
                    assert!(notice.szInfoTitle.starts_with(title.as_wide()));
                    assert!(notice.szInfo.starts_with(help.as_wide()));
                }
                assert_eq!((notice.szInfoTitle[63], notice.szInfo[255]), (0, 0));
            }
        }
    }

    #[test]
    fn plugin_labels_have_distinct_native_commands() {
        let labels = vec!["綁定第 1 格".to_owned(), "綁定第 2 格".to_owned()];
        let menu = create_menu(
            TrayStatus::Connected,
            MenuLanguage::TraditionalChinese,
            &labels,
        )
        .unwrap();
        for (id, expected) in (FIRST_PLUGIN_ACTION as u32..).zip(labels) {
            let mut text = [0u16; 64];
            let count = unsafe { GetMenuStringW(menu, id, Some(&mut text), MF_BYCOMMAND) };
            assert_eq!(String::from_utf16_lossy(&text[..count as usize]), expected);
        }
        unsafe { DestroyMenu(menu).unwrap() };
    }

    #[test]
    fn windows_menu_preserves_translated_status_and_commands() {
        for (language, pause, expected) in [
            (
                MenuLanguage::English,
                "Pause connection",
                [
                    "Live S connection paused",
                    "Button and dial settings",
                    "Open config folder",
                    "Reload config",
                    "Reconnect",
                    "Exit Loopdeck",
                ],
            ),
            (
                MenuLanguage::TraditionalChinese,
                "暫停連線",
                [
                    "Live S 連線已暫停",
                    "設定按鈕和旋鈕",
                    "開啟設定資料夾",
                    "重新載入設定",
                    "重新連線",
                    "結束 Loopdeck",
                ],
            ),
            (
                MenuLanguage::Japanese,
                "接続を一時停止",
                [
                    "Live S の接続を一時停止中",
                    "ボタンとダイヤルの設定",
                    "設定フォルダーを開く",
                    "設定を再読み込み",
                    "再接続",
                    "Loopdeck を終了",
                ],
            ),
            (
                MenuLanguage::German,
                "Verbindung pausieren",
                [
                    "Live S-Verbindung pausiert",
                    "Tasten und Drehregler einstellen",
                    "Konfigurationsordner öffnen",
                    "Konfiguration neu laden",
                    "Erneut verbinden",
                    "Loopdeck beenden",
                ],
            ),
        ] {
            let menu = create_menu(TrayStatus::Paused, language, &[]).unwrap();
            let mut actual = Vec::new();
            for position in [0, 2, 3, 4, 5, 7] {
                let mut text = [0u16; 64];
                let length =
                    unsafe { GetMenuStringW(menu, position, Some(&mut text), MF_BYPOSITION) };
                actual.push(String::from_utf16_lossy(&text[..length as usize]));
            }
            unsafe {
                DestroyMenu(menu).unwrap();
            }
            assert_eq!(actual, expected, "{language:?}");

            let menu = create_menu(TrayStatus::Connected, language, &[]).unwrap();
            let mut text = [0u16; 64];
            let length = unsafe {
                let length =
                    GetMenuStringW(menu, TOGGLE_PAUSE as u32, Some(&mut text), MF_BYCOMMAND);
                DestroyMenu(menu).unwrap();
                length
            };
            assert_eq!(String::from_utf16_lossy(&text[..length as usize]), pause);
        }
    }
}
