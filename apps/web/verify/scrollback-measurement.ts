export const SCROLLBACK_LAYOUTS = [
  "web-1363x936",
  "web-950x816",
  "phone-320x568",
  "phone-375x812",
  "phone-390x844",
  "phone-430x932",
] as const

export type ScrollbackLayout = (typeof SCROLLBACK_LAYOUTS)[number]

export type LayoutDimensions = {
  readonly width: number
  readonly height: number
}

export const SCROLLBACK_LAYOUT_DIMENSIONS: Readonly<Record<ScrollbackLayout, LayoutDimensions>> = {
  "web-1363x936": { width: 1363, height: 936 },
  "web-950x816": { width: 950, height: 816 },
  "phone-320x568": { width: 320, height: 568 },
  "phone-375x812": { width: 375, height: 812 },
  "phone-390x844": { width: 390, height: 844 },
  "phone-430x932": { width: 430, height: 932 },
}

export type ScrollbackEvidenceSource =
  | "assistant-stream"
  | "queued-prompt-no-resume"
  | "injected-delta"
  | "final-transcript"
  | "shell-output"

export type ScrollbackBinding = {
  /** Compiled Web client build digest (pseudonymous, distinct from runtimeDigest). */
  readonly build: string
  /** Runtime binary/process digest (kept separate from client build identity). */
  readonly runtimeDigest: string
  readonly run: string
  /** Common monotonic clock identifier tying stream and client observations. */
  readonly clockID: string
  readonly sessionID: string
  readonly sourceEpoch: string
  readonly messageID: string
  readonly partOrdinal: number
}

export type ScrollbackRuntimeIdentity = {
  readonly runtimeDigest: string
  readonly sourceEpoch: string
  readonly observerID: string
}

export type ScrollbackClientIdentity = {
  readonly build: string
  readonly observerID: string
}

export type StreamOffsetPoint = {
  readonly observer: "runtime"
  readonly runtimeID: string
  readonly binding: ScrollbackBinding
  readonly eventType: "session.text.delta"
  readonly offset: number
  readonly length: number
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
  readonly observer: "client"
  readonly clientID: string
  readonly binding: ScrollbackBinding
  readonly atMs: number
  readonly y: number
  readonly range: VisibleAnchorRange
  readonly anchorVisible: boolean
  readonly window: LayoutDimensions
  readonly viewport: ViewportBounds
  readonly scrollTop: number
  readonly scrollHeight: number
  readonly clientHeight: number
  readonly renderedLength: number
  readonly following: boolean
  readonly relatedToUserInput: boolean
  readonly resized: boolean
  readonly navigated: boolean
  readonly jumped: boolean
}

