//! What stands between the bot's thread and the server's.
//!
//! The bot's side is a [`Pump`]; the server's is a [`Hub`]. After each step
//! the pump puts into the hub what the bot knows (its status, the bag, the
//! bodies in view) and sends out what happened; before each step it carries
//! out what the server's callers asked.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use obot_core::{Action, Behaviour, Bot, EntityId, GameEvent, GameLink, Lane, StepReport, World};
use tokio::sync::{broadcast, oneshot};

use crate::convert;
use crate::pb;
use crate::pb::event::Event as E;

/// The name the pump's own behaviour has in the bot. It is left out of the
/// behaviours the status tells.
const TAP: &str = "api";

/// How many events a watcher may be behind before the oldest are dropped
/// for it. oBot's own choice.
const BACKLOG: usize = 4096;

/// How often the bodies in view are put into the hub when nothing was
/// heard of them: they move between two reports. oBot's own choice.
const ENTITIES_EVERY: Duration = Duration::from_millis(250);

/// How long a caller waits for the bot to carry out what it asked.
const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// What a caller may ask of the bot.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Command {
    Start,
    Stop,
    Act(Action),
}

/// Why the bot did not do what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AskError {
    /// The bot is not there, or did not answer in time.
    Gone,
    /// The bot's link refused, in its words.
    Refused(String),
}

/// Where a caller is answered: done, or the link's refusal.
type Reply = oneshot::Sender<Result<(), String>>;

struct Ask {
    command: Command,
    reply: Reply,
}

#[derive(Default)]
struct Snapshot {
    status: pb::Status,
    inventory: pb::Inventory,
    entities: Vec<pb::Entity>,
}

struct Shared {
    snapshot: RwLock<Snapshot>,
    events: broadcast::Sender<pb::Event>,
    asks: Mutex<mpsc::Sender<Ask>>,
}

/// The server's side: what the bot last put there, the events as they
/// come, and a way to ask the bot for something.
#[derive(Clone)]
pub struct Hub(Arc<Shared>);

/// Makes a hub and the pump that feeds it.
pub fn hub() -> (Hub, Pump) {
    let (asks, asked) = mpsc::channel();
    let (events, _) = broadcast::channel(BACKLOG);
    let hub = Hub(Arc::new(Shared {
        snapshot: RwLock::new(Snapshot::default()),
        events,
        asks: Mutex::new(asks),
    }));
    let pump = Pump {
        hub: hub.clone(),
        asked,
        seen: Rc::new(RefCell::new(Vec::new())),
        seq: 0,
        told: None,
        entities_at: None,
        first: true,
        answers: Vec::new(),
    };
    (hub, pump)
}

impl Hub {
    fn read<T>(&self, take: impl FnOnce(&Snapshot) -> T) -> T {
        take(
            &self
                .0
                .snapshot
                .read()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    pub(crate) fn status(&self) -> pb::Status {
        self.read(|s| s.status.clone())
    }

    pub(crate) fn inventory(&self) -> pb::Inventory {
        self.read(|s| s.inventory.clone())
    }

    pub(crate) fn entities(&self) -> Vec<pb::Entity> {
        self.read(|s| s.entities.clone())
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<pb::Event> {
        self.0.events.subscribe()
    }

    /// Asks the bot for something and waits until it has done it and the
    /// hub shows what came of it.
    pub(crate) async fn ask(&self, command: Command) -> Result<(), AskError> {
        let (reply, answer) = oneshot::channel();
        self.0
            .asks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(Ask { command, reply })
            .map_err(|_| AskError::Gone)?;
        match tokio::time::timeout(ANSWER_WITHIN, answer).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(why))) => Err(AskError::Refused(why)),
            _ => Err(AskError::Gone),
        }
    }
}

/// The pump's behaviour in the bot: it keeps what the game said during a
/// step, and never acts.
struct Tap(Rc<RefCell<Vec<GameEvent>>>);

impl Behaviour for Tap {
    fn name(&self) -> &str {
        TAP
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        i32::MIN
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        self.0.borrow_mut().push(event.clone());
    }

    fn decide(&mut self, _world: &World, _now: Duration) -> Option<Action> {
        None
    }
}

