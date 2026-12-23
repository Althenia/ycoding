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

const lifecycle = foldLifecycleEvents([{ type: "session.lifecycle.recorded", id: "lc_1", created: 5, data: { sessionID: "ses_a", step: 3, decision: "recover", basis: "silent", recovery: true, recalled: false } }]).entries[0]!

test("lifecycle entry renders collapsed from the record and lists its details", () => {
  const html = renderToString(() => <LifecycleEntryView entry={lifecycle} />)
  expect(html).toContain('aria-label="Retried for a reply · step 3 · no reply"')
  expect(html).toContain('aria-expanded="false"')
  const body = renderToString(() => <LifecycleBody entry={lifecycle} />)
  for (const text of ["recovery step", "no reply", "recover"]) expect(body).toContain(text)
})
