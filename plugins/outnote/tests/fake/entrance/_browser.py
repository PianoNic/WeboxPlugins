"""Stand-in for `entrance._browser` (tests only): what the browser sign-in does with its two hooks."""
from urllib.parse import parse_qsl, urlsplit

from . import LoginFailed


def browser_login(authorize_url, open_browser=None, prompt=None, **_):
    open_browser(authorize_url)
    pasted = prompt("Paste the URL here: ")
    params = dict(parse_qsl(urlsplit(pasted).query))
    if params.get("error"):
        raise LoginFailed(f"Sign-in failed: {params['error']}: {params.get('error_description', '')}")
    if not params.get("code"):
        raise LoginFailed("No authorization code in what came back from the browser.")
    return {"code": params["code"]}
