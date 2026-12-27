//! Every action Loopdeck knows, with its fields, as shown in the window.

use loopdeck_runtime::actions::keys::virtual_key_from_name;
use loopdeck_runtime::actions::win32_audio::is_wav_path;
use loopdeck_runtime::actions::win32_sys::check_open_uri;
use toml_edit::{Array, InlineTable, Item, TableLike, Value};

/// English and Traditional Chinese.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct T(pub &'static str, pub &'static str);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

impl T {
    pub fn get(self, lang: Lang) -> &'static str {
        match lang {
            Lang::En => self.0,
            Lang::Zh => self.1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldType {
    Text,
    /// A whole number; the file holds it multiplied by `scale`.
    Number { min: i32, max: i32, scale: i32, default: i32 },
    /// A number from a list.
    Steps(&'static [(i32, T)]),
    /// Whole percent; the file holds a fraction.
    Percent { default: i32 },
    Bool,
    Choice(&'static [(&'static str, T)]),
    /// A key with or without modifiers, an array of names in the file.
    Shortcut,
    Key,
    Modifiers,
    /// Words separated by spaces, an array in the file.
    Words,
    Program,
    Sound,
    AnyFile,
    Font,
    Page,
    Folder,
    Profile,
    Plugin,
    /// Name of an action or adjustment, with those already used in the profiles as suggestions.
    PluginItem,
    /// Written as in the file: `{ name = "value" }`.
    Params,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label: T,
    pub hint: T,
    pub ty: FieldType,
    pub required: bool,
}

const fn f(key: &'static str, label: T, ty: FieldType) -> Field {
    Field { key, label, hint: T("", ""), ty, required: true }
}

impl Field {
    const fn hint(mut self, en: &'static str, zh: &'static str) -> Self {
        self.hint = T(en, zh);
        self
    }
    const fn optional(mut self) -> Self {
        self.required = false;
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Kind {
    pub id: &'static str,
    pub group: usize,
    pub label: T,
    pub fields: &'static [Field],
}

pub const GROUPS: [T; 8] = [
    T("Keyboard", "鍵盤"),
    T("Mouse", "滑鼠"),
    T("Volume and sound", "音量和音效"),
    T("Programs and windows", "程式和視窗"),
    T("Clipboard", "剪貼簿"),
    T("Pages and profiles", "頁面和設定檔"),
    T("Device and Loopdeck", "裝置和 Loopdeck"),
    T("Plugins", "外掛"),
];

const fn k(id: &'static str, group: usize, label: T, fields: &'static [Field]) -> Kind {
    Kind { id, group, label, fields }
}

const MODIFIERS: Field = f("modifiers", T("Hold down", "同時按住"), FieldType::Modifiers).optional();
const APP: Field = f("process", T("Program", "程式"), FieldType::Text)
    .optional()
    .hint("Such as chrome.exe. Empty: the program in front.", "例如 chrome.exe. 留空就是目前最前面的程式.");
const STEP: Field = f("step", T("Change", "每次調整"), FieldType::Percent { default: 2 })
    .hint("Percent. Negative turns it down.", "百分比. 負數是調低.");
const PLUGIN: Field = f("plugin", T("Plugin", "外掛"), FieldType::Plugin);
const PARAMS: Field = f("params", T("Options", "選項"), FieldType::Params)
    .optional()
    .hint("As the plugin describes them, such as { path = \"C:/\" }.", "依外掛的說明填寫, 例如 { path = \"C:/\" }.");

pub const KINDS: [Kind; 37] = [
    k("builtin.key.shortcut", 0, T("Shortcut", "快速鍵"), &[f("keys", T("Keys", "按鍵"), FieldType::Shortcut)]),
    k("builtin.key.tap", 0, T("Single key", "單一按鍵"), &[f("key", T("Key", "按鍵"), FieldType::Key)]),
    k(
        "builtin.key.hold",
        0,
        T("Hold a key", "按住按鍵"),
        &[
            f("key", T("Key", "按鍵"), FieldType::Key),
            f(
                "duration_ms",
                T("For (ms)", "時間 (毫秒)"),
                FieldType::Number { min: 1, max: 5000, scale: 1, default: 100 },
            ),
        ],
    ),
    k(
        "builtin.key.text",
        0,
        T("Type text", "輸入文字"),
        &[
            f("text", T("Text", "文字"), FieldType::Text)
                .hint("%date%, %time% and %weekday% are filled in.", "%date%, %time%, %weekday% 會換成當時的值."),
            f("via_clipboard", T("Paste instead of typing", "用貼上的方式輸入"), FieldType::Bool)
                .optional()
                .hint("Faster for long text.", "長文字比較快."),
        ],
    ),
    k(
        "builtin.mouse.click",
        1,
        T("Click", "點按"),
        &[
            f(
                "button",
                T("Button", "按鍵"),
                FieldType::Choice(&[
                    ("left", T("Left", "左鍵")),
                    ("right", T("Right", "右鍵")),
                    ("middle", T("Middle", "中鍵")),
                    ("x1", T("Back (X1)", "上一頁 (X1)")),
                    ("x2", T("Forward (X2)", "下一頁 (X2)")),
                ]),
            ),
            f("count", T("Clicks", "次數"), FieldType::Number { min: 1, max: 3, scale: 1, default: 1 }),
            MODIFIERS,
        ],
    ),
    k(
        "builtin.mouse.wheel",
        1,
        T("Scroll", "滾輪"),
        &[
            f("delta", T("Notches", "格數"), FieldType::Number { min: -50, max: 50, scale: 120, default: 1 })
                .hint("Negative scrolls down.", "負數是往下捲."),
            f("horizontal", T("Sideways", "左右捲動"), FieldType::Bool).optional(),
            MODIFIERS,
        ],
    ),
    k(
        "builtin.mouse.move",
        1,
        T("Move the pointer", "移動游標"),
        &[
            f("dx", T("Right", "往右"), FieldType::Number { min: -5000, max: 5000, scale: 1, default: 10 })
                .hint("Pixels. Negative moves left.", "像素. 負數是往左."),
            f("dy", T("Down", "往下"), FieldType::Number { min: -5000, max: 5000, scale: 1, default: 0 })
                .hint("Pixels. Negative moves up.", "像素. 負數是往上."),
        ],
    ),
    k("builtin.audio.volume_step", 2, T("System volume", "系統音量"), &[STEP]),
    k("builtin.audio.toggle_mute", 2, T("Mute", "靜音"), &[]),
    k("builtin.audio.app_volume_step", 2, T("Volume of a program", "單一程式的音量"), &[STEP, APP]),
    k("builtin.audio.app_mute", 2, T("Mute a program", "單一程式靜音"), &[APP]),
    k(
        "builtin.audio.input_volume_step",
        2,
        T("Microphone volume", "麥克風音量"),
        &[f("delta", T("Change", "每次調整"), FieldType::Percent { default: 2 })
            .hint("Percent. Negative turns it down.", "百分比. 負數是調低.")],
    ),
    k("builtin.audio.input_toggle_mute", 2, T("Mute the microphone", "麥克風靜音"), &[]),
    k(
        "builtin.audio.play_sound",
        2,
        T("Play a sound", "播放音效"),
        &[f("path", T("File (.wav)", "檔案 (.wav)"), FieldType::Sound)],
    ),
    k(
        "builtin.sys.launch",
        3,
        T("Start a program", "開啟程式"),
        &[
            f("program", T("Program", "程式"), FieldType::Program),
            f("args", T("Arguments", "參數"), FieldType::Words)
                .optional()
                .hint("Put quotes around one with spaces.", "含空格的參數請加雙引號."),
            f("cwd", T("Start in", "起始資料夾"), FieldType::Text).optional(),
            f("activate_if_running", T("Switch to it if it is open", "已經開著就切換過去"), FieldType::Bool)
                .optional(),
        ],
    ),
    k(
        "builtin.sys.open_url",
        3,
        T("Open a web page", "開啟網頁"),
        &[f("url", T("Address", "網址"), FieldType::Text)],
    ),
    k(
        "builtin.sys.open_path",
        3,
        T("Open a file or folder", "開啟檔案或資料夾"),
        &[f("path", T("Path", "路徑"), FieldType::AnyFile)],
    ),
    k(
        "builtin.sys.focus_window",
        3,
        T("Switch to a window", "切換到視窗"),
        &[
            f("process", T("Program", "程式"), FieldType::Text).hint("Such as Code.exe.", "例如 Code.exe."),
            f("title_contains", T("Title contains", "標題包含"), FieldType::Text).optional(),
        ],
    ),
    k(
        "builtin.sys.open_uri",
        3,
        T("Open a Windows page", "開啟 Windows 設定頁"),
        &[f("uri", T("Address", "位址"), FieldType::Text)
            .hint("Such as ms-settings:display or calculator:", "例如 ms-settings:display 或 calculator:")],
    ),
    k("builtin.sys.lock_workstation", 3, T("Lock the computer", "鎖定電腦"), &[]),
    k(
        "builtin.clipboard.transform",
        4,
        T("Change the copied text", "轉換剪貼簿文字"),
        &[f(
            "op",
            T("Change", "轉換"),
            FieldType::Choice(&[
                ("plain_text", T("Plain text only", "只留純文字")),
                ("upper", T("UPPER CASE", "全部大寫")),
                ("lower", T("lower case", "全部小寫")),
                ("title", T("Title Case", "每字首字母大寫")),
                ("sentence", T("Sentence case", "句首大寫")),
                ("toggle_case", T("sWAP cASE", "大小寫互換")),
                ("url_encode", T("Encode for a URL", "網址編碼")),
                ("url_decode", T("Decode a URL", "網址解碼")),
                ("clear", T("Empty the clipboard", "清空剪貼簿")),
            ]),
        )],
    ),
    k("internal.page.next", 5, T("Next page", "下一頁"), &[]),
    k("internal.page.prev", 5, T("Previous page", "上一頁"), &[]),
    k("internal.page.goto", 5, T("Go to a page", "前往頁面"), &[f("page", T("Page", "頁面"), FieldType::Page)]),
    k(
        "internal.folder.open",
        5,
        T("Open a folder", "開啟資料夾頁"),
        &[f("folder", T("Folder", "資料夾"), FieldType::Folder)],
    ),
    k("internal.folder.back", 5, T("Leave the folder", "離開資料夾頁"), &[]),
    k(
        "internal.profile.switch",
        5,
        T("Switch profile", "切換設定檔"),
        &[f("profile", T("Profile", "設定檔"), FieldType::Profile)],
    ),
    k(
        "internal.profile.step",
        5,
        T("Next or previous profile", "輪流切換設定檔"),
        &[f("delta", T("Direction", "方向"), FieldType::Steps(&[(1, T("Next", "下一個")), (-1, T("Previous", "上一個"))]))
            .hint(
                "Keep turning or pressing to go on. After a short pause the control does what the profile on screen says.",
                "連續轉或按會一直切. 停一下之後, 就照畫面上那個設定檔的功能.",
            )],
    ),
    k("internal.profile.toggle_lock", 5, T("Lock the profile", "鎖定設定檔"), &[]),
    k("internal.follow_app.toggle", 5, T("Auto switch on/off", "自動切換開/關"), &[]),
    k(
        "internal.follow_app.set",
        5,
        T("Set auto switch", "指定自動切換"),
        &[f("enabled", T("Follow the program in front", "依最前面的程式切換設定檔"), FieldType::Bool)],
    ),
    k(
        "internal.brightness.step",
        6,
        T("Screen brightness", "面板亮度"),
        &[f("delta", T("Change", "每次調整"), FieldType::Number { min: -10, max: 10, scale: 1, default: 1 })
            .hint("The scale is 0 to 10. Negative is darker.", "範圍是 0 到 10. 負數是調暗.")],
    ),
    k("internal.sleep", 6, T("Turn the screen off", "關閉面板"), &[]),
    k("internal.plugin.restart", 6, T("Restart a plugin", "重新啟動外掛"), &[PLUGIN]),
    k("builtin.macro", 6, T("Several steps", "多個步驟"), &[]),
    k(
        "plugin.action",
        7,
        T("Plugin button", "外掛按鈕"),
        &[PLUGIN, f("action", T("Function", "功能"), FieldType::PluginItem), PARAMS],
    ),
    k(
        "plugin.adjustment",
        7,
        T("Plugin dial", "外掛旋鈕"),
        &[PLUGIN, f("adjustment", T("Function", "功能"), FieldType::PluginItem), PARAMS],
    ),
];

/// A heading and the settings below it, each with its table in `config.toml`.
pub const BASICS: [(T, &[(&str, Field)]); 3] = [
    (
        T("Screen and idle", "面板和待機"),
        &[
            (
                "device",
                f("brightness", T("Brightness", "亮度"), FieldType::Number { min: 0, max: 10, scale: 1, default: 7 })
                    .hint("0 to 10.", "0 到 10."),
            ),
            (
                "device",
                f(
                    "screensaver_timeout_sec",
                    T("Idle after", "多久沒用就待機"),
                    FieldType::Steps(&[
                        (300, T("5 minutes", "5 分鐘")),
                        (60, T("1 minute", "1 分鐘")),
                        (120, T("2 minutes", "2 分鐘")),
                        (600, T("10 minutes", "10 分鐘")),
                        (900, T("15 minutes", "15 分鐘")),
                        (1800, T("30 minutes", "30 分鐘")),
                        (3600, T("1 hour", "1 小時")),
                        (0, T("Never", "不待機")),
                    ]),
                ),
            ),
            (
                "device",
                f(
                    "screensaver_mode",
                    T("While idle", "待機時顯示"),
                    FieldType::Choice(&[
                        ("blank", T("Everything off", "全部關閉")),
                        ("starfield", T("Stars", "星空動畫")),
                        ("snow", T("Christmas snow", "聖誕雪景動畫")),
                        ("life", T("Game of Life", "生命遊戲動畫")),
                        ("led_rainbow", T("Screen off, rainbow lights", "面板關閉, 圓鈕彩虹燈")),
                    ]),
                ),
            ),
            (
                "device",
                f(
                    "screensaver_dim_level",
                    T("Brightness of the animation", "動畫亮度"),
                    FieldType::Number { min: 0, max: 10, scale: 1, default: 2 },
                )
                .hint("0 to 10.", "0 到 10."),
            ),
            (
                "device",
                f(
                    "screensaver_interval_ms",
                    T("Speed of the animation", "動畫速度"),
                    FieldType::Steps(&[
                        (1000, T("Slow", "慢")),
                        (500, T("Medium", "中")),
                        (250, T("Fast", "快")),
                    ]),
                ),
            ),
        ],
    ),
    (
        T("Use", "操作"),
        &[
            (
                "runtime",
                f("follow_active_app", T("Follow the program in front", "依程式切換設定檔"), FieldType::Bool),
            ),
            ("runtime", f("default_profile", T("Default profile", "預設設定檔"), FieldType::Profile)
                    .hint("For programs without a profile.", "用在沒有專屬設定檔的程式.")),
            (
                "runtime",
                f(
                    "long_press_ms",
                    T("Long press after", "按多久算長按"),
                    FieldType::Number { min: 150, max: 3000, scale: 1, default: 450 },
                )
                .hint("Milliseconds.", "毫秒."),
            ),
            (
                "runtime",
                f(
                    "swipe_threshold_px",
                    T("Swipe distance", "滑動換頁的距離"),
                    FieldType::Number { min: 10, max: 300, scale: 1, default: 45 },
                )
                .hint("Pixels. Smaller turns the page sooner.", "像素, 越小越容易換頁."),
            ),
        ],
    ),
    (
        T("Device and plugins", "裝置和外掛"),
        &[
            (
                "device",
                f("port", T("Port", "連接埠"), FieldType::Text)
                    .optional()
                    .hint("auto, or a name such as COM5.", "auto 自動尋找, 或填 COM5."),
            ),
            (
                "device",
                f("font_path", T("Font of the buttons", "按鈕的字型檔"), FieldType::Font)
                    .optional()
                    .hint("Empty: the font of Windows.", "留空就用 Windows 的字型."),
            ),
            (
                "ipc",
                f("enabled", T("Use plugins", "使用外掛"), FieldType::Bool)
                    .hint("After Loopdeck is started again.", "重新啟動 Loopdeck 後生效."),
            ),
        ],
    ),
];

pub const MACRO: &str = "builtin.macro";
/// A pause between the steps of a macro; it has no `kind` in the file.
pub const DELAY: &str = "delay";
pub const DELAY_FIELDS: [Field; 1] = [f(
    "delay_ms",
    T("Wait (ms)", "等待 (毫秒)"),
    FieldType::Number { min: 0, max: 60000, scale: 1, default: 200 },
)];

pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

/// Whether a dial can use the kind for both directions: the other direction does the opposite.
pub fn follows_direction(id: &str) -> bool {
    matches!(
        id,
        "builtin.audio.volume_step"
            | "builtin.audio.input_volume_step"
            | "builtin.audio.app_volume_step"
            | "builtin.mouse.wheel"
            | "builtin.mouse.move"
            | "internal.brightness.step"
            | "internal.profile.step"
            | "plugin.adjustment"
    )
}

/// The place an action is bound to decides which kinds make sense there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Press,
    /// Both directions of a dial.
    Turn,
    MacroStep,
}

pub fn offered(kind: &Kind, place: Place) -> bool {
    match place {
        Place::Press => kind.id != "plugin.adjustment",
        Place::Turn => follows_direction(kind.id),
        Place::MacroStep => kind.id.starts_with("builtin.") && kind.id != MACRO,
    }
}

/// The action for the left turn that does the opposite of `action`, where that is possible.
pub fn mirrored(action: &dyn TableLike) -> Option<InlineTable> {
    let id = action.get("kind")?.as_str()?;
    if id == "plugin.adjustment" {
        return None;
    }
    let mut out = to_inline(action);
    if follows_direction(id) {
        for key in ["step", "delta", "dx", "dy"] {
            let negative = match out.get(key) {
                Some(Value::Float(v)) => Value::from(-v.value()),
                Some(Value::Integer(v)) => Value::from(-v.value()),
                _ => continue,
            };
            out.insert(key, negative);
        }
    }
    out.fmt();
    Some(out)
}

pub fn to_inline(table: &dyn TableLike) -> InlineTable {
    let mut out = InlineTable::new();
    for (key, item) in table.iter() {
        if let Ok(value) = item.clone().into_value() {
            out.insert(key, value);
        }
    }
    out
}

// --- keys ---

pub const MODIFIER_KEYS: [(&str, u16); 4] = [("Ctrl", 0x11), ("Shift", 0x10), ("Alt", 0x12), ("Win", 0x5B)];

/// Names to choose from; keys with another name in Chinese carry it.
const NAMED_KEYS: [(&str, &str); 81] = [
    ("Enter", ""), ("Esc", ""), ("Tab", ""), ("Space", "空白鍵"), ("Backspace", ""), ("Delete", ""), ("Insert", ""),
    ("Home", ""), ("End", ""), ("PageUp", ""), ("PageDown", ""),
    ("Up", "上"), ("Down", "下"), ("Left", "左"), ("Right", "右"),
    ("MediaPlayPause", "播放/暫停"), ("MediaNext", "下一首"), ("MediaPrev", "上一首"), ("MediaStop", "停止播放"),
    ("VolumeUp", "音量+"), ("VolumeDown", "音量-"), ("VolumeMute", "靜音"),
    ("PrintScreen", ""), ("Pause", ""), ("Apps", "選單鍵"), ("CapsLock", ""), ("NumLock", ""), ("ScrollLock", ""),
    ("-", ""), ("=", ""), ("[", ""), ("]", ""), ("\\", ""), (";", ""), ("'", ""), (",", ""), (".", ""), ("/", ""), ("`", ""),
    ("Num0", ""), ("Num1", ""), ("Num2", ""), ("Num3", ""), ("Num4", ""), ("Num5", ""), ("Num6", ""), ("Num7", ""),
    ("Num8", ""), ("Num9", ""), ("NumAdd", ""), ("NumSubtract", ""), ("NumMultiply", ""), ("NumDivide", ""), ("NumDecimal", ""),
    ("Browser_Back", "瀏覽器上一頁"), ("Browser_Forward", "瀏覽器下一頁"), ("Browser_Refresh", "瀏覽器重新整理"),
    ("Browser_Stop", "瀏覽器停止"), ("Browser_Search", "瀏覽器搜尋"), ("Browser_Favorites", "瀏覽器我的最愛"),
    ("Browser_Home", "瀏覽器首頁"), ("Launch_Mail", "開啟郵件"), ("Launch_Media_Select", "開啟播放器"),
    ("Launch_App1", "開啟 App1"), ("Launch_App2", "開啟 App2"), ("Sleep", "電腦睡眠"), ("Help", ""), ("Clear", ""),
    ("RCtrl", "右 Ctrl"), ("RShift", "右 Shift"), ("RAlt", "右 Alt"), ("RWin", "右 Win"),
    ("Ctrl", ""), ("Shift", ""), ("Alt", ""), ("Win", ""),
    ("F21", ""), ("F22", ""), ("F23", ""), ("F24", ""), ("F20", ""),
];

pub struct KeyName {
    pub name: String,
    pub label: String,
    pub vk: u16,
}

/// Letters, digits and function keys first, then the named keys.
pub fn key_names(lang: Lang) -> Vec<KeyName> {
    let simple = ('A'..='Z').chain('0'..='9').map(String::from).chain((1..=24).map(|n| format!("F{n}")));
    let mut out: Vec<KeyName> = Vec::new();
    let named = NAMED_KEYS.iter().map(|(name, zh)| ((*name).to_owned(), *zh));
    for (name, zh) in simple.map(|name| (name, "")).chain(named) {
        let Some(vk) = virtual_key_from_name(&name) else { continue };
        if out.iter().any(|k| k.vk == vk) {
            continue;
        }
        let label = if lang == Lang::Zh && !zh.is_empty() { format!("{zh} ({name})") } else { name.clone() };
        out.push(KeyName { name, label, vk });
    }
    out
}

/// Modifier switches and the one other key of a shortcut; `None` when it is not of that form.
pub fn split_shortcut(names: &[String]) -> Option<([bool; 4], Option<u16>)> {
    let mut held = [false; 4];
    let mut key = None;
    for (i, name) in names.iter().enumerate() {
        let vk = virtual_key_from_name(name)?;
        if let Some(m) = MODIFIER_KEYS.iter().position(|m| m.1 == vk) {
            held[m] = true;
        } else if i + 1 == names.len() {
            key = Some(vk);
        } else {
            return None;
        }
    }
    Some((held, key))
}

// --- text in the window <-> value in the file ---

pub fn strings(item: Option<&Item>) -> Vec<String> {
    let array = item.and_then(Item::as_array);
    array.map(|a| a.iter().filter_map(|v| Some(v.as_str()?.to_owned())).collect()).unwrap_or_default()
}

pub fn string_array(values: &[String]) -> Value {
    Value::Array(values.iter().map(String::as_str).collect::<Array>())
}

/// `one "two words"` to its parts. A quote inside a word stays when it has no partner.
pub fn split_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => out.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

pub fn join_words(words: &[String]) -> String {
    let quote = |w: &String| {
        if w.is_empty() || w.contains(char::is_whitespace) {
            format!("\"{w}\"")
        } else {
            w.clone()
        }
    };
    words.iter().map(quote).collect::<Vec<_>>().join(" ")
}

/// What a text field shows for the value in the file.
pub fn to_text(field: &Field, item: Option<&Item>) -> String {
    let Some(item) = item else { return String::new() };
    match field.ty {
        FieldType::Words | FieldType::Shortcut | FieldType::Modifiers => join_words(&strings(Some(item))),
        FieldType::Params => match item.clone().into_value() {
            Ok(mut value) => {
                value.decor_mut().clear();
                value.to_string()
            }
            Err(_) => String::new(),
        },
        _ => item.as_str().unwrap_or_default().to_owned(),
    }
}

pub fn to_number(field: &Field, item: Option<&Item>) -> i32 {
    let number = item.and_then(|i| i.as_float().or(i.as_integer().map(|n| n as f64)));
    match field.ty {
        FieldType::Number { scale, default, .. } => {
            number.map_or(default, |n| (n / f64::from(scale)).round() as i32)
        }
        FieldType::Percent { default } => number.map_or(default, |n| (n * 100.0).round() as i32),
        _ => 0,
    }
}

pub fn from_number(field: &Field, number: i32) -> Value {
    match field.ty {
        FieldType::Percent { .. } => Value::from(f64::from(number) / 100.0),
        FieldType::Number { scale, .. } => Value::from(i64::from(number) * i64::from(scale)),
        _ => Value::from(i64::from(number)),
    }
}

/// The value for the text typed; `Ok(None)` leaves the setting out.
pub fn from_text(field: &Field, text: &str) -> Result<Option<Value>, T> {
    if text.trim().is_empty() && !field.required {
        return Ok(None);
    }
    Ok(Some(match field.ty {
        FieldType::Words | FieldType::Shortcut | FieldType::Modifiers => string_array(&split_words(text)),
        FieldType::Params => match text.trim().parse::<Value>() {
            Ok(Value::InlineTable(table)) => Value::InlineTable(table),
            _ => return Err(T("Use the form { name = \"value\" }.", "格式要像 { name = \"value\" }.")),
        },
        _ => Value::from(text),
    }))
}

/// A mistake Loopdeck would only show when the button is pressed, or not accept at all.
pub fn problem(field: &Field, item: Option<&Item>) -> Option<T> {
    let text = to_text(field, item);
    let text = text.trim();
    match field.ty {
        FieldType::Text if field.key == "uri" && !text.is_empty() => check_open_uri(text).err().map(|_| {
            T(
                "Must start with ms-settings:, ms-screenclip:, shell: or calculator:",
                "開頭必須是 ms-settings:, ms-screenclip:, shell: 或 calculator:",
            )
        }),
        FieldType::Text if field.key == "url" && !text.is_empty() => {
            let lower = text.to_ascii_lowercase();
            let ok = lower.starts_with("https://") || lower.starts_with("http://");
            (!ok).then_some(T("Must start with https:// or http://", "開頭必須是 https:// 或 http://"))
        }
        FieldType::Sound if !text.is_empty() && !is_wav_path(text) => {
            Some(T("Only .wav files can be played.", "只能播放 .wav 檔."))
        }
        FieldType::Key | FieldType::Shortcut if text.is_empty() => Some(T("Choose a key.", "請選擇按鍵.")),
        FieldType::Number { .. }
        | FieldType::Steps(_)
        | FieldType::Percent { .. }
        | FieldType::Bool
        | FieldType::Modifiers => None,
        _ if field.required && text.is_empty() => Some(T("Needs a value.", "這一項必填.")),
        _ => None,
    }
}

/// Names of pages, folders and so on that a new action starts with.
#[derive(Default)]
pub struct Defaults {
    pub page: String,
    pub folder: String,
    pub profile: String,
    pub plugin: String,
}

pub fn new_action(id: &str, defaults: &Defaults) -> InlineTable {
    let mut out = InlineTable::new();
    let fields = if id == DELAY { &DELAY_FIELDS[..] } else { kind(id).map_or(&[][..], |k| k.fields) };
    if id != DELAY {
        out.insert("kind", id.into());
    }
    for field in fields.iter().filter(|f| f.required) {
        let value = match field.ty {
            FieldType::Number { default, .. } | FieldType::Percent { default } => from_number(field, default),
            FieldType::Bool => true.into(),
            FieldType::Steps(steps) => i64::from(steps[0].0).into(),
            FieldType::Choice(options) => options[0].0.into(),
            FieldType::Shortcut => Value::Array(Array::new()),
            FieldType::Page => defaults.page.as_str().into(),
            FieldType::Folder => defaults.folder.as_str().into(),
            FieldType::Profile => defaults.profile.as_str().into(),
            FieldType::Plugin => defaults.plugin.as_str().into(),
            _ => "".into(),
        };
        out.insert(field.key, value);
    }
    if id == MACRO {
        out.insert("steps", Value::Array(Array::new()));
    }
    out
}

/// One line that says what an action does.
/// `title` finds the title of a page, folder or profile.
pub fn describe(action: &dyn TableLike, lang: Lang, title: impl Fn(FieldType, &str) -> String) -> String {
    if let Some(ms) = action.get("delay_ms").and_then(Item::as_integer) {
        return format!("{} {ms} ms", T("Wait", "等待").get(lang));
    }
    let id = action.get("kind").and_then(Item::as_str).unwrap_or_default();
    let Some(kind) = kind(id) else { return id.to_owned() };
    let label = kind.label.get(lang);
    let detail = match kind.fields.iter().find(|f| f.key != "plugin") {
        Some(field) => match field.ty {
            FieldType::Shortcut => strings(action.get(field.key)).join(" + "),
            FieldType::Choice(options) => {
                let value = to_text(field, action.get(field.key));
                options.iter().find(|o| o.0.eq_ignore_ascii_case(&value)).map_or(value, |o| o.1.get(lang).to_owned())
            }
            FieldType::Steps(steps) => {
                let value = action.get(field.key).and_then(Item::as_integer);
                steps.iter().find(|s| value == Some(s.0.into())).map_or(String::new(), |s| s.1.get(lang).to_owned())
            }
            FieldType::Number { .. } | FieldType::Percent { .. } | FieldType::Bool => String::new(),
            FieldType::Page | FieldType::Folder | FieldType::Profile => {
                title(field.ty, &to_text(field, action.get(field.key)))
            }
            _ => to_text(field, action.get(field.key)),
        },
        None => String::new(),
    };
    match (kind.id, detail.is_empty()) {
        (_, true) => label.to_owned(),
        ("plugin.action" | "plugin.adjustment", _) => {
            format!("{}: {detail}", action.get("plugin").and_then(Item::as_str).unwrap_or(label))
        }
        _ => format!("{label}: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loopdeck_runtime::{action_kind, ActionSpec};

    fn parse(action: &InlineTable) -> Result<ActionSpec, String> {
        let text = format!("a = {action}");
        let table: toml::Table = toml::from_str(&text).map_err(|e| e.to_string())?;
        table["a"].clone().try_into().map_err(|e: toml::de::Error| e.to_string())
    }

    /// Every new action is one Loopdeck reads, and every kind of Loopdeck is offered.
    #[test]
    fn kinds_match_loopdeck() {
        for kind in &KINDS {
            let action = new_action(kind.id, &Defaults::default());
            let spec = parse(&action).unwrap_or_else(|e| panic!("{}: {e}", kind.id));
            assert_eq!(action_kind(&spec), kind.id);
            // Optional fields have the names and types Loopdeck knows: a wrong type fails.
            let mut full = action;
            for field in kind.fields.iter().filter(|f| !f.required && f.ty != FieldType::Params) {
                let value = match field.ty {
                    FieldType::Bool => true.into(),
                    FieldType::Modifiers | FieldType::Words => string_array(&["Ctrl".to_owned()]),
                    _ => "x".into(),
                };
                full.insert(field.key, value);
            }
            let filled = parse(&full).unwrap_or_else(|e| panic!("{}: {e}", kind.id));
            let optional = kind.fields.iter().any(|f| !f.required && f.ty != FieldType::Params);
            assert_eq!(optional, filled != spec, "{}: an optional field has no effect", kind.id);
        }
        let source = include_str!("../../loopdeck-runtime/src/config.rs");
        for (at, _) in source.match_indices("#[serde(rename = \"") {
            let id = source[at + 18..].split('"').next().unwrap();
            if id.contains('.') {
                assert!(kind(id).is_some(), "{id} is missing");
            }
        }
    }

    #[test]
    fn turning_left_is_the_opposite() {
        for kind in KINDS.iter().filter(|k| follows_direction(k.id) && k.id != "plugin.adjustment") {
            let action = new_action(kind.id, &Defaults::default());
            let left = mirrored(&action).unwrap();
            assert_ne!(left.to_string(), action.to_string(), "{}", kind.id);
            assert_eq!(mirrored(&left).unwrap().to_string().replace(' ', ""), action.to_string().replace(' ', ""));
        }
    }

    #[test]
    fn words_and_shortcuts() {
        for text in ["a b", "\"a b\" c", "--x=1", "\"\" a"] {
            assert_eq!(join_words(&split_words(text)), text);
        }
        let keys = |t: &str| split_shortcut(&split_words(t));
        assert_eq!(keys("Ctrl Shift S"), Some(([true, true, false, false], Some(0x53))));
        assert_eq!(keys("Win"), Some(([false, false, false, true], None)));
        assert_eq!(keys("A B"), None);
        assert_eq!(keys("Nonsense"), None);
    }

    #[test]
    fn every_key_name_is_known() {
        for (name, _) in NAMED_KEYS {
            assert!(virtual_key_from_name(name).is_some(), "{name}");
        }
    }
}
