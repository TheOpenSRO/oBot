//! Between the engine's types and the schema's.

use std::time::Duration;

use obot_core::{
    Action, Buff, ChatChannel, Entity, EntityId, EntityKind, GameEvent, Gauge, GroundItem, IdSpace,
    Invitation, NpcService, Party, PartyFlags, Pet, PetKind, PickUpRefusal, Position,
    RepairRefusal, RunState, World,
};

use crate::pb;

/// A position, in the schema.
pub fn position(p: Position) -> pb::Position {
    pb::Position {
        x: p.x,
        y: p.y,
        z: p.z,
    }
}

/// A position from the schema. Its numbers must be finite.
pub fn position_from(p: &pb::Position) -> Result<Position, String> {
    if p.x.is_finite() && p.y.is_finite() && p.z.is_finite() {
        Ok(Position {
            x: p.x,
            y: p.y,
            z: p.z,
        })
    } else {
        Err("a position needs finite numbers".to_owned())
    }
}

/// A gauge, in the schema.
pub fn gauge(g: Gauge) -> pb::Gauge {
    pb::Gauge {
        current: g.current,
        max: g.max,
    }
}

/// An id, in the schema.
pub fn entity_id(id: EntityId) -> pb::EntityId {
    let space = match id.space {
        IdSpace::Object => pb::IdSpace::Object,
        IdSpace::Monster => pb::IdSpace::Monster,
        IdSpace::GroundItem => pb::IdSpace::GroundItem,
        // A numbering this build of the API has no word for.
        _ => pb::IdSpace::Unspecified,
    };
    pb::EntityId {
        space: space.into(),
        raw: id.raw,
    }
}

/// An id from the schema. It must say which numbering it belongs to.
pub fn entity_id_from(id: &pb::EntityId) -> Result<EntityId, String> {
    match pb::IdSpace::try_from(id.space) {
        Ok(pb::IdSpace::Object) => Ok(EntityId::object(id.raw)),
        Ok(pb::IdSpace::Monster) => Ok(EntityId::monster(id.raw)),
        Ok(pb::IdSpace::GroundItem) => Ok(EntityId::ground_item(id.raw)),
        _ => Err("an id needs its space".to_owned()),
    }
}

fn kind(kind: EntityKind) -> pb::EntityKind {
    match kind {
        EntityKind::Player => pb::EntityKind::Player,
        EntityKind::Monster => pb::EntityKind::Monster,
        EntityKind::Npc => pb::EntityKind::Npc,
        EntityKind::Cos => pb::EntityKind::Cos,
        EntityKind::GroundItem => pb::EntityKind::GroundItem,
        _ => pb::EntityKind::Unspecified,
    }
}

fn ground_item(item: GroundItem) -> pb::GroundItem {
    pb::GroundItem {
        item_id: item.item_id,
        quantity: item.quantity,
        gold: item.gold,
        owner: item.owner,
    }
}

/// A body in view, in the schema.
pub fn entity(e: &Entity) -> pb::Entity {
    pb::Entity {
        id: Some(entity_id(e.id)),
        kind: kind(e.kind).into(),
        name: e.name.clone(),
        position: Some(position(e.position)),
        destination: e.destination.map(position),
        health: e.health.map(gauge),
        speed: e.speed,
        alive: e.alive,
        item: e.item.map(ground_item),
    }
}

/// A chat channel as the schema has it.
pub fn chat_channel(channel: ChatChannel) -> pb::ChatChannel {
    match channel {
        ChatChannel::All => pb::ChatChannel::All,
        ChatChannel::Whisper => pb::ChatChannel::Whisper,
        ChatChannel::GameMaster => pb::ChatChannel::GameMaster,
        ChatChannel::Party => pb::ChatChannel::Party,
        ChatChannel::Guild => pb::ChatChannel::Guild,
        ChatChannel::Global => pb::ChatChannel::Global,
        ChatChannel::Notice => pb::ChatChannel::Notice,
        ChatChannel::Stall => pb::ChatChannel::Stall,
        ChatChannel::Union => pb::ChatChannel::Union,
        ChatChannel::Academy => pb::ChatChannel::Academy,
        ChatChannel::Other(_) => pb::ChatChannel::Unspecified,
    }
}

