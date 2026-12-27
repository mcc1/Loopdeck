# Chrome 與 VS Code 橋接 (App bridges)

`appbridge` 外掛 (`crates/loopdeck-plugin-appbridge`) 讓按鍵直接以 id 執行瀏覽器 / 編輯器指令, 並把 App 狀態顯示在圖塊上, 取代送出快速鍵的做法. 它是一般的 Choice A 外掛 (見 `docs/02-plugin-and-runtime-design.md` section 4), 另外自己在 `127.0.0.1` 開一個 WebSocket 伺服器給兩個擴充功能連線.

## 1. 威脅模型 (五行)

1. 伺服器只綁 `127.0.0.1`, 並拒絕非 loopback 的對端與非 loopback 的 `Host` 標頭 (防 DNS rebinding).
2. 連線後第一則訊息必須是 `hello` 並帶隨機 token (64 hex, 首次啟動產生, 存於 `%LOCALAPPDATA%\Loopdeck\appbridge\token.txt`, 檔案 ACL 盡力限縮為目前使用者); token 錯誤即關閉.
3. `Origin` 只接受 `chrome-extension://...` 與無 Origin (Node 用戶端); `http(s)` 網頁來源在握手即回 403, 網頁無法連入.
4. 能讀到 token 的程式 (同一使用者的任何行程) 就能下指令: Chrome 指令是固定表; VS Code 指令受 `loopdeck.allowedCommands` / `loopdeck.deniedCommands` 限制, 但預設含 `terminal.run`, 等同讓持有 token 者在你的終端機執行文字.
5. 外掛只對守護行程的 loopback IPC 與自己的 loopback 埠通訊, 無任何對外連線; 擴充功能不含遠端程式碼, Chrome 擴充功能無 host 權限.

## 2. 安裝

守護行程端: `config/plugins/appbridge/plugin.toml` 已在 `plugins_dir` 內. 以 `cargo build --release -p loopdeck-plugin-appbridge` 建置後, 讓 `loopdeck-plugin-chrome-vscode.exe` 與 `loopdeck-core.exe` 位於同一資料夾 (`target\release`), 重啟守護行程 (熱重載也會啟動新外掛). 首次啟動會建立 token 檔. 埠預設 `47821`, 要改就在 `plugin.toml` 的 `command` 加 `"--port", "47900"` (或環境變數 `LOOPDECK_APPBRIDGE_PORT`), 擴充功能端同步改.

### Chrome (Load unpacked, 不上架)

1. 開 `chrome://extensions`, 開啟右上角「開發人員模式」.
2. 「載入未封裝項目」, 選 `H:\project\Loopdeck\extensions\chrome`.
3. 在該擴充功能的「詳細資料 > 擴充功能選項」貼上埠與 token (`token.txt` 內容), 按「Save and connect」, 狀態列應顯示 `connected`.
4. (選用) `window.new_incognito` 不需額外設定就會開窗. 但要讓分頁指令和狀態圖塊也能用在無痕視窗, 需在詳細資料開啟「在無痕模式下啟用」.
- 需要 Chrome 116 以上 (擴充功能 service worker 內的 WebSocket). 權限: `tabs` (讀標題 / 網址), `sessions` (復原關閉的分頁), `storage` (存埠與 token), `alarms` (斷線 watchdog).
- 保活: 連線期間每 20 秒送一則 `keepalive`, 並由 `chrome.alarms` 每 30 秒喚醒檢查重連 (依 Chrome 官方 WebSocket 文件).

### VS Code (不上架)

擇一:
- 直接跑資料夾 (不需打包): `code --extensionDevelopmentPath=H:\project\Loopdeck\extensions\vscode` 會開一個載入該擴充功能的 Extension Development Host 視窗 (只在該視窗有效).
- 不要只把資料夾複製或連結到 `%USERPROFILE%\.vscode\extensions`: 該處已有 `extensions.json` 時 (裝過任何擴充功能就會有), VS Code 1.151 不會載入它.
- 常駐安裝, 打包 `.vsix`: 在 `extensions\vscode` 執行 `npx @vscode/vsce package --allow-missing-repository` (會從 npm 下載 vsce, 由你自行執行), 再 `code --install-extension loopdeck-bridge-0.1.0.vsix`.

之後: `Ctrl+Shift+P` > 「Loopdeck: Set bridge token」貼上 token (存於 SecretStorage); 設定 `loopdeck.port` 若埠不是預設. 狀態列右側顯示 `Loopdeck: connected`.
- `engines.vscode` 為 `^1.85.0`. WebSocket 用 `extensions/vscode/wsclient.js` (RFC 6455 文字幀, 以 `net` 實作, 單一檔案), 因為全域 `WebSocket` 要 Node 22 以上才預設啟用 (Node 20.10 需旗標), 不同 VS Code 版本的 extension host 內建 Node 版本不一, 不能保證.
- 多個 VS Code 視窗各有 extension host: 指令送往最近取得焦點 (或最新連線) 的視窗.

## 3. 外掛動作

