//! The spawn messages: the bodies that come into view and leave it.
//!
//! Written from OpenSRO's server code and documents:
//! `server/internal/npcspawn/wire.go` (the messages, the group's framing and
//! an NPC's record), `server/internal/pcspawn/pcspawn.go` (a player's
//! record), `docs/protocol/pc_spawn.md` and `docs/protocol/npc_spawn.md`
//! (which record a reference id means, and the item rules), and OpenSRO's
//! client, `client/scripts/net/user_spawn.gd` (how a reader applies those
//! rules).
//!
//! A record does not say how long it is, and a group's records follow each
//! other with nothing between them. What a record holds depends on what its
//! reference id is, and for a player on what each worn item is, and only
//! the game's tables say that. So this module reads nothing without a
//! [`RefTypes`]: the tables of the player's own game files (`obot-data`).
//!
//! Records read today: a player's and an NPC's. A record of any other kind
//! ends the reading of its message, because where it ends is not known.

use std::fmt;

use crate::codec::{CodecError, Reader};
use crate::movement::REGION_DUNGEON_BIT;

/// Opcodes.
pub mod op {
    /// Server to client: one body appeared. A record, then a spawn type
    /// byte.
    pub const SINGLE_SPAWN: u16 = 0x3015;
    /// Server to client: one body is gone. Its object id.
    pub const SINGLE_DESPAWN: u16 = 0x3016;
    /// Server to client: a group starts. Its kind and its count.
    pub const GROUP_BEGIN: u16 = 0x3017;
    /// Server to client: the group is complete. Empty.
    pub const GROUP_END: u16 = 0x3018;
    /// Server to client: a piece of the group's body.
    pub const GROUP_DATA: u16 = 0x3019;
}

/// A group's kind byte: its body is spawn records.
pub const GROUP_SPAWN: u8 = 1;
/// A group's kind byte: its body is object ids to remove.
pub const GROUP_DESPAWN: u8 = 2;

/// The job state of a character wearing no job suit (`pcspawn.go`,
/// `JobStateNone`). The record's guild block is present only in this state.
pub const JOB_STATE_NONE: u8 = 4;

/// What the game's tables say of a reference id: its four type ids.
pub trait RefTypes {
    /// The type ids of an object (a body), or `None` when the table has no
    /// such row.
    fn object(&self, ref_id: u32) -> Option<[u8; 4]>;
    /// The type ids of an item, or `None` when the table has no such row.
    fn item(&self, ref_id: u32) -> Option<[u8; 4]>;
    /// The key of an object in the game's table, its code name, when the
    /// table is at hand. An NPC whose record carries no name is told by
    /// this key.
    fn object_key(&self, _ref_id: u32) -> Option<String> {
        None
    }
    /// A body's most health in the game's table, when the table is at
    /// hand and says it.
    fn object_max_hp(&self, _ref_id: u32) -> Option<u32> {
        None
    }
}

/// Which record a reference id's type ids mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordClass {
    /// A player's character.
    Player,
    /// An NPC.
    Npc,
}

impl RecordClass {
    /// The record an object's type ids mean, for the kinds this module
    /// reads.
    ///
    /// - 1/2/2/x is an NPC's: READ by OpenSRO from the game
    ///   (`docs/protocol/npc_spawn.md`, "The class").
    /// - 1/1/x/x is a player's. The game makes the object from the
    ///   reference id's type ids (`docs/protocol/pc_spawn.md`, "Which class
    ///   a record is"), and a player's reference id is its body. That the
    ///   bodies are the 1/1 rows is MEASURED, not read: a real object table
    ///   holds 52 rows of 1/1, the number of bodies OpenSRO's server says a
    ///   character can be made from.
    pub fn of(type_ids: [u8; 4]) -> Option<RecordClass> {
        match type_ids {
            [1, 1, _, _] => Some(RecordClass::Player),
            [1, 2, 2, _] => Some(RecordClass::Npc),
            _ => None,
        }
    }
}

/// Why a spawn message could not be read to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnError {
    /// The bytes did not match the layout.
    Codec(CodecError),
    /// The object table has no row for a record's reference id.
    UnknownRef(u32),
    /// The record is of a kind this module does not read.
    UnreadClass {
        /// The record's reference id.
        ref_id: u32,
        /// Its type ids.
        type_ids: [u8; 4],
    },
    /// The record carries a part OpenSRO's server does not write and whose
    /// layout is therefore not known here.
    UnreadPart(&'static str),
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpawnError::Codec(e) => write!(f, "{e}"),
            SpawnError::UnknownRef(id) => {
                write!(f, "the object table has no row for reference id {id}")
            }
            SpawnError::UnreadClass { ref_id, type_ids } => {
                let [a, b, c, d] = type_ids;
                write!(
                    f,
                    "reference id {ref_id} is of type {a}/{b}/{c}/{d}, whose record is not read yet"
                )
            }
            SpawnError::UnreadPart(what) => {
                write!(f, "the record carries {what}, which is not read")
            }
        }
    }
}

