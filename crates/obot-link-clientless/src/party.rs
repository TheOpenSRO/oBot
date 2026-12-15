//! Parties: forming one, inviting, answering an invitation, leaving, and
//! what the server tells of a party's members.
//!
//! From OpenSRO's server code (`server/internal/party/wire.go`,
//! `server/internal/party/party.go` and `server/internal/session/party.go`).
//!
//! - A player is named by the same number their body in view has.
//! - Forming a party and inviting into one both reach the other player as
//!   an invitation, of the kind "form" or "join", with the inviter's number
//!   and the party's settings. The invited player answers on the same
//!   opcode; only "yes" (the bytes 1, 1) accepts.
//! - Refusals come to the inviter and to the invited as a 2 and a code.
//! - A member who joins gets the whole party; the others get the joiner's
//!   record. Later changes come as a record holding only what changed.
//! - A record says which of its fields it holds by a mask, and holds them
//!   in a fixed order.
//! - Health and mana come as one byte, a tenth of the whole in each half.
//!   A full record counts health 0 to 10; a change counts it 0 for none and
//!   otherwise 1 to 11, one more than the tenths. Mana is 0 to 10 in both.
//! - The messages for party matching (0x7069 to 0x706d, 0x306e) are not
//!   read here.

use crate::codec::{CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: form a party with a player.
    pub const CREATE: u16 = 0x7060;
    /// Server to client, to the inviter: the forming's answer.
    pub const CREATE_ACK: u16 = 0xb060;
    /// Client to server: leave the party.
    pub const LEAVE: u16 = 0x7061;
    /// Client to server: invite a player into the party.
    pub const INVITE: u16 = 0x7062;
    /// Server to client, to the inviter: an invitation's refusal.
    pub const INVITE_ACK: u16 = 0xb062;
    /// Client to server: put a member out.
    pub const KICK: u16 = 0x7063;
    /// Server to client: the whole party, to a member who just joined.
    pub const INFO: u16 = 0x3065;
    /// Server to client, to the invited: the joining's answer.
    pub const JOIN_ACK: u16 = 0xb067;
    /// Server to client: an invitation. Client to server: its answer.
    pub const INVITATION: u16 = 0x3080;
    /// Server to client: something happened in the party.
    pub const EVENT: u16 = 0x3864;
}

/// The settings' bits.
pub mod flag {
    /// Experience is shared.
    pub const EXP_SHARE: u8 = 0x01;
    /// Items are shared.
    pub const ITEM_SHARE: u8 = 0x02;
    /// Any member may invite.
    pub const ANYONE_INVITES: u8 = 0x04;
}

/// The kinds of invitation this module reads.
pub mod invite {
    /// To form a party with the inviter.
    pub const FORM: u8 = 2;
    /// To join the inviter's party.
    pub const JOIN: u8 = 3;
}

/// The reasons a member left.
pub mod reason {
    /// Logged out.
    pub const LOGOUT: u8 = 1;
    /// Left.
    pub const LEAVE: u8 = 2;
    /// Moved to another server.
    pub const SERVER_MOVE: u8 = 3;
    /// Put out by the leader.
    pub const KICKED: u8 = 4;
}

/// The codes the invited player's "no" carries.
pub mod decline {
    /// No to forming a party.
    pub const FORM: u16 = 0x2c0c;
    /// No to joining one.
    pub const JOIN: u16 = 0x2c17;
}

mod mask {
    pub const NAME: u8 = 0x01;
    pub const LEVEL: u8 = 0x02;
    pub const HP_MP: u8 = 0x04;
    pub const MASTERY: u8 = 0x08;
    pub const ID: u8 = 0x10;
    pub const POSITION: u8 = 0x20;
    pub const GUILD: u8 = 0x40;
    pub const JOB: u8 = 0x80;
}

mod kind {
    pub const DISSOLVED: u8 = 1;
    pub const JOINED: u8 = 2;
    pub const LEFT: u8 = 3;
    pub const UPDATE: u8 = 6;
    pub const LEADER: u8 = 9;
}

