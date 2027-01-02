# Working on oBot

oBot is the automation plugin for TrueSRO: a Rust workspace holding one bot
engine and the programs that host it. This file is what a contributor or an
agent needs before changing anything. Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
next.

## Hard rules

- **Never commit game data.** No `.pk2`, no extracted tables, maps or
  textures, not even as test fixtures. Players bring their own archives and
  oBot reads them at run time. Tests use synthetic values.
- **No code from other bots.** Other bots are studied for what they do, from
  their public documentation and from using them. Nothing decompiled,
  disassembled or copied from another bot's program or source goes into this
  repository, and neither does any AGPL or GPL code or data: oBot is MIT.
- **Never present a guess as a fact.** An opcode, a field layout, a timing or
  a formula goes in only when it was taken from TrueSRO's code or documents
  or measured against a running TrueSRO server. Say which. If it is neither,
  leave it out.
- **The engine stays free of I/O.** `obot-core` has no sockets, no clock, no
  threads and no dependencies on a link, a UI or Godot. Time is passed in.
- **No `unsafe`** in the workspace (it is forbidden by the workspace lints).
  A crate that must have it, such as the Godot binding, opts in by itself and
  says why.
- **Passwords and tokens never reach a log, an event or the API's output.**

## Before a commit

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

CI runs the same on six targets. A change is not done until it builds on all
of them.

## Layout

| Path | What |
|---|---|
| `crates/obot-core` | The engine: world model, behaviours, the `GameLink` seam. |
| `crates/obot-wire` | TrueSRO's frame codec, sans-I/O. |
| `crates/obot-link-clientless` | The clientless link: login, world entry, movement over the wire. |
| `crates/obot-data` | The game's tables, read at run time from the player's own archive. |
| `crates/obot-link-clientless` | The link that speaks TrueSRO's wire itself. |
| `crates/obot-data` | Reads the game's tables from the player's own files. |
| `crates/obot-nav` | Path finding over the game's own map, sans-I/O. |
| `crates/obot-app` | Profiles, and setting a bot up from one. |
| `crates/obot-api` | The API `obot.v1`: schema, server, client. |
| `crates/obot-cli` | The `obot` program. |
| `crates/obot-gui` | The desktop app, an API client. |
| `crates/obot-plugin-host` | Runs WebAssembly plugins as behaviours, in a sandbox. |
| `crates/obot-godot` | The bot as a library the game loads: the built-in bot. The one crate with an `unsafe` line (Godot's entry point). |
| `crates/obot-plugin` | What a plugin in Rust is written against. |
| `crates/obot-plugin-example` | An example plugin, built for `wasm32-unknown-unknown`. |
| `python/` | The API for Python: the `obot` package, for plugins that are programs. |
| `docs/` | Architecture and the feature checklist. |

## Releases

The version is the workspace's (`Cargo.toml`, `[workspace.package]`): the
programs print it (`obot version`) and the game's library tells it to the
game (`OBotEmbedded.version()`), so the game shows the library's own. Every
commit TrueSRO ships (its `native/obot.pin`) is a release:

1. Raise the version in `Cargo.toml` and let `cargo build` write it into
   `Cargo.lock`.
2. Write `docs/releases/vX.Y.Z.md`: what changed, in words a player reads.
3. Commit, run the gates, push `dev`, and wait for CI on all six targets.
4. `git tag -s vX.Y.Z -m "oBot X.Y.Z"` on that commit and push the tag. The
   Release workflow checks that the tag is the version, builds `obot`,
   `obot-gui` and the library for the six targets, puts the notices of what
   they are built from with them (`tools/notices.sh`; a licence outside
   `tools/about.toml` stops it), and leaves a draft with the notes and the
   packages' checksums.
5. `tools/sign_release.sh vX.Y.Z` where the private key is, never on a build
   machine: it compares the packages with the draft, adds their signed hashes
   and publishes. Nothing is public before that.

## Changes that belong in TrueSRO

When the bot needs something from the game (an event the client does not
expose, a server rule), the change is made in TrueSRO, by TrueSRO's own
procedure, and oBot uses the result. oBot does not work around the game.
