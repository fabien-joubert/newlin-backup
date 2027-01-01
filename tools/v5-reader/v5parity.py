"""Read V5 protection directories and recover individual objects in memory."""

import re
from dataclasses import dataclass
from functools import cache

from v5wire import (
    MAX_OBJECT, RATES, ZERO, Cursor, Invalid, Missing, derive, digest, parse,
    publication_name, record, report, require, signed, uint, unseal,
)


def multiply(a, b):
    result = 0
    while b:
        if b & 1:
            result ^= a
        b >>= 1
        a <<= 1
        if a & 256:
            a ^= 0x11d
    return result


@cache
def products(coefficient):
    return bytes(multiply(coefficient, i) for i in range(256))


def inverse(rows):
    n = len(rows)
    matrix = [bytes(row) + bytes(i == j for j in range(n)) for i, row in enumerate(rows)]
    for col in range(n):
        pivot = next((r for r in range(col, n) if matrix[r][col]), None)
        require(pivot is not None, "singular recovery matrix")
        matrix[col], matrix[pivot] = matrix[pivot], matrix[col]
        scale = products(matrix[col][col]).index(1)
        matrix[col] = matrix[col].translate(products(scale))
        for i, row in enumerate(matrix):
            if i != col and row[col]:
                delta = matrix[col].translate(products(row[col]))
                matrix[i] = bytes(x ^ y for x, y in zip(row, delta))
    return [row[n:] for row in matrix]


@cache
def generator(n, m):
    vandermonde = []
    for i in range(n + m):
        row = [1]
        for _ in range(1, n):
            row.append(multiply(row[-1], i))
        vandermonde.append(row)
    transform = inverse(vandermonde[:n])
    result = []
    for row in vandermonde:
        value = 0
        for coefficient, source in zip(row, transform):
            value ^= uint(source.translate(products(coefficient)))
        result.append(value.to_bytes(n, "big"))
    return result


@dataclass(frozen=True)
class Member:
    name: str
    checksum: bytes
    size: int

    def read(self, disk):
        data = disk.get(self.name, self.size)
        require(len(data) == self.size and digest(data) == self.checksum,
                f"damaged {self.name}")
        return data


def member(cursor, seq):
    name = cursor.take(cursor.byte()).decode("ascii", "replace")
    require(re.fullmatch(r"c[0-9a-f]{16}|[gop][0-9a-f]{64}", name),
            "invalid protection member name")
    if name.startswith("c"):
        require(1 <= int(name[1:], 16) <= seq, "invalid protected publication")
    checksum = cursor.take(32)
    if name.startswith("o"):
        require(name[1:] == checksum.hex(), "wrong index ID in protection catalog")
    size = uint(cursor.take(4))
    require(1 <= size <= MAX_OBJECT, "invalid protected object size")
    return Member(name, checksum, size)


def groups(raw, seq, rate):
    require(1 <= len(raw) <= 256 * 1024, "invalid protection group stream")
    cursor = Cursor(raw)
    while cursor:
        n, m = cursor.byte(), cursor.byte()
        require(1 <= n <= 20 and (n * rate + 99) // 100 <= m <= (n + 4) // 5,
                "invalid protection group dimensions")
        units = []
        width = 0
        packs = None
        for _ in range(n):
            count = cursor.byte()
            require(1 <= count <= 8, "invalid protection unit count")
            unit = [member(cursor, seq) for _ in range(count)]
            if packs is None:
                packs = unit[0].name.startswith("p")
            require(all(item.name.startswith("p") == packs for item in unit)
                    and (not packs or count == 1), "mixed protection group")
            size = sum(item.size for item in unit)
            require(size <= MAX_OBJECT, "oversized protection unit")
            width = max(width, size)
            units.append(unit)
        checks = []
        for _ in range(m):
            checksum = cursor.take(32)
            checks.append([Member("y" + checksum.hex(), checksum, width)])
        yield units, checks, width


