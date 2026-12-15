//! oBot's clientless link: a character played over OpenSRO's wire, with no
//! game client.
//!
//! - [`messages`]: the payloads of the messages this link speaks, each
//!   written from OpenSRO's server code (`server/internal/session`), which
//!   is named beside every layout.
//! - [`Session`]: a connection up to the character list: register, log in,
//!   list characters, enter the world.
//! - [`ClientlessLink`]: what entering the world returns, a
//!   [`obot_core::GameLink`] for the engine.
//!
//! What it does today: reach the world and report the entry and the
//! character's own id. It does not see the other players yet: OpenSRO's
//! server sends those in view after the entry, as group spawns
//! (`world.go`), which this link does not read. It performs no actions
//! yet, and it counts every message it does not understand
//! ([`ClientlessLink::unhandled`]) so the next ones to add are visible.

pub mod codec;
pub mod messages;
mod session;

pub use session::{ClientError, ClientlessLink, Session};
