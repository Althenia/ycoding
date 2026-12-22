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

test("monitoring preserves optional live rssBytes and cpuPct, keeps zero values, and rejects malformed values", () => {
  const withMetrics = readMonitoring({
    scope: "machine",
    live: { state: "healthy", observedAtMs: 100, rssBytes: 402_653_184, cpuPct: 6.8 },
    historical: { availability: "fresh" },
  })
  expect(withMetrics?.live).toEqual({ state: "healthy", observedAtMs: 100, rssBytes: 402_653_184, cpuPct: 6.8 })

  const withZeros = readMonitoring({
    scope: "machine",
    live: { state: "healthy", observedAtMs: 100, rssBytes: 0, cpuPct: 0 },
    historical: { availability: "fresh" },
  })
  expect(withZeros?.live).toEqual({ state: "healthy", observedAtMs: 100, rssBytes: 0, cpuPct: 0 })

  const withoutMetrics = readMonitoring({
    scope: "machine",
    live: { state: "healthy", observedAtMs: 100 },
    historical: { availability: "fresh" },
  })
  expect(withoutMetrics?.live).toEqual({ state: "healthy", observedAtMs: 100 })
  expect("rssBytes" in (withoutMetrics?.live ?? {})).toBe(false)
  expect("cpuPct" in (withoutMetrics?.live ?? {})).toBe(false)

  expect(readMonitoring({ scope: "machine", live: { state: "healthy", observedAtMs: 100, rssBytes: -1 }, historical: { availability: "fresh" } })).toBeUndefined()
  expect(readMonitoring({ scope: "machine", live: { state: "healthy", observedAtMs: 100, rssBytes: 1.5 }, historical: { availability: "fresh" } })).toBeUndefined()
  expect(readMonitoring({ scope: "machine", live: { state: "healthy", observedAtMs: 100, cpuPct: Number.NaN }, historical: { availability: "fresh" } })).toBeUndefined()
  expect(readMonitoring({ scope: "machine", live: { state: "healthy", observedAtMs: 100, cpuPct: "6.8" }, historical: { availability: "fresh" } })).toBeUndefined()
})
