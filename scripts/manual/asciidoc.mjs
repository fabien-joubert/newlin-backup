import fs from "node:fs"
import path from "node:path"
import { fileURLToPath } from "node:url"
import assert from "node:assert/strict"
import { SPEC } from "./config.mjs"
export const root = fileURLToPath(new URL("../../", import.meta.url))
export const read = (file) => fs.readFileSync(path.resolve(root, file), "utf8").replaceAll("\r\n", "\n")
export const site = "https://fabien-joubert.github.io/newlin-backup/"
export const relative = (source, url) => path.posix.join(path.posix.dirname(source), url)
export function page(source) {
  if (source === SPEC) return "spec-v5.html"
  if (source === "docs/guide/introduction.adoc") return "index.html"
  const suffix = /^docs\/reference\/(RESTORE|GUARANTEES)\.adoc$/.test(source) ? "-details" : ""
  return path.basename(source, ".adoc").toLowerCase() + suffix + ".html"
}
// Only the small shared subset used by the manual goes through Markdown.
export function markdown(text, source) {
  function link(url) {
    if (!source || url.startsWith("#") || url.includes("://")) return url
    const [file, fragment] = url.split("#"),
      p = relative(source, file)
    const suffix = fragment ? "#" + fragment : ""
    if (p.endsWith(".adoc") && p !== "docs/README.adoc") return site + page(p) + suffix
    if (p.startsWith("docs/figures/")) return site + "text/" + p
    assert(fs.existsSync(path.resolve(root, p)), p)
    return "https://github.com/fabien-joubert/newlin-backup/blob/main/" + p + suffix
  }
  const out = [],
    lines = text.split("\n")
  if (!lines.at(-1)) lines.pop()
  let code = false,
    table = false,
    num = 0,
    sep = ""
  for (let i = 0; i < lines.length; i++) {
    let s = lines[i],
      m
    if (code) {
      if (s === "----") {
        code = false
        s = "```"
      }
      out.push(s)
      continue
    }
    if (s.startsWith("[source,")) {
      out.push("```" + s.slice(8, -1))
      assert.equal(lines[++i], "----")
      code = true
      continue
    }
    if (s.startsWith("[[") || s.startsWith("//")) continue
    s = s.replace(/^(=+) /, (_, h) => "#".repeat(h.length) + " ")
    if ((m = s.match(/^\[cols="([^"]+)",options="header"\]$/))) {
      sep =
        "| " +
        m[1]
          .split(",")
          .map((c) => (c.includes(">") ? "---:" : "---"))
          .join(" | ") +
        " |"
      continue
    }
    if (s === "|===") {
      table = !table
      continue
    }
    if (table) s += " |"
    if ((m = s.match(/^image::(\S+)\[([^,]+),link=(\S+)\]$/))) {
      out.push("[![" + m[2] + "](" + link(m[1]) + ")](" + link(m[3]) + ")")
      continue
    }
    if ((m = s.match(/^image::(.*?)\["(.*)"\]$/))) {
      out.push("![" + m[2] + "](" + link(m[1]) + ' "' + out.pop().slice(1) + '")')
      continue
    }
    if ((m = s.match(/^\[\w+,caption=(\w+)\]$/))) {
      out.push("> [!" + m[1] + "]")
      continue
    }
    if (out.at(-1)?.startsWith("> [!")) s = "> " + s
    if (s.startsWith(". ")) s = ++num + s
    else num = 0
    s = s.replace(
      /link:([^\s\[]+)\[([^\]]*)\]/g,
      (_, url, label) => "[" + label + "](" + link(url) + ")",
    )
    out.push(
      s
        .split("`")
        .map((p, j) => (j % 2 ? p : p.replace(/(?<!\w)_([a-zA-Z ]+)_(?!\w)/g, "*$1*")))
        .join("`"),
    )
    if (table && sep) {
      out.push(sep)
      sep = ""
    }
  }
  assert(!code && !table, "unclosed listing or table")
  return out.join("\n") + "\n"
}
export function fragments(write = false) {
  const links = new Set()
  for (const name of ["README", "docs/reference/PREVIEW", "docs/reference/PARITY"]) {
    const file = name + ".adoc",
      dest = path.join(root, "src/rustdoc", path.basename(name) + ".inc")
    const data =
      "<!-- Generated from " +
      file +
      " by scripts/manual/asciidoc.mjs -->\n" +
      markdown(read(file), file)
    for (const [, url] of data.matchAll(/\]\(([^\s)]*)/g))
      if (url.startsWith(site)) links.add(url.slice(site.length))
    if (write) fs.writeFileSync(dest, data)
    else assert(read(dest) === data, "Run node scripts/manual/asciidoc.mjs to update " + dest)
  }
  return links
}
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  if (process.argv[2]) process.stdout.write(markdown(read(process.argv[2])))
  else fragments(true)
}
