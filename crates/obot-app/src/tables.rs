//! The tables of the player's own game files.

use obot_data::{Media, ObjectTable, SkillTable};
use obot_link_clientless::spawn::RefTypes;

/// The object and item tables of the player's own game files, as the link
/// asks for them.
pub struct Tables {
    /// The object table: characters, monsters, NPCs.
    pub objects: ObjectTable,
    /// The item table.
    pub items: ObjectTable,
    /// The skill table, when the files have one this build can read.
    pub skills: Option<SkillTable>,
    /// Why the skill table was not read, when it was not. The world is
    /// read without it, so this is told and is not a failure.
    pub skills_problem: Option<String>,
}

impl Tables {
    /// Reads the tables from the `Media.pk2` at `media`.
    pub fn load(media: &str) -> Result<Self, String> {
        let media = Media::open(media).map_err(|e| e.to_string())?;
        let (objects, _) = media.objects().map_err(|e| e.to_string())?;
        let (items, _) = media.items().map_err(|e| e.to_string())?;
        let (skills, skills_problem) = match media.skills() {
            Ok((skills, _)) => (Some(skills), None),
            Err(e) => (None, Some(e.to_string())),
        };
        Ok(Tables {
            objects,
            items,
            skills,
            skills_problem,
        })
    }
}

/// The type ids of the items whose use restores the user's own health and
/// mana, as OpenSRO's server sorts them (`useitem.go`): 3/3/1 with a last
/// id of 1 for health, 2 for mana, 3 for both.
const RECOVERY: [u8; 3] = [3, 3, 1];

impl Tables {
    /// The ids of the items that restore health, then of those that restore
    /// mana.
    pub fn potions(&self) -> (Vec<i64>, Vec<i64>) {
        let of = |kinds: [u8; 2]| {
            self.items
                .iter()
                .filter(|row| row.type_ids[..3] == RECOVERY && kinds.contains(&row.type_ids[3]))
                .map(|row| i64::from(row.id))
                .collect()
        };
        (of([1, 3]), of([2, 3]))
    }

    /// The ids of the return scrolls: in OpenSRO's server code an item is
    /// one when its type ids are 3, 3, 3 and 1.
    pub fn return_scrolls(&self) -> Vec<i64> {
        self.items
            .iter()
            .filter(|row| row.type_ids == [3, 3, 3, 1])
            .map(|row| i64::from(row.id))
            .collect()
    }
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
}
