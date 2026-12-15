import { candidateTab, ChromeFault, createChromeController, sameTab, storedLink } from "./controller.js"
import { createDiscovery, pair } from "./discovery.js"
import { createChromeKernel } from "./kernel.js"

const handshakeVersion = 2
const maxFrame = 262_144
const requestLimit = 2048
const storageKey = "connection"
const reconnectAlarm = "ycoding-reconnect"
const retryDelays = [1000, 2000, 5000, 10_000, 20_000, 30_000]
const closeRejected = 4401
const closeBusy = 4409
const api = chrome
const kernel = createChromeKernel(api)
const discover = createDiscovery(api)
const controller = createChromeController(kernel, {
  revoked: (event) => send(channel, { type: "revoked", ...event }),
  paused: (event) => send(channel, { type: "paused", ...event }),
  resumed: (event) => send(channel, { type: "resumed", ...event }),
})
const operations = new Set(["inventory", "attach", "observe", "perform", "preview", "resume", "run", "cancelRun", "detach"])
const safeCodes = new Set(["consent", "ownership", "stale", "stopped", "busy", "invalid", "unavailable", "cleanup", "marker",
  "unsupported", "sensitive", "captcha", "policy", "permission", "target_lost", "confirmation_required", "paused"])
const pages = new Set(["/popup.html", "/panel.html"])
const choices = new Map()
let channel
let status = "idle"
let attempt = 0
let retryTimer
let pairing = false
let pairingChoice
let forgetting = false
let revokingRoutine = false
let routineSuppressed = false
let linkRevision = 0

function code(error) {
  return error instanceof ChromeFault && safeCodes.has(error.code) ? error.code : "unavailable"
}

async function load() {
  const stored = storedLink((await api.storage.local.get(storageKey))[storageKey])
  if (stored.discarded) await save(stored.link)
  return stored.link
}

function save(value) {
  return api.storage.local.set({ [storageKey]: value })
}

function profileLabel() {
  const version = /Chrome\/([0-9]+)/.exec(navigator.userAgent)?.[1]
  return version ? `Chrome ${version}` : "Chrome"
}

function send(current, frame) {
  if (!current || current !== channel || current.socket.readyState !== WebSocket.OPEN) return false
  const text = JSON.stringify(frame)
  if (new TextEncoder().encode(text).length > maxFrame || current.socket.bufferedAmount > maxFrame) {
    current.socket.close()
    return false
  }
  try {
    current.socket.send(text)
    return true
  } catch {
    current.socket.close()
    return false
  }
}

function open(service, first, routine, choice) {
  const { address } = service
  const url = new URL(address)
  url.protocol = "ws:"
  url.pathname = "/api/interaction/chrome/connect"
  const socket = new WebSocket(url)
  const current = { socket, first, routine, choice, service: { address, serviceChannel: service.serviceChannel }, ready: false, opened: false, seen: new Set() }
  channel = current
  status = first.type === "enroll" ? "enrolling" : first.type === "forget" ? "forgetting" : attempt ? "reconnecting" : "connecting"
  current.timer = setTimeout(() => socket.close(), 10_000)
  socket.addEventListener("open", () => {
    current.opened = true
    send(current, { ...first, version: handshakeVersion })
  }, { once: true })
  socket.addEventListener("message", ({ data }) => { void receive(current, data) })
  socket.addEventListener("close", ({ code: closeCode }) => { void closed(current, closeCode) }, { once: true })
}

async function closed(current, closeCode) {
  if (channel !== current) return
  linkRevision++
  choices.clear()
  channel = undefined
  clearTimeout(current.timer)
  clearInterval(current.ping)
  void controller.reset("disconnected")
  const saved = current.service
  if (current.first.type === "forget") {
    if (closeCode === closeRejected) {
      await save({ address: saved.address })
      await api.alarms.clear(reconnectAlarm)
      status = "idle"
      return
    }
    status = "forgetting"
    return retry()
  }
  if (current.first.type === "enroll" && !current.ready) {
    status = closeCode === closeBusy ? "busy" : closeCode === closeRejected ? "denied" : current.opened ? "handshakeError" : "unreachable"
    return
  }
  if (closeCode === closeRejected) {
    await save({ address: saved.address })
    await api.alarms.clear(reconnectAlarm)
    status = "rejected"
    return
  }
  status = closeCode === closeBusy ? "busy" : "offline"
  retry()
}

function retry() {
  clearTimeout(retryTimer)
  retryTimer = setTimeout(() => { void resume() }, retryDelays[Math.min(attempt, retryDelays.length - 1)])
  attempt++
}

