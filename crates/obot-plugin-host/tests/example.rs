//! The example plugin, built for WebAssembly, run by the host.
//!
//! The test needs the plugin's file, which a plain `cargo test` does not
//! build. Build it and name it:
//!
//! ```text
//! cargo build -p obot-plugin-example --release --target wasm32-unknown-unknown
//! OBOT_EXAMPLE_WASM=target/wasm32-unknown-unknown/release/obot_plugin_example.wasm \
//!     cargo test -p obot-plugin-host --test example
//! ```
//!
//! Without the variable the test says so and passes; CI sets it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use obot_core::{Action, Behaviour, ChatChannel, GameEvent, Lane, Position, World};
use obot_plugin_host::{Limits, WasmPlugin};

#[test]
fn the_example_plugin_answers_a_whisper() {
    let Some(path) = std::env::var_os("OBOT_EXAMPLE_WASM") else {
        eprintln!("OBOT_EXAMPLE_WASM is not set: the example plugin was not run");
        return;
    };
    let wasm = std::fs::read(&path).unwrap();
    let said = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&said);
    let mut plugin = WasmPlugin::load(
        &wasm,
        Limits::default(),
        Box::new(move |_, line| sink.borrow_mut().push(line.to_owned())),
    )
    .unwrap();
    assert_eq!(plugin.name(), "whereami");
    assert_eq!(plugin.lane(), Lane::Instant);
    assert_eq!(plugin.priority(), 5);

    let mut world = World::default();
    world.apply(&GameEvent::Connected);
    world.apply(&GameEvent::EnteredWorld {
        zone: "field".to_owned(),
        frame: "1/2".to_owned(),
        position: Position {
            x: 12.4,
            y: 3.0,
            z: -7.6,
        },
    });
    let now = Duration::from_secs(1);
    assert_eq!(plugin.decide(&world, now), None);
    plugin.on_event(
        &world,
        &GameEvent::Chat {
            channel: ChatChannel::Whisper,
            from: Some("Ann".to_owned()),
            text: "!where".to_owned(),
        },
    );
    assert_eq!(*said.borrow(), ["Ann asks where the character is"]);
    assert_eq!(
        plugin.decide(&world, now),
        Some(Action::Say {
            channel: ChatChannel::Whisper,
            to: Some("Ann".to_owned()),
            text: "in field at 12, -8".to_owned(),
        })
    );
    assert_eq!(plugin.decide(&world, now), None);
    assert_eq!(plugin.stopped(), None);
}
