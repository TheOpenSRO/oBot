//! The movement messages.
//!
//! Written from OpenSRO's server code: `server/internal/session/destmove.go`
//! (the request's handling, the echo and the stop) and
//! `server/internal/proto/movement.go` (the movement body).
//!
//! How a walk goes on OpenSRO, from `destmove.go`: the client asks once,
//! with a destination. A request the server takes is echoed to everyone
//! near, the mover included; a request it does not take is answered with
//! nothing. The server then walks the character itself and says nothing on
//! arrival. It sends a stop when the walk ends anywhere else (a wall), and
//! when the mover asks to stop.

use crate::codec::{CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: walk to a destination, or run along a heading.
    pub const REQUEST: u16 = 0x7021;
    /// Server to client: a body started to move.
    pub const ECHO: u16 = 0xB021;
    /// Client to server: stop, facing an angle.
    pub const STOP_REQUEST: u16 = 0x7023;
    /// Server to client: a body stands at a point.
    pub const STOP: u16 = 0xB023;
}

/// The bit of a region word that marks a dungeon. The coordinates beside
/// such a region are wider and are not region-local.
pub const REGION_DUNGEON_BIT: u16 = 0x8000;

/// The payload of [`op::REQUEST`] for a destination in the field: kind 1,
/// the region, and the region-local coordinates as signed 16-bit integers.
pub fn destination_request(region: u16, x: i16, y: i16, z: i16) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    out.push(1);
    out.extend_from_slice(&region.to_le_bytes());
    for v in [x, y, z] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// The dungeon form of a destination uses signed 32-bit coordinates.
pub fn dungeon_request(region: u16, x: i32, y: i32, z: i32) -> Vec<u8> {
    let mut out = vec![1];
    out.extend_from_slice(&region.to_le_bytes());
    for v in [x, y, z] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// The payload of [`op::STOP_REQUEST`]: the wire angle to face.
pub fn stop_request(angle: u16) -> Vec<u8> {
    angle.to_le_bytes().to_vec()
}

/// What a body was told to do, as [`op::ECHO`] repeats it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Movement {
    /// Kind 0: run along a heading until told otherwise.
    Heading {
        /// The command byte.
        command: u8,
        /// The wire angle.
        angle: u16,
    },
    /// Walk to a point of a field region.
    Field {
        /// The region.
        region: u16,
        /// Region-local x.
        x: i16,
        /// Height.
        y: i16,
        /// Region-local z.
        z: i16,
    },
    /// Walk to a point of a dungeon (a region with
    /// [`REGION_DUNGEON_BIT`]).
    Dungeon {
        /// The region word.
        region: u16,
        /// Dungeon x.
        x: i32,
        /// Dungeon y.
        y: i32,
        /// Dungeon z.
        z: i32,
    },
}

/// Where the server had a body when it took the body's move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    /// In a field region.
    Field {
        /// The region.
        region: u16,
        /// Region-local x, times ten.
        x10: u16,
        /// Height.
        y: f32,
        /// Region-local z, times ten.
        z10: u16,
    },
    /// In a dungeon.
    Dungeon {
        /// The region word.
        region: u16,
        /// Dungeon x, times ten.
        x10: i32,
        /// Height.
        y: f32,
        /// Dungeon z, times ten.
        z10: i32,
    },
}

/// [`op::ECHO`]: the object id, the movement, a flag byte, and after a flag
/// of 1 the source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveEcho {
    /// The moving body's object id. For a player it is the low 32 bits of
    /// the character id (`server/internal/party/party.go`, `JIDOf`).
    pub uid: u32,
    /// What it was told to do.
    pub movement: Movement,
    /// Where it started, when the flag byte was 1. OpenSRO's server always
    /// sends it.
    pub source: Option<Source>,
}

impl MoveEcho {
    /// Reads the payload.
    pub fn decode(data: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(data);
        let uid = r.u32("the object id")?;
        let movement = if r.u8("the movement kind")? == 0 {
            Movement::Heading {
                command: r.u8("the command")?,
                angle: r.u16("the angle")?,
            }
        } else {
            let region = r.u16("the destination region")?;
            if region & REGION_DUNGEON_BIT != 0 {
                Movement::Dungeon {
                    region,
                    x: r.i32("the destination x")?,
                    y: r.i32("the destination y")?,
                    z: r.i32("the destination z")?,
                }
            } else {
                Movement::Field {
                    region,
                    x: r.i16("the destination x")?,
                    y: r.i16("the destination y")?,
                    z: r.i16("the destination z")?,
                }
            }
        };
        let source = match r.u8("the source flag")? {
            0 => None,
            1 => {
                let region = r.u16("the source region")?;
                Some(if region & REGION_DUNGEON_BIT != 0 {
                    Source::Dungeon {
                        region,
                        x10: r.i32("the source x")?,
                        y: r.f32("the source y")?,
                        z10: r.i32("the source z")?,
                    }
                } else {
                    Source::Field {
                        region,
                        x10: r.u16("the source x")?,
                        y: r.f32("the source y")?,
                        z10: r.u16("the source z")?,
                    }
                })
            }
            other => return Err(CodecError::Invalid(format!("source flag {other}"))),
        };
        r.finish()?;
        Ok(MoveEcho {
            uid,
            movement,
            source,
        })
    }
}

