//! Items on the ground: OpenSRO's own messages about them.
//!
//! From OpenSRO's server code (`server/internal/session/grounditem.go`,
//! `server/internal/grounditem/grounditem.go`):
//!
//! - A client asks for what lies in its zone with [`op::LIST_REQUEST`],
//!   which has no payload. After that the server announces each item that
//!   appears and each that goes.
//! - A kill's drops are reserved for the killer for 30 seconds. An item's
//!   owner is a character id, or 0 for anyone; [`op::OWNER_RELEASED`] says
//!   the reservation has ended.
//! - An item's id is in a number space of its own, and its position is in
//!   the frame the server named at the entry.
//! - A pick-up is asked for with the character's name and the item's id.
//!   The character must stand within 10 units of the item, measured on the
//!   ground. A refusal is a code.

use crate::codec::{put_string, CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: list what lies in my zone. No payload.
    pub const LIST_REQUEST: u16 = 0x006a;
    /// Server to client: the list.
    pub const LIST_RESULT: u16 = 0x006b;
    /// Server to client: one item appeared.
    pub const SPAWNED: u16 = 0x006c;
    /// Server to client: one item is gone, picked or expired.
    pub const REMOVED: u16 = 0x006d;
    /// Server to client: an item's reservation has ended.
    pub const OWNER_RELEASED: u16 = 0x006e;
    /// Client to server: pick this item up.
    pub const PICK_UP: u16 = 0x006f;
    /// Server to client: the pick-up's outcome.
    pub const PICK_UP_RESULT: u16 = 0x0079;
}

/// A pick-up's refusal codes (`grounditem.Err*`). 0 is success.
pub mod code {
    /// The item is no longer there.
    pub const NOT_THERE: i64 = 3;
    /// The character stands too far from it.
    pub const TOO_FAR: i64 = 4;
    /// It is reserved for someone else.
    pub const NOT_OWNER: i64 = 0x1812;
    /// Another pick-up of it is under way.
    pub const BUSY: i64 = 0x1813;
    /// It cannot be picked up. The server also answers this for failures
    /// that have no code of their own, a full bag among them.
    pub const CANNOT_PICK: i64 = 0x1839;
}

/// One item on the ground.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// Its id on the ground, in the ground items' own number space.
    pub id: i64,
    /// Which item it is: its id in the game's item table.
    pub item_id: i64,
    /// How many, or how much gold.
    pub quantity: i32,
    /// Whether it is gold.
    pub gold: bool,
    /// East, in the entry's frame.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// North.
    pub z: f32,
    /// The character it is reserved for; `None` when anyone may pick it.
    pub owner: Option<i64>,
    /// The name string some items carry, usually empty.
    pub creator: String,
    /// The monster whose kill left it, when the message says.
    pub dropper: Option<i64>,
}

fn snapshot(r: &mut Reader<'_>) -> Result<Snapshot, CodecError> {
    let id = r.i64("a ground item's id")?;
    let item_id = r.i64("a ground item's item")?;
    let quantity = r.i32("a ground item's quantity")?;
    let gold = r.u8("a ground item's gold flag")? != 0;
    let x = r.f32("a ground item's x")?;
    let y = r.f32("a ground item's y")?;
    let z = r.f32("a ground item's z")?;
    let owner = r.i64("a ground item's owner")?;
    Ok(Snapshot {
        id,
        item_id,
        quantity,
        gold,
        x,
        y,
        z,
        owner: (owner != 0).then_some(owner),
        creator: String::new(),
        dropper: None,
    })
}

/// Decodes an [`op::LIST_RESULT`]: a count, the items, and then, from a
/// server that sends them, one name string an item in the same order.
pub fn decode_list(data: &[u8]) -> Result<Vec<Snapshot>, CodecError> {
    let mut r = Reader::new(data);
    let count = r.u16("the ground item count")?;
    let mut items = Vec::new();
    for _ in 0..count {
        items.push(snapshot(&mut r)?);
    }
    if !r.is_empty() {
        for item in &mut items {
            item.creator = r.string("a ground item's name string")?;
        }
    }
    Ok(items)
}

