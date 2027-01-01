"""Bridge the manual's AsciiDoc conventions and Markdown used by rustdoc and Mistune."""
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[2]


def for_rustdoc(text):
    """Keep the original HTML renderer, including its link checks and CSS hooks."""
    out = []
    code = table = False
    number = 0
    separator = None
    lines = iter(text.splitlines())
    for line in lines:
        if code:
            if line == "----":
                out.append("```")
                code = False
            else:
                out.append(line)
            continue
        if line.startswith("[source,"):
            out.append("```" + line[8:-1])
            if next(lines, None) != "----":
                raise ValueError(f"missing listing delimiter after {line}")
            code = True
            continue
        if line.startswith("[[") or line.startswith("//"):
            continue
        if m := re.fullmatch(r'(=+) (.*)', line):
            line = "#" * len(m[1]) + " " + m[2]
        if m := re.fullmatch(r'\[cols="([^"]+)",options="header"\]', line):
            separator = "| " + " | ".join("---:" if ">" in c else "---" for c in m[1].split(",")) + " |"
            continue
        if line == "|===":
            table = not table
            continue
        if table:
            line += " |"
        if m := re.fullmatch(r'image::(\S+)\[([^,]+),link=(\S+)\]', line):
            out.append(f'[![{m[2]}]({m[1]})]({m[3]})')
            continue
        if m := re.fullmatch(r'image::(.*?)\["(.*)"\]', line):
            title = out.pop()[1:]
            out.append(f'![{m[2]}]({m[1]} "{title}")')
            continue
        if m := re.fullmatch(r"\[\w+,caption=(\w+)\]", line):
            out.append(f"> [!{m[1]}]")
            continue
        if out and out[-1].startswith("> [!"):
            line = "> " + line
        if line.startswith(". "):
            number += 1
            line = f"{number}. " + line[2:]
        else:
            number = 0
        line = re.sub(r"link:([^\s\[]+)\[([^\]]*)\]", r"[\2](\1)", line)
        parts = line.split("`")
        parts[::2] = [re.sub(r"(?<!\w)_([a-zA-Z ]+)_(?!\w)", r"*\1*", p) for p in parts[::2]]
        out.append("`".join(parts))
        if table and separator:
            out.append(separator)
            separator = None
    if code or table:
        raise ValueError("unclosed listing or table")
    return "\n".join(out) + "\n"


def rustdoc_files(write=False):
    for name in ("README", "docs/reference/PREVIEW", "docs/reference/PARITY"):
        source = ROOT / (name + ".adoc")
        target = ROOT / "src/rustdoc" / (source.stem + ".inc")
        data = f"<!-- Generated from {name}.adoc by scripts/manual/asciidoc.py -->\n"
        data += for_rustdoc(source.read_text(encoding="utf-8"))
        if write:
            target.parent.mkdir(exist_ok=True)
            target.write_bytes(data.encode())
        elif target.read_text(encoding="utf-8") != data:
            raise ValueError(f"{target} is stale. Run python scripts/manual/asciidoc.py")


if __name__ == "__main__":
    import sys

    if len(sys.argv) == 1:
        rustdoc_files(write=True)
    else:
        sys.stdout.buffer.write(for_rustdoc(Path(sys.argv[1]).read_text(encoding="utf-8")).encode())
