export const SCROLLBACK_LAYOUTS = [
  "web-1363x936",
  "web-950x816",
  "phone-320x568",
  "phone-375x812",
  "phone-390x844",
  "phone-430x932",
] as const

export type ScrollbackLayout = (typeof SCROLLBACK_LAYOUTS)[number]

export type ScrollbackEvidenceSource =
  | "assistant-stream"
  | "queued-prompt-no-resume"
  | "injected-delta"
  | "final-transcript"
  | "shell-output"

export type ScrollbackBinding = {
  readonly build: string
  readonly run: string
  readonly sessionID: string
  readonly sourceEpoch: string
  readonly messageID: string
  readonly partOrdinal: number
}

export type StreamOffsetPoint = {
  readonly binding: ScrollbackBinding
  readonly eventType: "session.text.delta"
  readonly offset: number
  readonly atMs: number
}

export type ViewportBounds = {
  readonly top: number
  readonly bottom: number
  readonly left: number
  readonly right: number
  readonly width: number
  readonly height: number
}

export type VisibleAnchorRange = {
  readonly rowKey: string
  readonly startOffset: number
  readonly endOffset: number
}

export type ScrollbackFrame = {
  readonly binding: ScrollbackBinding
  readonly atMs: number
  readonly y: number
  readonly range: VisibleAnchorRange
  readonly viewport: ViewportBounds
  readonly scrollTop: number
  readonly scrollHeight: number
  readonly clientHeight: number
  readonly following: boolean
  readonly relatedToUserInput: boolean
  readonly resized: boolean
  readonly jumped: boolean
}

export type ScrollbackCandidate = {
  readonly id: string
  readonly layout: ScrollbackLayout
  readonly source: ScrollbackEvidenceSource
  readonly authorized: boolean
  readonly binding: ScrollbackBinding
  readonly streamOffsets: readonly StreamOffsetPoint[]
  readonly settledAtMs: number
  readonly baseline: ScrollbackFrame
  readonly frames: readonly ScrollbackFrame[]
  readonly recovered: ScrollbackFrame
}

export type ScrollbackRejectionReason =
  | "unauthorized"
  | "ineligible-source"
  | "missing-binding"
  | "binding-mismatch"
  | "still-following"
  | "missing-range"
  | "range-changed"
  | "missing-offsets"
  | "offsets-not-ordered"
  | "invalid-geometry"
  | "empty-settlement"
  | "unrelated-input"
  | "viewport-resized"
  | "jumped-before-settlement"

export type ScrollbackFrameSample = {
  readonly atMs: number
  readonly y: number
  readonly signedDriftPx: number
  readonly scrollTop: number
  readonly scrollableExtent: number
  readonly viewport: ViewportBounds
}

export type ScrollbackSampleMeasurement = {
  readonly id: string
  readonly layout: ScrollbackLayout
  readonly binding: ScrollbackBinding
  readonly range: VisibleAnchorRange
  readonly baselineY: number
  readonly recoveredY: number
  readonly frameYs: readonly number[]
  readonly peakAbsDriftPx: number
  readonly finalSignedDriftPx: number
  readonly offsetCount: number
  readonly firstOffset: number
  readonly lastOffset: number
  readonly baselineViewport: ViewportBounds
  readonly recoveredViewport: ViewportBounds
  readonly baselineScrollTop: number
  readonly recoveredScrollTop: number
  readonly baselineScrollableExtent: number
  readonly recoveredScrollableExtent: number
  readonly frames: readonly ScrollbackFrameSample[]
}

export type ScrollbackEvaluation =
  | { readonly ok: true; readonly sample: ScrollbackSampleMeasurement }
  | {
      readonly ok: false
      readonly id: string
      readonly layout: ScrollbackLayout
      readonly reason: ScrollbackRejectionReason
    }

export type ScrollbackLayoutSummary =
  | {
      readonly layout: ScrollbackLayout
      readonly eligibleCount: 0
      readonly rejectedCount: number
      readonly peakAbsDriftPx: "unknown"
      readonly finalSignedDriftPx: "unknown"
      readonly samples: readonly []
    }
  | {
      readonly layout: ScrollbackLayout
      readonly eligibleCount: number
      readonly rejectedCount: number
      readonly peakAbsDriftPx: number
      readonly finalSignedDriftPx: number
      readonly minFinalSignedDriftPx: number
      readonly maxFinalSignedDriftPx: number
      readonly samples: readonly ScrollbackSampleMeasurement[]
    }

export type ScrollbackReport = {
  readonly eligibleCount: number
  readonly rejectedCount: number
  readonly rejections: readonly { readonly id: string; readonly layout: ScrollbackLayout; readonly reason: ScrollbackRejectionReason }[]
  readonly layouts: readonly ScrollbackLayoutSummary[]
}

