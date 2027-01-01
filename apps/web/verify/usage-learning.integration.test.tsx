import { expect, test } from "bun:test"
import { remotePayloadCodecs } from "@ycoding-ai/remote"
import { readWireMessage, writeWireMessage } from "@ycoding-ai/remote/wire"
import { renderToString } from "solid-js/web"
import { readUsageOverview } from "../src/remote/queries"
import { FeatureReceipt, UsageFeatures } from "../src/remote/ui/usage-features"
import { selectFeatures } from "../src/remote/ui/usage-feature-model"
import { settleUsageSection } from "../src/remote/ui/usage-model"
import { mkdir } from "node:fs/promises"
import { join } from "node:path"
import { startRelayDouble } from "../test/relay-double"
import { decodeArray, decodeNumber, decodeRecord, decodeString, launchBrowser, settled, until } from "./cdp"
import { element, idle, named, tap } from "./phone-connected-actions"

const publication = async () => {
  if (process.stdin.isTTY) throw new Error("Pipe the isolated source discovery usage.dashboard publication to stdin.")
  const source = decodeRecord(await Bun.stdin.json())
  const codec = remotePayloadCodecs.get("usage.dashboard")!.result
  const bytes = codec.encode(writeWireMessage(codec.schema, { data: source }))
  const value = decodeRecord(decodeRecord(readWireMessage(codec.schema, codec.decode(bytes))).data)
  expect(value).toEqual(source)
  const state = readUsageOverview(value)
  expect(state?.phase).toBe("ready")
  const report = state?.data?.features
  if (!state || !report) throw new Error("The published feature comparison was lost")
  expect(source.features).toEqual(report)
  expect(report).toMatchObject({ scope: "backend", collection: "enabled", status: "insufficient_evidence", revision: source.revision, asOf: source.asOf })
  const sorted = selectFeatures(report.rows, { family: "harness" }, "verified", "desc")
  const row = sorted[0]
  if (row?.id !== "learning.discovery") throw new Error("Missing the verified discovery entry in Harness²")
  expect(row).toMatchObject({ observations: 7, attempted: 7, verified: 7, failed: 0, unit: "source_check", basis: "local_paired",
    status: "insufficient_evidence", taskClass: "committed_source_checks" })
  expect(row.receipt).toContain("Isolated Git only. No live change.")
  expect(row.uncertainty).toContain("no general benefit established")
  expect(row.effect).toBeUndefined()
  expect(row.knownCost).toBeUndefined()
  return { source, state, report, row }
}

const prepared = publication()
const disclaimer = "Policy decisions and holdout results are not included in this receipt."

test("the Core discovery publication survives v5 and a failed refresh, then recovers without inferring a gain", async () => {
  const { source, state, report, row } = await prepared
  const render = (value: typeof state, connected = true, enabled = true) => renderToString(() =>
    <UsageFeatures state={value} connected={connected} consent={{ status: enabled ? "enabled" : "disabled" }} />).replaceAll("<!--!$-->", "")
  const original = render(state)
  expect(original).toContain('data-feature-id="learning.discovery"')
  expect(original).toContain("Insufficient evidence")
  expect(original).toContain("7 verified of 7")
  expect(original).toContain("Source check")
  const failed = settleUsageSection(state, { phase: "error", message: "Publication unavailable" })
  expect(render(failed)).toContain("Refresh failed · Showing the last confirmed feature comparison")
  expect(render(failed)).toContain('data-feature-id="learning.discovery"')
  expect(render(failed, false)).toContain("Offline · Showing the last confirmed feature comparison")
  expect(render(failed, false, false)).not.toContain("data-feature-id")
  const malformed = readUsageOverview({ ...source, features: { ...report, revision: "not-this-publication" } })!
  expect(render(malformed)).toContain("Feature evidence could not be verified for this update.")
  expect(render(malformed)).not.toContain(row.label)
  const restored = settleUsageSection(failed, readUsageOverview(source)!)
  expect(source.features).toEqual(restored.data?.features)
  expect(render(restored)).toBe(original)
  const receipt = (id: string) => renderToString(() => <FeatureReceipt report={report} row={report.rows.find(item => item.id === id)!} />).replaceAll("<!--!$-->", "")
  const body = receipt(row.id)
  expect(body).toContain(row.receipt)
  expect(body).toContain(row.uncertainty!)
  expect(body).toContain(report.revision)
  expect(body).toContain("<dt>Verified</dt><dd>7</dd>")
  expect(body).toContain("<dt>Failed</dt><dd>0</dd>")
  expect(body).not.toContain(disclaimer)
  expect(body).not.toMatch(/<dt>Effect|improved|regressed|\$|per verified/i)
  expect(receipt("service.harness")).toContain(disclaimer)
})

