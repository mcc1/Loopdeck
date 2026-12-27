//! Serial WebSocket transport, reader demuxer, and typed device command wrappers.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serialport::{DataBits, Parity, SerialPort, StopBits};
use tracing::{debug, trace, warn};

use loopdeck_proto::{
    build_authenticate, build_draw_display, build_get_firmware, build_get_hardware_info,
    build_get_self_test, build_get_serial, build_loopback, build_map_haptic_buttons_live_s,
    build_read_config_reg, build_set_backlight, build_set_rgb, build_update_image, build_vibrate,
    encode_packet, encode_ws_binary_frame, find_http_header_end, is_async_event, message_id,
    parse_event, parse_firmware_response, parse_hardware_info, parse_self_test,
    parse_serial_response, verify_auth_md5, DeviceEvent, DisplayType, FirmwareVersions,
    encode_ws_pong_frame, HardwareInfo, ProtoError, SelfTestReport, TransactionCounter, WsDecoder,
    WsFrame, WS_UPGRADE_REQUEST,
};

use crate::DeviceError;

/// Serial connection and WebSocket upgrade parameters.
#[derive(Debug, Clone)]
pub struct OpenOptions {
    pub baud_rate: u32,
    pub timeout: Duration,
    pub upgrade_timeout: Duration,
    pub dtr: Option<bool>,
    pub rts: Option<bool>,
    pub send_break_on_retry: bool,
    /// Send a break before the first upgrade: the last connection was closed without one.
    pub break_before_upgrade: bool,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            baud_rate: 9_600,
            timeout: Duration::from_millis(1_000),
            upgrade_timeout: Duration::from_millis(2_500),
            dtr: None,
            rts: None,
            send_break_on_retry: true,
            break_before_upgrade: false,
        }
    }
}

/// Pause between checks for received bytes; also the longest a received event waits.
const READ_POLL: Duration = Duration::from_millis(2);

/// Read half that never blocks inside the driver while no data is waiting.
///
/// Windows serializes I/O on a synchronous COM handle, so a read waiting for data holds back
/// every write until it times out (measured on Live S: 120-150 ms per tile, over 400 ms worst).
struct SerialPortReader(Box<dyn SerialPort>);

impl Read for SerialPortReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0.bytes_to_read()? == 0 {
            thread::sleep(READ_POLL);
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.0.read(buf)
    }
}

/// Raw packet paired with its parsed [`DeviceEvent`] representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEvent {
    pub raw: Vec<u8>,
    pub parsed: DeviceEvent,
}

trait TransportWriter: Write + Send {
    fn send_break(&mut self) {}
}

/// 100 ms serial break: makes the device drop its WebSocket so a new upgrade succeeds at once.
fn pulse_break(port: &mut dyn SerialPort) {
    let _ = port.set_break();
    thread::sleep(Duration::from_millis(100));
    let _ = port.clear_break();
    thread::sleep(Duration::from_millis(100));
}

/// Clones the port for the reader without letting child processes inherit it.
///
/// `COMPort::try_clone` makes an inheritable handle: plugins spawned while the device is
/// connected would keep the COM port open and every later reconnect fails with access denied.
#[cfg(windows)]
fn clone_private(
    port: &serialport::COMPort,
    timeout: Duration,
) -> Result<Box<dyn SerialPort>, DeviceError> {
    use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, IntoRawHandle};
    // SAFETY: `port` stays open for the whole borrow, and the duplicate is owned by one COMPort.
    let mut clone = unsafe {
        let own = BorrowedHandle::borrow_raw(port.as_raw_handle()).try_clone_to_owned()?;
        serialport::COMPort::from_raw_handle(own.into_raw_handle())
    };
    clone.set_timeout(timeout)?;
    Ok(Box::new(clone))
}

#[cfg(not(windows))]
fn clone_private(
    port: &serialport::TTYPort,
    _timeout: Duration,
) -> Result<Box<dyn SerialPort>, DeviceError> {
    Ok(port.try_clone()?)
}

