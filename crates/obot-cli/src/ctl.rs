//! `obot ctl`: talk to a bot that `obot serve` runs, over its API.

use std::time::Duration;

use obot_api::pb;
use obot_api::pb::act_request::Action as A;
use obot_api::pb::event::Event as E;
use obot_api::{Client, DEFAULT_LISTEN};

use crate::serve::token;

/// What to ask of the bot.
#[derive(Debug, Clone, PartialEq)]
enum Ask {
    Status,
    Start,
    Stop,
    Inventory,
    Entities,
    /// Print what happens, for this long or until the bot ends.
    Watch(Option<Duration>),
    /// Walk to this x and z, at the height the character is at.
    Walk(f32, f32),
    Act(pb::ActRequest),
}

fn act(action: A) -> Ask {
    Ask::Act(pb::ActRequest {
        action: Some(action),
    })
}

fn id(what: &str, text: &str) -> Result<i64, String> {
    text.parse()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| format!("{what} takes an id, not '{text}'"))
}

fn count(what: &str, text: &str) -> Result<u32, String> {
    text.parse()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("{what} takes a quantity, not '{text}'"))
}

fn bag_slot(what: &str, text: &str) -> Result<u32, String> {
    text.parse()
        .map_err(|_| format!("{what} takes a slot, not '{text}'"))
}

fn monster(raw: i64) -> pb::EntityId {
    pb::EntityId {
        space: pb::IdSpace::Monster.into(),
        raw,
    }
}

impl Ask {
    fn parse(args: &[&str]) -> Result<Ask, String> {
        match args {
            ["status"] => Ok(Ask::Status),
            ["start"] => Ok(Ask::Start),
            ["stop"] => Ok(Ask::Stop),
            ["inventory"] => Ok(Ask::Inventory),
            ["entities"] => Ok(Ask::Entities),
            ["watch"] => Ok(Ask::Watch(None)),
            ["watch", seconds] => Ok(Ask::Watch(Some(crate::seconds("watch", seconds)?))),
            ["walk", point] => {
                let (x, z) = crate::offset("walk", point)?;
                Ok(Ask::Walk(x, z))
            }
            ["halt"] => Ok(act(A::StopWalking(pb::StopWalking {}))),
            ["attack", monster_id] => Ok(act(A::Attack(monster(id("attack", monster_id)?)))),
            ["pickup", item] => Ok(act(A::PickUp(pb::EntityId {
                space: pb::IdSpace::GroundItem.into(),
                raw: id("pickup", item)?,
            }))),
            ["use", slot] => Ok(act(A::UseItem(pb::UseItem {
                slot: slot
                    .parse()
                    .map_err(|_| format!("use takes a bag slot, not '{slot}'"))?,
            }))),
            ["skill", skill, monster_id] => Ok(act(A::UseSkill(pb::UseSkill {
                skill: id("skill", skill)?,
                target: Some(monster(id("skill", monster_id)?)),
            }))),
            ["cast", skill] => Ok(act(A::CastSkill(pb::CastSkill {
                skill: id("cast", skill)?,
            }))),
            ["learn", skill] => Ok(act(A::LearnSkill(pb::LearnSkill {
                skill: id("learn", skill)?,
            }))),
            ["buy", item, quantity] => Ok(act(A::Buy(pb::Buy {
                item_id: id("buy", item)?,
                quantity: count("buy", quantity)?,
            }))),
            ["sell", slot, quantity] => Ok(act(A::Sell(pb::Sell {
                slot: bag_slot("sell", slot)?,
                quantity: count("sell", quantity)?,
            }))),
            ["repair"] => Ok(act(A::RepairAll(pb::RepairAll {}))),
            ["deposit", slot, quantity] => Ok(act(A::Deposit(pb::Deposit {
                slot: bag_slot("deposit", slot)?,
                quantity: count("deposit", quantity)?,
            }))),
            ["withdraw", slot, quantity] => Ok(act(A::Withdraw(pb::Withdraw {
                slot: bag_slot("withdraw", slot)?,
                quantity: count("withdraw", quantity)?,
            }))),
            ["revive"] => Ok(act(A::Revive(pb::Revive {
                at_present_point: false,
            }))),
            ["revive", "here"] => Ok(act(A::Revive(pb::Revive {
                at_present_point: true,
            }))),
            [] => Err("ctl needs a command".to_owned()),
            [other, ..] => Err(format!(
                "ctl has no command '{other}', or it takes other values"
            )),
        }
    }
}

/// The API's refusal, in words.
fn refusal(status: tonic::Status) -> String {
    format!(
        "the bot's API answered {:?}: {}",
        status.code(),
        status.message()
    )
}

fn point(p: &Option<pb::Position>) -> String {
    match p {
        Some(p) => format!("{:.1}, {:.1}, {:.1}", p.x, p.y, p.z),
        None => "unknown".to_owned(),
    }
}

fn gauge(g: &Option<pb::Gauge>) -> String {
    match g {
        Some(g) => format!("{}/{}", g.current, g.max),
        None => "unknown".to_owned(),
    }
}

