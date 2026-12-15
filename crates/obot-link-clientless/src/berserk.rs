//! The berserk gauge and the request to go berserk (OpenSRO's
//! `server/internal/session/combat.go`, `server/internal/charmsg`).
//!
//! The request carries the character's name. The answer is a u8 1 when the
//! request started a berserk, a u32 gauge from 0 to 100 (each lit orb 20:
//! `berserk.Max` over `berserk.Orbs`) and a u8 1 while the character is
//! berserk. Each change of the count of lit orbs comes on its own as the
//! character message's kind 4: a u8 count and the u32 id of what lit it.

use crate::codec::{put_string, CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: go berserk.
    pub const BERSERK: u16 = 0x0068;
    /// Server to client: the answer.
    pub const BERSERK_RESULT: u16 = 0x0069;
    /// Server to client: a change to the character; kind 4 is the count.
    pub const CHAR_INFO: u16 = 0x304e;
}

const KIND_COUNT: u8 = 4;
/// The gauge each lit orb is worth.
const PER_ORB: u32 = 20;

/// The request.
pub fn request(character: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    Ok(out)
}

/// Decodes [`op::BERSERK_RESULT`]: the lit orbs and whether the character
/// is berserk.
pub fn decode_result(data: &[u8]) -> Result<(u8, bool), CodecError> {
    let mut r = Reader::new(data);
    r.u8("whether it started")?;
    let gauge = r.u32("the gauge")?;
    let active = r.u8("whether it is on")? != 0;
    Ok((u8::try_from(gauge / PER_ORB).unwrap_or(u8::MAX), active))
}

/// Decodes [`op::CHAR_INFO`] when it is the count of lit orbs. `None` for
/// another kind.
pub fn decode_count(data: &[u8]) -> Result<Option<u8>, CodecError> {
    let mut r = Reader::new(data);
    if r.u8("the kind")? != KIND_COUNT {
        return Ok(None);
    }
    Ok(Some(r.u8("the count")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_gauge_both_ways() {
        assert_eq!(decode_result(&[1, 0, 0, 0, 0, 1]).unwrap(), (0, true));
        assert_eq!(decode_result(&[0, 100, 0, 0, 0, 0]).unwrap(), (5, false));
        assert_eq!(decode_result(&[0, 60, 0, 0, 0, 0]).unwrap(), (3, false));
        assert!(decode_result(&[0, 60, 0]).is_err());
        assert_eq!(decode_count(&[4, 5, 9, 0, 0, 0]).unwrap(), Some(5));
        assert_eq!(decode_count(&[1, 5, 9, 0, 0, 0]).unwrap(), None);
        assert_eq!(request("Bo").unwrap(), [2, 0, b'B', b'o']);
    }
}
