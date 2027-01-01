"""Read the frozen inputs for interoperability tests."""
import base64
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[2]
SPEC = ROOT / "spec/v5/spec.adoc"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def vectors(text):
    pairs = re.findall(r"^([a-z0-9_]+) = ([a-f0-9]+)$", text, re.M)
    require(len(dict(pairs)) == len(pairs), "duplicate vector label")
    return dict(pairs)


def fixture(text, name):
    marker = re.escape(name)
    matches = re.findall(
        rf"^// BEGIN {marker}\n\[listing\]\n----\n([^\-]+)\n----\n// END {marker}$",
        text, re.M,
    )
    require(len(matches) == 1, f"expected one literal block for {name}")
    return base64.b64decode(matches[0].replace("\n", ""), validate=True)


def record_fields(text):
    register = text.split("[[register]]", 1)[1].split("[[construction]]", 1)[0]
    rows = re.findall(r"^\|(\d+) \|([^|\n]+)", register, re.M)
    declared = {int(tag): fields.count(",") + 1 for tag, fields in rows}
    require(len(declared) == len(rows), "duplicate record kind in field register")
    return declared