struct SerialPortWriter(Box<dyn SerialPort>);

impl Write for SerialPortWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl TransportWriter for SerialPortWriter {
    fn send_break(&mut self) {
        pulse_break(&mut *self.0);
    }
}

struct GenericWriter<W: Write + Send>(W);

impl<W: Write + Send> Write for GenericWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<W: Write + Send> TransportWriter for GenericWriter<W> {}

struct SharedWriter {
    writer: Box<dyn TransportWriter>,
    tid_counter: TransactionCounter,
}

type PendingMap = Arc<Mutex<HashMap<u16, mpsc::Sender<Vec<u8>>>>>;

/// Active WebSocket-over-Serial connection to a Loupedeck Live S device.
pub struct LiveSConnection {
    upgrade_header: String,
    writer_state: Arc<Mutex<SharedWriter>>,
    pending: PendingMap,
    event_rx: Mutex<mpsc::Receiver<RawEvent>>,
    stop: Arc<AtomicBool>,
    reader_handle: Option<JoinHandle<()>>,
    default_timeout: Duration,
    break_on_drop: bool,
}

impl LiveSConnection {
    /// Closes the port without the serial break, so the device keeps the LEDs and screen as last
    /// set. The next open should use [`OpenOptions::break_before_upgrade`].
    pub fn close_without_break(mut self) {
        self.break_on_drop = false;
    }

    /// Opens `port_name` with Loupedeck `9600 8N2` parameters and performs the WebSocket HTTP upgrade.
    pub fn open(port_name: &str, opts: OpenOptions) -> Result<Self, DeviceError> {
        let read_poll_timeout = opts.timeout.min(Duration::from_millis(150));
        let mut port = serialport::new(port_name, opts.baud_rate)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::Two)
            .timeout(read_poll_timeout)
            .open_native()?;

        if let Some(dtr) = opts.dtr {
            port.write_data_terminal_ready(dtr)?;
        }
        if let Some(rts) = opts.rts {
            port.write_request_to_send(rts)?;
        }

        let mut reader = SerialPortReader(clone_private(&port, read_poll_timeout)?);
        let mut port: Box<dyn SerialPort> = Box::new(port);
        if opts.break_before_upgrade {
            pulse_break(&mut *port);
        }
        let (upgrade_header, trailing) =
            match Self::perform_upgrade(&mut *port, &mut reader, opts.upgrade_timeout) {
                Ok(res) => res,
                Err(err) if opts.send_break_on_retry => {
                    warn!("WebSocket upgrade failed ({err}); sending 100ms break and retrying");
                    pulse_break(&mut *port);
                    Self::perform_upgrade(&mut *port, &mut reader, opts.upgrade_timeout)?
                }
                Err(err) => return Err(err),
            };

