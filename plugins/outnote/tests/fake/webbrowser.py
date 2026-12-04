"""Stand-in for `webbrowser` (tests only): opens nothing, notes the address in browser.txt."""
import builtins


def open(url):  # noqa: A001 - the stdlib's name
    with builtins.open("browser.txt", "w", encoding="utf-8") as f:
        f.write(url)
    return True
