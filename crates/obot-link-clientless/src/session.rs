//! The connection: log in, pick a character, enter the world, and from
//! there serve the engine as a [`GameLink`].

use obot_core::route::height_allows;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use obot_core::{
    Action, ChatChannel, EntityId, EntityKind, GameEvent, GameLink, Gauge, GroundItem, IdSpace,
    ItemStack, LinkError, LinkKind, Party, PartyFlags, PartyLeave, PartyMember, Pet, PetItemState,
    PetKind, PickUpRefusal, Position,
};
use obot_wire::{Frame, FrameReader, WireError};

use crate::attack;
use crate::buff;
use crate::codec::CodecError;
use crate::frame::{wire_angle_toward, Frame as WorldFrame};
use crate::ground;
use crate::messages::{self, op, LobbyCharacter, LobbyRequest, LobbyResult, OkReason};
use crate::monster;
use crate::movement::{self, MoveEcho, MoveStop, Movement, Source};
use crate::own;
use crate::skill;
use crate::spawn::{self, GroupBuffer, Mover, Record, RefTypes};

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
    /// The server does not take this bot: its operator's policy.
    BotRefused(crate::bot::Answer),
    /// The client's bot bridge did not let the program in.
    NotAttached(crate::bridge::NotAttached),
    /// The client's character is not the one the program was told to
    /// play.
    WrongCharacter {
        /// The character the client plays.
        found: String,
    },
}

/// What became of the bot's declaration at the login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Declared {
    /// Not logged in yet.
    NotYet,
    /// The server took note, and this is its operator's policy.
    Accepted(crate::bot::Policy),
    /// The server did not answer: it predates the declaration, or speaks
    /// another version of it. It does not know that this session is a
    /// bot's.
    Unanswered,
}

impl Declared {
    /// What became of the declaration, in a line for the person running
    /// the bot.
    pub fn words(self) -> String {
        match self {
            Declared::NotYet => "the bot has not said to the server what it is yet".to_owned(),
            Declared::Accepted(policy) => format!(
                "the server knows this is a bot; its policy: {}",
                policy.words()
            ),
            Declared::Unanswered => {
                "the server did not answer the bot's declaration: it does not know of bots"
                    .to_owned()
            }
        }
    }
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
            ClientError::NotAttached(no) => f.write_str(&no.words()),
            ClientError::WrongCharacter { found } => {
                write!(f, "the client plays the character '{found}'")
            }
            ClientError::BotRefused(answer) => {
                let why = answer
                    .verdict
                    .refusal()
                    .unwrap_or_else(|| "the server refused the bot".to_owned());
                write!(f, "{why} (its policy: {})", answer.policy.words())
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
    declared: Declared,
    device: Option<[u8; 32]>,
    hello_sent: bool,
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
                        declared: Declared::NotYet,
                        device: None,
                        hello_sent: false,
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
        self.declare()?;
        let registered = self.ok_reason(
            "registration",
            op::REGISTER,
            op::REGISTER_RESULT,
            username,
            password,
        );
        self.settle(registered)
    }

    /// Gives the session the device id it tells the server at the login
    /// ([`crate::bot::device`]). Without one it sends none, and a server
    /// that requires one refuses the login.
    pub fn set_device(&mut self, id: [u8; 32]) {
        self.device = Some(id);
    }

    /// Logs in. Before the first of a registration and a login, the link
    /// tells the server its device id, when it was given one, and says that
    /// it is a bot ([`crate::bot`]); a server whose operator allows none
    /// refuses there, with [`ClientError::BotRefused`].
    pub fn login(&mut self, username: &str, password: &str) -> Result<(), ClientError> {
        self.declare()?;
        let login = self.ok_reason("login", op::LOGIN, op::LOGIN_RESULT, username, password);
        self.settle(login)
    }

    /// Sends the device id and the declaration, once a connection.
    fn declare(&mut self) -> Result<(), ClientError> {
        use crate::bot;
        if self.hello_sent {
            return Ok(());
        }
        self.hello_sent = true;
        if let Some(id) = self.device {
            self.send(bot::device::HELLO, bot::device::hello(&id))?;
        }
        self.send(bot::op::HELLO, bot::hello(bot::kind::NO_CLIENT, true))
    }

    /// Reads what the server said to the declaration, after the answer to
    /// the request that followed it, and gives that request's outcome
    /// unless the bot was refused.
    fn settle(&mut self, step: Result<(), ClientError>) -> Result<(), ClientError> {
        use crate::bot;
        if self.declared != Declared::NotYet {
            return step;
        }
        // The answer to the declaration comes before the request's own. A
        // server that refuses the bot answers and hangs up, so when the
        // request failed for want of a connection the answer may still be
        // unread.
        let mut answer = self.take(bot::op::ANSWER);
        if answer.is_none() && matches!(step, Err(ClientError::Closed | ClientError::Io(_))) {
            answer = self.wait_for(bot::op::ANSWER).ok();
        }
        let answer = match answer {
            Some(frame) => bot::decode_answer(&frame.data).map_err(codec(bot::op::ANSWER))?,
            None => None,
        };
        match answer {
            Some(answer) if answer.verdict != bot::Verdict::Accepted => {
                Err(ClientError::BotRefused(answer))
            }
            Some(answer) => {
                self.declared = Declared::Accepted(answer.policy);
                step
            }
            None => {
                self.declared = Declared::Unanswered;
                step
            }
        }
    }

    /// What became of the bot's declaration.
    pub fn declared(&self) -> Declared {
        self.declared
    }

    /// Takes the oldest frame with `opcode` out of those that arrived
    /// while another was awaited.
    fn take(&mut self, opcode: u16) -> Option<Frame> {
        let at = self.backlog.iter().position(|f| f.opcode == opcode)?;
        self.backlog.remove(at)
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

        // This link has nothing to load, so it is ready at once. The server
        // holds the character out of view until it hears this.
        self.send(op::READY_TO_PLAY, Vec::new())?;
        // The monsters around the character come only when asked for. One
        // request is enough: the server then keeps the view itself.
        self.send(monster::op::LIST_REQUEST, monster::list_request())?;
        // And so does what lies on the ground.
        self.send(ground::op::LIST_REQUEST, Vec::new())?;
        // The character's own numbers and its bag.
        let named = own::name_request(character).map_err(codec(own::op::STATS))?;
        self.send(own::op::STATS, named.clone())?;
        self.send(own::op::BAG_LIST, named.clone())?;
        self.send(own::op::WORN_LIST, named.clone())?;
        self.send(skill::op::STATE, named)?;

        self.into_link(entered, character, None)
    }

    /// Attaches to the bot bridge of a running OpenSRO client
    /// ([`crate::bridge`]), which this session is connected to, and gives
    /// the link that plays the client's character through it. `token` is
    /// the text of the client's token file. `character`, when given, is the
    /// character the program was told to play: a client that plays another
    /// is left alone.
    pub fn attach(
        mut self,
        token: &str,
        character: Option<&str>,
    ) -> Result<ClientlessLink, ClientError> {
        use crate::bridge;
        self.send(bridge::op::ATTACH, bridge::attach(token))?;
        // The client asks the server about the bot before it answers, and
        // waits up to five seconds for it.
        self.timeout = self.timeout.max(Duration::from_secs(8));
        let frame = self.wait_for(bridge::op::ATTACHED)?;
        bridge::decode_attached(&frame.data)
            .map_err(codec(bridge::op::ATTACHED))?
            .map_err(ClientError::NotAttached)?;
        let frame = self.wait_for(bridge::op::ARRIVAL)?;
        let arrival = bridge::Arrival::decode(&frame.data).map_err(codec(bridge::op::ARRIVAL))?;
        if character.is_some_and(|wanted| wanted != arrival.name) {
            // Said to the client, so that it tells the server at once.
            self.send(bridge::op::DETACH, Vec::new())?;
            return Err(ClientError::WrongCharacter {
                found: arrival.name,
            });
        }
        self.declared = if arrival.server_knows {
            // The client was let in, and says nothing of the policy.
            Declared::Accepted(crate::bot::Policy::Other(0))
        } else {
            Declared::Unanswered
        };
        let entered = arrival.entered();
        let state = BridgeState {
            server_knows: arrival.server_knows,
            ..BridgeState::default()
        };
        let mut link = self.into_link(entered, &arrival.name, Some(state))?;
        let me = i64::from(arrival.id);
        link.me = Some(me);
        link.events
            .push_back(GameEvent::SelfId(EntityId::object(me)));
        link.ask_arrival_lists()
            .map_err(|e| ClientError::Io(io::Error::other(e.to_string())))?;
        Ok(link)
    }

    /// The link of a character that is in the world.
    fn into_link(
        self,
        entered: messages::Entered,
        character: &str,
        bridge: Option<BridgeState>,
    ) -> Result<ClientlessLink, ClientError> {
        self.stream.set_read_timeout(None)?;
        self.stream.set_nonblocking(true)?;

        Ok(ClientlessLink::build(
            Box::new(self.stream),
            self.reader,
            self.backlog,
            entered,
            character,
            bridge,
        ))
    }
}

