const CREDENTIALS = {
  new: "Own an access key and secret without a token. O(input bytes) storage and at most one copy per string. No network validation.",
  new_with_token:
    "Own a key, secret and session token for temporary access. O(input bytes) time and storage for borrowed strings. No refresh is scheduled.",
  from_env:
    "Read AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and optional AWS_SESSION_TOKEN. Missing required values yield None. O(value bytes) copying and space plus environment lookups.",
  key: "Borrow the access key ID in O(1) without copying it.",
  secret: "Borrow the secret access key in O(1). Keep it out of logs.",
  token: "Borrow the optional session token in O(1). Its expiry is not checked.",
}
const SUMMARIES = {
  "s3::Credentials":
    "S3 request credentials re-exported from rusty-s3. The repository uses a separate owner key.",
  "s3::UrlStyle": "Path puts the bucket in the request path. VirtualHost puts it in the host name.",
  "parity::Parity":
    "The requested percentage of Reed–Solomon checks per group. New repositories start with parity off.",
}
const RELATED = {
  "diff::files": [
    "diff::DiffFile",
    "diff::DiffView",
    "diff::ByteChange",
    "diff::DiffBytes",
    "diff::DiffReport",
  ],
  "diff::snapshots": ["diff::DiffView", "diff::EntryChange", "diff::DiffMode", "diff::files"],
  "diff::repositories": ["diff::DiffView", "diff::HistoryGroup", "diff::DiffMode", "diff::snapshots"],
  "diff::DiffView": ["diff::files", "diff::snapshots", "diff::repositories"],
  RepositoryWriter: ["Repository"],
  "backup::BackupReceipt": ["SnapshotInfo"],
  Disk: ["store::ReadStore", "store::WriteStore"],
  "s3::S3": ["store::ReadStore", "store::WriteStore", "s3::Config", "s3::Credentials"],
  "store::FileAnchor": ["store::AnchorStore"],
  "restore::Restore": ["Repository", "SnapshotId", "Id", "restore::FileInfo"],
  SnapshotId: ["restore::Restore"],
  Id: ["restore::Restore"],
}

const intro =
  "= API Reference\n\nPublic Rust API of `newlin`, generated with all features. Select a name to see its signature, guarantees and costs. Names are relative to `newlin`. Enable the `s3` feature for remote storage.\n\nlink:API-Repository.adoc#init[Create a repository] · link:API-Repository.adoc#diagnose_tree[Diagnose] · link:API-RepositoryWriter.adoc#backup[Back up] · link:API-Repository.adoc#restore[Restore] · link:API-Repository.adoc#resume_tree[Resume] · link:API-recovery-Salvage.adoc#open[Salvage] · link:NAVIGATION.adoc[Browse a snapshot] · link:DIFF.adoc[Compare backups] · link:INTEGRITY.adoc[Verify integrity]\n\nA link:API-RepositoryWriter.adoc[writer] also has the read methods of link:API-Repository.adoc[Repository]. Both backends implement link:API-store-ReadStore.adoc[ReadStore] and link:API-store-WriteStore.adoc[WriteStore].\n\nBounds assume healthy storage and fixed codec settings. O(1) means constant work and auxiliary space. Count link:ALGORITHMS.adoc[index lookups, merges and recovery] separately where indicated. `Result<T>` means `std::io::Result<T>`.\n"

