"""Independent, read-only V5 owner snapshot reader for local repositories."""

import argparse
import json
import os
import re
import sys
import tempfile
import unicodedata
from hashlib import blake2b
from pathlib import Path

import zstandard as zstd

from v5store import Repository
from v5wire import directory, linked, parse, report, require, uint


MAX_BLOCK = 4 << 20
DEVICE = re.compile(r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³]", re.I | re.ASCII)


def tree_path(name):
    parts = name.split("/")
    require(len(parts) <= 256, "too many path components")
    for item in parts:
        require(1 <= len(item.encode("utf-8")) <= 255 and not item.endswith((".", " ")),
                "unsafe path component")
        require(not any(c in '\\:*?"<>|' or unicodedata.category(c) == "Cc" for c in item),
                "forbidden path character")
        require(not DEVICE.fullmatch(item.partition(".")[0].rstrip()), "reserved device name")
    return Path(*parts)


def decode(raw, extent):
    codec, length, payload = parse(raw, 10, 1, 8, None)
    require(1 <= extent <= MAX_BLOCK and uint(length) == extent and len(payload) <= MAX_BLOCK,
            "invalid block bounds")
    if codec[0] == 0:
        require(len(payload) == extent, "raw block length mismatch")
        return payload
    require(codec[0] == 1, "unknown block codec")
    require(payload.startswith(b"\x28\xb5\x2f\xfd"), "missing Zstandard frame")
    frame = zstd.get_frame_parameters(payload)
    require(frame.dict_id == 0 and frame.window_size <= MAX_BLOCK
            and frame.content_size in (extent, zstd.CONTENTSIZE_UNKNOWN),
            "invalid Zstandard frame parameters")
    data = zstd.ZstdDecompressor(max_window_size=MAX_BLOCK).decompress(
        payload, max_output_size=extent, allow_extra_data=False
    )
    require(len(data) == extent, "decoded block length mismatch")
    return data


def blocks(repo, rows, depth, start, limit):
    require(depth <= 8 and len(rows) <= 512 * 120 and len(rows) % 120 == 0,
            "invalid reference table")
    if not rows:
        require(depth == 0 and start == limit == 0, "missing references")
    cursor = start
    for pos in range(0, len(rows), 120):
        end = uint(rows[pos:pos + 8])
        capability = rows[pos + 8:pos + 120]
        require(cursor < end <= limit, "invalid reference end")
        if depth:
            page = repo.segment(capability, 11)
            yield from blocks(repo, page, depth - 1, cursor, end)
        else:
            require(end - cursor <= MAX_BLOCK, "oversized leaf extent")
            yield decode(repo.segment(capability, 7), end - cursor)
        cursor = end
    require(cursor == limit, "incomplete reference coverage")


def content(repo, rows, depth, length, checksum, stream):
    hasher = blake2b(digest_size=32)
    emitted = 0
    for data in blocks(repo, rows, depth, 0, length):
        hasher.update(data)
        emitted += len(data)
        require(stream.write(data) == len(data), "short output write")
    require(emitted == length and hasher.digest() == checksum, "file length or digest mismatch")
    if stream is not None:
        stream.flush()


def set_time(path, timestamp):
    info = path.lstat()
    require(not linked(info), "unsafe target for modification time")
    os.utime(path, ns=(info.st_atime_ns, timestamp))
    actual = path.lstat().st_mtime_ns
    # Some filesystems clamp times silently. Allow normal clock rounding,
    # including filesystems with two-second modification time resolution.
    require(abs(actual - timestamp) < 2_000_000_000, "unrepresentable modification time")


def extract(repo, snapshot, stage):
    if snapshot.kind == 2:
        with (stage / "streams.json").open("x", encoding="utf-8", newline="\n") as out:
            out.write("[\n")
            extract_entries(repo, snapshot, stage, out)
            out.write("\n]\n")
    else:
        extract_entries(repo, snapshot, stage, None)


