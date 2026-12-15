//! `obot`: oBot's command-line program.
//!
//! It can log in to an OpenSRO server without a game client, list an
//! account's characters, and put one in the world. The character does
//! nothing there yet; docs/ARCHITECTURE.md has the order of work.

use std::env;
use std::io::{self, BufRead};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use obot_core::Bot;
use obot_link_clientless::{ClientError, Session};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The environment variable the password is read from.
const PASSWORD_VAR: &str = "OBOT_PASSWORD";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("version" | "--version" | "-V") => {
            println!("{}", version_line());
            ExitCode::SUCCESS
        }
        Some("help" | "--help" | "-h") => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Some("login") => match LoginArgs::parse(&args[1..]) {
            Ok(login) => match run_login(&login) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("obot: {e}");
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("obot: {e}\n\n{}", usage());
                ExitCode::from(2)
            }
        },
        Some(other) => {
            eprintln!("obot: unknown command '{other}'\n\n{}", usage());
            ExitCode::from(2)
        }
    }
}

fn version_line() -> String {
    format!("obot {VERSION} ({}-{})", env::consts::OS, env::consts::ARCH)
}

fn usage() -> String {
    format!(
        "{}\n\n\
         usage: obot <command>\n\n\
         commands:\n  \
         login     log in to an OpenSRO server without a game client\n  \
         version   print the version and the platform it was built for\n  \
         help      print this text\n\n\
         obot login --user NAME [--addr HOST:PORT] [--character NAME]\n           \
         [--register] [--stay SECONDS] [--timeout SECONDS]\n\n  \
         --addr       the server (default 127.0.0.1:15779)\n  \
         --user       the account\n  \
         --character  enter the world as this character; without it, the\n               \
         account's characters are listed\n  \
         --register   create the account first\n  \
         --stay       seconds to stay in the world (default 10)\n  \
         --timeout    seconds to wait for each answer (default 10)\n\n  \
         The password is read from the {PASSWORD_VAR} environment variable, or,\n  \
         when that is not set, from the first line of standard input. It is\n  \
         never taken from the command line.\n\n\
         In the world the character only stands there: this build performs no\n\
         actions yet.",
        version_line()
    )
}

#[derive(Debug, PartialEq, Eq)]
struct LoginArgs {
    addr: String,
    user: String,
    character: Option<String>,
    register: bool,
    stay: Duration,
    timeout: Duration,
}

impl LoginArgs {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut addr = "127.0.0.1:15779".to_owned();
        let mut user = None;
        let mut character = None;
        let mut register = false;
        let mut stay = Duration::from_secs(10);
        let mut timeout = Duration::from_secs(10);

        let mut it = args.iter();
        while let Some(flag) = it.next() {
            let mut value = || {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{flag} needs a value"))
            };
            match flag.as_str() {
                "--addr" => addr = value()?,
                "--user" => user = Some(value()?),
                "--character" => character = Some(value()?),
                "--register" => register = true,
                "--stay" => stay = seconds(flag, &value()?)?,
                "--timeout" => timeout = seconds(flag, &value()?)?,
                "--password" => {
                    return Err(format!(
                        "the password is not taken from the command line; set {PASSWORD_VAR} or type it on standard input"
                    ));
                }
                other => return Err(format!("unknown option '{other}'")),
            }
        }
        let user = user.ok_or("login needs --user")?;
        if timeout.is_zero() {
            return Err("--timeout must be at least 1".to_owned());
        }
        Ok(LoginArgs {
            addr,
            user,
            character,
            register,
            stay,
            timeout,
        })
    }
}

fn seconds(flag: &str, text: &str) -> Result<Duration, String> {
    text.parse::<u64>()
        .map(Duration::from_secs)
        .map_err(|_| format!("{flag} takes a whole number of seconds, not '{text}'"))
}

fn read_password() -> Result<String, String> {
    if let Ok(password) = env::var(PASSWORD_VAR) {
        return Ok(password);
    }
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("reading the password: {e}"))?;
    let password = line.trim_end_matches(['\r', '\n']).to_owned();
    if password.is_empty() {
        return Err(format!(
            "no password: set {PASSWORD_VAR} or type it on standard input"
        ));
    }
    Ok(password)
}

