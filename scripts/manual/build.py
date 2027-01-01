"""Build the portable V4 manual. Only the files below enter the archive."""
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

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
NAME = "steady-backup-v4"
OUTPUT = ROOT / "dist" / NAME
GUIDE = {
    "scripts/manual/guide/introduction.md": ("Guide", "Introduction"),
    "scripts/manual/guide/features.md": ("Guide", "Features"),
    "scripts/manual/guide/how-it-works.md": ("Guide", "How it works"),
    "scripts/manual/guide/use-cases.md": ("Guide", "Use cases"),
    "scripts/manual/guide/choosing-your-settings.md": ("Guide", "Choosing your settings"),
    "scripts/manual/guide/backup.md": ("Guide", "Backup"),
    "scripts/manual/guide/restore.md": ("Guide", "Restore"),
    "scripts/manual/guide/what-if.md": ("Guide", "What if…?"),
    "scripts/manual/guide/guarantees.md": ("Guide", "Guarantees"),
    "scripts/manual/guide/backends.md": ("Guide", "Backends"),
    "scripts/manual/guide/performance-and-storage.md": ("Guide", "Performance & storage"),
    "scripts/manual/guide/faq.md": ("Guide", "FAQ"),
    "DEPENDENCIES.md": ("Guide", "Dependencies"),
    "PROOFS.md": ("Reference", "Mathematical proofs"),
    "API.md": ("Reference", "API Reference"),
}
TECHNICAL = {
    "PREVIEW.md": ("Guide", "Preview a restore"),
    "RESTORE.md": ("Guide", "Restore a backup"),
    "NAVIGATION.md": ("Guide", "Browse a snapshot"),
    "DIFF.md": ("Guide", "Compare backups"),
    "SALVAGE.md": ("Guide", "Salvage files"),
    "INTEGRITY.md": ("Guide", "Verify integrity"),
    "PARITY.md": ("Guide", "Protection & inspection"),
    "ARCHITECTURE.md": ("Guide", "Architecture & integrity"),
    "GUARANTEES.md": ("Guide", "Threats & guarantees"),
    "FORMAT.md": ("Specification", "Storage format"),
    "READER.md": ("Specification", "Implementing a reader"),
    "ALGORITHMS.md": ("Specification", "Algorithms & complexity"),
    "PROOFS.md": ("Reference", "Mathematical proofs"),
    "PARITY-PROOF.md": ("Reference", "Parity reconstruction"),
    "AUDIT-PROOF.md": ("Reference", "Audit verdicts & resume"),
    "NAMING.md": ("Reference", "Restored names & proof"),
    "PUBLICATION-PROOF.md": ("Reference", "Atomic publication"),
    "VECTORS.md": ("Reference", "Test vectors"),
    "COMPATIBILITY.md": ("Reference", "Compatibility"),
}
CHAPTERS = GUIDE | TECHNICAL
PROOF_FILES = (
    "src/preview/gates.rs", "src/preview/gates_tests.rs", "scripts/manual/preview-run.txt",
    "src/filesystem/naming.rs", "src/filesystem/naming_tests.rs", "scripts/manual/naming-run.txt",
    "src/publication.rs", "src/publication_tests.rs", "src/publication_races.rs",
    "scripts/manual/publication-run.txt",
    "src/disk.rs", "src/durability.rs", "src/durability_tests.rs", "scripts/manual/durability-run.txt",
    "src/audit/decision.rs", "src/audit/decision_tests.rs", "src/audit/resume_tests.rs",
    "src/audit/sampling.rs", "src/audit/sampling_tests.rs", "scripts/manual/audit-run.txt",
    "src/pack/layout.rs", "src/assembly.rs", "src/pack/layout_tests.rs", "src/assembly_tests.rs",
    "src/parity/weights.rs", "src/parity/weights_tests.rs", "src/parity/codec.rs",
    "src/parity/positions.rs", "src/parity/positions_tests.rs",
    "src/parity/erasure_tests.rs", "scripts/manual/proof-run.txt", "scripts/manual/parity-run.txt",
)
FIXTURES = {
    "tests/fixtures/v3-0.6.0.txt": "89878b29b277edf5ca71ebe55602025a56c758b894dba20db6e49166ef7c7fce",
    "tests/fixtures/rs8-v1.bin": "e44cf94f10d9f226d4bc84317195f86009fe0e7ffdce0f559b680c0d9f294965",
}


def page(source):
    if source == next(iter(GUIDE)):
        return "index.html"
    if source in ("RESTORE.md", "GUARANTEES.md"):
        return source[:-3].lower() + "-details.html"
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
    return tuple(f"scripts/manual/figures/{name}.svg" for name in names)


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


class Chapter(mistune.HTMLRenderer):
    def __init__(self, source, api_types):
        super().__init__(escape=True)
        self.sections = []
        self.source = source
        self.api_types = api_types
        self.pending_diagrams = set(diagrams(source))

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
        if not self.source.startswith("API-"):
            return marked

        def link_type(match):
            name = match[0]
            key = "s3-" + name if self.source.startswith("API-s3-") else name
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
        if path in CHAPTERS or path.startswith("API-"):
            path = page(path)
        elif path in FIXTURES or path in PROOF_FILES:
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


