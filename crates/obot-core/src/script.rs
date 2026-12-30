//! A script: a list of steps run in order — walk, wait, cast a skill, use an
//! item, say a line.
//!
//! While a script has steps left it holds the body lane, so the hunt, the
//! town loop and looting leave the character alone; when the last step is
//! done they go on. Each step sends its action once and waits for the game
//! to say it happened (a walk's arrival, a skill's use, an item's use) or
//! for its patience to run out, so a lost answer cannot stop the script.
//!
//! The waiting times are this behaviour's own choices.

use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, ChatChannel, GameEvent};
use crate::place::from_game;
use crate::world::{Position, World};

/// How near the point walked to the character counts as arrived, in world
/// units.
pub const ARRIVED: f32 = 8.0;

/// How long a step waits for its answer before going on anyway.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// How long after a step that finished at once the next begins: a moment
/// between two sent actions so the game can take one at a time.
pub const SETTLE: Duration = Duration::from_millis(600);

/// One step of a script.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Walk to the game's X and Y, as its minimap shows them.
    Walk {
        /// The game's X, as its minimap shows it.
        x: f32,
        /// The game's Y, as its minimap shows it.
        y: f32,
    },
    /// Stand for this long.
    Wait(Duration),
    /// Cast a skill on the character itself.
    Cast {
        /// The skill's id in the game's skill table.
        skill: i64,
    },
    /// Use an item from the bag.
    Use {
        /// The item's id in the game's item table.
        item: i64,
    },
    /// Say a line in the nearby chat.
    Say(String),
}

/// Runs the steps of a script in order. See the module text.
#[derive(Debug, Default)]
pub struct Script {
    steps: Vec<Step>,
    /// The next step to take.
    at: usize,
    /// When the next step may begin.
    until: Option<Duration>,
    /// When the step under way sent its action; `None` before it is sent.
    sent: Option<Duration>,
    /// The step's action took effect, or was refused.
    answered: bool,
}

impl Script {
    /// A script of these steps, in order.
    pub fn new(steps: impl IntoIterator<Item = Step>) -> Self {
        Script {
            steps: steps.into_iter().collect(),
            at: 0,
            until: None,
            sent: None,
            answered: false,
        }
    }

    /// The steps still to take.
    pub fn remaining(&self) -> usize {
        self.steps.len().saturating_sub(self.at)
    }

    /// Moves past the step under way and leaves a moment before the next.
    fn next(&mut self, now: Duration) {
        self.at += 1;
        self.sent = None;
        self.answered = false;
        self.until = Some(now + SETTLE);
    }
}

fn flat_to(here: Position, x: f32, z: f32) -> f32 {
    (here.x - x).hypot(here.z - z)
}

impl Behaviour for Script {
    fn name(&self) -> &str {
        "script"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        30
    }

