//! The thread that talks to the bot's API, so that the window never waits
//! on the network. It takes commands and sends news; it holds the only
//! connection.

use std::sync::mpsc::{Receiver, Sender};
use std::thread;

use obot_api::pb;
use obot_api::words::refusal_words;
use obot_api::{Client, Token};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tonic::Streaming;

use crate::model::{Link, Update};

/// What the window asks of the worker.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Connect to the API at this address with this token.
    Connect {
        /// The address, host and port.
        addr: String,
        /// The token. It goes nowhere but into the requests.
        token: String,
    },
    /// Drop the connection.
    Disconnect,
    /// Let the bot act by itself.
    Start,
    /// Stop the bot acting by itself.
    Stop,
    /// Have the character do one thing.
    Act(pb::ActRequest),
    /// Ask the bot's path finder to travel or cancel a journey.
    Travel(pb::TravelRequest),
}

/// The window's end of the worker.
pub struct Worker {
    commands: UnboundedSender<Command>,
    /// News, in the order it came.
    pub updates: Receiver<Update>,
}

impl Worker {
    /// Asks something of the worker. A worker that is gone is not asked.
    pub fn ask(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

struct Session {
    client: Client,
    events: Streaming<pb::Event>,
}

/// Connects, reads everything once and opens the stream of events.
async fn open(addr: &str, token: &str, news: &Sender<Update>) -> Result<Session, String> {
    let token = Token::new(token)?;
    let mut client = obot_api::connect(addr, &token).await?;
    let failed = |status: tonic::Status| refusal_words(&status);
    let status = client
        .get_status(pb::GetStatusRequest {})
        .await
        .map_err(failed)?;
    let bag = client
        .get_inventory(pb::GetInventoryRequest {})
        .await
        .map_err(failed)?;
    let bodies = client
        .list_entities(pb::ListEntitiesRequest {})
        .await
        .map_err(failed)?;
    let events = client
        .watch_events(pb::WatchEventsRequest {})
        .await
        .map_err(failed)?
        .into_inner();
    let _ = news.send(Update::Status(status.into_inner()));
    let _ = news.send(Update::Inventory(bag.into_inner()));
    let _ = news.send(Update::Entities(bodies.into_inner().entities));
    Ok(Session { client, events })
}

/// The next event of the stream, or never when there is no stream.
// The error is the API library's own, as large as it is.
#[allow(clippy::result_large_err)]
async fn next(session: &mut Option<Session>) -> Result<Option<pb::Event>, tonic::Status> {
    match session {
        Some(session) => session.events.message().await,
        None => std::future::pending().await,
    }
}

async fn run(mut commands: UnboundedReceiver<Command>, news: Sender<Update>, wake: impl Fn()) {
    let mut session: Option<Session> = None;
    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break };
                match command {
                    Command::Connect { addr, token } => {
                        session = None;
                        let _ = news.send(Update::Link(Link::Connecting));
                        wake();
                        match open(&addr, &token, &news).await {
                            Ok(opened) => {
                                session = Some(opened);
                                let _ = news.send(Update::Link(Link::Connected));
                            }
                            Err(why) => {
                                let _ = news.send(Update::Link(Link::Lost(why)));
                            }
                        }
                    }
                    Command::Disconnect => {
                        session = None;
                        let _ = news.send(Update::Link(Link::Idle));
                    }
                    Command::Start | Command::Stop | Command::Act(_) | Command::Travel(_) => {
                        let Some(open) = session.as_mut() else { continue };
                        let answer = match command {
                            Command::Start => open
                                .client
                                .start(pb::StartRequest {})
                                .await
                                .map(|status| Some(status.into_inner())),
                            Command::Stop => open
                                .client
                                .stop(pb::StopRequest {})
                                .await
                                .map(|status| Some(status.into_inner())),
                            Command::Act(request) => open.client.act(request).await.map(|_| None),
                            Command::Travel(request) => open.client.travel(request).await.map(|reply| {
                                let _ = news.send(Update::Note(reply.into_inner().said));
                                None
                            }),
                            Command::Connect { .. } | Command::Disconnect => Ok(None),
                        };
                        match answer {
                            Ok(Some(status)) => {
                                let _ = news.send(Update::Status(status));
                            }
                            Ok(None) => {}
                            Err(status) => {
                                let _ = news.send(Update::Note(refusal_words(&status)));
                            }
                        }
                    }
                }
            }
            event = next(&mut session) => {
                match event {
                    Ok(Some(event)) => {
                        let _ = news.send(Update::Event(event));
                    }
                    Ok(None) => {
                        session = None;
                        let _ = news.send(Update::Link(Link::Lost("the bot ended".to_owned())));
                    }
                    Err(status) => {
                        session = None;
                        let _ = news.send(Update::Link(Link::Lost(refusal_words(&status))));
                    }
                }
            }
        }
        wake();
    }
}

/// Starts the worker. `wake` is called after every piece of news, from
/// the worker's thread, so that the window draws again.
pub fn spawn(wake: impl Fn() + Send + 'static) -> Result<Worker, String> {
    let (commands, taken) = unbounded_channel();
    let (news, updates) = std::sync::mpsc::channel();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("the app's worker could not start: {e}"))?;
    thread::Builder::new()
        .name("obot-api".to_owned())
        .spawn(move || runtime.block_on(run(taken, news, wake)))
        .map_err(|e| format!("the app's worker could not start: {e}"))?;
    Ok(Worker { commands, updates })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn says_why_it_could_not_connect() {
        let worker = spawn(|| {}).unwrap();
        // A token too short to be one is refused before anything is sent.
        worker.ask(Command::Connect {
            addr: "127.0.0.1:1".to_owned(),
            token: "short".to_owned(),
        });
        let wait = Duration::from_secs(10);
        assert_eq!(
            worker.updates.recv_timeout(wait),
            Ok(Update::Link(Link::Connecting))
        );
        let Ok(Update::Link(Link::Lost(why))) = worker.updates.recv_timeout(wait) else {
            panic!("no refusal");
        };
        assert!(!why.contains("short"), "{why}");
        // Nothing listens there.
        worker.ask(Command::Connect {
            addr: "127.0.0.1:1".to_owned(),
            token: "a-token-of-enough-letters".to_owned(),
        });
        assert_eq!(
            worker.updates.recv_timeout(wait),
            Ok(Update::Link(Link::Connecting))
        );
        let Ok(Update::Link(Link::Lost(why))) = worker.updates.recv_timeout(wait) else {
            panic!("no refusal");
        };
        assert!(why.contains("could not be reached"), "{why}");
        assert!(!why.contains("a-token"), "{why}");
        // Without a connection an action is not sent and nothing is said.
        worker.ask(Command::Start);
        worker.ask(Command::Disconnect);
        assert_eq!(
            worker.updates.recv_timeout(wait),
            Ok(Update::Link(Link::Idle))
        );
    }
}