import { load } from "cheerio"
import { execFileSync } from "node:child_process"
import assert from "node:assert/strict"
import path from "node:path"
import { read } from "./asciidoc.mjs"
const source = (name) => "API-" + name.replaceAll("::", "-") + ".adoc"
const compare = (a, b) => (a < b ? -1 : a > b ? 1 : 0)
function detail(file, name) {
  const $ = load(read(file))
  $("summary.hideme, ul.deref-methods, .docblock pre").remove()
  $("br").replaceWith("\n")
  const kind = path.basename(file).split(".")[0]
  const expected = new Set(
    $('a[href^="#method."],a[href^="#tymethod."]')
      .toArray()
      .filter((el) => $(el).closest("nav").length)
      .map((el) => el.attribs.href.split(".")[1]),
  )
  const item = { name },
    notes = [],
    members = []
  let current = item,
    group = "",
    context = ""
  // Rustdoc places documentation next to the preceding declaration.
  $(
    "pre.item-decl,h2.section-header,h3.code-header,span[id],section[id],a.src,h4.code-header,div.docblock",
  ).each((_, el) => {
    const e = $(el),
      id = e.attr("id") || "",
      label = id.slice(id.indexOf(".") + 1)
    switch (el.name) {
      case "pre":
        item.signature ??= e.text().trim().replaceAll("]pub ", "]\npub ")
        break
      case "h2":
        group = id
        context = ""
        current = null
        break
      case "h3":
        if (["implementations", "trait-implementations"].includes(group)) context = e.text().trim()
        break
      case "span":
      case "section":
        if (/^(structfield|variant)\./.test(id)) {
          current = { name: label }
          notes.push(current)
        } else if (/^(tymethod|method|associatedconstant)\./.test(id)) {
          current = null
          if (
            [
              "implementations",
              "required-methods",
              "provided-methods",
              "trait-implementations",
            ].includes(group)
          ) {
            current = { name: label, context, trait: e.hasClass("trait-impl") }
            members.push(current)
          }
        }
        break
      case "a":
        if (current) current.local = /\/src\/newlin\/.*#\d+-\d+$/.test(e.attr("href"))
        break
      case "h4":
        if (current) current.signature = e.text().trim().replaceAll("]pub ", "]\npub ")
        break
      case "div":
        if (current) {
          current.summary = e.text().trim().replace(/\s+/g, " ")
          current = null
        }
        break
    }
  })
  const actual = new Set(
    members.filter((m) => !m.trait && m.signature?.includes("fn ")).map((m) => m.name),
  )
  assert.deepEqual(actual, expected, name + " sidebar")
  const summary = SUMMARIES[name] || item.summary
  assert(item.signature && summary && (kind !== "fn" || summary.includes("O(")), name)
  const lines = ["= " + name, "", summary, "", "[source,rust]", "----", item.signature, "----", ""]
  if (["struct", "enum"].includes(kind) && name !== "s3::UrlStyle")
    for (const n of notes) if (n.summary) lines.push("- `" + n.name + "` — " + n.summary, "")
  if (RELATED[name])
    lines.push(
      "See also " + RELATED[name].map((n) => "link:" + source(n) + "[`" + n + "`]").join(" · "),
      "",
    )
  const methods = new Set()
  for (const m of members.sort((a, b) => compare(a.name, b.name))) {
    if (
      m.trait &&
      (!m.local || / (?:ReadStore|WriteStore|Restore|AnchorStore)(?:<.*>)? for /.test(m.context))
    )
      continue
    if (name === "s3::Credentials") m.summary = CREDENTIALS[m.name]
    assert(
      m.signature && (m.signature.startsWith("pub const ") || m.summary?.includes("O(")),
      name + "::" + m.name,
    )
    const method = m.name.split("-")[0]
    if (!methods.has(method)) lines.push("[[" + method.toLowerCase() + "]]", "== " + method, "")
    methods.add(method)
    lines.push("[source,rust]", "----")
    if (m.context) lines.push("// " + m.context)
    lines.push(m.signature, "----", "", m.summary || "", "")
  }
  lines.push("link:API.adoc[API Reference] · link:ALGORITHMS.adoc#cost-model[Cost model]", "")
  const description = methods.size
    ? [...methods].map((m) => "link:" + source(name) + "#" + m.toLowerCase() + "[" + m + "]").join(" · ")
    : summary.split(/\. (?=[A-Z])/)[0].replace(/\.$/, "") + "."
  return [lines.join("\n"), "| link:" + source(name) + "[`" + name + "`] | " + description]
}
function dependencies(meta) {
  const id = meta.resolve.root,
    pkg = meta.packages.find((p) => p.id === id)
  const direct = new Map(
    meta.resolve.nodes.find((n) => n.id === id).deps.map((d) => [d.pkg, d.dep_kinds]),
  )
  const features = Object.fromEntries(
    Object.entries(pkg.features).flatMap(([k, v]) => v.map((x) => [x.replace(/^dep:/, ""), k])),
  )
  const reasons = JSON.parse(read("docs/dependencies.json"))
  const primary = [],
    indirect = []
  for (const p of meta.packages.sort(
    (a, b) => compare(a.name, b.name) || compare(a.version, b.version),
  )) {
    if (p.id === id) continue
    const why = (reasons[p.name] || "").replaceAll("|", "\\|").replaceAll("\n", " ")
    const row = "| `" + p.name + "` | " + p.version + " | "
    if (!direct.has(p.id)) {
      indirect.push(row + why)
      continue
    }
    const scopes = direct.get(p.id).map((d) => {
      const scope = d.target || d.kind || features[p.name] || "Core"
      return (
        {
          'cfg(any(target_os = "macos", target_os = "linux"))': "Linux, macOS",
          "cfg(windows)": "Windows",
          s3: "S3 only",
          dev: "Tests",
        }[scope] || scope
      )
    })
    primary.push(row + scopes.join(", ") + " | " + why)
  }
  return [
    "= Dependencies",
    "",
    "Newlin " +
      pkg.version +
      " uses " +
      primary.length +
      " direct Rust dependencies across all platforms, optional S3 support and tests. Cargo supplies the versions from `Cargo.lock`.",
    "",
    '[cols="1,1,1,1",options="header"]',
    "|===",
    "| Package | Version | Used for | Why",
    ...primary,
    "|===",
    "",
    "[[indirect-dependencies-" + indirect.length + "]]",
    "== Indirect dependencies (" + indirect.length + ")",
    "",
    "These packages are brought in by other crates. Blank cells mean no reason was recorded.",
    "",
    '[cols="1,1,1",options="header"]',
    "|===",
    "| Package | Version | Why",
    ...indirect,
    "|===",
    "",
  ].join("\n")
}
export function generate() {
  const env = process.env
  if (env.GITHUB_ACTIONS && env.RUSTUP_TOOLCHAIN)
    execFileSync(
      "rustup",
      ["toolchain", "install", env.RUSTUP_TOOLCHAIN, "--profile", "minimal", "--no-self-update"],
      { stdio: "inherit" },
    )
  const meta = JSON.parse(
    execFileSync("cargo", ["metadata", "--locked", "--format-version", "1", "--all-features"], {
      maxBuffer: 64 * 1024 * 1024,
    }),
  )
  execFileSync("cargo", ["doc", "--locked", "--all-features", "--no-deps", "--lib"], {
    stdio: "inherit",
  })
  const dir = path.join(meta.target_directory, env.CARGO_BUILD_TARGET || "", "doc/newlin")
  const $ = load(read(path.join(dir, "all.html")))
  const items = $(".all-items li a")
    .toArray()
    .map((el) => [el.attribs.href, $(el).text()])
  assert(items.length && items.length === $(".all-items li").length, "unexpected Rustdoc index")
  const groups = new Map([["Core", []]]),
    pages = {}
  for (const [file, name] of items.sort((a, b) => compare(a[1].toLowerCase(), b[1].toLowerCase()))) {
    const [doc, row] = detail(path.join(dir, file), name)
    pages[source(name)] = doc
    const group = name.split("::").slice(0, -1).join("::") || "Core"
    if (!groups.has(group)) groups.set(group, [])
    groups.get(group).push(row)
  }
  const lines = [intro]
  for (const [group, rows] of groups)
    if (rows.length)
      lines.push(
        "== " + group,
        "",
        '[cols="1,1",options="header"]',
        "|===",
        "| Name | Members or purpose",
        ...rows,
        "|===",
        "",
      )
  pages["API.adoc"] = lines.join("\n")
  pages["DEPENDENCIES.adoc"] = dependencies(meta)
  return pages
}
