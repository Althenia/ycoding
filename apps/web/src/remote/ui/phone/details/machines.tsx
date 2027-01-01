import { deviceAliasLimit, deviceNameLimit, enrollmentCodePattern, parseDeviceAliasRequest, type PendingEnrollment, type RemoteDeviceInfo } from "@ycoding-ai/remote"
import { batch, createEffect, createMemo, createSignal, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"
import { appUpdate } from "../../../../pwa/update"
import { createRemoteHttp } from "../../../http"
import { readRememberedMachine } from "../../../preferences"
import { enrollmentInstructions, summarizeConnection, type EnrollmentInstructions } from "../../../view-model"
import { runtimeName, useAgentSettings } from "../../agent-settings"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { RemoveRevokedDevices, useSwitchHold } from "./access"
import { PageList } from "./paging"
import { Code, Confirm, dateLabel, Search, useActionHold, useDetail } from "./shared"

function useMachines(phone: PhoneProps) {
  const detail = useDetail(phone)
  const remote = detail.remote
  const store = remote.store
  const hold = useSwitchHold(phone)
  const devices = remote.select(state => state.devices)
  const owner = remote.select(state => state.owner?.id)
  const active = remote.select(state => state.activeDeviceID)
  const current = createMemo(() => devices().find(device => device.id === active()))
  const selected = createMemo(() => devices().find(device => device.id === (phone.target.itemID ?? active())))
  const connection = createMemo(() => summarizeConnection(detail.state().connection))
  const [loading, setLoading] = createSignal(false)
  const refresh = async () => {
    if (loading()) return
    setLoading(true)
    await store.load()
    setLoading(false)
  }
  const open = (id?: string) => phone.go("remote", { itemID: id })
  return { ...detail, store, phone, owner, active, devices, current, selected, hold, connection, refresh, loading, open }
}

type Machines = ReturnType<typeof useMachines>
type Page = { data: Machines }

function DeviceList(props: Page) {
  const data = props.data
  const phone = data.phone
  const [term, setTerm] = createSignal("")
  const rows = createMemo(() => data.devices().filter(item => `${item.name} ${item.alias ?? ""} ${item.id}`.toLowerCase().includes(term().trim().toLowerCase())))
  const count = () => data.devices().filter(device => device.status === "active" && device.online).length
  return <>
    <p class="pd-prose">{data.owner() ? `${count()} ${count() === 1 ? "machine" : "machines"} online` : data.connection().detail}</p>
    <Show when={data.devices().length > 5}><Search label="Search machines" value={term()} onChange={setTerm}/></Show>
    <PageList items={rows()} fallback={<Show when={data.owner()}><PhoneNotice>{term() ? "No matching machines." : "Pair a machine to connect."}</PhoneNotice></Show>}>{device => {
      const selected = () => device.id === data.active()
      const status = () => device.status === "revoked" ? "Revoked" : selected() && data.online() ? "Current" : device.online ? "Online" : "Offline"
      const name = () => data.remote.deviceName(device)
      const repeated = () => data.devices().some(row => row.id !== device.id && data.remote.deviceName(row) === name())
      return <PhoneRow title={name()} label={repeated() ? `${name()} · ${device.id}` : name()} detail={repeated() ? device.id : selected() && !data.online() ? data.connection().label : undefined} icon="laptop" tone={selected() ? "info" : "muted"} value={status()} onClick={() => data.open(device.id)}/>
    }}</PageList>
    <PhoneRow title="Pair device" icon="plus" value="Add" onClick={() => phone.go("pair")}/>
    <PhoneRow title="Start source" icon="server" value="Choose" onClick={() => phone.go("start")}/>
    <RemoveRevokedDevices/>
    <Pair data={data}/>
  </>
}

function Launch(props: Page) {
  const data = props.data
  const phone = data.phone
  const agent = useAgentSettings()
  const remembered = () => {
    const saved = readRememberedMachine()
    const device = data.devices().find(item => item.id === saved && item.status === "active")
    return device ? data.remote.deviceName(device) : undefined
  }
  return <div aria-busy={agent.reading()}>
    <p class="pd-prose">Launch preferences</p>
    <PhoneRow title="Default runtime" value={agent.reading() && !agent.status() ? "Checking…" : runtimeName(agent.status()?.runtime)} icon="server" onClick={() => phone.go("system")}/>
    <PhoneRow title="Remote machine" value={remembered() ?? "Choose"} icon="laptop" onClick={() => phone.go("machines")}/>
    <PhoneRow title="Open local folder" value="Choose" icon="folder" onClick={() => phone.go("directory")}/>
    <PhoneNotice>This browser remembers the machine you connect to. Folders belong to that machine.</PhoneNotice>
    <PhoneSection title="Start on the computer"/>
    <Code title="In the project folder" text="ycoding"/>
    <p class="pd-prose">To use a separate runtime, start YCoding with <code>--standalone</code> on that computer. Pair it there before connecting.</p>
    <PhoneRow title="Pair device" icon="plus" onClick={() => phone.go("pair")}/>
  </div>
}

function Device(props: Page & { device: RemoteDeviceInfo }) {
  const data = props.data
  const phone = data.phone
  const id = props.device.id
  const owner = data.owner()
  const current = () => owner && data.owner() === owner && data.selected()?.id === id ? data.selected() : undefined
  const active = () => data.active() === id
  const revoked = () => props.device.status === "revoked"
  const name = () => data.remote.deviceName(props.device)
  const label = () => active() ? data.connection().label : revoked() ? "Revoked" : props.device.online ? "Online" : "Offline"
  const [draft, setDraft] = createSignal<string>()
  const [confirm, setConfirm] = createSignal<{ version: string; action: "disconnect" | "revoke" | "remove" }>()
  const [busy, setBusy] = createSignal(false)
  const [failure, setFailure] = createSignal<string>()
  const [stale, setStale] = createSignal(false)
  const version = createMemo(() => JSON.stringify([owner, data.active(), data.state().generation, id, props.device.status, props.device.alias, props.device.createdAt]))
  const selected = () => confirm()?.version === version() ? confirm()?.action : undefined
  const alias = () => (draft() ?? "").trim()
  const parsed = () => parseDeviceAliasRequest({ alias: alias() === props.device.name || !alias() ? null : alias() })
  const disabled = () => !current() || busy() || stale() || data.loading()
  const changing = () => !!data.hold() && active()
  const locked = () => disabled() || draft() !== undefined || !!selected()
  const save = async () => {
    const value = parsed()
    if (disabled() || revoked() || draft() === undefined || !value.ok) return
    const owns = data.ticket()
    setBusy(true)
    setFailure(undefined)
    const result = await data.store.setDeviceAlias(id, value.value.alias)
    setBusy(false)
    if (!owns() || !current()) return
    if (!result.ok || (current()?.alias ?? null) !== value.value.alias) {
      setFailure(result.ok ? "The name change was not confirmed. Check the account before retrying." : result.message)
      setStale(true)
      return
    }
    setDraft(undefined)
    phone.notify(`Saved ${name()}.`)
  }
  const refresh = async () => {
    if (data.loading() || busy()) return
    const snapshot = data.devices()
    setConfirm(undefined)
    await data.refresh()
    if (data.devices() !== snapshot) { setFailure(undefined); setStale(false) }
    else if (stale()) setFailure("The device list was not refreshed. Check the connection and try again.")
  }
  const change = async () => {
    const action = selected()
    if (!action || disabled() || changing()) return
    if (action === "disconnect" && active()) { data.store.disconnect(); return }
    if (action === "disconnect" || (action === "remove") !== revoked()) return
    const owns = data.ticket()
    setBusy(true)
    setFailure(undefined)
    const result = action === "remove" ? await createRemoteHttp().removeRevokedDevices(id) : await data.store.revokeDevice(id)
    if (result.ok && action === "remove" && owner === data.owner()) await data.refresh()
    setConfirm(undefined)
    setBusy(false)
    if (!owns()) return
    if (!result.ok) {
      setFailure(`${result.message} Check the account before retrying.`)
      setStale(true)
      return
    }
    if (action === "remove" ? !!current() : current()?.status === "active") {
      setFailure("Request accepted. Refresh the device list to see its current status.")
      setStale(true)
      return
    }
    phone.notify(action === "remove" ? "Revoked device removed." : "Device access revoked.")
  }
  const connecting = () => active() && (data.state().connection.kind === "connecting" || data.state().transport.kind === "reconnecting")
  const mayConnect = () => !locked() && !revoked() && !connecting() && props.device.online && (active() || !data.hold())
  onCleanup(appUpdate.holdWhile(() => busy() || draft() !== undefined))
  return <>
    <p class="pd-prose">{name()} · {id}</p>
    <PhoneRow title="Connection" icon="plug" value={label()} onClick={active() ? () => phone.go("status") : undefined}/>
    <PhoneRow title="Target" icon="laptop" value={name()} onClick={() => phone.go("machines")}/>
    <PhoneRow title="Pair device" value="Add" icon="plus" onClick={() => phone.go("pair")}/>
    <Show when={!revoked()} fallback={<PhoneNotice>This machine was revoked. Pair it again to restore access.</PhoneNotice>}>
      <Show when={active() && data.online()} fallback={<>
        <PhoneButton disabled={!mayConnect()} onClick={() => { if (mayConnect()) data.store.connect(id) }}>{connecting() ? "Connecting…" : active() ? "Reconnect" : "Connect"}</PhoneButton>
        <Show when={!props.device.online}><PhoneNotice>Run <code>ycoding remote connect</code> on {name()}, then refresh devices.</PhoneNotice></Show>
      </>}>
        <PhoneRow title="Disconnect" icon="plug" disabled={locked() || changing()} onClick={() => setConfirm({ action: "disconnect", version: version() })}/>
      </Show>
    </Show>
    <Show when={data.hold()}><PhoneNotice>{data.hold()}</PhoneNotice></Show>
    <PhoneRow title="Refresh devices" icon="refresh" disabled={busy() || data.loading()} onClick={() => void refresh()}/>
    <p class="pd-fact"><strong>{props.device.name}</strong>Paired {dateLabel(props.device.createdAt)}<br/>Last seen · {dateLabel(props.device.lastSeenAt)}</p>
    <Show when={!revoked()}>
      <Show when={draft() !== undefined} fallback={<PhoneRow title="Rename device" icon="edit" disabled={locked()} onClick={() => setDraft(name())}/>}>
        <form onSubmit={event => { event.preventDefault(); void save() }}>
          <label class="phone__field">Device name<input disabled={busy()} value={draft() ?? ""} placeholder={props.device.name} maxlength={deviceAliasLimit} onInput={event => setDraft(event.currentTarget.value)}/></label>
          <p class="pd-detail">Leave blank to use the original name. Up to {deviceAliasLimit} characters.</p>
          <div class="pd-actions"><PhoneButton tone="secondary" disabled={busy()} onClick={() => setDraft(undefined)}>Cancel</PhoneButton><PhoneButton type="submit" busy={busy()} disabled={disabled() || !parsed().ok}>Save</PhoneButton></div>
        </form>
      </Show>
    </Show>
    <PhoneRow title={revoked() ? "Remove revoked device" : "Revoke device"} icon="trash" tone="danger" disabled={locked() || changing()} onClick={() => setConfirm({ action: revoked() ? "remove" : "revoke", version: version() })}/>
    <Show when={selected()}>{action => <Confirm title={`${action() === "disconnect" ? "Disconnect from" : action() === "remove" ? "Remove" : "Revoke"} ${name()}?`} submit={action() === "disconnect" ? "Disconnect" : action() === "remove" ? "Remove revoked device" : "Revoke device"} busy={busy()} disabled={disabled() || changing()} onCancel={() => setConfirm(undefined)} onConfirm={() => void change()}>
      {id} · {action() === "disconnect" ? "Only this browser disconnects. Running Sessions continue." : action() === "remove" ? "Remove this revoked entry from your account. This cannot be undone." : "It loses access to this account. Pair it again to reconnect."}
    </Confirm>}</Show>
    <Show when={failure()}><PhoneNotice error>{failure()}</PhoneNotice></Show>
    <p class="pd-prose">Manage the remote connection on the computer with <code>ycoding remote status</code>, <code>ycoding remote connect</code> or <code>ycoding remote disconnect</code>.</p>
  </>
}

function Pair(props: Page) {
  const data = props.data
  return <Show when={data.owner()} keyed fallback={<>
    <PhoneNotice>{data.connection().detail}</PhoneNotice>
    <PhoneRow title="Retry account" icon="refresh" disabled={data.loading()} onClick={() => void data.refresh()}/>
    <PhoneRow title="Sign in" icon="user" onClick={() => data.phone.go("signin")}/>
  </>}>{owner => <Enrollment data={data} owner={owner}/>}</Show>
}

const expired = "Enrollment code expired. Create a new code to pair a device."
const used = "Enrollment code was already used. Revoke the paired device under Devices to remove its access."
const gone = "This enrollment code is no longer pending. It was used, revoked or replaced."
const enrollmentID = /^enr_[a-zA-Z0-9_-]{16}$/

type Choice = { entry: PendingEnrollment; replace: boolean; opener: EventTarget | null }

function Enrollment(props: Page & { owner: string }) {
  const data = props.data
  const phone = data.phone
  const pairing = phone.id === "pair"
  const hold = useActionHold(data.store, () => JSON.stringify(["enrollment", props.owner]))
  const writing = createMemo(hold.pending)
  const [pending, setPending] = createSignal<readonly PendingEnrollment[]>([])
  const [issued, setIssued] = createSignal<EnrollmentInstructions>()
  const [now, setNow] = createSignal(Date.now())
  const [known, setKnown] = createSignal(false)
  const [reading, setReading] = createSignal(false)
  const [notice, setNotice] = createSignal<string>()
  const [failure, fail] = createSignal<string>()
  const [name, setName] = createSignal("")
  const [confirm, setConfirm] = createSignal<Choice>()
  const validName = () => !/[\u0000-\u001f\u007f\u0085\u2028\u2029]/u.test(name()) && name().trim().length <= deviceNameLimit
  const busy = () => reading() || writing()
  const ready = () => known() && !busy() && !hold.message() && !document.hidden && owns()
  const replacement = () => pending().find(entry => entry.enrollmentID === issued()?.enrollmentID) ?? pending()[0]
  let container: HTMLElement | undefined
  let alive = true
  let revision = 0
  let restore = false
  const owns = () => alive && data.store.state().owner?.id === props.owner
  const focus = (target?: EventTarget | null) => queueMicrotask(() => {
    if (!owns() || !container?.isConnected || container.closest("[inert]") || document.querySelector("dialog[open]")) return
    const button = target instanceof HTMLButtonElement && target.isConnected ? target : container.querySelector<HTMLButtonElement>("[data-issue] button")
    if (!button || button.disabled || document.activeElement !== document.body && !container.contains(document.activeElement)) return
    button.focus({ preventScroll: true })
    button.scrollIntoView({ block: "nearest", behavior: "instant" })
  })
  const dismiss = () => {
    const opener = confirm()?.opener
    setConfirm(undefined)
    focus(opener)
  }
  const timeLeft = (entry: PendingEnrollment) => {
    const seconds = Math.max(0, Math.ceil((entry.expiresAt - now()) / 1000))
    return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`
  }
  const expire = () => {
    const time = Math.max(now(), Date.now())
    setNow(time)
    if (!pending().some(entry => entry.expiresAt <= time)) return
    const focused = document.activeElement?.closest("[data-enrollment-expires], [data-enrollment-controls], .pd-confirm")
    batch(() => {
      if ((issued()?.expiresAt ?? Infinity) <= time) setIssued(undefined)
      setPending(items => items.filter(entry => entry.expiresAt > time))
      setConfirm(undefined)
      setNotice(expired)
    })
    if (focused) focus()
  }
  const unread = (message: string) => batch(() => {
    setReading(false)
    setKnown(false)
    setConfirm(undefined)
    setIssued(undefined)
    fail(`Could not check for pending enrollment codes, so one may still be active. ${message}`)
  })
  const refreshOwner = async () => {
    const previous = data.store.state().owner
    await data.store.load()
    const current = data.store.state().owner
    return owns() && !!current && current !== previous && current.expiresAt > Date.now()
  }
  const read = async (refresh = false) => {
    if (!owns() || document.hidden || writing()) return
    const request = ++revision
    setReading(true)
    setConfirm(undefined)
    if (refresh && !await refreshOwner()) {
      if (owns() && request === revision) unread("Check this browser’s account before trying again.")
      return
    }
    if (!owns() || request !== revision) return
    const result = await data.store.enrollments()
    if (!owns() || request !== revision) return
    if (!result.ok) return unread(result.message)
    if (result.value.some(entry => !enrollmentID.test(entry.enrollmentID) || !Number.isSafeInteger(entry.createdAt) || !Number.isSafeInteger(entry.expiresAt))) return unread("The list could not be verified.")
    const time = Math.max(now(), Date.now())
    const previous = new Map(pending().map(entry => [entry.enrollmentID, entry]))
    const entries = result.value.filter(item => item.expiresAt > time).map(entry => {
      const retained = previous.get(entry.enrollmentID)
      previous.delete(entry.enrollmentID)
      return retained?.createdAt === entry.createdAt && retained.expiresAt === entry.expiresAt ? retained : entry
    })
    const missing = previous.values().next().value
    const shown = issued()
    const lost = shown && !entries.some(entry => entry.enrollmentID === shown.enrollmentID)
    batch(() => {
      if (lost) setIssued(undefined)
      const removed = lost ? shown : missing
      if (removed) setNotice(removed.expiresAt <= time ? expired : gone)
      setNow(time)
      setPending(entries)
      fail(undefined)
      setReading(false)
      setKnown(true)
    })
    if (restore) { restore = false; focus() }
  }
  createEffect(on(writing, working => {
    if (!working && !failure()) void read()
  }))
  createEffect(() => {
    if (!known() || !pending().length) return
    const timer = window.setInterval(expire, 1000)
    onCleanup(() => window.clearInterval(timer))
  })
  onMount(() => {
    const pause = () => {
      revision++
      setKnown(false)
      setReading(false)
      setConfirm(undefined)
    }
    const resume = () => {
      expire()
      if (document.hidden) pause()
      else void read(true)
    }
    const leave = () => { pause(); setIssued(undefined) }
    const restored = (event: PageTransitionEvent) => { if (event.persisted) resume() }
    document.addEventListener("visibilitychange", resume)
    window.addEventListener("pagehide", leave)
    window.addEventListener("pageshow", restored)
    onCleanup(() => {
      alive = false
      document.removeEventListener("visibilitychange", resume)
      window.removeEventListener("pagehide", leave)
      window.removeEventListener("pageshow", restored)
    })
  })
  const change = async (choice?: Choice) => {
    if (!ready() || confirm() !== choice) return
    const entry = choice?.entry
    const issue = choice?.replace ?? true
    if (issue && (!validName() || replacement() !== entry)) return
    if (entry && (!pending().includes(entry) || entry.expiresAt <= Date.now())) return expire()
    const finish = hold.begin()
    if (!finish) return
    const request = ++revision
    const device = name().trim()
    setConfirm(undefined)
    setNotice(undefined)
    if (issued()?.enrollmentID === entry?.enrollmentID) setIssued(undefined)
    const checked = await refreshOwner()
    if (!owns() || request !== revision || document.hidden) { finish(); return }
    if (!checked || entry && entry.expiresAt <= Date.now()) {
      if (!checked) unread("Check this browser’s account before trying again.")
      else expire()
      finish()
      return
    }
    const result = choice && !choice.replace ? await data.store.revokeEnrollment(choice.entry.enrollmentID) : await data.store.createEnrollment(entry?.enrollmentID)
    if (!owns() || request !== revision) { finish(); return }
    batch(() => {
      if (entry && (result.ok || result.status === 409)) setPending(items => items.filter(item => item !== entry))
      if (!result.ok) setNotice(result.status === 409 ? used : result.message)
      else if (!result.value) setNotice("Enrollment code revoked. It no longer works.")
      else {
        const value = enrollmentInstructions(result.value, location.origin)
        if (!enrollmentID.test(value.enrollmentID) || !enrollmentCodePattern.test(value.code)) setNotice("The code could not be verified. Check pending codes.")
        else if (!Number.isSafeInteger(value.expiresAt) || value.expiresAt <= Date.now()) setNotice(expired)
        else {
          const command = device ? `${value.command} --name='${device.replaceAll("'", "'\\''")}'` : value.command
          setIssued({ ...value, command })
        }
      }
      setKnown(false)
      restore = true
      finish()
    })
  }
  const copy = (field: "command" | "code") => {
    expire()
    const value = issued()
    if (ready() && value && value.expiresAt > Date.now()) void data.copy(value[field])
  }
  const review = (entry: PendingEnrollment, replace: boolean, opener: EventTarget | null) => {
    expire()
    if (ready() && !confirm() && pending().includes(entry)) setConfirm({ entry, replace, opener })
  }
  onCleanup(appUpdate.holdWhile(() => hold.pending() || !!issued() || !!name().trim()))
  return <>
    <Show when={!pairing}>
      <PhoneRow title="Refresh devices" icon="refresh" value={reading() ? "Checking…" : undefined} disabled={busy()} onClick={() => void read(true)}/>
      <PhoneRow title="Account & devices" icon="user" onClick={() => phone.go("account")}/>
    </Show>
    <section ref={container} data-pairing-card={pairing || undefined} aria-label="Enrollment codes" aria-busy={busy()} on:keydown={event => {
    if (event.key !== "Escape" || !confirm() || event.defaultPrevented || event.isComposing || event.repeat) return
    event.preventDefault()
    event.stopPropagation()
    dismiss()
  }}>
    <Show when={!pairing}><PhoneSection title="Enrollment codes"/></Show>
    <p class="pd-prose" data-device-access>All existing and future Sessions are accessible while this device is connected.</p>
    <Show when={pairing}>
      <label class="phone__field">Device name<input maxlength={deviceNameLimit} value={name()} placeholder="Use the computer name" autocomplete="off" disabled={busy() || !!issued() || !!confirm()} onInput={event => setName(event.currentTarget.value)}/></label>
    </Show>
    <Show when={notice()}><PhoneNotice>{notice()}</PhoneNotice></Show>
    <Show when={failure()}><PhoneNotice error>{failure()}</PhoneNotice></Show>
    <Show when={busy() && (!known() || writing())}><PhoneNotice>{writing() ? "Updating enrollment…" : "Checking pairing…"}</PhoneNotice></Show>
    <Show when={!writing() && hold.message()}><PhoneNotice error>{hold.message()}</PhoneNotice></Show>
    <Show when={known()}>
      <div data-issue><PhoneButton disabled={!ready() || !validName() || !!confirm()} onClick={event => {
        const entry = replacement()
        if (entry) review(entry, true, event.currentTarget)
        else void change()
      }}>{pending().length ? "Replace enrollment code" : "Create enrollment code"}</PhoneButton></div>
      <Show when={issued()}>{value => <div data-enrollment-expires={value().expiresAt}>
        <label class="phone__field">Pairing code<input value={value().code} readonly autocomplete="off" spellcheck={false} onFocus={event => event.currentTarget.select()}/></label>
        <div class="pd-actions"><PhoneButton tone="secondary" disabled={!ready()} onClick={() => copy("code")}>Copy code</PhoneButton><PhoneButton tone="secondary" onClick={() => { setIssued(undefined); focus() }}>Hide code</PhoneButton></div>
        <PhoneNotice>The code is shown once. Enter it only at the hidden prompt, then run <code>ycoding remote connect</code>. Hiding it or leaving this screen keeps it active until it expires.</PhoneNotice>
        <Code title="On the machine running YCoding" text={value().command}><PhoneButton tone="secondary" disabled={!ready()} onClick={() => copy("command")}>Copy command</PhoneButton></Code>
      </div>}</Show>
      <Show when={pending().length}>
        <div data-enrollment-controls>
          <Show when={pending().some(entry => entry.enrollmentID !== issued()?.enrollmentID)}><PhoneNotice>A pending code cannot be shown again. Replace it to get a new one, or revoke it.</PhoneNotice></Show>
          <PageList items={pending()}>{entry => <article class="pd-fact" data-enrollment-id={entry.enrollmentID}>
            <strong>Time left · <code role="timer">{timeLeft(entry)}</code></strong>
            <p class="pd-detail">Created {new Date(entry.createdAt).toLocaleTimeString()} · Expires {new Date(entry.expiresAt).toLocaleTimeString()}</p>
            <p class="pd-prose">{entry.enrollmentID}</p>
            <PhoneButton tone="secondary" disabled={!ready() || !!confirm()} onClick={event => review(entry, false, event.currentTarget)}>Revoke code</PhoneButton>
          </article>}</PageList>
        </div>
      </Show>
    </Show>
    <Show when={confirm()} keyed>{choice => <Confirm title={choice.replace ? "Replace enrollment code?" : "Revoke code?"} submit={choice.replace ? "Replace" : "Revoke"} disabled={!ready()} onCancel={dismiss} onConfirm={() => void change(choice)}>{choice.entry.enrollmentID} will no longer work.</Confirm>}</Show>
    <Show when={failure()} fallback={<Show when={pairing}><PhoneRow title="Check pending codes" icon="refresh" value={reading() ? "Checking…" : undefined} disabled={busy()} onClick={() => void read(true)}/></Show>}>
      <PhoneButton tone="secondary" disabled={busy()} onClick={() => void read(true)}>Check again</PhoneButton>
    </Show>
    <Show when={pairing}>
      <PhoneRow title="Manage devices" icon="devices" onClick={() => phone.go("machines")}/>
      <Show when={!confirm()}><PhoneButton tone="secondary" onClick={phone.back}>{pending().length ? "Back" : "Cancel"}</PhoneButton></Show>
    </Show>
    </section>
  </>
}

export function Machines(props: PhoneProps) {
  const data = useMachines(props)
  return <Switch fallback={<DeviceList data={data}/>}>
    <Match when={props.id === "remote"}>
      <Show when={data.selected()} fallback={<>
        <PhoneNotice>{props.target.itemID ? "This machine is no longer listed for your account." : "Choose a paired machine to connect."}</PhoneNotice>
        <PhoneRow title="Target" value="Choose" icon="devices" onClick={() => props.go("machines")}/>
        <PhoneRow title="Pair device" icon="plus" onClick={() => props.go("pair")}/>
      </>}>{device => <Device data={data} device={device()}/>}</Show>
    </Match>
    <Match when={props.id === "setmachine"}>
      <PhoneRow title="Current device" value={data.current() ? data.remote.deviceName(data.current()!) : "Choose"} icon="laptop" onClick={() => props.go("machines")}/>
      <PhoneRow title="Pair device" value="Add" icon="plus" onClick={() => props.go("pair")}/>
      <PhoneRow title="Remote access" value="Manage" icon="plug" onClick={() => data.open(data.active())}/>
      <PhoneRow title="Connection status" value={data.connection().label} icon="run" tone="info" onClick={() => props.go("status")}/>
      <PhoneRow title="Start YCoding" icon="play" onClick={() => props.go("start")}/>
    </Match>
    <Match when={props.id === "start"}><Launch data={data}/></Match>
    <Match when={props.id === "pair"}><Pair data={data}/></Match>
  </Switch>
}
