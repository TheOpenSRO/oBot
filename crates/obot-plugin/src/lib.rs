//! What a plugin for oBot is written against.
//!
//! A plugin is a Rust library compiled to WebAssembly
//! (`wasm32-unknown-unknown`). oBot loads the file and runs it in a sandbox:
//! the plugin has no files, no network and no clock, only what oBot shows
//! it and what it answers. It is a behaviour like oBot's own: it hears what
//! happens, and in each step it may propose one action.
//!
//! ```text
//! use obot_plugin::{pb, Info, Lane, Plugin, Verdict};
//!
//! #[derive(Default)]
//! struct Hello { greeted: bool }
//!
//! impl Plugin for Hello {
//!     fn info(&self) -> Info {
//!         Info { name: "hello", lane: Lane::Instant, priority: 0 }
//!     }
//!     fn decide(&mut self, _tick: &pb::PluginTick) -> Verdict {
//!         if self.greeted {
//!             return Verdict::nothing();
//!         }
//!         self.greeted = true;
//!         Verdict::act(pb::act_request::Action::Say(pb::Say {
//!             channel: pb::ChatChannel::All.into(),
//!             to: None,
//!             text: "hello".to_owned(),
//!         }))
//!     }
//! }
//!
//! obot_plugin::export!(Hello);
//! ```
//!
//! The messages are the API's own (`obot.v1`, here as [`pb`]), so a plugin
//! and a program that speaks the API see the bot the same way. How the
//! calls travel is in `docs/PLUGINS.md`; a plugin's author does not need
//! it, [`export!`] writes that part.
//!
//! The plugin's own logic is plain Rust and can be tested on the machine
//! it is written on, without WebAssembly: make the type, call
//! [`Plugin::on_event`] and [`Plugin::decide`].

use std::sync::{Mutex, MutexGuard, PoisonError};

use prost::Message;

pub use obot_api::pb;
pub use obot_api::words;

/// The version of the calls between oBot and a plugin that this crate
/// writes. oBot loads a plugin only when it knows the plugin's version.
pub const ABI: i32 = 1;

/// Which of the engine's lanes a plugin's actions use. The engine sends
/// one action per lane per step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Things done without interrupting the body: potions, chat, answers.
    Instant,
    /// What the body does: walking, attacking, casting, picking up.
    Body,
}

/// What a plugin says of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    /// A short name: lower-case letters, digits, `-` and `_`.
    pub name: &'static str,
    /// The lane its actions use.
    pub lane: Lane,
    /// Higher is asked first within the lane. oBot's own behaviours have
    /// priorities between 0 and 100; `docs/PLUGINS.md` lists them.
    pub priority: i32,
}

/// What a plugin answers when it is asked what to do.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Verdict {
    /// What to do now.
    pub act: Option<pb::act_request::Action>,
    /// The plugin has work under way and keeps its lane in this step even
    /// without an action, so that the behaviours after it are not asked.
    pub hold: bool,
}

impl Verdict {
    /// Nothing to do.
    pub fn nothing() -> Self {
        Self::default()
    }

    /// Do this.
    pub fn act(action: pb::act_request::Action) -> Self {
        Self {
            act: Some(action),
            hold: false,
        }
    }

    /// Nothing to do now, but the lane is kept.
    pub fn hold() -> Self {
        Self {
            act: None,
            hold: true,
        }
    }
}

/// A plugin.
pub trait Plugin {
    /// What the plugin is. Asked once, when it is loaded.
    fn info(&self) -> Info;

    /// Something happened: a blow landed, a line of chat came, an order was
    /// refused. Called whether or not the bot is running. What only changes
    /// the character, the bag or a body in view is not told here: the next
    /// tick shows it.
    fn on_event(&mut self, _event: &pb::event::Event) {}

    /// What to do now. Called once per step while the bot is running,
    /// unless a behaviour earlier in the lane acted or kept the lane.
    fn decide(&mut self, tick: &pb::PluginTick) -> Verdict;
}

/// Lines waiting to be handed to oBot with the next answer.
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Says a line to the person running the bot. It is handed over with the
/// plugin's next answer.
pub fn log(line: impl Into<String>) {
    LOG.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(line.into());
}

