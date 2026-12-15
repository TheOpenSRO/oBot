//! OpenSRO's client-server frame codec.
//!
//! This is the framing OpenSRO's own game connection uses, as written in
//! OpenSRO's `docs/protocol/PACKET_FORMAT.md` and implemented by its server
//! (`server/internal/proto`) and client (`client/scripts/net/packet.gd`).
//! oBot's clientless link speaks it directly.
//!
//! One frame is a 6-byte header followed by the payload:
//!
//! | offset | size | field |
//! |---:|---:|---|
//! | 0 | 2 | payload length, little endian; the top bit is a flag |
//! | 2 | 2 | opcode, little endian |
//! | 4 | 1 | rolling byte |
//! | 5 | 1 | checksum byte |
//!
//! OpenSRO's own connection carries no session security yet: its client
//! writes zero for the rolling and checksum bytes and ignores them when it
//! reads, and so does this codec. A frame whose length field has the top bit
//! set is refused ([`WireError::Encrypted`]), as OpenSRO's server refuses it.
//!
//! The codec is sans-I/O: [`Frame::encode`] returns bytes and
//! [`FrameReader`] is fed bytes. The caller owns the socket, so the same code
//! serves a blocking client, an async one and a test.

use std::fmt;

/// Bytes in a frame header.
pub const HEADER_SIZE: usize = 6;

/// The largest payload one frame carries: the length field's low 15 bits.
pub const MAX_PAYLOAD: usize = 0x7FFF;

/// The length field's top bit. A frame that sets it is refused.
const SIZE_FLAG: u16 = 0x8000;

/// One decoded frame: an opcode and its payload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Frame {
    /// The message's opcode.
    pub opcode: u16,
    /// The message's payload, without the header.
    pub data: Vec<u8>,
}

/// Why a frame could not be encoded or decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    /// The payload is longer than [`MAX_PAYLOAD`]; the sender must split the
    /// message.
    PayloadTooLarge {
        /// The payload's length in bytes.
        len: usize,
    },
    /// The frame's length field has its top bit set. This codec does not
    /// decrypt, and the stream cannot be read past this frame: close the
    /// connection.
    Encrypted {
        /// The refused frame's opcode.
        opcode: u16,
    },
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::PayloadTooLarge { len } => write!(
                f,
                "payload of {len} bytes is too large for one frame (the limit is {MAX_PAYLOAD})"
            ),
            WireError::Encrypted { opcode } => write!(
                f,
                "frame with opcode 0x{opcode:04x} has the length field's top bit set; encrypted frames are not supported"
            ),
        }
    }
}

impl std::error::Error for WireError {}

impl Frame {
    /// A frame with this opcode and payload.
    pub fn new(opcode: u16, data: impl Into<Vec<u8>>) -> Self {
        Frame {
            opcode,
            data: data.into(),
        }
    }

    /// The frame's bytes on the wire: the header, then the payload.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(HEADER_SIZE + self.data.len());
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// Appends the frame's wire bytes to `out`. On error `out` is unchanged.
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        let len = self.data.len();
        if len > MAX_PAYLOAD {
            return Err(WireError::PayloadTooLarge { len });
        }
        // The check above makes this cast lossless: len <= 0x7FFF.
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&self.opcode.to_le_bytes());
        // Rolling byte and checksum byte: OpenSRO's own connection has no
        // session security, and both ends write zero.
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&self.data);
        Ok(())
    }
}

/// Splits a byte stream into frames.
///
/// Feed it whatever the socket returned with [`FrameReader::push`], then
/// call [`FrameReader::next_frame`] until it returns `Ok(None)`. A frame may
/// arrive in any number of pieces.
#[derive(Debug, Default)]
pub struct FrameReader {
    buf: Vec<u8>,
    /// Where the next unread byte is in `buf`.
    start: usize,
}

impl FrameReader {
    /// An empty reader.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes read from the connection.
    pub fn push(&mut self, bytes: &[u8]) {
        // Drop what has been consumed before growing, so the buffer holds
        // at most one partial frame plus the new bytes.
        if self.start > 0 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// Bytes received and not yet returned as part of a frame.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.start
    }

