import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js"
import { browserStorage } from "../../../../lib/storage"
import { readNotificationContent, writeNotificationContent, type NotificationContent } from "../../../alert"
import { approvalWord } from "../../../autonomy"
import { externalKinds, filterSummary, maxMasterSelection, setScope, toggleCategory, toggleMaster, type NotificationFilter } from "../../../coordination"
import { createPushHttp } from "../../../http"
import {
  announceContentChange, ATTENTION_SOUND_KEY, CONTENT_CHANGED_KEY, DEFAULT_NOTIFICATION_PREFERENCES, describeNotificationPermission,
  NOTIFICATION_CATEGORIES, NOTIFICATION_STORAGE_KEY, pushCategoriesFor, readAttentionSound, readNotificationPreferences, toggleNotificationChannel,
  writeAttentionSound, writeNotificationPreferences, type AlertPreference, type AttentionSound, type NotificationChannel, type NotificationPreferences,
} from "../../../preferences"
import { browserPushPlatform, disablePush, enablePush, notificationPermission, onNotificationReturn, pushStatusView, pushSupport, savePushCategories, syncPushState, type PushStatus } from "../../../push"
import type { RemoteStore } from "../../../store"
import { isNotificationResolved, isNotificationUnread, notificationReadKey, notificationTurnTarget, retainAlertFocus, type NotificationItemState } from "../../notifications"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneIcon, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { PageList } from "./paging"
import { dateLabel, Pick, SwitchRow, useDetail } from "./shared"

const [savingContent, setSavingContent] = createSignal(false)
const [contentRevision, refreshContent] = createSignal(0)

async function contentPreference(choice: NotificationContent) {
  if (savingContent()) return false
  setSavingContent(true)
  const saved = await writeNotificationContent(choice)
  if (saved) announceContentChange()
  setSavingContent(false)
  refreshContent(revision => revision + 1)
  return saved
}

function PrivatePreview(props: { title: string }) {
  const [content, setContent] = createSignal<NotificationContent>()
  const [reading, pending] = createSignal(true)
  const [error, setError] = createSignal(false)
  const [attempt, retry] = createSignal(0)
  createEffect(on([attempt, contentRevision], () => {
    let current = true
    pending(true)
    void readNotificationContent().then(value => {
      if (!current) return
      setContent(value)
      pending(false)
    })
    onCleanup(() => { current = false })
  }))
  const refresh = () => retry(n => n + 1)
  const sync = (event: StorageEvent) => { if (!event.key || event.key === CONTENT_CHANGED_KEY) refresh() }
  onMount(() => {
    window.addEventListener("storage", sync)
    onCleanup(() => window.removeEventListener("storage", sync))
  })
  const change = async (hide: boolean) => {
    if (reading() || savingContent() || !content()) return
    setError(!await contentPreference(hide ? "hidden" : "full"))
  }
  return <div aria-busy={reading()}>
    <Show when={content()} fallback={<PhoneRow title={props.title} value={reading() ? "Reading…" : "Details hidden"} icon="shield"/>}>
      <SwitchRow title={props.title} value={content() === "hidden"} disabled={savingContent() || reading()} onChange={value => void change(value)}/>
    </Show>
    <p class="pd-detail">Hide titles and status in new system alerts for all accounts in this browser, even after sign-out.</p>
    <Show when={error() || !reading() && !content()}>
      <PhoneNotice error>Couldn’t confirm the lock-screen preference. Check site storage.</PhoneNotice>
      <PhoneRow title="Check notification content" icon="refresh" onClick={() => { setError(false); refresh() }}/>
    </Show>
  </div>
}

