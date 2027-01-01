import { batch, createMemo, createSignal, createUniqueId, For, Match, onCleanup, onMount, Show, Switch, type JSX } from "solid-js"
import { useTheme } from "../../../../theme/theme-store"
import { Modal } from "../../../../ui/modal"
import { parseUnifiedPatch } from "../../../file-change-diff"
import { contextWindowDisplay, toolElapsed, transcriptPartVisible, type AssistantPart, type RemoteMessageView } from "../../../projection"
import { cueLevels, renderCue } from "../../../voice-audition"
import { describeMotionState } from "../../component-states-model"
import { summarizeToolGroup } from "../../tool-grouping"
import { isSafeWorkspacePath } from "../../workspace-files"
import { destination, destinations, type PhoneProps } from "../contract"
import { PhoneButton, PhoneIcon, PhoneInk, PhoneMark, PhoneNotice, PhoneRing, PhoneRow, PhoneSection, PhoneVista, type PhoneTone } from "../controls"
import { DiffCode } from "./changes"
import { Confirm, dateLabel, DraftField, Pick, Search, SignalPlot, SwitchRow, useDetail } from "./shared"

const collections = ["buttons", "inputs", "recovery", "overlays", "composers", "motion", "blocks", "charts"] as const

function Sample(props: { title: string; children: JSX.Element; tone?: PhoneTone; primary?: boolean }) {
  const id = createUniqueId()
  return <section class="pd-specimen" aria-labelledby={id} data-tone={props.tone} data-solid={props.primary || undefined}>
    <h2 id={id}><PhoneInk text={props.title}/></h2>
    <div class="pd-control">{props.children}</div>
  </section>
}

function Buttons() {
  const [status, setStatus] = createSignal("")
  const [dismissed, setDismissed] = createSignal(false)
  const [retry, setRetry] = createSignal(false)
  const reset = () => batch(() => { setDismissed(false); setRetry(false); setStatus("Example reset.") })
  return <>
    <Sample title="Primary action" primary><PhoneButton onClick={() => { setDismissed(false); setStatus("Changes applied to this example.") }}><PhoneInk text="Apply changes"/></PhoneButton></Sample>
    <Sample title="Secondary action"><PhoneButton tone="secondary" onClick={reset}><PhoneInk text="Cancel"/></PhoneButton></Sample>
    <Sample title="Destructive action" tone="danger"><PhoneButton tone="danger" onClick={() => { setDismissed(true); setStatus("Example cleared. No chat was changed.") }}><PhoneInk text="Delete permanently"/></PhoneButton></Sample>
    <Sample title="Success" tone="success"><PhoneNotice><PhoneInk text={dismissed() ? "Cleared" : "Saved"}/></PhoneNotice></Sample>
    <Sample title="Waiting" tone="warning"><PhoneNotice><PhoneInk text="Waiting for approval"/></PhoneNotice></Sample>
    <Sample title="Disabled" tone="muted"><PhoneButton disabled tone="secondary"><PhoneInk text="Offline"/></PhoneButton></Sample>
    <Sample title="Error" tone={retry() ? "success" : "danger"}><PhoneButton tone="secondary" onClick={() => { setRetry(value => !value); setStatus(retry() ? "Retry selected for this example." : "Error state restored.") }}><PhoneInk text={retry() ? "Reset" : "Retry"}/></PhoneButton></Sample>
    <Show when={status()}><PhoneNotice>{status()}</PhoneNotice></Show>
  </>
}

const targets = [{ id: "local", label: "Local" }, { id: "remote", label: "Remote" }] as const

