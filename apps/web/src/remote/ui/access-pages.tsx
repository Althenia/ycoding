import { For, Show, createSignal } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { connectionStatusView } from "../ui/shell-model"
import { summarizeConnection } from "../view-model"
import { FocusScenery } from "./workspace-overview"
import { runtimeName, useAgentSettings, type AgentSettings } from "./agent-settings"
import "./access-pages.css"

export type StartMachine = { readonly id: string; readonly name: string; readonly online: boolean }

export function StartYCodingView(props: {
  readonly machines: readonly StartMachine[]
  readonly activeID?: string
  readonly loading: boolean
  readonly error?: string
  readonly connected: boolean
  readonly runtimeKind?: AgentSettings["runtime"]
  readonly onOpen: () => void
  readonly onSignIn: () => void
  readonly onSelect: (id: string) => void
  readonly onPair: () => void
}) {
  const [source, setSource] = createSignal<"device" | "remote">("remote")
  return <div class="access-start">
    <div class="focus-scenery">
      <FocusScenery />
      <div class="focus-scenery__copy">
        <span class="access-kicker">Welcome back</span>
        <p class="access-banner__title">Where are you working?</p>
      </div>
    </div>
    <div class="access-sources" role="group" aria-label="Source">
      <button type="button" aria-pressed={source() === "device"} onClick={() => setSource("device")}>This device</button>
      <button type="button" aria-pressed={source() === "remote"} onClick={() => setSource("remote")}>Remote</button>
    </div>
    <Show when={source() === "remote"} fallback={<div class="access-row">
      <Icon name="devices" size={18} />
      <span class="access-row__copy"><strong>This browser runs no YCoding runtime</strong><small>Pair this computer to work on it from here.</small></span>
      <button type="button" class="button button--secondary button--small" onClick={props.onPair}>Pair a device</button>
    </div>}>
      <Show when={props.error}>{(message) => <p class="settings__hint" role="alert">{message()}</p>}</Show>
      <Show when={!props.loading} fallback={<p class="settings__hint" role="status">Checking your machines…</p>}>
        <Show when={props.machines.length > 0} fallback={<div class="access-row">
          <Icon name="devices" size={18} />
          <span class="access-row__copy"><strong>No machine is paired yet.</strong></span>
          <button type="button" class="button button--secondary button--small" onClick={props.onPair}>Pair a device</button>
        </div>}>
          <ul class="access-machines" aria-label="Machines">
            <For each={props.machines}>{(machine) => <li><button type="button" class="access-row" aria-current={machine.id === props.activeID ? "true" : undefined} onClick={() => props.onSelect(machine.id)}>
              <Icon name="devices" size={18} />
              <span class="access-row__copy"><strong>{machine.name}</strong><small>Remote · {machine.online ? "Online" : "Offline"}{machine.id === props.activeID ? " · Selected" : ""}</small></span>
              <Icon name="chevron-right" size={16} />
            </button></li>}</For>
          </ul>
        </Show>
      </Show>
    </Show>
    <div class="access-row"><Icon name="settings" size={18} /><span class="access-row__copy"><strong>Runtime</strong></span><select class="input" aria-label="Runtime" disabled><option>{runtimeName(props.runtimeKind)}</option></select></div>
    <div class="project-actions">
      <button type="button" class="button button--primary" disabled={!props.connected} onClick={props.onOpen}><Icon name="arrow-right" size={16} />Open workspace</button>
      <button type="button" class="button button--secondary" onClick={props.onSignIn}>Sign in</button>
    </div>
  </div>
}

export function StartPage(props: { readonly onOpen: () => void; readonly onSignIn: () => void; readonly onPair: () => void; readonly onMachine: () => void }) {
  const remote = useRemote()
  const state = () => remote.state()
  const agentSettings = useAgentSettings()
  return <StartYCodingView
    runtimeKind={agentSettings.status()?.runtime}
    machines={state().devices.filter((device) => device.status === "active").map((device) => ({ id: device.id, name: remote.deviceName(device), online: device.online }))}
    activeID={state().activeDeviceID}
    loading={state().connection.kind === "loading"}
    error={state().connection.kind === "error" ? summarizeConnection(state().connection).detail : undefined}
    connected={state().connection.kind === "connected"}
    onOpen={props.onOpen}
    onSignIn={props.onSignIn}
    onPair={props.onPair}
    onSelect={(id) => {
      if (id === state().activeDeviceID || !state().devices.some((device) => device.id === id && device.online)) return props.onMachine()
      remote.store.connect(id)
    }}
  />
}

export function RecoveryView(props: {
  readonly state: "interrupted" | "connecting" | "connected"
  readonly detail?: string
  readonly draft: boolean
  readonly pending: number
  readonly canReconnect: boolean
  readonly onReconnect: () => void
  readonly onClose: () => void
}) {
  return <section class="access-card" data-connection-recovery role="status">
    <img src="/brand/ycoding-mark.svg" alt="" width="40" height="40" />
    <h2>{props.state === "connected" ? "Connection active" : props.state === "connecting" ? "Reconnecting" : "Connection interrupted"}</h2>
    <Show when={props.state !== "connected"} fallback={<p>Nothing needs recovery.</p>}>
      <Show when={props.draft}><p>Your draft is kept in this tab while it stays open.</p></Show>
      <Show when={props.pending > 0}><p>{props.pending === 1 ? "1 action is" : `${props.pending} actions are`} waiting for a receipt. Check the Session before retrying.</p></Show>
      <Show when={props.detail}><p class="settings__hint">{props.detail}</p></Show>
    </Show>
    <Show when={props.state !== "connected" && props.canReconnect}><button type="button" class="button button--primary" onClick={props.onReconnect}>Reconnect</button></Show>
    <button type="button" class="button button--ghost" onClick={props.onClose}>{props.state === "connected" ? "Back" : "Cancel"}</button>
  </section>
}

export function RecoveryPage(props: { readonly onClose: () => void }) {
  const remote = useRemote()
  const state = () => remote.state()
  const status = () => connectionStatusView({
    connection: state().connection,
    transportKind: state().transport.kind,
    activeDeviceID: state().activeDeviceID,
    advertised: state().advertised.length,
    lastRelayDrop: state().lastRelayDrop,
  })
  return <RecoveryView
    state={status() === undefined ? "connected" : state().connection.kind === "connecting" ? "connecting" : "interrupted"}
    detail={status()?.body}
    draft={Boolean(state().activeSessionID && state().drafts[state().activeSessionID!]?.trim())}
    pending={state().mutations.filter((item) => item.sessionID === state().activeSessionID && item.state !== "failed").length}
    canReconnect={Boolean(status()?.showReconnect && state().activeDeviceID)}
    onReconnect={() => { const device = state().activeDeviceID; if (device) remote.store.connect(device) }}
    onClose={props.onClose}
  />
}