impl std::error::Error for SpawnError {}

impl From<CodecError> for SpawnError {
    fn from(e: CodecError) -> Self {
        SpawnError::Codec(e)
    }
}

/// Where a record's body is and what its mover is doing: the part every
/// character record shares.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    /// The object id.
    pub uid: u32,
    /// The region the coordinates are local to.
    pub region: u16,
    /// Region-local x.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// Region-local z.
    pub z: f32,
    /// The wire angle it faces.
    pub angle: u16,
    /// What it is doing.
    pub mover: Mover,
    /// The life state byte: 1 is alive.
    pub life: u8,
    /// The motion state byte: 0 stand, 2 walk, 3 run, 4 sit.
    pub motion: u8,
    /// The walk speed.
    pub walk_speed: f32,
    /// The run speed.
    pub run_speed: f32,
}

/// The mover block of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mover {
    /// No destination.
    Still {
        /// The run flag byte.
        run_flag: u8,
        /// The command byte: non-zero while a run along a heading steps.
        command: u8,
        /// The mover's angle.
        angle: u16,
    },
    /// Walking to a point of a field region.
    ToField {
        /// The run flag byte.
        run_flag: u8,
        /// The destination's region.
        region: u16,
        /// Region-local x.
        x: i16,
        /// Height.
        y: i16,
        /// Region-local z.
        z: i16,
    },
    /// Walking to a point of a dungeon.
    ToDungeon {
        /// The run flag byte.
        run_flag: u8,
        /// The destination's region word.
        region: u16,
        /// Dungeon x.
        x: i32,
        /// Dungeon y.
        y: i32,
        /// Dungeon z.
        z: i32,
    },
}

/// One worn item of a player's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WornItem {
    /// The item's reference id.
    pub ref_id: u32,
    /// Its plus, when the record carries one for it.
    pub plus: Option<u8>,
}

/// The guild block of a player's record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuildBlock {
    /// The guild's id; 0 for none.
    pub guild_id: u32,
    /// The member's grant name.
    pub nickname: String,
    /// The guild crest's revision.
    pub crest_rev: u32,
    /// The union's id; 0 for none.
    pub union_id: u32,
    /// The union crest's revision.
    pub union_crest_rev: u32,
    /// Whether the guild is at war (the wire's byte is 0 while it is).
    pub at_war: bool,
    /// The fortress role byte.
    pub fortress_role: u8,
}

/// A player's spawn record.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerRecord {
    /// The body's reference id.
    pub ref_id: u32,
    /// The scale byte.
    pub scale: u8,
    /// The worn items, in equip slot order.
    pub items: Vec<WornItem>,
    /// The avatar items.
    pub avatars: Vec<WornItem>,
    /// Where it is and what it is doing.
    pub body: Body,
    /// The character's name.
    pub name: String,
    /// The object id of what it rides, when it rides.
    pub mount_uid: Option<u32>,
    /// The interaction mode byte: 4 is an open stall.
    pub interact_mode: u8,
    /// The guild's name; empty for none.
    pub guild_name: String,
    /// The job state the worn items give: 1 to 3, or [`JOB_STATE_NONE`].
    pub job_state: u8,
    /// The guild block, present when the job state is [`JOB_STATE_NONE`].
    pub guild: Option<GuildBlock>,
    /// The stall's name, when a stall is open.
    pub stall_name: Option<String>,
}

/// An NPC's spawn record.
#[derive(Debug, Clone, PartialEq)]
pub struct NpcRecord {
    /// The NPC's reference id.
    pub ref_id: u32,
    /// Where it is and what it is doing.
    pub body: Body,
    /// The flags byte of the record's last block.
    pub flags: u8,
    /// Its name, when the flags say the record carries one.
    pub name: Option<String>,
    /// Its interaction bytes, when the flags say the record carries them.
    pub interactions: Vec<u8>,
}

/// One spawn record.
#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    /// A player's.
    Player(PlayerRecord),
    /// An NPC's.
    Npc(NpcRecord),
}

impl Record {
    /// The part every record shares.
    pub fn body(&self) -> &Body {
        match self {
            Record::Player(p) => &p.body,
            Record::Npc(n) => &n.body,
        }
    }
}

