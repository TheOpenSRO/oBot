//! The loop: events in, decisions, actions out.

use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameLink, LinkError};
use crate::world::World;

/// Whether the bot is acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunState {
    /// The bot watches the game and keeps its world current, and sends
    /// nothing.
    #[default]
    Stopped,
    /// The bot acts.
    Running,
}

/// What one [`Bot::step`] did.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StepReport {
    /// How many game events were read.
    pub events: usize,
    /// The actions sent, with the name of the behaviour that chose each.
    pub sent: Vec<(String, Action)>,
}

/// A bot: one link, one world, and the behaviours that decide.
pub struct Bot<L: GameLink> {
    link: L,
    world: World,
    state: RunState,
    /// Sorted by priority, highest first; equal priorities keep the order
    /// they were added in.
    behaviours: Vec<Box<dyn Behaviour>>,
}

impl<L: GameLink> Bot<L> {
    /// A stopped bot on this link, with no behaviours.
    pub fn new(link: L) -> Self {
        let mut world = World::new();
        world.set_link(link.kind());
        Bot {
            link,
            world,
            state: RunState::Stopped,
            behaviours: Vec::new(),
        }
    }

    /// Adds a behaviour.
    pub fn add_behaviour(&mut self, behaviour: Box<dyn Behaviour>) {
        // Insert after every behaviour of the same or higher priority, so
        // equal priorities stay in the order they were added.
        let priority = behaviour.priority();
        let at = self
            .behaviours
            .iter()
            .position(|b| b.priority() < priority)
            .unwrap_or(self.behaviours.len());
        self.behaviours.insert(at, behaviour);
    }

    /// The names of the behaviours, in the order they are asked.
    pub fn behaviour_names(&self) -> Vec<&str> {
        self.behaviours.iter().map(|b| b.name()).collect()
    }

    /// The bot's picture of the game.
    pub fn world(&self) -> &World {
        &self.world
    }

    /// The link, for the caller that owns its connection.
    pub fn link(&self) -> &L {
        &self.link
    }

    /// The link, mutably.
    pub fn link_mut(&mut self) -> &mut L {
        &mut self.link
    }

    /// Whether the bot is acting.
    pub fn state(&self) -> RunState {
        self.state
    }

    /// Starts acting from the next step.
    pub fn start(&mut self) {
        self.state = RunState::Running;
    }

    /// Stops acting. The world stays current.
    pub fn stop(&mut self) {
        self.state = RunState::Stopped;
    }

