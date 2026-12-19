//! Hunting areas by name, and the one for the character's level.
//!
//! A profile names its areas, each a circle or polygon in minimap units,
//! and may give each a range of levels. When the character's level is in
//! the range of an area other than the last one chosen for it here, the
//! character is sent there through the travel's desk ([`Orders`]) to hunt
//! there: at the start, and as it levels up out of one area's range into
//! another's. An area set by hand in the meantime stays until the level
//! next moves into another area's range.

use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::Action;
use crate::travel::{Goal, Journey, Orders};
use crate::world::World;

/// A hunting area by name.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedArea {
    /// Its name, as the player calls it.
    pub name: String,
    /// Its centre's X and Y, as the game's minimap shows them.
    pub x: f32,
    /// See `x`.
    pub y: f32,
    /// Its radius, in the minimap's units.
    pub radius: f32,
    /// Optional pickup radius from the centre in minimap units.
    pub pick_radius: Option<f32>,
    /// Optional attack boundary in minimap units, replacing the attack radius.
    pub polygon: Option<crate::polygon::Polygon>,
    /// The levels it is for, lowest and highest; `None` for an area chosen
    /// only by name.
    pub levels: Option<(u32, u32)>,
}

impl NamedArea {
    /// The order to go there and hunt there, on `orders`.
    pub fn go(&self, orders: &Orders) {
        orders.go_to_area(
            Goal::Place {
                x: self.x,
                y: self.y,
            },
            self.radius,
            self.pick_radius,
            self.polygon.clone(),
        );
    }
}

/// The area among `areas` whose name is `name`, compared without regard
/// to ASCII case.
pub fn named<'a>(areas: &'a [NamedArea], name: &str) -> Option<&'a NamedArea> {
    let name = name.trim();
    areas.iter().find(|a| a.name.eq_ignore_ascii_case(name))
}

/// Sends the character to the area for its level. See the module.
#[derive(Debug)]
pub struct Areas {
    areas: Vec<NamedArea>,
    orders: Orders,
    /// The area last chosen for the level.
    chosen: Option<usize>,
}

impl Areas {
    /// Chooses among `areas` and gives the orders to `orders`.
    pub fn new(areas: Vec<NamedArea>, orders: Orders) -> Self {
        orders
            .await_level(areas.iter().any(|a| a.levels.is_some()) && orders.hunt_area().is_none());
        Areas {
            areas,
            orders,
            chosen: None,
        }
    }
}

impl Behaviour for Areas {
    fn name(&self) -> &str {
        "areas"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    /// Before the travel, which takes the order in the same step.
    fn priority(&self) -> i32 {
        75
    }

    fn decide(&mut self, world: &World, _now: Duration) -> Option<Action> {
        let level = world.level()?;
        self.orders.await_level(false);
        if world.health().is_some_and(|h| h.current == 0) {
            return None;
        }
        let (i, area) = self.areas.iter().enumerate().find(|(_, a)| {
            a.levels
                .is_some_and(|(low, high)| (low..=high).contains(&level))
        })?;
        if self.chosen == Some(i) || self.orders.journey() == Journey::Going {
            return None;
        }
        self.chosen = Some(i);
        if self.orders.hunt_area() != Some((area.x, area.y, area.radius))
            || self.orders.pick_radius() != area.pick_radius
            || self.orders.polygon() != area.polygon
        {
            area.go(&self.orders);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::GameEvent;
    use crate::world::Gauge;

    fn area(name: &str, x: f32, levels: Option<(u32, u32)>) -> NamedArea {
        NamedArea {
            name: name.to_owned(),
            x,
            y: 1000.0,
            radius: 30.0,
            pick_radius: None,
            polygon: None,
            levels,
        }
    }

    fn world(level: u32) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::Level(level));
        world.apply(&GameEvent::Health(Gauge {
            current: 100,
            max: 100,
        }));
        world
    }

    #[test]
    fn goes_to_the_area_for_the_level_once_and_again_when_it_moves_on() {
        let orders = Orders::new();
        let areas = vec![
            area("Wolves", 100.0, Some((1, 9))),
            area("Mangyangs", 200.0, Some((10, 20))),
            area("Town", 300.0, None),
        ];
        let mut by_level = Areas::new(areas.clone(), orders.clone());
        let secs = Duration::from_secs;
        by_level.decide(&world(5), secs(0));
        assert_eq!(
            orders.goal(),
            Some(Goal::Place {
                x: 100.0,
                y: 1000.0
            })
        );
        // Arrived, and an area set by hand: left as it is at the same level.
        orders.stop();
        orders.set_hunt_area(300.0, 1000.0, 30.0);
        by_level.decide(&world(6), secs(1));
        assert_eq!(orders.goal(), None);
        // Level 10: the next area.
        by_level.decide(&world(10), secs(2));
        assert_eq!(
            orders.goal(),
            Some(Goal::Place {
                x: 200.0,
                y: 1000.0
            })
        );
        // No area for level 30.
        orders.stop();
        by_level.decide(&world(30), secs(3));
        assert_eq!(orders.goal(), None);
        assert_eq!(named(&areas, " mangyangs").map(|a| a.x), Some(200.0));
        assert_eq!(named(&areas, "Bears"), None);
    }
}
