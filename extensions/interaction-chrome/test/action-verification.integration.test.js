import { afterAll, beforeAll, expect, test } from "bun:test"
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { copyChromeExtension } from "../../../script/chrome-extension.ts"

const chrome = process.env.YCODING_TEST_ISOLATED_BROWSER_CHROME
const profileID = "p".repeat(43)
const pairedID = "q".repeat(43)
const credential = "c".repeat(43)
const serviceChannel = "attended-fixture"
const verification = `<!doctype html><html><head><title>Verification</title></head><body>
<input aria-label="Parallel jobs" value="4">
<input aria-label="Pinned jobs" value="4" oninput="this.value='4'">
<input aria-label="Counted jobs" value="4" oninput="window.writes=(window.writes||0)+1">
<input aria-label="Jobs token" autocomplete="one-time-code" value="4">
<ul>
<li><button aria-label="Row A">A</button><button aria-label="Delete A" onclick="this.parentNode.remove()">x</button></li>
<li><button aria-label="Row B">B</button><button aria-label="Hide B" onclick="this.previousElementSibling.style.display='none'">x</button></li>
<li><button aria-label="Row C">C</button><button aria-label="Replace C" onclick="const row=this.previousElementSibling; row.replaceWith(row.cloneNode(true))">x</button></li>
<li><button aria-label="Row D">D</button><button aria-label="Swap D" onclick="const row=this.previousElementSibling; const copy=row.cloneNode(true); copy.style.display='none'; row.replaceWith(copy)">x</button></li>
<li><button aria-label="Row E">E</button><button aria-label="Clear Row E" onclick="document.querySelector('[aria-label=&quot;Row E&quot;]').remove()">x</button></li>
<li><button id="relabel-slot" aria-label="Remove F" onclick="this.setAttribute('aria-label','Removed'); const copy=document.createElement('button'); copy.setAttribute('aria-label','Remove F'); copy.textContent='F'; this.parentNode.append(copy); this.remove()">F</button></li>
<li><button id="id-slot" aria-label="Delete G" onclick="const copy=document.createElement('button'); copy.id='id-slot'; copy.setAttribute('aria-label','Undo G'); copy.textContent='Undo'; this.parentNode.append(copy); this.remove()">G</button></li>
<button aria-label="Reload verified page" onclick="location.reload()">r</button>
</ul></body></html>`
const crowded = `<!doctype html><html><head><title>Crowded</title></head><body>
<button aria-label="Cycle" onclick="document.querySelector('[aria-label=&quot;Item 0&quot;]').remove(); const again=document.createElement('button'); again.setAttribute('aria-label','Item 0'); again.textContent='0'; document.body.append(again)">c</button>
<button aria-label="Reload" onclick="location.reload()">r</button>
<input aria-label="Parallel jobs" value="4">
${Array.from({ length: 230 }, (_, index) => `<button aria-label="Item ${index}">${index}</button>`).join("\n")}
</body></html>`
const frames = []
const service = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch(request, server) {
    const path = new URL(request.url).pathname
    if (path === "/api/interaction/chrome/connect" && server.upgrade(request)) return undefined
    if (path === "/crowded") return new Response(crowded, { headers: { "content-type": "text/html" } })
    if (path === "/verify") return new Response(verification, { headers: { "content-type": "text/html" } })
    return new Response("missing", { status: 404 })
  },
  websocket: {
    open(socket) { state.socket = socket },
    message(_socket, data) { frames.push(JSON.parse(String(data))) },
  },
})
const address = `http://127.0.0.1:${service.port}`
const state = {}

beforeAll(async () => {
  if (!chrome || !(await Bun.file(chrome).exists())) throw new Error("Set YCODING_TEST_ISOLATED_BROWSER_CHROME to a Chrome for Testing executable (152 or newer)")
  state.directory = await mkdtemp(join(tmpdir(), "ycoding-attended-control-"))
  state.profile = join(state.directory, "profile")
  const extension = await copyChromeExtension(join(state.directory, "bin"))
  const host = join(state.directory, "host.js")
  await writeFile(host, `const chunks = []
for await (const chunk of Bun.stdin.stream()) {
  chunks.push(chunk)
  const buffer = Buffer.concat(chunks)
  if (buffer.length >= 4 && buffer.length >= 4 + buffer.readUInt32LE(0)) break
}
const body = Buffer.from(JSON.stringify({ address: ${JSON.stringify(address)}, channel: ${JSON.stringify(serviceChannel)}, profileID: ${JSON.stringify(pairedID)} }))
const head = Buffer.alloc(4)
head.writeUInt32LE(body.length)
require("node:fs").writeSync(1, Buffer.concat([head, body]))
process.exit(0)
`)
  const launcher = join(state.directory, "host.sh")
  await writeFile(launcher, `#!/bin/sh\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(host)}\n`)
  await chmod(launcher, 0o755)
  state.launcher = launcher
  state.extension = extension
  Object.assign(state, await launch(state.profile))
}, 30_000)

