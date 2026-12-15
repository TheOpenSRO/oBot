//! What the bot currently knows about the game.
//!
//! The world is built only from [`GameEvent`]s, so every link produces the
//! same world from the same session. These are oBot's own types: a link
//! translates the game's messages into them.

use std::collections::BTreeMap;

use crate::link::GameEvent;

/// A body's id in the world, as the server names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId(pub i64);

/// A point in the world's current frame.
///
/// OpenSRO places a character by a zone and three coordinates relative to
/// the frame the server names when the character enters the world
/// ([`World::frame`]). A position means nothing without that frame, and two
/// positions compare only inside the same one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// East-west.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// North-south.
    pub z: f32,
}

/// What kind of body an entity is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntityKind {
    /// Another player's character.
    Player,
    /// A monster.
    Monster,
    /// A town or field NPC.
    Npc,
    /// A pet, a ride or a transport.
    Cos,
    /// An item or gold lying on the ground.
    GroundItem,
}

/// One body the bot can see.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    /// Its id.
    pub id: EntityId,
    /// What it is.
    pub kind: EntityKind,
    /// Where it was last reported.
    pub position: Position,
    /// False once it has been reported dead. It stays in the world until
    /// the game removes it.
    pub alive: bool,
}

/// A current value and its maximum: health, mana.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Gauge {
    /// The current value.
    pub current: u32,
    /// The maximum.
    pub max: u32,
}

impl Gauge {
    /// The current value as a percentage of the maximum, at most 100, and 0
    /// when the maximum is 0.
    pub fn percent(&self) -> u32 {
        if self.max == 0 {
            return 0;
        }
        // u64: current * 100 overflows u32 above 42,949,672.
        let p = u64::from(self.current) * 100 / u64::from(self.max);
        p.min(100) as u32
    }
}

/// The bot's picture of the game, kept up to date by [`World::apply`].
#[derive(Debug, Clone, Default)]
pub struct World {
    connected: bool,
    in_world: bool,
    me: Option<EntityId>,
    zone: String,
    frame: String,
    position: Option<Position>,
    health: Option<Gauge>,
    mana: Option<Gauge>,
    entities: BTreeMap<EntityId, Entity>,
}

impl World {
    /// An empty world: not connected, no character.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the link has a live connection to the game.
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Whether the character is in the world.
    pub fn in_world(&self) -> bool {
        self.in_world
    }

    /// The character's own id. The server sends it shortly after the
    /// character enters the world, so it can be `None` while
    /// [`World::in_world`] is already true.
    pub fn me(&self) -> Option<EntityId> {
        self.me
    }

    /// The zone the character is in, as the server labels it. Empty outside
    /// the world.
    pub fn zone(&self) -> &str {
        &self.zone
    }

    /// The frame positions are relative to, as the server names it. Empty
    /// outside the world, and for a zone the server gives no frame.
    pub fn frame(&self) -> &str {
        &self.frame
    }

    /// The character's own position, once known.
    pub fn position(&self) -> Option<Position> {
        self.position
    }

    /// The character's health, once known.
    pub fn health(&self) -> Option<Gauge> {
        self.health
    }

    /// The character's mana, once known.
    pub fn mana(&self) -> Option<Gauge> {
        self.mana
    }

