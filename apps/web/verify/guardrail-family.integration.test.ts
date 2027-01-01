import { afterAll, beforeAll, expect, test } from "bun:test"
import { startRelayDouble } from "../test/relay-double"
import { launchBrowser } from "./cdp"
import { element, idle, named, tap } from "./phone-connected-actions"

const port = 4491
const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 300; i++) { if (await fetch(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html`).then((response) => response.ok).catch(() => false)) break; await Bun.sleep(100) }
  browser = await launchBrowser(chrome, 390, 844)
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })
async function wait(page: Awaited<ReturnType<typeof browser.openPage>>, expression: string) {
  for (let i = 0; i < 1500; i++) { if (await page.evaluate(expression)) return; await Bun.sleep(20) }
  throw new Error(`Guardrail fixture did not settle: ${expression}; ${JSON.stringify(await page.evaluate(`({text:document.body.innerText.slice(0,1000),errors:window.fixtureErrors,state:window.activityStore?{connection:window.activityStore.state().connection,rows:window.activityStore.state().sessions.length,carousel:window.activityStore.state().carouselSessions?.length}:undefined})`))}; ${page.networkFailures().join('; ')}`)
}
const review = { id: "grq_child", sessionID: "ses_child", rootSessionID: "ses_a", action: "shell", resources: ["rm -rf fixture/trash/<img src=x onerror=alert(1)>"], ruleIDs: [], reason: "Deletion requires review", metadata: { workdir: "/fixture/project" } }

test("settled rejections hydrate inside the transcript before later text, approvals never render, and live duplicates reconcile", async () => {
  const decisions = Array.from({ length: 5 }, (_, index) => ({ sessionID: "ses_a", requestID: `grq_${index}`, created: 3 + index, reply: "reject", choice: "deny", confidence: 0.91 }))
  const approved = [{ sessionID: "ses_a", requestID: "grq_approved_once", created: 4, reply: "once", choice: "allow", confidence: 0.95 }, { sessionID: "ses_a", requestID: "grq_approved_always", created: 5, reply: "always", choice: "allow", confidence: 0.97 }]
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [review], messages: { ses_a: [
    { id: "msg_before", type: "user", text: "Earlier prompt", time: { created: 1 } },
    { id: "msg_assistant", type: "assistant", time: { created: 2, completed: 20 }, content: [
      { type: "tool", id: "call_fixture", name: "read", state: { status: "completed", input: {}, content: [], structured: {} }, time: { created: 2, completed: 10 } },
      { type: "text", text: "Later assistant response" },
    ] },
  ] }, handler: (request) => request.operation === "session.guardrail.status" ? { ok: true, value: { data: { rootSessionID: "ses_a", customRules: 0, approvals: 0, blocked: 0, counters: [], invalidFiles: [], decisions: [...decisions, ...approved] } } } : "default" })
  const page = await browser.openPage()
  try {
    await page.setReducedMotion(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelectorAll('[data-guardrail-request]').length === 5 && document.querySelector('.transcript-message__text .transcript-md')?.textContent.includes('Later assistant response')`)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-guardrail-request]')].every(row => row.closest('ol.transcript') && !row.querySelector('details').open && row.getBoundingClientRect().top < document.querySelector('.transcript-message__text .transcript-md').getBoundingClientRect().top)`)).toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('.transcript-message__footer').length`)).toBe(1)
    expect(await page.evaluate(`[...document.querySelectorAll('.request--guardrail .request__actions button')].map(button => button.textContent.trim())`)).toEqual(["Deny", "Allow once", "Allow for this Session"])
    relay.pushEvent("ses_a", { type: "guardrail.replied", created: 7, data: { ...decisions[4], rootSessionID: "ses_a", decidedBy: "decision-model" } })
    relay.pushEvent("ses_a", { type: "session.guardrail.decided", created: 7, data: { ...decisions[4], reviewSessionID: "ses_a" } })
    relay.pushEvent("ses_a", { type: "session.text.ended", created: 30, data: { assistantMessageID: "msg_later", ordinal: 0, text: "A newer response" } })
    await wait(page, `document.body.textContent.includes('A newer response')`)
    expect(await page.evaluate(`document.querySelectorAll('[data-guardrail-request]').length`)).toBe(5)
    expect(await page.evaluate(`window.guardrailStore.state().view.guardrailDecisions.length`)).toBe(7)
    expect(await page.evaluate(`document.querySelectorAll('[data-guardrail-request="grq_approved_once"], [data-guardrail-request="grq_approved_always"]').length`)).toBe(0)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-guardrail-request]')].every(row => row.getBoundingClientRect().top < [...document.querySelectorAll('.transcript-message__text .transcript-md')].at(-1).getBoundingClientRect().top)`)).toBe(true)
    await wait(page, `(() => {const root=document.querySelector('.workspace__scroll');return root.scrollHeight-root.clientHeight-root.scrollTop < 1})()`)
    expect(relay.requests.filter((request) => /\.(reply|set|prompt)$/.test(request.operation))).toEqual([])
  } finally { await page.close(); await relay.stop() }
})

