import { createMutation } from "@tanstack/solid-query"
import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"
import { pwaInstall } from "../../../../pwa/install"
import { InstallPWAButton } from "../../../../pwa/install-button"
import { appUpdate } from "../../../../pwa/update"
import { keepAwakeBatteryCaution, keepAwakeView } from "../../../keep-awake"
import type { DiagnosticTrace, LatencySample } from "../../../latency"
import type { Monitoring } from "../../../monitoring"
import { keepAwakeState, usageRead } from "../../../queries"
import { createRemoteQuery } from "../../../query"
import { machineUpdateRows, type MachineUpdateState } from "../../../update-state"
import { connectionLabel, summarizeConnection, workspaceLabels } from "../../../view-model"
import { AppNotes, LatencySettings } from "../../settings"
import { activityCounts } from "../../team-model"
import { createDocumentVisibility } from "../../visibility"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { PageList } from "./paging"
import { Code, dateLabel, Pick, SignalPlot, SwitchRow, useDetail } from "./shared"
import { selectedTeam } from "./team"

const figure = (value?: number, unit = "") => value === undefined ? "no reading" : `${value.toLocaleString(undefined, { maximumFractionDigits: 2 })}${unit}`
const windowText = (entry: { generatedAtMs?: number; windowStartMs?: number }) => `From ${dateLabel(entry.windowStartMs)} · Published ${dateLabel(entry.generatedAtMs)}`

function useSystem(phone: PhoneProps) {
  const detail = useDetail(phone)
  const remote = detail.remote
  const state = detail.state
  const visible = createDocumentVisibility()
  const reachable = createMemo(() => detail.online() && visible() && !!remote.scope())
  const machine = createMemo(() => state().devices.find(device => device.id === state().activeDeviceID))
  const name = () => machine() ? remote.deviceName(machine()!) : "Choose a machine"
  const connection = createMemo(() => summarizeConnection(state().connection))
  const transport = remote.select(value => value.transport)
  const live = createMemo(() => detail.session() && state().live?.sessionID === detail.session()?.id ? state().live : undefined)
  const status = () => {
    const current = transport()
    if (current.kind === "closed") return `${current.code} · ${current.reason}`
    if (current.kind === "reconnecting") return `Reconnect ${current.attempt} · ${current.delayMs} ms`
    if (current.kind === "connecting") return `Attempt ${current.attempt}`
    return connectionLabel(state().connection, current)
  }
  return { ...detail, phone, visible, reachable, machine, name, connection, transport, live, status }
}

type SystemData = ReturnType<typeof useSystem>
type Page = { host: SystemData }

function useBuild(host: SystemData) {
  const remote = host.remote
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.machineUpdate(remote.scope(), host.reachable()))
  const state = createMemo((): MachineUpdateState => {
    if (!host.online()) return { read: "idle" }
    const result = query()
    if (result.isError) return { read: "error", message: result.error.message }
    return result.data ?? { read: result.isFetching ? "loading" : "idle" }
  })
  const status = createMemo(() => { const result = state(); return result.read === "ready" ? result.status : undefined })
  const label = () => status()?.available ? `${status()?.available} available` : status()?.running ?? (state().read === "loading" ? "Checking…" : "Version unknown")
  return { query, state, status, label }
}