/// What a refusal's code means, in words, for the codes the server's code
/// names; `None` for any other.
pub fn refusal_words(code: u16) -> Option<&'static str> {
    Some(match code {
        0 => "that player cannot be found",
        2 => "the invitation could not be delivered",
        3 => "that is not a player",
        4 => "that player is too far",
        0x2c06 => "that player is busy",
        0x2c09 => "the character cannot form a party now",
        0x2c0a => "the character's level is too low to form a party",
        0x2c0c => "the player declined to form a party",
        0x2c0d => "the party cannot be found",
        0x2c0e => "the inviter cannot be found",
        0x2c0f => "that player is not valid",
        0x2c10 => "the invitation ran out",
        0x2c12 => "that player is already a member",
        0x2c13 | 0x2c14 => "the party is full",
        0x2c17 => "the player declined to join",
        0x2c18 => "that player is in another party",
        0x2c1f => "an invitation is already open",
        0x2c20 => "the party's settings differ",
        0x2c23 => "the players' jobs do not go together",
        0x2c25 => "that player is listed in party matching",
        _ => return None,
    })
}

/// The request to form a party with the player `target`.
pub fn create_request(target: u32, flags: u8) -> Vec<u8> {
    let mut out = target.to_le_bytes().to_vec();
    out.push(flags);
    out
}

/// The request that names one player: [`op::INVITE`] and [`op::KICK`].
pub fn player_request(player: u32) -> Vec<u8> {
    player.to_le_bytes().to_vec()
}

/// The answer to an invitation of `kind`.
pub fn answer(kind: u8, accept: bool) -> Vec<u8> {
    if accept {
        return vec![1, 1];
    }
    let code = if kind == invite::JOIN {
        decline::JOIN
    } else {
        decline::FORM
    };
    let mut out = vec![2];
    out.extend_from_slice(&code.to_le_bytes());
    out
}

/// An invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invitation {
    /// [`invite::FORM`] or [`invite::JOIN`].
    pub kind: u8,
    /// The inviter.
    pub inviter: u32,
    /// The party's settings.
    pub flags: u8,
}

/// Decodes the server's [`op::INVITATION`]. `None` for a kind that is not
/// a party's: the opcode carries other invitations too.
pub fn decode_invitation(data: &[u8]) -> Result<Option<Invitation>, CodecError> {
    let mut r = Reader::new(data);
    let kind = r.u8("the invitation's kind")?;
    if kind != invite::FORM && kind != invite::JOIN {
        return Ok(None);
    }
    let inviter = r.u32("the inviter")?;
    let flags = r.u8("the settings")?;
    r.finish()?;
    Ok(Some(Invitation {
        kind,
        inviter,
        flags,
    }))
}

/// Decodes an answer that is a 1 and a number, or a 2 and a code:
/// [`op::CREATE_ACK`], [`op::INVITE_ACK`] and [`op::JOIN_ACK`]. `Err` holds
/// the refusal's code.
pub fn decode_ack(data: &[u8]) -> Result<Result<u32, u16>, CodecError> {
    let mut r = Reader::new(data);
    let answer = match r.u8("the result")? {
        1 => Ok(r.u32("the player")?),
        2 => Err(r.u16("the code")?),
        other => return Err(CodecError::Invalid(format!("the result {other}"))),
    };
    r.finish()?;
    Ok(answer)
}

/// A member's record. A field the record did not hold is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Record {
    /// The member's number.
    pub id: Option<u32>,
    /// Their name.
    pub name: Option<String>,
    /// Their level.
    pub level: Option<u8>,
    /// The byte of health and mana: health in the low half, mana in the
    /// high half. See the module's text for what each counts.
    pub hp_mp: Option<u8>,
    /// Their guild's name; empty for none.
    pub guild: Option<String>,
}

fn record(r: &mut Reader<'_>) -> Result<Record, CodecError> {
    let mut out = Record::default();
    let mask = r.u8("the record's mask")?;
    if mask & mask::ID != 0 {
        out.id = Some(r.u32("the member")?);
    }
    if mask & mask::NAME != 0 {
        out.name = Some(r.string("the member's name")?);
        r.u32("the member's model")?;
    }
    if mask & mask::LEVEL != 0 {
        out.level = Some(r.u8("the member's level")?);
    }
    if mask & mask::HP_MP != 0 {
        out.hp_mp = Some(r.u8("the member's health and mana")?);
    }
    if mask & mask::POSITION != 0 {
        // A region with its top bit set is a dungeon's, and writes the
        // three coordinates wider.
        let region = r.u16("the member's region")?;
        for _ in 0..3 {
            if region & 0x8000 != 0 {
                r.u32("the member's place")?;
            } else {
                r.u16("the member's place")?;
            }
        }
        r.u32("the member's world")?;
    }
    if mask & mask::GUILD != 0 {
        out.guild = Some(r.string("the member's guild")?);
    }
    if mask & mask::JOB != 0 {
        r.u8("the member's job")?;
    }
    if mask & mask::MASTERY != 0 {
        r.u32("the member's first mastery")?;
        r.u32("the member's second mastery")?;
    }
    Ok(out)
}

