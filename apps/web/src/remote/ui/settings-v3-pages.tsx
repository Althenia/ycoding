import { createMutation } from "@tanstack/solid-query"
import { createEffect, createSignal, For, onCleanup, Show } from "solid-js"
import { pwaInstall } from "../../pwa/install"
import { InstallPWAButton } from "../../pwa/install-button"
import { chosenMachineGone } from "../preferences"
import { catalogKey, type CatalogTarget } from "../catalog"
import { useRemote } from "../context"
import { keepAwakeBatteryCaution, keepAwakeView } from "../keep-awake"
import { dotsClient } from "../dots"
import { describeOutcome } from "../outcome"
import { keepAwakeState, remoteKeys } from "../queries"
import { createRemoteQuery } from "../query"
import type { PaletteModelBinding } from "./command-palette-model"
import { effortLabel, modelSelection, orderedVariants, variantsForModel } from "./composer-logic"
import { navigateWorkspace } from "./composer-shortcuts"
import { ModelControl } from "./model-control"
import { formatQuotaInterval } from "./quota-interval"
import { useAgentSettings, type AgentSettings } from "./agent-settings"
import { AccountSettings, AppNotes, DeviceSettings, LatencySettings, MachineSettings } from "./settings"
import { SegmentedControl, SettingsGroup, SettingsLink, SettingsMore, SettingsRow, SettingsValue } from "./settings-rows"
import { summarizeConnection } from "../view-model"
import { SwitchControl } from "./switch-control"

type RegisterReset = (handler: (() => void) | undefined) => void
type CatalogProps = {
  readonly target?: CatalogTarget
  readonly binding?: PaletteModelBinding
  readonly connect: (target: CatalogTarget, returnFocus: HTMLElement) => void
}

function useCatalog(target: () => CatalogTarget | undefined) {
  const remote = useRemote()
  const catalog = () => {
    const current = target()
    return current && remote.state().catalogs[catalogKey(current)]
  }
  createEffect(() => {
    const current = target()
    if (current && !catalog()) void remote.store.loadCatalog(current)
  })
  return catalog
}