function RuntimeHistory(props: { value: Monitoring }) {
  const tasks = () => props.value.tasks
  const provider = () => props.value.provider
  const history = () => props.value.historical
  return <>
    <Show when={tasks()}>{row => <>
      <PhoneSection title="Managed tasks"/>
      <p class="pd-detail">{row().availability} · {windowText(row())}</p>
      <Show when={row().availability !== "unavailable"}>
        <p class="pd-fact">Retained {figure(row().samples)} · Active {figure(row().nonterminal)} · Completed {figure(row().completed)} · Failed {figure(row().failed)} · Cancelled {figure(row().cancelled)} · Lost {figure(row().lost)} · Unknown {figure(row().unknown)}</p>
      </Show>
    </>}</Show>
    <Show when={provider()}>{row => <>
      <PhoneSection title="Provider requests"/>
      <p class="pd-detail">{row().availability} · {windowText(row())}</p>
      <Show when={row().availability !== "unavailable"}>
        <p class="pd-fact">Requests {figure(row().samples)} · Completed {figure(row().completed)} · Failed {figure(row().failed)} · Cancelled {figure(row().cancelled)}</p>
        <p class="pd-fact">First token p95 {figure(row().firstTokenP95Ms, " ms")} ({figure(row().firstTokenSamples)} samples)<br/>Total p95 {figure(row().totalP95Ms, " ms")} ({figure(row().totalSamples)} samples)<br/>Generation {figure(row().generationTokensPerSecond, " tokens/s")} ({figure(row().generationSamples)} samples)</p>
      </Show>
    </>}</Show>
    <PhoneSection title="Operational history"/>
    <p class="pd-detail">{history().availability} · {windowText(history())}</p>
    <Show when={history().availability !== "unavailable"}>
      <p class="pd-fact">Runtime {history().version ?? "version unknown"} · Build {history().build ?? "ID missing"} · Generation {figure(history().runtimeGeneration)} · Dropped samples {figure(history().droppedSamples)}</p>
      <PageList items={history().rows} fallback={<PhoneNotice>No metrics in this window.</PhoneNotice>}>{item => <article class="pd-fact">
        <strong>{item.metric} · {item.unit}{item.cohort && ` · ${item.cohort}`}</strong>
        {item.samples} samples · {item.failures} failures<br/>
        Mean {figure(item.mean)} · p50 {figure(item.p50)} · p95 {figure(item.p95)}
        <p class="pd-detail">{windowText(item)} · Last observed {dateLabel(item.lastObservedAtMs)}</p>
      </article>}</PageList>
      <Show when={history().incidents.length}>
        <PhoneSection title="Runtime incidents"/>
        <PageList items={history().incidents}>{item => <article class="pd-fact"><strong>{item.metric} · {item.outcome}</strong>{dateLabel(item.atMs)} · {item.class} · {item.occurrences} occurrences · {item.precedingSamples} preceding samples · {item.keyMatches} matches</article>}</PageList>
      </Show>
      <Show when={history().regressions.length}>
        <PhoneSection title="Possible regressions"/>
        <PageList items={history().regressions}>{item => <article class="pd-fact"><strong>{item.metric} · {figure(item.changeFraction * 100, "%")}</strong>{item.baselineVersion} {item.baselineBuild} · {item.baselineSamples} baseline and {item.currentSamples} current samples in {item.matchedHours} matched hours. Workload {figure(item.workload)}.</article>}</PageList>
      </Show>
    </Show>
  </>
}

