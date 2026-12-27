# Loupedeck Live S 硬體通訊協定規格書 (Hardware Protocol)

本文件詳細定義 Loupedeck Live S (`USB\VID_2EC2&PID_0006`, `DeviceType = Loupedeck50 / 0x800`) 與主機之間透過 USB CDC-ACM 虛擬序列埠進行通訊的所有協定細節, 所有規則皆整理自 `LoupedeckService.dll` 與 `PluginApi.dll` 之靜態 IL 逆向結果.

## 1. 裝置識別與序列埠參數 [Observed]

### 1.1 USB 裝置篩選 (`LoupedeckService.dll :: SerialDeviceFilter.IsSupportedSerialDevice`)

- 支援廠商 ID 字串:
  - `VID_2EC2` (Loupedeck 全系列, 含本次目標 Live S `PID_0006`)
  - `VID_1532` (Razer 聯名款) 搭配 `PID_0D06` 或 `PID_0D09`
- 裝置能力定義 (`LoupedeckService.dll :: SupportedDevices`):
  - `DeviceType`: `Loupedeck50` / `LoupedeckLiveS` = `2048` (`0x800`) (`LoupedeckDeviceTypeAliases` / `Loupedeck.DeviceType`)
  - `GetNumberOfTouchButtons(0x800)` = `15`
  - `GetNumberOfEncoders(0x800)` = `2`
  - `GetNumberOfRoundButtons(0x800)` = `4`
  - `GetNumberOfSquareButtons(0x800)` = `0`
  - `GetNumberOfWheels(0x800)` = `0`
  - `HasLeds(0x800)` = `true`

### 1.2 序列埠連線參數 (`LoupedeckService.dll :: SerialPortWin.Open` / `SerialAdapter.DoConnect`)

- Baud Rate: `9600` (USB CDC-ACM 實際為全速/高速 USB 傳輸, 此值主要用於滿足驅動開啟規範)
- Data Bits: `8`
- Parity: `0` (`Parity.None`)
- Stop Bits: `2` (`StopBits.Two`)
- 逾時設定: `ReadTimeout = 1000` ms, `WriteTimeout = 1000` ms
- Flow Control / DTR / RTS: `SerialPortWin.Open` 未顯式覆寫 `Handshake`, `DtrEnable`, `RtsEnable`, 因此沿用 .NET `SerialPort` 預設值 (`Handshake.None`, `DtrEnable = false`, `RtsEnable = false`). [Inferred: Windows 上 Rust `serialport` crate 預設行為可能需測試是否要開啟 DTR, 見第 8 節清單]

## 2. WebSocket-over-Serial 握手與影格封裝 [Observed]

Loupedeck Live S 並非直接收發裸二進位封包, 而是在序列埠之上模擬一次標準 HTTP WebSocket Upgrade, 之後所有資料均以 RFC 6455 Binary Frame 傳輸.

### 2.1 握手交握 (`SerialAdapter.DoConnect`)

主機開啟序列埠後立即透過序列埠寫入以下 ASCII HTTP 請求:

```http
GET /index.html HTTP/1.1\r\n
Connection: Upgrade\r\n
Upgrade: websocket\r\n
Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n
\r\n
```

- 主機等待裝置回傳 HTTP header 結尾標記 `\r\n\r\n`, 逾時上限為 `2500` ms.
- 若握手失敗或斷線重連 (`SerialAdapter.SendBreak`), 主機呼叫 `SetBreakState(true)` 維持 `100` ms, 再 `SetBreakState(false)` 維持 `100` ms 以重置裝置通訊狀態機.

### 2.2 WebSocket 影格格式 (`WebSocketFramer.Send` / `WebSocketFramer.Receive`)

**Host -> Device (`WebSocketFramer.Send`)**:

