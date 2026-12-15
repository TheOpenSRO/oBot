//! One unit of decision making.
//!
//! A behaviour watches the world and, when asked, may propose one action.
//! The engine asks them in priority order. Built-in features (protection,
//! targeting, the walk script, the town loop) and plugins are all
//! behaviours, so a plugin can do anything a built-in feature can.

use std::time::Duration;

use crate::link::{Action, GameEvent};
use crate::world::World;

/// Which of the character's capacities an action uses.
///
/// Actions in different lanes do not get in each other's way, so the engine
/// sends at most one action per lane per step: a potion goes out in the same
/// step as an attack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    /// What the body is doing: walking, attacking, casting, picking up,
    /// talking to an NPC. One at a time.
    Body,
    /// Things done without interrupting the body: potions and pills, chat,
    /// answering an invitation.
    Instant,
}

impl Lane {
    /// Every lane, in the order the engine serves them.
    pub const ALL: [Lane; 2] = [Lane::Instant, Lane::Body];
}

/// One unit of decision making. See the module text.
pub trait Behaviour {
    /// A short, stable name for logs and the UI.
    fn name(&self) -> &str;

    /// The lane this behaviour's actions use.
    fn lane(&self) -> Lane;

    /// Higher goes first within a lane. Behaviours with the same priority
    /// are asked in the order they were added.
    fn priority(&self) -> i32;

    /// Called for every game event, after the world has applied it, whether
    /// or not the bot is running. For behaviours that keep state of their
    /// own.
    fn on_event(&mut self, _world: &World, _event: &GameEvent) {}

    /// Whether the behaviour has work under way that needs its lane even
    /// in a step where it proposes nothing: it is waiting for an answer, or
    /// for a walk it asked for. The engine asks it right after
    /// [`Behaviour::decide`], and while it says yes the behaviours after it
    /// in the lane are not asked, so they cannot send the character
    /// somewhere else in the meantime.
    fn holds_lane(&self) -> bool {
        false
    }

    /// Called once per step while the bot is running, until a behaviour
    /// earlier in the lane's order proposes an action or holds the lane. `now` is the time
    /// since the engine started, as the caller measures it.
    fn decide(&mut self, world: &World, now: Duration) -> Option<Action>;
}