    fn holds_lane(&self) -> bool {
        self.at < self.steps.len()
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        if self.sent.is_none() {
            return;
        }
        let Some(step) = self.steps.get(self.at) else {
            return;
        };
        self.answered |= match (step, event) {
            (Step::Cast { skill }, GameEvent::SkillUsed { skill: used }) => skill == used,
            (Step::Cast { .. }, GameEvent::SkillRefused { .. }) => true,
            (Step::Use { .. }, GameEvent::ItemUsed { .. }) => true,
            (Step::Use { .. }, GameEvent::ItemUseRefused { .. }) => true,
            _ => false,
        };
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        if self.at >= self.steps.len() {
            return None;
        }
        if let Some(until) = self.until {
            if now < until {
                return None;
            }
            self.until = None;
        }
        let step = self.steps[self.at].clone();
        match step {
            Step::Wait(d) => {
                self.at += 1;
                self.sent = None;
                self.answered = false;
                self.until = Some(now + d);
                None
            }
            Step::Walk { x, y } => {
                let here = world.position()?;
                let Some((wx, wz)) = from_game(world.frame(), x, y) else {
                    self.next(now);
                    return None;
                };
                match self.sent {
                    None => {
                        self.sent = Some(now);
                        Some(Action::MoveTo(Position {
                            x: wx,
                            y: here.y,
                            z: wz,
                        }))
                    }
                    Some(at) => {
                        if flat_to(here, wx, wz) <= ARRIVED || now.saturating_sub(at) >= PATIENCE {
                            self.next(now);
                        }
                        None
                    }
                }
            }
            Step::Cast { skill } => match self.sent {
                None => {
                    self.sent = Some(now);
                    Some(Action::CastSkill { skill })
                }
                Some(at) => {
                    if self.answered || now.saturating_sub(at) >= PATIENCE {
                        self.next(now);
                    }
                    None
                }
            },
            Step::Use { item } => match self.sent {
                None => {
                    let slot = world
                        .inventory()
                        .find(|(_, stack)| stack.item_id == item)
                        .map(|(slot, _)| slot);
                    match slot {
                        Some(slot) => {
                            self.sent = Some(now);
                            Some(Action::UseItem { slot })
                        }
                        None => {
                            self.next(now);
                            None
                        }
                    }
                }
                Some(at) => {
                    if self.answered || now.saturating_sub(at) >= PATIENCE {
                        self.next(now);
                    }
                    None
                }
            },
            Step::Say(text) => match self.sent {
                None => {
                    self.sent = Some(now);
                    Some(Action::Say {
                        channel: ChatChannel::All,
                        to: None,
                        text,
                    })
                }
                Some(_) => {
                    self.next(now);
                    None
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::ItemStack;

    fn world() -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "zone".to_owned(),
            frame: "97/168".to_owned(),
            position: Position {
                x: 0.0,
                y: 7.0,
                z: -1280.0,
            },
        });
        world
    }

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    #[test]
    fn waits_then_casts() {
        let world = world();
        let mut script = Script::new([Step::Wait(secs(2.0)), Step::Cast { skill: 113 }]);
        assert_eq!(script.remaining(), 2);
        assert_eq!(script.decide(&world, secs(0.0)), None);
        assert!(script.holds_lane());
        assert_eq!(script.decide(&world, secs(1.0)), None);
        assert_eq!(
            script.decide(&world, secs(2.1)),
            Some(Action::CastSkill { skill: 113 })
        );
    }

    #[test]
    fn walks_to_the_given_game_point_and_moves_on_at_arrival() {
        let mut world = world();
        let mut script = Script::new([
            Step::Walk {
                x: 6437.0,
                y: 1029.0,
            },
            Step::Wait(secs(1.0)),
        ]);
        let Some(Action::MoveTo(to)) = script.decide(&world, secs(0.0)) else {
            panic!("a walk is asked");
        };
        assert_eq!((to.x, to.y, to.z), (50.0, 7.0, 270.0));
        // Not there yet: the script waits for the walk.
        assert_eq!(script.decide(&world, secs(1.0)), None);
        // Arrived: the wait runs, then the script holds no lane.
        world.apply(&GameEvent::SelfMoved {
            position: Position {
                x: 50.0,
                y: 7.0,
                z: 270.0,
            },
        });
        assert_eq!(script.decide(&world, secs(2.0)), None);
        assert!(script.holds_lane());
        assert_eq!(script.decide(&world, secs(3.5)), None);
        assert!(!script.holds_lane());
        assert_eq!(script.remaining(), 0);
    }

    #[test]
    fn a_lost_answer_times_out_and_a_refusal_moves_on() {
        let mut world = world();
        let mut script = Script::new([Step::Cast { skill: 7 }, Step::Use { item: 44 }]);
        assert_eq!(
            script.decide(&world, secs(0.0)),
            Some(Action::CastSkill { skill: 7 })
        );
        assert_eq!(script.decide(&world, secs(5.0)), None);
        script.on_event(
            &world,
            &GameEvent::SkillRefused {
                skill: 7,
                reason: "not ready".to_owned(),
            },
        );
        assert_eq!(script.decide(&world, secs(5.1)), None);
        // The item is not in the bag: its step is passed over at once.
        assert_eq!(script.decide(&world, secs(6.0)), None);
        assert!(!script.holds_lane());
    }

    #[test]
    fn uses_the_first_bag_slot_with_the_item_and_says_a_line() {
        let mut world = world();
        world.apply(&GameEvent::Inventory(vec![
            (
                2,
                ItemStack {
                    item_id: 10,
                    quantity: 5,
                },
            ),
            (
                7,
                ItemStack {
                    item_id: 44,
                    quantity: 3,
                },
            ),
        ]));
        let mut script = Script::new([Step::Use { item: 44 }, Step::Say("hello".to_owned())]);
        assert_eq!(
            script.decide(&world, secs(0.0)),
            Some(Action::UseItem { slot: 7 })
        );
        // The next step waits for the item's use or its patience.
        assert_eq!(script.decide(&world, secs(1.0)), None);
        script.on_event(&world, &GameEvent::ItemUsed { slot: Some(7) });
        assert_eq!(script.decide(&world, secs(1.1)), None);
        assert_eq!(
            script.decide(&world, secs(2.0)),
            Some(Action::Say {
                channel: ChatChannel::All,
                to: None,
                text: "hello".to_owned(),
            })
        );
        assert_eq!(script.decide(&world, secs(2.7)), None);
        assert!(!script.holds_lane());
    }
}
