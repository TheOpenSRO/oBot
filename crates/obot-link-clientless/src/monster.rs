//! Monsters: OpenSRO's own messages about them.
//!
//! Everything here is from OpenSRO's server code (`server/internal/session`):
//! `combat.go` (the list record, the spawn push, damage, death),
//! `monsterlist.go` (the request's capability byte and the paging),
//! `monstermove.go` (a leg and the motion list) and `aoi.go` (who is sent
//! what, and the message for a monster that leaves the view).
//!
//! What that code says, in short:
//!
//! - A client asks for the monsters around it with [`op::LIST_REQUEST`]. The
//!   answer is the whole truth of its view: one [`op::LIST_RESULT`], or
//!   several pages when the request said it can gather them.
//! - After that the server keeps the view itself. A monster that comes into
//!   it arrives as [`op::SPAWNED`], one that walks out of it is named in
//!   [`op::LEFT`].
//! - A monster's id is in a number space of its own: a monster and a
//!   character can have the same number (an attack says which one it means
//!   with a separate byte).
//! - A monster's position is in the frame the server named at the entry,
//!   as the character's own is: no region is sent with it.
//! - A dead monster is taken out of the server's table at once, and a
//!   respawn is a new monster with a new id.

use crate::codec::{CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: list the monsters in view. One capability byte.
    pub const LIST_REQUEST: u16 = 0x0065;
    /// Server to client: the list, or one page of it.
    pub const LIST_RESULT: u16 = 0x0066;
    /// Server to client: one monster's new leg.
    pub const MOVED: u16 = 0x007c;
    /// Server to client: a monster came into view. The list's record, then
    /// an `f32` heading.
    pub const SPAWNED: u16 = 0x007e;
    /// Server to client: the legs of the monsters just listed.
    pub const MOTION_LIST: u16 = 0x007f;
    /// Server to client: monsters that left the view, alive.
    pub const LEFT: u16 = 0x00b5;
    /// Server to client: a monster was hit.
    pub const DAMAGED: u16 = 0x0062;
    /// Server to client: a monster died.
    pub const DIED: u16 = 0x0063;
}

/// Capability bit: the client gathers a paged list.
pub const LIST_FLAG_PAGED: u8 = 0x01;
/// Capability bit: the client reads the party flag in the rank word.
pub const LIST_FLAG_PARTY: u8 = 0x02;
/// Capability bit: the client reads the body byte in the rank word.
pub const LIST_FLAG_BODY: u8 = 0x04;

/// Bit of the rank word that marks a party monster.
const RANK_PARTY_BIT: u32 = 0x100;
/// Bit of the rank word that says its third byte is the body byte.
const RANK_BODY_BIT: u32 = 0x200;

/// The list request: the capability byte with all three bits, as OpenSRO's
/// own client sends it.
pub fn list_request() -> Vec<u8> {
    vec![LIST_FLAG_PAGED | LIST_FLAG_PARTY | LIST_FLAG_BODY]
}

/// One monster as the list and the spawn push carry it.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// Its id, in the monsters' own number space.
    pub id: i64,
    /// Its display name, which may be empty.
    pub name: String,
    /// Its species' key in the game's object table.
    pub code_name: String,
    /// East, in the entry's frame.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// North, in the entry's frame.
    pub z: f32,
    /// Its full health.
    pub max_hp: i32,
    /// Its health now.
    pub hp: i32,
    /// Its level, 0 when the server does not know it.
    pub level: i32,
    /// Its rank: the low byte of the rank word.
    pub rank: u8,
    /// Whether it is a party monster.
    pub party: bool,
    /// Its body byte, when the record carries one.
    pub body: Option<u8>,
}

fn snapshot(r: &mut Reader<'_>) -> Result<Snapshot, CodecError> {
    let id = r.i64("a monster's id")?;
    let name = r.string("a monster's name")?;
    let code_name = r.string("a monster's code name")?;
    let x = r.f32("a monster's x")?;
    let y = r.f32("a monster's y")?;
    let z = r.f32("a monster's z")?;
    let max_hp = r.i32("a monster's full health")?;
    let hp = r.i32("a monster's health")?;
    let level = r.i32("a monster's level")?;
    let word = r.u32("a monster's rank word")?;
    Ok(Snapshot {
        id,
        name,
        code_name,
        x,
        y,
        z,
        max_hp,
        hp,
        level,
        rank: (word & 0xff) as u8,
        party: word & RANK_PARTY_BIT != 0,
        body: (word & RANK_BODY_BIT != 0).then_some((word >> 16) as u8),
    })
}

