//! oBot's API, `obot.v1`: the schema, a gRPC server for one bot, and a
//! client.
//!
//! The server and the client are the `rpc` feature, which is on unless it
//! is turned off. Without it the crate is the schema's messages, their
//! conversions and their wording: what a plugin compiled to WebAssembly
//! is built against.
//!
//! The bot runs on a thread of its own and the server on others. Between
//! them is a [`Hub`]: the bot's side, a [`Pump`], puts what the bot knows
//! and what happens into it after each step and takes the requests out
//! before the next; the server answers from it.
//!
//! ```text
//! let (hub, mut pump) = obot_api::hub();
//! pump.attach(&mut bot);
//! // on the server's runtime: obot_api::serve(listener, hub, token, shutdown)
//! loop {
//!     pump.before_step(&mut bot);
//!     let report = bot.step(now)?;
//!     pump.after_step(&bot, &report, now);
//! }
//! ```
//!
//! Every call needs the bot's [`Token`]. Not built yet: TLS, so the
//! programs serve on the loopback address only, and gRPC-Web.

#[cfg(feature = "rpc")]
pub mod client;
pub mod convert;
#[cfg(feature = "rpc")]
pub mod hub;
#[cfg(feature = "rpc")]
pub mod server;
#[cfg(feature = "rpc")]
pub mod token;
pub mod words;

/// The schema, as generated code.
#[allow(missing_docs, clippy::all, rustdoc::all)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/obot.v1.rs"));
}

#[cfg(feature = "rpc")]
pub use client::{connect, connect_tls, Client};
pub use convert::Destination;
#[cfg(feature = "rpc")]
pub use hub::{hub, Hub, Pump};
#[cfg(feature = "rpc")]
pub use server::{serve, serve_tls};
#[cfg(feature = "rpc")]
pub use token::Token;

/// The address the API is served on when none is given. The port is
/// oBot's own choice.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:15780";

/// The environment variable the programs read the API's token from.
pub const TOKEN_VAR: &str = "OBOT_API_TOKEN";
