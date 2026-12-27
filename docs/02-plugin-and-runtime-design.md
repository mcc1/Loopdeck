# 外掛系統, 執行期與 Rust Daemon 設計規格 (Plugin & Runtime Design)

本文件整理 Loupedeck `6.4.1` 既有的 Profile, 執行期, `PluginApi.dll` SDK 與內建動作實作機制, 並據此提出純 Rust 重寫的 Workspace 分層, 本地組態格式, **Choice A** 語言無關 IPC 外掛協定與 v1 內建動作設計規格.

## 1. Loupedeck 現有執行期與 SDK 分析 [Observed]

### 1.1 Profile 與裝置狀態層 (`LoupedeckService.dll :: ProfileLayout20`, `ProfileState20`, `DeviceState20`)

- **階層結構 (`ProfileLayout20`, `ProfileLayoutMode20`, `ProfileLayoutWorkspace20`)**:
  - 每個 Application 對應一組 `ApplicationProfile` (可依進程名稱自動切換或鎖定為 `@_defaultwin` 預設全域設定).
  - 一個 Profile 內含實體固定頁面 (`RoundPage`, `SquarePage`) 與多個 `ProfileLayoutMode20` (Mode / SubMode).
  - 每個 Mode 管理多個 `Workspace` (`ProfileLayoutWorkspace20`), `Workspace` 內排序多組 `TouchPage` (15 格), `EncoderPage` (旋鈕頁) 與 `ActivationActions`.
- **Live S 專屬運行行為 (`DeviceState20` / `ProfileState20`)**:
  - `ProfileState20.TryGetTouchButtonIndex(x, y)`: 針對 `IsLoupedeck50Device` (`0x800`), 計算 `buttonIndex = (y / 90) * 5 + (x - 15) / 90`.
  - `DeviceState20.ProcessTouchEvent`: 解析觸控移動 (`Swipe`), 送出 `@PreviousTouchPage` / `@NextTouchPage` 切換 `TouchPage`, 並在滑動後觸發 `SendTouchUpOnSwipe` 避免誤觸按鍵.
  - `DeviceState20.ProcessSystemButtons`: `RoundButton1` (`controlCode = 7`) 短按呼叫 `GoBack()` 返回上層頁面/資料夾, 長按切換 `LockDefaultApplication` / `UnlockApplication`.
  - `DeviceState20.RequestDraw` 與 `ShouldDrawLiveSEncoderPage`: 當沒有實體旋鈕標籤螢幕時 (Live S 無兩側長條螢幕), 支援將目前 `EncoderPage` 的對應視覺狀態整合呈現至 Live S 觸控區 (`AlwaysShowLiveSEncoderPage`).
  - `Loupedeck2DeviceScreenSaverManager`: 依 `ScreenSaverTimeout` 設定閒置計時器 (ms = `ScreenSaverTimeout * 1000`), 任何按鍵/旋鈕/觸控輸入皆呼叫 `ResetScreenSaver()`, 逾時後啟動 `BlankScreenSaver`, `StarfieldScreenSaver`, `GameOfLifeScreenSaver` 或 `LedRainbowScreenSaver`.

### 1.2 動作排程與前景 App 切換 (`ActionExecutor`, `SupportedApplicationManager`)

- `SupportedApplicationManager`:
  - 透過 `TryGetApplicationByProcessName` 比對 Windows 前景視窗進程名稱與路徑, 自動派發該 App 專屬 Profile; 找不到時回落至 `GetDefaultApplicationName()` -> Windows 上固定為 `'@_defaultwin'`.
- `ActionExecutor`:
  - `ExecuteAction` 與 `ExecuteMacroCommandOrAdjustment`: 支援複合動作 (`@Macro`, `@UserMacro`, `@Sleep`), 含遞迴計數防護 (`ExceedsRecursionCount`), 旋鈕點擊節流 (`AdjustmentClickRateLimiter` / `ShortcutAdjustmentClicker`), 與區域 `RegisteredActions.db` SQLite 註冊動作表.
  - 特殊內部指令: `@ActivateLoupedeckConfiguration`, `@ActivateClientApplication`, `@ChangeMode`, `@LockCurrentApplication`, `@FollowActiveApplicationMode`.

