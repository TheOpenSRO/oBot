//! Hunting: pick a monster, walk to it, attack it, pick the next.
//!
//! What this behaviour relies on, from TrueSRO's server code
//! (`server/internal/session/combat.go`, `keepup.go`):
//!
//! - One attack request is the whole fight. The server repeats the swing by
//!   itself until the monster is dead, and reports every blow.
//! - An attack from out of reach is refused, and the server then says where
//!   it has the monster.
//! - An attack on the monster the server is already swinging at changes
//!   nothing, so asking again does no harm.
//! - A skill is answered like an attack, and after one that does damage
//!   the server goes on with the plain swing (`skill.go`). A skill that is
//!   not ready, or that the character cannot pay for, is refused in words
//!   and costs nothing.
//!
//! It can be given an area, a centre and a radius: then it takes only
//! monsters inside, and walks back to the centre when there is none.
//!
//! Skills are given to it by id, in the order to prefer them. It uses the
//! first that the character knows and that it takes to be ready, whenever
//! the character is at its monster, and attacks plainly otherwise. It does
//! not read the game's skill table, so it knows a skill's reuse time only
//! when it is told one. Without it, it asks again after a use and takes the
//! server's "skill on cooldown" as the answer to wait. It tells a refused
//! skill from a refused attack by the server's words, which is a reading of
//! its own: the result does not name the skill.
//!
//! Imbues are given to it apart from the skills. An imbue is a short buff
//! that adds damage to the character's own blows. From TrueSRO's server
//! code (`skillimbue.go`, `skill.go`, `buffs.go`):
//!
//! - It works on plain swings and on skills, for as long as it lasts, and
//!   only one runs at a time: another is refused meanwhile.
//! - It needs no target, and casting it ends the server's own swinging, so
//!   the fight has to be asked for again after it.
//!
//! So an imbue is cast only at a monster that is being fought or is close,
//! never on the way to a far one or with none about; the first of them
//! that is ready, when no imbue runs; and the next request of the fight
//! waits for its answer.
//!
//! - A blow reaches when the distance on the ground is within the two
//!   bodies' radii and the weapon's range, with 2 units to spare; a player
//!   character's radius is 4 (`server/internal/combat/reach.go`).
//! - For 6 seconds after it arrives in the world a character can attack
//!   nothing (`arrival.go`).
//!
//! What it does not know: the monster's radius and the weapon's range,
//! which are in the game's tables. So it walks to the monster's own point,
//! and takes [`NEAR`], what the rule gives with both at nothing, as the
//! distance at which a blow surely reaches. While the world has the
//! character still on its way and further off than that, it does not ask.
//! With a bow it walks closer than it would have to.
//! The waiting times below are this behaviour's own choices.

use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent, LinkKind};
use crate::place;
use crate::route::{Finder, Found, Leg, Trip, Waypoint, WAY_PATIENCE};
use crate::travel::{Goal, Journey, Orders};
use crate::world::{Entity, EntityId, EntityKind, Position, World};
use std::collections::{BTreeMap, BTreeSet};

/// A monster can hit multiple members in one attack. Keep the victims
/// separately so that one leaving the party cannot erase another's hit.
#[derive(Debug, Default)]
struct Protection {
    name: Option<String>,
    hits: BTreeMap<(EntityId, EntityId), Option<Duration>>,
}

impl Protection {
    fn covers(&self, world: &World, victim: EntityId) -> bool {
        Some(victim) != world.me()
            && world.party().is_some_and(|party| {
                party.members.iter().any(|member| {
                    member.id == victim
                        && self
                            .name
                            .as_ref()
                            .is_none_or(|name| member.name.eq_ignore_ascii_case(name))
                })
            })
    }

    fn update(&mut self, world: &World, event: &GameEvent) {
        match event {
            GameEvent::Fighting {
                monster,
                with,
                struck: true,
            } if self.covers(world, *with) => {
                self.hits.insert((*monster, *with), None);
            }
            GameEvent::PartyMemberLeft { id, .. } if Some(*id) != world.me() => {
                self.hits.retain(|(_, victim), _| victim != id)
            }
            GameEvent::EntityDied { id } | GameEvent::EntityGone { id } => self
                .hits
                .retain(|(monster, victim), _| monster != id && victim != id),
            GameEvent::PartyDissolved
            | GameEvent::PartyMemberLeft { .. }
            | GameEvent::PartyJoined(_)
            | GameEvent::EnteredWorld { .. }
            | GameEvent::LeftWorld
            | GameEvent::Disconnected => self.hits.clear(),
            _ => {}
        }
    }

    fn expire(&mut self, world: &World, now: Duration) {
        self.hits.retain(|(id, victim), at| {
            now.saturating_sub(*at.get_or_insert(now)) < STRUCK_MEMORY
                && world.party().is_some_and(|party| party.has(*victim))
                && world.entity(*id).is_some_and(|e| e.alive)
        });
    }
}

/// How long to wait between two attack requests that got no blow.
pub const RETRY: Duration = Duration::from_secs(1);

/// How long after a blow the fight is taken to be going on by itself.
pub const ENGAGED: Duration = Duration::from_secs(5);

/// How long a monster that struck the character is taken to be fighting
/// it. The time is this behaviour's own choice.
pub const STRUCK_MEMORY: Duration = Duration::from_secs(10);

/// How long a monster that no way leads to, or that the character could
/// not reach, is left alone. oBot's own choice.
pub const UNREACHABLE_MEMORY: Duration = Duration::from_secs(60);

/// How long a target is fought for with no blow landing, while it does not
/// strike the character, before it is taken to be out of reach: the
/// character is walking into something, or the monster stands where no
/// walk reaches. Counted from when the way to it was walked. oBot's own
/// choice.
pub const NO_BLOW_GIVE_UP: Duration = Duration::from_secs(20);

/// How long the character may stand in one place with a target, with no blow
/// landing and none from the target, before the way to it is looked for again
/// from where the character really stands. Through a client the walk into
/// reach is a straight one and ends at the first wall, and asking again only
/// meets the same wall; the client may also hold a walk back and not say so.
/// oBot's own choice.
pub const STAND_REPLAN: Duration = Duration::from_secs(3);

/// How long it may stand so before the target is left for another. oBot's
/// own choice.
pub const STAND_GIVE_UP: Duration = Duration::from_secs(6);

/// How far from where it stood the character must be to have moved: more
/// than the reckoning of a walk that ends at once at a wall adds. oBot's own
/// choice.
const STOOD: f32 = 20.0;

/// How far a monster may move from the end of the way found to it before a
/// way is looked for again.
const REPLAN: f32 = 15.0;

/// How long a target the server found too far, and that is walking, is let
/// come before it is asked for again. TrueSRO's server refuses an attack
/// from out of reach and tells where it has the monster
/// (`server/internal/session/combat.go`, `resyncMonster`); a monster
/// walking to the character comes into reach by itself. oBot's own choice.
pub const TOO_FAR_WAIT: Duration = Duration::from_secs(3);

/// How long a monster seen in somebody else's fight is left to them after
/// the last sign of it. The time is this behaviour's own choice.
pub const TAKEN_MEMORY: Duration = Duration::from_secs(10);

/// The distance on the ground at which a blow surely reaches: a player
/// character's radius of 4 and the 2 units the server allows.
pub const NEAR: f32 = 6.0;

/// How close a monster is before an imbue is cast for it: with blows
/// landing it is cast whatever the distance. An imbue of the game's table
/// lasts 15 seconds, and a character walks this far in about two. oBot's
/// own choice.
pub const IMBUE_NEAR: f32 = 100.0;

/// How long after an arrival in the world nothing can be attacked.
pub const ARRIVAL_GUARD: Duration = Duration::from_secs(6);

/// How close to its area's centre the character is taken to be home.
const HOME_NEAR: f32 = 10.0;

/// How long to wait before looking for a way home again.
const HOME_WAY_RETRY: Duration = Duration::from_secs(20);

/// How far from its area's centre, in the world's units, a hunt that
/// follows the travel's desk gives it the trip back: about two regions.
/// oBot's choice.
pub const FAR_HOME: f32 = 4000.0;

/// How long after giving the desk the trip back it is given again, when
/// the character is still far. oBot's choice.
const FAR_RETRY: Duration = Duration::from_secs(60);

/// How long to wait before asking the walk home again when the world does
/// not show it.
const HOME_RETRY: Duration = Duration::from_secs(5);

/// How long a walk that was asked may take to show in the world before it
/// is asked again.
const WALK_PATIENCE: Duration = Duration::from_secs(2);

/// How long a skill is left alone after the server said it is not ready or
/// cannot be paid for.
pub const COOLING: Duration = Duration::from_secs(2);

/// The refusals after which a skill is worth another try: TrueSRO's words
/// for a skill that is not ready and for a cost the character cannot pay.
const WAIT_REFUSALS: [&str; 3] = ["skill on cooldown", "not enough mana", "not enough health"];

/// How the server's refusal begins when a unique takes no blow from a
/// character of this build, whose strength or intelligence is the lower
/// (TrueSRO's `server/internal/session/uniquebuild.go`). It holds for as long
/// as the monster lives, so the monster is left alone, whatever it does.
const BARRED: &str = "This unique requires ";

/// The refusals after which a skill is set aside: the character does not
/// have it, or cannot use it as it is equipped or as it is asked. The
/// first six are the server's words; the last three the client's, when the
/// bot plays through it (TrueSRO's `docs/protocol/bot_bridge.md`, the
/// skill request's reason 3).
pub(crate) const DROP_REFUSALS: [&str; 9] = [
    "skill not known",
    "no such skill",
    "you cannot use this skill",
    "wrong weapon for this skill",
    "wrong equipment for this skill",
    "your weapon is broken",
    "the skill is not learned",
    "this skill is not cast at a monster",
    "a skill cast at a point on the ground is not taken",
];

/// How long the client says a skill still re-uses: its refusal `the skill
/// is re-using for <n> ms` (TrueSRO's `docs/protocol/bot_bridge.md`), when
/// the bot plays through the client.
pub(crate) fn reusing_for(reason: &str) -> Option<Duration> {
    let ms = reason
        .strip_prefix("the skill is re-using for ")?
        .strip_suffix(" ms")?;
    ms.trim().parse::<u64>().ok().map(Duration::from_millis)
}

/// What was heard about a skill since the last decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkillNews {
    Used,
    /// Not ready, or not paid for: left alone for the time the game said,
    /// or for [`COOLING`].
    Wait(Option<Duration>),
}

/// One skill the behaviour was given.
#[derive(Debug)]
struct SkillSlot {
    id: i64,
    /// The skill's reuse time, when the caller knows it.
    reuse: Option<Duration>,
    /// Not to be asked before this time.
    ready_at: Duration,
    /// Refused in a way another try will not change.
    set_aside: bool,
    news: Option<SkillNews>,
    /// The mana a use costs, when the caller knows it.
    mana: Option<u32>,
    /// The ids of the same skill's higher levels: the slot is passed over
    /// while the character knows one of them.
    higher: Vec<i64>,
}

impl SkillSlot {
    /// Takes in what was heard about the skill since the last decision.
    fn settle(&mut self, now: Duration) {
        match self.news.take() {
            Some(SkillNews::Used) => self.ready_at = now + self.reuse.unwrap_or(RETRY),
            Some(SkillNews::Wait(left)) => {
                self.ready_at = self.ready_at.max(now + left.unwrap_or(COOLING));
            }
            None => {}
        }
    }

    /// Whether the skill can be asked for: the character knows it and none
    /// of its higher levels, it is taken to be ready, and it can be paid.
    fn ready(&self, world: &World, now: Duration) -> bool {
        !self.set_aside
            && now >= self.ready_at
            && world.knows_skill(self.id)
            && !self.higher.iter().any(|h| world.knows_skill(*h))
            && self
                .mana
                .is_none_or(|cost| world.mana().is_none_or(|m| m.current >= cost))
    }
}

/// An imbue the behaviour was given.
#[derive(Debug)]
struct Imbue {
    slot: SkillSlot,
    /// Only for monsters of these ranks; for any when there is none.
    ranks: Vec<u8>,
}

/// How far a monster's point may be from the point last walked to before
/// the walk is asked again, in world units.
const SAME_POINT: f32 = 1.0;