test("a compaction keeps covered messages and their settled rejections on snapshot and replay", async () => {
  const decisions = [{ sessionID: "ses_a", requestID: "grq_old", created: 3, reply: "reject" }, { sessionID: "ses_a", requestID: "grq_retained", created: 12, reply: "reject" }]
  let compacted = false
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [review], snapshot: (sessionID) => ({
    sourceEpoch: "epoch_1", session: { id: sessionID }, watermark: { seq: compacted ? 5 : 0 }, messages: compacted ? [
      { id: "msg_checkpoint", type: "synthetic", text: "summary", description: "Compaction checkpoint", metadata: { compactionCheckpoint: { through: 4 } }, time: { created: 20 } },
      { id: "msg_covered", type: "user", text: "Covered prompt", time: { created: 1 } },
      { id: "msg_retained", type: "user", text: "Retained prompt", time: { created: 10 } },
    ] : [{ id: "msg_covered", type: "user", text: "Covered prompt", time: { created: 1 } }, { id: "msg_retained", type: "user", text: "Retained prompt", time: { created: 10 } }],
  }), handler: (request) => request.operation === "session.guardrail.status" ? { ok: true, value: { data: { rootSessionID: "ses_a", customRules: 0, approvals: 0, blocked: 0, counters: [], invalidFiles: [], decisions } } } : "default" })
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelectorAll('[data-guardrail-request]').length === 2`)
    relay.pushEvent("ses_a", { type: "session.compaction.ended", created: 20, data: { jobID: "cmp_fixture", revision: 1, boundary: { messageID: "msg_covered", seq: 4 }, metrics: { excludedMessages: 1, excludedParts: 0, inputTokens: 100, retainedTokens: 40 } } })
    await wait(page, `window.guardrailStore.state().view.messages.some(message=>message.id==='cmp_fixture')`)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-guardrail-request]')].map(row=>row.dataset.guardrailRequest)`)).toEqual(["grq_old", "grq_retained"])
    compacted = true
    await page.evaluate(`window.guardrailStore.selectSession('ses_a')`)
    await wait(page, `window.guardrailStore.state().view.messages.some(message=>message.id==='msg_checkpoint') && window.guardrailStore.state().view.guardrailDecisions?.length === 2`)
    relay.pushEvent("ses_a", { type: "session.guardrail.decided", created: 3, data: { ...decisions[0], reviewSessionID: "ses_a" } })
    await wait(page, `window.guardrailStore.state().view.guardrailDecisions.length === 2 && document.querySelector('[data-guardrail-request="grq_retained"]') !== null`)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-guardrail-request]')].map(row=>row.dataset.guardrailRequest)`)).toEqual(["grq_old", "grq_retained"])
    expect(await page.evaluate(`document.querySelectorAll('.request--guardrail').length`)).toBe(1)
    expect(relay.requests.filter((request) => /\.(reply|set|prompt)$/.test(request.operation))).toEqual([])
  } finally { await page.close(); await relay.stop() }
})

