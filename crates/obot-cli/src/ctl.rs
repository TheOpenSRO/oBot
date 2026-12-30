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
    Travel(pb::TravelRequest),
}

fn travel(to: pb::travel_request::To) -> Ask {
    Ask::Travel(pb::TravelRequest {
        to: Some(to),
        hunt_radius: 0.0,
    })
}

/// A number of the game's X or Y.
fn map_number(what: &str, text: &str) -> Result<f32, String> {
    text.parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("goto takes the game's X and Y, not '{text}' for its {what}"))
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

/// The order to an NPC to open what it has.
fn open_npc(raw: i64, service: pb::NpcService) -> A {
    A::OpenNpc(pb::OpenNpc {
        npc: Some(player(raw)),
        service: service.into(),
    })
}

fn monster(raw: i64) -> pb::EntityId {
    pb::EntityId {
        space: pb::IdSpace::Monster.into(),
        raw,
    }
}

fn player(raw: i64) -> pb::EntityId {
    pb::EntityId {
        space: pb::IdSpace::Object.into(),
        raw,
    }
}

fn say(channel: pb::ChatChannel, to: Option<&str>, words: &[&str]) -> Result<Ask, String> {
    if words.is_empty() {
        return Err("a line needs its text".to_owned());
    }
    Ok(act(A::Say(pb::Say {
        channel: channel.into(),
        to: to.map(str::to_owned),
        text: words.join(" "),
    })))
}

/// The kind of party the words after `party form ID` ask for.
fn party_kind(words: &[&str]) -> Result<pb::PartyFlags, String> {
    let mut flags = pb::PartyFlags::default();
    for word in words {
        match *word {
            "exp" => flags.exp_share = true,
            "items" => flags.item_share = true,
            "open" => flags.anyone_invites = true,
            other => {
                return Err(format!(
                    "party form takes exp, items and open, not '{other}'"
                ))
            }
        }
    }
    Ok(flags)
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
            ["goto", "stop"] => Ok(travel(pb::travel_request::To::Stop(pb::StopTravel {}))),
            ["goto", "monster", name @ ..] if !name.is_empty() => {
                Ok(travel(pb::travel_request::To::Monster(name.join(" "))))
            }
            ["goto", "area", name @ ..] if !name.is_empty() => {
                Ok(travel(pb::travel_request::To::Area(name.join(" "))))
            }
            ["goto", x, y] => Ok(travel(pb::travel_request::To::Place(pb::MapPoint {
                x: map_number("X", x)?,
                y: map_number("Y", y)?,
            }))),
            ["goto", x, y, "hunt", radius] => {
                let radius = map_number("radius", radius)?;
                if radius <= 0.0 {
                    return Err("goto X Y hunt R takes a radius above 0".to_owned());
                }
                Ok(Ask::Travel(pb::TravelRequest {
                    to: Some(pb::travel_request::To::Place(pb::MapPoint {
                        x: map_number("X", x)?,
                        y: map_number("Y", y)?,
                    })),
                    hunt_radius: radius,
                }))
            }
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
            ["open", npc] | ["open", npc, "store"] => {
                Ok(act(open_npc(id("open", npc)?, pb::NpcService::Store)))
            }
            ["open", npc, "storage"] => {
                Ok(act(open_npc(id("open", npc)?, pb::NpcService::Storage)))
            }
            ["close"] => Ok(act(A::CloseNpc(pb::CloseNpc {}))),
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
            ["say", words @ ..] => say(pb::ChatChannel::All, None, words),
            ["whisper", to, words @ ..] => say(pb::ChatChannel::Whisper, Some(to), words),
            ["party", "say", words @ ..] => say(pb::ChatChannel::Party, None, words),
            ["party", "form", with, kind @ ..] => Ok(act(A::PartyForm(pb::PartyForm {
                player: Some(player(id("party form", with)?)),
                flags: Some(party_kind(kind)?),
            }))),
            ["party", "invite", who] => Ok(act(A::PartyInvite(player(id("party invite", who)?)))),
            ["party", "accept"] => Ok(act(A::PartyAnswer(pb::PartyAnswer { accept: true }))),
            ["party", "decline"] => Ok(act(A::PartyAnswer(pb::PartyAnswer { accept: false }))),
            ["party", "leave"] => Ok(act(A::PartyLeave(pb::PartyLeave {}))),
            ["party", "kick", who] => Ok(act(A::PartyKick(player(id("party kick", who)?)))),
            ["pet", "attack", pet, monster_id] => Ok(act(A::PetAttack(pb::PetOrder {
                pet: Some(player(id("pet attack", pet)?)),
                target: Some(monster(id("pet attack", monster_id)?)),
            }))),
            ["pet", "fetch", pet, item] => Ok(act(A::PetPick(pb::PetOrder {
                pet: Some(player(id("pet fetch", pet)?)),
                target: Some(pb::EntityId {
                    space: pb::IdSpace::GroundItem.into(),
                    raw: id("pet fetch", item)?,
                }),
            }))),
            ["pet", "follow", pet] => Ok(act(A::PetFollow(player(id("pet follow", pet)?)))),
            ["pet", "recall", pet] => Ok(act(A::PetRecall(player(id("pet recall", pet)?)))),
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
            let asked = words::action_words(&Some(request.clone()));
            client.act(request).await.map_err(refusal)?;
            println!("asked: {asked}");
        }
        Ask::Travel(request) => {
            let said = client.travel(request).await.map_err(refusal)?;
            println!("{}", said.into_inner().said);
        }
    }
    Ok(())
}

