//! Hunting: pick a monster, walk to it, attack it, pick the next.
//!
//! What this behaviour relies on, from OpenSRO's server code
//! (`server/internal/session/combat.go`, `keepup.go`):
//!
//! - One attack request is the whole fight. The server repeats the swing by
//!   itself until the monster is dead, and reports every blow.
//! - An attack from out of reach is refused, and the server then says where
//!   it has the monster.
//! - An attack on the monster the server is already swinging at changes
//!   nothing, so asking again does no harm.
//!
//! What it does not know: how far the character's blow reaches. That needs
//! the sizes of both bodies and the weapon's range, which no link reports
//! yet. So it walks to the monster's own point, where every reach holds.
//! The waiting times below are this behaviour's own choices.

use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent};
use crate::world::{Entity, EntityId, EntityKind, Position, World};

/// How long to wait between two attack requests that got no blow.
pub const RETRY: Duration = Duration::from_secs(1);

/// How long after a blow the fight is taken to be going on by itself.
pub const ENGAGED: Duration = Duration::from_secs(5);

/// How far a monster's point may be from the point last walked to before
/// the walk is asked again, in world units.
const SAME_POINT: f32 = 1.0;

/// The hunting behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Hunt {
    /// Only monsters of this name, compared without regard to ASCII case.
    name: Option<String>,
    target: Option<EntityId>,
    /// The point last walked to for this target.
    walked_to: Option<Position>,
    /// When the last attack was asked for this target.
    asked_at: Option<Duration>,
    /// A blow on the target arrived since the last decision.
    landed: bool,
    /// When the last blow on the target was noticed.
    landed_at: Option<Duration>,
}

impl Hunt {
    /// Hunts every monster, nearest first.
    pub fn any() -> Self {
        Hunt::default()
    }

    /// Hunts only the monsters of this name.
    pub fn named(name: &str) -> Self {
        Hunt {
            name: Some(name.to_owned()),
            ..Hunt::default()
        }
    }

    /// The monster being hunted now.
    pub fn target(&self) -> Option<EntityId> {
        self.target
    }

    fn forget_target(&mut self) {
        self.target = None;
        self.walked_to = None;
        self.asked_at = None;
        self.landed = false;
        self.landed_at = None;
    }

    fn wanted(&self, entity: &Entity) -> bool {
        entity.kind == EntityKind::Monster
            && entity.alive
            && self.name.as_deref().is_none_or(|want| {
                entity
                    .name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(want))
            })
    }

    fn nearest(&self, world: &World, from: Position) -> Option<EntityId> {
        world
            .entities()
            .filter(|e| self.wanted(e))
            .min_by(|a, b| flat_distance(from, aim(a)).total_cmp(&flat_distance(from, aim(b))))
            .map(|e| e.id)
    }
}

/// Where to walk for a monster: where it was last said to be going, or
/// where it stands.
fn aim(entity: &Entity) -> Position {
    entity.destination.unwrap_or(entity.position)
}

/// The distance on the ground, heights left out.
fn flat_distance(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(a.z - b.z)
}

impl Behaviour for Hunt {
    fn name(&self) -> &str {
        "hunt"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        0
    }

