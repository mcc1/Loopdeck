# Loopdeck Rust 重寫架構總覽 (Architecture Overview)

本文件為 Phase 1 靜態逆向研究之總架構規格書, 目標是針對已安裝的 Loupedeck `6.4.1` (`6.4.1.3246`) Windows 版軟體建立完整且可實作的技術規格, 作為後續以純 Rust 實作 Loupedeck Live S 離線守護進程 (daemon) 的設計基準.

所有分析皆於唯讀靜態環境下進行, 未對執行中的 `LogiPluginService.exe`, `LogiPluginServiceExt.exe` 與 `COM5` 硬體進行任何干預.

## 1. 目標系統與設計決策

### 1.1 目標硬體與環境 [Observed]

- 硬體裝置: Loupedeck Live S (`USB\VID_2EC2&PID_0006`, 裝置枚舉掛載於 Windows `COM5`)
- 內部裝置代號: `Loupedeck.DeviceType` enum 值 `Loupedeck50` / `LoupedeckLiveS` = `2048` (`0x800`) (`PluginApi.dll` enum 定義)
- 既有官方軟體路徑:
  - 主服務與 .NET 10.0 組件: `C:\Program Files\Logi\LogiPluginService\` (`LoupedeckService.dll`, `PluginApi.dll`, `DefaultWinPlugin.dll`, `GenericPlugin.dll`, `LoupedeckShared.dll`, `LogiPluginService.dll`, `Loupedeck5Auth.dll`, `Loupedeck5AuthWin.dll`, `Loupedeck5Cloud.dll`)
  - Electron 設定 UI: `C:\Program Files (x86)\Loupedeck\Loupedeck2\configui2\resources\app.asar`

### 1.2 已拍板之架構決策 [Observed / User Requirements]

1. **Pure Rust + 無 GUI Daemon 優先 (v1)**: 第一階段不建立桌面設定介面, 改由本地 TOML/JSON 設定檔驅動純 Rust daemon, 專注於 Live S 硬體驅動穩定性, 動作執行與低延遲畫面更新.
2. **100% 離線與零帳號綁定**: 完全移除 Logi ID / MSAL B2C 登入, 雲端設定備份/同步, Marketplace 線上安裝與遙測回傳 (`Scarif`, `Sentry`, `LogiEventTracer`), 所有組態與外掛皆儲存於本地檔案系統.
3. **Choice A: 語言無關的本機 IPC 外掛協定**: 不相容也不載入 Logitech 專有 .NET `PluginApi.dll` 二進位組件, 改為定義簡潔的本機 WebSocket + JSON-RPC 2.0 外掛協定, 讓未來外掛可用 Rust, Python, Node.js, Go 等任意語言編寫並獨立於主進程之外執行.

## 2. 現有 Loupedeck 6.4.1 架構拆解 [Observed]

根據對 `LoupedeckService.dll` (`1155` types, `ev_712abe35d6225911908eef51f1438ac6a710d25e8154750b45b339a7d1155378`, `ev_8fa84e0a4a6840eee11803710465dcc3c7adaf5910b4f5f18a52e79e639acecb`, `ev_160d1358d74362cf0fc2549ff0e47389edaed32d44e800da6f4a3ae0d272fa38`) 及相關 DLL 的分析, 現有官方架構可拆為六層:

1. **傳輸與裝置層 (`Loupedeck.Service.Devices.Loupedeck2Devices.*`)**:
   - `SerialDiscovery` 與 `SerialDeviceFilter` 透過 `VID_2EC2` (及 Razer 聯名 `VID_1532` + `PID_0D06`/`PID_0D09`) 偵測 COM 埠.
   - `SerialPortWin` + `SerialAdapter` 以 `9600 8N2` 開啟序列埠並發送 HTTP WebSocket Upgrade, 再由 `WebSocketFramer` 封裝二進位影格.
   - `Loupedeck2Device` 負責初始化交握 (`0x0E` Loopback, `0x1C` 離線 MD5 驗證, `0x04` SelfTest, `0x2D`/`0x2E` 觸覺映射), 圖片推播 (`0x10` UpdateImage / `0x0F` DrawDisplay) 與輸入事件解碼.
2. **裝置狀態與佈局層 (`DeviceState20`, `ProfileState20`, `ProfileLayout20`)**:
   - 管理 Mode / Workspace / TouchPage / EncoderPage 切換, 觸控座標格線映射 (`(y/90)*5 + (x-15)/90`), 滑動換頁, 長按鎖定預設 App, 以及螢幕保護管理 (`Loupedeck2DeviceScreenSaverManager`).
3. **動作與應用程式排程層 (`ActionExecutor`, `SupportedApplicationManager`)**:
   - 依前景視窗進程名稱切換 App Profile, 執行內建或外掛指令, 支援巨集 (`@Macro`, `@Sleep`), 遞迴深度防護與 `RegisteredActions.db` (SQLite).
4. **雙軌外掛執行期 (`PluginManager`, `PluginApi.dll`, `RemotePluginHost`)**:
   - 傳統路徑在 .NET 進程內載入 `DefaultWinPlugin.dll` (Windows 音量/切換) 與 `GenericPlugin.dll` (鍵盤/滑鼠/指令/MIDI).
   - 新路徑已引入 `RemotePlugin` + `RemotePluginMessageHandler` (`ws://127.0.0.1:<port>/remote`), 以獨立 `node22` 子進程執行遠端 JS 外掛.
