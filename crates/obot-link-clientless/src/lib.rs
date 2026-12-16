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
//! - [`spawn`]: the spawn messages, read with the game's tables.
//!
//! What it does today: reach the world, report the entry and the
//! character's own id, walk the character to a point and stop it, and,
//! given the tables of the player's own game files
//! ([`ClientlessLink::set_ref_types`]), see the players and the NPCs in
//! view come and go. It asks the server for the monsters around the
//! character and follows them: where they are, where they walk and how
//! fast, their health, their death ([`monster`]). It attacks a monster and
//! reports every blow and every refusal ([`attack`]). It sees the items on
//! the ground and picks them up ([`ground`]). It keeps the character's own
//! health, mana, gold, level and bag current, and uses an item from the bag
//! ([`own`]). It tells which skills the character knows, learns one and uses
//! one on a monster or on the character itself ([`skill`]). It follows the
//! buffs and the run speeds of the bodies in view, the character's own
//! included ([`buff`]). Pets
//! and every other kind of body are not seen yet. It counts every message it does not understand
//! ([`ClientlessLink::unhandled`]) so the next ones to add are visible.
//!
//! On entering the world it tells the server at once that it is ready to
//! play, which is when the server puts the character in view of others.
//!
//! What a walk does not tell it: OpenSRO's server says nothing when a walk
//! arrives, and this link does not know the character's speed yet, so it
//! cannot say when the character is there. A stop request makes the server
//! say where it has the character.

pub mod attack;
pub mod berserk;
pub mod bot;
pub mod bridge;
pub mod buff;
pub mod chat;
pub mod codec;
pub mod frame;
pub mod ground;
pub mod messages;
pub mod monster;
pub mod movement;
pub mod own;
pub mod party;
pub mod pet;
mod session;
pub mod skill;
pub mod spawn;
pub mod status;
pub mod teleport;
pub mod town;

pub use session::{ClientError, ClientlessLink, Declared, Pipe, Session, SPAWN_PROBLEM_LIMIT};
