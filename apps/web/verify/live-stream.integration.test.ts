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
