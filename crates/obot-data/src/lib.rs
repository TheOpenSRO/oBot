//! The game's tables, read at run time from the player's own archive.
//!
//! oBot ships no game data. A player points it at the `Media.pk2` of their
//! own game files, and this crate reads what the bot needs from it, through
//! OpenSRO's own readers (`opensro_native`'s plain-Rust core): the archive
//! reader and the text-table decoder the game's client uses.
//!
//! What it reads today: the object table, the rows that say what each object
//! id on the wire is. Where a layout fact comes from is said beside it.

use std::collections::BTreeMap;
use std::fmt;

mod layers;
use layers::Layers;

pub mod skills;
pub use skills::{SkillRow, SkillTable, SKILL_INDEX};

pub mod teleport;
pub use teleport::{
    TeleportBuilding, TeleportLink, TeleportPoint, TeleportRule, TeleportTable, MAIN_WORLD,
    TELEPORT_BUILDINGS, TELEPORT_LINKS, TELEPORT_POINTS,
};

/// The table of the names of skills and equipment, as the game's client
/// reads it (OpenSRO's client, `ui/hud/hud_panels.gd`,
/// `SKILL_NAME_TABLE_PATH`).
pub const SKILL_NAMES: &str = "textdata_equip&skill.txt";

/// The column of a name table that holds the English text when it holds
/// any (OpenSRO's client, `ui/ui_text_table.gd`, `COL_ENGLISH`).
const COL_ENGLISH: usize = 8;
/// The first column of a name table that holds a language.
const FIRST_LANGUAGE_COL: usize = 3;

/// A name table's rows: each key's text, chosen as OpenSRO's client
/// chooses it (`ui/ui_text_table.gd`): only rows whose column 0 reads 1;
/// the first row of a key; column 8 when it holds Latin text that is not
/// "0", else the first such column after it, else the first from column 3.
/// A row with none is left out.
///
/// A newer archive's rows hold a number between the flag and the key, and
/// every later column is one further on: such a row is one whose column 1
/// is a number and whose column 2 is a key, `SN_` and more (measured on
/// the tables of one player's archive and of a pack made for it).
pub fn name_table(file: &str, data: &[u8]) -> Result<BTreeMap<String, String>, DataError> {
    let usable = |text: &str| {
        let text = text.trim();
        !text.is_empty() && text != "0" && text.chars().any(|c| c.is_ascii_alphabetic())
    };
    let mut out = BTreeMap::new();
    for mut cols in rows(file, data)? {
        if cols.len() < 2 || tables::strip(&cols[0]) != "1" {
            continue;
        }
        let numbered = tables::is_valid_int(tables::strip(&cols[1]))
            && cols
                .get(2)
                .is_some_and(|key| tables::strip(key).starts_with("SN_"));
        if numbered {
            cols.remove(1);
        }
        let key = tables::strip(&cols[1]);
        if key.is_empty() || out.contains_key(key) {
            continue;
        }
        let pick = |from: usize| cols.iter().skip(from).find(|text| usable(text));
        let text = cols
            .get(COL_ENGLISH)
            .filter(|text| usable(text))
            .or_else(|| pick(COL_ENGLISH + 1))
            .or_else(|| pick(FIRST_LANGUAGE_COL));
        if let Some(text) = text {
            out.insert(key.to_owned(), text.trim().to_owned());
        }
    }
    Ok(out)
}

/// The name table of objects: monsters, NPCs, places.
pub const OBJECT_NAMES: &str = "textdata_object.txt";

/// The table of the places monsters and NPCs are put at.
pub const SPAWN_PLACES: &str = "npcpos.txt";

/// A place an object is put at, from [`SPAWN_PLACES`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpawnPlace {
    /// The object's id, as in the object table.
    pub object: u32,
    /// The region's id: its x in the high byte, its y in the low.
    pub region: u16,
    /// The x, the height and the z, in the region's own coordinates.
    pub x: f32,
    /// See `x`.
    pub y: f32,
    /// See `x`.
    pub z: f32,
}

