import fs from "node:fs"
import path from "node:path"
import { load } from "cheerio"
import MarkdownIt from "markdown-it"
import { zipSync } from "fflate"
import assert from "node:assert/strict"
import { root, read, fragments, relative, page, markdown } from "./asciidoc.mjs"
import { generate } from "./reference.mjs"
import { SPEC, CHAPTERS, TECHNICAL, PROOF_FILES, FIXTURES, GUIDE_DIAGRAMS } from "./config.mjs"
import { hash, specification, checkContent } from "./spec.mjs"
process.chdir(root)
const name = "newlin-backup-v5",
  chapters = Object.keys(CHAPTERS),
  template = read("scripts/manual/layout.html")
const md = new MarkdownIt(),
  escape = md.utils.escapeHtml
const pad = (n) => String(n).padStart(2, "0")
const files = {},
  types = new Map()
function render(source, text) {
  const api = source.startsWith("docs/reference/API-")
  const current = api ? "docs/reference/API.adoc" : source
  const index = chapters.indexOf(current)
  const [group, title] = CHAPTERS[current]
  const stem = path.basename(source, ".adoc").toLowerCase()
  const pending = new Set(
    (TECHNICAL[source] && source !== SPEC ? [stem] : GUIDE_DIAGRAMS[stem] || []).map(
      (s) => "docs/figures/" + s + ".svg",
    ),
  )
  const $ = load(source === SPEC ? specification() : md.render(markdown(text)), null, false)
  if (source !== SPEC) {
    $("a[href]").each((_, e) => {
      const [url, fragment] = e.attribs.href.split("#")
      const target = url ? relative(source, url) : ""
      let dest = target
      if (CHAPTERS[target] || target.startsWith("docs/reference/API-")) dest = page(target)
      else if (target === "LICENSE") dest = "text/LICENSE.txt"
      else if (FIXTURES[target] || PROOF_FILES.includes(target)) dest = "text/" + target
      $(e).attr("href", dest + (fragment ? "#" + fragment : ""))
    })
    $("img").each((_, e) => {
      const { src, alt, title } = e.attribs,
        p = relative(source, src)
      assert(pending.delete(p) && alt && title, p)
      const svg = load(read(p), { xml: true })
      assert(svg("svg").attr("viewBox") && svg("title").text().trim() && svg("desc").text().trim(), p)
      svg("*").each((_, node) => {
        assert(/^(svg|title|desc|g|path|circle|rect|text)$/.test(node.name), p)
        for (const [k, v] of Object.entries(node.attribs))
          assert(!/^(on|style|href)/i.test(k) && !/url\(/i.test(v), p)
      })
      files["text/" + p] = fs.readFileSync(p)
      $(e)
        .parent()
        .replaceWith(
          '<figure><a href="text/' +
            p +
            '"><img src="text/' +
            p +
            '" alt="' +
            escape(alt) +
            '"></a><figcaption>' +
            escape(title) +
            ' <a href="text/' +
            p +
            '" aria-label="Open diagram at full size">SVG ↗</a></figcaption></figure>',
        )
    })
    assert(!pending.size, source + " missing diagrams")
    $("h1,h2,h3,h4,h5,h6").each((_, e) =>
      $(e).attr(
        "id",
        $(e)
          .text()
          .toLowerCase()
          .replace(/[^\p{L}\d_ -]/gu, "")
          .replaceAll(" ", "-"),
      ),
    )
    $("blockquote").each((_, e) => {
      const p = $(e).find("p").first(),
        m = p.html()?.match(/^\[!(\w+)\]\s*/)
      if (!m) return
      const label = m[1],
        icon = { NOTE: "▪", INFO: "ⓘ", WARNING: "▲", ERROR: "×", CRITICAL: "!!" }[label]
      assert(icon, label)
      p.html(p.html().slice(m[0].length))
      $(e).replaceWith(
        '<div class="notice ' +
          label.toLowerCase() +
          '"><strong><span aria-hidden="true">' +
          icon +
          "</span> " +
          label +
          "</strong>" +
          $(e).html() +
          "</div>",
      )
    })
    $('[style="text-align:right"]').removeAttr("style").addClass("numeric")
    if (api)
      $("pre code").each((_, e) =>
        $(e).html(
          escape($(e).text()).replace(/\b[A-Z]\w*\b/g, (n) => {
            const dest = (stem.startsWith("api-s3-") && types.get("s3-" + n)) || types.get(n)
            return dest && dest !== source ? '<a href="' + page(dest) + '">' + n + "</a>" : n
          }),
        ),
      )
    if (stem === "guarantees" && TECHNICAL[source]) {
      const rows = $("#guarantee-matrix").nextAll("table").first().find("tbody tr")
      const numbers = new Set(
        [...read("docs/guide/guarantees.adoc").matchAll(/^\| (\d+) \|/gm)].map((m) => m[1]),
      )
      const actual = new Set()
      rows.each((_, row) => {
        const cells = $(row).find("td")
        const claim = cells
          .first()
          .text()
          .match(/^(\d+) · /)
        if (claim) actual.add(claim[1])
        const evidence = cells.filter((_, el) =>
          /^(Proved|Conditional|Tested|Outside)$/.test($(el).text()),
        )
        assert.equal(evidence.length, 1)
        evidence.wrapInner('<span class="evidence ' + evidence.text().toLowerCase() + '"></span>')
      })
      assert(numbers.size)
      assert.deepEqual(actual, numbers)
    }
    if (stem === "dependencies") {
      const last = $("h2").last()
      last.nextAll().wrapAll('<details class="indirect" id="' + last.attr("id") + '"></details>')
      $("details.indirect").prepend("<summary>" + last.html() + "</summary>")
      last.remove()
    }
  }
  $("table").wrap('<div class="table" tabindex="0"></div>')
  const contents = $("h2")
    .toArray()
    .map((e) => '<a href="#' + e.attribs.id + '">' + escape($(e).text()) + "</a>")
    .join("")
  const toc = contents
    ? '<nav aria-label="Sections"><p class="label">On this page</p>' + contents + "</nav>"
    : ""
  let nav = "",
    previous
  chapters.forEach((s, i) => {
    const [section, label] = CHAPTERS[s]
    if (previous !== section) {
      nav +=
        (previous ? "</details>" : "") +
        "<details" +
        (section === group ? " open" : "") +
        "><summary>" +
        escape(section) +
        "</summary>"
      previous = section
    }
    nav +=
      '<a href="' +
      page(s) +
      '"' +
      (s === current ? ' aria-current="page"' : "") +
      "><span>" +
      pad(i + 1) +
      "</span>" +
      escape(label) +
      "</a>"
  })
  nav += "</details>"
  function adjacent(s, back) {
    if (!s) return ""
    const label = escape(CHAPTERS[s][1])
    return (
      '<a rel="' +
      (back ? "prev" : "next") +
      '" href="' +
      page(s) +
      '">' +
      (back ? "← " + label : label + " →") +
      "</a>"
    )
  }
  const vars = {
    source,
    title: escape(api ? $("h1").first().text() : title),
    body: $.html(),
    number: pad(index + 1),
    total: pad(chapters.length),
    group: api ? '<a href="api.html">API Reference</a>' : escape(group),
    nav,
    toc,
    kind:
      source === SPEC
        ? "technical specification"
        : TECHNICAL[source]
          ? "technical"
          : current.endsWith("/API.adoc")
            ? "api"
            : "guide",
    back: adjacent(api ? current : chapters[index - 1], true),
    onward: api ? "" : adjacent(chapters[index + 1], false),
  }
  return (web) =>
    Buffer.from(
      template.replace(/\{(\w+)\}/g, (_, key) =>
        key === "download"
          ? web
            ? '<a href="' + name + '.zip" download>Download ZIP ↓</a>'
            : ""
          : vars[key],
      ),
    )
}

function validate(links = []) {
  const pages = new Map(),
    refs = []
  for (const [file, data] of Object.entries(files)) {
    if (!file.endsWith(".html")) continue
    const $ = load(data.toString())
    assert(!$("[style],script,iframe").length, file)
    const ids = $("[id]")
      .toArray()
      .map((e) => e.attribs.id)
    pages.set(file, new Set(ids))
    assert.equal(ids.length, pages.get(file).size, file + " duplicate anchor")
    if (file === page(SPEC)) {
      assert($('article a[download][href="text/' + SPEC + '"]').length)
      assert(files["text/" + SPEC].equals(fs.readFileSync(SPEC)))
      checkContent($, read(SPEC))
    }
    const current = chapters.some((s) => page(s) === file) ? file : "api.html"
    for (const menu of ["Chapters", "Mobile chapters"]) {
      const entries = $('nav[aria-label="' + menu + '"] a[href$=".html"]').toArray()
      assert.deepEqual(
        entries.map((e) => [e.attribs.href, e.attribs["aria-current"]]),
        chapters.map((s) => [page(s), page(s) === current ? "page" : undefined]),
        file,
      )
    }
    $("[href],[src]").each((_, e) => refs.push([file, e.attribs.href ?? e.attribs.src]))
  }
  for (const url of links) refs.push(["index.html", url])
  for (const [from, url] of refs) {
    const [p, id] = url.split("#"),
      target = p || from
    assert(Object.hasOwn(files, target) && (!id || pages.get(target)?.has(id)), from + " → " + url)
  }
  console.log(pages.size, "pages checked")
}
function write(file, data) {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, data)
}
const links = fragments()
const generated = Object.fromEntries(
  Object.entries(generate()).map(([file, text]) => ["docs/reference/" + file, text]),
)
for (const file of Object.keys(generated))
  if (file.includes("/API-")) types.set(path.basename(file, ".adoc").slice(4), file)
