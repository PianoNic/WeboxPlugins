"""Stand-in for `curl_cffi.requests` (tests only). Like the real one, curl's own resolver (c-ares) binds a UDP socket on the
address it is held to, all of them unless told otherwise, and asks there; held to the loopback address it finds nothing, so the
host's addresses must have been given."""
import socket
from urllib.parse import urlsplit

from . import CurlOpt


class Session:
    def __init__(self, **_):
        self.curl_options = {}

    def request(self, method, url, **_):
        local = self.curl_options.get(CurlOpt.DNS_LOCAL_IP4, b"0.0.0.0").decode()
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.bind((local, 0))
        host = urlsplit(url).hostname
        if local == "127.0.0.1" and not any(r.split(":")[0] == host for r in self.curl_options.get(CurlOpt.RESOLVE, [])):
            raise OSError(f"Could not resolve host: {host}")
        return method

    def post(self, url, **kwargs):
        return self.request(method="POST", url=url, **kwargs)
