import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import { useRemote } from "../context"
import { createPushHttp } from "../http"
import { browserPushPlatform, enablePush, syncPushState, type PushStatus } from "../push"
import { NOTICE_WINDOW, type RemoteNotificationView } from "../notifications"
import type { MutationToast, NoticeSyncState } from "../store"
import { pushCategoriesFor, readNotificationPreferences, type NotificationCategory } from "../preferences"
import { Toast, maxToasts } from "./toast"
import "./notifications.css"

const kinds: Record<NotificationCategory, { readonly icon: IconName; readonly label: string }> = {
  "agent-completed": { icon: "check", label: "Work finished" },
  "approval-requested": { icon: "shield", label: "Needs your attention" },
  "machine-offline": { icon: "devices", label: "Machine offline" },
  "quota-pace": { icon: "usage", label: "Quota pace" },
}

export type NotificationItemState = RemoteNotificationView & {
  readonly read?: boolean
  readonly resolved?: boolean
  readonly messageID?: string
  readonly turnID?: string
}

export function isNotificationUnread(entry: NotificationItemState): boolean {
  return entry.read !== true
}

export function isNotificationResolved(entry: NotificationItemState): boolean {
  return entry.resolved === true
}

export function notificationTurnTarget(entry: NotificationItemState): { readonly sessionID: string; readonly turnID: string } | undefined {
  const turnID = entry.messageID ?? entry.turnID
  if (!entry.sessionID || !turnID) return undefined
  return { sessionID: entry.sessionID, turnID }
}

export type ActionableSessionGroup = {
  readonly sessionID: string
  readonly label: string
  readonly count: number
  readonly unreadCount: number
  readonly items: readonly NotificationItemState[]
}

function attentionKey(entry: NotificationItemState) {
  if (entry.category !== "approval-requested" || !entry.sessionID || isNotificationResolved(entry)) return undefined
  return JSON.stringify([entry.deviceID, entry.sessionID])
}

export function groupActionableAlertsBySession(entries: readonly NotificationItemState[]): readonly ActionableSessionGroup[] {
  const groups = new Map<string, NotificationItemState[]>()
  for (const entry of entries) {
    const key = attentionKey(entry)
    if (!key) continue
    const list = groups.get(key)
    if (list) list.push(entry)
    else groups.set(key, [entry])
  }
  return [...groups.values()].map(items => ({
    sessionID: items[0]!.sessionID!,
    label: items.find(item => item.sessionTitle)?.sessionTitle ?? items[0]!.sessionID!,
    count: items.length,
    unreadCount: items.filter(isNotificationUnread).length,
    items,
  }))
}

function partitionDayItems(entries: readonly NotificationItemState[]) {
  const groups = new Map(groupActionableAlertsBySession(entries).filter(group => group.count > 1).map(group => [attentionKey(group.items[0]!), group]))
  const blocks = new Map<string, { readonly kind: "item"; readonly item: NotificationItemState } | { readonly kind: "session"; readonly group: ActionableSessionGroup }>()
  for (const entry of entries) {
    const key = attentionKey(entry)
    const group = groups.get(key)
    if (group) blocks.set(`session:${key}`, { kind: "session", group })
    else blocks.set(`item:${entry.id}`, { kind: "item", item: entry })
  }
  return blocks
}

export function notificationAge(at: number, now: number): string {
  const minutes = Math.max(0, Math.floor((now - at) / 60_000))
  if (minutes < 1) return "now"
  if (minutes < 60) return `${minutes}m`
  const hours = Math.floor(minutes / 60)
  return hours < 24 ? `${hours}h` : new Date(at).toLocaleDateString()
}

export function groupNotifications(entries: readonly RemoteNotificationView[], now: number) {
  const today = new Date(now).toDateString()
  const yesterday = new Date(new Date(now).setHours(0, 0, 0, 0) - 1).toDateString()
  return entries.reduce<{ readonly label: string; readonly items: readonly RemoteNotificationView[] }[]>((groups, entry) => {
    const date = new Date(entry.at)
    const day = date.toDateString()
    const label = day === today ? "Today" : day === yesterday ? "Yesterday" : date.toLocaleDateString()
    const previous = groups.at(-1)
    if (previous?.label === label) groups[groups.length - 1] = { label, items: [...previous.items, entry] }
    else groups.push({ label, items: [entry] })
    return groups
  }, [])
}

