//! The character's pets and transports: what the server tells their owner
//! of them, and the orders an owner gives.
//!
//! From OpenSRO's server code (`server/internal/cos/wire.go`,
//! `server/internal/cos/cos.go`, `server/internal/cos/rules.go`,
//! `server/internal/session/coscommand.go`,
//! `server/internal/session/cossummon.go` and
//! `server/internal/session/cosai.go`).
//!
//! - A pet is called out by using its item, and using the item again while
//!   the pet is out puts it back. So does the recall request. Both need the
//!   pet within 100 units of its owner.
//! - When a pet comes out, and again for each pet that is out when its
//!   owner enters the world, the owner is sent the pet's data. What the
//!   data holds depends on the pet's kind, the fourth type id of its row in
//!   the game's object table: 1 a ride, 2 a transport, 3 a pet that fights
//!   and grows, 4 a pet that picks up, 5 a guild's soldier.
//! - The data holds the pet's bag, whose items do not say how long they
//!   are. This module reads up to the bag, and past it only when the bag is
//!   empty: after it stands the bag slot of the pet's item.
//! - A pet's item says in which state its pet is, in a message of its own
//!   when that changes: never called, out, put away, or dead.
//! - A pet does nothing by itself but follow: a fighting pet attacks the
//!   monster its owner names until that dies or the pet is told to follow,
//!   and a picking pet fetches the item on the ground its owner names.
//! - What a picking pet fetches goes three ways: gold to its owner's purse;
//!   an item of a quest, or one that cannot be traded or dropped, to its
//!   owner's bag; anything else into the pet's own bag. The server answers
//!   a fetch that went to the owner and one that was refused; for an item
//!   that went into the pet's bag this module reads no answer, and the item
//!   leaving the ground is the sign.

use crate::codec::{CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Server to client: one inventory item's field changed.
    pub const ITEM_STATE: u16 = 0x3040;
    /// Server to client, to the owner: a pet's data.
    pub const DATA: u16 = 0x30c8;
    /// Server to client: something about a pet changed.
    pub const UPDATE: u16 = 0x30c9;
    /// Client to server: an order for a pet.
    pub const COMMAND: u16 = 0x70c5;
    /// Server to client: what came of an order.
    pub const COMMAND_ACK: u16 = 0xb0c5;
    /// Client to server: put a pet back into its item.
    pub const RECALL: u16 = 0x7116;
    /// Server to client: the recall was refused. A recall that worked has
    /// no answer of its own.
    pub const RECALL_ACK: u16 = 0xb116;
}

/// The kinds, by the fourth type id of the pet's row.
pub mod kind {
    /// A ride.
    pub const RIDE: u8 = 1;
    /// A transport.
    pub const TRANSPORT: u8 = 2;
    /// A pet that fights and grows.
    pub const GROWTH: u8 = 3;
    /// A pet that picks up.
    pub const ABILITY: u8 = 4;
    /// A guild's soldier.
    pub const SOLDIER: u8 = 5;
}

/// The states a pet's item says its pet is in.
pub mod item_state {
    /// Never called out.
    pub const NONE: u8 = 1;
    /// Out.
    pub const SUMMONED: u8 = 2;
    /// Alive, in its item.
    pub const STORED: u8 = 3;
    /// Dead, or its time has run out.
    pub const DEAD: u8 = 4;
}

/// The orders.
pub mod command {
    /// Attack a target.
    pub const ATTACK: u8 = 2;
    /// Fetch an item from the ground.
    pub const PICK: u8 = 8;
    /// Leave everything and follow.
    pub const FOLLOW: u8 = 9;
}

/// The field of [`op::ITEM_STATE`] that is a pet item's state.
const FIELD_PET_STATE: u8 = 0x40;
/// What the messages add to a bag slot.
const SLOT_BASE: u8 = 13;
/// The kind of [`op::UPDATE`] that says the pet left its owner.
const UPDATE_REMOVED: u8 = 1;
/// The kind that carries a growing pet's hunger gauge, a u16.
const UPDATE_HUNGER: u8 = 4;
/// The kind that carries a growing pet's new row, a u32.
const UPDATE_ROW: u8 = 7;