    /// One turn of the loop.
    ///
    /// Reads every event the link has, applies each to the world and shows
    /// it to every behaviour. Then, if the bot is running and its character
    /// is in the world, asks the behaviours of each lane in priority order
    /// and sends the first action proposed in each lane. A behaviour that
    /// proposes nothing but holds its lane ends the asking for that lane.
    ///
    /// `now` is the time since the caller started the bot. The engine reads
    /// no clock of its own.
    pub fn step(&mut self, now: Duration) -> Result<StepReport, LinkError> {
        let mut report = StepReport::default();

        while let Some(event) = self.link.poll()? {
            self.world.apply(&event);
            for behaviour in &mut self.behaviours {
                behaviour.on_event(&self.world, &event);
            }
            report.events += 1;
        }
        self.world.advance(now);

        if self.state != RunState::Running || !self.world.in_world() {
            return Ok(report);
        }

        for lane in Lane::ALL {
            let mut chosen = None;
            for behaviour in self.behaviours.iter_mut().filter(|b| b.lane() == lane) {
                if let Some(action) = behaviour.decide(&self.world, now) {
                    chosen = Some((behaviour.name().to_owned(), action));
                    break;
                }
                if behaviour.holds_lane() {
                    break;
                }
            }
            if let Some((name, action)) = chosen {
                self.link.act(action.clone())?;
                report.sent.push((name, action));
            }
        }

        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{GameEvent, LoopbackLink};
    use crate::world::{EntityId, EntityKind, Gauge, Position};
    use std::cell::Cell;
    use std::rc::Rc;

    const START: Position = Position {
        x: 100.0,
        y: 0.0,
        z: 100.0,
    };

    /// Proposes a fixed action whenever asked, and counts what it is shown.
    struct Always {
        name: &'static str,
        lane: Lane,
        priority: i32,
        action: Option<Action>,
        asked: Rc<Cell<u32>>,
        seen: Rc<Cell<u32>>,
    }

    impl Always {
        fn new(name: &'static str, lane: Lane, priority: i32, action: Option<Action>) -> Self {
            Always {
                name,
                lane,
                priority,
                action,
                asked: Rc::default(),
                seen: Rc::default(),
            }
        }
    }

    impl Behaviour for Always {
        fn name(&self) -> &str {
            self.name
        }
        fn lane(&self) -> Lane {
            self.lane
        }
        fn priority(&self) -> i32 {
            self.priority
        }
        fn on_event(&mut self, _world: &World, _event: &GameEvent) {
            self.seen.set(self.seen.get() + 1);
        }
        fn decide(&mut self, _world: &World, _now: Duration) -> Option<Action> {
            self.asked.set(self.asked.get() + 1);
            self.action.clone()
        }
    }

    /// Drinks from slot 13 below half health.
    struct Potion;

    impl Behaviour for Potion {
        fn name(&self) -> &str {
            "potion"
        }
        fn lane(&self) -> Lane {
            Lane::Instant
        }
        fn priority(&self) -> i32 {
            100
        }
        fn decide(&mut self, world: &World, _now: Duration) -> Option<Action> {
            let health = world.health()?;
            (health.percent() < 50).then_some(Action::UseItem { slot: 13 })
        }
    }

    fn entered() -> GameEvent {
        GameEvent::EnteredWorld {
            zone: "testzone".to_owned(),
            frame: String::new(),
            position: START,
        }
    }

    fn in_world() -> Bot<LoopbackLink> {
        let mut bot = Bot::new(LoopbackLink::new());
        bot.link_mut().push_event(GameEvent::Connected);
        bot.link_mut().push_event(entered());
        bot
    }

    fn hunting_with_drops() -> Bot<LoopbackLink> {
        let mut bot = in_world();
        bot.world.set_link(crate::link::LinkKind::Embedded);
        let orders = crate::Orders::new();
        bot.add_behaviour(Box::new(crate::Loot::new().following(orders.clone())));
        bot.add_behaviour(Box::new(crate::Hunt::any().following(orders)));
        bot.start();
        bot.step(Duration::ZERO).unwrap();
        bot
    }

    fn drop_at(bot: &mut Bot<LoopbackLink>, raw: i64, dx: f32) -> EntityId {
        let id = EntityId::ground_item(raw);
        bot.link_mut().push_event(GameEvent::EntityAppeared {
            id,
            kind: EntityKind::GroundItem,
            position: Position {
                x: START.x + dx,
                ..START
            },
        });
        bot.link_mut().push_event(GameEvent::EntityItem {
            id,
            item: crate::world::GroundItem {
                item_id: 1,
                quantity: 1,
                gold: true,
                owner: None,
            },
        });
        id
    }

    fn monster(bot: &mut Bot<LoopbackLink>, raw: i64) -> EntityId {
        let id = EntityId::monster(raw);
        bot.link_mut().push_event(GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Monster,
            position: START,
        });
        id
    }

    #[test]
    fn hunting_preempts_a_pickup_and_ignores_fresh_drops_during_a_fight() {
        let mut bot = hunting_with_drops();
        let far = drop_at(&mut bot, 1, 40.);
        let step = |bot: &mut Bot<LoopbackLink>, s| bot.step(Duration::from_secs(s)).unwrap().sent;
        assert_eq!(step(&mut bot, 10)[0].1, Action::PickUp(far));
        let first = monster(&mut bot, 1);
        assert_eq!(step(&mut bot, 11)[0].1, Action::Attack(first));
        bot.link_mut().push_event(GameEvent::AttackLanded {
            target: first,
            damage: 5,
            critical: false,
        });
        let near = drop_at(&mut bot, 2, 3.);
        assert!(step(&mut bot, 12).is_empty());
        let second = monster(&mut bot, 2);
        bot.link_mut()
            .push_event(GameEvent::EntityDied { id: first });
        assert_eq!(step(&mut bot, 13)[0].1, Action::PickUp(near));
        // No reply to the pickup. Another drop cannot delay the next fight.
        drop_at(&mut bot, 3, 1.);
        assert_eq!(step(&mut bot, 14)[0].1, Action::Attack(second));
    }

