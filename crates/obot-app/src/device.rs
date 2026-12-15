//! The device id: an opaque, stable id for the installation, which a
//! current OpenSRO client sends the server just before it logs in.
//!
//! A server's operator can limit how many accounts log in from one device,
//! ban a device, or refuse a client that sends no id. A bot that sends one
//! is counted and held to those rules like any other client from the same
//! machine; a bot that sends none is turned away by a server that requires
//! one.
//!
//! How the id is made is from OpenSRO's `docs/protocol/device_id.md`: the
//! client keeps a random token for each server, 32 bytes as 64 lower-case
//! hex characters, and the id is
//!
//! ```text
//! SHA-256( "opensro-device-id-v1:" + token )
//! ```
//!
//! with the token as its text. No fact about the machine goes into it.
//!
//! oBot keeps its token in the file the profile names (`server.device`),
//! and makes one there when the file does not exist. That is oBot's own
//! choice: OpenSRO's client keeps its tokens in its own settings, which
//! oBot does not read, so a bot and a client on one machine are two
//! devices to the server unless the file holds the client's token.

use std::fs;
use std::io::{ErrorKind, Write};

use sha2::{Digest, Sha256};

/// What goes before the token in the hash.
const DOMAIN: &str = "opensro-device-id-v1:";

/// The length of a token: 32 bytes as hex.
const TOKEN_LEN: usize = 64;

/// The id a token gives.
pub fn id_from_token(token: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(DOMAIN.as_bytes());
    hash.update(token.as_bytes());
    hash.finalize().into()
}

/// The first twelve hex characters of an id: what OpenSRO's server logs
/// and shows of it.
pub fn tag(id: &[u8; 32]) -> String {
    id[..6].iter().map(|b| format!("{b:02x}")).collect()
}

fn is_token(text: &str) -> bool {
    text.len() == TOKEN_LEN
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A new token, from the operating system's randomness.
fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; TOKEN_LEN / 2];
    getrandom::getrandom(&mut bytes)
        .map_err(|e| format!("the system gave no random bytes: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The device id of the token in the file at `path`. A file that does not
/// exist is made, with a new token. The token is never printed.
pub fn load_or_create(path: &str) -> Result<[u8; 32], String> {
    let trouble = |why: String| format!("the device file {path}: {why}");
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let token = new_token().map_err(&trouble)?;
            // Only if it is still not there: two bots started together
            // must end up with one token.
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            // The file is the installation's own: where the system has
            // such a thing, nobody else may read it.
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(path) {
                Ok(mut file) => {
                    writeln!(file, "{token}").map_err(|e| trouble(e.to_string()))?;
                    token
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    fs::read_to_string(path).map_err(|e| trouble(e.to_string()))?
                }
                Err(e) => return Err(trouble(e.to_string())),
            }
        }
        Err(e) => return Err(trouble(e.to_string())),
    };
    let token = text.trim();
    if !is_token(token) {
        return Err(trouble(
            "it does not hold a token: 64 characters of 0-9 and a-f".to_owned(),
        ));
    }
    Ok(id_from_token(token))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(id: &[u8; 32]) -> String {
        id.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn makes_the_id_opensro_makes() {
        // The test vector of OpenSRO's docs/protocol/device_id.md.
        let id = id_from_token("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
        assert_eq!(
            hex(&id),
            "eb6bc53e8e9ec862a14c68718459b1d102989196a30ebfbb70d55ce92c0ea482"
        );
        assert_eq!(tag(&id), "eb6bc53e8e9e");
    }

    #[test]
    fn keeps_its_token_in_the_file() {
        let dir = std::env::temp_dir().join(format!("obot-device-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("device");
        let path = path.to_str().unwrap();
        let _ = fs::remove_file(path);

        // The first use makes a token; the next reads the same one.
        let first = load_or_create(path).unwrap();
        let token = fs::read_to_string(path).unwrap();
        assert!(is_token(token.trim()));
        assert_eq!(first, id_from_token(token.trim()));
        assert_eq!(load_or_create(path).unwrap(), first);

        // A token put there by hand is used as it is.
        let given = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        fs::write(path, format!("{given}\n")).unwrap();
        assert_eq!(load_or_create(path).unwrap(), id_from_token(given));

        // What is not a token is refused, and is not printed back.
        for bad in ["", "not a token", &given[..62], &given.to_uppercase()] {
            fs::write(path, bad).unwrap();
            let why = load_or_create(path).unwrap_err();
            assert!(why.contains("does not hold a token"), "{why}");
            assert!(bad.is_empty() || !why.contains(bad), "{why}");
        }
        fs::remove_dir_all(&dir).unwrap();

        // A file that cannot be made is an error.
        assert!(load_or_create("/nonexistent/obot/dir/device").is_err());
    }
}
