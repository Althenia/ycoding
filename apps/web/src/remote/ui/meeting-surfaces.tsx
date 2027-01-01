import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js"
import { Icon } from "../../ui/icon"
import {
  advanceRecordingClock,
  buildMeetingExport,
  canJoinMeeting,
  canRetryCapture,
  captureNotice,
  captureStateOf,
  chooseMeetingPreferences,
  describeSegmentSource,
  filterMeetingSegments,
  formatElapsedClock, formatMeetingWhen,
  formatSegmentStamp,
  hasMeetingAudio,
  inCall,
  isAgentCapture,
  isDisconnectedSnapshot,
  isPausedSnapshot,
  liveTranslate,
  MEETING_PREFERENCES_KEY,
  meetingGate,
  meetingPhaseKind,
  meetingPreferences,
  meetingReadiness,
  participation,
  phaseOf,
  readMeetingPreferences,
  readMeetingScreen,
  readStoredBookmarks,
  refreshMeetingPreferences,
  resetStoredMeetingPreferences,
  snapshotCaptureSource,
  snapshotIncludeMic,
  textOf,
  translationIssue,
  validLabel,
  validMeet,
  writeStoredBookmarks,
  type Join,
  type MeetingControlAction,
  type MeetingPreferences,
  type MeetingReadiness,
  type MeetingScreen,
  type MeetingSource,
  type MeetingWorkspace,
} from "../meeting"
import type { MeetingIntelligence, MeetingSnapshot } from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { onScreenEvent } from "./intelligent/screen-events"
import { createJoinTarget } from "./meeting-target"
import { MeetingRibbon } from "./meeting-ribbon"
import { MeetingSettingsPanel } from "./meeting-settings"
import {
  copyNoticeFor,
  dedupeMeetingSegments,
  emptyTranscriptMessage,
  escapeSelectorValue,
  exportNoticeFor,
  formatSegmentIso,
  formatSegmentRangeTitle,
  hasRecapContent,
  meetingBookmarkStorageKey,
  meetingEvidence,
  nextRecapTab,
  resolveEvidenceRefs,
  transcriptRows,
} from "./meeting-transcript"
import { MeetingEmptyState, MeetingTranslationView } from "./meeting-translation"
import { EvidenceReview, RecordingImport } from "./meeting-engineering"
import "./meeting.css"

export type RecentMeetingSummary = {
  readonly source?: string
  readonly unresolved?: number
  readonly coverage?: string
  readonly id: string
  readonly title: string
  readonly when: string
  readonly elapsedMs?: number
}

export function createMeetingDraft() {
  const prefs = readMeetingPreferences(MEETING_PREFERENCES_KEY)
  return {
    source: createSignal<MeetingSource>(prefs.source),
    mic: createSignal(prefs.includeMic),
    link: createSignal(""),
    mode: createSignal("when-addressed"),
  }
}

export function MeetingParticipation(props: { mode: string; change: (mode: string) => void; disabled?: boolean; translate?: boolean }) {
  return <label class="field"><span class="field__label">Participation</span>
    <select class="select" aria-label="Participation" disabled={props.disabled} onChange={event => {
      const mode = event.currentTarget.value
      event.currentTarget.value = props.mode
      if (!props.translate || mode === "private") props.change(mode)
    }}>
      <For each={participation}>{item => <option value={item.value} disabled={props.translate && item.value !== "private"} selected={props.mode === item.value}>{item.label}</option>}</For>
    </select>
  </label>
}

export type MeetingSurfaceProps = {
  readonly sessionID?: string
  readonly onOpenSession?: (sessionID: string) => void
  readonly onOpenWork?: (sessionID: string) => void
  readonly historyStatus?: string
  readonly historySource?: string
  readonly projectName?: string
  readonly deviceName?: string
  readonly draft?: ReturnType<typeof createMeetingDraft>
  readonly meeting: MeetingWorkspace
  readonly connected: boolean
  readonly generation: number
  readonly deviceID?: string
  readonly workspaceID?: string
  readonly readiness?: MeetingReadiness
  readonly snapshot?: MeetingSnapshot
  readonly notes?: MeetingIntelligence
  readonly titleOverride?: string
  readonly elapsedMs?: number
  readonly recent?: readonly RecentMeetingSummary[]
  readonly recentError?: string
  readonly recentLoading?: boolean
  readonly initialScreen?: MeetingScreen
  readonly onScreenChange?: (next: MeetingScreen) => void
  readonly onStart?: (source: MeetingSource, mic: boolean, join?: Join, stillReviewed?: (snapshot: MeetingSnapshot) => boolean) => void
  readonly onOpenRecent?: (id: string) => void
  readonly onOpenImport?: (id: string) => Promise<boolean>
  readonly onSearchRecent?: (query: string) => void
  readonly onRename?: (title: string) => Promise<string | undefined>
  readonly onBack?: () => void
  readonly listenScreenEvents?: boolean
}

const sourceOptions: readonly { readonly value: MeetingSource; readonly label: string; readonly detail: string }[] = [
  { value: "system-audio", label: "System audio", detail: "Native system audio requires macOS 14.2 or newer on the runtime." },
  { value: "meet-tab", label: "Meet tab", detail: "Share a browser tab with audio on the connected computer." },
]

function downloadText(filename: string, content: string): void {
  if (typeof document === "undefined" || typeof URL === "undefined") return
  const blob = new Blob([content], { type: "text/plain;charset=utf-8" })
  const url = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = url
  link.download = filename
  link.click()
  window.setTimeout(() => URL.revokeObjectURL(url), 1000)
}

function copyText(content: string, done: (ok: boolean) => void): void {
  if (typeof navigator === "undefined" || !navigator.clipboard) {
    done(false)
    return
  }
  void navigator.clipboard.writeText(content).then(() => done(true), () => done(false))
}

function safeFileSlug(title: string): string {
  const slug = title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "")
  return slug || "meeting"
}

function MeetingMeter(props: { readonly count: number; readonly seed: number; readonly moving?: boolean; readonly wide?: boolean }) {
  const bars = () =>
    Array.from({ length: props.count }, (_, index) => {
      const a = index / props.count
      const t = a * Math.PI
      const height = 8 + 76 * Math.sqrt(Math.sin(t)) * (0.35 + 0.65 * Math.sin(t * (props.count < 24 ? 2 : 2.7) + props.seed) ** 2) * (0.3 + 0.7 * Math.sin(13 * index + props.seed) ** 2)
      return {
        height: `${height.toFixed(1)}%`,
        delay: `-${((index * 1.17) % 3).toFixed(2)}s`,
        duration: `${(0.36 + (index % 7) * 0.08).toFixed(2)}s`,
      }
    })
  return (
    <span class={`meeting-meter${props.moving ? " meeting-meter--moving" : ""}${props.wide ? " meeting-meter--wide" : ""}`} aria-hidden="true">
      <For each={bars()}>{bar => <i style={{ height: bar.height, "animation-duration": bar.duration, "animation-delay": bar.delay }} />}</For>
    </span>
  )
}

function sourceIconName(source?: string): "monitor" | "microphone" | "chat" | "alert" | "audio-lines" {
  switch (source) {
    case "microphone": return "microphone"
    case "chat": return "chat"
    case "system": return "monitor"
    case "gap": return "alert"
    default: return "audio-lines"
  }
}