/// The bot's side of a [`Hub`]. It stays on the bot's thread.
pub struct Pump {
    hub: Hub,
    asked: mpsc::Receiver<Ask>,
    seen: Rc<RefCell<Vec<GameEvent>>>,
    /// The number of the last event sent out.
    seq: u64,
    /// The status last told as changed, without the parts that change all
    /// the time.
    told: Option<pb::Status>,
    /// When the bodies in view were last put into the hub.
    entities_at: Option<Duration>,
    /// Nothing was put into the hub yet.
    first: bool,
    /// The callers to answer once the hub shows what came of their asks.
    answers: Vec<(Reply, Result<(), String>)>,
}

/// A status without the parts that change all the time while nothing
/// happens: the reckoned position and the time buffs have left.
fn still(mut status: pb::Status) -> pb::Status {
    status.position = None;
    for buff in &mut status.buffs {
        buff.remaining_seconds = None;
    }
    status
}

impl Pump {
    /// Gives the bot the behaviour through which the pump hears what the
    /// game says. Call it once, before the first step.
    pub fn attach<L: GameLink>(&mut self, bot: &mut Bot<L>) {
        bot.add_behaviour(Box::new(Tap(Rc::clone(&self.seen))));
    }

    /// Carries out what callers asked since the last step. They are
    /// answered by [`Pump::after_step`].
    pub fn before_step<L: GameLink>(&mut self, bot: &mut Bot<L>) {
        while let Ok(ask) = self.asked.try_recv() {
            let result = match ask.command {
                Command::Start => {
                    bot.start();
                    Ok(())
                }
                Command::Stop => {
                    bot.stop();
                    Ok(())
                }
                Command::Act(action) => bot.link_mut().act(action).map_err(|e| e.to_string()),
            };
            self.answers.push((ask.reply, result));
        }
    }

