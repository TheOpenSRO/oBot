//! An example plugin for oBot: it tells whoever whispers `!where` to the
//! character where the character is.
//!
//! Build it with
//!
//! ```text
//! cargo build -p obot-plugin-example --release --target wasm32-unknown-unknown
//! ```
//!
//! and name the file that makes,
//! `target/wasm32-unknown-unknown/release/obot_plugin_example.wasm`, in a
//! profile:
//!
//! ```toml
//! [[plugin]]
//! wasm = "obot_plugin_example.wasm"
//! ```

use std::collections::VecDeque;

use obot_plugin::{pb, Info, Lane, Plugin, Verdict};

/// What is whispered to ask.
const QUESTION: &str = "!where";

/// How many askers wait for their answer at most. Those who ask beyond
/// that are not answered.
const WAITING: usize = 8;

/// The plugin: who asked and was not answered yet.
#[derive(Debug, Default)]
pub struct WhereAmI {
    asked: VecDeque<String>,
}

impl Plugin for WhereAmI {
    fn info(&self) -> Info {
        Info {
            name: "whereami",
            lane: Lane::Instant,
            priority: 5,
        }
    }

    fn on_event(&mut self, event: &pb::event::Event) {
        let pb::event::Event::Chat(chat) = event else {
            return;
        };
        let whispered = chat.channel == pb::ChatChannel::Whisper as i32;
        let Some(from) = chat.sender.as_ref().filter(|_| whispered) else {
            return;
        };
        if chat.text.trim() != QUESTION {
            return;
        }
        if self.asked.len() < WAITING && !self.asked.contains(from) {
            obot_plugin::log(format!("{from} asks where the character is"));
            self.asked.push_back(from.clone());
        }
    }

    fn decide(&mut self, tick: &pb::PluginTick) -> Verdict {
        let Some(to) = self.asked.pop_front() else {
            return Verdict::nothing();
        };
        let status = tick.status.clone().unwrap_or_default();
        let text = match status.position {
            Some(at) if status.in_world => {
                format!("in {} at {:.0}, {:.0}", status.zone, at.x, at.z)
            }
            _ => "not in the world".to_owned(),
        };
        Verdict::act(pb::act_request::Action::Say(pb::Say {
            channel: pb::ChatChannel::Whisper.into(),
            to: Some(to),
            text,
        }))
    }
}

obot_plugin::export!(WhereAmI);

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(channel: pb::ChatChannel, from: Option<&str>, text: &str) -> pb::event::Event {
        pb::event::Event::Chat(pb::Chat {
            channel: channel.into(),
            sender: from.map(str::to_owned),
            text: text.to_owned(),
        })
    }

    fn tick() -> pb::PluginTick {
        pb::PluginTick {
            now_ms: 0,
            status: Some(pb::Status {
                in_world: true,
                zone: "field".to_owned(),
                position: Some(pb::Position {
                    x: 12.4,
                    y: 3.0,
                    z: -7.6,
                }),
                ..pb::Status::default()
            }),
            entities: Vec::new(),
            inventory: None,
        }
    }

    #[test]
    fn answers_who_whispers_the_question_once() {
        let mut plugin = WhereAmI::default();
        assert_eq!(plugin.decide(&tick()), Verdict::nothing());
        // Only a whisper, only the question, and one answer per asker.
        plugin.on_event(&chat(pb::ChatChannel::All, Some("Ann"), "!where"));
        plugin.on_event(&chat(pb::ChatChannel::Whisper, Some("Ann"), "where?"));
        plugin.on_event(&chat(pb::ChatChannel::Whisper, None, "!where"));
        assert_eq!(plugin.decide(&tick()), Verdict::nothing());
        plugin.on_event(&chat(pb::ChatChannel::Whisper, Some("Ann"), " !where "));
        plugin.on_event(&chat(pb::ChatChannel::Whisper, Some("Ann"), "!where"));
        plugin.on_event(&chat(pb::ChatChannel::Whisper, Some("Bo"), "!where"));
        let say = |to: &str, text: &str| {
            Verdict::act(pb::act_request::Action::Say(pb::Say {
                channel: pb::ChatChannel::Whisper.into(),
                to: Some(to.to_owned()),
                text: text.to_owned(),
            }))
        };
        assert_eq!(plugin.decide(&tick()), say("Ann", "in field at 12, -8"));
        assert_eq!(
            plugin.decide(&pb::PluginTick::default()),
            say("Bo", "not in the world")
        );
        assert_eq!(plugin.decide(&tick()), Verdict::nothing());
    }
}
