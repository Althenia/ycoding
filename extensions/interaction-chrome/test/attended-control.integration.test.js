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
const settings = `<!doctype html><html><head><title>Build settings</title></head><body><h1>Build settings</h1>
<button id="jobs" aria-label="Parallel jobs" style="margin:120px 0 0 80px;width:160px;height:40px"
onclick="window.clicks=(window.clicks||0)+1">Parallel jobs</button></body></html>`
const frames = []
const service = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch(request, server) {
    const path = new URL(request.url).pathname
    if (path === "/api/interaction/chrome/connect" && server.upgrade(request)) return undefined
    if (path === "/settings") return new Response(settings, { headers: { "content-type": "text/html" } })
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

test("an attended request on the selected tab is granted without a prompt, shows a read-only overlay, applies one approved click, refuses a stale intent and yields to physical input", async () => {
  expect(state.extensionID).toBe("gdhiogddidamidlaagllklagfnghpjmn")
  await evaluate(state.worker, `chrome.storage.local.set({ connection: ${JSON.stringify({ address, serviceChannel, profileID, credential })} })
    .then(() => chrome.alarms.create("ycoding-reconnect", { when: Date.now() + 50 }))`)
  const hello = await next((frame) => frame.type === "authenticate", "the stored profile to authenticate")
  expect(hello).toEqual({ type: "authenticate", version: 3, extensionID: state.extensionID, profileID, credential })
  send({ type: "authenticated", version: 3, capabilities: { modes: ["background", "attended", "show_me"], overlay: true } })

  const url = `${address}/settings`
  const { targetId } = await state.cdp.send("Target.createTarget", { url })
  await state.cdp.send("Target.activateTarget", { targetId })
  const page = (await state.cdp.send("Target.attachToTarget", { targetId, flatten: true })).sessionId
  await waitFor(() => evaluate(page, "document.readyState"), (ready) => ready === "complete", "settings page load")
  const [tab] = await evaluate(state.worker, `chrome.tabs.query({ url: ${JSON.stringify(url)} })`)
  expect(tab.active).toBe(true)
  const inspect = () => evaluate(page, `(() => {
    const button = document.querySelector("#jobs").getBoundingClientRect()
    return { clicks: window.clicks ?? 0, overlay: !!document.querySelector("ycoding-overlay"), focused: document.activeElement?.tagName,
      button: [button.left, button.top] }
  })()`)

  const offer = { candidateID: crypto.randomUUID(), sessionID: "ses_live", sessionLabel: "Live control", purpose: "attach",
    expiresAt: Date.now() + 60_000, routineAllowed: true, selection: { platform: "chrome", mode: "tab", control: "attended" } }
  send({ type: "pending", input: offer })
  const targets = (await rpc("inventory", offer)).result
  expect(targets.length).toBeGreaterThan(0)
  const { proof } = await next((frame) => frame.type === "approved" && frame.proof.candidateID === offer.candidateID, "the automatic approval")
  expect(targets.find((target) => target.id === proof.targetID)).toMatchObject({ kind: "chrome-tab", pathname: "/settings" })
  const lease = (await rpc("attach", { proof, target: targets.find((target) => target.id === proof.targetID) })).result
  expect(lease).toMatchObject({ sessionID: "ses_live", revision: 1 })
  expect((await evaluate(state.worker, `chrome.tabs.get(${tab.id})`)).active).toBe(true)

  const observed = (await rpc("observe", lease)).result
  const jobs = observed.elements.find((element) => element.label === "Parallel jobs")
  expect(jobs).toMatchObject({ role: "button" })
  const revision = observed.revision
  expect((await rpc("present", { ...lease, revision, overlay: { kind: "spotlight", elementID: jobs.id, label: "Parallel jobs" } })).result)
    .toEqual({ shown: true })
  expect(await inspect()).toMatchObject({ clicks: 0, overlay: true, focused: "BODY" })

  send({ type: "fence", input: { ...lease, intent: 2 } })
  const click = { ...lease, revision, control: "attended", action: { platform: "chrome", type: "click", elementID: jobs.id } }
  expect((await rpc("perform", { ...click, intent: 1, callID: crypto.randomUUID() })).code).toBe("stale")
  expect((await inspect()).clicks).toBe(0)
  expect((await rpc("perform", { ...click, intent: 2, callID: crypto.randomUUID() })).result).toEqual({ outcome: "applied" })
  expect(await inspect()).toMatchObject({ clicks: 1, overlay: false })
  expect(frames.some((frame) => frame.type === "paused")).toBe(false)

  const [x, y] = (await inspect()).button
  await state.cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x + 4, y: y + 4 }, page)
  await state.cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x + 40, y: y + 24 }, page)
  expect(await next((frame) => frame.type === "paused", "a takeover pause")).toEqual({ type: "paused", leaseID: lease.leaseID, epoch: lease.epoch,
    reason: "user_takeover" })
  expect((await rpc("observe", lease)).code).toBe("paused")
  expect((await rpc("perform", { ...click, intent: 2, callID: crypto.randomUUID() })).result).toEqual({ outcome: "paused", reason: "user_takeover" })
  expect((await inspect()).clicks).toBe(1)

  send({ type: "block", input: lease })
  expect(await next((frame) => frame.type === "revoked", "the Stop control revocation")).toMatchObject({ leaseID: lease.leaseID, reason: "stopped" })
  await waitFor(() => evaluate(state.worker, `chrome.action.getBadgeText({ tabId: ${tab.id} })`), (text) => text === "", "the ON badge to clear")
  expect(await inspect()).toMatchObject({ clicks: 1, overlay: false })
  expect((await rpc("perform", { ...click, intent: 2, callID: crypto.randomUUID() })).code).toBe("ownership")
}, 60_000)