afterAll(async () => {
  await quit(state)
  await service.stop(true)
  if (state.directory) await rm(state.directory, { recursive: true, force: true })
})

test("a Chrome action is verified from the dispatched node despite rotating handles, and removal needs the removed node itself", async () => {
  expect(state.extensionID).toBe("gdhiogddidamidlaagllklagfnghpjmn")
  await evaluate(state.worker, `chrome.storage.local.set({ connection: ${JSON.stringify({ address, serviceChannel, profileID, credential })} })
    .then(() => chrome.alarms.create("ycoding-reconnect", { when: Date.now() + 50 }))`)
  await next((frame) => frame.type === "authenticate", "the stored profile to authenticate")
  send({ type: "authenticated", version: 3, capabilities: { modes: ["background", "attended", "show_me"], overlay: true } })
  const url = `${address}/verify`
  const { targetId } = await state.cdp.send("Target.createTarget", { url })
  await state.cdp.send("Target.activateTarget", { targetId })
  const page = (await state.cdp.send("Target.attachToTarget", { targetId, flatten: true })).sessionId
  await waitFor(() => evaluate(page, "document.readyState"), (ready) => ready === "complete", "verification page load")
  const offer = { candidateID: crypto.randomUUID(), sessionID: "ses_verify", sessionLabel: "Verification", purpose: "attach",
    expiresAt: Date.now() + 60_000, routineAllowed: true, selection: { platform: "chrome", mode: "tab", control: "attended" } }
  send({ type: "pending", input: offer })
  const targets = (await rpc("inventory", offer)).result
  const { proof } = await next((frame) => frame.type === "approved" && frame.proof.candidateID === offer.candidateID, "the verification approval")
  const lease = (await rpc("attach", { proof, target: targets.find((target) => target.id === proof.targetID) })).result
  let revision = 1
  let intent = 1
  const look = async (check) => {
    const reply = await rpc("observe", { ...lease, revision, ...(check ? { check } : {}) })
    expect(reply.result).toBeDefined()
    revision = reply.result.revision
    return reply.result
  }
  const act = async (action) => {
    send({ type: "fence", input: { ...lease, intent: ++intent } })
    const reply = await rpc("perform", { ...lease, revision, intent, control: "attended", callID: crypto.randomUUID(), action: { platform: "chrome", ...action } })
    expect(reply).toMatchObject({ result: { outcome: "applied" } })
  }
  const row = (observed, name) => observed.elements.find((element) => element.label === name)
  const stranger = "11111111-1111-4111-8111-111111111111"

  const first = await look()
  const four = row(first, "Parallel jobs")
  expect(four.anchor).toMatch(/^[0-9a-f-]{36}$/)
  expect(first.elements.every((element) => !("value" in element))).toBe(true)
  expect(row(first, "Jobs token")).toBeUndefined()
  await act({ type: "fill", elementID: four.id, text: "8" })
  const eight = await look({ anchor: four.anchor, value: "8" })
  expect(eight.check).toEqual({ verified: true })
  expect(row(eight, "Parallel jobs").id).not.toBe(four.id)
  expect(row(eight, "Parallel jobs").anchor).toBe(four.anchor)
  expect(eight.elements.every((element) => !("value" in element))).toBe(true)
  expect((await look({ anchor: four.anchor, value: "4" })).check).toEqual({ verified: false })
  expect((await look({ anchor: stranger, value: "8" })).check).toEqual({ verified: false })

  const pinned = row(await look(), "Pinned jobs")
  await act({ type: "fill", elementID: pinned.id, text: "8" })
  expect((await look({ anchor: pinned.anchor, value: "8" })).check).toEqual({ verified: false })

  const board = await look()
  const [rowA, deleteA, rowB, rowC, rowD] = ["Row A", "Delete A", "Row B", "Row C", "Row D"].map((name) => row(board, name))
  await act({ type: "click", elementID: deleteA.id })
  expect((await look({ anchor: rowA.anchor, absent: true })).check).toEqual({ verified: true })
  expect((await look({ anchor: rowA.anchor, absent: true })).check).toEqual({ verified: false })
  expect((await look({ anchor: stranger, absent: true })).check).toEqual({ verified: false })

  await act({ type: "click", elementID: row(await look(), "Hide B").id })
  expect((await look({ anchor: rowB.anchor, absent: true })).check).toEqual({ verified: false })
  await act({ type: "click", elementID: row(await look(), "Replace C").id })
  const replaced = await look({ anchor: rowC.anchor, absent: true })
  expect(replaced.check).toEqual({ verified: false })
  expect(row(replaced, "Row C")).toBeDefined()
  await act({ type: "click", elementID: row(await look(), "Swap D").id })
  expect((await look({ anchor: rowD.anchor, absent: true })).check).toEqual({ verified: false })
  expect((await rpc("observe", { ...lease, revision, check: { anchor: rowC.anchor, absent: true, value: "x" } })).code).toBe("invalid")
  expect((await rpc("detach", { ...lease, reason: "stopped" })).type).toBe("result")
  await state.cdp.send("Target.closeTarget", { targetId })
}, 60_000)

