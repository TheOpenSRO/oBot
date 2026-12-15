//! Buffs and run speeds: the lasting effects of skills on the bodies in
//! view, the character's own included.
//!
//! From OpenSRO's server code (`server/internal/session/buffs.go`,
//! `cosride.go`):
//!
//! - A buff's start names its owner, the skill, a token that its end will
//!   name, how long it lasts in all and from now (-1 for no end), and the
//!   owner's run speed with the buff in place.
//! - An end names the owner, the tokens that ended and the owner's run
//!   speed after. The server also sends an end with no token at all, just
//!   to tell a run speed.
//! - The last byte of both says whether the owner is a character (0) or a
//!   monster (1): the two are numbered apart. A message without it is about
//!   a character.
//! - A speed change names a body and its walk and run speeds.
//!
//! Speeds are in world units a second.

use crate::codec::{CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Server to client: a buff started.
    pub const START: u16 = 0x00f5;
    /// Server to client: buffs ended, or a run speed is told.
    pub const END: u16 = 0x00f6;
    /// Server to client: a body's walk and run speeds.
    pub const SPEED_CHANGE: u16 = 0x30d0;
}

/// A player character's run speed before any buff, in world units a
/// second: `PlayerRunSpeed` in OpenSRO's `buffs.go`. The server tells a
/// character's speed only when something changes it.
pub const BASE_RUN_SPEED: f32 = 50.0;

/// An [`op::START`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    /// The owner's id.
    pub owner: i64,
    /// Whether the owner is a monster, not a character.
    pub monster: bool,
    /// The skill.
    pub skill: i64,
    /// The token the end will name.
    pub token: u32,
    /// Milliseconds left; `None` for a buff with no end.
    pub remaining_ms: Option<u64>,
    /// The owner's run speed now.
    pub run_speed: u32,
}

/// Decodes an [`op::START`].
pub fn decode_start(data: &[u8]) -> Result<Start, CodecError> {
    let mut r = Reader::new(data);
    let owner = r.i64("the buff's owner")?;
    let skill = r.i64("the buff's skill")?;
    let token = r.u32("the buff's token")?;
    let _duration = r.i64("the buff's duration")?;
    let remaining = r.i64("the buff's remaining time")?;
    let run_speed = r.u32("the owner's run speed")?;
    let monster = !r.is_empty() && r.u8("the owner's kind")? == 1;
    Ok(Start {
        owner,
        monster,
        skill,
        token,
        remaining_ms: u64::try_from(remaining).ok(),
        run_speed,
    })
}

/// An [`op::END`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct End {
    /// The owner's id.
    pub owner: i64,
    /// Whether the owner is a monster, not a character.
    pub monster: bool,
    /// The tokens of the buffs that ended; none when only a speed is told.
    pub tokens: Vec<u32>,
    /// The owner's run speed now.
    pub run_speed: u32,
}

/// Decodes an [`op::END`].
pub fn decode_end(data: &[u8]) -> Result<End, CodecError> {
    let mut r = Reader::new(data);
    let owner = r.i64("the buffs' owner")?;
    let mut tokens = Vec::new();
    for _ in 0..r.u8("the token count")? {
        tokens.push(r.u32("a token")?);
    }
    let run_speed = r.u32("the owner's run speed")?;
    let monster = !r.is_empty() && r.u8("the owner's kind")? == 1;
    Ok(End {
        owner,
        monster,
        tokens,
        run_speed,
    })
}

/// Decodes an [`op::SPEED_CHANGE`]: the body's id and its run speed.
pub fn decode_speed_change(data: &[u8]) -> Result<(u32, f32), CodecError> {
    let mut r = Reader::new(data);
    let id = r.u32("the body's id")?;
    let _walk = r.f32("the walk speed")?;
    let run = r.f32("the run speed")?;
    Ok((id, run))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn start_bytes(s: &Start, duration_ms: i64) -> Vec<u8> {
        let mut out = s.owner.to_le_bytes().to_vec();
        out.extend_from_slice(&s.skill.to_le_bytes());
        out.extend_from_slice(&s.token.to_le_bytes());
        out.extend_from_slice(&duration_ms.to_le_bytes());
        let remaining = s.remaining_ms.map_or(-1, |ms| ms as i64);
        out.extend_from_slice(&remaining.to_le_bytes());
        out.extend_from_slice(&s.run_speed.to_le_bytes());
        out.push(u8::from(s.monster));
        out
    }

    pub(crate) fn end_bytes(e: &End) -> Vec<u8> {
        let mut out = e.owner.to_le_bytes().to_vec();
        out.push(e.tokens.len() as u8);
        for token in &e.tokens {
            out.extend_from_slice(&token.to_le_bytes());
        }
        out.extend_from_slice(&e.run_speed.to_le_bytes());
        out.push(u8::from(e.monster));
        out
    }

    #[test]
    fn reads_a_start_with_and_without_an_end_and_an_owner_kind() {
        let start = Start {
            owner: 42,
            monster: false,
            skill: 77,
            token: 5,
            remaining_ms: Some(59_000),
            run_speed: 65,
        };
        let bytes = start_bytes(&start, 60_000);
        assert_eq!(bytes.len(), 41);
        assert_eq!(decode_start(&bytes).unwrap(), start);
        // Without the last byte the owner is a character.
        assert_eq!(decode_start(&bytes[..40]).unwrap(), start);
        assert!(decode_start(&bytes[..39]).is_err());

        let endless = Start {
            monster: true,
            remaining_ms: None,
            ..start
        };
        assert_eq!(decode_start(&start_bytes(&endless, -1)).unwrap(), endless);
    }

    #[test]
    fn reads_an_end_and_a_bare_speed() {
        let end = End {
            owner: 42,
            monster: false,
            tokens: vec![5, 9],
            run_speed: 50,
        };
        let bytes = end_bytes(&end);
        assert_eq!(decode_end(&bytes).unwrap(), end);
        assert_eq!(decode_end(&bytes[..bytes.len() - 1]).unwrap(), end);
        assert!(decode_end(&bytes[..bytes.len() - 2]).is_err());
        let speed = End {
            monster: true,
            tokens: vec![],
            run_speed: 80,
            ..end
        };
        assert_eq!(decode_end(&end_bytes(&speed)).unwrap(), speed);
    }

    #[test]
    fn reads_a_speed_change() {
        let mut bytes = 42u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&16.0f32.to_le_bytes());
        bytes.extend_from_slice(&62.5f32.to_le_bytes());
        assert_eq!(decode_speed_change(&bytes).unwrap(), (42, 62.5));
        assert!(decode_speed_change(&bytes[..11]).is_err());
    }
}
