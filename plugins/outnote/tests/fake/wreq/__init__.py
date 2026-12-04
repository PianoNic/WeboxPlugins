"""Stand-in for `wreq` (tests only)."""


class DnsOptions:
    def __init__(self, system_dns=False):
        self.system_dns = system_dns
