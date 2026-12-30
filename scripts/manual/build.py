"""Build the portable V3 manual. Only the files below enter the archive."""
import html
from hashlib import sha256
import re
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import urlsplit
from xml.etree import ElementTree
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

import mistune

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
NAME = "steady-backup-v3"
OUTPUT = ROOT / "dist" / NAME
CHAPTERS = {
    "RESTORE.md": ("Guide", "Restore a backup"),
    "SALVAGE.md": ("Guide", "Salvage files"),
    "PARITY.md": ("Guide", "Protection & inspection"),
    "ARCHITECTURE.md": ("Guide", "Architecture & integrity"),
    "GUARANTEES.md": ("Guide", "Threats & guarantees"),
    "FORMAT.md": ("Specification", "Storage format"),
    "READER.md": ("Specification", "Implementing a reader"),
    "ALGORITHMS.md": ("Specification", "Algorithms & complexity"),
    "VECTORS.md": ("Reference", "Test vectors"),
    "COMPATIBILITY.md": ("Reference", "Compatibility"),
}
FIXTURES = {
    "tests/fixtures/v3-0.6.0.txt": "89878b29b277edf5ca71ebe55602025a56c758b894dba20db6e49166ef7c7fce",
    "tests/fixtures/rs8-v1.bin": "e44cf94f10d9f226d4bc84317195f86009fe0e7ffdce0f559b680c0d9f294965",
}


def page(source):
    return "index.html" if source == "RESTORE.md" else source[:-3].lower() + ".html"


def diagram(source):
    return f"scripts/manual/figures/{Path(source).stem.lower()}.svg"


def check_svg(data):
    # These files can also be opened as standalone documents. Keep them
    # self-contained even outside the manual's content security policy.
    ns = "{http://www.w3.org/2000/svg}"
    svg = ElementTree.fromstring(data)
    if svg.tag != ns + "svg" or not svg.get("viewBox"):
        raise ValueError("expected an SVG with a viewBox")
    for tag in ("title", "desc"):
        if not svg.findtext(ns + tag, "").strip():
            raise ValueError(f"missing SVG {tag}")
    elements = {ns + name for name in ("svg", "title", "desc", "g", "path", "circle", "rect", "text")}
    for node in svg.iter():
        if node.tag not in elements:
            raise ValueError(f"unexpected SVG element {node.tag}")
        for key, value in node.attrib.items():
            if key.startswith(("on", "{")) or key in ("style", "href") or "url(" in value.lower():
                raise ValueError(f"unexpected SVG attribute {key}")


class Chapter(mistune.HTMLRenderer):
    def __init__(self, source):
        super().__init__(escape=True)
        self.sections = []
        self.diagram = diagram(source)
        self.has_diagram = False

    def image(self, text, url, title=None):
        if url != self.diagram or self.has_diagram or not text.strip() or not title:
            raise ValueError(f"expected one labeled diagram at {self.diagram}")
        self.has_diagram = True
        path = "text/" + url
        image = super().image(text, path)
        return (f'<figure><a href="{path}">{image}</a>'
                f'<figcaption>{html.escape(title)} '
                f'<a href="{path}" aria-label="Open diagram at full size">SVG ↗</a>'
                '</figcaption></figure>')

    def paragraph(self, text):
        if text.startswith("<figure>") and text.endswith("</figure>"):
            return text + "\n"
        return super().paragraph(text)

    def heading(self, text, level, **attrs):
        # Headings are plain text. Match GitHub's anchors, including the
        # omission of punctuation such as the en dash in Reed–Solomon.
        anchor = re.sub(r"[^\w -]", "", html.unescape(text).lower()).replace(" ", "-")
        if level == 2:
            self.sections.append((anchor, text))
        return super().heading(text, level, id=anchor)

    def link(self, text, url, title=None):
        path, marker, fragment = url.partition("#")
        if path in CHAPTERS:
            path = page(path)
        elif path in FIXTURES:
            path = "text/" + path
        return super().link(text, path + marker + fragment, title)