/// Asks one thing of a served bot.
pub(crate) fn ctl(args: &[String]) -> Result<(), String> {
    let mut addr = DEFAULT_LISTEN;
    let mut ca: Option<String> = None;
    let mut domain: Option<String> = None;
    let mut rest: &[String] = args;
    while let [flag, value, tail @ ..] = rest {
        match flag.as_str() {
            "--api" => addr = value.as_str(),
            "--tls-ca" => ca = Some(value.clone()),
            "--tls-domain" => domain = Some(value.clone()),
            _ => break,
        }
        rest = tail;
    }
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    let ask = Ask::parse(&words)?;
    let token = token()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("the API client could not be started: {e}"))?;
    runtime.block_on(async {
        let mut client = match &ca {
            Some(path) => {
                let pem = std::fs::read(path).map_err(|e| {
                    format!("the TLS certificate authority '{path}' could not be read: {e}")
                })?;
                obot_api::connect_tls(addr, &token, &pem, domain.as_deref()).await?
            }
            None => obot_api::connect(addr, &token).await?,
        };
        carry_out(ask, &mut client).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_chat_and_party_commands() {
        let said = |args: &[&str]| match Ask::parse(args) {
            Ok(Ask::Act(request)) => words::action_words(&Some(request)),
            other => format!("{other:?}"),
        };
        assert_eq!(said(&["say", "hello", "there"]), "say to all: hello there");
        assert_eq!(said(&["whisper", "Ann", "hi"]), "whisper to Ann: hi");
        assert_eq!(said(&["party", "say", "omw"]), "say to party: omw");
        assert_eq!(
            said(&["party", "form", "9", "exp", "open"]),
            "form a party with object 9 \
             (shared experience, items each their own, anyone invites)"
        );
        assert_eq!(
            said(&["party", "invite", "9"]),
            "invite object 9 to the party"
        );
        assert_eq!(said(&["party", "accept"]), "accept the invitation");
        assert_eq!(said(&["party", "decline"]), "decline the invitation");
        assert_eq!(said(&["party", "leave"]), "leave the party");
        assert_eq!(
            said(&["party", "kick", "9"]),
            "put object 9 out of the party"
        );
        assert_eq!(
            said(&["pet", "attack", "70", "9"]),
            "have object 70 attack monster 9"
        );
        assert_eq!(
            said(&["pet", "fetch", "70", "6"]),
            "have object 70 fetch ground item 6"
        );
        assert_eq!(said(&["pet", "follow", "70"]), "have object 70 follow");
        assert_eq!(said(&["pet", "recall", "70"]), "put object 70 away");
        for bad in [
            &["say"][..],
            &["whisper", "Ann"],
            &["party", "form", "9", "gold"],
            &["party", "invite", "Ann"],
            &["party"],
        ] {
            assert!(Ask::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reads_the_orders_to_go_somewhere() {
        use pb::travel_request::To;
        let to = |args: &[&str]| match Ask::parse(args) {
            Ok(Ask::Travel(request)) => request.to,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            to(&["goto", "6437", "-1029.5"]),
            Some(To::Place(pb::MapPoint {
                x: 6437.0,
                y: -1029.5
            }))
        );
        assert_eq!(
            to(&["goto", "monster", "Old", "Wolf"]),
            Some(To::Monster("Old Wolf".to_owned()))
        );
        assert_eq!(to(&["goto", "stop"]), Some(To::Stop(pb::StopTravel {})));
        assert_eq!(
            to(&["goto", "area", "Old", "Wolves"]),
            Some(To::Area("Old Wolves".to_owned()))
        );
        match Ask::parse(&["goto", "6437", "1029", "hunt", "30"]) {
            Ok(Ask::Travel(request)) => {
                assert_eq!(request.hunt_radius, 30.0);
                assert!(matches!(request.to, Some(To::Place(_))));
            }
            other => panic!("{other:?}"),
        }
        for bad in [
            &["goto"][..],
            &["goto", "monster"],
            &["goto", "area"],
            &["goto", "1"],
            &["goto", "x", "2"],
            &["goto", "1", "inf"],
            &["goto", "1", "2", "hunt", "0"],
            &["goto", "1", "2", "hunt"],
        ] {
            assert!(Ask::parse(bad).is_err(), "{bad:?}");
        }
    }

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