### 1.3 `PluginApi.dll` 與既有雙軌外掛架構 [Observed]

- **傳統 .NET 插件 SDK (`PluginApi.dll`, `ev_f5a6bee090060a8e566fcb3201a3248f6ec0d67008f850242bd4faea6da8def9`)**:
  - 外掛繼承 `Loupedeck.Plugin`, 註冊 `PluginDynamicCommand` (按鍵動作), `PluginDynamicAdjustment` (旋鈕調整含 `ApplyAdjustment` 與數值顯示 `GetAdjustmentValue` / `AdjustmentMinValue` / `MaxValue`), `PluginDynamicFolder` (動態子選單資料夾與導航 `NavigateUpActionName`/`Left`/`Right`) 或宣告 `PluginAction` + `PluginActionParameter`.
  - 圖形渲染使用 `Loupedeck.BitmapBuilder` (基於 `SkiaSharp` 繪製文字, 幾何圖形, SVG 與點陣圖), 透過 `PluginImageSize` 輸出 `BitmapImage`.
- **官方現代遠端外掛模型 (`LoupedeckService.dll :: RemotePluginManager` / `RemotePlugin` / `RemotePluginMessageHandler`)**:
  - 值得注意的是, Loupedeck `6.4.1` 自身已實作跨進程插件架構: 服務端啟動 `DuplexWebSocketServer` 於 `ws://127.0.0.1:<port>/remote`, 並透過 `ChildProcessRunner` 啟動 Node.js 22 (`PluginHosts\node22\node.exe`) 子進程, 透過環境變數傳入 `LPS_SESSION_TOKEN`, `LPS_SERVER_URL`, `LPS_PLUGIN_NAME`.
  - 子進程與服務之間交換 JSON WebSocket 訊息: `InitConnection`, `FailConnection`, `GetActionList`, `ExecuteCommand`, `ExecuteAdjustment`, `GetActionText`, `ActionTextChanged`, `GetActionImage`, `ActionImageChanged`, `RaisePluginEvent`, `StopPlugin`.
  - 此事實證實將外掛移出主進程改採本機 WebSocket RPC 在技術上完全成熟可行.

### 1.4 內建標準外掛功能目錄 (`DefaultWinPlugin.dll`, `GenericPlugin.dll`) [Observed]

從靜態型別分析所得之公式內建動作全集 (`DefaultWinPlugin.dll` 54 types; `GenericPlugin.dll` 90 types):

- **Windows 系統與音訊 (`DefaultWinPlugin.dll`)**:
  - 系統音量調整與靜音 (`VolumeAdjustment`, `VolumeMuteCommand`)
  - 每個應用程式獨立輸出/輸入裝置混音 (`VolumeMixer`, `VolumeMixerOutputDynamicFolder`, `VolumeMixerInputDynamicFolder`, `VolumeMixerOutputDynamicPage`, `VolumeMixerInputDynamicPage`)
  - 視窗切換資料夾 (`TaskSwitcherDynamicFolder`) 與 Windows 設定快速開啟 (`WindowsSettingsApplicationDynamicCommand`)
