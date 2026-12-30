//! The tables of the player's own game files.

use std::collections::BTreeMap;

use obot_core::place::from_region;
use obot_core::{GateLink, GatePoint};
use obot_data::{Media, ObjectTable, SkillRow, SkillTable, SpawnPlace, TeleportTable, MAIN_WORLD};
use obot_link_clientless::spawn::RefTypes;

/// The object and item tables of the player's own game files, as the link
/// asks for them.
pub struct Tables {
    /// The packs that could not be read, and why.
    pub problems: Vec<String>,
    /// The object table: characters, monsters, NPCs.
    pub objects: ObjectTable,
    /// The item table.
    pub items: ObjectTable,
    /// The skill table, when the files have one this build can read.
    pub skills: Option<SkillTable>,
    /// Why the skill table was not read, when it was not. The world is
    /// read without it, so this is told and is not a failure.
    pub skills_problem: Option<String>,
    /// The names of skills, by key; empty when the table could not be
    /// read.
    pub skill_names: BTreeMap<String, String>,
    /// The places monsters and NPCs are put at; empty when the table could
    /// not be read.
    pub places: Vec<SpawnPlace>,
    /// The names of objects, by key: what the game shows a monster as.
    /// Empty when the table could not be read.
    pub object_names: BTreeMap<String, String>,
    /// The teleport network's points and links, in the minimap's
    /// coordinates ([`gates_of`]); empty when the tables could not be read.
    pub gates: (Vec<GatePoint>, Vec<GateLink>),
}

/// How far from its point an NPC that serves a teleport may stand for the
/// point to be used, in the world's units: farther, the tables disagree
/// and the point is not used to leave from. oBot's choice: the farthest
/// such NPC of the game's tables stands about 400 from its point.
const NPC_FAR: f32 = 2000.0;

/// The teleport network of the game's tables, as the bot plans with it:
/// the open world's points and the links between them a character may be
/// let through. Where to stand to use a point: at the NPC that serves it,
/// such as a ferry's, by the places NPCs are put at; at the point itself
/// for a gate building, which OpenSRO's server takes a teleport from up
/// to 800 away (`server/internal/teleport`, `Reach`). A link is left out
/// when its point to leave from has no place to stand, or when it has a
/// rule other than a level range or a trade cart's, which OpenSRO's server
/// refuses (`server/internal/teleport/rules.go`).
pub fn gates_of(table: &TeleportTable, places: &[SpawnPlace]) -> (Vec<GatePoint>, Vec<GateLink>) {
    let mut points = Vec::new();
    let mut stands = Vec::new();
    for p in &table.points {
        let Ok(id) = u16::try_from(p.id) else {
            continue;
        };
        if p.world != MAIN_WORLD {
            continue;
        }
        let Some(arrive) = from_region(p.region, p.x, p.z) else {
            continue;
        };
        let building = p.object == 0 || table.buildings.iter().any(|b| b.id == p.object);
        let stand = if building {
            Some(arrive)
        } else {
            places
                .iter()
                .filter(|s| s.object == p.object)
                .filter_map(|s| from_region(s.region, s.x, s.z))
                .map(|at| (at, (at.0 - arrive.0).hypot(at.1 - arrive.1) * 10.0))
                .filter(|(_, far)| *far <= NPC_FAR)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(at, _)| at)
        };
        if stand.is_some() {
            stands.push(id);
        }
        points.push(GatePoint {
            id,
            stand: stand.unwrap_or(arrive),
            arrive,
        });
    }
    let mut links = Vec::new();
    'links: for l in &table.links {
        let (Ok(from), Ok(to)) = (u16::try_from(l.from), u16::try_from(l.to)) else {
            continue;
        };
        if !stands.contains(&from) || !points.iter().any(|p| p.id == to) {
            continue;
        }
        let mut levels: Option<(u32, u32)> = None;
        for rule in &l.rules {
            match rule.kind {
                // A level range; two are both kept to.
                1 => {
                    let (Ok(low), Ok(high)) = (u32::try_from(rule.d1), u32::try_from(rule.d2))
                    else {
                        continue 'links;
                    };
                    levels = Some(match levels {
                        Some((l0, h0)) => (l0.max(low), h0.min(high)),
                        None => (low, high),
                    });
                }
                // A trade cart's: a character without one passes.
                2 | 7 => {}
                // An item, a job state or anything else: not planned.
                _ => continue 'links,
            }
        }
        links.push(GateLink {
            from,
            to,
            fee: l.fee,
            levels,
        });
    }
    (points, links)
}

