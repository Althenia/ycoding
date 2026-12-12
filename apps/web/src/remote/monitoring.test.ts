import { expect, test } from "bun:test"
import { readMonitoring } from "./monitoring"

test("monitoring keeps live separate from stale history and defaults absent lists", () => {
  expect(readMonitoring({ scope: "machine", live: { state: "stalled", observedAtMs: 123 }, historical: { availability: "stale", generatedAtMs: 100 } })).toEqual({
    scope: "machine", live: { state: "stalled", observedAtMs: 123 }, historical: { availability: "stale", generatedAtMs: 100, rows: [], incidents: [], regressions: [] },
  })
})

test("monitoring rejects malformed or non-machine observations", () => {
  expect(readMonitoring({ scope: "session", live: { state: "healthy", observedAtMs: 1 }, historical: { availability: "fresh" } })).toBeUndefined()
  expect(readMonitoring({ scope: "machine", live: { state: "healthy", observedAtMs: 1 }, historical: { availability: "fresh", rows: [{}] } })).toBeUndefined()
  expect(readMonitoring({ scope: "machine", live: { state: "healthy", observedAtMs: 1 }, historical: { availability: "fresh", rows: [{ metric: "latency", samples: 2, failures: 0, mean: 1 }] } })).toBeUndefined()
})

test("monitoring preserves optional provider measurements and row units", () => {
  const result = readMonitoring({ scope: "machine", live: { state: "healthy", observedAtMs: 10 }, historical: { availability: "fresh", rows: [{ metric: "latency", unit: "ms", samples: 2, failures: 0, mean: 4 }] }, provider: { availability: "stale", samples: 3, firstTokenP95Ms: 12 } })
  expect(result?.historical.rows[0]?.unit).toBe("ms")
  expect(result?.provider).toEqual({ availability: "stale", samples: 3, firstTokenP95Ms: 12 })
})

test("monitoring preserves evidence dimensions without requiring a baseline build", () => {
  const incident = { metric: "latency", outcome: "failed", atMs: 10, precedingSamples: 2, class: "correlated", keyMatches: 1, occurrences: 3 }
  const regression = { metric: "latency", baselineVersion: "1", baselineSamples: 4, currentSamples: 5, changeFraction: 0.2, workload: 8, matchedHours: 2 }
  const row = { metric: "latency", unit: "ms", samples: 2, failures: 0, mean: 4, generatedAtMs: 12, windowStartMs: 1 }
  const result = readMonitoring({ scope: "machine", live: { state: "healthy", observedAtMs: 10 }, historical: { availability: "fresh", rows: [row], incidents: [incident], regressions: [regression] } })
  expect(result?.historical).toMatchObject({ rows: [row], incidents: [incident], regressions: [regression] })
})
