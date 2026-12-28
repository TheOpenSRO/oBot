//! The payloads this link speaks.
//!
//! Every layout here is written from OpenSRO's server code, in
//! `server/internal/session`; the file is named beside each. Nothing is
//! inferred: a field this module does not read is said to be unread.

use crate::codec::{put_string, CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: log in (`login.go`).
    pub const LOGIN: u16 = 0x0001;
    /// Server to client: the answer to [`LOGIN`].
    pub const LOGIN_RESULT: u16 = 0x0002;
    /// Client to server: create an account (`register.go`).
    pub const REGISTER: u16 = 0x0003;
    /// Server to client: the answer to [`REGISTER`].
    pub const REGISTER_RESULT: u16 = 0x0004;
    /// Server to client: the character is in the world (`world.go`).
    pub const ENTER_WORLD_RESULT: u16 = 0x0021;
    /// Server to client: the character was put somewhere else across a
    /// load (`world.go`, `OpChangeZoneResult`): a gate, a scroll, the return
    /// to its return point after a death. The arrival is held as the first
    /// one is, until the client says it is ready to play (`arrival.go`).
    pub const CHANGE_ZONE_RESULT: u16 = 0x0027;
    /// Client to server: loading is done (`arrival.go`, `OpReadyToPlay`). No
    /// payload. Until it is sent the server keeps the arrived character out
    /// of everyone's view, its own included, and a client that never sends
    /// it is disconnected after 300 seconds.
    pub const READY_TO_PLAY: u16 = 0x3012;
    /// Server to client: the entering character's own id (`buffs.go`).
    pub const SELF_ID: u16 = 0x00F9;
    /// Client to server: the character lobby (`lobby.go`).
    pub const LOBBY: u16 = 0x7007;
    /// Server to client: the answer to [`LOBBY`].
    pub const LOBBY_RESULT: u16 = 0xB007;
    /// Client to server: start the named character (`lobby.go`).
    pub const START: u16 = 0x7001;
    /// Server to client: whether the start was accepted. An accepted start
    /// is followed by [`ENTER_WORLD_RESULT`].
    pub const START_RESULT: u16 = 0xB001;
    /// Client to server: the connection's own check (`ping.go`), a `u32`
    /// the server sends back. The server ends a connection that sent one and
    /// then nothing for a minute.
    pub const PING: u16 = 0x00FC;
    /// Server to client: the answer to [`PING`], its four bytes.
    pub const PING_ECHO: u16 = 0x00FD;
}

/// The payload of the [`op::PING`]s that only say the connection lives: the
/// number the game's client sends in its own (`heartbeat.gd`).
pub const HEARTBEAT: [u8; 4] = [0xFF; 4];

/// The payload of [`op::LOGIN`] and [`op::REGISTER`]: the user name, then
/// the password, each a string.
pub fn credentials(username: &str, password: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::with_capacity(4 + username.len() + password.len());
    put_string(&mut out, username)?;
    put_string(&mut out, password)?;
    Ok(out)
}

/// The payload of [`op::LOGIN_RESULT`] and [`op::REGISTER_RESULT`]: one
/// byte, 0 or 1, then a reason string, and nothing after it (`wire.go`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OkReason {
    /// Whether the request was accepted.
    pub ok: bool,
    /// The server's words when it was not; empty when it was.
    pub reason: String,
}

impl OkReason {
    /// Reads the payload.
    pub fn decode(data: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(data);
        let ok = r.u8("the result byte")? != 0;
        let reason = r.string("the reason")?;
        r.finish()?;
        Ok(OkReason { ok, reason })
    }
}

/// A request to the character lobby, [`op::LOBBY`]: an action byte, then
/// what the action carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LobbyRequest {
    /// Action 2: list the account's characters. Carries nothing.
    List,
    /// Action 1: create a character.
    Create {
        /// The character's name.
        name: String,
        /// The body's model id.
        ref_obj_id: u32,
        /// The scale byte.
        scale: u8,
        /// The chest item's id.
        chest: u32,
        /// The legs item's id.
        legs: u32,
        /// The feet item's id.
        feet: u32,
        /// The weapon's id.
        weapon: u32,
    },
    /// Action 3: delete the named character.
    Delete(String),
    /// Action 4: ask whether a name is free.
    NameCheck(String),
    /// Action 5: restore the named character from deletion.
    Restore(String),
}

