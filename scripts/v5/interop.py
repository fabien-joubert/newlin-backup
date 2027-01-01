"""Exercise the published V5 writers on disposable synthetic data only."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[2]
VERSIONS = {
    "0.8.0": ("4d4a4b08b9eaa886bba2c65c93e6c59399819d69", "steady_backup"),
    "0.8.1": ("9ee598d4ac18bae2adbab49d3670657dc09ec78d", "newlin"),
}
STAMP = 1_700_000_000_000_000_000


def export(work, version):
    commit, name = VERSIONS[version]
    dest = work / version
    archive = work / (version + ".zip")
    subprocess.run(["git", "archive", "--format=zip", "-o", archive, commit], cwd=ROOT, check=True)
    with zipfile.ZipFile(archive) as source:
        source.extractall(dest)
    test = Path(__file__).with_suffix(".rs").read_text(encoding="utf-8")
    (dest / "tests/v5_history.rs").write_text(
        f"extern crate {name} as implementation;\n" + test, encoding="utf-8"
    )


def exercise(work, version, action):
    env = dict(os.environ, V5_EXPERIMENT=str(work), V5_ACTION=action,
               CARGO_TARGET_DIR=str(ROOT / "target/v5-releases"))
    subprocess.run(["cargo", "test", "--locked", "--test", "v5_history"],
                   env=env, cwd=work / version, check=True)


def inventory(root):
    return {f.name: f.read_bytes().hex() for f in sorted(root.glob("*/*")) if f.is_file()}


def contents(label):
    return (b"archive-" + label.encode() + b"\x00\xff\n") * 193


def prepare(root, label):
    (root / "empty").mkdir(parents=True, exist_ok=True)
    (root / "docs").mkdir(exist_ok=True)
    (root / "docs/report.bin").write_bytes(contents(label))
    (root / "zero").write_bytes(b"")
    (root / "fixed").write_bytes(b"V5\x00")
    for item in root.rglob("*"):
        os.utime(item, ns=(STAMP, STAMP))


def verify(root, label):
    expected = {"empty": None, "docs": None, "docs/report.bin": contents(label),
                "zero": b"", "fixed": b"V5\x00"}
    actual = {}
    for item in root.rglob("*"):
        if item.is_symlink() or item.stat().st_mtime_ns != STAMP:
            raise ValueError(f"unexpected link or timestamp on {item}")
        actual[item.relative_to(root).as_posix()] = None if item.is_dir() else item.read_bytes()
    if actual != expected:
        raise ValueError(f"tree mismatch for {label} at {root}")


def freeze(work, a, b):
    if not a or not a.items() < b.items():
        raise ValueError("the append did not strictly extend the first repository")
    return {"versions": {v: item[0] for v, item in VERSIONS.items()},
            "test_key": (work / "test-key").read_bytes().hex(),
            "a": (work / "a.id").read_bytes().hex(),
            "b": (work / "b.id").read_bytes().hex(),
            "original": a, "additional": {k: v for k, v in b.items() if k not in a}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--save", type=Path, help="new file for the synthetic run, never overwritten")
    args = parser.parse_args()
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target", prefix="history-") as tmp:
        work = Path(tmp)
        for version in VERSIONS:
            export(work, version)
        prepare(work / "input", "A")
        (work / "original").mkdir()
        exercise(work, "0.8.0", "create")
        original = inventory(work / "original")
        exercise(work, "0.8.1", "read-original")
        verify(work / "read-original-a", "A")
        shutil.copytree(work / "original", work / "copy")
        prepare(work / "input", "B")
        exercise(work, "0.8.1", "append")
        copy = inventory(work / "copy")
        exercise(work, "0.8.1", "read-copy")
        verify(work / "read-copy-a", "A")
        verify(work / "read-copy-b", "B")
        if inventory(work / "original") != original or inventory(work / "copy") != copy:
            raise ValueError("read modified the repository")
        result = freeze(work, original, copy)
        raw = (json.dumps(result, indent=2, sort_keys=True) + "\n").encode()
        if args.save:
            with args.save.open("xb") as file:
                file.write(raw)
        print("Restored A, appended B on a copy, restored A and B. Original intact.")
        print("SHA-256", hashlib.sha256(raw).hexdigest())


if __name__ == "__main__":
    main()