    /// One visible body.
    pub fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.entities.get(&id)
    }

    /// Every visible body, in id order.
    pub fn entities(&self) -> impl Iterator<Item = &Entity> {
        self.entities.values()
    }

    /// Updates the world with one event.
    pub fn apply(&mut self, event: &GameEvent) {
        match event {
            GameEvent::Connected => self.connected = true,
            GameEvent::Disconnected => *self = World::default(),
            GameEvent::EnteredWorld {
                zone,
                frame,
                position,
            } => {
                // A new world entry (login, teleport, relog): what was in
                // view before is gone, and so is the old frame.
                self.entities.clear();
                self.in_world = true;
                self.zone.clone_from(zone);
                self.frame.clone_from(frame);
                self.position = Some(*position);
            }
            GameEvent::SelfId(id) => self.me = Some(*id),
            GameEvent::LeftWorld => {
                *self = World {
                    connected: self.connected,
                    ..World::default()
                };
            }
            GameEvent::Health(gauge) => self.health = Some(*gauge),
            GameEvent::Mana(gauge) => self.mana = Some(*gauge),
            GameEvent::SelfMoved { position } => self.position = Some(*position),
            GameEvent::EntityAppeared { id, kind, position } => {
                self.entities.insert(
                    *id,
                    Entity {
                        id: *id,
                        kind: *kind,
                        position: *position,
                        alive: true,
                    },
                );
            }
            GameEvent::EntityMoved { id, position } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.position = *position;
                }
            }
            GameEvent::EntityDied { id } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.alive = false;
                }
            }
            GameEvent::EntityGone { id } => {
                self.entities.remove(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32) -> Position {
        Position { x, y: 0.0, z: 0.0 }
    }

    fn entered(x: f32) -> GameEvent {
        GameEvent::EnteredWorld {
            zone: "testzone".to_owned(),
            frame: "1/2".to_owned(),
            position: at(x),
        }
    }

    #[test]
    fn percent_is_bounded_and_does_not_overflow() {
        assert_eq!(
            Gauge {
                current: 50,
                max: 200
            }
            .percent(),
            25
        );
        assert_eq!(
            Gauge {
                current: 4_000_000_000,
                max: 4_000_000_000
            }
            .percent(),
            100
        );
        assert_eq!(Gauge::default().percent(), 0);
        assert_eq!(
            Gauge {
                current: 300,
                max: 200
            }
            .percent(),
            100
        );
    }

    #[test]
    fn entering_the_world_sets_the_zone_and_the_frame_before_the_id() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(5.0));
        assert!(world.in_world());
        assert_eq!(world.zone(), "testzone");
        assert_eq!(world.frame(), "1/2");
        assert_eq!(world.position(), Some(at(5.0)));
        assert_eq!(world.me(), None);

        world.apply(&GameEvent::SelfId(EntityId(42)));
        assert_eq!(world.me(), Some(EntityId(42)));
    }

    #[test]
    fn tracks_entities_through_their_life() {
        let mut world = World::new();
        let id = EntityId(7);
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0));
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Monster,
            position: at(10.0),
        });
        world.apply(&GameEvent::EntityMoved {
            id,
            position: at(20.0),
        });
        assert_eq!(world.entity(id).unwrap().position, at(20.0));
        assert!(world.entity(id).unwrap().alive);

        world.apply(&GameEvent::EntityDied { id });
        assert!(!world.entity(id).unwrap().alive);

        world.apply(&GameEvent::EntityGone { id });
        assert!(world.entity(id).is_none());
    }

    #[test]
    fn a_new_world_entry_clears_what_was_in_view() {
        let mut world = World::new();
        world.apply(&entered(0.0));
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId(7),
            kind: EntityKind::Npc,
            position: at(1.0),
        });
        world.apply(&entered(500.0));
        assert_eq!(world.entities().count(), 0);
        assert_eq!(world.position(), Some(at(500.0)));
    }

    #[test]
    fn leaving_the_world_keeps_the_connection() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0));
        world.apply(&GameEvent::SelfId(EntityId(1)));
        world.apply(&GameEvent::Health(Gauge { current: 1, max: 1 }));
        world.apply(&GameEvent::LeftWorld);
        assert!(world.connected());
        assert!(!world.in_world());
        assert_eq!(world.me(), None);
        assert_eq!(world.zone(), "");
        assert!(world.health().is_none());
    }

    #[test]
    fn a_disconnect_forgets_everything() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0));
        world.apply(&GameEvent::Health(Gauge { current: 1, max: 1 }));
        world.apply(&GameEvent::Disconnected);
        assert!(!world.connected());
        assert!(!world.in_world());
        assert!(world.health().is_none());
    }

    #[test]
    fn events_about_unknown_entities_are_ignored() {
        let mut world = World::new();
        world.apply(&GameEvent::EntityMoved {
            id: EntityId(9),
            position: at(1.0),
        });
        world.apply(&GameEvent::EntityDied { id: EntityId(9) });
        assert_eq!(world.entities().count(), 0);
    }
}
