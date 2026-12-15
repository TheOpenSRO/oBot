//! The client's bot bridge: the messages by which a program beside a
//! running OpenSRO client attaches to it.
//!
//! Everything here is from OpenSRO's `docs/protocol/bot_bridge.md`. In
//! short: the client listens on the loopback only; a program proves it can
//! read the client's token file and is let in when the server takes the bot;
//! from then on it is handed every game frame the client receives, and asks
//! for actions with the requests a client sends the server, which the
//! client does not forward but carries out itself, as if the player had
//! clicked.
//!
//! So the frames are the ones this crate already reads, and the requests
//! are, with few exceptions, the ones it already writes. The exceptions
//! (what the client's own request for a thing looks like, where that is not
//! the one the link sends a server) are in the session's code, each with
//! the page's layout.

use sha2::{Digest, Sha256};

use crate::codec::{CodecError, Reader};

/// The bridge's own opcodes. No game frame has one of them.
pub mod op {
    /// Program to client, the first frame: `u8 version`, `u8 kind`, the
    /// 32-byte proof.
    pub const ATTACH: u16 = 0x0018;
    /// Client to program: `u8 version`, `u8 verdict`, `u8 detail`.
    pub const ATTACHED: u16 = 0x0019;
    /// Client to program: the character as the client has it, after an
    /// attach and after every loading screen.
    pub const ARRIVAL: u16 = 0x001a;
    /// Client to program: a request was not carried out.
    pub const REFUSED: u16 = 0x001b;
    /// Either way: the attachment ends.
    pub const DETACH: u16 = 0x001c;
}

/// The version of the bridge's messages this link speaks.
pub const VERSION: u8 = 1;

/// The port the client listens on unless its settings say another.
pub const DEFAULT_PORT: u16 = 15795;

/// What goes before the token in the proof's hash.
const DOMAIN: &str = "opensro-bot-bridge-v1:";

/// Whether `text` is a token as the client writes it: 64 characters of
/// `0-9a-f`.
pub fn is_token(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The proof that the program can read the client's token: the SHA-256 of
/// the domain text and the token's 64 characters.
pub fn proof(token: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(DOMAIN.as_bytes());
    hash.update(token.as_bytes());
    hash.finalize().into()
}

/// The payload of [`op::ATTACH`].
pub fn attach(token: &str) -> Vec<u8> {
    let mut out = vec![VERSION, crate::bot::kind::BESIDE_CLIENT];
    out.extend_from_slice(&proof(token));
    out
}

/// What the client said to an attach, when it was not let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAttached {
    /// The client's verdict.
    pub verdict: u8,
    /// With verdict 4, the server's own verdict on the bot.
    pub detail: u8,
}

impl NotAttached {
    /// The refusal in words.
    pub fn words(self) -> String {
        match (self.verdict, self.detail) {
            (2, _) => "the client did not take the token: it is not this client's".to_owned(),
            (3, _) => "the client's character is not in the world yet, or the client is \
                       loading, or the server did not answer the client: try again"
                .to_owned(),
            (4, 2) => "this server allows no bots".to_owned(),
            (4, 3) => "this server allows only the game's built-in bot".to_owned(),
            (4, 4) => "too many bots play from this address".to_owned(),
            (4, other) => format!("the server refused the bot with verdict {other}"),
            (5, _) => "another program is attached to the client".to_owned(),
            (6, _) => "the client could not read the attach: it may speak another version of \
                       the bridge"
                .to_owned(),
            (other, _) => format!("the client refused the attach with verdict {other}"),
        }
    }
}

/// Decodes [`op::ATTACHED`]: let in, or why not.
pub fn decode_attached(data: &[u8]) -> Result<Result<(), NotAttached>, CodecError> {
    let mut r = Reader::new(data);
    let version = r.u8("the version")?;
    let verdict = r.u8("the verdict")?;
    let detail = r.u8("the detail")?;
    r.finish()?;
    if version != VERSION {
        return Err(CodecError::Invalid(format!(
            "version {version} of the bridge's answer"
        )));
    }
    Ok(if verdict == 1 {
        Ok(())
    } else {
        Err(NotAttached { verdict, detail })
    })
}

