//! The class the game's scripts see. It converts arguments and results and
//! does nothing else: the bot is [`crate::host`].

use std::time::Duration;

use godot::prelude::*;

use crate::host::Embedded;

/// The game's built-in bot. One object is one bot of the character the
/// client plays; the client makes it when the player turns the bot on and
/// frees it when the character leaves the world.
#[derive(GodotClass)]
#[class(base = RefCounted, init)]
pub struct OBotEmbedded {
    host: Option<Embedded>,
    error: String,
    packs: Vec<String>,
    folder: Option<std::path::PathBuf>,
}

#[godot_api]
impl OBotEmbedded {
    /// The interface number ([`crate::API`]).
    #[func]
    fn api(&self) -> i64 {
        crate::API
    }

    /// The library's name and version.
    #[func]
    fn version(&self) -> GString {
        GString::from(concat!("oBot ", env!("CARGO_PKG_VERSION")))
    }

    /// A profile to start from, for the game's editor: it hunts, picks up
    /// and drinks potions, and holds the other sections as comments.
    #[func]
    fn example_profile(&self) -> GString {
        GString::from(crate::host::example_profile())
    }

    /// A profile's keys for the game's Macro window, as JSON:
    /// `{"fields": {section: {key: value}}}` with only what the text
    /// holds, or `{"error": "..."}` when the text is not TOML.
    #[func]
    fn profile_fields(&self, profile: GString) -> GString {
        GString::from(crate::host::profile_fields(&profile.to_string()).as_str())
    }

    /// A profile's text from its keys, as `profile_fields` gives them:
    /// `{"text": "..."}` or `{"error": "..."}`. A null value leaves its key
    /// out; a number with no fraction is written whole. Comments are not
    /// kept. `check_profile` says whether a bot would take the text.
    #[func]
    fn profile_text(&self, fields: GString) -> GString {
        GString::from(crate::host::profile_text(&fields.to_string()).as_str())
    }

    /// What is wrong with a profile's text, in one line; empty when
    /// `start` would take it with the same `media` and `data`. It reads
    /// no file and starts nothing.
    #[func]
    fn check_profile(&self, profile: GString, media: GString, data: GString) -> GString {
        let path = |text: &GString| Some(text.to_string()).filter(|p| !p.is_empty());
        let (media, data) = (path(&media), path(&data));
        match crate::host::check_profile(&profile.to_string(), media.as_deref(), data.as_deref()) {
            Ok(()) => GString::new(),
            Err(why) => GString::from(one_line(&why).as_str()),
        }
    }

    /// What the client lays over its game files, for the next `start`: the
    /// paths of its packs (`.pk3`, `.zip` or `.pk2`) and of its folder of
    /// loose files, each over the ones before it. With them the bot reads
    /// the tables the game shows. `media` and `data` can then be `.pk3`
    /// files too.
    #[func]
    fn set_packs(&mut self, packs: PackedStringArray) {
        self.packs = packs.as_slice().iter().map(GString::to_string).collect();
    }

    /// The game's own folder, for the next `start`: a plugin the profile
    /// names by a path that is not a whole one (`plugins/hello.wasm`) is
    /// looked for there. Empty: where the game was started.
    #[func]
    fn set_folder(&mut self, folder: GString) {
        self.folder = Some(folder.to_string())
            .filter(|f| !f.is_empty())
            .map(Into::into);
    }

