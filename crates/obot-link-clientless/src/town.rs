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
//! - A sale, a buy and the storage's moves need the NPC's store or storage
//!   open and the NPC within 300 units: the server refuses them otherwise
//!   (`storageInteractionRefusal` in `npctalk.go`). Up to OpenSRO 0.1.857
//!   none of these requests was tied to an NPC. A repair is not up to
//!   0.1.860; after it, it needs an open NPC that offers it (4), and is
//!   refused with 5 without one and 4 out of reach.
//!
//! Opening is the game's own NPC talk (`npctalk.go`, and the package
//! `npctalk` for the bytes): the NPC is selected, then asked to open its
//! store (1) or its storage (3), and the talk is ended when done. The
//! server keeps one open for a character, and drops it without a word when
//! the character changes zone.
//!
//! An OpenSRO client's own shop and storage windows sell and deposit with
//! another message, the game's item operation (`itemop.go`), and that is
//! the one a client's bot bridge takes (`docs/protocol/bot_bridge.md`):
//!
//! - A sale is the type 9, the bag slot plus 13, a count and the NPC's id;
//!   a deposit the type 2, the bag slot plus 13, a storage slot and the
//!   NPC's id. A deposit moves the whole stack, and where the storage slot
//!   is taken the server chooses another (`storage.DepositStack`).
//! - The answer is a 1, the type and the request's fields, or a 2 and a
//!   code. A sale named with an NPC the server does not find is sold all
//!   the same: the NPC is looked at only to refuse what a specialty trader
//!   does not buy.

use obot_core::NpcService;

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
    /// Client to server: select an NPC. A `u32`, its id.
    pub const NPC_SELECT: u16 = 0x7045;
    /// Server to client: the select's answer.
    pub const NPC_SELECT_RESULT: u16 = 0xb045;
    /// Client to server: have the NPC open its store or storage. The `u32`
    /// id and a `u8`, what to open.
    pub const NPC_OPEN: u16 = 0x7046;
    /// Server to client: the open's answer.
    pub const NPC_OPEN_RESULT: u16 = 0xb046;
    /// Client to server: end the talk with the NPC. The `u32` id.
    pub const NPC_END: u16 = 0x704b;
    /// Server to client: the end's answer, also sent when the server ends
    /// the talk itself.
    pub const NPC_END_RESULT: u16 = 0xb04b;
    /// Client to server: the game's item operation, as a client's shop and
    /// storage windows send a sale and a deposit.
    pub const ITEM_MOVE: u16 = 0x7034;
    /// Server to client: the item operation's answer.
    pub const ITEM_MOVE_RESULT: u16 = 0xb034;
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
    /// The NPC is out of reach.
    pub const TOO_FAR: i32 = 4;
    /// No NPC that repairs is open.
    pub const NO_SMITH: i32 = 5;
}

/// The request to have an NPC open its store or its storage
/// ([`op::NPC_OPEN`]). [`op::NPC_SELECT`] and [`op::NPC_END`] carry the id
/// alone.
pub fn npc_open_request(npc: u32, service: NpcService) -> Vec<u8> {
    let mut out = npc.to_le_bytes().to_vec();
    out.push(match service {
        NpcService::Store => 1,
        NpcService::Storage => 3,
    });
    out
}

/// What an NPC offers when it repairs, among the numbers of its spawn record
/// and of its select's answer (1 is the store, 3 the storage).
pub const OFFERS_REPAIR: u8 = 4;

/// An NPC that was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedNpc {
    /// Its id.
    pub npc: u32,
    /// Whether it repairs.
    pub repairs: bool,
}

/// Decodes an [`op::NPC_SELECT_RESULT`] as far as this link needs it: the
/// NPC, or the code of the refusal. After the id come a `u8` of flags, a
/// `u32` when its lowest bit is set, and a `u8` count of the numbers, a
/// `u8` each, that say what the NPC offers (`EncodeSelectNPC` in the
/// package `npctalk`).
pub fn decode_npc_select(data: &[u8]) -> Result<Result<SelectedNpc, u16>, CodecError> {
    match data {
        [1, a, b, c, d, rest @ ..] => {
            let rest = match rest {
                [flags, rest @ ..] if flags & 1 != 0 => rest.get(4..).unwrap_or_default(),
                [_, rest @ ..] => rest,
                [] => rest,
            };
            let offers = match rest {
                [count, offers @ ..] => offers.get(..usize::from(*count)).unwrap_or(offers),
                [] => rest,
            };
            Ok(Ok(SelectedNpc {
                npc: u32::from_le_bytes([*a, *b, *c, *d]),
                repairs: offers.contains(&OFFERS_REPAIR),
            }))
        }
        _ => npc_refusal(data).map(Err),
    }
}

/// Decodes an [`op::NPC_OPEN_RESULT`] or an [`op::NPC_END_RESULT`]: done,
/// or the code of the refusal.
pub fn decode_npc_done(data: &[u8]) -> Result<Result<(), u16>, CodecError> {
    match data {
        [1, ..] => Ok(Ok(())),
        _ => npc_refusal(data).map(Err),
    }
}

fn npc_refusal(data: &[u8]) -> Result<u16, CodecError> {
    match data {
        [kind, low, high, ..] if *kind != 1 => Ok(u16::from_le_bytes([*low, *high])),
        _ => Err(CodecError::Truncated("the NPC's answer")),
    }
}