/// A chat channel from the schema.
pub fn chat_channel_from(channel: i32) -> Result<ChatChannel, String> {
    Ok(match pb::ChatChannel::try_from(channel) {
        Ok(pb::ChatChannel::All) => ChatChannel::All,
        Ok(pb::ChatChannel::Whisper) => ChatChannel::Whisper,
        Ok(pb::ChatChannel::GameMaster) => ChatChannel::GameMaster,
        Ok(pb::ChatChannel::Party) => ChatChannel::Party,
        Ok(pb::ChatChannel::Guild) => ChatChannel::Guild,
        Ok(pb::ChatChannel::Global) => ChatChannel::Global,
        Ok(pb::ChatChannel::Notice) => ChatChannel::Notice,
        Ok(pb::ChatChannel::Stall) => ChatChannel::Stall,
        Ok(pb::ChatChannel::Union) => ChatChannel::Union,
        Ok(pb::ChatChannel::Academy) => ChatChannel::Academy,
        _ => return Err("a line needs its channel".to_owned()),
    })
}

/// A party's kind as the schema has it.
pub fn party_flags(flags: PartyFlags) -> pb::PartyFlags {
    pb::PartyFlags {
        exp_share: flags.exp_share,
        item_share: flags.item_share,
        anyone_invites: flags.anyone_invites,
    }
}

fn party_flags_from(flags: Option<&pb::PartyFlags>) -> PartyFlags {
    flags.map_or_else(PartyFlags::default, |flags| PartyFlags {
        exp_share: flags.exp_share,
        item_share: flags.item_share,
        anyone_invites: flags.anyone_invites,
    })
}

/// A party as the schema has it.
pub fn party(party: &Party) -> pb::Party {
    pb::Party {
        id: party.id,
        leader: Some(entity_id(party.leader)),
        flags: Some(party_flags(party.flags)),
        members: party
            .members
            .iter()
            .map(|m| pb::PartyMember {
                id: Some(entity_id(m.id)),
                name: m.name.clone(),
                level: m.level,
                health_tenths: m.health_tenths.map(u32::from),
                mana_tenths: m.mana_tenths.map(u32::from),
                guild: m.guild.clone(),
            })
            .collect(),
    }
}

/// A pet as the schema has it.
pub fn pet(pet: &Pet) -> pb::Pet {
    let kind = match pet.kind {
        PetKind::Ride => pb::PetKind::Ride,
        PetKind::Transport => pb::PetKind::Transport,
        PetKind::Fighter => pb::PetKind::Fighter,
        PetKind::Picker => pb::PetKind::Picker,
        PetKind::Soldier => pb::PetKind::Soldier,
        PetKind::Unknown => pb::PetKind::Unspecified,
    };
    pb::Pet {
        id: Some(entity_id(pet.id)),
        kind: kind.into(),
        name: pet.name.clone(),
        health: pet.health,
        level: pet.level,
        item_slot: pet.item_slot.map(u32::from),
    }
}

/// An invitation to a party as the schema has it.
pub fn invitation(invitation: Invitation) -> pb::PartyInvitation {
    pb::PartyInvitation {
        by: Some(entity_id(invitation.by)),
        join: invitation.join,
        flags: Some(party_flags(invitation.flags)),
    }
}

/// A buff, in the schema. `now` is the time of the bot's clock.
pub fn buff(b: Buff, now: Duration) -> pb::Buff {
    pb::Buff {
        skill: b.skill,
        token: b.token,
        remaining_seconds: b.ends_at.map(|end| end.saturating_sub(now).as_secs_f32()),
    }
}

