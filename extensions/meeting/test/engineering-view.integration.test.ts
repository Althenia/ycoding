import { expect, test } from "bun:test"
import { launchBrowser, until } from "../../../apps/web/verify/cdp"
import { viewAssets, viewPolicy } from "../view/assets"

for (const width of [375, 1363]) for (const theme of ["light", "dark"] as const) {
  test(`Private live page · ${width}px ${theme} · cite, compare, recover`, async () => {
    const chrome = process.env.YCODING_TEST_ISOLATED_BROWSER_CHROME
    if (!chrome) throw new Error("Set YCODING_TEST_ISOLATED_BROWSER_CHROME to Chrome for Testing")
    const key = crypto.randomUUID().replaceAll("-", "").repeat(2)
    const state = {
      meeting: { id: "demo", title: "Contract review", status: "stopped", managed: true },
      health: { status: "ready" }, audio: {}, analysis: { status: "idle" },
      segments: [{ id: "s1", source: "ocr", revision: 2, text: "ถอนข้อเสนอ · data_date optional", rawText: "data_date required", sequence: 1, state: "final", startMs: 2300, endMs: 2780 }],
      summary: { final: true, summary: "Contract changed" },
      proposals: [{ id: "p1", operation: "create", status: "pending", target: "api.json", explanation: "Review the contract" }],
      findings: [{ kind: "task", status: "unconfirmed", stale: true, summary: "Check the optional field", acceptance: "Test omission", citations: [{ target: "api.json#L2-L2", revision: "rev-7" }], sourceSegmentIds: ["s1", "earlier"] }],
    }
    const unexpected: string[] = []
    const server = Bun.serve({
      hostname: "127.0.0.1", port: 0,
      fetch(request) {
        const url = new URL(request.url)
        if (request.method === "GET" && !url.search) {
          const asset = viewAssets.get(url.pathname)
          if (asset) return new Response(asset.body, { headers: { "content-type": asset.type, "content-security-policy": viewPolicy } })
          if (url.pathname === "/view/state" && request.headers.get("authorization") === `Bearer ${key}`) return Response.json(state)
          if (url.pathname === "/favicon.ico") return new Response(null, { status: 204 })
        }
        unexpected.push(`${request.method} ${url.pathname}`)
        return new Response(null, { status: 403 })
      },
    })
    const browser = await launchBrowser(chrome, width, 900)
    try {
      const page = await browser.openPage()
      await page.setColorScheme(theme)
      await page.setReducedMotion(true)
      await page.navigate(`${server.url}view#key=${key}`)
      await until(page, `document.querySelector('#passage').dataset.phase === 'review'`)
      expect(await page.evaluate(`location.hash`)).toBe("")
      const proposal = await page.evaluate(`document.querySelector('#proposals-list').textContent`)
      expect(proposal).toContain("Review the contract")
      expect(proposal).toContain("Read-only")
      expect(proposal).not.toContain("--approve-proposal")
      expect(proposal).not.toContain("/meeting approve")
      const content = await page.evaluate(`document.querySelector('#actions-list').innerText`)
      for (const item of ["Evidence changed", "Test omission", "api.json#L2-L2", "rev-7", "00:02.300"]) expect(content).toContain(item)
      expect(await page.evaluate(`document.querySelector('#findings').open`)).toBe(false)
      await page.evaluate(`document.querySelector('#question').value = 'Keep this draft'; document.querySelector('#actions-list [data-evidence-id="s1"]').click()`)
      expect(await page.evaluate(`document.activeElement.dataset.segmentId`)).toBe("s1")
      expect(await page.evaluate(`document.activeElement.textContent`)).toContain("ถอนข้อเสนอ")
      expect(await page.evaluate(`document.querySelector('#follow').getAttribute('aria-pressed')`)).toBe("false")
      const anchor = await page.evaluate(`document.querySelector('.evidence').getBoundingClientRect().top`)
      await page.evaluate(`document.querySelector('#original').click()`)
      expect(await page.evaluate(`document.querySelector('.evidence').textContent`)).toContain("data_date required")
      expect(await page.evaluate(`document.querySelector('.evidence').getBoundingClientRect().top`)).toBe(anchor)
      await page.evaluate(`document.querySelector('#actions-list [data-evidence-id="earlier"]').click()`)
      expect(await page.evaluate(`document.querySelector('#evidence-feedback').textContent`)).toContain("outside")
      await page.evaluate(`document.querySelector('#actions-list').scrollIntoView({block:'center'})`)
      if (process.env.YCODING_RENDER_OUT) await Bun.write(`${process.env.YCODING_RENDER_OUT}/${width}-${theme}.png`, Buffer.from(await page.screenshot(), "base64"))
      await page.evaluate(`document.body.style.zoom = '125%'`)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      state.meeting.status = "ready"
      await until(page, `document.querySelector('#passage').dataset.phase === 'setup'`)
      expect(await page.evaluate(`document.querySelector('#start').disabled && document.querySelector('#microphone').disabled`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('#question').value`)).toBe("Keep this draft")
      expect(unexpected).toEqual([])
      await page.close()
    } finally {
      await browser.close()
      await server.stop(true)
    }
  }, 90000)
}
