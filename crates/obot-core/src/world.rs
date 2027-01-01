//! What the bot currently knows about the game.
//!
//! The world is built only from [`GameEvent`]s, so every link produces the
//! same world from the same session. These are oBot's own types: a link
//! translates the game's messages into them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::link::{GameEvent, LinkKind, PetItemState};

/// Which of the game's number spaces an id is from. TrueSRO's server numbers
/// its monsters apart from everything else, so a monster and a character can
/// carry the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum IdSpace {
    /// The space players, NPCs and the other spawned objects share.
    Object,
    /// The monsters' own space.
    Monster,
    /// The space of the items on the ground.
    GroundItem,
}

/// The id of a body: a number, and the space it is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId {
    /// The number space.
    pub space: IdSpace,
    /// The number, as the game gives it.
    pub raw: i64,
}

impl EntityId {
    /// An id in the space players, NPCs and the other spawned objects share.
    pub const fn object(raw: i64) -> Self {
        EntityId {
            space: IdSpace::Object,
            raw,
        }
    }

    /// A monster's id.
    pub const fn monster(raw: i64) -> Self {
        EntityId {
            space: IdSpace::Monster,
            raw,
        }
    }

    /// The id of an item on the ground.
    pub const fn ground_item(raw: i64) -> Self {
        EntityId {
            space: IdSpace::GroundItem,
            raw,
        }
    }
}

/// A point in the world's current frame.
///
/// TrueSRO places a character by a zone and three coordinates relative to
/// the frame the server names when the character enters the world
/// ([`World::frame`]). A position means nothing without that frame, and two
/// positions compare only inside the same one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// East-west.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// North-south.
    pub z: f32,
}

impl Position {
    /// The straight-line distance to `other`, height included.
    pub fn distance(self, other: Position) -> f32 {
        let (dx, dy, dz) = (self.x - other.x, self.y - other.y, self.z - other.z);
        (dx * dx + dy * dy + dz * dz).sqrt()
    }
}

/// The kind of a party. The three settings and the two sizes are as
/// TrueSRO's server code has them (`server/internal/party`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PartyFlags {
    /// Experience is shared among the members. Such a party holds 8, one
    /// without holds 4.
    pub exp_share: bool,
    /// Items are shared among the members.
    pub item_share: bool,
    /// Any member may invite, not only the leader.
    pub anyone_invites: bool,
}

impl PartyFlags {
    /// How many members a party of this kind holds.
    pub fn size(self) -> usize {
        if self.exp_share {
            8
        } else {
            4
        }
    }
}

/// A member of the character's party.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartyMember {
    /// The member's id, the one their body in view has.
    pub id: EntityId,
    /// Their name.
    pub name: String,
    /// Their level.
    pub level: Option<u32>,
    /// Their health in tenths of the whole, 0 to 10.
    pub health_tenths: Option<u8>,
    /// Their mana in tenths of the whole, 0 to 10.
    pub mana_tenths: Option<u8>,
    /// Their guild's name, when they have one.
    pub guild: Option<String>,
}

/// The character's party.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Party {
    /// The party's number.
    pub id: u32,
    /// Its leader.
    pub leader: EntityId,
    /// Its kind.
    pub flags: PartyFlags,
    /// Its members, the character among them.
    pub members: Vec<PartyMember>,
}

impl Party {
    /// Whether `id` is a member.
    pub fn has(&self, id: EntityId) -> bool {
        self.members.iter().any(|m| m.id == id)
    }

    /// Whether the party holds as many as its kind allows.
    pub fn full(&self) -> bool {
        self.members.len() >= self.flags.size()
    }
}

/// An invitation to a party that waits for the character's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invitation {
    /// Who invites.
    pub by: EntityId,
    /// Whether it is into the inviter's party; otherwise it is to form a
    /// new one with them.
    pub join: bool,
    /// The kind of party it is or will be.
    pub flags: PartyFlags,
}

/// What a pet or transport is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PetKind {
    /// A ride.
    Ride,
    /// A transport.
    Transport,
    /// A pet that fights and grows.
    Fighter,
    /// A pet that picks up.
    Picker,
    /// A guild's soldier.
    Soldier,
    /// Not known: the game's tables, which say it, were not at hand.
    Unknown,
}

/// A pet or transport of the character's that is out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pet {
    /// Its id, the one its body in view has.
    pub id: EntityId,
    /// What it is.
    pub kind: PetKind,
    /// Its name, when it has one.
    pub name: Option<String>,
    /// Its health when it was last told.
    pub health: u32,
    /// Its most health, from the game's tables, when they say it.
    pub max_health: Option<u32>,
    /// Its hunger gauge, for a pet that grows: 0 to 10,000, full at
    /// 10,000 (TrueSRO's `server/internal/cos/rules.go`, `HGPFull`).
    pub hunger: Option<u16>,
    /// Its level, for a pet that grows.
    pub level: Option<u32>,
    /// The bag slot of its item, when that is known.
    pub item_slot: Option<u8>,
}

impl Pet {
    /// Its health as a percentage of its most, when that is known.
    pub fn health_percent(&self) -> Option<u32> {
        let max = self.max_health.filter(|max| *max > 0)?;
        Some(
            Gauge {
                current: self.health,
                max,
            }
            .percent(),
        )
    }

    /// Its hunger gauge as a percentage, for a pet that grows.
    pub fn hunger_percent(&self) -> Option<u32> {
        self.hunger
            .map(|hunger| u32::from(hunger).min(10_000) / 100)
    }
}

/// What kind of body an entity is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntityKind {
    /// Another player's character.
    Player,
    /// A monster.
    Monster,
    /// A town or field NPC.
    Npc,
    /// A pet, a ride or a transport.
    Cos,
    /// An item or gold lying on the ground.
    GroundItem,
}

