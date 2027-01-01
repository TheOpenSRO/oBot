//! The bot inside a client, without Godot: bytes in, bytes out.
//!
//! The client gives [`Embedded::feed`] the frames it receives, in the
//! game's framing, and takes from [`Embedded::step`] the requests to carry
//! out, in the same framing. Both are what a program beside the client
//! exchanges with the client's bot bridge.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use obot_app::narrate::{action_words, Narrator};
use obot_app::stats::Stats;
use obot_app::{GameFiles, Profile};
use obot_core::{Bot, RunState};
use obot_link_clientless::bridge::Arrival;
use obot_link_clientless::{ClientlessLink, Pipe};

/// The most lines kept for a window that has not read them yet.
pub const LINES_KEPT: usize = 500;

/// The bytes between the client and the link.
#[derive(Default)]
struct Wires {
    to_bot: VecDeque<u8>,
    from_bot: Vec<u8>,
}

/// A lock that outlives a panic elsewhere: what it guards is bytes and
/// lines, which a panic cannot leave half-made.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The link's end of the wires.
struct MemoryPipe(Arc<Mutex<Wires>>);

impl Pipe for MemoryPipe {
    fn send_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        lock(&self.0).from_bot.extend_from_slice(bytes);
        Ok(())
    }

    fn read_now(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut wires = lock(&self.0);
        if wires.to_bot.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = buf.len().min(wires.to_bot.len());
        for (slot, byte) in buf.iter_mut().zip(wires.to_bot.drain(..n)) {
            *slot = byte;
        }
        Ok(n)
    }
}

/// Lines for the game's window, the oldest dropped when nobody reads.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<VecDeque<String>>>);

impl Lines {
    fn say(&self, line: String) {
        let mut lines = lock(&self.0);
        if lines.len() == LINES_KEPT {
            lines.pop_front();
        }
        lines.push_back(line);
    }
}

/// Where a bot is on its way to playing.
enum Stage {
    /// The player's game files are being read, on a thread of their own:
    /// it takes a second or two, which the game must not stand still for.
    /// Until it is done the link waits, and what is fed waits with it.
    Reading {
        link: Option<Box<ClientlessLink>>,
        done: Receiver<Result<GameFiles, String>>,
        profile: Box<Profile>,
        /// Where the game's plugins are.
        folder: Option<PathBuf>,
        /// Whether the behaviours are to act once there is a bot.
        wanted: bool,
    },
    Ready(Box<Bot<ClientlessLink>>),
}

/// A bot in the client's own process.
pub struct Embedded {
    stage: Stage,
    wires: Arc<Mutex<Wires>>,
    lines: Lines,
    /// The alerts not yet taken, as "kind\ttext".
    alerts: Lines,
    stats: Stats,
    /// Every skill's name and level in the game files, by id.
    skill_list: BTreeMap<i64, (String, u32)>,
    /// The known skills last told in the lines.
    skills_told: Vec<i64>,
    /// The skills the profile names, by the ids they stand for.
    skills_named: Vec<(String, Vec<i64>)>,
    /// Where orders to go somewhere are given, once the bot is made.
    desk: Option<obot_app::Desk>,
}

