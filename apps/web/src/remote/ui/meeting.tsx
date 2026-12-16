import { For, Show, batch, createEffect, createMemo, createResource, createSignal, on, onCleanup, onMount } from "solid-js"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { appUpdate } from "../../pwa/update"
import { useRemote } from "../context"
import { catalogKey, type CatalogView } from "../catalog"
import { canSpeak, inCall, labelIssue, participation, phaseOf, textOf, validJoin, validLabel, validMeet, type Join, type MeetingSetup, type MeetingWorkspace } from "../meeting"
import type { MeetingCapabilities, MeetingIntelligence, MeetingSnapshot } from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import "./meeting.css"

type Desk = { readonly meeting: MeetingWorkspace }
type Choice = { readonly label: string; readonly value: string }

function Picker(props: { label: string; value: string; options: readonly Choice[]; change: (value: string) => void; disabled?: boolean; autofocus?: boolean }) {
  return <label class="field"><span class="field__label">{props.label}</span>
    <select class="select" aria-label={props.label} disabled={props.disabled} autofocus={props.autofocus} onChange={event => {
      const value = event.currentTarget.value
      event.currentTarget.value = props.value
      props.change(value)
    }}>
      <For each={props.options}>{item => <option value={item.value} selected={props.value === item.value}>{item.label}</option>}</For>
    </select>
  </label>
}

const emptyJoin = { meet: "", mode: "when-addressed", speaking_enabled: false }

export function MeetingJoinFields(props: { value: Join; change: (value: Join) => void; disabled?: boolean }) {
  return <>
    <label class="field"><span class="field__label">Google Meet link or code</span>
      <input class="input" aria-label="Google Meet link or code" placeholder="https://meet.google.com/abc-defg-hij" autocomplete="off" spellcheck={false} disabled={props.disabled} value={props.value.meet} onInput={event => props.change({ ...props.value, meet: event.currentTarget.value.trim() })} />
      <Show when={props.value.meet && !validMeet(props.value.meet)}><span class="field__error">Use the meeting code or the exact HTTPS link without extra parameters.</span></Show>
    </label>
    <Picker label="Participation" value={props.value.mode} change={mode => props.change({ ...props.value, mode })} options={participation} disabled={props.disabled} />
    <p class="field__hint">When addressed listens for “YCoding”. Active can reply without the name. Listen only and Private never play speech.</p>
    <label class="switch"><input type="checkbox" role="switch" checked={props.value.speaking_enabled} disabled={props.disabled} onChange={event => props.change({ ...props.value, speaking_enabled: event.currentTarget.checked })} />Enable speech for this participant.</label>
  </>
}

