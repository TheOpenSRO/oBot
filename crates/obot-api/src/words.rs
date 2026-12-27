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

/// A chat channel's name.
pub fn channel_words(channel: i32) -> &'static str {
    match pb::ChatChannel::try_from(channel) {
        Ok(pb::ChatChannel::All) => "all",
        Ok(pb::ChatChannel::Whisper) => "whisper",
        Ok(pb::ChatChannel::GameMaster) => "game master",
        Ok(pb::ChatChannel::Party) => "party",
        Ok(pb::ChatChannel::Guild) => "guild",
        Ok(pb::ChatChannel::Global) => "global",
        Ok(pb::ChatChannel::Notice) => "notice",
        Ok(pb::ChatChannel::Stall) => "stall",
        Ok(pb::ChatChannel::Union) => "union",
        Ok(pb::ChatChannel::Academy) => "academy",
        _ => "chat",
    }
}

/// A party's kind in words.
pub fn flags_words(flags: &Option<pb::PartyFlags>) -> String {
    let flags = flags.unwrap_or_default();
    let mut words = if flags.exp_share {
        "shared experience".to_owned()
    } else {
        "experience each their own".to_owned()
    };
    words += if flags.item_share {
        ", shared items"
    } else {
        ", items each their own"
    };
    if flags.anyone_invites {
        words += ", anyone invites";
    }
    words
}

/// A party member in words.
pub fn member_words(member: &pb::PartyMember) -> String {
    let mut words = member.name.clone();
    if let Some(level) = member.level {
        words += &format!(", level {level}");
    }
    if let Some(tenths) = member.health_tenths {
        words += &format!(", HP {}%", tenths * 10);
    }
    if let Some(tenths) = member.mana_tenths {
        words += &format!(", MP {}%", tenths * 10);
    }
    if let Some(guild) = &member.guild {
        words += &format!(", of '{guild}'");
    }
    words
}

/// A pet in words.
pub fn pet_words(pet: &pb::Pet) -> String {
    let kind = match pb::PetKind::try_from(pet.kind) {
        Ok(pb::PetKind::Ride) => "ride",
        Ok(pb::PetKind::Transport) => "transport",
        Ok(pb::PetKind::Fighter) => "fighting pet",
        Ok(pb::PetKind::Picker) => "picking pet",
        Ok(pb::PetKind::Soldier) => "guild soldier",
        _ => "pet",
    };
    let mut words = match &pet.name {
        Some(name) => format!("{kind} '{name}'"),
        None => kind.to_owned(),
    };
    words += &format!(" ({})", id_words(&pet.id));
    if let Some(level) = pet.level {
        words += &format!(", level {level}");
    }
    words += &format!(", HP {}", pet.health);
    words
}

