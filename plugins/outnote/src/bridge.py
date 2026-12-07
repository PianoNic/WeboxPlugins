# The bridge between the OutNote plugin and the OutNote library (https://github.com/PianoNic/OutNote): JSON lines on stdin
# (commands) and stdout (what to show). Runs frozen (one executable with OutNote and its dependencies, see frozen/) or as
# `python -E -P -X utf8 -u -c <this file>`, in the plugin's data folder; ends when stdin does. Nothing is written but OutNote's
# own token file, and errors carry no message text, names or tokens.
#
# `--version` (frozen only) loads OutNote and every native module it uses, prints {"bridge", "outnote", "python"} and exits:
# the self-test CI runs on the executable. It reads nothing and asks no one.
import sys

VERSION = "2.3.1"
TOKEN_FILE = "outnote-token"
SELF_TEST = sys.argv[1:] == ["--version"] and getattr(sys, "frozen", False)

import json  # noqa: E402
import os  # noqa: E402
import threading  # noqa: E402
import time  # noqa: E402

_out = threading.Lock()
if getattr(sys, "frozen", False) and sys.platform.startswith("linux"):
    # The frozen starter points the library path at its own files; the browser this opens must get the system's.
    _orig = os.environ.pop("LD_LIBRARY_PATH_ORIG", None)
    if _orig is not None:
        os.environ["LD_LIBRARY_PATH"] = _orig
    elif getattr(sys, "_MEIPASS", None) and os.environ.get("LD_LIBRARY_PATH", "").startswith(sys._MEIPASS):
        del os.environ["LD_LIBRARY_PATH"]
# UTF-8 both ways, whatever started the bridge.
sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8")


def emit(event, **data):
    with _out:
        sys.stdout.write(json.dumps({"event": event, **data}) + "\n")
        sys.stdout.flush()


def call(method, **args):
    emit("call", method=method, args=args)


import logging  # noqa: E402

logging.disable(logging.CRITICAL)  # library logs stay off stderr

try:
    from importlib.metadata import version

    if version("outnote") != VERSION:
        raise ImportError
    import outnote
    import entrance._browser
    from entrance import LoginFailed, TokenError
    from outnote import GraphError
    import curl_cffi
    import curl_cffi.requests
    import wreq
    import wreq.blocking
except Exception:  # noqa: BLE001 - not installed, another version, or broken
    if SELF_TEST:
        raise
    raise SystemExit(0) from None  # without a "hello": the plugin tries the next Python


def system_dns():
    """Names are looked up by the system, never by a resolver of the bridge's own, so nothing in it binds a port on all
    addresses and Windows never asks to let it through its firewall. Left alone, wreq (every request OutNote and entrance make,
    and the live connection) looks names up with hickory, which binds a UDP socket on 0.0.0.0 at a random port for each query,
    and curl_cffi (the sign-in's token request) with c-ares, which binds on 0.0.0.0 as well. wreq is told to use the system's
    resolver. curl is given the addresses the system found for the host it is sent to, and its own resolver is held to the
    loopback address (it still asks, for a record the request does without, and gets no answer there)."""
    import socket
    from urllib.parse import urlsplit

    opt = curl_cffi.CurlOpt
    loopback = {opt.DNS_SERVERS: b"127.0.0.1:9", opt.DNS_LOCAL_IP4: b"127.0.0.1", opt.DNS_LOCAL_IP6: b"::1"}
    client, request = wreq.blocking.Client, curl_cffi.requests.Session.request

    def wreq_client(**kw):
        kw.setdefault("dns_options", wreq.DnsOptions(system_dns=True))
        return client(**kw)

    def curl_request(self, method, url, *a, **kw):
        u = urlsplit(url)
        port = u.port or (443 if u.scheme in ("https", "wss") else 80)
        found = sorted({ai[4][0] for ai in socket.getaddrinfo(u.hostname, port, type=socket.SOCK_STREAM)})
        addresses = ",".join(f"[{ip}]" if ":" in ip else ip for ip in found)
        self.curl_options = {**self.curl_options, **loopback, opt.RESOLVE: [f"{u.hostname}:{port}:{addresses}"]}
        return request(self, method, url, *a, **kw)

    wreq.blocking.Client = wreq_client
    curl_cffi.requests.Session.request = curl_request


