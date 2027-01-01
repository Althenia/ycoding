import { afterEach, describe, expect, test } from "bun:test"

const originalDocument = globalThis.document
const originalChrome = globalThis.chrome
const originalSetInterval = globalThis.setInterval

afterEach(() => {
  if (originalDocument === undefined) Reflect.deleteProperty(globalThis, "document")
  else globalThis.document = originalDocument
  if (originalChrome === undefined) Reflect.deleteProperty(globalThis, "chrome")
  else globalThis.chrome = originalChrome
  globalThis.setInterval = originalSetInterval
})

function element(tag = "div") {
  const node = {
    tagName: tag.toUpperCase(),
    hidden: false,
    disabled: false,
    value: "",
    textContent: "",
    className: "",
    type: "",
    dataset: {},
    children: [],
    attributes: new Map(),
    listeners: new Map(),
    addEventListener(type, listener) {
      this.listeners.set(type, listener)
    },
    setAttribute(name, value) {
      this.attributes.set(name, String(value))
    },
    removeAttribute(name) {
      this.attributes.delete(name)
    },
    getAttribute(name) {
      return this.attributes.get(name) ?? null
    },
    append(...items) {
      this.children.push(...items)
    },
    replaceChildren(...items) {
      this.children = [...items]
    },
  }
  return node
}

function findButtons(root) {
  const out = []
  for (const child of root.children ?? []) {
    if (child.tagName === "BUTTON") out.push(child)
    out.push(...findButtons(child))
  }
  return out
}

function collectText(root) {
  const parts = []
  if (root.textContent) parts.push(root.textContent)
  for (const child of root.children ?? []) parts.push(collectText(child))
  return parts.join(" ").trim()
}

async function mountPopup(initial, next, options) {
  const nodes = new Map()
  const calls = []
  const intervals = []
  const statuses = Array.isArray(initial) ? [...initial] : [initial]
  const selectors = [
    "#deck-body",
    "#header-status",
    "#connection",
    "#status",
    "#scope",
    "#scope-note",
    "#connect",
    "#forget",
    "#allow-downloads",
    "#open-panel",
    "#feedback",
    "#active",
  ]
  for (const selector of selectors) nodes.set(selector, element())
  nodes.get("#header-status").hidden = true
  nodes.get("#connect").hidden = true
  nodes.get("#forget").hidden = true
  nodes.get("#allow-downloads").hidden = true
  nodes.get("#open-panel").hidden = true
  nodes.get("#feedback").hidden = true
  nodes.get("#active").hidden = true

  globalThis.document = {
    querySelector: (selector) => nodes.get(selector) ?? null,
    createElement: (tag) => element(tag),
  }
  globalThis.setInterval = (callback) => {
    intervals.push(callback)
    return intervals.length
  }
  const permissionRequests = []
  globalThis.chrome = {
    windows: {
      getCurrent: async () => ({ id: 7 }),
    },
    permissions: {
      request: async (query) => {
        permissionRequests.push(query)
        return typeof options?.permissionResult === "function" ? options.permissionResult(query) : (options?.permissionResult ?? true)
      },
    },
    runtime: {
      sendMessage: async (message) => {
        calls.push(message)
        if (message.type === "status") {
          const item = statuses.length > 1 ? statuses.shift() : statuses[0]
          if (item instanceof Error) throw item
          return item
        }
        if (typeof next === "function") return next(message)
        if (next instanceof Error) throw next
        return next ?? { ok: true, status: "connected" }
      },
    },
  }

  await import(`../popup.js?popup-test=${crypto.randomUUID()}`)
  await Bun.sleep(10)

  return {
    nodes,
    calls,
    permissionRequests,
    click: async (target, trusted = true) => {
      const el = typeof target === "string" ? nodes.get(target) : target
      const handler = el.listeners.get("click")
      if (handler) await handler({ isTrusted: trusted })
      await Bun.sleep(10)
    },
    tick: async () => {
      expect(intervals).toHaveLength(1)
      await intervals[0]()
      await Bun.sleep(10)
    },
  }
}

