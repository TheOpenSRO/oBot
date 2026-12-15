//! What the bot currently knows about the game.
//!
//! The world is built only from [`GameEvent`]s, so every link produces the
//! same world from the same session. These are oBot's own types: a link
//! translates the game's messages into them.

use std::collections::{BTreeMap, BTreeSet};

use crate::link::GameEvent;

/// Which of the game's number spaces an id is from. OpenSRO's server numbers
/// its monsters apart from everything else, so a monster and a character can
/// carry the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum IdSpace {
    /// The space players, NPCs and the other spawned objects share.
    Object,
    /// The monsters' own space.
    Monster,
    /// The space of the items on the ground.
    GroundItem,
}

/// The id of a body: a number, and the space it is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId {
    /// The number space.
    pub space: IdSpace,
    /// The number, as the game gives it.
    pub raw: i64,
}

impl EntityId {
    /// An id in the space players, NPCs and the other spawned objects share.
    pub const fn object(raw: i64) -> Self {
        EntityId {
            space: IdSpace::Object,
            raw,
        }
    }

    /// A monster's id.
    pub const fn monster(raw: i64) -> Self {
        EntityId {
            space: IdSpace::Monster,
            raw,
        }
    }

    /// The id of an item on the ground.
    pub const fn ground_item(raw: i64) -> Self {
        EntityId {
            space: IdSpace::GroundItem,
            raw,
        }
    }
}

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
    /// Its name, when the game gave one.
    pub name: Option<String>,
    /// Where it was last reported.
    pub position: Position,
    /// Where it was last reported to be walking to, if it is walking. See
    /// [`World::destination`] for what this does and does not say.
    pub destination: Option<Position>,
    /// What it is, for an item on the ground.
    pub item: Option<GroundItem>,
    /// Its health, when the game has told it.
    pub health: Option<Gauge>,
    /// Its speed on the leg it was last reported walking, in world units a
    /// second.
    pub speed: Option<f32>,
    /// False once it has been reported dead. It stays in the world until
    /// the game removes it.
    pub alive: bool,
}

/// What a slot of the character's bag holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemStack {
    /// The item's id in the game's item table.
    pub item_id: i64,
    /// How many.
    pub quantity: u32,
}

