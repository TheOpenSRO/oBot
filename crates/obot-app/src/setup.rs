//! From a profile to a bot in the world.

use std::time::Duration;

use obot_core::{
    Accept, Behaviour, Berserk, Bot, Buffs, Finder, Hunt, Loot, Orders, PartyFlags, PartyKeeper,
    Pets, Position, Protect, Revive, Route, Script, Stock, TimeLimit, Town, Travel, Waypoint,
};
use obot_link_clientless::{ClientlessLink, Session};

use crate::atlas::{Atlas, Desk};
use crate::map::{Background, MapFiles, Pathfinder};
use crate::profile::{ItemRef, Profile, SkillRef};
use crate::tables::Tables;

/// The behaviours a profile asks for, and what there is to tell about
/// setting them up.
pub struct Setup {
    /// The behaviours, to be added to a bot in this order.
    pub behaviours: Vec<Box<dyn Behaviour>>,
    /// Lines for the person running the bot: what was read from the game
    /// files, and what could not be set up.
    pub notes: Vec<String>,
    /// The handle of the travel, which takes orders to go somewhere.
    pub travel: Orders,
    /// The profile's hunting areas by name.
    pub areas: Vec<obot_core::NamedArea>,
    /// The skills the profile names that are in the game files: the name
    /// or the id it gives, and the ids it stands for.
    pub skills: Vec<(String, Vec<i64>)>,
}

/// The ids a skill's name stands for in the game files, every level of it,
/// the highest first; it is told what was found.
fn skill_ids(tables: Option<&Tables>, name: &str, notes: &mut Vec<String>) -> Vec<i64> {
    let ids = tables.map(|t| t.skills_named(name)).unwrap_or_default();
    if ids.is_empty() {
        notes.push(format!("no skill is named \"{name}\" in your game files"));
    } else {
        notes.push(format!(
            "\"{name}\" is {} level(s) of a skill in your game files; the one the character knows is used",
            ids.len()
        ));
    }
    ids
}

/// A skill as the profile gives it.
fn skill_words(skill: &SkillRef) -> String {
    match skill {
        SkillRef::Id(id) => format!("skill {id}"),
        SkillRef::Name(name) => format!("\"{name}\""),
    }
}

/// What is told about an imbue the profile names. `hunts`: whether the
/// profile hunts, which is when an imbue is cast.
fn imbue_note(skill: &SkillRef, hunts: bool) -> String {
    let name = skill_words(skill);
    if hunts {
        format!(
            "{name} is an imbue: it is cast in a fight and again when it ends, one imbue at a time"
        )
    } else {
        format!("{name} is an imbue, which is cast in a hunt's fights: the profile has no [hunt], so it is not cast")
    }
}