function Inputs() {
  const [text, edit] = createSignal("")
  const [query, find] = createSignal("")
  const [target, choose] = createSignal<"local" | "remote">("local")
  const [enabled, setEnabled] = createSignal(true)
  const [role, setRole] = createSignal<"primary" | "subagent">("primary")
  const [checked, setChecked] = createSignal<readonly string[]>(["Tests"])
  const [folder, setFolder] = createSignal("")
  const matches = createMemo(() => destinations.filter(item => item.title.toLowerCase().includes(query().trim().toLowerCase())))
  const valid = () => isSafeWorkspacePath(folder().trim())
  return <>
    <Sample title="Text field"><label class="phone__field"><input maxlength={120} aria-label="Title" placeholder="Session title" value={text()} onInput={event => edit(event.currentTarget.value)}/></label></Sample>
    <Sample title="Search" tone="info"><Search label="Find a screen" value={query()} onChange={find}/></Sample>
    <Show when={query().trim()}><PhoneNotice>{matches().length ? `${matches().length} results · ${matches().slice(0, 3).map(item => item.title).join(", ")}` : "No matching screens"}</PhoneNotice></Show>
    <Sample title="Single selection" tone="accent"><Pick title="Environment" value={target()} options={targets} onChange={choose}/></Sample>
    <Sample title="Multi-select" tone="success"><div class="pd-checks"><For each={["Tests", "Fixtures"]}>{choice =>
      <button type="button" role="checkbox" aria-checked={checked().includes(choice)} onClick={() => setChecked(items => items.includes(choice) ? items.filter(item => item !== choice) : [...items, choice])}><PhoneIcon name={checked().includes(choice) ? "check" : "plus"} size={16}/>{choice}</button>
    }</For></div></Sample>
    <Sample title="Switch" tone="accent"><SwitchRow title="Notifications" value={enabled()} onChange={setEnabled}/></Sample>
    <Sample title="Dropdown"><Pick title="Role" value={role()} options={[{ id: "primary", label: "Primary" }, { id: "subagent", label: "Subagent" }]} onChange={setRole}/></Sample>
    <Sample title="Validation" tone={valid() ? "success" : "danger"}><label class="phone__field"><input aria-label="Folder" aria-invalid={!valid()} aria-describedby="phone-folder-hint" placeholder="Choose a folder" value={folder()} maxlength={255} onInput={event => setFolder(event.currentTarget.value)}/></label></Sample>
    <p class="pd-detail" id="phone-folder-hint" role="status">{valid() ? "Valid relative path" : "Enter a folder inside the workspace."}</p>
  </>
}

function Recovery() {
  const [interrupted, stop] = createSignal(true)
  const [offline, disconnect] = createSignal(true)
  return <>
    <Sample title="Initial load" tone="muted"><PhoneNotice><PhoneInk text="Loading conversation…"/></PhoneNotice></Sample>
    <Sample title="Empty"><PhoneNotice><PhoneInk text="No matching files"/></PhoneNotice></Sample>
    <Sample title="Pending" tone="info"><PhoneNotice><PhoneInk text="Waiting for a reply"/></PhoneNotice></Sample>
    <Sample title="Stale" tone="warning"><PhoneNotice><PhoneInk text="Last known state"/></PhoneNotice></Sample>
    <Sample title="Interrupted" tone={interrupted() ? "danger" : "success"}><PhoneRow title={interrupted() ? "Stopped" : "Resumed"} value={interrupted() ? "Resume" : "Reset"} onClick={() => stop(previous => !previous)}/></Sample>
    <Sample title="Offline" tone={offline() ? "accent" : "success"}><PhoneRow title={offline() ? "Offline · Draft saved" : "Draft restored"} value={offline() ? "Retry" : "Reset"} onClick={() => disconnect(previous => !previous)}/></Sample>
    <Sample title="Restored" tone="success"><PhoneNotice><PhoneInk text="Up to date"/></PhoneNotice></Sample>
  </>
}

const panels = [
  { title: "Command search", action: "Browse screens", tone: "accent" },
  { title: "Decision", action: "Edit request", tone: "warning" },
  { title: "Confirm", action: "Review deletion", tone: "danger" },
  { title: "Form", action: "Choose test target", tone: "info" },
  { title: "Context", action: "Context window", tone: "tool" },
  { title: "Image", action: "Image preview", tone: "success" },
] as const

type Panel = { kind: (typeof panels)[number]["title"]; trigger: HTMLElement }