for (const [key, val] of types)
  if (!types.has(key.split("-").at(-1))) types.set(key.split("-").at(-1), val)
files["style.css"] = fs.readFileSync("docs/style.css")
files["text/LICENSE.txt"] = fs.readFileSync("LICENSE")
for (const p of [...PROOF_FILES, ...Object.keys(FIXTURES)]) {
  const data = fs.readFileSync(p)
  if (FIXTURES[p]) assert.equal(hash(data), FIXTURES[p])
  files["text/" + p] = data
}
const web = {}
for (const s of new Set([...chapters, ...Object.keys(generated)])) {
  const text =
    s === SPEC
      ? read(s)
      : (generated[s] || read(s)).split("// end of offline chapter")[0].trimEnd() + "\n"
  files["text/" + s] = Buffer.from(text)
  assert(!files[page(s)], s)
  const layout = render(s, text)
  files[page(s)] = layout(false)
  if (process.argv.includes("--pages")) web[page(s)] = layout(true)
}
validate()
const zip = zipSync(
  Object.fromEntries(
    Object.keys(files)
      .sort()
      .map((k) => [k, files[k]]),
  ),
  { mtime: new Date(1980, 0, 1) },
)
for (const [file, data] of Object.entries(files)) write("dist/" + name + "/" + file, data)
write("dist/" + name + ".zip", zip)
if (process.argv.includes("--pages")) {
  Object.assign(files, web, { [name + ".zip"]: zip })
  validate(links)
  for (const [file, data] of Object.entries(files)) write("dist/pages/" + file, data)
}