/// What the bot and its character are, in the schema.
pub fn status(world: &World, state: RunState, behaviours: &[&str], now: Duration) -> pb::Status {
    let state = match state {
        RunState::Stopped => pb::RunState::Stopped,
        RunState::Running => pb::RunState::Running,
    };
    pb::Status {
        state: state.into(),
        connected: world.connected(),
        in_world: world.in_world(),
        zone: world.zone().to_owned(),
        frame: world.frame().to_owned(),
        me: world.me().map(entity_id),
        position: world.position().map(position),
        destination: world.destination().map(position),
        health: world.health().map(gauge),
        mana: world.mana().map(gauge),
        gold: world.gold(),
        level: world.level(),
        speed: world.speed(),
        skill_points: world.skill_points(),
        skills: world.skills().collect(),
        buffs: world.buffs().map(|b| buff(b, now)).collect(),
        behaviours: behaviours.iter().map(|name| (*name).to_owned()).collect(),
        party: world.party().map(party),
        invitation: world.invitation().map(invitation),
        pets: world.pets().map(pet).collect(),
        travel: String::new(),
    }
}

/// Where the character is sent by [`crate::pb::TravelRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum Destination {
    /// The game's X and Y.
    Place {
        /// The X.
        x: f32,
        /// The Y.
        y: f32,
    },
    /// Where a kind of monster lives, by its name.
    Monster(String),
    /// The game's X and Y, to hunt there within the radius, in the
    /// minimap's units.
    Hunt {
        /// The X.
        x: f32,
        /// The Y.
        y: f32,
        /// The radius.
        radius: f32,
    },
    /// One of the profile's hunting areas, by its name.
    Area(String),
    /// Nowhere: stop going.
    Stop,
}

/// An order to go somewhere, from the schema.
pub fn destination_from(request: &pb::TravelRequest) -> Result<Destination, String> {
    use pb::travel_request::To;
    match &request.to {
        Some(To::Place(p)) if p.x.is_finite() && p.y.is_finite() => {
            let radius = request.hunt_radius;
            if !radius.is_finite() || radius < 0.0 {
                return Err("a hunting radius is a finite number, 0 or more".to_owned());
            }
            Ok(if radius > 0.0 {
                Destination::Hunt {
                    x: p.x,
                    y: p.y,
                    radius,
                }
            } else {
                Destination::Place { x: p.x, y: p.y }
            })
        }
        Some(To::Area(name)) if !name.trim().is_empty() => {
            Ok(Destination::Area(name.trim().to_owned()))
        }
        Some(To::Area(_)) => Err("an area needs its name".to_owned()),
        Some(To::Place(_)) => Err("a place needs a finite X and Y".to_owned()),
        Some(To::Monster(name)) if !name.trim().is_empty() => {
            Ok(Destination::Monster(name.trim().to_owned()))
        }
        Some(To::Monster(_)) => Err("a monster needs its name".to_owned()),
        Some(To::Stop(_)) => Ok(Destination::Stop),
        None => Err("say where to go, or to stop".to_owned()),
    }
}

/// The character's bag, in the schema.
pub fn inventory(world: &World) -> pb::Inventory {
    pb::Inventory {
        slots: world
            .inventory()
            .map(|(slot, stack)| pb::InventorySlot {
                slot: u32::from(slot),
                item_id: stack.item_id,
                quantity: stack.quantity,
            })
            .collect(),
    }
}

