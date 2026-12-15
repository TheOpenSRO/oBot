//! Attacking a monster: OpenSRO's own request and its result.
//!
//! From OpenSRO's server code (`server/internal/session/combat.go`,
//! `keepup.go`):
//!
//! - The request is the character's name and the monster's id. A trailing
//!   byte would name another kind of target; without it the id is a
//!   monster's.
//! - One request is the whole fight: the server repeats the swing until the
//!   monster is dead, and sends a result for every blow.
//! - A refusal is a result whose first field says why. From out of reach it
//!   says "too far away", and the server sends where it has the monster
//!   just before. For some seconds after arriving in the world the
//!   character may not attack at all.
//! - A request made before the weapon may swing again is not answered at
//!   once: the swing is made when it may.
//! - The result has grown by appending, so a reader takes the fields that
//!   are there.
//!
//! And a monster's blow (`server/internal/session/monsterstrike.go`): the
//! server tells everyone in view of each blow a monster strikes at a
//! character, the character itself included. The message has grown by
//! appending too; its first 33 bytes are read here.

use crate::codec::{put_string, CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: attack.
    pub const ATTACK: u16 = 0x0060;
    /// Server to the attacker: a blow's outcome, or a refusal.
    pub const RESULT: u16 = 0x0061;
    /// Server to everyone in view: a monster's blow at a character.
    pub const MONSTER_ATTACKED: u16 = 0x007d;
    /// Server to everyone in the caster's zone but the caster: another's
    /// skill, as it starts and as it acts (OpenSRO's `OpSkillCast`,
    /// `server/internal/session/friendlycast.go`).
    pub const SKILL_CAST: u16 = 0x00fa;
}

/// The fields every [`op::SKILL_CAST`] has.
const CAST_MIN: usize = 43;

/// A [`op::SKILL_CAST`]'s caster kind for a character.
pub const CASTER_CHARACTER: u8 = 0;

/// A [`op::SKILL_CAST`]'s target kind for a monster.
pub const CAST_AT_MONSTER: u8 = 1;

/// One [`op::SKILL_CAST`]: somebody else's skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cast {
    /// Who cast it: a character's id, or a monster's.
    pub caster: i64,
    /// [`CASTER_CHARACTER`], or 1 for a monster.
    pub caster_kind: u8,
    /// The skill.
    pub skill: i64,
    /// What it is cast at: none 0, [`CAST_AT_MONSTER`], the ground 2, a
    /// character 3.
    pub target_kind: u8,
    /// The monster or character it is cast at.
    pub target: i64,
}

/// Decodes an [`op::SKILL_CAST`]: `{i64 caster, u8 caster kind, i64 skill,
/// u32 cast id, u8 phase, u8 target kind, i64 target, f32 x, y, z}`, 43
/// bytes. What follows (the act's blows) is not read.
pub fn decode_cast(data: &[u8]) -> Result<Cast, CodecError> {
    if data.len() < CAST_MIN {
        return Err(CodecError::Truncated("the cast's fixed fields"));
    }
    let i64_at = |at: usize| {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&data[at..at + 8]);
        i64::from_le_bytes(bytes)
    };
    Ok(Cast {
        caster: i64_at(0),
        caster_kind: data[8],
        skill: i64_at(9),
        target_kind: data[22],
        target: i64_at(23),
    })
}

/// The fields every [`op::MONSTER_ATTACKED`] has.
const BLOW_MIN: usize = 33;

/// One [`op::MONSTER_ATTACKED`]: a monster's blow at a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonsterBlow {
    /// The monster.
    pub monster: i64,
    /// The character it struck at, by the id the server tells a character
    /// as its own.
    pub target: i64,
    /// What it took; nothing when it was blocked.
    pub damage: i32,
    /// Whether the target's shield blocked it.
    pub blocked: bool,
    /// Whether it killed the target.
    pub target_died: bool,
    /// Whether this is the damage of a lasting state and not a blow.
    pub status_tick: bool,
    /// The health the target has left.
    pub target_hp: i32,
}

/// Decodes an [`op::MONSTER_ATTACKED`]. What follows the 33 bytes (a wall,
/// the monster's skill, the blows of a swing, a knock) is not read.
pub fn decode_monster_blow(data: &[u8]) -> Result<MonsterBlow, CodecError> {
    if data.len() < BLOW_MIN {
        return Err(CodecError::Truncated("the blow's fixed fields"));
    }
    let i32_at =
        |at: usize| i32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let i64_at = |at: usize| {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&data[at..at + 8]);
        i64::from_le_bytes(bytes)
    };
    let flags = data[20];
    Ok(MonsterBlow {
        monster: i64_at(0),
        target: i64_at(8),
        damage: i32_at(16),
        blocked: flags & 0x02 != 0,
        target_died: flags & 0x04 != 0,
        status_tick: flags & 0x08 != 0,
        target_hp: i32_at(21),
    })
}

/// The fixed fields every result has after its first.
const RESULT_MIN: usize = 18;

/// The request to attack a monster.
pub fn request(character: &str, monster: i64) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    out.extend_from_slice(&monster.to_le_bytes());
    Ok(out)
}

