import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { foldRecallEvents, recallDetails } from "../presentation/cue-recall"
import { foldLifecycleEvents } from "../../../../shared/src/client/lifecycle"
import { LifecycleBody, LifecycleEntryView, RecallBody, RecallEntryView } from "./recall-entry"

const injected = (id: string, extra: Record<string, unknown> = {}) => ({
  kind: "memory",
  id,
  stage: "injected",
  method: "rrf",
  scores: { bm25: 1.5, semantic: 0.25, rrf: 0.03, rank: 0 },
  reason: "matched cue",
  source: { id: `memory:repository/${id}`, revision: "sha256:abc" },
  okf: { type: "Decision", trust: "trusted", freshness: "fresh", lifecycle: "active" },
  ...extra,
})
const entry = foldRecallEvents([
  { type: "session.cue.detected", id: "evt_c", created: 15, data: { sessionID: "ses_a", cueID: "c1", kind: "command", subject: "cargo build" } },
  { type: "session.recall.recorded", id: "recall_1", created: 20, data: { sessionID: "ses_a", key: "k1", trigger: "cue", cueID: "c1", methods: ["cue", "rrf"], outcome: "injected", elapsedMs: 18, injectedTokens: 340, items: [injected("build/linker"), injected("old/note", { stage: "rejected", rejection: "stale" })] } },
]).entries[0]!

test("collapsed entry exposes the summary, elapsed time and injected tokens in one disclosure button", () => {
  const html = renderToString(() => <RecallEntryView entry={entry} />)
  expect(html).toContain('aria-label="Recalled 1 memory: build/linker · command cargo build · 18 ms · ~340 tokens"')
  expect(html).toContain('aria-expanded="false"')
  expect(html).toContain("18 ms · ~340 tokens")
  expect(html).not.toContain("matched cue terms")
  expect(html).toContain('aria-hidden="true"')
})

test("expanded body lists cue, method, relevance, provenance, trust, freshness and lifecycle; rejections stay folded", () => {
  const html = renderToString(() => <RecallBody entry={entry} onInspect={() => undefined} />)
  for (const text of ["command · cargo build", "cue, rrf", "bm25 1.5 · semantic 0.25 · rrf 0.03 · rank 1", "memory:repository/build/linker @ sha256:abc", "trusted", "fresh", "active", "Inspect"]) expect(html).toContain(text)
  expect(html).toContain("1 not injected · 2 candidates · 1 selected · 1 injected")
  expect(html).toContain('aria-expanded="false"')
})

test("a cue whose recall abstains renders a collapsed No match entry with the abstention in its body", () => {
  const missed = foldRecallEvents([
    { type: "session.cue.detected", id: "evt_c", created: 15, data: { sessionID: "ses_a", cueID: "c1", kind: "path", subject: "src/other.rs" } },
    { type: "session.recall.recorded", id: "recall_2", created: 20, data: { sessionID: "ses_a", key: "k2", trigger: "cue", cueID: "c1", methods: ["cue"], outcome: "abstained", abstention: "no_match", elapsedMs: 4, injectedTokens: 0, items: [{ ...injected("path-guide"), kind: "skill", method: "cue", stage: "rejected", rejection: "duplicate" }] } },
  ]).entries[0]!
  const html = renderToString(() => <RecallEntryView entry={missed} />)
  expect(html).toContain('aria-label="No match · file path src/other.rs · 4 ms · ~0 tokens"')
  expect(html).toContain('data-outcome="abstained"')
  const body = renderToString(() => <RecallBody entry={missed} />)
  expect(body).toContain("no match · no_match")
  expect(body).toContain("file path · src/other.rs")
})

