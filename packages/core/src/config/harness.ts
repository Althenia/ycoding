export * as ConfigHarness from "./harness"

import { Schema } from "effect"

const positive = Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: Number.MAX_SAFE_INTEGER }))
const nonnegative = Schema.Int.check(Schema.isBetween({ minimum: 0, maximum: Number.MAX_SAFE_INTEGER }))
const names = Schema.Array(Schema.String.check(Schema.isPattern(/\S/)))

export class Ceiling extends Schema.Class<Ceiling>("Config.Harness.Ceiling")({
  skills: Schema.optionalKey(names),
  agents: Schema.optionalKey(names),
  plugins: Schema.optionalKey(names),
  scripts: Schema.optionalKey(names),
  max_item_bytes: Schema.optionalKey(positive),
  max_items: Schema.optionalKey(positive),
}) {}

export class Info extends Schema.Class<Info>("Config.Harness")({
  enabled: Schema.optionalKey(Schema.Boolean),
  mode: Schema.optionalKey(Schema.Literals(["adaptive", "parallel", "sequential", "disabled"])),
  steps: Schema.optionalKey(positive),
  max_concurrency: Schema.optionalKey(positive),
  max_depth: Schema.optionalKey(Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: 255 }))),
  max_tokens: Schema.optionalKey(positive),
  max_latency_ms: Schema.optionalKey(positive),
  min_signals: Schema.optionalKey(nonnegative),
  recall_limit: Schema.optionalKey(nonnegative),
  ceiling: Schema.optionalKey(Ceiling),
}) {}
