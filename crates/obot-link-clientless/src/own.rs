//! The character's own state: its stats, its bag, and using an item.
//!
//! From OpenSRO's server code (`server/internal/session`): `stats.go` (the
//! stats exchange), `inventory.go` (the bag's list) and `useitem.go` (using
//! an item).
//!
//! - Each request names the character. The stats result is also pushed
//!   without a request: after a blow, as health comes back by itself, and
//!   as a potion's later steps land.
//! - The stats and use results have grown by appending, so a reader takes
//!   the fields that are there.
//! - The bag is told only when asked for. A use result says how many of the
//!   stack are left, but not which slot: results come in the order of the
//!   requests.
//! - A use that is refused keeps the item and says why in words.

use crate::codec::{put_string, CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: list the bag.
    pub const BAG_LIST: u16 = 0x0030;
    /// Server to client: the bag.
    pub const BAG_LIST_RESULT: u16 = 0x0031;
    /// Client to server: use the item in a slot.
    pub const USE_ITEM: u16 = 0x008a;
    /// Server to client: what the item did, or a refusal.
    pub const USE_ITEM_RESULT: u16 = 0x008b;
    /// Client to server: the character's stats.
    pub const STATS: u16 = 0x00ee;
    /// Server to client: the stats, asked for or pushed.
    pub const STATS_RESULT: u16 = 0x00ef;
}

/// A request that carries only the character's name: [`op::STATS`] and
/// [`op::BAG_LIST`].
pub fn name_request(character: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    Ok(out)
}

/// The request to use the item in a slot, with no option.
pub fn use_item_request(character: &str, slot: u8) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    out.extend_from_slice(&i64::from(slot).to_le_bytes());
    Ok(out)
}

/// The use request's option for an item used on a pet: a u32 target
/// follows (OpenSRO's `server/internal/session/cosuse.go`,
/// `UseOptionCOSTarget`). The target is the pet's id, or for a revival
/// potion the inventory slot of the dead pet's item.
pub const USE_ON_PET: u8 = 0xc5;

/// A use request for an item used on a pet. See [`USE_ON_PET`].
pub fn use_item_on_pet_request(
    character: &str,
    slot: u8,
    target: u32,
) -> Result<Vec<u8>, CodecError> {
    let mut out = use_item_request(character, slot)?;
    out.push(USE_ON_PET);
    out.extend_from_slice(&target.to_le_bytes());
    Ok(out)
}

fn i32_at(data: &[u8], at: usize) -> i32 {
    i32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

fn i64_at(data: &[u8], at: usize) -> i64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&data[at..at + 8]);
    i64::from_le_bytes(bytes)
}

/// An [`op::STATS_RESULT`], as far as this link reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stats {
    /// Why the request was refused; empty otherwise.
    pub error: String,
    /// The character's gold.
    pub gold: i64,
    /// Its health.
    pub hp: i32,
    /// Its full health.
    pub max_hp: i32,
    /// Its level, from a server that sends it.
    pub level: Option<i32>,
    /// Its mana and its full mana, from a server that sends them.
    pub mana: Option<(i32, i32)>,
}

/// Decodes an [`op::STATS_RESULT`].
pub fn decode_stats(data: &[u8]) -> Result<Stats, CodecError> {
    let mut r = Reader::new(data);
    let error = r.string("the stats' error")?;
    let rest = r.rest();
    if rest.len() < 24 {
        return Err(CodecError::Truncated("the stats' fixed fields"));
    }
    Ok(Stats {
        error,
        gold: i64_at(rest, 0),
        hp: i32_at(rest, 8),
        max_hp: i32_at(rest, 12),
        level: (rest.len() >= 48).then(|| i32_at(rest, 24)),
        mana: (rest.len() >= 56).then(|| (i32_at(rest, 48), i32_at(rest, 52))),
    })
}

