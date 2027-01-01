"""Resolve V5 owner publications, search trees and authenticated pack segments."""

from bisect import bisect_left
from dataclasses import dataclass, field
from functools import lru_cache
from heapq import merge
from itertools import groupby
from operator import itemgetter

from nacl.signing import SigningKey

from v5parity import Protection
from v5wire import (
    MAX_OBJECT, MAX_SEQUENCE, RATES, ZERO, Cursor, Disk, Invalid, Missing, derive,
    digest, parse, publication_name, record, report, require, signed, uint, unseal,
)


def genesis(disk):
    def candidate(name):
        raw = disk.get(name)
        body, _ = parse(raw, 2, None, 64)
        header, _ = parse(body, 3, None, None)
        key, seq, previous, decision = parse(header, 4, 32, 8, 32, 32)
        signed(raw, key)
        require(uint(seq) == 1 and previous == ZERO and decision == digest(b""),
                "invalid genesis header")
        return key, raw

    try:
        return candidate(publication_name(1))
    except Invalid as exc:
        report(f"Trying genesis copies ({exc})")
    result = None
    for copy in range(5):
        try:
            choice = candidate(f"b{copy:016x}")
        except Invalid as exc:
            report(f"Rejected genesis copy {copy} ({exc})")
            continue
        require(result is None or choice == result, "conflicting signed genesis copies")
        result = choice
    require(result is not None, "no authenticated genesis")
    report("Using a verified bootstrap copy of genesis")
    return result


def search_roots(table):
    runs, changes = parse(table, 37, None, None)
    require(len(changes) % 32 == 0 and len(runs) % 33 == 0, "invalid index directory")
    last, count = 21, 0
    roots = []
    for pos in range(0, len(runs), 33):
        level = runs[pos]
        count = count + 1 if level == last else 1
        require(level <= last and count <= 7, "invalid run generation")
        last = level
        roots.append(runs[pos + 1:pos + 33])
    return roots


def validate_delivery(delivery, public, seq):
    header, _, encrypted = parse(delivery, 23, None, 1120, None)
    key, _, ordinal, decision = parse(header, 22, 32, 32, 8, 8)
    size = len(encrypted) - 40
    require(key == public and uint(ordinal) and uint(decision) == seq
            and 112 <= size <= 1024 * 112 and size % 112 == 0, "invalid grant delivery")


def publication(raw, public, seq, root_key):
    header, ciphertext = parse(signed(raw, public), 3, None, None)
    key, number, prior, decision = parse(header, 4, 32, 8, 32, 32)
    require(key == public and uint(number) == seq, "wrong journal identity or sequence")
    state, delivery = parse(unseal(root_key, header, ciphertext), 14, None, None)
    require(digest(delivery) == decision, "wrong delivery digest")
    if seq == 1:
        require(prior == ZERO and not state and not delivery, "invalid genesis")
    if delivery:
        validate_delivery(delivery, public, seq)
    if not state:
        return prior, [[] for _ in range(5)], b""
    *tables, inventory = parse(state, 5, None, None, None, None, None, None)
    return prior, [search_roots(table) for table in tables], inventory


@dataclass
class Snapshot:
    identifier: bytes
    kind: int
    created: int
    count: int
    rate: int
    versions: list[bytes] = field(default_factory=list)

    def summary(self):
        return dict(id=self.identifier.hex(), kind="tree" if self.kind == 1 else "streams",
                    created_unix_seconds=self.created, entry_count=self.count,
                    requested_parity_percent=self.rate)