/// Reads the table of places: each row an object's id, a region's id, and
/// the x, height and z in the region's own coordinates, as OpenSRO's
/// `docs/WORLD_ISSUES.md` describes the table (every row five columns, no
/// facing) and its server spawns NPCs from it (`server/cmd/server/npcs.go`).
/// Rows that are not so are left out and counted.
pub fn spawn_places(file: &str, data: &[u8]) -> Result<(Vec<SpawnPlace>, usize), DataError> {
    let mut places = Vec::new();
    let mut skipped = 0;
    for cols in rows(file, data)? {
        let col = |i: usize| cols.get(i).map(|c| tables::strip(c));
        let place = (|| {
            Some(SpawnPlace {
                object: col(0)?.parse().ok()?,
                // Written signed: a dungeon's, whose x has its high bit
                // set, is negative. Its low 16 bits are the id, as
                // OpenSRO's client reads them (`npc/npc_table_reader.gd`).
                region: u16::try_from(col(1)?.parse::<i32>().ok()? & 0xffff).ok()?,
                x: col(2)?.parse().ok()?,
                y: col(3)?.parse().ok()?,
                z: col(4)?.parse().ok()?,
            })
        })();
        match place {
            Some(place) => places.push(place),
            None if cols.iter().all(|c| tables::strip(c).is_empty()) => {}
            None => skipped += 1,
        }
    }
    Ok((places, skipped))
}
use opensro_native::core::tables;

/// The folder of the text tables inside `Media.pk2` (OpenSRO's client,
/// `client/scripts/npc/npc_table_reader.gd`).
pub const TEXTDATA_DIR: &str = "server_dep\\silkroad\\textdata";

/// The file that lists the object table's part files by name, one a row
/// (the same reader's notes: "lists part-file names ... not rows").
pub const OBJECT_INDEX: &str = "characterdata.txt";

/// The file that lists the item table's part files by name
/// (`client/scripts/npc/item_table_reader.gd`: "the parts its index file
/// `textdata\\itemdata.txt` names, in that order").
pub const ITEM_INDEX: &str = "itemdata.txt";

/// Columns of a tab-split object row, counted from 0 (OpenSRO's
/// `server/internal/species/species.go`: `ColID`, `ColCodeName`,
/// `ColTypeID1` to `ColTypeID4`).
const COL_ID: usize = 1;
const COL_CODE_NAME: usize = 2;
const COL_TYPE_ID1: usize = 9;
/// The key of the row's name in [`OBJECT_NAMES`], `_RefObjCommon` column 5
/// (OpenSRO's `server/cmd/export-refdata`, `tbName`: "the name string id
/// (SN_NPC_*) at 5", in the prefix every object row shares; its server
/// names a monster by that key's text, `server/cmd/server/main.go`,
/// `monsterSpecs`).
const COL_NAME_KEY: usize = 5;
/// The rarity, `_RefObjCommon` column 15 (OpenSRO's
/// `server/cmd/export-refdata`, `fRarity`).
const COL_RARITY: usize = 15;
/// An item's class, itemdata column 61 (`server/cmd/export-refdata`,
/// `fItemClass`).
const COL_ITEM_CLASS: usize = 61;
/// A body's most health, characterdata column 59 (OpenSRO's
/// `server/internal/species/species.go`, `ColMaxHP`; its server gives a
/// pet this much health, and the game's client reads the same column for
/// a pet's bar).
const COL_MAX_HP: usize = 59;

/// Why the data could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataError {
    /// The archive could not be opened; the text is the reader's.
    Open(String),
    /// A file the data needs is not in the archive.
    Missing(String),
    /// A file could not be read from the archive.
    Read {
        /// The file.
        file: String,
        /// What went wrong.
        why: String,
    },
    /// A table's text could not be decoded.
    Table {
        /// The file.
        file: String,
        /// The decoder's reason.
        why: &'static str,
    },
}

impl fmt::Display for DataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DataError::Open(why) => f.write_str(why),
            DataError::Missing(file) => write!(f, "the archive has no {file}"),
            DataError::Read { file, why } => write!(f, "reading {file}: {why}"),
            DataError::Table { file, why } => write!(f, "{file} could not be decoded: {why}"),
        }
    }
}

impl std::error::Error for DataError {}