/// Decodes an [`op::SPAWNED`]: the item, then its name string, then, for a
/// kill's drop, the monster. A server that predates either leaves it out.
pub fn decode_spawned(data: &[u8]) -> Result<Snapshot, CodecError> {
    let mut r = Reader::new(data);
    let mut item = snapshot(&mut r)?;
    if !r.is_empty() {
        item.creator = r.string("the ground item's name string")?;
        if !r.is_empty() {
            item.dropper = Some(r.i64("the ground item's dropper")?);
        }
    }
    Ok(item)
}

/// An [`op::REMOVED`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Removed {
    /// The item.
    pub id: i64,
    /// 0 picked up, 1 expired.
    pub reason: i64,
    /// The character that picked it; 0 when it expired.
    pub picker: i64,
}

/// Decodes an [`op::REMOVED`].
pub fn decode_removed(data: &[u8]) -> Result<Removed, CodecError> {
    let mut r = Reader::new(data);
    Ok(Removed {
        id: r.i64("the removed item")?,
        reason: r.i64("the removal's reason")?,
        picker: r.i64("the picker")?,
    })
}

/// Decodes an [`op::OWNER_RELEASED`]: the item's id.
pub fn decode_owner_released(data: &[u8]) -> Result<i64, CodecError> {
    Reader::new(data).i64("the released item")
}

/// The request to pick an item up.
pub fn pick_up_request(character: &str, item: i64) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    out.extend_from_slice(&item.to_le_bytes());
    Ok(out)
}

/// An [`op::PICK_UP_RESULT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickUpResult {
    /// 0 for a pick-up, else one of [`code`].
    pub code: i64,
    /// The item on the ground the answer is about.
    pub id: i64,
    /// What was picked up: its id in the item table.
    pub item_id: i64,
    /// How many, or how much gold.
    pub quantity: i32,
    /// Whether it was gold.
    pub gold: bool,
}

