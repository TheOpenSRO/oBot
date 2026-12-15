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

## The password

A profile holds no password, and a key the file should not have is refused.
The password is read from the `OBOT_PASSWORD` environment variable, or from
the first line of standard input.