async function resume() {
  if (channel || forgetting || revokingRoutine) return
  const revision = linkRevision
  const saved = await load()
  if (channel) return
  if (!saved.forget && (!saved.credential || !saved.profileID)) return
  if (!await api.alarms.get(reconnectAlarm)) await api.alarms.create(reconnectAlarm, { periodInMinutes: 0.5 })
  const service = await discover()
  if (channel || forgetting || revokingRoutine || revision !== linkRevision) return
  if (service.error || saved.serviceChannel && saved.serviceChannel !== "manual" && saved.serviceChannel !== service.serviceChannel) {
    status = saved.forget ? "forgetting" : service.error ?? "offline"
    return retry()
  }
  if (saved.forget) return open(service, { type: "forget", extensionID: api.runtime.id, ...saved.forget })
  open(service, { type: "authenticate", extensionID: api.runtime.id, profileID: saved.profileID, credential: saved.credential },
    routineSuppressed ? undefined : saved.routine)
}

async function receive(current, raw) {
  if (channel !== current) return
  if (typeof raw !== "string" || new TextEncoder().encode(raw).length > maxFrame) {
    current.socket.close()
    return
  }
  let frame
  try { frame = JSON.parse(raw) } catch { current.socket.close(); return }
  if (!frame || typeof frame !== "object") {
    current.socket.close()
    return
  }
  if (current.authenticating) await current.authenticating
  if (channel !== current) return
  if (!current.ready) {
    current.authenticating = authenticated(current, frame).catch(() => current.socket.close())
    await current.authenticating
    current.authenticating = undefined
    return
  }
  if (frame.type === "pending") {
    const selection = frame.input?.selection
    if (frame.input?.purpose === "attach" && (selection?.platform !== "chrome" ||
      selection.mode !== undefined && !["owned", "tab"].includes(selection.mode) ||
      Object.keys(selection).some((key) => !["platform", "mode", "url"].includes(key)))) {
      current.socket.close()
      return
    }
    try { controller.offer({ ...frame.input, mode: frame.input?.selection?.mode, url: frame.input?.selection?.url }) }
    catch { current.socket.close() }
    return
  }
  if (frame.type === "cancel") {
    if (frame.input) await controller.cancel(frame.input).catch(() => console.warn("Chrome control cleanup was not confirmed"))
    return
  }
  if (frame.type !== "request" || typeof frame.id !== "string" || frame.id.length !== 36 || !operations.has(frame.op) ||
    !frame.input || typeof frame.input !== "object" || !Number.isSafeInteger(frame.deadline) ||
    current.seen.has(frame.id) || current.seen.size >= requestLimit) {
    current.socket.close()
    return
  }
  current.seen.add(frame.id)
  try {
    if (Date.now() >= frame.deadline && frame.op !== "detach" && frame.op !== "cancelRun") throw new ChromeFault("stopped")
    const input = { ...frame.input, deadline: frame.deadline }
    const result = await controller[frame.op](input)
    if (!send(current, { type: "result", id: frame.id, result: result ?? null })) return
    if (frame.op === "inventory") {
      const proof = await controller.routineProof(input)
      if (proof && !send(current, { type: "approved", proof })) current.socket.close()
    }
  } catch (error) {
    send(current, { type: "error", id: frame.id, code: code(error) })
  }
}

async function authenticated(current, frame) {
  const enrolling = current.first.type === "enroll"
  if (frame.type !== "authenticated" || frame.version !== handshakeVersion ||
    (enrolling ? typeof frame.credential !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(frame.credential) : frame.credential !== undefined)) {
    current.socket.close()
    return
  }
  if (enrolling || current.first.type === "authenticate") {
    const link = { ...current.service, profileID: current.first.profileID, credential: enrolling ? frame.credential : current.first.credential }
    if (current.routine) link.routine = current.routine
    await save(link)
    current.link = link
  }
  if (channel !== current) return
  if (current.routine && !routineSuppressed) controller.allowRoutine(current.choice?.tab)
  current.choice = undefined
  current.ready = true
  clearTimeout(current.timer)
  clearTimeout(retryTimer)
  attempt = 0
  status = "connected"
  current.ping = setInterval(() => send(current, { type: "ping" }), 20_000)
  if (enrolling) await api.alarms.create(reconnectAlarm, { periodInMinutes: 0.5 })
}

