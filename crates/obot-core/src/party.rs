//! Party keeping: answer invitations and invite the players it was told
//! to.
//!
//! The rules it follows are read in OpenSRO's server code
//! (`server/internal/party`, `server/internal/session/party.go`):
//!
//! - An invitation is answered yes or no; the server drops one left
//!   unanswered after 30 seconds.
//! - A character without a party forms one by inviting somebody, and must
//!   be level 5 or above to do so. In a party the leader invites, or any
//!   member when the party says so.
//! - A party that shares experience holds 8, one that does not holds 4.
//! - The invited player must be within 600 units and in the same zone.
//! - One invitation is open at a time on either side.
//!
//! How long it waits before inviting again, and before inviting the same
//! player again, are this behaviour's own choices: [`INVITE_GAP`] and
//! [`INVITE_AGAIN`]. Names are compared exactly as written.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent};
use crate::world::{EntityKind, PartyFlags, World};

/// The level below which the server lets nobody form a party.
pub const MIN_FORM_LEVEL: u32 = 5;
/// How far the server lets an invitation reach.
pub const INVITE_REACH: f32 = 600.0;
/// The wait after an invitation before the next: a little over the 30
/// seconds the server keeps one open.
pub const INVITE_GAP: Duration = Duration::from_secs(32);
/// The wait before the same player is invited again.
pub const INVITE_AGAIN: Duration = Duration::from_secs(120);

/// Whose invitations are accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Accept {
    /// Nobody's: every invitation is declined.
    #[default]
    Nobody,
    /// Those of the players named with [`PartyKeeper::with_friends`]; the
    /// others are declined.
    Friends,
    /// Everybody's.
    Everybody,
}

/// The party behaviour. See the module's text.
#[derive(Debug, Default)]
pub struct PartyKeeper {
    accept: Accept,
    friends: BTreeSet<String>,
    invite: BTreeSet<String>,
    flags: PartyFlags,
    to_answer: bool,
    invited_at: Option<Duration>,
    asked: BTreeMap<String, Duration>,
    /// How many invitations were accepted.
    pub accepted: u32,
    /// How many invitations were declined.
    pub declined: u32,
    /// How many invitations were sent.
    pub invited: u32,
}

impl PartyKeeper {
    /// A keeper that answers invitations by `accept` and invites nobody.
    pub fn new(accept: Accept) -> Self {
        PartyKeeper {
            accept,
            ..PartyKeeper::default()
        }
    }

    /// The players whose invitations [`Accept::Friends`] accepts.
    pub fn with_friends(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.friends = names.into_iter().collect();
        self
    }

    /// The players to invite when they are near.
    pub fn inviting(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.invite = names.into_iter().collect();
        self
    }

    /// The kind of party to form when the character has none.
    pub fn forming(mut self, flags: PartyFlags) -> Self {
        self.flags = flags;
        self
    }

    fn answer(&mut self, world: &World) -> Option<Action> {
        let invitation = world.invitation()?;
        let accept = match self.accept {
            Accept::Nobody => false,
            Accept::Everybody => true,
            // A player whose name is not known is not a friend.
            Accept::Friends => world
                .entity(invitation.by)
                .and_then(|e| e.name.as_ref())
                .is_some_and(|name| self.friends.contains(name)),
        };
        if accept {
            self.accepted += 1;
        } else {
            self.declined += 1;
        }
        Some(Action::PartyAnswer { accept })
    }

    fn invite(&mut self, world: &World, now: Duration) -> Option<Action> {
        if self.invite.is_empty() || world.invitation().is_some() {
            return None;
        }
        if self
            .invited_at
            .is_some_and(|at| now.saturating_sub(at) < INVITE_GAP)
        {
            return None;
        }
        let me = world.me()?;
        let here = world.position()?;
        let party = world.party();
        let may = match party {
            None => world.level().is_some_and(|level| level >= MIN_FORM_LEVEL),
            Some(party) => !party.full() && (party.leader == me || party.flags.anyone_invites),
        };
        if !may {
            return None;
        }
        let asked = &self.asked;
        let (who, name) = world
            .entities()
            .filter(|e| e.kind == EntityKind::Player && e.id != me)
            .filter(|e| party.is_none_or(|p| !p.has(e.id)))
            .filter(|e| here.distance(e.position) <= INVITE_REACH)
            .filter_map(|e| Some((e.id, e.name.as_ref()?)))
            .filter(|(_, name)| self.invite.contains(*name))
            .find(|(_, name)| {
                asked
                    .get(*name)
                    .is_none_or(|at| now.saturating_sub(*at) >= INVITE_AGAIN)
            })?;
        self.asked.insert(name.clone(), now);
        self.invited_at = Some(now);
        self.invited += 1;
        Some(match party {
            None => Action::PartyForm {
                with: who,
                flags: self.flags,
            },
            Some(_) => Action::PartyInvite { who },
        })
    }
}

