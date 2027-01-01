import { redactText, redactURL } from "./redact.js"
import { flowChunkSize, flowJobID, flowRole, flowURL, validFlowRequest, validFlowResult } from "./flow.js"

const maxTargets = 64
const maxCalls = 512
const maxConsentMs = 120_000
const maxLeaseMs = 15 * 60_000
const pauseHandoffs = new Set(["captcha", "sensitive"])
const controls = new Set(["attended", "show_me"])
const pointCounts = { pointer: [1, 1], label: [1, 1], freehand: [2, 256], arrow: [2, 256], rectangle: [2, 256], circle: [2, 256], underline: [2, 256] }
const overlays = new Set(["spotlight", ...Object.keys(pointCounts), "clear"])
const overlayFields = new Set(["kind", "elementID", "label", "points", "id", "expiresMs"])
const overlayID = /^[A-Za-z0-9_-]{1,64}$/
const maxOverlayLabel = 128
const unit = (value) => typeof value === "number" && value >= 0 && value <= 1
const doubleEscapeMs = 1000
const label = /^[^\u0000-\u001f\u007f]{0,256}$/u
const secret = /^[A-Za-z0-9_-]{43}$/
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/

export class ChromeFault extends Error {
  constructor(code) {
    super(code)
    this.code = code
  }
}

export function pageURL(raw) {
  if (typeof raw !== "string" || raw.length > 2048 || /[\s\\]/u.test(raw)) return undefined
  try {
    const url = new URL(raw)
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return undefined
    return url
  } catch {
    return undefined
  }
}

export function validAddress(address) {
  return typeof address === "string" && /^http:\/\/127\.0\.0\.1:[1-9][0-9]{0,4}\/?$/.test(address) && URL.canParse(address)
}

export function storedLink(raw) {
  const saved = raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {}
  const profileID = secret.test(saved.profileID ?? "") ? saved.profileID : undefined
  const credential = profileID && secret.test(saved.credential ?? "") ? saved.credential : undefined
  const forget = secret.test(saved.forget?.profileID ?? "") && secret.test(saved.forget?.credential ?? "") ?
    { profileID: saved.forget.profileID, credential: saved.forget.credential } : undefined
  const serviceChannel = typeof saved.serviceChannel === "string" && /^[a-zA-Z0-9_-]{1,64}$/.test(saved.serviceChannel) ? saved.serviceChannel : undefined
  const link = Object.fromEntries(Object.entries({ serviceChannel, address: validAddress(saved.address) ? saved.address : undefined, profileID, credential, forget })
    .filter(([, value]) => value !== undefined))
  const discarded = (raw !== undefined && saved !== raw) || Object.entries(saved).some(([key, value]) => value !== undefined && !(key in link))
  return { link, discarded }
}

function scriptRun(input) {
  if (!["script", "code"].includes(input.mode) || typeof input.source !== "string" || input.source.length < 1 || input.source.length > 65_536 ||
    !Number.isSafeInteger(input.timeoutMs) || input.timeoutMs < 100 || input.timeoutMs > 60_000) return undefined
  return { mode: input.mode, source: input.source, timeoutMs: input.timeoutMs }
}

export function candidateTab(tab) {
  return tab && Number.isSafeInteger(tab.id) && Number.isSafeInteger(tab.windowId) && !tab.pinned &&
    !tab.incognito && !tab.discarded && !tab.pendingUrl && !!pageURL(tab.url)
}

export function sameTab(tab, target) {
  return candidateTab(tab) && tab.id === target.id && tab.windowId === target.windowId &&
    tab.groupId === target.groupId && tab.url === target.url && tab.index === target.index
}

function expectation(value, action) {
  if (value === undefined) return undefined
  if (!value || typeof value !== "object" || Array.isArray(value)) return null
  const keys = Object.keys(value)
  if (!keys.length || keys.some((key) => !["elementID", "role", "label", "value", "absent"].includes(key))) return null
  if (!action.elementID || (value.elementID !== undefined && value.elementID !== action.elementID)) return undefined
  if (value.absent !== undefined && value.absent !== true) return null
  if (["role", "label", "value"].some((key) => value[key] !== undefined &&
    (typeof value[key] !== "string" || value[key].length > 256 || /[\u0000-\u001f\u007f]/u.test(value[key])))) return null
  const verify = Object.fromEntries(["role", "label", "value", "absent"].filter((key) => value[key] !== undefined).map((key) => [key, value[key]]))
  return Object.keys(verify).length ? verify : undefined
}

function observationCheck(value) {
  if (!value || typeof value !== "object" || !uuid.test(value.anchor ?? "")) return undefined
  const keys = Object.keys(value)
  if (keys.length !== 2) return undefined
  if (value.absent === true && keys.includes("absent")) return { anchor: value.anchor, absent: true }
  if (typeof value.value === "string" && value.value.length <= 256 && !/[\u0000-\u001f\u007f]/u.test(value.value) && keys.includes("value"))
    return { anchor: value.anchor, value: value.value }
  return undefined
}

