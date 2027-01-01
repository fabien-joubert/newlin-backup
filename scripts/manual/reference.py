"""Generate the offline reference from Cargo's locked graph and public rustdoc pages.

Only text is copied. Stick to rustdoc's public item list, since a shared target
directory can contain stale HTML, private redirects and other crates.
"""
from dataclasses import dataclass
from html.parser import HTMLParser
import json
import os
from pathlib import Path
import re
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def generate():
    if os.environ.get("GITHUB_ACTIONS") and "RUSTUP_TOOLCHAIN" in os.environ:
        subprocess.run(["rustup", "toolchain", "install", os.environ["RUSTUP_TOOLCHAIN"],
                        "--profile", "minimal", "--no-self-update"], check=True)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--all-features"], cwd=ROOT))
    subprocess.run(["cargo", "doc", "--locked", "--all-features", "--no-deps", "--lib"],
                   check=True, cwd=ROOT)
    target = Path(metadata["target_directory"]) / os.environ.get("CARGO_BUILD_TARGET", "")
    pages = api(target / "doc" / "newlin")
    reasons = json.loads((ROOT / "docs/dependencies.json").read_text(encoding="utf-8"))
    pages["DEPENDENCIES.adoc"] = dependencies(metadata, reasons)
    return pages


def dependencies(metadata, reasons):
    root = metadata["resolve"]["root"]
    packages = {p["id"]: p for p in metadata["packages"]}
    package = packages.pop(root)
    graph = next(n for n in metadata["resolve"]["nodes"] if n["id"] == root)
    direct = {edge["pkg"]: edge["dep_kinds"] for edge in graph["deps"]}
    features = {dep.removeprefix("dep:"): feature
                for feature, deps in package["features"].items() for dep in deps}
    platforms = {'cfg(any(target_os = "macos", target_os = "linux"))': "Linux, macOS",
                 "cfg(windows)": "Windows"}
    primary, indirect = [], []
    for key, pkg in sorted(packages.items(), key=lambda item: (item[1]["name"], item[1]["version"])):
        name, version = pkg["name"], pkg["version"]
        why = reasons.get(name, "").replace("|", r"\|").replace("\n", " ")
        if key in direct:
            scopes = []
            for item in direct[key]:
                target = item["target"]
                scope = platforms.get(target, target) or item["kind"] or features.get(name, "Core")
                scopes.append({"s3": "S3 only", "dev": "Tests"}.get(scope, scope))
            primary.append(f"| `{name}` | {version} | {', '.join(scopes)} | {why}")
        else:
            indirect.append(f"| `{name}` | {version} | {why}")

    return "\n".join([
        "= Dependencies", "",
        f"Newlin {package['version']} uses {len(primary)} direct Rust dependencies across "
        "all platforms, optional S3 support and tests. Cargo supplies the versions from `Cargo.lock`.",
        "", '[cols="1,1,1,1",options="header"]', "|===", "| Package | Version | Used for | Why", *primary, "|===",
        "", f"[[indirect-dependencies-{len(indirect)}]]", f"== Indirect dependencies ({len(indirect)})", "",
        "These packages are brought in by other crates. Blank cells mean no reason was recorded.",
        "", '[cols="1,1,1",options="header"]', "|===", "| Package | Version | Why", *indirect, "|===", ""
    ])


@dataclass
class Entry:
    name: str
    signature: str = ""
    summary: str = ""
    context: str = ""
    trait_impl: bool = False
    local: bool = False