/// The hunting behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Hunt {
    dungeon: Option<u16>,
    /// Only monsters of these names, compared without regard to ASCII
    /// case; any when there is none.
    names: Vec<String>,
    /// Never monsters of these names.
    skip: Vec<String>,
    /// Never monsters of these ranks. See [`GameEvent::EntityRank`].
    skip_ranks: Vec<u8>,
    /// Monsters of these names before the others, the nearest of them
    /// first.
    prefer: Vec<String>,
    prefer_ranks: Vec<u8>,
    lower_first: bool,
    protection: Option<Protection>,
    // Only strictly weaker attackers interrupt, bounding the stack by
    // the number of distinct strengths.
    interrupted: Vec<EntityId>,
    target: Option<EntityId>,
    target_died: bool,
    /// The point last walked to for this target.
    walked_to: Option<Position>,
    /// When the last attack was asked for this target.
    asked_at: Option<Duration>,
    /// A blow on the target arrived since the last decision.
    landed: bool,
    /// When the last blow on the target was noticed.
    landed_at: Option<Duration>,
    /// One cooldown and refusal state per skill, even if several lists use it.
    skills: Vec<SkillSlot>,
    general: Vec<usize>,
    by_rank: BTreeMap<u8, Vec<usize>>,
    /// The skill last asked for and not heard about since.
    asked_skill: Option<i64>,
    /// The imbues, the preferred first.
    imbues: Vec<Imbue>,
    /// Every skill of the game that is an imbue: while one runs on the
    /// character none is cast.
    imbue_ids: BTreeSet<i64>,
    /// When an imbue was asked for, until it is answered.
    imbue_asked_at: Option<Duration>,
    /// An imbue was answered since the last decision, and whether it took
    /// effect.
    imbue_answer: Option<bool>,
    /// An imbue took effect and ended the server's swinging: the fight is
    /// asked for again, though blows landed a moment ago.
    swing_again: bool,
    /// When the last walk was asked.
    walked_at: Option<Duration>,
    /// The character arrived in the world since the last decision.
    arrived: bool,
    /// Nothing is asked of the server's fighting before this time.
    guard_until: Option<Duration>,
    /// The area to hunt in: its centre and its radius on the ground.
    area: Option<(Position, f32)>,
    /// When the walk back to the centre was last asked.
    home_asked_at: Option<Duration>,
    /// The monsters whose blows at the character were told since the last
    /// decision.
    struck_now: Vec<EntityId>,
    /// The monsters that struck the character, and when each last did.
    struck: BTreeMap<EntityId, Duration>,
    /// What finds the way back, when there is a map.
    finder: Option<Finder>,
    /// The monster whose way was told the finder ahead, during a fight.
    ahead: Option<EntityId>,
    /// The found way back being walked, and when one was last looked for.
    home_trip: Option<Trip>,
    home_way_at: Option<Duration>,
    /// Since when the way back is being looked for.
    home_looking: Option<Duration>,
    /// The area as the game's minimap shows it, its centre's X and Y and
    /// its radius, placed in the character's frame at each decision.
    game_area: Option<(f32, f32, f32)>,
    /// Active minimap polygon and its projection in the current frame.
    polygon: Option<crate::polygon::Polygon>,
    projected: Vec<[f32; 2]>,
    /// The travel's desk, whose hunting area is kept to when it has one,
    /// and which is given the trip back when the area is far.
    orders: Option<Orders>,
    /// When the trip back to the area was last given to the desk.
    far_asked_at: Option<Duration>,
    /// Leave alone a monster somebody else is fighting.
    leave_taken: bool,
    /// The monsters told in somebody else's fight since the last decision.
    taken_now: Vec<EntityId>,
    /// The monsters in somebody else's fight, and when each was last told.
    taken: BTreeMap<EntityId, Duration>,
    /// The monsters out of reach, and when that was found.
    unreachable: BTreeMap<EntityId, Duration>,
    /// The way to the target: where it ends, and the walk along it before
    /// the last straight stretch (none: that stretch is all of it).
    target_way: Option<(Waypoint, Option<Trip>)>,
    /// Since when the way to the target is looked for.
    target_looking: Option<Duration>,
    /// Since when the target is fought for: from its choice, or from the
    /// end of the walk to it.
    target_since: Option<Duration>,
    /// Where the character stands while it has the target, and since when.
    stood: Option<(Position, Duration)>,
    /// The way was looked for again from there.
    replanned: bool,
    /// The monsters that take no blow from this character ([`BARRED`]).
    barred: BTreeSet<EntityId>,
    /// The server found the target too far: heard, and when it was
    /// noticed.
    too_far_heard: bool,
    too_far_at: Option<Duration>,
}

/// What the way to the target wants now.
enum WayStep {
    /// Ask this walk.
    Go(Action),
    /// Nothing now.
    Stand,
    /// No way leads there.
    Out,
}

impl Hunt {
    /// Keep a local training circle on the map where it was picked.
    pub fn in_dungeon(mut self, region: u16) -> Self {
        self.dungeon = Some(region);
        self
    }

    /// Hunts every monster, nearest first.
    pub fn any() -> Self {
        Hunt::default()
    }

    /// Hunts only the monsters of this name.
    pub fn named(name: &str) -> Self {
        Hunt::named_any([name])
    }

    /// Hunts only the monsters of these names.
    pub fn named_any<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        Hunt {
            names: names.into_iter().map(str::to_owned).collect(),
            ..Hunt::default()
        }
    }

    /// Leaves the monsters of these names alone, unless they strike the
    /// character.
    pub fn skipping<'a>(mut self, names: impl IntoIterator<Item = &'a str>) -> Self {
        self.skip.extend(names.into_iter().map(str::to_owned));
        self
    }

    /// Leaves the monsters of these ranks alone, unless they strike the
    /// character. See [`GameEvent::EntityRank`].
    pub fn skipping_ranks(mut self, ranks: impl IntoIterator<Item = u8>) -> Self {
        self.skip_ranks.extend(ranks);
        self
    }

    /// Leaves alone a monster somebody else is fighting: one that struck
    /// at another character or at another's pet, or that another character
    /// used a skill on, within [`TAKEN_MEMORY`]. One that strikes the
    /// character is still fought, and so is one the character's blows
    /// landed on before the other fight was told. The character's party
    /// and its own pets are not somebody else.
    ///
    /// A plain swing of another player's is told to the others only as the
    /// monster's damage, without who struck (TrueSRO's `OpMonsterDamaged`),
    /// and the character's own pet and lasting states are told the same
    /// way: such a fight is seen once the monster strikes back.
    pub fn leaving_taken(mut self) -> Self {
        self.leave_taken = true;
        self
    }

    /// Hunts the monsters of these names before the others.
    pub fn preferring<'a>(mut self, names: impl IntoIterator<Item = &'a str>) -> Self {
        self.prefer.extend(names.into_iter().map(str::to_owned));
        self
    }

    /// Prefer these ranks after preferred names and before distance.
    pub fn preferring_ranks(mut self, ranks: impl IntoIterator<Item = u8>) -> Self {
        self.prefer_ranks.extend(ranks);
        self
    }

    /// Help the whole party while hunting, or wait exclusively for hits
    /// on the named member. Self defense remains active in both modes.
    pub fn protecting_party(mut self, member: Option<&str>) -> Self {
        self.protection = Some(Protection {
            name: member
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            ..Protection::default()
        });
        self
    }

    /// Interrupt an ongoing fight for a lower class of monster hitting us.
    pub fn lower_attackers_first(mut self) -> Self {
        self.lower_first = true;
        self
    }

    /// Adds a skill to use on the monster, after the ones already added.
    /// `reuse` is the skill's reuse time, when the caller knows it.
    pub fn with_skill(self, id: i64, reuse: Option<Duration>) -> Self {
        self.with_ranked_skill(id, reuse, &[])
    }

    /// Append to each selected rank's priority list, or the general list
    /// when no ranks are given. A rank without a list uses the general one.
    pub fn with_ranked_skill(mut self, id: i64, reuse: Option<Duration>, ranks: &[u8]) -> Self {
        let index = match self.skills.iter().position(|slot| slot.id == id) {
            Some(index) => index,
            None => {
                self.skills.push(SkillSlot {
                    id,
                    reuse,
                    ready_at: Duration::ZERO,
                    set_aside: false,
                    news: None,
                    mana: None,
                    higher: Vec::new(),
                });
                self.skills.len() - 1
            }
        };
        if ranks.is_empty() {
            self.general.push(index);
        }
        for &rank in ranks {
            self.by_rank.entry(rank).or_default().push(index);
        }
        self
    }

    /// Tells that added skills are levels of one skill, the highest first:
    /// only the highest the character knows is used. (TrueSRO's server
    /// keeps every level a character learned as known: `skill.Store`'s
    /// `Learn` adds the level and keeps the ones before it.)
    pub fn same_skill(mut self, levels: &[i64]) -> Self {
        for (i, id) in levels.iter().enumerate() {
            let imbues = self.imbues.iter_mut().map(|imbue| &mut imbue.slot);
            for slot in self.skills.iter_mut().chain(imbues).filter(|s| s.id == *id) {
                slot.higher = levels[..i].to_vec();
            }
        }
        self
    }

    /// Tells the mana a use of an added skill costs: the skill is then
    /// left alone while the character has less.
    pub fn skill_mana(mut self, id: i64, mana: u32) -> Self {
        for slot in self.skills.iter_mut().filter(|s| s.id == id) {
            slot.mana = Some(mana);
        }
        self
    }

    /// Adds an imbue to keep running during a fight, after the ones
    /// already added; for monsters of these ranks only, or for any when
    /// none is given. `reuse` and `mana` as for a skill. See the module
    /// text.
    pub fn with_imbue(
        mut self,
        id: i64,
        reuse: Option<Duration>,
        mana: Option<u32>,
        ranks: &[u8],
    ) -> Self {
        self.imbue_ids.insert(id);
        self.imbues.push(Imbue {
            slot: SkillSlot {
                id,
                reuse,
                ready_at: Duration::ZERO,
                set_aside: false,
                news: None,
                mana,
                higher: Vec::new(),
            },
            ranks: ranks.to_vec(),
        });
        self
    }

    /// Tells which skills of the game are imbues, so that one the player
    /// cast is seen too.
    pub fn knowing_imbues(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.imbue_ids.extend(ids);
        self
    }

    /// Keeps the hunt to the monsters within `radius` of `centre` on the
    /// ground, and brings the character back to the centre when there is
    /// none.
    pub fn within(mut self, centre: Position, radius: f32) -> Self {
        self.area = Some((centre, radius));
        self
    }

    /// Hunts only inside a circle given as the game's minimap shows it:
    /// its centre's X and Y, and its radius, in the minimap's units (see
    /// [`crate::place`]). It is placed in the frame the character is in.
    /// Where the minimap has no such coordinates, as in a dungeon, no
    /// monster is inside it and there is no walk back to it.
    pub fn within_game(mut self, x: f32, y: f32, radius: f32) -> Self {
        self.game_area = Some((x, y, radius));
        self
    }

    /// Keeps to the hunting area the travel's desk was given (by an order
    /// to go and hunt there, or set) in place of its own, and, when the
    /// area is more than [`FAR_HOME`] away, as after a death or a return
    /// scroll, gives the trip back to the desk, which goes by the whole
    /// map's ways and by teleports.
    pub fn following(mut self, orders: Orders) -> Self {
        // The sample profile's 30 minimap units when hunting without a circle.
        let radius = self
            .game_area
            .map(|(_, _, r)| r)
            .or_else(|| self.area.map(|(_, r)| r / place::GAME_UNIT))
            .unwrap_or(30.0);
        orders.hunt_at_places(radius);
        self.orders = Some(orders);
        self
    }

    /// Walks by the ways this finder finds: to the monster chosen, which is
    /// left alone for [`UNREACHABLE_MEMORY`] when no way leads to it, and
    /// back to the area, straight only when it finds none.
    pub fn finding(mut self, finder: Finder) -> Self {
        self.finder = Some(finder);
        self
    }

    /// The walk back to the area's centre, when the character is away from
    /// it and the walk is not under way.
    fn go_home(&mut self, world: &World, me: Position, now: Duration) -> Option<Action> {
        let (centre, _) = self.area?;
        if flat_distance(me, centre) <= HOME_NEAR {
            self.home_trip = None;
            return None;
        }
        if let (Some(orders), Some((x, y, radius))) = (&self.orders, self.game_area) {
            if flat_distance(me, centre) > FAR_HOME {
                let due = self
                    .far_asked_at
                    .is_none_or(|at| now.saturating_sub(at) >= FAR_RETRY);
                if due && orders.journey() != Journey::Going {
                    self.far_asked_at = Some(now);
                    self.home_trip = None;
                    orders.go_to_area(
                        Goal::Place { x, y },
                        radius,
                        orders.pick_radius(),
                        orders.polygon(),
                    );
                }
                return None;
            }
        }
        if let Some(finder) = &self.finder {
            let due = self
                .home_way_at
                .is_none_or(|at| now.saturating_sub(at) >= HOME_WAY_RETRY);
            if self.home_trip.is_none() && (due || self.home_looking.is_some()) {
                let to = Waypoint {
                    x: centre.x,
                    z: centre.z,
                    y: None,
                };
                match finder.way(world.frame(), me, to) {
                    Found::Looking => {
                        // It stands while the way is looked for, a while;
                        // then it walks straight until the way is found.
                        let since = *self.home_looking.get_or_insert(now);
                        if now.saturating_sub(since) < WAY_PATIENCE {
                            return None;
                        }
                    }
                    found => {
                        self.home_looking = None;
                        self.home_way_at = Some(now);
                        self.home_trip = found.into_way().map(Trip::found);
                    }
                }
            }
            if let Some(trip) = &mut self.home_trip {
                match trip.step(world, me, now) {
                    Leg::Walk(action) => return Some(action),
                    Leg::Wait => return None,
                    // Stopped on the way: another is looked for when it is
                    // due, and until then the straight walk is asked.
                    Leg::Done | Leg::Stuck => self.home_trip = None,
                }
            }
        }
        let shown = world
            .destination()
            .is_some_and(|d| flat_distance(d, centre) <= crate::route::SENT_OFF);
        let due = self
            .home_asked_at
            .is_none_or(|at| !shown && now.saturating_sub(at) >= HOME_RETRY);
        if !due {
            return None;
        }
        self.home_asked_at = Some(now);
        Some(Action::MoveTo(Position {
            x: centre.x,
            y: me.y,
            z: centre.z,
        }))
    }

    /// Takes in what was heard about the skills since the last decision.
    fn settle_skills(&mut self, now: Duration) {
        let imbues = self.imbues.iter_mut().map(|imbue| &mut imbue.slot);
        for slot in self.skills.iter_mut().chain(imbues) {
            slot.settle(now);
        }
    }

    /// The imbue to cast now for a monster of this rank, when none runs.
    fn imbue(&mut self, world: &World, rank: Option<u8>, now: Duration) -> Option<Action> {
        if world.buffs().any(|b| self.imbue_ids.contains(&b.skill)) {
            return None;
        }
        let imbue = self.imbues.iter_mut().find(|imbue| {
            (imbue.ranks.is_empty() || rank.is_some_and(|r| imbue.ranks.contains(&r)))
                && imbue.slot.ready(world, now)
        })?;
        imbue.slot.ready_at = now + RETRY;
        self.imbue_asked_at = Some(now);
        Some(Action::CastSkill {
            skill: imbue.slot.id,
        })
    }

    /// The monster being hunted now.
    pub fn target(&self) -> Option<EntityId> {
        self.target
    }

    fn forget_target(&mut self) {
        self.target = None;
        self.target_died = false;
        self.walked_to = None;
        self.walked_at = None;
        self.asked_at = None;
        self.landed = false;
        self.landed_at = None;
        self.target_way = None;
        self.target_looking = None;
        self.target_since = None;
        self.stood = None;
        self.replanned = false;
        self.too_far_heard = false;
        self.too_far_at = None;
    }

    /// Tells the finder the way to the monster nearest after `fought`.
    fn look_ahead(&mut self, world: &World, me: Position, fought: EntityId) {
        let Some(finder) = &self.finder else {
            return;
        };
        let Some(next) = self.nearest(world, me, Some(fought)) else {
            return;
        };
        if self.ahead == Some(next) {
            return;
        }
        if let Some(entity) = world.entity(next) {
            let at = aim(entity);
            finder.ahead(
                world.frame(),
                me,
                Waypoint {
                    x: at.x,
                    z: at.z,
                    y: None,
                },
            );
            self.ahead = Some(next);
        }
    }

    /// Leaves the target alone a while: no way leads to it.
    fn out_of_reach(&mut self, id: EntityId, now: Duration) {
        self.unreachable.insert(id, now);
        self.forget_target();
    }

    /// The walk along the way found to the target, before its last straight
    /// stretch; `None` when that stretch is all that is left, or when the
    /// way is still looked for after [`WAY_PATIENCE`] (the walk is then
    /// straight, as without a finder).
    fn way_to_target(
        &mut self,
        world: &World,
        finder: &Finder,
        me: Position,
        point: Position,
        now: Duration,
    ) -> Option<WayStep> {
        let end = Waypoint {
            x: point.x,
            z: point.z,
            y: None,
        };
        // A way that the monster walked away from is looked for again,
        // once its walk is over.
        if let Some((was, None)) = &self.target_way {
            if (was.x - end.x).hypot(was.z - end.z) > REPLAN {
                self.target_way = None;
            }
        }
        if self.target_way.is_none() {
            match finder.way(world.frame(), me, end) {
                Found::Way(points) => {
                    self.target_looking = None;
                    let trip = (points.len() > 1)
                        .then(|| Trip::found(points[..points.len() - 1].to_vec()));
                    self.target_way = Some((end, trip));
                }
                Found::NoWay => return Some(WayStep::Out),
                Found::Looking => {
                    let since = *self.target_looking.get_or_insert(now);
                    return (now.saturating_sub(since) < WAY_PATIENCE).then_some(WayStep::Stand);
                }
            }
        }
        let leg = match self.target_way.as_mut() {
            Some((_, Some(trip))) => trip.step(world, me, now),
            _ => return None,
        };
        match leg {
            Leg::Walk(action) => Some(WayStep::Go(action)),
            Leg::Wait => Some(WayStep::Stand),
            Leg::Done => {
                if let Some((_, trip)) = self.target_way.as_mut() {
                    *trip = None;
                }
                self.target_since = Some(now);
                None
            }
            Leg::Stuck => Some(WayStep::Out),
        }
    }

    fn in_bounds(&self, position: Position) -> bool {
        if self.polygon.is_some() {
            return crate::polygon::contains(&self.projected, [position.x, position.z]);
        }
        self.area
            .is_none_or(|(centre, radius)| flat_distance(centre, position) <= radius)
    }

    fn wanted(&self, entity: &Entity) -> bool {
        entity.kind == EntityKind::Monster
            && entity.alive
            && (self.game_area.is_none() || self.area.is_some())
            && self.in_bounds(entity.position)
            && (self.names.is_empty() || is_one_of(entity, &self.names))
            && !is_one_of(entity, &self.skip)
            && entity
                .rank
                .is_none_or(|rank| !self.skip_ranks.contains(&rank))
            && !(self.leave_taken && self.taken.contains_key(&entity.id))
            && !self.unreachable.contains_key(&entity.id)
    }

    /// A recent attacker, normally the nearest. When lower-first is
    /// enabled, break ties within a strength by distance.
    fn striker_order(&self, entity: &Entity) -> Option<u16> {
        self.lower_first
            .then(|| strength(entity).unwrap_or(u16::MAX))
    }

    /// A living monster that struck the character of late,
    /// whatever its name and wherever it stands: it came to the character.
    fn nearest_striker(&self, world: &World, from: Position) -> Option<EntityId> {
        self.struck
            .keys()
            .filter_map(|id| world.entity(*id))
            .min_by(|a, b| {
                self.striker_order(a)
                    .cmp(&self.striker_order(b))
                    .then_with(|| {
                        flat_distance(from, a.position).total_cmp(&flat_distance(from, b.position))
                    })
            })
            .map(|e| e.id)
    }

    /// The monster to hunt next from `from`, other than `but`.
    fn nearest(&self, world: &World, from: Position, but: Option<EntityId>) -> Option<EntityId> {
        if self.protection.as_ref().is_some_and(|p| p.name.is_some()) {
            return None;
        }
        let later = |e: &Entity| {
            (
                !self.prefer.is_empty() && !is_one_of(e, &self.prefer),
                !self.prefer_ranks.is_empty()
                    && !e.rank.is_some_and(|r| self.prefer_ranks.contains(&r)),
            )
        };
        world
            .entities()
            .filter(|e| self.wanted(e) && Some(e.id) != but && !self.barred.contains(&e.id))
            .min_by(|a, b| {
                later(a)
                    .cmp(&later(b))
                    .then(flat_distance(from, aim(a)).total_cmp(&flat_distance(from, aim(b))))
            })
            .map(|e| e.id)
    }
}