function Inbox(props: PhoneProps) {
  const detail = useDetail(props)
  const inbox = props.inbox
  const [query, setQuery] = createSignal<"all" | "unread">("all")
  const rows = createMemo(() => new Map(inbox.notifications().filter(row => (!row.sessionID || !detail.state().hiddenSessionIDs?.includes(row.sessionID)) && (query() === "all" || isNotificationUnread(row))).map(item => [notificationReadKey(item), item])))
  const keys = createMemo(() => [...rows().keys()])
  const open = (item: NotificationItemState) => {
    if (!rows().has(notificationReadKey(item))) return
    if (item.deviceID && item.deviceID !== detail.state().activeDeviceID) return props.go("remote", { itemID: item.deviceID })
    if (isNotificationUnread(item)) inbox.markRead(item)
    const turn = notificationTurnTarget(item)
    if (turn) return props.openSession(turn.sessionID, turn.turnID)
    if (item.sessionID) return props.openSession(item.sessionID)
    if (item.category === "quota-pace") return props.go("quota")
    if (item.deviceID) props.go("remote", { itemID: item.deviceID })
  }
  let root: HTMLDivElement | undefined
  const filter = () => root?.querySelector<HTMLSelectElement>('select[aria-label="Show"]') ?? undefined
  const mark = (item: NotificationItemState, trigger: HTMLButtonElement) => {
    if (!rows().has(notificationReadKey(item))) return
    if (document.activeElement === trigger) {
      const target = trigger.parentElement?.querySelector<HTMLButtonElement>(".phone-row:enabled") ?? filter()
      target?.focus()
    }
    inbox.markRead(item)
  }
  const empty = () => inbox.view().failed ? "Notification sync unavailable." : inbox.sync().status === "loading" ? "Checking for news…"
    : query() === "unread" && !inbox.view().unread ? "Nothing unread." : inbox.sync().total > 0 ? "Load more or check your notification settings." : "You’re all caught up."
  return <div ref={root} aria-busy={detail.online() && inbox.sync().status === "loading"}>
    <PhoneSection title="Inbox"/>
    <Pick title="Show" value={query()} options={[{ id: "all", label: "All" }, { id: "unread", label: `Unread · ${inbox.view().unread}` }]} onChange={setQuery}/>
    <PhoneButton tone="secondary" disabled={!inbox.view().unread} onClick={event => {
      if (document.activeElement === event.currentTarget) filter()?.focus()
      inbox.markAllRead()
    }}>Mark all read</PhoneButton>
    <Show when={inbox.view().failed}>
      <PhoneNotice error>{inbox.sync().message ?? "Could not read notifications."}</PhoneNotice>
      <PhoneButton tone="secondary" disabled={!detail.online()} onClick={() => void detail.remote.store.reloadNotifications()}>Retry</PhoneButton>
    </Show>
    <PageList items={keys()} fallback={<PhoneNotice>{empty()}</PhoneNotice>}>{key => <Show when={rows().get(key)}>{item => {
      const title = () => item().sessionTitle ?? item().title
      const category = () => NOTIFICATION_CATEGORIES.find(entry => entry.id === item().category)?.label ?? item().title
      const description = () => `${category()} · ${item().body}`
      const unread = () => isNotificationUnread(item())
      const hint = () => [isNotificationResolved(item()) ? "Resolved" : unread() ? "Unread" : "Read", dateLabel(item().at)].join(" · ")
      return <div ref={row => retainAlertFocus(row, ".pd-rows", ".pd-dismiss", filter)} class="pd-inbox" data-alert-source={item().source ?? "notice"} data-alert-session={item().sessionID}
        data-request-id={item().requestID ?? item().reviewItemID} data-read={unread() ? "false" : "true"} data-resolved={isNotificationResolved(item()) ? "true" : undefined}>
        <PhoneRow title={title()} detail={hint()} label={`${category()} · ${title()} · ${item().body}`} icon="bell" tone={unread() ? "info" : "muted"} onClick={item().deviceID || item().sessionID || item().category === "quota-pace" ? () => open(item()) : undefined}/>
        <button type="button" class="pd-dismiss" aria-label={`Mark ${title()} read`} aria-description={description()} disabled={!unread()}
          onClick={event => mark(item(), event.currentTarget)}><PhoneIcon name="check"/></button>
        <Show when={item().synced && item().category === "approval-requested"}>
          <button type="button" class="pd-inbox__dismiss" aria-label={`Dismiss ${title()}`} aria-description={description()}
            onClick={() => { if (rows().has(key)) inbox.dismissAlert(item()) }}><PhoneIcon name="close"/></button>
        </Show>
        <p class="pd-detail"><strong data-alert-category>{category()}</strong> · <span data-alert-body>{item().body}</span></p>
      </div>
    }}</Show>}</PageList>
    <Show when={inbox.view().hasMore}><PhoneButton busy={inbox.sync().loadingMore} disabled={!detail.online()} onClick={() => void detail.remote.store.loadMoreNotifications()}>Load more ({inbox.view().remaining})</PhoneButton></Show>
    <Show when={inbox.view().capped}><PhoneNotice>Only the latest {inbox.sync().loaded} notifications are available here.</PhoneNotice></Show>
    <p class="pd-detail">Marking a notice read doesn’t answer a request.</p>
    <PhoneRow title="Pending decisions" icon="shield" tone="warning" onClick={() => props.go("reviews")}/>
    <PhoneRow title="Notification settings" icon="settings" onClick={() => props.go("setnotifications")}/>
  </div>
}