        Ok(Self::from_parts(
            Box::new(SerialPortWriter(port)),
            Box::new(reader),
            upgrade_header,
            trailing,
            opts.timeout,
        ))
    }

    /// Creates a connection from arbitrary `Read`/`Write` halves (used for offline testing).
    pub fn open_from_parts<W, R>(
        mut writer: W,
        mut reader: R,
        opts: OpenOptions,
    ) -> Result<Self, DeviceError>
    where
        W: Write + Send + 'static,
        R: Read + Send + 'static,
    {
        let (upgrade_header, trailing) =
            Self::perform_upgrade(&mut writer, &mut reader, opts.upgrade_timeout)?;
        Ok(Self::from_parts(
            Box::new(GenericWriter(writer)),
            Box::new(reader),
            upgrade_header,
            trailing,
            opts.timeout,
        ))
    }

    fn perform_upgrade<W: Write + ?Sized, R: Read + ?Sized>(
        writer: &mut W,
        reader: &mut R,
        timeout: Duration,
    ) -> Result<(String, Vec<u8>), DeviceError> {
        writer.write_all(WS_UPGRADE_REQUEST)?;
        writer.flush()?;

        let deadline = Instant::now() + timeout;
        let mut buf = Vec::with_capacity(512);
        let mut chunk = [0u8; 256];

        loop {
            if let Some(end) = find_http_header_end(&buf) {
                let header = String::from_utf8_lossy(&buf[..end]).into_owned();
                let trailing = buf[end..].to_vec();
                debug!(status_line = %header.lines().next().unwrap_or(""), "WebSocket upgrade complete");
                return Ok((header, trailing));
            }
            if Instant::now() >= deadline {
                return Err(DeviceError::UpgradeTimeout(timeout));
            }
            match reader.read(&mut chunk) {
                Ok(0) => return Err(DeviceError::UpgradeFailed),
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if is_retryable_read_err(&e) => continue,
                Err(e) => return Err(DeviceError::Io(e)),
            }
        }
    }

    fn from_parts(
        writer: Box<dyn TransportWriter>,
        mut reader: Box<dyn Read + Send>,
        upgrade_header: String,
        trailing: Vec<u8>,
        default_timeout: Duration,
    ) -> Self {
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (event_tx, event_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));

        let writer_state = Arc::new(Mutex::new(SharedWriter {
            writer,
            tid_counter: TransactionCounter::new(),
        }));
        let reader_pending = Arc::clone(&pending);
        let reader_stop = Arc::clone(&stop);
        let reader_writer = Arc::clone(&writer_state);

        let handle = thread::Builder::new()
            .name("loopdeck-reader".to_owned())
            .spawn(move || {
                let mut decoder = WsDecoder::default();
                if !trailing.is_empty()
                    && Self::process_rx_bytes(
                        &mut decoder,
                        &trailing,
                        &reader_pending,
                        &event_tx,
                        &reader_writer,
                    )
                {
                    return;
                }

                let mut buf = [0u8; 4096];
                while !reader_stop.load(Ordering::Acquire) {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if Self::process_rx_bytes(
                                &mut decoder,
                                &buf[..n],
                                &reader_pending,
                                &event_tx,
                                &reader_writer,
                            ) {
                                warn!("device closed the WebSocket; reader exiting for reconnect");
                                break;
                            }
                        }
                        Err(e) if is_retryable_read_err(&e) => continue,
                        Err(e) => {
                            if !reader_stop.load(Ordering::Acquire) {
                                warn!("Serial reader loop exiting on error: {e}");
                            }
                            break;
                        }
                    }
                }
            })
            .expect("spawn loopdeck reader thread");

        Self {
            upgrade_header,
            writer_state,
            pending,
            event_rx: Mutex::new(event_rx),
            stop,
            reader_handle: Some(handle),
            default_timeout,
            break_on_drop: true,
        }
    }

    /// Decodes received bytes, answers pings, dispatches packets. Returns `true` when the device
    /// closed the WebSocket and the reader thread must exit (so `is_disconnected` triggers the
    /// daemon's reconnect path).
    fn process_rx_bytes(
        decoder: &mut WsDecoder,
        data: &[u8],
        pending: &PendingMap,
        event_tx: &mpsc::Sender<RawEvent>,
        writer: &Mutex<SharedWriter>,
    ) -> bool {
        let rx = decode_rx(decoder, data);
        for reply in &rx.replies {
            let mut st = writer.lock().expect("writer lock");
            if let Err(err) = st.writer.write_all(reply).and_then(|()| st.writer.flush()) {
                warn!("failed to answer WebSocket ping: {err}");
            }
        }

        for pkt in rx.packets {
            if pkt.len() < 3 {
                trace!("Ignoring short packet ({} bytes)", pkt.len());
                continue;
            }
            let key = message_id(pkt[1], pkt[2]);
            let waiter = {
                let mut map = pending.lock().expect("pending lock");
                map.remove(&key)
            };
            if let Some(tx) = waiter {
                let _ = tx.send(pkt);
                continue;
            }
            if is_async_event(&pkt) || pkt[2] == 0 {
                match parse_event(&pkt) {
                    Ok(parsed) => {
                        let _ = event_tx.send(RawEvent { raw: pkt, parsed });
                    }
                    Err(err) => warn!("Failed to parse async event: {err}"),
                }
            } else {
                trace!(
                    msg_type = pkt[1],
                    tid = pkt[2],
                    len = pkt.len(),
                    "Dropping unmatched response packet"
                );
            }
        }
        rx.closed
    }

    /// Returns the raw HTTP upgrade header text returned by the device.
    pub fn upgrade_response_header(&self) -> &str {
        &self.upgrade_header
    }

    /// Sends a one-way packet without waiting for a response.
    pub fn send_no_wait(&self, msg_type: u8, payload: &[u8]) -> Result<u8, DeviceError> {
        self.send_no_wait_with(|tid| encode_packet(msg_type, tid, payload))
    }

    /// Sends a one-way packet built by `build_pkt(tid)` without waiting for a response.
    pub fn send_no_wait_with<F>(&self, build_pkt: F) -> Result<u8, DeviceError>
    where
        F: FnOnce(u8) -> Vec<u8>,
    {
        let mut st = self.writer_state.lock().expect("writer lock");
        let tid = st.tid_counter.next();
        let pkt = build_pkt(tid);
        let frame = encode_ws_binary_frame(&pkt);
        st.writer.write_all(&frame)?;
        st.writer.flush()?;
        Ok(tid)
    }

    /// Sends a packet built by `build_pkt(tid)` and awaits the matching `(msg_type, tid)` response.
    pub fn send_and_receive_with<F>(
        &self,
        timeout: Duration,
        build_pkt: F,
    ) -> Result<Vec<u8>, DeviceError>
    where
        F: FnOnce(u8) -> Vec<u8>,
    {
        let (tx, rx) = mpsc::channel();
        let (msg_type, tid) = {
            let mut st = self.writer_state.lock().expect("writer lock");
            let tid = st.tid_counter.next();
            let pkt = build_pkt(tid);
            if pkt.len() < 3 {
                return Err(DeviceError::Proto(
                    loopdeck_proto::ProtoError::PacketTooShort {
                        expected: 3,
                        actual: pkt.len(),
                    },
                ));
            }
            let msg_type = pkt[1];
            let key = message_id(msg_type, tid);
            {
                let mut map = self.pending.lock().expect("pending lock");
                map.insert(key, tx);
            }
            let frame = encode_ws_binary_frame(&pkt);
            if let Err(err) = st.writer.write_all(&frame).and_then(|_| st.writer.flush()) {
                self.pending.lock().expect("pending lock").remove(&key);
                return Err(DeviceError::Io(err));
            }
            (msg_type, tid)
        };

        match rx.recv_timeout(timeout) {
            Ok(resp) => Ok(resp),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.pending
                    .lock()
                    .expect("pending lock")
                    .remove(&message_id(msg_type, tid));
                Err(DeviceError::ResponseTimeout {
                    msg_type,
                    tid,
                    timeout,
                })
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(DeviceError::Disconnected),
        }
    }

    /// Sends raw `payload` under `msg_type` and waits up to `timeout` for its response.
    pub fn send_and_receive(
        &self,
        msg_type: u8,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, DeviceError> {
        self.send_and_receive_with(timeout, |tid| encode_packet(msg_type, tid, payload))
    }

    /// Performs a `0x0E` Loopback check and confirms the 16-byte echo matches identically.
    pub fn loopback(&self, challenge: &[u8; 16]) -> Result<bool, DeviceError> {
        let resp = self.send_and_receive_with(self.default_timeout, |tid| {
            build_loopback(tid, challenge)
        })?;
        Ok(resp.len() == 19 && &resp[3..19] == challenge)
    }

    /// Sends a `0x1C` Authenticate challenge and returns the device's 16-byte MD5 digest.
    pub fn authenticate_raw(&self, challenge: &[u8; 16]) -> Result<[u8; 16], DeviceError> {
        let resp = self.send_and_receive_with(self.default_timeout, |tid| {
            build_authenticate(tid, challenge)
        })?;
        if resp.len() != 19 {
            return Err(DeviceError::Proto(
                loopdeck_proto::ProtoError::InvalidPacketLength {
                    expected: 19,
                    actual: resp.len(),
                },
            ));
        }
        let mut digest = [0u8; 16];
        digest.copy_from_slice(&resp[3..19]);
        Ok(digest)
    }

    /// Sends `0x1C` Authenticate and verifies against the expected 16-byte secret.
    pub fn authenticate_and_verify(
        &self,
        secret: &[u8; 16],
        challenge: &[u8; 16],
    ) -> Result<(bool, [u8; 16]), DeviceError> {
        let digest = self.authenticate_raw(challenge)?;
        Ok((verify_auth_md5(secret, challenge, &digest), digest))
    }

    /// Queries `0x07` FirmwareVersion (`Core`, `IO`, `BT`).
    pub fn firmware_version(&self) -> Result<FirmwareVersions, DeviceError> {
        let resp = self.send_and_receive_with(self.default_timeout, build_get_firmware)?;
        Ok(parse_firmware_response(&resp)?)
    }

    /// Queries `0x03` SerialNumber.
    pub fn serial_number(&self) -> Result<String, DeviceError> {
        let resp = self.send_and_receive_with(self.default_timeout, build_get_serial)?;
        Ok(parse_serial_response(&resp)?)
    }

    /// Queries `0x0D` HardwareInfo.
    pub fn hardware_info(&self) -> Result<HardwareInfo, DeviceError> {
        let resp = self.send_and_receive_with(self.default_timeout, build_get_hardware_info)?;
        Ok(parse_hardware_info(&resp)?)
    }

    /// Queries `0x04` SelfTestReport capability bits.
    pub fn self_test_report(&self) -> Result<SelfTestReport, DeviceError> {
        let resp = self.send_and_receive_with(self.default_timeout, build_get_self_test)?;
        Ok(parse_self_test(&resp)?)
    }

    /// Reads configuration register `reg` (`0x1A`).
    pub fn read_config_reg(&self, reg: u8) -> Result<Vec<u8>, DeviceError> {
        self.send_and_receive_with(self.default_timeout, |tid| build_read_config_reg(tid, reg))
    }

    /// Sets LCD backlight level (`0x09`, `0..=10`).
    pub fn set_backlight(&self, level: u8) -> Result<(), DeviceError> {
        self.send_and_receive_with(self.default_timeout, |tid| build_set_backlight(tid, level))?;
        Ok(())
    }

    /// Updates RGB LEDs (`0x02`) scaled by `brightness_pct` (`0..=100`).
    pub fn set_rgb(&self, leds: &[(u8, u8, u8, u8)], brightness_pct: u8) -> Result<(), DeviceError> {
        self.send_and_receive_with(self.default_timeout, |tid| {
            build_set_rgb(tid, leds, brightness_pct)
        })?;
        Ok(())
    }

    /// Sends `0x2D` Live S 3x5 touch haptic button coordinates.
    pub fn map_haptic_buttons_live_s(&self) -> Result<Vec<u8>, DeviceError> {
        self.send_and_receive_with(
            Duration::from_millis(2_500),
            build_map_haptic_buttons_live_s,
        )
    }

    /// Triggers a haptic waveform (`0x1B`).
    pub fn vibrate(&self, waveform: u8) -> Result<(), DeviceError> {
        self.send_no_wait_with(|tid| build_vibrate(tid, waveform))?;
        Ok(())
    }

    /// Sends a raw `0x10` UpdateImage frame without requiring `0x0F` DrawDisplay (DirectFullDraw).
    #[allow(clippy::too_many_arguments)]
    pub fn update_image(
        &self,
        display: DisplayType,
        image_index: u8,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: &[u8],
    ) -> Result<(), DeviceError> {
        self.send_no_wait_with(|tid| {
            build_update_image(tid, display, image_index, x, y, w, h, pixels)
        })?;
        Ok(())
    }

    /// Draws a full `480x270` RGB565 LE frame and waits for the device to confirm it (about 20 ms),
    /// so a device that stopped drawing is noticed instead of leaving the panel dark.
    pub fn update_screen(&self, pixels: &[u8]) -> Result<(), DeviceError> {
        self.send_and_receive_with(self.default_timeout, |tid| {
            build_update_image(tid, DisplayType::TouchDirect, 0, 0, 0, 480, 270, pixels)
        })?;
        Ok(())
    }

    /// Sends `0x0F` DrawDisplay.
    pub fn draw_display(&self, display: DisplayType, image_index: u8) -> Result<(), DeviceError> {
        self.send_no_wait_with(|tid| build_draw_display(tid, display, image_index))?;
        Ok(())
    }

    /// Waits up to `timeout` for the next asynchronous device event.
    pub fn recv_event_timeout(&self, timeout: Duration) -> Option<RawEvent> {
        let rx = self.event_rx.lock().expect("event_rx lock");
        rx.recv_timeout(timeout).ok()
    }

    /// Returns true if the background reader thread has exited (e.g. USB cable unplugged).
    pub fn is_disconnected(&self) -> bool {
        self.reader_handle
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
    }
}