test("verification never trusts a truncated, re-created or reloaded page and returns no field values", async () => {
  const { targetId } = await state.cdp.send("Target.createTarget", { url: `${address}/crowded` })
  await state.cdp.send("Target.activateTarget", { targetId })
  const page = (await state.cdp.send("Target.attachToTarget", { targetId, flatten: true })).sessionId
  await waitFor(() => evaluate(page, "document.readyState"), (ready) => ready === "complete", "crowded page load")
  const offer = { candidateID: crypto.randomUUID(), sessionID: "ses_crowded", sessionLabel: "Crowded", purpose: "attach",
    expiresAt: Date.now() + 60_000, routineAllowed: true, selection: { platform: "chrome", mode: "tab", control: "attended" } }
  send({ type: "pending", input: offer })
  const targets = (await rpc("inventory", offer)).result
  const { proof } = await next((frame) => frame.type === "approved" && frame.proof.candidateID === offer.candidateID, "the crowded approval")
  const lease = (await rpc("attach", { proof, target: targets.find((target) => target.id === proof.targetID) })).result
  let revision = 1
  let intent = 1
  const look = async (check) => {
    const reply = await rpc("observe", { ...lease, revision, ...(check ? { check } : {}) })
    expect(reply.result).toBeDefined()
    revision = reply.result.revision
    return reply.result
  }
  const act = async (action) => {
    send({ type: "fence", input: { ...lease, intent: ++intent } })
    expect(await rpc("perform", { ...lease, revision, intent, control: "attended", callID: crypto.randomUUID(), action: { platform: "chrome", ...action } }))
      .toMatchObject({ result: { outcome: "applied" } })
  }
  const row = (observed, name) => observed.elements.find((element) => element.label === name)

  const first = await look()
  expect(first.elements).toHaveLength(200)
  expect(row(first, "Item 229")).toBeUndefined()
  expect(Object.keys(first).sort()).toEqual(["elements", "pathname", "revision"])
  const item = row(first, "Item 0")
  await act({ type: "click", elementID: row(first, "Cycle").id })
  const cycled = await look({ anchor: item.anchor, absent: true })
  expect(cycled.check).toEqual({ verified: false })
  expect(cycled.elements).toHaveLength(200)
  expect(Object.keys(cycled).sort()).toEqual(["check", "elements", "pathname", "revision"])
  expect(JSON.stringify(cycled)).not.toMatch(/"value"/)

  const jobs = row(await look(), "Parallel jobs")
  await act({ type: "fill", elementID: jobs.id, text: "8" })
  const written = await look({ anchor: jobs.anchor, value: "8" })
  expect(written.check).toEqual({ verified: true })
  expect(JSON.stringify(written)).not.toMatch(/"value"|"8"/)

  const beforeReload = await look()
  const reload = row(beforeReload, "Reload")
  const gone = row(beforeReload, "Item 5")
  await evaluate(page, "window.__firstDocument = true")
  send({ type: "fence", input: { ...lease, intent: ++intent } })
  const reloaded = await rpc("perform", { ...lease, revision, intent, control: "attended", callID: crypto.randomUUID(), action: { platform: "chrome", type: "click", elementID: reload.id } })
  expect(["applied", "uncertain"]).toContain(reloaded.result?.outcome)
  await waitFor(() => evaluate(page, "window.__firstDocument === undefined && document.readyState"), (ready) => ready === "complete", "the new document")
  for (const check of [{ anchor: jobs.anchor, value: "8" }, { anchor: gone.anchor, absent: true }]) {
    const stale = await rpc("observe", { ...lease, revision, check })
    expect(stale).toMatchObject({ type: "error", code: "ownership" })
    expect(stale.result).toBeUndefined()
  }
  await rpc("detach", { ...lease, reason: "stopped" })
  await state.cdp.send("Target.closeTarget", { targetId }).catch(() => undefined)
}, 60_000)