test("settled rejection insertion preserves a reader anchor while latest follow still tracks growth", async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], messages: { ses_a: Array.from({ length: 60 }, (_, index) => ({ id: `msg_${index}`, type: "user", text: `Prompt ${index}`, time: { created: index * 10 } })) } })
  const page = await browser.openPage()
  try {
    await page.setReducedMotion(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelector('[data-message-id="msg_59"]') !== null`)
    await page.evaluate(`document.querySelector('[aria-label="Jump to top"]').click()`)
    await wait(page, `document.querySelector('[data-message-id="msg_0"]') !== null && document.querySelector('.workspace__scroll').scrollTop < 1`)
    await page.evaluate(`(() => {const root=document.querySelector('.workspace__scroll');root.scrollTop=1500;root.dispatchEvent(new Event('scroll'))})()`)
    await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
    await page.evaluate(`(() => {const root=document.querySelector('.workspace__scroll');const row=[...document.querySelectorAll('.transcript-navigation__item')].find(row=>row.getBoundingClientRect().bottom>root.getBoundingClientRect().top);window.anchor={id:row.dataset.messageId,top:row.getBoundingClientRect().top}})()`)
    relay.pushEvent("ses_a", { type: "session.guardrail.decided", created: 5, data: { sessionID: "ses_a", reviewSessionID: "ses_a", requestID: "grq_anchor", reply: "reject" } })
    await wait(page, `window.guardrailStore.state().view.guardrailDecisions?.length === 1`)
    await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
    expect(await page.evaluate(`Math.abs(document.querySelector('[data-message-id="'+window.anchor.id+'"]').getBoundingClientRect().top-window.anchor.top)`)).toBeLessThanOrEqual(1)
    expect(await page.evaluate(`document.querySelectorAll('.transcript-navigation__item').length`)).toBeLessThan(60)
    await page.evaluate(`document.querySelector('[aria-label="Jump to latest"]').click()`)
    await wait(page, `(() => {const root=document.querySelector('.workspace__scroll');return root.scrollHeight-root.clientHeight-root.scrollTop < 1})()`)
    relay.pushEvent("ses_a", { type: "session.text.ended", created: 700, data: { assistantMessageID: "msg_latest", ordinal: 0, text: "Latest reply" } })
    await wait(page, `document.body.textContent.includes('Latest reply') && (() => {const root=document.querySelector('.workspace__scroll');return root.scrollHeight-root.clientHeight-root.scrollTop < 1})()`)
    expect(relay.requests.filter((request) => /\.(reply|set|prompt)$/.test(request.operation))).toEqual([])
  } finally { await page.close(); await relay.stop() }
})

test("an escalated review identifies the human handoff and keeps its chronological transcript notice", async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"],
    guardrailRequests: [{ ...review, sessionID: "ses_a", escalation: { choice: "escalate", confidence: 0.7 } }],
    messages: { ses_a: [{ id: "msg_escalation", type: "system", text: "Decision model escalated this review · choice escalate · confidence 0.7 · Review this request manually.", time: { created: 2 } }] },
  })
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelector('.request__note[role="status"]') !== null`)
    expect(await page.evaluate(`document.querySelector('.request').textContent`)).toContain("Decision model escalated this review · choice escalate · confidence 0.7 · Review this request manually. — your decision is required.")
    expect(await page.evaluate(`document.body.textContent`)).toContain("choice escalate · confidence 0.7")
    expect(await page.evaluate(`[...document.querySelectorAll('.request__actions button')].map(button => button.textContent.trim())`)).toEqual(["Deny", "Allow once", "Allow for this Session"])
    await page.evaluate(`[...document.querySelectorAll('.request__actions button')].find(button => button.textContent.trim() === 'Allow once').click()`)
    await wait(page, `document.querySelector('.request') === null`)
    expect(await page.evaluate(`document.body.textContent`)).toContain("Decision model escalated this review")
    expect(relay.requests.filter((request) => request.operation === "session.guardrail.request.reply")).toMatchObject([{ input: { reply: "once" } }])
  } finally { await page.close(); await relay.stop() }
})

test("a decision-failed review names its diagnostic reason without claiming the model escalated", async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"],
    guardrailRequests: [{ ...review, sessionID: "ses_a", escalation: { reason: "timeout" } }],
  })
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelector('.request__note[role="status"]') !== null`)
    const card = await page.evaluate(`document.querySelector('.request').textContent`)
    expect(card).toContain("Decision unavailable")
    expect(card).toContain("timed out")
    expect(card).toContain("your decision is required")
    expect(card).not.toContain("Decision model escalated")
    expect(card).not.toContain("unreported")
    expect(await page.evaluate(`[...document.querySelectorAll('.request__actions button')].map(button => button.textContent.trim())`)).toEqual(["Deny", "Allow once", "Allow for this Session"])
  } finally { await page.close(); await relay.stop() }
})

test("missing concrete context disables approval, explains why, and leaves human rejection usable", async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [{ ...review, resources: [], metadata: {} }] })
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelector('.request--guardrail') !== null`)
    expect(await page.evaluate(`[...document.querySelectorAll('.request__actions button')].map(button => [button.textContent.trim(), button.disabled])`)).toEqual([["Deny", false], ["Allow once", true], ["Allow for this Session", true]])
    expect(await page.evaluate(`document.querySelector('.request').textContent.includes('targets')`)).toBe(true)
    await page.evaluate(`[...document.querySelectorAll('.request__actions button')].find(button => button.textContent.trim() === 'Deny').click()`)
    await wait(page, `document.querySelector('.request') === null`)
    expect(relay.requests.filter((request) => request.operation === "session.guardrail.request.reply")).toMatchObject([{ input: { reply: "reject" } }])
  } finally { await page.close(); await relay.stop() }
})