async function connect(message) {
  if (pairing || forgetting || revokingRoutine) throw new ChromeFault("busy")
  pairing = true
  const revision = linkRevision
  const current = channel
  try {
    const saved = await load()
    if (saved.forget || revision !== linkRevision || current !== channel) throw new ChromeFault("busy")
    if (message.type === "reconnect" && saved.credential && !current) return await resume()
    if (message.type !== (saved.credential ? "allowRoutine" : "connect") || !["owned", "owned-and-tab"].includes(message.scope) ||
      !Number.isSafeInteger(message.windowId) || (saved.credential ? !current?.ready : current)) throw new ChromeFault("invalid")
    const choice = message.scope === "owned-and-tab" ? choices.get(message.windowId) : undefined
    if (message.scope === "owned-and-tab") {
      if (!choice || message.choice !== choice.id) throw new ChromeFault("consent")
      pairingChoice = choice
      const [tab] = await api.tabs.query({ active: true, windowId: message.windowId })
      if (current !== channel || revision !== linkRevision || !choice.tab || !sameTab(tab, choice.tab)) throw new ChromeFault("stale")
    }
    if (current) {
      const link = { ...current.link, routine: "owned-v1" }
      await save(link)
      if (current !== channel) throw new ChromeFault("stopped")
      current.link = link
      routineSuppressed = false
      controller.allowRoutine(choice?.tab)
      return
    }
    status = "enrolling"
    const service = await pair(api)
    if (channel || revision !== linkRevision) return
    if (service.error) {
      status = service.error
      return
    }
    clearTimeout(retryTimer)
    attempt = 0
    routineSuppressed = false
    open(service, { type: "enroll", profileID: service.profileID, profileLabel: profileLabel() }, "owned-v1", choice)
  } finally {
    pairingChoice = undefined
    pairing = false
  }
}

async function revokeRoutine() {
  if (pairing || forgetting || revokingRoutine) throw new ChromeFault("busy")
  revokingRoutine = true
  routineSuppressed = true
  const revision = ++linkRevision
  choices.clear()
  const current = channel
  const cleanup = controller.revokeRoutine().then(() => true, () => false)
  try {
    await current?.authenticating
    const saved = await load()
    if (revision !== linkRevision || !saved.credential || saved.forget) throw new ChromeFault("unavailable")
    delete saved.routine
    if (current) {
      current.routine = undefined
      current.choice = undefined
      if (current.link) delete current.link.routine
    }
    await save(saved)
    if (!await cleanup) throw new ChromeFault("cleanup")
  } finally {
    await cleanup
    revokingRoutine = false
  }
}

async function forget() {
  if (forgetting || revokingRoutine) throw new ChromeFault("busy")
  forgetting = true
  try {
    await disconnectProfile()
  } finally {
    forgetting = false
  }
  await resume()
}

async function disconnectProfile() {
  linkRevision++
  choices.clear()
  clearTimeout(retryTimer)
  attempt = 0
  const current = channel
  channel = undefined
  clearTimeout(current?.timer)
  clearInterval(current?.ping)
  current?.socket.close()
  await controller.reset("stopped")
  const saved = await load()
  if (!saved.credential || !saved.profileID) {
    await save({ address: saved.address })
    await api.alarms.clear(reconnectAlarm)
    status = "idle"
    return
  }
  await save({ address: saved.address, serviceChannel: saved.serviceChannel, forget: { profileID: saved.profileID, credential: saved.credential } })
}

async function openPanel(leaseID) {
  if (!controller.lease(leaseID)) throw new ChromeFault("ownership")
  const base = api.runtime.getURL("panel.html")
  const windows = await api.windows.getAll({ populate: true, windowTypes: ["popup"] })
  await Promise.all(windows.filter((item) => item.tabs?.some((tab) => tab.url?.startsWith(base))).map((item) => api.windows.remove(item.id)))
  await api.windows.create({ url: `${base}?lease=${encodeURIComponent(leaseID)}`, type: "popup", width: 360, height: 480, focused: false })
}

