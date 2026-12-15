//! oBot inside an OpenSRO client's own process: the game's built-in bot.
//!
//! The game loads this library as a Godot extension. It holds the same
//! engine, behaviours and link as the `obot` program; only the way the
//! frames travel differs. The client hands the library every game frame it
//! receives and carries out the requests the library gives back, exactly
//! as its bot bridge does for a program beside it (OpenSRO's
//! `docs/protocol/bot_bridge.md`), with no socket between the two.
//!
//! - [`host`]: the bot as bytes in and bytes out. No Godot in it, so it is
//!   what the tests run.
//! - `gd`: the class the game's scripts see, a thin layer over [`host`].
//!
//! This is the one crate of the workspace that is not free of `unsafe`:
//! Godot's binding makes a library's entry point an `unsafe impl`, because
//! the engine calls it across the C boundary. That `impl` is the only
//! place (`entry`); the crate denies `unsafe` everywhere else.

mod entry;
mod gd;
pub mod host;

/// The number of the interface between the game's scripts and this
/// library. The game refuses a library whose number is not the one it was
/// written for.
pub const API: i64 = 1;