impl Tables {
    /// Reads the tables from the `Media.pk2` at `media` under the player's
    /// `packs` ([`Media::open_with`]).
    pub fn load(media: &str, packs: &[String]) -> Result<Self, String> {
        let media = Media::open_with(media, packs).map_err(|e| e.to_string())?;
        let (objects, _) = media.objects().map_err(|e| e.to_string())?;
        let (items, _) = media.items().map_err(|e| e.to_string())?;
        let (skills, skills_problem) = match media.skills() {
            Ok((skills, _)) => (Some(skills), None),
            Err(e) => (None, Some(e.to_string())),
        };
        // Without the names a skill is known by its id and code name.
        let skill_names = media.skill_names().unwrap_or_default();
        // Without them nobody is sent where a kind of monster lives.
        let places = media
            .spawn_places()
            .map(|(places, _)| places)
            .unwrap_or_default();
        let object_names = media.object_names().unwrap_or_default();
        // Without them the bot walks everywhere.
        let gates = media
            .teleports()
            .map(|table| gates_of(&table, &places))
            .unwrap_or_default();
        Ok(Tables {
            problems: media.problems().to_vec(),
            objects,
            items,
            skills,
            skills_problem,
            skill_names,
            places,
            object_names,
            gates,
        })
    }
}

impl Tables {
    /// The ids of the items that restore health, then of those that restore
    /// mana: a vigor potion, which restores both, is in both.
    pub fn potions(&self) -> (Vec<i64>, Vec<i64>) {
        use potion_types::{HEALTH, MANA, VIGOR};
        (
            self.items_typed(&[HEALTH, VIGOR]),
            self.items_typed(&[MANA, VIGOR]),
        )
    }

    /// The ids of the items of the given type ids.
    pub fn items_typed(&self, kinds: &[[u8; 4]]) -> Vec<i64> {
        self.items
            .iter()
            .filter(|row| kinds.contains(&row.type_ids))
            .map(|row| i64::from(row.id))
            .collect()
    }

    /// The ids of the items a loot filter leaves lying: those of the kinds
    /// in `leave`, equipment under the degree `degree_at_least` and
    /// equipment of a rarity under `rarity_at_least`; with `seals`, a Seal
    /// item (rarity 2 or 6) is never left. See [`ItemKind`].
    pub fn items_left(
        &self,
        leave: &[ItemKind],
        degree_at_least: u32,
        rarity_at_least: u8,
        seals: bool,
    ) -> Vec<i64> {
        self.items
            .iter()
            .filter(|row| {
                let kind = ItemKind::of(row.type_ids);
                let degree = if kind == ItemKind::Equipment && row.class > 0 {
                    (row.class - 1) / 3 + 1
                } else {
                    0
                };
                let low = kind == ItemKind::Equipment && degree < degree_at_least;
                let plain = kind == ItemKind::Equipment && row.rarity < rarity_at_least;
                let seal = matches!(row.rarity, 2 | 6);
                (leave.contains(&kind) || low || plain) && !(seals && seal)
            })
            .map(|row| i64::from(row.id))
            .collect()
    }

    /// The ids of the items of this name, as the game shows it or as
    /// their code name, compared without regard to ASCII case.
    pub fn items_named(&self, name: &str) -> Vec<i64> {
        let name = name.trim();
        self.items
            .iter()
            .filter(|row| {
                row.code_name.eq_ignore_ascii_case(name)
                    || self
                        .object_names
                        .get(&row.name_key)
                        .is_some_and(|shown| shown.eq_ignore_ascii_case(name))
            })
            .map(|row| i64::from(row.id))
            .collect()
    }

