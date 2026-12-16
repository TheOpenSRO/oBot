//! Buffs: keep the character's own buffs up.
//!
//! The behaviour is given the ids of skills to cast on the character
//! itself. Whenever the character knows one and has no buff of it, it casts
//! it. It does not read the game's skill table, so it does not know which
//! skills leave a buff: a skill that took effect and left none within
//! [`GRACE`] is set aside, and so is one the game says the character cannot
//! use. One the game refuses for now (not ready, not enough mana) is tried
//! again after [`COOLING`]. The waiting times are this behaviour's own
//! choices; the refusals it knows are OpenSRO's words
//! (`server/internal/session/skill.go`).
//!
//! It works in the body lane, ahead of hunting and looting: a cast is an
//! action of the body, and the fight is taken up again after it.

use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::hunt::{reusing_for, DROP_REFUSALS};
use crate::link::{Action, GameEvent};
use crate::world::World;

/// How long to wait for the answer to a cast before asking again.
pub const RETRY: Duration = Duration::from_secs(2);

/// How long a skill the game refused for now is left alone.
pub const COOLING: Duration = Duration::from_secs(5);

/// How long after a cast took effect its buff may take to show.
pub const GRACE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum News {
    Used,
    /// Refused: left alone for the time the client said it still
    /// re-uses, or for [`COOLING`].
    Wait(Option<Duration>),
}

#[derive(Debug)]
struct Slot {
    id: i64,
    ready_at: Duration,
    set_aside: bool,
    news: Option<News>,
    /// When a cast was noticed to have taken effect, until its buff shows.
    used_at: Option<Duration>,
    /// The mana a cast costs, when the caller knows it.
    mana: Option<u32>,
    /// The ids of the same skill's higher levels: the slot is passed over
    /// while the character knows one of them.
    higher: Vec<i64>,
}

/// The buff-keeping behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Buffs {
    skills: Vec<Slot>,
}

impl Buffs {
    /// Keeps nothing up until it is given skills.
    pub fn new() -> Self {
        Buffs::default()
    }

    /// Adds a skill to keep up, after the ones already added.
    pub fn with_skill(mut self, id: i64) -> Self {
        self.skills.push(Slot {
            id,
            ready_at: Duration::ZERO,
            set_aside: false,
            news: None,
            used_at: None,
            mana: None,
            higher: Vec::new(),
        });
        self
    }

    /// Tells that added skills are levels of one skill, the highest first:
    /// only the highest the character knows is cast. (OpenSRO's server
    /// keeps every level a character learned as known: `skill.Store`'s
    /// `Learn` adds the level and keeps the ones before it.)
    pub fn same_skill(mut self, levels: &[i64]) -> Self {
        for (i, id) in levels.iter().enumerate() {
            for slot in self.skills.iter_mut().filter(|s| s.id == *id) {
                slot.higher = levels[..i].to_vec();
            }
        }
        self
    }

    /// Tells the mana a cast of an added skill costs: the skill is then
    /// left alone while the character has less.
    pub fn skill_mana(mut self, id: i64, mana: u32) -> Self {
        for slot in self.skills.iter_mut().filter(|s| s.id == id) {
            slot.mana = Some(mana);
        }
        self
    }
}

