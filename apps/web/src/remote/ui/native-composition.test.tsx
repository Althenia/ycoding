import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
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