    /// A skill's name as the game shows it, or its code name when the
    /// name table has none.
    pub fn skill_name(&self, row: &SkillRow) -> String {
        self.skill_names
            .get(&row.name_key)
            .cloned()
            .unwrap_or_else(|| row.code_name.clone())
    }

    /// The ids of every level of the skills of this name, as the game
    /// shows it, as their code name or as the key of their name (which the
    /// game shows when its files lack the name), compared without regard to ASCII
    /// case: the highest level first.
    pub fn skills_named(&self, name: &str) -> Vec<i64> {
        let name = name.trim();
        let Some(skills) = &self.skills else {
            return Vec::new();
        };
        let mut found: Vec<&SkillRow> = skills
            .iter()
            .filter(|row| {
                row.code_name.eq_ignore_ascii_case(name)
                    || row.name_key.eq_ignore_ascii_case(name)
                    || self
                        .skill_names
                        .get(&row.name_key)
                        .is_some_and(|shown| shown.eq_ignore_ascii_case(name))
            })
            .collect();
        found.sort_by(|a, b| b.level.cmp(&a.level).then(a.id.cmp(&b.id)));
        found.into_iter().map(|row| i64::from(row.id)).collect()
    }

    /// Every skill's name and level, by id.
    pub fn skill_list(&self) -> BTreeMap<i64, (String, u32)> {
        let Some(skills) = &self.skills else {
            return BTreeMap::new();
        };
        skills
            .iter()
            .map(|row| (i64::from(row.id), (self.skill_name(row), row.level)))
            .collect()
    }

    /// The ids of the return scrolls. OpenSRO's server reads an item typed
    /// 3, 3, 3, 1 as a return scroll only after it has picked out its
    /// service scrolls by code name (`session/useitem.go`, then
    /// `servicescroll.go`), and a game's item table types a skill reset, a
    /// mastery scroll and penalty removers 3, 3, 3, 1 too (measured on a
    /// real one: 22 rows, 10 of them service scrolls). So a return scroll
    /// here is a 3, 3, 3, 1 whose code name says RETURN, and not a Thief
    /// Den scroll, which takes the character to the Thief Den.
    pub fn return_scrolls(&self) -> Vec<i64> {
        self.items
            .iter()
            .filter(|row| row.type_ids == [3, 3, 3, 1])
            .filter(|row| {
                let code = row.code_name.to_ascii_uppercase();
                code.contains("RETURN") && !code.contains("THIEFDEN")
            })
            .map(|row| i64::from(row.id))
            .collect()
    }
}

/// What kind an item is, for a loot filter, by its type ids as OpenSRO's
/// server sorts them: equipment is 3/1 (`session/pcrecord.go`), a potion
/// 3/3/1 (`useitem.go`), a return scroll 3/3/3/1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// Weapons, armour, shields, accessories, and what else is worn.
    Equipment,
    /// Potions that restore health or mana.
    Potion,
    /// Return scrolls.
    ReturnScroll,
    /// Everything else.
    Other,
}

impl ItemKind {
    /// The kind of an item of these type ids.
    pub fn of(type_ids: [u8; 4]) -> Self {
        match type_ids {
            [3, 1, ..] => ItemKind::Equipment,
            [3, 3, 1, _] => ItemKind::Potion,
            [3, 3, 3, 1] => ItemKind::ReturnScroll,
            _ => ItemKind::Other,
        }
    }

    /// The kind a profile names: "equipment", "potions", "return_scrolls"
    /// or "other".
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "equipment" => Some(ItemKind::Equipment),
            "potions" => Some(ItemKind::Potion),
            "return_scrolls" => Some(ItemKind::ReturnScroll),
            "other" => Some(ItemKind::Other),
            _ => None,
        }
    }
}

