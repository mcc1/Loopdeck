use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MenuLanguage {
    #[default]
    English,
    TraditionalChinese,
    Japanese,
    German,
}

impl MenuLanguage {
    pub(super) fn windows_preference() -> Self {
        let mut count = 0;
        let mut units = 0;
        unsafe {
            if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, PWSTR::null(), &mut units)
                .is_err()
            {
                return Self::default();
            }
            let mut preferences = vec![0u16; units as usize];
            if GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut count,
                PWSTR(preferences.as_mut_ptr()),
                &mut units,
            )
            .is_err()
            {
                return Self::default();
            }
            Self::from_preferences(&preferences)
        }
    }

    fn from_preferences(preferences: &[u16]) -> Self {
        preferences
            .split(|unit| *unit == 0)
            .take_while(|tag| !tag.is_empty())
            .filter_map(|tag| String::from_utf16(tag).ok())
            .find_map(|tag| {
                let lower = tag.to_ascii_lowercase();
                let mut parts = lower.split('-');
                match parts.next()? {
                    "en" => Some(Self::English),
                    "ja" => Some(Self::Japanese),
                    "de" => Some(Self::German),
                    "zh" if matches!(parts.next(), Some("hant" | "tw" | "hk" | "mo")) => {
                        Some(Self::TraditionalChinese)
                    }
                    _ => None,
                }
            })
            .unwrap_or_default()
    }

    pub(super) fn text(self) -> MenuText {
        match self {
            Self::English => MenuText {
                waiting: w!("Waiting for Live S"),
                in_use: w!("LogiPluginService is using Live S"),
                in_use_help: w!("Loopdeck cannot connect. Open Task Manager, end LogiPluginService and disable it under Startup apps. Loopdeck then connects by itself."),
                connected: w!("Live S connected"),
                paused: w!("Live S connection paused"),
                open_settings: w!("Button and dial settings"),
                open_config: w!("Open config folder"),
                reload: w!("Reload config"),
                pause: w!("Pause connection"),
                resume: w!("Reconnect"),
                exit: w!("Exit Loopdeck"),
                restarted: w!("Loopdeck stopped unexpectedly"),
                restarted_help: w!("It was started again by itself. The reason is in %LOCALAPPDATA%\\Loopdeck\\logs\\daemon.log."),
                gave_up: w!("Loopdeck keeps stopping unexpectedly, so it is not started again. The reason is in %LOCALAPPDATA%\\Loopdeck\\logs\\daemon.log."),
            },
            Self::TraditionalChinese => MenuText {
                waiting: w!("等待 Live S 連線"),
                in_use: w!("LogiPluginService 正在使用 Live S"),
                in_use_help: w!("Loopdeck 無法連線. 請開啟工作管理員, 結束 LogiPluginService, 並在「啟動應用程式」停用它. 之後 Loopdeck 會自動連線."),
                connected: w!("Live S 已連線"),
                paused: w!("Live S 連線已暫停"),
                open_settings: w!("設定按鈕和旋鈕"),
                open_config: w!("開啟設定資料夾"),
                reload: w!("重新載入設定"),
                pause: w!("暫停連線"),
                resume: w!("重新連線"),
                exit: w!("結束 Loopdeck"),
                restarted: w!("Loopdeck 剛才意外結束"),
                restarted_help: w!("已經自動重新開啟. 原因記錄在 %LOCALAPPDATA%\\Loopdeck\\logs\\daemon.log."),
                gave_up: w!("Loopdeck 一直意外結束, 所以不再自動重新開啟. 原因記錄在 %LOCALAPPDATA%\\Loopdeck\\logs\\daemon.log."),
            },
            Self::Japanese => MenuText {
                waiting: w!("Live S の接続を待機中"),
                in_use: w!("LogiPluginService が Live S を使用中"),
                in_use_help: w!("Loopdeck は接続できません。タスク マネージャーで LogiPluginService を終了し、「スタートアップ アプリ」で無効にしてください。その後、自動的に接続します。"),
                connected: w!("Live S に接続済み"),
                paused: w!("Live S の接続を一時停止中"),
                open_settings: w!("ボタンとダイヤルの設定"),
                open_config: w!("設定フォルダーを開く"),
                reload: w!("設定を再読み込み"),
                pause: w!("接続を一時停止"),
                resume: w!("再接続"),
                exit: w!("Loopdeck を終了"),
                restarted: w!("Loopdeck が予期せず終了しました"),
                restarted_help: w!("自動的に再起動しました。原因は %LOCALAPPDATA%\\Loopdeck\\logs\\daemon.log に記録されています。"),
                gave_up: w!("Loopdeck が繰り返し予期せず終了するため、再起動を中止しました。原因は %LOCALAPPDATA%\\Loopdeck\\logs\\daemon.log に記録されています。"),
            },
            Self::German => MenuText {
                waiting: w!("Warte auf Live S"),
                in_use: w!("LogiPluginService verwendet Live S"),
                in_use_help: w!("Loopdeck kann keine Verbindung herstellen. Beende LogiPluginService im Task-Manager und deaktiviere es unter „Autostart von Apps“. Danach verbindet sich Loopdeck von selbst."),
                connected: w!("Live S verbunden"),
                paused: w!("Live S-Verbindung pausiert"),
                open_settings: w!("Tasten und Drehregler einstellen"),
                open_config: w!("Konfigurationsordner öffnen"),
                reload: w!("Konfiguration neu laden"),
                pause: w!("Verbindung pausieren"),
                resume: w!("Erneut verbinden"),
                exit: w!("Loopdeck beenden"),
                restarted: w!("Loopdeck wurde unerwartet beendet"),
                restarted_help: w!("Es wurde automatisch neu gestartet. Der Grund steht in %LOCALAPPDATA%\\Loopdeck\\logs\\daemon.log."),
                gave_up: w!("Loopdeck wird immer wieder unerwartet beendet und deshalb nicht mehr neu gestartet. Der Grund steht in %LOCALAPPDATA%\\Loopdeck\\logs\\daemon.log."),
            },
        }
    }
}

