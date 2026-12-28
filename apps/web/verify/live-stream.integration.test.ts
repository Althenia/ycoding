import { expect, test } from "bun:test"
import { launchBrowser } from "./cdp"
import { startRelayDouble } from "../test/relay-double"

async function waitFor(check: () => Promise<boolean>, description: string) {
  const deadline = Date.now() + 60_000
  while (!(await check())) {
    if (Date.now() >= deadline) throw new Error("Timed out waiting for " + description)
    await Bun.sleep(40)
  }
}

test("the browser reports a live interruption and reconciles final text on the same socket", async () => {
  const chrome = process.env.YCODING_WEB_CHROME
  if (!chrome) throw new Error("Set YCODING_WEB_CHROME to an installed Chrome executable.")
  const url = "http://127.0.0.1:4508/verify/activity-order-fixture.html"
  const messages: unknown[] = [
    { id: "msg_user", type: "user", text: "Earlier prompt", time: { created: 1 } },
    { id: "msg_live", type: "assistant", time: { created: 2 }, content: [{ type: "text", text: "" }] },
  ]
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], messages: { ses_a: messages }, handler(request) {
    if (request.operation === "session.interaction.status") return { ok: true, value: { data: { state: "unavailable" } } }
    if (request.operation === "coordination.list") return { ok: true, value: { data: [] } }
    if (request.operation === "coordination.settings") return { ok: true, value: { data: { enabled: false, categories: [] } } }
    return "default"
  } })
  const server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", "4508", "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore",
  })
  let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
  try {
    browser = await launchBrowser(chrome, 390, 844)
    const page = await browser.openPage()
    async function visible(expression: string) {
      await waitFor(async () => Boolean(await page.evaluate(expression)), expression)
    }
    await waitFor(() => fetch(url).then(response => response.ok, () => false), "the fixture server")
    await page.navigate(url + "?relay=" + encodeURIComponent(relay.wsURL("dev_1")))
    await visible("window.activityStore?.state().sessions.length > 0")
    await page.evaluate("window.activityOpen('ses_a')")
    await visible("window.activityStore.state().view?.messages.length === 2")
    const sockets = relay.connections
    const part = { assistantMessageID: "msg_live", ordinal: 0 }
    relay.pushEvent("ses_a", { type: "session.text.delta", data: { ...part, delta: "prefix" } })
    await visible("document.body.innerText.includes('prefix')")
    relay.endEvents("ses_a")
    await visible("[...document.querySelectorAll('[role=status]')].some(n => n.textContent.includes('missing parts until the final output'))")
    expect(await page.evaluate("document.body.innerText.includes('prefix')")).toBe(true)
    expect(await page.evaluate("document.body.innerText.includes('missing middle')")).toBe(false)
    relay.pushEvent("ses_a", { type: "session.text.ended", data: { ...part, text: "prefix missing middle final" } })
    await visible("document.body.innerText.includes('prefix missing middle final')")

    // A complete message that never arrived live can also be restored by snapshot.
    messages[1] = { id: "msg_live", type: "assistant", time: { created: 2, completed: 3 }, content: [{ type: "text", text: "prefix missing middle final" }] }
    messages.push({ id: "msg_snapshot", type: "assistant", time: { created: 4, completed: 5 }, content: [{ type: "text", text: "Snapshot-only reply" }] })
    relay.endEvents("ses_a")
    await visible("document.body.innerText.includes('Snapshot-only reply')")
    expect(await page.evaluate("window.activityStore.state().view.messages.map(m => m.id)")).toEqual(["msg_user", "msg_live", "msg_snapshot"])
    expect(relay.connections).toBe(sockets)
    expect(relay.closeEvents).toEqual([])
    expect(relay.requests.filter(r => r.operation === "event.subscribe").map(r => r.sessionID)).toEqual(["ses_a", "ses_a", "ses_a"])
  } finally {
    await browser?.close()
    await relay.stop()
    server.kill()
    await server.exited
  }
}, 240_000)

