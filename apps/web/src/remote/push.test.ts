import { normalizeNotificationPreferences, pushCategoriesFor } from "./preferences"
import { expect, test } from "bun:test"
import type { PushCategories, PushSubscriptionInput } from "@ycoding-ai/remote"
import { enablePush, disablePush, savePushCategories, syncPushState, pushSupport, pushStatusView, type PushPlatform } from "./push"

const allOn: PushCategories = { "agent-completed": true, "approval-requested": true, "machine-offline": true, "quota-pace": true }
const quiet: PushCategories = { "agent-completed": false, "approval-requested": true, "machine-offline": false, "quota-pace": false }

type FixtureSubscription = { endpoint: string; getKey: (name: string) => ArrayBuffer | null; unsubscribe: () => Promise<boolean>;
  options?: { applicationServerKey: ArrayBuffer | null } }

function serverKey() {
  const key = new Uint8Array(65)
  key[0] = 4
  return key
}

function existingSubscription(h: ReturnType<typeof fixture>, key: Uint8Array<ArrayBuffer>): FixtureSubscription {
  return { endpoint: "https://fcm.googleapis.com/send/existing", getKey: (name) => new Uint8Array(name === "p256dh" ? 65 : 16).buffer,
    options: { applicationServerKey: key.buffer.slice(0) },
    unsubscribe: async () => { h.calls.push("unsubscribe-existing"); h.setSubscription(null); return true } }
}

function fixture() {
  const calls: string[] = []
  const registered: string[] = []
  const inputs: PushSubscriptionInput[] = []
  const removed: string[] = []
  let permission: NotificationPermission = "default"
  let subscription: FixtureSubscription | null = null
  const bytes = (size: number) => new Uint8Array(size).buffer
  const platform: PushPlatform = {
    secure: true, supported: true, installed: true,
    permission: () => permission,
    requestPermission: async () => { calls.push("permission"); permission = "granted"; return permission },
    registration: async () => ({ pushManager: {
      getSubscription: async () => subscription,
      subscribe: async () => {
        calls.push("subscribe")
        subscription = { endpoint: "https://fcm.googleapis.com/send/a", getKey: (name) => name === "p256dh" ? bytes(65) : bytes(16),
          unsubscribe: async () => { calls.push("unsubscribe"); subscription = null; return true } }
        return subscription
      },
    } }),
  }
  const http = {
    key: async () => ({ ok: true as const, value: { publicKey: "BA" + "A".repeat(85) } }),
    subscribe: async (input: PushSubscriptionInput) => { calls.push("register"); registered.push(input.endpoint); inputs.push(input); return { ok: true as const, value: undefined } },
    remove: async (endpoint: string) => { calls.push("remove"); removed.push(endpoint); return { ok: true as const, value: undefined } },
  }
  return { platform, http, calls, registered, removed, inputs, setPermission: (value: NotificationPermission) => { permission = value },
    setSubscription: (value: FixtureSubscription | null) => { subscription = value } }
}

test("independent failure alerts narrow the push filter without changing the four wire channels or broadening a project choice", async () => {
  const h = fixture()
  const choices = (input: boolean, failed: boolean) => () => pushCategoriesFor(normalizeNotificationPreferences({
    "approval-requested": { desktop: input }, "task-failed": { desktop: failed },
  }))
  await enablePush(h.platform, h.http, choices(true, false))
  await savePushCategories(h.platform, h.http, choices(false, true))
  await savePushCategories(h.platform, h.http, choices(true, false), () => ({ scope: "selected", sessionIDs: ["ses_expected"], categories: ["failure", "question"] }))
  await savePushCategories(h.platform, h.http, choices(false, false))
  expect(h.inputs.map(input => "categories" in input ? [input.categories, input.coordinationFilter] : undefined)).toEqual([
    [allOn, { scope: "all", categories: ["question", "permission", "review", "completion"] }],
    [allOn, { scope: "all", categories: ["failure", "completion"] }],
    [allOn, { scope: "selected", sessionIDs: ["ses_expected"], categories: ["question"] }],
    [{ ...allOn, "approval-requested": false }, undefined],
  ])
})