/// What a refusal's code means, in words, for the codes the server's code
/// names; `None` for any other.
pub fn refusal_words(code: u16) -> Option<&'static str> {
    Some(match code {
        2 => "the pet's item is not there",
        3 => "there is no such pet",
        4 => "the pet is too far",
        0x189c => "the pet is busy fetching",
        0x18b4 => "the pet's bag is full",
        0x18b5 => "the character's bag is full",
        0x440d => "a pet cannot be put away in a fight",
        0x4411 => "a pet cannot be put away while the character is dead",
        _ => return None,
    })
}

fn order(pet: u32, command: u8) -> Vec<u8> {
    let mut out = pet.to_le_bytes().to_vec();
    out.push(command);
    out
}

/// The order to attack the monster `target`.
pub fn attack_order(pet: u32, target: u32) -> Vec<u8> {
    let mut out = order(pet, command::ATTACK);
    out.extend_from_slice(&target.to_le_bytes());
    out
}

/// The order to fetch the item `item` from the ground.
pub fn pick_order(pet: u32, item: u32) -> Vec<u8> {
    let mut out = order(pet, command::PICK);
    out.extend_from_slice(&item.to_le_bytes());
    out
}

/// The order to follow.
pub fn follow_order(pet: u32) -> Vec<u8> {
    order(pet, command::FOLLOW)
}

/// The request to put a pet back into its item.
pub fn recall_request(pet: u32) -> Vec<u8> {
    pet.to_le_bytes().to_vec()
}

/// A pet's data, as far as it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Data {
    /// The pet's id.
    pub uid: u32,
    /// Its row in the object table.
    pub ref_id: u32,
    /// Its health.
    pub hp: u32,
    /// Its kind, when the caller knew it. The fields below are read only
    /// then.
    pub kind: Option<u8>,
    /// Its level, for a pet that grows.
    pub level: Option<u8>,
    /// Its hunger gauge, for a pet that grows.
    pub hunger: Option<u16>,
    /// Its name, for a pet that has one.
    pub name: Option<String>,
    /// The bag slot of its item, when the data could be read that far.
    pub item_slot: Option<u8>,
}

/// Decodes [`op::DATA`]. `kind_of` gives the fourth type id of an object
/// row, from the game's tables.
pub fn decode_data(data: &[u8], kind_of: impl Fn(u32) -> Option<u8>) -> Result<Data, CodecError> {
    let mut r = Reader::new(data);
    let uid = r.u32("the pet")?;
    let ref_id = r.u32("the pet's row")?;
    let hp = r.u32("the pet's health")?;
    r.u32("the pet's mana")?;
    let mut out = Data {
        uid,
        ref_id,
        hp,
        kind: kind_of(ref_id),
        level: None,
        hunger: None,
        name: None,
        item_slot: None,
    };
    let Some(kind) = out.kind else {
        return Ok(out);
    };
    let pet = kind == kind::GROWTH || kind == kind::ABILITY;
    if kind == kind::GROWTH {
        r.u64("the pet's experience")?;
        out.level = Some(r.u8("the pet's level")?);
        out.hunger = Some(r.u16("the pet's hunger")?);
    }
    if pet {
        r.u32("the pet's setting")?;
        let name = r.string("the pet's name")?;
        out.name = (!name.is_empty()).then_some(name);
    }
    // The bag: its size, and when it has one, how many items it holds.
    if r.u8("the size of the pet's bag")? > 0 && r.u8("the number of items")? > 0 {
        return Ok(out);
    }
    if pet || kind == kind::TRANSPORT {
        r.u32("the pet's owner")?;
    }
    if pet {
        let slot = r.u8("the slot of the pet's item")?;
        out.item_slot = slot.checked_sub(SLOT_BASE);
    }
    Ok(out)
}

/// Decodes [`op::UPDATE`] when it says a pet left its owner: the pet's id.
/// `None` for the other kinds of update, which are not read.
pub fn decode_removed(data: &[u8]) -> Result<Option<u32>, CodecError> {
    let mut r = Reader::new(data);
    let uid = r.u32("the pet")?;
    Ok((r.u8("the update's kind")? == UPDATE_REMOVED).then_some(uid))
}

/// What a [`op::UPDATE`] says, as far as it is read (OpenSRO's
/// `server/internal/cos/wire.go`, the update's kinds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Update {
    /// The pet left its owner.
    Removed,
    /// A growing pet's hunger gauge.
    Hunger(u16),
    /// A growing pet's row, which changes as it levels.
    Row(u32),
    /// Another kind, not read.
    Other,
}