function ExamplesDialog(props: { panel: Panel; phone: PhoneProps; result: (text: string) => void; done: () => void }) {
  const detail = useDetail(props.phone)
  const [query, search] = createSignal("")
  const [target, select] = createSignal<"local" | "remote">("local")
  const [zoom, resize] = createSignal(false)
  const context = createMemo(() => contextWindowDisplay(detail.view(), detail.view()?.model ?? detail.session()?.model))
  const matches = createMemo(() => destinations.filter(item => item.title.toLowerCase().includes(query().toLowerCase())))
  let close: (() => void) | undefined
  const complete = (text: string) => { props.result(text); close?.() }
  const label = `${props.panel.kind} example`
  let host: HTMLDivElement | undefined
  onMount(() => {
    const dialog = host?.querySelector("dialog")
    if (!dialog) return
    let start: { id: number; x: number; y: number } | undefined
    const sheet = dialog.querySelector<HTMLElement>(".overlay__surface")
    const cancel = () => { start = undefined; sheet?.style.removeProperty("translate") }
    const begin = (event: TouchEvent) => {
      event.stopPropagation()
      cancel()
      const point = event.touches[0]
      if (document.getSelection()?.isCollapsed === false || !point || event.touches.length !== 1 || !(event.target instanceof Element) || !event.target.closest(".overlay__head") || event.target.closest("button")) return
      start = { id: point.identifier, x: point.clientX, y: point.clientY }
    }
    const move = (event: TouchEvent) => {
      const origin = start
      const point = event.touches[0]
      if (!origin) return
      if (!point || point.identifier !== origin.id || event.touches.length !== 1 || document.getSelection()?.isCollapsed === false) return cancel()
      const travel = point.clientY - origin.y
      const across = Math.abs(point.clientX - origin.x)
      if (Math.abs(travel) + across < 7) return
      if (travel <= across) return cancel()
      if (event.cancelable) event.preventDefault()
      if (sheet && !matchMedia("(prefers-reduced-motion: reduce)").matches && !document.documentElement.matches('[data-motion="off"], [data-animations="off"]')) sheet.style.translate = `0 ${travel}px`
    }
    const end = (event: TouchEvent) => {
      event.stopPropagation()
      const point = event.changedTouches[0]
      const origin = start
      cancel()
      if (!origin || !point || event.touches.length || point.identifier !== origin.id || document.getSelection()?.isCollapsed === false) return
      const travel = point.clientY - origin.y
      if (travel > 64 && travel > Math.abs(point.clientX - origin.x)) {
        if (event.cancelable) event.preventDefault()
        close?.()
      }
    }
    const selection = () => { if (document.getSelection()?.isCollapsed === false) cancel() }
    dialog.addEventListener("touchstart", begin, true)
    dialog.addEventListener("touchmove", move, { passive: false })
    dialog.addEventListener("touchcancel", cancel, true)
    dialog.addEventListener("touchend", end, { capture: true, passive: false })
    document.addEventListener("selectionchange", selection)
    document.addEventListener("visibilitychange", cancel)
    onCleanup(() => {
      cancel()
      dialog.removeEventListener("touchstart", begin, true)
      dialog.removeEventListener("touchmove", move)
      dialog.removeEventListener("touchcancel", cancel, true)
      dialog.removeEventListener("touchend", end, true)
      document.removeEventListener("selectionchange", selection)
      document.removeEventListener("visibilitychange", cancel)
    })
  })
  return <div ref={host} data-native-pan>
    <Modal class="overlay--sheet phone-sheet pd-example-dialog" label={label} returnFocus={props.panel.trigger} onClose={props.done} requestClose={request => { close = request }}>
      <p class="pd-detail">Component reference only. Nothing is sent or saved.</p>
      <Switch>
        <Match when={props.panel.kind === "Command search"}>
          <Search label="Search screens" value={query()} onChange={search}/>
          <For each={matches().slice(0, 10)} fallback={<PhoneNotice>No matching screens</PhoneNotice>}>{item => <PhoneRow title={item.title} value="Select" onClick={() => complete(`Selected ${item.title}.`)}/>}</For>
          <Show when={matches().length > 10}><p class="pd-detail">Showing 10 of {matches().length}. Narrow your search.</p></Show>
        </Match>
        <Match when={props.panel.kind === "Decision"}>
          <PhoneRow title="Edit request" icon="shield" detail="Only this reference control"/>
          <PhoneButton tone="secondary" onClick={() => complete("Deny selected.")}>Deny</PhoneButton>
          <PhoneButton onClick={() => complete("Allow once selected.")}>Allow once</PhoneButton>
        </Match>
        <Match when={props.panel.kind === "Confirm"}>
          <Confirm title="Clear the example?" submit="Delete permanently" onCancel={() => close?.()} onConfirm={() => complete("Example cleared.")}>This affects only the local example, never a Session.</Confirm>
        </Match>
        <Match when={props.panel.kind === "Form"}>
          <Pick title="Test target" options={targets} value={target()} onChange={select}/>
          <PhoneButton onClick={() => complete(`Selected ${target()}.`)}>Submit answer</PhoneButton>
        </Match>
        <Match when={props.panel.kind === "Context"}>
          <Show when={context()} fallback={<PhoneNotice>No context measurement available.</PhoneNotice>}>{value => <section class="pd-context">
            <PhoneRing radius={43} value={Math.min(1, value().fraction)}/><div>{value().tokens}</div>
          </section>}</Show>
        </Match>
        <Match when={props.panel.kind === "Image"}>
          <button type="button" class="pd-image" aria-label="Zoom image" aria-pressed={zoom()} onClick={() => resize(value => !value)}><PhoneVista/></button>
          <PhoneRow title="Fit image" value={zoom() ? "Actual size" : "Fit"} icon="maximize" onClick={() => resize(value => !value)}/>
        </Match>
      </Switch>
    </Modal>
  </div>
}