    fn holds_lane(&self) -> bool {
        self.target.is_some()
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        match event {
            GameEvent::AttackLanded { target, .. } if Some(*target) == self.target => {
                self.landed = true;
            }
            GameEvent::EnteredWorld { .. } | GameEvent::LeftWorld | GameEvent::Disconnected => {
                self.forget_target();
            }
            _ => {}
        }
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        let me = world.position()?;
        if let Some(id) = self.target {
            if !world.entity(id).is_some_and(|e| e.alive) {
                self.forget_target();
            }
        }
        if self.target.is_none() {
            self.target = Some(self.nearest(world, me)?);
        }
        let id = self.target?;
        let point = aim(world.entity(id)?);

        if std::mem::take(&mut self.landed) {
            self.landed_at = Some(now);
        }
        if self
            .landed_at
            .is_some_and(|at| now.saturating_sub(at) < ENGAGED)
        {
            return None;
        }
        if self
            .walked_to
            .is_none_or(|to| flat_distance(to, point) > SAME_POINT)
        {
            self.walked_to = Some(point);
            // The character keeps its own height: the monster's is not a
            // height to walk to.
            return Some(Action::MoveTo(Position {
                x: point.x,
                y: me.y,
                z: point.z,
            }));
        }
        if self
            .asked_at
            .is_some_and(|at| now.saturating_sub(at) < RETRY)
        {
            return None;
        }
        self.asked_at = Some(now);
        Some(Action::Attack(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, z: f32) -> Position {
        Position { x, y: 0.0, z }
    }

    fn world_at(x: f32, z: f32) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: String::new(),
            position: Position { x, y: 7.0, z },
        });
        world
    }

    fn monster(world: &mut World, raw: i64, name: &str, x: f32, z: f32) -> EntityId {
        let id = EntityId::monster(raw);
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Monster,
            position: at(x, z),
        });
        world.apply(&GameEvent::EntityNamed {
            id,
            name: name.to_owned(),
        });
        id
    }

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    #[test]
    fn walks_to_the_nearest_monster_then_attacks_and_asks_again_after_a_wait() {
        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 50.0, 0.0);
        let near = monster(&mut world, 2, "Wolf", 10.0, 5.0);
        let mut hunt = Hunt::any();

        assert_eq!(
            hunt.decide(&world, secs(0.0)),
            Some(Action::MoveTo(Position {
                x: 10.0,
                y: 7.0,
                z: 5.0
            }))
        );
        assert_eq!(hunt.target(), Some(near));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(near)));
        assert_eq!(hunt.decide(&world, secs(0.5)), None);
        assert_eq!(hunt.decide(&world, secs(1.1)), Some(Action::Attack(near)));
    }

    #[test]
    fn is_quiet_while_blows_land_and_asks_again_when_they_stop() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(wolf)));

        let blow = GameEvent::AttackLanded {
            target: wolf,
            damage: 5,
            critical: false,
        };
        hunt.on_event(&world, &blow);
        assert_eq!(hunt.decide(&world, secs(2.0)), None);
        assert_eq!(hunt.decide(&world, secs(6.9)), None);
        assert_eq!(hunt.decide(&world, secs(7.1)), Some(Action::Attack(wolf)));

        // A blow on some other monster is not this fight.
        hunt.on_event(
            &world,
            &GameEvent::AttackLanded {
                target: EntityId::monster(9),
                damage: 5,
                critical: false,
            },
        );
        assert_eq!(hunt.decide(&world, secs(8.2)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn walks_again_when_the_monster_is_said_to_be_elsewhere() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        hunt.decide(&world, secs(0.1));

        world.apply(&GameEvent::EntityMoving {
            id: wolf,
            from: at(12.0, 0.0),
            to: at(30.0, 4.0),
        });
        assert_eq!(
            hunt.decide(&world, secs(0.2)),
            Some(Action::MoveTo(Position {
                x: 30.0,
                y: 7.0,
                z: 4.0
            }))
        );
        // The wait since the last request still holds.
        assert_eq!(hunt.decide(&world, secs(0.3)), None);
        assert_eq!(hunt.decide(&world, secs(1.2)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn takes_the_next_monster_when_its_own_is_dead_or_gone() {
        let mut world = world_at(0.0, 0.0);
        let first = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let second = monster(&mut world, 2, "Wolf", 20.0, 0.0);
        let third = monster(&mut world, 3, "Wolf", 30.0, 0.0);
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(first));

        world.apply(&GameEvent::EntityDied { id: first });
        assert_eq!(
            hunt.decide(&world, secs(0.1)),
            Some(Action::MoveTo(Position {
                x: 20.0,
                y: 7.0,
                z: 0.0
            }))
        );
        assert_eq!(hunt.target(), Some(second));
        // No wait is carried over from the monster before.
        assert_eq!(hunt.decide(&world, secs(0.2)), Some(Action::Attack(second)));

        world.apply(&GameEvent::EntityGone { id: second });
        hunt.decide(&world, secs(0.3));
        assert_eq!(hunt.target(), Some(third));
    }

    #[test]
    fn hunts_only_the_name_it_was_given_and_never_a_player() {
        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 5.0, 0.0);
        let bear = monster(&mut world, 2, "Brown Bear", 40.0, 0.0);
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId::object(3),
            kind: EntityKind::Player,
            position: at(1.0, 0.0),
        });
        world.apply(&GameEvent::EntityNamed {
            id: EntityId::object(3),
            name: "brown bear".to_owned(),
        });

        let mut hunt = Hunt::named("brown bear");
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(bear));

        let mut none = Hunt::named("Tiger");
        assert_eq!(none.decide(&world, secs(0.0)), None);
        assert_eq!(none.target(), None);
    }

    #[test]
    fn does_nothing_before_the_character_has_a_position_and_forgets_on_a_new_entry() {
        let mut hunt = Hunt::any();
        assert_eq!(hunt.decide(&World::new(), secs(0.0)), None);

        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 10.0, 0.0);
        hunt.decide(&world, secs(0.0));
        assert!(hunt.target().is_some());
        let entry = GameEvent::EnteredWorld {
            zone: "town".to_owned(),
            frame: String::new(),
            position: at(0.0, 0.0),
        };
        world.apply(&entry);
        hunt.on_event(&world, &entry);
        assert_eq!(hunt.target(), None);
        assert_eq!(hunt.decide(&world, secs(1.0)), None);
    }
}
