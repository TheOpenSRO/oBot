//! The skill table.
//!
//! The columns read here are the ones OpenSRO's own exporter reads
//! (`server/cmd/export-refdata/main.go`, the `sk…` column constants), at
//! the same positions, counted from 0 in a tab-split row.

use std::collections::BTreeMap;

use opensro_native::core::tables;

use crate::{rows, DataError};

/// The index file that lists the skill table's part files.
pub const SKILL_INDEX: &str = "skilldata.txt";

const COL_ID: usize = 1;
const COL_GROUP: usize = 2;
const COL_CODE_NAME: usize = 3;
const COL_LEVEL: usize = 7;
const COL_REUSE_DELAY: usize = 14;
const COL_RANGE: usize = 21;
const COL_TARGET_REQUIRED: usize = 22;
const COL_MASTERY: usize = 34;
const COL_MASTERY_LEVEL: usize = 36;
const COL_LEARN_SP: usize = 46;
const COL_CONSUME_MP: usize = 53;
/// The skill's name, as a key of the skill-name table (`UI_SkillName`, an
/// `SN_SKILL_*` key: OpenSRO's client, `ui/hud/hud_panels.gd`).
const COL_NAME: usize = 62;
/// The exporter takes a row for a skill only when it reaches past this
/// column.
const COL_LAST: usize = 62;

/// One row of the skill table: one level of one skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRow {
    /// The id of this level of the skill: what a use or a learn names.
    pub id: u32,
    /// The id every level of the skill shares.
    pub group: u32,
    /// The row's code name.
    pub code_name: String,
    /// Which level of the skill the row is.
    pub level: u32,
    /// The time before the skill can be used again, in milliseconds.
    pub reuse_ms: u32,
    /// The skill's own range in world units; 0 for the weapon's.
    pub range: u32,
    /// Whether the skill needs a target.
    pub target_required: bool,
    /// The mastery the skill belongs to; 0 for none.
    pub mastery: u32,
    /// The level of that mastery the skill needs.
    pub mastery_level: u32,
    /// The skill points learning it costs.
    pub learn_sp: u32,
    /// The mana a use costs.
    pub mana: u32,
    /// The key of the skill's name in the skill-name table
    /// ([`crate::SKILL_NAMES`]).
    pub name_key: String,
}

/// The skill table: every row of every part file, by id.
#[derive(Debug, Clone, Default)]
pub struct SkillTable {
    rows: BTreeMap<u32, SkillRow>,
    skipped: usize,
}

/// A whole number from a column: nothing for an empty one, as the exporter
/// reads it, and `None` for anything that is not a number that fits.
fn number(cols: &[String], col: usize) -> Option<u32> {
    let text = tables::strip(cols.get(col)?);
    if text.is_empty() {
        return Some(0);
    }
    if !tables::is_valid_int(text) {
        return None;
    }
    u32::try_from(tables::to_int(text)).ok()
}

impl SkillTable {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the rows of one part file, given the file's bytes. `file` is
    /// only used to name the file in an error.
    ///
    /// A row is a skill row when it is long enough and its id is a whole
    /// number; any other row is passed over. A skill row with a column
    /// that cannot be used is left out and counted
    /// ([`SkillTable::skipped`]). A later row with an id already present
    /// replaces the earlier one.
    pub fn add_part(&mut self, file: &str, data: &[u8]) -> Result<(), DataError> {
        for cols in rows(file, data)? {
            if cols.len() <= COL_LAST || !tables::is_valid_int(tables::strip(&cols[COL_ID])) {
                continue;
            }
            match Self::row(&cols) {
                Some(row) => {
                    self.rows.insert(row.id, row);
                }
                None => self.skipped += 1,
            }
        }
        Ok(())
    }

    fn row(cols: &[String]) -> Option<SkillRow> {
        let code_name = tables::strip(&cols[COL_CODE_NAME]);
        if code_name.is_empty() {
            return None;
        }
        Some(SkillRow {
            id: number(cols, COL_ID)?,
            group: number(cols, COL_GROUP)?,
            code_name: code_name.to_owned(),
            level: number(cols, COL_LEVEL)?,
            reuse_ms: number(cols, COL_REUSE_DELAY)?,
            range: number(cols, COL_RANGE)?,
            target_required: number(cols, COL_TARGET_REQUIRED)? != 0,
            mastery: number(cols, COL_MASTERY)?,
            mastery_level: number(cols, COL_MASTERY_LEVEL)?,
            learn_sp: number(cols, COL_LEARN_SP)?,
            mana: number(cols, COL_CONSUME_MP)?,
            name_key: tables::strip(cols.get(COL_NAME)?).to_owned(),
        })
    }