function Overlays(props: PhoneProps) {
  const [opened, open] = createSignal<Panel>()
  const [result, setResult] = createSignal("")
  return <>
    <For each={panels}>{panel => <Sample title={panel.title} tone={panel.tone}>
      <PhoneRow title={panel.action} popup onClick={event => {
        if (!(event.currentTarget instanceof HTMLElement)) return
        setResult("")
        open({ kind: panel.title, trigger: event.currentTarget })
      }}/>
    </Sample>}</For>
    <Show when={opened()} keyed>{panel => <ExamplesDialog phone={props} panel={panel} result={setResult} done={() => open(undefined)}/>}</Show>
    <Show when={result()}><PhoneNotice>{result()}</PhoneNotice></Show>
  </>
}

function Composers() {
  const [idle, enter] = createSignal("")
  const [draft, edit] = createSignal("")
  const [file, attach] = createSignal(true)
  const [queued, queue] = createSignal(true)
  const [saved, keep] = createSignal("")
  const [message, report] = createSignal("")
  const submit = () => {
    const text = draft() || idle()
    if (!text.trim()) {
      report("Type a message in the example first.")
      return
    }
    keep(text)
    report(queued() ? "Queue selected. The example draft is still here." : "Steer selected. Nothing was sent.")
  }
  const restore = () => {
    if (!saved()) {
      submit()
      return
    }
    const prior = draft()
    edit(saved())
    keep(prior)
    report("Example draft restored.")
  }
  return <>
    <Sample title="Idle" tone="muted"><DraftField text={idle()} label="Message example" placeholder="Message YCoding…" limit={8192} update={enter}/></Sample>
    <Sample title="Editing"><DraftField text={draft()} label="Editing example" placeholder="Write a draft" limit={8192} update={edit}/></Sample>
    <Sample title="With file" tone="info"><PhoneRow title={file() ? "ycoding-mark.svg" : "Add YCoding mark"} value={file() ? "Remove" : "Add"} icon={file() ? "paperclip" : "plus"} onClick={() => attach(value => !value)}/></Sample>
    <Sample title="Queue" tone="tool"><SwitchRow title={queued() ? "Queued · Edit" : "Queue next message"} value={queued()} onChange={queue}/></Sample>
    <Sample title="Running" tone="accent"><PhoneButton tone="secondary" onClick={submit}><PhoneInk text="Send guidance"/></PhoneButton></Sample>
    <Sample title="Failure" tone="danger"><PhoneRow title="Retry" value="Keep draft" onClick={submit}/></Sample>
    <Sample title="Draft saved" tone="success"><PhoneRow title={saved() ? "Restore draft" : "Save draft"} value={saved() ? "Restore" : "Save"} onClick={restore}/></Sample>
    <Show when={file()}><div class="pd-attachment"><PhoneMark/>ycoding-mark.svg</div></Show>
    <Show when={message()}><PhoneNotice>{message()}</PhoneNotice></Show>
  </>
}