export function ModelsPage(props: CatalogProps) {
  const remote = useRemote()
  const catalog = useCatalog(() => props.target)
  const models = () => catalog()?.status === "ready" ? catalog()!.models : []
  const selected = () => props.binding && modelSelection(models(), props.binding.selected()).model
  const option = () => models().find((item) => item.providerID === selected()?.providerID && item.id === selected()?.id)
  const efforts = () => orderedVariants(variantsForModel(option(), selected()?.profile))
  const profiles = () => option()?.profiles ?? []
  const choose = (patch: { readonly variant?: string; readonly profile?: string }) => {
    const current = selected()
    if (!current) return
    const profile = "profile" in patch ? patch.profile : current.profile
    const variant = "variant" in patch ? patch.variant : current.variant
    props.binding?.choose({
      providerID: current.providerID,
      id: current.id,
      ...(profile === undefined ? {} : { profile }),
      ...(variant !== undefined && variantsForModel(option(), profile).includes(variant) ? { variant } : {}),
    })
  }
  return <>
    <SettingsGroup id="models-conversation-heading" title="Conversation">
      <SettingsRow label="Default model" hint="Independent of the selected voice.">
        <Show when={props.binding} fallback={<button type="button" class="button preferences__select-action" onClick={() => navigateWorkspace(77)}>Choose a model</button>}>
          {(binding) => <ModelControl models={models()} selected={binding().selected()} recent={binding().recent()} selectionKey={binding().key} rememberedVariant={binding().rememberedVariant} onChange={binding().choose} />}
        </Show>
      </SettingsRow>
      <SettingsRow label="Reasoning" hint="Choose an effort for the active model.">
        <Show when={efforts().length > 0} fallback={<SettingsValue>{option() ? "Not offered by this model" : "Choose a model first"}</SettingsValue>}>
          <SegmentedControl label="Reasoning" value={selected()?.variant ?? ""} options={efforts().map((value) => ({ value, label: effortLabel(value) }))} onChange={(variant) => choose({ variant })} />
        </Show>
      </SettingsRow>
      <SettingsRow label="Provider profile" hint="Use this profile for new requests.">
        <Show when={profiles().length > 0} fallback={<SettingsValue>{option() ? "Provider default" : "Choose a model first"}</SettingsValue>}>
          <select aria-label="Provider profile" value={selected()?.profile ?? ""} onChange={(event) => choose({ profile: event.currentTarget.value || undefined })}>
            <Show when={option()?.enabled !== false}><option value="">Provider default</option></Show>
            <For each={profiles()}>{(profile) => <option value={profile.name} selected={selected()?.profile === profile.name}>{profile.name}</option>}</For>
          </select>
        </Show>
      </SettingsRow>
    </SettingsGroup>
    <SettingsGroup id="models-usage-heading" title="Usage">
      <SettingsRow label="Refresh provider quotas" hint="Set provider_usage.refresh_interval_seconds in the machine’s global configuration.">
        <SettingsValue>{formatQuotaInterval(300)} by default</SettingsValue>
      </SettingsRow>
      <SettingsLink label="Usage & limits" hint="Inspect spend and provider quotas." onOpen={() => navigateWorkspace(129)} />
    </SettingsGroup>
    <Show when={props.target} fallback={<SettingsGroup id="models-workspace-heading" title="Workspace"><SettingsLink label="Choose a workspace" hint="Load the models this machine offers." onOpen={() => navigateWorkspace(81)} /></SettingsGroup>}>
      {(target) => <SettingsMore summary="More" open={catalog()?.status === "error"}>
        <Show when={catalog()?.status === "ready"} fallback={<p role="status" class="preferences__notice">{catalog()?.status === "loading" ? "Loading catalog…" : "The catalog is unavailable."} <button type="button" class="button" disabled={catalog()?.status === "loading"} onClick={() => void remote.store.loadCatalog(target(), { refresh: true })}>Refresh catalog</button></p>}>
          <For each={Array.from(new Set(models().map((model) => model.providerID)))}>{(provider) => <SettingsRow label={provider}><SettingsValue>{models().filter((model) => model.providerID === provider).length} models</SettingsValue></SettingsRow>}</For>
          <SettingsRow label="Connect provider" hint="Add or manage provider credentials for this machine."><button type="button" class="button preferences__select-action" onClick={(event) => props.connect(target(), event.currentTarget)}>Connect provider</button></SettingsRow>
        </Show>
      </SettingsMore>}
    </Show>
  </>
}

export function ControlPage(props: { readonly openPrivacy: (source: HTMLElement) => void }) {
  return <>
    <SettingsGroup id="control-pill-heading" title="Control pill">
      <SettingsRow label="Pill position" hint="Drag or recenter it in the YCoding Mac app."><SettingsValue>Not reported by this machine</SettingsValue></SettingsRow>
      <SettingsRow label="Pause when I take over" hint="Stop automated input when you start typing."><SettingsValue>Always on</SettingsValue></SettingsRow>
      <SettingsRow label="Screen highlights" hint="Show where YCoding is working. Change it in the YCoding Mac app."><SettingsValue>Setting not reported</SettingsValue></SettingsRow>
      <SettingsRow label="Stop immediately"><kbd>Esc</kbd></SettingsRow>
    </SettingsGroup>
    <SettingsGroup id="control-mac-heading" title="On this Mac">
      <SettingsLink label="System access" hint="Accessibility, screen capture and microphone." onOpen={props.openPrivacy} />
      <SettingsLink label="Open Live Control" hint="Open the Live Control surface and screen overlays." onOpen={() => navigateWorkspace(43)} />
    </SettingsGroup>
  </>
}

export function backendName(runtime: AgentSettings["runtime"] | undefined, machine: string) {
  if (runtime === "shared") return `Shared with other apps on ${machine}`
  return runtime === "private" ? "Its own" : "Not reported by this machine"
}