test("push support distinguishes secure installed capability and permission denial", async () => {
  const test = fixture()
  expect(pushSupport({ ...test.platform, secure: false })).toBe("unsupported")
  expect(pushSupport({ ...test.platform, installed: false })).toBe("unsupported")
  test.setPermission("denied")
  expect(pushSupport(test.platform)).toBe("blocked")
  test.setPermission("default")
  expect(await syncPushState(test.platform, test.http, () => allOn)).toBe("off")
  const unavailable = { ...test.http, key: async () => ({ ok: false as const, status: 503, kind: "http" as const, message: "Web Push is unavailable" }) }
  expect(await syncPushState(test.platform, unavailable, () => allOn)).toBe("unavailable")
  const unauthenticated = { ...test.http, key: async () => ({ ok: false as const, status: 401, kind: "http" as const, message: "Sign in" }) }
  expect(await syncPushState(test.platform, unauthenticated, () => allOn)).toBe("error")
})

test("push Settings labels every capability and permission state without claiming delivery while blocked", () => {
  expect(pushStatusView("unsupported")).toMatchObject({ label: "Unsupported", disabled: true, pressed: false })
  expect(pushStatusView("unavailable")).toMatchObject({ label: "Not enabled", disabled: true, pressed: false })
  expect(pushStatusView("blocked")).toMatchObject({ label: "Blocked", disabled: true, pressed: false })
  expect(pushStatusView("off")).toMatchObject({ label: "Turn on", disabled: false, pressed: false })
  expect(pushStatusView("off").detail).toBe("Turn on to receive the System alerts chosen above on this device when YCoding is closed.")
  expect(pushStatusView("needs-setup")).toMatchObject({ label: "Re-enable", disabled: false, pressed: false })
  expect(pushStatusView("on")).toMatchObject({ label: "Turn off", disabled: false, pressed: true })
  expect(pushStatusView("on").detail).toBe("Push is registered on this device for the System alerts chosen above.")
})

test("a granted device with a revoked browser subscription shows push off and offers re-enable", async () => {
  const h = fixture()
  h.setPermission("granted")
  expect(await syncPushState(h.platform, h.http, () => allOn)).toBe("needs-setup")
  expect(pushStatusView(await syncPushState(h.platform, h.http, () => allOn)).detail).toContain("no active subscription")
  expect(await enablePush(h.platform, h.http, () => allOn)).toEqual({ status: "on" })
  expect(h.calls).toEqual(["permission", "subscribe", "register"])
})

test("push enable requests permission on click, registers only after subscribe, and disable removes before unsubscribe", async () => {
  const test = fixture()
  expect(await enablePush(test.platform, test.http, () => allOn)).toEqual({ status: "on" })
  expect(test.calls).toEqual(["permission", "subscribe", "register"])
  expect(await syncPushState(test.platform, test.http, () => allOn)).toBe("on")
  expect(await disablePush(test.platform, test.http)).toEqual({ status: "off" })
  expect(test.calls).toEqual(["permission", "subscribe", "register", "register", "remove", "unsubscribe"])
})

test("sync re-registers this device's existing subscription with the relay on every workspace load", async () => {
  const h = fixture()
  h.setPermission("granted")
  h.setSubscription(existingSubscription(h, serverKey()))
  expect(await syncPushState(h.platform, h.http, () => allOn)).toBe("on")
  expect(h.calls).toEqual(["register"])
  expect(h.registered).toEqual(["https://fcm.googleapis.com/send/existing"])
})

test("sync replaces a subscription made for a rotated server key before registering it", async () => {
  const h = fixture()
  h.setPermission("granted")
  const rotated = serverKey()
  rotated[1] = 9
  h.setSubscription(existingSubscription(h, rotated))
  expect(await syncPushState(h.platform, h.http, () => allOn)).toBe("on")
  expect(h.calls).toEqual(["unsubscribe-existing", "subscribe", "register", "remove"])
  expect(h.registered).toEqual(["https://fcm.googleapis.com/send/a"])
  expect(h.removed).toEqual(["https://fcm.googleapis.com/send/existing"])
})

test("sync reports a relay rejection instead of claiming push is on", async () => {
  const h = fixture()
  h.setPermission("granted")
  h.setSubscription(existingSubscription(h, serverKey()))
  const failing = { ...h.http, subscribe: async () => ({ ok: false as const, status: 500, kind: "http" as const, message: "Failed" }) }
  expect(await syncPushState(h.platform, failing, () => allOn)).toBe("error")
})

test("sync leaves an ungranted or unsubscribed device untouched", async () => {
  const h = fixture()
  expect(await syncPushState(h.platform, h.http, () => allOn)).toBe("off")
  h.setPermission("granted")
  expect(await syncPushState(h.platform, h.http, () => allOn)).toBe("needs-setup")
  expect(h.calls).toEqual([])
})