for (const reply of ["once", "reject"] as const) test(`family guardrail review renders inspectable escaped targets and accepts explicit human ${reply}`, async () => {
  let release: (() => void) | undefined
  const held = new Promise<void>((resolve) => { release = resolve })
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [review], handler: async (request) => { if (request.operation === "session.guardrail.request.reply") await held; return "default" as const } })
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelector('.request--guardrail') !== null`)
    expect(await page.evaluate(`[...document.querySelectorAll('.request__actions button')].map((button)=>button.textContent.trim())`)).toEqual(["Deny", "Allow once", "Allow for this Session"])
    expect(await page.evaluate(`document.querySelector('.request').textContent.includes('Guardrail · shell') && document.querySelector('.request').textContent.includes('ses_child') && document.querySelector('.request').textContent.includes(${JSON.stringify(review.resources[0])}) && document.querySelector('.request img') === null`)).toBe(true)
    expect(await page.evaluate(`[...document.querySelectorAll('.request__actions button')].every((button)=>!button.disabled)`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.request .request__code').getBoundingClientRect().height > 0 && document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    expect(await page.evaluate(`(() => { const code=document.querySelector('.request .request__code'); const color=(value)=>value.match(/[0-9.]+/g).slice(0,3).map(Number).map((channel)=>{ const c=channel/255; return c<=.04045?c/12.92:((c+.055)/1.055)**2.4; }); const luminance=(value)=>{const c=color(value); return .2126*c[0]+.7152*c[1]+.0722*c[2]; }; const foreground=luminance(getComputedStyle(code).color); const background=luminance(getComputedStyle(code).backgroundColor === 'rgba(0, 0, 0, 0)' ? getComputedStyle(code.closest('.request')).backgroundColor : getComputedStyle(code).backgroundColor); return (Math.max(foreground,background)+.05)/(Math.min(foreground,background)+.05); })()`)).toBeGreaterThanOrEqual(4.5)
    if (reply === "once") await Bun.write(new URL("../../../.cache/tmp/web-guardrail-family-390.png", import.meta.url), Buffer.from(await page.screenshot(), "base64"))
    await page.evaluate(`[...document.querySelectorAll('.request__actions button')].find(button => button.textContent.trim() === ${JSON.stringify(reply === "once" ? "Allow once" : "Deny")}).click()`)
    await wait(page, `document.querySelector('.request__actions button').disabled`)
    expect(await page.evaluate(`[...document.querySelectorAll('.request__actions button')].every((button)=>button.disabled)`)).toBe(true)
    expect(relay.requests.filter((request) => request.operation === "session.guardrail.request.reply")).toMatchObject([{ sessionID: "ses_a", input: { requestID: review.id, reply } }])
    release?.()
    await wait(page, `document.querySelector('.request') === null`)
  } finally { release?.(); await page.close(); await relay.stop() }
})

test("floating jump controls do not cover phone review buttons at the collision boundary", async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [review], messages: { ses_a: Array.from({ length: 30 }, (_, index) => ({ id: `msg_${index}`, type: "user", text: `Earlier prompt ${index}`, time: { created: index } })) } })
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelector('.request__actions') !== null && document.querySelector('.transcript-navigation__controls') !== null`)
    await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel')); const button=document.querySelector('.request__actions button:last-child'); root.scrollTop += button.getBoundingClientRect().bottom - (root.getBoundingClientRect().bottom - 12); root.dispatchEvent(new Event('scroll')); })()`)
    await Bun.sleep(300)
    expect(await page.evaluate(`(() => { const controls=document.querySelector('.transcript-navigation__controls'); if (getComputedStyle(controls).visibility === 'hidden') return true; const c=controls.getBoundingClientRect(); return [...document.querySelectorAll('.request__actions button')].every((button)=>{const b=button.getBoundingClientRect(); return c.bottom <= b.top || c.top >= b.bottom || c.right <= b.left || c.left >= b.right; }); })()`)).toBe(true)
    expect(await page.evaluate(`(() => { const button=document.querySelector('.request__actions button:last-child'); const b=button.getBoundingClientRect(); return document.elementFromPoint((b.left+b.right)/2,(b.top+b.bottom)/2) === button; })()`)).toBe(true)
  } finally { await page.close(); await relay.stop() }
})

