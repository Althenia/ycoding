import { expect, test } from "bun:test"
import { createComponent } from "solid-js"
import { renderToString } from "solid-js/web"
import { Markdown, MarkdownLinkContext, fencedMarkdown, safeHref, tableToMarkdown } from "./markdown"
import { detectTranscriptLinks, matchesCapturedFile, parseFileReference, previewImageMime, resolveFileReference } from "./transcript-links"

const render = (text: string) => renderToString(() => createComponent(Markdown, { text }))

test("allows only navigable links, and never loads image or script protocols", () => {
  expect(safeHref("https://example.com/a")).toBe("https://example.com/a")
  expect(safeHref("mailto:person@example.com")).toBe("mailto:person@example.com")
  for (const url of ["javascript:alert(1)", "data:text/html,<script>alert(1)</script>", "vbscript:alert(1)", "file:///etc/passwd", "//example.com", "JaVaScRiPt:alert(1)"]) {
    expect(safeHref(url)).toBeUndefined()
  }
})

test("renders headings, lists, inline code, emphasis, links and tables as semantic elements", () => {
  const html = render("## Plan\n\n1. First `npm test`\n2. **Second** and *third*\n\n- [x] done\n- [ ] open\n\n| Name | Value |\n| --- | --- |\n| a | `b` |\n\n[docs](https://example.com/docs)")
  expect(html).toMatch(/role="heading"[^>]*aria-level="2"[^>]*>Plan<|aria-level="2"[^>]*role="heading"[^>]*>Plan</)
  expect(html).toContain("<ol")
  expect(html).toContain("<code>npm test</code>")
  expect(html).toContain("<strong>Second</strong>")
  expect(html).toContain("<em>third</em>")
  expect(html).toContain("<ul")
  expect(html).toMatch(/<input[^>]*type="checkbox"[^>]*aria-label="Completed task"|aria-label="Completed task"[^>]*type="checkbox"/)
  expect(html).toContain("<table")
  expect(html).toMatch(/<th[^>]*>Name<\/th>/)
  expect(html).toContain("<code>b</code>")
  expect(html).toMatch(/<a href="https:\/\/example.com\/docs" target="_blank" rel="noopener noreferrer"/)
})

