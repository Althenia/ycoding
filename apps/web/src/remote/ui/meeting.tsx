import { transcriptRows } from "./meeting-transcript"
import { For, Show, batch, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { appUpdate } from "../../pwa/update"
import { canJoinMeeting, canRetryCapture, canSpeak, captureNotice, captureStateOf, captureWatchDelay, hasMeetingAudio, inCall, isAgentCapture, isCaptureMeeting, isDisconnectedSnapshot, isPausedSnapshot, liveTranslate, meetingGate, meetingPreferences, meetingReadiness, participation, phaseOf, privateCopilot, readMeetingReadiness, readMeetingScreen, readVoiceReadiness, setMeetingReadiness, snapshotCaptureSource, snapshotIncludeMic, textOf, translationIssue, validJoin, validLabel, validMeet, type Join, type MeetingControlAction, type MeetingReadiness, type MeetingScreen, type MeetingWorkspace } from "../meeting"
import { setVoiceReadiness } from "../voice-preference"
import type { MeetingIntelligence, MeetingSnapshot } from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { onScreenEvent } from "./intelligent/screen-events"
import { MeetingParticipation, MeetingSurface } from "./meeting-surfaces"
import "./meeting.css"

type Desk = { readonly meeting: MeetingWorkspace }

const emptyJoin = { meet: "", mode: "when-addressed", speaking_enabled: false }

export function MeetingJoinFields(props: { value: Join; change: (value: Join) => void; disabled?: boolean; translate?: boolean }) {
  return <>
    <label class="field"><span class="field__label">Google Meet link or code</span>
      <input class="input" aria-label="Google Meet link or code" placeholder="https://meet.google.com/abc-defg-hij" autocomplete="off" spellcheck={false} disabled={props.disabled} value={props.value.meet} onInput={event => props.change({ ...props.value, meet: event.currentTarget.value.trim() })} />
      <Show when={props.value.meet && !validMeet(props.value.meet)}><span class="field__error">Use the meeting code or the exact HTTPS link without extra parameters.</span></Show>
    </label>
    <MeetingParticipation mode={props.value.mode} change={mode => props.change({ ...props.value, mode })} translate={props.translate} disabled={props.disabled} />
    <Show when={!props.translate} fallback={<>
      <p class="field__hint">{translationIssue}</p>
      <Show when={props.value.speaking_enabled}><button type="button" class="button button--secondary" disabled={props.disabled} onClick={() => props.change({ ...props.value, speaking_enabled: false })}>Turn off room speech</button></Show>
    </>}>
      <p class="field__hint">When addressed listens for “YCoding”. Active can reply without the name. Listen only and Private never play speech.</p>
      <label class="switch"><input type="checkbox" role="switch" checked={props.value.speaking_enabled} disabled={props.disabled} onChange={event => props.change({ ...props.value, speaking_enabled: event.currentTarget.checked })} />Enable speech for this participant.</label>
    </Show>
  </>
}

export function MeetingNotes(props: { notes?: MeetingIntelligence; snapshot?: MeetingSnapshot; partial?: string }) {
  const rows = createMemo(() => transcriptRows(props.notes?.segments ?? [], props.snapshot))
  const segments = createMemo(() => props.notes?.segments.map(segment => textOf(segment.id)!) ?? [])
  const evidence = (ids: MeetingIntelligence["findings"][number]["segmentIds"]) => {
    const labels = ids.map(id => textOf(id)!).map(id => segments().includes(id) ? id : `${id} (unavailable)`)
    return labels.length ? `Evidence: ${labels.join(", ")}` : "No evidence references."
  }
  return <div class="meeting-notes">
    <h3>Transcript</h3>
    <div class="meeting-scroll" role="region" aria-label="Meeting transcript" tabindex="0">
      <For each={[...rows().keys()]} fallback={<p class="field__hint">No recorded segments.</p>}>{id => {
        const row = () => rows().get(id)
        const time = () => row()?.startMs !== undefined ? ` · ${row()?.startMs}${row()?.endMs !== undefined ? `–${row()?.endMs}` : ""} ms` : ""
        return <p data-segment={id}><span class="meeting-meta">{row()?.partial ? "Live" : id}{time()}</span>{row()?.text}</p>
      }}</For>
      <Show when={!props.snapshot?.partialSegmentId && (textOf(props.snapshot?.partialTranscript) ?? props.partial)}>{partial => <p class="field__hint">Live · {partial()}</p>}</Show>
    </div>
    <h3>Summary</h3><p>{textOf(props.notes?.summary) ?? "No summary reported."}</p>
    <h3>Decisions & findings</h3>
    <For each={props.notes?.findings} fallback={<p>No findings reported.</p>}>{item => <p><strong>{textOf(item.status)}</strong> · {textOf(item.text)}<span class="meeting-meta">{evidence(item.segmentIds)}</span></p>}</For>
    <h3>Proposed actions</h3>
    <For each={props.notes?.proposals} fallback={<p>No actions proposed.</p>}>{item => <p><strong>{textOf(item.status)}</strong> · {textOf(item.text)}<span class="meeting-meta">{evidence(item.segmentIds)}</span></p>}</For>
    <Show when={props.notes?.plan}><h3>Plan</h3><p>{textOf(props.notes?.plan)}</p></Show>
  </div>
}

function createDrafts(meeting: MeetingWorkspace) {
  const [text, setText] = createSignal(meeting.heldWork()?.text ?? "")
  const [include, setInclude] = createSignal(meeting.heldWork()?.include_transcript ?? false)
  const [receipt, setReceipt] = createSignal("")
  const [draft, setDraft] = createSignal("")
  onCleanup(appUpdate.holdWhile(() => !!text().trim() || !!draft().trim()))
  return { text, setText, include, setInclude, receipt, setReceipt, draft, setDraft }
}

type Editor = Desk & { drafts: ReturnType<typeof createDrafts>; disabled: boolean; snapshot: MeetingSnapshot }

function PrivateWork(props: Editor & { activity?: string }) {
  const held = props.meeting.heldWork
  const { text, setText, include, setInclude, receipt, setReceipt } = props.drafts
  const blocked = () => props.disabled || !text().trim()
  const send = async () => {
    if (blocked()) return
    const input = { text: text(), include_transcript: include() }
    setReceipt("Requesting admission…")
    const sent = await props.meeting.act({ operation: "meeting.prompt", input })
    setReceipt(sent ? "Accepted. Follow work and reviews in the private Session." : "")
    if (sent) batch(() => { setText(""); setInclude(false) })
  }
  return <section class="meeting-work" aria-label="Private engineering">
    <h3>Private engineering · {props.activity ?? "Status unavailable"}</h3>
    <p class="field__hint">{textOf(props.snapshot.engineeringModel?.id) ?? "Session model"} · Chat, results and reviews stay in the Session. Leaving doesn’t stop admitted work.</p>
    <label class="field"><span class="field__label">Private request</span>
      <textarea class="textarea" maxlength={16384} readOnly={!!held()} value={text()} onInput={event => { setReceipt(""); setText(event.currentTarget.value) }} />
    </label>
    <label class="switch"><input type="checkbox" role="switch" checked={include()} disabled={!!held()} onChange={event => setInclude(event.currentTarget.checked)} />Include recent transcript as untrusted evidence</label>
    <button type="button" class="button button--secondary" aria-disabled={blocked()} onClick={() => void send()}>{held() ? "Retry private request" : "Send privately"}</button>
    <p role="status" class="field__hint">{held() && !props.meeting.pending() ? "Admission unconfirmed. Check the Session before retrying the same request. Nothing was resent." : receipt()}</p>
    <Show when={held() && !props.meeting.pending()}>
      <button type="button" class="button button--secondary" onClick={() => { props.meeting.discardWork(); setText(""); setInclude(false) }}>Discard local request</button>
    </Show>
  </section>
}

function Speech(props: Editor & { generation?: number }) {
  const { draft, setDraft } = props.drafts
  const [review, setReview] = createSignal("")
  let confirmation: HTMLButtonElement | undefined
  let cancel: HTMLButtonElement | undefined
  const allowed = createMemo(() => !props.disabled && canSpeak(props.snapshot))
  createEffect(on([() => props.generation, () => textOf(props.snapshot.meetingId), () => textOf(props.snapshot.mode), allowed], () => setReview(""), { defer: true }))
  const speak = async () => {
    const text = draft().trim()
    if (!text || !allowed()) return
    if (review() !== text) {
      setReview(text)
      queueMicrotask(() => cancel?.focus({ preventScroll: true }))
      return
    }
    setReview("")
    if (await props.meeting.act({ operation: "meeting.speak", input: { text, reviewed: true } }) && draft().trim() === text) setDraft("")
  }
  return <section class="meeting-speech" aria-label="Public speech" hidden={(!props.snapshot.speakingEnabled || !inCall(phaseOf(props.snapshot))) && !draft()}
    onKeyDown={event => {
      if (review() && event.key === "Escape") {
        event.preventDefault()
        event.stopPropagation()
        setReview("")
        confirmation?.focus({ preventScroll: true })
      }
    }}>
    <label class="field"><span class="field__label">Public speech · for everyone in Google Meet</span>
      <textarea class="textarea" maxlength={2000} value={draft()} placeholder="Write only what you want to say aloud" onInput={event => { setReview(""); setDraft(event.currentTarget.value) }} />
    </label>
    <Show when={review()}>
      <p class="meeting-review" role="status">{review()}</p>
      <p class="field__hint">The live voice may not repeat these exact words.</p>
    </Show>
    <button ref={confirmation} type="button" class="button button--secondary" aria-disabled={!allowed() || !draft().trim()}
      onKeyDown={event => { if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault() }}
      onClick={event => { if (event.detail < 2) void speak() }}>{review() ? "Speak" : "Review speech"}</button>
    <Show when={review()}>
      <button ref={cancel} type="button" class="button button--secondary" onClick={() => { setReview(""); confirmation?.focus() }}>Cancel review</button>
    </Show>
  </section>
}

export function MeetingBar(props: Desk & { connected: boolean; generation: number; activity?: string; readiness?: MeetingReadiness; managedByHost?: boolean }) {
  const drafts = createDrafts(props.meeting)
  const room = () => props.meeting.room()!
  const snapshot = () => room().snapshot
  const phase = createMemo(() => phaseOf(snapshot()))
  const live = createMemo(() => inCall(phase()))
  const capture = createMemo(() => isCaptureMeeting(snapshot()) || !!room().hostOffer)
  const captureState = () => captureStateOf(snapshot())
  const armed = () => isAgentCapture(snapshot()) && phase() === "ready"
  const ready = () => canJoinMeeting(snapshot())
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>()
  const [surfaceScreen, setSurfaceScreen] = createSignal<MeetingScreen | undefined>()
  const [join, setJoin] = createSignal(emptyJoin)
  const [visible, setVisible] = createSignal(typeof document !== "undefined" && !document.hidden)
  const [configured, setConfigured] = createSignal(false)
  const [issue, setIssue] = createSignal("")
  const [retry, setRetry] = createSignal(0)
  const currentReadiness = () => props.readiness ?? meetingReadiness()
  const setupIssue = () => isAgentCapture(snapshot()) ? undefined : meetingGate(currentReadiness())
  const disabled = () => !props.connected || props.meeting.pending() || !props.meeting.verified() || setupIssue() !== undefined
  const paused = createMemo(() => isPausedSnapshot(snapshot()))
  const disconnected = createMemo(() => isDisconnectedSnapshot(snapshot()))
  const status = () => {
    if (!props.connected) return "Disconnected"
    if (!props.meeting.verified()) return "Check status"
    if (props.meeting.pausing()) return "Pausing…"
    if (paused()) return "Paused"
    if (disconnected()) return captureState() ? "Audio source lost" : "Reconnecting"
    if (armed()) return "Press Start on the capture page to record"
    if (captureState() === "pending") return "Waiting for permission"
    if (captureState() === "denied") return "Sharing declined"
    if (captureState() === "unavailable") return "Sharing unavailable"
    if (captureState() === "silent") return "No audio detected"
    if (phase() !== "listening") return phase()
    if (capture() && (props.meeting.pending() || !captureState())) return "Checking audio status…"
    if (!capture() && snapshot().speaking) return "Speaking"
    return hasMeetingAudio(snapshot(), room().notes, room().beforeGap) ? "Live" : "Waiting for audio"
  }
  const control = (action: MeetingControlAction) => !disabled() && void props.meeting.act({ operation: "meeting.control", input: { action } })
  const problem = () => props.meeting.readError() || props.meeting.error() || (captureState() ? undefined : textOf(snapshot().reason)) || setupIssue()
  const mode = () => participation.find(item => item.value === textOf(snapshot().mode))?.label ?? "Unknown mode"
  const translate = () => liveTranslate(textOf(snapshot().liveModel) ?? currentReadiness()?.model)
  const joinDisabled = () => !configured() || disabled() || !validJoin(join()) || translate() && !privateCopilot(join())
  const audio = () => translate() ? "Live Translate · speech off" : snapshot().muted ? "Muted" : !snapshot().speakingEnabled ? "Speech off" : snapshot().speaking ? "Speaking" : "Speech enabled"
  const latency = () => snapshot().latencyMs === undefined ? "No latency measured" : `${snapshot().latencyMs} ms`

  onMount(() => {
    const visibility = () => setVisible(!document.hidden)
    document.addEventListener("visibilitychange", visibility)
    const stopScreens = props.managedByHost ? undefined : onScreenEvent(detail => {
      const target = readMeetingScreen(detail)
      if (!target) return
      setSurfaceScreen(target)
      if (!trigger()) {
        const button = document.querySelector<HTMLButtonElement>(".meeting-bar [aria-haspopup='dialog']")
        if (button) setTrigger(button)
      }
    })
    onCleanup(() => {
      document.removeEventListener("visibilitychange", visibility)
      stopScreens?.()
    })
  })
  const connection = createMemo(() => props.connected ? props.generation : undefined)
  createEffect(on([connection, visible, trigger, phase, props.meeting.pending, retry], () => {
    if (!props.connected || props.meeting.pending() || !visible() && !trigger()) return
    let cancelled = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const refresh = async () => {
      await props.meeting.refresh(!!trigger() || capture() || phase() === "listening")
      if (!props.managedByHost && !cancelled && visible() && (live() || capture() && phase() === "ready" || phase() === "leaving") && !props.meeting.readError()) timer = setTimeout(refresh, Math.min(2000, captureWatchDelay(snapshot())))
    }
    void refresh()
    if (trigger() && ready()) {
      setConfigured(false)
      void props.meeting.capabilities({ ...room().scope, generation: props.generation }, room().workspaceID).then(result => {
        if (cancelled) return
        setMeetingReadiness(readMeetingReadiness(result))
        setVoiceReadiness(readVoiceReadiness(result))
        setConfigured(result.enabled && result.configured)
        setIssue(textOf(result.setupIssue) ?? "")
      }, cause => { if (!cancelled) setIssue(cause.message) })
    }
    onCleanup(() => { cancelled = true; clearTimeout(timer) })
  }))
  return <div class="meeting-bar" role="region" aria-label="Meeting workspace">
    <button type="button" class="button button--ghost button--small" aria-haspopup="dialog" aria-label="Meeting details" onClick={event => setTrigger(event.currentTarget)}><Icon name="team" size={16} />Meeting<Show when={problem()}><span class="meeting-problem" aria-label="Check details">!</span></Show></button>
    <span role="status" class="meeting-phase">{status()}</span><strong>Private chat</strong>
    <div class="meeting-controls">
      <Show when={live() || armed() || canRetryCapture(captureState())}>
        <Show when={disconnected() || canRetryCapture(captureState())} fallback={
          <button type="button" class="button button--secondary button--small" aria-disabled={disabled()} data-tooltip={setupIssue()} onClick={() => control(paused() ? "resume" : "pause")}>{paused() ? "Resume" : "Pause"}</button>
        }>
          <button type="button" class="button button--secondary button--small" aria-disabled={disabled()} data-tooltip={setupIssue()} onClick={() => control("retry")}>Retry</button>
        </Show>
        <Show when={!capture()}>
          <button type="button" class="button button--secondary button--small" aria-disabled={paused() || disabled()} data-tooltip={setupIssue()} onClick={() => !paused() && control(snapshot().muted ? "unmute" : "mute")}>{snapshot().muted ? "Unmute" : "Mute"}</button>
          <button type="button" class="button button--secondary button--small" aria-disabled={disabled()} data-tooltip={setupIssue()} onClick={() => control("interrupt")}>Interrupt speech</button>
        </Show>
      </Show>
      <Show when={live() || phase() === "ready"}><button type="button" class="button button--secondary button--small" disabled={!props.connected || props.meeting.pending()} onClick={() => void props.meeting.act({ operation: "meeting.leave" })}>{capture() ? "Stop" : "Leave"}</button></Show>
    </div>
    <Show when={trigger()}>{opener => <Modal label="Meeting details" class="overlay--dialog meeting" returnFocus={opener()} onClose={() => { setTrigger(undefined); setSurfaceScreen(undefined) }}>
      <Show when={surfaceScreen()} fallback={
      <div class="meeting-body">
        <div class="meeting-actions"><strong role="status">{status()}</strong><span>{[textOf(snapshot().liveProvider), textOf(snapshot().liveModel), textOf(snapshot().liveProfile), textOf(snapshot().voice)].filter(value => value && validLabel(value)).join(" · ")}</span>
          <button type="button" class="button button--secondary button--small" autofocus disabled={!props.connected || props.meeting.pending()} onClick={() => setRetry(value => value + 1)}><Icon name="refresh" size={16} />Refresh</button>
        </div>
        <Show when={textOf(snapshot().title)}><strong>{textOf(snapshot().title)}</strong></Show>
        <Show when={!capture()} fallback={<p class="field__hint">{captureNotice(captureState()) ?? "Pause holds capture and Stop ends it. Meeting notes don’t start work."}</p>}>
          <p class="meeting-meta">{mode()} · {audio()}<br />Latency: {latency()} · Dropped audio: {String(snapshot().droppedAudioMs)} ms</p>
          <p class="field__hint">Mute stops playback, not cloud capture. Leave to stop capture. Meeting notes don’t start work.</p>
        </Show>
        <Show when={problem()}><p class="field__error" role="alert">{problem()}</p></Show>
        <Show when={phase() === "denied"}><p role="status">Admission denied. Your private Session is still available. Send a Google Meet link in chat to request admission again.</p></Show>
        <Show when={ready()}>
          <MeetingJoinFields value={join()} change={setJoin} translate={translate()} disabled={!configured() || disabled()} />
          <Show when={issue()}><p role="status">{issue()}</p></Show>
          <button type="button" class="button button--primary" aria-label="Join meeting" aria-disabled={joinDisabled()} data-tooltip={setupIssue() || (issue() || undefined)} onClick={() => {
            if (joinDisabled()) return
            const prefs = room().selection ?? meetingPreferences()
            void props.meeting.act({ operation: "meeting.join", input: {
              ...join(), source: snapshotCaptureSource(snapshot()) ?? prefs.source, include_mic: snapshotIncludeMic(snapshot()) ?? prefs.includeMic,
            } })
          }}>Join meeting</button>
        </Show>
        <Show when={live() && !capture()}>
          <MeetingParticipation mode={textOf(snapshot().mode) ?? ""} translate={translate()} disabled={disabled()} change={mode => !disabled() && void props.meeting.act({ operation: "meeting.control", input: { action: "mode", mode } })} />
          <Show when={translate()}><p class="field__hint">{translationIssue}</p></Show>
          <Show when={!translate()}><label class="switch" data-tooltip={setupIssue()}><input type="checkbox" role="switch" checked={snapshot().speakingEnabled} aria-disabled={disabled()} onChange={event => {
            event.currentTarget.checked = snapshot().speakingEnabled
            control(snapshot().speakingEnabled ? "disable-speaking" : "enable-speaking")
          }} />Enable speech</label></Show>
          <div class="meeting-actions">
            <button type="button" class="button button--secondary" aria-disabled={paused() || disabled()} data-tooltip={setupIssue()} onClick={() => !paused() && control(snapshot().muted ? "unmute" : "mute")}>{snapshot().muted ? "Unmute" : "Mute"}</button>
            <button type="button" class="button button--secondary" aria-disabled={disabled()} data-tooltip={setupIssue()} onClick={() => control("interrupt")}>Interrupt speech</button>
          </div>
        </Show>
        <Show when={!capture()}>
          <Show when={!translate()}><Speech drafts={drafts} meeting={props.meeting} snapshot={snapshot()} disabled={disabled()} generation={connection()} /></Show>
          <PrivateWork drafts={drafts} meeting={props.meeting} snapshot={snapshot()} activity={props.activity} disabled={disabled()} />
        </Show>
        <Show when={room().notes || snapshot().partialTranscript} fallback={<p role="status">{props.meeting.readError() ? "Notes unavailable" : "Loading meeting notes…"}</p>}>
          <MeetingNotes notes={room().notes} snapshot={phase() === "listening" && props.meeting.verified() && !props.meeting.pausing() && !paused() && !disconnected() && (!capture() || status() === "Live") ? snapshot() : undefined} />
        </Show>
      </div>
      }>{screen => <MeetingSurface meeting={props.meeting} connected={props.connected} generation={props.generation} readiness={currentReadiness()} snapshot={snapshot()} notes={room().notes} initialScreen={screen()} onBack={() => setSurfaceScreen(undefined)} />}</Show>
    </Modal>}</Show>
  </div>
}