const kindLabels = { question: "Questions", permission: "Permission requests", review: "Reviews", failure: "Failed tasks", completion: "Completed tasks" }

function External(props: { phone: PhoneProps; busy: boolean; changed: () => void }) {
  const phone = props.phone
  const detail = useDetail(phone)
  const store = detail.remote.store
  const filter = detail.remote.select(state => state.notificationFilter)
  const masters = createMemo(() => new Map(phone.projects.groups().map(group => [group.detail.master.sessionID, group.detail.master.title])))
  const all = createMemo(() => [...new Set([...masters().keys(), ...filter().sessionIDs ?? []])].filter(id => !detail.state().hiddenSessionIDs?.includes(id)))
  const update = (next: NotificationFilter) => {
    if (props.busy) return
    if (next === filter()) return phone.notify(`Select up to ${maxMasterSelection} masters.`, true)
    if (!store.setNotificationFilter(next)) {
      store.reloadNotificationFilter()
      return phone.notify("The filter wasn’t saved. Check site storage.", true)
    }
    props.changed()
  }
  return <div aria-busy={filter().scope === "selected" && phone.projects.query().isFetching}>
    <PhoneSection title="External notifications"/>
    <p class="pd-prose">System alerts and push: {filterSummary(filter())}. Requests stay visible in the app.</p>
    <Pick title="Recipients" disabled={props.busy} value={filter().scope} options={[{ id: "all", label: "All sessions" }, { id: "coordinators", label: "All masters" }, { id: "selected", label: "Selected masters" }]} onChange={next => update(setScope(filter(), next))}/>
    <Show when={filter().scope === "selected"}>
      <Show when={!phone.projects.ready() || phone.projects.query().isError || !phone.projects.connected()}><PhoneNotice>Couldn’t verify the current project list.</PhoneNotice><PhoneRow title="Check projects" icon="refresh" disabled={phone.projects.query().isFetching || !detail.online()} onClick={phone.projects.refresh}/></Show>
      <PageList items={all()} fallback={<PhoneNotice>No project masters to select.</PhoneNotice>}>{id => <SwitchRow title={`${masters().get(id) ?? "Not listed"} · ${id}`} value={filter().sessionIDs?.includes(id) ?? false} disabled={props.busy || !filter().sessionIDs?.includes(id) && (!masters().has(id) || !phone.projects.connected() || phone.projects.query().isError)} onChange={() => update(toggleMaster(filter(), id))}/>}</PageList>
    </Show>
    <For each={externalKinds}>{kind => <SwitchRow title={kindLabels[kind]} value={filter().categories?.includes(kind) ?? true} disabled={props.busy} onChange={() => update(toggleCategory(filter(), kind))}/>}</For>
    <PhoneRow title="Projects" icon="layers" onClick={() => phone.go("projects")}/>
  </div>
}

