//! What a character does in town, and coming back from death: buying and
//! selling at a shop, repairing, the storage, and reviving.
//!
//! From OpenSRO's server code (`server/internal/session`): `shop.go`,
//! `repair.go`, `storage.go` and `deadstate.go`.
//!
//! - Buying names the item by its id in the item table; selling, and the
//!   storage's two moves, name a slot and a quantity. A deposit's slot is
//!   the bag's, a withdrawal's is the storage's.
//! - Their answers are a yes or a refusal in words, and do not say which
//!   request they answer: answers come in the order of the requests. A
//!   sale's answer also carries the gold it brought.
//! - A repair asks for one worn slot or, as this link does, for everything
//!   worn and carried. Its answer is a code, 0 for done, and the gold spent.
//! - A revive names where: at the return point or where the character
//!   lies. The request carries no name.
//! - As read in those files, none of these requests is tied to standing by
//!   an NPC. oBot's town behaviour walks to one all the same.

use crate::codec::{put_string, CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: revive.
    pub const REVIVE: u16 = 0x0028;
    /// Server to client: the revive's answer.
    pub const REVIVE_RESULT: u16 = 0x0029;
    /// Client to server: buy an item.
    pub const BUY: u16 = 0x0050;
    /// Server to client: the buy's answer.
    pub const BUY_RESULT: u16 = 0x0051;
    /// Client to server: sell from a bag slot.
    pub const SELL: u16 = 0x0054;
    /// Server to client: the sale's answer.
    pub const SELL_RESULT: u16 = 0x0055;
    /// Client to server: move from a bag slot into the storage.
    pub const DEPOSIT: u16 = 0x0058;
    /// Server to client: the deposit's answer.
    pub const DEPOSIT_RESULT: u16 = 0x0059;
    /// Client to server: move from a storage slot into the bag.
    pub const WITHDRAW: u16 = 0x005a;
    /// Server to client: the withdrawal's answer.
    pub const WITHDRAW_RESULT: u16 = 0x005b;
    /// Client to server: repair.
    pub const REPAIR: u16 = 0x007a;
    /// Server to client: the repair's answer.
    pub const REPAIR_RESULT: u16 = 0x007b;
}

/// The codes a repair is refused with.
pub mod repair_code {
    /// Not enough gold.
    pub const NOT_ENOUGH_GOLD: i32 = 0x1c07;
    /// Nothing needs repair.
    pub const NOTHING_TO_REPAIR: i32 = 0x1c09;
    /// The character is busy with a trade.
    pub const BUSY: i32 = 0x1c0b;
    /// It cannot be repaired.
    pub const CANNOT_BE_REPAIRED: i32 = 0x1c11;
}

/// A quantity as the requests carry it.
fn quantity_bytes(quantity: u32) -> [u8; 4] {
    i32::try_from(quantity).unwrap_or(i32::MAX).to_le_bytes()
}

/// The request to buy `quantity` of an item.
pub fn buy_request(character: &str, item: i64, quantity: u32) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    out.extend_from_slice(&item.to_le_bytes());
    out.extend_from_slice(&quantity_bytes(quantity));
    Ok(out)
}

/// The request that names a slot and a quantity: [`op::SELL`],
/// [`op::DEPOSIT`] and [`op::WITHDRAW`].
pub fn slot_request(character: &str, slot: u8, quantity: u32) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    out.extend_from_slice(&i32::from(slot).to_le_bytes());
    out.extend_from_slice(&quantity_bytes(quantity));
    Ok(out)
}

/// The request to repair everything worn and carried.
pub fn repair_all_request(character: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    put_string(&mut out, character)?;
    out.extend_from_slice(&(-1i32).to_le_bytes());
    Ok(out)
}

/// The request to revive: where the character lies, or at its return
/// point.
pub fn revive_request(at_present_point: bool) -> Vec<u8> {
    vec![if at_present_point { 2 } else { 1 }]
}

/// Decodes a yes or a refusal in the server's words: [`op::BUY_RESULT`],
/// [`op::DEPOSIT_RESULT`] and [`op::WITHDRAW_RESULT`].
pub fn decode_ok(data: &[u8]) -> Result<Result<(), String>, CodecError> {
    let mut r = Reader::new(data);
    let ok = r.u8("the answer's yes or no")? != 0;
    let reason = r.string("the answer's reason")?;
    Ok(if ok { Ok(()) } else { Err(reason) })
}

/// Decodes an [`op::SELL_RESULT`]: the gold the sale brought, from a
/// server that tells it, or the refusal.
pub fn decode_sell(data: &[u8]) -> Result<Result<Option<i64>, String>, CodecError> {
    let mut r = Reader::new(data);
    let ok = r.u8("the sale's yes or no")? != 0;
    let reason = r.string("the sale's reason")?;
    if !ok {
        return Ok(Err(reason));
    }
    let gold = if r.rest().len() >= 8 {
        Some(r.i64("the sale's gold")?)
    } else {
        None
    };
    Ok(Ok(gold))
}

