# The API

`obot serve --profile FILE` runs a bot and serves it over gRPC. The schema is
[`crates/obot-api/proto/obot/v1/bot.proto`](../crates/obot-api/proto/obot/v1/bot.proto),
package `obot.v1`; it is the reference, and what follows is the outline.

One served bot is one character in one world.

## Calls

| Call | What |
|---|---|
| `GetStatus` | What the bot and its character are now: running or stopped, zone, position, health, mana, gold, level, speed, skills, buffs, behaviours, the party it is in, the invitation that waits for an answer, and the pets and transports that are out. |
| `Start`, `Stop` | Lets the bot act by itself, or stops it. A stopped bot still follows the game. Both answer with the status after. |
| `GetInventory` | The character's bag. |
| `ListEntities` | The bodies in view: players, monsters, NPCs, items on the ground. |
| `Act` | One action with the character: walk, stop walking, attack, pick up, use an item, use a skill on a body or on the character, learn a skill, have an NPC open its store or storage and close it, buy, sell, repair, put into and take out of the storage, revive, say a line in the chat, form a party, invite into it, answer an invitation, leave, put a member out, have a pet attack a monster, fetch an item or follow, put a pet away. It works whether or not the bot acts by itself. |
| `WatchEvents` | A stream of everything that happens from the call on. Events are numbered; a gap means the watcher was too slow and lost some. |
| `Travel` | Sends the character somewhere, across the whole map: to a place by the game's X and Y, or to where a kind of monster lives; or stops it going. While it goes the bot does nothing else by itself. The status's `travel` tells how it goes. |

Buying, selling and the storage need an NPC near by that has its store or
storage open: `open_npc` with the NPC's id and what to open (`obot ctl open
ID`, or `open ID storage`), then the trade, then `close_npc` (`obot ctl
close`). OpenSRO's server refuses the trade otherwise. One NPC is open at a
time. The answers come as the events `npc_opened`, `npc_refused` and
`npc_closed`.

`Act` answers once the request was sent to the game, not once the game
answered: what came of it arrives as events.

## Chat and parties

A line is said on a channel: all (everybody near), whisper (one player, by
name), party, guild, union or academy. A global line is the use of an item
and a notice is the server's; neither can be said with `Say`. What the
server made of a line comes as `ChatSent` or `ChatRefused`, and lines that
arrive as `Chat`. The server does not send a line of the nearby chat back to
the one who said it; it does send back a line of the party's chat.

A party's members, their levels and their health and mana in tenths are in
the status, which is told again when they change. An invitation arrives as
`PartyInvited` and stays in the status until it is answered or runs out;
a refusal by the server, to either side, arrives as `PartyRefused`. Players
are named by the id their body in view has.

## Alerts

What a person away from the game would want to hear of at once comes as an
`Alert` event too: its `kind` (`died`, `whisper`, `game_master`, `unique`
or `disconnected`) and its `text`. A whisper and a game master's line also
arrive as `Chat`, and a death in the status; the alert is the same thing,
said once and in words. The profile's `alerts.off` leaves kinds out.

## Going somewhere

`Travel` takes a place by the X and Y the game's minimap shows, so the same
order means the same place from anywhere. The way is found over the map of
your own game files when the bot has them, around what stands between;
without them the character walks straight.

Sent to a monster, the bot looks its name up in your game files: a part of
its code name, in any case, a space read as an underscore (`wolf`,
`ch wolf`). The character goes to the nearest place the game puts that kind
at, then the next nearest, until one is in view, and then to it. `travel`
in the status then reads `there`, `as near as the ground lets` (the place
itself cannot be stood on, in a rock, a tree or a wall, and the character
stopped as near it as a way goes, within 80 units), `no way leads there`,
`stopped on every way there`, `none of that kind at any of its places` or
`stopped`. The order ends when the character dies.

With `[hunt]` enabled, reaching a Go-to place moves the hunting circle to
the requested X and Y for this session, even if the character can only get
near it. The radius comes from `hunt.area`, converted to minimap units, or
defaults to 30. A monster-name order leaves the circle alone.

To choose a different radius, send `hunt_radius` in minimap units
(`obot ctl goto 6811 1197 hunt 40`). To use a named circle, send `area`
(`obot ctl goto area Mangyangs`). After a death or return scroll the hunt
uses the current circle. The profile on disk stays unchanged.

Without a hunt, the character stays at the destination. If no way leads
there, it stays where it ran out of options. Stop the travel order to let
other movement resume, or give a new order.

## Pets

The pets and transports that are out are in the status, each with its kind
(known only when the bot has the game files), its health as last told, and
the bag slot of its item when that is known. A pet is called out by using
its item (`UseItem`); using the item again puts the pet away, as `PetRecall`
does. `PetPicked` tells of a fetch that went to the character, and
`PetRefused` of an order the server refused; an item that went into the
pet's own bag is told only by leaving the ground.

## From Python

The `obot` package in [`python/`](../python) is this API for Python:
[PLUGINS.md](PLUGINS.md#plugins-in-python).

## The token

Every call carries `authorization: Bearer TOKEN`. `obot serve` reads the token
from the `OBOT_API_TOKEN` environment variable and refuses to run without one
of at least 16 characters. It is never printed.

## Where it is served

By default on `127.0.0.1:15780`. Without TLS only a loopback address is
taken: the API is not encrypted, so the token must not cross a network.

To reach a bot on another machine, serve it over TLS: give `obot serve` the
certificate chain and its private key in PEM, and any address is taken:

```sh
obot serve --profile my.toml --listen 0.0.0.0:15780 --tls-cert server.crt --tls-key server.key
```

A client trusts the certificate through its authority: `obot ctl --tls-ca
ca.pem --api machine:15780 status`. `--tls-domain NAME` checks the
certificate for that name when it is not the address's host (a certificate
issued for `bot.example.com` reached as `10.0.0.5`). The desktop app and
the gRPC-Web browser front end do not use TLS yet (the app connects on the
loopback only).

## From the command line

`obot ctl` is a client: `obot ctl status`, `obot ctl watch`, `obot ctl walk
X,Z`, `obot ctl goto 6437 1029`, `obot ctl goto monster wolf` and so on;
`obot help` lists the commands. It reads the same `OBOT_API_TOKEN`.

## Not built yet

- gRPC-Web for browser front ends.
- Changing the bot's settings over the API: they come from the profile.
- A check in CI that the schema changes only in compatible ways.