def navigation(current, sections):
    items = []
    section = None
    for n, (source, (group, title)) in enumerate(sections.items(), 1):
        if group != section:
            items.append(f'<p class="label">{group}</p>')
            section = group
        active = ' aria-current="page"' if current == source else ""
        items.append(f'<a href="{page(source)}"{active}><span>{n:02}</span>{html.escape(title)}</a>')
    return "".join(items)


def guarantee_matrix(body):
    """Keep the technical matrix in sync with the numbered short guide."""
    before, heading, rest = body.partition('<h2 id="guarantee-matrix">')
    table, end, after = rest.partition("</table>")
    guide = (HERE / "guide/guarantees.md").read_text(encoding="utf-8")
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


def render(source, markdown, api_types):
    renderer = Chapter(source, api_types)
    convert = mistune.create_markdown(renderer=renderer, plugins=["table"])
    # Mistune emits inline styles for aligned table cells. Keep the offline
    # policy strict and put the corresponding rules in the local stylesheet.
    body = convert(markdown).replace('style="text-align:right"', 'class="numeric"')
    if renderer.pending_diagrams:
        raise ValueError(f"{source}: missing diagrams {sorted(renderer.pending_diagrams)}")
    if source == "GUARANTEES.md":
        body = guarantee_matrix(body)
    if source == "DEPENDENCIES.md":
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
    sections = TECHNICAL if technical else GUIDE
    current = "API.md" if source.startswith("API-") else source
    index = list(sections).index(current)
    group, title = sections[current]
    next_page = list(sections)[(index + 1) % len(sections)]
    if current != source:
        title = markdown.splitlines()[0].removeprefix("# ")
        group = '<a href="api.html">API Reference</a>'
        next_page = "API.md"
    next_title = html.escape(sections[next_page][1])
    nav = navigation(current, sections)
    more = ('<a href="index.html">← Simple guide</a>' if technical else
            '<a href="restore-details.html">Technical manual ↗</a>')
    toc = (f'<nav aria-label="Sections"><p class="label">On this page</p>{contents}</nav>'
           if contents else "")
    kind = "technical" if technical else "api" if current == "API.md" else "guide"
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'self'; img-src 'self'">
<title>{html.escape(title)} · Steady Backup</title>
<link rel="stylesheet" href="style.css">
</head>
<body class="{kind}">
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
<div class="edition"><b>Offline manual</b><br>Protocol V4 · Review candidate</div>
</header>
<main id="main">
<div class="overline"><span>{index + 1:02} / {len(sections):02}</span> {group}</div>
<article>{body}</article>
<footer><a href="#main">Back to top ↑</a><a href="{page(next_page)}">{next_title} →</a></footer>
</main>
<aside>
{toc}
<div class="resources">
{more}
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
    for path in PROOF_FILES:
        files["text/" + path] = (ROOT / path).read_bytes()
    for name, digest in FIXTURES.items():
        data = (ROOT / name).read_bytes()
        if sha256(data).hexdigest() != digest:
            raise ValueError(f"{name}: reference bytes have changed")
        files["text/" + name] = data
    generated = reference.generate()
    # Code signatures use short names. Prefer the crate root for Credentials
    # outside S3 pages and the S3-specific type inside them.
    api_types = {name[4:-3]: name for name in generated if name.startswith("API-")}
    for qualified, target in list(api_types.items()):
        api_types.setdefault(qualified.rsplit("-", 1)[-1], target)
    for source in dict.fromkeys([*CHAPTERS, *generated]):
        # Keep historical qualification logs and repository-only links in Git.
        markdown = generated.get(source) or (ROOT / source).read_text(encoding="utf-8")
        chapter = markdown.partition("<!-- end of offline chapter -->")[0].rstrip() + "\n"
        files["text/" + source] = chapter.encode()
        # Preserve the Markdown's relative image links inside the ZIP.
        for path in diagrams(source):
            data = (ROOT / path).read_bytes()
            check_svg(data)
            files["text/" + path] = data
        if page(source) in files:
            raise ValueError(f"duplicate page for {source}")
        files[page(source)] = render(source, chapter, api_types)
    validate(files)
    OUTPUT.mkdir(parents=True, exist_ok=True)
    # Write only the manifest, even if a previous local build left other files.
    with ZipFile(OUTPUT.with_suffix(".zip"), "w") as archive:
        for name, data in sorted(files.items()):
            target = OUTPUT / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
            archive.writestr(ZipInfo(name), data, compress_type=ZIP_DEFLATED)
    print(f"Checked the guide, {len(generated) - 2} API items and {len(TECHNICAL)} technical chapters. Open {OUTPUT / 'index.html'}")


if __name__ == "__main__":
    build()