system_dns()

if SELF_TEST:
    print(json.dumps({"bridge": VERSION, "outnote": version("outnote"), "python": sys.version.split()[0]}), flush=True)
    raise SystemExit(0)

import base64  # noqa: E402
import queue  # noqa: E402
import re  # noqa: E402
import webbrowser  # noqa: E402
from concurrent.futures import ThreadPoolExecutor  # noqa: E402
from datetime import datetime  # noqa: E402
from html import escape, unescape  # noqa: E402
from urllib.parse import urlsplit  # noqa: E402

CHATS = 50  # chats listed
PAGE = 50  # messages per page
PAGES_MAX = 500  # at most this many messages of a chat
EXPIRED = "The Microsoft sign-in has expired. Sign in again on the plugin's settings page."
LIST_EVERY = 60  # seconds between two reloads of the list for chats not seen before
PASTE_WAIT = 900  # seconds the sign-in waits for the address from the browser


class Throttled(Exception):
    pass


def problem(e):
    """What went wrong, as a text of the plugin's and its number. Never the service's own words."""
    if isinstance(e, Throttled):
        return "Microsoft Teams is limiting requests. Try again in {n} s.", e.args[0]
    if isinstance(e, TokenError):
        return EXPIRED, 0
    if isinstance(e, GraphError):
        return "Microsoft Teams refused the request ({n}).", e.status
    if isinstance(e, OSError) or str(e).startswith("Token endpoint error"):
        return "No connection to Microsoft Teams.", 0
    return "Something went wrong in OutNote.", 0


def detail(e):
    """Microsoft's own words about a refused sign-in (its error code and description, e.g. a Conditional Access block):
    shown to the person. Never anything that could hold a token."""
    text = str(e)
    if getattr(e, "error", "") in ("no_refresh_token", "no_code") or "eyJ" in text or "refresh_token" in text:
        return ""
    return text[:500]


def iso_ms(value):
    try:
        return int(datetime.fromisoformat((value or "").replace("Z", "+00:00")).timestamp() * 1000)
    except ValueError:
        return 0


# Teams' reactions by name (chatsvc `emotions` keys and Graph's reaction types before it took any emoji). Sent with the name
# too, so a reaction set by another Teams client is taken back with the same type.
REACTIONS = {"like": "\U0001f44d", "heart": "❤️", "laugh": "\U0001f606", "surprised": "\U0001f62e", "sad": "\U0001f622", "angry": "\U0001f620"}
PICTURE_HOSTS = ("graph.microsoft.com",)  # pictures are fetched from these hosts only, and from *.asm.skype.com
PICTURE_MAX = 16 << 20  # bytes of a picture handed to Webox
REMEMBERED = 5000  # pictures and messages kept to answer `attachment` and `reply`


def _tag_attr(tag, name):
    a = re.search(rf'\b{name}="([^"]*)"', tag, flags=re.I)
    return unescape(a.group(1)) if a else ""


def picture_url(src):
    """Whether `src` is a picture of the message on Teams' own services (Graph hostedContents or the AMS object store), which the
    bridge may fetch with the person's sign-in. Anything else is never fetched: it would hand the sign-in to another host."""
    try:
        u = urlsplit(src)
    except ValueError:
        return False
    host = (u.hostname or "").lower()
    if u.scheme != "https" or u.username or u.password or u.port not in (None, 443):
        return False
    return (host in PICTURE_HOSTS and "/hostedContents/" in u.path) or host.endswith(".asm.skype.com")


def emoji_of(key):
    """A Teams reaction key as an emoji: a name ("like", "heart-tone2"), or "<hex>[-<hex>]_<name>" ("1f600_grinningface")."""
    key = (key or "").strip()
    if not key:
        return None
    base = re.sub(r"-tone\d$", "", key.lower())
    if base in REACTIONS:
        return REACTIONS[base]
    m = re.fullmatch(r"([0-9a-f]{4,6}(?:-[0-9a-f]{4,6})*)(?:_.*)?", key.lower())
    if m:
        try:
            return "".join(chr(int(h, 16)) for h in m.group(1).split("-"))
        except ValueError:
            return None
    if not any(c.isascii() for c in key):
        return key  # already an emoji (Graph's newer reaction types)
    return None


