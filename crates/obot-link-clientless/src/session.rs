//! The connection: log in, pick a character, enter the world, and from
//! there serve the engine as a [`GameLink`].

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use obot_core::{
    Action, EntityId, EntityKind, GameEvent, GameLink, Gauge, LinkError, LinkKind, Position,
};
use obot_wire::{Frame, FrameReader, WireError};

use crate::codec::CodecError;
use crate::frame::{wire_angle_toward, Frame as WorldFrame};
use crate::messages::{self, op, LobbyCharacter, LobbyRequest, LobbyResult, OkReason};
use crate::movement::{self, MoveEcho, MoveStop, Movement, Source};

/// Why a step of the login failed.
#[derive(Debug)]
pub enum ClientError {
    /// The address did not resolve to anything.
    NoAddress,
    /// The socket failed.
    Io(io::Error),
    /// The server closed the connection.
    Closed,
    /// No answer arrived in time.
    Timeout {
        /// The opcode that was awaited.
        awaiting: u16,
    },
    /// The byte stream was not valid framing.
    Wire(WireError),
    /// A payload did not match its layout.
    Codec {
        /// The message's opcode.
        opcode: u16,
        /// What was wrong.
        error: CodecError,
    },
    /// The server said no, in words.
    Refused {
        /// The step that was refused.
        step: &'static str,
        /// The server's reason.
        reason: String,
    },
    /// The server said no, with a lobby code.
    RefusedCode {
        /// The step that was refused.
        step: &'static str,
        /// The code.
        code: u16,
    },
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::NoAddress => f.write_str("the address did not resolve"),
            ClientError::Io(e) => write!(f, "connection error: {e}"),
            ClientError::Closed => f.write_str("the server closed the connection"),
            ClientError::Timeout { awaiting } => {
                write!(f, "no answer in time (waiting for 0x{awaiting:04x})")
            }
            ClientError::Wire(e) => write!(f, "{e}"),
            ClientError::Codec { opcode, error } => {
                write!(f, "message 0x{opcode:04x}: {error}")
            }
            ClientError::Refused { step, reason } => write!(f, "{step} refused: {reason}"),
            ClientError::RefusedCode { step, code } => {
                write!(f, "{step} refused with code 0x{code:04x}")?;
                if let Some(text) = messages::lobby_code_text(*code) {
                    write!(f, " ({text})")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ClientError {}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        ClientError::Io(e)
    }
}

fn codec(opcode: u16) -> impl Fn(CodecError) -> ClientError {
    move |error| ClientError::Codec { opcode, error }
}

/// A connection that has not entered the world yet.
///
/// The steps are the ones OpenSRO's own client takes: log in, ask the lobby
/// for the characters, start one. Each waits for its answer for at most the
/// session's timeout.
pub struct Session {
    stream: TcpStream,
    reader: FrameReader,
    /// Frames that arrived while another opcode was awaited, oldest first.
    /// Nothing is thrown away: the link reads them once in the world.
    backlog: VecDeque<Frame>,
    timeout: Duration,
}

impl Session {
    /// Connects to an OpenSRO server. `timeout` bounds the connection
    /// attempt and every later wait for an answer.
    pub fn connect(addr: impl ToSocketAddrs, timeout: Duration) -> Result<Self, ClientError> {
        let mut last = None;
        for candidate in addr.to_socket_addrs()? {
            match TcpStream::connect_timeout(&candidate, timeout) {
                Ok(stream) => {
                    stream.set_nodelay(true)?;
                    return Ok(Session {
                        stream,
                        reader: FrameReader::new(),
                        backlog: VecDeque::new(),
                        timeout,
                    });
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.map_or(ClientError::NoAddress, ClientError::Io))
    }

    fn send(&mut self, opcode: u16, data: Vec<u8>) -> Result<(), ClientError> {
        let bytes = Frame { opcode, data }.encode().map_err(ClientError::Wire)?;
        self.stream.write_all(&bytes)?;
        Ok(())
    }

    /// Reads until a frame with `opcode` arrives. Other frames are kept, in
    /// order, for the link.
    fn wait_for(&mut self, opcode: u16) -> Result<Frame, ClientError> {
        let deadline = Instant::now() + self.timeout;
        let mut buf = [0u8; 4096];
        loop {
            while let Some(frame) = self.reader.next_frame().map_err(ClientError::Wire)? {
                if frame.opcode == opcode {
                    return Ok(frame);
                }
                self.backlog.push_back(frame);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ClientError::Timeout { awaiting: opcode });
            }
            self.stream.set_read_timeout(Some(left))?;
            match self.stream.read(&mut buf) {
                Ok(0) => return Err(ClientError::Closed),
                Ok(n) => self.reader.push(&buf[..n]),
                // A read timeout is WouldBlock on Unix and TimedOut on Windows.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(ClientError::Io(e)),
            }
        }
    }

    fn ok_reason(
        &mut self,
        step: &'static str,
        request: u16,
        answer: u16,
        username: &str,
        password: &str,
    ) -> Result<(), ClientError> {
        let payload = messages::credentials(username, password).map_err(codec(request))?;
        self.send(request, payload)?;
        let frame = self.wait_for(answer)?;
        let result = OkReason::decode(&frame.data).map_err(codec(answer))?;
        if result.ok {
            Ok(())
        } else {
            Err(ClientError::Refused {
                step,
                reason: result.reason,
            })
        }
    }

    /// Creates an account. OpenSRO's own servers allow this from the login
    /// screen.
    pub fn register(&mut self, username: &str, password: &str) -> Result<(), ClientError> {
        self.ok_reason(
            "registration",
            op::REGISTER,
            op::REGISTER_RESULT,
            username,
            password,
        )
    }

    /// Logs in.
    pub fn login(&mut self, username: &str, password: &str) -> Result<(), ClientError> {
        self.ok_reason("login", op::LOGIN, op::LOGIN_RESULT, username, password)
    }

    /// Sends a lobby request and returns the characters its answer lists
    /// (none, unless the request was a list).
    pub fn lobby(&mut self, request: &LobbyRequest) -> Result<Vec<LobbyCharacter>, ClientError> {
        let payload = request.encode().map_err(codec(op::LOBBY))?;
        self.send(op::LOBBY, payload)?;
        let frame = self.wait_for(op::LOBBY_RESULT)?;
        let result = LobbyResult::decode(&frame.data).map_err(codec(op::LOBBY_RESULT))?;
        result.outcome.map_err(|code| ClientError::RefusedCode {
            step: "the lobby request",
            code,
        })
    }

    /// The account's characters.
    pub fn characters(&mut self) -> Result<Vec<LobbyCharacter>, ClientError> {
        self.lobby(&LobbyRequest::List)
    }

    /// Starts the named character and waits for it to be in the world.
    pub fn enter_world(mut self, character: &str) -> Result<ClientlessLink, ClientError> {
        let payload = messages::start(character).map_err(codec(op::START))?;
        self.send(op::START, payload)?;

        let frame = self.wait_for(op::START_RESULT)?;
        messages::decode_start_result(&frame.data)
            .map_err(codec(op::START_RESULT))?
            .map_err(|code| ClientError::RefusedCode {
                step: "the start",
                code,
            })?;

        let frame = self.wait_for(op::ENTER_WORLD_RESULT)?;
        let entered = messages::decode_enter_world_result(&frame.data)
            .map_err(codec(op::ENTER_WORLD_RESULT))?
            .map_err(|reason| ClientError::Refused {
                step: "entering the world",
                reason,
            })?;

        self.stream.set_read_timeout(None)?;
        self.stream.set_nonblocking(true)?;

        let mut events = VecDeque::new();
        events.push_back(GameEvent::Connected);
        events.push_back(GameEvent::EnteredWorld {
            zone: entered.zone.clone(),
            frame: entered.frame_region.clone(),
            position: Position {
                x: entered.x,
                y: entered.y,
                z: entered.z,
            },
        });
        events.push_back(GameEvent::Health(Gauge {
            current: non_negative(entered.hp),
            max: non_negative(entered.max_hp),
        }));
        for other in &entered.others {
            events.push_back(GameEvent::EntityAppeared {
                id: EntityId(other.character_id),
                kind: EntityKind::Player,
                position: Position {
                    x: other.x,
                    y: other.y,
                    z: other.z,
                },
            });
        }

        Ok(ClientlessLink {
            stream: self.stream,
            reader: self.reader,
            backlog: self.backlog,
            events,
            closed: false,
            unhandled: BTreeMap::new(),
            world_frame: WorldFrame::parse(&entered.frame_region),
            me: None,
            heading: entered.heading,
            entered,
        })
    }
}

/// The server sends health as a signed value; the engine's gauge is
/// unsigned.
fn non_negative(v: i32) -> u32 {
    u32::try_from(v).unwrap_or(0)
}

/// A character in the world over OpenSRO's wire, with no game client.
pub struct ClientlessLink {
    stream: TcpStream,
    reader: FrameReader,
    backlog: VecDeque<Frame>,
    events: VecDeque<GameEvent>,
    closed: bool,
    unhandled: BTreeMap<u16, u64>,
    /// The frame the server named at the entry, when it named one.
    world_frame: Option<WorldFrame>,
    /// The character's id, once the server has sent it.
    me: Option<i64>,
    /// The wire angle the character faces, as far as the link knows: from
    /// the entry, from the direction of the last walk the server took, or
    /// from the last stop.
    heading: Option<u16>,
    entered: messages::Entered,
}

fn decode_failed(opcode: u16) -> impl Fn(CodecError) -> LinkError {
    move |e| LinkError::Failed(format!("message 0x{opcode:04x}: {e}"))
}

impl ClientlessLink {
    /// The arrival the server reported when the character entered.
    pub fn entered(&self) -> &messages::Entered {
        &self.entered
    }