export function MeetingSetupForm(props: Desk & { catalog?: CatalogView; capabilities: MeetingCapabilities; onStart: (setup: MeetingSetup, agent: string, join?: Join) => void }) {
  const [title, setTitle] = createSignal("")
  const [agent, setAgent] = createSignal("")
  const [model, setModel] = createSignal("")
  const [join, setJoin] = createSignal(emptyJoin)
  const [provider, setProvider] = createSignal(textOf(props.capabilities.defaultProvider) ?? "")
  const [live, setLive] = createSignal(textOf(props.capabilities.defaultModel) ?? "")
  const [profile, setProfile] = createSignal(textOf(props.capabilities.defaultProfile) ?? "")
  const [voice, setVoice] = createSignal(textOf(props.capabilities.defaultVoice) ?? "")
  const agents = () => (props.catalog?.agents ?? []).filter(item => !item.hidden && item.mode !== "subagent")
  const models = () => (props.catalog?.models ?? []).filter(entry => entry.enabled !== false)
  const engineering = () => models().find(item => JSON.stringify([item.providerID, item.id]) === model())
  const available = () => props.capabilities.enabled && props.capabilities.configured
  const invalidLabel = () => ![live(), profile(), voice()].every(validLabel)
  const blocked = () => props.meeting.pending() || invalidLabel() || !!agent() && !agents().some(item => item.id === agent()) || !!model() && !engineering()
  const submit = (connect: boolean) => {
    if (blocked() || connect && (!available() || !validJoin(join()))) return
    const selected = engineering()
    props.onStart({
      ...(title().trim() && { title: title().trim() }),
      ...(selected && { engineering_model: { id: selected.id, providerID: selected.providerID } }),
      ...(provider() && { live_provider: provider() }), ...(live().trim() && { live_model: live().trim() }),
      ...(profile().trim() && { live_profile: profile().trim() }), ...(voice().trim() && { voice: voice().trim() }),
    }, agent(), connect ? join() : undefined)
  }
  return <>
    <label class="field"><span class="field__label">Meeting title (optional)</span><input class="input" maxlength={256} value={title()} onInput={event => setTitle(event.currentTarget.value)} /></label>
    <div class="meeting-grid">
      <Picker label="Agent" value={agent()} change={setAgent} options={[{ value: "", label: "Default agent" }, ...agents().map(item => ({ value: item.id, label: item.name }))]} />
      <Picker label="Engineering model" value={model()} change={setModel} options={[{ value: "", label: "Session default" }, ...models().map(item => ({ value: JSON.stringify([item.providerID, item.id]), label: `${item.providerName ?? item.providerID} · ${item.name}` }))]} />
    </div>
    <Show when={props.catalog?.message}><p class="field__error">{props.catalog?.message}</p></Show>
    <div class="meeting-grid">
      <Picker label="Live provider" value={provider()} change={value => {
        setProvider(value)
        const defaults = value === textOf(props.capabilities.defaultProvider)
        setLive(defaults ? textOf(props.capabilities.defaultModel) ?? "" : "")
        setProfile(defaults ? textOf(props.capabilities.defaultProfile) ?? "" : "")
        setVoice(defaults ? textOf(props.capabilities.defaultVoice) ?? "" : "")
      }} options={[{ value: "", label: "Runtime default" }, ...props.capabilities.providers.map(item => ({ value: textOf(item)!, label: textOf(item)! }))]} />
      <label class="field"><span class="field__label">Live model</span><input class="input" maxlength={256} value={live()} placeholder="Runtime default" onInput={event => setLive(event.currentTarget.value)} /></label>
      <label class="field"><span class="field__label">Saved profile name</span><input class="input" autocomplete="off" maxlength={128} value={profile()} placeholder="Default profile" onInput={event => setProfile(event.currentTarget.value)} /></label>
      <label class="field"><span class="field__label">Voice</span><input class="input" maxlength={128} value={voice()} placeholder="Runtime default" onInput={event => setVoice(event.currentTarget.value)} /></label>
    </div>
    <Show when={invalidLabel()} fallback={<p class="field__hint">Use a profile saved on the machine. Never enter a key.</p>}>
      <p class="field__error" role="alert">{labelIssue}</p>
    </Show>
    <p class="field__hint">Joining sends room audio to the live provider. Confirm participant consent before joining. Mute stops playback, not capture.</p>
    <MeetingJoinFields value={join()} change={setJoin} disabled={!available() || props.meeting.pending()} />
    <Show when={!available()}><p role="status">{textOf(props.capabilities.setupIssue) ?? "The participant isn't configured. Start a private Session without joining."}</p></Show>
    <div class="meeting-actions">
      <button type="button" class="button button--secondary" disabled={blocked()} onClick={() => submit(false)}>Start private Session</button>
      <button type="button" class="button button--primary" aria-label="Join meeting" disabled={blocked() || !available() || !validJoin(join())} onClick={() => submit(true)}>Join meeting</button>
    </div>
  </>
}