/// One [`op::RESULT`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttackResult {
    /// Why the attack was refused; empty for a blow. A refusal's other
    /// fields say nothing, but for [`AttackResult::monster`].
    pub error: String,
    /// What the blow took from the monster.
    pub monster_damage: i32,
    /// The health the monster has left.
    pub monster_remaining_hp: i32,
    /// Whether the blow killed it.
    pub monster_died: bool,
    /// What the monster's answer took from the character.
    pub player_damage_taken: i32,
    /// The character's health.
    pub player_hp: i32,
    /// Whether the monster's answer killed the character.
    pub player_died: bool,
    /// Whether the character's blow was a critical one.
    pub player_critical: bool,
    /// The monster the result is about, when the result names one.
    pub monster: Option<i64>,
    /// The experience a kill earned.
    pub exp_gained: i64,
    /// The skill a blow came from; `None` for a plain swing, for a refusal
    /// and from a server that does not say.
    pub skill: Option<u32>,
    /// Whether the result answers a skill the character used on itself:
    /// the server repeats the request's kind of target, and this is "none".
    pub self_cast: bool,
}

/// Decodes an [`op::RESULT`].
pub fn decode_result(data: &[u8]) -> Result<AttackResult, CodecError> {
    let mut r = Reader::new(data);
    let error = r.string("the result's error")?;
    let rest = r.rest();
    if rest.len() < RESULT_MIN {
        return Err(CodecError::Truncated("the result's fixed fields"));
    }
    let i32_at =
        |at: usize| i32::from_le_bytes([rest[at], rest[at + 1], rest[at + 2], rest[at + 3]]);
    let i64_at = |at: usize| {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&rest[at..at + 8]);
        i64::from_le_bytes(bytes)
    };
    Ok(AttackResult {
        error,
        monster_damage: i32_at(0),
        monster_remaining_hp: i32_at(4),
        monster_died: rest[8] != 0,
        player_damage_taken: i32_at(9),
        player_hp: i32_at(13),
        player_died: rest[17] != 0,
        player_critical: rest.len() >= 33 && rest[32] != 0,
        // 0 is the server's "not known".
        monster: (rest.len() >= 42).then(|| i64_at(34)).filter(|id| *id != 0),
        exp_gained: if rest.len() >= 51 { i64_at(43) } else { 0 },
        skill: crate::skill::skill_of_blow(rest),
        self_cast: rest.len() >= 43 && rest[42] == 0,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A cast as the server writes it.
    pub(crate) fn cast_bytes(cast: &Cast) -> Vec<u8> {
        let mut out = cast.caster.to_le_bytes().to_vec();
        out.push(cast.caster_kind);
        out.extend_from_slice(&cast.skill.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes());
        out.push(0);
        out.push(cast.target_kind);
        out.extend_from_slice(&cast.target.to_le_bytes());
        out.extend_from_slice(&[0u8; 12]);
        out
    }

    #[test]
    fn reads_a_cast_and_refuses_a_short_one() {
        let cast = Cast {
            caster: 8,
            caster_kind: CASTER_CHARACTER,
            skill: 3,
            target_kind: CAST_AT_MONSTER,
            target: 5,
        };
        let mut bytes = cast_bytes(&cast);
        assert_eq!(bytes.len(), CAST_MIN);
        assert_eq!(decode_cast(&bytes).unwrap(), cast);
        bytes.push(0xab);
        assert_eq!(decode_cast(&bytes).unwrap(), cast, "the act's blows follow");
        assert!(decode_cast(&bytes[..CAST_MIN - 1]).is_err());
    }

    /// A monster's blow as the server writes one with nothing appended.
    pub(crate) fn blow_bytes(b: &MonsterBlow) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&b.monster.to_le_bytes());
        out.extend_from_slice(&b.target.to_le_bytes());
        out.extend_from_slice(&b.damage.to_le_bytes());
        let mut flags = 0u8;
        if b.blocked {
            flags |= 0x02;
        }
        if b.target_died {
            flags |= 0x04;
        }
        if b.status_tick {
            flags |= 0x08;
        }
        out.push(flags);
        out.extend_from_slice(&b.target_hp.to_le_bytes());
        out.extend_from_slice(&0i64.to_le_bytes());
        out
    }

    #[test]
    fn reads_a_monsters_blow_and_what_is_appended_to_it() {
        let blow = MonsterBlow {
            monster: 5,
            target: 7,
            damage: 12,
            blocked: false,
            target_died: true,
            status_tick: false,
            target_hp: 0,
        };
        let mut bytes = blow_bytes(&blow);
        assert_eq!(bytes.len(), 33);
        assert_eq!(decode_monster_blow(&bytes), Ok(blow));
        // A critical blow's flag and a later build's appended fields change
        // nothing that is read.
        bytes[20] |= 0x01;
        bytes.extend_from_slice(&[9; 17]);
        assert_eq!(decode_monster_blow(&bytes), Ok(blow));
        assert!(decode_monster_blow(&bytes[..32]).is_err());
        let tick = MonsterBlow {
            blocked: true,
            target_died: false,
            status_tick: true,
            ..blow
        };
        assert_eq!(decode_monster_blow(&blow_bytes(&tick)), Ok(tick));
    }

    /// A result as the server writes one that has no wall and no action
    /// block: the error, 34 fixed bytes, the monster, the target type and
    /// the two experience fields.
    pub(crate) fn result_bytes(r: &AttackResult) -> Vec<u8> {
        let mut out = (r.error.len() as u16).to_le_bytes().to_vec();
        out.extend_from_slice(r.error.as_bytes());
        let mut buf = [0u8; 34];
        buf[0..4].copy_from_slice(&r.monster_damage.to_le_bytes());
        buf[4..8].copy_from_slice(&r.monster_remaining_hp.to_le_bytes());
        buf[8] = u8::from(r.monster_died);
        buf[9..13].copy_from_slice(&r.player_damage_taken.to_le_bytes());
        buf[13..17].copy_from_slice(&r.player_hp.to_le_bytes());
        buf[17] = u8::from(r.player_died);
        buf[32] = u8::from(r.player_critical);
        out.extend_from_slice(&buf);
        out.extend_from_slice(&r.monster.unwrap_or(0).to_le_bytes());
        out.push(u8::from(!r.self_cast));
        out.extend_from_slice(&r.exp_gained.to_le_bytes());
        out.extend_from_slice(&0i64.to_le_bytes());
        if let Some(skill) = r.skill {
            out.extend_from_slice(&crate::skill::tests::action_tail(skill));
        }
        out
    }

    /// A blow that did not kill.
    pub(crate) fn blow(monster: i64, damage: i32, left: i32) -> AttackResult {
        AttackResult {
            error: String::new(),
            monster_damage: damage,
            monster_remaining_hp: left,
            monster_died: false,
            player_damage_taken: 0,
            player_hp: 0,
            player_died: false,
            player_critical: false,
            monster: Some(monster),
            exp_gained: 0,
            skill: None,
            self_cast: false,
        }
    }

    /// A refusal.
    pub(crate) fn refusal(monster: Option<i64>, why: &str) -> AttackResult {
        AttackResult {
            error: why.to_owned(),
            monster,
            ..blow(0, 0, 0)
        }
    }

    #[test]
    fn the_request_is_the_name_and_the_id() {
        let mut want = vec![2, 0, b'B', b'o'];
        want.extend_from_slice(&77i64.to_le_bytes());
        assert_eq!(request("Bo", 77).unwrap(), want);
    }

    #[test]
    fn reads_a_blow() {
        let sent = AttackResult {
            player_damage_taken: 12,
            player_hp: 188,
            player_critical: true,
            exp_gained: 40,
            skill: None,
            self_cast: false,
            monster_died: true,
            ..blow(9, 55, 0)
        };
        let bytes = result_bytes(&sent);
        assert_eq!(bytes.len(), 2 + 34 + 8 + 1 + 16);
        assert_eq!(decode_result(&bytes).unwrap(), sent);
    }

    #[test]
    fn reads_a_refusal_with_and_without_its_monster() {
        let named = refusal(Some(9), "too far away");
        assert_eq!(decode_result(&result_bytes(&named)).unwrap(), named);
        let bare = refusal(None, "malformed request");
        assert_eq!(decode_result(&result_bytes(&bare)).unwrap(), bare);
    }

    #[test]
    fn tells_the_answer_to_a_skill_on_oneself() {
        let own = AttackResult {
            self_cast: true,
            ..refusal(None, "not enough mana")
        };
        assert_eq!(decode_result(&result_bytes(&own)).unwrap(), own);
        // The oldest form of the result says nothing of the kind.
        let bytes = result_bytes(&own);
        assert!(!decode_result(&bytes[..bytes.len() - 17]).unwrap().self_cast);
    }

    #[test]
    fn reads_the_skill_a_blow_came_from() {
        let plain = blow(1, 30, 70);
        assert_eq!(decode_result(&result_bytes(&plain)).unwrap().skill, None);
        let skilled = AttackResult {
            skill: Some(31),
            ..plain
        };
        assert_eq!(decode_result(&result_bytes(&skilled)).unwrap(), skilled);
    }

    #[test]
    fn reads_the_short_forms_and_refuses_less_than_the_fixed_fields() {
        let sent = AttackResult {
            player_critical: true,
            exp_gained: 40,
            skill: None,
            self_cast: false,
            ..blow(9, 55, 3)
        };
        let bytes = result_bytes(&sent);
        // Cut before the monster's id: no monster, no experience, but the
        // critical flag is still there.
        let short = decode_result(&bytes[..2 + 34]).unwrap();
        assert_eq!((short.monster, short.exp_gained), (None, 0));
        assert!(short.player_critical);
        assert_eq!(short.monster_remaining_hp, 3);
        // The oldest form: the fixed fields alone.
        let oldest = decode_result(&bytes[..2 + 18]).unwrap();
        assert!(!oldest.player_critical);
        assert_eq!(oldest.monster_damage, 55);
        assert!(decode_result(&bytes[..2 + 17]).is_err());
        assert!(decode_result(&[5]).is_err());
    }
}