| 動作 | params | 說明 |
|---|---|---|
| `chrome` | `command`, 其餘為指令參數 | 執行 Chrome 指令; 未連線時按下只在該圖塊顯示 `offline` / `OFF`, 不送任何訊息 |
| `vscode` | `command`, `args = [...]` | 執行 VS Code 指令; `terminal.run` 用 `args = [{ text, name? }]` (也可寫 `text` / `name` 於 params 頂層) |
| `chrome_status` | `field` | 顯示狀態, 不可按: `title`, `host`, `tabs`, `audio`, `connected` |
| `vscode_status` | `field` | 顯示狀態: `branch`, `errors` (`E2 W5`), `debug`, `file`, `workspace`, `connected` |

只有 `press` 事件會執行; `release` 與 `long_press` 被忽略. 指令失敗 (例如被 allow-list 擋下) 時該圖塊顯示 `denied` / `failed` 加 `ERR` 角標, 下次成功執行或重新連線後清除.

### Chrome 指令

| 指令 | 作用 |
|---|---|
| `tab.new` / `tab.close` / `tab.duplicate` | 新增 / 關閉 / 複製目前分頁 |
| `tab.next` / `tab.prev` | 切換到下一 / 上一分頁 (循環) |
| `tab.reopen_closed` | 復原最近關閉的分頁或視窗 |
| `tab.pin_toggle` / `tab.mute_toggle` | 釘選 / 靜音切換 |
| `tab.reload` / `tab.hard_reload` | 重新整理 / 略過快取重整 |
| `window.new` / `window.new_incognito` | 新視窗 / 無痕視窗 |
| `nav.back` / `nav.forward` | 上一頁 / 下一頁 |
| `open.url` (`url`) | 開新分頁, 僅 `http(s)` |
| `open.downloads` / `open.history` / `open.bookmarks` / `open.extensions` / `open.settings` | 開對應的 `chrome://` 頁面 |
| `zoom.in` / `zoom.out` / `zoom.reset` | 依 Chrome 預設縮放級距調整 / 還原 |

不提供: `page.print` (沒有不需 `scripting` 加 host 權限的 chrome.* 列印 API, 為維持最小權限而省略), `find` (沒有開啟尋找列的 API).
狀態 (變更時推送): 作用中分頁標題, host, 是否有聲音 / 已靜音, 目前視窗的分頁數.

### VS Code

任何通過 allow-list 的指令 id 都能執行 (`vscode.commands.executeCommand(command, ...args)`), 加上 `terminal.run { text, name? }` (送文字到名為 `name` 的終端機, 不存在則建立; 未給 `name` 用作用中終端機). 預設 `loopdeck.allowedCommands`: `workbench.*`, `editor.*`, `git.*`, `terminal.run`, `testing.*`, `debug.*` (glob, `*` 比對任意字元). 另有 `loopdeck.deniedCommands` (優先於 allow), 預設 `workbench.extensions.*`, `workbench.action.terminal.sendSequence`.
狀態 (變更時推送): 工作區名稱, git 分支 (內建 git 擴充功能 API), 是否偵錯中, 診斷錯誤 / 警告數, 作用中檔名, 視窗是否有焦點.
注意: VS Code 的 Git 只在視窗有焦點時自動更新狀態. 視窗在背景時按 `git.stageAll`, 剛改的檔案可能還沒被看到; 先切回視窗, 或先執行 `git.refresh`.

## 4. 範例 profile

- `config/profiles/plugin-chrome.toml`: 3 頁 (分頁, 開啟與縮放, 狀態); 旋鈕 0 切分頁, 旋鈕 1 縮放.
- `config/profiles/plugin-vscode.toml`: 3 頁 (編輯與執行, Git, 狀態); 旋鈕 0 切編輯器.
- 兩者都沒有 `process_names`, 因此不會搶走 `vscode.toml` (按鍵快速鍵版) 的前景比對. 切換: 在任一 profile 放 `action = { kind = "internal.profile.switch", profile = "plugin-vscode" }` 的按鍵; 或要自動跟隨 App 時, 把 `process_names = ["Code.exe"]` 從 `vscode.toml` 移到 `plugin-vscode.toml` (Chrome 則填 `["chrome.exe"]`).

```toml
[[pages.buttons]]
slot = 0
label = "格式化"
action = { kind = "plugin.action", plugin = "appbridge", action = "vscode", params = { command = "editor.action.formatDocument" } }

[[pages.buttons]]
slot = 1
label = "分支"
action = { kind = "plugin.action", plugin = "appbridge", action = "vscode_status", params = { field = "branch" } }
```

## 5. 與快速鍵 profile 的差異

`vscode.toml` 對前景視窗送 `SendInput` 快速鍵: 依賴使用者的按鍵設定, 焦點在別處就送錯地方, 且無法讀取狀態. 橋接以指令 id 執行, 與焦點和按鍵設定無關, 可回報分支 / 錯誤數 / 偵錯 / 分頁等狀態到圖塊; 代價是要安裝擴充功能, 多一個本機埠與 token, 且 App 沒開時按鍵無作用 (圖塊顯示 offline).
