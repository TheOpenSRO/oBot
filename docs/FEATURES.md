# Feature checklist

The target is everything a player expects from the established bots for this
kind of game, with phBot as the reference for breadth. The list was compiled
from phBot's public user guide (guide.phbot.org) and public plugin
documentation (plugins.phbot.org), and from the community plugins players
install alongside it. It describes what those features do, not how any other
program implements them (AGENTS.md, "No code from other bots").

Every row is **not built** unless it says otherwise. A row is ticked only
when it works against a running OpenSRO server through at least one link.

Some rows exist only because other games' servers fight bots (captcha
solving, anti-AFK answers, hiding from GMs, proxies per bot). They are left
out: OpenSRO supports the bot directly.

## Session

- [ ] Log in, pick or create a character, enter the world (clientless: logging in, listing, picking and entering work against a running server; creating a character is encoded but not offered by any command)
- [ ] Relog after a disconnect; start the bot on login; return to town on login (**Built:** `[session] relog` logs in again after the connection ends or a login that fails, in `obot run` and `obot serve`, waiting `relog_delay_seconds`; a served bot comes back in the state it had, and the API stays up across the login. Built: `obot run` starts the bot on login. Not built: return to town on login)
- [x] Clientless play (hunting, the town loop, parties, pets and chat run against a running server with no client)
- [x] The bot says to the server that it is a bot, and plays by the operator's policy (clientless: declared before every registration and login; refused, accepted and unanswered all run against a running server)
- [x] The device id OpenSRO's client sends, from a token file the profile names (`server.device`)
- [x] Play through a running client, by its bot bridge (`[bridge]`: hunting with the plain attack and picking up ran through a real client against a running server; skills, potions, the town's steps (selling and depositing with the client's own item operation), chat, parties and pets are spoken and tested against a made-up client only)
- [x] Run inside the game, as its built-in bot (`crates/obot-godot`, OpenSRO v0.1.681: started and stopped from the game's Bot window, it hunted with the plain attack and picked up inside a client on Linux x86_64; other systems, an exported game and shipping the library with the game are not done; no settings in the game, the profile is a file)
- [ ] Switch a running session between clientless and client without losing the character's place
- [ ] Command-line start with account, character, profile and mode
- [ ] Profiles: create, rename, delete, switch; one per character by default
- [ ] Auto configure: sensible defaults from the character's build and weapon
- [ ] Several bots in one program, with a login queue

## Protection

- [ ] HP, MP and vigor potions at thresholds; universal and abnormal-state pills
- [ ] Pet recovery, revive, feed and cure items
- [ ] Return to town when: potions, pills, arrows or bolts, or speed scrolls run low; inventory or pick pet full; weapon, shield or armour durability low; dead; not resurrected within a time; nothing attacked for a time; party below a size; a unique appears; the job transport dies; on a schedule (**Built:** any item kept in stock running low, which takes in potions, pills, arrows, bolts and scrolls (`town.stock`); the bag holding a number of stacks (`town.max_stacks`); a worn item under a share of its durability (`town.worn_below`, from the game's worn list and its wear notices); dead, by being revived at the return point (`[revive]`), after which the hunt goes back to its area across the map. Not built: the pick pet's bag full (the visit does not empty it yet), the other conditions)
- [ ] Stop or disconnect when: N deaths; attacked by a player; murder status; on a schedule
- [ ] Resurrection: accept (from anyone or party only), use a scroll, return immediately if dead outside the training area
- [ ] Berserk: on chosen monster types, when N monsters attack, during scripts
- [ ] Use chosen scrolls while idle, botting or tracing
- [ ] Stat points: automatic allocation per level
- [ ] Switch to a spare weapon when the main one breaks

## Training

- [x] Named training areas with a centre, radius, separate pickup radius and optional attack polygon. On a running server the same character selected a different target after switching from a polygon to a circle.
- [x] Switch training area by character level (`levels` of `hunt.areas`: at the start and when the level moves into another area's range, the character goes there across the map; far from its area, as after a death, the hunt sends it back by the travel's ways and teleports)
- [ ] Choose a level-appropriate monster area automatically
- [ ] Walk script from town to the area; record a script by walking it
- [ ] Path finding on the navmesh: around obstacles, to items behind obstacles, between towns through teleports. **Built:** around obstacles and over walkable objects within a zone, for the way home, the way to an NPC and the way to the monster chosen; across the whole map, by a corridor over the ground's own cells walked by the server's rule. On 200 places picked at random over a 35,000 by 18,000 stretch of the map that a walk from Jangan reaches, it found a way to 197, in 1.7 s on average. A way is looked for out of the start on another side when the first ways out are not walkable (a soak of 70 random trips around Jangan had a character get no way anywhere, four orders running, from a place a way had led it to), and a place that cannot be stood on is gone to as near as the ground lets, within 80 units. A walk is asked at the height of the surface it ends on, in whole units as the game's request carries it: asked at the height the character stood at, a walk onto an object's deck left the server holding the character on the ground under it, from where no walk led out (the soak's one character that got no way anywhere). Going somewhere, a gate, a ferry or an airship is taken when it is quicker, from the game's own teleport tables: against a running OpenSRO server, sent from Jangan to Donwhang, a character walked to Jangan's gate, was taken through, and was there in 36 s. A teleport is weighed against the way found on foot, and taken when no way on foot leads there or the way walked gets no shorter in two minutes: sent from Jangan to outside Donwhang at level 40 with 2,000 gold, a character walked to the ferry, crossed, and was there in 816 s. A far way is looked for over each whole opening of the corridor, its searches sharing the walks they make: on 80 ways of 150 to 4,000 units around Jangan, the same 63 found as before, in 23 s in all rather than 141 s. While its blows land, the character looks for the way to the monster it hunts next. Not built: to items; teleports on the hunt's way back and the way to town
- [ ] Stuck handling: step back, then return. **Built:** a monster no way leads to, a walk to it that sticks, or one that takes no blow for 20 s while it does not strike back (6 s inside the game's client, when the character only stands before it), is left alone for 60 s. A unique the character's build may not fight is left alone. Not built: stepping back
- [ ] Go to a place or to a monster on command. **Built:** `Travel` over the API and `obot ctl goto`: to the game's X and Y, or to where a kind of monster lives, by the name the game shows or its code name, from the places your game files put it at (`npcpos.txt`), the nearest first, until one is in view; the way is found across the whole map. Against a running OpenSRO server, sent from Jangan to the Mangyangs, a character walked 3,700 units in 75 s and stopped with two in view, then walked back to the town's fountain. In the game's Macro window (OpenSRO's round 928): X and Y, or a monster's name; from round 935 also X and Y with a radius to hunt there, or a hunting area's name
- [ ] Ride to the area; remount where riding is allowed
- [ ] Equip better items as they drop
- [ ] Reverse return after death or after a town visit (**Built:** with the hunting area given as the minimap shows it, or set by going there to hunt, a character more than 4,000 units from it is sent back across the whole map and through teleports. Not built: the original's recorded way back)
- [ ] Monster summon scrolls; wait for strong summons to die

## Attack and skills

- [x] Skill list per monster type, in order, and imbue (**Built** ordered attack lists by monster rank, with a shared cooldown and a general fallback. **Imbue:** cast in a fight before the blow and again when it has ended, one at a time, whichever list names it.)
- [x] Monster preferences by type and name, skip lists and weaker attackers first. A clientless session on a test server preferred a giant or a named party monster, switched when a normal monster struck and then returned to its first target. Separate runs checked the default behavior and skip priority.
- [x] Kill-steal switch: `hunt.leave_taken`, on by default, leaves a monster another player is fighting (it struck them, or they used a skill on it); live with two characters on a lane server
- [x] Protect the whole party while hunting or wait for attacks on one named member. Tested with two characters on an isolated server through the clientless link.
- [ ] Buffs: keep up, recast while attacking, emergency buffs at low HP or MP or many attackers, cure bad status (**Built:** own buffs kept up, cast again while fighting when one ends; emergency buffs from `[buffs] emergency` when health is under a percentage, mana is under a percentage, or a number of monsters have struck the character of late; bad statuses cured by the `[potions]` pills. Not built: party buffs, buffs cast on other players)
- [ ] Party buffs per player, within a radius
- [ ] Resurrect party members; heal a member, the group, or self at thresholds
- [ ] Lure: walk out and back, cast a lure skill, stop conditions by party state and monster count
- [ ] Movement skills while travelling
- [ ] Weapon detection and switching per skill
- [ ] Attack log: who attacked or killed the character

## Pets

- [ ] Attack pet: summon, revive, protect, passive mode (calling it out and setting it on what the character hits work against a running server; revive, protect and passive mode are not built)
- [ ] Pick pet: pick by the filter; character picks when the pet is full or away (fetching by the loot filter works against a running server; the character taking over when the pet is full or away is not built)
- [ ] Summon rules by place (town only, training area only)

## Items

- [ ] Pick filter over the whole item table: pick, sell, store, store in guild storage, drop, per item and per category (**Built:** leave by kind, by degree, by rarity, by item id or by item name and code name; `town.sell` takes item ids or names. Not built: store, guild storage, drop and pickup-before-fighting)
- [ ] Filter by rarity, plus value and blue attributes (**Built:** equipment rarity, `loot.rarity_at_least`. Not built: value and blue attributes)
- [ ] Pick own, party or anyone's drops; pick before fighting
- [ ] Store gold above an amount; take gold when short
- [ ] Sort the inventory; merge and split stacks
- [ ] Inventory, storage, guild storage and pet inventory views

## Town

- [ ] Town loop: repair, sell, store, buy, in each town
- [ ] Buy list with quantities, from any NPC that sells the item
- [ ] Sell surplus potions and ammunition; drop items marked to drop
- [ ] Guild storage with retries and a skip rule
- [ ] Dismantle chosen items before selling
- [ ] Custom town scripts

## Party, guild, academy

- [ ] Party: accept and invite by list or all; party type; leave rules; accept only at the training area (accepting from nobody, a list or everybody, inviting a list, and the party type work against a running server; leave rules and accepting only at the training area are not built)
- [ ] Party matching: form an entry, re-form on a timer, join by number, name or title
- [ ] Paid party seats: time bought by exchange, kick on non-payment, blacklist
- [ ] Union party lists
- [ ] Guild: accept invites, invite above a level, member and notice views
- [ ] Academy: accept and invite rules, matching, graduate at a level

## Players

- [ ] Nearby players with their gear
- [ ] Trace a player: follow, attack and pick while following, buffs while following
- [ ] Exchange window: requests, items and gold, confirm and approve

## Quests

- [ ] Quest list; turn in automatically; abandon
- [ ] Take chosen quests; turn in on the way or by returning
- [ ] Walk to quest NPCs by path finding
- [ ] Repeatable and daily quests by script

## Economy

- [ ] Alchemy: plus queue with stop value, attempt limit, delays, and each lucky or protective item from a chosen plus upward
- [ ] Attribute stones and blue stones with stop values
- [ ] Dismantle, disjoint, and crafting queues
- [ ] Stall: saved prices, open on login or before the town loop, fill from a filter, sold log
- [ ] Job trade loops: start and end town, goods amount, repeat count, fight off thieves, transport rules

## Mastery

- [ ] Raise masteries and skills automatically, keeping a level gap

## Map and statistics

- [ ] World and cave map with the character, monsters, players, drops and the training area (the desktop app draws the character and the bodies in view as points, with click-to-walk against a running server. It previews training and pickup circles from an open profile. Map pictures and cave maps remain open)
- [ ] Map actions. Set a training circle or draw a polygon for a named area. Opening storage or a teleporter from the map remains open.
- [ ] Statistics: experience, skill points and gold per hour, kills, drops by item (**Built:** in the game's Macro window, the time run, kills, experience and gold with their rates an hour, what was picked up and used, deaths, the levels gained and the most worn item's durability. Not built: skill points, which the game tells only with the skill list; drops by item)

## Dungeons and events

- [x] Plan walks on the current dungeon map, including linked rooms and free walk-in portals. Save a region-specific training circle.

- [ ] Forgotten World and the other instanced dungeons
- [ ] Battle Arena registration
- [ ] The repeatable event quests OpenSRO runs

## Notifications and control

- [ ] Alerts: unique in range, rare drop, attacked, died, private message, returning to town, transport died; sound, desktop toast, and the API's event stream (**Built:** died, a whisper, a game master speaking, a unique in view, the game lost; each one the profile does not turn off (`alerts.off`) is printed by `obot run`, sent as an `Alert` event over the API, and shown in the game as the warning banner and in the Macro window's log. Not built: rare drop, attacked, returning to town, transport died, sound, desktop toast)
- [ ] Conditions: if-then rules that run whether the bot is started or stopped
- [ ] Key bindings: start, stop, trace, get position, call a plugin
- [ ] Chat: every channel, private messages, notes, block list; chat commands from party members (saying and hearing every channel and private messages work against a running server, from the command line, the desktop app and plugins; notes, a block list and chat commands are not built)
- [ ] Remote control and monitoring through the API

## Scripts

One command per line, comma-separated. The reference set to match:

`walk`, `teleport`, `wait`, `cast`, `use`, `recall`, `mount`, `dismount`,
`terminate`, the NPC visits (blacksmith, herbalist, stable, storage, guild
storage, grocery, protector), storage take-only and store-only, consignment,
`stall`, run another script, `quest`, the job trade commands, `stop`,
`disconnect`, `profile`, and any command a plugin registers.

**Built:** a script from `[script] lines` or `file`, one command a line: `walk X Y`, `wait SECONDS`, `cast SKILL`, `use ITEM`, `say TEXT` and `stop`; skills and items by id or by name. While it runs it holds the body lane. Not built: the rest of the list, and other bots' script files (OPEN).

## Plugins

What a plugin must be able to do, as a floor:

- [ ] Events: connected, disconnected, joined the game, teleported, a tick, unloading, chat, and the game events above (chat and the game events reach plugins of both kinds against a running server, and a plugin compiled to WebAssembly is asked in every step; connecting, disconnecting and teleporting show in the status and are not events of their own)
- [ ] Read: character, position, inventory and storages, skills and masteries, quests, party, guild, academy, pets, monsters, drops, NPCs and their goods, and the static item, monster and skill tables
- [ ] Control: start and stop the bot, trace, trade and alchemy; profiles; the training area; movement and path generation; run a script
- [ ] Register script commands, key bindings and settings pages
- [ ] Chat on every channel; notifications and log lines (plugins say and hear every channel, and their log lines are printed by the program that runs the bot; notifications are not built)

Beyond the floor, and the main thing the older plugin interfaces lack:

- [ ] **Actions as calls, not packets:** select a target, cast a skill, use or move an item, talk to an NPC, buy, sell, teleport. A plugin never writes an opcode. (every action a plugin has is a call: walk, attack, cast or use a skill, use an item, pick up, buy, sell, repair, store, chat, the party's and the pets' orders, against a running server; selecting a target, moving an item and teleporting are not built)
- [ ] Completion results for actions that take time
- [ ] Other players visible to plugins, as the game shows them to the client (with the player's game files a plugin sees the players in view with their names, places and movement; their gear and guild are not read)
