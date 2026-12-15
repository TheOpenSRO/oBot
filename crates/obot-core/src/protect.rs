//! Protection: drink a potion when health or mana runs low.
//!
//! The behaviour does not know which items are potions: that is in the
//! game's item table, which the engine does not read. Its caller gives it
//! the ids of the items that restore health and of those that restore mana.
//!
//! It uses the instant lane, so a potion goes out in the same step as a
//! blow or a walk. After asking for one it waits [`RETRY`] before asking
//! again, whatever the answer was: OpenSRO's server refuses a potion drunk
//! too soon after the last and keeps the item
//! (`server/internal/session/useitem.go`), so asking early costs nothing
//! but a refusal. The wait is this behaviour's own choice.

use std::collections::BTreeSet;
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::Action;
use crate::world::{Gauge, World};

/// How long to wait after asking for a potion before asking for another.
pub const RETRY: Duration = Duration::from_millis(1500);

/// The protection behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Protect {
    hp_items: BTreeSet<i64>,
    mp_items: BTreeSet<i64>,
    hp_below: u32,
    mp_below: u32,
    asked_at: Option<Duration>,
}

impl Protect {
    /// Drinks for health below `hp_below` percent and for mana below
    /// `mp_below` percent. 0 turns a side off. It knows no potions until it
    /// is given some.
    pub fn new(hp_below: u32, mp_below: u32) -> Self {
        Protect {
            hp_below,
            mp_below,
            ..Protect::default()
        }
    }

    /// The ids, in the game's item table, of the items that restore health.
    pub fn with_hp_items(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.hp_items = ids.into_iter().collect();
        self
    }

    /// The ids of the items that restore mana.
    pub fn with_mp_items(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.mp_items = ids.into_iter().collect();
        self
    }
}

/// The lowest slot holding one of these items, when the gauge is under the
/// mark. A character with no health left is dead, and drinks nothing.
fn slot_for(world: &World, gauge: Option<Gauge>, below: u32, items: &BTreeSet<i64>) -> Option<u8> {
    let gauge = gauge?;
    if gauge.current == 0 || gauge.percent() >= below {
        return None;
    }
    world
        .inventory()
        .find(|(_, stack)| stack.quantity > 0 && items.contains(&stack.item_id))
        .map(|(slot, _)| slot)
}

impl Behaviour for Protect {
    fn name(&self) -> &str {
        "protect"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        100
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        if self
            .asked_at
            .is_some_and(|at| now.saturating_sub(at) < RETRY)
        {
            return None;
        }
        let health = world.health();
        // Mana is not worth a potion to the dead either.
        let alive = health.is_none_or(|h| h.current > 0);
        let slot = slot_for(world, health, self.hp_below, &self.hp_items).or_else(|| {
            alive
                .then(|| slot_for(world, world.mana(), self.mp_below, &self.mp_items))
                .flatten()
        })?;
        self.asked_at = Some(now);
        Some(Action::UseItem { slot })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::GameEvent;
    use crate::world::ItemStack;

    const HP_POTION: i64 = 10;
    const MP_POTION: i64 = 20;

    fn world(hp: u32, mp: u32, bag: &[(u8, i64, u32)]) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::Health(Gauge {
            current: hp,
            max: 100,
        }));
        world.apply(&GameEvent::Mana(Gauge {
            current: mp,
            max: 100,
        }));
        world.apply(&GameEvent::Inventory(
            bag.iter()
                .map(|&(slot, item_id, quantity)| (slot, ItemStack { item_id, quantity }))
                .collect(),
        ));
        world
    }

    fn protect() -> Protect {
        Protect::new(50, 30)
            .with_hp_items([HP_POTION])
            .with_mp_items([MP_POTION])
    }

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    const BAG: [(u8, i64, u32); 4] = [
        (2, 99, 5),
        (4, MP_POTION, 3),
        (7, HP_POTION, 3),
        (9, HP_POTION, 8),
    ];

    #[test]
    fn drinks_for_health_under_the_mark_from_the_lowest_slot() {
        let mut p = protect();
        assert_eq!(p.decide(&world(50, 100, &BAG), secs(0.0)), None);
        assert_eq!(
            p.decide(&world(49, 100, &BAG), secs(0.0)),
            Some(Action::UseItem { slot: 7 })
        );
    }

    #[test]
    fn waits_before_the_next_potion() {
        let mut p = protect();
        let low = world(10, 100, &BAG);
        assert!(p.decide(&low, secs(0.0)).is_some());
        assert_eq!(p.decide(&low, secs(1.4)), None);
        assert_eq!(p.decide(&low, secs(1.5)), Some(Action::UseItem { slot: 7 }));
    }

    #[test]
    fn health_goes_before_mana_and_mana_is_served_when_health_is_fine() {
        let mut p = protect();
        assert_eq!(
            p.decide(&world(10, 10, &BAG), secs(0.0)),
            Some(Action::UseItem { slot: 7 })
        );
        assert_eq!(
            p.decide(&world(90, 10, &BAG), secs(2.0)),
            Some(Action::UseItem { slot: 4 })
        );
        assert_eq!(p.decide(&world(90, 30, &BAG), secs(4.0)), None);
    }

    #[test]
    fn without_a_health_potion_it_still_drinks_for_mana() {
        let bag = [(4, MP_POTION, 1)];
        assert_eq!(
            protect().decide(&world(10, 10, &bag), secs(0.0)),
            Some(Action::UseItem { slot: 4 })
        );
    }

    #[test]
    fn drinks_nothing_when_dead_when_empty_or_when_it_knows_no_potions() {
        assert_eq!(protect().decide(&world(0, 0, &BAG), secs(0.0)), None);
        assert_eq!(protect().decide(&world(10, 10, &[]), secs(0.0)), None);
        assert_eq!(
            protect().decide(&world(10, 10, &[(7, HP_POTION, 0)]), secs(0.0)),
            None
        );
        assert_eq!(
            Protect::new(50, 30).decide(&world(10, 10, &BAG), secs(0.0)),
            None
        );
        // A side set to 0 is off.
        let mut hp_off = Protect::new(0, 30)
            .with_hp_items([HP_POTION])
            .with_mp_items([MP_POTION]);
        assert_eq!(hp_off.decide(&world(1, 100, &BAG), secs(0.0)), None);
        // Before the game has told the health, nothing is drunk for it.
        let mut unknown = World::new();
        unknown.apply(&GameEvent::Inventory(vec![(
            7,
            ItemStack {
                item_id: HP_POTION,
                quantity: 1,
            },
        )]));
        assert_eq!(protect().decide(&unknown, secs(0.0)), None);
    }
}
