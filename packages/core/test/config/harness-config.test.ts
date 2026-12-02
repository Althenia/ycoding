import { expect, test } from "bun:test"
import { Schema } from "effect"
import { Config } from "@ycoding-ai/core/config"

test("native configuration fields accept only valid harness and prediction values", () => {
  const decode = Schema.decodeUnknownSync(Config.Info, { onExcessProperty: "error" })
  for (const mode of ["adaptive", "parallel", "sequential", "disabled"]) {
    expect(() => decode({
      harness: { enabled: true, mode, steps: 1, max_concurrency: 1, max_depth: 255, max_tokens: 1, max_latency_ms: 1, min_signals: 0, recall_limit: 0, ceiling: { skills: ["skill"], agents: ["agent"], plugins: ["plugin"], scripts: ["script"], max_item_bytes: 1, max_items: 1 } },
      prediction: { enabled: true, memory: false },
      extensions: [null, { arbitrary: true }],
    })).not.toThrow()
  }
  for (const value of [
    { mode: "unknown" }, { enabled: null }, { max_depth: 0 }, { max_depth: 256 }, { min_signals: -1 }, { recall_limit: -1 },
    ...["steps", "max_concurrency", "max_tokens", "max_latency_ms"].map((key) => ({ [key]: 0 })),
    ...["skills", "agents", "plugins", "scripts"].map((key) => ({ ceiling: { [key]: ["  "] } })),
    { ceiling: { max_item_bytes: 0 } }, { ceiling: { max_items: 0 } }, { extra: true },
  ]) expect(() => decode({ harness: value })).toThrow()
  expect(() => decode({ prediction: { enabled: "yes" } })).toThrow()
  expect(() => decode({ prediction: { unknown: true } })).toThrow()
  expect(() => decode({ extensions: {} })).toThrow()
})