/// Builds the behaviours of a profile. `tables` are the player's game
/// files, when the profile names them: reuse times, mana costs and which
/// items are potions come from there.
pub fn behaviours(profile: &Profile, tables: Option<&Tables>, finder: Option<Finder>) -> Setup {
    let mut out: Vec<Box<dyn Behaviour>> = Vec::new();
    let mut notes = Vec::new();
    // Orders to go somewhere are taken whatever the profile says.
    let travel = Orders::new();
    let areas = named_areas(profile);
    let skill_table = tables.and_then(|t| t.skills.as_ref());
    // What the game files say of a skill: its reuse time and its mana cost.
    // `tell`: say it, for a skill the profile names by its id.
    let facts = |id: i64, notes: &mut Vec<String>, tell: bool| {
        let row = u32::try_from(id).ok().and_then(|id| skill_table?.get(id));
        match row {
            Some(row) if !tell => {
                let reuse =
                    (row.reuse_ms > 0).then(|| Duration::from_millis(u64::from(row.reuse_ms)));
                Some((reuse, row.mana))
            }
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
                if tell && skill_table.is_some() {
                    notes.push(format!("skill {id} is not in your game files"));
                }
                None
            }
        }
    };

    // An imbue is no buff to keep up nor a blow to strike, whichever list
    // it is in: the hunt casts it for its fights.
    let is_imbue = |ids: &[i64]| {
        ids.iter().any(|id| {
            u32::try_from(*id)
                .ok()
                .and_then(|id| skill_table?.get(id))
                .is_some_and(|row| row.imbue)
        })
    };
    // The levels of each imbue, and the ranks of the monsters it is for.
    let mut imbues: Vec<(Vec<i64>, &[u8])> = Vec::new();
    let mut named: Vec<(String, Vec<i64>)> = Vec::new();
    let mut remember = |skill: &SkillRef, ids: &[i64]| {
        let name = skill_words(skill);
        if !ids.is_empty() && !named.iter().any(|(known, _)| *known == name) {
            named.push((name, ids.to_vec()));
        }
    };
    if !profile.buffs.skills.is_empty() || !profile.buffs.emergency.is_empty() {
        let mut buffs = Buffs::new();
        for skill in &profile.buffs.skills {
            let (ids, tell) = match skill {
                SkillRef::Id(id) => (vec![*id], true),
                SkillRef::Name(name) => (skill_ids(tables, name, &mut notes), false),
            };
            remember(skill, &ids);
            if is_imbue(&ids) {
                notes.push(imbue_note(skill, profile.hunt.is_some()));
                imbues.push((ids, &[]));
                continue;
            }
            for id in &ids {
                buffs = buffs.with_skill(*id);
                if let Some((_, mana)) = facts(*id, &mut notes, tell) {
                    buffs = buffs.skill_mana(*id, mana);
                }
            }
            buffs = buffs.same_skill(&ids);
        }
        for emergency in &profile.buffs.emergency {
            let (ids, tell) = match &emergency.skill {
                SkillRef::Id(id) => (vec![*id], true),
                SkillRef::Name(name) => (skill_ids(tables, name, &mut notes), false),
            };
            remember(&emergency.skill, &ids);
            if is_imbue(&ids) {
                notes.push(imbue_note(&emergency.skill, profile.hunt.is_some()));
                imbues.push((ids, &[]));
                continue;
            }
            let when = obot_core::When {
                health_below: emergency.health_below,
                mana_below: emergency.mana_below,
                attackers: emergency.attackers,
            };
            for id in &ids {
                buffs = buffs.with_emergency(*id, when);
                if let Some((_, mana)) = facts(*id, &mut notes, tell) {
                    buffs = buffs.skill_mana(*id, mana);
                }
            }
            buffs = buffs.same_skill(&ids);
        }
        out.push(Box::new(buffs));
    }
    if let Some(wanted) = &profile.script {
        let mut lines = wanted.lines.clone();
        if let Some(path) = &wanted.file {
            match std::fs::read_to_string(path) {
                Ok(text) => lines.extend(text.lines().map(str::to_owned)),
                Err(why) => {
                    notes.push(format!("the script file '{path}' could not be read: {why}"))
                }
            }
        }
        let steps = crate::script::parse(&lines, tables, &mut notes);
        if steps.is_empty() {
            notes.push("the script has no steps".to_owned());
        } else {
            notes.push(format!("the script has {} step(s)", steps.len()));
            out.push(Box::new(Script::new(steps)));
        }
    }
    if let Some(wanted) = &profile.hunt {
        fn target_ranks(names: &[String]) -> impl Iterator<Item = u8> + '_ {
            names
                .iter()
                .filter_map(|name| crate::profile::target_ranks(name))
                .flatten()
                .copied()
        }
        let mut hunt = if wanted.monsters.trim().eq_ignore_ascii_case("any") {
            Hunt::any()
        } else {
            Hunt::named_any(wanted.monsters.split(',').map(str::trim))
        };
        hunt = hunt
            .skipping(wanted.skip.iter().map(|s| s.trim()))
            .preferring(wanted.prefer.iter().map(|s| s.trim()))
            .skipping_ranks(target_ranks(&wanted.skip_ranks))
            .preferring_ranks(target_ranks(&wanted.prefer_ranks));
        if wanted.protect_party {
            hunt = hunt.protecting_party(wanted.protect_name.as_deref());
        }
        if wanted.lower_first {
            hunt = hunt.lower_attackers_first();
        }
        for skill in &wanted.skills {
            let ranks = skill
                .rank
                .as_deref()
                .and_then(crate::profile::rank_numbers)
                .unwrap_or_default();
            let (ids, tell) = match (skill.id, &skill.name) {
                (Some(id), _) => (vec![id], true),
                (None, Some(name)) => (skill_ids(tables, name, &mut notes), false),
                (None, None) => (Vec::new(), false),
            };
            let named = match (skill.id, &skill.name) {
                (None, Some(name)) => SkillRef::Name(name.clone()),
                (id, _) => SkillRef::Id(id.unwrap_or_default()),
            };
            remember(&named, &ids);
            if is_imbue(&ids) {
                notes.push(imbue_note(&named, true));
                if !imbues.iter().any(|(known, _)| *known == ids) {
                    imbues.push((ids, ranks));
                }
                continue;
            }
            for &id in &ids {
                let known = facts(id, &mut notes, tell);
                // A reuse time in the profile goes before the files'.
                let reuse = skill
                    .reuse_seconds
                    .map(Duration::from_secs_f32)
                    .or(known.and_then(|k| k.0));
                hunt = hunt.with_ranked_skill(id, reuse, ranks);
                if let Some((_, mana)) = known {
                    hunt = hunt.skill_mana(id, mana);
                }
            }
            hunt = hunt.same_skill(&ids);
        }
        for (ids, ranks) in &imbues {
            for &id in ids {
                let known = facts(id, &mut notes, false);
                let (reuse, mana) = (known.and_then(|k| k.0), known.map(|k| k.1));
                hunt = hunt.with_imbue(id, reuse, mana, ranks);
            }
            hunt = hunt.same_skill(ids);
        }
        if let Some(table) = skill_table {
            hunt = hunt.knowing_imbues(
                table
                    .iter()
                    .filter(|row| row.imbue)
                    .map(|row| i64::from(row.id)),
            );
        }
        if wanted.leave_taken {
            hunt = hunt.leaving_taken();
        }
        if let Some(area) = wanted.area {
            if let Some(region) = area.dungeon {
                hunt = hunt.in_dungeon(region);
            }
            hunt = match (area.z, area.y) {
                (Some(z), _) => hunt.within(
                    Position {
                        x: area.x,
                        y: 0.0,
                        z,
                    },
                    area.radius,
                ),
                (None, Some(y)) => {
                    notes.push(format!(
                        "the hunting area is around X {}, Y {} as the game's minimap shows them, {} of its units across from its centre",
                        area.x, y, area.radius
                    ));
                    hunt.within_game(area.x, y, area.radius)
                }
                // The profile's check refuses it.
                (None, None) => hunt,
            };
        }
        if let Some(finder) = &finder {
            hunt = hunt.finding(finder.clone());
            notes.push(
                "the ways to the monsters and back to the hunting area are found over your game's own map"
                    .to_owned(),
            );
        }
        hunt = hunt.following(travel.clone());
        if areas.iter().any(|a| a.levels.is_some()) {
            notes.push(format!(
                "{} hunting area(s) are for levels: the character is sent to the one for its level",
                areas.iter().filter(|a| a.levels.is_some()).count()
            ));
            out.push(Box::new(obot_core::Areas::new(
                areas.clone(),
                travel.clone(),
            )));
        }
        out.push(Box::new(hunt));
        if wanted.berserk {
            out.push(Box::new(Berserk::new()));
        }
        if let Some(minutes) = wanted.return_after_minutes {
            let scrolls = tables.map(Tables::return_scrolls).unwrap_or_default();
            notes.push(format!(
                "after {minutes} minute(s) the bot reads a return scroll and hunts no more"
            ));
            out.push(Box::new(
                TimeLimit::new(Duration::from_secs(u64::from(minutes) * 60)).with_scrolls(scrolls),
            ));
        }
    }
    // The items left lying: those named, and those of the kinds, degrees
    // and rarities the filter leaves. The pet fetches by the same list.
    let left: Vec<i64> = match &profile.loot {
        Some(wanted) => {
            let mut left = Vec::new();
            for item in &wanted.skip {
                match item {
                    ItemRef::Id(item_id) => left.push(*item_id),
                    ItemRef::Name(name) => {
                        if let Some(tables) = tables {
                            let found = tables.items_named(name);
                            if found.is_empty() {
                                notes.push(format!(
                                    "no item is named \"{name}\" in your game files"
                                ));
                            }
                            left.extend(found);
                        }
                    }
                }
            }
            let kinds: Vec<_> = wanted
                .leave
                .iter()
                .filter_map(|kind| crate::tables::ItemKind::named(kind))
                .collect();
            let degree = wanted.degree_at_least.unwrap_or(0);
            let rarity = wanted.rarity_at_least.unwrap_or(0);
            if let (Some(tables), true) = (tables, !kinds.is_empty() || degree > 0 || rarity > 0) {
                let filtered = tables.items_left(&kinds, degree, rarity, wanted.seals);
                notes.push(format!(
                    "the loot filter leaves {} kind(s) of item lying",
                    filtered.len()
                ));
                left.extend(filtered);
            }
            left
        }
        None => Vec::new(),
    };
    let pick_radius = profile
        .loot
        .as_ref()
        .and_then(|loot| loot.radius)
        .map(|radius| radius * obot_core::place::GAME_UNIT);
    if let Some(wanted) = &profile.loot {
        let mut loot = Loot::new()
            .following(travel.clone())
            .skipping(left.iter().copied());
        if let Some(radius) = pick_radius {
            loot = loot.within(radius);
        }
        if wanted.gold_only {
            loot = loot.gold_only();
        }
        if wanted.by == "pet" {
            loot = loot.leaving_to_pet();
            notes.push(
                "the picking pet picks up while it is out, the character when it is not".to_owned(),
            );
        }
        out.push(Box::new(loot));
    }
    if let Some(potions) = profile.potions {
        match tables {
            Some(tables) => {
                use crate::tables::potion_types as t;
                use obot_core::protect::{Kind, Marks};
                let p = potions;
                let marks = Marks {
                    health_below: p.health_below.unwrap_or(0),
                    mana_below: p.mana_below.unwrap_or(0),
                    vigor_health_below: p.vigor_health_below.unwrap_or(0),
                    vigor_mana_below: p.vigor_mana_below.unwrap_or(0),
                    universal: p.universal_pill,
                    purification: p.purification_pill,
                    pet_health_below: p.pet_health_below.unwrap_or(0),
                    pet_hunger_below: p.pet_hunger_below.unwrap_or(0),
                    pet_revival: p.pet_revival,
                };
                let kinds: [(Kind, &[[u8; 4]], &str); 8] = [
                    (Kind::Health, &[t::HEALTH], "health potion"),
                    (Kind::Mana, &[t::MANA], "mana potion"),
                    (Kind::Vigor, &[t::VIGOR], "vigor potion"),
                    (Kind::Universal, &[t::UNIVERSAL], "Universal pill"),
                    (Kind::Purification, &[t::PURIFICATION], "Purification pill"),
                    (Kind::PetHealth, &t::PET_HEALTH, "pet health potion"),
                    (Kind::PetHunger, &[t::PET_HUNGER], "pet food"),
                    (Kind::PetRevival, &[t::PET_REVIVAL], "pet revival potion"),
                ];
                let mut protect = Protect::with_marks(marks);
                let mut counts = Vec::new();
                for (kind, types, what) in kinds {
                    let ids = tables.items_typed(types);
                    counts.push(format!("{} {what}(s)", ids.len()));
                    protect = protect.with_items(kind, ids);
                }
                notes.push(format!("your game files name {}", counts.join(", ")));
                out.push(Box::new(protect));
            }
            None => notes.push(
                "no potions: the game files, which say which items are potions, were not read"
                    .to_owned(),
            ),
        }
    }
    if let Some(wanted) = &profile.town {
        match tables {
            Some(tables) => {
                let scrolls = tables.return_scrolls();
                notes.push(format!(
                    "your game files name {} return scroll(s)",
                    scrolls.len()
                ));
                let mut sell: Vec<i64> = Vec::new();
                for item in &wanted.sell {
                    match item {
                        ItemRef::Id(item_id) => sell.push(*item_id),
                        ItemRef::Name(name) => {
                            let found = tables.items_named(name);
                            if found.is_empty() {
                                notes.push(format!(
                                    "no item is named \"{name}\" in your game files"
                                ));
                            }
                            sell.extend(found);
                        }
                    }
                }
                let mut town = Town::new()
                    .with_scrolls(scrolls)
                    .selling(sell.iter().copied());
                for stock in &wanted.stock {
                    town = town.with_stock(Stock {
                        item: stock.item,
                        at_least: stock.at_least,
                        up_to: stock.up_to,
                    });
                }
                if wanted.repair {
                    town = town
                        .repairing()
                        .with_smiths_at(crate::atlas::smiths(tables));
                }
                if let Some(stacks) = wanted.max_stacks {
                    town = town.when_stacks(usize::try_from(stacks).unwrap_or(usize::MAX));
                }
                if let Some(percent) = wanted.worn_below {
                    town = town.when_worn_below(percent);
                }
                if let Some(npc) = &wanted.npc {
                    town = town.at_npc(npc);
                }
                if let Some(finder) = &finder {
                    town = town.finding(finder.clone());
                }
                out.push(Box::new(town));
            }
            None => notes.push(
                "no town runs: the game files, which say which items are return scrolls, were not read"
                    .to_owned(),
            ),
        }
    }
    if let Some(wanted) = &profile.route {
        // The profile's check left only points of an x and a z.
        let points = wanted
            .points
            .iter()
            .filter(|point| point.len() == 2)
            .map(|point| Waypoint {
                x: point[0],
                z: point[1],
                y: None,
            });
        out.push(Box::new(Route::new(points)));
    }
    if let Some(wanted) = &profile.pets {
        let mut pets = Pets::new()
            .following(travel.clone())
            .calling(wanted.call.iter().copied());
        if wanted.attack {
            pets = pets.attacking();
        }
        if wanted.fetch {
            // The pet fetches what the character itself would pick up.
            pets = match &profile.loot {
                Some(loot) => pets.fetching(loot.gold_only, left.iter().copied()),
                None => pets.fetching(false, []),
            };
            if let Some(radius) = pick_radius {
                pets = pets.fetch_within(radius);
            }
        }
        if profile.game.media.is_none() {
            notes.push(
                "pets: without the game files a pet's kind is not known, so none is ordered to attack or fetch"
                    .to_owned(),
            );
        }
        out.push(Box::new(pets));
    }
    if let Some(wanted) = &profile.party {
        // The profile's check left only these three words.
        let accept = match wanted.accept.as_str() {
            "everybody" => Accept::Everybody,
            "friends" => Accept::Friends,
            _ => Accept::Nobody,
        };
        out.push(Box::new(
            PartyKeeper::new(accept)
                .with_friends(wanted.friends.iter().cloned())
                .inviting(wanted.invite.iter().cloned())
                .forming(PartyFlags {
                    exp_share: wanted.exp_share,
                    item_share: wanted.item_share,
                    anyone_invites: wanted.anyone_invites,
                }),
        ));
    }
    if let Some(wanted) = profile.revive {
        let mut revive = Revive::new();
        if wanted.at_present_point {
            revive = revive.at_present_point();
        }
        if wanted.scroll {
            match tables {
                Some(tables) => {
                    use crate::tables::potion_types::RESURRECTION_SCROLL;
                    let scrolls = tables.items_typed(&[RESURRECTION_SCROLL]);
                    notes.push(format!(
                        "your game files name {} resurrection scroll(s)",
                        scrolls.len()
                    ));
                    revive = revive.with_scrolls(scrolls);
                }
                None => notes.push(
                    "no resurrection scroll: the game files, which say which items are, were not read"
                        .to_owned(),
                ),
            }
        }
        if let Some(seconds) = wanted.wait_seconds {
            revive = revive.waiting(Duration::from_secs(u64::from(seconds)));
        }
        out.push(Box::new(revive));
    }
    let mut traveller = Travel::new(travel.clone());
    if let Some(finder) = &finder {
        traveller = traveller.finding(finder.clone());
    }
    if profile.travel.teleports {
        if let Some(t) = tables {
            let (points, links) = t.gates.clone();
            traveller = traveller.with_gates(obot_core::Gates::new(points, links));
        }
    }
    out.push(Box::new(traveller));
    Setup {
        behaviours: out,
        notes,
        travel,
        areas,
        skills: named,
    }
}

