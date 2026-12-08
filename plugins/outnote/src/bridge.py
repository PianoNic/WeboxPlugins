# The bridge between the OutNote plugin and the OutNote library (https://github.com/PianoNic/OutNote): JSON lines on stdin
# (commands) and stdout (what to show). Runs frozen (one executable with OutNote and its dependencies, see frozen/) or as
# `python -E -P -X utf8 -u -c <loader>` (child.rs `LOADER`: this file comes as the first line of stdin), in the plugin's data folder; ends when stdin does. Nothing is written but OutNote's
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
    from entrance import LoginFailed, TokenError, http_client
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
from urllib.parse import quote, urlsplit  # noqa: E402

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
# Where pictures come from, as Teams' own clients load them (and Schuly's Microsoft service, which this follows):
# - "graph": an image pasted into a message, as Graph has it (`/chats/{id}/messages/{id}/hostedContents/{id}/$value`), with the
#   Graph sign-in;
# - "ams": the same as Teams' chat service has it, in its media store (AMS, `https://<region>.asm.skype.com/v1/objects/<id>/views/
#   imgo`, now also `*.asyncgw.teams.microsoft.com`), with the chat service's token (`Authorization: skype_token <token>`); a
#   message may name only the object (`<img itemtype=".../AMSImage" itemid="<id>">`), which is then asked for at the media store
#   Teams' sign-in names;
# - "public": a GIF from Teams' GIF tab (Giphy, Tenor) or a picture of Teams' own static content, at exactly these hosts, asked
#   for with no sign-in at all;
# - "file": a picture shared as a file (OneDrive / SharePoint): Graph's drive item behind the link (`/shares/u!<link>/driveItem`)
#   gives a short-lived download address, at SharePoint or OneDrive only, asked for with no sign-in.
# Nothing else is ever fetched: the sign-in must not go to another host, and no redirect is followed.
GRAPH_HOST = "graph.microsoft.com"
AMS_SUFFIXES = (".asm.skype.com", ".asyncgw.teams.microsoft.com")
PUBLIC_HOSTS = frozenset({"media.giphy.com", "media0.giphy.com", "media1.giphy.com", "media2.giphy.com", "media3.giphy.com",
                          "media4.giphy.com", "i.giphy.com", "media.tenor.com", "media1.tenor.com", "c.tenor.com",
                          "statics.teams.cdn.office.net"})
FILE_SUFFIXES = (".sharepoint.com", ".files.1drv.com")
HOSTED_PATH = re.compile(r"/(?:v1\.0|beta)/chats/([^/]+)/messages/([^/]+)/hostedContents/([^/?#]+)/\$value")
AMS_PATH = re.compile(r"/v1/objects/[A-Za-z0-9_-]{1,120}/views/[A-Za-z0-9_]{1,40}")
AMS_ID = re.compile(r"[A-Za-z0-9_-]{1,120}")
IMAGE_NAME = re.compile(r".+\.(?:png|jpe?g|gif|webp)", re.I)
AUTHZ = "https://teams.microsoft.com/api/authsvc/v1.0/authz"  # Teams' sign-in: the chat service's token and addresses
SKYPE_SCOPE = "https://api.spaces.skype.com/.default"
PICTURE_MAX = 16 << 20  # bytes of a picture handed to Webox
AVATAR_MAX = 1 << 20  # bytes of a chat's or person's picture
AVATAR_PX = 64  # the size of a person's photo asked of Graph
AVATAR_AGAIN = 6 * 3600  # seconds before a chat's or person's picture is looked up again
REMEMBERED = 5000  # pictures and messages kept to answer `attachment` and `reply`
FETCH_TIMEOUT = 30


def _tag_attr(tag, name):
    a = re.search(rf'\b{name}="([^"]*)"', tag, flags=re.I)
    return unescape(a.group(1)) if a else ""


