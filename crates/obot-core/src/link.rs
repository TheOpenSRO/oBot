//! The seam between the engine and the game.
//!
//! A [`GameLink`] turns whatever the game says into [`GameEvent`]s and
//! carries out [`Action`]s. The engine never sees an opcode or a Godot node,
//! so the same behaviours run embedded in the client, attached to it, or
//! clientless.
//!
//! The vocabulary here is deliberately small. It grows one event or action
//! at a time, each added together with the link code that produces or
//! performs it, so nothing in it is a guess about the game.

use std::time::Duration;

use std::collections::VecDeque;
use std::fmt;

use crate::world::{
    EntityId, EntityKind, Gauge, GroundItem, ItemStack, Party, PartyFlags, PartyMember, Pet,
    Position,
};

/// How a link reaches the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// Inside the TrueSRO client's process: the built-in bot.
    Embedded,
    /// A separate program attached to a running TrueSRO client through the
    /// client's own bot bridge.
    Bridge,
    /// No client: the link speaks the game's wire itself.
    Clientless,
    /// A link that is not connected to a game: tests and replays.
    Loopback,
}

impl LinkKind {
    /// Whether the game walks the character into reach of a monster it is
    /// told to attack, as a player's click does. TrueSRO's client does: the
    /// bridge carries an attack out with the click's own function
    /// (`client/scripts/bot/bot_actions.gd`, `attack`, which calls
    /// `World3D._attack_monster`), and that plans the walk into reach and
    /// sends the attack from there. A clientless link sends the attack as
    /// it is asked.
    pub fn walks_into_reach(self) -> bool {
        matches!(self, LinkKind::Embedded | LinkKind::Bridge)
    }
}

/// How worn a worn item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Durability {
    /// The worn slot.
    pub slot: u8,
    /// Its durability now.
    pub current: i32,
    /// Its durability when whole.
    pub max: i32,
}