export function NewMeeting(props: Desk & { workspaceID?: string; workspaces: readonly Choice[]; disabled: boolean; onOpen: (id: string) => void }) {
  const remote = useRemote()
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>()
  const [selected, setSelected] = createSignal("")
  const workspaceID = () => props.workspaces.find(item => item.value === selected())?.value
  const source = createMemo(() => {
    const scope = remote.scope()
    const id = workspaceID()
    return trigger() && !props.disabled && scope && id ? { id, scope } : undefined
  }, undefined, { equals: (a, b) => a?.id === b?.id && a?.scope === b?.scope })
  const [data, actions] = createResource(source, async owner => {
    void remote.store.loadCatalog({ workspaceID: owner.id })
    return { owner, ...await props.meeting.inspect(owner.scope, owner.id) }
  })
  const open = (sessionID: string) => {
    if (!trigger()) return
    setTrigger(undefined)
    props.onOpen(sessionID)
  }
  return <>
    <button type="button" class="button button--secondary button--small meeting-new" aria-label="New Meeting" aria-haspopup="dialog" disabled={props.disabled} onClick={event => {
      setSelected(props.workspaceID ?? "")
      setTrigger(event.currentTarget)
    }}><Icon name="team" size={16} />New Meeting</button>
    <Show when={trigger()}>{opener => <Modal label="New Meeting" class="overlay--dialog meeting" returnFocus={opener()} onClose={() => setTrigger(undefined)}>
      <div class="meeting-body">
        <p>A visible YCoding participant joins Google Meet through your self-hosted connector. Your Session stays private.</p>
        <Picker label="Workspace" autofocus value={selected()} change={setSelected} disabled={props.meeting.pending()} options={[{ value: "", label: "Choose a workspace" }, ...props.workspaces]} />
        <Show when={props.disabled}><p role="status">Reconnect to check availability.</p></Show>
        <Show when={data.loading}><p role="status">Checking meeting setup…</p></Show>
        <Show when={data.error}><p role="alert">{data.error?.message} <button type="button" class="button button--secondary" onClick={() => void actions.refetch()}>Retry</button></p></Show>
        <Show when={!data.loading && !data.error && source() && data()?.owner === source() && data()} keyed>{current => <>
          <Show when={!current.capabilities.enabled}><p role="status">{textOf(current.capabilities.setupIssue) ?? "Enable Meeting on the connected machine."}</p></Show>
          <Show when={props.meeting.heldAgent(current.owner.scope, current.owner.id)} fallback={<>
            <Show when={current.latest?.meetingId && current.latest.sessionId && current.latest}>{latest =>
              <button type="button" class="button button--secondary" disabled={props.meeting.pending()} onClick={() => void props.meeting.resume(current.owner.scope, current.owner.id, latest(), open)}>Open private Session · {phaseOf(latest())}</button>}
            </Show>
            <Show when={current.latest && (!current.latest.meetingId || ["left", "denied", "failed"].includes(phaseOf(current.latest)))}>
              <MeetingSetupForm meeting={props.meeting} capabilities={current.capabilities} catalog={remote.state().catalogs[catalogKey({ workspaceID: current.owner.id })]} onStart={(setup, agent, join) => void props.meeting.start(current.owner.scope, current.owner.id, setup, agent, join, open)} />
            </Show>
          </>}>{hold => <>
            <p role="status">{props.meeting.pending() ? "Confirming" : "Not confirmed:"} {hold().agent} on the existing private Session. Joining requires a separate action after retry.</p>
            <button type="button" class="button button--secondary" disabled={props.meeting.pending() || !current.capabilities.enabled} onClick={() => void props.meeting.retryAgent(current.owner.scope, current.owner.id, open)}>Retry agent change</button>
          </>}</Show>
        </>}</Show>
        <Show when={props.meeting.error()}><p class="field__error" role="alert">{props.meeting.error()} <button type="button" class="button button--secondary" onClick={() => void actions.refetch()}>Check status</button></p></Show>
      </div>
    </Modal>}</Show>
  </>
}