/// The tenths of health and mana, each 0 to 10, of a full record's byte.
pub fn tenths_of_full(hp_mp: u8) -> (u8, u8) {
    ((hp_mp & 0x0f).min(10), (hp_mp >> 4).min(10))
}

/// The tenths of health and mana, each 0 to 10, of a change's byte.
pub fn tenths_of_change(hp_mp: u8) -> (u8, u8) {
    (
        (hp_mp & 0x0f).saturating_sub(1).min(10),
        (hp_mp >> 4).min(10),
    )
}

/// The whole party.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// The party's number.
    pub id: u32,
    /// The leader.
    pub leader: u32,
    /// The settings.
    pub flags: u8,
    /// The members' full records.
    pub members: Vec<Record>,
}

/// Decodes [`op::INFO`].
pub fn decode_info(data: &[u8]) -> Result<Info, CodecError> {
    let mut r = Reader::new(data);
    let mask = r.u8("the party's mask")?;
    let id = r.u32("the party")?;
    let (mut leader, mut flags) = (0, 0);
    if mask & 1 != 0 {
        leader = r.u32("the leader")?;
        flags = r.u8("the settings")?;
    }
    let mut members = Vec::new();
    if mask & 2 != 0 {
        for _ in 0..r.u8("the number of members")? {
            members.push(record(&mut r)?);
        }
    }
    r.finish()?;
    Ok(Info {
        id,
        leader,
        flags,
        members,
    })
}

/// Something that happened in the party.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The party is no more.
    Dissolved,
    /// A player joined: their full record.
    Joined(Record),
    /// A member left.
    Left {
        /// Who.
        id: u32,
        /// One of [`reason`]'s numbers.
        reason: u8,
    },
    /// Something about a member changed: a record of what did.
    Changed {
        /// Who.
        id: u32,
        /// What changed.
        record: Record,
    },
    /// A new leader.
    Leader(u32),
}