const [savingPush, setSavingPush] = createSignal(false)

function AlertPreferences(props: PhoneProps) {
  const [preferences, setPreferences] = createSignal(readNotificationPreferences())
  const [sound, setSound] = createSignal(readAttentionSound())
  const [permission, setPermission] = createSignal(notificationPermission())
  const [requesting, setRequesting] = createSignal(false)
  const [push, setPush] = createSignal<PushStatus>()
  const [message, report] = createSignal("")
  const [checking, setChecking] = createSignal(false)
  const platform = browserPushPlatform()
  const http = createPushHttp()
  const categories = () => pushCategoriesFor(readNotificationPreferences())
  const view = () => pushStatusView(push() ?? pushSupport(platform))
  const busy = () => checking() || requesting() || savingPush()
  let active = true
  let read = 0
  const check = async () => {
    if (busy() || !active) return
    const current = ++read
    setChecking(true)
    const supported = pushSupport(platform)
    const registration = supported === "off" ? await navigator.serviceWorker.getRegistration().catch(() => undefined) : undefined
    const status = registration?.active ? await syncPushState(platform, http) : supported === "off" ? "unsupported" : supported
    if (!active || current !== read) return
    setPush(status)
    setChecking(false)
  }
  const synchronize = (event: StorageEvent) => {
    if (!event.key || event.key === NOTIFICATION_STORAGE_KEY) setPreferences(readNotificationPreferences())
    if (!event.key || event.key === ATTENTION_SOUND_KEY) setSound(readAttentionSound())
  }
  onMount(() => {
    window.addEventListener("storage", synchronize)
    onCleanup(onNotificationReturn(current => {
      if (permission() === current) return
      setPermission(current)
      void check()
    }))
    onCleanup(() => window.removeEventListener("storage", synchronize))
  })
  createEffect(on(savingPush, busy => { if (!busy) void check() }))
  onCleanup(() => { active = false; read++ })
  const savePush = async (toggle = false) => {
    if (busy() || !toggle && push() !== "on") return
    setSavingPush(true)
    report("")
    const task = !toggle ? savePushCategories(platform, http, categories) : push() === "on" ? disablePush(platform, http) : enablePush(platform, http, categories)
    const result = await task.catch(() => ({ status: "error" as const, message: "The browser could not confirm push permission. Check site settings." }))
    if (active) {
      setPermission(notificationPermission())
      setPush(result.status)
      report(result.message ?? "")
    }
    setSavingPush(false)
  }
  const update = (next: NotificationPreferences, external: boolean) => {
    if (external && busy()) return
    if (!writeNotificationPreferences(browserStorage(), next)) return props.notify("Alerts weren’t saved. Check browser storage.", true)
    setPreferences(next)
    if (external) void savePush()
  }
  const toggle = (category: AlertPreference, channel: NotificationChannel) => update(toggleNotificationChannel(readNotificationPreferences(), category, channel), channel === "desktop")
  const system = () => permission() === "granted" && Object.values(preferences()).some(row => row.desktop)
  const setSystem = async (enabled: boolean) => {
    if (busy()) return
    if (notificationPermission() === "default") {
      setRequesting(true)
      await Notification.requestPermission().catch(() => undefined)
      if (!active) return
      setRequesting(false)
    }
    const answer = notificationPermission()
    setPermission(answer)
    if (answer !== "granted") return
    const current = readNotificationPreferences()
    if (enabled && Object.values(current).some(row => row.desktop)) return
    const channel = (id: AlertPreference) => ({ ...current[id], desktop: enabled })
    update({ "approval-requested": channel("approval-requested"), "task-failed": channel("task-failed"), "machine-offline": channel("machine-offline"), "agent-completed": channel("agent-completed"), "quota-pace": channel("quota-pace") }, true)
  }
  const soundChoice = (choice: AttentionSound) => {
    if (writeAttentionSound(choice)) setSound(choice)
    else props.notify("Sound wasn’t saved. Check browser storage.", true)
  }
  const reset = async () => {
    if (busy() || savingContent()) return
    update(DEFAULT_NOTIFICATION_PREFERENCES, true)
    soundChoice("off")
    const saved = await contentPreference("full")
    if (!saved && active) props.notify("Lock-screen content was not reset. Check site storage.", true)
  }
  return <div aria-busy={checking()}>
    <SwitchRow title="Needs attention" value={preferences()["approval-requested"]["in-app"]} onChange={() => toggle("approval-requested", "in-app")}/>
    <SwitchRow title="Task finished" value={preferences()["agent-completed"]["in-app"]} onChange={() => toggle("agent-completed", "in-app")}/>
    <Pick title="Sound" value={sound()} options={[{ id: "off", label: "None" }, { id: "glass", label: "Glass" }, { id: "felt", label: "Felt" }]} onChange={soundChoice}/>
    <PrivatePreview title="Private preview"/>
    <PhoneRow title="Inbox" icon="bell" value={props.inbox.view().label} onClick={() => props.go("setnotifications", { screen: 70 })}/>
    <PhoneSection title="Delivery"/>
    <SwitchRow title="System alerts" value={system()} disabled={busy() || !permission() || permission() === "denied"} onChange={enabled => void setSystem(enabled)}/>
    <p class="pd-detail">{describeNotificationPermission(permission())}</p>
    <Show when={push()} fallback={<PhoneNotice>Checking push support…</PhoneNotice>}>
      <PhoneRow title="Push to this device" icon="bell" disabled={busy() || view().disabled} value={savingPush() ? "Saving…" : view().label} onClick={() => void savePush(true)}/>
      <p class="pd-detail">{view().detail}</p>
    </Show>
    <Show when={message()}><PhoneNotice error>{message()}</PhoneNotice></Show>
    <PhoneRow title="Check alerts" icon="refresh" disabled={busy()} onClick={() => { setPermission(notificationPermission()); void check() }}/>
    <PhoneSection title="Alert types"/>
    <table class="pd-alerts">
      <thead><tr><th scope="col">Event</th><th scope="col">In app</th><th scope="col">System</th></tr></thead>
      <tbody><For each={NOTIFICATION_CATEGORIES}>{row => <tr>
        <th scope="row"><span>{row.label}</span><small class="pd-detail">{row.detail}</small></th>
        <For each={["in-app", "desktop"] as const}>{channel => <td>
          <SwitchRow title={`${row.label} · ${channel === "in-app" ? "In app" : "System"}`} disabled={channel === "desktop" && busy()} value={preferences()[row.id][channel]} onChange={() => toggle(row.id, channel)}/>
        </td>}</For>
      </tr>}</For></tbody>
    </table>
    <SwitchRow title="Task failed" value={preferences()["task-failed"].desktop} disabled={busy()} onChange={() => toggle("task-failed", "desktop")}/>
    <p class="pd-detail">System alerts for failures and lost results are separate from requests for input.</p>
    <PhoneRow title="Voice & audio" icon="audio-lines" onClick={() => props.go("setvoice")}/>
    <PhoneRow title="Reset notification settings" detail="Restores alert types, turns sound off and shows lock-screen details." icon="reset" disabled={busy() || savingContent()} onClick={() => void reset()}/>
    <External phone={props} busy={busy()} changed={() => void savePush()}/>
  </div>
}