/// Reads one record from the front of `r`.
pub fn decode_record(r: &mut Reader<'_>, types: &dyn RefTypes) -> Result<Record, SpawnError> {
    let ref_id = r.u32("a record's reference id")?;
    let type_ids = types.object(ref_id).ok_or(SpawnError::UnknownRef(ref_id))?;
    match RecordClass::of(type_ids) {
        Some(RecordClass::Player) => decode_player(r, ref_id, types).map(Record::Player),
        Some(RecordClass::Npc) => decode_npc(r, ref_id).map(Record::Npc),
        None => Err(SpawnError::UnreadClass { ref_id, type_ids }),
    }
}

/// The object id, the position, the mover, the stance bytes and the speeds
/// (`pcspawn.go` and `npcspawn/wire.go` write the same run of fields, from
/// the same functions of the game), then the buff count, which OpenSRO
/// always writes as 0.
fn decode_body(r: &mut Reader<'_>) -> Result<Body, SpawnError> {
    let uid = r.u32("the object id")?;
    let region = r.u16("the region")?;
    let x = r.f32("x")?;
    let y = r.f32("y")?;
    let z = r.f32("z")?;
    let angle = r.u16("the angle")?;
    let has_destination = r.u8("the mover's destination flag")? != 0;
    let run_flag = r.u8("the mover's run flag")?;
    let mover = if has_destination {
        let region = r.u16("the destination's region")?;
        if region & REGION_DUNGEON_BIT != 0 {
            Mover::ToDungeon {
                run_flag,
                region,
                x: r.i32("the destination's x")?,
                y: r.i32("the destination's y")?,
                z: r.i32("the destination's z")?,
            }
        } else {
            Mover::ToField {
                run_flag,
                region,
                x: r.i16("the destination's x")?,
                y: r.i16("the destination's y")?,
                z: r.i16("the destination's z")?,
            }
        }
    } else {
        Mover::Still {
            run_flag,
            command: r.u8("the mover's command")?,
            angle: r.u16("the mover's angle")?,
        }
    };
    let life = r.u8("the life state")?;
    r.u8("the second stance byte")?;
    let motion = r.u8("the motion state")?;
    r.u8("the body mode")?;
    let walk_speed = r.f32("the walk speed")?;
    let run_speed = r.f32("the run speed")?;
    r.f32("the third speed")?;
    if r.u8("the buff count")? != 0 {
        return Err(SpawnError::UnreadPart("buffs"));
    }
    Ok(Body {
        uid,
        region,
        x,
        y,
        z,
        angle,
        mover,
        life,
        motion,
        walk_speed,
        run_speed,
    })
}

/// Whether a worn item is followed by its plus: an item of type 3/1, and an
/// item the table does not know, which OpenSRO's server and client both
/// take as one (`docs/protocol/pc_spawn.md`, row 8).
fn item_has_plus(types: &dyn RefTypes, ref_id: u32) -> bool {
    match types.item(ref_id) {
        Some([a, b, _, _]) => a == 3 && b == 1,
        None => true,
    }
}

/// Whether an avatar item is followed by its plus: an item of type 3/1/13
/// or 3/1/14, and an item the table does not know (OpenSRO's client,
/// `user_spawn.gd`, `avatar_has_plus`).
fn avatar_has_plus(types: &dyn RefTypes, ref_id: u32) -> bool {
    match types.item(ref_id) {
        Some([a, b, c, _]) => a == 3 && b == 1 && (c == 13 || c == 14),
        None => true,
    }
}

/// The job state the worn items give: the fourth type id of the first item
/// of type 3/1/7/1..3, else [`JOB_STATE_NONE`] (`pc_spawn.md`, "Row 21's
/// and row 30's job state"; `user_spawn.gd`, `job_state`).
fn job_state(types: &dyn RefTypes, items: &[WornItem]) -> u8 {
    items
        .iter()
        .filter_map(|item| types.item(item.ref_id))
        .find(|t| matches!(t, [3, 1, 7, 1..=3]))
        .map_or(JOB_STATE_NONE, |t| t[3])
}

fn decode_items(
    r: &mut Reader<'_>,
    types: &dyn RefTypes,
    has_plus: fn(&dyn RefTypes, u32) -> bool,
) -> Result<Vec<WornItem>, SpawnError> {
    r.u8("a storage's size")?;
    let count = r.u8("an item count")?;
    let mut items = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let ref_id = r.u32("an item's reference id")?;
        let plus = if has_plus(types, ref_id) {
            Some(r.u8("an item's plus")?)
        } else {
            None
        };
        items.push(WornItem { ref_id, plus });
    }
    Ok(items)
}

