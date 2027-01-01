const deckBody = document.querySelector("#deck-body")
const headerStatus = document.querySelector("#header-status")
const connection = document.querySelector("#connection")
const status = document.querySelector("#status")
const connect = document.querySelector("#connect")
const scope = document.querySelector("#scope")
const scopeNote = document.querySelector("#scope-note")
const forget = document.querySelector("#forget")
const allowDownloads = document.querySelector("#allow-downloads")
const openPanel = document.querySelector("#open-panel")
const feedback = document.querySelector("#feedback")
const active = document.querySelector("#active")
const pauseReasons = {
  foreground_required: "This step needs the tab in front.",
  file_chooser: "Choose the file in the page yourself.",
  dialog: "Answer the page dialog.",
  captcha: "Complete the human check in the page.",
  sensitive: "Enter the sensitive details yourself.",
  user_takeover: "Switch to another tab before resuming.",
}
const attendedTakeover = "You have control. Choose Resume when YCoding may continue."
const controlModes = { attended: "Work with me", show_me: "Show me (read-only)" }
const connectNote = "Connect once. YCoding Sessions can then open, group, read, control and script tabs in this Chrome profile without asking again. " +
  "Irreversible actions follow each Session’s own permission mode. The connection survives Chrome and computer restarts until you choose Forget this profile."
const statusInfo = {
  idle: { text: "Not connected", state: "disconnected" },
  connecting: { text: "Connecting…", state: "waiting" },
  reconnecting: { text: "Reconnecting…", state: "waiting" },
  enrolling: { text: "Connecting…", state: "waiting" },
  hostMissing: { text: "Chrome can’t find the YCoding native host. Rerun the YCoding installer, then reload the extension.", state: "error" },
  hostError: { text: "The YCoding native host didn’t respond correctly. Reinstall YCoding and reload the extension.", state: "error" },
  unavailable: { text: "No local service found. Start YCoding on this Mac, then connect again.", state: "error" },
  unreachable: { text: "Can’t reach the local service. Check that YCoding is running and try again.", state: "error" },
  handshakeError: { text: "Pairing was interrupted. Reload the extension and try again.", state: "error" },
  offline: { text: "YCoding is not reachable. Retrying…", state: "error" },
  denied: { text: "Could not pair. Update YCoding and try again.", state: "error" },
  rejected: { text: "Profile disconnected. Connect again to pair.", state: "error" },
  busy: { text: "Another Chrome profile is connected", state: "error" },
  forgetting: { text: "Forgetting this profile…", state: "waiting" },
}
const popupWindow = chrome.windows.getCurrent().then((window) => window.id)
let version = 0
let reading
let busy = false
let rendered = ""
let firstActive

function button(label, kind, input) {
  const control = document.createElement("button")
  control.type = "button"
  control.textContent = label
  control.dataset.kind = kind
  control.addEventListener("click", (event) => {
    if (event.isTrusted) void send(input, control)
  })
  return control
}

function row(label, controls) {
  const article = document.createElement("article")
  const text = document.createElement("p")
  text.textContent = label
  const actions = document.createElement("div")
  actions.className = "actions"
  actions.append(...controls)
  article.append(text, actions)
  return article
}

function describe(result) {
  if (result?.status !== "connected") return statusInfo[result?.status] ?? statusInfo.idle
  if (result.active?.some((item) => item.paused)) return { text: "Paused", state: "paused" }
  return result.active?.length ? { text: "Control active", state: "active" } : { text: "Connected", state: "connected" }
}

function syncVisibility() {
  headerStatus.hidden = !headerStatus.textContent.trim()
  status.hidden = !status.textContent.trim()
  feedback.hidden = !feedback.textContent.trim()
  active.hidden = active.children.length === 0
  connection.hidden = status.hidden
  deckBody.hidden = connection.hidden && active.hidden && feedback.hidden
}