/// An action, in the schema. `None` for an action this build of the API
/// has no word for.
pub fn action(action: &Action) -> Option<pb::ActRequest> {
    use pb::act_request::Action as A;
    let action = match *action {
        Action::MoveTo(to) => A::MoveTo(position(to)),
        Action::Stop => A::StopWalking(pb::StopWalking {}),
        Action::Attack(id) => A::Attack(entity_id(id)),
        Action::PickUp(id) => A::PickUp(entity_id(id)),
        Action::UseItem { slot } => A::UseItem(pb::UseItem {
            slot: u32::from(slot),
        }),
        Action::UseSkill { skill, target } => A::UseSkill(pb::UseSkill {
            skill,
            target: Some(entity_id(target)),
        }),
        Action::CastSkill { skill } => A::CastSkill(pb::CastSkill { skill }),
        Action::LearnSkill { skill } => A::LearnSkill(pb::LearnSkill { skill }),
        Action::OpenNpc { npc, service } => A::OpenNpc(pb::OpenNpc {
            npc: Some(entity_id(npc)),
            service: npc_service(service).into(),
        }),
        Action::CloseNpc => A::CloseNpc(pb::CloseNpc {}),
        Action::Buy { item, quantity } => A::Buy(pb::Buy {
            item_id: item,
            quantity,
        }),
        Action::Sell { slot, quantity } => A::Sell(pb::Sell {
            slot: u32::from(slot),
            quantity,
        }),
        Action::RepairAll => A::RepairAll(pb::RepairAll {}),
        Action::Deposit { slot, quantity } => A::Deposit(pb::Deposit {
            slot: u32::from(slot),
            quantity,
        }),
        Action::Withdraw { slot, quantity } => A::Withdraw(pb::Withdraw {
            slot: u32::from(slot),
            quantity,
        }),
        Action::Revive { at_present_point } => A::Revive(pb::Revive { at_present_point }),
        Action::Say {
            channel,
            ref to,
            ref text,
        } => A::Say(pb::Say {
            channel: chat_channel(channel).into(),
            to: to.clone(),
            text: text.clone(),
        }),
        Action::PartyForm { with, flags } => A::PartyForm(pb::PartyForm {
            player: Some(entity_id(with)),
            flags: Some(party_flags(flags)),
        }),
        Action::PartyInvite { who } => A::PartyInvite(entity_id(who)),
        Action::PartyAnswer { accept } => A::PartyAnswer(pb::PartyAnswer { accept }),
        Action::PartyLeave => A::PartyLeave(pb::PartyLeave {}),
        Action::PartyKick { member } => A::PartyKick(entity_id(member)),
        Action::PetAttack { pet, target } => A::PetAttack(pb::PetOrder {
            pet: Some(entity_id(pet)),
            target: Some(entity_id(target)),
        }),
        Action::PetPick { pet, item } => A::PetPick(pb::PetOrder {
            pet: Some(entity_id(pet)),
            target: Some(entity_id(item)),
        }),
        Action::PetFollow { pet } => A::PetFollow(entity_id(pet)),
        Action::PetRecall { pet } => A::PetRecall(entity_id(pet)),
        _ => return None,
    };
    Some(pb::ActRequest {
        action: Some(action),
    })
}