function Runtime(props: Page) {
  const host = props.host
  const phone = host.phone
  const remote = host.remote
  const groups = remote.select(state => state.sessionGroups)
  const workspace = createMemo(() => workspaceLabels(groups()).get(phone.workspaceID ?? host.state().selectedWorkspaceID ?? ""))
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.monitoring(remote.scope(), host.reachable()))
  const reading = createMemo(() => usageRead(query()))
  const report = createMemo(() => reading().data)
  const live = () => report()?.live
  const samples = createMemo(() => live()?.cpuPct === undefined ? [] : [live()?.cpuPct])
  const shells = createMemo(() => {
    const team = selectedTeam(host)
    if (!team) return undefined
    const counts = activityCounts(team)
    if (counts.shells === undefined) return undefined
    return `${counts.shells}${counts.partialShells ? "+" : ""}`
  })
  const notice = () => !host.online() ? report() ? "Offline · last reading." : "Connect a machine to read the runtime."
    : reading().status === "unsupported" ? "Update YCoding on this machine to read runtime health."
    : reading().status === "loading" ? "Reading runtime health…" : reading().status === "error" ? `${reading().message} ${report() ? "Showing the last reading." : ""}` : undefined
  const summary = () => {
    const build = useBuild(host)
    return <div aria-busy={build.query().isFetching}>
      <p class="pd-prose">Local runtime and remote connections</p>
      <PhoneRow title={host.name()} value={host.connection().label} icon="laptop" onClick={() => phone.go("machines")}/>
      <PhoneRow title="Workspace" icon="folder" value={workspace() ?? "Choose"} popup onClick={() => phone.showSheet("spaces")}/>
      <PhoneRow title="Runtime" value={live()?.state ?? "Health unknown"} icon="run" tone="info" onClick={() => phone.go("monitor")}/>
      <PhoneRow title="Services" value={host.status()} icon="server" onClick={() => phone.go("status")}/>
      <PhoneRow title="Version" value={build.label()} icon="package" onClick={() => phone.go("update")}/>
    </div>
  }
  return <div aria-busy={query().isFetching}>
    <Show when={phone.id === "monitor"} fallback={summary()}>
      <section class="pd-chart" aria-label="Runtime CPU">
        <header><strong>{figure(live()?.cpuPct, "%")}</strong><span>CPU</span></header>
        <SignalPlot label="Latest CPU observation" values={samples()} format={value => `${figure(value, "%")} · ${dateLabel(live()?.observedAtMs)}`} empty="No CPU reading"/>
      </section>
      <p class="pd-prose">{host.name()} · {live()?.state ?? "No health reading"} · {dateLabel(live()?.observedAtMs)}</p>
      <PhoneRow title="CPU" icon="run" value={figure(live()?.cpuPct, "%")} onClick={() => phone.go("system")}/>
      <PhoneRow title="Resident memory" icon="run" value={live()?.rssBytes === undefined ? "No memory reading" : figure(live()!.rssBytes! / 1048576, " MiB")} onClick={() => phone.go("system")}/>
      <PhoneRow title="Live connections" icon="run" value={host.transport().kind} detail="This browser’s relay connection" onClick={() => phone.go("status")}/>
      <PhoneRow title="Active shells" icon="terminal" tone="tool" value={shells() ?? "Inspect"} onClick={() => phone.go("shells", { sessionID: host.session()?.id })}/>
    </Show>
    <Show when={notice()}><PhoneNotice error={reading().status === "error"}>{notice()}</PhoneNotice></Show>
    <PhoneRow title="Refresh runtime" icon="refresh" disabled={!host.reachable() || query().isFetching} onClick={() => void query().refetch({ cancelRefetch: false })}/>
    <Show when={phone.id === "monitor" && report()}>{data => <RuntimeHistory value={data()}/>}</Show>
  </div>
}

function Connection(props: Page) {
  const host = props.host
  const remote = host.remote
  const phone = host.phone
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.keepAwake(remote.scope(), host.reachable()))
  const change = createMutation(() => remote.queries.keepAwakeMutation(remote.scope()), () => remote.store.queryClient)
  const awake = createMemo(() => keepAwakeView({ keepAwake: keepAwakeState(query()), reachable: host.online() }))
  const stream = () => host.current() ? "Current" : host.live()?.status ?? "No chat"
  return <div aria-busy={query().isFetching || change.isPending}>
    <p class="pd-prose">{host.name()} · {host.status()}</p>
    <PhoneRow title="Runtime" value={host.connection().label} icon="run" tone="info" onClick={() => phone.go("monitor")}/>
    <PhoneRow title="Event stream" value={stream()} icon="run" onClick={() => host.session() ? phone.go("timeline", { sessionID: host.session()?.id }) : phone.tab("sessions")}/>
    <SwitchRow title="Keep awake" value={awake().checked} disabled={awake().disabled || !host.reachable() || query().isFetching || change.isPending} onChange={enabled => change.mutate(enabled)}/>
    <PhoneRow title="Diagnostics" icon="file" value="Inspect" onClick={() => phone.go("debug")}/>
    <Show when={host.live()?.cause}>{cause => <PhoneNotice error>{cause().stage} · {cause().code}: {cause().message}</PhoneNotice>}</Show>
    <Show when={host.state().lastRelayDrop}>{drop => <PhoneNotice>Last relay drop · {drop().code} {drop().reason}</PhoneNotice>}</Show>
    <PhoneNotice error={awake().alert}>{awake().label} · {awake().detail}</PhoneNotice>
    <Show when={awake().checked}><p class="pd-prose">{keepAwakeBatteryCaution}</p></Show>
    <Show when={awake().retry || awake().alert}><PhoneButton tone="secondary" disabled={!host.reachable() || awake().busy} busy={query().isFetching} onClick={() => void query().refetch({ cancelRefetch: false })}>Retry Keep awake</PhoneButton></Show>
    <details class="pd-embed"><summary>About sleep controls</summary><p class="pd-prose">{awake().caveat}</p></details>
    <PhoneRow title="Remote connection" value={host.name()} icon="plug" onClick={() => phone.go("remote", { itemID: host.machine()?.id })}/>
    <Show when={host.online()} fallback={<PhoneRow title="Runtime recovery" icon="refresh" onClick={() => phone.go("repair")}/>}>
      <PhoneSection title="Connection details"/>
      <PhoneRow title="Relay transport" value={host.transport().kind} icon="server"/>
      <PhoneRow title="Session list" value={host.state().sessionListStatus === "ready" ? `${host.state().advertised.length} loaded` : host.state().sessionListStatus} icon="chat" onClick={() => phone.tab("sessions")}/>
    </Show>
  </div>
}

