//! Using a teleport: a town's gate, a ferry, an airship.
//!
//! The pair is OpenSRO's own (`server/internal/session/teleport.go` and
//! `docs/protocol/teleport_network.md`, "OpenSRO wire: OpTeleportUse /
//! OpTeleportResult"). The request names two points of the game's
//! `teleportdata.txt` by id: the one the character is at, and the one it
//! goes to. The answer says whether it was taken; when it was, the zone
//! change that moves the character follows as at any other zone change.

use crate::codec::{CodecError, Reader};

/// The opcodes.
pub mod op {
    /// Client to server: `u16 gate`, `u16 destination`, both points' ids.
    pub const USE: u16 = 0x00F3;
    /// Server to client: the answer.
    pub const RESULT: u16 = 0x00F4;
}

/// The request to go from the point `gate` to the point `to`.
pub fn use_request(gate: u16, to: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    out.extend_from_slice(&gate.to_le_bytes());
    out.extend_from_slice(&to.to_le_bytes());
    out
}

/// The answer to a teleport's use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeleportResult {
    /// Whether it was taken.
    pub ok: bool,
    /// The game's refusal code, or 0.
    pub code: u16,
    /// The gold charged.
    pub fee: u64,
    /// The destination's zone-name key, on success.
    pub destination: String,
    /// The server's words for a refusal.
    pub reason: String,
}

/// Reads the answer: `u8 ok`, `u16 code`, `u8 waiver`, `u64 fee`, then the
/// destination's zone-name key and the reason, each a string.
pub fn decode_result(data: &[u8]) -> Result<TeleportResult, CodecError> {
    let mut r = Reader::new(data);
    let ok = r.u8("ok")? != 0;
    let code = r.u16("code")?;
    let _waiver = r.u8("waiver")?;
    let fee = r.u64("fee")?;
    let destination = r.string("destination")?;
    let reason = r.string("reason")?;
    Ok(TeleportResult {
        ok,
        code,
        fee,
        destination,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&u16::try_from(s.len()).unwrap().to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    #[test]
    fn asks_by_the_two_points_ids() {
        assert_eq!(use_request(1, 0x0102), vec![1, 0, 2, 1]);
    }

    #[test]
    fn reads_a_taken_teleport_and_a_refused_one() {
        let mut taken = vec![1, 0, 0, 0];
        taken.extend_from_slice(&5000u64.to_le_bytes());
        string(&mut taken, "SN_ZONE_22002");
        string(&mut taken, "");
        assert_eq!(
            decode_result(&taken).unwrap(),
            TeleportResult {
                ok: true,
                code: 0,
                fee: 5000,
                destination: "SN_ZONE_22002".to_owned(),
                reason: String::new(),
            }
        );
        let mut refused = vec![0, 0x07, 0x1c, 0];
        refused.extend_from_slice(&0u64.to_le_bytes());
        string(&mut refused, "");
        string(&mut refused, "not enough gold");
        let r = decode_result(&refused).unwrap();
        assert!(!r.ok);
        assert_eq!((r.code, r.reason.as_str()), (0x1c07, "not enough gold"));
        assert!(decode_result(&refused[..5]).is_err());
    }
}
