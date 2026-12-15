"""oBot's API for Python.

A plugin in Python is a program of its own that speaks the API of a served
bot (`obot serve`). It sees what every program that speaks the API sees:
the status, the bag, the bodies in view and the events; and it can do what
they can: start and stop the bot, and send any action.

    import obot
    from obot import pb

    with obot.Bot() as bot:
        print(bot.status().zone)
        for event in bot.events():
            if obot.kind(event) == "chat" and event.chat.text == "ping":
                bot.say("pong")

`obot.Bot()` reads where the bot is served and its token from the
environment, which is where `obot serve` puts them for the plugins a
profile names. The messages are the schema's own, as `obot.pb`.
"""

import os

import grpc

from obot.v1 import bot_pb2 as pb
from obot.v1 import bot_pb2_grpc as _rpc

__all__ = ["ADDRESS_VAR", "Bot", "DEFAULT_ADDRESS", "TOKEN_VAR", "kind", "pb"]

#: Where a bot is served when nothing else is said.
DEFAULT_ADDRESS = "127.0.0.1:15780"

#: The environment variable that says where the bot is served.
ADDRESS_VAR = "OBOT_API"

#: The environment variable the API's token is read from.
TOKEN_VAR = "OBOT_API_TOKEN"

#: How long a call other than the stream of events may take, in seconds.
#: The bot answers within one of its steps.
CALL_TIMEOUT = 10.0


def kind(event):
    """What an event is: the name of the field of `pb.Event` that is set,
    such as "chat" or "attack_landed", or None for an event this build does
    not know."""
    return event.WhichOneof("event")


class Bot:
    """A served bot.

    `address` is where it is served, HOST:PORT; without it the environment
    variable OBOT_API is read, and without that the bot is looked for at
    DEFAULT_ADDRESS. `token` is the API's token; without it the environment
    variable OBOT_API_TOKEN is read. The token is sent with every call and
    is never printed.

    The API is not encrypted yet, and a bot is served on the loopback
    address only: the plugin runs on the machine the bot runs on.

    A call that the bot or the game refuses raises `grpc.RpcError`; its
    `details()` say why.
    """

    def __init__(self, address=None, token=None):
        address = address or os.environ.get(ADDRESS_VAR) or DEFAULT_ADDRESS
        token = (token or os.environ.get(TOKEN_VAR) or "").strip()
        if not token:
            raise ValueError(
                f"the API's token is needed: pass it, or set {TOKEN_VAR}"
            )
        self.address = address
        self._metadata = (("authorization", f"Bearer {token}"),)
        self._channel = grpc.insecure_channel(address)
        self._stub = _rpc.BotStub(self._channel)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        """Ends the connection. A stream of events that is being read ends
        with it."""
        self._channel.close()

    def _call(self, method, request):
        return method(request, metadata=self._metadata, timeout=CALL_TIMEOUT)

    def status(self):
        """The character and the bot, as a `pb.Status`."""
        return self._call(self._stub.GetStatus, pb.GetStatusRequest())

    def start(self):
        """Has the bot's behaviours act. Returns the status after."""
        return self._call(self._stub.Start, pb.StartRequest())

    def stop(self):
        """Has the bot's behaviours rest: the character stays in the world
        and the plugin can still send actions. Returns the status after."""
        return self._call(self._stub.Stop, pb.StopRequest())

    def inventory(self):
        """The bag: a list of `pb.InventorySlot`."""
        reply = self._call(self._stub.GetInventory, pb.GetInventoryRequest())
        return list(reply.slots)

    def entities(self):
        """The bodies in view: a list of `pb.Entity`."""
        reply = self._call(self._stub.ListEntities, pb.ListEntitiesRequest())
        return list(reply.entities)

    def events(self):
        """What happens, as it happens: an iterator of `pb.Event` that ends
        when the bot does. `kind(event)` says what one is."""
        return self._stub.WatchEvents(
            pb.WatchEventsRequest(), metadata=self._metadata
        )

    def act(self, **action):
        """Sends one action: the name of a field of `pb.ActRequest` and its
        value, as in `bot.act(use_item=pb.UseItem(slot=3))`. It goes to the
        game as it is, whether or not the bot is running, and beside what
        the bot's own behaviours send."""
        if len(action) != 1:
            raise TypeError("act takes one action, as name=value")
        self._call(self._stub.Act, pb.ActRequest(**action))

    def walk_to(self, x, z, y=0.0):
        """Walks towards a point."""
        self.act(move_to=pb.Position(x=x, y=y, z=z))

    def say(self, text, channel=pb.CHAT_CHANNEL_ALL):
        """Says a line: to those near, or in another channel."""
        self.act(say=pb.Say(channel=channel, text=text))

    def whisper(self, to, text):
        """Says a line to one player, by name."""
        self.act(say=pb.Say(channel=pb.CHAT_CHANNEL_WHISPER, to=to, text=text))