/// One occupied slot of the bag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BagSlot {
    /// The slot.
    pub slot: u32,
    /// The item's id in the game's item table.
    pub item_id: i64,
    /// How many.
    pub quantity: u32,
}

/// Decodes an [`op::BAG_LIST_RESULT`]: the server's refusal, or the occupied
/// slots. What follows the slots (how worn the items are) is not read.
pub fn decode_bag(data: &[u8]) -> Result<Result<Vec<BagSlot>, String>, CodecError> {
    let mut r = Reader::new(data);
    let error = r.string("the bag's error")?;
    let count = r.u16("the slot count")?;
    let mut slots = Vec::new();
    for _ in 0..count {
        slots.push(BagSlot {
            slot: r.u32("a slot's index")?,
            item_id: r.i64("a slot's item")?,
            quantity: r.u32("a slot's quantity")?,
        });
    }
    if error.is_empty() {
        Ok(Ok(slots))
    } else {
        Ok(Err(error))
    }
}

/// What an accepted use reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Used {
    /// Health after the use.
    pub hp: i32,
    /// Full health.
    pub max_hp: i32,
    /// Mana after the use.
    pub mp: i32,
    /// Full mana.
    pub max_mp: i32,
    /// The health that landed at once.
    pub restored_hp: i32,
    /// The mana that landed at once.
    pub restored_mp: i32,
    /// How many of the stack are left.
    pub remaining: i32,
}