/// Something that happened in the game.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum GameEvent {
    /// A pet or transport of the character's is out: just called, or found
    /// out at an arrival.
    PetOut(Pet),
    /// A pet or transport left the character: put away, dead, or gone.
    PetGone {
        /// Which.
        id: EntityId,
    },
    /// The item in a bag slot says in which state its pet is.
    PetItem {
        /// The bag slot.
        slot: u8,
        /// The state.
        state: PetItemState,
    },
    /// The picking pet fetched an item from the ground.
    PetPicked {
        /// The pet.
        pet: EntityId,
        /// The item.
        item: EntityId,
    },
    /// The server refused an order for a pet.
    PetRefused {
        /// The pet, when the refusal names it.
        pet: Option<EntityId>,
        /// The item it was to fetch, when it was a fetch.
        item: Option<EntityId>,
        /// Why, in words.
        reason: String,
    },
    /// Something of a pet's that is out changed. A field that is `None`
    /// did not.
    PetState {
        /// The pet.
        id: EntityId,
        /// Its health.
        health: Option<u32>,
        /// Its most health: a growing pet's changes with its level.
        max_health: Option<u32>,
        /// Its hunger gauge, 0 to 10,000.
        hunger: Option<u16>,
    },
    /// The character's abnormal states, as a mask with the bits TrueSRO
    /// numbers them by (`docs/protocol/status_effects.md`: 0 freeze, 1
    /// frostbite, 2 shock, 3 burn, 4 poison, 5 zombie, 6 sleep, ...). 0 for
    /// none.
    Status {
        /// The mask.
        mask: u32,
    },
    /// The berserk gauge: how many of its five orbs are lit.
    Berserk {
        /// The lit orbs.
        orbs: u8,
        /// Whether the character is berserk, when the message says.
        active: Option<bool>,
    },
    /// A line of chat arrived.
    Chat {
        /// Where it was said.
        channel: ChatChannel,
        /// Who said it. A notice has no speaker.
        from: Option<String>,
        /// What was said.
        text: String,
    },
    /// The server took a line of the character's own.
    ChatSent {
        /// Where it was said.
        channel: ChatChannel,
        /// Whom a whisper went to.
        to: Option<String>,
        /// What was said, when the link still knew which line was meant.
        text: Option<String>,
    },
    /// The server refused a line of the character's own.
    ChatRefused {
        /// Where it was to be said.
        channel: ChatChannel,
        /// Why, in words.
        reason: String,
    },
    /// A player invites the character to a party.
    PartyInvited {
        /// Who invites.
        by: EntityId,
        /// Whether the invitation is into the inviter's party; otherwise it
        /// is to form a new one with them.
        join: bool,
        /// The kind of party it is or will be.
        flags: PartyFlags,
    },
    /// The character is in a party: this is all of it.
    PartyJoined(Party),
    /// A player joined the character's party.
    PartyMemberJoined(PartyMember),
    /// A member left the character's party. When it is the character
    /// itself, it has no party any more.
    PartyMemberLeft {
        /// Who left.
        id: EntityId,
        /// How.
        reason: PartyLeave,
    },
    /// Something about a member of the party changed. Only what changed is
    /// told.
    PartyMemberChanged {
        /// Whom it is about.
        id: EntityId,
        /// The new level.
        level: Option<u32>,
        /// The new health, in tenths of the whole: 0 to 10.
        health_tenths: Option<u8>,
        /// The new mana, in tenths of the whole: 0 to 10.
        mana_tenths: Option<u8>,
        /// The new guild's name; empty for none.
        guild: Option<String>,
    },
    /// The party has a new leader.
    PartyLeader(EntityId),
    /// The party is no more.
    PartyDissolved,
    /// The server refused something about a party: forming one, an
    /// invitation, or joining.
    PartyRefused {
        /// Why, in words.
        reason: String,
    },
    /// The link has a live connection to the game.
    Connected,
    /// The connection is gone. Everything the bot knew is stale.
    Disconnected,
    /// The character entered the world, or arrived somewhere after a
    /// teleport.
    EnteredWorld {
        /// The zone, as the server labels it.
        zone: String,
        /// The frame positions are relative to, as the server names it;
        /// empty when the server names none.
        frame: String,
        /// Where the character stands, in that frame.
        position: Position,
    },
    /// The server told the character its own id. This follows
    /// [`GameEvent::EnteredWorld`]; it is a separate message on the wire.
    SelfId(EntityId),
    /// The character left the world (back to character select, or about to
    /// teleport).
    LeftWorld,
    /// The character's health changed.
    Health(Gauge),
    /// The character's mana changed.
    Mana(Gauge),
    /// The character's gold.
    Gold(u64),
    /// The character's level.
    Level(u32),
    /// The character's bag, whole: every occupied slot and what it holds.
    Inventory(Vec<(u8, ItemStack)>),
    /// One slot of the bag changed; `None` is an emptied slot.
    InventorySlot {
        /// The slot.
        slot: u8,
        /// What it holds now.
        stack: Option<ItemStack>,
    },
    /// The character's own run speed when nothing says otherwise, in world
    /// units a second. A speed told for the character's id
    /// ([`GameEvent::EntitySpeed`]) goes before it.
    Speed(f32),
    /// A lasting effect of a skill started on a body, the character's own
    /// included.
    BuffStarted {
        /// The body.
        owner: EntityId,
        /// The skill.
        skill: i64,
        /// What the end will name it by.
        token: u32,
        /// How long it lasts from now; `None` for no end.
        remaining: Option<Duration>,
    },
    /// Lasting effects on a body ended.
    BuffEnded {
        /// The body.
        owner: EntityId,
        /// The tokens of the ones that ended.
        tokens: Vec<u32>,
    },
    /// The game refused a skill the character was to use on itself.
    SkillRefused {
        /// The skill.
        skill: i64,
        /// Why, in the game's own words.
        reason: String,
    },
    /// What the character has of skills, whole.
    Skills {
        /// The ids of the skills it knows.
        known: Vec<i64>,
        /// Its unspent skill points.
        points: u32,
        /// Its masteries: id and trained level.
        masteries: Vec<(i64, u32)>,
    },
    /// A skill of the character's took effect. The blow it made, if it made
    /// one, follows as [`GameEvent::AttackLanded`].
    SkillUsed {
        /// The skill.
        skill: i64,
    },
    /// The character learned a skill.
    SkillLearned {
        /// The skill.
        skill: i64,
    },
    /// The game refused to teach a skill.
    SkillLearnRefused {
        /// The skill, when the link can say.
        skill: Option<i64>,
        /// Why, in the game's own words.
        reason: String,
    },
    /// The game accepted the use of an item.
    ItemUsed {
        /// The slot it was in, when the link can say.
        slot: Option<u8>,
    },
    /// The game refused the use of an item, and the item is kept.
    ItemUseRefused {
        /// The slot it is in, when the link can say.
        slot: Option<u8>,
        /// Why, in the game's own words.
        reason: String,
    },
    /// The character stands at a point: it was placed there, or its walk
    /// ended there.
    SelfMoved {
        /// Where it is now.
        position: Position,
    },
    /// The character started to walk to a point.
    SelfMoving {
        /// Where it was when the walk started.
        from: Position,
        /// Where it is going.
        to: Position,
    },
    /// A body came into view.
    EntityAppeared {
        /// Its id.
        id: EntityId,
        /// What it is.
        kind: EntityKind,
        /// Where it is.
        position: Position,
    },
    /// A body in view has a name. It follows the body's
    /// [`GameEvent::EntityAppeared`].
    EntityNamed {
        /// Its id.
        id: EntityId,
        /// Its name.
        name: String,
    },
    /// A blow of the character's landed.
    AttackLanded {
        /// The body it landed on.
        target: EntityId,
        /// What it took.
        damage: u32,
        /// Whether it was a critical blow.
        critical: bool,
    },
    /// A monster's blow at the character: it landed, or was blocked.
    Struck {
        /// The monster.
        by: EntityId,
        /// What it took; nothing when it was blocked.
        damage: u32,
    },
    /// A monster and somebody else are fighting: it struck at them, or
    /// they used a skill on it. Told of others only: the character's own
    /// fights are [`GameEvent::Struck`] and [`GameEvent::AttackLanded`].
    Fighting {
        /// The monster.
        monster: EntityId,
        /// Whom it fights: a character, or a pet.
        with: EntityId,
        /// A direct monster blow, independent of damage. False for another
        /// character's cast and for a tick of a lasting effect.
        struck: bool,
    },
    /// The game refused an attack.
    AttackRefused {
        /// The body the attack was for, when the game or the link can say.
        target: Option<EntityId>,
        /// Why, in the game's own words.
        reason: String,
    },
    /// What an item on the ground is. Sent again when it changes, as when
    /// its reservation ends.
    EntityItem {
        /// Its id.
        id: EntityId,
        /// What it is.
        item: GroundItem,
    },
    /// The character picked an item up.
    PickedUp {
        /// The item on the ground.
        id: EntityId,
        /// Its id in the game's item table.
        item_id: i64,
        /// How many, or how much gold.
        quantity: u32,
        /// Whether it was gold.
        gold: bool,
    },
    /// The game refused a pick-up.
    PickUpRefused {
        /// The item on the ground.
        id: EntityId,
        /// Why.
        reason: PickUpRefusal,
    },
    /// A body in view has this much health.
    EntityHealth {
        /// Its id.
        id: EntityId,
        /// Its health.
        health: Gauge,
    },
    /// A body in view moves at this speed on the leg it is walking.
    EntitySpeed {
        /// Its id.
        id: EntityId,
        /// World units a second.
        speed: f32,
    },
    /// A body in view stands at a point.
    EntityMoved {
        /// Its id.
        id: EntityId,
        /// Where it is now.
        position: Position,
    },
    /// A body in view started to walk to a point.
    EntityMoving {
        /// Its id.
        id: EntityId,
        /// Where it was when the walk started.
        from: Position,
        /// Where it is going.
        to: Position,
    },
    /// A monster's rank and level, as the server tells them.
    EntityRank {
        /// The monster.
        id: EntityId,
        /// Its rank: in TrueSRO's server code (`combat.Monster.Rarity`) 0
        /// normal, 1 champion, 3 and 8 unique, 4 giant, 5 titan, 6 elite.
        rank: u8,
        /// Whether this is a party monster, independent of rank.
        party: bool,
        /// Its level; 0 when the server does not know it.
        level: u32,
    },
    /// The character earned experience: what one kill of its own gave.
    ExpGained {
        /// How much.
        exp: i64,
    },
    /// A body in view died.
    EntityDied {
        /// Its id.
        id: EntityId,
    },
    /// A body left view or was removed.
    EntityGone {
        /// Its id.
        id: EntityId,
    },
    /// An NPC came into view and said what it offers.
    NpcOffers {
        /// The NPC.
        npc: EntityId,
        /// It repairs.
        repairs: bool,
    },
    /// An NPC's store or storage was opened for the character.
    NpcOpened {
        /// The NPC.
        npc: EntityId,
        /// What it opened.
        service: NpcService,
        /// It repairs as well.
        repairs: bool,
    },
    /// An NPC did not open what was asked.
    NpcRefused {
        /// The NPC.
        npc: EntityId,
        /// Why, in words.
        reason: String,
    },
    /// The store or storage that was open is closed: the character asked,
    /// or the game ended it.
    NpcClosed,
    /// A buy was accepted. The bag and the gold are told after it.
    Bought {
        /// The item's id.
        item: i64,
        /// How many were asked.
        quantity: u32,
    },
    /// A buy was refused.
    BuyRefused {
        /// The item asked, when the link knows which request was answered.
        item: Option<i64>,
        /// Why, in the game's words.
        reason: String,
    },
    /// A sale was accepted.
    Sold {
        /// The bag slot, when the link knows which request was answered.
        slot: Option<u8>,
        /// The gold it brought, from a game that tells it.
        gold: Option<u64>,
    },
    /// A teleport was refused, and the character was not moved.
    TeleportRefused {
        /// Why, in the game's words.
        reason: String,
    },
    /// A sale was refused.
    SellRefused {
        /// The bag slot, when the link knows which request was answered.
        slot: Option<u8>,
        /// Why, in the game's words.
        reason: String,
    },
    /// How worn the items the character wears are: the whole list, each
    /// worn slot's durability and its most, for the items that have one.
    WornDurability(Vec<Durability>),
    /// One worn item's durability changed: it wore in a fight.
    DurabilityChanged {
        /// The worn slot.
        slot: u8,
        /// Its durability now.
        current: i32,
    },
    /// A repair was done.
    Repaired {
        /// The gold it cost.
        gold_spent: u64,
    },
    /// A repair was refused.
    RepairRefused {
        /// Why.
        reason: RepairRefusal,
    },
    /// A move into the storage was accepted.
    Deposited {
        /// The bag slot, when the link knows which request was answered.
        slot: Option<u8>,
    },
    /// A move into the storage was refused.
    DepositRefused {
        /// The bag slot, when the link knows which request was answered.
        slot: Option<u8>,
        /// Why, in the game's words.
        reason: String,
    },
    /// A move out of the storage was accepted.
    Withdrawn {
        /// The storage's slot, when the link knows which request was answered.
        slot: Option<u8>,
    },
    /// A move out of the storage was refused.
    WithdrawRefused {
        /// The storage's slot, when the link knows which request was answered.
        slot: Option<u8>,
        /// Why, in the game's words.
        reason: String,
    },
    /// The character came back from death. Its health and mana are told
    /// after it.
    Revived,
    /// A revive was refused.
    ReviveRefused {
        /// Why, in the game's words.
        reason: String,
    },
}

