import { expect, test } from "bun:test"
import { composition, type Component } from "@ycoding-ai/remote/atelier"
import { renderToString } from "solid-js/web"
import { AtelierData, createDataView } from "./atelier-data"

const checks = {
  v: 1, id: "checks", kind: "chart", title: "Checks", text: "Recorded checks",
  columns: ["Check", "Count"], rows: [["Passed", "17"], ["Failed", "1"]],
}

function record(fields: Partial<Component> = {}) {
  const parsed = composition(["```ycoding-ui", JSON.stringify({ ...checks, ...fields }), "```"].join("\n"))
  expect(parsed.issue).toBeUndefined()
  return parsed.components[0]!
}

const render = (item: Component) => renderToString(() => <AtelierData item={item} />)

test("a signed chart shares a zero line, preserves decimal labels and offers keyboard selection", () => {
  const html = render(record({ rows: [["Before", "-4"], ["Same", "0"], ["After", "12.00"]] }))
  expect(html).toContain("Recorded checks")
  expect(html).toMatch(/--origin:\s*25%/)
  expect(html.match(/--span:\s*[^%;]+%/g)?.map(value => value.split(":")[1]!.trim())).toEqual(["25%", "0%", "75%"])
  expect(html).toContain('aria-label="Select point 3: After, Count: 12.00"')
  expect(html.match(/aria-pressed="false"/g)).toHaveLength(3)
  expect(html.match(/<button[^>]*tabindex="0"/g)).toHaveLength(1)
  expect(html.match(/<button[^>]*tabindex="-1"/g)).toHaveLength(2)
  expect(html).toContain("Select two points to compare")
  const zero = render(record({ rows: [["None", "0"]] }))
  expect(zero).toMatch(/--span:\s*0%/)
  expect(zero).not.toMatch(/Infinity|NaN|Select two/)
})

test("a diagram exposes only the recorded directed pairs, including repeated endpoints", () => {
  const html = render(record({ kind: "diagram", columns: ["Source", "Target"], rows: [["A", "B"], ["B", "C"], ["A", "B"]] }))
  expect(html.match(/aria-label="Select relationship [^"]+"/g)).toEqual([
    'aria-label="Select relationship 1: A to B"', 'aria-label="Select relationship 2: B to C"', 'aria-label="Select relationship 3: A to B"',
  ])
  expect(html).toContain("Source")
  expect(html).toContain("Target")
  expect(html).toContain("Select two relationships to compare")
})

test("sorting and filtering keep selected source rows distinct, reversible and in recorded order when cleared", () => {
  const table = record({ kind: "table", rows: [["Check", "10"], ["Check", "2"], ["Other", "-3"], ["Check", "2"]] })
  const view = createDataView(table)
  view.select(3)
  view.sort(1)
  expect(view.rows()).toEqual([2, 1, 3, 0])
  view.filter("chEck")
  expect(view.rows()).toEqual([1, 3, 0])
  view.select(1)
  view.sort(1)
  expect(view.rows()).toEqual([0, 1, 3])
  view.filter("not found")
  expect(view.rows()).toEqual([])
  expect(view.selected()).toEqual([3, 1])
  view.filter("")
  view.sort(1)
  expect(view.rows()).toEqual([0, 1, 2, 3])
  view.select(2)
  expect(view.selected()).toEqual([3, 2])
  view.select(3)
  expect(view.selected()).toEqual([2])
  expect(table.rows[0]).toEqual(["Check", "10"])
})

test("a table keeps labels, raw cell text and local controls, never active markup", () => {
  const html = render(record({ kind: "table", text: "<script>run()</script>", rows: [["<input>", ""]] }))
  expect(html).toContain("&lt;script")
  expect(html).toContain("&lt;input")
  expect(html).toContain('aria-label="Filter rows"')
  expect(html).toContain('aria-label="Sort by Count"')
  expect(html).toContain('aria-label="Select row 1"')
  expect(html).not.toMatch(/<script|<button(?![^>]*type="button")|<form|<iframe/)
})

test("the local parameter starts empty and recovers from undefined arithmetic without changing the source", () => {
  const item = record({ kind: "artifact", operation: "divide" })
  const view = createDataView(item)
  expect(view.result()).toBeUndefined()
  view.parameter(0)
  expect(view.result()).toBeUndefined()
  view.parameter(2)
  expect(view.result()).toBe(8.5)
  view.parameter(undefined)
  expect(view.result()).toBeUndefined()
  const html = render(item)
  expect(html).toContain('aria-label="Parameter"')
  expect(html).toContain('aria-label="Local result"')
  expect(html).toContain("Enter a number")
  expect(html).toContain("17")
  expect(html).toContain("Failed")
  expect(html).not.toMatch(/<form|<iframe|<script|NaN|Infinity/)
  const unsupported = render({ ...item, operation: "unsupported" })
  expect(unsupported).toContain("Recorded checks")
  expect(unsupported).not.toContain('aria-label="Parameter"')
})

test("non-data evidence stays with its owning renderer", () => {
  expect(render({ ...record(), kind: "code" })).not.toContain("Recorded checks")
})

test("interactive Focus explains an unsupported calculation without losing the data", () => {
  const item = record({ kind: "artifact", operation: "multiply" })
  const html = render({ ...item, operation: "unsupported" })
  expect(html).toContain("Calculation unavailable")
  expect(html).toContain("Passed")
  expect(render(item)).not.toContain("Calculation unavailable")
})

test("row changes report source indexes only to the active component, including clear", () => {
  const item = record({ kind: "table" })
  const changes: (readonly number[])[] = []
  const view = createDataView(item, { initialRows: [0], onRows: rows => changes.push(rows) })
  const sibling = createDataView(item)
  view.sort(1)
  view.filter("failed")
  view.select(view.rows()[0]!)
  view.select(0)
  view.clear()
  expect(changes).toEqual([[0, 1], [1], []])
  expect(sibling.selected()).toEqual([])
})