def _plain_https(url):
    """The parts of `url` if it is a plain https address (no user, the default port, nothing URL parsers disagree on), else None."""
    if not isinstance(url, str) or len(url) > 8000 or any(c == "\\" or c.isspace() or ord(c) < 32 for c in url):
        return None
    try:
        u = urlsplit(url)
        if u.scheme != "https" or u.username or u.password or u.port not in (None, 443) or not u.hostname:
            return None
    except ValueError:
        return None
    return u


def picture_of(src):
    """Where a picture of a message is, as ("graph" | "ams" | "public", address), or None for anywhere else (never fetched)."""
    u = _plain_https(src)
    if not u:
        return None
    host = u.hostname.lower()
    if host == GRAPH_HOST and HOSTED_PATH.fullmatch(u.path):
        return "graph", src
    if host.endswith(AMS_SUFFIXES) and AMS_PATH.fullmatch(u.path):
        return "ams", src
    if host in PUBLIC_HOSTS:
        return "public", src
    return None


def file_download(url):
    """Whether `url` is a download address Graph hands out for a shared file (SharePoint, personal OneDrive)."""
    u = _plain_https(url)
    return bool(u) and u.hostname.lower().endswith(FILE_SUFFIXES)


def image_type(data):
    """PNG, JPEG, GIF or WebP from the first bytes; None for anything else (never handed over as a picture)."""
    for magic, mime in ((b"\x89PNG", "image/png"), (b"\xff\xd8\xff", "image/jpeg"), (b"GIF8", "image/gif")):
        if data.startswith(magic):
            return mime
    return "image/webp" if data[:4] == b"RIFF" and data[8:12] == b"WEBP" else None