    /// Puts what the bot knows after a step into the hub, sends out what
    /// happened in it, and answers the callers whose asks were carried out
    /// before it.
    pub fn after_step<L: GameLink>(&mut self, bot: &Bot<L>, report: &StepReport, now: Duration) {
        let world = bot.world();
        let mut out: Vec<E> = Vec::new();
        // Where in `out` a body's change stands, so that a body is told
        // once however much was said of it.
        let mut changed: BTreeMap<EntityId, usize> = BTreeMap::new();
        // Whether the character was put somewhere: the status is then told
        // even if nothing else about it changed.
        let mut placed = false;
        let mut bag = false;
        let mut bodies = false;

        for event in self.seen.borrow_mut().drain(..) {
            match event {
                GameEvent::Inventory(_) | GameEvent::InventorySlot { .. } => bag = true,
                GameEvent::BuffStarted {
                    owner,
                    skill,
                    token,
                    remaining,
                } => {
                    out.push(E::BuffStarted(pb::BuffStarted {
                        owner: Some(convert::entity_id(owner)),
                        buff: Some(pb::Buff {
                            skill,
                            token,
                            remaining_seconds: remaining.map(|r| r.as_secs_f32()),
                        }),
                    }));
                }
                GameEvent::BuffEnded { owner, tokens } => {
                    out.push(E::BuffEnded(pb::BuffEnded {
                        owner: Some(convert::entity_id(owner)),
                        tokens,
                    }));
                }
                GameEvent::AttackLanded {
                    target,
                    damage,
                    critical,
                } => out.push(E::AttackLanded(pb::AttackLanded {
                    target: Some(convert::entity_id(target)),
                    damage,
                    critical,
                })),
                GameEvent::AttackRefused { target, reason } => {
                    out.push(E::AttackRefused(pb::AttackRefused {
                        target: target.map(convert::entity_id),
                        reason,
                    }));
                }
                GameEvent::SkillUsed { skill } => out.push(E::SkillUsed(pb::SkillUsed { skill })),
                GameEvent::SkillRefused { skill, reason } => {
                    out.push(E::SkillRefused(pb::SkillRefused { skill, reason }));
                }
                GameEvent::SkillLearned { skill } => {
                    out.push(E::SkillLearned(pb::SkillLearned { skill }));
                }
                GameEvent::SkillLearnRefused { skill, reason } => {
                    out.push(E::SkillLearnRefused(pb::SkillLearnRefused {
                        skill,
                        reason,
                    }));
                }
                GameEvent::PickedUp {
                    id,
                    item_id,
                    quantity,
                    gold,
                } => out.push(E::PickedUp(pb::PickedUp {
                    id: Some(convert::entity_id(id)),
                    item_id,
                    quantity,
                    gold,
                })),
                GameEvent::PickUpRefused { id, reason } => {
                    out.push(E::PickUpRefused(pb::PickUpRefused {
                        id: Some(convert::entity_id(id)),
                        reason: convert::pick_up_refusal(reason),
                    }));
                }
                GameEvent::ItemUsed { slot } => out.push(E::ItemUsed(pb::ItemUsed {
                    slot: slot.map(u32::from),
                })),
                GameEvent::ItemUseRefused { slot, reason } => {
                    out.push(E::ItemUseRefused(pb::ItemUseRefused {
                        slot: slot.map(u32::from),
                        reason,
                    }));
                }
                GameEvent::Bought { item, quantity } => out.push(E::Bought(pb::Bought {
                    item_id: item,
                    quantity,
                })),
                GameEvent::BuyRefused { item, reason } => {
                    out.push(E::BuyRefused(pb::BuyRefused {
                        item_id: item,
                        reason,
                    }));
                }
                GameEvent::Sold { slot, gold } => out.push(E::Sold(pb::Sold {
                    slot: slot.map(u32::from),
                    gold,
                })),
                GameEvent::SellRefused { slot, reason } => {
                    out.push(E::SellRefused(pb::SellRefused {
                        slot: slot.map(u32::from),
                        reason,
                    }));
                }
                GameEvent::Repaired { gold_spent } => {
                    out.push(E::Repaired(pb::Repaired { gold_spent }));
                }
                GameEvent::RepairRefused { reason } => {
                    out.push(E::RepairRefused(pb::RepairRefused {
                        reason: convert::repair_refusal(reason),
                    }));
                }
                GameEvent::Deposited { slot } => out.push(E::Stored(pb::Stored {
                    slot: slot.map(u32::from),
                    withdrawn: false,
                })),
                GameEvent::Withdrawn { slot } => out.push(E::Stored(pb::Stored {
                    slot: slot.map(u32::from),
                    withdrawn: true,
                })),
                GameEvent::DepositRefused { slot, reason } => {
                    out.push(E::StoreRefused(pb::StoreRefused {
                        slot: slot.map(u32::from),
                        withdrawn: false,
                        reason,
                    }));
                }
                GameEvent::WithdrawRefused { slot, reason } => {
                    out.push(E::StoreRefused(pb::StoreRefused {
                        slot: slot.map(u32::from),
                        withdrawn: true,
                        reason,
                    }));
                }
                GameEvent::Chat {
                    channel,
                    from,
                    text,
                } => out.push(E::Chat(pb::Chat {
                    channel: convert::chat_channel(channel).into(),
                    from,
                    text,
                })),
                GameEvent::ChatSent { channel, to, text } => {
                    out.push(E::ChatSent(pb::ChatSent {
                        channel: convert::chat_channel(channel).into(),
                        to,
                        text,
                    }));
                }
                GameEvent::ChatRefused { channel, reason } => {
                    out.push(E::ChatRefused(pb::ChatRefused {
                        channel: convert::chat_channel(channel).into(),
                        reason,
                    }));
                }
                GameEvent::PartyInvited { by, join, flags } => {
                    out.push(E::PartyInvited(convert::invitation(
                        obot_core::Invitation { by, join, flags },
                    )));
                }
                GameEvent::PetPicked { pet, item } => out.push(E::PetPicked(pb::PetPicked {
                    pet: Some(convert::entity_id(pet)),
                    item: Some(convert::entity_id(item)),
                })),
                GameEvent::PetRefused { pet, item, reason } => {
                    out.push(E::PetRefused(pb::PetRefused {
                        pet: pet.map(convert::entity_id),
                        item: item.map(convert::entity_id),
                        reason,
                    }));
                }
                GameEvent::PartyRefused { reason } => {
                    out.push(E::PartyRefused(pb::PartyRefused { reason }));
                }
                GameEvent::Revived => out.push(E::Revived(pb::Revived {})),
                GameEvent::ReviveRefused { reason } => {
                    out.push(E::ReviveRefused(pb::ReviveRefused { reason }));
                }
                GameEvent::EntityGone { id } => {
                    bodies = true;
                    changed.remove(&id);
                    out.push(E::EntityGone(convert::entity_id(id)));
                }
                GameEvent::EntityAppeared { id, .. }
                | GameEvent::EntityNamed { id, .. }
                | GameEvent::EntityItem { id, .. }
                | GameEvent::EntityHealth { id, .. }
                | GameEvent::EntitySpeed { id, .. }
                | GameEvent::EntityMoved { id, .. }
                | GameEvent::EntityMoving { id, .. }
                | GameEvent::EntityDied { id } => {
                    bodies = true;
                    if let (Some(entity), false) = (world.entity(id), changed.contains_key(&id)) {
                        changed.insert(id, out.len());
                        out.push(E::EntityChanged(convert::entity(entity)));
                    }
                }
                GameEvent::EnteredWorld { .. }
                | GameEvent::SelfMoved { .. }
                | GameEvent::SelfMoving { .. } => placed = true,
                // What is left is about the character itself, or new to
                // this build: the status shows what came of it, and is told
                // when it differs from the one told last.
                _ => {}
            }
        }
        // A body that came and left within the same step is told only as
        // gone: nothing is known of it any more.
        for (behaviour, action) in &report.sent {
            if let Some(action) = convert::action(action) {
                out.push(E::ActionSent(pb::ActionSent {
                    behaviour: behaviour.clone(),
                    action: Some(action),
                }));
            }
        }

        let names: Vec<&str> = bot
            .behaviour_names()
            .into_iter()
            .filter(|name| *name != TAP)
            .collect();
        let status = convert::status(world, bot.state(), &names, now);
        let quiet = still(status.clone());
        if placed || self.told.as_ref() != Some(&quiet) {
            self.told = Some(quiet);
            out.push(E::StatusChanged(status.clone()));
        }
        let bag = bag || self.first;
        let inventory = bag.then(|| convert::inventory(world));
        if let (Some(inventory), false) = (&inventory, self.first) {
            out.push(E::InventoryChanged(inventory.clone()));
        }
        let due = self
            .entities_at
            .is_none_or(|at| now.saturating_sub(at) >= ENTITIES_EVERY);
        let entities = (bodies || due).then(|| world.entities().map(convert::entity).collect());

        {
            let mut snapshot = self
                .hub
                .0
                .snapshot
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            snapshot.status = status;
            if let Some(inventory) = inventory {
                snapshot.inventory = inventory;
            }
            if let Some(entities) = entities {
                snapshot.entities = entities;
                self.entities_at = Some(now);
            }
        }
        self.first = false;

        for event in out {
            self.seq += 1;
            // Nobody watching is no failure.
            let _ = self.hub.0.events.send(pb::Event {
                seq: self.seq,
                event: Some(event),
            });
        }
        for (reply, result) in self.answers.drain(..) {
            // A caller that stopped waiting is no failure.
            let _ = reply.send(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obot_core::link::LoopbackLink;
    use obot_core::{EntityKind, Gauge, Position, RunState};

    fn at(x: f32, z: f32) -> Position {
        Position { x, y: 0.0, z }
    }

    fn entered() -> Vec<GameEvent> {
        vec![
            GameEvent::Connected,
            GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: "1/2".to_owned(),
                position: at(1.0, 2.0),
            },
            GameEvent::Health(Gauge {
                current: 90,
                max: 100,
            }),
        ]
    }

    fn step(pump: &mut Pump, bot: &mut Bot<LoopbackLink>, events: Vec<GameEvent>, ms: u64) {
        for event in events {
            bot.link_mut().push_event(event);
        }
        let now = Duration::from_millis(ms);
        pump.before_step(bot);
        let report = bot.step(now).unwrap();
        pump.after_step(bot, &report, now);
    }

    fn drain(watch: &mut broadcast::Receiver<pb::Event>) -> Vec<pb::Event> {
        let mut out = Vec::new();
        while let Ok(event) = watch.try_recv() {
            out.push(event);
        }
        out
    }

    #[test]
    fn the_hub_shows_the_bot_after_each_step() {
        let (hub, mut pump) = hub();
        let mut bot = Bot::new(LoopbackLink::new());
        pump.attach(&mut bot);
        let mut watch = hub.subscribe();
        assert!(!hub.status().in_world);

        step(&mut pump, &mut bot, entered(), 0);
        let status = hub.status();
        assert!(status.connected && status.in_world);
        assert_eq!(status.zone, "field");
        assert_eq!(status.state, i32::from(pb::RunState::Stopped));
        assert_eq!(
            status.health,
            Some(pb::Gauge {
                current: 90,
                max: 100
            })
        );
        // The pump's own behaviour is not told.
        assert!(status.behaviours.is_empty());
        // Three things were said of the character: one status tells them.
        let events = drain(&mut watch);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].seq, 1);
        assert_eq!(events[0].event, Some(E::StatusChanged(status)));

        // A step in which nothing happens sends nothing.
        step(&mut pump, &mut bot, vec![], 20);
        assert!(drain(&mut watch).is_empty());
    }

