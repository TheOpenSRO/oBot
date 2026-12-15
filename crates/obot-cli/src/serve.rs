//! `obot serve`: run a bot from a profile file and serve its API.

use std::env;
use std::net::SocketAddr;
use std::thread;
use std::time::{Duration, Instant};

use obot_api::{Token, DEFAULT_LISTEN};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::read_password;
use crate::run::{ProfileArgs, STEP};

/// The environment variable the API's token is read from.
pub(crate) const TOKEN_VAR: &str = "OBOT_API_TOKEN";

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

/// Runs the bot of a profile and serves its API until the stay is over,
/// or until the connection to the game ends.
pub(crate) fn serve(args: &[String]) -> Result<(), String> {
    let args = ProfileArgs::parse(args, &["--listen"], &["--stopped"])?;
    let addr = listen_addr(args.value("--listen").unwrap_or(DEFAULT_LISTEN))?;
    let token = token()?;
    let password = read_password()?;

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

    let (mut bot, notes) = obot_app::enter(&args.profile, &password, args.timeout)?;
    for note in notes {
        println!("{note}");
    }
    let (hub, mut pump) = obot_api::hub();
    pump.attach(&mut bot);
    let (stop, stopped) = oneshot::channel::<()>();
    let server = runtime.spawn(obot_api::serve(listener, hub, token, async {
        let _ = stopped.await;
    }));
    println!("the API is served on {addr}");
    if args.switch("--stopped") {
        println!("the bot waits to be started");
    } else {
        bot.start();
    }

    let start = Instant::now();
    let mut result = loop {
        let now = start.elapsed();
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
        if args.stay.is_some_and(|stay| now >= stay) {
            println!("stayed {:.1} s", now.as_secs_f32());
            break Ok(());
        }
        thread::sleep(STEP);
    };
    if server.is_finished() {
        if let Ok(Err(why)) = runtime.block_on(server) {
            result = Err(why);
        }
    }
    let _ = stop.send(());
    // Watchers still connected do not keep the program open.
    runtime.shutdown_timeout(Duration::from_secs(2));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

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
