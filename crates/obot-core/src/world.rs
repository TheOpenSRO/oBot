//! What the bot currently knows about the game.
//!
//! The world is built only from [`GameEvent`]s, so every link produces the
//! same world from the same session. These are oBot's own types: a link
//! translates the game's messages into them.

use std::collections::BTreeMap;

use crate::link::GameEvent;

/// A body's unique id in the world, as the server names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId(pub u32);

/// A point in the world: a region and a point inside it.
///
/// Positions are region-local, as they are on OpenSRO's wire. Comparing two
/// positions in different regions needs the region grid, which belongs to
/// the navigation layer, not to this type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// The region's id.
    pub region: u16,
    /// East-west offset inside the region.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// North-south offset inside the region.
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
    /// Its unique id.
    pub id: EntityId,
    /// What it is.
    pub kind: EntityKind,
    /// Where it was last reported.
    pub position: Position,
    /// False once it has been reported dead. It stays in the world until
    /// the game removes it.
    pub alive: bool,
}

/// The character's health and mana.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Vitals {
    /// Current health.
    pub hp: u32,
    /// Maximum health.
    pub max_hp: u32,
    /// Current mana.
    pub mp: u32,
    /// Maximum mana.
    pub max_mp: u32,
}

impl Vitals {
    /// Health as a percentage of the maximum, 0 when the maximum is unknown.
    pub fn hp_percent(&self) -> u32 {
        percent(self.hp, self.max_hp)
    }

    /// Mana as a percentage of the maximum, 0 when the maximum is unknown.
    pub fn mp_percent(&self) -> u32 {
        percent(self.mp, self.max_mp)
    }
}

fn percent(value: u32, max: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    // u64: value * 100 overflows u32 above 42,949,672.
    let p = u64::from(value) * 100 / u64::from(max);
    p.min(100) as u32
}

/// The bot's picture of the game, kept up to date by [`World::apply`].
#[derive(Debug, Clone, Default)]
pub struct World {
    connected: bool,
    me: Option<EntityId>,
    position: Option<Position>,
    vitals: Option<Vitals>,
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

    /// The character's own id, once it is in the world.
    pub fn me(&self) -> Option<EntityId> {
        self.me
    }

    /// Whether the character is in the world.
    pub fn in_world(&self) -> bool {
        self.me.is_some()
    }

    /// The character's own position, once known.
    pub fn position(&self) -> Option<Position> {
        self.position
    }

    /// The character's health and mana, once known.
    pub fn vitals(&self) -> Option<Vitals> {
        self.vitals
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
        match *event {
            GameEvent::Connected => self.connected = true,
            GameEvent::Disconnected => *self = World::default(),
            GameEvent::EnteredWorld { me, position } => {
                // A new world entry (login, teleport, relog): what was in
                // view before is gone.
                self.entities.clear();
                self.me = Some(me);
                self.position = Some(position);
            }
            GameEvent::LeftWorld => {
                self.entities.clear();
                self.me = None;
                self.position = None;
                self.vitals = None;
            }
            GameEvent::Vitals(vitals) => self.vitals = Some(vitals),
            GameEvent::SelfMoved { position } => self.position = Some(position),
            GameEvent::EntityAppeared { id, kind, position } => {
                self.entities.insert(
                    id,
                    Entity {
                        id,
                        kind,
                        position,
                        alive: true,
                    },
                );
            }
            GameEvent::EntityMoved { id, position } => {
                if let Some(entity) = self.entities.get_mut(&id) {
                    entity.position = position;
                }
            }
            GameEvent::EntityDied { id } => {
                if let Some(entity) = self.entities.get_mut(&id) {
                    entity.alive = false;
                }
            }
            GameEvent::EntityGone { id } => {
                self.entities.remove(&id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32) -> Position {
        Position {
            region: 0x62A8,
            x,
            y: 0.0,
            z: 0.0,
        }
    }

    #[test]
    fn percent_is_bounded_and_does_not_overflow() {
        let v = Vitals {
            hp: 50,
            max_hp: 200,
            mp: 4_000_000_000,
            max_mp: 4_000_000_000,
        };
        assert_eq!(v.hp_percent(), 25);
        assert_eq!(v.mp_percent(), 100);
        assert_eq!(Vitals::default().hp_percent(), 0);
        let over = Vitals {
            hp: 300,
            max_hp: 200,
            ..Vitals::default()
        };
        assert_eq!(over.hp_percent(), 100);
    }

    #[test]
    fn tracks_entities_through_their_life() {
        let mut world = World::new();
        let id = EntityId(7);
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            me: EntityId(1),
            position: at(0.0),
        });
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
        world.apply(&GameEvent::EnteredWorld {
            me: EntityId(1),
            position: at(0.0),
        });
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId(7),
            kind: EntityKind::Npc,
            position: at(1.0),
        });
        world.apply(&GameEvent::EnteredWorld {
            me: EntityId(1),
            position: at(500.0),
        });
        assert_eq!(world.entities().count(), 0);
        assert_eq!(world.position(), Some(at(500.0)));
    }

    #[test]
    fn a_disconnect_forgets_everything() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            me: EntityId(1),
            position: at(0.0),
        });
        world.apply(&GameEvent::Vitals(Vitals {
            hp: 1,
            max_hp: 1,
            mp: 1,
            max_mp: 1,
        }));
        world.apply(&GameEvent::Disconnected);
        assert!(!world.connected());
        assert!(!world.in_world());
        assert!(world.vitals().is_none());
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