/// An action from the schema, checked.
pub fn action_from(request: &pb::ActRequest) -> Result<Action, String> {
    use pb::act_request::Action as A;
    let skill_id = |skill: i64| {
        if skill > 0 {
            Ok(skill)
        } else {
            Err("a skill needs its id".to_owned())
        }
    };
    let slot = |slot: u32| u8::try_from(slot).map_err(|_| "there is no such slot".to_owned());
    let some = |quantity: u32| {
        if quantity > 0 {
            Ok(quantity)
        } else {
            Err("a quantity of none".to_owned())
        }
    };
    match request.action.as_ref().ok_or("no action was given")? {
        A::MoveTo(to) => Ok(Action::MoveTo(position_from(to)?)),
        A::StopWalking(_) => Ok(Action::Stop),
        A::Attack(id) => Ok(Action::Attack(entity_id_from(id)?)),
        A::PickUp(id) => Ok(Action::PickUp(entity_id_from(id)?)),
        A::UseItem(item) => Ok(Action::UseItem {
            slot: u8::try_from(item.slot).map_err(|_| "there is no such bag slot")?,
        }),
        A::UseSkill(used) => Ok(Action::UseSkill {
            skill: skill_id(used.skill)?,
            target: entity_id_from(used.target.as_ref().ok_or("the skill needs a target")?)?,
        }),
        A::CastSkill(cast) => Ok(Action::CastSkill {
            skill: skill_id(cast.skill)?,
        }),
        A::LearnSkill(learn) => Ok(Action::LearnSkill {
            skill: skill_id(learn.skill)?,
        }),
        A::OpenNpc(open) => Ok(Action::OpenNpc {
            npc: entity_id_from(open.npc.as_ref().ok_or("which NPC was not said")?)?,
            service: match pb::NpcService::try_from(open.service) {
                Ok(pb::NpcService::Store) => NpcService::Store,
                Ok(pb::NpcService::Storage) => NpcService::Storage,
                _ => return Err("an NPC opens its store or the storage".to_owned()),
            },
        }),
        A::CloseNpc(_) => Ok(Action::CloseNpc),
        A::Buy(buy) if buy.item_id > 0 => Ok(Action::Buy {
            item: buy.item_id,
            quantity: some(buy.quantity)?,
        }),
        A::Buy(_) => Err("a buy needs the item's id".to_owned()),
        A::Sell(sell) => Ok(Action::Sell {
            slot: slot(sell.slot)?,
            quantity: some(sell.quantity)?,
        }),
        A::RepairAll(_) => Ok(Action::RepairAll),
        A::Deposit(moved) => Ok(Action::Deposit {
            slot: slot(moved.slot)?,
            quantity: some(moved.quantity)?,
        }),
        A::Withdraw(moved) => Ok(Action::Withdraw {
            slot: slot(moved.slot)?,
            quantity: some(moved.quantity)?,
        }),
        A::Revive(revive) => Ok(Action::Revive {
            at_present_point: revive.at_present_point,
        }),
        A::Say(say) => {
            let channel = chat_channel_from(say.channel)?;
            if say.text.is_empty() {
                return Err("a line needs its text".to_owned());
            }
            let to = say.to.clone().filter(|to| !to.is_empty());
            if channel == ChatChannel::Whisper && to.is_none() {
                return Err("a whisper needs the name of its receiver".to_owned());
            }
            Ok(Action::Say {
                channel,
                to,
                text: say.text.clone(),
            })
        }
        A::PartyForm(form) => Ok(Action::PartyForm {
            with: entity_id_from(
                form.player
                    .as_ref()
                    .ok_or("a party needs a second player")?,
            )?,
            flags: party_flags_from(form.flags.as_ref()),
        }),
        A::PartyInvite(who) => Ok(Action::PartyInvite {
            who: entity_id_from(who)?,
        }),
        A::PartyAnswer(answer) => Ok(Action::PartyAnswer {
            accept: answer.accept,
        }),
        A::PartyLeave(_) => Ok(Action::PartyLeave),
        A::PartyKick(member) => Ok(Action::PartyKick {
            member: entity_id_from(member)?,
        }),
        A::PetAttack(order) => Ok(Action::PetAttack {
            pet: entity_id_from(order.pet.as_ref().ok_or("the order needs its pet")?)?,
            target: entity_id_from(order.target.as_ref().ok_or("the pet needs a target")?)?,
        }),
        A::PetPick(order) => Ok(Action::PetPick {
            pet: entity_id_from(order.pet.as_ref().ok_or("the order needs its pet")?)?,
            item: entity_id_from(order.target.as_ref().ok_or("the pet needs an item")?)?,
        }),
        A::PetFollow(pet) => Ok(Action::PetFollow {
            pet: entity_id_from(pet)?,
        }),
        A::PetRecall(pet) => Ok(Action::PetRecall {
            pet: entity_id_from(pet)?,
        }),
    }
}

