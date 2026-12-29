//! `obot serve`: run a bot from a profile file and serve its API.

use std::env;
use std::net::SocketAddr;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use obot_api::{Destination, Token, DEFAULT_LISTEN};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::run::{ProfileArgs, STEP};
use crate::{read_password, PASSWORD_VAR};

/// The environment variable the API's token is read from.
pub(crate) use obot_api::TOKEN_VAR;

/// The API's token, from the environment.
pub(crate) fn token() -> Result<Token, String> {
    let text = env::var(TOKEN_VAR).map_err(|_| {
        format!("the API token is read from the {TOKEN_VAR} environment variable, which is not set")
    })?;
    Token::new(text.trim())
}

/// Where to serve: a loopback address, as long as the API is not
/// encrypted.
fn listen_addr(text: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = text.parse().map_err(|_| {
        format!("--listen takes an address and a port, such as {DEFAULT_LISTEN}, not '{text}'")
    })?;
    if addr.ip().is_loopback() {
        Ok(addr)
    } else {
        Err(
            "--listen takes a loopback address only: the API is not encrypted yet, and the \
             token would cross the network in the clear"
                .to_owned(),
        )
    }
}

/// The environment variable that tells a plugin's program where the bot
/// is served.
const ADDRESS_VAR: &str = "OBOT_API";

/// The programs of a profile's plugins, running. They are ended when this
/// is dropped: a plugin does not outlive its bot.
struct Programs(Vec<(String, Option<Child>)>);

impl Programs {
    /// Starts each program with where the bot is served and the API's
    /// token in its environment, and without the game password.
    fn start(profile: &obot_app::Profile, addr: SocketAddr) -> Result<Self, String> {
        let mut programs = Self(Vec::new());
        for (name, run) in profile.plugins.iter().filter_map(|p| p.program()) {
            // The token is already in this program's environment, which
            // the plugin's program gets.
            let child = Command::new(&run[0])
                .args(&run[1..])
                .env(ADDRESS_VAR, addr.to_string())
                .env_remove(PASSWORD_VAR)
                .spawn()
                .map_err(|e| format!("the plugin '{name}' could not be started: {e}"))?;
            println!("plugin '{name}' is started");
            programs.0.push((name, Some(child)));
        }
        Ok(programs)
    }

    /// Says which programs have ended since the last look. The bot goes
    /// on without them.
    fn look(&mut self) {
        for (name, child) in &mut self.0 {
            let ended = match child {
                Some(running) => match running.try_wait() {
                    Ok(Some(status)) => Some(status.to_string()),
                    Ok(None) => None,
                    Err(e) => Some(e.to_string()),
                },
                None => None,
            };
            if let Some(how) = ended {
                println!("plugin '{name}' ended: {how}");
                *child = None;
            }
        }
    }
}

impl Drop for Programs {
    fn drop(&mut self) {
        for (_, child) in &mut self.0 {
            if let Some(mut running) = child.take() {
                // One that ended by itself meanwhile is no failure.
                let _ = running.kill();
                let _ = running.wait();
            }
        }
    }
}

