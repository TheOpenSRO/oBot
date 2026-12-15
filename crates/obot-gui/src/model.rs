//! What the app knows of the bot: the last of everything the API told it.
//! Nothing here draws or talks; the worker feeds it and the view reads it.

use std::collections::{BTreeMap, VecDeque};

use obot_api::pb;
use obot_api::pb::event::Event as E;
use obot_api::words;

/// How many lines of the log are kept.
pub const LOG_LINES: usize = 400;

/// The state of the connection to the bot's API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Link {
    /// Nothing was asked yet.
    #[default]
    Idle,
    /// A connection is being made.
    Connecting,
    /// The bot answers.
    Connected,
    /// The connection could not be made, or ended; the text says why.
    Lost(String),
}

/// News from the worker.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// The connection changed.
    Link(Link),
    /// The bot's status, whole.
    Status(pb::Status),
    /// The bag, whole.
    Inventory(pb::Inventory),
    /// Every body in view, replacing what was known.
    Entities(Vec<pb::Entity>),
    /// One event of the bot's stream.
    Event(pb::Event),
    /// Something to tell the person: a refusal, mostly.
    Note(String),
}

/// A body's id as a key: its number space and its number.
pub type Key = (i32, i64);

fn key(id: &Option<pb::EntityId>) -> Option<Key> {
    id.as_ref().map(|id| (id.space, id.raw))
}

/// The app's knowledge of the bot.
#[derive(Debug, Default)]
pub struct Model {
    /// The connection.
    pub link: Link,
    /// The bot's last status.
    pub status: Option<pb::Status>,
    /// The bag's stacks, by slot.
    pub inventory: Vec<pb::InventorySlot>,
    /// The bodies in view.
    pub entities: BTreeMap<Key, pb::Entity>,
    /// What happened, the newest last.
    pub log: VecDeque<String>,
    last_seq: Option<u64>,
    /// How many events of the stream never arrived.
    pub missed: u64,
}

