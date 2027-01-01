import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"
import { appUpdate } from "../../../../pwa/update"
import { createSteerField, heldStopGeneration, interactionControlVisible, interactionMachineLabel, interactionTaskLabel, interactionViewLabel, macAccessRecovery, macCapabilityRows, steerLimit } from "../../../interaction-control"
import { voiceGate, voiceReadiness } from "../../../voice-preference"
import { accessCapabilities, missingInteractionAccess, type AccessReportState } from "../../access-capabilities"
import { InteractionControl, InteractionPreview } from "../../interaction-control"
import { browserTargetSummary } from "../../management-pages-model"
import { missingCapabilityKeys, readCapabilityMap } from "../../shell-model"
import { createDocumentVisibility } from "../../visibility"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import type { PhoneDesk } from "../desk"
import { NeedChat, useDetail } from "./shared"

function useControl(detail: Pick<ReturnType<typeof useDetail>, "remote" | "state" | "session" | "current" | "scope">) {
  const store = detail.remote.store
  const visible = createDocumentVisibility()
  const view = createMemo(() => detail.session() ? detail.state().interaction : undefined)
  const status = () => view()?.status
  const source = createMemo(() => {
    const scope = detail.remote.scope()
    const owner = detail.state().owner?.id
    const sessionID = detail.session()?.id
    if (!scope || !owner || !sessionID || !detail.current() || !visible()) return undefined
    return { ...scope, owner, sessionID }
  }, undefined, { equals: (a, b) => a?.owner === b?.owner && a?.sessionID === b?.sessionID && a?.deviceID === b?.deviceID && a?.generation === b?.generation })
  const active = () => {
    const target = status()
    return target && typeof target !== "string" && (target.state === "active" || target.state === "paused") ? target : undefined
  }
  const platform = () => {
    const target = status()
    return target && typeof target !== "string" && "platform" in target ? target.platform : undefined
  }
  const [report, setReport] = createSignal(readCapabilityMap(undefined))
  const [phase, setPhase] = createSignal<AccessReportState>("idle")
  const access = accessCapabilities(source, setReport, setPhase)
  const refreshAccess = () => { if (source()) void access.refresh(store.link.request) }
  const refresh = () => {
    if (!source()) return
    refreshAccess()
    store.refreshInteraction()
  }
  createEffect(on(source, selected => {
    access.clear()
    if (selected) void access.refresh(store.link.request)
    if (!selected) store.revealInteraction(false)
  }))
  onCleanup(() => { access.clear(); store.revealInteraction(false) })
  const missing = createMemo(() => missingInteractionAccess(missingCapabilityKeys(report().capabilities), platform()))
  const recovery = () => macAccessRecovery(status() ?? "checking", missing())
  const scope = () => ({ sessionID: detail.session()?.id })
  const device = () => detail.state().devices.find(item => item.id === detail.state().activeDeviceID)
  const name = () => report().machine ?? (device() && detail.remote.deviceName(device()!))
  const summary = createMemo(() => browserTargetSummary(view(), detail.state().transport.kind))
  return { ...detail, store, view, status, source, active, platform, report, phase, refresh, refreshAccess, missing, recovery, target: scope, name, summary }
}

export function PhoneInteraction(props: { readonly desk: PhoneDesk }) {
  const desk = props.desk
  const nav = desk.nav
  const store = desk.store
  const interaction = desk.remote.select(state => state.interaction)
  const shown = createMemo(() => {
    const session = desk.session()
    if (!session || session.archived || session.removed || !["focus", "board", "timeline"].includes(nav.page().id)) return undefined
    return interactionControlVisible(interaction()) ? interaction() : undefined
  })
  return <Show when={shown()}>{view => {
    const control = useControl({ remote: desk.remote, state: desk.state, session: desk.session, current: desk.verified, scope: desk.scope })
    const covered = () => !!nav.sheet() || nav.directory[0]()
    return <InteractionControl view={view()} inlinePreview phone={{ covered: covered() }} machine={control.name() ?? desk.props.machine}
      missingCapabilities={control.missing()} onRefreshAccess={control.refreshAccess} onRefresh={store.refreshInteraction}
      onReveal={store.revealInteraction} onPause={store.pauseInteraction} onResume={store.resumeInteraction}
      onStopAction={store.stopInteractionAction} onStop={store.stopInteraction} onSteer={store.steerInteraction}
      onSpeak={generation => {
        if (control.source() && control.active()?.generation === generation) nav.go("voice", control.target())
      }}/>
  }}</Show>
}