export function MachinePage(props: { readonly phoneLayout: boolean; readonly recovery: boolean; readonly openDevices: (source: HTMLElement) => void }) {
  const remote = useRemote()
  const state = () => remote.state()
  const reachable = () => state().activeDeviceID !== undefined && state().transport.kind === "open" && state().connection.kind === "connected"
  const keepAwake = createRemoteQuery(remote.store.queryClient, () => remote.queries.keepAwake(remote.scope(), reachable()))
  const setKeepAwake = createMutation(() => remote.queries.keepAwakeMutation(remote.scope()))
  const awake = () => keepAwakeView({ keepAwake: keepAwakeState(keepAwake()), reachable: reachable() })
  const machines = () => state().devices.filter((device) => device.status === "active" || device.id === state().activeDeviceID)
  const agentSettings = useAgentSettings()
  const active = () => state().devices.find((device) => device.id === state().activeDeviceID)
  const machineName = () => { const device = active(); return device ? remote.deviceName(device) : "that machine" }
  const machineNotice = () => {
    if (active() && !active()!.online) return "This machine is offline. YCoding keeps your choice and does not switch machines."
    return !active() && state().notice === chosenMachineGone ? chosenMachineGone : "Which paired machine’s running backend this browser uses."
  }
  return <>
    <SettingsGroup id="machine-connection-heading" title="Connection">
      <SettingsRow label="Active machine" hint={machineNotice()}>
        <select aria-label="Active machine" value={state().activeDeviceID ?? ""} disabled={machines().length === 0} onChange={(event) => {
          const next = event.currentTarget.value
          if (next && next !== state().activeDeviceID) remote.store.connect(next)
        }}>
          <Show when={!state().activeDeviceID}><option value="">Choose a machine</option></Show>
          <For each={machines()}>{(device) => <option value={device.id} selected={device.id === state().activeDeviceID} disabled={!device.online && device.id !== state().activeDeviceID}>{remote.deviceName(device)}{device.online ? "" : " · Offline"}</option>}</For>
        </select>
      </SettingsRow>
      <SettingsRow label="Backend" hint="Starting a dedicated backend is only possible in YCoding on that machine.">
        <SettingsValue>{backendName(reachable() ? agentSettings.status()?.runtime : undefined, machineName())}</SettingsValue>
      </SettingsRow>
      <SettingsRow label="Keep machine awake" hint={awake().checked ? keepAwakeBatteryCaution : awake().disabled ? awake().detail : "While this machine is connected."} hintID="machine-page-awake">
        <Show when={awake().retry}><button type="button" class="button button--small" aria-label="Retry Keep machine awake" onClick={() => void keepAwake().refetch()}>Retry</button></Show>
        <SwitchControl label="Keep machine awake" describedBy="machine-page-awake" checked={awake().checked} disabled={awake().disabled} onToggle={() => setKeepAwake.mutate(!awake().checked)} />
      </SettingsRow>
    </SettingsGroup>
    <SettingsGroup id="machine-remote-heading" title="Remote & pairing">
      <SettingsRow label="Remote access" hint="Manage access from your other devices. Turn it on or off in YCoding on that machine.">
        <SettingsValue>{reachable() ? "On" : "Not connected"}</SettingsValue>
      </SettingsRow>
      <SettingsLink label="Paired devices" hint="Registered devices and account details." onOpen={props.openDevices} />
    </SettingsGroup>
    <SettingsMore summary="More" open={props.recovery}>
      <MachineSettings phoneLayout={props.phoneLayout} recovery={props.recovery} compact />
    </SettingsMore>
  </>
}

export function useIntegrationSwitches() {
  const remote = useRemote()
  const scope = () => remote.state().activeDeviceID !== undefined && remote.state().transport.kind === "open" ? remote.scope() : undefined
  const [saving, setSaving] = createSignal(false)
  const [failure, setFailure] = createSignal<string>()
  const read = (value: unknown) => {
    const data = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
    const plugins = typeof data === "object" && data !== null ? Reflect.get(data, "plugins") : undefined
    const mcpServers = typeof data === "object" && data !== null ? Reflect.get(data, "mcpServers") : undefined
    if (typeof plugins !== "boolean" || typeof mcpServers !== "boolean") throw new Error("The machine returned invalid integration switches.")
    return { plugins, mcpServers }
  }
  const query = createRemoteQuery(remote.store.queryClient, () => {
    const owner = scope()
    return {
      queryKey: ["remote", "integration-switches", owner] as const,
      enabled: owner !== undefined,
      retry: false,
      queryFn: async ({ signal }: { signal: AbortSignal }) => {
        const outcome = await remote.store.link.request(owner!, "integration.switches.get", { signal })
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Integrations"))
        return read(outcome.value)
      },
    }
  })
  const status = () => scope() ? query().data : undefined
  const save = async (input: { readonly plugins?: boolean; readonly mcpServers?: boolean }) => {
    const owner = scope()
    if (!owner || saving()) return false
    setSaving(true)
    setFailure(undefined)
    const outcome = await remote.store.link.request(owner, "integration.switches.set", { input })
    if (outcome.status !== "ok") setFailure(describeOutcome(outcome, "Integrations"))
    await query().refetch()
    setSaving(false)
    return outcome.status === "ok"
  }
  return { status, reading: () => query().isFetching, save, saving, failure }
}

