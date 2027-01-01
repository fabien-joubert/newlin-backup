"""Write a synthetic V5 stream snapshot in Python and exercise Newlin 0.8.1 on it."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from secrets import token_bytes

from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_encrypt
from nacl.signing import SigningKey

from check import SPEC, record_fields, require
from interop import ROOT, exercise, export, inventory

sys.path.insert(0, str(ROOT / "tools/v5-reader"))
from v5store import Repository
from v5wire import ZERO, derive, digest, parse, record as encode, signed, u64, unseal
from v5parity import generator, products


declared = record_fields(SPEC.read_text(encoding="utf-8"))
exercised = set()


def record(kind, *fields):
    require(len(fields) == declared[kind], f"R{kind} field count")
    exercised.add(kind)
    return encode(kind, *fields)


def seal(key, aad, plain):
    nonce = token_bytes(24)
    return nonce + crypto_aead_xchacha20poly1305_ietf_encrypt(plain, aad, nonce, key)


def sized(value):
    return len(value).to_bytes(2, "big") + value


def location(path):
    """R36 for the local disk used by this probe."""
    root = path.resolve(strict=True)
    info = root.stat()
    if os.name == "nt":
        import ctypes
        volume = ctypes.c_uint32()
        if not ctypes.windll.kernel32.GetVolumeInformationW(
                str(root.anchor), None, 0, ctypes.byref(volume), None, None, None, 0):
            raise ctypes.WinError()
        path = str(root)
        if not path.startswith("\\\\?\\"):
            path = "\\\\?\\UNC\\" + path[2:] if path.startswith("\\\\") else "\\\\?\\" + path
        return digest(record(36, path.encode("utf-8", "surrogatepass"),
                             u64(volume.value), u64(info.st_ino)))
    return digest(record(36, os.fsencode(root), u64(info.st_dev), u64(info.st_ino)))


def create(work):
    """Emit immutable objects from the field register, independently of the publisher."""
    store = work / "probe"
    seed = token_bytes(32)
    (work / "test-key").write_bytes(seed)
    signer = SigningKey(derive(seed, b"SIGKEY01"))
    public = bytes(signer.verify_key)
    view = derive(seed, b"VIEWKEY2")

    def put(name, raw):
        path = store / name[-2:] / name
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as file:
            file.write(raw)

    def signed(body):
        return record(2, body, signer.sign(body).signature)

    def commit(n, prior, directory):
        header = record(4, public, u64(n), prior, digest(b""))
        private = seal(derive(view, b"ROOTKEY1"), header, record(14, directory, b""))
        raw = signed(record(3, header, private))
        put(f"c{n:016x}", raw)
        return digest(raw)

    def index(number, rows):
        if not rows:
            return record(37, b"", b"")
        items = b"".join(k + sized(v) for k, v in sorted(rows.items()))
        raw = seal(derive(view, b"INDEX002"), record(12, public, bytes([number])),
                   record(13, b"\0", items))
        page = digest(raw)
        put("o" + page.hex(), raw)
        return record(37, b"\0" + page, page)

    genesis = commit(1, ZERO, b"")
    snapshot = u64(2) + token_bytes(24)
    pack_id, pack = token_bytes(32), bytearray()

    def segment(kind, plain):
        key = token_bytes(32)
        raw = seal(key, record(kind, public), plain)
        cap = digest(raw) + pack_id + u64(len(pack)) + u64(len(raw)) + key
        pack.extend(raw)
        return cap

    # Use distinct manifests and the same reference page and block. The page
    # is intentionally short to exercise validation independently of packing.
    data = b"abc"
    size = u64(len(data))
    block = segment(7, record(10, b"\0", size, data))
    page = segment(11, size + block)
    versions, navigation = {}, {}
    catalog = {u64(0) + u64(2) + bytes(16): record(43, snapshot, b"\2\x0a", u64(17), u64(2))}
    fingerprint = b"\2" + (1).to_bytes(4, "big", signed=True)
    for rank, name in enumerate((b"z", b"a"), 1):
        descriptor = record(41, b"\3", name, b"")
        context = record(40, snapshot, descriptor)
        cap = segment(8, record(9, b"", context, size, digest(data), b"\1", size + page))
        version = pack_id[:4] + cap[4:32]
        versions[version] = cap
        catalog[u64(2) + u64(rank) + bytes(16)] = version
        fingerprint += record(42, descriptor, b"", size, digest(data))
        navigation[b"\0" + name] = record(1001, u64(rank), version, size, descriptor)

    put("p" + pack_id.hex(), pack)
    operation = bytes([77]) * 32
    intent = digest(record(31, public, operation, b"\6", digest(fingerprint)),
                    derive(view, b"IDENTITY"))
    reservation = record(28, public, operation)
    put("r" + digest(reservation, derive(view, b"OPNAMES1")).hex(),
        seal(derive(view, b"PROGRESS"), reservation, intent))
    tables = [versions, {digest(data, derive(view, b"DEDUP001")): block}, {},
              {operation: record(30, intent, snapshot)}, catalog]
    directory = record(5, *(index(i, rows) for i, rows in enumerate(tables)),
                       ZERO + pack_id + digest(pack) + u64(len(pack)))
    pin = record(1, public, u64(2), commit(2, genesis, directory))

    binding = record(1003, pin, snapshot, u64(2), b"\2")
    path_key = derive(view, b"PATHIDX1")
    group_id, group = token_bytes(32), bytearray()

    def nav_page(level, rows):
        raw = seal(path_key, binding, record(1007, bytes([level]), rows))
        link = record(1002, group_id, len(group).to_bytes(4, "big"),
                      len(raw).to_bytes(4, "big"), digest(raw))
        group.extend(raw)
        return link

    children = [sized(record(1008, key, nav_page(0, sized(row))))
                for key, row in sorted(navigation.items())]
    top = nav_page(1, b"".join(children))
    put("j" + group_id.hex(), group)
    locator = digest(record(1004, binding, b"\0"), derive(view, b"PATHLOC1"))
    name = "i" + locator.hex()
    root = seal(path_key, binding, record(1006, b"\1", top))
    put(name, signed(record(1005, name.encode(), b"\0", root)))
    aad = record(1012, digest(pin), snapshot, b"\0\0\1", b"")
    (work / "cursor").write_bytes(seal(derive(view, b"PATHCUR1"), aad, b"\0a"))

    # This fixture fits two groups, with one object per unit and one check
    # per group at 10 percent. Exclude staging and navigation by construction.
    objects = {k: bytes.fromhex(v) for k, v in inventory(store).items() if k[0] in "cop"}
    packs = [k for k in objects if k.startswith("p")]
    metadata = sorted(set(objects) - set(packs), key=lambda k: (-len(objects[k]), k))

    def parity_group(names):
        n = len(names)
        if not 1 <= n <= 10:
            raise ValueError("unexpected group size in the probe")
        raw = bytes([n, 1])
        width = max(len(objects[name]) for name in names)
        check = 0
        for weight, key in zip(generator(n, 1)[n], names):
            data = objects[key]
            raw += bytes([1, len(key)]) + key.encode() + digest(data) + len(data).to_bytes(4, "big")
            check ^= int.from_bytes(data.translate(products(weight)), "little")
        row = check.to_bytes(width, "little")
        put("y" + digest(row).hex(), row)
        return raw + digest(row)

    page = record(47, ZERO, parity_group(packs) + parity_group(metadata))
    tail = digest(page, derive(view, b"PRTYID01"))
    cipher = seal(derive(view, b"PRTYPG01"), record(46, public, tail), page)
    for i in range(5):
        put("k" + digest(record(45, tail, bytes([i]))).hex(), cipher)
        put(f"b{i:016x}", objects["c0000000000000001"])
    root = signed(record(44, pin, b"\x0a", b"rs8-v1", tail))
    for i in range(5):
        put(f"q{2:016x}{10:046x}{i:02x}", root)
    retry = record(48, pin, snapshot, b"\x0a")
    (work / "retry").write_bytes(record(49, retry, digest(retry, derive(seed, b"PRTYRQ01"))))

    # Simulate lost acknowledgement of c2. The external authority still
    # contains c1 and the exact signed bytes of the in-flight c2.
    for subdir in ("anchor", "ticket", "recovered"):
        (work / subdir).mkdir()
    old = record(1, public, u64(1), genesis)
    pending = record(32, location(store), old, objects["c0000000000000002"])
    (work / "anchor/publisher").write_bytes(
        seal(derive(seed, b"ANCHOR02"), b"steady-anchor-v5", pending))
    binding = record(38, pin, location(work / "recovered"), b"\1")
    ticket = seal(derive(view, b"RECVRY02"), b"steady-recovery-v5", binding)
    (work / "ticket/publisher").write_bytes(ticket)
    marker = "r" + digest(digest(ticket)).hex()
    claim = work / "recovered" / marker[-2:] / marker
    claim.parent.mkdir()
    claim.write_bytes(digest(ticket))
    return snapshot


def verify_access_and_operations(work, seed, public, snapshot):
    """Recompute the release's policy, operation bindings and scoped decisions."""
    exercise(work, "0.8.1", "access")
    store = work / "probe"
    repo = Repository(store, seed)
    view = derive(seed, b"VIEWKEY2")

    def get(name):
        return (store / name[-2:] / name).read_bytes()

    def pin(seq):
        return record(1, public, u64(seq), digest(get(f"c{seq:016x}")))

    def lookup(table, key):
        for root in reversed(repo.tables[table]):
            row = next(repo.search(table, root, key), None)
            if row:
                return row[1]
        raise ValueError(f"missing table {table} key")

    def progress(aad):
        name = "r" + digest(aad, derive(view, b"OPNAMES1")).hex()
        return unseal(derive(view, b"PROGRESS"), aad, get(name))

    def operation(domain, params, outcome):
        key = bytes([domain]) * 32
        intent = digest(record(31, public, key, bytes([domain]), params), derive(view, b"IDENTITY"))
        require(progress(record(28, public, key)) == intent, f"domain {domain} reservation")
        require(lookup(3, key) == record(30, intent, outcome), f"domain {domain} outcome")
        return intent

    require(lookup(4, ZERO) == record(50, u64(4), b"\0"), "policy row")
    version = lookup(4, u64(2) + u64(1) + bytes(16))
    single = parse(lookup(3, bytes([1]) * 32), 30, 32, 32)[1]
    intent = operation(1, record(34, digest(b"one"), u64(3), b"m", bytes(4)), single)
    staged = progress(record(29, intent, u64(0), u64(0)))
    require(staged == lookup(1, digest(b"one", derive(view, b"DEDUP001"))), "staged block")
    item = record(33, u64(3), digest(b"two"), b"n")
    batch = operation(2, digest(b"\xff" * 4 + item), digest(u64(1)))
    parent, child = parse(lookup(3, digest(u64(0), batch)), 30, 32, 32)
    require(parent == batch and len(repo.manifest(child)) > 0, "batch child")

    request = (work / "request").read_bytes()
    body, _ = parse(request, 2, None, 64)
    _, actor, target, _ = parse(body, 27, 80, None, None, 32)
    verifier = parse(actor, 20, 32, 1216, 32)[2]
    require(signed(request, verifier) == record(27, pin(7), actor, target, version),
            "delegation signature or scope")
    require(lookup(2, digest(record(26, digest(actor), version))) == b"\1", "mandate")
    operation(3, record(35, actor, version, b"\1"), u64(7) + u64(1) + bytes(16))
    operation(5, request, u64(8) + u64(1) + bytes(16))
    operation(4, actor, u64(9) + bytes(24))

    deliveries = {}
    for n, descriptor, seq in [(31, actor, 7), (32, target, 8)]:
        rid = digest(descriptor)
        require(lookup(2, rid) == u64(1), "last grant ordinal")
        raw = get("g" + digest(record(21, rid, u64(1))).hex())
        _, ct, box = parse(raw, 23, None, 1120, None)
        header = record(22, public, rid, u64(1), u64(seq))
        require(raw == record(23, header, ct, box), "delivery")
        journal = signed(get(f"c{seq:016x}"), public)
        signed_header, private = parse(journal, 3, 114, None)
        require(parse(signed_header, 4, 32, 8, 32, 32)[3] == digest(raw), "decision digest")
        plain = unseal(derive(view, b"ROOTKEY1"), signed_header, private)
        require(parse(plain, 14, None, None)[1] == raw, "private delivery")
        secret = bytes([n]) * 32
        (work / f"kem-{n}").write_bytes(derive(secret, b"READER01") + ct)
        deliveries[n] = (descriptor, secret, record(24, header, ct), box)
    exercise(work, "0.8.1", "kem")
    for n, (descriptor, secret, aad, box) in deliveries.items():
        pk = (work / f"pk-{n}").read_bytes()
        sk = derive(derive(secret, b"DELEGSIG"), b"SIGKEY01")
        require(descriptor == record(20, public, pk, bytes(SigningKey(sk).verify_key)), "recipient")
        shared = (work / f"ss-{n}").read_bytes()
        require(unseal(shared, aad, box) == lookup(0, version), "granted capability")
        if n == 31:
            require(lookup(2, digest(record(25, public, pk))) == b"\1", "revocation")

    scope = digest(record(1010, public, digest(target)))
    scope = digest(record(1011, scope, u64(1), pin(8)))
    aad = record(1012, scope, snapshot, b"\0\0\1", b"")
    cursor = (work / "scope").read_bytes()
    require(unseal(derive(bytes([32]) * 32, b"GRNTCUR1"), aad, cursor) == b"\0z",
            "restricted cursor scope")