    /// The next whole frame, or `Ok(None)` when more bytes are needed.
    ///
    /// After an error the stream cannot be read any further; the reader
    /// returns the same error on every later call.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, WireError> {
        let pending = &self.buf[self.start..];
        if pending.len() < HEADER_SIZE {
            return Ok(None);
        }
        let raw_size = u16::from_le_bytes([pending[0], pending[1]]);
        let opcode = u16::from_le_bytes([pending[2], pending[3]]);
        if raw_size & SIZE_FLAG != 0 {
            return Err(WireError::Encrypted { opcode });
        }
        let size = usize::from(raw_size);
        let total = HEADER_SIZE + size;
        if pending.len() < total {
            return Ok(None);
        }
        // Bytes 4 and 5 (rolling byte, checksum byte) are not checked, as
        // OpenSRO's own client does not check them.
        let data = pending[HEADER_SIZE..total].to_vec();
        self.start += total;
        Ok(Some(Frame { opcode, data }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_the_header_then_the_payload() {
        let bytes = Frame::new(0x3001, *b"hello").encode().unwrap();
        assert_eq!(
            bytes,
            [0x05, 0x00, 0x01, 0x30, 0x00, 0x00, b'h', b'e', b'l', b'l', b'o']
        );
    }

    #[test]
    fn round_trips() {
        let want = Frame::new(0x3001, *b"hello");
        let mut reader = FrameReader::new();
        reader.push(&want.encode().unwrap());
        assert_eq!(reader.next_frame(), Ok(Some(want)));
        assert_eq!(reader.next_frame(), Ok(None));
        assert_eq!(reader.buffered(), 0);
    }

    #[test]
    fn reads_an_empty_payload() {
        let mut reader = FrameReader::new();
        reader.push(&Frame::new(0x1000, []).encode().unwrap());
        assert_eq!(reader.next_frame(), Ok(Some(Frame::new(0x1000, []))));
    }

    #[test]
    fn refuses_the_encrypted_flag_and_stays_refused() {
        // The same bytes OpenSRO's server test uses: length 0x8000.
        let mut reader = FrameReader::new();
        reader.push(&[0x00, 0x80, 0x30, 0x01, 0x00, 0x00]);
        let refused = Err(WireError::Encrypted { opcode: 0x0130 });
        assert_eq!(reader.next_frame(), refused);
        assert_eq!(reader.next_frame(), refused);
    }

    #[test]
    fn refuses_an_oversized_payload() {
        let frame = Frame::new(1, vec![0u8; MAX_PAYLOAD + 1]);
        assert_eq!(
            frame.encode(),
            Err(WireError::PayloadTooLarge {
                len: MAX_PAYLOAD + 1
            })
        );
        let mut out = vec![9u8];
        assert!(frame.encode_into(&mut out).is_err());
        assert_eq!(out, [9u8], "a refused frame leaves the output unchanged");
    }

    #[test]
    fn carries_the_largest_payload() {
        let want = Frame::new(0xB021, vec![0xABu8; MAX_PAYLOAD]);
        let mut reader = FrameReader::new();
        reader.push(&want.encode().unwrap());
        assert_eq!(reader.next_frame(), Ok(Some(want)));
    }

    #[test]
    fn ignores_the_two_security_bytes() {
        let mut reader = FrameReader::new();
        reader.push(&[0x01, 0x00, 0x34, 0x12, 0xAA, 0xBB, 0x7F]);
        assert_eq!(reader.next_frame(), Ok(Some(Frame::new(0x1234, [0x7F]))));
    }

    #[test]
    fn reassembles_frames_delivered_a_byte_at_a_time() {
        let first = Frame::new(0x7021, [1, 2, 3]);
        let second = Frame::new(0xB021, []);
        let third = Frame::new(0x3057, vec![7u8; 300]);
        let mut stream = Vec::new();
        for frame in [&first, &second, &third] {
            frame.encode_into(&mut stream).unwrap();
        }

        let mut reader = FrameReader::new();
        let mut got = Vec::new();
        for byte in stream {
            reader.push(&[byte]);
            while let Some(frame) = reader.next_frame().unwrap() {
                got.push(frame);
            }
        }
        assert_eq!(got, [first, second, third]);
        assert_eq!(reader.buffered(), 0);
    }

    #[test]
    fn returns_every_frame_of_one_read() {
        let mut stream = Vec::new();
        for opcode in 0..5u16 {
            Frame::new(opcode, vec![opcode as u8; usize::from(opcode)])
                .encode_into(&mut stream)
                .unwrap();
        }
        // The last frame is cut short: it must wait for the rest.
        let cut = stream.len() - 2;
        let mut reader = FrameReader::new();
        reader.push(&stream[..cut]);
        let mut opcodes = Vec::new();
        while let Some(frame) = reader.next_frame().unwrap() {
            opcodes.push(frame.opcode);
        }
        assert_eq!(opcodes, [0, 1, 2, 3]);
        reader.push(&stream[cut..]);
        assert_eq!(reader.next_frame().unwrap().map(|f| f.opcode), Some(4));
    }
}