- **通用輸入, 巨集與流程控制 (`GenericPlugin.dll`)**:
  - 鍵盤與快速鍵 (`KeyboardShortcutDynamicAction`, `KeyboardKeyDynamicAction`, `KeyboardCharDynamicAction`, `KeyboardModifierDynamicAction`, `KeyboardDynamicFolder`, `NumpadDynamicFolder`, `SendTextDynamicAction`)
  - 滑鼠控制 (`MouseClickDynamicAction`, `MouseMoveDynamicAdjustment`, `MouseWheelDynamicAdjustment`)
  - 系統啟動與作業 (`RunCommandDynamicAction`, `ShellExecuteDynamicAction`, `OpenDirectoryDynamicAction`, `OpenFolderDynamicAction`, `OpenUrlDynamicAction`, `ClipboardDynamicAction`, `ClipboardDynamicFolder`, `PlaySoundDynamicAction`)
  - 裝置狀態與計時工具 (`ChangeProfileDynamicAction`, `FollowActiveApplicationMode`, `AdjustmentAsCommandDynamicCommand`, `AdjustDevice70BrightnessDynamicAction`, `StopwatchDynamicAction`, `DateTimeDynamicAction`, `BeatsPerMinuteDynamicAction`, `BellDynamicAction`)
  - MIDI (`MidiEngine`, `MidiCCManager`, `MidiNoteManager`, `MidiProgramManager`)

## 2. Rust Workspace 架構設計 [Inferred]

建議於 `H:\project\Loopdeck\` 建立多 crate Cargo Workspace, 職責切分如下:

| Crate 名稱 | 責任範圍 | 關鍵依賴建議 |
|---|---|---|
| `loopdeck-proto` | 純資料型別與無狀態編解碼: `WebSocketFramer`, `[len, msgType, tid]` 封包結構, `0x1C` 離線 MD5 Auth 運算, 指令序列化與事件反序列化, 座標與格線數學 | `md-5`, `aes`, `flate2`, `thiserror` |
| `loopdeck-device` | COM 埠偵測 (`VID_2EC2&PID_0006`), `serialport` 連線/Upgrade 握手/Break 重置, 交易序號 `1..=255` 配對引擎, 心跳/斷線自動重連, 圖像發送排程 | `tokio`, `serialport`, `tracing` |
| `loopdeck-render` | 480x270 畫布與 90x90 格位合成器, SVG/PNG 圖示縮放, TrueType 字體文字排版, 狀態角標繪製, **RGB565 LE** / RGB888 轉換與髒矩陣 (dirty tile) 局部更新計算 | `tiny-skia`, `resvg`, `ab_glyph`, `image` |
| `loopdeck-runtime` | TOML/JSON 組態載入與熱重載, Windows 前景視窗進程監聽, Profile/Page/DynamicFolder 狀態機, 滑動與長按判定, 巨集執行引擎, ScreenSaver 計時器, 內建 Win32 動作執行器 | `serde`, `toml`, `notify`, `windows` (Win32 API) |
| `loopdeck-ipc` | Choice A 本機外掛伺服端 (`ws://127.0.0.1:<port>/v1`), JSON-RPC 2.0 路由, 外掛 `plugin.toml` 清單掃描, 子進程監管 (supervision + crash backoff) 與 Session Token 驗證 | `tokio-tungstenite`, `serde_json`, `uuid` |
| `loopdeck-daemon` | 主程式入口 (CLI / Windows Service / Tray), 串接 `device` + `runtime` + `render` + `ipc`, 訊號處理與設定檔鷹架初始化 (`loopdeck init`) | `clap`, `tracing-subscriber` |

## 3. 本地組態檔 Schema (TOML v1) [Inferred]

不依賴 GUI 的前提下, 使用人類可讀的本地 `config.toml` + `profiles/*.toml` 描述所有行為, 並以 `notify` 監聽檔案變更即時套用 (`hot-reload`):

```toml
# ~/.config/loopdeck/config.toml (或 %APPDATA%\LoopdeckRust\config.toml)
[device]
vid = "2EC2"
pid = "0006"
port = "auto" # 或指定 "COM5"
brightness = 7 # 0..=10
screensaver_timeout_sec = 300 # 0 = 關閉
screensaver_mode = "blank" # blank (預設) | starfield | life | snow | led_rainbow
screensaver_interval_ms = 1000 # 動畫影格最小間隔, 下限 250
screensaver_dim_level = 2 # starfield / life / snow 期間的背光 0..=10
prefer_rgb888 = false # 若實機 SelfTest 0x2000 為 true 可選擇性開啟

[runtime]
default_profile = "default"
follow_active_app = true
long_press_ms = 450
swipe_threshold_px = 45

[ipc]
listen = "127.0.0.1:0" # 動態綁定安全隨機 port 傳給外掛
plugins_dir = "./plugins"
```