export function chromeAction(value) {
  if (!value || value.platform !== "chrome" || (value.destructive !== undefined && value.destructive !== true)) return undefined
  const keys = value.type === "click" ? ["elementID"] : value.type === "fill" ? ["elementID", "text"] :
    value.type === "scroll" ? ["deltaY"] : value.type === "navigate" ? ["url"] : undefined
  if (!keys || Object.keys(value).some((key) => !keys.includes(key) && !["platform", "type", "destructive"].includes(key))) return undefined
  if (keys.includes("elementID") && !uuid.test(value.elementID ?? "")) return undefined
  if (value.type === "fill" && (typeof value.text !== "string" || value.text.length > 4096 || /[\u0000-\u001f\u007f]/u.test(value.text))) return undefined
  if (value.type === "scroll" && (!Number.isSafeInteger(value.deltaY) || Math.abs(value.deltaY) > 10_000)) return undefined
  if (value.type === "navigate" && !pageURL(value.url)) return undefined
  const { platform, type, destructive, elementID, text, deltaY, url } = value
  return JSON.stringify([platform, type, destructive ?? null, elementID ?? null, text ?? null, deltaY ?? null, url ?? null])
}

export function createChromeController(platform, { now = Date.now, revoked, paused = () => {}, resumed = () => {} }) {
  const requests = new Map()
  const leases = new Map()
  const cleanup = new Set()
  const closed = new Map()
  const challenges = new Set()
  const attaching = new Set()
  let connection = 0
  let epoch = 0

  function clearPending(request) {
    if (requests.get(request.candidateID) !== request) return
    requests.delete(request.candidateID)
    clearTimeout(request.timer)
  }

  function close(lease, reason) {
    if (!leases.delete(lease.id)) return Promise.resolve()
    clearTimeout(lease.timer)
    for (const run of lease.runs.values()) run.abort()
    cleanup.add(lease.target.tabId)
    revoked({ leaseID: lease.id, epoch: lease.epoch, reason })
    const closing = Promise.resolve().then(() => platform.detach(lease.target, reason)).finally(() => cleanup.delete(lease.target.tabId))
    closed.set(lease.id, { epoch: lease.epoch, sessionID: lease.sessionID, closing })
    if (closed.size > 16) closed.delete(closed.keys().next().value)
    return closing
  }

  function pause(lease, reason) {
    if (leases.get(lease.id) !== lease || lease.paused === reason) return
    lease.paused = reason
    lease.target.held = reason
    if (lease.flow) clearFlow(lease)
    if (reason === "user_takeover") for (const run of lease.runs.values()) run.abort()
    lease.refs.clear()
    lease.awaitingObservation = true
    if (lease.control) void Promise.resolve().then(() => platform.present?.(lease.target)).catch(() => {})
    paused({ leaseID: lease.id, epoch: lease.epoch, reason })
  }

  function userInput(lease, kind) {
    if (leases.get(lease.id) !== lease) return
    if (kind === "escape") {
      const previous = lease.escapeAt
      lease.escapeAt = now()
      if (previous !== undefined && lease.escapeAt - previous <= doubleEscapeMs) {
        void close(lease, "stopped").catch(() => {})
        return
      }
    }
    pause(lease, "user_takeover")
  }

  function summary(lease) {
    return { sessionID: lease.sessionID, leaseID: lease.id, epoch: lease.epoch, label: lease.publicTarget.label,
      sessionLabel: lease.sessionLabel, paused: lease.paused, tabId: lease.target.tabId, windowId: lease.target.windowId,
      ...(lease.control ? { control: lease.control } : {}) }
  }

  async function capture(input, operation) {
    const lease = requireLease(input)
    if (lease.busy || lease.capturing) throw new ChromeFault("busy")
    const fence = () => { if (leases.get(lease.id) !== lease || now() >= lease.expiresAt) throw new ChromeFault("stopped") }
    lease.capturing = true
    try {
      fence()
      const shot = await platform.capture(lease.target, fence)
      fence()
      if (!shot?.frame) throw new ChromeFault("sensitive")
      return operation(lease, shot)
    } finally {
      lease.capturing = false
    }
  }

  function invalidate(tabId, reason) {
    for (const request of requests.values()) {
      if (request.approval?.selection.tabId === tabId || request.lease?.target.tabId === tabId) clearPending(request)
      for (const [id, candidate] of request.targets) if (candidate.tab?.id === tabId) request.targets.delete(id)
    }
    for (const lease of leases.values()) {
      if (lease.target.tabId === tabId) void close(lease, reason).catch(() => {})
    }
  }

  function reset(reason = "disconnected") {
    connection++
    for (const request of requests.values()) clearPending(request)
    challenges.clear()
    return Promise.allSettled([...leases.values()].map((lease) => close(lease, reason)))
  }

  function requireLease(input) {
    const lease = leases.get(input.leaseID)
    if (!lease || lease.epoch !== input.epoch || lease.sessionID !== input.sessionID) throw new ChromeFault("ownership")
    return lease
  }

  function requireRequest(input) {
    const request = requests.get(input.candidateID)
    if (!request || request.sessionID !== input.sessionID || now() >= request.expiresAt) throw new ChromeFault("consent")
    return request
  }

  function flowTarget(lease) {
    const url = flowURL(lease.target.url)
    if (!url || lease.publicTarget.kind !== "chrome-owned" || !lease.target.owned || lease.control || lease.target.control ||
      url.origin !== lease.publicTarget.origin || url.origin !== lease.target.origin || url.pathname !== lease.target.pathname ||
      url.pathname !== lease.publicTarget.pathname || !lease.target.document) throw new ChromeFault("policy")
  }

  function clearFlow(lease) {
    lease.flow.upload = undefined
    lease.flow.proof = undefined
    platform.clearFlow?.(lease.target)
  }

  function admitFlow(lease, request) {
    const job = lease.flow
    if (!job || lease.revision <= 1) throw new ChromeFault("stale")
    if (job.id !== request.jobID) throw new ChromeFault("ownership")
    if (request.kind === "uploadChunk" || request.kind === "uploadEnd") {
      const upload = job.upload
      if (!upload || upload.revision !== lease.revision || upload.transferID !== request.transferID) throw new ChromeFault("stale")
      if (request.kind === "uploadEnd" ? upload.offset !== upload.bytes :
        request.offset !== upload.offset || request.offset + flowChunkSize(request.data) > upload.bytes) {
        clearFlow(lease)
        throw new ChromeFault("invalid")
      }
      return
    }
    if (lease.awaitingObservation || job.upload) throw new ChromeFault("stale")
    const ready = job.ready
    if (request.kind === "prepare") {
      if (job.submitted || job.inputs.length || job.resume !== undefined && job.resume !== !!request.resume) throw new ChromeFault("stale")
      job.resume = !!request.resume
      job.ready = undefined
    } else {
      if (!ready) throw new ChromeFault("stale")
      if (request.project !== ready.project || request.account !== ready.account) throw new ChromeFault("ownership")
      if (["select", "uploadStart", "stage", "submit"].includes(request.kind)) {
        if (job.resume || job.submitted) throw new ChromeFault("stale")
        if (request.kind === "submit") {
          if (!job.proof || job.proof !== request.proof) throw new ChromeFault("stale")
          job.submitted = true
        } else if (request.kind === "stage") {
          if (request.estimate !== ready.estimate || Object.keys(request.settings).some((key) => request.settings[key] !== ready.settings[key]) ||
            request.inputs.length !== job.inputs.length || request.inputs.some((input, index) =>
              Object.keys(input).some((key) => input[key] !== job.inputs[index][key]))) throw new ChromeFault("stale")
        } else if (request.index !== job.inputs.length || flowRole(ready.settings.operation, request.index) !== request.role ||
          request.transferID && job.transfers.has(request.transferID)) throw new ChromeFault("stale")
      } else {
        if (job.resume ? !request.item : !job.submitted) throw new ChromeFault("stale")
        if (job.item && request.item && job.item !== request.item || !job.item && !job.resume && request.item) throw new ChromeFault("ownership")
        if (request.kind === "download" && (!job.complete || request.resolution !== job.resolution || job.download || job.transfers.has(request.transferID)))
          throw new ChromeFault("stale")
        if (request.kind === "downloadStatus" && job.download !== request.transferID) throw new ChromeFault("stale")
        if (request.kind === "cancel") {
          if (job.cancelled || job.complete) throw new ChromeFault("stale")
          job.cancelled = true
        }
      }
    }
    job.proof = undefined
    lease.awaitingObservation = true
    lease.verification = undefined
    lease.refs.clear()
  }

  function settleFlow(lease, request, result) {
    const job = lease.flow
    if (!validFlowResult(request, result)) throw new ChromeFault("invalid")
    if (result.state === "paused") pause(lease, result.reason)
    if (result.state === "failed") {
      clearFlow(lease)
      if (request.kind === "downloadStatus") job.download = undefined
    }
    if (result.state === "preparing" && result.pathname) {
      if (lease.publicTarget.pathname.includes("/project/") || result.pathname !== lease.target.pathname ||
        lease.target.origin !== lease.publicTarget.origin || flowURL(lease.target.url)?.pathname !== result.pathname)
        throw new ChromeFault("target_lost")
      lease.publicTarget = { ...lease.publicTarget, pathname: result.pathname, url: lease.target.url }
    }
    if (result.state === "ready") {
      job.ready = result
      job.resolution = request.settings.resolution
    }
    if (result.state === "uploading") {
      if (request.kind === "uploadStart") {
        job.upload = { ...request, revision: lease.revision }
        job.transfers.add(request.transferID)
      }
      job.upload.offset = result.offset
    }
    if (result.state === "uploaded") {
      if (job.upload?.digest !== result.digest || job.upload.index !== result.index) throw new ChromeFault("invalid")
      job.inputs.push({ index: result.index, role: job.upload.role, digest: result.digest })
      job.upload = undefined
    }
    if (result.state === "selected") job.inputs.push({ index: result.index, role: "source", item: result.item })
    if (result.state === "staged") job.proof = result.proof
    if (result.item && result.state !== "selected") {
      if (job.item && job.item !== result.item) throw new ChromeFault("invalid")
      job.item = result.item
    }
    if (result.state === "complete") job.complete = true
    if (result.state === "downloading") {
      job.download = request.transferID
      job.transfers.add(request.transferID)
    }
    if (result.state === "downloaded") job.download = undefined
    return result
  }

  async function withLease(input, operation, whilePaused = false) {
    const lease = requireLease(input)
    if (lease.paused && !whilePaused) throw new ChromeFault("paused")
    if (input.revision !== lease.revision) throw new ChromeFault("stale")
    if (input.intent !== undefined && (!Number.isSafeInteger(input.intent) || input.intent < 0)) throw new ChromeFault("invalid")
    if (lease.busy) throw new ChromeFault("busy")
    const fence = () => {
      if (leases.get(lease.id) !== lease || now() >= Math.min(lease.expiresAt, input.deadline ?? Infinity))
        throw new ChromeFault("stopped")
      if (input.intent < lease.intent) throw new ChromeFault("stale")
    }
    lease.busy = true
    try {
      fence()
      const valid = await Promise.resolve().then(() => platform.verify(lease.target, fence)).catch(() => false)
      fence()
      if (!valid) {
        void close(lease, "changed").catch(() => {})
        throw new ChromeFault("stale")
      }
      return await operation(lease, fence)
    } finally {
      lease.busy = false
    }
  }

  return {
    offer(input) {
      const expiresIn = input.expiresAt - now()
      if (!uuid.test(input.candidateID ?? "") || typeof input.sessionID !== "string" || !input.sessionID || input.sessionID.length > 256 ||
        !Number.isSafeInteger(input.expiresAt) || expiresIn <= 0 || expiresIn > maxConsentMs ||
        (input.sessionLabel !== undefined && (typeof input.sessionLabel !== "string" || !label.test(input.sessionLabel))) ||
        challenges.has(input.candidateID) || challenges.size >= maxCalls || requests.size >= 8) throw new ChromeFault("consent")
      const mode = input.mode ?? "tab"
      const control = input.control
      if (control !== undefined && (!controls.has(control) || mode !== "tab" || input.purpose !== "attach")) throw new ChromeFault("invalid")
      if (!["tab", "owned"].includes(mode) || (mode === "owned" && !pageURL(input.url)) ||
        (mode === "tab" && input.url !== undefined) || !["attach", "confirm"].includes(input.purpose) ||
        (input.purpose === "confirm" && (!uuid.test(input.targetID ?? "") || !Number.isSafeInteger(input.revision) ||
          !chromeAction(input.action)))) throw new ChromeFault("invalid")
      const { candidateID, sessionID, sessionLabel, expiresAt, purpose, targetID, revision, action, url } = input
      const request = { candidateID, sessionID, sessionLabel, expiresAt, purpose, targetID, revision, action, url, mode, control,
        connection, targets: new Map() }
      request.timer = setTimeout(() => clearPending(request), expiresIn)
      request.timer.unref?.()
      challenges.add(input.candidateID)
      requests.set(input.candidateID, request)
    },

    async inventory(input) {
      const request = requireRequest(input)
      if (request.expiresAt !== input.expiresAt || request.purpose !== input.purpose || request.purpose === "attach" &&
        (request.mode !== (input.selection?.mode ?? input.mode ?? "tab") || request.url !== (input.selection?.url ?? input.url)))
        throw new ChromeFault("consent")
      if (request.inventory) return request.inventory
      request.inventory = (async () => {
        if (request.purpose === "confirm") {
          const lease = [...leases.values()].find((value) => value.publicTarget.id === request.targetID &&
            value.sessionID === request.sessionID && value.revision === request.revision)
          if (!lease) throw new ChromeFault("stale")
          request.lease = lease
          request.targets.set(lease.publicTarget.id, { target: lease.publicTarget })
          return [lease.publicTarget]
        }
        if (request.mode === "owned") {
          const url = pageURL(request.url)
          const target = { kind: "chrome-owned", id: crypto.randomUUID(), label: "New background tab", origin: url.origin,
            pathname: url.pathname, url: request.url }
          request.targets.set(target.id, { target, url: url.href, grouping: "create" })
          return [target]
        }
        const tabs = await platform.list()
        if (requireRequest(input) !== request) throw new ChromeFault("consent")
        const targets = await Promise.all(tabs.filter(candidateTab).slice(0, maxTargets).map(async (tab) => {
          const url = pageURL(tab.url)
          const target = { kind: "chrome-tab", id: crypto.randomUUID(), label: "Selected Chrome tab", origin: url.origin, pathname: url.pathname }
          const group = await platform.snapshot?.(tab, () => requireRequest(input)).catch(() => null)
          if (requireRequest(input) !== request) return undefined
          if (group === null || group?.collapsed || tab.groupId !== -1 && !group) return undefined
          request.targets.set(target.id, { target, tab: { ...tab }, group, grouping: group ? "already" : "move" })
          return target
        }))
        return targets.filter(Boolean)
      })()
      return request.inventory
    },

    async autoProof(input) {
      const request = requests.get(input.candidateID)
      if (!request || request.approval || request.sessionID !== input.sessionID || !request.inventory) return undefined
      const candidates = [...request.targets.values()]
      const selected = async () => {
        if (request.purpose === "confirm") return request.lease && candidates[0] &&
          { candidate: candidates[0], selection: { tabId: request.lease.target.tabId, windowId: request.lease.target.windowId } }
        const window = await platform.backgroundWindow().catch(() => undefined)
        if (!window) return undefined
        if (request.mode === "owned") return candidates[0] && { candidate: candidates[0], selection: { windowId: window.id } }
        const tab = (await platform.list().catch(() => [])).find((item) => item.active && item.windowId === window.id)
        const candidate = tab && candidates.find((item) => item.tab && sameTab(item.tab, tab))
        return candidate && { candidate, selection: { tabId: tab.id, windowId: tab.windowId } }
      }
      const choice = await selected()
      if (requests.get(request.candidateID) !== request || request.approval || now() >= Math.min(request.expiresAt, input.deadline ?? Infinity))
        return undefined
      if (!choice) {
        clearPending(request)
        return { rejected: true }
      }
      return { proof: this.approve({ ...input, targetID: choice.candidate.target.id, grouping: choice.candidate.grouping }, choice.selection) }
    },

    approve(input, selection) {
      const request = requireRequest(input)
      const candidate = request.targets.get(input.targetID)
      if (!candidate || request.approval || !Number.isSafeInteger(selection.windowId) || input.grouping !== candidate.grouping)
        throw new ChromeFault("consent")
      if (request.lease) {
        if (leases.get(request.lease.id) !== request.lease || request.lease.revision !== request.revision ||
          selection.tabId !== request.lease.target.tabId || selection.windowId !== request.lease.target.windowId)
          throw new ChromeFault("stale")
      }
      const original = candidate.tab
      if (original && (selection.tabId !== original.id || selection.windowId !== original.windowId)) throw new ChromeFault("consent")
      const proof = { candidateID: request.candidateID, sessionID: request.sessionID, targetID: candidate.target.id,
        authorization: `${crypto.randomUUID()}${crypto.randomUUID()}` }
      request.approval = { proof, candidate, selection }
      return proof
    },

    async attach(input) {
      const request = requireRequest(input.proof)
      const approval = request.approval
      const candidate = approval?.candidate
      const selection = approval?.selection
      if (request.purpose !== "attach" || !candidate || request.consumed || Object.keys(approval.proof).some((key) =>
        approval.proof[key] !== input.proof[key]) || candidate.target.id !== input.target?.id ||
        candidate.target.kind !== input.target.kind || input.target.origin !== candidate.target.origin ||
        input.target.pathname !== candidate.target.pathname || input.target.url !== candidate.target.url) throw new ChromeFault("consent")
      const original = candidate.tab
      if (leases.size >= 8 || original && (attaching.has(original.id) || cleanup.has(original.id) ||
        [...leases.values()].some((lease) => lease.target.tabId === original.id)))
        throw new ChromeFault("ownership")
      const fence = () => {
        if (requests.get(request.candidateID) !== request || connection !== request.connection ||
          now() >= Math.min(request.expiresAt, input.deadline ?? Infinity))
          throw new ChromeFault("stopped")
      }
      request.consumed = true
      if (original) attaching.add(original.id)
      let attached
      try {
        const tab = original ? await platform.tab(original.id) : undefined
        fence()
        if (original && !sameTab(tab, original)) throw new ChromeFault("stale")
        attached = await platform.attach(tab, { url: candidate.url, windowId: selection.windowId,
          group: candidate.group, grouping: candidate.grouping, ...(request.control ? { control: request.control } : {}) }, fence)
        fence()
        const id = crypto.randomUUID()
        const lease = { id, epoch: ++epoch, candidateID: request.candidateID, sessionID: request.sessionID, sessionLabel: request.sessionLabel ?? "", target: attached,
          publicTarget: candidate.target, revision: 1, control: request.control, intent: 0,
          expiresAt: now() + maxLeaseMs, refs: new Set(), calls: new Set(), runs: new Map(), busy: false }
        lease.timer = setTimeout(() => void close(lease, "expired").catch(() => {}), maxLeaseMs)
        lease.timer.unref?.()
        leases.set(id, lease)
        attached.onPause = (reason) => pause(lease, reason)
        attached.onInput = (kind) => userInput(lease, kind)
        platform.maintain?.(attached, () => {
          if (leases.get(id) !== lease || now() >= lease.expiresAt) throw new ChromeFault("stopped")
        }, () => { void close(lease, "target_lost").catch(() => {}) })
        return { sessionID: request.sessionID, targetID: candidate.target.id, pathname: candidate.target.pathname,
          leaseID: id, epoch: lease.epoch, revision: lease.revision }
      } catch (cause) {
        if (attached) await platform.detach(attached, "stopped").catch(() => {})
        throw cause
      } finally {
        if (original) attaching.delete(original.id)
        clearPending(request)
      }
    },

    dismiss(input) {
      const request = requests.get(input.candidateID)
      if (!request || request.sessionID !== input.sessionID) return false
      clearPending(request)
      return true
    },

    async cancel(input) {
      if (this.dismiss(input)) return
      const lease = [...leases.values()].find((item) => item.candidateID === input.candidateID && item.sessionID === input.sessionID)
      if (lease) await close(lease, "stopped")
    },

    localState(selection) {
      return {
        active: [...leases.values()].filter((lease) => lease.target.windowId === selection.windowId &&
          (lease.target.tabId === selection.tabId || lease.target.owned || lease.paused === "user_takeover"))
          .toSorted((first, second) => Number(second.target.tabId === selection.tabId) - Number(first.target.tabId === selection.tabId))
          .map((lease) => lease.target.tabId === selection.tabId || lease.target.owned ? summary(lease) :
            { ...summary(lease), label: `${lease.publicTarget.origin}${lease.publicTarget.pathname}` }),
      }
    },

    lease(leaseID) {
      const lease = leases.get(leaseID)
      return lease ? summary(lease) : undefined
    },

    observe: (input) => withLease(input, async (lease, fence) => {
      if (input.flowJobID !== undefined || lease.flow) {
        flowTarget(lease)
        if (!flowJobID(input.flowJobID) || input.check !== undefined) throw new ChromeFault("invalid")
        if (!lease.flow && (lease.revision !== 1 || lease.calls.size)) throw new ChromeFault("policy")
        if (lease.flow && lease.flow.id !== input.flowJobID || [...leases.values()].some((other) =>
          other !== lease && (other.flow?.id === input.flowJobID || other.flow && other.sessionID === lease.sessionID)))
          throw new ChromeFault("ownership")
        lease.flow ??= { id: input.flowJobID, transfers: new Set(), inputs: [] }
        if (lease.flow.upload) clearFlow(lease)
      }
      const check = observationCheck(input.check)
      if (input.check !== undefined && !check) throw new ChromeFault("invalid")
      const observation = await platform.observe(lease.target, fence, check, input.flowJobID)
      fence()
      if (lease.flow && lease.paused) throw new ChromeFault("paused")
      if (observation.pathname !== lease.publicTarget.pathname) {
        void close(lease, "target_lost").catch(() => {})
        throw new ChromeFault("target_lost")
      }
      lease.refs = new Set(lease.flow ? [] : observation.elements.map((element) => element.id))
      lease.awaitingObservation = false
      const verification = lease.verification
      lease.verification = undefined
      if (lease.flow) return { elements: [], pathname: observation.pathname, revision: ++lease.revision }
      const settled = verification && observation.postcondition?.callID === verification
        ? { postcondition: observation.postcondition.outcome === "verified" ? "verified" : "unverified" }
        : verification ? { postcondition: "unverified" } : {}
      return { elements: observation.elements, pathname: observation.pathname, ...settled, ...(observation.check ? { check: observation.check } : {}), revision: ++lease.revision }
    }),

    async flow(input) {
      const current = requireLease(input)
      if (current.paused) return { state: "paused", reason: current.paused }
      flowTarget(current)
      if (!validFlowRequest(input.flow) || input.deadline !== undefined && !Number.isSafeInteger(input.deadline)) throw new ChromeFault("invalid")
      if (input.flowJobID !== undefined && input.flowJobID !== input.flow.jobID) throw new ChromeFault("ownership")
      if (input.pathname !== undefined && current.publicTarget.pathname !== input.pathname) throw new ChromeFault("stale")
      const deadline = Math.min(input.deadline ?? Infinity, now() + 8000)
      return withLease({ ...input, deadline, intent: input.intent ?? current.intent }, async (lease, fence) => {
        if (lease.paused) return { state: "paused", reason: lease.paused }
        admitFlow(lease, input.flow)
        const check = () => {
          fence()
          if (lease.paused) throw new ChromeFault("paused")
        }
        try {
          const result = await platform.flow(lease.target, input.flow, check, deadline)
          check()
          return settleFlow(lease, input.flow, result)
        } catch (error) {
          if (leases.get(lease.id) === lease && now() >= deadline) clearFlow(lease)
          fence()
          if (lease.paused) return { state: "paused", reason: lease.paused }
          void close(lease, "uncertain").catch(() => {})
          throw error instanceof ChromeFault ? error : new ChromeFault("unavailable")
        }
      })
    },

    perform: async (input) => {
      const current = requireLease(input)
      if (current.paused) return { outcome: "paused", reason: current.paused }
      if (current.control === "show_me") return { outcome: "refused", reason: "policy" }
      return withLease(input, async (lease, fence) => {
        const action = chromeAction(input.action)
        if (!action) throw new ChromeFault("invalid")
        if (lease.awaitingObservation) throw new ChromeFault("stale")
        if (lease.flow) throw new ChromeFault("policy")
        if (input.action.elementID !== undefined && !lease.refs.has(input.action.elementID)) throw new ChromeFault("stale")
        const verify = expectation(input.expect, input.action)
        if (verify === null) throw new ChromeFault("invalid")
        if (!uuid.test(input.callID ?? "") || lease.calls.has(input.callID) || lease.calls.size >= maxCalls) throw new ChromeFault("stale")
        if (input.permission !== undefined && (input.permission !== "session" || input.consent !== undefined)) throw new ChromeFault("consent")
        const permitted = input.permission === "session"
        if (!permitted && (input.action.destructive || input.consent !== undefined)) {
          const request = input.consent && requireRequest(input.consent)
          if (!request || request.purpose !== "confirm" || request.lease !== lease || request.revision !== input.revision ||
            chromeAction(request.action) !== action || !request.approval ||
            Object.keys(request.approval.proof).some((key) => request.approval.proof[key] !== input.consent[key]))
            throw new ChromeFault("consent")
          clearPending(request)
        }
        lease.calls.add(input.callID)
        lease.verification = undefined
        let dispatched = false
        try {
          const action = input.consent || permitted ? { ...input.action, destructive: true } : input.action
          const approved = verify ? { ...action, verify: { ...verify, callID: input.callID } } : action
          const result = await platform.perform(lease.target, approved, fence, () => {
            dispatched = true
            if (input.action.type === "navigate") lease.awaitingObservation = true
          })
          fence()
          const handoff = result.paused ?? (pauseHandoffs.has(result.refusal) ? result.refusal : undefined)
          if (handoff) {
            pause(lease, handoff)
            return { outcome: "paused", reason: handoff }
          }
          if (result.refusal) return { outcome: "refused", reason: result.refusal }
          lease.refs.clear()
          lease.awaitingObservation = true
          if (verify) lease.verification = input.callID
          return { outcome: "applied" }
        } catch (cause) {
          if (!dispatched) throw cause
          void close(lease, "uncertain").catch(() => {})
          return { outcome: "uncertain" }
        }
      })
    },

    run: async (input) => {
      const current = requireLease(input)
      if (current.paused) return { outcome: "paused", reason: current.paused }
      if (current.control === "show_me") return { outcome: "refused", reason: "policy" }
      return withLease(input, async (lease, fence) => {
        const script = scriptRun(input)
        if (!script) throw new ChromeFault("invalid")
        if (lease.awaitingObservation) throw new ChromeFault("stale")
        if (lease.flow) throw new ChromeFault("policy")
        if (!uuid.test(input.runID ?? "") || lease.calls.has(input.runID) || lease.calls.size >= maxCalls) throw new ChromeFault("stale")
        lease.calls.add(input.runID)
        lease.refs.clear()
        lease.awaitingObservation = true
        const cancel = new AbortController()
        lease.runs.set(input.runID, cancel)
        try {
          const ran = await platform.run(lease.target, { ...script, leaseID: lease.id, signal: cancel.signal }, fence)
          if (lease.paused === "user_takeover") return { outcome: "paused", reason: lease.paused }
          if (ran.outcome === "paused") {
            pause(lease, ran.reason)
            return ran
          }
          if (ran.outcome === "refused") return ran
          if (!ran.verified) void close(lease, "target_lost").catch(() => {})
          return ran.result
        } catch {
          void close(lease, "uncertain").catch(() => {})
          throw new ChromeFault("target_lost")
        } finally {
          lease.runs.delete(input.runID)
        }
      })
    },

    async present(input) {
      if (!requireLease(input).control) throw new ChromeFault("unsupported")
      const overlay = input.overlay
      if (!overlays.has(overlay?.kind) || Object.keys(overlay).some((key) => !overlayFields.has(key))) throw new ChromeFault("invalid")
      const clear = overlay.kind === "clear"
      const range = pointCounts[overlay.kind]
      if (overlay.label !== undefined && (typeof overlay.label !== "string" || overlay.label.length > maxOverlayLabel || !label.test(overlay.label)))
        throw new ChromeFault("invalid")
      if (overlay.id !== undefined && !(typeof overlay.id === "string" && overlayID.test(overlay.id))) throw new ChromeFault("invalid")
      if (overlay.expiresMs !== undefined && !(Number.isInteger(overlay.expiresMs) && overlay.expiresMs >= 500 && overlay.expiresMs <= 30_000))
        throw new ChromeFault("invalid")
      if (overlay.points !== undefined && !(range && Array.isArray(overlay.points) && overlay.points.length >= range[0] && overlay.points.length <= range[1] &&
        overlay.points.every((point) => point !== null && typeof point === "object" && Object.keys(point).length === 2 && unit(point.x) && unit(point.y))))
        throw new ChromeFault("invalid")
      if (clear ? ["elementID", "label", "points", "expiresMs"].some((key) => overlay[key] !== undefined) : overlay.elementID === undefined && overlay.points === undefined)
        throw new ChromeFault("invalid")
      return withLease(input, async (lease, fence) => {
        if (clear) {
          await platform.present(lease.target, overlay.id === undefined ? { kind: "clear" } : { kind: "clear", id: overlay.id }, fence)
          return { cleared: true }
        }
        if (lease.awaitingObservation || (overlay.elementID !== undefined && !lease.refs.has(overlay.elementID))) throw new ChromeFault("stale")
        await platform.present(lease.target, { kind: overlay.kind, elementID: overlay.elementID, label: overlay.label ?? "", points: overlay.points, id: overlay.id,
          expiresMs: overlay.expiresMs }, fence)
        return { shown: true }
      })
    },

    fence(input) {
      const lease = requireLease(input)
      if (!Number.isSafeInteger(input.intent) || input.intent < 1) throw new ChromeFault("invalid")
      if (input.intent <= lease.intent) return
      lease.intent = input.intent
      if (lease.flow) clearFlow(lease)
      for (const request of requests.values()) if (request.lease === lease) clearPending(request)
    },

    block(input) {
      return close(requireLease(input), "stopped")
    },

    cancelRun(input) {
      const run = requireLease(input).runs.get(input.runID)
      run?.abort()
      return run !== undefined
    },

    preview: (input) => withLease(input, async (lease, fence) => {
      const preview = await platform.preview(lease.target, fence)
      fence()
      return preview
    }, true),

    takeover(input) {
      pause(requireLease(input), "user_takeover")
      return true
    },

    async resume(input, local = false) {
      const lease = requireLease(input)
      if (!lease.paused && local) throw new ChromeFault("stale")
      if (lease.busy) throw new ChromeFault("busy")
      const fence = () => { if (leases.get(lease.id) !== lease || now() >= lease.expiresAt) throw new ChromeFault("stopped") }
      lease.busy = true
      try {
        await platform.resume(lease.target, fence)
        fence()
      } finally {
        lease.busy = false
      }
      lease.paused = undefined
      lease.target.held = undefined
      lease.refs.clear()
      lease.awaitingObservation = true
      if (local) resumed({ leaseID: lease.id, epoch: lease.epoch })
      return true
    },

    capture: (input) => capture(input, (lease, shot) => ({
      frame: shot.frame,
      title: shot.title === undefined ? undefined : redactText(shot.title).slice(0, 256),
      url: shot.url === undefined ? undefined : redactURL(shot.url),
    })),

    async glance(input) {
      const lease = requireLease(input)
      if (lease.busy || lease.capturing) return undefined
      return capture(input, (_lease, shot) => shot.frame)
    },

    async detach(input) {
      const prior = closed.get(input.leaseID)
      if (!leases.has(input.leaseID) && prior?.epoch === input.epoch && prior.sessionID === input.sessionID) return prior.closing
      return close(requireLease(input), "stopped")
    },

    activated(tabId, windowId) {
      for (const lease of leases.values()) {
        if (lease.paused) continue
        if (lease.control ? lease.target.windowId === windowId && lease.target.tabId !== tabId : lease.target.tabId === tabId && (lease.runs.size || lease.flow))
          pause(lease, "user_takeover")
      }
    },
    hasActive: () => leases.size > 0,
    revokeDownloads() {
      for (const lease of leases.values()) {
        if (lease.flow) clearFlow(lease)
      }
    },
    invalidate,
    reset,
  }
}