function Motion(props: PhoneProps) {
  const detail = useDetail(props)
  const theme = useTheme()
  const preference = matchMedia("(prefers-reduced-motion: reduce)")
  const [reduced, setReduced] = createSignal(preference.matches)
  const [selected, choose] = createSignal(true)
  const [expanded, expand] = createSignal(false)
  const sync = () => setReduced(preference.matches)
  preference.addEventListener("change", sync)
  onCleanup(() => preference.removeEventListener("change", sync))
  const label = () => describeMotionState({ prefersReducedMotion: reduced(), datasetMotion: theme.animations() }).motionLabel
  return <>
    <Sample title="Title"><PhoneSection title={detail.session()?.title ?? "Session title"}/></Sample>
    <Sample title="Secondary" tone="muted"><PhoneNotice>{detail.view()?.updatedAt ? dateLabel(detail.view()?.updatedAt) : "Connection status"}</PhoneNotice></Sample>
    <Sample title="Active" tone="accent"><SwitchRow title="Selected item" value={selected()} onChange={choose}/></Sample>
    <Sample title="Complete" tone="success"><PhoneRow title="Confirmed result" icon="check" tone="success"/></Sample>
    <Sample title="Metadata" tone="info"><PhoneRow title={expanded() ? "Hide details" : "Show details"} icon="code" tone="info" onClick={() => expand(value => !value)}/></Sample>
    <Show when={expanded()}><p class="pd-detail">{theme.resolved()} · {theme.resolvedScheme()} · {label()}</p></Show>
    <Sample title="Reduced motion" tone="tool"><PhoneRow title="Still indicator" icon="run" tone="tool"/></Sample>
    <p class="pd-detail">{label()}</p>
  </>
}

type Tool = Extract<AssistantPart, { kind: "tool" }>
const stamp = (value?: number) => value === undefined ? "" : ` · ${new Date(value).toLocaleTimeString(undefined, { timeStyle: "short" })}`
const toolsIn = (messages: readonly RemoteMessageView[]) => messages.flatMap(row => row.kind === "assistant" ? row.parts.filter((part): part is Tool => part.kind === "tool" && transcriptPartVisible(part)) : []).slice(-24)

function Blocks(props: PhoneProps) {
  const detail = useDetail(props)
  const messages = createMemo(() => detail.view()?.messages.slice(-48) ?? [])
  const user = () => messages().findLast(item => item.kind === "user")
  const reply = () => messages().findLast(item => item.kind === "assistant")
  const tools = createMemo(() => toolsIn(messages()))
  const group = createMemo(() => tools().length ? summarizeToolGroup(tools()).status : "Tool calls")
  const patch = createMemo(() => detail.view()?.capturedChanges?.findLast(row => row.files.some(file => !file.unavailable && file.diff)))
  const line = createMemo(() => {
    const text = patch()?.files.find(chunk => !chunk.unavailable && chunk.diff)?.diff
    return text && text.length < 64 * 1024 ? parseUnifiedPatch(text)?.unified.find(row => row.kind === "added" || row.kind === "removed") : undefined
  })
  const [expanded, toggle] = createSignal(false)
  const [source, select] = createSignal(false)
  return <>
    <Sample title="User" tone="info"><PhoneRow title={`You${stamp(user()?.created)}`} icon="chat" tone="info"/></Sample>
    <Sample title="Reply" tone="accent"><div class="pd-attachment"><PhoneMark/><strong>YCoding{stamp(reply()?.created)}</strong></div></Sample>
    <Sample title="Tool group" tone="tool"><PhoneRow title={group()} icon="code" tone="tool" value={expanded() ? "Hide" : "View"} onClick={() => toggle(value => !value)}/></Sample>
    <Show when={expanded()}><For each={tools()} fallback={<PhoneNotice>No recorded calls in the loaded messages.</PhoneNotice>}>{item => <PhoneRow title={item.name} value={item.status}/>}</For></Show>
    <Sample title="Change" tone="success">
      <Show when={line()} fallback={<PhoneRow title="Added and removed lines" icon="diff" tone="success"/>}>{item => <DiffCode line={item()} language={patch()?.path.split(".").at(-1) ?? ""}/>}</Show>
    </Sample>
    <Sample title="Citation" tone="tool"><PhoneRow title={patch()?.path ?? "Source reference"} value={source() ? "Hide" : "Inspect"} onClick={() => select(value => !value)}/></Sample>
    <Show when={source()}><p class="pd-detail">{patch() ? `${patch()!.path} · ${patch()!.placementMessageID}` : "A citation names its original file and message."}</p></Show>
    <Sample title="Agent" tone="note"><PhoneRow title={detail.session()?.agent ?? "Agent message"} icon="team" tone="note"/></Sample>
    <Sample title="Failure" tone="danger"><PhoneNotice error>Command failed</PhoneNotice></Sample>
  </>
}

