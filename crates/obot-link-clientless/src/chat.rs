//! The chat: saying a line, the lines that arrive, and the server's answer
//! to a line said.
//!
//! From OpenSRO's server code (`server/internal/session/chat.go`).
//!
//! - A line said names its channel by a number, carries a number of the
//!   sender's own choosing, the receiver's name (empty unless it is a
//!   whisper) and the text.
//! - The answer repeats the channel and the sender's number, and says yes
//!   or gives a code; it does not repeat the text.
//! - A line of the nearby chat is not sent back to the one who said it; a
//!   line of the party's chat is.
//! - A line that arrives names its channel, the speaker (empty for a
//!   notice) and the text, and a coloured global line ends with four bytes
//!   of colour.
//! - The server refuses an empty line.

use crate::codec::{put_string, CodecError, Reader};

/// Opcodes.
pub mod op {
    /// Client to server: say a line.
    pub const SEND: u16 = 0x00a5;
    /// Server to client: a line arrived.
    pub const UPDATE: u16 = 0x00a6;
    /// Server to client: the answer to a line said.
    pub const RESULT: u16 = 0x00a7;
}

/// The channels' numbers.
pub mod channel {
    /// Everybody near.
    pub const ALL: u8 = 0x01;
    /// One player, by name.
    pub const WHISPER: u8 = 0x02;
    /// A game master's line to everybody near.
    pub const ALL_GM: u8 = 0x03;
    /// The party.
    pub const PARTY: u8 = 0x04;
    /// The guild.
    pub const GUILD: u8 = 0x05;
    /// The whole server; said by using an item, not by [`super::op::SEND`].
    pub const GLOBAL: u8 = 0x06;
    /// A notice.
    pub const NOTICE: u8 = 0x07;
    /// A stall's chat.
    pub const STALL: u8 = 0x09;
    /// The guild's union.
    pub const UNION: u8 = 0x0b;
    /// The academy.
    pub const ACADEMY: u8 = 0x10;
}

/// What a refusal's code means, in words, for the codes the server's code
/// names; `None` for any other.
pub fn refusal_words(code: u16) -> Option<&'static str> {
    Some(match code {
        0x0003 => "that player cannot be found",
        0x2006 => "the character is silenced",
        0x2008 => "the command is not valid",
        0x200a => "the character is in no party",
        0x200b | 0x200c => "the union does not allow it",
        0x200d => "the character cannot chat now",
        0x200e => "the union's chat is limited",
        0xf001 => "the character is in no guild",
        0xf002 => "the character is in no academy",
        0xf003 => "there is no item for a global line in that slot",
        0xf004 => "the line is empty",
        0xf005 => "the character's level is too low for a global line",
        _ => return None,
    })
}

/// The request to say `text` on `channel`. `to` is the receiver of a
/// whisper and empty otherwise; `index` comes back in the answer.
pub fn send_request(channel: u8, index: u8, to: &str, text: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![channel, index];
    put_string(&mut out, to)?;
    put_string(&mut out, text)?;
    Ok(out)
}

/// A line that arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The channel's number.
    pub channel: u8,
    /// The speaker; empty for a notice.
    pub sender: String,
    /// The text.
    pub text: String,
}

/// Decodes [`op::UPDATE`].
pub fn decode_update(data: &[u8]) -> Result<Line, CodecError> {
    let mut r = Reader::new(data);
    let channel = r.u8("the channel")?;
    let sender = r.string("the speaker")?;
    let text = r.string("the text")?;
    // A coloured line ends with its colour, which a bot has no use for.
    match r.rest().len() {
        0 | 4 => Ok(Line {
            channel,
            sender,
            text,
        }),
        more => Err(CodecError::Trailing(more)),
    }
}

/// The answer to a line said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Whether the line was taken.
    pub ok: bool,
    /// The channel's number, as the request had it.
    pub channel: u8,
    /// The request's number.
    pub index: u8,
    /// Why not, when it was not taken.
    pub code: u16,
    /// The receiver the request named.
    pub target: String,
}

/// Decodes [`op::RESULT`].
pub fn decode_result(data: &[u8]) -> Result<Answer, CodecError> {
    let mut r = Reader::new(data);
    let ok = r.u8("the result")? != 0;
    let channel = r.u8("the channel")?;
    let index = r.u8("the request's number")?;
    let code = r.u16("the code")?;
    let target = r.string("the receiver")?;
    r.finish()?;
    Ok(Answer {
        ok,
        channel,
        index,
        code,
        target,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The bytes of a line that arrives, as the server writes them.
    pub(crate) fn update_bytes(channel: u8, sender: &str, text: &str) -> Vec<u8> {
        let mut out = vec![channel];
        put_string(&mut out, sender).unwrap();
        put_string(&mut out, text).unwrap();
        out
    }

    /// The bytes of an answer, as the server writes them.
    pub(crate) fn result_bytes(
        ok: bool,
        channel: u8,
        index: u8,
        code: u16,
        target: &str,
    ) -> Vec<u8> {
        let mut out = vec![u8::from(ok), channel, index];
        out.extend_from_slice(&code.to_le_bytes());
        put_string(&mut out, target).unwrap();
        out
    }

    #[test]
    fn writes_a_line_and_reads_the_answer() {
        assert_eq!(
            send_request(channel::WHISPER, 7, "Ann", "hi").unwrap(),
            [2, 7, 3, 0, b'A', b'n', b'n', 2, 0, b'h', b'i']
        );
        assert_eq!(
            send_request(channel::ALL, 0, "", "yo").unwrap(),
            [1, 0, 0, 0, 2, 0, b'y', b'o']
        );
        let answer =
            decode_result(&result_bytes(false, channel::WHISPER, 7, 0x0003, "Ann")).unwrap();
        assert_eq!(
            answer,
            Answer {
                ok: false,
                channel: 2,
                index: 7,
                code: 3,
                target: "Ann".to_owned()
            }
        );
        assert_eq!(
            refusal_words(answer.code),
            Some("that player cannot be found")
        );
        assert_eq!(refusal_words(0x7777), None);
        assert!(decode_result(&[1, 1]).is_err());
    }

    #[test]
    fn reads_a_line_with_or_without_a_colour() {
        let mut bytes = update_bytes(channel::GLOBAL, "Bob", "selling");
        let line = decode_update(&bytes).unwrap();
        assert_eq!(
            (line.channel, line.sender.as_str(), line.text.as_str()),
            (6, "Bob", "selling")
        );
        bytes.extend_from_slice(&0xff00_ff00_u32.to_le_bytes());
        assert_eq!(decode_update(&bytes).unwrap(), line);
        bytes.push(0);
        assert_eq!(decode_update(&bytes), Err(CodecError::Trailing(5)));
        let notice = decode_update(&update_bytes(channel::NOTICE, "", "restart at noon")).unwrap();
        assert_eq!(notice.sender, "");
    }
}