impl Behaviour for PartyKeeper {
    fn name(&self) -> &str {
        "party"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        50
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        match event {
            GameEvent::PartyInvited { .. } => self.to_answer = true,
            // The open invitation was answered, one way or the other.
            GameEvent::PartyJoined(_)
            | GameEvent::PartyMemberJoined(_)
            | GameEvent::PartyRefused { .. } => self.invited_at = None,
            GameEvent::Disconnected => {
                self.to_answer = false;
                self.invited_at = None;
                self.asked.clear();
            }
            _ => {}
        }
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        if self.to_answer {
            self.to_answer = false;
            if let Some(action) = self.answer(world) {
                return Some(action);
            }
        }
        self.invite(world, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{EntityId, Party, PartyMember, Position};

    const ME: EntityId = EntityId::object(1);
    const ANN: EntityId = EntityId::object(2);
    const BOB: EntityId = EntityId::object(3);

    fn at(x: f32) -> Position {
        Position { x, y: 0.0, z: 0.0 }
    }

    fn world(level: u32) -> World {
        let mut world = World::new();
        for event in [
            GameEvent::Connected,
            GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: "1/1".to_owned(),
                position: at(0.0),
            },
            GameEvent::SelfId(ME),
            GameEvent::Level(level),
        ] {
            world.apply(&event);
        }
        world
    }

    fn player(world: &mut World, id: EntityId, name: &str, x: f32) {
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Player,
            position: at(x),
        });
        world.apply(&GameEvent::EntityNamed {
            id,
            name: name.to_owned(),
        });
    }

    fn member(id: EntityId, name: &str) -> PartyMember {
        PartyMember {
            id,
            name: name.to_owned(),
            level: None,
            health_tenths: None,
            mana_tenths: None,
            guild: None,
        }
    }

    fn told(keeper: &mut PartyKeeper, world: &mut World, event: GameEvent) {
        world.apply(&event);
        keeper.on_event(world, &event);
    }

    fn invitation(by: EntityId) -> GameEvent {
        GameEvent::PartyInvited {
            by,
            join: false,
            flags: PartyFlags::default(),
        }
    }

    #[test]
    fn answers_an_invitation_once_by_its_rule() {
        let secs = Duration::from_secs;
        let mut w = world(1);
        player(&mut w, ANN, "Ann", 10.0);
        player(&mut w, BOB, "Bob", 20.0);

        let mut keeper = PartyKeeper::new(Accept::Friends).with_friends(["Ann".to_owned()]);
        assert_eq!(keeper.decide(&w, secs(0)), None);
        told(&mut keeper, &mut w, invitation(ANN));
        assert_eq!(
            keeper.decide(&w, secs(1)),
            Some(Action::PartyAnswer { accept: true })
        );
        // Once: the invitation stays in the world until the server says
        // what came of it.
        assert_eq!(keeper.decide(&w, secs(2)), None);

        told(&mut keeper, &mut w, invitation(BOB));
        assert_eq!(
            keeper.decide(&w, secs(3)),
            Some(Action::PartyAnswer { accept: false })
        );
        // A stranger out of view has no name and is no friend.
        told(&mut keeper, &mut w, invitation(EntityId::object(99)));
        assert_eq!(
            keeper.decide(&w, secs(4)),
            Some(Action::PartyAnswer { accept: false })
        );
        assert_eq!((keeper.accepted, keeper.declined), (1, 2));

        let mut all = PartyKeeper::new(Accept::Everybody);
        told(&mut all, &mut w, invitation(BOB));
        assert_eq!(
            all.decide(&w, secs(5)),
            Some(Action::PartyAnswer { accept: true })
        );
        let mut none = PartyKeeper::new(Accept::Nobody);
        told(&mut none, &mut w, invitation(ANN));
        assert_eq!(
            none.decide(&w, secs(6)),
            Some(Action::PartyAnswer { accept: false })
        );
    }

    #[test]
    fn forms_a_party_with_a_listed_player_when_it_may() {
        let secs = Duration::from_secs;
        let flags = PartyFlags {
            exp_share: true,
            item_share: false,
            anyone_invites: false,
        };
        let keeper = || {
            PartyKeeper::new(Accept::Nobody)
                .inviting(["Ann".to_owned(), "Bob".to_owned()])
                .forming(flags)
        };
        // Below level 5 nobody forms a party.
        let mut low = world(4);
        player(&mut low, ANN, "Ann", 10.0);
        assert_eq!(keeper().decide(&low, secs(0)), None);

        let mut w = world(5);
        player(&mut w, ANN, "Ann", 700.0);
        player(&mut w, EntityId::object(7), "Cat", 10.0);
        let mut keeper = keeper();
        // Ann is too far and Cat was not named.
        assert_eq!(keeper.decide(&w, secs(0)), None);
        player(&mut w, ANN, "Ann", 500.0);
        assert_eq!(
            keeper.decide(&w, secs(1)),
            Some(Action::PartyForm { with: ANN, flags })
        );
        // One invitation at a time.
        player(&mut w, BOB, "Bob", 20.0);
        assert_eq!(keeper.decide(&w, secs(2)), None);
        // Ann joined: Bob is invited into the party at once, and Ann is
        // not asked again.
        told(
            &mut keeper,
            &mut w,
            GameEvent::PartyJoined(Party {
                id: 8,
                leader: ME,
                flags,
                members: vec![member(ME, "Me"), member(ANN, "Ann")],
            }),
        );
        assert_eq!(
            keeper.decide(&w, secs(3)),
            Some(Action::PartyInvite { who: BOB })
        );
        assert_eq!(keeper.decide(&w, secs(4)), None);
        // Bob said no. He is asked again only after a while.
        told(
            &mut keeper,
            &mut w,
            GameEvent::PartyRefused {
                reason: "no".to_owned(),
            },
        );
        assert_eq!(keeper.decide(&w, secs(60)), None);
        assert_eq!(
            keeper.decide(&w, secs(3) + INVITE_AGAIN),
            Some(Action::PartyInvite { who: BOB })
        );
        assert_eq!(keeper.invited, 3);
    }

    #[test]
    fn a_member_invites_only_when_the_party_lets_it() {
        let secs = Duration::from_secs;
        let party = |anyone_invites| {
            GameEvent::PartyJoined(Party {
                id: 8,
                leader: ANN,
                flags: PartyFlags {
                    exp_share: false,
                    item_share: false,
                    anyone_invites,
                },
                members: vec![member(ANN, "Ann"), member(ME, "Me")],
            })
        };
        let mut w = world(1);
        player(&mut w, BOB, "Bob", 20.0);
        let mut keeper = PartyKeeper::new(Accept::Nobody).inviting(["Bob".to_owned()]);
        told(&mut keeper, &mut w, party(false));
        assert_eq!(keeper.decide(&w, secs(0)), None);
        told(&mut keeper, &mut w, party(true));
        assert_eq!(
            keeper.decide(&w, secs(1)),
            Some(Action::PartyInvite { who: BOB })
        );
        // A party of four that does not share experience is full.
        let mut full = world(1);
        player(&mut full, BOB, "Bob", 20.0);
        let mut keeper = PartyKeeper::new(Accept::Nobody).inviting(["Bob".to_owned()]);
        told(
            &mut keeper,
            &mut full,
            GameEvent::PartyJoined(Party {
                id: 8,
                leader: ME,
                flags: PartyFlags::default(),
                members: vec![
                    member(ME, "Me"),
                    member(ANN, "Ann"),
                    member(EntityId::object(5), "Cat"),
                    member(EntityId::object(6), "Dan"),
                ],
            }),
        );
        assert_eq!(keeper.decide(&full, secs(0)), None);
    }
}
