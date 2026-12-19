import { expect, test } from "bun:test"
import { AtelierStream } from "@ycoding-ai/remote/atelier"
import { compareRows } from "./history"

const precisionSource = [
  "```ycoding-ui",
  JSON.stringify({
    v: 2,
    op: "create",
    id: "r09-check",
    kind: "simulator",
    title: "R09 precision",
    fallback: "Checks precision and boolean differences.",
    inputs: [
      { id: "amount", type: "slider", label: "Amount", min: 0, max: 10, step: 0.001, default: 1.001, unit: "mm" },
      { id: "enabled", type: "toggle", label: "Enabled", default: false },
    ],
    nodes: [
      { id: "rounded", label: "Rounded amount", expr: { ref: "amount" }, unit: "mm", round: 2 },
      { id: "flag", label: "Flag", expr: { ref: "enabled" } },
    ],
    views: [{ id: "main", type: "values", items: ["rounded", "flag"] }],
  }),
  "```",
].join("\n")

const spec = AtelierStream.compile(precisionSource).blocks[0]!.spec

test("small numeric deltas that format identically still report changed", () => {
  const rows = compareRows(spec, { amount: 1.001, enabled: false }, { amount: 1.002, enabled: false })
  const rounded = rows.find(row => row.id === "rounded")!
  expect(rounded.left).toBe(rounded.right)
  expect(rounded.changed).toBe(true)
})

test("opposite booleans report changed with no numeric ratio", () => {
  const rows = compareRows(spec, { amount: 1, enabled: false }, { amount: 1, enabled: true })
  const flag = rows.find(row => row.id === "flag")!
  expect(flag.changed).toBe(true)
  expect(flag.ratio).toBeUndefined()
})

test("identical raw values report unchanged", () => {
  const rows = compareRows(spec, { amount: 1.5, enabled: true }, { amount: 1.5, enabled: true })
  expect(rows.every(row => row.changed === false)).toBe(true)
})