/// Decodes an [`op::USE_ITEM_RESULT`]: the server's refusal in its own
/// words, or what the item did. `Ok(Ok(None))` is an accepted use from a
/// server that sends no numbers with it.
pub fn decode_use_result(data: &[u8]) -> Result<Result<Option<Used>, String>, CodecError> {
    let mut r = Reader::new(data);
    let error = r.string("the use's error")?;
    if !error.is_empty() {
        return Ok(Err(error));
    }
    let rest = r.rest();
    if rest.len() < 28 {
        return Ok(Ok(None));
    }
    Ok(Ok(Some(Used {
        hp: i32_at(rest, 0),
        max_hp: i32_at(rest, 4),
        mp: i32_at(rest, 8),
        max_mp: i32_at(rest, 12),
        restored_hp: i32_at(rest, 16),
        restored_mp: i32_at(rest, 20),
        remaining: i32_at(rest, 24),
    })))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn string_bytes(s: &str) -> Vec<u8> {
        let mut out = (s.len() as u16).to_le_bytes().to_vec();
        out.extend_from_slice(s.as_bytes());
        out
    }

    /// A stats result as the server writes it now: the error and 100 bytes.
    pub(crate) fn stats_bytes(s: &Stats) -> Vec<u8> {
        let mut out = string_bytes(&s.error);
        let mut buf = [0u8; 100];
        buf[0..8].copy_from_slice(&s.gold.to_le_bytes());
        buf[8..12].copy_from_slice(&s.hp.to_le_bytes());
        buf[12..16].copy_from_slice(&s.max_hp.to_le_bytes());
        buf[24..28].copy_from_slice(&s.level.unwrap_or(0).to_le_bytes());
        let (mp, max_mp) = s.mana.unwrap_or((0, 0));
        buf[48..52].copy_from_slice(&mp.to_le_bytes());
        buf[52..56].copy_from_slice(&max_mp.to_le_bytes());
        out.extend_from_slice(&buf);
        out
    }

    /// A bag list with a tail this link does not read.
    pub(crate) fn bag_bytes(error: &str, slots: &[BagSlot]) -> Vec<u8> {
        let mut out = string_bytes(error);
        out.extend_from_slice(&(slots.len() as u16).to_le_bytes());
        for s in slots {
            out.extend_from_slice(&s.slot.to_le_bytes());
            out.extend_from_slice(&s.item_id.to_le_bytes());
            out.extend_from_slice(&s.quantity.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
        out
    }

    /// A use result as the server writes it now: the error, the seven
    /// numbers and 16 bytes this link does not read.
    pub(crate) fn use_bytes(result: &Result<Used, String>) -> Vec<u8> {
        let (error, used) = match result {
            Ok(used) => (String::new(), *used),
            Err(error) => (
                error.clone(),
                Used {
                    hp: 0,
                    max_hp: 0,
                    mp: 0,
                    max_mp: 0,
                    restored_hp: 0,
                    restored_mp: 0,
                    remaining: 0,
                },
            ),
        };
        let mut out = string_bytes(&error);
        for v in [
            used.hp,
            used.max_hp,
            used.mp,
            used.max_mp,
            used.restored_hp,
            used.restored_mp,
            used.remaining,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&[0; 16]);
        out
    }

    #[test]
    fn writes_the_requests() {
        assert_eq!(name_request("Bo").unwrap(), [2, 0, b'B', b'o']);
        let mut want = vec![2, 0, b'B', b'o'];
        want.extend_from_slice(&13i64.to_le_bytes());
        assert_eq!(use_item_request("Bo", 13).unwrap(), want);
    }

    #[test]
    fn reads_the_stats_in_every_length_a_server_has_sent() {
        let stats = Stats {
            error: String::new(),
            gold: 1234,
            hp: 150,
            max_hp: 200,
            level: Some(7),
            mana: Some((40, 90)),
        };
        let bytes = stats_bytes(&stats);
        assert_eq!(bytes.len(), 2 + 100);
        assert_eq!(decode_stats(&bytes).unwrap(), stats);
        // Before the mana pair.
        let no_mana = decode_stats(&bytes[..2 + 48]).unwrap();
        assert_eq!((no_mana.level, no_mana.mana), (Some(7), None));
        // The oldest form.
        let oldest = decode_stats(&bytes[..2 + 24]).unwrap();
        assert_eq!((oldest.gold, oldest.hp, oldest.max_hp), (1234, 150, 200));
        assert_eq!((oldest.level, oldest.mana), (None, None));
        assert!(decode_stats(&bytes[..2 + 23]).is_err());

        let refused = Stats {
            error: "no such character".to_owned(),
            ..stats
        };
        assert_eq!(
            decode_stats(&stats_bytes(&refused)).unwrap().error,
            "no such character"
        );
    }

    #[test]
    fn reads_the_bag_and_its_refusal() {
        let slots = [
            BagSlot {
                slot: 13,
                item_id: 4,
                quantity: 20,
            },
            BagSlot {
                slot: 300,
                item_id: 9_000_000_000,
                quantity: 1,
            },
        ];
        let bytes = bag_bytes("", &slots);
        assert_eq!(decode_bag(&bytes).unwrap().unwrap(), slots);
        assert!(decode_bag(&bytes[..bytes.len() - 3]).is_err());
        assert_eq!(decode_bag(&bag_bytes("", &[])).unwrap().unwrap(), []);
        assert_eq!(
            decode_bag(&bag_bytes("lookup failed", &[])).unwrap(),
            Err("lookup failed".to_owned())
        );
    }

    #[test]
    fn reads_a_use_and_its_refusal() {
        let used = Used {
            hp: 180,
            max_hp: 200,
            mp: 5,
            max_mp: 90,
            restored_hp: 30,
            restored_mp: 0,
            remaining: 19,
        };
        let bytes = use_bytes(&Ok(used));
        assert_eq!(decode_use_result(&bytes).unwrap(), Ok(Some(used)));
        // The numbers alone, without the later tails.
        assert_eq!(decode_use_result(&bytes[..2 + 28]).unwrap(), Ok(Some(used)));
        assert_eq!(decode_use_result(&bytes[..2 + 27]).unwrap(), Ok(None));
        let refused = Err("Still have time to reuse the item.".to_owned());
        assert_eq!(
            decode_use_result(&use_bytes(&refused)).unwrap(),
            refused.map(Some)
        );
        assert!(decode_use_result(&[9]).is_err());
    }
}