impl Drop for LiveSConnection {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
        if !self.break_on_drop {
            return;
        }
        if let Ok(mut st) = self.writer_state.lock() {
            st.writer.send_break();
        }
    }
}

/// What one chunk of received bytes asks the reader to do.
#[derive(Debug, Default, PartialEq, Eq)]
struct RxOutcome {
    /// Device packets (binary payloads), in arrival order.
    packets: Vec<Vec<u8>>,
    /// Encoded frames to write back (a pong for every ping).
    replies: Vec<Vec<u8>>,
    /// The peer closed the WebSocket: treat as a disconnect.
    closed: bool,
}

/// Pure decision function behind the reader: data frames pass through unchanged, a ping is
/// answered with a pong echoing its payload, a close frame or `WsClosed` marks a disconnect.
fn decode_rx(decoder: &mut WsDecoder, data: &[u8]) -> RxOutcome {
    let mut out = RxOutcome::default();
    match decoder.push_frames(data) {
        Ok(frames) => {
            for frame in frames {
                match frame {
                    WsFrame::Data(payload) => out.packets.push(payload),
                    WsFrame::Ping(payload) => out.replies.push(encode_ws_pong_frame(&payload)),
                    WsFrame::Pong(_) => {}
                    WsFrame::Close(_) => out.closed = true,
                }
            }
        }
        Err(ProtoError::WsClosed) => out.closed = true,
        Err(err) => warn!("WebSocket frame decode error: {err}"),
    }
    out
}

