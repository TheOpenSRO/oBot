//! Runs a plugin compiled to WebAssembly as one of the bot's behaviours.
//!
//! A plugin is a WebAssembly module (not a component) that imports nothing
//! and exports its memory and five functions; `docs/PLUGINS.md` has the
//! calls, and the `obot-plugin` crate writes them for a plugin in Rust.
//! What travels in them are messages of the API's schema, `obot.v1`.
//!
//! The sandbox is the interpreter's: the plugin can touch its own memory
//! and nothing else, since nothing is given to it. Two limits are oBot's
//! own, in [`Limits`]: how much memory it may have, and how long one call
//! may run, counted in the interpreter's fuel so that it is the same on
//! every machine. A plugin that breaks a limit, traps or answers with
//! something that cannot be read is stopped for good: it is not asked
//! again, and the bot goes on without it.
//!
//! This crate reads no file and keeps no time: the plugin's bytes and the
//! time are passed in.

use std::time::Duration;

use obot_api::{convert, pb};
use obot_core::{Action, Behaviour, GameEvent, Lane, RunState, World};
use prost::Message;
use wasmi::{
    Config, Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TrapCode,
    TypedFunc,
};

/// The version of the calls this host speaks.
pub const ABI: i32 = 1;

/// The longest answer read from a plugin, in bytes. oBot's own choice.
const MAX_REPLY: usize = 1 << 20;

/// The longest name a plugin may have.
const MAX_NAME: usize = 32;

/// How many lines a plugin may say in one answer, and how long a line may
/// be, in characters. What is beyond is dropped. oBot's own choices.
const MAX_LINES: usize = 20;
const MAX_LINE: usize = 300;

/// What a plugin may use. Both are oBot's own choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The interpreter's fuel for one call: about one unit for each
    /// instruction the plugin runs.
    pub fuel: u64,
    /// The most memory the plugin may have, in bytes.
    pub memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 20_000_000,
            memory: 64 << 20,
        }
    }
}

/// Whether a name is one a behaviour of a plugin may have: lower-case
/// letters, digits, `-` and `_`, at most 32 of them.
pub fn name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Where what a plugin says goes: it is called with the behaviour's name
/// and a line.
pub type Sink = Box<dyn FnMut(&str, &str)>;

struct Host {
    limits: StoreLimits,
}

/// Which of the plugin's functions is called with a message.
#[derive(Clone, Copy)]
enum Call {
    Event,
    Decide,
}

/// A plugin, loaded: a behaviour.
pub struct WasmPlugin {
    name: String,
    lane: Lane,
    priority: i32,
    store: Store<Host>,
    memory: Memory,
    buffer: TypedFunc<i32, i32>,
    event: TypedFunc<i32, i64>,
    decide: TypedFunc<i32, i64>,
    fuel: u64,
    hold: bool,
    stopped: Option<String>,
    sink: Sink,
}

/// Why a call into the plugin failed, in words.
fn failure(error: &wasmi::Error) -> String {
    match error.as_trap_code() {
        Some(TrapCode::OutOfFuel) => "it ran too long".to_owned(),
        Some(code) => format!("it failed: {code}"),
        None => format!("it failed: {error}"),
    }
}

/// An address or a length as the plugin gave it: 32 bits without a sign.
fn unsigned(value: i32) -> usize {
    u32::from_ne_bytes(value.to_ne_bytes()) as usize
}

