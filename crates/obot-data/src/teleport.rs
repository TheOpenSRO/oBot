//! The teleport network: the points a teleport starts or ends at, the links
//! between them, and the gate buildings.
//!
//! The three tables are text tables in `Media.pk2`'s text folder. Their
//! columns are the ones OpenSRO's server reads, as its export documents
//! them (`server/cmd/export-refdata/main.go`, the `tp*`, `tl*` and `tb*`
//! constants, and `docs/protocol/teleport_network.md`): column 0 of
//! `teleportdata.txt` and `teleportlink.txt` is a service flag, and a row
//! whose flag is 0 is never read by the game.

use crate::{rows, tables, DataError};

/// The points: gates, ferries and the like, each with its place.
pub const TELEPORT_POINTS: &str = "teleportdata.txt";

/// The links: which point leads to which, for what fee, under what rules.
pub const TELEPORT_LINKS: &str = "teleportlink.txt";

/// The gate buildings: the objects a player talks to at a gate.
pub const TELEPORT_BUILDINGS: &str = "teleportbuilding.txt";

/// The world every open-world point is in (`teleportdata.txt` column 12,
/// OpenSRO's `teleport.MainWorld`).
pub const MAIN_WORLD: u32 = 1;

/// One point of `teleportdata.txt`.
#[derive(Debug, Clone, PartialEq)]
pub struct TeleportPoint {
    /// Its id, which links and the server's teleport name.
    pub id: u32,
    /// Its code name, such as `GATE_CH`.
    pub code: String,
    /// The object the point belongs to: a gate building, or an NPC such as
    /// a ferry's; 0 for none.
    pub object: u32,
    /// The region's id: its x in the high byte, its y in the low. A
    /// dungeon's is written negative; its low 16 bits are kept.
    pub region: u16,
    /// The x, the height and the z, in the region's own coordinates: where
    /// a teleport to the point puts the character.
    pub x: f32,
    /// See `x`.
    pub y: f32,
    /// See `x`.
    pub z: f32,
    /// The game world it is in; [`MAIN_WORLD`] for the open world.
    pub world: u32,
}

/// One rule of a link: a type and two data words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeleportRule {
    /// The rule's type: 1 is a level range, the others are other tests.
    pub kind: u32,
    /// The first data word.
    pub d1: i64,
    /// The second data word.
    pub d2: i64,
}

/// One link of `teleportlink.txt`.
#[derive(Debug, Clone, PartialEq)]
pub struct TeleportLink {
    /// The point it starts at.
    pub from: u32,
    /// The point it leads to.
    pub to: u32,
    /// Its fee in gold.
    pub fee: u64,
    /// Its rules whose type is not 0, in the table's order.
    pub rules: Vec<TeleportRule>,
}

/// One gate building of `teleportbuilding.txt`.
#[derive(Debug, Clone, PartialEq)]
pub struct TeleportBuilding {
    /// Its object id.
    pub id: u32,
    /// Its code name, such as `STORE_CH_GATE`.
    pub code: String,
    /// The region's id, as for a point.
    pub region: u16,
    /// Where it stands, in the region's own coordinates.
    pub x: f32,
    /// See `x`.
    pub y: f32,
    /// See `x`.
    pub z: f32,
}

/// The whole network.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeleportTable {
    /// The points.
    pub points: Vec<TeleportPoint>,
    /// The links.
    pub links: Vec<TeleportLink>,
    /// The gate buildings.
    pub buildings: Vec<TeleportBuilding>,
    /// Rows left out because they were not as described.
    pub skipped: usize,
}

const TP_SERVICE: usize = 0;
const TP_ID: usize = 1;
const TP_CODE: usize = 2;
const TP_OBJECT: usize = 3;
const TP_REGION: usize = 5;
const TP_X: usize = 6;
const TP_Y: usize = 7;
const TP_Z: usize = 8;
const TP_WORLD: usize = 12;

const TL_SERVICE: usize = 0;
const TL_FROM: usize = 1;
const TL_TO: usize = 2;
const TL_FEE: usize = 3;
const TL_RULES: usize = 7;

const TB_ID: usize = 1;
const TB_CODE: usize = 2;
const TB_REGION: usize = 41;
const TB_X: usize = 43;
const TB_Y: usize = 44;
const TB_Z: usize = 45;

/// The low 16 bits of a region id written signed.
fn region(text: &str) -> Option<u16> {
    u16::try_from(text.parse::<i32>().ok()? & 0xffff).ok()
}