test("one Connect controls background tabs with zero prompts and the pairing survives a Chrome restart with no step", async () => {
  const profile = join(state.directory, "restart-profile")
  let browser = await launch(profile)
  const popup = await browser.cdp.send("Target.createTarget", { url: `chrome-extension://${browser.extensionID}/popup.html`, newWindow: true })
  await browser.cdp.send("Target.activateTarget", { targetId: popup.targetId })
  const popupSession = (await browser.cdp.send("Target.attachToTarget", { targetId: popup.targetId, flatten: true })).sessionId
  const connectBox = await waitFor(() => evaluate(popupSession, `(() => { const button = document.querySelector("#connect")
    if (!button || button.hidden) return undefined
    const box = button.getBoundingClientRect(); return [box.left + box.width / 2, box.top + box.height / 2] })()`, browser.cdp),
  Array.isArray, "the Connect button")
  for (const type of ["mousePressed", "mouseReleased"])
    await browser.cdp.send("Input.dispatchMouseEvent", { type, x: connectBox[0], y: connectBox[1], button: "left", clickCount: 1 }, popupSession)
  const enroll = await next((frame) => frame.type === "enroll" && frame.profileID === pairedID, "the one-click enrollment")
  expect(enroll).toMatchObject({ version: 3 })
  const issued = "r".repeat(43)
  send({ type: "authenticated", version: 3, credential: issued, capabilities: { modes: ["background", "attended", "show_me"], overlay: true } })
  await control(browser, "before restart")
  await quit(browser)

  const authenticated = frames.length
  browser = await launch(profile)
  const hello = await next((frame, index) => index >= authenticated && frame.type === "authenticate", "automatic reconnect after restart")
  expect(hello).toEqual({ type: "authenticate", version: 3, extensionID: browser.extensionID, profileID: pairedID, credential: issued })
  expect(frames.slice(authenticated).some((frame) => frame.type === "enroll")).toBe(false)
  send({ type: "authenticated", version: 3, capabilities: { modes: ["background", "attended", "show_me"], overlay: true } })
  await control(browser, "after restart")
  await quit(browser)
}, 90_000)

