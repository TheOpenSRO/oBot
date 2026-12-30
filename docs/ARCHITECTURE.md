# oBot architecture

Labels used here: **BUILT** (in this repository, tested), **DECIDED** (the
direction, not built yet), **OPEN** (not yet decided).

## The shape

```
  desktop app     in-game windows     obot CLI     plugins     remote / cloud
       \               |                 |            |             /
        +--------------+-----------------+------------+------------+
                                   API
                    commands, queries, one event stream
                                    |
                                 engine
               world model, behaviours, scripts, profiles
                                    |
                                GameLink
                 +------------------+------------------+
              embedded            bridge           clientless
         inside the client   beside a running    no client: speaks
           (GDExtension)     client, over the     the game's wire
                             client's bot bridge
```

Two rules hold the design together.

1. **One engine.** Every way of running the bot drives the same `obot-core`.
   The built-in bot is not a second, smaller bot: it is the same engine
   behind a different link and a different front end.
2. **Every front end is an API client.** The desktop app, the in-game
   windows, the CLI, plugins and remote management all use the same
   commands, queries and event stream. Nothing can be done from the desktop
   app that a plugin or a remote service cannot also do.

## The engine (BUILT: `crates/obot-core`)

- `GameLink` is the seam: `poll()` returns the next `GameEvent`, `act()`
  hands over an `Action`. The engine never sees an opcode or a Godot node.
- `World` is built only from events, so every link gives the same world for
  the same session.
- A `Behaviour` is one unit of decision making. Built-in features and
  plugins are both behaviours.
- `Bot::step(now)` reads events, updates the world, and asks the behaviours
  of each **lane** in priority order. Lanes are capacities that do not get in
  each other's way: `Body` (walk, attack, cast, pick up, talk) and `Instant`
  (potions, chat, answering an invitation). One action per lane per step, so
  a potion is never delayed by an attack.
- Time is an argument. The engine reads no clock and starts no thread, so a
  recorded session replays to the same actions. That is the main tool for
  making the bot reliable: a bug report becomes a replay and then a test.

The event and action vocabulary is small on purpose. Each addition lands
together with the link code that produces or performs it.

## The three links

| Link | For | How it reaches the game | State |
|---|---|---|---|
| Clientless | bot farms, weak machines, servers | speaks OpenSRO's wire itself (`obot-wire`) | BUILT as far as walking and seeing players: log in, character list, start, the arrival, ready-to-play, the character's id, a walk to a point, a stop, the spawn messages for players and NPCs (which need the tables of `obot-data`), OpenSRO's own monster messages (list, spawn, leg, leaving, damage, death), the plain attack and its results, a relocation (the return after a death), the items on the ground with their pick-up, the character's own stats and bag with the use of an item, its skills (which it knows, learning one, using one on a monster or on itself), and the buffs and run speeds of the bodies in view. No other action; pets and the character's own speed are not read yet |
| Bridge | the desktop app beside a visible client | a local connection to the client's bot bridge | BUILT: `[bridge]` in a profile attaches to a running client (OpenSRO v0.1.680 or later, its bot bridge turned on in its options). The client hands the link every game frame it receives, so the world is read by the same code as with no client; the link asks for actions with the requests a client sends, which the client carries out itself as if the player had clicked (it walks into reach, keeps its cooldowns and its selection) and never forwards. It is the clientless link's code with a different first step (`Session::attach`) and the few requests that differ. Hunting, picking up, skills, potions, buying, selling, repair, depositing, withdrawing, chat, parties and pets go through; a sale and a deposit are asked with the client's own item operation, which is what its shop and storage windows send |
| Embedded | the built-in bot | in the client's process, as a GDExtension | BUILT: `crates/obot-godot` is the library, and an OpenSRO client from v0.1.681 loads it when its file lies in the game's `native_bin` folder ([PROFILE.md](PROFILE.md), "Inside the game"). It is the bridge link's code over memory in place of a socket (`ClientlessLink::embedded`), behind one class the game's scripts call (`OBotEmbedded`: frames in, requests out, a step per frame, the lines for a window). The client hosts it as its bridge hosts a program, declares it to the server as the built-in kind, and shows its window. Run inside a client on Linux x86_64 only; the library is not shipped with the game yet |

Order of work: clientless first (it needs nothing from the client and is
testable against a local server from day one), then the bridge, then
embedded.

### What OpenSRO adds for the bot (DECIDED, built in OpenSRO's repository)

