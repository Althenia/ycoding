import { mkdir } from "node:fs/promises"
import path from "node:path"
import { decodeNumber, launchBrowser } from "../../apps/web/verify/cdp"
import { randomToken, sha256Hex } from "../../infra/cloudflare/src/auth/crypto"
import { generateVapidKeys } from "../../infra/cloudflare/script/vapid-keys"
import { createLocalWorker, migrateLocal, queryLocal, reservePort, startLocalWorker } from "../../infra/cloudflare/test/support/local-worker"
import { provision } from "../chrome-for-testing"
import { check, reply, statement } from "./browser-check"

const [output, version, image] = process.argv.slice(2)
const owner = process.env.RELEASE_OWNER
const machine = process.env.RELEASE_MACHINE
if (!output || !version || !image || !owner || !machine)
  throw new Error("Use browser.ts <output> <version> <image> with RELEASE_OWNER and RELEASE_MACHINE set")

const source = path.resolve(import.meta.dir, "../..")
const system = image.replace(":", "-")
const cookie = randomToken(32)
const interrupted = new AbortController()
process.on("SIGINT", () => interrupted.abort())
process.on("SIGTERM", () => interrupted.abort())

await check({
  source,
  output,
  version,
  image,
  machine,
  owner,
  scratch: path.join(output, `browser-${system}`),
  signal: interrupted.signal,
  environment: Object.fromEntries(["PATH", "PODMAN_CONNECTIONS_CONF", "CONTAINERS_CONF_OVERRIDE", "CONTAINERS_MACHINE_PROVIDER"].flatMap((name) => process.env[name] ? [[name, process.env[name]!]] : [])),
  limits: { connect: 900_000, step: 300_000, cleanup: 60_000 },
  relay: async (scratch) => {
    await mkdir(scratch, { recursive: true })
    const port = await reservePort()
    const origin = `http://127.0.0.1:${port}`
    const headers = { cookie: `yc_session=${cookie}`, origin }
    const vapid = await generateVapidKeys()
    const local = await createLocalWorker({
      name: "ycoding-release-browser",
      scratchRoot: scratch,
      vars: {
        GOOGLE_CLIENT_ID: "local-release",
        GOOGLE_CLIENT_SECRET: "synthetic",
        GOOGLE_ALLOWED_EMAILS: "release@example.invalid",
        VAPID_PUBLIC_KEY: vapid.VAPID_PUBLIC_KEY,
        VAPID_PRIVATE_KEY: vapid.VAPID_PRIVATE_KEY,
        VAPID_SUBJECT: "mailto:local-test@example.invalid",
      },
    })
    await migrateLocal(local, path.join(source, "infra/cloudflare/migrations"))
    const now = Date.now()
    await queryLocal(local, `INSERT INTO "user" VALUES ('usr_release', ${now}); INSERT INTO browser_session (id,user_id,created_at,expires_at) VALUES ('${await sha256Hex(cookie)}','usr_release',${now},${now + 3_600_000});`)
    const worker = await startLocalWorker(local, port)
    return {
      port,
      async enroll() {
        const response = await fetch(`${origin}/api/devices/enrollments`, { method: "POST", headers })
        if (!response.ok) throw new Error(`The local Worker refused the enrollment: HTTP ${response.status}`)
        return await response.json() as { enrollmentID: string; code: string }
      },
      async online(device) {
        const listed = await (await fetch(`${origin}/api/devices?relay=5`, { headers })).json() as { devices: { id: string; online: boolean }[] }
        return listed.devices.some((entry) => entry.id === device && entry.online)
      },
      async stop() {
        worker.kill()
        await worker.exited
        for (let attempt = 0; attempt < 100; attempt += 1) {
          if (!await fetch(`${origin}/health`, { signal: AbortSignal.timeout(1_000) }).then(() => true, () => false)) return
          await Bun.sleep(100)
        }
        throw new Error(`The local relay still answers at ${origin}`)
      },
    }
  },
  browser: async (relay, scratch) => {
    const origin = `http://127.0.0.1:${relay.port}`
    const chrome = process.env.YCODING_WEB_CHROME ?? await provision({ destination: path.join(output, "chrome") })
    const browser = await launchBrowser(chrome, 1280, 900, {
      profile: path.join(scratch, "profile"),
      env: { PATH: process.env.PATH ?? "", HOME: path.join(scratch, "home"), TMPDIR: path.join(scratch, "tmp") },
    })
    const page = await browser.openPage().catch(async (error: unknown) => {
      await browser.close()
      throw error
    })
    return {
      async show(session, device) {
        await page.navigate(`${origin}/health`)
        await page.evaluate(`document.cookie = ${JSON.stringify(`yc_session=${cookie}; path=/`)}`)
        await page.navigate(`${origin}/remote/session?device_id=${device}&session_id=${session}`)
      },
      replies: () => page.evaluate(`(document.querySelector('.conversation-pane')?.innerText ?? '').split(${JSON.stringify(reply)}).length - 1`, decodeNumber),
      async send(text) {
        await page.evaluate(`(() => { const input = document.querySelector('textarea[aria-label="Message your agent"]'); input.focus(); input.value = ${JSON.stringify(text)}; input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
      },
      async screenshot() {
        await Bun.write(path.join(output, `browser-${system}.png`), Buffer.from(await page.screenshot(), "base64"))
      },
      close: () => browser.close(),
    }
  },
})
console.log(`PASS browser: ${statement}`)
process.exit(0)