test("a dispatched Chrome action settles its own expectation on the next observation, once, with the retained node", async () => {
  const { targetId } = await state.cdp.send("Target.createTarget", { url: `${address}/verify` })
  await state.cdp.send("Target.activateTarget", { targetId })
  const page = (await state.cdp.send("Target.attachToTarget", { targetId, flatten: true })).sessionId
  await waitFor(() => evaluate(page, "document.readyState"), (ready) => ready === "complete", "expectation page load")
  const offer = { candidateID: crypto.randomUUID(), sessionID: "ses_expect", sessionLabel: "Expectation", purpose: "attach",
    expiresAt: Date.now() + 60_000, routineAllowed: true, selection: { platform: "chrome", mode: "tab", control: "attended" } }
  send({ type: "pending", input: offer })
  const targets = (await rpc("inventory", offer)).result
  const { proof } = await next((frame) => frame.type === "approved" && frame.proof.candidateID === offer.candidateID, "the expectation approval")
  const lease = (await rpc("attach", { proof, target: targets.find((target) => target.id === proof.targetID) })).result
  let revision = 1
  let intent = 1
  const look = async () => {
    const reply = await rpc("observe", { ...lease, revision })
    expect(reply.result).toBeDefined()
    revision = reply.result.revision
    return reply.result
  }
  const row = (observed, name) => observed.elements.find((element) => element.label === name)
  const perform = async (action, expectation) => {
    send({ type: "fence", input: { ...lease, intent: ++intent } })
    const reply = await rpc("perform", { ...lease, revision, intent, control: "attended", callID: crypto.randomUUID(), action: { platform: "chrome", ...action }, expect: expectation })
    expect(reply).toMatchObject({ result: { outcome: "applied" } })
  }
  const writes = () => evaluate(page, "window.writes ?? 0")

  const first = await look()
  const jobs = row(first, "Parallel jobs")
  await perform({ type: "fill", elementID: jobs.id, text: "8" }, { elementID: jobs.id, value: "8" })
  const settled = await look()
  expect(settled.postcondition).toBe("verified")
  expect(row(settled, "Parallel jobs").id).not.toBe(jobs.id)
  expect((await look()).postcondition).toBeUndefined()

  const pinned = row(await look(), "Pinned jobs")
  await perform({ type: "fill", elementID: pinned.id, text: "8" }, { elementID: pinned.id, value: "8" })
  expect((await look()).postcondition).toBe("unverified")

  const counted = row(await look(), "Counted jobs")
  await perform({ type: "fill", elementID: counted.id, text: "8" }, { elementID: counted.id, value: "8" })
  expect((await look()).postcondition).toBe("verified")
  await look()
  expect(await writes()).toBe(1)

  const board = await look()
  await perform({ type: "click", elementID: row(board, "Delete A").id }, { elementID: row(board, "Delete A").id, absent: true })
  expect((await look()).postcondition).toBe("verified")
  const swap = row(await look(), "Swap D")
  await perform({ type: "click", elementID: swap.id }, { elementID: swap.id, absent: true })
  expect((await look()).postcondition).toBe("unverified")
  expect(await writes()).toBe(1)
  await rpc("detach", { ...lease, reason: "stopped" })
  await state.cdp.send("Target.closeTarget", { targetId }).catch(() => undefined)
}, 60_000)

const golden = await Bun.file(new URL("../../../apps/core/tests/fixtures/chrome-verification-frames.json", import.meta.url)).json()