/// The profile's hunting areas by name.
fn named_areas(profile: &Profile) -> Vec<obot_core::NamedArea> {
    let Some(hunt) = &profile.hunt else {
        return Vec::new();
    };
    hunt.areas
        .iter()
        .map(|a| obot_core::NamedArea {
            name: a.name.trim().to_owned(),
            x: a.x,
            y: a.y,
            radius: a.radius,
            pick_radius: a.pick_radius,
            polygon: a
                .polygon
                .as_deref()
                .filter(|_| a.use_polygon.unwrap_or(true))
                .map(Into::into),
            levels: a.levels.map(|[low, high]| (low, high)),
        })
        .collect()
}

/// A profile made ready, before there is a link: the player's tables, the
/// behaviours and the plugins.
pub struct Prepared {
    tables: Option<Tables>,
    behaviours: Vec<Box<dyn Behaviour>>,
    desk: Desk,
    /// The skills the profile names: see [`Setup::skills`].
    pub skills: Vec<(String, Vec<i64>)>,
    /// What there is to tell the person running the bot.
    pub notes: Vec<String>,
}

/// What is read from the player's game files for a profile. Reading takes
/// a second or two, and what is read can be handed from one thread to
/// another, so a program that must not stand still reads on a thread of
/// its own ([`read_game_files`]) and makes the bot where it runs it
/// ([`prepare_with`]).
pub struct GameFiles {
    tables: Option<Tables>,
    map: Option<MapFiles>,
    notes: Vec<String>,
}

