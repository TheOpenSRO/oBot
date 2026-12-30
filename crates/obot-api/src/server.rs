//! The gRPC server of one bot.

use std::future::Future;
use std::pin::Pin;

use tokio::net::TcpListener;
use tokio_stream::wrappers::{BroadcastStream, TcpListenerStream};
use tokio_stream::{Stream, StreamExt};
use tonic::service::Interceptor;
use tonic::transport::{Identity, Server, ServerTlsConfig};
use tonic::{Request, Response, Status};

use crate::convert;
use crate::hub::{AskError, Command, Hub};
use crate::pb;
use crate::pb::bot_server::{Bot, BotServer};
use crate::Token;

/// Lets through only the calls that carry the token.
#[derive(Clone)]
struct Guard(Token);

#[allow(clippy::result_large_err)]
impl Interceptor for Guard {
    fn call(&mut self, request: Request<()>) -> Result<Request<()>, Status> {
        match request.metadata().get("authorization") {
            Some(value) if self.0.matches(value.as_bytes()) => Ok(request),
            _ => Err(Status::unauthenticated("the call needs the bot's token")),
        }
    }
}

struct Service {
    hub: Hub,
}

// The error every handler returns is tonic's, and its size is tonic's.
#[allow(clippy::result_large_err)]
impl Service {
    async fn ask(&self, command: Command) -> Result<String, Status> {
        self.hub.ask(command).await.map_err(|e| match e {
            AskError::Gone => Status::unavailable("the bot did not answer"),
            AskError::Refused(why) => Status::failed_precondition(why),
        })
    }
}

#[tonic::async_trait]
impl Bot for Service {
    async fn get_status(
        &self,
        _: Request<pb::GetStatusRequest>,
    ) -> Result<Response<pb::Status>, Status> {
        Ok(Response::new(self.hub.status()))
    }

    async fn start(&self, _: Request<pb::StartRequest>) -> Result<Response<pb::Status>, Status> {
        self.ask(Command::Start).await?;
        Ok(Response::new(self.hub.status()))
    }

    async fn stop(&self, _: Request<pb::StopRequest>) -> Result<Response<pb::Status>, Status> {
        self.ask(Command::Stop).await?;
        Ok(Response::new(self.hub.status()))
    }

    async fn get_inventory(
        &self,
        _: Request<pb::GetInventoryRequest>,
    ) -> Result<Response<pb::Inventory>, Status> {
        Ok(Response::new(self.hub.inventory()))
    }

    async fn list_entities(
        &self,
        _: Request<pb::ListEntitiesRequest>,
    ) -> Result<Response<pb::Entities>, Status> {
        Ok(Response::new(pb::Entities {
            entities: self.hub.entities(),
        }))
    }

    async fn act(
        &self,
        request: Request<pb::ActRequest>,
    ) -> Result<Response<pb::ActResponse>, Status> {
        let action = convert::action_from(request.get_ref()).map_err(Status::invalid_argument)?;
        self.ask(Command::Act(action)).await?;
        Ok(Response::new(pb::ActResponse {}))
    }

    async fn travel(
        &self,
        request: Request<pb::TravelRequest>,
    ) -> Result<Response<pb::TravelResponse>, Status> {
        let to = convert::destination_from(request.get_ref()).map_err(Status::invalid_argument)?;
        let said = self.ask(Command::Travel(to)).await?;
        Ok(Response::new(pb::TravelResponse { said }))
    }

    type WatchEventsStream = Pin<Box<dyn Stream<Item = Result<pb::Event, Status>> + Send>>;

    async fn watch_events(
        &self,
        _: Request<pb::WatchEventsRequest>,
    ) -> Result<Response<Self::WatchEventsStream>, Status> {
        // A watcher that fell behind loses the oldest events; the gap in
        // their numbers tells it.
        let events =
            BroadcastStream::new(self.hub.subscribe()).filter_map(|event| event.ok().map(Ok));
        Ok(Response::new(Box::pin(events)))
    }
}