for (const width of [390, 1280]) test(`Session activity order and background-shell Team state render honestly at ${width}px`, async () => {
  const workspace = { id: "wsp_fixture", projectID: "prj_fixture", directory: "/fixture/project", name: "Fixture" }
  const rows = [
    { id: "ses_pinned", title: "Pinned old", time: { created: 1, updated: 900, active: 1, pinned: 1 } },
    { id: "ses_edited", title: "Metadata edit", time: { created: 1, updated: 1000, active: 2 } },
    { id: "ses_recent", title: "Recently active", time: { created: 1, updated: 500, active: 500 } },
    { id: "ses_running", title: "Background shell", time: { created: 1, updated: 1, active: 0 } },
    { id: "ses_missing", title: "Activity unreported", time: { created: 1, updated: 200 } },
  ].map((row) => ({ ...row, projectID: workspace.projectID, location: { directory: workspace.directory } }))
  let exited = false
  let truncated = false
  let holdShells = true
  const shellPage = Promise.withResolvers<{ readonly ok: true; readonly value: { readonly data: readonly { readonly id: string; readonly ownerID: string; readonly command: string; readonly status: "running"; readonly startedAt: number }[] } }>()
  const relay = await startRelayDouble({ advertisedSessions: rows.map((row) => row.id), handler: (request) => {
    if (request.operation === "session.interaction.status") return { ok: true, value: { data: { state: "unavailable" } } }
    if (request.operation === "coordination.list") return { ok: true, value: { data: [] } }
    if (request.operation === "coordination.settings") return { ok: true, value: { data: { enabled: false, categories: [] } } }
    if (request.operation === "workspace.list") return { ok: true, value: { data: [workspace] } }
    if (request.operation === "session.status") return { ok: true, value: { running: ["ses_running"], attention: [] } }
    if (request.operation === "session.list") return { ok: true, value: { data: request.input?.status === "running" ? rows.filter((row) => row.id === "ses_running") : request.input?.status === "idle" ? rows.filter((row) => row.id !== "ses_running") : rows } }
    if (request.operation === "session.get") return { ok: true, value: { data: rows.find((row) => row.id === request.sessionID) } }
    if (request.operation === "session.team.shell.list") return holdShells ? shellPage.promise : { ok: true, value: { truncated, data: [{ id: "sh_fixture", ownerID: "ses_running", command: "fixture", status: exited ? "exited" : "running", startedAt: 1 }] } }
    return "default"
  } })
  const page = await browser.openPage()
  try {
    await page.setViewport(width, 844); await page.setCoarsePointer(width === 390)
    await page.injectOnNewDocument(`window.fixtureErrors=[]; window.addEventListener('error',(event)=>window.fixtureErrors.push(event.message)); window.addEventListener('unhandledrejection',(event)=>window.fixtureErrors.push(String(event.reason?.stack ?? event.reason)))`)
    await page.navigate(`http://127.0.0.1:${port}/verify/activity-order-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}`)
    const phone = width === 390
    const list = phone ? 'ul[aria-label="Chats"] .phone-chat' : '.sessions-results .sessions-table__row'
    const name = phone ? '.phone-row__text strong' : '.sessions-table__name'
    const order = ["Background shell", "Recently active", "Activity unreported", "Metadata edit", "Pinned old"]
    await wait(page, `document.querySelectorAll('${list}').length === 5 && window.activityStore.state().carouselSessions?.length === 5`)
    expect(await page.evaluate(`[...document.querySelectorAll('${list}')].map(row => row.querySelector('${name}').textContent.trim())`)).toEqual(order)
    expect(await page.evaluate(`(window.activityStore.state().carouselSessions ?? []).map((row)=>row.title)`)).toEqual(order)
    expect(await page.evaluate(`(window.activityStore.state().carouselSessions ?? []).find((row)=>row.title==='Activity unreported')?.activeAt === undefined`)).toBe(true)
    if (phone) {
      await idle(page)
      await tap(page, named("Background shell", list))
    }
    if (!phone) await page.evaluate(`window.activityOpen('ses_running')`)
    const trigger = phone ? '.phone-compose__run[aria-label="Run details"]' : '[aria-label="Open Team"]'
    const team = element(trigger)
    const sheet = 'dialog.phone-sheet[open][aria-label="Run details"]'
    const details = `${sheet} [aria-label="Team & processes"]`
    const openDetails = async () => {
      await tap(page, team)
      await wait(page, `!!${element(details)} && document.activeElement?.ariaLabel === 'Close Run details'`)
      await idle(page)
    }
    const description = (shells: string) => `Activity · Active direct subagents: 0 · Running shells: ${shells}`
    const phoneActivity = async (shells: string, caption: string, inventory: string | null) => {
      expect(await page.evaluate(`${element(details)}.ariaDescription`)).toBe(description(shells))
      expect(await page.evaluate(`${element(details)}.querySelector('small').textContent`)).toBe(caption)
      expect(await page.evaluate(`['Subagents', 'Shells'].map(label => {
        const row = document.querySelector('${sheet} [aria-label="' + label + '"]')
        return row.querySelector('.phone-row__value')?.textContent ?? null
      })`)).toEqual(["0", inventory])
    }
    const activity = async (shells: string, count: string | null) => {
      await wait(page, `${team}?.getAttribute('aria-description') === '${description(shells)}'`)
      if (phone) return
      expect(await page.evaluate(`${team}.querySelector('[data-key="subagents"]').textContent`)).toBe("subagents 0")
      expect(await page.evaluate(`${team}.querySelector('[data-key="shells"]')?.textContent ?? null`)).toBe(count)
    }
    const controls = phone
      ? [trigger, '.phone-compose [aria-label="Attach"]', '.phone-compose [aria-label="Voice"]', '.phone-compose textarea']
      : [trigger, '.composer-toolbar__more', '[data-key="commands"]', '.composer__input']
    const geometry = () => page.evaluate(`${JSON.stringify(controls)}.map(selector => {
      const rect = document.querySelector(selector).getBoundingClientRect()
      return [rect.x, rect.y, rect.width, rect.height].map(Math.round)
    })`)
    await activity("not received", null)
    await page.evaluate(`document.fonts.ready.then(() => { window.activityTrigger = ${team}; window.activityTrigger.focus({preventScroll:true}) })`)
    if (phone) {
      await openDetails()
      await phoneActivity("not received", "subagents 0", null)
      await page.pressEscape()
      await wait(page, `!document.querySelector('dialog[open]') && document.activeElement === window.activityTrigger`)
      await idle(page)
    }
    const loading = await geometry()
    holdShells = false; shellPage.resolve({ ok: true, value: { data: [{ id: "sh_fixture", ownerID: "ses_running", command: "fixture", status: "running", startedAt: 1 }] } })
    await activity("1", "shells 1")
    expect(await geometry()).toEqual(loading)
    expect(await page.evaluate(`document.activeElement === window.activityTrigger && window.activityTrigger === ${team}`)).toBe(true)
    expect(await page.evaluate(`({status:window.activityStore.state().view.status,started:window.activityStore.state().view.executionStarted ?? null})`)).toEqual({ status: "running", started: null })
    if (phone) {
      await openDetails()
      await phoneActivity("1", "subagents 0 · shells 1", "1")
      controls.push(details, `${sheet} [aria-label="Close Run details"]`)
      await page.evaluate(`window.activityPanel = ${element(details)}; window.activityPanel.focus({preventScroll:true})`)
    }
    if (!phone) {
      await page.evaluate(`${team}.click()`)
      await wait(page, `document.activeElement?.id === 'companion-tab-activity' && !!document.querySelector('#companion-activity:not([hidden]) [data-tab="shell"]')`)
      expect(await page.evaluate(`document.querySelector('[data-tab="subagents"] .team-view__count').textContent`)).toBe("0")
      expect(await page.evaluate(`document.querySelector('[data-tab="shell"] .team-view__count').textContent`)).toBe("1")
    }
    const opened = await geometry()
    truncated = true
    relay.pushEvent("ses_running", { type: "session.execution.succeeded", created: 700, data: {} })
    await activity("at least 1", "shells 1+")
    if (phone) await phoneActivity("at least 1", "subagents 0 · shells 1+", "1+")
    if (!phone) expect(await page.evaluate(`document.querySelector('[data-tab="shell"] .team-view__count').textContent`)).toBe("1+")
    expect(await geometry()).toEqual(opened)
    const dir = process.env.YCODING_EVIDENCE_CAPTURE_DIR
    if (dir) await Bun.write(`${dir}/web-background-shell-team-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
    truncated = false
    exited = true; relay.pushStatus([], [])
    await activity("0", "shells 0")
    if (phone) await phoneActivity("0", "subagents 0 · shells 0", "1")
    if (!phone) expect(await page.evaluate(`document.querySelector('[data-tab="shell"] .team-view__count').textContent`)).toBe("1")
    expect(await geometry()).toEqual(opened)
    if (!phone) expect(await page.evaluate(`document.activeElement?.id`)).toBe("companion-tab-activity")
    expect(await page.evaluate(`window.activityStore.state().view.status`)).toBe("idle")
    if (phone) {
      expect(await page.evaluate(`document.activeElement === window.activityPanel && window.activityPanel === ${element(details)}`)).toBe(true)
      await tap(page, element(details))
      await wait(page, `!!document.querySelector('.phone[data-phone-screen="team"] [data-shell-id="sh_fixture"]')`)
      expect(await page.evaluate(`document.querySelector('[data-shell-id="sh_fixture"] .phone-row__value').textContent`)).toBe("Exited")
    }
    expect(await page.evaluate(`window.fixtureErrors`)).toEqual([])
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
  } finally { shellPage.resolve({ ok: true, value: { data: [] } }); await page.close(); await relay.stop() }
})

test("a permission ask the baseline assessment could not settle names its reason, manual action and grades", async () => {
  const grades = [
    { choice: "allow", confidence: 0.4, evidence: "The route could not grade this request." },
    { choice: "deny", confidence: 0.1, evidence: "No blocking evidence was assessed." },
    { choice: "escalate", confidence: 0.9, evidence: "Strict structured output is unsupported." },
  ]
  for (const [escalation, expected] of [
    [{ reason: "unsupported-output", grades }, ["the selected route does not support strict structured decisions", "configure a decision helper on a supported strict structured-output route"]],
    [{ reason: "refused" }, ["Decision unavailable", "No automatic approval was granted."]],
    [{ reason: "invalid-output" }, ["Decision unavailable", "No automatic approval was granted."]],
  ] as const) {
    const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], permissions: [{ id: "per_escalated", sessionID: "ses_a", action: "shell", resources: ["bun test"], escalation }] })
    const page = await browser.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
      await wait(page, `document.querySelector('.request--permission .request__note[role="status"]') !== null`)
      const card = await page.evaluate(`document.querySelector('.request--permission').textContent`)
      for (const text of [...expected, "Review this request manually", "your decision is required"]) expect(card).toContain(text)
      expect(card).not.toContain("Decision model escalated")
      expect(await page.evaluate(`[...document.querySelectorAll('.request--permission .request__actions button')].map(button => button.textContent.trim())`)).toEqual(["Deny", "Allow once"])
      expect(await page.evaluate(`document.querySelectorAll('.request--permission .decision-grades li').length`)).toBe("grades" in escalation ? 3 : 0)
    } finally { await page.close(); await relay.stop() }
  }
}, 30_000)

test("a browser_script permission ask shows its run mode, source preview and short digest", async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], permissions: [{ id: "per_script", sessionID: "ses_a", action: "browser_script", resources: ["https://example.test/cart"], save: ["https://example.test/cart"],
    metadata: { operation: "run", operationDigest: "private", mode: "code", sourceDigest: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08", sourcePreview: "return document.title" } }] })
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`)
    await wait(page, `document.querySelector('.request--permission') !== null`)
    expect(await page.evaluate(`[...document.querySelectorAll('.request--permission .request__fields dt')].map(term => [term.textContent.trim(), term.nextElementSibling?.textContent.trim() ?? ''])`)).toEqual([
      ["Action", "Browser Script"],
      ["Resources", "https://example.test/cart"],
      ["Always", "https://example.test/cart"],
      ["Mode", "Code"],
      ["Source", "return document.title"],
      ["Digest", "9f86d081884c"],
    ])
  } finally { await page.close(); await relay.stop() }
}, 30_000)