export function newlyAddedNotifications(seen: ReadonlySet<string>, entries: readonly RemoteNotificationView[]) {
  return entries.filter((entry) => entry.live && !entry.synced && entry.category === "approval-requested" && !seen.has(entry.id))
}

export function enqueueToasts(current: readonly RemoteNotificationView[], added: readonly RemoteNotificationView[]) {
  const IDs = new Set(added.map((entry) => entry.id))
  return [...added, ...current.filter((entry) => !IDs.has(entry.id))].slice(0, maxToasts)
}

export function noticeCenterView(sync: NoticeSyncState, entries: readonly NotificationItemState[]) {
  const unread = sync.total + entries.filter((entry) => !entry.synced && isNotificationUnread(entry)).length
  const failed = sync.status === "error"
  const older = sync.total > sync.loaded
  return {
    unread,
    failed,
    hasMore: older && sync.loaded < NOTICE_WINDOW,
    capped: older && sync.loaded >= NOTICE_WINDOW,
    remaining: Math.max(0, sync.total - sync.loaded),
    badge: failed ? "!" : unread > 9 ? "9+" : unread > 0 ? String(unread) : "",
    label: `Notifications${unread ? `, ${unread} unread` : ""}${failed ? ", sync unavailable" : ""}`,
  }
}

export function systemAlertsView(status: PushStatus | undefined, enabled: boolean, detail: string) {
  switch (status) {
    case undefined: return undefined
    case "on": return enabled ? { text: "System alerts are on for this device." } : undefined
    case "off": return { text: "System alerts are off. Turn them on to hear about finished work and approvals when YCoding is closed.", action: "Turn on System alerts" }
    case "needs-setup": return { text: "System alerts are off for closed-app use: this device has no active push subscription.", action: "Re-enable" }
    case "error": return { text: detail ? `System alerts could not be turned on: ${detail}` : "System alerts could not be set up on this device.", action: "Try again" }
    case "blocked": return { text: "System alerts are blocked. Allow notifications for this site in your browser settings." }
    case "unavailable": return { text: "This server has not enabled System alerts." }
    case "unsupported": return { text: "System alerts are unavailable in this browser. On iPhone or iPad, install YCoding to your Home Screen." }
  }
}