/// Serves one bot's API on `listener` until `shutdown` is done. Calls
/// without `token` are refused.
///
/// The connection is not encrypted: serve on the loopback address, or use
/// [`serve_tls`].
pub async fn serve(
    listener: TcpListener,
    hub: Hub,
    token: Token,
    shutdown: impl Future<Output = ()>,
) -> Result<(), String> {
    let service = BotServer::with_interceptor(Service { hub }, Guard(token));
    Server::builder()
        .add_service(service)
        .serve_with_incoming_shutdown(TcpListenerStream::new(listener), shutdown)
        .await
        .map_err(|e| format!("the API stopped: {e}"))
}

/// Serves one bot's API over TLS on `listener` until `shutdown` is done.
/// Calls without `token` are refused. `cert` is the certificate chain and
/// `key` its private key, both in PEM.
pub async fn serve_tls(
    listener: TcpListener,
    hub: Hub,
    token: Token,
    cert: Vec<u8>,
    key: Vec<u8>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), String> {
    let service = BotServer::with_interceptor(Service { hub }, Guard(token));
    let tls = ServerTlsConfig::new().identity(Identity::from_pem(cert, key));
    Server::builder()
        .tls_config(tls)
        .map_err(|e| format!("the TLS configuration could not be built: {e}"))?
        .add_service(service)
        .serve_with_incoming_shutdown(TcpListenerStream::new(listener), shutdown)
        .await
        .map_err(|e| format!("the API stopped: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use obot_core::link::LoopbackLink;
    use obot_core::{
        Action, Bot as Engine, EntityId, EntityKind, GameEvent, Gauge, ItemStack, Position,
    };
    use std::time::Duration;

    const TOKEN: &str = "a-token-for-the-test";

    /// What a client did, to be checked on the test's thread.
    struct Seen {
        refused: tonic::Code,
        first: pb::Status,
        started: pb::Status,
        bag: pb::Inventory,
        bodies: pb::Entities,
        bad_act: tonic::Code,
        events: Vec<pb::Event>,
    }

    async fn client_run(addr: String) -> Seen {
        let stranger = Token::new("another-token-entirely").unwrap();
        let refused = crate::connect(&addr, &stranger)
            .await
            .unwrap()
            .get_status(pb::GetStatusRequest {})
            .await
            .unwrap_err()
            .code();

        let mut client = crate::connect(&addr, &Token::new(TOKEN).unwrap())
            .await
            .unwrap();
        let first = client
            .get_status(pb::GetStatusRequest {})
            .await
            .unwrap()
            .into_inner();
        let mut watch = client
            .watch_events(pb::WatchEventsRequest {})
            .await
            .unwrap()
            .into_inner();
        let started = client
            .start(pb::StartRequest {})
            .await
            .unwrap()
            .into_inner();
        let bag = client
            .get_inventory(pb::GetInventoryRequest {})
            .await
            .unwrap()
            .into_inner();
        let bodies = client
            .list_entities(pb::ListEntitiesRequest {})
            .await
            .unwrap()
            .into_inner();
        let bad_act = client
            .act(pb::ActRequest { action: None })
            .await
            .unwrap_err()
            .code();
        let walk = Action::MoveTo(Position {
            x: 3.0,
            y: 0.0,
            z: 4.0,
        });
        client.act(convert::action(&walk).unwrap()).await.unwrap();
        // The start is the one thing that happened since the watch began.
        let event = tokio::time::timeout(Duration::from_secs(5), watch.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        Seen {
            refused,
            first,
            started,
            bag,
            bodies,
            bad_act,
            events: vec![event],
        }
    }

    #[test]
    fn serves_a_bot_to_a_client_with_the_token_and_to_no_other() {
        let (hub, mut pump) = crate::hub();
        let mut bot = Engine::new(LoopbackLink::new());
        pump.attach(&mut bot);
        for event in [
            GameEvent::Connected,
            GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: String::new(),
                position: Position {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
            },
            GameEvent::Mana(Gauge {
                current: 5,
                max: 50,
            }),
            GameEvent::Inventory(vec![(
                2,
                ItemStack {
                    item_id: 4,
                    quantity: 20,
                },
            )]),
            GameEvent::EntityAppeared {
                id: EntityId::monster(7),
                kind: EntityKind::Monster,
                position: Position {
                    x: 5.0,
                    y: 0.0,
                    z: 5.0,
                },
            },
        ] {
            bot.link_mut().push_event(event);
        }
        let report = bot.step(Duration::ZERO).unwrap();
        pump.after_step(&bot, &report, Duration::ZERO);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let token = Token::new(TOKEN).unwrap();
        let server = runtime.spawn(serve(listener, hub, token, async {
            let _ = stopped.await;
        }));
        let client = runtime.spawn(client_run(addr));

        let mut ms = 20;
        while !client.is_finished() {
            assert!(ms < 20_000, "the client did not finish");
            let now = Duration::from_millis(ms);
            pump.before_step(&mut bot);
            let report = bot.step(now).unwrap();
            pump.after_step(&bot, &report, now);
            ms += 20;
            std::thread::sleep(Duration::from_millis(2));
        }
        let seen = runtime.block_on(client).unwrap();
        let _ = stop.send(());
        drop(server);
        runtime.shutdown_timeout(Duration::from_secs(2));

        assert_eq!(seen.refused, tonic::Code::Unauthenticated);
        assert!(seen.first.in_world);
        assert_eq!(seen.first.state, i32::from(pb::RunState::Stopped));
        assert_eq!(
            seen.first.mana,
            Some(pb::Gauge {
                current: 5,
                max: 50
            })
        );
        assert_eq!(seen.started.state, i32::from(pb::RunState::Running));
        assert_eq!(
            seen.bag.slots,
            [pb::InventorySlot {
                slot: 2,
                item_id: 4,
                quantity: 20
            }]
        );
        assert_eq!(seen.bodies.entities.len(), 1);
        assert_eq!(
            seen.bodies.entities[0].id,
            Some(pb::EntityId {
                space: pb::IdSpace::Monster.into(),
                raw: 7
            })
        );
        assert_eq!(seen.bad_act, tonic::Code::InvalidArgument);
        assert_eq!(
            bot.link().actions(),
            [Action::MoveTo(Position {
                x: 3.0,
                y: 0.0,
                z: 4.0
            })]
        );
        assert!(matches!(
            &seen.events[0].event,
            Some(pb::event::Event::StatusChanged(status))
                if status.state == i32::from(pb::RunState::Running)
        ));
    }

    #[test]
    fn serves_over_tls_to_a_client_that_trusts_the_certificate() {
        let issued = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let cert = issued.cert.pem().into_bytes();
        let key = issued.key_pair.serialize_pem().into_bytes();
        let (hub, _pump) = crate::hub();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let token = Token::new(TOKEN).unwrap();
        let server = runtime.spawn(serve_tls(
            listener,
            hub,
            token.clone(),
            cert.clone(),
            key,
            async {
                let _ = stopped.await;
            },
        ));
        let seen = runtime.block_on(async {
            let mut client = crate::connect_tls(&addr, &token, &cert, Some("localhost"))
                .await
                .unwrap();
            let status = client
                .get_status(pb::GetStatusRequest {})
                .await
                .unwrap()
                .into_inner();
            // A client that does not trust the certificate cannot get in.
            let untrusted = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
                .unwrap()
                .cert
                .pem()
                .into_bytes();
            let stranger = crate::connect_tls(&addr, &token, &untrusted, Some("localhost")).await;
            let refused = match stranger {
                Ok(mut client) => client.get_status(pb::GetStatusRequest {}).await.is_err(),
                Err(_) => true,
            };
            (status, refused)
        });
        let _ = stop.send(());
        drop(server);
        runtime.shutdown_timeout(Duration::from_secs(2));
        // The client that trusts the certificate got its answer.
        assert!(!seen.0.in_world);
        assert!(
            seen.1,
            "a client that does not trust the certificate got in"
        );
    }
}
