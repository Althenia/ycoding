const deckBody = document.querySelector("#deck-body")
const headerStatus = document.querySelector("#header-status")
const connection = document.querySelector("#connection")
const status = document.querySelector("#status")
const connect = document.querySelector("#connect")
const scope = document.querySelector("#scope")
const scopeNote = document.querySelector("#scope-note")
const tabNote = document.querySelector("#tab-note")
const includeTab = document.querySelector("#include-tab")
const revoke = document.querySelector("#revoke")
const forget = document.querySelector("#forget")
const openPanel = document.querySelector("#open-panel")
const feedback = document.querySelector("#feedback")
const requests = document.querySelector("#requests")
const active = document.querySelector("#active")
const pauseReasons = {
  foreground_required: "This step needs the tab in front.",
  file_chooser: "Choose the file in the page yourself.",
  dialog: "Answer the page dialog.",
  captcha: "Complete the human check in the page.",
  sensitive: "Enter the sensitive details yourself.",
  user_takeover: "Switch to another tab before resuming.",
}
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
let connectInput
let includeInput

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
  requests.hidden = requests.children.length === 0
  active.hidden = active.children.length === 0
  connection.hidden = status.hidden
  deckBody.hidden = connection.hidden && requests.hidden && active.hidden && feedback.hidden
}

function showScope(result, info) {
  const connected = result?.status === "connected" && result.authorized
  const reconnect = result?.authorized && !connected
  const routine = connected && result.routine
  const savedRoutine = routine || result?.savedRoutine
  scope.hidden = !connected && !savedRoutine && !["disconnected", "error"].includes(info.state)
  connect.hidden = scope.hidden || !!routine
  revoke.hidden = !savedRoutine
  includeTab.hidden = scope.hidden || reconnect || !result?.choice || !!result.included
  tabNote.hidden = includeTab.hidden && !result?.included
  const type = connected ? "allowRoutine" : "connect"
  connectInput = reconnect ? { type: "reconnect" } : { type, scope: "owned" }
  includeInput = includeTab.hidden ? undefined : { type, scope: "owned-and-tab", choice: result.choice }
  connect.textContent = reconnect ? "Reconnect" : connected ? "Allow background tabs" : "Connect"
  includeTab.textContent = routine ? "Include this tab" : connected ? "Allow background tabs and this tab" : "Connect and include this tab"
  const intro = routine ? "Routine access is on." : connected ? "Ask each time is on. Allow routine access?" : "Connect to allow routine access."
  scopeNote.textContent = reconnect ? (savedRoutine ? "Routine access is saved for reconnect. You can revoke it now." : "Reconnect with your saved access settings.") :
    `${intro} YCoding Sessions ${routine ? "can" : "will be able to"} open, group, read and control new background tabs in this profile without asking again. Access lasts across reconnects until you revoke it. Irreversible actions still need confirmation. Scripts need a separately approved tab.`
  if (routine) scopeNote.textContent += " Revoking stops routine control."
  tabNote.textContent = result?.included ? `${result.included === "this" ? "This tab is" : "Another tab is"} included for the next existing-tab request before disconnect. Switch away before actions.` :
    "Optional: also let the next Session requesting an existing tab before disconnect move this tab into the YCoding control group and control it. Switch away before actions."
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
  showScope(result, info)
  forget.hidden = !result?.authorized
  firstActive = result?.active?.[0]
  openPanel.hidden = !firstActive
  const groupingNotice = result?.groupingUnavailable ? document.createElement("p") : undefined
  if (groupingNotice) groupingNotice.textContent = "This tab is in one of your tab groups. Move it out of that group to let YCoding control it."
  requests.replaceChildren(...(groupingNotice ? [groupingNotice] : []), ...(result?.pending ?? []).map((item) => {
    const input = { candidateID: item.candidateID, sessionID: item.sessionID, targetID: item.targetID, grouping: item.grouping }
    const action = item.purpose === "attach" ? "Allow control" : `Allow ${item.action}`
    const grouping = item.grouping === "move" ? " Move only this tab into the YCoding control group." :
      item.grouping === "already" ? " Keep this tab in the YCoding control group." :
      item.grouping === "create" ? " Open the tab in the background in the YCoding control group." : ""
    const requester = item.sessionLabel ? ` for ${item.sessionLabel}` : ""
    return row(`${action}${requester}: ${item.target.label} · ${item.url ?? `${item.target.origin}${item.target.pathname}`}.${grouping}`, [
      button(item.grouping === "move" ? "Approve and group" : "Approve", "approve", { type: "approve", ...input }),
      button("Reject", "reject", { type: "reject", ...input }),
    ])
  }))
  active.replaceChildren(...(result?.active ?? []).map((item) => {
    const lease = { sessionID: item.sessionID, leaseID: item.leaseID, epoch: item.epoch }
    const owner = item.sessionLabel ? `${item.sessionLabel} · ` : ""
    const state = item.paused ? ` · Paused. ${pauseReasons[item.paused] ?? ""}` : ""
    return row(`${owner}${item.label}${state}`, [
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
  if (event.isTrusted && !connect.hidden) void send(connectInput, connect)
})
includeTab.addEventListener("click", (event) => {
  if (event.isTrusted && includeInput) void send(includeInput, includeTab)
})
revoke.addEventListener("click", (event) => {
  if (event.isTrusted && !revoke.hidden) void send({ type: "revokeRoutine" }, revoke)
})
forget.addEventListener("click", (event) => {
  if (event.isTrusted) void send({ type: "forget" }, forget)
})
openPanel.addEventListener("click", (event) => {
  if (event.isTrusted && firstActive) void send({ type: "openPanel", leaseID: firstActive.leaseID }, openPanel)
})

void statusRead()
setInterval(() => { if (!busy && reading === undefined) void statusRead() }, 350)