export function NotificationCenter(props: { readonly onOpenSession: (sessionID: string) => void; readonly onOpenTurn?: (sessionID: string, turnID: string) => void; readonly onOpenUsage: (deviceID: string) => void }): JSX.Element {
  const remote = useRemote()
  const [open, setOpen] = createSignal(false)
  const [leaving, setLeaving] = createSignal(false)
  const [newCount, setNewCount] = createSignal(0)
  const [clock, setClock] = createSignal(Date.now())
  const [push, setPush] = createSignal<PushStatus>()
  const [pushBusy, setPushBusy] = createSignal(false)
  const [pushEnabled, setPushEnabled] = createSignal(false)
  const [pushDetail, setPushDetail] = createSignal("")
  onMount(() => {
    void syncPushState(browserPushPlatform(), createPushHttp(), () => pushCategoriesFor(readNotificationPreferences())).then(setPush)
  })
  const alerts = () => systemAlertsView(push(), pushEnabled(), pushDetail())
  const enableAlerts = async (event: MouseEvent) => {
    if (pushBusy()) return
    const focused = document.activeElement === event.currentTarget
    setPushBusy(true)
    const result = await enablePush(browserPushPlatform(), createPushHttp(), () => pushCategoriesFor(readNotificationPreferences()))
    setPushDetail(result.message ?? "")
    setPushEnabled(result.status === "on")
    setPush(result.status)
    setPushBusy(false)
    if (focused && !alerts()?.action) trigger?.focus()
  }
  const notifications = () => remote.state().notifications
  const sync = () => remote.state().noticeSync
  const view = createMemo(() => noticeCenterView(sync(), notifications()))
  const unread = () => view().unread
  const failed = () => view().failed
  const hasMore = () => view().hasMore
  const capped = () => view().capped
  const groups = createMemo(() => groupNotifications(notifications(), clock()))
  let root: HTMLDivElement | undefined
  let trigger: HTMLButtonElement | undefined
  const close = (restore: boolean) => {
    setOpen(false)
    if (restore || (root?.querySelector(".yc-notification-panel")?.contains(document.activeElement) ?? false)) trigger?.focus()
    setLeaving(!window.matchMedia("(prefers-reduced-motion: reduce)").matches)
  }
  const finish = (event: AnimationEvent) => {
    if (event.target === event.currentTarget && event.animationName === "yc-notification-out" && leaving()) setLeaving(false)
  }
  const toggle = () => {
    if (open()) return close(false)
    setLeaving(false)
    setNewCount(unread())
    setClock(Date.now())
    setOpen(true)
  }
  const pointer = (event: PointerEvent) => {
    if (open() && event.target instanceof Node && !root?.contains(event.target)) close(false)
  }
  const key = (event: KeyboardEvent) => {
    if (event.key === "Escape" && open()) {
      event.stopPropagation()
      close(true)
    }
  }
  document.addEventListener("pointerdown", pointer)
  document.addEventListener("keydown", key)
  onCleanup(() => {
    document.removeEventListener("pointerdown", pointer)
    document.removeEventListener("keydown", key)
  })
  createEffect(() => {
    if (!open()) return
    const timer = setInterval(() => setClock(Date.now()), 60_000)
    onCleanup(() => clearInterval(timer))
  })
  const dismiss = (id: string, event: MouseEvent) => {
    const focused = document.activeElement === event.currentTarget
    const index = notifications().findIndex((entry) => entry.id === id)
    void remote.store.readNotification(id)
    if (focused) queueMicrotask(() => {
      const controls = root?.querySelectorAll<HTMLButtonElement>(".yc-notification__dismiss")
      controls?.[Math.min(index, controls.length - 1)]?.focus()
      if (!controls?.length) trigger?.focus()
    })
  }
  return (
    <div class="yc-notification-center" ref={root}>
      <button ref={trigger} type="button" class="yc-notification-center__trigger" aria-label={view().label} aria-expanded={open()} aria-controls="yc-notification-panel" onClick={toggle}>
        <Icon name="bell" size={20} />
        <Show when={failed() || unread() > 0}><span class="yc-notification-center__badge" classList={{ "yc-notification-center__badge--error": failed() }} aria-hidden="true">{view().badge}</span></Show>
      </button>
      <Show when={open() || leaving()}>
        <div class="yc-notification-scrim" classList={{ "yc-notification-scrim--leaving": leaving() }} aria-hidden="true" onClick={() => close(false)} />
        <section id="yc-notification-panel" class="yc-notification-panel" classList={{ "yc-notification-panel--leaving": leaving() }} role="region" aria-label="Notifications" aria-hidden={leaving() ? "true" : undefined} inert={leaving()} onAnimationEnd={finish} onAnimationCancel={finish}>
          <header class="yc-notification-panel__head">
            <h2>Notifications</h2>
            <Show when={newCount() > 0}><span class="yc-notification-panel__new">{newCount()} new</span></Show>
            <span class="yc-notification-panel__spacer" />
            <Show when={unread() > 0}>
              <button type="button" class="yc-notification-panel__action" aria-label="Read all" data-tooltip="Read all" onClick={() => { void remote.store.readAllNotifications(); trigger?.focus() }}><Icon name="check-all" size={16} /></button>
            </Show>
            <button type="button" class="yc-notification-panel__close" aria-label="Close notifications" onClick={() => close(true)}><Icon name="close" size={16} /></button>
          </header>
          <Show when={failed()}>
            <div class="yc-notification-panel__error" role="alert">
              <span>{sync().message}</span>
              <button type="button" class="yc-notification-panel__retry" onClick={() => void remote.store.reloadNotifications()}>Retry</button>
            </div>
          </Show>
          <Show when={alerts()}>{(view) => (
            <div class="yc-notification-panel__alerts">
              <span class="yc-notification-panel__alerts-text" role="status" aria-live="polite">{view().text}</span>
              <Show when={view().action}>{(action) => <button type="button" class="button button--secondary button--small" aria-busy={pushBusy()} onClick={(event) => void enableAlerts(event)}>{pushBusy() ? "Turning on…" : action()}</button>}</Show>
            </div>
          )}</Show>
          <div class="yc-notification-panel__scroll">
            <Show when={notifications().length > 0} fallback={<div class="yc-notification-panel__empty">
              <Icon name={sync().status === "ready" && sync().total === 0 ? "check" : "bell"} size={24} />
              <strong>{failed() ? "Notification sync unavailable" : sync().status === "loading" ? "Checking for news…" : sync().total > 0 ? "Notices hidden by settings" : "You're all caught up"}</strong>
              <span>{sync().total > 0 ? "Load older notices or change In app settings." : failed() ? "Retry to check stored notices." : "New activity lands here."}</span>
            </div>}>
              <For each={groups().map((group) => group.label)}>{(label) => {
                const entries = () => groups().find((group) => group.label === label)?.items ?? []
                const blocks = createMemo(() => partitionDayItems(entries()))
                return <section class="yc-notification-group" aria-label={label}>
                  <h3>{label}</h3>
                  <ul data-stagger><For each={[...blocks().keys()]}>{(key) => {
                    const block = () => blocks().get(key)
                    const renderItem = (item: () => NotificationItemState | undefined) => (
                      <Show when={item()}>{(current) => {
                        const target = () => notificationTurnTarget(current())
                        return (
                          <li class={`yc-notification yc-notification--${current().category}`} data-resolved={isNotificationResolved(current()) ? "true" : undefined}>
                            <Show when={isNotificationUnread(current())}><span class="yc-notification__unread" aria-label="Unread" /></Show>
                            <span class="yc-notification__icon" aria-hidden="true"><Icon name={kinds[current().category].icon} size={16} /></span>
                            <button type="button" class="yc-notification__open" disabled={!current().sessionID && !current().deviceID} onClick={() => {
                              const sessionID = current().sessionID
                              const deviceID = current().deviceID
                              if (!sessionID && !deviceID) return
                              if (isNotificationUnread(current())) void remote.store.readNotification(current().id)
                              close(false)
                              const turn = target()
                              if (turn && props.onOpenTurn) props.onOpenTurn(turn.sessionID, turn.turnID)
                              else if (sessionID) props.onOpenSession(sessionID)
                              else if (deviceID) props.onOpenUsage(deviceID)
                            }}>
                              <strong>{kinds[current().category].label}<Show when={isNotificationResolved(current())}> <span class="yc-notification__status">Resolved</span></Show></strong>
                              <span>{current().sessionTitle ?? current().body}</span>
                            </button>
                            <time datetime={new Date(current().at).toISOString()}>{notificationAge(current().at, clock())}</time>
                            <button type="button" class="yc-notification__dismiss" aria-label={`Dismiss ${kinds[current().category].label}`} onClick={(event) => dismiss(current().id, event)}><Icon name="close" size={16} /></button>
                          </li>
                        )
                      }}</Show>
                    )
                    return <Show when={block()}>{(resolved) => {
                      const current = resolved()
                      if (current.kind === "item") return renderItem(() => entries().find((entry) => entry.id === current.item.id))
                      const group = () => {
                        const latest = resolved()
                        return latest.kind === "session" ? latest.group : current.group
                      }
                      return (
                        <li class="yc-notification-session-group" data-session-group={group().sessionID}>
                          <div class="yc-notification-session-head">
                            <span>{group().label}</span>
                            <span>{group().count} alerts{group().unreadCount > 0 ? ` · ${group().unreadCount} unread` : ""}</span>
                          </div>
                          <ul class="yc-notification-session-list">
                            <For each={group().items.map((entry) => entry.id)}>{(id) => renderItem(() => entries().find((entry) => entry.id === id))}</For>
                          </ul>
                        </li>
                      )
                    }}</Show>
                  }}</For></ul>
                </section>
              }}</For>
            </Show>
            <Show when={hasMore()}>
              <button type="button" class="yc-notification-panel__more" disabled={sync().loadingMore} onClick={() => void remote.store.loadMoreNotifications()}>{sync().loadingMore ? "Fetching more…" : `Load more (${view().remaining})`}</button>
            </Show>
            <Show when={capped()}><p class="yc-notification-panel__foot">Showing the newest {sync().loaded} of {sync().total}. Read notifications to see older ones.</p></Show>
          </div>
        </section>
      </Show>
    </div>
  )
}