fn id_words(id: &Option<pb::EntityId>) -> String {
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

fn status_words(s: &pb::Status) -> String {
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

fn entity_words(e: &pb::Entity) -> String {
    let kind = match pb::EntityKind::try_from(e.kind) {
        Ok(pb::EntityKind::Player) => "player",
        Ok(pb::EntityKind::Monster) => "monster",
        Ok(pb::EntityKind::Npc) => "NPC",
        Ok(pb::EntityKind::GroundItem) => "item",
        Ok(pb::EntityKind::Cos) => "pet or transport",
        _ => "body",
    };
    let mut words = format!("{kind}, {}", id_words(&e.id));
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

fn action_words(request: &Option<pb::ActRequest>) -> String {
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

fn event_words(event: &pb::Event) -> String {
    let words = match &event.event {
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
    };
    format!("{} {words}", event.seq)
}

async fn carry_out(ask: Ask, client: &mut Client) -> Result<(), String> {
    match ask {
        Ask::Status => {
            let status = client.get_status(pb::GetStatusRequest {}).await;
            println!("{}", status_words(status.map_err(refusal)?.get_ref()));
        }
        Ask::Start => {
            let status = client.start(pb::StartRequest {}).await;
            println!("{}", status_words(status.map_err(refusal)?.get_ref()));
        }
        Ask::Stop => {
            let status = client.stop(pb::StopRequest {}).await;
            println!("{}", status_words(status.map_err(refusal)?.get_ref()));
        }
        Ask::Inventory => {
            let bag = client.get_inventory(pb::GetInventoryRequest {}).await;
            let bag = bag.map_err(refusal)?.into_inner();
            println!("the bag holds {} stack(s)", bag.slots.len());
            for slot in &bag.slots {
                println!(
                    "  slot {}: {} of item {}",
                    slot.slot, slot.quantity, slot.item_id
                );
            }
        }
        Ask::Entities => {
            let bodies = client.list_entities(pb::ListEntitiesRequest {}).await;
            let bodies = bodies.map_err(refusal)?.into_inner();
            println!("{} body(ies) in view", bodies.entities.len());
            for entity in &bodies.entities {
                println!("  {}", entity_words(entity));
            }
        }
        Ask::Watch(span) => {
            let events = client.watch_events(pb::WatchEventsRequest {}).await;
            let mut events = events.map_err(refusal)?.into_inner();
            let watching = async {
                // The watch ends when the bot does.
                while let Ok(Some(event)) = events.message().await {
                    println!("{}", event_words(&event));
                }
            };
            match span {
                Some(span) => {
                    let _ = tokio::time::timeout(span, watching).await;
                }
                None => watching.await,
            }
        }
        Ask::Walk(x, z) => {
            let status = client.get_status(pb::GetStatusRequest {}).await;
            let at = status
                .map_err(refusal)?
                .into_inner()
                .position
                .ok_or("the bot does not know where the character is")?;
            let to = pb::Position { x, y: at.y, z };
            let request = pb::ActRequest {
                action: Some(A::MoveTo(to)),
            };
            client.act(request).await.map_err(refusal)?;
            println!("asked: walk to {}", point(&Some(to)));
        }
        Ask::Act(request) => {
            let words = action_words(&Some(request));
            client.act(request).await.map_err(refusal)?;
            println!("asked: {words}");
        }
    }
    Ok(())
}

/// Asks one thing of a served bot.
pub(crate) fn ctl(args: &[String]) -> Result<(), String> {
    let (addr, rest) = match args {
        [flag, addr, rest @ ..] if flag == "--api" => (addr.as_str(), rest),
        rest => (DEFAULT_LISTEN, rest),
    };
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    let ask = Ask::parse(&words)?;
    let token = token()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("the API client could not be started: {e}"))?;
    runtime.block_on(async {
        let mut client = obot_api::connect(addr, &token).await?;
        carry_out(ask, &mut client).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_its_commands() {
        assert_eq!(Ask::parse(&["status"]), Ok(Ask::Status));
        assert_eq!(Ask::parse(&["watch"]), Ok(Ask::Watch(None)));
        assert_eq!(
            Ask::parse(&["watch", "5"]),
            Ok(Ask::Watch(Some(Duration::from_secs(5))))
        );
        assert_eq!(
            Ask::parse(&["walk", "-200,-880"]),
            Ok(Ask::Walk(-200.0, -880.0))
        );
        assert_eq!(
            Ask::parse(&["skill", "3", "7"]),
            Ok(act(A::UseSkill(pb::UseSkill {
                skill: 3,
                target: Some(monster(7)),
            })))
        );
        assert_eq!(
            Ask::parse(&["use", "0"]),
            Ok(act(A::UseItem(pb::UseItem { slot: 0 })))
        );
        for bad in [
            &[][..],
            &["status", "now"],
            &["dance"],
            &["cast"],
            &["cast", "0"],
            &["cast", "x"],
            &["use", "-1"],
            &["walk", "5"],
            &["skill", "3"],
        ] {
            assert!(Ask::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn words_an_event() {
        let event = pb::Event {
            seq: 12,
            event: Some(E::AttackLanded(pb::AttackLanded {
                target: Some(monster(7)),
                damage: 40,
                critical: true,
            })),
        };
        assert_eq!(
            event_words(&event),
            "12 a blow landed on monster 7: 40 damage (critical)"
        );
    }
}
