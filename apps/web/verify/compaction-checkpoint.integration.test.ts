import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4461
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 60; i++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/transcript.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 390, 844)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Compaction checkpoint fixture did not start")
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

describe("history from before a compaction", () => {
  test("stays readable and keeps loading older messages at phone and desktop sizes in both themes", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) {
        await page.setViewport(width!, height!)
        await page.setReducedMotion(true)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?theme=${theme}`)
        await page.evaluate(`(async () => {
          const [{ createComponent, render }, { createSessionView, readSnapshot }, { RemoteProvider }, { TranscriptNavigation }, { createRemoteStore }, { createRemoteHttp }] = await Promise.all([
            import('/node_modules/solid-js/web/dist/web.js'), import('/src/remote/projection.ts'),
            import('/src/remote/context.tsx'), import('/src/remote/ui/transcript-nav.tsx'),
            import('/src/remote/store.ts'), import('/src/remote/http.ts'),
          ])
          document.querySelector('#app').remove()
          const root = document.createElement('div')
          document.body.append(root)
          const host = document.createElement('main')
          host.className = 'transcript-fixture workspace__main'
          const scroll = document.createElement('div')
          scroll.className = 'workspace__scroll'
          scroll.style.cssText = 'height: 600px; overflow-y: auto'
          host.append(scroll)
          const slot = document.createElement('div')
          slot.className = 'conversation-jump-slot'
          host.append(slot)
          root.append(host)
          const metrics = { excludedMessages: 11, excludedParts: 1, inputTokens: 1000, retainedTokens: 400 }
          const messages = [
            { id: 'msg_covered_old', type: 'user', text: 'covered old', time: { created: 1 } },
            { id: 'msg_old_compaction', type: 'compaction', jobID: 'cmp_old', status: 'completed', boundary: { messageID: 'msg_covered_old', seq: 1 }, metrics, time: { created: 2 } },
            { id: 'msg_covered_new', type: 'user', text: 'covered new', time: { created: 3 } },
            { id: 'msg_checkpoint', type: 'compaction', jobID: 'cmp_latest', status: 'completed', boundary: { messageID: 'msg_covered_new', seq: 3 }, metrics, time: { created: 4 } },
            ...Array.from({ length: 20 }, (_, i) => ({ id: 'msg_after_' + i, type: 'user', text: 'Retained message ' + i + ' '.repeat(70), time: { created: i + 5 } })),
          ]
          const view = { ...createSessionView('ses_a'), messages: readSnapshot({ session: {}, messages, before: 'covered' }).messages,
            compactionHistory: { data: [
              { jobID: 'cmp_old', trigger: 'auto', status: 'completed', created: 2, metrics },
              { jobID: 'cmp_latest', trigger: 'manual', status: 'completed', created: 4, metrics },
            ], truncated: false, completedBefore: 0, completedCount: 2, totalSavedTokens: 1200 } }
          window.olderRequests = 0
          const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error('Checkpoint fixture must not connect') } })
          store.container.setState((state) => ({ ...state, activeSessionID: 'ses_a', view, history: { status: 'idle', before: 'covered' } }))
          Object.defineProperty(store, 'load', { value: async () => {} })
          Object.defineProperty(store, 'loadOlderMessages', { value: async () => { window.olderRequests++ } })
          render(() => createComponent(RemoteProvider, { createStore: () => store,
            get children() { return createComponent(TranscriptNavigation, { messages: () => view.messages }) } }), scroll)
          await new Promise((resolve) => setTimeout(resolve, 50))
          scroll.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -1000 }))
          scroll.scrollTop = 0
          scroll.dispatchEvent(new Event('scroll'))
          for (let waited = 0; window.olderRequests === 0 && waited < 5000; waited += 50) await new Promise((resolve) => setTimeout(resolve, 50))
          await new Promise((resolve) => setTimeout(resolve, 300))
        })()`)
        const result = await page.evaluate(`(() => {
          const scroll = document.querySelector('.workspace__scroll')
          return { ids: [...document.querySelectorAll('.transcript [data-message-id]')].map((row) => row.getAttribute('data-message-id')).slice(0, 3).join(' '),
            text: document.querySelector('.transcript')?.textContent ?? '', olderRequests: window.olderRequests,
            scrollTop: scroll.scrollTop, overflow: document.documentElement.scrollWidth > innerWidth }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ids: decodeString(record["ids"]), text: decodeString(record["text"]), olderRequests: decodeNumber(record["olderRequests"]), scrollTop: decodeNumber(record["scrollTop"]), overflow: decodeBoolean(record["overflow"]) } })
        expect(result.ids).toBe("msg_covered_old msg_covered_new msg_after_0")
        expect(result.text).not.toMatch(/compact|compress|tokens/i)
        expect(result.olderRequests).toBe(1)
        expect(result.scrollTop).toBe(0)
        expect(result.overflow).toBe(false)
      }
    } finally { await page.close() }
  }, 240_000)
})
