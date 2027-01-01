import { expect, test } from "bun:test"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runInNewContext } from "node:vm"
import { copyChromeExtension } from "../../../script/chrome-extension.ts"
import { createChromeController, storedLink } from "../controller.js"
import { flowPage, flowURL, validFlowRequest, validFlowResult } from "../flow.js"
import { createChromeKernel, scriptMethods } from "../kernel.js"
import { pageOperation, previewFrame } from "../page.js"

const page = { id: 1, windowId: 2, groupId: -1, index: 0, url: "https://example.test/form", title: "Form", active: true }
const ref = "ac0e287a-4b67-4c4f-88a2-8504a3f1c2de"
const selection = { tabId: 1, windowId: 2 }

function jpegFixture(width, height, size = 32) {
  const data = new Uint8Array(size)
  data.set([0xff, 0xd8, 0xff, 0xc0, 0, 17, 8, height >> 8, height & 255, width >> 8, width & 255, 3])
  data.set([0xff, 0xd9], size - 2)
  return Buffer.from(data).toString("base64")
}

async function rejectsWith(promise, code) {
  const [result] = await Promise.allSettled([promise])
  expect(result).toMatchObject({ status: "rejected", reason: { code } })
}

function observationPage(rows) {
  const location = new URL(page.url)
  const clicked = []
  const document = { querySelector: () => null, querySelectorAll: (selector) =>
    selector.startsWith("button,") || selector.startsWith("iframe,frame,form,") ? buttons : [] }
  class HTMLButtonElement {
    isConnected = true
    tagName = "BUTTON"
    ownerDocument = document
    get type() { return this.row.type ?? "button" }
    get form() { return this.row.form }
    constructor(row) { this.row = row }
    getAttribute(name) { return name === "aria-label" ? this.row.label : name === "role" ? this.row.role : this.row.attributes?.[name] ?? null }
    closest() { return null }
    matches(selector) { return selector.startsWith("button,") || this.row.editable && selector === "textarea,input,[contenteditable]" }
    checkVisibility() { return true }
    getBoundingClientRect() { return { width: 1, height: 1 } }
    click() { clicked.push(this.row) }
  }
  const buttons = rows.map((row) => new HTMLButtonElement(row))
  let nextID = 0
  const context = {
    location, document, window: { frames: [] }, HTMLElement: HTMLButtonElement, HTMLButtonElement, TextEncoder,
    HTMLInputElement: class { type = "text" },
    crypto: { getRandomValues(bytes) { bytes[14] = ++nextID >> 8; bytes[15] = nextID & 255; return bytes } },
  }
  let operate
  return { clicked, operate(input, declaration = pageOperation.toString()) {
    operate ??= runInNewContext(`(${declaration})`, context)
    return operate({ origin: location.origin, pathname: location.pathname, ...input, isolated: true })
  } }
}

test("shared Chrome observations fit UTF-8 wire frames and only published rows can be clicked", () => {
  const rows = Array.from({ length: 200 }, (_, index) => ({ role: "button", label: `Open item ${index}` }))
  const normal = observationPage(rows).operate({ operation: "observe" }).elements
  expect(normal.map(({ role, label }) => ({ role, label }))).toEqual(rows)

  const wide = observationPage(rows.map(() => ({ role: "界".repeat(256), label: "例".repeat(256) })))
  const elements = wide.operate({ operation: "observe" }).elements
  const frame = { type: "result", id: ref, result: { elements, pathname: `/${"a".repeat(2047)}`, revision: Number.MAX_SAFE_INTEGER } }
  expect(Buffer.byteLength(JSON.stringify(frame))).toBeLessThanOrEqual(262_144)
  expect(elements.length).toBeGreaterThan(0)
  expect(elements.length).toBeLessThan(rows.length)
  expect(elements.map((entry) => entry.id)).toEqual(normal.slice(0, elements.length).map((entry) => entry.id))
  expect(wide.operate({ operation: "click", elementID: normal[elements.length].id })).toEqual({ refusal: "stale" })
  expect(wide.clicked).toEqual([])
  expect(wide.operate({ operation: "click", elementID: elements[0].id })).toEqual({ applied: true })
  expect(wide.clicked).toHaveLength(1)
})

test.each([
  ["sensitive", { autocomplete: "one-time-code" }],
  ["captcha", { id: "human-check" }],
])("Chrome checks for %s changes after observation before writing to the page", (reason, attributes) => {
  const row = { role: "textbox", label: "Lookup", editable: true, attributes: {} }
  const browser = observationPage([row])
  const [element] = browser.operate({ operation: "observe" }).elements
  expect(element.editable).toBe(true)
  row.attributes = attributes
  expect(browser.operate({ operation: "fill", elementID: element.id, text: "fixture" })).toEqual({ refusal: reason })
  expect(browser.clicked).toEqual([])
})

function fixture(overrides = {}) {
  const tabs = new Map([[1, { ...page }], [2, { ...page, id: 2, active: false }]])
  const effects = []
  const revoked = []
  let clock = 500
  const controller = createChromeController({
    list: async () => [...tabs.values()],
    tab: async (id) => tabs.get(id),
    backgroundWindow: async () => ({ id: 2 }),
    attach: async (tab, scope, fence) => {
      fence()
      effects.push(["attach", tab.id, scope])
      return { tabId: tab.id, windowId: tab.windowId, document: "document-a", origin: "https://example.test" }
    },
    verify: async () => true,
    observe: async (target, fence) => {
      fence()
      return { pathname: "/form", elements: [{ id: ref, role: "button", label: "Next", editable: false }] }
    },
    perform: async (target, action, fence, dispatched) => {
      fence()
      dispatched()
      effects.push(["perform", target.tabId, action])
      return {}
    },
    preview: async () => ({ status: "withheld" }),
    detach: async (target) => { effects.push(["detach", target.tabId]) },
    ...overrides,
  }, { now: () => clock, revoked: (event) => revoked.push(event) })
  return { controller, tabs, effects, revoked, setTime: (time) => { clock = time } }
}

async function pending(f, sessionID = "session-a") {
  const request = { candidateID: crypto.randomUUID(), sessionID, purpose: "attach", expiresAt: 600 }
  f.controller.offer(request)
  const [target] = await f.controller.inventory(request)
  return { request: { ...request, targetID: target.id }, target }
}

async function lease(f) {
  const challenge = await pending(f)
  return f.controller.attach({ target: challenge.target, proof: f.controller.approve({ ...challenge.request, grouping: "move" }, selection) })
}

const flowEntry = "https://labs.google/fx/tools/flow"
const flowJob = `vid_${"a".repeat(32)}`
const flowSettings = { operation: "generate", model: "omni_flash_1_2", aspectRatio: "16:9", resolution: "720p", duration: 6, audio: true, outputs: 1 }
const prepare = { jobID: flowJob, kind: "prepare", settings: flowSettings }
const project = { account: "b".repeat(64), project: "c".repeat(64) }
const item = "d".repeat(64)
const transferID = "e".repeat(32)
const ready = { state: "ready", ...project, settings: flowSettings, estimate: 18, remaining: 120, subscription: true, paid: false }
const original = { jobID: flowJob, kind: "download", ...project, item, resolution: "720p", transferID }
const downloadStatus = { jobID: flowJob, kind: "downloadStatus", ...project, item, transferID }
const stage = { jobID: flowJob, kind: "stage", ...project, prompt: "A red paper sailboat.", settings: flowSettings, estimate: 18, inputs: [] }
const frameData = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGMQ6XH5DwADgAHknm6XcAAAAABJRU5ErkJggg=="
const frameBytes = Buffer.from(frameData, "base64")
const startUpload = { jobID: flowJob, kind: "uploadStart", ...project, transferID, index: 0, role: "first", mime: "image/png",
  bytes: frameBytes.length, digest: new Bun.CryptoHasher("sha256").update(frameBytes).digest("hex") }
const chunk = { jobID: flowJob, kind: "uploadChunk", transferID, offset: 0, data: frameData }
const endUpload = { jobID: flowJob, kind: "uploadEnd", transferID }

test("Flow only recognizes the exact Labs HTTPS entry point and same-site project paths", async () => {
  for (const url of [flowEntry, `${flowEntry}/project/${ref}`])
    expect(Boolean(flowURL(url)), url).toBe(true)
  for (const url of ["https://flow.google.com/", `${flowEntry}/`, `https://labs.google/fx/en-US/tools/flow/project/${ref}`,
    "https://labs.google/fx/fr/tools/flow", "http://flow.google.com/", "https://flow.google.com.example.test/",
    "https://example.test/flow.google.com", "https://flow.google.com:444/", "https://user@flow.google.com/",
    "https://labs.google/fx/tools/flowing", "https://labs.google/fx/tools/other",
    "https://labs.google.example.test/fx/tools/flow", "https://labs.google/", "https://labs.google/fx/tools/flow%2Fproject/one",
    `${flowEntry}/project/${ref}/edit/${ref}`, `${flowEntry}/project/../flow`, `${flowEntry}/project/%2e%2e/flow`, `${flowEntry}?account=test`,
    `${flowEntry}#redirect`, "javascript:void(0)", "blob:https://flow.google.com/id", "file:///flow", "", null])
    expect(Boolean(flowURL(url)), String(url)).toBe(false)
})

test("Flow accepts only typed packets and exact visible keys, never scripts, arbitrary URLs, selectors, aliases or paths", async () => {
  const packets = [prepare, { ...prepare, ...project }, { ...prepare, ...project, resume: true }, startUpload, chunk, endUpload,
    { jobID: flowJob, kind: "select", ...project, item, index: 0, role: "source" }, stage,
    { jobID: flowJob, kind: "submit", ...project, proof: "1".repeat(64) }, { jobID: flowJob, kind: "track", ...project },
    { jobID: flowJob, kind: "track", ...project, item }, { jobID: flowJob, kind: "cancel", ...project, item }, original, downloadStatus]
  for (const packet of packets) {
    expect(validFlowRequest(packet), packet.kind).toBe(true)
    for (const extra of [{ selector: "button" }, { source: "test" }, { url: flowEntry }, { path: "out.mp4" }, { jobID: "vid_1" },
      { jobID: flowJob.toUpperCase() }, { jobId: flowJob }])
      expect(validFlowRequest({ ...packet, ...extra }), `${packet.kind}: ${Object.keys(extra).join(",")}`).toBe(false)
    for (const key of ["account", "project", "item", "digest", "proof", "transferID"].filter((key) => key in packet)) {
      for (const invalid of ["", 1, null, "x".repeat(packet[key].length), "A".repeat(packet[key].length), packet[key].slice(1), `${packet[key]}0`])
        expect(validFlowRequest({ ...packet, [key]: invalid }), `${packet.kind}: ${key}=${invalid}`).toBe(false)
    }
  }
  for (const packet of [null, [], "prepare", {}, { kind: "unknown", jobID: flowJob }, { ...stage, prompt: " \n" },
    { ...prepare, resume: true }, { ...prepare, resume: true, project: project.project }, { ...prepare, resume: true, account: project.account },
    { ...stage, inputs: [{ ...project, index: 0, role: "first", digest: item }] }, { ...stage, estimate: -1 },
    { ...original, resolution: "1080p" }, { ...original, resolution: "upscale" }, { ...chunk, offset: -1 }, { ...chunk, offset: 0.1 },
    { ...chunk, data: "" }, { ...chunk, data: "%%%" }, { ...chunk, data: "Q!Q=" }, { ...chunk, data: "QR==" }, { ...chunk, data: "AAB=" },
    { ...chunk, data: "AA==AA==" }, { ...chunk, data: Buffer.alloc(147457).toString("base64") }])
    expect(validFlowRequest(packet), packet?.kind).toBe(false)
  expect(validFlowRequest({ ...chunk, data: Buffer.alloc(147456).toString("base64") })).toBe(true)
})

test("Flow checks one output and the distinct Omni and Veo duration, resolution and operation limits", async () => {
  const valid = (changes) => validFlowRequest({ ...prepare, settings: { ...flowSettings, ...changes } })
  for (const bad of [{ operation: "delete" }, { model: "veo" }, { outputs: 0 }, { outputs: 2 }, { outputs: "1" }, { audio: 1 }, { audio: null },
    { aspectRatio: "1:1" }, { resolution: "1080p" }, { duration: 2 }, { duration: 16 }, { duration: 6.1 }, { duration: "6" },
    { operation: "extend", duration: 11 }, { operation: "extend", duration: 2 }, { paid: true }, { selector: "button" }])
    expect(valid(bad), JSON.stringify(bad)).toBe(false)
  for (const operation of ["generate", "animate", "reference", "edit", "extend"]) {
    expect(valid({ operation, duration: 3, resolution: "360p", aspectRatio: "9:16" })).toBe(true)
    expect(valid({ operation, duration: operation === "extend" ? 10 : 15, audio: false })).toBe(true)
  }
  const veo = (changes) => valid({ model: "veo_3_1_lite", ...changes })
  for (const duration of [4, 6, 8]) {
    expect(veo({ duration })).toBe(true)
    expect(veo({ duration, operation: "animate" })).toBe(true)
    expect(veo({ duration, operation: "reference" })).toBe(duration === 8)
  }
  for (const changes of [{ operation: "edit" }, { operation: "extend" }, { duration: 3 }, { duration: 5 }, { duration: 10 }, { resolution: "360p" }])
    expect(veo(changes), JSON.stringify(changes)).toBe(false)
})

test("Flow measures the literal UTF-8 prompt, keeps line breaks, and can preserve an unrequested audio setting", async () => {
  const prompt = "🌿".repeat(4095) + "\nabc"
  expect(Buffer.byteLength(prompt)).toBe(16 * 1024)
  expect(validFlowRequest({ ...stage, prompt })).toBe(true)
  expect(validFlowRequest({ ...stage, prompt: `${prompt}!` })).toBe(false)
  expect(validFlowRequest({ ...stage, prompt: "one\u0000two" })).toBe(false)
  const request = structuredClone(prepare)
  delete request.settings.audio
  expect(validFlowRequest(request)).toBe(true)
  expect(validFlowResult(request, { ...ready, settings: request.settings })).toBe(false)
  for (const audio of [false, true]) expect(validFlowResult(request, { ...ready, settings: { ...flowSettings, audio } })).toBe(true)
})

test("Flow bounds declared file sizes by role and MIME, independently of the chunk limit", async () => {
  for (const [role, mime, maxMiB] of [["first", "image/png", 20], ["reference", "image/jpeg", 20], ["source", "video/mp4", 128]]) {
    const bytes = maxMiB * 1024 * 1024
    const packet = { ...startUpload, role, mime, bytes }
    expect(validFlowRequest(packet), role).toBe(true)
    for (const bad of [0, 1.5, -1, String(bytes), bytes + 1]) expect(validFlowRequest({ ...packet, bytes: bad }), `${role}:${bad}`).toBe(false)
  }
  for (const bad of [{ role: "mask" }, { index: -1 }, { index: 0.5 }, { mime: "image/gif" }, { mime: "video/mp4" },
    { role: "source" }, { mime: "image/svg+xml" }]) expect(validFlowRequest({ ...startUpload, ...bad }), JSON.stringify(bad)).toBe(false)
})

test("Flow input manifests enforce ordered roles, one source and three references without aliases", async () => {
  const input = (role, index) => ({ index, role, digest: String(index).repeat(64) })
  const first = input("first", 0)
  const last = input("last", 1)
  const source = { index: 0, role: "source", item }
  const refs = [0, 1, 2, 3].map((index) => input("reference", index))
  const valid = (operation, inputs) => validFlowRequest({ ...stage, settings: { ...flowSettings, operation }, inputs })
  expect(valid("generate", [])).toBe(true)
  expect(valid("generate", [first])).toBe(false)
  expect(valid("animate", [first])).toBe(true)
  expect(valid("animate", [first, last])).toBe(true)
  for (const inputs of [[], [last], [last, first], [first, first], [first, refs[1]], [first, last, refs[2]], [{ ...first, item }]])
    expect(valid("animate", inputs), JSON.stringify(inputs)).toBe(false)
  expect(valid("reference", refs.slice(0, 3))).toBe(true)
  expect(valid("reference", refs)).toBe(false)
  expect(valid("reference", [first])).toBe(false)
  for (const operation of ["edit", "extend"]) {
    expect(valid(operation, [source])).toBe(true)
    expect(valid(operation, [input("source", 0), ...refs.slice(1)])).toBe(true)
    expect(valid(operation, [source, ...refs.slice(1)])).toBe(true)
    for (const inputs of [[], [first], [source, source], [source, last], [source, refs[2]], [{ ...source, digest: first.digest }]])
      expect(valid(operation, inputs), JSON.stringify(inputs)).toBe(false)
  }
})

test("Flow results reject private fields, forged receipt identities, substitutions, overage and wrong byte totals", async () => {
  const request = { ...prepare, ...project }
  const track = { jobID: flowJob, kind: "track", ...project, item }
  const downloaded = { state: "downloaded", transferID, bytes: 128 * 1024 * 1024 }
  for (const [flow, value] of [[request, ready], [stage, { state: "staged", proof: item }], [track, { state: "generating", item, progress: 0 }],
    [track, { state: "complete", item }], [downloadStatus, downloaded], [chunk, { state: "uploading", offset: frameBytes.length }]]) {
    expect(validFlowResult(flow, value), flow.kind).toBe(true)
    for (const leak of ["url", "filename", "prompt", "email", "diagnostics", "data", "selector", "rawID"])
      expect(validFlowResult(flow, { ...value, [leak]: "unrelated page data" }), `${flow.kind}:${leak}`).toBe(false)
  }
  for (const change of [{ account: item }, { project: item }, { paid: true }, { subscription: false }, { estimate: 121 }, { remaining: null },
    { estimate: "18" }, { settings: { ...flowSettings, audio: false } }, { settings: { ...flowSettings, duration: 8 } }])
    expect(validFlowResult(request, { ...ready, ...change }), JSON.stringify(change)).toBe(false)
  for (const invalid of [{ state: "generating", progress: 101, item }, { state: "generating", progress: -1, item },
    { state: "complete", item: project.project }, { state: "complete", item, credits: -1 }, { state: "complete" },
    { state: "failed", code: "untrusted: https://example.test/" }, { state: "paused", reason: "untrusted" }])
    expect(validFlowResult(track, invalid), JSON.stringify(invalid)).toBe(false)
  for (const change of [{ bytes: 0 }, { bytes: downloaded.bytes + 1 }, { bytes: 0.5 }, { transferID: "1".repeat(32) }])
    expect(validFlowResult(downloadStatus, { ...downloaded, ...change })).toBe(false)
  expect(validFlowResult(chunk, { state: "uploading", offset: frameBytes.length + 1 })).toBe(false)
})

async function flowGrant(f, url = flowEntry, sessionID = "session-a") {
  const request = { candidateID: crypto.randomUUID(), sessionID, purpose: "attach", expiresAt: f.setTime ? 600 : Date.now() + 60_000, mode: "owned", url }
  f.controller.offer(request)
  const [target] = await f.controller.inventory(request)
  const { proof } = await f.controller.autoProof(request)
  return f.controller.attach({ target, proof })
}

function flowFixture(operation = async () => ready) {
  const owned = []
  const f = fixture({
    attach: async (tab, scope, fence) => {
      fence()
      const url = new URL(tab?.url ?? scope.url)
      const tabId = tab?.id ?? 2 + owned.length
      if (!tab) {
        owned.push(tabId)
        f.tabs.set(tabId, { ...page, id: tabId, url: url.href, active: false })
      }
      return { owned: !tab, tabId, windowId: scope.windowId, document: "document-a", origin: url.origin,
        pathname: url.pathname, url: url.href }
    },
    observe: async (target, fence) => {
      fence()
      return { pathname: target.pathname, elements: [{ id: ref, role: "button", label: "Google Account: Flow Tester", editable: false }] }
    },
    resume: async (_target, fence) => fence(),
    flow: async (target, flow, fence) => {
      fence()
      f.effects.push(["flow", target.tabId, structuredClone(flow)])
      return operation(target, flow, fence)
    },
  })
  return f
}

async function freshFlow(f, lease, flow = prepare) {
  const observed = await f.controller.observe({ ...lease, flowJobID: flowJob })
  expect(observed).toEqual({ revision: lease.revision + 1, pathname: lease.pathname, elements: [] })
  return { ...lease, revision: observed.revision, flow }
}

test("Flow refuses a stale observation or foreign Session on a real owned background grant", async () => {
  const f = flowFixture()
  const attached = await flowGrant(f)
  try {
    const observed = await f.controller.observe({ ...attached, flowJobID: flowJob })
    const input = { ...attached, revision: observed.revision, flow: prepare }
    await rejectsWith(f.controller.flow({ ...attached, flow: prepare }), "stale")
    expect(observed).toEqual({ revision: 2, pathname: attached.pathname, elements: [] })
    await rejectsWith(f.controller.flow({ ...input, sessionID: "session-b" }), "ownership")
    await rejectsWith(f.controller.flow({ ...input, leaseID: crypto.randomUUID() }), "ownership")
    await rejectsWith(f.controller.flow({ ...input, epoch: attached.epoch + 1 }), "ownership")
    await rejectsWith(f.controller.flow({ ...input, flowJobID: `vid_${"2".repeat(32)}` }), "ownership")
    await rejectsWith(f.controller.flow({ ...input, pathname: "/fx/tools/other" }), "stale")
    expect(f.effects).toEqual([])
    expect(await f.controller.flow(input)).toEqual(ready)
    await rejectsWith(f.controller.flow(input), "stale")
    expect(f.effects).toEqual([["flow", 2, prepare]])
  } finally {
    await f.controller.detach(attached)
  }
})

