//! What a run of the bot came to: its time, kills, experience, gold, what
//! was picked up and used, deaths, the levels gained, and how worn the most worn item is, for the game's Bot window.
//!
//! The counting is a behaviour that never acts: it hears every event and is
//! asked at every step while the bot runs, which is how it counts the time.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use obot_core::{Action, Behaviour, EntityId, GameEvent, Lane, World};

/// A pause between two steps longer than this is not counted as time the
/// bot ran: it was stopped, or out of the world. oBot's own choice.
const GAP: Duration = Duration::from_secs(2);

/// Below this much time, no rate an hour is given. oBot's own choice.
const RATE_AFTER: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
struct Tally {
    running: Duration,
    last: Option<Duration>,
    /// Monsters the character landed a blow on, until they die or go.
    hit: BTreeSet<EntityId>,
    kills: u64,
    exp: i64,
    gold_start: Option<u64>,
    gold_now: Option<u64>,
    picked_items: u64,
    picked_gold: u64,
    used: u64,
    deaths: u64,
    dead: bool,
    level_start: Option<u32>,
    level_now: Option<u32>,
    /// The share of its durability the most worn item has left, in percent.
    worn: Option<u32>,
}

/// The statistics of one bot, shared between its counting behaviour and
/// whoever shows them.
#[derive(Debug, Clone, Default)]
pub struct Stats(Arc<Mutex<Tally>>);

impl Stats {
    /// The behaviour that counts. Add it to the bot.
    pub fn behaviour(&self) -> Box<dyn Behaviour> {
        Box::new(Counter(Arc::clone(&self.0)))
    }

    /// What the run came to, as (what, how much) pairs, in the order to
    /// show them: Time, Kills, Experience, Gold, Picked up, Items used,
    /// Deaths, then Level and Durability once the game has
    /// told them. A rate an hour, "(450/h)", follows a count after the
    /// first minute.
    pub fn lines(&self) -> Vec<(String, String)> {
        let t = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let hours = t.running.as_secs_f64() / 3600.0;
        let rate = |n: f64| {
            if t.running >= RATE_AFTER {
                format!(" ({}/h)", grouped((n / hours).round() as i64))
            } else {
                String::new()
            }
        };
        let gold = match (t.gold_start, t.gold_now) {
            (Some(start), Some(now)) => {
                i64::try_from(now).unwrap_or(i64::MAX) - i64::try_from(start).unwrap_or(i64::MAX)
            }
            _ => 0,
        };
        let sign = if gold > 0 { "+" } else { "" };
        let mut lines = vec![
            ("Time".to_owned(), clock(t.running)),
            (
                "Kills".to_owned(),
                format!("{}{}", grouped(t.kills as i64), rate(t.kills as f64)),
            ),
            (
                "Experience".to_owned(),
                format!("{}{}", grouped(t.exp), rate(t.exp as f64)),
            ),
            (
                "Gold".to_owned(),
                format!("{sign}{}{}", grouped(gold), rate(gold as f64)),
            ),
            (
                "Picked up".to_owned(),
                format!(
                    "{} item(s), {} gold",
                    grouped(t.picked_items as i64),
                    grouped(t.picked_gold as i64)
                ),
            ),
            ("Items used".to_owned(), grouped(t.used as i64)),
            ("Deaths".to_owned(), grouped(t.deaths as i64)),
        ];
        if let (Some(start), Some(now)) = (t.level_start, t.level_now) {
            let up = if now > start {
                format!(" (+{})", now - start)
            } else {
                String::new()
            };
            lines.push(("Level".to_owned(), format!("{now}{up}")));
        }
        if let Some(worn) = t.worn {
            lines.push(("Durability".to_owned(), format!("lowest {worn}%")));
        }
        lines
    }
}