/// The items the potion behaviour uses, by their type ids as OpenSRO's
/// server reads them.
pub mod potion_types {
    /// A health potion (`session/useitem.go`, `restoresUserPool`).
    pub const HEALTH: [u8; 4] = [3, 3, 1, 1];
    /// A mana potion.
    pub const MANA: [u8; 4] = [3, 3, 1, 2];
    /// A vigor potion: health and mana.
    pub const VIGOR: [u8; 4] = [3, 3, 1, 3];
    /// A Universal pill (`session/curepill.go`).
    pub const UNIVERSAL: [u8; 4] = [3, 3, 2, 6];
    /// A Purification pill.
    pub const PURIFICATION: [u8; 4] = [3, 3, 2, 1];
    /// A pet's health potions (`session/cosuse.go`).
    pub const PET_HEALTH: [[u8; 4]; 3] = [[3, 3, 1, 4], [3, 3, 1, 5], [3, 3, 1, 7]];
    /// A growing pet's food, its hunger potion.
    pub const PET_HUNGER: [u8; 4] = [3, 3, 1, 9];
    /// A dead pet's revival potion, used on the pet's item.
    pub const PET_REVIVAL: [u8; 4] = [3, 3, 1, 6];
    /// A resurrection scroll, which the dead read
    /// (`session/resurrectfill.go`, `isResurrectionScroll`).
    pub const RESURRECTION_SCROLL: [u8; 4] = [3, 3, 13, 6];
}

impl RefTypes for Tables {
    fn object(&self, ref_id: u32) -> Option<[u8; 4]> {
        self.objects.get(ref_id).map(|row| row.type_ids)
    }

    fn item(&self, ref_id: u32) -> Option<[u8; 4]> {
        self.items.get(ref_id).map(|row| row.type_ids)
    }

    fn object_key(&self, ref_id: u32) -> Option<String> {
        self.objects.get(ref_id).map(|row| row.code_name.clone())
    }