test("two Sessions can own different Flow jobs but neither a job nor a Session can occupy a second lease", async () => {
  const f = flowFixture()
  const first = await freshFlow(f, await flowGrant(f))
  const second = await flowGrant(f, flowEntry, "session-b")
  const spare = await flowGrant(f)
  const secondJob = `vid_${"2".repeat(32)}`
  try {
    await rejectsWith(f.controller.observe({ ...second, flowJobID: flowJob }), "ownership")
    await rejectsWith(f.controller.observe({ ...spare, flowJobID: secondJob }), "ownership")
    const observed = await f.controller.observe({ ...second, flowJobID: secondJob })
    expect(observed).toEqual({ revision: 2, elements: [], pathname: second.pathname })
    const other = { ...second, revision: observed.revision, flow: { ...prepare, jobID: secondJob } }
    await rejectsWith(f.controller.flow({ ...other, flow: prepare }), "ownership")
    await rejectsWith(f.controller.flow({ ...first, flow: other.flow }), "ownership")
    expect(f.effects).toEqual([])
    expect(await Promise.all([f.controller.flow(first), f.controller.flow(other)])).toEqual([ready, ready])
    expect(f.effects).toEqual([["flow", 2, prepare], ["flow", 3, other.flow]])
  } finally {
    await f.controller.reset()
  }
})

test("Flow needs an observation, an unexpired deadline and the current intent, then consumes the revision across other action kinds", async () => {
  const f = flowFixture()
  const attached = await flowGrant(f)
  try {
    await rejectsWith(f.controller.flow({ ...attached, flow: prepare }), "stale")
    const input = await freshFlow(f, attached)
    f.controller.fence({ ...input, intent: 2 })
    await rejectsWith(f.controller.flow({ ...input, intent: 1 }), "stale")
    await rejectsWith(f.controller.flow({ ...input, intent: 2, deadline: 500 }), "stopped")
    expect(f.effects).toEqual([])
    expect(await f.controller.flow({ ...input, intent: 2, deadline: 501 })).toEqual(ready)
    await rejectsWith(f.controller.run({ ...input, ...script, intent: 2, runID: crypto.randomUUID() }), "stale")
    await rejectsWith(f.controller.perform({ ...input, intent: 2, callID: crypto.randomUUID(),
      action: { platform: "chrome", type: "scroll", deltaY: 2 } }), "stale")
    expect(f.effects).toEqual([["flow", 2, prepare]])
  } finally {
    await f.controller.detach(attached)
  }
})

test("Flow may only bind at the first observation, never upgrade an already inspected ordinary lease", async () => {
  const f = flowFixture()
  const attached = await flowGrant(f)
  try {
    const ordinary = await f.controller.observe(attached)
    expect(ordinary.elements).toHaveLength(1)
    const input = { ...attached, revision: ordinary.revision }
    await rejectsWith(f.controller.observe({ ...input, flowJobID: flowJob }), "policy")
    await rejectsWith(f.controller.flow({ ...input, flow: prepare }), "stale")
    expect(f.effects).toEqual([])
  } finally {
    await f.controller.detach(attached)
  }
})

test.each(["user_takeover", "file_chooser", "dialog", "captcha", "sensitive"])("Flow pause for %s prevents replay until Resume and a new observation", async (reason) => {
  const paused = { state: "paused", reason }
  const f = flowFixture(async () => f.effects.length === 1 ? paused : ready)
  const input = await freshFlow(f, await flowGrant(f))
  try {
    expect(await f.controller.flow(input)).toEqual(paused)
    expect(f.controller.lease(input.leaseID).paused).toBe(reason)
    await rejectsWith(f.controller.observe(input), "paused")
    expect(await f.controller.flow(input)).toEqual(paused)
    expect(f.effects).toEqual([["flow", 2, prepare]])
    expect(await f.controller.resume(input, true)).toBe(true)
    await rejectsWith(f.controller.flow(input), "stale")
    expect(await f.controller.flow(await freshFlow(f, input))).toEqual(ready)
    expect(f.effects).toEqual([["flow", 2, prepare], ["flow", 2, prepare]])
  } finally {
    await f.controller.detach(input)
  }
})

test.each(["stop", "disconnect", "target_lost"])("Flow discards a late response after %s and cannot use the old lease again", async (event) => {
  const start = Promise.withResolvers()
  const finish = Promise.withResolvers()
  const f = flowFixture(async () => { start.resolve(); return finish.promise })
  const input = await freshFlow(f, await flowGrant(f))
  const pending = f.controller.flow(input)
  try {
    await Promise.race([start.promise, pending.then(() => { throw new Error("flow returned before dispatch") })])
    await rejectsWith(f.controller.flow(input), "busy")
    if (event === "stop") await f.controller.block(input)
    if (event === "disconnect") await f.controller.reset()
    if (event === "target_lost") f.controller.invalidate(2, event)
    await rejectsWith(f.controller.flow(input), "ownership")
    finish.resolve(ready)
    await rejectsWith(pending, "stopped")
    expect(f.revoked).toEqual([{ leaseID: input.leaseID, epoch: input.epoch,
      reason: { stop: "stopped", disconnect: "disconnected", target_lost: "target_lost" }[event] }])
    expect(f.effects).toEqual([["flow", 2, prepare], ["detach", 2]])
  } finally {
    finish.resolve(ready)
    await Promise.allSettled([pending, f.controller.detach(input)])
  }
})

test("Flow denies an existing Flow tab and an owned unrelated tab without invoking the adapter", async () => {
  const existing = flowFixture()
  existing.tabs.get(1).url = flowEntry
  const attached = await lease(existing)
  existing.tabs.get(1).active = false
  const other = flowFixture()
  const foreign = await flowGrant(other, page.url)
  try {
    for (const [f, grant] of [[existing, attached], [other, foreign]]) {
      await rejectsWith(f.controller.observe({ ...grant, flowJobID: flowJob }), "policy")
      const observed = await f.controller.observe(grant)
      await rejectsWith(f.controller.flow({ ...grant, revision: observed.revision, flow: prepare }), "policy")
    }
    expect(existing.effects).toEqual([])
    expect(other.effects).toEqual([])
  } finally {
    await Promise.all([existing.controller.detach(attached), other.controller.detach(foreign)])
  }
})

test("Flow only follows a verified same-origin project transition and requires a new observation afterwards", async () => {
  const pathname = `/fx/tools/flow/project/${ref}`
  const result = { state: "preparing", pathname }
  const f = flowFixture(async (target) => {
    if (target.pathname === pathname) return ready
    Object.assign(target, { pathname, url: `https://labs.google${pathname}`, document: "document-b" })
    return result
  })
  const lease = await freshFlow(f, await flowGrant(f))
  try {
    expect(await f.controller.flow(lease)).toEqual(result)
    await rejectsWith(f.controller.flow(lease), "stale")
    const next = await freshFlow(f, { ...lease, pathname })
    expect(await f.controller.flow(next)).toEqual(ready)
    expect(f.effects).toEqual([["flow", 2, prepare], ["flow", 2, prepare]])
  } finally {
    await f.controller.detach(lease)
  }
  const redirected = flowFixture(async (target) => {
    Object.assign(target, { origin: "https://example.test", pathname, url: `https://example.test${pathname}`, document: "document-c" })
    return result
  })
  const other = await freshFlow(redirected, await flowGrant(redirected))
  await rejectsWith(redirected.controller.flow(other), "target_lost")
  expect(redirected.controller.lease(other.leaseID)).toBeUndefined()
  expect(redirected.effects).toEqual([["flow", 2, prepare], ["detach", 2]])
})

test("Flow rejects expired results even if a caller supplies a deadline beyond eight seconds", async () => {
  const f = flowFixture(async () => { f.setTime(8500); return ready })
  const input = await freshFlow(f, await flowGrant(f))
  try {
    await rejectsWith(f.controller.flow({ ...input, deadline: 90_000 }), "stopped")
    await rejectsWith(f.controller.flow(input), "stale")
    expect(f.effects).toEqual([["flow", 2, prepare]])
  } finally {
    await f.controller.detach(input)
  }
})

test("selecting the Flow tab during a step fences a late ready result and requires Resume", async () => {
  const f = flowFixture(async () => { f.controller.activated(2, 2); return ready })
  const input = await freshFlow(f, await flowGrant(f))
  try {
    expect(await f.controller.flow(input)).toEqual({ state: "paused", reason: "user_takeover" })
    f.controller.activated(1, 2)
    await rejectsWith(f.controller.observe({ ...input, flowJobID: flowJob }), "paused")
    expect(await f.controller.resume(input, true)).toBe(true)
    await rejectsWith(f.controller.flow(input), "stale")
    expect(f.effects).toEqual([["flow", 2, prepare]])
  } finally {
    await f.controller.detach(input)
  }
})

test("Flow refuses a malformed packet before dispatch, then binds a valid request to one job per lease", async () => {
  const f = flowFixture()
  const input = await freshFlow(f, await flowGrant(f))
  try {
    for (const flow of [null, { ...prepare, selector: "#generate" }, { ...prepare, settings: { ...flowSettings, outputs: 2 } },
      { ...prepare, jobID: "wrong" }, { ...original, url: "https://example.test/asset" }])
      await rejectsWith(f.controller.flow({ ...input, flow }), "invalid")
    expect(f.effects).toEqual([])
    expect(await f.controller.flow(input)).toEqual(ready)
    const next = await freshFlow(f, input, { ...prepare, jobID: `vid_${"b".repeat(32)}` })
    await rejectsWith(f.controller.flow(next), "ownership")
    expect(f.effects).toEqual([["flow", 2, prepare]])
  } finally {
    await f.controller.detach(input)
  }
})

test("Flow reserves exactly the upload revision until one uploadEnd; takeover discards residual chunks", async () => {
  const animate = { ...prepare, settings: { ...flowSettings, operation: "animate" } }
  const uploaded = { state: "uploaded", index: 0, digest: startUpload.digest }
  const f = flowFixture(async (_target, request) => ({ prepare: { ...ready, settings: animate.settings },
    uploadStart: { state: "uploading", offset: 0 }, uploadChunk: { state: "uploading", offset: frameBytes.length }, uploadEnd: uploaded })[request.kind])
  const lease = await freshFlow(f, await flowGrant(f), animate)
  try {
    expect(await f.controller.flow(lease)).toEqual({ ...ready, settings: animate.settings })
    const input = await freshFlow(f, lease, startUpload)
    expect(await f.controller.flow(input)).toEqual({ state: "uploading", offset: 0 })
    await rejectsWith(f.controller.flow(input), "stale")
    await rejectsWith(f.controller.flow({ ...input, flow: chunk, revision: input.revision - 1 }), "stale")
    await rejectsWith(f.controller.flow({ ...input, flow: chunk, sessionID: "session-b" }), "ownership")
    expect(await f.controller.flow({ ...input, flow: chunk })).toEqual({ state: "uploading", offset: frameBytes.length })
    expect(await f.controller.flow({ ...input, flow: endUpload })).toEqual(uploaded)
    await rejectsWith(f.controller.flow({ ...input, flow: endUpload }), "stale")
    expect(f.effects.map(([, , flow]) => flow.kind)).toEqual(["prepare", "uploadStart", "uploadChunk", "uploadEnd"])
    const next = await freshFlow(f, input, { ...startUpload, index: 1, role: "last", transferID: "2".repeat(32) })
    expect(await f.controller.flow(next)).toEqual({ state: "uploading", offset: 0 })
    const stale = { ...next, flow: { ...chunk, transferID: next.flow.transferID } }
    expect(f.controller.takeover(next)).toBe(true)
    expect(await f.controller.flow(stale)).toEqual({ state: "paused", reason: "user_takeover" })
    expect(await f.controller.resume(next)).toBe(true)
    await rejectsWith(f.controller.flow(stale), "stale")
    expect(f.effects.map(([, , flow]) => flow.kind)).toEqual(["prepare", "uploadStart", "uploadChunk", "uploadEnd", "uploadStart"])
  } finally {
    await f.controller.detach(lease)
  }
})

test.each(["gap", "overlap", "overflow", "partial", "observe", "fence"])("Flow drops an interrupted upload after %s without a second drop or a preview", async (reason) => {
  const animate = { ...prepare, settings: { ...flowSettings, operation: "animate" } }
  const initial = { ...ready, settings: animate.settings }
  const f = flowFixture(async (_target, request) => ({ prepare: initial, uploadStart: { state: "uploading", offset: 0 },
    uploadChunk: { state: "uploading", offset: 4 } })[request.kind])
  const lease = await freshFlow(f, await flowGrant(f), animate)
  try {
    expect(await f.controller.flow(lease)).toEqual(initial)
    const input = await freshFlow(f, lease, startUpload)
    expect(await f.controller.flow(input)).toEqual({ state: "uploading", offset: 0 })
    const data = frameBytes.subarray(0, 4).toString("base64")
    await rejectsWith(f.controller.flow({ ...input, flow: { ...chunk, data, transferID: "f".repeat(32) } }), "stale")
    expect(await f.controller.flow({ ...input, flow: { ...chunk, data } })).toEqual({ state: "uploading", offset: 4 })
    if (reason === "observe") await freshFlow(f, input)
    if (reason === "fence") f.controller.fence({ ...input, intent: 2 })
    if (reason === "partial") await rejectsWith(f.controller.flow({ ...input, flow: endUpload }), "invalid")
    if (["gap", "overlap", "overflow"].includes(reason)) {
      const broken = { ...chunk, offset: { gap: 5, overlap: 3, overflow: 4 }[reason], data: reason === "overflow" ? frameData : data }
      await rejectsWith(f.controller.flow({ ...input, flow: broken }), "invalid")
    }
    await rejectsWith(f.controller.flow({ ...input, flow: { ...chunk, offset: 4, data } }), "stale")
    await rejectsWith(f.controller.flow({ ...input, flow: endUpload }), "stale")
    expect(f.effects.map(([, , flow]) => flow.kind)).toEqual(["prepare", "uploadStart", "uploadChunk"])
  } finally {
    await f.controller.detach(lease)
  }
})

test("Flow rejects extra controller actions and untrusted results without releasing account or unrelated page data", async () => {
  const f = flowFixture(async () => ({ ...ready, extra: "unrelated page data" }))
  const input = await freshFlow(f, await flowGrant(f))
  try {
    await rejectsWith(f.controller.observe(input), "invalid")
    await rejectsWith(f.controller.observe({ ...input, flowJobID: `vid_${"c".repeat(32)}` }), "ownership")
    await rejectsWith(f.controller.observe({ ...input, flowJobID: flowJob, check: { anchor: ref, absent: true } }), "invalid")
    await rejectsWith(f.controller.run({ ...input, ...script, runID: crypto.randomUUID() }), "policy")
    await rejectsWith(f.controller.perform({ ...input, callID: crypto.randomUUID(), action: { platform: "chrome", type: "scroll", deltaY: 2 } }), "policy")
    expect(f.effects).toEqual([])
    await rejectsWith(f.controller.flow(input), "invalid")
    await rejectsWith(f.controller.flow(input), "ownership")
    expect(f.effects).toEqual([["flow", 2, prepare], ["detach", 2]])
    expect(f.revoked).toEqual([{ leaseID: input.leaseID, epoch: input.epoch, reason: "uncertain" }])
  } finally {
    await f.controller.detach(input)
  }
})

test("Flow binds the one-use proof, account, project, actual settings and confirmed estimate; a simultaneous submission dispatches only once", async () => {
  const proof = "1".repeat(64)
  const submit = { jobID: flowJob, kind: "submit", ...project, proof }
  const f = flowFixture(async (_target, flow) => ({ prepare: ready, stage: { state: "staged", proof }, submit: { state: "submitted", item },
    track: { state: "generating", item, progress: 35 }, cancel: { state: "cancelled" } })[flow.kind])
  const lease = await freshFlow(f, await flowGrant(f))
  try {
    expect(await f.controller.flow(lease)).toEqual(ready)
    const draft = await freshFlow(f, lease, stage)
    for (const change of [{ account: item }, { project: item }]) await rejectsWith(f.controller.flow({ ...draft, flow: { ...stage, ...change } }), "ownership")
    for (const change of [{ estimate: 17 }, { settings: { ...flowSettings, duration: 7 } }, { settings: { ...flowSettings, audio: false } }])
      await rejectsWith(f.controller.flow({ ...draft, flow: { ...stage, ...change } }), "stale")
    await rejectsWith(f.controller.flow({ ...draft, flow: submit }), "stale")
    expect(await f.controller.flow(draft)).toEqual({ state: "staged", proof })
    const call = await freshFlow(f, draft, submit)
    await rejectsWith(f.controller.flow({ ...call, flow: { ...submit, proof: item } }), "stale")
    expect(await Promise.all([f.controller.flow(call), rejectsWith(f.controller.flow(call), "busy")])).toEqual([{ state: "submitted", item }, undefined])
    await rejectsWith(f.controller.flow(call), "stale")
    const track = await freshFlow(f, call, { jobID: flowJob, kind: "track", ...project, item })
    await rejectsWith(f.controller.flow({ ...track, flow: submit }), "stale")
    await rejectsWith(f.controller.flow({ ...track, flow: { ...track.flow, item: proof } }), "ownership")
    expect(await f.controller.flow(track)).toEqual({ state: "generating", item, progress: 35 })
    const cancel = await freshFlow(f, track, { ...track.flow, kind: "cancel" })
    expect(await f.controller.flow(cancel)).toEqual({ state: "cancelled" })
    await rejectsWith(f.controller.flow(await freshFlow(f, cancel, cancel.flow)), "stale")
    expect(f.effects.map(([, , flow]) => flow.kind)).toEqual(["prepare", "stage", "submit", "track", "cancel"])
  } finally {
    await f.controller.detach(lease)
  }
})

test("Flow resume can track one existing item and retrieve its original at the requested quality but never stage or generate", async () => {
  const resumed = { ...prepare, ...project, resume: true }
  const match = { jobID: flowJob, kind: "track", ...project, item }
  const f = flowFixture(async (_target, flow) => ({ prepare: { state: "ready", ...project }, track: { state: "complete", item },
    download: { state: "downloading" }, downloadStatus: { state: "downloaded", transferID, bytes: 21 * 1024 * 1024 } })[flow.kind])
  const lease = await freshFlow(f, await flowGrant(f), resumed)
  try {
    expect(await f.controller.flow(lease)).toEqual({ state: "ready", ...project })
    const track = await freshFlow(f, lease, match)
    for (const flow of [stage, prepare, startUpload, original, { jobID: flowJob, kind: "track", ...project }, { jobID: flowJob, kind: "submit", ...project, proof: item }])
      await rejectsWith(f.controller.flow({ ...track, flow }), "stale")
    expect(await f.controller.flow(track)).toEqual({ state: "complete", item })
    const download = await freshFlow(f, track, original)
    await rejectsWith(f.controller.flow({ ...download, flow: { ...original, resolution: "360p" } }), "stale")
    await rejectsWith(f.controller.flow({ ...download, flow: { ...original, item: project.account } }), "ownership")
    expect(await f.controller.flow(download)).toEqual({ state: "downloading" })
    const status = await freshFlow(f, download, downloadStatus)
    await rejectsWith(f.controller.flow({ ...status, flow: original }), "stale")
    await rejectsWith(f.controller.flow({ ...status, flow: { ...downloadStatus, transferID: "1".repeat(32) } }), "stale")
    expect(await f.controller.flow(status)).toEqual({ state: "downloaded", transferID, bytes: 21 * 1024 * 1024 })
    await rejectsWith(f.controller.flow(await freshFlow(f, status, original)), "stale")
    expect(f.effects.map(([, , flow]) => flow.kind)).toEqual(["prepare", "track", "download", "downloadStatus"])
  } finally {
    await f.controller.detach(lease)
  }
})

test("cancelling an automatic attach during Chrome setup disposes the only target and cannot replay", async () => {
  const started = Promise.withResolvers()
  const finish = Promise.withResolvers()
  const f = fixture({ attach: async (tab) => {
    started.resolve()
    await finish.promise
    return { tabId: tab.id, windowId: tab.windowId }
  } })
  const request = { candidateID: crypto.randomUUID(), sessionID: "session-a", purpose: "attach", expiresAt: 600, deadline: 600,
    selection: { platform: "chrome", mode: "tab" } }
  f.controller.offer(request)
  const [target] = await f.controller.inventory(request)
  const { proof } = await f.controller.autoProof(request)
  const result = f.controller.attach({ target, proof }).catch((error) => error)
  await started.promise
  expect(f.controller.dismiss(request)).toBe(true)
  finish.resolve()
  expect(await result).toMatchObject({ code: "stopped" })
  expect(f.effects).toEqual([["detach", 1]])
  expect(f.controller.localState(selection).active).toEqual([])
  await rejectsWith(f.controller.attach({ target, proof }), "consent")
})

