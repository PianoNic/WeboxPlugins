"""Stand-in for `wreq.blocking` (tests only). Like the real one, its own DNS resolver (hickory) binds a UDP socket on all
addresses at a random port for each lookup, unless it is told to use the system's."""
import random
import socket


class Client:
    def __init__(self, dns_options=None, **_):
        self.system_dns = bool(dns_options and dns_options.system_dns)

    def websocket(self, url, **_):
        if not self.system_dns:
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
                s.bind(("0.0.0.0", random.randint(1024, 65535)))
        return url