def recover_unit(disk, units, checks, width, wanted):
    # First authenticate all positions. Reread only the selected inputs so that
    # a group of twenty large packs need not be held in memory at once.
    survivors = []
    positions = units + checks
    for index, unit in enumerate(positions):
        try:
            for item in unit:
                item.read(disk)
        except Invalid as exc:
            report(f"Lost parity group position {index} ({exc})")
        else:
            survivors.append(index)
    n = len(units)
    require(len(survivors) >= n, f"insufficient parity ({len(survivors)} of {n} needed)")
    generator_rows = generator(n, len(checks))
    selected = survivors[:n]
    weights = inverse([generator_rows[i] for i in selected])[wanted]
    # Integers are used as long XOR vectors with implicit right zero padding.
    result = 0
    for index, weight in zip(selected, weights):
        if weight:
            chunk = b"".join(item.read(disk) for item in positions[index])
            result ^= int.from_bytes(chunk.translate(products(weight)), "little")
    recovered = result.to_bytes(width, "little")
    offset = 0
    objects = {}
    for item in units[wanted]:
        data = recovered[offset:offset + item.size]
        require(len(data) == item.size and digest(data) == item.checksum,
                f"reconstructed digest mismatch for {item.name}")
        objects[item.name] = data
        offset += item.size
    require(not any(recovered[offset:]), "nonzero recovery padding")
    return objects


class Protection:
    def __init__(self, disk, public, view, sequences):
        self.disk = disk
        self.public = public
        self.page_key = derive(view, b"PRTYPG01")
        self.id_key = derive(view, b"PRTYID01")
        self.sequences = sorted(sequences, reverse=True)
        self.verified = {}

    def directories(self, seq):
        tried = set()
        for rate in RATES:
            for copy in range(5):
                name = f"q{seq:016x}{rate:046x}{copy:02x}"
                try:
                    body = signed(self.disk.get(name), self.public)
                    position, level, codec, tail = parse(body, 44, None, 1, None, 32)
                    public, number, pin = parse(position, 1, 32, 8, 32)
                    require(public == self.public and uint(number) == seq
                            and level[0] == rate and codec == b"rs8-v1" and tail != ZERO,
                            "invalid protection directory binding")
                    require(self.verified.get(seq, pin) == pin, "different journal position")
                except Missing:
                    continue
                except Invalid as exc:
                    report(f"Rejected {name} ({exc})")
                    continue
                if body not in tried:
                    tried.add(body)
                    yield rate, pin, tail

    def page(self, page_id):
        aad = record(46, self.public, page_id)
        for copy in range(5):
            locator = digest(record(45, page_id, bytes([copy])))
            name = "k" + locator.hex()
            try:
                raw = self.disk.get(name, 262272)
                plain = unseal(self.page_key, aad, raw)
                require(digest(plain, self.id_key) == page_id, "wrong parity page ID")
                return parse(plain, 47, 32, None)
            except Invalid as exc:
                report(f"Rejected {name} ({exc})")
        raise Invalid("no readable protection catalog page copy")

    def find(self, seq, rate, pin, tail, name, expected):
        pages, names = set(), set()
        found = None
        own = publication_name(seq)
        while tail != ZERO:
            require(tail not in pages, "protection catalog cycle")
            pages.add(tail)
            tail, raw = self.page(tail)
            for units, checks, width in groups(raw, seq, rate):
                for i, unit in enumerate(units):
                    for item in unit:
                        require(item.name not in names, "overlapping protection descriptors")
                        names.add(item.name)
                        if item.name == own:
                            require(item.checksum == pin, "inconsistent protection pin")
                        if item.name == name:
                            require(expected is None or item.checksum == expected,
                                    "object does not match the requested digest")
                            found = units, checks, width, i
        require(own in names, "protection catalog omits its own publication")
        require(found is not None, "object outside this protection catalog")
        return found

    def recover(self, name, expected, cause):
        report(f"Trying parity for {name} ({cause})")
        minimum = int(name[1:], 16) if name.startswith("c") else 1
        for seq in self.sequences:
            if seq < minimum:
                break
            # The journal is authenticated backwards. Only the exact head may
            # need to bootstrap its digest from the signed directory itself.
            if seq not in self.verified and name != publication_name(seq):
                continue
            for rate, pin, tail in self.directories(seq):
                try:
                    target = self.find(seq, rate, pin, tail, name, expected)
                    data = recover_unit(self.disk, *target)[name]
                except Invalid as exc:
                    report(f"Parity at publication {seq} ({rate}%) failed ({exc})")
                    continue
                report(f"Reconstructed {name} in memory at publication {seq} ({rate}%)")
                return data
        raise Invalid(f"cannot recover {name} ({cause})")
