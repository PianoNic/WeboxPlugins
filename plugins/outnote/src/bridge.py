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

import queue  # noqa: E402
import re  # noqa: E402
import webbrowser  # noqa: E402
from concurrent.futures import ThreadPoolExecutor  # noqa: E402
from datetime import datetime  # noqa: E402
from html import escape, unescape  # noqa: E402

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


def html_of(message):
    """The message's HTML as Webox's reader takes it: emoji and pictures become text, attachment stubs go."""
    body = message.get("body") or {}
    content = body.get("content") or ""
    if body.get("contentType") != "html":
        return ""

    def alt(m):
        a = re.search(r'\balt="([^"]*)"', m.group(0))
        return a.group(1) if a and a.group(1) else ("" if m.group(0).lower().startswith("<emoji") else "[picture]")

    content = re.sub(r"<(?:img|emoji)\b[^>]*>(?:</emoji>)?", alt, content, flags=re.I)
    return re.sub(r"<attachment\b[^>]*>.*?</attachment>", "", content, flags=re.I | re.S)


def sender_of(message):
    f = message.get("from") or {}
    return f.get("user") or f.get("application") or {}


class Bridge:
    def __init__(self):
        self.note = None
        self.me = None
        self.live = None
        # Sends have a queue of their own, in order: a throttled read must not hold them up.
        self.reads, self.sends = ThreadPoolExecutor(1), ThreadPoolExecutor(1)
        self.not_before = 0.0
        self.chats = []  # [{"id", "title", "direct", "unread"}], newest first
        self.loaded = {}  # chat -> messages asked for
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

    def convert(self, m):
        if m.get("messageType") != "message" or m.get("deletedDateTime"):
            return None
        who = sender_of(m)
        text, html = outnote.message_text(m), html_of(m)
        for a in m.get("attachments") or []:
            if a.get("name"):
                label = f"[file: {a['name']}]"
                text += ("\n" if text else "") + label
                html += f"<p>{escape(label)}</p>" if html else ""
        edited = bool(((m.get("_native") or {}).get("properties") or {}).get("edittime") or m.get("lastEditedDateTime"))
        return {
            "id": str(m.get("id")), "author": who.get("displayName") or "", "author_id": who.get("id") or "",
            "text": text or unescape(re.sub(r"<[^>]+>", "", html)), "html": html, "mine": bool(self.me) and who.get("id") == self.me,
            "published_ms": iso_ms(m.get("createdDateTime")), "edited": edited,
        }

    def load(self, chat, top):
        got = self.ask(self.note.chat_messages, chat, top)
        self.loaded[chat] = top
        start = len(got) < top or top >= PAGES_MAX
        call("chats.messages", space=chat, messages=[x for x in map(self.convert, got) if x], replace=True, start=start)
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

    def send(self, chat, send_id, text):
        try:
            message = self.ask(self.note.send_chat_message, chat, text)
        except Exception as e:  # noqa: BLE001
            t, n = problem(e)
            emit("sent", id=send_id, text=t, n=n)
            return
        emit("sent", id=send_id)
        shown = self.convert(message or {})
        if shown:
            shown["mine"] = True
            call("chats.messages", space=chat, messages=[shown])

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
        elif event.kind == "message_deleted" and event.chat_id in self.loaded:
            call("chats.messages", space=event.chat_id, messages=[], remove=[str(event.message.get("id"))])
        elif event.kind in ("message", "message_updated"):
            shown = self.convert(event.message)
            if shown and event.chat_id in self.loaded:
                shown["mine"] = shown["mine"] or event.from_me
                call("chats.messages", space=event.chat_id, messages=[shown])
            if event.kind == "message" and shown:
                self.bump(event.chat_id, event.from_me)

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
            if op == "send":
                emit("sent", id=c["id"], text="Not signed in to Microsoft Teams.", n=0)
        elif op == "opened":
            self.read(self.load, chat, max(PAGE, self.loaded.get(chat, 0)))
        elif op == "read":
            self.read(self.mark_read, chat)
        elif op == "older":
            self.read(self.older, chat)
        elif op == "send":
            self.sends.submit(self.send, chat, c["id"], c["text"])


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