/// Decodes [`op::UPDATE`]: the pet's id and what changed.
pub fn decode_update(data: &[u8]) -> Result<(u32, Update), CodecError> {
    let mut r = Reader::new(data);
    let uid = r.u32("the pet")?;
    let update = match r.u8("the update's kind")? {
        UPDATE_REMOVED => Update::Removed,
        UPDATE_HUNGER => Update::Hunger(r.u16("the pet's hunger")?),
        UPDATE_ROW => Update::Row(r.u32("the pet's row")?),
        _ => Update::Other,
    };
    Ok((uid, update))
}

/// Decodes [`op::ITEM_STATE`] when it is a pet item's state: the bag slot
/// and one of [`item_state`]'s numbers. `None` for another field.
pub fn decode_item_state(data: &[u8]) -> Option<(u8, u8)> {
    match *data {
        [slot, FIELD_PET_STATE, state] => Some((slot.checked_sub(SLOT_BASE)?, state)),
        _ => None,
    }
}

/// What came of an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ack {
    /// The pet fetched the item.
    Picked {
        /// The pet.
        pet: u32,
        /// The item, by its id on the ground.
        item: u32,
    },
    /// The pet could not fetch the item.
    PickRefused {
        /// The pet.
        pet: u32,
        /// The item.
        item: u32,
        /// Why.
        code: u16,
    },
    /// The pet could not attack.
    AttackRefused {
        /// The pet.
        pet: u32,
        /// Why.
        code: u16,
    },
}

/// Decodes [`op::COMMAND_ACK`]. `None` for an answer this module does not
/// read.
pub fn decode_ack(data: &[u8]) -> Result<Option<Ack>, CodecError> {
    let mut r = Reader::new(data);
    let ok = r.u8("the result")?;
    let about = r.u8("the order")?;
    Ok(match (ok, about) {
        (1, command::PICK) => Some(Ack::Picked {
            pet: r.u32("the pet")?,
            item: r.u32("the item")?,
        }),
        (2, command::PICK) => {
            let code = r.u16("the code")?;
            Some(Ack::PickRefused {
                pet: r.u32("the pet")?,
                item: r.u32("the item")?,
                code,
            })
        }
        (2, command::ATTACK) => {
            let code = r.u16("the code")?;
            Some(Ack::AttackRefused {
                pet: r.u32("the pet")?,
                code,
            })
        }
        _ => None,
    })
}