```toml
# profiles/default.toml (支援依 process_names 自動切換)
name = "default"
display_name = "Default Desktop"
process_names = [] # ["Code.exe", "chrome.exe"] 供 App 自動切換比對

[leds]
# 對應 RoundButton1..4 (ControlCode 7..10)
round1 = "#FFFFFF" # 通常做為 GoBack / Lock 系統鍵
round2 = "#00AAFF"
round3 = "#00FF88"
round4 = "#FF5500"

[[pages]]
id = "main"
title = "Home"
# 選用, [[folders]] 也可以: 左右滑動改為執行任何動作; 沒設定的方向照常換頁
# on_swipe_left = { kind = "plugin.action", plugin = "my-plugin", action = "day", params = { step = 1 } }
# on_swipe_right = { kind = "plugin.action", plugin = "my-plugin", action = "day", params = { step = -1 } }

# 15 格觸控鍵 (slot 0..14), 只宣告有設定的格位即可
[[pages.buttons]]
slot = 0
label = "Mute"
icon = "icons/mute.svg"
bg = "#222222"
action = { kind = "builtin.audio.toggle_mute", target = "default_output" }

[[pages.buttons]]
slot = 1
label = "Copy"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "C"] }

[[pages.buttons]]
slot = 14
label = "Next >"
action = { kind = "internal.page.next" }

# 2 顆實體旋鈕
[[encoders]]
index = 0 # 左側旋鈕 (實際 controlCode 於 Phase 2 實測確認)
on_rotate = { kind = "builtin.audio.volume_step", target = "default_output", step = 2 }
on_press = { kind = "builtin.audio.toggle_mute", target = "default_output" }

[[encoders]]
index = 1 # 右側旋鈕
on_rotate = { kind = "plugin.action", plugin = "obs-bridge", action = "scene_scroll" }
```

- 旋鈕轉動綁定 `internal.*` 時, 每個刻度各套用一次 (`internal.brightness.step` 的 `delta` 會乘上帶正負號的刻度數); 綁定 `plugin.action` 時, 每刻度送一次 `press` 與 `release`. 畫面來不及重畫時, 累積的輸入會一次處理完, 只畫最後的頁面.
- **旋鈕方向**: `on_rotate` 只有 `volume_step`, `input_volume_step`, `app_volume_step`, `mouse.wheel`, `mouse.move`, `internal.brightness.step`, `plugin.adjustment` 會依轉動方向 (有正負號的刻度數) 縮放; 其餘動作 (`builtin.key.tap` / `shortcut` / `hold` / `text`, `mouse.click`, `clipboard.transform`, `sys.*`, `internal.page.*`, `plugin.action` ...) 逆時針與順時針完全相同, 只是每刻度重複一次. 需要方向時請改用 `on_rotate_cw` / `on_rotate_ccw`; `validate` 與熱重載會對綁在 `on_rotate` 的無方向動作印出警告 (非錯誤, 預設行為不變).
- **按鍵即時數值**: 觸控鍵可選 `value_from = { plugin = "...", adjustment = "...", params = { ... } }`; 外掛以 `adjustment.value` 回報的最新 `display_value` 會取代該鍵的 `sublabel`, 數值改變時只重畫該格 (`params` 以正規化後的 JSON 比對, 鍵順序無關; 外掛省略 `params` 則套用到該 adjustment 的所有 `value_from` 按鍵).
- **LED 與亮度**: 圓鍵 LED 顏色會依目前背光等級 (`0..=10`) 等比縮放 (`level / 10`), 螢幕休眠時全部熄滅, 喚醒後恢復.
- **熱重載範圍**: 除 profile 與 `[device]` / `[runtime]` 外, `[[ipc.tray_actions]]` 與外掛清單也會重建: 新增的外掛啟動, 移除的外掛停止, `plugin.toml` 目錄或 `command` 變更的外掛重啟, 所有已 faulted 的外掛清除錯誤狀態並再試一次. `[ipc] enabled` / `listen` 無法於執行期變更, 變更時只記錄 "restart required" 警告.
- `validate` / 熱重載會拒絕: 未知的 page/folder/profile 參照 (含實體圓鈕與旋鈕), 未知的按鍵或滑鼠按鈕名稱, `builtin.macro` 內的 `internal.*` / `plugin.*` 步驟 (執行器無法執行), 以及 `internal.plugin.restart` 指向 `plugins_dir` 內不存在的外掛 id.