/// Order classes by the server's monster HP multipliers (combat/rarity.go).
/// Uniques have authored health and are placed last. Unknowns cannot
/// interrupt a fight or be interrupted on the strength of a guess.
fn strength(entity: &Entity) -> Option<u16> {
    let scale = match entity.rank? {
        0 => 1,
        1 => 2,
        6 => 4,
        4 => 20,
        7 => 30,
        5 => 100,
        3 | 8 => return Some(u16::MAX),
        _ => return None,
    };
    Some(if entity.party_monster {
        scale * 10
    } else {
        scale
    })
}

/// Whether a body's name is one of these, without regard to ASCII case.
fn is_one_of(entity: &Entity, names: &[String]) -> bool {
    entity
        .name
        .as_deref()
        .is_some_and(|name| names.iter().any(|want| name.eq_ignore_ascii_case(want)))
}

/// Where to walk for a monster: where it was last said to be going, or
/// where it stands.
fn aim(entity: &Entity) -> Position {
    entity.destination.unwrap_or(entity.position)
}

/// The distance on the ground, heights left out.
fn flat_distance(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(a.z - b.z)
}

impl Behaviour for Hunt {
    fn name(&self) -> &str {
        "hunt"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        10
    }

    fn holds_lane(&self) -> bool {
        self.target.is_some()
    }

