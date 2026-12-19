//! What a person away from the game would want to hear of at once: the
//! character died, someone whispered to it, a game master spoke, a unique
//! came into view, the game was lost.
//!
//! An [`Alerter`] hears the events and tells which are alerts. Who shows
//! them, and how (the game's window, the API's event stream, a terminal),
//! is theirs to choose.

use std::collections::BTreeSet;

use crate::link::{ChatChannel, GameEvent};
use crate::world::{EntityId, World};

/// The ranks of a unique: in OpenSRO's server code (`combat.Monster.Rarity`)
/// 3 and 8.
const UNIQUE_RANKS: [u8; 2] = [3, 8];

/// What an alert is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AlertKind {
    /// The character died.
    Died,
    /// Someone whispered to the character.
    Whisper,
    /// A game master spoke.
    GameMaster,
    /// A unique monster came into view.
    Unique,
    /// The game was lost.
    Disconnected,
}

impl AlertKind {
    /// Every kind.
    pub const ALL: [AlertKind; 5] = [
        AlertKind::Died,
        AlertKind::Whisper,
        AlertKind::GameMaster,
        AlertKind::Unique,
        AlertKind::Disconnected,
    ];

    /// Its name, in a profile and over the API.
    pub fn name(self) -> &'static str {
        match self {
            AlertKind::Died => "died",
            AlertKind::Whisper => "whisper",
            AlertKind::GameMaster => "game_master",
            AlertKind::Unique => "unique",
            AlertKind::Disconnected => "disconnected",
        }
    }

    /// The kind of this name.
    pub fn named(name: &str) -> Option<AlertKind> {
        AlertKind::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// Something to tell at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    /// What it is about.
    pub kind: AlertKind,
    /// It in words.
    pub text: String,
}

/// Tells which events are alerts.
#[derive(Debug, Clone)]
pub struct Alerter {
    wanted: BTreeSet<AlertKind>,
    dead: bool,
    /// The uniques in view that were told of: each is told once while it
    /// stays.
    uniques: BTreeSet<EntityId>,
}

impl Default for Alerter {
    fn default() -> Self {
        Alerter::only(AlertKind::ALL)
    }
}

impl Alerter {
    /// One that tells every kind.
    pub fn new() -> Self {
        Alerter::default()
    }

    /// One that tells only these kinds.
    pub fn only(kinds: impl IntoIterator<Item = AlertKind>) -> Self {
        Alerter {
            wanted: kinds.into_iter().collect(),
            dead: false,
            uniques: BTreeSet::new(),
        }
    }

    /// Whether it tells this kind.
    pub fn tells(&self, kind: AlertKind) -> bool {
        self.wanted.contains(&kind)
    }

    /// Hears an event, after the world has taken it; the alert it is, if
    /// any.
    pub fn hear(&mut self, world: &World, event: &GameEvent) -> Option<Alert> {
        let (kind, text) = match event {
            GameEvent::Health(gauge) => {
                let was = self.dead;
                self.dead = gauge.current == 0;
                if !self.dead || was {
                    return None;
                }
                (AlertKind::Died, "the character died".to_owned())
            }
            GameEvent::Chat {
                channel: ChatChannel::Whisper,
                from,
                text,
            } => (
                AlertKind::Whisper,
                format!("{} whispers: {text}", from.as_deref().unwrap_or("someone")),
            ),
            GameEvent::Chat {
                channel: ChatChannel::GameMaster,
                from,
                text,
            } => (
                AlertKind::GameMaster,
                match from {
                    Some(name) => format!("the game master {name} says: {text}"),
                    None => format!("a game master says: {text}"),
                },
            ),
            GameEvent::EntityRank {
                id, rank, level, ..
            } if UNIQUE_RANKS.contains(rank) => {
                if !self.uniques.insert(*id) {
                    return None;
                }
                let level = if *level > 0 {
                    format!(" (level {level})")
                } else {
                    String::new()
                };
                let text = match world.entity(*id).and_then(|e| e.name.as_deref()) {
                    Some(name) => format!("a unique, {name}{level}, is in view"),
                    None => format!("a unique{level} is in view"),
                };
                (AlertKind::Unique, text)
            }
            GameEvent::EntityGone { id } => {
                self.uniques.remove(id);
                return None;
            }
            GameEvent::EnteredWorld { .. } => {
                self.uniques.clear();
                return None;
            }
            GameEvent::Disconnected => (
                AlertKind::Disconnected,
                "the game was lost: disconnected".to_owned(),
            ),
            _ => return None,
        };
        self.tells(kind).then_some(Alert { kind, text })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Gauge;

    fn hear_all(alerter: &mut Alerter, events: &[GameEvent]) -> Vec<Alert> {
        let mut world = World::new();
        events
            .iter()
            .filter_map(|event| {
                world.apply(event);
                alerter.hear(&world, event)
            })
            .collect()
    }

    fn texts(alerts: &[Alert]) -> Vec<&str> {
        alerts.iter().map(|a| a.text.as_str()).collect()
    }

    #[test]
    fn tells_a_death_once_and_again_after_a_revive() {
        let health = |current| GameEvent::Health(Gauge { current, max: 100 });
        let alerts = hear_all(
            &mut Alerter::new(),
            &[health(50), health(0), health(0), health(100), health(0)],
        );
        assert_eq!(texts(&alerts), ["the character died"; 2]);
        assert!(alerts.iter().all(|a| a.kind == AlertKind::Died));
    }

    #[test]
    fn tells_whispers_and_game_masters_but_not_the_rest_of_the_chat() {
        let chat = |channel, from: Option<&str>, text: &str| GameEvent::Chat {
            channel,
            from: from.map(str::to_owned),
            text: text.to_owned(),
        };
        let alerts = hear_all(
            &mut Alerter::new(),
            &[
                chat(ChatChannel::All, Some("Ann"), "hi all"),
                chat(ChatChannel::Whisper, Some("Ann"), "are you there?"),
                chat(ChatChannel::GameMaster, Some("[GM]Lee"), "hello"),
                chat(ChatChannel::Party, Some("Bo"), "go"),
            ],
        );
        assert_eq!(
            texts(&alerts),
            [
                "Ann whispers: are you there?",
                "the game master [GM]Lee says: hello"
            ]
        );
    }

    #[test]
    fn tells_a_unique_once_while_it_stays() {
        let id = EntityId::monster(7);
        let rank = |rank| GameEvent::EntityRank {
            id,
            rank,
            party: false,
            level: 40,
        };
        let alerts = hear_all(
            &mut Alerter::new(),
            &[
                // A champion is no unique.
                GameEvent::EntityRank {
                    id: EntityId::monster(6),
                    rank: 1,
                    party: false,
                    level: 20,
                },
                rank(3),
                rank(3),
                GameEvent::EntityGone { id },
                rank(8),
            ],
        );
        assert_eq!(texts(&alerts), ["a unique (level 40) is in view"; 2]);
    }

    #[test]
    fn tells_only_the_kinds_wanted() {
        let alerts = hear_all(
            &mut Alerter::only([AlertKind::Died]),
            &[
                GameEvent::Disconnected,
                GameEvent::Health(Gauge {
                    current: 0,
                    max: 100,
                }),
            ],
        );
        assert_eq!(texts(&alerts), ["the character died"]);
        assert_eq!(AlertKind::named("game_master"), Some(AlertKind::GameMaster));
        assert_eq!(AlertKind::named("nothing"), None);
        assert!(AlertKind::ALL
            .iter()
            .all(|k| AlertKind::named(k.name()) == Some(*k)));
    }
}