## 4. Choice A: 語言無關本機 IPC 外掛協定設計 [Inferred]

吸收 Loupedeck `RemotePluginMessageHandler` 的架構優點並去除 `.NET` 依賴, 定義極簡但完備的 **JSON-RPC 2.0 over Local WebSocket** 規範:

### 4.1 探索, 生命週期與安全隔離

- Daemon 掃描 `plugins_dir/*/` 下的 `plugin.toml`:
  ```toml
  id = "obs-bridge"
  name = "OBS Studio Bridge"
  version = "0.1.0"
  command = ["python", "main.py"] # 或執行二進位檔 ["./obs-bridge.exe"]
  capabilities = ["actions", "adjustments", "tile_render"]
  ```
- Daemon 啟動外掛子進程並透過環境變數注入:
  - `LOOPDECK_WS_URL=ws://127.0.0.1:<port>/v1`
  - `LOOPDECK_PLUGIN_ID=<id>`
  - `LOOPDECK_TOKEN=<random hex secret, generated once per daemon run>`
- 外掛隔離與容錯:
  - 任何單一外掛崩潰僅影響其子進程, Daemon 自動透過指數退避重啟 (`1s -> 2s -> 4s`, 連續 5 次失敗才標記停用並把對應格位畫上錯誤角標), 絕不拖垮硬體通訊.
  - 外掛 stdout/stderr 以附加模式寫入 `%LOCALAPPDATA%\Loopdeck\logs\plugin-<id>.log` (id 會被淨化為檔名, 啟動時若檔案超過 1 MiB 則截斷, 無法開檔時退回丟棄輸出).
  - 呼叫逾時機制 (`invoke` 預設 `2000` ms, `render` 預設 `500` ms).

### 4.2 JSON-RPC 2.0 訊息契約

**外掛 -> Daemon (主動註冊與狀態推送)**:

- `plugin.register`: `{ token, protocol_version: "1.0", actions: [...], adjustments: [...] }` -> 向 Daemon 宣告能力清單.
- `tile.update` (notification): `{ target_action_id, params?, text?, subtext?, fg_color?, bg_color?, accent_color?, badge?, image_base64?, image_format?: "png" | "svg" }` -> 外掛狀態變化時主動重繪實體螢幕格位 (由 Daemon 依 `image_format` 縮放轉為 `RGB565 LE` 送出 `0x10`, 外掛完全不需處理硬體協議!).
  - `params` 有給時只更新 `params` (正規化後) 完全相同的按鍵, 省略則更新該 `plugin` + `target_action_id` 的所有按鍵 (舊行為); 同一外掛動作搭配不同 `params` 的兩顆按鍵因此可顯示不同內容. 省略 `params` 的更新會取代先前針對特定 `params` 的覆寫.
  - `image_base64` 解碼後超過 256 KiB 會被拒絕: 訊息帶 `id` 時回 JSON-RPC `-32602`, 通知則只寫 warn log (base64 長度已足以證明過大時不解碼).
  - 圖示以 `image_base64` (PNG, 或 `image_format = "svg"`) 傳入 (已存在, 供外掛顯示視窗或 App 圖示), 由 Daemon 縮放到格位; 不需要另一個 `icon_png_base64` 欄位.
