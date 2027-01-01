import { Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js"
import {
  isMeetingJumpScreen,
  meetingReadiness,
  readMeetingReadiness,
  readMeetingScreen,
  readVoiceReadiness,
  setMeetingReadiness,
  type MeetingReadiness,
  type MeetingScreen,
  type MeetingWorkspace,
  createMeetingScreenLoad,
} from "../meeting"
import { setVoiceReadiness } from "../voice-preference"
import { onScreenEvent } from "./intelligent/screen-events"
import { MeetingSurface, type MeetingSurfaceProps } from "./meeting-surfaces"
import "./meeting.css"

const MEETING_SCREEN_LABELS: Record<MeetingScreen, string> = {
  home: "Meeting home",
  live: "Live transcript",
  paused: "Pause & resume",
  ask: "Ask about meeting",
  recap: "Recap & actions",
  sources: "Meeting sources",
  disconnected: "Disconnected audio",
  settings: "Meetings",
  translation: "Meeting translation",
  empty: "Meeting without speech",
}

export function meetingScreenLabel(screen: MeetingScreen): string {
  return MEETING_SCREEN_LABELS[screen]
}

export type MeetingScreenHostProps = {
  readonly draft?: MeetingSurfaceProps["draft"]
  readonly meeting: MeetingWorkspace
  readonly connected: boolean
  readonly generation: number
  readonly deviceID?: string
  readonly deviceName?: string
  readonly projectName?: string
  readonly workspaceID?: string
  readonly readiness?: MeetingReadiness
  readonly initialScreen?: MeetingScreen
  readonly openScreen?: MeetingScreen
  readonly variant?: "inline" | "standalone"
  readonly sessionID?: string
  readonly onOpenSession?: (sessionID: string) => void
  readonly onOpenWork?: (sessionID: string) => void
  readonly onScreenChange?: (screen: MeetingScreen | undefined) => void
  readonly onClose?: () => void
  readonly onBack?: () => void
  readonly listenScreenEvents?: boolean
}

export function MeetingScreenHost(props: MeetingScreenHostProps) {
  const controlled = () => props.openScreen !== undefined
  const [localScreen, setLocalScreen] = createSignal(props.initialScreen)
  const screen = () => (controlled() ? props.openScreen : localScreen())
  const variant = () => props.variant ?? "standalone"
  let returnFocus: HTMLElement | undefined = typeof document !== "undefined" ? document.body : undefined
  let hostEl: HTMLElement | undefined

  const updateScreen = (next: MeetingScreen | undefined) => {
    if (!controlled()) setLocalScreen(next)
    props.onScreenChange?.(next)
  }

  createEffect(on(() => props.initialScreen, next => {
    if (!controlled()) setLocalScreen(next)
  }, { defer: true }))

  createEffect(on(() => props.deviceID, () => {
    if (!controlled()) setLocalScreen(undefined)
  }, { defer: true }))

  const activeRoom = () => {
    const current = props.meeting.room()
    if (!current) return undefined
    if (props.deviceID && current.scope.deviceID !== props.deviceID) return undefined
    if (props.workspaceID && current.workspaceID !== props.workspaceID) return undefined
    return current
  }

  const close = () => {
    updateScreen(undefined)
    if (returnFocus?.isConnected && returnFocus !== document.body) {
      returnFocus.focus({ preventScroll: true })
    }
    props.onClose?.()
  }

  onMount(() => {
    if (props.listenScreenEvents !== false) {
      const stop = onScreenEvent(detail => {
        if (!isMeetingJumpScreen(detail)) {
          if (screen() !== undefined) updateScreen(undefined)
          return
        }
        const target = readMeetingScreen(detail)
        if (!target) return
        const focused = document.activeElement
        if (focused instanceof HTMLElement && focused !== document.body && !hostEl?.contains(focused)) {
          returnFocus = focused
        }
        updateScreen(target)
      })
      onCleanup(stop)
    }

    if (typeof window === "undefined") return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || screen() === undefined) return
      if (document.querySelector("dialog[open]")) return
      const target = event.target
      if (target instanceof HTMLElement && target.closest("input, textarea, select, [role='dialog'], [role='menu']")) return
      event.preventDefault()
      if (props.onBack) props.onBack()
      else close()
    }
    window.addEventListener("keydown", onKeyDown)
    onCleanup(() => window.removeEventListener("keydown", onKeyDown))
  })

  const [recentQuery, setRecentQuery] = createSignal("")
  createEffect(on(createMemo(() => JSON.stringify([props.deviceID, props.workspaceID])), () => setRecentQuery(""), { defer: true }))
  createMeetingScreenLoad([screen, () => props.connected, () => props.generation, () => props.deviceID, () => props.workspaceID, props.meeting.pending], () => {
    const current = screen()
    if (!current || !props.connected || props.meeting.pending()) return
    const room = activeRoom()
    if (room) {
      void props.meeting.refresh(true)
    }
    if (!props.deviceID || !props.workspaceID) return
    let cancelled = false
    if (!room) {
      void props.meeting.capabilities({ deviceID: props.deviceID, generation: props.generation }, props.workspaceID).then(result => {
        if (cancelled) return
        setMeetingReadiness(readMeetingReadiness(result))
        setVoiceReadiness(readVoiceReadiness(result))
      }, () => undefined)
    }
    if (current === "home" || current === "sources") {
      void props.meeting.listRecent({ deviceID: props.deviceID, generation: props.generation }, props.workspaceID, recentQuery())
    }
    onCleanup(() => { cancelled = true })
  })

  const ownsHistory = () => !!props.deviceID && !!props.workspaceID && props.meeting.historyMatches(
    { deviceID: props.deviceID, generation: props.generation }, props.workspaceID,
  )

  const handleOpenRecent = async (id: string, imported = false) => {
    if (!props.connected || !props.deviceID || !props.workspaceID || !ownsHistory()) return false
    const item = imported ? id : props.meeting.recent().find(entry => entry.id === id)
    if (!item) return false
    const startedScreen = screen()
    const ok = await props.meeting.openRecent({ deviceID: props.deviceID, generation: props.generation }, props.workspaceID, item)
    if (!ok || !ownsHistory() || screen() !== startedScreen || !startedScreen) return false
    updateScreen("recap")
    return true
  }

  const handleSearchRecent = (query: string) => {
    if (!props.connected || !props.deviceID || !props.workspaceID) return
    setRecentQuery(query)
    void props.meeting.listRecent({ deviceID: props.deviceID, generation: props.generation }, props.workspaceID, query)
  }

  const reopened = () => {
    const entry = props.meeting.reopened()
    if (!entry) return undefined
    if (entry.workspaceID !== props.workspaceID || entry.scope.deviceID !== props.deviceID) return undefined
    return entry
  }

  const historyEntry = () => {
    if (screen() === "recap" || screen() === "empty") return reopened()
    if (screen() === "translation" && !activeRoom()) return reopened()
    return undefined
  }
  const activeTargetID = () => historyEntry()?.item.id ?? activeRoom()?.meetingID

  const handleRename = async (title: string): Promise<string | undefined> => {
    const targetID = activeTargetID()
    if (!targetID || !props.connected || !props.deviceID || !props.workspaceID) {
      return "Connect to a meeting runtime before renaming."
    }
    const updated = await props.meeting.rename({ deviceID: props.deviceID, generation: props.generation }, props.workspaceID, targetID, title)
    return updated ? undefined : (props.meeting.error() || "Could not rename meeting.")
  }

  const recentSummaries = () => props.meeting.recent().map(item => ({
    id: item.id,
    title: item.title,
    when: item.updatedAt,
    source: item.source, coverage: item.coverage, unresolved: item.unresolved,
    elapsedMs: item.elapsedMs,
  }))

  const handleExplicitStart: NonNullable<MeetingSurfaceProps["onStart"]> = (source, mic, join, reviewed) => {
    if (!props.connected || !props.deviceID || !props.workspaceID) return
    const startedScreen = screen()
    void props.meeting.start(
      { deviceID: props.deviceID, generation: props.generation },
      props.workspaceID,
      {},
      "",
      join,
      sessionID => { if (join) props.onOpenSession?.(sessionID) },
      { source, includeMic: mic },
      reviewed,
    ).then(ok => {
      if (ok && join && activeRoom() && screen() === startedScreen) updateScreen("live")
    })
  }

  return (
    <Show when={screen()}>
        <section
          ref={hostEl}
          class={`meeting-page-host meeting-page-host--${variant()}`}
          data-meeting-screen={screen()}
          role="region"
          aria-label={meetingScreenLabel(screen() ?? "home")}
        >
          <MeetingSurface
            draft={props.draft}
            meeting={props.meeting}
            connected={props.connected}
            generation={props.generation}
            deviceID={props.deviceID}
            deviceName={props.deviceName}
            projectName={props.projectName}
            workspaceID={props.workspaceID}
            readiness={props.readiness ?? meetingReadiness()}
            snapshot={historyEntry() ? undefined : activeRoom()?.snapshot}
            notes={historyEntry()?.notes ?? activeRoom()?.notes}
            titleOverride={historyEntry()?.item.title}
            elapsedMs={historyEntry()?.item.elapsedMs}
            historyStatus={historyEntry()?.item.status}
            historySource={historyEntry()?.item.source}
            recent={ownsHistory() ? recentSummaries() : []}
            recentLoading={props.connected && (!ownsHistory() || props.meeting.recentLoading())}
            recentError={ownsHistory() && props.meeting.recentError() || undefined}
            initialScreen={screen()}
            listenScreenEvents={false}
            onStart={props.connected && props.deviceID && props.workspaceID ? handleExplicitStart : undefined}
            sessionID={props.sessionID}
            onOpenSession={props.onOpenSession}
            onOpenWork={props.onOpenWork}
            onOpenRecent={handleOpenRecent}
            onOpenImport={id => handleOpenRecent(id, true)}
            onSearchRecent={handleSearchRecent}
            onRename={activeTargetID() ? handleRename : undefined}
            onScreenChange={updateScreen}
            onBack={props.onBack ?? close}
          />
        </section>
    </Show>
  )
}