- Opcode Byte `[0]`: `0x82` (`FIN = 1`, `Opcode = 2` Binary Frame)
- Payload Length & Mask Bit (`Byte [1]` + 擴充長度):
  - 若 `len < 126`: `Byte [1] = 0x80 | len`
  - 若 `126 <= len < 65536`: `Byte [1] = 0x80 | 126`, 接 2 bytes Big-Endian uint16 長度
  - 若 `len >= 65536`: `Byte [1] = 0x80 | 127`, 接 8 bytes Big-Endian uint64 長度
- Masking Key (固定 4 bytes): `[0x00, 0x00, 0x00, 0x00]` (雖設了 MASK bit `0x80`, 遮罩金鑰全為 0 故 payload 不需 XOR 運算)
- Payload: Loupedeck 二進位協議封包

**Device -> Host (`WebSocketFramer.Receive`)**:

- 接收緩衝區大小固定 `4096` bytes (`WebSocketFramer::d`).
- 依標準 RFC 6455 解析封包邊界後, 將每個完整 frame payload 交由 `Loupedeck2Device/a.OnDataReceived` 處理.

## 3. 二進位封包表頭與交易序號 (Transaction Correlation) [Observed]

所有封裝於 WebSocket Binary Frame 內的通訊封包皆遵守以下 3-byte 表頭格式 (`Loupedeck2Device.PackMessage`, `Loupedeck2DeviceMessageRequest`, `Loupedeck2Device/a.SendMessage`):

| Byte Index | 欄位名稱 | 規則說明 |
|---|---|---|
| `[0]` | `Length` | `min(total_packet_len, 255)` (`0xff`). 當封包總長度超過 255 bytes (如傳圖) 時固定寫 `0xff`, 實際長度已由外層 WebSocket frame 界定 |
| `[1]` | `MessageType` | 指令或事件類型位元組 (詳見第 4 與 第 5 節) |
| `[2]` | `TransactionId (tid)` | 由發送執行緒 `Loupedeck2Device/a.SendMessage` 自動填入 `1..=255` 遞增序號 (`255` 後繞回 `1`, 不為 `0`); 裝置主動回傳的非同步輸入事件 `tid` 為 `0` (或依回應 `MessageType` 與 `tid` 透過 `GetMessageId = (msg[1] << 8) \| msg[2]` 配對) |
| `[3..]` | `Payload` | 各指令專屬參數資料 |

- 特殊序列同步: `Loupedeck2Device/a.SendMessage` 發送 `0x0C` (`ReadProductionData`) 前會清空內部暫存接收緩衝區 (`g`).
- 請求/回應架構: `Loupedeck2Device/d` 維護背景佇列 (`MessageRequest_<DeviceId>`), `SendAndReceive` 預設等待 `30000` ms (`Loupedeck2Device.SendAndReceive` 呼叫層則帶入 `2500` ms).

## 4. 初始化流程與指令清單 (Host -> Device) [Observed]

### 4.1 `Loupedeck2Device.Open` 初始化順序

1. 開啟底層 `SerialAdapter` / WebSocket 連線 (`Open` -> `DoConnect`).
2. 確認狀態: 可執行 `0x0E` (`Loopback`, 16-byte echo).
3. 本地裝置認證 `0x1C` (`Authenticate`):
   - **重要發現**: 此驗證完全離線執行, 不連線雲端伺服器!
   - 主機產生 16-byte 隨機 challenge 並連同 `0x1C` 送出.
   - 主機本地使用硬編碼 AES 金鑰 `'<redacted-aes-key>'` 解密內嵌密文 `'<redacted-encrypted-secret>'` 取得 16-byte secret, 再計算 `MD5(secret + challenge)` (`32` bytes 串接後取 `16` bytes MD5), 比對裝置回傳長度為 `19` bytes 封包的 `[3..19]` 是否一致.