/// The lobby's action bytes.
pub mod lobby_action {
    /// Create a character.
    pub const CREATE: u8 = 1;
    /// List the characters.
    pub const LIST: u8 = 2;
    /// Delete a character.
    pub const DELETE: u8 = 3;
    /// Check a name.
    pub const NAME_CHECK: u8 = 4;
    /// Restore a character.
    pub const RESTORE: u8 = 5;
}

impl LobbyRequest {
    /// The request's payload.
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        let mut out = Vec::new();
        match self {
            LobbyRequest::List => out.push(lobby_action::LIST),
            LobbyRequest::Create {
                name,
                ref_obj_id,
                scale,
                chest,
                legs,
                feet,
                weapon,
            } => {
                out.push(lobby_action::CREATE);
                put_string(&mut out, name)?;
                out.extend_from_slice(&ref_obj_id.to_le_bytes());
                out.push(*scale);
                for id in [chest, legs, feet, weapon] {
                    out.extend_from_slice(&id.to_le_bytes());
                }
            }
            LobbyRequest::Delete(name) => {
                out.push(lobby_action::DELETE);
                put_string(&mut out, name)?;
            }
            LobbyRequest::NameCheck(name) => {
                out.push(lobby_action::NAME_CHECK);
                put_string(&mut out, name)?;
            }
            LobbyRequest::Restore(name) => {
                out.push(lobby_action::RESTORE);
                put_string(&mut out, name)?;
            }
        }
        Ok(out)
    }
}

/// One item on a listed character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LobbyItem {
    /// The item's id, as the record carries it.
    pub ref_item_id: u32,
    /// The plus byte.
    pub plus: u8,
    /// The worn item's own id when the list's trailer names one for this
    /// item (an item drawn as another model), else 0.
    pub own: u32,
}

/// One character of the lobby's list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LobbyCharacter {
    /// The body's model id.
    pub ref_obj_id: u32,
    /// The character's name.
    pub name: String,
    /// The scale byte.
    pub scale: u8,
    /// The level.
    pub level: u8,
    /// Experience.
    pub exp: u64,
    /// Strength.
    pub strength: u16,
    /// Intellect.
    pub intellect: u16,
    /// Unspent stat points.
    pub stat_points: u16,
    /// Health.
    pub hp: u32,
    /// Mana.
    pub mp: u32,
    /// Minutes until the character is deleted, when a deletion is pending.
    pub deleting_minutes_left: Option<u32>,
    /// 0 none, 1 guild member, 2 guild master.
    pub guild_class: u8,
    /// The guild name the record carries when its rename flag is set.
    pub guild_rename: Option<String>,
    /// 0 none, 1 academy student, 2 academy guardian.
    pub academy_class: u8,
    /// Worn items, at most 9.
    pub items: Vec<LobbyItem>,
    /// Avatar items, at most 5.
    pub avatars: Vec<LobbyItem>,
}

/// The most worn items a record lists.
pub const LOBBY_MAX_ITEMS: usize = 9;
/// The most avatar items a record lists.
pub const LOBBY_MAX_AVATARS: usize = 5;

impl LobbyCharacter {
    fn decode(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        let mut c = LobbyCharacter {
            ref_obj_id: r.u32("a character's model")?,
            name: r.string("a character's name")?,
            scale: r.u8("a character's scale")?,
            level: r.u8("a character's level")?,
            exp: r.u64("a character's experience")?,
            strength: r.u16("a character's strength")?,
            intellect: r.u16("a character's intellect")?,
            stat_points: r.u16("a character's stat points")?,
            hp: r.u32("a character's health")?,
            mp: r.u32("a character's mana")?,
            ..LobbyCharacter::default()
        };
        if r.u8("a character's deleting flag")? != 0 {
            c.deleting_minutes_left = Some(r.u32("a character's minutes left")?);
        }
        c.guild_class = r.u8("a character's guild class")?;
        if r.u8("a character's guild rename flag")? != 0 {
            c.guild_rename = Some(r.string("a character's guild name")?);
        }
        c.academy_class = r.u8("a character's academy class")?;
        c.items = Self::decode_items(r, LOBBY_MAX_ITEMS, "items")?;
        c.avatars = Self::decode_items(r, LOBBY_MAX_AVATARS, "avatars")?;
        Ok(c)
    }

