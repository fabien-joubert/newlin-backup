#!/usr/bin/env python3
"""Check the production V3 reference-page validator with Rust and Verus.

With --mutations, change one expression at a time in a temporary directory.
A tool failure, a timeout or a missing verification task fails the campaign.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

PACK = Path(__file__).resolve().parents[1] / "src" / "pack"
VERSION = "0.2026.06.07.cd03505"

# (name, unique source text, replacement). Never edit the specification.
FAULTS = [
    ("repeat endpoint", "next <= pos", "next < pos"),
    ("skip final check", "if pos != limit", "if false"),
    ("short page accepted", "tail != 0", "tail > 1"),
    ("depth nine", "depth > 8", "depth > 9"),
    ("empty internal page", "depth != 0 || start != 0", "start != 0"),
    ("refuse full page", "rows.len() > FANOUT", "rows.len() >= FANOUT"),
    ("accept extra row", "rows.len() > FANOUT", "rows.len() > FANOUT + 1"),
    ("refuse max block", "next - pos > MAX_BLOCK", "next - pos >= MAX_BLOCK"),
    ("cap internal spans", "depth == 0 && next", "depth <= 1 && next"),
    ("narrow length", "next - pos > MAX_BLOCK", "(next - pos) as u32 > MAX_BLOCK as u32"),
    ("swap offset bytes", "let a = row[0] as u64;\n    let b = row[1] as u64;",
     "let a = row[1] as u64;\n    let b = row[0] as u64;"),
]
# The adapter sits outside the proof. Only the unit tests should reject this.
ADAPTER = ("drop tail in adapter", "check(rows, tail.len(),", "check(rows, 0,")
# A semantically identical edit must pass both checks.
CONTROL = ("equivalent depth", "depth > 8", "depth >= 9")


def run(args, cwd):
    return subprocess.run(args, cwd=cwd, text=True, capture_output=True, timeout=60)


def unit_tests(directory, replay_gap):
    exe = directory / ("layout-tests.exe" if os.name == "nt" else "layout-tests")
    build = run(["rustc", "--edition=2024", "--test", "-Coverflow-checks=yes",
                 "layout.rs", "-o", str(exe)], directory)
    if build.returncode:
        raise RuntimeError(build.stderr)
    if replay_gap:
        # Replay the original experiment. Never count the reduced suite as a pass.
        first = run([str(exe), "--skip", "leaf_length_cannot_wrap_to_a_short_u32"], directory)
        if first.returncode == 0 and "1 filtered out" in first.stdout:
            print("  The pre-regression unit suite misses the u32 truncation.")
    test = run([str(exe)], directory)
    if (test.returncode == 0 and "test result: ok." in test.stdout
            and "running 0 tests" not in test.stdout):
        return True
    if test.returncode == 101 and "test result: FAILED" in test.stdout:
        return False
    raise RuntimeError(test.stdout + test.stderr)


def proof(verus, directory):
    proc = run([verus, "--crate-type=lib", "--time", "--output-json", "layout.rs"], directory)
    try:
        log = json.loads(proc.stdout)
        results = log["verification-results"]
        tasks = {item["function"] for group in log["times-ms"]["smt"]["smt-run-module-times"]
                 for item in group["function-breakdown"]}
    except (ValueError, KeyError) as err:
        raise RuntimeError(proc.stderr or proc.stdout) from err
    if log["verus"]["version"] != VERSION:
        raise RuntimeError(f"Expected Verus {VERSION}, got {log['verus']['version']}")
    if (results["encountered-vir-error"] or not results["is-verifying-entire-crate"]
            or not {"layout::check", "layout::end"} <= tasks
            or "resource limit" in proc.stderr.lower() or "timed out" in proc.stderr.lower()):
        raise RuntimeError("Incomplete verification. " + proc.stderr)
    if proc.returncode == 0 and results["success"] and results["errors"] == 0:
        return True
    rejected = ("error: invariant not satisfied", "error: postcondition not satisfied",
                "error: assertion failed", "error: precondition not satisfied")
    if (proc.returncode == 1 and not results["success"] and results["errors"] > 0
            and any(message in proc.stderr for message in rejected)):
        return False
    raise RuntimeError(proc.stderr or proc.stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mutations", action="store_true")
    parser.add_argument("--verus", default=os.environ.get("VERUS", "verus"))
    args = parser.parse_args()
    tool = shutil.which(args.verus)
    if not tool:
        sys.exit(f"Set VERUS to the executable from Verus {VERSION}.")
    verus = str(Path(tool).resolve())
    original = (PACK / "layout.rs").read_text()
    with tempfile.TemporaryDirectory(prefix="steady-entries-") as tmp:
        work = Path(tmp)
        shutil.copyfile(PACK / "layout_tests.rs", work / "layout_tests.rs")

        def check(name, code):
            (work / "layout.rs").write_text(code)
            start = time.monotonic()
            unit = unit_tests(work, name == "narrow length")
            mid = time.monotonic()
            verified = proof(verus, work)
            end = time.monotonic()
            print(f"{name:23} {'pass' if unit else 'FAIL':4} {mid-start:5.2f}s   "
                  f"{'pass' if verified else 'FAIL':4} {end-mid:5.2f}s", flush=True)
            return unit, verified

        print("Case                    Unit + build   Verus")
        if check("unchanged", original) != (True, True):
            sys.exit("Baseline failed. Run the module tests and Verus directly for diagnostics.")
        if not args.mutations:
            return

        unexpected = []
        for edit in [*FAULTS, ADAPTER, CONTROL]:
            name, old, new = edit
            if original.count(old) != 1:
                sys.exit(f"Expected exactly one mutation site for {name}")
            actual = check(name, original.replace(old, new))
            expected = (edit == CONTROL, edit in (ADAPTER, CONTROL))
            if actual != expected:
                unexpected.append(name)
        if unexpected:
            sys.exit("Unexpected result for " + ", ".join(unexpected))
        print(f"Expected results for {len(FAULTS)} core faults, one adapter fault and one equivalent edit.")


if __name__ == "__main__":
    main()