function Recovery(props: Page) {
  const host = props.host
  const phone = host.phone
  const [busy, setBusy] = createSignal(false)
  const retry = async () => {
    if (busy()) return
    const owner = host.state().owner?.id
    const target = host.machine()?.id
    const generation = host.state().generation
    setBusy(true)
    await host.remote.store.load()
    setBusy(false)
    const device = host.machine()
    if (!device || device.id !== target || device.status !== "active" || !device.online || host.online() || owner !== host.state().owner?.id || generation !== host.state().generation) return
    if (host.transport().kind === "closed" || host.transport().kind === "idle") host.remote.store.connect(device.id)
  }
  return <>
    <p class="pd-prose">{host.connection().detail}</p>
    <Show when={host.state().lastRelayDrop}>{drop => <PhoneNotice error>Relay {drop().code} · {drop().reason}</PhoneNotice>}</Show>
    <Show when={host.live()?.cause}>{cause => <PhoneNotice error>{cause().stage} · {cause().code}: {cause().message}</PhoneNotice>}</Show>
    <PhoneRow title={host.online() ? "Connection status" : "Retry connection"} icon="refresh" value={busy() ? "Checking…" : host.machine() ? host.name() : "Check account"} disabled={busy() || host.transport().kind === "connecting"} onClick={() => host.online() ? phone.go("status") : void retry()}/>
    <PhoneRow title="Use repair session" value={host.session() ? "Open" : "Choose"} icon="chat" onClick={() => host.session() ? phone.openSession(host.session()!.id) : phone.tab("sessions")}/>
    <PhoneRow title="Review diagnostics" value="Read" icon="file" onClick={() => phone.go("debug")}/>
    <PhoneRow title="Choose another host" value="Pick" icon="devices" onClick={() => phone.go("machines")}/>
    <p class="pd-prose">If the service stopped, open YCoding on the selected machine. This browser cannot start a local service.</p>
    <Code title="On the connected machine" text={"ycoding service status\nycoding remote status"}/>
    <PhoneRow title="Start YCoding" icon="play" onClick={() => phone.go("start")}/>
  </>
}

function useReadings(host: SystemData) {
  const latency = host.remote.store.latency
  const [report, setReport] = createSignal(latency.snapshot())
  createEffect(on([host.visible, host.remote.scope], ([visible]) => {
    if (!visible) return
    setReport(latency.snapshot())
    let frame: number | undefined
    const release = latency.subscribe(() => {
      if (frame !== undefined) return
      frame = requestAnimationFrame(() => { frame = undefined; setReport(latency.snapshot()) })
    })
    onCleanup(() => { release(); if (frame !== undefined) cancelAnimationFrame(frame) })
  }))
  return report
}

function logLine(item: DiagnosticTrace) {
  if (item.kind === "create") return `Session creation · ${item.phase}${item.cause ? ` · ${item.cause}` : ""}`
  if (item.kind === "request") return `${item.operation} · ${item.outcome} · ${item.totalMs} ms${item.reason ? ` · ${item.reason}` : ""}`
  switch (item.phase) {
    case "connecting": return `Connecting · attempt ${item.attempt}`
    case "reconnecting": return `Reconnecting · attempt ${item.attempt} · ${item.delayMs} ms`
    case "established": return `Connected · v${item.revision} · ${item.mapping} · ${item.elapsedMs} ms`
    default: return `Closed by ${item.initiator} · ${item.code} · ${item.reason}`
  }
}

function sampleLine(item: LatencySample) {
  if (item.kind === "request") return `${item.operation} · ${item.outcome} · ${item.totalMs} ms · queue ${item.queueMs} ms · settlement ${figure(item.settlementMs, " ms")}${item.reason ? ` · ${item.reason}` : ""}`
  return `${item.kind === "client" ? item.metric : "Browser long task"} · ${item.durationMs} ms`
}