- **A bot bridge in the client.** Off by default. When on, the client
  hands an attached program the game frames it receives and accepts actions
  through the same code paths its own windows use. No injection and no
  packet proxy. BUILT in OpenSRO (`docs/protocol/bot_bridge.md` there): a
  listener on the loopback only, a token file only a local user can read,
  one program at a time, "Bot attached" on the screen for as long as one
  is, and the server told (the client declares the bot, as a program beside
  a client, and an operator's policy can refuse it). CHANGED from the first
  plan: the client does not publish decoded events but the frames
  themselves, and takes the game's own requests, so that one body of code
  in oBot reads the world and asks for actions with or without a client.
  The embedded link is the same host without the socket.
- **Bots say that they are bots.** A bot's session declares itself to the
  server, and the server's operator sets the policy: allowed, built-in only,
  or refused, with a limit on the bots playing from one address. Honest
  declaration plus an operator switch replaces the detect-and-evade cycle.
  BUILT: OpenSRO's server has it (`docs/protocol/bot_hello.md` there; the
  server's `-bot-policy` and `-max-bots-per-ip`), and the clientless link
  declares itself before every login, as a bot with no client. It cannot be
  turned off. The declaration is what the program says: it is not a
  detector, and it is not meant as one. The link also sends the device id
  OpenSRO's client sends, when the profile names a file to keep its token
  in, so an operator's limits and bans by device hold for a bot too.
- **Shared data readers.** oBot reads the player's own archives for item,
  skill and monster tables and for the navmesh. OpenSRO's Rust readers
  (`native/src/core`) already do this, and oBot uses them rather than a
  second copy. BUILT: `obot-data` depends on OpenSRO's `opensro_native`
  crate straight from OpenSRO's repository, pinned to a commit, with the
  Godot binding turned off, and reads the object table through its archive
  reader and its text-table decoder. OPEN: that crate is the client's whole
  native library; a small crate of only the readers, in OpenSRO's repository
  or published, would make the dependency lighter and is OpenSRO's change
  to make.

## The API (gRPC; BUILT in part)

BUILT: the schema `obot.v1`, a server for one bot with its status, start and
stop, the bag, the bodies in view, actions and a numbered stream of events,
a token on every call, and a client ([API.md](API.md)). The bot keeps its
own thread and the engine stays free of I/O: a hub between the two holds
what the bot last knew and carries requests to it. TLS is BUILT: `obot serve`
with `--tls-cert` and `--tls-key` serves any address encrypted, and a client
with `--tls-ca` trusts the certificate. The rest of this section is DECIDED
and not built: the local socket, gRPC-Web, the check for breaking changes,
and settings over the API.

- One schema, written as Protocol Buffers and served over gRPC, as OpenSRO's
  own protocol decision already plans for its bot API. Versioned by package
  (`obot.v1`); CI rejects breaking changes.
- Local use: a local socket, or loopback with a token. Remote use: TLS.
- gRPC-Web on the same port for browser front ends.
- Multi-bot management and remote access are API clients like any other.
  The engine has no special case for them.

## The desktop app (BUILT in part: egui / eframe; native integration DECIDED)

BUILT, in `obot-gui` ([GUI.md](GUI.md)): the window, with the character,
a map of the bodies in view, a list of them, the bag and a log, and the
actions the API offers. The local editor validates profiles with `obot-app`
and saves edits to disk. It can read names from a local game archive on a
background thread. Neither paths nor profile contents cross the API.
The system integration below remains planned.

Rust, one static binary, no web view, builds on all six targets. It fits a
dense tool: tables, tabs, a map canvas with pan and zoom.

egui draws its own widgets, so they do not look like the system's. A truly
native interface would mean three of them (WinUI, AppKit, GTK or Qt), which
is three codebases. Instead the one app uses what each system offers around
the widgets:

- the system's file dialogs, menu bar (the global one on macOS), tray icon
  and notifications;
- the system's light or dark theme and accent colour;
- the system's accessibility interface (AccessKit), so screen readers work.

Because the app is only an API client, a fully native front end for one
system can be added later without touching the engine. OPEN: whether that is
ever worth doing.

The in-game windows are not this app. They are Godot windows in the OpenSRO
client's own style, talking to the embedded engine through the same API.

## Plugins (BUILT)

- **Python:** BUILT ([PLUGINS.md](PLUGINS.md)), in `python/`: a separate
  process speaking the API, started and ended by `obot serve`. The bot's
  binaries never link libpython, a plugin crash cannot take the bot down,
  and plugins can use any package. Per-event latency is the cost. DECIDED
  and not built: an optional bundled interpreter, and the host filtering
  events so that a plugin gets only what it subscribed to.
- **Rust:** BUILT ([PLUGINS.md](PLUGINS.md)). In-process, compiled to
  WebAssembly: sandboxed, and one plugin file runs on every platform. A
  plugin is a behaviour; what it is shown and what it answers are the
  API's own messages. A Rust program may also be a plain API client, like
  any other language.

  What was decided here first was a WebAssembly component run by wasmtime
  behind a WIT interface. What is built is a plain module run by wasmi, an
  interpreter, with protobuf messages across five calls. The reasons: a
  WIT interface would have described a second time everything the API's
  schema describes, and the two would have had to be kept alike; an
  interpreter written in Rust alone is the same on every target and small
  enough to go into the game with the embedded bot, where wasmtime brings
  a code generator; and an interpreter counts what a plugin runs, so the
  limit on one call is the same on every machine. The cost is speed, which
  a behaviour asked a few times a second does not need. The engine sees
  only a `Behaviour`, so the runner can be changed without touching it.
- OPEN: whether to offer a compatibility layer that lets plugins written for
  other bots' Python interfaces run with small changes.

## Navigation (BUILT within a zone; the rest DECIDED)

Path finding is built on the game's own navmesh, read from the player's
archives: region meshes, object meshes, and the edges between them, the same
data OpenSRO's client walks on.

BUILT, in `obot-nav`, which does no I/O:

- The region file and the object mesh file are read whole, by the layouts
  in OpenSRO's server code (`server/internal/navmesh`).
- `walk` is that code's rule for a character's walk, followed step for
  step with its own distances: the ground's edges that stop a walker, an
  object's outline that stops it or lets it on, the cells it walks on, the
  heights, and the crossing from one region to the next. It was checked
  against the server's own walk on real map files: the same end, to a
  hundredth of a unit, for 230 of 230 walks.
- `find_path` is oBot's own: a search over the middles of the 20-unit
  tiles, a place being a tile and a height, each step judged by `walk`;
  then the points a straight walk can skip are dropped, and the whole way
  is walked once more before it is given. For trips longer than a region
  a bounded search tries a 40-unit grid first, weighting distance to the
  goal three times as much as distance walked. It uses the same walk and
  final checks. A miss falls through to the ground-cell corridor and
  full tile search.

The engine has no map. It is handed a `WayFinder`, as it is handed a link;
`obot-app` makes one over the player's files. The hunt uses it to come
home and the town run to reach its NPC. `obot-app`'s finder looks on a
thread of its own: a search reads the map's files the first time it
crosses a region, which takes up to seconds, and a step of the bot (in the
game, a frame) is not held up for it. Asked, it answers that it is looking;
the behaviour stands, asks again at its next decision, and after five
seconds walks straight until the way comes.

Teleports (`obot-core/src/gates.rs`): the game's teleport tables, read by
`obot-data` and placed in the minimap's coordinates by `obot-app`, are a
graph on top. `Travel` plans over it by an estimate of seconds, walks to
the first gate of the quickest plan, asks it, and plans again from where it
arrives; a link refused or not taken within 30 s is left out of that
order. Each successful crossing rules out returning to either end for the
rest of the order. An onward connection at the arrival point is allowed.
If walking fails, the next jump must land closer to the goal.
Dungeon frames use the server's `dungeon/<id>` label. The link mirrors Z once
between the world and the region and sends the wide destination form.
The map worker reads the enabled DOF from the data archive, places each
room's collision mesh and joins marked edges of listed neighbours within
five units in 3D, following OpenSRO's NavGraph. The search walks a corridor
of triangles and skips turns when a line crosses the intervening edges in
order. Free same-region walk-ins come from the event, object and teleport
tables. The route stops at the first trigger and continues after arrival.
A map order and a scoped training circle both carry the region id. A
different region ends that trip and suspends that circle.

The community's Silkroad-NavLink waypoint file is AGPL. It is not vendored,
embedded or ported here. If it is used at all it would be as optional data
the user downloads, behind oBot's own loader. OPEN.

## Platforms

Windows, macOS and Linux, each on x86-64 and arm64. CI builds and tests all
six on native runners. Anything that makes a target hard (a C dependency, a
system web view, an interpreter that must be linked) is weighed against
that.

## Planned crates

| Crate | What | State |
|---|---|---|
| `obot-core` | engine | BUILT |
| `obot-wire` | frame codec | BUILT |
| `obot-cli` | `obot` | BUILT (`login`, `run`, `serve`, `ctl`, `nav`, `data`, `version`) |
| `obot-app` | what the programs share: profiles, game tables, setting a bot up | BUILT |
| `obot-link-clientless` | login, lobby, world over the wire | BUILT as far as walking, seeing players, NPCs, monsters and ground items, fighting a monster with and without skills, picking items up and using an item |
| `obot-api` | schema, server, client | BUILT: see The API |
| `obot-data` | item, skill, monster tables from the player's archives | BUILT: the object, item and skill tables. The rest DECIDED |
| `obot-nav` | navmesh path finding | BUILT within one zone's regions: see Navigation |
| `obot-gui` | desktop app | BUILT in part: see The desktop app |
| `obot-plugin-host` | runs WebAssembly plugins as behaviours | BUILT: see Plugins |
| `obot-godot` | the library an OpenSRO client loads: the built-in bot | BUILT: see the Embedded link |
| `obot-plugin` | what a plugin in Rust is written against | BUILT |
| `obot-plugin-example` | an example plugin | BUILT |