/// What an item on the ground is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroundItem {
    /// Its id in the game's item table.
    pub item_id: i64,
    /// How many, or how much gold.
    pub quantity: u32,
    /// Whether it is gold.
    pub gold: bool,
    /// The number of the character it is reserved for; `None` when anyone
    /// may pick it up.
    pub owner: Option<i64>,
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
    destination: Option<Position>,
    health: Option<Gauge>,
    mana: Option<Gauge>,
    gold: Option<u64>,
    level: Option<u32>,
    inventory: BTreeMap<u8, ItemStack>,
    skills: BTreeSet<i64>,
    skill_points: Option<u32>,
    masteries: BTreeMap<i64, u32>,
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

    /// The character's own position, once known: where the game last
    /// reported it. While the character walks
    /// ([`World::destination`]) this is where the walk started.
    pub fn position(&self) -> Option<Position> {
        self.position
    }

    /// Where the character was last reported to be walking to.
    ///
    /// It is set when a walk starts and cleared when the game reports the
    /// character standing somewhere. A game that says nothing when a walk
    /// arrives, as OpenSRO's server does, leaves it set after the arrival:
    /// `Some` means "a walk there was started and nothing has been heard
    /// since", not "still on the way".
    pub fn destination(&self) -> Option<Position> {
        self.destination
    }

    /// The character's health, once known.
    pub fn health(&self) -> Option<Gauge> {
        self.health
    }

    /// The character's mana, once known.
    pub fn mana(&self) -> Option<Gauge> {
        self.mana
    }

    /// The character's gold, once the game has told it.
    pub fn gold(&self) -> Option<u64> {
        self.gold
    }

    /// The character's level, once the game has told it.
    pub fn level(&self) -> Option<u32> {
        self.level
    }

    /// Whether the character knows this skill, as far as the game has told.
    pub fn knows_skill(&self, skill: i64) -> bool {
        self.skills.contains(&skill)
    }

    /// The ids of the skills the character knows, lowest first.
    pub fn skills(&self) -> impl Iterator<Item = i64> + '_ {
        self.skills.iter().copied()
    }

    /// The character's unspent skill points, once the game has told them.
    pub fn skill_points(&self) -> Option<u32> {
        self.skill_points
    }

    /// The character's masteries, as id and trained level.
    pub fn masteries(&self) -> impl Iterator<Item = (i64, u32)> + '_ {
        self.masteries.iter().map(|(id, level)| (*id, *level))
    }

    /// The occupied slots of the character's bag, lowest slot first, as far
    /// as the game has told them.
    pub fn inventory(&self) -> impl Iterator<Item = (u8, ItemStack)> + '_ {
        self.inventory.iter().map(|(slot, stack)| (*slot, *stack))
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
                self.destination = None;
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
            GameEvent::Gold(gold) => self.gold = Some(*gold),
            GameEvent::Level(level) => self.level = Some(*level),
            GameEvent::Skills {
                known,
                points,
                masteries,
            } => {
                self.skills = known.iter().copied().collect();
                self.skill_points = Some(*points);
                self.masteries = masteries.iter().copied().collect();
            }
            GameEvent::SkillLearned { skill } => {
                self.skills.insert(*skill);
            }
            GameEvent::Inventory(slots) => {
                self.inventory = slots.iter().copied().collect();
            }
            GameEvent::InventorySlot { slot, stack } => match stack {
                Some(stack) => {
                    self.inventory.insert(*slot, *stack);
                }
                None => {
                    self.inventory.remove(slot);
                }
            },
            GameEvent::SelfMoved { position } => {
                self.position = Some(*position);
                self.destination = None;
            }
            GameEvent::SelfMoving { from, to } => {
                self.position = Some(*from);
                self.destination = Some(*to);
            }
            GameEvent::EntityAppeared { id, kind, position } => {
                self.entities.insert(
                    *id,
                    Entity {
                        id: *id,
                        kind: *kind,
                        name: None,
                        position: *position,
                        destination: None,
                        item: None,
                        health: None,
                        speed: None,
                        alive: true,
                    },
                );
            }
            GameEvent::EntityNamed { id, name } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.name = Some(name.clone());
                }
            }
            GameEvent::EntityMoved { id, position } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.position = *position;
                    entity.destination = None;
                }
            }
            GameEvent::EntityMoving { id, from, to } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.position = *from;
                    entity.destination = Some(*to);
                }
            }
            // What an attack did to a body comes in events of its own.
            GameEvent::AttackLanded { .. }
            | GameEvent::AttackRefused { .. }
            | GameEvent::PickedUp { .. }
            | GameEvent::PickUpRefused { .. }
            | GameEvent::ItemUsed { .. }
            | GameEvent::SkillUsed { .. }
            | GameEvent::SkillLearnRefused { .. }
            | GameEvent::ItemUseRefused { .. } => {}
            GameEvent::EntityItem { id, item } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.item = Some(*item);
                }
            }
            GameEvent::EntityHealth { id, health } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.health = Some(*health);
                }
            }
            GameEvent::EntitySpeed { id, speed } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.speed = Some(*speed);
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
    fn keeps_the_skills_as_told() {
        let mut world = World::default();
        assert!(!world.knows_skill(3));
        assert_eq!(world.skill_points(), None);
        world.apply(&GameEvent::Skills {
            known: vec![9, 3],
            points: 40,
            masteries: vec![(257, 12)],
        });
        assert_eq!(world.skills().collect::<Vec<_>>(), [3, 9]);
        assert_eq!(world.skill_points(), Some(40));
        assert_eq!(world.masteries().collect::<Vec<_>>(), [(257, 12)]);
        world.apply(&GameEvent::SkillLearned { skill: 5 });
        assert!(world.knows_skill(5));
        // A new state replaces the old one whole.
        world.apply(&GameEvent::Skills {
            known: vec![5],
            points: 0,
            masteries: vec![],
        });
        assert!(!world.knows_skill(3));
        assert_eq!(world.masteries().count(), 0);
    }

    #[test]
    fn keeps_the_bag_the_gold_and_the_level_as_told() {
        let mut world = World::default();
        let stack = |item_id, quantity| ItemStack { item_id, quantity };
        world.apply(&GameEvent::Inventory(vec![
            (9, stack(4, 2)),
            (3, stack(7, 1)),
        ]));
        world.apply(&GameEvent::Gold(120));
        world.apply(&GameEvent::Level(5));
        assert_eq!(
            world.inventory().collect::<Vec<_>>(),
            [(3, stack(7, 1)), (9, stack(4, 2))]
        );
        world.apply(&GameEvent::InventorySlot {
            slot: 9,
            stack: Some(stack(4, 1)),
        });
        world.apply(&GameEvent::InventorySlot {
            slot: 3,
            stack: None,
        });
        assert_eq!(world.inventory().collect::<Vec<_>>(), [(9, stack(4, 1))]);
        // A new arrival changes where the character is, not what it has.
        world.apply(&GameEvent::EnteredWorld {
            zone: "town".to_owned(),
            frame: String::new(),
            position: Position {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
        });
        assert_eq!(world.inventory().count(), 1);
        assert_eq!((world.gold(), world.level()), (Some(120), Some(5)));
        // A new list replaces the old one whole.
        world.apply(&GameEvent::Inventory(vec![]));
        assert_eq!(world.inventory().count(), 0);
    }

    #[test]
    fn a_monster_and_an_object_with_one_number_are_two_bodies() {
        let mut world = World::default();
        let at = |x| Position { x, y: 0.0, z: 0.0 };
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId::object(7),
            kind: EntityKind::Player,
            position: at(1.0),
        });
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId::monster(7),
            kind: EntityKind::Monster,
            position: at(2.0),
        });
        assert_eq!(world.entities().count(), 2);
        world.apply(&GameEvent::EntityHealth {
            id: EntityId::monster(7),
            health: Gauge {
                current: 30,
                max: 100,
            },
        });
        world.apply(&GameEvent::EntitySpeed {
            id: EntityId::monster(7),
            speed: 16.0,
        });
        let monster = world.entity(EntityId::monster(7)).unwrap();
        assert_eq!(monster.health.map(|h| h.current), Some(30));
        assert_eq!(monster.speed, Some(16.0));
        assert_eq!(world.entity(EntityId::object(7)).unwrap().health, None);
        world.apply(&GameEvent::EntityGone {
            id: EntityId::monster(7),
        });
        assert_eq!(
            world.entity(EntityId::object(7)).map(|e| e.kind),
            Some(EntityKind::Player)
        );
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

        world.apply(&GameEvent::SelfId(EntityId::object(42)));
        assert_eq!(world.me(), Some(EntityId::object(42)));
    }

    #[test]
    fn tracks_entities_through_their_life() {
        let mut world = World::new();
        let id = EntityId::object(7);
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
        assert_eq!(world.entity(id).unwrap().name, None);
        world.apply(&GameEvent::EntityNamed {
            id,
            name: "Dana".to_owned(),
        });
        assert_eq!(world.entity(id).unwrap().name.as_deref(), Some("Dana"));

        world.apply(&GameEvent::EntityDied { id });
        assert!(!world.entity(id).unwrap().alive);

        world.apply(&GameEvent::EntityGone { id });
        assert!(world.entity(id).is_none());
    }

    #[test]
    fn a_walk_keeps_its_start_and_its_destination_until_a_stop() {
        let mut world = World::new();
        world.apply(&entered(0.0));
        assert_eq!(world.destination(), None);
        world.apply(&GameEvent::SelfMoving {
            from: at(1.0),
            to: at(50.0),
        });
        assert_eq!(world.position(), Some(at(1.0)));
        assert_eq!(world.destination(), Some(at(50.0)));
        world.apply(&GameEvent::SelfMoved { position: at(30.0) });
        assert_eq!(world.position(), Some(at(30.0)));
        assert_eq!(world.destination(), None);

        // A new world entry ends a walk too.
        world.apply(&GameEvent::SelfMoving {
            from: at(30.0),
            to: at(50.0),
        });
        world.apply(&entered(7.0));
        assert_eq!(world.destination(), None);
    }

    #[test]
    fn a_body_in_view_walks_and_stops() {
        let mut world = World::new();
        let id = EntityId::object(7);
        world.apply(&entered(0.0));
        world.apply(&GameEvent::EntityMoving {
            id,
            from: at(1.0),
            to: at(2.0),
        });
        assert_eq!(
            world.entities().count(),
            0,
            "a body never seen is not invented"
        );
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Player,
            position: at(0.0),
        });
        world.apply(&GameEvent::EntityMoving {
            id,
            from: at(1.0),
            to: at(2.0),
        });
        let seen = world.entity(id).unwrap();
        assert_eq!((seen.position, seen.destination), (at(1.0), Some(at(2.0))));
        world.apply(&GameEvent::EntityMoved {
            id,
            position: at(1.5),
        });
        let seen = world.entity(id).unwrap();
        assert_eq!((seen.position, seen.destination), (at(1.5), None));
    }

    #[test]
    fn a_new_world_entry_clears_what_was_in_view() {
        let mut world = World::new();
        world.apply(&entered(0.0));
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId::object(7),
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
        world.apply(&GameEvent::SelfId(EntityId::object(1)));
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
            id: EntityId::object(9),
            position: at(1.0),
        });
        world.apply(&GameEvent::EntityDied {
            id: EntityId::object(9),
        });
        assert_eq!(world.entities().count(), 0);
    }
}