export type ScrollbackCandidate = {
  readonly id: string
  readonly layout: ScrollbackLayout
  readonly source: ScrollbackEvidenceSource
  readonly authorized: boolean
  readonly binding: ScrollbackBinding
  readonly runtime: ScrollbackRuntimeIdentity
  readonly client: ScrollbackClientIdentity
  readonly streamOffsets: readonly StreamOffsetPoint[]
  readonly settledLength: number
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
  | "identity-not-separated"
  | "incoherent-clock"
  | "still-following"
  | "missing-range"
  | "range-changed"
  | "anchor-vanished"
  | "missing-offsets"
  | "offset-gap"
  | "offset-duplicate"
  | "offset-overlap"
  | "offsets-not-ordered"
  | "settlement-mismatch"
  | "insufficient-frame-coverage"
  | "no-rendered-growth"
  | "invalid-geometry"
  | "empty-settlement"
  | "unrelated-input"
  | "viewport-resized"
  | "navigated"
  | "jumped-before-settlement"

export type ScrollbackSamplingCoverage = {
  readonly inStreamFrameCount: number
  readonly distinctRenderedLengths: number
  readonly streamDurationMs: number
  readonly sampledDurationMs: number
  readonly spanRatio: number
  readonly baselineLeadMs: number
  readonly recoveryLagMs: number
  readonly acceptedLength: number
  readonly settledLength: number
}

export type ScrollbackFrameSample = {
  readonly atMs: number
  readonly y: number
  readonly signedDriftPx: number
  readonly scrollTop: number
  readonly scrollableExtent: number
  readonly renderedLength: number
  readonly viewport: ViewportBounds
}

export type ScrollbackSampleMeasurement = {
  readonly id: string
  readonly layout: ScrollbackLayout
  readonly binding: ScrollbackBinding
  readonly runtime: ScrollbackRuntimeIdentity
  readonly client: ScrollbackClientIdentity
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
  readonly coverage: ScrollbackSamplingCoverage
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
  readonly fullCoverage: boolean
  readonly buildPairCount: number
  readonly missingLayouts: readonly ScrollbackLayout[]
  readonly rejections: readonly { readonly id: string; readonly layout: ScrollbackLayout; readonly reason: ScrollbackRejectionReason }[]
  readonly rejectionCounts: Readonly<Partial<Record<ScrollbackRejectionReason, number>>>
  readonly layouts: readonly ScrollbackLayoutSummary[]
}

function nonempty(value: string): boolean {
  return typeof value === "string" && value.trim().length > 0
}

function hasBindingFields(binding: ScrollbackBinding): boolean {
  return Boolean(binding) && nonempty(binding.build)
    && nonempty(binding.runtimeDigest)
    && nonempty(binding.run)
    && nonempty(binding.clockID)
    && nonempty(binding.sessionID)
    && nonempty(binding.sourceEpoch)
    && nonempty(binding.messageID)
    && Number.isSafeInteger(binding.partOrdinal)
    && binding.partOrdinal >= 0
}

function sameBinding(left: ScrollbackBinding, right: ScrollbackBinding): boolean {
  return hasBindingFields(left) && left.build === right.build
    && left.runtimeDigest === right.runtimeDigest
    && left.run === right.run
    && left.clockID === right.clockID
    && left.sessionID === right.sessionID
    && left.sourceEpoch === right.sourceEpoch
    && left.messageID === right.messageID
    && left.partOrdinal === right.partOrdinal
}

function validSeparateIdentities(candidate: ScrollbackCandidate): ScrollbackRejectionReason | undefined {
  if (!candidate.runtime || !candidate.client || !nonempty(candidate.runtime.runtimeDigest)
    || !nonempty(candidate.runtime.sourceEpoch)
    || !nonempty(candidate.runtime.observerID)
    || !nonempty(candidate.client.build)
    || !nonempty(candidate.client.observerID)) return "missing-binding"
  if (candidate.runtime.runtimeDigest !== candidate.binding.runtimeDigest
    || candidate.runtime.sourceEpoch !== candidate.binding.sourceEpoch
    || candidate.client.build !== candidate.binding.build) return "binding-mismatch"
  if (candidate.runtime.runtimeDigest === candidate.client.build
    || candidate.runtime.observerID === candidate.client.observerID) return "identity-not-separated"
  return undefined
}

function validRange(range: VisibleAnchorRange): boolean {
  return Boolean(range) && nonempty(range.rowKey)
    && Number.isSafeInteger(range.startOffset) && range.startOffset >= 0
    && Number.isSafeInteger(range.endOffset)
    && range.endOffset > range.startOffset
}

function sameRange(left: VisibleAnchorRange, right: VisibleAnchorRange): boolean {
  return left.rowKey === right.rowKey
    && left.startOffset === right.startOffset
    && left.endOffset === right.endOffset
}

function validViewport(viewport: ViewportBounds, windowBounds: LayoutDimensions): boolean {
  return Number.isFinite(viewport.top)
    && Number.isFinite(viewport.bottom)
    && Number.isFinite(viewport.left)
    && Number.isFinite(viewport.right)
    && Number.isFinite(viewport.width)
    && Number.isFinite(viewport.height)
    && viewport.top >= 0
    && viewport.left >= 0
    && viewport.right <= windowBounds.width + 1
    && viewport.bottom <= windowBounds.height + 1
    && viewport.width > 0
    && viewport.height > 0
    && viewport.bottom > viewport.top
    && viewport.right > viewport.left
    && Math.abs(viewport.width - (viewport.right - viewport.left)) <= 1
    && Math.abs(viewport.height - (viewport.bottom - viewport.top)) <= 1
}

function sameViewport(left: ViewportBounds, right: ViewportBounds): boolean {
  return left.top === right.top
    && left.bottom === right.bottom
    && left.left === right.left
    && left.right === right.right
    && left.width === right.width
    && left.height === right.height
}

function validFrameGeometry(frame: ScrollbackFrame, expectedWindow: LayoutDimensions): boolean {
  return Boolean(frame.window && frame.viewport) && frame.window.width === expectedWindow.width
    && frame.window.height === expectedWindow.height
    && Number.isFinite(frame.y)
    && Number.isFinite(frame.scrollTop)
    && Number.isFinite(frame.scrollHeight)
    && Number.isFinite(frame.clientHeight)
    && frame.clientHeight > 0
    && frame.scrollHeight >= frame.clientHeight
    && frame.scrollTop >= 0 && frame.scrollTop <= frame.scrollHeight - frame.clientHeight + 1
    && validViewport(frame.viewport, frame.window)
}

function inspectOffsets(
  points: readonly StreamOffsetPoint[],
  settledLength: number,
): ScrollbackRejectionReason | undefined {
  if (!Number.isSafeInteger(settledLength) || settledLength <= 0) return "settlement-mismatch"
  if (points.length < 2) return "missing-offsets"
  const reason = points
    .map((point, index): ScrollbackRejectionReason | undefined => {
      if (!Number.isSafeInteger(point.offset) || point.offset < 0) return "offsets-not-ordered"
      if (!Number.isSafeInteger(point.length) || point.length <= 0) return "offsets-not-ordered"
      if (!Number.isFinite(point.atMs) || point.atMs < 0) return "incoherent-clock"
      if (index === 0) return point.offset === 0 ? undefined : "offset-gap"
      const previous = points[index - 1]!
      if (point.atMs < previous.atMs) return "incoherent-clock"
      if (point.offset === previous.offset && point.length === previous.length) return "offset-duplicate"
      const expected = previous.offset + previous.length
      if (point.offset < expected) return point.offset < previous.offset ? "offsets-not-ordered" : "offset-overlap"
      if (point.offset > expected) return "offset-gap"
      return undefined
    })
    .find((entry): entry is ScrollbackRejectionReason => entry !== undefined)
  if (reason !== undefined) return reason
  const last = points[points.length - 1]!
  return last.offset + last.length === settledLength ? undefined : "settlement-mismatch"
}

function acceptedLengthAt(points: readonly StreamOffsetPoint[], atMs: number): number {
  const seek = (low: number, high: number): number => {
    if (low >= high) return low === 0 ? 0 : points[low - 1]!.offset + points[low - 1]!.length
    const mid = Math.floor((low + high) / 2)
    return points[mid]!.atMs <= atMs ? seek(mid + 1, high) : seek(low, mid)
  }
  return seek(0, points.length)
}

function strictlyChronological(frames: readonly ScrollbackFrame[]): boolean {
  return frames.every((frame, index) => {
    if (!Number.isFinite(frame.atMs) || frame.atMs < 0) return false
    return index === 0 || frame.atMs > frames[index - 1]!.atMs
  })
}

function reject(candidate: ScrollbackCandidate, reason: ScrollbackRejectionReason): ScrollbackEvaluation {
  return { ok: false, id: candidate.id, layout: candidate.layout, reason }
}

/**
 * Evaluates one candidate paired assistant-stream scrollback observation.
 * Requires separate runtime and client identities, contiguous accepted stream lengths,
 * a common monotonic clock, unchanged visible anchor range, and multiple in-stream frames
 * spanning rendered growth before settlement and recovery.
 */
export function evaluateScrollbackCandidate(candidate: ScrollbackCandidate): ScrollbackEvaluation {
  if (candidate.authorized !== true) return reject(candidate, "unauthorized")
  if (!SCROLLBACK_LAYOUTS.includes(candidate.layout)) return reject(candidate, "invalid-geometry")
  if (candidate.source !== "assistant-stream") return reject(candidate, "ineligible-source")
  if (!nonempty(candidate.id) || !hasBindingFields(candidate.binding)) return reject(candidate, "missing-binding")
  if (!Array.isArray(candidate.streamOffsets) || candidate.streamOffsets.some((point) => !point)) return reject(candidate, "missing-offsets")
  if (!candidate.baseline || !candidate.recovered || !Array.isArray(candidate.frames) || candidate.frames.some((frame) => !frame)) {
    return reject(candidate, "insufficient-frame-coverage")
  }
  const identityError = validSeparateIdentities(candidate)
  if (identityError !== undefined) return reject(candidate, identityError)
  const offsetError = inspectOffsets(candidate.streamOffsets, candidate.settledLength)
  if (offsetError !== undefined) return reject(candidate, offsetError)
  if (candidate.streamOffsets.some((point) =>
    point.observer !== "runtime"
    || point.runtimeID !== candidate.runtime.observerID
    || point.eventType !== "session.text.delta"
    || !sameBinding(point.binding, candidate.binding))) {
    return reject(candidate, "binding-mismatch")
  }
  if (candidate.frames.length < 2) return reject(candidate, "insufficient-frame-coverage")

  const timeline = [candidate.baseline, ...candidate.frames, candidate.recovered]
  if (timeline.some((frame) =>
    frame.observer !== "client"
    || frame.clientID !== candidate.client.observerID
    || !sameBinding(frame.binding, candidate.binding))) {
    return reject(candidate, "binding-mismatch")
  }
  if (!strictlyChronological(timeline)) return reject(candidate, "incoherent-clock")
  if (timeline.some((frame) => frame.following !== false)) return reject(candidate, "still-following")
  if (timeline.some((frame) => !validRange(frame.range))) return reject(candidate, "missing-range")
  if (timeline.some((frame) => !sameRange(frame.range, candidate.baseline.range))) return reject(candidate, "range-changed")
  if (timeline.some((frame) => frame.relatedToUserInput !== false)) return reject(candidate, "unrelated-input")
  if (timeline.some((frame) => frame.navigated !== false)) return reject(candidate, "navigated")
  if (timeline.some((frame) => frame.jumped !== false)) return reject(candidate, "jumped-before-settlement")
  const expectedWindow = SCROLLBACK_LAYOUT_DIMENSIONS[candidate.layout]
  if (timeline.some((frame) => !validFrameGeometry(frame, expectedWindow))) return reject(candidate, "invalid-geometry")
  if (timeline.some((frame) => frame.anchorVisible !== true || frame.y < frame.viewport.top || frame.y >= frame.viewport.bottom)) {
    return reject(candidate, "anchor-vanished")
  }
  if (timeline.some((frame) => frame.resized !== false || !sameViewport(frame.viewport, candidate.baseline.viewport))) {
    return reject(candidate, "viewport-resized")
  }

  const first = candidate.streamOffsets[0]!.atMs
  const lastPoint = candidate.streamOffsets[candidate.streamOffsets.length - 1]!
  const last = lastPoint.atMs
  const acceptedLength = lastPoint.offset + lastPoint.length
  if (!Number.isFinite(candidate.settledAtMs) || candidate.settledAtMs < last || candidate.recovered.atMs <= candidate.settledAtMs) {
    return reject(candidate, "empty-settlement")
  }
  if (candidate.baseline.atMs >= first) return reject(candidate, "insufficient-frame-coverage")
  if (candidate.baseline.renderedLength !== 0) return reject(candidate, "no-rendered-growth")
  if (candidate.recovered.renderedLength !== candidate.settledLength) return reject(candidate, "settlement-mismatch")
  if (timeline.some((frame, index) =>
    !Number.isSafeInteger(frame.renderedLength)
    || frame.renderedLength < 0
    || frame.renderedLength > candidate.settledLength
    || frame.renderedLength > acceptedLengthAt(candidate.streamOffsets, frame.atMs)
    || (index > 0 && frame.renderedLength < timeline[index - 1]!.renderedLength))) {
    return reject(candidate, "no-rendered-growth")
  }

  const inStreamFrames = candidate.frames.filter((frame) => frame.atMs >= first && frame.atMs <= last)
  if (inStreamFrames.length < 2) return reject(candidate, "insufficient-frame-coverage")
  if (inStreamFrames[0]!.atMs >= last || candidate.frames[candidate.frames.length - 1]!.atMs < last) {
    return reject(candidate, "insufficient-frame-coverage")
  }
  const distinctRenderedLengths = new Set(inStreamFrames.map((frame) => frame.renderedLength)).size
  if (distinctRenderedLengths < 2
    || inStreamFrames[0]!.renderedLength <= 0
    || inStreamFrames[0]!.renderedLength >= candidate.settledLength) {
    return reject(candidate, "no-rendered-growth")
  }

  const streamDurationMs = last - first
  if (streamDurationMs <= 0) return reject(candidate, "incoherent-clock")
  const sampledDurationMs = inStreamFrames[inStreamFrames.length - 1]!.atMs - inStreamFrames[0]!.atMs
  const samplingCoverage: ScrollbackSamplingCoverage = {
    inStreamFrameCount: inStreamFrames.length,
    distinctRenderedLengths,
    streamDurationMs,
    sampledDurationMs,
    spanRatio: sampledDurationMs / streamDurationMs,
    baselineLeadMs: first - candidate.baseline.atMs,
    recoveryLagMs: candidate.recovered.atMs - candidate.settledAtMs,
    acceptedLength,
    settledLength: candidate.settledLength,
  }

  const baselineY = candidate.baseline.y
  const frameSamples: ScrollbackFrameSample[] = candidate.frames.map((frame) => ({
    atMs: frame.atMs,
    y: frame.y,
    signedDriftPx: frame.y - baselineY,
    scrollTop: frame.scrollTop,
    scrollableExtent: Math.max(0, frame.scrollHeight - frame.clientHeight),
    renderedLength: frame.renderedLength,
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
      runtime: candidate.runtime,
      client: candidate.client,
      range: candidate.baseline.range,
      baselineY,
      recoveredY: candidate.recovered.y,
      frameYs: candidate.frames.map((frame) => frame.y),
      peakAbsDriftPx,
      finalSignedDriftPx,
      offsetCount: candidate.streamOffsets.length,
      firstOffset: candidate.streamOffsets[0]!.offset,
      lastOffset: lastPoint.offset,
      baselineViewport: candidate.baseline.viewport,
      recoveredViewport: candidate.recovered.viewport,
      baselineScrollTop: candidate.baseline.scrollTop,
      recoveredScrollTop: candidate.recovered.scrollTop,
      baselineScrollableExtent: Math.max(0, candidate.baseline.scrollHeight - candidate.baseline.clientHeight),
      recoveredScrollableExtent: Math.max(0, candidate.recovered.scrollHeight - candidate.recovered.clientHeight),
      coverage: samplingCoverage,
      frames: frameSamples,
    },
  }
}

/**
 * Aggregates paired scrollback observations across the fixed Web and phone layouts.
 * Layouts with zero eligible samples report "unknown" drift, never zero, and keep
 * fullCoverage false until every required layout has eligible evidence.
 */
export function measureScrollbackReport(candidates: readonly ScrollbackCandidate[]): ScrollbackReport {
  const evaluations = candidates.map(evaluateScrollbackCandidate)
  const samples = evaluations.flatMap((entry) => (entry.ok ? [entry.sample] : []))
  const rejections = evaluations.flatMap((entry) => (entry.ok ? [] : [{ id: entry.id, layout: entry.layout, reason: entry.reason }]))
  const rejectionCounts = rejections.reduce<Partial<Record<ScrollbackRejectionReason, number>>>((counts, entry) => ({
    ...counts,
    [entry.reason]: (counts[entry.reason] ?? 0) + 1,
  }), {})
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
  const missingLayouts = layouts.filter((row) => row.eligibleCount === 0).map((row) => row.layout)
  const buildPairCount = new Set(samples.map((sample) => JSON.stringify([sample.binding.build, sample.binding.runtimeDigest]))).size

  return {
    eligibleCount: samples.length,
    rejectedCount: rejections.length,
    buildPairCount,
    fullCoverage: missingLayouts.length === 0 && buildPairCount === 1 && new Set(samples.map((sample) => sample.id)).size === samples.length,
    missingLayouts,
    rejections,
    rejectionCounts,
    layouts,
  }
}
