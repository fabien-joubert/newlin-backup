"""Black-box conformance checks. No import of the implementation under test."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from interop import ROOT, VERSIONS, inventory, verify

FIXTURES = ROOT / "tests/fixtures"
READER = ROOT / "tools/v5-reader/reader.py"


class Restores(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
        self.key = self.work / "synthetic.key"
        self.store = self.work / "store"
        self.store.mkdir()
        self.out = self.work / "restored"
        self.history = json.loads((FIXTURES / "v5-history.json").read_bytes())
        self.assertEqual(self.history["versions"], {k: v[0] for k, v in VERSIONS.items()})
        self.key.write_bytes(bytes.fromhex(self.history["test_key"]))
        self.a, self.b = self.history["a"], self.history["b"]

    def populate(self, objects):
        for name, encoded in objects.items():
            path = self.store / name[-2:] / name
            path.parent.mkdir(exist_ok=True)
            with path.open("xb") as file:
                file.write(bytes.fromhex(encoded))

    def both(self):
        self.populate(self.history["original"])
        self.populate(self.history["additional"])

    def invoke(self, *args, success=True):
        before = inventory(self.store)
        result = subprocess.run(
            [sys.executable, READER, self.store, "--key-file", self.key, *args],
            capture_output=True, text=True, timeout=60, cwd=self.work,
        )
        self.assertEqual(inventory(self.store), before)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        return result

    def ids(self):
        return [s["id"] for s in json.loads(self.invoke("list").stdout)]

    def test_published_releases(self):
        self.populate(self.history["original"])
        self.assertEqual(self.ids(), [self.a])
        self.invoke("restore", self.a, self.work / "original-a")
        verify(self.work / "original-a", "A")
        self.populate(self.history["additional"])
        self.assertEqual(self.ids(), [self.a, self.b])
        for identifier, label in ((self.a, "A"), (self.b, "B")):
            self.invoke("restore", identifier, self.work / label)
            verify(self.work / label, label)

    def test_catalog_without_navigation(self):
        self.both()
        for path in self.store.glob("*/[ij]*"):
            path.unlink()
        self.invoke("restore", self.b, self.out)
        verify(self.out, "B")

    def test_interrupted_publication_and_pending_parity(self):
        # Replay the frozen append at three different points. Each invocation
        # opens a fresh process. Old protection covers A only.
        self.populate(self.history["original"])
        added = self.history["additional"]

        def publish(kinds):
            self.populate({k: v for k, v in added.items() if k[0] in kinds})

        publish("po")
        self.assertEqual(self.ids(), [self.a])
        self.invoke("restore", self.b, self.out, success=False)
        publish("c")
        self.assertEqual(self.ids(), [self.a, self.b])
        self.invoke("restore", self.b, self.out)
        verify(self.out, "B")

        publish("yk")
        name = next(k for k in added if k.startswith("p"))
        (self.store / name[-2:] / name).unlink()
        recovered = self.work / "recovered"
        self.invoke("restore", self.b, recovered, success=False)
        self.assertFalse(recovered.exists())
        publish("q")
        self.assertEqual(self.ids(), [self.a, self.b])
        self.assertIn("Reconstructed", self.invoke("restore", self.b, recovered).stderr)
        verify(recovered, "B")

    def test_bad_key_or_wrong_snapshot_suffix(self):
        self.both()
        false_id = self.a[:16] + self.b[16:]
        self.invoke("restore", false_id, self.out, success=False)
        self.key.write_bytes(bytes(32))
        self.invoke("list", success=False)
        self.assertFalse(self.out.exists())

    def test_recover_missing_genesis_and_tip(self):
        self.both()
        for path in self.store.glob("*/c*"):
            if path.name.endswith(("01", "03")):
                path.unlink()
        result = self.invoke("restore", self.b, self.out)
        self.assertIn("Reconstructed", result.stderr)
        verify(self.out, "B")

    def test_no_silent_gap(self):
        self.both()
        for path in self.store.glob("*/*"):
            if path.name.startswith("q") or path.name == "c0000000000000002":
                path.unlink()
        self.invoke("list", success=False)

    def test_bad_discovery_names_and_misplaced_publications(self):
        self.both()
        for shard, name in (
            ("00", "c0000000000000000"),
            ("ab", "c0000000000000002"),
            ("00", "q" + f"{3:016x}{19:046x}00"),
            ("05", "q" + f"{3:016x}{10:046x}05"),
            ("02", "qfoo"),
        ):
            with self.subTest(shard=shard, name=name):
                path = self.store / shard / name
                path.parent.mkdir(exist_ok=True)
                path.write_bytes(b"bad")
                self.invoke("list", success=False)
                path.unlink()
        (self.store / "02" / "unused").write_bytes(b"not referenced")
        self.assertEqual(self.ids(), [self.a, self.b])

    def test_altered_pack_and_parity_limit(self):
        self.both()
        name = next(k for k in self.history["additional"] if k.startswith("p"))
        pack = self.store / name[-2:] / name
        raw = pack.read_bytes()
        pack.write_bytes(bytes([raw[0] ^ 1]) + raw[1:])
        result = self.invoke("restore", self.b, self.out)
        self.assertIn("Reconstructed", result.stderr)
        verify(self.out, "B")
        for path in self.store.glob("*/y*"):
            path.unlink()
        missing = self.work / "unrecoverable"
        self.invoke("restore", self.b, missing, success=False)
        self.assertFalse(missing.exists())

    def test_public_streams_with_lost_pack(self):
        self.key.write_bytes(b"5" * 32)
        objects = dict(line.split() for line in (FIXTURES / "v5.txt").read_text().splitlines()
                       if not line.startswith("#"))
        self.populate({k: v for k, v in objects.items() if not k.startswith("p")})
        snapshot, = self.ids()
        self.invoke("restore", snapshot, self.out)
        manifest = json.loads((self.out / "streams.json").read_text(encoding="utf-8"))
        self.assertEqual([x["name"] for x in manifest], ["log", "copy", "empty", "runs"])
        self.assertEqual(manifest[0]["metadata_hex"], "00ff")
        self.assertEqual([(self.out / x["file"]).read_bytes() for x in manifest],
                         [b"Steady\0\xff\n"] * 2 + [b"", b"A" * 1024])

    def test_no_overwrite_or_output_in_repository(self):
        self.both()
        self.out.mkdir()
        sentinel = self.out / "report.bin"
        sentinel.write_bytes(b"unchanged")
        self.invoke("restore", self.a, self.out, success=False)
        self.assertEqual(sentinel.read_bytes(), b"unchanged")
        self.invoke("restore", self.b, self.store / "output", success=False)
        self.assertFalse((self.store / "output").exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