function NoticeToast(props: { readonly notification: () => NotificationItemState; readonly onOpenSession: (id: string) => void; readonly onOpenTurn?: (sessionID: string, turnID: string) => void; readonly onDismiss: (id: string) => void }): JSX.Element {
  const remote = useRemote()
  return (
    <Toast class={`yc-toast--${props.notification().category}`} onDismiss={() => props.onDismiss(props.notification().id)}>{(dismiss) => <>
      <span class="yc-toast__icon" aria-hidden="true"><Icon name={kinds[props.notification().category].icon} size={20} /></span>
      <div class="yc-toast__body"><strong>{kinds[props.notification().category].label}</strong><span>{props.notification().sessionTitle ?? props.notification().body}</span></div>
      <Show when={props.notification().sessionID}><button type="button" class="yc-toast__open" onClick={() => { const current = props.notification(); const sessionID = current.sessionID; if (sessionID) { if (isNotificationUnread(current)) void remote.store.readNotification(current.id); const turn = notificationTurnTarget(current); if (turn && props.onOpenTurn) props.onOpenTurn(turn.sessionID, turn.turnID); else props.onOpenSession(sessionID) } dismiss() }}>Open</button></Show>
      <button type="button" class="yc-toast__close" aria-label={`Dismiss ${kinds[props.notification().category].label} toast`} onClick={dismiss}><Icon name="close" size={16} /></button>
    </>}</Toast>
  )
}