4. 查詢裝置中繼資料:
   - `0x07` `GetFirmwareVersion`: 回傳 12 bytes (包含 Core / IO / BT 版本號).
   - `0x03` `GetSerialNumber`: 回傳 31 bytes (UTF-8 trim 後即序號).
   - `0x0D` `GetHardwareInfo`: 回傳 24 bytes (或 15 bytes 舊版), `Loupedeck2DeviceHardwareInfo` 解析 `[3..15]` = `McuId`, `[15..19]` BE uint32 = `CpuId`, `[19..23]` BE uint32 = `DbgMcuRegister` (`0x450` = STM32H74x/75x, `0x480` = STM32H7Ax/Bx), `[23]` = `DeviceType`.
   - `0x04` `GetSelfTestReport`: 回傳 7 bytes.
     - 若 `LoupedeckDeviceType == 0x800` (`Loupedeck50`), 無論 SelfTest 位元為何皆強制設定 `HasAdvancedHaptics = true`; 非 Live S 機種則檢查 bit `0x1000` (`HasAdvancedHaptics`).
     - Bit `0x2000` 表示裝置支援 RGB888 格式 (`IsRgb888ImageFormatSupported`).
     - Live S (`0x800`) 固定設定 `IsDirectFullDraw = true` (`IL_0ccd-0ce6`).
5. 讀取/套用背光與震動設定 (`0x1A` `ReadConfigurationRegister` register `2`):
   - Bit `0x01000000` 設為 1 時取 byte0 作為震動波形索引; Bit `0x02000000` 設為 1 時取 byte1 並限制在 `1..=10` (預設 `6`) 作為背光亮度.
6. 觸覺按鍵區位映射 (`Loupedeck2Device.MapHapticButtons`):
   - 針對 `IsLoupedeck50` (`0x800`), 發送 `0x2D` (`CreateRequest(45, 125)`):
     - Header Payload: `[0x4D ('M'), 0x0F (15 buttons)]`
     - 接著迴圈 `i = 0..15` 共 15 筆 (每筆 8 bytes, `Append16(..., bigEndian: true)`):
       - `x = 15 + (i % 5) * 90` (uint16 BE)
       - `y = (i / 5) * 90` (uint16 BE)
       - `w = 90` (uint16 BE)
       - `h = 90` (uint16 BE)
     - 送出後等待 `4` bytes 回應檢查 status byte `[3]`.
   - 之後由 `Loupedeck2DeviceHapticsSender.Send` 發送 `0x2E` 設定事件觸發震動 (`[count, 0x4D ('M'), 0x00, entries...]` 其中每筆 5 bytes: `[buttonId, eventId, hapticId, delay, durationLimit]`).

### 4.2 Host -> Device 指令一覽 (`Loupedeck2Device` / `Loupedeck2DeviceMessageSender`)