impl Embedded {
    /// Makes the bot of the character the client plays, stopped. It comes
    /// back at once: the game files are read on a thread of their own, and
    /// the steps until they are read only carry the link's first requests.
    /// A profile that cannot be read is refused here; game files that
    /// cannot be read fail a later step.
    ///
    /// `profile` is a profile's text without `[server]` and `[bridge]`:
    /// the client is logged in and says who plays. `arrival` is the
    /// payload of the bridge's ARRIVAL message, the character as the
    /// client has it. `media` and `data` are the paths of the client's own
    /// `Media.pk2` and `Data.pk2`, used when the profile names none, and
    /// `packs` what the client lays over them, the later over the earlier,
    /// used when the profile names no pack. `folder` is the game's own
    /// folder: a plugin's path that is not a whole one starts there, and not
    /// where the game happens to have been started.
    pub fn start(
        profile: &str,
        arrival: &[u8],
        media: Option<&str>,
        data: Option<&str>,
        packs: &[String],
        folder: Option<&Path>,
    ) -> Result<Embedded, String> {
        let arrival = Arrival::decode(arrival)
            .map_err(|e| format!("the client's word of the character could not be read: {e}"))?;
        let mut profile = Profile::parse_embedded(profile, &arrival.name, media, data)?;
        if profile.game.packs.is_empty() {
            profile.game.packs = packs.to_vec();
        }
        let lines = Lines::default();
        let wires = Arc::new(Mutex::new(Wires::default()));
        let link = ClientlessLink::embedded(&arrival, Box::new(MemoryPipe(Arc::clone(&wires))))
            .map_err(|e| e.to_string())?;
        let reads_files = profile.game.media.is_some() || profile.game.data.is_some();
        if reads_files {
            lines.say("reading your game files".to_owned());
        }
        let (tell, done) = mpsc::channel();
        let read = profile.clone();
        thread::Builder::new()
            .name("obot-game-files".to_owned())
            .spawn(move || {
                // Nobody waits any more when the bot was ended meanwhile.
                let _ = tell.send(obot_app::read_game_files(&read));
            })
            .map_err(|e| format!("the game files cannot be read: {e}"))?;
        Ok(Embedded {
            stage: Stage::Reading {
                link: Some(Box::new(link)),
                done,
                profile: Box::new(profile),
                folder: folder.map(Path::to_path_buf),
                wanted: false,
            },
            wires,
            lines,
            alerts: Lines::default(),
            stats: Stats::default(),
            skill_list: BTreeMap::new(),
            skills_told: Vec::new(),
            skills_named: Vec::new(),
            desk: None,
        })
    }

    /// Makes the bot once the game files are read. Nothing happens while
    /// they are not.
    fn make_ready(&mut self) -> Result<(), String> {
        let Stage::Reading {
            link,
            done,
            profile,
            folder,
            wanted,
        } = &mut self.stage
        else {
            return Ok(());
        };
        let mut prepared = match done.try_recv() {
            Ok(files) => {
                let said = self.lines.clone();
                let host = obot_app::plugins::Host {
                    folder: folder.take(),
                    heard: Arc::new(move |name, line| said.say(format!("plugin {name}: {line}"))),
                };
                obot_app::prepare_hosted(profile, files?, &host)?
            }
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => {
                return Err("reading the game files ended without a word".to_owned())
            }
        };
        for note in std::mem::take(&mut prepared.notes) {
            self.lines.say(note);
        }
        let Some(link) = link.take() else {
            return Err("the bot was made twice".to_owned());
        };
        self.skill_list = prepared.skill_list();
        self.skills_named = std::mem::take(&mut prepared.skills);
        self.desk = Some(prepared.desk());
        let mut bot = prepared.bot(*link);
        bot.add_behaviour(self.stats.behaviour());
        let narrated = self.lines.clone();
        bot.add_behaviour(Box::new(Narrator::new(move |line| narrated.say(line))));
        if let Some(desk) = &self.desk {
            let alerts = self.alerts.clone();
            bot.add_behaviour(Box::new(obot_app::alerts::Listener::new(
                desk.alerter.clone(),
                move |alert| alerts.say(format!("{}\t{}", alert.kind.name(), alert.text)),
            )));
        }
        if *wanted {
            bot.start();
        }
        self.stage = Stage::Ready(Box::new(bot));
        Ok(())
    }

    /// Whether the game files are read and the behaviours made.
    pub fn ready(&self) -> bool {
        matches!(self.stage, Stage::Ready(_))
    }

    /// Takes frames the client received, in the game's framing. They are
    /// read at the next step.
    pub fn feed(&mut self, frames: &[u8]) {
        lock(&self.wires).to_bot.extend(frames);
    }

    /// Reads what was fed, lets the behaviours decide, and gives back the
    /// requests for the client to carry out, in the game's framing. `now`
    /// is the time since the game started.
    pub fn step(&mut self, now: Duration) -> Result<Vec<u8>, String> {
        self.make_ready()?;
        if let Stage::Ready(bot) = &mut self.stage {
            let report = bot.step(now).map_err(|e| e.to_string())?;
            for (name, action) in &report.sent {
                self.lines.say(format!("{name}: {}", action_words(action)));
            }
            // The skills, as a profile can name them, when they change.
            let known: Vec<i64> = bot.world().skills().collect();
            if known != self.skills_told {
                // Another character's profile names skills this one lacks:
                // it is said, since nothing else shows for it.
                let lacks = |known: &[i64]| -> Vec<&str> {
                    let missing = |ids: &[i64]| !ids.iter().any(|id| known.contains(id));
                    let named = self.skills_named.iter();
                    named
                        .filter(|(_, ids)| missing(ids))
                        .map(|(name, _)| name.as_str())
                        .collect()
                };
                let missing = lacks(&known);
                if !missing.is_empty() && missing != lacks(&self.skills_told) {
                    self.lines.say(format!(
                        "the character has not learned {}: the bot does without",
                        missing.join(", ")
                    ));
                }
                self.skills_told = known;
                if let Some(line) = skills_line(&self.skills()) {
                    self.lines.say(line);
                }
            }
        }
        Ok(std::mem::take(&mut lock(&self.wires).from_bot))
    }

