#!/usr/bin/env python3
"""Check length bounds, reference pages, restore assembly, parity operations, audit decisions, sampling, publication and tree naming.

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

SRC = Path(__file__).resolve().parents[1] / "src"
MODULES = {
    "length": SRC / "length.rs",
    "durability": SRC / "durability.rs",
    "gates": SRC / "preview" / "gates.rs",
    "naming": SRC / "filesystem" / "naming.rs",
    "publication": SRC / "publication.rs",
    "decision": SRC / "audit" / "decision.rs",
    "sampling": SRC / "audit" / "sampling.rs",
    "layout": SRC / "pack" / "layout.rs",
    "assembly": SRC / "assembly.rs",
    "weights": SRC / "parity" / "weights.rs",
    "positions": SRC / "parity" / "positions.rs",
}
REQUIRED = {
    "length": {"limit", "advance"},
    "durability": {"prepare"},
    "gates": {"allows", "release", "ready"},
    "naming": {"retry", "permitted", "publish", "retained", "distinct", "complete"},
    "publication": {"next", "exact", "classify", "publish", "install", "one_successor",
                    "crash_cut", "genesis_cut", "retained_prefix", "after_restart", "indexed", "replay_outcome", "at_most_once"},
    "decision": {"cursor", "resume_suffix", "split_pass", "full_file", "finish_scan",
                 "fits", "advance", "end", "verdict"},
    "sampling": {"reduce", "replace", "uniform", "sum_predecessors", "unique_slot", "unbiased", "band"},
    "layout": {"check", "end", "tree_partition", "subtree_prefix"},
    "assembly": {"consume", "matches_file", "finish", "stripe_prefix", "stream_prefix", "exact_restore"},
    "weights": {"multiply", "products", "products_table", "mul_slice_xor", "cancel", "vandermonde", "reconstruct", "systematic",
                "exact_recovery", "exact_object", "one_short", "valid_positions", "row"},
    "positions": {"descend", "charge"},
}
VERSION = "0.2026.06.07.cd03505"

# (name, unique source text, replacement). Never edit the specification.
LAYOUT = [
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
ASSEMBLY = [
    ("accept extra block", "refs.len() != data.len()", "refs.len() > data.len()"),
    ("reject nonempty", "if refs.len() !=", "if !refs.is_empty() || refs.len() !="),
    ("ignore gap", "span.start != pos || ", ""),
    ("allow empty block", "span.end <= pos", "span.end < pos"),
    ("ignore file limit", " || span.end > length", ""),
    ("ignore short block", "bytes.len() as u64 !=", "bytes.len() as u64 >"),
    ("repeat first block", "data[i].bytes()", "data[0].bytes()"),
    ("emit reference", "out.emit(span.part.bytes(), bytes)", "out.emit(bytes, span.part.bytes())"),
    ("lose write error", "out.emit(span.part.bytes(), bytes)?;", "let _ = out.emit(span.part.bytes(), bytes);"),
    ("ignore final length", "total != length || ", ""),
    ("ignore final byte", "while i < expected.len()", "while i < expected.len() - 1"),
    ("skip flush", "out.flush()", "Ok(())"),
]
WEIGHTS = [
    ("wrong reduction", "if y >= 128 { 0x1d }", "if y >= 128 { 0x1b }"),
    ("wrong low bit", "if x & 1 != 0 {", "if x & 1 == 0 {"),
    ("wrong product byte", "out[b] = multiply(c, b as u8);", "out[b] = multiply(c, 0);"),
    ("repeat product row", "table[c] = products(c as u8);", "table[c] = products(0);"),
    ("overwrite accumulator", "dst[i] ^= row", "dst[i] = row"),
    ("repeat input byte", "row[src[i] as usize]", "row[src[0] as usize]"),
    ("reject empty slice", "if dst.len() != src.len()", "if src.is_empty() || dst.len() != src.len()"),
    ("bad inverse lookup", "INVERSE[d]);", "INVERSE[1]);"),
    ("refuse full group", "n > 20", "n >= 20"),
    ("extra check", "5 * m > n + 4", "5 * m > n + 5"),
    ("accept duplicate", "if xs[j] == xs[i] {", "if false {"),
    ("accept target", "if x >= n + m || x == t {", "if x >= n + m {"),
    ("out of range", "if x >= n + m ||", "if x > n + m ||"),
    ("omit last position", "while k < n {", "while k + 1 < n {"),
    ("wrong numerator", "t as u8 ^ a), INVERSE[d]", "t as u8), INVERSE[d]"),
    ("wrong divisor", "(xs[j] ^ a) as usize", "(xs[j] ^ 1) as usize"),
    ("lose coefficient sum", "out[k] = sum_so_far ^ 1;", "out[k] = 1;"),
]
DECISION = [
    ("ignore pause", "if blocked {", "if false {"),
    ("reverse budget status", "if issued {", "if !issued {"),
    ("lose damage", "if e.damaged {", "if false {"),
    ("ignore uncertainty", "if complete && !e.uncertain", "if complete"),
    ("claim recovery", "complete && covered && e.recovered {", "complete && covered {"),
    ("allow audit receipt", "} else if strict {", "} else if true {"),
    ("ignore storage change", "if !same_store || ", "if "),
    ("ignore publication", "|| publications != pinned ||", "||"),
    ("ignore block count", " || blocks != expected {", " {"),
    ("skip offset check", "if start != pos || ", "if "),
    ("refuse exact budget", "next <= bytes - used - reserved", "next < bytes - used - reserved"),
    ("ignore stage failure", "pass.stage(&file)?;", "let _ = pass.stage(&file);"),
    ("skip final replay", "pass.verify(file)", "Ok(())"),
    ("miss last checkpoint", "while hi - lo > 1 {", "while hi - lo > 2 {"),
]
SAMPLING = [
    ("reject first valid", "if x < cut {", "if x <= cut {"),
    ("bias draws", "Some(x % n)", "Some(0)"),
    ("freeze first slot", "if draw < slots.len()", "if draw > 0 && draw < slots.len()"),
    ("overwrite first slot", "slots[draw as usize] = item;", "slots[0] = item;"),
]
DURABILITY = [
    ("skip recreated shard", "Some(id) if !created &&", "Some(id) if true &&"),
    ("ignore device", "id[0] == current[0]", "true"),
    ("ignore inode", "id[1] == current[1]", "true"),
    ("cache failed sync", "*cached = None;", "*cached = Some(current);"),
    ("ignore sync error", "root.sync()?;", "let _ = root.sync();"),
    ("forget success", "*cached = Some(current);", "*cached = None;"),
]
PUBLICATION = [
    ("exhaust too soon", "if n == u64::MAX {", "if n >= u64::MAX - 1 {"),
    ("ignore first byte", "if a[i] != b[i] {", "if i != 0 && a[i] != b[i] {"),
    ("lose committed row", "=> Replay::Existing(value),", "=> Replay::New,"),
    ("wrong replay result", "=> Replay::Existing(value),", "=> Replay::Existing(identity),"),
    ("reuse conflicting id", "Some(_) => Replay::Conflict,", "Some(_) => Replay::New,"),
    ("lose create failure", "slot.create(bytes)?;", "let _ = slot.create(bytes);"),
    ("ignore readback", "if !exact(&actual, bytes)", "if false"),
    ("skip sequence", "next(head.sequence()) != Some(candidate.sequence()) || ", ""),
    ("skip parent", " || !exact(&previous, &head.digest())", ""),
    ("ignore failed publish", "publish(slot, raw)?;", "let _ = publish(slot, raw);"),
    ("allow dirty writer", "*uncertain = true;", "*uncertain = false;"),
    ("lose new head", "*head = candidate;", ""),
    ("block good writer", "*uncertain = false;", "*uncertain = true;"),
]
NAMING = [
    ("seal partial report", "plans == outcomes && confirmed == changed && changed", "confirmed == changed && changed"),
    ("retry uncertain", "    refused && name_error\n", "    name_error\n"),
    ("early suffix", "    originals_done == changed\n", "    originals_done || changed\n"),
    ("oversize batch", "n == 0 || n > limit", "n == 0"),
    ("skip intentions", "batch.intentions()?;", ""),
    ("wrong candidate", "batch.record(i, installed)", "batch.record(0, installed)"),
    ("invert confirmation", "batch.record(i, installed)", "batch.record(i, !installed)"),
    ("omit sync", "    batch.sync_results()", "    Ok(())"),
]
GATES = [
    ("skip validation", "validated && seen", "seen"),
    ("accept missing rows", "seen == expected", "seen <= expected"),
    ("ignore pause", "complete && !blocked && !paused", "complete && !blocked"),
    ("ignore blocker", "complete && !blocked && !paused", "complete && !paused"),
    ("allow strict drift", "if !strict", "if strict"),
    ("miss final byte", "while i < planned.len()", "while i + 1 < planned.len()"),
]
LENGTH = [
    ("omit excess probe", "remaining as usize + 1", "remaining as usize"),
    ("allow early EOF", " || (n == 0 && remaining != 0)", ""),
    ("reject exact size", "n > remaining", "n >= remaining"),
    ("forget consumed bytes", "Some(remaining - n)", "Some(remaining)"),
]
POSITIONS = [
    ("omit nearest position", "while at > floor", "while at > floor && at - floor > 1"),
    ("skip intermediate", "Ok(None) => at -= 1,", "Ok(None) => at -= 2,"),
    ("repeat latest", "probe.visit(at)", "probe.visit(upper)"),
    ("exceed search budget", "if used >= max", "if used > max"),
    ("reject last visit", "if used == u64::MAX", "if used >= u64::MAX - 1"),
]
FAULTS = {"length": LENGTH, "positions": POSITIONS, "gates": GATES, "naming": NAMING, "publication": PUBLICATION, "layout": LAYOUT, "assembly": ASSEMBLY, "weights": WEIGHTS,
          "decision": DECISION, "sampling": SAMPLING, "durability": DURABILITY}
# Splitting precedes the verified page check. Only Rust sees the actual tail.
TEST_ONLY = {
    "layout": [("drop tail in adapter", "check(rows, tail.len(),", "check(rows, 0,")],
}
# Semantically identical controls must pass both checks.
CONTROL = {
    "length": ("equivalent bound", "n > remaining", "remaining < n"),
    "positions": ("equivalent order", "while at > floor", "while floor < at"),
    "gates": ("equivalent equality", "seen == expected", "expected == seen"),
    "naming": ("equivalent bound", "n == 0 || n > limit", "n == 0 || limit < n"),
    "publication": ("equivalent equality", "if a[i] != b[i] {", "if b[i] != a[i] {"),
    "decision": ("equivalent pin", "|| publications != pinned ||", "|| pinned != publications ||"),
    "sampling": ("equivalent cut", "if x < cut {", "if cut > x {"),
    "layout": ("equivalent depth", "depth > 8", "depth >= 9"),
    "assembly": ("equivalent start", "span.start != pos", "pos != span.start"),
    "weights": ("equivalent maximum", "n > 20", "n >= 21"),
    "durability": ("equivalent equality", "id[0] == current[0]", "current[0] == id[0]"),
}


def run(args, cwd):
    return subprocess.run(args, cwd=cwd, text=True, capture_output=True, timeout=60)


def unit_tests(directory, module, case):
    exe = directory / ("tests.exe" if os.name == "nt" else "tests")
    build = run(["rustc", "--edition=2024", "--test", "-Coverflow-checks=yes",
                 f"{module}.rs", "-o", str(exe)], directory)
    if build.returncode:
        raise RuntimeError(build.stderr)
    regression = {
        "narrow length": "leaf_length_cannot_wrap_to_a_short_u32",
        "ignore gap": "plausible_size_cannot_hide_a_gap",
    }.get(case)
    if regression:
        # Replay the original experiment. Never count the reduced suite as a pass.
        first = run([str(exe), "--skip", regression], directory)
        if first.returncode == 0 and "1 filtered out" in first.stdout:
            print(f"  Without {regression}, the unit tests miss this fault.")
    test = run([str(exe)], directory)
    if (test.returncode == 0 and "test result: ok." in test.stdout
            and "running 0 tests" not in test.stdout):
        return True
    if test.returncode == 101 and "test result: FAILED" in test.stdout:
        return False
    raise RuntimeError(test.stdout + test.stderr)


def proof(verus, directory, module):
    proc = run([verus, "--crate-type=lib", "--time", "--output-json", f"{module}.rs"], directory)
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
            or not {f"{module}::{name}" for name in REQUIRED[module]} <= tasks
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
    parser.add_argument("--module", choices=MODULES, help="run only this module")
    parser.add_argument("--mutations", action="store_true")
    parser.add_argument("--verus", default=os.environ.get("VERUS", "verus"))
    args = parser.parse_args()
    tool = shutil.which(args.verus)
    if not tool:
        sys.exit(f"Set VERUS to the executable from Verus {VERSION}.")
    verus = str(Path(tool).resolve())
    for module in [args.module] if args.module else MODULES:
        campaign(verus, module, args.mutations)


def campaign(verus, module, mutations):
    path = MODULES[module]
    original = path.read_text()
    faults = FAULTS[module]
    outside = TEST_ONLY.get(module, [])
    control = CONTROL[module]
    with tempfile.TemporaryDirectory(prefix="newlin-entries-") as tmp:
        work = Path(tmp)
        tests = path.with_name(f"{module}_tests.rs")
        shutil.copyfile(tests, work / tests.name)

        def check(name, code):
            (work / path.name).write_text(code)
            start = time.monotonic()
            unit = unit_tests(work, module, name)
            mid = time.monotonic()
            verified = proof(verus, work, module)
            end = time.monotonic()
            print(f"{name:23} {'pass' if unit else 'FAIL':4} {mid-start:5.2f}s   "
                  f"{'pass' if verified else 'FAIL':4} {end-mid:5.2f}s", flush=True)
            return unit, verified

        print(f"{module:23} Unit + build   Verus")
        if check("unchanged", original) != (True, True):
            sys.exit("Baseline failed. Run the module tests and Verus directly for diagnostics.")
        if not mutations:
            return

        unexpected = []
        for edit in [*faults, *outside, control]:
            name, old, new = edit
            if original.count(old) != 1:
                sys.exit(f"Expected exactly one mutation site for {name}")
            actual = check(name, original.replace(old, new))
            expected = (edit == control, edit in outside or edit == control)
            if actual != expected:
                unexpected.append(name)
        if unexpected:
            sys.exit("Unexpected result for " + ", ".join(unexpected))
        print(f"Expected results for {len(faults)} core faults, {len(outside)} outside the proof and one equivalent edit.")


if __name__ == "__main__":
    main()