    #[test]
    fn hunting_never_detours_between_targets_and_resumes_loot_when_clear() {
        let mut bot = hunting_with_drops();
        let far = drop_at(&mut bot, 1, 40.);
        let first = monster(&mut bot, 1);
        assert_eq!(
            bot.step(Duration::from_secs(10)).unwrap().sent[0].1,
            Action::Attack(first)
        );
        let second = monster(&mut bot, 2);
        bot.link_mut().push_event(GameEvent::AttackLanded {
            target: first,
            damage: 1,
            critical: false,
        });
        bot.link_mut()
            .push_event(GameEvent::EntityDied { id: first });
        assert_eq!(
            bot.step(Duration::from_secs(11)).unwrap().sent[0].1,
            Action::Attack(second)
        );
        bot.link_mut()
            .push_event(GameEvent::EntityGone { id: second });
        assert_eq!(
            bot.step(Duration::from_secs(12)).unwrap().sent[0].1,
            Action::PickUp(far)
        );
    }

    /// Proposes nothing and holds its lane, or not.
    struct Holder(bool);

    impl Behaviour for Holder {
        fn name(&self) -> &str {
            "holder"
        }
        fn lane(&self) -> Lane {
            Lane::Body
        }
        fn priority(&self) -> i32 {
            9
        }
        fn holds_lane(&self) -> bool {
            self.0
        }
        fn decide(&mut self, _world: &World, _now: Duration) -> Option<Action> {
            None
        }
    }

    #[test]
    fn a_behaviour_that_holds_its_lane_keeps_the_ones_after_it_from_acting() {
        for (holds, sent) in [(true, 0), (false, 1)] {
            let mut link = LoopbackLink::new();
            link.push_event(GameEvent::Connected);
            link.push_event(GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: String::new(),
                position: Position {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
            });
            let mut bot = Bot::new(link);
            bot.add_behaviour(Box::new(Always::new(
                "attack",
                Lane::Body,
                0,
                Some(Action::Attack(EntityId::object(7))),
            )));
            bot.add_behaviour(Box::new(Holder(holds)));
            // Another lane is not held.
            bot.add_behaviour(Box::new(Always::new(
                "potion",
                Lane::Instant,
                0,
                Some(Action::UseItem { slot: 13 }),
            )));
            bot.start();
            let report = bot.step(Duration::ZERO).unwrap();
            assert_eq!(report.sent.len(), sent + 1, "holds: {holds}");
        }
    }

    #[test]
    fn a_stopped_bot_watches_and_sends_nothing() {
        let mut bot = in_world();
        let attack = Always::new(
            "attack",
            Lane::Body,
            0,
            Some(Action::Attack(EntityId::object(7))),
        );
        let (asked, seen) = (attack.asked.clone(), attack.seen.clone());
        bot.add_behaviour(Box::new(attack));

        let report = bot.step(Duration::ZERO).unwrap();
        assert_eq!(report.events, 2);
        assert!(report.sent.is_empty());
        assert_eq!(seen.get(), 2, "a stopped bot still shows events");
        assert_eq!(asked.get(), 0, "a stopped bot does not ask");
        assert!(bot.world().in_world());
        assert!(bot.link().actions().is_empty());
    }

    #[test]
    fn a_running_bot_outside_the_world_sends_nothing() {
        let mut bot = Bot::new(LoopbackLink::new());
        bot.add_behaviour(Box::new(Always::new(
            "attack",
            Lane::Body,
            0,
            Some(Action::Attack(EntityId::object(7))),
        )));
        bot.link_mut().push_event(GameEvent::Connected);
        bot.start();
        assert!(bot.step(Duration::ZERO).unwrap().sent.is_empty());
    }