function Charts(props: PhoneProps) {
  const detail = useDetail(props)
  const context = createMemo(() => contextWindowDisplay(detail.view(), detail.view()?.model ?? detail.session()?.model))
  const [bars, setBars] = createSignal<readonly number[]>([])
  const [cue, select] = createSignal<"glass" | "felt">("glass")
  const [unavailable, fail] = createSignal(false)
  const [span, setSpan] = createSignal<"8" | "24">("8")
  const entries = createMemo(() => toolsIn(detail.view()?.messages.slice(-48) ?? []).filter(row => row.completed !== undefined).slice(-Number(span())))
  const times = createMemo(() => entries().map(toolElapsed))
  const ranges = createMemo(() => detail.view()?.contextHistory?.filter(item => item.used !== undefined && !item.compaction).slice(-Number(span())) ?? [])
  let current = 0
  const render = async (kind: "glass" | "felt") => {
    const id = ++current
    select(kind)
    setBars([])
    fail(false)
    if (typeof OfflineAudioContext === "undefined") {
      fail(true)
      return
    }
    const values = await Promise.resolve().then(() => renderCue(kind, "done")).then(buffer => cueLevels(buffer, 18), () => undefined)
    if (id !== current) return
    if (values) setBars(values)
    else fail(true)
  }
  onMount(() => { void render(cue()) })
  onCleanup(() => { current++ })
  const tree = () => {
    const session = detail.session()
    if (!session) return "Chat → worker → shell"
    return [session.parentID ? "Parent" : undefined, session.title].filter(Boolean).join(" / ")
  }
  const [open, show] = createSignal(false)
  return <>
    <Sample title="Budget" tone="info"><div class="pd-graph"><span>{context() ? `${context()!.usedPercent}% used` : "No budget reported"}</span><SignalPlot label="Recorded token use" values={ranges().map(row => row.used)} empty="No sample"/></div></Sample>
    <Sample title="Waveform" tone="note"><button type="button" class="pd-graph" aria-label="Change notification cue waveform" aria-busy={!unavailable() && !bars().length} onClick={() => void render(cue() === "glass" ? "felt" : "glass")}><span>{cue() === "glass" ? "Glass" : "Felt"} cue</span><SignalPlot wave label="Measured cue amplitude" values={bars()} empty={unavailable() ? "No cue audio" : "Reading…"}/></button></Sample>
    <Sample title="Event line" tone="success"><div class="pd-graph"><span>{times().length ? "Tool time · ms" : "Tool time"}</span><SignalPlot label="Recorded tool duration in milliseconds" values={times()} empty="No sample"/></div></Sample>
    <Sample title="Work tree" tone="tool"><PhoneRow title={tree()} icon="git-branch" tone="tool" value={open() ? "Hide" : "View"} onClick={() => show(value => !value)}/></Sample>
    <Show when={open()}><p class="pd-prose">{detail.session() ? tree() : "A Session can have workers and shell commands. Each belongs to the Session that started it."}</p></Show>
    <Sample title="Offline" tone="muted"><SignalPlot label="Missing samples" values={[]} empty="No sample"/></Sample>
    <Sample title="Time range"><Pick title="Recent events" value={span()} options={[{ id: "8", label: "Last 8" }, { id: "24", label: "Last 24" }]} onChange={setSpan}/></Sample>
    <Show when={entries().length}><p class="pd-detail">{dateLabel(entries()[0]?.started)} – {dateLabel(entries().at(-1)?.completed)}</p></Show>
    <p class="pd-detail">The waveform comes from the notification cue. No microphone or speaker is active here.</p>
  </>
}

export function Reference(props: PhoneProps) {
  if (props.id === "components") return <>
    <p class="pd-prose">Reusable controls. Changes stay in the example.</p>
    <For each={collections}>{(id, index) => <PhoneRow title={destination(id)!.title} value={String(index() + 1).padStart(2, "0")} icon="file" onClick={() => props.go(id)}/>}</For>
  </>
  return <section class="pd-reference" aria-label="Component reference" data-collection={props.id}>
    <Switch>
      <Match when={props.id === "buttons"}><Buttons/></Match>
      <Match when={props.id === "inputs"}><Inputs/></Match>
      <Match when={props.id === "recovery"}><Recovery/></Match>
      <Match when={props.id === "overlays"}><Overlays {...props}/></Match>
      <Match when={props.id === "composers"}><Composers/></Match>
      <Match when={props.id === "motion"}><Motion {...props}/></Match>
      <Match when={props.id === "blocks"}><Blocks {...props}/></Match>
      <Match when={props.id === "charts"}><Charts {...props}/></Match>
    </Switch>
    <p class="pd-detail">Component reference · Changes stay on this page.</p>
    <PhoneRow title="Component library" icon="layers" onClick={() => props.go("components")}/>
  </section>
}
