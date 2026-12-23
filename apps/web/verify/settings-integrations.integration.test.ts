import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser } from "./cdp"

const port = 4392
const executable = process.env.YCODING_WEB_CHROME!
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 100 && !(await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((r) => r.ok, () => false)); i++) await Bun.sleep(100)
  browser = await launchBrowser(executable, 1363, 936)
}, 40_000)

afterAll(async () => {
  await browser.close()
  server.kill()
})

const checked = `[...document.querySelectorAll('[role="switch"][aria-label="Plugins"],[role="switch"][aria-label="MCP servers"]')].map(node => node.getAttribute('aria-checked')).join()`

async function open(query: string) {
  const page = await browser.openPage()
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings${query}#settings/tools`)
  for (let i = 0; i < 200 && (await page.evaluate(checked)) !== "true,true"; i++) await Bun.sleep(100)
  expect(await page.evaluate(checked)).toBe("true,true")
  await page.evaluate(`document.querySelector('[role="switch"][aria-label="Plugins"]').click()`)
  await Bun.sleep(500)
  return page
}

describe("#60 integration switches", () => {
  test("a saved switch shows the machine's new value and leaves the other alone", async () => {
    const page = await open("")
    expect(await page.evaluate(checked)).toBe("false,true")
  }, 40_000)

  test("a failed save changes nothing and states the machine's reason", async () => {
    const page = await open("&switchesFail=1")
    expect(await page.evaluate(checked)).toBe("true,true")
    expect(await page.evaluate(`document.querySelector('.preferences__body').textContent.includes('The switch could not be saved.')`)).toBe(true)
  }, 40_000)
})