function hasBindingFields(binding: ScrollbackBinding): boolean {
  return binding.build.trim().length > 0
    && binding.run.trim().length > 0
    && binding.sessionID.trim().length > 0
    && binding.sourceEpoch.trim().length > 0
    && binding.messageID.trim().length > 0
    && Number.isInteger(binding.partOrdinal)
    && binding.partOrdinal >= 0
}

function sameBinding(left: ScrollbackBinding, right: ScrollbackBinding): boolean {
  return left.build === right.build
    && left.run === right.run
    && left.sessionID === right.sessionID
    && left.sourceEpoch === right.sourceEpoch
    && left.messageID === right.messageID
    && left.partOrdinal === right.partOrdinal
}

function validRange(range: VisibleAnchorRange): boolean {
  return range.rowKey.trim().length > 0
    && Number.isSafeInteger(range.startOffset) && range.startOffset >= 0
    && Number.isSafeInteger(range.endOffset)
    && range.endOffset > range.startOffset
}

function sameRange(left: VisibleAnchorRange, right: VisibleAnchorRange): boolean {
  return left.rowKey === right.rowKey
    && left.startOffset === right.startOffset
    && left.endOffset === right.endOffset
}

function validViewport(viewport: ViewportBounds): boolean {
  return Number.isFinite(viewport.top)
    && Number.isFinite(viewport.bottom)
    && Number.isFinite(viewport.left)
    && Number.isFinite(viewport.right)
    && Number.isFinite(viewport.width)
    && Number.isFinite(viewport.height)
    && viewport.width > 0
    && viewport.height > 0
    && viewport.bottom > viewport.top
    && viewport.right > viewport.left
}

function sameViewport(left: ViewportBounds, right: ViewportBounds): boolean {
  return left.top === right.top
    && left.bottom === right.bottom
    && left.left === right.left
    && left.right === right.right
    && left.width === right.width
    && left.height === right.height
}

function validFrameGeometry(frame: ScrollbackFrame): boolean {
  return Number.isFinite(frame.atMs)
    && Number.isFinite(frame.y)
    && Number.isFinite(frame.scrollTop)
    && Number.isFinite(frame.scrollHeight)
    && Number.isFinite(frame.clientHeight)
    && frame.clientHeight > 0
    && frame.scrollHeight >= frame.clientHeight
    && frame.scrollTop >= 0 && frame.scrollTop <= frame.scrollHeight - frame.clientHeight + 1
    && frame.y >= frame.viewport.top && frame.y < frame.viewport.bottom
    && validViewport(frame.viewport)
}

function orderedOffsets(points: readonly StreamOffsetPoint[]): boolean {
  return points.every((point, index) => {
    if (!Number.isSafeInteger(point.offset) || !Number.isFinite(point.atMs) || point.offset < 0) return false
    if (index === 0) return true
    const previous = points[index - 1]!
    return point.offset > previous.offset && point.atMs >= previous.atMs
  })
}

function chronological(frames: readonly ScrollbackFrame[]): boolean {
  return frames.every((frame, index) => index === 0 || frame.atMs >= frames[index - 1]!.atMs)
}

function reject(candidate: ScrollbackCandidate, reason: ScrollbackRejectionReason): ScrollbackEvaluation {
  return { ok: false, id: candidate.id, layout: candidate.layout, reason }
}

/**
 * Evaluates one candidate paired assistant-stream scrollback observation.
 * Returns typed rejection reasons for non-eligible sources, missing bindings/ranges,
 * out-of-order deltas, follow-mode frames, unrelated input, resizes, or jumps.
 */