test("push registration failure rolls back a newly created browser subscription", async () => {
  const test = fixture()
  const failing = { ...test.http, subscribe: async () => ({ ok: false as const, status: 500, kind: "http" as const, message: "Failed" }) }
  expect(await enablePush(test.platform, failing, () => allOn)).toEqual({ status: "error", message: "Failed" })
  expect(test.calls).toEqual(["permission", "subscribe", "unsubscribe"])
})

test("enabling and every workspace load register this device with its own System choices", async () => {
  const h = fixture()
  expect(await enablePush(h.platform, h.http, () => quiet)).toEqual({ status: "on" })
  expect(await syncPushState(h.platform, h.http, () => quiet)).toBe("on")
  expect(h.inputs.map((input) => "categories" in input ? input.categories : undefined)).toEqual([quiet, quiet])
})

test("changing a System choice updates this device's subscription and never claims a failed update was saved", async () => {
  const h = fixture()
  expect(await savePushCategories(h.platform, h.http, () => quiet)).toEqual({ status: "off" })
  expect(h.inputs).toEqual([])
  h.setPermission("granted")
  h.setSubscription(existingSubscription(h, serverKey()))
  expect(await savePushCategories(h.platform, h.http, () => quiet)).toEqual({ status: "on" })
  expect(h.inputs).toEqual([{ endpoint: "https://fcm.googleapis.com/send/existing", keys: { p256dh: expect.any(String), auth: expect.any(String) }, categories: quiet }])
  const failing = { ...h.http, subscribe: async () => ({ ok: false as const, status: 503, kind: "http" as const, message: "Web Push is unavailable" }) }
  expect(await savePushCategories(h.platform, failing, () => allOn)).toEqual({ status: "error",
    message: "Saved on this device only. Closed-app alerts still use the previous choice: Web Push is unavailable" })
})

test("enabling reads this device's System choices when it writes them, after a slow permission prompt and key read", async () => {
  const h = fixture()
  const permission = Promise.withResolvers<NotificationPermission>()
  const key = Promise.withResolvers<{ ok: true; value: { publicKey: string } }>()
  let choices = allOn
  const enabling = enablePush({ ...h.platform, requestPermission: () => permission.promise }, { ...h.http, key: () => key.promise }, () => choices)
  choices = quiet
  permission.resolve("granted")
  h.setPermission("granted")
  await Bun.sleep(0)
  choices = { ...quiet, "machine-offline": true }
  key.resolve({ ok: true, value: { publicKey: "BA" + "A".repeat(85) } })
  expect(await enabling).toEqual({ status: "on" })
  expect(h.inputs.map((input) => "categories" in input ? input.categories : undefined)).toEqual([{ ...quiet, "machine-offline": true }])
})

test("registrations from this page reach the relay one at a time, in call order, each with the choices current when it is sent", async () => {
  const h = fixture()
  h.setPermission("granted")
  h.setSubscription(existingSubscription(h, serverKey()))
  const gates: { resolve: () => void }[] = []
  const sent: PushCategories[] = []
  const http = { ...h.http, subscribe: async (input: PushSubscriptionInput) => {
    if ("categories" in input) sent.push(input.categories)
    const gate = Promise.withResolvers<void>()
    gates.push(gate)
    await gate.promise
    return { ok: true as const, value: undefined }
  } }
  let choices = quiet
  const first = savePushCategories(h.platform, http, () => choices)
  const second = savePushCategories(h.platform, http, () => choices)
  await Bun.sleep(0)
  expect(sent).toEqual([quiet])
  choices = allOn
  gates[0]?.resolve()
  await first
  await Bun.sleep(0)
  expect(sent).toEqual([quiet, allOn])
  gates[1]?.resolve()
  expect(await second).toEqual({ status: "on" })
})

const selected = { scope: "selected" as const, sessionIDs: ["ses_lead"], categories: ["failure" as const] }

test("reading a restored OS grant does not re-register the device, renew its subscription or ask for permission", async () => {
  const h = fixture()
  h.setPermission("granted")
  expect(await syncPushState(h.platform, h.http)).toBe("needs-setup")
  const key = serverKey()
  h.setSubscription(existingSubscription(h, key))
  expect(await syncPushState(h.platform, h.http)).toBe("on")
  key[1] = 1
  h.setSubscription(existingSubscription(h, key))
  expect(await syncPushState(h.platform, h.http)).toBe("needs-setup")
  expect(h.calls).toEqual([])
})