/// Why the game refused a pick-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickUpRefusal {
    /// The character stands too far from the item.
    TooFar,
    /// The item is no longer there.
    NotThere,
    /// It is reserved for someone else.
    NotOwner,
    /// Another pick-up of it is under way.
    Busy,
    /// It cannot be picked up.
    CannotPick,
    /// A reason the link has no name for, as the game's code.
    Other(i64),
}

/// Something the bot asks the game to do for its character.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Action {
    /// Have a pet attack a monster.
    PetAttack {
        /// The pet.
        pet: EntityId,
        /// The monster.
        target: EntityId,
    },
    /// Have a pet fetch an item from the ground.
    PetPick {
        /// The pet.
        pet: EntityId,
        /// The item.
        item: EntityId,
    },
    /// Have a pet leave what it does and follow.
    PetFollow {
        /// The pet.
        pet: EntityId,
    },
    /// Put a pet back into its item.
    PetRecall {
        /// The pet.
        pet: EntityId,
    },
    /// Use the item in an inventory slot on a pet that is out: a pet's
    /// health potion or its food.
    UseItemOnPet {
        /// The inventory slot of the item.
        slot: u8,
        /// The pet.
        pet: EntityId,
    },
    /// Go berserk. The server starts it only with a full gauge.
    Berserk,
    /// Use a revival potion on a dead pet's item.
    RevivePet {
        /// The inventory slot of the potion.
        slot: u8,
        /// The inventory slot of the dead pet's item.
        pet_item: u8,
    },
    /// Say a line in the chat. A whisper names whom it is for.
    Say {
        /// Where to say it.
        channel: ChatChannel,
        /// Whom a whisper is for.
        to: Option<String>,
        /// What to say.
        text: String,
    },
    /// Form a party with a player: they are invited, and the party exists
    /// when they accept.
    PartyForm {
        /// The player to form it with.
        with: EntityId,
        /// The kind of party.
        flags: PartyFlags,
    },
    /// Invite a player into the character's party.
    PartyInvite {
        /// The player.
        who: EntityId,
    },
    /// Answer the open invitation.
    PartyAnswer {
        /// Yes or no.
        accept: bool,
    },
    /// Leave the party.
    PartyLeave,
    /// Put a member out of the party. Only its leader can.
    PartyKick {
        /// The member.
        member: EntityId,
    },
    /// Walk to a point.
    MoveTo(Position),
    /// Use a teleport: from the point the character stands at, `gate`, to
    /// the point `to`, both by their ids in the game's `teleportdata.txt`.
    /// The character arrives as at any zone change.
    Teleport {
        /// The point the character is at: a gate, or a ferry's or an
        /// airship's NPC.
        gate: u16,
        /// The point it goes to.
        to: u16,
    },
    /// Stop walking.
    Stop,
    /// Attack a body with the plain attack.
    Attack(EntityId),
    /// Pick up an item lying on the ground.
    PickUp(EntityId),
    /// Use the item in an inventory slot.
    UseItem {
        /// The inventory slot.
        slot: u8,
    },
    /// Use a skill on a body.
    UseSkill {
        /// The skill's id in the game's skill table.
        skill: i64,
        /// The body to use it on.
        target: EntityId,
    },
    /// Use a skill on the character itself.
    CastSkill {
        /// The skill's id in the game's skill table.
        skill: i64,
    },
    /// Learn a skill.
    LearnSkill {
        /// The skill's id in the game's skill table.
        skill: i64,
    },
    /// Have an NPC open its store or its storage, as a player does before
    /// trading there. A character has one open at a time: a link closes the
    /// one before first.
    OpenNpc {
        /// The NPC.
        npc: EntityId,
        /// What to open.
        service: NpcService,
    },
    /// Close what an NPC opened.
    CloseNpc,
    /// Buy an item at a shop, by its id in the game's item table.
    Buy {
        /// The item's id.
        item: i64,
        /// How many.
        quantity: u32,
    },
    /// Sell from a bag slot at a shop.
    Sell {
        /// The bag slot.
        slot: u8,
        /// How many of the stack.
        quantity: u32,
    },
    /// Have everything worn and carried repaired.
    RepairAll,
    /// Move from a bag slot into the storage.
    Deposit {
        /// The bag slot.
        slot: u8,
        /// How many of the stack.
        quantity: u32,
    },
    /// Move from a storage slot into the bag.
    Withdraw {
        /// The storage's slot.
        slot: u8,
        /// How many of the stack.
        quantity: u32,
    },
    /// Come back from death.
    Revive {
        /// Where the character lies, and not at its return point.
        at_present_point: bool,
    },
}

