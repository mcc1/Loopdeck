# Loopdeck Agent Guide

## Reference Pointers

Load only the document matching the current branch of work:

- Changing device framing, packet opcodes, coordinate math, LEDs, or serial reconnect -> read [`docs/01-live-s-hardware-protocol.md`](docs/01-live-s-hardware-protocol.md).
- Changing profile schema, `ActionSpec`, runtime state, or JSON-RPC 2.0 plugin methods -> read [`docs/02-plugin-and-runtime-design.md`](docs/02-plugin-and-runtime-design.md).
- Writing a plugin (own data on a tile, own tap / long press / dial behaviour) -> follow [`docs/07-writing-plugins.md`](docs/07-writing-plugins.md); no Rust build needed.
- Auditing network/privacy boundaries or adding system capabilities -> read [`docs/03-account-gates-and-exclusions.md`](docs/03-account-gates-and-exclusions.md).
- Mapping components back to the vendor `.NET` layout -> read [`docs/00-architecture-overview.md`](docs/00-architecture-overview.md).

## Architectural Invariants

- **Offline core**: Keep `loopdeck-proto`, `loopdeck-device`, `loopdeck-render`, `loopdeck-runtime`, and `loopdeck-daemon` free of outbound HTTP/HTTPS clients, account/license checks, telemetry, and runtime auto-downloaders.
- **Loopback IPC**: `loopdeck-ipc` binds loopback addresses only (`127.0.0.1` / `::1`) and authorizes connections with per-process random tokens via `plugin.register`.
- **Live S protocol invariants** (verified on physical hardware):
  - Serial runs at `9600 8N2` (`dtr=None`, `rts=None`). `LiveSConnection::drop` sends a `100ms` serial break so immediate reconnects succeed without waiting on the `2.5s` upgrade timeout. Pause uses `close_without_break` and sends the break on the next open instead (`break_before_upgrade`).
  - Display type is `TouchDirect ('M')` using **Little-Endian RGB565** (`supports_rgb888 = false` on Live S).
  - Multi-tile redraws (page flips, folder open/back, profile switch) composite into one `480x270` `0x10 UpdateImage` packet (`render_screen_rgb565_le`) rather than 15 sequential tile writes; single-slot updates send one `90x90` packet.
  - Touch events emit `raw_y` offset by `+1` (`y = raw_y.saturating_sub(1)` across `3x5` slots starting at `x0 = 15`).
  - Hardware mapping: two dials on the left are `LeftEncoder1 (0x01)` and `LeftEncoder2 (0x02)`; four round buttons are `RoundButton1 (0x07)` on the left and `RoundButton2..4 (0x08..0x0a)` top-to-bottom on the right.

## Windows & Build Gotchas

- **COM port exclusivity**: Only one process can open the Live S serial port. Stop Logitech's `LogiPluginService` before running `loopdeck-probe` or `loopdeck-daemon`.
- **Serial reads must not block**: Windows serializes I/O on a synchronous COM handle, so a read waiting for data delays every write until it times out (measured: `120-150ms` per tile, versus `1.2ms` when the reader only reads after `bytes_to_read() > 0`). Keep `SerialPortReader` polling.
- **COM handle must not be inheritable**: `serialport`'s `try_clone` makes an inheritable handle, so plugins spawned while the device is connected keep the port open and reconnecting fails with access denied. Keep `clone_private` in `transport.rs`.
- **Everyday install**: the user runs Loopdeck from `%USERPROFILE%\Loopdeck` (`bin` and `config`, started at sign-in by `Loopdeck.exe`), installed with `scripts\install.ps1`. Builds in `target\` do not touch it. It holds the serial port, so exit it from the tray before running the acceptance setup, and never overwrite its `config`. Start it with `explorer.exe "$([Environment]::GetFolderPath('Startup'))\Loopdeck.lnk"`, never with `Start-Process` from an agent's shell or terminal tab: closing that tab ends every program started from it, `Loopdeck.exe` included, so nothing restarts it and the log shows no reason.
- **Release binary file lock**: Windows locks a running `.exe` against overwrite (`os error 5`). Stop any running `target\release\loopdeck-core.exe` before rebuilding `--release`.
- **WebSocket handshake under `tungstenite`**: Keep `features = ["handshake"]` enabled on `tungstenite`. Restore blocking mode (`set_nonblocking(false)`) with a full handshake timeout *before* calling `accept_hdr`, and apply short `5ms` read timeouts only *after* the handshake succeeds.

- **Settings window** (`loopdeck-settings`, Slint): every new `ActionSpec` kind needs an entry in `src/catalog.rs` (a test checks that) and every new `@tr` text one in `lang/zh_TW`. Slint is used under its royalty-free licence, which requires the `AboutSlint` widget in the About dialog. `cargo run -p loopdeck-settings --features screenshot -- --config <copy> --shot slot=0 --shot save=C:/x.png` takes pictures. It draws with `renderer-skia-software`: the graphics card's driver took 200 MB, and Slint's own software renderer blurs small Chinese text. Skia has no prebuilt files for `crt-static`, so `package.ps1` builds this program separately and adds the runtime DLLs. Tile text uses `ab_glyph` with the font file mapped; `fontdue` unpacked every glyph of the Chinese font into 170 MB.

## Git Remotes & Secret Hygiene

- `origin` (`github.com/mcc1/Loopdeck`) is **PUBLIC** (`main` branch only). Keep vendor installer binaries (`ref_asset/`), device serial numbers, `McuId`s, and extracted vendor keys/ciphertexts out of `main` and out of `.agents/` / `.claude/` local tool files.
- `gitlab` (`git@git-ssh.mccma.cc:mcc/loopdeck.git`) is **PRIVATE** and holds both `main` and `private` (unredacted hardware probe logs). Never push `private` to `origin`.

## Releases

GitHub Actions builds, tests and publishes (`.github/workflows/build.yml`); do not package on the user's computer. Every push to `main` builds the Inno Setup installer and tests install, update and removal on the runner. To release: set `version` in `Cargo.toml` (and run `cargo check` for `Cargo.lock`), write `RELEASE_NOTES.md` with the heading `# Loopdeck <version>`, push, wait for a green run, then push the tag `v<version>`. Before pushing to `origin`, scan the new commits for serial numbers, keys and local paths.

## Verification

Run after changes:

```pwsh
cargo test --workspace
cargo build --release -p loopdeck-daemon -p loopdeck-plugin-clock
.\target\release\loopdeck-core.exe validate --config config\config.toml
```