/// Decodes [`op::EVENT`]. `None` for a kind this module does not read.
pub fn decode_event(data: &[u8]) -> Result<Option<Event>, CodecError> {
    let mut r = Reader::new(data);
    let event = match r.u8("the event's kind")? {
        kind::DISSOLVED => {
            r.u16("the code")?;
            Event::Dissolved
        }
        kind::JOINED => Event::Joined(record(&mut r)?),
        kind::LEFT => Event::Left {
            id: r.u32("the member")?,
            reason: r.u8("the reason")?,
        },
        kind::UPDATE => Event::Changed {
            id: r.u32("the member")?,
            record: record(&mut r)?,
        },
        kind::LEADER => Event::Leader(r.u32("the leader")?),
        _ => return Ok(None),
    };
    r.finish()?;
    Ok(Some(event))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::codec::put_string;

    /// The bytes of a full record, as the server writes one.
    pub(crate) fn full_record(id: u32, name: &str, level: u8, hp_mp: u8, guild: &str) -> Vec<u8> {
        let mut out = vec![0xff];
        out.extend_from_slice(&id.to_le_bytes());
        put_string(&mut out, name).unwrap();
        out.extend_from_slice(&11_u32.to_le_bytes());
        out.push(level);
        out.push(hp_mp);
        // A field region: three u16 coordinates.
        out.extend_from_slice(&0x0102_u16.to_le_bytes());
        for v in [960_u16, 0, 960] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&id.to_le_bytes());
        put_string(&mut out, guild).unwrap();
        out.push(4);
        out.extend_from_slice(&257_u32.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out
    }

    /// The bytes of the whole party, as the server writes them.
    pub(crate) fn info_bytes(id: u32, leader: u32, flags: u8, members: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0xff];
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&leader.to_le_bytes());
        out.push(flags);
        out.push(members.len() as u8);
        for member in members {
            out.extend_from_slice(member);
        }
        out
    }

    /// The bytes of an event of `kind`, as the server writes them.
    pub(crate) fn event_bytes(kind: u8, rest: &[u8]) -> Vec<u8> {
        let mut out = vec![kind];
        out.extend_from_slice(rest);
        out
    }

    #[test]
    fn writes_the_requests() {
        assert_eq!(create_request(0x0102_0304, 5), [4, 3, 2, 1, 5]);
        assert_eq!(player_request(7), [7, 0, 0, 0]);
        assert_eq!(answer(invite::FORM, true), [1, 1]);
        assert_eq!(answer(invite::JOIN, true), [1, 1]);
        assert_eq!(answer(invite::FORM, false), [2, 0x0c, 0x2c]);
        assert_eq!(answer(invite::JOIN, false), [2, 0x17, 0x2c]);
    }

    #[test]
    fn reads_an_invitation_and_the_answers() {
        assert_eq!(
            decode_invitation(&[3, 9, 0, 0, 0, 5]).unwrap(),
            Some(Invitation {
                kind: invite::JOIN,
                inviter: 9,
                flags: 5
            })
        );
        // Another kind of invitation on the same opcode is not a party's.
        assert_eq!(decode_invitation(&[1, 9, 0, 0, 0]).unwrap(), None);
        assert!(decode_invitation(&[2, 9, 0]).is_err());
        assert_eq!(decode_ack(&[1, 9, 0, 0, 0]).unwrap(), Ok(9));
        assert_eq!(decode_ack(&[2, 0x10, 0x2c]).unwrap(), Err(0x2c10));
        assert_eq!(refusal_words(0x2c10), Some("the invitation ran out"));
        assert_eq!(refusal_words(0x7777), None);
        assert!(decode_ack(&[3]).is_err());
        assert!(decode_ack(&[1, 9, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn reads_the_whole_party() {
        let bytes = info_bytes(
            77,
            1,
            flag::EXP_SHARE | flag::ANYONE_INVITES,
            &[
                full_record(1, "Ann", 12, 0xa5, "Owls"),
                full_record(2, "Bob", 9, 0x3a, ""),
            ],
        );
        let info = decode_info(&bytes).unwrap();
        assert_eq!((info.id, info.leader, info.flags), (77, 1, 5));
        assert_eq!(info.members.len(), 2);
        let ann = &info.members[0];
        assert_eq!(
            (ann.id, ann.name.as_deref(), ann.level, ann.guild.as_deref()),
            (Some(1), Some("Ann"), Some(12), Some("Owls"))
        );
        // Health in the low half, mana in the high half.
        assert_eq!(tenths_of_full(ann.hp_mp.unwrap()), (5, 10));
        assert_eq!(tenths_of_full(info.members[1].hp_mp.unwrap()), (10, 3));
        let mut more = bytes.clone();
        more.push(0);
        assert_eq!(decode_info(&more), Err(CodecError::Trailing(1)));
        assert!(decode_info(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn reads_what_happens_in_a_party() {
        assert_eq!(
            decode_event(&event_bytes(1, &[0x0b, 0x2c])).unwrap(),
            Some(Event::Dissolved)
        );
        let joined = decode_event(&event_bytes(2, &full_record(3, "Cat", 20, 0xaa, ""))).unwrap();
        let Some(Event::Joined(cat)) = joined else {
            panic!("{joined:?}");
        };
        assert_eq!((cat.id, cat.name.as_deref()), (Some(3), Some("Cat")));
        assert_eq!(
            decode_event(&event_bytes(3, &[3, 0, 0, 0, reason::KICKED])).unwrap(),
            Some(Event::Left { id: 3, reason: 4 })
        );
        // A change of health alone: the member, then a record whose mask
        // names only that byte.
        let changed = decode_event(&event_bytes(6, &[2, 0, 0, 0, 0x04, 0x7b])).unwrap();
        assert_eq!(
            changed,
            Some(Event::Changed {
                id: 2,
                record: Record {
                    hp_mp: Some(0x7b),
                    ..Record::default()
                }
            })
        );
        // A change counts health one above its tenths, and 0 for none.
        assert_eq!(tenths_of_change(0x7b), (10, 7));
        assert_eq!(tenths_of_change(0x71), (0, 7));
        assert_eq!(tenths_of_change(0x70), (0, 7));
        // A change of place in a dungeon writes its coordinates wider.
        let mut place = vec![2, 0, 0, 0, 0x22, 31];
        place.extend_from_slice(&0x8001_u16.to_le_bytes());
        place.extend_from_slice(&[0; 12]);
        place.extend_from_slice(&[2, 0, 0, 0]);
        let Some(Event::Changed { record, .. }) = decode_event(&event_bytes(6, &place)).unwrap()
        else {
            panic!("no change");
        };
        assert_eq!(record.level, Some(31));
        assert_eq!(
            decode_event(&event_bytes(9, &[2, 0, 0, 0])).unwrap(),
            Some(Event::Leader(2))
        );
        assert_eq!(decode_event(&[5, 1, 2, 3]).unwrap(), None);
        assert!(decode_event(&event_bytes(3, &[3, 0, 0])).is_err());
    }
}
