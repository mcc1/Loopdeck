# 帳號限制, 雲端相依與遙測移除規格 (Account Gates & Exclusions)

本文件完整盤點 Loupedeck `6.4.1` 各組件中的所有帳號登入驗證, 雲端同步, Marketplace 外掛封鎖與遙測追蹤機制, 說明其對使用者的實際限制, 並定義 Rust 重寫版的絕對排除邊界, 確保新系統 **100% 離線, 零帳號鎖定, 零背景上傳**.

## 1. 帳號與身分驗證子系統 [Observed]

### 1.1 `Loupedeck5Auth.dll` 與 `Loupedeck5AuthWin.dll`

- **組件位置**: `C:\Program Files\Logi\LogiPluginService\Loupedeck5Auth.dll`, `Loupedeck5AuthWin.dll` (`ev_aaea02691f802a1931d13e78251d0b768ddeee204127923d140a7fdc2928274c`).
- **核心介面與實作**:
  - `Loupedeck5Auth.dll :: Loupedeck.Cloud.Msal.INativeAuthenticator`: 定義 `CreatePublicClientApplication()`, `SignIn(uiLanguage, additionalParameters)`, `AcquireTokenFromCache()`, `SignOut()`.
  - `Loupedeck5Auth.dll :: Loupedeck.Cloud.Msal.NativeAuthenticationResult`: 持有 OAuth2 / OIDC 的 `AccessToken`, `IdToken`, `TokenType`, `UniqueId`, `TenandId`, `ExpiresOn`.
  - `Loupedeck5AuthWin.dll :: Loupedeck.Cloud.Msal.NativeAuthenticator`: 實際相依 `Microsoft.Identity.Client` (MSAL), 呼叫 `WithB2CAuthority`, `WithRedirectUri`, 並於本機維護 `UserTokenCache`.

### 1.2 `Loupedeck5Cloud.dll`

- **核心型別 (`ev_9aa961795b00d64446134724eb685bbee97d0c328171475cbefc916b269ca7a0`)**:
  - `Loupedeck.Cloud.LoupedeckCloudClient`: 載入 `NativeAuthenticationLoader`, 背景執行 `LoginAsync`, `LogoutAsync`, `TryGetUserDataFromCache`.
  - `ParseLoupedeckUserData` / `ParseIdToken`: 解碼 JWT `IdToken` 並萃取 `LoupedeckUserData` (`FirstName`, `LastName`, `DisplayName`, `EmailAddress`, `AccountId`, `AccessToken`).

### 1.3 `LoupedeckService.dll :: LoupedeckCloudManager` & `UserAccountManager`

- `LoupedeckCloudManager`:
  - 連線後端環境區分 `'ldbackend'` (Production) 與 `'ldbackendstaging'` (`ServiceHelpers.get_IsProduction`).
  - `IsUserLoggedIn`: 需同時確認 `LoupedeckCloudManager.get_UserInfo().Id` 與 `UserAccountManager.get_IsLoggedIn` (`UseFakeUserForLogin` 僅供開發測試).
  - `GetSoftwareUpdateInfo`: 呼叫 `/api/update/` / `/update/` 檢查軟體更新 (`CloudUpdateInfo.DownloadUrl`, `Hash`).

## 2. 雲端下載, Marketplace 與授權閘道 [Observed]

### 2.1 `LoupedeckService.dll :: LibraryPackageManager` & `PluginInstaller`

- **Marketplace API 與資源儲存**:
  - `LibraryPackageManager` 與 `PluginInstallerPackageDownloader` 透過 `ServiceHelpers.GetCloudBaseUrl()` 請求 `/api/v1/package/` 與 `/v1/storage/key/` 取得 Marketplace 目錄與授權資訊 (`MarketplaceInfo.bin` 加密快取).
  - 從字串表中可觀察到雲端閘道狀態與授權旗標: `'LoginRequired'`, `'LoginInfoRequired'`, `'License'`, `'LicenseChanged'`, `'LicenseUrl'`, `'UserLoginStatusChanged'`.
  - 套件型別涵蓋 `plugin4` (`.lplug4`), `profile5` (`.lp5`), `iconlibrary` (`.licons`), `soundlibrary` (`.lsounds`).
- **Azure Blob Storage 與線上資源相依**:
  - `PluginManager.OnGetOnlineFileContentRequest` 會組裝 `https://<BackendStorageAccountName>.blob.core.windows.net/plugins/<PluginName>/<FileName>` (其中帳號為 `ldbackend` / `ldbackendstaging`).
  - `RemotePluginHostManager.InstallPluginHost` 會自動從 `https://downloads.logitechg.com/node/22/` 下載 `node22_win` tar.gz 至 `PluginHosts\node22`, 以支援 Node.js 遠端外掛.

### 2.2 Electron UI 登入與 Marketplace 閘道 (`app.asar`)

透過 `core_archive_show` (`ev_9d4e6050c997622c414206fcfc3d754ab5a5abe500e9bac9affd0c1365844c12`) 與針對性靜態字串掃描 `configui2\resources\app.asar`:

- `main.prod.js` 與 `dist/816.renderer.prod.js` 包含:
  - 帳號與商城 UI 控制碼: `signInButton`, `marketplaceButton`.
  - 外部網址相依: `https://loupedeck.com/account`, `https://loupedeckmp.logi.com`, `https://sandbox.loupedeckmarketplace.com`, `https://download.loupedeck.com/software/latest-win`, `https://support.loupedeck.com/release-notes-6.4.1`.

## 3. 遙測, 錯誤追蹤與行為收集 [Observed]

### 3.1 `ScarifTelemetrySender` & `ServiceTelemetrySender` (`LoupedeckService.dll`)

