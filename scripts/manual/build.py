"""Build the portable V5 manual. Only the files below enter the archive."""
import argparse
import html
from hashlib import sha256
import posixpath
import re
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import urlsplit
from xml.etree import ElementTree
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

import mistune

import reference
from asciidoc import for_rustdoc, rustdoc_files

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
NAME = "newlin-backup-v5"
OUTPUT = ROOT / "dist" / NAME
GUIDE = {
    "docs/guide/introduction.adoc": ("Guide", "Introduction"),
    "docs/guide/features.adoc": ("Guide", "Features"),
    "docs/guide/how-it-works.adoc": ("Guide", "How it works"),
    "docs/guide/repository-layout.adoc": ("Guide", "Inside a V5 repository"),
    "docs/guide/use-cases.adoc": ("Guide", "Use cases"),
    "docs/guide/choosing-your-settings.adoc": ("Guide", "Choosing your settings"),
    "docs/guide/backup.adoc": ("Using Newlin", "Backup"),
    "docs/guide/restore.adoc": ("Using Newlin", "Restore"),
    "docs/guide/what-if.adoc": ("Using Newlin", "What if…?"),
    "docs/guide/guarantees.adoc": ("Using Newlin", "Guarantees"),
    "docs/guide/backends.adoc": ("Using Newlin", "Backends"),
    "docs/guide/performance-and-storage.adoc": ("Using Newlin", "Performance & storage"),
    "docs/reference/WONTDO.adoc": ("Using Newlin", "Won’t do"),
    "docs/guide/faq.adoc": ("Using Newlin", "FAQ"),
    "docs/reference/DEPENDENCIES.adoc": ("Rust library", "Dependencies"),
    "docs/reference/API.adoc": ("Rust library", "API Reference"),
}
TECHNICAL = {
    "docs/reference/PREVIEW.adoc": ("Advanced use", "Preview a restore"),
    "docs/reference/RESTORE.adoc": ("Advanced use", "Restore in detail"),
    "docs/reference/NAVIGATION.adoc": ("Advanced use", "Browse a snapshot"),
    "docs/reference/DIFF.adoc": ("Advanced use", "Compare backups"),
    "docs/reference/SALVAGE.adoc": ("Advanced use", "Salvage files"),
    "docs/reference/INTEGRITY.adoc": ("Advanced use", "Verify integrity"),
    "docs/reference/PARITY.adoc": ("Advanced use", "Protection & inspection"),
    "docs/reference/ARCHITECTURE.adoc": ("Advanced use", "Architecture & integrity"),
    "docs/reference/GUARANTEES.adoc": ("Advanced use", "Threats & guarantees"),
    "docs/reference/FORMAT.adoc": ("Specification", "Storage format"),
    "docs/reference/READER.adoc": ("Specification", "Implementing a reader"),
    "docs/reference/ALGORITHMS.adoc": ("Specification", "Algorithms & complexity"),
    "docs/reference/PROOFS.adoc": ("Proofs & tests", "Mathematical proofs"),
    "docs/reference/PARITY-PROOF.adoc": ("Proofs & tests", "Parity reconstruction"),
    "docs/reference/AUDIT-PROOF.adoc": ("Proofs & tests", "Audit verdicts & resume"),
    "docs/reference/NAMING.adoc": ("Proofs & tests", "Restored names & proof"),
    "docs/reference/PUBLICATION-PROOF.adoc": ("Proofs & tests", "Atomic publication"),
    "docs/reference/VECTORS.adoc": ("Proofs & tests", "Test vectors"),
}
CHAPTERS = GUIDE | TECHNICAL
PROOF_FILES = (
    "src/length.rs", "src/length_tests.rs",
    "src/preview/gates.rs", "src/preview/gates_tests.rs", "docs/evidence/preview-run.txt",
    "src/filesystem/naming.rs", "src/filesystem/naming_tests.rs", "docs/evidence/naming-run.txt",
    "src/publication.rs", "src/publication_tests.rs", "src/publication_races.rs",
    "docs/evidence/publication-run.txt",
    "src/disk.rs", "src/durability.rs", "src/durability_tests.rs", "docs/evidence/durability-run.txt",
    "src/audit/decision.rs", "src/audit/decision_tests.rs", "src/audit/resume_tests.rs",
    "src/audit/sampling.rs", "src/audit/sampling_tests.rs", "docs/evidence/audit-run.txt",
    "src/pack/layout.rs", "src/assembly.rs", "src/pack/layout_tests.rs", "src/assembly_tests.rs",
    "src/parity/weights.rs", "src/parity/weights_tests.rs", "src/parity/codec.rs",
    "src/parity/positions.rs", "src/parity/positions_tests.rs",
    "src/parity/erasure_tests.rs", "docs/evidence/proof-run.txt", "docs/evidence/parity-run.txt",
)
FIXTURES = {
    "tests/fixtures/v5.txt": "1c9db651fce07eb58317655db6d2c8372b9240837452def6498c36bef8ebb68f",
    "tests/fixtures/rs8-v1.bin": "e44cf94f10d9f226d4bc84317195f86009fe0e7ffdce0f559b680c0d9f294965",
}