/// What an NPC can open for a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NpcService {
    /// Its store: buying and selling.
    Store,
    /// The storage: moves in and out.
    Storage,
}

/// Why a link could not deliver an event or perform an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// The link has no connection to the game.
    NotConnected,
    /// This link cannot perform this action at all.
    Unsupported,
    /// The link failed; the text says how.
    Failed(String),
}

/// Why a repair was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairRefusal {
    /// Not enough gold.
    NotEnoughGold,
    /// Nothing needs repair.
    NothingToRepair,
    /// It cannot be repaired.
    CannotBeRepaired,
    /// The character is busy with something else.
    Busy,
    /// No NPC that repairs is open.
    NoSmith,
    /// The NPC that is open is out of reach.
    TooFar,
    /// Another code of the game's.
    Other(i32),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkError::NotConnected => f.write_str("the link is not connected to the game"),
            LinkError::Unsupported => f.write_str("the link does not support this action"),
            LinkError::Failed(why) => write!(f, "the link failed: {why}"),
        }
    }
}

impl std::error::Error for LinkError {}

/// A connection to the game, however it is made.
pub trait GameLink {
    /// How this link reaches the game.
    fn kind(&self) -> LinkKind;

    /// The next event the game produced, or `Ok(None)` when there is none
    /// right now. Never blocks.
    fn poll(&mut self) -> Result<Option<GameEvent>, LinkError>;