test("a memory brought in by a tool error or a path says so in plain words", () => {
  for (const [kind, subject, reason, title, cue, words] of [
    ["tool_error", "shell", "tool-error", "Recalled 1 memory: facts/writer · tool error in shell", "tool error · shell", "tool error"],
    ["path", "apps/store/writer.rs", "path", "Recalled 1 memory: facts/writer · file path apps/store/writer.rs", "file path · apps/store/writer.rs", "file path"],
  ] as const) {
    const shown = foldRecallEvents([
      { type: "session.cue.detected", id: "evt_c", created: 15, data: { sessionID: "ses_a", cueID: "c1", kind, subject } },
      { type: "session.recall.recorded", id: "recall_3", created: 20, data: { sessionID: "ses_a", key: "k3", trigger: "cue", cueID: "c1", methods: ["exact"], outcome: "injected", elapsedMs: 3, injectedTokens: 12, items: [{ ...injected("facts/writer"), method: "exact", reason, scores: undefined }] } },
    ]).entries[0]!
    expect(renderToString(() => <RecallEntryView entry={shown} />)).toContain(`aria-label="${title} · 3 ms · ~12 tokens"`)
    const body = renderToString(() => <RecallBody entry={shown} />)
    expect(body).toContain(cue)
    expect(recallDetails(shown).items[0]!.rows).toContainEqual({ label: "reason", value: words })
    expect(body).not.toContain(reason === "path" ? "exact-" : "tool-error")
    expect(body).not.toContain("tool_error")
  }
})

const passage = { startByte: 0, endByte: 13, chunk: "8c".repeat(32), digest: "a5".repeat(32) }
const fused = { ...passage, rank: 3, bm25: 1.8, semantic: 0, rrf: 0.04, bm25Rank: 1, semanticRank: 8, exactRank: 2, decision: "fused" } as const
const recorded = (...items: ReturnType<typeof injected>[]) => foldRecallEvents([{
  type: "session.recall.recorded", id: "recall_passage", created: 42,
  data: { sessionID: "ses_a", key: "passage", trigger: "prompt", methods: ["bm25", "semantic", "exact", "rrf"], outcome: "injected", elapsedMs: 8, injectedTokens: 9, items },
}]).entries[0]!

test("recorded source ranks stay one-based and distinct from the final rank, including the zero byte boundary", () => {
  const scores = fused
  const receipt = recorded(injected("first", { scores }), injected("second", { scores: { rank: 0, exactRank: 1 } }),
    injected("ignored", { stage: "rejected", rejection: "stale", scores: { semantic: -0.5, semanticRank: 32, decision: "below_threshold" } }))
  expect(receipt.items[0]!.scores).toEqual(scores)
  const details = recallDetails(receipt)
  expect(details.items.map(item => item.title)).toEqual(["memory first", "memory second"])
  expect(details.items[0]!.target).toEqual({ kind: "memory", id: "first", sourceID: "memory:repository/first", revision: "sha256:abc" })
  expect(details.items[0]!.rows).toContainEqual({ label: "relevance", value: "bm25 1.8 · semantic 0 · rrf 0.04 · rank 4" })
  expect(details.items[0]!.rows).toContainEqual({ label: "source ranks", value: "BM25 1 · semantic 8 · exact 2" })
  expect(details.items[0]!.rows).toContainEqual({ label: "UTF-8 bytes", value: "[0, 13)" })
  expect(details.items[1]!.rows).toContainEqual({ label: "source ranks", value: "exact 1" })
  expect(details.withheld[0]!.rows).toContainEqual({ label: "source ranks", value: "semantic 32" })
  expect(details.withheld[0]!.rows).toContainEqual({ label: "route", value: "below threshold" })
  expect(details.items[0]!.rows).toContainEqual({ label: "route", value: "fused" })
  expect(details.items[0]!.rows).toContainEqual({ label: "chunk", value: passage.chunk })
  expect(details.items[0]!.rows).toContainEqual({ label: "digest", value: passage.digest })
  const html = renderToString(() => <RecallBody entry={receipt} />)
  for (const text of ["BM25 1 · semantic 8 · exact 2", "UTF-8 bytes", "[0, 13)", passage.chunk, passage.digest, "1 not injected · 3 candidates · 2 selected · 2 injected"]) expect(html).toContain(text)
  expect(renderToString(() => <RecallEntryView entry={receipt} />)).toContain('aria-label="Recalled 2 memories: first, second · 8 ms · ~9 tokens"')
})