    /// Makes the bot, stopped. `profile` is the profile's text, `arrival`
    /// the payload of the bridge's ARRIVAL message, `media` and `data` the
    /// paths of the client's `Media.pk2` and `Data.pk2` (empty for none).
    /// False, with `last_error()` set, when it cannot be made. It does not
    /// wait for the game files: they are read on a thread of the library's
    /// own, and a failure there ends the bot at a later `step`.
    #[func]
    fn start(
        &mut self,
        profile: GString,
        arrival: PackedByteArray,
        media: GString,
        data: GString,
    ) -> bool {
        let path = |text: &GString| Some(text.to_string()).filter(|p| !p.is_empty());
        let (media, data) = (path(&media), path(&data));
        match Embedded::start(
            &profile.to_string(),
            arrival.as_slice(),
            media.as_deref(),
            data.as_deref(),
            &self.packs,
            self.folder.as_deref(),
        ) {
            Ok(host) => {
                self.host = Some(host);
                self.error.clear();
                true
            }
            Err(why) => {
                self.host = None;
                self.error = one_line(&why);
                false
            }
        }
    }

    /// Why the last `start` or `step` failed; empty when it did not.
    #[func]
    fn last_error(&self) -> GString {
        GString::from(self.error.as_str())
    }

    /// Whether there is a bot.
    #[func]
    fn is_started(&self) -> bool {
        self.host.is_some()
    }

    /// Whether the game files are read and the behaviours made. `start`
    /// comes back before they are; a bot that is not ready yet takes
    /// `feed`, `step` and `set_running` all the same.
    #[func]
    fn is_ready(&self) -> bool {
        self.host.as_ref().is_some_and(Embedded::ready)
    }

    /// Takes frames the client received, in the game's framing.
    #[func]
    fn feed(&mut self, frames: PackedByteArray) {
        if let Some(host) = &mut self.host {
            host.feed(frames.as_slice());
        }
    }

    /// Steps the bot and gives back the requests for the client to carry
    /// out, in the game's framing. `now_msec` is the engine's tick count.
    /// A bot that fails is ended, with `last_error()` set.
    #[func]
    fn step(&mut self, now_msec: i64) -> PackedByteArray {
        let Some(host) = &mut self.host else {
            return PackedByteArray::new();
        };
        let now = Duration::from_millis(u64::try_from(now_msec).unwrap_or(0));
        match host.step(now) {
            Ok(requests) => PackedByteArray::from(requests),
            Err(why) => {
                self.host = None;
                self.error = one_line(&why);
                PackedByteArray::new()
            }
        }
    }

    /// Lets the behaviours act, or stops them.
    #[func]
    fn set_running(&mut self, on: bool) {
        if let Some(host) = &mut self.host {
            host.set_running(on);
        }
    }

    /// Whether the behaviours act.
    #[func]
    fn is_running(&self) -> bool {
        self.host.as_ref().is_some_and(Embedded::running)
    }

    /// The behaviours' names, in the order they are asked.
    #[func]
    fn behaviours(&self) -> PackedStringArray {
        let names = self.host.as_ref().map(Embedded::behaviours);
        packed(names.unwrap_or_default())
    }

    /// What this run came to, for the game's window: one line each, what
    /// and how much separated by a tab ("Kills\t15 (75/h)").
    #[func]
    fn stats(&self) -> PackedStringArray {
        let lines = self.host.as_ref().map(|host| {
            host.stats()
                .into_iter()
                .map(|(what, much)| format!("{what}\t{much}"))
                .collect()
        });
        packed(lines.unwrap_or_default())
    }

    /// The skills the character knows, for the game's window: one line
    /// each, its id, name and level separated by tabs.
    #[func]
    fn skills(&self) -> PackedStringArray {
        let lines = self.host.as_ref().map(|host| {
            host.skills()
                .into_iter()
                .map(|(id, name, level)| format!("{id}\t{name}\t{level}"))
                .collect()
        });
        packed(lines.unwrap_or_default())
    }

    /// Sends the character to the game's X and Y, those its minimap
    /// shows, across the whole map. It goes while the behaviours act, and
    /// the behaviours below it wait until it is there. Answers what the
    /// order was taken as, or, starting with "error: ", why it was not.
    #[func]
    fn go_to(&mut self, x: f32, y: f32) -> GString {
        answer(self.host.as_ref().map(|host| host.go_to(x, y)))
    }

