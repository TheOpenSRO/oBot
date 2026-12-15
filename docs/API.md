# The API

`obot serve --profile FILE` runs a bot and serves it over gRPC. The schema is
[`crates/obot-api/proto/obot/v1/bot.proto`](../crates/obot-api/proto/obot/v1/bot.proto),
package `obot.v1`; it is the reference, and what follows is the outline.

One served bot is one character in one world.

## Calls

| Call | What |
|---|---|
| `GetStatus` | What the bot and its character are now: running or stopped, zone, position, health, mana, gold, level, speed, skills, buffs, behaviours. |
| `Start`, `Stop` | Lets the bot act by itself, or stops it. A stopped bot still follows the game. Both answer with the status after. |
| `GetInventory` | The character's bag. |
| `ListEntities` | The bodies in view: players, monsters, NPCs, items on the ground. |
| `Act` | One action with the character: walk, stop walking, attack, pick up, use an item, use a skill on a body or on the character, learn a skill, buy, sell, repair, put into and take out of the storage, revive. It works whether or not the bot acts by itself. |
| `WatchEvents` | A stream of everything that happens from the call on. Events are numbered; a gap means the watcher was too slow and lost some. |

`Act` answers once the request was sent to the game, not once the game
answered: what came of it arrives as events.

## The token

Every call carries `authorization: Bearer TOKEN`. `obot serve` reads the token
from the `OBOT_API_TOKEN` environment variable and refuses to run without one
of at least 16 characters. It is never printed.

## Where it is served

By default on `127.0.0.1:15780`. Only a loopback address is taken: the API is
not encrypted yet, so the token must not cross a network. To reach a bot on
another machine today, carry the port over a channel that is encrypted, such
as an SSH tunnel.

## From the command line

`obot ctl` is a client: `obot ctl status`, `obot ctl watch`, `obot ctl walk
X,Z` and so on; `obot help` lists the commands. It reads the same
`OBOT_API_TOKEN`.

## Not built yet

- TLS, and with it serving beyond the loopback address.
- gRPC-Web for browser front ends.
- Changing the bot's settings over the API: they come from the profile.
- A check in CI that the schema changes only in compatible ways.