    #[test]
    fn the_highest_priority_proposal_in_a_lane_wins() {
        let mut bot = in_world();
        let low = Always::new("walk", Lane::Body, 1, Some(Action::MoveTo(START)));
        let idle = Always::new("idle", Lane::Body, 9, None);
        let high = Always::new(
            "attack",
            Lane::Body,
            5,
            Some(Action::Attack(EntityId::object(7))),
        );
        let (low_asked, idle_asked) = (low.asked.clone(), idle.asked.clone());
        bot.add_behaviour(Box::new(low));
        bot.add_behaviour(Box::new(idle));
        bot.add_behaviour(Box::new(high));
        assert_eq!(bot.behaviour_names(), ["idle", "attack", "walk"]);

        bot.start();
        let report = bot.step(Duration::ZERO).unwrap();
        assert_eq!(
            report.sent,
            [("attack".to_owned(), Action::Attack(EntityId::object(7)))]
        );
        assert_eq!(idle_asked.get(), 1, "a higher behaviour is asked first");
        assert_eq!(low_asked.get(), 0, "nothing below the winner is asked");
    }

    #[test]
    fn equal_priorities_keep_the_order_they_were_added_in() {
        let mut bot = in_world();
        for name in ["first", "second", "third"] {
            bot.add_behaviour(Box::new(Always::new(name, Lane::Body, 3, None)));
        }
        assert_eq!(bot.behaviour_names(), ["first", "second", "third"]);
    }

    #[test]
    fn each_lane_sends_its_own_action_in_one_step() {
        let mut bot = in_world();
        bot.add_behaviour(Box::new(Always::new(
            "attack",
            Lane::Body,
            0,
            Some(Action::Attack(EntityId::object(7))),
        )));
        bot.add_behaviour(Box::new(Potion));
        bot.link_mut().push_event(GameEvent::EntityAppeared {
            id: EntityId::object(7),
            kind: EntityKind::Monster,
            position: START,
        });
        bot.link_mut().push_event(GameEvent::Health(Gauge {
            current: 40,
            max: 100,
        }));
        bot.start();

        let report = bot.step(Duration::ZERO).unwrap();
        assert_eq!(
            bot.link().actions(),
            [
                Action::UseItem { slot: 13 },
                Action::Attack(EntityId::object(7))
            ]
        );
        assert_eq!(report.sent.len(), 2);

        // Healed: the potion behaviour goes quiet, the attack goes on.
        bot.link_mut().take_actions();
        bot.link_mut().push_event(GameEvent::Health(Gauge {
            current: 90,
            max: 100,
        }));
        bot.step(Duration::from_millis(100)).unwrap();
        assert_eq!(bot.link().actions(), [Action::Attack(EntityId::object(7))]);
    }

    #[test]
    fn stop_takes_effect_at_the_next_step() {
        let mut bot = in_world();
        bot.add_behaviour(Box::new(Always::new(
            "attack",
            Lane::Body,
            0,
            Some(Action::Attack(EntityId::object(7))),
        )));
        bot.start();
        assert_eq!(bot.step(Duration::ZERO).unwrap().sent.len(), 1);
        bot.stop();
        assert_eq!(bot.state(), RunState::Stopped);
        assert!(bot.step(Duration::ZERO).unwrap().sent.is_empty());
    }

    #[test]
    fn leaving_the_world_stops_the_actions_without_stopping_the_bot() {
        let mut bot = in_world();
        bot.add_behaviour(Box::new(Always::new(
            "attack",
            Lane::Body,
            0,
            Some(Action::Attack(EntityId::object(7))),
        )));
        bot.start();
        bot.link_mut().push_event(GameEvent::LeftWorld);
        assert!(bot.step(Duration::ZERO).unwrap().sent.is_empty());
        assert_eq!(bot.state(), RunState::Running);

        bot.link_mut().push_event(entered());
        assert_eq!(bot.step(Duration::ZERO).unwrap().sent.len(), 1);
    }
}
