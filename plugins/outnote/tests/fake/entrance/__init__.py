"""Stand-in for `entrance` (tests only)."""


class TokenError(RuntimeError):
    def __init__(self, error, description=""):
        self.error = error
        super().__init__(error)


class DeviceCodeError(TokenError):
    pass