def reaction_type(emoji):
    """What Graph is sent for an emoji: Teams' name for its six classic reactions, the emoji itself for the others."""
    bare = emoji.replace("️", "")
    return next((k for k, v in REACTIONS.items() if v.replace("️", "") == bare), emoji)


def _json(raw):
    if isinstance(raw, str):
        try:
            return json.loads(raw)
        except ValueError:
            return None
    return raw


def reactions_of(message, me):
    """The reactions of a message: chatsvc's `properties.emotions` (who and which), else its `annotationsSummary` (counts),
    else Graph's `reactions`. [{"emoji", "count", "mine", "people"}]."""
    props = (message.get("_native") or {}).get("properties") or {}
    found = {}

    def add(emoji, user=None, name=None, count=1):
        if not emoji:
            return
        r = found.setdefault(emoji, {"emoji": emoji, "count": 0, "mine": False, "people": []})
        r["count"] += count
        if user and user == me:
            r["mine"] = True
        if name:
            r["people"].append(name)

    emotions = _json(props.get("emotions"))
    if isinstance(emotions, list):
        for e in emotions:
            emoji = emoji_of((e or {}).get("key"))
            for u in (e or {}).get("users") or []:
                add(emoji, (u.get("mri") or "").removeprefix("8:orgid:"))
    else:
        summary = _json((message.get("_native") or {}).get("annotationsSummary")) or {}
        counts = (summary.get("emotions") or {}) if isinstance(summary, dict) else {}
        if isinstance(counts, dict):
            for key, n in counts.items():
                if isinstance(n, int) and n > 0:
                    add(emoji_of(key), count=n)
        for r in message.get("reactions") or []:
            u = (r.get("user") or {}).get("user") or {}
            add(emoji_of(r.get("reactionType")), u.get("id"), u.get("displayName"))
    out = [r for r in found.values() if r["count"] > 0]
    for r in out:
        if not r["people"]:
            del r["people"]
    return out


def mentions_me(message, me):
    if not me:
        return False
    for m in message.get("mentions") or []:
        if (((m or {}).get("mentioned") or {}).get("user") or {}).get("id") == me:
            return True
    native = _json(((message.get("_native") or {}).get("properties") or {}).get("mentions"))
    return isinstance(native, list) and any((m or {}).get("mri") == f"8:orgid:{me}" for m in native)


def reply_to_of(message, content):
    """The id of the message this one answers: chatsvc's reply quote (`<blockquote itemtype=".../Reply" itemid="...">`) or
    Graph's `messageReference` attachment."""
    for tag in re.findall(r"<blockquote\b[^>]*>", content, flags=re.I):
        if _tag_attr(tag, "itemtype").endswith("schema.skype.com/Reply") and _tag_attr(tag, "itemid"):
            return _tag_attr(tag, "itemid")
    for a in message.get("attachments") or []:
        if a.get("contentType") == "messageReference" and a.get("id"):
            return str(a["id"])
    return ""


def html_of(message):
    """The message's HTML as Webox's reader takes it, and its pictures: emoji become their character, pictures on Teams' own
    services become attachments [(url, width, height)], other pictures the text "[picture]", attachment stubs go."""
    body = message.get("body") or {}
    content = body.get("content") or ""
    if body.get("contentType") != "html":
        return "", []
    pictures = []

    def img(m):
        tag = m.group(0)
        if tag.lower().startswith("<emoji") or "schema.skype.com/emoji" in _tag_attr(tag, "itemtype").lower():
            return _tag_attr(tag, "alt")
        src = _tag_attr(tag, "src")
        if picture_url(src):
            px = lambda k: int(_tag_attr(tag, k)) if _tag_attr(tag, k).isdigit() else 0  # noqa: E731
            pictures.append((src, px("width"), px("height")))
            return ""
        return _tag_attr(tag, "alt") or "[picture]"

    content = re.sub(r"<(?:img|emoji)\b[^>]*>(?:</emoji>)?", img, content, flags=re.I)
    return re.sub(r"<attachment\b[^>]*>.*?</attachment>", "", content, flags=re.I | re.S), pictures