async function attached(path, label) {
  const { targetId } = await state.cdp.send("Target.createTarget", { url: `${address}${path}` })
  await state.cdp.send("Target.activateTarget", { targetId })
  const page = (await state.cdp.send("Target.attachToTarget", { targetId, flatten: true })).sessionId
  await waitFor(() => evaluate(page, "document.readyState"), (ready) => ready === "complete", `${label} page load`)
  const offer = { candidateID: crypto.randomUUID(), sessionID: `ses_${label}`, sessionLabel: label, purpose: "attach",
    expiresAt: Date.now() + 60_000, routineAllowed: true, selection: { platform: "chrome", mode: "tab", control: "attended" } }
  send({ type: "pending", input: offer })
  const targets = (await rpc("inventory", offer)).result
  const { proof } = await next((frame) => frame.type === "approved" && frame.proof.candidateID === offer.candidateID, `the ${label} approval`)
  const lease = (await rpc("attach", { proof, target: targets.find((target) => target.id === proof.targetID) })).result
  let revision = 1
  let intent = 1
  return {
    lease,
    page,
    targetId,
    async look() {
      const reply = await rpc("observe", { ...lease, revision })
      if (reply.result) revision = reply.result.revision
      return reply
    },
    async perform(row, shape, target = row) {
      send({ type: "fence", input: { ...lease, intent: ++intent } })
      const action = { platform: "chrome", ...shape.action, elementID: row.id }
      const expect = { elementID: target.id, ...shape.expect }
      return rpc("perform", { ...lease, revision, intent, control: "attended", callID: crypto.randomUUID(), action, expect })
    },
  }
}

test("a click on one node that removes another never verifies the absence of the other, while the matched removal still does", async () => {
  const session = await attached("/verify", "different-node")
  const row = (observed, label) => observed.result.elements.find((element) => element.label === label)
  const removal = { action: { type: "click" }, expect: { absent: true } }

  const before = await session.look()
  const victim = row(before, "Row E")
  const clearer = row(before, "Clear Row E")
  expect(await session.perform(clearer, removal, victim)).toMatchObject({ type: "result", result: { outcome: "applied" } })
  const crossed = await session.look()
  expect(row(crossed, "Row E"), "the other node really was removed").toBeUndefined()
  expect(row(crossed, "Clear Row E"), "the clicked node stayed").toBeDefined()
  expect(crossed.result.postcondition, "its absence is not the dispatched operation").toBeUndefined()
  expect((await session.look()).result.postcondition).toBeUndefined()

  const matched = await session.look()
  const deleter = row(matched, "Delete A")
  expect(await session.perform(deleter, removal)).toMatchObject({ type: "result", result: { outcome: "applied" } })
  const removed = await session.look()
  expect(row(removed, "Delete A")).toBeUndefined()
  expect(removed.result.postcondition).toBe("verified")
  expect((await session.look()).result.postcondition).toBeUndefined()
  await rpc("detach", { ...session.lease, reason: "stopped" })
  await state.cdp.send("Target.closeTarget", { targetId: session.targetId }).catch(() => undefined)
}, 60_000)

test("R02: in real Chrome, relabelling+replacing a removed node or reusing its id with a new label stays unverified", async () => {
  const session = await attached("/verify", "r02-relabel-replace")
  const row = (observed, label) => observed.result.elements.find((element) => element.label === label)
  const removal = { action: { type: "click" }, expect: { absent: true } }

  const first = await session.look()
  expect(await session.perform(row(first, "Remove F"), removal)).toMatchObject({ type: "result", result: { outcome: "applied" } })
  expect((await session.look()).result.postcondition).toBe("unverified")

  const second = await session.look()
  expect(await session.perform(row(second, "Delete G"), removal)).toMatchObject({ type: "result", result: { outcome: "applied" } })
  expect((await session.look()).result.postcondition).toBe("unverified")

  await rpc("detach", { ...session.lease, reason: "stopped" })
  await state.cdp.send("Target.closeTarget", { targetId: session.targetId }).catch(() => undefined)
}, 60_000)

test("the real extension answers every shared golden case with the frame shape the authority consumes", async () => {
  const session = await attached("/verify", "golden")
  const shape = (reply) => ({ keys: Object.keys(reply.result).sort(), element: Object.keys(reply.result.elements[0]).sort() })
  const first = await session.look()
  expect(shape(first)).toEqual({ keys: golden.reply_keys.filter((key) => key !== "postcondition"), element: golden.element_keys })
  for (const item of golden.cases) {
    const before = await session.look()
    const row = before.result.elements.find((element) => element.label === item.label)
    const performed = await session.perform(row, item)
    expect(performed, item.name).toMatchObject({ type: "result", result: { outcome: "applied" } })
    expect(Object.keys(performed).sort()).toEqual(["id", "result", "type"])
    const settled = await session.look()
    expect(shape(settled), item.name).toEqual({ keys: golden.reply_keys, element: golden.element_keys })
    expect(settled.result.postcondition, item.name).toBe(item.postcondition)
    expect((await session.look()).result.postcondition, `${item.name}: settles once`).toBeUndefined()
  }
  const replaced = golden.same_path_new_document
  const reload = (await session.look()).result.elements.find((element) => element.label === "Reload verified page")
  await evaluate(session.page, "window.__firstDocument = true")
  expect(["applied", "uncertain"]).toContain((await session.perform(reload, replaced)).result?.outcome)
  await waitFor(() => evaluate(session.page, "window.__firstDocument === undefined && document.readyState"), (ready) => ready === "complete", "the new document")
  const stale = await session.look()
  expect(stale).toMatchObject(replaced.error)
  expect(Object.keys(stale).sort()).toEqual(["code", "id", "type"])
  await state.cdp.send("Target.closeTarget", { targetId: session.targetId }).catch(() => undefined)
}, 90_000)

