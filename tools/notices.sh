#!/bin/bash
# Writes THIRD_PARTY_NOTICES.txt for the packages of a release: what is built into the
# programs and the game's library, with the full text of each licence. Needs cargo-about
# (0.9.2).
#   tools/notices.sh > THIRD_PARTY_NOTICES.txt
# From Cargo.lock for all six targets, so that it is what was built.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
about="${CARGO_ABOUT:-cargo-about}"; command -v "$about" > /dev/null || about="$HOME/.cargo/bin/cargo-about"
cat <<'E1'
THIRD-PARTY NOTICES

oBot (MIT licence, https://github.com/TrueSRO/oBot) is built from the Rust crates below.
Each one's exact source is at https://crates.io/crates/<name>/<version>, or in the
repository named with it.

E1
"$about" generate --workspace --locked --fail -c tools/about.toml tools/about.hbs
# The standard library's own texts, as the toolchain brings them.
doc="$(rustc --print sysroot)/share/doc"
printf '\n================================================================================\nThe Rust standard library (MIT OR Apache-2.0, https://github.com/rust-lang/rust)\n\n'
cat "$(find "$doc" -name LICENSE-MIT | sort | head -1)"