/// A refusal of the NPC talk in words (the codes of `npctalk`).
pub fn npc_refusal_words(code: u16) -> String {
    match code {
        3 => "there is no such NPC, or it has none".to_owned(),
        4 => "the NPC is too far".to_owned(),
        5 => "the NPC does not offer that".to_owned(),
        0x1c0b => "the character is busy at an NPC or with a trade".to_owned(),
        other => format!("the game's code 0x{other:04x}"),
    }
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

/// What is added to a bag slot in an item operation.
const BAG_OFFSET: u8 = 13;
/// An item operation's type for a sale.
const MOVE_SELL: u8 = 9;
/// An item operation's type for a deposit.
const MOVE_DEPOSIT: u8 = 2;

fn move_slot(slot: u8) -> Result<u8, CodecError> {
    slot.checked_add(BAG_OFFSET)
        .ok_or_else(|| CodecError::Invalid(format!("bag slot {slot} is past the last")))
}

/// The item operation that sells `quantity` of a bag slot ([`op::ITEM_MOVE`]).
pub fn item_sell(slot: u8, quantity: u32, npc: u32) -> Result<Vec<u8>, CodecError> {
    let count = u16::try_from(quantity)
        .map_err(|_| CodecError::Invalid(format!("{quantity} is more than one sale takes")))?;
    let mut out = vec![MOVE_SELL, move_slot(slot)?];
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&npc.to_le_bytes());
    Ok(out)
}

/// The item operation that puts a bag slot's whole stack in the storage
/// ([`op::ITEM_MOVE`]).
pub fn item_deposit(slot: u8, storage_slot: u8, npc: u32) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![MOVE_DEPOSIT, move_slot(slot)?, storage_slot];
    out.extend_from_slice(&npc.to_le_bytes());
    Ok(out)
}

/// One [`op::ITEM_MOVE_RESULT`], as far as this link asks for item
/// operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemMoveResult {
    /// A sale from this bag slot was done.
    Sold(u8),
    /// A deposit from this bag slot was done.
    Deposited(u8),
    /// An operation was refused, with the game's code.
    Refused(u16),
    /// Another operation's answer: a client does more of them than this
    /// link asks for.
    Other,
}

/// Decodes an [`op::ITEM_MOVE_RESULT`].
pub fn decode_item_move(data: &[u8]) -> Result<ItemMoveResult, CodecError> {
    let short = CodecError::Truncated("the item operation's answer");
    match data {
        [1, MOVE_SELL, rest @ ..] if rest.len() >= 8 => Ok(rest[0]
            .checked_sub(BAG_OFFSET)
            .map_or(ItemMoveResult::Other, ItemMoveResult::Sold)),
        [1, MOVE_DEPOSIT, rest @ ..] if rest.len() >= 2 => Ok(rest[0]
            .checked_sub(BAG_OFFSET)
            .map_or(ItemMoveResult::Other, ItemMoveResult::Deposited)),
        [1, MOVE_SELL | MOVE_DEPOSIT, ..] | [] | [1] => Err(short),
        [1, ..] => Ok(ItemMoveResult::Other),
        [_, low, high, ..] => Ok(ItemMoveResult::Refused(u16::from_le_bytes([*low, *high]))),
        _ => Err(short),
    }
}

/// An item operation's refusal in words (the codes of `itemop.go`).
pub fn item_refusal_words(code: u16) -> String {
    match code {
        0x180f => "not enough gold".to_owned(),
        0x1807 => "the bag is full".to_owned(),
        0x1809 => "the bag slot is empty".to_owned(),
        0x1829 => "nothing to move".to_owned(),
        0x183b => "it cannot be sold at a shop".to_owned(),
        0x1c0b => "the character is busy with a trade".to_owned(),
        3 => "the NPC does not offer that".to_owned(),
        4 => "the NPC is too far".to_owned(),
        0x1c0d => "no NPC has its store or storage open".to_owned(),
        other => format!("the game's code 0x{other:04x}"),
    }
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

    #[test]
    fn writes_a_clients_sale_and_deposit_and_reads_their_answers() {
        assert_eq!(
            item_sell(3, 20, 0x0102_0304),
            Ok(vec![9, 16, 20, 0, 4, 3, 2, 1])
        );
        assert_eq!(item_deposit(0, 5, 7), Ok(vec![2, 13, 5, 7, 0, 0, 0]));
        assert!(item_sell(243, 1, 0).is_err());
        assert!(item_sell(3, 70_000, 0).is_err());

        // A sale's answer: the slot, the count, the NPC and a last byte.
        let sold = [1, 9, 16, 20, 0, 4, 3, 2, 1, 0xff];
        assert_eq!(decode_item_move(&sold), Ok(ItemMoveResult::Sold(3)));
        assert_eq!(
            decode_item_move(&[1, 2, 13, 5]),
            Ok(ItemMoveResult::Deposited(0))
        );
        assert_eq!(
            decode_item_move(&[2, 0x0f, 0x18]),
            Ok(ItemMoveResult::Refused(0x180f))
        );
        // A split, which a player does by hand.
        assert_eq!(
            decode_item_move(&[1, 0, 13, 14, 1, 0]),
            Ok(ItemMoveResult::Other)
        );
        assert!(decode_item_move(&sold[..9]).is_err());
        assert!(decode_item_move(&[2, 0x0f]).is_err());
        assert!(decode_item_move(&[]).is_err());
        assert_eq!(item_refusal_words(0x180f), "not enough gold");
        assert_eq!(item_refusal_words(0x1811), "the game's code 0x1811");
    }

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
