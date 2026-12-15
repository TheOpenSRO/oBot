//! What every program that runs a bot shares: reading a profile, reading
//! the player's game files, and setting a bot up from the two.
//!
//! - [`profile`]: the profile file.
//! - [`tables`]: the tables of the player's own game files.
//! - [`setup`]: from a profile to behaviours, and to a bot in the world.
//! - [`plugins`]: loading the plugins a profile names.
//! - [`device`]: the device id a bot tells the server.

pub mod device;
pub mod map;
pub mod plugins;
pub mod profile;
pub mod setup;
pub mod tables;

pub use profile::Profile;
pub use setup::{behaviours, enter, Setup};
pub use tables::Tables;
