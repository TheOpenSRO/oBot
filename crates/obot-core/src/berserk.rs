//! Going berserk: when the gauge is full and the character is fighting.
//!
//! As OpenSRO's server has it (`server/internal/berserk/berserk.go`,
//! `server/internal/session/combat.go`): five orbs fill the gauge, kills
//! light them, and a request with fewer than five, or while berserk, starts
//! nothing and keeps them. The server tells each change of the count, and
//! answers a request with the gauge.
//!
//! The character is fighting from a blow it lands on a monster, or one it
//! takes from a monster, until that monster dies or leaves the view. When
//! the gauge is not known yet, a request is how to learn it: with a full
//! gauge it starts the berserk, which is what is wanted then. A request is
//! not repeated within [`RETRY`], this behaviour's own choice.

use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent};
use crate::world::{EntityId, IdSpace, World};

/// The orbs that fill the gauge.
pub const ORBS: u8 = 5;
/// How long to wait before asking again.
pub const RETRY: Duration = Duration::from_secs(10);

/// The berserk behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Berserk {
    fighting: Option<EntityId>,
    asked_at: Option<Duration>,
    /// How many times it asked.
    pub asked: u32,
}

impl Berserk {
    /// A behaviour that goes berserk whenever it can in a fight.
    pub fn new() -> Self {
        Berserk::default()
    }
}

impl Behaviour for Berserk {
    fn name(&self) -> &str {
        "berserk"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        60
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        match event {
            GameEvent::AttackLanded { target, .. } if target.space == IdSpace::Monster => {
                self.fighting = Some(*target);
            }
            GameEvent::Struck { by, .. } if by.space == IdSpace::Monster => {
                self.fighting.get_or_insert(*by);
            }
            GameEvent::EntityDied { id } | GameEvent::EntityGone { id } => {
                if self.fighting == Some(*id) {
                    self.fighting = None;
                }
            }
            GameEvent::Disconnected | GameEvent::LeftWorld => self.fighting = None,
            _ => {}
        }
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        self.fighting?;
        if world.health().is_some_and(|h| h.current == 0) {
            return None;
        }
        if world.berserk_orbs().is_some_and(|orbs| orbs < ORBS) {
            return None;
        }
        if self
            .asked_at
            .is_some_and(|at| now.saturating_sub(at) < RETRY)
        {
            return None;
        }
        self.asked_at = Some(now);
        self.asked += 1;
        Some(Action::Berserk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Gauge;

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    fn world(orbs: Option<u8>) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::Health(Gauge {
            current: 50,
            max: 100,
        }));
        if let Some(orbs) = orbs {
            world.apply(&GameEvent::Berserk { orbs, active: None });
        }
        world
    }

    fn landed(berserk: &mut Berserk, w: &World, target: EntityId) {
        berserk.on_event(
            w,
            &GameEvent::AttackLanded {
                target,
                damage: 10,
                critical: false,
            },
        );
    }

    #[test]
    fn goes_berserk_with_a_full_gauge_in_a_fight() {
        let mut b = Berserk::new();
        let full = world(Some(5));
        // Not fighting.
        assert_eq!(b.decide(&full, secs(0.0)), None);
        landed(&mut b, &full, EntityId::monster(9));
        assert_eq!(b.decide(&full, secs(0.0)), Some(Action::Berserk));
        assert_eq!(b.decide(&full, secs(9.0)), None);
        assert_eq!(b.decide(&full, secs(10.0)), Some(Action::Berserk));
        // The fight ends with the monster.
        b.on_event(
            &full,
            &GameEvent::EntityDied {
                id: EntityId::monster(9),
            },
        );
        assert_eq!(b.decide(&full, secs(30.0)), None);
    }

    #[test]
    fn waits_for_five_orbs_and_asks_once_to_learn_them() {
        let mut b = Berserk::new();
        let four = world(Some(4));
        landed(&mut b, &four, EntityId::monster(9));
        assert_eq!(b.decide(&four, secs(0.0)), None);
        // A blow on a player is no fight with a monster.
        let mut b = Berserk::new();
        landed(&mut b, &four, EntityId::object(3));
        assert_eq!(b.decide(&world(Some(5)), secs(0.0)), None);
        // Not known: ask.
        let mut b = Berserk::new();
        let unknown = world(None);
        b.on_event(
            &unknown,
            &GameEvent::Struck {
                by: EntityId::monster(9),
                damage: 3,
            },
        );
        assert_eq!(b.decide(&unknown, secs(0.0)), Some(Action::Berserk));
        // The dead do not.
        let mut dead = world(Some(5));
        dead.apply(&GameEvent::Health(Gauge {
            current: 0,
            max: 100,
        }));
        let mut b = Berserk::new();
        landed(&mut b, &dead, EntityId::monster(9));
        assert_eq!(b.decide(&dead, secs(0.0)), None);
    }
}