    /// Adds one row, in place of any of the same id.
    pub fn insert(&mut self, row: SkillRow) {
        self.rows.insert(row.id, row);
    }

    /// The row of an id.
    pub fn get(&self, id: u32) -> Option<&SkillRow> {
        self.rows.get(&id)
    }

    /// How many rows the table holds.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the table holds no row.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many skill rows were left out because a column could not be
    /// used.
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// The rows, by id.
    pub fn iter(&self) -> impl Iterator<Item = &SkillRow> {
        self.rows.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u8> {
        let mut out = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    /// A skill row of 70 columns, all "0" but the ones given.
    fn row(set: &[(usize, &str)]) -> String {
        let mut cols = vec!["0"; 70];
        for (col, value) in set {
            cols[*col] = value;
        }
        cols.join("\t")
    }

    #[test]
    fn reads_the_columns_of_a_skill_row() {
        let text = [
            row(&[
                (COL_ID, "31"),
                (COL_GROUP, "9"),
                (COL_CODE_NAME, "SKILL_TEST_A_02"),
                (COL_LEVEL, "2"),
                (COL_REUSE_DELAY, "4500"),
                (COL_RANGE, "60"),
                (COL_TARGET_REQUIRED, "1"),
                (COL_MASTERY, "300"),
                (COL_MASTERY_LEVEL, "12"),
                (COL_LEARN_SP, "15"),
                (COL_CONSUME_MP, "98"),
            ]),
            // An empty column is nothing.
            row(&[
                (COL_ID, "32"),
                (COL_CODE_NAME, "SKILL_TEST_B_01"),
                (COL_RANGE, ""),
            ]),
        ]
        .join("\r\n");
        let mut table = SkillTable::new();
        table.add_part("part", &utf16(&text)).unwrap();
        assert_eq!((table.len(), table.skipped()), (2, 0));
        assert_eq!(
            table.get(31),
            Some(&SkillRow {
                id: 31,
                group: 9,
                code_name: "SKILL_TEST_A_02".to_owned(),
                level: 2,
                reuse_ms: 4500,
                range: 60,
                target_required: true,
                mastery: 300,
                mastery_level: 12,
                learn_sp: 15,
                mana: 98,
                name_key: "0".to_owned(),
            })
        );
        let plain = table.get(32).unwrap();
        assert_eq!((plain.reuse_ms, plain.mana, plain.range), (0, 0, 0));
        assert!(!plain.target_required);
        assert_eq!(table.iter().map(|r| r.id).collect::<Vec<_>>(), [31, 32]);
    }

    #[test]
    fn passes_over_what_is_no_skill_row_and_counts_what_it_cannot_use() {
        let short = ["1", "40", "9", "SKILL_SHORT"].join("\t");
        let text = [
            "// a comment".to_owned(),
            short,
            row(&[(COL_ID, "x"), (COL_CODE_NAME, "SKILL_NO_ID")]),
            row(&[
                (COL_ID, "41"),
                (COL_CODE_NAME, "SKILL_BAD"),
                (COL_CONSUME_MP, "many"),
            ]),
            row(&[
                (COL_ID, "42"),
                (COL_CODE_NAME, "SKILL_NEG"),
                (COL_REUSE_DELAY, "-5"),
            ]),
            row(&[(COL_ID, "43"), (COL_CODE_NAME, "")]),
            row(&[
                (COL_ID, "44"),
                (COL_CODE_NAME, "SKILL_OLD"),
                (COL_LEVEL, "1"),
            ]),
            row(&[
                (COL_ID, "44"),
                (COL_CODE_NAME, "SKILL_NEW"),
                (COL_LEVEL, "2"),
            ]),
        ]
        .join("\r\n");
        let mut table = SkillTable::new();
        table.add_part("part", &utf16(&text)).unwrap();
        assert_eq!((table.len(), table.skipped()), (1, 3));
        // The later row of an id replaces the earlier one.
        assert_eq!(table.get(44).unwrap().code_name, "SKILL_NEW");
        assert!(!table.is_empty());
    }
}