const fixtureURL = (relay: Awaited<ReturnType<typeof startRelayDouble>>) => `http://127.0.0.1:${port}/verify/guardrail-family-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}&http=${encodeURIComponent(relay.httpURL)}`
const recoveryButtons = `[...document.querySelectorAll('.request--guardrail .request__recovery button')].map(button => button.textContent.trim())`

test("a stale guardrail review shows its waiting age, reason and IDs, retries without deciding and cancels so the action does not run", async () => {
  const stale = { ...review, created: Date.now() - 16 * 60_000 }
  let pending: readonly unknown[] = [stale]
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], handler: (request) => {
    if (request.operation === "session.guardrail.request.list") return { ok: true, value: { data: pending } }
    if (request.operation === "session.guardrail.request.retry") return { ok: true, value: { data: stale } }
    if (request.operation === "session.guardrail.request.cancel") { pending = []; return { ok: true, value: null } }
    return "default"
  } })
  const page = await browser.openPage()
  try {
    await page.navigate(fixtureURL(relay))
    await wait(page, `document.querySelector('.request--guardrail [data-guardrail-age]') !== null`)
    expect(await page.evaluate(`(() => { const card = document.querySelector('.request--guardrail'); return { age: card.querySelector('[data-guardrail-age]').textContent.trim(), stale: card.querySelector('[data-guardrail-stale]')?.textContent.trim() ?? '', shown: ["Deletion requires review", "ses_child", "grq_child"].filter(text => card.textContent.includes(text)), actions: [...card.querySelectorAll('.request__actions button')].map(button => button.textContent.trim()) } })()`)).toEqual({
      age: "Waiting 16 min", stale: "Stale", shown: ["Deletion requires review", "ses_child", "grq_child"], actions: ["Deny", "Allow once", "Allow for this Session"],
    })
    expect(await page.evaluate(recoveryButtons)).toEqual(["Cancel", "Retry"])
    await page.evaluate(`[...document.querySelectorAll('.request--guardrail .request__recovery button')].find(button => button.textContent.trim() === 'Retry').click()`)
    await wait(page, `!document.querySelector('.request--guardrail .request__recovery button').disabled`)
    expect(relay.requests.filter((request) => request.operation === "session.guardrail.request.retry")).toMatchObject([{ sessionID: "ses_a", input: { requestID: "grq_child" } }])
    const askedAt = await page.evaluate(`window.guardrailStore.state().view.requests.find(request => request.id === 'grq_child').askedAt`)
    relay.pushEvent("ses_a", { type: "guardrail.asked", created: Date.now(), data: stale })
    await wait(page, `window.guardrailStore.state().view.requests.find(request => request.id === 'grq_child')?.askedAt !== ${JSON.stringify(askedAt)}`)
    expect(await page.evaluate(`(() => { const cards = document.querySelectorAll('.request--guardrail'); return { cards: cards.length, age: cards[0]?.querySelector('[data-guardrail-age]')?.textContent.trim() ?? '', stale: cards[0]?.querySelector('[data-guardrail-stale]')?.textContent.trim() ?? '', notices: [...document.querySelectorAll('.notice')].map(node => node.textContent).filter(text => /did not run|approved/i.test(text)), storeNotice: window.guardrailStore.state().notice ?? '' } })()`)).toEqual({ cards: 1, age: "Waiting 16 min", stale: "Stale", notices: [], storeNotice: "" })
    expect(relay.requests.filter((request) => request.operation === "session.guardrail.request.reply")).toEqual([])
    await page.evaluate(`[...document.querySelectorAll('.request--guardrail .request__recovery button')].find(button => button.textContent.trim() === 'Cancel').click()`)
    await wait(page, `document.querySelector('.request') === null`)
    expect(relay.requests.filter((request) => request.operation === "session.guardrail.request.cancel")).toMatchObject([{ sessionID: "ses_a", input: { requestID: "grq_child" } }])
    relay.pushEvent("ses_a", { type: "guardrail.cancelled", created: Date.now(), data: { rootSessionID: "ses_a", sessionID: "ses_child", requestID: "grq_child", reason: "cancelled" } })
    await wait(page, `document.body.textContent.includes('did not run')`)
    expect(relay.requests.filter((request) => request.operation === "session.guardrail.request.reply")).toEqual([])
  } finally { await page.close(); await relay.stop() }
})

