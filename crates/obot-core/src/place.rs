//! The game's own coordinates: the X and Y its minimap shows.
//!
//! The server keeps a character at a point of a frame centred on one
//! region, in the world's units, each region 1920 of them on a side. The
//! minimap shows the same point otherwise: in tenths of those units,
//! counted from one fixed region for the whole map, and Y grows as z
//! falls. From OpenSRO's code:
//!
//! - the frame: `server/internal/worldmap/worldmap.go`, `ToWorld`: in the
//!   frame centred on region (fx, fy), a point at the local (lx, lz) of
//!   region (rx, ry) is x = (ry - fy) * 1920 + lx - 960 and
//!   z = (fx - rx) * 1920 + 960 - lz;
//! - the minimap: `client/scripts/ui/hud/hud_minimap.gd`, `update_player`:
//!   X = (ry - 135) * 192 + lx / 10 and Y = (rx - 92) * 192 + lz / 10.
//!
//! So X and Y give x and z without the region: x = 10 X + (135 - fy) * 1920
//! - 960 and z = (fx - 92) * 1920 + 960 - 10 Y.
//!
//! A dungeon's region has bit 15 of its id set, its x 128 or more
//! (`client/scripts/net/user_spawn.gd`, `world_xz`), and its points are not
//! placed this way: a frame there has no such coordinates.

/// How many of the world's units one unit of the minimap's is.
pub const GAME_UNIT: f32 = 10.0;

/// The region the frame is centred on, from the server's label "x/y";
/// `None` for a dungeon's.
fn frame_region(frame: &str) -> Option<(f32, f32)> {
    let (x, y) = frame.split_once('/')?;
    let x: u8 = x.parse().ok()?;
    let y: u8 = y.parse().ok()?;
    (x < 128).then_some((f32::from(x), f32::from(y)))
}

/// The point of the frame `frame` (the server's label) that the minimap
/// shows as `x`, `y`: the world's x and z. `None` where there is no such
/// frame, as in a dungeon.
pub fn from_game(frame: &str, x: f32, y: f32) -> Option<(f32, f32)> {
    let (fx, fy) = frame_region(frame)?;
    Some((
        GAME_UNIT * x + (135.0 - fy) * 1920.0 - 960.0,
        (fx - 92.0) * 1920.0 + 960.0 - GAME_UNIT * y,
    ))
}

/// The minimap's X and Y of a point of a region in the region's own
/// coordinates, `x` and `z`, as the game's tables give places: the region
/// is told by its id, its x in the high byte and its y in the low. `None`
/// for a dungeon's region.
pub fn from_region(region: u16, x: f32, z: f32) -> Option<(f32, f32)> {
    let (rx, ry) = (f32::from(region >> 8), f32::from(region & 0xff));
    (rx < 128.0).then(|| {
        (
            (ry - 135.0) * 192.0 + x / GAME_UNIT,
            (rx - 92.0) * 192.0 + z / GAME_UNIT,
        )
    })
}

/// The minimap's X and Y of the point `x`, `z` of the frame `frame`.
pub fn to_game(frame: &str, x: f32, z: f32) -> Option<(f32, f32)> {
    let (fx, fy) = frame_region(frame)?;
    Some((
        (x + 960.0 - (135.0 - fy) * 1920.0) / GAME_UNIT,
        ((fx - 92.0) * 1920.0 + 960.0 - z) / GAME_UNIT,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_minimaps_numbers_as_the_client_writes_them() {
        // The client's own minimap test: in region 97/168 the local
        // (1010, 690) shows as X 6437, Y 1029; in 98/168 the local
        // (960, 320) shows as X 6432, Y 1184. In the frame centred on
        // 97/168 those are (50, 270) and (0, -1280).
        assert_eq!(from_game("97/168", 6437.0, 1029.0), Some((50.0, 270.0)));
        assert_eq!(from_game("97/168", 6432.0, 1184.0), Some((0.0, -1280.0)));
        assert_eq!(to_game("97/168", 0.0, -1280.0), Some((6432.0, 1184.0)));
        // The same place from another frame is another point of it.
        let (x, z) = from_game("98/169", 6432.0, 1184.0).unwrap();
        assert_eq!((x, z), (-1920.0, 640.0));
        assert_eq!(to_game("98/169", x, z), Some((6432.0, 1184.0)));
        // No frame, a dungeon's, or none at all.
        assert_eq!(from_game("", 1.0, 1.0), None);
        assert_eq!(from_game("128/1", 1.0, 1.0), None);
        assert_eq!(to_game("128/1", 1.0, 1.0), None);
        assert_eq!(from_game("300/1", 1.0, 1.0), None);
    }

    #[test]
    fn places_a_point_of_a_region_as_the_minimap_does() {
        // The client's own test again: region 97/168, local (1010, 690),
        // is X 6437, Y 1029.
        assert_eq!(
            from_region((97 << 8) | 168, 1010.0, 690.0),
            Some((6437.0, 1029.0))
        );
        assert_eq!(
            from_region((98 << 8) | 168, 960.0, 320.0),
            Some((6432.0, 1184.0))
        );
        // A dungeon's region has no such place.
        assert_eq!(from_region((128 << 8) | 1, 1.0, 1.0), None);
    }
}
