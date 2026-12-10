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
                connected: w!("Live S connected"),
                paused: w!("Live S connection paused"),
                open_config: w!("Open config folder"),
                reload: w!("Reload config"),
                pause: w!("Pause connection"),
                resume: w!("Reconnect"),
                exit: w!("Exit Loopdeck"),
            },
            Self::TraditionalChinese => MenuText {
                waiting: w!("等待 Live S 連線"),
                connected: w!("Live S 已連線"),
                paused: w!("Live S 連線已暫停"),
                open_config: w!("開啟設定資料夾"),
                reload: w!("重新載入設定"),
                pause: w!("暫停連線"),
                resume: w!("重新連線"),
                exit: w!("結束 Loopdeck"),
            },
            Self::Japanese => MenuText {
                waiting: w!("Live S の接続を待機中"),
                connected: w!("Live S に接続済み"),
                paused: w!("Live S の接続を一時停止中"),
                open_config: w!("設定フォルダーを開く"),
                reload: w!("設定を再読み込み"),
                pause: w!("接続を一時停止"),
                resume: w!("再接続"),
                exit: w!("Loopdeck を終了"),
            },
            Self::German => MenuText {
                waiting: w!("Warte auf Live S"),
                connected: w!("Live S verbunden"),
                paused: w!("Live S-Verbindung pausiert"),
                open_config: w!("Konfigurationsordner öffnen"),
                reload: w!("Konfiguration neu laden"),
                pause: w!("Verbindung pausieren"),
                resume: w!("Erneut verbinden"),
                exit: w!("Loopdeck beenden"),
            },
        }
    }
}

pub(super) struct MenuText {
    pub waiting: PCWSTR,
    pub connected: PCWSTR,
    pub paused: PCWSTR,
    pub open_config: PCWSTR,
    pub reload: PCWSTR,
    pub pause: PCWSTR,
    pub resume: PCWSTR,
    pub exit: PCWSTR,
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
