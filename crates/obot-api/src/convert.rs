//! Between the engine's types and the schema's.

use std::time::Duration;

use obot_core::{
    Action, Buff, Entity, EntityId, EntityKind, Gauge, GroundItem, IdSpace, PickUpRefusal,
    Position, RepairRefusal, RunState, World,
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
    }
}

/// oBot's words for why a repair was refused.
pub fn repair_refusal(reason: RepairRefusal) -> String {
    match reason {
        RepairRefusal::NotEnoughGold => "not enough gold".to_owned(),
        RepairRefusal::NothingToRepair => "nothing to repair".to_owned(),
        RepairRefusal::CannotBeRepaired => "cannot be repaired".to_owned(),
        RepairRefusal::Busy => "busy".to_owned(),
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
}