- `adjustment.value` (notification): `{ adjustment_id, params?, display_value, normalized?: 0.0..1.0 }` -> 最新 `display_value` 依 (`plugin`, `adjustment_id`, 正規化 `params`) 儲存, 供按鍵的 `value_from` 顯示; `params` 省略則適用於該 adjustment 的所有 `value_from` 按鍵.

**Daemon -> 外掛 (事件分派與請求)**:

- `action.trigger`: `{ action_id, params, event: "press" | "release" | "long_press" | "cancel" }`. 每個 `press` 都有對應的 `release`. 圓鍵 (`round2..4`) 綁定 `plugin.action` 且沒有 `long_press_action` 時, 按下即送 `press`, 放開送 `release`; 按住滿 `long_press_ms` 當下 (不等放開) 送一次 `long_press`, 之後放開仍送 `release`. 觸控鍵相同, 但 `press` 要等確定不是滑動才送: 點按在放開時送 `press` 緊接 `release`, 按住滿時間時送 `press` 緊接 `long_press`. 滑動或手指移出格位時, 起點的外掛不會收到任何事件. 按住途中裝置斷線時, 在 `release` 前先送 `cancel`, 表示這次不算點按. 頁面或資料夾的 `on_swipe_left` / `on_swipe_right` 綁定 `plugin.action` 時, 每次滑動送 `press` 緊接 `release`. 要區分點按與長按的外掛應在 `release` 才執行點按, 並在收到 `long_press` 或 `cancel` 後略過該次 `release`. 設有 `long_press_action` 的按鍵與 `round1`: 長按動作同樣在按住滿時間時執行; 短按於放開時送 `press` 緊接 `release`. 旋鈕每刻度與旋鈕按下也送 `press` 緊接 `release`. 外掛應忽略不認得的 `event`.
- `adjustment.turn`: `{ adjustment_id, params, delta: i32 }` (正值順時針, 負值逆時針).
- `tile.render`: `{ action_id, params, width: 90, height: 90 }` -> Daemon 換頁或初次載入時向外掛索取最新圖示.
- 外掛送出帶 `id` 但方法未知的請求時, Daemon 回覆 JSON-RPC 錯誤 `-32601` (method not found); 不帶 `id` 的 notification 則靜默忽略.
- 外掛註冊後, Daemon 對每個外掛只記錄一次警告 (內容改變才再記): profile 按鍵, `value_from` 或 tray 項目引用了外掛未註冊的 `plugin.action` / `plugin.adjustment` id, 以及 `plugin.toml` 的 `capabilities` 含有未知值 (已知: `actions`, `adjustments`, `tile_render`).
- `lifecycle.shutdown`: Daemon 關閉前通知外掛優雅結束 (`grace period = 3000ms` 後 SIGTERM/TerminateProcess).

## 5. v1 內建標準動作清單 (Rust Built-ins) [Inferred]

對標 `DefaultWinPlugin.dll` 與 `GenericPlugin.dll` 中不依賴社群生態即可高頻使用的功能, v1 直接內建於 `loopdeck-runtime` (使用原生 Win32 API 實作, 零外部執行時期開銷):

