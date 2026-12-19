import { afterAll, beforeAll, expect, test } from "bun:test"
import { startRelayDouble } from "../test/relay-double"
import { launchBrowser } from "./cdp"
import { freePort } from "./free-port"

const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let port = 0
let vite: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  vite = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  let ready = false
  for (let attempt = 0; attempt < 60; attempt += 1) {
    if (
      await fetch(`http://127.0.0.1:${port}/verify/remote.html`)
        .then((response) => response.ok)
        .catch(() => false)
    ) {
      ready = true
      break
    }
    await Bun.sleep(100)
  }
  if (!ready) throw new Error(`Vite fixture server did not start on port ${port}`)
  browser = await launchBrowser(browserPath, 1440, 1200)
})

afterAll(async () => {
  await browser?.close()
  vite?.kill()
  if (vite) await vite.exited
})

async function waitFor(condition: () => Promise<boolean>, label: string, attempts = 100, delayMs = 50): Promise<void> {
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    if (await condition()) return
    await Bun.sleep(delayMs)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

for (const [decision, reply] of [
  ["Deny", "reject"],
  ["Allow once", "once"],
  ["Allow for this Session", "always"],
] as const) {
  test(`a rendered guardrail review sends one ${decision} over the relay wire and removes its card`, async () => {
    let release: (() => void) | undefined
    const held = new Promise<void>((resolve) => {
      release = resolve
    })
    const relay = await startRelayDouble({
      advertisedSessions: ["ses_fixture"],
      handler: async (request) => {
        if (request.operation === "session.guardrail.request.reply") await held
        return "default" as const
      },
    })
    const page = await browser!.openPage()
    try {
      await page.navigate(
        `http://127.0.0.1:${port}/verify/remote.html?scenario=permission-guardrail-form-requests-768&relay=${encodeURIComponent(relay.wsURL("dev_1"))}`,
      )
      await waitFor(
        async () =>
          (await page.evaluate(
            `document.querySelector('.request--guardrail .request__header')?.textContent?.includes('Guardrail · destructive-git') === true`,
          )) === true,
        "guardrail card header",
      )
      expect(
        await page.evaluate(
          `[...document.querySelectorAll('.request--guardrail .request__actions button')].map(button => button.textContent.trim())`,
        ),
      ).toEqual(["Deny", "Allow once", "Allow for this Session"])
      await page.evaluate(
        `[...document.querySelectorAll('.request--guardrail .request__actions button')].find(button => button.textContent.trim() === ${JSON.stringify(decision)})?.click()`,
      )
      await waitFor(async () => relay.requests.length > 0, `relay receipt for ${decision}`)
      expect(relay.rejectedFrames).toEqual([])
      expect(
        relay.requests.map((request) => ({
          operation: request.operation,
          sessionID: request.sessionID,
          input: request.input,
        })),
      ).toEqual([
        { operation: "session.guardrail.request.reply", sessionID: "ses_fixture", input: { requestID: "grq_force", reply } },
      ])
      expect(await page.evaluate(`document.querySelector('.request--guardrail') !== null`)).toBe(true)
      expect(
        await page.evaluate(
          `[...document.querySelectorAll('.request--guardrail .request__actions button')].every(button => button.disabled)`,
        ),
      ).toBe(true)
      await page.evaluate(
        `[...document.querySelectorAll('.request--guardrail .request__actions button')].find(button => button.textContent.trim() === ${JSON.stringify(decision)})?.click()`,
      )
      if (!release) throw new Error("The relay did not hold the guardrail reply")
      release()
      await waitFor(
        async () => (await page.evaluate(`document.querySelector('.request--guardrail') === null`)) === true,
        `removal of guardrail card after ${decision}`,
      )
      expect(await page.evaluate(`document.querySelector('.request--guardrail') === null`)).toBe(true)
      expect(relay.rejectedFrames).toEqual([])
      expect(relay.requests).toHaveLength(1)
    } finally {
      release?.()
      await page.close()
      await relay.stop()
    }
  }, 30_000)
}
