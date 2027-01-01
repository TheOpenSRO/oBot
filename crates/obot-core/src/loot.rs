//! Looting: walk to what lies on the ground and pick it up.
//!
//! What this behaviour relies on, from TrueSRO's server code
//! (`server/internal/grounditem`, `server/internal/session/grounditem.go`):
//!
//! - A drop is reserved for its owner for a time, and then anyone may pick
//!   it. The server says when the reservation ends.
//! - The character must stand close to the item to pick it up, and the
//!   server refuses from further away.
//!
//! Hunting takes priority, including while waiting for a blow. Between
//! fights a hunt sharing our orders can allow one pickup without walking.
//!
//! Through a client ([`LinkKind::walks_into_reach`]) the pick-up is asked
//! at once: the client's own pick-up walks to the item first, as a
//! player's click does (`World3D._pick_up_ground_item`). Otherwise, with
//! the character's speed known the world follows its walk, and the pick-up
//! is asked only once the character is within reach; without it the
//! behaviour walks to the item and asks until the server lets it, or until
//! it gives up. The waiting times are its own choices.

use std::collections::BTreeSet;
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent, LinkKind, PickUpRefusal};
use crate::world::{Entity, EntityId, EntityKind, PetKind, Position, World};

/// How long to wait between two requests to pick the same item up.
pub const RETRY: Duration = Duration::from_secs(1);

/// How near the item the character must be, on the ground, before the
/// pick-up is asked: inside the 10 units TrueSRO's server allows
/// (`grounditem.PickRange`), which it measures with the height as well.
pub const REACH: f32 = 8.0;

/// How long a walk that was asked may take to show in the world before it
/// is asked again.
const WALK_PATIENCE: Duration = Duration::from_secs(2);

/// How far the walk the world shows may end from the item and still be the
/// walk to it, in world units: as far as the wire's truncation of the
/// point asked moves it ([`crate::route::SENT_OFF`]).
const SAME_POINT: f32 = crate::route::SENT_OFF;

/// How long to try for one item before leaving it.
pub const GIVE_UP: Duration = Duration::from_secs(20);

/// How long to try for one item while the character stands in one place,
/// through a client that walks to it: it does not get there. oBot's own.
pub const STAND_GIVE_UP: Duration = Duration::from_secs(6);

/// How far from where it stood the character must be to have moved. oBot's
/// own.
const STOOD: f32 = 20.0;

/// The looting behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Loot {
    target: Option<EntityId>,
    /// When this target was taken.
    since: Option<Duration>,
    /// Where the character stands while it goes for this target, since when,
    /// and when that was last looked at: a fight in between starts it anew.
    stood: Option<(Position, Duration, Duration)>,
    /// Whether the walk to it was asked.
    walked: bool,
    /// When that walk was asked.
    walked_at: Option<Duration>,
    /// When it was last asked for.
    asked_at: Option<Duration>,
    /// Items not to try again: refused for good, or given up on.
    left: BTreeSet<EntityId>,
    /// Take gold and nothing else.
    gold_only: bool,
    /// Maximum ground distance from the character, in world units.
    radius: Option<f32>,
    orders: Option<crate::Orders>,
    /// The ids, in the game's item table, of items to leave lying.
    skip: BTreeSet<i64>,
    /// Leave the picking to the character's picking pet while it is out.
    to_pet: bool,
}

impl Loot {
    /// Apply the active named area's pickup circle as well as the personal limit.
    pub fn following(mut self, orders: crate::Orders) -> Self {
        orders.register_picker();
        self.orders = Some(orders);
        self
    }

    /// Picks up everything the character may pick, nearest first.
    pub fn new() -> Self {
        Loot::default()
    }

    /// Only consider drops within this many world units of the character
    /// on the ground. The usual view limit still applies.
    pub fn within(mut self, radius: f32) -> Self {
        self.radius = Some(radius);
        self
    }