1. **鍵盤與快速鍵 (`builtin.key.*`)**:
   - `shortcut` (組合鍵如 `Ctrl+Shift+S`, 使用 Win32 `SendInput` `KEYBDINPUT`)
   - `tap` (單鍵含 `F13..F24`, Media Keys `VK_VOLUME_*`, `VK_MEDIA_*`)
   - `text` (`KEYEVENTF_UNICODE` 直接送出任意 Unicode 文字串; 先展開 `%date%` `%time%` `%datetime%` `%year%` `%month%` `%day%` `%weekday%`, `%%` 為字面 `%`, 未知 `%name%` 原樣保留; `via_clipboard = true` 改以剪貼簿 + `Ctrl+V` 貼上並於稍後還原先前的文字)
   - `hold` (`key`, `duration_ms` 預設 100 / 上限 5000: 按下, 等待, 放開; 於動作工作執行緒上等待, 不阻塞事件迴圈; 例如單獨 `Alt` 啟用功能表列)
   - 另新增按鍵名稱: `browser_back/forward/refresh/stop/search/favorites/home`, `launch_mail/media_select/app1/app2`, `sleep`, `num_lock`, `scroll_lock`, `help`, `clear` (需要 extended-key 旗標者已處理)
2. **滑鼠操作 (`builtin.mouse.*`)**:
   - `click` (Left/Right/Middle/XButton; 選用 `count` 1..=3 與 `modifiers = ["ctrl", ...]`), `wheel` (垂直, 或 `horizontal = true` 水平; 選用 `modifiers`, 於同一次 `SendInput` 內按住/放開), `move` (`dx`, `dy` 相對位移, 綁旋鈕時乘上帶正負號的刻度數)
4. **剪貼簿 (`builtin.clipboard.transform`)**: `op` = `clear`, `plain_text` (只保留純文字), `upper`, `lower`, `title`, `sentence`, `toggle_case`, `url_encode`, `url_decode` (純字串轉換函式加上薄薄一層 `CF_UNICODETEXT` 讀寫).
3. **Windows 音訊與混音 (`builtin.audio.*`, 透過 WASAPI COM 介面)**:
   - `volume_step` / `toggle_mute` (系統預設輸出裝置); `input_volume_step { delta }` / `input_toggle_mute` (預設擷取裝置 `eCapture`); `play_sound { path }` (僅 `.wav`, `PlaySoundW` 非同步)
   - `app_volume_step` / `app_mute` (依進程名稱透過 `IAudioSessionManager2` 調整單一軟體音量, 取代 `DefaultWinPlugin.VolumeMixer`)
4. **視窗與系統啟動 (`builtin.sys.*`)**:
   - `launch` (執行程式與參數; 選用 `activate_if_running = true`: 若該執行檔已有可見的頂層視窗就改為聚焦它, 不再啟動第二個執行個體; 聚焦被系統拒絕時回報錯誤而不啟動), `open_url` (`ShellExecuteW`, 僅 http/https), `open_path`
   - `open_uri { uri }` (白名單: `ms-settings:`, `ms-screenclip:`, `shell:`, `calculator:`, 其餘於 `validate` 即拒絕), `lock_workstation` (`LockWorkStation`)
   - `focus_window { process, title_contains? }` (由 Z 順序最上層起找第一個可見視窗, 最小化則還原; 找不到則回報錯誤)
   - `macro` (順序執行多步驟動作並支援 `delay_ms`, 內建遞迴深度上限防護)
5. **裝置內部控制 (`internal.*`)**:
   - `page.next`, `page.prev`, `page.goto`, `folder.open`, `folder.back` (`RoundButton1` 預設動作)
   - `profile.step { delta }`: 依序切換 profile (預設的在最前, 其餘依名稱), 到底會繞回. 旋鈕或圓鈕觸發後 1.5 秒內再轉或再按會繼續切, 不管新 profile 在該控制項綁了什麼; 動到其他控制項或停頓後就交還給畫面上的 profile
   - 手動打開的 profile (`profile.switch`, `profile.step`) 會留住, 直到有專屬 profile (`process_names`) 的程式到前景, 或手動回到 `default_profile`
   - `profile.toggle_lock`, `profile.switch`, `brightness.step`, `sleep`
   - `plugin.restart { plugin }`: 停止並重新啟動該外掛子進程, 同時清除 faulted 狀態與 `ERR` 角標 (`plugin` 於 `validate` / 熱重載時對照 `plugins_dir` 內的 manifest id)
   - `follow_app.toggle`, `follow_app.set { enabled }`: 執行期開關前景 App 自動切換 profile (不改寫設定檔, 熱重載後仍保留; 重新開啟時立即依目前前景 App 套用)