| Opcode | 名稱 | Payload 格式與說明 |
|---|---|---|
| `0x02` | `SetRgb` | 接 4-byte 陣列組 `[controlCode, R, G, B]`...; Live S 對應 `RoundButton1..4` (`controlCode` = `7, 8, 9, 10`), RGB 值需先依 `brightness / 100.0` 縮放 (`Loupedeck2DeviceRgbSender.SendAll`) |
| `0x03` | `GetSerialNumber` | 無 payload; 回應 len `31`, `[3..]` 為 UTF-8 序號 |
| `0x04` | `GetSelfTestReport` | 無 payload; 回應 len `7`, 包含 `0x1000` (Haptics) / `0x2000` (RGB888) 旗標 |
| `0x06` | `ResetCore` | `[reason]` (1 byte) |
| `0x07` | `GetFirmwareVersion` | 無 payload; 回應 len `12` (Core/IO/BT 版本) |
| `0x09` | `SetBacklightLevel` | `[level]` (1 byte, 範圍 `0..=10`) |
| `0x0C` | `ReadProductionData` | 觸發 `Loupedeck2Device/a` 清空部分接收緩衝 |
| `0x0D` | `GetHardwareInfo` | 無 payload; 回應 len `24` (含 `McuId`, `CpuId`, `DbgMcuRegister`, `DeviceType`) |
| `0x0E` | `Loopback` | 16-byte echo payload; 驗證鏈路暢通 |
| `0x0F` | `DrawDisplay` | `[imageIndex (u8), displayType (u8)]` (非 DirectDraw 機種刷新畫面用; Live S `TouchDirect 'M'` 走 DirectFullDraw 不需額外發 `0x0F`) |
| `0x10` | `UpdateImage` | `[imageIndex (u8), displayType (u8), x (u16 BE), y (u16 BE), width (u16 BE), height (u16 BE), pixelBytes...]` |
| `0x17` | `EnterFlashMode` / FW | 韌體更新模式允許訊息之一 (見 `Loupedeck2Device/a.SendMessage` `IL_011d`) |
| `0x18` | `FlashCmd` | 韌體更新模式允許訊息之一 |
| `0x19` | `WriteConfigReg` | `[register (u8), value (u32)]` |
| `0x1A` | `ReadConfigReg` | `[register (u8)]` (啟動讀取 register `2` 取得背光與震動設定) |
| `0x1B` | `Vibrate` | 觸發單次震動波形 (`[waveformIndex (u8)]`) |
| `0x1C` | `Authenticate` | 16-byte challenge; 回應 len `19` 含 16-byte MD5 digest |
| `0x23` | `DrawMemoryImage` | `[displayType, sha1_or_hash...]` (非 Live S 記憶體快取畫圖用) |
| `0x24` | `UploadMemoryImage` | `[displayType, w, h, hash, deflatedPixels...]` |
| `0x26` | `ClearMemoryImages` | 清除裝置端記憶體圖片快取 |
| `0x2D` | `MapHapticButtons` | 見 4.1 第 6 步 |
| `0x2E` | `ConfigureButtonHaptics` | `[count, 0x4D, 0x00, 5B entries...]` |

## 5. Device -> Host 事件一覽 (`Loupedeck2Device.EventQueueHandler`) [Observed]

| Event Byte `[1]` | 事件類型 | 封包長度 | 欄位解析 |
|---|---|---|---|
| `0x00` | Button 按下/放開 | `5` | `[3] = controlCode` (`Loupedeck2DeviceControlCode`), `[4] = 0` (Down) / `1` (Up). [Observed] |
| `0x01` | Encoder 旋轉 | `5` | `[3] = controlCode`, `[4] = 1` (CW +1) / 其他值 (CCW -1). [Observed] |
| `0x4D` (`'M'`) | Touch 觸控按下/移動 | `9` | `GetTouchData`: `[3] = touchId`; `x = (Data[4] << 8) \| Data[5]` (BE); `y = ((Data[6] << 8) \| Data[7]) - 1` (BE 減 1); Live S TouchPanel (`x` clamp `0..=479`, `y` clamp `0..=269`). |
| `0x6D` (`'m'`) | Touch 觸控放開 | `9` | 同上 (`TouchUp`) |
| `0x52` / `0x72` | Wheel 觸控事件 | `9` | Touch Wheel 專用 (Live S 無 Wheel) |
| `0x73` (`'s'`) | Log ASCII | 可變 | 裝置除錯 ASCII 文字輸出 |
| `0x74` (`'t'`) | MIDI 事件 | 可變 | 裝置內建 MIDI 通訊 |

## 6. Live S (`0x800`) 實體與螢幕佈局規格 [Observed]

### 6.1 `Loupedeck2DeviceControlCode` 與 `Loupedeck2DeviceDisplayType`