    /// How many messages of each opcode have arrived that this link does
    /// not understand yet, by opcode.
    pub fn unhandled(&self) -> &BTreeMap<u16, u64> {
        &self.unhandled
    }

    /// Whether the connection has ended.
    pub fn closed(&self) -> bool {
        self.closed
    }

    fn translate(&mut self, frame: &Frame) -> Result<(), LinkError> {
        match frame.opcode {
            op::SELF_ID => {
                let id =
                    messages::decode_self_id(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.me = Some(id);
                self.events.push_back(GameEvent::SelfId(EntityId(id)));
            }
            movement::op::ECHO => {
                let echo = MoveEcho::decode(&frame.data).map_err(decode_failed(frame.opcode))?;
                if !self.on_move_echo(&echo) {
                    self.count_unhandled(frame.opcode);
                }
            }
            movement::op::STOP => {
                let stop = MoveStop::decode(&frame.data).map_err(decode_failed(frame.opcode))?;
                if !self.on_move_stop(&stop) {
                    self.count_unhandled(frame.opcode);
                }
            }
            other => self.count_unhandled(other),
        }
        Ok(())
    }

    fn count_unhandled(&mut self, opcode: u16) {
        *self.unhandled.entry(opcode).or_insert(0) += 1;
    }

    /// Whether an object id on the wire is the character's own. A player's
    /// object id is the low 32 bits of its character id (OpenSRO's
    /// `party.go`, `JIDOf`). Before the server has sent the character's id
    /// nothing is the character's own.
    fn is_me(&self, uid: u32) -> bool {
        self.me.is_some_and(|me| me as u32 == uid)
    }

    /// A walk the server took. False when this link cannot place it: no
    /// frame, a dungeon's coordinates, a run along a heading (which has no
    /// destination), or an echo without its source.
    fn on_move_echo(&mut self, echo: &MoveEcho) -> bool {
        let (
            Some(frame),
            Some(Source::Field {
                region: from_region,
                x10,
                y: from_y,
                z10,
            }),
            Movement::Field { region, x, y, z },
        ) = (self.world_frame, echo.source, echo.movement)
        else {
            return false;
        };
        let from = place(
            frame,
            from_region,
            f64::from(x10) / 10.0,
            from_y,
            f64::from(z10) / 10.0,
        );
        let to = place(frame, region, f64::from(x), f32::from(y), f64::from(z));
        if self.is_me(echo.uid) {
            let facing = wire_angle_toward(f64::from(to.x - from.x), f64::from(to.z - from.z));
            if facing.is_some() {
                self.heading = facing;
            }
            self.events.push_back(GameEvent::SelfMoving { from, to });
        } else {
            self.events.push_back(GameEvent::EntityMoving {
                id: EntityId(i64::from(echo.uid)),
                from,
                to,
            });
        }
        true
    }

    /// A body standing at a point. False when this link cannot place it: no
    /// frame, or a dungeon's coordinates.
    fn on_move_stop(&mut self, stop: &MoveStop) -> bool {
        let Some(frame) = self.world_frame else {
            return false;
        };
        if stop.region & movement::REGION_DUNGEON_BIT != 0 {
            return false;
        }
        let position = place(
            frame,
            stop.region,
            f64::from(stop.x),
            stop.y,
            f64::from(stop.z),
        );
        if self.is_me(stop.uid) {
            self.heading = Some(stop.angle);
            self.events.push_back(GameEvent::SelfMoved { position });
        } else {
            self.events.push_back(GameEvent::EntityMoved {
                id: EntityId(i64::from(stop.uid)),
                position,
            });
        }
        true
    }

    /// Writes one frame. The socket is non-blocking for reading; a request
    /// is a few bytes and is written whole.
    fn send(&mut self, opcode: u16, data: Vec<u8>) -> Result<(), LinkError> {
        let bytes = Frame { opcode, data }
            .encode()
            .map_err(|e| LinkError::Failed(e.to_string()))?;
        let written = self
            .stream
            .set_nonblocking(false)
            .and_then(|()| self.stream.write_all(&bytes));
        let restored = self.stream.set_nonblocking(true);
        written.and(restored).map_err(|e| {
            self.close();
            LinkError::Failed(format!("connection error: {e}"))
        })
    }

    /// Translates every whole frame the reader holds.
    fn drain_reader(&mut self) -> Result<(), LinkError> {
        loop {
            match self.reader.next_frame() {
                Ok(Some(frame)) => self.translate(&frame)?,
                Ok(None) => return Ok(()),
                Err(e) => {
                    self.close();
                    return Err(LinkError::Failed(e.to_string()));
                }
            }
        }
    }

    /// Reads what the socket has, without waiting.
    fn pump(&mut self) -> Result<(), LinkError> {
        while let Some(frame) = self.backlog.pop_front() {
            self.translate(&frame)?;
        }
        if self.closed {
            return Ok(());
        }
        // The login's last read can have brought more than the frame it
        // waited for: those frames are already in the reader.
        self.drain_reader()?;
        let mut buf = [0u8; 8192];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    self.close();
                    break;
                }
                Ok(n) => {
                    self.reader.push(&buf[..n]);
                    self.drain_reader()?;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    self.close();
                    break;
                }
            }
        }
        Ok(())
    }

    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.events.push_back(GameEvent::Disconnected);
        }
    }
}

