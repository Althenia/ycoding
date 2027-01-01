import { batch, createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"
import { browserStorage, readStored, writeStored } from "../../../../lib/storage"
import { appUpdate } from "../../../../pwa/update"
import {
  buildMeetingExport, canJoinMeeting, canRetryCapture, canSpeak, captureNotice, captureStateOf, chooseMeetingPreferences,
  DEFAULT_MEETING_PREFERENCES, describeSegmentSource, filterMeetingSegments, formatElapsedClock, formatMeetingWhen,
  formatSegmentStamp, inCall, isAgentCapture, isCaptureMeeting, isDisconnectedSnapshot, isPausedSnapshot,
  meetingGate, meetingPhaseKind, meetingPreferences, meetingReadiness, participation, phaseOf, snapshotCaptureSource,
  liveTranslate, privateCopilot, snapshotIncludeMic, textOf, translationIssue, validJoin, validMeet, type Join, type MeetingPreferences, type MeetingRecentItem,
  type MeetingSource, type MeetingWorkspace,
} from "../../../meeting"
import { createJoinTarget, MeetTarget } from "../../meeting-target"
import { meetingBookmarkStorageKey, meetingEvidence, resolveEvidenceRefs, transcriptRows } from "../../meeting-transcript"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import type { PhoneID, PhoneProps, PhoneTarget } from "../contract"
import { Confirm, DraftField, Pick, saveFile, Search, SoundCard, SwitchRow, useDetail } from "./shared"

type Room = NonNullable<ReturnType<MeetingWorkspace["room"]>>
type MeetingAction = Parameters<MeetingWorkspace["act"]>[0]
const sources = [{ id: "meet-tab", label: "Meeting tab" }, { id: "system-audio", label: "System audio" }] as const
const sourceName = (id?: MeetingSource) => sources.find(row => row.id === id)?.label ?? "Source not reported"
const roomTarget = (room: Room): PhoneTarget => ({ itemID: room.meetingID, sessionID: room.sessionID, projectID: room.workspaceID })
const retained = "retained"
const starting = "start-capture"
const joining = "join-preview"
const switching = "change-capture"

function useMeeting(props: PhoneProps) {
  const detail = useDetail(props)
  const meeting = props.meeting
  const scope = () => detail.online() ? detail.remote.scope() : undefined
  const here = createMemo(() => {
    const room = meeting.room()
    if (room && room.scope.deviceID === detail.state().activeDeviceID && room.workspaceID === props.workspaceID) return room
    return undefined
  })
  const room = createMemo(() => {
    const owner = here()
    if (!owner || props.target.revision === retained || !props.target.itemID || props.target.itemID !== owner.meetingID || props.target.sessionID !== owner.sessionID || props.target.projectID !== owner.workspaceID) return undefined
    return owner
  })
  const previous = createMemo(() => {
    const prior = meeting.reopened()
    if (props.target.revision !== retained || !prior || prior.item.id !== props.target.itemID || prior.item.sessionID !== props.target.sessionID || prior.workspaceID !== props.target.projectID || prior.workspaceID !== props.workspaceID || prior.scope.deviceID !== detail.state().activeDeviceID || prior.scope.generation !== detail.state().generation) return undefined
    return prior
  })
  const live = () => {
    const owner = room()
    return owner && meetingPhaseKind(owner.snapshot) !== "recap" && phaseOf(owner.snapshot) !== "idle" ? owner : undefined
  }
  const verified = () => !!room() && !!scope() && meeting.verified() && !meeting.pending()
  const notes = () => previous()?.notes ?? room()?.notes
  const title = () => previous()?.item.title ?? textOf(room()?.snapshot.title) ?? "Meeting"
  const target = () => room() ? roomTarget(room()!) : { itemID: props.target.itemID, projectID: props.target.projectID, sessionID: props.target.sessionID, revision: retained }
  const open = (id: PhoneID, extra?: PhoneTarget) => props.go(id, { ...target(), ...extra })
  const act = async (action: MeetingAction) => {
    const owner = live()
    if (!owner || !scope() || meeting.pending() || !meeting.verified() && action.operation !== "meeting.leave") return false
    const owns = detail.ticket()
    const result = await meeting.act(action)
    return owns() && result && room()?.meetingID === owner.meetingID
  }
  const issue = () => !scope() ? "Reconnect to the machine to continue." : !props.workspaceID ? "Choose a workspace to use meetings." : meetingGate(meetingReadiness())
  return { ...detail, meeting, scope, here, room, live, verified, previous, notes, title, target, open, act, issue }
}

type Meeting = ReturnType<typeof useMeeting>
type PageProps = { phone: PhoneProps; desk: Meeting }

function RoomChoice(props: PageProps) {
  const desk = props.desk
  return <>
    <PhoneNotice>{props.phone.target.itemID ? "This meeting is no longer selected. Choose it again to check the latest recording." : "Choose a meeting before using this control."}</PhoneNotice>
    <Show when={desk.here()}>{owner => <PhoneRow title={textOf(owner().snapshot.title) ?? "Current meeting"} icon="audio-lines" tone="tool" value={phaseOf(owner().snapshot)} onClick={() => props.phone.go(meetingPhaseKind(owner().snapshot) === "recap" ? "recap" : "live", roomTarget(owner()))} />}</Show>
    <PhoneRow title="Meetings" icon="microphone" onClick={() => props.phone.tab("meet")}/>
    <PhoneRow title="Meeting history" icon="history" onClick={() => props.phone.go("recaps")}/>
  </>
}

function MeetingHistory(props: PageProps & { compact?: boolean }) {
  const desk = props.desk
  const [search, setSearch] = createSignal("")
  const [reading, setReading] = createSignal(false)
  const [opening, setOpening] = createSignal<string>()
  const [limit, setLimit] = createSignal(50)
  const key = createMemo(() => {
    const scope = desk.scope()
    return scope && props.phone.workspaceID ? JSON.stringify([scope, props.phone.workspaceID]) : undefined
  })
  const items = createMemo(() => {
    const scope = desk.scope()
    const workspace = props.phone.workspaceID
    if (!scope || !workspace || !desk.meeting.historyMatches(scope, workspace)) return []
    return props.compact ? desk.meeting.recent().slice(0, 3) : desk.meeting.recent()
  })
  let request = 0
  const read = async () => {
    const scope = desk.scope()
    const workspace = props.phone.workspaceID
    if (!scope || !workspace) return
    const current = ++request
    setReading(true)
    await desk.meeting.listRecent(scope, workspace, search(), limit())
    if (request === current) setReading(false)
  }
  createEffect(on(key, current => { if (current) void read() }))
  onCleanup(() => { request++ })
  const open = async (item: MeetingRecentItem) => {
    const scope = desk.scope()
    const workspace = props.phone.workspaceID
    if (!scope || !workspace || opening() || reading() || !items().includes(item)) return
    const owns = desk.ticket()
    setOpening(item.id)
    const ok = await desk.meeting.openRecent(scope, workspace, item)
    if (!owns()) return
    setOpening(undefined)
    if (ok) props.phone.go("recap", { itemID: item.id, projectID: workspace, sessionID: item.sessionID, revision: retained })
  }
  return <>
    <Show when={!props.compact} fallback={<PhoneSection title="Recent meetings" action="View all" onClick={() => props.phone.go("recaps")}/>}>
      <form onSubmit={event => { event.preventDefault(); if (!reading()) void read() }}>
        <Search label="Search meetings" value={search()} onChange={setSearch}/>
        <PhoneButton type="submit" busy={reading()} disabled={!key() || !!opening()}>Search</PhoneButton>
      </form>
    </Show>
    <Show when={key()} fallback={<PhoneRow title="Choose a workspace" icon="folder" popup onClick={() => props.phone.showSheet("spaces")}/>}>
      <div aria-busy={reading()}>
        <For each={items()} fallback={<PhoneNotice>{reading() ? "Loading meetings…" : desk.meeting.recentError() || (search() ? "No matching meetings." : "No saved meetings in this workspace.")}</PhoneNotice>}>
          {item => <PhoneRow title={item.title} value={opening() === item.id ? "Opening…" : item.elapsedMs !== undefined ? formatElapsedClock(item.elapsedMs) : item.status} icon="audio-lines" tone="info" detail={props.compact ? undefined : formatMeetingWhen(item.updatedAt)} disabled={reading() || !!opening()} onClick={() => void open(item)}/>}
        </For>
      </div>
      <Show when={desk.meeting.recentError()}>
        <Show when={items().length}><PhoneNotice error>{desk.meeting.recentError()}</PhoneNotice></Show>
        <PhoneButton tone="secondary" busy={reading()} onClick={() => void read()}>Retry history</PhoneButton>
      </Show>
      <Show when={!props.compact && items().length >= limit() && limit() < 100}>
        <PhoneButton tone="secondary" onClick={() => { setLimit(100); void read() }}>Show more meetings</PhoneButton>
      </Show>
      <Show when={!props.compact && items().length === 100}><PhoneNotice>Showing the latest 100. Search to narrow the list.</PhoneNotice></Show>
    </Show>
  </>
}

function MeetingHome(props: PageProps) {
  const phone = props.phone
  const desk = props.desk
  const active = () => { const room = desk.here(); return room && meetingPhaseKind(room.snapshot) !== "recap" ? room : undefined }
  return <>
    <SoundCard title={textOf(active()?.snapshot.title) ?? "New recording"} status={active() ? phaseOf(active()!.snapshot) : `${sourceName(phone.meetingDraft.source[0]())} · Mic ${phone.meetingDraft.mic[0]() ? "on" : "off"}`} gap={active() ? "Open the room to check the source" : "Not recording"}>
      <Show when={active()} fallback={<PhoneButton popup onClick={() => phone.showSheet("source")}>Choose audio source</PhoneButton>}>
        {owner => <PhoneButton onClick={() => phone.go("live", roomTarget(owner()))}>Return to meeting</PhoneButton>}
      </Show>
    </SoundCard>
    <MeetingHistory {...props} compact/>
    <Show when={desk.issue()}>{issue => <PhoneNotice>{issue()}</PhoneNotice>}</Show>
    <PhoneRow title="Join with link" icon="globe" value="Paste" onClick={() => phone.go("link")}/>
    <PhoneRow title="Audio settings" icon="audio-lines" tone="tool" onClick={() => phone.go("setvoice")}/>
    <PhoneRow title="Meeting controls" icon="settings" onClick={() => phone.go("meetmenu")}/>
  </>
}

function Sources(props: PageProps) {
  const phone = props.phone
  const draft = phone.meetingDraft
  const desk = props.desk
  const choose = (next: MeetingSource) => {
    const owner = desk.here()
    const current = owner && meetingPhaseKind(owner.snapshot) !== "recap" ? owner : undefined
    if (phone.target.itemID && !desk.room()) return phone.notify("The meeting changed. Choose the current room first.", true)
    batch(() => {
      draft.source[1](next)
      draft.link[1]("")
      phone.go("live", current ? { ...roomTarget(current), revision: switching } : { revision: starting, projectID: phone.workspaceID })
    })
  }
  return <>
    <For each={sources}>{item => <Show when={phone.sheet === "source"} fallback={<PhoneRow title={item.label} icon={item.id === "meet-tab" ? "globe" : "monitor"} value={draft.source[0]() === item.id ? "Selected" : "Choose"} onClick={() => choose(item.id)}/>}>
      <button type="button" class="pd-source" aria-label={item.label} aria-pressed={draft.source[0]() === item.id} onClick={() => choose(item.id)}>
        {item.label}<span>{draft.source[0]() === item.id ? "Selected" : "Choose"}</span>
      </button>
    </Show>}</For>
    <SwitchRow title="Microphone" value={draft.mic[0]()} onChange={next => draft.mic[1](next)}/>
    <Show when={phone.sheet === "source"} fallback={<PhoneRow title="Paste meeting link" value="Open" icon="globe" onClick={() => phone.go("link")}/>}>
      <button type="button" class="pd-source" aria-label="Paste meeting link" onClick={() => phone.go("link")}>Paste meeting link<span>Open</span></button>
    </Show>
  </>
}

function JoinMeeting(props: PageProps) {
  const phone = props.phone
  const draft = phone.meetingDraft
  const valid = () => validMeet(draft.link[0]().trim())
  return <>
    <label class="phone__field">Meeting link<input aria-label="Meeting link" type="text" inputmode="url" autocomplete="off" autocapitalize="off" spellcheck={false} maxlength={200} value={draft.link[0]()} onInput={event => draft.link[1](event.currentTarget.value)} placeholder="Google Meet link or code"/></label>
    <SwitchRow title="Microphone" value={draft.mic[0]()} onChange={value => draft.mic[1](value)}/>
    <PhoneRow title="Join preview" icon="audio-lines" disabled={!valid()} onClick={() => {
      if (!valid()) return
      const owner = props.desk.here()
      const target = owner && canJoinMeeting(owner.snapshot) ? roomTarget(owner) : { projectID: phone.workspaceID }
      phone.go("live", { ...target, revision: joining })
    }}/>
    <Show when={draft.link[0]() && !valid()}><PhoneNotice error>Enter a Google Meet link or a code in the form abc-defg-hij.</PhoneNotice></Show>
  </>
}

function StartMeeting(props: PageProps) {
  const phone = props.phone
  const desk = props.desk
  const draft = phone.meetingDraft
  const selected = phone.target.revision
  const [mode, setMode] = createSignal("when-addressed")
  const participant = createJoinTarget(
    () => ({ meet: draft.link[0]().trim(), mode: mode(), speaking_enabled: false, source: draft.source[0](), include_mic: draft.mic[0]() }),
    meetingReadiness, () => desk.room()?.snapshot,
    () => [desk.scope(), desk.state().owner?.id, desk.state().activeSessionID, phone.workspaceID, phone.target, desk.here()?.meetingID, meetingPreferences().language],
  )
  const join = (): Join | undefined => selected === joining ? participant.input() : undefined
  const translate = () => liveTranslate(textOf(desk.room()?.snapshot.liveModel) ?? meetingReadiness()?.model)
  const other = () => {
    const current = desk.here()
    return current && meetingPhaseKind(current.snapshot) !== "recap" && current !== desk.room() ? current : undefined
  }
  const reason = () => {
    if (other()) return "A meeting is already open. Return to it before starting another."
    if (phone.target.projectID !== phone.workspaceID) return "The workspace changed. Select a source again."
    const owner = desk.room()
    if ((selected === switching || phone.target.itemID) && (!owner || !desk.verified())) return "Check the current room before changing its source."
    if (selected === switching && owner && (isAgentCapture(owner.snapshot) || !canJoinMeeting(owner.snapshot) && !captureStateOf(owner.snapshot))) return "This participant does not support host capture. Change the source on the connected computer."
    if (selected === joining && (!validMeet(participant.input().meet) || owner && !canJoinMeeting(owner.snapshot))) return "Check the meeting link and room before continuing."
    if (selected === joining && translate() && !privateCopilot(participant.input())) return translationIssue
    return desk.issue()
  }
  const confirm = async () => {
    const scope = desk.scope()
    const workspace = phone.workspaceID
    if (!scope || !workspace || reason() || desk.meeting.pending()) return
    const owns = desk.ticket()
    const payload = join()
    const reviewed = payload && participant.take()
    if (payload && (!reviewed || !validJoin(payload))) return
    const offer = { source: draft.source[0](), includeMic: draft.mic[0]() }
    const ok = desk.room() ? await desk.act(payload ? { operation: "meeting.join", input: payload } : { operation: "meeting.control", input: { action: "capture", capture_source: offer.source, include_mic: offer.includeMic } })
      : await desk.meeting.start(scope, workspace, {}, "", payload, () => undefined, offer, reviewed)
    if (!owns()) return
    const room = desk.here()
    if (ok && room) {
      draft.link[1]("")
      draft.mic[1](false)
      phone.go("live", roomTarget(room))
    }
  }
  return <div class="pd-stack">
    <PhoneRow title={sourceName(draft.source[0]())} icon="audio-lines" tone="tool" value={draft.mic[0]() ? "Mic on" : "Mic off"} popup onClick={() => phone.showSheet("source", desk.room() ? roomTarget(desk.room()!) : undefined)}/>
    <Show when={join()}><PhoneRow title="Google Meet" value={draft.link[0]().trim().slice(-12)} icon="globe" onClick={() => phone.go("link")}/>
      <Pick title="Participation" disabled={desk.meeting.pending()} value={mode()} options={participation.map(item => ({ id: item.value, label: item.label, disabled: translate() && item.value !== "private" }))} onChange={setMode}/>
      <MeetTarget value={participant.input()} profile={participant.profile()}/></Show>
    <p class="pd-prose">{join() ? "The connected computer requests admission. This phone won’t record." : "Start sharing on the connected computer."} Audio goes to the configured service and may incur charges.</p>
    <Show when={reason()}>{issue => <PhoneNotice>{issue()}</PhoneNotice>}</Show>
    <Show when={other()}>{owner => <PhoneButton onClick={() => phone.go("live", roomTarget(owner()))}>Open current room</PhoneButton>}</Show>
    <PhoneButton autofocus tone="secondary" onClick={phone.back}>Cancel</PhoneButton>
    <PhoneButton disabled={!!reason() || selected === joining && !validJoin(participant.input())} busy={desk.meeting.pending()} onClick={() => void confirm()}>{selected === switching ? "Switch audio source" : selected === joining ? "Join meeting" : "Start recording"}</PhoneButton>
  </div>
}

function MeetingLive(props: PageProps) {
  const desk = props.desk
  const owner = () => desk.room()!
  const snap = () => owner().snapshot
  const captured = () => captureStateOf(snap())
  const paused = () => isPausedSnapshot(snap())
  const retry = () => canRetryCapture(captured()) || isDisconnectedSnapshot(snap())
  const status = () => {
    if (desk.meeting.pausing()) return "Pausing…"
    if (!desk.verified()) return "Checking meeting status…"
    if (phaseOf(snap()) === "denied") return "Admission denied. No recording started."
    if (paused()) return "Paused"
    if (retry()) return "Audio disconnected"
    if (captured() === "pending") return "Waiting for sharing"
    if (captured() === "silent") return "No audio detected"
    if (captured() === "flowing" && phaseOf(snap()) === "listening" && owner().clock?.since !== undefined) return `${formatElapsedClock(owner().clock?.elapsed)} · Recording`
    return phaseOf(snap())
  }
  const rows = createMemo(() => [...transcriptRows(desk.notes()?.segments ?? [], snap()).entries()].slice(-3))
  const control = () => retry() ? "retry" : paused() ? "resume" : "pause"
  const canControl = () => desk.verified() && (retry() || paused() || !captured() && inCall(phaseOf(snap())) || captured() === "flowing" || captured() === "silent") && !!desk.live()
  return <>
    <SoundCard title={desk.title()} status={status()} gap={owner().clock ? `Confirmed time · ${formatElapsedClock(owner().clock?.elapsed)}` : "No level reported"}>
      <PhoneButton tone="secondary" disabled={!canControl()} onClick={() => void desk.act({ operation: "meeting.control", input: { action: control() } })}>{retry() ? "Retry" : paused() ? "Resume" : "Pause"}</PhoneButton>
      <PhoneButton tone="danger" disabled={!desk.live() || desk.meeting.pending()} onClick={() => desk.open("end")}>Finish</PhoneButton>
    </SoundCard>
    <Show when={captureNotice(captured())}>{notice => <PhoneNotice>{notice()}</PhoneNotice>}</Show>
    <PhoneSection title="Live transcript" action="Open" onClick={() => desk.open("transcript")}/>
    <For each={rows()} fallback={<PhoneNotice>No speech recorded yet.</PhoneNotice>}>{entry => <article class="pd-fact">
      <strong><time>{entry[1].startMs === undefined ? "" : formatSegmentStamp(entry[1].startMs)}</time>{entry[1].partial ? "Live" : describeSegmentSource(entry[1].source)}</strong>{entry[1].text}
    </article>}</For>
    <PhoneButton onClick={() => desk.open("ask")}>Ask about this meeting</PhoneButton>
    <PhoneRow title="Notes" icon="file-text" tone="note" onClick={() => desk.open("notes")}/>
    <PhoneRow title="Activity" icon="run" tone="info" onClick={() => desk.open("activity")}/>
    <PhoneRow title="Private Session" icon="chat" onClick={() => props.phone.openSession(owner().sessionID)}/>
    <Show when={!isAgentCapture(snap()) && !!desk.live()}>
      <PhoneRow title="Audio source" value={sourceName(snapshotCaptureSource(snap()) ?? owner().selection?.source)} icon="audio-lines" popup onClick={() => props.phone.showSheet("source", desk.target())}/>
      <PhoneRow title="Speech" icon="microphone" onClick={() => desk.open("speech")}/>
    </Show>
    <Show when={!desk.live()}><PhoneButton onClick={() => desk.open("recap")}>Meeting recap</PhoneButton></Show>
  </>
}

function MeetingTranscript(props: PageProps) {
  const desk = props.desk
  const [query, setQuery] = createSignal("")
  const [marked, setMarked] = createSignal(false)
  const [count, setCount] = createSignal(75)
  const [following, setFollowing] = createSignal(meetingPreferences().followLive && !!desk.live() && !props.phone.target.messageID)
  const storage = browserStorage()
  const key = () => meetingBookmarkStorageKey(desk.room()?.snapshot, desk.notes(), desk.room(), desk.previous())
  const [bookmarks, setBookmarks] = createSignal(new Set(readStored(storage, key() ?? "", raw => {
    const rows: unknown = JSON.parse(raw)
    return Array.isArray(rows) ? rows.filter((row): row is string => typeof row === "string") : []
  }) ?? []))
  const bookmark = (id: string) => {
    const current = key()
    if (!current) return
    const next = new Set(bookmarks())
    if (next.has(id)) next.delete(id)
    else next.add(id)
    setBookmarks(next)
    if (!writeStored(storage, current, JSON.stringify([...next]))) props.phone.notify("Bookmark kept only until you leave this page.", true)
  }
  const segments = createMemo(() => filterMeetingSegments(desk.notes()?.segments ?? [], query(), bookmarks(), marked()))
  const rows = createMemo(() => transcriptRows(segments(), query() || marked() ? undefined : desk.room()?.snapshot))
  const visible = createMemo(() => {
    const ids = [...rows().keys()]
    const source = props.phone.target.messageID
    if (source && !query() && !marked() && !following()) {
      const index = ids.indexOf(source)
      if (index >= 0) return ids.slice(Math.max(0, index - Math.floor(count() / 2)), index + Math.ceil(count() / 2))
    }
    return following() ? ids.slice(-count()) : ids.slice(0, count())
  })
  const originals = createMemo(() => new Map(segments().map(segment => [textOf(segment.id), segment])))
  let list: HTMLDivElement | undefined
  const locate = (id?: string, end = false) => {
    if (!id) return
    queueMicrotask(() => {
      if (!list?.isConnected) return
      const selected = list.querySelector<HTMLElement>(`[data-segment="${CSS.escape(id)}"]`)
      selected?.scrollIntoView({ block: end ? "end" : "nearest", behavior: "instant" })
    })
  }
  createEffect(on(visible, ids => {
    if (following() && !query() && !marked()) locate(ids.at(-1), true)
  }))
  createEffect(on(() => props.phone.target.messageID, id => locate(id)))
  const pause = () => setFollowing(false)
  const follow = (next: boolean) => { setFollowing(next); if (next) locate(visible().at(-1), true) }
  return <>
    <Search label="Search transcript" value={query()} onChange={value => { pause(); setQuery(value) }}/>
    <SwitchRow title="Bookmarks only" value={marked()} onChange={value => { pause(); setMarked(value) }}/>
    <Show when={desk.live()}><SwitchRow title="Follow live" value={following()} onChange={follow}/></Show>
    <Show when={props.phone.target.messageID && !rows().has(props.phone.target.messageID)}><PhoneNotice>This segment isn’t in the current transcript.</PhoneNotice></Show>
    <div ref={list} onWheel={pause} onTouchMove={pause} onKeyDown={event => { if (["Home", "ArrowUp", "PageUp"].includes(event.key)) pause() }}>
      <For each={visible()} fallback={<PhoneNotice>{query() ? "No matching lines." : marked() ? "No bookmarked lines." : "No recorded speech yet."}</PhoneNotice>}>{id => {
        const row = () => rows().get(id)
        const source = () => originals().get(id)
        const translated = () => textOf(source()?.translatedText)
        const original = () => textOf(source()?.originalText)
        return <article class="pd-fact" data-segment={id} data-selected={id === props.phone.target.messageID || undefined}>
          <strong><time>{row()?.startMs !== undefined ? formatSegmentStamp(row()?.startMs) : ""}</time>{row()?.partial ? "Live" : describeSegmentSource(row()?.source)}</strong>
          {row()?.text}
          <Show when={original() && original() !== row()?.text}><p class="pd-prose">Original · {original()}</p></Show>
          <Show when={translated() && translated() !== row()?.text}><p class="pd-prose">{textOf(source()?.targetLanguage) ?? "Translation"} · {translated()}</p></Show>
          <Show when={source()}><div class="pd-actions"><PhoneButton tone="secondary" onClick={() => bookmark(id)}>{bookmarks().has(id) ? "Remove bookmark" : "Bookmark"}</PhoneButton><PhoneButton tone="secondary" onClick={() => desk.open("notes", { messageID: id })}>Create note</PhoneButton></div></Show>
        </article>
      }}</For>
    </div>
    <Show when={rows().size > visible().length}><PhoneButton tone="secondary" onClick={() => setCount(n => Math.min(n + 75, 300))} disabled={count() >= 300}>{count() >= 300 ? "Use search to narrow the transcript" : "Show more lines"}</PhoneButton></Show>
    <Show when={desk.notes()}><PhoneRow title="Export transcript" icon="download" onClick={() => downloadMeeting(desk, "transcript")}/></Show>
    <ReturnToRoom {...props}/>
  </>
}

function ReturnToRoom(props: PageProps) {
  const recap = () => !props.desk.live()
  return <PhoneRow title={recap() ? "Return to recap" : "Back to room"} icon="arrow-left" onClick={() => props.desk.open(recap() ? "recap" : "live")}/>
}

function downloadMeeting(desk: Meeting, kind: "summary" | "transcript") {
  const notes = desk.notes()
  if (!notes || textOf(notes.meetingId) !== desk.target().itemID) return
  saveFile(new Blob([buildMeetingExport(desk.title(), notes, kind)], { type: "text/plain;charset=utf-8" }), `meeting-${kind}.txt`)
}

function MeetingEvidence(props: { desk: Meeting; ids: NonNullable<Room["notes"]>["findings"][number]["segmentIds"] }) {
  const refs = createMemo(() => resolveEvidenceRefs(props.ids, props.desk.notes()?.segments ?? []))
  return <For each={refs()}>{ref => <PhoneRow title={ref.label} label={ref.ariaLabel} value={ref.available ? "Transcript" : "Missing"} icon="bookmark" disabled={!ref.available} onClick={() => props.desk.open("transcript", { messageID: ref.id })}/>}</For>
}

function MeetingNotes(props: PageProps) {
  const desk = props.desk
  const [note, setNote] = createSignal("")
  const [annotations, setAnnotations] = createSignal<readonly { text: string; segment?: string }[]>([])
  const add = () => {
    const text = note().trim()
    const segment = props.phone.target.messageID
    if (!text || segment && !desk.notes()?.segments.some(row => textOf(row.id) === segment)) return
    setAnnotations(items => [...items, { text, segment }])
    setNote("")
  }
  onCleanup(appUpdate.holdWhile(() => !!note().trim() || annotations().length > 0))
  return <>
    <PhoneSection title="Summary"/>
    <p class="pd-prose">{textOf(desk.notes()?.summary) || "No summary reported."}</p>
    <PhoneSection title="Decisions & findings"/>
    <For each={desk.notes()?.findings} fallback={<PhoneNotice>No findings recorded.</PhoneNotice>}>{item => <article class="pd-fact" data-note>
      <strong>{textOf(item.status) || "Finding"}</strong>{textOf(item.text)}<MeetingEvidence desk={desk} ids={item.segmentIds}/>
    </article>}</For>
    <Show when={textOf(desk.notes()?.plan)}>{plan => <article class="pd-fact"><strong>Plan</strong>{plan()}</article>}</Show>
    <PhoneRow title="Suggested actions" icon="list" tone="note" onClick={() => desk.open("meetingactions")}/>
    <PhoneSection title="Personal notes"/>
    <p class="pd-detail">Private to this page. Save a copy before leaving.</p>
    <For each={annotations()}>{item => <article class="pd-fact" data-note>{item.text}<Show when={item.segment}>{id => <PhoneRow title="View source" icon="bookmark" onClick={() => desk.open("transcript", { messageID: id() })}/>}</Show></article>}</For>
    <div class="pd-stack">
      <DraftField label="Note" limit={4096} text={note()} update={setNote}/>
      <PhoneButton disabled={!note().trim() || annotations().length >= 100} onClick={add}>Add note</PhoneButton>
      <Show when={annotations().length}><PhoneButton tone="secondary" onClick={() => saveFile(new Blob([annotations().map(item => [item.segment, item.text].filter(Boolean).join(" · ")).join("\n\n")], { type: "text/plain;charset=utf-8" }), "personal-notes.txt")}>Save personal notes</PhoneButton></Show>
    </div>
    <ReturnToRoom {...props}/>
  </>
}

function MeetingAsk(props: PageProps) {
  const desk = props.desk
  const bound = () => desk.live() && !isCaptureMeeting(desk.live()!.snapshot)
  const held = () => bound() && desk.meeting.heldWork() || undefined
  const [text, setText] = createSignal(held()?.text ?? "")
  const [include, setInclude] = createSignal(held()?.include_transcript ?? false)
  const [checked, setChecked] = createSignal(false)
  const [sent, setSent] = createSignal(false)
  const matches = createMemo(() => meetingEvidence(desk.notes()?.segments ?? [], text()))
  onCleanup(appUpdate.holdWhile(() => !!text().trim()))
  const submit = async () => {
    if (!bound() || !desk.verified() || !text().trim() || held() && !checked()) return
    const ok = await desk.act({ operation: "meeting.prompt", input: { text: text(), include_transcript: include() } })
    setChecked(false)
    setSent(ok)
    if (ok) { setText(""); setInclude(false) }
  }
  return <div class="pd-stack">
    <PhoneNotice>{bound() ? `Private request to ${desk.title()}. Nothing is spoken in the meeting.` : "Search the recorded transcript. Private requests need a live participant and its private Session."}</PhoneNotice>
    <label class="phone__field">Question<textarea disabled={!!held() || desk.meeting.pending()} value={text()} maxlength={16384} onInput={event => { setText(event.currentTarget.value); setSent(false) }}/></label>
    <Show when={bound()}>
      <SwitchRow title="Include transcript" value={include()} disabled={!!held() || desk.meeting.pending()} onChange={setInclude}/>
      <Show when={held()}>
        <PhoneNotice error>Admission is not confirmed. Check the private Session before retrying the same request.</PhoneNotice>
        <PhoneRow title="Open private Session" icon="chat" onClick={() => props.phone.openSession(desk.live()!.sessionID)}/>
        <SwitchRow title="I checked the private Session" value={checked()} onChange={setChecked}/>
        <PhoneButton tone="secondary" disabled={desk.meeting.pending()} onClick={() => { desk.meeting.discardWork(); setText(""); setChecked(false); setInclude(false) }}>Discard request</PhoneButton>
      </Show>
      <PhoneButton disabled={!desk.verified() || !text().trim() || !!held() && !checked()} busy={desk.meeting.pending()} onClick={() => void submit()}>{held() ? "Retry same request" : "Ask privately"}</PhoneButton>
      <Show when={sent()}><PhoneRow title="Accepted · open private Session" icon="chat" onClick={() => props.phone.openSession(desk.room()!.sessionID)}/></Show>
    </Show>
    <Show when={text().trim()}><PhoneSection title="Transcript evidence"/>
      <For each={matches()} fallback={<PhoneNotice>No matching transcript segments.</PhoneNotice>}>{row => <PhoneRow title={textOf(row.text) ?? "Transcript"} icon="bookmark" value={formatSegmentStamp(row.startMs)} onClick={() => desk.open("transcript", { messageID: textOf(row.id) })}/>}</For>
    </Show>
    <ReturnToRoom {...props}/>
  </div>
}

function ResponseSpeech(props: PageProps) {
  const desk = props.desk
  const [text, setText] = createSignal("")
  const [review, setReview] = createSignal<string>()
  const snapshot = () => desk.live()?.snapshot
  const eligible = () => !!snapshot() && !isCaptureMeeting(snapshot()!) && desk.verified() && inCall(phaseOf(snapshot()!))
  const translate = () => liveTranslate(textOf(snapshot()?.liveModel) ?? meetingReadiness()?.model)
  const allowed = () => eligible() && !translate() && canSpeak(snapshot()!)
  const speak = async () => {
    const words = text().trim()
    if (!words || !allowed()) return
    if (review() !== words) {
      setReview(words)
      return
    }
    setReview(undefined)
    if (await desk.act({ operation: "meeting.speak", input: { text: words, reviewed: true } }) && words === text().trim()) setText("")
  }
  onCleanup(appUpdate.holdWhile(() => !!text().trim()))
  return <>
    <Show when={snapshot() && !isCaptureMeeting(snapshot()!)} fallback={<PhoneNotice>Only a live meeting participant can speak. A recording never sends speech.</PhoneNotice>}>
      <Show when={translate()}><PhoneNotice>{translationIssue}</PhoneNotice></Show>
      <SwitchRow title="Speak response" value={snapshot()!.speakingEnabled} disabled={!eligible() || translate() && !snapshot()!.speakingEnabled} onChange={enabled => void desk.act({ operation: "meeting.control", input: { action: enabled ? "enable-speaking" : "disable-speaking" } })}/>
      <SwitchRow title="Mute participant" value={snapshot()!.muted} disabled={!eligible() || isPausedSnapshot(snapshot()!)} onChange={muted => void desk.act({ operation: "meeting.control", input: { action: muted ? "mute" : "unmute" } })}/>
      <Pick title="Participation" disabled={!eligible()} value={textOf(snapshot()!.mode) ?? ""} options={participation.map(item => ({ id: item.value, label: item.label, disabled: translate() && item.value !== "private" }))} onChange={mode => void desk.act({ operation: "meeting.control", input: { action: "mode", mode } })}/>
      <div class="pd-stack"><label class="phone__field">Statement<textarea maxlength={2000} value={text()} disabled={!eligible()} onInput={event => { setText(event.currentTarget.value); setReview(undefined) }}/></label>
        <Show when={review()}>{words => <article class="pd-fact"><strong>Everyone in {desk.title()} can hear this:</strong>{words()}</article>}</Show>
        <PhoneButton disabled={!allowed() || !text().trim()} onClick={() => void speak()}>{review() ? "Speak to everyone" : "Review statement"}</PhoneButton>
        <PhoneButton tone="secondary" disabled={!eligible() || !snapshot()?.speaking} onClick={() => void desk.act({ operation: "meeting.control", input: { action: "interrupt" } })}>Interrupt speech</PhoneButton>
      </div>
    </Show>
    <PhoneRow title="Voice" value={textOf(snapshot()?.voice)} icon="audio-lines" onClick={() => props.phone.go("setvoice")}/>
    <Show when={desk.room()} fallback={<RoomChoice {...props}/>}><ReturnToRoom {...props}/></Show>
  </>
}

function Recap(props: PageProps) {
  const desk = props.desk
  const [name, setName] = createSignal("")
  const [pending, setPending] = createSignal(false)
  const [uncertain, setUncertain] = createSignal(false)
  const rename = async () => {
    const scope = desk.scope()
    const workspace = props.phone.workspaceID
    const id = desk.target().itemID
    if (!scope || !workspace || !id || !name().trim() || uncertain() || pending()) return
    const owns = desk.ticket()
    setPending(true)
    const result = await desk.meeting.rename(scope, workspace, id, name())
    if (!owns()) return
    setPending(false)
    if (result) setName("")
    else setUncertain(true)
  }
  return <>
    <PhoneSection title={desk.title()}/>
    <Show when={desk.previous()}>{prior => <p class="pd-detail">{formatMeetingWhen(prior().item.updatedAt)} · {prior().item.status}</p>}</Show>
    <p class="pd-prose">{textOf(desk.notes()?.summary) || "No summary reported."}</p>
    <PhoneRow title="Decisions" icon="check-all" tone="note" value={desk.notes()?.findings.length.toString()} onClick={() => desk.open("notes")}/>
    <PhoneRow title="Follow-ups" icon="list" onClick={() => desk.open("notes")}/>
    <PhoneRow title="Transcript" value={desk.notes()?.segments.length.toString()} icon="file-text" onClick={() => desk.open("transcript")}/>
    <PhoneRow title="Suggested actions" value={desk.notes()?.proposals.length.toString()} icon="list" onClick={() => desk.open("meetingactions")}/>
    <PhoneRow title="Search evidence" icon="search" onClick={() => desk.open("ask")}/>
    <PhoneRow title="Export notes" icon="download" disabled={!desk.notes()} onClick={() => downloadMeeting(desk, "summary")}/>
    <PhoneRow title="Export transcript" icon="download" disabled={!desk.notes()} onClick={() => downloadMeeting(desk, "transcript")}/>
    <Show when={desk.target().sessionID}>{id => <PhoneRow title="Private Session" icon="chat" onClick={() => props.phone.openSession(id())}/>}</Show>
    <div class="pd-stack"><label class="phone__field">Meeting name<input value={name()} maxlength={120} disabled={pending()} onInput={event => setName(event.currentTarget.value)} placeholder={desk.title()}/></label>
      <PhoneButton tone="secondary" busy={pending()} disabled={uncertain() || !desk.online() || !name().trim() || name().trim() === desk.title()} onClick={() => void rename()}>Rename</PhoneButton>
      <Show when={uncertain()}><PhoneNotice error>Reopen the meeting from history to check its name before trying again.</PhoneNotice></Show>
    </div>
    <PhoneRow title="Meeting history" icon="history" onClick={() => props.phone.go("recaps")}/>
  </>
}

function MeetingActions(props: PageProps) {
  const desk = props.desk
  const [chosen, choose] = createSignal<string>()
  const proposal = createMemo(() => desk.notes()?.proposals.find(item => !!chosen() && textOf(item.id) === chosen()))
  const draft = () => {
    const text = textOf(proposal()?.text)?.trim()
    const id = desk.target().sessionID
    if (!text || !id || id !== desk.state().activeSessionID || !desk.online()) return
    props.phone.draft(text)
    props.phone.go("editor", { sessionID: id })
  }
  return <>
    <For each={desk.notes()?.proposals} fallback={<PhoneNotice>No actions suggested.</PhoneNotice>}>{item => <PhoneRow title={textOf(item.text) || "Untitled action"} value={textOf(item.status)} icon="list" disabled={!textOf(item.id)} onClick={() => choose(textOf(item.id))}/>}</For>
    <Show when={proposal()}>{item => <>
      <article class="pd-fact" data-note><strong>Review suggestion</strong>{textOf(item().text)}<MeetingEvidence desk={desk} ids={item().segmentIds}/></article>
      <Show when={desk.target().sessionID === desk.state().activeSessionID && !!desk.target().sessionID} fallback={<PhoneButton tone="secondary" onClick={() => void desk.copy(textOf(item().text) ?? "")}>Copy suggestion</PhoneButton>}>
        <PhoneButton disabled={!desk.online() || !textOf(item().text)?.trim()} onClick={draft}>Use in private draft</PhoneButton>
      </Show>
    </>}</Show>
    <ReturnToRoom {...props}/>
  </>
}

function Activity(props: PageProps) {
  const desk = props.desk
  const room = () => desk.room()!
  const status = () => captureStateOf(room().snapshot)
  const last = () => desk.notes()?.segments.at(-1)
  const session = () => desk.state().view?.id === room().sessionID ? desk.state().view : undefined
  return <>
    <PhoneRow title={sourceName(snapshotCaptureSource(room().snapshot))} icon="audio-lines" value={desk.verified() ? status() ?? phaseOf(room().snapshot) : "Unconfirmed"} popup onClick={() => props.phone.showSheet("source", desk.target())}/>
    <Show when={captureNotice(status())}>{message => <PhoneNotice>{message()}</PhoneNotice>}</Show>
    <PhoneRow title="Transcription" value={last() ? formatSegmentStamp(last()?.endMs) : "No segments"} icon="file-text" onClick={() => desk.open("transcript")}/>
    <PhoneRow title="Dropped audio" value={`${room().snapshot.droppedAudioMs} ms`} icon="audio-lines"/>
    <PhoneRow title="Latency" value={`${room().snapshot.latencyMs} ms`} icon="run"/>
    <PhoneRow title="Microphone" value={snapshotIncludeMic(room().snapshot) === undefined ? "Mic state unknown" : room().snapshot.includeMic ? "On" : "Off"} icon="microphone"/>
    <PhoneRow title="Private Session" value={session()?.status ?? "Open"} icon="chat" onClick={() => props.phone.openSession(room().sessionID)}/>
    <PhoneRow title="Meeting notes" value={desk.notes()?.findings.length.toString()} icon="file-text" onClick={() => desk.open("notes")}/>
    <ReturnToRoom {...props}/>
  </>
}

function EndMeeting(props: PageProps) {
  const desk = props.desk
  const end = async () => {
    if (!await desk.act({ operation: "meeting.leave" })) return
    if (desk.live()) return props.phone.notify("Leave requested. Check meeting status before trying again.")
    await desk.meeting.refresh(true)
    if (desk.room()) desk.open("recap")
  }
  return <Show when={desk.live()} fallback={<RoomChoice {...props}/>}>
    <Confirm title={`End ${desk.title()}?`} cancel="Keep recording" submit="End and review" busy={desk.meeting.pending()} disabled={!desk.online() || !desk.verified()} onCancel={props.phone.back} onConfirm={() => void end()}>
      Leave this meeting and stop its recording. Work already accepted in the private Session continues.
    </Confirm>
  </Show>
}

function MeetingDefaults(props: PhoneProps) {
  const update = (patch: Partial<MeetingPreferences>) => {
    const next = { ...meetingPreferences(), ...patch }
    if (!chooseMeetingPreferences(next)) props.notify("Defaults saved only in this tab.", true)
    if (patch.source) props.meetingDraft.source[1](patch.source)
    if (patch.includeMic !== undefined) props.meetingDraft.mic[1](patch.includeMic)
  }
  return <>
    <Pick title="Input" options={sources} value={meetingPreferences().source} onChange={source => update({ source })}/>
    <SwitchRow title="Microphone" value={props.meetingDraft.mic[0]()} onChange={value => props.meetingDraft.mic[1](value)}/>
    <p class="pd-detail">Applies only to the next recording. You still approve sharing on the computer.</p>
    <Pick title="Language" options={[{ id: "en", label: "English" }, { id: "th", label: "ไทย" }]} value={meetingPreferences().language} onChange={language => update({ language })}/>
    <SwitchRow title="Follow live transcript" value={meetingPreferences().followLive} onChange={followLive => update({ followLive })}/>
    <PhoneRow title="Voice & audio" icon="audio-lines" onClick={() => props.go("setvoice")}/>
    <PhoneRow title="Cited notes" icon="bookmark" tone="note" onClick={() => props.go("notes")}/>
    <PhoneRow title="Recaps" icon="history" onClick={() => props.go("recaps")}/>
    <PhoneButton tone="secondary" onClick={() => update(DEFAULT_MEETING_PREFERENCES)}>Reset defaults</PhoneButton>
  </>
}

export function Meetings(props: PhoneProps) {
  const desk = useMeeting(props)
  const preview = () => [starting, switching, joining].includes(props.target.revision ?? "")
  const page = { phone: props, desk }
  const choice = () => <RoomChoice {...page}/>
  return <>
    <Switch fallback={choice()}>
      <Match when={props.id === "meet"}><MeetingHome {...page}/></Match>
      <Match when={props.id === "source" || props.sheet === "source"}><Sources {...page}/></Match>
      <Match when={props.id === "link"}><JoinMeeting {...page}/></Match>
      <Match when={props.id === "setmeet"}><MeetingDefaults {...props}/></Match>
      <Match when={props.id === "live" && preview()}><StartMeeting {...page}/></Match>
      <Match when={props.id === "live" && !!desk.room()}><MeetingLive {...page}/></Match>
      <Match when={props.id === "meetmenu"}>
        <PhoneRow title="Meetings" icon="audio-lines" onClick={() => props.tab("meet")}/>
        <PhoneRow title="Voice chat" icon="microphone" onClick={() => props.go("voice", { sessionID: desk.session()?.id })}/>
        <PhoneRow title="Live room" icon="run" value={desk.here() ? phaseOf(desk.here()!.snapshot) : "Choose"} onClick={() => props.go("live", desk.here() ? roomTarget(desk.here()!) : undefined)}/>
        <PhoneRow title="Source" icon="microphone" popup onClick={() => props.showSheet("source")}/>
        <PhoneRow title="Recaps" icon="history" onClick={() => props.go("recaps")}/>
        <PhoneRow title="Preferences" icon="settings" onClick={() => props.go("setmeet")}/>
      </Match>
      <Match when={props.id === "recaps"}><MeetingHistory {...page}/></Match>
      <Match when={props.id === "speech"}><ResponseSpeech {...page}/></Match>
      <Match when={props.id === "end"}><EndMeeting {...page}/></Match>
      <Match when={props.id === "activity" && !!desk.room()}><Activity {...page}/></Match>
      <Match when={!!desk.room() || !!desk.previous()}>
        <Switch fallback={choice()}>
          <Match when={props.id === "recap"}><Recap {...page}/></Match>
          <Match when={props.id === "transcript"}><MeetingTranscript {...page}/></Match>
          <Match when={props.id === "notes"}><MeetingNotes {...page}/></Match>
          <Match when={props.id === "ask"}><MeetingAsk {...page}/></Match>
          <Match when={props.id === "meetingactions"}><MeetingActions {...page}/></Match>
        </Switch>
      </Match>
    </Switch>
    <Show when={!props.sheet && desk.meeting.error()}>{reason => <PhoneNotice error>{reason()}</PhoneNotice>}</Show>
    <Show when={!props.sheet && desk.room() && desk.meeting.readError()}>{reason => <>
      <PhoneNotice error>{reason()}</PhoneNotice>
      <PhoneButton tone="secondary" busy={desk.meeting.pending()} onClick={() => void desk.meeting.refresh(true)}>Check meeting</PhoneButton>
    </>}</Show>
  </>
}