class Rustdoc(HTMLParser):
    """Read declarations and documentation, ignoring UI, examples and blanket impls."""

    def __init__(self, path, name):
        super().__init__()
        self.item = Entry(name)
        self.members = []
        self.notes = []
        self.expected = set()
        self.skip = None
        self.group = self.context = ""
        self.current = self.item
        self.capture = None
        self.feed(path.read_text(encoding="utf-8"))
        self.close()
        if not self.item.signature:
            raise ValueError(f"{path}: missing rustdoc declaration")
        # Cross-check the separate sidebar, excluding inherited Deref methods.
        actual = {m.name for m in self.members if not m.trait_impl and "fn " in m.signature}
        if actual != self.expected:
            raise ValueError(f"{name}: rustdoc method mismatch {actual ^ self.expected}")

    def start_capture(self, tag, field):
        self.capture = tag, field
        self.parts = []

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        ident = a.get("id", "")
        classes = a.get("class", "").split()
        if ((tag == "summary" and "hideme" in classes)
                or (tag == "ul" and "deref-methods" in classes)
                or (tag == "pre" and self.capture == ("div", "summary"))):
            self.skip = tag
        if self.skip:
            return
        if tag == "a" and not self.item.signature and not self.capture:
            link = re.fullmatch(r"#(?:ty)?method\.(\w+)", a.get("href", ""))
            if link:
                self.expected.add(link[1])
        if tag == "pre" and "item-decl" in classes and not self.item.signature:
            self.start_capture(tag, "signature")
        elif tag == "h2" and "section-header" in classes:
            self.group, self.context, self.current = ident, "", None
        elif tag == "h3" and "code-header" in classes and self.group in (
                "implementations", "trait-implementations"):
            self.start_capture(tag, "context")
        elif tag in ("span", "section") and ident.startswith(("structfield.", "variant.")):
            self.current = Entry(ident.split(".", 1)[1])
            self.notes.append(self.current)
        elif tag == "section" and ident.startswith(("method.", "tymethod.", "associatedconstant.")):
            self.current = None
            if self.group in ("implementations", "required-methods", "provided-methods",
                              "trait-implementations"):
                self.current = Entry(ident.split(".", 1)[1], context=self.context,
                                     trait_impl="trait-impl" in classes)
                self.members.append(self.current)
        elif tag == "a" and self.current and "src" in classes:
            # Derive expansions point at a single attribute line. Handwritten
            # methods have their own source range in this crate.
            self.current.local = bool(re.search(r"/src/newlin/.*#\d+-\d+$", a["href"]))
        elif tag == "h4" and self.current and "code-header" in classes:
            self.start_capture(tag, "signature")
        elif tag == "div" and "docblock" in classes and self.current and not self.current.summary:
            self.start_capture(tag, "summary")
        elif tag == "br" and self.capture:
            self.parts.append("\n")

    def handle_data(self, data):
        if self.capture and not self.skip:
            self.parts.append(data)

    def handle_endtag(self, tag):
        if tag == self.skip:
            self.skip = None
        if not self.capture or tag != self.capture[0]:
            return
        _, field = self.capture
        self.capture = None
        value = "".join(self.parts).strip()
        if field == "context":
            self.context = value
        elif field == "summary":
            self.current.summary = " ".join(value.split())
            self.current = None
        else:
            self.current.signature = value.replace("]pub ", "]\npub ")


# These methods belong to rusty-s3. We can document their costs here without
# editing the dependency or duplicating its signatures.
CREDENTIALS = {
    "new": "Own an access key and secret without a token. O(input bytes) storage and at most one copy per string. No network validation.",
    "new_with_token": "Own a key, secret and session token for temporary access. O(input bytes) time and storage for borrowed strings. No refresh is scheduled.",
    "from_env": "Read AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and optional AWS_SESSION_TOKEN. Missing required values yield None. O(value bytes) copying and space plus environment lookups.",
    "key": "Borrow the access key ID in O(1) without copying it.",
    "secret": "Borrow the secret access key in O(1). Keep it out of logs.",
    "token": "Borrow the optional session token in O(1). Its expiry is not checked.",
}
SUMMARIES = {
    "s3::Credentials": "S3 request credentials re-exported from rusty-s3. The repository uses a separate owner key.",
    "s3::UrlStyle": "Path puts the bucket in the request path. VirtualHost puts it in the host name.",
    "parity::Parity": "The requested percentage of Reed–Solomon checks per group. New repositories start with parity off.",
}
RELATED = {
    "diff::files": ["diff::DiffFile", "diff::DiffView", "diff::ByteChange", "diff::DiffBytes", "diff::DiffReport"],
    "diff::snapshots": ["diff::DiffView", "diff::EntryChange", "diff::DiffMode", "diff::files"],
    "diff::repositories": ["diff::DiffView", "diff::HistoryGroup", "diff::DiffMode", "diff::snapshots"],
    "diff::DiffView": ["diff::files", "diff::snapshots", "diff::repositories"],
    "RepositoryWriter": ["Repository"],
    "backup::BackupReceipt": ["SnapshotInfo"],
    "Disk": ["store::ReadStore", "store::WriteStore"],
    "s3::S3": ["store::ReadStore", "store::WriteStore", "s3::Config", "s3::Credentials"],
    "store::FileAnchor": ["store::AnchorStore"],
    "restore::Restore": ["Repository", "SnapshotId", "Id", "restore::FileInfo"],
    "SnapshotId": ["restore::Restore"],
    "Id": ["restore::Restore"],
}


def source(name):
    return "API-" + name.replace("::", "-") + ".adoc"