impl GameLink for ClientlessLink {
    fn kind(&self) -> LinkKind {
        LinkKind::Clientless
    }

    fn poll(&mut self) -> Result<Option<GameEvent>, LinkError> {
        if self.events.is_empty() {
            self.pump()?;
        }
        Ok(self.events.pop_front())
    }

    fn act(&mut self, action: Action) -> Result<(), LinkError> {
        if self.closed {
            return Err(LinkError::NotConnected);
        }
        match action {
            Action::MoveTo(to) => {
                let frame = self.world_frame.ok_or_else(|| {
                    LinkError::Failed(
                        "the server named no frame for this zone, so a destination cannot be addressed"
                            .to_owned(),
                    )
                })?;
                let (region, x, z) = frame.to_region_local(f64::from(to.x), f64::from(to.z));
                // The wire carries whole units, truncated, as the game's own
                // client sends them (OpenSRO's destmove.go).
                let payload =
                    movement::destination_request(region, x as i16, to.y as i16, z as i16);
                self.send(movement::op::REQUEST, payload)
            }
            Action::Stop => {
                // The request names the angle to face, and the server turns
                // the character to it: only an angle the link knows is sent.
                let angle = self.heading.ok_or_else(|| {
                    LinkError::Failed(
                        "the character's heading is not known yet, and a stop request must name one"
                            .to_owned(),
                    )
                })?;
                self.send(movement::op::STOP_REQUEST, movement::stop_request(angle))
            }
            // Each further action is added with the message that performs it.
            _ => Err(LinkError::Unsupported),
        }
    }
}