/// One [`op::LIST_RESULT`].
#[derive(Debug, Clone, PartialEq)]
pub struct ListPage {
    /// Why the server refused, empty when it did not. A refusal carries no
    /// monsters.
    pub error: String,
    /// The monsters of this page.
    pub monsters: Vec<Snapshot>,
    /// This page's number, from 0.
    pub page: u16,
    /// How many pages the list has: 1 for a list sent whole, which carries
    /// no page numbers.
    pub pages: u16,
}

/// Decodes an [`op::LIST_RESULT`].
pub fn decode_list_page(data: &[u8]) -> Result<ListPage, CodecError> {
    let mut r = Reader::new(data);
    let error = r.string("the list's error")?;
    if !error.is_empty() {
        return Ok(ListPage {
            error,
            monsters: Vec::new(),
            page: 0,
            pages: 1,
        });
    }
    let count = r.u16("the monster count")?;
    let mut monsters = Vec::new();
    for _ in 0..count {
        monsters.push(snapshot(&mut r)?);
    }
    // The page numbers follow only when the list has more than one page.
    let (page, pages) = if r.rest().len() >= 4 {
        (r.u16("the page")?, r.u16("the page count")?)
    } else {
        (0, 1)
    };
    Ok(ListPage {
        error,
        monsters,
        page,
        pages,
    })
}

/// Decodes an [`op::SPAWNED`]: the monster, and the way it faces in radians
/// from east toward north.
pub fn decode_spawned(data: &[u8]) -> Result<(Snapshot, f32), CodecError> {
    let mut r = Reader::new(data);
    let monster = snapshot(&mut r)?;
    let heading = r.f32("the heading")?;
    Ok((monster, heading))
}

/// An [`op::MOVED`]: a monster walks from one point to another. A
/// destination equal to the start is a stop there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moved {
    /// The monster.
    pub id: i64,
    /// Where the server had it when it issued the leg: east.
    pub x: f32,
    /// And north.
    pub z: f32,
    /// Where it goes: east.
    pub dest_x: f32,
    /// And north.
    pub dest_z: f32,
    /// Its speed on this leg, in world units a second.
    pub speed: f32,
    /// 0 walking, 1 running.
    pub mode: u8,
}

/// Decodes an [`op::MOVED`].
pub fn decode_moved(data: &[u8]) -> Result<Moved, CodecError> {
    let mut r = Reader::new(data);
    Ok(Moved {
        id: r.i64("the monster's id")?,
        x: r.f32("the leg's x")?,
        z: r.f32("the leg's z")?,
        dest_x: r.f32("the leg's destination x")?,
        dest_z: r.f32("the leg's destination z")?,
        speed: r.f32("the leg's speed")?,
        mode: r.u8("the leg's mode")?,
    })
}

/// One entry of an [`op::MOTION_LIST`]: a listed monster's current leg. It
/// has no start: the list sent just before says where the monster is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// The monster.
    pub id: i64,
    /// Where it goes: east.
    pub dest_x: f32,
    /// And north.
    pub dest_z: f32,
    /// Its speed, in world units a second.
    pub speed: f32,
    /// 0 walking, 1 running.
    pub mode: u8,
}

/// Decodes an [`op::MOTION_LIST`]. A list cut short gives the whole entries
/// before the cut together with the error, as OpenSRO's client reads it.
pub fn decode_motion_list(data: &[u8]) -> (Vec<Motion>, Option<CodecError>) {
    let mut r = Reader::new(data);
    let mut entries = Vec::new();
    let count = match r.u16("the motion count") {
        Ok(count) => count,
        Err(e) => return (entries, Some(e)),
    };
    for _ in 0..count {
        let entry = (|| {
            Ok(Motion {
                id: r.i64("a motion's monster")?,
                dest_x: r.f32("a motion's destination x")?,
                dest_z: r.f32("a motion's destination z")?,
                speed: r.f32("a motion's speed")?,
                mode: r.u8("a motion's mode")?,
            })
        })();
        match entry {
            Ok(entry) => entries.push(entry),
            Err(e) => return (entries, Some(e)),
        }
    }
    (entries, None)
}