def page(source):
    if source == next(iter(GUIDE)):
        return "index.html"
    if source in ("docs/reference/RESTORE.adoc", "docs/reference/GUARANTEES.adoc"):
        return Path(source).stem.lower() + "-details.html"
    return Path(source).stem.lower() + ".html"


GUIDE_DIAGRAMS = {
    "introduction": ("introduction",),
    "how-it-works": ("block-reuse", "reconstruction", "check-levels"),
    "use-cases": ("export-stream",),
    "choosing-your-settings": ("parity-levels",),
    "backup": ("backup",),
    "restore": ("restore",),
    "what-if": ("backup-interruption",),
    "performance-and-storage": ("snapshot-growth",),
}


def diagrams(source):
    if source in TECHNICAL:
        names = (Path(source).stem.lower(),)
    else:
        names = GUIDE_DIAGRAMS.get(Path(source).stem, ())
    return tuple(f"docs/figures/{name}.svg" for name in names)


def relative(source, link):
    return posixpath.normpath(posixpath.join(posixpath.dirname(source), link))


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


NOTICES = {"NOTE": "▪", "INFO": "ⓘ", "WARNING": "▲", "ERROR": "×", "CRITICAL": "!!"}


class Chapter(mistune.HTMLRenderer):
    def __init__(self, source, api_types):
        super().__init__(escape=True)
        self.sections = []
        self.source = source
        self.api_types = api_types
        self.pending_diagrams = set(diagrams(source))

    def block_quote(self, text):
        # Only the marker is special. Mistune still escapes and renders the body.
        marker = re.match(r"<p>\[!([A-Z]+)\]\n", text)
        if not marker:
            return super().block_quote(text)
        label = marker[1]
        if label not in NOTICES:
            raise ValueError(f"{self.source}: unknown notice {label}")
        return (f'<div class="notice {label.lower()}" role="note">'
                f'<strong><span aria-hidden="true">{NOTICES[label]}</span> {label}</strong>'
                f'<p>{text[marker.end():]}</div>\n')

    def image(self, text, url, title=None):
        url = relative(self.source, url)
        if url not in self.pending_diagrams or not text.strip() or not title:
            raise ValueError(f"{self.source}: unexpected, repeated or unlabeled diagram {url}")
        self.pending_diagrams.remove(url)
        path = "text/" + url
        image = super().image(text, path)
        return (f'<figure><a href="{path}">{image}</a>'
                f'<figcaption>{html.escape(title)} '
                f'<a href="{path}" aria-label="Open diagram at full size">SVG ↗</a>'
                '</figcaption></figure>')

    def block_code(self, code, info=None):
        marked = super().block_code(code, info)
        if not self.source.startswith("docs/reference/API-"):
            return marked

        def link_type(match):
            name = match[0]
            key = "s3-" + name if self.source.startswith("docs/reference/API-s3-") else name
            target = self.api_types.get(key, self.api_types.get(name))
            if not target or target == self.source:
                return name
            return f'<a href="{page(target)}">{name}</a>'

        return re.sub(r"\b[A-Z]\w*\b", link_type, marked)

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
        if path:
            path = relative(self.source, path)
        if path in CHAPTERS or path.startswith("docs/reference/API-"):
            path = page(path)
        elif path == "LICENSE":
            path = "text/LICENSE.txt"
        elif path in FIXTURES or path in PROOF_FILES:
            path = "text/" + path
        return super().link(text, path + marker + fragment, title)