function IntegrationSwitches() {
  const { status, save, saving, failure } = useIntegrationSwitches()
  const row = (key: "plugins" | "mcpServers", label: string, hint: string) => (
    <SettingsRow label={label} hint={failure() ?? hint}>
      <Show when={status()} fallback={<SettingsValue>State not reported</SettingsValue>}>
        {(current) => <SwitchControl label={label} checked={current()[key]} disabled={saving()} onToggle={() => void save({ [key]: !current()[key] })} />}
      </Show>
    </SettingsRow>
  )
  return <>
    {row("plugins", "Plugins", "Expose tools from enabled plugins.")}
    {row("mcpServers", "MCP servers", "Allow configured servers in the workspace.")}
  </>
}

export function DotsSwitch(props: { readonly label?: string; readonly hint?: string }) {
  const remote = useRemote()
  const scope = () => remote.state().activeDeviceID !== undefined && remote.state().transport.kind === "open" ? remote.scope() : undefined
  const query = createRemoteQuery(remote.store.queryClient, () => {
    const owner = scope()
    return { queryKey: owner ? remoteKeys.dots(owner) : ["remote", "dots", "idle"] as const, enabled: owner !== undefined, retry: false, queryFn: ({ signal }: { signal: AbortSignal }) => dotsClient(remote.store.link, owner!).get(signal) }
  })
  const status = () => scope() ? query().data : undefined
  const [saving, setSaving] = createSignal(false)
  const [failure, setFailure] = createSignal<string>()
  const toggle = async () => {
    const owner = scope()
    const current = status()
    if (!owner || !current || saving()) return
    setSaving(true)
    setFailure(undefined)
    const outcome = await dotsClient(remote.store.link, owner).set(!current.access.enabled, current.access.revision)
    if (outcome.status !== "ok") setFailure(describeOutcome(outcome, "Dots connection"))
    await query().refetch()
    setSaving(false)
  }
  const hint = () => failure() ?? (query().isError ? query().error?.message : undefined) ?? props.hint ?? "Show personal assistants in the workspace."
  return (
    <SettingsRow label={props.label ?? "Dots"} hint={hint()} hintID="integrations-dots-status">
      <Show when={status()} fallback={<SettingsValue>State not reported</SettingsValue>}>
        {(current) => <SwitchControl label={props.label ?? "Dots"} describedBy="integrations-dots-status" checked={current().access.enabled} disabled={saving()} onToggle={() => void toggle()} />}
      </Show>
    </SettingsRow>
  )
}

export function IntegrationsPage(props: { readonly target?: CatalogTarget; readonly dots: (returnFocus: HTMLElement) => void; readonly openPrivacy: (source: HTMLElement) => void }) {
  const catalog = useCatalog(() => props.target)
  return <>
    <SettingsGroup id="integrations-connections-heading" title="Connections">
      <IntegrationSwitches />
      <DotsSwitch />
      <SettingsLink label="Dots connection" hint="Manage personal assistants for this machine." onOpen={props.dots} />
    </SettingsGroup>
    <SettingsGroup id="integrations-browser-heading" title="Browser">
      <SettingsRow label="Browser profile" hint="Chosen on the machine each time browser control starts.">
        <SettingsValue>Chosen at each start</SettingsValue>
      </SettingsRow>
      <SettingsLink label="Saved permissions" hint="Review access on this device." onOpen={props.openPrivacy} />
    </SettingsGroup>
    <Show when={props.target} fallback={<SettingsGroup id="integrations-workspace-heading" title="Workspace"><SettingsLink label="Choose a workspace" hint="Load the integrations this machine offers." onOpen={() => navigateWorkspace(81)} /></SettingsGroup>}>
      <SettingsMore summary="More">
        <For each={catalog()?.status === "ready" ? catalog()!.resources : []} fallback={<p class="preferences__notice" role="status">{catalog()?.status === "ready" ? "No resources advertised by this workspace." : catalog()?.status === "loading" ? "Loading catalog…" : "The catalog is unavailable."}</p>}>{(resource) => <p class="preferences__row">{resource.name}</p>}</For>
      </SettingsMore>
    </Show>
  </>
}

