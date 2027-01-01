//! Where kinds of monsters live, from the player's own game files, and the
//! orders to go somewhere.

use std::collections::BTreeMap;

use obot_core::place::from_region;
use obot_core::{Goal, Orders};

use crate::tables::Tables;

/// The type ids of a monster in the object table, the fourth left out:
/// TrueSRO's link reads a body of types 1, 2, 1 as a monster.
const MONSTER: [u8; 3] = [1, 2, 1];

/// How many kinds of monster an order names when it tells what it was
/// taken as; the rest are counted.
const NAMED: usize = 4;

/// Parts of the code names of the NPCs that repair: a town's smith and its
/// armour seller. TrueSRO gives the repair to the towns' NPCs of these names
/// (`server/internal/npcspawn/interactions.go`), and to a fortress's smith,
/// which is left out: it serves the fortress's owner.
const REPAIRS: [&str; 2] = ["_SMITH", "_ARMOR"];

/// The game's X and Y of the NPCs of the towns that repair.
pub fn smiths(tables: &Tables) -> Vec<(f32, f32)> {
    tables
        .places
        .iter()
        .filter(|place| {
            tables.objects.get(place.object).is_some_and(|row| {
                let code = row.code_name.as_str();
                code.starts_with("NPC_")
                    && !code.contains("FORTRESS")
                    && REPAIRS.iter().any(|part| code.contains(part))
            })
        })
        .filter_map(|place| from_region(place.region, place.x, place.z))
        .collect()
}

/// A kind of monster and where it is put.
#[derive(Debug, Clone, Default)]
struct Kind {
    /// What the game shows it as; empty when its name table was not read.
    shown: String,
    /// The game's X and Y of each place.
    at: Vec<(f32, f32)>,
}

/// Where each kind of monster is put, by its code name.
#[derive(Debug, Clone, Default)]
pub struct Atlas {
    kinds: BTreeMap<String, Kind>,
}

impl Atlas {
    /// The kinds of monster of the object table that the table of places
    /// puts somewhere outside a dungeon.
    pub fn from_tables(tables: &Tables) -> Atlas {
        let mut kinds: BTreeMap<String, Kind> = BTreeMap::new();
        for place in &tables.places {
            let Some(row) = tables.objects.get(place.object) else {
                continue;
            };
            if row.type_ids[..3] != MONSTER {
                continue;
            }
            if let Some(at) = from_region(place.region, place.x, place.z) {
                let kind = kinds.entry(row.code_name.clone()).or_insert_with(|| Kind {
                    shown: tables
                        .object_names
                        .get(&row.name_key)
                        .cloned()
                        .unwrap_or_default(),
                    at: Vec::new(),
                });
                kind.at.push(at);
            }
        }
        Atlas { kinds }
    }

    /// How many kinds of monster are put somewhere.
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// The order to go where monsters live whose name, as the game shows
    /// it, holds `name`, in any case, or whose code name does, a space read
    /// as an underscore; and what the order is taken as, in words.
    pub fn goal(&self, name: &str) -> Result<(Goal, String), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a monster's name is needed".to_owned());
        }
        if self.kinds.is_empty() {
            return Err(
                "where monsters live is not known: the game files were not read".to_owned(),
            );
        }
        let lower = name.to_lowercase();
        let coded = lower.replace(' ', "_");
        let kinds: Vec<(&String, &Kind)> = self
            .kinds
            .iter()
            .filter(|(code, kind)| {
                kind.shown.to_lowercase().contains(&lower) || code.to_lowercase().contains(&coded)
            })
            .collect();
        if kinds.is_empty() {
            return Err(format!(
                "no monster whose name holds \"{name}\" is put anywhere in your game files"
            ));
        }
        let at: Vec<(f32, f32)> = kinds
            .iter()
            .flat_map(|(_, kind)| kind.at.iter().copied())
            .collect();
        // A monster in view goes by the name the game shows, or by its code
        // name when it has none.
        let mut names = vec![name.to_owned()];
        for (code, kind) in &kinds {
            if !kind.shown.is_empty() && !names.contains(&kind.shown) {
                names.push(kind.shown.clone());
            }
            names.push((*code).clone());
        }
        let mut shown: Vec<&str> = Vec::new();
        for (code, kind) in &kinds {
            let said = if kind.shown.is_empty() {
                code.as_str()
            } else {
                kind.shown.as_str()
            };
            if !shown.contains(&said) {
                shown.push(said);
            }
        }
        let told = &shown[..shown.len().min(NAMED)];
        let more = shown.len() - told.len();
        let more = if more > 0 {
            format!(" and {more} more kind(s)")
        } else {
            String::new()
        };
        let said = format!(
            "going where {}{more} live: {} place(s)",
            told.join(", "),
            at.len()
        );
        Ok((Goal::Monster { names, at }, said))
    }
}

