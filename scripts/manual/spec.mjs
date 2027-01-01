import fs from "node:fs"
import os from "node:os"
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { load } from "cheerio"
import assert from "node:assert/strict"
import { read, root } from "./asciidoc.mjs"
import { SPEC, EXPECTED, VECTOR_SHA256 } from "./config.mjs"
import path from "node:path"
export const hash = (data) => createHash("sha256").update(data).digest("hex")
const all = (s, re) => [...s.matchAll(re)].map((m) => m[1])
function vectors(text) {
  const pairs = all(text, /^([a-z0-9_]+ = [a-f0-9]+)$/gm)
  assert.equal(new Set(pairs.map((p) => p.split(" ")[0])).size, pairs.length)
  return pairs.sort()
}
// Compare the portable register to literal encoder calls. Exclude local scratch state.
function register(text) {
  const declared = new Map(),
    actual = new Map(),
    keys = new Set()
  const rows = text.split("[[register]]")[1].split("[[construction]]")[0]
  for (const [, id, fields] of rows.matchAll(/^\|(\d+) \|([^|\n]+)/gm)) {
    assert(!declared.has(+id))
    declared.set(+id, fields.split(",").length)
  }
  for (const file of fs.readdirSync("src", { recursive: true }).filter((p) => p.endsWith(".rs"))) {
    const code = read("src/" + file).split("#[cfg(test)]\nmod tests")[0]
    for (const key of all(code, /b"([A-Z0-9]{8})"/g)) keys.add(key)
    for (const m of code.matchAll(/\bencode\(\s*(\d+),\s*/g)) {
      const id = +m[1]
      if ((id >= 1100 && id <= 1107) || (id >= 1200 && id <= 1209)) continue
      const args = code.slice(m.index + m[0].length)
      assert(args.startsWith("&["), file)
      let depth = 0,
        count = 0,
        start = 2
      for (let i = 2; i < args.length; i++) {
        const c = args[i]
        if (!depth && ",]".includes(c)) {
          if (args.slice(start, i).trim()) count++
          if (c === "]") break
          start = i + 1
        } else if ("([{".includes(c)) depth++
        else if (")]}".includes(c)) depth--
      }
      assert.equal(count, declared.get(id), "R" + id)
      actual.set(id, count)
    }
  }
  for (const tag of all(read("src/pack.rs"), /const (?:BLOCK|MANIFEST|PAGE): u16 = (\d+)/g))
    actual.set(+tag, 1)
  assert.deepEqual(actual, declared)
  for (const key of ["AUDIT001", "DRYGRN01", "DRYOWN01", "DRYSAL01", "DRYSAL02", "PRTYCA01"])
    keys.delete(key)
  const hierarchy = text.split("[[wire-key-hierarchy]]")[1].split("[[wire-publication")[0]
  assert.deepEqual(keys, new Set(hierarchy.match(/(?<![A-Z0-9])[A-Z0-9]{8}(?![A-Z0-9])/g)))
  console.log(actual.size, "record kinds,", keys.size, "key contexts")
}
export function checkContent($, text) {
  assert.deepEqual(
    $("pre")
      .toArray()
      .map((e) => $(e).text()),
    all(text, /^----\n([\s\S]*?)\n----$/gm),
    "changed listing",
  )
  assert.equal($("table").length * 2, text.split("\n|===\n").length - 1)
  $("table").each((_, t) => {
    const rows = $(t).find("tr"),
      width = rows.first().children().length
    assert(width > 1 && rows.toArray().every((r) => $(r).children().length === width), "table width")
  })
}
export function specification() {
  const text = read(SPEC)
  assert(!/include::|image:/.test(text))
  register(text)
  const manual = vectors(read("docs/reference/VECTORS.adoc")),
    published = vectors(text)
  assert.equal(hash(manual.join("\n") + "\n"), VECTOR_SHA256)
  assert(manual.every((v) => published.includes(v)))
  const cli = path.join(root, "scripts/manual/node_modules/@asciidoctor/cli/bin/asciidoctor")
  // Avoid truncated CLI output on Linux pipes. Render the source in isolation.
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "newlin-spec-"))
  let html
  try {
    fs.writeFileSync(path.join(dir, "spec.adoc"), text)
    execFileSync(process.execPath, [cli, "--failure-level", "WARN", "-S", "safe", "spec.adoc"], {
      cwd: dir,
    })
    html = fs.readFileSync(path.join(dir, "spec.html"), "utf8")
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
  const $ = load(html)
  assert($("#toc").length && !$('link,script,iframe,img,a:not([href^="#"])').length)
  checkContent($, text)
  const ids = $("[id]")
    .toArray()
    .map((e) => e.attribs.id)
  assert.equal(new Set(ids).size, ids.length)
  $("a[href]").each((_, el) => assert(ids.includes(el.attribs.href.slice(1)), el.attribs.href))
  for (const [name, digest] of Object.entries(EXPECTED)) {
    const data = fs.readFileSync("tests/fixtures/" + name)
    assert.equal(hash(data), digest)
    const literal = text
      .split("// BEGIN " + name + "\n[listing]\n----\n")[1]
      .split("\n----\n// END " + name)[0]
    assert(text.includes(digest) && literal.replaceAll("\n", "") === data.toString("base64"), name)
    const block = $("pre").filter((_, e) => $(e).text() === literal)
    assert.equal(block.length, 1)
    block
      .wrap('<details class="spec-data"></details>')
      .before("<summary>Show Base64 for " + name + "</summary>")
  }
  $("colgroup,a.anchor").remove()
  const contents = $("#toc > ul").first().toString()
  assert(contents)
  $("#toc").remove()
  return (
    "<h1>" +
    $("h1").first().text() +
    '</h1><a href="text/' +
    SPEC +
    '" download>Download the single-file specification (.adoc)</a><details class="spec-toc"><summary>Detailed contents</summary>' +
    contents +
    "</details>" +
    $("#content").html()
  )
}
