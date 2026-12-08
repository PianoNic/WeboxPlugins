"""Stand-in for `entrance` (tests only)."""


class TokenError(RuntimeError):
    def __init__(self, error, description=""):
        self.error = error
        super().__init__(f"{error}: {description}")


class LoginFailed(RuntimeError):
    pass


class _Response:
    def __init__(self, status, content):
        self.status_code, self.headers, self.content = status, {}, content

    def json(self):
        import json

        return json.loads(self.content)


class _Client:
    def request(self, method, url, headers=None, follow_redirects=False, **_):
        """Served by the stand-in OutNote (`outnote.web`); a redirect is never followed."""
        assert follow_redirects is False
        import outnote

        return _Response(*outnote.web(method, url, dict(headers or {})))


def http_client():
    return _Client()
