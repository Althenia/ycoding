import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js"
import { Icon } from "../../ui/icon"
import {
  buildMeetingExport,
  chooseMeetingPreferences,
  describeSegmentSource,
  filterMeetingSegments,
  formatElapsedClock,
  formatSegmentStamp,
  inCall,
  isDisconnectedSnapshot,
  isPausedSnapshot,
  MEETING_PREFERENCES_KEY,
  meetingGate,
  meetingPhaseKind,
  meetingPreferences,
  meetingReadiness,
  phaseOf,
  readMeetingPreferences,
  readMeetingScreen,
  readStoredBookmarks,
  refreshMeetingPreferences,
  resetStoredMeetingPreferences,
  snapshotCaptureSource,
  snapshotIncludeMic,
  textOf,
  validJoin,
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
import { MeetingRibbon } from "./meeting-ribbon"
import { MeetingSettingsPanel } from "./meeting-settings"
import { MeetingEmptyState, MeetingTranslationView } from "./meeting-translation"
import "./meeting.css"

export type RecentMeetingSummary = {
  readonly id: string
  readonly title: string
  readonly when: string
  readonly elapsedMs?: number
}

export type MeetingSurfaceProps = {
  readonly meeting: MeetingWorkspace
  readonly connected: boolean
  readonly generation: number
  readonly readiness?: MeetingReadiness
  readonly snapshot?: MeetingSnapshot
  readonly notes?: MeetingIntelligence
  readonly titleOverride?: string
  readonly recent?: readonly RecentMeetingSummary[]
  readonly recentError?: string
  readonly initialScreen?: MeetingScreen
  readonly onStart?: (source: MeetingSource, mic: boolean, join?: Join) => void
  readonly onOpenRecent?: (id: string) => void
  readonly onSearchRecent?: (query: string) => void
  readonly onRename?: (title: string) => Promise<string | undefined>
  readonly onBack?: () => void
  readonly listenScreenEvents?: boolean
}

const sourceOptions: readonly { readonly value: MeetingSource; readonly label: string; readonly detail: string }[] = [
  { value: "meet-tab", label: "Meet tab", detail: "Browser tab audio sharing via Chrome extension." },
  { value: "system-audio", label: "System audio", detail: "Native macOS system audio capture (requires desktop runtime)." },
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
  const room = () => props.meeting.room()
  const activeSnapshot = () => props.snapshot ?? room()?.snapshot
  const activeNotes = () => props.notes ?? room()?.notes
  const currentReadiness = () => props.readiness ?? meetingReadiness()
  const setupIssue = () => meetingGate(currentReadiness())

    let initial = props.initialScreen ?? (() => {
      const snap = activeSnapshot()
      if (!snap) return "home"
      const kind = meetingPhaseKind(snap)
      return kind === "lost" ? "disconnected" : kind
    })()
  const initialPrefs = readMeetingPreferences(MEETING_PREFERENCES_KEY)
  const [screen, setScreen] = createSignal<MeetingScreen>(initial)
  const [prefs, setPrefs] = createSignal(initialPrefs)
  const [source, setSource] = createSignal<MeetingSource>(initialPrefs.source)
  const [sourceMenuOpen, setSourceMenuOpen] = createSignal(props.initialScreen === "sources")
  const [micEnabled, setMicEnabled] = createSignal(initialPrefs.includeMic)
  const [meetLink, setMeetLink] = createSignal("")
  const [linkOpen, setLinkOpen] = createSignal(false)
  const [recentQuery, setRecentQuery] = createSignal("")
  const [recentSearchOpen, setRecentSearchOpen] = createSignal(false)
  const [transcriptQuery, setTranscriptQuery] = createSignal("")
  const [transcriptSearchOpen, setTranscriptSearchOpen] = createSignal(false)
  const [onlyBookmarks, setOnlyBookmarks] = createSignal(false)
  const [recapTab, setRecapTab] = createSignal<"transcript" | "bookmarks">("transcript")
  const [selectedSegment, setSelectedSegment] = createSignal("")
  const [followLive, setFollowLive] = createSignal(initialPrefs.followLive)
  const [askDraft, setAskDraft] = createSignal("")
  const [askStatus, setAskStatus] = createSignal("")
  const [startStatus, setStartStatus] = createSignal("")
  const [exportOpen, setExportOpen] = createSignal(false)
  const [copyNotice, setCopyNotice] = createSignal("")
  const [renameOpen, setRenameOpen] = createSignal(false)
  const [titleDraft, setTitleDraft] = createSignal("")
  const [renameError, setRenameError] = createSignal("")
  const [renamePending, setRenamePending] = createSignal(false)
  const [customTitle, setCustomTitle] = createSignal<string | undefined>()
  const [bookmarks, setBookmarks] = createSignal(new Set<string>())

  let transcriptScroll: HTMLDivElement | undefined

  const bookmarkStorageKey = createMemo(() => {
    const current = room()
    const id = activeSnapshot() ? textOf(activeSnapshot()!.meetingId) : undefined
    if (!id) return undefined
    return `ycoding.meeting.bookmarks.${current?.scope.deviceID ?? "local"}.${current?.workspaceID ?? "default"}.${id}`
  })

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
    setScreen(next)
    setSourceMenuOpen(next === "sources")
    if (next === "recap") setRecapTab("transcript")
  }, { defer: true }))

  createEffect(on(() => activeSnapshot() ? textOf(activeSnapshot()!.meetingId) : undefined, () => {
    setCustomTitle(undefined)
    setSelectedSegment("")
  }, { defer: true }))

  createEffect(() => {
    const key = bookmarkStorageKey()
    if (!key) {
      setBookmarks(new Set<string>())
      return
    }
    setBookmarks(readStoredBookmarks(key))
  })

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
    syncPrefs()
    const onStorage = (event: StorageEvent) => {
      if (event.key === MEETING_PREFERENCES_KEY || event.key === null) syncPrefs()
    }
    window.addEventListener("storage", onStorage)
    onCleanup(() => window.removeEventListener("storage", onStorage))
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
  const phase = () => activeSnapshot() ? phaseOf(activeSnapshot()!) : "idle"
  const paused = () => activeSnapshot() ? isPausedSnapshot(activeSnapshot()!) : false
  const disconnected = () => activeSnapshot() ? isDisconnectedSnapshot(activeSnapshot()!) : false
  const live = () => inCall(phase())
  const canStop = () => live() || phase() === "ready"
  const controlsDisabled = () => !props.connected || props.meeting.pending() || !props.meeting.verified() || setupIssue() !== undefined
  const recapSaved = () =>
    phase() === "left" ||
    Boolean(textOf(activeNotes()?.summary)?.trim()) ||
    (activeNotes()?.segments.length ?? 0) > 0 ||
    (activeNotes()?.findings.length ?? 0) > 0 ||
    (activeNotes()?.proposals.length ?? 0) > 0

  const sendControl = (action: MeetingControlAction) => {
    if (controlsDisabled()) return
    void props.meeting.act({ operation: "meeting.control", input: { action } })
  }

  const leave = () => {
    if (!props.connected || props.meeting.pending()) return
    void props.meeting.act({ operation: "meeting.leave" })
  }

  const toggleBookmark = (id: string) => {
    const next = new Set(bookmarks())
    if (next.has(id)) next.delete(id)
    if (!bookmarks().has(id)) next.add(id)
    setBookmarks(next)
    const key = bookmarkStorageKey()
    if (key) writeStoredBookmarks(key, next)
  }

  const jumpToSegment = (id: string) => {
    setTranscriptQuery("")
    setOnlyBookmarks(false)
    setRecapTab("transcript")
    setSelectedSegment(id)
    setFollowLive(false)
    if (!transcriptScroll) return
    const row = transcriptScroll.querySelector<HTMLElement>(`[data-segment="${CSS.escape(id)}"]`)
    row?.scrollIntoView({ block: "nearest" })
  }

  const jumpToLive = () => {
    setFollowLive(true)
    if (!transcriptScroll) return
    transcriptScroll.scrollTop = transcriptScroll.scrollHeight
  }

  const segments = createMemo(() => activeNotes()?.segments ?? [])
  createEffect(() => {
    const count = segments().length
    if (count > 0 && followLive() && transcriptScroll) {
      transcriptScroll.scrollTop = transcriptScroll.scrollHeight
    }
  })
  const visibleSegments = createMemo(() =>
    filterMeetingSegments(
      segments(),
      transcriptQuery(),
      bookmarks(),
      screen() === "recap" ? recapTab() === "bookmarks" : onlyBookmarks(),
    ),
  )

  const latestStartMs = createMemo(() => {
    const list = segments()
    if (!list.length) return undefined
    const last = list[list.length - 1]
    return last?.endMs ?? last?.startMs
  })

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
    return (snap && inCall(phase()) ? snapshotCaptureSource(snap) : undefined) ?? source()
  }
  const boundMic = () => {
    const snap = activeSnapshot()
    return (snap && inCall(phase()) ? snapshotIncludeMic(snap) : undefined) ?? micEnabled()
  }
  const sourceLabel = () => boundSource() === "system-audio" ? "System audio" : "Meet tab"
  const languageLabel = () => prefs().language === "th" ? "Thai" : "English"
  const linkValid = () => !meetLink().trim() || validMeet(meetLink().trim())
  const meetAttached = () => Boolean(meetLink().trim() && validMeet(meetLink().trim()))

  const submitAsk = (event: Event) => {
    event.preventDefault()
    const question = askDraft().trim()
    if (!question) return
    if (!segments().length) {
      setAskStatus("No transcript evidence yet. Capture or add Meet chat context before asking.")
      return
    }
    if (controlsDisabled()) {
      setAskStatus("Reconnect and verify the meeting before sending a read-only question.")
      return
    }
    setAskStatus("")
    void props.meeting
      .act({
        operation: "meeting.prompt",
        input: {
          text: `Read-only meeting question (do not run tools or modify files): ${question}`,
          include_transcript: true,
        },
      })
      .then(ok => {
        if (ok) {
          setAskDraft("")
          setAskStatus("Question sent to the private Session with transcript evidence (read-only).")
        }
      })
  }

  const handleCopySummary = () => {
    const text = buildMeetingExport(meetingTitle(), activeNotes(), "summary")
    copyText(text, ok => setCopyNotice(ok ? "Summary copied" : "Clipboard unavailable"))
  }

  const handleExport = (kind: "summary" | "transcript") => {
    setExportOpen(false)
    const content = buildMeetingExport(meetingTitle(), activeNotes(), kind)
    const suffix = kind === "transcript" ? "transcript" : "summary"
    downloadText(`${safeFileSlug(meetingTitle())}-${suffix}.txt`, content)
  }

  const startRecording = () => {
    const trimmed = meetLink().trim()
    if (trimmed && !validMeet(trimmed)) {
      setLinkOpen(true)
      return
    }
    setStartStatus("")
    const joinPayload: Join | undefined = trimmed && validJoin({ meet: trimmed, mode: "when-addressed", speaking_enabled: false })
      ? { meet: trimmed, mode: "when-addressed", speaking_enabled: false, source: source(), include_mic: micEnabled() }
      : undefined
    if (props.onStart) {
      props.onStart(source(), micEnabled(), joinPayload)
      return
    }
    if (joinPayload && phase() === "ready" && props.connected && !setupIssue()) {
      void props.meeting.act({ operation: "meeting.join", input: joinPayload })
      return
    }
    if (live()) {
      setScreen("live")
      return
    }
    setStartStatus(
      source() === "system-audio"
        ? "System audio requires the native desktop runtime. Switch to Meet tab or open the desktop app."
        : "Start recording is not wired on this view. Use the Meeting panel or send a Meet link in chat.",
    )
  }

  const sourcePicker = () => (
    <Show when={sourceMenuOpen()}>
      <div class="meeting-source-popover" role="dialog" aria-label="Meeting sources">
        <For each={sourceOptions}>{option => (
          <button
            type="button"
            class={`meeting-source-option${source() === option.value ? " meeting-source-option--active" : ""}`}
            aria-pressed={source() === option.value}
            onClick={() => {
              setSource(option.value)
              setSourceMenuOpen(false)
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
    <Show when={linkOpen()}>
      <div class="meeting-link-editor" role="group" aria-label="Google Meet link">
        <label class="field">
          <span class="field__label">Google Meet link or code (optional)</span>
          <input
            class="input"
            type="text"
            placeholder="https://meet.google.com/abc-defg-hij"
            autocomplete="off"
            spellcheck={false}
            value={meetLink()}
            onInput={event => setMeetLink(event.currentTarget.value)}
          />
          <Show when={!linkValid()}>
            <span class="field__error">Use a Meet code like abc-defg-hij or an exact HTTPS Meet URL.</span>
          </Show>
        </label>
        <button type="button" class="button button--secondary button--small" onClick={() => setLinkOpen(false)}>Done</button>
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
          <button type="button" class={`button button--ghost button--small${meetAttached() ? " meeting-chip--active" : ""}`} onClick={() => setLinkOpen(open => !open)}>
            <Icon name="external" size={15} />
            {meetAttached() ? "Meet attached" : "Add Meet link"}
          </button>
          <button type="button" class="button button--ghost button--small" disabled={!segments().length} onClick={bookmarkActiveSegment}>
            <Icon name="bookmark" size={15} />
            Bookmark
          </button>
        </Show>
      </div>
      <div class="meeting-head__tools">
        <Show when={ended}>
          <div class="meeting-export-wrap">
            <button type="button" class="button button--secondary button--small" aria-expanded={exportOpen()} onClick={() => setExportOpen(open => !open)}>
              <Icon name="download" size={15} />
              Export
              <Icon name="chevron-down" size={14} />
            </button>
            <Show when={exportOpen()}>
              <div class="meeting-export-menu" role="menu">
                <button type="button" role="menuitem" class="button button--ghost button--small" onClick={() => handleExport("summary")}>Summary and next steps</button>
                <button type="button" role="menuitem" class="button button--ghost button--small" onClick={() => handleExport("transcript")}>Full transcript</button>
              </div>
            </Show>
          </div>
          <button type="button" class="button button--primary button--small" onClick={handleCopySummary}>
            <Icon name="copy" size={15} />
            Copy summary
          </button>
        </Show>
        <Show when={!ended && copyNotice()}><span class="meeting-meta" role="status">{copyNotice()}</span></Show>
      </div>
    </header>
  )

  const transcriptEntries = () => (
    <div
      ref={transcriptScroll}
      class="meeting-entries"
      role="region"
      aria-label="Meeting transcript"
      tabindex="0"
      onScroll={() => {
        if (!transcriptScroll) return
        const atBottom = transcriptScroll.scrollHeight - transcriptScroll.clientHeight - transcriptScroll.scrollTop < 25
        setFollowLive(atBottom)
      }}
    >
      <For
        each={visibleSegments()}
        fallback={
          <p class="meeting-empty">
            {transcriptQuery() || onlyBookmarks() || (screen() === "recap" && recapTab() === "bookmarks")
              ? "No matching lines."
              : screen() === "recap"
                ? "No speech detected."
                : disconnected()
                  ? "Waiting for audio source to reconnect…"
                  : paused()
                    ? "Recording paused. No paused audio enters the transcript."
                    : "Listening for the first words…"}
          </p>
        }
      >{segment => {
        const id = () => textOf(segment.id) ?? ""
        const src = () => textOf(segment.source)
        const marked = () => bookmarks().has(id())
        const stamp = () => segment.startMs !== undefined ? formatSegmentStamp(segment.startMs) : "--:--"
        return (
          <article
            data-segment={id()}
            data-source={src() ?? "unknown"}
            aria-selected={selectedSegment() === id()}
            tabindex="0"
            class={`meeting-entry${selectedSegment() === id() ? " meeting-entry--spot" : ""}${src() === "microphone" ? " meeting-entry--you" : src() === "chat" ? " meeting-entry--chat" : src() === "gap" ? " meeting-entry--gap" : ""}`}
            onClick={() => setSelectedSegment(id())}
            onKeyDown={event => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault()
                setSelectedSegment(id())
              }
            }}
          >
            <div class="meeting-entry__byline" aria-hidden="true">
              <Icon name={sourceIconName(src())} size={15} />
            </div>
            <div class="meeting-entry__content">
              <div class="meeting-entry__meta">
                <strong>{describeSegmentSource(src())}</strong>
                <time>{stamp()}</time>
                <button
                  type="button"
                  class={`button button--ghost button--icon meeting-entry__mark${marked() ? " meeting-entry__mark--active" : ""}`}
                  aria-label={marked() ? "Remove bookmark" : "Bookmark this line"}
                  aria-pressed={marked()}
                  onClick={() => toggleBookmark(id())}
                >
                  <Icon name="bookmark" size={14} />
                </button>
              </div>
              <p>{textOf(segment.text)}</p>
            </div>
          </article>
        )
      }}</For>
      <Show when={activeSnapshot()?.partialTranscript}>
        {partial => <p class="meeting-partial" role="status">Live · {textOf(partial())}</p>}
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

  return (
    <section class="meeting-surface" data-screen={screen()} aria-label="Meeting workspace">
      <Show when={screen() === "home" || screen() === "sources"}>
        <div class="meeting-home">
          <div class="meeting-home__sky" aria-hidden="true" />
          <div class="meeting-home__hero">
            <MeetingRibbon paused={paused()} />
            <h1>{live() ? meetingTitle() : "New meeting"}</h1>
            <div class="meeting-source-row" role="group" aria-label="Meeting capture sources">
              <button type="button" class="button button--ghost button--small" aria-expanded={sourceMenuOpen()} onClick={() => setSourceMenuOpen(open => !open)}>
                <Icon name={source() === "system-audio" ? "monitor" : "panel-left"} size={16} />
                {sourceLabel()}
                <Icon name="chevron-down" size={14} />
              </button>
              <span class="meeting-divider" aria-hidden="true" />
              <button type="button" class={`button button--ghost button--small${micEnabled() ? " meeting-chip--active" : ""}`} aria-pressed={micEnabled()} onClick={() => setMicEnabled(on => !on)}>
                <Icon name={micEnabled() ? "microphone" : "microphone-off"} size={16} />
                {micEnabled() ? "Mic on" : "Mic off"}
              </button>
              <span class="meeting-divider" aria-hidden="true" />
              <button type="button" class={`button button--ghost button--small${meetAttached() ? " meeting-chip--active" : ""}`} onClick={() => setLinkOpen(open => !open)}>
                <Icon name="external" size={16} />
                {meetAttached() ? "Meet attached" : "Add Meet link"}
              </button>
            </div>
            {sourcePicker()}
            {linkEditor()}
            <button type="button" class="button button--primary meeting-record-cta" onClick={startRecording}>
              <span class="meeting-record-dot" aria-hidden="true" />
              {live() ? "Return to meeting" : "Start recording"}
            </button>
            <p class="meeting-meta" role="status">
              {setupIssue()
                ? setupIssue()
                : startStatus()
                  ? startStatus()
                  : source() === "system-audio"
                    ? `${sourceLabel()}${micEnabled() ? " and microphone" : " only"} · System audio requires the native desktop runtime; browser capture uses Meet tab.`
                    : `${sourceLabel()}${micEnabled() ? " and microphone" : " only"} · A Meet link alone does not confirm capture.`}
            </p>
          </div>
          <section class="meeting-recent" aria-label="Recent meetings">
            <div class="meeting-recent__head">
              <h2>Recent meetings</h2>
              <button type="button" class="button button--ghost button--icon" aria-label="Search recent meetings" onClick={() => setRecentSearchOpen(open => !open)}>
                <Icon name="search" size={16} />
              </button>
            </div>
            <Show when={recentSearchOpen()}>
              <input
                class="input meeting-search-input"
                type="search"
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
              <p class="meeting-alert" role="alert">{props.recentError}</p>
            </Show>
            <div class="meeting-recent__list">
              <For each={filteredRecent()} fallback={<p class="meeting-empty">{recentQuery() ? "No matching meetings." : "No recent meetings recorded yet."}</p>}>
                {(item, index) => (
                  <button type="button" class="meeting-recent__row" onClick={() => props.onOpenRecent?.(item.id)}>
                    <MeetingMeter count={11} seed={7 + index()} />
                    <strong>{item.title}</strong>
                    <span class="meeting-meta">{item.when}</span>
                    <time class="meeting-meta">{item.elapsedMs === undefined ? "--:--" : formatElapsedClock(item.elapsedMs)}</time>
                    <Icon name="chevron-right" size={16} />
                  </button>
                )}
              </For>
            </div>
          </section>
        </div>
      </Show>

      <Show when={screen() === "live" || screen() === "paused" || screen() === "ask" || screen() === "disconnected"}>
        <div class="meeting-page">
          {headBar(false)}
          {renameEditor()}
          {linkEditor()}
          <div class={`meeting-controls-card${disconnected() ? " meeting-controls-card--lost" : paused() ? " meeting-controls-card--paused" : ""}`} role="region" aria-label="Recording controls">
            <div class="meeting-readout">
              <span class={`meeting-led${disconnected() || paused() ? " meeting-led--warn" : ""}`} aria-hidden="true" />
              <time class="meeting-clock">{formatElapsedClock(latestStartMs())}</time>
            </div>
            <div class="meeting-meter-area" role="status">
              <Show when={disconnected()}><span class="meeting-state-word"><Icon name="refresh" size={16} class="meeting-spin" /> Reconnecting…</span></Show>
              <Show when={!disconnected() && paused()}><span class="meeting-state-word">Paused</span></Show>
              <Show when={!disconnected() && !paused() && live()}>
                <div class="meeting-live-meter">
                  <MeetingMeter count={48} seed={3} moving wide />
                  <span class="meeting-sr-only">Listening</span>
                </div>
              </Show>
              <Show when={!disconnected() && !paused() && !live()}><span>No active meeting</span></Show>
            </div>
            <span class="meeting-divider meeting-divider--tall" aria-hidden="true" />
            <div class="meeting-source-row meeting-source-row--compact">
              <button type="button" class="button button--ghost button--small" aria-expanded={sourceMenuOpen()} onClick={() => setSourceMenuOpen(open => !open)}>
                <Icon name={boundSource() === "system-audio" ? "monitor" : "panel-left"} size={15} />
                {sourceLabel()}
              </button>
              <button type="button" class={`button button--ghost button--small${boundMic() ? " meeting-chip--active" : ""}`} aria-pressed={boundMic()} onClick={() => setMicEnabled(on => !on)}>
                <Icon name={boundMic() ? "microphone" : "microphone-off"} size={15} />
                {boundMic() ? "Mic on" : "Mic off"}
              </button>
              <Show when={live()}>
                <span class="meeting-meta">Source changes apply to your next meeting.</span>
              </Show>
            </div>
            <div class="meeting-control-actions">
              <Show when={disconnected()} fallback={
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
          <Show when={disconnected()}>
            <p class="meeting-alert" role="alert">
              {textOf(activeSnapshot()?.reason) ?? "Audio source disconnected. Prior transcript evidence is preserved."}
            </p>
          </Show>
          <Show when={!disconnected() && screen() === "disconnected"}>
            <p class="meeting-meta" role="status">
              {live()
                ? "Audio source is connected — no disconnect reported."
                : "No active meeting. Recovery controls appear here when an audio source disconnects mid-meeting."}
            </p>
          </Show>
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
                  class="input meeting-search-input"
                  type="search"
                  aria-label="Filter transcript"
                  placeholder="Search transcript…"
                  value={transcriptQuery()}
                  onInput={event => setTranscriptQuery(event.currentTarget.value)}
                />
              </Show>
              {transcriptEntries()}
              <Show when={live() && !disconnected() && !paused()}>
                <div class="meeting-listening" role="status">
                  <MeetingMeter count={7} seed={5} moving />
                  <span>Listening…</span>
                </div>
              </Show>
              <Show when={disconnected()}>
                <div class="meeting-listening" role="status">Waiting for audio…</div>
              </Show>
              <Show when={!disconnected() && paused()}>
                <div class="meeting-listening" role="status">Paused</div>
              </Show>
              <Show when={!followLive() && !onlyBookmarks() && !transcriptQuery()}>
                <button type="button" class="button button--secondary button--small meeting-jump-live" onClick={jumpToLive}>
                  Jump to live
                  <Icon name="chevron-down" size={14} />
                </button>
              </Show>
            </section>
            <section class="meeting-notes-pane">
              <div class="meeting-pane-head">
                <h2>{screen() === "ask" ? "Questions · Read-only" : "Live notes"}</h2>
                <div class="meeting-pane-tools">
                  <button type="button" class="button button--ghost button--small" onClick={() => setScreen(screen() === "ask" ? "live" : "ask")}>
                    {screen() === "ask" ? "Live notes" : "Questions"}
                  </button>
                  <button type="button" class="button button--ghost button--icon" aria-label="Copy live notes" onClick={handleCopySummary}>
                    <Icon name="copy" size={15} />
                  </button>
                </div>
              </div>
              <div class="meeting-notes-body">
                <Show when={screen() === "ask"} fallback={
                  <For each={[...(activeNotes()?.findings ?? []), ...(activeNotes()?.proposals ?? [])]} fallback={<p class="meeting-empty">Decisions and next steps will appear here.</p>}>
                    {item => {
                      const firstRef = () => item.segmentIds[0] ? textOf(item.segmentIds[0]) : undefined
                      const refRow = () => segments().find(seg => textOf(seg.id) === firstRef())
                      return (
                        <article class="meeting-note-card">
                          <div class="meeting-note-card__head">
                            <strong>{textOf(item.status) ?? "Note"}</strong>
                            <Show when={firstRef()}>
                              {refID => (
                                <button type="button" class="meeting-stamp" onClick={() => jumpToSegment(refID())}>
                                  {refRow()?.startMs !== undefined ? formatSegmentStamp(refRow()!.startMs) : refID()}
                                </button>
                              )}
                            </Show>
                          </div>
                          <p>{textOf(item.text)}</p>
                        </article>
                      )
                    }}
                  </For>
                }>
                  <p class="meeting-meta">Read-only grounded answers cite transcript and Meet chat timestamps. Tools that modify work are disabled here.</p>
                  <Show when={props.meeting.heldWork()}>
                    <div class="meeting-note-card" role="status">
                      <p>Admission unconfirmed. Check the private Session before retrying or discarding this request.</p>
                      <Show when={!props.meeting.pending()}>
                        <button type="button" class="button button--secondary button--small" onClick={() => props.meeting.discardWork()}>
                          Discard local request
                        </button>
                      </Show>
                    </div>
                  </Show>
                  <Show when={askStatus()}><p class="meeting-empty" role="status">{askStatus()}</p></Show>
                  <Show when={!segments().length && !askStatus()}>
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
          {headBar(true)}
          {renameEditor()}
          <div class="meeting-meta-row">
            <span>{sourceLabel()}</span>
            <time>{formatElapsedClock(latestStartMs())}</time>
            <Show when={recapSaved()}>
              <span class="meeting-saved"><Icon name="check" size={14} /> Saved</span>
            </Show>
            <Show when={copyNotice()}><span role="status">{copyNotice()}</span></Show>
          </div>
          <Show
            when={segments().length > 0 || (activeNotes()?.findings.length ?? 0) > 0 || (activeNotes()?.proposals.length ?? 0) > 0 || Boolean(textOf(activeNotes()?.summary))}
            fallback={
              <MeetingEmptyState
                elapsedMs={latestStartMs()}
                notes={activeNotes()}
                onNewMeeting={() => setScreen("home")}
                onAudioSources={() => {
                  setScreen("sources")
                  setSourceMenuOpen(true)
                }}
              />
            }
          >
            <div class="meeting-live-grid meeting-recap-grid">
              <section class="meeting-summary-pane">
                <h2>Summary</h2>
                <p>{textOf(activeNotes()?.summary) ?? "No summary reported."}</p>
                <Show when={recapDecisions().length > 0}>
                  <section>
                    <h2>Decisions</h2>
                    <For each={recapDecisions()}>{item => {
                      const firstRef = () => item.segmentIds[0] ? textOf(item.segmentIds[0]) : undefined
                      const refRow = () => segments().find(seg => textOf(seg.id) === firstRef())
                      return (
                        <div class="meeting-fact">
                          <Icon name="check" size={16} />
                          <span>{textOf(item.text)}</span>
                          <Show when={firstRef()}>
                            {refID => <button type="button" class="meeting-stamp" onClick={() => jumpToSegment(refID())}>{refRow()?.startMs !== undefined ? formatSegmentStamp(refRow()!.startMs) : refID()}</button>}
                          </Show>
                        </div>
                      )
                    }}</For>
                  </section>
                </Show>
                <Show when={(activeNotes()?.proposals.length ?? 0) > 0}>
                  <section>
                    <h2>Next steps</h2>
                    <For each={activeNotes()?.proposals}>{item => {
                      const firstRef = () => item.segmentIds[0] ? textOf(item.segmentIds[0]) : undefined
                      const refRow = () => segments().find(seg => textOf(seg.id) === firstRef())
                      return (
                        <div class="meeting-fact">
                          <Icon name="arrow-right" size={16} />
                          <span>{textOf(item.text)}</span>
                          <Show when={firstRef()}>
                            {refID => <button type="button" class="meeting-stamp" onClick={() => jumpToSegment(refID())}>{refRow()?.startMs !== undefined ? formatSegmentStamp(refRow()!.startMs) : refID()}</button>}
                          </Show>
                        </div>
                      )
                    }}</For>
                  </section>
                </Show>
                <Show when={recapQuestions().length > 0}>
                  <section>
                    <h2>Open questions</h2>
                    <For each={recapQuestions()}>{item => {
                      const firstRef = () => item.segmentIds[0] ? textOf(item.segmentIds[0]) : undefined
                      const refRow = () => segments().find(seg => textOf(seg.id) === firstRef())
                      return (
                        <div class="meeting-fact">
                          <Icon name="help" size={16} />
                          <span>{textOf(item.text)}</span>
                          <Show when={firstRef()}>
                            {refID => <button type="button" class="meeting-stamp" onClick={() => jumpToSegment(refID())}>{refRow()?.startMs !== undefined ? formatSegmentStamp(refRow()!.startMs) : refID()}</button>}
                          </Show>
                        </div>
                      )
                    }}</For>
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
                    <button type="button" role="tab" aria-selected={recapTab() === "transcript"} class={`meeting-seg__btn${recapTab() === "transcript" ? " meeting-seg__btn--active" : ""}`} onClick={() => setRecapTab("transcript")}>Transcript</button>
                    <button type="button" role="tab" aria-selected={recapTab() === "bookmarks"} class={`meeting-seg__btn${recapTab() === "bookmarks" ? " meeting-seg__btn--active" : ""}`} onClick={() => setRecapTab("bookmarks")}>Bookmarks</button>
                  </div>
                  <button type="button" class="button button--ghost button--icon" aria-label="Search transcript" onClick={() => setTranscriptSearchOpen(open => !open)}>
                    <Icon name="search" size={15} />
                  </button>
                </div>
                <Show when={transcriptSearchOpen()}>
                  <input
                    class="input meeting-search-input"
                    type="search"
                    aria-label="Filter recap transcript"
                    placeholder="Search transcript…"
                    value={transcriptQuery()}
                    onInput={event => setTranscriptQuery(event.currentTarget.value)}
                  />
                </Show>
                {transcriptEntries()}
                {askComposer()}
              </section>
            </div>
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
            onOpenTranscript={() => setScreen(live() ? "live" : "recap")}
          />
        </div>
      </Show>

      <Show when={screen() === "empty"}>
        <div class="meeting-page">
          <MeetingEmptyState
            elapsedMs={latestStartMs()}
            notes={activeNotes()}
            onNewMeeting={() => setScreen("home")}
            onAudioSources={() => {
              setScreen("sources")
              setSourceMenuOpen(true)
            }}
          />
        </div>
      </Show>
    </section>
  )
}
