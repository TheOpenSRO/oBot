# The profile file

A profile says where a bot plays, as whom, and what it does. `obot run
--profile FILE` runs one. It is a TOML file.

```toml
[server]
addr = "127.0.0.1:15779"   # the default
user = "account"
character = "Name"
device = "obot.device"     # optional: see below

[game]
media = "/path/to/Media.pk2"
data = "/path/to/Data.pk2"
map = "/path/to/Map.pk2"

[session]
relog = true               # log in again after the connection ends
relog_delay_seconds = 5.0  # seconds to wait before it

[hunt]
monsters = "any"           # the default; or one monster's name
area = { x = -200.0, z = -880.0, radius = 250.0 }
skills = [{ name = "Strike Smash" }, { id = 41, reuse_seconds = 4.0 }]

[buffs]
skills = ["Castle Shield", 113]
emergency = [{ skill = "Group Healing", health_below = 50 }]

[loot]
gold_only = false
skip = [4]

[potions]
health_below = 70
mana_below = 30

[town]
npc = "Name"
repair = true
stock = [{ item = 4, at_least = 5, up_to = 50 }]
sell = [900, 901]
max_stacks = 40

[revive]
at_present_point = false

[route]
points = [[0.0, 0.0], [150.0, -300.0], [-200.0, -880.0]]

[script]
lines = ["walk 6437 1029", "wait 2", "cast 113", "use 4", "say hello", "stop"]

[travel]
teleports = true

[alerts]
off = ["unique"]

[party]
accept = "friends"
friends = ["Ann"]
invite = ["Bob"]
exp_share = true
item_share = false
anyone_invites = false

[pets]
call = [9001, 9002]
attack = true
fetch = true

[[plugin]]
wasm = "whereami.wasm"

[[plugin]]
run = ["python3", "whereami.py"]
```

Only `[server]` is needed; a section that is left out turns that part off.

## Playing through a running client

```toml
[server]
character = "Name"         # the character the client plays

[bridge]
token = "/path/to/bot_bridge.token"
addr = "127.0.0.1:15795"   # the default
```

With `[bridge]` oBot does not log in. It attaches to an OpenSRO client that
runs on the same machine and plays its character through it: the client
walks, fights and picks up as if you had clicked, and you can still play by
hand. `server.user`, `server.addr` and `server.device` are not used, and no
password is asked for.