- `Loupedeck2DeviceControlCode`:
  - `TouchWheel = 0` (Live S 無此項)
  - `LeftEncoder1..3 = 1..3`, `RightEncoder1..3 = 4..6` (`Loupedeck2DeviceControlCodeExtensions.GetEncoderIndex(code) = code - 1`; **[Observed on Live COM5]** Live S 兩顆實體旋鈕皆在左側且對應 `LeftEncoder1 (0x01)` 與 `LeftEncoder2 (0x02)` -> `EncoderIndex 0, 1`, 非 `RightEncoder1 (0x04)`; 且 `LeftEncoder1 (0x01)` 按壓亦回傳 `0x00 Button` 事件 `[05 00 00 01 00/01]`)
  - `RoundButton1..8 = 7..14` (**[Observed on Live COM5]** Live S 左側 1 顆圓鍵 = `RoundButton1 (0x07)`, 右側 3 顆圓鍵由上至下依序 = `RoundButton2 (0x08)`, `RoundButton3 (0x09)`, `RoundButton4 (0x0a)`, 同步對應 `GetRoundButtonIndex(code) = code - 7` 之 4 顆 RGB LED)
  - `LeftButton1..6 = 15..20`, `RightButton1..6 = 21..26` (Live S 無此兩排側鍵)
  - `PadButton1..15 = 27..41` (CT 專用)
  - `TouchPanel = 255` (`0xFF`)
- 系統按鈕行為 (`DeviceState20.ProcessSystemButtons`):
  - 對 `Loupedeck50` (`0x800`), `controlCode == 7` (`RoundButton1`) 短按放開呼叫 `GoBack()` 返回上一層資料夾/主頁, 長按則切換鎖定/解鎖預設應用程式 (`LockDefaultApplication` / `UnlockApplication`).
- `Loupedeck2DeviceDisplayType`:
  - `TouchDirect = 77` (`'M'`) -> Live S `GetTouchDisplayType(0x800)` 回傳 `'M'`, 解析度 `480 x 270`.
  - `TouchDirect888 = 56` (`'8'`) -> 若 `UseRgb888Format` 啟用 (取決於 `GetSelfTestReport` bit `0x2000` 及設定旗標), `displayType` 會自動轉為 `'8'`.

### 6.2 觸控按鍵 3x5 格線與座標 (`ImageBuilder`, `ProfileState20.TryGetTouchButtonIndex`)

- Live S 觸控螢幕解析度為 `480 x 270`, 規劃為 `3 rows x 5 cols = 15` 格按鍵 (`90 x 90` pixels/格).
- 左右留白各 `15` px (`x = 15` 起始至 `x = 465` 結束, 合計 `5 * 90 = 450` px).
- 第 `(row, col)` 格座標範圍 (`0 <= row < 3`, `0 <= col < 5`):
  - `top_left_x = 15 + col * 90`
  - `top_left_y = row * 90`
- 觸控反查公式 (`ProfileState20.TryGetTouchButtonIndex`):
  - `buttonIndex = (y / 90) * 5 + (x - 15) / 90`, 且僅在 `0 <= buttonIndex < 15` 時視為有效點擊.

## 7. 影像像素編碼與傳輸 (`DrawDisplay` / `BitmapImageBytes`) [Observed / Verified on Live COM5]

根據 `Loupedeck2Device.DrawDisplay` -> `Loupedeck2Device/d.DrawDisplay` -> `Loupedeck2DeviceMessageSender.UpdateImage` (`0x10`):

1. `Loupedeck2Device.DrawDisplay` 對非 Live S / 非 `'M'` 視情況呼叫 `CompressBytes` (標準 .NET `DeflateStream` 寫入裸 deflate stream).
   - **重要**: `Loupedeck2Device.DrawDisplay` (`il_dev2.txt` lines 10252-10285) 對 `TouchDirect ('M')` 與 `TouchDirect888 ('8')` 會跳過 `CompressBytes`, 直接以未壓縮像素送出 `0x10 UpdateImage`!
2. 當 `displayType == 'M' (77)` 且 `IsDirectFullDraw == true`:
   - `DrawDisplay` 透過 `Loupedeck2Device/d.DrawDisplay` 直接呼叫 `UpdateImage(displayType, imageIndex=0, x, y, width, height, pixels)` 送出 `0x10`, 不再呼叫 `0x0F DrawDisplay` (由裝置端收到 `0x10` 直接刷新螢幕).
