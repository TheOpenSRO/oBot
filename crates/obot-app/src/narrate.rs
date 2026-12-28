//! What a bot meets and does, in words a person reads.

use std::time::Duration;

use obot_core::{
    Action, Behaviour, EntityId, EntityKind, GameEvent, Gauge, IdSpace, Lane, NpcService, World,
};

macro_rules! say {
    ($s:expr, $($t:tt)*) => {
        ($s.sink)(format!($($t)*))
    };
}

/// Tells what the bot meets, a line at a time. It never acts.
pub struct Narrator {
    /// Where the lines go.
    sink: Box<dyn FnMut(String) + Send>,
    /// The body the last blow landed on: its next health is printed.
    hit: Option<EntityId>,
    /// The health last printed: it is printed again only when it changes.
    health: Option<Gauge>,
}

impl Narrator {
    /// A narrator whose lines go to `sink`.
    pub fn new(sink: impl FnMut(String) + Send + 'static) -> Self {
        Narrator {
            sink: Box::new(sink),
            hit: None,
            health: None,
        }
    }

    /// A narrator that prints its lines.
    pub fn printing() -> Self {
        Narrator::new(|line| println!("{line}"))
    }
}

impl Behaviour for Narrator {
    fn name(&self) -> &str {
        "narrator"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        0
    }

    fn on_event(&mut self, world: &World, event: &GameEvent) {
        match event {
            GameEvent::ExpGained { exp } => say!(self, "earned {exp} experience"),
            GameEvent::WornDurability(list) => match world.most_worn() {
                Some((slot, left)) => say!(
                    self,
                    "{} worn item(s) wear; the most worn, in slot {slot}, has {left}% of its durability",
                    list.len()
                ),
                None => say!(self, "no worn item wears"),
            },
            GameEvent::Struck { by, damage } => {
                say!(
                    self,
                    "{} struck the character: {damage} damage",
                    id_words(*by)
                );
            }
            GameEvent::AttackLanded {
                target,
                damage,
                critical,
            } => {
                let critical = if *critical { " (critical)" } else { "" };
                self.hit = Some(*target);
                say!(
                    self,
                    "a blow landed on {}: {damage} damage{critical}",
                    id_words(*target)
                );
            }
            GameEvent::AttackRefused { target, reason } => {
                let target = target.map_or(String::new(), |t| format!(" on {}", id_words(t)));
                say!(self, "the server refused the attack{target}: {reason}");
            }
            GameEvent::EntityHealth { id, health } if self.hit == Some(*id) => {
                self.hit = None;
                say!(
                    self,
                    "  {} has HP {}/{}",
                    id_words(*id),
                    health.current,
                    health.max
                );
            }
            GameEvent::PickedUp {
                id,
                item_id,
                quantity,
                gold,
            } => {
                let what = if *gold {
                    format!("{quantity} gold")
                } else {
                    format!("{quantity} of item {item_id}")
                };
                say!(self, "picked up {}: {what}", id_words(*id));
            }
            GameEvent::PickUpRefused { id, reason } => {
                say!(
                    self,
                    "the server refused picking up {}: {reason:?}",
                    id_words(*id)
                );
            }
            GameEvent::EntityDied { id } => say!(self, "{} died", id_words(*id)),
            GameEvent::EnteredWorld { zone, position, .. } => say!(
                self,
                "the server put the character in zone '{zone}' at {:.1}, {:.1}, {:.1}",
                position.x,
                position.y,
                position.z
            ),
            GameEvent::Health(h) if self.health != Some(*h) => {
                self.health = Some(*h);
                say!(self, "the character's HP is {}/{}", h.current, h.max);
            }
            GameEvent::Skills { known, points, .. } => {
                let list = known
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let list = if list.is_empty() {
                    "no skill".to_owned()
                } else {
                    format!("skill(s) {list}")
                };
                say!(
                    self,
                    "the character knows {list} and has {points} skill point(s)"
                );
            }
            GameEvent::SkillUsed { skill } => say!(self, "used skill {skill}"),
            GameEvent::SkillRefused { skill, reason } => {
                say!(
                    self,
                    "the server refused skill {skill} on the character: {reason}"
                );
            }
            GameEvent::BuffStarted {
                owner,
                skill,
                remaining,
                ..
            } if Some(*owner) == world.me() => {
                let lasts = remaining.map_or(String::new(), |r| {
                    format!(", {:.0} s left", r.as_secs_f32())
                });
                say!(self, "the character has the buff of skill {skill}{lasts}");
            }
            GameEvent::BuffEnded { owner, tokens } if Some(*owner) == world.me() => {
                say!(self, "{} buff(s) of the character ended", tokens.len());
            }
            GameEvent::EntitySpeed { id, speed } if Some(*id) == world.me() => {
                say!(self, "the character's run speed is {speed:.0}");
            }
            GameEvent::SkillLearned { skill } => say!(self, "learned skill {skill}"),
            GameEvent::SkillLearnRefused { skill, reason } => {
                let skill = skill.map_or(String::new(), |s| format!(" skill {s}"));
                say!(self, "the server refused learning{skill}: {reason}");
            }
            GameEvent::ItemUsed { slot } => {
                let slot = slot.map_or(String::new(), |s| format!(" in slot {s}"));
                say!(self, "used the item{slot}");
            }
            GameEvent::ItemUseRefused { slot, reason } => {
                let slot = slot.map_or(String::new(), |s| format!(" in slot {s}"));
                say!(self, "the server refused using the item{slot}: {reason}");
            }
            GameEvent::NpcOpened { npc, service, .. } => {
                say!(self, "{} opened its {}", id_words(*npc), service_words(*service));
            }
            GameEvent::NpcRefused { npc, reason } => {
                say!(self, "{} did not open: {reason}", id_words(*npc));
            }
            GameEvent::NpcClosed => say!(self, "left the NPC"),
            GameEvent::Bought { item, quantity } => say!(self, "bought {quantity} of item {item}"),
            GameEvent::BuyRefused { reason, .. } => {
                say!(self, "the server refused the buy: {reason}")
            }
            GameEvent::Sold { gold, .. } => match gold {
                Some(gold) => say!(self, "sold, for {gold} gold"),
                None => say!(self, "sold"),
            },
            GameEvent::SellRefused { reason, .. } => {
                say!(self, "the server refused the sale: {reason}");
            }
            GameEvent::TeleportRefused { reason } => {
                say!(self, "the teleport was refused: {reason}");
            }
            GameEvent::Repaired { gold_spent } => say!(self, "repaired, for {gold_spent} gold"),
            GameEvent::RepairRefused { reason } => {
                say!(self, "the server refused the repair: {reason:?}");
            }
            GameEvent::Revived => say!(self, "the character came back from death"),
            GameEvent::ReviveRefused { reason } => {
                say!(self, "the server refused the revive: {reason}");
            }
            _ => {}
        }
    }

