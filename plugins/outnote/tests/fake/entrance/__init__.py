"""Stand-in for `entrance` (tests only)."""


class TokenError(RuntimeError):
    def __init__(self, error, description=""):
        self.error = error
        super().__init__(f"{error}: {description}")


class LoginFailed(RuntimeError):
    pass