    /// Lets the behaviours act, or stops them. A stopped bot still reads
    /// what it is fed, so it knows the world when it is started.
    pub fn set_running(&mut self, on: bool) {
        match &mut self.stage {
            Stage::Reading { wanted, .. } => *wanted = on,
            Stage::Ready(bot) if on => bot.start(),
            Stage::Ready(bot) => bot.stop(),
        }
    }

    /// Whether the behaviours act, or will once the game files are read.
    pub fn running(&self) -> bool {
        match &self.stage {
            Stage::Reading { wanted, .. } => *wanted,
            Stage::Ready(bot) => bot.state() == RunState::Running,
        }
    }

    /// The behaviours, in the order they are asked; none while the game
    /// files are read.
    pub fn behaviours(&self) -> Vec<String> {
        match &self.stage {
            Stage::Reading { .. } => Vec::new(),
            Stage::Ready(bot) => bot
                .behaviour_names()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }
    }

    /// What this run came to, as (what, how much) pairs.
    pub fn stats(&self) -> Vec<(String, String)> {
        self.stats.lines()
    }

    /// The skills the character knows: id, name and level, by id; none
    /// while the game files are read.
    pub fn skills(&self) -> Vec<(i64, String, u32)> {
        let Stage::Ready(bot) = &self.stage else {
            return Vec::new();
        };
        bot.world()
            .skills()
            .map(|id| {
                let (name, level) = self
                    .skill_list
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| (format!("skill {id}"), 0));
                (id, name, level)
            })
            .collect()
    }

    /// Walk to a point already converted from a dungeon map to world space.
    pub fn go_to_dungeon(&self, region: u16, x: f32, z: f32) -> Result<String, String> {
        if region < 0x8000 || !x.is_finite() || !z.is_finite() {
            return Err("invalid dungeon point".into());
        }
        Ok(self.when_started(self.desk()?.go_to_dungeon(region, x, z)))
    }

    /// Sends the character to the game's X and Y, across the whole map,
    /// in place of any order under way. It goes while the behaviours act.
    /// Answers what the order was taken as.
    pub fn go_to(&self, x: f32, y: f32) -> Result<String, String> {
        if !(x.is_finite() && y.is_finite()) {
            return Err("a place needs a finite X and Y".to_owned());
        }
        let said = self.desk()?.go_to(x, y);
        Ok(self.when_started(said))
    }

    /// Sends the character to the game's X and Y to hunt there, within
    /// `radius` of it in the minimap's units.
    pub fn go_to_hunt(&self, x: f32, y: f32, radius: f32) -> Result<String, String> {
        if !(x.is_finite() && y.is_finite() && radius.is_finite() && radius > 0.0) {
            return Err("a place needs a finite X and Y, and a radius above 0".to_owned());
        }
        let said = self.desk()?.go_to_hunt(x, y, radius);
        Ok(self.when_started(said))
    }

    /// Sends the character to the profile's hunting area of this name, to
    /// hunt there.
    pub fn go_to_area(&self, name: &str) -> Result<String, String> {
        let said = self.desk()?.go_to_area(name)?;
        Ok(self.when_started(said))
    }

    /// The profile's hunting areas: each its name, its X, its Y, its radius,
    /// and its levels, 0 and 0 for none.
    pub fn areas(&self) -> Vec<(String, f32, f32, f32, u32, u32)> {
        self.desk()
            .map(|desk| {
                desk.areas
                    .iter()
                    .map(|a| {
                        let (low, high) = a.levels.unwrap_or((0, 0));
                        (a.name.clone(), a.x, a.y, a.radius, low, high)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Sends the character where a kind of monster lives: by the name the
    /// game shows, or a part of it. See `obot_app::Atlas::goal`.
    pub fn go_to_monster(&self, name: &str) -> Result<String, String> {
        let said = self.desk()?.go_to_monster(name)?;
        Ok(self.when_started(said))
    }

    /// An order's words, and that it waits when the behaviours do not act.
    fn when_started(&self, said: String) -> String {
        if self.running() {
            said
        } else {
            format!("{said}, once the bot is started")
        }
    }

    /// Stops going somewhere.
    pub fn stop_going(&self) {
        if let Some(desk) = &self.desk {
            desk.stop();
        }
    }

    /// How the last order to go somewhere went, in words; empty while the
    /// game files are read.
    pub fn journey(&self) -> String {
        self.desk
            .as_ref()
            .map(|desk| desk.orders.journey().words().to_owned())
            .unwrap_or_default()
    }

    fn desk(&self) -> Result<&obot_app::Desk, String> {
        self.desk
            .as_ref()
            .ok_or_else(|| "the game files are still being read".to_owned())
    }

    /// The lines said since the last call.
    pub fn take_lines(&mut self) -> Vec<String> {
        lock(&self.lines.0).drain(..).collect()
    }

    /// The alerts since the last call: each its kind and its words,
    /// separated by a tab.
    pub fn take_alerts(&mut self) -> Vec<String> {
        lock(&self.alerts.0).drain(..).collect()
    }
}

/// A profile's keys as JSON, `{"fields": {...}}`, or `{"error": "..."}`
/// when its text is not TOML. See `Profile::fields_of`.
pub fn profile_fields(text: &str) -> String {
    match Profile::fields_of(text) {
        Ok(fields) => serde_json::json!({ "fields": fields }),
        Err(why) => serde_json::json!({ "error": why }),
    }
    .to_string()
}

/// A profile's text from its keys as JSON, `{"text": "..."}`, or
/// `{"error": "..."}`. See `Profile::text_of`.
pub fn profile_text(fields: &str) -> String {
    let made = serde_json::from_str::<serde_json::Value>(fields)
        .map_err(|e| format!("the profile's fields are not JSON: {e}"))
        .and_then(|fields| Profile::text_of(&fields));
    match made {
        Ok(text) => serde_json::json!({ "text": text }),
        Err(why) => serde_json::json!({ "error": why }),
    }
    .to_string()
}

/// A profile to start from ([`Profile::EMBEDDED_EXAMPLE`]).
pub fn example_profile() -> &'static str {
    Profile::EMBEDDED_EXAMPLE
}

/// Whether [`Embedded::start`] would take this profile's text, with the
/// client's own game files as `start` is given them. It reads no file:
/// game files that cannot be read are found at a start.
pub fn check_profile(profile: &str, media: Option<&str>, data: Option<&str>) -> Result<(), String> {
    // The character's name is the client's to say and is not checked.
    Profile::parse_embedded(profile, "-", media, data).map(|_| ())
}

/// The line that tells the character's skills by name: the highest level
/// known of each name, with its id. None without a skill that has a name
/// in the game files.
fn skills_line(skills: &[(i64, String, u32)]) -> Option<String> {
    let mut best: BTreeMap<&str, (u32, i64)> = BTreeMap::new();
    for (id, name, level) in skills {
        if *level == 0 {
            continue;
        }
        let slot = best.entry(name.as_str()).or_insert((*level, *id));
        if *level > slot.0 {
            *slot = (*level, *id);
        }
    }
    if best.is_empty() {
        return None;
    }
    let each: Vec<String> = best
        .iter()
        .map(|(name, (level, id))| format!("{name} {level} ({id})"))
        .collect();
    Some(format!(
        "skills, as a profile names them (name, level, id): {}",
        each.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use obot_wire::{Frame, FrameReader};

    #[test]
    fn gives_a_profiles_fields_and_takes_them_back() {
        let got: serde_json::Value =
            serde_json::from_str(&profile_fields("[potions]\nhealth_below = 60\n")).unwrap();
        assert_eq!(got["fields"]["potions"]["health_below"], 60);
        let back: serde_json::Value =
            serde_json::from_str(&profile_text(&got["fields"].to_string())).unwrap();
        assert_eq!(back["text"], "[potions]\nhealth_below = 60\n");
        let bad: serde_json::Value = serde_json::from_str(&profile_fields("[potions")).unwrap();
        assert!(bad["error"].as_str().unwrap().starts_with("the profile"));
        let bad: serde_json::Value = serde_json::from_str(&profile_text("{")).unwrap();
        assert!(bad["error"].as_str().unwrap().contains("not JSON"));
    }

    #[test]
    fn tells_each_skill_once_at_its_highest_level() {
        let skill = |id, name: &str, level| (id, name.to_owned(), level);
        assert_eq!(
            skills_line(&[
                skill(3, "Strike Smash", 1),
                skill(292, "Strike Smash", 3),
                skill(291, "Strike Smash", 2),
                skill(27, "Castle Shield", 1),
                // Not in the game files.
                skill(9, "skill 9", 0),
            ]),
            Some(
                "skills, as a profile names them (name, level, id): Castle Shield 1 (27), Strike Smash 3 (292)"
                    .to_owned()
            )
        );
        assert_eq!(skills_line(&[skill(9, "skill 9", 0)]), None);
        assert_eq!(skills_line(&[]), None);
    }

    fn arrival(name: &str) -> Vec<u8> {
        let text = |out: &mut Vec<u8>, s: &str| {
            out.extend_from_slice(&u16::try_from(s.len()).unwrap().to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        };
        let mut out = Vec::new();
        text(&mut out, name);
        out.extend_from_slice(&7u32.to_le_bytes());
        text(&mut out, "zone");
        text(&mut out, "1/2");
        for v in [10.0f32, 0.0, 20.0, 0.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&100i32.to_le_bytes());
        out.extend_from_slice(&100i32.to_le_bytes());
        out.push(1);
        out
    }

    fn frames(bytes: &[u8]) -> Vec<Frame> {
        let mut reader = FrameReader::new();
        reader.push(bytes);
        let mut out = Vec::new();
        while let Some(frame) = reader.next_frame().unwrap() {
            out.push(frame);
        }
        out
    }

    #[test]
    fn asks_the_client_for_what_a_program_beside_it_asks() {
        let mut bot = Embedded::start("[hunt]\n\n[loot]\n", &arrival("Bo"), None, None, &[], None)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(!bot.running());
        // No orders to go somewhere before the bot is made.
        assert_eq!(
            bot.go_to(1.0, 2.0),
            Err("the game files are still being read".to_owned())
        );
        assert_eq!(bot.journey(), "");
        // The lists a client asks for at an arrival, and nothing that
        // attaches or declares: the client does both itself. They go out
        // at the first step, read or not.
        let mut asked = bot.step(Duration::ZERO).unwrap();
        for _ in 0..5000 {
            if bot.ready() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
            asked.extend(bot.step(Duration::ZERO).unwrap());
        }
        assert!(bot.ready());
        assert!(bot.behaviours().iter().any(|b| b == "hunt"));
        let asked = frames(&asked);
        assert_eq!(asked.len(), 6);
        assert!(asked.iter().all(|f| !(0x000c..=0x001c).contains(&f.opcode)));
        // Nothing more until something happens.
        assert!(bot.step(Duration::from_millis(50)).unwrap().is_empty());

        // What it is fed is read whole or in pieces.
        let mut refused = Vec::new();
        refused.extend_from_slice(&0x0060u16.to_le_bytes());
        refused.push(1);
        let bytes = Frame::new(0x001b, refused).encode().unwrap();
        bot.feed(&bytes[..3]);
        bot.step(Duration::from_millis(100)).unwrap();
        bot.feed(&bytes[3..]);
        bot.step(Duration::from_millis(150)).unwrap();
        let lines = bot.take_lines();
        assert!(
            lines.iter().any(|l| l.contains("refused the attack")),
            "{lines:?}"
        );
        assert!(bot.take_lines().is_empty());

        bot.set_running(true);
        assert!(bot.running());
        bot.set_running(false);
        assert!(!bot.running());

        // Orders to go somewhere, once it is made.
        assert_eq!(bot.journey(), "no order");
        assert_eq!(
            bot.go_to(6437.0, 1029.0).unwrap(),
            "going to X 6437, Y 1029, once the bot is started"
        );
        assert_eq!(bot.journey(), "on the way");
        assert!(bot.go_to(f32::NAN, 1.0).is_err());
        // Without the game files nothing says where monsters live.
        assert!(bot.go_to_monster("wolf").is_err());
        bot.stop_going();
        bot.step(Duration::from_millis(200)).unwrap();
        assert_eq!(bot.journey(), "stopped");
    }

    #[test]
    fn a_profile_for_a_program_is_not_the_games() {
        let with_server = "[server]\ncharacter = \"Bo\"\n";
        let Err(why) = Embedded::start(with_server, &arrival("Bo"), None, None, &[], None) else {
            panic!("started");
        };
        assert!(why.contains("[server]"), "{why}");
        let Err(why) = Embedded::start("", &[1, 2], None, None, &[], None) else {
            panic!("started");
        };
        assert!(why.contains("could not be read"), "{why}");
    }

    #[test]
    fn game_files_that_cannot_be_read_end_the_bot_at_a_step() {
        let mut bot = Embedded::start(
            "",
            &arrival("Bo"),
            Some("/no/such/Media.pk2"),
            None,
            &[],
            None,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        // Asked to run before it is ready, it remembers.
        bot.set_running(true);
        assert!(bot.running());
        let mut failed = None;
        for _ in 0..5000 {
            if let Err(why) = bot.step(Duration::ZERO) {
                failed = Some(why);
                break;
            }
            assert!(!bot.ready());
            thread::sleep(Duration::from_millis(1));
        }
        assert!(failed.is_some());
        assert!(bot
            .take_lines()
            .iter()
            .any(|l| l == "reading your game files"));
    }

    /// Steps a bot until it is made, and some more; what it said.
    fn lines_of(bot: &mut Embedded) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        let mut after = 0;
        for n in 0..5000 {
            bot.step(Duration::from_millis(100 * n))?;
            lines.extend(bot.take_lines());
            after += u32::from(bot.ready());
            if after == 5 {
                return Ok(lines);
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("the bot was never made");
    }

    #[test]
    fn a_plugin_is_found_in_the_games_folder_and_heard() {
        // "hello", of the instant lane, which fails at its first decision.
        let plugin = wat::parse_str(
            r#"(module
              (memory (export "memory") 1)
              (data (i32.const 1024) "\0a\05hello\10\01")
              (func (export "obot_abi") (result i32) (i32.const 1))
              (func (export "obot_buffer") (param i32) (result i32) (i32.const 8192))
              (func (export "obot_info") (result i64)
                (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const 9)))
              (func (export "obot_event") (param i32) (result i64) unreachable)
              (func (export "obot_decide") (param i32) (result i64) unreachable))"#,
        )
        .unwrap();
        let game = std::env::temp_dir().join(format!("obot-plugin-{}", std::process::id()));
        std::fs::create_dir_all(game.join("plugins")).unwrap();
        std::fs::write(game.join("plugins/hello.wasm"), plugin).unwrap();
        let profile = "[[plugin]]\nwasm = \"plugins/hello.wasm\"\n";

        let start = |folder: Option<&Path>| {
            let mut bot = Embedded::start(profile, &arrival("Bo"), None, None, &[], folder)
                .unwrap_or_else(|e| panic!("{e}"));
            bot.set_running(true);
            bot
        };
        // Where the tests were started there is none.
        let why = lines_of(&mut start(None)).unwrap_err();
        assert!(why.starts_with("the plugin plugins/hello.wasm: "), "{why}");

        let mut bot = start(Some(&game));
        let lines = lines_of(&mut bot).unwrap();
        std::fs::remove_dir_all(&game).unwrap();
        assert!(bot.behaviours().iter().any(|b| b == "hello"));
        let has = |start: &str| lines.iter().any(|l| l.starts_with(start));
        assert!(has("plugin 'hello' is loaded from plugins/"), "{lines:?}");
        assert!(has("plugin hello: "), "{lines:?}");
    }

    #[test]
    fn checks_a_profile_without_starting_anything() {
        let media = Some("Media.pk2");
        assert_eq!(check_profile(example_profile(), media, None), Ok(()));
        assert_eq!(check_profile("", None, None), Ok(()));
        // The example drinks potions, which a game without its files cannot.
        let bare = check_profile(example_profile(), None, None).unwrap_err();
        assert!(bare.contains("game.media"), "{bare}");
        let wrong = check_profile("[hunt]\nmonsters = 3\n", media, None).unwrap_err();
        assert!(wrong.starts_with("the profile: "), "{wrong}");
        assert!(check_profile("[server]\ncharacter = \"Bo\"\n", media, None).is_err());
    }

    #[test]
    fn keeps_a_bounded_number_of_unread_lines() {
        let lines = Lines::default();
        for n in 0..LINES_KEPT + 3 {
            lines.say(n.to_string());
        }
        let kept = lock(&lines.0);
        assert_eq!(kept.len(), LINES_KEPT);
        assert_eq!(kept.front().map(String::as_str), Some("3"));
    }
}