/// One row of the object table, or of the item table: the two share the
/// columns read here (OpenSRO's `server/cmd/export-refdata/main.go` reads an
/// item row's id, code name and type ids at the same positions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRow {
    /// The object's id: the reference id a spawn record on the wire starts
    /// with.
    pub id: u32,
    /// The row's code name.
    pub code_name: String,
    /// The key of its name in [`OBJECT_NAMES`], column 5; empty when the
    /// row has none.
    pub name_key: String,
    /// The four type ids, in the table's order.
    pub type_ids: [u8; 4],
    /// The rarity, column 15. For an item, in OpenSRO's server code
    /// (`refdata.Item.Rarity`): 0 normal, 2 a Seal item, 3 a set item, 6 a
    /// Seal set item. For a monster (`combat.Monster.Rarity`): 0 normal, 1
    /// champion, 3 and 8 unique, 4 giant, 5 titan, 6 elite. 0 when the row
    /// has no such column.
    pub rarity: u8,
    /// An item's class, column 61; for equipment its degree is
    /// `(class - 1) / 3 + 1` (OpenSRO's `server/internal/session/switcher.go`,
    /// `itemDegree`). 0 when the row has no such column, and in the object
    /// table, where the column is another's.
    pub class: u32,
    /// A body's most health, column 59: a pet's, since each level of a pet
    /// has its own row. 0 when the row has no such column, and in the
    /// item table, where the column is another's.
    pub max_hp: u32,
}

/// The object table: every row of every part file, by id.
#[derive(Debug, Clone, Default)]
pub struct ObjectTable {
    rows: BTreeMap<u32, ObjectRow>,
    skipped: usize,
}

impl ObjectTable {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the rows of one part file, given the file's bytes. `file` is
    /// only used to name the file in an error.
    ///
    /// A row is an object row when it has an id that is a whole number and
    /// a code name, as the game's own reader decides it; any other row (a
    /// header, a blank line) is passed over. An object row whose id or type
    /// ids cannot be used is left out and counted ([`ObjectTable::skipped`]).
    /// A later row with an id already present replaces the earlier one, as
    /// in the game's reader, which merges in row order.
    pub fn add_part(&mut self, file: &str, data: &[u8]) -> Result<(), DataError> {
        for cols in rows(file, data)? {
            if cols.len() <= COL_CODE_NAME {
                continue;
            }
            let id_text = tables::strip(&cols[COL_ID]);
            let code_name = tables::strip(&cols[COL_CODE_NAME]);
            if !tables::is_valid_int(id_text) || code_name.is_empty() {
                continue;
            }
            match (u32::try_from(tables::to_int(id_text)), type_ids(&cols)) {
                (Ok(id), Some(type_ids)) => {
                    let small = |col: usize| {
                        cols.get(col)
                            .map(|text| tables::strip(text))
                            .filter(|text| tables::is_valid_int(text))
                            .and_then(|text| u32::try_from(tables::to_int(text)).ok())
                            .unwrap_or(0)
                    };
                    let row = ObjectRow {
                        id,
                        code_name: code_name.to_owned(),
                        name_key: cols
                            .get(COL_NAME_KEY)
                            .map(|text| tables::strip(text).to_owned())
                            .unwrap_or_default(),
                        type_ids,
                        rarity: u8::try_from(small(COL_RARITY)).unwrap_or(0),
                        class: if type_ids[0] == 3 {
                            small(COL_ITEM_CLASS)
                        } else {
                            0
                        },
                        max_hp: if type_ids[0] == 1 {
                            small(COL_MAX_HP)
                        } else {
                            0
                        },
                    };
                    self.rows.insert(id, row);
                }
                _ => self.skipped += 1,
            }
        }
        Ok(())
    }

    /// Adds one row, in place of any of the same id.
    pub fn insert(&mut self, row: ObjectRow) {
        self.rows.insert(row.id, row);
    }

    /// The row of an id.
    pub fn get(&self, id: u32) -> Option<&ObjectRow> {
        self.rows.get(&id)
    }

    /// How many rows the table holds.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the table holds no rows.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many object rows were left out because their id or type ids
    /// could not be used.
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// Every row, in id order.
    pub fn iter(&self) -> impl Iterator<Item = &ObjectRow> {
        self.rows.values()
    }
}

