# oBot for Python

The `obot` package speaks the API of a served bot: for plugins written in
Python, and for any other program in Python that wants to watch or steer a
bot. [docs/PLUGINS.md](../docs/PLUGINS.md) has the whole of it.

Install it from a checkout of the repository:

```
pip install ./python
```

```python
import obot

with obot.Bot() as bot:
    print(bot.status().zone)
    for event in bot.events():
        if obot.kind(event) == "chat" and event.chat.text == "ping":
            bot.say("pong")
```

[examples/whereami.py](examples/whereami.py) is a whole plugin.