test("a matching local approval attaches once to the exact selected tab and cannot transfer to another Session", async () => {
  const f = fixture()
  const challenge = await pending(f)
  expect(f.effects).toEqual([])
  expect(challenge.target).toEqual({ kind: "chrome-tab", label: "Selected Chrome tab", origin: "https://example.test", pathname: "/form", id: challenge.target.id })
  const request = { ...challenge.request, grouping: "move" }
  expect(() => f.controller.approve(request, { tabId: 2, windowId: 2 })).toThrow("consent")
  expect(() => f.controller.approve({ ...request, sessionID: "session-b" }, selection)).toThrow("consent")
  const proof = f.controller.approve(request, selection)
  expect(f.effects).toEqual([])
  await rejectsWith(f.controller.attach({ target: challenge.target, proof: { ...proof, authorization: "forged" } }), "consent")
  const attached = await f.controller.attach({ target: challenge.target, proof })
  expect(attached).toMatchObject({ sessionID: "session-a", targetID: challenge.target.id, revision: 1 })
  await rejectsWith(f.controller.attach({ target: challenge.target, proof }), "consent")
  await rejectsWith(f.controller.observe({ ...attached, sessionID: "session-b" }), "ownership")
  expect(f.effects.map(([action, tabId]) => [action, tabId])).toEqual([["attach", 1]])
})

test("expired, replaced, pinned, restricted, and differently grouped targets cannot attach", async () => {
  for (const changed of [{ pinned: true }, { url: "chrome://settings" }, { groupId: 9 }, { windowId: 4 }]) {
    const f = fixture()
    const challenge = await pending(f)
    Object.assign(f.tabs.get(1), changed)
    const proof = f.controller.approve({ ...challenge.request, grouping: "move" }, selection)
    await rejectsWith(f.controller.attach({ target: challenge.target, proof }), "stale")
    expect(f.effects).toEqual([])
  }
  const f = fixture()
  const challenge = await pending(f)
  f.setTime(600)
  expect(() => f.controller.approve({ ...challenge.request, grouping: "move" }, selection)).toThrow("consent")
  expect(f.effects).toEqual([])
})

test("an automatic proof names the exact grouping move, and a proof for another grouping or tab is refused", async () => {
  const f = fixture()
  const challenge = await pending(f)
  expect(await f.controller.autoProof({ ...challenge.request, candidateID: crypto.randomUUID() })).toBeUndefined()
  expect(() => f.controller.approve(challenge.request, selection)).toThrow("consent")
  expect(() => f.controller.approve({ ...challenge.request, grouping: "already" }, selection)).toThrow("consent")
  expect(f.effects).toEqual([])
  const proof = f.controller.approve({ ...challenge.request, grouping: "move" }, selection)
  await f.controller.attach({ target: challenge.target, proof })
  expect(f.effects).toEqual([["attach", 1, { windowId: 2, grouping: "move", group: undefined, url: undefined }]])
})

test("a fresh observation is required for a ref and a repeated call never dispatches again", async () => {
  const f = fixture()
  const attached = await lease(f)
  const observed = await f.controller.observe(attached)
  expect(observed.pathname).toBe("/form")
  const call = { ...attached, revision: observed.revision, callID: crypto.randomUUID(), action: { platform: "chrome", type: "click", elementID: ref } }
  await rejectsWith(f.controller.perform({ ...call, action: { ...call.action, elementID: crypto.randomUUID() } }), "stale")
  expect(await f.controller.perform(call)).toEqual({ outcome: "applied" })
  await rejectsWith(f.controller.perform(call), "stale")
  expect(f.effects.filter(([action]) => action === "perform")).toHaveLength(1)
})

test("an irreversible action the Session permission already approved dispatches once with no native approval", async () => {
  const row = { role: "button", label: "Submit", type: "submit", form: {} }
  const browser = observationPage([row])
  const { kernel } = windowKernel({ active: 2, browser })
  const controller = createChromeController(kernel, { revoked: () => {} })
  const attached = await grant(controller, "session-a", 1)
  const observed = await controller.observe(attached)
  const action = { platform: "chrome", type: "click", elementID: observed.elements[0].id }
  const call = (extra) => ({ ...attached, revision: observed.revision, callID: crypto.randomUUID(), action, ...extra })
  expect(await controller.perform(call())).toEqual({ outcome: "refused", reason: "confirmation_required" })
  await rejectsWith(controller.perform(call({ action: { ...action, destructive: true } })), "consent")
  await rejectsWith(controller.perform(call({ permission: "routine" })), "consent")
  expect(browser.clicked).toEqual([])
  const permitted = call({ permission: "session" })
  expect(await controller.perform(permitted)).toEqual({ outcome: "applied" })
  expect(browser.clicked).toEqual([row])
  await rejectsWith(controller.perform(permitted), "stale")
  expect(browser.clicked).toEqual([row])
  await controller.detach(attached)
})

test("a submit click needs an exact one-use automatic confirmation and returns only ActionResult fields", async () => {
  const row = { role: "button", label: "Submit", type: "submit", form: {} }
  const browser = observationPage([row])
  const { kernel, tabs } = windowKernel({ active: 1, browser })
  const controller = createChromeController(kernel, { revoked: () => {} })
  const attached = await grant(controller, "session-a", 1)
  const observed = await controller.observe(attached)
  const action = { platform: "chrome", type: "click", elementID: observed.elements[0].id }
  const perform = (consent, input = action) => controller.perform({ ...attached, revision: observed.revision, callID: crypto.randomUUID(), action: input, consent })
  tabs.get(1).active = false
  tabs.get(2).active = true
  expect(await perform()).toEqual({ outcome: "refused", reason: "confirmation_required" })
  expect(browser.clicked).toEqual([])
  const request = { candidateID: crypto.randomUUID(), sessionID: attached.sessionID, purpose: "confirm", expiresAt: Date.now() + 60_000,
    targetID: attached.targetID, revision: observed.revision, action }
  controller.offer(request)
  await controller.inventory(request)
  const { proof } = await controller.autoProof(request)
  expect(await controller.autoProof(request)).toBeUndefined()
  await rejectsWith(perform({ ...proof, authorization: "forged" }), "consent")
  await rejectsWith(perform(proof, { ...action, destructive: true }), "consent")
  expect(browser.clicked).toEqual([])
  expect(await perform(proof)).toEqual({ outcome: "applied" })
  expect(browser.clicked).toEqual([row])
  await rejectsWith(perform(proof), "stale")
  await controller.detach(attached)
})

test("paired Chrome drops an observation from a different pathname and revokes its lease", async () => {
  const f = fixture({ observe: async () => ({ pathname: "/redirected", elements: [] }) })
  const attached = await lease(f)
  await rejectsWith(f.controller.observe(attached), "target_lost")
  await rejectsWith(f.controller.observe(attached), "ownership")
  expect(f.revoked).toHaveLength(1)
})

test("paired Chrome does not dispatch an old observation after navigation replaces its document", async () => {
  const f = fixture()
  const attached = await lease(f)
  const observed = await f.controller.observe(attached)
  const call = { ...attached, revision: observed.revision }
  const scroll = { platform: "chrome", type: "scroll", deltaY: 100 }
  expect(await f.controller.perform({ ...call, callID: crypto.randomUUID(),
    action: { platform: "chrome", type: "navigate", url: page.url } })).toMatchObject({ outcome: "applied" })
  await rejectsWith(f.controller.perform({ ...call, callID: crypto.randomUUID(), action: scroll }), "stale")
  expect(f.effects.filter(([action]) => action === "perform")).toHaveLength(1)
  const fresh = await f.controller.observe(call)
  expect(fresh.revision).toBeGreaterThan(observed.revision)
  expect(await f.controller.perform({ ...call, revision: fresh.revision, callID: crypto.randomUUID(), action: scroll })).toMatchObject({ outcome: "applied" })
})

test("Stop revokes admission before a blocked action can dispatch or a pending cleanup can finish", async () => {
  const check = Promise.withResolvers()
  const checking = Promise.withResolvers()
  const cleanup = Promise.withResolvers()
  const f = fixture({ verify: () => { checking.resolve(); return check.promise }, detach: () => cleanup.promise })
  const attached = await lease(f)
  const result = f.controller.perform({ ...attached, callID: crypto.randomUUID(), action: { platform: "chrome", type: "scroll", deltaY: 100 } })
  void result.catch(() => {})
  await checking.promise
  const stopped = f.controller.detach(attached)
  expect(f.revoked).toHaveLength(1)
  await rejectsWith(f.controller.observe(attached), "ownership")
  check.resolve(true)
  await rejectsWith(result, "stopped")
  expect(f.effects.some(([action]) => action === "perform")).toBe(false)
  cleanup.resolve()
  await stopped
})

test("missing visible mark fails the challenge without minting authority", async () => {
  const f = fixture({ attach: async () => { throw Object.assign(new Error("marker"), { code: "marker" }) } })
  const challenge = await pending(f)
  const proof = f.controller.approve({ ...challenge.request, grouping: "move" }, selection)
  await rejectsWith(f.controller.attach({ target: challenge.target, proof }), "marker")
  expect(f.revoked).toEqual([])
})

test("a withheld preview has no image and native cancellation revokes only its target", async () => {
  const f = fixture()
  const attached = await lease(f)
  expect(await f.controller.preview(attached)).toEqual({ status: "withheld" })
  f.controller.invalidate(2, "cancelled")
  expect(f.revoked).toEqual([])
  f.controller.invalidate(1, "cancelled")
  expect(f.revoked).toEqual([{ leaseID: attached.leaseID, epoch: attached.epoch, reason: "cancelled" }])
  await rejectsWith(f.controller.preview(attached), "ownership")
})

test("Stop after one dispatched action makes the result uncertain and never replays it", async () => {
  const dispatched = Promise.withResolvers()
  const settle = Promise.withResolvers()
  let count = 0
  const f = fixture({ perform: async (_target, _action, fence, started) => {
    fence()
    started()
    count++
    dispatched.resolve()
    return settle.promise
  } })
  const attached = await lease(f)
  const input = { ...attached, callID: crypto.randomUUID(), action: { platform: "chrome", type: "scroll", deltaY: 20 } }
  const action = f.controller.perform(input)
  await dispatched.promise
  await f.controller.detach(attached)
  settle.resolve({})
  expect(await action).toEqual({ outcome: "uncertain" })
  await rejectsWith(f.controller.perform(input), "ownership")
  expect(count).toBe(1)
})

test("owned Chrome creation stays inactive and groups only the new tab; Stop preserves a user-edited group", async () => {
  const existing = { ...page, groupId: 6, index: 0 }
  let newTab
  let group = { id: 7, windowId: 2, title: "", color: "grey", collapsed: false }
  let badge = ""
  let loaderId = "blank"
  let securityOrigin = "https://example.test"
  let captures = 0
  let viewportWidth = 961
  let screenshot = jpegFixture(961, 720)
  let childFrames
  let domRoot = { nodeType: 9, nodeName: "#document", childNodeCount: 1, children: [{ nodeType: 1, nodeName: "HTML", childNodeCount: 0 }] }
  let duringLayout
  let duringCapture
  const effects = []
  const methods = []
  const captured = { mimeType: "image/jpeg", base64: jpegFixture(960, 720), width: 960, height: 720 }
  const kernel = createChromeKernel({
    tabs: {
      create: async (params) => {
        effects.push(["create", params])
        newTab = { ...params, id: 2, groupId: -1, index: 1 }
        return { ...newTab }
      },
      group: async (params) => {
        effects.push(["group", params])
        newTab.groupId = 7
        return 7
      },
      get: async (id) => id === 2 ? { ...newTab } : { ...existing },
      query: async (filter) => [existing, newTab].filter((tab) => tab && (filter.windowId === undefined ? tab.groupId === filter.groupId : tab.windowId === filter.windowId)),
      remove: async (id) => { effects.push(["remove", id]) },
    },
    tabGroups: {
      get: async (id) => id === 6 ? { id, windowId: 2, title: "YCoding control", color: "green", collapsed: false } : { ...group },
      update: async (id, params) => { effects.push(["mark group", id, params]); group = { ...group, ...params } },
    },
    action: {
      getBadgeText: async () => badge,
      setBadgeText: async ({ text }) => { badge = text },
      setBadgeBackgroundColor: async () => {},
      setIcon: async () => {},
    },
    debugger: {
      attach: async ({ tabId }) => { effects.push(["debugger attach", tabId]) },
      detach: async ({ tabId }) => { effects.push(["debugger detach", tabId]) },
      sendCommand: async ({ tabId }, method, params) => {
        expect(tabId).toBe(2)
        methods.push(method)
        if (method === "Page.navigate") {
          loaderId = "owned-document"
          newTab.url = params.url
          kernel.nativeEvent({ tabId: tabId }, "Page.lifecycleEvent", { name: "DOMContentLoaded", loaderId })
          return { loaderId }
        }
        if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "top", loaderId, url: newTab.url, securityOrigin }, childFrames } }
        if (method === "Page.createIsolatedWorld") return { executionContextId: 1 }
        if (method === "DOM.getDocument") return { root: domRoot }
        if (method === "Page.getLayoutMetrics") {
          duringLayout?.()
          return { cssVisualViewport: { clientWidth: viewportWidth, clientHeight: 720, pageX: 0, pageY: 0 } }
        }
        if (method === "Page.captureScreenshot") { captures++; duringCapture?.(); return { data: screenshot } }
        if (method === "Runtime.callFunctionOn" && params.arguments[0].value.operation === "observe") return { result: { value: { elements: [] } } }
        if (method === "Runtime.callFunctionOn" && params.arguments[0].value.operation === "preview")
          return { result: { value: { safe: true, ticket: "preview-fixture" } } }
        if (method === "Runtime.callFunctionOn" && params.arguments[0].value.operation === "sensitiveBoxes")
          return { result: { value: { boxes: [], width: 960, height: 720 } } }
        if (method === "Runtime.callFunctionOn") return { result: { value: { marked: true, available: true, cleared: true, watching: true, shown: true } } }
        return {}
      },
    },
  }, { compose: async () => captured })
  await rejectsWith(kernel.snapshot(existing, () => {}), "permission")
  const owner = await kernel.attach(undefined, { windowId: 2, url: "https://example.test/form?q=synthetic#details", grouping: "create" }, () => {})
  expect(effects).toEqual([
    ["create", { active: false, windowId: 2, url: "about:blank" }],
    ["group", { tabIds: [2], createProperties: { windowId: 2 } }],
    ["mark group", 7, { title: "YCoding control", color: "green", collapsed: false }],
    ["debugger attach", 2],
  ])
  expect(badge).toBe("ON")
  expect(await kernel.observe(owner, () => {})).toEqual({ pathname: "/form", elements: [] })
  newTab.active = true
  expect(await kernel.perform(owner, { type: "navigate", url: owner.url }, () => {}, () => {})).toEqual({ paused: "user_takeover" })
  expect(methods.filter((method) => method === "Page.navigate")).toHaveLength(1)
  newTab.active = false
  securityOrigin = "null"
  await rejectsWith(kernel.observe(owner, () => {}), "target_lost")
  securityOrigin = "https://example.test"
  expect(await kernel.preview(owner, () => {})).toEqual({ status: "withheld" })
  expect(captures).toBe(0)
  viewportWidth = 960
  expect(await kernel.preview(owner, () => {})).toEqual({ status: "withheld" })
  expect(captures).toBe(1)
  screenshot = jpegFixture(960, 720)
  expect(await kernel.preview(owner, () => {})).toEqual({ status: "ready", frame: { mimeType: "image/jpeg", base64: screenshot, width: 960, height: 720 } })
  expect(captures).toBe(2)
  duringLayout = () => { badge = "" }
  expect(await kernel.preview(owner, () => {})).toEqual({ status: "withheld" })
  expect(captures).toBe(2)
  badge = "ON"
  duringLayout = undefined
  childFrames = { unknown: true }
  expect(await kernel.preview(owner, () => {})).toEqual({ status: "withheld" })
  expect(captures).toBe(2)
  childFrames = undefined
  const complete = domRoot
  domRoot = { nodeType: 9, nodeName: "#document", childNodeCount: 1, children: [{}] }
  expect(await kernel.preview(owner, () => {})).toEqual({ status: "withheld" })
  expect(captures).toBe(2)
  domRoot = complete
  duringCapture = () => kernel.nativeEvent({ tabId: 2 }, "Page.frameAttached", { frameId: "child", parentFrameId: "top" })
  expect(await kernel.preview(owner, () => {})).toEqual({ status: "withheld" })
  expect(captures).toBe(3)
  duringCapture = () => kernel.nativeEvent({ tabId: 2 }, "Page.javascriptDialogOpening", { type: "prompt" })
  expect(await kernel.preview(owner, () => {})).toEqual({ status: "withheld" })
  expect(captures).toBe(4)
  expect(await kernel.snapshot(newTab, () => {})).toEqual({ id: 7 })
  expect(await kernel.perform(owner, { type: "navigate", url: "https://example.test/admin" }, () => {}, () => {
    throw new Error("Dispatched an unapproved destination")
  })).toEqual({ refusal: "policy" })
  newTab.url = "https://example.test/admin"
  expect(await kernel.verify(owner, () => {})).toBe(false)
  newTab.url = "https://example.test/form"
  expect(await kernel.verify(owner, () => {})).toBe(true)
  kernel.nativeEvent({ tabId: 2 }, "Page.javascriptDialogClosed", {})
  expect((await kernel.capture(owner, () => {})).frame).toEqual(captured)
  kernel.nativeEvent({ tabId: 2 }, "Page.navigatedWithinDocument", { frameId: "top", url: "https://example.test/form?q=changed" })
  expect(await kernel.verify(owner, () => {})).toBe(false)
  group.title = "User keeps this group"
  expect(await kernel.verify(owner, () => {})).toBe(false)
  await kernel.detach(owner, "stopped")
  expect(effects.at(-1)).toEqual(["debugger detach", 2])
  expect(methods).toContain("Page.captureScreenshot")
  expect(methods.filter((method) => method.startsWith("Target."))).toEqual([])
  expect(existing.groupId).toBe(6)
  expect(group.title).toBe("User keeps this group")
  expect(badge).toBe("")
})

test("preview uses decoded bytes and encoded image geometry, not base64 length alone", () => {
  const exact = jpegFixture(960, 720, 163_840)
  const oneOver = jpegFixture(960, 720, 163_841)
  expect(exact.length).toBe(oneOver.length)
  expect(previewFrame("image/jpeg", exact)).toMatchObject({ width: 960, height: 720 })
  expect(previewFrame("image/jpeg", oneOver)).toBeUndefined()
  expect(previewFrame("image/jpeg", jpegFixture(960, 721))).toBeUndefined()
  expect(previewFrame("image/png", jpegFixture(960, 720))).toBeUndefined()
  const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a2X8AAAAASUVORK5CYII="
  expect(previewFrame("image/png", png)).toMatchObject({ width: 1, height: 1 })
})

function profileKernel(url = page.url) {
  const tab = { ...page, url }
  const peer = { ...page, id: 2, active: false, groupId: 11, index: 1 }
  let group = { id: 7, windowId: 2, title: "", color: "grey", collapsed: false }
  let badge = ""
  let loaderID = "document"
  const effects = []
  const commands = []
  const navigations = []
  const kernel = createChromeKernel({
    tabs: {
      get: async () => ({ ...tab }),
      query: async (filter) => filter.groupId === undefined ? [tab, peer] : [tab, peer].filter((entry) => entry.groupId === filter.groupId),
      group: async (options) => {
        effects.push(["group", options])
        tab.groupId = 7
        return 7
      },
      ungroup: async (id) => { effects.push(["ungroup", id]); tab.groupId = -1 },
    },
    tabGroups: {
      get: async () => ({ ...group }),
      update: async (id, state) => { effects.push(["mark", id]); group = { ...group, ...state } },
    },
    debugger: {
      attach: async ({ tabId }) => { effects.push(["attach", tabId]) },
      detach: async ({ tabId }) => { effects.push(["detach", tabId]) },
      sendCommand: async ({ tabId }, method, params) => {
        expect(tabId).toBe(1)
        commands.push(method)
        if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "top", loaderId: loaderID, url: tab.url, securityOrigin: "https://example.test" } } }
        if (method === "Page.navigate") {
          navigations.push(params.url)
          loaderID = `document-${navigations.length}`
          tab.url = params.url
          kernel.nativeEvent({ tabId: tabId }, "Page.lifecycleEvent", { name: "DOMContentLoaded", loaderId: loaderID })
          return { loaderId: loaderID }
        }
        if (method === "Page.createIsolatedWorld") return { executionContextId: 1 }
        if (method === "Runtime.callFunctionOn" && params.arguments[0].value.operation === "observe")
          return { result: { value: { elements: [] } } }
        return { result: { value: { marked: true, available: true, cleared: true, watching: true, shown: true } } }
      },
    },
    action: {
      getBadgeText: async () => badge,
      setBadgeText: async ({ text }) => { badge = text },
      setBadgeBackgroundColor: async () => {},
      setIcon: async () => {},
    },
  })
  return { kernel, tab, peer, effects, commands, navigations, badge: () => badge }
}