fn decode_player(
    r: &mut Reader<'_>,
    ref_id: u32,
    types: &dyn RefTypes,
) -> Result<PlayerRecord, SpawnError> {
    let scale = r.u8("the scale")?;
    r.u8("the hwan level")?;
    r.u8("the cape byte")?;
    r.u8("the auto-invest byte")?;
    let items = decode_items(r, types, item_has_plus)?;
    let avatars = decode_items(r, types, avatar_has_plus)?;
    if r.u8("the mask flag")? != 0 {
        return Err(SpawnError::UnreadPart("a mask"));
    }
    let body = decode_body(r)?;
    let name = r.string("the name")?;
    r.u8("the job type")?;
    r.u8("the job level")?;
    r.u8("the PvP state")?;
    let ride_state = r.u8("the ride state")?;
    r.u8("the battle state")?;
    let mount_uid = if ride_state == 1 {
        Some(r.u32("the ridden object's id")?)
    } else {
        None
    };
    r.u8("the teleport state")?;
    let interact_mode = r.u8("the interaction mode")?;
    r.u8("the trade rank")?;
    let guild_name = r.string("the guild name")?;
    let job_state = job_state(types, &items);
    let guild = if job_state == JOB_STATE_NONE {
        Some(GuildBlock {
            guild_id: r.u32("the guild id")?,
            nickname: r.string("the grant name")?,
            crest_rev: r.u32("the crest revision")?,
            union_id: r.u32("the union id")?,
            union_crest_rev: r.u32("the union crest revision")?,
            at_war: r.u8("the war flag")? == 0,
            fortress_role: r.u8("the fortress role")?,
        })
    } else {
        None
    };
    let stall_name = if interact_mode == 4 {
        let stall = r.string("the stall's name")?;
        r.u32("the stall's decoration")?;
        Some(stall)
    } else {
        None
    };
    r.u8("the timer byte")?;
    r.u8("the team byte")?;
    Ok(PlayerRecord {
        ref_id,
        scale,
        items,
        avatars,
        body,
        name,
        mount_uid,
        interact_mode,
        guild_name,
        job_state,
        guild,
        stall_name,
    })
}

/// The flags of an NPC record's last block (`npcspawn/wire.go`).
const NPC_FLAG_NAME: u8 = 1;
const NPC_FLAG_INTERACTIONS: u8 = 2;
/// A third bit the game's reader knows: a byte and a u32 follow.
const NPC_FLAG_THIRD: u8 = 4;

fn decode_npc(r: &mut Reader<'_>, ref_id: u32) -> Result<NpcRecord, SpawnError> {
    let body = decode_body(r)?;
    let flags = r.u8("the flags")?;
    let name = if flags & NPC_FLAG_NAME != 0 {
        Some(r.string("the name")?)
    } else {
        None
    };
    let mut interactions = Vec::new();
    if flags & NPC_FLAG_INTERACTIONS != 0 {
        let count = r.u8("the interaction count")?;
        for _ in 0..count {
            interactions.push(r.u8("an interaction")?);
        }
    }
    if flags & NPC_FLAG_THIRD != 0 {
        r.u8("the third block's byte")?;
        r.u32("the third block's word")?;
    }
    Ok(NpcRecord {
        ref_id,
        body,
        flags,
        name,
        interactions,
    })
}

/// Reads [`op::SINGLE_SPAWN`]: a record, then the spawn type byte, and after
/// a spawn type of 5 or 6 a u32 (`pc_spawn.md`, "0x3015").
pub fn decode_single_spawn(data: &[u8], types: &dyn RefTypes) -> Result<Record, SpawnError> {
    let mut r = Reader::new(data);
    let record = decode_record(&mut r, types)?;
    let spawn_type = r.u8("the spawn type")?;
    if spawn_type == 5 || spawn_type == 6 {
        r.u32("the spawn type's word")?;
    }
    r.finish()?;
    Ok(record)
}

/// Reads [`op::SINGLE_DESPAWN`]: the object id.
pub fn decode_single_despawn(data: &[u8]) -> Result<u32, CodecError> {
    let mut r = Reader::new(data);
    let uid = r.u32("the object id")?;
    r.finish()?;
    Ok(uid)
}

/// A group as it arrives: [`op::GROUP_BEGIN`] with the kind and the count,
/// any number of [`op::GROUP_DATA`] pieces of the body, and
/// [`op::GROUP_END`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupBuffer {
    kind: u8,
    count: u16,
    body: Vec<u8>,
}

/// The most body bytes a group may gather. A group holds at most 65,535
/// records; this bound only stops a stream that never ends its group.
pub const GROUP_BODY_LIMIT: usize = 16 * 1024 * 1024;