/// Decodes [`op::RECALL_ACK`]: the refusal's code.
pub fn decode_recall_refusal(data: &[u8]) -> Result<u16, CodecError> {
    let mut r = Reader::new(data);
    r.u8("the result")?;
    let code = r.u16("the code")?;
    r.finish()?;
    Ok(code)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::codec::put_string;

    /// The bytes of a pet's data with an empty bag of `bag` slots, as the
    /// server writes them.
    pub(crate) fn data_bytes(
        uid: u32,
        ref_id: u32,
        kind: u8,
        hp: u32,
        name: &str,
        bag: u8,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        for v in [uid, ref_id, hp, 0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let pet = kind == kind::GROWTH || kind == kind::ABILITY;
        if kind == kind::GROWTH {
            out.extend_from_slice(&900_u64.to_le_bytes());
            out.push(7);
            out.extend_from_slice(&5000_u16.to_le_bytes());
        }
        if pet {
            out.extend_from_slice(&1_u32.to_le_bytes());
            put_string(&mut out, name).unwrap();
        }
        out.push(bag);
        if bag > 0 {
            out.push(0);
        }
        if pet || kind == kind::TRANSPORT {
            out.extend_from_slice(&42_u32.to_le_bytes());
        }
        if pet {
            out.push(SLOT_BASE + 3);
        }
        out
    }

    #[test]
    fn writes_the_orders() {
        assert_eq!(attack_order(5, 9), [5, 0, 0, 0, 2, 9, 0, 0, 0]);
        assert_eq!(pick_order(5, 9), [5, 0, 0, 0, 8, 9, 0, 0, 0]);
        assert_eq!(follow_order(5), [5, 0, 0, 0, 9]);
        assert_eq!(recall_request(5), [5, 0, 0, 0]);
    }

    #[test]
    fn reads_a_pets_data_by_its_kind() {
        let kind_of = |kind: u8| move |_ref: u32| Some(kind);
        let wolf = decode_data(
            &data_bytes(70, 11, kind::GROWTH, 300, "Fang", 0),
            kind_of(kind::GROWTH),
        )
        .unwrap();
        assert_eq!(
            wolf,
            Data {
                uid: 70,
                ref_id: 11,
                hp: 300,
                kind: Some(kind::GROWTH),
                level: Some(7),
                hunger: Some(5_000),
                name: Some("Fang".to_owned()),
                item_slot: Some(3),
            }
        );
        // A picking pet has no level, and one never named has no name.
        let rabbit = decode_data(
            &data_bytes(71, 12, kind::ABILITY, 50, "", 28),
            kind_of(kind::ABILITY),
        )
        .unwrap();
        assert_eq!(
            (rabbit.level, rabbit.name, rabbit.item_slot),
            (None, None, Some(3))
        );
        // A ride has neither, nor an item.
        let horse = decode_data(
            &data_bytes(72, 13, kind::RIDE, 800, "", 0),
            kind_of(kind::RIDE),
        )
        .unwrap();
        assert_eq!((horse.hp, horse.name, horse.item_slot), (800, None, None));
        // With items in the bag the reading stops at the bag.
        let mut full = data_bytes(71, 12, kind::ABILITY, 50, "Bun", 28);
        let at = full.len() - 6;
        full[at] = 2;
        let read = decode_data(&full, kind_of(kind::ABILITY)).unwrap();
        assert_eq!((read.name.as_deref(), read.item_slot), (Some("Bun"), None));
        // Without the tables only the head is read.
        let head =
            decode_data(&data_bytes(70, 11, kind::GROWTH, 300, "Fang", 0), |_| None).unwrap();
        assert_eq!(
            (head.uid, head.hp, head.kind, head.level),
            (70, 300, None, None)
        );
        assert!(decode_data(&[1, 2, 3], |_| None).is_err());
    }

    #[test]
    fn reads_a_pets_updates() {
        assert_eq!(
            decode_update(&[70, 0, 0, 0, 1]).unwrap(),
            (70, Update::Removed)
        );
        assert_eq!(
            decode_update(&[70, 0, 0, 0, 4, 0x10, 0x27]).unwrap(),
            (70, Update::Hunger(10_000))
        );
        assert_eq!(
            decode_update(&[70, 0, 0, 0, 7, 9, 1, 0, 0]).unwrap(),
            (70, Update::Row(265))
        );
        assert_eq!(
            decode_update(&[70, 0, 0, 0, 5, 0, 0]).unwrap(),
            (70, Update::Other)
        );
        assert!(decode_update(&[70, 0, 0, 0, 4, 1]).is_err());
    }

    #[test]
    fn reads_the_other_messages() {
        assert_eq!(decode_removed(&[70, 0, 0, 0, 1]).unwrap(), Some(70));
        assert_eq!(decode_removed(&[70, 0, 0, 0, 4, 9, 9]).unwrap(), None);
        assert!(decode_removed(&[70, 0]).is_err());
        assert_eq!(
            decode_item_state(&[SLOT_BASE + 3, 0x40, item_state::SUMMONED]),
            Some((3, 2))
        );
        // Another field of an item, and a slot that is no bag slot.
        assert_eq!(decode_item_state(&[SLOT_BASE + 3, 0x80, 1, 0, 0, 0]), None);
        assert_eq!(decode_item_state(&[2, 0x40, 2]), None);
        assert_eq!(
            decode_ack(&[1, 8, 70, 0, 0, 0, 9, 0, 0, 0]).unwrap(),
            Some(Ack::Picked { pet: 70, item: 9 })
        );
        assert_eq!(
            decode_ack(&[2, 8, 0x9c, 0x18, 70, 0, 0, 0, 9, 0, 0, 0]).unwrap(),
            Some(Ack::PickRefused {
                pet: 70,
                item: 9,
                code: 0x189c
            })
        );
        assert_eq!(
            decode_ack(&[2, 2, 3, 0, 70, 0, 0, 0]).unwrap(),
            Some(Ack::AttackRefused { pet: 70, code: 3 })
        );
        assert_eq!(decode_ack(&[1, 5, 0, 0]).unwrap(), None);
        assert!(decode_ack(&[1, 8, 70]).is_err());
        assert_eq!(decode_recall_refusal(&[2, 4, 0]).unwrap(), 4);
        assert_eq!(refusal_words(4), Some("the pet is too far"));
        assert_eq!(refusal_words(0x7777), None);
    }
}