- Turn the bridge on in the client first: Escape, System, Option, Extra
  Settings, "Let a bot program on this PC attach (bot bridge)". It is off by
  default. The client then writes `bot_bridge.token` in its user folder
  (`%APPDATA%\Godot\app_userdata\OpenSRO\` on Windows,
  `~/.local/share/godot/app_userdata/OpenSRO/` on Linux,
  `~/Library/Application Support/Godot/app_userdata/OpenSRO/` on macOS):
  `bridge.token` is that file's path. oBot only reads it.
- The character must be in the world. `server.character` must be the
  character the client plays; with another, oBot lets go at once.
- The client tells the server that a bot plays, and shows "Bot attached"
  for as long as one is. A server that allows no bots refuses, and oBot
  says so.
- One program at a time can be attached.
- A sale and a deposit are asked the way the client's own shop and storage
  windows ask. A deposit moves a whole stack, and the answer to a sale
  does not say the gold it brought.
- Not yet through a client: a skill cast at a point on the ground, and
  items whose use opens a box in the client.

All of it is OpenSRO's `docs/protocol/bot_bridge.md`.

## Inside the game

From OpenSRO v0.1.681 the game can run oBot in its own process, with no
second program:

- Put oBot's library (`libobot_godot.so`, `obot_godot.dll` or
  `libobot_godot.dylib`, built from `crates/obot-godot`) in the game's
  `native_bin` folder. The System menu (Escape) then has a "Bot" row. The
  library is not shipped with the game yet, and without it the game shows
  nothing of the bot.
- The Bot window starts and stops the bot. It is never on by itself.
- The profile is `obot.toml` in the game's user folder (the folder that
  holds `bot_bridge.token`, above). It is read at every start. It has
  **no** `[server]` and no `[bridge]`: the game is logged in and says
  which character plays, and a profile that has either is refused. When
  it names no `[game]` files, the game's own `Media.pk2` and `Data.pk2`
  are read, if it has them.
- The game asks the server first, as the built-in kind of bot; an
  operator can allow that kind alone. Refused, the window says so.
- What is not spoken through a client's bridge is not spoken here either.

Shown inside a client on Linux x86_64 only: it hunted with the plain attack
and picked up. Windows, macOS, ARM and an exported game are not shown yet.

oBot always tells the server that it is a bot, before it logs in (OpenSRO's
`docs/protocol/bot_hello.md`). There is no setting to turn that off. A server
whose operator allows no bots, or only the game's built-in one, refuses the
login and oBot says so; a server that predates the declaration does not
answer it, and oBot says that too and plays.

| Key | What |
|---|---|
| `server.addr` | The server. |
| `server.user`, `server.character` | The account and the character to enter the world as. |
| `session.relog` | Off by default. With it, `obot run` and `obot serve` log in again after the connection ends, or after a login that fails, instead of ending the program: the same profile, the same game files, and the character back in the world. `obot serve` keeps its API open while it does. A served bot goes back to what it was, running or stopped, and the stay counts across the logins. |
| `session.relog_delay_seconds` | Seconds to wait before logging in again. Defaults to 5. |
| `server.device` | A file that holds this installation's device token. oBot makes it, with a random token, when it does not exist, and tells the server the device id the token gives, as OpenSRO's own client does (OpenSRO's `docs/protocol/device_id.md`). An operator can limit the accounts logged in from one device, ban a device, or require an id: without this key oBot sends none, and a server that requires one refuses the login. Keep the file: a new token is a new device. Bots that share the file are one device to the server. The token is 64 characters of `0-9a-f`; it is never printed, only the first twelve characters of the id it gives. |
| `game.media` | The `Media.pk2` of your own game files. With it oBot reads a skill's reuse time and mana cost, and which items are potions. oBot ships no game data. |
| `game.packs` | The packs that lie over your game files, as in OpenSRO's client: each a `.pk3`, `.zip` or `.pk2`, or a folder of loose files, a later one over an earlier one. A file is read from the last that has it. Inside the game the game's own packs are used when the profile names none. |
| `game.data` | Their `Data.pk2`, which holds the map. With it the character finds its ways: back to `hunt.area`, and to `town.npc`. Each walk of a found way is one OpenSRO's server lets through, by its own rule, around what stands on the map and over what is walked on. |
| `game.map` | Their `Map.pk2`, for its list of the map's objects. Without it the list inside `Data.pk2` is used. Needs `game.data`. |
| `hunt.monsters` | One name, several separated by commas, or `any`. A recent attacker takes precedence over an unengaged target regardless of its name or position. This requires the server to send monster strikes. |
| `hunt.skip` | Names of monsters to leave alone. One that strikes the character is still fought. |
| `hunt.skip_ranks` | Leave these ranks alone unless attacked. Choices are `normal`, `champion`, `giant`, `unique`, `titan` and `elite`. A skip overrides a preference. |
| `hunt.prefer` | Prefer the listed names among eligible monsters, ignoring ASCII case. |
| `hunt.prefer_ranks` | Same choices as `hunt.skip_ranks`. Preferred names come first, then preferred ranks, then the nearest monster. The order within a list does not matter. Both unique ranks match `unique`. |
| `hunt.lower_first` | Off by default. When a weaker monster hits you, fight it first and then resume the previous target if still eligible. Uses monster type, independent of level and remaining HP. For this comparison, normal, champion, elite, giant and titan have weights 1, 2, 4, 20 and 100. Rank 7 has weight 30. Party monsters multiply the weight by ten. Both unique types come last. Equal or unknown types cannot interrupt. |
| `hunt.protect_party` | Off by default. Prefer eligible monsters that directly struck a party member within the last 10 seconds. Requires monster strike reports. A teammate casting a skill or taking periodic damage does not trigger a switch. Self defense still applies. |
| `hunt.protect_name` | Optional single member name, compared without regard to ASCII case. With protection on, wait for hits on this member and skip ordinary hunting. Omit it to help the whole party while hunting. The party roster, area, target names, skips and leave-taken rule still apply. Turning protection off ignores this setting. |
| `hunt.areas` | Hunting areas by name, each `[[hunt.areas]]` with `name`, `x`, `y` and `radius` as the minimap shows them, and `levels = [10, 20]` for an area of those levels. When the character's level is in an area's range, it is sent there to hunt: at the start and when it levels into another area's range, across the whole map and through teleports. An area is also gone to by its name (`obot ctl goto area NAME`). Without levels an area is gone to only by name. |
| `hunt.areas[].pick_radius` | Optional limit from the named area's centre in minimap units. Use a positive number, for example `pick_radius = 12.5`. It applies on arrival, whether selected by level or by name. Both this and `loot.radius` must allow a drop when both are set. With an active area limit, an unknown map frame pauses new pickup orders. Entering another area without a limit clears the area constraint. |
| `hunt.areas[].polygon` | An optional attack boundary of 3 to 256 minimap X,Y pairs in order. For example, `polygon = [[10, -5], [18, -8], [17, -13], [12, -14], [9, -10]]`. Leave out the closing point. Edges may not cross or double back. |
| `hunt.areas[].use_polygon` | Defaults to true when points are present. Set it to false to use the radius without losing the polygon. The centre remains the travel destination. The attack boundary includes its edges. A monster that leaves while being chased is released. The bot can still defend itself or finish a fight. Pickup distances remain independent. |
| `hunt.area` | Fight only inside this circle, and walk back to its centre when it is empty. Either as the game's minimap shows it, `{ x = 6452.0, y = 786.0, radius = 50.0 }`: the centre's X and Y, and the radius in the same units, a tenth of the map's; it is placed in the zone the character is in, and nothing is inside it in a dungeon, where the minimap shows no X and Y. Or in the map's own units, `{ x = 200.0, z = 2700.0, radius = 500.0 }`, in the frame the server names, as `obot nav` takes them. |
| `hunt.area.dungeon` | For a dungeon circle use local world coordinates and the full region id, for example `{ dungeon = 32773, x = 200, z = -450, radius = 300 }`. The radius is in world units (300 is 30 metres). The hunt waits outside that region. The in-game map sets these values together. |
| `hunt.skills` | Skills to use on the monster, the preferred first: each `{ id = 3 }`, its id in the game's skill table, or `{ name = "Strike Smash" }`, its name as the game shows it or its code name (`SKILL_...`), in any case. A name stands for every level of the skill, and the highest the character knows is used: OpenSRO's server keeps every level a character learned. A name needs `game.media`, which holds the names; oBot tells at the start how many levels it found. `reuse_seconds` goes before the reuse time in the game files. |
| `hunt.skills[].rank` | Give a skill a dedicated list with `rank = "champion"`, `"giant"`, `"unique"`, `"titan"` or `"elite"`. For example, `skills = [{id = 3}, {id = 7, rank = "giant"}]` uses 7 for giants and 3 otherwise. A rank without its own list uses the general list. Skills shared across lists keep one cooldown, using the first entry's reuse time. |
| `buffs.skills` | Skills whose buff is kept on the character, each an id (`113`) or a name (`"Castle Shield"`), as for `hunt.skills`. |
| `script.lines` | A script the bot runs step by step, one command a line: `walk X Y` (walk to the game's X and Y, as the minimap shows them), `wait SECONDS` (stand that long; a fraction is taken), `cast SKILL` (cast a skill on the character), `use ITEM` (use the first bag slot holding the item), `say TEXT` (say a line in the nearby chat) and `stop` (end the script; the lines after it are not read). A skill and an item are given by id or by name, as for `hunt.skills` (a name needs `game.media`). Empty lines and lines starting with `#` are skipped. While the script has steps left it holds the body lane, so the hunt, the town loop and looting leave the character alone; a walk is taken as arrived when the character stands within 8 world units of the point, a step that gets no answer within 10 seconds is left behind. |
| `script.file` | A file whose lines are the script's lines, read when the bot is set up; its path is from where the program runs. Both may be given: the file's lines come after `lines`. |
| `buffs.emergency` | Buffs cast only while a condition holds, each a table with `skill` (an id or a name) and at least one of `health_below` (percent of health under which it is cast), `mana_below` (percent of mana) and `attackers` (monsters that struck the character in the last 10 seconds). For example `[{ skill = "Group Healing", health_below = 50 }, { skill = 301, mana_below = 20 }]`. Cast when any of its conditions holds and its buff is not on the character; left alone otherwise. |
| An imbue in either list | An imbue (such as `"Ice River Force"`) is told by the game files, and is no buff to keep up and no attack: the hunt casts it at a monster it fights or that is within 100 units, before the blow, and again when it has ended. One imbue runs at a time: with several, the first that is ready is cast. It needs `[hunt]`; with a `rank`, it is cast for monsters of that rank only. |
| `loot` | With hunting on, the character fights first. After a fight it can grab one drop within reach before choosing another monster. It walks to drops when there is no target. Pet fetching is independent. |
| `loot.radius` | Limit new pickup orders from oBot to a circle around your character. With `radius = 15.0`, oBot only sends you or your picking pet after drops within 15 minimap units, including gold. Use a positive number or omit it for the usual range. The character's view and pet's normal reach still apply. An existing fetch can finish outside the circle. The game's own pet auto-pickup runs separately. |
| `loot.gold_only` | Pick up gold and leave every item. |
| `loot.skip` | Items to leave lying: ids, or names as the game shows them or as their code names (a name needs `game.media`). |
| `loot.leave` | Kinds of item to leave lying: `"equipment"`, `"potions"` (those that restore health or mana), `"return_scrolls"`, `"other"` (everything else). Gold is always picked up. Needs `game.media`. |
| `loot.degree_at_least` | Leave equipment under this degree. Needs `game.media`. |
| `loot.rarity_at_least` | Leave equipment of a rarity under this, in OpenSRO's item rarities: 0 normal, 2 Seal, 3 set, 6 Seal set. Needs `game.media`. |
| `loot.seals` | `true` (the default): a Seal item is picked up whatever `loot.leave`, `loot.degree_at_least` and `loot.rarity_at_least` say. |
| `loot.by` | Who picks up: `"both"` (the default: the character, and the picking pet with `[pets] fetch`), or `"pet"`: the picking pet alone while it is out, and the character only while it is not. Needs `[pets] fetch = true`. |
| `revive.scroll` | `true`: read a resurrection scroll first, once a death, when the bag holds one. Needs `game.media`. |
| `revive.wait_seconds` | Lie this many seconds before reviving, for another player to revive the character. |
| `hunt.berserk` | `true`: go berserk whenever the gauge is full in a fight. |
| `hunt.leave_taken` | `true` (the default): leave alone a monster another player is fighting, one that struck at another character or at another's pet, or that another character used a skill on, in the last 10 seconds. One that strikes the character is still fought, and so is one the character's blow landed on first. The party and the character's own pets are not another player. A plain swing of another player's is told to the others without who struck, so such a fight is seen once the monster strikes back. `false`: any monster. |
| `hunt.return_after_minutes` | After this many minutes, read a return scroll and hunt no more. Potions, buffs and pets go on. |
| `potions.health_below`, `potions.mana_below` | Drink a health or a mana potion under this percentage; a vigor potion when none of that kind is left. Needs `game.media`, as every `potions` key does. |
| `potions.vigor_health_below`, `potions.vigor_mana_below` | Drink a vigor potion, which restores both, under this percentage of health or of mana. |
| `potions.universal_pill` | `true`: take a Universal pill while frozen, frostbitten, shocked, burning, poisoned or a zombie. |
| `potions.purification_pill` | `true`: take a Purification pill against the other states it ends, such as sleep, root, slowness, fear and bleeding (not stun). After one it waits 20 seconds, the pill's reuse time. |
| `potions.pet_health_below` | Give a fighting pet, a ride or a transport a pet health potion under this percentage of its health. |
| `potions.pet_hunger_below` | Feed a growing pet when its hunger gauge is under this percentage. |
| `potions.pet_revival` | `true`: bring a dead pet back with a revival potion, used on the pet's item in the bag. |

| `town.stock` | Items to keep: with fewer than `at_least` the character uses a return scroll, and in town buys up to `up_to`. Put the return scroll itself in the stock, or the character has none for the next visit. Needs `game.media`, which says which items are return scrolls. |
| `town.sell` | Items to sell at each visit: ids, or names as the game shows them or as their code names (a name needs `game.media`). |
| `town.repair` | Have everything worn and carried repaired at each visit, at an NPC that repairs: one in view, or the nearest smith or armour seller your game files put in that town (up to 300 of the minimap's units away). When none is reached, or nothing worn has lost durability, it asks where it stands, which OpenSRO servers up to 0.1.860 allow. Items in the bag are repaired too, but only the worn ones decide whether it goes to a smith. A worn item with no durability left starts a visit. |
| `town.worn_below` | Also go to town when an item the character wears has less than this percentage of its durability left, as the game tells it. With `town.repair` the visit has it repaired. |
| `town.max_stacks` | Also go to town when the bag holds this many stacks. |
| `town.npc` | Walk to this NPC before trading. An NPC of the server's own is told by the key of its kind in your game files, such as `NPC_CH_SMITH`, which needs `game.media`. It must be in view where the return scroll puts the character. With `game.data` the walk goes by a found way, otherwise straight, and a wall on the straight line ends it: name an NPC you can walk to in a line, or give `game.data`. |
| `revive` | A dead character asks to be revived, at its return point, or with `at_present_point = true` where it lies. |

| `route.points` | The way back, as points of x and z. After the character was put somewhere (at its arrival, after a return scroll, after a death) it joins the route at the nearest point, if one is within 150 units, and walks it to the end without stopping to fight. It gives up when it comes no nearer to a point for 30 seconds. |
| `alerts.off` | The kinds of alert not told; every other kind is: `died` (the character died), `whisper` (someone whispered to it), `game_master` (a game master spoke), `unique` (a unique monster came into view), `disconnected` (the game was lost). The program prints an alert as `alert: ...`, the game's Macro window shows it, and the API sends it as an `Alert` event. |
| `travel.teleports` | `true` (the default): going somewhere, take a town's gate, a ferry or an airship when that is quicker than the way found on foot by at least 30 seconds, when no way on foot leads there, or when the way walked gets no shorter in two minutes. The network is read from `game.media`. From level 21 the game charges a link's fee, and a link the character has not the gold for is not taken. `false`: always walk. |
| `party.accept` | Whose invitations to a party are accepted: `nobody` (the default), `friends` or `everybody`. The others are declined. Without a `[party]` section an invitation is left unanswered, and the server drops it after 30 seconds. |
| `party.friends` | The players `accept = "friends"` means, by name, written exactly as the game writes them. An inviter is known by name only when the bot sees them, which needs `game.media`. |
| `party.invite` | Players to invite when they are within 600 units, by name; needs `game.media`. Without a party the character forms one with them, which the server allows from level 5; in a party it invites when it is the leader or the party lets anyone invite. One invitation is open at a time, the next goes out 32 seconds after the last unless that one was answered, and the same player is asked again after 2 minutes. |
| `party.exp_share`, `party.item_share`, `party.anyone_invites` | The kind of party the character forms. One that shares experience holds 8 members, one that does not holds 4. |
| `pets.call` | The ids of the items whose pets to call out. An item is used five seconds after an arrival at the earliest, once the server has told which pets are already out, and again after a minute when nothing came of it. Using a pet's item while the pet is out puts the pet away, so an item is used only when the bot knows its pet is not out: while a pet is out whose item it cannot tell (after a new login, a pet with things in its bag), it calls none. A pet whose item says it is dead is not called. |
| `pets.attack` | The fighting pet attacks each monster the character lands a blow on. Needs `game.media`, which says what kind a pet is. |
| `pets.fetch` | The picking pet fetches the nearest thing on the ground within 500 units of the character that is the character's to take: gold only, or everything but the skipped items, as `[loot]` says, and everything when there is no `[loot]`. Gold goes to the character, most items into the pet's own bag. An item not fetched within 15 seconds, or refused (a full bag), is left; with `[loot]` the character picks up too, and the two do not share the work. Needs `game.media`. |
| `[[plugin]]` | Once for each plugin: `wasm` is the file of a plugin compiled to WebAssembly ([PLUGINS.md](PLUGINS.md)), read from where the program is run unless the path is whole. `name` gives its behaviour another name than its own, `priority` another priority. Plugins are added after oBot's own behaviours, in the profile's order. A plugin that cannot be loaded stops the program before it logs in. Or `run` instead of `wasm`: a plugin that is a program of its own, given as the program and its arguments. `obot serve` starts it when the API is served and ends it with the bot; `name` is what it is called in the bot's lines. |

In town the character has an NPC open its store before it sells or buys,
and closes it when it is done: OpenSRO's server sells and buys only at an
open store. It asks `town.npc` first. When that one is not named, does not
show within 15 seconds, is not reached or has no store, it asks the
nearest NPCs in view, up to six in one visit. When none opens a store it
trades where it stands, which only OpenSRO 0.1.857 and older allow.

A character goes to town only by return scroll. With `game.data` it finds
its way back to `hunt.area` by itself; a way is looked for again after a
fight, when the character was put somewhere else, and when it was stopped
on one. Without `game.data` the way back is the route you give it, or with
neither a straight line, which a wall ends.

`obot nav --data Data.pk2 --map Map.pk2 --frame X/Y --from X,Z --to X,Z`
prints a found way, for a look at it or for a `[route]`.

Going somewhere, a way through teleports is planned from the game's own
teleport tables in `game.media` (`[travel]`). The hunt's way back and the
way to town are walked. A walk is asked at
the height of the surface it ends on, in whole units as the game sends
it, so that the server stands the character on a bridge or a deck and
not on the ground under it.

## The password

A profile holds no password, and a key the file should not have is refused.
The password is read from the `OBOT_PASSWORD` environment variable, or from
the first line of standard input.
