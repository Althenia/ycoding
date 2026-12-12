import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser } from "./cdp"

const port = 4453
const executable = process.env.YCODING_WEB_CHROME
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  if (!executable) return
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore" })
  for (let attempt = 0; attempt < 60; attempt += 1) {
    if (await fetch(`http://127.0.0.1:${port}/verify/swarm-pane-fixture.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 1000, 800)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Swarm pane fixture did not start")
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

test.skipIf(!executable)("swarm pane follows pushed activity, pauses on user scroll, resumes on demand and drills into sessions and events", async () => {
  const page = await browser!.openPage()
  try {
      await page.navigate(`http://127.0.0.1:${port}/verify/swarm-pane-fixture.html`)
      for (let index = 0; index < 100 && !await page.evaluate(`!!document.querySelector('.swarm-pane')`); index++) await Bun.sleep(50)
      const focused = () => page.evaluate(`document.querySelector('[data-focused="true"]')?.dataset.focusId ?? ''`)
      const push = (id: string, session: string) => page.evaluate(`window.swarmPush({ id: '${id}', created: 5000, type: 'permission.asked', data: { id: 'per_${id}', sessionID: '${session}', action: 'edit', resources: ['x'] } })`)
      const settle = () => Bun.sleep(80)

      expect(await focused()).toBe("evt_swarm_021")
      await push("evt_live_1", "ses_swarm_api")
      await settle()
      expect(await focused()).toBe("ses_swarm_api")
      expect(await page.evaluate(`document.querySelector('[data-action="follow"]').getAttribute('aria-pressed')`)).toBe("true")

      await page.wheel(500, 300, 0, 40)
      await settle()
      expect(await page.evaluate(`document.querySelector('[data-action="follow"]').getAttribute('aria-pressed')`)).toBe("false")
      expect(await page.evaluate(`document.querySelector('[data-action="follow"]').textContent`)).toBe("Resume live")
      await push("evt_live_2", "ses_swarm_docs")
      await settle()
      expect(await focused()).toBe("ses_swarm_api")
      expect(await page.evaluate(`document.querySelector('[aria-label="Live feed"] li').dataset.eventId`)).toBe("evt_live_2")

      await page.evaluate(`document.querySelector('[data-action="follow"]').click()`)
      await settle()
      expect(await focused()).toBe("ses_swarm_docs")

      await page.evaluate(`document.querySelector('[data-focus-id="ses_swarm_tests"] [data-action="open-session"]').click()`)
      expect(await page.evaluate(`document.body.dataset.openedSession`)).toBe("ses_swarm_tests")
      expect(await page.evaluate(`document.querySelector('[data-column="blocked"] [data-action="open-session"]')`)).toBeNull()
      await page.evaluate(`document.querySelector('[data-column="blocked"] .swarm-pane__latest').click()`)
      expect(await page.evaluate(`document.body.dataset.openedEvent`)).toBe("evt_swarm_021")
      expect(await page.evaluate(`document.querySelector('[aria-label="Event details"] dd').textContent`)).toBe("evt_swarm_021")

      await page.evaluate(`document.querySelector('[data-view="graph"]').click()`)
      await settle()
      expect(await page.evaluate(`document.querySelectorAll('.swarm-pane__node').length`)).toBe(8)
      await page.evaluate(`document.querySelector('.swarm-pane__node[data-focus-id="ses_swarm_lint"]').click()`)
      expect(await page.evaluate(`document.body.dataset.openedSession`)).toBe("ses_swarm_lint")
      await page.evaluate(`document.body.dataset.openedEvent = ''; document.querySelector('.swarm-pane__node[data-state="blocked"]').click()`)
      expect(await page.evaluate(`document.body.dataset.openedEvent`)).toBe("evt_swarm_021")

      await page.evaluate(`document.querySelector('[data-view="members"]').click()`)
      await settle()
      expect(await page.evaluate(`document.querySelectorAll('.swarm-pane__roster > li').length`)).toBe(8)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth`)).toBe(true)
  } finally { await page.close() }
}, 60_000)