/// Decodes an [`op::LEFT`]: the ids of the monsters that left the view.
pub fn decode_left(data: &[u8]) -> Result<Vec<i64>, CodecError> {
    let mut r = Reader::new(data);
    let count = r.u16("the count of monsters that left")?;
    let mut ids = Vec::new();
    for _ in 0..count {
        ids.push(r.i64("a monster that left")?);
    }
    Ok(ids)
}

/// An [`op::DAMAGED`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Damaged {
    /// The monster.
    pub id: i64,
    /// What the blow took.
    pub damage: i32,
    /// The health it has left.
    pub remaining_hp: i32,
}

/// Decodes an [`op::DAMAGED`].
pub fn decode_damaged(data: &[u8]) -> Result<Damaged, CodecError> {
    let mut r = Reader::new(data);
    Ok(Damaged {
        id: r.i64("the monster's id")?,
        damage: r.i32("the damage")?,
        remaining_hp: r.i32("the remaining health")?,
    })
}

/// Decodes an [`op::DIED`]: the monster's id.
pub fn decode_died(data: &[u8]) -> Result<i64, CodecError> {
    Reader::new(data).i64("the monster's id")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A list record as the server writes it: one argument a field.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn snapshot_bytes(
        id: i64,
        name: &str,
        code_name: &str,
        at: (f32, f32, f32),
        max_hp: i32,
        hp: i32,
        level: i32,
        rank_word: u32,
    ) -> Vec<u8> {
        let mut out = id.to_le_bytes().to_vec();
        for s in [name, code_name] {
            out.extend_from_slice(&(s.len() as u16).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        for f in [at.0, at.1, at.2] {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for v in [max_hp, hp, level] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&rank_word.to_le_bytes());
        out
    }

    /// A list result without an error; `pages` adds the page numbers.
    pub(crate) fn list_page(records: &[Vec<u8>], pages: Option<(u16, u16)>) -> Vec<u8> {
        let mut out = vec![0, 0];
        out.extend_from_slice(&(records.len() as u16).to_le_bytes());
        for record in records {
            out.extend_from_slice(record);
        }
        if let Some((page, of)) = pages {
            out.extend_from_slice(&page.to_le_bytes());
            out.extend_from_slice(&of.to_le_bytes());
        }
        out
    }

    /// A leg.
    pub(crate) fn moved_bytes(
        id: i64,
        from: (f32, f32),
        to: (f32, f32),
        speed: f32,
        mode: u8,
    ) -> Vec<u8> {
        let mut out = id.to_le_bytes().to_vec();
        for f in [from.0, from.1, to.0, to.1, speed] {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out.push(mode);
        out
    }

    /// A motion list.
    pub(crate) fn motion_bytes(entries: &[(i64, (f32, f32), f32, u8)]) -> Vec<u8> {
        let mut out = (entries.len() as u16).to_le_bytes().to_vec();
        for (id, to, speed, mode) in entries {
            out.extend_from_slice(&id.to_le_bytes());
            for f in [to.0, to.1, *speed] {
                out.extend_from_slice(&f.to_le_bytes());
            }
            out.push(*mode);
        }
        out
    }

    #[test]
    fn the_request_is_the_capability_byte() {
        assert_eq!(list_request(), [0x07]);
    }

    #[test]
    fn reads_a_list_sent_whole() {
        let a = snapshot_bytes(5, "Wolf", "MOB_WOLF", (1.0, 2.0, 3.0), 100, 60, 4, 0);
        let b = snapshot_bytes(
            6,
            "",
            "MOB_BEAR",
            (-1.5, 0.0, 9.0),
            900,
            900,
            12,
            0x0007_0304,
        );
        let page = decode_list_page(&list_page(&[a, b], None)).unwrap();
        assert_eq!((page.page, page.pages), (0, 1));
        assert_eq!(page.error, "");
        assert_eq!(
            page.monsters[0],
            Snapshot {
                id: 5,
                name: "Wolf".to_owned(),
                code_name: "MOB_WOLF".to_owned(),
                x: 1.0,
                y: 2.0,
                z: 3.0,
                max_hp: 100,
                hp: 60,
                level: 4,
                rank: 0,
                party: false,
                body: None,
            }
        );
        let bear = &page.monsters[1];
        assert_eq!((bear.rank, bear.party, bear.body), (4, true, Some(7)));
        assert_eq!((bear.name.as_str(), bear.x), ("", -1.5));
    }

    #[test]
    fn reads_a_page_and_its_numbers() {
        let a = snapshot_bytes(5, "Wolf", "MOB_WOLF", (1.0, 2.0, 3.0), 100, 60, 4, 0);
        let page = decode_list_page(&list_page(&[a], Some((2, 3)))).unwrap();
        assert_eq!((page.page, page.pages, page.monsters.len()), (2, 3, 1));
        let empty = decode_list_page(&list_page(&[], None)).unwrap();
        assert_eq!((empty.page, empty.pages, empty.monsters.len()), (0, 1, 0));
    }

    #[test]
    fn a_refusal_has_its_reason_and_no_monsters() {
        let mut data = 16u16.to_le_bytes().to_vec();
        data.extend_from_slice(b"not in the world");
        let page = decode_list_page(&data).unwrap();
        assert_eq!(page.error, "not in the world");
        assert!(page.monsters.is_empty());
    }

    #[test]
    fn a_record_cut_short_is_an_error() {
        let a = snapshot_bytes(5, "Wolf", "MOB_WOLF", (1.0, 2.0, 3.0), 100, 60, 4, 0);
        let whole = list_page(&[a], None);
        for cut in 3..whole.len() {
            assert!(decode_list_page(&whole[..cut]).is_err(), "cut at {cut}");
        }
    }

    #[test]
    fn reads_a_spawn_push() {
        let mut data = snapshot_bytes(9, "Wolf", "MOB_WOLF", (1.0, 2.0, 3.0), 100, 100, 4, 1);
        data.extend_from_slice(&1.5f32.to_le_bytes());
        let (monster, heading) = decode_spawned(&data).unwrap();
        assert_eq!((monster.id, monster.rank, heading), (9, 1, 1.5));
        assert!(decode_spawned(&data[..data.len() - 1]).is_err());
    }

    #[test]
    fn reads_a_leg() {
        let data = moved_bytes(9, (1.0, 2.0), (3.0, 4.0), 16.0, 1);
        assert_eq!(data.len(), 29);
        assert_eq!(
            decode_moved(&data).unwrap(),
            Moved {
                id: 9,
                x: 1.0,
                z: 2.0,
                dest_x: 3.0,
                dest_z: 4.0,
                speed: 16.0,
                mode: 1,
            }
        );
        assert!(decode_moved(&data[..28]).is_err());
    }

    #[test]
    fn a_motion_list_cut_short_keeps_its_whole_entries() {
        let data = motion_bytes(&[(1, (3.0, 4.0), 16.0, 0), (2, (5.0, 6.0), 50.0, 1)]);
        assert_eq!(data.len(), 2 + 2 * 21);
        let (entries, error) = decode_motion_list(&data);
        assert!(error.is_none());
        assert_eq!(
            entries[1],
            Motion {
                id: 2,
                dest_x: 5.0,
                dest_z: 6.0,
                speed: 50.0,
                mode: 1,
            }
        );
        let (entries, error) = decode_motion_list(&data[..data.len() - 1]);
        assert_eq!(entries.len(), 1);
        assert!(error.is_some());
        let (entries, error) = decode_motion_list(&[1]);
        assert!(entries.is_empty() && error.is_some());
    }

    #[test]
    fn reads_who_left_and_refuses_a_short_list() {
        let mut data = 2u16.to_le_bytes().to_vec();
        data.extend_from_slice(&7i64.to_le_bytes());
        data.extend_from_slice(&(-3i64).to_le_bytes());
        assert_eq!(decode_left(&data).unwrap(), [7, -3]);
        assert!(decode_left(&data[..data.len() - 1]).is_err());
    }

    #[test]
    fn reads_damage_and_death() {
        let mut data = 7i64.to_le_bytes().to_vec();
        data.extend_from_slice(&30i32.to_le_bytes());
        data.extend_from_slice(&70i32.to_le_bytes());
        assert_eq!(
            decode_damaged(&data).unwrap(),
            Damaged {
                id: 7,
                damage: 30,
                remaining_hp: 70,
            }
        );
        assert!(decode_damaged(&data[..15]).is_err());
        assert_eq!(decode_died(&data[..8]).unwrap(), 7);
        assert!(decode_died(&data[..7]).is_err());
    }
}
