"""Verify the independent implementation directly against the standalone annexes."""
from contextlib import redirect_stderr
from io import BytesIO, StringIO
import sys
import unittest

import zstandard as zstd

from check import ROOT, SPEC, fixture, vectors

sys.path.insert(0, str(ROOT / "tools/v5-reader"))
from reader import decode, tree_path
from v5parity import Member, recover_unit
from v5wire import Invalid, Missing, derive, digest, parse, record, signed, u64, unseal


class SurvivingRows:
    def __init__(self, rows):
        self.rows = rows

    def get(self, name, maximum):
        if name not in self.rows:
            raise Missing(name)
        return self.rows[name]


class Vectors(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.document = SPEC.read_text(encoding="utf-8")
        cls.values = {k: bytes.fromhex(v) for k, v in vectors(cls.document).items()}

    def test_genesis_offsets(self):
        lines = fixture(self.document, "v5.txt").decode("ascii").splitlines()
        objects = dict(line.split() for line in lines if not line.startswith("#"))
        raw = bytes.fromhex(objects["c0000000000000001"])
        self.assertEqual(len(raw), 237)
        self.assertEqual(raw[5:171], signed(raw, self.values["repository"]))
        header, sealed = parse(raw[5:171], 3, None, None)
        self.assertEqual(header, raw[10:124])
        self.assertEqual(sealed, raw[126:171])
        self.assertEqual(parse(header, 4, 32, 8, 32, 32),
                         [self.values["repository"], u64(1), bytes(32), digest(b"")])
        view = derive(self.values["owner"], b"VIEWKEY2")
        self.assertEqual(view, self.values["view"])
        self.assertEqual(unseal(derive(view, b"ROOTKEY1"), header, sealed),
                         bytes.fromhex("84 05 0e 40 40"))

    def test_position(self):
        raw = self.values["position"]
        fields = parse(raw, 1, 32, 8, 32)
        self.assertEqual(len(raw), 80)
        self.assertEqual(fields[:2], [self.values["repository"], u64(4)])
        self.assertEqual(record(1, *fields), raw)
        for label in ("wrong_format", "indefinite", "trailing", "wide_kind"):
            with self.subTest(label=label), self.assertRaises(Invalid):
                parse(self.values[label], 1, 32, 8, 32)
        for end in range(len(raw)):
            with self.subTest(end=end), self.assertRaises(Invalid):
                parse(raw[:end], 1, 32, 8, 32)

    def test_block_boundaries(self):
        for name, size, checksum in (("raw_block", 9, "log_digest"),
                                     ("compressed_block", 1024, "runs_digest")):
            data = decode(self.values[name], size)
            self.assertEqual(digest(data), self.values[checksum])
        for hint in (False, True):
            frame = zstd.ZstdCompressor(write_content_size=hint).compress(b"Hi")
            self.assertEqual(decode(record(10, b"\1", u64(2), frame), 2), b"Hi")
            for bad in (frame + frame, frame + b"!", frame[:-1]):
                with self.assertRaises((Invalid, zstd.ZstdError)):
                    decode(record(10, b"\1", u64(2), bad), 2)
            for size in (1, 3):
                with self.assertRaises((Invalid, zstd.ZstdError)):
                    decode(record(10, b"\1", u64(size), frame), size)

    def test_nonportable_names(self):
        for bad in ("", "..", "/a", "../x", "x/", "x//y", "con.txt", "a\\b", "file:",
                    "file.", "NUL", "a\0b", "z" * 256, "/".join(["a"] * 257)):
            with self.subTest(name=bad), self.assertRaises(Invalid):
                tree_path(bad)

    def test_all_check_rows_recover_lost_inputs(self):
        # Supply check bytes only from the frozen annex. Never use the reader
        # to manufacture the recovery input for this test.
        checks = BytesIO(fixture(self.document, "rs8-v1.bin"))
        count = 0
        for n in range(1, 21):
            width = n + 256
            m = (n + 4) // 5
            inputs = [bytes(i == j for j in range(n)) +
                      bytes((b * (2 * i + 1) + i * 31) % 256 for b in range(256))
                      for i in range(n)]
            data = inputs + [checks.read(width) for _ in range(m)]
            self.assertTrue(all(len(row) == width for row in data))
            units = [[Member(str(i), digest(row), width)] for i, row in enumerate(data)]
            for lost in range(1, m + 1):
                disk = SurvivingRows({str(i): data[i] for i in range(lost, n + m)})
                for target in range(lost):
                    with self.subTest(n=n, lost=lost, target=target), redirect_stderr(StringIO()):
                        result = recover_unit(disk, units[:n], units[n:], width, target)
                        self.assertEqual(result[str(target)], inputs[target])
            count += m
        self.assertEqual(count, 50)
        self.assertFalse(checks.read())


if __name__ == "__main__":
    unittest.main(verbosity=2)
