# Plugins

A plugin adds something of your own to the bot. There are two kinds:

| | In Rust | In Python |
|---|---|---|
| What it is | A file compiled to WebAssembly, run inside the bot. | A program of its own that speaks [the API](API.md). |
| What it may touch | The character, through its actions, and nothing else: it runs in a sandbox. | Whatever a program you run may touch. |
| How it acts | As one of the bot's behaviours: one action in a step, in turn with the others. | Beside the bot's behaviours, whenever it wants. |
| Runs with | `obot run`, `obot serve` | `obot serve` |

Both see the bot in the API's own messages (`obot.v1`), and both are named
in the [profile](PROFILE.md). The first part of this page is about plugins
in Rust; [plugins in Python](#plugins-in-python) are further down.

A plugin in Rust is a behaviour like oBot's own. It hears what happens, and in each
step of the bot it is asked what to do and may answer with one action: any
action the API has. What it sees and says are the API's own messages
(`obot.v1`), so a plugin and a program that speaks the API see the bot the
same way.

## Writing one

A plugin is a library crate. Its `Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
obot-plugin = { git = "https://github.com/TrueSRO/oBot" }
```

and its code:

```rust
use obot_plugin::{pb, Info, Lane, Plugin, Verdict};

#[derive(Default)]
struct Hello {
    greeted: bool,
}

impl Plugin for Hello {
    fn info(&self) -> Info {
        Info { name: "hello", lane: Lane::Instant, priority: 0 }
    }

    fn decide(&mut self, _tick: &pb::PluginTick) -> Verdict {
        if self.greeted {
            return Verdict::nothing();
        }
        self.greeted = true;
        Verdict::act(pb::act_request::Action::Say(pb::Say {
            channel: pb::ChatChannel::All.into(),
            to: None,
            text: "hello".to_owned(),
        }))
    }
}

obot_plugin::export!(Hello);
```

Build it for WebAssembly and name the file in a [profile](PROFILE.md):

```
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
```

```toml
[[plugin]]
wasm = "target/wasm32-unknown-unknown/release/hello.wasm"
```

In the bot inside TrueSRO the path starts at the game's own folder, so a
plugin in the game's `plugins` folder is `wasm = "plugins/hello.wasm"`, and
what the plugin says appears in the Bot window's log.

The same file runs on every platform oBot runs on.
[`crates/obot-plugin-example`](../crates/obot-plugin-example) is a whole
plugin with its tests: it tells whoever whispers `!where` to the character
where the character is.

`rlib` in the crate types is for tests. A plugin's logic is plain Rust:
make the type, call `on_event` and `decide`, and compare what comes back,
on the machine you write it on, without WebAssembly.

## What a plugin is shown

- **`on_event`**, whenever something happens that is told as it happened:
  a blow landed or was refused, a skill was used, an item was picked up,
  used, bought, sold or stored, a buff started or ended, a line of chat
  came, a party invitation came, a pet fetched something, the character
  was revived, and the refusals of each. These are the events of the API,
  the same messages. It is called whether or not the bot is running.
- **`decide`**, once in each step while the bot is running, with a tick:
  the time since the bot started, the status of the character, the bodies
  in view, and the bag. What only changes those (the character moved, a
  monster came into view, the bag changed) is not told as an event: the
  next tick shows it.

`decide` is not called in a step in which a behaviour earlier in the
plugin's lane acted or kept the lane.

## What a plugin may do

It answers `decide` with a `Verdict`: nothing, one action, or `hold`.

The engine sends at most one action per lane in each step. A plugin says
which lane its actions use:

| Lane | For | oBot's own behaviours, by priority |
|---|---|---|
| `Lane::Instant` | What does not interrupt the body: potions, chat, answers, orders to pets. | `protect` 100, `party` 50, `pets` 40 |
| `Lane::Body` | What the body does: walking, attacking, casting, picking up, talking to an NPC. | `revive` 90, `town` 30, `route` 25, `buffs` 20, `hunt` 10, `loot` 0 |

Within a lane the behaviour with the highest priority is asked first, and
the first that acts or holds ends the lane for that step. A plugin with
priority 15 on the body lane decides before the bot loots or hunts, and
after it has cast its buffs. The lane is not checked against the action: a
plugin that sends a walk on the instant lane walks in the same step as the
hunt attacks, and the two will fight over the body.

`Verdict::hold()` keeps the lane without acting: for a plugin that is
waiting for a walk it asked for, or for an answer, and does not want the
behaviours after it to send the character elsewhere meanwhile.

`obot_plugin::log("...")` says a line to the person running the bot. The
programs print it to their standard error as `plugin NAME: ...`.

## The sandbox

A plugin has no files, no network, no clock and no randomness: it is given
nothing but the calls below, and a plugin file that asks for anything else
is not loaded. It cannot read the profile, the password or the API's
token. What it can do is what its actions do in the game, so a plugin is
trusted with the character and with nothing else on the machine.

The limits are oBot's own choices:

| Limit | Value |
|---|---|
| The plugin's file | 16 MiB |
| Its memory | 64 MiB |
| One call | 20 000 000 units of the interpreter's fuel, about one for each instruction; the same on every machine |
| One answer | 1 MiB |
| What it says in one answer | 20 lines of 300 characters |

A plugin that runs out of fuel or memory, fails (a panic is a failure) or
answers with something that cannot be read is stopped for good: the reason
is printed, it is not asked again, and the bot goes on without it. An
action that cannot be read is said and dropped, and the plugin goes on.

A plugin that cannot be loaded stops the program before it logs in: a bot
without a part its profile names is not the bot that was asked for.

A plugin keeps what it knows in its own memory for as long as the bot
runs. Nothing is kept between runs.

## Names

A plugin's name is one to thirty-two of `a-z`, `0-9`, `-` and `_`. It is
the name its behaviour has in the status and in the events that tell what
the bot sent. No two behaviours of a bot have the same name; `name =` in
the profile gives a plugin another, and `priority =` another priority.

## The calls

For those who write a plugin in another language, or want to know what
`export!` writes. Version 1.

A plugin is a WebAssembly module (not a component) that imports nothing
and exports:

| Export | Type | What |
|---|---|---|
| `memory` | memory | The plugin's memory. |
| `obot_abi` | `() -> i32` | The version of these calls: 1. |
| `obot_buffer` | `(len: i32) -> i32` | Makes room for a message of `len` bytes and returns its address. oBot writes the message there before the next call. |
| `obot_info` | `() -> i64` | What the plugin is: a `PluginInfo`. Called once. |
| `obot_event` | `(len: i32) -> i64` | Something happened: the buffer holds an `Event`. |
| `obot_decide` | `(len: i32) -> i64` | What to do now: the buffer holds a `PluginTick`. |

The three that return `i64` return where their answer is: its address in
the high 32 bits, its length in the low 32. The answer is read before the
next call. `obot_event` and `obot_decide` answer with a `PluginReply`: the
lines the plugin says, and for `obot_decide` the action and whether the
lane is kept. A length of zero is an empty answer.

The messages are protobuf, from
[`bot.proto`](../crates/obot-api/proto/obot/v1/bot.proto) and
[`plugin.proto`](../crates/obot-api/proto/obot/v1/plugin.proto).

## Plugins in Python

A plugin in Python is a program. It connects to a served bot, reads what
it wants, and sends actions when it wants. The `obot` package in
[`python/`](../python) is the API for Python; install it from a checkout
of the repository:

```
pip install ./python
```

(The package's message classes are compiled from the API's schema while
it is installed, which is why it is installed from the checkout and why
`pip` fetches `grpcio-tools` for the build.)

```python
import obot
from obot import pb

with obot.Bot() as bot:
    for event in bot.events():
        if obot.kind(event) != "chat":
            continue
        chat = event.chat
        if chat.channel == pb.CHAT_CHANNEL_WHISPER and chat.text == "ping":
            bot.whisper(chat.sender, "pong")
```

Name the program in the profile, and `obot serve` starts it once the API
is served and ends it when the bot ends:

```toml
[[plugin]]
run = ["python3", "ping.py"]
name = "ping"
```

`obot serve` gives the program where the bot is served (`OBOT_API`) and
the API's token (`OBOT_API_TOKEN`) in its environment, where `obot.Bot()`
reads them, and takes the game password out of it. What the program
prints is printed with the bot's own lines. A program that ends by itself
is said to have ended and the bot goes on; one that cannot be started ends
the bot. `obot run` serves no API and refuses a profile with such a
plugin.

A plugin can as well be started by hand beside a served bot, with
`OBOT_API_TOKEN` set: it is a program that speaks the API like any other.

What `obot.Bot` has:

| | |
|---|---|
| `status()` | The character and the bot: a `pb.Status`. |
| `inventory()`, `entities()` | The bag, and the bodies in view. |
| `events()` | What happens, as it happens: every event of the API, also the changes of the status, the bag and the bodies. `obot.kind(event)` names one. |
| `act(name=value)` | One action, by the name it has in `pb.ActRequest`: `bot.act(use_item=pb.UseItem(slot=3))`. |
| `say(text)`, `whisper(to, text)`, `walk_to(x, z)` | Short forms of the commonest. |
| `start()`, `stop()` | Have the bot's own behaviours act, or rest. |

An action a plugin sends goes to the game as it is, beside what the bot's
behaviours send: a plugin that walks the character while the hunt is
running fights the hunt over it. Stop the bot, or leave the body to it.
A call the bot or the game refuses raises `grpc.RpcError`, whose
`details()` say why.

This kind of plugin is not sandboxed. It is a program run as you, with
the API's token: read one before you run it.

[`python/examples/whereami.py`](../python/examples/whereami.py) is the
example plugin of the Rust part again, in Python.

Any other language with gRPC can do the same from
[`bot.proto`](../crates/obot-api/proto/obot/v1/bot.proto).

## Not built yet

- Settings for a plugin in the profile.
- Anything kept between runs.
- Plugins in the desktop app: a plugin's lines are printed by the program
  that runs the bot, and are not in the API.
- A Python interpreter that comes with oBot: the plugin runs with the
  Python on the machine.
- Events picked on the bot's side: a program that watches gets every
  event and picks its own.
