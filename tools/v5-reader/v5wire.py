"""V5 primitive encodings, authentication and local read-only storage."""

import errno
import os
import re
import stat
import sys
from hashlib import blake2b

from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_decrypt
from nacl.exceptions import CryptoError
from nacl.signing import VerifyKey


MAX_OBJECT = 16 << 20
MAX_SEQUENCE = (1 << 64) - 1
ZERO = bytes(32)
RATES = (20, 15, 10, 5)


class Invalid(ValueError):
    """Invalid or damaged data."""


class Missing(Invalid):
    """Confirmed absent object."""


def require(condition, message):
    if not condition:
        raise Invalid(message)


def report(message):
    print(message, file=sys.stderr)


def digest(value, key=b""):
    return blake2b(value, key=key, digest_size=32).digest()


def derive(parent, context):
    return blake2b(key=parent, digest_size=32, salt=b"\x01", person=context).digest()


def unseal(key, aad, sealed):
    require(len(sealed) >= 40, "truncated ciphertext")
    try:
        return crypto_aead_xchacha20poly1305_ietf_decrypt(sealed[24:], aad, sealed[:24], key)
    except CryptoError as exc:
        raise Invalid("ciphertext authentication failed") from exc


def signed(raw, public_key):
    body, signature = parse(raw, 2, None, 64)
    try:
        VerifyKey(public_key).verify(body, signature)
    except CryptoError as exc:
        raise Invalid("invalid publication or protection signature") from exc
    return body


def uint(value):
    return int.from_bytes(value, "big")


def u64(n):
    return n.to_bytes(8, "big")


def header(major, value):
    if value < 24:
        return bytes([major << 5 | value])
    width = 1 if value < 256 else 2 if value < 65536 else 4
    return bytes([major << 5 | (23 + width.bit_length())]) + value.to_bytes(width, "big")


def record(kind, *fields):
    prefix = header(4, len(fields) + 2) + b"\x05" + header(0, kind)
    return prefix + b"".join(header(2, len(field)) + field for field in fields)


class Cursor:
    def __init__(self, value):
        self.data = value
        self.pos = 0

    def __bool__(self):
        return self.pos < len(self.data)

    def take(self, width):
        end = self.pos + width
        require(end <= len(self.data), "truncated field")
        value = self.data[self.pos:end]
        self.pos = end
        return value

    def byte(self):
        return self.take(1)[0]

    def header(self, major):
        lead = self.byte()
        code = lead & 31
        require(lead >> 5 == major and code <= 26, "unsupported CBOR header")
        if code < 24:
            return code
        value = uint(self.take(1 << (code - 24)))
        require(value >= (24, 256, 65536)[code - 24], "overlong CBOR header")
        return value


def parse(raw, kind, *widths):
    """Parse an exact record. None denotes a variable-width byte string."""
    require(len(raw) <= MAX_OBJECT, "oversized record")
    cursor = Cursor(raw)
    require(cursor.header(4) == len(widths) + 2 and cursor.header(0) == 5
            and cursor.header(0) == kind, f"expected V5 record {kind}")
    fields = []
    for expected in widths:
        width = cursor.header(2)
        require(expected is None or expected == width, f"wrong field width in record {kind}")
        fields.append(cursor.take(width))
    require(not cursor, f"trailing data in record {kind}")
    return fields


def publication_name(seq):
    return f"c{seq:016x}"


def linked(info):
    return stat.S_ISLNK(info.st_mode) or bool(
        getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    )


def directory(path):
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode) and not linked(info), f"unsafe directory {path}")


class Disk:
    def __init__(self, path):
        directory(path)
        self.root = path.resolve(strict=True)

    def discover(self):
        head = 1
        protected = set()
        # Inspect actual shard names, including non-hex names. Probing just
        # 00..ff misses misplaced candidates and case aliases on some disks.
        with os.scandir(self.root) as shards:
            for shard in shards:
                if len(shard.name) != 2:
                    continue
                info = shard.stat(follow_symlinks=False)
                require(not linked(info), f"unsafe shard {shard.name!r}")
                if not stat.S_ISDIR(info.st_mode):
                    continue
                with os.scandir(shard.path) as entries:
                    for entry in entries:
                        name = entry.name
                        if not name.startswith(("c", "q", "C", "Q")):
                            continue
                        require(re.fullmatch("c[0-9a-f]{16}|q[0-9a-f]{64}", name)
                                and name[-2:] == shard.name,
                                f"invalid or misplaced journal or protection name {entry.path!r}")
                        info = entry.stat(follow_symlinks=False)
                        require(stat.S_ISREG(info.st_mode) and not linked(info),
                                f"unsafe journal or protection object {entry.path!r}")
                        seq = int(name[1:17], 16)
                        require(seq > 0, f"zero sequence in {name}")
                        if name.startswith("c"):
                            head = max(head, seq)
                        else:
                            require(int(name[17:-2], 16) in RATES and int(name[-2:], 16) <= 4,
                                    f"invalid protection rate or copy number in {name}")
                            protected.add(seq)
        return head, protected

    def get(self, name, maximum=MAX_OBJECT):
        """Keep permission and transport errors distinct from local erasures."""
        shard = self.root / name[-2:]
        path = shard / name
        try:
            directory(shard)
            info = path.lstat()
            if linked(info) or not stat.S_ISREG(info.st_mode):
                raise OSError(f"unsafe source object {name}")
            require(0 < info.st_size <= maximum, f"invalid length of {name}")
            with path.open("rb") as stream:
                raw = stream.read(info.st_size + 1)
            require(len(raw) == info.st_size, f"short or changing object {name}")
            return raw
        except FileNotFoundError as exc:
            raise Missing(f"missing {name}") from exc
        except OSError as exc:
            if exc.errno == errno.EIO or getattr(exc, "winerror", None) in (23, 30, 1117):
                raise Invalid(f"unreadable {name}") from exc
            raise
