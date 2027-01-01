import { afterAll, beforeAll, describe, expect, test } from "bun:test"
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
const flowProject = "/fx/tools/flow/project/5ba9ab03-b6fc-412d-821c-a9f65c2551b6"
const flowEntry = "https://labs.google/fx/tools/flow"
const flowLocation = `https://labs.google${flowProject}`
const generation = `${flowProject}/edit/372ad8de-f1d8-424d-a7b5-27af7f90228b`
const otherGeneration = `${flowProject}/edit/38085701-b4ac-4d89-af73-66c4170d9082`
const priorGeneration = `${flowProject}/edit/d01a1d9d-6798-4eee-aa4d-49f3d1e74b79`
const sourceLink = "https://labs.google/original.mp4?asset=synthetic-test"
const transferID = "e".repeat(32)
const transferBytes = () => {
  const bytes = Buffer.alloc(20 * 1024 * 1024 + 1)
  for (let offset = 0; offset + 4 < bytes.length; offset += 4) bytes.writeUInt32LE(offset, offset)
  bytes[bytes.length - 1] = 0x81
  return bytes
}
const transferRequests = []
const flowSettings = { operation: "generate", model: "omni_flash_1_2", aspectRatio: "16:9", resolution: "720p", duration: 6, audio: true, outputs: 1 }
const flowPrompt = "A red paper sailboat on a quiet pond."
const pngs = ["iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGMQ6XH5DwADgAHknm6XcAAAAABJRU5ErkJggg==",
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4/+38fwAJgAPEIlHA+AAAAABJRU5ErkJggg=="]
const flowPage = `<!doctype html><html lang="en"><head><title>Flow</title><link rel="icon" href="data:,"></head><body>
<header><a id="account" aria-label="Google Account: Flow Tester" href="https://accounts.google.com/">Flow Tester</a>
<span id="plan">Google AI Pro</span><p id="remaining">120 included AI credits remaining</p></header>
<main><h1>YCoding</h1><p id="privacy">Private</p>
<form aria-label="Standard video composer" onsubmit="event.preventDefault()">
<button type="button" aria-pressed="true">Video</button>
<button type="button" id="model" aria-pressed="true">Omni Flash 1.2</button>
<button type="button" aria-pressed="true">16:9</button><button type="button" aria-pressed="true">720p</button>
<button type="button" aria-pressed="true" id="duration">6 seconds</button><button type="button" aria-pressed="true">1 output</button>
<button type="button" role="switch" aria-label="Audio" aria-checked="true">Audio</button>
<p id="cost">Cost: 18 AI credits</p><textarea aria-label="Prompt" id="prompt"></textarea>
<button type="button" id="generate">Generate</button></form>
<section id="gallery" aria-label="Project videos"></section></main>
<script>
const evidence = window.evidence = { clicks: [], prompts: [], drops: [], submit: 0 }
const promptBox = document.querySelector('#prompt')
document.addEventListener('click', e => { evidence.clicks.push(e.target.innerText); e.preventDefault() })
promptBox.addEventListener('input', () => evidence.prompts.push(promptBox.value))
if (location.href === '${flowEntry}') {
  const main = document.querySelector('main')
  main.hidden = true
  const open = document.createElement('button')
  open.innerText = 'New private project'
  open.onclick = () => {
    history.pushState(null, '', '${flowProject}')
    main.hidden = false
    open.remove()
  }
  main.before(open)
}
window.addFrames = () => {
  for (const role of ['start', 'end']) {
    const zone = document.createElement('div')
    zone.setAttribute('aria-label', 'Add ' + role + ' frame')
    zone.textContent = 'Add ' + role + ' frame'
    zone.setAttribute('role','button')
    zone.addEventListener('dragover', e => e.preventDefault())
    zone.addEventListener('drop', async e => {
      e.preventDefault()
      const files = [...e.dataTransfer.files]
      const file = files[0]
      const thumbnail = new Image(24, 24)
      thumbnail.alt = role === 'start' ? 'Start frame' : 'End frame'
      thumbnail.src = URL.createObjectURL(file)
      zone.append(thumbnail)
      evidence.drops.push({ role, count: files.length, type: file.type, data: btoa(String.fromCharCode(...new Uint8Array(await file.arrayBuffer()))) })
    })
    promptBox.before(zone)
  }
}
window.addTile = (path, own) => {
  const tile = document.createElement('article')
  const link = document.createElement('a')
  link.href = path
  link.textContent = promptBox.value || 'Unrelated prior generation'
  tile.append(link)
  if (own) tile.id = 'own'
  tile.insertAdjacentHTML('beforeend', '<p>Generating</p><progress max="100" value="35">35%</progress>')
  if (!own) tile.querySelector('progress').value = 88
  document.querySelector('#gallery').append(tile)
  return tile
}
window.complete = () => {
  const tile = document.querySelector('#own')
  tile.querySelector('p').textContent = 'Complete'
  tile.querySelector('progress').remove()
  tile.insertAdjacentHTML('beforeend', '<button type="button">Download</button>')
  tile.querySelector('button').onclick = () => {
    tile.insertAdjacentHTML('beforeend', '<a download href="${sourceLink}">Original MP4 720p</a><button type="button">Upscale to 1080p · 10 credits</button>')
  }
}
document.querySelector('#generate').onclick = () => {
  evidence.submit++
  window.addTile('${generation}', true)
  window.addTile('${otherGeneration}', false)
  if (!window.ambiguous) document.querySelector('#gallery').insertAdjacentHTML('afterend', '<div role="status">Generating <a href="${generation}">View generation</a></div>')
}
</script></body></html>`
const frames = []
const service = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch(request, server) {
    const path = new URL(request.url).pathname
    if (path === "/api/interaction/chrome/connect" && server.upgrade(request)) return undefined
    if (path === "/settings") return new Response(settings, { headers: { "content-type": "text/html" } })
    if (path === `/transfer/${transferID}.mp4`) {
      transferRequests.push([request.method, request.url])
      return new Response(transferBytes(), { headers: { "content-type": "video/mp4", "content-disposition": `attachment; filename="${transferID}.mp4"` } })
    }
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
  expect(hello).toEqual({ type: "authenticate", version: 3, flowVersion: 1, extensionID: state.extensionID, profileID, credential })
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
  expect(enroll).toEqual({ type: "enroll", version: 3, flowVersion: 1, profileID: pairedID, profileLabel: expect.stringMatching(/^Chrome \d+$/) })
  const issued = "r".repeat(43)
  send({ type: "authenticated", version: 3, credential: issued, capabilities: { modes: ["background", "attended", "show_me"], overlay: true } })
  await control(browser, "before restart")
  await quit(browser)

  const authenticated = frames.length
  browser = await launch(profile)
  const hello = await next((frame, index) => index >= authenticated && frame.type === "authenticate", "automatic reconnect after restart")
  expect(hello).toEqual({ type: "authenticate", version: 3, flowVersion: 1, extensionID: browser.extensionID, profileID: pairedID, credential: issued })
  expect(frames.slice(authenticated).some((frame) => frame.type === "enroll")).toBe(false)
  send({ type: "authenticated", version: 3, capabilities: { modes: ["background", "attended", "show_me"], overlay: true } })
  await control(browser, "after restart")
  await quit(browser)
}, 90_000)

