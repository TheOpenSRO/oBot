//! The token every call must carry.

use std::fmt;

/// The fewest characters a token may have. oBot's own choice.
pub const MIN_LENGTH: usize = 16;

/// The token every call must carry, as `authorization: Bearer TOKEN`.
///
/// It is never printed: its `Debug` shows no part of it.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// Takes a token: at least [`MIN_LENGTH`] characters, each a visible
    /// ASCII character.
    pub fn new(text: &str) -> Result<Token, String> {
        if text.len() < MIN_LENGTH {
            return Err(format!(
                "the API token needs at least {MIN_LENGTH} characters"
            ));
        }
        if !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(
                "the API token may hold only visible ASCII characters, without spaces".to_owned(),
            );
        }
        Ok(Token(text.to_owned()))
    }

    /// The header value a call carries.
    pub(crate) fn header(&self) -> String {
        format!("Bearer {}", self.0)
    }

    /// Whether a header value carries this token. The time it takes does
    /// not depend on where the two differ.
    pub(crate) fn matches(&self, header: &[u8]) -> bool {
        let own = self.header();
        let own = own.as_bytes();
        if own.len() != header.len() {
            return false;
        }
        own.iter()
            .zip(header)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_tokens_long_and_plain_enough() {
        assert!(Token::new("0123456789abcdef").is_ok());
        assert!(Token::new("0123456789abcde").is_err());
        assert!(Token::new("0123456789 abcdef").is_err());
        assert!(Token::new("0123456789abcdef\n").is_err());
        assert!(Token::new("0123456789abcd\u{e9}f").is_err());
    }

    #[test]
    fn matches_its_own_header_and_no_other() {
        let token = Token::new("0123456789abcdef").unwrap();
        assert!(token.matches(b"Bearer 0123456789abcdef"));
        assert!(!token.matches(b"Bearer 0123456789abcdeg"));
        assert!(!token.matches(b"bearer 0123456789abcdef"));
        assert!(!token.matches(b"0123456789abcdef"));
        assert!(!token.matches(b"Bearer 0123456789abcdef0"));
        assert!(!token.matches(b""));
    }

    #[test]
    fn is_not_printed() {
        let token = Token::new("0123456789abcdef").unwrap();
        assert_eq!(format!("{token:?}"), "Token(..)");
    }
}