    fn on_event(&mut self, world: &World, event: &GameEvent) {
        if let Some(protection) = &mut self.protection {
            protection.update(world, event);
        }
        match event {
            GameEvent::Fighting { monster, with, .. } => {
                let ours = world.me() == Some(*with)
                    || world.party().is_some_and(|party| party.has(*with))
                    || world.pets().any(|pet| pet.id == *with);
                if !ours && !self.taken_now.contains(monster) {
                    self.taken_now.push(*monster);
                }
            }
            GameEvent::AttackLanded { target, .. } if Some(*target) == self.target => {
                self.landed = true;
                self.too_far_heard = false;
                self.too_far_at = None;
            }
            GameEvent::EntityDied { id } | GameEvent::EntityGone { id } => {
                if self.target == Some(*id) && matches!(event, GameEvent::EntityDied { .. }) {
                    self.target_died = true;
                }
                self.interrupted.retain(|other| other != id);
                if matches!(event, GameEvent::EntityDied { .. }) {
                    self.barred.remove(id);
                }
            }
            GameEvent::Struck { by, .. } => {
                if !self.struck_now.contains(by) && !self.barred.contains(by) {
                    self.struck_now.push(*by);
                }
            }
            GameEvent::SkillUsed { skill } => {
                if self.asked_skill == Some(*skill) {
                    self.asked_skill = None;
                }
                if let Some(slot) = self.skills.iter_mut().find(|s| s.id == *skill) {
                    slot.news = Some(SkillNews::Used);
                } else if let Some(imbue) = self.imbues.iter_mut().find(|i| i.slot.id == *skill) {
                    imbue.slot.news = Some(SkillNews::Used);
                    self.imbue_answer = Some(true);
                } else {
                    // A skill that is not this behaviour's, a buff for one:
                    // the server's own swinging may have ended with it, so
                    // the fight is asked for again.
                    self.landed = false;
                    self.landed_at = None;
                }
            }
            GameEvent::AttackRefused { reason, target } if reason.starts_with(BARRED) => {
                if let Some(id) = target.or(self.target) {
                    self.barred.insert(id);
                    self.struck.remove(&id);
                    self.struck_now.retain(|other| *other != id);
                    self.interrupted.retain(|other| *other != id);
                    if self.target == Some(id) {
                        self.forget_target();
                    }
                }
            }
            GameEvent::AttackRefused { reason, target } => {
                if reason == "too far away" && target.is_none_or(|t| Some(t) == self.target) {
                    self.too_far_heard = true;
                }
                let left = reusing_for(reason);
                let wait = left.is_some() || WAIT_REFUSALS.contains(&reason.as_str());
                let drop = DROP_REFUSALS.contains(&reason.as_str());
                if !wait && !drop {
                    return;
                }
                let Some(asked) = self.asked_skill.take() else {
                    return;
                };
                if let Some(slot) = self.skills.iter_mut().find(|s| s.id == asked) {
                    if drop {
                        slot.set_aside = true;
                    } else {
                        slot.news = Some(SkillNews::Wait(left));
                    }
                }
            }
            // Through the client a refused skill is told by its id. Any
            // refusal leaves it alone a while, so that the next skill gets
            // its turn: for as long as the client says it still re-uses, or
            // for COOLING.
            GameEvent::SkillRefused { skill, reason } => {
                if self.asked_skill == Some(*skill) {
                    self.asked_skill = None;
                }
                let imbues = self.imbues.iter_mut().map(|imbue| &mut imbue.slot);
                if self.imbue_ids.contains(skill) {
                    self.imbue_answer = Some(false);
                }
                if let Some(slot) = self
                    .skills
                    .iter_mut()
                    .chain(imbues)
                    .find(|s| s.id == *skill)
                {
                    if DROP_REFUSALS.contains(&reason.as_str()) {
                        slot.set_aside = true;
                    } else {
                        slot.news = Some(SkillNews::Wait(reusing_for(reason)));
                    }
                }
            }
            GameEvent::EnteredWorld { .. } => {
                self.interrupted.clear();
                self.forget_target();
                self.struck_now.clear();
                self.struck.clear();
                self.taken_now.clear();
                self.taken.clear();
                self.unreachable.clear();
                self.barred.clear();
                self.arrived = true;
                // Put somewhere else: a way home found before leads from
                // where the character no longer is.
                self.home_trip = None;
                self.home_way_at = None;
                self.home_looking = None;
                self.home_asked_at = None;
            }
            GameEvent::LeftWorld | GameEvent::Disconnected => {
                self.interrupted.clear();
                self.forget_target();
                self.struck_now.clear();
                self.struck.clear();
                self.taken_now.clear();
                self.taken.clear();
                self.unreachable.clear();
                self.barred.clear();
            }
            _ => {}
        }
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        if self.dungeon.is_some_and(|id| {
            world
                .frame()
                .strip_prefix("dungeon/")
                .and_then(|s| s.parse::<u16>().ok())
                != Some(id)
        }) {
            self.forget_target();
            self.home_trip = None;
            return None;
        }
        if self.orders.as_ref().is_some_and(Orders::awaiting_level) {
            return None;
        }
        if let Some(set) = self.orders.as_ref().and_then(Orders::hunt_area) {
            let polygon = self.orders.as_ref().and_then(Orders::polygon);
            if self.game_area != Some(set) || self.polygon != polygon {
                self.interrupted.clear();
                self.game_area = Some(set);
                self.polygon = polygon;
                self.area = None;
                self.projected.clear();
                self.home_trip = None;
                self.forget_target();
            }
        }
        if let Some((x, y, radius)) = self.game_area {
            let next = place::from_game(world.frame(), x, y)
                .map(|(x, z)| (Position { x, y: 0.0, z }, radius * place::GAME_UNIT));
            if next != self.area {
                self.area = next;
                self.projected.clear();
                if let Some(points) = &self.polygon {
                    self.projected.extend(points.iter().filter_map(|&[x, y]| {
                        place::from_game(world.frame(), x, y).map(|(x, z)| [x, z])
                    }));
                }
            }
        }
        if std::mem::take(&mut self.arrived) {
            self.guard_until = Some(now + ARRIVAL_GUARD);
        }
        let me = world.position()?;
        let finished = self.target_died && (self.landed || self.landed_at.is_some());
        if let Some(id) = self.target {
            if !world.entity(id).is_some_and(|e| e.alive) {
                self.forget_target();
            }
        }
        for id in std::mem::take(&mut self.struck_now) {
            self.struck.insert(id, now);
        }
        self.struck.retain(|id, at| {
            now.saturating_sub(*at) < STRUCK_MEMORY
                && world
                    .entity(*id)
                    .is_some_and(|e| e.kind == EntityKind::Monster && e.alive)
        });
        for id in std::mem::take(&mut self.taken_now) {
            self.taken.insert(id, now);
        }
        self.unreachable
            .retain(|_, at| now.saturating_sub(*at) < UNREACHABLE_MEMORY);
        self.taken.retain(|id, at| {
            now.saturating_sub(*at) < TAKEN_MEMORY && world.entity(*id).is_some_and(|e| e.alive)
        });
        // A target somebody else turns out to be fighting is theirs, unless
        // the character's blows landed on it first or it strikes the
        // character.
        if self.leave_taken
            && self.target.is_some_and(|id| {
                self.taken.contains_key(&id)
                    && !self.struck.contains_key(&id)
                    && !self.landed
                    && self.landed_at.is_none()
            })
        {
            self.forget_target();
        }
        // A monster that strikes the character goes before one the
        // character is only walking to. A fight whose blows land is
        // finished first.
        let fighting_back = self.target.is_some_and(|id| self.struck.contains_key(&id));
        let engaged = self.landed
            || self
                .landed_at
                .is_some_and(|at| now.saturating_sub(at) < ENGAGED);
        // Drop a chase when the monster leaves the polygon. Finish a fight
        // already underway and keep defending against attackers.
        if self.polygon.is_some()
            && !engaged
            && !fighting_back
            && self
                .target
                .and_then(|id| world.entity(id))
                .is_some_and(|e| !self.in_bounds(e.position))
        {
            self.forget_target();
        }
        // Recheck interrupted targets against the current filters. A new
        // attack on us still takes precedence over those filters.
        let mut resumed = false;
        while self.target.is_none() {
            let Some(id) = self.interrupted.pop() else {
                break;
            };
            if world
                .entity(id)
                .is_some_and(|e| self.wanted(e) || self.struck.contains_key(&id))
            {
                self.target = Some(id);
                resumed = true;
            }
        }
        let committed = fighting_back || engaged || resumed;
        let striker = if !committed || self.lower_first {
            self.nearest_striker(world, me)
        } else {
            None
        };
        if let Some(id) = striker {
            let weaker = |current| {
                world
                    .entity(id)
                    .and_then(strength)
                    .zip(world.entity(current).and_then(strength))
                    .is_some_and(|(attacker, target)| attacker < target)
            };
            if !committed || self.target.is_some_and(weaker) {
                if let Some(current) = self.target.filter(|_| committed) {
                    self.interrupted.push(current);
                }
                self.forget_target();
                self.target = Some(id);
                self.home_asked_at = None;
                self.home_trip = None;
                self.home_way_at = None;
                self.home_looking = None;
            }
        }
        if let Some(protection) = &mut self.protection {
            protection.expire(world, now);
        }
        if let Some(protection) = &self.protection {
            // Never abandon our own defense. Keep one eligible attacker
            // until it falls, even if another moves a little closer.
            if self.struck.is_empty() {
                let threat = protection
                    .hits
                    .keys()
                    .filter_map(|(id, _)| world.entity(*id))
                    .filter(|e| self.wanted(e))
                    .min_by(|a, b| {
                        (Some(a.id) != self.target)
                            .cmp(&(Some(b.id) != self.target))
                            .then_with(|| {
                                flat_distance(me, aim(a)).total_cmp(&flat_distance(me, aim(b)))
                            })
                    })
                    .map(|e| e.id);
                if threat != self.target && (threat.is_some() || protection.name.is_some()) {
                    self.forget_target();
                    self.target = threat;
                    if threat.is_some() {
                        self.home_asked_at = None;
                        self.home_trip = None;
                        self.home_way_at = None;
                        self.home_looking = None;
                    }
                }
            }
        }
        if self.target.is_none() {
            // Defending and resuming an interrupted fight always go first.
            // Offer just this turn, with no wait for an item to appear.
            if finished
                && self.orders.as_ref().is_some_and(|orders| {
                    world.entities().any(|e| crate::loot::at_feet(me, e)) && orders.offer_pick(now)
                })
            {
                return None;
            }
            match self.nearest(world, me, None) {
                Some(id) => {
                    self.target = Some(id);
                    self.home_asked_at = None;
                    // A way home is from where it was found: after a fight
                    // it is found again.
                    self.home_trip = None;
                    self.home_way_at = None;
                    self.home_looking = None;
                }
                None => return self.go_home(world, me, now),
            }
        }
        let id = self.target?;
        let point = aim(world.entity(id)?);

        self.settle_skills(now);
        if std::mem::take(&mut self.landed) {
            self.landed_at = Some(now);
        }
        // While blows land the character is where it must be.
        let engaged = self
            .landed_at
            .is_some_and(|at| now.saturating_sub(at) < ENGAGED);
        // And it stands there: the way to the monster likely next is looked
        // for now, to be known when this one falls.
        if engaged {
            self.look_ahead(world, me, id);
        }
        let since = *self.target_since.get_or_insert(now);
        let strikes = self.struck.contains_key(&id);
        // Fought for long with no blow landing and none from it: out of
        // reach, whatever stands between.
        if self.landed_at.is_none() && !strikes && now.saturating_sub(since) >= NO_BLOW_GIVE_UP {
            self.out_of_reach(id, now);
            return None;
        }
        // Through a client the attack is asked at once: the client walks
        // the character into reach, as it does for a player's click, and a
        // walk of the hunt's own first would end short of the monster's body
        // and leave the character standing there.
        let reaches = world.link().is_some_and(LinkKind::walks_into_reach);
        // That walk may end at a wall, and nothing tells of it but the
        // character standing there.
        let guarded = self.guard_until.is_some_and(|until| now < until);
        if !reaches || engaged || strikes || guarded {
            self.stood = None;
        } else {
            match self.stood {
                Some((at, since)) if flat_distance(at, me) <= STOOD => {
                    let stands = now.saturating_sub(since);
                    if stands >= STAND_GIVE_UP {
                        self.out_of_reach(id, now);
                        return None;
                    }
                    if stands >= STAND_REPLAN && !self.replanned {
                        self.replanned = true;
                        self.target_way = None;
                        self.target_looking = None;
                    }
                }
                _ => {
                    self.stood = Some((me, now));
                    self.replanned = false;
                }
            }
        }
        if !engaged && !strikes {
            if let Some(finder) = self.finder.clone() {
                match self.way_to_target(world, &finder, me, point, now) {
                    Some(WayStep::Go(action)) => return Some(action),
                    Some(WayStep::Stand) => return None,
                    Some(WayStep::Out) => {
                        self.out_of_reach(id, now);
                        return None;
                    }
                    None => {}
                }
            }
        }
        if !engaged
            && !reaches
            && self
                .walked_to
                .is_none_or(|to| flat_distance(to, point) > SAME_POINT)
        {
            self.walked_to = Some(point);
            self.walked_at = Some(now);
            // The character keeps its own height: the monster's is not a
            // height to walk to.
            return Some(Action::MoveTo(Position {
                x: point.x,
                y: me.y,
                z: point.z,
            }));
        }
        if self.guard_until.is_some_and(|until| now < until) {
            return None;
        }
        // With the character's speed known the world follows its walk, and
        // nothing is asked from further off than a blow surely reaches
        // while it is still on its way.
        if !engaged && !reaches && world.speed().is_some() {
            if let Some(to) = self.walked_to {
                let on_the_way = flat_distance(me, to) > SAME_POINT;
                let far = flat_distance(me, world.entity(id)?.position) > NEAR;
                if on_the_way && far {
                    // A walk the world does not show was not taken, or was
                    // cut short: it is asked again.
                    let shown = world
                        .destination()
                        .is_some_and(|d| flat_distance(d, to) <= SAME_POINT);
                    let waited = self
                        .walked_at
                        .is_none_or(|at| now.saturating_sub(at) >= WALK_PATIENCE);
                    if !shown && waited {
                        self.walked_to = None;
                    }
                    return None;
                }
            }
        }
        // Found too far while it walks: a monster coming to the character
        // is let come, for TOO_FAR_WAIT at most, rather than asked for
        // every second while the server refuses.
        if std::mem::take(&mut self.too_far_heard) {
            self.too_far_at = Some(now);
        }
        if let Some(at) = self.too_far_at {
            let target = world.entity(id)?;
            let walking = target
                .destination
                .is_some_and(|d| flat_distance(target.position, d) > SAME_POINT);
            if walking
                && flat_distance(me, target.position) > NEAR
                && now.saturating_sub(at) < TOO_FAR_WAIT
            {
                return None;
            }
        }
        // The imbue goes before the blow it is for, and the fight waits for
        // its answer: the server's swinging has ended with it.
        match self.imbue_answer.take() {
            Some(took_effect) => {
                self.imbue_asked_at = None;
                if took_effect {
                    self.asked_at = None;
                    self.swing_again = true;
                }
            }
            None if self
                .imbue_asked_at
                .is_some_and(|at| now.saturating_sub(at) < RETRY) =>
            {
                return None;
            }
            None => self.imbue_asked_at = None,
        }
        let target = world.entity(id)?;
        if engaged || strikes || flat_distance(me, target.position) <= IMBUE_NEAR {
            if let Some(cast) = self.imbue(world, target.rank, now) {
                return Some(cast);
            }
        }
        if self
            .asked_at
            .is_some_and(|at| now.saturating_sub(at) < RETRY)
        {
            return None;
        }
        // The client is walking into reach for what was asked: it is not
        // asked again on the way.
        let walking = world.speed().is_some()
            && world
                .destination()
                .is_some_and(|d| flat_distance(me, d) > SAME_POINT);
        if reaches && !engaged && self.asked_at.is_some() && walking {
            return None;
        }
        let order = world
            .entity(id)?
            .rank
            .and_then(|rank| self.by_rank.get(&rank))
            .unwrap_or(&self.general);
        if let Some(index) = order
            .iter()
            .copied()
            .find(|&i| self.skills[i].ready(world, now))
        {
            // Until the server answers, the skill is not asked again.
            let slot = &mut self.skills[index];
            slot.ready_at = now + RETRY;
            self.swing_again = false;
            self.asked_at = Some(now);
            self.asked_skill = Some(slot.id);
            return Some(Action::UseSkill {
                skill: slot.id,
                target: id,
            });
        }
        if engaged && !std::mem::take(&mut self.swing_again) {
            return None;
        }
        self.asked_at = Some(now);
        Some(Action::Attack(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, z: f32) -> Position {
        Position { x, y: 0.0, z }
    }

    fn world_at(x: f32, z: f32) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: String::new(),
            position: Position { x, y: 7.0, z },
        });
        world
    }

    fn monster(world: &mut World, raw: i64, name: &str, x: f32, z: f32) -> EntityId {
        let id = EntityId::monster(raw);
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Monster,
            position: at(x, z),
        });
        world.apply(&GameEvent::EntityNamed {
            id,
            name: name.to_owned(),
        });
        id
    }

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    #[test]
    fn walks_to_the_nearest_monster_then_attacks_and_asks_again_after_a_wait() {
        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 50.0, 0.0);
        let near = monster(&mut world, 2, "Wolf", 10.0, 5.0);
        let mut hunt = Hunt::any();

        assert_eq!(
            hunt.decide(&world, secs(0.0)),
            Some(Action::MoveTo(Position {
                x: 10.0,
                y: 7.0,
                z: 5.0
            }))
        );
        assert_eq!(hunt.target(), Some(near));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(near)));
        assert_eq!(hunt.decide(&world, secs(0.5)), None);
        assert_eq!(hunt.decide(&world, secs(1.1)), Some(Action::Attack(near)));
    }

    fn ranked(world: &mut World, n: i64, rank: u8, party: bool) -> EntityId {
        let id = monster(world, n, "Wolf", n as f32, 0.0);
        world.apply(&GameEvent::EntityRank {
            id,
            rank,
            party,
            level: 1,
        });
        id
    }

    fn land(hunt: &mut Hunt, world: &World, target: EntityId) {
        hunt.on_event(
            world,
            &GameEvent::AttackLanded {
                target,
                damage: 5,
                critical: false,
            },
        );
    }

    #[test]
    fn only_strictly_lower_attackers_interrupt_and_only_when_enabled() {
        for (rank, party, by_rank, enabled, switch) in [
            (4, false, 0, false, false),
            (4, false, 0, true, true),
            (4, false, 4, true, false),
            (6, false, 4, true, false),
            (0, true, 0, true, true),
            (3, false, 8, true, false),
            (8, false, 5, true, true),
            (4, false, 99, true, false),
            (99, false, 0, true, false),
        ] {
            let mut world = world_at(0.0, 0.0);
            let original = ranked(&mut world, 1, rank, party);
            let attacker = ranked(&mut world, 2, by_rank, false);
            let mut hunt = Hunt::any();
            if enabled {
                hunt = hunt.lower_attackers_first();
            }
            hunt.decide(&world, secs(0.0));
            land(&mut hunt, &world, original);
            hunt.on_event(
                &world,
                &GameEvent::Struck {
                    by: attacker,
                    damage: 1,
                },
            );
            hunt.decide(&world, secs(0.1));
            assert_eq!(
                hunt.target(),
                Some(if switch { attacker } else { original })
            );
        }
    }

    #[test]
    fn nested_interruptions_resume_in_order_even_with_a_closer_monster() {
        let mut world = world_at(0.0, 0.0);
        let giant = ranked(&mut world, 5, 4, false);
        let champion = ranked(&mut world, 4, 1, false);
        let normal = ranked(&mut world, 3, 0, false);
        ranked(&mut world, 1, 0, false);
        let mut hunt = Hunt::any().preferring_ranks([4]).lower_attackers_first();
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(giant));
        land(&mut hunt, &world, giant);
        for (at, by) in [(1.0, champion), (2.0, normal)] {
            hunt.on_event(&world, &GameEvent::Struck { by, damage: 1 });
            hunt.decide(&world, secs(at));
            assert_eq!(hunt.target(), Some(by));
        }
        for (at, id, next) in [(3.0, normal, champion), (4.0, champion, giant)] {
            let death = GameEvent::EntityDied { id };
            world.apply(&death);
            hunt.on_event(&world, &death);
            hunt.decide(&world, secs(at));
            assert_eq!(hunt.target(), Some(next));
        }
    }

    #[test]
    fn interrupted_fight_is_not_resumed_if_somebody_else_took_it() {
        let mut world = world_at(0.0, 0.0);
        let giant = ranked(&mut world, 1, 4, false);
        let normal = ranked(&mut world, 2, 0, false);
        let other = ranked(&mut world, 3, 0, false);
        let mut hunt = Hunt::any().leaving_taken().lower_attackers_first();
        hunt.decide(&world, secs(0.0));
        land(&mut hunt, &world, giant);
        hunt.on_event(
            &world,
            &GameEvent::Struck {
                by: normal,
                damage: 3,
            },
        );
        hunt.decide(&world, secs(1.0));
        assert_eq!(hunt.target(), Some(normal));
        hunt.on_event(&world, &fighting(giant, 50));
        world.apply(&GameEvent::EntityDied { id: normal });
        hunt.decide(&world, secs(2.0));
        assert_eq!(hunt.target(), Some(other));
    }

    #[test]
    fn turns_on_the_monster_that_strikes_it() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 100.0, 0.0);
        let walk = |x: f32, z: f32| Some(Action::MoveTo(Position { x, y: 7.0, z }));
        let mut hunt = Hunt::named("wolf").within(at(100.0, 0.0), 50.0);
        assert_eq!(hunt.decide(&world, secs(0.0)), walk(100.0, 0.0));
        assert_eq!(hunt.target(), Some(wolf));

        // A bear, not the name hunted and outside the area, strikes on the
        // way: it is fought first.
        let bear = monster(&mut world, 2, "Bear", 0.0, 4.0);
        let blow = GameEvent::Struck {
            by: bear,
            damage: 9,
        };
        hunt.on_event(&world, &blow);
        assert_eq!(hunt.decide(&world, secs(1.0)), walk(0.0, 4.0));
        assert_eq!(hunt.target(), Some(bear));
        assert_eq!(hunt.decide(&world, secs(1.1)), Some(Action::Attack(bear)));

        // Dead, it is forgotten, and the hunt goes on.
        world.apply(&GameEvent::EntityDied { id: bear });
        assert_eq!(hunt.decide(&world, secs(3.0)), walk(100.0, 0.0));
        assert_eq!(hunt.target(), Some(wolf));

        // A blow from a monster that then keeps still is forgotten after
        // a while: the character does not walk after it for good.
        let lynx = monster(&mut world, 3, "Lynx", 0.0, 30.0);
        hunt.on_event(
            &world,
            &GameEvent::Struck {
                by: lynx,
                damage: 0,
            },
        );
        hunt.decide(&world, secs(4.0));
        assert_eq!(hunt.target(), Some(lynx));
        world.apply(&GameEvent::EntityGone { id: lynx });
        hunt.decide(&world, secs(5.0));
        assert_eq!(hunt.target(), Some(wolf));
    }

    fn fighting(monster: EntityId, with: i64) -> GameEvent {
        GameEvent::Fighting {
            monster,
            with: EntityId::object(with),
            struck: false,
        }
    }

    fn with_party() -> World {
        use crate::world::{Party, PartyMember};
        let mut world = world_at(0.0, 0.0);
        let me = EntityId::object(7);
        world.apply(&GameEvent::SelfId(me));
        let member = |n, name: &str| PartyMember {
            id: EntityId::object(n),
            name: name.into(),
            level: Some(5),
            health_tenths: Some(10),
            mana_tenths: Some(10),
            guild: None,
        };
        world.apply(&GameEvent::PartyJoined(Party {
            id: 1,
            leader: me,
            flags: Default::default(),
            members: vec![member(7, "Me"), member(8, "Trail"), member(9, "Flask")],
        }));
        world
    }

    fn hits(monster: EntityId, victim: i64) -> GameEvent {
        GameEvent::Fighting {
            monster,
            with: EntityId::object(victim),
            struck: true,
        }
    }

    #[test]
    fn party_protection_interrupts_a_fight_only_for_an_incoming_party_hit() {
        let mut world = with_party();
        let near = ranked(&mut world, 1, 0, false);
        let far = ranked(&mut world, 5, 0, false);
        let mut hunt = Hunt::any().protecting_party(None);
        hunt.decide(&world, secs(0.0));
        land(&mut hunt, &world, near);
        for event in [fighting(far, 8), hits(far, 12), hits(far, 7)] {
            hunt.on_event(&world, &event);
            hunt.decide(&world, secs(0.1));
            assert_eq!(hunt.target(), Some(near));
        }
        hunt.on_event(&world, &hits(far, 8));
        hunt.decide(&world, secs(0.2));
        assert_eq!(hunt.target(), Some(far));
        hunt.on_event(&world, &hits(near, 9));
        hunt.decide(&world, secs(0.3));
        assert_eq!(hunt.target(), Some(far));
        world.apply(&GameEvent::EntityDied { id: far });
        hunt.decide(&world, secs(0.4));
        assert_eq!(hunt.target(), Some(near));
    }

    #[test]
    fn named_guard_waits_for_the_right_member_and_keeps_self_defense() {
        let mut world = with_party();
        let near = ranked(&mut world, 1, 0, false);
        let far = ranked(&mut world, 5, 0, false);
        let mut hunt = Hunt::any().protecting_party(Some(" tRAIL "));
        hunt.on_event(&world, &hits(near, 9));
        assert_eq!(hunt.decide(&world, secs(0.0)), None);
        hunt.on_event(&world, &hits(far, 8));
        hunt.decide(&world, secs(1.0));
        assert_eq!(hunt.target(), Some(far));
        let left = GameEvent::PartyMemberLeft {
            id: EntityId::object(8),
            reason: crate::link::PartyLeave::Left,
        };
        world.apply(&left);
        hunt.on_event(&world, &left);
        assert_eq!(hunt.decide(&world, secs(2.0)), None);
        assert_eq!(hunt.target(), None);
        hunt.on_event(
            &world,
            &GameEvent::Struck {
                by: near,
                damage: 1,
            },
        );
        hunt.decide(&world, secs(3.0));
        assert_eq!(hunt.target(), Some(near));
    }

    #[test]
    fn guard_respects_bounds_exclusions_and_expiry() {
        let mut world = with_party();
        let giant = ranked(&mut world, 1, 4, false);
        let near = ranked(&mut world, 2, 0, false);
        let far = ranked(&mut world, 5, 0, false);
        let mut hunt = Hunt::any()
            .within(at(0.0, 0.0), 3.0)
            .skipping_ranks([4])
            .protecting_party(Some("Trail"));
        for id in [giant, far] {
            hunt.on_event(&world, &hits(id, 8));
        }
        assert_eq!(hunt.decide(&world, secs(0.0)), None);
        hunt.on_event(&world, &hits(near, 8));
        hunt.decide(&world, secs(1.0));
        assert_eq!(hunt.target(), Some(near));
        hunt.decide(&world, secs(1.0) + STRUCK_MEMORY);
        assert_eq!(hunt.target(), None);
    }

    #[test]
    fn leaves_a_monster_somebody_else_is_fighting() {
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::SelfId(EntityId::object(7)));
        let far = monster(&mut world, 1, "Wolf", 40.0, 0.0);
        let near = monster(&mut world, 2, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any().leaving_taken();
        hunt.on_event(&world, &fighting(near, 50));
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(far), "the near wolf is another's");

        // The switch off: the nearest, whoever fights it.
        let mut rude = Hunt::any();
        rude.on_event(&world, &fighting(near, 50));
        rude.decide(&world, secs(0.0));
        assert_eq!(rude.target(), Some(near));

        // Past the memory with no new sign, it is anybody's again.
        let mut hunt = Hunt::any().leaving_taken();
        hunt.on_event(&world, &fighting(near, 50));
        hunt.decide(&world, secs(0.0));
        hunt.forget_target();
        hunt.decide(&world, secs(0.0) + TAKEN_MEMORY);
        assert_eq!(hunt.target(), Some(near));
    }

    #[test]
    fn its_own_party_and_pets_and_itself_are_not_somebody_else() {
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::SelfId(EntityId::object(7)));
        world.apply(&GameEvent::PartyJoined(crate::world::Party {
            id: 1,
            leader: EntityId::object(7),
            flags: crate::world::PartyFlags::default(),
            members: vec![crate::world::PartyMember {
                id: EntityId::object(8),
                name: "Pal".to_owned(),
                level: None,
                health_tenths: None,
                mana_tenths: None,
                guild: None,
            }],
        }));
        world.apply(&GameEvent::PetOut(crate::world::Pet {
            id: EntityId::object(9),
            kind: crate::world::PetKind::Fighter,
            name: None,
            health: 100,
            max_health: None,
            hunger: None,
            level: None,
            item_slot: None,
        }));
        monster(&mut world, 1, "Wolf", 40.0, 0.0);
        let near = monster(&mut world, 2, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any().leaving_taken();
        for with in [7, 8, 9] {
            hunt.on_event(&world, &fighting(near, with));
        }
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(near));
    }

    #[test]
    fn gives_up_a_target_another_takes_first_but_not_one_it_struck_first() {
        let mut world = world_at(0.0, 0.0);
        let far = monster(&mut world, 1, "Wolf", 40.0, 0.0);
        let near = monster(&mut world, 2, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any().leaving_taken();
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(near));
        // On the way, another player's skill lands on it: it is theirs.
        hunt.on_event(&world, &fighting(near, 50));
        hunt.decide(&world, secs(0.5));
        assert_eq!(hunt.target(), Some(far));

        // The character's blow landed first: the fight is finished.
        let mut world = world_at(0.0, 0.0);
        let near = monster(&mut world, 2, "Wolf", 3.0, 0.0);
        monster(&mut world, 1, "Wolf", 40.0, 0.0);
        let mut hunt = Hunt::any().leaving_taken();
        hunt.decide(&world, secs(0.0));
        hunt.on_event(
            &world,
            &GameEvent::AttackLanded {
                target: near,
                damage: 5,
                critical: false,
            },
        );
        hunt.decide(&world, secs(0.5));
        hunt.on_event(&world, &fighting(near, 50));
        hunt.decide(&world, secs(1.0));
        assert_eq!(hunt.target(), Some(near));
    }

    #[test]
    fn fights_a_monster_of_anothers_that_strikes_it() {
        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 40.0, 0.0);
        let near = monster(&mut world, 2, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any().leaving_taken();
        hunt.on_event(&world, &fighting(near, 50));
        hunt.on_event(
            &world,
            &GameEvent::Struck {
                by: near,
                damage: 4,
            },
        );
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(near));
    }

    #[test]
    fn reads_the_clients_reuse_time() {
        assert_eq!(
            reusing_for("the skill is re-using for 2500 ms"),
            Some(Duration::from_millis(2500))
        );
        assert_eq!(reusing_for("skill on cooldown"), None);
        assert_eq!(reusing_for("the skill is re-using for soon ms"), None);
    }

    #[test]
    fn rank_lists_share_cooldowns_and_unconfigured_ranks_use_general() {
        let mut world = world_at(0.0, 0.0);
        world.set_link(LinkKind::Embedded);
        let target = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        knowing(&mut world, &[3, 4, 5]);
        let mut hunt = Hunt::any()
            .with_skill(3, Some(secs(5.0)))
            .with_skill(4, None)
            .with_ranked_skill(5, None, &[3, 8])
            .with_ranked_skill(3, Some(secs(5.0)), &[3, 8]);
        let used = |skill| Some(Action::UseSkill { skill, target });
        assert_eq!(hunt.decide(&world, secs(0.0)), used(3));
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 3 });
        let rank = |rank| GameEvent::EntityRank {
            id: target,
            rank,
            party: false,
            level: 1,
        };
        world.apply(&rank(8));
        assert_eq!(hunt.decide(&world, secs(1.1)), used(5));
        hunt.on_event(
            &world,
            &GameEvent::SkillRefused {
                skill: 5,
                reason: "the skill is re-using for 4000 ms".to_owned(),
            },
        );
        world.apply(&rank(3));
        assert_eq!(hunt.decide(&world, secs(2.2)), Some(Action::Attack(target)));
        world.apply(&rank(4));
        assert_eq!(hunt.decide(&world, secs(3.3)), used(4));
    }

    #[test]
    fn turns_to_the_next_skill_while_the_first_re_uses_through_the_client() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        knowing(&mut world, &[3, 4]);
        // No reuse times known: the client's refusals tell them.
        let mut hunt = Hunt::any().with_skill(3, None).with_skill(4, None);
        hunt.decide(&world, secs(0.0));
        let use_of = |skill| {
            Some(Action::UseSkill {
                skill,
                target: wolf,
            })
        };
        assert_eq!(hunt.decide(&world, secs(0.1)), use_of(3));
        hunt.on_event(
            &world,
            &GameEvent::SkillRefused {
                skill: 3,
                reason: "the skill is re-using for 4000 ms".to_owned(),
            },
        );
        // The next is used, not the first again.
        assert_eq!(hunt.decide(&world, secs(1.2)), use_of(4));
        hunt.on_event(
            &world,
            &GameEvent::SkillRefused {
                skill: 4,
                reason: "the skill is re-using for 9000 ms".to_owned(),
            },
        );
        // The first is left alone until 4 s after its refusal was taken in,
        // and then used again.
        let mut asked = Vec::new();
        for tenth in 23..62 {
            if let Some(Action::UseSkill { skill, .. }) =
                hunt.decide(&world, secs(tenth as f32 / 10.0))
            {
                asked.push((tenth, skill));
            }
        }
        assert!(!asked.is_empty(), "{asked:?}");
        assert!(asked.iter().all(|(t, s)| *s == 3 && *t >= 52), "{asked:?}");
    }

    fn started(world: &mut World, skill: i64, token: u32) {
        world.apply(&GameEvent::BuffStarted {
            owner: world.me().unwrap(),
            skill,
            token,
            remaining: Some(Duration::from_secs(15)),
        });
    }

    fn ended(world: &mut World, token: u32) {
        world.apply(&GameEvent::BuffEnded {
            owner: world.me().unwrap(),
            tokens: vec![token],
        });
    }

    #[test]
    fn an_imbue_goes_before_the_blow_and_again_when_it_ends() {
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::SelfId(EntityId::object(42)));
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        knowing(&mut world, &[3, 7, 8]);
        let reuse = Some(Duration::from_secs(15));
        let mut hunt = Hunt::any()
            .with_skill(3, Some(Duration::from_secs(4)))
            // 9 is not known; 7 before 8.
            .with_imbue(9, reuse, None, &[])
            .with_imbue(7, reuse, None, &[])
            .with_imbue(8, reuse, None, &[]);
        let blow = Some(Action::UseSkill {
            skill: 3,
            target: wolf,
        });
        let cast = |skill| Some(Action::CastSkill { skill });
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), cast(7));
        // The blow waits for the answer, and then for nothing.
        assert_eq!(hunt.decide(&world, secs(0.2)), None);
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 7 });
        started(&mut world, 7, 1);
        assert_eq!(hunt.decide(&world, secs(0.3)), blow);
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 3 });
        land(&mut hunt, &world, wolf);
        // It runs: neither it nor the other is cast.
        for tenth in 4..150 {
            if tenth % 20 == 0 {
                land(&mut hunt, &world, wolf);
            }
            let asked = hunt.decide(&world, secs(tenth as f32 / 10.0));
            assert!(asked.is_none() || asked == blow, "{tenth}: {asked:?}");
            if asked.is_some() {
                hunt.on_event(&world, &GameEvent::SkillUsed { skill: 3 });
            }
        }
        // It ended a little before its re-use is over: the other steps in,
        // in the middle of the fight, and the fight is asked for again.
        ended(&mut world, 1);
        assert_eq!(hunt.decide(&world, secs(15.0)), cast(8));
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 8 });
        started(&mut world, 8, 2);
        assert!(matches!(
            hunt.decide(&world, secs(15.1)),
            Some(Action::UseSkill { .. } | Action::Attack(_))
        ));
    }

    #[test]
    fn an_imbue_is_not_cast_for_a_far_monster_or_while_another_runs() {
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::SelfId(EntityId::object(42)));
        world.set_link(LinkKind::Embedded);
        let wolf = monster(&mut world, 1, "Wolf", 400.0, 0.0);
        knowing(&mut world, &[7]);
        // The player cast 70, an imbue this behaviour was not given.
        started(&mut world, 70, 1);
        let mut hunt = Hunt::any()
            .with_imbue(7, None, None, &[])
            .knowing_imbues([7, 70]);
        // Far: the attack, which the client walks to.
        assert_eq!(hunt.decide(&world, secs(0.0)), Some(Action::Attack(wolf)));
        land(&mut hunt, &world, wolf);
        assert_eq!(hunt.decide(&world, secs(1.5)), None);
        ended(&mut world, 1);
        // Blows land from afar, as with a bow.
        assert_eq!(
            hunt.decide(&world, secs(1.6)),
            Some(Action::CastSkill { skill: 7 })
        );
        // Refused: the fight goes on, and it is left alone a while.
        hunt.on_event(
            &world,
            &GameEvent::SkillRefused {
                skill: 7,
                reason: "not enough mana".to_owned(),
            },
        );
        assert_eq!(hunt.decide(&world, secs(1.7)), None);
        land(&mut hunt, &world, wolf);
        assert_eq!(hunt.decide(&world, secs(3.0)), None);
        assert_eq!(
            hunt.decide(&world, secs(3.8)),
            Some(Action::CastSkill { skill: 7 })
        );
    }

    #[test]
    fn an_imbue_without_an_answer_does_not_stop_the_fight() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        knowing(&mut world, &[7]);
        let reuse = Some(Duration::from_secs(15));
        let mut hunt = Hunt::any().with_imbue(7, reuse, None, &[]);
        hunt.decide(&world, secs(0.0));
        assert_eq!(
            hunt.decide(&world, secs(0.1)),
            Some(Action::CastSkill { skill: 7 })
        );
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 7 });
        // Taken, though no buff of it is told: not cast again until its
        // re-use is over, and the monster is attacked.
        assert_eq!(hunt.decide(&world, secs(0.2)), Some(Action::Attack(wolf)));
        for tenth in 13..150 {
            let asked = hunt.decide(&world, secs(tenth as f32 / 10.0));
            assert!(!matches!(asked, Some(Action::CastSkill { .. })), "{tenth}");
        }
    }

    #[test]
    fn an_imbue_for_a_rank_is_cast_for_that_rank() {
        let mut world = world_at(0.0, 0.0);
        ranked(&mut world, 1, 4, false);
        knowing(&mut world, &[7, 8]);
        let mut hunt = Hunt::any()
            .with_imbue(7, None, None, &[3])
            .with_imbue(8, None, None, &[4]);
        let asked: Vec<_> = (0..5)
            .filter_map(|i| hunt.decide(&world, secs(i as f32 / 10.0)))
            .filter(|a| matches!(a, Action::CastSkill { .. }))
            .collect();
        assert_eq!(asked, [Action::CastSkill { skill: 8 }]);
    }

    #[test]
    fn sets_aside_a_skill_the_client_cannot_cast_at_a_monster() {
        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 3.0, 0.0);
        knowing(&mut world, &[3, 4]);
        let mut hunt = Hunt::any().with_skill(3, None).with_skill(4, None);
        hunt.decide(&world, secs(0.0));
        hunt.decide(&world, secs(0.1));
        hunt.on_event(
            &world,
            &GameEvent::SkillRefused {
                skill: 3,
                reason: "this skill is not cast at a monster".to_owned(),
            },
        );
        let mut asked = Vec::new();
        for tenth in 12..100 {
            if let Some(Action::UseSkill { skill, .. }) =
                hunt.decide(&world, secs(tenth as f32 / 10.0))
            {
                asked.push(skill);
            }
        }
        assert!(
            !asked.is_empty() && asked.iter().all(|s| *s == 4),
            "{asked:?}"
        );
    }
    #[test]
    fn finishes_the_fight_it_is_in_before_it_turns() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        let bear = monster(&mut world, 2, "Bear", 0.0, 4.0);
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(wolf)));
        let landed = GameEvent::AttackLanded {
            target: wolf,
            damage: 5,
            critical: false,
        };
        hunt.on_event(&world, &landed);
        hunt.on_event(
            &world,
            &GameEvent::Struck {
                by: bear,
                damage: 9,
            },
        );
        assert_eq!(hunt.decide(&world, secs(1.0)), None);
        assert_eq!(hunt.target(), Some(wolf));
        // The wolf dead, the bear that struck goes before a nearer monster
        // that did not.
        monster(&mut world, 3, "Wolf", 0.0, 1.0);
        world.apply(&GameEvent::EntityDied { id: wolf });
        hunt.decide(&world, secs(2.0));
        assert_eq!(hunt.target(), Some(bear));
        // Past the memory with no new blow, the nearest is as good.
        world.apply(&GameEvent::EntityDied { id: bear });
        hunt.decide(&world, secs(3.0));
        assert_eq!(hunt.target(), Some(EntityId::monster(3)));
    }

    #[test]
    fn with_its_speed_known_it_asks_only_once_it_is_near() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 100.0, 0.0);
        world.apply(&GameEvent::Speed(10.0));
        world.advance(secs(0.0));
        let mut hunt = Hunt::any();
        let walk = hunt.decide(&world, secs(0.0));
        let Some(Action::MoveTo(to)) = walk else {
            panic!("no walk: {walk:?}");
        };
        // The game takes the walk, and the world follows it.
        world.apply(&GameEvent::SelfMoving {
            from: world.position().unwrap(),
            to,
        });
        for tenth in 1..94 {
            let now = secs(tenth as f32 / 10.0);
            world.advance(now);
            assert_eq!(hunt.decide(&world, now), None, "asked at {now:?}");
        }
        // 94 units walked: 6 from the monster.
        world.advance(secs(9.45));
        assert_eq!(hunt.decide(&world, secs(9.45)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn a_walk_the_world_does_not_show_is_asked_again() {
        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 100.0, 0.0);
        world.apply(&GameEvent::Speed(10.0));
        let mut hunt = Hunt::any();
        assert!(matches!(
            hunt.decide(&world, secs(0.0)),
            Some(Action::MoveTo(_))
        ));
        // The game says nothing about the walk.
        assert_eq!(hunt.decide(&world, secs(1.0)), None);
        assert_eq!(hunt.decide(&world, secs(2.1)), None);
        assert!(matches!(
            hunt.decide(&world, secs(2.2)),
            Some(Action::MoveTo(_))
        ));
    }

    #[test]
    fn asks_nothing_of_the_fight_for_a_while_after_an_arrival() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        let mut hunt = Hunt::any();
        hunt.on_event(
            &world,
            &GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: String::new(),
                position: at(0.0, 0.0),
            },
        );
        // The walk is asked at once; the attack waits.
        assert!(matches!(
            hunt.decide(&world, secs(10.0)),
            Some(Action::MoveTo(_))
        ));
        assert_eq!(hunt.decide(&world, secs(10.1)), None);
        assert_eq!(hunt.decide(&world, secs(15.9)), None);
        assert_eq!(hunt.decide(&world, secs(16.0)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn a_skill_that_is_not_its_own_makes_it_ask_for_the_fight_again() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(wolf)));
        hunt.on_event(
            &world,
            &GameEvent::AttackLanded {
                target: wolf,
                damage: 5,
                critical: false,
            },
        );
        assert_eq!(hunt.decide(&world, secs(1.5)), None);
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 77 });
        assert_eq!(hunt.decide(&world, secs(1.6)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn keeps_to_its_area_and_walks_home_when_it_is_empty() {
        let mut world = world_at(0.0, 0.0);
        let outside = monster(&mut world, 1, "Wolf", 30.0, 0.0);
        let inside = monster(&mut world, 2, "Wolf", 190.0, 0.0);
        let centre = at(200.0, 0.0);
        let mut hunt = Hunt::any().within(centre, 50.0);
        // The nearer one is outside the area.
        assert!(matches!(
            hunt.decide(&world, secs(0.0)),
            Some(Action::MoveTo(to)) if to.x == 190.0
        ));
        assert_eq!(hunt.target(), Some(inside));
        world.apply(&GameEvent::EntityGone { id: inside });
        // Nothing inside: home, asked once while the world shows the walk.
        let home = Some(Action::MoveTo(Position {
            x: 200.0,
            y: 7.0,
            z: 0.0,
        }));
        assert_eq!(hunt.decide(&world, secs(1.0)), home);
        assert_eq!(hunt.target(), None);
        assert_eq!(hunt.decide(&world, secs(2.0)), None);
        // The world never showed it: asked again after a while.
        assert_eq!(hunt.decide(&world, secs(6.1)), home);
        world.apply(&GameEvent::SelfMoving {
            from: at(0.0, 0.0),
            to: centre,
        });
        assert_eq!(hunt.decide(&world, secs(30.0)), None);
        // At home it stays.
        world.apply(&GameEvent::SelfMoved { position: centre });
        assert_eq!(hunt.decide(&world, secs(40.0)), None);
        let _ = outside;
    }

    #[test]
    fn leaves_the_names_and_ranks_it_is_told_to_and_prefers_others() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let giant = monster(&mut world, 2, "Wolf", 5.0, 0.0);
        world.apply(&GameEvent::EntityRank {
            id: giant,
            rank: 4,
            party: false,
            level: 20,
        });
        let bear = monster(&mut world, 3, "Bear", 20.0, 0.0);
        let boar = monster(&mut world, 4, "Boar", 3.0, 0.0);
        assert_eq!(world.entity(giant).unwrap().level, Some(20));
        let first = |hunt: &mut Hunt| {
            hunt.decide(&world, secs(0.0));
            hunt.target()
        };
        // Without rules: the nearest.
        assert_eq!(first(&mut Hunt::any()), Some(boar));
        assert_eq!(first(&mut Hunt::any().preferring_ranks([4])), Some(giant));
        assert_eq!(
            first(&mut Hunt::any().preferring_ranks([4]).preferring(["Bear"])),
            Some(bear)
        );
        assert_eq!(
            first(&mut Hunt::any().preferring_ranks([4]).skipping_ranks([4])),
            Some(boar)
        );
        // Boars skipped and giants left: the nearer wolf is a giant.
        let mut hunt = Hunt::any().skipping(["boar"]).skipping_ranks([4]);
        assert_eq!(first(&mut hunt), Some(wolf));
        // Two names, bears first though farther.
        let mut hunt = Hunt::named_any(["Wolf", "Bear"]).preferring(["BEAR"]);
        assert_eq!(first(&mut hunt), Some(bear));
        // A preferred name with none in view: the nearest of the rest.
        let mut hunt = Hunt::any().preferring(["Lion"]);
        assert_eq!(first(&mut hunt), Some(boar));
    }

    #[test]
    fn through_a_client_it_asks_the_attack_at_once() {
        let mut world = world_at(0.0, 0.0);
        world.set_link(LinkKind::Embedded);
        world.apply(&GameEvent::Speed(10.0));
        world.advance(secs(0.0));
        let wolf = monster(&mut world, 1, "Wolf", 40.0, 0.0);
        let mut hunt = Hunt::any();
        // No walk first: the client walks into reach itself.
        assert_eq!(hunt.decide(&world, secs(0.0)), Some(Action::Attack(wolf)));
        // It does: on the way the attack is not asked again.
        world.apply(&GameEvent::SelfMoving {
            from: world.position().unwrap(),
            to: Position {
                x: 33.0,
                y: 7.0,
                z: 0.0,
            },
        });
        for tenth in 1..32 {
            let now = secs(tenth as f32 / 10.0);
            world.advance(now);
            assert_eq!(hunt.decide(&world, now), None, "asked at {now:?}");
        }
        // There, and no blow heard of: asked again.
        world.advance(secs(3.4));
        assert_eq!(hunt.decide(&world, secs(3.4)), Some(Action::Attack(wolf)));
        // A clientless link walks first, as before (the NEGATIVE).
        let mut world = world_at(0.0, 0.0);
        world.set_link(LinkKind::Clientless);
        monster(&mut world, 1, "Wolf", 40.0, 0.0);
        assert!(matches!(
            Hunt::any().decide(&world, secs(0.0)),
            Some(Action::MoveTo(_))
        ));
    }

    #[test]
    fn no_chase_before_the_initial_level_selects_an_area() {
        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 6.0, 0.0);
        let orders = Orders::new();
        let area = crate::NamedArea {
            name: "Camp".into(),
            x: 0.,
            y: 0.,
            radius: 1.,
            pick_radius: None,
            polygon: None,
            levels: Some((5, 9)),
        };
        let mut areas = crate::Areas::new(vec![area], orders.clone());
        let mut hunt = Hunt::any().following(orders.clone());
        areas.decide(&world, secs(0.0));
        assert!(hunt.decide(&world, secs(0.0)).is_none());
        assert!(hunt.target().is_none());
        world.apply(&GameEvent::Level(1));
        areas.decide(&world, secs(1.0));
        assert_eq!(
            hunt.decide(&world, secs(1.0)),
            Some(Action::MoveTo(Position {
                x: 6.,
                y: 7.,
                z: 0.
            })),
            "a level without a matching area still uses the default hunt"
        );
    }

    #[test]
    fn an_area_polygon_replaces_the_radius_and_drops_a_chase_at_the_edge() {
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".into(),
            frame: "97/168".into(),
            position: at(0.0, 0.0),
        });
        let (x, y) = place::to_game(world.frame(), 0.0, 0.0).unwrap();
        let orders = Orders::new();
        let mut travel = crate::Travel::new(orders.clone());
        let mut hunt = Hunt::any().following(orders.clone());
        let near = monster(&mut world, 1, "Wolf", 4.0, 0.0);
        let far = monster(&mut world, 2, "Wolf", 30.0, 0.0);
        let boundary = Some(
            [
                [x + 2., y - 1.],
                [x + 3., y - 1.],
                [x + 3., y + 1.],
                [x + 2., y + 1.],
            ]
            .into(),
        );
        orders.go_to_area(Goal::Place { x, y }, 1.0, None, boundary.clone());
        travel.decide(&world, secs(0.0));
        hunt.decide(&world, secs(0.0));
        assert_eq!(
            hunt.target(),
            Some(far),
            "edge is included even beyond the radius"
        );
        world.apply(&GameEvent::EntityMoved {
            id: far,
            position: at(31.0, 0.0),
        });
        hunt.decide(&world, secs(0.5));
        assert_eq!(hunt.target(), None);
        orders.set_hunt_area(x, y, 1.0);
        hunt.decide(&world, secs(1.0));
        assert_eq!(hunt.target(), Some(near));
        orders.go_to_area(Goal::Place { x, y }, 1.0, None, boundary);
        travel.decide(&world, secs(2.0));
        hunt.decide(&world, secs(2.0));
        assert_eq!(
            hunt.target(),
            None,
            "same centre and radius but different shape"
        );
        hunt.on_event(
            &world,
            &GameEvent::Struck {
                by: near,
                damage: 1,
            },
        );
        hunt.decide(&world, secs(3.0));
        assert_eq!(hunt.target(), Some(near), "self-defence still works");
    }

    #[test]
    fn keeps_to_an_area_given_as_the_minimap_shows_it() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: "97/168".to_owned(),
            position: at(0.0, -1200.0),
        });
        // X 6432, Y 1184 is (0, -1280) in this frame, and a radius of 5 is
        // 50 of the map's units.
        let outside = monster(&mut world, 1, "Wolf", 0.0, -1210.0);
        let inside = monster(&mut world, 2, "Wolf", 0.0, -1300.0);
        let mut hunt = Hunt::any().within_game(6432.0, 1184.0, 5.0);
        assert!(matches!(
            hunt.decide(&world, secs(0.0)),
            Some(Action::MoveTo(to)) if to.z == -1300.0
        ));
        assert_eq!(hunt.target(), Some(inside));
        // In a zone without such coordinates nothing is inside the area,
        // and there is no walk back to it.
        let mut dungeon = world_at(0.0, 0.0);
        monster(&mut dungeon, 3, "Wolf", 5.0, 0.0);
        let mut hunt = Hunt::any().within_game(6432.0, 1184.0, 5.0);
        assert_eq!(hunt.decide(&dungeon, secs(0.0)), None);
        assert_eq!(hunt.target(), None);
        let _ = outside;
    }

    #[test]
    fn keeps_to_the_area_the_desk_was_given_and_gives_it_a_far_trip_back() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: "97/168".to_owned(),
            position: at(0.0, -1200.0),
        });
        let orders = Orders::new();
        let near = monster(&mut world, 1, "Wolf", 0.0, -1210.0);
        let far = monster(&mut world, 2, "Wolf", 0.0, -1300.0);
        // Its own area is around the near one.
        let mut hunt = Hunt::any()
            .within_game(6432.0, 1176.0, 5.0)
            .following(orders.clone());
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(near));
        // The desk's area, X 6432, Y 1184 = (0, -1280), takes its place.
        orders.set_hunt_area(6432.0, 1184.0, 5.0);
        hunt.decide(&world, secs(1.0));
        assert_eq!(hunt.target(), Some(far));
        // Far from the area, the trip back is the desk's: X 6432, Y 2000
        // is 8,000 units north.
        let mut away = Hunt::any().following(orders.clone());
        orders.set_hunt_area(6432.0, 2000.0, 5.0);
        let mut empty = World::new();
        empty.apply(&GameEvent::Connected);
        empty.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: "97/168".to_owned(),
            position: at(0.0, -1200.0),
        });
        assert_eq!(away.decide(&empty, secs(0.0)), None);
        assert_eq!(orders.journey(), Journey::Going);
        assert_eq!(
            orders.goal(),
            Some(Goal::Place {
                x: 6432.0,
                y: 2000.0
            })
        );
    }

    /// A finder still looking the first times it is asked.
    struct Slow(u32, Vec<Waypoint>);

    impl crate::route::WayFinder for Slow {
        fn way(&mut self, _frame: &str, _from: Position, _to: Waypoint) -> Found {
            if self.0 > 0 {
                self.0 -= 1;
                Found::Looking
            } else {
                Found::Way(self.1.clone())
            }
        }
    }

    #[test]
    fn stands_while_its_way_home_is_looked_for() {
        let centre = at(0.0, 0.0);
        let way = vec![
            Waypoint {
                x: 300.0,
                z: 80.0,
                y: None,
            },
            Waypoint {
                x: 0.0,
                z: 0.0,
                y: None,
            },
        ];
        let walk = |x: f32, z: f32| Some(Action::MoveTo(Position { x, y: 7.0, z }));
        // Found after two asks: the way's first point.
        let world = world_at(400.0, 0.0);
        let mut hunt = Hunt::any()
            .within(centre, 50.0)
            .finding(Finder::new(Slow(2, way.clone())));
        assert_eq!(hunt.decide(&world, secs(0.0)), None);
        assert_eq!(hunt.decide(&world, secs(0.1)), None);
        assert_eq!(hunt.decide(&world, secs(0.2)), walk(300.0, 80.0));
        // Never found: straight home once it has waited long enough.
        let mut hunt = Hunt::any()
            .within(centre, 50.0)
            .finding(Finder::new(Slow(u32::MAX, way)));
        assert_eq!(hunt.decide(&world, secs(0.0)), None);
        assert_eq!(hunt.decide(&world, secs(4.9)), None);
        assert_eq!(hunt.decide(&world, secs(5.0)), walk(0.0, 0.0));
    }

    #[test]
    fn a_skill_it_cannot_pay_for_is_left_alone() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        knowing(&mut world, &[8]);
        let mana = |current| GameEvent::Mana(crate::world::Gauge { current, max: 100 });
        let mut hunt = Hunt::any().with_skill(8, None).skill_mana(8, 40);
        world.apply(&mana(39));
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(wolf)));
        world.apply(&mana(40));
        assert_eq!(
            hunt.decide(&world, secs(1.2)),
            Some(Action::UseSkill {
                skill: 8,
                target: wolf
            })
        );
    }

    #[test]
    fn of_the_levels_of_one_skill_uses_the_highest_known() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        knowing(&mut world, &[10, 11]);
        let mut hunt = Hunt::any()
            .with_skill(12, None)
            .with_skill(11, None)
            .with_skill(10, None)
            .same_skill(&[12, 11, 10]);
        let mut used = Vec::new();
        for tenth in 0..30 {
            if let Some(Action::UseSkill { skill, target }) =
                hunt.decide(&world, secs(tenth as f32 / 10.0))
            {
                assert_eq!(target, wolf);
                used.push(skill);
            }
        }
        assert!(used.contains(&11), "{used:?}");
        assert!(!used.contains(&10) && !used.contains(&12), "{used:?}");
    }

    fn knowing(world: &mut World, skills: &[i64]) {
        world.apply(&GameEvent::Skills {
            known: skills.to_vec(),
            points: 0,
            masteries: vec![],
        });
    }

    fn refused(reason: &str) -> GameEvent {
        GameEvent::AttackRefused {
            target: None,
            reason: reason.to_owned(),
        }
    }

    #[test]
    fn lets_a_monster_found_too_far_come_while_it_walks() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any();
        assert!(matches!(
            hunt.decide(&world, secs(0.0)),
            Some(Action::MoveTo(_))
        ));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(wolf)));
        // The server has it 40 away, walking to the character.
        let coming = GameEvent::EntityMoving {
            id: wolf,
            from: at(40.0, 0.0),
            to: at(10.0, 0.0),
        };
        let too_far = GameEvent::AttackRefused {
            target: Some(wolf),
            reason: "too far away".to_owned(),
        };
        world.apply(&coming);
        hunt.on_event(&world, &too_far);
        // Not asked for again every second while it comes.
        assert_eq!(hunt.decide(&world, secs(1.2)), None);
        assert_eq!(hunt.decide(&world, secs(2.5)), None);
        // Its walk over, it is asked for.
        world.apply(&GameEvent::EntityMoved {
            id: wolf,
            position: at(10.0, 0.0),
        });
        assert_eq!(hunt.decide(&world, secs(2.6)), Some(Action::Attack(wolf)));
        // One that keeps walking is asked for again after TOO_FAR_WAIT.
        world.apply(&coming);
        hunt.on_event(&world, &too_far);
        assert_eq!(hunt.decide(&world, secs(3.7)), None);
        assert_eq!(hunt.decide(&world, secs(6.5)), None);
        assert_eq!(hunt.decide(&world, secs(6.8)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn uses_the_first_skill_it_knows_and_swings_plainly_between_uses() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        knowing(&mut world, &[8]);
        // 7 is not known, 8 has a reuse time of 4 s.
        let mut hunt = Hunt::any()
            .with_skill(7, None)
            .with_skill(8, Some(Duration::from_secs(4)));
        let skill = Some(Action::UseSkill {
            skill: 8,
            target: wolf,
        });
        let blow = GameEvent::AttackLanded {
            target: wolf,
            damage: 5,
            critical: false,
        };

        assert!(matches!(
            hunt.decide(&world, secs(0.0)),
            Some(Action::MoveTo(_))
        ));
        assert_eq!(hunt.decide(&world, secs(0.1)), skill);
        // No answer yet: nothing for a while, then the plain attack, and the
        // skill again only after its own wait.
        assert_eq!(hunt.decide(&world, secs(0.5)), None);
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 8 });
        hunt.on_event(&world, &blow);
        // The fight goes on by itself, and the skill waits its 4 s from
        // when its use was noticed.
        assert_eq!(hunt.decide(&world, secs(1.0)), None);
        assert_eq!(hunt.decide(&world, secs(4.9)), None);
        hunt.on_event(&world, &blow);
        assert_eq!(hunt.decide(&world, secs(5.0)), skill);
        // When no blow lands and the skill is not ready, the plain attack.
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 8 });
        assert_eq!(hunt.decide(&world, secs(5.5)), None);
        assert_eq!(
            hunt.decide(&world, secs(10.1)),
            skill,
            "ready again after 4 s"
        );
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 8 });
        assert_eq!(hunt.decide(&world, secs(11.2)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn a_skill_of_unknown_reuse_is_tried_and_left_alone_when_not_ready() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        knowing(&mut world, &[8]);
        let mut hunt = Hunt::any().with_skill(8, None);
        let skill = Some(Action::UseSkill {
            skill: 8,
            target: wolf,
        });
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), skill);
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 8 });
        assert_eq!(hunt.decide(&world, secs(0.2)), None);
        // Tried again after the usual wait.
        assert_eq!(hunt.decide(&world, secs(1.3)), skill);
        hunt.on_event(&world, &refused("skill on cooldown"));
        assert_eq!(hunt.decide(&world, secs(1.4)), None);
        // Left alone for COOLING from when the refusal was noticed; the
        // plain attack fills in.
        assert_eq!(hunt.decide(&world, secs(2.4)), Some(Action::Attack(wolf)));
        assert_eq!(hunt.decide(&world, secs(3.3)), None);
        assert_eq!(hunt.decide(&world, secs(3.5)), skill);
        // A refusal that is not about a skill changes nothing for it.
        hunt.on_event(&world, &refused("too far away"));
        assert_eq!(hunt.decide(&world, secs(4.6)), skill);
    }

    #[test]
    fn a_skill_the_character_cannot_use_is_set_aside() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        knowing(&mut world, &[8, 9]);
        let mut hunt = Hunt::any().with_skill(8, None).with_skill(9, None);
        let use_of = |skill| {
            Some(Action::UseSkill {
                skill,
                target: wolf,
            })
        };
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), use_of(8));
        hunt.on_event(&world, &refused("wrong weapon for this skill"));
        assert_eq!(hunt.decide(&world, secs(1.2)), use_of(9));
        hunt.on_event(&world, &GameEvent::SkillUsed { skill: 9 });
        assert_eq!(hunt.decide(&world, secs(1.3)), None);
        assert_eq!(hunt.decide(&world, secs(2.4)), use_of(9));
        hunt.on_event(&world, &refused("not enough mana"));
        assert_eq!(hunt.decide(&world, secs(2.5)), None);
        // 8 stays set aside while 9 waits.
        assert_eq!(hunt.decide(&world, secs(3.5)), Some(Action::Attack(wolf)));
        // A skill refusal with no skill asked is nobody's.
        hunt.on_event(&world, &refused("skill on cooldown"));
        assert_eq!(hunt.decide(&world, secs(4.6)), use_of(9));
    }

    #[test]
    fn is_quiet_while_blows_land_and_asks_again_when_they_stop() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(wolf)));

        let blow = GameEvent::AttackLanded {
            target: wolf,
            damage: 5,
            critical: false,
        };
        hunt.on_event(&world, &blow);
        assert_eq!(hunt.decide(&world, secs(2.0)), None);
        assert_eq!(hunt.decide(&world, secs(6.9)), None);
        assert_eq!(hunt.decide(&world, secs(7.1)), Some(Action::Attack(wolf)));

        // A blow on some other monster is not this fight.
        hunt.on_event(
            &world,
            &GameEvent::AttackLanded {
                target: EntityId::monster(9),
                damage: 5,
                critical: false,
            },
        );
        assert_eq!(hunt.decide(&world, secs(8.2)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn walks_again_when_the_monster_is_said_to_be_elsewhere() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        hunt.decide(&world, secs(0.1));

        world.apply(&GameEvent::EntityMoving {
            id: wolf,
            from: at(12.0, 0.0),
            to: at(30.0, 4.0),
        });
        assert_eq!(
            hunt.decide(&world, secs(0.2)),
            Some(Action::MoveTo(Position {
                x: 30.0,
                y: 7.0,
                z: 4.0
            }))
        );
        // The wait since the last request still holds.
        assert_eq!(hunt.decide(&world, secs(0.3)), None);
        assert_eq!(hunt.decide(&world, secs(1.2)), Some(Action::Attack(wolf)));
    }

    #[test]
    fn takes_the_next_monster_when_its_own_is_dead_or_gone() {
        let mut world = world_at(0.0, 0.0);
        let first = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let second = monster(&mut world, 2, "Wolf", 20.0, 0.0);
        let third = monster(&mut world, 3, "Wolf", 30.0, 0.0);
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(first));

        world.apply(&GameEvent::EntityDied { id: first });
        assert_eq!(
            hunt.decide(&world, secs(0.1)),
            Some(Action::MoveTo(Position {
                x: 20.0,
                y: 7.0,
                z: 0.0
            }))
        );
        assert_eq!(hunt.target(), Some(second));
        // No wait is carried over from the monster before.
        assert_eq!(hunt.decide(&world, secs(0.2)), Some(Action::Attack(second)));

        world.apply(&GameEvent::EntityGone { id: second });
        hunt.decide(&world, secs(0.3));
        assert_eq!(hunt.target(), Some(third));
    }

    #[test]
    fn hunts_only_the_name_it_was_given_and_never_a_player() {
        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 5.0, 0.0);
        let bear = monster(&mut world, 2, "Brown Bear", 40.0, 0.0);
        world.apply(&GameEvent::EntityAppeared {
            id: EntityId::object(3),
            kind: EntityKind::Player,
            position: at(1.0, 0.0),
        });
        world.apply(&GameEvent::EntityNamed {
            id: EntityId::object(3),
            name: "brown bear".to_owned(),
        });

        let mut hunt = Hunt::named("brown bear");
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(bear));

        let mut none = Hunt::named("Tiger");
        assert_eq!(none.decide(&world, secs(0.0)), None);
        assert_eq!(none.target(), None);
    }

    #[test]
    fn does_nothing_before_the_character_has_a_position_and_forgets_on_a_new_entry() {
        let mut hunt = Hunt::any();
        assert_eq!(hunt.decide(&World::new(), secs(0.0)), None);

        let mut world = world_at(0.0, 0.0);
        monster(&mut world, 1, "Wolf", 10.0, 0.0);
        hunt.decide(&world, secs(0.0));
        assert!(hunt.target().is_some());
        let entry = GameEvent::EnteredWorld {
            zone: "town".to_owned(),
            frame: String::new(),
            position: at(0.0, 0.0),
        };
        world.apply(&entry);
        hunt.on_event(&world, &entry);
        assert_eq!(hunt.target(), None);
        assert_eq!(hunt.decide(&world, secs(1.0)), None);
    }

    /// A finder whose way to anywhere goes by one point first, and that has
    /// none to the places it is told; it counts its "no way" answers.
    struct Around(Waypoint, Vec<Waypoint>, std::rc::Rc<std::cell::Cell<u32>>);

    impl crate::route::WayFinder for Around {
        fn way(&mut self, _frame: &str, _from: Position, to: Waypoint) -> Found {
            if self.1.iter().any(|w| (w.x - to.x).hypot(w.z - to.z) < 1.0) {
                self.2.set(self.2.get() + 1);
                Found::NoWay
            } else {
                Found::Way(vec![self.0, to])
            }
        }
    }

    fn around(by: Waypoint, none_to: Vec<Waypoint>) -> (Finder, std::rc::Rc<std::cell::Cell<u32>>) {
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        (
            Finder::new(Around(by, none_to, std::rc::Rc::clone(&count))),
            count,
        )
    }

    #[test]
    fn walks_to_a_monster_around_what_stands_between_then_attacks() {
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 40.0, 0.0);
        let (finder, _) = around(
            Waypoint {
                x: 20.0,
                z: 30.0,
                y: None,
            },
            Vec::new(),
        );
        let mut hunt = Hunt::any().finding(finder);
        let walk = |x: f32, z: f32| Some(Action::MoveTo(Position { x, y: 7.0, z }));
        assert_eq!(hunt.decide(&world, secs(0.0)), walk(20.0, 30.0));
        assert_eq!(hunt.target(), Some(wolf));
        let moved = GameEvent::SelfMoved {
            position: Position {
                x: 20.0,
                y: 7.0,
                z: 30.0,
            },
        };
        world.apply(&moved);
        // Past the way's bend, the last stretch is walked straight.
        assert_eq!(hunt.decide(&world, secs(1.0)), walk(40.0, 0.0));
    }

    #[test]
    fn leaves_a_monster_no_way_leads_to_for_a_while() {
        let mut world = world_at(0.0, 0.0);
        let near = monster(&mut world, 1, "Wolf", 10.0, 0.0);
        let far = monster(&mut world, 2, "Wolf", 40.0, 0.0);
        let (finder, none) = around(
            Waypoint {
                x: 0.0,
                z: 5.0,
                y: None,
            },
            vec![Waypoint {
                x: 10.0,
                z: 0.0,
                y: None,
            }],
        );
        let mut hunt = Hunt::any().finding(finder);
        assert_eq!(hunt.decide(&world, secs(0.0)), None);
        hunt.decide(&world, secs(0.1));
        assert_eq!(hunt.target(), Some(far));
        assert_eq!(none.get(), 1);
        // With the far one gone, the near one is not asked about again
        // until the memory is over.
        world.apply(&GameEvent::EntityDied { id: far });
        hunt.decide(&world, secs(1.0));
        hunt.decide(&world, secs(59.0));
        assert_eq!(none.get(), 1);
        hunt.decide(&world, UNREACHABLE_MEMORY);
        assert_eq!(none.get(), 2);
        let _ = near;
    }
    #[test]
    fn gives_up_a_monster_its_blows_never_reach() {
        let mut world = world_at(0.0, 0.0);
        let stuck = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        let other = monster(&mut world, 2, "Wolf", 30.0, 0.0);
        let mut hunt = Hunt::any();
        let mut t = 0.0;
        while t < 19.5 {
            hunt.decide(&world, secs(t));
            assert_eq!(hunt.target(), Some(stuck), "at {t}");
            t += 0.5;
        }
        hunt.decide(&world, secs(20.0));
        hunt.decide(&world, secs(20.1));
        assert_eq!(hunt.target(), Some(other));

        // One that strikes the character is not given up.
        let mut hunt = Hunt::any();
        hunt.decide(&world, secs(0.0));
        hunt.on_event(
            &world,
            &GameEvent::Struck {
                by: stuck,
                damage: 3,
            },
        );
        hunt.decide(&world, secs(21.0));
        hunt.decide(&world, secs(21.1));
        assert_eq!(hunt.target(), Some(stuck));
    }

    #[test]
    fn through_a_client_it_soon_leaves_a_monster_it_only_stands_before() {
        let mut world = world_at(0.0, 0.0);
        world.set_link(LinkKind::Embedded);
        world.apply(&GameEvent::Speed(50.0));
        let behind = monster(&mut world, 1, "Wolf", 60.0, 0.0);
        let other = monster(&mut world, 2, "Wolf", -90.0, 0.0);
        let mut hunt = Hunt::any();
        let mut left = None;
        for tenth in 0..100 {
            let now = secs(tenth as f32 / 10.0);
            world.advance(now);
            if hunt.decide(&world, now) == Some(Action::Attack(behind)) {
                // The client sets out and meets the wall at once.
                let here = at(0.0, 0.0);
                world.apply(&GameEvent::SelfMoving {
                    from: here,
                    to: at(50.0, 0.0),
                });
                world.apply(&GameEvent::SelfMoved { position: here });
            }
            if left.is_none() && hunt.target() == Some(other) {
                left = Some(now);
            }
        }
        let left = left.expect("the monster is left");
        assert!(
            left >= STAND_GIVE_UP && left < STAND_GIVE_UP + secs(1.0),
            "{left:?}"
        );

        // One it walks toward for longer than that is not left.
        let mut world = world_at(0.0, 0.0);
        world.set_link(LinkKind::Embedded);
        world.apply(&GameEvent::Speed(20.0));
        let far = monster(&mut world, 1, "Wolf", 250.0, 0.0);
        let mut hunt = Hunt::any();
        for tenth in 0..100 {
            let now = secs(tenth as f32 / 10.0);
            world.advance(now);
            if hunt.decide(&world, now) == Some(Action::Attack(far)) {
                world.apply(&GameEvent::SelfMoving {
                    from: world.position().unwrap(),
                    to: at(250.0, 0.0),
                });
            }
            assert_eq!(hunt.target(), Some(far), "at {now:?}");
        }
    }

    #[test]
    fn standing_at_a_wall_it_looks_for_the_way_again_from_there() {
        let mut world = world_at(0.0, 0.0);
        world.set_link(LinkKind::Embedded);
        let wolf = monster(&mut world, 1, "Wolf", 60.0, 0.0);
        let corner = Waypoint {
            x: 0.0,
            z: 40.0,
            y: None,
        };
        let (finder, _) = around(corner, Vec::new());
        let mut hunt = Hunt::any().finding(finder);
        assert!(matches!(
            hunt.decide(&world, secs(0.0)),
            Some(Action::MoveTo(_))
        ));
        // Past the bend, as far as it knows: the attack is asked.
        world.apply(&GameEvent::SelfMoved {
            position: at(0.0, 40.0),
        });
        assert_eq!(hunt.decide(&world, secs(1.0)), Some(Action::Attack(wolf)));
        // It stands short of where it was taken to be: the way is walked
        // again from there before the monster is given up.
        world.apply(&GameEvent::SelfMoved {
            position: at(0.0, 25.0),
        });
        let mut again = None;
        for tenth in 11..69 {
            let now = secs(tenth as f32 / 10.0);
            if let Some(Action::MoveTo(to)) = hunt.decide(&world, now) {
                assert!((to.x, to.z) == (0.0, 40.0), "{to:?}");
                again.get_or_insert(now);
            }
        }
        let again = again.expect("the way is walked again");
        assert!(again >= STAND_REPLAN && again < STAND_GIVE_UP, "{again:?}");
    }

    #[test]
    fn a_unique_that_takes_no_blow_from_the_character_is_left_though_it_strikes() {
        let mut world = world_at(0.0, 0.0);
        let unique = monster(&mut world, 1, "Isyutaru", 3.0, 0.0);
        let wolf = monster(&mut world, 2, "Wolf", 30.0, 0.0);
        let mut hunt = Hunt::any();
        let strike = GameEvent::Struck {
            by: unique,
            damage: 3,
        };
        hunt.on_event(&world, &strike);
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.target(), Some(unique));
        hunt.on_event(
            &world,
            &GameEvent::AttackRefused {
                target: Some(unique),
                reason: "This unique requires INT at least as high as STR.".to_owned(),
            },
        );
        for second in 1..90 {
            hunt.on_event(&world, &strike);
            hunt.decide(&world, secs(second as f32));
            assert_ne!(hunt.target(), Some(unique), "at {second}");
        }
        assert!(!hunt.barred.contains(&wolf));
        world.apply(&GameEvent::EntityDied { id: unique });
        hunt.on_event(&world, &GameEvent::EntityDied { id: unique });
        assert!(hunt.barred.is_empty());
    }

    /// A finder that tells where it was asked ahead to.
    struct Told(std::rc::Rc<std::cell::RefCell<Vec<(f32, f32)>>>);

    impl crate::route::WayFinder for Told {
        fn way(&mut self, _frame: &str, _from: Position, to: Waypoint) -> Found {
            Found::Way(vec![to])
        }

        fn ahead(&mut self, _frame: &str, _from: Position, to: Waypoint) {
            self.0.borrow_mut().push((to.x, to.z));
        }
    }

    #[test]
    fn looks_for_the_way_to_the_next_monster_while_it_fights() {
        let told = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut world = world_at(0.0, 0.0);
        let wolf = monster(&mut world, 1, "Wolf", 3.0, 0.0);
        monster(&mut world, 2, "Bear", 0.0, 40.0);
        monster(&mut world, 3, "Boar", 0.0, 90.0);
        let mut hunt = Hunt::any().finding(Finder::new(Told(told.clone())));
        hunt.decide(&world, secs(0.0));
        assert_eq!(hunt.decide(&world, secs(0.1)), Some(Action::Attack(wolf)));
        // Walking up, nothing is told ahead.
        assert!(told.borrow().is_empty());
        hunt.on_event(
            &world,
            &GameEvent::AttackLanded {
                target: wolf,
                damage: 5,
                critical: false,
            },
        );
        hunt.decide(&world, secs(1.0));
        hunt.decide(&world, secs(1.5));
        // Its blows landing: the way to the bear, the nearest after, once.
        assert_eq!(*told.borrow(), vec![(0.0, 40.0)]);
    }

    /// A finder that gives the same way every time and counts the asks.
    struct SameWay(Vec<Waypoint>, std::rc::Rc<std::cell::Cell<u32>>);

    impl crate::route::WayFinder for SameWay {
        fn way(&mut self, _frame: &str, _from: Position, _to: Waypoint) -> Found {
            self.1.set(self.1.get() + 1);
            Found::Way(self.0.clone())
        }
    }

    #[test]
    fn walks_home_by_a_found_way() {
        let asks = std::rc::Rc::new(std::cell::Cell::new(0));
        let way = vec![
            Waypoint {
                x: 300.0,
                z: 80.0,
                y: None,
            },
            Waypoint {
                x: 0.0,
                z: 0.0,
                y: None,
            },
        ];
        let centre = Position {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        };
        let mut hunt = Hunt::any()
            .within(centre, 50.0)
            .finding(Finder::new(SameWay(way, std::rc::Rc::clone(&asks))));
        let mut world = World::new();
        let here = |x: f32, z: f32| Position { x, y: 0.0, z };
        for event in [
            GameEvent::Connected,
            GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: "1/2".to_owned(),
                position: here(400.0, 0.0),
            },
        ] {
            world.apply(&event);
            hunt.on_event(&world, &event);
        }
        let walk = |x: f32, z: f32| Some(Action::MoveTo(here(x, z)));
        let after = ARRIVAL_GUARD + Duration::from_secs(1);
        // The way's first point, not the centre.
        assert_eq!(hunt.decide(&world, after), walk(300.0, 80.0));
        assert_eq!(hunt.decide(&world, after + Duration::from_secs(1)), None);
        let moved = GameEvent::SelfMoved {
            position: here(300.0, 80.0),
        };
        world.apply(&moved);
        hunt.on_event(&world, &moved);
        assert_eq!(
            hunt.decide(&world, after + Duration::from_secs(2)),
            walk(0.0, 0.0)
        );
        // One way was looked for, not one a decision.
        assert_eq!(asks.get(), 1);
        // Put somewhere else, the way is looked for again from there.
        let put = GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: "1/2".to_owned(),
            position: here(500.0, 500.0),
        };
        world.apply(&put);
        hunt.on_event(&world, &put);
        let later = after + Duration::from_secs(3) + ARRIVAL_GUARD + Duration::from_secs(1);
        assert_eq!(hunt.decide(&world, later), walk(300.0, 80.0));
        assert_eq!(asks.get(), 2);
    }
}
