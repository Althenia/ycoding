import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 120; attempt += 1) {
    if (
      await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then(
        (response) => response.ok,
        () => false,
      )
    )
      break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1363, 936)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

async function until(page: Page, expression: string, label: string, attempts = 240) {
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    if ((await page.evaluate(expression)) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

async function openWorkspace(query: string, width = 375, height = 812) {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}#screen/50`)
  await until(
    page,
    `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Workspace'`,
    "Workspace settings mounted",
  )
  await page.evaluate(`document.fonts.ready`)
  return page
}

describe("Web #50 Workspace settings", () => {
  test("no-session state shows Workspace defaults once and Reset resets only local tool grouping and paste preferences", async () => {
    const page = await openWorkspace("view=settings&noSelection=1", 375, 812)
    try {
      const headingLabels = await page.evaluate(
        `(() => {
          const text = document.querySelector('#workspace-defaults-heading')?.textContent?.trim() ?? ''
          const section = document.querySelector('[aria-labelledby="workspace-defaults-heading"]')
          const strongs = section ? [...section.querySelectorAll('.preferences__row strong')].map((el) => el.textContent?.trim() ?? '') : []
          const occurrences = section ? (section.textContent?.match(/Workspace defaults/g) ?? []).length : 0
          const reset = document.querySelector('.preferences__heading .preferences__reset')
          return {
            heading: text,
            strongs: strongs.join('|'),
            occurrences,
            resetLabel: reset?.getAttribute('aria-label') ?? '',
            resetText: reset?.textContent?.trim() ?? '',
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            heading: decodeString(record["heading"]),
            strongs: decodeString(record["strongs"]),
            occurrences: decodeNumber(record["occurrences"]),
            resetLabel: decodeString(record["resetLabel"]),
            resetText: decodeString(record["resetText"]),
          }
        },
      )
      expect(headingLabels.heading).toBe("Workspace defaults")
      expect(headingLabels.occurrences).toBe(1)
      expect(headingLabels.strongs).not.toContain("Workspace defaults")
      expect(headingLabels.resetText).toBe("Reset")
      expect(headingLabels.resetLabel).toBe("Reset local tool grouping and paste preferences")

      await page.evaluate(
        `(() => {
          localStorage.setItem('ycoding.workspace.display.v3', JSON.stringify({
            side: 'left',
            startup: false,
            accent: 'Sky',
            density: 'Compact',
            size: 'Large',
            toolCalls: 'separate',
            collapsePastes: 'never',
            keys: { commands: 'Mod+K', new: 'Mod+N', settings: 'Mod+,', focus: 'Alt+2' },
          }))
          location.reload()
        })()`,
      )
      await until(
        page,
        `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Workspace'`,
        "Workspace reloaded",
      )
      await page.evaluate(`document.querySelector('.preferences__heading .preferences__reset')?.click(); true`)
      await until(
        page,
        `(() => {
          const raw = localStorage.getItem('ycoding.workspace.display.v3')
          if (!raw) return false
          const prefs = JSON.parse(raw)
          return prefs.toolCalls === 'grouped' && prefs.collapsePastes === '10'
        })()`,
        "local tool grouping and paste preferences reset",
      )

      const afterReset = await page.evaluate(
        `(() => {
          const prefs = JSON.parse(localStorage.getItem('ycoding.workspace.display.v3') ?? '{}')
          return {
            toolCalls: prefs.toolCalls ?? '',
            collapsePastes: prefs.collapsePastes ?? '',
            accent: prefs.accent ?? '',
            density: prefs.density ?? '',
            size: prefs.size ?? '',
            side: prefs.side ?? '',
            startup: String(prefs.startup),
            status: document.querySelector('[aria-labelledby="workspace-conversation-heading"] [role="status"]')?.textContent?.trim() ?? '',
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            toolCalls: decodeString(record["toolCalls"]),
            collapsePastes: decodeString(record["collapsePastes"]),
            accent: decodeString(record["accent"]),
            density: decodeString(record["density"]),
            size: decodeString(record["size"]),
            side: decodeString(record["side"]),
            startup: decodeString(record["startup"]),
            status: decodeString(record["status"]),
          }
        },
      )
      expect(afterReset.toolCalls).toBe("grouped")
      expect(afterReset.collapsePastes).toBe("10")
      expect(afterReset.accent).toBe("Sky")
      expect(afterReset.density).toBe("Compact")
      expect(afterReset.size).toBe("Large")
      expect(afterReset.side).toBe("left")
      expect(afterReset.startup).toBe("false")
      expect(afterReset.status).toContain("reset")
    } finally {
      await page.close()
    }
  }, 30_000)

  test("live session preserves independent autonomy controls and retains goal draft across Model & reasoning roundtrip", async () => {
    const page = await openWorkspace("view=settings", 1363, 936)
    const draft = "Preserve draft across settings link roundtrip"
    try {
      await until(
        page,
        `document.querySelector('input[aria-label="Session goal draft"]') !== null`,
        "goal draft input mounted",
      )

      const initialModes = await page.evaluate(
        `(() => ({
          permissions: document.querySelector('select[aria-label="permissions"]')?.value ?? '',
          guardrails: document.querySelector('select[aria-label="guardrails"]')?.value ?? '',
          answers: document.querySelector('select[aria-label="answers"]')?.value ?? '',
          sandbox: document.querySelector('button[role="switch"][aria-label="Sandbox"]')?.getAttribute('aria-checked') ?? '',
        }))()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            permissions: decodeString(record["permissions"]),
            guardrails: decodeString(record["guardrails"]),
            answers: decodeString(record["answers"]),
            sandbox: decodeString(record["sandbox"]),
          }
        },
      )

      await page.evaluate(
        `(() => {
          const input = document.querySelector('input[aria-label="Session goal draft"]')
          input.value = ${JSON.stringify(draft)}
          input.dispatchEvent(new Event('input', { bubbles: true }))
        })()`,
      )

      await page.evaluate(`document.querySelector('.preferences__heading .preferences__reset')?.click(); true`)
      await until(
        page,
        `document.querySelector('[aria-labelledby="workspace-conversation-heading"] [role="status"]') !== null`,
        "local reset status shown",
      )

      const afterResetModes = await page.evaluate(
        `(() => ({
          permissions: document.querySelector('select[aria-label="permissions"]')?.value ?? '',
          guardrails: document.querySelector('select[aria-label="guardrails"]')?.value ?? '',
          answers: document.querySelector('select[aria-label="answers"]')?.value ?? '',
          sandbox: document.querySelector('button[role="switch"][aria-label="Sandbox"]')?.getAttribute('aria-checked') ?? '',
          draft: document.querySelector('input[aria-label="Session goal draft"]')?.value ?? '',
        }))()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            permissions: decodeString(record["permissions"]),
            guardrails: decodeString(record["guardrails"]),
            answers: decodeString(record["answers"]),
            sandbox: decodeString(record["sandbox"]),
            draft: decodeString(record["draft"]),
          }
        },
      )
      expect(afterResetModes.permissions).toBe(initialModes.permissions)
      expect(afterResetModes.guardrails).toBe(initialModes.guardrails)
      expect(afterResetModes.answers).toBe(initialModes.answers)
      expect(afterResetModes.sandbox).toBe(initialModes.sandbox)
      expect(afterResetModes.draft).toBe(draft)

      await page.evaluate(
        `[...document.querySelectorAll('.preferences__inner button')].find((btn) => btn.textContent?.trim() === 'Model & reasoning')?.click()`,
      )
      await until(
        page,
        `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Models & providers' && location.hash === '#settings/models'`,
        "drilled to Models & providers",
      )
      await page.evaluate(`document.querySelector('.preferences__origin')?.click()`)
      await until(
        page,
        `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Workspace' && location.hash === '#settings/workspace'`,
        "returned to Workspace",
      )
      expect(
        await page.evaluate(
          `document.querySelector('input[aria-label="Session goal draft"]')?.value ?? ''`,
          decodeString,
        ),
      ).toBe(draft)
    } finally {
      await page.close()
    }
  }, 30_000)
})
