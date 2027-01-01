import { createMutation } from "@tanstack/solid-query"
import { useStore } from "@tanstack/solid-store"
import { For, Index, Show, Suspense, createEffect, createMemo, createSignal, lazy, onCleanup, onMount, untrack, type JSX } from "solid-js"
import { deviceAliasLimit, type PendingEnrollment, type RemoteLatencySample } from "@ycoding-ai/remote"
import { Icon, type IconName } from "../../ui/icon"
import { CustomSelect } from "../../ui/custom-select"
import { Collapsible } from "../../ui/collapsible"
import { Modal } from "../../ui/modal"
import { pwaInstall } from "../../pwa/install"
import { InstallPWAButton } from "../../pwa/install-button"
import { useTheme } from "../../theme/theme-store"
import { normalizeSchemePreference, type ThemePreference } from "../../theme/theme"
import { SCHEMES, SCHEME_IDS } from "../../theme/schemes"
import { useRemote } from "../context"
import { connectionStatusView, readCapabilityMap } from "./shell-model"
import { macCapabilityRows } from "../interaction-control"
import { accessCapabilities } from "./access-capabilities"
import { isAllowedSettingsUrl } from "./interaction-control"
import { VoiceAudioPage, type VoicePageScreen } from "./voice-audio-page"
import { VoiceAudioSettingsSection } from "./voice-audio-settings-section"
import { readNotificationContent, writeNotificationContent, type NotificationContent } from "../alert"
import { filterSummary, pushFilterWire, readFilter } from "../coordination"
import { createRemoteQuery } from "../query"
import { keepAwakeBatteryCaution, keepAwakeView } from "../keep-awake"
import { keepAwakeState, usageRead } from "../queries"
import { createPushHttp, createRemoteHttp } from "../http"
import { browserPushPlatform, disablePush, enablePush, notificationPermission, onNotificationReturn, pushStatusView, savePushCategories, syncPushState, type PushPlatform, type PushStatus } from "../push"
import type { OfficeSettingsStore, WorkspacePresentation } from "../office/storage"
import type { OfficePreferences } from "../office/types"
import {
  accountReadState,
  accountSectionView,
  deviceAvailabilityView,
  enrollmentInstructions,
  summarizeConnection,
  type EnrollmentInstructions,
} from "../view-model"
import {
  announceContentChange,
  ATTENTION_SOUND_KEY,
  CONTENT_CHANGED_KEY,
  readAttentionSound,
  writeAttentionSound,
  type AttentionSound,
  NOTIFICATION_CATEGORIES,
  NOTIFICATION_CHANNELS,
  describeNotificationPermission,
  createNotificationPreferences,
  readNotificationPreferences,
  type AlertPreference,
  NOTIFICATION_STORAGE_KEY,
  DEFAULT_NOTIFICATION_PREFERENCES,
  pushCategoriesFor,
  type NotificationCategory,
  type NotificationChannel,
} from "../preferences"
import darkPreview from "../../../../../assets/appearance/dark.svg?url"
import lightPreview from "../../../../../assets/appearance/light.svg?url"
import systemPreview from "../../../../../assets/appearance/system.svg?url"
import { SettingsGroup, SettingsLink, SettingsMore, SettingsRow, SettingsValue } from "./settings-rows"
import { SwitchControl } from "./switch-control"
import "./settings.css"
import "./device-alias.css"

const themeOptions: readonly { readonly id: ThemePreference; readonly label: string; readonly preview: string }[] = [
  { id: "dark", label: "Dark", preview: darkPreview },
  { id: "light", label: "Light", preview: lightPreview },
  { id: "system", label: "System", preview: systemPreview },
]

const schemeOptions = SCHEME_IDS.map((id) => ({ value: id, label: SCHEMES[id].label }))

const monitoringTime = (label: string, value: number | undefined) => value === undefined ? "" : ` · ${label} ${new Date(value).toLocaleString()}`
const monitoringCounts = (entries: readonly (readonly [string, number | undefined])[]) => entries.flatMap((entry) =>
  entry[1] === undefined ? [] : [`${entry[0]}: ${entry[1]}`]).join(" · ")

const [machineAliasScope, setMachineAliasScope] = createSignal("")
const [machineAliasState, setMachineAliasState] = createSignal<{ readonly editing?: string; readonly drafts: Readonly<Record<string, string>> }>({ drafts: {} })