/// Reads the game files a profile names.
pub fn read_game_files(profile: &Profile) -> Result<GameFiles, String> {
    let mut notes = Vec::new();
    let tables = match &profile.game.media {
        Some(media) => {
            let tables = Tables::load(media, &profile.game.packs)?;
            notes.extend(tables.problems.iter().cloned());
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
    let map =
        match &profile.game.data {
            Some(data) => {
                match MapFiles::open(data, profile.game.map.as_deref(), &profile.game.packs) {
                    Ok(mut files) => {
                        if profile.travel.teleports {
                            if let Some(media) = profile.game.media.as_ref().and_then(|p| {
                                obot_data::Media::open_with(p, &profile.game.packs).ok()
                            }) {
                                files.load_portals(&media);
                            }
                        }
                        notes.push(format!(
                            "your game files list {} kind(s) of object on the map",
                            files.object_kinds()
                        ));
                        Some(files)
                    }
                    Err(why) => {
                        notes.push(format!("no ways are found: {why}"));
                        None
                    }
                }
            }
            None => None,
        };
    Ok(GameFiles { tables, map, notes })
}

/// Reads the profile's game files and makes its behaviours and plugins.
pub fn prepare(profile: &Profile) -> Result<Prepared, String> {
    prepare_with(profile, read_game_files(profile)?)
}

/// Makes a profile's behaviours and plugins from game files already read.
pub fn prepare_with(profile: &Profile, files: GameFiles) -> Result<Prepared, String> {
    let GameFiles {
        tables,
        map,
        mut notes,
    } = files;
    // The search looks on a thread of its own: it reads the map's files,
    // which takes up to seconds, and a step of the bot is not held up.
    let finder = match map {
        Some(files) => match Background::new(move || Pathfinder::new(files)) {
            Ok(background) => Some(Finder::new(background)),
            Err(why) => {
                notes.push(format!(
                    "no ways are found: no thread could be started to look for them ({why})"
                ));
                None
            }
        },
        None => None,
    };
    let setup = behaviours(profile, tables.as_ref(), finder);
    notes.extend(setup.notes);
    let atlas = tables.as_ref().map(Atlas::from_tables).unwrap_or_default();
    if tables.is_some() {
        notes.push(format!(
            "your game files put {} kind(s) of monster somewhere: orders to go where one lives are taken",
            atlas.len()
        ));
    }
    let desk = Desk {
        orders: setup.travel.clone(),
        atlas,
        areas: setup.areas.clone(),
        alerter: profile.alerter(),
    };
    // Before the login: a plugin that cannot be loaded should not cost one.
    let plugins = crate::plugins::load(profile, &setup.behaviours, &mut notes)?;
    let behaviours = setup.behaviours.into_iter().chain(plugins).collect();
    Ok(Prepared {
        tables,
        behaviours,
        desk,
        skills: setup.skills,
        notes,
    })
}

impl Prepared {
    /// Every skill's name and level in the game files, by id; empty
    /// without the game files.
    pub fn skill_list(&self) -> std::collections::BTreeMap<i64, (String, u32)> {
        self.tables
            .as_ref()
            .map(Tables::skill_list)
            .unwrap_or_default()
    }

    /// What orders to go somewhere are given through. Take it before
    /// [`Prepared::bot`].
    pub fn desk(&self) -> Desk {
        self.desk.clone()
    }

    /// The bot of a character that is in the world, stopped.
    pub fn bot(self, mut link: ClientlessLink) -> Bot<ClientlessLink> {
        if let Some(tables) = self.tables {
            link.set_ref_types(Box::new(tables));
        }
        let mut bot = Bot::new(link);
        for behaviour in self.behaviours {
            bot.add_behaviour(behaviour);
        }
        bot
    }
}

/// Reads the profile's game files, connects, logs in, puts the character
/// in the world and gives the bot its behaviours. The bot is returned
/// stopped. The second value is what there is to tell the person running
/// it; the third, what orders to go somewhere are given through.
pub fn enter(
    profile: &Profile,
    password: &str,
    timeout: Duration,
) -> Result<(Bot<ClientlessLink>, Vec<String>, Desk), String> {
    // Before the login: a plugin that cannot be loaded should not cost one.
    let mut prepared = prepare(profile)?;
    let mut notes = std::mem::take(&mut prepared.notes);
    let server = &profile.server;
    let link = match &profile.bridge {
        Some(bridge) => attach(bridge, &server.character, timeout, &mut notes)?,
        None => log_in(profile, password, timeout, &mut notes)?,
    };
    let entered = link.entered();
    notes.push(format!(
        "'{}' is in zone '{}' at {:.1}, {:.1}, {:.1}",
        server.character, entered.zone, entered.x, entered.y, entered.z
    ));
    let desk = prepared.desk();
    Ok((prepared.bot(link), notes, desk))
}

/// Logs in to the server with no client and enters the world.
fn log_in(
    profile: &Profile,
    password: &str,
    timeout: Duration,
    notes: &mut Vec<String>,
) -> Result<ClientlessLink, String> {
    let server = &profile.server;
    // Before the login: a device file that cannot be read should not cost
    // one.
    let device = match &server.device {
        Some(path) => Some(crate::device::load_or_create(path)?),
        None => None,
    };
    let mut session = Session::connect(server.addr.as_str(), timeout).map_err(|e| e.to_string())?;
    match device {
        Some(id) => {
            notes.push(format!(
                "the server is told this installation's device id (tag {})",
                crate::device::tag(&id)
            ));
            session.set_device(id);
        }
        None => notes
            .push("the server is told no device id: the profile names no server.device".to_owned()),
    }
    session
        .login(&server.user, password)
        .map_err(|e| e.to_string())?;
    notes.push(session.declared().words());
    session
        .enter_world(&server.character)
        .map_err(|e| e.to_string())
}

/// Attaches to the bot bridge of a running client.
fn attach(
    bridge: &crate::profile::BridgeProfile,
    character: &str,
    timeout: Duration,
    notes: &mut Vec<String>,
) -> Result<ClientlessLink, String> {
    let trouble = |why: String| format!("the client's token file {}: {why}", bridge.token);
    let text = std::fs::read_to_string(&bridge.token).map_err(|e| trouble(e.to_string()))?;
    let token = text.trim();
    if !obot_link_clientless::bridge::is_token(token) {
        return Err(trouble(
            "it does not hold a token: 64 characters of 0-9 and a-f".to_owned(),
        ));
    }
    let session = Session::connect(bridge.addr.as_str(), timeout).map_err(|e| {
        format!(
            "no client's bot bridge answers at {}: {e} (is the client running, with its bot \
             bridge turned on in its options?)",
            bridge.addr
        )
    })?;
    let link = session
        .attach(token, Some(character))
        .map_err(|e| e.to_string())?;
    notes.push(format!(
        "attached to the client at {}; it shows that a bot is attached",
        bridge.addr
    ));
    notes.push(match link.server_knows_of_the_bot() {
        Some(false) => {
            "the server did not answer the client's declaration of the bot: it does not know \
             of bots"
                .to_owned()
        }
        _ => "the client told the server that a bot plays, and the server took it".to_owned(),
    });
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_imbue_is_the_hunts_whichever_list_it_is_in() {
        use obot_core::{Action, EntityId, EntityKind, GameEvent, LinkKind, World};

        let mut skills = obot_data::SkillTable::new();
        for (id, level, code, imbue) in [
            (30, 1, "SKILL_STAB", false),
            (40, 1, "SKILL_SHIELD", false),
            (70, 1, "SKILL_ICE", true),
            (71, 2, "SKILL_ICE", true),
            (80, 1, "SKILL_FIRE", true),
        ] {
            skills.insert(obot_data::SkillRow {
                id,
                group: 1,
                code_name: code.to_owned(),
                level,
                reuse_ms: 15000,
                range: 0,
                target_required: !imbue,
                mastery: 0,
                mastery_level: 0,
                learn_sp: 0,
                mana: 0,
                imbue,
                name_key: String::new(),
            });
        }
        let tables = Tables {
            problems: Vec::new(),
            gates: Default::default(),
            objects: obot_data::ObjectTable::new(),
            items: obot_data::ObjectTable::new(),
            skills: Some(skills),
            skills_problem: None,
            skill_names: Default::default(),
            places: Vec::new(),
            object_names: Default::default(),
        };
        // What the behaviours ask first, in order, of a character with a
        // monster beside it; each cast is answered as the game does.
        let first = |text: &str| {
            let profile = Profile::parse_embedded(text, "Bo", Some("m.pk2"), None).unwrap();
            let mut setup = behaviours(&profile, Some(&tables), None);
            let me = EntityId::object(1);
            let mut world = World::new();
            world.set_link(LinkKind::Embedded);
            let at = |x| Position { x, y: 0.0, z: 0.0 };
            for event in [
                GameEvent::Connected,
                GameEvent::EnteredWorld {
                    zone: "field".to_owned(),
                    frame: "1/1".to_owned(),
                    position: at(0.0),
                },
                GameEvent::SelfId(me),
                GameEvent::Skills {
                    known: vec![30, 40, 70, 71, 80],
                    points: 0,
                    masteries: vec![],
                },
                GameEvent::EntityAppeared {
                    id: EntityId::monster(5),
                    kind: EntityKind::Monster,
                    position: at(5.0),
                },
            ] {
                world.apply(&event);
            }
            let mut asked = Vec::new();
            for tenth in 0..12 {
                let now = Duration::from_millis(tenth * 100);
                for i in 0..setup.behaviours.len() {
                    let Some(action) = setup.behaviours[i].decide(&world, now) else {
                        continue;
                    };
                    let used = match &action {
                        Action::CastSkill { skill } => Some((*skill, true)),
                        Action::UseSkill { skill, .. } => Some((*skill, false)),
                        _ => None,
                    };
                    let Some((skill, buff)) = used else { continue };
                    asked.push(skill);
                    if buff {
                        world.apply(&GameEvent::BuffStarted {
                            owner: me,
                            skill,
                            token: skill as u32,
                            remaining: None,
                        });
                    }
                    for b in &mut setup.behaviours {
                        b.on_event(&world, &GameEvent::SkillUsed { skill });
                    }
                }
            }
            (asked, setup.notes.join("\n"))
        };
        let hunt = "[hunt]\nmonsters = \"any\"\n";
        // Among the buffs, beside a real one: the highest level known.
        let (asked, notes) = first(&format!(
            "{hunt}skills = [{{ name = \"SKILL_STAB\" }}]\n[buffs]\nskills = [\"SKILL_ICE\", \"SKILL_SHIELD\", \"SKILL_FIRE\"]\n"
        ));
        assert_eq!(asked, [40, 71, 30], "{notes}");
        assert!(notes.contains("\"SKILL_ICE\" is an imbue"), "{notes}");
        // Among the attack skills, after a blow in the list.
        let (asked, _) = first(&format!(
            "{hunt}skills = [{{ name = \"SKILL_STAB\" }}, {{ name = \"SKILL_FIRE\" }}]\n"
        ));
        assert_eq!(asked, [80, 30]);
        // Without a hunt there is no fight to cast it in, and it is said.
        let (asked, notes) = first("[buffs]\nskills = [\"SKILL_ICE\"]\n");
        assert!(asked.is_empty(), "{asked:?}");
        assert!(notes.contains("the profile has no [hunt]"), "{notes}");
    }

    #[test]
    fn pick_radius_is_measured_in_minimap_units_for_both_pickers() {
        use obot_core::world::{Pet, PetKind};
        use obot_core::{Action, EntityId, EntityKind, GameEvent, GroundItem, LinkKind, World};

        let profile = Profile::parse_embedded(
            "[loot]\nradius = 2.5\n[pets]\nfetch = true\n",
            "Bo",
            Some("m.pk2"),
            None,
        )
        .unwrap();
        let mut setup = behaviours(&profile, None, None);
        let mut world = World::new();
        world.set_link(LinkKind::Embedded);
        let pet = EntityId::object(2);
        let item = EntityId::ground_item(3);
        let at = |x| Position { x, y: 0.0, z: 0.0 };
        for event in [
            GameEvent::Connected,
            GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: "1/1".to_owned(),
                position: at(0.0),
            },
            GameEvent::SelfId(EntityId::object(1)),
            GameEvent::PetOut(Pet {
                id: pet,
                kind: PetKind::Picker,
                name: None,
                health: 100,
                max_health: None,
                hunger: None,
                level: None,
                item_slot: None,
            }),
            GameEvent::EntityAppeared {
                id: item,
                kind: EntityKind::GroundItem,
                position: at(26.0),
            },
            GameEvent::EntityItem {
                id: item,
                item: GroundItem {
                    item_id: 1,
                    quantity: 1,
                    gold: true,
                    owner: None,
                },
            },
        ] {
            world.apply(&event);
        }
        let mut actions = |world: &World| {
            setup
                .behaviours
                .iter_mut()
                .filter_map(|b| b.decide(world, Duration::ZERO))
                .collect::<Vec<_>>()
        };
        assert!(actions(&world).is_empty());
        world.apply(&GameEvent::SelfMoved { position: at(1.0) });
        assert_eq!(
            actions(&world),
            [Action::PickUp(item), Action::PetPick { pet, item }]
        );
    }

    #[test]
    fn polygon_settings_keep_the_circle_and_pick_radius_independent() {
        let base="[server]\nuser='ann'\ncharacter='Bo'\n[hunt]\n[[hunt.areas]]\nname='Camp'\nx=1\ny=2\nradius=3\npick_radius=4\n";
        let valid = "polygon=[[0,0],[-1.25,0],[1,2]]\n";
        for (flag, active) in [
            ("", true),
            ("use_polygon=true", true),
            ("use_polygon=false", false),
        ] {
            let profile = Profile::parse(&format!("{base}{valid}{flag}")).unwrap();
            let a = &behaviours(&profile, None, None).areas[0];
            assert_eq!(a.polygon.is_some(), active);
            assert_eq!(a.pick_radius, Some(4.0));
            assert_eq!(a.radius, 3.0);
        }
        for bad in [
            "use_polygon=true",
            "polygon=[]",
            "polygon=[[1,2],[3,4]]",
            "polygon=[[0,0],[2,2],[0,2],[2,0]]",
        ] {
            assert!(Profile::parse(&format!("{base}{bad}")).is_err());
        }
    }

    #[test]
    fn builds_the_behaviours_a_profile_asks_for() {
        let profile = Profile::parse(
            "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n\
             [hunt]\nskills = [{ id = 3 }]\n[buffs]\nskills = [113]\n[loot]\n[revive]\n",
        )
        .unwrap();
        let setup = behaviours(&profile, None, None);
        let names: Vec<&str> = setup.behaviours.iter().map(|b| b.name()).collect();
        // Orders to go somewhere are taken whatever the profile says.
        assert_eq!(names, ["buffs", "hunt", "loot", "revive", "travel"]);
        // Without the game files there is nothing to say of the skills.
        assert!(setup.notes.is_empty());

        let bare = Profile::parse("[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n").unwrap();
        let bare = behaviours(&bare, None, None);
        let names: Vec<&str> = bare.behaviours.iter().map(|b| b.name()).collect();
        assert_eq!(names, ["travel"]);
    }
}