    fn decide(&mut self, _world: &World, _now: Duration) -> Option<Action> {
        None
    }
}

fn service_words(service: NpcService) -> &'static str {
    match service {
        NpcService::Store => "store",
        NpcService::Storage => "storage",
    }
}

/// An action as a person reads it.
pub fn action_words(action: &Action) -> String {
    match action {
        Action::MoveTo(to) => format!("walk to {:.1}, {:.1}", to.x, to.z),
        Action::Attack(target) => format!("attack {}", id_words(*target)),
        Action::PickUp(item) => format!("pick up {}", id_words(*item)),
        Action::UseItem { slot } => format!("use the item in slot {slot}"),
        Action::UseItemOnPet { slot, pet } => {
            format!("use the item in slot {slot} on the pet {}", id_words(*pet))
        }
        Action::Berserk => "go berserk".to_owned(),
        Action::RevivePet { slot, pet_item } => {
            format!("revive the pet of slot {pet_item} with the item in slot {slot}")
        }
        Action::UseSkill { skill, target } => {
            format!("use skill {skill} on {}", id_words(*target))
        }
        Action::CastSkill { skill } => format!("use skill {skill} on the character"),
        Action::LearnSkill { skill } => format!("learn skill {skill}"),
        Action::OpenNpc { npc, service } => {
            format!(
                "have {} open its {}",
                id_words(*npc),
                service_words(*service)
            )
        }
        Action::CloseNpc => "leave the NPC".to_owned(),
        Action::Buy { item, quantity } => format!("buy {quantity} of item {item}"),
        Action::Sell { slot, quantity } => format!("sell {quantity} from slot {slot}"),
        Action::Teleport { gate, to } => format!("use the teleport at point {gate} to point {to}"),
        Action::RepairAll => "have everything repaired".to_owned(),
        Action::Deposit { slot, quantity } => format!("store {quantity} from bag slot {slot}"),
        Action::Withdraw { slot, quantity } => {
            format!("take {quantity} from storage slot {slot}")
        }
        Action::Revive {
            at_present_point: true,
        } => "revive here".to_owned(),
        Action::Revive { .. } => "revive at the return point".to_owned(),
        other => format!("{other:?}"),
    }
}

/// An id as a person reads it: the number and the space it is from.
pub fn id_words(id: EntityId) -> String {
    match id.space {
        IdSpace::Monster => format!("monster {}", id.raw),
        IdSpace::GroundItem => format!("ground item {}", id.raw),
        _ => format!("object {}", id.raw),
    }
}

/// A kind of body as a person reads it.
pub fn kind_word(kind: EntityKind) -> &'static str {
    match kind {
        EntityKind::Player => "player",
        EntityKind::Monster => "monster",
        EntityKind::Npc => "NPC",
        EntityKind::Cos => "pet or ride",
        EntityKind::GroundItem => "item on the ground",
        _ => "body",
    }
}