    /// Takes gold and leaves every item.
    pub fn gold_only(mut self) -> Self {
        self.gold_only = true;
        self
    }

    /// Leaves the items of these ids, in the game's item table, lying.
    /// Gold is always taken.
    pub fn skipping(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.skip.extend(ids);
        self
    }

    /// Leaves the picking to the character's picking pet while one is out;
    /// with none out the character picks up itself.
    pub fn leaving_to_pet(mut self) -> Self {
        self.to_pet = true;
        self
    }

    /// The item being gone for now.
    pub fn target(&self) -> Option<EntityId> {
        self.target
    }

    fn forget_target(&mut self) {
        self.target = None;
        self.since = None;
        self.stood = None;
        self.walked = false;
        self.walked_at = None;
        self.asked_at = None;
    }

    fn leave(&mut self, id: EntityId) {
        self.left.insert(id);
        if self.target == Some(id) {
            self.forget_target();
        }
    }

    /// Whether the character may pick this up, as far as the world says.
    fn wanted(
        &self,
        entity: &Entity,
        me: Option<EntityId>,
        here: Position,
        area: &PickArea,
    ) -> bool {
        entity.kind == EntityKind::GroundItem
            && in_view(here, entity.position)
            && !self.left.contains(&entity.id)
            && area.permits(here, entity.position, self.radius)
            && entity.item.is_some_and(|item| {
                let mine = match item.owner {
                    None => true,
                    Some(owner) => me.is_some_and(|me| me.raw == owner),
                };
                let chosen = item.gold || (!self.gold_only && !self.skip.contains(&item.item_id));
                mine && chosen
            })
    }
}

// The ground list covers a whole zone (TrueSRO GroundItemHandler),
// sometimes several towns. Holding the body lane for one remote drop
// starves Hunt. Use the same 3 x 3 view as monster selection (TrueSRO
// combat.CellOf, world.InView and GameCursor.in_view_window). Check again
// every step so walking away relinquishes the lane without blacklisting.
fn in_view(here: Position, item: Position) -> bool {
    let block = |v: f32| ((v + 960.0) / 320.0).floor();
    (block(here.x) - block(item.x)).abs() <= 1.0 && (block(here.z) - block(item.z)).abs() <= 1.0
}

/// Resolve the centre once per decision. A configured limit cannot be
/// checked in an unknown frame, so neither picker issues new orders there.
pub(crate) enum PickArea {
    Anywhere,
    Unavailable,
    Circle(Position, f32),
}

impl PickArea {
    pub(crate) fn active(world: &World, orders: Option<&crate::Orders>) -> Self {
        if orders.is_some_and(crate::Orders::awaiting_level) {
            return Self::Unavailable;
        }
        let Some(((x, y, _), radius)) = orders.and_then(|o| o.hunt_area().zip(o.pick_radius()))
        else {
            return Self::Anywhere;
        };
        match crate::place::from_game(world.frame(), x, y) {
            Some((x, z)) => {
                Self::Circle(Position { x, y: 0.0, z }, radius * crate::place::GAME_UNIT)
            }
            None => Self::Unavailable,
        }
    }

    pub(crate) fn permits(&self, here: Position, item: Position, radius: Option<f32>) -> bool {
        radius.is_none_or(|r| flat_distance(here, item) <= r)
            && match self {
                Self::Anywhere => true,
                Self::Unavailable => false,
                Self::Circle(centre, limit) => flat_distance(*centre, item) <= *limit,
            }
    }
}

pub(crate) fn at_feet(here: Position, e: &Entity) -> bool {
    e.kind == EntityKind::GroundItem
        && flat_distance(here, e.position).hypot(here.y - e.position.y) <= REACH
}

fn flat_distance(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(a.z - b.z)
}

