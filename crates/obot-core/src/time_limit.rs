//! A time limit: after so long, read a return scroll and hunt no more.
//!
//! The time is counted from the first step the bot runs. When it is up the
//! behaviour reads one return scroll, when the bag holds one, and from then
//! on holds the body's lane, so that the hunt, the loot, the town and the
//! route do not move the character again. Coming back from death goes
//! before it. Potions, buffs and pets, which do not walk, go on.

use std::collections::BTreeSet;
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::Action;
use crate::world::World;

/// The time-limit behaviour. See the module text.
#[derive(Debug, Default)]
pub struct TimeLimit {
    limit: Duration,
    scrolls: BTreeSet<i64>,
    started: Option<Duration>,
    over: bool,
    read: bool,
}

impl TimeLimit {
    /// Ends the hunt after `limit`.
    pub fn new(limit: Duration) -> Self {
        TimeLimit {
            limit,
            ..TimeLimit::default()
        }
    }

    /// The ids of the return scrolls, one of which is read when the time
    /// is up.
    pub fn with_scrolls(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.scrolls = ids.into_iter().collect();
        self
    }

    /// Whether the time is up.
    pub fn over(&self) -> bool {
        self.over
    }
}

impl Behaviour for TimeLimit {
    fn name(&self) -> &str {
        "time limit"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        80
    }

    fn holds_lane(&self) -> bool {
        self.over
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        let started = *self.started.get_or_insert(now);
        if now.saturating_sub(started) < self.limit {
            return None;
        }
        self.over = true;
        if self.read || world.health().is_some_and(|h| h.current == 0) {
            return None;
        }
        self.read = true;
        world
            .inventory()
            .find(|(_, stack)| stack.quantity > 0 && self.scrolls.contains(&stack.item_id))
            .map(|(slot, _)| Action::UseItem { slot })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::GameEvent;
    use crate::world::{Gauge, ItemStack};

    fn world(bag: &[(u8, i64)]) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::Health(Gauge {
            current: 50,
            max: 100,
        }));
        world.apply(&GameEvent::Inventory(
            bag.iter()
                .map(|&(slot, item_id)| {
                    (
                        slot,
                        ItemStack {
                            item_id,
                            quantity: 1,
                        },
                    )
                })
                .collect(),
        ));
        world
    }

    #[test]
    fn reads_a_scroll_once_when_the_time_is_up_and_holds_the_body() {
        let mut limit = TimeLimit::new(Duration::from_secs(60)).with_scrolls([61]);
        let w = world(&[(2, 5), (6, 61)]);
        assert_eq!(limit.decide(&w, Duration::from_secs(100)), None);
        assert!(!limit.holds_lane());
        assert_eq!(limit.decide(&w, Duration::from_secs(159)), None);
        assert_eq!(
            limit.decide(&w, Duration::from_secs(160)),
            Some(Action::UseItem { slot: 6 })
        );
        assert!(limit.holds_lane() && limit.over());
        assert_eq!(limit.decide(&w, Duration::from_secs(170)), None);
        assert!(limit.holds_lane());
    }

    #[test]
    fn without_a_scroll_it_only_stops() {
        let mut limit = TimeLimit::new(Duration::from_secs(1)).with_scrolls([61]);
        let w = world(&[(2, 5)]);
        assert_eq!(limit.decide(&w, Duration::ZERO), None);
        assert_eq!(limit.decide(&w, Duration::from_secs(1)), None);
        assert!(limit.holds_lane());
    }
}