    /// Walk to a point of the named dungeon only.
    #[func]
    fn go_to_dungeon(&mut self, region: u16, x: f32, z: f32) -> GString {
        answer(
            self.host
                .as_ref()
                .map(|host| host.go_to_dungeon(region, x, z)),
        )
    }

    /// Sends the character to the game's X and Y to hunt there once
    /// arrived, within `radius` of it in the minimap's units: the hunting
    /// area becomes that circle. Answers as `go_to`.
    #[func]
    fn go_to_hunt(&mut self, x: f32, y: f32, radius: f32) -> GString {
        answer(self.host.as_ref().map(|host| host.go_to_hunt(x, y, radius)))
    }

    /// Sends the character to the profile's hunting area of this name, to
    /// hunt there. Answers as `go_to`.
    #[func]
    fn go_to_area(&mut self, name: GString) -> GString {
        answer(
            self.host
                .as_ref()
                .map(|host| host.go_to_area(&name.to_string())),
        )
    }

    /// The profile's hunting areas, one a line: the name, X, Y, the radius
    /// and the lowest and highest level, 0 and 0 for an area chosen by name
    /// only, separated by tabs.
    #[func]
    fn areas(&self) -> PackedStringArray {
        let lines = self.host.as_ref().map(|host| {
            host.areas()
                .into_iter()
                .map(|(name, x, y, r, low, high)| format!("{name}\t{x}\t{y}\t{r}\t{low}\t{high}"))
                .collect::<Vec<_>>()
        });
        packed(lines.unwrap_or_default())
    }

    /// Sends the character where a kind of monster lives, by the name the
    /// game shows or a part of it, in any case: to the nearest place the
    /// game puts that kind at, then the next, until one is in view. Answers
    /// as `go_to`.
    #[func]
    fn go_to_monster(&mut self, name: GString) -> GString {
        answer(
            self.host
                .as_ref()
                .map(|host| host.go_to_monster(&name.to_string())),
        )
    }

    /// Stops going somewhere.
    #[func]
    fn stop_going(&mut self) {
        if let Some(host) = &self.host {
            host.stop_going();
        }
    }

    /// How the last order to go somewhere went: "no order", "on the way",
    /// "there", "as near as the ground lets", "no way leads there",
    /// "stopped on every way there", "none of that kind at any of its
    /// places" or "stopped". Empty while the game files are read.
    #[func]
    fn journey(&self) -> GString {
        let words = self.host.as_ref().map(Embedded::journey);
        GString::from(words.unwrap_or_default().as_str())
    }

    /// The lines said since the last call, for the game's window.
    #[func]
    fn take_lines(&mut self) -> PackedStringArray {
        let lines = self.host.as_mut().map(Embedded::take_lines);
        packed(lines.unwrap_or_default())
    }

    /// The alerts since the last call, for the game to show at once: one
    /// line each, its kind ("died", "whisper", "game_master", "unique",
    /// "disconnected") and its words separated by a tab.
    #[func]
    fn take_alerts(&mut self) -> PackedStringArray {
        let alerts = self.host.as_mut().map(Embedded::take_alerts);
        packed(alerts.unwrap_or_default())
    }

    /// Ends the bot.
    #[func]
    fn stop(&mut self) {
        self.host = None;
    }
}

/// An order's answer for the game: its words, or "error: " and why.
fn answer(result: Option<Result<String, String>>) -> GString {
    let text = match result {
        Some(Ok(said)) => said,
        Some(Err(why)) => format!("error: {}", one_line(&why)),
        None => "error: there is no bot".to_owned(),
    };
    GString::from(text.as_str())
}

/// An error for a status line: a parser's words can run over lines.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn packed(lines: Vec<String>) -> PackedStringArray {
    let mut out = PackedStringArray::new();
    for line in lines {
        out.push(&GString::from(line.as_str()));
    }
    out
}