export function MachineSettings(props: {
  readonly phoneLayout: boolean
  readonly recovery?: boolean
  readonly compact?: boolean
  readonly filterQuery?: string
  readonly statusFilter?: "all" | "online" | "offline" | "revoked"
  readonly showRefresh?: boolean
}): JSX.Element {
  const [safetyOpen, setSafetyOpen] = createSignal(false)
  const [refreshing, setRefreshing] = createSignal(false)
  const remote = useRemote()
  const state = () => remote.state()
  const collapseSafety = () => props.phoneLayout || Boolean(props.compact)
  const showRefresh = () => props.showRefresh ?? Boolean(props.compact)
  const statusFilter = () => props.statusFilter ?? "all"
  const queryTerm = () => (props.filterQuery ?? "").trim().toLowerCase()
  const hasFilter = () => queryTerm().length > 0 || statusFilter() !== "all"
  const refreshMachines = async () => {
    if (refreshing()) return
    setRefreshing(true)
    await remote.store.load().finally(() => setRefreshing(false))
  }
  const scopeKey = () => `${state().owner?.id ?? ""}:${state().generation}`
  const syncedAliasState = () => machineAliasScope() === scopeKey() ? machineAliasState() : { drafts: {} }
  const editing = () => syncedAliasState().editing
  const draft = () => {
    const id = editing()
    return id === undefined ? "" : (syncedAliasState().drafts[id] ?? "")
  }
  const updateAliasDraft = (id: string, value: string) => {
    const next = syncedAliasState()
    setMachineAliasScope(scopeKey())
    setMachineAliasState({ editing: id, drafts: { ...next.drafts, [id]: value } })
  }
  const clearAliasDraft = (id?: string) => {
    const next = syncedAliasState()
    const drafts = { ...next.drafts }
    if (id !== undefined) delete drafts[id]
    setMachineAliasScope(scopeKey())
    setMachineAliasState({ editing: undefined, drafts })
  }
  createEffect(() => {
    const currentScope = scopeKey()
    if (machineAliasScope() !== "" && machineAliasScope() !== currentScope) {
      setMachineAliasScope(currentScope)
      setMachineAliasState({ drafts: {} })
    }
  })
  const [savingAlias, setSavingAlias] = createSignal(false)
  const [aliasError, setAliasError] = createSignal<string>()
  const machineIDs = createMemo(() => state().devices
    .filter((device) => {
      const mode = statusFilter()
      if (mode === "all") return device.status === "active" || device.id === state().activeDeviceID
      if (mode === "online") return device.status === "active" && device.online
      if (mode === "offline") return device.status === "active" && !device.online
      return device.status === "revoked"
    })
    .filter((device) => {
      const term = queryTerm()
      if (!term) return true
      return `${remote.deviceName(device)} ${device.name} ${device.id}`.toLowerCase().includes(term)
    })
    .map((device) => device.id))
  const reachable = () => state().activeDeviceID !== undefined && state().transport.kind === "open" && state().connection.kind === "connected"
  const keepAwake = createRemoteQuery(remote.store.queryClient, () => remote.queries.keepAwake(remote.scope(), reachable()))
  const monitoring = createRemoteQuery(remote.store.queryClient, () => remote.queries.monitoring(remote.scope(), reachable()))
  const monitor = () => usageRead(monitoring())
  const setKeepAwake = createMutation(() => remote.queries.keepAwakeMutation(remote.scope()))
  const awake = () => keepAwakeView({ keepAwake: keepAwakeState(keepAwake()), reachable: reachable() })
  const availability = () => deviceAvailabilityView(accountReadState({ connection: state().connection, owner: state().owner }), state().devices.length, {
    devices: state().devices.map((device) => ({ ...device, name: remote.deviceName(device) })), activeDeviceID: state().activeDeviceID, sessionCount: state().sessions.length,
    unreachable: state().connection.kind === "offline",
  })
  const selectedMachineName = () => {
    const device = state().devices.find((entry) => entry.id === state().activeDeviceID)
    return device === undefined ? summarizeConnection(state().connection).label : remote.deviceName(device)
  }
  const note = () => {
    const revoked = state().devices.filter((device) => device.status === "revoked").length
    const anyOnline = state().devices.some((device) => device.status === "active" && device.online)
    return [
      machineIDs().length > 0 && !anyOnline ? "No machines online." : undefined,
      revoked === 0 ? undefined : revoked === 1 ? "1 revoked machine is managed in Settings → Devices." : `${revoked} revoked machines are managed in Settings → Devices.`,
    ].filter((line) => line !== undefined).join(" ")
  }
  const startEditing = (id: string, current: string, item: Element | null) => {
    if (savingAlias()) return
    setAliasError(undefined)
    const saved = syncedAliasState().drafts[id]
    updateAliasDraft(id, saved ?? current)
    queueMicrotask(() => {
      const input = item?.querySelector<HTMLInputElement>(".machine-row__input")
      input?.focus()
      input?.select()
    })
  }
  const stopEditing = (item: Element | null, id?: string) => {
    if (savingAlias()) return
    clearAliasDraft(id ?? editing())
    setAliasError(undefined)
    queueMicrotask(() => item?.querySelector<HTMLButtonElement>(".machine-row__edit")?.focus())
  }
  const saveAlias = async (id: string, hostname: string, item: Element | null) => {
    if (savingAlias()) return
    setAliasError(undefined)
    setSavingAlias(true)
    const alias = draft().trim()
    const result = await remote.store.setDeviceAlias(id, alias === "" || alias === hostname ? null : alias)
    setSavingAlias(false)
    if (!result.ok) {
      setAliasError(`${result.message}. Refresh the account before retrying.`)
      return
    }
    stopEditing(item, id)
  }
  const connection = () => summarizeConnection(state().connection)
  const recovery = () => connectionStatusView({
    connection: state().connection,
    transportKind: state().transport.kind,
    activeDeviceID: state().activeDeviceID,
    advertised: state().advertised.length,
    lastRelayDrop: state().lastRelayDrop,
  })
  const pending = () => state().mutations.filter(item => item.sessionID === state().activeSessionID && item.state !== "failed")
  return <Section id="machine-settings" category="Machine" title="Machine">
    <div class="defs__row machine-selected">
      <span class="defs__key machine-selected__label" id="machine-selected-label">Selected machine</span>
      <span id="machine-selected-name" class="machine-selected__name" aria-labelledby="machine-selected-label">{selectedMachineName()}</span>
      <span class="machine-selected__status" data-tone={connection().tone}>{connection().label}<Show when={connection().tone === "online"}><Icon name="check" size={16} /></Show></span>
      <Show when={showRefresh()}>
        <button
          type="button"
          class="button button--secondary button--small machine-selected__refresh"
          aria-label="Refresh"
          disabled={refreshing()}
          aria-busy={refreshing()}
          onClick={() => void refreshMachines()}
        >
          <Icon name="refresh" size={14} />
          {refreshing() ? "Refreshing…" : "Refresh"}
        </button>
      </Show>
    </div>
    <Show when={props.recovery}>
      <div data-connection-recovery role="status">
        <p class="settings__hint">{recovery()?.body ?? "The connection is active."}</p>
        <Show when={pending().length}>
          <p class="settings__hint">{pending().length} pending in this Session. Check the Session for a receipt before retrying.</p>
        </Show>
        <Show when={recovery()?.showReconnect && state().activeDeviceID} keyed>{device =>
          <button type="button" class="button button--secondary" onClick={() => {
            if (recovery()?.showReconnect && state().activeDeviceID === device) remote.store.connect(device)
          }}>Reconnect</button>
        }</Show>
      </div>
    </Show>
    <p class="settings__hint machine-selected__hint">Choose an online machine to access its Sessions.</p>
    <Show when={machineIDs().length > 0} fallback={<p class="machine-row__empty field__hint" role="status">{hasFilter() ? "No devices match the current filter." : availability().placeholder}</p>}>
      <ul class="machine-row" role="list" aria-label="Machines">
        <For each={machineIDs()}>
          {(id) => {
            const device = () => state().devices.find((entry) => entry.id === id)
            return <li class="machine-row__item" data-device-id={id} data-editing={editing() === id ? "" : undefined} aria-current={state().activeDeviceID === id ? "true" : undefined}>
              <Show when={device()}>
                {(machine) => {
                  const name = () => remote.deviceName(machine())
                  const eligible = () => machine().status === "active" && machine().online
                  const current = () => state().activeDeviceID === id
                  const isEditing = () => editing() === id
                  const stateLabel = () => machine().status === "revoked" ? "Revoked" : machine().online ? "Online" : "Offline"
                  const connectLabel = () => current() && eligible() ? "Connected" : eligible() ? "Connect" : stateLabel()
                  return <>
                    <div class="machine-row__identity">
                      <Show when={isEditing()} fallback={<span class="machine-row__name" data-tooltip={machine().name} onDblClick={(event) => { if (machine().status === "active") startEditing(id, name(), event.currentTarget.closest("li")) }}>{name()}</span>}>
                        <form class="machine-row__form" aria-busy={savingAlias()} onSubmit={(event) => { event.preventDefault(); void saveAlias(id, machine().name, event.currentTarget.closest("li")) }}
                          onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); stopEditing(event.currentTarget.closest("li"), id) } }}>
                          <input class="input machine-row__input" aria-label={`Name for ${machine().name}`} aria-describedby="machine-row-scope" value={draft()} maxLength={deviceAliasLimit} disabled={savingAlias()}
                            onInput={(event) => updateAliasDraft(id, event.currentTarget.value)} />
                          <span class="machine-row__actions">
                            <button type="submit" class="button button--secondary machine-row__save" disabled={savingAlias()}>{savingAlias() ? "Saving…" : "Save"}</button>
                            <button type="button" class="button button--ghost machine-row__cancel" disabled={savingAlias()} onClick={(event) => stopEditing(event.currentTarget.closest("li"), id)}>Cancel</button>
                          </span>
                          <Show when={aliasError()}><span class="field__hint" role="alert">{aliasError()}</span></Show>
                        </form>
                      </Show>
                      <span class="machine-row__state"><span class={`status-dot status-dot--${eligible() ? "online" : "offline"}`} aria-hidden="true" />{stateLabel()}</span>
                    </div>
                    <Show when={!isEditing()}>
                      <button type="button" class="button button--ghost machine-row__edit" aria-label={`Edit name of ${name()}`} disabled={savingAlias() || machine().status === "revoked"}
                        onClick={(event) => startEditing(id, name(), event.currentTarget.closest("li"))}>
                        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 20h4L19 9a2.8 2.8 0 0 0-4-4L4 16z" /><path d="M13.5 6.5l4 4" /></svg>
                      </button>
                    </Show>
                    <button type="button" class="button button--secondary machine-row__connect" disabled={!eligible() || current() || editing() !== undefined}
                      aria-label={current() && eligible() ? `Connected to ${name()}` : eligible() ? `Connect to ${name()}` : `${name()} is ${stateLabel().toLowerCase()}`}
                      onClick={() => remote.store.connect(id)}>{connectLabel()}</button>
                  </>
                }}
              </Show>
            </li>
          }}
        </For>
      </ul>
    </Show>
    <Show when={note() !== ""}><p class="machine-row__note field__hint" role="status">{note()}</p></Show>
    <p id="machine-row-scope" class="machine-row__scope field__hint">Names are shared across your account's browsers.</p>
    <div class="defs__row machine-awake" aria-busy={awake().busy}>
      <div class="machine-awake__heading">
        <span class="defs__key" id="machine-awake-label">Keep machine awake</span>
        <label class="switch">
          <input type="checkbox" role="switch" aria-labelledby="machine-awake-label" aria-describedby={`machine-awake-status ${collapseSafety() ? "machine-awake-summary" : "machine-awake-caveat"}`}
            checked={awake().checked} disabled={awake().disabled}
            onChange={(event) => {
              setKeepAwake.mutate(event.currentTarget.checked)
              event.currentTarget.checked = awake().checked
            }} />
          <span>{awake().label}</span>
        </label>
        <Show when={awake().retry}>
          <button type="button" class="button button--secondary button--small" aria-label="Retry Keep machine awake"
            onClick={() => void keepAwake().refetch()}>Retry</button>
        </Show>
      </div>
      <p id="machine-awake-status" class="field__hint machine-awake__status" data-tone={awake().tone} role="status" aria-live="polite">{awake().detail}</p>
      <Show when={collapseSafety()}>
        <p id="machine-awake-summary" class="field__hint machine-awake__caveat">{keepAwakeBatteryCaution}</p>
        <button type="button" class="button button--ghost machine-awake__help" aria-expanded={safetyOpen()} aria-controls="machine-awake-safety"
          onClick={() => setSafetyOpen((open) => !open)}>
          Keep-awake safety details<Icon name="chevron-down" size={16} />
        </button>
      </Show>
      <Collapsible id="machine-awake-safety" open={!collapseSafety() || safetyOpen()}>
        <p id="machine-awake-caveat" class="field__hint machine-awake__caveat">{awake().caveat}</p>
      </Collapsible>
    </div>
    <div class="defs__row machine-monitoring">
      <h3 class="defs__key">Machine monitoring</h3>
      <div class="settings__disclosure">
        <p class="field__hint">Machine scope · Read-only operational observations</p>
        <button type="button" class="button button--secondary button--small" disabled={!reachable() || monitoring().fetchStatus === "fetching"} onClick={() => void monitoring().refetch()}>Refresh monitoring</button>
        <section class="machine-monitoring__report" aria-label="Monitoring report" tabindex={0}>
          <p class="field__hint" role="status">
            {!reachable() ? "Monitoring is unavailable while the machine is disconnected." : monitor().status === "unsupported" ? "Monitoring is unsupported. Update YCoding on the machine." : monitor().status === "error" ? monitor().message : monitor().status === "loading" || monitor().status === "idle" ? "Checking monitoring…" : "Monitoring loaded."}
          </p>
          <Show when={reachable() && monitor().data}>
            {(data) => <>
              <h4 class="defs__key">Live</h4>
              <p class="field__hint">{data().live.state} · Observed {new Date(data().live.observedAtMs).toLocaleString()}</p>
              <Show when={data().tasks}>{(tasks) => <>
                <h4 class="defs__key">Managed tasks · {tasks().availability}</h4>
                <Show when={tasks().availability !== "unavailable"}>
                  <p class="field__hint">Latest durable states{monitoringTime("Published", tasks().generatedAtMs)}{monitoringTime("Creation window starts", tasks().windowStartMs)}</p>
                  <Show when={tasks().samples !== undefined}><p class="field__hint">{tasks().samples} retained tasks created in window</p></Show>
                  <p class="field__hint">{monitoringCounts([["Nonterminal", tasks().nonterminal], ["Recorded completed", tasks().completed], ["Recorded failed", tasks().failed], ["Recorded cancelled", tasks().cancelled], ["Recorded lost", tasks().lost], ["Unknown state", tasks().unknown]])}</p>
                </Show>
              </>}</Show>
              <Show when={data().provider}>{(provider) => <>
                <h4 class="defs__key">Provider aggregate · {provider().availability}</h4>
                <Show when={provider().availability !== "unavailable"}>
                  <p class="field__hint">Provider-request mirror{monitoringTime("Published", provider().generatedAtMs)}{monitoringTime("Window starts", provider().windowStartMs)}</p>
                  <p class="field__hint">{monitoringCounts([["Request samples", provider().samples], ["Reported completed", provider().completed], ["Reported failed", provider().failed], ["Reported cancelled", provider().cancelled], ["First-token samples", provider().firstTokenSamples], ["First-token P95 (ms)", provider().firstTokenP95Ms], ["Total-duration samples", provider().totalSamples], ["Total-duration P95 (ms)", provider().totalP95Ms], ["Generation samples", provider().generationSamples], ["Generation (tokens/s)", provider().generationTokensPerSecond]])}</p>
                </Show>
              </>}</Show>
              <h4 class="defs__key">Historical · {data().historical.availability}</h4>
              <Show when={data().historical.availability !== "unavailable"}>
                <p class="field__hint">
                  Operational samples{monitoringTime("Published", data().historical.generatedAtMs)}{monitoringTime("Window starts", data().historical.windowStartMs)}
                  {data().historical.runtimeGeneration === undefined ? "" : ` · Runtime ${data().historical.runtimeGeneration}`}
                  {data().historical.version === undefined ? "" : ` · Version ${data().historical.version}`}
                  {data().historical.build === undefined ? "" : ` · Build ${data().historical.build}`}
                  {data().historical.droppedSamples === undefined ? "" : ` · Generation-wide dropped samples: ${data().historical.droppedSamples}`}
                </p>
                <Show when={(data().historical.droppedSamples ?? 0) > 0}><p class="field__hint">Partial generation capture; window loss unknown</p></Show>
                <p class="field__hint">{data().historical.rows.length} metric rows · {data().historical.incidents.length} incident groups · {data().historical.regressions.length} regression hypotheses</p>
                <For each={data().historical.rows}>{(row) => <p class="field__hint">{row.metric} ({row.unit}){row.cohort === undefined ? "" : ` · Cohort ${row.cohort}`} · {row.samples} retained samples · {row.failures} non-OK samples · Mean {row.mean}{row.p50 === undefined ? "" : ` · P50 ${row.p50}`}{row.p95 === undefined ? "" : ` · P95 ${row.p95}`}{monitoringTime("Published", row.generatedAtMs)}{monitoringTime("Window starts", row.windowStartMs)}{monitoringTime("Last observed", row.lastObservedAtMs)}</p>}</For>
                <For each={data().historical.incidents}>{(incident) => <p class="field__hint">{incident.metric} · {incident.outcome} · {new Date(incident.atMs).toLocaleString()} · {incident.precedingSamples} preceding samples · Class {incident.class} · {incident.keyMatches} correlated key matches · {incident.occurrences} occurrences · Nearby observations, not a cause</p>}</For>
                <For each={data().historical.regressions}>{(regression) => <p class="field__hint">Regression hypothesis: {regression.metric} · Baseline {regression.baselineVersion}{regression.baselineBuild === undefined ? "" : ` ${regression.baselineBuild}`} ({regression.baselineSamples} samples) · Current {regression.currentSamples} samples · Change {(regression.changeFraction * 100).toFixed(1)}%{regression.workload === undefined ? "" : ` · Workload ${regression.workload}`} · {regression.matchedHours} matched hours · Not a causal finding</p>}</For>
              </Show>
            </>}
          </Show>
        </section>
      </div>
    </div>
  </Section>
}