/// The four type ids of a row, when all four are whole numbers from 0 to
/// 255.
fn type_ids(cols: &[String]) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    for (i, slot) in out.iter_mut().enumerate() {
        let text = tables::strip(cols.get(COL_TYPE_ID1 + i)?);
        if !tables::is_valid_int(text) {
            return None;
        }
        *slot = u8::try_from(tables::to_int(text)).ok()?;
    }
    Some(out)
}

/// A table's rows, each split on tabs, decoded as the game's reader decodes
/// them: UTF-16 after a byte order mark.
///
/// A file that holds nothing but the byte order mark has no rows. The
/// game's reader reaches the same result by a second attempt, as UTF-8,
/// when the UTF-16 decode comes out empty; that second attempt is not
/// ported, so any other file that does not decode as UTF-16 is an error
/// here.
fn rows(file: &str, data: &[u8]) -> Result<Vec<Vec<String>>, DataError> {
    if data == [0xFF, 0xFE] {
        return Ok(Vec::new());
    }
    let (cells, ends) = tables::split_rows(data, true).map_err(|fallback| DataError::Table {
        file: file.to_owned(),
        why: fallback.0,
    })?;
    let mut cells = cells.into_iter();
    let mut out = Vec::with_capacity(ends.len());
    let mut from = 0usize;
    for end in ends {
        let end = usize::try_from(end).unwrap_or(from).max(from);
        out.push(cells.by_ref().take(end - from).collect());
        from = end;
    }
    Ok(out)
}

/// The names an index file lists: the first field of each row that has one.
pub fn index_names(file: &str, data: &[u8]) -> Result<Vec<String>, DataError> {
    Ok(rows(file, data)?
        .iter()
        .filter_map(|cols| cols.first())
        .map(|name| tables::strip(name))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect())
}

/// A player's `Media.pk2`, open for reading.
/// One of the player's own archives, read file by file: the `Data.pk2`
/// and the `Map.pk2` that hold the game's map.
pub struct GameFiles {
    layers: Layers,
}

impl GameFiles {
    /// Opens the archive at `path`.
    pub fn open(path: &str) -> Result<Self, DataError> {
        Self::open_with(path, &[])
    }

    /// Opens the archive at `path` under the player's `packs`: see
    /// [`Media::open_with`].
    pub fn open_with(path: &str, packs: &[String]) -> Result<Self, DataError> {
        Layers::open(path, packs).map(|layers| GameFiles { layers })
    }

    /// The bytes of the file at `path` inside the archive; `None` when
    /// the archive has no such file.
    pub fn file(&self, path: &str) -> Result<Option<Vec<u8>>, DataError> {
        self.layers.file(path)
    }
}

/// The game's tables, in the player's own `Media.pk2`.
pub struct Media {
    layers: Layers,
}

impl Media {
    /// Opens the archive at `path`.
    pub fn open(path: &str) -> Result<Self, DataError> {
        Self::open_with(path, &[])
    }

    /// Opens the archive at `path` under the player's `packs`, each a
    /// `.pk3`, `.zip` or `.pk2`, or a folder of loose files: a file is
    /// read from the last of them that has it, and from the archive when
    /// none has, as OpenSRO's client reads it. A pack that cannot be
    /// opened is left out ([`Media::problems`]).
    pub fn open_with(path: &str, packs: &[String]) -> Result<Self, DataError> {
        Layers::open(path, packs).map(|layers| Media { layers })
    }

    /// The packs that could not be opened, and why.
    pub fn problems(&self) -> &[String] {
        self.layers.problems()
    }

    /// The bytes of one text table, by its file name.
    pub fn text_table(&self, name: &str) -> Result<Vec<u8>, DataError> {
        let path = format!("{TEXTDATA_DIR}\\{name}");
        self.layers.file(&path)?.ok_or(DataError::Missing(path))
    }

    /// The object table: the index file's part files, in the index's order.
    /// Also returns the part files' names.
    pub fn objects(&self) -> Result<(ObjectTable, Vec<String>), DataError> {
        self.table(OBJECT_INDEX)
    }