for (const [width, height, theme] of [[1363, 936, "dark"], [950, 816, "light"], [390, 844, "dark"], [375, 812, "light"]] as const) {
  test(`the built ${width}px usage page reads the original discovery receipt, retries and restores focus`, async () => {
    const { source, report, row } = await prepared
    const chrome = process.env.YCODING_WEB_CHROME
    const dist = process.env.YCODING_WEB_VERIFY_DIST
    if (!chrome || !dist?.startsWith("/") || !await Bun.file(join(dist, "index.html")).exists()) throw new Error("Supply a local production Web build and Chrome")
    const phone = width < 768
    const pending = Promise.withResolvers<void>()
    const repeated = Promise.withResolvers<void>()
    const blocked = { current: true, received: 0 }
    const relay = await startRelayDouble({
      mode: "tracks",
      handler: async request => {
        if (request.operation !== "usage.dashboard") return "default"
        if (blocked.current) return { ok: true, value: { data: { ...source, features: { ...report, revision: "not-this-publication" } } } }
        if (++blocked.received > 1) await repeated.promise
        await pending.promise
        return { ok: true, value: { data: source } }
      },
      fallback: async request => {
        const path = new URL(request.url).pathname
        const file = Bun.file(join(dist, path.startsWith("/remote") ? "index.html" : path))
        return request.method === "GET" && !path.startsWith("/api/") && await file.exists() ? new Response(file) : new Response(null, { status: 404 })
      },
    })
    const browser = await launchBrowser(chrome, width, height).catch(async (error: unknown) => {
      await relay.stop()
      throw error
    })
    try {
      const page = await browser.openPage()
      const rows = `Array.from(document.querySelectorAll('.usage-features [data-feature-id]'),node=>node.dataset.featureId)`
      const trigger = element('[data-feature-id="learning.discovery"] button')
      const button = async (control: string) => {
        await until(page, `!!(${control})`)
        await idle(page)
        if (phone) return tap(page, control)
        await page.evaluate(`(${control}).focus()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
      }
      const capture = async (step: string) => {
        const directory = process.env.YCODING_WEB_CAPTURE_DIR
        if (!directory) return
        await mkdir(directory, { recursive: true })
        await Bun.write(join(directory, `discovery-${width}-${step}-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
      }
      try {
        if (phone) await page.setMobileViewport(width, height)
        await page.setColorScheme(theme)
        await page.setReducedMotion(theme === "light")
        await page.injectOnNewDocument("localStorage.setItem('ycoding.theme', 'system')")
        await page.navigate(`${relay.httpURL}/remote/usage?device_id=dev_1#screen/117`)
        await until(page, `document.querySelector('.usage-features')?.innerText.includes('Feature evidence could not be verified for this update.')`)
        expect(await page.evaluate(rows)).toEqual([])
        const reads = () => relay.requests.filter(request => request.operation === "usage.dashboard")
        const before = reads().length
        blocked.current = false
        await button(named("Retry", ".usage-features"))
        await settled(async () => reads().length > before, () => "Retry did not read the comparison")
        expect(await page.evaluate(rows)).toEqual([])
        pending.resolve()
        await until(page, `!!${trigger}`)
        expect(await page.evaluate(`${trigger}.innerText`)).toContain("7 verified of 7")
        expect(await page.evaluate(`${rows}.sort()`)).toEqual(report.rows.map(item => item.id).sort())
        await button(named("Harness²", ".usage-features"))
        await until(page, `${rows}.length === 2`)
        expect(await page.evaluate(`${rows}.sort()`)).toEqual([row.id, "service.harness"])
        await page.evaluate(`${trigger}.scrollIntoView({block:'center',behavior:'instant'})`)
        await idle(page)
        await page.evaluate(`(() => {
          const trigger = ${trigger}
          const port = trigger.closest('.workspace__scroll,.phone__scroll')
          window.checkPositions = []
          const frame = () => {
            if (!window.checkPositions || !trigger.isConnected) return
            window.checkPositions.push(trigger.getBoundingClientRect().top - port.getBoundingClientRect().top)
            requestAnimationFrame(frame)
          }
          frame()
        })()`)
        await capture("overview")
        const position = `${trigger}.getBoundingClientRect().top`
        const top = await page.evaluate(position, decodeNumber)
        await button(trigger)
        await until(page, `!!document.querySelector('dialog[open] .feature-receipt')`)
        await idle(page)
        const text = await page.evaluate("document.querySelector('.feature-receipt').innerText", decodeString)
        expect(text).toContain(row.receipt)
        expect(text).toContain(row.uncertainty!)
        expect(text).toContain(report.revision)
        expect(text).toContain("Insufficient evidence")
        expect(text).not.toContain(disclaimer)
        expect(text).not.toMatch(/improved|regressed|\$|per verified/i)
        expect(await page.evaluate(`Array.from(document.querySelectorAll('.feature-facts > div'),node=>[node.querySelector('dt').textContent,node.querySelector('dd').textContent]).filter(([label])=>['Verified','Failed'].includes(label))`)).toEqual([["Verified", "7"], ["Failed", "0"]])
        await capture("receipt")
        expect(await page.evaluate(`['.feature-receipt', '.feature-facts', 'dialog[open] .overlay__body'].every(selector => { const element = document.querySelector(selector); return element.scrollWidth <= element.clientWidth + 1 })`)).toBe(true)
        await settled(async () => blocked.received > 1, () => "No missing-report read")
        await page.pressEscape()
        await until(page, "!document.querySelector('.overlay--feature-evidence')")
        await idle(page)
        expect(await page.evaluate(`document.activeElement === ${trigger}`)).toBe(true)
        const during = await page.evaluate(position, decodeNumber)
        repeated.resolve()
        if (phone) await until(page, `!!(${named("Retry Usage")}) && ${trigger}?.closest('.phone__page')?.ariaBusy === 'false'`)
        if (!phone) await until(page, `document.querySelector('.usage-chart')?.innerText.includes('Still preparing')`)
        await idle(page)
        const positions = await page.evaluate("(() => { const positions = window.checkPositions; delete window.checkPositions; return positions })()", decodeArray(decodeNumber))
        expect(positions.length).toBeGreaterThan(2)
        const displacement = Math.max(...positions) - Math.min(...positions)
        console.log(JSON.stringify({ width, frames: positions.length, displacement, returned: during - top }))
        expect(displacement).toBeLessThanOrEqual(1)
        expect(Math.abs(during - top)).toBeLessThanOrEqual(1)
        expect(Math.abs(await page.evaluate(position, decodeNumber) - top)).toBeLessThanOrEqual(1)
        expect(await page.evaluate(`${rows}.sort()`)).toEqual([row.id, "service.harness"])
        expect(reads().every(request => request.input?.refresh === false)).toBe(true)
        expect(relay.rejectedFrames).toEqual([])
        expect(relay.requests.filter(request => request.operation === "telemetry.consent.set" || request.operation === "telemetry.append")).toHaveLength(0)
      } finally { await page.close() }
    } finally {
      pending.resolve()
      repeated.resolve()
      await browser.close().finally(relay.stop)
    }
  }, 180_000)
}
