//! `obot ctl`: talk to a bot that `obot serve` runs, over its API.

use std::time::Duration;

use obot_api::pb;
use obot_api::pb::act_request::Action as A;
use obot_api::words;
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
    words::refusal_words(&status)
}

async fn carry_out(ask: Ask, client: &mut Client) -> Result<(), String> {
    match ask {
        Ask::Status => {
            let status = client.get_status(pb::GetStatusRequest {}).await;
            println!(
                "{}",
                words::status_words(status.map_err(refusal)?.get_ref())
            );
        }
        Ask::Start => {
            let status = client.start(pb::StartRequest {}).await;
            println!(
                "{}",
                words::status_words(status.map_err(refusal)?.get_ref())
            );
        }
        Ask::Stop => {
            let status = client.stop(pb::StopRequest {}).await;
            println!(
                "{}",
                words::status_words(status.map_err(refusal)?.get_ref())
            );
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
                println!("  {}", words::entity_words(entity));
            }
        }
        Ask::Watch(span) => {
            let events = client.watch_events(pb::WatchEventsRequest {}).await;
            let mut events = events.map_err(refusal)?.into_inner();
            let watching = async {
                // The watch ends when the bot does.
                while let Ok(Some(event)) = events.message().await {
                    println!("{} {}", event.seq, words::event_words(&event));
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
            println!("asked: walk to {}", words::point(&Some(to)));
        }
        Ask::Act(request) => {
            let asked = words::action_words(&Some(request));
            client.act(request).await.map_err(refusal)?;
            println!("asked: {asked}");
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
}