/// One body the bot can see.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    /// Its id.
    pub id: EntityId,
    /// What it is.
    pub kind: EntityKind,
    /// Its name, when the game gave one.
    pub name: Option<String>,
    /// Where it was last reported.
    pub position: Position,
    /// Where it was last reported to be walking to, if it is walking. See
    /// [`World::destination`] for what this does and does not say.
    pub destination: Option<Position>,
    /// What it is, for an item on the ground.
    pub item: Option<GroundItem>,
    /// Its health, when the game has told it.
    pub health: Option<Gauge>,
    /// Its speed on the leg it was last reported walking, in world units a
    /// second.
    pub speed: Option<f32>,
    /// False once it has been reported dead. It stays in the world until
    /// the game removes it.
    pub alive: bool,
    /// A monster's rank, when the game has told it. See
    /// [`GameEvent::EntityRank`].
    pub rank: Option<u8>,
    /// The game marks this monster as a party monster.
    pub party_monster: bool,
    /// A monster's level, when the game has told it.
    pub level: Option<u32>,
}

/// A lasting effect of a skill on a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Buff {
    /// The skill.
    pub skill: i64,
    /// What its end will name it by.
    pub token: u32,
    /// When it ends, on the clock [`World::advance`] is given; `None` for
    /// no end, and for one that started before the clock was known.
    pub ends_at: Option<Duration>,
}

/// Moves `from` towards `to` by `distance` on the ground, and no further
/// than `to`.
fn towards(from: Position, to: Position, distance: f32) -> Position {
    let length = (to.x - from.x).hypot(to.z - from.z);
    if length <= distance || length <= f32::EPSILON {
        return to;
    }
    let part = distance / length;
    Position {
        x: from.x + (to.x - from.x) * part,
        y: from.y + (to.y - from.y) * part,
        z: from.z + (to.z - from.z) * part,
    }
}

/// What a slot of the character's bag holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemStack {
    /// The item's id in the game's item table.
    pub item_id: i64,
    /// How many.
    pub quantity: u32,
}

/// What an item on the ground is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroundItem {
    /// Its id in the game's item table.
    pub item_id: i64,
    /// How many, or how much gold.
    pub quantity: u32,
    /// Whether it is gold.
    pub gold: bool,
    /// The number of the character it is reserved for; `None` when anyone
    /// may pick it up.
    pub owner: Option<i64>,
}

/// A current value and its maximum: health, mana.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Gauge {
    /// The current value.
    pub current: u32,
    /// The maximum.
    pub max: u32,
}

impl Gauge {
    /// The current value as a percentage of the maximum, at most 100, and 0
    /// when the maximum is 0.
    pub fn percent(&self) -> u32 {
        if self.max == 0 {
            return 0;
        }
        // u64: current * 100 overflows u32 above 42,949,672.
        let p = u64::from(self.current) * 100 / u64::from(self.max);
        p.min(100) as u32
    }
}

/// The bot's picture of the game, kept up to date by [`World::apply`].
#[derive(Debug, Clone, Default)]
pub struct World {
    /// How the link reaches the game, once told.
    link: Option<LinkKind>,
    connected: bool,
    in_world: bool,
    me: Option<EntityId>,
    zone: String,
    frame: String,
    position: Option<Position>,
    destination: Option<Position>,
    health: Option<Gauge>,
    mana: Option<Gauge>,
    gold: Option<u64>,
    /// The worn items' durability, by worn slot: now and when whole.
    durability: BTreeMap<u8, (i32, i32)>,
    level: Option<u32>,
    inventory: BTreeMap<u8, ItemStack>,
    skills: BTreeSet<i64>,
    skill_points: Option<u32>,
    masteries: BTreeMap<i64, u32>,
    base_speed: Option<f32>,
    speeds: BTreeMap<EntityId, f32>,
    buffs: BTreeMap<EntityId, BTreeMap<u32, Buff>>,
    clock: Option<Duration>,
    entities: BTreeMap<EntityId, Entity>,
    party: Option<Party>,
    invitation: Option<Invitation>,
    pets: BTreeMap<EntityId, Pet>,
    pet_items: BTreeMap<u8, PetItemState>,
    status: u32,
    berserk_orbs: Option<u8>,
}

/// No NPC farther than this stays in view: the corner of TrueSRO's window,
/// three cells by three of 320 units (`npcworld.go`).
const NPC_VIEW: f32 = 1000.0;

impl World {
    /// An empty world: not connected, no character.
    pub fn new() -> Self {
        Self::default()
    }

    /// Tells the world how its link reaches the game; [`crate::Bot::new`]
    /// does.
    pub fn set_link(&mut self, kind: LinkKind) {
        self.link = Some(kind);
    }

    /// How the link reaches the game, once told.
    pub fn link(&self) -> Option<LinkKind> {
        self.link
    }

    /// Whether the link has a live connection to the game.
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Whether the character is in the world.
    pub fn in_world(&self) -> bool {
        self.in_world
    }

    /// The character's own id. The server sends it shortly after the
    /// character enters the world, so it can be `None` while
    /// [`World::in_world`] is already true.
    pub fn me(&self) -> Option<EntityId> {
        self.me
    }

    /// The zone the character is in, as the server labels it. Empty outside
    /// the world.
    pub fn zone(&self) -> &str {
        &self.zone
    }

    /// The frame positions are relative to, as the server names it. Empty
    /// outside the world, and for a zone the server gives no frame.
    pub fn frame(&self) -> &str {
        &self.frame
    }

    /// The character's own position, once known: where the game last
    /// reported it, moved along its walk since by [`World::advance`] when
    /// the character's speed is known ([`World::speed`]). That part is a
    /// reckoning, and the game's next report replaces it.
    pub fn position(&self) -> Option<Position> {
        self.position
    }

    /// Where the character was last reported to be walking to.
    ///
    /// It is set when a walk starts and cleared when the game reports the
    /// character standing somewhere. A game that says nothing when a walk
    /// arrives, as TrueSRO's server does, leaves it set after the arrival:
    /// `Some` means "a walk there was started and nothing has been heard
    /// since", not "still on the way".
    pub fn destination(&self) -> Option<Position> {
        self.destination
    }

    /// The character's health, once known.
    pub fn health(&self) -> Option<Gauge> {
        self.health
    }

    /// The character's mana, once known.
    pub fn mana(&self) -> Option<Gauge> {
        self.mana
    }

    /// The character's abnormal states, as [`GameEvent::Status`] gives
    /// them; 0 for none, and before the game has told any.
    pub fn status(&self) -> u32 {
        self.status
    }

