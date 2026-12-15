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
//! - [`movement`] and [`frame`]: the movement messages, and the conversion
//!   between the frame the server names and the regions the wire addresses.
//!
//! What it does today: reach the world, report the entry and the
//! character's own id, walk the character to a point and stop it. It does
//! not see the other bodies yet: OpenSRO's server sends those in view after
//! the entry, as group spawns (`world.go`), which this link does not read.
//! It counts every message it does not understand
//! ([`ClientlessLink::unhandled`]) so the next ones to add are visible.
//!
//! What a walk does not tell it: OpenSRO's server says nothing when a walk
//! arrives, and this link does not know the character's speed yet, so it
//! cannot say when the character is there. A stop request makes the server
//! say where it has the character.

pub mod codec;
pub mod frame;
pub mod messages;
pub mod movement;
mod session;

pub use session::{ClientError, ClientlessLink, Session};
