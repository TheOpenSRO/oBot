//! Coming back from death: a character with no health left asks to be
//! revived, at its return point or where it lies.
//!
//! While the character is dead this behaviour keeps the others from
//! acting. Where the character goes after it is back is theirs: a hunt
//! that was given an area walks back to it.
//!
//! It can read a resurrection scroll first, once a death: OpenSRO's server
//! lets the dead use that item alone, and it revives where the character
//! lies (`server/internal/session/resurrectfill.go`). When that is refused
//! or there is none, it asks as above. It can also wait a while before
//! anything, for another player to revive the character.
//!
//! The waits here are oBot's own choices.

use std::collections::BTreeSet;
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::Action;
use crate::world::World;

/// How long the character lies before the first ask.
pub const DELAY: Duration = Duration::from_secs(2);

/// How long to wait before asking again.
pub const RETRY: Duration = Duration::from_secs(5);

/// The revive behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Revive {
    at_present_point: bool,
    /// When the character was first seen dead.
    dead_since: Option<Duration>,
    asked_at: Option<Duration>,
    deaths: u32,
    scrolls: BTreeSet<i64>,
    scroll_tried: bool,
    wait: Duration,
}

impl Revive {
    /// Revives at the character's return point.
    pub fn new() -> Self {
        Revive::default()
    }

    /// Revives where the character lies. The game allows it only to some
    /// characters, and refuses the others.
    pub fn at_present_point(mut self) -> Self {
        self.at_present_point = true;
        self
    }

    /// The ids of the resurrection scrolls, one of which is read first.
    pub fn with_scrolls(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.scrolls = ids.into_iter().collect();
        self
    }

    /// Lies this long before anything, when it is longer than [`DELAY`].
    pub fn waiting(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    /// How many deaths it has seen.
    pub fn deaths(&self) -> u32 {
        self.deaths
    }

    fn dead(world: &World) -> bool {
        world.health().is_some_and(|h| h.current == 0)
    }
}

impl Behaviour for Revive {
    fn name(&self) -> &str {
        "revive"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        90
    }

    fn holds_lane(&self) -> bool {
        self.dead_since.is_some()
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        if !Self::dead(world) {
            self.dead_since = None;
            self.asked_at = None;
            self.scroll_tried = false;
            return None;
        }
        let since = match self.dead_since {
            Some(since) => since,
            None => {
                self.deaths += 1;
                self.dead_since = Some(now);
                now
            }
        };
        let due = match self.asked_at {
            None => now.saturating_sub(since) >= DELAY.max(self.wait),
            Some(at) => now.saturating_sub(at) >= RETRY,
        };
        if !due {
            return None;
        }
        self.asked_at = Some(now);
        if !self.scroll_tried {
            self.scroll_tried = true;
            let scroll = world
                .inventory()
                .find(|(_, stack)| stack.quantity > 0 && self.scrolls.contains(&stack.item_id));
            if let Some((slot, _)) = scroll {
                return Some(Action::UseItem { slot });
            }
        }
        Some(Action::Revive {
            at_present_point: self.at_present_point,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::GameEvent;
    use crate::world::{Gauge, Position};

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    fn world(health: u32) -> World {
        let mut world = World::new();
        for event in [
            GameEvent::Connected,
            GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: String::new(),
                position: Position {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
            },
            GameEvent::Health(Gauge {
                current: health,
                max: 100,
            }),
        ] {
            world.apply(&event);
        }
        world
    }

    #[test]
    fn reads_a_scroll_first_once_a_death_and_can_wait() {
        let mut w = world(0);
        w.apply(&GameEvent::Inventory(vec![(
            4,
            crate::world::ItemStack {
                item_id: 77,
                quantity: 2,
            },
        )]));
        let mut revive = Revive::new().with_scrolls([77]);
        assert_eq!(revive.decide(&w, secs(0.0)), None);
        assert_eq!(
            revive.decide(&w, secs(2.0)),
            Some(Action::UseItem { slot: 4 })
        );
        // Refused, or not yet answered: the plain ask next.
        assert_eq!(
            revive.decide(&w, secs(7.0)),
            Some(Action::Revive {
                at_present_point: false
            })
        );
        // Back, then dead again: the scroll first again.
        revive.decide(&world(50), secs(8.0));
        assert_eq!(revive.decide(&w, secs(9.0)), None);
        assert_eq!(
            revive.decide(&w, secs(11.0)),
            Some(Action::UseItem { slot: 4 })
        );
        let mut patient = Revive::new().waiting(Duration::from_secs(30));
        assert_eq!(patient.decide(&w, secs(0.0)), None);
        assert_eq!(patient.decide(&w, secs(29.0)), None);
        assert!(patient.holds_lane());
        assert_eq!(
            patient.decide(&w, secs(30.0)),
            Some(Action::Revive {
                at_present_point: false
            })
        );
    }

    #[test]
    fn the_living_are_left_alone() {
        let mut revive = Revive::new();
        assert_eq!(revive.decide(&world(1), secs(0.0)), None);
        assert!(!revive.holds_lane());
        assert_eq!(revive.deaths(), 0);
    }

    #[test]
    fn the_dead_ask_after_a_moment_and_again_until_they_are_back() {
        let mut revive = Revive::new();
        let dead = world(0);
        assert_eq!(revive.decide(&dead, secs(10.0)), None);
        assert!(revive.holds_lane());
        assert_eq!(revive.decide(&dead, secs(11.9)), None);
        let ask = Some(Action::Revive {
            at_present_point: false,
        });
        assert_eq!(revive.decide(&dead, secs(12.0)), ask);
        assert_eq!(revive.decide(&dead, secs(16.9)), None);
        assert_eq!(revive.decide(&dead, secs(17.0)), ask);
        assert_eq!(revive.deaths(), 1);
        // Back.
        assert_eq!(revive.decide(&world(50), secs(18.0)), None);
        assert!(!revive.holds_lane());
        // A second death counts again and waits again.
        assert_eq!(revive.decide(&dead, secs(60.0)), None);
        assert_eq!(revive.deaths(), 2);
        let here = Revive::new().at_present_point().decide(&dead, secs(0.0));
        assert_eq!(here, None);
    }

    #[test]
    fn asks_for_where_it_lies_when_told_so() {
        let mut revive = Revive::new().at_present_point();
        let dead = world(0);
        revive.decide(&dead, secs(0.0));
        assert_eq!(
            revive.decide(&dead, secs(2.0)),
            Some(Action::Revive {
                at_present_point: true
            })
        );
    }
}
