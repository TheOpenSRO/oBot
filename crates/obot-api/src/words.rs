//! The API's messages in words, for the programs that show them to a
//! person: `obot ctl` and the desktop app say the same thing the same way.

use crate::pb;
use crate::pb::act_request::Action as A;
use crate::pb::event::Event as E;

/// A position, or "unknown".
pub fn point(p: &Option<pb::Position>) -> String {
    match p {
        Some(p) => format!("{:.1}, {:.1}, {:.1}", p.x, p.y, p.z),
        None => "unknown".to_owned(),
    }
}

/// A gauge as "current/max", or "unknown".
pub fn gauge(g: &Option<pb::Gauge>) -> String {
    match g {
        Some(g) => format!("{}/{}", g.current, g.max),
        None => "unknown".to_owned(),
    }
}

/// A body's id: its number space and its number.
pub fn id_words(id: &Option<pb::EntityId>) -> String {
    let Some(id) = id else {
        return "an unnamed body".to_owned();
    };
    let space = match pb::IdSpace::try_from(id.space) {
        Ok(pb::IdSpace::Object) => "object",
        Ok(pb::IdSpace::Monster) => "monster",
        Ok(pb::IdSpace::GroundItem) => "ground item",
        _ => "body",
    };
    format!("{space} {}", id.raw)
}

/// What kind of body an entity is.
pub fn kind_words(kind: i32) -> &'static str {
    match pb::EntityKind::try_from(kind) {
        Ok(pb::EntityKind::Player) => "player",
        Ok(pb::EntityKind::Monster) => "monster",
        Ok(pb::EntityKind::Npc) => "NPC",
        Ok(pb::EntityKind::GroundItem) => "item",
        Ok(pb::EntityKind::Cos) => "pet or transport",
        _ => "body",
    }
}

/// A bot's status in one line.
pub fn status_words(s: &pb::Status) -> String {
    let state = match pb::RunState::try_from(s.state) {
        Ok(pb::RunState::Running) => "running",
        Ok(pb::RunState::Stopped) => "stopped",
        _ => "in an unknown state",
    };
    let place = if s.in_world {
        format!("in zone '{}' at {}", s.zone, point(&s.position))
    } else if s.connected {
        "connected, not in the world".to_owned()
    } else {
        "not connected".to_owned()
    };
    let mut words = format!(
        "the bot is {state}, {place}; HP {}, MP {}",
        gauge(&s.health),
        gauge(&s.mana)
    );
    if let Some(level) = s.level {
        words += &format!(", level {level}");
    }
    if let Some(gold) = s.gold {
        words += &format!(", {gold} gold");
    }
    if let Some(speed) = s.speed {
        words += &format!(", speed {speed}");
    }
    if !s.skills.is_empty() {
        words += &format!("; skills {:?}", s.skills);
    }
    for buff in &s.buffs {
        words += &match buff.remaining_seconds {
            Some(left) => format!("; buff of skill {} ({left:.0} s left)", buff.skill),
            None => format!("; buff of skill {}", buff.skill),
        };
    }
    if !s.behaviours.is_empty() {
        words += &format!("; behaviours {}", s.behaviours.join(", "));
    }
    words
}

/// A body in view in one line.
pub fn entity_words(e: &pb::Entity) -> String {
    let mut words = format!("{}, {}", kind_words(e.kind), id_words(&e.id));
    if let Some(name) = &e.name {
        words += &format!(", '{name}'");
    }
    words += &format!(", at {}", point(&e.position));
    if e.health.is_some() {
        words += &format!(", HP {}", gauge(&e.health));
    }
    if let Some(item) = &e.item {
        words += &if item.gold {
            format!(", {} gold", item.quantity)
        } else {
            format!(", {} of item {}", item.quantity, item.item_id)
        };
    }
    if !e.alive {
        words += ", dead";
    }
    words
}

/// An action in words.
pub fn action_words(request: &Option<pb::ActRequest>) -> String {
    match request.as_ref().and_then(|r| r.action.as_ref()) {
        Some(A::MoveTo(to)) => format!("walk to {}", point(&Some(*to))),
        Some(A::StopWalking(_)) => "stop walking".to_owned(),
        Some(A::Attack(id)) => format!("attack {}", id_words(&Some(*id))),
        Some(A::PickUp(id)) => format!("pick up {}", id_words(&Some(*id))),
        Some(A::UseItem(item)) => format!("use the item in slot {}", item.slot),
        Some(A::UseSkill(used)) => {
            format!("use skill {} on {}", used.skill, id_words(&used.target))
        }
        Some(A::CastSkill(cast)) => format!("use skill {} on the character", cast.skill),
        Some(A::LearnSkill(learn)) => format!("learn skill {}", learn.skill),
        Some(A::Buy(buy)) => format!("buy {} of item {}", buy.quantity, buy.item_id),
        Some(A::Sell(sell)) => format!("sell {} from slot {}", sell.quantity, sell.slot),
        Some(A::RepairAll(_)) => "repair everything".to_owned(),
        Some(A::Deposit(moved)) => {
            format!("store {} from bag slot {}", moved.quantity, moved.slot)
        }
        Some(A::Withdraw(moved)) => {
            format!("take {} from storage slot {}", moved.quantity, moved.slot)
        }
        Some(A::Revive(revive)) if revive.at_present_point => "revive here".to_owned(),
        Some(A::Revive(_)) => "revive at the return point".to_owned(),
        None => "an action this build has no word for".to_owned(),
    }
}

