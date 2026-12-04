"""Stand-in for the OutNote library (tests only): made-up chats, nothing leaves the machine."""

import re
import socket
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