/// Something that happened, as the schema tells it, for what is told as it
/// happened. What only changes the character, the bag or a body in view
/// gives `None`: the status, the inventory and the entities show it.
pub fn event(event: GameEvent) -> Option<pb::event::Event> {
    use pb::event::Event as E;
    match event {
        GameEvent::BuffStarted {
            owner,
            skill,
            token,
            remaining,
        } => Some(E::BuffStarted(pb::BuffStarted {
            owner: Some(entity_id(owner)),
            buff: Some(pb::Buff {
                skill,
                token,
                remaining_seconds: remaining.map(|r| r.as_secs_f32()),
            }),
        })),
        GameEvent::BuffEnded { owner, tokens } => Some(E::BuffEnded(pb::BuffEnded {
            owner: Some(entity_id(owner)),
            tokens,
        })),
        GameEvent::AttackLanded {
            target,
            damage,
            critical,
        } => Some(E::AttackLanded(pb::AttackLanded {
            target: Some(entity_id(target)),
            damage,
            critical,
        })),
        GameEvent::ExpGained { exp } => Some(E::ExpGained(pb::ExpGained { exp })),
        GameEvent::EntityRank {
            id,
            rank,
            level,
            party,
        } => Some(E::EntityRank(pb::EntityRank {
            id: Some(entity_id(id)),
            rank: u32::from(rank),
            party,
            level,
        })),
        GameEvent::Struck { by, damage } => Some(E::Struck(pb::Struck {
            by: Some(entity_id(by)),
            damage,
        })),
        GameEvent::AttackRefused { target, reason } => Some(E::AttackRefused(pb::AttackRefused {
            target: target.map(entity_id),
            reason,
        })),
        GameEvent::SkillUsed { skill } => Some(E::SkillUsed(pb::SkillUsed { skill })),
        GameEvent::SkillRefused { skill, reason } => {
            Some(E::SkillRefused(pb::SkillRefused { skill, reason }))
        }
        GameEvent::SkillLearned { skill } => Some(E::SkillLearned(pb::SkillLearned { skill })),
        GameEvent::SkillLearnRefused { skill, reason } => {
            Some(E::SkillLearnRefused(pb::SkillLearnRefused {
                skill,
                reason,
            }))
        }
        GameEvent::PickedUp {
            id,
            item_id,
            quantity,
            gold,
        } => Some(E::PickedUp(pb::PickedUp {
            id: Some(entity_id(id)),
            item_id,
            quantity,
            gold,
        })),
        GameEvent::PickUpRefused { id, reason } => Some(E::PickUpRefused(pb::PickUpRefused {
            id: Some(entity_id(id)),
            reason: pick_up_refusal(reason),
        })),
        GameEvent::ItemUsed { slot } => Some(E::ItemUsed(pb::ItemUsed {
            slot: slot.map(u32::from),
        })),
        GameEvent::ItemUseRefused { slot, reason } => Some(E::ItemUseRefused(pb::ItemUseRefused {
            slot: slot.map(u32::from),
            reason,
        })),
        GameEvent::NpcOpened {
            npc,
            service,
            repairs,
        } => Some(E::NpcOpened(pb::NpcOpened {
            npc: Some(entity_id(npc)),
            service: npc_service(service).into(),
            repairs,
        })),
        GameEvent::NpcRefused { npc, reason } => Some(E::NpcRefused(pb::NpcRefused {
            npc: Some(entity_id(npc)),
            reason,
        })),
        GameEvent::NpcClosed => Some(E::NpcClosed(pb::NpcClosed {})),
        GameEvent::Bought { item, quantity } => Some(E::Bought(pb::Bought {
            item_id: item,
            quantity,
        })),
        GameEvent::BuyRefused { item, reason } => Some(E::BuyRefused(pb::BuyRefused {
            item_id: item,
            reason,
        })),
        GameEvent::Sold { slot, gold } => Some(E::Sold(pb::Sold {
            slot: slot.map(u32::from),
            gold,
        })),
        GameEvent::SellRefused { slot, reason } => Some(E::SellRefused(pb::SellRefused {
            slot: slot.map(u32::from),
            reason,
        })),
        GameEvent::Repaired { gold_spent } => Some(E::Repaired(pb::Repaired { gold_spent })),
        GameEvent::RepairRefused { reason } => Some(E::RepairRefused(pb::RepairRefused {
            reason: repair_refusal(reason),
        })),
        GameEvent::Deposited { slot } => Some(E::Stored(pb::Stored {
            slot: slot.map(u32::from),
            withdrawn: false,
        })),
        GameEvent::Withdrawn { slot } => Some(E::Stored(pb::Stored {
            slot: slot.map(u32::from),
            withdrawn: true,
        })),
        GameEvent::DepositRefused { slot, reason } => Some(E::StoreRefused(pb::StoreRefused {
            slot: slot.map(u32::from),
            withdrawn: false,
            reason,
        })),
        GameEvent::WithdrawRefused { slot, reason } => Some(E::StoreRefused(pb::StoreRefused {
            slot: slot.map(u32::from),
            withdrawn: true,
            reason,
        })),
        GameEvent::Chat {
            channel,
            from,
            text,
        } => Some(E::Chat(pb::Chat {
            channel: chat_channel(channel).into(),
            sender: from,
            text,
        })),
        GameEvent::ChatSent { channel, to, text } => Some(E::ChatSent(pb::ChatSent {
            channel: chat_channel(channel).into(),
            to,
            text,
        })),
        GameEvent::ChatRefused { channel, reason } => Some(E::ChatRefused(pb::ChatRefused {
            channel: chat_channel(channel).into(),
            reason,
        })),
        GameEvent::PartyInvited { by, join, flags } => {
            Some(E::PartyInvited(invitation(obot_core::Invitation {
                by,
                join,
                flags,
            })))
        }
        GameEvent::PetPicked { pet, item } => Some(E::PetPicked(pb::PetPicked {
            pet: Some(entity_id(pet)),
            item: Some(entity_id(item)),
        })),
        GameEvent::PetRefused { pet, item, reason } => Some(E::PetRefused(pb::PetRefused {
            pet: pet.map(entity_id),
            item: item.map(entity_id),
            reason,
        })),
        GameEvent::PartyRefused { reason } => Some(E::PartyRefused(pb::PartyRefused { reason })),
        GameEvent::Revived => Some(E::Revived(pb::Revived {})),
        GameEvent::ReviveRefused { reason } => Some(E::ReviveRefused(pb::ReviveRefused { reason })),
        _ => None,
    }
}

