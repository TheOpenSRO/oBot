//! The alerts, as a behaviour that never acts: it hears every event and
//! hands what is an alert to whoever shows it.

use obot_core::{Action, Alert, Alerter, Behaviour, GameEvent, Lane, World};
use std::time::Duration;

/// Hands the alerts on as they come.
pub struct Listener {
    alerter: Alerter,
    sink: Box<dyn FnMut(Alert) + Send>,
}

impl Listener {
    /// One that tells what `alerter` takes for alerts to `sink`.
    pub fn new(alerter: Alerter, sink: impl FnMut(Alert) + Send + 'static) -> Self {
        Listener {
            alerter,
            sink: Box::new(sink),
        }
    }

    /// One that prints them, "alert: " before each.
    pub fn printing(alerter: Alerter) -> Self {
        Listener::new(alerter, |alert| println!("alert: {}", alert.text))
    }
}

impl Behaviour for Listener {
    fn name(&self) -> &str {
        "alerts"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        0
    }

    fn on_event(&mut self, world: &World, event: &GameEvent) {
        if let Some(alert) = self.alerter.hear(world, event) {
            (self.sink)(alert);
        }
    }

    fn decide(&mut self, _world: &World, _now: Duration) -> Option<Action> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn hands_on_the_alerts_and_nothing_else() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&heard);
        let mut listener =
            Listener::new(Alerter::new(), move |a| into.lock().unwrap().push(a.text));
        let world = World::new();
        listener.on_event(&world, &GameEvent::Connected);
        listener.on_event(&world, &GameEvent::Disconnected);
        assert_eq!(listener.decide(&world, Duration::ZERO), None);
        assert_eq!(*heard.lock().unwrap(), ["the game was lost: disconnected"]);
    }
}