    /// The item table, read the same way from its own index.
    pub fn items(&self) -> Result<(ObjectTable, Vec<String>), DataError> {
        self.table(ITEM_INDEX)
    }

    /// The skill table, read from its own index. Also returns the part
    /// files' names.
    pub fn skills(&self) -> Result<(SkillTable, Vec<String>), DataError> {
        let parts = index_names(SKILL_INDEX, &self.text_table(SKILL_INDEX)?)?;
        let mut table = SkillTable::new();
        for part in &parts {
            table.add_part(part, &self.text_table(part)?)?;
        }
        Ok((table, parts))
    }

    /// The places monsters and NPCs are put at. See [`spawn_places`].
    pub fn spawn_places(&self) -> Result<(Vec<SpawnPlace>, usize), DataError> {
        spawn_places(SPAWN_PLACES, &self.text_table(SPAWN_PLACES)?)
    }

    /// The teleport network. See [`TeleportTable::read`].
    pub fn teleports(&self) -> Result<TeleportTable, DataError> {
        TeleportTable::read(
            &self.text_table(TELEPORT_POINTS)?,
            &self.text_table(TELEPORT_LINKS)?,
            &self.text_table(TELEPORT_BUILDINGS)?,
        )
    }

    /// The names of objects, by key. See [`name_table`].
    pub fn object_names(&self) -> Result<BTreeMap<String, String>, DataError> {
        name_table(OBJECT_NAMES, &self.text_table(OBJECT_NAMES)?)
    }

    /// The names of skills and equipment, by key. See [`name_table`].
    pub fn skill_names(&self) -> Result<BTreeMap<String, String>, DataError> {
        name_table(SKILL_NAMES, &self.text_table(SKILL_NAMES)?)
    }