type Controls = ReturnType<typeof useControl>
type Page = { phone: PhoneProps; control: Controls }

function Steer(props: Page & { generation: string }) {
  const control = props.control
  const [words, setWords] = createSignal("")
  const matches = () => !!control.source() && control.active()?.generation === props.generation
  const field = createSteerField({
    current: () => matches() && !control.recovery() ? { generation: props.generation, scope: JSON.stringify([control.scope(), props.generation]) } : undefined,
    send: control.store.steerInteraction,
    show: setWords,
  })
  onCleanup(appUpdate.holdWhile(() => !!words().trim()))
  const voiceIssue = () => voiceGate(voiceReadiness())
  return <>
    <Show when={!control.recovery()}>
      <label class="phone__field">Correction<textarea maxlength={steerLimit} placeholder="Add an instruction…" value={words()} onInput={event => field.input(event.currentTarget.value)}/></label>
      <PhoneButton disabled={!matches() || !words().trim() || !!control.view()?.busy} onClick={() => void field.submit()}>Send correction</PhoneButton>
      <PhoneRow title={voiceIssue() ? "Voice disabled" : "Voice conversation"} detail={voiceIssue()} icon="microphone" onClick={() => props.phone.go(voiceIssue() ? "setvoice" : "voice", control.target())}/>
    </Show>
    <PhoneRow title="Stop action" value="Keep control" icon="stop" tone="warning" disabled={!matches() || control.view()?.busy === "stop" || control.view()?.busy === "stop_action"} onClick={() => {
      if (matches()) control.store.stopInteractionAction(props.generation)
    }}/>
  </>
}

function Access(props: Page) {
  const control = props.control
  const chrome = () => props.phone.id === "chrome"
  const rows = createMemo(() => macCapabilityRows(control.report().capabilities, { macControl: !chrome(), chrome: true, voice: !chrome() }))
  return <>
    <PhoneSection title={control.name() ?? "Machine access"} action="Recheck" onClick={control.refresh}/>
    <For each={rows()}>{row => <PhoneRow title={row.label} detail={row.detail} value={row.status === "unknown" && control.phase() !== "checking" ? "Access unknown" : row.statusLabel} valueTone={row.status === "granted" ? "success" : "muted"} icon={row.key === "microphone" ? "microphone" : "shield"}/>}</For>
    <Show when={control.phase() === "failed"}><PhoneNotice error>Access could not be read. Check the machine, then recheck.</PhoneNotice></Show>
    <Show when={control.phase() === "idle"}><NeedChat phone={props.phone} reason="Open a connected chat to check its machine’s access."/></Show>
    <p class="pd-prose">{chrome() ? "Choose the intended Chrome profile on the computer, open the YCoding extension there and pair it with the local app. Select and approve the exact tab on that computer." : "Grant Accessibility and Screen Recording on the Mac in System Settings → Privacy & Security. A browser tab needs approval in its own Chrome profile."}</p>
  </>
}