function OutcomeToast(props: { readonly toast: MutationToast }): JSX.Element {
  const remote = useRemote()
  return (
    <Toast class={`mutation-toast mutation-toast--${props.toast.state}`} role="alert" onDismiss={() => remote.store.dismissMutationToast(props.toast.id)}>{(dismiss) => <>
      <span class="yc-toast__icon" aria-hidden="true" data-feedback="failure"><Icon name="alert" size={20} /></span>
      <div class="yc-toast__body"><strong>{props.toast.label} · {props.toast.state === "unknown" ? "Outcome unknown" : "Failed"}</strong><Show when={props.toast.detail}><span>{props.toast.detail}</span></Show></div>
      <Show when={remote.state().mutations.some((mutation) => mutation.id === props.toast.id)}><button type="button" class="yc-toast__open" aria-label={`Retry ${props.toast.label}`} onClick={() => { if (dismiss()) void remote.store.retryMutation(props.toast.id) }}>Retry</button></Show>
      <button type="button" class="yc-toast__close" aria-label={`Dismiss ${props.toast.label} outcome`} onClick={dismiss}><Icon name="close" size={16} /></button>
    </>}</Toast>
  )
}

export function ToastLayer(props: { readonly sessionID: string | undefined; readonly onOpenSession: (sessionID: string) => void; readonly onOpenTurn?: (sessionID: string, turnID: string) => void }): JSX.Element {
  const remote = useRemote()
  const [queue, setQueue] = createSignal<readonly RemoteNotificationView[]>([])
  let seen = new Set(remote.state().notifications.map((entry) => entry.id))
  createEffect(() => {
    const entries = remote.state().notifications
    const added = newlyAddedNotifications(seen, entries)
    seen = new Set(entries.map((entry) => entry.id))
    setQueue((current) => {
      const next = added.length ? enqueueToasts(current, added) : current
      const updated = next.map((entry) => entries.find((item) => item.id === entry.id) ?? entry)
      return updated.every((entry, index) => entry === next[index]) ? next : updated
    })
  })
  const outcomes = createMemo(() => (remote.state().mutationToasts ?? []).filter((toast) => toast.sessionID === props.sessionID).reverse().slice(0, maxToasts))
  const measureLayer = (layer: HTMLElement) => {
    const clearHeader = () => {
      const bottoms = Array.from(document.querySelectorAll("[data-toast-clearance]"), (element) => element.getBoundingClientRect().bottom)
      if (bottoms.length > 0) layer.style.setProperty("--yc-toast-offset", `${Math.max(...bottoms)}px`)
    }
    createEffect(() => {
      if (outcomes().length + queue().length > 0) clearHeader()
    })
    window.addEventListener("resize", clearHeader)
    onCleanup(() => window.removeEventListener("resize", clearHeader))
  }
  return (
    <Show when={outcomes().length + queue().length > 0}>
      <aside ref={measureLayer} class="yc-toasts" role="status" aria-live="polite" aria-label="Toasts">
        <For each={outcomes()}>{(toast) => <OutcomeToast toast={toast} />}</For>
        <For each={queue().slice(0, maxToasts - outcomes().length).map((entry) => entry.id)}>{(id) => <NoticeToast notification={() => remote.state().notifications.find((entry) => entry.id === id) ?? queue().find((entry) => entry.id === id)!} onOpenSession={props.onOpenSession} onOpenTurn={props.onOpenTurn} onDismiss={(dismissed) => setQueue((current) => current.filter((entry) => entry.id !== dismissed))} />}</For>
      </aside>
    </Show>
  )
}