pub(super) struct MenuText {
    pub waiting: PCWSTR,
    /// Also the title of the notification; at most 63 UTF-16 units.
    pub in_use: PCWSTR,
    /// At most 255 UTF-16 units.
    pub in_use_help: PCWSTR,
    pub connected: PCWSTR,
    pub paused: PCWSTR,
    pub open_settings: PCWSTR,
    pub open_config: PCWSTR,
    pub reload: PCWSTR,
    pub pause: PCWSTR,
    pub resume: PCWSTR,
    pub exit: PCWSTR,
    /// Title of a notification; at most 63 UTF-16 units.
    pub restarted: PCWSTR,
    /// At most 255 UTF-16 units.
    pub restarted_help: PCWSTR,
    /// Shown by `Loopdeck.exe`, not by the tray.
    #[allow(dead_code)]
    pub gave_up: PCWSTR,
}

#[cfg(test)]
mod tests {
    use super::MenuLanguage::{self, *};

    #[test]
    fn resolves_windows_languages_in_preference_order() {
        for (preferences, expected) in [
            ("zh-TW\0\0", TraditionalChinese),
            ("zh-Hant-HK\0\0", TraditionalChinese),
            ("zh-MO\0\0", TraditionalChinese),
            ("ja-JP\0en-US\0\0", Japanese),
            ("de-AT\0de-DE\0\0", German),
            ("fr-FR\0de-CH\0\0", German),
            ("en-US\0ja-JP\0\0", English),
            ("zh-CN\0\0", English),
            ("zh-Hans-TW\0\0", English),
            ("\0\0", English),
        ] {
            let wide: Vec<_> = preferences.encode_utf16().collect();
            assert_eq!(
                MenuLanguage::from_preferences(&wide),
                expected,
                "{preferences:?}"
            );
        }
    }
}