fn take_log() -> Vec<String> {
    std::mem::take(&mut *LOG.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The part of a plugin that [`export!`] writes: the plugin itself and the
/// buffer the calls' messages travel in.
pub struct Runtime<P> {
    plugin: Option<P>,
    buffer: Vec<u8>,
}

impl<P> Default for Runtime<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P> Runtime<P> {
    /// An empty runtime: the plugin is made at the first call.
    pub const fn new() -> Self {
        Self {
            plugin: None,
            buffer: Vec::new(),
        }
    }
}

impl<P: Plugin + Default> Runtime<P> {
    /// The runtime behind a lock, also after a panic.
    pub fn lock(runtime: &Mutex<Self>) -> MutexGuard<'_, Self> {
        runtime.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes room for a message of `len` bytes and says where: oBot writes
    /// the message there before the call that reads it.
    pub fn buffer(&mut self, len: i32) -> i32 {
        self.buffer.clear();
        self.buffer.resize(usize::try_from(len).unwrap_or(0), 0);
        // On WebAssembly an address is 32 bits wide.
        self.buffer.as_mut_ptr() as usize as i32
    }

    /// Leaves an answer in the buffer and says where it is and how long, as
    /// one number: the address in the high half, the length in the low.
    fn packed(&mut self, bytes: Vec<u8>) -> i64 {
        self.buffer = bytes;
        let len = self.buffer.len() as u64;
        let address = self.buffer.as_mut_ptr() as usize as u64;
        ((address << 32) | (len & 0xffff_ffff)) as i64
    }

    fn message(&self, len: i32) -> &[u8] {
        let len = usize::try_from(len).unwrap_or(0).min(self.buffer.len());
        &self.buffer[..len]
    }

    fn plugin(&mut self) -> &mut P {
        self.plugin.get_or_insert_with(P::default)
    }

    /// What the plugin says of itself, as a [`pb::PluginInfo`].
    pub fn info(&mut self) -> i64 {
        let info = self.plugin().info();
        let lane = match info.lane {
            Lane::Instant => pb::PluginLane::Instant,
            Lane::Body => pb::PluginLane::Body,
        };
        let message = pb::PluginInfo {
            name: info.name.to_owned(),
            lane: lane.into(),
            priority: info.priority,
        };
        self.packed(message.encode_to_vec())
    }

    /// Hears the event in the first `len` bytes of the buffer and answers
    /// with a [`pb::PluginReply`].
    pub fn event(&mut self, len: i32) -> i64 {
        match pb::Event::decode(self.message(len)) {
            Ok(pb::Event {
                event: Some(event), ..
            }) => self.plugin().on_event(&event),
            Ok(_) => {}
            Err(why) => log(format!("an event could not be read: {why}")),
        }
        let reply = pb::PluginReply {
            act: None,
            hold: false,
            log: take_log(),
        };
        self.packed(reply.encode_to_vec())
    }

    /// Decides on the tick in the first `len` bytes of the buffer and
    /// answers with a [`pb::PluginReply`].
    pub fn decide(&mut self, len: i32) -> i64 {
        let verdict = match pb::PluginTick::decode(self.message(len)) {
            Ok(tick) => self.plugin().decide(&tick),
            Err(why) => {
                log(format!("a tick could not be read: {why}"));
                Verdict::nothing()
            }
        };
        let reply = pb::PluginReply {
            act: verdict.act.map(|action| pb::ActRequest {
                action: Some(action),
            }),
            hold: verdict.hold,
            log: take_log(),
        };
        self.packed(reply.encode_to_vec())
    }
}

/// Makes a type that is a [`Plugin`] and has a `Default` the plugin of
/// this library: it writes the functions oBot calls.
///
/// The functions are exported under fixed names, which Rust counts as
/// unsafe to declare; a crate that forbids `unsafe_code` has to allow it
/// for this line.
#[macro_export]
macro_rules! export {
    ($plugin:ty) => {
        static OBOT_RUNTIME: ::std::sync::Mutex<$crate::Runtime<$plugin>> =
            ::std::sync::Mutex::new($crate::Runtime::new());

        /// The version of the calls this plugin speaks.
        #[unsafe(no_mangle)]
        pub extern "C" fn obot_abi() -> i32 {
            $crate::ABI
        }

        /// Makes room for a message.
        #[unsafe(no_mangle)]
        pub extern "C" fn obot_buffer(len: i32) -> i32 {
            $crate::Runtime::lock(&OBOT_RUNTIME).buffer(len)
        }

        /// What the plugin is.
        #[unsafe(no_mangle)]
        pub extern "C" fn obot_info() -> i64 {
            $crate::Runtime::lock(&OBOT_RUNTIME).info()
        }

        /// Something happened.
        #[unsafe(no_mangle)]
        pub extern "C" fn obot_event(len: i32) -> i64 {
            $crate::Runtime::lock(&OBOT_RUNTIME).event(len)
        }

        /// What to do now.
        #[unsafe(no_mangle)]
        pub extern "C" fn obot_decide(len: i32) -> i64 {
            $crate::Runtime::lock(&OBOT_RUNTIME).decide(len)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Echo {
        heard: Vec<String>,
    }

    impl Plugin for Echo {
        fn info(&self) -> Info {
            Info {
                name: "echo",
                lane: Lane::Instant,
                priority: 7,
            }
        }

        fn on_event(&mut self, event: &pb::event::Event) {
            if let pb::event::Event::Chat(chat) = event {
                self.heard.push(chat.text.clone());
                log(format!("heard '{}'", chat.text));
            }
        }

        fn decide(&mut self, _tick: &pb::PluginTick) -> Verdict {
            match self.heard.pop() {
                Some(text) => Verdict::act(pb::act_request::Action::Say(pb::Say {
                    channel: pb::ChatChannel::Whisper.into(),
                    to: Some("Ann".to_owned()),
                    text,
                })),
                None => Verdict::hold(),
            }
        }
    }

    /// Puts a message where the runtime reads it, as oBot does.
    fn give(runtime: &mut Runtime<Echo>, bytes: &[u8]) -> i32 {
        let len = i32::try_from(bytes.len()).unwrap();
        runtime.buffer(len);
        runtime.buffer.copy_from_slice(bytes);
        len
    }

    /// The answer the runtime left, as oBot reads it.
    fn answer(runtime: &Runtime<Echo>, packed: i64) -> Vec<u8> {
        let len = (packed as u64 & 0xffff_ffff) as usize;
        assert_eq!(len, runtime.buffer.len());
        runtime.buffer.clone()
    }

    #[test]
    fn carries_the_messages_between_obot_and_the_plugin() {
        let mut runtime: Runtime<Echo> = Runtime::new();
        let packed = runtime.info();
        let info = pb::PluginInfo::decode(answer(&runtime, packed).as_slice()).unwrap();
        assert_eq!(info.name, "echo");
        assert_eq!(info.lane, pb::PluginLane::Instant as i32);
        assert_eq!(info.priority, 7);

        // Nothing heard yet: the lane is kept, nothing is done.
        let tick = pb::PluginTick::default().encode_to_vec();
        let len = give(&mut runtime, &tick);
        let packed = runtime.decide(len);
        let reply = pb::PluginReply::decode(answer(&runtime, packed).as_slice()).unwrap();
        assert!(reply.hold && reply.act.is_none());

        let event = pb::Event {
            seq: 0,
            event: Some(pb::event::Event::Chat(pb::Chat {
                channel: pb::ChatChannel::All.into(),
                sender: Some("Ann".to_owned()),
                text: "hi".to_owned(),
            })),
        }
        .encode_to_vec();
        let len = give(&mut runtime, &event);
        let packed = runtime.event(len);
        let reply = pb::PluginReply::decode(answer(&runtime, packed).as_slice()).unwrap();
        assert_eq!(reply.log, ["heard 'hi'"]);
        assert!(reply.act.is_none());

        let len = give(&mut runtime, &tick);
        let packed = runtime.decide(len);
        let reply = pb::PluginReply::decode(answer(&runtime, packed).as_slice()).unwrap();
        assert!(!reply.hold);
        assert_eq!(words::action_words(&reply.act), "whisper to Ann: hi");

        // What cannot be read is said, and nothing is done.
        let len = give(&mut runtime, &[0xff, 0xff, 0xff]);
        let packed = runtime.decide(len);
        let reply = pb::PluginReply::decode(answer(&runtime, packed).as_slice()).unwrap();
        assert!(reply.act.is_none());
        assert_eq!(reply.log.len(), 1);
    }
}