/// Whether a row's service flag says the game reads it.
fn serviced(text: &str) -> bool {
    text.parse::<i64>().is_ok_and(|n| n != 0)
}

/// A free walk-in link whose arrival stays in the same dungeon.
/// Both points use world X/Y/Z (the dungeon's Z is mirrored).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WalkIn {
    /// Region in which the server tests this trigger.
    pub region: u16,
    /// Centre of the trigger.
    pub enter: [f32; 3],
    /// Where the server places the character.
    pub exit: [f32; 3],
}

impl TeleportTable {
    /// Join the event's zone name to the object placement and its first
    /// parameter to a point, as OpenSRO export-refdata/walkin.go does.
    pub fn walk_ins(&self, events: &[u8], objects: &[u8]) -> Result<Vec<WalkIn>, DataError> {
        let mut result = Vec::new();
        let zones = rows("eventzonedata.txt", events)?
            .into_iter()
            .filter_map(|c| {
                (c.len() > 9 && serviced(&c[0]) && c[3].eq_ignore_ascii_case("TELEPORT"))
                    .then(|| (c[2].to_ascii_uppercase(), c[9].to_ascii_uppercase()))
            })
            .collect::<std::collections::HashMap<_, _>>();
        for line in String::from_utf8_lossy(objects).lines().skip(2) {
            let Some((fields, name)) = line.split_once('"') else {
                continue;
            };
            let Some(code) = zones.get(&name.trim().trim_end_matches('"').to_ascii_uppercase())
            else {
                continue;
            };
            let Some(point) = self
                .points
                .iter()
                .find(|p| p.code.eq_ignore_ascii_case(code))
            else {
                continue;
            };
            let Some(link) = self.links.iter().find(|l| l.from == point.id) else {
                continue;
            };
            if link.fee != 0 || !link.rules.is_empty() {
                continue;
            }
            let Some(dest) = self.points.iter().find(|p| p.id == link.to) else {
                continue;
            };
            let f = fields.split_whitespace().collect::<Vec<_>>();
            if f.len() != 8 {
                continue;
            }
            let (Ok(x), Ok(z)) = (f[2].parse::<u8>(), f[3].parse::<u8>()) else {
                continue;
            };
            let region = u16::from_be_bytes([z, x]);
            if region < 0x8000
                || dest.region != region
                || point.region != region
                || dest.world != MAIN_WORLD
            {
                continue;
            }
            let coord = |s: &str| {
                u32::from_str_radix(s.trim_start_matches("0x"), 16)
                    .ok()
                    .map(f32::from_bits)
                    .filter(|v| v.is_finite())
            };
            if let (Some(x), Some(y), Some(z)) = (coord(f[4]), coord(f[5]), coord(f[6])) {
                result.push(WalkIn {
                    region,
                    enter: [x, y, -z],
                    exit: [dest.x, dest.y, -dest.z],
                });
            }
        }
        Ok(result)
    }