fn npc_service(service: NpcService) -> pb::NpcService {
    match service {
        NpcService::Store => pb::NpcService::Store,
        NpcService::Storage => pb::NpcService::Storage,
    }
}

/// oBot's words for why a repair was refused.
pub fn repair_refusal(reason: RepairRefusal) -> String {
    match reason {
        RepairRefusal::NotEnoughGold => "not enough gold".to_owned(),
        RepairRefusal::NothingToRepair => "nothing to repair".to_owned(),
        RepairRefusal::CannotBeRepaired => "cannot be repaired".to_owned(),
        RepairRefusal::Busy => "busy".to_owned(),
        RepairRefusal::NoSmith => "no NPC that repairs is open".to_owned(),
        RepairRefusal::TooFar => "the NPC is too far".to_owned(),
        RepairRefusal::Other(code) => format!("code {code}"),
    }
}

/// oBot's words for why a pick-up was refused.
pub fn pick_up_refusal(reason: PickUpRefusal) -> String {
    match reason {
        PickUpRefusal::TooFar => "too far".to_owned(),
        PickUpRefusal::NotThere => "not there".to_owned(),
        PickUpRefusal::NotOwner => "not the owner".to_owned(),
        PickUpRefusal::Busy => "busy".to_owned(),
        PickUpRefusal::CannotPick => "cannot be picked up".to_owned(),
        PickUpRefusal::Other(code) => format!("code {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_go_to_the_schema_and_back() {
        let wolf = EntityId::monster(7);
        for action_in in [
            Action::MoveTo(Position {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            }),
            Action::Stop,
            Action::Attack(wolf),
            Action::PickUp(EntityId::ground_item(9)),
            Action::UseItem { slot: 13 },
            Action::UseSkill {
                skill: 5,
                target: wolf,
            },
            Action::CastSkill { skill: 6 },
            Action::LearnSkill { skill: 7 },
            Action::Buy {
                item: 4,
                quantity: 20,
            },
            Action::Sell {
                slot: 3,
                quantity: 1,
            },
            Action::OpenNpc {
                npc: EntityId::object(70),
                service: NpcService::Store,
            },
            Action::OpenNpc {
                npc: EntityId::object(70),
                service: NpcService::Storage,
            },
            Action::CloseNpc,
            Action::RepairAll,
            Action::Deposit {
                slot: 2,
                quantity: 5,
            },
            Action::Withdraw {
                slot: 200,
                quantity: 5,
            },
            Action::Revive {
                at_present_point: true,
            },
            Action::Say {
                channel: ChatChannel::Whisper,
                to: Some("Ann".to_owned()),
                text: "hello".to_owned(),
            },
            Action::Say {
                channel: ChatChannel::Party,
                to: None,
                text: "on my way".to_owned(),
            },
            Action::PartyForm {
                with: EntityId::object(9),
                flags: PartyFlags {
                    exp_share: true,
                    item_share: false,
                    anyone_invites: true,
                },
            },
            Action::PartyInvite {
                who: EntityId::object(9),
            },
            Action::PartyAnswer { accept: true },
            Action::PartyLeave,
            Action::PartyKick {
                member: EntityId::object(9),
            },
            Action::PetAttack {
                pet: EntityId::object(70),
                target: wolf,
            },
            Action::PetPick {
                pet: EntityId::object(70),
                item: EntityId::ground_item(9),
            },
            Action::PetFollow {
                pet: EntityId::object(70),
            },
            Action::PetRecall {
                pet: EntityId::object(70),
            },
        ] {
            let request = action(&action_in).unwrap();
            assert_eq!(action_from(&request), Ok(action_in));
        }
    }

    #[test]
    fn refuses_actions_that_make_no_sense() {
        use pb::act_request::Action as A;
        let request = |action| pb::ActRequest {
            action: Some(action),
        };
        let nowhere = pb::EntityId { space: 0, raw: 7 };
        for bad in [
            pb::ActRequest { action: None },
            request(A::MoveTo(pb::Position {
                x: f32::NAN,
                y: 0.0,
                z: 0.0,
            })),
            request(A::Attack(nowhere)),
            request(A::Attack(pb::EntityId { space: 99, raw: 7 })),
            request(A::UseItem(pb::UseItem { slot: 256 })),
            request(A::CastSkill(pb::CastSkill { skill: 0 })),
            request(A::Buy(pb::Buy {
                item_id: 0,
                quantity: 1,
            })),
            request(A::Buy(pb::Buy {
                item_id: 4,
                quantity: 0,
            })),
            request(A::OpenNpc(pb::OpenNpc {
                npc: None,
                service: 1,
            })),
            request(A::OpenNpc(pb::OpenNpc {
                npc: Some(entity_id(EntityId::object(70))),
                service: 0,
            })),
            request(A::Sell(pb::Sell {
                slot: 300,
                quantity: 1,
            })),
            request(A::LearnSkill(pb::LearnSkill { skill: -1 })),
            request(A::UseSkill(pb::UseSkill {
                skill: 5,
                target: None,
            })),
        ] {
            assert!(action_from(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_buff_tells_the_time_it_has_left() {
        let lasting = Buff {
            skill: 5,
            token: 1,
            ends_at: Some(Duration::from_secs(30)),
        };
        let told = buff(lasting, Duration::from_secs(10));
        assert_eq!(told.remaining_seconds, Some(20.0));
        // Past its end it has none left, not less than none.
        assert_eq!(
            buff(lasting, Duration::from_secs(40)).remaining_seconds,
            Some(0.0)
        );
        let endless = Buff {
            ends_at: None,
            ..lasting
        };
        assert_eq!(buff(endless, Duration::ZERO).remaining_seconds, None);
    }

    #[test]
    fn reads_an_order_to_hunt_somewhere() {
        use pb::travel_request::To;
        let place = |hunt_radius| pb::TravelRequest {
            to: Some(To::Place(pb::MapPoint { x: 1.0, y: 2.0 })),
            hunt_radius,
        };
        assert_eq!(
            destination_from(&place(0.0)),
            Ok(Destination::Place { x: 1.0, y: 2.0 })
        );
        assert_eq!(
            destination_from(&place(30.0)),
            Ok(Destination::Hunt {
                x: 1.0,
                y: 2.0,
                radius: 30.0
            })
        );
        assert!(destination_from(&place(-1.0)).is_err());
        assert!(destination_from(&place(f32::NAN)).is_err());
        let area = |name: &str| pb::TravelRequest {
            to: Some(To::Area(name.to_owned())),
            hunt_radius: 0.0,
        };
        assert_eq!(
            destination_from(&area(" Wolves ")),
            Ok(Destination::Area("Wolves".to_owned()))
        );
        assert!(destination_from(&area(" ")).is_err());
    }
}