5. **UI 通訊層 (`app.asar`, `DuplexWebSocketServer`)**:
   - Electron 前端 (`configui2`) 透過本機 WebSocket 與服務通訊, 但同時內嵌登入與 Marketplace 入口.
6. **帳號, 雲端與遙測耦合層 (目標移除)**:
   - `Loupedeck5Auth.dll`, `Loupedeck5AuthWin.dll` (MSAL B2C), `Loupedeck5Cloud.dll`, `LoupedeckCloudManager`, `LibraryPackageManager`, `ScarifTelemetrySender`, `ServiceTelemetrySender`, `SentryErrorMonitoring`.

## 3. 新架構設計 (Pure Rust Offline Daemon) [Inferred]

新系統移除全部 .NET 相依, Electron UI, 雲端同步, 帳號驗證與遙測管線, 將核心責任收斂為單一可預期的高效能 Rust Workspace:

```mermaid
flowchart TD
    HW["Loupedeck Live S Hardware (USB CDC COMx)"] -->|"9600 8N2 + WS Binary Frames"| DEV["loopdeck-device (Serial + WS Framer + Reconnect)"]
    DEV -->|"Decoded Input Events"| RT["loopdeck-runtime (State Machine + App Watch + Macros)"]
    RT -->|"Draw Requests (RGB565 LE / RGB888)"| RND["loopdeck-render (tiny-skia / ab_glyph / image)"]
    RND -->|"0x10 UpdateImage / 0x02 SetRgb"| DEV
    CFG["Local TOML/JSON Configs & Assets"] -->|"Load & Hot-Reload"| RT
    RT -->|"Dispatch Built-in Actions"| WIN["Win32 NativeExecutor (SendInput / WASAPI / Process)"]
    RT <-->|"ws://127.0.0.1:port/v1 (JSON-RPC 2.0)"| IPC["loopdeck-ipc (Plugin Supervisor & Session Token)"]
    IPC <-->|"Child Process / External Tool"| PLG["Out-of-Process Plugins (Any Language)"]
```

對比官方架構的核心優勢:

- **純本地狀態**: 不再存在未登入功能受限或背景連線 `datapipeline.logitech.io`, `ldbackend.blob.core.windows.net` 與 B2C 權限伺服器之行為.
- **記憶體安全與低開銷**: Rust `tokio` 非同步架構取代 .NET 10 runtime + Node.js runtime + Electron (`30+ MB` JS bundle).
- **明確的硬體抽象邊界**: `loopdeck-proto` 僅處理純資料封包編解碼 (無 I/O), 便於在沒有實體裝置時以單元測試完整驗證協議位元組序與影格封裝.

## 4. 階段路線圖 (Roadmap)

### Phase 1: 逆向工程與規格書產出 (本階段 - 已完成核心取證)

