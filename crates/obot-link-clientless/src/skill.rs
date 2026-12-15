//! Skills: what the character knows, learning one, and using one on a
//! monster.
//!
//! From OpenSRO's server code (`server/internal/session/skill.go`,
//! `combat.go`, `actionblock.go`):
//!
//! - The state request names the character; the answer has its level, its
//!   unspent skill points, its masteries and the ids of the skills it
//!   knows.
//! - A use names the skill and the monster. Its answer is an attack result
//!   ([`crate::attack`]): a refusal in words, or a blow. A blow that came
//!   from a skill ends with the skill's id, after a block that describes
//!   the action; [`skill_of_blow`] steps over that block.
//! - After a skill that does damage the server goes on with the plain
//!   swing by itself, as after an attack request.
//! - A learn names the skill; the answer is yes, or no with a reason.
//!   Answers come in the order of the requests.
//!
//! - A use may end with the kind of its target: 0 for none, which is how a
//!   skill is used on the character itself; 1 for a monster, which is also
//!   what a use without the byte means. The answer repeats a kind that is
//!   not 1 ([`crate::attack::AttackResult::self_cast`]).
//!
//! A skill on another player or on a point of the ground is asked with more
//! fields, which this link does not send yet.

use crate::codec::{put_string, CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: learn a skill.
    pub const LEARN: u16 = 0x0070;
    /// Server to client: whether it was learned.
    pub const LEARN_RESULT: u16 = 0x0071;
    /// Client to server: use a skill. Answered with an attack result.
    pub const USE: u16 = 0x0072;
    /// Client to server: the character's skill state.
    pub const STATE: u16 = 0x0075;
    /// Server to client: the skill state.
    pub const STATE_RESULT: u16 = 0x0076;
}

/// The request to learn a skill.
pub fn learn_request(character: &str, skill: i64) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    out.extend_from_slice(&skill.to_le_bytes());
    Ok(out)
}

/// The request to use a skill on a monster.
pub fn use_request(character: &str, skill: i64, monster: i64) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    out.extend_from_slice(&skill.to_le_bytes());
    out.extend_from_slice(&monster.to_le_bytes());
    Ok(out)
}

/// The request to use a skill on the character itself.
pub fn cast_request(character: &str, skill: i64) -> Result<Vec<u8>, CodecError> {
    let mut out = use_request(character, skill, 0)?;
    // The target's kind: none.
    out.push(0);
    Ok(out)
}

/// Decodes an [`op::LEARN_RESULT`]: learned, or the server's reason.
pub fn decode_learn_result(data: &[u8]) -> Result<Result<(), String>, CodecError> {
    let mut r = Reader::new(data);
    let ok = r.u8("the learn's answer")? != 0;
    let reason = r.string("the learn's reason")?;
    Ok(if ok { Ok(()) } else { Err(reason) })
}

/// The character's skill state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    /// The character's level.
    pub level: i32,
    /// Its unspent skill points.
    pub skill_points: i32,
    /// Its masteries: id and trained level.
    pub masteries: Vec<(i64, i32)>,
    /// The ids of the skills it knows.
    pub known: Vec<i64>,
}

/// Decodes an [`op::STATE_RESULT`]: the server's refusal, or the state. A
/// server that sends no list of known skills is read as none known.
pub fn decode_state(data: &[u8]) -> Result<Result<State, String>, CodecError> {
    let mut r = Reader::new(data);
    let error = r.string("the skill state's error")?;
    if !error.is_empty() {
        return Ok(Err(error));
    }
    let level = r.i32("the level")?;
    let skill_points = r.i32("the skill points")?;
    let mut masteries = Vec::new();
    for _ in 0..r.u16("the mastery count")? {
        masteries.push((r.i64("a mastery's id")?, r.i32("a mastery's level")?));
    }
    let mut known = Vec::new();
    if !r.rest().is_empty() {
        for _ in 0..r.u16("the known skill count")? {
            known.push(r.i64("a known skill")?);
        }
    }
    Ok(Ok(State {
        level,
        skill_points,
        masteries,
        known,
    }))
}

/// Where the action block starts in an attack result, counted from the end
/// of its error string: after the 59 fixed bytes and the 13 of the wall.
const ACTION_AT: usize = 72;
/// The byte an action block opens with.
const ACTION_MARKER: u8 = 0xab;