def detail(doc, kind):
    item = doc.item
    name = item.name
    summary = SUMMARIES.get(name, item.summary)
    if not summary or (kind == "fn" and "O(" not in summary):
        raise ValueError(f"{name}: add a public description and function cost")
    lines = [f"= {name}", "", summary, "", "[source,rust]", "----", item.signature, "----", ""]
    for field in doc.notes:
        if kind in ("struct", "enum") and name != "s3::UrlStyle" and field.summary:
            lines.extend([f"- `{field.name}` — {field.summary}", ""])
    if name in RELATED:
        lines.extend(["See also " + " · ".join(f"link:{source(n)}[`{n}`]" for n in RELATED[name]), ""])
    members = []
    for entry in sorted(doc.members, key=lambda e: e.name):
        # Local trait methods have a single contract on the trait. Exclude
        # derives and standard default methods inherited from dependencies.
        if entry.trait_impl and (not entry.local or
                                 re.search(r" (?:ReadStore|WriteStore|Restore|AnchorStore)(?:<.*>)? for ",
                                           entry.context)):
            continue
        if name == "s3::Credentials":
            entry.summary = CREDENTIALS[entry.name]
        constant = entry.signature.startswith("pub const ")
        if not entry.signature or (not constant and "O(" not in entry.summary):
            raise ValueError(f"{name}::{entry.name}: missing signature or complexity note")
        method = entry.name.split("-")[0]
        if method not in members:
            members.append(method)
            lines.extend([f"[[{method.lower()}]]", f"== {method}", ""])
        lines.extend(["[source,rust]", "----"])
        if entry.context:
            lines.append("// " + entry.context)
        lines.extend([entry.signature, "----", "", entry.summary, ""])
    lines.extend(["link:API.adoc[API Reference] · link:ALGORITHMS.adoc#cost-model[Cost model]", ""])
    return "\n".join(lines), members, summary


def api(directory):
    index = (directory / "all.html").read_text(encoding="utf-8")
    paths = re.findall(r'<li><a href="([\w./-]+\.html)">([\w:]+)</a></li>', index)
    if not paths or len(paths) != index.partition('class="all-items"')[2].count("<li>"):
        raise ValueError("Unrecognized rustdoc public index. Check the Rust version.")
    pages = {}
    groups = {"Core": []}
    for path, name in sorted(paths, key=lambda pair: pair[1].lower()):
        kind = Path(path).name.split(".")[0]
        document, members, summary = detail(Rustdoc(directory / path, name), kind)
        target = source(name)
        pages[target] = document
        module, _, _ = name.rpartition("::")
        group = module or "Core"
        description = re.split(r"\. (?=[A-Z])", summary, maxsplit=1)[0].rstrip(".") + "."
        if members:
            description = " · ".join(f"link:{target}#{m.lower()}[{m}]" for m in members)
        groups.setdefault(group, []).append(f"| link:{target}[`{name}`] | {description}")

    lines = ["= API Reference", "",
             "Public Rust API of `newlin`, generated with all features. Select a name to see "
             "its signature, guarantees and costs. Names are relative to `newlin`. "
             "Enable the `s3` feature for remote storage.", "",
             "link:API-Repository.adoc#init[Create a repository] · "
             "link:API-Repository.adoc#diagnose_tree[Diagnose] · link:API-RepositoryWriter.adoc#backup[Back up] · "
             "link:API-Repository.adoc#restore[Restore] · link:API-Repository.adoc#resume_tree[Resume] · link:API-recovery-Salvage.adoc#open[Salvage] · "
             "link:NAVIGATION.adoc[Browse a snapshot] · link:DIFF.adoc[Compare backups] · "
             "link:INTEGRITY.adoc[Verify integrity]", "",
             "A link:API-RepositoryWriter.adoc[writer] also has the read methods of "
             "link:API-Repository.adoc[Repository]. Both backends implement "
             "link:API-store-ReadStore.adoc[ReadStore] and link:API-store-WriteStore.adoc[WriteStore].", "",
             "Bounds assume healthy storage and fixed codec settings. O(1) means constant work "
             "and auxiliary space. Count link:ALGORITHMS.adoc[index lookups, merges and recovery] "
             "separately where indicated. `Result<T>` means `std::io::Result<T>`.", ""]
    for group, rows in groups.items():
        if not rows:
            continue
        lines.extend([f"== {group}", "", '[cols="1,1",options="header"]',
                      "|===", "| Name | Members or purpose", *rows, "|===", ""])
    pages["API.adoc"] = "\n".join(lines)
    return pages