test("a fresh review shows its waiting age without the Stale marker", async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [{ ...review, created: Date.now() - 2 * 60_000 }] })
  const page = await browser.openPage()
  try {
    await page.navigate(fixtureURL(relay))
    await wait(page, `document.querySelector('.request--guardrail [data-guardrail-age]') !== null`)
    expect(await page.evaluate(`document.querySelector('[data-guardrail-age]').textContent.trim()`)).toBe("Waiting 2 min")
    expect(await page.evaluate(`document.querySelector('[data-guardrail-stale]')`)).toBeNull()
  } finally { await page.close(); await relay.stop() }
})

for (const reason of ["cancelled", "expired"] as const) test(`a ${reason} review event removes its card with a notice that the action did not run`, async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [{ ...review, created: Date.now() }] })
  const page = await browser.openPage()
  try {
    await page.navigate(fixtureURL(relay))
    await wait(page, `document.querySelector('.request--guardrail') !== null`)
    relay.pushEvent("ses_a", { type: "guardrail.cancelled", created: Date.now(), data: { rootSessionID: "ses_a", sessionID: "ses_child", requestID: "grq_child", reason } })
    await wait(page, `document.querySelector('.request') === null`)
    const notice = await page.evaluate(`[...document.querySelectorAll('.notice')].map(node => node.textContent).join(' ')`)
    expect(notice).toContain(reason === "expired" ? "expired" : "cancelled")
    expect(notice).toContain("did not run")
    expect(notice).not.toContain("approved")
  } finally { await page.close(); await relay.stop() }
})