    fn table(&self, index: &str) -> Result<(ObjectTable, Vec<String>), DataError> {
        let parts = index_names(index, &self.text_table(index)?)?;
        let mut table = ObjectTable::new();
        for part in &parts {
            table.add_part(part, &self.text_table(part)?)?;
        }
        Ok((table, parts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensro_native::core::pk2::{
        synth, BLOCK_SIZE, ENTRY_SIZE, ENTRY_TYPE_FILE, ENTRY_TYPE_FOLDER, HEADER_SIZE,
    };
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Text as the game's tables hold it: UTF-16, little endian, with a
    /// byte order mark.
    fn utf16(text: &str) -> Vec<u8> {
        let mut out = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    /// An object row with the given id, code name and type ids; every other
    /// field is filler.
    fn row(id: &str, code: &str, types: [&str; 4]) -> String {
        let mut cols = vec!["1", id, code, "xxx", "xxx", "SN_X", "xxx", "0", "0"];
        cols.extend(types);
        cols.push("0");
        cols.join("\t")
    }

    /// A synthetic archive holding `files` in the text-table folder, written
    /// to a temporary file that is removed when the value is dropped.
    struct TempArchive(std::path::PathBuf);

    impl TempArchive {
        fn new(files: &[(&str, Vec<u8>)], encrypted: bool) -> Self {
            assert!(files.len() < 19, "one directory block");
            // Header, then four directory blocks: the root and one for each
            // folder of the path, then the files' bytes.
            let block = |n: u32| HEADER_SIZE as u32 + n * BLOCK_SIZE as u32;
            let mut blocks = vec![vec![0u8; BLOCK_SIZE]; 4];
            let put = |b: &mut Vec<u8>, i: usize, e: [u8; ENTRY_SIZE]| {
                b[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE].copy_from_slice(&e);
            };
            for (i, folder) in ["server_dep", "silkroad", "textdata"].iter().enumerate() {
                let next = block(i as u32 + 1);
                put(
                    &mut blocks[i],
                    0,
                    synth::entry(ENTRY_TYPE_FOLDER, folder, next, 0, 0),
                );
            }
            let mut payload = Vec::new();
            for (i, (name, data)) in files.iter().enumerate() {
                let at = block(4) + payload.len() as u32;
                put(
                    &mut blocks[3],
                    i,
                    synth::entry(ENTRY_TYPE_FILE, name, at, data.len() as u32, 0),
                );
                payload.extend_from_slice(data);
            }
            let mut image = synth::header(encrypted);
            for mut b in blocks {
                if encrypted {
                    synth::encrypt_block(&mut b);
                }
                image.extend(b);
            }
            image.extend(payload);

            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "obot-data-test-{}-{}.pk2",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::write(&path, image).unwrap();
            TempArchive(path)
        }

        fn open(&self) -> Media {
            Media::open(self.0.to_str().unwrap()).unwrap()
        }
    }

    impl Drop for TempArchive {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn a_part_gives_its_object_rows() {
        let text = [
            row("100", "OBJ_ONE", ["1", "2", "2", "0"]),
            row("101", "OBJ_TWO", ["1", "1", "0", "0"]),
        ]
        .join("\r\n");
        let mut table = ObjectTable::new();
        table.add_part("part", &utf16(&text)).unwrap();
        assert_eq!(table.len(), 2);
        assert_eq!(table.skipped(), 0);
        assert_eq!(
            table.get(100),
            Some(&ObjectRow {
                id: 100,
                code_name: "OBJ_ONE".to_owned(),
                name_key: "SN_X".to_owned(),
                type_ids: [1, 2, 2, 0],
                rarity: 0,
                class: 0,
                max_hp: 0,
            })
        );
        assert_eq!(table.get(101).unwrap().type_ids, [1, 1, 0, 0]);
        assert!(table.get(102).is_none());
        assert_eq!(table.iter().map(|r| r.id).collect::<Vec<_>>(), [100, 101]);
    }

    #[test]
    fn a_name_is_chosen_as_the_client_chooses_it() {
        let text = [
            "1\tSN_A\t\t\t\t\t\t\tBloody Strike",
            // Column 8 is "0": the first Latin text after it.
            "1\tSN_B\t\t\t\t\t\t\t0\t\tWind Cut",
            // Nothing from column 8 on: the first from column 3.
            "1\tSN_C\t\t\u{d55c}\tHeavy Blow",
            // A later row of the same key, a row out of service, no text.
            "1\tSN_A\t\t\t\t\t\t\tOther",
            "0\tSN_D\t\t\t\t\t\t\tHidden",
            "1\tSN_E\t\t\t\t\t\t\t0",
        ]
        .join("\r\n");
        // The same rows with a number before the key.
        let numbered = text.replace("\tSN_", "\t7790\tSN_");
        assert_eq!(
            name_table("t", &utf16(&numbered)).unwrap(),
            name_table("t", &utf16(&text)).unwrap()
        );
        let names = name_table("t", &utf16(&text)).unwrap();
        assert_eq!(names.get("SN_A").map(String::as_str), Some("Bloody Strike"));
        assert_eq!(names.get("SN_B").map(String::as_str), Some("Wind Cut"));
        assert_eq!(names.get("SN_C").map(String::as_str), Some("Heavy Blow"));
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn rows_that_are_not_object_rows_are_passed_over() {
        let text = [
            "// a comment line".to_owned(),
            String::new(),
            "1\tnot-a-number\tOBJ_X\t\t\t\t\t\t\t1\t2\t2\t0".to_owned(),
            "1\t7\t \t\t\t\t\t\t\t1\t2\t2\t0".to_owned(),
            "1\t8".to_owned(),
            row("9", "OBJ_KEPT", ["1", "2", "1", "1"]),
        ]
        .join("\n");
        let mut table = ObjectTable::new();
        table.add_part("part", &utf16(&text)).unwrap();
        assert_eq!(table.iter().map(|r| r.id).collect::<Vec<_>>(), [9]);
        assert_eq!(table.skipped(), 0);
    }

    #[test]
    fn object_rows_that_cannot_be_used_are_counted() {
        let text = [
            row("1", "OBJ_SHORT", ["1", "2", "2", "0"])
                .rsplitn(3, '\t')
                .last()
                .unwrap()
                .to_owned(), // the row ends before its last type id
            row("2", "OBJ_WORD", ["1", "x", "2", "0"]),
            row("3", "OBJ_BIG", ["1", "256", "2", "0"]),
            row("-4", "OBJ_NEG", ["1", "2", "2", "0"]),
            row("5", "OBJ_GOOD", ["1", "2", "2", "0"]),
        ]
        .join("\n");
        let mut table = ObjectTable::new();
        table.add_part("part", &utf16(&text)).unwrap();
        assert_eq!(table.iter().map(|r| r.id).collect::<Vec<_>>(), [5]);
        assert_eq!(table.skipped(), 4);
    }

    #[test]
    fn a_later_row_replaces_an_earlier_one_with_the_same_id() {
        let mut table = ObjectTable::new();
        table
            .add_part("a", &utf16(&row("5", "OBJ_OLD", ["1", "2", "2", "0"])))
            .unwrap();
        table
            .add_part("b", &utf16(&row("5", "OBJ_NEW", ["1", "2", "1", "0"])))
            .unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table.get(5).unwrap().code_name, "OBJ_NEW");
    }

    #[test]
    fn an_empty_part_adds_nothing() {
        let mut table = ObjectTable::new();
        table.add_part("part", &[]).unwrap();
        assert!(table.is_empty());
    }

    #[test]
    fn a_part_that_is_only_a_byte_order_mark_adds_nothing() {
        let mut table = ObjectTable::new();
        table.add_part("part", &[0xFF, 0xFE]).unwrap();
        assert!(table.is_empty());
    }

    #[test]
    fn a_part_that_is_not_utf16_is_an_error() {
        let mut table = ObjectTable::new();
        // A second byte order mark and nothing else decodes to nothing.
        let err = table
            .add_part("part", &[0xFF, 0xFE, 0xFF, 0xFE])
            .unwrap_err();
        assert!(matches!(err, DataError::Table { file, .. } if file == "part"));
    }

    #[test]
    fn an_index_lists_names() {
        let names = index_names("index", &utf16("part_a.txt\r\n\r\n  part_b.txt  \r\n")).unwrap();
        assert_eq!(names, ["part_a.txt", "part_b.txt"]);
    }

    #[test]
    fn reads_the_object_table_from_an_archive() {
        for encrypted in [false, true] {
            let archive = TempArchive::new(
                &[
                    (OBJECT_INDEX, utf16("objects_a.txt\r\nobjects_b.txt\r\n")),
                    (
                        "objects_a.txt",
                        utf16(&row("100", "OBJ_ONE", ["1", "2", "2", "0"])),
                    ),
                    (
                        "objects_b.txt",
                        utf16(&row("200", "OBJ_TWO", ["1", "1", "0", "0"])),
                    ),
                ],
                encrypted,
            );
            let (table, parts) = archive.open().objects().unwrap();
            assert_eq!(parts, ["objects_a.txt", "objects_b.txt"]);
            assert_eq!(table.len(), 2);
            assert_eq!(table.get(200).unwrap().code_name, "OBJ_TWO");
        }
    }

    #[test]
    fn reads_the_item_table_from_its_own_index() {
        let archive = TempArchive::new(
            &[
                (OBJECT_INDEX, utf16("objects_a.txt")),
                (
                    "objects_a.txt",
                    utf16(&row("100", "OBJ_ONE", ["1", "2", "2", "0"])),
                ),
                (ITEM_INDEX, utf16("items_a.txt")),
                (
                    "items_a.txt",
                    utf16(&row("100", "ITEM_ONE", ["3", "1", "6", "2"])),
                ),
            ],
            false,
        );
        let media = archive.open();
        let (items, parts) = media.items().unwrap();
        assert_eq!(parts, ["items_a.txt"]);
        assert_eq!(items.get(100).unwrap().type_ids, [3, 1, 6, 2]);
        assert_eq!(
            media.objects().unwrap().0.get(100).unwrap().type_ids,
            [1, 2, 2, 0]
        );
    }

    #[test]
    fn file_names_are_found_whatever_their_case() {
        let archive = TempArchive::new(
            &[
                ("CharacterData.txt", utf16("Objects_A.txt")),
                (
                    "OBJECTS_A.TXT",
                    utf16(&row("100", "OBJ_ONE", ["1", "2", "2", "0"])),
                ),
            ],
            false,
        );
        let (table, _) = archive.open().objects().unwrap();
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn a_missing_file_is_named() {
        let archive = TempArchive::new(&[(OBJECT_INDEX, utf16("gone.txt"))], false);
        let err = archive.open().objects().unwrap_err();
        assert_eq!(err, DataError::Missing(format!("{TEXTDATA_DIR}\\gone.txt")));
        let empty = TempArchive::new(&[], false);
        assert!(matches!(empty.open().objects(), Err(DataError::Missing(_))));
    }

    #[test]
    fn a_pack_goes_before_the_archive_and_a_later_pack_before_an_earlier() {
        use opensro_native::core::pk3::synth::{build, Item};
        let dir = std::env::temp_dir().join(format!("obot-data-test-{}-packs", std::process::id()));
        let loose = dir.join("custom/Server_dep/silkroad/TextData");
        std::fs::create_dir_all(&loose).unwrap();
        let table = |name: &str| format!("{TEXTDATA_DIR}/{name}").replace('\\', "/");
        let pack = |name: &str, files: &[(&str, &[u8])], deflate: bool| {
            let items: Vec<Item> = files
                .iter()
                .map(|(file, data)| Item::new(&table(file), data, deflate))
                .collect();
            let path = dir.join(name);
            std::fs::write(&path, build(&items, false)).unwrap();
            path.to_str().unwrap().to_owned()
        };
        let base = TempArchive::new(
            &[
                ("a.txt", b"base a".to_vec()),
                ("b.txt", b"base b".to_vec()),
                ("c.txt", b"base c".to_vec()),
                ("d.txt", b"base d".to_vec()),
            ],
            true,
        );
        std::fs::write(loose.join("D.TXT"), b"loose d").unwrap();
        let packs = [
            pack("one.pk3", &[("b.txt", b"one b"), ("c.txt", b"one c")], true),
            dir.join("gone.pk3").to_str().unwrap().to_owned(),
            pack(
                "two.zip",
                &[("c.txt", b"two c"), ("e.txt", b"two e")],
                false,
            ),
            dir.join("custom").to_str().unwrap().to_owned(),
        ];
        let media = Media::open_with(base.0.to_str().unwrap(), &packs).unwrap();
        let read = |name: &str| {
            media
                .text_table(name)
                .map(|d| String::from_utf8(d).unwrap())
        };
        assert_eq!(read("a.txt").unwrap(), "base a");
        assert_eq!(read("b.txt").unwrap(), "one b");
        assert_eq!(read("c.txt").unwrap(), "two c");
        assert_eq!(read("d.txt").unwrap(), "loose d");
        assert_eq!(read("e.txt").unwrap(), "two e");
        assert!(matches!(read("f.txt"), Err(DataError::Missing(_))));
        assert_eq!(media.problems().len(), 1, "{:?}", media.problems());
        assert!(media.problems()[0].contains("gone.pk3"));
        // Nothing outside the folder is reachable.
        assert!(!matches!(media.layers.file("..\\one.pk3"), Ok(Some(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_not_an_archive_is_refused() {
        let path = std::env::temp_dir().join(format!("obot-data-test-{}-bad", std::process::id()));
        std::fs::write(&path, b"not an archive").unwrap();
        let result = Media::open(path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(matches!(result, Err(DataError::Open(_))));
    }

    #[test]
    fn reads_the_places_objects_are_put_at() {
        let data = utf16(
            "2023\t25257\t659.5\t0.0\t981.25\r\n\r\nnot\ta\trow\r\n2030\t25000\t10\t-1.5\t20\r\n1971\t-32767\t605.5\t-9.5\t202.5\r\n",
        );
        let (places, skipped) = spawn_places(SPAWN_PLACES, &data).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(
            places,
            [
                SpawnPlace {
                    object: 2023,
                    region: 25257,
                    x: 659.5,
                    y: 0.0,
                    z: 981.25
                },
                SpawnPlace {
                    object: 2030,
                    region: 25000,
                    x: 10.0,
                    y: -1.5,
                    z: 20.0
                },
                // A dungeon's region: x 128, y 1.
                SpawnPlace {
                    object: 1971,
                    region: 0x8001,
                    x: 605.5,
                    y: -9.5,
                    z: 202.5
                },
            ]
        );
    }
}
