# The profile file

A profile says where a bot plays, as whom, and what it does. `obot run
--profile FILE` runs one. It is a TOML file.

```toml
[server]
addr = "127.0.0.1:15779"   # the default
user = "account"
character = "Name"

[game]
media = "/path/to/Media.pk2"

[hunt]
monsters = "any"           # the default; or one monster's name
area = { x = -200.0, z = -880.0, radius = 250.0 }
skills = [{ id = 3 }, { id = 41, reuse_seconds = 4.0 }]

[buffs]
skills = [113]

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
```

Only `[server]` is needed; a section that is left out turns that part off.

| Key | What |
|---|---|
| `server.addr` | The server. |
| `server.user`, `server.character` | The account and the character to enter the world as. |
| `game.media` | The `Media.pk2` of your own game files. With it oBot reads a skill's reuse time and mana cost, and which items are potions. oBot ships no game data. |
| `hunt.monsters` | One monster's name, or `any`. |
| `hunt.area` | Fight only inside this circle, and walk back to its centre when it is empty. |
| `hunt.skills` | Skills to use on the monster, the preferred first, by their id in the game's skill table. `reuse_seconds` goes before the reuse time in the game files. |
| `buffs.skills` | Skills whose buff is kept on the character. |
| `loot.gold_only` | Pick up gold and leave every item. |
| `loot.skip` | Item ids to leave lying. |
| `potions.health_below`, `potions.mana_below` | Drink a potion under this percentage. Needs `game.media`. |

| `town.stock` | Items to keep: with fewer than `at_least` the character uses a return scroll, and in town buys up to `up_to`. Put the return scroll itself in the stock, or the character has none for the next visit. Needs `game.media`, which says which items are return scrolls. |
| `town.sell` | Item ids to sell at each visit. |
| `town.repair` | Have everything worn and carried repaired at each visit. |
| `town.max_stacks` | Also go to town when the bag holds this many stacks. |
| `town.npc` | Walk to the NPC of this name before trading. When it is not in view within 15 seconds of the arrival, the character trades where it stands. |
| `revive` | A dead character asks to be revived, at its return point, or with `at_present_point = true` where it lies. |

| `route.points` | The way back, as points of x and z. After the character was put somewhere (at its arrival, after a return scroll, after a death) it joins the route at the nearest point, if one is within 150 units, and walks it to the end without stopping to fight. It gives up when it comes no nearer to a point for 30 seconds. |

A character goes to town only by return scroll. The way back is the route
you give it; without one, a hunt with `hunt.area` walks back to the area in
a straight line. Finding a way by itself around what stands between is not
built yet.

## The password

A profile holds no password, and a key the file should not have is refused.
The password is read from the `OBOT_PASSWORD` environment variable, or from
the first line of standard input.