/// Decodes an [`op::PICK_UP_RESULT`].
pub fn decode_pick_up_result(data: &[u8]) -> Result<PickUpResult, CodecError> {
    let mut r = Reader::new(data);
    Ok(PickUpResult {
        code: r.i64("the pick-up's code")?,
        id: r.i64("the pick-up's item")?,
        item_id: r.i64("the picked item")?,
        quantity: r.i32("the picked quantity")?,
        gold: r.u8("the picked gold flag")? == 1,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An item as the tests place it: not gold unless said, no name string.
    pub(crate) fn item(
        id: i64,
        item_id: i64,
        quantity: i32,
        at: (f32, f32, f32),
        owner: Option<i64>,
    ) -> Snapshot {
        Snapshot {
            id,
            item_id,
            quantity,
            gold: false,
            x: at.0,
            y: at.1,
            z: at.2,
            owner,
            creator: String::new(),
            dropper: None,
        }
    }

    /// The fixed 41 bytes of an item.
    pub(crate) fn snapshot_bytes(s: &Snapshot) -> Vec<u8> {
        let mut out = s.id.to_le_bytes().to_vec();
        out.extend_from_slice(&s.item_id.to_le_bytes());
        out.extend_from_slice(&s.quantity.to_le_bytes());
        out.push(u8::from(s.gold));
        for f in [s.x, s.y, s.z] {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out.extend_from_slice(&s.owner.unwrap_or(0).to_le_bytes());
        out
    }

    fn string_bytes(s: &str) -> Vec<u8> {
        let mut out = (s.len() as u16).to_le_bytes().to_vec();
        out.extend_from_slice(s.as_bytes());
        out
    }

    /// A list as the server writes it now: the items, then their strings.
    pub(crate) fn list_bytes(items: &[Snapshot]) -> Vec<u8> {
        let mut out = (items.len() as u16).to_le_bytes().to_vec();
        for s in items {
            out.extend(snapshot_bytes(s));
        }
        for s in items {
            out.extend(string_bytes(&s.creator));
        }
        out
    }

    /// A spawn as the server writes it now.
    pub(crate) fn spawned_bytes(s: &Snapshot) -> Vec<u8> {
        let mut out = snapshot_bytes(s);
        out.extend(string_bytes(&s.creator));
        if let Some(dropper) = s.dropper {
            out.extend_from_slice(&dropper.to_le_bytes());
        }
        out
    }

    /// A removal.
    pub(crate) fn removed_bytes(id: i64, reason: i64, picker: i64) -> Vec<u8> {
        [id, reason, picker]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }

    /// A pick-up's result.
    pub(crate) fn result_bytes(r: &PickUpResult) -> Vec<u8> {
        let mut out: Vec<u8> = [r.code, r.id, r.item_id]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        out.extend_from_slice(&r.quantity.to_le_bytes());
        out.push(u8::from(r.gold));
        out
    }

    #[test]
    fn reads_a_list_with_and_without_the_strings() {
        let mut coin = item(5, 1, 30, (1.0, 2.0, 3.0), Some(42));
        coin.gold = true;
        let mut goods = item(6, 777, 2, (-4.0, 0.0, 9.5), None);
        goods.creator = "Dana".to_owned();
        let bytes = list_bytes(&[coin.clone(), goods.clone()]);
        assert_eq!(decode_list(&bytes).unwrap(), [coin.clone(), goods.clone()]);

        // An older server: the fixed items alone.
        goods.creator.clear();
        let old = &bytes[..2 + 2 * 41];
        assert_eq!(decode_list(old).unwrap(), [coin, goods]);
        assert!(decode_list(&bytes[..2 + 41 + 40]).is_err());
        assert!(decode_list(&bytes[..bytes.len() - 1]).is_err());
        assert_eq!(decode_list(&[0, 0]).unwrap(), []);
    }

    #[test]
    fn reads_a_spawn_in_its_three_forms() {
        let mut drop = item(7, 777, 1, (1.0, 0.0, 2.0), Some(42));
        drop.creator = "x".to_owned();
        drop.dropper = Some(31);
        let bytes = spawned_bytes(&drop);
        assert_eq!(decode_spawned(&bytes).unwrap(), drop);

        drop.dropper = None;
        assert_eq!(decode_spawned(&bytes[..bytes.len() - 8]).unwrap(), drop);
        drop.creator.clear();
        assert_eq!(decode_spawned(&bytes[..41]).unwrap(), drop);
        assert!(decode_spawned(&bytes[..40]).is_err());
        assert!(decode_spawned(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn reads_a_removal_and_a_release() {
        let bytes = removed_bytes(7, 1, 0);
        assert_eq!(
            decode_removed(&bytes).unwrap(),
            Removed {
                id: 7,
                reason: 1,
                picker: 0
            }
        );
        assert!(decode_removed(&bytes[..23]).is_err());
        assert_eq!(decode_owner_released(&bytes[..8]).unwrap(), 7);
        assert!(decode_owner_released(&bytes[..7]).is_err());
    }

    #[test]
    fn writes_the_request_and_reads_the_result() {
        let mut want = vec![2, 0, b'B', b'o'];
        want.extend_from_slice(&7i64.to_le_bytes());
        assert_eq!(pick_up_request("Bo", 7).unwrap(), want);

        let result = PickUpResult {
            code: 0,
            id: 7,
            item_id: 777,
            quantity: 3,
            gold: true,
        };
        let bytes = result_bytes(&result);
        assert_eq!(bytes.len(), 29);
        assert_eq!(decode_pick_up_result(&bytes).unwrap(), result);
        assert!(decode_pick_up_result(&bytes[..28]).is_err());
        let refused = PickUpResult {
            code: code::TOO_FAR,
            id: 7,
            item_id: 0,
            quantity: 0,
            gold: false,
        };
        assert_eq!(
            decode_pick_up_result(&result_bytes(&refused)).unwrap(),
            refused
        );
    }
}