test("approved profile grouping touches one tab and restores its unchanged singleton on Stop", async () => {
  const { kernel, tab, peer, effects, badge } = profileKernel()
  await rejectsWith(kernel.attach({ ...tab }, { windowId: 2, grouping: "already" }, () => {}), "stale")
  expect(effects).toEqual([])
  const authorized = await kernel.attach({ ...tab }, { windowId: 2, grouping: "move" }, () => {})
  expect(tab).toMatchObject({ active: true, groupId: 7 })
  expect(peer).toMatchObject({ active: false, groupId: 11, index: 1 })
  expect(badge()).toBe("ON")
  await kernel.detach(authorized, "stopped")
  expect(effects).toEqual([
    ["group", { tabIds: [1], createProperties: { windowId: 2 } }], ["mark", 7], ["attach", 1], ["detach", 1], ["ungroup", 1],
  ])
  expect(tab).toMatchObject({ active: true, groupId: -1 })
  expect(peer).toMatchObject({ active: false, groupId: 11, index: 1 })
  expect(badge()).toBe("")
})

const approvedProfileURL = "https://example.test/form?scope=one#start"

test.each([
  ["query", "https://example.test/form?scope=two#start"],
  ["fragment", "https://example.test/form?scope=one#other"],
  ["pathname", "https://example.test/other?scope=one#start"],
])("paired profile rejects an unapproved %s without dispatching a browser command", async (_part, url) => {
  const { kernel, tab, commands } = profileKernel(approvedProfileURL)
  const target = await kernel.attach({ ...tab }, { windowId: 2, grouping: "move" }, () => {})
  try {
    const count = commands.length
    let dispatched = false
    expect(await kernel.perform(target, { platform: "chrome", type: "navigate", url }, () => {}, () => { dispatched = true }))
      .toEqual({ refusal: "policy" })
    expect(dispatched).toBe(false)
    expect(commands).toHaveLength(count)
  } finally {
    await kernel.detach(target, "stopped")
  }
})

test("paired profile reloads only its exact approved URL and invalidates the previous observation", async () => {
  const f = profileKernel(approvedProfileURL)
  const controller = createChromeController(f.kernel, { now: () => 500, revoked: () => {} })
  const challenge = await pending({ controller })
  expect(challenge.target).not.toHaveProperty("url")
  const attached = await controller.attach({ target: challenge.target,
    proof: controller.approve({ ...challenge.request, grouping: "move" }, selection) })
  try {
    const observed = await controller.observe(attached)
    expect(observed).toEqual({ revision: 2, pathname: "/form", elements: [] })
    f.tab.active = false
    f.peer.active = true
    const call = { ...attached, revision: observed.revision }
    const navigate = () => controller.perform({ ...call, callID: crypto.randomUUID(),
      action: { platform: "chrome", type: "navigate", url: approvedProfileURL } })
    expect(await navigate()).toEqual({ outcome: "applied" })
    expect(f.navigations).toEqual([approvedProfileURL])
    await rejectsWith(navigate(), "stale")
    expect(f.navigations).toEqual([approvedProfileURL])
    expect(await controller.observe(call)).toEqual({ revision: 3, pathname: "/form", elements: [] })
  } finally {
    await controller.detach(attached)
  }
})

function windowKernel(options = {}) {
  const active = options.active ?? 3
  const tabs = new Map([
    [1, { ...page, id: 1, index: 0, active: active === 1 }],
    [2, { ...page, id: 2, index: 1, active: active === 2, url: "https://example.test/form" }],
    [3, { ...page, id: 3, index: 2, active: active === 3, groupId: 11 }],
  ])
  const groups = new Map([[11, { id: 11, windowId: 2, title: "Mine", color: "blue", collapsed: false }]])
  const effects = []
  const commands = []
  const icons = new Map()
  const api = {
    windows: { update: async (...args) => { effects.push(["windows.update", ...args]) },
      getLastFocused: async () => ({ id: 2, type: "normal", incognito: false }) },
    tabs: {
      create: async (params) => {
        effects.push(["create", params])
        const tab = { ...params, id: 4, groupId: -1, index: 3 }
        tabs.set(tab.id, tab)
        return { ...tab }
      },
      update: async (...args) => { effects.push(["tabs.update", ...args]) },
      highlight: async (...args) => { effects.push(["tabs.highlight", ...args]) },
      get: async (id) => ({ ...tabs.get(id) }),
      query: async (filter) => [...tabs.values()].filter((tab) => (filter.groupId === undefined || tab.groupId === filter.groupId) &&
        (filter.windowId === undefined || tab.windowId === filter.windowId) && (filter.active === undefined || tab.active === filter.active))
        .map((tab) => ({ ...tab })),
      group: async (options) => {
        effects.push(["group", options])
        const id = options.groupId ?? 7
        if (!groups.has(id)) groups.set(id, { id, windowId: 2, title: "", color: "grey", collapsed: false })
        for (const tabId of options.tabIds) tabs.get(tabId).groupId = id
        return id
      },
      ungroup: async (id) => {
        effects.push(["ungroup", id])
        if (options.ungroupFails) throw new Error("Tabs cannot be edited right now")
        const group = tabs.get(id).groupId
        tabs.get(id).groupId = -1
        if (![...tabs.values()].some((tab) => tab.groupId === group)) groups.delete(group)
      },
      remove: async (id) => { effects.push(["remove", id]) },
    },
    tabGroups: {
      get: async (id) => {
        if (!groups.has(id)) throw new Error("No group")
        return { ...groups.get(id) }
      },
      update: async (id, state) => { effects.push(["name group", id]); groups.set(id, { ...groups.get(id), ...state }) },
    },
    debugger: {
      attach: async () => {},
      detach: async () => { commands.push("debugger.detach") },
      sendCommand: async ({ tabId }, method, params) => {
        commands.push(method === "Runtime.callFunctionOn" ? `${method}:${params.arguments?.[0]?.value?.operation}` : method)
        options.onCommand?.(method, params, tabs)
        const input = params.arguments?.[0]?.value
        if (method === "Runtime.callFunctionOn" && options.browser && ["observe", "click", "fill"].includes(input?.operation))
          return { result: { value: options.browser.operate(input, params.functionDeclaration) } }
        if (method === "Page.getFrameTree") return { frameTree: { frame: { id: `top-${tabId}`, loaderId: tabs.get(tabId).loaderId ?? "document", url: tabs.get(tabId).url,
          securityOrigin: options.securityOrigin ?? "https://example.test" }, childFrames: options.childFrames } }
        if (method === "Page.navigate") {
          const loaderId = "reloaded"
          tabs.get(tabId).url = params.url
          tabs.get(tabId).loaderId = loaderId
          const event = api.debugger.onEvent?.listener
          const payload = { name: "DOMContentLoaded", loaderId }
          if (event) event({ tabId }, "Page.lifecycleEvent", payload)
          else kernel.nativeEvent({ tabId }, "Page.lifecycleEvent", payload)
          return { loaderId }
        }
        if (method === "Page.createIsolatedWorld") return { executionContextId: tabId }
        if (method === "Page.addScriptToEvaluateOnNewDocument") return { identifier: "setup" }
        if (method === "Runtime.evaluate" && !params.replMode) return { result: { type: "function", objectId: "dispose" } }
        if (method === "Runtime.callFunctionOn" && !params.arguments || method === "Runtime.evaluate") return { result: { type: "number", value: 1 } }
        if (method === "Runtime.callFunctionOn" && params.arguments[0].value.operation === "observe")
          return { result: { value: { elements: [{ id: ref, role: "button", label: "Next", editable: false }] } } }
        if (method === "Runtime.callFunctionOn" && params.arguments[0].value.operation === "scroll") return { result: { value: { applied: true } } }
        if (method === "Runtime.callFunctionOn" && params.arguments[0].value.operation === "click") {
          effects.push(["click", tabId])
          if (options.clickOpens === "dialog") kernel.nativeEvent({ tabId: tabId }, "Page.javascriptDialogOpening", { type: "alert" })
          else kernel.nativeEvent({ tabId: tabId }, "Page.fileChooserOpened", { mode: "selectSingle" })
          return new Promise(() => {})
        }
        return { result: { value: { marked: true, available: true, cleared: true, watching: true, shown: true } } }
      },
    },
    action: {
      getBadgeText: async () => "ON",
      setBadgeText: async () => {},
      setBadgeBackgroundColor: async () => {},
      setIcon: async ({ tabId, path }) => { icons.set(tabId, path[16]) },
    },
  }
  const kernel = createChromeKernel(api, options.kernel)
  return { api, kernel, tabs, groups, effects, commands, icons }
}

test.each(["incognito", "redirect", "security origin", "new document", "new child frame", "moved tab", "different group", "discarded"])(
  "Flow rechecks the inactive top frame at dispatch: %s revokes only the changed target", async (change) => {
    const injected = []
    const options = { securityOrigin: "https://labs.google", onCommand(method, params) {
      if (method === "Runtime.callFunctionOn" && params.functionDeclaration !== pageOperation.toString()) injected.push(method)
    } }
    const f = windowKernel(options)
    const revoked = []
    f.controller = createChromeController(f.kernel, { revoked: (reason) => revoked.push(reason) })
    const input = await freshFlow(f, await flowGrant(f))
    try {
      const tab = f.tabs.get(4)
      expect(tab).toMatchObject({ url: flowEntry, active: false })
      const prior = injected.length
      if (change === "incognito") tab.incognito = true
      if (change === "redirect") tab.url = "https://example.test/fx/tools/flow"
      if (change === "security origin") options.securityOrigin = "https://example.test"
      if (change === "new document") tab.loaderId = "new-document"
      if (change === "new child frame") options.childFrames = [{ frame: { id: "unrelated" } }]
      if (change === "moved tab") tab.windowId = 8
      if (change === "different group") tab.groupId = 11
      if (change === "discarded") tab.discarded = true
      await rejectsWith(f.controller.flow(input), "stale")
      expect(f.controller.lease(input.leaseID)).toBeUndefined()
      await rejectsWith(f.controller.flow(input), "ownership")
      expect(revoked).toEqual([{ leaseID: input.leaseID, epoch: input.epoch, reason: "changed" }])
      expect(injected.length).toBe(prior)
      expect(f.effects.filter(([method]) => ["click", "tabs.update", "windows.update", "tabs.highlight"].includes(method))).toEqual([])
    } finally {
      await f.controller.detach(input)
    }
  })

const originalURL = "https://labs.google/original.mp4?asset=synthetic-test"
const chromeID = 87
const fileName = `YCoding/${transferID}.mp4`
const originalBytes = 20 * 1024 * 1024 + 1
const completeFile = { id: chromeID, state: "complete", filename: `/fixture/Downloads/${fileName}`, exists: true,
  mime: "video/mp4", url: originalURL, finalUrl: originalURL, bytesReceived: originalBytes, totalBytes: originalBytes,
  fileSize: originalBytes, danger: "safe", incognito: false, paused: false }

async function downloadGrant(results, href = originalURL) {
  const f = windowKernel({ securityOrigin: "https://labs.google" })
  const calls = []
  const operations = []
  const violations = []
  const send = f.api.debugger.sendCommand
  f.api.debugger.sendCommand = async (target, method, params) => {
    if (method !== "Runtime.callFunctionOn" || params.functionDeclaration !== flowPage.toString()) return send(target, method, params)
    const input = params.arguments[0].value
    const request = input.flow
    if (target.tabId !== 4 || target.sessionId || params.executionContextId !== 4 || input.origin !== "https://labs.google" ||
      input.pathname !== `/fx/tools/flow/project/${ref}` || request.jobID !== flowJob) violations.push([target, input.pathname, request.kind])
    operations.push(request.kind)
    const answer = { prepare: { state: "ready", ...project }, track: { state: "complete", item },
      download: { state: "original", href }, downloadStatus: { state: "checking" } }[request.kind]
    if (!answer) throw new Error("unexpected injected operation")
    return { result: { value: answer } }
  }
  f.api.permissions = {
    contains: async (query) => {
      expect(query).toEqual({ permissions: ["downloads"] })
      return true
    },
  }
  f.api.downloads = {
    download: async (options) => { calls.push(["download", options]); return chromeID },
    search: async (query) => { calls.push(["search", query]); return results.shift() },
    cancel: async (id) => { calls.push(["cancel", id]) },
  }
  f.controller = createChromeController(f.kernel, { revoked: () => {} })
  const lease = await flowGrant(f, `${flowEntry}/project/${ref}`)
  try {
    const resume = await freshFlow(f, lease, { ...prepare, ...project, resume: true })
    expect(await f.controller.flow(resume)).toEqual({ state: "ready", ...project })
    const track = await freshFlow(f, resume, { jobID: flowJob, kind: "track", ...project, item })
    expect(await f.controller.flow(track)).toEqual({ state: "complete", item })
    expect(calls).toEqual([])
    const request = await freshFlow(f, track, original)
    return { ...f, request, calls, operations, violations }
  } catch (error) {
    await f.controller.detach(lease)
    throw error
  }
}

const downloadCall = ["download", { url: originalURL, filename: fileName, saveAs: false, conflictAction: "uniquify" }]
const searchCall = ["search", { id: chromeID }]

test("Flow download starts once and only a complete, exact Chrome ID returns the original byte count", async () => {
  const f = await downloadGrant([[{ ...completeFile, state: "in_progress", bytesReceived: 100, fileSize: -1 }], [completeFile]])
  try {
    expect(await f.controller.flow(f.request)).toEqual({ state: "downloading" })
    await rejectsWith(f.controller.flow(f.request), "stale")
    expect(f.calls).toEqual([downloadCall])
    const status = await freshFlow(f, f.request, downloadStatus)
    expect(await f.controller.flow(status)).toEqual({ state: "downloading" })
    expect(await f.controller.flow(await freshFlow(f, status, downloadStatus))).toEqual({ state: "downloaded", transferID, bytes: originalBytes })
    expect(f.operations).toEqual(["prepare", "track", "download", "downloadStatus", "downloadStatus"])
    expect(f.violations).toEqual([])
  } finally {
    await f.controller.detach(f.request)
  }
  expect(f.calls).toEqual([downloadCall, searchCall, searchCall])
})

test("Flow refuses non-HTTPS, cross-site, credentialed or ambiguous original links without any downloads access", async () => {
  for (const href of ["https://example.test/original.mp4", "https://labs.google.example.test/original.mp4", "http://labs.google/original.mp4",
    "https://guest@labs.google/original.mp4", "blob:https://labs.google/uuid", "file:///Downloads/original.mp4", "data:video/mp4;base64,AAAA"]) {
    const f = await downloadGrant([], href)
    try {
      expect(await f.controller.flow(f.request), href).toEqual({ state: "failed", code: "download" })
    } finally {
      await f.controller.detach(f.request)
    }
    expect(f.calls).toEqual([])
    expect(f.violations).toEqual([])
  }
})

test("Flow Stop cancels only its in-flight Chrome download and cannot inspect it after the lease ends", async () => {
  const f = await downloadGrant([])
  try {
    expect(await f.controller.flow(f.request)).toEqual({ state: "downloading" })
    await f.controller.block(f.request)
    await rejectsWith(f.controller.flow({ ...f.request, flow: downloadStatus }), "ownership")
  } finally {
    await f.controller.detach(f.request)
  }
  expect(f.calls).toEqual([downloadCall, ["cancel", chromeID]])
  expect(f.violations).toEqual([])
})

test.each([
  ["foreign Chrome ID", { id: chromeID + 1 }],
  ["unrelated file", { filename: "/fixture/Downloads/other.mp4" }],
  ["collision suffix", { filename: `/fixture/Downloads/YCoding/${transferID} (1).mp4` }],
  ["missing file", { exists: false }],
  ["unconfirmed final URL", { finalUrl: "" }],
  ["incognito download", { incognito: true }],
  ["pending safety check", { danger: "asyncScanning" }],
  ["paused download", { paused: true }],
  ["HTTP response", { mime: "text/html" }],
  ["different signed link", { url: `${originalURL}1` }],
  ["cross-origin redirect", { finalUrl: "https://example.test/original.mp4" }],
  ["same-origin redirect", { finalUrl: "https://labs.google/unrelated.mp4" }],
  ["truncated file", { fileSize: originalBytes - 1 }],
  ["unfinished bytes", { bytesReceived: originalBytes - 1 }],
  ["empty file", { fileSize: 0, bytesReceived: 0, totalBytes: 0 }],
  ["larger than 128 MiB", { fileSize: 134_217_729, bytesReceived: 134_217_729, totalBytes: 134_217_729 }],
  ["interruption", { state: "interrupted", error: "NETWORK_FAILED" }],
])("Flow refuses download completion for %s and never scans for an alternative", async (reason, change) => {
  const f = await downloadGrant([[{ ...completeFile, ...change }]])
  try {
    expect(await f.controller.flow(f.request)).toEqual({ state: "downloading" })
    const status = await freshFlow(f, f.request, downloadStatus)
    expect(await f.controller.flow(status)).toEqual({ state: "failed", code: reason === "interruption" ? "interrupted" : "download" })
    await rejectsWith(f.controller.flow(await freshFlow(f, status, downloadStatus)), "stale")
    expect(f.operations).toEqual(["prepare", "track", "download", "downloadStatus"])
    expect(f.violations).toEqual([])
  } finally {
    await f.controller.detach(f.request)
  }
  expect(f.calls).toEqual(reason === "foreign Chrome ID" ? [downloadCall, searchCall, ["cancel", chromeID]] : [downloadCall, searchCall])
})

test("Flow cancels only the reserved ID after a missing, multi-row or oversized in-progress record", async () => {
  for (const records of [[], [completeFile, { ...completeFile, id: chromeID + 1 }],
    [{ ...completeFile, state: "in_progress", totalBytes: 134_217_729 }]]) {
    const f = await downloadGrant([records])
    try {
      expect(await f.controller.flow(f.request)).toEqual({ state: "downloading" })
      expect(await f.controller.flow(await freshFlow(f, f.request, downloadStatus))).toEqual({ state: "failed", code: "download" })
    } finally {
      await f.controller.detach(f.request)
    }
    expect(f.calls).toEqual([downloadCall, searchCall, ["cancel", chromeID]])
  }
})

test("Flow cancels the exact ID if Chrome only returns it after Stop, without a lookup or retry", async () => {
  const f = await downloadGrant([])
  const started = Promise.withResolvers()
  const finish = Promise.withResolvers()
  f.api.downloads.download = (options) => {
    f.calls.push(["download", options])
    started.resolve()
    return finish.promise
  }
  const pending = f.controller.flow(f.request)
  try {
    await Promise.race([started.promise, pending.then(() => { throw new Error("download never reached Chrome") })])
    const stop = f.controller.block(f.request)
    await rejectsWith(f.controller.flow(f.request), "ownership")
    finish.resolve(chromeID)
    await stop
    await rejectsWith(pending, "stopped")
  } finally {
    finish.resolve(chromeID)
    await Promise.allSettled([pending, f.controller.detach(f.request)])
  }
  expect(f.calls).toEqual([downloadCall, ["cancel", chromeID]])
})