/// [`op::ARRIVAL`]: the character as the client has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Arrival {
    /// The character's name.
    pub name: String,
    /// The id the server's spawn, move and combat frames use for it.
    pub id: u32,
    /// The zone, as the last arrival's result spelled it.
    pub zone: String,
    /// The frame region of that result.
    pub frame_region: String,
    /// Where the character stands, in that frame.
    pub x: f32,
    /// Its height. The page says it can be unsettled right after a
    /// teleport.
    pub y: f32,
    /// North-south.
    pub z: f32,
    /// Radians, 0 facing +z.
    pub heading: f32,
    /// Health, as the client shows it.
    pub hp: i32,
    /// Full health, as the client shows it.
    pub max_hp: i32,
    /// Whether the server answered the client's declaration of the bot. A
    /// server that did not predates the declaration and does not know that
    /// a bot plays.
    pub server_knows: bool,
}

impl Arrival {
    /// The arrival as the link keeps one, whichever way it came.
    pub(crate) fn entered(&self) -> crate::messages::Entered {
        crate::messages::Entered {
            zone: self.zone.clone(),
            x: self.x,
            y: self.y,
            z: self.z,
            gender: String::new(),
            hp: self.hp,
            max_hp: self.max_hp,
            others: Vec::new(),
            frame_region: self.frame_region.clone(),
            restored: None,
            seated: Vec::new(),
            other_headings: Vec::new(),
            // The page gives the heading in radians; the wire's own angle
            // is learned at the character's first stop.
            heading: None,
            unread_tail: 0,
        }
    }

    /// Decodes the payload.
    pub fn decode(data: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(data);
        let name = r.string("the name")?;
        let id = r.u32("the character's id")?;
        let zone = r.string("the zone")?;
        let frame_region = r.string("the frame region")?;
        let x = r.f32("x")?;
        let y = r.f32("y")?;
        let z = r.f32("z")?;
        let heading = r.f32("the heading")?;
        let hp = r.i32("the health")?;
        let max_hp = r.i32("the full health")?;
        let server_knows = r.u8("whether the server knows")? != 0;
        r.finish()?;
        Ok(Arrival {
            name,
            id,
            zone,
            frame_region,
            x,
            y,
            z,
            heading,
            hp,
            max_hp,
            server_knows,
        })
    }
}

/// [`op::REFUSED`]: a request the client did not carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// The request's opcode.
    pub opcode: u16,
    /// 1: the bridge takes no such request. 2: it could not read it.
    /// 3: not possible now.
    pub reason: u8,
    /// With reason 3, why, in the client's words.
    pub detail: String,
}

impl Refused {
    /// Decodes the payload.
    pub fn decode(data: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(data);
        let opcode = r.u16("the request's opcode")?;
        let reason = r.u8("the reason")?;
        let detail = if reason == 3 {
            r.string("the detail")?
        } else {
            String::new()
        };
        r.finish()?;
        Ok(Refused {
            opcode,
            reason,
            detail,
        })
    }

    /// The refusal in words.
    pub fn words(&self) -> String {
        match self.reason {
            1 => "the client's bridge takes no such request".to_owned(),
            2 => "the client's bridge could not read the request".to_owned(),
            3 => self.detail.clone(),
            other => format!("the client's bridge refused it with reason {other}"),
        }
    }
}

/// The payload of the stop the bridge takes (`0x0022`): three floats it
/// does not use, and the flags byte 4. The client stops the walk where the
/// character stands and reports that to the server itself.
pub fn stop_request() -> Vec<u8> {
    let mut out = vec![0u8; 12];
    out.push(4);
    out
}