/// The skill a blow came from: the id that follows the action block of an
/// attack result. `rest` is the result after its error string. `None` for a
/// plain swing (the server writes 0), for a result without the block, and
/// for a block this reader cannot step over.
pub fn skill_of_blow(rest: &[u8]) -> Option<u32> {
    let block = rest.get(ACTION_AT..)?;
    if *block.first()? != ACTION_MARKER {
        return None;
    }
    // The marker, the target's id (4 bytes), the flags.
    let flags = *block.get(5)?;
    let mut at = 6;
    let damage = flags & 0x01 != 0;
    let mut targets = 0usize;
    if damage {
        let hits = *block.get(at)?;
        targets = usize::from(*block.get(at + 1)?);
        at += 2;
        for _ in 0..targets {
            at += 4; // the target's id
            for _ in 0..hits {
                let kind = *block.get(at)? & 0x7f;
                at += 1;
                at += match kind {
                    // Damage: a word of damage and flags, a word of states.
                    0 => 8,
                    // Knocked down or back: the same, and where the target
                    // was put (a region and three coordinates).
                    4 | 5 => 8 + 14,
                    // A wall: the word, and the wall's two health values.
                    7 => 8,
                    // Blocked, absorbed and the rest carry nothing more.
                    _ => 0,
                };
            }
        }
    }
    // The caster's own move.
    if flags & 0x0a != 0 {
        at += 14;
    }
    // One kind byte for each target, then the kind of the action's target.
    if damage {
        at += targets;
    }
    at += 1;
    let id = block.get(at..at + 4)?;
    let id = u32::from_le_bytes([id[0], id[1], id[2], id[3]]);
    (id != 0).then_some(id)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What follows an attack result's 59 fixed bytes when a blow came from
    /// an action: the wall's 13 bytes, a block with one target and one
    /// plain hit, and the skill's id.
    pub(crate) fn action_tail(skill: u32) -> Vec<u8> {
        let mut out = vec![0u8; 13];
        out.extend_from_slice(&block(0x01, &[&[0]]));
        out.extend_from_slice(&skill.to_le_bytes());
        out
    }

    /// An action block: `targets` holds, for each target, the kind byte of
    /// each of its hits.
    fn block(flags: u8, targets: &[&[u8]]) -> Vec<u8> {
        let mut out = vec![ACTION_MARKER];
        out.extend_from_slice(&77u32.to_le_bytes());
        out.push(flags);
        if flags & 0x01 != 0 {
            out.push(targets[0].len() as u8);
            out.push(targets.len() as u8);
            for hits in targets {
                out.extend_from_slice(&77u32.to_le_bytes());
                for kind in *hits {
                    out.push(*kind);
                    let extra = match kind & 0x7f {
                        0 | 7 => 8,
                        4 | 5 => 22,
                        _ => 0,
                    };
                    out.extend(std::iter::repeat_n(0xee, extra));
                }
            }
        }
        if flags & 0x0a != 0 {
            out.extend_from_slice(&[0xdd; 14]);
        }
        if flags & 0x01 != 0 {
            out.extend(std::iter::repeat_n(1, targets.len()));
        }
        out.push(1);
        out
    }

    fn result_rest(block: &[u8], skill: u32) -> Vec<u8> {
        let mut out = vec![0u8; ACTION_AT];
        out.extend_from_slice(block);
        out.extend_from_slice(&skill.to_le_bytes());
        out
    }

    pub(crate) fn state_bytes(state: &Result<State, String>) -> Vec<u8> {
        let mut out = Vec::new();
        match state {
            Err(error) => put_string(&mut out, error).unwrap(),
            Ok(s) => {
                put_string(&mut out, "").unwrap();
                out.extend_from_slice(&s.level.to_le_bytes());
                out.extend_from_slice(&s.skill_points.to_le_bytes());
                out.extend_from_slice(&(s.masteries.len() as u16).to_le_bytes());
                for (id, level) in &s.masteries {
                    out.extend_from_slice(&id.to_le_bytes());
                    out.extend_from_slice(&level.to_le_bytes());
                }
                out.extend_from_slice(&(s.known.len() as u16).to_le_bytes());
                for id in &s.known {
                    out.extend_from_slice(&id.to_le_bytes());
                }
            }
        }
        out
    }

    pub(crate) fn learn_bytes(result: &Result<(), String>) -> Vec<u8> {
        let mut out = vec![u8::from(result.is_ok())];
        put_string(&mut out, result.as_ref().err().map_or("", |e| e.as_str())).unwrap();
        out
    }

    #[test]
    fn writes_the_requests() {
        let mut want = vec![2, 0, b'B', b'o'];
        want.extend_from_slice(&9i64.to_le_bytes());
        assert_eq!(learn_request("Bo", 9).unwrap(), want);
        let mut cast = want.clone();
        want.extend_from_slice(&41i64.to_le_bytes());
        assert_eq!(use_request("Bo", 9, 41).unwrap(), want);
        cast.extend_from_slice(&[0; 9]);
        assert_eq!(cast_request("Bo", 9).unwrap(), cast);
    }

    #[test]
    fn reads_a_learn_answer() {
        assert_eq!(decode_learn_result(&learn_bytes(&Ok(()))).unwrap(), Ok(()));
        let no = Err("not enough skill points".to_owned());
        assert_eq!(decode_learn_result(&learn_bytes(&no)).unwrap(), no);
        assert!(decode_learn_result(&[]).is_err());
    }

    #[test]
    fn reads_the_state_with_and_without_the_known_skills() {
        let state = State {
            level: 12,
            skill_points: 340,
            masteries: vec![(257, 12), (258, 0)],
            known: vec![3, 9_000_000_000],
        };
        let bytes = state_bytes(&Ok(state.clone()));
        assert_eq!(decode_state(&bytes).unwrap(), Ok(state.clone()));
        // Without the list of known skills at all.
        let short = &bytes[..bytes.len() - 2 - 16];
        assert_eq!(
            decode_state(short).unwrap(),
            Ok(State {
                known: vec![],
                ..state
            })
        );
        assert!(decode_state(&bytes[..bytes.len() - 1]).is_err());
        let refused = Err("no such character".to_owned());
        assert_eq!(decode_state(&state_bytes(&refused)).unwrap(), refused);
    }

    #[test]
    fn finds_the_skill_after_every_shape_of_action_block() {
        // One target, one plain hit.
        assert_eq!(
            skill_of_blow(&result_rest(&block(1, &[&[0]]), 31)),
            Some(31)
        );
        // Three hits on each of two targets: plain, the killing knock-back
        // and a blocked one; a wall and an absorbed one.
        let hits: [&[u8]; 2] = [&[0, 0x85, 2], &[7, 8, 4]];
        assert_eq!(skill_of_blow(&result_rest(&block(1, &hits), 32)), Some(32));
        // With the caster's own move, in both of its flags.
        assert_eq!(
            skill_of_blow(&result_rest(&block(0x03, &[&[0]]), 33)),
            Some(33)
        );
        assert_eq!(
            skill_of_blow(&result_rest(&block(0x09, &[&[0]]), 34)),
            Some(34)
        );
        // No damage block at all.
        assert_eq!(skill_of_blow(&result_rest(&block(0x08, &[]), 35)), Some(35));
        assert_eq!(skill_of_blow(&result_rest(&block(0, &[]), 36)), Some(36));
        // A plain swing.
        assert_eq!(skill_of_blow(&result_rest(&block(1, &[&[0]]), 0)), None);
        // The helper the other tests use.
        let mut rest = vec![0u8; 59];
        rest.extend_from_slice(&action_tail(37));
        assert_eq!(skill_of_blow(&rest), Some(37));
    }

    #[test]
    fn a_result_without_a_whole_block_names_no_skill() {
        assert_eq!(skill_of_blow(&[0; 59]), None);
        assert_eq!(skill_of_blow(&[0; 72]), None);
        // No marker where the block would start.
        assert_eq!(skill_of_blow(&[0; 90]), None);
        let whole = result_rest(&block(1, &[&[0, 5]]), 31);
        for cut in ACTION_AT..whole.len() {
            assert_eq!(skill_of_blow(&whole[..cut]), None, "cut at {cut}");
        }
    }
}