describe("packaged Flow on an isolated synthetic project", () => {
  const browser = {}
  const localURL = `${address}/transfer/${transferID}.mp4`
  const key = expect.stringMatching(/^[a-f0-9]{64}$/)
  const blank = { clicks: [], prompts: [], drops: [], submit: 0 }
  const worker = (expression) => evaluate(browser.worker, expression, browser.cdp)

  beforeAll(async () => {
    const profile = join(state.directory, "flow-profile")
    browser.downloads = join(profile, "Downloads")
    Object.assign(browser, await launch(profile, browser.downloads))
    await mkdir(join(browser.downloads, "YCoding"))
    await browser.cdp.send("Browser.setDownloadBehavior", { behavior: "allow", downloadPath: join(browser.downloads, "YCoding") })
    const active = frames.length
    const connection = { address, serviceChannel, profileID, credential }
    await worker(`chrome.storage.local.set({ connection: ${JSON.stringify(connection)} })
      .then(() => chrome.alarms.create('ycoding-reconnect', { when: Date.now() + 50 }))`)
    const hello = await next((frame, index) => index >= active && frame.type === "authenticate", "the isolated Flow profile to authenticate")
    expect(hello).toEqual({ type: "authenticate", version: 3, flowVersion: 1, extensionID: browser.extensionID, profileID, credential })
    send({ type: "authenticated", version: 3, capabilities: { modes: ["background"] } })
    expect(await worker(`(() => {
      const expected = ${JSON.stringify([flowLocation, flowEntry])}
      const local = ${JSON.stringify(localURL)}
      const link = ${JSON.stringify(sourceLink)}
      const calls = globalThis.boundary = { navigations: [], documents: [], downloads: [], searches: [], cancellations: [], activations: [] }
      chrome.tabs.onActivated.addListener(({tabId}) => calls.activations.push(tabId))
      const send = chrome.debugger.sendCommand.bind(chrome.debugger)
      chrome.debugger.sendCommand = async (target, method, params) => {
        if (method === 'Page.navigate') {
          calls.navigations.push(params.url)
          if (!expected.includes(params.url)) throw new Error('Unexpected navigation')
        }
        if (method !== 'Fetch.continueRequest') return send(target, method, params)
        const tab = await chrome.tabs.get(target.tabId)
        if (tab.active || tab.incognito || calls.navigations.length !== calls.documents.length + 1)
          throw new Error('Unexpected document')
        calls.documents.push(target.tabId)
        return send(target, 'Fetch.fulfillRequest', { requestId: params.requestId, responseCode: 200,
          responseHeaders: [{ name: 'Content-Type', value: 'text/html; charset=utf-8' }, { name: 'Cache-Control', value: 'no-store' }],
          body: ${JSON.stringify(Buffer.from(flowPage).toString("base64"))} })
      }
      const download = chrome.downloads.download.bind(chrome.downloads)
      const search = chrome.downloads.search.bind(chrome.downloads)
      const cancel = chrome.downloads.cancel.bind(chrome.downloads)
      chrome.downloads.download = async options => {
        calls.downloads.push(options)
        if (calls.downloads.length !== 1 || options.url !== link || options.filename !== 'YCoding/${transferID}.mp4' || options.saveAs !== false ||
          options.conflictAction !== 'uniquify' || Object.keys(options).length !== 4)
          throw new Error('Unexpected original download')
        calls.id = await download({ ...options, url: local })
        return calls.id
      }
      chrome.downloads.search = async query => {
        calls.searches.push(query)
        if (!Number.isInteger(calls.id) || query.id !== calls.id || Object.keys(query).length !== 1)
          throw new Error('Unscoped download query')
        return (await search(query)).map(row => {
          if (row.id !== calls.id || row.url !== local || row.finalUrl && row.finalUrl !== local) throw new Error('Wrong original')
          return { ...row, url: link, finalUrl: row.finalUrl === local ? link : row.finalUrl }
        })
      }
      chrome.downloads.cancel = async id => {
        calls.cancellations.push(id)
        if (!Number.isInteger(calls.id) || id !== calls.id) throw new Error('Unscoped cancellation')
        return cancel(id)
      }
      return true
    })()`)).toBe(true)
  }, 30_000)

  afterAll(async () => { await quit(browser) })

  async function projectTest(check, { expectedDownloads = 0, url = flowLocation, jobID = `vid_${crypto.randomUUID().replaceAll("-", "")}` } = {}) {
    const offer = { candidateID: crypto.randomUUID(), sessionID: `ses_${jobID}`, purpose: "attach", expiresAt: Date.now() + 60_000,
      selection: { platform: "chrome", mode: "owned", url } }
    const before = await worker("boundary.navigations")
    send({ type: "pending", input: offer })
    const targets = (await rpc("inventory", offer)).result
    const { proof } = await next((frame) => frame.type === "approved" && frame.proof.candidateID === offer.candidateID, "owned project approval")
    const reply = await rpc("attach", { proof, target: targets.find((target) => target.id === proof.targetID) })
    expect(reply).toMatchObject({ type: "result", result: { sessionID: offer.sessionID, revision: 1, pathname: new URL(url).pathname } })
    const lease = reply.result
    const start = frames.length
    try {
      const boundary = await worker("boundary")
      expect(boundary.documents).toHaveLength(before.length + 1)
      expect(boundary.navigations).toEqual([...before, url])
      const tabId = boundary.documents.at(-1)
      expect(await worker(`chrome.tabs.get(${tabId})`)).toMatchObject({ active: false, url })
      const targets = (await browser.cdp.send("Target.getTargets")).targetInfos.filter((item) => item.type === "page" && item.url === url)
      expect(targets).toHaveLength(1)
      const page = (await browser.cdp.send("Target.attachToTarget", { targetId: targets[0].targetId, flatten: true })).sessionId
      const inspect = (expression = "window.evidence") => evaluate(page, expression, browser.cdp)
      const previews = () => inspect(`({ hidden: document.hidden, drops: evidence.drops.length,
        images: Array.from(document.querySelectorAll('form img'), img => ({ role: img.parentElement.getAttribute('aria-label'),
          visible: img.checkVisibility() && img.width > 0 && img.height > 0, complete: img.complete, width: img.naturalWidth, height: img.naturalHeight })) })`)
      const observe = async () => {
        const observed = await rpc("observe", { ...lease, flowJobID: jobID })
        expect(observed).toEqual({ type: "result", id: expect.any(String), result: { elements: [], pathname: lease.pathname, revision: lease.revision + 1 } })
        lease.revision = observed.result.revision
      }
      const action = async (flow) => {
        if (!["uploadChunk", "uploadEnd"].includes(flow.kind)) await observe()
        const packet = await rpc("flow", { ...lease, flow: { ...flow, jobID } })
        const label = flow.kind === "uploadEnd" && packet.type !== "result" ? `uploadEnd ${JSON.stringify(await previews())}` : flow.kind
        expect(packet, label).toEqual({ type: "result", id: expect.any(String), result: expect.objectContaining({ state: expect.any(String) }) })
        return packet.result
      }
      const prepare = async (settings = flowSettings) => {
        const result = await action({ kind: "prepare", settings })
        expect(result).toEqual({ state: "ready", settings, estimate: 18, remaining: 120, subscription: true, paid: false, account: key, project: key })
        expect(result.account).not.toBe(result.project)
        expect(await inspect()).toEqual(url === flowEntry ? { ...blank, clicks: ["New private project"] } : blank)
        return { account: result.account, project: result.project }
      }
      const stage = async (project, settings = flowSettings, inputs = []) => {
        const staged = await action({ kind: "stage", ...project, settings, inputs, estimate: 18, prompt: flowPrompt })
        expect(staged).toEqual({ state: "staged", proof: key })
        expect(await inspect("document.querySelector('#prompt').value")).toBe(flowPrompt)
        expect(await inspect("evidence.submit")).toBe(0)
        return { kind: "submit", ...project, proof: staged.proof }
      }
      await check({ inspect, action, prepare, stage, lease, jobID, previews })
      expect((await worker(`chrome.tabs.get(${tabId})`)).active).toBe(false)
      const outbound = JSON.stringify(frames.slice(start).filter((frame) => frame.id || frame.leaseID === lease.leaseID))
      for (const secret of ["Flow Tester", "Another Tester", "accounts.google.com", flowPrompt, generation, otherGeneration, priorGeneration,
        "Unrelated prior generation", sourceLink, "iVBORw0KGgo", "YCoding/"])
        expect(outbound).not.toContain(secret)
      const after = await worker("boundary")
      expect(after.activations).not.toContain(tabId)
      expect(after.downloads.length - boundary.downloads.length).toBe(expectedDownloads)
      if (!expectedDownloads) {
        expect(after.searches).toEqual(boundary.searches)
        expect(after.cancellations).toEqual(boundary.cancellations)
      }
    } finally {
      expect((await rpc("detach", { ...lease, reason: "stopped" })).type).toBe("result")
    }
  }

  async function originalDownload({ inspect, action, prepare, stage, lease, jobID }) {
    await inspect(`void window.addTile('${priorGeneration}', false)`)
    const project = await prepare()
    const submit = await stage(project)
    const result = await action(submit)
    expect(result).toEqual({ state: "submitted", item: key })
    const item = result.item
    expect((await rpc("flow", { ...lease, flow: { ...submit, jobID } })).code).toBe("stale")
    const track = { kind: "track", ...project, item }
    expect(await action(track)).toEqual({ state: "generating", item, progress: 35 })
    expect(await inspect()).toEqual({ ...blank, clicks: ["Generate"], prompts: [flowPrompt], submit: 1 })
    await inspect("window.complete()")
    expect(await action(track)).toEqual({ state: "complete", item })
    const download = { kind: "download", ...project, item, resolution: "720p", transferID }
    expect(await action(download)).toEqual({ state: "selecting" })
    expect(await action(download)).toEqual({ state: "downloading" })
    const status = { kind: "downloadStatus", ...project, item, transferID }
    const completed = await waitFor(() => action(status), (reply) => reply.state !== "downloading", "the scoped original file")
    expect(completed).toEqual({ state: "downloaded", transferID, bytes: 20 * 1024 * 1024 + 1 })
    const calls = await worker("boundary")
    expect(calls.downloads).toEqual([{ url: sourceLink, filename: `YCoding/${transferID}.mp4`, saveAs: false, conflictAction: "uniquify" }])
    expect(Number.isSafeInteger(calls.id)).toBe(true)
    expect(calls.searches.length).toBeGreaterThan(0)
    expect(calls.searches).toEqual(Array(calls.searches.length).fill({ id: calls.id }))
    expect(calls.cancellations).toEqual([])
    expect(transferRequests).toEqual([["GET", localURL]])
    const file = Bun.file(join(browser.downloads, "YCoding", `${transferID}.mp4`))
    expect(Buffer.from(await file.arrayBuffer()).equals(transferBytes())).toBe(true)
    expect(await inspect()).toEqual({ ...blank, clicks: ["Generate", "Download"], prompts: [flowPrompt], submit: 1 })
  }

  test("one Generate follows its fresh receipt, never the identical latest tile, then transfers only the original bytes above 20 MiB",
    () => projectTest(originalDownload, { expectedDownloads: 1 }), 60_000)

  test("the owned Flow entry opens exactly one private project and rejects the old observation", () =>
    projectTest(async ({ action, inspect, prepare, stage, lease, jobID }) => {
      const transition = await action({ kind: "prepare", settings: flowSettings })
      expect(transition).toEqual({ state: "preparing", pathname: flowProject })
      expect(await inspect("location.href")).toBe(flowLocation)
      const before = { ...blank, clicks: ["New private project"] }
      expect(await inspect()).toEqual(before)
      const stale = await rpc("flow", { ...lease, flow: { kind: "prepare", settings: flowSettings, jobID } })
      expect(stale).toEqual({ type: "error", id: expect.any(String), code: "stale" })
      lease.pathname = transition.pathname
      const project = await prepare()
      const submit = await stage(project)
      expect(await action(submit)).toEqual({ state: "submitted", item: key })
      expect(await inspect()).toEqual({ ...before, prompts: [flowPrompt], clicks: ["New private project", "Generate"], submit: 1 })
    }, { url: flowEntry }), 30_000)

  test("Flow preflight rejects inaccessible or ambiguous settings and insufficient included credits without a single mutation", () =>
    projectTest(async ({ inspect, action }) => {
      const cases = [
        ["plan", "Google AI Pro", "No subscription", "access"],
        ["privacy", "Private", "Public", "project"],
        ["cost", "Cost: 18 AI credits", "Cost unknown", "credits"],
        ["remaining", "120 included AI credits remaining", "17 included AI credits remaining", "credits"],
        ["model", "Omni Flash 1.2", "Unrelated model", "settings"],
      ]
      await inspect("window.addFrames()")
      for (const [name, previous, value, code] of cases) {
        const field = `document.getElementById(${JSON.stringify(name)})`
        expect(await inspect(`${field}.textContent`)).toBe(previous)
        await inspect(`${field}.textContent = ${JSON.stringify(value)}`)
        expect(await action({ kind: "prepare", settings: flowSettings }), name).toEqual({ state: "failed", code })
        expect(await inspect()).toEqual(blank)
        await inspect(`${field}.textContent = ${JSON.stringify(previous)}`)
      }
      await inspect("document.querySelector('#generate').after(document.querySelector('#generate').cloneNode(true))")
      expect(await action({ kind: "prepare", settings: flowSettings })).toEqual({ state: "failed", code: "ambiguous" })
      expect(await inspect()).toEqual(blank)
    }), 60_000)

  test("changing the visible account between staging and submit consumes the proof and never clicks Generate", () =>
    projectTest(async ({ inspect, action, prepare, stage, lease, jobID }) => {
      const project = await prepare()
      const submit = await stage(project)
      await inspect(`document.querySelector('#account').setAttribute('aria-label','Google Account: Another Tester')`)
      expect(await action(submit)).toEqual({ state: "failed", code: "account" })
      await inspect(`document.querySelector('#account').setAttribute('aria-label','Google Account: Flow Tester')`)
      const observed = await rpc("observe", { ...lease, flowJobID: jobID })
      expect(observed.result.elements).toEqual([])
      const replay = await rpc("flow", { ...lease, revision: observed.result.revision, flow: { ...submit, jobID } })
      expect(replay).toEqual({ type: "error", id: expect.any(String), code: "stale" })
      expect(await inspect()).toEqual({ ...blank, prompts: [flowPrompt] })
    }), 30_000)

  test("two simultaneous identical results without a generation receipt remain uncertain, with no click or download during tracking", () =>
    projectTest(async ({ inspect, action, prepare, stage }) => {
      await inspect("window.ambiguous = true")
      const project = await prepare()
      const submit = await stage(project)
      expect(await action(submit)).toEqual({ state: "submitted" })
      expect(await inspect("Array.from(document.querySelectorAll('article a'), a => a.textContent)")).toEqual([flowPrompt, flowPrompt])
      expect(await action({ kind: "track", ...project })).toEqual({ state: "uncertain" })
      expect(await inspect()).toEqual({ ...blank, clicks: ["Generate"], prompts: [flowPrompt], submit: 1 })
    }), 30_000)

  test("a receipt that existed before submission cannot name the new clip, even with the identical prompt", () =>
    projectTest(async ({ inspect, action, prepare, stage }) => {
      await inspect(`window.ambiguous = true; document.querySelector('#gallery').insertAdjacentHTML('afterend',
        '<div role="status">Generating <a href="${generation}">View generation</a></div>')`)
      const project = await prepare()
      const submit = await stage(project)
      expect(await action(submit)).toEqual({ state: "submitted" })
      expect(await action({ kind: "track", ...project })).toEqual({ state: "uncertain" })
      expect(await inspect()).toEqual({ ...blank, clicks: ["Generate"], prompts: [flowPrompt], submit: 1 })
    }), 30_000)

  test("Flow changes one local control per observation, preserves unspecified audio and refuses to change a paid default", () =>
    projectTest(async ({ inspect, action }) => {
      await inspect(`(() => {
        const six = document.querySelector('#duration')
        const four = six.cloneNode(true)
        four.removeAttribute('id')
        four.innerText = '4 seconds'
        six.setAttribute('aria-pressed', 'false')
        six.before(four)
        six.onclick = () => { four.setAttribute('aria-pressed', 'false'); six.setAttribute('aria-pressed', 'true') }
        const audio = document.querySelector('[role=switch]')
        audio.setAttribute('aria-checked', 'false')
        document.querySelector('header').insertAdjacentHTML('beforeend','<button id="paid">Auto-recharge</button>')
      })()`)
      const settings = { ...flowSettings }
      delete settings.audio
      const prepare = { kind: "prepare", settings }
      expect(await action(prepare)).toEqual({ state: "failed", code: "policy" })
      expect(await inspect()).toEqual(blank)
      await inspect("document.querySelector('#paid').remove()")
      expect(await action(prepare)).toEqual({ state: "preparing" })
      expect(await inspect()).toEqual({ ...blank, clicks: ["6 seconds"] })
      expect(await action(prepare)).toEqual({ state: "ready", settings: { ...settings, audio: false }, estimate: 18, remaining: 120,
        subscription: true, paid: false, account: key, project: key })
      expect(await inspect()).toEqual({ ...blank, clicks: ["6 seconds"] })
    }), 30_000)

  test("Flow cancels only its receipted item, and reports cancellation only on visible acknowledgement", () =>
    projectTest(async ({ inspect, action, prepare, stage }) => {
      const project = await prepare()
      const result = await action(await stage(project))
      expect(result).toEqual({ state: "submitted", item: key })
      await inspect(`document.querySelectorAll('article').forEach(tile => {
        const cancel = document.createElement('button')
        cancel.textContent = 'Cancel generation'
        cancel.onclick = () => { tile.querySelector('p').textContent = 'Cancelled' }
        tile.append(cancel)
      })`)
      expect(await action({ kind: "cancel", ...project, item: result.item })).toEqual({ state: "cancelled" })
      expect(await inspect("Array.from(document.querySelectorAll('article p'), p => p.textContent)")).toEqual(["Cancelled", "Generating"])
      expect(await inspect()).toEqual({ ...blank, clicks: ["Generate", "Cancel generation"], prompts: [flowPrompt], submit: 1 })
    }), 30_000)

  test("Flow resume after detaching the old grant reconciles the held item without another submission or a credit estimate", async () => {
    const held = {}
    const jobID = `vid_${crypto.randomUUID().replaceAll("-", "")}`
    await projectTest(async ({ action, prepare, stage }) => {
      const project = await prepare()
      const submitted = await action(await stage(project))
      expect(submitted).toEqual({ state: "submitted", item: key })
      Object.assign(held, project, { item: submitted.item })
    }, { jobID })
    await projectTest(async ({ inspect, action }) => {
      await inspect(`document.querySelector('#remaining').textContent = '0 included AI credits remaining';
        void window.addTile('${generation}', true); void window.addTile('${otherGeneration}', false); window.complete();
        document.querySelector('#own').insertAdjacentHTML('beforeend','<p>18 AI credits used</p>')`)
      const project = { account: held.account, project: held.project }
      expect(await action({ kind: "prepare", settings: flowSettings, ...project, resume: true })).toEqual({ state: "ready", ...project })
      expect(await action({ kind: "track", ...held })).toEqual({ state: "complete", item: held.item, credits: 18 })
      expect(await inspect()).toEqual(blank)
    }, { jobID })
  }, 45_000)

  test("no acknowledgement means no provider cancellation claim or second cancel attempt", () =>
    projectTest(async ({ inspect, action, prepare, stage }) => {
      const project = await prepare()
      const submitted = await action(await stage(project))
      expect(submitted).toEqual({ state: "submitted", item: key })
      await inspect(`document.querySelector('#own').insertAdjacentHTML('beforeend', '<button type="button">Cancel generation</button>')`)
      expect(await action({ kind: "cancel", ...project, item: submitted.item })).toEqual({ state: "failed", code: "unavailable" })
      expect(await inspect()).toEqual({ ...blank, clicks: ["Generate", "Cancel generation"], prompts: [flowPrompt], submit: 1 })
    }), 30_000)

  test("an upscale, the wrong resolution and an ambiguous pair of originals never start a download", () =>
    projectTest(async ({ inspect, action, prepare, stage }) => {
      const project = await prepare()
      const result = await action(await stage(project))
      expect(result).toEqual({ state: "submitted", item: key })
      const item = result.item
      await inspect("window.complete()")
      expect(await action({ kind: "track", ...project, item })).toEqual({ state: "complete", item })
      const download = { kind: "download", ...project, item, resolution: "720p", transferID }
      expect(await action(download)).toEqual({ state: "selecting" })
      await inspect(`document.querySelector('#own [download]').textContent = 'Original MP4 360p'`)
      expect(await action(download)).toEqual({ state: "failed", code: "download" })
      await inspect(`document.querySelector('#own [download]').textContent = 'Upscale 720p MP4 10 credits'`)
      expect(await action(download)).toEqual({ state: "failed", code: "download" })
      await inspect(`(() => { const first = document.querySelector('#own [download]'); first.textContent = 'Original MP4 720p'; first.after(first.cloneNode(true)) })()`)
      expect(await action(download)).toEqual({ state: "failed", code: "ambiguous" })
      expect(await inspect()).toEqual({ ...blank, clicks: ["Generate", "Download"], prompts: [flowPrompt], submit: 1 })
    }), 30_000)

  test("the exact two ordered PNGs reach their visible start and end zones once and are never echoed as script output", () =>
    projectTest(async ({ inspect, action, prepare, stage, previews }) => {
      const settings = { ...flowSettings, operation: "animate" }
      await inspect("window.addFrames()")
      const project = await prepare(settings)
      const inputs = []
      for (const [index, data] of pngs.entries()) {
        const transferID = String(index + 1).repeat(32)
        const bytes = Buffer.from(data, "base64")
        const digest = new Bun.CryptoHasher("sha256").update(bytes).digest("hex")
        const role = index === 0 ? "first" : "last"
        const start = { kind: "uploadStart", ...project, transferID, role, index, mime: "image/png", bytes: bytes.length, digest }
        expect(await action(start)).toEqual({ state: "uploading", offset: 0 })
        for (const offset of [0, 32]) {
          const part = bytes.subarray(offset, offset === 0 ? 32 : bytes.length)
          expect(await action({ kind: "uploadChunk", transferID, offset, data: part.toString("base64") })).toEqual({ state: "uploading", offset: offset + part.length })
        }
        expect(await inspect("evidence.drops.length")).toBe(index)
        expect(await action({ kind: "uploadEnd", transferID })).toEqual({ state: "uploaded", index, digest })
        expect((await previews()).images).toEqual(["start", "end"].slice(0, index + 1).map((role) => ({
          role: `Add ${role} frame`, visible: true, complete: true, width: 1, height: 1,
        })))
        inputs.push({ index, role, digest })
      }
      const drops = pngs.map((data, index) => ({ role: index === 0 ? "start" : "end", count: 1, type: "image/png", data }))
      expect(await inspect()).toEqual({ ...blank, drops })
      const submit = await stage(project, settings, inputs)
      expect(await action(submit)).toEqual({ state: "submitted", item: key })
      expect(await inspect()).toEqual({ clicks: ["Generate"], prompts: [flowPrompt], submit: 1, drops })
    }), 45_000)

  test("a wrong digest fails before the first frame reaches the visible drop zone", () =>
    projectTest(async ({ inspect, action, prepare }) => {
      const settings = { ...flowSettings, operation: "animate" }
      await inspect("window.addFrames()")
      const project = await prepare(settings)
      const transferID = "2".repeat(32)
      const data = pngs[0]
      const bytes = Buffer.from(data, "base64").length
      expect(await action({ kind: "uploadStart", ...project, transferID, role: "first", index: 0, mime: "image/png", bytes,
        digest: "0".repeat(64) })).toEqual({ state: "uploading", offset: 0 })
      expect(await action({ kind: "uploadChunk", transferID, offset: 0, data })).toEqual({ state: "uploading", offset: bytes })
      expect(await action({ kind: "uploadEnd", transferID })).toEqual({ state: "failed", code: "transfer" })
      expect(await inspect()).toEqual(blank)
    }), 30_000)
})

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

async function launch(profile, downloads) {
  if (downloads) {
    await mkdir(join(profile, "Default"), { recursive: true })
    await mkdir(downloads, { recursive: true })
    await writeFile(join(profile, "Default", "Preferences"), JSON.stringify({ download: { default_directory: downloads, prompt_for_download: false } }))
  }
  await mkdir(join(profile, "NativeMessagingHosts"), { recursive: true })
  await writeFile(join(profile, "NativeMessagingHosts", "com.ycoding.extension.json"), JSON.stringify({
    name: "com.ycoding.extension", description: "Attended control fixture", path: state.launcher, type: "stdio",
    allowed_origins: ["chrome-extension://gdhiogddidamidlaagllklagfnghpjmn/"],
  }))
  await rm(join(profile, "DevToolsActivePort"), { force: true })
  const browser = Bun.spawn([chrome, "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--use-mock-keychain",
    ...(downloads ? ["--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1", "--no-proxy-server"] : []),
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