6. **範例 profile**: `config/profiles/windows-shortcuts.toml` (標準 Windows 快速鍵三頁, 不綁定任何 App, 以 `internal.profile.switch` 切換).
7. **前景 App 辨識**: UWP 應用程式的最上層視窗屬於 `ApplicationFrameHost.exe`; Daemon 會改取其子視窗中屬於不同進程的 App (例如計算機為 `CalculatorApp.exe`), 因此 profile 的 `process_names` 填真正的 App 進程名稱即可; 找不到時退回 `ApplicationFrameHost.exe`.
8. **WebSocket 控制幀 (`loopdeck-proto::WsDecoder`)**: `push` 只回傳資料幀 (binary 資料幀處理不變), ping/pong 被丟棄, close 幀以 `ProtoError::WsClosed` 呈現 (先送出同批已收到的資料, 下一次呼叫才回錯); `push_frames` 回傳含控制幀的 `WsFrame`, 搭配 `encode_ws_pong_frame` 可回應 ping (傳輸層 `loopdeck-device` 尚未接線).

### 3.1 Idle 螢幕保護程式 (screensaver)

- `[device]` 新增三個選用鍵 (缺省值保持舊行為, 既有 TOML 不需修改): `screensaver_mode` (`blank` 預設, `starfield`, `life`, `snow`, `led_rainbow`), `screensaver_interval_ms` (預設 `1000`, 下限 `250`, 低於時 `validate` 與熱重載記 warn), `screensaver_dim_level` (預設 `2`, 範圍 `0..=10`, 只用於 `starfield` / `life`).
- 狀態由 `RuntimeState` 持有 (`sleeping` 之外多一個 `saver`: 模式, 種子, 影格序號, Life 棋盤, `frame_in_flight`), 由 daemon 每次迴圈呼叫 `tick` 推進; 沒有第二個狀態機. `blank` 與 `internal.sleep` 走原本的 `SetBacklight(0)` + `SetLeds` + `BlankScreen`.
- `starfield` / `life` 進入時送 `SetBacklight(dim)`, LED 全滅, 並發出 `RuntimeEffect::ScreensaverFrame` (完整 `480x270` RGB565 LE, daemon 以單一 `0x10 UpdateImage` 送出, 同時 `invalidate_all` 圖塊快取). 影格是純函式 (`loopdeck-render::screensaver`: `starfield_frame_rgb565_le(seed, step)`, `LifeBoard`, `hue_to_rgb`, `rainbow_led_colors(step)`), 種子明確傳入, 測試可重現.
- 不排隊: daemon 寫完後呼叫 `screensaver_frame_done(now)`, 下一張影格在其後再過 `screensaver_interval_ms` 才會產生; 寫入較慢時只會降低幀率. 任何觸控, 旋鈕或按鍵照舊喚醒 (`initial_effects`: 背光, LED, 全部圖塊), 並清除 `saver`.
- `snow` (`loopdeck-render::SnowScene`): 聖誕雪景. 天空和雪人, 聖誕樹是內建 SVG, 進入時畫一次; 雪花分三層, 落地後加到每一欄的積雪高度, 平均 27 px 時不再增加. 星星隔 1.5 到 10 秒隨機閃一次. 每 50 ms 要一格 (實機約 16 fps), 間隔從送出時算起; `screensaver_interval_ms` 只改變雪落下的速度 (1000: 0.6 倍, 500: 1 倍, 250: 1.7 倍).
- `led_rainbow`: 背光 0 + 黑屏, 每個間隔以 `SetLeds` 推進色相 (每步 15 度, 四顆相差 90 度, 依 `brightness` 縮放), 不送影像.
- 實機量測 (2026-12-28, Live S): 一張完整影格約 21 ms.