function Diagnostics(props: Page) {
  const host = props.host
  const phone = host.phone
  const report = useReadings(host)
  const [filter, setFilter] = createSignal("request")
  const rows = createMemo(() => report().samples.filter(row => row.kind === filter()))
  const values = createMemo(() => rows().map(item => item.kind === "request" ? item.totalMs : item.durationMs))
  const latest = () => report().samples.findLast(item => item.kind === "request")
  if (phone.id === "scrap") return <>
    <p class="pd-prose">Recent runtime events · this tab</p>
    <PageList items={report().trace.toReversed()} fallback={<PhoneNotice>No connection events have been recorded in this tab.</PhoneNotice>}>{event => <article class="pd-fact"><strong>{logLine(event)}</strong>{event.at}</article>}</PageList>
    <PhoneRow title="Details" icon="file" value="Inspect" onClick={() => phone.go("debug")}/>
    <PhoneRow title="Runtime incidents" icon="run" onClick={() => phone.go("monitor")}/>
    <p class="pd-detail">This browser records connection, request and Session creation events. Full service logs stay on the computer.</p>
  </>
  return <>
    <PhoneRow title="Runtime logs" icon="history" value={`${report().trace.length} events`} onClick={() => phone.go("scrap")}/>
    <PhoneRow title="Latency" value={figure(latest()?.totalMs, " ms")} icon="run" tone="info" onClick={() => phone.go("monitor")}/>
    <PhoneRow title="Configuration" icon="settings" value="View" onClick={() => phone.go("setapp")}/>
    <PhoneRow title="Check for updates" icon="refresh" value="Open" onClick={() => phone.go("update")}/>
    <PhoneSection title="Timing samples"/>
    <Pick title="Measurement" value={filter()} options={[{ id: "request", label: "Requests" }, { id: "client", label: "Client" }, { id: "long-task", label: "Long tasks" }]} onChange={setFilter}/>
    <section class="pd-chart" aria-label="Timing samples">
      <header><strong>{figure(values().at(-1), " ms")}</strong><span>This tab</span></header>
      <SignalPlot label="Recorded durations" values={values()} format={(_, index) => `${rows()[index]?.at} · ${sampleLine(rows()[index]!)}`} empty={filter() === "long-task" && !report().longTasksSupported ? "Long tasks aren’t reported in this browser." : "No measurements yet"}/>
    </section>
    <p class="pd-detail">Queue time is local. Settlement includes the network, relay and machine. It doesn’t isolate model time or screen paint.</p>
    <div class="pd-embed phone-diagnostics"><LatencySettings showConsent={false}/></div>
    <PhoneRow title="Connection status" value={host.status()} icon="plug" onClick={() => phone.go("status")}/>
    <PhoneRow title="Runtime recovery" value="Open" icon="refresh" onClick={() => phone.go("repair")}/>
  </>
}