3. 像素位元組序 (`PluginApi.dll :: BitmapImageExtensions.GetArgbBytes`, `BitmapImageBytes.ConvertToRgb565`, `BitmapImageBytes.ConvertToRgb888`):
   - `GetArgbBytes` 透過 `SkiaSharp.SKBitmap.GetPixels()` 複製每像素 `4` bytes 之緩衝區.
   - **[Observed / Verified on Live COM5]**: 經實體 Live S (`COM5`) 使用 `display --mode rgb565-le` 於第 0/1/2 格寫入 `0xF800` / `0x07E0` / `0x001F` (先寫低位元組再寫高位元組), 目視確認螢幕顯示正確 **紅, 綠, 藍** 色塊, 實證 `TouchDirect 'M'` 採用 **Little-Endian RGB565 (`u16::to_le_bytes`)** (`[R5G6B5 low_byte, high_byte]`).
   - **[Inferred from PluginApi.dll IL structure]**: `ConvertToRgb888` 輸出 3 bytes/pixel RGB888 (`[R, G, B]`), 惟本機 `COM5` 實測 `SelfTestReport = 0x00000209` (`supports_rgb888 = false`), 實機並未啟用 `'8'` 模式.
   - `0x10 UpdateImage` 封包總 payload:
     `[0]=min(13+len,255), [1]=0x10, [2]=tid, [3]=0 (imageIndex), [4]='M'(0x4D) or '8'(0x38), [5..6]=x(u16 BE), [7..8]=y(u16 BE), [9..10]=w(u16 BE), [11..12]=h(u16 BE), [13..]=pixelBytes` (`480*270*2 = 259200` bytes full screen in RGB565).

## 8. Phase 2 Live COM5 實機驗證清單 (Verification Checklist)

在啟動 Rust Phase 2 開發且獲得使用者允許停止 `LogiPluginService.exe` 釋放 `COM5` 後, 對實體 Loupedeck Live S (`COM5`, `VID=2EC2 PID=0006`, `<redacted-serial>`) 執行實機探針並記錄結果如下:

1. **序列埠 DTR/RTS 訊號線敏感度**: **PASS [Observed on Live COM5]**
   - 驗證項目: Windows 下 `serialport::new("COM5", 9600).stop_bits(StopBits::Two)` 送出 WebSocket Upgrade 字串時 Live S 是否正常回傳 `101 Switching Protocols`.
   - 實測結果: 預設 `dtr=None`, `rts=None` 即成功收到 `HTTP/1.1 101 Switching Protocols`, 且 `0x0E Loopback` PASS. 確認未送 Break 直接斷線後重連會於 `2.5s` 逾時並透過 `100ms` Serial Break 重試恢復; 而於 `LiveSConnection::drop` 補上斷線送 `100ms` Break 後, 後續重連立即通過 `101 Switching Protocols` 握手 (已實測 `check` 無延遲重連成功).
2. **實際裝置 `0x04 SelfTestReport` 與 `0x07 FirmwareVersion` / `0x0D HardwareInfo`**: **PASS [Observed on Live COM5]**
   - 實測結果:
     - `0x07 Firmware`: `Core=0.1.4 IO=80.68.69 BT=0.0.0`
     - `0x03 SerialNumber`: `<redacted-serial>`
     - `0x0D HardwareInfo`: `DeviceType=0x05`, `CpuId=0x411FC271`, `DbgMcuReg=0x10076480` (低 12 bit 為 `0x480` STM32H7Ax/Bx), `McuId=<redacted-12-byte-mcu-id>`
     - `0x04 SelfTestReport`: `raw=0x00000209` (`has_advanced_haptics=false`, `supports_rgb888=false`), 證實此硬體使用 `TouchDirect 'M'` (`RGB565`), 不支援 `RGB888` (`'8'`).