    fn object_max_hp(&self, ref_id: u32) -> Option<u32> {
        self.objects
            .get(ref_id)
            .map(|row| row.max_hp)
            .filter(|hp| *hp > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obot_data::ObjectRow;

    fn row(id: u32, type_ids: [u8; 4], rarity: u8, class: u32) -> ObjectRow {
        ObjectRow {
            id,
            code_name: format!("ITEM_{id}"),
            name_key: String::new(),
            type_ids,
            rarity,
            class,
            max_hp: 0,
        }
    }

    #[test]
    fn plans_with_the_open_worlds_points_and_the_links_it_may_take() {
        use obot_data::{TeleportBuilding, TeleportLink, TeleportPoint, TeleportRule};
        // Region 97/168 is (97 << 8) | 168.
        let region = (97u16 << 8) | 168;
        let point = |id, object, x, world| TeleportPoint {
            id,
            code: format!("P{id}"),
            object,
            region,
            x,
            y: 0.0,
            z: 100.0,
            world,
        };
        let link = |from, to, rules: Vec<TeleportRule>| TeleportLink {
            from,
            to,
            fee: 1000,
            rules,
        };
        let rule = |kind, d1, d2| TeleportRule { kind, d1, d2 };
        let table = TeleportTable {
            points: vec![
                point(1, 500, 100.0, MAIN_WORLD), // a gate building
                point(2, 600, 900.0, MAIN_WORLD), // a ferry's NPC, placed
                point(3, 700, 900.0, MAIN_WORLD), // an NPC placed nowhere
                point(4, 0, 50.0, 2),             // another world's
            ],
            links: vec![
                link(1, 2, vec![rule(1, 20, 80), rule(2, 0, 0)]),
                link(2, 1, vec![]),
                link(3, 1, vec![]),
                link(1, 4, vec![]),
                link(1, 3, vec![rule(4, 1, 0)]),
            ],
            buildings: vec![TeleportBuilding {
                id: 500,
                code: "GATE".to_owned(),
                region,
                x: 0.0,
                y: 0.0,
                z: 0.0,
            }],
            skipped: 0,
        };
        let places = [SpawnPlace {
            object: 600,
            region,
            x: 1100.0,
            y: 0.0,
            z: 100.0,
        }];
        let (points, links) = gates_of(&table, &places);
        // Region 97/168's minimap X starts at (168 - 135) * 192 = 6336 and
        // its Y at (97 - 92) * 192 = 960.
        let p1 = points.iter().find(|p| p.id == 1).unwrap();
        assert_eq!((p1.arrive, p1.stand), ((6346.0, 970.0), (6346.0, 970.0)));
        let p2 = points.iter().find(|p| p.id == 2).unwrap();
        assert_eq!((p2.arrive, p2.stand), ((6426.0, 970.0), (6446.0, 970.0)));
        assert!(points.iter().all(|p| p.id != 4));
        assert_eq!(
            links,
            vec![
                GateLink {
                    from: 1,
                    to: 2,
                    fee: 1000,
                    levels: Some((20, 80)),
                },
                GateLink {
                    from: 2,
                    to: 1,
                    fee: 1000,
                    levels: None,
                },
            ]
        );
    }

    #[test]
    fn a_loot_filter_leaves_kinds_and_low_degrees_and_keeps_seals() {
        let mut items = ObjectTable::new();
        for r in [
            row(1, [3, 1, 6, 1], 0, 1),  // degree 1 weapon
            row(2, [3, 1, 6, 1], 0, 22), // degree 8 weapon
            row(3, [3, 1, 6, 1], 2, 1),  // degree 1 Seal weapon
            row(4, [3, 3, 1, 1], 0, 0),  // a health potion
            row(5, [3, 3, 3, 1], 0, 0),  // a return scroll
            row(6, [3, 3, 2, 0], 0, 0),  // something else
        ] {
            items.insert(r);
        }
        let tables = Tables {
            problems: Vec::new(),
            gates: Default::default(),
            objects: ObjectTable::new(),
            items,
            skills: None,
            skills_problem: None,
            skill_names: BTreeMap::new(),
            places: Vec::new(),
            object_names: BTreeMap::new(),
        };
        let left = |leave: &[ItemKind], degree, rarity, seals| {
            tables.items_left(leave, degree, rarity, seals)
        };
        assert_eq!(left(&[], 0, 0, true), Vec::<i64>::new());
        assert_eq!(left(&[], 8, 0, true), [1]);
        assert_eq!(left(&[], 8, 0, false), [1, 3]);
        assert_eq!(left(&[ItemKind::Equipment], 0, 0, true), [1, 2]);
        assert_eq!(
            left(&[ItemKind::Potion, ItemKind::Other], 0, 0, true),
            [4, 6]
        );
        assert_eq!(left(&[ItemKind::ReturnScroll], 0, 0, true), [5]);
        // A rarity under the least a filter keeps; a Seal item stays with
        // `seals` on.
        assert_eq!(left(&[], 0, 2, true), [1, 2]);
        assert_eq!(left(&[], 0, 6, true), [1, 2]);
        assert_eq!(left(&[], 0, 6, false), [1, 2, 3]);
        assert_eq!(ItemKind::named("potions"), Some(ItemKind::Potion));
        assert_eq!(ItemKind::named("gold"), None);
    }

    #[test]
    fn an_item_is_named_by_its_code_or_its_shown_name() {
        let mut items = ObjectTable::new();
        let mut first = row(11, [3, 1, 6, 1], 0, 1);
        first.code_name = "ITEM_CH_SWORD_01_A".to_owned();
        first.name_key = "SN_ITEM_CH_SWORD_01_A".to_owned();
        items.insert(first);
        let mut second = row(12, [3, 1, 6, 1], 0, 1);
        second.code_name = "ITEM_CH_SWORD_02_A".to_owned();
        second.name_key = "SN_ITEM_CH_SWORD_02_A".to_owned();
        items.insert(second);
        let mut object_names = BTreeMap::new();
        object_names.insert(
            "SN_ITEM_CH_SWORD_01_A".to_owned(),
            "Copper Sword".to_owned(),
        );
        let tables = Tables {
            problems: Vec::new(),
            gates: Default::default(),
            objects: ObjectTable::new(),
            items,
            skills: None,
            skills_problem: None,
            skill_names: BTreeMap::new(),
            places: Vec::new(),
            object_names,
        };
        assert_eq!(tables.items_named("ITEM_CH_SWORD_02_A"), [12]);
        assert_eq!(tables.items_named("copper sword"), [11]);
        assert_eq!(tables.items_named("Sword"), Vec::<i64>::new());
    }

    #[test]
    fn a_return_scroll_is_one_by_its_kind_and_its_name() {
        let mut items = ObjectTable::new();
        for (id, code) in [
            (61, "ITEM_ETC_SCROLL_RETURN_01"),
            (3769, "ITEM_MALL_RETURN_SCROLL_HIGH_SPEED"),
            (2128, "ITEM_ETC_SCROLL_RETURN_THIEFDEN_01"),
            (51021, "ITEM_ANTHEIA_SKILLRESET"),
            (48838, "ITEM_JOB_REMOVER"),
        ] {
            let mut r = row(id, [3, 3, 3, 1], 0, 0);
            r.code_name = code.to_owned();
            items.insert(r);
        }
        // A reverse return scroll is another kind.
        let mut reverse = row(7, [3, 3, 3, 3], 0, 0);
        reverse.code_name = "ITEM_ETC_SCROLL_REVERSE_RETURN_01".to_owned();
        items.insert(reverse);
        let tables = Tables {
            problems: Vec::new(),
            gates: Default::default(),
            objects: ObjectTable::new(),
            items,
            skills: None,
            skills_problem: None,
            skill_names: BTreeMap::new(),
            places: Vec::new(),
            object_names: BTreeMap::new(),
        };
        assert_eq!(tables.return_scrolls(), [61, 3769]);
    }

    #[test]
    fn finds_every_level_of_a_skill_by_its_name_or_code_name() {
        let skill = |id: u32, level: u32, code: &str, key: &str| SkillRow {
            id,
            group: 1,
            code_name: code.to_owned(),
            level,
            reuse_ms: 0,
            range: 0,
            target_required: true,
            mastery: 0,
            mastery_level: 0,
            learn_sp: 0,
            mana: 0,
            imbue: false,
            name_key: key.to_owned(),
        };
        let mut skills = SkillTable::new();
        skills.insert(skill(10, 1, "SKILL_A_01", "SN_A"));
        skills.insert(skill(11, 2, "SKILL_A_02", "SN_A"));
        skills.insert(skill(12, 3, "SKILL_A_03", "SN_A"));
        skills.insert(skill(20, 1, "SKILL_B_01", "SN_B"));
        let tables = Tables {
            problems: Vec::new(),
            gates: Default::default(),
            objects: ObjectTable::new(),
            items: ObjectTable::new(),
            skills: Some(skills),
            skills_problem: None,
            skill_names: [("SN_A".to_owned(), "Wind Cut".to_owned())].into(),
            places: Vec::new(),
            object_names: BTreeMap::new(),
        };
        assert_eq!(tables.skills_named("wind cut"), [12, 11, 10]);
        assert_eq!(tables.skills_named(" Wind Cut "), [12, 11, 10]);
        assert_eq!(tables.skills_named("skill_b_01"), [20]);
        assert_eq!(tables.skills_named("SN_B"), [20]);
        assert!(tables.skills_named("Heavy Blow").is_empty());
        // A name the table lacks is the code name.
        let list = tables.skill_list();
        assert_eq!(list.get(&11), Some(&("Wind Cut".to_owned(), 2)));
        assert_eq!(list.get(&20), Some(&("SKILL_B_01".to_owned(), 1)));
    }
}