impl GroupBuffer {
    /// Starts a group from the payload of [`op::GROUP_BEGIN`].
    pub fn begin(data: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(data);
        let kind = r.u8("the group's kind")?;
        let count = r.u16("the group's count")?;
        r.finish()?;
        Ok(GroupBuffer {
            kind,
            count,
            body: Vec::new(),
        })
    }

    /// Adds the payload of one [`op::GROUP_DATA`]. False when the body
    /// would pass [`GROUP_BODY_LIMIT`]; the piece is then not added.
    pub fn push(&mut self, data: &[u8]) -> bool {
        if self.body.len() + data.len() > GROUP_BODY_LIMIT {
            return false;
        }
        self.body.extend_from_slice(data);
        true
    }

    /// The group's kind byte.
    pub fn kind(&self) -> u8 {
        self.kind
    }

    /// How many records or ids the group says it holds.
    pub fn count(&self) -> u16 {
        self.count
    }

    /// The ids of a despawn group.
    pub fn despawns(&self) -> Result<Vec<u32>, CodecError> {
        let mut r = Reader::new(&self.body);
        let mut uids = Vec::with_capacity(usize::from(self.count));
        for _ in 0..self.count {
            uids.push(r.u32("an object id")?);
        }
        r.finish()?;
        Ok(uids)
    }