class Repository:
    def __init__(self, path, seed):
        self.disk = Disk(path)
        self.public, first = genesis(self.disk)
        identity = SigningKey(derive(seed, b"SIGKEY01")).verify_key
        require(bytes(identity) == self.public, "owner key does not match genesis")
        view = derive(seed, b"VIEWKEY2")
        self.index_key = derive(view, b"INDEX002")
        self.page = lru_cache(maxsize=64)(self._page)
        self.pack = lru_cache(maxsize=2)(self._pack)

        # A concurrent publication can appear after its shard was listed.
        # Reopen once, retaining the observed lower bound even on a stale list.
        minimum = 1
        for _ in range(2):
            self.packs = {}
            self.spills = []
            self.visited_spills = set()
            listed, protected = self.disk.discover()
            self.head = max(listed, max(protected, default=0))
            require(self.head >= minimum, "journal listing lost an observed successor")
            self.protection = Protection(self.disk, self.public, view, protected)
            self.journal(first, derive(view, b"ROOTKEY1"))
            if self.head > listed:
                # Even if the missing publication appeared during the read,
                # the higher advertised protection position must verify.
                require(next(self.protection.directories(self.head), None) is not None,
                        "cannot authenticate the advertised protection position")
            if self.head == MAX_SEQUENCE:
                return
            following = self.head + 1
            try:
                self.disk.get(publication_name(following))
            except Missing:
                if next(self.protection.directories(following), None) is None:
                    return
            minimum = following
            report("Observed an unlisted successor, reopening the journal")
        raise Invalid("could not obtain a consistent journal listing")

    def journal(self, first, root_key):
        # Descend from the listed tip to authenticate the exact digest needed
        # for each earlier recovery. No catalog is exposed until genesis agrees.
        expected = None
        for seq in range(self.head, 0, -1):
            name = publication_name(seq)
            try:
                raw = first if seq == 1 else self.disk.get(name)
                checksum = digest(raw)
                require(expected is None or checksum == expected, f"broken journal at {name}")
                previous, tables, inventory = publication(raw, self.public, seq, root_key)
            except Invalid as exc:
                if seq == 1:
                    raise
                raw = self.protection.recover(name, expected, exc)
                checksum = digest(raw)
                require(expected is None or checksum == expected, f"wrong recovered {name}")
                previous, tables, inventory = publication(raw, self.public, seq, root_key)
            self.protection.verified[seq] = checksum
            if seq == self.head:
                self.tables = tables
            if inventory:
                self.inventory(inventory)
            expected = previous

    def inventory(self, raw):
        require(104 <= len(raw) <= 65608 and (len(raw) - 32) % 72 == 0,
                "invalid pack inventory")
        cursor = Cursor(raw)
        previous = cursor.take(32)
        if previous != ZERO:
            self.spills.append(previous)
        while cursor:
            pack_id, checksum, size = cursor.take(32), cursor.take(32), uint(cursor.take(8))
            require(1 <= size <= MAX_OBJECT, "invalid pack size")
            require(self.packs.setdefault(pack_id, (checksum, size)) == (checksum, size),
                    "conflicting pack descriptors")

    def authenticated(self, name, checksum, maximum, exact=False):
        try:
            raw = self.disk.get(name, maximum)
            require((not exact or len(raw) == maximum) and digest(raw) == checksum,
                    f"length or digest mismatch for {name}")
        except Invalid as exc:
            raw = self.protection.recover(name, checksum, exc)
            require(len(raw) <= maximum and (not exact or len(raw) == maximum)
                    and digest(raw) == checksum, f"invalid reconstruction of {name}")
        return raw

    def _pack(self, pack_id):
        while pack_id not in self.packs and self.spills:
            page_id = self.spills.pop()
            require(page_id not in self.visited_spills, "cycle in pack inventory")
            self.visited_spills.add(page_id)
            self.inventory(self.authenticated("o" + page_id.hex(), page_id, 65608))
        require(pack_id in self.packs, "pack absent from publication inventories")
        checksum, size = self.packs[pack_id]
        return self.authenticated("p" + pack_id.hex(), checksum, size, exact=True)

    def segment(self, capability, kind):
        require(len(capability) == 112, "invalid segment capability")
        offset, size = uint(capability[64:72]), uint(capability[72:80])
        require(40 <= size and offset + size <= MAX_OBJECT, "invalid segment extent")
        pack = self.pack(capability[32:64])
        data = pack[offset:offset + size]
        require(len(data) == size and digest(data) == capability[:32],
                "segment length or digest mismatch")
        return unseal(capability[80:], record(kind, self.public), data)

    def _page(self, table, page_id):
        data = self.authenticated("o" + page_id.hex(), page_id, 65536)
        plain = unseal(self.index_key, record(12, self.public, bytes([table])), data)
        height, raw = parse(plain, 13, 1, None)
        require(height[0] <= 15 and 0 < len(raw) <= 65408, "invalid search page")
        cursor = Cursor(raw)
        rows = []
        while cursor:
            key, size = cursor.take(32), uint(cursor.take(2))
            require(1 <= size <= 4096 and (not height[0] or size == 32),
                    "invalid search row length")
            require(not rows or rows[-1][0] < key, "unordered search page")
            rows.append((key, cursor.take(size)))
        return height[0], rows

    def search(self, table, page_id, key=None, height=None, lower=None, upper=None):
        actual, rows = self.page(table, page_id)
        require(height is None or actual == height, "wrong search page height")
        require(upper is None or rows[-1][0] == upper, "wrong child upper bound")
        require(lower is None or rows[0][0] > lower, "overlapping child key ranges")
        if key is not None:
            pos = bisect_left(rows, (key,))
            if pos == len(rows):
                return
            if pos:
                lower = rows[pos - 1][0]
            rows = rows[pos:pos + 1]
        if not actual:
            if key is None or rows[0][0] == key:
                yield from rows
            return
        for maximum, child in rows:
            yield from self.search(table, child, key, actual - 1, lower, maximum)
            lower = maximum

    def manifest(self, version):
        for root in reversed(self.tables[0]):
            match = next(self.search(0, root, version), None)
            if match:
                capability = match[1]
                require(len(capability) == 112 and version == capability[32:36] + capability[4:32],
                        "version and capability disagree")
                return self.segment(capability, 8)
        raise Invalid(f"missing version {version.hex()}")

    def catalog_rows(self):
        # merge is stable, so the first entry at each key is the newest.
        runs = [self.search(4, root) for root in reversed(self.tables[4])]
        by_key = itemgetter(0)
        for key, rows in groupby(merge(*runs, key=by_key), by_key):
            yield key, next(rows)[1]

    def catalog(self, selected=None):
        snapshots, counts = {}, {}
        for key, value in self.catalog_rows():
            require(key[16:] == bytes(16), "invalid catalog key")
            seq, ordinal = uint(key[:8]), uint(key[8:16])
            if not seq and not ordinal:
                number, level = parse(value, 50, 8, 1)
                require(2 <= uint(number) <= self.head and level[0] in (0, *RATES),
                        "invalid parity policy")
            elif not seq:
                identifier, flags, created, count = parse(value, 43, 32, None, 8, 8)
                require(2 <= ordinal <= self.head and uint(identifier[:8]) == ordinal,
                        "invalid snapshot ID")
                require(len(flags) in (1, 2) and flags[0] in (1, 2)
                        and (len(flags) == 1 or flags[1] in RATES), "invalid snapshot flags")
                require(flags[0] == 1 or uint(count), "empty streams snapshot")
                snapshots[ordinal] = Snapshot(identifier, flags[0], uint(created), uint(count),
                                              flags[1] if len(flags) == 2 else 0)
                counts[ordinal] = 0
            else:
                require(seq in snapshots and ordinal == counts[seq] + 1 and len(value) == 32,
                        "unmatched or noncontiguous catalog member")
                counts[seq] = ordinal
                if snapshots[seq].identifier == selected:
                    snapshots[seq].versions.append(value)
        for seq, snapshot in snapshots.items():
            require(counts[seq] == snapshot.count, "snapshot member count mismatch")
        return snapshots