def main():
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target", prefix="probe-") as tmp:
        work = Path(tmp)
        identifier = create(work)
        before = inventory(work / "probe")
        export(work, "0.8.1")
        exercise(work, "0.8.1", "probe")
        after = inventory(work / "probe")
        if not before.items() < after.items():
            raise ValueError("the new publication did not preserve the old objects")
        seed = (work / "test-key").read_bytes()
        anchor = unseal(derive(seed, b"ANCHOR02"), b"steady-anchor-v5",
                        (work / "anchor/publisher").read_bytes())
        public = bytes(SigningKey(derive(seed, b"SIGKEY01")).verify_key)
        pin = record(1, public, u64(3), digest(bytes.fromhex(after["c0000000000000003"])))
        if anchor != record(32, location(work / "probe"), pin, b""):
            raise ValueError("wrong acknowledged anchor after append")
        command = [sys.executable, ROOT / "tools/v5-reader/reader.py", work / "probe",
                   "--key-file", work / "test-key"]
        snapshots = json.loads(subprocess.check_output(command + ["list"]))
        if len(snapshots) != 2 or snapshots[0]["id"] != identifier.hex():
            raise ValueError("unexpected snapshot history after the append")
        for i, expected in enumerate(([("z", b"abc"), ("a", b"abc")], [("later", b"def")])):
            dest = work / str(i)
            subprocess.run(command + ["restore", snapshots[i]["id"], dest], check=True)
            entries = json.loads((dest / "streams.json").read_bytes())
            if [(e["name"], (dest / e["file"]).read_bytes()) for e in entries] != expected:
                raise ValueError("wrong restored order or contents")
        verify_access_and_operations(work, seed, public, identifier)
        missing = declared.keys() - exercised
        require(not missing, f"record coverage missing: {missing}")
        print(f"Cross-implementation probe passed for {len(exercised)} registered record kinds.")


if __name__ == "__main__":
    main()