fn is_retryable_read_err(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use loopdeck_proto::{ControlCode, Opcode, TouchKind};
    use std::collections::VecDeque;

    struct PipeHalf {
        buf: Arc<Mutex<(VecDeque<u8>, bool)>>,
    }

    fn memory_pipe() -> (PipeHalf, PipeHalf, Arc<Mutex<(VecDeque<u8>, bool)>>, Arc<Mutex<(VecDeque<u8>, bool)>>) {
        let c2d = Arc::new(Mutex::new((VecDeque::new(), false)));
        let d2c = Arc::new(Mutex::new((VecDeque::new(), false)));
        (
            PipeHalf { buf: Arc::clone(&c2d) },
            PipeHalf { buf: Arc::clone(&d2c) },
            c2d,
            d2c,
        )
    }

    impl Write for PipeHalf {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let mut g = self.buf.lock().unwrap();
            g.0.extend(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for PipeHalf {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let start = Instant::now();
            loop {
                {
                    let mut g = self.buf.lock().unwrap();
                    if !g.0.is_empty() {
                        let n = out.len().min(g.0.len());
                        for dst in out.iter_mut().take(n) {
                            *dst = g.0.pop_front().unwrap();
                        }
                        return Ok(n);
                    }
                    if g.1 {
                        return Ok(0);
                    }
                }
                if start.elapsed() >= Duration::from_millis(40) {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "mock timeout"));
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    fn encode_server_ws(payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x82, payload.len() as u8];
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn decode_rx_passes_data_answers_ping_and_flags_close() {
        let mut dec = WsDecoder::default();
        // Data frames behave exactly as before.
        let data = encode_server_ws(&[1, 2, 3]);
        let out = decode_rx(&mut dec, &data);
        assert_eq!(out.packets, vec![vec![1, 2, 3]]);
        assert!(out.replies.is_empty() && !out.closed);

        // Ping between data frames: data kept, pong echoes the payload.
        let mut chunk = encode_server_ws(&[4]);
        chunk.extend_from_slice(&[0x89, 0x02, 0xAA, 0xBB]);
        chunk.extend_from_slice(&encode_server_ws(&[5]));
        let out = decode_rx(&mut dec, &chunk);
        assert_eq!(out.packets, vec![vec![4], vec![5]]);
        assert_eq!(out.replies, vec![encode_ws_pong_frame(&[0xAA, 0xBB])]);
        assert!(!out.closed);

        // A stray pong is ignored.
        let out = decode_rx(&mut dec, &[0x8A, 0x00]);
        assert_eq!(out, RxOutcome::default());

        // Close: preceding data survives, then the connection counts as closed.
        let mut chunk = encode_server_ws(&[6]);
        chunk.extend_from_slice(&[0x88, 0x00]);
        let out = decode_rx(&mut dec, &chunk);
        assert_eq!(out.packets, vec![vec![6]]);
        assert!(out.closed);
        // Anything after a close keeps reporting closed.
        assert!(decode_rx(&mut dec, &encode_server_ws(&[7])).closed);
    }

    #[test]
    fn ping_gets_a_pong_and_close_ends_the_reader() {
        let (client_w, client_r, c2d_shared, d2c_shared) = memory_pipe();
        let mut dev_r = PipeHalf { buf: Arc::clone(&c2d_shared) };
        let mut dev_w = PipeHalf { buf: Arc::clone(&d2c_shared) };
        let dev = thread::spawn(move || {
            let mut req = Vec::new();
            let mut tmp = [0u8; 256];
            while find_http_header_end(&req).is_none() {
                if let Ok(n) = dev_r.read(&mut tmp) {
                    req.extend_from_slice(&tmp[..n]);
                }
            }
            dev_w
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n")
                .unwrap();
            dev_w.write_all(&[0x89, 0x02, 0xAA, 0xBB]).unwrap(); // ping
            let mut got = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(2);
            while got.len() < 8 && Instant::now() < deadline {
                if let Ok(n) = dev_r.read(&mut tmp) {
                    got.extend_from_slice(&tmp[..n]);
                }
            }
            assert_eq!(got, encode_ws_pong_frame(&[0xAA, 0xBB]));
            dev_w.write_all(&[0x88, 0x00]).unwrap(); // close
        });

        let conn = LiveSConnection::open_from_parts(client_w, client_r, OpenOptions::default()).unwrap();
        dev.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !conn.is_disconnected() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(conn.is_disconnected(), "a WebSocket close must end the reader");
        c2d_shared.lock().unwrap().1 = true;
        drop(conn);
    }

    #[test]
    fn mock_handshake_commands_and_interleaved_events() {
        let (client_w, client_r, c2d_shared, d2c_shared) = memory_pipe();
        let mut dev_r = PipeHalf { buf: Arc::clone(&c2d_shared) };
        let mut dev_w = PipeHalf { buf: Arc::clone(&d2c_shared) };

        // Spawn simulated Live S device responding to upgrade + commands + sending an async button event.
        let dev = thread::spawn(move || {

            let mut req = Vec::new();
            let mut tmp = [0u8; 256];
            while find_http_header_end(&req).is_none() {
                if let Ok(n) = dev_r.read(&mut tmp) {
                    req.extend_from_slice(&tmp[..n]);
                }
            }
            dev_w
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n")
                .unwrap();

            // Send an unsolicited async touch event immediately after HTTP header!
            let touch_ev = [9, Opcode::EVT_TOUCH_DOWN, 0, 1, 0, 15, 0, 1, 1];
            dev_w.write_all(&encode_server_ws(&touch_ev)).unwrap();

            let mut dec = WsDecoder::default();
            loop {
                match dev_r.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        for pkt in dec.push(&tmp[..n]).unwrap() {
                            let tid = pkt[2];
                            match pkt[1] {
                                Opcode::LOOPBACK => {
                                    let mut resp = vec![19, Opcode::LOOPBACK, tid];
                                    resp.extend_from_slice(&pkt[3..]);
                                    dev_w.write_all(&encode_server_ws(&resp)).unwrap();
                                    // Interleave button event right before next request
                                    let btn = [5, Opcode::EVT_BUTTON, 0, 7, 0];
                                    dev_w.write_all(&encode_server_ws(&btn)).unwrap();
                                }
                                Opcode::GET_FIRMWARE => {
                                    let resp = [12, Opcode::GET_FIRMWARE, tid, 0, 2, 11, 1, 0, 1, 0, 0, 0];
                                    dev_w.write_all(&encode_server_ws(&resp)).unwrap();
                                }
                                // Confirms the first full frame only.
                                Opcode::UPDATE_IMAGE if pkt[13] == 0xAA => {
                                    let resp = [4, Opcode::UPDATE_IMAGE, tid, 1];
                                    dev_w.write_all(&encode_server_ws(&resp)).unwrap();
                                }
                                Opcode::GET_SELF_TEST => {
                                    let resp = [7, Opcode::GET_SELF_TEST, tid, 0x00, 0x30, 0x00, 0x00];
                                    dev_w.write_all(&encode_server_ws(&resp)).unwrap();
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(e) if is_retryable_read_err(&e) => continue,
                    Err(_) => break,
                }
            }
        });

        let conn = LiveSConnection::open_from_parts(client_w, client_r, OpenOptions::default()).unwrap();
        assert!(conn.upgrade_response_header().contains("101 Switching Protocols"));

        let ev1 = conn.recv_event_timeout(Duration::from_millis(500)).unwrap();
        assert_eq!(
            ev1.parsed,
            DeviceEvent::Touch {
                kind: TouchKind::Down,
                touch_id: 1,
                x: 15,
                y: 0,
                slot: Some(0),
                raw_x: 15,
                raw_y: 1,
            }
        );

        let challenge = [0xABu8; 16];
        assert!(conn.loopback(&challenge).unwrap());

        let ev2 = conn.recv_event_timeout(Duration::from_millis(500)).unwrap();
        assert_eq!(
            ev2.parsed,
            DeviceEvent::Button {
                control: ControlCode::RoundButton1,
                pressed: true
            }
        );

        let fw = conn.firmware_version().unwrap();
        assert_eq!(fw.core, [0, 2, 11]);

        conn.update_screen(&[0xAA; 64]).unwrap();
        assert!(
            matches!(conn.update_screen(&[0xBB; 64]), Err(DeviceError::ResponseTimeout { .. })),
            "an unconfirmed frame must be reported"
        );

        let st = conn.self_test_report().unwrap();
        assert!(st.supports_rgb888());

        // Signal mock closed so reader thread exits cleanly in Drop
        d2c_shared.lock().unwrap().1 = true;
        c2d_shared.lock().unwrap().1 = true;
        drop(conn);
        dev.join().unwrap();
    }
}
