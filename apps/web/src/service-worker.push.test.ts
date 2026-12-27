import { expect, test } from "bun:test"

test("service worker shows one notification per push including malformed and focused, opens Session, and resubscribes", async () => {
  const listeners = new Map<string, (event: unknown) => void>()
  const previous = { caches: Reflect.get(globalThis, "caches"), addEventListener: Reflect.get(globalThis, "addEventListener"), clients: Reflect.get(globalThis, "clients"),
    registration: Reflect.get(globalThis, "registration"), location: Reflect.get(globalThis, "location"), fetch: globalThis.fetch }
  let choice: string | undefined
  let storageFailed = false
  let ownershipStatus = 204
  let hideOnConfirmation = false
  const checks: { url: string; init: RequestInit | undefined }[] = []
  const lookups: unknown[] = []
  const removed: string[] = []
  const openedCaches: string[] = []
  Reflect.set(globalThis, "caches", {
    keys: async () => ["ycoding-web-shell-v1", "ycoding-web-shell-v5", "ycoding-notification-preferences", "unrelated"],
    delete: async (key: string) => { removed.push(key); return true },
    open: async (key: string) => { openedCaches.push(key); return { put: async () => {} } },
    match: async (key: string, options: MultiCacheQueryOptions) => {
      lookups.push([key, options])
      if (storageFailed) throw new Error("Storage unavailable")
      return choice === undefined ? undefined : new Response(choice)
    },
  })
  const shown: { title: string; options: Record<string, unknown> }[] = []
  const posted: unknown[] = []
  const calls: Request[] = []
  let focusFails = false
  let renewalStatus = 200
  let focused = 0
  const windowClient = { visibilityState: "visible", focused: true, url: "https://relay.test/remote", focus: async () => {
    if (focusFails) throw new Error("window closed")
    focused += 1
  },
    postMessage: (message: unknown) => posted.push(message) }
  const windowClients: typeof windowClient[] = [windowClient]
  let opened = ""
  Reflect.set(globalThis, "addEventListener", (name: string, listener: (event: unknown) => void) => listeners.set(name, listener))
  Reflect.set(globalThis, "clients", { claim: () => undefined, matchAll: async () => windowClients,
    openWindow: async (url: string) => { opened = url; return undefined } })
  Reflect.set(globalThis, "registration", { showNotification: async (title: string, options: Record<string, unknown>) => { shown.push({ title, options }) },
    pushManager: { subscribe: async () => ({ endpoint: "https://fcm.googleapis.com/send/replacement",
      getKey: (name: string) => new Uint8Array(name === "p256dh" ? 65 : 16).buffer }) } })
  Reflect.set(globalThis, "location", { origin: "https://relay.test" })
  Reflect.set(globalThis, "fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = new Request(new URL(input instanceof Request ? input.url : input instanceof URL ? input.href : input, "https://relay.test"), init)
    if (request.url.startsWith("https://relay.test/api/devices")) {
      checks.push({ url: request.url, init })
      if (ownershipStatus === 0) throw new DOMException("Timed out", "TimeoutError")
      if (hideOnConfirmation) choice = "hidden"
      return new Response(null, { status: ownershipStatus })
    }
    calls.push(request)
    return new URL(request.url).pathname === "/api/push/key" ? Response.json({ publicKey: "BA" + "A".repeat(85) })
      : Response.json({ subscribed: renewalStatus === 200 }, { status: renewalStatus })
  })
  try {
    await import("./service-worker")
    expect([...listeners.keys()].sort()).toEqual(["activate", "fetch", "install", "message", "notificationclick", "push", "pushsubscriptionchange"])
    const intercepted = (url: string, method: string, mode: string, destination: string) => {
      const responses: unknown[] = []
      listeners.get("fetch")?.({ request: { url, method, mode, destination }, respondWith: (response: Promise<unknown>) => responses.push(response.catch(() => undefined)) })
      return responses.length
    }
    expect(intercepted("https://relay.test/api/me", "GET", "navigate", "document")).toBe(0)
    for (const version of [4, 5]) {
      expect(intercepted(`https://relay.test/ws/v${version}/client?device=dev_1`, "GET", "cors", "websocket")).toBe(0)
      expect(intercepted(`https://relay.test/ws/v${version}/client?device=dev_1`, "GET", "navigate", "document")).toBe(0)
    }
    expect(intercepted("https://relay.test/api/remote/devices/dev_1/sessions/ses_a/attachments/digest?connectionEpoch=e&requestID=1&transferID=t", "GET", "cors", "image")).toBe(0)
    expect(intercepted("https://relay.test/auth/google", "GET", "navigate", "document")).toBe(0)
    expect(intercepted("https://relay.test/assets/index.js", "POST", "cors", "script")).toBe(0)
    expect(intercepted("https://relay.test/docs/usage", "GET", "navigate", "document")).toBe(1)
    calls.length = 0
    const emit = async (name: string, event: Record<string, unknown>) => {
      let pending: Promise<unknown> | undefined
      listeners.get(name)?.({ ...event, waitUntil: (promise: Promise<unknown>) => { pending = promise } })
      if (!pending) throw new Error(`Missing ${name} event handler`)
      await pending
    }
    await emit("push", { data: { json: () => { throw new Error("malformed") } } })
    expect(shown).toEqual([{ title: "YCoding — update", options: { body: "Open YCoding to check your work.", tag: "ycoding-update",
      icon: "/icons/icon-256.png", badge: "/icons/icon-256.png" } }])
    await emit("push", {})
    expect(shown).toHaveLength(2)
    expect(shown[1]).toEqual(shown[0])
    await emit("notificationclick", { notification: { close: () => undefined } })
    expect(opened).toBe("")
    expect(focused).toBe(1)
    windowClients.length = 0
    await emit("notificationclick", { notification: { close: () => undefined } })
    expect(opened).toBe("/remote")
    windowClients.push(windowClient)
    opened = ""
    const payload = { category: "approval-requested", sessionID: "ses_1", deviceID: "dev_1" }
    await emit("push", { data: { json: () => payload } })
    expect(shown).toHaveLength(3)
    expect(shown[2]).toMatchObject({ title: "YCoding — needs your attention", options: { tag: "ycoding-ses_1-approval-requested", data: { sessionID: "ses_1", deviceID: "dev_1" } } })
    windowClients.length = 0
    await emit("push", { data: { json: () => payload } })
    expect(shown).toHaveLength(4)
    expect(shown[3]).toMatchObject({ title: "YCoding — needs your attention", options: { tag: "ycoding-ses_1-approval-requested", data: { sessionID: "ses_1", deviceID: "dev_1" } } })
    await emit("push", { data: { json: () => ({ category: "agent-completed", sessionID: "ses_1", deviceID: "dev_1" }) } })
    expect(shown[4]).toMatchObject({ title: "YCoding — work finished", options: { body: "A session finished all its work.", tag: "ycoding-ses_1-agent-completed" } })
    expect(shown[3]).toMatchObject({ title: "YCoding — needs your attention", options: { body: "A session needs attention. Open it to review." } })
    await emit("push", { data: { json: () => ({ category: "agent-completed", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_3" }) } })
    await emit("push", { data: { json: () => ({ category: "agent-completed", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_4" }) } })
    expect(shown.slice(5).map((entry) => entry.options.tag)).toEqual(["ycoding-dev_1-ntc_3", "ycoding-dev_1-ntc_4"])
    await emit("push", { data: { json: () => ({ category: "machine-offline", deviceID: "dev_1", offlineAt: 1_790_000_000_000 }) } })
    expect(shown[7]).toEqual({ title: "YCoding — machine offline", options: { body: "The connected machine stopped reporting.",
      tag: "ycoding-dev_1-offline-1790000000000", icon: "/icons/icon-256.png", badge: "/icons/icon-256.png" } })
    await emit("push", { data: { json: () => ({ category: "machine-offline", deviceID: "dev_2", offlineAt: 1_790_000_000_000 }) } })
    await emit("push", { data: { json: () => ({ category: "machine-offline", deviceID: "dev_1", offlineAt: 1_790_000_060_000 }) } })
    expect(shown.splice(8, 2).map((entry) => entry.options.tag)).toEqual(["ycoding-dev_2-offline-1790000000000", "ycoding-dev_1-offline-1790000060000"])
    await emit("push", { data: { json: () => ({ category: "test" }) } })
    expect(shown[8]).toEqual({ title: "YCoding — test alert", options: { body: "Push alerts reach this device.", icon: "/icons/icon-256.png", badge: "/icons/icon-256.png" } })
    await emit("push", { data: { json: () => ({ category: "agent-completed", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_0" }) } })
    await emit("push", { data: { json: () => ({ category: "machine-offline", deviceID: "dev_1" }) } })
    expect(shown.slice(9).map((entry) => entry.title)).toEqual(["YCoding — update", "YCoding — update"])
    await emit("notificationclick", { notification: { data: shown[3]?.options.data, close: () => undefined } })
    expect(opened).toBe("/remote/session?session_id=ses_1&device_id=dev_1")
    const specific = shown.length
    for (const need of ["permission", "question", "review", "failed", "blocked", "lost", undefined])
      await emit("push", { data: { json: () => ({ category: "approval-requested", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_9", title: "Fix login", need }) } })
    await emit("push", { data: { json: () => ({ category: "agent-completed", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_10", title: "Fix login" }) } })
    await emit("push", { data: { json: () => ({ category: "approval-requested", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_11", title: "two\nlines", need: "unknown" }) } })
    expect(shown.slice(specific).map((entry) => [entry.title, entry.options.body])).toEqual([
      ["YCoding — approval needed", "“Fix login” is waiting for you to allow or deny a tool request."],
      ["YCoding — question for you", "“Fix login” is waiting for your answer."],
      ["YCoding — guardrail review", "“Fix login” is waiting for you to approve or reject a guarded action."],
      ["YCoding — session failed", "“Fix login” stopped with an error. Open it to review and retry."],
      ["YCoding — action blocked", "A guardrail blocked an action in “Fix login”. Open it to review."],
      ["YCoding — background result lost", "“Fix login” has a lost background-work result. Open it to review."],
      ["YCoding — needs your attention", "“Fix login” needs attention. Open it to review."],
      ["YCoding — work finished", "“Fix login” finished all its work."],
      ["YCoding — needs your attention", "A session needs attention. Open it to review."],
    ])
    expect(shown.slice(specific).some((entry) => "renotify" in entry.options)).toBe(false)
    await emit("push", { data: { json: () => ({ category: "approval-requested", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_9", need: "failed", repeat: true }) } })
    expect(shown.pop()).toMatchObject({ title: "YCoding — session failed", options: { tag: "ycoding-dev_1-ntc_9", renotify: true } })
    const noticeData = shown.at(-2)?.options.data
    expect(noticeData).toEqual({ sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_10" })
    await emit("notificationclick", { notification: { data: noticeData, close: () => undefined } })
    expect(opened).toBe("/remote/session?session_id=ses_1&device_id=dev_1&notice_id=ntc_10")
    windowClients.push(windowClient)
    await emit("notificationclick", { notification: { data: noticeData, close: () => undefined } })
    expect(posted.at(-1)).toEqual({ type: "ycoding:open-session", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_10" })
    posted.length = 0
    const overflowStart = shown.length
    await emit("push", { data: { json: () => ({ category: "approval-requested", deviceID: "dev_1", overflow: 5 }) } })
    await emit("push", { data: { json: () => ({ category: "agent-completed", deviceID: "dev_1", overflow: 1 }) } })
    await emit("push", { data: { json: () => ({ category: "approval-requested", deviceID: "dev_1", overflow: 0 }) } })
    expect(shown.slice(overflowStart).map((entry) => [entry.title, entry.options.body, entry.options.tag, entry.options.renotify])).toEqual([
      ["YCoding — more sessions need attention", "5 more sessions need attention. Open YCoding to see them.", "ycoding-dev_1-overflow-approval-requested", true],
      ["YCoding — more work finished", "1 more session finished its work. Open YCoding to see them.", "ycoding-dev_1-overflow-agent-completed", true],
      ["YCoding — update", "Open YCoding to check your work.", "ycoding-update", undefined],
    ])
    shown.splice(overflowStart)
    await emit("notificationclick", { notification: { data: shown[3]?.options.data, close: () => undefined } })
    expect(posted).toEqual([{ type: "ycoding:open-session", sessionID: "ses_1", deviceID: "dev_1" }])
    focusFails = true
    opened = ""
    await emit("notificationclick", { notification: { data: shown[3]?.options.data, close: () => undefined } })
    expect(opened).toBe("/remote/session?session_id=ses_1&device_id=dev_1")
    focusFails = false
    opened = ""
    posted.length = 0
    windowClients.splice(0, windowClients.length, { ...windowClient, url: "https://relay.test/docs" })
    await emit("notificationclick", { notification: { data: shown[3]?.options.data, close: () => undefined } })
    expect(posted).toEqual([])
    expect(opened).toBe("/remote/session?session_id=ses_1&device_id=dev_1")
    const quota = { category: "quota-pace", deviceID: "dev_1", providerID: "prov_a", windowID: "weekly", milestone: "will-run-out", resetAt: 1_790_000_000_000 }
    const quotaStart = shown.length
    await emit("push", { data: { json: () => quota } })
    expect(shown.length).toBe(quotaStart + 1)
    expect(shown[quotaStart]).toMatchObject({ title: "YCoding — quota will run out", options: { body: "A provider quota will run out before it resets. Open Usage to review.",
      data: { quota: true, deviceID: "dev_1" } } })
    expect(JSON.stringify(shown[quotaStart]?.options.data)).not.toContain("prov_a")
    expect(String(shown[quotaStart]?.options.body)).not.toContain("prov_a")
    for (const bad of [{ ...quota, email: "a@b.c" }, { ...quota, resetAt: undefined }, { ...quota, resetAt: 0 }, { ...quota, milestone: "soon" }, { ...quota, deviceID: "bad id" },
      { ...quota, providerID: "" }, { category: "quota-pace", deviceID: "dev_1" }])
      await emit("push", { data: { json: () => bad } })
    expect(shown.slice(quotaStart + 1).map((entry) => [entry.title, entry.options.tag])).toEqual(Array(7).fill(["YCoding — update", "ycoding-update"]))
    shown.splice(quotaStart + 1)
    const quotaData = shown[quotaStart]?.options.data
    posted.length = 0
    opened = ""
    windowClients.splice(0, windowClients.length, { ...windowClient, url: "https://relay.test/docs" })
    await emit("notificationclick", { notification: { data: quotaData, close: () => undefined } })
    expect(opened).toBe("/remote/usage?device_id=dev_1")
    expect(posted).toEqual([])
    opened = ""
    windowClients.splice(0, windowClients.length, windowClient)
    await emit("notificationclick", { notification: { data: quotaData, close: () => undefined } })
    expect(posted).toEqual([{ type: "ycoding:open-usage", deviceID: "dev_1" }])
    expect(opened).toBe("")
    focusFails = true
    await emit("notificationclick", { notification: { data: quotaData, close: () => undefined } })
    expect(opened).toBe("/remote/usage?device_id=dev_1")
    focusFails = false
    opened = ""
    shown.splice(quotaStart)
    const bunPosts: unknown[] = [], rustPosts: unknown[] = []
    const bunClient = { ...windowClient, url: "https://relay.test/docs", postMessage: (message: unknown) => bunPosts.push(message) }
    const rustClient = { ...windowClient, url: "https://relay.test/remote/rust/settings", postMessage: (message: unknown) => rustPosts.push(message) }
    const rustNotice = { ...payload, noticeID: "ntc_12", relayProtocol: 5 }
    const clickLatest = () => emit("notificationclick", { notification: { data: shown.at(-1)?.options.data, close: () => undefined } })
    windowClients.splice(0, windowClients.length, bunClient)
    await emit("push", { data: { json: () => rustNotice } })
    await clickLatest()
    expect(bunPosts).toEqual([])
    expect(opened).toBe("/remote/session?session_id=ses_1&device_id=dev_1&notice_id=ntc_12")
    opened = ""
    windowClients.push(rustClient)
    await clickLatest()
    expect(rustPosts).toEqual([{ type: "ycoding:open-session", sessionID: "ses_1", deviceID: "dev_1", noticeID: "ntc_12" }])
    expect(opened).toBe("")
    const rustTag = shown.at(-1)?.options.tag
    windowClients.reverse()
    await emit("push", { data: { json: () => ({ ...rustNotice, relayProtocol: 4 }) } })
    expect(shown.at(-1)?.options.tag).not.toBe(rustTag)
    await clickLatest()
    expect(bunPosts).toEqual([])
    expect(rustPosts).toHaveLength(2)
    windowClients.splice(0, windowClients.length, bunClient, { ...rustClient, url: "https://elsewhere.test/remote/rust" })
    for (const [value, title, destination] of [
      [{ ...quota, relayProtocol: 5 }, "YCoding — quota will run out", "/remote/usage?device_id=dev_1"],
      [{ category: "machine-offline", deviceID: "dev_1", offlineAt: 1_790_000_000_000, relayProtocol: 5 }, "YCoding — machine offline", "/remote"],
      [{ category: "approval-requested", deviceID: "dev_1", overflow: 5, relayProtocol: 5 }, "YCoding — more sessions need attention", "/remote"],
    ] as const) {
      opened = ""
      await emit("push", { data: { json: () => value } })
      expect(shown.at(-1)?.title).toBe(title)
      await clickLatest()
      expect(opened).toBe(destination)
    }
    expect(bunPosts).toHaveLength(0)
    expect(rustPosts).toHaveLength(2)
    opened = ""
    windowClients.push(rustClient)
    await emit("push", { data: { json: () => ({ ...quota, relayProtocol: 5 }) } })
    await clickLatest()
    expect(rustPosts.at(-1)).toEqual({ type: "ycoding:open-usage", deviceID: "dev_1" })
    expect(opened).toBe("")
    const paused = { title: "YCoding — alerts paused", options: { body: "Push alerts to this device stopped. Open YCoding to turn them back on.",
      tag: "ycoding-push-renewal", icon: "/icons/icon-256.png", badge: "/icons/icon-256.png" } }
    const beforeChange = shown.length
    await emit("pushsubscriptionchange", {})
    expect(calls).toEqual([])
    expect(shown.slice(beforeChange)).toEqual([paused])
    await emit("pushsubscriptionchange", { oldSubscription: { endpoint: "https://fcm.googleapis.com/send/original" } })
    expect(calls.map((call) => [call.method, new URL(call.url).pathname])).toEqual([["GET", "/api/push/key"], ["POST", "/api/push/subscriptions"]])
    expect(await calls[1]?.json()).toEqual({ endpoint: "https://fcm.googleapis.com/send/replacement",
      keys: { p256dh: expect.any(String), auth: expect.any(String) }, replaces: "https://fcm.googleapis.com/send/original" })
    await emit("pushsubscriptionchange", { oldSubscription: { endpoint: "https://fcm.googleapis.com/send/replacement" },
      newSubscription: { endpoint: "https://fcm.googleapis.com/send/replacement2",
        getKey: (name: string) => new Uint8Array(name === "p256dh" ? 65 : 16).buffer } })
    expect(calls.slice(2).map((call) => [call.method, new URL(call.url).pathname])).toEqual([["POST", "/api/push/subscriptions"]])
    expect(await calls[2]?.json()).toEqual({ endpoint: "https://fcm.googleapis.com/send/replacement2",
      keys: { p256dh: expect.any(String), auth: expect.any(String) }, replaces: "https://fcm.googleapis.com/send/replacement" })
    expect(shown.slice(beforeChange)).toEqual([paused])
    renewalStatus = 401
    await emit("pushsubscriptionchange", { oldSubscription: { endpoint: "https://fcm.googleapis.com/send/replacement2" },
      newSubscription: { endpoint: "https://fcm.googleapis.com/send/replacement3",
        getKey: (name: string) => new Uint8Array(name === "p256dh" ? 65 : 16).buffer } })
    expect(shown.slice(beforeChange)).toEqual([paused, paused])
    choice = "full"
    const ownerChecks = checks.length
    for (const deviceID of [undefined, "", "bad/id"]) {
      await emit("push", { data: { json: () => ({ ...rustNotice, deviceID, title: "Earlier account" }) } })
      expect(shown.at(-1)).toMatchObject({ title: "YCoding — update", options: { body: "Open YCoding to check your work." } })
    }
    expect(checks).toHaveLength(ownerChecks)
    const denied = [200, 202, 301, 401, 403, 404, 500, 0]
    for (const status of denied) {
      ownershipStatus = status
      await emit("push", { data: { json: () => ({ ...rustNotice, title: "Earlier account" }) } })
      expect(shown.at(-1)).toMatchObject({ title: "YCoding", options: { body: "Open YCoding to view this update.", tag: rustTag } })
    }
    ownershipStatus = 204
    await emit("push", { data: { json: () => ({ ...rustNotice, deviceID: "dev_2", title: "Our plan" }) } })
    expect(String(shown.at(-1)?.options.body)).toContain("Our plan")
    expect(checks.slice(ownerChecks).map(check => check.url)).toEqual([
      ...denied.map(() => "https://relay.test/api/devices/dev_1/ownership"), "https://relay.test/api/devices/dev_2/ownership",
    ])
    for (const check of checks) {
      expect(check.url).toMatch(/^https:\/\/relay\.test\/api\/devices\/dev_[12]\/ownership$/)
      expect(check.init).toEqual({ method: "GET", cache: "no-store", credentials: "same-origin", redirect: "error", signal: expect.any(AbortSignal) })
    }
    hideOnConfirmation = true
    await emit("push", { data: { json: () => ({ ...rustNotice, title: "Hidden while confirming" }) } })
    expect(shown.at(-1)).toMatchObject({ title: "YCoding", options: { body: "Open YCoding to view this update." } })
    hideOnConfirmation = false
    const confirmedChecks = checks.length
    expect(confirmedChecks).toBe(ownerChecks + denied.length + 2)
    choice = "hidden"
    await emit("activate", {})
    expect(removed).toEqual(["ycoding-web-shell-v1"])
    windowClients.length = 0
    const hiddenAt = shown.length
    for (const value of [
      { ...rustNotice, title: "Private plan", need: "question", repeat: true },
      { ...rustNotice, title: "Private plan", category: "agent-completed" },
      { ...payload, title: "Private plan", need: "failed" },
      { category: "machine-offline", deviceID: "dev_1", offlineAt: 12 },
      { category: "approval-requested", deviceID: "dev_1", overflow: 7 },
      quota,
    ]) await emit("push", { data: { json: () => value } })
    await emit("pushsubscriptionchange", {})
    expect(shown.slice(hiddenAt)).toHaveLength(7)
    for (const entry of shown.slice(hiddenAt)) {
      expect(entry).toMatchObject({ title: "YCoding", options: { body: "Open YCoding to view this update." } })
      expect(JSON.stringify(entry)).not.toContain("Private plan")
    }
    expect(shown[hiddenAt]?.options).toMatchObject({ renotify: true, tag: rustTag })
    await emit("notificationclick", { notification: { data: shown[hiddenAt]?.options.data, close: () => undefined } })
    expect(opened).toBe("/remote/session?session_id=ses_1&device_id=dev_1&notice_id=ntc_12")
    for (const failed of [false, true]) {
      choice = "invalid"
      storageFailed = failed
      await emit("push", { data: { json: () => ({ ...rustNotice, title: "Private plan" }) } })
      expect(shown.at(-1)).toMatchObject({ title: "YCoding", options: { body: "Open YCoding to view this update." } })
    }
    expect(checks).toHaveLength(confirmedChecks)
    expect(lookups.length).toBeGreaterThan(7)
    for (const lookup of lookups) expect(lookup).toEqual(["/.ycoding/notification-content", { cacheName: "ycoding-notification-preferences" }])
    expect(openedCaches.filter(key => key !== "ycoding-web-shell-v5")).toEqual([])
  } finally {
    for (const [key, value] of Object.entries(previous)) Reflect.set(globalThis, key, value)
  }
})