function TargetActions(props: Page) {
  const control = props.control
  const view = control.view
  const shown = () => control.status()
  const current = () => control.active()
  const grant = () => view() && heldStopGeneration(view()!)
  const live = () => current()?.state === "active"
  const task = () => interactionTaskLabel(shown() ?? "checking")
  const machine = () => interactionMachineLabel(shown() ?? "checking", control.name())
  const stop = (revision: string) => {
    if (!control.current() || revision !== grant()) return
    props.phone.go("stop", { ...control.target(), itemID: "control", revision })
  }
  return <>
    <PhoneNotice>{interactionViewLabel(shown() ?? "checking")}</PhoneNotice>
    <Show when={machine()}>{name => <p class="pd-detail">{name()}</p>}</Show>
    <Show when={task()}>{text => <article class="pd-fact"><strong>Current action</strong>{text()}</article>}</Show>
    <Show when={current()?.task?.anchor}>{anchor => <PhoneRow title="Open linked message" icon="chat" onClick={() => props.phone.openSession(control.session()!.id, anchor().messageID)}/>}</Show>
    <Show when={control.recovery()}>{reason => <PhoneNotice error>{reason().label}. Check the computer and recheck access. The last action won’t replay.</PhoneNotice>}</Show>
    <Show when={current()?.generation} keyed>{generation => <>
      <Show when={live()} fallback={<>
        <PhoneNotice>Finish the requested step on the computer and switch away from the target before resuming.</PhoneNotice>
        <PhoneRow title="Resume control" icon="play" disabled={!control.source() || !!view()?.busy || !!control.recovery()} onClick={() => {
          if (current()?.state === "paused" && current()?.generation === generation && !control.recovery()) control.store.resumeInteraction(generation)
        }}/>
      </>}>
        <Show when={current()?.control}><PhoneRow title={props.phone.id === "browser" ? "Pause browser" : "Pause control"} icon="hand" disabled={!control.source() || view()?.busy === "stop" || view()?.busy === "pause"} onClick={() => {
          if (current()?.generation === generation && live()) control.store.pauseInteraction(generation)
        }}/></Show>
        <PhoneRow title={view()?.revealed ? "Hide preview" : "Show preview"} icon="monitor" disabled={!control.source() || !!view()?.busy || !!control.recovery()} onClick={() => {
          if (current()?.generation === generation && live()) control.store.revealInteraction(!view()?.revealed)
        }}/>
        <Show when={view()?.revealed && control.source() && !control.recovery()}><div class="pd-embed"><InteractionPreview view={view()!}/></div></Show>
      </Show>
      <Show when={current()?.control !== undefined}><Steer {...props} generation={generation}/></Show>
    </>}</Show>
    <Show when={grant()} keyed>{generation => <PhoneRow title="Stop control" value="Review" icon="stop" tone="danger" disabled={view()?.busy === "stop" || !control.current()} onClick={() => stop(generation)}/>}</Show>
    <Show when={!grant() && current() === undefined}><PhoneNotice>Request a window or tab from a local Session. Only the computer can grant access.</PhoneNotice></Show>
    <Show when={view()?.notice}>{notice => <PhoneNotice error>{notice()}</PhoneNotice>}</Show>
    <PhoneRow title="Refresh status" icon="refresh" disabled={!control.source() || control.phase() === "checking"} onClick={control.refresh}/>
  </>
}

export function Control(props: PhoneProps) {
  const control = useControl(useDetail(props))
  const page = { phone: props, control }
  return <div aria-busy={control.phase() === "checking"}><Switch fallback={<>
    <PhoneRow title="Surface" value={control.platform() === "macos" ? "Mac window" : control.platform() === "chrome" ? "Browser" : "Choose"} icon="monitor" onClick={() => props.go(control.platform() === "macos" ? "setcontrol" : "browser", control.target())}/>
    <Show when={control.session()} fallback={<NeedChat phone={props} reason="Open the chat that owns the window or tab to inspect its grant."/>}><TargetActions {...page}/></Show>
    <PhoneRow title="Permissions" icon="shield" onClick={() => props.go("setprivacy", control.target())}/>
    <PhoneRow title="Live control settings" icon="settings" onClick={() => props.go("setcontrol", control.target())}/>
  </>}>
    <Match when={props.id === "browser"}>
      <PhoneRow title="Current tab" value={control.summary().label} icon="globe" onClick={() => props.go("control", control.target())}/>
      <p class="pd-prose">{control.summary().detail}</p>
      <Show when={control.summary().platform === "chrome"}><TargetActions {...page}/></Show>
      <PhoneRow title="Connect Chrome" icon="plug" value="Choose" onClick={() => props.go("chrome", control.target())}/>
      <PhoneRow title="Isolated browser" icon="shield" value={control.summary().entry === "isolated" ? control.summary().state : "Not selected"}/>
      <p class="pd-detail">Start an isolated target from a local Session on the connected computer. It uses separate browser data.</p>
      <Show when={!control.session()}><NeedChat phone={props}/></Show>
    </Match>
    <Match when={props.id === "chrome"}>
      <PhoneRow title="Profile" value="Choose on computer" icon="user"/>
      <Access {...page}/>
      <PhoneRow title="Open session" icon="globe" onClick={() => props.go("browser", control.target())}/>
    </Match>
    <Match when={props.id === "setcontrol"}>
      <PhoneRow title="Scope" value={control.platform() === "macos" ? "One window" : control.platform() === "chrome" ? "One tab" : "Per grant"} icon="shield"/>
      <PhoneRow title="Isolated browser" icon="globe" onClick={() => props.go("browser", control.target())}/>
      <PhoneRow title="Live control" icon="crosshair" onClick={() => props.go("control", control.target())}/>
      <p class="pd-prose">Disconnecting this phone does not confirm a stop. Use Stop control and check the grant on the machine.</p>
      <Access {...page}/>
    </Match>
  </Switch></div>
}
