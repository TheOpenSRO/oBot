# oBot

The official automation plugin for [OpenSRO](https://github.com/TheOpenSRO/OpenSRO).

One bot engine, three ways to run it:

- **Built in.** Inside the OpenSRO client, as part of the game's own interface.
- **Desktop.** A separate program attached to a running OpenSRO client.
- **Clientless.** No game client at all.

The engine, the settings and the plugins are the same in all three, so a
profile made in one works in the others.

oBot does not inject into the game or sit between the client and the server.
OpenSRO supports it directly, which is what the older bots for this kind of
game never had.

## Status

Early. What is built today:

| Piece | State |
|---|---|
| Engine core (`obot-core`): world model, behaviours, the link seam | Built, tested |
| Frame codec (`obot-wire`): OpenSRO's client-server framing | Built, tested |
| Clientless link (`obot-link-clientless`) | Logs in, lists the account's characters and enters the world, walks to a point and stops, and with your game files' tables sees other players come, walk and go: each proven against a running OpenSRO server. NPCs are read too, but that is only unit-tested. Sees the monsters around the character without any tables: where they stand, where they walk and how fast, and their health. Attacks a monster and follows the fight to the kill, and comes back from its own death at the return point. Sees the items on the ground and picks up the ones it may take. Keeps its own health, mana, gold, level and bag current, and drinks a potion when health or mana runs low. Knows which skills the character has, learns a skill, uses skills on the monster it fights and keeps its own buffs up. Follows its own walk from its run speed, so it attacks once it is in reach. Reads skills' reuse times and mana costs from the player's own files, hunts inside an area, and picks up by a filter. Performs no other action (no skill on a player or on the ground), and cannot tell when a walk has arrived (the server does not say, and the character's own speed is not read yet) |
| Game data (`obot-data`) | Reads the object, item and skill tables from your own `Media.pk2`, and single files from `Data.pk2` and `Map.pk2`, through OpenSRO's own readers |
| `obot` command-line program | `obot login`: log in without a game client, list characters, stand in the world, walk by an offset |
| Town and death | Buys, sells, repairs, uses the storage and revives. A town run goes by return scroll when the character runs short, restocks and repairs; a dead character asks to be revived. With your game's own map the character finds its way to a named NPC and back to its hunting area |
| Path finding (`obot-nav`) | Reads the game's navigation meshes and the meshes of the objects on the map from your own `Data.pk2` and `Map.pk2`, walks them by the rule OpenSRO's server walks a character by, and finds ways with it. On real map files its straight walks ended where the server's own did, 230 of 230, and each walk of the ways it found was one the server let through. `obot nav` prints a way. Going somewhere, the bot plans through the game's teleports from your own `Media.pk2`. Dungeons are not built |
| Profiles (`obot-app`) | A TOML file holds a bot's settings; `obot run --profile FILE` runs it ([docs/PROFILE.md](docs/PROFILE.md)) |
| The API (`obot-api`) | gRPC, `obot.v1`: status, start and stop, the bag, the bodies in view, actions, and a stream of events, behind a token. `obot serve` serves a bot on the loopback address and `obot ctl` is a client ([docs/API.md](docs/API.md)). TLS, gRPC-Web and changing settings over the API are not built |
| Chat and parties | Says and hears the chat (nearby, whisper, party, guild, union, academy). Answers party invitations by rule (nobody, friends, everybody), invites the players you name when they are near, and follows the party's members, over the API too ([docs/PROFILE.md](docs/PROFILE.md)). Party matching is not read |
| Pets | Calls out the pets whose items you name, sets the fighting pet on what the character hits and has the picking pet fetch what drops, with the rule that an item is never used when that might put a pet away ([docs/PROFILE.md](docs/PROFILE.md)). Feeding, reviving and the pet's bag are not built |
| The desktop app (`obot-gui`) | A window onto a served bot, speaking only the API: the character, a map of the bodies in view with click-to-walk, a list of them with attack and pick-up, the bag, and a log of what happens ([docs/GUI.md](docs/GUI.md)). Settings, item names and a map picture are not in it yet |
| Plugins in Rust | A behaviour of your own, compiled to WebAssembly and run inside the bot in a sandbox: it hears the API's events, sees the bot's state each step and answers with one of the API's actions. One file runs on every platform ([docs/PLUGINS.md](docs/PLUGINS.md)) |
| Plugins in Python | A program of its own that speaks the API, with the `obot` package in [`python/`](python); `obot serve` starts the ones a profile names and ends them with the bot ([docs/PLUGINS.md](docs/PLUGINS.md)) |
| Through a running client | With `[bridge]` in a profile, `obot` attaches to an OpenSRO client on the same machine (v0.1.680 or later, its bot bridge turned on) and plays its character through it: the client walks, fights and picks up as if you had clicked. Hunting and picking up ran through a real client; the rest, selling and depositing included, is tested against a made-up client only ([docs/PROFILE.md](docs/PROFILE.md)) |
| Built in (`obot-godot`) | The same bot as a library the game loads (OpenSRO v0.1.681 or later): a Bot window in the game's System menu starts and stops it, and the server is asked first. Run inside a client on Linux x86_64; the library is not shipped with the game yet, and its settings are a file, not a window ([docs/PROFILE.md](docs/PROFILE.md)) |

## Building

```
cargo test --workspace
cargo run -p obot-cli -- version
```

The compiler version is pinned in `rust-toolchain.toml`; `rustup` installs it
on first use. CI builds and tests Windows, macOS and Linux on x86-64 and arm64.

## Documents

- [docs/GUI.md](docs/GUI.md): the desktop app.
- [docs/PLUGINS.md](docs/PLUGINS.md): writing a plugin.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): how the pieces fit, what is
  decided and what is still open.
- [docs/FEATURES.md](docs/FEATURES.md): the feature checklist the bot is
  built against.
- [AGENTS.md](AGENTS.md): the rules for working in this repository.

## Licence

MIT. See [LICENSE](LICENSE).
