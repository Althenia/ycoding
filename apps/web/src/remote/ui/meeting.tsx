import { For, Show, createEffect, createMemo, createResource, createSignal, on, onCleanup, onMount } from "solid-js"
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

function Picker(props: { label: string; value: string; options: readonly Choice[]; change: (value: string) => void; disabled?: boolean }) {
  return <label class="field"><span class="field__label">{props.label}</span>
    <select class="select" aria-label={props.label} disabled={props.disabled} onChange={event => props.change(event.currentTarget.value)}>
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
    <p class="field__hint">When addressed is the default. Active lets the participant respond without being addressed when speech is enabled.</p>
    <label class="switch"><input type="checkbox" role="switch" checked={props.value.speaking_enabled} disabled={props.disabled} onChange={event => props.change({ ...props.value, speaking_enabled: event.currentTarget.checked })} />Enable speech for this participant.</label>
  </>
}

export function MeetingSetupForm(props: Desk & { catalog?: CatalogView; capabilities: MeetingCapabilities; onStart: (setup: MeetingSetup, agent: string, join?: Join) => void }) {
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
      ...(selected && { engineering_model: { id: selected.id, providerID: selected.providerID } }),
      ...(provider() && { live_provider: provider() }), ...(live().trim() && { live_model: live().trim() }),
      ...(profile().trim() && { live_profile: profile().trim() }), ...(voice().trim() && { voice: voice().trim() }),
    }, agent(), connect ? join() : undefined)
  }
  return <>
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
        <Picker label="Workspace" value={selected()} change={setSelected} disabled={props.meeting.pending()} options={[{ value: "", label: "Choose a workspace" }, ...props.workspaces]} />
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
  return <div class="meeting-notes">
    <h3>Transcript</h3>
    <div class="meeting-scroll" role="region" aria-label="Meeting transcript" tabindex="0">
      <For each={segments()} fallback={<p class="field__hint">No recorded segments.</p>}>{(id, index) => <p data-segment={id}>{textOf(props.notes?.segments[index()]?.text)}</p>}</For>
      <Show when={props.partial}><p class="field__hint">Live · {props.partial}</p></Show>
    </div>
    <h3>Summary</h3><p>{textOf(props.notes?.summary) ?? "No summary reported."}</p>
    <h3>Decisions & findings</h3>
    <For each={props.notes?.findings} fallback={<p>No findings reported.</p>}>{item => <p><strong>{textOf(item.status)}</strong> · {textOf(item.text)}</p>}</For>
    <h3>Proposed actions</h3>
    <For each={props.notes?.proposals} fallback={<p>No actions proposed.</p>}>{item => <p><strong>{textOf(item.status)}</strong> · {textOf(item.text)}</p>}</For>
    <Show when={props.notes?.plan}><h3>Plan</h3><p>{textOf(props.notes?.plan)}</p></Show>
  </div>
}

function Speech(props: Desk & { snapshot: MeetingSnapshot; disabled: boolean; generation?: number }) {
  const [draft, setDraft] = createSignal("")
  const [review, setReview] = createSignal("")
  createEffect(on([() => props.generation, () => textOf(props.snapshot.meetingId), () => phaseOf(props.snapshot)], () => setReview(""), { defer: true }))
  onCleanup(appUpdate.holdWhile(() => draft().trim() !== ""))
  const allowed = () => !props.disabled && canSpeak(props.snapshot)
  const speak = async () => {
    const text = review()
    if (!text || !allowed() || draft().trim() !== text) return
    setReview("")
    if (await props.meeting.act({ operation: "meeting.speak", input: { text, reviewed: true } }) && draft().trim() === text) setDraft("")
  }
  return <section class="meeting-speech" aria-label="Public speech">
    <label class="field"><span class="field__label">Public speech · for everyone in Google Meet</span>
      <textarea class="textarea" maxlength={2000} value={draft()} placeholder="Write only what you want to say aloud" onInput={event => { setReview(""); setDraft(event.currentTarget.value) }} />
    </label>
    <Show when={review()} fallback={<button type="button" class="button button--secondary" disabled={!allowed() || !draft().trim()} onClick={() => setReview(draft().trim())}>Review speech</button>}>
      <p class="meeting-review">{review()}</p>
      <p class="field__hint">The live voice may not repeat these exact words.</p>
      <button type="button" class="button button--primary" disabled={!allowed()} onClick={() => void speak()}>Speak</button>
    </Show>
  </section>
}