/// An event in words, without its number.
pub fn event_words(event: &pb::Event) -> String {
    match &event.event {
        Some(E::StatusChanged(status)) => status_words(status),
        Some(E::InventoryChanged(bag)) => format!("the bag holds {} stack(s)", bag.slots.len()),
        Some(E::EntityChanged(entity)) => entity_words(entity),
        Some(E::EntityGone(id)) => format!("{} left", id_words(&Some(*id))),
        Some(E::AttackLanded(blow)) => format!(
            "a blow landed on {}: {} damage{}",
            id_words(&blow.target),
            blow.damage,
            if blow.critical { " (critical)" } else { "" }
        ),
        Some(E::AttackRefused(no)) => format!("the attack was refused: {}", no.reason),
        Some(E::SkillUsed(used)) => format!("used skill {}", used.skill),
        Some(E::SkillRefused(no)) => format!("skill {} was refused: {}", no.skill, no.reason),
        Some(E::SkillLearned(learned)) => format!("learned skill {}", learned.skill),
        Some(E::SkillLearnRefused(no)) => format!("learning a skill was refused: {}", no.reason),
        Some(E::PickedUp(got)) if got.gold => format!("picked up {} gold", got.quantity),
        Some(E::PickedUp(got)) => format!("picked up {} of item {}", got.quantity, got.item_id),
        Some(E::PickUpRefused(no)) => {
            format!("picking up {} was refused: {}", id_words(&no.id), no.reason)
        }
        Some(E::ItemUsed(_)) => "used an item".to_owned(),
        Some(E::ItemUseRefused(no)) => format!("using an item was refused: {}", no.reason),
        Some(E::BuffStarted(started)) => format!(
            "{} has the buff of skill {}",
            id_words(&started.owner),
            started.buff.as_ref().map_or(0, |b| b.skill)
        ),
        Some(E::BuffEnded(ended)) => format!(
            "{} lost {} buff(s)",
            id_words(&ended.owner),
            ended.tokens.len()
        ),
        Some(E::Bought(got)) => format!("bought {} of item {}", got.quantity, got.item_id),
        Some(E::BuyRefused(no)) => format!("the buy was refused: {}", no.reason),
        Some(E::Sold(sold)) => match sold.gold {
            Some(gold) => format!("sold, for {gold} gold"),
            None => "sold".to_owned(),
        },
        Some(E::SellRefused(no)) => format!("the sale was refused: {}", no.reason),
        Some(E::Repaired(done)) => format!("repaired, for {} gold", done.gold_spent),
        Some(E::RepairRefused(no)) => format!("the repair was refused: {}", no.reason),
        Some(E::Stored(moved)) if moved.withdrawn => "took an item out of the storage".to_owned(),
        Some(E::Stored(_)) => "put an item into the storage".to_owned(),
        Some(E::StoreRefused(no)) => format!("the storage refused: {}", no.reason),
        Some(E::Revived(_)) => "the character came back from death".to_owned(),
        Some(E::ReviveRefused(no)) => format!("the revive was refused: {}", no.reason),
        Some(E::ActionSent(sent)) => {
            format!("{}: {}", sent.behaviour, action_words(&sent.action))
        }
        None => "an event this build has no word for".to_owned(),
    }
}

/// What a refusal by the API says.
pub fn refusal_words(status: &tonic::Status) -> String {
    format!(
        "the bot's API answered {:?}: {}",
        status.code(),
        status.message()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_a_status_and_an_event() {
        let status = pb::Status {
            state: pb::RunState::Running as i32,
            connected: true,
            in_world: true,
            zone: "field".to_owned(),
            position: Some(pb::Position {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            }),
            health: Some(pb::Gauge {
                current: 80,
                max: 200,
            }),
            level: Some(7),
            ..pb::Status::default()
        };
        assert_eq!(
            status_words(&status),
            "the bot is running, in zone 'field' at 1.0, 2.0, 3.0; HP 80/200, MP unknown, level 7"
        );
        let gone = pb::Event {
            seq: 4,
            event: Some(E::EntityGone(pb::EntityId {
                space: pb::IdSpace::Monster as i32,
                raw: 9,
            })),
        };
        assert_eq!(event_words(&gone), "monster 9 left");
        let blow = pb::Event {
            seq: 12,
            event: Some(E::AttackLanded(pb::AttackLanded {
                target: Some(pb::EntityId {
                    space: pb::IdSpace::Monster as i32,
                    raw: 7,
                }),
                damage: 40,
                critical: true,
            })),
        };
        assert_eq!(
            event_words(&blow),
            "a blow landed on monster 7: 40 damage (critical)"
        );
        assert_eq!(
            event_words(&pb::Event::default()),
            "an event this build has no word for"
        );
        assert_eq!(kind_words(pb::EntityKind::Npc as i32), "NPC");
        assert_eq!(kind_words(99), "body");
    }
}