    fn decode_items(
        r: &mut Reader<'_>,
        max: usize,
        what: &'static str,
    ) -> Result<Vec<LobbyItem>, CodecError> {
        let n = usize::from(r.u8("an item count")?);
        if n > max {
            return Err(CodecError::Invalid(format!("{n} {what}, at most {max}")));
        }
        let mut items = Vec::with_capacity(n);
        for _ in 0..n {
            items.push(LobbyItem {
                ref_item_id: r.u32("an item's id")?,
                plus: r.u8("an item's plus")?,
                own: 0,
            });
        }
        Ok(items)
    }
}

/// The answer to a lobby request, [`op::LOBBY_RESULT`]: the action echoed,
/// then a result byte: 1 and the action's payload, or 2 and a u16 code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LobbyResult {
    /// The action this answers.
    pub action: u8,
    /// The characters when the action was a list that succeeded, an empty
    /// list for any other success, or the refusal's code.
    pub outcome: Result<Vec<LobbyCharacter>, u16>,
}

const RESULT_OK: u8 = 1;
const RESULT_REFUSED: u8 = 2;

impl LobbyResult {
    /// Reads the payload.
    pub fn decode(data: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(data);
        let action = r.u8("the lobby action")?;
        let outcome = match r.u8("the lobby result byte")? {
            RESULT_OK => {
                let mut characters = Vec::new();
                if action == lobby_action::LIST {
                    let n = r.u8("the character count")?;
                    for _ in 0..n {
                        characters.push(LobbyCharacter::decode(&mut r)?);
                    }
                    Self::decode_own_trailer(&mut r, &mut characters)?;
                }
                Ok(characters)
            }
            RESULT_REFUSED => Err(r.u16("the lobby error code")?),
            other => {
                return Err(CodecError::Invalid(format!("lobby result byte {other}")));
            }
        };
        Ok(LobbyResult { action, outcome })
    }

    /// The list's own-id trailer: present only when bytes follow the last
    /// record. A u16 count, then per entry a character index, an item index
    /// and the item's own id.
    fn decode_own_trailer(
        r: &mut Reader<'_>,
        characters: &mut [LobbyCharacter],
    ) -> Result<(), CodecError> {
        if r.is_empty() {
            return Ok(());
        }
        let n = r.u16("the own-id count")?;
        for i in 0..n {
            let character = usize::from(r.u8("an own-id character index")?);
            let item = usize::from(r.u8("an own-id item index")?);
            let own = r.u32("an own id")?;
            let slot = characters
                .get_mut(character)
                .and_then(|c| c.items.get_mut(item))
                .ok_or_else(|| {
                    CodecError::Invalid(format!(
                        "own-id entry {i} names character {character} item {item}, not listed"
                    ))
                })?;
            slot.own = own;
        }
        Ok(())
    }
}

/// What the server means by a lobby or start refusal code, for the codes
/// whose meaning OpenSRO's server states (`lobby.go`). `None` for the rest.
pub fn lobby_code_text(code: u16) -> Option<&'static str> {
    Some(match code {
        0x402 => "refused",
        0x403 => "a body or an item outside the creation rules",
        0x404 => "no weapon",
        0x405 => "the account has no free character slot",
        0x406 => "the character could not be created",
        0x407 => "not logged in",
        0x408 => "no name given",
        0x409 => "no game server",
        0x40b => "no such character on this account",
        0x40c => "the name's length is not allowed",
        0x40d => "the name is not allowed",
        0x40e => "the session is busy (already in the world)",
        0x410 => "the name is taken",
        0x419 => "nothing to restore",
        _ => return None,
    })
}

/// The payload of [`op::START`]: the character's name, alone.
pub fn start(name: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::with_capacity(2 + name.len());
    put_string(&mut out, name)?;
    Ok(out)
}

/// Reads [`op::START_RESULT`]: a byte 1, or a byte 2 and a u16 code.
/// `Ok(())` is an accepted start, `Err(code)` a refused one.
pub fn decode_start_result(data: &[u8]) -> Result<Result<(), u16>, CodecError> {
    let mut r = Reader::new(data);
    match r.u8("the start result byte")? {
        RESULT_OK => Ok(Ok(())),
        RESULT_REFUSED => Ok(Err(r.u16("the start error code")?)),
        other => Err(CodecError::Invalid(format!("start result byte {other}"))),
    }
}