    /// Asks the game to perform an action. Returning `Ok` means the request
    /// was handed over, not that the game accepted it: the outcome arrives
    /// as events.
    fn act(&mut self, action: Action) -> Result<(), LinkError>;
}

/// A link to no game at all: events are queued by hand and actions are
/// recorded. For tests, replays and plugin authors.
#[derive(Debug, Default)]
pub struct LoopbackLink {
    events: VecDeque<GameEvent>,
    actions: Vec<Action>,
}

impl LoopbackLink {
    /// A link with no events queued.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues an event for the engine to read.
    pub fn push_event(&mut self, event: GameEvent) {
        self.events.push_back(event);
    }

    /// Every action the engine has sent, oldest first.
    pub fn actions(&self) -> &[Action] {
        &self.actions
    }

    /// Returns the recorded actions and forgets them.
    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }
}

impl GameLink for LoopbackLink {
    fn kind(&self) -> LinkKind {
        LinkKind::Loopback
    }

    fn poll(&mut self) -> Result<Option<GameEvent>, LinkError> {
        Ok(self.events.pop_front())
    }

    fn act(&mut self, action: Action) -> Result<(), LinkError> {
        self.actions.push(action);
        Ok(())
    }
}

/// A channel of the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatChannel {
    /// Everybody near.
    All,
    /// One player, by name.
    Whisper,
    /// A game master's line to everybody near.
    GameMaster,
    /// The party.
    Party,
    /// The guild.
    Guild,
    /// The whole server.
    Global,
    /// A notice of the server's.
    Notice,
    /// A stall's own chat.
    Stall,
    /// The guild's union.
    Union,
    /// The academy.
    Academy,
    /// A channel this build has no name for, by its number on the wire.
    Other(u8),
}

/// How a member left a party.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartyLeave {
    /// By logging out.
    LoggedOut,
    /// By leaving.
    Left,
    /// By moving to another server.
    MovedServer,
    /// The leader put them out.
    Kicked,
    /// A way this build has no name for, by its number on the wire.
    Other(u8),
}

/// The state a pet's item says its pet is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PetItemState {
    /// Never called out.
    Never,
    /// Out.
    Out,
    /// Alive, in its item.
    Stored,
    /// Dead, or its time has run out.
    Dead,
    /// A state this build has no name for, by its number on the wire.
    Other(u8),
}
