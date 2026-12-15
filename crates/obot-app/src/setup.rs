//! From a profile to a bot in the world.

use std::time::Duration;

use obot_core::{Behaviour, Bot, Buffs, Hunt, Loot, Position, Protect};
use obot_link_clientless::{ClientlessLink, Session};

use crate::profile::Profile;
use crate::tables::Tables;

/// The behaviours a profile asks for, and what there is to tell about
/// setting them up.
pub struct Setup {
    /// The behaviours, to be added to a bot in this order.
    pub behaviours: Vec<Box<dyn Behaviour>>,
    /// Lines for the person running the bot: what was read from the game
    /// files, and what could not be set up.
    pub notes: Vec<String>,
}

/// Builds the behaviours of a profile. `tables` are the player's game
/// files, when the profile names them: reuse times, mana costs and which
/// items are potions come from there.
pub fn behaviours(profile: &Profile, tables: Option<&Tables>) -> Setup {
    let mut out: Vec<Box<dyn Behaviour>> = Vec::new();
    let mut notes = Vec::new();
    let skill_table = tables.and_then(|t| t.skills.as_ref());
    // What the game files say of a skill: its reuse time and its mana cost.
    let mut facts = |id: i64| {
        let row = u32::try_from(id).ok().and_then(|id| skill_table?.get(id));
        match row {
            Some(row) => {
                notes.push(format!(
                    "skill {id} is {} in your game files: reuse {:.1} s, {} mana",
                    row.code_name,
                    f64::from(row.reuse_ms) / 1000.0,
                    row.mana
                ));
                let reuse =
                    (row.reuse_ms > 0).then(|| Duration::from_millis(u64::from(row.reuse_ms)));
                Some((reuse, row.mana))
            }
            None => {
                if skill_table.is_some() {
                    notes.push(format!("skill {id} is not in your game files"));
                }
                None
            }
        }
    };

    if !profile.buffs.skills.is_empty() {
        let mut buffs = Buffs::new();
        for id in &profile.buffs.skills {
            buffs = buffs.with_skill(*id);
            if let Some((_, mana)) = facts(*id) {
                buffs = buffs.skill_mana(*id, mana);
            }
        }
        out.push(Box::new(buffs));
    }
    if let Some(wanted) = &profile.hunt {
        let mut hunt = if wanted.monsters.eq_ignore_ascii_case("any") {
            Hunt::any()
        } else {
            Hunt::named(&wanted.monsters)
        };
        for skill in &wanted.skills {
            let known = facts(skill.id);
            // A reuse time in the profile goes before the files'.
            let reuse = skill
                .reuse_seconds
                .map(Duration::from_secs_f32)
                .or(known.and_then(|k| k.0));
            hunt = hunt.with_skill(skill.id, reuse);
            if let Some((_, mana)) = known {
                hunt = hunt.skill_mana(skill.id, mana);
            }
        }
        if let Some(area) = wanted.area {
            let centre = Position {
                x: area.x,
                y: 0.0,
                z: area.z,
            };
            hunt = hunt.within(centre, area.radius);
        }
        out.push(Box::new(hunt));
    }
    if let Some(wanted) = &profile.loot {
        let mut loot = Loot::new().skipping(wanted.skip.iter().copied());
        if wanted.gold_only {
            loot = loot.gold_only();
        }
        out.push(Box::new(loot));
    }
    if let Some(potions) = profile.potions {
        match tables {
            Some(tables) => {
                let (hp, mp) = tables.potions();
                notes.push(format!(
                    "your game files name {} item(s) that restore health and {} that restore mana",
                    hp.len(),
                    mp.len()
                ));
                out.push(Box::new(
                    Protect::new(
                        potions.health_below.unwrap_or(0),
                        potions.mana_below.unwrap_or(0),
                    )
                    .with_hp_items(hp)
                    .with_mp_items(mp),
                ));
            }
            None => notes.push(
                "no potions: the game files, which say which items are potions, were not read"
                    .to_owned(),
            ),
        }
    }
    Setup {
        behaviours: out,
        notes,
    }
}

/// Reads the profile's game files, connects, logs in, puts the character
/// in the world and gives the bot its behaviours. The bot is returned
/// stopped. The second value is what there is to tell the person running
/// it.
pub fn enter(
    profile: &Profile,
    password: &str,
    timeout: Duration,
) -> Result<(Bot<ClientlessLink>, Vec<String>), String> {
    let mut notes = Vec::new();
    let tables = match &profile.game.media {
        Some(media) => {
            let tables = Tables::load(media)?;
            notes.push(format!(
                "read {} object row(s) and {} item row(s) from your game files",
                tables.objects.len(),
                tables.items.len()
            ));
            if let Some(why) = &tables.skills_problem {
                notes.push(format!("the skill table was not read: {why}"));
            }
            Some(tables)
        }
        None => None,
    };
    let setup = behaviours(profile, tables.as_ref());
    notes.extend(setup.notes);

    let server = &profile.server;
    let mut session = Session::connect(server.addr.as_str(), timeout).map_err(|e| e.to_string())?;
    session
        .login(&server.user, password)
        .map_err(|e| e.to_string())?;
    let mut link = session
        .enter_world(&server.character)
        .map_err(|e| e.to_string())?;
    if let Some(tables) = tables {
        link.set_ref_types(Box::new(tables));
    }
    let entered = link.entered();
    notes.push(format!(
        "'{}' is in zone '{}' at {:.1}, {:.1}, {:.1}",
        server.character, entered.zone, entered.x, entered.y, entered.z
    ));
    let mut bot = Bot::new(link);
    for behaviour in setup.behaviours {
        bot.add_behaviour(behaviour);
    }
    Ok((bot, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_behaviours_a_profile_asks_for() {
        let profile = Profile::parse(
            "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n\
             [hunt]\nskills = [{ id = 3 }]\n[buffs]\nskills = [113]\n[loot]\n",
        )
        .unwrap();
        let setup = behaviours(&profile, None);
        let names: Vec<&str> = setup.behaviours.iter().map(|b| b.name()).collect();
        assert_eq!(names, ["buffs", "hunt", "loot"]);
        // Without the game files there is nothing to say of the skills.
        assert!(setup.notes.is_empty());

        let bare = Profile::parse("[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n").unwrap();
        assert!(behaviours(&bare, None).behaviours.is_empty());
    }
}
