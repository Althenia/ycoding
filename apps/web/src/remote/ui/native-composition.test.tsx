import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { NativeContent } from "./native-composition"
import { Markdown } from "./markdown"

const line = { v: 1, id: "selection", kind: "code", title: "Selection by ID", text: "return byId.get(id)" }
const start = ["Review the change.", "", "```ycoding-ui", JSON.stringify(line)].join("\n")
const answer = (text: string) => renderToString(() => <Markdown assistant={{ messageID: "msg_reply", ordinal: 2 }} text={text} />)

test("only assistant content promotes a valid composition, without replacing surrounding prose or losing the source", () => {
  const text = `${start}\n\u0060\u0060\u0060\n\nKeep this row.`
  const html = answer(text)
  expect(html).toMatch(/Review the change[\s\S]+data-component="selection"[\s\S]+Keep this row/)
  expect(html).toContain("Model composition")
  expect(html).toContain("Expand Selection by ID")
  expect(html).toContain("Copy code")
  expect(renderToString(() => <Markdown text={text} />)).not.toContain("data-component=")
  expect(answer("````md\n" + text + "\n````")).not.toContain("data-component=")
})

test("a progressive component keeps its identity beside an incomplete, malformed, duplicate or future sibling", () => {
  for (const [tail, issue] of [["\n{", "Partial"], ["\n{\n```", "Malformed"], [`\n${JSON.stringify(line)}\n\u0060\u0060\u0060`, "Malformed"], ['\n{"v":9}\n```', "Unsupported"]] as const) {
    const html = answer(start + tail)
    expect(html.match(/data-component="selection"/g)).toHaveLength(1)
    expect(html).toContain(issue)
    expect(html).toContain("return byId.get(id)")
  }
})

test("a generated action stays inert readable text, not a browser command", () => {
  const html = answer(["```ycoding-ui", JSON.stringify({ ...line, action: "submit", text: "<script>doWork()</script>" }), "```"].join("\n"))
  expect(html).toContain("Malformed")
  expect(html).toContain("doWork")
  expect(html).not.toMatch(/<script|<iframe|data-component=/)
})

test("interactive Focus keeps tool output selectable and each expansion local", () => {
  const tool = { ...line, kind: "tool", text: "first\n<script>run()</script>" }
  const html = answer(["```ycoding-ui", JSON.stringify(tool), JSON.stringify({ ...line, id: "other" }), "```"].join("\n"))
  expect(html).toContain('aria-label="Select line 2"')
  expect(html).toContain("&lt;script")
  expect(html.match(/aria-haspopup="dialog" aria-expanded="false"/g)).toHaveLength(2)
  expect(html).not.toMatch(/<script|<dialog|<iframe/)
})

test("inspection restores original rows without selecting an unrelated row or notifying on mount", () => {
  const item = { ...line, kind: "table", columns: ["Check"], rows: [["First"], ["Second"]] }
  const changes: (readonly number[])[] = []
  const html = renderToString(() => <NativeContent item={item} initialRows={[1, 1, 5]} onRows={rows => changes.push(rows)} />)
  expect(html).toMatch(/aria-label="Select row 2" aria-pressed="true"/)
  expect(html).toContain("Select another row to compare")
  expect(changes).toEqual([])
})

test("inspection restores the exact line on its page and the correct side of a comparison", () => {
  const item = { ...line, columns: [], rows: [], text: "first\n".repeat(100) + "last" }
  const html = renderToString(() => <NativeContent item={item} initialLine={{ number: 101, text: "last" }} />)
  expect(html).toMatch(/aria-label="Select line 101"[^>]*aria-pressed="true"/)
  const diff = { ...item, kind: "diff", text: "@@ -1 +1 @@\n-old\n+new" }
  const compare = (text: string) => renderToString(() => <NativeContent item={diff} initialLine={{ side: "After", number: 1, text }} />)
  expect(compare("new")).toMatch(/aria-label="Select after line 1"[^>]*aria-pressed="true"/)
  expect(compare("old")).not.toMatch(/aria-label="Select [^"]+"[^>]*aria-pressed="true"/)
})
