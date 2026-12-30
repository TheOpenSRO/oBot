//! oBot's engine.
//!
//! The engine knows nothing about sockets, windows or Godot. It sees the game
//! through one seam, [`GameLink`]: events come in, actions go out. Three
//! links are planned (docs/ARCHITECTURE.md): embedded in the OpenSRO client,
//! attached to a running client, and clientless. Every one of them drives
//! this same engine, which is what keeps the built-in bot and the desktop bot
//! from drifting apart.
//!
//! - [`link`]: the seam, with a [`link::LoopbackLink`] for tests.
//! - [`world`]: what the bot currently knows about the game.
//! - [`behaviour`]: one unit of decision making (drink a potion, pick a
//!   target, walk the script).
//! - [`hunt`]: the first built-in behaviour, which fights monsters.
//! - [`loot`]: picks up what lies on the ground.
//! - [`protect`]: drinks a potion when health or mana runs low.
//! - [`buffs`]: keeps the character's own buffs up.
//! - [`engine`]: the loop that feeds events to the world and the behaviours
//!   and sends the actions they choose.
//!
//! The engine is deterministic: time is passed in, never read from a clock,
//! so a recorded session replays to the same actions.

pub mod alerts;
pub mod areas;
pub mod behaviour;
pub mod berserk;
pub mod buffs;
pub mod engine;
pub mod gates;
pub mod hunt;
pub mod link;
pub mod loot;
pub mod party;
pub mod pets;
pub mod place;
pub mod polygon;
pub mod protect;
pub mod revive;
pub mod route;
pub mod script;
pub mod time_limit;
pub mod town;
pub mod travel;
pub mod world;

pub use alerts::{Alert, AlertKind, Alerter};
pub use areas::{Areas, NamedArea};
pub use behaviour::{Behaviour, Lane};
pub use berserk::Berserk;
pub use buffs::{Buffs, When};
pub use engine::{Bot, RunState, StepReport};
pub use gates::{GateLink, GatePoint, Gates, Hop, Traveller};
pub use hunt::Hunt;
pub use link::Durability;
pub use link::{
    Action, ChatChannel, GameEvent, GameLink, LinkError, LinkKind, NpcService, PartyLeave,
    PetItemState, PickUpRefusal, RepairRefusal,
};
pub use loot::Loot;
pub use party::{Accept, PartyKeeper};
pub use pets::Pets;
pub use protect::Protect;
pub use revive::Revive;
pub use route::{Finder, Found, Route, WayFinder, Waypoint};
pub use script::{Script, Step};
pub use time_limit::TimeLimit;
pub use town::{Stock, Town};
pub use travel::{Goal, Journey, Orders, Travel};
pub use world::Buff;
pub use world::{
    Entity, EntityId, EntityKind, Gauge, GroundItem, IdSpace, Invitation, ItemStack, Party,
    PartyFlags, PartyMember, Pet, PetKind, Position, World,
};
