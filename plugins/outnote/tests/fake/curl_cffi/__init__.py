"""Stand-in for `curl_cffi` (tests only)."""
from enum import IntEnum


class CurlOpt(IntEnum):
    RESOLVE = 10203
    DNS_SERVERS = 10211
    DNS_LOCAL_IP4 = 10222
    DNS_LOCAL_IP6 = 10223