/// An invitation to a party in words.
pub fn invitation_words(invitation: &pb::PartyInvitation) -> String {
    format!(
        "{} invites the character to {} ({})",
        id_words(&invitation.by),
        if invitation.join {
            "join their party"
        } else {
            "form a party"
        },
        flags_words(&invitation.flags)
    )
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
    if let Some(party) = &s.party {
        let members: Vec<String> = party.members.iter().map(member_words).collect();
        words += &format!(
            "; in a party of {} ({}): {}",
            party.members.len(),
            flags_words(&party.flags),
            members.join("; ")
        );
    }
    if let Some(invitation) = &s.invitation {
        words += &format!("; {}", invitation_words(invitation));
    }
    for pet in &s.pets {
        words += &format!("; {} is out", pet_words(pet));
    }
    if !s.travel.is_empty() {
        words += &format!("; going somewhere: {}", s.travel);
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

fn service_words(service: i32) -> &'static str {
    match pb::NpcService::try_from(service) {
        Ok(pb::NpcService::Storage) => "storage",
        _ => "store",
    }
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
        Some(A::OpenNpc(open)) => format!(
            "have {} open its {}",
            id_words(&open.npc),
            service_words(open.service)
        ),
        Some(A::CloseNpc(_)) => "leave the NPC".to_owned(),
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
        Some(A::Say(say)) => match &say.to {
            Some(to) => format!("whisper to {to}: {}", say.text),
            None => format!("say to {}: {}", channel_words(say.channel), say.text),
        },
        Some(A::PartyForm(form)) => format!(
            "form a party with {} ({})",
            id_words(&form.player),
            flags_words(&form.flags)
        ),
        Some(A::PartyInvite(who)) => format!("invite {} to the party", id_words(&Some(*who))),
        Some(A::PartyAnswer(answer)) if answer.accept => "accept the invitation".to_owned(),
        Some(A::PartyAnswer(_)) => "decline the invitation".to_owned(),
        Some(A::PartyLeave(_)) => "leave the party".to_owned(),
        Some(A::PetAttack(order)) => format!(
            "have {} attack {}",
            id_words(&order.pet),
            id_words(&order.target)
        ),
        Some(A::PetPick(order)) => format!(
            "have {} fetch {}",
            id_words(&order.pet),
            id_words(&order.target)
        ),
        Some(A::PetFollow(pet)) => format!("have {} follow", id_words(&Some(*pet))),
        Some(A::PetRecall(pet)) => format!("put {} away", id_words(&Some(*pet))),
        Some(A::PartyKick(member)) => {
            format!("put {} out of the party", id_words(&Some(*member)))
        }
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
        Some(E::Alert(alert)) => format!("alert: {}", alert.text),
        Some(E::ExpGained(got)) => format!("earned {} experience", got.exp),
        Some(E::EntityRank(rank)) => format!(
            "{} is of rank {}, level {}{}",
            id_words(&rank.id),
            rank.rank,
            rank.level,
            if rank.party { " (party)" } else { "" }
        ),
        Some(E::Struck(blow)) => format!(
            "{} struck the character: {} damage",
            id_words(&blow.by),
            blow.damage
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
        Some(E::NpcOpened(open)) => format!(
            "{} opened its {}",
            id_words(&open.npc),
            service_words(open.service)
        ),
        Some(E::NpcRefused(no)) => format!("{} did not open: {}", id_words(&no.npc), no.reason),
        Some(E::NpcClosed(_)) => "left the NPC".to_owned(),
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
        Some(E::Chat(line)) => match &line.sender {
            Some(from) => format!("[{}] {from}: {}", channel_words(line.channel), line.text),
            None => format!("[{}] {}", channel_words(line.channel), line.text),
        },
        Some(E::ChatSent(sent)) => {
            let text = sent.text.as_deref().unwrap_or("a line");
            match &sent.to {
                Some(to) => format!("[{}] to {to}: {text}", channel_words(sent.channel)),
                None => format!("[{}] said: {text}", channel_words(sent.channel)),
            }
        }
        Some(E::ChatRefused(no)) => format!(
            "the line to {} was refused: {}",
            channel_words(no.channel),
            no.reason
        ),
        Some(E::PartyInvited(invitation)) => invitation_words(invitation),
        Some(E::PartyRefused(no)) => format!("the party refused: {}", no.reason),
        Some(E::PetPicked(got)) => {
            format!("{} fetched {}", id_words(&got.pet), id_words(&got.item))
        }
        Some(E::PetRefused(no)) => format!("an order for a pet was refused: {}", no.reason),
        Some(E::ActionSent(sent)) => {
            format!("{}: {}", sent.behaviour, action_words(&sent.action))
        }
        None => "an event this build has no word for".to_owned(),
    }
}

/// What a refusal by the API says.
#[cfg(feature = "rpc")]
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
        let chat = |event| {
            event_words(&pb::Event {
                seq: 1,
                event: Some(event),
            })
        };
        assert_eq!(
            chat(E::Chat(pb::Chat {
                channel: pb::ChatChannel::Whisper as i32,
                sender: Some("Ann".to_owned()),
                text: "party?".to_owned(),
            })),
            "[whisper] Ann: party?"
        );
        assert_eq!(
            chat(E::Chat(pb::Chat {
                channel: pb::ChatChannel::Notice as i32,
                sender: None,
                text: "restart at noon".to_owned(),
            })),
            "[notice] restart at noon"
        );
        let flags = Some(pb::PartyFlags {
            exp_share: true,
            item_share: false,
            anyone_invites: true,
        });
        let ann = pb::EntityId {
            space: pb::IdSpace::Object as i32,
            raw: 9,
        };
        assert_eq!(
            chat(E::PartyInvited(pb::PartyInvitation {
                by: Some(ann),
                join: true,
                flags,
            })),
            "object 9 invites the character to join their party \
             (shared experience, items each their own, anyone invites)"
        );
        let with_party = pb::Status {
            party: Some(pb::Party {
                id: 3,
                leader: Some(ann),
                flags,
                members: vec![pb::PartyMember {
                    id: Some(ann),
                    name: "Ann".to_owned(),
                    level: Some(30),
                    health_tenths: Some(8),
                    mana_tenths: None,
                    guild: Some("Owls".to_owned()),
                }],
            }),
            ..pb::Status::default()
        };
        assert!(
            status_words(&with_party).ends_with(
                "; in a party of 1 (shared experience, items each their own, anyone invites): \
                 Ann, level 30, HP 80%, of 'Owls'"
            ),
            "{}",
            status_words(&with_party)
        );
        let fang = pb::Pet {
            id: Some(pb::EntityId {
                space: pb::IdSpace::Object as i32,
                raw: 70,
            }),
            kind: pb::PetKind::Fighter as i32,
            name: Some("Fang".to_owned()),
            health: 300,
            level: Some(7),
            item_slot: Some(3),
        };
        assert_eq!(
            pet_words(&fang),
            "fighting pet 'Fang' (object 70), level 7, HP 300"
        );
        assert_eq!(
            action_words(&Some(pb::ActRequest {
                action: Some(A::Say(pb::Say {
                    channel: pb::ChatChannel::Party as i32,
                    to: None,
                    text: "omw".to_owned(),
                })),
            })),
            "say to party: omw"
        );
        assert_eq!(kind_words(99), "body");
    }
}