export function MeetingSurface(props: MeetingSurfaceProps) {
  const room = () => {
    const current = props.meeting.room()
    if (!current) return undefined
    if (props.deviceID && current.scope.deviceID !== props.deviceID) return undefined
    if (props.workspaceID && current.workspaceID !== props.workspaceID) return undefined
    return current
  }
  const activeSnapshot = () => {
    const current = room()
    const supplied = props.snapshot
    if (supplied !== undefined) {
      if (current && current.meetingID === textOf(supplied.meetingId) && current.sessionID === textOf(supplied.sessionId) && current.snapshot.revision > supplied.revision) return current.snapshot
      return supplied
    }
    if (!current) return undefined
    if (props.notes !== undefined) {
      const notesID = textOf(props.notes.meetingId)
      if (!notesID || notesID !== current.meetingID) return undefined
    }
    return current.snapshot
  }
  const activeNotes = () => {
    const snap = activeSnapshot()
    const snapID = snap ? textOf(snap.meetingId) : undefined
    if (props.notes !== undefined) {
      const notesID = textOf(props.notes.meetingId)
      if (snapID && notesID && snapID !== notesID) return undefined
      return props.notes
    }
    const current = room()
    if (!current?.notes) return undefined
    const roomNotesID = textOf(current.notes.meetingId)
    if (snapID && roomNotesID && snapID !== roomNotesID) return undefined
    return current.notes
  }
  const phase = () => activeSnapshot() ? phaseOf(activeSnapshot()!) : "idle"
  const currentReadiness = () => props.readiness ?? meetingReadiness()
  const agentCapture = () => !!activeSnapshot() && isAgentCapture(activeSnapshot()!) && (phase() === "ready" || inCall(phase()))
  const setupIssue = () => agentCapture() ? undefined : meetingGate(currentReadiness())

  const initial = props.initialScreen ?? (() => {
      const snap = activeSnapshot()
      if (!snap) return "home"
      const kind = meetingPhaseKind(snap)
      return kind === "lost" ? "disconnected" : kind
    })()
  const initialPrefs = readMeetingPreferences(MEETING_PREFERENCES_KEY)
  const [screen, setLocalScreen] = createSignal<MeetingScreen>(initial)
  const setScreen = (next: MeetingScreen) => {
    if (props.onScreenChange) props.onScreenChange(next)
    else setLocalScreen(next)
  }
  const [prefs, setPrefs] = createSignal(initialPrefs)
  const draft = props.draft ?? createMeetingDraft()
  const [draftSource, setSource] = draft.source
  const [sourceMenuOpen, setSourceMenuOpen] = createSignal(props.initialScreen === "sources")
  const [draftMic, setMicEnabled] = draft.mic
  const [attachedLink, setAttachedLink] = draft.link
  const [mode, setMode] = draft.mode
  const [editingLink, setEditingLink] = createSignal<string>()
  const linkOpen = () => editingLink() !== undefined
  const meetLink = () => editingLink() ?? attachedLink()
  const [recentQuery, setRecentQuery] = createSignal("")
  const [recentSearchOpen, setRecentSearchOpen] = createSignal(false)
  const [transcriptQuery, setTranscriptQuery] = createSignal("")
  const [transcriptSearchOpen, setTranscriptSearchOpen] = createSignal(false)
  const [onlyBookmarks, setOnlyBookmarks] = createSignal(false)
  const [recapTab, setRecapTab] = createSignal<"transcript" | "bookmarks">("transcript")
  const [selectedSegment, setSelectedSegment] = createSignal("")
  const [followLive, setFollowLive] = createSignal(initialPrefs.followLive)
  const [askDraft, setAskDraft] = createSignal("")
  const [asked, setAsked] = createSignal("")
  const [startStatus, setStartStatus] = createSignal("")
  const [exportOpen, setExportOpen] = createSignal(false)
  const [copyNotice, setCopyNotice] = createSignal("")
  const [renameOpen, setRenameOpen] = createSignal(false)
  const [titleDraft, setTitleDraft] = createSignal("")
  const [renameError, setRenameError] = createSignal("")
  const [renamePending, setRenamePending] = createSignal(false)
  const [customTitle, setCustomTitle] = createSignal<string | undefined>()

  let transcriptScroll: HTMLDivElement | undefined
  let transcriptSearchInput: HTMLInputElement | undefined
  let exportWrap: HTMLDivElement | undefined
  let exportButton: HTMLButtonElement | undefined
  let selectedSource: HTMLButtonElement | undefined
  let sourceButton: HTMLButtonElement | undefined
  let linkInput: HTMLInputElement | undefined
  let linkButton: HTMLButtonElement | undefined
  let renameButton: HTMLButtonElement | undefined
  let transcriptTabButton: HTMLButtonElement | undefined
  let bookmarksTabButton: HTMLButtonElement | undefined
  const savedScroll = new Map<string, number>()

  const activeMeetingID = createMemo(() => {
    const snap = activeSnapshot()
    if (snap) return textOf(snap.meetingId)
    const notes = activeNotes()
    return notes ? textOf(notes.meetingId) : undefined
  })

  const project = createMemo(() => {
    const deviceID = props.deviceID
    const workspaceID = props.workspaceID
    if (!deviceID || !workspaceID) return undefined
    const scope = () => ({ deviceID, generation: props.generation })
    if (props.connected && !props.meeting.supportsReview(scope())) return undefined
    return { get scope() { return scope() }, workspaceID, get sessionID() { return props.sessionID }, desk: props.meeting,
      get connected() { return props.connected && props.meeting.supportsReview(scope()) },
      get device() { return props.deviceName ?? deviceID }, get project() { return props.projectName ?? props.meeting.recentProject() ?? workspaceID } }
  }, undefined, { equals: (a, b) => a?.workspaceID === b?.workspaceID && a?.scope.deviceID === b?.scope.deviceID })
  const [recapView, setRecapView] = createSignal<"transcript" | "evidence">()
  const reviewOpen = createMemo(() => {
    const owner = project()
    const id = activeMeetingID()
    if (screen() !== "recap" || !owner || !id) return false
    if (recapView()) return recapView() === "evidence"
    return props.historyStatus !== undefined || !!owner.desk.reader(owner.scope, owner.workspaceID, id).finding
  })
  const recapSwitchLabel = () => reviewOpen() ? "Transcript and bookmarks" : "Review evidence"
  let mounted = true
  onCleanup(() => { mounted = false })
  createEffect(on([project, activeMeetingID, () => props.historyStatus !== undefined], () => setRecapView(undefined), { defer: true }))
  createEffect(on(createMemo(() => JSON.stringify([props.deviceID, props.workspaceID])), () => {
    setRecentQuery("")
    setRecentSearchOpen(false)
  }, { defer: true }))

  const scrollViewKey = createMemo(() => {
    const id = activeMeetingID()
    if (!id) return undefined
    return `${id}:${screen() === "recap" ? "recap" : "live"}`
  })

  const isBookmarkFilterActive = () =>
    screen() === "recap" ? recapTab() === "bookmarks" : onlyBookmarks()

  const isTranscriptFiltered = () =>
    Boolean(transcriptQuery().trim()) || isBookmarkFilterActive()

  const bookmarkStorageKey = createMemo(() =>
    meetingBookmarkStorageKey(activeSnapshot(), activeNotes(), room(), props.meeting.reopened()),
  )
  const initialBookmarkKey = bookmarkStorageKey()
  const [bookmarks, setBookmarks] = createSignal(
    initialBookmarkKey ? readStoredBookmarks(initialBookmarkKey) : new Set<string>(),
  )

  createEffect(on(meetingPreferences, next => {
    setPrefs(next)
    if (!inCall(phase())) {
      setSource(next.source)
      setMicEnabled(next.includeMic)
    }
    setFollowLive(next.followLive)
  }, { defer: true }))

  createEffect(on(() => props.initialScreen, next => {
    if (!next) return
    setLocalScreen(next)
    setSourceMenuOpen(next === "sources")
    if (next === "recap") setRecapTab("transcript")
  }, { defer: true }))

  createEffect(on(screen, () => {
    setEditingLink(undefined)
    setStartStatus("")
  }, { defer: true }))

  createEffect(on(activeMeetingID, id => {
    const current = room()
    if (current?.selection && id === current.meetingID) {
      setSource(prefs().source)
      setMicEnabled(prefs().includeMic)
    }
    setCustomTitle(undefined)
    setSelectedSegment("")
    setCopyNotice("")
    setAskDraft("")
    setAsked("")
    setAttachedLink("")
    setStartStatus("")
    setRenamePending(false)
    setRenameError("")
    setRenameOpen(false)
    setExportOpen(false)
    setEditingLink(undefined)
    setTranscriptQuery("")
    setOnlyBookmarks(false)
    setRecapTab("transcript")
  }, { defer: true }))

  createEffect(on(sourceMenuOpen, open => {
    if (open) queueMicrotask(() => selectedSource?.focus())
  }))

  createEffect(on(transcriptSearchOpen, open => {
    if (open && typeof queueMicrotask === "function") {
      queueMicrotask(() => transcriptSearchInput?.focus())
    }
  }, { defer: true }))

  createEffect(on(bookmarkStorageKey, key => {
    if (!key) {
      setBookmarks(new Set<string>())
      return
    }
    setBookmarks(readStoredBookmarks(key))
  }, { defer: true }))

  const updatePrefs = (next: MeetingPreferences) => {
    setPrefs(next)
    chooseMeetingPreferences(next)
    if (!inCall(phase())) {
      setSource(next.source)
      setMicEnabled(next.includeMic)
    }
    setFollowLive(next.followLive)
  }

  const resetPrefs = () => {
    resetStoredMeetingPreferences()
    const next = meetingPreferences()
    setPrefs(next)
    if (!inCall(phase())) {
      setSource(next.source)
      setMicEnabled(next.includeMic)
    }
    setFollowLive(next.followLive)
  }

  onMount(() => {
    const syncPrefs = () => {
      const loaded = refreshMeetingPreferences()
      setPrefs(loaded)
      if (!inCall(phase())) {
        setSource(loaded.source)
        setMicEnabled(loaded.includeMic)
      }
      setFollowLive(loaded.followLive)
    }
    if (!props.draft) syncPrefs()
    const onStorage = (event: StorageEvent) => {
      if (event.key === MEETING_PREFERENCES_KEY || event.key === null) syncPrefs()
    }
    const onPointerDown = (event: PointerEvent) => {
      if (!exportOpen()) return
      const target = event.target
      if (target instanceof Node && exportWrap?.contains(target)) return
      setExportOpen(false)
    }
    window.addEventListener("storage", onStorage)
    document.addEventListener("pointerdown", onPointerDown)
    onCleanup(() => {
      window.removeEventListener("storage", onStorage)
      document.removeEventListener("pointerdown", onPointerDown)
    })
    if (props.listenScreenEvents === false) return
    const stop = onScreenEvent(detail => {
      const target = readMeetingScreen(detail)
      if (!target) return
      setScreen(target)
      setSourceMenuOpen(target === "sources")
      if (target === "recap") setRecapTab("transcript")
    })
    onCleanup(stop)
  })

  const meetingTitle = () => props.titleOverride ?? customTitle() ?? (activeSnapshot() ? textOf(activeSnapshot()!.title) : undefined) ?? "New meeting"
  const matchesActiveRoom = () => {
    const current = room()
    const snapshot = activeSnapshot()
    return !!current && current.meetingID === activeMeetingID() && (!snapshot || textOf(snapshot.sessionId) === current.sessionID)
  }
  const pausing = () => props.meeting.pausing() && matchesActiveRoom()
  const paused = () => activeSnapshot() ? isPausedSnapshot(activeSnapshot()!) : false
  const disconnected = () => activeSnapshot() ? isDisconnectedSnapshot(activeSnapshot()!) : false
  const captureState = () => captureStateOf(activeSnapshot())
  const hostCapture = () => !agentCapture() && (captureState() !== undefined || !!(matchesActiveRoom() && room()?.hostOffer && (phase() === "ready" || inCall(phase()))))
  const armedCapture = () => phase() === "ready" && !canJoinMeeting(activeSnapshot()!)
  const live = () => inCall(phase()) || armedCapture()
  const ready = () => phase() === "ready" && !armedCapture()
  const readyRoom = () => ready() && matchesActiveRoom() ? room() : undefined
  const controlsDisabled = () => !props.connected || props.meeting.pending() || !props.meeting.verified() || setupIssue() !== undefined
  const source = () => hostCapture() ? snapshotCaptureSource(activeSnapshot()!) ?? room()?.selection?.source ?? draftSource() : readyRoom()?.selection?.source ?? draftSource()
  const micEnabled = () => hostCapture() ? snapshotIncludeMic(activeSnapshot()!) ?? room()?.selection?.includeMic ?? false : readyRoom()?.selection?.includeMic ?? draftMic()
  const sourceDisabled = () => props.meeting.pending() || hostCapture() && (controlsDisabled() || !matchesActiveRoom())
  const toggleSources = () => !sourceDisabled() && setSourceMenuOpen(open => !open)
  const requestSource = (next: MeetingSource, includeMic: boolean) => {
    if (controlsDisabled() || !matchesActiveRoom()) return
    void props.meeting.act({ operation: "meeting.control", input: { action: "capture", capture_source: next, include_mic: includeMic } })
  }
  const selectAudio = (next: MeetingSource, includeMic: boolean) => {
    if (sourceDisabled() || next === source() && includeMic === micEnabled()) return
    if (hostCapture()) {
      requestSource(next, includeMic)
      return
    }
    const current = readyRoom()
    if (current) {
      props.meeting.selectAudio(current.meetingID, { source: next, includeMic })
      return
    }
    setSource(next)
    setMicEnabled(includeMic)
  }
  const listening = createMemo(() => {
    const snapshot = activeSnapshot()
    if (hostCapture() || agentCapture()) {
      const current = room()
      if (!current || !matchesActiveRoom() || current.scope.generation !== props.generation || props.meeting.pending()) return false
      if (current.snapshot.revision !== snapshot?.revision || captureStateOf(current.snapshot) !== "flowing") return false
    }
    return !!snapshot && phase() === "listening" && props.connected && !pausing() && !paused() && !disconnected() &&
      (!room() || props.meeting.verified()) && hasMeetingAudio(snapshot, activeNotes(), matchesActiveRoom() ? room()?.beforeGap : undefined)
  })
  const inactiveLabel = () => {
    if (pausing()) return "Pausing…"
    if (phase() === "leaving") return "Stopping…"
    if (phase() === "joining") return "Joining meeting…"
    if (phase() === "waiting") return "Waiting for admission"
    if (agentCapture() && phase() === "ready") return "Press Start on the capture page to record"
    if (hostCapture() || agentCapture() && captureState()) return !props.connected || !props.meeting.verified() ? "Checking audio status…" : captureNotice(captureState()) ?? "Waiting for audio…"
    if (phase() === "ready") return "Ready to join"
    if (phase() === "listening") return props.connected ? "Waiting for audio…" : "Checking audio status…"
    return "No active meeting"
  }
  const canStop = () => live() || phase() === "ready"
  const interrupted = () => phase() === "failed" || phase() === "denied" || phase() === "interrupted" || /interrupt|fail|denied|disconnect/i.test(props.historyStatus ?? "")
  const notesUnavailable = () => interrupted() || Boolean(props.meeting.readError() && matchesActiveRoom())
  const completed = () => !!activeMeetingID() && (activeSnapshot() ? phase() === "left" : props.historyStatus === "stopped")
  const recapSaved = () => !notesUnavailable() && !live() && hasRecapContent(activeNotes())

  const sendControl = (action: MeetingControlAction) => {
    if (controlsDisabled() || !matchesActiveRoom()) return
    void props.meeting.act({ operation: "meeting.control", input: { action } })
  }

  const [stopping, setStopping] = createSignal<{ id: string; screen: MeetingScreen }>()
  createEffect(() => {
    const target = stopping()
    if (!target) return
    if (activeMeetingID() !== target.id || screen() !== target.screen) {
      setStopping(undefined)
      return
    }
    if (props.meeting.pending() || phase() === "leaving") return
    setStopping(undefined)
    if (phase() !== "left" && phase() !== "failed" && phase() !== "denied") return
    props.meeting.clearReopened()
    setScreen("recap")
    void props.meeting.refresh(true)
  })

  const leave = () => {
    if (!props.connected || props.meeting.pending() || !matchesActiveRoom()) return
    const id = activeMeetingID()
    if (!id || !canStop()) return
    const request = props.meeting.act({ operation: "meeting.leave" })
    setStopping({ id, screen: screen() })
    void request.then(ok => { if (!ok) setStopping(undefined) })
  }

  const toggleBookmark = (id: string) => {
    const wasMarked = bookmarks().has(id)
    const next = new Set(bookmarks())
    if (wasMarked) next.delete(id)
    else next.add(id)
    setBookmarks(next)
    const key = bookmarkStorageKey()
    if (key) writeStoredBookmarks(key, next)
    const row = segments().find(seg => textOf(seg.id) === id)
    const stamp = row?.startMs !== undefined ? ` · ${formatSegmentStamp(row.startMs)}` : ""
    setCopyNotice(wasMarked ? `Bookmark removed${stamp}` : `Bookmarked${stamp}`)
  }

  const restoreScrollPosition = () => {
    const key = scrollViewKey()
    if (!key || !transcriptScroll) return
    const saved = savedScroll.get(key)
    if (saved === undefined) return
    if (screen() !== "recap" && followLive()) return
    transcriptScroll.scrollTop = saved
  }

  const jumpToSegment = (id: string) => {
    const target = segments().find(seg => textOf(seg.id) === id)
    if (!target) {
      setCopyNotice("Segment unavailable in loaded transcript")
      return
    }
    setTranscriptQuery("")
    setOnlyBookmarks(false)
    setRecapTab("transcript")
    setSelectedSegment(id)
    setFollowLive(false)
    const focusRow = () => {
      if (!transcriptScroll) return
      const row = transcriptScroll.querySelector<HTMLElement>(`[data-segment="${escapeSelectorValue(id)}"]`)
      if (!row) return
      if (typeof row.scrollIntoView === "function") row.scrollIntoView({ block: "nearest" })
      row.focus({ preventScroll: true })
      const key = scrollViewKey()
      if (key) savedScroll.set(key, transcriptScroll.scrollTop)
    }
    if (typeof queueMicrotask === "function") queueMicrotask(focusRow)
    else focusRow()
  }

  const jumpToLive = () => {
    setFollowLive(true)
    if (!transcriptScroll) return
    transcriptScroll.scrollTop = transcriptScroll.scrollHeight
    const key = scrollViewKey()
    if (key) savedScroll.set(key, transcriptScroll.scrollTop)
  }

  const segments = createMemo(() => dedupeMeetingSegments(activeNotes()?.segments ?? []))
  createEffect(() => {
    const count = segments().length
    const partial = activeSnapshot() ? textOf(activeSnapshot()!.partialTranscript) : undefined
    const filtered = isTranscriptFiltered()
    if (filtered) return
    if ((count > 0 || partial) && screen() !== "recap" && followLive() && transcriptScroll) {
      transcriptScroll.scrollTop = transcriptScroll.scrollHeight
      const key = scrollViewKey()
      if (key) savedScroll.set(key, transcriptScroll.scrollTop)
      return
    }
    if (typeof queueMicrotask === "function") queueMicrotask(restoreScrollPosition)
  })
  createEffect(on([scrollViewKey, isTranscriptFiltered, reviewOpen], ([, filtered, reviewing], previous) => {
    if (!previous || filtered || reviewing) return
    if (typeof queueMicrotask === "function") queueMicrotask(restoreScrollPosition)
    else restoreScrollPosition()
  }, { defer: true }))
  const visibleSegments = createMemo(() =>
    filterMeetingSegments(
      segments(),
      transcriptQuery(),
      bookmarks(),
      screen() === "recap" ? recapTab() === "bookmarks" : onlyBookmarks(),
    ),
  )

  const partialSnapshot = () => screen() !== "recap" && listening() && !isTranscriptFiltered() ? activeSnapshot() : undefined
  const rows = createMemo(() => transcriptRows(visibleSegments(), partialSnapshot()))

  const latestStartMs = createMemo(() => {
    const list = segments()
    if (!list.length) return undefined
    const last = list[list.length - 1]
    return last?.endMs ?? last?.startMs
  })

  const [clockNow, setClockNow] = createSignal(performance.now())
  createEffect(() => {
    if (!listening()) return
    setClockNow(performance.now())
    const timer = setInterval(() => setClockNow(performance.now()), 1000)
    onCleanup(() => clearInterval(timer))
  })
  const displayElapsedMs = () => {
    const clock = matchesActiveRoom() ? room()?.clock : undefined
    if (props.elapsedMs !== undefined) return props.elapsedMs
    if (hostCapture() || agentCapture() || matchesActiveRoom() && room()?.hostOffer) return clock ? advanceRecordingClock(clock, false, Math.min(clockNow(), room()?.audioUntil ?? Infinity)).elapsed : 0
    if (!clock || (!live() && !clock.elapsed)) return latestStartMs()
    return advanceRecordingClock(clock, false, clockNow()).elapsed
  }

  const filteredRecent = createMemo(() => {
    const needle = recentQuery().trim().toLowerCase()
    const items = props.recent ?? []
    if (!needle) return items
    return items.filter(item => item.title.toLowerCase().includes(needle))
  })

  const isQuestionItem = (item: MeetingIntelligence["findings"][number]) => {
    const status = textOf(item.status)?.toLowerCase() ?? ""
    const text = textOf(item.text)?.trim() ?? ""
    return status.includes("question") || text.endsWith("?")
  }

  const recapDecisions = createMemo(() =>
    (activeNotes()?.findings ?? []).filter(item => !isQuestionItem(item)),
  )

  const recapQuestions = createMemo(() =>
    (activeNotes()?.findings ?? []).filter(item => isQuestionItem(item)),
  )

  const bookmarkActiveSegment = () => {
    const list = segments()
    if (!list.length) return
    const targetId = selectedSegment() || textOf(list[list.length - 1]?.id)
    if (targetId) toggleBookmark(targetId)
  }

  const boundSource = () => {
    const snap = activeSnapshot()
    return snap && (inCall(phase()) || hostCapture() || agentCapture()) ? snapshotCaptureSource(snap) : source()
  }
  const boundMic = () => {
    const snap = activeSnapshot()
    return snap && (inCall(phase()) || hostCapture() || agentCapture()) ? snapshotIncludeMic(snap) : micEnabled()
  }
  const sourceLabel = () => boundSource() === "system-audio" ? "System audio" : boundSource() === "meet-tab" ? "Meet tab" : "Source not reported"
  const micLabel = () => boundMic() === undefined ? "Mic not reported" : boundMic() ? "Mic on" : "Mic off"
  const nextSource = () => source() === "system-audio" ? "System audio" : "Meet tab"
  const languageLabel = () => prefs().language === "th" ? "Thai" : "English"
  const linkValid = () => !meetLink().trim() || validMeet(meetLink().trim())
  const meetAttached = () => Boolean(meetLink().trim() && validMeet(meetLink().trim()))
  const route = () => ready() || live() ? activeSnapshot() : undefined
  const translate = () => liveTranslate(textOf(route()?.liveModel) ?? currentReadiness()?.model)
  const incompatible = () => meetAttached() && translate() && mode() !== "private"
  const joinTarget = createJoinTarget(
    () => ({ meet: meetLink().trim(), mode: mode(), speaking_enabled: false, source: source(), include_mic: micEnabled() }),
    currentReadiness, route, () => [props.deviceID, props.generation, props.workspaceID, props.sessionID, prefs().language, screen()],
  )
  const participant = () => {
    const snapshot = route()
    const defaults = currentReadiness()
    const voice = snapshot?.liveModel ? [textOf(snapshot.liveProvider), textOf(snapshot.liveModel), textOf(snapshot.liveProfile), textOf(snapshot.voice)]
      : [defaults?.provider, defaults?.model, defaults?.profile, defaults?.voice]
    return voice.filter(value => value && validLabel(value)).join(" · ")
  }
  const audience = () => <Show when={!live() && meetAttached()}>
    <div class="meeting-audience">
      <MeetingParticipation mode={mode()} change={setMode} translate={translate()} disabled={!props.connected || props.meeting.pending() || !!setupIssue()} />
      <span class="meeting-meta">Visible Meet participant · Room speech off<br />{participant()}</span>
      <Show when={incompatible()}><span class="field__error" role="status">{translationIssue}</span></Show>
    </div>
  </Show>

  const readyInstructions = () => {
    if (!props.meeting.verified()) return "Checking audio status…"
    if (meetAttached()) return "Not recording. Choose Join meeting to request admission."
    return captureNotice(captureState()) ?? "Not recording. Start requests permission to share audio on the connected computer."
  }

  const answers = createMemo(() => meetingEvidence(segments(), asked()))
  const submitAsk = (event: Event) => {
    event.preventDefault()
    const question = askDraft().trim()
    if (!question) return
    if (screen() !== "recap" && screen() !== "ask") setScreen("ask")
    setAsked(question)
    setAskDraft("")
  }

  const answer = () => (
    <Show when={asked()}>
      <section class="meeting-answer meeting-note-card" aria-label="Read-only answer" aria-live="polite">
        <strong>{asked()}</strong>
        <For each={answers()} fallback={<p>No matching speech or Meet chat in the loaded transcript.</p>}>{item => (
          <div>
            <span class="meeting-meta">{describeSegmentSource(textOf(item.source))}</span>
            <p>{textOf(item.text)}</p>
            {item.id && evidenceStamps([item.id])}
          </div>
        )}</For>
      </section>
    </Show>
  )

  const handleCopySummary = (ended = screen() === "recap") => {
    const text = buildMeetingExport(meetingTitle(), activeNotes(), "summary")
    copyText(text, ok => setCopyNotice(copyNoticeFor(ended, ok)))
  }

  const handleExport = (kind: "summary" | "transcript") => {
    setExportOpen(false)
    const content = buildMeetingExport(meetingTitle(), activeNotes(), kind)
    const suffix = kind === "transcript" ? "transcript" : "summary"
    downloadText(`${safeFileSlug(meetingTitle())}-${suffix}.txt`, content)
    setCopyNotice(exportNoticeFor(kind))
    exportButton?.focus({ preventScroll: true })
  }

  const closeLink = () => {
    setEditingLink(undefined)
    setStartStatus("")
    linkButton?.focus({ preventScroll: true })
  }
  const toggleLink = () => {
    if (linkOpen()) return closeLink()
    setSourceMenuOpen(false)
    setEditingLink(attachedLink())
    setAttachedLink("")
    linkInput?.focus({ preventScroll: true })
  }
  const confirmLink = () => {
    setAttachedLink(meetLink().trim())
    closeLink()
  }

  const handleSurfaceKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented) return
    if (exportOpen()) {
      event.preventDefault()
      event.stopPropagation()
      setExportOpen(false)
      exportButton?.focus({ preventScroll: true })
      return
    }
    if (sourceMenuOpen()) {
      event.preventDefault()
      event.stopPropagation()
      setSourceMenuOpen(false)
      sourceButton?.focus({ preventScroll: true })
      return
    }
    if (linkOpen()) {
      event.preventDefault()
      event.stopPropagation()
      closeLink()
      return
    }
    if (renameOpen()) {
      event.preventDefault()
      event.stopPropagation()
      setRenameOpen(false)
      setRenameError("")
      renameButton?.focus({ preventScroll: true })
    }
  }

  const switchRecapTab = (next: "transcript" | "bookmarks", focus = false) => {
    setRecapTab(next)
    setTranscriptQuery("")
    if (focus) {
      const target = next === "bookmarks" ? bookmarksTabButton : transcriptTabButton
      target?.focus({ preventScroll: true })
    }
  }

  const handleRecapTabKeyDown = (event: KeyboardEvent) => {
    const next = nextRecapTab(recapTab(), event.key)
    if (!next) return
    event.preventDefault()
    switchRecapTab(next, true)
  }

  const evidenceStamps = (ids: MeetingIntelligence["findings"][number]["segmentIds"]) => {
    const refs = resolveEvidenceRefs(ids, segments())
    return (
      <Show when={refs.length > 0}>
        <span class="meeting-stamps">
          <For each={refs}>{item => (
            <Show
              when={item.available}
              fallback={
                <span
                  class="meeting-stamp meeting-stamp--unavailable"
                  data-segment-ref={item.id}
                  aria-disabled="true"
                  title={item.title}
                >
                  {item.label}
                </span>
              }
            >
              <button
                type="button"
                class="meeting-stamp"
                data-segment-ref={item.id}
                data-start-ms={item.startMs !== undefined ? String(item.startMs) : undefined}
                aria-label={item.ariaLabel}
                title={item.title}
                onClick={() => jumpToSegment(item.id)}
              >
                {item.label}
              </button>
            </Show>
          )}</For>
        </span>
      </Show>
    )
  }

  const startDisabled = () => phase() === "leaving" || !live() && (props.meeting.pending() || !props.connected || !!setupIssue() || incompatible() ||
    ready() && (!readyRoom() || !props.meeting.verified() || captureState() === "pending" && !meetLink().trim()))
  const startRecording = () => {
    if (live()) {
      setScreen(paused() ? "paused" : disconnected() ? "disconnected" : "live")
      return
    }
    if (startDisabled()) return
    const trimmed = meetLink().trim()
    if (trimmed && !validMeet(trimmed)) {
      setStartStatus("Correct the Meet link or clear it to continue without joining.")
      queueMicrotask(() => linkInput?.focus())
      return
    }
    setStartStatus("")
    const joinPayload = trimmed ? joinTarget.input() : undefined
    if (ready()) {
      const current = readyRoom()
      if (!current) return
      if (!joinPayload) {
        if (canRetryCapture(captureState())) sendControl("retry")
        else requestSource(source(), micEnabled())
        return
      }
      void props.meeting.act({ operation: "meeting.join", input: joinPayload }).then(ok => {
        if (ok) setScreen("live")
      })
      return
    }
    if (props.onStart) {
      const reviewed = joinPayload && joinTarget.take()
      if (joinPayload && !reviewed) return
      props.onStart(source(), micEnabled(), joinPayload, reviewed)
      return
    }
    setStartStatus(
      source() === "system-audio"
        ? "System audio requires the native desktop runtime. Switch to Meet tab or open the desktop app."
        : "Open New meeting on the connected computer to request audio sharing.",
    )
  }

  const sourcePicker = () => (
    <Show when={sourceMenuOpen() && !agentCapture()}>
      <div class="meeting-source-popover" role="dialog" aria-label="Meeting sources">
        <For each={sourceOptions}>{option => (
          <button
            type="button"
            ref={element => { if (source() === option.value) selectedSource = element }}
            class={`meeting-source-option${source() === option.value ? " meeting-source-option--active" : ""}`}
            aria-pressed={source() === option.value}
            disabled={sourceDisabled()}
            onClick={() => {
              selectAudio(option.value, micEnabled())
              setSourceMenuOpen(false)
              sourceButton?.focus({ preventScroll: true })
            }}
          >
            <Icon name={option.value === "system-audio" ? "monitor" : "panel-left"} size={16} />
            <span class="meeting-source-option__copy">
              <strong>{option.label}</strong>
              <span class="meeting-meta">{option.detail}</span>
            </span>
            <Show when={source() === option.value}><Icon name="check" size={16} /></Show>
          </button>
        )}</For>
      </div>
    </Show>
  )

  const linkEditor = () => (
    <Show when={linkOpen() && !agentCapture() && (!hostCapture() || ready())}>
      <div class="meeting-link-editor" role="group" aria-label="Google Meet link">
        <label class="field">
          <span class="field__label">Google Meet link or code (optional)</span>
          <input
            class="input"
            type="text"
            ref={linkInput}
            placeholder="https://meet.google.com/abc-defg-hij"
            autocomplete="off"
            spellcheck={false}
            value={meetLink()}
            onInput={event => { setEditingLink(event.currentTarget.value); setStartStatus("") }}
          />
          <Show when={!linkValid()}>
            <span class="field__error">Use a Meet code like abc-defg-hij or an exact HTTPS Meet URL.</span>
          </Show>
        </label>
        <button type="button" class="button button--secondary button--small" disabled={!linkValid()} onClick={confirmLink}>Done</button>
      </div>
    </Show>
  )

  const headBar = (ended: boolean) => (
    <header class="meeting-head">
      <div class="meeting-head__title">
        <Show when={props.onBack}>
          <button type="button" class="button button--ghost button--icon" aria-label="Back to meetings" onClick={props.onBack}>
            <Icon name="arrow-left" size={16} />
          </button>
        </Show>
        <h1>{meetingTitle()}</h1>
        <button
          ref={renameButton}
          type="button"
          class="button button--ghost button--icon"
          aria-label="Rename meeting"
          onClick={() => {
            setTitleDraft(meetingTitle())
            setRenameOpen(open => !open)
          }}
        >
          <Icon name="edit" size={16} />
        </button>
        <Show when={!ended}>
          <Show when={!agentCapture() && (!hostCapture() || ready())}>
            <button ref={linkButton} type="button" class={`button button--ghost button--small${meetAttached() ? " meeting-chip--active" : ""}`} aria-expanded={linkOpen()} onClick={toggleLink}>
              <Icon name="external" size={15} />
              <span class="meeting-action-label">{meetAttached() ? "Meet attached" : "Add Meet link"}</span>
            </button>
          </Show>
          <button type="button" class="button button--ghost button--small meeting-bookmark" disabled={!segments().length} onClick={bookmarkActiveSegment}>
            <Icon name="bookmark" size={15} />
            <span class="meeting-action-label">Bookmark</span>
          </button>
        </Show>
      </div>
      <div class="meeting-head__tools">
        <Show when={ended}>
          <div ref={exportWrap} class="meeting-export-wrap">
            <button
              ref={exportButton}
              type="button"
              class="button button--secondary button--small"
              aria-haspopup="menu"
              aria-expanded={exportOpen()}
              aria-controls={exportOpen() ? "meeting-export-menu" : undefined}
              onClick={() => setExportOpen(open => !open)}
            >
              <Icon name="download" size={15} />
              <span class="meeting-action-label">Export</span>
              <Icon name="chevron-down" size={14} />
            </button>
            <Show when={exportOpen()}>
              <div id="meeting-export-menu" class="meeting-export-menu" role="menu">
                <button type="button" role="menuitem" class="button button--ghost button--small" onClick={() => handleExport("summary")}>Summary and next steps</button>
                <button type="button" role="menuitem" class="button button--ghost button--small" onClick={() => handleExport("transcript")}>Full transcript</button>
              </div>
            </Show>
          </div>
          <button type="button" class="button button--primary button--small" onClick={() => handleCopySummary(true)}>
            <Icon name="copy" size={15} />
            <span class="meeting-action-label">Copy summary</span>
          </button>
        </Show>
        <Show when={!ended && copyNotice()}><span class="meeting-meta" role="status">{copyNotice()}</span></Show>
      </div>
    </header>
  )

  const transcriptEntries = (panel?: { readonly id: string; readonly labelledBy: string }) => (
    <div
      ref={transcriptScroll}
      id={panel?.id}
      role={panel ? "tabpanel" : "region"}
      aria-labelledby={panel?.labelledBy}
      aria-label={panel ? undefined : "Meeting transcript"}
      class="meeting-entries"
      tabindex="0"
      onScroll={() => {
        if (!transcriptScroll || isTranscriptFiltered()) return
        const key = scrollViewKey()
        if (key) savedScroll.set(key, transcriptScroll.scrollTop)
        if (screen() === "recap") return
        const atBottom = transcriptScroll.scrollHeight - transcriptScroll.clientHeight - transcriptScroll.scrollTop < 25
        setFollowLive(atBottom)
      }}
    >
      <For
        each={[...rows().keys()]}
        fallback={
          <p class="meeting-empty">
            {emptyTranscriptMessage({
              query: transcriptQuery(),
              bookmarksOnly: isBookmarkFilterActive(),
              recap: screen() === "recap",
              listening: listening(),
              hasNotes: hasRecapContent(activeNotes()),
              disconnected: disconnected(),
              paused: paused(),
            })}
          </p>
        }
      >{id => {
        const row = () => rows().get(id)
        const src = () => row()?.source
        const marked = () => bookmarks().has(id)
        const stamp = () => row()?.startMs !== undefined ? formatSegmentStamp(row()?.startMs) : "--:--"
        const rangeTitle = () => formatSegmentRangeTitle(row()?.startMs, row()?.endMs)
        const isoTime = () => formatSegmentIso(row()?.startMs)
        return (
          <article
            data-segment={id}
            data-source={src() ?? "unknown"}
            data-partial={row()?.partial ? "true" : undefined}
            data-start-ms={row()?.startMs !== undefined ? String(row()?.startMs) : undefined}
            data-end-ms={row()?.endMs !== undefined ? String(row()?.endMs) : undefined}
            data-selected={selectedSegment() === id ? "true" : undefined}
            aria-current={selectedSegment() === id ? "location" : undefined}
            tabindex="0"
            class={`meeting-entry${selectedSegment() === id ? " meeting-entry--spot" : ""}${src() === "microphone" ? " meeting-entry--you" : src() === "chat" ? " meeting-entry--chat" : src() === "gap" ? " meeting-entry--gap" : ""}`}
            onClick={() => setSelectedSegment(id)}
            onKeyDown={event => {
              if (event.target !== event.currentTarget) return
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault()
                setSelectedSegment(id)
              }
            }}
          >
            <div class="meeting-entry__byline" aria-hidden="true">
              <Icon name={sourceIconName(src())} size={15} />
            </div>
            <div class="meeting-entry__content">
              <div class="meeting-entry__meta">
                <strong>{row()?.partial ? "Live" : describeSegmentSource(src())}</strong>
                <time dateTime={isoTime()} title={rangeTitle()}>{stamp()}</time>
                <Show when={!row()?.partial}>
                  <button
                  type="button"
                  class={`button button--ghost button--icon meeting-entry__mark${marked() ? " meeting-entry__mark--active" : ""}`}
                  aria-label={marked() ? "Remove bookmark" : "Bookmark this line"}
                  aria-pressed={marked()}
                  onClick={event => {
                    event.stopPropagation()
                    toggleBookmark(id)
                  }}
                >
                  <Icon name="bookmark" size={14} />
                  </button>
                </Show>
              </div>
              <p class={row()?.partial ? "meeting-partial" : undefined} role={row()?.partial ? "status" : undefined}>{row()?.text}</p>
            </div>
          </article>
        )
      }}</For>
      <Show when={!partialSnapshot()?.partialSegmentId && textOf(partialSnapshot()?.partialTranscript)?.trim()}>
        {partial => <p class="meeting-partial" role="status">Live · {partial()}</p>}
      </Show>
    </div>
  )

  const askComposer = () => (
    <form class="meeting-ask" onSubmit={submitAsk}>
      <input
        class="input"
        type="text"
        autocomplete="off"
        aria-label="Ask about this meeting"
        placeholder="Ask about this meeting…"
        value={askDraft()}
        onInput={event => setAskDraft(event.currentTarget.value)}
      />
      <button type="submit" class="button button--primary button--icon" aria-label="Send read-only question">
        <Icon name="arrow-up" size={16} />
      </button>
    </form>
  )

  const submitRename = async (event: Event) => {
    event.preventDefault()
    const next = titleDraft().trim()
    if (!next) {
      setRenameError("Meeting title must not be empty.")
      return
    }
    if (!props.onRename) {
      setRenameError("Renaming requires a connected meeting runtime.")
      return
    }
    setRenamePending(true)
    setRenameError("")
    const failure = await props.onRename(next)
    setRenamePending(false)
    if (failure) {
      setRenameError(failure)
      return
    }
    setCustomTitle(next)
    setRenameOpen(false)
  }

  const renameEditor = () => (
    <Show when={renameOpen()}>
      <form class="meeting-rename" onSubmit={event => { void submitRename(event) }}>
        <input class="input" type="text" aria-label="Meeting title" disabled={renamePending()} value={titleDraft()} onInput={event => { setRenameError(""); setTitleDraft(event.currentTarget.value) }} />
        <button type="submit" class="button button--primary button--small" disabled={renamePending()}>
          {renamePending() ? "Saving…" : "Save"}
        </button>
        <button type="button" class="button button--ghost button--small" disabled={renamePending()} onClick={() => { setRenameOpen(false); setRenameError("") }}>
          Cancel
        </button>
        <Show when={renameError()}>
          <span class="field__error" role="alert">{renameError()}</span>
        </Show>
      </form>
    </Show>
  )

  const emptyState = (openTranscript: boolean) => (
    <Show when={!notesUnavailable() || hasRecapContent(activeNotes())} fallback={
      <section class="meeting-empty-view" aria-label="Meeting notes unavailable">
        <p class="meeting-empty">{interrupted() ? "Finalization was interrupted. Check the source before starting again." : "Meeting notes could not be loaded. Refresh to retry without losing retained evidence."}</p>
        <div class="meeting-empty-actions">
          <button type="button" class="button button--primary" onClick={() => setScreen("home")}>
            New meeting
          </button>
          <button type="button" class="button button--secondary" onClick={() => { setScreen("sources"); setSourceMenuOpen(true) }}>
            Audio sources
          </button>
        </div>
      </section>
    }>
      <MeetingEmptyState
        ended={completed() ? true : live() ? false : undefined}
        selected={!!activeMeetingID()}
        interrupted={interrupted()}
        elapsedMs={displayElapsedMs()}
        notes={activeNotes()}
        onOpenTranscript={openTranscript ? () => setScreen(live() ? "live" : "recap") : undefined}
        onNewMeeting={() => setScreen("home")}
        onAudioSources={() => {
          setScreen("sources")
          setSourceMenuOpen(true)
        }}
      />
    </Show>
  )

  const readErrorBanner = () => (
    <Show when={props.meeting.readError() && matchesActiveRoom()}>
      <div class="meeting-alert meeting-alert--row" role="alert">
        <span>{props.meeting.readError()}</span>
        <Show when={props.connected}>
          <button
            type="button"
            class="button button--secondary button--small"
            disabled={props.meeting.pending()}
            onClick={() => void props.meeting.refresh(true)}
          >
            <Icon name="refresh" size={14} />
            Refresh
          </button>
        </Show>
      </div>
    </Show>
  )

  return (
    <section class="meeting-surface" data-screen={screen()} aria-label="Meeting workspace" onKeyDown={handleSurfaceKeyDown}>
      <Show when={screen() === "home" || screen() === "sources"}>
        <div class="meeting-home">
          <div class="meeting-home__sky" aria-hidden="true" />
          <div class="meeting-home__hero">
            <MeetingRibbon paused={pausing() || paused() || disconnected() || (hostCapture() || agentCapture()) && !listening()} />
            <h1>{live() ? meetingTitle() : ready() ? "Meeting ready" : "New meeting"}</h1>
            <Show when={live()}>
              <p class="meeting-meta">{`Current source: ${sourceLabel()} · ${micLabel()}`}</p>
              <Show when={!agentCapture()}><p class="meeting-meta">{hostCapture() ? "Changing the source or microphone requires new permission on the connected computer." : "Changes below apply to the next meeting."}</p></Show>
            </Show>
            <Show when={!agentCapture()}>
              <div class="meeting-source-row" role="group" aria-label="Meeting capture sources">
                <button ref={sourceButton} type="button" class="button button--ghost button--small" aria-disabled={sourceDisabled()} aria-expanded={sourceMenuOpen()} onClick={toggleSources}>
                  <Icon name={source() === "system-audio" ? "monitor" : "panel-left"} size={16} />
                  {nextSource()}
                  <Icon name="chevron-down" size={14} />
                </button>
                <span class="meeting-divider" aria-hidden="true" />
                <button type="button" class={`button button--ghost button--small${micEnabled() ? " meeting-chip--active" : ""}`} aria-disabled={sourceDisabled()} aria-pressed={micEnabled()} onClick={() => selectAudio(source(), !micEnabled())}>
                  <Icon name={micEnabled() ? "microphone" : "microphone-off"} size={16} />
                  {micEnabled() ? "Mic on" : "Mic off"}
                </button>
                <Show when={!hostCapture() || ready()}>
                  <span class="meeting-divider" aria-hidden="true" />
                  <button ref={linkButton} type="button" class={`button button--ghost button--small${meetAttached() ? " meeting-chip--active" : ""}`} aria-expanded={linkOpen()} onClick={toggleLink}>
                    <Icon name="external" size={16} />
                    {meetAttached() ? "Meet attached" : "Add Meet link"}
                  </button>
                </Show>
              </div>
            </Show>
            {sourcePicker()}
            {linkEditor()}
            {audience()}
            <div class="meeting-actions">
              <button type="button" class="button button--primary meeting-record-cta" disabled={startDisabled()} onClick={startRecording}>
                <Show when={!live() && !ready() && !meetAttached()}><span class="meeting-record-dot" aria-hidden="true" /></Show>
                {live() ? "Return to meeting" : meetAttached() ? "Join meeting" : captureState() === "pending" ? "Waiting for permission" : canRetryCapture(captureState()) ? "Retry" : "Start recording"}
              </button>
              <Show when={(hostCapture() || agentCapture()) && disconnected()}>
                <button type="button" class="button button--secondary button--small" disabled={controlsDisabled()} onClick={() => sendControl("retry")}>Retry</button>
              </Show>
              <Show when={readyRoom() || (hostCapture() || agentCapture()) && matchesActiveRoom() && canStop()}>
                <button type="button" class="button button--danger button--small" disabled={!props.connected || props.meeting.pending()} onClick={leave}>Stop</button>
              </Show>
            </div>
            <Show when={props.meeting.error()}><p class="meeting-alert" role="alert">{props.meeting.error()}</p></Show>
            {readErrorBanner()}
            <p class="meeting-meta" role="status">
              {!props.connected ? "Connect to the runtime before starting a meeting." : setupIssue()
                ? setupIssue()
                : startStatus()
                  ? startStatus()
                  : ready()
                    ? readyInstructions()
                    : hostCapture() || agentCapture()
                      ? listening() ? "Listening" : inactiveLabel()
                    : !live() && meetAttached()
                      ? "Join requests admission as a visible participant. Remove the link to share audio without joining."
                    : source() === "system-audio"
                      ? `${nextSource()}${micEnabled() ? " and microphone" : " only"} · Native capture requires macOS 14.2 or newer. Browser capture uses Meet tab.`
                      : `${nextSource()}${micEnabled() ? " and microphone" : " only"} · A Meet link alone does not confirm capture.`}
            </p>
          </div>
          <section class="meeting-recent" aria-label="Recent meetings">
            <div class="meeting-recent__head">
              <h2>Recent meetings</h2>
              <button type="button" class="button button--ghost button--icon" aria-label="Search recent meetings" onClick={() => setRecentSearchOpen(open => !open)}>
                <Icon name="search" size={16} />
              </button>
            </div>
            <Show when={project()} keyed>{owner => <RecordingImport owner={owner} onOpen={props.onOpenImport} />}</Show>
            <Show when={recentSearchOpen()}>
              <input
                class="input meeting-search-input"
                type="search"
                maxLength={256}
                disabled={!props.connected}
                aria-label="Filter recent meetings"
                placeholder="Search meetings…"
                value={recentQuery()}
                onInput={event => {
                  const next = event.currentTarget.value
                  setRecentQuery(next)
                  props.onSearchRecent?.(next)
                }}
              />
            </Show>
            <Show when={props.recentError}>
              <div class="meeting-alert meeting-alert--row" role="alert">{props.recentError}<button type="button" class="button button--secondary" disabled={!props.connected || props.recentLoading} onClick={() => props.onSearchRecent?.(recentQuery())}>Refresh meetings</button></div>
            </Show>
            <Show when={!props.connected || props.recentLoading || props.meeting.opening()}><p class="meeting-meta" role="status">{!props.connected ? "Reconnect to review meetings." : props.meeting.opening() ? "Opening meeting…" : "Loading meetings…"}</p></Show>
            <div class="meeting-recent__list" aria-busy={props.recentLoading}>
              <For each={filteredRecent()} fallback={<Show when={props.connected && !props.recentLoading && !props.recentError}><p class="meeting-empty">{recentQuery() ? "No matching meetings." : "No recent meetings recorded yet."}</p></Show>}>
                {(item, index) => (
                  <button type="button" class="meeting-recent__row" disabled={!props.connected || props.meeting.opening()} onClick={() => props.onOpenRecent?.(item.id)}>
                    <MeetingMeter count={11} seed={7 + index()} />
                    <strong>{item.title}<Show when={item.source}><span class="meeting-meta">{item.source} · {item.coverage} · {item.unresolved} to review</span></Show></strong>
                    <time class="meeting-meta" datetime={item.when}>{formatMeetingWhen(item.when)}</time>
                    <time class="meeting-meta">{item.elapsedMs === undefined ? "--:--" : formatElapsedClock(item.elapsedMs)}</time>
                    <Icon name="chevron-right" size={16} />
                  </button>
                )}
              </For>
              <Show when={project() && props.meeting.recentCursor()}>{cursor => <button type="button" class="button button--ghost" disabled={props.recentLoading || !props.connected} onClick={() => {
                const owner = project()
                if (owner) void owner.desk.listRecent(owner.scope, owner.workspaceID, recentQuery(), 50, cursor())
              }}>More meetings</button>}</Show>
            </div>
          </section>
        </div>
      </Show>

      <Show when={screen() === "live" || screen() === "paused" || screen() === "ask" || screen() === "disconnected"}>
        <div class="meeting-page">
          {headBar(false)}
          {renameEditor()}
          {linkEditor()}
          <Show when={ready()}>{audience()}</Show>
          <Show when={live() && !hostCapture() && !agentCapture()}>
            <p class="meeting-meta">Visible Meet participant · {participation.find(item => item.value === textOf(activeSnapshot()?.mode))?.label ?? "Mode not reported"} · {translate() || !activeSnapshot()?.speakingEnabled ? "Room speech off" : "Room speech enabled"}</p>
          </Show>
          <div class={`meeting-controls-card${disconnected() ? " meeting-controls-card--lost" : paused() ? " meeting-controls-card--paused" : ""}`} role="region" aria-label="Recording controls">
            <div class="meeting-readout">
              <span class={`meeting-led${disconnected() || paused() ? " meeting-led--warn" : !listening() ? " meeting-led--idle" : ""}`} aria-hidden="true" />
              <time class="meeting-clock" title="Observed recording time">{formatElapsedClock(displayElapsedMs())}</time>
            </div>
            <div class="meeting-meter-area" role="status">
              <Show when={disconnected()}><span class="meeting-state-word">{hostCapture() || agentCapture() ? "Audio source lost" : <><Icon name="refresh" size={16} class="meeting-spin" /> Reconnecting…</>}</span></Show>
              <Show when={!disconnected() && paused()}><span class="meeting-state-word">Paused</span></Show>
              <Show when={listening()}>
                <div class="meeting-live-meter">
                  <MeetingMeter count={48} seed={3} moving wide />
                  <span class="meeting-sr-only">Listening</span>
                </div>
              </Show>
              <Show when={!disconnected() && !paused() && !listening()}><span>{inactiveLabel()}</span></Show>
            </div>
            <span class="meeting-divider meeting-divider--tall" aria-hidden="true" />
            <div class="meeting-source-row meeting-source-row--compact">
              <Show when={!agentCapture()} fallback={<span class="meeting-meta">{sourceLabel()} · {micLabel()}</span>}>
                <button ref={sourceButton} type="button" class="button button--ghost button--small" aria-disabled={sourceDisabled()} aria-expanded={sourceMenuOpen()} onClick={toggleSources}>
                  <Icon name={boundSource() === "system-audio" ? "monitor" : "panel-left"} size={15} />
                  {sourceLabel()}
                </button>
                <button type="button" class={`button button--ghost button--small${boundMic() ? " meeting-chip--active" : ""}`} aria-disabled={sourceDisabled()} aria-pressed={boundMic()} onClick={() => selectAudio(source(), !micEnabled())}>
                  <Icon name={boundMic() ? "microphone" : "microphone-off"} size={15} />
                  {micLabel()}
                </button>
                <Show when={live() && !hostCapture()}>
                  <span class="meeting-meta">Next meeting: {nextSource()} · {micEnabled() ? "Mic on" : "Mic off"}</span>
                </Show>
              </Show>
            </div>
            <div class="meeting-control-actions">
              <Show when={disconnected() || canRetryCapture(captureState())} fallback={
                <Show when={live()}>
                  <button type="button" class="button button--secondary button--small" disabled={controlsDisabled()} onClick={() => sendControl(paused() ? "resume" : "pause")}>
                    {paused() ? "Resume" : "Pause"}
                  </button>
                </Show>
              }>
                <button type="button" class="button button--secondary button--small" disabled={controlsDisabled()} onClick={() => sendControl("retry")}>
                  <Icon name="refresh" size={15} />
                  Retry
                </button>
              </Show>
              <Show when={canStop()}>
                <button type="button" class="button button--danger button--small" disabled={!props.connected || props.meeting.pending()} onClick={leave}>
                  Stop
                </button>
              </Show>
            </div>
          </div>
          {sourcePicker()}
          <Show when={ready()}>
            <Show when={!hostCapture() || meetAttached()}>
              <p class="meeting-meta" role="status">{readyInstructions()}</p>
              <button type="button" class="button button--primary button--small" disabled={startDisabled()} onClick={startRecording}>{meetAttached() ? "Join meeting" : "Start recording"}</button>
            </Show>
          </Show>
          <Show when={disconnected()}>
            <p class="meeting-alert" role="alert">
              {captureNotice(captureState()) ?? textOf(activeSnapshot()?.reason) ?? "Audio source disconnected."} Audio gap · Earlier transcript entries are preserved.
            </p>
          </Show>
          <Show when={!disconnected() && screen() === "disconnected"}>
            <p class="meeting-meta" role="status">
              {live()
                ? listening() ? "Audio source is connected — no disconnect reported." : "No disconnect reported. Waiting for audio."
                : "No active meeting. Recovery controls appear here when an audio source disconnects mid-meeting."}
            </p>
          </Show>
          <Show when={props.meeting.error()}>
            <p class="meeting-alert" role="alert">{props.meeting.error()}</p>
          </Show>
          {readErrorBanner()}
          <Show when={!paused() && screen() === "paused"}>
            <p class="meeting-meta" role="status">
              {live()
                ? "Showing Pause & resume controls — current meeting is not paused."
                : "No active meeting. Start a meeting to pause or resume capture."}
            </p>
          </Show>
          <div class="meeting-live-grid">
            <section class="meeting-transcript-pane">
              <div class="meeting-pane-head">
                <h2>Transcript</h2>
                <div class="meeting-pane-tools">
                  <button type="button" class="button button--ghost button--small" aria-label="Translation view" onClick={() => setScreen("translation")}>
                    {languageLabel()}
                  </button>
                  <button type="button" class="button button--ghost button--icon" aria-label="Search transcript" onClick={() => setTranscriptSearchOpen(open => !open)}>
                    <Icon name="search" size={15} />
                  </button>
                  <button type="button" class={`button button--ghost button--icon${onlyBookmarks() ? " meeting-chip--active" : ""}`} aria-label="Show bookmarks" aria-pressed={onlyBookmarks()} onClick={() => setOnlyBookmarks(on => !on)}>
                    <Icon name="bookmark" size={15} />
                  </button>
                </div>
              </div>
              <Show when={transcriptSearchOpen()}>
                <input
                  ref={transcriptSearchInput}
                  class="input meeting-search-input"
                  type="search"
                  aria-label="Filter transcript"
                  placeholder="Search transcript…"
                  value={transcriptQuery()}
                  onInput={event => setTranscriptQuery(event.currentTarget.value)}
                />
              </Show>
              {transcriptEntries()}
              <Show when={listening()}>
                <div class="meeting-listening" role="status">
                  <MeetingMeter count={7} seed={5} moving />
                  <span>Listening…</span>
                </div>
              </Show>
              <Show when={disconnected()}>
                <div class="meeting-listening" role="status">Waiting for audio…</div>
                <Show when={!hostCapture() && !agentCapture()}><div class="meeting-listening" role="status">Meeting audio paused. Reconnecting…</div></Show>
              </Show>
              <Show when={!disconnected() && paused()}>
                <div class="meeting-listening" role="status">Paused</div>
              </Show>
              <Show when={!followLive() && !onlyBookmarks() && !transcriptQuery().trim()}>
                <button type="button" class="button button--secondary button--small meeting-jump-live" onClick={jumpToLive}>
                  Jump to live
                  <Icon name="chevron-down" size={14} />
                </button>
              </Show>
            </section>
            <section class="meeting-notes-pane">
              <div class="meeting-pane-head">
                <h2>Live notes</h2>
                <div class="meeting-pane-tools">
                  <Show when={screen() !== "ask" && asked()}>
                    <button type="button" class="button button--ghost button--small" onClick={() => setScreen("ask")}>Questions</button>
                  </Show>
                  <button type="button" class="button button--ghost button--icon" aria-label="Copy live notes" onClick={() => handleCopySummary(false)}>
                    <Icon name="copy" size={15} />
                  </button>
                </div>
              </div>
              <div class="meeting-notes-body">
                <Show when={screen() === "ask"} fallback={
                  <For
                    each={[
                      ...(activeNotes()?.findings ?? []).map(item => ({
                        item,
                        tone: isQuestionItem(item) ? "question" : "decision",
                        label: isQuestionItem(item) ? "Open question" : "Decision",
                      })),
                      ...(activeNotes()?.proposals ?? []).map(item => ({
                        item,
                        tone: "action",
                        label: "Action item",
                      })),
                    ]}
                    fallback={<p class="meeting-empty">Decisions and next steps will appear here.</p>}
                  >
                    {entry => (
                      <article class={`meeting-note-card meeting-note-card--${entry.tone}`}>
                        <div class="meeting-note-card__head">
                          <strong>{entry.label}</strong>
                          {evidenceStamps(entry.item.segmentIds)}
                        </div>
                        <p>{textOf(entry.item.text)}</p>
                      </article>
                    )}
                  </For>
                }>
                  <button type="button" class="button button--ghost button--small" onClick={() => setScreen("live")}>
                    <Icon name="chevron-left" size={15} />
                    Live notes
                  </button>
                  {answer()}
                  <Show when={!segments().length && !asked()}>
                    <p class="meeting-empty">No transcript evidence yet. Missing evidence will be reported instead of guessed.</p>
                  </Show>
                </Show>
              </div>
              {askComposer()}
            </section>
          </div>
        </div>
      </Show>

      <Show when={screen() === "recap"}>
        <div class="meeting-page meeting-recap">
          <Show when={!props.meeting.revoked()} fallback={<div class="meeting-alert meeting-alert--row" role="alert">{props.meeting.revoked()}<button type="button" class="button button--secondary" onClick={() => setScreen("home")}>Back to meetings</button></div>}>
          <Show when={activeMeetingID()}>
          {headBar(true)}
          {renameEditor()}
          <div class="meeting-meta-row">
            <span>{props.historySource ?? (activeSnapshot() && snapshotCaptureSource(activeSnapshot()!) === "system-audio" ? "System audio" : activeSnapshot() && snapshotCaptureSource(activeSnapshot()!) === "meet-tab" ? "Meet tab" : "Source not reported")}</span>
            <span class="meeting-meta-sep" aria-hidden="true" />
            <time>{formatElapsedClock(displayElapsedMs())}</time>
            <Show when={interrupted()}><span class="meeting-meta" role="status">Interrupted · {hasRecapContent(activeNotes()) ? "Retained notes shown below" : "No finalized notes reported"}</span></Show>
            <Show when={recapSaved()}>
              <span class="meeting-meta-sep" aria-hidden="true" />
              <span class="meeting-saved"><Icon name="check" size={14} /> Saved</span>
            </Show>
            <Show when={copyNotice()}><span role="status">{copyNotice()}</span></Show>
            <Show when={project() && activeMeetingID() && (!reviewOpen() || hasRecapContent(activeNotes()))}>
              <button type="button" class="button button--ghost meeting-recap-switch" aria-label={recapSwitchLabel()} onClick={() => setRecapView(reviewOpen() ? "transcript" : "evidence")}>{recapSwitchLabel()}</button>
            </Show>
          </div>
          </Show>
          <Show when={props.meeting.error()}>
            <p class="meeting-alert" role="alert">{props.meeting.error()}</p>
          </Show>
          {readErrorBanner()}
          <Show when={reviewOpen() && project()} keyed>{owner => <Show when={activeMeetingID()} keyed>{id =>
            <EvidenceReview owner={owner} meetingID={id} openSession={props.onOpenWork} onDeleted={() => {
              if (!mounted || screen() !== "recap" || props.workspaceID !== owner.workspaceID || props.deviceID !== owner.scope.deviceID || props.meeting.reopened()) return
              setScreen("home")
            }} />
          }</Show>}</Show>
          <Show when={!reviewOpen()}>
          <Show
            when={hasRecapContent(activeNotes())}
            fallback={emptyState(false)}
          >
            <div class="meeting-live-grid meeting-recap-grid">
              <section class="meeting-summary-pane">
                <h2>Summary</h2>
                <p>{textOf(activeNotes()?.summary)?.trim() || "No summary reported."}</p>
                <Show when={recapDecisions().length > 0}>
                  <section class="meeting-recap-section">
                    <h2>Decisions</h2>
                    <For each={recapDecisions()}>{item => (
                      <div class="meeting-fact">
                        <Icon name="check" size={16} />
                        <span>{textOf(item.text)}</span>
                        {evidenceStamps(item.segmentIds)}
                      </div>
                    )}</For>
                  </section>
                </Show>
                <Show when={(activeNotes()?.proposals.length ?? 0) > 0}>
                  <section class="meeting-recap-section">
                    <h2>Next steps</h2>
                    <For each={activeNotes()?.proposals}>{item => (
                      <div class="meeting-fact">
                        <Icon name="arrow-right" size={16} />
                        <span>{textOf(item.text)}</span>
                        {evidenceStamps(item.segmentIds)}
                      </div>
                    )}</For>
                  </section>
                </Show>
                <Show when={recapQuestions().length > 0}>
                  <section class="meeting-recap-section">
                    <h2>Open questions</h2>
                    <For each={recapQuestions()}>{item => (
                      <div class="meeting-fact">
                        <Icon name="help" size={16} />
                        <span>{textOf(item.text)}</span>
                        {evidenceStamps(item.segmentIds)}
                      </div>
                    )}</For>
                  </section>
                </Show>
                <Show when={textOf(activeNotes()?.plan)?.trim()}>
                  {plan => (
                    <section>
                      <h2>Plan</h2>
                      <p>{plan()}</p>
                    </section>
                  )}
                </Show>
              </section>
              <section class="meeting-notes-pane">
                <div class="meeting-pane-head">
                  <div class="meeting-seg meeting-seg--underline" role="tablist" aria-label="Recap view">
                    <button
                      ref={transcriptTabButton}
                      id="meeting-recap-tab-transcript"
                      type="button"
                      role="tab"
                      aria-selected={recapTab() === "transcript"}
                      aria-controls="meeting-recap-panel-transcript"
                      tabindex={recapTab() === "transcript" ? 0 : -1}
                      class={`meeting-seg__btn${recapTab() === "transcript" ? " meeting-seg__btn--active" : ""}`}
                      onClick={() => switchRecapTab("transcript")}
                      onKeyDown={handleRecapTabKeyDown}
                    >Transcript</button>
                    <button
                      ref={bookmarksTabButton}
                      id="meeting-recap-tab-bookmarks"
                      type="button"
                      role="tab"
                      aria-selected={recapTab() === "bookmarks"}
                      aria-controls="meeting-recap-panel-bookmarks"
                      tabindex={recapTab() === "bookmarks" ? 0 : -1}
                      class={`meeting-seg__btn${recapTab() === "bookmarks" ? " meeting-seg__btn--active" : ""}`}
                      onClick={() => switchRecapTab("bookmarks")}
                      onKeyDown={handleRecapTabKeyDown}
                    >Bookmarks</button>
                  </div>
                  <button type="button" class="button button--ghost button--icon" aria-label="Search transcript" onClick={() => setTranscriptSearchOpen(open => !open)}>
                    <Icon name="search" size={15} />
                  </button>
                </div>
                <Show when={transcriptSearchOpen()}>
                  <input
                    ref={transcriptSearchInput}
                    class="input meeting-search-input"
                    type="search"
                    aria-label="Filter recap transcript"
                    placeholder="Search transcript…"
                    value={transcriptQuery()}
                    onInput={event => setTranscriptQuery(event.currentTarget.value)}
                  />
                </Show>
                {transcriptEntries({
                  id: recapTab() === "bookmarks" ? "meeting-recap-panel-bookmarks" : "meeting-recap-panel-transcript",
                  labelledBy: recapTab() === "bookmarks" ? "meeting-recap-tab-bookmarks" : "meeting-recap-tab-transcript",
                })}
                {answer()}
                {askComposer()}
              </section>
            </div>
          </Show>
          </Show>
          </Show>
        </div>
      </Show>

      <Show when={screen() === "settings"}>
        <div class="meeting-page">
          <MeetingSettingsPanel
            value={prefs()}
            onChange={updatePrefs}
            onReset={resetPrefs}
            onOpenMeetings={() => setScreen(live() ? "live" : phase() === "left" ? "recap" : "home")}
            onOpenTranslation={() => setScreen("translation")}
          />
        </div>
      </Show>

      <Show when={screen() === "translation"}>
        <div class="meeting-page">
          <MeetingTranslationView
            segments={segments()}
            language={prefs().language}
            liveProvider={activeSnapshot() ? textOf(activeSnapshot()!.liveProvider) : undefined}
            liveModel={activeSnapshot() ? textOf(activeSnapshot()!.liveModel) : undefined}
            ended={completed()}
            paused={paused()}
            disconnected={disconnected()}
            error={props.meeting.error() || undefined}
            readError={matchesActiveRoom() ? (props.meeting.readError() || undefined) : undefined}
            onRefresh={props.connected && matchesActiveRoom() ? () => void props.meeting.refresh(true) : undefined}
            onBack={props.onBack}
            onOpenTranscript={() => setScreen(live() ? "live" : "recap")}
          />
        </div>
      </Show>

      <Show when={screen() === "empty"}>
        <div class="meeting-page">
          {readErrorBanner()}
          {emptyState(true)}
        </div>
      </Show>
    </section>
  )
}