impl WasmPlugin {
    /// Loads a plugin from the bytes of its file and asks it what it is.
    /// `sink` is given the behaviour's name with every line the plugin
    /// says, and with the reason when it is stopped.
    pub fn load(wasm: &[u8], limits: Limits, sink: Sink) -> Result<Self, String> {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, wasm)
            .map_err(|e| format!("it is not a WebAssembly module oBot can run: {e}"))?;
        let host = Host {
            limits: StoreLimitsBuilder::new()
                .memory_size(limits.memory)
                .memories(1)
                .instances(1)
                .build(),
        };
        let mut store = Store::new(&engine, host);
        store.limiter(|host| &mut host.limits);
        store
            .set_fuel(limits.fuel)
            .map_err(|e| format!("the interpreter refused its fuel: {e}"))?;
        // Nothing is defined for the plugin to import: a module that asks
        // for anything is refused here.
        let linker = Linker::<Host>::new(&engine);
        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| format!("it could not be started: {e}"))?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or("it does not export its memory")?;
        let missing = |name: &str| format!("it does not export {name} as oBot calls it");
        let abi: TypedFunc<(), i32> = instance
            .get_typed_func(&store, "obot_abi")
            .map_err(|_| missing("obot_abi"))?;
        let info: TypedFunc<(), i64> = instance
            .get_typed_func(&store, "obot_info")
            .map_err(|_| missing("obot_info"))?;
        let buffer = instance
            .get_typed_func(&store, "obot_buffer")
            .map_err(|_| missing("obot_buffer"))?;
        let event = instance
            .get_typed_func(&store, "obot_event")
            .map_err(|_| missing("obot_event"))?;
        let decide = instance
            .get_typed_func(&store, "obot_decide")
            .map_err(|_| missing("obot_decide"))?;

        let version = abi.call(&mut store, ()).map_err(|e| failure(&e))?;
        if version != ABI {
            return Err(format!(
                "it speaks version {version} of the plugin calls, and this oBot speaks version {ABI}"
            ));
        }
        let packed = info.call(&mut store, ()).map_err(|e| failure(&e))?;
        let mut plugin = Self {
            name: String::new(),
            lane: Lane::Instant,
            priority: 0,
            store,
            memory,
            buffer,
            event,
            decide,
            fuel: limits.fuel,
            hold: false,
            stopped: None,
            sink,
        };
        let bytes = plugin.read(packed)?;
        let info = pb::PluginInfo::decode(bytes.as_slice())
            .map_err(|e| format!("what it says of itself could not be read: {e}"))?;
        if !name_is_valid(&info.name) {
            return Err("its name is not one to thirty-two of a-z, 0-9, '-' and '_'".to_owned());
        }
        plugin.lane = match pb::PluginLane::try_from(info.lane) {
            Ok(pb::PluginLane::Instant) => Lane::Instant,
            Ok(pb::PluginLane::Body) => Lane::Body,
            _ => return Err("it does not say which lane its actions use".to_owned()),
        };
        plugin.name = info.name;
        plugin.priority = info.priority;
        Ok(plugin)
    }

    /// Gives the behaviour another name than the plugin's own.
    pub fn named(mut self, name: &str) -> Result<Self, String> {
        if !name_is_valid(name) {
            return Err(format!(
                "'{name}' is not a name for a plugin: one to thirty-two of a-z, 0-9, '-' and '_'"
            ));
        }
        name.clone_into(&mut self.name);
        Ok(self)
    }

    /// Gives the behaviour another priority than the plugin's own.
    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// Why the plugin was stopped, when it was.
    pub fn stopped(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    /// The bytes of an answer: where they are and how many, as the plugin
    /// packed the two into one number.
    fn read(&self, packed: i64) -> Result<Vec<u8>, String> {
        let packed = u64::from_ne_bytes(packed.to_ne_bytes());
        let at = (packed >> 32) as usize;
        let len = (packed & 0xffff_ffff) as usize;
        if len > MAX_REPLY {
            return Err(format!("its answer is {len} bytes long"));
        }
        let mut bytes = vec![0; len];
        self.memory
            .read(&self.store, at, &mut bytes)
            .map_err(|_| "its answer lies outside its memory".to_owned())?;
        Ok(bytes)
    }

    /// Hands the plugin a message and reads its answer.
    fn call(&mut self, call: Call, message: &[u8]) -> Result<pb::PluginReply, String> {
        self.store
            .set_fuel(self.fuel)
            .map_err(|e| format!("the interpreter refused its fuel: {e}"))?;
        let len =
            i32::try_from(message.len()).map_err(|_| "a message for it is too long".to_owned())?;
        let at = self
            .buffer
            .call(&mut self.store, len)
            .map_err(|e| failure(&e))?;
        self.memory
            .write(&mut self.store, unsigned(at), message)
            .map_err(|_| "it gave no room for a message".to_owned())?;
        let function = match call {
            Call::Event => self.event,
            Call::Decide => self.decide,
        };
        let packed = function
            .call(&mut self.store, len)
            .map_err(|e| failure(&e))?;
        let bytes = self.read(packed)?;
        pb::PluginReply::decode(bytes.as_slice())
            .map_err(|e| format!("its answer could not be read: {e}"))
    }

    /// Passes on what the plugin said, a line at a time and within bounds.
    fn say(&mut self, lines: &[String]) {
        for line in lines.iter().take(MAX_LINES) {
            let line: String = line
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_LINE)
                .collect();
            (self.sink)(&self.name, &line);
        }
    }

    fn stop(&mut self, why: String) {
        (self.sink)(&self.name, &format!("stopped: {why}"));
        self.hold = false;
        self.stopped = Some(why);
    }
}

