//! Reading and writing the fields OpenSRO's payloads are made of: little
//! endian integers and floats, and strings as a u16 byte length followed by
//! that many bytes.

use std::fmt;

/// Why a payload could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// The payload ended before the named field was complete.
    Truncated(&'static str),
    /// A field held a value the layout does not allow.
    Invalid(String),
    /// Bytes were left over after a payload that must end there.
    Trailing(usize),
    /// A string is too long for its u16 length prefix.
    StringTooLong(usize),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecError::Truncated(what) => write!(f, "the payload ends inside {what}"),
            CodecError::Invalid(what) => write!(f, "invalid payload: {what}"),
            CodecError::Trailing(n) => write!(f, "{n} unexpected byte(s) after the payload"),
            CodecError::StringTooLong(n) => {
                write!(f, "a string of {n} bytes does not fit a u16 length")
            }
        }
    }
}

impl std::error::Error for CodecError {}

/// Reads fields from the front of a payload.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    /// A reader at the start of `data`.
    pub fn new(data: &'a [u8]) -> Self {
        Reader { rest: data }
    }

    /// The bytes not read yet.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    /// Whether every byte has been read.
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// Fails unless every byte has been read.
    pub fn finish(&self) -> Result<(), CodecError> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(CodecError::Trailing(self.rest.len()))
        }
    }

    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], CodecError> {
        if self.rest.len() < n {
            return Err(CodecError::Truncated(what));
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self, what: &'static str) -> Result<[u8; N], CodecError> {
        let bytes = self.take(N, what)?;
        let mut out = [0u8; N];
        out.copy_from_slice(bytes);
        Ok(out)
    }

    /// One byte.
    pub fn u8(&mut self, what: &'static str) -> Result<u8, CodecError> {
        Ok(self.array::<1>(what)?[0])
    }

    /// A little-endian u16.
    pub fn u16(&mut self, what: &'static str) -> Result<u16, CodecError> {
        Ok(u16::from_le_bytes(self.array(what)?))
    }

    /// A little-endian i16.
    pub fn i16(&mut self, what: &'static str) -> Result<i16, CodecError> {
        Ok(i16::from_le_bytes(self.array(what)?))
    }

    /// A little-endian u32.
    pub fn u32(&mut self, what: &'static str) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.array(what)?))
    }

    /// A little-endian i32.
    pub fn i32(&mut self, what: &'static str) -> Result<i32, CodecError> {
        Ok(i32::from_le_bytes(self.array(what)?))
    }

    /// A little-endian u64.
    pub fn u64(&mut self, what: &'static str) -> Result<u64, CodecError> {
        Ok(u64::from_le_bytes(self.array(what)?))
    }

    /// A little-endian i64.
    pub fn i64(&mut self, what: &'static str) -> Result<i64, CodecError> {
        Ok(i64::from_le_bytes(self.array(what)?))
    }

    /// A little-endian IEEE 754 single.
    pub fn f32(&mut self, what: &'static str) -> Result<f32, CodecError> {
        Ok(f32::from_le_bytes(self.array(what)?))
    }

    /// A string: a u16 byte length, then that many bytes.
    ///
    /// The server writes its own strings as UTF-8, but a character name is
    /// whatever bytes its player typed, so bytes that are not UTF-8 become
    /// the replacement character rather than an error.
    pub fn string(&mut self, what: &'static str) -> Result<String, CodecError> {
        let len = usize::from(self.u16(what)?);
        let bytes = self.take(len, what)?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// Appends a string as a u16 byte length and its bytes.
pub fn put_string(out: &mut Vec<u8>, s: &str) -> Result<(), CodecError> {
    let len = u16::try_from(s.len()).map_err(|_| CodecError::StringTooLong(s.len()))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_each_field_little_endian() {
        let data = [
            0x07, // u8
            0x34, 0x12, // u16
            0x78, 0x56, 0x34, 0x12, // u32
            0xFE, 0xFF, 0xFF, 0xFF, // i32 -2
            0x00, 0x00, 0x80, 0x3F, // f32 1.0
            0x02, 0x00, b'h', b'i', // string
        ];
        let mut r = Reader::new(&data);
        assert_eq!(r.u8("a"), Ok(7));
        assert_eq!(r.u16("b"), Ok(0x1234));
        assert_eq!(r.u32("c"), Ok(0x1234_5678));
        assert_eq!(r.i32("d"), Ok(-2));
        assert_eq!(r.f32("e"), Ok(1.0));
        assert_eq!(r.string("f"), Ok("hi".to_owned()));
        assert_eq!(r.finish(), Ok(()));
    }

    #[test]
    fn a_short_payload_names_the_field() {
        let mut r = Reader::new(&[0x05, 0x00, b'a']);
        assert_eq!(r.string("name"), Err(CodecError::Truncated("name")));
        let mut r = Reader::new(&[1, 2, 3]);
        assert_eq!(r.u64("exp"), Err(CodecError::Truncated("exp")));
    }

    #[test]
    fn finish_reports_what_is_left() {
        let mut r = Reader::new(&[1, 2, 3]);
        r.u8("x").unwrap();
        assert_eq!(r.finish(), Err(CodecError::Trailing(2)));
        assert_eq!(r.rest(), [2, 3]);
    }

    #[test]
    fn bytes_that_are_not_utf8_do_not_fail_a_name() {
        let mut r = Reader::new(&[0x02, 0x00, 0xC7, 0x41]);
        assert_eq!(r.string("name").unwrap(), "\u{FFFD}A");
    }

    #[test]
    fn writes_a_string_and_refuses_one_too_long() {
        let mut out = Vec::new();
        put_string(&mut out, "ab").unwrap();
        assert_eq!(out, [2, 0, b'a', b'b']);
        let long = "x".repeat(65_536);
        assert_eq!(
            put_string(&mut out, &long),
            Err(CodecError::StringTooLong(65_536))
        );
    }
}