test("a chunk on its own and every recorded semantic decision carry no invented passage or score", () => {
  const item = (scores: Record<string, unknown>) => recallDetails(recorded(injected("sample", { scores }))).items[0]!
  for (const decision of ["exact", "skipped", "unavailable", "pending", "missing", "failed", "evicted", "below_threshold", "measured", "semantic", "fused", "excluded"]) {
    const evidence = decision === "semantic" ? { semantic: 0.6, semanticRank: 1 } : decision === "fused" ? fused : {}
    const rows = item({ ...evidence, decision }).rows
    expect(rows).toContainEqual({ label: "route", value: decision.replaceAll("_", " ") })
  }
  const standalone = item({ chunk: passage.chunk })
  expect(standalone.rows).toContainEqual({ label: "chunk", value: passage.chunk })
  expect(standalone.rows.map(row => row.label)).toEqual(["method", "reason", "source", "chunk", "type", "trust", "freshness", "lifecycle"])
  for (const damage of [{ startByte: 13 }, { endByte: 0 }, { endByte: undefined }, { startByte: undefined }, { chunk: undefined }, { digest: undefined },
    { digest: "a".repeat(63) }, { digest: "a".repeat(65) }, { digest: "g".repeat(64) }, { chunk: "C".repeat(64) }, { digest: "sha256:" + passage.digest }]) {
    const labels = item({ ...passage, ...damage }).rows.map(row => row.label)
    expect(labels).not.toContain("UTF-8 bytes")
    expect(labels).not.toContain("digest")
  }
  for (const decision of ["fused", "semantic", "untrusted", "\u202e", "private note", "__proto__", "EXACT", "", null]) {
    const labels = item({ decision, semanticRank: 3, bm25Rank: 1 }).rows.map(row => row.label)
    expect(labels).not.toContain("route")
    expect(labels).not.toContain("source ranks")
  }
})

test("unreported or malformed score fields do not add a source rank, passage, or score to historical receipts", () => {
  const legacy = recallDetails(entry).items[0]!.rows
  expect(legacy.map(row => row.label)).toEqual(["method", "relevance", "reason", "source", "type", "trust", "freshness", "lifecycle"])
  for (const scores of [{}, { bm25Rank: 0, semanticRank: -1, exactRank: 0.5 }, { exactRank: "2", bm25Rank: 2 ** 53, semanticRank: Number.POSITIVE_INFINITY },
    { startByte: -1, endByte: 14 }, { startByte: 4, endByte: 3 }, { startByte: 1.5, endByte: 10 }, { startByte: 0, endByte: 2 ** 53 }]) {
    const receipt = recorded(injected("legacy", { scores }))
    expect(receipt.items[0]!.scores).toBeUndefined()
    expect(recallDetails(receipt).items[0]!.rows.map(row => row.label)).toEqual(["method", "reason", "source", "type", "trust", "freshness", "lifecycle"])
  }
})

const lifecycle = foldLifecycleEvents([{ type: "session.lifecycle.recorded", id: "lc_1", created: 5, data: { sessionID: "ses_a", step: 3, decision: "recover", basis: "silent", recovery: true, recalled: false } }]).entries[0]!

test("lifecycle entry renders collapsed from the record and lists its details", () => {
  const html = renderToString(() => <LifecycleEntryView entry={lifecycle} />)
  expect(html).toContain('aria-label="Retried for a reply · step 3 · no reply"')
  expect(html).toContain('aria-expanded="false"')
  const body = renderToString(() => <LifecycleBody entry={lifecycle} />)
  for (const text of ["recovery step", "no reply", "recover"]) expect(body).toContain(text)
})
