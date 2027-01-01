# oBot

oBot is the official automation tool for [TrueSRO](https://github.com/TrueSRO/TrueSRO).
Choose a training area, set a skill rotation, and tell your character when to use
potions, pick up drops, or head back to town for supplies.

**[Download TrueSRO](https://github.com/TrueSRO/TrueSRO/releases/latest)** ·
[Standalone oBot](https://github.com/TrueSRO/oBot/releases/latest) ·
[Profile guide](docs/PROFILE.md) ·
[Plugins](docs/PLUGINS.md)

## Start in the game

**TrueSRO includes oBot.** Each server decides which kinds of automation it allows.

1. Enter the world, press **Esc**, and choose **Macro** from the System menu.
2. Open **Options** beside **Auto-Potion** and choose when to use HP and MP potions.
   Use **Auto-Skills** to choose attacks and **Auto-Hunt** to set your training area.
3. Turn on the sections you want, then select **Start**. Check **Status** to see
   what your character is doing.

Settings are saved per character and take effect the next time you select **Start**.
Closing the window leaves oBot running. Select **Stop** to take over.

## Run oBot separately

[Standalone downloads](https://github.com/TrueSRO/oBot/releases/latest) include
the command-line tool and desktop app for Windows, macOS, and Linux (x64 and ARM64).

| Mode | Profile settings |
| --- | --- |
| With a client | Enable the [bot bridge](docs/PROFILE.md#playing-through-a-running-client), set `server.character` to your current character, and point `bridge.token` at the client’s token file. |
| Clientless | Set the server address, account, and character in `[server]`. Supply your password through `OBOT_PASSWORD` or standard input. |

Use the [profile guide](docs/PROFILE.md) to create `my.toml` in the extracted
folder. Keep passwords out of the file. Use your own game archives for
skill names, item data, and navigation.

### Start from a terminal

Run this command in the extracted folder to start automation immediately.

```sh
./obot run --profile my.toml
```

### Start from the desktop app

To check your inventory and map before starting, use the [desktop app](docs/GUI.md).

1. Open two terminals in the extracted folder. Set `OBOT_API_TOKEN` to the same
   private value of at least 16 characters in both.
2. In the first, run `./obot serve --profile my.toml --stopped`.
3. In the second, run `./obot-gui`. Select **Start** when you’re ready.

Closing the app leaves `obot serve` running.

## Check a download

Every release from v0.2.19 on has `SHA3-384SUMS`, the hash of each package, and
`SHA3-384SUMS.asc`, its signature with the TrueSRO key
(`EBE6 DBA1 9FFA 2E65 DFCA BEE6 8137 272D 52E3 BB04`), which is in `keys/`:

```sh
gpg --import keys/truesro.asc
gpg --verify SHA3-384SUMS.asc SHA3-384SUMS
openssl dgst -sha3-384 obot-v0.2.19-x86_64-unknown-linux-gnu.tar.gz      # has to be the hash in SHA3-384SUMS
```

## Extend oBot

- [Write a plugin](docs/PLUGINS.md) in Rust for the WebAssembly sandbox or in
  Python as a separate program.
- [Use the gRPC API](docs/API.md) to read character status, issue commands, and
  subscribe to events.
- [Explore the architecture](docs/ARCHITECTURE.md), check the [feature list](docs/FEATURES.md),
  or read the [contribution guide](AGENTS.md).

With `rustup` installed, run these commands from the repository root.

```sh
cargo build -p obot-cli
cargo test --workspace
```

oBot is released under the [MIT license](LICENSE). Please keep game files out of contributions.