async function packagedChrome(options, check) {
  const root = await mkdtemp(join(tmpdir(), "interaction-consent-"))
  const { api, tabs, effects, commands } = windowKernel({ active: 1, browser: options.browser, securityOrigin: options.securityOrigin })
  if (options.downloads) api.downloads = options.downloads
  const event = () => ({ addListener(listener) { this.listener = listener } })
  let downloadsPermitted = options.downloadsGranted === true
  const permissionRequests = []
  if (options.permissions !== false) {
    api.permissions = {
      onAdded: event(),
      onRemoved: event(),
      contains: async (query) => {
        expect(query).toEqual({ permissions: ["downloads"] })
        return downloadsPermitted
      },
      request: async (query) => {
        permissionRequests.push(query)
        return downloadsPermitted
      },
    }
  }
  const profileID = "p".repeat(43)
  const credential = "c".repeat(43)
  const stored = {}
  const sockets = []
  const tick = () => new Promise((resolve) => setImmediate(resolve))
  const extension = "chrome-extension://fixture/"
  const service = { address: "http://127.0.0.1:42188", channel: "latest" }
  if (options.paired) stored.connection = { address: service.address, profileID, credential }
  if (options.routine) stored.connection.routine = options.routine
  api.storage = { local: { get: async (key) => ({ [key]: structuredClone(stored[key]) }),
    set: async (data) => Object.assign(stored, structuredClone(data)), remove: async (key) => Reflect.deleteProperty(stored, key) } }
  api.alarms = { onAlarm: event(), create() {}, clear() {}, get() {} }
  api.runtime = { id: "fixture", onMessage: event(), onStartup: event(), onInstalled: event(), getURL: (path) => extension + path,
    async sendNativeMessage(host, input) {
      expect(host).toBe("com.ycoding.extension")
      if (input.method === "profile.connect") return { ...service, profileID }
      expect(input).toEqual({ method: "service.address" })
      return service
    },
    sendMessage: (message) => new Promise((resolve) => api.runtime.onMessage.listener(message, { id: "fixture", url: extension + "popup.html" }, resolve)),
  }
  api.windows.getCurrent = async () => ({ id: 2 })
  api.windows.getLastFocused = async (options) => {
    expect(options).toEqual({ windowTypes: ["normal"] })
    return { id: 2, type: "normal", incognito: false }
  }
  for (const key of ["onActivated", "onUpdated", "onCreated", "onRemoved", "onMoved", "onDetached", "onAttached", "onReplaced"]) api.tabs[key] = event()
  Object.assign(api.debugger, { onEvent: event(), onDetach: event() })
  Object.assign(api.tabGroups, { onUpdated: event(), onRemoved: event() })
  class Socket extends EventTarget {
    static OPEN = 1
    readyState = 1
    sent = []
    constructor(url) {
      super()
      expect(url.href).toBe("ws://127.0.0.1:42188/api/interaction/chrome/connect")
      sockets.push(this)
    }
    send(text) { this.sent.push(JSON.parse(text)) }
    receive(frame) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(frame) })) }
    close(code = 1006) {
      this.readyState = 3
      this.dispatchEvent(Object.assign(new Event("close"), { code }))
    }
  }
  const socket = () => sockets.at(-1)
  const request = (mode, routineAllowed = true) => ({ candidateID: crypto.randomUUID(), sessionID: "session-a", purpose: "attach", expiresAt: Date.now() + 60000,
    ...(routineAllowed ? { routineAllowed: true } : {}),
    selection: { platform: "chrome", mode, ...(mode === "owned" ? { url: page.url } : {}) } })
  const rpc = async (op, input) => {
    const id = crypto.randomUUID()
    socket().receive({ type: "request", op, id, input, deadline: Date.now() + 8000 })
    await tick()
    return socket().sent.find((frame) => frame.id === id)
  }
  const inventory = async (input, approved) => {
    const start = socket().sent.length
    socket().receive({ type: "pending", input })
    const response = await rpc("inventory", input)
    const replies = socket().sent.slice(start)
    expect(replies.map((item) => item.type)).toEqual(approved ? ["result", "approved"] : ["result"])
    if (!approved) {
      socket().receive({ type: "cancel", input })
      return undefined
    }
    const proof = replies[1].proof
    expect(proof).toMatchObject({ sessionID: input.sessionID, candidateID: input.candidateID, targetID: response.result[0].id })
    return { proof, target: response.result[0] }
  }
  const reconnect = async (close = true) => {
    if (close) socket().close()
    api.alarms.onAlarm.listener({ name: "ycoding-reconnect" })
    await tick()
    socket().dispatchEvent(new Event("open"))
    expect(socket().sent).toEqual([{ type: "authenticate", version: 3, profileID, credential, extensionID: "fixture" }])
    socket().receive({ type: "authenticated", version: 2 })
    await tick()
  }
  try {
    const dir = await copyChromeExtension(root)
    const text = (name) => Bun.file(join(dir, name)).text()
    runInNewContext(await text("service-worker.js"), { chrome: api, WebSocket: Socket, navigator: { userAgent: "Chrome/153" },
      URL, crypto, TextEncoder, setInterval, clearInterval, setTimeout, clearTimeout, AbortController })
    await tick()
    const node = () => ({ children: [], dataset: {}, textContent: "", addEventListener(type, fn) { this[type] = fn },
      append(...items) { this.children.push(...items) }, replaceChildren(...items) { this.children = items } })
    const nodes = new Map(Array.from((await text("popup.html")).matchAll(/id="([^"]+)"/g), (match) => [`#${match[1]}`, node()]))
    const popup = { chrome: api, document: { querySelector: (key) => nodes.get(key), createElement: node }, setInterval(fn) { popup.poll = fn } }
    runInNewContext(await text("popup.js"), popup)
    await tick()
    const click = async (key) => {
      popup.poll()
      await tick()
      expect(nodes.get(key).hidden).toBe(false)
      nodes.get(key).click({ isTrusted: true })
      await tick()
    }
    await check({ api, tabs, effects, commands, stored, sockets, socket, request, rpc, inventory, reconnect, click, tick,
      service, profileID, credential, permissionRequests, setDownloadsPermitted: (value) => { downloadsPermitted = value } })
  } finally {
    socket()?.close(4401)
    await tick()
    await rm(root, { recursive: true, force: true })
  }
}

test.each(["download", "search", "cancel", "complete", "permission"])("packaged Flow handshake requires optional downloads permission and all scoped download methods: %s", async (feature) => {
  const attempts = []
  const downloads = Object.fromEntries(["download", "search", "cancel"].filter((method) => method !== feature)
    .map((method) => [method, (...args) => { attempts.push([method, args]); throw new Error("unexpected download API call") }]))
  await packagedChrome({ downloads, downloadsGranted: feature !== "permission" }, async ({ socket, click, profileID, credential, tick, rpc, effects, permissionRequests }) => {
    await click("#connect")
    socket().dispatchEvent(new Event("open"))
    const capability = feature === "complete" ? { flowVersion: 1 } : {}
    expect(socket().sent).toEqual([{ type: "enroll", version: 3, profileID, profileLabel: "Chrome 153", ...capability }])
    socket().receive({ type: "authenticated", version: feature === "complete" ? 2 : 3, credential })
    await tick()
    const response = await rpc("flow", { sessionID: "session-a", leaseID: crypto.randomUUID(), epoch: 1, revision: 2, flow: prepare })
    expect(response).toEqual({ type: "error", id: expect.any(String), code: "unsupported" })
    expect(attempts).toEqual([])
    expect(permissionRequests).toEqual([])
    expect(effects).toEqual([])
  })
})

test("packaged Flow omits flowVersion until optional downloads is granted, reconnects when granted, and disables Flow on revoke", async () => {
  const attempts = []
  const downloads = {
    download: async (...args) => { attempts.push(["download", args]); throw new Error("unexpected download") },
    search: async (...args) => { attempts.push(["search", args]); return [] },
    cancel: async (...args) => { attempts.push(["cancel", args]) },
  }
  await packagedChrome({ paired: true, downloads, downloadsGranted: false, securityOrigin: new URL(flowEntry).origin },
    async ({ api, socket, sockets, profileID, credential, tick, inventory, request, rpc, permissionRequests, setDownloadsPermitted }) => {
      api.runtime.onStartup.listener()
      await tick()
      socket().dispatchEvent(new Event("open"))
      expect(socket().sent).toEqual([{ type: "authenticate", version: 3, profileID, credential, extensionID: "fixture" }])
      socket().receive({ type: "authenticated", version: 3 })
      await tick()
      expect(await api.runtime.sendMessage({ type: "status", windowId: 2 })).toMatchObject({ ok: true, downloadsGranted: false })
      expect(await rpc("flow", { sessionID: "session-a", leaseID: crypto.randomUUID(), epoch: 1, revision: 2, flow: prepare }))
        .toEqual({ type: "error", id: expect.any(String), code: "unsupported" })
      expect(permissionRequests).toEqual([])

      setDownloadsPermitted(true)
      api.permissions.onAdded.listener({ permissions: ["downloads"] })
      await tick()
      await tick()
      expect(sockets).toHaveLength(2)
      socket().dispatchEvent(new Event("open"))
      expect(socket().sent).toEqual([{ type: "authenticate", version: 3, profileID, credential, extensionID: "fixture", flowVersion: 1 }])
      socket().receive({ type: "authenticated", version: 3 })
      await tick()
      expect(await api.runtime.sendMessage({ type: "status", windowId: 2 })).toMatchObject({ ok: true, downloadsGranted: true })

      const offer = request("owned")
      offer.selection.url = flowEntry
      const approved = await inventory(offer, true)
      const lease = (await rpc("attach", approved)).result
      const observed = await rpc("observe", { ...lease, flowJobID: flowJob })
      expect(observed.result).toEqual({ pathname: "/fx/tools/flow", revision: 2, elements: [] })

      setDownloadsPermitted(false)
      api.permissions.onRemoved.listener({ permissions: ["downloads"] })
      await tick()
      expect(await api.runtime.sendMessage({ type: "status", windowId: 2 })).toMatchObject({ ok: true, downloadsGranted: false })
      expect(await rpc("flow", { ...lease, revision: 2, flow: prepare }))
        .toEqual({ type: "error", id: expect.any(String), code: "unsupported" })
      expect(attempts).toEqual([])
      expect(permissionRequests).toEqual([])
    })
})

test("Flow rejects download and downloadStatus just in time when optional downloads permission is revoked", async () => {
  const first = await downloadGrant([completeFile])
  try {
    first.api.permissions = { contains: async () => false }
    expect(await first.controller.flow(first.request)).toEqual({ state: "failed", code: "download" })
    expect(first.calls).toEqual([])
  } finally {
    await first.controller.detach(first.request)
  }
  const second = await downloadGrant([completeFile])
  try {
    expect(await second.controller.flow(second.request)).toEqual({ state: "downloading" })
    expect(second.calls).toEqual([downloadCall])
    second.api.permissions = { contains: async () => false }
    expect(await second.controller.flow(await freshFlow(second, second.request, downloadStatus))).toEqual({ state: "failed", code: "download" })
    expect(second.calls).toEqual([downloadCall, ["cancel", chromeID]])
  } finally {
    await second.controller.detach(second.request)
  }
  const third = await downloadGrant([completeFile])
  try {
    expect(await third.controller.flow(third.request)).toEqual({ state: "downloading" })
    expect(third.calls).toEqual([downloadCall])
    third.api.permissions = { contains: async () => false }
    third.api.downloads = undefined
    expect(await third.controller.flow(await freshFlow(third, third.request, downloadStatus))).toEqual({ state: "failed", code: "download" })
    expect(third.calls).toEqual([downloadCall])
  } finally {
    await third.controller.detach(third.request)
  }
})

test("packaged Flow authenticates with capability 1, requires an owned job grant and fences the grant after reconnect", async () => {
  const downloads = { download: async () => { throw new Error("unexpected download") }, search: async () => [], cancel: async () => {} }
  await packagedChrome({ paired: true, downloads, downloadsGranted: true, securityOrigin: new URL(flowEntry).origin },
    async ({ socket, api, profileID, credential, tick, inventory, request, rpc, tabs, effects, commands }) => {
      const authenticate = async () => {
        socket().dispatchEvent(new Event("open"))
        expect(socket().sent).toEqual([{ type: "authenticate", version: 3, profileID, credential, extensionID: "fixture", flowVersion: 1 }])
        socket().receive({ type: "authenticated", version: 3 })
        await tick()
      }
      await authenticate()
      const offer = request("owned")
      offer.selection.url = flowEntry
      const approved = await inventory(offer, true)
      const lease = (await rpc("attach", approved)).result
      expect(lease).toMatchObject({ sessionID: offer.sessionID, revision: 1 })
      expect(tabs.get(4)).toMatchObject({ active: false, url: flowEntry })
      const observed = await rpc("observe", { ...lease, flowJobID: flowJob })
      expect(observed.result).toEqual({ pathname: "/fx/tools/flow", revision: 2, elements: [] })
      const input = { ...lease, revision: 2, flow: prepare }
      expect((await rpc("flow", { ...input, sessionID: "session-b" })).code).toBe("ownership")
      expect((await rpc("flow", { ...input, revision: 1 })).code).toBe("stale")
      const invalid = await rpc("flow", { ...input, flow: { ...prepare, url: "https://example.test/private" } })
      expect(invalid).toEqual({ type: "error", id: expect.any(String), code: "invalid" })
      socket().close()
      await tick()
      api.alarms.onAlarm.listener({ name: "ycoding-reconnect" })
      await tick()
      await authenticate()
      expect((await rpc("flow", input)).code).toBe("ownership")
      expect(commands.filter((method) => method === "Page.navigate")).toHaveLength(1)
      expect(effects.filter(([method]) => ["tabs.update", "windows.update", "tabs.highlight", "click"].includes(method))).toEqual([])
    })
})

test("packaged Connect pairs once, then every Session request controls background tabs with zero prompts, including scripts and irreversible confirmations", async () => {
  const submit = { role: "button", label: "Submit", type: "submit", form: {} }
  const browser = observationPage([submit])
  await packagedChrome({ browser }, async ({ api, tabs, effects, stored, socket, request, rpc, inventory, click, tick, service, profileID, credential }) => {
    await click("#connect")
    socket().dispatchEvent(new Event("open"))
    expect(socket().sent).toEqual([{ type: "enroll", version: 3, profileID, profileLabel: "Chrome 153" }])
    socket().receive({ type: "authenticated", version: 3, credential, capabilities: { modes: ["background", "attended", "show_me"], overlay: true } })
    await tick()
    expect(stored.connection).toEqual({ address: service.address, serviceChannel: service.channel, credential, profileID })
    const owned = await inventory(request("owned", false), true)
    const lease = (await rpc("attach", owned)).result
    expect(tabs.get(4)).toMatchObject({ url: page.url, active: false })
    let observed = (await rpc("observe", lease)).result
    expect((await rpc("run", { ...lease, revision: observed.revision, runID: crypto.randomUUID(), mode: "script", source: "return 1", timeoutMs: 1000 })).result)
      .toEqual({ outcome: "completed", logs: [], value: 1 })
    observed = (await rpc("observe", { ...lease, revision: observed.revision })).result
    const action = { platform: "chrome", type: "click", elementID: observed.elements[0].id }
    const call = { ...lease, revision: observed.revision, action }
    expect((await rpc("perform", { ...call, callID: crypto.randomUUID() })).result).toEqual({ outcome: "refused", reason: "confirmation_required" })
    const confirmation = { candidateID: crypto.randomUUID(), sessionID: lease.sessionID, purpose: "confirm", expiresAt: Date.now() + 60_000,
      action, revision: observed.revision, targetID: lease.targetID }
    const confirmed = await inventory(confirmation, true)
    expect((await rpc("perform", { ...call, callID: crypto.randomUUID(), consent: confirmed.proof })).result).toEqual({ outcome: "applied" })
    expect(browser.clicked).toEqual([submit])

    const existing = await inventory(request("tab", false), true)
    const selected = (await rpc("attach", existing)).result
    expect(selected).toMatchObject({ sessionID: "session-a" })
    expect(effects.filter(([name]) => name === "group").at(-1)).toEqual(["group", { groupId: 7, tabIds: [1] }])
    for (const tab of tabs.values()) tab.active = tab.id === 3
    socket().receive({ type: "pending", input: request("tab", false) })
    const grouped = request("tab", false)
    socket().receive({ type: "pending", input: grouped })
    const start = socket().sent.length
    await rpc("inventory", grouped)
    expect(socket().sent.slice(start).map((frame) => frame.type)).toEqual(["result", "rejected"])
    for (const kind of ["approve", "reject", "allowRoutine", "revokeRoutine"])
      expect(await api.runtime.sendMessage({ type: kind, windowId: 2 })).toEqual({ ok: false, code: "invalid" })
    expect(effects.filter(([name]) => ["tabs.update", "windows.update", "tabs.highlight"].includes(name))).toEqual([])
  })
})

test("a stored pairing reconnects by itself when Chrome starts and drops the retired per-scope setting", () =>
  packagedChrome({ paired: true, routine: "owned-v1" }, async ({ api, socket, sockets, stored, request, rpc, inventory, tick, profileID, credential }) => {
    api.runtime.onStartup.listener()
    await tick()
    socket().dispatchEvent(new Event("open"))
    expect(sockets).toHaveLength(1)
    expect(socket().sent).toEqual([{ type: "authenticate", version: 3, profileID, credential, extensionID: "fixture" }])
    socket().receive({ type: "authenticated", version: 3, capabilities: { modes: ["background"], overlay: false } })
    await tick()
    expect(stored.connection.routine).toBeUndefined()
    const owned = await inventory(request("owned", false), true)
    expect((await rpc("attach", owned)).result).toMatchObject({ sessionID: "session-a", revision: 1 })
    socket().close()
    await tick()
    api.alarms.onAlarm.listener({ name: "ycoding-reconnect" })
    await tick()
    expect(sockets).toHaveLength(2)
    socket().dispatchEvent(new Event("open"))
    expect(socket().sent).toEqual([{ type: "authenticate", version: 3, profileID, credential, extensionID: "fixture" }])
  }))

test("packaged owned control opens only an inactive tab; takeover and protected fields pause without replay", async () => {
  const row = { role: "textbox", label: "Lookup", editable: true, attributes: {} }
  const submit = { role: "button", label: "Submit", type: "submit", form: {} }
  const browser = observationPage([row, submit])
  await packagedChrome({ browser }, async ({ api, tabs, effects, commands, click, socket, request, inventory, rpc, credential, tick }) => {
    await click("#connect")
    socket().dispatchEvent(new Event("open"))
    expect(socket().sent.map((frame) => frame.type)).toEqual(["enroll"])
    socket().receive({ type: "authenticated", version: 2, credential })
    await tick()
    const proof = await inventory(request("owned"), true)
    expect(effects).toEqual([])
    const lease = (await rpc("attach", proof)).result
    expect(tabs.get(4)).toMatchObject({ url: page.url, active: false, windowId: 2 })
    expect(effects.filter(([name]) => name === "group")).toEqual([["group", { tabIds: [4], createProperties: { windowId: 2 } }]])
    const select = (id) => {
      for (const tab of tabs.values()) tab.active = tab.id === id
      api.tabs.onActivated.listener({ tabId: id, windowId: 2 })
    }
    for (const [reason, attributes] of [["user_takeover", {}], ["sensitive", { autocomplete: "one-time-code" }], ["captcha", { id: "human-check" }]]) {
      const observed = (await rpc("observe", lease)).result
      lease.revision = observed.revision
      const action = { platform: "chrome", type: "fill", elementID: observed.elements[0].id, text: "fixture" }
      const call = { ...lease, action, callID: crypto.randomUUID() }
      if (reason === "user_takeover") select(4)
      row.attributes = attributes
      expect((await rpc("perform", call)).result).toEqual({ outcome: "paused", reason })
      expect(socket().sent.filter((frame) => frame.type === "paused").at(-1)).toMatchObject({ leaseID: lease.leaseID, reason })
      select(1)
      row.attributes = {}
      expect((await rpc("observe", lease)).code).toBe("paused")
      expect((await rpc("perform", call)).result).toEqual({ outcome: "paused", reason })
      expect(await api.runtime.sendMessage({ type: "resume", ...lease })).toMatchObject({ ok: true, done: true })
      expect((await rpc("perform", { ...call, callID: crypto.randomUUID() })).code).toBe("stale")
    }
    expect(commands.filter((name) => name === "Runtime.callFunctionOn:fill")).toHaveLength(2)
    const fresh = (await rpc("observe", lease)).result
    const action = { platform: "chrome", type: "click", elementID: fresh.elements[1].id }
    const call = { ...lease, revision: fresh.revision, action, callID: crypto.randomUUID() }
    expect((await rpc("perform", call)).result).toEqual({ outcome: "refused", reason: "confirmation_required" })
    const confirmation = { candidateID: crypto.randomUUID(), sessionID: lease.sessionID, purpose: "confirm", expiresAt: Date.now() + 60_000,
      action, revision: fresh.revision, targetID: lease.targetID }
    socket().receive({ type: "pending", input: confirmation })
    await rpc("inventory", confirmation)
    const approvals = () => socket().sent.filter((frame) => frame.type === "approved")
    expect(approvals()).toHaveLength(2)
    expect(browser.clicked).toEqual([])
    const approved = { ...call, callID: crypto.randomUUID(), consent: approvals()[1].proof }
    expect((await rpc("perform", approved)).result).toEqual({ outcome: "applied" })
    expect((await rpc("perform", approved)).code).toBe("stale")
    expect(browser.clicked).toEqual([submit])
    expect(effects.filter(([name]) => ["tabs.update", "windows.update", "tabs.highlight"].includes(name))).toEqual([])
  })
})

test.each(["tab", "owned"])("automatic approval binds the %s target through background dispatch and a second observation", async (mode) => {
  const { kernel, tabs, effects } = windowKernel({ active: 1 })
  const controller = createChromeController(kernel, { revoked: () => {} })
  const request = { candidateID: crypto.randomUUID(), sessionID: "session-a", purpose: "attach", expiresAt: Date.now() + 60_000,
    mode, ...(mode === "owned" ? { url: page.url } : {}) }
  controller.offer(request)
  const targets = await controller.inventory(request)
  const { proof } = await controller.autoProof(request)
  if (mode === "tab") {
    tabs.get(1).active = false
    tabs.get(2).active = true
  }
  const attached = await controller.attach({ target: targets.find((target) => target.id === proof.targetID), proof })
  try {
    const tabId = mode === "owned" ? 4 : 1
    expect(controller.lease(attached.leaseID).tabId).toBe(tabId)
    expect(tabs.get(tabId)).toMatchObject({ active: false, url: page.url })
    const observed = await controller.observe(attached)
    const input = { ...attached, revision: observed.revision }
    expect(await controller.perform({ ...input, callID: crypto.randomUUID(), action: { platform: "chrome", type: "scroll", deltaY: 100 } }))
      .toEqual({ outcome: "applied" })
    expect((await controller.observe(input)).revision).toBe(observed.revision + 1)
    expect(effects.filter(([name]) => ["tabs.update", "windows.update", "tabs.highlight"].includes(name))).toEqual([])
  } finally {
    await controller.detach(attached)
  }
  expect(effects.filter(([name]) => name === "remove")).toEqual(mode === "owned" ? [["remove", 4]] : [])
})