class Links(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = set()
        self.urls = []
        self.menus = {}
        self.menu = None

    def handle_endtag(self, tag):
        if tag == "nav":
            self.menu = None

    def handle_starttag(self, tag, attrs):
        if tag == "nav":
            self.menu = dict(attrs).get("aria-label")
            self.menus[self.menu] = []
        elif tag == "a" and self.menu in ("Chapters", "Mobile chapters"):
            link = dict(attrs)
            if link.get("href", "").endswith(".html"):
                self.menus[self.menu].append((link["href"], link.get("aria-current")))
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
    chapters = [page(source) for source in CHAPTERS]
    if set(GUIDE) & set(TECHNICAL):
        raise ValueError("a chapter belongs to both menus")
    for name, parsed in pages.items():
        current = name if name in chapters else "api.html"
        expected = [(url, "page" if url == current else None) for url in chapters]
        for menu in ("Chapters", "Mobile chapters"):
            if parsed.menus.get(menu) != expected:
                raise ValueError(f"{name}: inconsistent navigation in {menu}")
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
            if section:
                items.append("</details>")
            expanded = " open" if group == CHAPTERS[current][0] else ""
            items.append(f'<details{expanded}><summary>{html.escape(group)}</summary>')
            section = group
        active = ' aria-current="page"' if current == source else ""
        items.append(f'<a href="{page(source)}"{active}><span>{n:02}</span>{html.escape(title)}</a>')
    return "".join(items) + "</details>"


def guarantee_matrix(body):
    """Keep the technical matrix in sync with the numbered short guide."""
    before, heading, rest = body.partition('<h2 id="guarantee-matrix">')
    table, end, after = rest.partition("</table>")
    guide = (ROOT / "docs/guide/guarantees.adoc").read_text(encoding="utf-8")
    numbers = set(re.findall(r"^\| (\d+) \|", guide, re.M))
    if not heading or not end or not numbers or set(re.findall(r"<td>(\d+) · ", table)) != numbers:
        raise ValueError("guarantee matrix and short guide must cover the same numbers")
    rows = table.count("<tr>") - 1
    for status in ("Proved", "Conditional", "Tested", "Outside"):
        table = table.replace(f"<td>{status}</td>",
                              f'<td><span class="evidence {status.lower()}">{status}</span></td>')
    if table.count('class="evidence ') != rows:
        raise ValueError("expected one evidence label for each guarantee")
    return before + heading + table + end + after


def render(source, markdown, api_types, *, download=""):
    renderer = Chapter(source, api_types)
    convert = mistune.create_markdown(renderer=renderer, plugins=["table"])
    # Mistune emits inline styles for aligned table cells. Keep the offline
    # policy strict and put the corresponding rules in the local stylesheet.
    body = convert(markdown).replace('style="text-align:right"', 'class="numeric"')
    if renderer.pending_diagrams:
        raise ValueError(f"{source}: missing diagrams {sorted(renderer.pending_diagrams)}")
    if source == "docs/reference/GUARANTEES.adoc":
        body = guarantee_matrix(body)
    if source == "docs/reference/DEPENDENCIES.adoc":
        anchor, label = renderer.sections.pop()
        overview, heading, tail = body.partition(f'<h2 id="{anchor}">{label}</h2>')
        if not heading:
            raise ValueError("missing indirect dependencies")
        body = (overview + f'<details class="indirect" id="{anchor}">'
                f'<summary>{label}</summary>' + tail + '</details>')
    body = body.replace("<table>", '<div class="table" tabindex="0"><table>').replace(
        "</table>", "</table></div>"
    )
    contents = "".join(f'<a href="#{key}">{text}</a>' for key, text in renderer.sections)
    technical = source in TECHNICAL
    current = "docs/reference/API.adoc" if source.startswith("docs/reference/API-") else source
    order = list(CHAPTERS)
    index = order.index(current)
    group, title = CHAPTERS[current]
    group = html.escape(group)
    previous = order[index - 1] if index else None
    following = order[index + 1] if index + 1 < len(order) else None
    if current != source:
        title = markdown.splitlines()[0].removeprefix("# ")
        group = '<a href="api.html">API Reference</a>'
        previous, following = current, None
    back = (f'<a rel="prev" href="{page(previous)}">← {html.escape(CHAPTERS[previous][1])}</a>'
            if previous else "")
    onward = (f'<a rel="next" href="{page(following)}">{html.escape(CHAPTERS[following][1])} →</a>'
              if following else "")
    nav = navigation(current)
    toc = (f'<nav aria-label="Sections"><p class="label">On this page</p>{contents}</nav>'
           if contents else "")
    kind = "technical" if technical else "api" if current == "docs/reference/API.adoc" else "guide"
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'self'; img-src 'self'">
<title>{html.escape(title)} · Newlin</title>
<link rel="stylesheet" href="style.css">
</head>
<body class="{kind}">
<a class="skip" href="#main">Skip to content</a>
<div class="layout">
<header>
<a class="brand" href="index.html">Newlin</a>
<span class="motto">Rust library for encrypted backups</span>
<details><summary>Chapters</summary><nav aria-label="Mobile chapters">{nav}{download}</nav></details>
</header>
<div class="rail">
<nav class="chapters" aria-label="Chapters">{nav}</nav>
<div class="edition">Protocol V5 · Under review</div>
</div>
<main id="main">
<div class="overline"><span>{index + 1:02} / {len(order):02}</span> {group}</div>
<article>{body}</article>
<footer>{back}<a href="#main">Back to top ↑</a>{onward}</footer>
</main>
<aside>
{toc}
<div class="resources">
{download}
<a href="text/{source}">AsciiDoc source ↗</a>
<a href="text/LICENSE.txt">MPL-2.0 ↗</a>
</div>
</aside>
</div>
</body>
</html>
""".encode()


def build(pages=False):
    files = {"style.css": (ROOT / "docs/style.css").read_bytes(),
             "text/LICENSE.txt": (ROOT / "LICENSE").read_bytes()}
    for path in PROOF_FILES:
        files["text/" + path] = (ROOT / path).read_bytes()
    for name, digest in FIXTURES.items():
        data = (ROOT / name).read_bytes()
        if sha256(data).hexdigest() != digest:
            raise ValueError(f"{name}: reference bytes have changed")
        files["text/" + name] = data
    rustdoc_files()
    generated = {"docs/reference/" + key: value for key, value in reference.generate().items()}
    # Resolve short type names in Rust signatures.
    api_types = {Path(name).stem.removeprefix("API-"): name for name in generated
                 if name.startswith("docs/reference/API-")}
    for qualified, target in list(api_types.items()):
        api_types.setdefault(qualified.rsplit("-", 1)[-1], target)
    web_pages = {}
    for source in dict.fromkeys([*CHAPTERS, *generated]):
        # Keep historical qualification logs and repository-only links in Git.
        document = generated.get(source) or (ROOT / source).read_text(encoding="utf-8")
        chapter = document.partition("// end of offline chapter")[0].rstrip() + "\n"
        files["text/" + source] = chapter.encode()
        # Preserve the AsciiDoc's relative image links inside the ZIP.
        for path in diagrams(source):
            data = (ROOT / path).read_bytes()
            check_svg(data)
            files["text/" + path] = data
        if page(source) in files:
            raise ValueError(f"duplicate page for {source}")
        markdown = for_rustdoc(chapter)
        files[page(source)] = render(source, markdown, api_types)
        if pages:
            download = f'<a href="{NAME}.zip" download>Download ZIP ↓</a>'
            web_pages[page(source)] = render(source, markdown, api_types, download=download)
    validate(files)
    OUTPUT.mkdir(parents=True, exist_ok=True)
    # Write only the manifest, even if a previous local build left other files.
    with ZipFile(OUTPUT.with_suffix(".zip"), "w") as archive:
        for name, data in sorted(files.items()):
            target = OUTPUT / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
            archive.writestr(ZipInfo(name), data, compress_type=ZIP_DEFLATED)
    if pages:
        # The download belongs only on the website. Keep every ZIP link local.
        site = ROOT / "dist/pages"
        files.update(web_pages)
        files[NAME + ".zip"] = OUTPUT.with_suffix(".zip").read_bytes()
        validate(files)
        for name, data in files.items():
            target = site / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
    print(f"Checked the guide, {len(generated) - 2} API items and {len(TECHNICAL)} technical chapters. Open {OUTPUT / 'index.html'}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pages", action="store_true", help="also stage the site with a ZIP download")
    build(parser.parse_args().pages)