/// A whole number with its thousands marked: 12,345.
fn grouped(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// A time as hours, minutes and seconds: 1:02:03, or 2:03 under an hour.
fn clock(time: Duration) -> String {
    let s = time.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

struct Counter(Arc<Mutex<Tally>>);

impl Counter {
    fn tally(&self) -> std::sync::MutexGuard<'_, Tally> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Behaviour for Counter {
    fn name(&self) -> &str {
        "stats"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    /// Asked first, so that it is asked at every step.
    fn priority(&self) -> i32 {
        i32::MAX
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        let mut t = self.tally();
        match event {
            GameEvent::AttackLanded { target, .. } => {
                t.hit.insert(*target);
            }
            GameEvent::EntityDied { id } => {
                if t.hit.remove(id) {
                    t.kills += 1;
                }
            }
            GameEvent::EntityGone { id } => {
                t.hit.remove(id);
            }
            GameEvent::ExpGained { exp } => t.exp += exp,
            GameEvent::Gold(gold) => {
                t.gold_start.get_or_insert(*gold);
                t.gold_now = Some(*gold);
            }
            GameEvent::PickedUp { quantity, gold, .. } => {
                if *gold {
                    t.picked_gold += u64::from(*quantity);
                } else {
                    t.picked_items += 1;
                }
            }
            GameEvent::ItemUsed { .. } => t.used += 1,
            GameEvent::Health(gauge) => {
                if gauge.current == 0 && !t.dead {
                    t.deaths += 1;
                }
                t.dead = gauge.current == 0;
            }
            _ => {}
        }
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        let mut t = self.tally();
        if let Some(level) = world.level() {
            t.level_start.get_or_insert(level);
            t.level_now = Some(level);
        }
        t.worn = world.most_worn().map(|(_, left)| left);
        if let Some(last) = t.last {
            let gap = now.saturating_sub(last);
            if gap <= GAP {
                t.running += gap;
            }
        }
        t.last = Some(now);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obot_core::Gauge;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    fn value(stats: &Stats, what: &str) -> String {
        stats
            .lines()
            .into_iter()
            .find(|(w, _)| w == what)
            .map(|(_, v)| v)
            .unwrap()
    }

    #[test]
    fn counts_a_run() {
        let stats = Stats::default();
        let mut counter = stats.behaviour();
        let world = World::new();
        let wolf = EntityId::monster(1);
        let other = EntityId::monster(2);
        for event in [
            GameEvent::Gold(1_000),
            GameEvent::AttackLanded {
                target: wolf,
                damage: 10,
                critical: false,
            },
            GameEvent::ExpGained { exp: 1_500 },
            GameEvent::EntityDied { id: wolf },
            // Not the character's kill (the NEGATIVE).
            GameEvent::EntityDied { id: other },
            GameEvent::PickedUp {
                id: EntityId::ground_item(5),
                item_id: 0,
                quantity: 300,
                gold: true,
            },
            GameEvent::PickedUp {
                id: EntityId::ground_item(6),
                item_id: 8,
                quantity: 1,
                gold: false,
            },
            GameEvent::Gold(1_300),
            GameEvent::ItemUsed { slot: Some(13) },
            GameEvent::Health(Gauge {
                current: 0,
                max: 100,
            }),
            GameEvent::Health(Gauge {
                current: 0,
                max: 100,
            }),
            GameEvent::Health(Gauge {
                current: 50,
                max: 100,
            }),
        ] {
            counter.on_event(&world, &event);
        }
        // 90 seconds of steps a second apart, a stop of 10 minutes, and 30
        // more: two minutes.
        for s in 0..=90 {
            counter.decide(&world, secs(s));
        }
        for s in 690..=720 {
            counter.decide(&world, secs(s));
        }
        assert_eq!(value(&stats, "Time"), "2:00");
        assert_eq!(value(&stats, "Kills"), "1 (30/h)");
        assert_eq!(value(&stats, "Experience"), "1,500 (45,000/h)");
        assert_eq!(value(&stats, "Gold"), "+300 (9,000/h)");
        assert_eq!(value(&stats, "Picked up"), "1 item(s), 300 gold");
        assert_eq!(value(&stats, "Items used"), "1");
        assert_eq!(value(&stats, "Deaths"), "1");
        // Not told yet: no level and no durability.
        let told = |what: &str| stats.lines().iter().any(|(w, _)| w == what);
        assert!(!told("Level") && !told("Durability"));
    }

    #[test]
    fn tells_the_levels_gained_and_the_most_worn_item() {
        let stats = Stats::default();
        let mut counter = stats.behaviour();
        let mut world = World::new();
        for event in [
            GameEvent::Level(30),
            GameEvent::WornDurability(vec![obot_core::Durability {
                slot: 1,
                current: 30,
                max: 40,
            }]),
        ] {
            world.apply(&event);
        }
        counter.decide(&world, secs(0));
        assert_eq!(value(&stats, "Level"), "30");
        assert_eq!(value(&stats, "Durability"), "lowest 75%");
        world.apply(&GameEvent::Level(32));
        world.apply(&GameEvent::DurabilityChanged {
            slot: 1,
            current: 10,
        });
        counter.decide(&world, secs(1));
        assert_eq!(value(&stats, "Level"), "32 (+2)");
        assert_eq!(value(&stats, "Durability"), "lowest 25%");
    }

    #[test]
    fn says_no_rate_before_a_minute_and_writes_numbers_plainly() {
        let stats = Stats::default();
        assert_eq!(value(&stats, "Kills"), "0");
        assert_eq!(value(&stats, "Time"), "0:00");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(grouped(-1_000), "-1,000");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }
}