def extract_entries(repo, snapshot, stage, index):
    names, directories = set(), {}
    for ordinal, version in enumerate(snapshot.versions, 1):
        raw = repo.manifest(version)
        metadata, context, size, checksum, depth, rows = parse(raw, 9, None, None, 8, 32, 1, None)
        require(len(metadata) <= 32768, "oversized application metadata")
        owner, descriptor = parse(context, 40, 32, None)
        require(owner == snapshot.identifier, "wrong snapshot membership")
        kind, encoded, stamp = parse(descriptor, 41, 1, None, None)
        require(1 <= len(encoded) <= 4096 and b"\0" not in encoded, "invalid member name")
        name, length = encoded.decode("utf-8"), uint(size)
        require(name not in names, "repeated member name")
        names.add(name)
        if snapshot.kind == 2:
            require(kind[0] == 3 and not stamp, "invalid stream descriptor")
            filename = f"{ordinal:08d}.bin"
            path = stage / filename
            entry = dict(ordinal=ordinal, file=filename, name=name,
                         metadata_hex=metadata.hex(), length=length)
            if ordinal > 1:
                index.write(",\n")
            json.dump(entry, index, ensure_ascii=False)
        else:
            require(kind[0] in (1, 2) and len(stamp) == 16, "invalid tree descriptor")
            path = stage / tree_path(name)
            parent = name.rpartition("/")[0]
            require(not parent or parent in directories, "missing or out-of-order parent")
            directory(path.parent)
            timestamp = int.from_bytes(stamp, "big", signed=True)
            if kind[0] == 1:
                require(length == 0, "nonempty directory")
                content(repo, rows, depth[0], length, checksum, None)
                path.mkdir(mode=0o700)
                directories[name] = (path, timestamp)
                continue
        with path.open("xb") as stream:
            content(repo, rows, depth[0], length, checksum, stream)
        if snapshot.kind == 1:
            set_time(path, timestamp)
    for path, timestamp in reversed(directories.values()):
        set_time(path, timestamp)


def prepare_destination(repo, destination):
    path = destination.absolute()
    require(".." not in path.parts, "use a destination without '..'")
    for parent in reversed(path.parents):
        try:
            directory(parent)
        except FileNotFoundError:
            break
    resolved = path.resolve()
    require(not resolved.is_relative_to(repo.disk.root) and not repo.disk.root.is_relative_to(resolved),
            "destination must be separate from repository")
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    try:
        directory(path)
    except FileNotFoundError:
        pass
    else:
        require(not any(path.iterdir()), "destination must be empty")
    return path


def restore(repo, identifier, destination):
    snapshots = repo.catalog(identifier)
    snapshot = snapshots.get(uint(identifier[:8]))
    require(snapshot is not None and snapshot.identifier == identifier, "unknown snapshot ID")
    dest = prepare_destination(repo, destination)
    # Stage beside the destination, on the same filesystem. No unverified entry
    # is installed even when a later manifest, timestamp or final flush fails.
    with tempfile.TemporaryDirectory(dir=dest.parent, prefix=".v5-") as tmp:
        stage = Path(tmp)
        extract(repo, snapshot, stage)
        try:
            directory(dest)
        except FileNotFoundError:
            stage.rename(dest)
        else:
            require(not any(dest.iterdir()), "destination is no longer empty")
            if os.name == "nt":
                # Windows cannot replace an empty directory. Its rename operation
                # refuses a preexisting target, including case-folding collisions.
                for path in list(stage.iterdir()):
                    path.rename(dest / path.name)
            else:
                stage.rename(dest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path)
    parser.add_argument("--key-file", required=True, type=Path, help="raw 32-byte owner seed")
    actions = parser.add_subparsers(dest="action", required=True)
    actions.add_parser("list", help="print the authenticated snapshot catalog as JSON")
    restore_cmd = actions.add_parser("restore", help="restore one complete snapshot")
    restore_cmd.add_argument("snapshot_hex")
    restore_cmd.add_argument("dest", type=Path)
    args = parser.parse_args()
    with args.key_file.open("rb") as stream:
        seed = stream.read(33)
    require(len(seed) == 32, "owner key must be exactly 32 raw bytes")
    repo = Repository(args.repo, seed)
    del seed
    if args.action == "list":
        print(json.dumps([entry.summary() for entry in repo.catalog().values()]))
    else:
        require(re.fullmatch("[0-9a-fA-F]{64}", args.snapshot_hex), "expected a 64-digit snapshot ID")
        restore(repo, bytes.fromhex(args.snapshot_hex), args.dest)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, OverflowError, zstd.ZstdError) as error:
        report(f"V5 read failed ({error})")
        sys.exit(1)