3. **`0x1C Authenticate` 是否為強制閘道**: **PASS [Observed on Live COM5]**
   - 實測結果: `check` 發送 `0x1C Authenticate` 順利取得 16-byte MD5 digest (`<redacted-16-byte-md5-digest>`); 而 `display` 探針跳過 `0x1C` 仍可正常執行 `0x2D`, `0x09`, `0x02` 與 `0x10` 繪圖並於螢幕正確顯示.
4. **兩顆實體旋鈕與 4 顆圓鍵 (左 1 右 3) 之實際 `Loupedeck2DeviceControlCode`**: **PASS [Observed on Live COM5]**
   - 實測結果:
     - 第一顆旋鈕 (上/左): 旋轉發送 `0x01` `[05 01 00 01 ff]` (CCW `-1`) / `[05 01 00 01 01]` (CW `+1`), 按壓發送 `0x00` `[05 00 00 01 00]` (Down) / `[05 00 00 01 01]` (Up) -> `LeftEncoder1 (0x01)`.
     - 第二顆旋鈕 (下/左): 旋轉發送 `0x01` `[05 01 00 02 ff]` (CCW `-1`) / `[05 01 00 02 01]` (CW `+1`) -> `LeftEncoder2 (0x02)` (非 `0x04`).
     - 左側 1 顆圓鍵 = `RoundButton1 (0x07)`; 右側 3 顆圓鍵由上到下 = `RoundButton2 (0x08)`, `RoundButton3 (0x09)`, `RoundButton4 (0x0a)`, 按下 `[4]=0x00`, 放開 `[4]=0x01`.
5. **觸控座標與 `y-1` 邊界實測**: **PASS [Observed on Live COM5]**
   - 實測結果:
     - 點擊左上角紅格: `0x4D` Down `raw_x=27..63`, `raw_y=26..45` -> 解碼 `x=27..63, y=25..44` -> `slot = 0`, 放開 `0x6D` `[09 6d 00 00 00 3f 00 2d 17]`.
     - 點擊右下角最後一格: `0x4D` Down `raw_x=431..447`, `raw_y=223..232` -> 解碼 `x=431..447, y=222..231` -> `slot = 14`, 放開 `0x6D` `[09 6d 00 00 01 af 00 e3 15]`.
     - 所有觸控座標與 `3x5` 格線 (`x0=15, 90x90`) 完全吻合.
6. **RGB565 Little-Endian 色彩實機顯示確認**: **PASS [Observed on Live COM5]**
   - 實測結果: 以 `0x10 UpdateImage` (`displayType = 'M'`, `Rgb565Le`) 在 slot 0/1/2 分別繪製 `0xF800` / `0x07E0` / `0x001F`, 目視確認螢幕顯示正確 **紅, 綠, 藍** 色塊.
7. **RGB LED (`0x02`) 與背光 (`0x09`)**: **PASS [Observed on Live COM5]**
   - 實測結果: `0x09 SetBacklight level=7` 與 `0x02 SetRgb` 設定 `controlCode = 7, 8, 9, 10` 為 `(R, G, B, W)`, 目視確認左側 1 顆 + 右側 3 顆圓鍵燈號依序呈現對應顏色.
   - **左圓鍵同時是狀態燈 [Observed on Live COM5, 2026-12-27]**: serial break 斷線後韌體會把 `RoundButton1` 改成藍色, WebSocket 連線後不久改成綠色, 蓋掉連線時立刻送出的 `SetRgb`. 連線後 100 ms, 500 ms, 1500 ms 重送 `SetRgb` 都能恢復正確顏色. daemon 在 200 ms 與 1000 ms 各重送一次.
   - 整張 `480x270` 的 `0x10` 會收到回應 `[04, 10, tid, 01]`, 約 21 ms. daemon 會等這個回應, 沒收到就重新連線.
