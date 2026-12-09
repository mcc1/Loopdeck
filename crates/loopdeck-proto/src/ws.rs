//! WebSocket-over-Serial upgrade request and RFC 6455 binary frame codec.

use crate::ProtoError;

/// Exact ASCII HTTP upgrade request sent by Loupedeck `SerialAdapter.DoConnect`.
pub const WS_UPGRADE_REQUEST: &[u8] = b"GET /index.html HTTP/1.1\r\n\
Connection: Upgrade\r\n\
Upgrade: websocket\r\n\
Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
\r\n";

/// Default maximum buffered bytes for [`WsDecoder`] before overflowing.
pub const DEFAULT_WS_MAX_BUFFER: usize = 65_536;

/// Finds `\r\n\r\n` in `buf` and returns the byte offset immediately after the header terminator.
pub fn find_http_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|idx| idx + 4)
}

/// Encodes `payload` into a masked RFC 6455 FIN+Binary (`0x82`) frame with an all-zero 4-byte mask.
pub fn encode_ws_binary_frame(payload: &[u8]) -> Vec<u8> {
    let len = payload.len();
    let header_len = if len < 126 {
        6
    } else if len < 65_536 {
        8
    } else {
        14
    };
    let mut frame = Vec::with_capacity(header_len + len);
    frame.push(0x82); // FIN=1, opcode=Binary (2)

    if len < 126 {
        frame.push(0x80 | (len as u8));
    } else if len < 65_536 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }

    frame.extend_from_slice(&[0u8; 4]); // 4-byte zero mask key (no payload XOR needed)
    frame.extend_from_slice(payload);
    frame
}

/// Streaming RFC 6455 WebSocket frame decoder supporting partial reads and masked/unmasked frames.
#[derive(Debug, Clone)]
pub struct WsDecoder {
    buf: Vec<u8>,
    max_buffer: usize,
}

impl Default for WsDecoder {
    fn default() -> Self {
        Self::new(DEFAULT_WS_MAX_BUFFER)
    }
}

impl WsDecoder {
    /// Creates a new decoder rejecting buffers exceeding `max_buffer` bytes.
    pub fn new(max_buffer: usize) -> Self {
        Self {
            buf: Vec::with_capacity(4096.min(max_buffer)),
            max_buffer,
        }
    }

