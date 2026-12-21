import {
  formatSegmentStamp,
  textOf,
  type MeetingSegmentView,
  type MeetingWorkspace,
} from "../meeting"
import type { MeetingIntelligence, MeetingSnapshot } from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"

export type MeetingEvidenceRef = {
  readonly id: string
  readonly available: boolean
  readonly label: string
  readonly ariaLabel: string
  readonly startMs?: bigint
  readonly endMs?: bigint
  readonly title?: string
}

export function meetingBookmarkStorageKey(
  snapshot: MeetingSnapshot | undefined,
  notes: MeetingIntelligence | undefined,
  room: ReturnType<MeetingWorkspace["room"]>,
  reopened: ReturnType<MeetingWorkspace["reopened"]>,
): string | undefined {
  const snapshotID = snapshot ? textOf(snapshot.meetingId) : undefined
  const notesID = notes ? textOf(notes.meetingId) : undefined
  const id = snapshotID ?? notesID
  if (!id) return undefined
  if (snapshotID && room && textOf(room.snapshot.meetingId) === snapshotID) {
    return `ycoding.meeting.bookmarks.${room.scope.deviceID}.${room.workspaceID}.${id}`
  }
  if (!snapshotID && reopened && reopened.item.id === id) {
    return `ycoding.meeting.bookmarks.${reopened.scope.deviceID}.${reopened.workspaceID}.${id}`
  }
  if (room && textOf(room.snapshot.meetingId) === id) {
    return `ycoding.meeting.bookmarks.${room.scope.deviceID}.${room.workspaceID}.${id}`
  }
  return `ycoding.meeting.bookmarks.local.default.${id}`
}

export function formatSegmentIso(ms: bigint | number | undefined): string | undefined {
  if (ms === undefined) return undefined
  const totalSeconds = Math.max(0, Math.floor(Number(ms) / 1000))
  return `PT${totalSeconds}S`
}

export function formatSegmentRangeTitle(
  startMs: bigint | number | undefined,
  endMs: bigint | number | undefined,
): string | undefined {
  if (startMs === undefined) return undefined
  const start = formatSegmentStamp(startMs)
  if (endMs === undefined) return start
  return `${start}–${formatSegmentStamp(endMs)}`
}

export function resolveEvidenceRefs(
  segmentIds: MeetingIntelligence["findings"][number]["segmentIds"],
  segments: readonly MeetingSegmentView[],
): MeetingEvidenceRef[] {
  const byID = new Map<string, MeetingSegmentView>()
  for (const seg of segments) {
    const id = textOf(seg.id)
    if (id && !byID.has(id)) byID.set(id, seg)
  }
  const seen = new Set<string>()
  const refs: MeetingEvidenceRef[] = []
  for (const raw of segmentIds) {
    const id = textOf(raw)?.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    const row = byID.get(id)
    if (!row) {
      refs.push({
        id,
        available: false,
        label: `${id} (unavailable)`,
        ariaLabel: `${id} unavailable`,
        title: "Segment unavailable in loaded transcript",
      })
      continue
    }
    const label = row.startMs !== undefined ? formatSegmentStamp(row.startMs) : id
    refs.push({
      id,
      available: true,
      label,
      ariaLabel: `Go to ${label}`,
      startMs: row.startMs,
      endMs: row.endMs,
      title: formatSegmentRangeTitle(row.startMs, row.endMs) ?? id,
    })
  }
  return refs
}

export function transcriptRows(segments: readonly MeetingSegmentView[], snapshot?: MeetingSnapshot) {
  const rows = new Map<string, { text: string; source?: string; startMs?: bigint; endMs?: bigint; partial: boolean }>()
  for (const segment of segments) {
    const id = textOf(segment.id)
    if (id && !rows.has(id)) rows.set(id, {
      text: textOf(segment.text) ?? "", source: textOf(segment.source), startMs: segment.startMs, endMs: segment.endMs, partial: false,
    })
  }
  const id = textOf(snapshot?.partialSegmentId)
  const partial = textOf(snapshot?.partialTranscript)?.trim()
  if (id && partial && !rows.has(id)) rows.set(id, { text: partial, startMs: snapshot?.partialStartMs, partial: true })
  return rows
}

export function dedupeMeetingSegments(segments: readonly MeetingSegmentView[]): MeetingSegmentView[] {
  const seen = new Set<string>()
  const unique: MeetingSegmentView[] = []
  for (const segment of segments) {
    const id = textOf(segment.id)?.trim()
    if (id) {
      if (seen.has(id)) continue
      seen.add(id)
    }
    unique.push(segment)
  }
  return unique
}

const questionWords = new Set("the and for with that this from about our your who what when where why how did does are was were will have has had can not into out any all".split(" "))

export function meetingEvidence(segments: readonly MeetingSegmentView[], question: string) {
  const query = question.trim().toLowerCase()
  if (!query) return []
  const eligible = segments.filter(item => textOf(item.source) !== "gap" && textOf(item.id)?.trim() && textOf(item.text)?.trim())
  const exact = eligible.filter(item => textOf(item.text)?.toLowerCase().includes(query))
  if (exact.length) return exact.slice(0, 5)
  const terms = new Set(query.split(/[^\p{L}\p{M}\p{N}]+/u).filter(word => word.length >= 3 && !questionWords.has(word)))
  const scored = eligible.map(item => {
    const text = textOf(item.text)?.toLowerCase() ?? ""
    return { item, score: [...terms].filter(term => text.includes(term)).length }
  })
  const best = Math.max(0, ...scored.map(entry => entry.score))
  return best ? scored.filter(entry => entry.score === best).slice(0, 5).map(entry => entry.item) : []
}

export function hasRecapContent(notes: MeetingIntelligence | undefined): boolean {
  if (!notes) return false
  return (
    notes.segments.length > 0 ||
    notes.findings.length > 0 ||
    notes.proposals.length > 0 ||
    Boolean(textOf(notes.summary)?.trim()) ||
    Boolean(textOf(notes.plan)?.trim())
  )
}

export function escapeSelectorValue(value: string): string {
  if (typeof CSS !== "undefined" && typeof CSS.escape === "function") return CSS.escape(value)
  return value.replace(/["\\]/g, "\\$&")
}

export function emptyTranscriptMessage(options: {
  readonly query: string
  readonly bookmarksOnly: boolean
  readonly recap: boolean
  readonly listening: boolean
  readonly hasNotes?: boolean
  readonly disconnected: boolean
  readonly paused: boolean
}): string {
  if (options.query.trim()) return "No matching lines."
  if (options.bookmarksOnly) return "No bookmarked lines yet."
  if (options.recap) return options.hasNotes ? "No transcript lines were recorded." : "No speech detected."
  if (options.disconnected) return "Waiting for audio source to reconnect…"
  if (options.paused) return "Recording paused. No paused audio enters the transcript."
  return options.listening ? "Listening for the first words…" : "No transcript lines yet."
}

export function copyNoticeFor(ended: boolean, ok: boolean): string {
  if (!ok) return "Clipboard unavailable"
  return ended ? "Summary copied" : "Notes copied"
}

export function exportNoticeFor(kind: "summary" | "transcript"): string {
  return kind === "transcript" ? "Transcript exported" : "Summary exported"
}

export function nextRecapTab(
  current: "transcript" | "bookmarks",
  key: string,
): "transcript" | "bookmarks" | undefined {
  if (key === "Home") return "transcript"
  if (key === "End") return "bookmarks"
  if (key === "ArrowRight" || key === "ArrowLeft") {
    return current === "transcript" ? "bookmarks" : "transcript"
  }
  return undefined
}
