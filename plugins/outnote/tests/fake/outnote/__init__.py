"""Stand-in for the OutNote library (tests only): made-up chats, nothing leaves the machine."""

import base64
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
# Pictures as Teams has them: pasted (Graph hostedContents; the newer media store host; only the store's object named), a GIF,
# one too large, one on another host, a picture shared as a file, and another file.
HOSTED = "https://graph.microsoft.com/v1.0/chats/c1/messages/8/hostedContents/aWQ9eA==/$value"
ASYNCGW = "https://eu-prod.asyncgw.teams.microsoft.com/v1/objects/0-weu-d2-y/views/imgo"
GIF = "https://media2.giphy.com/media/abc/giphy.gif"
BIG = "https://eu-api.asm.skype.com/v1/objects/0-weu-d3-big/views/imgo"
SHARED = "https://contoso-my.sharepoint.com/personal/anna/Documents/photo.jpg"
DOWNLOAD = "https://contoso-my.sharepoint.com/personal/anna/_layouts/15/download.aspx?tempauth=t"
PICTURES = (f'<p>Look <img src="{HOSTED}" width="300" height="200"><img itemtype="http://schema.skype.com/AMSImage" src="{ASYNCGW}">'
            '<img itemscope itemtype="http://schema.skype.com/AMSImage" itemid="0-weu-d4-z">'
            f'<img src="{GIF}" itemtype="http://schema.skype.com/Giphy" alt="GIF"><img src="{BIG}"></p>')
FILES = [{"id": "f1", "contentType": "reference", "name": "photo.jpg", "contentUrl": SHARED},
         {"id": "f2", "contentType": "reference", "name": "notes.docx", "contentUrl": "https://contoso.sharepoint.com/notes.docx"}]
PNG, JPEG, GIF89 = b"\x89PNG picture", b"\xff\xd8\xff photo", b"GIF89a gif"
TEAMS = {"tokens": {"skypeToken": "tok", "expiresIn": 3600},
         "regionGtms": {"chatService": "https://emea.ng.msg.teams.microsoft.com", "amsV2": "https://eu-prod.asyncgw.teams.microsoft.com"}}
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
            message("8", ANNA, PICTURES, "html", attachments=FILES),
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
        """Graph, with the Graph sign-in: a pasted picture, the drive item behind a shared file, a person's photo."""
        assert headers is None, headers
        if path == "chats/c1/messages/8/hostedContents/aWQ9eA==/$value" and raw == "bytes":
            return PNG
        if path.startswith("shares/u!") and not raw:
            assert base64.urlsafe_b64decode(path[9:].split("/")[0] + "==").decode() == SHARED, path
            return {"name": "photo.jpg", "size": len(JPEG), "file": {"mimeType": "image/jpeg"}, "@microsoft.graph.downloadUrl": DOWNLOAD}
        if path == "users/u1/photos/64x64/$value" and raw == "bytes":
            return JPEG
        raise GraphError(404, "not found")

    def request(self, method, path, body=None, scope=None, **_):
        """Teams' sign-in to its chat service."""
        assert (method, path, scope) == ("POST", "https://teams.microsoft.com/api/authsvc/v1.0/authz", "https://api.spaces.skype.com/.default")
        return TEAMS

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


def web(method, url, headers):
    """What the bridge asks for itself (entrance's client): Teams' media store and chat service with their token, the rest
    with no sign-in. Anything else is noted in fetched.txt, which the tests fail on."""
    skype, none = {"Authorization": "skype_token tok"}, {}
    group = "https://eu-api.asm.skype.com/v1/objects/0-weu-d5-g/views/avatar_fullsize"
    served = {
        AMS: (skype, PNG), ASYNCGW: (skype, PNG), BIG: (skype, b"\x89PNG" + bytes(16 << 20)), group: (skype, PNG),
        "https://eu-prod.asyncgw.teams.microsoft.com/v1/objects/0-weu-d4-z/views/imgo": (skype, PNG),
        GIF: (none, GIF89), DOWNLOAD: (none, JPEG),
        "https://emea.ng.msg.teams.microsoft.com/v1/users/ME/conversations/c2?view=msnp24Equivalent":
            ({"Authentication": "skypetoken=tok"}, json.dumps({"threadProperties": {"picture": f"URL@{group}"}}).encode()),
    }
    if method != "GET" or url not in served or served[url][0] != headers:
        with open("fetched.txt", "a", encoding="utf-8") as f:
            f.write(f"{method} {url} {headers}\n")
        return 404, b""
    return 200, served[url][1]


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