export function Notifications(props: PhoneProps) {
  return props.target.screen === 70 ? <Inbox {...props}/> : <AlertPreferences {...props}/>
}

const updating = new WeakMap<RemoteStore, Promise<unknown>>()

export function Privacy(props: PhoneProps) {
  const detail = useDetail(props)
  const store = detail.remote.store
  const machine = () => detail.state().devices.find(item => item.id === detail.state().activeDeviceID)
  const consent = detail.remote.select(state => state.telemetryConsent)
  const [busy, setBusy] = createSignal(!!updating.get(store))
  const [notice, setNotice] = createSignal("")
  const [failed, setFailed] = createSignal(false)
  const value = () => consent().consent?.enabled ?? consent().status === "enabled"
  const readable = () => detail.online() && !busy() && !!machine()
  const writable = () => readable() && !consent().error && (consent().status === "enabled" || consent().status === "disabled" || consent().status === "undecided")
  createEffect(on(detail.scope, () => { setNotice(""); setFailed(false) }))
  const show = (message: string, error: boolean) => { setNotice(message); setFailed(error) }
  const run = async (enabled?: boolean) => {
    if (!readable() || updating.has(store) || enabled !== undefined && !writable()) return
    const owns = detail.ticket()
    const change = enabled === undefined ? store.readTelemetryConsent() : store.setTelemetryConsent(enabled)
    updating.set(store, change)
    setBusy(true)
    show("", false)
    const outcome = await change
    updating.delete(store)
    setBusy(false)
    if (!owns()) return
    if (outcome.status === "ok") return show(enabled === undefined ? "Checked this machine." : "Measurement choice saved.", false)
    show(consent().error ?? "Couldn’t confirm the measurement choice. Reconnect and check again.", true)
  }
  const inFlight = updating.get(store)
  if (inFlight) void inFlight.then(() => setBusy(false))
  const policy = () => detail.view()?.autonomy
  const decisions = () => detail.view()?.guardrailDecisions?.filter(row => row.sessionID === detail.session()?.id)
  return <div aria-busy={busy() || detail.online() && consent().status === "loading"}>
    <PhoneRow title="Permissions" icon="shield" value={policy() ? approvalWord(policy()!.permissions) : "Choose chat"} onClick={() => props.go("autonomy", { sessionID: detail.session()?.id })}/>
    <PhoneRow title="Saved decisions" icon="history" value={decisions()?.length.toLocaleString() ?? "View"} onClick={() => props.go("decisions", { sessionID: detail.session()?.id })}/>
    <PrivatePreview title="Private notifications"/>
    <Show when={writable() || busy() && (consent().consent || consent().status === "undecided")} fallback={<PhoneRow title="Save local measurements" value={consent().status === "unsupported" ? "Update required" : "Not confirmed"} icon="usage"/>}>
      <SwitchRow title="Save local measurements" value={value()} disabled={!writable()} describedBy="phone-measurements" onChange={next => void run(next)}/>
    </Show>
    <p class="pd-detail" id="phone-measurements"><Show when={consent().status === "undecided"}>Not decided. </Show>Save usage, speed and latency by provider, model and profile on {machine() ? detail.remote.deviceName(machine()!) : "this machine"} only. No prompts or replies.</p>
    <Show when={notice() || consent().error}><PhoneNotice error={failed() || !!consent().error}>{notice() || consent().error}</PhoneNotice></Show>
    <Show when={consent().status === "unsupported"}><PhoneRow title="Update YCoding" icon="download" onClick={() => props.go("update")}/></Show>
    <PhoneRow title="Check measurements" icon="refresh" value={busy() ? "Checking…" : undefined} disabled={!readable()} onClick={() => void run()}/>
    <PhoneRow title="Diagnostics" icon="run" onClick={() => props.go("debug")}/>
    <PhoneRow title="Device permissions" icon="devices" onClick={() => props.go("setcontrol")}/>
    <PhoneRow title="Notification settings" icon="bell" onClick={() => props.go("setnotifications")}/>
    <PhoneRow title="Saved permissions" detail="Manage Always allow rules in YCoding on the machine." icon="shield"/>
  </div>
}