/// Another player's character, as [`op::ENTER_WORLD_RESULT`] lists those
/// already in the zone (`world.go`, `EntitySnapshot`).
#[derive(Debug, Clone, PartialEq)]
pub struct EntitySnapshot {
    /// The character's id.
    pub character_id: i64,
    /// Its name.
    pub name: String,
    /// East-west, in the result's frame.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// North-south.
    pub z: f32,
    /// What it wears: a slot byte and an item id each.
    pub equipped: Vec<(u8, i64)>,
    /// The server's gender label for it.
    pub gender: String,
}

impl EntitySnapshot {
    fn decode(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        let character_id = r.i64("a snapshot's character id")?;
        let name = r.string("a snapshot's name")?;
        let x = r.f32("a snapshot's x")?;
        let y = r.f32("a snapshot's y")?;
        let z = r.f32("a snapshot's z")?;
        let n = r.u8("a snapshot's equipped count")?;
        let mut equipped = Vec::with_capacity(usize::from(n));
        for _ in 0..n {
            let slot = r.u8("an equipped slot")?;
            let item = r.i64("an equipped item id")?;
            equipped.push((slot, item));
        }
        let gender = r.string("a snapshot's gender")?;
        Ok(EntitySnapshot {
            character_id,
            name,
            x,
            y,
            z,
            equipped,
            gender,
        })
    }
}

/// The character's arrival in the world, from an accepted
/// [`op::ENTER_WORLD_RESULT`].
#[derive(Debug, Clone, PartialEq)]
pub struct Entered {
    /// The zone's label.
    pub zone: String,
    /// East-west, in [`Entered::frame_region`]'s frame.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// North-south.
    pub z: f32,
    /// The server's gender label for the character.
    pub gender: String,
    /// Health, as the server sends it (a signed 32-bit value).
    pub hp: i32,
    /// Maximum health.
    pub max_hp: i32,
    /// The players the result lists. OpenSRO's server of today lists none:
    /// it sends the players in view after the result, as group spawns
    /// (`world.go`), which this link does not read yet. The field is still
    /// on the wire and is read as it is laid out.
    pub others: Vec<EntitySnapshot>,
    /// The region the coordinates are relative to, as the server names it
    /// ("x/y"), or empty when it names none.
    pub frame_region: String,
    /// Whether the server put the character back where it last stood, when
    /// the result says either way.
    pub restored: Option<bool>,
    /// The ids of the listed players who are seated.
    pub seated: Vec<i64>,
    /// The wire angle each listed player faces, in the list's order, when
    /// the result carries headings.
    pub other_headings: Vec<u16>,
    /// The wire angle the character itself faces, when the result carries
    /// headings.
    pub heading: Option<u16>,
    /// How many bytes followed the headings. The server appends further
    /// fields there (models, item pluses); this link does not read them yet.
    pub unread_tail: usize,
}

/// Where the server put the character: an accepted
/// [`op::CHANGE_ZONE_RESULT`].
#[derive(Debug, Clone, PartialEq)]
pub struct Relocated {
    /// The zone.
    pub zone: String,
    /// East, in the frame named below.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// North.
    pub z: f32,
    /// The players the message lists.
    pub others: Vec<EntitySnapshot>,
    /// The region the position is relative to; empty when the server names
    /// none.
    pub frame_region: String,
}

/// Reads [`op::CHANGE_ZONE_RESULT`]: a result byte and a reason, then, when
/// accepted, the new place. What follows the frame region (who sits, the
/// others' headings and models) is not read. `Err(reason)` inside is the
/// server's refusal.
pub fn decode_change_zone_result(data: &[u8]) -> Result<Result<Relocated, String>, CodecError> {
    let mut r = Reader::new(data);
    let ok = r.u8("the result byte")? != 0;
    let reason = r.string("the reason")?;
    if !ok {
        return Ok(Err(reason));
    }
    let zone = r.string("the zone")?;
    let x = r.f32("x")?;
    let y = r.f32("y")?;
    let z = r.f32("z")?;
    let count = r.u16("the entity count")?;
    let mut others = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        others.push(EntitySnapshot::decode(&mut r)?);
    }
    let frame_region = if r.is_empty() {
        String::new()
    } else {
        r.string("the frame region")?
    };
    Ok(Ok(Relocated {
        zone,
        x,
        y,
        z,
        others,
        frame_region,
    }))
}