const ExternalNotificationsProjectsLink = lazy(() =>
  import("../../ui/link").then((mod) => ({
    default: () => (
      <mod.Link
        to="/remote/projects"
        class="button button--secondary button--small"
        ariaLabel="Choose external notifications in Projects"
        aria-describedby="external-notifications-summary"
      >
        Choose in Projects
      </mod.Link>
    ),
  })),
)

export function ExternalNotificationSettings(): JSX.Element {
  const remote = useRemote()
  return <Section id="external-notification-settings" category="Notifications" title="External notifications" hint="Limits System alerts and closed-app push by Session. In-app notices, pending requests and decisions are never hidden.">
    <div class="defs">
      <div class="defs__row">
        <span class="defs__key" id="external-notifications-label">Currently</span>
        <span class="defs__value">
          <span id="external-notifications-summary" data-filter-summary>{filterSummary(remote.state().notificationFilter)}</span>
          <Suspense fallback={<a href="/remote/projects" class="button button--secondary button--small" aria-label="Choose external notifications in Projects" aria-describedby="external-notifications-summary">Choose in Projects</a>}>
            <ExternalNotificationsProjectsLink />
          </Suspense>
        </span>
      </div>
    </div>
  </Section>
}

export function AppNotes(): JSX.Element {
  return <>
    <div class="defs__row"><span class="defs__key">Closing browser</span><span class="defs__value">Closing this browser disconnects only this tab; the enrolled machine and its running Sessions keep working.</span></div>
    <div class="defs__row"><span class="defs__key">Managed on machine</span><span class="defs__value">Saved permissions, MCP servers, plugins, configuration diagnostics, and interactive terminals or Git working trees are managed in YCoding on the enrolled machine.</span></div>
  </>
}

export function AppSettings(): JSX.Element {
  return <Section id="app-settings" category="App" title="App" hint="Review what closing this browser means for the enrolled machine.">
    <div class="defs__row">
      <span class="defs__key">Mode</span>
      <span class="defs__value" role="status">{pwaInstall.isInstalled() ? "Installed app" : "Browser"}</span>
    </div>
    <AppNotes />
    <Show when={pwaInstall.canInstall()}>
      <div class="defs__row">
        <span class="defs__key">Install</span>
        <span class="defs__value"><InstallPWAButton /></span>
      </div>
    </Show>
  </Section>
}

export function PermissionSettings(props: {
  readonly capabilities?: Readonly<Record<string, unknown>>
  readonly machine?: string
  readonly onOpenDiagnostics?: (source?: HTMLElement) => void
  readonly onOpenSettingsUrl?: (url: string) => void
} = {}): JSX.Element {
  const remote = useRemote()
  const [open, setOpen] = createSignal(false)
  const [checking, setChecking] = createSignal(false)
  const [report, setReport] = createSignal(readCapabilityMap(undefined))
  const accessSource = () => {
    const scope = remote.scope()
    const owner = remote.state().owner?.id
    const sessionID = remote.state().activeSessionID
    if (!scope || !owner || !sessionID || remote.state().transport.kind !== "open") return undefined
    return { ...scope, owner, sessionID }
  }
  const access = accessCapabilities(accessSource, (next) => {
    setReport(next)
    setChecking(false)
  })
  const recheck = () => {
    if (props.capabilities !== undefined) return
    if (!accessSource()) {
      setChecking(false)
      access.clear()
      return
    }
    setChecking(true)
    void access.refresh(remote.store.link.request).finally(() => setChecking(false))
  }
  createEffect(() => {
    if (props.capabilities !== undefined) return
    const target = accessSource()
    if (!target) {
      access.clear()
      return
    }
    recheck()
  })
  onMount(() => {
    if (props.capabilities !== undefined) return
    const onVisible = () => {
      if (document.visibilityState === "visible") recheck()
    }
    window.addEventListener("focus", recheck)
    document.addEventListener("visibilitychange", onVisible)
    onCleanup(() => {
      window.removeEventListener("focus", recheck)
      document.removeEventListener("visibilitychange", onVisible)
      access.clear()
    })
  })
  const capabilities = () => props.capabilities ?? report().capabilities
  const machineName = () => props.machine ?? report().machine ?? remote.state().devices.find((device) => device.id === remote.state().activeDeviceID)?.name
  const grantRows = createMemo(() =>
    macCapabilityRows(capabilities(), { macControl: true, voice: true }).map((row) => ({
      ...row,
      statusLabel: row.status === "unknown" ? (checking() ? "Checking…" : "Not checked") : row.statusLabel,
    })),
  )
  const consent = () => remote.state().telemetryConsent
  const consentChecked = () => consent().consent?.enabled ?? consent().status === "enabled"
  const consentStatusLabel = () => {
    if (consentChecked()) return "On"
    if (consent().status === "disabled" || consent().consent?.enabled === false) return "Off"
    if (consent().status === "undecided") return "Not decided"
    return "Status not received"
  }
  const consentStatusDetail = () => {
    if (consent().error) return consent().error
    if (consent().status === "unsupported") return "Update YCoding on this machine to manage local measurements."
    if (consent().status === "failed") return "Could not confirm the local measurements setting."
    return ""
  }
  return <>
    <Section id="privacy-mac-grants" category="On this Mac" title="On this Mac" hint={machineName() ? `Actual device grants reported by ${machineName()}.` : "Actual device grants reported by the connected machine."}>
      <div>
        <For each={grantRows()}>{(row) => (
          <div class="preferences__row" data-status={row.status}>
            <span class="preferences__copy">
              <strong>{row.label}</strong>
              <small>{row.detail}</small>
            </span>
            <span class="preferences__value">
              <span role="status">{row.statusLabel}</span>
              <Show when={row.status === "missing" && props.onOpenSettingsUrl && isAllowedSettingsUrl(row.settingsUrl)}>
                <button
                  type="button"
                  class="button button--secondary button--small"
                  aria-label={`Open Settings for ${row.label}`}
                  onClick={() => {
                    if (isAllowedSettingsUrl(row.settingsUrl)) props.onOpenSettingsUrl?.(row.settingsUrl)
                  }}
                >
                  Open Settings
                </button>
              </Show>
            </span>
          </div>
        )}</For>
      </div>
      <div class="settings__actions settings__actions--compact">
        <button type="button" class="settings__action" disabled={checking() || (props.capabilities === undefined && !accessSource())} onClick={recheck}>
          {checking() ? "Checking…" : "Recheck access"}
        </button>
      </div>
    </Section>
    <Section id="privacy-data-settings" category="Data" title="Data" hint="Local measurement preferences and diagnostics for this machine.">
      <div>
        <div class="preferences__row" aria-busy={consent().status === "loading"}>
          <span class="preferences__copy">
            <strong>Save local measurements</strong>
            <small id="privacy-local-measurements-help">Store timing data without prompts or replies on this machine only.</small>
            <small id="privacy-local-measurements-status" role="status" aria-live="polite">{consentStatusDetail()}</small>
          </span>
          <span class={consentStatusLabel() === "On" || consentStatusLabel() === "Off" ? "preferences__sr-only" : "preferences__value"}>{consentStatusLabel()}</span>
          <SwitchControl
            label="Save local measurements"
            describedBy="privacy-local-measurements-help privacy-local-measurements-status"
            checked={consentChecked()}
            disabled={remote.state().transport.kind !== "open" || ["loading", "unsupported", "failed"].includes(consent().status)}
            onToggle={() => void remote.store.setTelemetryConsent(!consentChecked())}
          />
        </div>
        <SettingsRow label="Saved permissions" hint="Rules you saved with Always allow.">
          <button type="button" class="button preferences__select-action" aria-expanded={open()} aria-controls="permission-settings-rules" onClick={() => setOpen(!open())}>Review saved rules</button>
        </SettingsRow>
        <div id="permission-settings-rules" class="settings__disclosure" hidden={!open()}>
          <p>Saved permissions are managed in YCoding on the enrolled machine.</p>
          <p class="field__hint">Session requests are answered in the conversation.</p>
        </div>
        <Show when={props.onOpenDiagnostics}>
          <SettingsLink label="Diagnostics" hint="Connection and latency details." onOpen={(source) => props.onOpenDiagnostics?.(source)} />
        </Show>
      </div>
    </Section>
  </>
}