/// A region-local point as a position in `frame`.
fn place(frame: WorldFrame, region: u16, local_x: f64, y: f32, local_z: f64) -> Position {
    let (x, z) = frame.from_region_local(region, local_x, local_z);
    Position {
        x: x as f32,
        y,
        z: z as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::lobby_action;
    use crate::messages::tests::{entered_payload, record};
    use obot_core::Bot;
    use std::net::TcpListener;
    use std::thread;

    const TIMEOUT: Duration = Duration::from_secs(5);

    /// A server that reads one frame and answers it with the frames the
    /// script gives for that opcode, in the script's order.
    struct FakeServer {
        addr: std::net::SocketAddr,
        handle: thread::JoinHandle<Vec<Frame>>,
    }

    fn serve(script: Vec<(u16, Vec<Frame>)>) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            let mut reader = FrameReader::new();
            let mut received = Vec::new();
            let mut buf = [0u8; 1024];
            for (expect, answers) in script {
                let frame = loop {
                    if let Some(frame) = reader.next_frame().unwrap() {
                        break frame;
                    }
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0, "the client hung up before sending 0x{expect:04x}");
                    reader.push(&buf[..n]);
                };
                assert_eq!(frame.opcode, expect);
                received.push(frame);
                for answer in answers {
                    stream.write_all(&answer.encode().unwrap()).unwrap();
                }
            }
            received
        });
        FakeServer { addr, handle }
    }

    fn ok() -> Vec<u8> {
        vec![1, 0, 0]
    }

    fn list_of(names: &[&str]) -> Vec<u8> {
        let mut data = vec![lobby_action::LIST, 1, names.len() as u8];
        for name in names {
            data.extend(record(name, 5));
        }
        data
    }

    /// Every event the link produces until the server hangs up, the
    /// disconnect included.
    fn drain(link: &mut ClientlessLink) -> Vec<GameEvent> {
        let start = Instant::now();
        let mut events = Vec::new();
        while start.elapsed() < TIMEOUT {
            match link.poll().unwrap() {
                Some(GameEvent::Disconnected) => {
                    events.push(GameEvent::Disconnected);
                    return events;
                }
                Some(event) => events.push(event),
                None => thread::sleep(Duration::from_millis(2)),
            }
        }
        panic!("the server did not hang up in time; events so far: {events:?}");
    }

    #[test]
    fn logs_in_lists_and_enters_the_world() {
        let server = serve(vec![
            (op::LOGIN, vec![Frame::new(op::LOGIN_RESULT, ok())]),
            (
                op::LOBBY,
                // A frame the login does not wait for arrives first: it must
                // be kept for the link, not lost.
                vec![
                    Frame::new(0x00D8, vec![9]),
                    Frame::new(op::LOBBY_RESULT, list_of(&["Aran", "Bo"])),
                ],
            ),
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(
                        op::ENTER_WORLD_RESULT,
                        entered_payload(&[(77, "Dana")], Some("1/2")),
                    ),
                    Frame::new(op::SELF_ID, 42i64.to_le_bytes().to_vec()),
                    Frame::new(0x3305, vec![]),
                    Frame::new(0x3305, vec![]),
                ],
            ),
        ]);

        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        session.login("user", "secret").unwrap();
        let characters = session.characters().unwrap();
        assert_eq!(
            characters
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["Aran", "Bo"]
        );
        let link = session.enter_world("Bo").unwrap();
        assert_eq!(link.kind(), LinkKind::Clientless);
        assert_eq!(link.entered().frame_region, "1/2");

        let mut link = link;
        let events = drain(&mut link);
        let here = Position {
            x: 10.5,
            y: 0.0,
            z: -20.25,
        };
        assert_eq!(
            events,
            [
                GameEvent::Connected,
                GameEvent::EnteredWorld {
                    zone: "testzone".to_owned(),
                    frame: "1/2".to_owned(),
                    position: here,
                },
                GameEvent::Health(Gauge {
                    current: 180,
                    max: 200,
                }),
                GameEvent::EntityAppeared {
                    id: EntityId(77),
                    kind: EntityKind::Player,
                    position: Position {
                        x: 1.0,
                        y: 2.0,
                        z: 3.0,
                    },
                },
                GameEvent::SelfId(EntityId(42)),
                GameEvent::Disconnected,
            ]
        );
        assert!(link.closed());

        // What the client sent, byte for byte.
        let received = server.handle.join().unwrap();
        assert_eq!(
            received[0].data,
            [4, 0, b'u', b's', b'e', b'r', 6, 0, b's', b'e', b'c', b'r', b'e', b't']
        );
        assert_eq!(received[1].data, [lobby_action::LIST]);
        assert_eq!(received[2].data, [2, 0, b'B', b'o']);

        // The frames it does not understand were counted, including the one
        // that arrived during the login.
        let unhandled = link.unhandled();
        assert_eq!(unhandled.get(&0x00D8), Some(&1));
        assert_eq!(unhandled.get(&0x3305), Some(&2));
    }

    #[test]
    fn the_engine_builds_its_world_from_the_link() {
        let server = serve(vec![(
            op::START,
            vec![
                Frame::new(op::START_RESULT, vec![1]),
                Frame::new(
                    op::ENTER_WORLD_RESULT,
                    entered_payload(&[(77, "Dana"), (78, "Eli")], Some("1/2")),
                ),
            ],
        )]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let mut events = drain(&mut link);
        assert_eq!(events.pop(), Some(GameEvent::Disconnected));

        // The same events through the engine, without the hang-up.
        let mut loopback = obot_core::link::LoopbackLink::new();
        for event in events {
            loopback.push_event(event);
        }
        let mut bot = Bot::new(loopback);
        assert_eq!(bot.step(Duration::ZERO).unwrap().events, 5);
        let world = bot.world();
        assert!(world.connected() && world.in_world());
        assert_eq!(world.zone(), "testzone");
        assert_eq!(world.frame(), "1/2");
        assert_eq!(world.health().map(|h| h.percent()), Some(90));
        assert_eq!(world.entities().count(), 2);
        assert_eq!(
            world.entity(EntityId(78)).map(|e| e.kind),
            Some(EntityKind::Player)
        );
        server.handle.join().unwrap();
    }

    #[test]
    fn a_refused_login_reports_the_servers_reason() {
        let mut refused = vec![0];
        refused.extend_from_slice(&[14, 0]);
        refused.extend_from_slice(b"wrong password");
        let server = serve(vec![(
            op::LOGIN,
            vec![Frame::new(op::LOGIN_RESULT, refused)],
        )]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        let err = session.login("user", "nope").unwrap_err();
        assert_eq!(err.to_string(), "login refused: wrong password");
        server.handle.join().unwrap();
    }

    #[test]
    fn a_refused_start_reports_the_code_and_its_meaning() {
        let server = serve(vec![(
            op::START,
            vec![Frame::new(op::START_RESULT, vec![2, 0x0b, 0x04])],
        )]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let err = session.enter_world("Nobody").err().unwrap();
        assert_eq!(
            err.to_string(),
            "the start refused with code 0x040b (no such character on this account)"
        );
        server.handle.join().unwrap();
    }

    #[test]
    fn a_refused_entry_reports_the_servers_reason() {
        let mut refused = vec![0];
        refused.extend_from_slice(&[4, 0]);
        refused.extend_from_slice(b"full");
        let server = serve(vec![(
            op::START,
            vec![
                Frame::new(op::START_RESULT, vec![1]),
                Frame::new(op::ENTER_WORLD_RESULT, refused),
            ],
        )]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let err = session.enter_world("Bo").err().unwrap();
        assert_eq!(err.to_string(), "entering the world refused: full");
        server.handle.join().unwrap();
    }

    #[test]
    fn a_server_that_hangs_up_is_reported_as_closed() {
        let server = serve(vec![(op::LOGIN, vec![])]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        let err = session.login("user", "secret").unwrap_err();
        // A hang-up is an orderly close on some systems and a reset on others.
        assert!(
            matches!(err, ClientError::Closed | ClientError::Io(_)),
            "{err}"
        );
        server.handle.join().unwrap();
    }

    #[test]
    fn a_silent_server_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut session = Session::connect(addr, Duration::from_millis(200)).unwrap();
        let (_held, _) = listener.accept().unwrap();
        let err = session.login("user", "secret").unwrap_err();
        assert!(
            matches!(err, ClientError::Timeout { awaiting } if awaiting == op::LOGIN_RESULT),
            "{err}"
        );
    }

    #[test]
    fn walks_and_stops() {
        use crate::movement::tests::{field_echo, stop};
        // The arrival is at 10.5, 0, -20.25 in frame 1/2, with no heading.
        let region = 0x0102;
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                    Frame::new(op::SELF_ID, 42i64.to_le_bytes().to_vec()),
                ],
            ),
            (
                movement::op::REQUEST,
                vec![
                    // Someone else's walk, then the character's own.
                    Frame::new(
                        movement::op::ECHO,
                        field_echo(77, (region, 960, 0, 960), (region, 9700, 5.0, 9500)),
                    ),
                    Frame::new(
                        movement::op::ECHO,
                        field_echo(42, (region, 1012, 3, 1040), (region, 9705, 0.0, 9800)),
                    ),
                ],
            ),
            (
                movement::op::STOP_REQUEST,
                vec![
                    Frame::new(
                        movement::op::STOP,
                        stop(42, region, 1000.0, 1.0, 1030.0, 0x1111),
                    ),
                    Frame::new(movement::op::STOP, stop(77, region, 960.0, 0.0, 960.0, 0)),
                    // Forms this link cannot place: a dungeon's stop.
                    Frame::new(movement::op::STOP, stop(77, 0x8001, 1.0, 2.0, 3.0, 0)),
                ],
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();

        let at = |x, y, z| Position { x, y, z };
        let poll_until = |link: &mut ClientlessLink, want: &dyn Fn(&GameEvent) -> bool| {
            let start = Instant::now();
            let mut seen = Vec::new();
            while start.elapsed() < TIMEOUT {
                match link.poll().unwrap() {
                    Some(event) => {
                        let done = want(&event);
                        seen.push(event);
                        if done {
                            return seen;
                        }
                    }
                    None => thread::sleep(Duration::from_millis(2)),
                }
            }
            panic!("the awaited event did not arrive; seen: {seen:?}");
        };

        // No heading is known before the first walk: a stop cannot be asked.
        poll_until(&mut link, &|e| matches!(e, GameEvent::SelfId(_)));
        assert!(matches!(link.act(Action::Stop), Err(LinkError::Failed(_))));

        link.act(Action::MoveTo(at(52.0, 3.9, -80.0))).unwrap();
        let seen = poll_until(&mut link, &|e| matches!(e, GameEvent::SelfMoving { .. }));
        assert_eq!(
            seen,
            [
                GameEvent::EntityMoving {
                    id: EntityId(77),
                    from: at(10.0, 5.0, 10.0),
                    to: at(0.0, 0.0, 0.0),
                },
                GameEvent::SelfMoving {
                    from: at(10.5, 0.0, -20.0),
                    to: at(52.0, 3.0, -80.0),
                },
            ]
        );

        link.act(Action::Stop).unwrap();
        let mut events = drain(&mut link);
        assert_eq!(events.pop(), Some(GameEvent::Disconnected));
        assert_eq!(
            events,
            [
                GameEvent::SelfMoved {
                    position: at(40.0, 1.0, -70.0),
                },
                GameEvent::EntityMoved {
                    id: EntityId(77),
                    position: at(0.0, 0.0, 0.0),
                },
            ]
        );
        assert_eq!(link.unhandled().get(&movement::op::STOP), Some(&1));

        let received = server.handle.join().unwrap();
        // Region 1/2, local 1012, 3, 1040: the destination's whole units.
        assert_eq!(
            received[1].data,
            [1, 0x02, 0x01, 0xF4, 0x03, 0x03, 0x00, 0x10, 0x04]
        );
        // The stop faces the way the walk went.
        let facing = wire_angle_toward(41.5, -60.0).unwrap();
        assert_eq!(received[2].data, facing.to_le_bytes());
        assert!(matches!(
            link.act(Action::Stop),
            Err(LinkError::NotConnected)
        ));
    }

    #[test]
    fn a_walk_cannot_be_addressed_without_a_frame() {
        let server = serve(vec![(
            op::START,
            vec![
                Frame::new(op::START_RESULT, vec![1]),
                Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], None)),
            ],
        )]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let to = Position {
            x: 1.0,
            y: 0.0,
            z: 1.0,
        };
        assert!(matches!(
            link.act(Action::MoveTo(to)),
            Err(LinkError::Failed(_) | LinkError::NotConnected)
        ));
        server.handle.join().unwrap();
    }

    #[test]
    fn other_actions_are_not_supported_yet() {
        let server = serve(vec![(
            op::START,
            vec![
                Frame::new(op::START_RESULT, vec![1]),
                Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], None)),
            ],
        )]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let result = link.act(Action::Attack(EntityId(1)));
        assert!(matches!(
            result,
            Err(LinkError::Unsupported | LinkError::NotConnected)
        ));
        server.handle.join().unwrap();
    }
}