/// Reads [`op::ENTER_WORLD_RESULT`]: a result byte and a reason, then, when
/// accepted, the arrival. `Err(reason)` inside is the server's refusal.
pub fn decode_enter_world_result(data: &[u8]) -> Result<Result<Entered, String>, CodecError> {
    let mut r = Reader::new(data);
    let ok = r.u8("the result byte")? != 0;
    let reason = r.string("the reason")?;
    if !ok {
        return Ok(Err(reason));
    }
    let zone = r.string("the zone")?;
    let x = r.f32("x")?;
    let y = r.f32("y")?;
    let z = r.f32("z")?;
    let gender = r.string("the gender")?;
    let hp = r.i32("health")?;
    let max_hp = r.i32("maximum health")?;
    let count = r.u16("the entity count")?;
    let mut others = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        others.push(EntitySnapshot::decode(&mut r)?);
    }
    // The frame region trails the list and is absent from a server that
    // predates it.
    let frame_region = if r.is_empty() {
        String::new()
    } else {
        r.string("the frame region")?
    };
    let mut entered = Entered {
        zone,
        x,
        y,
        z,
        gender,
        hp,
        max_hp,
        others,
        frame_region,
        restored: None,
        seated: Vec::new(),
        other_headings: Vec::new(),
        heading: None,
        unread_tail: 0,
    };
    decode_entered_tail(&mut r, &mut entered)?;
    entered.unread_tail = r.rest().len();
    Ok(Ok(entered))
}

/// The fields after the frame region, as `world.go`'s encoder writes them.
/// Each group is written only when it or a later one has something to say,
/// so the payload may end after any of them:
///
/// 1. a byte, 1 when the position was restored;
/// 2. the seated players: a u16 count and an i64 id each. A result without
///    headings writes nothing here when nobody sits;
/// 3. the headings: a u16 count, equal to the number of listed players, and
///    a u16 wire angle each, then the character's own u16 wire angle.
fn decode_entered_tail(r: &mut Reader<'_>, entered: &mut Entered) -> Result<(), CodecError> {
    if r.is_empty() {
        return Ok(());
    }
    entered.restored = Some(r.u8("the restored flag")? != 0);
    if r.is_empty() {
        return Ok(());
    }
    let seated = r.u16("the seated count")?;
    for _ in 0..seated {
        entered.seated.push(r.i64("a seated id")?);
    }
    if r.is_empty() {
        return Ok(());
    }
    let headings = usize::from(r.u16("the heading count")?);
    if headings != entered.others.len() {
        return Err(CodecError::Invalid(format!(
            "{headings} headings for {} listed players",
            entered.others.len()
        )));
    }
    for _ in 0..headings {
        entered.other_headings.push(r.u16("a heading")?);
    }
    entered.heading = Some(r.u16("the character's own heading")?);
    Ok(())
}