/// [`op::STOP`]: a body stands at a point, facing an angle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveStop {
    /// The body's object id (see [`MoveEcho::uid`]).
    pub uid: u32,
    /// The region the coordinates are local to.
    pub region: u16,
    /// Region-local x.
    pub x: f32,
    /// Height.
    pub y: f32,
    /// Region-local z.
    pub z: f32,
    /// The wire angle it faces.
    pub angle: u16,
}

impl MoveStop {
    /// Reads the payload.
    pub fn decode(data: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(data);
        let stop = MoveStop {
            uid: r.u32("the object id")?,
            region: r.u16("the region")?,
            x: r.f32("x")?,
            y: r.f32("y")?,
            z: r.f32("z")?,
            angle: r.u16("the angle")?,
        };
        r.finish()?;
        Ok(stop)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An echo of a field walk as the server writes it.
    pub(crate) fn field_echo(
        uid: u32,
        to: (u16, i16, i16, i16),
        from: (u16, u16, f32, u16),
    ) -> Vec<u8> {
        let mut b = uid.to_le_bytes().to_vec();
        b.extend(destination_request(to.0, to.1, to.2, to.3));
        b.push(1);
        b.extend_from_slice(&from.0.to_le_bytes());
        b.extend_from_slice(&from.1.to_le_bytes());
        b.extend_from_slice(&from.2.to_le_bytes());
        b.extend_from_slice(&from.3.to_le_bytes());
        b
    }

    /// A stop as the server writes it.
    pub(crate) fn stop(uid: u32, region: u16, x: f32, y: f32, z: f32, angle: u16) -> Vec<u8> {
        let mut b = uid.to_le_bytes().to_vec();
        b.extend_from_slice(&region.to_le_bytes());
        for v in [x, y, z] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&angle.to_le_bytes());
        b
    }

    #[test]
    fn a_destination_request_is_nine_bytes() {
        assert_eq!(
            destination_request(0x0A14, 1002, -3, 1020),
            [1, 0x14, 0x0A, 0xEA, 0x03, 0xFD, 0xFF, 0xFC, 0x03]
        );
        assert_eq!(stop_request(0x1234), [0x34, 0x12]);
    }

    #[test]
    fn a_field_echo_reads_the_movement_and_the_source() {
        let data = field_echo(7, (0x0A14, 1002, 20, 1020), (0x0A15, 9605, 19.5, 12));
        assert_eq!(data.len(), 4 + 9 + 1 + 10);
        assert_eq!(
            MoveEcho::decode(&data),
            Ok(MoveEcho {
                uid: 7,
                movement: Movement::Field {
                    region: 0x0A14,
                    x: 1002,
                    y: 20,
                    z: 1020
                },
                source: Some(Source::Field {
                    region: 0x0A15,
                    x10: 9605,
                    y: 19.5,
                    z10: 12
                }),
            })
        );
        assert!(MoveEcho::decode(&data[..data.len() - 1]).is_err());
        let mut longer = data.clone();
        longer.push(0);
        assert_eq!(MoveEcho::decode(&longer), Err(CodecError::Trailing(1)));
    }

    #[test]
    fn a_heading_echo_reads_the_command_and_the_angle() {
        let mut data = 7u32.to_le_bytes().to_vec();
        data.extend_from_slice(&[0, 1, 0x00, 0x40]);
        data.push(0);
        assert_eq!(
            MoveEcho::decode(&data),
            Ok(MoveEcho {
                uid: 7,
                movement: Movement::Heading {
                    command: 1,
                    angle: 0x4000
                },
                source: None,
            })
        );
    }

    #[test]
    fn a_dungeon_echo_reads_the_wide_coordinates() {
        let mut data = 7u32.to_le_bytes().to_vec();
        data.push(1);
        data.extend_from_slice(&0x8001u16.to_le_bytes());
        for v in [100i32, -200, 300] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        data.push(1);
        data.extend_from_slice(&0x8001u16.to_le_bytes());
        data.extend_from_slice(&(-1000i32).to_le_bytes());
        data.extend_from_slice(&2.5f32.to_le_bytes());
        data.extend_from_slice(&3000i32.to_le_bytes());
        assert_eq!(
            MoveEcho::decode(&data),
            Ok(MoveEcho {
                uid: 7,
                movement: Movement::Dungeon {
                    region: 0x8001,
                    x: 100,
                    y: -200,
                    z: 300
                },
                source: Some(Source::Dungeon {
                    region: 0x8001,
                    x10: -1000,
                    y: 2.5,
                    z10: 3000
                }),
            })
        );
    }

    #[test]
    fn an_unknown_source_flag_is_an_error() {
        let mut data = field_echo(7, (0x0A14, 1, 2, 3), (0x0A14, 1, 0.0, 1));
        data[13] = 2;
        assert!(matches!(
            MoveEcho::decode(&data),
            Err(CodecError::Invalid(_))
        ));
    }

    #[test]
    fn a_stop_is_twenty_bytes() {
        let data = stop(7, 0x0A14, 100.5, 20.0, 300.25, 0x4000);
        assert_eq!(data.len(), 20);
        assert_eq!(
            MoveStop::decode(&data),
            Ok(MoveStop {
                uid: 7,
                region: 0x0A14,
                x: 100.5,
                y: 20.0,
                z: 300.25,
                angle: 0x4000
            })
        );
        assert!(MoveStop::decode(&data[..19]).is_err());
    }
}