function showScope(result) {
  scope.hidden = !!result?.authorized || result?.status === undefined || ["enrolling", "connecting", "reconnecting", "forgetting"].includes(result.status)
  connect.hidden = scope.hidden
  scopeNote.textContent = connectNote
}

async function statusRead() {
  const current = ++version
  reading = current
  const result = await popupWindow.then((windowId) => chrome.runtime.sendMessage({ type: "status", windowId })).catch(() => undefined)
  if (reading === current) reading = undefined
  if (current !== version) return
  const signature = JSON.stringify(result)
  if (rendered === signature) return
  rendered = signature
  const info = describe(result)
  if (info.state === "connected") {
    headerStatus.textContent = info.text
    headerStatus.dataset.state = info.state
    status.textContent = ""
    delete status.dataset.state
  } else {
    headerStatus.textContent = ""
    delete headerStatus.dataset.state
    status.textContent = info.text
    status.dataset.state = info.state
  }
  showScope(result)
  allowDownloads.hidden = !result?.authorized || result?.downloadsGranted !== false
  forget.hidden = !result?.authorized
  firstActive = result?.active?.[0]
  openPanel.hidden = !firstActive
  active.replaceChildren(...(result?.active ?? []).map((item) => {
    const lease = { sessionID: item.sessionID, leaseID: item.leaseID, epoch: item.epoch }
    const owner = item.sessionLabel ? `${item.sessionLabel} · ` : ""
    const reason = item.control && item.paused === "user_takeover" ? attendedTakeover : pauseReasons[item.paused] ?? ""
    const state = item.paused ? ` · Paused. ${reason}` : ""
    const mode = controlModes[item.control] ? ` · ${controlModes[item.control]}` : ""
    return row(`${owner}${item.label}${mode}${state}`, [
      item.paused ? button("Resume", "resume", { type: "resume", ...lease }) : button("Take over", "takeover", { type: "takeover", ...lease }),
      button("Stop control", "stop", { type: "stop", ...lease }),
    ])
  }))
  syncVisibility()
}

function failure(result) {
  if (result?.code === "cleanup") return "Control stopped. Chrome cleanup was not confirmed."
  if (result?.code === "busy") return "Wait for the current step to finish, then try again."
  return "This request did not complete. Check the current tab or connection."
}

async function send(message, control) {
  if (busy) return
  busy = true
  version++
  control.disabled = true
  feedback.textContent = ""
  syncVisibility()
  try {
    const result = await chrome.runtime.sendMessage({ ...message, windowId: await popupWindow })
    if (!result?.ok) feedback.textContent = failure(result)
  } catch {
    feedback.textContent = "The extension connection is unavailable. Check its current status."
  } finally {
    control.disabled = false
    busy = false
    rendered = ""
    syncVisibility()
    await statusRead()
  }
}

connect.addEventListener("click", (event) => {
  if (event.isTrusted && !connect.hidden) void send({ type: "connect" }, connect)
})
allowDownloads.addEventListener("click", (event) => {
  if (!event.isTrusted || allowDownloads.hidden || busy) return
  busy = true
  version++
  allowDownloads.disabled = true
  feedback.textContent = ""
  syncVisibility()
  void (async () => {
    try {
      const granted = await chrome.permissions?.request?.({ permissions: ["downloads"] })
      if (!granted) feedback.textContent = "Flow downloads permission was not granted."
    } catch {
      feedback.textContent = "Flow downloads permission is unavailable."
    } finally {
      allowDownloads.disabled = false
      busy = false
      rendered = ""
      syncVisibility()
      await statusRead()
    }
  })()
})
forget.addEventListener("click", (event) => {
  if (event.isTrusted) void send({ type: "forget" }, forget)
})
openPanel.addEventListener("click", (event) => {
  if (event.isTrusted && firstActive) void send({ type: "openPanel", leaseID: firstActive.leaseID }, openPanel)
})

void statusRead()
setInterval(() => { if (!busy && reading === undefined) void statusRead() }, 350)