/// The opcode of [`stop_request`].
pub const STOP: u16 = 0x0022;

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn proves_the_token_as_the_page_says() {
        // The test vector of OpenSRO's docs/protocol/bot_bridge.md.
        assert_eq!(
            hex(&proof(TOKEN)),
            "bef8992b646be958100c7de48167a1821e5199d816c73ea1aba0b8c97b9ab89a"
        );
        let payload = attach(TOKEN);
        assert_eq!(payload.len(), 34);
        assert_eq!(&payload[..2], &[1, 2]);
        assert_eq!(payload[2..], proof(TOKEN));
        assert!(is_token(TOKEN));
        assert!(!is_token(&TOKEN[..63]));
        assert!(!is_token(&TOKEN.to_uppercase()));
    }

    #[test]
    fn reads_the_answer_to_an_attach() {
        assert_eq!(decode_attached(&[1, 1, 0]).unwrap(), Ok(()));
        let no = decode_attached(&[1, 4, 3]).unwrap().unwrap_err();
        assert_eq!(
            no.words(),
            "this server allows only the game's built-in bot"
        );
        for verdict in [2, 3, 5, 6, 9] {
            let no = decode_attached(&[1, verdict, 0]).unwrap().unwrap_err();
            assert!(!no.words().is_empty());
        }
        assert!(decode_attached(&[2, 1, 0]).is_err());
        assert!(decode_attached(&[1, 1]).is_err());
        assert!(decode_attached(&[1, 1, 0, 0]).is_err());
    }

    #[test]
    fn reads_an_arrival() {
        // The test vector of OpenSRO's docs/protocol/bot_bridge.md.
        let bytes = [
            0x04, 0x00, 0x41, 0x73, 0x68, 0x61, 0x92, 0x10, 0x00, 0x00, 0x05, 0x00, 0x66, 0x69,
            0x65, 0x6c, 0x64, 0x06, 0x00, 0x39, 0x37, 0x2f, 0x31, 0x36, 0x38, 0x00, 0x00, 0xc0,
            0x3f, 0x00, 0x00, 0x20, 0xc0, 0x00, 0x00, 0x50, 0x40, 0x00, 0x00, 0xa0, 0x3f, 0xb4,
            0x00, 0x00, 0x00, 0xc8, 0x00, 0x00, 0x00, 0x01,
        ];
        let arrival = Arrival::decode(&bytes).unwrap();
        assert_eq!(
            arrival,
            Arrival {
                name: "Asha".to_owned(),
                id: 4242,
                zone: "field".to_owned(),
                frame_region: "97/168".to_owned(),
                x: 1.5,
                y: -2.5,
                z: 3.25,
                heading: 1.25,
                hp: 180,
                max_hp: 200,
                server_knows: true,
            }
        );
        assert!(Arrival::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut long = bytes.to_vec();
        long.push(0);
        assert!(Arrival::decode(&long).is_err());
    }

    #[test]
    fn reads_a_refusal() {
        assert_eq!(
            Refused::decode(&[0x74, 0x70, 1]).unwrap(),
            Refused {
                opcode: 0x7074,
                reason: 1,
                detail: String::new(),
            }
        );
        assert_eq!(
            Refused::decode(&[0x21, 0x70, 2]).unwrap().words(),
            "the client's bridge could not read the request"
        );
        let mut busy = vec![0x6f, 0x00, 3, 8, 0];
        busy.extend_from_slice(b"too fast");
        let refused = Refused::decode(&busy).unwrap();
        assert_eq!(
            (refused.opcode, refused.words().as_str()),
            (0x006f, "too fast")
        );
        // Reason 3 carries its words; the others carry none.
        assert!(Refused::decode(&[0x6f, 0x00, 3]).is_err());
        assert!(Refused::decode(&[0x6f, 0x00, 1, 0]).is_err());
        assert_eq!(stop_request().len(), 13);
        assert_eq!(stop_request()[12], 4);
    }
}
