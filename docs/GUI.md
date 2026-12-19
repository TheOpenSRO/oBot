# The desktop app

`obot-gui` is a window onto a bot that `obot serve` runs. It speaks only the
bot's API ([API.md](API.md)), as any other client does: it holds no game
connection and no bot of its own, and closing it leaves the bot running.

```
OBOT_PASSWORD=... OBOT_API_TOKEN=... obot serve --profile my.toml
OBOT_API_TOKEN=... obot-gui
```

`--api ADDR` names another address than the default, `127.0.0.1:15780`.

To open the editor directly, run
`obot-gui --profile my.toml --media /path/to/Media.pk2`. Both arguments are
optional. You can also drop a TOML profile or a game archive on the window.
Close the current profile before dropping another one. The archive supplies
skill names and levels on Attack and item names in the bag, on the map and
in Around. The app falls back to code names or IDs when a name is missing.
Loading an archive here only changes labels. Configure the host's own
`game.media` to use names in a profile.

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
- **The chat line**, above the log: pick the channel (all, party, guild, union, academy or
  whisper, which asks for a name), type and press Enter.
- **The log at the bottom**: what happened, in the words `obot ctl watch`
  uses, the last 400 lines.

An action asked for while the bot is running competes with the bot's own:
stop the bot first to drive the character by hand.

## Configuring a profile

Choose a section in the left column. Open a local TOML file by path. Both
desktop and in-game profiles use the same settings. The desktop editor
checks the profile before saving, leaves unrelated sections alone and
refuses to overwrite a file changed since it was opened. Revert discards
your edits. Close the profile before opening another one.

Save writes the local file. Restart `obot serve` with that file to apply
changes. For the built-in bot, stop and start it in the game. The GUI
does not send the file or credentials to the bot.

- **Training Area** uses minimap coordinates. Get Position fills in the
  current point. You can also right-click on the map. Set a hunting
  radius, add named areas and select level ranges. Select an area by
  name to edit its coordinates and optional pickup radius. Blue circles
  preview hunting ranges. Gold circles preview pickup limits around you
  and around each named area.
- **Use host area** sends the name of the selected area. The bot uses the
  definition it loaded at startup. Save and restart the host first if you
  have changed that definition.
- **Walk**, **Hunt here**, **Find monster** and **Stop travel** send
  immediate orders to the connected bot. See [travel](API.md#going-somewhere)
  for their effects on a running hunt.
- **Attack** orders known skills or entries you add by name or ID. Set
  the general order first, then choose individual ranks for their own
  lists. Buffs are shared.
- **Monsters** sets targets, preferences and exclusions. Exclusions apply
  before preferences when choosing a new target. Set **Prefer ranks** to
  Giant to pick a giant before a closer normal monster. Preferred names
  take priority over ranks. The bot still defends against attackers.
- **Fight weaker attackers first** lets a weaker attacker interrupt an
  ongoing fight. The bot returns to the previous target if still eligible.
  Both normal and party monsters use the [same rules](PROFILE.md).
  Turning off **Hunt monsters** removes the hunt table when you save.
  Turn it back on before saving to restore the current draft.
- **Protection**, **Pet**, **Pick Filter**, **Town**, **Party** and
  **Notifications** edit the corresponding [profile settings](PROFILE.md).
  The game's independent pet pickup can still collect items outside the
  requested radius.

## Protect a party member

On **Monsters**, turn on **Protect party members**. Leave **Guard only**
empty to continue hunting and switch to a monster when it hits a teammate.
Enter a single name to wait for attacks on that member instead. Your
character can still defend itself. The **Party** page controls invitations
separately. You can join manually or use those rules.

Save the profile and restart the bot. The monster must match your target
rules and be inside the training boundary. The server must report monster
strikes. A teammate casting a skill does not call for help.

## Draw a training boundary

1. Open a profile, choose **Training Area** and add or select a named area.
   Use **Here** to set its return point. Set the radius for circle mode.
2. Choose **Draw on map** and click each corner in order. Map clicks add
   points while drawing. **Undo point** removes the last one. **Done**
   returns to the editor. You can also walk the boundary and use **Add here**.
3. Open **Boundary points** to edit coordinates, copy the outline, or
   paste pairs such as `10,-5 18,-8 17,-13 12,-14 9,-10` and press **Set points**.
   The in-game Macro window uses the same format under **Attack boundary**.
4. Keep **Use polygon** checked to target monsters inside the blue outline.
   Turn it off to switch back to the circle and keep your points.
   Gold pickup circles stay centred on the named area or the character.
5. **Check** and **Save** the profile. Restart the host and use **Use host area**
   to select it by name, or set its level range for automatic selection.

## What it does not do yet

Settings are local to the selected file. There is no map picture under the bodies, tray icon, desktop notification or list of several bots. The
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