for (const operation of ["session.guardrail.request.reply", "session.guardrail.request.cancel", "session.guardrail.request.retry"] as const) test(`not found from ${operation} removes the card without treating the review as approved`, async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [{ ...review, created: Date.now() }], handler: (request) => request.operation === operation ? { ok: false, code: "not_found", message: "Guardrail request not found" } : "default" })
  const page = await browser.openPage()
  try {
    await page.navigate(fixtureURL(relay))
    await wait(page, `document.querySelector('.request--guardrail') !== null`)
    const target = operation === "session.guardrail.request.reply" ? `document.querySelector('.request--guardrail .request__actions button')` : `[...document.querySelectorAll('.request--guardrail .request__recovery button')].find(button => button.textContent.trim() === ${JSON.stringify(operation.endsWith("cancel") ? "Cancel" : "Retry")})`
    await page.evaluate(`${target}.click()`)
    await wait(page, `document.querySelector('.request') === null`)
    expect(await page.evaluate(`window.guardrailStore.state().notice`)).toBe("This review is no longer pending. Nothing was approved.")
    expect(await page.evaluate(`window.guardrailStore.state().mutations.filter(mutation => mutation.kind === 'guardrail').length`)).toBe(0)
  } finally { await page.close(); await relay.stop() }
})

test("a reconnect re-lists pending reviews so a review settled while offline leaves no Waiting card", async () => {
  let pending: readonly unknown[] = [{ ...review, created: Date.now() }]
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], handler: (request) => request.operation === "session.guardrail.request.list" ? { ok: true, value: { data: pending } } : "default" })
  const page = await browser.openPage()
  try {
    await page.navigate(fixtureURL(relay))
    await wait(page, `document.querySelector('.request--guardrail') !== null`)
    const lists = relay.requests.filter((request) => request.operation === "session.guardrail.request.list").length
    pending = []
    relay.dropConnections(1012, "restart")
    for (let i = 0; i < 1200 && await page.evaluate(`document.querySelector('.request') !== null`); i++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.request') === null`)).toBe(true)
    expect(relay.requests.filter((request) => request.operation === "session.guardrail.request.list").length).toBeGreaterThan(lists)
  } finally { await page.close(); await relay.stop() }
})

test("a pending guardrail review without a creation time from an older backend shows its reason, IDs and actions without a waiting age", async () => {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], guardrailRequests: [review] })
  const page = await browser.openPage()
  try {
    await page.injectOnNewDocument(`window.__pageErrors = []; addEventListener('error', event => __pageErrors.push(String(event.message))); addEventListener('unhandledrejection', event => __pageErrors.push(String(event.reason)))`)
    await page.navigate(fixtureURL(relay))
    await wait(page, `document.querySelector('.request--guardrail') !== null`)
    expect(await page.evaluate(`(() => { const card = document.querySelector('.request--guardrail'); return { age: card.querySelector('[data-guardrail-age]') !== null, stale: card.querySelector('[data-guardrail-stale]') !== null, shown: ["Deletion requires review", "ses_child", "grq_child"].filter(text => card.textContent.includes(text)), actions: [...card.querySelectorAll('.request__actions button')].map(button => button.textContent.trim()), recovery: [...card.querySelectorAll('.request__recovery button')].map(button => button.textContent.trim()), errors: window.__pageErrors } })()`)).toEqual({
      age: false, stale: false, shown: ["Deletion requires review", "ses_child", "grq_child"], actions: ["Deny", "Allow once", "Allow for this Session"], recovery: ["Cancel", "Retry"], errors: [],
    })
  } finally { await page.close(); await relay.stop() }
})