/// What an embedding program gives orders through: the travel's handle and
/// where monsters live.
#[derive(Debug, Clone, Default)]
pub struct Desk {
    /// The travel's handle.
    pub orders: Orders,
    /// Where monsters live.
    pub atlas: Atlas,
    /// The profile's hunting areas by name.
    pub areas: Vec<obot_core::NamedArea>,
    /// What tells the profile's alerts.
    pub alerter: obot_core::Alerter,
}

impl Desk {
    /// Walk to a world point in the current dungeon.
    pub fn go_to_dungeon(&self, region: u16, x: f32, z: f32) -> String {
        self.orders.go(Goal::Dungeon { region, x, z });
        format!("going to dungeon {region}, X {x:.0}, Z {z:.0}")
    }

    /// Go to the game's X and Y; what the order is taken as.
    pub fn go_to(&self, x: f32, y: f32) -> String {
        self.orders.go(Goal::Place { x, y });
        format!("going to X {x:.0}, Y {y:.0}")
    }

    /// Go to the game's X and Y and hunt there, within `radius` of it in
    /// the minimap's units.
    pub fn go_to_hunt(&self, x: f32, y: f32, radius: f32) -> String {
        self.orders.go_and_hunt(Goal::Place { x, y }, radius);
        format!("going to X {x:.0}, Y {y:.0} to hunt within {radius:.0} of it")
    }

    /// Go to the profile's hunting area of this name and hunt there.
    pub fn go_to_area(&self, name: &str) -> Result<String, String> {
        let Some(area) = obot_core::areas::named(&self.areas, name) else {
            let known: Vec<&str> = self.areas.iter().map(|a| a.name.as_str()).collect();
            return Err(if known.is_empty() {
                "the profile names no hunting area (hunt.areas)".to_owned()
            } else {
                format!(
                    "no hunting area '{}': the profile has {}",
                    name.trim(),
                    known.join(", ")
                )
            });
        };
        area.go(&self.orders);
        Ok(format!(
            "going to the hunting area {}, X {:.0}, Y {:.0}",
            area.name, area.x, area.y
        ))
    }

    /// Go where a kind of monster lives. See [`Atlas::goal`].
    pub fn go_to_monster(&self, name: &str) -> Result<String, String> {
        let (goal, said) = self.atlas.goal(name)?;
        self.orders.go(goal);
        Ok(said)
    }