impl Behaviour for Buffs {
    fn name(&self) -> &str {
        "buffs"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        20
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        match event {
            GameEvent::SkillUsed { skill } => {
                if let Some(slot) = self.skills.iter_mut().find(|s| s.id == *skill) {
                    slot.news = Some(News::Used);
                }
            }
            GameEvent::SkillRefused { skill, reason } => {
                if let Some(slot) = self.skills.iter_mut().find(|s| s.id == *skill) {
                    if DROP_REFUSALS.contains(&reason.as_str()) {
                        slot.set_aside = true;
                    } else {
                        slot.news = Some(News::Wait(reusing_for(reason)));
                    }
                }
            }
            _ => {}
        }
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        for slot in &mut self.skills {
            match slot.news.take() {
                Some(News::Used) => slot.used_at = Some(now),
                Some(News::Wait(left)) => slot.ready_at = now + left.unwrap_or(COOLING),
                None => {}
            }
            if world.has_buff(slot.id) {
                slot.used_at = None;
            } else if slot
                .used_at
                .is_some_and(|at| now.saturating_sub(at) >= GRACE)
            {
                // It took effect and left no buff: not a skill to keep up.
                slot.used_at = None;
                slot.set_aside = true;
            }
        }
        // The dead cast nothing.
        if world.health().is_some_and(|h| h.current == 0) {
            return None;
        }
        let slot = self.skills.iter_mut().find(|s| {
            !s.set_aside
                && s.used_at.is_none()
                && now >= s.ready_at
                && world.knows_skill(s.id)
                && !s.higher.iter().any(|h| world.knows_skill(*h))
                && !world.has_buff(s.id)
                && s.mana
                    .is_none_or(|cost| world.mana().is_none_or(|m| m.current >= cost))
        })?;
        slot.ready_at = now + RETRY;
        Some(Action::CastSkill { skill: slot.id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{EntityId, Gauge};

    fn me() -> EntityId {
        EntityId::object(42)
    }

    fn world(known: &[i64]) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::SelfId(me()));
        world.apply(&GameEvent::Skills {
            known: known.to_vec(),
            points: 0,
            masteries: vec![],
        });
        world
    }

    fn started(world: &mut World, skill: i64, token: u32) {
        world.apply(&GameEvent::BuffStarted {
            owner: me(),
            skill,
            token,
            remaining: Some(Duration::from_secs(60)),
        });
    }

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    fn cast(skill: i64) -> Option<Action> {
        Some(Action::CastSkill { skill })
    }

    #[test]
    fn casts_what_is_missing_and_again_when_it_ends() {
        let mut world = world(&[7, 8]);
        let mut buffs = Buffs::new().with_skill(7).with_skill(8).with_skill(9);
        assert_eq!(buffs.decide(&world, secs(0.0)), cast(7));
        // No answer yet: the next one, and nothing of 7 for a while. 9 is
        // not known.
        assert_eq!(buffs.decide(&world, secs(0.1)), cast(8));
        assert_eq!(buffs.decide(&world, secs(0.2)), None);
        buffs.on_event(&world, &GameEvent::SkillUsed { skill: 7 });
        buffs.on_event(&world, &GameEvent::SkillUsed { skill: 8 });
        started(&mut world, 7, 1);
        started(&mut world, 8, 2);
        assert_eq!(buffs.decide(&world, secs(10.0)), None);
        world.apply(&GameEvent::BuffEnded {
            owner: me(),
            tokens: vec![1],
        });
        assert_eq!(buffs.decide(&world, secs(60.0)), cast(7));
    }

    #[test]
    fn of_the_levels_of_one_skill_casts_the_highest_known() {
        let world = world(&[10, 11]);
        let mut buffs = Buffs::new()
            .with_skill(12)
            .with_skill(11)
            .with_skill(10)
            .same_skill(&[12, 11, 10]);
        assert_eq!(buffs.decide(&world, secs(0.0)), cast(11));
        assert_eq!(buffs.decide(&world, secs(0.1)), None);
    }

    #[test]
    fn waits_after_a_refusal_for_now_and_sets_aside_what_cannot_be_used() {
        let world = world(&[7, 8]);
        let mut buffs = Buffs::new().with_skill(7).with_skill(8);
        let refused = |skill, reason: &str| GameEvent::SkillRefused {
            skill,
            reason: reason.to_owned(),
        };
        assert_eq!(buffs.decide(&world, secs(0.0)), cast(7));
        buffs.on_event(&world, &refused(7, "not enough mana"));
        assert_eq!(buffs.decide(&world, secs(0.1)), cast(8));
        buffs.on_event(&world, &refused(8, "wrong weapon for this skill"));
        assert_eq!(buffs.decide(&world, secs(3.0)), None);
        assert_eq!(buffs.decide(&world, secs(5.2)), cast(7));
        assert_eq!(buffs.decide(&world, secs(30.0)), cast(7));
    }

    #[test]
    fn a_skill_that_leaves_no_buff_is_set_aside() {
        let world = world(&[7]);
        let mut buffs = Buffs::new().with_skill(7);
        assert_eq!(buffs.decide(&world, secs(0.0)), cast(7));
        buffs.on_event(&world, &GameEvent::SkillUsed { skill: 7 });
        assert_eq!(buffs.decide(&world, secs(0.1)), None);
        assert_eq!(buffs.decide(&world, secs(2.9)), None);
        assert_eq!(buffs.decide(&world, secs(3.2)), None);
        assert_eq!(buffs.decide(&world, secs(60.0)), None);
    }

    #[test]
    fn a_cast_it_cannot_pay_for_waits_for_the_mana() {
        let mut world = world(&[7]);
        let mana = |current| GameEvent::Mana(Gauge { current, max: 100 });
        let mut buffs = Buffs::new().with_skill(7).skill_mana(7, 40);
        world.apply(&mana(10));
        assert_eq!(buffs.decide(&world, secs(0.0)), None);
        world.apply(&mana(40));
        assert_eq!(buffs.decide(&world, secs(0.1)), cast(7));
    }

    #[test]
    fn the_dead_cast_nothing() {
        let mut world = world(&[7]);
        world.apply(&GameEvent::Health(Gauge {
            current: 0,
            max: 100,
        }));
        assert_eq!(Buffs::new().with_skill(7).decide(&world, secs(0.0)), None);
    }
}
