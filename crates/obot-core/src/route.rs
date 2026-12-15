//! Walking a route: a list of points the character follows, one after the
//! other, from where the game put it to where it should be.
//!
//! The route is walked after the character was put somewhere: at its
//! arrival in the world, after a return scroll, after a death. It is
//! joined at the point nearest to the character, when that point is near
//! enough, and followed to its end. While it is walked the behaviours
//! below it do not act, so the character does not stop to fight.
//!
//! The distances and waits here are oBot's own choices.

use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent};
use crate::world::{Position, World};

/// How near the character must be to a point of the route to join it.
pub const JOIN_WITHIN: f32 = 150.0;

/// How near a point counts as reached.
pub const REACHED: f32 = 8.0;

/// How long to wait before asking a walk again that the world does not
/// show.
const WALK_RETRY: Duration = Duration::from_secs(5);

/// How long the character may come no nearer to a point before the route
/// is given up.
pub const STUCK_AFTER: Duration = Duration::from_secs(30);

/// A point of a route, on the ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Waypoint {
    /// Its x.
    pub x: f32,
    /// Its z.
    pub z: f32,
}

/// The route behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Route {
    points: Vec<Waypoint>,
    /// The character was put somewhere and the route was not looked at
    /// since.
    placed: bool,
    /// The point being walked to.
    next: Option<usize>,
    asked_at: Option<Duration>,
    /// The nearest the character came to the point, and when.
    best: Option<(f32, Duration)>,
    walked: u32,
    given_up: u32,
}

fn flat_distance(a: Position, to: Waypoint) -> f32 {
    ((a.x - to.x).powi(2) + (a.z - to.z).powi(2)).sqrt()
}

impl Route {
    /// A route through these points, in this order.
    pub fn new(points: impl IntoIterator<Item = Waypoint>) -> Self {
        Route {
            points: points.into_iter().collect(),
            ..Route::default()
        }
    }

    /// Whether the route is being walked.
    pub fn walking(&self) -> bool {
        self.next.is_some()
    }

    /// How many times it was walked to its end.
    pub fn walked(&self) -> u32 {
        self.walked
    }

    /// How many times it was given up on the way.
    pub fn given_up(&self) -> u32 {
        self.given_up
    }

    fn stop(&mut self) {
        self.next = None;
        self.asked_at = None;
        self.best = None;
    }
}

impl Behaviour for Route {
    fn name(&self) -> &str {
        "route"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        25
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        if matches!(event, GameEvent::EnteredWorld { .. }) {
            self.placed = true;
            self.stop();
        }
    }

    fn holds_lane(&self) -> bool {
        self.next.is_some()
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        let me = world.position()?;
        if world.health().is_some_and(|h| h.current == 0) {
            self.stop();
            return None;
        }
        if self.placed {
            self.placed = false;
            // Join at the nearest point, the later one when two are as near.
            let nearest = self
                .points
                .iter()
                .enumerate()
                .map(|(i, p)| (i, flat_distance(me, *p)))
                .fold(None, |best: Option<(usize, f32)>, (i, d)| match best {
                    Some((_, least)) if d > least => best,
                    _ => Some((i, d)),
                });
            self.next = nearest
                .filter(|(_, distance)| *distance <= JOIN_WITHIN)
                .map(|(i, _)| i);
        }
        loop {
            let index = self.next?;
            let Some(point) = self.points.get(index).copied() else {
                self.walked += 1;
                self.stop();
                return None;
            };
            let distance = flat_distance(me, point);
            if distance <= REACHED {
                self.next = Some(index + 1);
                self.asked_at = None;
                self.best = None;
                continue;
            }
            match self.best {
                Some((least, at)) if distance >= least - 1.0 => {
                    if now.saturating_sub(at) >= STUCK_AFTER {
                        self.given_up += 1;
                        self.stop();
                        return None;
                    }
                }
                _ => self.best = Some((distance, now)),
            }
            let shown = world
                .destination()
                .is_some_and(|d| flat_distance(d, point) <= 1.0);
            let due = self
                .asked_at
                .is_none_or(|at| !shown && now.saturating_sub(at) >= WALK_RETRY);
            if !due {
                return None;
            }
            self.asked_at = Some(now);
            return Some(Action::MoveTo(Position {
                x: point.x,
                y: me.y,
                z: point.z,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Gauge;

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    fn at(x: f32, z: f32) -> Position {
        Position { x, y: 3.0, z }
    }

    fn entered(x: f32, z: f32) -> GameEvent {
        GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: String::new(),
            position: at(x, z),
        }
    }

    fn tell(world: &mut World, route: &mut Route, event: GameEvent) {
        world.apply(&event);
        route.on_event(world, &event);
    }

    fn route() -> Route {
        Route::new([
            Waypoint { x: 0.0, z: 0.0 },
            Waypoint { x: 100.0, z: 0.0 },
            Waypoint { x: 100.0, z: 100.0 },
        ])
    }

    fn walk_to(x: f32, z: f32) -> Option<Action> {
        Some(Action::MoveTo(at(x, z)))
    }

    #[test]
    fn walks_its_points_in_order_from_where_the_character_was_put() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(3.0, 4.0));
        // The first point is reached already: on to the second.
        assert_eq!(route.decide(&world, secs(0.0)), walk_to(100.0, 0.0));
        assert!(route.holds_lane());
        // Asked once while nothing says otherwise for a while.
        assert_eq!(route.decide(&world, secs(1.0)), None);
        tell(
            &mut world,
            &mut route,
            GameEvent::SelfMoved {
                position: at(95.0, 0.0),
            },
        );
        assert_eq!(route.decide(&world, secs(2.0)), walk_to(100.0, 100.0));
        tell(
            &mut world,
            &mut route,
            GameEvent::SelfMoved {
                position: at(100.0, 97.0),
            },
        );
        assert_eq!(route.decide(&world, secs(3.0)), None);
        assert!(!route.holds_lane());
        assert_eq!(route.walked(), 1);
        // Walked: it stays out of the way until the character is put
        // somewhere again.
        assert_eq!(route.decide(&world, secs(4.0)), None);
    }

    #[test]
    fn joins_at_the_nearest_point() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(120.0, 20.0));
        assert_eq!(route.decide(&world, secs(0.0)), walk_to(100.0, 0.0));
    }

    #[test]
    fn stays_out_of_the_way_far_from_the_route() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(900.0, 900.0));
        assert_eq!(route.decide(&world, secs(0.0)), None);
        assert!(!route.holds_lane());
    }

    #[test]
    fn asks_again_and_gives_up_when_the_character_comes_no_nearer() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(50.0, 0.0));
        // As near to the first point as to the second: the later one.
        assert_eq!(route.decide(&world, secs(0.0)), walk_to(100.0, 0.0));
        assert_eq!(route.decide(&world, secs(4.9)), None);
        assert_eq!(route.decide(&world, secs(5.0)), walk_to(100.0, 0.0));
        assert_eq!(route.decide(&world, secs(29.0)), walk_to(100.0, 0.0));
        assert!(route.holds_lane());
        assert_eq!(route.decide(&world, secs(30.0)), None);
        assert!(!route.holds_lane());
        assert_eq!(route.given_up(), 1);
    }

    #[test]
    fn the_dead_do_not_walk() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(0.0, 0.0));
        let dead = GameEvent::Health(Gauge {
            current: 0,
            max: 100,
        });
        tell(&mut world, &mut route, dead);
        assert_eq!(route.decide(&world, secs(0.0)), None);
        assert!(!route.holds_lane());
    }
}