impl Behaviour for WasmPlugin {
    fn name(&self) -> &str {
        &self.name
    }

    fn lane(&self) -> Lane {
        self.lane
    }

    fn priority(&self) -> i32 {
        self.priority
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        if self.stopped.is_some() {
            return;
        }
        let Some(event) = convert::event(event.clone()) else {
            return;
        };
        let message = pb::Event {
            seq: 0,
            event: Some(event),
        }
        .encode_to_vec();
        match self.call(Call::Event, &message) {
            Ok(reply) => self.say(&reply.log),
            Err(why) => self.stop(why),
        }
    }

    fn holds_lane(&self) -> bool {
        self.hold
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        if self.stopped.is_some() {
            return None;
        }
        let tick = pb::PluginTick {
            now_ms: u64::try_from(now.as_millis()).unwrap_or(u64::MAX),
            // A behaviour is asked only while the bot runs.
            status: Some(convert::status(world, RunState::Running, &[], now)),
            entities: world.entities().map(convert::entity).collect(),
            inventory: Some(convert::inventory(world)),
        };
        let reply = match self.call(Call::Decide, &tick.encode_to_vec()) {
            Ok(reply) => reply,
            Err(why) => {
                self.stop(why);
                return None;
            }
        };
        self.say(&reply.log);
        self.hold = reply.hold;
        let request = reply.act?;
        match convert::action_from(&request) {
            Ok(action) => Some(action),
            Err(why) => {
                (self.sink)(&self.name, &format!("its action was not understood: {why}"));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use obot_core::{ChatChannel, Position};

    /// Where the test plugins keep what they answer with, and where they
    /// have oBot write its messages.
    const INFO_AT: usize = 1024;
    const QUIET_AT: usize = 2048;
    const HEARD_AT: usize = 3072;
    const BUFFER_AT: usize = 8192;

    fn pack(at: usize, len: usize) -> i64 {
        ((at as i64) << 32) | len as i64
    }

    fn escaped(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("\\{b:02x}")).collect()
    }

    fn info(name: &str, lane: pb::PluginLane, priority: i32) -> Vec<u8> {
        pb::PluginInfo {
            name: name.to_owned(),
            lane: lane.into(),
            priority,
        }
        .encode_to_vec()
    }

    /// A plugin in WebAssembly text. It answers a tick with `quiet`, and
    /// with `heard` once after each event it was told; `decide` replaces
    /// the body of that function.
    fn plugin_text(info: &[u8], quiet: &[u8], heard: &[u8], decide: Option<&str>) -> String {
        let usual = format!(
            "(if (result i64) (global.get $heard)
               (then (global.set $heard (i32.const 0)) (i64.const {}))
               (else (i64.const {})))",
            pack(HEARD_AT, heard.len()),
            pack(QUIET_AT, quiet.len()),
        );
        format!(
            r#"(module
              (memory (export "memory") 1)
              (global $heard (mut i32) (i32.const 0))
              (data (i32.const {INFO_AT}) "{}")
              (data (i32.const {QUIET_AT}) "{}")
              (data (i32.const {HEARD_AT}) "{}")
              (func (export "obot_abi") (result i32) (i32.const 1))
              (func (export "obot_buffer") (param i32) (result i32) (i32.const {BUFFER_AT}))
              (func (export "obot_info") (result i64) (i64.const {}))
              (func (export "obot_event") (param i32) (result i64)
                (global.set $heard (i32.const 1)) (i64.const 0))
              (func (export "obot_decide") (param $len i32) (result i64) {}))"#,
            escaped(info),
            escaped(quiet),
            escaped(heard),
            pack(INFO_AT, info.len()),
            decide.unwrap_or(&usual),
        )
    }

    type Said = Rc<RefCell<Vec<String>>>;