    /// Stop going.
    pub fn stop(&self) {
        self.orders.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obot_core::Journey;
    use obot_data::{ObjectRow, ObjectTable, SpawnPlace};

    fn tables() -> Tables {
        let mut objects = ObjectTable::new();
        for (id, code, types) in [
            (1, "MOB_CH_WOLF", [1, 2, 1, 1]),
            (2, "MOB_CH_WOLF_L", [1, 2, 1, 2]),
            (3, "NPC_CH_WOLF_TAMER", [1, 2, 2, 0]),
            (4, "MOB_DUNGEON_WOLF", [1, 2, 1, 1]),
            (5, "MOB_CH_MANGNYANG", [1, 2, 1, 1]),
            (6, "NPC_CH_SMITH", [1, 2, 2, 0]),
            (7, "NPC_CH_FORTRESS_SMITH1", [1, 2, 2, 0]),
        ] {
            objects.insert(ObjectRow {
                id,
                code_name: code.to_owned(),
                name_key: format!("SN_{code}"),
                type_ids: types,
                rarity: 0,
                class: 0,
                max_hp: 0,
            });
        }
        let place = |object, region, x, z| SpawnPlace {
            object,
            region,
            x,
            y: 0.0,
            z,
        };
        Tables {
            problems: Vec::new(),
            gates: Default::default(),
            objects,
            items: ObjectTable::new(),
            skills: None,
            skills_problem: None,
            skill_names: BTreeMap::new(),
            places: vec![
                place(1, (97 << 8) | 168, 1010.0, 690.0),
                place(2, (98 << 8) | 168, 960.0, 320.0),
                place(3, (97 << 8) | 168, 0.0, 0.0),
                place(4, (130 << 8) | 1, 0.0, 0.0),
                place(5, (97 << 8) | 168, 0.0, 0.0),
                place(6, (97 << 8) | 168, 1010.0, 690.0),
                place(7, (97 << 8) | 168, 0.0, 0.0),
            ],
            object_names: [
                ("SN_MOB_CH_WOLF", "Wolf"),
                ("SN_MOB_CH_WOLF_L", "Wolf"),
                ("SN_MOB_CH_MANGNYANG", "Mangyang"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        }
    }

    #[test]
    fn finds_the_npcs_that_repair() {
        assert_eq!(smiths(&tables()), [(6437.0, 1029.0)]);
    }

    #[test]
    fn finds_where_a_kind_of_monster_lives() {
        let atlas = Atlas::from_tables(&tables());
        // The NPC is no monster; the dungeon's monster has no such place.
        assert_eq!(atlas.len(), 3);
        let (goal, said) = atlas.goal("wolf").unwrap();
        assert_eq!(
            goal,
            Goal::Monster {
                names: vec![
                    "wolf".into(),
                    "Wolf".into(),
                    "MOB_CH_WOLF".into(),
                    "MOB_CH_WOLF_L".into()
                ],
                at: vec![(6437.0, 1029.0), (6432.0, 1184.0)],
            }
        );
        assert_eq!(said, "going where Wolf live: 2 place(s)");
        // By the name the game shows, which its code name does not hold.
        let (goal, said) = atlas.goal("MANGYANG").unwrap();
        assert!(matches!(&goal, Goal::Monster { names, .. } if names[1] == "Mangyang"));
        assert_eq!(said, "going where Mangyang live: 1 place(s)");
        // By its code name, a space read as an underscore.
        let (goal, _) = atlas.goal("ch wolf l").unwrap();
        assert!(matches!(goal, Goal::Monster { at, .. } if at == vec![(6432.0, 1184.0)]));
        assert!(atlas.goal("tiger").is_err());
        assert!(atlas.goal("  ").is_err());
        assert!(Atlas::default().goal("wolf").is_err());
    }

    #[test]
    fn gives_orders_through_the_desk() {
        let desk = Desk {
            orders: Orders::new(),
            atlas: Atlas::from_tables(&tables()),
            alerter: obot_core::Alerter::new(),
            areas: vec![obot_core::NamedArea {
                name: "Mangyangs".to_owned(),
                x: 6811.0,
                y: 1197.0,
                radius: 40.0,
                pick_radius: None,
                polygon: None,
                levels: None,
            }],
        };
        assert_eq!(desk.go_to(6437.4, 1029.0), "going to X 6437, Y 1029");
        assert_eq!(desk.orders.journey(), Journey::Going);
        assert!(desk.go_to_monster("wolf").is_ok());
        assert!(matches!(desk.orders.goal(), Some(Goal::Monster { .. })));
        assert_eq!(desk.orders.journey().words(), "on the way");
        assert_eq!(
            desk.go_to_hunt(6437.0, 1029.0, 30.0),
            "going to X 6437, Y 1029 to hunt within 30 of it"
        );
        assert_eq!(
            desk.go_to_area("mangyangs").unwrap(),
            "going to the hunting area Mangyangs, X 6811, Y 1197"
        );
        assert_eq!(
            desk.orders.goal(),
            Some(Goal::Place {
                x: 6811.0,
                y: 1197.0
            })
        );
        assert_eq!(
            desk.go_to_area("wolves").unwrap_err(),
            "no hunting area 'wolves': the profile has Mangyangs"
        );
    }
}