def share_id(url):
    """Graph's id of a sharing link (`/shares/{id}`)."""
    return "u!" + base64.urlsafe_b64encode(url.encode()).decode().rstrip("=")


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
    services (and Teams' GIFs) become attachments [((kind, address), width, height)], other pictures their alt text or
    "[picture]", attachment stubs go. A picture named only by its media store object gets the address ("ams-id", object)."""
    body = message.get("body") or {}
    content = body.get("content") or ""
    if body.get("contentType") != "html":
        return "", []
    pictures = []

    def img(m):
        tag = m.group(0)
        if tag.lower().startswith("<emoji") or "schema.skype.com/emoji" in _tag_attr(tag, "itemtype").lower():
            return _tag_attr(tag, "alt")
        where = picture_of(_tag_attr(tag, "src"))
        item = _tag_attr(tag, "itemid")
        if not where and _tag_attr(tag, "itemtype").lower().endswith("schema.skype.com/amsimage") and AMS_ID.fullmatch(item):
            where = "ams-id", item
        if where:
            px = lambda k: int(_tag_attr(tag, k)) if _tag_attr(tag, k).isdigit() else 0  # noqa: E731
            pictures.append((where, px("width"), px("height")))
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


# What the bridge itself writes into chats (system rows, the links of recordings and cards), in the person's language: the
# plugin sends its table (`strings`) at the start and when the language changes.
STRINGS = {}


def tr(en):
    return STRINGS.get(en) or en


TEAMS = "Microsoft Teams"  # the author of what Teams itself or an app without a name posts
APP = "app:"  # the `author_id` of an app: its avatar is the plugin's app picture, never a person's photo
SKIP = {}  # a Teams event that is shown as nothing
CARD = "application/vnd.microsoft.card."
CARD_LINES = 200  # lines taken from one card


def _xml(content, tag):
    """The text of the first `<tag>` element (unescaped), or ""."""
    m = re.search(rf"<{tag}\b[^>]*>(.*?)</{tag}>", content, flags=re.I | re.S)
    return unescape(re.sub(r"<[^>]+>", "", m.group(1))).strip() if m else ""


def _names(content, block):
    """The people an event names: the `<friendlyName>`s in its `<block>`s (`detailedtargetinfo`)."""
    found = re.findall(rf"<{block}\b[^>]*>(.*?)</{block}>", content, flags=re.I | re.S)
    return [n for n in (_xml(b, "friendlyName") for b in found) if n]


def seconds(iso):
    """An ISO 8601 duration ("PT1H2M3.5S", Graph's `callDuration`) in seconds; None for anything else."""
    m = re.fullmatch(r"P(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+(?:\.\d+)?)S)?)?", iso or "")
    if not m or not any(m.groups()):
        return None
    d, h, mi, s = m.groups()
    return int(d or 0) * 86400 + int(h or 0) * 3600 + int(mi or 0) * 60 + float(s or 0)


def length(secs):
    """A call's length: "40 s", "45 min", "1 h 5 min"."""
    secs = int(round(secs))
    if secs < 60:
        return tr("{n} s").replace("{n}", str(secs))
    minutes = (secs + 30) // 60
    if minutes < 60:
        return tr("{n} min").replace("{n}", str(minutes))
    return tr("{h} h {m} min").replace("{h}", str(minutes // 60)).replace("{m}", str(minutes % 60))


def call_row(kind, meeting, secs=None):
    """A call or meeting that started, ended (with its length) or was missed, as a system row."""
    if kind == "started":
        return {"system": "call", "text": tr("Meeting started.") if meeting else tr("Call started.")}
    if kind == "ended":
        if secs:
            text = tr("Meeting ended · {duration}") if meeting else tr("Call ended · {duration}")
            return {"system": "call", "text": text.replace("{duration}", length(secs))}
        return {"system": "call", "text": tr("Meeting ended.") if meeting else tr("Call ended.")}
    if kind == "missed":
        return {"system": "missed_call", "text": tr("Missed call.")}
    return SKIP


def people_row(kind, names):
    """People added to the chat or gone from it, as a system row."""
    who = ", ".join(names)
    if kind == "join":
        return {"system": "join", "text": tr("Joined the chat: {names}").replace("{names}", who) if who else tr("Someone joined the chat.")}
    return {"system": "leave", "text": tr("Left the chat: {names}").replace("{names}", who) if who else tr("Someone left the chat.")}


def renamed_row(title):
    if not title:
        return SKIP
    return {"system": "rename", "text": tr("The chat was renamed to “{title}”.").replace("{title}", title)}


def link_card(icon, title, links, lines=()):
    """A small card: the title in bold, lines of text, then each link on its own line (`links`: [(label, address)], only plain
    https addresses become links). As {"text", "html"}: never words run together."""
    html, text = [], []
    if title:
        html.append(f"<p>{icon} <b>{escape(title)}</b></p>" if icon else f"<p><b>{escape(title)}</b></p>")
        text.append(f"{icon} {title}" if icon else title)
    for line in lines:
        html.append(f"<p>{escape(line)}</p>")
        text.append(line)
    for label, url in links:
        if _plain_https(url):
            html.append(f'<p><a href="{escape(url)}">{escape(label)}</a></p>')
            text.append(f"{label}: {url}")
    return {"text": "\n".join(text), "html": "".join(html)}


def recording(title, status, url, meeting):
    """A meeting's or call's recording: a card with its title and a separate link to play it; one that failed or is still
    being made, a system row."""
    status = (status or "").lower()
    if status in ("failure", "failed", "error"):
        return {"system": "call", "text": tr("The recording failed.")}
    if not _plain_https(url):
        return {"system": "call", "text": tr("Recording started.")} if status in ("initial", "started", "chunkfinished", "") else SKIP
    title = title or (tr("Meeting recording") if meeting else tr("Call recording"))
    return link_card("\U0001f3a5", title, [("▶ " + tr("Play recording"), url)])


def card_parts(card, lines, links, depth=0):
    """The text of a card (an adaptive card, or a hero / thumbnail card), each part a line of its own, and its links."""
    if depth > 30 or len(lines) >= CARD_LINES:
        return
    if isinstance(card, list):
        for x in card:
            card_parts(x, lines, links, depth + 1)
        return
    if not isinstance(card, dict):
        return

    def add(text):
        text = re.sub(r"\s+", " ", str(text or "")).strip()
        if text and len(lines) < CARD_LINES:
            lines.append(text)

    kind = str(card.get("type") or "")
    if kind == "TextBlock":
        add(card.get("text"))
    elif kind == "RichTextBlock":
        add(" ".join(str(i.get("text") or "") if isinstance(i, dict) else str(i) for i in card.get("inlines") or []))
    elif kind == "FactSet":
        for f in card.get("facts") or []:
            if isinstance(f, dict):
                add(f"{f.get('title') or ''}: {f.get('value') or ''}".strip(": "))
    elif kind in ("Action.OpenUrl", "openUrl"):
        links.append((str(card.get("title") or card.get("url") or card.get("value") or ""), str(card.get("url") or card.get("value") or "")))
    elif not kind or kind == "AdaptiveCard":
        for key in ("title", "subtitle", "text"):  # hero and thumbnail cards
            if isinstance(card.get(key), str):
                add(card[key])
    for key in ("body", "items", "columns", "card", "content", "actions", "buttons"):
        if key in card and not (key == "content" and isinstance(card[key], str)):
            card_parts(card[key], lines, links, depth + 1)


def cards_of(message):
    """The cards of a message: Graph's card attachments, or the chat service's `<Swift b64="...">` (a card message)."""
    cards = []
    for a in message.get("attachments") or []:
        if str(a.get("contentType") or "").startswith(CARD):
            cards.append(_json(a.get("content")))
    native = message.get("_native") or {}
    swift = re.search(r'<Swift\b[^>]*\bb64="([^"]*)"', native.get("content") or "", flags=re.I)
    if swift:
        try:
            data = json.loads(base64.b64decode(swift.group(1) + "==", validate=False))
            cards += [x.get("content") for x in (data.get("attachments") or []) if isinstance(x, dict)]
        except (ValueError, AttributeError):
            pass
    return [c for c in cards if isinstance(c, dict)]


def uri_object(content, meeting):
    """A `<URIObject>` (recordings, transcripts and other media Teams posts): a card with its title and its link."""
    tag = re.search(r"<URIObject\b[^>]*>", content, flags=re.I)
    kind = _tag_attr(tag.group(0), "type") if tag else ""
    title = _xml(content, "Title")
    a = re.search(r"<a\b[^>]*>", content, flags=re.I)
    url = _tag_attr(a.group(0), "href") if a else ""
    if "callrecording" in kind.lower():
        status = re.search(r"<RecordingStatus\b[^>]*>", content, flags=re.I)
        video = re.search(r'<item\b[^>]*type="onedriveForBusinessVideo"[^>]*>', content, flags=re.I)
        url = url if _plain_https(url) else (_tag_attr(video.group(0), "uri") if video else "")
        return recording(title, _tag_attr(status.group(0), "status") if status else "", url, meeting)
    if "transcript" in kind.lower():
        return link_card("\U0001f4dd", title or tr("Transcript"), [(tr("Open transcript"), url)])
    name = title or (_tag_attr(re.search(r"<OriginalName\b[^>]*>", content, flags=re.I).group(0), "v") if "<OriginalName" in content else "")
    return link_card("", name, [(tr("Open"), url)]) if name or _plain_https(url) else SKIP


def teams_event(m, meeting=False):
    """What Teams posts by itself rather than a person's text: calls and meetings (started, ended with their length, missed),
    recordings and transcripts, people joining and leaving, a new chat name, cards. {"system", "text"} for a system row,
    {"text", "html"} for a message shown in their place, SKIP for one shown as nothing, None for an ordinary message.
    From the chat service's own message (`_native`: `messagetype` and its XML) or Graph's `eventDetail`."""
    native = m.get("_native") or {}
    kind = str(native.get("messagetype") or "")
    content = native.get("content") or ((m.get("body") or {}).get("content") or "")
    if kind == "Event/Call" or (kind.startswith("Event/") and "<partlist" in content):
        part = re.search(r"<partlist\b[^>]*>", content, flags=re.I)
        durations = [float(x) for x in re.findall(r"<duration>\s*(\d+(?:\.\d+)?)\s*</duration>", content, flags=re.I)]
        return call_row(_tag_attr(part.group(0), "type").lower() if part else "", meeting, max(durations, default=0))
    if kind.startswith("ThreadActivity/"):
        what = kind.split("/", 1)[1].lower()
        if what in ("addmember", "memberjoined"):
            return people_row("join", _names(content, "detailedtargetinfo"))
        if what in ("deletemember", "memberleft"):
            return people_row("leave", _names(content, "detailedtargetinfo"))
        if what == "topicupdate":
            return renamed_row(_xml(content, "value"))
        return SKIP
    if "<URIObject" in content and (kind.startswith("RichText/Media_") or not kind):
        if kind == "RichText/Media_Card" or "<Swift" in content:
            return card_message(m, own=False)
        return uri_object(content, meeting)
    detail = m.get("eventDetail") or {}
    which = str(detail.get("@odata.type") or "").rsplit(".", 1)[-1]
    people = [((x or {}).get("displayName") or "") for x in detail.get("members") or []]
    if which == "callStartedEventMessageDetail":
        return call_row("started", meeting)
    if which == "callEndedEventMessageDetail":
        return call_row("ended", meeting, seconds(detail.get("callDuration")))
    if which == "callRecordingEventMessageDetail":
        return recording(detail.get("callRecordingDisplayName"), detail.get("callRecordingStatus"), detail.get("callRecordingUrl"), meeting)
    if which == "callTranscriptEventMessageDetail":
        return {"system": "call", "text": tr("A transcript is available.")}
    if which in ("membersAddedEventMessageDetail", "membersJoinedEventMessageDetail"):
        return people_row("join", [p for p in people if p])
    if which in ("membersDeletedEventMessageDetail", "membersLeftEventMessageDetail"):
        return people_row("leave", [p for p in people if p])
    if which == "chatRenamedEventMessageDetail":
        return renamed_row(detail.get("chatDisplayName"))
    if m.get("messageType") == "message" and cards_of(m):
        return card_message(m)
    return None


def card_message(m, own=True):
    """A message with cards (a bot's, an app's): its own text (unless it is the card's XML), then each card's text and links, a
    part on each line."""
    html, _ = html_of(m) if own else ("", [])
    own = text_of(m) if own else ""
    lines, links = [], []
    card_parts(cards_of(m), lines, links)
    card = link_card("", "", [(label or url, url) for label, url in links], lines)
    if not card["text"] and not own:
        return SKIP
    return {"text": "\n".join(x for x in (own, card["text"]) if x), "html": (html if own else "") + card["html"]}


def from_live(resource, chat):
    """A chat service message that OutNote's live connection does not turn into a message (`Event/*`, `ThreadActivity/*`), in
    the shape `teams_event` reads."""
    return {"id": resource.get("id"), "messageType": "systemEventMessage", "chatId": chat,
            "createdDateTime": resource.get("originalarrivaltime") or resource.get("composetime"), "from": None,
            "body": {"contentType": "html", "content": resource.get("content") or ""}, "_native": resource}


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
        self.pictures = {}  # (chat, message, attachment) -> where it is: (kind, address)
        self.faces = {}  # chat or person -> when its picture was last looked up (`chats.avatar`)
        self.avatars = False  # Webox takes `chats.avatar`
        self.app_picture = b""  # the picture of apps' messages (PNG), from the plugin
        self.session = None  # Teams' chat service: {"token", "service", "ams", "until"}
        self.photos = ThreadPoolExecutor(2)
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

    @staticmethod
    def strings(table):
        """The plugin's translations for what the bridge writes itself (`tr`)."""
        STRINGS.clear()
        if isinstance(table, dict):
            STRINGS.update({k: v for k, v in table.items() if isinstance(k, str) and isinstance(v, str)})

    # --- sign-in --------------------------------------------------------------
    def start(self, signin, avatars=False, app_picture="", strings=None):
        self.avatars = avatars
        try:
            self.app_picture = base64.b64decode(app_picture or "", validate=True)
        except ValueError:
            self.app_picture = b""
        self.strings(strings)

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
            direct = c.get("chatType") == "oneOnOne"
            out.append({"id": c["id"], "title": self.title(c), "direct": direct, "unread": unread})
            if direct:
                other = next((m.get("userId") for m in c.get("members") or [] if m.get("userId") and m.get("userId") != self.me), None)
                if other:
                    self.face("space", c["id"], lambda u=other: self.user_photo(u))
            elif c.get("chatType") == "group":
                self.face("space", c["id"], lambda chat=c["id"]: self.chat_picture(chat))
        self.chats = out
        self.show_chats()
        self.status()

    def show_chats(self):
        call("chats.spaces", label="Teams", spaces=self.chats)

    def convert(self, m, chat=None):
        """A Teams message as Webox's external chats take it (docs/plugins.md, "External chats"); None for what is no message.
        Remembers what it gave, and where the pictures are."""
        event = teams_event(m, meeting=bool(chat) and "meeting_" in chat)
        if event is SKIP or (m.get("messageType") != "message" and event is None):
            return None
        who = sender_of(m)
        mid = str(m.get("id"))
        shown = {
            "id": mid, "author": who.get("displayName") or "", "author_id": who.get("id") or "",
            "mine": bool(self.me) and who.get("id") == self.me, "published_ms": iso_ms(m.get("createdDateTime")),
        }
        # Posted by Teams itself or an app, not a person: under the app's name (or Teams'), with the app's picture.
        app = (m.get("from") or {}).get("application")
        if app or not who or (event is not None and not shown["author"]):
            shown |= {"author": shown["author"] or TEAMS, "author_id": APP + ((app or {}).get("id") or "teams"), "mine": False}
        if m.get("deletedDateTime"):
            return {**shown, "text": "", "html": "", "edited": False, "deleted": True}
        if event and "system" in event:
            shown |= {"text": event["text"], "html": "", "edited": False, "system": event["system"]}
            self.remember(chat, mid, shown)
            return shown
        html, pictures = html_of(m)
        text = text_of(m)
        if event:
            html, text, pictures = event["html"], event["text"], []
        files = []
        for a in m.get("attachments") or []:
            name = a.get("name") or ""
            if a.get("contentType") == "reference" and IMAGE_NAME.fullmatch(name) and _plain_https(a.get("contentUrl")):
                files.append((("file", a["contentUrl"]), name))  # a picture shared as a file: shown
            elif name:
                label = f"[file: {name}]"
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
        if (pictures or files) and chat:
            shown["attachments"] = []
            given = [(f"p{i}", where, "Image", w, h) for i, (where, w, h) in enumerate(pictures)]
            given += [(f"f{i}", where, name, 0, 0) for i, (where, name) in enumerate(files)]
            for aid, where, name, w, h in given[:20]:
                if len(self.pictures) >= REMEMBERED:
                    self.pictures.clear()
                self.pictures[(chat, mid, aid)] = where
                shown["attachments"].append({"id": aid, "kind": "image", "name": name, "width": w, "height": h})
        self.remember(chat, mid, shown)
        return shown

    def remember(self, chat, mid, shown):
        if chat:
            if len(self.shown) >= REMEMBERED:
                self.shown.clear()
            self.shown[(chat, mid)] = shown

    def look_up(self, author):
        """The picture of a message's author: an app's is the plugin's app picture, a person's their Teams photo."""
        if author.startswith(APP):
            self.face("person", author, lambda: self.app_picture)
        elif author and author != self.me:
            self.face("person", author, lambda u=author: self.user_photo(u))

    def load(self, chat, top):
        got = self.ask(self.note.chat_messages, chat, top)
        self.loaded[chat] = top
        start = len(got) < top or top >= PAGES_MAX
        shown = [x for x in (self.convert(m, chat) for m in got) if x]
        call("chats.messages", space=chat, messages=shown, replace=True, start=start)
        for person in {x["author_id"] for x in shown if not x.get("system")}:
            self.look_up(person)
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

    # --- pictures -------------------------------------------------------------
    def teams(self, fresh=False):
        """Teams' chat service: its token, its address and its media store's (from Teams' own sign-in, `authz`), kept until
        shortly before they expire."""
        if fresh or not self.session or self.session["until"] < time.monotonic():
            j = self.ask(self.note.request, "POST", AUTHZ, scope=SKYPE_SCOPE)
            tokens, region = j.get("tokens") or {}, j.get("regionGtms") or {}
            ams = _plain_https(region.get("amsV2") or region.get("ams") or "")
            self.session = {"token": tokens["skypeToken"], "service": (region.get("chatService") or "").rstrip("/"),
                            "ams": f"https://{ams.hostname}" if ams and ams.hostname.lower().endswith(AMS_SUFFIXES) else "",
                            "until": time.monotonic() + max(60, int(tokens.get("expiresIn") or 3600) - 120)}
        return self.session

    def download(self, url, cap, headers=None):
        """The bytes at `url`, at most `cap` of them; None for anything but a 200. No redirect is followed."""
        r = http_client().request("GET", url, headers=headers or {}, timeout=FETCH_TIMEOUT, follow_redirects=False)
        if r.status_code == 401:
            raise PermissionError
        if r.status_code != 200 or int(r.headers.get("Content-Length") or 0) > cap or len(r.content) > cap:
            return None
        return r.content

    def from_ams(self, url, cap):
        """A picture in Teams' media store, with the chat service's token; a token it no longer takes is replaced once."""
        for fresh in (False, True):
            try:
                return self.download(url, cap, {"Authorization": f"skype_token {self.teams(fresh)['token']}"})
            except PermissionError:
                continue
        return None

    def fetch(self, where, cap=PICTURE_MAX):
        """A picture's bytes from where `picture_of` (or a shared file) says it is; None when it is not there, too large or not a
        PNG, JPEG, GIF or WebP picture."""
        kind, address = where
        if kind == "graph":
            c, m, h = HOSTED_PATH.fullmatch(urlsplit(address).path).groups()
            data = self.ask(self.note.get, f"chats/{c}/messages/{m}/hostedContents/{h}/$value", raw="bytes")
        elif kind == "ams" and picture_of(address) == ("ams", address):
            data = self.from_ams(address, cap)
        elif kind == "ams-id" and AMS_ID.fullmatch(address):
            base = self.teams()["ams"]
            data = self.from_ams(f"{base}/v1/objects/{address}/views/imgo", cap) if base else None
        elif kind == "public" and picture_of(address) == ("public", address):
            data = self.download(address, cap)
        elif kind == "file":
            item = self.ask(self.note.get, f"shares/{share_id(address)}/driveItem")
            link = (item or {}).get("@microsoft.graph.downloadUrl")
            if (item or {}).get("folder") is not None or int((item or {}).get("size") or 0) > cap or not file_download(link):
                return None
            data = self.download(link, cap)
        else:
            return None
        return data if data and len(data) <= cap and image_type(data) else None

    def picture(self, chat, message_id, att):
        """A picture's bytes for Webox, fetched by the bridge (the sign-in never leaves it)."""
        where = self.pictures.get((chat, message_id, att))
        if not where:
            call("chats.attachment", space=chat, message=message_id, attachment=att, error="unknown")
            return
        try:
            data = self.fetch(where)
        except Exception:  # noqa: BLE001
            data = None
        if not data:
            call("chats.attachment", space=chat, message=message_id, attachment=att, error="failed")
            return
        call("chats.attachment", space=chat, message=message_id, attachment=att, data=base64.b64encode(data).decode("ascii"))

    def face(self, kind, key, look):
        """Looks up the picture of a chat (`kind` "space") or person ("person") at most every AVATAR_AGAIN seconds, on the
        pictures' threads, and gives it to Webox (`chats.avatar`) when there is one."""
        if not self.avatars or time.monotonic() - self.faces.get((kind, key), -AVATAR_AGAIN) < AVATAR_AGAIN:
            return
        if len(self.faces) >= REMEMBERED:
            self.faces.clear()
        self.faces[(kind, key)] = time.monotonic()

        def job():
            try:
                data = look()
            except Exception:  # noqa: BLE001 - no picture: initials
                return
            if data and len(data) <= AVATAR_MAX and image_type(data):
                call("chats.avatar", **{kind: key, "data": base64.b64encode(data).decode("ascii")})

        self.photos.submit(job)

    def user_photo(self, user):
        """A person's profile photo from Graph, small when Graph has that size; None without one."""
        if not re.fullmatch(r"[A-Za-z0-9._@-]{1,120}", user):
            return None
        for path in (f"users/{user}/photos/{AVATAR_PX}x{AVATAR_PX}/$value", f"users/{user}/photo/$value"):
            try:
                return self.ask(self.note.get, path, raw="bytes")
            except GraphError as e:
                if e.status not in (400, 404):
                    raise
        return None

    def chat_picture(self, chat):
        """A group chat's own picture: Graph has none; Teams' chat service names it (`threadProperties.picture`,
        "URL@<address in the media store>")."""
        s = self.teams()
        if not s["service"].startswith("https://"):
            return None
        url = f"{s['service']}/v1/users/ME/conversations/{quote(chat, safe='')}?view=msnp24Equivalent"
        r = http_client().request("GET", url, headers={"Authentication": f"skypetoken={s['token']}"}, timeout=FETCH_TIMEOUT, follow_redirects=False)
        if r.status_code != 200:
            return None
        picture = ((r.json().get("threadProperties") or {}).get("picture") or "")
        where = picture_of(picture[4:]) if picture.startswith("URL@") else None
        return self.from_ams(where[1], AVATAR_MAX) if where and where[0] == "ams" else None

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
        elif event.kind == "other":
            # Calls, meetings, people joining and leaving: OutNote passes them on only as they came.
            raw = getattr(event, "raw", None)
            raw = raw if isinstance(raw, dict) else {}
            resource = raw.get("resource") if isinstance(raw.get("resource"), dict) else {}
            if raw.get("resourceType") in ("NewMessage", "MessageUpdate") and str(resource.get("messagetype") or "").startswith(("Event/", "ThreadActivity/")):
                shown = self.convert(from_live(resource, event.chat_id), event.chat_id)
                if shown and event.chat_id in self.loaded:
                    call("chats.messages", space=event.chat_id, messages=[shown])
        elif event.kind in ("message", "message_updated", "message_deleted"):
            shown = self.convert(event.message, event.chat_id)
            if shown and event.chat_id in self.loaded:
                shown["mine"] = shown["mine"] or event.from_me
                call("chats.messages", space=event.chat_id, messages=[shown])
            if event.kind == "message" and shown:
                self.bump(event.chat_id, event.from_me)
                if not shown.get("system"):
                    self.look_up(shown["author_id"])
                if not event.from_me and not shown["mine"] and not shown.get("system") and any(c["id"] == event.chat_id for c in self.chats):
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
            self.start(bool(c.get("signin")), bool(c.get("avatars")), str(c.get("app_picture") or ""), c.get("strings"))
        elif op == "strings":
            self.strings(c.get("strings"))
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