export function MeetingNotes(props: { notes?: MeetingIntelligence; partial?: string }) {
  const segments = createMemo(() => props.notes?.segments.map(segment => textOf(segment.id)!) ?? [])
  const evidence = (ids: MeetingIntelligence["findings"][number]["segmentIds"]) => {
    const labels = ids.map(id => textOf(id)!).map(id => segments().includes(id) ? id : `${id} (unavailable)`)
    return labels.length ? `Evidence: ${labels.join(", ")}` : "No evidence references."
  }
  return <div class="meeting-notes">
    <h3>Transcript</h3>
    <div class="meeting-scroll" role="region" aria-label="Meeting transcript" tabindex="0">
      <For each={segments()} fallback={<p class="field__hint">No recorded segments.</p>}>{(id, index) => {
        const row = () => props.notes?.segments[index()]
        const time = () => row()?.startMs !== undefined && row()?.endMs !== undefined ? ` · ${row()?.startMs}–${row()?.endMs} ms` : ""
        return <p data-segment={id}><span class="meeting-meta">{id}{time()}</span>{textOf(row()?.text)}</p>
      }}</For>
      <Show when={props.partial}><p class="field__hint">Live · {props.partial}</p></Show>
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

export function MeetingBar(props: Desk & { connected: boolean; generation: number; activity?: string }) {
  const drafts = createDrafts(props.meeting)
  const room = () => props.meeting.room()!
  const snapshot = () => room().snapshot
  const phase = createMemo(() => phaseOf(snapshot()))
  const live = createMemo(() => inCall(phase()))
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>()
  const [join, setJoin] = createSignal(emptyJoin)
  const [visible, setVisible] = createSignal(typeof document !== "undefined" && !document.hidden)
  const [configured, setConfigured] = createSignal(false)
  const [issue, setIssue] = createSignal("")
  const [retry, setRetry] = createSignal(0)
  const disabled = () => !props.connected || props.meeting.pending() || !props.meeting.verified()
  const status = () => !props.connected ? "Disconnected" : !props.meeting.verified() ? "Check status" : phase() === "listening" ? snapshot().speaking ? "Speaking" : "Live" : phase()
  const control = (action: "mute" | "unmute" | "interrupt" | "enable-speaking" | "disable-speaking") => !disabled() && void props.meeting.act({ operation: "meeting.control", input: { action } })
  const problem = () => props.meeting.readError() || textOf(snapshot().reason) || props.meeting.error()
  const mode = () => participation.find(item => item.value === textOf(snapshot().mode))?.label ?? "Unknown mode"
  const audio = () => snapshot().muted ? "Muted" : !snapshot().speakingEnabled ? "Speech off" : snapshot().speaking ? "Speaking" : "Speech enabled"
  const latency = () => snapshot().latencyMs === undefined ? "No latency measured" : `${snapshot().latencyMs} ms`

  onMount(() => {
    const visibility = () => setVisible(!document.hidden)
    document.addEventListener("visibilitychange", visibility)
    onCleanup(() => document.removeEventListener("visibilitychange", visibility))
  })
  const connection = createMemo(() => props.connected ? props.generation : undefined)
  createEffect(on([connection, visible, trigger, phase, props.meeting.pending, retry], () => {
    if (!props.connected || props.meeting.pending() || !visible() && !trigger()) return
    let cancelled = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const refresh = async () => {
      await props.meeting.refresh(!!trigger())
      if (!cancelled && visible() && (live() || phase() === "leaving") && !props.meeting.readError()) timer = setTimeout(refresh, 2000)
    }
    void refresh()
    if (trigger() && phase() === "ready") {
      setConfigured(false)
      void props.meeting.capabilities({ ...room().scope, generation: props.generation }, room().workspaceID).then(result => {
        if (cancelled) return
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
      <Show when={live()}>
        <button type="button" class="button button--secondary button--small" aria-disabled={disabled()} onClick={() => control(snapshot().muted ? "unmute" : "mute")}>{snapshot().muted ? "Unmute" : "Mute"}</button>
        <button type="button" class="button button--secondary button--small" aria-disabled={disabled()} onClick={() => control("interrupt")}>Interrupt speech</button>
      </Show>
      <Show when={live() || phase() === "ready"}><button type="button" class="button button--secondary button--small" disabled={!props.connected || props.meeting.pending()} onClick={() => void props.meeting.act({ operation: "meeting.leave" })}>Leave</button></Show>
    </div>
    <Show when={trigger()}>{opener => <Modal label="Meeting details" class="overlay--dialog meeting" returnFocus={opener()} onClose={() => setTrigger(undefined)}>
      <div class="meeting-body">
        <div class="meeting-actions"><strong role="status">{status()}</strong><span>{[textOf(snapshot().liveProvider), textOf(snapshot().liveModel), textOf(snapshot().liveProfile), textOf(snapshot().voice)].filter(value => value && validLabel(value)).join(" · ")}</span>
          <button type="button" class="button button--secondary button--small" autofocus disabled={!props.connected || props.meeting.pending()} onClick={() => setRetry(value => value + 1)}><Icon name="refresh" size={16} />Refresh</button>
        </div>
        <Show when={textOf(snapshot().title)}><strong>{textOf(snapshot().title)}</strong></Show>
        <p class="meeting-meta">{mode()} · {audio()}<br />Latency: {latency()} · Dropped audio: {String(snapshot().droppedAudioMs)} ms</p>
        <p class="field__hint">Mute stops playback, not cloud capture. Leave to stop capture. Meeting notes don’t start work.</p>
        <Show when={problem()}><p class="field__error" role="alert">{problem()}</p></Show>
        <Show when={phase() === "denied"}><p role="status">Admission denied. Your private Session is still available. Start a new meeting to request admission again.</p></Show>
        <Show when={phase() === "ready"}>
          <MeetingJoinFields value={join()} change={setJoin} disabled={!configured() || disabled()} />
          <Show when={issue()}><p role="status">{issue()}</p></Show>
          <button type="button" class="button button--primary" aria-label="Join meeting" disabled={!configured() || disabled() || !validJoin(join())} onClick={() => void props.meeting.act({ operation: "meeting.join", input: join() })}>Join meeting</button>
        </Show>
        <Show when={live()}>
          <Picker label="Participation" options={participation} value={textOf(snapshot().mode) ?? ""} disabled={!props.connected || !props.meeting.verified()} change={mode => !disabled() && void props.meeting.act({ operation: "meeting.control", input: { action: "mode", mode } })} />
          <label class="switch"><input type="checkbox" role="switch" checked={snapshot().speakingEnabled} aria-disabled={disabled()} onChange={event => {
            event.currentTarget.checked = snapshot().speakingEnabled
            control(snapshot().speakingEnabled ? "disable-speaking" : "enable-speaking")
          }} />Enable speech</label>
          <div class="meeting-actions">
            <button type="button" class="button button--secondary" aria-disabled={disabled()} onClick={() => control(snapshot().muted ? "unmute" : "mute")}>{snapshot().muted ? "Unmute" : "Mute"}</button>
            <button type="button" class="button button--secondary" aria-disabled={disabled()} onClick={() => control("interrupt")}>Interrupt speech</button>
          </div>
        </Show>
        <Speech drafts={drafts} meeting={props.meeting} snapshot={snapshot()} disabled={disabled()} generation={connection()} />
        <PrivateWork drafts={drafts} meeting={props.meeting} snapshot={snapshot()} activity={props.activity} disabled={disabled()} />
        <Show when={room().notes || snapshot().partialTranscript} fallback={<p role="status">{props.meeting.readError() ? "Notes unavailable" : "Loading meeting notes…"}</p>}>
          <MeetingNotes notes={room().notes} partial={textOf(snapshot().partialTranscript)} />
        </Show>
      </div>
    </Modal>}</Show>
  </div>
}