class Links(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = set()
        self.urls = []

    def handle_starttag(self, tag, attrs):
        for key, value in attrs:
            if key == "style":
                raise ValueError(f"inline CSS on {tag} violates the offline policy")
            if key == "id":
                if value in self.ids:
                    raise ValueError(f"duplicate anchor {value}")
                self.ids.add(value)
            if key in ("href", "src"):
                self.urls.append(value)


def validate(files):
    pages = {}
    for name, data in files.items():
        if name.endswith(".html"):
            parsed = Links()
            parsed.feed(data.decode())
            parsed.close()
            pages[name] = parsed
    for name, parsed in pages.items():
        for url in parsed.urls:
            link = urlsplit(url)
            target = link.path or name
            if link.scheme or link.netloc or target not in files:
                raise ValueError(f"{name}: nonlocal or missing file {url}")
            if link.fragment and (target not in pages or link.fragment not in pages[target].ids):
                raise ValueError(f"{name}: missing section {url}")


def navigation(current):
    items = []
    section = None
    for n, (source, (group, title)) in enumerate(CHAPTERS.items(), 1):
        if group != section:
            items.append(f'<p class="label">{group}</p>')
            section = group
        active = ' aria-current="page"' if current == source else ""
        items.append(f'<a href="{page(source)}"{active}><span>{n:02}</span>{html.escape(title)}</a>')
    return "".join(items)


def render(source, markdown):
    renderer = Chapter(source)
    convert = mistune.create_markdown(renderer=renderer, plugins=["table"])
    # Mistune emits inline styles for aligned table cells. Keep the offline
    # policy strict and put the corresponding rules in the local stylesheet.
    body = convert(markdown).replace('style="text-align:right"', 'class="numeric"')
    if not renderer.has_diagram:
        raise ValueError(f"{source}: missing diagram")
    body = body.replace("<table>", '<div class="table" tabindex="0"><table>').replace(
        "</table>", "</table></div>"
    )
    contents = "".join(f'<a href="#{key}">{text}</a>' for key, text in renderer.sections)
    index = list(CHAPTERS).index(source)
    group, title = CHAPTERS[source]
    next_page = list(CHAPTERS)[(index + 1) % len(CHAPTERS)]
    next_title = html.escape(CHAPTERS[next_page][1])
    nav = navigation(source)
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'self'; img-src 'self'">
<title>{html.escape(title)} · Steady Backup</title>
<link rel="stylesheet" href="style.css">
</head>
<body>
<a class="skip" href="#main">Skip to content</a>
<div class="layout">
<header>
<a class="brand" href="index.html">
<svg viewBox="0 0 38 38" width="36" height="36" aria-hidden="true">
<path fill="currentColor" d="M1 22l18 9 18-9v6l-18 9-18-9zm0-9 18 9 18-9v6l-18 9-18-9z"/>
<path fill="#d55b2a" d="M1 10l18-9 18 9-18 9z"/>
</svg>Steady Backup</a>
<nav class="chapters" aria-label="Chapters">{nav}</nav>
<details><summary>Chapters</summary><nav aria-label="Mobile chapters">{nav}</nav></details>
<div class="edition"><b>Offline manual</b><br>Format 3 · 0.6.0 baseline</div>
</header>
<main id="main">
<div class="overline"><span>{index + 1:02} / {len(CHAPTERS):02}</span> {group}</div>
<article>{body}</article>
<footer><a href="#main">Back to top ↑</a><a href="{page(next_page)}">{next_title} →</a></footer>
</main>
<aside>
<nav aria-label="Sections"><p class="label">On this page</p>{contents}</nav>
<div class="resources">
<a href="text/{source}">Markdown source ↗</a>
<a href="text/LICENSE.txt">MPL-2.0 ↗</a>
</div>
</aside>
</div>
</body>
</html>
""".encode()


def build():
    files = {"style.css": (HERE / "style.css").read_bytes(),
             "text/LICENSE.txt": (ROOT / "LICENSE").read_bytes()}
    for name, digest in FIXTURES.items():
        data = (ROOT / name).read_bytes()
        if sha256(data).hexdigest() != digest:
            raise ValueError(f"{name}: reference bytes have changed")
        files["text/" + name] = data
    for source in CHAPTERS:
        # Keep historical qualification logs and repository-only links in Git.
        markdown = (ROOT / source).read_text(encoding="utf-8")
        chapter = markdown.partition("<!-- end of offline chapter -->")[0].rstrip() + "\n"
        files["text/" + source] = chapter.encode()
        # Preserve the Markdown's relative image links inside the ZIP.
        path = diagram(source)
        data = (ROOT / path).read_bytes()
        check_svg(data)
        files["text/" + path] = data
        files[page(source)] = render(source, chapter)
    validate(files)
    OUTPUT.mkdir(parents=True, exist_ok=True)
    # Write only the manifest, even if a previous local build left other files.
    with ZipFile(OUTPUT.with_suffix(".zip"), "w") as archive:
        for name, data in sorted(files.items()):
            target = OUTPUT / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
            archive.writestr(ZipInfo(name), data, compress_type=ZIP_DEFLATED)
    print(f"Checked {len(CHAPTERS)} chapters. Open {OUTPUT / 'index.html'}")


if __name__ == "__main__":
    build()