fn run_login(args: &LoginArgs) -> Result<(), String> {
    let password = read_password()?;
    let fail = |e: ClientError| e.to_string();

    let mut session = Session::connect(args.addr.as_str(), args.timeout).map_err(fail)?;
    println!("connected to {}", args.addr);
    if args.register {
        session.register(&args.user, &password).map_err(fail)?;
        println!("account '{}' created", args.user);
    }
    session.login(&args.user, &password).map_err(fail)?;
    println!("logged in as '{}'", args.user);

    let Some(character) = &args.character else {
        let characters = session.characters().map_err(fail)?;
        if characters.is_empty() {
            println!("the account has no characters");
        }
        for c in &characters {
            let deleting = match c.deleting_minutes_left {
                Some(minutes) => format!(", deletion in {minutes} min"),
                None => String::new(),
            };
            println!(
                "  {} (level {}, HP {}, MP {}{deleting})",
                c.name, c.level, c.hp, c.mp
            );
        }
        return Ok(());
    };

    let link = session.enter_world(character).map_err(fail)?;
    let entered = link.entered().clone();
    println!(
        "'{character}' is in zone '{}' at {:.1}, {:.1}, {:.1} (frame '{}'), HP {}/{}",
        entered.zone,
        entered.x,
        entered.y,
        entered.z,
        entered.frame_region,
        entered.hp,
        entered.max_hp
    );

    let mut bot = Bot::new(link);
    let start = Instant::now();
    let mut announced_id = false;
    while start.elapsed() < args.stay {
        bot.step(start.elapsed()).map_err(|e| e.to_string())?;
        if !announced_id {
            if let Some(me) = bot.world().me() {
                println!("the server names the character {}", me.0);
                announced_id = true;
            }
        }
        if bot.link().closed() {
            println!("the server closed the connection");
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let unhandled = bot.link().unhandled();
    let total: u64 = unhandled.values().sum();
    println!(
        "stayed {:.1} s; {total} message(s) of {} kind(s) arrived that this build does not read yet",
        start.elapsed().as_secs_f32(),
        unhandled.len()
    );
    for (opcode, count) in unhandled {
        println!("  0x{opcode:04x}  x{count}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_version_line_names_the_version_and_the_platform() {
        let line = version_line();
        assert!(line.starts_with(&format!("obot {VERSION} (")));
        assert!(line.contains(env::consts::ARCH));
    }

    #[test]
    fn the_usage_says_what_the_build_cannot_do() {
        assert!(usage().contains("performs no\nactions yet"));
    }

    #[test]
    fn login_takes_its_defaults() {
        let parsed = LoginArgs::parse(&args(&["--user", "ann"])).unwrap();
        assert_eq!(
            parsed,
            LoginArgs {
                addr: "127.0.0.1:15779".to_owned(),
                user: "ann".to_owned(),
                character: None,
                register: false,
                stay: Duration::from_secs(10),
                timeout: Duration::from_secs(10),
            }
        );
    }

    #[test]
    fn login_reads_every_option() {
        let parsed = LoginArgs::parse(&args(&[
            "--addr",
            "example.test:1",
            "--user",
            "ann",
            "--character",
            "Bo",
            "--register",
            "--stay",
            "3",
            "--timeout",
            "4",
        ]))
        .unwrap();
        assert_eq!(parsed.addr, "example.test:1");
        assert_eq!(parsed.character.as_deref(), Some("Bo"));
        assert!(parsed.register);
        assert_eq!(parsed.stay, Duration::from_secs(3));
        assert_eq!(parsed.timeout, Duration::from_secs(4));
    }

    #[test]
    fn login_refuses_what_it_cannot_use() {
        assert!(LoginArgs::parse(&args(&[])).is_err());
        assert!(LoginArgs::parse(&args(&["--user"])).is_err());
        assert!(LoginArgs::parse(&args(&["--user", "ann", "--stay", "soon"])).is_err());
        assert!(LoginArgs::parse(&args(&["--user", "ann", "--timeout", "0"])).is_err());
        assert!(LoginArgs::parse(&args(&["--user", "ann", "--bogus"])).is_err());
        let err = LoginArgs::parse(&args(&["--user", "ann", "--password", "x"])).unwrap_err();
        assert!(err.contains("not taken from the command line"));
    }
}