產出 `H:\project\Loopdeck\docs\` 下四份完整規格文件:
1. [00-architecture-overview.md](file:///H:/project/Loopdeck/docs/00-architecture-overview.md) - 整體架構對照與路線圖
2. [01-live-s-hardware-protocol.md](file:///H:/project/Loopdeck/docs/01-live-s-hardware-protocol.md) - Live S 有線通訊協定與實機驗證清單
3. [02-plugin-and-runtime-design.md](file:///H:/project/Loopdeck/docs/02-plugin-and-runtime-design.md) - Rust Workspace, 設定檔格式, Choice A IPC 協定與內建動作
4. [03-account-gates-and-exclusions.md](file:///H:/project/Loopdeck/docs/03-account-gates-and-exclusions.md) - 帳號限制, 雲端機制與遙測清單及移除方針

### Phase 2: Rust 最小可行原型與 COM5 實機協定驗證

- 建立 `loopdeck-proto` 與 `loopdeck-device` crate.
- 在取得使用者同意關閉官方 `LogiPluginService.exe` 後, 直接對 `COM5` 執行唯讀測試探針, 驗證 [01-live-s-hardware-protocol.md](file:///H:/project/Loopdeck/docs/01-live-s-hardware-protocol.md) 中的 "Phase 2 Live COM5 Verification Checklist" (包含 DTR/RTS, `0x04` SelfTest 位元遮罩, `0x1C` Auth 是否強制, 左/右旋鈕 `ControlCode`, 與觸控區 RGB565 LE 顯示測試).

### Phase 3: Runtime, Built-ins 與 Choice A Plugin 生態實作

- 實作 `loopdeck-render` (文字與圖示渲染引擎), `loopdeck-runtime` (前景視窗監聽, Page/Folder 狀態機, 巨集, 螢幕保護).
- 實作 Win32 內建動作庫 (熱鍵/打字, 媒體控制, WASAPI 音量混音, App 啟動與 Shell 指令).
- 實作 `loopdeck-ipc` 守護與第一個外部參考外掛.

## 5. 主要證據索引表 (Craft Anything Evidence Index) [Observed]

| Evidence ID | 分析對象 | 用途 |
|---|---|---|
| `ev_1783da414e262778ab5b7b2c4b0b31c923ee4606defca2d76687efbaeda44a07` | `LoupedeckService.dll` (step 99) | 裝置狀態與部分佈局型別索引 |
| `ev_61db5c3eb7850276a2c406572478925f23886fea44c94988bc54a18ca22ab8e4` | `LoupedeckService.dll` (steps 108-109) | 型別與方法索引批次 1 |
| `ev_a2ecf68a224b951b9de0cf6d1587cede65b60bec1729f1c6fac63566241b326c` | `LoupedeckService.dll` (steps 110-111) | 型別與方法索引批次 2 |
| `ev_712abe35d6225911908eef51f1438ac6a710d25e8154750b45b339a7d1155378` | `LoupedeckService.dll` (0..400) | 完整 1155 型別列表 (前 400) |
| `ev_8fa84e0a4a6840eee11803710465dcc3c7adaf5910b4f5f18a52e79e639acecb` | `LoupedeckService.dll` (400..800) | 完整 1155 型別列表 (中 400) |
| `ev_160d1358d74362cf0fc2549ff0e47389edaed32d44e800da6f4a3ae0d272fa38` | `LoupedeckService.dll` (800..1155) | 完整 1155 型別列表 (後 355) |
| `ev_bd9a855b063df806c03459004b00fa15c6942c998e29ef30c94ac14fb28e18e2` | `LoupedeckService.dll` (step 129) | Loupedeck2Devices IL 與欄位萃取 |
| `ev_f5a6bee090060a8e566fcb3201a3248f6ec0d67008f850242bd4faea6da8def9` | `PluginApi.dll` (`BitmapImage`) | SDK 圖像載入與轉換進入點 |
| `ev_61ef9a19dd561c96f77d93cd9912071093c9bdbfab216b51808831271b0fd3c8` | `PluginApi.dll` (type `u`) | 資源解壓縮常數輔助驗證 |
| `ev_390dd36443a6bc5a026f4bf8a112a56629287c730bb69c9bf153ff4d2520a7e7` | `LogiPluginService.dll` | 服務宿主與視窗框架檢視 |
| `ev_9aa961795b00d64446134724eb685bbee97d0c328171475cbefc916b269ca7a0` | `Loupedeck5Cloud.dll` | `LoupedeckCloudClient` 雲端介面 |
| `ev_aaea02691f802a1931d13e78251d0b768ddeee204127923d140a7fdc2928274c` | `Loupedeck5AuthWin.dll` | MSAL B2C Windows 原生登入流程 |
| `ev_9d4e6050c997622c414206fcfc3d754ab5a5abe500e9bac9affd0c1365844c12` | `app.asar` | Electron 前端封裝檔案清單與雜湊 |