test.each([
  { type: "click", elementID: ref },
  { type: "fill", elementID: ref, text: "sample" },
  { type: "scroll", deltaY: 100 },
  { type: "navigate", url: page.url },
])("selected tab pauses $type without dispatch, then Resume from another tab requires a new observation", async (action) => {
  const { kernel, tabs, effects, commands } = windowKernel({ active: 1 })
  const events = []
  const controller = createChromeController(kernel, { revoked: () => {}, paused: (event) => events.push(event), resumed: (event) => events.push(event) })
  const attached = await grant(controller, "session-a", 1)
  try {
    const observed = await controller.observe(attached)
    expect(observed.elements[0].id).toBe(ref)
    const call = { ...attached, revision: observed.revision, callID: crypto.randomUUID(), action: { platform: "chrome", ...action } }
    const before = commands.length
    expect(await controller.perform(call)).toEqual({ outcome: "paused", reason: "user_takeover" })
    expect(commands.slice(before).filter((method) => !["Page.getFrameTree", "Runtime.callFunctionOn:verify"].includes(method))).toEqual([])
    expect(tabs.get(1).active).toBe(true)
    expect(events).toEqual([{ leaseID: attached.leaseID, epoch: attached.epoch, reason: "user_takeover" }])
    tabs.get(1).active = false
    tabs.get(2).active = true
    expect(controller.localState({ tabId: 2, windowId: 3 }).active).toEqual([])
    const [paused] = controller.localState({ tabId: 2, windowId: 2 }).active
    expect(paused).toMatchObject({ leaseID: attached.leaseID, tabId: 1, label: page.url, paused: "user_takeover" })
    await rejectsWith(controller.observe(call), "paused")
    expect(await controller.resume(paused, true)).toBe(true)
    expect(events.at(-1)).toEqual({ leaseID: attached.leaseID, epoch: attached.epoch })
    await rejectsWith(controller.perform({ ...call, callID: crypto.randomUUID() }), "stale")
    const fresh = await controller.observe(call)
    expect(await controller.perform({ ...call, revision: fresh.revision, callID: crypto.randomUUID(),
      action: { platform: "chrome", type: "scroll", deltaY: 50 } })).toEqual({ outcome: "applied" })
    expect(commands.filter((command) => command === "Runtime.callFunctionOn:scroll")).toHaveLength(1)
    expect(effects.filter(([name]) => ["tabs.update", "windows.update", "tabs.highlight", "click"].includes(name))).toEqual([])
  } finally {
    await controller.detach(attached)
  }
})

test.each(["script", "code"])("selected tab pauses %s before the runner starts", async (mode) => {
  const { kernel, commands, tabs } = windowKernel({ active: 1 })
  const controller = createChromeController(kernel, { revoked: () => {} })
  const attached = await grant(controller, "session-a", 1)
  try {
    const observed = await controller.observe(attached)
    const run = (revision) => controller.run({ ...attached, revision, ...script, mode, source: mode === "code" ? "1" : "return 1", runID: crypto.randomUUID() })
    expect(await run(observed.revision)).toEqual({ outcome: "paused", reason: "user_takeover" })
    expect(commands).not.toContain("Runtime.enable")
    expect(controller.lease(attached.leaseID).paused).toBe("user_takeover")
    tabs.get(1).active = false
    tabs.get(2).active = true
    await controller.resume(attached, true)
    await rejectsWith(run(observed.revision), "stale")
    const fresh = await controller.observe({ ...attached, revision: observed.revision })
    expect(await run(fresh.revision)).toEqual({ outcome: "completed", logs: [], value: 1 })
  } finally {
    await controller.detach(attached)
  }
})