- **上傳端點 (`GetScarifServerUrl`)**:
  - Production: `https://datapipeline.logitech.io/ingest`
  - CN 區域 (`Region == "CN"`): `https://datapipeline.services.logitechg.com.cn/ingest`
  - Staging: `https://stg-datapipeline.np.logitech.io/ingest`
- **事件追蹤範圍 (`ServiceTelemetrySender`)**:
  - 帳務事件: `SignIn`, `SignOut`
  - 硬體連線與韌體: `DeviceConnect` (`pid`, `fw_ver`, `conntype`), `DeviceDisconnect`, `FirmwareUpdateStarted` / `Success` / `Error`, `HapticsChanged`
  - **高頻行為統計 (`TrackCounterEvents`, 每 300s 批次彙整上報)**:
    - `RegisterButtonClick` & `RegisterEncoderRotation` (`serial_num`, `pid`, `btnid`, `maptskid`, `profileid`, `pluginname`, `appid`, `clicks`)
    - `ApplicationSwitching` (`followmode`, `appname`), `ButtonMap`, `AddProfile`, `RemoveProfile`, `PluginUse` (`actionminutes`, `clicks`), `PluginNotLoaded`, `LibraryPackageInstalled` / `Uninstalled`

### 3.2 `SentryErrorMonitoring` & `LogiEventTracingMessageHandler`

- 服務廣泛在錯誤處與設定檔切換時呼叫 `Loupedeck.SentryErrorMonitoring` (`AddBreadcrumb`, `UpdateContext` `"Logi Plugins"` / `"Logi Connection"` / `"Logi Profile"`, `UpdateGlobalScopeDeviceData`, `ReportPluginInstallationFailure`), 並於 `LoupedeckService.dll` 提供 `logiEventTracing` 通道 (`LogiEventTracingMessageHandler`).

## 4. 重要真相: 哪些核心功能其實本來就不必帳號? [Observed]

對照硬體層與執行期分析結果, 可明確區分官方 "人工綁定的雲端服務" 與 "技術上原生的本地功能":

| 功能類別 | 官方軟體現況 | Rust 重寫版處置 | 依據來源 |
|---|---|---|---|
| 硬體連線驗證 (`0x1C Authenticate`) | 100% 本地離線 AES 解密 + MD5 挑戰回應 | **保留 (完全離線實作)** | `LoupedeckService.dll :: Loupedeck2Device.Authenticate` |
| 按鍵/旋鈕/觸控輸入與繪圖 | 100% 本地 USB COM 埠通訊 | **完整重寫 (Rust)** | `LoupedeckService.dll :: Loupedeck2Device`, `EventQueueHandler` |
| Profile / 頁切換 / 前景 App 跟隨 | 本地 XML/JSON 與 Windows 進程監聽 (雲端僅用於登入後同步/備份) | **純本地 TOML/JSON + Hot-Reload** | `ProfileLayout20`, `SupportedApplicationManager` |
| 本機外掛執行 | 需經官方 `.lplug4` 封裝與 Marketplace/本地安裝檢查 | **改為 Choice A 本地目錄 + JSON-RPC 2.0** | `RemotePlugin`, `PluginManager` |
| Logi ID / MSAL B2C 登入 | 綁定 `Loupedeck5Auth*.dll`, `Loupedeck5Cloud.dll`, `signInButton` | **徹底移除 (Exclusions)** | `NativeAuthenticator`, `LoupedeckCloudClient` |
| Marketplace 下載與授權檢查 | 綁定 `loupedeckmp.logi.com`, `LoginRequired`, `LicenseUrl`, Azure Blob | **徹底移除 (Exclusions)** | `LibraryPackageManager`, `PluginInstaller` |
| Scarif / Sentry / Auto-Update | 背景持續上報按鍵點擊次數, App 使用紀錄, 序號與更新檢查 | **徹底移除 (Exclusions)** | `ScarifTelemetrySender`, `ServiceTelemetrySender` |

## 5. Rust 重寫版絕對排除清單 (Explicit Exclusions)

在未來的 Rust Workspace (`H:\project\Loopdeck`) 中嚴格禁止引入以下任何機制:

1. **禁止任何外部網路連線於核心 Daemon**: `loopdeck-daemon`, `loopdeck-device`, `loopdeck-runtime` 不得包含任何 HTTP/HTTPS client 用於驗證登入, 授權檢查, 雲端備份, 軟體更新檢查或遙測上傳. (註: 外部 Choice A 外掛若自身業務需要聯網, 如控制 OBS/Twitch/Spotify/Home Assistant API, 屬於外掛本身職責, 與 Daemon 本體無關.)
2. **禁止帳號系統與授權檔概念**: 沒有 `UserAccountManager`, 沒有 token cache, 沒有功能鎖定 (feature flagging by account tier). 所有硬體 15 顆觸控鍵, 2 顆旋鈕, 4 顆圓鍵 RGB, 震動回饋與多 App 自動切換皆預設全功能解鎖.
3. **禁止行為追蹤 (Telemetry) 與雲端錯誤上報**: 僅寫入本地可控制的輪替日誌 (`tracing-subscriber` 至本機檔案或 stderr), 不整合 Sentry SDK 或任何遠端分析端點.
4. **禁止下載第三方執行時期 (Runtime Auto-Download)**: 不會在背景偷偷下載 `nodejs` 壓縮檔 (`RemotePluginHostManager` 行為); 使用者若要跑 Node.js 或 Python 外掛, 明確在 `plugin.toml` 指定本機已安裝的執行檔或直接執行編譯好的二進位檔.
5. **獨立的本地備份策略**: 使用者設定即為純文字 `config.toml` 與 `profiles/*.toml`, 可直接由使用者自行以 Git, Syncthing 或任意資料夾同步工具備份, 無需專用 `.backup` 加密歸檔或帳號綁定雲端空間.