export function DiagnosticsPage(props: { readonly openMachine: (source: HTMLElement) => void; readonly openPrivacy: (source: HTMLElement) => void; readonly registerReset: RegisterReset }) {
  const remote = useRemote()
  const [details, setDetails] = createSignal(false)
  const reachable = () => remote.state().activeDeviceID !== undefined && remote.state().transport.kind === "open"
  const update = createRemoteQuery(remote.store.queryClient, () => remote.queries.machineUpdate(remote.scope(), reachable()))
  const updates = () => {
    const state = reachable() ? update().data : undefined
    if (state?.read !== "ready") return "State not reported"
    if (state.status.available) return `${state.status.available} available`
    return state.status.lastCheckedAt === undefined ? "Not recorded" : `Checked ${new Date(state.status.lastCheckedAt).toLocaleString()}`
  }
  createEffect(() => props.registerReset(details() ? () => setDetails(false) : undefined))
  onCleanup(() => props.registerReset(undefined))
  return <>
    <SettingsGroup id="system-application-heading" title="Application">
      <SettingsRow label="App mode"><SettingsValue><span role="status">{pwaInstall.isInstalled() ? "Installed app" : "Browser"}</span></SettingsValue></SettingsRow>
      <Show when={pwaInstall.canInstall()}>
        <SettingsRow label="Install"><SettingsValue><InstallPWAButton /></SettingsValue></SettingsRow>
      </Show>
      <SettingsRow label="Check for updates" hint="YCoding on the enrolled machine looks for releases."><SettingsValue>{updates()}</SettingsValue></SettingsRow>
      <SettingsLink label="Machine status" hint="Your connection and background runtime." onOpen={props.openMachine} />
    </SettingsGroup>
    <SettingsGroup id="system-diagnostics-heading" title="Diagnostics">
      <SettingsRow label="Show connection details" hint="Display transport and monitoring status.">
        <SwitchControl label="Show connection details" checked={details()} onToggle={() => setDetails(!details())} />
      </SettingsRow>
      <Show when={details()}>
        <SettingsRow label="Machine connection"><SettingsValue>{summarizeConnection(remote.state().connection).label}</SettingsValue></SettingsRow>
      </Show>
      <SettingsLink label="Privacy & permissions" hint="Manage storage of diagnostic data." onOpen={props.openPrivacy} />
    </SettingsGroup>
    <Show when={details()}><LatencySettings /></Show>
    <SettingsMore summary="More">
      <AppNotes />
    </SettingsMore>
  </>
}

export function AccountPage(props: { readonly expanded: boolean; readonly openMachine: (source: HTMLElement) => void }) {
  const remote = useRemote()
  const state = () => remote.state()
  const registered = () => state().devices.filter((device) => device.status === "active")
  return <>
    <SettingsGroup id="account-personal-heading" title="Personal">
      <SettingsRow label="Profile" hint="The account this browser is signed in with."><SettingsValue>{state().owner?.id ?? "Not signed in"}</SettingsValue></SettingsRow>
      <SettingsRow label="Registered devices"><SettingsValue>{state().owner ? registered().length : "Unknown"}</SettingsValue></SettingsRow>
    </SettingsGroup>
    <SettingsGroup id="account-devices-heading" title="Devices">
      <For each={registered()}>{(device) => <SettingsRow label={remote.deviceName(device)} hint={device.id === state().activeDeviceID ? "Selected machine" : "Paired device"}><SettingsValue>{device.online ? "Online" : "Offline"}</SettingsValue></SettingsRow>}</For>
      <SettingsLink label="Machine & pairing" hint="Choose which machine to use." onOpen={props.openMachine} />
    </SettingsGroup>
    <SettingsMore summary="More" open={props.expanded || !state().owner}>
      <AccountSettings />
      <DeviceSettings />
    </SettingsMore>
  </>
}