/// An [`op::REPAIR_RESULT`], as far as this link reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repair {
    /// 0 for done; otherwise one of [`repair_code`], or another.
    pub code: i32,
    /// The gold spent.
    pub gold_spent: i64,
}

/// Decodes an [`op::REPAIR_RESULT`]. What follows the gold, each item's
/// durability, is not read yet.
pub fn decode_repair(data: &[u8]) -> Result<Repair, CodecError> {
    let mut r = Reader::new(data);
    Ok(Repair {
        code: r.i32("the repair's code")?,
        gold_spent: r.i64("the repair's gold")?,
    })
}

/// Decodes an [`op::REVIVE_RESULT`]: the health and mana the character
/// came back with, or the refusal.
pub fn decode_revive(data: &[u8]) -> Result<Result<(i32, i32), String>, CodecError> {
    let mut r = Reader::new(data);
    let error = r.string("the revive's error")?;
    if !error.is_empty() {
        return Ok(Err(error));
    }
    Ok(Ok((
        r.i32("the revive's health")?,
        r.i32("the revive's mana")?,
    )))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn string_bytes(s: &str) -> Vec<u8> {
        let mut out = (s.len() as u16).to_le_bytes().to_vec();
        out.extend_from_slice(s.as_bytes());
        out
    }

    /// A yes, or a refusal, as the server writes it.
    pub(crate) fn ok_bytes(result: &Result<(), String>) -> Vec<u8> {
        let mut out = vec![u8::from(result.is_ok())];
        out.extend(string_bytes(
            result.as_ref().err().map_or("", String::as_str),
        ));
        out
    }

    /// A sale's answer as the server writes it.
    pub(crate) fn sell_bytes(result: &Result<i64, String>) -> Vec<u8> {
        let mut out = ok_bytes(&result.clone().map(|_| ()));
        out.extend_from_slice(&result.clone().unwrap_or(0).to_le_bytes());
        out
    }

    /// A repair's answer as the server writes it, with no item after it.
    pub(crate) fn repair_bytes(code: i32, gold_spent: i64) -> Vec<u8> {
        let mut out = code.to_le_bytes().to_vec();
        out.extend_from_slice(&gold_spent.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    /// A revive's answer as the server writes it.
    pub(crate) fn revive_bytes(result: &Result<(i32, i32), String>) -> Vec<u8> {
        match result {
            Err(why) => string_bytes(why),
            Ok((hp, mp)) => {
                let mut out = string_bytes("");
                out.extend_from_slice(&hp.to_le_bytes());
                out.extend_from_slice(&mp.to_le_bytes());
                out
            }
        }
    }

    #[test]
    fn writes_the_requests() {
        assert_eq!(
            buy_request("Bo", 4, 20).unwrap(),
            [2, 0, b'B', b'o', 4, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0]
        );
        assert_eq!(
            slot_request("Bo", 13, 2).unwrap(),
            [2, 0, b'B', b'o', 13, 0, 0, 0, 2, 0, 0, 0]
        );
        assert_eq!(
            repair_all_request("Bo").unwrap(),
            [2, 0, b'B', b'o', 0xff, 0xff, 0xff, 0xff]
        );
        assert_eq!(revive_request(false), [1]);
        assert_eq!(revive_request(true), [2]);
        // A quantity past what the request can carry is the most it can.
        let most = buy_request("Bo", 4, u32::MAX).unwrap();
        assert_eq!(most[12..], i32::MAX.to_le_bytes());
    }

    #[test]
    fn reads_the_answers() {
        assert_eq!(decode_ok(&ok_bytes(&Ok(()))), Ok(Ok(())));
        let no = Err("insufficient gold".to_owned());
        assert_eq!(decode_ok(&ok_bytes(&no)), Ok(no));
        assert_eq!(decode_sell(&sell_bytes(&Ok(35))), Ok(Ok(Some(35))));
        // A server that does not tell the gold.
        assert_eq!(decode_sell(&ok_bytes(&Ok(()))), Ok(Ok(None)));
        let no = Err("nothing to sell there".to_owned());
        assert_eq!(
            decode_sell(&sell_bytes(&no)),
            Ok(Err("nothing to sell there".to_owned()))
        );
        assert_eq!(
            decode_repair(&repair_bytes(0, 120)),
            Ok(Repair {
                code: 0,
                gold_spent: 120
            })
        );
        assert_eq!(
            decode_repair(&repair_bytes(repair_code::NOTHING_TO_REPAIR, 0)).map(|r| r.code),
            Ok(0x1c09)
        );
        assert_eq!(
            decode_revive(&revive_bytes(&Ok((100, 50)))),
            Ok(Ok((100, 50)))
        );
        let no = Err("not dead".to_owned());
        assert_eq!(decode_revive(&revive_bytes(&no)), Ok(no));
        assert!(decode_ok(&[]).is_err());
        assert!(decode_repair(&[0; 11]).is_err());
    }
}
