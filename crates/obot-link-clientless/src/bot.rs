//! The bot's declaration: a bot says to the server that it is one, and the
//! server answers with its operator's policy.
//!
//! The layouts are from OpenSRO's `docs/protocol/bot_hello.md`. What that
//! page says and this link relies on:
//!
//! - The declaration is the server's only way of knowing: it is whatever
//!   the client says. This link always says it.
//! - It may be sent before the login. A hello the server can read is
//!   answered, and the answers come in the order of the hellos, so the
//!   answer to one sent before the login request comes before the login's
//!   own.
//! - A server that refuses a bot before the login answers and then closes
//!   the connection.
//! - A server that predates the declaration does not answer it and logs
//!   the session in as any other.

use crate::codec::{CodecError, Reader};

/// Opcodes of the declaration.
pub mod op {
    /// Client to server: `u8 version`, `u8 kind`, `u8 state`.
    pub const HELLO: u16 = 0x000c;
    /// Server to client: `u8 version`, `u8 verdict`, `u8 policy`.
    pub const ANSWER: u16 = 0x000d;
}

/// The version of the declaration this link speaks.
pub const VERSION: u8 = 1;

/// The device hello, which goes before the declaration: an opaque id for
/// the installation the session comes from. From OpenSRO's
/// `docs/protocol/device_id.md`: client to server, on the connection that
/// logs in and before the login; `u8 version` (1), then the id's 32 bytes;
/// no answer. The id is made outside the link.
pub mod device {
    /// Client to server: the device id.
    pub const HELLO: u16 = 0x000b;
    /// The version of the hello this link speaks.
    pub const VERSION: u8 = 1;

    /// The payload of [`HELLO`].
    pub fn hello(id: &[u8; 32]) -> Vec<u8> {
        let mut data = Vec::with_capacity(33);
        data.push(VERSION);
        data.extend_from_slice(id);
        data
    }
}

/// What kind of bot declares itself.
pub mod kind {
    /// A program of its own with no game client: this link.
    pub const NO_CLIENT: u8 = 1;
    /// A program beside a running client, acting through it.
    pub const BESIDE_CLIENT: u8 = 2;
    /// The client's built-in bot.
    pub const BUILT_IN: u8 = 3;
}

/// The payload of [`op::HELLO`]: a bot of `kind` plays this session, or no
/// longer does.
pub fn hello(kind: u8, playing: bool) -> Vec<u8> {
    vec![VERSION, kind, u8::from(playing)]
}

/// What a server's operator allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Any bot that declares itself.
    Allowed,
    /// Only the client's built-in bot.
    BuiltInOnly,
    /// No bots.
    Refused,
    /// A policy this build has no name for, by its number.
    Other(u8),
}

impl Policy {
    /// The policy in words.
    pub fn words(self) -> String {
        match self {
            Policy::Allowed => "bots are allowed".to_owned(),
            Policy::BuiltInOnly => "only the game's built-in bot is allowed".to_owned(),
            Policy::Refused => "bots are not allowed".to_owned(),
            Policy::Other(n) => format!("policy {n}"),
        }
    }
}

/// What the server said to a declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The server took note.
    Accepted,
    /// Refused: the server allows no bots.
    NoBots,
    /// Refused: the server allows only the built-in bot.
    BuiltInOnly,
    /// Refused: too many bots play from this address.
    TooMany,
    /// A verdict this build has no name for, by its number. It is taken as
    /// a refusal: only one number says yes.
    Other(u8),
}

impl Verdict {
    /// Why a bot was refused, in words; `None` for the verdict that
    /// accepts.
    pub fn refusal(self) -> Option<String> {
        match self {
            Verdict::Accepted => None,
            Verdict::NoBots => Some("this server allows no bots".to_owned()),
            Verdict::BuiltInOnly => {
                Some("this server allows only the game's built-in bot".to_owned())
            }
            Verdict::TooMany => Some("too many bots play from this address".to_owned()),
            Verdict::Other(n) => Some(format!("the server refused the bot with verdict {n}")),
        }
    }
}

/// The server's answer to a declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    /// What it said to this bot.
    pub verdict: Verdict,
    /// Its operator's policy.
    pub policy: Policy,
}

/// Decodes [`op::ANSWER`]. An answer of another version than this link
/// speaks is `None`: what it says cannot be relied on.
pub fn decode_answer(data: &[u8]) -> Result<Option<Answer>, CodecError> {
    let mut r = Reader::new(data);
    if r.u8("the version")? != VERSION {
        return Ok(None);
    }
    let verdict = match r.u8("the verdict")? {
        1 => Verdict::Accepted,
        2 => Verdict::NoBots,
        3 => Verdict::BuiltInOnly,
        4 => Verdict::TooMany,
        other => Verdict::Other(other),
    };
    let policy = match r.u8("the policy")? {
        1 => Policy::Allowed,
        2 => Policy::BuiltInOnly,
        3 => Policy::Refused,
        other => Policy::Other(other),
    };
    r.finish()?;
    Ok(Some(Answer { verdict, policy }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_the_hello_and_reads_the_answer() {
        assert_eq!(hello(kind::NO_CLIENT, true), [1, 1, 1]);
        let id: [u8; 32] = std::array::from_fn(|i| i as u8 + 1);
        let device = device::hello(&id);
        assert_eq!(device.len(), 33);
        assert_eq!((device[0], &device[1..]), (1, &id[..]));
        assert_eq!(hello(kind::BUILT_IN, false), [1, 3, 0]);
        assert_eq!(
            decode_answer(&[1, 1, 1]).unwrap(),
            Some(Answer {
                verdict: Verdict::Accepted,
                policy: Policy::Allowed,
            })
        );
        let refused = decode_answer(&[1, 3, 2]).unwrap().unwrap();
        assert_eq!(refused.verdict, Verdict::BuiltInOnly);
        assert_eq!(refused.policy, Policy::BuiltInOnly);
        assert_eq!(
            refused.verdict.refusal().unwrap(),
            "this server allows only the game's built-in bot"
        );
        assert_eq!(Verdict::Accepted.refusal(), None);
        for (verdict, policy) in [(2, 3), (4, 1)] {
            let answer = decode_answer(&[1, verdict, policy]).unwrap().unwrap();
            assert!(answer.verdict.refusal().is_some());
        }
        // A number this build does not know is kept, and a verdict that is
        // not the one that accepts is a refusal.
        let unknown = decode_answer(&[1, 9, 7]).unwrap().unwrap();
        assert_eq!(unknown.verdict, Verdict::Other(9));
        assert!(unknown.verdict.refusal().is_some());
        assert_eq!(unknown.policy.words(), "policy 7");
        // Another version is not read; a short or long one is an error.
        assert_eq!(decode_answer(&[2, 1, 1]).unwrap(), None);
        assert_eq!(decode_answer(&[2]).unwrap(), None);
        assert!(decode_answer(&[1, 1]).is_err());
        assert!(decode_answer(&[1, 1, 1, 0]).is_err());
        assert!(decode_answer(&[]).is_err());
    }
}