export function evaluateScrollbackCandidate(candidate: ScrollbackCandidate): ScrollbackEvaluation {
  if (candidate.authorized !== true) return reject(candidate, "unauthorized")
  if (!SCROLLBACK_LAYOUTS.includes(candidate.layout)) return reject(candidate, "invalid-geometry")
  if (candidate.source !== "assistant-stream") return reject(candidate, "ineligible-source")
  if (!hasBindingFields(candidate.binding)) return reject(candidate, "missing-binding")
  if (candidate.frames.length === 0) return reject(candidate, "empty-settlement")
  if (candidate.streamOffsets.length < 2) return reject(candidate, "missing-offsets")
  if (candidate.streamOffsets.some((point) => point.eventType !== "session.text.delta" || !sameBinding(point.binding, candidate.binding))) {
    return reject(candidate, "binding-mismatch")
  }
  if (!orderedOffsets(candidate.streamOffsets)) return reject(candidate, "offsets-not-ordered")

  const timeline = [candidate.baseline, ...candidate.frames, candidate.recovered]
  if (timeline.some((frame) => !sameBinding(frame.binding, candidate.binding))) return reject(candidate, "binding-mismatch")
  if (timeline.some((frame) => frame.following !== false)) return reject(candidate, "still-following")
  if (timeline.some((frame) => !validRange(frame.range))) return reject(candidate, "missing-range")
  if (timeline.some((frame) => !sameRange(frame.range, candidate.baseline.range))) return reject(candidate, "range-changed")
  if (timeline.some((frame) => frame.relatedToUserInput !== false)) return reject(candidate, "unrelated-input")
  if (timeline.some((frame) => frame.jumped !== false)) return reject(candidate, "jumped-before-settlement")
  if (timeline.some((frame) => !validFrameGeometry(frame))) return reject(candidate, "invalid-geometry")
  if (timeline.some((frame) => frame.resized !== false || !sameViewport(frame.viewport, candidate.baseline.viewport))) {
    return reject(candidate, "viewport-resized")
  }
  if (!chronological(timeline)) return reject(candidate, "offsets-not-ordered")
  const first = candidate.streamOffsets[0]!.atMs
  const last = candidate.streamOffsets.at(-1)!.atMs
  if (!Number.isFinite(candidate.settledAtMs) || first < candidate.baseline.atMs || last > candidate.settledAtMs
    || candidate.recovered.atMs < candidate.settledAtMs || !candidate.frames.some((frame) => frame.atMs >= first && frame.atMs <= last)
    || candidate.frames.at(-1)!.atMs < last) return reject(candidate, "empty-settlement")

  const baselineY = candidate.baseline.y
  const frameSamples: ScrollbackFrameSample[] = candidate.frames.map((frame) => ({
    atMs: frame.atMs,
    y: frame.y,
    signedDriftPx: frame.y - baselineY,
    scrollTop: frame.scrollTop,
    scrollableExtent: Math.max(0, frame.scrollHeight - frame.clientHeight),
    viewport: frame.viewport,
  }))
  const finalSignedDriftPx = candidate.recovered.y - baselineY
  const peakAbsDriftPx = frameSamples.reduce((peak, sample) => Math.max(peak, Math.abs(sample.signedDriftPx)), Math.abs(finalSignedDriftPx))

  return {
    ok: true,
    sample: {
      id: candidate.id,
      layout: candidate.layout,
      binding: candidate.binding,
      range: candidate.baseline.range,
      baselineY,
      recoveredY: candidate.recovered.y,
      frameYs: candidate.frames.map((frame) => frame.y),
      peakAbsDriftPx,
      finalSignedDriftPx,
      offsetCount: candidate.streamOffsets.length,
      firstOffset: candidate.streamOffsets[0]!.offset,
      lastOffset: candidate.streamOffsets[candidate.streamOffsets.length - 1]!.offset,
      baselineViewport: candidate.baseline.viewport,
      recoveredViewport: candidate.recovered.viewport,
      baselineScrollTop: candidate.baseline.scrollTop,
      recoveredScrollTop: candidate.recovered.scrollTop,
      baselineScrollableExtent: Math.max(0, candidate.baseline.scrollHeight - candidate.baseline.clientHeight),
      recoveredScrollableExtent: Math.max(0, candidate.recovered.scrollHeight - candidate.recovered.clientHeight),
      frames: frameSamples,
    },
  }
}

/**
 * Aggregates paired scrollback observations across the fixed Web and phone layouts.
 * Layouts with zero eligible samples report "unknown" drift, never zero.
 */
export function measureScrollbackReport(candidates: readonly ScrollbackCandidate[]): ScrollbackReport {
  const evaluations = candidates.map(evaluateScrollbackCandidate)
  const samples = evaluations.flatMap((entry) => (entry.ok ? [entry.sample] : []))
  const rejections = evaluations.flatMap((entry) => (entry.ok ? [] : [{ id: entry.id, layout: entry.layout, reason: entry.reason }]))
  const layouts = SCROLLBACK_LAYOUTS.map((layout): ScrollbackLayoutSummary => {
    const owned = samples.filter((sample) => sample.layout === layout)
    const rejectedCount = rejections.filter((entry) => entry.layout === layout).length
    if (owned.length === 0) {
      return {
        layout,
        eligibleCount: 0,
        rejectedCount,
        peakAbsDriftPx: "unknown",
        finalSignedDriftPx: "unknown",
        samples: [],
      }
    }
    const finals = owned.map((sample) => sample.finalSignedDriftPx)
    const worstFinal = finals.reduce((best, value) => (Math.abs(value) > Math.abs(best) ? value : best), finals[0]!)
    return {
      layout,
      eligibleCount: owned.length,
      rejectedCount,
      peakAbsDriftPx: Math.max(...owned.map((sample) => sample.peakAbsDriftPx)),
      finalSignedDriftPx: worstFinal,
      minFinalSignedDriftPx: Math.min(...finals),
      maxFinalSignedDriftPx: Math.max(...finals),
      samples: owned,
    }
  })

  return {
    eligibleCount: samples.length,
    rejectedCount: rejections.length,
    rejections,
    layouts,
  }
}