describe("interaction-chrome popup states and contracts", () => {
  test("shows the connection status even when a reply takes longer than the polling interval", async () => {
    const slow = Promise.withResolvers()
    const { nodes, calls, tick } = await mountPopup(slow.promise)
    await tick()
    await tick()
    expect(calls.filter((call) => call.type === "status")).toHaveLength(1)
    slow.resolve({ status: "connected", authorized: true, active: [] })
    await tick()
    expect(nodes.get("#header-status").textContent).toBe("Connected")
    expect(nodes.get("#deck-body").hidden).toBe(true)
  })

  test("real connected idle shows Connected pill in header, hides #deck-body, and removes dividers above profile controls", async () => {
    const { nodes } = await mountPopup({
      ok: true,
      status: "connected",
      authorized: true,
      active: [],
    })
    expect(nodes.get("#header-status").hidden).toBe(false)
    expect(nodes.get("#header-status").textContent).toBe("Connected")
    expect(nodes.get("#header-status").dataset.state).toBe("connected")
    expect(nodes.get("#status").textContent).toBe("")
    expect(nodes.get("#status").hidden).toBe(true)
    expect(nodes.get("#connection").hidden).toBe(true)
    expect(nodes.get("#deck-body").hidden).toBe(true)
    expect(nodes.get("#connect").hidden).toBe(true)
    expect(nodes.get("#scope").hidden).toBe(true)
    expect(nodes.get("#active").hidden).toBe(true)
    expect(nodes.get("#feedback").hidden).toBe(true)
    expect(nodes.get("#forget").hidden).toBe(false)
    expect(nodes.get("#open-panel").hidden).toBe(true)

    const html = await Bun.file(new URL("../popup.html", import.meta.url)).text()
    const head = html.match(/<header[^>]*>([\s\S]*?)<\/header>/)?.[1] ?? ""
    expect(head).toContain('id="header-status"')
    expect(head.indexOf('id="header-status"')).toBeGreaterThan(head.indexOf("<h1>"))

    const css = await Bun.file(new URL("../popup.css", import.meta.url)).text()
    expect(css).toMatch(/\.deck-body\[hidden\][\s\S]*\.deck-head\s*\{[^}]*border-bottom:\s*0/)
    expect(css).toMatch(/\.deck-body\[hidden\][\s\S]*\.deck-foot\s*\{[^}]*border-top:\s*0/)
  })

  test("connected action feedback keeps #deck-body visible beside the Connected pill", async () => {
    const { nodes, click } = await mountPopup({ ok: true, status: "connected", authorized: true, active: [] }, { ok: false, code: "busy" })
    expect(nodes.get("#header-status").textContent).toBe("Connected")
    expect(nodes.get("#deck-body").hidden).toBe(true)
    await click("#forget", true)
    expect(nodes.get("#header-status").hidden).toBe(false)
    expect(nodes.get("#header-status").textContent).toBe("Connected")
    expect(nodes.get("#feedback").hidden).toBe(false)
    expect(nodes.get("#feedback").textContent).toBe("Wait for the current step to finish, then try again.")
    expect(nodes.get("#deck-body").hidden).toBe(false)
  })

  test("disconnected idle shows primary Not connected status and one Connect that grants everything with no later step", async () => {
    const { nodes, calls, click } = await mountPopup(
      [
        {
          ok: true,
          status: "idle",
          authorized: false,
          active: [],
        },
        {
          ok: true,
          status: "enrolling",
          authorized: false,
          active: [],
        },
      ],
      { ok: true, status: "enrolling" },
    )
    expect(nodes.get("#header-status").hidden).toBe(true)
    expect(nodes.get("#status").textContent).toBe("Not connected")
    expect(nodes.get("#status").dataset.state).toBe("disconnected")
    expect(nodes.get("#connect").hidden).toBe(false)
    expect(nodes.get("#scope-note").textContent).toBe("Connect once. YCoding Sessions can then open, group, read, control and script " +
      "tabs in this Chrome profile without asking again. Irreversible actions follow each Session’s own permission mode. " +
      "The connection survives Chrome and computer restarts until you choose Forget this profile.")
    expect(nodes.get("#forget").hidden).toBe(true)

    await click("#connect", false)
    expect(calls.filter((call) => call.type === "connect")).toHaveLength(0)

    await click("#connect", true)
    expect(calls.filter((call) => call.type === "connect")).toEqual([{ type: "connect", windowId: 7 }])
    expect(nodes.get("#header-status").hidden).toBe(true)
    expect(nodes.get("#status").textContent).toBe("Connecting…")
    expect(nodes.get("#status").dataset.state).toBe("waiting")
    expect(nodes.get("#connect").hidden).toBe(true)
  })

  test.each(["connected", "offline", "reconnecting"])("a paired profile in state %s shows no access choice, approval or reconnect step", async (state) => {
    const { nodes } = await mountPopup({ ok: true, status: state, authorized: true, active: [] })
    expect(nodes.get("#scope").hidden).toBe(true)
    expect(nodes.get("#connect").hidden).toBe(true)
    expect(nodes.get("#forget").hidden).toBe(false)
  })

  test.each([
    { state: "connecting", expected: "Connecting…" },
    { state: "reconnecting", expected: "Reconnecting…" },
    { state: "forgetting", expected: "Forgetting this profile…" },
  ])("loading state $state sets waiting state and hides Connect and empty sections", async ({ state, expected }) => {
    const { nodes } = await mountPopup({
      ok: true,
      status: state,
      authorized: true,
      active: [],
    })
    expect(nodes.get("#header-status").hidden).toBe(true)
    expect(nodes.get("#status").textContent).toBe(expected)
    expect(nodes.get("#status").dataset.state).toBe("waiting")
    expect(nodes.get("#connect").hidden).toBe(true)
    expect(nodes.get("#active").hidden).toBe(true)
    expect(nodes.get("#feedback").hidden).toBe(true)
  })

  test.each([
    { state: "hostMissing", expected: "Chrome can’t find the YCoding native host. Rerun the YCoding installer, then reload the extension." },
    { state: "hostError", expected: "The YCoding native host didn’t respond correctly. Reinstall YCoding and reload the extension." },
    { state: "unavailable", expected: "No local service found. Start YCoding on this Mac, then connect again." },
    { state: "unreachable", expected: "Can’t reach the local service. Check that YCoding is running and try again." },
    { state: "handshakeError", expected: "Pairing was interrupted. Reload the extension and try again." },
    { state: "denied", expected: "Could not pair. Update YCoding and try again." },
    { state: "rejected", expected: "Profile disconnected. Connect again to pair." },
    { state: "busy", expected: "Another Chrome profile is connected" },
    { state: "offline", expected: "YCoding is not reachable. Retrying…" },
  ])("error state $state sets error state, preserves full text, and offers Connect only to an unpaired profile", async ({ state, expected }) => {
    const { nodes } = await mountPopup({
      ok: true,
      status: state,
      authorized: state === "offline",
      active: [],
    })
    expect(nodes.get("#header-status").hidden).toBe(true)
    expect(nodes.get("#status").textContent).toBe(expected)
    expect(nodes.get("#status").dataset.state).toBe("error")
    expect(nodes.get("#connect").hidden).toBe(state === "offline")
  })

  test("connected active, paused, and action error preserve all controls and payloads", async () => {
    const lease = { sessionID: "sess-1", sessionLabel: "Fix popup", leaseID: "lease-1", epoch: 2, label: "Selected Chrome tab" }
    const { nodes, tick, click } = await mountPopup(
      [
        { ok: true, status: "connected", authorized: true, active: [lease] },
        { ok: true, status: "connected", authorized: true, active: [{ ...lease, paused: "user_takeover" }] },
      ],
      (msg) => (msg.type === "stop" ? { ok: false, code: "cleanup" } : { ok: true, status: "connected" }),
    )

    expect(nodes.get("#header-status").hidden).toBe(true)
    expect(nodes.get("#status").hidden).toBe(false)
    expect(nodes.get("#status").textContent).toBe("Control active")
    expect(nodes.get("#status").dataset.state).toBe("active")
    expect(nodes.get("#active").hidden).toBe(false)
    expect(nodes.get("#open-panel").hidden).toBe(false)
    const activeButtons = findButtons(nodes.get("#active"))
    expect(activeButtons.map((b) => [b.dataset.kind, b.textContent])).toEqual([
      ["takeover", "Take over"],
      ["stop", "Stop control"],
    ])

    await tick()
    expect(nodes.get("#header-status").hidden).toBe(true)
    expect(nodes.get("#status").hidden).toBe(false)
    expect(nodes.get("#status").textContent).toBe("Paused")
    expect(nodes.get("#status").dataset.state).toBe("paused")
    expect(collectText(nodes.get("#active"))).toContain("Switch to another tab before resuming.")
    const pausedButtons = findButtons(nodes.get("#active"))
    expect(pausedButtons.map((b) => [b.dataset.kind, b.textContent])).toEqual([
      ["resume", "Resume"],
      ["stop", "Stop control"],
    ])

    await click(pausedButtons[1], true)
    expect(nodes.get("#feedback").hidden).toBe(false)
    expect(nodes.get("#feedback").textContent).toBe("Control stopped. Chrome cleanup was not confirmed.")
  })

  test("Work with me and Show me controls name their mode, and attended takeover says the person has control", async () => {
    const lease = { sessionID: "sess-1", sessionLabel: "Live", leaseID: "lease-1", epoch: 2, label: "Selected Chrome tab" }
    const { nodes, tick } = await mountPopup([
      { ok: true, status: "connected", authorized: true, active: [{ ...lease, control: "attended" }, { ...lease, leaseID: "lease-2", control: "show_me" }] },
      { ok: true, status: "connected", authorized: true, active: [{ ...lease, control: "attended", paused: "user_takeover" }] },
      { ok: true, status: "connected", authorized: true, active: [{ ...lease, paused: "user_takeover" }] },
    ])
    const rows = collectText(nodes.get("#active"))
    expect(rows).toContain("Live · Selected Chrome tab · Work with me")
    expect(rows).toContain("Live · Selected Chrome tab · Show me (read-only)")
    await tick()
    expect(collectText(nodes.get("#active"))).toContain("Paused. You have control. Choose Resume when YCoding may continue.")
    await tick()
    expect(collectText(nodes.get("#active"))).toContain("Paused. Switch to another tab before resuming.")
  })

  test("markup, CSS, and manifest keep full unwrapped status, one-click pairing, logical order, and embedded fonts", async () => {
    const html = await Bun.file(new URL("../popup.html", import.meta.url)).text()
    const css = await Bun.file(new URL("../popup.css", import.meta.url)).text()
    const manifest = await Bun.file(new URL("../manifest.json", import.meta.url)).json()

    expect(html).toContain('id="header-status"')
    expect(html).toContain('id="deck-body"')
    expect(html).toContain('id="connection"')
    expect(html).toContain('id="status"')
    expect(html).toContain('role="status"')
    expect(html).toContain('id="feedback"')
    expect(html).toContain('role="alert"')
    expect(html.indexOf('id="status"')).toBeGreaterThan(html.indexOf('id="deck-body"'))
    expect(html).not.toMatch(/<input|match-code|Advanced|127\.0\.0\.1/)
    expect(html).toContain('aria-label="Connect this profile"')
    expect(html).not.toMatch(/include-tab|revoke|id="requests"|tab-note|Ask each time|Allow background tabs|Approve/)

    const styleRules = css.split("/* generated:fonts begin")[0]
    expect(styleRules).not.toMatch(/\.status-(?:pill|value)\s*\{[^}]*text-overflow:\s*ellipsis/)
    expect(styleRules).not.toMatch(/\.status-(?:pill|value)\s*\{[^}]*max-width:\s*150px/)
    expect(styleRules).toContain(":focus-visible")
    expect(styleRules).toContain("prefers-color-scheme: dark")
    expect(styleRules).toContain("prefers-reduced-motion: reduce")
    expect(styleRules).toContain("forced-colors: active")
    expect(styleRules).toContain("pointer: coarse")

    const code = css.replace(/\/\*[\s\S]*?\*\//g, "")
    expect(code.match(/@font-face/g)).toHaveLength(2)
    expect(code.match(/url\(([^)]+)\)/g).every((ref) => ref.startsWith('url("data:font/woff2;base64,'))).toBe(true)
    expect(code).not.toMatch(/https?:\/\//)

    expect(manifest.permissions).toEqual(["alarms", "debugger", "nativeMessaging", "storage", "tabs", "tabGroups"])
    expect(manifest.optional_permissions).toEqual(["downloads"])
    expect(manifest.permissions).not.toContain("downloads")
    expect(manifest.permissions).not.toContain("history")
    expect(manifest.optional_permissions).not.toContain("history")
    expect(manifest.host_permissions).toEqual(["http://127.0.0.1/*"])
    expect(manifest.content_security_policy.extension_pages).toBe(
      "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src data:; connect-src ws://127.0.0.1:*; object-src 'none'",
    )
    expect(html).toContain('id="allow-downloads"')
  })

  test("optional downloads permission is never requested during Connect and requires an explicit trusted click", async () => {
    const unpaired = await mountPopup(
      [
        { ok: true, status: "idle", authorized: false, downloadsGranted: false, active: [] },
        { ok: true, status: "enrolling", authorized: false, downloadsGranted: false, active: [] },
      ],
      { ok: true, status: "enrolling" },
    )
    expect(unpaired.nodes.get("#allow-downloads").hidden).toBe(true)
    await unpaired.click("#connect", true)
    expect(unpaired.permissionRequests).toEqual([])

    const granted = await mountPopup(
      [
        { ok: true, status: "connected", authorized: true, downloadsGranted: false, active: [] },
        { ok: true, status: "connected", authorized: true, downloadsGranted: true, active: [] },
      ],
      undefined,
      { permissionResult: true },
    )
    expect(granted.nodes.get("#allow-downloads").hidden).toBe(false)
    expect(granted.nodes.get("#allow-downloads").textContent).toBe("")
    await granted.click("#allow-downloads", false)
    expect(granted.permissionRequests).toEqual([])
    await granted.click("#allow-downloads", true)
    expect(granted.permissionRequests).toEqual([{ permissions: ["downloads"] }])
    expect(granted.nodes.get("#allow-downloads").hidden).toBe(true)
    expect(granted.nodes.get("#feedback").textContent).toBe("")

    const denied = await mountPopup(
      { ok: true, status: "connected", authorized: true, downloadsGranted: false, active: [] },
      undefined,
      { permissionResult: false },
    )
    await denied.click("#allow-downloads", true)
    expect(denied.permissionRequests).toEqual([{ permissions: ["downloads"] }])
    expect(denied.nodes.get("#feedback").hidden).toBe(false)
    expect(denied.nodes.get("#feedback").textContent).toBe("Flow downloads permission was not granted.")
    expect(denied.nodes.get("#allow-downloads").hidden).toBe(false)
  })
})