    #[test]
    fn a_body_is_told_once_a_step_and_its_leaving_after() {
        let (hub, mut pump) = hub();
        let mut bot = Bot::new(LoopbackLink::new());
        pump.attach(&mut bot);
        step(&mut pump, &mut bot, entered(), 0);
        let mut watch = hub.subscribe();

        let wolf = EntityId::monster(7);
        let appear = |id| GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Monster,
            position: at(5.0, 5.0),
        };
        let named = GameEvent::EntityNamed {
            id: wolf,
            name: "Wolf".to_owned(),
        };
        step(&mut pump, &mut bot, vec![appear(wolf), named], 20);
        let events = drain(&mut watch);
        assert_eq!(events.len(), 1, "{events:?}");
        let Some(E::EntityChanged(told)) = &events[0].event else {
            panic!("{events:?}");
        };
        assert_eq!(told.name.as_deref(), Some("Wolf"));
        assert_eq!(told.kind, i32::from(pb::EntityKind::Monster));
        assert_eq!(hub.entities().len(), 1);

        // Gone, and another in its place, in one step.
        let gone = GameEvent::EntityGone { id: wolf };
        step(&mut pump, &mut bot, vec![gone, appear(wolf)], 40);
        let kinds: Vec<bool> = drain(&mut watch)
            .iter()
            .map(|e| matches!(e.event, Some(E::EntityGone(_))))
            .collect();
        assert_eq!(kinds, [true, false]);
        assert_eq!(hub.entities()[0].name, None);
    }

    #[test]
    fn asks_are_carried_out_and_answered_after_the_step() {
        let (hub, mut pump) = hub();
        let mut bot = Bot::new(LoopbackLink::new());
        pump.attach(&mut bot);
        step(&mut pump, &mut bot, entered(), 0);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let asker = hub.clone();
        let walk = Action::MoveTo(at(9.0, 9.0));
        let asked = walk.clone();
        let asking = std::thread::spawn(move || {
            runtime.block_on(async {
                asker.ask(Command::Start).await.unwrap();
                let state = asker.status().state;
                asker.ask(Command::Act(asked)).await.unwrap();
                state
            })
        });
        let mut ms = 20;
        while !asking.is_finished() {
            step(&mut pump, &mut bot, vec![], ms);
            ms += 20;
            std::thread::sleep(Duration::from_millis(2));
        }
        // The status the caller read after its answer was the one after.
        assert_eq!(asking.join().unwrap(), i32::from(pb::RunState::Running));
        assert_eq!(bot.state(), RunState::Running);
        assert_eq!(bot.link().actions(), [walk]);
    }

    #[test]
    fn a_caller_is_told_when_the_bot_is_gone() {
        let (hub, pump) = hub();
        drop(pump);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        assert_eq!(
            runtime.block_on(hub.ask(Command::Stop)),
            Err(AskError::Gone)
        );
    }
}