/// Reads [`op::SELF_ID`]: the character's id, eight bytes and nothing else.
pub fn decode_self_id(data: &[u8]) -> Result<i64, CodecError> {
    let mut r = Reader::new(data);
    let id = r.i64("the character id")?;
    r.finish()?;
    Ok(id)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn s(out: &mut Vec<u8>, text: &str) {
        put_string(out, text).unwrap();
    }

    /// A list record as the server writes it, for a character with one worn
    /// item and no avatar.
    pub(crate) fn record(name: &str, level: u8) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&1000u32.to_le_bytes()); // model
        s(&mut b, name);
        b.push(34); // scale
        b.push(level);
        b.extend_from_slice(&123_456u64.to_le_bytes()); // exp
        b.extend_from_slice(&20u16.to_le_bytes()); // str
        b.extend_from_slice(&21u16.to_le_bytes()); // int
        b.extend_from_slice(&3u16.to_le_bytes()); // stat points
        b.extend_from_slice(&200u32.to_le_bytes()); // hp
        b.extend_from_slice(&150u32.to_le_bytes()); // mp
        b.push(0); // not deleting
        b.push(0); // guild class
        b.push(0); // no guild rename
        b.push(0); // academy class
        b.push(1); // one item
        b.extend_from_slice(&5000u32.to_le_bytes());
        b.push(3); // plus
        b.push(0); // no avatars
        b
    }

    #[test]
    fn reads_a_relocation_and_its_refusal() {
        let mut data = vec![1, 0, 0];
        data.extend_from_slice(&[4, 0]);
        data.extend_from_slice(b"town");
        for f in [1.5f32, 2.0, -3.0] {
            data.extend_from_slice(&f.to_le_bytes());
        }
        data.extend_from_slice(&[0, 0]);
        data.extend_from_slice(&[3, 0]);
        data.extend_from_slice(b"1/2");
        // A tail this reader leaves alone.
        data.extend_from_slice(&[0, 0, 9]);
        let moved = decode_change_zone_result(&data).unwrap().unwrap();
        assert_eq!(
            moved,
            Relocated {
                zone: "town".to_owned(),
                x: 1.5,
                y: 2.0,
                z: -3.0,
                others: Vec::new(),
                frame_region: "1/2".to_owned(),
            }
        );
        // Without the frame region, as an older server sends it.
        let short = decode_change_zone_result(&data[..data.len() - 8])
            .unwrap()
            .unwrap();
        assert_eq!(short.frame_region, "");
        assert!(decode_change_zone_result(&data[..12]).is_err());

        let mut refused = vec![0, 2, 0];
        refused.extend_from_slice(b"no");
        assert_eq!(
            decode_change_zone_result(&refused).unwrap(),
            Err("no".to_owned())
        );
    }

    #[test]
    fn credentials_are_two_strings() {
        assert_eq!(
            credentials("ab", "xyz").unwrap(),
            [2, 0, b'a', b'b', 3, 0, b'x', b'y', b'z']
        );
    }

    #[test]
    fn ok_reason_reads_both_outcomes_and_refuses_extra_bytes() {
        assert_eq!(
            OkReason::decode(&[1, 0, 0]),
            Ok(OkReason {
                ok: true,
                reason: String::new()
            })
        );
        assert_eq!(
            OkReason::decode(&[0, 2, 0, b'n', b'o']),
            Ok(OkReason {
                ok: false,
                reason: "no".to_owned()
            })
        );
        assert_eq!(
            OkReason::decode(&[1, 0, 0, 9]),
            Err(CodecError::Trailing(1))
        );
        assert!(OkReason::decode(&[]).is_err());
    }

    #[test]
    fn lobby_requests_carry_what_their_action_needs() {
        assert_eq!(LobbyRequest::List.encode().unwrap(), [2]);
        assert_eq!(
            LobbyRequest::Delete("Bo".to_owned()).encode().unwrap(),
            [3, 2, 0, b'B', b'o']
        );
        assert_eq!(
            LobbyRequest::NameCheck("Bo".to_owned()).encode().unwrap(),
            [4, 2, 0, b'B', b'o']
        );
        assert_eq!(
            LobbyRequest::Restore("Bo".to_owned()).encode().unwrap(),
            [5, 2, 0, b'B', b'o']
        );
        let create = LobbyRequest::Create {
            name: "Bo".to_owned(),
            ref_obj_id: 0x0102_0304,
            scale: 34,
            chest: 1,
            legs: 2,
            feet: 3,
            weapon: 4,
        };
        assert_eq!(
            create.encode().unwrap(),
            [
                1, 2, 0, b'B', b'o', // action, name
                4, 3, 2, 1,  // model
                34, // scale
                1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, // chest, legs, feet, weapon
            ]
        );
    }

    #[test]
    fn a_list_result_reads_every_record() {
        let mut data = vec![lobby_action::LIST, 1, 2];
        data.extend(record("Aran", 12));
        data.extend(record("Bo", 1));
        let result = LobbyResult::decode(&data).unwrap();
        assert_eq!(result.action, lobby_action::LIST);
        let characters = result.outcome.unwrap();
        assert_eq!(characters.len(), 2);
        let aran = &characters[0];
        assert_eq!(aran.name, "Aran");
        assert_eq!((aran.ref_obj_id, aran.scale, aran.level), (1000, 34, 12));
        assert_eq!(aran.exp, 123_456);
        assert_eq!(
            (aran.strength, aran.intellect, aran.stat_points),
            (20, 21, 3)
        );
        assert_eq!((aran.hp, aran.mp), (200, 150));
        assert_eq!(aran.deleting_minutes_left, None);
        assert_eq!(
            aran.items,
            [LobbyItem {
                ref_item_id: 5000,
                plus: 3,
                own: 0
            }]
        );
        assert!(aran.avatars.is_empty());
        assert_eq!(characters[1].name, "Bo");
    }

    #[test]
    fn a_list_record_reads_its_optional_fields() {
        let mut b = Vec::new();
        b.extend_from_slice(&7u32.to_le_bytes());
        s(&mut b, "Cy");
        b.extend_from_slice(&[0, 5]);
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&[0; 6]); // str, int, stat points
        b.extend_from_slice(&[0; 8]); // hp, mp
        b.push(1); // deleting
        b.extend_from_slice(&90u32.to_le_bytes());
        b.push(2); // guild master
        b.push(1); // guild rename
        s(&mut b, "Gd");
        b.push(1); // academy student
        b.push(0); // no items
        b.push(2); // two avatars
        b.extend_from_slice(&11u32.to_le_bytes());
        b.push(0);
        b.extend_from_slice(&12u32.to_le_bytes());
        b.push(0);
        let mut data = vec![lobby_action::LIST, 1, 1];
        data.extend(b);
        let c = LobbyResult::decode(&data)
            .unwrap()
            .outcome
            .unwrap()
            .remove(0);
        assert_eq!(c.deleting_minutes_left, Some(90));
        assert_eq!(c.guild_class, 2);
        assert_eq!(c.guild_rename.as_deref(), Some("Gd"));
        assert_eq!(c.academy_class, 1);
        assert_eq!(c.avatars.len(), 2);
        assert_eq!(c.avatars[1].ref_item_id, 12);
    }

    #[test]
    fn the_own_id_trailer_lands_on_the_item_it_names() {
        let mut data = vec![lobby_action::LIST, 1, 2];
        data.extend(record("Aran", 12));
        data.extend(record("Bo", 1));
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&[1, 0]); // character 1, item 0
        data.extend_from_slice(&7777u32.to_le_bytes());
        let characters = LobbyResult::decode(&data).unwrap().outcome.unwrap();
        assert_eq!(characters[0].items[0].own, 0);
        assert_eq!(characters[1].items[0].own, 7777);

        // An entry naming an item that is not listed is an error.
        let mut bad = vec![lobby_action::LIST, 1, 1];
        bad.extend(record("Aran", 12));
        bad.extend_from_slice(&1u16.to_le_bytes());
        bad.extend_from_slice(&[0, 4]);
        bad.extend_from_slice(&1u32.to_le_bytes());
        assert!(matches!(
            LobbyResult::decode(&bad),
            Err(CodecError::Invalid(_))
        ));
    }

    #[test]
    fn a_lobby_refusal_carries_its_code() {
        let result = LobbyResult::decode(&[lobby_action::CREATE, 2, 0x10, 0x04]).unwrap();
        assert_eq!(result.outcome, Err(0x410));
        assert_eq!(lobby_code_text(0x410), Some("the name is taken"));
        assert_eq!(lobby_code_text(0x40a), None);
        assert!(LobbyResult::decode(&[lobby_action::LIST, 7]).is_err());
    }

    #[test]
    fn a_success_other_than_a_list_has_no_characters() {
        let result = LobbyResult::decode(&[lobby_action::NAME_CHECK, 1]).unwrap();
        assert_eq!(result.outcome, Ok(Vec::new()));
    }

    #[test]
    fn too_many_items_is_an_error() {
        let mut b = record("Aran", 1);
        // The record ends: item count, id (4 bytes), plus, avatar count.
        let at = b.len() - 7;
        assert_eq!(b[at], 1);
        b[at] = 10;
        let mut data = vec![lobby_action::LIST, 1, 1];
        data.extend(b);
        assert!(matches!(
            LobbyResult::decode(&data),
            Err(CodecError::Invalid(_))
        ));
    }

    #[test]
    fn start_is_the_name_alone_and_its_result_is_one_or_two() {
        assert_eq!(start("Bo").unwrap(), [2, 0, b'B', b'o']);
        assert_eq!(decode_start_result(&[1]), Ok(Ok(())));
        assert_eq!(decode_start_result(&[2, 0x09, 0x04]), Ok(Err(0x409)));
        assert!(decode_start_result(&[3]).is_err());
        assert!(decode_start_result(&[2, 0x09]).is_err());
    }

    pub(crate) fn entered_payload(others: &[(i64, &str)], frame: Option<&str>) -> Vec<u8> {
        let mut b = vec![1];
        s(&mut b, "");
        s(&mut b, "testzone");
        for v in [10.5f32, 0.0, -20.25] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        s(&mut b, "man");
        b.extend_from_slice(&180i32.to_le_bytes());
        b.extend_from_slice(&200i32.to_le_bytes());
        b.extend_from_slice(&(others.len() as u16).to_le_bytes());
        for (id, name) in others {
            b.extend_from_slice(&id.to_le_bytes());
            s(&mut b, name);
            for v in [1.0f32, 2.0, 3.0] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.push(1);
            b.push(6);
            b.extend_from_slice(&900i64.to_le_bytes());
            s(&mut b, "woman");
        }
        if let Some(frame) = frame {
            s(&mut b, frame);
        }
        b
    }

    #[test]
    fn an_arrival_reads_up_to_the_frame_region() {
        let mut data = entered_payload(&[(77, "Dana")], Some("1/2"));
        data.push(1); // restored
        data.extend_from_slice(&1u16.to_le_bytes()); // one seated
        data.extend_from_slice(&77i64.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes()); // one heading, Dana's
        data.extend_from_slice(&0x2000u16.to_le_bytes());
        data.extend_from_slice(&0x4000u16.to_le_bytes()); // the character's own
        data.extend_from_slice(&[9, 9, 9]); // fields this link does not read yet
        let entered = decode_enter_world_result(&data).unwrap().unwrap();
        assert_eq!(entered.restored, Some(true));
        assert_eq!(entered.seated, [77]);
        assert_eq!(entered.other_headings, [0x2000]);
        assert_eq!(entered.heading, Some(0x4000));
        assert_eq!(entered.zone, "testzone");
        assert_eq!((entered.x, entered.y, entered.z), (10.5, 0.0, -20.25));
        assert_eq!(entered.gender, "man");
        assert_eq!((entered.hp, entered.max_hp), (180, 200));
        assert_eq!(entered.frame_region, "1/2");
        assert_eq!(entered.unread_tail, 3);
        let dana = &entered.others[0];
        assert_eq!((dana.character_id, dana.name.as_str()), (77, "Dana"));
        assert_eq!((dana.x, dana.y, dana.z), (1.0, 2.0, 3.0));
        assert_eq!(dana.equipped, [(6, 900)]);
        assert_eq!(dana.gender, "woman");
    }

    #[test]
    fn an_arrival_without_a_frame_region_has_an_empty_one() {
        let entered = decode_enter_world_result(&entered_payload(&[], None))
            .unwrap()
            .unwrap();
        assert_eq!(entered.frame_region, "");
        assert_eq!(entered.unread_tail, 0);
        assert!(entered.others.is_empty());
        assert_eq!((entered.restored, entered.heading), (None, None));
    }

    #[test]
    fn an_arrivals_tail_may_end_after_any_group() {
        let base = entered_payload(&[], Some("1/2"));

        // The restored flag alone.
        let mut data = base.clone();
        data.push(0);
        let entered = decode_enter_world_result(&data).unwrap().unwrap();
        assert_eq!((entered.restored, entered.heading), (Some(false), None));

        // The flag and the seated list, no headings.
        let mut data = base.clone();
        data.push(0);
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&5i64.to_le_bytes());
        let entered = decode_enter_world_result(&data).unwrap().unwrap();
        assert_eq!(
            (entered.seated.as_slice(), entered.heading),
            (&[5i64][..], None)
        );

        // Nobody seated, nobody listed, the character's own heading.
        let mut data = base.clone();
        data.extend_from_slice(&[0, 0, 0, 0, 0]);
        data.extend_from_slice(&0x1234u16.to_le_bytes());
        let entered = decode_enter_world_result(&data).unwrap().unwrap();
        assert_eq!(entered.heading, Some(0x1234));
        assert_eq!(entered.unread_tail, 0);

        // A heading count that does not match the list is an error.
        let mut data = base;
        data.extend_from_slice(&[0, 0, 0, 3, 0]);
        assert!(matches!(
            decode_enter_world_result(&data),
            Err(CodecError::Invalid(_))
        ));
    }

    #[test]
    fn a_refused_entry_carries_the_reason_and_nothing_else() {
        let mut data = vec![0];
        s(&mut data, "character not found");
        assert_eq!(
            decode_enter_world_result(&data),
            Ok(Err("character not found".to_owned()))
        );
    }

    #[test]
    fn a_cut_arrival_is_an_error() {
        let data = entered_payload(&[(77, "Dana")], None);
        assert!(decode_enter_world_result(&data[..data.len() - 3]).is_err());
    }

    #[test]
    fn self_id_is_eight_bytes() {
        assert_eq!(decode_self_id(&42i64.to_le_bytes()), Ok(42));
        assert_eq!(decode_self_id(&(-1i64).to_le_bytes()), Ok(-1));
        assert!(decode_self_id(&[0; 7]).is_err());
        assert!(decode_self_id(&[0; 9]).is_err());
    }
}