    /// Reads the three tables. Rows that are not as described are left out
    /// and counted in [`TeleportTable::skipped`]; rows the game does not
    /// read (service 0) and blank rows are left out without a count.
    pub fn read(points: &[u8], links: &[u8], buildings: &[u8]) -> Result<Self, DataError> {
        let mut table = TeleportTable::default();
        for cols in rows(TELEPORT_POINTS, points)? {
            let col = |i: usize| cols.get(i).map(|c| tables::strip(c));
            if cols.iter().all(|c| tables::strip(c).is_empty())
                || col(TP_SERVICE).is_some_and(|s| !serviced(s))
            {
                continue;
            }
            let point = (|| {
                Some(TeleportPoint {
                    id: col(TP_ID)?.parse().ok()?,
                    code: col(TP_CODE)?.to_owned(),
                    object: col(TP_OBJECT)?.parse().ok()?,
                    region: region(col(TP_REGION)?)?,
                    x: col(TP_X)?.parse().ok()?,
                    y: col(TP_Y)?.parse().ok()?,
                    z: col(TP_Z)?.parse().ok()?,
                    world: col(TP_WORLD)?.parse().ok()?,
                })
            })();
            match point {
                Some(point) => table.points.push(point),
                None => table.skipped += 1,
            }
        }
        for cols in rows(TELEPORT_LINKS, links)? {
            let col = |i: usize| cols.get(i).map(|c| tables::strip(c));
            if cols.iter().all(|c| tables::strip(c).is_empty())
                || col(TL_SERVICE).is_some_and(|s| !serviced(s))
            {
                continue;
            }
            let link = (|| {
                let mut rules = Vec::new();
                for k in 0..5 {
                    let c = TL_RULES + 3 * k;
                    let kind: u32 = col(c)?.parse().ok()?;
                    if kind == 0 {
                        continue;
                    }
                    rules.push(TeleportRule {
                        kind,
                        d1: col(c + 1)?.parse().ok()?,
                        d2: col(c + 2)?.parse().ok()?,
                    });
                }
                Some(TeleportLink {
                    from: col(TL_FROM)?.parse().ok()?,
                    to: col(TL_TO)?.parse().ok()?,
                    fee: col(TL_FEE)?.parse().ok()?,
                    rules,
                })
            })();
            match link {
                Some(link) => table.links.push(link),
                None => table.skipped += 1,
            }
        }
        for cols in rows(TELEPORT_BUILDINGS, buildings)? {
            let col = |i: usize| cols.get(i).map(|c| tables::strip(c));
            if cols.iter().all(|c| tables::strip(c).is_empty()) {
                continue;
            }
            let building = (|| {
                Some(TeleportBuilding {
                    id: col(TB_ID)?.parse().ok()?,
                    code: col(TB_CODE)?.to_owned(),
                    region: region(col(TB_REGION)?)?,
                    x: col(TB_X)?.parse().ok()?,
                    y: col(TB_Y)?.parse().ok()?,
                    z: col(TB_Z)?.parse().ok()?,
                })
            })();
            match building {
                Some(building) => table.buildings.push(building),
                None => table.skipped += 1,
            }
        }
        Ok(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(cols: &[&str]) -> String {
        cols.join("\t")
    }

    /// Text as the game's tables hold it: UTF-16, little endian, with a
    /// byte order mark, rows ended by CR LF.
    fn utf16(rows: &[String]) -> Vec<u8> {
        let mut out = vec![0xFF, 0xFE];
        for unit in rows.join("\r\n").encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    #[test]
    fn reads_points_links_and_buildings_and_leaves_out_what_the_game_does_not_read() {
        let points = [
            line(&[
                "1", "1", "GATE_A", "500", "SN_A", "25000", "969", "0", "1369", "70", "0", "1",
                "1", "0",
            ]),
            line(&[
                "0", "2", "GATE_OFF", "0", "SN_B", "25000", "1", "2", "3", "70", "0", "0", "1", "0",
            ]),
            line(&[
                "1",
                "3",
                "GATE_CAVE",
                "0",
                "SN_C",
                "-32768",
                "10",
                "0",
                "20",
                "70",
                "0",
                "0",
                "2",
                "0",
            ]),
            line(&[
                "1", "x", "GATE_BAD", "0", "SN_D", "1", "1", "1", "1", "70", "0", "0", "1", "0",
            ]),
            String::new(),
        ];
        let links = [
            line(&[
                "1", "1", "3", "5000", "0", "0", "0", "1", "20", "110", "2", "0", "0", "0", "", "",
                "0", "0", "0", "0", "0", "0", "0",
            ]),
            line(&[
                "0", "3", "1", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0",
                "0", "0", "0", "0", "0", "0", "0",
            ]),
        ];
        let mut building = vec!["0"; 59];
        building[1] = "500";
        building[2] = "STORE_A_GATE";
        building[41] = "25000";
        building[43] = "1254";
        building[44] = "-6";
        building[45] = "1374";
        let buildings = line(&building);

        let t = TeleportTable::read(&utf16(&points), &utf16(&links), &utf16(&[buildings])).unwrap();
        assert_eq!(t.points.len(), 2);
        assert_eq!(t.skipped, 1);
        let a = &t.points[0];
        assert_eq!(
            (a.id, a.code.as_str(), a.object, a.region, a.world),
            (1, "GATE_A", 500, 25000, 1)
        );
        assert_eq!((a.x, a.y, a.z), (969.0, 0.0, 1369.0));
        assert_eq!(t.points[1].region, 0x8000);
        assert_eq!(t.links.len(), 1);
        let l = &t.links[0];
        assert_eq!((l.from, l.to, l.fee), (1, 3, 5000));
        assert_eq!(
            l.rules,
            vec![
                TeleportRule {
                    kind: 1,
                    d1: 20,
                    d2: 110
                },
                TeleportRule {
                    kind: 2,
                    d1: 0,
                    d2: 0
                }
            ]
        );
        assert_eq!(t.buildings.len(), 1);
        let b = &t.buildings[0];
        assert_eq!(
            (b.id, b.code.as_str(), b.region, b.x, b.y, b.z),
            (500, "STORE_A_GATE", 25000, 1254.0, -6.0, 1374.0)
        );
    }
}
