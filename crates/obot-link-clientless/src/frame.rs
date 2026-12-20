//! From the frame the server names to the regions the wire addresses, and
//! back.
//!
//! OpenSRO's server keeps a character at a point in a frame centred on one
//! region, and names that region when the character enters the world. Its
//! movement messages address a point the other way: a region id and
//! coordinates local to that region. The conversion here is OpenSRO's own,
//! from `server/internal/worldmap/worldmap.go` (`ToWorld`, `FromWorld`,
//! `RegionID`, `RegionXY`, `ParseRegionLabel`); the heading arithmetic is
//! from `server/internal/world/heading.go` and
//! `server/internal/proto/movement.go`.

/// One region's extent, on both axes (`RegionSpan`).
pub const REGION_SPAN: f64 = 1920.0;

const HALF_SPAN: f64 = REGION_SPAN / 2.0;

/// The region a frame is centred on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// The region's x.
    pub x: u8,
    /// The region's y.
    pub y: u8,
}

impl Frame {
    /// OpenSRO worldmap.DungeonZone uses the high bit and a decimal id.
    pub fn dungeon(self) -> Option<u16> {
        (self.x >= 128).then(|| u16::from_be_bytes([self.x, self.y]))
    }

    pub(crate) fn accepts(self, region: u16) -> bool {
        self.dungeon().map_or(region < 0x8000, |id| id == region)
    }

    /// Reads the field's "x/y" or the dungeon's "dungeon/id".
    /// `None` for any other shape, the empty label included.
    pub fn parse(label: &str) -> Option<Frame> {
        if let Some(raw) = label.strip_prefix("dungeon/") {
            let id = raw.parse::<u16>().ok()?;
            let [x, y] = id.to_be_bytes();
            return (x >= 128).then_some(Frame { x, y });
        }
        let (x, y) = label.split_once('/')?;
        Some(Frame {
            x: x.parse().ok()?,
            y: y.parse().ok()?,
        })
    }

    /// The region a point of this frame lies in, as the wire's region id (x
    /// in the high byte, y in the low), and the point's coordinates local
    /// to that region, each in `0.0..1920.0`.
    pub fn to_region_local(self, x: f64, z: f64) -> (u16, f64, f64) {
        if let Some(id) = self.dungeon() {
            return (id, x, -z);
        }
        let ky = ((x + HALF_SPAN) / REGION_SPAN).floor();
        let local_x = x + HALF_SPAN - ky * REGION_SPAN;
        let kx = ((z - HALF_SPAN) / REGION_SPAN).ceil();
        let local_z = kx * REGION_SPAN + HALF_SPAN - z;
        // Each part is kept to one byte, as the server's RegionID keeps it.
        let rx = (i64::from(self.x) - kx as i64) & 0xFF;
        let ry = (i64::from(self.y) + ky as i64) & 0xFF;
        ((rx << 8 | ry) as u16, local_x, local_z)
    }

    /// The point of this frame that a region id and region-local
    /// coordinates name.
    pub fn from_region_local(self, region: u16, local_x: f64, local_z: f64) -> (f64, f64) {
        if self.dungeon().is_some() {
            return (local_x, -local_z);
        }
        let rx = f64::from(region >> 8);
        let ry = f64::from(region & 0xFF);
        let x = (ry - f64::from(self.y)) * REGION_SPAN + (local_x - HALF_SPAN);
        let z = (f64::from(self.x) - rx) * REGION_SPAN + (HALF_SPAN - local_z);
        (x, z)
    }
}