async function launch(profile) {
  await mkdir(join(profile, "NativeMessagingHosts"), { recursive: true })
  await writeFile(join(profile, "NativeMessagingHosts", "com.ycoding.extension.json"), JSON.stringify({
    name: "com.ycoding.extension", description: "Attended control fixture", path: state.launcher, type: "stdio",
    allowed_origins: ["chrome-extension://gdhiogddidamidlaagllklagfnghpjmn/"],
  }))
  await rm(join(profile, "DevToolsActivePort"), { force: true })
  const browser = Bun.spawn([chrome, "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--use-mock-keychain",
    "--no-default-browser-check", `--disable-extensions-except=${state.extension}`, `--load-extension=${state.extension}`, "about:blank"],
  { stdout: "ignore", stderr: "ignore" })
  const port = await waitFor(async () => {
    const file = Bun.file(join(profile, "DevToolsActivePort"))
    return await file.exists() ? (await file.text()).split("\n")[0] : undefined
  }, (value) => typeof value === "string" && /^\d+$/.test(value), "DevTools port", 20_000)
  const cdp = await connect((await (await fetch(`http://127.0.0.1:${port}/json/version`)).json()).webSocketDebuggerUrl)
  const target = await waitFor(async () => (await cdp.send("Target.getTargets")).targetInfos
    .find((item) => item.type === "service_worker" && item.url.endsWith("/service-worker.js")), Boolean, "extension service worker")
  const worker = (await cdp.send("Target.attachToTarget", { targetId: target.targetId, flatten: true })).sessionId
  await waitFor(() => evaluate(worker, "typeof globalThis.chrome?.tabs?.query", cdp), (value) => value === "function", "extension tabs API")
  return { browser, cdp, worker, extensionID: new URL(target.url).hostname }
}

async function quit(browser) {
  browser.cdp?.close()
  browser.browser?.kill()
  await browser.browser?.exited
}

function send(frame) {
  state.socket.send(JSON.stringify(frame))
}

async function rpc(op, input) {
  const id = crypto.randomUUID()
  send({ type: "request", id, op, input, deadline: Date.now() + 8000 })
  return next((frame) => frame.id === id, `the ${op} reply`)
}

function next(match, label) {
  return waitFor(async () => frames.find(match), Boolean, label)
}

async function evaluate(session, expression, cdp = state.cdp) {
  const result = await cdp.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, session)
  if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text)
  return result.result.value
}

async function waitFor(read, done, label, timeout = 10_000) {
  const end = Date.now() + timeout
  for (;;) {
    const value = await read().catch((error) => ({ error: String(error) }))
    if (done(value)) return value
    if (Date.now() >= end) throw new Error(`Timed out waiting for ${label}; last value ${JSON.stringify(value)}`)
    await Bun.sleep(25)
  }
}

async function connect(address) {
  const socket = new WebSocket(address)
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true })
    socket.addEventListener("error", reject, { once: true })
  })
  const pending = new Map()
  let nextID = 0
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(String(event.data))
    const settle = pending.get(message.id)
    if (!settle) return
    pending.delete(message.id)
    settle(message)
  })
  return {
    send: (method, params = {}, sessionId) => new Promise((resolve, reject) => {
      const id = ++nextID
      const timer = setTimeout(() => {
        pending.delete(id)
        reject(new Error(`Chrome did not answer ${method}`))
      }, 5000)
      pending.set(id, (message) => {
        clearTimeout(timer)
        if (message.error) return reject(new Error(`${method}: ${message.error.message}`))
        resolve(message.result)
      })
      socket.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }))
    }),
    close: () => socket.close(),
  }
}