def text_of(message):
    """The plain text, without the quote a reply starts with (that is the message it answers, not this one's text)."""
    body = message.get("body") or {}
    if body.get("contentType") == "html":
        content = re.sub(r"<blockquote\b.*?</blockquote>", "", body.get("content") or "", flags=re.I | re.S)
        return outnote.message_text({"body": {"contentType": "html", "content": content}})
    return outnote.message_text(message)


def sender_of(message):
    f = message.get("from") or {}
    return f.get("user") or f.get("application") or {}


class Bridge:
    def __init__(self):
        self.note = None
        self.me = None
        self.live = None
        # Sends (and edits, deletions, reactions, typing) have a queue of their own, in order: a throttled read must not hold
        # them up. Pictures have their own, so a large one holds up nothing else.
        self.reads, self.sends, self.files = ThreadPoolExecutor(1), ThreadPoolExecutor(1), ThreadPoolExecutor(2)
        self.not_before = 0.0
        self.chats = []  # [{"id", "title", "direct", "unread"}], newest first
        self.loaded = {}  # chat -> messages asked for
        self.shown = {}  # (chat, message) -> what Webox was given, to quote a message answered and to show one deleted
        self.pictures = {}  # (chat, message, attachment) -> its address on Teams' services
        self.listed, self.relist = 0.0, False
        self.pasted = queue.Queue()  # the address the browser ended on, for the sign-in

    # --- requests -------------------------------------------------------------
    def ask(self, fn, *args, **kw):
        """One OutNote call. After a 429 nothing is asked before the time the service named."""
        wait = self.not_before - time.monotonic()
        if wait > 0:
            raise Throttled(int(wait) + 1)
        try:
            return fn(*args, **kw)
        except GraphError as e:
            if e.status == 429 or e.retry_after:
                self.not_before = time.monotonic() + (e.retry_after or 30)
                raise Throttled(int(e.retry_after or 30)) from None
            raise

    def status(self, text="", n=0, error=False):
        emit("status", text=text, n=n, error=error)

    def read(self, fn, *args):
        """Runs `fn` on the reading thread; a problem shows as the status line."""

        def job():
            try:
                fn(*args)
            except Exception as e:  # noqa: BLE001
                self.status(*problem(e), error=True)
                if isinstance(e, Throttled) and fn in (self.list_chats, self.load):
                    self.later(e.args[0], fn, *args)

        self.reads.submit(job)

    def later(self, seconds, fn, *args):
        t = threading.Timer(seconds, self.read, (fn, *args))
        t.daemon = True
        t.start()

    # --- sign-in --------------------------------------------------------------
    def start(self, signin):
        def job():
            nonlocal signin
            try:
                if signin:
                    self.note = self.sign_in()
                else:
                    with open(TOKEN_FILE, encoding="utf-8") as f:
                        self.note = outnote.OutNote.from_refresh_token(f.read().strip(), store=TOKEN_FILE)
                self.me = self.note.me()["id"]
            except (LoginFailed, TokenError) as e:
                emit("signed_out", text="Microsoft refused the sign-in." if signin else EXPIRED, n=0, detail=detail(e) if signin else "")
                os._exit(0)
            except Exception as e:  # noqa: BLE001
                if signin and not os.path.exists(TOKEN_FILE):
                    emit("signed_out", text=problem(e)[0], n=problem(e)[1])
                    os._exit(0)
                # Signed in but offline: try again, with the saved sign-in.
                signin = False
                self.status(*problem(e), error=True)
                time.sleep(30)
                self.reads.submit(job)
                return
            emit("signed_in", asked=signin)
            threading.Thread(target=self.listen, daemon=True).start()
            self.read(self.list_chats)

        self.reads.submit(job)

    def sign_in(self):
        """OutNote's browser sign-in (entrance, `interactive="always"`): Microsoft's page in the system's browser, so its
        single sign-on and device state apply. It ends on Microsoft's native-client page, whose address carries a one-time
        code (PKCE: worthless without this process); the person pastes that address into the plugin's settings, which sends
        it here (`paste`). The refresh token goes to OutNote's own file, as before. No device code: Conditional Access
        often blocks it."""
        def opened(url):
            try:
                webbrowser.open(url)
            except Exception:  # noqa: BLE001 - the dialog shows the link as well
                pass
            emit("browser", uri=url)
            return True

        def asked(_text):
            try:
                return self.pasted.get(timeout=PASTE_WAIT)
            except queue.Empty:
                return ""

        plain = entrance._browser.browser_login
        entrance._browser.browser_login = lambda *a, **kw: plain(*a, **{**kw, "open_browser": opened, "prompt": asked})
        try:
            return outnote.authenticate(interactive="always", cookies=None, frt_store=TOKEN_FILE)
        finally:
            entrance._browser.browser_login = plain

    # --- chats ----------------------------------------------------------------
    def title(self, chat):
        if chat.get("topic"):
            return chat["topic"]
        names = [m.get("displayName") or "?" for m in chat.get("members") or [] if m.get("userId") != self.me]
        return ", ".join(names) or "Chat"

    def list_chats(self):
        self.listed, self.relist = time.monotonic(), False
        out = []
        for c in self.ask(self.note.chats, CHATS):
            last = c.get("lastMessagePreview") or {}
            seen = (c.get("viewpoint") or {}).get("lastMessageReadDateTime") or ""
            mine = sender_of(last).get("id") == self.me
            unread = bool(last.get("createdDateTime")) and not mine and last["createdDateTime"] > seen
            out.append({"id": c["id"], "title": self.title(c), "direct": c.get("chatType") == "oneOnOne", "unread": unread})
        self.chats = out
        self.show_chats()
        self.status()

    def show_chats(self):
        call("chats.spaces", label="Teams", spaces=self.chats)

    def convert(self, m, chat=None):
        """A Teams message as Webox's external chats take it (docs/plugins.md, "External chats"); None for what is no message.
        Remembers what it gave, and where the pictures are."""
        if m.get("messageType") != "message":
            return None
        who = sender_of(m)
        mid = str(m.get("id"))
        shown = {
            "id": mid, "author": who.get("displayName") or "", "author_id": who.get("id") or "",
            "mine": bool(self.me) and who.get("id") == self.me, "published_ms": iso_ms(m.get("createdDateTime")),
        }
        if m.get("deletedDateTime"):
            return {**shown, "text": "", "html": "", "edited": False, "deleted": True}
        html, pictures = html_of(m)
        text = text_of(m)
        for a in m.get("attachments") or []:
            if a.get("name"):
                label = f"[file: {a['name']}]"
                text += ("\n" if text else "") + label
                html += f"<p>{escape(label)}</p>" if html else ""
        edited = bool(((m.get("_native") or {}).get("properties") or {}).get("edittime") or m.get("lastEditedDateTime"))
        shown |= {"text": text or unescape(re.sub(r"<[^>]+>", "", html)), "html": html, "edited": edited}
        reactions = reactions_of(m, self.me)
        if reactions:
            shown["reactions"] = reactions
        parent = reply_to_of(m, (m.get("body") or {}).get("content") or "")
        if parent:
            shown["reply_to"] = parent
        if pictures and chat:
            shown["attachments"] = []
            for i, (url, w, h) in enumerate(pictures):
                if len(self.pictures) >= REMEMBERED:
                    self.pictures.clear()
                self.pictures[(chat, mid, f"p{i}")] = url
                shown["attachments"].append({"id": f"p{i}", "kind": "image", "name": "Image", "width": w, "height": h})
        if chat:
            if len(self.shown) >= REMEMBERED:
                self.shown.clear()
            self.shown[(chat, mid)] = shown
        return shown

    def load(self, chat, top):
        got = self.ask(self.note.chat_messages, chat, top)
        self.loaded[chat] = top
        start = len(got) < top or top >= PAGES_MAX
        call("chats.messages", space=chat, messages=[x for x in (self.convert(m, chat) for m in got) if x], replace=True, start=start)
        self.status()

    def older(self, chat):
        try:
            self.load(chat, min(self.loaded.get(chat, PAGE) + PAGE, PAGES_MAX))
        except Exception:
            call("chats.messages", space=chat, messages=[])  # ends the "loading older messages" state
            raise

    def mark_read(self, chat):
        c = next((c for c in self.chats if c["id"] == chat and c["unread"]), None)
        if c:
            self.ask(self.note.mark_chat_read, chat)
            c["unread"] = False
            self.show_chats()

    def act(self, action_id, fn, *args):
        """An action Webox waits for (`chats.sent`): done, or what went wrong. Whether it was done."""
        try:
            fn(*args)
        except Exception as e:  # noqa: BLE001
            t, n = problem(e)
            emit("sent", id=action_id, text=t, n=n)
            return False
        emit("sent", id=action_id)
        return True

    def show(self, chat, message):
        shown = self.convert(message or {}, chat)
        if shown:
            shown["mine"] = shown["mine"] or not shown["author_id"]
            call("chats.messages", space=chat, messages=[shown])

    def refresh(self, chat, message_id):
        """The message as Teams has it now (after an edit or a reaction)."""
        try:
            self.show(chat, self.ask(self.note.chat_message, chat, message_id))
        except Exception:  # noqa: BLE001 - the live connection brings the change too
            pass

    def send(self, chat, send_id, text):
        sent = {}
        if self.act(send_id, lambda: sent.update(m=self.ask(self.note.send_chat_message, chat, text))):
            self.show(chat, sent.get("m"))

    def reply(self, chat, send_id, parent, text):
        """A reply as Teams' own clients send it: a reference to the message answered, then the text."""
        def post():
            p = self.shown.get((chat, parent))
            if p is None:
                p = self.convert(self.ask(self.note.chat_message, chat, parent), chat) or {}
            preview = (p.get("text") or "")[:200]
            sender = {"user": {"id": p.get("author_id") or "", "displayName": p.get("author") or "", "userIdentityType": "aadUser"}}
            body = f'<attachment id="{escape(parent)}"></attachment><p>{escape(text).replace(chr(10), "<br>")}</p>'
            ref = {"messageId": parent, "messagePreview": preview, "messageSender": sender}
            payload = {"body": {"contentType": "html", "content": body},
                       "attachments": [{"id": parent, "contentType": "messageReference", "content": json.dumps(ref)}]}
            sent["m"] = self.ask(self.note.post, f"chats/{chat}/messages", payload)

        sent = {}
        if self.act(send_id, post):
            self.show(chat, sent.get("m"))

    def edit(self, chat, action_id, message_id, text):
        if self.act(action_id, self.ask, self.note.edit_chat_message, chat, message_id, text):
            self.refresh(chat, message_id)

    def delete(self, chat, action_id, message_id):
        if self.act(action_id, self.ask, self.note.delete_chat_message, chat, message_id):
            gone = self.shown.get((chat, message_id)) or {"id": message_id, "author": "", "author_id": self.me or "", "mine": True, "published_ms": 0}
            call("chats.messages", space=chat, messages=[{**gone, "text": "", "html": "", "edited": False, "deleted": True}])

    def react(self, chat, action_id, message_id, emoji, on):
        fn = self.note.react if on else self.note.unreact
        if self.act(action_id, self.ask, fn, chat, message_id, reaction_type(emoji)):
            self.refresh(chat, message_id)

    def typing(self, chat, on):
        try:
            self.ask(self.note.send_typing if on else self.note.clear_typing, chat)
        except Exception:  # noqa: BLE001 - nobody waits for it
            pass

    def picture(self, chat, message_id, att):
        """A picture's bytes for Webox, fetched from Teams' own services with the person's sign-in (never from another host)."""
        url = self.pictures.get((chat, message_id, att))
        if not url or not picture_url(url):
            call("chats.attachment", space=chat, message=message_id, attachment=att, error="unknown")
            return
        try:
            if urlsplit(url).hostname.lower().endswith(".asm.skype.com"):
                token = self.note._chatsvc()["headers"]["Authentication"].split("=", 1)[1]
                headers = {"Authorization": f"skype_token {token}", "Cookie": f"skypetoken_asm={token}"}
                data = self.ask(self.note.get, url, raw="bytes", headers=headers)
            else:
                data = self.ask(self.note.get, url, raw="bytes")
        except Exception:  # noqa: BLE001
            data = None
        if not data or len(data) > PICTURE_MAX:
            call("chats.attachment", space=chat, message=message_id, attachment=att, error="failed")
            return
        call("chats.attachment", space=chat, message=message_id, attachment=att, data=base64.b64encode(data).decode("ascii"))

    # --- live -----------------------------------------------------------------
    def listen(self):
        try:
            with self.note.listen() as live:
                self.live = live
                first = True
                for event in live:
                    self.on_live(event, first)
                    first = first and event.kind != "connected"
        except Exception:  # noqa: BLE001 - listen() reconnects by itself; this is the end of it
            self.status("The live connection to Microsoft Teams ended. Turn the plugin off and on again.", error=True)

    def on_live(self, event, first):
        if event.kind == "connected":
            if not first or not self.chats:  # what came in between was missed
                self.read(self.list_chats)
                for chat in list(self.loaded)[-3:]:
                    self.read(self.load, chat, self.loaded[chat])
        elif event.kind in ("typing", "stop_typing"):
            if event.chat_id and event.sender_id and not event.from_me and any(c["id"] == event.chat_id for c in self.chats):
                call("chats.typing", space=event.chat_id, person=event.sender_id, name=event.sender_name or "", on=event.kind == "typing")
        elif event.kind in ("message", "message_updated", "message_deleted"):
            shown = self.convert(event.message, event.chat_id)
            if shown and event.chat_id in self.loaded:
                shown["mine"] = shown["mine"] or event.from_me
                call("chats.messages", space=event.chat_id, messages=[shown])
            if event.kind == "message" and shown:
                self.bump(event.chat_id, event.from_me)
                if not event.from_me and not shown["mine"] and any(c["id"] == event.chat_id for c in self.chats):
                    text = shown["text"] or ("[picture]" if shown.get("attachments") else "")
                    call("chats.notify", space=event.chat_id, text=text[:300], author=shown["author"], mention=mentions_me(event.message, self.me))

    def bump(self, chat, from_me):
        """A chat with a new message goes to the top; an unknown one reloads the list."""
        i = next((i for i, c in enumerate(self.chats) if c["id"] == chat), None)
        if i is None:
            wait = self.listed + LIST_EVERY - time.monotonic()
            if not self.relist:
                self.relist = True
                self.later(max(wait, 0), self.list_chats)
            return
        c = self.chats.pop(i)
        c["unread"] = not from_me
        self.chats.insert(0, c)
        self.show_chats()

    # --- commands -------------------------------------------------------------
    def command(self, c):
        op, chat = c.get("op"), c.get("space")
        if op == "start":
            self.start(bool(c.get("signin")))
        elif op == "paste":
            self.pasted.put(str(c.get("url") or ""))
        elif self.note is None:
            if op in ("send", "reply", "edit", "delete", "react"):
                emit("sent", id=c["id"], text="Not signed in to Microsoft Teams.", n=0)
        elif op == "opened":
            self.read(self.load, chat, max(PAGE, self.loaded.get(chat, 0)))
        elif op == "read":
            self.read(self.mark_read, chat)
        elif op == "older":
            self.read(self.older, chat)
        elif op == "send":
            self.sends.submit(self.send, chat, c["id"], c["text"])
        elif op == "reply":
            self.sends.submit(self.reply, chat, c["id"], str(c["parent"]), c["text"])
        elif op == "edit":
            self.sends.submit(self.edit, chat, c["id"], str(c["message"]), c["text"])
        elif op == "delete":
            self.sends.submit(self.delete, chat, c["id"], str(c["message"]))
        elif op == "react":
            self.sends.submit(self.react, chat, c["id"], str(c["message"]), c["emoji"], bool(c.get("on")))
        elif op == "typing":
            self.sends.submit(self.typing, chat, bool(c.get("on")))
        elif op == "attachment":
            self.files.submit(self.picture, chat, str(c["message"]), str(c["attachment"]))


def main():
    emit("hello")
    bridge = Bridge()
    for line in sys.stdin:
        try:
            bridge.command(json.loads(line))
        except Exception:  # noqa: BLE001
            emit("error")
    os._exit(0)  # Webox closed the pipe (switched off, or gone): no thread may keep this alive


if __name__ == "__main__":
    main()