impl Model {
    /// Takes in one piece of news.
    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Link(link) => {
                match &link {
                    Link::Connecting => self.say("connecting".to_owned()),
                    Link::Connected => {
                        self.say("connected".to_owned());
                        // A new stream counts from wherever the bot is.
                        self.last_seq = None;
                    }
                    Link::Lost(why) => self.say(why.clone()),
                    Link::Idle => {}
                }
                self.link = link;
            }
            Update::Status(status) => self.status = Some(status),
            Update::Inventory(bag) => self.set_bag(bag),
            Update::Entities(all) => {
                self.entities = all
                    .into_iter()
                    .filter_map(|e| Some((key(&e.id)?, e)))
                    .collect();
            }
            Update::Event(event) => self.event(event),
            Update::Note(text) => self.say(text),
        }
    }

    fn set_bag(&mut self, bag: pb::Inventory) {
        self.inventory = bag.slots;
        self.inventory.sort_by_key(|slot| slot.slot);
    }

    fn say(&mut self, line: String) {
        if self.log.len() == LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    fn event(&mut self, event: pb::Event) {
        if let Some(last) = self.last_seq {
            self.missed += event.seq.saturating_sub(last + 1);
        }
        self.last_seq = Some(event.seq);
        match event.event {
            Some(E::StatusChanged(status)) => self.status = Some(status),
            Some(E::InventoryChanged(bag)) => self.set_bag(bag),
            Some(E::EntityChanged(entity)) => {
                if let Some(key) = key(&entity.id) {
                    self.entities.insert(key, entity);
                }
            }
            Some(E::EntityGone(id)) => {
                self.entities.remove(&(id.space, id.raw));
            }
            _ => {
                let line = words::event_words(&event);
                self.say(line);
            }
        }
    }

    /// Where the character stands, when the bot knows.
    pub fn me(&self) -> Option<pb::Position> {
        self.status.as_ref()?.position
    }

    /// Whether the bot is acting by itself.
    pub fn running(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.state == pb::RunState::Running as i32)
    }

    /// The bodies in view with their distance on the ground from the
    /// character, the nearest first; without a known place for the
    /// character, in the order of their ids and at no distance.
    pub fn around(&self) -> Vec<(Option<f32>, &pb::Entity)> {
        let me = self.me();
        let mut out: Vec<(Option<f32>, &pb::Entity)> = self
            .entities
            .values()
            .map(|e| {
                let distance = match (me, e.position) {
                    (Some(me), Some(at)) => Some((me.x - at.x).hypot(me.z - at.z)),
                    _ => None,
                };
                (distance, e)
            })
            .collect();
        out.sort_by(|a, b| a.0.unwrap_or(f32::MAX).total_cmp(&b.0.unwrap_or(f32::MAX)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(space: pb::IdSpace, raw: i64) -> pb::EntityId {
        pb::EntityId {
            space: space as i32,
            raw,
        }
    }

    fn body(raw: i64, x: f32, z: f32) -> pb::Entity {
        pb::Entity {
            id: Some(id(pb::IdSpace::Monster, raw)),
            kind: pb::EntityKind::Monster as i32,
            position: Some(pb::Position { x, y: 0.0, z }),
            alive: true,
            ..pb::Entity::default()
        }
    }

    fn event(seq: u64, event: E) -> Update {
        Update::Event(pb::Event {
            seq,
            event: Some(event),
        })
    }

    fn at(x: f32, z: f32) -> pb::Status {
        pb::Status {
            state: pb::RunState::Running as i32,
            position: Some(pb::Position { x, y: 0.0, z }),
            ..pb::Status::default()
        }
    }

    #[test]
    fn keeps_the_last_of_what_it_is_told() {
        let mut model = Model::default();
        assert!(!model.running());
        model.apply(Update::Link(Link::Connected));
        model.apply(Update::Status(at(0.0, 0.0)));
        model.apply(Update::Entities(vec![
            body(1, 30.0, 40.0),
            body(2, 3.0, 4.0),
        ]));
        assert!(model.running());
        let around = model.around();
        assert_eq!(around[0].0, Some(5.0));
        assert_eq!(around[1].0, Some(50.0));
        // The stream moves one body, takes another away and moves the
        // character.
        model.apply(event(10, E::EntityChanged(body(1, 0.0, 1.0))));
        model.apply(event(11, E::EntityGone(id(pb::IdSpace::Monster, 2))));
        model.apply(event(12, E::StatusChanged(at(0.0, 3.0))));
        let around = model.around();
        assert_eq!(around.len(), 1);
        assert_eq!(around[0].0, Some(2.0));
        assert_eq!(model.missed, 0);
        // None of those is a line of the log; this is.
        model.apply(event(
            13,
            E::Bought(pb::Bought {
                item_id: 4,
                quantity: 7,
            }),
        ));
        assert_eq!(
            model.log.back().map(String::as_str),
            Some("bought 7 of item 4")
        );
    }

    #[test]
    fn sorts_the_bag_and_counts_what_the_stream_lost() {
        let mut model = Model::default();
        let slot = |slot, item_id| pb::InventorySlot {
            slot,
            item_id,
            quantity: 1,
        };
        model.apply(Update::Inventory(pb::Inventory {
            slots: vec![slot(3, 9), slot(1, 8)],
        }));
        assert_eq!(model.inventory[0].slot, 1);
        model.apply(event(5, E::Revived(pb::Revived {})));
        model.apply(event(9, E::Revived(pb::Revived {})));
        assert_eq!(model.missed, 3);
        // A new connection starts the count again.
        model.apply(Update::Link(Link::Connected));
        model.apply(event(2, E::Revived(pb::Revived {})));
        assert_eq!(model.missed, 3);
    }

    #[test]
    fn the_log_keeps_only_its_last_lines() {
        let mut model = Model::default();
        for n in 0..LOG_LINES + 5 {
            model.apply(Update::Note(format!("line {n}")));
        }
        assert_eq!(model.log.len(), LOG_LINES);
        assert_eq!(model.log.front().map(String::as_str), Some("line 5"));
        model.apply(Update::Link(Link::Lost("the bot ended".to_owned())));
        assert_eq!(model.link, Link::Lost("the bot ended".to_owned()));
        assert_eq!(model.log.back().map(String::as_str), Some("the bot ended"));
    }
}