    fn load(text: &str) -> (Result<WasmPlugin, String>, Said) {
        let said: Said = Rc::default();
        let sink = Rc::clone(&said);
        let wasm = wat::parse_str(text).unwrap();
        let plugin = WasmPlugin::load(
            &wasm,
            Limits::default(),
            Box::new(move |_, line| sink.borrow_mut().push(line.to_owned())),
        );
        (plugin, said)
    }

    fn refused(text: &str) -> String {
        match load(text).0 {
            Ok(_) => panic!("the plugin was loaded"),
            Err(why) => why,
        }
    }

    fn whisper() -> GameEvent {
        GameEvent::Chat {
            channel: ChatChannel::Whisper,
            from: Some("Ann".to_owned()),
            text: "hi".to_owned(),
        }
    }

    fn world() -> World {
        let mut world = World::default();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: "1/2".to_owned(),
            position: Position {
                x: 1.0,
                y: 0.0,
                z: 2.0,
            },
        });
        world
    }

    #[test]
    fn a_plugin_is_a_behaviour() {
        let quiet = pb::PluginReply {
            act: None,
            hold: true,
            log: vec![
                "waiting".to_owned(),
                "a\u{7}b".to_owned(),
                "x".repeat(MAX_LINE + 50),
            ],
        }
        .encode_to_vec();
        let heard = pb::PluginReply {
            act: convert::action(&Action::Say {
                channel: ChatChannel::Whisper,
                to: Some("Ann".to_owned()),
                text: "hello".to_owned(),
            }),
            hold: false,
            log: Vec::new(),
        }
        .encode_to_vec();
        let text = plugin_text(
            &info("greeter", pb::PluginLane::Body, 12),
            &quiet,
            &heard,
            None,
        );
        let (plugin, said) = load(&text);
        let mut plugin = plugin.unwrap();
        assert_eq!(plugin.name(), "greeter");
        assert_eq!(plugin.lane(), Lane::Body);
        assert_eq!(plugin.priority(), 12);

        let world = world();
        let now = Duration::from_millis(1500);
        assert_eq!(plugin.decide(&world, now), None);
        assert!(plugin.holds_lane());
        // What it said came through, without the bell and cut to length.
        assert_eq!(said.borrow()[..2], ["waiting", "ab"]);
        assert_eq!(said.borrow()[2].len(), MAX_LINE);
        // The tick it was shown is the bot's state in the API's messages.
        let tick = pb::PluginTick {
            now_ms: 1500,
            status: Some(convert::status(&world, RunState::Running, &[], now)),
            entities: Vec::new(),
            inventory: Some(convert::inventory(&world)),
        };
        let mut shown = vec![0; tick.encoded_len()];
        plugin
            .memory
            .read(&plugin.store, BUFFER_AT, &mut shown)
            .unwrap();
        assert_eq!(pb::PluginTick::decode(shown.as_slice()).unwrap(), tick);
        assert_eq!(tick.status.unwrap().zone, "field");

        // What only changes the world is not told as an event.
        plugin.on_event(&world, &GameEvent::Connected);
        assert_eq!(plugin.decide(&world, now), None);
        plugin.on_event(&world, &whisper());
        assert_eq!(
            plugin.decide(&world, now),
            Some(Action::Say {
                channel: ChatChannel::Whisper,
                to: Some("Ann".to_owned()),
                text: "hello".to_owned(),
            })
        );
        assert!(!plugin.holds_lane());
        assert_eq!(plugin.stopped(), None);

        let plugin = plugin.named("other").unwrap().with_priority(-3);
        assert_eq!((plugin.name(), plugin.priority()), ("other", -3));
        assert!(plugin.named("Not A Name").is_err());
    }

    #[test]
    fn a_plugin_that_misbehaves_is_stopped() {
        let me = info("bad", pb::PluginLane::Instant, 0);
        let hold = pb::PluginReply {
            act: None,
            hold: true,
            log: Vec::new(),
        }
        .encode_to_vec();
        let world = world();
        let now = Duration::from_millis(5);
        for (decide, why) in [
            // It never comes back.
            ("(loop $again (br $again)) (i64.const 0)", "it ran too long"),
            // It fails.
            ("(unreachable)", "it failed"),
            // Its answer is the tick it was shown, which is no answer.
            (
                "(i64.or (i64.const 0x200000000000) (i64.extend_i32_u (local.get $len)))",
                "its answer could not be read",
            ),
            // Its answer is not in its memory.
            (
                "(i64.const 0x1000000000010)",
                "its answer lies outside its memory",
            ),
            // Its answer is longer than any is read.
            ("(i64.const 0x7fffffff)", "its answer is"),
        ] {
            // It holds its lane first, so that stopping is seen to let go.
            let text = format!(
                "(if (result i64) (global.get $heard) (then {decide}) (else (i64.const {})))",
                pack(QUIET_AT, hold.len())
            );
            let (plugin, said) = load(&plugin_text(&me, &hold, &[], Some(&text)));
            let mut plugin = plugin.unwrap();
            assert_eq!(plugin.decide(&world, now), None);
            assert!(plugin.holds_lane());
            plugin.on_event(&world, &whisper());
            assert_eq!(plugin.decide(&world, now), None, "{decide}");
            let stopped = plugin.stopped().unwrap().to_owned();
            assert!(stopped.starts_with(why), "{decide}: {stopped}");
            assert!(!plugin.holds_lane());
            assert_eq!(*said.borrow(), [format!("stopped: {stopped}")]);
            // It is not asked again.
            plugin.on_event(&world, &whisper());
            assert_eq!(plugin.decide(&world, now), None);
            assert_eq!(said.borrow().len(), 1);
        }
    }

    #[test]
    fn an_action_that_cannot_be_read_is_said_and_dropped() {
        // An action that names nothing.
        let empty = pb::PluginReply {
            act: Some(pb::ActRequest { action: None }),
            hold: false,
            log: Vec::new(),
        }
        .encode_to_vec();
        let text = plugin_text(
            &info("vague", pb::PluginLane::Instant, 0),
            &empty,
            &[],
            None,
        );
        let (plugin, said) = load(&text);
        let mut plugin = plugin.unwrap();
        assert_eq!(plugin.decide(&world(), Duration::ZERO), None);
        assert_eq!(plugin.stopped(), None);
        assert_eq!(said.borrow().len(), 1);
        assert!(said.borrow()[0].starts_with("its action was not understood"));
    }

    #[test]
    fn refuses_what_is_not_a_plugin() {
        let me = info("p", pb::PluginLane::Instant, 0);
        let good = plugin_text(&me, &[], &[], None);
        assert!(load(&good).0.is_ok());

        let not_wasm = WasmPlugin::load(b"not a module", Limits::default(), Box::new(|_, _| {}));
        assert!(not_wasm.is_err());
        // Another version of the calls.
        let other = good.replace(
            r#"(func (export "obot_abi") (result i32) (i32.const 1))"#,
            r#"(func (export "obot_abi") (result i32) (i32.const 2))"#,
        );
        assert!(refused(&other).contains("version 2"));
        // A function is missing, or is not as oBot calls it.
        let missing = good.replace("obot_event", "other_event");
        assert!(refused(&missing).contains("obot_event"));
        let mistyped = good.replace(
            r#"(func (export "obot_buffer") (param i32) (result i32)"#,
            r#"(func (export "obot_buffer") (param i64) (result i32)"#,
        );
        assert!(refused(&mistyped).contains("obot_buffer"));
        // It asks its host for something.
        let importing = good.replace("(module", r#"(module (import "env" "now" (func))"#);
        assert!(refused(&importing).contains("could not be started"));
        // It wants more memory than a plugin gets.
        let greedy = good.replace(
            r#"(memory (export "memory") 1)"#,
            r#"(memory (export "memory") 2000)"#,
        );
        assert!(refused(&greedy).contains("could not be started"));
        let hidden = good.replace(r#"(memory (export "memory") 1)"#, "(memory 1)");
        assert!(refused(&hidden).contains("memory"));
        // It does not say what it is.
        for bad in [
            info("Not A Name", pb::PluginLane::Instant, 0),
            info("", pb::PluginLane::Instant, 0),
            info("p", pb::PluginLane::Unspecified, 0),
        ] {
            assert!(load(&plugin_text(&bad, &[], &[], None)).0.is_err());
        }
        assert!(name_is_valid("a-b_9"));
        assert!(!name_is_valid(&"a".repeat(MAX_NAME + 1)));
    }
}
