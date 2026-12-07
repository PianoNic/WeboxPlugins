"""Stand-in for the OutNote library (tests only): made-up chats, nothing leaves the machine."""

import json
import re
import socket
import threading
import time
from html import unescape
from types import SimpleNamespace

_bind = socket.socket.bind


def _loopback_only(self, address):
    """Anything in the bridge that binds a socket to an address other than the loopback one would make Windows ask to let it
    through its firewall: noted in listened.txt, which the tests fail on."""
    if address[0] not in ("127.0.0.1", "::1"):
        with open("listened.txt", "a", encoding="utf-8") as f:
            f.write(f"{address[0]}:{address[1]}\n")
    return _bind(self, address)


socket.socket.bind = _loopback_only

ANNA, ME = {"id": "u1", "displayName": "Anna Berg"}, {"id": "me", "displayName": "Me"}
# A reply as Teams' chat service has it (quote of message 2), a picture in its object store, reactions by key.
REPLY = ('<blockquote itemscope="" itemtype="http://schema.skype.com/Reply" itemid="2"><strong itemprop="mri" itemid="8:orgid:me">Me</strong>'
         '<span itemprop="time" itemid="2"></span><p itemprop="preview">Hi</p></blockquote>')
AMS = "https://eu-api.asm.skype.com/v1/objects/0-weu-d1-x/views/imgo"
NATIVE = {"properties": {"emotions": json.dumps([{"key": "like", "users": [{"mri": "8:orgid:me"}, {"mri": "8:orgid:u1"}]},
                                                 {"key": "1f389_partypopper", "users": [{"mri": "8:orgid:u1"}]}])}}
_typed = threading.Event()  # the bridge said that I type: the live feed goes on
_done = {}  # message -> what was done to it ("edited: text", "liked", "deleted")


class GraphError(RuntimeError):
    def __init__(self, status, message, retry_after=None):
        self.status, self.retry_after = status, retry_after
        super().__init__(message)


def message_text(m):
    return unescape(re.sub(r"<[^>]+>", "", (m.get("body") or {}).get("content") or "")).strip()


def message(id, who, content, kind="text", **more):
    at = f"2026-12-01T12:0{id}:00Z" if len(id) == 1 else "2026-12-01T12:30:00Z"
    m = {"id": id, "messageType": "message", "createdDateTime": at, "from": {"user": who}, "body": {"contentType": kind, "content": content}}
    return m | more


class Note:
    def me(self):
        return ME

    def chats(self, top):
        return [
            {"id": "c1", "chatType": "oneOnOne", "members": [{"userId": "u1", "displayName": "Anna Berg"}, {"userId": "me", "displayName": "Me"}],
             "lastMessagePreview": message("1", ANNA, "Hello"), "viewpoint": {"lastMessageReadDateTime": "2026-12-01T11:00:00Z"}},
            {"id": "c2", "chatType": "group", "topic": "Project", "lastMessagePreview": message("1", ME, "Done")},
        ]

    def chat_messages(self, chat, top):
        return [
            message("4", ANNA, REPLY + f'<p>Nice <img itemscope itemtype="http://schema.skype.com/AMSImage" src="{AMS}" width="200" height="100">'
                    '<img src="https://evil.example/x.png" alt="x"></p>', "html", _native=NATIVE),
            message("3", ANNA, "", messageType="systemEventMessage"),
            message("2", ME, '<p>Hi <emoji alt="\U0001f600"></emoji></p><attachment id="1"></attachment>', "html", attachments=[{"name": "plan.pdf"}], lastEditedDateTime="x"),
            message("1", ANNA, "Hello &amp; welcome"),
        ]

    def mark_chat_read(self, chat):
        pass

    def send_chat_message(self, chat, text):
        if text == "throttle":
            raise GraphError(429, "secret detail", 45)
        if text == "again":
            raise AssertionError("asked although throttled")
        return message("sent-1", ME, text)

    # Each of these checks what the bridge sends: a wrong shape raises, which the bridge answers as a failed action.
    def chat_message(self, chat, message_id):
        if message_id == "2" and _done.get("2", "").startswith("edited: "):
            return message("2", ME, _done["2"][len("edited: "):], lastEditedDateTime="y")
        native = {"properties": {"emotions": [{"key": "like", "users": [{"mri": "8:orgid:me"}]}]}} if _done.get(message_id) == "liked" else {}
        return message(message_id, ANNA, "Hello", _native=native)

    def edit_chat_message(self, chat, message_id, text):
        if message_id == "fail":
            raise GraphError(403, "secret detail")
        assert chat == "c1" and message_id == "2"
        _done[message_id] = f"edited: {text}"

    def delete_chat_message(self, chat, message_id):
        assert chat == "c1"
        _done[message_id] = "deleted"

    def react(self, chat, message_id, reaction="👍"):
        assert (chat, reaction) == ("c1", "like"), reaction  # Teams' name for its classic reactions
        _done[message_id] = "liked"

    def unreact(self, chat, message_id, reaction="👍"):
        assert (chat, reaction) == ("c1", "\U0001f389"), reaction
        _done.pop(message_id, None)

    def send_typing(self, chat):
        assert chat == "c1"
        _typed.set()

    def clear_typing(self, chat):
        pass

    def post(self, path, body=None):
        """A reply: a reference to the message answered, then the text."""
        assert path == "chats/c1/messages", path
        ref = body["attachments"][0]
        content = json.loads(ref["content"])
        assert (ref["id"], ref["contentType"], content["messageId"]) == ("1", "messageReference", "1"), ref
        assert content["messagePreview"] == "Hello & welcome" and content["messageSender"]["user"]["id"] == "u1", content
        assert body["body"]["content"] == '<attachment id="1"></attachment><p>Yes &amp; no<br>ok</p>', body
        return message("r-1", ME, body["body"]["content"], "html", attachments=body["attachments"])

    def get(self, path, params=None, raw=False, headers=None, **_):
        """A picture, from Teams' object store with the chat service's token."""
        assert path == AMS and raw == "bytes" and headers == {"Authorization": "skype_token tok", "Cookie": "skypetoken_asm=tok"}, (path, headers)
        return b"\x89PNG picture"

    def _chatsvc(self):
        return {"headers": {"Authentication": "skypetoken=tok"}}

    def listen(self):
        import wreq.blocking

        wreq.blocking.Client().websocket("wss://trouter.teams.microsoft.com/")  # as OutNote's live connection does
        return Live()


class Live:
    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False

    def __iter__(self):
        yield SimpleNamespace(kind="connected")
        # Once the bridge said that I type: Anna types, then writes to me with a mention.
        while not _typed.wait(1):
            pass
        anna = {"chat_id": "c1", "sender_id": "u1", "sender_name": "Anna Berg", "from_me": False}
        yield SimpleNamespace(kind="typing", message=None, **anna)
        hey = message("5", ANNA, "Hey Me", mentions=[{"mentioned": {"user": {"id": "me"}}}])
        yield SimpleNamespace(kind="message", message=hey, **anna)
        while True:
            time.sleep(1)


class OutNote:
    @staticmethod
    def from_refresh_token(token, store=None):
        assert token == "fake" and store == "outnote-token"
        return Note()


def authenticate(interactive, cookies, frt_store):
    import entrance._browser

    assert interactive == "always" and cookies is None
    entrance._browser.browser_login("https://login.microsoftonline.com/organizations/oauth2/v2.0/authorize?client_id=x&state=s")
    from curl_cffi import requests

    requests.Session().post("https://localhost/token", data={})  # the token request, here to a host found without a network
    with open(frt_store, "w", encoding="utf-8") as f:
        f.write("fake")
    return Note()