test("keeps raw HTML and dangerous links inert", () => {
  const html = render("<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n[click](javascript:alert(1)) and ![pic](data:image/png;base64,AAAA) and [ok](https://example.com)\n\n<a href=\"javascript:alert(2)\">raw</a>")
  expect(html).not.toContain("<script")
  expect(html).not.toContain("<img")
  expect(html).not.toMatch(/<a\b[^>]*href="javascript:/i)
  expect(html).not.toMatch(/<a\b[^>]*href="data:/i)
  expect(html).toContain("&lt;script>alert(1)")
  expect(html).toContain("click")
  expect(html).toContain("href=\"https://example.com/\"")
})

test("fences render a card with the </> icon, the language label, a Wrap lines toggle and a Copy code button", () => {
  const html = render("``` ts  \n  const answer = 42\n\n    return answer\n```\n\n```\nplain\n```\n\n```cobol\nDISPLAY 1\n```")
  const cards = html.split("transcript-md__code\"").slice(1)
  expect(cards).toHaveLength(3)
  expect(cards.map((card) => card.match(/transcript-md__code-lang[^>]*>.*?<span[^>]*>([^<]*)<\/span><\/span>/)?.[1])).toEqual(["TypeScript", "Code", "Code"])
  for (const card of cards) {
    expect(card).toContain("<svg")
    expect(card).toMatch(/data-action="wrap"[^>]*aria-pressed="false"|aria-pressed="false"[^>]*data-action="wrap"/)
    expect(card).toContain("Wrap lines")
    const copy = card.match(/<button[^>]*data-action="copy"[^>]*>[\s\S]*?<\/button>/)?.[0]
    expect(copy).toContain('aria-label="Copy code"')
    expect(copy).toContain('data-tooltip="Copy code"')
    expect(copy).toContain("<svg")
    expect(copy?.replace(/<[^>]+>/g, "").trim()).toBe("")
  }
  expect(cards[0]).toContain("code-token code-token--keyword")
  expect(cards[0]).toContain("code-token--number")
  expect(cards[2]).not.toContain("code-token--")
  expect(html.replace(/<[^>]+>/g, "")).toContain("  const answer = 42\n\n    return answer")
})

test("language labels cover every alias and keep the raw code text intact", () => {
  const labels: Record<string, string> = { md: "Markdown", markdown: "Markdown", ts: "TypeScript", tsx: "TypeScript", typescript: "TypeScript", js: "JavaScript", jsx: "JavaScript", javascript: "JavaScript", rs: "Rust", rust: "Rust", py: "Python", python: "Python", json: "JSON", sh: "Bash", bash: "Bash", shell: "Bash", zsh: "Bash" }
  for (const [alias, label] of Object.entries(labels)) {
    const html = render(`\`\`\`${alias}\nx\n\`\`\``)
    expect(html, alias).toContain(`<span>${label}</span>`)
    expect(html.replace(/<[^>]+>/g, "")).toContain("x")
  }
})

test("a fenced block's text content equals the raw code", () => {
  const code = "const s = \"<b>&</b>\"; // 1 < 2\nif (a && b) { return `x${y}` }"
  const html = render(`\`\`\`ts\n${code}\n\`\`\``)
  const body = html.slice(html.indexOf("<pre"), html.indexOf("</pre>"))
  const decoded = body.replace(/<[^>]+>/g, "").replaceAll("&lt;", "<").replaceAll("&gt;", ">").replaceAll("&quot;", "\"").replaceAll("&#39;", "'").replaceAll("&amp;", "&")
  expect(decoded).toBe(code)
})

test("preserves column alignment on th/td and renders a Copy table button", () => {
  const html = render("| Left | Center | Right |\n| :--- | :---: | ---: |\n| a | b | c |")
  expect(html).toContain('data-action="copy-table"')
  expect(html).toContain("Copy table")
  expect(html).toContain('data-align="left"')
  expect(html).toContain('data-align="center"')
  expect(html).toContain('data-align="right"')
  expect(html).toContain("text-align:center")
  expect(html).toContain("text-align:right")
})

test("serializes canonical Markdown tables and fences with literal content", () => {
  const md = tableToMarkdown({
    header: [{ text: "Name" }, { text: "Count" }, { text: "Notes" }],
    align: ["left", "right", "center"],
    rows: [
      [{ text: "alpha" }, { text: "12" }, { text: "a | b" }],
      [{ text: "beta" }, { text: "3" }, { text: "line1\nline2" }],
    ],
  })
  expect(md).toBe(
    "| Name | Count | Notes |\n| :--- | ---: | :---: |\n| alpha | 12 | a \\| b |\n| beta | 3 | line1<br>line2 |",
  )
  expect(fencedMarkdown("a\n  b", "ts")).toBe("```ts\na\n  b\n```")
  expect(fencedMarkdown("x ``` y", undefined)).toBe("````\nx ``` y\n````")
})

test("file preview only recognizes safe raster image signatures", () => {
  expect(previewImageMime(Uint8Array.of(137, 80, 78, 71, 13, 10, 26, 10))).toBe("image/png")
  expect(previewImageMime(new TextEncoder().encode("<svg onload=alert(1)>"))).toBeUndefined()
  expect(previewImageMime(new TextEncoder().encode("<html>"))).toBeUndefined()
})

test("captured changes match the resolved Session path, not an unrelated suffix", () => {
  const reference = resolveFileReference(parseFileReference("/other/src/item.ts:3")!, "/work/project")
  expect(matchesCapturedFile(reference, "src/item.ts", "/work/project")).toBe(false)
  const inSession = resolveFileReference(parseFileReference("./src/item.ts:3")!, "/work/project")
  expect(matchesCapturedFile(inSession, "src/item.ts", "/work/project")).toBe(true)
  expect(matchesCapturedFile(inSession, "/work/project/src/item.ts", "/work/project")).toBe(true)
})

test("detects https URLs, file URLs, and relative/absolute path:line:col references safely", () => {
  const segments = detectTranscriptLinks("See https://example.com/docs, file:///repo/src/a.ts:10:2, and apps/web/src/app.tsx:42:7.")
  expect(segments.filter((segment) => segment.kind !== "text")).toEqual([
    { kind: "url", text: "https://example.com/docs", href: "https://example.com/docs" },
    { kind: "file", text: "file:///repo/src/a.ts:10:2", reference: { raw: "file:///repo/src/a.ts:10:2", path: "/repo/src/a.ts", line: 10, column: 2 } },
    { kind: "file", text: "apps/web/src/app.tsx:42:7", reference: { raw: "apps/web/src/app.tsx:42:7", path: "apps/web/src/app.tsx", line: 42, column: 7 } },
  ])

  expect(parseFileReference("file:///workspace/caf%C3%A9.txt:2")?.path).toBe("/workspace/café.txt")
  expect(parseFileReference("file:///workspace/%00.txt")?.path).toBe("/workspace/%00.txt")
  expect(parseFileReference("file://other-host/workspace/item.txt")).toBeUndefined()
  const relative = parseFileReference("./src/remote/ui/markdown.tsx:120")
  expect(relative).toEqual({ raw: "./src/remote/ui/markdown.tsx:120", path: "./src/remote/ui/markdown.tsx", line: 120 })
  expect(resolveFileReference(relative!, "/Users/dev/ycoding")).toMatchObject({
    resolvedPath: "/Users/dev/ycoding/src/remote/ui/markdown.tsx",
    display: "/Users/dev/ycoding/src/remote/ui/markdown.tsx:120",
  })

  const linked = renderToString(() => createComponent(MarkdownLinkContext.Provider, {
    value: { onOpenFile: () => undefined },
    get children() { return createComponent(Markdown, { text: "Open [local](file:///etc/hosts) or `src/index.ts:12:4` or https://ycoding.ai or /help or 1/2.5" }) },
  }))
  expect(linked).not.toMatch(/<a\b[^>]*href="file:/i)
  expect(linked).toContain('data-file-ref="/etc/hosts"')
  expect(linked).toContain('data-file-ref="src/index.ts:12:4"')
  expect(linked).toContain('href="https://ycoding.ai/"')
  expect(linked).not.toContain('data-file-ref="/help"')
  expect(linked).not.toContain('data-file-ref="1/2.5"')
  expect(render("Open `src/index.ts:12:4`")).not.toContain("data-file-ref")
  expect(render("Visit https://ycoding.ai/docs and [label](https://ycoding.ai/a) now").match(/<a\b/g)?.length).toBe(2)
})

test("artifact links include bare filenames in explicit Markdown links and image destinations", () => {
  const html = renderToString(() => createComponent(MarkdownLinkContext.Provider, {
    value: { onOpenFile: () => undefined, baseDirectory: () => "/workspace" },
    get children() { return createComponent(Markdown, { text: "[Report](index.html) ![Result](evidence/screen.png) [Remote](https://example.com) [Ignore](javascript:alert)" }) },
  }))
  expect(html).toContain('data-file-ref="/workspace/index.html"')
  expect(html).toContain('data-file-ref="/workspace/evidence/screen.png"')
  expect(html).toContain('href="https://example.com/"')
  expect(html).not.toMatch(/(?:href|data-file-ref)="[^"]*javascript:/)
  expect(detectTranscriptLinks("See example.com or v1.2").some((part) => part.kind === "file")).toBe(false)
})