async function onLocal(message, page) {
  const current = channel
  if (["connect", "allowRoutine", "reconnect"].includes(message?.type)) {
    if (page !== "/popup.html") throw new ChromeFault("invalid")
    await connect(message)
    return { status }
  }
  if (message?.type === "revokeRoutine") {
    if (page !== "/popup.html") throw new ChromeFault("invalid")
    await revokeRoutine()
    return { status }
  }
  if (message?.type === "forget") {
    await forget()
    return { status }
  }
  if (message?.type === "panel") return { status, lease: controller.lease(message.leaseID) }
  if (message?.type === "stop") {
    await controller.detach(message)
    return { status }
  }
  if (message?.type === "takeover") return { status, done: controller.takeover(message) }
  if (message?.type === "resume") return { status, done: await controller.resume(message, true) }
  if (message?.type === "glance") return { status, frame: await controller.glance(message) }
  if (message?.type === "capture") {
    if (page !== "/panel.html" || !current?.ready) throw new ChromeFault("unavailable")
    const lease = controller.lease(message.leaseID)
    const capture = await controller.capture(message)
    if (!lease || !send(current, { type: "capture", leaseID: lease.leaseID, epoch: lease.epoch, capture })) throw new ChromeFault("unavailable")
    return { status }
  }
  if (message?.type === "openPanel") {
    await openPanel(message.leaseID)
    return { status }
  }
  const windowId = page === "/popup.html" && Number.isSafeInteger(message?.windowId) ? message.windowId : undefined
  const [tab] = windowId === undefined ? [] : await api.tabs.query({ active: true, windowId })
  if (!tab || current !== channel) throw new ChromeFault("unavailable")
  const selection = { tabId: tab.id, windowId: tab.windowId }
  const state = controller.localState(selection)
  if (message?.type === "status") {
    const saved = await load()
    if (current !== channel) throw new ChromeFault("unavailable")
    const eligible = tab.groupId === -1 && candidateTab(tab)
    const prior = choices.get(windowId)
    if (!eligible) choices.delete(windowId)
    if (eligible && (!prior?.tab || !sameTab(tab, prior.tab))) choices.set(windowId, { id: crypto.randomUUID(), tab })
    return { status, authorized: !!saved.credential, savedRoutine: !!saved.routine, choice: choices.get(windowId)?.id, ...state }
  }
  if (!current?.ready) throw new ChromeFault("unavailable")
  if (message?.type === "approve") {
    const proof = controller.approve(message, selection)
    if (!send(current, { type: "approved", proof })) throw new ChromeFault("unavailable")
    return { status }
  }
  if (message?.type === "reject") {
    if (!state.pending.some((request) => request.candidateID === message.candidateID && request.sessionID === message.sessionID) ||
      !controller.dismiss(message)) throw new ChromeFault("consent")
    send(current, { type: "rejected", candidateID: message.candidateID })
    return { status }
  }
  throw new ChromeFault("invalid")
}

api.runtime.onMessage.addListener((message, sender, reply) => {
  const url = typeof sender.url === "string" && URL.canParse(sender.url) ? new URL(sender.url) : undefined
  if (sender.id !== api.runtime.id || url?.protocol !== "chrome-extension:" || url.hostname !== api.runtime.id || !pages.has(url.pathname)) return false
  void onLocal(message, url.pathname).then((result) => reply({ ok: true, ...result }), (error) => reply({ ok: false, code: code(error) }))
  return true
})

function discardChoice(id) {
  if (pairingChoice?.tab?.id === id) pairingChoice.tab = undefined
  if (channel?.choice?.tab?.id === id) channel.choice.tab = undefined
  for (const [windowId, choice] of choices) {
    if (choice.tab && choice.tab.id !== id) continue
    choices.delete(windowId)
    choice.tab = undefined
  }
}

function lost(id) {
  discardChoice(id)
  controller.invalidate(id, "target_lost")
}

function groupChanged(group, removed = false) {
  if (!removed && group.title === "YCoding control" && group.color === "green" && !group.collapsed) return
  const members = kernel.targetsInGroup(group.id)
  kernel.forgetGroup(group.id)
  for (const id of members) if (!kernel.groupingChange(id)) lost(id)
}

api.tabs.onActivated.addListener(({ tabId }) => controller.activated(tabId))
api.tabs.onUpdated.addListener((id, change) => {
  if (change.pinned !== undefined || change.discarded !== undefined) lost(id)
  if ((change.url !== undefined || change.status === "loading") && !kernel.ownedChange(id)) lost(id)
  if (change.groupId !== undefined) {
    const members = kernel.targetsInGroup(change.groupId)
    if (kernel.foreignMember(change.groupId, id)) for (const member of members) lost(member)
    if (!kernel.groupingChange(id, change.groupId)) lost(id)
  }
})
api.tabs.onCreated.addListener((tab) => {
  const members = kernel.targetsInGroup(tab.groupId)
  if (kernel.foreignMember(tab.groupId, tab.id)) for (const member of members) lost(member)
})
api.tabs.onRemoved.addListener(lost)
api.tabs.onMoved.addListener((id) => {
  discardChoice(id)
  controller.moved(id)
})
api.tabs.onDetached.addListener((id) => lost(id))
api.tabs.onAttached.addListener((id) => lost(id))
api.tabs.onReplaced.addListener((_added, removed) => lost(removed))
api.debugger.onEvent.addListener((source, method, params) => kernel.nativeEvent(source, method, params))
api.debugger.onDetach.addListener(({ tabId }, reason) => {
  kernel.nativeDetached(tabId)
  controller.invalidate(tabId, reason === "canceled_by_user" ? "cancelled" : "target_lost")
})
api.tabGroups.onUpdated.addListener((group) => groupChanged(group))
api.tabGroups.onRemoved.addListener((group) => groupChanged(group, true))
api.runtime.onStartup.addListener(() => { void resume() })
api.runtime.onInstalled.addListener(() => { void resume() })
api.alarms.onAlarm.addListener((alarm) => { if (alarm.name === reconnectAlarm) void resume() })
void kernel.recover().finally(resume)
