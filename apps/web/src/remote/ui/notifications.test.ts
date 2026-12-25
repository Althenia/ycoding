import { describe, expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { NOTICE_WINDOW } from "../notifications"
import {
  enqueueToasts,
  groupActionableAlertsBySession,
  groupNotifications,
  isNotificationResolved,
  isNotificationUnread,
  joinActionableNotifications,
  loadReadAlertKeys,
  noticeCenterView,
  notificationAge,
  notificationReadKey,
  notificationTurnTarget,
  newlyAddedNotifications,
  saveReadAlertKeys,
  systemAlertsView,
  type NotificationItemState,
} from "./notifications"
import type { RemoteNotificationView } from "../notifications"
import type { SessionView } from "../projection"

test("Atelier notifications use a serif sheet title and bare open rows without removing the unread badge", async () => {
  const sheet = await readStylesheet("../remote/ui/notifications.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".yc-notification-panel__head h2").font).toContain("var(--yc-font-serif)")
  expect(base(".yc-notification__icon").background).toBe("transparent")
  expect(base(".yc-notification + .yc-notification")["border-block-start"]).toBe("var(--yc-border-width) solid var(--yc-line-divider)")
  expect(base(".yc-notification-center__badge").background).toBe("var(--yc-ink)")
})

const today = new Date(2026, 8, 27, 12).getTime()
const notice = (id: string, at: number, live = true): RemoteNotificationView => ({
  id, at, synced: true, live, category: "approval-requested", title: "YCoding — needs your attention", body: "A session is waiting for you.",
  sessionID: "ses_a", sessionTitle: "Alpha",
})

describe("notification presentation", () => {
  test("groups ordered entries by calendar day without changing identity", () => {
    const entries = [notice("today", today), notice("yesterday", new Date(2026, 8, 26, 23).getTime()), notice("older", new Date(2026, 8, 20).getTime())]
    const groups = groupNotifications(entries, today)
    expect(groups.map((group) => group.label).slice(0, 2)).toEqual(["Today", "Yesterday"])
    expect(groups.map((group) => group.items.map((item) => item.id))).toEqual([["today"], ["yesterday"], ["older"]])
    expect(groups[1]?.items[0]).toBe(entries[1])
  })

  test("keeps notice IDs and day groups stable across re-reads and minute updates", () => {
    const entries = [notice("first", today - 3 * 60_000), notice("second", today - 8 * 60_000)]
    const before = groupNotifications(entries, today)
    const after = groupNotifications(entries, today + 60_000)
    expect(after.map((group) => group.label)).toEqual(before.map((group) => group.label))
    expect(after.flatMap((group) => group.items.map((entry) => entry.id))).toEqual(["first", "second"])
  })

  test("uses short relative labels before calendar dates and clamps future timestamps", () => {
    expect(notificationAge(today + 1000, today)).toBe("now")
    expect(notificationAge(today - 2 * 60_000, today)).toBe("2m")
    expect(notificationAge(today - 3 * 3_600_000, today)).toBe("3h")
    expect(notificationAge(today - 25 * 3_600_000, today)).not.toMatch(/^\d+[mh]$/)
  })

  test("only new IDs enter the newest-first three-toast queue", () => {
    const block = (id: string, at: number) => ({ ...notice(id, at), synced: false })
    const initial = [block("already", today)]
    const seen = new Set(initial.map((item) => item.id))
    expect(newlyAddedNotifications(seen, initial)).toEqual([])
    const added = [block("four", today + 4), block("three", today + 3), block("two", today + 2), block("one", today + 1), ...initial]
    expect(newlyAddedNotifications(seen, added).map((item) => item.id)).toEqual(["four", "three", "two", "one"])
    expect(enqueueToasts([notice("prior", today)], added.slice(0, 4)).map((item) => item.id)).toEqual(["four", "three", "two"])
    expect(enqueueToasts(added.slice(0, 3), [added[0]!]).map((item) => item.id)).toEqual(["four", "three", "two"])
  })

  test("an entry restored from a relay snapshot never enters the toast queue", () => {
    const seen = new Set<string>()
    const entries = [{ ...notice("live", today), synced: false }, { ...notice("snapshot", today - 1, false), synced: false }]
    expect(newlyAddedNotifications(seen, entries).map((item) => item.id)).toEqual(["live"])
  })

  test("only a guardrail block raised live in this page pops a toast; finished work, machine status, and relay attention stay in the center", () => {
    const entries: RemoteNotificationView[] = [
      { ...notice("guardrail-block", today), synced: false },
      { ...notice("relay-attention", today), synced: true },
      { ...notice("finished", today), category: "agent-completed", title: "YCoding — work finished", body: "A session finished all its work." },
      { ...notice("offline_dev_1_1", today), synced: false, category: "machine-offline", title: "YCoding — machine offline", body: "The connected machine stopped reporting.", sessionID: undefined },
    ]
    expect(newlyAddedNotifications(new Set(), entries).map((item) => item.id)).toEqual(["guardrail-block"])
    expect(noticeCenterView({ status: "ready", total: 2, loaded: 2, hidden: 0, loadingMore: false, message: undefined }, entries).unread).toBe(4)
  })

  test("counts every stored unread notice even when its in-app category is muted", () => {
    const sync = { status: "ready", total: 7, loaded: 3, hidden: 1, loadingMore: false, message: undefined } as const
    const local = { ...notice("local", today), synced: false }
    expect(noticeCenterView(sync, [notice("a", today), local])).toMatchObject({ unread: 8, badge: "8", label: "Notifications, 8 unread", failed: false })
    expect(noticeCenterView({ ...sync, total: 12 }, [])).toMatchObject({ unread: 12, badge: "9+" })
    expect(noticeCenterView({ ...sync, total: 0, loaded: 0, hidden: 0 }, [])).toMatchObject({ unread: 0, badge: "", label: "Notifications" })
  })

  test("offers Load more while older relay notices remain and the window has room, then states the cap", () => {
    const sync = { status: "ready", total: 90, loaded: 50, hidden: 0, loadingMore: false, message: undefined } as const
    expect(noticeCenterView(sync, [])).toMatchObject({ hasMore: true, capped: false, remaining: 40 })
    expect(noticeCenterView({ ...sync, loaded: 90 }, [])).toMatchObject({ hasMore: false, capped: false, remaining: 0 })
    expect(noticeCenterView({ ...sync, total: NOTICE_WINDOW + 5, loaded: NOTICE_WINDOW }, [])).toMatchObject({ hasMore: false, capped: true, remaining: 5 })
  })

  test("a sync error is never displayed as synced: the badge, label, and failure flag all say so", () => {
    const sync = { status: "error", total: 0, loaded: 0, hidden: 0, loadingMore: false, message: "Notifications: unavailable" } as const
    expect(noticeCenterView(sync, [])).toMatchObject({ failed: true, badge: "!", label: "Notifications, sync unavailable" })
    expect(noticeCenterView({ ...sync, total: 2, loaded: 2 }, [])).toMatchObject({ failed: true, badge: "!", label: "Notifications, 2 unread, sync unavailable" })
  })

  test("reduces notification motion through the global reduced-motion rule", async () => {
    const css = await Bun.file(new URL("./notifications.css", import.meta.url)).text()
    const base = await Bun.file(new URL("../../styles/base.css", import.meta.url)).text()
    expect(css).not.toContain("prefers-reduced-motion")
    const reduced = base.slice(base.indexOf("@media (prefers-reduced-motion: reduce)"))
    expect(reduced).toContain("animation-name: none !important")
    expect(reduced).toContain("transition-duration: 0s !important")
  })
})

describe("system alerts prompt", () => {
  test("offers an action only where the device can still be enabled", () => {
    expect(systemAlertsView("off", false, "")?.action).toBe("Turn on System alerts")
    expect(systemAlertsView("needs-setup", false, "")?.action).toBe("Re-enable")
    expect(systemAlertsView("error", false, "")?.action).toBe("Try again")
    for (const status of ["blocked", "unavailable", "unsupported"] as const) {
      const view = systemAlertsView(status, false, "")
      expect(view?.text).toBeTruthy()
      expect(view?.action).toBeUndefined()
    }
  })

  test("stays absent while checking and once Push is on, except to confirm a requested turn-on", () => {
    expect(systemAlertsView(undefined, false, "")).toBeUndefined()
    expect(systemAlertsView("on", false, "")).toBeUndefined()
    expect(systemAlertsView("on", true, "")).toEqual({ text: "System alerts are on for this device." })
  })

  test("reports the setup failure message", () => {
    expect(systemAlertsView("error", false, "Relay unreachable")?.text).toBe("System alerts could not be turned on: Relay unreachable")
  })
})

describe("session grouping, read vs resolution separation, and turn targets (#70)", () => {
  test("groups actionable alerts by session newest-first while preserving order inside each session", () => {
    const entries: NotificationItemState[] = [
      { ...notice("a2", today - 1_000), sessionID: "ses_alpha", sessionTitle: "Alpha" },
      { ...notice("b1", today - 2_000), sessionID: "ses_beta", sessionTitle: "Beta" },
      { ...notice("a1", today - 3_000), sessionID: "ses_alpha", sessionTitle: "Alpha", read: true },
      { ...notice("done", today - 500), category: "agent-completed", sessionID: "ses_alpha", sessionTitle: "Alpha" },
    ]
    const grouped = groupActionableAlertsBySession(entries)
    expect(grouped.map((group) => ({ sessionID: group.sessionID, count: group.count, unreadCount: group.unreadCount, ids: group.items.map((item) => item.id) }))).toEqual([
      { sessionID: "ses_alpha", count: 2, unreadCount: 1, ids: ["a2", "a1"] },
      { sessionID: "ses_beta", count: 1, unreadCount: 1, ids: ["b1"] },
    ])
  })

  test("keeps unread independent from resolution and excludes only explicitly read local entries from unread count", () => {
    const resolvedUnread: NotificationItemState = { ...notice("r1", today), synced: false, resolved: true }
    const unresolvedRead: NotificationItemState = { ...notice("r2", today - 1_000), synced: false, read: true, resolved: false }
    expect(isNotificationUnread(resolvedUnread)).toBe(true)
    expect(isNotificationResolved(resolvedUnread)).toBe(true)
    expect(isNotificationUnread(unresolvedRead)).toBe(false)
    expect(isNotificationResolved(unresolvedRead)).toBe(false)
    const sync = { status: "ready", total: 0, loaded: 0, hidden: 0, loadingMore: false, message: undefined } as const
    expect(noticeCenterView(sync, [resolvedUnread, unresolvedRead]).unread).toBe(1)
  })

  test("extracts turn targets from messageID or turnID only when paired with a sessionID", () => {
    expect(notificationTurnTarget({ ...notice("t1", today), messageID: "msg_42" })).toEqual({ sessionID: "ses_a", turnID: "msg_42" })
    expect(notificationTurnTarget({ ...notice("t2", today), turnID: "turn_7" })).toEqual({ sessionID: "ses_a", turnID: "turn_7" })
    expect(notificationTurnTarget({ ...notice("t3", today), sessionID: undefined, messageID: "msg_42" })).toBeUndefined()
    expect(notificationTurnTarget(notice("t4", today))).toBeUndefined()
  })
})

test("attention groups never combine devices or treat resolved alerts as pending decisions", () => {
  const first = { ...notice("a", today), deviceID: "device-a" }
  const second = { ...notice("b", today - 1), deviceID: "device-b" }
  const groups = groupActionableAlertsBySession([first, second, { ...first, id: "resolved", resolved: true }])
  expect(groups.map(group => group.items.map(item => item.id))).toEqual([["a"], ["b"]])
})

describe("joinActionableNotifications and persisted read state (#70)", () => {
  const baseView = (overrides: Partial<SessionView> = {}): SessionView => ({
    id: "ses_alpha",
    title: "Alpha",
    location: "/repo",
    status: "idle",
    messages: [],
    requests: [],
    todos: [],
    ...overrides,
  } as SessionView)

  test("joins pending reviews and requests with notices without double-counting matching device+session notices", () => {
    const view = baseView({
      review: {
        status: "ready",
        items: [
          {
            kind: "guardrail",
            itemID: "rvw_1",
            sessionID: "ses_alpha",
            rootSessionID: "ses_alpha",
            sessionTitle: "Alpha",
            created: today - 1_000,
            reason: "defer_entry",
            action: "shell",
            resources: ["cat <(printf ONE)"],
            ruleIDs: ["shell-substitution-and-redirection"],
            detail: "Requires review",
          },
          {
            kind: "guardrail",
            itemID: "rvw_2",
            sessionID: "ses_alpha",
            rootSessionID: "ses_alpha",
            sessionTitle: "Alpha",
            created: today - 2_000,
            reason: "defer_entry",
            action: "shell",
            resources: ["cat <(printf TWO)"],
            ruleIDs: ["shell-substitution-and-redirection"],
            detail: "Requires review",
          },
        ],
      },
      requests: [
        {
          kind: "guardrail",
          id: "req_live_dup",
          sessionID: "ses_alpha",
          action: "shell",
          resources: ["cat <(printf ONE)"],
          ruleIDs: ["shell-substitution-and-redirection"],
          reason: "Requires review",
          metadata: { messageID: "msg_101" },
          askedAt: today - 900,
        },
      ],
    })
    const notices: NotificationItemState[] = [
      { ...notice("101", today - 500), deviceID: "dev_1", sessionID: "ses_alpha", synced: true },
      { ...notice("102", today - 400), deviceID: "dev_1", sessionID: "ses_alpha", category: "agent-completed", synced: true },
      { ...notice("103", today - 300), deviceID: "dev_2", sessionID: "ses_alpha", synced: true },
    ]
    const joined = joinActionableNotifications({
      notices,
      view,
      activeDeviceID: "dev_1",
      now: today,
    })
    const groups = groupActionableAlertsBySession(joined)
    expect(groups.map((g) => ({ sessionID: g.sessionID, deviceID: g.items[0]?.deviceID, count: g.count }))).toEqual([
      { sessionID: "ses_alpha", deviceID: "dev_2", count: 1 },
      { sessionID: "ses_alpha", deviceID: "dev_1", count: 2 },
    ])
    expect(joined.filter((item) => item.category === "agent-completed").map((item) => item.id)).toEqual(["102"])
    expect(joined.find((item) => item.reviewItemID === "rvw_1")?.messageID).toBe("msg_101")
    const sync = { status: "ready", total: 3, loaded: 3, hidden: 0, loadingMore: false, message: undefined } as const
    expect(noticeCenterView(sync, joined).unread).toBe(4)
  })

  test("extracts recovery tool messageID for turn target and drops row once resolved elsewhere", () => {
    const viewWithRecovery = baseView({
      review: {
        status: "ready",
        items: [
          {
            kind: "recovery",
            itemID: "rvw_rec_1",
            sessionID: "ses_alpha",
            rootSessionID: "ses_alpha",
            sessionTitle: "Alpha",
            created: today - 1_500,
            reason: "restart",
            tools: [{ messageID: "msg_rec_9", callID: "call_9", name: "shell" }],
          },
        ],
      },
    })
    const joined = joinActionableNotifications({ notices: [], view: viewWithRecovery, activeDeviceID: "dev_1", now: today })
    expect(joined.length).toBe(1)
    expect(notificationTurnTarget(joined[0]!)).toEqual({ sessionID: "ses_alpha", turnID: "msg_rec_9" })

    const afterResolve = joinActionableNotifications({ notices: [], view: baseView({ review: { status: "ready", items: [] } }), activeDeviceID: "dev_1", now: today })
    expect(afterResolve).toEqual([])
  })

  test("persists read keys separately from resolution and caps storage to 200 entries", () => {
    const store = new Map<string, string>()
    const storage = {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => { store.set(key, value) },
    }
    const readKey = notificationReadKey({ id: "review:rvw_1", deviceID: "dev_1", sessionID: "ses_alpha", reviewItemID: "rvw_1" })
    saveReadAlertKeys(new Set([readKey]), storage)
    const reloaded = loadReadAlertKeys(storage)
    expect(reloaded.has(readKey)).toBe(true)

    const view = baseView({
      review: {
        status: "ready",
        items: [
          {
            kind: "permission",
            itemID: "rvw_1",
            sessionID: "ses_alpha",
            rootSessionID: "ses_alpha",
            sessionTitle: "Alpha",
            created: today - 1_000,
            reason: "defer_entry",
            action: "shell",
            resources: ["echo hi"],
          },
          {
            kind: "permission",
            itemID: "rvw_2",
            sessionID: "ses_alpha",
            rootSessionID: "ses_alpha",
            sessionTitle: "Alpha",
            created: today - 2_000,
            reason: "defer_entry",
            action: "shell",
            resources: ["echo two"],
          },
        ],
      },
    })
    const joined = joinActionableNotifications({ notices: [], view, activeDeviceID: "dev_1", readKeys: reloaded, now: today })
    const group = groupActionableAlertsBySession(joined)[0]!
    expect(group.count).toBe(2)
    expect(group.unreadCount).toBe(1)
    expect(isNotificationUnread(joined.find((item) => item.reviewItemID === "rvw_1")!)).toBe(false)
    expect(isNotificationResolved(joined.find((item) => item.reviewItemID === "rvw_1")!)).toBe(false)
    expect(isNotificationUnread(joined.find((item) => item.reviewItemID === "rvw_2")!)).toBe(true)

    const many = new Set(Array.from({ length: 225 }, (_, i) => `k_${i}`))
    saveReadAlertKeys(many, storage)
    const capped = loadReadAlertKeys(storage)
    expect(capped.size).toBe(200)
    expect(capped.has("k_0")).toBe(false)
    expect(capped.has("k_224")).toBe(true)
  })

  test("shell.tsx wires onOpenTurn across NotificationCenter, NotificationsInboxPage, and ToastLayer after navigateToSession", async () => {
    const shell = await Bun.file(new URL("shell.tsx", import.meta.url)).text()
    expect(shell).toContain("const openTurn = (sessionID: string, turnID: string) => {")
    const openTurnBlock = shell.slice(shell.indexOf("const openTurn = (sessionID: string, turnID: string) => {"), shell.indexOf("const openTurn = (sessionID: string, turnID: string) => {") + 400)
    const navigateIndex = openTurnBlock.indexOf("navigateToSession(sessionID)")
    const rememberIndex = openTurnBlock.indexOf("atelier.remember(sessionID, { anchor: { top: 0, key: turnID } })")
    expect(navigateIndex).toBeGreaterThan(-1)
    expect(rememberIndex).toBeGreaterThan(navigateIndex)
    expect(openTurnBlock).toContain('atelier.set("focus", true)')
    expect(openTurnBlock).toContain('office.present("conversation")')

    const notificationCenters = shell.match(/<NotificationCenter\b[^>]*>/g) ?? []
    expect(notificationCenters.length).toBe(2)
    for (const tag of notificationCenters) {
      expect(tag).toContain("onOpenSession={openSession}")
      expect(tag).toContain("onOpenTurn={openTurn}")
    }
    const inbox = shell.match(/<NotificationsInboxPage\b[^>]*>/s)?.[0] ?? ""
    expect(inbox).toContain("onOpenSession={openSession}")
    expect(inbox).toContain("onOpenTurn={openTurn}")
    const toast = shell.match(/<ToastLayer\b[^>]*>/s)?.[0] ?? ""
    expect(toast).toContain("onOpenSession={openSession}")
    expect(toast).toContain("onOpenTurn={openTurn}")
  })
})

describe("a Session waiting elsewhere", () => {
  const status = (attention: string[], options: { failed?: string[]; lost?: string[] } = {}) => ({
    attention: new Set(attention), failed: new Set(options.failed ?? []), lost: new Set(options.lost ?? []), since: new Map(attention.map((id) => [id, 1_000])),
  })
  const join = (input: Partial<Parameters<typeof joinActionableNotifications>[0]>) => joinActionableNotifications({
    notices: [], view: undefined, activeDeviceID: "device", sessions: [{ id: "ses_owner", title: "Notice owner" }], now: 5_000, ...input,
  })
  const relayed: NotificationItemState = { id: "notice_1", category: "approval-requested", title: "t", body: "b", at: 2_000, sessionID: "ses_owner", synced: true, live: false, resolved: false }

  test("is exactly one unread entry naming that Session when the relay holds no notice for it", () => {
    const entries = join({ status: status(["ses_owner"]) })
    expect(entries.map((entry) => [entry.category, entry.sessionID, entry.sessionTitle, entry.at, isNotificationUnread(entry)])).toEqual([["approval-requested", "ses_owner", "Notice owner", 1_000, true]])
  })

  test("stays exactly one entry when the relay notice is there too", () => {
    expect(join({ status: status(["ses_owner"]), notices: [relayed] }).map((entry) => entry.id)).toEqual(["notice_1"])
  })

  test("adds nothing beside a request of the open Session's family", () => {
    const view = { id: "ses_owner", title: "Notice owner", requests: [{ kind: "permission", id: "per_1", action: "shell", resources: ["echo"], askedAt: 3_000 }] } as unknown as SessionView
    expect(join({ view, status: status(["ses_owner"]) }).map((entry) => entry.id)).toEqual(["request:per_1"])
    expect(join({ view: { ...view, id: "ses_child" }, viewParentID: "ses_owner", status: status(["ses_owner"]) }).map((entry) => entry.id)).toEqual(["request:per_1"])
  })

  test("adds nothing for a failed or lost Session, and nothing once it is answered", () => {
    expect(join({ status: status(["ses_owner"], { failed: ["ses_owner"] }) })).toEqual([])
    expect(join({ status: status(["ses_owner"], { lost: ["ses_owner"] }) })).toEqual([])
    expect(join({ status: status([]) })).toEqual([])
    expect(join({ status: status([]), notices: [relayed] }).map(isNotificationResolved)).toEqual([true])
  })

  test("a dismissal is remembered for the Session while it keeps waiting", () => {
    const [entry] = join({ status: status(["ses_owner"]) })
    const again = join({ status: status(["ses_owner"]), readKeys: new Set([notificationReadKey(entry!)]) })
    expect(again.map(isNotificationUnread)).toEqual([false])
    expect(notificationReadKey(entry!)).toBe("ntc:waiting:ses_owner")
  })
})