test("a registration carries the coordination filter only when it narrows delivery", async () => {
  const test = fixture()
  test.setPermission("granted")
  expect(await enablePush(test.platform, test.http, () => allOn, () => selected)).toEqual({ status: "on" })
  expect(test.inputs.at(-1)).toMatchObject({ categories: allOn, coordinationFilter: selected })
  expect(await savePushCategories(test.platform, test.http, () => allOn, () => undefined)).toEqual({ status: "on" })
  expect(test.inputs.at(-1)).toMatchObject({ categories: allOn })
  expect(test.inputs.at(-1)).not.toHaveProperty("coordinationFilter")
  expect(await savePushCategories(test.platform, test.http, () => quiet, () => ({ scope: "all", categories: [] }))).toEqual({ status: "on" })
  expect(test.inputs.at(-1)).toMatchObject({ categories: quiet, coordinationFilter: { scope: "all", categories: [] } })
})

test("syncing an existing subscription re-registers the stored filter and an unreachable relay keeps the previous choice visible", async () => {
  const test = fixture()
  test.setPermission("granted")
  await enablePush(test.platform, test.http, () => allOn)
  expect(await syncPushState(test.platform, test.http, () => allOn, () => selected)).toBe("on")
  expect(test.inputs.at(-1)).toMatchObject({ coordinationFilter: selected })
  const failing = { ...test.http, subscribe: async () => ({ ok: false as const, status: 500, kind: "http" as const, message: "relay down" }) }
  const saved = await savePushCategories(test.platform, failing, () => allOn, () => selected)
  expect(saved.status).toBe("error")
  expect(saved.message).toContain("Closed-app alerts still use the previous choice")
})

async function withProjectChoice(run: () => Promise<void>) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage")
  const items = new Map([
    ["ycoding.remote.notification-filter", JSON.stringify({ scope: "coordinators" })],
    ["ycoding.remote.notification-filter.projects", JSON.stringify({ prj_a: { scope: "all" } })],
    ["ycoding.remote.notification-filter.members", JSON.stringify({ prj_a: ["ses_master", "ses_member"] })],
  ])
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (key: string) => items.get(key) ?? null, setItem: (key: string, value: string) => { items.set(key, value) } } })
  try { await run() } finally {
    if (previous) Object.defineProperty(globalThis, "localStorage", previous)
    else delete (globalThis as { localStorage?: unknown }).localStorage
  }
}

test("a relay that keeps project choices renews the subscription with them, without asking for permission", async () => {
  await withProjectChoice(async () => {
    const h = fixture()
    h.setPermission("granted")
    h.setSubscription(existingSubscription(h, serverKey()))
    const http = { ...h.http, key: async () => ({ ok: true as const, value: { publicKey: "BA" + "A".repeat(85), projectFilters: true as const } }) }
    expect(await savePushCategories(h.platform, http, () => allOn, () => ({ scope: "coordinators" }))).toEqual({ status: "on" })
    expect(h.inputs[0]).toMatchObject({ coordinationFilter: { scope: "coordinators" }, projectFilters: [{ sessionIDs: ["ses_master", "ses_member"], allowedSessionIDs: ["ses_master", "ses_member"] }] })
    expect(h.calls).toEqual(["register"])
  })
})

test("failure-only System alerts also restrict every project and preserve its member selection", async () => {
  await withProjectChoice(async () => {
    const h = fixture()
    h.setPermission("granted")
    h.setSubscription(existingSubscription(h, serverKey()))
    const http = { ...h.http, key: async () => ({ ok: true as const, value: { publicKey: "BA" + "A".repeat(85), projectFilters: true as const } }) }
    const channels = () => pushCategoriesFor(normalizeNotificationPreferences({ "approval-requested": { desktop: false }, "task-failed": { desktop: true } }))
    expect(await savePushCategories(h.platform, http, channels)).toEqual({ status: "on" })
    expect(h.inputs[0]).toMatchObject({
      coordinationFilter: { scope: "coordinators", categories: ["failure", "completion"] },
      projectFilters: [{ sessionIDs: ["ses_master", "ses_member"], allowedSessionIDs: ["ses_master", "ses_member"], categories: ["failure", "completion"] }],
    })
  })
})

test("an older relay gets no new field and the widest of the choices, so nothing is missed", async () => {
  await withProjectChoice(async () => {
    const h = fixture()
    h.setPermission("granted")
    h.setSubscription(existingSubscription(h, serverKey()))
    expect(await savePushCategories(h.platform, h.http, () => allOn, () => ({ scope: "coordinators" }))).toEqual({ status: "on" })
    expect(h.inputs[0]).not.toHaveProperty("projectFilters")
    expect(h.inputs[0]).not.toHaveProperty("coordinationFilter")
  })
})
