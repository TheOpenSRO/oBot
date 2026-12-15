//! The bot inside a client, without Godot: bytes in, bytes out.
//!
//! The client gives [`Embedded::feed`] the frames it receives, in the
//! game's framing, and takes from [`Embedded::step`] the requests to carry
//! out, in the same framing. Both are what a program beside the client
//! exchanges with the client's bot bridge.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use obot_app::narrate::{action_words, Narrator};
use obot_app::Profile;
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

/// A bot in the client's own process.
pub struct Embedded {
    bot: Bot<ClientlessLink>,
    wires: Arc<Mutex<Wires>>,
    lines: Lines,
}

impl Embedded {
    /// Makes the bot of the character the client plays, stopped.
    ///
    /// `profile` is a profile's text without `[server]` and `[bridge]`:
    /// the client is logged in and says who plays. `arrival` is the
    /// payload of the bridge's ARRIVAL message, the character as the
    /// client has it. `media` and `data` are the paths of the client's own
    /// `Media.pk2` and `Data.pk2`, used when the profile names none.
    pub fn start(
        profile: &str,
        arrival: &[u8],
        media: Option<&str>,
        data: Option<&str>,
    ) -> Result<Embedded, String> {
        let arrival = Arrival::decode(arrival)
            .map_err(|e| format!("the client's word of the character could not be read: {e}"))?;
        let mut profile = Profile::parse_embedded(profile, &arrival.name)?;
        let game = &mut profile.game;
        if game.media.is_none() {
            game.media = media.map(str::to_owned);
        }
        if game.data.is_none() {
            game.data = data.map(str::to_owned);
        }
        let lines = Lines::default();
        let mut prepared = obot_app::prepare(&profile)?;
        for note in std::mem::take(&mut prepared.notes) {
            lines.say(note);
        }
        let wires = Arc::new(Mutex::new(Wires::default()));
        let link = ClientlessLink::embedded(&arrival, Box::new(MemoryPipe(Arc::clone(&wires))))
            .map_err(|e| e.to_string())?;
        let mut bot = prepared.bot(link);
        let narrated = lines.clone();
        bot.add_behaviour(Box::new(Narrator::new(move |line| narrated.say(line))));
        Ok(Embedded { bot, wires, lines })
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
        let report = self.bot.step(now).map_err(|e| e.to_string())?;
        for (name, action) in &report.sent {
            self.lines.say(format!("{name}: {}", action_words(action)));
        }
        Ok(std::mem::take(&mut lock(&self.wires).from_bot))
    }

    /// Lets the behaviours act, or stops them. A stopped bot still reads
    /// what it is fed, so it knows the world when it is started.
    pub fn set_running(&mut self, on: bool) {
        if on {
            self.bot.start();
        } else {
            self.bot.stop();
        }
    }

    /// Whether the behaviours act.
    pub fn running(&self) -> bool {
        self.bot.state() == RunState::Running
    }

    /// The behaviours, in the order they are asked.
    pub fn behaviours(&self) -> Vec<String> {
        self.bot
            .behaviour_names()
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// The lines said since the last call.
    pub fn take_lines(&mut self) -> Vec<String> {
        lock(&self.lines.0).drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obot_wire::{Frame, FrameReader};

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
        let mut bot = Embedded::start("[hunt]\n\n[loot]\n", &arrival("Bo"), None, None)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(!bot.running());
        assert!(bot.behaviours().iter().any(|b| b == "hunt"));

        // The lists a client asks for at an arrival, and nothing that
        // attaches or declares: the client does both itself.
        let asked = frames(&bot.step(Duration::ZERO).unwrap());
        assert_eq!(asked.len(), 5);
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
    }

    #[test]
    fn a_profile_for_a_program_is_not_the_games() {
        let with_server = "[server]\ncharacter = \"Bo\"\n";
        let Err(why) = Embedded::start(with_server, &arrival("Bo"), None, None) else {
            panic!("started");
        };
        assert!(why.contains("[server]"), "{why}");
        let Err(why) = Embedded::start("", &[1, 2], None, None) else {
            panic!("started");
        };
        assert!(why.contains("could not be read"), "{why}");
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
