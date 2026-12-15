# The desktop app

`obot-gui` is a window onto a bot that `obot serve` runs. It speaks only the
bot's API ([API.md](API.md)), as any other client does: it holds no game
connection and no bot of its own, and closing it leaves the bot running.

```
OBOT_PASSWORD=... OBOT_API_TOKEN=... obot serve --profile my.toml
OBOT_API_TOKEN=... obot-gui
```

`--api ADDR` names another address than the default, `127.0.0.1:15780`.

## The token

With `OBOT_API_TOKEN` set, the app connects at once. Without it, the window
asks for the address and the token; the token is typed into a field that
shows dots. It is used for the API's requests and for nothing else: it is not
printed, not drawn and not stored, so it is asked for again the next time.

## What it shows

- **The bar at the top**: start and stop the bot, stop the character
  walking, disconnect. When a connection could not be made or ended, why.
- **Character**: zone, position, HP and MP, level, gold, skill points,
  speed, whether the bot is running, its behaviours, the skills it knows and
  the buffs it has.
- **Map**: the bodies in view from above, the character in the middle, the
  map's x to the right and its z upward. Monsters are red, players green,
  NPCs blue, items on the ground yellow; a dead body is a ring. A line shows
  where the character is walking to. The slider sets how far the map
  reaches. A click walks the character there, in a straight line.
- **Around**: the same bodies as a list, the nearest first, with buttons to
  attack a monster, pick an item up or walk to a body.
- **Bag**: the stacks in the bag by slot, each with a button to use it.
  Items are shown by their number; the app does not read the game's files.
- **Party**, in the character's panel: the members with their level,
  health and mana, a button to leave, and for the leader one to put a member
  out. An invitation shows there with buttons to accept or decline it. In
  **Around**, a player has a button to invite them; without a party that
  forms one that shares experience.
- **Pets**, in the character's panel: the pets and transports that are
  out, each with a button to put it away.
- **The chat line**, above the log: pick the channel (all, party, guild or
  whisper, which asks for a name), type and press Enter.
- **The log at the bottom**: what happened, in the words `obot ctl watch`
  uses, the last 400 lines.

An action asked for while the bot is running competes with the bot's own:
stop the bot first to drive the character by hand.

## What it does not do yet

Settings are not edited here (the API does not carry them: they are in the
profile). There is no map picture under the bodies, no names for items and
skills, no tray icon, no notifications and no list of several bots. The
connection is plain HTTP/2 to the address given, as the API serves it: keep
it on the loopback address.

## Building and running

`cargo build --release -p obot-gui` builds it on every target the workspace
builds on. It needs Rust 1.95 or newer, which the window toolkit asks for;
the rest of the workspace does not.

It draws with OpenGL. On Linux it loads the system's X11 or Wayland
libraries when it starts, among them `libxkbcommon-x11` under X11; a desktop
system has them.

The toolkit is egui with eframe (MIT or Apache-2.0). The fonts built into
the program come with it in the `epaint_default_fonts` crate, which states
its licence as `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0` and
carries each font's licence text beside the font. Every other crate the app
depends on offers MIT, Apache-2.0, BSD, ISC, Zlib, BSL-1.0 or Unicode-3.0
terms; none is under the GPL alone.
