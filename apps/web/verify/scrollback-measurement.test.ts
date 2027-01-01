import { expect, test } from "bun:test"
import { SCROLLBACK_LAYOUTS, measureScrollbackReport, type ScrollbackCandidate } from "./scrollback-measurement"

test("reports zero eligible samples and unknown drift for every layout when no paired evidence exists", () => {
  const report = measureScrollbackReport([])
  expect(report.eligibleCount).toBe(0)
  expect(report.rejectedCount).toBe(0)
  expect(report.rejections).toEqual([])
  expect(report.layouts.map((row) => row.layout)).toEqual([...SCROLLBACK_LAYOUTS])
  for (const row of report.layouts) {
    expect(row.eligibleCount).toBe(0)
    expect(row.peakAbsDriftPx).toBe("unknown")
    expect(row.finalSignedDriftPx).toBe("unknown")
    expect(row.samples).toEqual([])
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
    }
  }
  expect(report.rejectedCount).toBe(0)
  expect(report.eligibleCount).toBe(records.length)
})