export function LatencySettings(props: { readonly showConsent?: boolean }): JSX.Element {
  const remote = useRemote()
  const generation = remote.select((state) => state.generation)
  const [report, setReport] = createSignal(remote.store.latency.snapshot())
  const [samplesOpen, setSamplesOpen] = createSignal(false)
  const [copyStatus, setCopyStatus] = createSignal("")
  const [saved, setSaved] = createSignal<{
    readonly status: "idle" | "loading" | "ready" | "unavailable" | "unsupported" | "unknown" | "failed"
    readonly data: readonly { readonly receivedAt: number; readonly sample: RemoteLatencySample }[]
    readonly next?: string
  }>({ status: "idle", data: [] })
  let field: HTMLTextAreaElement | undefined
  let mounted = true
  createEffect(() => {
    generation()
    setSaved({ status: "idle", data: [] })
  })
  onMount(() => {
    let frame: number | undefined
    const unsubscribe = remote.store.latency.subscribe(() => {
      if (frame !== undefined) return
      frame = requestAnimationFrame(() => {
        frame = undefined
        setReport(remote.store.latency.snapshot())
        setCopyStatus("")
      })
    })
    onCleanup(() => {
      mounted = false
      unsubscribe()
      if (frame !== undefined) cancelAnimationFrame(frame)
    })
  })
  const text = () => JSON.stringify({ version: 1, ...report() }, null, 2)
  const savedText = () => JSON.stringify({ data: saved().data, cursor: saved().next === undefined ? {} : { next: saved().next } }, null, 2)
  const readSaved = async (before?: string) => {
    if (saved().status === "loading") return
    const generation = remote.state().generation
    setSaved({ ...saved(), status: "loading" })
    const outcome = await remote.store.readStoredLatency(before)
    if (!mounted || remote.state().generation !== generation) return
    if (outcome.status !== "ok") {
      setSaved({ ...saved(), status: outcome.status })
      return
    }
    setSaved({ status: "ready", data: outcome.data, next: outcome.next })
  }
  const copy = () => {
    if (!navigator.clipboard) {
      field?.select()
      setCopyStatus("Select and copy the report text.")
      return
    }
    void navigator.clipboard.writeText(text()).then(
      () => setCopyStatus("Copied latency report."),
      () => { field?.select(); setCopyStatus("Copy unavailable. Select and copy the report text.") },
    )
  }
  return <Section id="latency-settings" category="Diagnostics" title="Web latency" hint="Fixed, anonymous timings are sent through the relay to the selected machine's SQLite, never stored by the relay.">
    <div class="defs">
      <Show when={props.showConsent !== false}>
        <div class="defs__row" aria-busy={remote.state().telemetryConsent.status === "loading"}>
          <span class="defs__key" id="telemetry-consent-label">Save telemetry on this machine</span>
          <span class="defs__value">
            <label class="switch">
              <input type="checkbox" aria-labelledby="telemetry-consent-label" aria-describedby="telemetry-consent-help telemetry-consent-status"
                checked={remote.state().telemetryConsent.consent?.enabled ?? remote.state().telemetryConsent.status === "enabled"} disabled={remote.state().transport.kind !== "open" || ["loading", "unsupported", "failed"].includes(remote.state().telemetryConsent.status)}
                onChange={(event) => { void remote.store.setTelemetryConsent(event.currentTarget.checked) }} />
              <span>{remote.state().telemetryConsent.consent?.enabled ?? remote.state().telemetryConsent.status === "enabled" ? "On" : remote.state().telemetryConsent.status === "disabled" || remote.state().telemetryConsent.consent?.enabled === false ? "Off" : remote.state().telemetryConsent.status === "undecided" ? "Not decided" : "Status not received"}</span>
            </label>
            <span class="field__hint" id="telemetry-consent-help">Save usage, speed, and latency for each provider, model, and profile on this machine only. Nothing leaves your machine.</span>
            <span class="field__hint" id="telemetry-consent-status" role="status" aria-live="polite">{remote.state().telemetryConsent.error ?? (remote.state().telemetryConsent.status === "unsupported" ? "Update YCoding on this machine to manage telemetry consent." : remote.state().telemetryConsent.status === "failed" ? "Could not confirm the telemetry setting." : "")}</span>
          </span>
        </div>
      </Show>
      <div class="defs__row">
        <span class="defs__key">Measurements</span>
        <span class="defs__value">Queue time is local pacing. Settlement time includes network, relay, machine, response assembly, or time until a timeout or disconnect; it does not isolate model time or screen paint.
          {report().longTasksSupported ? " Browser long tasks show main-thread blocks of at least 50 ms." : " This browser does not report long tasks."}</span>
      </div>
      <div class="defs__row">
        <label class="defs__key" for="latency-report">Report</label>
        <span class="defs__value">
          <span class="field__hint">{report().samples.length === 0 ? "No samples yet." : `Latest ${report().samples.length} samples (up to 60).`} {`Connection trace: ${report().trace.length} events (up to 40), kept in this tab only.`} Cleared on machine switch, sign-out, or reload. Clearing this tab does not delete saved machine samples.</span>
          <button type="button" class="button button--secondary button--small" aria-expanded={samplesOpen()} aria-controls="latency-samples" onClick={() => setSamplesOpen(!samplesOpen())}>{samplesOpen() ? "Hide report" : "Show report"}</button>
          <span id="latency-samples" class="settings__disclosure" hidden={!samplesOpen()}>
            <textarea ref={field} id="latency-report" class="textarea latency-settings__report" aria-label="Web latency report" readOnly value={text()} rows={8} />
            <button type="button" class="button button--secondary button--small" aria-label="Copy latency report" onClick={copy}>Copy report</button>
            <button type="button" class="button button--ghost button--small" aria-label="Clear latency report" disabled={report().samples.length === 0 && report().trace.length === 0}
              onClick={() => { remote.store.latency.clear(); remote.store.latency.clearTrace(); setReport(remote.store.latency.snapshot()); setCopyStatus("Cleared this tab; saved machine samples remain.") }}>Clear this tab</button>
            <span class="field__hint" role="status" aria-live="polite">{copyStatus()}</span>
          </span>
        </span>
      </div>
      <div class="defs__row">
        <span class="defs__key">Machine save</span>
        <span class="defs__value" role="status">{remote.state().telemetryConsent.status !== "enabled" ? "Saving requires this consent." : ({ idle: "Waiting for samples.", saving: "Saving on this machine…", saved: "Latest batch saved on this machine.", waiting: "Waiting for this machine to reconnect.", unsupported: "Update YCoding on this machine to save Web latency.", unknown: "Last save was not confirmed; it will not be replayed.", failed: "Machine save failed; inspect this tab's report." } as const)[remote.state().latencySync]}</span>
      </div>
      <div class="defs__row">
        <span class="defs__key">Saved on machine</span>
        <span class="defs__value">
          <button type="button" class="button button--secondary button--small" aria-label="Read saved latency"
            disabled={remote.state().transport.kind !== "open" || saved().status === "loading"}
            onClick={() => void readSaved()}>Read saved report</button>
          <span class="field__hint" role="status" aria-live="polite">{({ idle: "Read this machine's recent samples when connected.", loading: "Reading saved samples…", ready: saved().data.length === 0 ? "No saved samples on this machine." : `${saved().data.length} saved samples on this page.`, unavailable: "Reconnect to read this machine's samples.", unsupported: "Update YCoding on this machine to read saved samples.", unknown: "Could not confirm this read; retry when connected.", failed: "Saved samples could not be read; try again." } as const)[saved().status]}</span>
          <Show when={saved().status === "ready" || saved().data.length > 0}>
            <textarea class="textarea latency-settings__report" aria-label="Machine latency report" readOnly value={savedText()} rows={8} />
            <Show when={saved().next}>{(next) => <button type="button" class="button button--secondary button--small" aria-label="Load older latency" onClick={() => void readSaved(next())}>Load older</button>}</Show>
          </Show>
        </span>
      </div>
    </div>
  </Section>
}

export function moveRadio(event: KeyboardEvent, index: number, count: number, select: (next: number) => void) {
  const next = event.key === "ArrowRight" || event.key === "ArrowDown" ? (index + 1) % count
    : event.key === "ArrowLeft" || event.key === "ArrowUp" ? (index - 1 + count) % count
    : event.key === "Home" ? 0 : event.key === "End" ? count - 1 : undefined
  if (next === undefined) return
  event.preventDefault()
  select(next)
  if (event.currentTarget instanceof HTMLButtonElement) {
    event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus()
  }
}

const sectionIcons = {
  Machine: "monitor",
  Account: "user",
  Devices: "devices",
  App: "monitor",
  Permissions: "shield",
  "On this Mac": "monitor",
  Data: "shield",
  Diagnostics: "zap",
  Appearance: "sparkles",
  Office: "office",
  Notifications: "bell",
  Voice: "microphone",
} as const satisfies Record<string, IconName>

function Section(props: {
  readonly id: string
  readonly category: keyof typeof sectionIcons
  readonly title: string
  readonly hint?: string
  readonly headAction?: JSX.Element
  readonly children: JSX.Element
}): JSX.Element {
  return (
    <section class="settings__section" data-category={props.category} aria-labelledby={props.id}>
      <div class="settings__head">
        <Icon name={sectionIcons[props.category]} size={16} />
        <h2 id={props.id}>{props.title}</h2>
        <Show when={props.headAction}>{props.headAction}</Show>
        <Show when={props.hint}><p class="settings__hint">{props.hint}</p></Show>
      </div>
      <div class="settings__body">{props.children}</div>
    </section>
  )
}

