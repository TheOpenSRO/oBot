//! `obot`: oBot's command-line program.
//!
//! For now it reports what was built. It becomes the headless host for the
//! engine (the clientless link and the local API) as those land;
//! docs/ARCHITECTURE.md has the order.

use std::env;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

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
         usage: obot [command]\n\n\
         commands:\n  \
         version   print the version and the platform it was built for\n  \
         help      print this text\n\n\
         This build carries the engine and the frame codec.\n\
         It cannot connect to a game yet.",
        version_line()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_line_names_the_version_and_the_platform() {
        let line = version_line();
        assert!(line.starts_with(&format!("obot {VERSION} (")));
        assert!(line.contains(env::consts::ARCH));
    }

    #[test]
    fn the_usage_does_not_promise_a_connection() {
        assert!(usage().contains("cannot connect to a game yet"));
    }
}