test.each([
  ["click", "Page.setInterceptFileChooserDialog"], ["navigate", "Fetch.enable"], ["script", "Runtime.evaluate"], ["code", "Runtime.evaluate"],
])("selection during %s setup prevents dispatch and leaves the lease resumable", async (operation, selectAt) => {
  const dispatches = []
  const { kernel, tabs, commands } = windowKernel({ onCommand(method, params, tabs) {
    if (method === selectAt) {
      tabs.get(3).active = false
      tabs.get(1).active = true
    }
    if (method === "Page.navigate" || params.awaitPromise && params.objectGroup || params.arguments?.[0]?.value?.operation === "click") dispatches.push(method)
  } })
  const target = await kernel.attach({ ...tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  try {
    if (operation === "script" || operation === "code") {
      expect(await kernel.run(target, { ...script, leaseID: "lease", mode: operation, signal: new AbortController().signal }, () => {}))
        .toEqual({ outcome: "paused", reason: "user_takeover" })
    } else {
      const action = operation === "click" ? { type: "click", elementID: ref } : { type: "navigate", url: page.url }
      expect(await kernel.perform(target, action, () => {}, () => dispatches.push("admitted"))).toEqual({ paused: "user_takeover" })
      if (operation === "navigate") expect(commands).toContain("Fetch.disable")
      if (operation === "click") expect(commands.filter((method) => method === selectAt)).toHaveLength(2)
    }
    expect(dispatches).toEqual([])
    expect(tabs.get(1).active).toBe(true)
    expect(await kernel.verify(target, () => {})).toBe(true)
  } finally {
    await kernel.detach(target, "stopped")
  }
})

test("controlled tabs share one adapter-owned group per window that is ungrouped, never closed, after the last Stop", async () => {
  const { kernel, tabs, groups, effects, icons } = windowKernel()
  await rejectsWith(kernel.snapshot(tabs.get(3), () => {}), "permission")
  const first = await kernel.attach({ ...tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  const second = await kernel.attach({ ...tabs.get(2) }, { windowId: 2, grouping: "move" }, () => {})
  expect(effects).toEqual([
    ["group", { tabIds: [1], createProperties: { windowId: 2 } }], ["name group", 7],
    ["group", { groupId: 7, tabIds: [2] }],
  ])
  expect(groups.get(7)).toMatchObject({ title: "YCoding control", color: "green", collapsed: false })
  expect(await kernel.snapshot(tabs.get(2), () => {})).toEqual({ id: 7 })
  expect([...icons]).toEqual([[1, "icons/active-16.png"], [2, "icons/active-16.png"]])
  await kernel.detach(first, "stopped")
  expect(tabs.get(1).groupId).toBe(-1)
  expect(tabs.get(2).groupId).toBe(7)
  expect(await kernel.verify(second, () => {})).toBe(true)
  await kernel.detach(second, "stopped")
  expect(groups.has(7)).toBe(false)
  expect(groups.get(11)).toMatchObject({ title: "Mine" })
  expect(tabs.get(3).groupId).toBe(11)
  expect(effects.filter(([kind]) => kind === "remove")).toEqual([])
  expect([...icons]).toEqual([[1, "icons/idle-16.png"], [2, "icons/idle-16.png"]])
  const third = await kernel.attach({ ...tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  expect(effects.at(-2)).toEqual(["group", { tabIds: [1], createProperties: { windowId: 2 } }])
  await kernel.detach(third, "stopped")
})

test("a Chrome refusal to ungroup reports failed cleanup and keeps the control group in use", async () => {
  const { kernel, tabs, effects } = windowKernel({ ungroupFails: true })
  const first = await kernel.attach({ ...tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  await rejectsWith(kernel.detach(first, "stopped"), "cleanup")
  expect(tabs.get(1).groupId).toBe(7)
  const second = await kernel.attach({ ...tabs.get(2) }, { windowId: 2, grouping: "move" }, () => {})
  expect(effects.filter(([kind]) => kind === "group").at(-1)).toEqual(["group", { groupId: 7, tabIds: [2] }])
  await rejectsWith(kernel.detach(second, "stopped"), "cleanup")
})

test("a Stop from the popup settles the service's following detach with the same cleanup outcome", async () => {
  const failed = fixture({ detach: async () => { throw Object.assign(new Error("cleanup"), { code: "cleanup" }) } })
  const failing = await lease(failed)
  const local = failed.controller.detach(failing)
  await rejectsWith(failed.controller.detach(failing), "cleanup")
  await rejectsWith(local, "cleanup")
  expect(failed.revoked).toHaveLength(1)
  const f = fixture()
  const attached = await lease(f)
  await f.controller.detach(attached)
  expect(await f.controller.detach(attached)).toBeUndefined()
  await rejectsWith(f.controller.detach({ ...attached, epoch: attached.epoch + 1 }), "ownership")
  await rejectsWith(f.controller.detach({ ...attached, sessionID: "session-b" }), "ownership")
  expect(f.effects.filter(([kind]) => kind === "detach")).toEqual([["detach", 1]])
})

test("a page file chooser during an action pauses instead of waiting or taking focus", async () => {
  const { kernel, tabs } = windowKernel()
  const target = await kernel.attach({ ...tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  const pauses = []
  target.onPause = (reason) => pauses.push(reason)
  expect(await kernel.perform(target, { platform: "chrome", type: "click", elementID: ref }, () => {}, () => {})).toEqual({ paused: "file_chooser" })
  expect(pauses).toEqual(["file_chooser"])
  kernel.nativeEvent({ tabId: 1 }, "Page.javascriptDialogOpening", { type: "alert" })
  expect(pauses).toEqual(["file_chooser", "dialog"])
  await rejectsWith(kernel.resume(target, () => {}), "busy")
  kernel.nativeEvent({ tabId: 1 }, "Page.javascriptDialogClosed", {})
  await kernel.resume(target, () => {})
  await kernel.detach(target, "stopped")
})

test.each(["file_chooser", "dialog"])("an action that needs the user's focus for a %s pauses on its first attempt with no retry or focus command", async (reason) => {
  const { kernel, tabs, effects, commands } = windowKernel({ clickOpens: reason })
  const target = await kernel.attach({ ...tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  const pauses = []
  target.onPause = (pause) => pauses.push(pause)
  const before = commands.length
  const dispatched = []
  expect(await kernel.perform(target, { platform: "chrome", type: "click", elementID: ref }, () => {}, () => dispatched.push(true))).toEqual({ paused: reason })
  const during = commands.slice(before)
  expect(dispatched).toEqual([true])
  expect(pauses).toEqual([reason])
  expect(during.filter((method) => method === "Runtime.callFunctionOn:click")).toHaveLength(1)
  expect(during.filter((method) => /^(?:Emulation|Input)\.|bringToFront|activateTarget/.test(method))).toEqual([])
  expect(effects.filter(([kind]) => ["tabs.update", "windows.update", "tabs.highlight"].includes(kind))).toEqual([])
  expect(effects.filter(([kind]) => kind === "click")).toEqual([["click", 1]])
  if (reason === "dialog") kernel.nativeEvent({ tabId: 1 }, "Page.javascriptDialogClosed", {})
  await kernel.detach(target, "stopped")
  expect(commands.some((method) => method.startsWith("Emulation."))).toBe(false)
})

test("a lease the service paused with only a fence accepts the service's resume and needs a new observation", async () => {
  let dispatches = 0
  const controller = createChromeController({
    list: async () => [{ ...page }], tab: async () => ({ ...page }),
    attach: async (tab) => ({ tabId: tab.id, windowId: tab.windowId }), verify: async () => true,
    observe: async () => ({ pathname: "/form", elements: [{ id: ref, role: "button", label: "Next", editable: false }] }),
    perform: async (_target, _action, fence, dispatched) => { fence(); dispatched(); dispatches++; return {} },
    resume: async () => {}, detach: async () => {},
  }, { now: () => 500, revoked: () => {} })
  const challenge = await pending({ controller })
  const attached = await controller.attach({ target: challenge.target, proof: controller.approve({ ...challenge.request, grouping: "move" }, selection) })
  const observed = await controller.observe(attached)
  controller.fence({ ...attached, intent: 2 })
  expect(await controller.resume(attached)).toBe(true)
  const call = { ...attached, revision: observed.revision, action: { platform: "chrome", type: "click", elementID: ref } }
  await rejectsWith(controller.perform({ ...call, callID: crypto.randomUUID() }), "stale")
  expect(dispatches).toBe(0)
  await rejectsWith(controller.resume(attached, true), "stale")
})

test("a paused lease refuses actions until resumed, and Stop still works while paused", async () => {
  const events = []
  let dispatches = 0
  const controller = createChromeController({
    list: async () => [{ ...page }], tab: async () => ({ ...page }),
    attach: async (tab) => ({ tabId: tab.id, windowId: tab.windowId }), verify: async () => true,
    observe: async () => ({ pathname: "/form", elements: [{ id: ref, role: "button", label: "Next", editable: false }] }),
    perform: async (_target, _action, fence, dispatched) => { fence(); dispatched(); dispatches++; return { paused: "dialog" } },
    preview: async () => ({ status: "withheld" }), resume: async () => {}, detach: async () => {},
    capture: async () => ({ frame: { mimeType: "image/png", base64: "x", width: 1, height: 1 },
      title: "Reset for alice@example.test", url: "https://user:pw@example.test/reset?token=abc123&step=2#private" }),
  }, { now: () => 500, revoked: (event) => events.push(["revoked", event.reason]),
    paused: (event) => events.push(["paused", event.reason]), resumed: () => events.push(["resumed"]) })
  const challenge = await pending({ controller })
  const attached = await controller.attach({ target: challenge.target, proof: controller.approve({ ...challenge.request, grouping: "move" }, selection) })
  const observed = await controller.observe(attached)
  const call = { ...attached, revision: observed.revision, action: { platform: "chrome", type: "click", elementID: ref } }
  expect(await controller.perform({ ...call, callID: crypto.randomUUID() })).toEqual({ outcome: "paused", reason: "dialog" })
  expect(await controller.perform({ ...call, callID: crypto.randomUUID() })).toEqual({ outcome: "paused", reason: "dialog" })
  await rejectsWith(controller.observe(call), "paused")
  expect(dispatches).toBe(1)
  expect(controller.lease(attached.leaseID)).toMatchObject({ paused: "dialog" })
  expect(await controller.capture(attached)).toEqual({ frame: { mimeType: "image/png", base64: "x", width: 1, height: 1 },
    title: "Reset for [redacted]", url: "https://example.test/reset?token=[redacted]&step=2" })
  expect(await controller.resume(attached, true)).toBe(true)
  await rejectsWith(controller.perform({ ...call, callID: crypto.randomUUID() }), "stale")
  expect(controller.takeover(attached)).toBe(true)
  await controller.detach(attached)
  expect(events).toEqual([["paused", "dialog"], ["resumed"], ["paused", "user_takeover"], ["revoked", "stopped"]])
  await rejectsWith(controller.resume(attached), "ownership")
})

test("a script run needs the current revision, consumes it, and Stop or cancelRun aborts only that lease's run", async () => {
  const runs = []
  const f = fixture({ run: (target, request, fence) => {
    fence()
    const settled = Promise.withResolvers()
    runs.push({ target, request, settled })
    request.signal.addEventListener("abort", () => settled.resolve({ result: { outcome: "stopped", logs: [] }, verified: true }))
    return settled.promise
  } })
  const attached = await lease(f)
  const runID = crypto.randomUUID()
  const script = { mode: "code", source: "1 + 1", timeoutMs: 1000 }
  await rejectsWith(f.controller.run({ ...attached, ...script, runID, revision: 2 }), "stale")
  await rejectsWith(f.controller.run({ ...attached, mode: "eval", source: "1", timeoutMs: 1000, runID, revision: 1 }), "invalid")
  await rejectsWith(f.controller.run({ ...attached, ...script, timeoutMs: 60_001, runID, revision: 1 }), "invalid")
  const first = f.controller.run({ ...attached, ...script, runID, revision: 1 })
  await Bun.sleep(0)
  expect(runs.map(({ target, request }) => [target.tabId, request.leaseID, request.mode, request.source, request.timeoutMs]))
    .toEqual([[1, attached.leaseID, "code", "1 + 1", 1000]])
  await rejectsWith(f.controller.run({ ...attached, ...script, runID: crypto.randomUUID(), revision: 1 }), "busy")
  expect(f.controller.cancelRun({ ...attached, runID: crypto.randomUUID() })).toBe(false)
  expect(f.controller.cancelRun({ ...attached, runID })).toBe(true)
  expect(await first).toEqual({ outcome: "stopped", logs: [] })
  await rejectsWith(f.controller.run({ ...attached, ...script, runID: crypto.randomUUID(), revision: 1 }), "stale")
  await rejectsWith(f.controller.perform({ ...attached, callID: crypto.randomUUID(), action: { platform: "chrome", type: "scroll", deltaY: 10 } }), "stale")
  const observed = await f.controller.observe(attached)
  const second = f.controller.run({ ...attached, ...script, runID: crypto.randomUUID(), revision: observed.revision })
  await Bun.sleep(0)
  await f.controller.detach(attached)
  expect(runs[1].request.signal.aborted).toBe(true)
  expect(await second).toEqual({ outcome: "stopped", logs: [] })
  expect(f.revoked).toEqual([{ leaseID: attached.leaseID, epoch: attached.epoch, reason: "stopped" }])
})

test("a run that leaves the approved page returns its result and revokes the lease; a paused lease never dispatches", async () => {
  let verified = false
  let dispatched = 0
  const f = fixture({ run: async () => {
    dispatched++
    return { result: { outcome: "completed", value: 2, logs: [] }, verified }
  } })
  const attached = await lease(f)
  expect(await f.controller.run({ ...attached, mode: "script", source: "return 2", timeoutMs: 1000, runID: crypto.randomUUID(), revision: 1 }))
    .toEqual({ outcome: "completed", value: 2, logs: [] })
  expect(f.revoked).toEqual([{ leaseID: attached.leaseID, epoch: attached.epoch, reason: "target_lost" }])
  expect(f.controller.lease(attached.leaseID)).toBeUndefined()
  verified = true
  const paused = await lease(f)
  f.controller.takeover(paused)
  expect(await f.controller.run({ ...paused, mode: "script", source: "return 2", timeoutMs: 1000, runID: crypto.randomUUID(), revision: 1 }))
    .toEqual({ outcome: "paused", reason: "user_takeover" })
  expect(dispatched).toBe(1)
  await f.controller.detach(paused)
})

test("the kernel runs a script only through the granted tab's debugger session and reports a page dialog pause once", async () => {
  const seen = []
  const gate = Promise.withResolvers()
  const { kernel, tabs } = windowKernel({ kernel: { runScript: async (input, cdp, worlds) => {
    seen.push(["input", input.tabId, input.leaseID, input.mode, input.source, input.timeoutMs, worlds instanceof Map])
    await rejectsWith(cdp.send(2, "Runtime.evaluate", { expression: "1" }), "ownership")
    seen.push(["frame", (await cdp.send(1, "Page.getFrameTree")).frameTree.frame.id])
    const unsubscribe = cdp.onEvent(1, (method) => seen.push(["event", method]))
    cdp.onEvent(2, (method) => seen.push(["other", method]))
    input.signal.addEventListener("abort", () => seen.push(["aborted"]))
    await gate.promise
    unsubscribe()
    return { outcome: "completed", value: 1, logs: [] }
  } } })
  const target = await kernel.attach({ ...tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  const pauses = []
  target.onPause = (reason) => pauses.push(reason)
  const signal = new AbortController().signal
  const request = { leaseID: "lease-1", mode: "code", source: "1", timeoutMs: 500, signal }
  const completed = kernel.run(target, request, () => {})
  while (seen.length < 2) await Bun.sleep(1)
  kernel.nativeEvent({ tabId: 1 }, "Runtime.consoleAPICalled", { executionContextId: 1 })
  kernel.nativeEvent({ tabId: 2 }, "Runtime.consoleAPICalled", { executionContextId: 2 })
  gate.resolve()
  expect(await completed).toEqual({ result: { outcome: "completed", value: 1, logs: [] }, verified: true })
  expect(seen).toEqual([["input", 1, "lease-1", "code", "1", 500, true], ["frame", "top-1"], ["event", "Runtime.consoleAPICalled"]])
  tabs.get(1).url = "https://example.test/elsewhere"
  gate.resolve()
  expect(await kernel.run(target, request, () => {})).toMatchObject({ verified: false })
  const paused = Promise.withResolvers()
  const aborted = []
  const second = windowKernel({ kernel: { runScript: async (input, cdp) => {
    const dialog = Promise.withResolvers()
    cdp.onEvent(input.tabId, (method) => { if (method === "Page.javascriptDialogOpening") dialog.resolve() })
    input.signal.addEventListener("abort", () => aborted.push(true))
    paused.resolve()
    await dialog.promise
    return { outcome: "paused", reason: "dialog" }
  } } })
  const other = await second.kernel.attach({ ...second.tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  other.onPause = (reason) => pauses.push(reason)
  const running = second.kernel.run(other, request, () => {})
  await paused.promise
  second.kernel.nativeEvent({ tabId: 1 }, "Page.javascriptDialogOpening", { type: "alert" })
  expect(await running).toEqual({ outcome: "paused", reason: "dialog" })
  expect(pauses).toEqual(["dialog"])
  expect(aborted).toEqual([])
  second.kernel.nativeEvent({ tabId: 1 }, "Page.javascriptDialogClosed", {})
  await kernel.detach(target, "stopped")
  await second.kernel.detach(other, "stopped")
})

async function grant(controller, sessionID, tabId) {
  const request = { candidateID: crypto.randomUUID(), sessionID, purpose: "attach", expiresAt: Date.now() + 60_000 }
  controller.offer(request)
  for (const target of await controller.inventory(request)) {
    const proof = (() => {
      try {
        return controller.approve({ ...request, targetID: target.id, grouping: "move" }, { tabId, windowId: 2 })
      } catch {
        return undefined
      }
    })()
    if (proof) return controller.attach({ target, proof })
  }
  throw new Error(`No candidate for tab ${tabId}`)
}

const script = { mode: "script", source: "return 1", timeoutMs: 60_000 }
const scriptSends = async () => [...(await Bun.file(new URL("../script.js", import.meta.url)).text()).matchAll(/send\("([A-Za-z]+\.[A-Za-z]+)"/g)]
  .map((match) => match[1])

test("a script run forwards only the CDP methods script.js sends and refuses every other command", async () => {
  expect([...scriptMethods].toSorted()).toEqual(["Page.addScriptToEvaluateOnNewDocument", "Page.createIsolatedWorld", "Page.getFrameTree",
    "Page.removeScriptToEvaluateOnNewDocument", "Runtime.callFunctionOn", "Runtime.disable", "Runtime.enable", "Runtime.evaluate",
    "Runtime.releaseObjectGroup", "Runtime.terminateExecution"])
  const sent = await scriptSends()
  expect(sent.length).toBeGreaterThan(0)
  for (const method of sent) expect(scriptMethods.has(method)).toBe(true)
  const refused = ["Target.setAutoAttach", "Target.setDiscoverTargets", "Target.attachToTarget", "Target.createTarget", "Browser.close",
    "Browser.grantPermissions", "Storage.getCookies", "Storage.clearDataForOrigin", "Network.getCookies", "Network.getAllCookies",
    "Network.enable", "Page.navigate", "Page.captureScreenshot", "Fetch.enable", "DOM.getDocument", "Input.dispatchMouseEvent"]
  const outcomes = []
  const { kernel, tabs, commands } = windowKernel({ kernel: { runScript: async (input, cdp) => {
    for (const method of refused) outcomes.push([method, await cdp.send(input.tabId, method, {}).then(() => "sent", (error) => error.code)])
    for (const method of scriptMethods)
      outcomes.push([method, await cdp.send(input.tabId, method, { arguments: [{ value: {} }] }).then(() => "sent", (error) => error.code)])
    return { outcome: "completed", value: 1, logs: [] }
  } } })
  const target = await kernel.attach({ ...tabs.get(1) }, { windowId: 2, grouping: "move" }, () => {})
  const before = commands.length
  expect(await kernel.run(target, { leaseID: "lease-1", ...script, signal: new AbortController().signal }, () => {}))
    .toEqual({ result: { outcome: "completed", value: 1, logs: [] }, verified: true })
  expect(outcomes).toEqual([...refused.map((method) => [method, "policy"]), ...[...scriptMethods].map((method) => [method, "sent"])])
  const during = commands.slice(before)
  for (const method of refused) expect(during.some((sentMethod) => sentMethod.startsWith(method))).toBe(false)
  await kernel.detach(target, "stopped")
  expect(commands.filter((method) => /^(?:Target|Browser|Storage|Network)\./.test(method))).toEqual([])
})

test("two Sessions' runs receive only their own tab's root-target events and results, and cannot name each other's lease", async () => {
  const gates = new Map()
  const ready = Promise.withResolvers()
  const crossed = []
  const { kernel, commands } = windowKernel({ kernel: { runScript: async (input, cdp) => {
    const seen = []
    const unsubscribe = cdp.onEvent(input.tabId, (method, params) => seen.push(`${method}:${params.executionContextId}`))
    cdp.onEvent(input.tabId === 1 ? 2 : 1, () => crossed.push(input.leaseID))
    crossed.push(...await cdp.send(input.tabId === 1 ? 2 : 1, "Runtime.evaluate", { expression: "1" }).then(() => ["sent"], (error) =>
      error.code === "ownership" ? [] : [error.code]))
    const gate = Promise.withResolvers()
    gates.set(input.tabId, gate)
    if (gates.size === 2) ready.resolve()
    await gate.promise
    unsubscribe()
    return { outcome: "completed", value: { tab: input.tabId, seen }, logs: [] }
  } } })
  const revoked = []
  const controller = createChromeController(kernel, { revoked: (event) => revoked.push(event) })
  const first = await grant(controller, "session-a", 1)
  const second = await grant(controller, "session-b", 2)
  await rejectsWith(controller.run({ ...first, sessionID: "session-b", ...script, runID: crypto.randomUUID(), revision: 1 }), "ownership")
  await rejectsWith(controller.run({ ...second, leaseID: first.leaseID, ...script, runID: crypto.randomUUID(), revision: 1 }), "ownership")
  expect(() => controller.cancelRun({ ...second, leaseID: first.leaseID, runID: crypto.randomUUID() })).toThrow("ownership")
  const running = [first, second].map((grant) => controller.run({ ...grant, ...script, runID: crypto.randomUUID(), revision: grant.revision }))
  await ready.promise
  kernel.nativeEvent({ tabId: 1 }, "Runtime.consoleAPICalled", { executionContextId: 1 })
  kernel.nativeEvent({ tabId: 2 }, "Runtime.consoleAPICalled", { executionContextId: 2 })
  kernel.nativeEvent({ tabId: 1, sessionId: "child-session" }, "Runtime.consoleAPICalled", { executionContextId: 3 })
  kernel.nativeEvent({ tabId: 2, targetId: "popup-target" }, "Runtime.exceptionThrown", { executionContextId: 4 })
  for (const gate of gates.values()) gate.resolve()
  expect(await Promise.all(running)).toEqual([
    { outcome: "completed", value: { tab: 1, seen: ["Runtime.consoleAPICalled:1"] }, logs: [] },
    { outcome: "completed", value: { tab: 2, seen: ["Runtime.consoleAPICalled:2"] }, logs: [] },
  ])
  expect(crossed).toEqual([])
  expect(revoked).toEqual([])
  await controller.detach(first)
  await controller.detach(second)
  expect(commands.filter((method) => /^(?:Target|Browser|Storage|Network)\./.test(method))).toEqual([])
})

test("a script run is refused while its tab has an opener or has opened another tab, without ending control", async () => {
  let started = 0
  const { kernel, tabs } = windowKernel({ kernel: { runScript: async () => {
    started++
    return { outcome: "completed", value: 1, logs: [] }
  } } })
  const controller = createChromeController(kernel, { revoked: () => {} })
  for (const related of [() => { tabs.get(2).openerTabId = 1 }, () => { tabs.get(1).openerTabId = 2 }]) {
    const granted = await grant(controller, "session-a", 1)
    related()
    expect(await controller.run({ ...granted, ...script, runID: crypto.randomUUID(), revision: 1 })).toEqual({ outcome: "refused", reason: "policy" })
    expect(controller.lease(granted.leaseID)).toBeDefined()
    await controller.detach(granted)
    delete tabs.get(1).openerTabId
    delete tabs.get(2).openerTabId
  }
  expect(started).toBe(0)
  const granted = await grant(controller, "session-a", 1)
  expect(await controller.run({ ...granted, ...script, runID: crypto.randomUUID(), revision: 1 })).toEqual({ outcome: "completed", value: 1, logs: [] })
  expect(started).toBe(1)
  await controller.detach(granted)
})

test.each(["stop", "revoke", "debugger detach"])("%s settles a never-ending run at once, terminates and discards it before detaching, and refuses the lease afterwards", async (trigger) => {
  let started = 0
  const begun = Promise.withResolvers()
  const fixture = windowKernel({ kernel: { runScript: (input, cdp, worlds) => {
    started++
    begun.resolve()
    worlds.set(input.leaseID, Promise.resolve({ dispose: () => { fixture.commands.push("dispose") } }))
    return new Promise(() => {})
  } } })
  const revoked = []
  const controller = createChromeController(fixture.kernel, { revoked: (event) => revoked.push(event) })
  const granted = await grant(controller, "session-a", 1)
  const running = controller.run({ ...granted, ...script, runID: crypto.randomUUID(), revision: 1 })
  await begun.promise
  const before = fixture.commands.length
  if (trigger === "revoke") controller.invalidate(1, "changed")
  if (trigger === "debugger detach") {
    fixture.kernel.nativeDetached(1)
    controller.invalidate(1, "target_lost")
  }
  await controller.detach(granted)
  expect(await running).toEqual({ outcome: "stopped", logs: [] })
  const order = fixture.commands.slice(before).filter((method) => ["Runtime.terminateExecution", "dispose", "debugger.detach"].includes(method))
  expect(order).toEqual(trigger === "debugger detach" ? ["dispose"] : ["Runtime.terminateExecution", "dispose", "debugger.detach"])
  expect(revoked).toEqual([{ leaseID: granted.leaseID, epoch: granted.epoch,
    reason: { stop: "stopped", revoke: "changed", "debugger detach": "target_lost" }[trigger] }])
  await rejectsWith(controller.run({ ...granted, ...script, runID: crypto.randomUUID(), revision: 1 }), "ownership")
  await rejectsWith(controller.observe(granted), "ownership")
  await rejectsWith(controller.perform({ ...granted, callID: crypto.randomUUID(), action: { platform: "chrome", type: "scroll", deltaY: 10 } }), "ownership")
  expect(started).toBe(1)
})

test("no extension file sends a Target, Browser, Storage or Network command or enables target auto-attach", async () => {
  const directory = new URL("../", import.meta.url).pathname
  const files = await Array.fromAsync(new Bun.Glob("*.js").scan(directory))
  expect(files).toContain("kernel.js")
  for (const file of files) {
    const source = await Bun.file(`${directory}${file}`).text()
    expect(source).not.toMatch(/\b(?:Target|Browser|Storage|Network)\.(?!prototype\b)[a-z]\w*|setAutoAttach|setDiscoverTargets|autoAttach/)
  }
})

test("a stored link keeps only a valid profile credential and discards anything invalid so the popup returns to not connected", () => {
  const address = "http://127.0.0.1:42188"
  const profileID = "P".repeat(43)
  const credential = "c".repeat(43)
  expect(storedLink(undefined)).toEqual({ link: {}, discarded: false })
  expect(storedLink({ address, profileID, credential })).toEqual({ link: { address, profileID, credential }, discarded: false })
  expect(storedLink({ address, profileID })).toEqual({ link: { address, profileID }, discarded: false })
  expect(storedLink({ address, forget: { profileID, credential } })).toEqual({ link: { address, forget: { profileID, credential } }, discarded: false })
  for (const broken of [{ address, profileID, credential: "short" }, { address, profileID, credential: `${"c".repeat(42)}=` },
    { address, profileID, credential: 43 }]) {
    expect(storedLink(broken)).toEqual({ link: { address, profileID }, discarded: true })
  }
  expect(storedLink({ address, profileID, credential, extra: true })).toEqual({ link: { address, profileID, credential }, discarded: true })
  expect(storedLink({ address, profileID: "x", credential })).toEqual({ link: { address }, discarded: true })
  expect(storedLink({ address: "http://localhost:42188", profileID, credential })).toEqual({ link: { profileID, credential }, discarded: true })
  expect(storedLink({ address, forget: { profileID, credential: "" } })).toEqual({ link: { address }, discarded: true })
  expect(storedLink("corrupt")).toEqual({ link: {}, discarded: true })
  expect(storedLink([credential])).toEqual({ link: {}, discarded: true })
})

test("no extension action path activates a tab, focuses a window, or raises Chrome", async () => {
  for (const file of ["controller.js", "kernel.js", "page.js", "service-worker.js", "script.js",
    "../../apps/core/src/platform/interaction/chrome.rs", "../../apps/core/src/platform/interaction/isolated.rs",
    "../../apps/core/src/platform/interaction/isolated_pipe.rs"]) {
    const source = await Bun.file(new URL(`../${file}`, import.meta.url)).text()
    expect(source).not.toMatch(/tabs\.update|windows\.update|tabs\.highlight|\.focus\(|bringToFront|activateTarget|setFocusEmulationEnabled/)
    expect(source).not.toMatch(/(?:create|update)\([^)]*active:\s*true/)
  }
  const worker = await Bun.file(new URL("../service-worker.js", import.meta.url)).text()
  expect(worker).not.toMatch(/focused:\s*true/)
  expect(worker).toMatch(/async function openPanel[\s\S]*focused: false/)
})

test("selecting the running tab interrupts its script without waiting for the next action", async () => {
  const started = Promise.withResolvers()
  const f = fixture({ run: (_, request) => new Promise((resolve) => {
    request.signal.addEventListener("abort", () => resolve({ result: { outcome: "stopped" }, verified: true }))
    started.resolve(request.signal)
  }) })
  const attached = await lease(f)
  try {
    const run = f.controller.run({ ...attached, ...script, revision: 1, runID: crypto.randomUUID() })
    const signal = await started.promise
    f.controller.activated(2)
    expect(signal.aborted).toBe(false)
    f.controller.activated(1)
    expect(signal.aborted).toBe(true)
    expect(await run).toEqual({ outcome: "paused", reason: "user_takeover" })
  } finally {
    await f.controller.detach(attached)
  }
})

async function grantControl(controller, control) {
  const request = { candidateID: crypto.randomUUID(), sessionID: "session-a", purpose: "attach", expiresAt: Date.now() + 60_000, control }
  controller.offer(request)
  const targets = await controller.inventory(request)
  const { proof } = await controller.autoProof({ ...request, deadline: Date.now() + 8000 })
  const attached = await controller.attach({ target: targets.find((target) => target.id === proof.targetID), proof })
  expect(controller.lease(attached.leaseID)).toMatchObject({ control, tabId: 1 })
  return attached
}

const bindingCall = (kernel, tabId, commands, payload) => {
  const name = commands.bindings.at(-1)
  kernel.nativeEvent({ tabId }, "Runtime.bindingCalled", { name, payload, executionContextId: tabId })
}

function attendedKernel(options = {}) {
  const bindings = []
  const browser = observationPage([{ role: "button", label: "Parallel jobs" }])
  const world = windowKernel({ active: 1, browser, ...options, onCommand(method, params, tabs) {
    if (method === "Runtime.addBinding") bindings.push(params.name)
    options.onCommand?.(method, params, tabs)
  } })
  world.commands.bindings = bindings
  return { ...world, browser }
}

test("an attended grant binds the selected tab of the focused window without a prompt and acts while that tab stays selected", async () => {
  const { kernel, tabs, commands, browser, effects } = attendedKernel()
  const events = []
  const controller = createChromeController(kernel, { revoked: (event) => events.push(["revoked", event.reason]),
    paused: (event) => events.push(["paused", event.reason]) })
  const attached = await grantControl(controller, "attended")
  try {
    expect(commands.bindings).toHaveLength(1)
    expect(commands).toContain("Runtime.callFunctionOn:watch")
    const observed = await controller.observe(attached)
    expect(tabs.get(1).active).toBe(true)
    const call = { ...attached, revision: observed.revision, callID: crypto.randomUUID(),
      action: { platform: "chrome", type: "click", elementID: observed.elements[0].id } }
    expect(await controller.perform(call)).toEqual({ outcome: "applied" })
    expect(browser.clicked).toHaveLength(1)
    expect(events).toEqual([])
    expect(effects.filter(([name]) => ["tabs.update", "windows.update", "tabs.highlight"].includes(name))).toEqual([])
  } finally {
    await controller.detach(attached)
  }
})

test("an attended or Show me offer is refused for owned tabs, confirmations and unknown modes", () => {
  const controller = createChromeController(windowKernel().kernel, { revoked: () => {} })
  const base = { sessionID: "session-a", purpose: "attach", expiresAt: Date.now() + 60_000 }
  for (const input of [{ control: "attended", mode: "owned", url: page.url }, { control: "foreground" }, { control: "background" }, { control: "show" },
    { control: "show_me", purpose: "confirm", targetID: ref, revision: 2, action: { platform: "chrome", type: "click", elementID: ref } }])
    expect(() => controller.offer({ ...base, candidateID: crypto.randomUUID(), ...input })).toThrow("invalid")
})

test("trusted input in an attended tab pauses for takeover before the next input, and Resume needs a fresh observation", async () => {
  const { kernel, commands, browser } = attendedKernel()
  const events = []
  const controller = createChromeController(kernel, { revoked: (event) => events.push(["revoked", event.reason]),
    paused: (event) => events.push(["paused", event.reason]) })
  const attached = await grantControl(controller, "attended")
  try {
    const observed = await controller.observe(attached)
    kernel.nativeEvent({ tabId: 1 }, "Runtime.bindingCalled", { name: "someone-else", payload: "input", executionContextId: 1 })
    expect(events).toEqual([])
    bindingCall(kernel, 1, commands, "input")
    expect(events).toEqual([["paused", "user_takeover"]])
    expect(controller.lease(attached.leaseID)).toMatchObject({ paused: "user_takeover", control: "attended" })
    const call = { ...attached, revision: observed.revision, action: { platform: "chrome", type: "click", elementID: observed.elements[0].id } }
    expect(await controller.perform({ ...call, callID: crypto.randomUUID() })).toEqual({ outcome: "paused", reason: "user_takeover" })
    expect(browser.clicked).toEqual([])
    expect(await controller.resume(attached, true)).toBe(true)
    await rejectsWith(controller.perform({ ...call, callID: crypto.randomUUID() }), "stale")
    const fresh = await controller.observe(call)
    expect(await controller.perform({ ...call, revision: fresh.revision, callID: crypto.randomUUID(),
      action: { ...call.action, elementID: fresh.elements[0].id } })).toEqual({ outcome: "applied" })
    expect(browser.clicked).toHaveLength(1)
  } finally {
    await controller.detach(attached)
  }
})

test("two trusted Escape presses within one second stop attended control; a slower second press only keeps it paused", async () => {
  let clock = Date.now()
  const { kernel, commands } = attendedKernel()
  const events = []
  const controller = createChromeController(kernel, { now: () => clock, revoked: (event) => events.push(["revoked", event.reason]),
    paused: (event) => events.push(["paused", event.reason]) })
  const attached = await grantControl(controller, "attended")
  bindingCall(kernel, 1, commands, "escape")
  clock += 1001
  bindingCall(kernel, 1, commands, "escape")
  expect(controller.lease(attached.leaseID)).toMatchObject({ paused: "user_takeover" })
  clock += 400
  bindingCall(kernel, 1, commands, "escape")
  expect(events).toEqual([["paused", "user_takeover"], ["revoked", "stopped"]])
  expect(controller.lease(attached.leaseID)).toBeUndefined()
  await rejectsWith(controller.observe(attached), "ownership")
})

test("selecting another tab in the window pauses an attended lease; a background lease ignores it", async () => {
  const { kernel } = attendedKernel()
  const events = []
  const controller = createChromeController(kernel, { revoked: () => {}, paused: (event) => events.push([event.leaseID, event.reason]) })
  const attended = await grantControl(controller, "attended")
  try {
    controller.activated(1, 2)
    controller.activated(3, 9)
    expect(events).toEqual([])
    controller.activated(2, 2)
    expect(events).toEqual([[attended.leaseID, "user_takeover"]])
  } finally {
    await controller.detach(attended)
  }
})

test("Show me presents an overlay on the observed control without dispatching and refuses every action and run", async () => {
  const presented = []
  const { kernel, commands, browser } = attendedKernel({ onCommand(method, params) {
    const input = params.arguments?.[0]?.value
    if (method === "Runtime.callFunctionOn" && input?.operation === "present") {
      const { operation, origin, pathname, icon, ...overlay } = input
      presented.push(overlay.kind === undefined ? undefined : overlay)
    }
  } })
  const controller = createChromeController(kernel, { revoked: () => {} })
  const attached = await grantControl(controller, "show_me")
  try {
    const observed = await controller.observe(attached)
    const elementID = observed.elements[0].id
    const present = (overlay, revision = observed.revision) => controller.present({ ...attached, revision, overlay })
    await rejectsWith(present({ kind: "spotlight", elementID: crypto.randomUUID() }), "stale")
    await rejectsWith(present({ kind: "spotlight", elementID }, observed.revision - 1), "stale")
    await rejectsWith(present({ kind: "spotlight", elementID, label: "x".repeat(129) }), "invalid")
    await rejectsWith(present({ kind: "freehand" }), "invalid")
    await rejectsWith(present({ kind: "freehand", points: [{ x: 0.1, y: 0.2 }] }), "invalid")
    await rejectsWith(present({ kind: "freehand", points: [{ x: 0.1, y: 0.2 }, { x: 1.1, y: 0.2 }] }), "invalid")
    await rejectsWith(present({ kind: "freehand", points: [{ x: 0.1, y: 0.2 }, { x: -0.1, y: 0.2 }] }), "invalid")
    await rejectsWith(present({ kind: "freehand", points: [{ x: 0.1, y: 0.2, z: 1 }, { x: 0.5, y: 0.5 }] }), "invalid")
    await rejectsWith(present({ kind: "freehand", points: [{ x: 0.1, y: "0.2" }, { x: 0.5, y: 0.5 }] }), "invalid")
    await rejectsWith(present({ kind: "freehand", points: Array.from({ length: 257 }, () => ({ x: 0.5, y: 0.5 })) }), "invalid")
    await rejectsWith(present({ kind: "pointer", points: [{ x: 0.1, y: 0.2 }, { x: 0.5, y: 0.5 }] }), "invalid")
    await rejectsWith(present({ kind: "spotlight", points: [{ x: 0.1, y: 0.2 }, { x: 0.5, y: 0.5 }] }), "invalid")
    await rejectsWith(present({ kind: "freehand", points: [{ x: 0.1, y: 0.2 }, { x: 0.5, y: 0.5 }], expiresMs: 100 }), "invalid")
    await rejectsWith(present({ kind: "freehand", points: [{ x: 0.1, y: 0.2 }, { x: 0.5, y: 0.5 }], id: "a b" }), "invalid")
    await rejectsWith(present({ kind: "clear", elementID }), "invalid")
    await rejectsWith(present({ kind: "clear", points: [{ x: 0.1, y: 0.2 }, { x: 0.5, y: 0.5 }] }), "invalid")
    await rejectsWith(present({ kind: "freehand", elementID: crypto.randomUUID() }), "stale")
    const two = [{ x: 0.2, y: 0.3 }, { x: 0.6, y: 0.4 }]
    const drawn = [
      { kind: "freehand", points: two, id: "ring-1", expiresMs: 4000 }, { kind: "freehand", elementID }, { kind: "circle", elementID, label: "Set the limit" },
      { kind: "underline", elementID }, { kind: "arrow", elementID }, { kind: "arrow", points: two }, { kind: "rectangle", points: two },
      { kind: "circle", points: two, label: "Set the limit" }, { kind: "underline", points: two }, { kind: "pointer", points: [{ x: 0.2, y: 0.3 }] },
      { kind: "label", label: "Here", points: [{ x: 0.2, y: 0.3 }] }, { kind: "label", label: "Here", elementID }, { kind: "rectangle", elementID, points: two },
    ]
    const seen = presented.length
    for (const overlay of drawn) expect(await present(overlay)).toEqual({ shown: true })
    expect(presented.slice(seen)).toEqual(drawn.map((overlay) => ({ elementID: undefined, label: "", points: undefined, id: undefined, expiresMs: undefined, ...overlay })))
    expect(await present({ kind: "clear", id: "ring-1" })).toEqual({ cleared: true })
    expect(presented.at(-1)).toEqual({ kind: "clear", id: "ring-1" })
    expect(await present({ kind: "clear" })).toEqual({ cleared: true })
    expect(presented.at(-1)).toEqual({ kind: "clear" })
    presented.length = 0
    await rejectsWith(present({ kind: "click", elementID }), "invalid")
    expect(await present({ kind: "spotlight", elementID, label: "Parallel jobs" })).toEqual({ shown: true })
    expect(await present({ kind: "clear" })).toEqual({ cleared: true })
    expect(commands.filter((command) => command === "Runtime.callFunctionOn:present")).toHaveLength(drawn.length + 4)
    const before = commands.length
    expect(await controller.perform({ ...attached, revision: observed.revision, callID: crypto.randomUUID(),
      action: { platform: "chrome", type: "click", elementID } })).toEqual({ outcome: "refused", reason: "policy" })
    expect(await controller.run({ ...attached, revision: observed.revision, ...script, runID: crypto.randomUUID() }))
      .toEqual({ outcome: "refused", reason: "policy" })
    expect(commands.slice(before)).toEqual([])
    expect(browser.clicked).toEqual([])
    expect(await present({ kind: "pointer", elementID })).toEqual({ shown: true })
  } finally {
    await controller.detach(attached)
  }
})

test("a background lease refuses an overlay and pausing an attended lease clears its overlay", async () => {
  const { kernel, commands, tabs } = attendedKernel()
  const controller = createChromeController(kernel, { revoked: () => {} })
  tabs.get(1).active = false
  tabs.get(2).active = true
  const background = await grant(controller, "session-b", 1)
  const observed = await controller.observe(background)
  await rejectsWith(controller.present({ ...background, revision: observed.revision, overlay: { kind: "spotlight", elementID: observed.elements[0].id } }), "unsupported")
  expect(commands.bindings).toEqual([])
  await controller.detach(background)
  tabs.get(1).active = true
  const attended = await grantControl(controller, "attended")
  try {
    const fresh = await controller.observe(attended)
    const overlay = { kind: "rectangle", elementID: fresh.elements[0].id }
    expect(await controller.present({ ...attended, revision: fresh.revision, overlay })).toEqual({ shown: true })
    const before = commands.length
    controller.takeover(attended)
    await Bun.sleep(0)
    expect(commands.slice(before)).toContain("Runtime.callFunctionOn:present")
    await rejectsWith(controller.present({ ...attended, revision: fresh.revision, overlay }), "paused")
  } finally {
    await controller.detach(attended)
  }
})

test("an intent fence raises the revision so an older proposal is refused immediately before dispatch and its confirmation is withdrawn", async () => {
  const gate = Promise.withResolvers()
  const reached = Promise.withResolvers()
  const f = fixture({ perform: async (target, action, fence, dispatched) => {
    reached.resolve()
    await gate.promise
    fence()
    dispatched()
    f.effects.push(["perform", target.tabId, action])
    return {}
  } })
  const attached = await lease(f)
  const observed = await f.controller.observe(attached)
  const call = { ...attached, revision: observed.revision, action: { platform: "chrome", type: "click", elementID: ref } }
  expect(() => f.controller.fence({ ...attached, intent: 0 })).toThrow("invalid")
  f.controller.fence({ ...attached, intent: 2 })
  f.controller.fence({ ...attached, intent: 1 })
  await rejectsWith(f.controller.perform({ ...call, intent: 1, callID: crypto.randomUUID() }), "stale")
  const racing = f.controller.perform({ ...call, intent: 2, callID: crypto.randomUUID() }).catch((error) => error)
  await reached.promise
  f.controller.fence({ ...attached, intent: 3 })
  gate.resolve()
  expect(await racing).toMatchObject({ code: "stale" })
  expect(f.effects.filter(([name]) => name === "perform")).toEqual([])
  const confirmation = { candidateID: crypto.randomUUID(), sessionID: attached.sessionID, purpose: "confirm", expiresAt: 600,
    targetID: attached.targetID, revision: observed.revision, action: { ...call.action, destructive: true } }
  f.controller.offer(confirmation)
  await f.controller.inventory(confirmation)
  f.controller.fence({ ...attached, intent: 4 })
  expect(await f.controller.autoProof(confirmation)).toBeUndefined()
  expect(await f.controller.perform({ ...call, intent: 4, callID: crypto.randomUUID() })).toEqual({ outcome: "applied" })
  await f.controller.detach(attached)
})

test("packaged extension announces protocol 3, routes attended offers, overlays, fences and blocks, and stays background-only against a version 2 runtime", () =>
  packagedChrome({ paired: true, browser: observationPage([{ role: "button", label: "Parallel jobs" }]) },
    async ({ api, socket, sockets, rpc, tick, profileID, credential }) => {
      const connectWith = async (version) => {
        api.alarms.onAlarm.listener({ name: "ycoding-reconnect" })
        await tick()
        socket().dispatchEvent(new Event("open"))
        expect(socket().sent).toEqual([{ type: "authenticate", version: 3, profileID, credential, extensionID: "fixture" }])
        socket().receive({ type: "authenticated", version, ...(version === 3 ? { capabilities: { modes: ["background", "attended", "show_me"], overlay: true } } : {}) })
        await tick()
      }
      const offer = () => ({ candidateID: crypto.randomUUID(), sessionID: "session-a", purpose: "attach", expiresAt: Date.now() + 60_000,
        routineAllowed: true, selection: { platform: "chrome", mode: "tab", control: "attended" } })
      await connectWith(2)
      const old = offer()
      socket().receive({ type: "pending", input: old })
      await tick()
      expect(socket().readyState).toBe(1)
      expect((await rpc("inventory", old)).code).toBe("unsupported")
      socket().close()
      await tick()
      await connectWith(3)
      expect(sockets).toHaveLength(2)
      const attended = offer()
      socket().receive({ type: "pending", input: attended })
      const listed = await rpc("inventory", attended)
      const proof = socket().sent.filter((frame) => frame.type === "approved").at(-1).proof
      expect(listed.result.find((target) => target.id === proof.targetID)).toMatchObject({ kind: "chrome-tab" })
      const lease = (await rpc("attach", { proof, target: listed.result.find((target) => target.id === proof.targetID) })).result
      const observed = (await rpc("observe", lease)).result
      socket().receive({ type: "fence", input: { ...lease, intent: 5 } })
      await tick()
      expect((await rpc("present", { ...lease, revision: observed.revision,
        overlay: { kind: "spotlight", elementID: observed.elements[0].id, label: "Parallel jobs" } })).result).toEqual({ shown: true })
      const click = { ...lease, revision: observed.revision, callID: crypto.randomUUID(),
        action: { platform: "chrome", type: "click", elementID: observed.elements[0].id } }
      expect((await rpc("perform", { ...click, intent: 4 })).code).toBe("stale")
      socket().receive({ type: "block", input: lease })
      await tick()
      expect(socket().sent.filter((frame) => frame.type === "revoked").at(-1)).toMatchObject({ leaseID: lease.leaseID, reason: "stopped" })
      expect((await rpc("perform", { ...click, intent: 5, callID: crypto.randomUUID() })).code).toBe("ownership")
      const bad = { ...offer(), selection: { platform: "chrome", mode: "owned", url: page.url, control: "attended" } }
      socket().receive({ type: "pending", input: bad })
      await tick()
      expect(socket().readyState).toBe(3)
    }))

function verificationPage(rows) {
  const location = new URL(page.url)
  const dispatched = []
  const nodes = []
  const document = { activeElement: null, querySelector: () => null,
    querySelectorAll: (selector) => selector.startsWith("button,") || selector.startsWith("iframe,frame,form,") ? nodes.filter((node) => node.isConnected) : [] }
  document.body = document
  document.activeElement = document
  class Node {
    isConnected = true
    hidden = false
    ownerDocument = document
    constructor(row) {
      this.row = row
      this.tagName = row.editable ? "INPUT" : "BUTTON"
      this.current = row.value ?? ""
    }
    get value() { return this.current }
    getAttribute(name) {
      if (name === "aria-label") return this.label ?? this.row.label
      if (name === "role") return this.row.role
      if (name === "id") return this.row.id ?? null
      if (name === "data-testid") return this.row.testId ?? null
      if (name === "name") return this.row.name ?? null
      return null
    }
    closest() { return null }
    matches(selector) {
      if (selector === "textarea,input,[contenteditable]") return Boolean(this.row.editable)
      if (selector.startsWith("input:not([type])")) return Boolean(this.row.editable)
      return selector.startsWith("button,") && !this.row.editable
    }
    checkVisibility() { return !this.hidden }
    getBoundingClientRect() { return { width: 1, height: 1 } }
    dispatchEvent(event) { if (event.type === "input") this.row.onInput?.(this) }
  }
  class HTMLElement extends Node { click() { dispatched.push(this.row.label); this.row.onClick?.(this) } }
  class HTMLInputElement extends HTMLElement {}
  Object.defineProperty(HTMLInputElement.prototype, "value", {
    get() { return this.current },
    set(text) { dispatched.push(text); this.current = text },
  })
  const add = (row) => {
    const node = row.editable ? new HTMLInputElement(row) : new HTMLElement(row)
    nodes.push(node)
    return node
  }
  for (const row of rows) add(row)
  function Signal(type) { this.type = type }
  let nextID = 0
  const context = {
    location, document, window: { frames: [] }, HTMLElement, HTMLButtonElement: HTMLElement, HTMLInputElement,
    HTMLTextAreaElement: class extends Node {}, InputEvent: Signal, Event: Signal, TextEncoder,
    crypto: { getRandomValues(bytes) { bytes[14] = ++nextID >> 8; bytes[15] = nextID & 255; return bytes } },
  }
  let operate
  return { dispatched, nodes, add, location, operate(input) {
    operate ??= runInNewContext(`(${pageOperation.toString()})`, context)
    return operate({ origin: location.origin, pathname: location.pathname, ...input, isolated: true })
  } }
}

const labelled = (browser, label) => browser.operate({ operation: "observe" }).elements.find((element) => element.label === label)

test("a fill from 4 to 8 verifies the same node locally and never reports field contents", () => {
  const browser = verificationPage([{ role: "textbox", label: "Parallel jobs", editable: true, value: "4" }])
  const field = labelled(browser, "Parallel jobs")
  expect(browser.operate({ operation: "fill", elementID: field.id, text: "8", verify: { callID: ref, value: "8" } })).toEqual({ applied: true })
  const next = browser.operate({ operation: "observe" })
  expect(next.postcondition).toEqual({ callID: ref, outcome: "verified" })
  expect(JSON.stringify(next)).not.toContain("\"8\"")
  expect(next.elements[0].id).not.toBe(field.id)
  expect(browser.operate({ operation: "observe" }).postcondition).toBeUndefined()
  expect(browser.dispatched).toEqual(["8"])
})

test("a field the page resets to 4 is not verified as 8", () => {
  const browser = verificationPage([{ role: "textbox", label: "Parallel jobs", editable: true, value: "4", onInput: (node) => { node.current = "4" } }])
  const field = labelled(browser, "Parallel jobs")
  browser.operate({ operation: "fill", elementID: field.id, text: "8", verify: { callID: ref, value: "8" } })
  expect(browser.operate({ operation: "observe" }).postcondition).toEqual({ callID: ref, outcome: "unverified" })
  expect(browser.dispatched).toEqual(["8"])
})

test.each([
  ["a surviving node with a rotated ID", () => {}, "unverified"],
  ["a hidden node that is still attached", (node) => { node.hidden = true }, "unverified"],
  ["an actual removal", (node) => { node.isConnected = false }, "verified"],
])("absent requires positive removal evidence: %s", (_, effect, outcome) => {
  const browser = verificationPage([{ role: "button", label: "Dismiss", onClick: effect }])
  const button = labelled(browser, "Dismiss")
  expect(browser.operate({ operation: "click", elementID: button.id, verify: { callID: ref, absent: true } })).toEqual({ applied: true })
  expect(browser.operate({ operation: "observe" }).postcondition).toEqual({ callID: ref, outcome })
  expect(browser.dispatched).toEqual(["Dismiss"])
})

test("a removed node replaced by a new node with the same label stays unverified, while a pre-existing duplicate label does not block removal", () => {
  const replaced = verificationPage([{ role: "button", label: "Remove row", onClick: (node) => {
    node.isConnected = false
    replaced.add({ role: "button", label: "Remove row" })
  } }])
  replaced.operate({ operation: "click", elementID: labelled(replaced, "Remove row").id, verify: { callID: ref, absent: true } })
  expect(replaced.operate({ operation: "observe" }).postcondition).toEqual({ callID: ref, outcome: "unverified" })

  const duplicates = verificationPage([
    { role: "button", label: "Remove row", onClick: (node) => { node.isConnected = false } },
    { role: "button", label: "Remove row" },
  ])
  const [first] = duplicates.operate({ operation: "observe" }).elements
  duplicates.operate({ operation: "click", elementID: first.id, verify: { callID: ref, absent: true } })
  expect(duplicates.operate({ operation: "observe" }).postcondition).toEqual({ callID: ref, outcome: "verified" })
  expect(duplicates.dispatched).toEqual(["Remove row"])
})

test("R02: a relabeled removed node replaced with the original label, or replaced under the same id/data-testid/name, stays unverified", () => {
  const relabelled = verificationPage([{ role: "button", label: "Remove row", onClick: (node) => {
    node.label = "Removed"
    node.isConnected = false
    relabelled.add({ role: "button", label: "Remove row" })
  } }])
  relabelled.operate({ operation: "click", elementID: labelled(relabelled, "Remove row").id, verify: { callID: ref, absent: true } })
  expect(relabelled.operate({ operation: "observe" }).postcondition).toEqual({ callID: ref, outcome: "unverified" })

  const sameId = verificationPage([{ role: "button", label: "Delete A", id: "delete-a", onClick: (node) => {
    node.isConnected = false
    sameId.add({ role: "button", id: "delete-a", label: "Undo delete" })
  } }])
  sameId.operate({ operation: "click", elementID: labelled(sameId, "Delete A").id, verify: { callID: ref, absent: true } })
  expect(sameId.operate({ operation: "observe" }).postcondition).toEqual({ callID: ref, outcome: "unverified" })

  const sameTestId = verificationPage([{ role: "button", label: "Delete B", testId: "row-b-del", onClick: (node) => {
    node.isConnected = false
    sameTestId.add({ role: "button", testId: "row-b-del", label: "Restore B" })
  } }])
  sameTestId.operate({ operation: "click", elementID: labelled(sameTestId, "Delete B").id, verify: { callID: ref, absent: true } })
  expect(sameTestId.operate({ operation: "observe" }).postcondition).toEqual({ callID: ref, outcome: "unverified" })
})

test("a node omitted from a truncated observation is not proof of removal", () => {
  const rows = Array.from({ length: 201 }, (_, index) => ({ role: "button", label: `Row ${index}` }))
  rows[0].onClick = () => { browser.nodes.push(browser.nodes.shift()) }
  const browser = verificationPage(rows)
  browser.operate({ operation: "click", elementID: labelled(browser, "Row 0").id, verify: { callID: ref, absent: true } })
  const next = browser.operate({ operation: "observe" })
  expect(next.elements.some((element) => element.label === "Row 0")).toBe(false)
  expect(next.postcondition).toEqual({ callID: ref, outcome: "unverified" })
})

test("a refused or stale action arms no verification and dispatches nothing", () => {
  const browser = verificationPage([{ role: "textbox", label: "Parallel jobs", editable: true, value: "4" }])
  const field = labelled(browser, "Parallel jobs")
  browser.operate({ operation: "observe" })
  expect(browser.operate({ operation: "fill", elementID: field.id, text: "8", verify: { callID: ref, value: "8" } })).toEqual({ refusal: "stale" })
  expect(browser.operate({ operation: "observe" }).postcondition).toBeUndefined()
  expect(browser.dispatched).toEqual([])
})

test("a document change after dispatch leaves the outcome unverified", () => {
  const browser = verificationPage([{ role: "textbox", label: "Parallel jobs", editable: true, value: "4" }])
  const field = labelled(browser, "Parallel jobs")
  browser.operate({ operation: "fill", elementID: field.id, text: "8", verify: { callID: ref, value: "8" } })
  browser.location.href = "https://example.test/form?next"
  expect(browser.operate({ operation: "observe" }).postcondition).toEqual({ callID: ref, outcome: "unverified" })
  expect(browser.dispatched).toEqual(["8"])
})

test("the controller arms verification only for its confirmed call and reports the page outcome once", async () => {
  const browser = verificationPage([{ role: "textbox", label: "Parallel jobs", editable: true, value: "4" }])
  let fail = false
  const f = fixture({
    observe: async (target, fence) => {
      fence()
      const result = browser.operate({ operation: "observe" })
      return { pathname: "/form", elements: result.elements, postcondition: result.postcondition }
    },
    perform: async (target, action, fence, dispatched) => {
      fence()
      dispatched()
      if (fail) throw new Error("debugger detached")
      return browser.operate({ ...action, operation: action.type })
    },
  })
  const attached = await lease(f)
  const observed = await f.controller.observe(attached)
  const field = observed.elements[0].id
  const call = { ...attached, revision: observed.revision, callID: crypto.randomUUID(),
    action: { platform: "chrome", type: "fill", elementID: field, text: "8" }, expect: { elementID: field, value: "8" } }
  await rejectsWith(f.controller.perform({ ...call, expect: { value: 8 } }), "invalid")
  expect(await f.controller.perform(call)).toEqual({ outcome: "applied" })
  const verified = await f.controller.observe({ ...attached, revision: observed.revision })
  expect(verified.postcondition).toBe("verified")
  expect(JSON.stringify(verified)).not.toContain("\"8\"")
  const again = await f.controller.observe({ ...attached, revision: verified.revision })
  expect(again.postcondition).toBeUndefined()
  expect(browser.dispatched).toEqual(["8"])

  fail = true
  const uncertain = { ...call, revision: again.revision, callID: crypto.randomUUID(), action: { ...call.action, elementID: again.elements[0].id }, expect: { value: "9" } }
  expect(await f.controller.perform(uncertain)).toEqual({ outcome: "uncertain" })
  await rejectsWith(f.controller.observe({ ...attached, revision: again.revision }), "ownership")
  expect(browser.dispatched).toEqual(["8"])
})