/// Runs the bot of a profile and serves its API until the stay is over,
/// or until the connection to the game ends.
pub(crate) fn serve(args: &[String]) -> Result<(), String> {
    let args = ProfileArgs::parse(args, &["--listen"], &["--stopped"])?;
    let addr = listen_addr(args.value("--listen").unwrap_or(DEFAULT_LISTEN))?;
    let token = token()?;
    // Through a client's bridge there is no login: the client is logged in.
    let password = if args.profile.bridge.is_some() {
        String::new()
    } else {
        read_password()?
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("the API could not be started: {e}"))?;
    // Before the character enters the world: a port that is taken should
    // not cost a login.
    let listener = runtime
        .block_on(TcpListener::bind(addr))
        .map_err(|e| format!("the API cannot listen on {addr}: {e}"))?;

    let (hub, mut pump) = obot_api::hub();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = runtime.spawn(obot_api::serve(listener, hub, token, async {
        let _ = stopped.await;
    }));
    println!("the API is served on {addr}");
    let mut programs = Programs::start(&args.profile, addr)?;

    let relog = args.profile.relog_delay();
    let start = Instant::now();
    // The bot runs unless the API was started stopped; after a relog it
    // keeps the state it had when the connection ended.
    let mut running = !args.switch("--stopped");
    let mut result = loop {
        let entered = obot_app::enter(&args.profile, &password, args.timeout);
        let (mut bot, notes, desk) = match entered {
            Ok(entered) => entered,
            Err(why) => match relog {
                Some(delay) if args.stay.is_none_or(|stay| start.elapsed() < stay) => {
                    println!("{why}; logging in again in {:.0} s", delay.as_secs_f32());
                    thread::sleep(delay);
                    continue;
                }
                _ => break Err(why),
            },
        };
        for note in notes {
            println!("{note}");
        }
        pump.attach(&mut bot);
        pump.alerting(desk.alerter.clone());
        pump.travelling(desk.orders.clone(), move |to| match to {
            Destination::Place { x, y } => Ok(desk.go_to(*x, *y)),
            Destination::Monster(name) => desk.go_to_monster(name),
            Destination::Hunt { x, y, radius } => Ok(desk.go_to_hunt(*x, *y, *radius)),
            Destination::Area(name) => desk.go_to_area(name),
            Destination::Stop => {
                desk.stop();
                Ok("stopping".to_owned())
            }
        });
        if running {
            bot.start();
        } else {
            println!("the bot waits to be started");
        }
        let connected = Instant::now();
        let ended = loop {
            let now = connected.elapsed();
            pump.before_step(&mut bot);
            let report = match bot.step(now) {
                Ok(report) => report,
                Err(e) => break Err(e.to_string()),
            };
            pump.after_step(&bot, &report, now);
            if !bot.world().connected() {
                break Err("the connection ended".to_owned());
            }
            if server.is_finished() {
                break Err("the API stopped".to_owned());
            }
            programs.look();
            if args.stay.is_some_and(|stay| start.elapsed() >= stay) {
                println!("stayed {:.1} s", start.elapsed().as_secs_f32());
                break Ok(());
            }
            thread::sleep(STEP);
        };
        match ended {
            Ok(()) => break Ok(()),
            Err(why) if server.is_finished() => break Err(why),
            Err(why) => {
                running = bot.state() == obot_core::RunState::Running;
                match relog {
                    Some(delay) if args.stay.is_none_or(|stay| start.elapsed() < stay) => {
                        println!("{why}; logging in again in {:.0} s", delay.as_secs_f32());
                        thread::sleep(delay);
                    }
                    _ => break Err(why),
                }
            }
        }
    };
    if server.is_finished() {
        if let Ok(Err(why)) = runtime.block_on(server) {
            result = Err(why);
        }
    }
    drop(programs);
    let _ = stop.send(());
    // Watchers still connected do not keep the program open.
    runtime.shutdown_timeout(Duration::from_secs(2));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_and_ends_the_programs_of_plugins() {
        // The test's own program stands in for a plugin: asked for a test
        // that does not exist, it runs none and ends at once.
        let me = env::current_exe().unwrap();
        let me = me.to_str().unwrap().replace('\\', "/");
        let profile = |plugins: &str| {
            obot_app::Profile::parse(&format!(
                "[server]\nuser = \"u\"\ncharacter = \"c\"\n{plugins}"
            ))
            .unwrap()
        };
        let addr: SocketAddr = DEFAULT_LISTEN.parse().unwrap();
        let mut programs = Programs::start(
            &profile(&format!(
                "[[plugin]]\nwasm = \"a.wasm\"\n[[plugin]]\nrun = [\"{me}\", \"no_such_test_as_this\"]\nname = \"quick\"\n"
            )),
            addr,
        )
        .unwrap();
        // Only the plugin that is a program was started.
        assert_eq!(programs.0.len(), 1);
        assert_eq!(programs.0[0].0, "quick");
        let ended = Instant::now() + Duration::from_secs(30);
        while programs.0[0].1.is_some() {
            assert!(Instant::now() < ended, "the program did not end");
            thread::sleep(Duration::from_millis(20));
            programs.look();
        }
        drop(programs);

        let Err(why) = Programs::start(
            &profile("[[plugin]]\nrun = [\"/nonexistent/obot/program\"]\n"),
            addr,
        ) else {
            panic!("a program that does not exist was started");
        };
        assert!(why.starts_with("the plugin '/nonexistent/obot/program' could not be started"));
    }

    #[test]
    fn serves_on_the_loopback_only() {
        assert!(listen_addr(DEFAULT_LISTEN).is_ok());
        assert!(listen_addr("[::1]:9000").is_ok());
        for bad in [
            "0.0.0.0:15780",
            "10.0.0.5:15780",
            "localhost",
            "127.0.0.1",
            "",
        ] {
            assert!(listen_addr(bad).is_err(), "{bad}");
        }
    }
}
