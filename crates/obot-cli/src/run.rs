//! `obot run`: run a bot from a profile file.

use std::thread;
use std::time::{Duration, Instant};

use obot_app::Profile;

use crate::{action_words, read_password, seconds, Narrator};

/// How long the loop sleeps between two steps.
pub(crate) const STEP: Duration = Duration::from_millis(20);

/// What `obot run` and `obot serve` take in common.
pub(crate) struct ProfileArgs {
    pub(crate) profile: Profile,
    /// How long to run; until the connection ends when not given.
    pub(crate) stay: Option<Duration>,
    pub(crate) timeout: Duration,
    /// The options the command has beyond these: the flag, and its value
    /// when it takes one.
    others: Vec<(String, Option<String>)>,
}

impl ProfileArgs {
    /// The value given with one of the command's own flags, the last when
    /// it was given more than once.
    pub(crate) fn value(&self, flag: &str) -> Option<&str> {
        self.others
            .iter()
            .rev()
            .find(|(name, _)| name == flag)
            .and_then(|(_, value)| value.as_deref())
    }

    /// Whether one of the command's own switches was given.
    pub(crate) fn switch(&self, flag: &str) -> bool {
        self.others.iter().any(|(name, _)| name == flag)
    }

    /// Reads the arguments. Beyond the shared ones the command takes the
    /// flags in `valued`, each with a value, and those in `switches`,
    /// without.
    pub(crate) fn parse(
        args: &[String],
        valued: &[&str],
        switches: &[&str],
    ) -> Result<Self, String> {
        let mut path = None;
        let mut stay = None;
        let mut timeout = Duration::from_secs(10);
        let mut others = Vec::new();
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            let mut value = || {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{flag} needs a value"))
            };
            match flag.as_str() {
                "--profile" => path = Some(value()?),
                "--stay" => stay = Some(seconds(flag, &value()?)?),
                "--timeout" => timeout = seconds(flag, &value()?)?,
                other if valued.contains(&other) => others.push((flag.clone(), Some(value()?))),
                other if switches.contains(&other) => others.push((flag.clone(), None)),
                other => return Err(format!("unknown option '{other}'")),
            }
        }
        let path = path.ok_or("--profile FILE is needed")?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("the profile '{path}' could not be read: {e}"))?;
        Ok(ProfileArgs {
            profile: Profile::parse(&text)?,
            stay,
            timeout,
            others,
        })
    }
}

/// Runs the bot of a profile until the stay is over, or until the
/// connection ends; with `[session] relog` it logs in again instead.
pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let args = ProfileArgs::parse(args, &[], &[])?;
    if let Some((name, _)) = args.profile.plugins.iter().find_map(|p| p.program()) {
        return Err(format!(
            "the profile's plugin '{name}' is a program that speaks the API, which obot run does not serve: use obot serve"
        ));
    }
    // Through a client's bridge there is no login: the client is logged in.
    let password = if args.profile.bridge.is_some() {
        String::new()
    } else {
        read_password()?
    };
    let relog = args.profile.relog_delay();
    let start = Instant::now();
    loop {
        match session(&args, &password, start) {
            Ok(()) => return Ok(()),
            Err(why) => match relog {
                Some(delay) if args.stay.is_none_or(|stay| start.elapsed() < stay) => {
                    println!("{why}; logging in again in {:.0} s", delay.as_secs_f32());
                    thread::sleep(delay);
                }
                _ => return Err(why),
            },
        }
    }
}

/// One connection: logs in, runs the bot until the stay is over (returns
/// `Ok`) or the connection ends (returns `Err`).
fn session(args: &ProfileArgs, password: &str, start: Instant) -> Result<(), String> {
    let (mut bot, notes, desk) = obot_app::enter(&args.profile, password, args.timeout)?;
    for note in notes {
        println!("{note}");
    }
    bot.add_behaviour(Box::new(Narrator::printing()));
    bot.add_behaviour(Box::new(obot_app::alerts::Listener::printing(desk.alerter)));
    bot.start();
    let connected = Instant::now();
    loop {
        let report = bot.step(connected.elapsed()).map_err(|e| e.to_string())?;
        for (name, action) in &report.sent {
            println!("{name}: {}", action_words(action));
        }
        if !bot.world().connected() {
            return Err("the connection ended".to_owned());
        }
        if args.stay.is_some_and(|stay| start.elapsed() >= stay) {
            println!("stayed {:.1} s", start.elapsed().as_secs_f32());
            return Ok(());
        }
        thread::sleep(STEP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_shared_options_and_the_commands_own() {
        let dir = std::env::temp_dir().join(format!("obot-run-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.toml");
        std::fs::write(&file, "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n").unwrap();
        let path = file.to_str().unwrap();
        let args =
            |list: &[&str]| -> Vec<String> { list.iter().map(|s| (*s).to_owned()).collect() };

        let parsed = ProfileArgs::parse(
            &args(&[
                "--profile",
                path,
                "--stay",
                "30",
                "--listen",
                "a",
                "--stopped",
            ]),
            &["--listen"],
            &["--stopped"],
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(parsed.profile.server.user, "ann");
        assert_eq!(parsed.stay, Some(Duration::from_secs(30)));
        assert_eq!(parsed.value("--listen"), Some("a"));
        assert!(parsed.switch("--stopped"));
        assert!(!parsed.switch("--other"));

        // A command takes only its own.
        let alien = args(&["--profile", path, "--listen", "a"]);
        assert!(ProfileArgs::parse(&alien, &[], &[]).is_err());
        assert!(ProfileArgs::parse(&args(&["--stay", "3"]), &[], &[]).is_err());
        assert!(ProfileArgs::parse(&args(&["--profile", "/no/such/file"]), &[], &[]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