/**
 * The account section shows the account it knows or one message about why it cannot. The
 * message carries its own actions, so a browser whose account read has not settled is
 * never reported as signed out: it is offered a retry instead.
 */
export function AccountSettings(): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const account = () =>
    accountSectionView(accountReadState({ connection: state().connection, owner: state().owner }), remote.authError)
  const signedIn = () => account().kind === "signed-in"
  const detail = () => {
    const view = account()
    return view.kind === "message" ? view.detail : ""
  }
  const expiry = () => {
    const view = account()
    return view.kind === "signed-in" ? new Date(view.expiresAt).toLocaleString() : undefined
  }
  const actions = (): readonly string[] => {
    const view = account()
    return view.kind === "message" ? view.actions : []
  }
  return (
    <Section
      id="account-settings"
      category="Account"
      title="Account"
      hint="This workspace reaches your machines with the account this browser is signed in with."
    >
      <div class="account-card">
        <div class="defs__row">
          <span class="defs__key">Account</span>
          <span class="defs__value">
            <strong>{signedIn() ? state().owner?.id : detail()}</strong>
            <Show when={signedIn()}><span class="chip">Signed in</span></Show>
          </span>
        </div>
        <Show when={expiry()}>
          {(label) => (
            <div class="defs__row">
              <span class="defs__key">Session expires</span>
              <span class="defs__value">{label()}</span>
            </div>
          )}
        </Show>
        <div class="defs__row">
          <span class="defs__key">Actions</span>
          <span class="defs__value">
            <Show when={signedIn()}>
              <button type="button" class="button button--secondary button--small" onClick={() => void remote.store.logout()}>
                Sign out
              </button>
              <button type="button" class="button button--ghost button--small" onClick={() => void remote.store.load()}>
                <Icon name="refresh" size={16} />
                Refresh account
              </button>
            </Show>
            <Show when={actions().includes("retry")}>
              <button type="button" class="button button--secondary button--small" onClick={() => void remote.store.load()}>
                Retry account check
              </button>
            </Show>
          </span>
        </div>
      </div>
    </Section>
  )
}

const enrollmentExpired = "Enrollment code expired. Create a new code to pair a device."
const enrollmentUsed = "Enrollment code was already used. Revoke the paired device under Devices to remove its access."
const enrollmentGone = "This enrollment code is no longer pending. It was used, revoked or replaced."

/**
 * One-use enrollment. The code is shown once beside its own copy control and never placed
 * on a command line: the enroll command carries only the enrollment identifier and the
 * relay origin, because the CLI reads the code from a hidden prompt.
 */
