"""The client against a served bot that is made up here.

Run against the installed package, from the repository:

    pip install ./python
    python -m unittest discover -s python/tests
"""

import os
import unittest
from concurrent import futures
from unittest import mock

import grpc

import obot
from obot import pb
from obot.v1 import bot_pb2_grpc

TOKEN = "synthetic-token-for-the-test"


class MadeUpBot(bot_pb2_grpc.BotServicer):
    """Answers as a served bot does, and keeps what it was asked."""

    def __init__(self):
        self.tokens = []
        self.acts = []
        self.running = True

    def _asked(self, context):
        sent = dict(context.invocation_metadata()).get("authorization")
        self.tokens.append(sent)
        if sent != f"Bearer {TOKEN}":
            context.abort(grpc.StatusCode.UNAUTHENTICATED, "the token is wrong")

    def _status(self):
        state = pb.RUN_STATE_RUNNING if self.running else pb.RUN_STATE_STOPPED
        return pb.Status(
            state=state,
            in_world=True,
            zone="field",
            position=pb.Position(x=12.4, y=3.0, z=-7.6),
        )

    def GetStatus(self, request, context):
        self._asked(context)
        return self._status()

    def Start(self, request, context):
        self._asked(context)
        self.running = True
        return self._status()

    def Stop(self, request, context):
        self._asked(context)
        self.running = False
        return self._status()

    def GetInventory(self, request, context):
        self._asked(context)
        return pb.Inventory(slots=[pb.InventorySlot(slot=3, item_id=11, quantity=2)])

    def ListEntities(self, request, context):
        self._asked(context)
        wolf = pb.EntityId(space=pb.ID_SPACE_MONSTER, raw=9)
        return pb.Entities(entities=[pb.Entity(id=wolf, kind=pb.ENTITY_KIND_MONSTER)])

    def Act(self, request, context):
        self._asked(context)
        if request.WhichOneof("action") == "use_item" and request.use_item.slot == 99:
            context.abort(grpc.StatusCode.FAILED_PRECONDITION, "that slot is empty")
        self.acts.append(request)
        return pb.ActResponse()

    def WatchEvents(self, request, context):
        self._asked(context)
        whisper = pb.Chat(channel=pb.CHAT_CHANNEL_WHISPER, sender="Ann", text="!where")
        yield pb.Event(seq=1, chat=whisper)
        yield pb.Event(seq=2, status_changed=self._status())
        yield pb.Event(seq=3)


class ClientTest(unittest.TestCase):
    def setUp(self):
        self.made_up = MadeUpBot()
        self.server = grpc.server(futures.ThreadPoolExecutor(max_workers=4))
        bot_pb2_grpc.add_BotServicer_to_server(self.made_up, self.server)
        port = self.server.add_insecure_port("127.0.0.1:0")
        self.server.start()
        self.address = f"127.0.0.1:{port}"
        self.addCleanup(self.server.stop, None)

    def bot(self):
        bot = obot.Bot(self.address, TOKEN)
        self.addCleanup(bot.close)
        return bot

    def test_reads_the_bot(self):
        bot = self.bot()
        status = bot.status()
        self.assertTrue(status.in_world)
        self.assertEqual(status.zone, "field")
        self.assertEqual(bot.stop().state, pb.RUN_STATE_STOPPED)
        self.assertEqual(bot.start().state, pb.RUN_STATE_RUNNING)
        self.assertEqual([(s.slot, s.item_id, s.quantity) for s in bot.inventory()], [(3, 11, 2)])
        self.assertEqual([e.id.raw for e in bot.entities()], [9])
        # Every call carried the token.
        self.assertEqual(set(self.made_up.tokens), {f"Bearer {TOKEN}"})
        self.assertEqual(len(self.made_up.tokens), 5)

    def test_sends_actions(self):
        bot = self.bot()
        bot.say("hello")
        bot.say("omw", pb.CHAT_CHANNEL_PARTY)
        bot.whisper("Ann", "hi")
        bot.walk_to(1.5, -2.5)
        bot.act(use_item=pb.UseItem(slot=3))
        said = [a.say for a in self.made_up.acts[:3]]
        self.assertEqual(
            [(s.channel, s.to if s.HasField("to") else None, s.text) for s in said],
            [
                (pb.CHAT_CHANNEL_ALL, None, "hello"),
                (pb.CHAT_CHANNEL_PARTY, None, "omw"),
                (pb.CHAT_CHANNEL_WHISPER, "Ann", "hi"),
            ],
        )
        walk = self.made_up.acts[3].move_to
        self.assertEqual((walk.x, walk.y, walk.z), (1.5, 0.0, -2.5))
        self.assertEqual(self.made_up.acts[4].use_item.slot, 3)
        # One action at a time, by the schema's names.
        with self.assertRaises(TypeError):
            bot.act()
        with self.assertRaises(TypeError):
            bot.act(say=pb.Say(text="a"), stop_walking=pb.StopWalking())
        with self.assertRaises(ValueError):
            bot.act(no_such_action=1)
        # What the bot refuses is raised with its reason.
        with self.assertRaises(grpc.RpcError) as refused:
            bot.act(use_item=pb.UseItem(slot=99))
        self.assertEqual(refused.exception.details(), "that slot is empty")
        self.assertEqual(len(self.made_up.acts), 5)

    def test_hears_the_events(self):
        events = list(self.bot().events())
        self.assertEqual([e.seq for e in events], [1, 2, 3])
        self.assertEqual([obot.kind(e) for e in events], ["chat", "status_changed", None])
        self.assertEqual(events[0].chat.sender, "Ann")

    def test_the_token_and_the_address_come_from_the_environment(self):
        with mock.patch.dict(os.environ, {obot.TOKEN_VAR: f" {TOKEN}\n", obot.ADDRESS_VAR: self.address}):
            with obot.Bot() as bot:
                self.assertEqual(bot.address, self.address)
                self.assertEqual(bot.status().zone, "field")
        without = {k: v for k, v in os.environ.items() if k not in (obot.TOKEN_VAR, obot.ADDRESS_VAR)}
        with mock.patch.dict(os.environ, without, clear=True):
            with self.assertRaises(ValueError):
                obot.Bot()
            with obot.Bot(token=TOKEN) as bot:
                self.assertEqual(bot.address, obot.DEFAULT_ADDRESS)

    def test_a_wrong_token_is_refused(self):
        with obot.Bot(self.address, "another-token") as bot:
            with self.assertRaises(grpc.RpcError) as refused:
                bot.status()
            self.assertEqual(refused.exception.code(), grpc.StatusCode.UNAUTHENTICATED)
            # The token is not in what the client says of itself.
            self.assertNotIn("another-token", repr(vars(bot).keys()))


if __name__ == "__main__":
    unittest.main()
