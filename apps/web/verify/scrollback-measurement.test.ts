import { expect, test } from "bun:test"
import { SCROLLBACK_LAYOUTS, SCROLLBACK_LAYOUT_DIMENSIONS, measureScrollbackReport, type ScrollbackCandidate } from "./scrollback-measurement"

test("reports zero eligible samples, unknown drift, and incomplete coverage for every layout when no paired evidence exists", () => {
  const report = measureScrollbackReport([])
  expect(report.eligibleCount).toBe(0)
  expect(report.rejectedCount).toBe(0)
  expect(report.fullCoverage).toBe(false)
  expect(report.buildPairCount).toBe(0)
  expect(report.missingLayouts).toEqual([...SCROLLBACK_LAYOUTS])
  expect(report.rejections).toEqual([])
  expect(report.rejectionCounts).toEqual({})
  expect(report.layouts.map((row) => row.layout)).toEqual([...SCROLLBACK_LAYOUTS])
  for (const row of report.layouts) {
    expect(row.eligibleCount).toBe(0)
    expect(row.peakAbsDriftPx).toBe("unknown")
    expect(row.finalSignedDriftPx).toBe("unknown")
    expect(row.samples).toEqual([])
  }
})

test("each required layout maps to the exact viewport dimensions", () => {
  expect([...SCROLLBACK_LAYOUTS]).toEqual([
    "web-1363x936",
    "web-950x816",
    "phone-320x568",
    "phone-375x812",
    "phone-390x844",
    "phone-430x932",
  ])
  for (const layout of SCROLLBACK_LAYOUTS) {
    const size = SCROLLBACK_LAYOUT_DIMENSIONS[layout]
    expect(layout.split("-")[1]).toBe(size.width + "x" + size.height)
  }
})

const path = process.env.YCODING_TEST_SCROLLBACK

test.skipIf(!path)("measures only paired assistant deltas and settled frames from an authorized observation set", async () => {
  if (!path?.startsWith("/")) throw new Error("Use an absolute path to the authorized redacted observation set")
  const file = Bun.file(path)
  expect(file.size).toBeGreaterThan(0)
  expect(file.size).toBeLessThanOrEqual(16 * 1024 * 1024)
  const records: readonly ScrollbackCandidate[] = await file.json()
  expect(Array.isArray(records)).toBe(true)
  expect(records.length).toBeGreaterThan(0)
  expect(new Set(records.map((record) => record.id)).size).toBe(records.length)
  const report = measureScrollbackReport(records)
  expect(report.eligibleCount + report.rejectedCount).toBe(records.length)
  expect(report.layouts.reduce((total, row) => total + row.eligibleCount, 0)).toBe(report.eligibleCount)
  for (const row of report.layouts) {
    console.info(row.layout, row.eligibleCount, row.rejectedCount, row.peakAbsDriftPx, row.finalSignedDriftPx)
    for (const sample of row.samples) {
      const record = records.find((record) => record.id === sample.id)!
      const displacements = [...record.frames, record.recovered].map((frame) => frame.y - record.baseline.y)
      expect(sample.peakAbsDriftPx).toBe(displacements.reduce((peak, value) => Math.max(peak, Math.abs(value)), 0))
      expect(sample.finalSignedDriftPx).toBe(displacements.at(-1)!)
      expect(sample.frames.length).toBe(record.frames.length)
      expect(sample.offsetCount).toBe(record.streamOffsets.length)
      expect(sample.coverage.inStreamFrameCount).toBeGreaterThanOrEqual(2)
      expect(sample.coverage.distinctRenderedLengths).toBeGreaterThanOrEqual(2)
      expect(sample.coverage.acceptedLength).toBe(sample.coverage.settledLength)
    }
  }
  expect(report.rejectedCount).toBe(0)
  expect(report.eligibleCount).toBe(records.length)
  expect(report.buildPairCount).toBe(1)
  expect(report.fullCoverage).toBe(true)
  expect(report.missingLayouts).toEqual([])
})
