"""An example plugin for oBot in Python: it tells whoever whispers "!where"
to the character where the character is.

Name it in a profile, and `obot serve` starts it with the bot:

    [[plugin]]
    run = ["python3", "whereami.py"]

or start it yourself beside a served bot, with OBOT_API_TOKEN set.
"""

import obot
from obot import pb

QUESTION = "!where"


def place(status):
    """Where the character is, in words."""
    if not status.in_world or not status.HasField("position"):
        return "not in the world"
    at = status.position
    return f"in {status.zone} at {at.x:.0f}, {at.z:.0f}"


def main():
    with obot.Bot() as bot:
        print(f"whereami: watching the bot at {bot.address}", flush=True)
        for event in bot.events():
            if obot.kind(event) != "chat":
                continue
            chat = event.chat
            whispered = chat.channel == pb.CHAT_CHANNEL_WHISPER
            if not whispered or not chat.HasField("sender"):
                continue
            if chat.text.strip() != QUESTION:
                continue
            print(f"whereami: {chat.sender} asks", flush=True)
            bot.whisper(chat.sender, place(bot.status()))


if __name__ == "__main__":
    main()