/// The wire's 16-bit angle for a character facing along the ground vector
/// (`dx`, `dz`) of a frame, or `None` for a vector too short to have a
/// direction.
///
/// The server's steps, in order: the heading of the vector
/// (`HeadingToward`), less a quarter turn and wrapped into one turn
/// (`WireAngle`), scaled so that a full turn is 65535 (`EncodeMovementAngle`,
/// whose degrees-per-radian constant is the one below, not 180 / pi).
pub fn wire_angle_toward(dx: f64, dz: f64) -> Option<u16> {
    const MIN_LENGTH: f64 = 9.999999974752427e-07;
    const DEGREES_PER_RADIAN: f64 = 57.295780181884766;
    use std::f64::consts::{FRAC_PI_2, TAU};

    let length = dx.hypot(dz);
    if length.is_nan() || length <= MIN_LENGTH {
        return None;
    }
    let a = (dz / length).clamp(-1.0, 1.0).acos();
    let heading = if dx >= 0.0 { a } else { TAU - a };
    let mut wire = (heading - FRAC_PI_2) % TAU;
    if wire < 0.0 {
        wire += TAU;
    }
    let units = (wire * DEGREES_PER_RADIAN / 360.0 * 65535.0).round();
    // The server converts through a 64-bit integer and keeps the low 16 bits.
    Some(units as i64 as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Frame = Frame { x: 10, y: 20 };

    fn region(x: u16, y: u16) -> u16 {
        x << 8 | y
    }

    #[test]
    fn parses_the_servers_label() {
        assert_eq!(Frame::parse("10/20"), Some(FRAME));
        assert_eq!(Frame::parse("0/255"), Some(Frame { x: 0, y: 255 }));
        assert_eq!(Frame::parse(""), None);
        assert_eq!(Frame::parse("testzone"), None);
        assert_eq!(Frame::parse("10/256"), None);
        assert_eq!(Frame::parse("-1/20"), None);
        assert_eq!(Frame::parse("10/20/30"), None);
    }

    #[test]
    fn a_dungeon_keeps_wide_coordinates_and_only_reflects_z() {
        let frame = Frame::parse("dungeon/32775").unwrap();
        assert_eq!(
            frame.to_region_local(-43121., 50000.),
            (32775, -43121., -50000.)
        );
        assert_eq!(
            frame.from_region_local(32775, -43121., -50000.),
            (-43121., 50000.)
        );
        assert!(frame.accepts(32775));
        assert!(!frame.accepts(32774));
        assert!(Frame::parse("dungeon/10").is_none());
        assert_eq!(
            crate::movement::dungeon_request(32775, -43121, 22, -50000),
            [1, 7, 128, 143, 87, 255, 255, 22, 0, 0, 0, 176, 60, 255, 255]
        );
    }

    #[test]
    fn the_frames_own_region_is_centred_on_the_origin() {
        assert_eq!(
            FRAME.from_region_local(region(10, 20), 960.0, 960.0),
            (0.0, 0.0)
        );
        assert_eq!(
            FRAME.from_region_local(region(10, 20), 1002.0, 1020.0),
            (42.0, -60.0)
        );
        assert_eq!(
            FRAME.to_region_local(42.0, -60.0),
            (region(10, 20), 1002.0, 1020.0)
        );
    }

    #[test]
    fn a_region_further_in_y_is_further_in_x_and_one_further_in_x_is_back_in_z() {
        assert_eq!(
            FRAME.from_region_local(region(10, 21), 960.0, 960.0),
            (1920.0, 0.0)
        );
        assert_eq!(
            FRAME.from_region_local(region(10, 19), 960.0, 960.0),
            (-1920.0, 0.0)
        );
        assert_eq!(
            FRAME.from_region_local(region(11, 20), 960.0, 960.0),
            (0.0, -1920.0)
        );
        assert_eq!(
            FRAME.from_region_local(region(9, 20), 960.0, 960.0),
            (0.0, 1920.0)
        );
    }

    #[test]
    fn a_point_goes_to_a_region_and_comes_back() {
        for (x, z) in [
            (0.0, 0.0),
            (959.5, -959.5),
            (-960.0, 960.0),
            (960.0, -960.0),
            (2500.25, -7000.5),
            (-12345.0, 6789.0),
        ] {
            let (r, lx, lz) = FRAME.to_region_local(x, z);
            assert!((0.0..REGION_SPAN).contains(&lx), "local x {lx} of {x}");
            assert!((0.0..REGION_SPAN).contains(&lz), "local z {lz} of {z}");
            assert_eq!(FRAME.from_region_local(r, lx, lz), (x, z));
        }
    }

    #[test]
    fn the_edges_fall_where_the_server_puts_them() {
        // x = -960 is local x 0 of the frame's own column; x = 960 is local
        // x 0 of the next.
        assert_eq!(
            FRAME.to_region_local(-960.0, 0.0),
            (region(10, 20), 0.0, 960.0)
        );
        assert_eq!(
            FRAME.to_region_local(960.0, 0.0),
            (region(10, 21), 0.0, 960.0)
        );
        // z = 960 is local z 0 of the frame's own row; z = -960 is local z 0
        // of the next row.
        assert_eq!(
            FRAME.to_region_local(0.0, 960.0),
            (region(10, 20), 960.0, 0.0)
        );
        assert_eq!(
            FRAME.to_region_local(0.0, -960.0),
            (region(11, 20), 960.0, 0.0)
        );
    }

    #[test]
    fn wire_angles_of_the_four_directions() {
        // Along +x the heading is a quarter turn, which the wire calls 0.
        assert_eq!(wire_angle_toward(1.0, 0.0), Some(0));
        // Along +z the heading is 0: three quarters of a turn on the wire.
        assert_eq!(wire_angle_toward(0.0, 5.0), Some(49151));
        // Along -z: a quarter of a turn on the wire.
        assert_eq!(wire_angle_toward(0.0, -5.0), Some(16384));
        assert_eq!(wire_angle_toward(0.0, 0.0), None);
        assert_eq!(wire_angle_toward(f64::NAN, 1.0), None);
    }
}