export function DeviceSettings(props: {
  readonly pairingCard?: boolean
  readonly showRefresh?: boolean
  readonly onCancelPairing?: () => void
} = {}): JSX.Element {
  const remote = useRemote()
  const http = createRemoteHttp()
  const [enrollment, setEnrollment] = createSignal<EnrollmentInstructions | undefined>(undefined)
  const [pending, setPending] = createSignal<readonly PendingEnrollment[]>([])
  const [unread, setUnread] = createSignal<string>()
  const [now, setNow] = createSignal(Date.now())
  const [issuing, setIssuing] = createSignal(false)
  const [revoking, setRevoking] = createSignal<string>()
  const [refreshing, setRefreshing] = createSignal(false)
  const [notice, setNotice] = createSignal<string | undefined>(undefined)
  const [removal, setRemoval] = createSignal<{ readonly id?: string; readonly name: string; readonly trigger: HTMLButtonElement }>()
  const [removing, setRemoving] = createSignal(false)
  const [removalError, setRemovalError] = createSignal<string>()
  let enrollmentTrigger: HTMLButtonElement | undefined
  const state = () => remote.state()
  const showRefresh = () => props.showRefresh ?? Boolean(props.pairingCard)
  const refreshDevices = async () => {
    if (refreshing()) return
    setRefreshing(true)
    await Promise.all([remote.store.load(), check()]).finally(() => setRefreshing(false))
  }
  const devices = () => deviceAvailabilityView(accountReadState({ connection: state().connection, owner: state().owner }), state().devices.length)
  const owner = createMemo(() => state().owner?.id)
  let revision = 0
  createEffect(() => {
    owner()
    props.pairingCard
    revision++
    setEnrollment(undefined)
    setPending([])
    setUnread(undefined)
    setIssuing(false)
    setRevoking(undefined)
    setNotice(undefined)
    setRemoval(undefined)
    setRemoving(false)
    setRemovalError(undefined)
    void untrack(check)
    onCleanup(() => { revision++ })
  })
  let reads = 0
  const check = async () => {
    if (!owner()) return
    const request = revision
    const read = ++reads
    const result = await remote.store.enrollments()
    if (revision !== request || read !== reads) return
    if (!result.ok) {
      setUnread(result.message)
      return
    }
    const entries = result.value.filter((entry) => entry.expiresAt > Date.now())
    const shown = enrollment()
    setUnread(undefined)
    setNow(Date.now())
    setPending(entries)
    if (!shown || entries.some((entry) => entry.enrollmentID === shown.enrollmentID)) return
    setEnrollment(undefined)
    setNotice(shown.expiresAt > Date.now() ? enrollmentGone : enrollmentExpired)
  }
  const settle = (ended: string | undefined, next?: PendingEnrollment) => {
    reads++
    setNow(Date.now())
    setPending((held) => [...(next ? [next] : []), ...held.filter((entry) => entry.enrollmentID !== ended)])
    if (enrollment()?.enrollmentID === ended) setEnrollment(undefined)
  }
  const focusTrigger = () => queueMicrotask(() => enrollmentTrigger?.focus({ preventScroll: true }))
  const expire = () => {
    const time = Date.now()
    setNow(time)
    const live = pending().filter((entry) => entry.expiresAt > time)
    if (live.length === pending().length) return
    const restore = document.activeElement?.closest("[data-enrollment-expires], [data-enrollment-controls]")
    setPending(live)
    if ((enrollment()?.expiresAt ?? Infinity) <= time) setEnrollment(undefined)
    setNotice(enrollmentExpired)
    if (restore) focusTrigger()
  }
  createEffect(() => {
    if (pending().length === 0) return
    const timer = window.setInterval(expire, 1_000)
    onCleanup(() => window.clearInterval(timer))
  })
  onMount(() => {
    const resume = () => {
      expire()
      if (document.visibilityState === "visible") void check()
    }
    const restored = (event: PageTransitionEvent) => { if (event.persisted) resume() }
    document.addEventListener("visibilitychange", resume)
    window.addEventListener("pageshow", restored)
    onCleanup(() => {
      document.removeEventListener("visibilitychange", resume)
      window.removeEventListener("pageshow", restored)
    })
  })
  const timeLeft = (entry: PendingEnrollment) => {
    const seconds = Math.max(0, Math.ceil((entry.expiresAt - now()) / 1_000))
    return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`
  }
  const usable = () => {
    expire()
    return enrollment() !== undefined
  }
  const busy = () => issuing() || revoking() !== undefined
  const issue = async () => {
    if (!owner() || busy()) return
    const request = revision
    const replaces = enrollment()?.enrollmentID ?? pending()[0]?.enrollmentID
    setIssuing(true)
    setNotice(undefined)
    setEnrollment(undefined)
    const result = await remote.store.createEnrollment(replaces)
    if (revision !== request) return
    setIssuing(false)
    if (!result.ok) {
      if (result.status === 409) settle(replaces)
      setNotice(result.status === 409 ? enrollmentUsed : result.message)
      void check()
      return
    }
    const issued = enrollmentInstructions(result.value, window.location.origin)
    if (!(issued.expiresAt > Date.now())) {
      settle(replaces)
      setNotice(enrollmentExpired)
      return
    }
    settle(replaces, { enrollmentID: issued.enrollmentID, createdAt: Date.now(), expiresAt: issued.expiresAt })
    setNotice(undefined)
    setEnrollment(issued)
    void check()
  }
  const revokeCode = async (enrollmentID: string) => {
    if (busy()) return
    const request = revision
    setRevoking(enrollmentID)
    setNotice(undefined)
    const result = await remote.store.revokeEnrollment(enrollmentID)
    if (revision !== request) return
    setRevoking(undefined)
    if (!result.ok && result.status !== 409) {
      setNotice(result.message)
      void check()
      return
    }
    settle(enrollmentID)
    setNotice(result.ok ? "Enrollment code revoked. It no longer works." : enrollmentUsed)
    focusTrigger()
    void check()
  }
  const issueLabel = () => {
    if (issuing()) return pending().length ? "Replacing enrollment code…" : "Creating enrollment code…"
    return pending().length ? "Replace enrollment code" : "Create enrollment code"
  }
  const remove = async (dismiss: () => void) => {
    const selected = removal()
    if (!selected || removing()) return
    const request = revision
    setRemoving(true)
    const result = await http.removeRevokedDevices(selected.id)
    if (revision !== request) return
    if (!result.ok) {
      setRemovalError(result.message)
      setRemoving(false)
      return
    }
    await remote.store.load()
    if (revision !== request) return
    setRemoving(false)
    setRemovalError(undefined)
    dismiss()
    queueMicrotask(() => (document.querySelector<HTMLButtonElement>('button[aria-label="Remove all revoked devices"]') ??
      document.querySelector<HTMLButtonElement>('.settings__section[aria-labelledby="device-settings"] .defs button'))?.focus())
  }
  const enrollmentHandoff = () => (
    <>
      <Show when={notice()}>
        <p class="settings__hint" role="status">
          {notice()}
        </p>
      </Show>
      <Show when={unread()}>
        {(message) => (
          <>
            <p class="settings__hint" role="alert">
              Could not check for pending enrollment codes, so one may still be active. {message()}
            </p>
            <button type="button" class="button button--secondary button--small" onClick={() => void check()}>
              Check again
            </button>
          </>
        )}
      </Show>
      <Show when={pending().length > 0}>
        <div class="defs" data-enrollment-controls>
          <Index each={pending()}>
            {(entry) => (
              <div class="defs__row">
                <span class="defs__key">Time left</span>
                <span class="defs__value">
                  <span role="timer">{timeLeft(entry())}</span>
                  <span class="settings__hint">created {new Date(entry().createdAt).toLocaleTimeString()}</span>
                  <button type="button" class="button button--danger button--small" disabled={busy()} aria-busy={revoking() === entry().enrollmentID}
                    onClick={() => void revokeCode(entry().enrollmentID)}>
                    {revoking() === entry().enrollmentID ? "Revoking…" : "Revoke code"}
                  </button>
                </span>
              </div>
            )}
          </Index>
        </div>
      </Show>
      <Show when={pending().some((entry) => entry.enrollmentID !== enrollment()?.enrollmentID)}>
        <p class="settings__hint">A pending code cannot be shown again. Replace it to get a new one, or revoke it.</p>
      </Show>
      <Show when={enrollment()}>
        {(handoff) => (
          <div data-enrollment-expires={handoff().expiresAt}>
            <figure class="code-block">
              <figcaption class="code-block__head">
                <span class="code-block__label">On the machine running YCoding</span>
                <button
                  type="button"
                  class="button button--ghost button--small code-block__copy"
                  onClick={() => { if (usable()) void navigator.clipboard?.writeText(handoff().command) }}
                >
                  <Icon name="copy" size={16} />
                  Copy command
                </button>
              </figcaption>
              <pre tabindex="0">
                <code>{handoff().command}</code>
              </pre>
            </figure>
            <div class="defs">
              <div class="defs__row">
                <span class="defs__key">Enrollment ID</span>
                <span class="defs__value">{handoff().enrollmentID}</span>
              </div>
              <div class="defs__row">
                <span class="defs__key">Enrollment code (shown once)</span>
                <span class="defs__value">
                  <code>{handoff().code}</code>
                  <button
                    type="button"
                    class="button button--ghost button--small"
                    onClick={() => { if (usable()) void navigator.clipboard?.writeText(handoff().code) }}
                  >
                    <Icon name="copy" size={16} />
                    Copy code
                  </button>
                </span>
              </div>
              <div class="defs__row">
                <span class="defs__key">Handoff</span>
                <span class="defs__value">
                  <button type="button" class="button button--ghost button--small" onClick={() => { setEnrollment(undefined); queueMicrotask(() => enrollmentTrigger?.focus()) }}>
                    Hide
                  </button>
                </span>
              </div>
            </div>
            <p class="settings__hint">
              Enter this code at the command's hidden prompt before {new Date(handoff().expiresAt).toLocaleTimeString()}. The
              command never carries it, and the code cannot be displayed again. Hiding it or leaving this screen keeps it
              active until it expires; Revoke code stops it at once.
            </p>
          </div>
        )}
      </Show>
    </>
  )
  const cancelPairing = () => {
    revision++
    setIssuing(false)
    setRevoking(undefined)
    setEnrollment(undefined)
    setNotice(undefined)
    props.onCancelPairing?.()
  }
  return (
    <Show
      when={props.pairingCard}
      fallback={
        <Section
          id="device-settings"
          category="Devices"
          title="Devices"
          hint={
            devices().hint.length > 0
              ? devices().hint
              : "A machine appears here after the CLI enrolls it with a one-use code."
          }
        >
          <p class="device-access-note">
            <Icon name="shield" size={16} />
            All existing and future Sessions are accessible while this device is connected.
          </p>
          <Show when={state().devices.length > 0}>
            <div class="device-table" role="table" aria-label="Registered devices">
              <div class="device-table__head" role="row">
                <span role="columnheader">Device name</span>
                <span role="columnheader">Registration</span>
                <span role="columnheader">Connection</span>
                <span role="columnheader">Last seen</span>
                <span role="columnheader">Action</span>
              </div>
              <For each={state().devices}>
                {(device) => (
                  <div class="device" role="row">
                    <div class="device__body" role="cell">
                      <span class="device__name" data-tooltip={device.name}>{remote.deviceName(device)}</span>
                    </div>
                    <span class="device__registration" role="cell">{device.status === "revoked" ? "Revoked" : "Enrolled"}</span>
                    <span class="device__connection" role="cell">
                      <span class={`status-dot status-dot--${device.status === "active" && device.online ? "online" : "offline"}`} aria-hidden="true" />
                      {device.status === "revoked" ? "Disconnected" : device.online ? "Online" : "Offline"}
                    </span>
                    <span class="device__last-seen" role="cell">
                      {device.lastSeenAt === undefined ? "Never seen" : new Date(device.lastSeenAt).toLocaleString()}
                    </span>
                    <Show when={device.status === "active"}>
                      <span class="device__action" role="cell">
                        <button
                          type="button"
                          class="button button--danger button--small"
                          onClick={() => void remote.store.revokeDevice(device.id)}
                        >
                          Revoke
                        </button>
                      </span>
                    </Show>
                    <Show when={device.status === "revoked"}>
                      <span class="device__action" role="cell">
                        <button type="button" class="button button--secondary button--small" aria-label={`Remove ${device.name}`}
                          disabled={removing()} onClick={(event) => { setRemovalError(undefined); setRemoval({ id: device.id, name: device.name, trigger: event.currentTarget }) }}>
                          Remove
                        </button>
                      </span>
                    </Show>
                  </div>
                )}
              </For>
            </div>
          </Show>
          <Show when={state().devices.some((device) => device.status === "revoked")}>
            <div class="device-cleanup-actions">
              <button type="button" class="button button--secondary button--small" aria-label="Remove all revoked devices"
                disabled={removing()} onClick={(event) => { setRemovalError(undefined); setRemoval({ name: "all revoked devices", trigger: event.currentTarget }) }}>
                Remove all revoked devices
              </button>
            </div>
          </Show>
          <Show when={removalError() && removal() === undefined}><p class="settings__hint" role="alert">{removalError()}</p></Show>
          <Show when={removal()} keyed>
            {(selected) => {
              let close: (() => void) | undefined
              return <Modal class="overlay--confirm overlay--device-cleanup" label={selected.id === undefined ? "Remove all revoked devices" : "Remove revoked device"}
                returnFocus={selected.trigger} onClose={() => setRemoval(undefined)} requestClose={(handoff) => { close = handoff }}>
                <p>{selected.id === undefined
                  ? "Remove all revoked machines from this account? Enrolled machines stay registered."
                  : `Remove ${selected.name} from this account? This cannot be undone.`}</p>
                <Show when={removalError()}><p class="settings__hint" role="alert">{removalError()}</p></Show>
                <div class="device-cleanup-actions">
                  <button type="button" class="button button--secondary" onClick={() => close?.()}>Cancel</button>
                  <button type="button" class="button button--danger" data-confirm-remove disabled={removing()} onClick={() => void remove(() => close?.())}>
                    {removing() ? "Removing…" : selected.id === undefined ? "Remove revoked devices" : "Remove device"}
                  </button>
                </div>
              </Modal>
            }}
          </Show>
          <div class="defs">
            <div class="defs__row">
              <span class="defs__key">Enrollment</span>
              <span class="defs__value">
                <button
                  ref={enrollmentTrigger}
                  type="button"
                  class="button button--secondary button--small"
                  disabled={busy() || !owner()}
                  aria-busy={issuing()}
                  onClick={() => void issue()}
                >
                  <Icon name="key" size={16} />
                  {issueLabel()}
                </button>
                <Show when={showRefresh()}>
                  <button
                    type="button"
                    class="button button--secondary button--small"
                    aria-label="Refresh"
                    disabled={refreshing()}
                    aria-busy={refreshing()}
                    onClick={() => void refreshDevices()}
                  >
                    <Icon name="refresh" size={14} />
                    {refreshing() ? "Refreshing…" : "Refresh"}
                  </button>
                </Show>
              </span>
            </div>
          </div>
          {enrollmentHandoff()}
        </Section>
      }
    >
      <div class="device-pairing-stage" data-pairing-stage>
        <section class="device-pairing-card" data-pairing-card aria-labelledby="device-pairing-title">
          <div class="device-pairing-card__head">
            <img src="/brand/ycoding-mark.svg" alt="" width="40" height="40" />
            <h2 id="device-pairing-title" class="device-pairing-card__title">Pair this device</h2>
            <p class="settings__hint">Create a one-use enrollment code and enter it at the CLI prompt. Codes expire automatically and never appear in URLs.</p>
          </div>
          <p class="device-access-note">
            <Icon name="shield" size={16} />
            All existing and future Sessions are accessible while this device is connected.
          </p>
          <Show when={enrollment()}>
            {(handoff) => <p class="access-code" data-enrollment-code>{handoff().code}</p>}
          </Show>
          <div class="device-pairing-card__actions">
            <button
              ref={enrollmentTrigger}
              type="button"
              class="button button--primary device-pairing-card__primary"
              disabled={busy() || !owner()}
              aria-busy={issuing()}
              onClick={() => void issue()}
            >
              <Icon name="key" size={16} />
              {enrollment() && !issuing() ? "New code" : issueLabel()}
            </button>
            <button
              type="button"
              class="button button--ghost device-pairing-card__cancel"
              onClick={cancelPairing}
            >
              {pending().length > 0 ? "Back to devices" : "Cancel"}
            </button>
            <Show when={showRefresh()}>
              <button
                type="button"
                class="button button--ghost button--small device-pairing-card__refresh"
                aria-label="Refresh"
                disabled={refreshing()}
                aria-busy={refreshing()}
                onClick={() => void refreshDevices()}
              >
                <Icon name="refresh" size={14} />
                {refreshing() ? "Refreshing…" : "Refresh"}
              </button>
            </Show>
          </div>
          {enrollmentHandoff()}
        </section>
      </div>
    </Show>
  )
}

/**
 * Theme and color scheme are reachable from Settings at every width, because below 480 the
 * header control is absent and this group is the only path. Theme is a real three-option
 * control; the scheme is a select so more schemes add options, not controls. Both stored
 * choices resolve before the first paint.
 */
export function AppearanceSettings(props: { readonly accentRow?: JSX.Element; readonly showAnimations?: boolean } = {}): JSX.Element {
  const theme = useTheme()
  const [helpOpen, setHelpOpen] = createSignal(false)
  return (
    <Section
      id="appearance-settings"
      category="Appearance"
      title="Color scheme"
      headAction={
        <button
          type="button"
          class="preferences__help-toggle"
          aria-label="Color scheme help"
          aria-expanded={helpOpen()}
          aria-controls="appearance-help"
          data-tooltip="Theme and contrast details"
          onClick={() => setHelpOpen((open) => !open)}
        >
          <Icon name="help" size={16} />
        </button>
      }
    >
      <p id="appearance-help" class="settings__hint preferences__help-copy" hidden={!helpOpen()}>
        Dark, light or follow your device. Color schemes apply on top of Light, Dark, or System; One Dark Pro paints dark mode only. With System and the default scheme, a system request for more contrast applies High contrast.
      </p>
      <div class="list appearance-segments">
        <span class="preferences__sr-only" id="theme-label">Theme</span>
        <div class="preferences__themes" role="radiogroup" aria-labelledby="theme-label">
          <For each={themeOptions}>
            {(option, index) => {
              const selected = () => theme.preference() === option.id
              return (
                <button
                  type="button"
                  role="radio"
                  data-theme-card={option.id}
                  aria-checked={selected()}
                  tabIndex={selected() ? 0 : -1}
                  class={`preferences__theme${selected() ? " preferences__theme--active" : ""}`}
                  onClick={() => theme.setPreference(option.id)}
                  onKeyDown={(event) => moveRadio(event, index(), themeOptions.length, (next) => {
                    const target = themeOptions[next]
                    if (target) theme.setPreference(target.id)
                  })}
                >
                  <span class="preferences__theme-pic">
                    <img class="preferences__theme-art" src={option.preview} alt="" draggable={false} />
                  </span>
                  <span class="preferences__theme-caption">
                    <span class="preferences__theme-check" aria-hidden="true">
                      <Show when={selected()}>
                        <Icon name="check" size={12} />
                      </Show>
                    </span>
                    <span>{option.label}</span>
                  </span>
                </button>
              )
            }}
          </For>
        </div>
        <Show when={props.accentRow}>{props.accentRow}</Show>
        <SettingsMore summary="More">
        <div class="list__row preferences__scheme-row">
          <span class="list__label">Named theme</span>
          <span class="list__control">
            <CustomSelect
              class="scheme-select"
              label="Color scheme"
              sheetTitle="Select Color Scheme"
              sheetSubtitle="Applies on top of Light, Dark, or System"
              value={theme.scheme()}
              placeholder="Default"
              options={schemeOptions}
              onChange={(id) => theme.setScheme(normalizeSchemePreference(id))}
            />
          </span>
        </div>
        </SettingsMore>
        <Show when={props.showAnimations !== false}>
          <div class="list__row">
            <span class="list__label">Animations</span>
            <span class="list__control">
              <button type="button" class="button" role="switch" aria-checked={theme.animations() === "on"} aria-label="Animations" onClick={() => theme.setAnimations(theme.animations() === "on" ? "off" : "on")}>
                {theme.animations() === "on" ? "On" : "Off"}
              </button>
            </span>
          </div>
        </Show>
      </div>
    </Section>
  )
}

const presentationOptions: readonly { readonly id: WorkspacePresentation; readonly label: string }[] = [
  { id: "conversation", label: "Conversation" },
  { id: "office", label: "Office" },
]
const motionOptions: readonly { readonly id: OfficePreferences["motion"]; readonly label: string }[] = [
  { id: "system", label: "Follow system" },
  { id: "reduced", label: "Reduce" },
]
const bubbleOptions: readonly { readonly id: OfficePreferences["bubbles"]; readonly label: string }[] = [
  { id: "off", label: "Off" },
  { id: "status", label: "Status" },
  { id: "excerpt", label: "Completed text" },
]
const qualityOptions: readonly { readonly id: OfficePreferences["quality"]; readonly label: string }[] = [
  { id: "standard", label: "Standard · 30 FPS" },
  { id: "battery", label: "Battery · 20 FPS" },
]

export function OfficeSettings(props: { readonly office: OfficeSettingsStore; readonly registerReset: (handler: (() => void) | undefined) => void }): JSX.Element {
  const [reset, setReset] = createSignal<boolean>()
  props.registerReset(() => setReset(props.office.reset()))
  onCleanup(() => props.registerReset(undefined))
  const preferences = () => props.office.preferences()
  return (
    <Section
      id="office-settings"
      category="Office"
      title="Office"
      hint="Presentation choices for the Office view, stored in this browser. They never change Sessions, drafts, requests, or your account."
    >
      <div class="list office-settings">
        <ChoiceRow id="office-view" label="Workspace view" detail="Conversation stays the default. Office shows the same Session, requests, and composer, using the Office floor on phones and the detailed map on wider screens." options={presentationOptions} value={props.office.presentation()} onChange={props.office.present} />
        <OfficeSwitchRow id="office-labels" label="Character labels" detail="The office session list always stays labelled." checked={preferences().labels} onChange={(labels) => props.office.update({ labels })} />
        <OfficeSwitchRow id="office-follow" label="Follow selected character" detail="Panning pauses following until you select a character again." checked={preferences().followSelected} onChange={(followSelected) => props.office.update({ followSelected })} />
        <SelectRow id="office-bubbles" label="Speech bubbles" detail="Status shows activity; Completed text shows short reply excerpts." options={bubbleOptions} value={preferences().bubbles} onChange={(bubbles) => props.office.update({ bubbles })} />
        <SelectRow id="office-quality" label="Rendering quality" detail="Changing quality restarts only the office renderer, not the connection." options={qualityOptions} value={preferences().quality} onChange={(quality) => props.office.update({ quality })} />
        <SettingsMore summary="More">
        <ChoiceRow id="office-motion" label="Motion" detail="Your system's reduced-motion setting always applies." options={motionOptions} value={preferences().motion} onChange={(motion) => props.office.update({ motion })} />
        </SettingsMore>
      </div>
      <Show when={reset() !== undefined}>
        <p class="settings__hint" role={reset() ? "status" : "alert"}>{reset() ? "Office settings reset." : "Applied in this tab only. Check browser storage."}</p>
      </Show>
    </Section>
  )
}

export function VoiceSettings(props: {
  readonly screen: VoicePageScreen
  readonly registerReset: (handler: (() => void) | undefined) => void
}): JSX.Element {
  return <Show when={props.screen === 56} fallback={<VoiceAudioPage screen={props.screen} />}>
    <VoiceAudioSettingsSection registerReset={props.registerReset} />
  </Show>
}

function OfficeSwitchRow(props: {
  readonly id: string
  readonly label: string
  readonly detail: string
  readonly checked: boolean
  readonly onChange: (value: boolean) => void
}): JSX.Element {
  return (
    <div class="list__row">
      <span class="list__label">
        <span id={`${props.id}-label`}>{props.label}</span>
        <span class="list__detail" id={`${props.id}-detail`}>{props.detail}</span>
      </span>
      <span class="list__control">
        <button
          type="button"
          class="preferences__switch"
          role="switch"
          aria-labelledby={`${props.id}-label`}
          aria-describedby={`${props.id}-detail`}
          aria-checked={props.checked}
          onClick={() => props.onChange(!props.checked)}
        >
          <span class="preferences__switch-track" aria-hidden="true" />
        </button>
      </span>
    </div>
  )
}

function SelectRow<Value extends string>(props: {
  readonly id: string
  readonly label: string
  readonly detail: string
  readonly options: readonly { readonly id: Value; readonly label: string }[]
  readonly value: Value
  readonly onChange: (value: Value) => void
}): JSX.Element {
  return (
    <div class="list__row">
      <span class="list__label">
        <span id={`${props.id}-label`}>{props.label}</span>
        <span class="list__detail" id={`${props.id}-detail`}>{props.detail}</span>
      </span>
      <span class="list__control" id={props.id}>
        <CustomSelect
          label={props.label}
          value={props.value}
          placeholder={props.label}
          options={props.options.map((option) => ({ value: option.id, label: option.label }))}
          onChange={(value) => {
            const selected = props.options.find((option) => option.id === value)
            if (selected) props.onChange(selected.id)
          }}
        />
      </span>
    </div>
  )
}

function ChoiceRow<Value extends string | boolean>(props: {
  readonly id: string
  readonly label: string
  readonly detail: string
  readonly options: readonly { readonly id: Value; readonly label: string }[]
  readonly value: Value
  readonly onChange: (value: Value) => void
}): JSX.Element {
  return (
    <div class="list__row">
      <span class="list__label">
        <span id={`${props.id}-label`}>{props.label}</span>
        <span class="list__detail" id={`${props.id}-detail`}>{props.detail}</span>
      </span>
      <span class="list__control filters" role="radiogroup" aria-labelledby={`${props.id}-label`} aria-describedby={`${props.id}-detail`}>
        <For each={props.options}>
          {(option, index) => (
            <button
              type="button"
              role="radio"
              aria-checked={props.value === option.id}
              tabIndex={props.value === option.id ? 0 : -1}
              class={`filters__option${props.value === option.id ? " filters__option--active" : ""}`}
              onClick={() => props.onChange(option.id)}
              onKeyDown={(event) => moveRadio(event, index(), props.options.length, (next) => {
                const selected = props.options[next]
                if (selected) props.onChange(selected.id)
              })}
            >
              {option.label}
            </button>
          )}
        </For>
      </span>
    </div>
  )
}

/**
 * Notification preferences keep the shipped per-category, per-channel matrix: every
 * category carries one switch per channel, so a category can be muted in the workspace
 * while it still raises a desktop alert. Notification permission is requested only from
 * the explicit button below.
 */
export function NotificationSettings(props: {
  readonly registerReset?: (handler: (() => void) | undefined) => void
  readonly onOpenVoice?: (source: HTMLElement) => void
  readonly children?: JSX.Element
} = {}): JSX.Element {
  const notificationPreferences = createNotificationPreferences()
  const preferences = useStore(notificationPreferences.store)
  const [permission, setPermission] = createSignal(notificationPermission())
  const [requesting, setRequesting] = createSignal(false)
  const [sound, setSound] = createSignal(readAttentionSound())
  const [soundError, setSoundError] = createSignal(false)
  const [content, setContent] = createSignal<NotificationContent | undefined>("full")
  const [contentBusy, setContentBusy] = createSignal(true)
  const [contentError, setContentError] = createSignal(false)
  const [pushStatus, setPushStatus] = createSignal<PushStatus>("unsupported")
  const [pushBusy, setPushBusy] = createSignal(true)
  const [pushError, setPushError] = createSignal("")
  const pushView = () => pushStatusView(pushStatus())
  const pushHttp = createPushHttp()
  let pushPlatform: PushPlatform | undefined
  let active = true

  const storedCategories = () => pushCategoriesFor(readNotificationPreferences())
  const storedFilter = () => pushFilterWire(readFilter())
  let readID = 0
  let saving = false
  const loadContent = async () => {
    if (saving) return
    const key = ++readID
    const choice = await readNotificationContent()
    if (!active || key !== readID) return
    setContent(choice)
    setContentBusy(false)
  }
  const changeContent = async (choice: NotificationContent) => {
    if (saving) return
    saving = true
    readID++
    setContentBusy(true)
    const saved = await writeNotificationContent(choice)
    saving = false
    if (saved) announceContentChange()
    if (!active) return
    setContentError(!saved)
    await loadContent()
  }
  const changeSound = (choice: AttentionSound) => {
    const saved = writeAttentionSound(choice)
    setSoundError(!saved)
    setSound(readAttentionSound())
  }
  const refresh = (event: StorageEvent) => {
    if (event.key === NOTIFICATION_STORAGE_KEY || event.key === null) notificationPreferences.reload()
    if (event.key === ATTENTION_SOUND_KEY || event.key === null) setSound(readAttentionSound())
    if (event.key === CONTENT_CHANGED_KEY || event.key === null) void loadContent()
  }
  const syncPush = async (platform: PushPlatform, register: boolean) => {
    setPushBusy(true)
    const status = await syncPushState(platform, pushHttp, register ? storedCategories : undefined, storedFilter)
    if (!active) return
    setPushStatus(status)
    setPushBusy(false)
  }
  const onReturn = (current: NotificationPermission | undefined) => {
    void loadContent()
    if (current === permission()) return
    setPermission(current)
    if (pushPlatform && !pushBusy() && !requesting()) void syncPush(pushPlatform, false)
  }
  onMount(() => {
    pushPlatform = browserPushPlatform()
    window.addEventListener("storage", refresh)
    onCleanup(onNotificationReturn(onReturn))
    onCleanup(() => window.removeEventListener("storage", refresh))
    void loadContent()
    void syncPush(pushPlatform, true)
  })
  onCleanup(() => { active = false })

  const togglePush = async () => {
    if (!pushPlatform || pushBusy()) return
    setPushBusy(true)
    const result = pushStatus() === "on" ? await disablePush(pushPlatform, pushHttp) : await enablePush(pushPlatform, pushHttp, storedCategories, storedFilter)
    if (!active) return
    setPermission(notificationPermission())
    setPushStatus(result.status)
    setPushError(result.message ?? "")
    setPushBusy(false)
  }

  const saveCategories = async () => {
    const platform = pushPlatform
    if (!platform || (pushStatus() !== "on" && !pushBusy())) return
    const result = await savePushCategories(platform, pushHttp, storedCategories, storedFilter)
    if (!active || result.status === "off") return
    setPushStatus(result.status)
    setPushError(result.message ?? "")
  }

  const update = async (category: AlertPreference, channel: NotificationChannel) => {
    notificationPreferences.toggle(category, channel)
    if (channel === "desktop") await saveCategories()
  }
  const reset = () => {
    notificationPreferences.store.setState(() => DEFAULT_NOTIFICATION_PREFERENCES)
    changeSound("off")
    void changeContent("full")
    void saveCategories()
  }
  props.registerReset?.(reset)
  onCleanup(() => props.registerReset?.(undefined))
  const systemAlerts = () => permission() === "granted" && Object.values(preferences()).some(entry => entry.desktop)
  const toggleSystemAlerts = async () => {
    if (requesting()) return
    const enable = !systemAlerts()
    if (notificationPermission() === "default") {
      setRequesting(true)
      const answer = await Notification.requestPermission().catch(notificationPermission)
      if (!active) return
      setRequesting(false)
      setPermission(answer)
    }
    if (notificationPermission() !== "granted") return
    const current = readNotificationPreferences()
    const channels = (category: AlertPreference) => ({ ...current[category], desktop: enable })
    notificationPreferences.store.setState(() => ({
      "agent-completed": channels("agent-completed"), "approval-requested": channels("approval-requested"),
      "task-failed": channels("task-failed"), "machine-offline": channels("machine-offline"), "quota-pace": channels("quota-pace"),
    }))
    await saveCategories()
  }
  const alertRow = (category: NotificationCategory, label: string, hint: string) => (
    <SettingsRow label={label} hint={hint}>
      <SwitchControl label={label} checked={preferences()[category]["in-app"]} onToggle={() => void update(category, "in-app")} />
    </SettingsRow>
  )

  return <>
    <SettingsGroup id="notification-attention-heading" title="Attention">
      {alertRow("approval-requested", "Needs your input", "In-app alerts for questions and decisions.")}
      {alertRow("agent-completed", "Task complete", "In-app alerts when a Session and all its work finish.")}
      <SettingsRow label="Task failed" hint="System alerts for failed work or a lost result.">
        <SwitchControl label="Task failed" checked={preferences()["task-failed"].desktop} onToggle={() => void update("task-failed", "desktop")} />
      </SettingsRow>
    </SettingsGroup>
    <SettingsGroup id="notification-delivery-heading" title="Delivery">
      <SettingsRow label="Attention sound" hint="Plays for new in-app alerts when browser audio is allowed.">
        <select aria-label="Attention sound" value={sound()} onChange={event => {
          const choice = event.currentTarget.value
          changeSound(choice === "glass" || choice === "felt" ? choice : "off")
          event.currentTarget.value = sound()
        }}>
          <option value="off">None</option><option value="glass">Glass</option><option value="felt">Felt</option>
        </select>
      </SettingsRow>
      <Show when={soundError()}><p class="preferences__alert" role="alert">Attention sound was not saved. Browser storage is unavailable.</p></Show>
      <SettingsRow label="System alerts" hint={describeNotificationPermission(permission())} hintID="system-alerts-status">
        <SwitchControl label="System alerts" describedBy="system-alerts-status" checked={systemAlerts()} disabled={requesting() || permission() === undefined || permission() === "denied"} onToggle={() => void toggleSystemAlerts()} />
      </SettingsRow>
      <SettingsRow label="Notification content" hint="Applies to new alerts on this browser’s lock screen, across accounts and after sign-out.">
        <Show when={content() !== undefined} fallback={<SettingsValue>Details hidden · browser storage unavailable</SettingsValue>}>
          <select aria-label="Notification content" aria-busy={contentBusy()} disabled={contentBusy()} value={content()} onChange={event => {
            const choice = event.currentTarget.value === "full" ? "full" : "hidden"
            event.currentTarget.value = content() ?? "hidden"
            void changeContent(choice)
          }}>
            <option value="full">Session title and status</option><option value="hidden">Hide details</option>
          </select>
        </Show>
      </SettingsRow>
      <Show when={contentError()}><p class="preferences__alert" role="alert">Notification content was not saved. Check browser storage and try again.</p></Show>
      <SettingsLink label="Voice & audio" hint="Preview voice samples and Live Control sounds." onOpen={(source) => props.onOpenVoice?.(source)} />
    </SettingsGroup>
    <SettingsMore summary="More">
    {alertRow("machine-offline", "Machine offline", "A paired machine stops reporting.")}
    {alertRow("quota-pace", "Quota pace", "A provider quota is almost out or on pace to run out.")}
    <Section
      id="notification-settings"
      category="Notifications"
      title="Notifications"
      hint="Notification settings for this browser."
    >
      <p class="field__hint">Categories control in-app notices and System alerts. With Push to this device on, each System switch also decides which alerts reach this device while YCoding is closed. If its subscription is missing, use Re-enable to restore alerts. Reopening a session never replays a past alert.</p>
      <div class="table-scroll">
        <table class="notification-table" aria-labelledby="notification-settings">
          <thead>
            <tr>
              <th scope="col">Event</th>
              <For each={NOTIFICATION_CHANNELS}>{(channel) => <th scope="col">{channel.label}</th>}</For>
            </tr>
          </thead>
          <tbody>
            <For each={NOTIFICATION_CATEGORIES}>
              {(category) => (
                <tr>
                  <th scope="row">
                    <span>{category.label}</span>
                    <span class="field__hint">{category.detail}</span>
                  </th>
                  <For each={NOTIFICATION_CHANNELS}>
                    {(channel) => (
                      <td>
                        <label class="switch">
                          <input
                            type="checkbox"
                            aria-label={`${category.label} via ${channel.label}`}
                            checked={preferences()[category.id][channel.id]}
                            onChange={() => void update(category.id, channel.id)}
                          />
                          <span class="visually-hidden">{channel.label}</span>
                        </label>
                      </td>
                    )}
                  </For>
                </tr>
              )}
            </For>
          </tbody>
        </table>
      </div>
      <div class="defs">
        <div class="defs__row">
          <span class="defs__key">Push to this device</span>
          <span class="defs__value">
            <button type="button" class="button button--secondary button--small"
              aria-label="Push to this device" aria-describedby="push-device-status"
              aria-pressed={pushView().pressed} disabled={pushBusy() || pushView().disabled}
              onClick={() => void togglePush()}>{pushBusy() ? "Checking…" : pushView().label}</button>
            <span id="push-device-status" class="field__hint" role="status" aria-live="polite">{pushError() || pushView().detail}</span>
          </span>
        </div>
      </div>
    </Section>
    {props.children}
    </SettingsMore>
  </>
}