/// How a link's frames travel: a socket to a server or to a client's
/// bridge, or, inside a client's own process, the client's memory.
pub trait Pipe {
    /// Sends all of `bytes`.
    fn send_all(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Reads what has arrived, without waiting: `WouldBlock` when there is
    /// nothing, `Ok(0)` when the other side is gone.
    fn read_now(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

/// A socket that was set not to block.
impl Pipe for TcpStream {
    fn send_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        // A write must go out whole, so it is allowed to wait.
        let written = self
            .set_nonblocking(false)
            .and_then(|()| self.write_all(bytes));
        let restored = self.set_nonblocking(true);
        written.and(restored)
    }

    fn read_now(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read(buf)
    }
}

impl ClientlessLink {
    /// The link of the bot inside an OpenSRO client's own process: the
    /// client hands it the frames it receives and takes its requests, as
    /// its bridge does for a program beside it ([`crate::bridge`]), with no
    /// socket between them. `arrival` is the character as the client has
    /// it; `pipe` carries the frames and the requests, in the game's
    /// framing.
    pub fn embedded(
        arrival: &crate::bridge::Arrival,
        pipe: Box<dyn Pipe + Send>,
    ) -> Result<Self, LinkError> {
        let state = BridgeState {
            server_knows: arrival.server_knows,
            embedded: true,
            ..BridgeState::default()
        };
        let mut link = ClientlessLink::build(
            pipe,
            FrameReader::new(),
            VecDeque::new(),
            arrival.entered(),
            &arrival.name,
            Some(state),
        );
        let me = i64::from(arrival.id);
        link.me = Some(me);
        link.events
            .push_back(GameEvent::SelfId(EntityId::object(me)));
        link.ask_arrival_lists()?;
        Ok(link)
    }

    fn build(
        stream: Box<dyn Pipe + Send>,
        reader: FrameReader,
        backlog: VecDeque<Frame>,
        entered: messages::Entered,
        character: &str,
        bridge: Option<BridgeState>,
    ) -> Self {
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
        events.push_back(GameEvent::Speed(buff::BASE_RUN_SPEED));
        for other in &entered.others {
            events.push_back(GameEvent::EntityAppeared {
                id: EntityId::object(other.character_id),
                kind: EntityKind::Player,
                position: Position {
                    x: other.x,
                    y: other.y,
                    z: other.z,
                },
            });
        }

        ClientlessLink {
            stream,
            reader,
            backlog,
            events,
            closed: false,
            unhandled: BTreeMap::new(),
            world_frame: WorldFrame::parse(&entered.frame_region),
            types: None,
            character: character.to_owned(),
            chat_index: 0,
            chat_sent: BTreeMap::new(),
            invitation_kind: None,
            max_hp: non_negative(entered.max_hp),
            attack_target: None,
            bag: BTreeMap::new(),
            pending_uses: VecDeque::new(),
            pending_learns: VecDeque::new(),
            pending_casts: VecDeque::new(),
            pending_buys: VecDeque::new(),
            pending_sells: VecDeque::new(),
            pending_item_moves: VecDeque::new(),
            npc_talk: None,
            pending_npc_ends: VecDeque::new(),
            pending_deposits: VecDeque::new(),
            pending_withdrawals: VecDeque::new(),
            ground: BTreeMap::new(),
            monsters: BTreeMap::new(),
            list_pages: Vec::new(),
            group: None,
            spawn_problems: Vec::new(),
            me: None,
            heading: entered.heading,
            own_at: Some(Position {
                x: entered.x,
                y: entered.y,
                z: entered.z,
            }),
            height_from: None,
            entered,
            beat_at: bridge.is_none().then(|| Instant::now() + HEARTBEAT_EVERY),
            bridge,
        }
    }
}

/// The body a buff message is about: characters and monsters are numbered
/// apart.
fn buff_owner(id: i64, monster: bool) -> EntityId {
    if monster {
        EntityId::monster(id)
    } else {
        EntityId::object(id)
    }
}

/// The server sends health as a signed value; the engine's gauge is
/// unsigned.
fn non_negative(v: i32) -> u32 {
    u32::try_from(v).unwrap_or(0)
}

/// How often the link tells the server that it is there, as the game's
/// client does (OpenSRO's `heartbeat.gd`). A proxy may close a connection
/// that sends nothing: OpenFilter does after 15 minutes, and a character that
/// stands still has nothing else to send.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(10);

/// A character in the world over OpenSRO's wire, with no game client.
pub struct ClientlessLink {
    stream: Box<dyn Pipe + Send>,
    reader: FrameReader,
    backlog: VecDeque<Frame>,
    events: VecDeque<GameEvent>,
    closed: bool,
    unhandled: BTreeMap<u16, u64>,
    /// The frame the server named at the entry, when it named one.
    world_frame: Option<WorldFrame>,
    /// The bag as the link last reported it.
    bag: BTreeMap<u8, ItemStack>,
    /// The slots of the uses asked for and not answered yet, oldest first.
    pending_uses: VecDeque<u8>,
    /// The skills asked to be learned and not answered yet, oldest first.
    pending_learns: VecDeque<i64>,
    /// The skills asked to be used on the character itself and not
    /// answered yet, oldest first.
    pending_casts: VecDeque<i64>,
    /// The buys asked and not answered yet: the item and the quantity.
    pending_buys: VecDeque<(i64, u32)>,
    /// The bag slots of the sales asked and not answered yet.
    pending_sells: VecDeque<u8>,
    /// The sales and deposits asked of a client's bridge and not answered.
    pending_item_moves: VecDeque<ItemMove>,
    /// The NPC whose store or storage is open or was asked to be.
    npc_talk: Option<NpcTalk>,
    /// The ends of an NPC talk asked and not answered yet: whether the
    /// answer is told on. The end the link asks by itself is not.
    pending_npc_ends: VecDeque<bool>,
    /// The bag slots of the deposits asked and not answered yet.
    pending_deposits: VecDeque<u8>,
    /// The storage slots of the withdrawals asked and not answered yet.
    pending_withdrawals: VecDeque<u8>,
    /// The items on the ground the link has reported.
    ground: BTreeMap<i64, GroundItem>,
    /// The character's name, which an attack request carries.
    character: String,
    /// The number the next line of chat is sent under.
    chat_index: u8,
    /// The lines of chat said and not answered yet, by their numbers.
    chat_sent: BTreeMap<u8, String>,
    /// The kind of the party invitation that waits for an answer.
    invitation_kind: Option<u8>,
    /// The character's full health at the entry. A blow's result carries
    /// only what is left.
    max_hp: u32,
    /// The monster the last attack was asked for.
    attack_target: Option<i64>,
    /// The monsters in view: what later messages about them leave out.
    monsters: BTreeMap<i64, KnownMonster>,
    /// The pages of a monster list gathered so far.
    list_pages: Vec<monster::Snapshot>,
    /// The game's tables, when the caller has given them.
    types: Option<Box<dyn RefTypes>>,
    /// The spawn group being received.
    group: Option<GroupBuffer>,
    /// Why spawn messages could not be read, oldest first.
    spawn_problems: Vec<String>,
    /// Set when the link plays through a client's bot bridge.
    bridge: Option<BridgeState>,
    /// When the next heartbeat is due. None through a client's bridge: the
    /// connection to the server is the client's, and so is its heartbeat.
    beat_at: Option<Instant>,
    /// The character's id, once the server has sent it.
    me: Option<i64>,
    /// The wire angle the character faces, as far as the link knows: from
    /// the entry, from the direction of the last walk the server took, or
    /// from the last stop.
    heading: Option<u16>,
    /// Where the character stands, as the server last said: its entry, the
    /// start of its last walk, or its last stop.
    own_at: Option<Position>,
    /// Where the character's last walk the server took was asked to, at the
    /// height asked, as its echo names it: the server bounds the next walk's
    /// height from it ([`obot_core::route::HEIGHT_BOUND`]). None after the
    /// server put the character somewhere, as the server then forgets it
    /// (OpenSRO's `server/internal/world/mover.go`).
    height_from: Option<Position>,
    entered: messages::Entered,
}

/// What the link keeps of a monster in view: its messages after the first
/// leave these out.
#[derive(Debug, Clone, Copy)]
struct KnownMonster {
    /// Where it was last reported. A leg carries no height.
    position: Position,
    /// Its full health. A blow carries only what is left.
    max_hp: u32,
}

/// A health the server sends signed, as a gauge's value.
fn health_value(v: i32) -> u32 {
    u32::try_from(v).unwrap_or(0)
}

/// The most problems [`ClientlessLink::spawn_problems`] keeps.
pub const SPAWN_PROBLEM_LIMIT: usize = 32;

/// The channel a number on the wire names.
fn chat_channel(number: u8) -> ChatChannel {
    use crate::chat::channel as c;
    match number {
        c::ALL => ChatChannel::All,
        c::WHISPER => ChatChannel::Whisper,
        c::ALL_GM => ChatChannel::GameMaster,
        c::PARTY => ChatChannel::Party,
        c::GUILD => ChatChannel::Guild,
        c::GLOBAL => ChatChannel::Global,
        c::NOTICE => ChatChannel::Notice,
        c::STALL => ChatChannel::Stall,
        c::UNION => ChatChannel::Union,
        c::ACADEMY => ChatChannel::Academy,
        other => ChatChannel::Other(other),
    }
}

/// The number a line is said under, for the channels a line can be said
/// on with the chat's own request.
fn chat_number(channel: ChatChannel) -> Option<u8> {
    use crate::chat::channel as c;
    Some(match channel {
        ChatChannel::All => c::ALL,
        ChatChannel::Whisper => c::WHISPER,
        ChatChannel::GameMaster => c::ALL_GM,
        ChatChannel::Party => c::PARTY,
        ChatChannel::Guild => c::GUILD,
        ChatChannel::Union => c::UNION,
        ChatChannel::Academy => c::ACADEMY,
        // A global line is an item's use, a notice is the server's, and a
        // stall's chat belongs to a stall this link does not open.
        ChatChannel::Global | ChatChannel::Notice | ChatChannel::Stall | ChatChannel::Other(_) => {
            return None
        }
    })
}

fn party_flags(bits: u8) -> PartyFlags {
    use crate::party::flag;
    PartyFlags {
        exp_share: bits & flag::EXP_SHARE != 0,
        item_share: bits & flag::ITEM_SHARE != 0,
        anyone_invites: bits & flag::ANYONE_INVITES != 0,
    }
}

fn party_bits(flags: PartyFlags) -> u8 {
    use crate::party::flag;
    let mut bits = 0;
    if flags.exp_share {
        bits |= flag::EXP_SHARE;
    }
    if flags.item_share {
        bits |= flag::ITEM_SHARE;
    }
    if flags.anyone_invites {
        bits |= flag::ANYONE_INVITES;
    }
    bits
}

/// A member from a full record. A record without the member's number or
/// name is not a full one.
fn party_member(record: crate::party::Record) -> Option<PartyMember> {
    let tenths = record.hp_mp.map(crate::party::tenths_of_full);
    Some(PartyMember {
        id: EntityId::object(i64::from(record.id?)),
        name: record.name?,
        level: record.level.map(u32::from),
        health_tenths: tenths.map(|t| t.0),
        mana_tenths: tenths.map(|t| t.1),
        guild: record.guild.filter(|g| !g.is_empty()),
    })
}

/// A player's number as the party requests carry it.
fn player_number(id: EntityId) -> Result<u32, LinkError> {
    u32::try_from(id.raw)
        .ok()
        .filter(|_| id.space == IdSpace::Object)
        .ok_or_else(|| LinkError::Failed(format!("{id:?} is not a player's id")))
}

fn pet_refusal(code: u16) -> String {
    match crate::pet::refusal_words(code) {
        Some(words) => words.to_owned(),
        None => format!("code 0x{code:04x}"),
    }
}

/// A body's number as the orders for a pet carry it: a pet's own, a
/// monster's or a ground item's.
fn pet_number(id: EntityId, space: IdSpace) -> Result<u32, LinkError> {
    u32::try_from(id.raw)
        .ok()
        .filter(|_| id.space == space)
        .ok_or_else(|| LinkError::Failed(format!("{id:?} cannot be named in this order")))
}

fn party_refusal(code: u16) -> String {
    match crate::party::refusal_words(code) {
        Some(words) => words.to_owned(),
        None => format!("code 0x{code:04x}"),
    }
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

    /// Gives the link the game's tables, which it needs to read the spawn
    /// messages. Without them the bodies in view are not seen, and their
    /// messages are counted in [`ClientlessLink::unhandled`]. Give them
    /// before the first [`GameLink::poll`]: the server sends who is in view
    /// right after the entry.
    pub fn set_ref_types(&mut self, types: Box<dyn RefTypes>) {
        self.types = Some(types);
    }

    /// Why spawn messages could not be read or placed, or a monster list was
    /// refused, oldest first, at most
    /// [`SPAWN_PROBLEM_LIMIT`] of them.
    pub fn spawn_problems(&self) -> &[String] {
        &self.spawn_problems
    }

    /// What the client's bot bridge refused, oldest first, as far as it is
    /// kept. Empty for a link with no client.
    pub fn bridge_refusals(&self) -> &[String] {
        self.bridge.as_ref().map_or(&[], |b| b.refusals.as_slice())
    }

    /// For a link through a client's bot bridge: whether the server
    /// answered the client's declaration of the bot. `None` for a link with
    /// no client, which declares itself ([`Session::declared`]).
    pub fn server_knows_of_the_bot(&self) -> Option<bool> {
        self.bridge.as_ref().map(|b| b.server_knows)
    }

    /// Asks for what a client asks for when it arrives: the monsters, what
    /// lies on the ground, the character's numbers, bag and skills.
    fn ask_arrival_lists(&mut self) -> Result<(), LinkError> {
        self.send(monster::op::LIST_REQUEST, monster::list_request())?;
        self.send(ground::op::LIST_REQUEST, Vec::new())?;
        self.ask_own_state()?;
        self.ask_skill_state()
    }

    /// The client finished a loading screen: the character as it has it.
    fn on_arrival(&mut self, arrival: crate::bridge::Arrival) -> Result<(), LinkError> {
        self.me = Some(i64::from(arrival.id));
        self.world_frame = WorldFrame::parse(&arrival.frame_region);
        self.own_at = Some(Position {
            x: arrival.x,
            y: arrival.y,
            z: arrival.z,
        });
        self.height_from = None;
        if let Some(bridge) = self.bridge.as_mut() {
            bridge.server_knows = arrival.server_knows;
        }
        self.npc_talk = None;
        self.pending_npc_ends.clear();
        self.max_hp = non_negative(arrival.max_hp);
        self.events.push_back(GameEvent::SelfMoved {
            position: Position {
                x: arrival.x,
                y: arrival.y,
                z: arrival.z,
            },
        });
        self.events.push_back(GameEvent::Health(Gauge {
            current: non_negative(arrival.hp),
            max: non_negative(arrival.max_hp),
        }));
        // Until now the client refused every request: it was loading.
        self.ask_arrival_lists()
    }

    /// The client's bridge did not carry a request out. The refusal names
    /// only the request's opcode, so it is laid at the last request of that
    /// kind, which is the one the server will never answer.
    fn on_bridge_refused(&mut self, refused: &crate::bridge::Refused) {
        let reason = refused.words();
        let Some(bridge) = self.bridge.as_mut() else {
            self.count_unhandled(crate::bridge::op::REFUSED);
            return;
        };
        if bridge.refusals.len() < SPAWN_PROBLEM_LIMIT {
            bridge
                .refusals
                .push(format!("request 0x{:04x}: {reason}", refused.opcode));
        }
        let (skill, pickup, chat) = (bridge.last_skill, bridge.last_pickup, bridge.last_chat);
        let event = match refused.opcode {
            attack::op::ATTACK => Some(GameEvent::AttackRefused {
                target: self.attack_target.map(EntityId::monster),
                reason,
            }),
            skill::op::USE => skill.map(|(skill, on_self)| {
                if on_self {
                    self.pending_casts.pop_back();
                }
                GameEvent::SkillRefused { skill, reason }
            }),
            skill::op::LEARN => Some(GameEvent::SkillLearnRefused {
                skill: self.pending_learns.pop_back(),
                reason,
            }),
            // Not there for the client yet, or not in reach yet: either way
            // worth asking again, which the word for "busy" says.
            ground::op::PICK_UP => pickup.map(|raw| GameEvent::PickUpRefused {
                id: EntityId {
                    space: IdSpace::GroundItem,
                    raw,
                },
                reason: PickUpRefusal::Busy,
            }),
            own::op::USE_ITEM => Some(GameEvent::ItemUseRefused {
                slot: self.pending_uses.pop_back(),
                reason,
            }),
            crate::town::op::NPC_OPEN => self
                .npc_talk
                .take_if(|talk| talk.stage != TalkStage::Open)
                .map(|talk| GameEvent::NpcRefused {
                    npc: EntityId::object(i64::from(talk.npc)),
                    reason,
                }),
            crate::town::op::NPC_END => self
                .pending_npc_ends
                .pop_back()
                .and_then(|told| told.then_some(GameEvent::NpcClosed)),
            crate::town::op::BUY => Some(GameEvent::BuyRefused {
                item: self.pending_buys.pop_back().map(|(item, _)| item),
                reason,
            }),
            crate::town::op::WITHDRAW => Some(GameEvent::WithdrawRefused {
                slot: self.pending_withdrawals.pop_back(),
                reason,
            }),
            crate::town::op::ITEM_MOVE => match self.pending_item_moves.pop_back() {
                Some(ItemMove::Sell(slot)) => Some(GameEvent::SellRefused {
                    slot: Some(slot),
                    reason,
                }),
                Some(ItemMove::Deposit(slot)) => Some(GameEvent::DepositRefused {
                    slot: Some(slot),
                    reason,
                }),
                None => None,
            },
            crate::teleport::op::USE => Some(GameEvent::TeleportRefused { reason }),
            crate::town::op::REPAIR => Some(GameEvent::RepairRefused {
                reason: obot_core::RepairRefusal::Busy,
            }),
            crate::town::op::REVIVE => Some(GameEvent::ReviveRefused { reason }),
            crate::chat::op::SEND => chat.map(|channel| GameEvent::ChatRefused { channel, reason }),
            crate::party::op::CREATE
            | crate::party::op::INVITE
            | crate::party::op::LEAVE
            | crate::party::op::KICK
            | crate::party::op::INVITATION => Some(GameEvent::PartyRefused { reason }),
            crate::pet::op::COMMAND | crate::pet::op::RECALL => Some(GameEvent::PetRefused {
                pet: None,
                item: None,
                reason,
            }),
            // A walk, a stop or a list: nothing waits for an answer.
            _ => None,
        };
        self.events.extend(event);
    }

    /// The requests that are not, through a client's bridge, what the link
    /// sends a server (OpenSRO's docs/protocol/bot_bridge.md). `None`: this
    /// one is the same.
    fn act_through_bridge(&mut self, action: &Action) -> Option<Result<(), LinkError>> {
        let open_npc = self.npc_talk.as_ref().map_or(0, |talk| talk.npc);
        let bridge = self.bridge.as_mut()?;
        match action {
            // The client stops the walk where the character stands and
            // tells the server itself.
            Action::Stop => Some(self.send(crate::bridge::STOP, crate::bridge::stop_request())),
            // The client's own request names the target's kind: 1, a
            // monster.
            Action::UseSkill { skill, target } if target.space == IdSpace::Monster => {
                bridge.last_skill = Some((*skill, false));
                let payload = match skill::use_request(&self.character, *skill, target.raw) {
                    Ok(mut payload) => {
                        payload.push(1);
                        payload
                    }
                    Err(e) => return Some(Err(LinkError::Failed(e.to_string()))),
                };
                self.attack_target = Some(target.raw);
                Some(self.send(skill::op::USE, payload))
            }
            Action::CastSkill { skill } => {
                bridge.last_skill = Some((*skill, true));
                None
            }
            Action::PickUp(item) => {
                bridge.last_pickup = Some(item.raw);
                None
            }
            // The client gives the line its own number, so the link keeps
            // none: the answer's number would not be this link's.
            Action::Say { channel, to, text } => {
                bridge.last_chat = Some(*channel);
                let Some(number) = chat_number(*channel) else {
                    return Some(Err(LinkError::Unsupported));
                };
                let to = match (channel, to) {
                    (ChatChannel::Whisper, Some(to)) if !to.is_empty() => to.as_str(),
                    (ChatChannel::Whisper, _) => {
                        return Some(Err(LinkError::Failed(
                            "a whisper needs the name of its receiver".to_owned(),
                        )));
                    }
                    _ => "",
                };
                Some(
                    crate::chat::send_request(number, 0, to, text)
                        .map_err(|e| LinkError::Failed(e.to_string()))
                        .and_then(|payload| self.send(crate::chat::op::SEND, payload)),
                )
            }
            // The client's own sale and deposit, as its shop and storage
            // windows send them. With no NPC open none is named: an older
            // server sells and stores all the same.
            Action::Sell { slot, quantity } => Some(
                crate::town::item_sell(*slot, *quantity, open_npc)
                    .map_err(|e| LinkError::Failed(e.to_string()))
                    .and_then(|payload| self.send(crate::town::op::ITEM_MOVE, payload))
                    .map(|()| self.pending_item_moves.push_back(ItemMove::Sell(*slot))),
            ),
            Action::Deposit { slot, quantity } => {
                // The client's deposit moves the whole stack. The first
                // storage slot is named; where it is taken the server
                // chooses another.
                if self
                    .bag
                    .get(slot)
                    .is_some_and(|stack| stack.quantity != *quantity)
                {
                    return Some(Err(LinkError::Failed(
                        "through a client a deposit moves the whole stack".to_owned(),
                    )));
                }
                Some(
                    crate::town::item_deposit(*slot, 0, open_npc)
                        .map_err(|e| LinkError::Failed(e.to_string()))
                        .and_then(|payload| self.send(crate::town::op::ITEM_MOVE, payload))
                        .map(|()| {
                            self.pending_item_moves.push_back(ItemMove::Deposit(*slot));
                        }),
                )
            }
            _ => None,
        }
    }

    fn translate(&mut self, frame: &Frame) -> Result<(), LinkError> {
        match frame.opcode {
            crate::bridge::op::ARRIVAL if self.bridge.is_some() => {
                let arrival = crate::bridge::Arrival::decode(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                self.on_arrival(arrival)?;
            }
            crate::bridge::op::REFUSED if self.bridge.is_some() => {
                let refused = crate::bridge::Refused::decode(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                self.on_bridge_refused(&refused);
            }
            // The client ended the attachment: its bridge was turned off,
            // or its character left the world.
            crate::bridge::op::DETACH if self.bridge.is_some() => self.close(),
            op::SELF_ID => {
                let id =
                    messages::decode_self_id(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.me = Some(id);
                self.events
                    .push_back(GameEvent::SelfId(EntityId::object(id)));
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
            crate::teleport::op::RESULT => {
                let result = crate::teleport::decode_result(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                // Taken, the zone change that follows moves the character.
                if !result.ok {
                    let reason = if result.reason.is_empty() {
                        format!("the game's code 0x{:04x}", result.code)
                    } else {
                        result.reason
                    };
                    self.events.push_back(GameEvent::TeleportRefused { reason });
                }
            }
            op::CHANGE_ZONE_RESULT => {
                match messages::decode_change_zone_result(&frame.data)
                    .map_err(decode_failed(frame.opcode))?
                {
                    Ok(moved) => self.on_relocated(moved)?,
                    // A refusal answers a request, and this link makes none.
                    Err(_) => self.count_unhandled(frame.opcode),
                }
            }
            ground::op::LIST_RESULT => {
                let items =
                    ground::decode_list(&frame.data).map_err(decode_failed(frame.opcode))?;
                // The list is the whole zone: what it leaves out is gone.
                let listed: BTreeSet<i64> = items.iter().map(|i| i.id).collect();
                let gone: Vec<i64> = self
                    .ground
                    .keys()
                    .filter(|id| !listed.contains(id))
                    .copied()
                    .collect();
                for id in gone {
                    self.on_ground_item_gone(id);
                }
                for item in &items {
                    self.on_ground_item(item);
                }
            }
            ground::op::SPAWNED => {
                let item =
                    ground::decode_spawned(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.on_ground_item(&item);
            }
            ground::op::REMOVED => {
                let removed =
                    ground::decode_removed(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.on_ground_item_gone(removed.id);
            }
            ground::op::OWNER_RELEASED => {
                let raw = ground::decode_owner_released(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                if let Some(item) = self.ground.get_mut(&raw) {
                    item.owner = None;
                    let item = *item;
                    self.events.push_back(GameEvent::EntityItem {
                        id: EntityId::ground_item(raw),
                        item,
                    });
                }
            }
            ground::op::PICK_UP_RESULT => {
                let r = ground::decode_pick_up_result(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                let id = EntityId::ground_item(r.id);
                if r.code == 0 {
                    self.events.push_back(GameEvent::PickedUp {
                        id,
                        item_id: r.item_id,
                        quantity: health_value(r.quantity),
                        gold: r.gold,
                    });
                    // Picked up is gone, whether or not the removal that
                    // the server also sends has come.
                    self.on_ground_item_gone(r.id);
                    // The bag and the gold changed, and the server tells
                    // them only when asked. A send that fails here is not
                    // this message's failure: the next read reports a lost
                    // connection.
                    let _ = self.ask_own_state();
                } else {
                    let reason = match r.code {
                        ground::code::TOO_FAR => PickUpRefusal::TooFar,
                        ground::code::NOT_THERE => PickUpRefusal::NotThere,
                        ground::code::NOT_OWNER => PickUpRefusal::NotOwner,
                        ground::code::BUSY => PickUpRefusal::Busy,
                        ground::code::CANNOT_PICK => PickUpRefusal::CannotPick,
                        other => PickUpRefusal::Other(other),
                    };
                    self.events
                        .push_back(GameEvent::PickUpRefused { id, reason });
                }
            }
            own::op::STATS_RESULT => {
                let stats = own::decode_stats(&frame.data).map_err(decode_failed(frame.opcode))?;
                if stats.error.is_empty() {
                    self.max_hp = non_negative(stats.max_hp);
                    self.events.push_back(GameEvent::Health(Gauge {
                        current: non_negative(stats.hp),
                        max: self.max_hp,
                    }));
                    if let Some((mp, max_mp)) = stats.mana {
                        self.events.push_back(GameEvent::Mana(Gauge {
                            current: non_negative(mp),
                            max: non_negative(max_mp),
                        }));
                    }
                    self.events
                        .push_back(GameEvent::Gold(u64::try_from(stats.gold).unwrap_or(0)));
                    if let Some(level) = stats.level {
                        self.events.push_back(GameEvent::Level(non_negative(level)));
                    }
                } else {
                    self.spawn_problem(format!("the stats were refused: {}", stats.error));
                }
            }
            own::op::BAG_LIST_RESULT => {
                match own::decode_bag(&frame.data).map_err(decode_failed(frame.opcode))? {
                    Ok(slots) => {
                        // A slot past what an action can name is left out.
                        self.bag = slots
                            .iter()
                            .filter_map(|s| {
                                let slot = u8::try_from(s.slot).ok()?;
                                Some((
                                    slot,
                                    ItemStack {
                                        item_id: s.item_id,
                                        quantity: s.quantity,
                                    },
                                ))
                            })
                            .collect();
                        self.events.push_back(GameEvent::Inventory(
                            self.bag
                                .iter()
                                .map(|(slot, stack)| (*slot, *stack))
                                .collect(),
                        ));
                    }
                    Err(reason) => self.spawn_problem(format!("the bag was refused: {reason}")),
                }
            }
            buff::op::START => {
                let start = buff::decode_start(&frame.data).map_err(decode_failed(frame.opcode))?;
                let owner = buff_owner(start.owner, start.monster);
                self.events.push_back(GameEvent::BuffStarted {
                    owner,
                    skill: start.skill,
                    token: start.token,
                    remaining: start.remaining_ms.map(Duration::from_millis),
                });
                self.on_run_speed(owner, start.run_speed as f32);
            }
            buff::op::END => {
                let end = buff::decode_end(&frame.data).map_err(decode_failed(frame.opcode))?;
                let owner = buff_owner(end.owner, end.monster);
                if !end.tokens.is_empty() {
                    self.events.push_back(GameEvent::BuffEnded {
                        owner,
                        tokens: end.tokens,
                    });
                }
                self.on_run_speed(owner, end.run_speed as f32);
            }
            buff::op::SPEED_CHANGE => {
                let (id, run) =
                    buff::decode_speed_change(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.on_run_speed(EntityId::object(i64::from(id)), run);
            }
            skill::op::STATE_RESULT => {
                match skill::decode_state(&frame.data).map_err(decode_failed(frame.opcode))? {
                    Ok(state) => self.events.push_back(GameEvent::Skills {
                        known: state.known,
                        points: non_negative(state.skill_points),
                        masteries: state
                            .masteries
                            .iter()
                            .map(|(id, level)| (*id, non_negative(*level)))
                            .collect(),
                    }),
                    Err(reason) => {
                        self.spawn_problem(format!("the skill state was refused: {reason}"));
                    }
                }
            }
            skill::op::LEARN_RESULT => {
                let result =
                    skill::decode_learn_result(&frame.data).map_err(decode_failed(frame.opcode))?;
                // Answers come in the order of the requests.
                let asked = self.pending_learns.pop_front();
                match (result, asked) {
                    (Ok(()), Some(skill)) => {
                        self.events.push_back(GameEvent::SkillLearned { skill });
                        // The points it cost are told only when asked for. A
                        // send that fails here is not this message's
                        // failure: the next read reports a lost connection.
                        let _ = self.ask_skill_state();
                    }
                    // A yes to nothing this link asked.
                    (Ok(()), None) => self.count_unhandled(frame.opcode),
                    (Err(reason), skill) => self
                        .events
                        .push_back(GameEvent::SkillLearnRefused { skill, reason }),
                }
            }
            crate::town::op::NPC_SELECT_RESULT => {
                let result = crate::town::decode_npc_select(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                self.on_npc_select(result)?;
            }
            crate::town::op::NPC_OPEN_RESULT => {
                let result = crate::town::decode_npc_done(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                // Through a client, the player's own talk is answered here
                // too: only the one this link asked for is told on.
                if self
                    .npc_talk
                    .is_some_and(|talk| talk.stage == TalkStage::Opening)
                {
                    match result {
                        Ok(()) => self.npc_opened(),
                        Err(code) => self.npc_refused(code),
                    }
                }
            }
            crate::town::op::NPC_END_RESULT => {
                // Answers come in the order of the requests; one to nothing
                // asked is the server's own end, or a client's player's.
                let told = match self.pending_npc_ends.pop_front() {
                    Some(told) => told,
                    None => self
                        .npc_talk
                        .take_if(|talk| talk.stage == TalkStage::Open)
                        .is_some(),
                };
                if told {
                    self.events.push_back(GameEvent::NpcClosed);
                }
            }
            crate::town::op::BUY_RESULT => {
                let result =
                    crate::town::decode_ok(&frame.data).map_err(decode_failed(frame.opcode))?;
                // Answers come in the order of the requests.
                let asked = self.pending_buys.pop_front();
                match (result, asked) {
                    (Ok(()), Some((item, quantity))) => {
                        self.events.push_back(GameEvent::Bought { item, quantity });
                        // The bag and the gold are told only when asked for.
                        // A send that fails here is not this message's
                        // failure: the next read reports a lost connection.
                        let _ = self.ask_own_state();
                    }
                    // A yes to nothing this link asked.
                    (Ok(()), None) => self.count_unhandled(frame.opcode),
                    (Err(reason), asked) => self.events.push_back(GameEvent::BuyRefused {
                        item: asked.map(|(item, _)| item),
                        reason,
                    }),
                }
            }
            crate::town::op::SELL_RESULT => {
                let result =
                    crate::town::decode_sell(&frame.data).map_err(decode_failed(frame.opcode))?;
                let slot = self.pending_sells.pop_front();
                match result {
                    Ok(gold) => {
                        self.events.push_back(GameEvent::Sold {
                            slot,
                            gold: gold.and_then(|gold| u64::try_from(gold).ok()),
                        });
                        let _ = self.ask_own_state();
                    }
                    Err(reason) => self
                        .events
                        .push_back(GameEvent::SellRefused { slot, reason }),
                }
            }
            crate::town::op::DEPOSIT_RESULT => {
                let result =
                    crate::town::decode_ok(&frame.data).map_err(decode_failed(frame.opcode))?;
                let slot = self.pending_deposits.pop_front();
                match result {
                    Ok(()) => {
                        self.events.push_back(GameEvent::Deposited { slot });
                        let _ = self.ask_own_state();
                    }
                    Err(reason) => self
                        .events
                        .push_back(GameEvent::DepositRefused { slot, reason }),
                }
            }
            crate::town::op::ITEM_MOVE_RESULT if self.bridge.is_some() => {
                let result = crate::town::decode_item_move(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                self.on_item_move(result);
            }
            crate::town::op::WITHDRAW_RESULT => {
                let result =
                    crate::town::decode_ok(&frame.data).map_err(decode_failed(frame.opcode))?;
                let slot = self.pending_withdrawals.pop_front();
                match result {
                    Ok(()) => {
                        self.events.push_back(GameEvent::Withdrawn { slot });
                        let _ = self.ask_own_state();
                    }
                    Err(reason) => self
                        .events
                        .push_back(GameEvent::WithdrawRefused { slot, reason }),
                }
            }
            own::op::WORN_LIST_RESULT => {
                // A refusal, or an equip's answer, says nothing of wear.
                if let Ok(list) =
                    own::decode_worn(&frame.data).map_err(decode_failed(frame.opcode))?
                {
                    let worn = list
                        .into_iter()
                        .filter_map(|d| {
                            Some(obot_core::Durability {
                                slot: u8::try_from(d.slot)
                                    .ok()
                                    .filter(|s| *s < own::BAG_SLOTS_FROM)?,
                                current: d.current,
                                max: d.max,
                            })
                        })
                        .collect();
                    self.events.push_back(GameEvent::WornDurability(worn));
                }
            }
            own::op::DURABILITY_CHANGED => {
                let (slot, current) = own::decode_durability_changed(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                if slot < own::BAG_SLOTS_FROM {
                    self.events
                        .push_back(GameEvent::DurabilityChanged { slot, current });
                }
            }
            crate::town::op::REPAIR_RESULT => {
                use crate::town::repair_code;
                use obot_core::RepairRefusal;
                let result =
                    crate::town::decode_repair(&frame.data).map_err(decode_failed(frame.opcode))?;
                if result.code == 0 {
                    self.events.push_back(GameEvent::Repaired {
                        gold_spent: u64::try_from(result.gold_spent).unwrap_or(0),
                    });
                    let _ = self.ask_own_state();
                } else {
                    let reason = match result.code {
                        repair_code::NOT_ENOUGH_GOLD => RepairRefusal::NotEnoughGold,
                        repair_code::NOTHING_TO_REPAIR => RepairRefusal::NothingToRepair,
                        repair_code::CANNOT_BE_REPAIRED => RepairRefusal::CannotBeRepaired,
                        repair_code::BUSY => RepairRefusal::Busy,
                        repair_code::NO_SMITH => RepairRefusal::NoSmith,
                        repair_code::TOO_FAR => RepairRefusal::TooFar,
                        other => RepairRefusal::Other(other),
                    };
                    self.events.push_back(GameEvent::RepairRefused { reason });
                }
            }
            crate::pet::op::DATA => {
                use crate::pet::kind;
                let types = self.types.as_deref();
                // A pet's row has the third type id 3; its fourth says
                // which pet it is.
                let kind_of = |row: u32| {
                    types
                        .and_then(|t| t.object(row))
                        .filter(|ids| ids[2] == 3)
                        .map(|ids| ids[3])
                };
                let data = crate::pet::decode_data(&frame.data, kind_of)
                    .map_err(decode_failed(frame.opcode))?;
                self.events.push_back(GameEvent::PetOut(Pet {
                    id: EntityId::object(i64::from(data.uid)),
                    kind: match data.kind {
                        Some(kind::RIDE) => PetKind::Ride,
                        Some(kind::TRANSPORT) => PetKind::Transport,
                        Some(kind::GROWTH) => PetKind::Fighter,
                        Some(kind::ABILITY) => PetKind::Picker,
                        Some(kind::SOLDIER) => PetKind::Soldier,
                        _ => PetKind::Unknown,
                    },
                    name: data.name,
                    health: data.hp,
                    max_health: types.and_then(|t| t.object_max_hp(data.ref_id)),
                    hunger: data.hunger,
                    level: data.level.map(u32::from),
                    item_slot: data.item_slot,
                }));
            }
            crate::pet::op::UPDATE => {
                use crate::pet::Update;
                let (uid, update) =
                    crate::pet::decode_update(&frame.data).map_err(decode_failed(frame.opcode))?;
                let id = EntityId::object(i64::from(uid));
                let state = |max_health, hunger| GameEvent::PetState {
                    id,
                    health: None,
                    max_health,
                    hunger,
                };
                match update {
                    Update::Removed => self.events.push_back(GameEvent::PetGone { id }),
                    Update::Hunger(hunger) => self.events.push_back(state(None, Some(hunger))),
                    Update::Row(row) => {
                        let max = self.types.as_deref().and_then(|t| t.object_max_hp(row));
                        if max.is_some() {
                            self.events.push_back(state(max, None));
                        }
                    }
                    Update::Other => {}
                }
            }
            crate::berserk::op::BERSERK_RESULT => {
                let (orbs, active) = crate::berserk::decode_result(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                self.events.push_back(GameEvent::Berserk {
                    orbs,
                    active: Some(active),
                });
            }
            crate::berserk::op::CHAR_INFO => {
                let count = crate::berserk::decode_count(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                if let Some(orbs) = count {
                    self.events
                        .push_back(GameEvent::Berserk { orbs, active: None });
                }
            }
            crate::status::op::OBJECT_STATUS => {
                use crate::status::{OWNER_CHARACTER, OWNER_PET};
                let status =
                    crate::status::decode(&frame.data).map_err(decode_failed(frame.opcode))?;
                match (status.owner, status.health, status.mask) {
                    // A character's id: its object id is the low 32 bits.
                    (OWNER_CHARACTER, _, Some(mask)) if self.is_me(status.id as u32) => {
                        self.events.push_back(GameEvent::Status { mask });
                    }
                    (OWNER_PET, Some(health), _) => {
                        self.events.push_back(GameEvent::PetState {
                            id: EntityId::object(status.id),
                            health: Some(health),
                            max_health: None,
                            hunger: None,
                        });
                    }
                    _ => {}
                }
            }
            crate::pet::op::ITEM_STATE => {
                use crate::pet::item_state;
                if let Some((slot, state)) = crate::pet::decode_item_state(&frame.data) {
                    self.events.push_back(GameEvent::PetItem {
                        slot,
                        state: match state {
                            item_state::NONE => PetItemState::Never,
                            item_state::SUMMONED => PetItemState::Out,
                            item_state::STORED => PetItemState::Stored,
                            item_state::DEAD => PetItemState::Dead,
                            other => PetItemState::Other(other),
                        },
                    });
                }
            }
            crate::pet::op::COMMAND_ACK => {
                use crate::pet::Ack;
                let ack =
                    crate::pet::decode_ack(&frame.data).map_err(decode_failed(frame.opcode))?;
                let pet = |uid: u32| EntityId::object(i64::from(uid));
                let item = |uid: u32| EntityId::ground_item(i64::from(uid));
                match ack {
                    Some(Ack::Picked { pet: by, item: got }) => {
                        self.events.push_back(GameEvent::PetPicked {
                            pet: pet(by),
                            item: item(got),
                        });
                    }
                    Some(Ack::PickRefused {
                        pet: by,
                        item: wanted,
                        code,
                    }) => self.events.push_back(GameEvent::PetRefused {
                        pet: Some(pet(by)),
                        item: Some(item(wanted)),
                        reason: pet_refusal(code),
                    }),
                    Some(Ack::AttackRefused { pet: by, code }) => {
                        self.events.push_back(GameEvent::PetRefused {
                            pet: Some(pet(by)),
                            item: None,
                            reason: pet_refusal(code),
                        });
                    }
                    None => {}
                }
            }
            crate::pet::op::RECALL_ACK => {
                let code = crate::pet::decode_recall_refusal(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                self.events.push_back(GameEvent::PetRefused {
                    pet: None,
                    item: None,
                    reason: pet_refusal(code),
                });
            }
            crate::chat::op::UPDATE => {
                let line =
                    crate::chat::decode_update(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.events.push_back(GameEvent::Chat {
                    channel: chat_channel(line.channel),
                    from: (!line.sender.is_empty()).then_some(line.sender),
                    text: line.text,
                });
            }
            crate::chat::op::RESULT => {
                let answer =
                    crate::chat::decode_result(&frame.data).map_err(decode_failed(frame.opcode))?;
                let text = self.chat_sent.remove(&answer.index);
                let channel = chat_channel(answer.channel);
                self.events.push_back(if answer.ok {
                    GameEvent::ChatSent {
                        channel,
                        to: (!answer.target.is_empty()).then_some(answer.target),
                        text,
                    }
                } else {
                    GameEvent::ChatRefused {
                        channel,
                        reason: match crate::chat::refusal_words(answer.code) {
                            Some(words) => words.to_owned(),
                            None => format!("code 0x{:04x}", answer.code),
                        },
                    }
                });
            }
            crate::party::op::INVITATION => {
                let invitation = crate::party::decode_invitation(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                if let Some(invitation) = invitation {
                    self.invitation_kind = Some(invitation.kind);
                    self.events.push_back(GameEvent::PartyInvited {
                        by: EntityId::object(i64::from(invitation.inviter)),
                        join: invitation.kind == crate::party::invite::JOIN,
                        flags: party_flags(invitation.flags),
                    });
                }
            }
            crate::party::op::CREATE_ACK
            | crate::party::op::INVITE_ACK
            | crate::party::op::JOIN_ACK => {
                let answer =
                    crate::party::decode_ack(&frame.data).map_err(decode_failed(frame.opcode))?;
                // A yes is followed by the party itself.
                if let Err(code) = answer {
                    self.invitation_kind = None;
                    self.events.push_back(GameEvent::PartyRefused {
                        reason: party_refusal(code),
                    });
                }
            }
            crate::party::op::INFO => {
                let info =
                    crate::party::decode_info(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.invitation_kind = None;
                self.events.push_back(GameEvent::PartyJoined(Party {
                    id: info.id,
                    leader: EntityId::object(i64::from(info.leader)),
                    flags: party_flags(info.flags),
                    members: info.members.into_iter().filter_map(party_member).collect(),
                }));
            }
            crate::party::op::EVENT => {
                use crate::party::{reason, Event};
                let event =
                    crate::party::decode_event(&frame.data).map_err(decode_failed(frame.opcode))?;
                let player = |id: u32| EntityId::object(i64::from(id));
                match event {
                    Some(Event::Dissolved) => self.events.push_back(GameEvent::PartyDissolved),
                    Some(Event::Joined(record)) => {
                        if let Some(member) = party_member(record) {
                            self.events.push_back(GameEvent::PartyMemberJoined(member));
                        }
                    }
                    Some(Event::Left { id, reason }) => {
                        self.events.push_back(GameEvent::PartyMemberLeft {
                            id: player(id),
                            reason: match reason {
                                reason::LOGOUT => PartyLeave::LoggedOut,
                                reason::LEAVE => PartyLeave::Left,
                                reason::SERVER_MOVE => PartyLeave::MovedServer,
                                reason::KICKED => PartyLeave::Kicked,
                                other => PartyLeave::Other(other),
                            },
                        });
                    }
                    Some(Event::Changed { id, record }) => {
                        let tenths = record.hp_mp.map(crate::party::tenths_of_change);
                        self.events.push_back(GameEvent::PartyMemberChanged {
                            id: player(id),
                            level: record.level.map(u32::from),
                            health_tenths: tenths.map(|t| t.0),
                            mana_tenths: tenths.map(|t| t.1),
                            guild: record.guild,
                        });
                    }
                    Some(Event::Leader(id)) => {
                        self.events.push_back(GameEvent::PartyLeader(player(id)));
                    }
                    None => {}
                }
            }
            crate::town::op::REVIVE_RESULT => {
                match crate::town::decode_revive(&frame.data)
                    .map_err(decode_failed(frame.opcode))?
                {
                    Ok(_) => {
                        self.events.push_back(GameEvent::Revived);
                        // The stats say what the character came back with.
                        let _ = self.ask_own_state();
                    }
                    Err(reason) => self.events.push_back(GameEvent::ReviveRefused { reason }),
                }
            }
            own::op::USE_ITEM_RESULT => {
                let result =
                    own::decode_use_result(&frame.data).map_err(decode_failed(frame.opcode))?;
                // Results come in the order of the requests.
                let slot = self.pending_uses.pop_front();
                match result {
                    Err(reason) => self
                        .events
                        .push_back(GameEvent::ItemUseRefused { slot, reason }),
                    Ok(used) => {
                        self.events.push_back(GameEvent::ItemUsed { slot });
                        if let Some(used) = used {
                            self.on_item_used(slot, used);
                        }
                    }
                }
            }
            attack::op::RESULT => {
                let result =
                    attack::decode_result(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.on_attack_result(result);
            }
            attack::op::MONSTER_ATTACKED => {
                let blow = attack::decode_monster_blow(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                if self.me == Some(blow.target) {
                    if !blow.status_tick {
                        self.events.push_back(GameEvent::Struck {
                            by: EntityId::monster(blow.monster),
                            damage: health_value(blow.damage),
                        });
                    }
                    self.events.push_back(GameEvent::Health(Gauge {
                        current: health_value(blow.target_hp),
                        max: self.max_hp,
                    }));
                } else {
                    // A blow at somebody else in view: the monster is in a
                    // fight of theirs.
                    self.events.push_back(GameEvent::Fighting {
                        monster: EntityId::monster(blow.monster),
                        with: EntityId::object(blow.target),
                        struck: !blow.status_tick,
                    });
                }
            }
            attack::op::SKILL_CAST => {
                let cast = attack::decode_cast(&frame.data).map_err(decode_failed(frame.opcode))?;
                // Another character's skill at a monster: a fight of
                // theirs.
                if cast.caster_kind == attack::CASTER_CHARACTER
                    && cast.target_kind == attack::CAST_AT_MONSTER
                    && self.me != Some(cast.caster)
                {
                    self.events.push_back(GameEvent::Fighting {
                        monster: EntityId::monster(cast.target),
                        with: EntityId::object(cast.caster),
                        struck: false,
                    });
                }
            }
            monster::op::LIST_RESULT => {
                let page =
                    monster::decode_list_page(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.on_monster_list(page);
            }
            monster::op::SPAWNED => {
                let (snapshot, _heading) =
                    monster::decode_spawned(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.on_monster(&snapshot);
            }
            monster::op::MOTION_LIST => {
                let (entries, error) = monster::decode_motion_list(&frame.data);
                for entry in entries {
                    self.on_monster_leg(entry.id, None, (entry.dest_x, entry.dest_z), entry.speed);
                }
                if let Some(e) = error {
                    return Err(decode_failed(frame.opcode)(e));
                }
            }
            monster::op::MOVED => {
                let m = monster::decode_moved(&frame.data).map_err(decode_failed(frame.opcode))?;
                if !self.on_monster_leg(m.id, Some((m.x, m.z)), (m.dest_x, m.dest_z), m.speed) {
                    self.count_unhandled(frame.opcode);
                }
            }
            monster::op::LEFT => {
                let ids = monster::decode_left(&frame.data).map_err(decode_failed(frame.opcode))?;
                for id in ids {
                    if self.monsters.remove(&id).is_some() {
                        self.events.push_back(GameEvent::EntityGone {
                            id: EntityId::monster(id),
                        });
                    }
                }
            }
            monster::op::DAMAGED => {
                let d =
                    monster::decode_damaged(&frame.data).map_err(decode_failed(frame.opcode))?;
                match self.monsters.get(&d.id) {
                    Some(known) => self.events.push_back(GameEvent::EntityHealth {
                        id: EntityId::monster(d.id),
                        health: Gauge {
                            current: health_value(d.remaining_hp),
                            max: known.max_hp,
                        },
                    }),
                    None => self.count_unhandled(frame.opcode),
                }
            }
            monster::op::DIED => {
                let id = monster::decode_died(&frame.data).map_err(decode_failed(frame.opcode))?;
                // The server drops a dead monster at once and says no more
                // about it, so its death is also its leaving.
                if self.monsters.remove(&id).is_some() {
                    let id = EntityId::monster(id);
                    self.events.push_back(GameEvent::EntityDied { id });
                    self.events.push_back(GameEvent::EntityGone { id });
                }
            }
            spawn::op::GROUP_BEGIN => {
                let group = GroupBuffer::begin(&frame.data).map_err(decode_failed(frame.opcode))?;
                self.group = Some(group);
            }
            spawn::op::GROUP_DATA => match self.group.as_mut() {
                Some(group) => {
                    if !group.push(&frame.data) {
                        self.group = None;
                        self.spawn_problem("a group's body passed the size limit".to_owned());
                    }
                }
                None => self.count_unhandled(frame.opcode),
            },
            spawn::op::GROUP_END => match self.group.take() {
                Some(group) => self.on_group(&group)?,
                None => self.count_unhandled(frame.opcode),
            },
            spawn::op::SINGLE_SPAWN => match self.types.take() {
                Some(types) => {
                    let read = spawn::decode_single_spawn(&frame.data, types.as_ref());
                    self.types = Some(types);
                    match read {
                        Ok(record) => self.on_spawn(&record),
                        Err(e) => self.spawn_problem(format!("a single spawn: {e}")),
                    }
                }
                None => self.count_unhandled(frame.opcode),
            },
            spawn::op::SINGLE_DESPAWN => {
                let uid = spawn::decode_single_despawn(&frame.data)
                    .map_err(decode_failed(frame.opcode))?;
                self.on_despawn(uid);
            }
            op::PING_ECHO => {}
            other => self.count_unhandled(other),
        }
        Ok(())
    }

    /// The server put the character somewhere else: a new arrival. What was
    /// in view is gone, and the server holds the character until it hears
    /// that the client is ready, as at the first entry.
    fn on_relocated(&mut self, moved: messages::Relocated) -> Result<(), LinkError> {
        self.world_frame = WorldFrame::parse(&moved.frame_region);
        self.monsters.clear();
        self.ground.clear();
        self.list_pages.clear();
        self.group = None;
        self.attack_target = None;
        // The server dropped the talk with an NPC at the zone change.
        self.npc_talk = None;
        self.pending_npc_ends.clear();
        // The way the character faces there is not in the message.
        self.heading = None;
        self.own_at = Some(Position {
            x: moved.x,
            y: moved.y,
            z: moved.z,
        });
        self.height_from = None;
        self.events.push_back(GameEvent::EnteredWorld {
            zone: moved.zone,
            frame: moved.frame_region,
            position: Position {
                x: moved.x,
                y: moved.y,
                z: moved.z,
            },
        });
        for other in &moved.others {
            self.events.push_back(GameEvent::EntityAppeared {
                id: EntityId::object(other.character_id),
                kind: EntityKind::Player,
                position: Position {
                    x: other.x,
                    y: other.y,
                    z: other.z,
                },
            });
        }
        if self.bridge.is_some() {
            // The client says that it is ready, and it is loading until
            // then: the lists are asked for when its arrival comes.
            return Ok(());
        }
        self.send(op::READY_TO_PLAY, Vec::new())?;
        self.ask_arrival_lists()
    }

    /// The answer to a select. Through a client the select is the client's,
    /// and the open goes out without this link.
    fn on_npc_select(
        &mut self,
        result: Result<crate::town::SelectedNpc, u16>,
    ) -> Result<(), LinkError> {
        let Some(talk) = self.npc_talk else {
            return Ok(());
        };
        match (result, talk.stage) {
            (Ok(chosen), TalkStage::Selecting | TalkStage::Opening) if chosen.npc == talk.npc => {
                self.npc_talk = Some(NpcTalk {
                    stage: TalkStage::Opening,
                    repairs: chosen.repairs,
                    ..talk
                });
                if talk.stage == TalkStage::Opening {
                    return Ok(());
                }
                self.send(
                    crate::town::op::NPC_OPEN,
                    crate::town::npc_open_request(talk.npc, talk.service),
                )
            }
            (Err(code), TalkStage::Selecting | TalkStage::Opening) => {
                self.npc_refused(code);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn npc_opened(&mut self) {
        if let Some(talk) = &mut self.npc_talk {
            talk.stage = TalkStage::Open;
            self.events.push_back(GameEvent::NpcOpened {
                npc: EntityId::object(i64::from(talk.npc)),
                service: talk.service,
                repairs: talk.repairs,
            });
        }
    }

    fn npc_refused(&mut self, code: u16) {
        if let Some(talk) = self.npc_talk.take() {
            self.events.push_back(GameEvent::NpcRefused {
                npc: EntityId::object(i64::from(talk.npc)),
                reason: crate::town::npc_refusal_words(code),
            });
        }
    }

    /// Ends the talk with an NPC, if there is one. `told`: whether the end
    /// is told on when it is answered.
    fn end_npc_talk(&mut self, told: bool) -> Result<bool, LinkError> {
        let Some(talk) = self.npc_talk.take() else {
            return Ok(false);
        };
        self.send(crate::town::op::NPC_END, talk.npc.to_le_bytes().to_vec())?;
        self.pending_npc_ends.push_back(told);
        Ok(true)
    }

    /// Asks for the character's stats and its bag.
    /// An item operation's answer, through a client. The client's player
    /// sells and stores by hand as well, and those answers come here too:
    /// one that answers nothing this link asked says only that the bag
    /// changed.
    fn on_item_move(&mut self, result: crate::town::ItemMoveResult) {
        use crate::town::ItemMoveResult;
        let asked = |moves: &mut VecDeque<ItemMove>, wanted: ItemMove| {
            let at = moves.iter().position(|m| *m == wanted)?;
            moves.remove(at)
        };
        match result {
            ItemMoveResult::Sold(slot) => {
                if asked(&mut self.pending_item_moves, ItemMove::Sell(slot)).is_some() {
                    self.events.push_back(GameEvent::Sold {
                        slot: Some(slot),
                        gold: None,
                    });
                }
                let _ = self.ask_own_state();
            }
            ItemMoveResult::Deposited(slot) => {
                if asked(&mut self.pending_item_moves, ItemMove::Deposit(slot)).is_some() {
                    self.events
                        .push_back(GameEvent::Deposited { slot: Some(slot) });
                }
                let _ = self.ask_own_state();
            }
            // A refusal does not say what it refuses: answers come in the
            // order of the requests.
            ItemMoveResult::Refused(code) => {
                let reason = crate::town::item_refusal_words(code);
                match self.pending_item_moves.pop_front() {
                    Some(ItemMove::Sell(slot)) => self.events.push_back(GameEvent::SellRefused {
                        slot: Some(slot),
                        reason,
                    }),
                    Some(ItemMove::Deposit(slot)) => {
                        self.events.push_back(GameEvent::DepositRefused {
                            slot: Some(slot),
                            reason,
                        });
                    }
                    None => {}
                }
            }
            ItemMoveResult::Other => {}
        }
    }

    fn ask_own_state(&mut self) -> Result<(), LinkError> {
        let named =
            own::name_request(&self.character).map_err(|e| LinkError::Failed(e.to_string()))?;
        self.send(own::op::STATS, named.clone())?;
        self.send(own::op::BAG_LIST, named.clone())?;
        self.send(own::op::WORN_LIST, named)
    }

    /// A body's run speed, as a buff message or a speed change tells it. A
    /// speed that is not above nothing is no speed to walk at, and is left
    /// out.
    fn on_run_speed(&mut self, id: EntityId, speed: f32) {
        if speed > 0.0 && speed.is_finite() {
            self.events.push_back(GameEvent::EntitySpeed { id, speed });
        }
    }

    /// Asks for the character's skill state.
    fn ask_skill_state(&mut self) -> Result<(), LinkError> {
        let named =
            own::name_request(&self.character).map_err(|e| LinkError::Failed(e.to_string()))?;
        self.send(skill::op::STATE, named)
    }

    /// What an accepted use reported: the stack that is left, and the
    /// character's health and mana when the result carries them (a result
    /// for an item that restores nothing has them too, and a full health of
    /// 0 is taken as no report).
    fn on_item_used(&mut self, slot: Option<u8>, used: own::Used) {
        if let Some(slot) = slot {
            let left = non_negative(used.remaining);
            let stack = match self.bag.get(&slot).copied() {
                Some(stack) if left > 0 => Some(ItemStack {
                    quantity: left,
                    ..stack
                }),
                _ => None,
            };
            match stack {
                Some(stack) => self.bag.insert(slot, stack),
                None => self.bag.remove(&slot),
            };
            self.events
                .push_back(GameEvent::InventorySlot { slot, stack });
        }
        if used.max_hp > 0 {
            self.max_hp = non_negative(used.max_hp);
            self.events.push_back(GameEvent::Health(Gauge {
                current: non_negative(used.hp),
                max: self.max_hp,
            }));
            self.events.push_back(GameEvent::Mana(Gauge {
                current: non_negative(used.mp),
                max: non_negative(used.max_mp),
            }));
        }
    }

    /// An item on the ground, new or told again.
    fn on_ground_item(&mut self, s: &ground::Snapshot) {
        let id = EntityId::ground_item(s.id);
        let item = GroundItem {
            item_id: s.item_id,
            quantity: health_value(s.quantity),
            gold: s.gold,
            owner: s.owner,
        };
        if self.ground.insert(s.id, item).is_none() {
            self.events.push_back(GameEvent::EntityAppeared {
                id,
                kind: EntityKind::GroundItem,
                position: Position {
                    x: s.x,
                    y: s.y,
                    z: s.z,
                },
            });
        }
        self.events.push_back(GameEvent::EntityItem { id, item });
    }

    fn on_ground_item_gone(&mut self, raw: i64) {
        if self.ground.remove(&raw).is_some() {
            self.events.push_back(GameEvent::EntityGone {
                id: EntityId::ground_item(raw),
            });
        }
    }

    /// A blow's outcome, or a refusal. A result that names no monster is
    /// taken to be about the one last attacked.
    fn on_attack_result(&mut self, r: attack::AttackResult) {
        if r.self_cast {
            // Answers come in the order of the requests.
            let Some(skill) = self.pending_casts.pop_front() else {
                self.count_unhandled(attack::op::RESULT);
                return;
            };
            self.events.push_back(if r.error.is_empty() {
                GameEvent::SkillUsed { skill }
            } else {
                GameEvent::SkillRefused {
                    skill,
                    reason: r.error,
                }
            });
            return;
        }
        let raw = r.monster.or(self.attack_target);
        if !r.error.is_empty() {
            self.events.push_back(GameEvent::AttackRefused {
                target: raw.map(EntityId::monster),
                reason: r.error,
            });
            return;
        }
        let Some(raw) = raw else {
            self.count_unhandled(attack::op::RESULT);
            return;
        };
        let id = EntityId::monster(raw);
        if let Some(skill) = r.skill {
            self.events.push_back(GameEvent::SkillUsed {
                skill: i64::from(skill),
            });
        }
        self.events.push_back(GameEvent::AttackLanded {
            target: id,
            damage: health_value(r.monster_damage),
            critical: r.player_critical,
        });
        if r.monster_died {
            if r.exp_gained > 0 {
                self.events
                    .push_back(GameEvent::ExpGained { exp: r.exp_gained });
            }
            // As with the death message: dead is also gone.
            if self.monsters.remove(&raw).is_some() {
                self.events.push_back(GameEvent::EntityDied { id });
                self.events.push_back(GameEvent::EntityGone { id });
            }
        } else if let Some(known) = self.monsters.get(&raw) {
            self.events.push_back(GameEvent::EntityHealth {
                id,
                health: Gauge {
                    current: health_value(r.monster_remaining_hp),
                    max: known.max_hp,
                },
            });
        }
        // The character's health is reported when the monster's answer
        // changed it. A character it killed has already been brought back,
        // and the health is the one it came back with.
        if r.player_damage_taken > 0 || r.player_died {
            self.events.push_back(GameEvent::Health(Gauge {
                current: health_value(r.player_hp),
                max: self.max_hp,
            }));
        }
    }

    /// One page of the monster list. The whole list is the truth of the
    /// view: a monster the link holds that the list leaves out is gone.
    fn on_monster_list(&mut self, page: monster::ListPage) {
        if !page.error.is_empty() {
            self.list_pages.clear();
            self.spawn_problem(format!("the monster list was refused: {}", page.error));
            return;
        }
        if page.page == 0 {
            self.list_pages.clear();
        }
        self.list_pages.extend(page.monsters);
        if u32::from(page.page) + 1 < u32::from(page.pages) {
            return;
        }
        let listed = std::mem::take(&mut self.list_pages);
        let ids: BTreeSet<i64> = listed.iter().map(|m| m.id).collect();
        let gone: Vec<i64> = self
            .monsters
            .keys()
            .filter(|id| !ids.contains(id))
            .copied()
            .collect();
        for id in gone {
            self.monsters.remove(&id);
            self.events.push_back(GameEvent::EntityGone {
                id: EntityId::monster(id),
            });
        }
        for m in &listed {
            self.on_monster(m);
        }
    }

    /// A monster as a list or a spawn push describes it: new to the view,
    /// or one the link holds, told again.
    fn on_monster(&mut self, m: &monster::Snapshot) {
        let id = EntityId::monster(m.id);
        let position = Position {
            x: m.x,
            y: m.y,
            z: m.z,
        };
        let max_hp = health_value(m.max_hp);
        let known = self
            .monsters
            .insert(m.id, KnownMonster { position, max_hp })
            .is_some();
        if known {
            self.events
                .push_back(GameEvent::EntityMoved { id, position });
        } else {
            self.events.push_back(GameEvent::EntityAppeared {
                id,
                kind: EntityKind::Monster,
                position,
            });
            // The display name can be empty; the species' key is the name
            // then.
            let name = if m.name.is_empty() {
                &m.code_name
            } else {
                &m.name
            };
            if !name.is_empty() {
                self.events.push_back(GameEvent::EntityNamed {
                    id,
                    name: name.clone(),
                });
            }
            self.events.push_back(GameEvent::EntityRank {
                id,
                rank: m.rank,
                party: m.party,
                level: u32::try_from(m.level).unwrap_or(0),
            });
        }
        self.events.push_back(GameEvent::EntityHealth {
            id,
            health: Gauge {
                current: health_value(m.hp),
                max: max_hp,
            },
        });
    }

    /// A monster's leg: from a point, or from where the link has it, to a
    /// point. A leg that ends where it starts is a stop. False when the
    /// link does not hold the monster.
    fn on_monster_leg(
        &mut self,
        raw: i64,
        from: Option<(f32, f32)>,
        to: (f32, f32),
        speed: f32,
    ) -> bool {
        let Some(known) = self.monsters.get_mut(&raw) else {
            return false;
        };
        // A leg has no height: the monster keeps the one it was listed at.
        let y = known.position.y;
        if let Some((x, z)) = from {
            known.position = Position { x, y, z };
        }
        let from = known.position;
        let id = EntityId::monster(raw);
        if to == (from.x, from.z) {
            self.events
                .push_back(GameEvent::EntityMoved { id, position: from });
        } else {
            self.events.push_back(GameEvent::EntityMoving {
                id,
                from,
                to: Position {
                    x: to.0,
                    y,
                    z: to.1,
                },
            });
            self.events.push_back(GameEvent::EntitySpeed { id, speed });
        }
        true
    }

    fn spawn_problem(&mut self, what: String) {
        if self.spawn_problems.len() < SPAWN_PROBLEM_LIMIT {
            self.spawn_problems.push(what);
        }
    }

    /// A complete group: ids to remove, or records to read.
    fn on_group(&mut self, group: &GroupBuffer) -> Result<(), LinkError> {
        match group.kind() {
            spawn::GROUP_DESPAWN => {
                let uids = group
                    .despawns()
                    .map_err(decode_failed(spawn::op::GROUP_END))?;
                for uid in uids {
                    self.on_despawn(uid);
                }
            }
            spawn::GROUP_SPAWN => {
                let Some(types) = self.types.take() else {
                    // No tables: the group cannot be read. Counted once, under
                    // the opcode that started it.
                    self.count_unhandled(spawn::op::GROUP_BEGIN);
                    return Ok(());
                };
                let (records, error) = group.spawns(types.as_ref());
                self.types = Some(types);
                for record in &records {
                    self.on_spawn(record);
                }
                if let Some(e) = error {
                    self.spawn_problem(format!(
                        "a group of {}, after {} read: {e}",
                        group.count(),
                        records.len()
                    ));
                }
            }
            other => self.spawn_problem(format!("a group of kind {other}")),
        }
        Ok(())
    }

    /// A body came into view. The character's own record, should the server
    /// send it, is not a body in view.
    fn on_spawn(&mut self, record: &Record) {
        let body = record.body();
        if self.is_me(body.uid) {
            return;
        }
        let Some(frame) = self.world_frame else {
            self.spawn_problem(format!(
                "object {} cannot be placed: the server named no frame",
                body.uid
            ));
            return;
        };
        if !frame.accepts(body.region) {
            self.spawn_problem(format!("object {} belongs to a different map", body.uid));
            return;
        }
        let id = EntityId::object(i64::from(body.uid));
        let position = place(
            frame,
            body.region,
            f64::from(body.x),
            body.y,
            f64::from(body.z),
        );
        let (kind, name) = match record {
            Record::Player(player) => (EntityKind::Player, Some(player.name.clone())),
            // The server's own NPCs carry no name: the key of their kind in
            // the game's table stands for it.
            Record::Npc(npc) => (
                EntityKind::Npc,
                npc.name.clone().or_else(|| {
                    self.types
                        .as_ref()
                        .and_then(|types| types.object_key(npc.ref_id))
                }),
            ),
        };
        self.events
            .push_back(GameEvent::EntityAppeared { id, kind, position });
        if let Some(name) = name {
            self.events.push_back(GameEvent::EntityNamed { id, name });
        }
        if let Record::Npc(npc) = record {
            self.events.push_back(GameEvent::NpcOffers {
                npc: id,
                repairs: npc.interactions.contains(&crate::town::OFFERS_REPAIR),
            });
        }
        // A body that spawned on its way somewhere says where it is going.
        if let Mover::ToField {
            region, x, y, z, ..
        } = body.mover
        {
            let to = place(frame, region, f64::from(x), y as f32, f64::from(z));
            self.events.push_back(GameEvent::EntityMoving {
                id,
                from: position,
                to,
            });
        }
    }

    fn on_despawn(&mut self, uid: u32) {
        self.events.push_back(GameEvent::EntityGone {
            id: EntityId::object(i64::from(uid)),
        });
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
    /// frame, a different map, a run along a heading (which has no
    /// destination), or an echo without its source.
    fn on_move_echo(&mut self, echo: &MoveEcho) -> bool {
        let Some(frame) = self.world_frame else {
            return false;
        };
        let (from_region, x10, from_y, z10, region, x, y, z) = match (echo.source, echo.movement) {
            (
                Some(Source::Field {
                    region: src,
                    x10,
                    y,
                    z10,
                }),
                Movement::Field {
                    region,
                    x,
                    y: dy,
                    z,
                },
            ) => (
                src,
                i32::from(x10),
                y,
                i32::from(z10),
                region,
                i32::from(x),
                i32::from(dy),
                i32::from(z),
            ),
            (
                Some(Source::Dungeon {
                    region: src,
                    x10,
                    y,
                    z10,
                }),
                Movement::Dungeon {
                    region,
                    x,
                    y: dy,
                    z,
                },
            ) => (src, x10, y, z10, region, x, dy, z),
            _ => return false,
        };
        if !frame.accepts(from_region) || !frame.accepts(region) {
            return false;
        }
        let from = place(
            frame,
            from_region,
            f64::from(x10) / 10.0,
            from_y,
            f64::from(z10) / 10.0,
        );
        let to = place(frame, region, f64::from(x), y as f32, f64::from(z));
        if self.is_me(echo.uid) {
            let facing = wire_angle_toward(f64::from(to.x - from.x), f64::from(to.z - from.z));
            if facing.is_some() {
                self.heading = facing;
            }
            self.own_at = Some(from);
            self.height_from = Some(to);
            self.events.push_back(GameEvent::SelfMoving { from, to });
        } else {
            self.events.push_back(GameEvent::EntityMoving {
                id: EntityId::object(i64::from(echo.uid)),
                from,
                to,
            });
        }
        true
    }

    /// Asks a walk to `to`.
    fn send_destination(&mut self, frame: WorldFrame, to: Position) -> Result<(), LinkError> {
        let (region, x, z) = frame.to_region_local(f64::from(to.x), f64::from(to.z));
        // The wire carries whole units, truncated, as the game's own client
        // sends them (OpenSRO's destmove.go).
        let payload = if frame.dungeon().is_some() {
            movement::dungeon_request(region, x as i32, to.y as i32, z as i32)
        } else {
            movement::destination_request(region, x as i16, to.y as i16, z as i16)
        };
        self.send(movement::op::REQUEST, payload)
    }

    /// A body standing at a point. False when this link cannot place it: no
    /// frame, or a different map.
    fn on_move_stop(&mut self, stop: &MoveStop) -> bool {
        let Some(frame) = self.world_frame else {
            return false;
        };
        if !frame.accepts(stop.region) {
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
            self.own_at = Some(position);
            self.events.push_back(GameEvent::SelfMoved { position });
        } else {
            self.events.push_back(GameEvent::EntityMoved {
                id: EntityId::object(i64::from(stop.uid)),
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
        self.stream.send_all(&bytes).map_err(|e| {
            self.close();
            LinkError::Failed(format!("connection error: {e}"))
        })
    }

    /// Sends the heartbeat when it is due. A failed write closes the link,
    /// and [`GameEvent::Disconnected`] tells it.
    fn beat(&mut self) {
        let now = Instant::now();
        if self.closed || self.beat_at.is_none_or(|at| now < at) {
            return;
        }
        self.beat_at = Some(now + HEARTBEAT_EVERY);
        let _ = self.send(op::PING, messages::HEARTBEAT.to_vec());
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
            match self.stream.read_now(&mut buf) {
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

impl Drop for ClientlessLink {
    /// A program that lets go of a client's bridge says so, and the client
    /// tells the server at once that no bot plays any more.
    fn drop(&mut self) {
        if self.bridge.is_some() && !self.closed {
            let _ = self.send(crate::bridge::op::DETACH, Vec::new());
        }
    }
}

impl GameLink for ClientlessLink {
    fn kind(&self) -> LinkKind {
        match &self.bridge {
            Some(bridge) if bridge.embedded => LinkKind::Embedded,
            Some(_) => LinkKind::Bridge,
            None => LinkKind::Clientless,
        }
    }

    fn poll(&mut self) -> Result<Option<GameEvent>, LinkError> {
        self.beat();
        if self.events.is_empty() {
            self.pump()?;
        }
        Ok(self.events.pop_front())
    }

    fn act(&mut self, action: Action) -> Result<(), LinkError> {
        if self.closed {
            return Err(LinkError::NotConnected);
        }
        if let Some(done) = self.act_through_bridge(&action) {
            return done;
        }
        match action {
            Action::PetAttack { pet, target } => self.send(
                crate::pet::op::COMMAND,
                crate::pet::attack_order(
                    pet_number(pet, IdSpace::Object)?,
                    pet_number(target, IdSpace::Monster)?,
                ),
            ),
            Action::PetPick { pet, item } => self.send(
                crate::pet::op::COMMAND,
                crate::pet::pick_order(
                    pet_number(pet, IdSpace::Object)?,
                    pet_number(item, IdSpace::GroundItem)?,
                ),
            ),
            Action::PetFollow { pet } => self.send(
                crate::pet::op::COMMAND,
                crate::pet::follow_order(pet_number(pet, IdSpace::Object)?),
            ),
            Action::PetRecall { pet } => self.send(
                crate::pet::op::RECALL,
                crate::pet::recall_request(pet_number(pet, IdSpace::Object)?),
            ),
            Action::UseItemOnPet { slot, pet } => {
                let target = pet_number(pet, IdSpace::Object)?;
                let payload = own::use_item_on_pet_request(&self.character, slot, target)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(own::op::USE_ITEM, payload)?;
                self.pending_uses.push_back(slot);
                Ok(())
            }
            Action::Berserk => {
                let payload = crate::berserk::request(&self.character)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(crate::berserk::op::BERSERK, payload)
            }
            Action::RevivePet { slot, pet_item } => {
                let payload =
                    own::use_item_on_pet_request(&self.character, slot, u32::from(pet_item))
                        .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(own::op::USE_ITEM, payload)?;
                self.pending_uses.push_back(slot);
                Ok(())
            }
            Action::Say { channel, to, text } => {
                let number = chat_number(channel).ok_or(LinkError::Unsupported)?;
                let to = match (channel, to) {
                    (ChatChannel::Whisper, Some(to)) if !to.is_empty() => to,
                    (ChatChannel::Whisper, _) => {
                        return Err(LinkError::Failed(
                            "a whisper needs the name of its receiver".to_owned(),
                        ));
                    }
                    _ => String::new(),
                };
                let index = self.chat_index;
                let payload = crate::chat::send_request(number, index, &to, &text)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(crate::chat::op::SEND, payload)?;
                self.chat_index = index.wrapping_add(1);
                self.chat_sent.insert(index, text);
                Ok(())
            }
            Action::PartyForm { with, flags } => self.send(
                crate::party::op::CREATE,
                crate::party::create_request(player_number(with)?, party_bits(flags)),
            ),
            Action::PartyInvite { who } => self.send(
                crate::party::op::INVITE,
                crate::party::player_request(player_number(who)?),
            ),
            Action::PartyAnswer { accept } => {
                let kind = self.invitation_kind.take().ok_or_else(|| {
                    LinkError::Failed("no invitation to a party waits for an answer".to_owned())
                })?;
                self.send(
                    crate::party::op::INVITATION,
                    crate::party::answer(kind, accept),
                )
            }
            Action::PartyLeave => self.send(crate::party::op::LEAVE, Vec::new()),
            Action::PartyKick { member } => self.send(
                crate::party::op::KICK,
                crate::party::player_request(player_number(member)?),
            ),
            Action::MoveTo(to) => {
                let frame = self.world_frame.ok_or_else(|| {
                    LinkError::Failed(
                        "the server named no frame for this zone, so a destination cannot be addressed"
                            .to_owned(),
                    )
                })?;
                // The server refuses a walk asked too far above or below the
                // height it last had from the client, which it keeps where a
                // walk was asked to even when the walk was cut short: a walk
                // to where the character stands, at its height, gives it that
                // height first. Through the game's client, the client gives
                // its own heights.
                if self.bridge.is_none() {
                    if let (Some(from), Some(here)) = (self.height_from, self.own_at) {
                        if !height_allows(from, to) && height_allows(from, here) {
                            self.send_destination(frame, here)?;
                        }
                    }
                }
                self.send_destination(frame, to)
            }
            Action::Teleport { gate, to } => self.send(
                crate::teleport::op::USE,
                crate::teleport::use_request(gate, to),
            ),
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
            // Only a monster can be attacked yet: another body is named to
            // the server in a way this link does not send.
            Action::Attack(target) if target.space == IdSpace::Monster => {
                let payload = attack::request(&self.character, target.raw)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.attack_target = Some(target.raw);
                self.send(attack::op::ATTACK, payload)
            }
            // As with the attack: only on a monster yet.
            Action::UseSkill { skill, target } if target.space == IdSpace::Monster => {
                let payload = skill::use_request(&self.character, skill, target.raw)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.attack_target = Some(target.raw);
                self.send(skill::op::USE, payload)
            }
            Action::CastSkill { skill } => {
                let payload = skill::cast_request(&self.character, skill)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(skill::op::USE, payload)?;
                self.pending_casts.push_back(skill);
                Ok(())
            }
            Action::LearnSkill { skill } => {
                let payload = skill::learn_request(&self.character, skill)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(skill::op::LEARN, payload)?;
                self.pending_learns.push_back(skill);
                Ok(())
            }
            Action::OpenNpc { npc, service } if npc.space == IdSpace::Object => {
                let id = u32::try_from(npc.raw)
                    .map_err(|_| LinkError::Failed(format!("{} is no NPC's id", npc.raw)))?;
                // The server keeps one open, and refuses another meanwhile.
                self.end_npc_talk(false)?;
                // A client selects the NPC itself.
                let stage = if self.bridge.is_some() {
                    self.send(
                        crate::town::op::NPC_OPEN,
                        crate::town::npc_open_request(id, service),
                    )?;
                    TalkStage::Opening
                } else {
                    self.send(crate::town::op::NPC_SELECT, id.to_le_bytes().to_vec())?;
                    TalkStage::Selecting
                };
                self.npc_talk = Some(NpcTalk {
                    npc: id,
                    service,
                    stage,
                    repairs: false,
                });
                Ok(())
            }
            Action::CloseNpc => {
                if !self.end_npc_talk(true)? {
                    self.events.push_back(GameEvent::NpcClosed);
                }
                Ok(())
            }
            Action::Buy { item, quantity } => {
                let payload = crate::town::buy_request(&self.character, item, quantity)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(crate::town::op::BUY, payload)?;
                self.pending_buys.push_back((item, quantity));
                Ok(())
            }
            Action::Sell { slot, quantity } => {
                let payload = crate::town::slot_request(&self.character, slot, quantity)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(crate::town::op::SELL, payload)?;
                self.pending_sells.push_back(slot);
                Ok(())
            }
            Action::Deposit { slot, quantity } => {
                let payload = crate::town::slot_request(&self.character, slot, quantity)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(crate::town::op::DEPOSIT, payload)?;
                self.pending_deposits.push_back(slot);
                Ok(())
            }
            Action::Withdraw { slot, quantity } => {
                let payload = crate::town::slot_request(&self.character, slot, quantity)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(crate::town::op::WITHDRAW, payload)?;
                self.pending_withdrawals.push_back(slot);
                Ok(())
            }
            Action::RepairAll => {
                let payload = crate::town::repair_all_request(&self.character)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(crate::town::op::REPAIR, payload)
            }
            Action::Revive { at_present_point } => self.send(
                crate::town::op::REVIVE,
                crate::town::revive_request(at_present_point),
            ),
            Action::UseItem { slot } => {
                let payload = own::use_item_request(&self.character, slot)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(own::op::USE_ITEM, payload)?;
                self.pending_uses.push_back(slot);
                Ok(())
            }
            Action::PickUp(item) if item.space == IdSpace::GroundItem => {
                let payload = ground::pick_up_request(&self.character, item.raw)
                    .map_err(|e| LinkError::Failed(e.to_string()))?;
                self.send(ground::op::PICK_UP, payload)
            }
            // Each further action is added with the message that performs it.
            _ => Err(LinkError::Unsupported),
        }
    }
}

/// Where the talk with an NPC stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TalkStage {
    /// The select is out.
    Selecting,
    /// The open is out.
    Opening,
    /// The store or storage is open.
    Open,
}

/// The talk with an NPC the link asked for.
#[derive(Debug, Clone, Copy)]
struct NpcTalk {
    npc: u32,
    service: obot_core::NpcService,
    stage: TalkStage,
    /// It said that it repairs when it was selected.
    repairs: bool,
}

/// A sale or a deposit asked of a client's bridge, by its bag slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemMove {
    Sell(u8),
    Deposit(u8),
}

/// What a link through the client's bot bridge keeps beside the rest.
#[derive(Debug, Default)]
struct BridgeState {
    /// Whether the server answered the client's declaration of the bot.
    server_knows: bool,
    /// Whether the link is inside the client's own process.
    embedded: bool,
    /// The last skill asked for, and whether on the character itself. A
    /// refusal by the bridge names only the request's opcode.
    last_skill: Option<(i64, bool)>,
    /// The item of the last pick-up asked for.
    last_pickup: Option<i64>,
    /// The channel of the last line of chat asked for.
    last_chat: Option<ChatChannel>,
    /// What the bridge refused, oldest first, as far as it is kept.
    refusals: Vec<String>,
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

    #[test]
    fn trades_repairs_and_revives() {
        use crate::town::tests::{ok_bytes, repair_bytes, revive_bytes, sell_bytes};
        use crate::town::{self, repair_code};
        use obot_core::RepairRefusal;
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                ],
            ),
            (
                town::op::BUY,
                vec![Frame::new(town::op::BUY_RESULT, ok_bytes(&Ok(())))],
            ),
            // After a trade the link asks what the character has now.
            (own::op::STATS, vec![]),
            (own::op::BAG_LIST, vec![]),
            (own::op::WORN_LIST, vec![]),
            (
                town::op::SELL,
                vec![Frame::new(town::op::SELL_RESULT, sell_bytes(&Ok(35)))],
            ),
            (own::op::STATS, vec![]),
            (own::op::BAG_LIST, vec![]),
            (own::op::WORN_LIST, vec![]),
            (
                town::op::REPAIR,
                vec![Frame::new(
                    town::op::REPAIR_RESULT,
                    repair_bytes(repair_code::NOTHING_TO_REPAIR, 0),
                )],
            ),
            (
                town::op::BUY,
                vec![Frame::new(
                    town::op::BUY_RESULT,
                    ok_bytes(&Err("insufficient gold".to_owned())),
                )],
            ),
            (
                town::op::DEPOSIT,
                vec![Frame::new(
                    town::op::DEPOSIT_RESULT,
                    ok_bytes(&Err("storage full".to_owned())),
                )],
            ),
            (
                town::op::REVIVE,
                vec![Frame::new(
                    town::op::REVIVE_RESULT,
                    revive_bytes(&Err("not dead".to_owned())),
                )],
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        // Polls until an event of the wanted kind has come, and returns it.
        let wait_for = |link: &mut ClientlessLink, want: fn(&GameEvent) -> bool| {
            let deadline = std::time::Instant::now() + TIMEOUT;
            loop {
                assert!(std::time::Instant::now() < deadline, "the event never came");
                match link.poll().unwrap() {
                    Some(event) if want(&event) => return event,
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
        };

        link.act(Action::Buy {
            item: 4,
            quantity: 20,
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::Bought { .. })),
            GameEvent::Bought {
                item: 4,
                quantity: 20
            }
        );
        link.act(Action::Sell {
            slot: 3,
            quantity: 1,
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::Sold { .. })),
            GameEvent::Sold {
                slot: Some(3),
                gold: Some(35)
            }
        );
        link.act(Action::RepairAll).unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::RepairRefused { .. })),
            GameEvent::RepairRefused {
                reason: RepairRefusal::NothingToRepair
            }
        );
        link.act(Action::Buy {
            item: 5,
            quantity: 1,
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::BuyRefused { .. })),
            GameEvent::BuyRefused {
                item: Some(5),
                reason: "insufficient gold".to_owned()
            }
        );
        link.act(Action::Deposit {
            slot: 2,
            quantity: 7,
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::DepositRefused { .. })),
            GameEvent::DepositRefused {
                slot: Some(2),
                reason: "storage full".to_owned()
            }
        );
        link.act(Action::Revive {
            at_present_point: false,
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::ReviveRefused { .. })),
            GameEvent::ReviveRefused {
                reason: "not dead".to_owned()
            }
        );
        let received = server.handle.join().unwrap();
        let sent = |opcode: u16| -> Vec<&Frame> {
            received.iter().filter(|f| f.opcode == opcode).collect()
        };
        assert_eq!(
            sent(town::op::BUY)[0].data,
            town::buy_request("Bo", 4, 20).unwrap()
        );
        assert_eq!(
            sent(town::op::SELL)[0].data,
            town::slot_request("Bo", 3, 1).unwrap()
        );
        assert_eq!(sent(town::op::REVIVE)[0].data, [1]);
    }

    #[test]
    fn follows_its_pets_and_orders_them() {
        use crate::pet::tests::data_bytes;
        use crate::pet::{self, item_state, kind};
        // Without the game's tables a pet is known by its id and health.
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                    Frame::new(
                        pet::op::DATA,
                        data_bytes(70, 11, kind::GROWTH, 300, "Fang", 0),
                    ),
                    Frame::new(
                        pet::op::ITEM_STATE,
                        vec![13 + 3, 0x40, item_state::SUMMONED],
                    ),
                    // Another field of an item is not a pet's state.
                    Frame::new(pet::op::ITEM_STATE, vec![13 + 3, 0x80, 9, 0, 0, 0]),
                ],
            ),
            (pet::op::COMMAND, vec![]),
            (
                pet::op::COMMAND,
                vec![
                    Frame::new(pet::op::COMMAND_ACK, vec![1, 8, 70, 0, 0, 0, 6, 0, 0, 0]),
                    Frame::new(
                        pet::op::COMMAND_ACK,
                        vec![2, 8, 0x9c, 0x18, 70, 0, 0, 0, 7, 0, 0, 0],
                    ),
                ],
            ),
            (pet::op::COMMAND, vec![]),
            (
                pet::op::RECALL,
                vec![
                    Frame::new(pet::op::RECALL_ACK, vec![2, 4, 0]),
                    Frame::new(pet::op::UPDATE, vec![70, 0, 0, 0, 4, 1, 0]),
                    Frame::new(pet::op::UPDATE, vec![70, 0, 0, 0, 1]),
                    Frame::new(pet::op::ITEM_STATE, vec![13 + 3, 0x40, item_state::STORED]),
                ],
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let wait_for = |link: &mut ClientlessLink, want: fn(&GameEvent) -> bool| {
            let deadline = std::time::Instant::now() + TIMEOUT;
            loop {
                assert!(std::time::Instant::now() < deadline, "the event never came");
                match link.poll().unwrap() {
                    Some(event) if want(&event) => return event,
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
        };
        let fang = EntityId::object(70);
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PetOut(_))),
            GameEvent::PetOut(Pet {
                id: fang,
                kind: PetKind::Unknown,
                name: None,
                health: 300,
                max_health: None,
                hunger: None,
                level: None,
                item_slot: None,
            })
        );
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PetItem { .. })),
            GameEvent::PetItem {
                slot: 3,
                state: PetItemState::Out,
            }
        );
        // An order names a pet, a monster and an item each by its own kind
        // of id.
        assert!(link
            .act(Action::PetAttack {
                pet: fang,
                target: EntityId::object(9),
            })
            .is_err());
        link.act(Action::PetAttack {
            pet: fang,
            target: EntityId::monster(9),
        })
        .unwrap();
        link.act(Action::PetPick {
            pet: fang,
            item: EntityId::ground_item(6),
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PetPicked { .. })),
            GameEvent::PetPicked {
                pet: fang,
                item: EntityId::ground_item(6),
            }
        );
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PetRefused { .. })),
            GameEvent::PetRefused {
                pet: Some(fang),
                item: Some(EntityId::ground_item(7)),
                reason: "the pet is busy fetching".to_owned(),
            }
        );
        link.act(Action::PetFollow { pet: fang }).unwrap();
        link.act(Action::PetRecall { pet: fang }).unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PetRefused { .. })),
            GameEvent::PetRefused {
                pet: None,
                item: None,
                reason: "the pet is too far".to_owned(),
            }
        );
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PetGone { .. })),
            GameEvent::PetGone { id: fang }
        );
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PetItem { .. })),
            GameEvent::PetItem {
                slot: 3,
                state: PetItemState::Stored,
            }
        );
        let received = server.handle.join().unwrap();
        let orders: Vec<&Frame> = received
            .iter()
            .filter(|f| f.opcode == pet::op::COMMAND)
            .collect();
        assert_eq!(orders[0].data, pet::attack_order(70, 9));
        assert_eq!(orders[1].data, pet::pick_order(70, 6));
        assert_eq!(orders[2].data, pet::follow_order(70));
        let recall = received.iter().find(|f| f.opcode == pet::op::RECALL);
        assert_eq!(recall.unwrap().data, [70, 0, 0, 0]);
    }

    #[test]
    fn reads_the_characters_states_and_tends_its_pet() {
        use crate::pet::tests::data_bytes;
        use crate::pet::{self, kind};
        use crate::status::{self, OWNER_CHARACTER, OWNER_PET};
        let status = |owner: u8, id: i64, flags: u8, value: u32| {
            let mut out = vec![owner];
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&[0, 0, flags]);
            out.extend_from_slice(&value.to_le_bytes());
            Frame::new(status::op::OBJECT_STATUS, out)
        };
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                    Frame::new(op::SELF_ID, 42i64.to_le_bytes().to_vec()),
                    Frame::new(
                        pet::op::DATA,
                        data_bytes(70, 11, kind::GROWTH, 300, "Fang", 0),
                    ),
                    // Another character's states are not the character's.
                    status(OWNER_CHARACTER, 43, 4, 0x8),
                    status(OWNER_CHARACTER, 42, 4, 0x40),
                    status(OWNER_PET, 70, 1, 120),
                    Frame::new(pet::op::UPDATE, vec![70, 0, 0, 0, 4, 0xb8, 0x0b]),
                    Frame::new(crate::berserk::op::CHAR_INFO, vec![4, 5, 9, 0, 0, 0]),
                ],
            ),
            (own::op::USE_ITEM, vec![]),
            (own::op::USE_ITEM, vec![]),
            (
                crate::berserk::op::BERSERK,
                vec![Frame::new(
                    crate::berserk::op::BERSERK_RESULT,
                    vec![1, 0, 0, 0, 0, 1],
                )],
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + TIMEOUT;
        let wait = |link: &mut ClientlessLink, seen: &mut Vec<GameEvent>, n: usize| {
            while seen.len() < n {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the events never came"
                );
                match link.poll().unwrap() {
                    Some(
                        e @ (GameEvent::Status { .. }
                        | GameEvent::PetState { .. }
                        | GameEvent::Berserk { .. }),
                    ) => seen.push(e),
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
        };
        wait(&mut link, &mut seen, 4);
        let fang = EntityId::object(70);
        let state = |health, hunger| GameEvent::PetState {
            id: fang,
            health,
            max_health: None,
            hunger,
        };
        assert_eq!(
            seen,
            [
                GameEvent::Status { mask: 0x40 },
                state(Some(120), None),
                state(None, Some(3_000)),
                GameEvent::Berserk {
                    orbs: 5,
                    active: None
                },
            ]
        );
        link.act(Action::UseItemOnPet { slot: 5, pet: fang })
            .unwrap();
        link.act(Action::RevivePet {
            slot: 6,
            pet_item: 9,
        })
        .unwrap();
        assert!(link
            .act(Action::UseItemOnPet {
                slot: 5,
                pet: EntityId::monster(70),
            })
            .is_err());
        link.act(Action::Berserk).unwrap();
        wait(&mut link, &mut seen, 5);
        assert_eq!(
            seen[4],
            GameEvent::Berserk {
                orbs: 0,
                active: Some(true)
            }
        );
        let received = server.handle.join().unwrap();
        let asked = received
            .iter()
            .find(|f| f.opcode == crate::berserk::op::BERSERK);
        assert_eq!(asked.unwrap().data, crate::berserk::request("Bo").unwrap());
        let uses: Vec<&Frame> = received
            .iter()
            .filter(|f| f.opcode == own::op::USE_ITEM)
            .collect();
        let mut on_pet = own::use_item_request("Bo", 5).unwrap();
        on_pet.extend_from_slice(&[0xc5, 70, 0, 0, 0]);
        assert_eq!(uses[0].data, on_pet);
        let mut revive = own::use_item_request("Bo", 6).unwrap();
        revive.extend_from_slice(&[0xc5, 9, 0, 0, 0]);
        assert_eq!(uses[1].data, revive);
    }

    #[test]
    fn chats_and_keeps_company() {
        use crate::chat::tests::{result_bytes, update_bytes};
        use crate::chat::{self, channel};
        use crate::party::tests::{event_bytes, full_record, info_bytes};
        use crate::party::{self, flag, invite};
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                ],
            ),
            (
                chat::op::SEND,
                vec![
                    Frame::new(chat::op::RESULT, result_bytes(true, channel::ALL, 0, 0, "")),
                    Frame::new(
                        chat::op::UPDATE,
                        update_bytes(channel::WHISPER, "Ann", "party?"),
                    ),
                ],
            ),
            (
                chat::op::SEND,
                vec![Frame::new(
                    chat::op::RESULT,
                    result_bytes(false, channel::WHISPER, 1, 0x0003, "Zed"),
                )],
            ),
            // Forming a party is refused; then an invitation arrives.
            (
                party::op::CREATE,
                vec![
                    Frame::new(party::op::CREATE_ACK, vec![2, 0x0a, 0x2c]),
                    Frame::new(
                        party::op::INVITATION,
                        vec![invite::JOIN, 9, 0, 0, 0, flag::EXP_SHARE],
                    ),
                ],
            ),
            // The answer brings the whole party, then news of it.
            (
                party::op::INVITATION,
                vec![
                    Frame::new(party::op::JOIN_ACK, vec![1, 7, 0, 0, 0]),
                    Frame::new(
                        party::op::INFO,
                        info_bytes(
                            3,
                            9,
                            flag::EXP_SHARE,
                            &[
                                full_record(9, "Ann", 30, 0xa8, "Owls"),
                                full_record(7, "Bo", 5, 0xaa, ""),
                            ],
                        ),
                    ),
                    Frame::new(party::op::EVENT, event_bytes(6, &[9, 0, 0, 0, 0x04, 0x64])),
                    Frame::new(party::op::EVENT, event_bytes(9, &[7, 0, 0, 0])),
                ],
            ),
            (
                party::op::KICK,
                vec![Frame::new(
                    party::op::EVENT,
                    event_bytes(3, &[9, 0, 0, 0, 4]),
                )],
            ),
            (party::op::INVITE, vec![]),
            (
                party::op::LEAVE,
                vec![Frame::new(party::op::EVENT, event_bytes(1, &[0x0b, 0x2c]))],
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let wait_for = |link: &mut ClientlessLink, want: fn(&GameEvent) -> bool| {
            let deadline = std::time::Instant::now() + TIMEOUT;
            loop {
                assert!(std::time::Instant::now() < deadline, "the event never came");
                match link.poll().unwrap() {
                    Some(event) if want(&event) => return event,
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
        };
        let ann = EntityId::object(9);
        let bo = EntityId::object(7);

        // What cannot be said is refused before anything is sent.
        assert_eq!(
            link.act(Action::Say {
                channel: ChatChannel::Whisper,
                to: None,
                text: "hi".to_owned(),
            }),
            Err(LinkError::Failed(
                "a whisper needs the name of its receiver".to_owned()
            ))
        );
        assert_eq!(
            link.act(Action::Say {
                channel: ChatChannel::Notice,
                to: None,
                text: "hi".to_owned(),
            }),
            Err(LinkError::Unsupported)
        );
        assert!(link.act(Action::PartyAnswer { accept: true }).is_err());
        assert!(link
            .act(Action::PartyInvite {
                who: EntityId::monster(4)
            })
            .is_err());

        link.act(Action::Say {
            channel: ChatChannel::All,
            to: None,
            text: "hello".to_owned(),
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::ChatSent { .. })),
            GameEvent::ChatSent {
                channel: ChatChannel::All,
                to: None,
                text: Some("hello".to_owned()),
            }
        );
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::Chat { .. })),
            GameEvent::Chat {
                channel: ChatChannel::Whisper,
                from: Some("Ann".to_owned()),
                text: "party?".to_owned(),
            }
        );
        link.act(Action::Say {
            channel: ChatChannel::Whisper,
            to: Some("Zed".to_owned()),
            text: "you there?".to_owned(),
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::ChatRefused { .. })),
            GameEvent::ChatRefused {
                channel: ChatChannel::Whisper,
                reason: "that player cannot be found".to_owned(),
            }
        );

        let shared = PartyFlags {
            exp_share: true,
            item_share: false,
            anyone_invites: false,
        };
        link.act(Action::PartyForm {
            with: ann,
            flags: PartyFlags {
                item_share: true,
                ..shared
            },
        })
        .unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PartyRefused { .. })),
            GameEvent::PartyRefused {
                reason: "the character's level is too low to form a party".to_owned(),
            }
        );
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PartyInvited { .. })),
            GameEvent::PartyInvited {
                by: ann,
                join: true,
                flags: shared,
            }
        );
        link.act(Action::PartyAnswer { accept: false }).unwrap();
        // One answer to one invitation.
        assert!(link.act(Action::PartyAnswer { accept: false }).is_err());
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PartyJoined(_))),
            GameEvent::PartyJoined(Party {
                id: 3,
                leader: ann,
                flags: shared,
                members: vec![
                    PartyMember {
                        id: ann,
                        name: "Ann".to_owned(),
                        level: Some(30),
                        health_tenths: Some(8),
                        mana_tenths: Some(10),
                        guild: Some("Owls".to_owned()),
                    },
                    PartyMember {
                        id: bo,
                        name: "Bo".to_owned(),
                        level: Some(5),
                        health_tenths: Some(10),
                        mana_tenths: Some(10),
                        guild: None,
                    },
                ],
            })
        );
        // A change counts health one above its tenths.
        assert_eq!(
            wait_for(&mut link, |e| matches!(
                e,
                GameEvent::PartyMemberChanged { .. }
            )),
            GameEvent::PartyMemberChanged {
                id: ann,
                level: None,
                health_tenths: Some(3),
                mana_tenths: Some(6),
                guild: None,
            }
        );
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PartyLeader(_))),
            GameEvent::PartyLeader(bo)
        );
        link.act(Action::PartyKick { member: ann }).unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(
                e,
                GameEvent::PartyMemberLeft { .. }
            )),
            GameEvent::PartyMemberLeft {
                id: ann,
                reason: PartyLeave::Kicked,
            }
        );
        link.act(Action::PartyInvite { who: ann }).unwrap();
        link.act(Action::PartyLeave).unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::PartyDissolved)),
            GameEvent::PartyDissolved
        );

        let received = server.handle.join().unwrap();
        let sent = |opcode: u16| -> Vec<&Frame> {
            received.iter().filter(|f| f.opcode == opcode).collect()
        };
        assert_eq!(
            sent(chat::op::SEND)[0].data,
            chat::send_request(channel::ALL, 0, "", "hello").unwrap()
        );
        assert_eq!(
            sent(chat::op::SEND)[1].data,
            chat::send_request(channel::WHISPER, 1, "Zed", "you there?").unwrap()
        );
        assert_eq!(sent(party::op::CREATE)[0].data, [9, 0, 0, 0, 3]);
        // A no to an invitation into a party.
        assert_eq!(sent(party::op::INVITATION)[0].data, [2, 0x17, 0x2c]);
        assert_eq!(sent(party::op::KICK)[0].data, [9, 0, 0, 0]);
        assert_eq!(sent(party::op::INVITE)[0].data, [9, 0, 0, 0]);
        assert!(sent(party::op::LEAVE)[0].data.is_empty());
    }

    /// A server that reads one frame and answers it with the frames the
    /// script gives for that opcode, in the script's order. After an answer
    /// that lets the client into the world it also reads the client's
    /// ready-to-play and its requests for the monsters, the ground items,
    /// the stats, the bag and the skill state.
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
            let mut next = |stream: &mut TcpStream, expect: u16| -> Frame {
                let mut buf = [0u8; 1024];
                let frame = loop {
                    if let Some(frame) = reader.next_frame().unwrap() {
                        if frame.opcode == crate::bot::op::HELLO && expect != frame.opcode {
                            continue;
                        }
                        break frame;
                    }
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0, "the client hung up before sending 0x{expect:04x}");
                    reader.push(&buf[..n]);
                };
                assert_eq!(frame.opcode, expect);
                frame
            };
            for (expect, answers) in script {
                received.push(next(&mut stream, expect));
                let arrivals = answers
                    .iter()
                    .filter(|f| {
                        (f.opcode == op::ENTER_WORLD_RESULT || f.opcode == op::CHANGE_ZONE_RESULT)
                            && f.data.first() == Some(&1)
                    })
                    .count();
                for answer in answers {
                    stream.write_all(&answer.encode().unwrap()).unwrap();
                }
                // A client that entered the world says at once that it is
                // ready. Every test that enters checks it here; the frame is
                // not added to what the test looks at.
                for _ in 0..arrivals {
                    let ready = next(&mut stream, op::READY_TO_PLAY);
                    assert!(ready.data.is_empty());
                    let list = next(&mut stream, monster::op::LIST_REQUEST);
                    assert_eq!(list.data, [0x07]);
                    let ground = next(&mut stream, ground::op::LIST_REQUEST);
                    assert!(ground.data.is_empty());
                    for request in [
                        own::op::STATS,
                        own::op::BAG_LIST,
                        own::op::WORN_LIST,
                        skill::op::STATE,
                    ] {
                        let named = next(&mut stream, request);
                        assert_eq!(named.data, [2, 0, b'B', b'o']);
                    }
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
                GameEvent::Speed(50.0),
                GameEvent::EntityAppeared {
                    id: EntityId::object(77),
                    kind: EntityKind::Player,
                    position: Position {
                        x: 1.0,
                        y: 2.0,
                        z: 3.0,
                    },
                },
                GameEvent::SelfId(EntityId::object(42)),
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
    fn tells_the_server_that_it_is_there() {
        let beat = Frame::new(op::PING_ECHO, messages::HEARTBEAT.to_vec());
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                ],
            ),
            (op::PING, vec![beat.clone()]),
            (op::PING, vec![beat]),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();

        // Not at once, and then once each time it is due.
        let first = link.beat_at.expect("a heartbeat of its own");
        assert!(first > Instant::now());
        while link.poll().unwrap().is_some() {}
        assert_eq!(link.beat_at, Some(first));
        // The server hangs up after the second, which that very poll may see.
        let mut gone = false;
        for _ in 0..2 {
            let now = Instant::now();
            link.beat_at = Some(now);
            gone = link.poll().unwrap() == Some(GameEvent::Disconnected);
            assert!(link.beat_at.is_some_and(|at| at >= now + HEARTBEAT_EVERY));
        }
        if !gone {
            drain(&mut link);
        }

        let received = server.handle.join().unwrap();
        assert_eq!(received[1].data, [0xFF; 4]);
        assert_eq!(received[2].data, [0xFF; 4]);
        // The echo says nothing new, and is not a message it does not know.
        assert!(link.unhandled().is_empty());

        // Closed: nothing is written any more.
        link.beat_at = Some(Instant::now());
        assert!(link.poll().unwrap().is_none());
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
        assert_eq!(bot.step(Duration::ZERO).unwrap().events, 6);
        let world = bot.world();
        assert!(world.connected() && world.in_world());
        assert_eq!(world.zone(), "testzone");
        assert_eq!(world.frame(), "1/2");
        assert_eq!(world.health().map(|h| h.percent()), Some(90));
        assert_eq!(world.entities().count(), 2);
        assert_eq!(
            world.entity(EntityId::object(78)).map(|e| e.kind),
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
    fn says_that_it_is_a_bot_before_it_logs_in() {
        use crate::bot;
        // A server that takes note.
        let server = serve(vec![
            (
                bot::op::HELLO,
                vec![Frame::new(bot::op::ANSWER, vec![1, 1, 2])],
            ),
            (op::LOGIN, vec![Frame::new(op::LOGIN_RESULT, ok())]),
        ]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        assert_eq!(session.declared(), Declared::NotYet);
        session.login("user", "secret").unwrap();
        assert_eq!(
            session.declared(),
            Declared::Accepted(bot::Policy::BuiltInOnly)
        );
        assert_eq!(
            session.declared().words(),
            "the server knows this is a bot; its policy: only the game's built-in bot is allowed"
        );
        let received = server.handle.join().unwrap();
        assert_eq!(received[0].data, bot::hello(bot::kind::NO_CLIENT, true));

        // With a device id: it goes first, then the declaration, then the
        // login.
        let id: [u8; 32] = std::array::from_fn(|i| 0x40 + i as u8);
        let server = serve(vec![
            (bot::device::HELLO, vec![]),
            (
                bot::op::HELLO,
                vec![Frame::new(bot::op::ANSWER, vec![1, 1, 1])],
            ),
            (op::LOGIN, vec![Frame::new(op::LOGIN_RESULT, ok())]),
        ]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        session.set_device(id);
        session.login("user", "secret").unwrap();
        let received = server.handle.join().unwrap();
        assert_eq!(received[0].data, bot::device::hello(&id));

        // A server that predates the declaration: no answer, and the login
        // goes on.
        let server = serve(vec![(op::LOGIN, vec![Frame::new(op::LOGIN_RESULT, ok())])]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        session.login("user", "secret").unwrap();
        assert_eq!(session.declared(), Declared::Unanswered);
        server.handle.join().unwrap();

        // An answer of another version says nothing this link relies on.
        let server = serve(vec![
            (
                bot::op::HELLO,
                vec![Frame::new(bot::op::ANSWER, vec![2, 2, 3])],
            ),
            (op::LOGIN, vec![Frame::new(op::LOGIN_RESULT, ok())]),
        ]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        session.login("user", "secret").unwrap();
        assert_eq!(session.declared(), Declared::Unanswered);
        server.handle.join().unwrap();
    }

    #[test]
    fn a_server_that_allows_no_bots_refuses_the_login() {
        use crate::bot;
        // The server answers, reads the request that was already on its way
        // without acting on it, and hangs up: what OpenSRO's server does
        // (its docs/protocol/bot_hello.md), so that the answer is not lost
        // to a connection reset.
        for script in [
            vec![
                (
                    bot::op::HELLO,
                    vec![Frame::new(bot::op::ANSWER, vec![1, 2, 3])],
                ),
                (op::LOGIN, vec![]),
            ],
            vec![
                (
                    bot::op::HELLO,
                    vec![Frame::new(bot::op::ANSWER, vec![1, 4, 1])],
                ),
                (op::LOGIN, vec![]),
            ],
        ] {
            let server = serve(script);
            let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
            let err = session.login("user", "secret").unwrap_err();
            let ClientError::BotRefused(answer) = &err else {
                panic!("{err}");
            };
            assert!(answer.verdict.refusal().is_some());
            assert!(err.to_string().contains("its policy: bots are"), "{err}");
            assert_eq!(session.declared(), Declared::NotYet);
            server.handle.join().unwrap();
        }
        let refused = ClientError::BotRefused(bot::Answer {
            verdict: bot::Verdict::NoBots,
            policy: bot::Policy::Refused,
        });
        assert_eq!(
            refused.to_string(),
            "this server allows no bots (its policy: bots are not allowed)"
        );
        // An account is not made either: the declaration goes before a
        // registration too, once, and the login after it sends no second.
        let server = serve(vec![
            (
                bot::op::HELLO,
                vec![Frame::new(bot::op::ANSWER, vec![1, 2, 3])],
            ),
            (op::REGISTER, vec![]),
        ]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        assert!(matches!(
            session.register("user", "secret"),
            Err(ClientError::BotRefused(_))
        ));
        server.handle.join().unwrap();
        let server = serve(vec![
            (
                bot::op::HELLO,
                vec![Frame::new(bot::op::ANSWER, vec![1, 1, 1])],
            ),
            (op::REGISTER, vec![Frame::new(op::REGISTER_RESULT, ok())]),
            (op::LOGIN, vec![Frame::new(op::LOGIN_RESULT, ok())]),
        ]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        session.register("user", "secret").unwrap();
        assert_eq!(session.declared(), Declared::Accepted(bot::Policy::Allowed));
        session.login("user", "secret").unwrap();
        // The scripted server passes over a hello it does not expect, so
        // count what the client sent: the three frames and no more.
        assert_eq!(server.handle.join().unwrap().len(), 3);

        // A refusal still wins when the login itself was answered.
        let server = serve(vec![
            (
                bot::op::HELLO,
                vec![Frame::new(bot::op::ANSWER, vec![1, 3, 2])],
            ),
            (op::LOGIN, vec![Frame::new(op::LOGIN_RESULT, ok())]),
        ]);
        let mut session = Session::connect(server.addr, TIMEOUT).unwrap();
        assert!(matches!(
            session.login("user", "secret"),
            Err(ClientError::BotRefused(_))
        ));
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
    fn gives_its_own_height_first_after_a_walk_asked_far_above() {
        use crate::movement::tests::field_echo;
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
            // A walk up a slope, taken (and cut short at a wall, say).
            (
                movement::op::REQUEST,
                vec![Frame::new(
                    movement::op::ECHO,
                    field_echo(42, (region, 1012, 150, 1040), (region, 9705, 0.0, 9800)),
                )],
            ),
            // The walk to where the character stands, taken.
            (
                movement::op::REQUEST,
                vec![Frame::new(
                    movement::op::ECHO,
                    field_echo(42, (region, 970, 0, 980), (region, 9705, 0.0, 9800)),
                )],
            ),
            (movement::op::REQUEST, vec![]),
            (movement::op::REQUEST, vec![]),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let at = |x, y, z| Position { x, y, z };

        let echoed = |link: &mut ClientlessLink| {
            let start = Instant::now();
            loop {
                assert!(start.elapsed() < TIMEOUT, "the echo did not arrive");
                match link.poll().unwrap() {
                    Some(GameEvent::SelfMoving { .. }) => break,
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(2)),
                }
            }
        };

        link.act(Action::MoveTo(at(52.0, 150.0, -80.0))).unwrap();
        echoed(&mut link);
        // 150 under a point 8 away: the server would refuse it, so a walk to
        // where the character stands, at its height, goes first.
        link.act(Action::MoveTo(at(60.0, 0.0, -80.0))).unwrap();
        echoed(&mut link);
        // That height given, a walk the rule lets through goes alone.
        link.act(Action::MoveTo(at(70.0, 20.0, -80.0))).unwrap();
        drain(&mut link);

        let received = server.handle.join().unwrap();
        assert_eq!(
            received[2].data,
            movement::destination_request(region, 970, 0, 980)
        );
        assert_eq!(
            received[3].data,
            movement::destination_request(region, 1020, 0, 1040)
        );
        assert_eq!(
            received[4].data,
            movement::destination_request(region, 1030, 20, 1040)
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
                    id: EntityId::object(77),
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
                    id: EntityId::object(77),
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

    /// The frames of one spawn group, its body cut in two pieces.
    fn group_frames(kind: u8, count: u16, body: &[u8]) -> Vec<Frame> {
        let mut begin = vec![kind];
        begin.extend_from_slice(&count.to_le_bytes());
        let (a, b) = body.split_at(body.len() / 2);
        vec![
            Frame::new(spawn::op::GROUP_BEGIN, begin),
            Frame::new(spawn::op::GROUP_DATA, a.to_vec()),
            Frame::new(spawn::op::GROUP_DATA, b.to_vec()),
            Frame::new(spawn::op::GROUP_END, vec![]),
        ]
    }

    /// What a server sends about three bodies: a group with the character's
    /// own record, a walking player and a named NPC; a second NPC alone; and
    /// their removal.
    fn spawn_script() -> Vec<Frame> {
        use crate::spawn::tests::{npc_bytes, player_bytes};
        let region = 0x0102;
        let mut body = player_bytes(42, "Me", region, (960.0, 0.0, 960.0), None, &[], true);
        body.extend(player_bytes(
            77,
            "Dana",
            region,
            (970.0, 5.0, 950.0),
            Some((region, 960, 0, 960)),
            &[],
            true,
        ));
        body.extend(npc_bytes(7, region, (960.0, 1.0, 960.0), Some("Smith")));
        let mut single = npc_bytes(8, region, (961.0, 1.0, 960.0), None);
        single.push(4);
        let mut despawns = 77u32.to_le_bytes().to_vec();
        despawns.extend_from_slice(&8u32.to_le_bytes());

        let mut frames = vec![
            Frame::new(op::START_RESULT, vec![1]),
            Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
            Frame::new(op::SELF_ID, 42i64.to_le_bytes().to_vec()),
        ];
        frames.extend(group_frames(spawn::GROUP_SPAWN, 3, &body));
        frames.push(Frame::new(spawn::op::SINGLE_SPAWN, single));
        frames.push(Frame::new(
            spawn::op::SINGLE_DESPAWN,
            7u32.to_le_bytes().to_vec(),
        ));
        frames.extend(group_frames(spawn::GROUP_DESPAWN, 2, &despawns));
        frames
    }

    #[test]
    fn sees_bodies_come_and_go_with_the_tables() {
        let server = serve(vec![(op::START, spawn_script())]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        link.set_ref_types(Box::new(crate::spawn::tests::types()));
        let events = drain(&mut link);

        let at = |x, y, z| Position { x, y, z };
        let dana = EntityId::object(77);
        assert_eq!(
            events[4..],
            [
                GameEvent::SelfId(EntityId::object(42)),
                GameEvent::EntityAppeared {
                    id: dana,
                    kind: EntityKind::Player,
                    position: at(10.0, 5.0, 10.0),
                },
                GameEvent::EntityNamed {
                    id: dana,
                    name: "Dana".to_owned(),
                },
                GameEvent::EntityMoving {
                    id: dana,
                    from: at(10.0, 5.0, 10.0),
                    to: at(0.0, 0.0, 0.0),
                },
                GameEvent::EntityAppeared {
                    id: EntityId::object(7),
                    kind: EntityKind::Npc,
                    position: at(0.0, 1.0, 0.0),
                },
                GameEvent::EntityNamed {
                    id: EntityId::object(7),
                    name: "Smith".to_owned(),
                },
                GameEvent::NpcOffers {
                    npc: EntityId::object(7),
                    repairs: true,
                },
                GameEvent::EntityAppeared {
                    id: EntityId::object(8),
                    kind: EntityKind::Npc,
                    position: at(1.0, 1.0, 0.0),
                },
                GameEvent::NpcOffers {
                    npc: EntityId::object(8),
                    repairs: false,
                },
                GameEvent::EntityGone {
                    id: EntityId::object(7)
                },
                GameEvent::EntityGone { id: dana },
                GameEvent::EntityGone {
                    id: EntityId::object(8)
                },
                GameEvent::Disconnected,
            ]
        );
        assert!(link.spawn_problems().is_empty());
        assert!(link.unhandled().is_empty());
        server.handle.join().unwrap();
    }

    #[test]
    fn without_the_tables_spawns_are_counted_and_removals_still_read() {
        let server = serve(vec![(op::START, spawn_script())]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let events = drain(&mut link);
        assert_eq!(
            events[4..],
            [
                GameEvent::SelfId(EntityId::object(42)),
                GameEvent::EntityGone {
                    id: EntityId::object(7)
                },
                GameEvent::EntityGone {
                    id: EntityId::object(77)
                },
                GameEvent::EntityGone {
                    id: EntityId::object(8)
                },
                GameEvent::Disconnected,
            ]
        );
        assert_eq!(link.unhandled().get(&spawn::op::GROUP_BEGIN), Some(&1));
        assert_eq!(link.unhandled().get(&spawn::op::SINGLE_SPAWN), Some(&1));
        server.handle.join().unwrap();
    }

    #[test]
    fn a_group_it_cannot_finish_is_reported_and_the_rest_goes_on() {
        use crate::spawn::tests::{npc_bytes, MONSTER_REF};
        let mut body = npc_bytes(7, 0x0102, (960.0, 1.0, 960.0), None);
        body.extend_from_slice(&MONSTER_REF.to_le_bytes());
        body.extend_from_slice(&[0; 30]);
        let mut frames = vec![
            Frame::new(op::START_RESULT, vec![1]),
            Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
        ];
        frames.extend(group_frames(spawn::GROUP_SPAWN, 2, &body));
        frames.push(Frame::new(
            spawn::op::SINGLE_DESPAWN,
            7u32.to_le_bytes().to_vec(),
        ));
        // Pieces of a group that was never started.
        frames.push(Frame::new(spawn::op::GROUP_DATA, vec![1, 2, 3]));
        frames.push(Frame::new(spawn::op::GROUP_END, vec![]));
        let server = serve(vec![(op::START, frames)]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        link.set_ref_types(Box::new(crate::spawn::tests::types()));
        let events = drain(&mut link);
        assert_eq!(
            events[4..],
            [
                GameEvent::EntityAppeared {
                    id: EntityId::object(7),
                    kind: EntityKind::Npc,
                    position: Position {
                        x: 0.0,
                        y: 1.0,
                        z: 0.0
                    },
                },
                GameEvent::NpcOffers {
                    npc: EntityId::object(7),
                    repairs: false,
                },
                GameEvent::EntityGone {
                    id: EntityId::object(7)
                },
                GameEvent::Disconnected,
            ]
        );
        assert_eq!(link.spawn_problems().len(), 1);
        assert!(
            link.spawn_problems()[0].contains("not read yet"),
            "{:?}",
            link.spawn_problems()
        );
        assert_eq!(link.unhandled().get(&spawn::op::GROUP_DATA), Some(&1));
        assert_eq!(link.unhandled().get(&spawn::op::GROUP_END), Some(&1));
        server.handle.join().unwrap();
    }

    #[test]
    fn follows_monsters_from_the_list_to_their_end() {
        use crate::monster::tests::{list_page, motion_bytes, moved_bytes, snapshot_bytes};
        let wolf = snapshot_bytes(1, "Wolf", "MOB_WOLF", (10.0, 1.0, 20.0), 100, 100, 3, 0);
        let bear = snapshot_bytes(2, "", "MOB_BEAR", (30.0, 2.0, 40.0), 500, 250, 9, 0x101);
        let mut cub = snapshot_bytes(3, "Cub", "MOB_CUB", (5.0, 0.0, 6.0), 40, 40, 1, 0);
        cub.extend_from_slice(&0.5f32.to_le_bytes());
        let mut damaged = 1i64.to_le_bytes().to_vec();
        damaged.extend_from_slice(&30i32.to_le_bytes());
        damaged.extend_from_slice(&70i32.to_le_bytes());
        let mut left = 2u16.to_le_bytes().to_vec();
        left.extend_from_slice(&2i64.to_le_bytes());
        left.extend_from_slice(&99i64.to_le_bytes());
        let frames = vec![
            Frame::new(op::START_RESULT, vec![1]),
            Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
            Frame::new(monster::op::LIST_RESULT, list_page(&[wolf], Some((0, 2)))),
            Frame::new(monster::op::LIST_RESULT, list_page(&[bear], Some((1, 2)))),
            Frame::new(
                monster::op::MOTION_LIST,
                motion_bytes(&[(2, (35.0, 40.0), 16.0, 0)]),
            ),
            Frame::new(
                monster::op::MOVED,
                moved_bytes(1, (11.0, 21.0), (15.0, 25.0), 50.0, 1),
            ),
            Frame::new(
                monster::op::MOVED,
                moved_bytes(1, (15.0, 25.0), (15.0, 25.0), 0.0, 0),
            ),
            Frame::new(monster::op::DAMAGED, damaged),
            Frame::new(monster::op::LEFT, left),
            Frame::new(monster::op::DIED, 1i64.to_le_bytes().to_vec()),
            Frame::new(monster::op::SPAWNED, cub),
            // About a monster the link was never shown.
            Frame::new(
                monster::op::MOVED,
                moved_bytes(50, (0.0, 0.0), (1.0, 1.0), 16.0, 0),
            ),
        ];
        let server = serve(vec![(op::START, frames)]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let events = drain(&mut link);

        let at = |x, y, z| Position { x, y, z };
        let hp = |current, max| Gauge { current, max };
        let (wolf, bear, cub) = (
            EntityId::monster(1),
            EntityId::monster(2),
            EntityId::monster(3),
        );
        let appeared = |id, position| GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Monster,
            position,
        };
        let named = |id, name: &str| GameEvent::EntityNamed {
            id,
            name: name.to_owned(),
        };
        let health = |id, health| GameEvent::EntityHealth { id, health };
        assert_eq!(
            events[4..],
            [
                appeared(wolf, at(10.0, 1.0, 20.0)),
                named(wolf, "Wolf"),
                GameEvent::EntityRank {
                    id: wolf,
                    rank: 0,
                    party: false,
                    level: 3
                },
                health(wolf, hp(100, 100)),
                appeared(bear, at(30.0, 2.0, 40.0)),
                named(bear, "MOB_BEAR"),
                GameEvent::EntityRank {
                    id: bear,
                    rank: 1,
                    party: true,
                    level: 9
                },
                health(bear, hp(250, 500)),
                GameEvent::EntityMoving {
                    id: bear,
                    from: at(30.0, 2.0, 40.0),
                    to: at(35.0, 2.0, 40.0),
                },
                GameEvent::EntitySpeed {
                    id: bear,
                    speed: 16.0,
                },
                GameEvent::EntityMoving {
                    id: wolf,
                    from: at(11.0, 1.0, 21.0),
                    to: at(15.0, 1.0, 25.0),
                },
                GameEvent::EntitySpeed {
                    id: wolf,
                    speed: 50.0,
                },
                GameEvent::EntityMoved {
                    id: wolf,
                    position: at(15.0, 1.0, 25.0),
                },
                health(wolf, hp(70, 100)),
                GameEvent::EntityGone { id: bear },
                GameEvent::EntityDied { id: wolf },
                GameEvent::EntityGone { id: wolf },
                appeared(cub, at(5.0, 0.0, 6.0)),
                named(cub, "Cub"),
                GameEvent::EntityRank {
                    id: cub,
                    rank: 0,
                    party: false,
                    level: 1
                },
                health(cub, hp(40, 40)),
                GameEvent::Disconnected,
            ]
        );
        assert_eq!(link.unhandled().get(&monster::op::MOVED), Some(&1));
        assert_eq!(link.unhandled().len(), 1);
        server.handle.join().unwrap();
    }

    #[test]
    fn a_new_list_is_the_whole_view_and_a_refused_one_changes_nothing() {
        use crate::monster::tests::{list_page, snapshot_bytes};
        let wolf = snapshot_bytes(1, "Wolf", "MOB_WOLF", (10.0, 1.0, 20.0), 100, 100, 3, 0);
        let bear = snapshot_bytes(2, "Bear", "MOB_BEAR", (30.0, 2.0, 40.0), 500, 250, 9, 0);
        let bear_later = snapshot_bytes(2, "Bear", "MOB_BEAR", (31.0, 2.0, 40.0), 500, 200, 9, 0);
        let mut refused = 4u16.to_le_bytes().to_vec();
        refused.extend_from_slice(b"busy");
        let frames = vec![
            Frame::new(op::START_RESULT, vec![1]),
            Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
            Frame::new(monster::op::LIST_RESULT, list_page(&[wolf, bear], None)),
            Frame::new(monster::op::LIST_RESULT, refused),
            Frame::new(monster::op::LIST_RESULT, list_page(&[bear_later], None)),
        ];
        let server = serve(vec![(op::START, frames)]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let events = drain(&mut link);
        let bear = EntityId::monster(2);
        assert_eq!(
            events[12..],
            [
                GameEvent::EntityGone {
                    id: EntityId::monster(1)
                },
                GameEvent::EntityMoved {
                    id: bear,
                    position: Position {
                        x: 31.0,
                        y: 2.0,
                        z: 40.0
                    },
                },
                GameEvent::EntityHealth {
                    id: bear,
                    health: Gauge {
                        current: 200,
                        max: 500
                    },
                },
                GameEvent::Disconnected,
            ]
        );
        assert_eq!(
            link.spawn_problems(),
            ["the monster list was refused: busy"]
        );
        server.handle.join().unwrap();
    }

    #[test]
    fn attacks_a_monster_and_reports_refusals_blows_and_the_kill() {
        use crate::attack::tests::{blow, refusal, result_bytes};
        use crate::monster::tests::{list_page, snapshot_bytes};
        let wolf = snapshot_bytes(1, "Wolf", "MOB_WOLF", (10.0, 1.0, 20.0), 100, 100, 3, 0);
        let hurt = attack::AttackResult {
            player_damage_taken: 5,
            player_hp: 7,
            player_critical: true,
            ..blow(1, 30, 70)
        };
        let kill = attack::AttackResult {
            monster_died: true,
            exp_gained: 12,
            ..blow(1, 70, 0)
        };
        let results = [
            refusal(Some(1), "too far away"),
            // A refusal that names no monster is about the one asked for.
            refusal(None, "cannot attack while untouchable"),
            hurt,
            kill,
        ];
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                    Frame::new(monster::op::LIST_RESULT, list_page(&[wolf], None)),
                ],
            ),
            (
                attack::op::ATTACK,
                results
                    .iter()
                    .map(|r| Frame::new(attack::op::RESULT, result_bytes(r)))
                    .collect(),
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let max_hp = u32::try_from(link.entered().max_hp).unwrap();
        let wolf = EntityId::monster(1);

        // A body that is not a monster cannot be attacked yet.
        assert_eq!(
            link.act(Action::Attack(EntityId::object(1))),
            Err(LinkError::Unsupported)
        );

        let deadline = std::time::Instant::now() + TIMEOUT;
        let mut seen = false;
        while !seen {
            assert!(std::time::Instant::now() < deadline, "the list never came");
            match link.poll().unwrap() {
                Some(event) => seen = matches!(event, GameEvent::EntityHealth { .. }),
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
        link.act(Action::Attack(wolf)).unwrap();
        let events = drain(&mut link);
        assert_eq!(
            events,
            [
                GameEvent::AttackRefused {
                    target: Some(wolf),
                    reason: "too far away".to_owned(),
                },
                GameEvent::AttackRefused {
                    target: Some(wolf),
                    reason: "cannot attack while untouchable".to_owned(),
                },
                GameEvent::AttackLanded {
                    target: wolf,
                    damage: 30,
                    critical: true,
                },
                GameEvent::EntityHealth {
                    id: wolf,
                    health: Gauge {
                        current: 70,
                        max: 100
                    },
                },
                GameEvent::Health(Gauge {
                    current: 7,
                    max: max_hp
                }),
                GameEvent::AttackLanded {
                    target: wolf,
                    damage: 70,
                    critical: false,
                },
                GameEvent::ExpGained { exp: 12 },
                GameEvent::EntityDied { id: wolf },
                GameEvent::EntityGone { id: wolf },
                GameEvent::Disconnected,
            ]
        );
        assert!(link.unhandled().is_empty());
        let received = server.handle.join().unwrap();
        assert_eq!(
            received.last().unwrap().data,
            attack::request("Bo", 1).unwrap()
        );
    }

    #[test]
    fn a_relocation_is_a_new_arrival() {
        use crate::monster::tests::{list_page, snapshot_bytes};
        let wolf = snapshot_bytes(1, "Wolf", "MOB_WOLF", (10.0, 1.0, 20.0), 100, 100, 3, 0);
        let bear = snapshot_bytes(2, "Bear", "MOB_BEAR", (30.0, 2.0, 40.0), 500, 500, 9, 0);
        let mut moved = vec![1, 0, 0, 4, 0];
        moved.extend_from_slice(b"town");
        for f in [100.0f32, 5.0, -200.0] {
            moved.extend_from_slice(&f.to_le_bytes());
        }
        moved.extend_from_slice(&[0, 0, 3, 0]);
        moved.extend_from_slice(b"3/4");
        // The fake server reads the second ready-to-play and list request
        // after these, which is the proof that the link sent them.
        let frames = vec![
            Frame::new(op::START_RESULT, vec![1]),
            Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
            Frame::new(monster::op::LIST_RESULT, list_page(&[wolf], None)),
            Frame::new(op::CHANGE_ZONE_RESULT, moved),
            // The old place's monster is forgotten: a leg for it is not placed.
            Frame::new(
                monster::op::MOVED,
                crate::monster::tests::moved_bytes(1, (0.0, 0.0), (1.0, 1.0), 16.0, 0),
            ),
            Frame::new(monster::op::LIST_RESULT, list_page(&[bear], None)),
        ];
        let server = serve(vec![(op::START, frames)]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let events = drain(&mut link);
        let bear = EntityId::monster(2);
        assert_eq!(
            events[8..],
            [
                GameEvent::EnteredWorld {
                    zone: "town".to_owned(),
                    frame: "3/4".to_owned(),
                    position: Position {
                        x: 100.0,
                        y: 5.0,
                        z: -200.0
                    },
                },
                GameEvent::EntityAppeared {
                    id: bear,
                    kind: EntityKind::Monster,
                    position: Position {
                        x: 30.0,
                        y: 2.0,
                        z: 40.0
                    },
                },
                GameEvent::EntityNamed {
                    id: bear,
                    name: "Bear".to_owned(),
                },
                GameEvent::EntityRank {
                    id: bear,
                    rank: 0,
                    party: false,
                    level: 9,
                },
                GameEvent::EntityHealth {
                    id: bear,
                    health: Gauge {
                        current: 500,
                        max: 500
                    },
                },
                GameEvent::Disconnected,
            ]
        );
        assert_eq!(link.unhandled().get(&monster::op::MOVED), Some(&1));
        server.handle.join().unwrap();
    }

    #[test]
    fn sees_ground_items_and_picks_one_up() {
        use crate::ground::tests::{item, list_bytes, removed_bytes, result_bytes, spawned_bytes};
        let mut coin = item(5, 1, 30, (1.0, 0.0, 2.0), Some(42));
        coin.gold = true;
        let mut sword = item(6, 777, 1, (3.0, 0.0, 4.0), Some(99));
        sword.dropper = Some(31);
        let refused = ground::PickUpResult {
            code: ground::code::TOO_FAR,
            id: 6,
            item_id: 0,
            quantity: 0,
            gold: false,
        };
        let picked = ground::PickUpResult {
            code: 0,
            id: 6,
            item_id: 777,
            quantity: 1,
            gold: false,
        };
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                    Frame::new(ground::op::LIST_RESULT, list_bytes(&[coin])),
                    Frame::new(ground::op::SPAWNED, spawned_bytes(&sword)),
                    Frame::new(ground::op::OWNER_RELEASED, 6i64.to_le_bytes().to_vec()),
                    Frame::new(ground::op::REMOVED, removed_bytes(5, 1, 0)),
                ],
            ),
            (
                ground::op::PICK_UP,
                vec![
                    Frame::new(ground::op::PICK_UP_RESULT, result_bytes(&refused)),
                    Frame::new(ground::op::PICK_UP_RESULT, result_bytes(&picked)),
                    Frame::new(ground::op::REMOVED, removed_bytes(6, 0, 42)),
                ],
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let (coin, sword) = (EntityId::ground_item(5), EntityId::ground_item(6));

        // Only an item on the ground can be picked up.
        assert_eq!(
            link.act(Action::PickUp(EntityId::monster(6))),
            Err(LinkError::Unsupported)
        );

        let deadline = std::time::Instant::now() + TIMEOUT;
        let mut before = Vec::new();
        while before.last() != Some(&GameEvent::EntityGone { id: coin }) {
            assert!(std::time::Instant::now() < deadline, "the items never came");
            match link.poll().unwrap() {
                Some(event) => before.push(event),
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
        let on_ground = |id, x, z| GameEvent::EntityAppeared {
            id,
            kind: EntityKind::GroundItem,
            position: Position { x, y: 0.0, z },
        };
        let sword_is = |owner| GameEvent::EntityItem {
            id: sword,
            item: GroundItem {
                item_id: 777,
                quantity: 1,
                gold: false,
                owner,
            },
        };
        assert_eq!(
            before[4..],
            [
                on_ground(coin, 1.0, 2.0),
                GameEvent::EntityItem {
                    id: coin,
                    item: GroundItem {
                        item_id: 1,
                        quantity: 30,
                        gold: true,
                        owner: Some(42),
                    },
                },
                on_ground(sword, 3.0, 4.0),
                sword_is(Some(99)),
                sword_is(None),
                GameEvent::EntityGone { id: coin },
            ]
        );

        link.act(Action::PickUp(sword)).unwrap();
        assert_eq!(
            drain(&mut link),
            [
                GameEvent::PickUpRefused {
                    id: sword,
                    reason: PickUpRefusal::TooFar,
                },
                GameEvent::PickedUp {
                    id: sword,
                    item_id: 777,
                    quantity: 1,
                    gold: false,
                },
                GameEvent::EntityGone { id: sword },
                GameEvent::Disconnected,
            ]
        );
        assert!(link.unhandled().is_empty());
        let received = server.handle.join().unwrap();
        assert_eq!(
            received.last().unwrap().data,
            ground::pick_up_request("Bo", 6).unwrap()
        );
    }

    #[test]
    fn follows_buffs_and_speeds_and_uses_a_skill_on_the_character_itself() {
        use crate::attack::tests::{blow, refusal, result_bytes};
        use crate::buff::tests::{end_bytes, start_bytes};
        let start = buff::Start {
            owner: 42,
            monster: false,
            skill: 77,
            token: 5,
            remaining_ms: Some(59_000),
            run_speed: 65,
        };
        let end = buff::End {
            owner: 42,
            monster: false,
            tokens: vec![5],
            run_speed: 50,
        };
        let bare_speed = buff::End {
            owner: 7,
            monster: true,
            tokens: vec![],
            run_speed: 80,
        };
        let mut change = 42u32.to_le_bytes().to_vec();
        change.extend_from_slice(&16.0f32.to_le_bytes());
        change.extend_from_slice(&0.0f32.to_le_bytes());
        let own = |r: attack::AttackResult| attack::AttackResult {
            self_cast: true,
            ..r
        };
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                    Frame::new(buff::op::START, start_bytes(&start, 60_000)),
                    Frame::new(buff::op::END, end_bytes(&end)),
                    Frame::new(buff::op::END, end_bytes(&bare_speed)),
                    // A run speed of nothing is left out.
                    Frame::new(buff::op::SPEED_CHANGE, change),
                ],
            ),
            (
                skill::op::USE,
                vec![
                    Frame::new(
                        attack::op::RESULT,
                        result_bytes(&own(refusal(None, "not enough mana"))),
                    ),
                    Frame::new(attack::op::RESULT, result_bytes(&own(blow(0, 0, 0)))),
                ],
            ),
            (skill::op::USE, vec![]),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        link.act(Action::CastSkill { skill: 77 }).unwrap();
        link.act(Action::CastSkill { skill: 78 }).unwrap();
        let events = drain(&mut link);
        let me = EntityId::object(42);
        assert_eq!(
            events[2..],
            [
                GameEvent::Health(Gauge {
                    current: u32::try_from(link.entered().hp).unwrap(),
                    max: u32::try_from(link.entered().max_hp).unwrap(),
                }),
                GameEvent::Speed(50.0),
                GameEvent::BuffStarted {
                    owner: me,
                    skill: 77,
                    token: 5,
                    remaining: Some(Duration::from_secs(59)),
                },
                GameEvent::EntitySpeed {
                    id: me,
                    speed: 65.0
                },
                GameEvent::BuffEnded {
                    owner: me,
                    tokens: vec![5],
                },
                GameEvent::EntitySpeed {
                    id: me,
                    speed: 50.0
                },
                GameEvent::EntitySpeed {
                    id: EntityId::monster(7),
                    speed: 80.0
                },
                GameEvent::SkillRefused {
                    skill: 77,
                    reason: "not enough mana".to_owned(),
                },
                GameEvent::SkillUsed { skill: 78 },
                GameEvent::Disconnected,
            ]
        );
        assert!(link.unhandled().is_empty());
        let received = server.handle.join().unwrap();
        assert_eq!(
            received.last().unwrap().data,
            skill::cast_request("Bo", 78).unwrap()
        );
    }

    #[test]
    fn tells_the_skills_learns_one_and_uses_one_on_a_monster() {
        use crate::attack::tests::{blow, refusal, result_bytes};
        use crate::monster::tests::{list_page, snapshot_bytes};
        use crate::skill::tests::{learn_bytes, state_bytes};
        let wolf = snapshot_bytes(1, "Wolf", "MOB_WOLF", (10.0, 1.0, 20.0), 100, 100, 3, 0);
        let state = |points, known: &[i64]| {
            state_bytes(&Ok(skill::State {
                level: 5,
                skill_points: points,
                masteries: vec![(257, 3)],
                known: known.to_vec(),
            }))
        };
        let skilled = attack::AttackResult {
            skill: Some(9),
            ..blow(1, 30, 70)
        };
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                    Frame::new(monster::op::LIST_RESULT, list_page(&[wolf], None)),
                    Frame::new(skill::op::STATE_RESULT, state(40, &[9])),
                ],
            ),
            (
                skill::op::LEARN,
                vec![Frame::new(skill::op::LEARN_RESULT, learn_bytes(&Ok(())))],
            ),
            (
                skill::op::STATE,
                vec![Frame::new(skill::op::STATE_RESULT, state(10, &[9, 12]))],
            ),
            (
                skill::op::LEARN,
                vec![Frame::new(
                    skill::op::LEARN_RESULT,
                    learn_bytes(&Err("not enough skill points".to_owned())),
                )],
            ),
            (
                skill::op::USE,
                vec![
                    Frame::new(
                        attack::op::RESULT,
                        result_bytes(&refusal(None, "skill on cooldown")),
                    ),
                    Frame::new(attack::op::RESULT, result_bytes(&skilled)),
                ],
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let wolf = EntityId::monster(1);
        let skills = |points, known: &[i64]| GameEvent::Skills {
            known: known.to_vec(),
            points,
            masteries: vec![(257, 3)],
        };
        // Polls until an event of the wanted kind has come, and returns it.
        let wait_for = |link: &mut ClientlessLink, want: fn(&GameEvent) -> bool| {
            let deadline = std::time::Instant::now() + TIMEOUT;
            loop {
                assert!(std::time::Instant::now() < deadline, "the event never came");
                match link.poll().unwrap() {
                    Some(event) if want(&event) => return event,
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
        };
        let is_skills = |e: &GameEvent| matches!(e, GameEvent::Skills { .. });

        assert_eq!(wait_for(&mut link, is_skills), skills(40, &[9]));

        // A skill cannot be used on a body that is not a monster yet.
        assert_eq!(
            link.act(Action::UseSkill {
                skill: 9,
                target: EntityId::object(1),
            }),
            Err(LinkError::Unsupported)
        );

        link.act(Action::LearnSkill { skill: 12 }).unwrap();
        assert_eq!(
            wait_for(&mut link, |e| matches!(e, GameEvent::SkillLearned { .. })),
            GameEvent::SkillLearned { skill: 12 }
        );
        // The link asked for the state again by itself.
        assert_eq!(wait_for(&mut link, is_skills), skills(10, &[9, 12]));

        link.act(Action::LearnSkill { skill: 13 }).unwrap();
        link.act(Action::UseSkill {
            skill: 9,
            target: wolf,
        })
        .unwrap();
        assert_eq!(
            drain(&mut link),
            [
                GameEvent::SkillLearnRefused {
                    skill: Some(13),
                    reason: "not enough skill points".to_owned(),
                },
                // The refusal names no monster: it is about the one asked.
                GameEvent::AttackRefused {
                    target: Some(wolf),
                    reason: "skill on cooldown".to_owned(),
                },
                GameEvent::SkillUsed { skill: 9 },
                GameEvent::AttackLanded {
                    target: wolf,
                    damage: 30,
                    critical: false,
                },
                GameEvent::EntityHealth {
                    id: wolf,
                    health: Gauge {
                        current: 70,
                        max: 100
                    },
                },
                GameEvent::Disconnected,
            ]
        );
        assert!(link.unhandled().is_empty());
        let received = server.handle.join().unwrap();
        assert_eq!(
            received.last().unwrap().data,
            skill::use_request("Bo", 9, 1).unwrap()
        );
    }

    #[test]
    fn keeps_the_character_s_own_state_and_uses_an_item() {
        use crate::own::tests::{bag_bytes, stats_bytes, use_bytes};
        let stats = own::Stats {
            error: String::new(),
            gold: 120,
            hp: 60,
            max_hp: 250,
            level: Some(5),
            mana: Some((10, 90)),
        };
        let bag = [
            own::BagSlot {
                slot: 13,
                item_id: 4,
                quantity: 2,
            },
            own::BagSlot {
                slot: 700,
                item_id: 9,
                quantity: 1,
            },
        ];
        let used = |hp, remaining| own::Used {
            hp,
            max_hp: 250,
            mp: 10,
            max_mp: 90,
            restored_hp: 30,
            restored_mp: 0,
            remaining,
        };
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                    Frame::new(own::op::STATS_RESULT, stats_bytes(&stats)),
                    Frame::new(own::op::BAG_LIST_RESULT, bag_bytes("", &bag)),
                ],
            ),
            (
                own::op::USE_ITEM,
                vec![Frame::new(
                    own::op::USE_ITEM_RESULT,
                    use_bytes(&Ok(used(90, 1))),
                )],
            ),
            (
                own::op::USE_ITEM,
                vec![Frame::new(
                    own::op::USE_ITEM_RESULT,
                    use_bytes(&Err("Still have time to reuse the item.".to_owned())),
                )],
            ),
            (
                own::op::USE_ITEM,
                vec![Frame::new(
                    own::op::USE_ITEM_RESULT,
                    use_bytes(&Ok(used(120, 0))),
                )],
            ),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let potion = ItemStack {
            item_id: 4,
            quantity: 2,
        };
        let hp = |current| GameEvent::Health(Gauge { current, max: 250 });
        let mp = GameEvent::Mana(Gauge {
            current: 10,
            max: 90,
        });

        let deadline = std::time::Instant::now() + TIMEOUT;
        let mut before = Vec::new();
        while !matches!(before.last(), Some(GameEvent::Inventory(_))) {
            assert!(std::time::Instant::now() < deadline, "the bag never came");
            match link.poll().unwrap() {
                Some(event) => before.push(event),
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
        assert_eq!(
            before[4..],
            [
                hp(60),
                mp.clone(),
                GameEvent::Gold(120),
                GameEvent::Level(5),
                // The slot no action can name is left out.
                GameEvent::Inventory(vec![(13, potion)]),
            ]
        );

        for _ in 0..3 {
            link.act(Action::UseItem { slot: 13 }).unwrap();
        }
        assert_eq!(
            drain(&mut link),
            [
                GameEvent::ItemUsed { slot: Some(13) },
                GameEvent::InventorySlot {
                    slot: 13,
                    stack: Some(ItemStack {
                        quantity: 1,
                        ..potion
                    }),
                },
                hp(90),
                mp.clone(),
                GameEvent::ItemUseRefused {
                    slot: Some(13),
                    reason: "Still have time to reuse the item.".to_owned(),
                },
                GameEvent::ItemUsed { slot: Some(13) },
                GameEvent::InventorySlot {
                    slot: 13,
                    stack: None,
                },
                hp(120),
                mp,
                GameEvent::Disconnected,
            ]
        );
        assert!(link.unhandled().is_empty());
        let received = server.handle.join().unwrap();
        assert_eq!(
            received.last().unwrap().data,
            own::use_item_request("Bo", 13).unwrap()
        );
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
    fn has_an_npc_open_its_store() {
        use crate::town::op as npc;
        let smith = 70u32.to_le_bytes();
        // The select's answer: the NPC, no flag, one id it offers, its byte.
        let selected =
            |id: u8| Frame::new(npc::NPC_SELECT_RESULT, vec![1, id, 0, 0, 0, 0, 1, 1, 0]);
        // A smith: a store and repairs.
        let selected_smith =
            |id: u8| Frame::new(npc::NPC_SELECT_RESULT, vec![1, id, 0, 0, 0, 0, 2, 1, 4, 0]);
        let refused = |op: u16, code: u16| {
            let code = code.to_le_bytes();
            Frame::new(op, vec![2, code[0], code[1]])
        };
        let server = serve(vec![
            (
                op::START,
                vec![
                    Frame::new(op::START_RESULT, vec![1]),
                    Frame::new(op::ENTER_WORLD_RESULT, entered_payload(&[], Some("1/2"))),
                ],
            ),
            (npc::NPC_SELECT, vec![selected_smith(70)]),
            (
                npc::NPC_OPEN,
                vec![Frame::new(npc::NPC_OPEN_RESULT, vec![1, 1])],
            ),
            // Another one: the first is closed by the link itself.
            (npc::NPC_END, vec![Frame::new(npc::NPC_END_RESULT, vec![1])]),
            (npc::NPC_SELECT, vec![selected(71)]),
            (npc::NPC_OPEN, vec![refused(npc::NPC_OPEN_RESULT, 5)]),
            (npc::NPC_SELECT, vec![refused(npc::NPC_SELECT_RESULT, 4)]),
            (npc::NPC_SELECT, vec![selected(70)]),
            (
                npc::NPC_OPEN,
                vec![Frame::new(npc::NPC_OPEN_RESULT, vec![1, 3])],
            ),
            (npc::NPC_END, vec![Frame::new(npc::NPC_END_RESULT, vec![1])]),
        ]);
        let session = Session::connect(server.addr, TIMEOUT).unwrap();
        let mut link = session.enter_world("Bo").unwrap();
        let answer = |link: &mut ClientlessLink| {
            let deadline = std::time::Instant::now() + TIMEOUT;
            loop {
                assert!(std::time::Instant::now() < deadline, "no answer came");
                match link.poll().unwrap() {
                    Some(
                        event @ (GameEvent::NpcOpened { .. }
                        | GameEvent::NpcRefused { .. }
                        | GameEvent::NpcClosed),
                    ) => return event,
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
        };
        let open = |raw: i64, service| Action::OpenNpc {
            npc: EntityId::object(raw),
            service,
        };
        use obot_core::NpcService::{Storage, Store};

        // Only an NPC has a store.
        assert_eq!(
            link.act(Action::OpenNpc {
                npc: EntityId::monster(3),
                service: Store
            }),
            Err(LinkError::Unsupported)
        );
        // Nothing is open: said at once, and nothing is sent.
        link.act(Action::CloseNpc).unwrap();
        assert_eq!(answer(&mut link), GameEvent::NpcClosed);
        link.act(open(70, Store)).unwrap();
        assert_eq!(
            answer(&mut link),
            GameEvent::NpcOpened {
                npc: EntityId::object(70),
                service: Store,
                repairs: true
            }
        );
        link.act(open(71, Store)).unwrap();
        assert_eq!(
            answer(&mut link),
            GameEvent::NpcRefused {
                npc: EntityId::object(71),
                reason: "the NPC does not offer that".to_owned()
            }
        );
        link.act(open(72, Store)).unwrap();
        assert_eq!(
            answer(&mut link),
            GameEvent::NpcRefused {
                npc: EntityId::object(72),
                reason: "the NPC is too far".to_owned()
            }
        );
        link.act(open(70, Storage)).unwrap();
        assert!(matches!(answer(&mut link), GameEvent::NpcOpened { .. }));
        link.act(Action::CloseNpc).unwrap();
        assert_eq!(answer(&mut link), GameEvent::NpcClosed);
        drop(link);
        let received = server.handle.join().unwrap();
        let sent = |op: u16| -> Vec<Vec<u8>> {
            received
                .iter()
                .filter(|f| f.opcode == op)
                .map(|f| f.data.clone())
                .collect()
        };
        assert_eq!(sent(npc::NPC_SELECT)[0], smith);
        assert_eq!(
            sent(npc::NPC_OPEN),
            [[70, 0, 0, 0, 1], [71, 0, 0, 0, 1], [70, 0, 0, 0, 3]]
        );
        assert_eq!(sent(npc::NPC_END), [smith, smith]);
    }

    #[test]
    fn plays_through_a_clients_bridge() {
        use crate::bridge;
        const TOKEN: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        // The arrival of OpenSRO's docs/protocol/bot_bridge.md: Asha, id
        // 4242, zone field, frame 97/168, at 1.5, -2.5, 3.25, 180 of 200.
        let arrival = vec![
            0x04, 0x00, 0x41, 0x73, 0x68, 0x61, 0x92, 0x10, 0x00, 0x00, 0x05, 0x00, 0x66, 0x69,
            0x65, 0x6c, 0x64, 0x06, 0x00, 0x39, 0x37, 0x2f, 0x31, 0x36, 0x38, 0x00, 0x00, 0xc0,
            0x3f, 0x00, 0x00, 0x20, 0xc0, 0x00, 0x00, 0x50, 0x40, 0x00, 0x00, 0xa0, 0x3f, 0xb4,
            0x00, 0x00, 0x00, 0xc8, 0x00, 0x00, 0x00, 0x01,
        ];
        let refused = |opcode: u16, words: &str| {
            let mut data = opcode.to_le_bytes().to_vec();
            data.push(3);
            data.extend_from_slice(&(words.len() as u16).to_le_bytes());
            data.extend_from_slice(words.as_bytes());
            Frame::new(bridge::op::REFUSED, data)
        };
        let client = serve(vec![
            (
                bridge::op::ATTACH,
                vec![
                    Frame::new(bridge::op::ATTACHED, vec![1, 1, 0]),
                    Frame::new(bridge::op::ARRIVAL, arrival.clone()),
                ],
            ),
            // What a client asks for when it arrives, and no word that it
            // is ready: the client says that itself.
            (monster::op::LIST_REQUEST, vec![]),
            (ground::op::LIST_REQUEST, vec![]),
            (own::op::STATS, vec![]),
            (own::op::BAG_LIST, vec![]),
            (own::op::WORN_LIST, vec![]),
            (skill::op::STATE, vec![]),
            (bridge::STOP, vec![]),
            (
                skill::op::USE,
                vec![refused(skill::op::USE, "the skill is re-using for 900 ms")],
            ),
            (
                ground::op::PICK_UP,
                vec![refused(
                    ground::op::PICK_UP,
                    "no such item on the ground in view",
                )],
            ),
            // The client selects the NPC itself: its answer comes here too.
            (
                crate::town::op::NPC_OPEN,
                vec![
                    Frame::new(
                        crate::town::op::NPC_SELECT_RESULT,
                        vec![1, 70, 0, 0, 0, 0, 2, 1, 4, 0],
                    ),
                    Frame::new(crate::town::op::NPC_OPEN_RESULT, vec![1, 1]),
                ],
            ),
            // The client's own sale and deposit, and the server's answers
            // as the client hands them on: sold, and no gold for the fee.
            (
                crate::town::op::ITEM_MOVE,
                vec![Frame::new(
                    crate::town::op::ITEM_MOVE_RESULT,
                    vec![1, 9, 16, 1, 0, 0, 0, 0, 0, 0xff],
                )],
            ),
            (
                crate::town::op::ITEM_MOVE,
                vec![Frame::new(
                    crate::town::op::ITEM_MOVE_RESULT,
                    vec![2, 0x0f, 0x18],
                )],
            ),
            (
                crate::chat::op::SEND,
                vec![
                    Frame::new(bridge::op::REFUSED, vec![0xa5, 0x00, 2]),
                    // The player turned the bridge off.
                    Frame::new(bridge::op::DETACH, vec![]),
                ],
            ),
            // After the sale the link asks what the character has now.
            (own::op::STATS, vec![]),
            (own::op::BAG_LIST, vec![]),
            (own::op::WORN_LIST, vec![]),
        ]);
        let session = Session::connect(client.addr, TIMEOUT).unwrap();
        let mut link = session.attach(TOKEN, Some("Asha")).unwrap();
        assert_eq!(link.kind(), LinkKind::Bridge);
        // The client has its own heartbeat.
        assert!(link.beat_at.is_none());
        assert_eq!(link.server_knows_of_the_bot(), Some(true));
        assert_eq!(link.entered().zone, "field");

        link.act(Action::Stop).unwrap();
        let wolf = EntityId::monster(5);
        link.act(Action::UseSkill {
            skill: 7,
            target: wolf,
        })
        .unwrap();
        let herb = EntityId {
            space: IdSpace::GroundItem,
            raw: 9,
        };
        link.act(Action::PickUp(herb)).unwrap();
        link.act(Action::OpenNpc {
            npc: EntityId::object(70),
            service: obot_core::NpcService::Store,
        })
        .unwrap();
        link.act(Action::Sell {
            slot: 3,
            quantity: 1,
        })
        .unwrap();
        link.act(Action::Deposit {
            slot: 4,
            quantity: 2,
        })
        .unwrap();
        // A slot the client's message has no number for.
        assert!(matches!(
            link.act(Action::Sell {
                slot: 250,
                quantity: 1
            }),
            Err(LinkError::Failed(_))
        ));
        link.act(Action::Say {
            channel: ChatChannel::Whisper,
            to: Some("Bo".to_owned()),
            text: "hello".to_owned(),
        })
        .unwrap();

        let events = drain(&mut link);
        assert!(events.contains(&GameEvent::SelfId(EntityId::object(4242))));
        assert!(events.contains(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: "97/168".to_owned(),
            position: Position {
                x: 1.5,
                y: -2.5,
                z: 3.25,
            },
        }));
        assert!(events.contains(&GameEvent::SkillRefused {
            skill: 7,
            reason: "the skill is re-using for 900 ms".to_owned(),
        }));
        // Worth another try, which is what "busy" says to the looting.
        assert!(events.contains(&GameEvent::PickUpRefused {
            id: herb,
            reason: PickUpRefusal::Busy,
        }));
        assert!(events.contains(&GameEvent::Sold {
            slot: Some(3),
            gold: None,
        }));
        assert!(events.contains(&GameEvent::DepositRefused {
            slot: Some(4),
            reason: "not enough gold".to_owned(),
        }));
        assert!(events.contains(&GameEvent::ChatRefused {
            channel: ChatChannel::Whisper,
            reason: "the client's bridge could not read the request".to_owned(),
        }));
        assert_eq!(events.last(), Some(&GameEvent::Disconnected));
        assert_eq!(link.bridge_refusals().len(), 3);
        assert!(link.bridge_refusals()[1].starts_with("request 0x006f: "));

        let received = client.handle.join().unwrap();
        assert_eq!(received[0].data, bridge::attach(TOKEN));
        assert_eq!(received[7].data, bridge::stop_request());
        // The client's own skill request: the name, the skill, the target
        // and the target's kind, 1 for a monster.
        let mut skill_request = vec![4, 0, b'A', b's', b'h', b'a'];
        skill_request.extend_from_slice(&7i64.to_le_bytes());
        skill_request.extend_from_slice(&5i64.to_le_bytes());
        skill_request.push(1);
        assert_eq!(received[8].data, skill_request);
        assert!(events.contains(&GameEvent::NpcOpened {
            npc: EntityId::object(70),
            service: obot_core::NpcService::Store,
            repairs: true,
        }));
        assert_eq!(received[10].data, [70, 0, 0, 0, 1]);
        // The sale: type 9, the slot plus 13, one of it, the NPC that is
        // open. The deposit: type 2, the slot plus 13, the first storage
        // slot, the NPC.
        assert_eq!(received[11].data, [9, 16, 1, 0, 70, 0, 0, 0]);
        assert_eq!(received[12].data, [2, 17, 0, 70, 0, 0, 0]);
        assert_eq!(received.len(), 17);
    }

    /// Bytes in memory, as inside a client's process.
    struct Memory {
        to_link: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        from_link: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl Pipe for Memory {
        fn send_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.from_link.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }

        fn read_now(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut waiting = self.to_link.lock().unwrap();
            if waiting.is_empty() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let n = buf.len().min(waiting.len());
            buf[..n].copy_from_slice(&waiting[..n]);
            waiting.drain(..n);
            Ok(n)
        }
    }

    #[test]
    fn plays_inside_a_clients_process() {
        use crate::bridge;

        let mut payload = vec![2, 0, b'B', b'o'];
        payload.extend_from_slice(&7u32.to_le_bytes());
        payload.extend_from_slice(&[1, 0, b'z', 3, 0, b'1', b'/', b'2']);
        payload.extend_from_slice(&[0; 24]);
        payload.push(1);
        let arrival = bridge::Arrival::decode(&payload).unwrap();
        let to_link = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let from_link = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let pipe = Memory {
            to_link: to_link.clone(),
            from_link: from_link.clone(),
        };
        let mut link = ClientlessLink::embedded(&arrival, Box::new(pipe)).unwrap();
        assert_eq!(link.kind(), LinkKind::Embedded);
        assert_eq!(link.server_knows_of_the_bot(), Some(true));

        let sent = |from: &std::sync::Mutex<Vec<u8>>| -> Vec<u16> {
            let mut reader = FrameReader::new();
            reader.push(&std::mem::take(&mut *from.lock().unwrap()));
            let mut out = Vec::new();
            while let Some(frame) = reader.next_frame().unwrap() {
                out.push(frame.opcode);
            }
            out
        };
        // The lists of an arrival, and no attach: there is nothing to
        // attach to.
        assert_eq!(
            sent(&from_link),
            [
                monster::op::LIST_REQUEST,
                ground::op::LIST_REQUEST,
                own::op::STATS,
                own::op::BAG_LIST,
                own::op::WORN_LIST,
                skill::op::STATE,
            ]
        );
        let mut first = Vec::new();
        while let Some(event) = link.poll().unwrap() {
            first.push(event);
        }
        assert_eq!(first[0], GameEvent::Connected);
        assert!(
            first.contains(&GameEvent::SelfId(EntityId::object(7))),
            "{first:?}"
        );

        // A monster's blow at the character is told with the health it
        // leaves; one at somebody else in view is a fight of theirs.
        let blow = |target: i64, status_tick: bool| {
            let bytes = attack::tests::blow_bytes(&attack::MonsterBlow {
                monster: 5,
                target,
                damage: 12,
                blocked: false,
                target_died: false,
                status_tick,
                target_hp: 88,
            });
            Frame::new(attack::op::MONSTER_ATTACKED, bytes)
                .encode()
                .unwrap()
        };
        to_link.lock().unwrap().extend_from_slice(&blow(8, true));
        to_link.lock().unwrap().extend_from_slice(&blow(8, false));
        to_link.lock().unwrap().extend_from_slice(&blow(7, false));
        let mut struck = Vec::new();
        while let Some(event) = link.poll().unwrap() {
            struck.push(event);
        }
        assert!(
            matches!(
                struck[..],
                [
                    GameEvent::Fighting { struck: false, .. },
                    GameEvent::Fighting {
                        struck: true,
                        monster: EntityId {
                            space: IdSpace::Monster,
                            raw: 5
                        },
                        with: EntityId {
                            space: IdSpace::Object,
                            raw: 8
                        }
                    },
                    GameEvent::Struck {
                        by: EntityId {
                            space: IdSpace::Monster,
                            raw: 5
                        },
                        damage: 12
                    },
                    GameEvent::Health(Gauge { current: 88, .. })
                ]
            ),
            "{struck:?}"
        );

        // Another character's skill at a monster is a fight of theirs; a
        // skill at a character, or a monster's, is not.
        let cast = |caster_kind: u8, target_kind: u8| {
            Frame::new(
                attack::op::SKILL_CAST,
                attack::tests::cast_bytes(&attack::Cast {
                    caster: 8,
                    caster_kind,
                    skill: 3,
                    target_kind,
                    target: 5,
                }),
            )
            .encode()
            .unwrap()
        };
        to_link
            .lock()
            .unwrap()
            .extend_from_slice(&cast(attack::CASTER_CHARACTER, 3));
        to_link.lock().unwrap().extend_from_slice(&cast(1, 1));
        to_link
            .lock()
            .unwrap()
            .extend_from_slice(&cast(attack::CASTER_CHARACTER, attack::CAST_AT_MONSTER));
        let mut casts = Vec::new();
        while let Some(event) = link.poll().unwrap() {
            casts.push(event);
        }
        assert_eq!(
            casts,
            [GameEvent::Fighting {
                struck: false,
                monster: EntityId::monster(5),
                with: EntityId::object(8)
            }]
        );

        // A request goes out as the client's own; what the client does not
        // carry out comes back as that request's refusal.
        link.act(Action::Attack(EntityId::monster(5))).unwrap();
        assert_eq!(sent(&from_link), [attack::op::ATTACK]);
        let mut refused = attack::op::ATTACK.to_le_bytes().to_vec();
        refused.push(1);
        to_link
            .lock()
            .unwrap()
            .extend_from_slice(&Frame::new(bridge::op::REFUSED, refused).encode().unwrap());
        let mut events = Vec::new();
        while let Some(event) = link.poll().unwrap() {
            events.push(event);
        }
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::AttackRefused { .. })),
            "{events:?}"
        );
        // Dropped, it says that it lets go, as it does to a bridge: the
        // client's host reads it as the bot's end.
        drop(link);
        assert_eq!(sent(&from_link), [bridge::op::DETACH]);
    }

    #[test]
    fn a_client_that_does_not_let_the_program_in_says_why() {
        use crate::bridge;
        const TOKEN: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        for (answer, words) in [
            (
                [1, 2, 0],
                "the client did not take the token: it is not this client's",
            ),
            ([1, 4, 2], "this server allows no bots"),
            ([1, 5, 0], "another program is attached to the client"),
        ] {
            let client = serve(vec![(
                bridge::op::ATTACH,
                vec![Frame::new(bridge::op::ATTACHED, answer.to_vec())],
            )]);
            let session = Session::connect(client.addr, TIMEOUT).unwrap();
            let Err(err) = session.attach(TOKEN, None) else {
                panic!("attached");
            };
            assert_eq!(err.to_string(), words);
            client.handle.join().unwrap();
        }
        // Another character than the one the program was told to play:
        // the program lets go at once.
        let mut arrival = vec![2, 0, b'B', b'o'];
        arrival.extend_from_slice(&7u32.to_le_bytes());
        arrival.extend_from_slice(&[1, 0, b'z', 3, 0, b'1', b'/', b'2']);
        arrival.extend_from_slice(&[0; 25]);
        let client = serve(vec![
            (
                bridge::op::ATTACH,
                vec![
                    Frame::new(bridge::op::ATTACHED, vec![1, 1, 0]),
                    Frame::new(bridge::op::ARRIVAL, arrival),
                ],
            ),
            (bridge::op::DETACH, vec![]),
        ]);
        let session = Session::connect(client.addr, TIMEOUT).unwrap();
        let Err(err) = session.attach(TOKEN, Some("Asha")) else {
            panic!("attached");
        };
        assert_eq!(err.to_string(), "the client plays the character 'Bo'");
        client.handle.join().unwrap();

        // A program that stops while attached says that it lets go.
        let mut arrival = vec![2, 0, b'B', b'o'];
        arrival.extend_from_slice(&7u32.to_le_bytes());
        arrival.extend_from_slice(&[1, 0, b'z', 3, 0, b'1', b'/', b'2']);
        arrival.extend_from_slice(&[0; 25]);
        let client = serve(vec![
            (
                bridge::op::ATTACH,
                vec![
                    Frame::new(bridge::op::ATTACHED, vec![1, 1, 0]),
                    Frame::new(bridge::op::ARRIVAL, arrival),
                ],
            ),
            (monster::op::LIST_REQUEST, vec![]),
            (ground::op::LIST_REQUEST, vec![]),
            (own::op::STATS, vec![]),
            (own::op::BAG_LIST, vec![]),
            (own::op::WORN_LIST, vec![]),
            (skill::op::STATE, vec![]),
            (bridge::op::DETACH, vec![]),
        ]);
        let session = Session::connect(client.addr, TIMEOUT).unwrap();
        let link = session.attach(TOKEN, Some("Bo")).unwrap();
        // The last byte of the arrival: this server did not answer the
        // client's declaration.
        assert_eq!(link.server_knows_of_the_bot(), Some(false));
        drop(link);
        assert_eq!(client.handle.join().unwrap().len(), 8);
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
        let result = link.act(Action::Attack(EntityId::object(1)));
        assert!(matches!(
            result,
            Err(LinkError::Unsupported | LinkError::NotConnected)
        ));
        server.handle.join().unwrap();
    }
}
