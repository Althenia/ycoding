import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { EvidenceSource } from "./evidence-source"

test("source keeps indentation and blank lines, with one keyboard entry into the numbered lines", () => {
  const html = renderToString(() => <EvidenceSource kind="code" path="src/selection.ts" language="TypeScript" text={"  const index = 1\r\n\r\n  return rows[index]\r\n"} />)
  expect(html).toContain("src/selection.ts")
  expect(html).toContain("  const index = 1")
  expect(html).toContain("  return rows[index]")
  expect(html.match(/aria-label="Select line \d+"/g)).toEqual(['aria-label="Select line 1"', 'aria-label="Select line 2"', 'aria-label="Select line 3"'])
  expect(html).toMatch(/<button[^>]*aria-label="Select line 1"[^>]*tabindex="0"/)
  expect(html).toMatch(/<button[^>]*aria-label="Select line 2"[^>]*tabindex="-1"/)
  expect(html).toMatch(/<button[^>]*aria-label="Wrap lines"[^>]*aria-pressed="true"/)
  expect(html).toContain('aria-label="Filter lines"')
  expect(html).not.toContain('aria-label="Compare lines"')
  expect(html).not.toMatch(/<button(?![^>]*type="button")/)
})

test("terminal output is readable as recorded, without interpreting markup, links or diff-like text", () => {
  const html = renderToString(() => <EvidenceSource kind="terminal" text={'17 passed, 1 failed\n<script>report()</script>\n@@ -1 +1 @@\n-old\n+new\nhttps://example.org'} />)
  expect(html).toContain("17 passed, 1 failed")
  expect(html).toContain("&lt;script")
  expect(html).toContain("https://example.org")
  expect(html).not.toMatch(/<script|<a\b|aria-label="Compare lines"/)
})

test("a recorded patch opens as raw text including metadata, with comparison available for a valid hunk", () => {
  const patch = "--- a/selection.ts\n+++ b/selection.ts\n@@ -4 +7 @@\n-return byId.get(id)\n+return rows[index]\n\\ No newline at end of file"
  const html = renderToString(() => <EvidenceSource kind="diff" text={patch} />)
  for (const line of patch.split("\n")) expect(html).toContain(line)
  expect(html).toMatch(/<button[^>]*aria-label="Compare lines"[^>]*aria-pressed="false"/)
})

test("an incomplete patch retains its evidence without offering an invented comparison", () => {
  const html = renderToString(() => <EvidenceSource kind="diff" text={"@@ -1 +1 @@\n-only the old line"} />)
  expect(html).toContain("-only the old line")
  expect(html).not.toContain('aria-label="Compare lines"')
})

test("empty evidence does not invent a first line", () => {
  const html = renderToString(() => <EvidenceSource kind="terminal" text="" />)
  expect(html).toContain("No recorded lines")
  expect(html).not.toContain('aria-label="Select line 1"')
})

test("long output bounds the mounted lines and exposes navigation to the remaining evidence", () => {
  const text = Array.from({ length: 101 }, (_, index) => `record ${index + 1}`).join("\n")
  const html = renderToString(() => <EvidenceSource kind="terminal" text={text} />)
  expect(html).toContain("record 100")
  expect(html).not.toContain("record 101")
  expect(html).toContain('aria-label="Next lines"')
  expect(html).toMatch(/<button[^>]*aria-label="Previous lines"[^>]*aria-disabled="true"/)
  expect(html).toMatch(/<button[^>]*aria-label="Next lines"[^>]*aria-disabled="false"/)
})

test("interactive Focus explains unavailable comparison beside literal diff evidence", () => {
  const render = (text: string) => renderToString(() => <EvidenceSource kind="diff" text={text} />)
  const html = render("@@ -1 +1 @@\n-old")
  expect(html).toContain("Line comparison unavailable")
  expect(html).toContain("-old")
  expect(render("@@ -1 +1 @@\n-old\n+new")).not.toContain("Line comparison unavailable")
})