function App(props: Page) {
  const host = props.host
  const phone = host.phone
  const build = useBuild(host)
  const [hash, setHash] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const [message, setMessage] = createSignal<string>()
  const status = () => appUpdate.applying() ? "Updating…" : appUpdate.pending() ? appUpdate.blocked() ? "Waiting on unsent work" : appUpdate.dismissed() ? "Update waiting" : "Update ready" : "No update waiting"
  const mode = () => pwaInstall.isInstalled() ? "Installed app" : "Browser"
  onMount(() => {
    const workers = navigator.serviceWorker
    if (!workers) return
    const receive = (event: MessageEvent<unknown>) => {
      if (!event.source || event.source !== workers.controller || !event.data || typeof event.data !== "object" || !("type" in event.data) || event.data.type !== "ycoding:build" || !("build" in event.data)) return
      const id = event.data.build
      if (typeof id === "string" && /^[a-f0-9]{16}$/.test(id)) setHash(id)
    }
    const resolve = () => { setHash(undefined); workers.controller?.postMessage({ type: "ycoding:build" }) }
    workers.addEventListener("message", receive)
    workers.addEventListener("controllerchange", resolve)
    resolve()
    onCleanup(() => { workers.removeEventListener("message", receive); workers.removeEventListener("controllerchange", resolve) })
  })
  const check = async () => {
    if (busy() || appUpdate.applying()) return
    setBusy(true)
    setMessage(undefined)
    const registration = await navigator.serviceWorker?.getRegistration().catch(() => undefined)
    if (registration) {
      const outcome = await registration.update().then(() => registration.installing ? "Downloading the Web update…" : "Web client checked.", () => "Web update check failed. Check your network and retry.")
      setMessage(outcome)
    } else setMessage("No Web updater is registered here. Open YCoding over a secure connection in a supported browser.")
    setBusy(false)
  }
  return <div aria-busy={build.query().isFetching || busy()}>
    <Show when={phone.id === "setapp"} fallback={<>
      <p class="pd-prose">This page updates the Web app only. Installation on {host.machine() ? host.name() : "the computer"} is separate.</p>
      <PhoneRow title="Web client" icon="globe" value={mode()} detail={hash() ? `Service worker · ${hash()}` : "Build not reported"}/>
      <PhoneRow title="Check for updates" icon="refresh" value={busy() ? "Checking…" : "Refresh"} disabled={busy() || appUpdate.applying()} onClick={() => void check()}/>
      <PhoneRow title="Installation log" value="Open" icon="history" onClick={() => phone.go("debug")}/>
      <PhoneNotice>{status()}</PhoneNotice>
      <Show when={appUpdate.pending()}>
        <PhoneNotice>{appUpdate.blocked() ? "Send or clear unsent work, then update." : "Update reloads this page. Connected machines keep running."}</PhoneNotice>
        <div class="pd-actions">
          <Show when={!appUpdate.dismissed()}><PhoneButton tone="secondary" disabled={appUpdate.applying()} onClick={appUpdate.dismiss}>Later</PhoneButton></Show>
          <PhoneButton busy={appUpdate.applying()} onClick={() => appUpdate.apply()}>Update</PhoneButton>
        </div>
      </Show>
      <PhoneSection title="Connected machine"/>
      <Show when={build.status()} fallback={<PhoneNotice>{(() => { const read = build.state(); return read.read === "error" ? read.message : read.read === "idle" ? "Connect a machine to read its update status." : "Reading update status…" })()}</PhoneNotice>}>{value => <For each={machineUpdateRows(value())}>{entry => <p class="pd-fact"><strong>{entry[0]}</strong>{entry[1]}</p>}</For>}</Show>
      <PhoneRow title="Refresh machine status" icon="refresh" disabled={!host.reachable() || build.query().isFetching} onClick={() => void build.query().refetch({ cancelRefetch: false })}/>
      <p class="pd-prose">Install and restart on that computer. For an installer-managed copy, run <code>ycoding update</code> there.</p>
    </>}>
      <PhoneRow title="Connection" value={host.connection().label} icon="plug" onClick={() => phone.go("status")}/>
      <PhoneRow title="Updates" value={appUpdate.pending() ? status() : build.label()} icon="refresh" onClick={() => phone.go("update")}/>
      <PhoneRow title="Start source" value="Choose" icon="play" onClick={() => phone.go("start")}/>
      <PhoneRow title="Diagnostics" value="Open" icon="file" onClick={() => phone.go("debug")}/>
      <section class="pd-embed" aria-labelledby="system-application-heading">
        <h2 id="system-application-heading">Application</h2>
        <div class="phone-row phone-app-mode"><span class="phone-row__text"><strong>App mode</strong><small>{hash() ? `Service worker · ${hash()}` : "Build not reported"}</small></span><span role="status">{mode()}</span></div>
        <div class="phone-install"><InstallPWAButton/></div>
      </section>
      <details class="pd-embed phone-app-notes"><summary>More</summary><div class="defs"><AppNotes/></div></details>
    </Show>
    <Show when={message()}><PhoneNotice>{message()}</PhoneNotice></Show>
  </div>
}

export function System(props: PhoneProps) {
  const host = useSystem(props)
  return <Switch>
    <Match when={props.id === "system" || props.id === "monitor"}><Runtime host={host}/></Match>
    <Match when={props.id === "debug" || props.id === "scrap"}><Diagnostics host={host}/></Match>
    <Match when={props.id === "update" || props.id === "setapp"}><App host={host}/></Match>
    <Match when={props.id === "repair"}><Recovery host={host}/></Match>
    <Match when={props.id === "status"}><Connection host={host}/></Match>
  </Switch>
}