async function control(browser, label) {
  const offer = { candidateID: crypto.randomUUID(), sessionID: `ses_${label.replace(" ", "_")}`, sessionLabel: label, purpose: "attach",
    expiresAt: Date.now() + 60_000, selection: { platform: "chrome", mode: "owned", url: `${address}/settings` } }
  send({ type: "pending", input: offer })
  const targets = (await rpc("inventory", offer)).result
  const { proof } = await next((frame) => frame.type === "approved" && frame.proof.candidateID === offer.candidateID, `automatic approval ${label}`)
  const lease = (await rpc("attach", { proof, target: targets.find((target) => target.id === proof.targetID) })).result
  expect(lease).toMatchObject({ sessionID: offer.sessionID, revision: 1 })
  const observed = (await rpc("observe", lease)).result
  const jobs = observed.elements.find((element) => element.label === "Parallel jobs")
  expect((await rpc("perform", { ...lease, revision: observed.revision, callID: crypto.randomUUID(),
    action: { platform: "chrome", type: "click", elementID: jobs.id } })).result).toEqual({ outcome: "applied" })
  const [tab] = await evaluate(browser.worker, `chrome.tabs.query({ url: ${JSON.stringify(`${address}/settings`)} })`, browser.cdp)
  expect(tab.active).toBe(false)
  const target = (await browser.cdp.send("Target.getTargets")).targetInfos.find((item) => item.type === "page" && item.url === `${address}/settings`)
  const page = (await browser.cdp.send("Target.attachToTarget", { targetId: target.targetId, flatten: true })).sessionId
  expect(await evaluate(page, "window.clicks", browser.cdp)).toBe(1)
  const script = (await rpc("observe", { ...lease, revision: observed.revision })).result
  expect((await rpc("run", { ...lease, revision: script.revision, runID: crypto.randomUUID(), mode: "script", source: "return document.title", timeoutMs: 5000 })).result)
    .toMatchObject({ outcome: "completed", value: expect.any(String) })
  expect((await rpc("detach", { ...lease, reason: "stopped" })).type).toBe("result")

  const selectedURL = `${address}/settings?selected=${label.replace(" ", "-")}`
  const selected = await browser.cdp.send("Target.createTarget", { url: selectedURL })
  await browser.cdp.send("Target.activateTarget", { targetId: selected.targetId })
  await evaluate(browser.worker, `new Promise((resolve) => {
    const ready = async () => {
      const [tab] = await chrome.tabs.query({ url: ${JSON.stringify(selectedURL)} })
      if (!tab?.active || tab.status !== "complete" || tab.pendingUrl) return
      chrome.tabs.onUpdated.removeListener(ready)
      chrome.tabs.onActivated.removeListener(ready)
      resolve(true)
    }
    chrome.tabs.onUpdated.addListener(ready)
    chrome.tabs.onActivated.addListener(ready)
    void ready()
  })`, browser.cdp)
  const existing = { candidateID: crypto.randomUUID(), sessionID: offer.sessionID, sessionLabel: label, purpose: "attach",
    expiresAt: Date.now() + 60_000, selection: { platform: "chrome", mode: "tab" } }
  send({ type: "pending", input: existing })
  const listed = (await rpc("inventory", existing)).result
  const granted = (await next((frame) => frame.type === "approved" && frame.proof.candidateID === existing.candidateID, `existing tab ${label}`)).proof
  const tabLease = (await rpc("attach", { proof: granted, target: listed.find((item) => item.id === granted.targetID) })).result
  expect(tabLease).toMatchObject({ sessionID: offer.sessionID })
  expect((await rpc("observe", tabLease)).result.elements.length).toBeGreaterThan(0)
  expect((await rpc("detach", { ...tabLease, reason: "stopped" })).type).toBe("result")
}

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