    /// Clears any partially buffered bytes.
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// Appends `data` and extracts all complete frame payloads currently available.
    pub fn push(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, ProtoError> {
        let attempted = self.buf.len().saturating_add(data.len());
        if attempted > self.max_buffer {
            self.buf.clear();
            return Err(ProtoError::WsBufferOverflow {
                max_bytes: self.max_buffer,
                attempted,
            });
        }
        self.buf.extend_from_slice(data);

        let mut frames = Vec::new();
        let mut cursor = 0usize;

        while let Some((next_cursor, payload)) = Self::try_parse_one(&self.buf[cursor..])? {
            frames.push(payload);
            cursor += next_cursor;
        }

        if cursor > 0 {
            self.buf.drain(..cursor);
        }
        Ok(frames)
    }

    fn try_parse_one(slice: &[u8]) -> Result<Option<(usize, Vec<u8>)>, ProtoError> {
        if slice.len() < 2 {
            return Ok(None);
        }

        let b0 = slice[0];
        let b1 = slice[1];
        let opcode = b0 & 0x0F;
        // Binary (0x2), Continuation (0x0), Text (0x1), Close (0x8), Ping (0x9), Pong (0xA)
        if !matches!(opcode, 0x0 | 0x1 | 0x2 | 0x8 | 0x9 | 0xA) {
            return Err(ProtoError::UnsupportedWsOpcode(opcode));
        }

        let masked = (b1 & 0x80) != 0;
        let len7 = (b1 & 0x7F) as usize;
        let mut offset = 2usize;

        let payload_len = if len7 < 126 {
            len7
        } else if len7 == 126 {
            if slice.len() < offset + 2 {
                return Ok(None);
            }
            let len = u16::from_be_bytes([slice[offset], slice[offset + 1]]) as usize;
            offset += 2;
            len
        } else {
            if slice.len() < offset + 8 {
                return Ok(None);
            }
            let len_u64 = u64::from_be_bytes([
                slice[offset],
                slice[offset + 1],
                slice[offset + 2],
                slice[offset + 3],
                slice[offset + 4],
                slice[offset + 5],
                slice[offset + 6],
                slice[offset + 7],
            ]);
            offset += 8;
            usize::try_from(len_u64).unwrap_or(usize::MAX)
        };

        let mask = if masked {
            if slice.len() < offset + 4 {
                return Ok(None);
            }
            let m = [
                slice[offset],
                slice[offset + 1],
                slice[offset + 2],
                slice[offset + 3],
            ];
            offset += 4;
            Some(m)
        } else {
            None
        };

        let Some(end) = offset.checked_add(payload_len) else {
            return Err(ProtoError::WsBufferOverflow {
                max_bytes: usize::MAX,
                attempted: usize::MAX,
            });
        };
        if slice.len() < end {
            return Ok(None);
        }

        let mut payload = slice[offset..end].to_vec();
        if let Some(m) = mask {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= m[i & 3];
            }
        }

        Ok(Some((end, payload)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_header_end_detected() {
        let resp = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n\x82\x03abc";
        let end = find_http_header_end(resp).unwrap();
        assert_eq!(&resp[end..], b"\x82\x03abc");
        assert_eq!(find_http_header_end(b"HTTP/1.1 101\r\n"), None);
    }

    #[test]
    fn encode_frame_lengths() {
        let small = encode_ws_binary_frame(&[1, 2, 3]);
        assert_eq!(&small[..6], &[0x82, 0x83, 0, 0, 0, 0]);
        assert_eq!(&small[6..], &[1, 2, 3]);

        let medium_payload = vec![0xAA; 300];
        let medium = encode_ws_binary_frame(&medium_payload);
        assert_eq!(medium[0], 0x82);
        assert_eq!(medium[1], 0x80 | 126);
        assert_eq!(&medium[2..4], &(300u16).to_be_bytes());
        assert_eq!(&medium[4..8], &[0, 0, 0, 0]);
        assert_eq!(&medium[8..], medium_payload.as_slice());

        let large_payload = vec![0x55; 70_000];
        let large = encode_ws_binary_frame(&large_payload);
        assert_eq!(large[0], 0x82);
        assert_eq!(large[1], 0x80 | 127);
        assert_eq!(&large[2..10], &(70_000u64).to_be_bytes());
        assert_eq!(&large[10..14], &[0, 0, 0, 0]);
        assert_eq!(large.len(), 14 + 70_000);
    }

    #[test]
    fn decoder_handles_partial_masked_and_unmasked_frames() {
        let mut dec = WsDecoder::new(1024);

        // Unmasked frame of 5 bytes split across two pushes.
        let raw1 = [0x82, 0x05, 0x05, 0x00, 0x01, 0x07, 0x00];
        assert!(dec.push(&raw1[..3]).unwrap().is_empty());
        let out1 = dec.push(&raw1[3..]).unwrap();
        assert_eq!(out1, vec![vec![0x05, 0x00, 0x01, 0x07, 0x00]]);

        // Masked frame with non-zero mask + medium length.
        let mut masked_payload = vec![0x42; 130];
        let mask = [0x11, 0x22, 0x33, 0x44];
        let mut frame = vec![0x82, 0x80 | 126, 0x00, 130];
        frame.extend_from_slice(&mask);
        for (i, b) in masked_payload.iter_mut().enumerate() {
            frame.push(*b ^ mask[i & 3]);
        }
        let out2 = dec.push(&frame).unwrap();
        assert_eq!(out2, vec![vec![0x42; 130]]);
    }

    #[test]
    fn decoder_rejects_overflow() {
        let mut dec = WsDecoder::new(8);
        let err = dec.push(&[0x82, 0x09, 1, 2, 3, 4, 5, 6, 7]).unwrap_err();
        assert!(matches!(err, ProtoError::WsBufferOverflow { .. }));
    }
}
