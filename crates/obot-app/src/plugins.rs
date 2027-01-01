//! Loading the plugins a profile names.
//!
//! The plugins loaded here are the files compiled to WebAssembly, run in a
//! sandbox by [`obot_plugin_host`]. What such a plugin says, and why it was
//! stopped when it was, goes a line at a time to whoever hosts the bot
//! ([`Host::heard`]): a program writes it to its standard error as
//! `plugin NAME: ...`, a game shows it in its window.
//!
//! A plugin that is a program of its own is not loaded: the program that
//! serves the bot's API starts it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use obot_core::Behaviour;
use obot_plugin_host::{Limits, WasmPlugin};

use crate::profile::Profile;

/// The largest plugin file that is read, in bytes. oBot's own choice.
pub const MAX_FILE: u64 = 16 << 20;

/// The name the API's own behaviour has in a served bot. No plugin may
/// take it.
const API: &str = "api";

/// Takes what a plugin says: its name and the line.
pub type Heard = dyn Fn(&str, &str) + Send + Sync;

/// What the host of a bot gives its plugins.
#[derive(Clone)]
pub struct Host {
    /// The folder a plugin's path starts from when it is not a whole one.
    /// Without it, the folder the program was started in.
    pub folder: Option<PathBuf>,
    /// Who hears them.
    pub heard: Arc<Heard>,
}

impl Default for Host {
    /// The host that is a program: its own folder, its standard error.
    fn default() -> Host {
        Host {
            folder: None,
            heard: Arc::new(|name, line| eprintln!("plugin {name}: {line}")),
        }
    }
}

/// Loads the plugins of a profile, in its order. `others` are the
/// behaviours the bot has besides: a plugin may not have the name of one
/// of them, or of another plugin, since the name is how a behaviour is
/// told from the others. A plugin that cannot be loaded is an error: a
/// bot that runs without a part its profile names is not the bot that was
/// asked for.
pub fn load(
    profile: &Profile,
    others: &[Box<dyn Behaviour>],
    host: &Host,
    notes: &mut Vec<String>,
) -> Result<Vec<Box<dyn Behaviour>>, String> {
    let mut taken: Vec<String> = others.iter().map(|b| b.name().to_owned()).collect();
    taken.push(API.to_owned());
    let mut out: Vec<Box<dyn Behaviour>> = Vec::new();
    for wanted in &profile.plugins {
        let Some(path) = &wanted.wasm else {
            continue;
        };
        let trouble = |why: String| format!("the plugin {path}: {why}");
        let file = match &host.folder {
            Some(folder) => folder.join(path),
            None => Path::new(path).to_path_buf(),
        };
        let size = fs::metadata(&file)
            .map_err(|e| trouble(e.to_string()))?
            .len();
        if size > MAX_FILE {
            return Err(trouble(format!(
                "the file is {size} bytes long, and a plugin is {MAX_FILE} at most"
            )));
        }
        let bytes = fs::read(&file).map_err(|e| trouble(e.to_string()))?;
        let heard = Arc::clone(&host.heard);
        let mut plugin = WasmPlugin::load(
            &bytes,
            Limits::default(),
            Box::new(move |name, line| heard(name, line)),
        )
        .map_err(&trouble)?;
        if let Some(name) = &wanted.name {
            plugin = plugin.named(name).map_err(&trouble)?;
        }
        if let Some(priority) = wanted.priority {
            plugin = plugin.with_priority(priority);
        }
        if taken.iter().any(|name| name == plugin.name()) {
            return Err(trouble(format!(
                "the bot already has a behaviour named '{}'; give this one another with name = \"...\"",
                plugin.name()
            )));
        }
        taken.push(plugin.name().to_owned());
        notes.push(format!(
            "plugin '{}' is loaded from {path}: {} lane, priority {}",
            plugin.name(),
            match plugin.lane() {
                obot_core::Lane::Body => "body",
                obot_core::Lane::Instant => "instant",
            },
            plugin.priority()
        ));
        out.push(Box::new(plugin));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(plugins: &str) -> Profile {
        Profile::parse(&format!(
            "[server]\nuser = \"u\"\ncharacter = \"c\"\n{plugins}"
        ))
        .unwrap()
    }

    #[test]
    fn a_plugin_that_cannot_be_loaded_is_an_error() {
        let mut notes = Vec::new();
        assert!(load(&profile(""), &[], &Host::default(), &mut notes)
            .unwrap()
            .is_empty());
        let missing = profile("[[plugin]]\nwasm = \"/nonexistent/obot/none.wasm\"\n");
        let Err(why) = load(&missing, &[], &Host::default(), &mut notes) else {
            panic!("a missing file was loaded");
        };
        assert!(
            why.starts_with("the plugin /nonexistent/obot/none.wasm: "),
            "{why}"
        );
        // A file that is no plugin: this source file.
        let not_one = profile(&format!(
            "[[plugin]]\nwasm = \"{}/src/plugins.rs\"\n",
            env!("CARGO_MANIFEST_DIR").replace('\\', "/")
        ));
        let Err(why) = load(&not_one, &[], &Host::default(), &mut notes) else {
            panic!("a source file was loaded");
        };
        assert!(why.contains("not a WebAssembly module"), "{why}");
        assert!(notes.is_empty());
    }
}