    /// How many of the berserk gauge's orbs are lit, once the game has
    /// said.
    pub fn berserk_orbs(&self) -> Option<u8> {
        self.berserk_orbs
    }

    /// The worn item most worn, as its worn slot and the share of its
    /// durability it has left, in percent; `None` until the game told the
    /// worn items' durability, or when none has one.
    pub fn most_worn(&self) -> Option<(u8, u32)> {
        self.durability
            .iter()
            .filter(|(_, (_, max))| *max > 0)
            .map(|(slot, (now, max))| {
                let left = (i64::from((*now).max(0)) * 100 / i64::from(*max)).min(100);
                (*slot, u32::try_from(left).unwrap_or(0))
            })
            .min_by_key(|(_, left)| *left)
    }

    /// The character's gold, once the game has told it.
    pub fn gold(&self) -> Option<u64> {
        self.gold
    }

    /// The character's level, once the game has told it.
    pub fn level(&self) -> Option<u32> {
        self.level
    }

    /// The character's own run speed in world units a second, once known.
    pub fn speed(&self) -> Option<f32> {
        self.me
            .and_then(|me| self.speeds.get(&me).copied())
            .or(self.base_speed)
    }

    /// The buffs on a body, as far as the game has told them.
    pub fn buffs_of(&self, id: EntityId) -> impl Iterator<Item = Buff> + '_ {
        self.buffs
            .get(&id)
            .into_iter()
            .flat_map(|b| b.values().copied())
    }

    /// The character's own buffs. None before the game has named the
    /// character.
    pub fn buffs(&self) -> impl Iterator<Item = Buff> + '_ {
        self.me.into_iter().flat_map(|me| self.buffs_of(me))
    }

    /// Whether the character has a buff of this skill.
    pub fn has_buff(&self, skill: i64) -> bool {
        self.buffs().any(|b| b.skill == skill)
    }

    /// Moves the clock to `now` and every walking body along its walk: the
    /// character itself, and each body whose walk and speed the game has
    /// told. A body stops at the end of its walk. The engine calls this
    /// once a step, with the time it was given.
    pub fn advance(&mut self, now: Duration) {
        let Some(before) = self.clock.replace(now) else {
            return;
        };
        let dt = now.saturating_sub(before).as_secs_f32();
        if dt <= 0.0 {
            return;
        }
        if let (Some(at), Some(to), Some(speed)) = (self.position, self.destination, self.speed()) {
            if speed > 0.0 {
                self.position = Some(towards(at, to, speed * dt));
            }
        }
        for entity in self.entities.values_mut() {
            if let (Some(to), Some(speed)) = (entity.destination, entity.speed) {
                if speed > 0.0 {
                    entity.position = towards(entity.position, to, speed * dt);
                }
            }
        }
    }

    /// Whether the character knows this skill, as far as the game has told.
    pub fn knows_skill(&self, skill: i64) -> bool {
        self.skills.contains(&skill)
    }

    /// The ids of the skills the character knows, lowest first.
    pub fn skills(&self) -> impl Iterator<Item = i64> + '_ {
        self.skills.iter().copied()
    }

    /// The character's unspent skill points, once the game has told them.
    pub fn skill_points(&self) -> Option<u32> {
        self.skill_points
    }

    /// The character's masteries, as id and trained level.
    pub fn masteries(&self) -> impl Iterator<Item = (i64, u32)> + '_ {
        self.masteries.iter().map(|(id, level)| (*id, *level))
    }

    /// The occupied slots of the character's bag, lowest slot first, as far
    /// as the game has told them.
    pub fn inventory(&self) -> impl Iterator<Item = (u8, ItemStack)> + '_ {
        self.inventory.iter().map(|(slot, stack)| (*slot, *stack))
    }

    /// One visible body.
    pub fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.entities.get(&id)
    }

    /// Every visible body, in id order.
    pub fn entities(&self) -> impl Iterator<Item = &Entity> {
        self.entities.values()
    }

    /// The character's pets and transports that are out.
    pub fn pets(&self) -> impl Iterator<Item = &Pet> {
        self.pets.values()
    }

    /// The state the item in a bag slot says its pet is in, when the game
    /// has said.
    pub fn pet_item(&self, slot: u8) -> Option<PetItemState> {
        self.pet_items.get(&slot).copied()
    }

    /// The character's party, when it is in one.
    pub fn party(&self) -> Option<&Party> {
        self.party.as_ref()
    }

    /// The invitation to a party that waits for an answer.
    pub fn invitation(&self) -> Option<Invitation> {
        self.invitation
    }

    /// Gives a pet whose item is not known the one item that says its pet
    /// is out and belongs to no pet that is. This is the world's own
    /// deduction, made only when there is exactly one such pet and one such
    /// item: the game tells the two apart from each other, a pet's data and
    /// an item's state, and the data cannot always be read to its end.
    fn match_pet_items(&mut self) {
        let held: BTreeSet<u8> = self.pets.values().filter_map(|pet| pet.item_slot).collect();
        let mut free = self
            .pet_items
            .iter()
            .filter(|(slot, state)| **state == PetItemState::Out && !held.contains(slot))
            .map(|(slot, _)| *slot);
        let (Some(slot), None) = (free.next(), free.next()) else {
            return;
        };
        let mut lost = self.pets.values_mut().filter(|pet| {
            pet.item_slot.is_none()
                && matches!(
                    pet.kind,
                    PetKind::Fighter | PetKind::Picker | PetKind::Unknown
                )
        });
        if let (Some(pet), None) = (lost.next(), lost.next()) {
            pet.item_slot = Some(slot);
        }
    }

    /// Updates the world with one event.
    pub fn apply(&mut self, event: &GameEvent) {
        match event {
            GameEvent::PetOut(pet) => {
                if let Some(slot) = pet.item_slot {
                    self.pet_items.insert(slot, PetItemState::Out);
                }
                self.pets.insert(pet.id, pet.clone());
                self.match_pet_items();
            }
            GameEvent::PetGone { id } => {
                self.pets.remove(id);
            }
            GameEvent::PetState {
                id,
                health,
                max_health,
                hunger,
            } => {
                if let Some(pet) = self.pets.get_mut(id) {
                    pet.health = health.unwrap_or(pet.health);
                    pet.max_health = max_health.or(pet.max_health);
                    pet.hunger = hunger.or(pet.hunger);
                }
            }
            GameEvent::Status { mask } => self.status = *mask,
            GameEvent::Berserk { orbs, .. } => self.berserk_orbs = Some(*orbs),
            GameEvent::PetItem { slot, state } => {
                self.pet_items.insert(*slot, *state);
                self.match_pet_items();
            }
            GameEvent::PetPicked { .. } | GameEvent::PetRefused { .. } => {}
            // Chat changes nothing the world keeps.
            GameEvent::Chat { .. } | GameEvent::ChatSent { .. } | GameEvent::ChatRefused { .. } => {
            }
            GameEvent::PartyInvited { by, join, flags } => {
                self.invitation = Some(Invitation {
                    by: *by,
                    join: *join,
                    flags: *flags,
                });
            }
            GameEvent::PartyJoined(party) => {
                self.invitation = None;
                self.party = Some(party.clone());
            }
            GameEvent::PartyMemberJoined(member) => {
                if let Some(party) = &mut self.party {
                    party.members.retain(|m| m.id != member.id);
                    party.members.push(member.clone());
                }
            }
            GameEvent::PartyMemberLeft { id, .. } => {
                if self.me == Some(*id) {
                    self.party = None;
                } else if let Some(party) = &mut self.party {
                    party.members.retain(|m| m.id != *id);
                }
            }
            GameEvent::PartyMemberChanged {
                id,
                level,
                health_tenths,
                mana_tenths,
                guild,
            } => {
                let member = self
                    .party
                    .as_mut()
                    .and_then(|party| party.members.iter_mut().find(|m| m.id == *id));
                if let Some(member) = member {
                    if level.is_some() {
                        member.level = *level;
                    }
                    if health_tenths.is_some() {
                        member.health_tenths = *health_tenths;
                    }
                    if mana_tenths.is_some() {
                        member.mana_tenths = *mana_tenths;
                    }
                    if let Some(guild) = guild {
                        member.guild = (!guild.is_empty()).then(|| guild.clone());
                    }
                }
            }
            GameEvent::PartyLeader(id) => {
                if let Some(party) = &mut self.party {
                    party.leader = *id;
                }
            }
            GameEvent::PartyDissolved => self.party = None,
            // Whatever was refused, no invitation waits any more: the
            // server has one open at a time and this ends it.
            GameEvent::PartyRefused { .. } => self.invitation = None,
            // What came of a trade or a revive is told by the stats and the
            // bag that follow.
            GameEvent::NpcOffers { .. }
            | GameEvent::NpcOpened { .. }
            | GameEvent::NpcRefused { .. }
            | GameEvent::NpcClosed
            | GameEvent::Bought { .. }
            | GameEvent::BuyRefused { .. }
            | GameEvent::Sold { .. }
            | GameEvent::SellRefused { .. }
            | GameEvent::TeleportRefused { .. }
            | GameEvent::Repaired { .. }
            | GameEvent::RepairRefused { .. }
            | GameEvent::Deposited { .. }
            | GameEvent::DepositRefused { .. }
            | GameEvent::Withdrawn { .. }
            | GameEvent::WithdrawRefused { .. }
            | GameEvent::Revived
            | GameEvent::ReviveRefused { .. } => {}
            GameEvent::Connected => self.connected = true,
            GameEvent::Disconnected => *self = World::default(),
            GameEvent::EnteredWorld {
                zone,
                frame,
                position,
            } => {
                // A new world entry (login, teleport, relog): what was in
                // view before is gone, and so is the old frame. The server
                // tells again of the pets that are out. The NPCs that are
                // still in view after a move within the frame it does not
                // tell again, only those that came and went.
                let same = self.in_world && !frame.is_empty() && self.frame == *frame;
                self.entities.retain(|_, e| {
                    let (x, z) = (e.position.x - position.x, e.position.z - position.z);
                    same && e.kind == EntityKind::Npc && x.hypot(z) <= NPC_VIEW
                });
                self.pets.clear();
                self.in_world = true;
                self.zone.clone_from(zone);
                self.frame.clone_from(frame);
                self.position = Some(*position);
                self.destination = None;
            }
            GameEvent::SelfId(id) => self.me = Some(*id),
            GameEvent::LeftWorld => {
                *self = World {
                    connected: self.connected,
                    ..World::default()
                };
            }
            GameEvent::Health(gauge) => self.health = Some(*gauge),
            GameEvent::Mana(gauge) => self.mana = Some(*gauge),
            GameEvent::Gold(gold) => self.gold = Some(*gold),
            GameEvent::WornDurability(list) => {
                self.durability = list.iter().map(|d| (d.slot, (d.current, d.max))).collect();
            }
            GameEvent::DurabilityChanged { slot, current } => {
                if let Some(known) = self.durability.get_mut(slot) {
                    known.0 = *current;
                }
            }
            GameEvent::Level(level) => self.level = Some(*level),
            GameEvent::Speed(speed) => self.base_speed = Some(*speed),
            GameEvent::BuffStarted {
                owner,
                skill,
                token,
                remaining,
            } => {
                let ends_at = self.clock.zip(*remaining).map(|(now, left)| now + left);
                self.buffs.entry(*owner).or_default().insert(
                    *token,
                    Buff {
                        skill: *skill,
                        token: *token,
                        ends_at,
                    },
                );
            }
            GameEvent::BuffEnded { owner, tokens } => {
                if let Some(buffs) = self.buffs.get_mut(owner) {
                    for token in tokens {
                        buffs.remove(token);
                    }
                    if buffs.is_empty() {
                        self.buffs.remove(owner);
                    }
                }
            }
            GameEvent::Skills {
                known,
                points,
                masteries,
            } => {
                self.skills = known.iter().copied().collect();
                self.skill_points = Some(*points);
                self.masteries = masteries.iter().copied().collect();
            }
            GameEvent::SkillLearned { skill } => {
                self.skills.insert(*skill);
            }
            GameEvent::Inventory(slots) => {
                self.inventory = slots.iter().copied().collect();
            }
            GameEvent::InventorySlot { slot, stack } => match stack {
                Some(stack) => {
                    self.inventory.insert(*slot, *stack);
                }
                None => {
                    self.inventory.remove(slot);
                    // Whatever item was there, its pet's state went with it.
                    self.pet_items.remove(slot);
                }
            },
            GameEvent::SelfMoved { position } => {
                self.position = Some(*position);
                self.destination = None;
            }
            GameEvent::SelfMoving { from, to } => {
                self.position = Some(*from);
                self.destination = Some(*to);
            }
            GameEvent::EntityAppeared { id, kind, position } => {
                self.entities.insert(
                    *id,
                    Entity {
                        id: *id,
                        kind: *kind,
                        name: None,
                        position: *position,
                        destination: None,
                        item: None,
                        health: None,
                        speed: None,
                        alive: true,
                        rank: None,
                        party_monster: false,
                        level: None,
                    },
                );
            }
            GameEvent::EntityNamed { id, name } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.name = Some(name.clone());
                }
            }
            GameEvent::EntityMoved { id, position } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.position = *position;
                    entity.destination = None;
                }
            }
            GameEvent::EntityMoving { id, from, to } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.position = *from;
                    entity.destination = Some(*to);
                }
            }
            // What an attack did to a body comes in events of its own.
            GameEvent::AttackLanded { .. }
            | GameEvent::Struck { .. }
            | GameEvent::Fighting { .. }
            | GameEvent::ExpGained { .. }
            | GameEvent::AttackRefused { .. }
            | GameEvent::PickedUp { .. }
            | GameEvent::PickUpRefused { .. }
            | GameEvent::ItemUsed { .. }
            | GameEvent::SkillUsed { .. }
            | GameEvent::SkillRefused { .. }
            | GameEvent::SkillLearnRefused { .. }
            | GameEvent::ItemUseRefused { .. } => {}
            GameEvent::EntityItem { id, item } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.item = Some(*item);
                }
            }
            GameEvent::EntityRank {
                id,
                rank,
                level,
                party,
            } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.rank = Some(*rank);
                    entity.party_monster = *party;
                    entity.level = (*level > 0).then_some(*level);
                }
            }
            GameEvent::EntityHealth { id, health } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.health = Some(*health);
                }
            }
            GameEvent::EntitySpeed { id, speed } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.speed = Some(*speed);
                }
                // A character's speed is kept by its id as well: the
                // character's own is told this way, and it is no body in
                // its own view.
                if id.space == IdSpace::Object {
                    self.speeds.insert(*id, *speed);
                }
            }
            GameEvent::EntityDied { id } => {
                if let Some(entity) = self.entities.get_mut(id) {
                    entity.alive = false;
                }
            }
            GameEvent::EntityGone { id } => {
                self.entities.remove(id);
                if Some(*id) != self.me {
                    self.speeds.remove(id);
                    self.buffs.remove(id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32) -> Position {
        Position { x, y: 0.0, z: 0.0 }
    }

    fn entered(x: f32) -> GameEvent {
        GameEvent::EnteredWorld {
            zone: "testzone".to_owned(),
            frame: "1/2".to_owned(),
            position: at(x),
        }
    }

    #[test]
    fn reckons_the_walks_from_the_speeds_it_was_told() {
        let mut world = World::default();
        let me = EntityId::object(42);
        let flat = |x: f32, z: f32| Position { x, y: 0.0, z };
        world.apply(&GameEvent::SelfId(me));
        world.apply(&GameEvent::SelfMoved {
            position: flat(0.0, 0.0),
        });
        world.advance(Duration::from_secs(10));
        world.apply(&GameEvent::SelfMoving {
            from: flat(0.0, 0.0),
            to: flat(30.0, 40.0),
        });
        // No speed known: the character stays where the walk started.
        world.advance(Duration::from_secs(11));
        assert_eq!(world.position(), Some(flat(0.0, 0.0)));
        assert_eq!(world.speed(), None);

        world.apply(&GameEvent::Speed(10.0));
        world.advance(Duration::from_secs(12));
        assert_eq!(world.position(), Some(flat(6.0, 8.0)));
        // A speed told for the character's own id goes before the base.
        world.apply(&GameEvent::EntitySpeed {
            id: me,
            speed: 20.0,
        });
        assert_eq!(world.speed(), Some(20.0));
        world.advance(Duration::from_secs(13));
        assert_eq!(world.position(), Some(flat(18.0, 24.0)));
        // It stops at the end of the walk, and the game's word replaces
        // the reckoning.
        world.advance(Duration::from_secs(60));
        assert_eq!(world.position(), Some(flat(30.0, 40.0)));
        world.apply(&GameEvent::SelfMoved {
            position: flat(29.0, 41.0),
        });
        world.advance(Duration::from_secs(61));
        assert_eq!(world.position(), Some(flat(29.0, 41.0)));

        // A monster walks at the speed told for it; one with no speed told
        // stays.
        for raw in [1, 2] {
            let id = EntityId::monster(raw);
            world.apply(&GameEvent::EntityAppeared {
                id,
                kind: EntityKind::Monster,
                position: flat(0.0, 0.0),
            });
            world.apply(&GameEvent::EntityMoving {
                id,
                from: flat(0.0, 0.0),
                to: flat(0.0, 100.0),
            });
        }
        world.apply(&GameEvent::EntitySpeed {
            id: EntityId::monster(1),
            speed: 16.0,
        });
        world.advance(Duration::from_secs(63));
        assert_eq!(
            world.entity(EntityId::monster(1)).unwrap().position,
            flat(0.0, 32.0)
        );
        assert_eq!(
            world.entity(EntityId::monster(2)).unwrap().position,
            flat(0.0, 0.0)
        );
        // Time that does not move forward moves nothing.
        world.advance(Duration::from_secs(62));
        assert_eq!(
            world.entity(EntityId::monster(1)).unwrap().position,
            flat(0.0, 32.0)
        );
    }

    #[test]
    fn keeps_the_buffs_by_body() {
        let mut world = World::default();
        let me = EntityId::object(42);
        let other = EntityId::object(43);
        let start = |owner, skill, token, secs| GameEvent::BuffStarted {
            owner,
            skill,
            token,
            remaining: Some(Duration::from_secs(secs)),
        };
        // Told before the game names the character: still the character's.
        world.apply(&start(me, 7, 1, 60));
        assert!(!world.has_buff(7));
        world.apply(&GameEvent::SelfId(me));
        assert!(world.has_buff(7));
        assert_eq!(world.buffs().next().unwrap().ends_at, None);

        world.advance(Duration::from_secs(100));
        world.apply(&start(me, 8, 2, 60));
        world.apply(&start(other, 9, 1, 5));
        assert_eq!(
            world
                .buffs()
                .map(|b| (b.skill, b.ends_at))
                .collect::<Vec<_>>(),
            [(7, None), (8, Some(Duration::from_secs(160)))]
        );
        assert!(!world.has_buff(9));
        assert_eq!(world.buffs_of(other).count(), 1);

        world.apply(&GameEvent::BuffEnded {
            owner: me,
            tokens: vec![1, 5],
        });
        assert!(!world.has_buff(7) && world.has_buff(8));
        // A body that leaves takes its buffs along; the character's own
        // stay.
        world.apply(&GameEvent::EntityGone { id: other });
        world.apply(&GameEvent::EntityGone { id: me });
        assert_eq!(world.buffs_of(other).count(), 0);
        assert!(world.has_buff(8));
    }

    #[test]
    fn keeps_the_skills_as_told() {
        let mut world = World::default();
        assert!(!world.knows_skill(3));
        assert_eq!(world.skill_points(), None);
        world.apply(&GameEvent::Skills {
            known: vec![9, 3],
            points: 40,
            masteries: vec![(257, 12)],
        });
        assert_eq!(world.skills().collect::<Vec<_>>(), [3, 9]);
        assert_eq!(world.skill_points(), Some(40));
        assert_eq!(world.masteries().collect::<Vec<_>>(), [(257, 12)]);
        world.apply(&GameEvent::SkillLearned { skill: 5 });
        assert!(world.knows_skill(5));
        // A new state replaces the old one whole.
        world.apply(&GameEvent::Skills {
            known: vec![5],
            points: 0,
            masteries: vec![],
        });
        assert!(!world.knows_skill(3));
        assert_eq!(world.masteries().count(), 0);
    }

    #[test]
    fn keeps_the_bag_the_gold_and_the_level_as_told() {
        let mut world = World::default();
        let stack = |item_id, quantity| ItemStack { item_id, quantity };
        world.apply(&GameEvent::Inventory(vec![
            (9, stack(4, 2)),
            (3, stack(7, 1)),
        ]));
        world.apply(&GameEvent::Gold(120));
        world.apply(&GameEvent::Level(5));
        assert_eq!(
            world.inventory().collect::<Vec<_>>(),
            [(3, stack(7, 1)), (9, stack(4, 2))]
        );
        world.apply(&GameEvent::InventorySlot {
            slot: 9,
            stack: Some(stack(4, 1)),
        });
        world.apply(&GameEvent::InventorySlot {
            slot: 3,
            stack: None,
        });
        assert_eq!(world.inventory().collect::<Vec<_>>(), [(9, stack(4, 1))]);
        // A new arrival changes where the character is, not what it has.
        world.apply(&GameEvent::EnteredWorld {
            zone: "town".to_owned(),
            frame: String::new(),
            position: Position {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
        });
        assert_eq!(world.inventory().count(), 1);
        assert_eq!((world.gold(), world.level()), (Some(120), Some(5)));
        // A new list replaces the old one whole.
        world.apply(&GameEvent::Inventory(vec![]));
        assert_eq!(world.inventory().count(), 0);
    }

    #[test]
    fn a_monster_and_an_object_with_one_number_are_two_bodies() {
        let mut world = World::default();
        let at = |x| Position { x, y: 0.0, z: 0.0 };
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId::object(7),
            kind: EntityKind::Player,
            position: at(1.0),
        });
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId::monster(7),
            kind: EntityKind::Monster,
            position: at(2.0),
        });
        assert_eq!(world.entities().count(), 2);
        world.apply(&GameEvent::EntityHealth {
            id: EntityId::monster(7),
            health: Gauge {
                current: 30,
                max: 100,
            },
        });
        world.apply(&GameEvent::EntitySpeed {
            id: EntityId::monster(7),
            speed: 16.0,
        });
        let monster = world.entity(EntityId::monster(7)).unwrap();
        assert_eq!(monster.health.map(|h| h.current), Some(30));
        assert_eq!(monster.speed, Some(16.0));
        assert_eq!(world.entity(EntityId::object(7)).unwrap().health, None);
        world.apply(&GameEvent::EntityGone {
            id: EntityId::monster(7),
        });
        assert_eq!(
            world.entity(EntityId::object(7)).map(|e| e.kind),
            Some(EntityKind::Player)
        );
    }

    #[test]
    fn percent_is_bounded_and_does_not_overflow() {
        assert_eq!(
            Gauge {
                current: 50,
                max: 200
            }
            .percent(),
            25
        );
        assert_eq!(
            Gauge {
                current: 4_000_000_000,
                max: 4_000_000_000
            }
            .percent(),
            100
        );
        assert_eq!(Gauge::default().percent(), 0);
        assert_eq!(
            Gauge {
                current: 300,
                max: 200
            }
            .percent(),
            100
        );
    }

    #[test]
    fn a_move_within_the_frame_keeps_the_npcs_in_view() {
        let mut world = World::default();
        let enter = |frame: &str, x: f32| GameEvent::EnteredWorld {
            zone: "town".to_owned(),
            frame: frame.to_owned(),
            position: at(x),
        };
        let shown = |raw: i64, kind: EntityKind, x: f32| GameEvent::EntityAppeared {
            id: EntityId::object(raw),
            kind,
            position: at(x),
        };
        world.apply(&enter("1/2", 0.0));
        world.apply(&shown(70, EntityKind::Npc, 30.0));
        world.apply(&shown(71, EntityKind::Npc, 5000.0));
        world.apply(&shown(72, EntityKind::Player, 30.0));
        let has = |world: &World, raw| world.entity(EntityId::object(raw)).is_some();
        // The town's own scroll: the server tells nothing again.
        world.apply(&enter("1/2", 10.0));
        assert!(has(&world, 70));
        assert!(!has(&world, 71) && !has(&world, 72));
        // Another frame: all of it is told again.
        world.apply(&enter("3/4", 10.0));
        assert!(!has(&world, 70));
        // No frame told: nothing says that the places still hold.
        world.apply(&enter("", 0.0));
        world.apply(&shown(70, EntityKind::Npc, 30.0));
        world.apply(&enter("", 0.0));
        assert!(!has(&world, 70));
    }

    #[test]
    fn entering_the_world_sets_the_zone_and_the_frame_before_the_id() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(5.0));
        assert!(world.in_world());
        assert_eq!(world.zone(), "testzone");
        assert_eq!(world.frame(), "1/2");
        assert_eq!(world.position(), Some(at(5.0)));
        assert_eq!(world.me(), None);

        world.apply(&GameEvent::SelfId(EntityId::object(42)));
        assert_eq!(world.me(), Some(EntityId::object(42)));
    }

    #[test]
    fn tracks_entities_through_their_life() {
        let mut world = World::new();
        let id = EntityId::object(7);
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0));
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Monster,
            position: at(10.0),
        });
        world.apply(&GameEvent::EntityMoved {
            id,
            position: at(20.0),
        });
        assert_eq!(world.entity(id).unwrap().position, at(20.0));
        assert!(world.entity(id).unwrap().alive);
        assert_eq!(world.entity(id).unwrap().name, None);
        world.apply(&GameEvent::EntityNamed {
            id,
            name: "Dana".to_owned(),
        });
        assert_eq!(world.entity(id).unwrap().name.as_deref(), Some("Dana"));

        world.apply(&GameEvent::EntityDied { id });
        assert!(!world.entity(id).unwrap().alive);

        world.apply(&GameEvent::EntityGone { id });
        assert!(world.entity(id).is_none());
    }

    #[test]
    fn a_walk_keeps_its_start_and_its_destination_until_a_stop() {
        let mut world = World::new();
        world.apply(&entered(0.0));
        assert_eq!(world.destination(), None);
        world.apply(&GameEvent::SelfMoving {
            from: at(1.0),
            to: at(50.0),
        });
        assert_eq!(world.position(), Some(at(1.0)));
        assert_eq!(world.destination(), Some(at(50.0)));
        world.apply(&GameEvent::SelfMoved { position: at(30.0) });
        assert_eq!(world.position(), Some(at(30.0)));
        assert_eq!(world.destination(), None);

        // A new world entry ends a walk too.
        world.apply(&GameEvent::SelfMoving {
            from: at(30.0),
            to: at(50.0),
        });
        world.apply(&entered(7.0));
        assert_eq!(world.destination(), None);
    }

    #[test]
    fn a_body_in_view_walks_and_stops() {
        let mut world = World::new();
        let id = EntityId::object(7);
        world.apply(&entered(0.0));
        world.apply(&GameEvent::EntityMoving {
            id,
            from: at(1.0),
            to: at(2.0),
        });
        assert_eq!(
            world.entities().count(),
            0,
            "a body never seen is not invented"
        );
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Player,
            position: at(0.0),
        });
        world.apply(&GameEvent::EntityMoving {
            id,
            from: at(1.0),
            to: at(2.0),
        });
        let seen = world.entity(id).unwrap();
        assert_eq!((seen.position, seen.destination), (at(1.0), Some(at(2.0))));
        world.apply(&GameEvent::EntityMoved {
            id,
            position: at(1.5),
        });
        let seen = world.entity(id).unwrap();
        assert_eq!((seen.position, seen.destination), (at(1.5), None));
    }

    #[test]
    fn a_new_world_entry_clears_what_was_in_view() {
        let mut world = World::new();
        world.apply(&entered(0.0));
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId::object(7),
            kind: EntityKind::Player,
            position: at(1.0),
        });
        world.apply(&entered(500.0));
        assert_eq!(world.entities().count(), 0);
        assert_eq!(world.position(), Some(at(500.0)));
    }

    #[test]
    fn leaving_the_world_keeps_the_connection() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0));
        world.apply(&GameEvent::SelfId(EntityId::object(1)));
        world.apply(&GameEvent::Health(Gauge { current: 1, max: 1 }));
        world.apply(&GameEvent::LeftWorld);
        assert!(world.connected());
        assert!(!world.in_world());
        assert_eq!(world.me(), None);
        assert_eq!(world.zone(), "");
        assert!(world.health().is_none());
    }

    #[test]
    fn a_disconnect_forgets_everything() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0));
        world.apply(&GameEvent::Health(Gauge { current: 1, max: 1 }));
        world.apply(&GameEvent::Disconnected);
        assert!(!world.connected());
        assert!(!world.in_world());
        assert!(world.health().is_none());
    }

    #[test]
    fn events_about_unknown_entities_are_ignored() {
        let mut world = World::new();
        world.apply(&GameEvent::EntityMoved {
            id: EntityId::object(9),
            position: at(1.0),
        });
        world.apply(&GameEvent::EntityDied {
            id: EntityId::object(9),
        });
        assert_eq!(world.entities().count(), 0);
    }

    #[test]
    fn keeps_the_party_it_is_told_of() {
        let me = EntityId::object(1);
        let ann = EntityId::object(2);
        let bob = EntityId::object(3);
        let member = |id, name: &str| PartyMember {
            id,
            name: name.to_owned(),
            level: Some(5),
            health_tenths: Some(10),
            mana_tenths: Some(10),
            guild: None,
        };
        let mut world = World::default();
        world.apply(&GameEvent::SelfId(me));
        world.apply(&GameEvent::PartyInvited {
            by: ann,
            join: false,
            flags: PartyFlags::default(),
        });
        assert_eq!(world.invitation().map(|i| i.by), Some(ann));
        world.apply(&GameEvent::PartyJoined(Party {
            id: 9,
            leader: ann,
            flags: PartyFlags::default(),
            members: vec![member(ann, "Ann"), member(me, "Me")],
        }));
        assert_eq!(world.invitation(), None);
        world.apply(&GameEvent::PartyMemberJoined(member(bob, "Bob")));
        world.apply(&GameEvent::PartyMemberChanged {
            id: bob,
            level: Some(6),
            health_tenths: Some(3),
            mana_tenths: None,
            guild: Some("Owls".to_owned()),
        });
        world.apply(&GameEvent::PartyLeader(bob));
        let party = world.party().unwrap();
        assert_eq!(party.leader, bob);
        assert!(!party.full());
        let got = &party.members[2];
        assert_eq!(
            (
                got.level,
                got.health_tenths,
                got.mana_tenths,
                got.guild.as_deref()
            ),
            (Some(6), Some(3), Some(10), Some("Owls"))
        );
        world.apply(&GameEvent::PartyMemberLeft {
            id: ann,
            reason: crate::link::PartyLeave::Left,
        });
        assert!(!world.party().unwrap().has(ann));
        // The character itself is put out: it has no party.
        world.apply(&GameEvent::PartyMemberLeft {
            id: me,
            reason: crate::link::PartyLeave::Kicked,
        });
        assert_eq!(world.party(), None);
        // A refusal ends the invitation that waited.
        world.apply(&GameEvent::PartyInvited {
            by: ann,
            join: true,
            flags: PartyFlags::default(),
        });
        world.apply(&GameEvent::PartyRefused {
            reason: "the invitation ran out".to_owned(),
        });
        assert_eq!(world.invitation(), None);
        assert_eq!(
            Position {
                x: 0.0,
                y: 3.0,
                z: 4.0
            }
            .distance(Position {
                x: 0.0,
                y: 0.0,
                z: 0.0
            }),
            5.0
        );
    }

    #[test]
    fn keeps_a_pets_health_and_hunger_and_the_characters_states() {
        let mut world = World::new();
        let fang = EntityId::object(70);
        world.apply(&GameEvent::PetOut(Pet {
            id: fang,
            kind: PetKind::Fighter,
            name: None,
            health: 500,
            max_health: Some(1_000),
            hunger: Some(9_000),
            level: Some(3),
            item_slot: None,
        }));
        let pet = |world: &World| world.pets().next().unwrap().clone();
        assert_eq!(
            (pet(&world).health_percent(), pet(&world).hunger_percent()),
            (Some(50), Some(90))
        );
        world.apply(&GameEvent::PetState {
            id: fang,
            health: Some(250),
            max_health: None,
            hunger: None,
        });
        assert_eq!(pet(&world).health_percent(), Some(25));
        world.apply(&GameEvent::PetState {
            id: fang,
            health: None,
            max_health: Some(500),
            hunger: Some(1_234),
        });
        assert_eq!(
            (pet(&world).health_percent(), pet(&world).hunger_percent()),
            (Some(50), Some(12))
        );
        // Another's pet changes nothing.
        world.apply(&GameEvent::PetState {
            id: EntityId::object(71),
            health: Some(1),
            max_health: None,
            hunger: None,
        });
        assert_eq!(pet(&world).health, 250);
        assert_eq!(world.status(), 0);
        world.apply(&GameEvent::Status { mask: 0x48 });
        assert_eq!(world.status(), 0x48);
    }

    #[test]
    fn tells_which_item_a_pet_came_out_of() {
        let pet = |raw, item_slot| {
            GameEvent::PetOut(Pet {
                id: EntityId::object(raw),
                kind: PetKind::Picker,
                name: None,
                health: 50,
                max_health: None,
                hunger: None,
                level: None,
                item_slot,
            })
        };
        let out = |slot| GameEvent::PetItem {
            slot,
            state: PetItemState::Out,
        };
        let slot_of = |world: &World, raw| {
            world
                .pets()
                .find(|p| p.id == EntityId::object(raw))
                .and_then(|p| p.item_slot)
        };
        // The item's word first, then the pet whose data could not be read
        // to its end; and the other way round.
        let mut world = World::default();
        world.apply(&out(4));
        world.apply(&pet(70, None));
        assert_eq!(slot_of(&world, 70), Some(4));
        world.apply(&pet(71, None));
        assert_eq!(slot_of(&world, 71), None);
        world.apply(&out(6));
        assert_eq!(slot_of(&world, 71), Some(6));
        // Two pets of unknown items and one item: no telling which.
        let mut world = World::default();
        world.apply(&pet(70, None));
        world.apply(&pet(71, None));
        world.apply(&out(4));
        assert_eq!((slot_of(&world, 70), slot_of(&world, 71)), (None, None));
        // A pet that says its item marks the item as out, and leaves with
        // the others at an arrival.
        let mut world = World::default();
        world.apply(&pet(70, Some(2)));
        assert_eq!(world.pet_item(2), Some(PetItemState::Out));
        world.apply(&GameEvent::PetGone {
            id: EntityId::object(70),
        });
        assert_eq!(world.pets().count(), 0);
        world.apply(&pet(71, Some(3)));
        world.apply(&entered(0.0));
        assert_eq!(world.pets().count(), 0);
        // An emptied slot forgets what its item said.
        world.apply(&GameEvent::InventorySlot {
            slot: 3,
            stack: None,
        });
        assert_eq!(world.pet_item(3), None);
    }

    #[test]
    fn tells_the_most_worn_item() {
        use crate::link::Durability;
        let mut world = World::new();
        assert_eq!(world.most_worn(), None);
        let worn = |slot, current, max| Durability { slot, current, max };
        world.apply(&GameEvent::WornDurability(vec![
            worn(1, 20, 40),
            worn(6, 5, 50),
            worn(2, 7, 0),
        ]));
        // A most of 0 says nothing.
        assert_eq!(world.most_worn(), Some((6, 10)));
        world.apply(&GameEvent::DurabilityChanged {
            slot: 1,
            current: 2,
        });
        assert_eq!(world.most_worn(), Some((1, 5)));
        // A slot the list did not have is not guessed at.
        world.apply(&GameEvent::DurabilityChanged {
            slot: 9,
            current: 0,
        });
        assert_eq!(world.most_worn(), Some((1, 5)));
        // A new list is the whole of it.
        world.apply(&GameEvent::WornDurability(vec![worn(1, 40, 40)]));
        assert_eq!(world.most_worn(), Some((1, 100)));
    }
}