export function MeetingBar(props: Desk & { connected: boolean; generation: number }) {
  const room = () => props.meeting.room()!
  const snapshot = () => room().snapshot
  const phase = createMemo(() => phaseOf(snapshot()))
  const live = createMemo(() => inCall(phase()))
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>()
  const [join, setJoin] = createSignal(emptyJoin)
  const [visible, setVisible] = createSignal(typeof document !== "undefined" && !document.hidden)
  const [configured, setConfigured] = createSignal(false)
  const [issue, setIssue] = createSignal("")
  const disabled = () => props.meeting.pending() || !props.meeting.verified()
  const status = () => !props.connected ? "Disconnected" : !props.meeting.verified() ? "Check status" : phase() === "listening" ? snapshot().speaking ? "Speaking" : "Live" : phase()
  const control = (action: "mute" | "unmute" | "interrupt" | "enable-speaking" | "disable-speaking") => void props.meeting.act({ operation: "meeting.control", input: { action } })
  const problem = () => props.meeting.error() || props.meeting.readError() || textOf(snapshot().reason)
  onMount(() => {
    const visibility = () => setVisible(!document.hidden)
    document.addEventListener("visibilitychange", visibility)
    onCleanup(() => document.removeEventListener("visibilitychange", visibility))
  })
  const connection = createMemo(() => props.connected ? props.generation : undefined)
  createEffect(on([connection, visible, trigger, phase, props.meeting.pending], () => {
    if (!visible() || !props.connected || props.meeting.pending()) return
    let cancelled = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const refresh = async () => {
      await props.meeting.refresh(!!trigger())
      if (!cancelled && (live() || phase() === "leaving") && !props.meeting.readError()) timer = setTimeout(refresh, 2000)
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
    <button type="button" class="button button--ghost button--small" aria-haspopup="dialog" aria-label="Meeting details" onClick={event => setTrigger(event.currentTarget)}><Icon name="team" size={16} />Meeting</button>
    <span role="status" class="meeting-phase">{status()}</span><strong>Private chat</strong>
    <Show when={live()}>
      <button type="button" class="button button--secondary button--small" disabled={disabled()} onClick={() => control(snapshot().muted ? "unmute" : "mute")}>{snapshot().muted ? "Unmute" : "Mute"}</button>
      <button type="button" class="button button--secondary button--small" disabled={disabled()} onClick={() => control("interrupt")}>Interrupt speech</button>
    </Show>
    <Show when={live() || phase() === "ready"}><button type="button" class="button button--secondary button--small" disabled={!props.connected || props.meeting.pending()} onClick={() => void props.meeting.act({ operation: "meeting.leave" })}>Leave</button></Show>
    <Show when={problem()}><span class="meeting-problem" role="status">Check meeting details</span></Show>
    <Show when={trigger()}>{opener => <Modal label="Meeting details" class="overlay--dialog meeting" returnFocus={opener()} onClose={() => setTrigger(undefined)}>
      <div class="meeting-body">
        <div class="meeting-actions"><strong role="status">{status()}</strong><span>{[textOf(snapshot().liveProvider), textOf(snapshot().liveModel), textOf(snapshot().liveProfile), textOf(snapshot().voice)].filter(value => value && validLabel(value)).join(" · ")}</span>
          <button type="button" class="button button--secondary button--small" disabled={!props.connected || props.meeting.pending()} onClick={() => void props.meeting.refresh(true)}><Icon name="refresh" size={16} />Refresh</button>
        </div>
        <p class="field__hint">Chat and reviews stay in your private Session, even after you leave. Meeting notes don’t start work.</p>
        <Show when={problem()}><p class="field__error" role="alert">{problem()}</p></Show>
        <Show when={phase() === "ready"}>
          <MeetingJoinFields value={join()} change={setJoin} disabled={!configured() || disabled()} />
          <Show when={issue()}><p role="status">{issue()}</p></Show>
          <button type="button" class="button button--primary" aria-label="Join meeting" disabled={!configured() || disabled() || !validJoin(join())} onClick={() => void props.meeting.act({ operation: "meeting.join", input: join() })}>Join meeting</button>
        </Show>
        <Show when={live()}>
          <Picker label="Participation" options={participation} value={textOf(snapshot().mode) ?? ""} disabled={disabled()} change={mode => void props.meeting.act({ operation: "meeting.control", input: { action: "mode", mode } })} />
          <label class="switch"><input type="checkbox" role="switch" checked={snapshot().speakingEnabled} disabled={disabled()} onChange={() => control(snapshot().speakingEnabled ? "disable-speaking" : "enable-speaking")} />Enable speech</label>
          <Show when={snapshot().speakingEnabled}><Speech meeting={props.meeting} snapshot={snapshot()} disabled={disabled()} generation={connection()} /></Show>
          <button type="button" class="button button--secondary" disabled={disabled()} onClick={() => control("interrupt")}>Interrupt speech</button>
        </Show>
        <Show when={room().notes || snapshot().partialTranscript} fallback={<p role="status">{props.meeting.readError() ? "Notes unavailable" : "Loading meeting notes…"}</p>}>
          <MeetingNotes notes={room().notes} partial={textOf(snapshot().partialTranscript)} />
        </Show>
      </div>
    </Modal>}</Show>
  </div>
}
