//! An object's abnormal states and a pet's health: OpenSRO's
//! `OpObjectStatus` (`server/internal/session/status.go`, `cosai.go`).
//!
//! ```text
//! u8  owner kind (0 a character, 1 a monster, 2 a pet)
//! i64 id         (a character's id; a pet's u32 id)
//! u16 cause      (0)
//! u8  flags
//! u32 health     (flags 1: a pet's health)
//! u32 mask       (flags 4: the abnormal states)
//! ```
//!
//! OpenSRO sends the flags 1 and 4 alone, never together; a message with
//! other flags is not read.

use crate::codec::{CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Server to client: an object's abnormal states, or a pet's health.
    pub const OBJECT_STATUS: u16 = 0x3057;
}

/// The owner kind of a character.
pub const OWNER_CHARACTER: u8 = 0;
/// The owner kind of a pet (`cosai.go`, `OwnerCOS`).
pub const OWNER_PET: u8 = 2;

const FLAG_HEALTH: u8 = 1;
const FLAG_MASK: u8 = 4;

/// What a status message says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectStatus {
    /// Whose: [`OWNER_CHARACTER`], [`OWNER_PET`] or another kind.
    pub owner: u8,
    /// Its id.
    pub id: i64,
    /// A health, with the flag 1.
    pub health: Option<u32>,
    /// The abnormal states, with the flag 4.
    pub mask: Option<u32>,
}

/// Decodes [`op::OBJECT_STATUS`]. The level bytes after a mask are not
/// read.
pub fn decode(data: &[u8]) -> Result<ObjectStatus, CodecError> {
    let mut r = Reader::new(data);
    let owner = r.u8("the owner's kind")?;
    let id = r.i64("the owner")?;
    r.u16("the cause")?;
    let mut out = ObjectStatus {
        owner,
        id,
        health: None,
        mask: None,
    };
    match r.u8("the flags")? {
        FLAG_HEALTH => out.health = Some(r.u32("the health")?),
        FLAG_MASK => out.mask = Some(r.u32("the states")?),
        _ => {}
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(owner: u8, id: i64, flags: u8) -> Vec<u8> {
        let mut out = vec![owner];
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&[0, 0, flags]);
        out
    }

    #[test]
    fn reads_a_mask_a_pets_health_and_nothing_else() {
        let mut states = head(OWNER_CHARACTER, 0x1_0000_0005, FLAG_MASK);
        states.extend_from_slice(&0x40u32.to_le_bytes());
        states.push(3); // a level byte
        assert_eq!(
            decode(&states).unwrap(),
            ObjectStatus {
                owner: 0,
                id: 0x1_0000_0005,
                health: None,
                mask: Some(0x40)
            }
        );
        let mut health = head(OWNER_PET, 70, FLAG_HEALTH);
        health.extend_from_slice(&900u32.to_le_bytes());
        assert_eq!(decode(&health).unwrap().health, Some(900));
        let other = head(OWNER_PET, 70, 2);
        assert_eq!(decode(&other).unwrap().health, None);
        assert!(decode(&states[..12]).is_err());
    }
}