test("one activity node and clock survive writing, tool and reasoning transitions and stop after settlement", async () => {
  const executable = process.env.YCODING_WEB_CHROME
  if (!executable) throw new Error("YCODING_WEB_CHROME is required")
  const messages = [{ id: "msg_u", type: "user", text: "Fixture", time: { created: 1 } }, { id: "msg_a", type: "assistant", time: { created: 2 }, content: [] }]
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], messages: { ses_a: messages }, handler(request) {
    if (request.operation === "session.interaction.status") return { ok: true, value: { data: { state: "unavailable" } } }
    if (request.operation === "coordination.list") return { ok: true, value: { data: [] } }
    if (request.operation === "coordination.settings") return { ok: true, value: { data: { enabled: false, categories: [] } } }
    return "default"
  } })
  const url = "http://127.0.0.1:4509/verify/activity-order-fixture.html"
  const server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", "4509", "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore",
  })
  const browser = await launchBrowser(executable, 390, 844)
  try {
    await waitFor(() => fetch(url).then(response => response.ok, () => false), "live activity fixture")
    for (const width of [390, 1440]) {
      const page = await browser.openPage()
      await page.setViewport(width, 844)
      await page.setReducedMotion(width === 390)
      await page.navigate(url + "?relay=" + encodeURIComponent(relay.wsURL("dev_1")))
      await waitFor(async () => Boolean(await page.evaluate("window.activityStore?.state().sessions.length > 0")), "session rail")
      await page.evaluate("window.activityOpen('ses_a')")
      await waitFor(async () => Boolean(await page.evaluate("window.activityStore.state().view?.messages.length === 2 && document.querySelector('.composer__input') !== null")), "messages and composer")
      await page.evaluate(`(() => {
        const start = window.setInterval.bind(window), cancel = window.clearInterval.bind(window)
        window.clocks = new Set(); window.creations=0
        window.setInterval = (fn, ms, ...args) => { const id=start(fn,ms,...args); if (ms===1000) {window.clocks.add(id); window.creations++} return id }
        window.clearInterval = id => {window.clocks.delete(id); cancel(id)}
        const input=document.querySelector('.composer__input'); input.focus(); input.value='keep my draft'; input.dispatchEvent(new Event('input',{bubbles:true}))
      })()`)
      const snapshots = () => relay.requests.filter(request => request.operation === "session.snapshot").length
      const start = snapshots()
      const send = async (type: string, data: Record<string, unknown>) => {
        relay.pushEvent("ses_a", { type, data })
        await relay.delivered()
        await page.evaluate("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))")
      }
      await send("session.execution.started", {})
      await waitFor(async () => Boolean(await page.evaluate("document.querySelector('.transcript-activity__live') !== null")), "running status")
      await page.evaluate(`(() => {
        window.firstRow=document.querySelector('.transcript-activity'); window.firstWord=document.querySelector('.working-shimmer'); window.framesSeen=[]
        window.observeFrame=() => {
          const row=document.querySelector('.transcript-activity'), input=document.querySelector('.composer__input')
          window.framesSeen.push({time:performance.now(),row:row===window.firstRow, word:document.querySelector('.working-shimmer')===window.firstWord, count:document.querySelectorAll('.transcript-activity').length,height:row?.getBoundingClientRect().height,composer:input.getBoundingClientRect().y,focus:document.activeElement===input,draft:input.value==='keep my draft',sync:document.body.innerText.includes('Synchronizing'),clocks:window.clocks.size,creations:window.creations})
          window.frameHandle=requestAnimationFrame(window.observeFrame)
        }; window.observeFrame()
      })()`)
      const part = { assistantMessageID: "msg_a", ordinal: 0 }
      await send("session.reasoning.started", part)
      await send("session.reasoning.delta", { ...part, delta: "inspect" })
      await send("session.reasoning.ended", { ...part, text: "inspect" })
      const tool = { assistantMessageID: "msg_a", callID: "call_fixture", name: "shell" }
      await send("session.tool.input.started", tool)
      await send("session.tool.called", { assistantMessageID: tool.assistantMessageID, callID: tool.callID, input: { command: "pwd" }, executed: false })
      await send("session.tool.success", { assistantMessageID: "msg_a", callID: tool.callID, structured: {}, content: [], executed: false })
      const text = { ...part, ordinal: 2 }
      await send("session.text.started", text)
      for (const delta of ["first", " second", " third"]) await send("session.text.delta", { ...text, delta })
      await send("session.text.ended", { ...text, text: "first second third" })
      await page.evaluate("cancelAnimationFrame(window.frameHandle)")
      const measured = await page.evaluate(`(() => {
        const f=window.framesSeen, first=f[0]; return {frames:f.length, all:f.every(x=>x.row && x.word && x.count===1 && x.draft && x.focus && !x.sync && x.height===first.height && x.composer===first.composer && x.creations===1 && x.clocks===1),last:f.at(-1),first,finalText:document.body.innerText.includes('first second third')}
      })()`)
      const dir = process.env.YCODING_WEB_CAPTURE_DIR
      if (dir) await Bun.write(`${dir}/live-${width}.json`, JSON.stringify(await page.evaluate("window.framesSeen")))
      await send("session.execution.succeeded", {})
      console.log("activity frames", width, measured)
      expect(measured).toMatchObject({ all: true, finalText: true })
      expect(await page.evaluate("window.clocks.size === 0 && !document.querySelector('.transcript-activity__live')")).toBe(true)
      expect(snapshots()).toBe(start)
      await page.close()
    }
  } finally {
    await browser.close()
    await relay.stop()
    server.kill()
    await server.exited
  }
}, 180_000)