impl Behaviour for Loot {
    fn name(&self) -> &str {
        "loot"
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
            GameEvent::PickUpRefused { id, reason } => match reason {
                // Still walking there, or someone's pick is under way.
                PickUpRefusal::TooFar | PickUpRefusal::Busy => {}
                _ => self.leave(*id),
            },
            GameEvent::PickedUp { id, .. } if self.target == Some(*id) => self.forget_target(),
            // Told anew, as when its reservation ends: worth another try.
            GameEvent::EntityItem { id, .. } => {
                self.left.remove(id);
            }
            GameEvent::EntityGone { id } => {
                self.left.remove(id);
            }
            GameEvent::EnteredWorld { .. } | GameEvent::LeftWorld | GameEvent::Disconnected => {
                self.forget_target();
                self.left.clear();
            }
            _ => {}
        }
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        let here = world.position()?;
        let me = world.me();
        if self.to_pet && world.pets().any(|pet| pet.kind == PetKind::Picker) {
            self.forget_target();
            return None;
        }
        let area = PickArea::active(world, self.orders.as_ref());
        let quick = self.orders.as_ref().is_some_and(|o| o.take_pick(now));
        if quick {
            // An old walk must never decide this turn. Use the normal
            // ownership, pet, radius and item filters for the new choice.
            self.forget_target();
        }
        if let Some(id) = self.target {
            if !world
                .entity(id)
                .is_some_and(|e| self.wanted(e, me, here, &area))
            {
                self.forget_target();
            } else if self
                .since
                .is_some_and(|since| now.saturating_sub(since) >= GIVE_UP)
            {
                self.leave(id);
            } else if world.link().is_some_and(LinkKind::walks_into_reach) {
                match self.stood {
                    Some((at, since, seen))
                        if flat_distance(at, here) <= STOOD && now.saturating_sub(seen) < RETRY =>
                    {
                        if now.saturating_sub(since) >= STAND_GIVE_UP {
                            self.leave(id);
                        } else {
                            self.stood = Some((at, since, now));
                        }
                    }
                    _ => self.stood = Some((here, now, now)),
                }
            }
        }
        if self.target.is_none() {
            let nearest = world
                .entities()
                .filter(|e| !quick || at_feet(here, e))
                .filter(|e| self.wanted(e, me, here, &area))
                .min_by(|a, b| {
                    flat_distance(here, a.position).total_cmp(&flat_distance(here, b.position))
                })?;
            if quick {
                self.asked_at = Some(now);
                self.walked = true;
            }
            self.target = Some(nearest.id);
            self.since = Some(now);
        }
        let id = self.target?;
        if quick {
            return Some(Action::PickUp(id));
        }
        let at = world.entity(id)?.position;
        let reaches = world.link().is_some_and(LinkKind::walks_into_reach);
        if reaches {
            // The client walks there for the pick-up asked: not asked again
            // on the way.
            let walking = world.speed().is_some()
                && world
                    .destination()
                    .is_some_and(|to| flat_distance(here, to) > SAME_POINT);
            let waited = self
                .asked_at
                .is_none_or(|asked| now.saturating_sub(asked) >= RETRY);
            if (self.asked_at.is_some() && walking) || !waited {
                return None;
            }
            self.asked_at = Some(now);
            return Some(Action::PickUp(id));
        }
        if !self.walked {
            self.walked = true;
            self.walked_at = Some(now);
            return Some(Action::MoveTo(Position {
                x: at.x,
                y: here.y,
                z: at.z,
            }));
        }
        // On its way: nothing is asked from out of reach. A walk the world
        // does not show was not taken, or was cut short, and is asked
        // again.
        if world.speed().is_some() && flat_distance(here, at) > REACH {
            let shown = world
                .destination()
                .is_some_and(|to| flat_distance(to, at) <= SAME_POINT);
            let waited = self
                .walked_at
                .is_none_or(|asked| now.saturating_sub(asked) >= WALK_PATIENCE);
            if !shown && waited {
                self.walked = false;
            }
            return None;
        }
        if self
            .asked_at
            .is_some_and(|asked| now.saturating_sub(asked) < RETRY)
        {
            return None;
        }
        self.asked_at = Some(now);
        Some(Action::PickUp(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::GroundItem;

    fn world_at(x: f32, z: f32) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: String::new(),
            position: Position { x, y: 7.0, z },
        });
        world.apply(&GameEvent::SelfId(EntityId::object(42)));
        world
    }

    fn drop_item(world: &mut World, raw: i64, x: f32, z: f32, owner: Option<i64>) -> EntityId {
        let id = EntityId::ground_item(raw);
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::GroundItem,
            position: Position { x, y: 0.0, z },
        });
        world.apply(&GameEvent::EntityItem {
            id,
            item: GroundItem {
                item_id: 1,
                quantity: 1,
                gold: false,
                owner,
            },
        });
        id
    }

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    #[test]
    fn remote_drops_do_not_hold_the_lane_against_nearby_monsters() {
        let mut world = world_at(-68000.0, -7200.0);
        world.set_link(LinkKind::Embedded);
        drop_item(&mut world, 1, 120.0, 900.0, Some(42));
        drop_item(&mut world, 2, 140.0, 880.0, None);
        let mob = EntityId::monster(7);
        world.apply(&GameEvent::EntityAppeared {
            id: mob,
            kind: EntityKind::Monster,
            position: Position {
                x: -67990.0,
                y: 7.0,
                z: -7200.0,
            },
        });
        let mut loot = Loot::new();
        assert_eq!(loot.decide(&world, Duration::ZERO), None);
        assert!(!loot.holds_lane());
        assert_eq!(
            crate::Hunt::any().decide(&world, Duration::ZERO),
            Some(Action::Attack(mob))
        );
    }

    #[test]
    fn pending_area_selection_pauses_both_pickers_until_the_level_arrives() {
        let mut world = world_at(0., 0.);
        let orders = crate::Orders::new();
        let mut areas = crate::Areas::new(
            vec![crate::NamedArea {
                name: "Camp".into(),
                x: 1.,
                y: 2.,
                radius: 3.,
                pick_radius: Some(2.),
                levels: Some((4, 5)),
                polygon: None,
            }],
            orders.clone(),
        );
        let item = drop_item(&mut world, 1, 1., 0., None);
        let mut loot = Loot::new().following(orders.clone());
        assert_eq!(loot.decide(&world, Duration::ZERO), None);
        assert!(matches!(
            PickArea::active(&world, Some(&orders)),
            PickArea::Unavailable
        ));
        world.apply(&GameEvent::Level(1));
        areas.decide(&world, secs(1.0));
        loot.decide(&world, secs(1.0));
        assert_eq!(loot.target(), Some(item));
    }

    #[test]
    fn crossing_the_pick_radius_releases_the_lane_without_abandoning_the_drop() {
        let mut world = world_at(0.0, 0.0);
        let item = drop_item(&mut world, 1, 30.0, 40.0, None);
        let mut loot = Loot::new().within(50.0);
        // Exactly on the circle, even though the ground slopes.
        assert_eq!(loot.decide(&world, secs(0.0)), walk_to(30.0, 40.0));
        let moved = |x| GameEvent::SelfMoved {
            position: Position { x, y: 7.0, z: 0.0 },
        };
        world.apply(&moved(-1.0));
        assert_eq!(loot.decide(&world, secs(1.0)), None);
        assert!(!loot.holds_lane());
        world.apply(&moved(1.0));
        assert_eq!(loot.decide(&world, secs(2.0)), walk_to(30.0, 40.0));
        assert_eq!(loot.target(), Some(item));
    }

    #[test]
    fn walking_out_of_view_releases_the_lane_and_returning_reconsiders_the_drop() {
        let mut world = world_at(-1.0, 0.0);
        world.set_link(LinkKind::Embedded);
        let item = drop_item(&mut world, 1, -321.0, 319.0, None);
        let mut loot = Loot::new();
        assert_eq!(loot.decide(&world, secs(0.0)), Some(Action::PickUp(item)));
        world.apply(&GameEvent::SelfMoved {
            position: Position {
                x: 0.0,
                y: 7.0,
                z: 0.0,
            },
        });
        assert_eq!(loot.decide(&world, secs(0.1)), None);
        assert!(!loot.holds_lane());
        world.apply(&GameEvent::SelfMoved {
            position: Position {
                x: -321.0,
                y: 7.0,
                z: 320.0,
            },
        });
        assert_eq!(loot.decide(&world, secs(0.2)), Some(Action::PickUp(item)));
    }

    #[test]
    fn through_a_client_it_asks_the_pick_up_at_once() {
        let mut world = world_at(0.0, 0.0);
        world.set_link(LinkKind::Embedded);
        world.apply(&GameEvent::Speed(10.0));
        world.advance(secs(0.0));
        let item = drop_item(&mut world, 1, 30.0, 0.0, None);
        let mut loot = Loot::new();
        assert_eq!(loot.decide(&world, secs(0.0)), Some(Action::PickUp(item)));
        // The client walks there: not asked again on the way.
        world.apply(&GameEvent::SelfMoving {
            from: world.position().unwrap(),
            to: Position {
                x: 29.0,
                y: 7.0,
                z: 0.0,
            },
        });
        for tenth in 1..27 {
            let now = secs(tenth as f32 / 10.0);
            world.advance(now);
            assert_eq!(loot.decide(&world, now), None, "asked at {now:?}");
        }
        world.advance(secs(3.0));
        assert_eq!(loot.decide(&world, secs(3.0)), Some(Action::PickUp(item)));
    }

    #[test]
    fn leaves_the_picking_to_the_pet_while_it_is_out() {
        let mut world = world_at(0.0, 0.0);
        let item = drop_item(&mut world, 1, 5.0, 0.0, None);
        let mut loot = Loot::new().leaving_to_pet();
        let picker = crate::world::Pet {
            id: EntityId::object(7),
            kind: PetKind::Picker,
            name: None,
            health: 50,
            max_health: None,
            hunger: None,
            level: None,
            item_slot: None,
        };
        world.apply(&GameEvent::PetOut(picker.clone()));
        assert_eq!(loot.decide(&world, secs(0.0)), None);
        assert_eq!(loot.target(), None);
        // A fighting pet is no picker (the NEGATIVE).
        let mut fighter_world = world_at(0.0, 0.0);
        let other = drop_item(&mut fighter_world, 1, 5.0, 0.0, None);
        fighter_world.apply(&GameEvent::PetOut(crate::world::Pet {
            kind: PetKind::Fighter,
            ..picker.clone()
        }));
        assert!(Loot::new()
            .leaving_to_pet()
            .decide(&fighter_world, secs(0.0))
            .is_some());
        let _ = other;
        // The picker put away: the character picks up itself.
        world.apply(&GameEvent::PetGone { id: picker.id });
        assert!(loot.decide(&world, secs(1.0)).is_some());
        assert_eq!(loot.target(), Some(item));
    }

    fn walk_to(x: f32, z: f32) -> Option<Action> {
        Some(Action::MoveTo(Position { x, y: 7.0, z }))
    }

    #[test]
    fn walks_to_the_nearest_item_it_may_pick_and_asks_until_it_has_it() {
        let mut world = world_at(0.0, 0.0);
        drop_item(&mut world, 1, 3.0, 0.0, Some(99));
        let mine = drop_item(&mut world, 2, 20.0, 0.0, Some(42));
        drop_item(&mut world, 3, 50.0, 0.0, None);
        let mut loot = Loot::new();

        assert_eq!(loot.decide(&world, secs(0.0)), walk_to(20.0, 0.0));
        assert_eq!(loot.target(), Some(mine));
        assert_eq!(loot.decide(&world, secs(0.1)), Some(Action::PickUp(mine)));
        let refused = GameEvent::PickUpRefused {
            id: mine,
            reason: PickUpRefusal::TooFar,
        };
        loot.on_event(&world, &refused);
        assert_eq!(loot.decide(&world, secs(0.5)), None);
        assert_eq!(loot.decide(&world, secs(1.2)), Some(Action::PickUp(mine)));

        let picked = GameEvent::PickedUp {
            id: mine,
            item_id: 1,
            quantity: 1,
            gold: false,
        };
        loot.on_event(&world, &picked);
        world.apply(&GameEvent::EntityGone { id: mine });
        assert_eq!(loot.decide(&world, secs(1.3)), walk_to(50.0, 0.0));
    }

    #[test]
    fn with_its_speed_known_it_asks_only_once_it_is_within_reach() {
        let mut world = world_at(0.0, 0.0);
        let item = drop_item(&mut world, 1, 50.0, 0.0, None);
        world.apply(&GameEvent::Speed(10.0));
        world.advance(secs(0.0));
        let mut loot = Loot::new();
        assert_eq!(loot.decide(&world, secs(0.0)), walk_to(50.0, 0.0));
        // The game takes the walk, and the world follows it.
        world.apply(&GameEvent::SelfMoving {
            from: world.position().unwrap(),
            to: Position {
                x: 50.0,
                y: 7.0,
                z: 0.0,
            },
        });
        for tenth in 1..42 {
            let now = secs(tenth as f32 / 10.0);
            world.advance(now);
            assert_eq!(loot.decide(&world, now), None, "asked at {now:?}");
        }
        // 42.5 units walked: 7.5 from the item.
        world.advance(secs(4.25));
        assert_eq!(loot.decide(&world, secs(4.25)), Some(Action::PickUp(item)));
    }

    #[test]
    fn a_walk_to_an_item_that_the_world_does_not_show_is_asked_again() {
        let mut world = world_at(0.0, 0.0);
        drop_item(&mut world, 1, 50.0, 0.0, None);
        world.apply(&GameEvent::Speed(10.0));
        let mut loot = Loot::new();
        assert_eq!(loot.decide(&world, secs(0.0)), walk_to(50.0, 0.0));
        // The game says nothing about the walk.
        assert_eq!(loot.decide(&world, secs(1.0)), None);
        assert_eq!(loot.decide(&world, secs(2.1)), None);
        assert_eq!(loot.decide(&world, secs(2.2)), walk_to(50.0, 0.0));
    }

    #[test]
    fn leaves_an_item_refused_for_good_until_it_is_told_anew() {
        let mut world = world_at(0.0, 0.0);
        let item = drop_item(&mut world, 1, 5.0, 0.0, None);
        let mut loot = Loot::new();
        loot.decide(&world, secs(0.0));
        loot.decide(&world, secs(0.1));
        loot.on_event(
            &world,
            &GameEvent::PickUpRefused {
                id: item,
                reason: PickUpRefusal::CannotPick,
            },
        );
        assert_eq!(loot.target(), None);
        assert_eq!(loot.decide(&world, secs(5.0)), None);

        let again = GameEvent::EntityItem {
            id: item,
            item: GroundItem {
                item_id: 1,
                quantity: 1,
                gold: false,
                owner: None,
            },
        };
        world.apply(&again);
        loot.on_event(&world, &again);
        assert_eq!(loot.decide(&world, secs(6.0)), walk_to(5.0, 0.0));
    }

    #[test]
    fn takes_another_s_item_once_its_reservation_ends() {
        let mut world = world_at(0.0, 0.0);
        let item = drop_item(&mut world, 1, 5.0, 0.0, Some(99));
        let mut loot = Loot::new();
        assert_eq!(loot.decide(&world, secs(0.0)), None);
        let released = GameEvent::EntityItem {
            id: item,
            item: GroundItem {
                item_id: 1,
                quantity: 1,
                gold: false,
                owner: None,
            },
        };
        world.apply(&released);
        loot.on_event(&world, &released);
        assert_eq!(loot.decide(&world, secs(1.0)), walk_to(5.0, 0.0));
    }

    #[test]
    fn gives_up_on_an_item_it_cannot_get_and_takes_the_next() {
        let mut world = world_at(0.0, 0.0);
        let near = drop_item(&mut world, 1, 5.0, 0.0, None);
        let far = drop_item(&mut world, 2, 9.0, 0.0, None);
        let mut loot = Loot::new();
        loot.decide(&world, secs(0.0));
        assert_eq!(loot.target(), Some(near));
        assert_eq!(loot.decide(&world, secs(19.0)), Some(Action::PickUp(near)));
        assert_eq!(loot.decide(&world, secs(20.0)), walk_to(9.0, 0.0));
        assert_eq!(loot.target(), Some(far));
        // The one it left is not taken again.
        world.apply(&GameEvent::EntityGone { id: far });
        assert_eq!(loot.decide(&world, secs(21.0)), None);
    }

    #[test]
    fn takes_what_its_filter_lets_through() {
        use crate::world::GroundItem;
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: String::new(),
            position: Position {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
        });
        // Nearest first: a potion, a sword, gold.
        for (raw, item_id, gold, x) in [(1, 4, false, 1.0), (2, 9, false, 2.0), (3, 1, true, 3.0)] {
            let id = EntityId::ground_item(raw);
            world.apply(&GameEvent::EntityAppeared {
                id,
                kind: EntityKind::GroundItem,
                position: Position { x, y: 0.0, z: 0.0 },
            });
            world.apply(&GameEvent::EntityItem {
                id,
                item: GroundItem {
                    item_id,
                    quantity: 1,
                    gold,
                    owner: None,
                },
            });
        }
        let first = |mut loot: Loot| {
            loot.decide(&world, Duration::ZERO);
            loot.target().map(|id| id.raw)
        };
        assert_eq!(first(Loot::new()), Some(1));
        assert_eq!(first(Loot::new().skipping([4])), Some(2));
        assert_eq!(first(Loot::new().skipping([4, 9])), Some(3));
        assert_eq!(first(Loot::new().gold_only()), Some(3));
        // Gold is taken whatever its item id is.
        assert_eq!(first(Loot::new().skipping([1, 4, 9])), Some(3));
    }

    #[test]
    fn drops_its_target_when_the_item_goes_and_forgets_all_on_a_new_entry() {
        let mut world = world_at(0.0, 0.0);
        let item = drop_item(&mut world, 1, 5.0, 0.0, None);
        let mut loot = Loot::new();
        loot.decide(&world, secs(0.0));
        world.apply(&GameEvent::EntityGone { id: item });
        assert_eq!(loot.decide(&world, secs(0.1)), None);
        assert_eq!(loot.target(), None);

        assert_eq!(Loot::new().decide(&World::new(), secs(0.0)), None);
        // Without its own id the character takes only what nobody owns.
        let mut nameless = World::new();
        nameless.apply(&GameEvent::Connected);
        nameless.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: String::new(),
            position: Position {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
        });
        drop_item(&mut nameless, 1, 5.0, 0.0, Some(42));
        assert_eq!(Loot::new().decide(&nameless, secs(0.0)), None);
    }

    #[test]
    fn through_a_client_an_item_it_only_stands_before_is_soon_left() {
        let mut world = world_at(0.0, 0.0);
        world.set_link(LinkKind::Embedded);
        let item = drop_item(&mut world, 1, 60.0, 0.0, None);
        let mut loot = Loot::new();
        let mut left = None;
        for tenth in 0..120 {
            let now = Duration::from_millis(tenth * 100);
            loot.decide(&world, now);
            if left.is_none() && loot.left.contains(&item) {
                left = Some(now);
            }
        }
        let left = left.expect("the item is left");
        assert!(
            left >= STAND_GIVE_UP && left < STAND_GIVE_UP + RETRY,
            "{left:?}"
        );
    }
}