    /// The records of a spawn group: those read before the first that could
    /// not be, and that one's error if there was one. Bytes left after the
    /// last record are an error too.
    pub fn spawns(&self, types: &dyn RefTypes) -> (Vec<Record>, Option<SpawnError>) {
        let mut r = Reader::new(&self.body);
        let mut records = Vec::new();
        for _ in 0..self.count {
            match decode_record(&mut r, types) {
                Ok(record) => records.push(record),
                Err(e) => return (records, Some(e)),
            }
        }
        let trailing = r.finish().err().map(SpawnError::Codec);
        (records, trailing)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::codec::put_string;
    use std::collections::BTreeMap;

    /// Tables for tests: every id is synthetic.
    #[derive(Default)]
    pub(crate) struct Types {
        pub objects: BTreeMap<u32, [u8; 4]>,
        pub items: BTreeMap<u32, [u8; 4]>,
    }

    impl RefTypes for Types {
        fn object(&self, ref_id: u32) -> Option<[u8; 4]> {
            self.objects.get(&ref_id).copied()
        }
        fn item(&self, ref_id: u32) -> Option<[u8; 4]> {
            self.items.get(&ref_id).copied()
        }
    }

    pub(crate) const PLAYER_REF: u32 = 500;
    pub(crate) const NPC_REF: u32 = 600;
    pub(crate) const MONSTER_REF: u32 = 700;
    const SWORD: u32 = 10; // 3/1/6: equipment, with a plus
    const ARROWS: u32 = 11; // 3/3/4: ammunition, no plus
    const SUIT: u32 = 12; // 3/1/7/2: a job suit
    const HAT: u32 = 13; // 3/1/13: an avatar, with a plus
    const FLAG: u32 = 14; // 3/1/9: in the avatar block without a plus

    pub(crate) fn types() -> Types {
        let mut t = Types::default();
        t.objects.insert(PLAYER_REF, [1, 1, 0, 0]);
        t.objects.insert(NPC_REF, [1, 2, 2, 0]);
        t.objects.insert(MONSTER_REF, [1, 2, 1, 1]);
        t.items.insert(SWORD, [3, 1, 6, 2]);
        t.items.insert(ARROWS, [3, 3, 4, 1]);
        t.items.insert(SUIT, [3, 1, 7, 2]);
        t.items.insert(HAT, [3, 1, 13, 1]);
        t.items.insert(FLAG, [3, 1, 9, 1]);
        t
    }

    fn s(out: &mut Vec<u8>, text: &str) {
        put_string(out, text).unwrap();
    }

    /// The shared run of fields for a body standing at a point.
    fn body_bytes(
        uid: u32,
        region: u16,
        at: (f32, f32, f32),
        angle: u16,
        dest: Option<(u16, i16, i16, i16)>,
    ) -> Vec<u8> {
        let mut b = uid.to_le_bytes().to_vec();
        b.extend_from_slice(&region.to_le_bytes());
        for v in [at.0, at.1, at.2] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&angle.to_le_bytes());
        match dest {
            Some((region, x, y, z)) => {
                b.extend_from_slice(&[1, 1]);
                b.extend_from_slice(&region.to_le_bytes());
                for v in [x, y, z] {
                    b.extend_from_slice(&v.to_le_bytes());
                }
            }
            None => {
                b.extend_from_slice(&[0, 1, 0]);
                b.extend_from_slice(&angle.to_le_bytes());
            }
        }
        b.extend_from_slice(&[1, 0, 0, 0]); // alive, standing
        for v in [16.0f32, 50.0, 100.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.push(0); // no buffs
        b
    }

    /// A player's record as the server writes it. `guild` false leaves the
    /// guild block out, which the server does only for a character in a job
    /// suit.
    pub(crate) fn player_bytes(
        uid: u32,
        name: &str,
        region: u16,
        at: (f32, f32, f32),
        dest: Option<(u16, i16, i16, i16)>,
        items: &[(u32, Option<u8>)],
        guild: bool,
    ) -> Vec<u8> {
        let mut b = PLAYER_REF.to_le_bytes().to_vec();
        b.extend_from_slice(&[0x22, 0, 0, 0]); // scale, hwan, cape, auto-invest
        b.push(45); // inventory size
        b.push(items.len() as u8);
        for (id, plus) in items {
            b.extend_from_slice(&id.to_le_bytes());
            if let Some(plus) = plus {
                b.push(*plus);
            }
        }
        b.extend_from_slice(&[5, 0]); // avatar storage: size 5, none
        b.push(0); // no mask
        b.extend(body_bytes(uid, region, at, 0x4000, dest));
        s(&mut b, name);
        b.extend_from_slice(&[0, 0, 0, 0, 0]); // job type, level, pvp, ride, battle
        b.extend_from_slice(&[0, 0, 0]); // teleport, interaction, trade rank
        s(&mut b, if guild { "Guild" } else { "" });
        if guild {
            b.extend_from_slice(&9u32.to_le_bytes());
            s(&mut b, "Nick");
            b.extend_from_slice(&[0; 12]);
            b.extend_from_slice(&[1, 0]); // not at war, no fortress role
        }
        b.extend_from_slice(&[0, 0xFF]); // timer, team
        b
    }

    /// An NPC's record as the server writes it.
    pub(crate) fn npc_bytes(
        uid: u32,
        region: u16,
        at: (f32, f32, f32),
        name: Option<&str>,
    ) -> Vec<u8> {
        let mut b = NPC_REF.to_le_bytes().to_vec();
        b.extend(body_bytes(uid, region, at, 0x1000, None));
        match name {
            Some(name) => {
                b.push(NPC_FLAG_NAME | NPC_FLAG_INTERACTIONS);
                s(&mut b, name);
                b.extend_from_slice(&[2, 7, 8]);
            }
            None => b.push(0),
        }
        b
    }

    #[test]
    fn the_class_comes_from_the_type_ids() {
        assert_eq!(RecordClass::of([1, 1, 0, 0]), Some(RecordClass::Player));
        assert_eq!(RecordClass::of([1, 2, 2, 0]), Some(RecordClass::Npc));
        assert_eq!(RecordClass::of([1, 2, 2, 1]), Some(RecordClass::Npc));
        assert_eq!(RecordClass::of([1, 2, 1, 1]), None);
        assert_eq!(RecordClass::of([1, 2, 3, 1]), None);
        assert_eq!(RecordClass::of([3, 1, 6, 2]), None);
    }

    #[test]
    fn reads_a_standing_player_with_a_guild() {
        let t = types();
        let data = player_bytes(42, "Dana", 0x0102, (100.5, 20.0, 300.25), None, &[], true);
        let mut r = Reader::new(&data);
        let Record::Player(p) = decode_record(&mut r, &t).unwrap() else {
            panic!("not a player");
        };
        r.finish().unwrap();
        assert_eq!(p.ref_id, PLAYER_REF);
        assert_eq!(p.scale, 0x22);
        assert_eq!(p.name, "Dana");
        assert_eq!(p.body.uid, 42);
        assert_eq!(
            (p.body.region, p.body.x, p.body.y, p.body.z),
            (0x0102, 100.5, 20.0, 300.25)
        );
        assert_eq!(p.body.angle, 0x4000);
        assert_eq!(
            p.body.mover,
            Mover::Still {
                run_flag: 1,
                command: 0,
                angle: 0x4000
            }
        );
        assert_eq!((p.body.life, p.body.motion), (1, 0));
        assert_eq!((p.body.walk_speed, p.body.run_speed), (16.0, 50.0));
        assert_eq!(p.guild_name, "Guild");
        assert_eq!(p.job_state, JOB_STATE_NONE);
        let guild = p.guild.unwrap();
        assert_eq!(
            (guild.guild_id, guild.nickname.as_str(), guild.at_war),
            (9, "Nick", false)
        );
        assert_eq!(p.mount_uid, None);
        assert_eq!(p.stall_name, None);
    }

    #[test]
    fn a_walking_player_carries_its_destination() {
        let t = types();
        let data = player_bytes(
            42,
            "Dana",
            0x0102,
            (1.0, 2.0, 3.0),
            Some((0x0103, 10, -2, 30)),
            &[],
            true,
        );
        let mut r = Reader::new(&data);
        let record = decode_record(&mut r, &t).unwrap();
        r.finish().unwrap();
        assert_eq!(
            record.body().mover,
            Mover::ToField {
                run_flag: 1,
                region: 0x0103,
                x: 10,
                y: -2,
                z: 30
            }
        );
    }

    #[test]
    fn the_plus_byte_follows_only_the_items_the_tables_say() {
        let t = types();
        // A sword with its plus, arrows without one, and an item the table
        // does not know, which is read with one.
        let items = [(SWORD, Some(3)), (ARROWS, None), (999, Some(1))];
        let data = player_bytes(42, "Dana", 0x0102, (1.0, 2.0, 3.0), None, &items, true);
        let mut r = Reader::new(&data);
        let Record::Player(p) = decode_record(&mut r, &t).unwrap() else {
            panic!("not a player");
        };
        r.finish().unwrap();
        assert_eq!(
            p.items,
            [
                WornItem {
                    ref_id: SWORD,
                    plus: Some(3)
                },
                WornItem {
                    ref_id: ARROWS,
                    plus: None
                },
                WornItem {
                    ref_id: 999,
                    plus: Some(1)
                },
            ]
        );
        assert_eq!(p.name, "Dana");
    }

    #[test]
    fn a_job_suit_removes_the_guild_block() {
        let t = types();
        // With the suit worn there is no guild block: the same bytes as a
        // record without one.
        let data = player_bytes(
            42,
            "Dana",
            0x0102,
            (1.0, 2.0, 3.0),
            None,
            &[(SUIT, Some(0))],
            false,
        );
        let mut r = Reader::new(&data);
        let Record::Player(p) = decode_record(&mut r, &t).unwrap() else {
            panic!("not a player");
        };
        r.finish().unwrap();
        assert_eq!(p.job_state, 2);
        assert_eq!(p.guild, None);

        // Without the suit the reader expects the block and the record is
        // too short.
        let data = player_bytes(42, "Dana", 0x0102, (1.0, 2.0, 3.0), None, &[], false);
        let mut r = Reader::new(&data);
        assert!(matches!(
            decode_record(&mut r, &t),
            Err(SpawnError::Codec(_))
        ));
    }

    #[test]
    fn avatars_carry_a_plus_only_for_the_avatar_types() {
        let t = types();
        let mut data = PLAYER_REF.to_le_bytes().to_vec();
        data.extend_from_slice(&[0x22, 0, 0, 0, 45, 0]); // no worn items
        data.extend_from_slice(&[5, 2]);
        data.extend_from_slice(&HAT.to_le_bytes());
        data.push(4);
        data.extend_from_slice(&FLAG.to_le_bytes());
        let tail = player_bytes(42, "Dana", 0x0102, (1.0, 2.0, 3.0), None, &[], true);
        // Everything after the avatar block of a record with no items.
        data.extend_from_slice(&tail[4 + 4 + 2 + 2..]);
        let mut r = Reader::new(&data);
        let Record::Player(p) = decode_record(&mut r, &t).unwrap() else {
            panic!("not a player");
        };
        r.finish().unwrap();
        assert_eq!(
            p.avatars,
            [
                WornItem {
                    ref_id: HAT,
                    plus: Some(4)
                },
                WornItem {
                    ref_id: FLAG,
                    plus: None
                },
            ]
        );
    }

    #[test]
    fn reads_an_npc_with_and_without_its_last_block() {
        let t = types();
        let data = npc_bytes(7, 0x0102, (5.0, 6.0, 7.0), Some("Smith"));
        let mut r = Reader::new(&data);
        let Record::Npc(n) = decode_record(&mut r, &t).unwrap() else {
            panic!("not an NPC");
        };
        r.finish().unwrap();
        assert_eq!((n.ref_id, n.body.uid), (NPC_REF, 7));
        assert_eq!(n.name.as_deref(), Some("Smith"));
        assert_eq!(n.interactions, [7, 8]);

        let data = npc_bytes(8, 0x0102, (5.0, 6.0, 7.0), None);
        let mut r = Reader::new(&data);
        let Record::Npc(n) = decode_record(&mut r, &t).unwrap() else {
            panic!("not an NPC");
        };
        r.finish().unwrap();
        assert_eq!((n.flags, n.name, n.interactions.len()), (0, None, 0));
    }

    #[test]
    fn records_that_cannot_be_read_say_why() {
        let t = types();
        let unknown = 12345u32.to_le_bytes();
        assert_eq!(
            decode_record(&mut Reader::new(&unknown), &t),
            Err(SpawnError::UnknownRef(12345))
        );
        let monster = MONSTER_REF.to_le_bytes();
        assert_eq!(
            decode_record(&mut Reader::new(&monster), &t),
            Err(SpawnError::UnreadClass {
                ref_id: MONSTER_REF,
                type_ids: [1, 2, 1, 1]
            })
        );
        // A buff count other than 0.
        let mut buffed = npc_bytes(7, 0x0102, (5.0, 6.0, 7.0), None);
        let at = buffed.len() - 2;
        buffed[at] = 1;
        assert_eq!(
            decode_record(&mut Reader::new(&buffed), &t),
            Err(SpawnError::UnreadPart("buffs"))
        );
    }

    #[test]
    fn a_single_spawn_is_a_record_and_a_spawn_type() {
        let t = types();
        let mut data = npc_bytes(7, 0x0102, (5.0, 6.0, 7.0), None);
        data.push(4);
        assert_eq!(decode_single_spawn(&data, &t).unwrap().body().uid, 7);
        // Spawn types 5 and 6 carry a word.
        let last = data.len() - 1;
        data[last] = 5;
        assert!(decode_single_spawn(&data, &t).is_err());
        data.extend_from_slice(&[0; 4]);
        assert!(decode_single_spawn(&data, &t).is_ok());
        // Nothing may follow.
        data.push(0);
        assert!(decode_single_spawn(&data, &t).is_err());

        assert_eq!(decode_single_despawn(&7u32.to_le_bytes()), Ok(7));
        assert!(decode_single_despawn(&[0; 3]).is_err());
    }

    #[test]
    fn a_group_is_put_together_from_its_pieces() {
        let t = types();
        let mut body = player_bytes(42, "Dana", 0x0102, (1.0, 2.0, 3.0), None, &[], true);
        body.extend(npc_bytes(7, 0x0102, (5.0, 6.0, 7.0), Some("Smith")));
        let mut group = GroupBuffer::begin(&[GROUP_SPAWN, 2, 0]).unwrap();
        assert_eq!((group.kind(), group.count()), (GROUP_SPAWN, 2));
        // Cut anywhere: here in the middle of the first record.
        let (a, b) = body.split_at(17);
        assert!(group.push(a));
        assert!(group.push(b));
        let (records, error) = group.spawns(&t);
        assert_eq!(error, None);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].body().uid, 42);
        assert_eq!(records[1].body().uid, 7);
    }

    #[test]
    fn a_group_keeps_what_it_read_before_a_record_it_cannot_read() {
        let t = types();
        let mut body = npc_bytes(7, 0x0102, (5.0, 6.0, 7.0), None);
        body.extend_from_slice(&MONSTER_REF.to_le_bytes());
        body.extend_from_slice(&[0; 40]);
        let mut group = GroupBuffer::begin(&[GROUP_SPAWN, 2, 0]).unwrap();
        group.push(&body);
        let (records, error) = group.spawns(&t);
        assert_eq!(records.len(), 1);
        assert!(matches!(error, Some(SpawnError::UnreadClass { .. })));

        // Bytes left after the count's records are an error as well.
        let mut body = npc_bytes(7, 0x0102, (5.0, 6.0, 7.0), None);
        body.push(0);
        let mut group = GroupBuffer::begin(&[GROUP_SPAWN, 1, 0]).unwrap();
        group.push(&body);
        let (records, error) = group.spawns(&t);
        assert_eq!(records.len(), 1);
        assert_eq!(error, Some(SpawnError::Codec(CodecError::Trailing(1))));
    }

    #[test]
    fn a_despawn_group_is_a_list_of_ids() {
        let mut group = GroupBuffer::begin(&[GROUP_DESPAWN, 2, 0]).unwrap();
        group.push(&7u32.to_le_bytes());
        group.push(&42u32.to_le_bytes());
        assert_eq!(group.despawns(), Ok(vec![7, 42]));

        let mut short = GroupBuffer::begin(&[GROUP_DESPAWN, 2, 0]).unwrap();
        short.push(&7u32.to_le_bytes());
        assert!(short.despawns().is_err());
        assert!(GroupBuffer::begin(&[GROUP_DESPAWN, 2]).is_err());
    }
}
