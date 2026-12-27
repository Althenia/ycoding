import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"
import { createComponent } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../src/remote/context"
import { createRemoteHttp } from "../src/remote/http"
import { createSessionView, type RemoteMessageView } from "../src/remote/projection"
import { createRemoteStore, type RemoteStoreState } from "../src/remote/store"
import { createAtelierView } from "../src/remote/ui/atelier-view"
import { QuickActivity } from "../src/remote/ui/quick-dock"
import { createReadingRoom } from "../src/remote/ui/reading-room"

const team = {
  rootID: "ses_root", status: "ready", pageLoading: false,
  tasks: [{ sessionID: "ses_child", parentID: "ses_root", agent: "writer", description: "Check docs", state: "running", revision: 1, startedAt: 500, updatedAt: 500 }],
  shells: [{ id: "sh_child", ownerID: "ses_child", command: "bun test", status: "running", startedAt: 700 }],
  shellStatus: "ready", sideChats: [], sideChatStatus: "ready", sideChatLoading: false,
} as const

const messages: readonly RemoteMessageView[] = [
  { kind: "user", id: "msg_first", state: "consumed", text: "First prompt", created: 100 },
  { kind: "assistant", id: "msg_a", created: 110, completed: 600, parts: [
    { kind: "tool", name: "subagent", callID: "same", status: "completed", content: [], structured: { sessionID: "ses_child" }, started: 500 },
    { kind: "text", text: "First answer", ordinal: 0 },
  ] },
  { kind: "user", id: "msg_second", state: "consumed", text: "Second prompt", created: 200 },
  { kind: "assistant", id: "msg_b", created: 210, parts: [
    { kind: "tool", name: "shell", callID: "same", status: "completed", input: { command: "bun test" }, content: [], started: 220 },
    { kind: "text", text: "Second answer", ordinal: 0 },
  ] },
  { kind: "user", id: "msg_queue", text: "Queued prompt", created: 700, state: "pending" },
]

function activity(patch: Partial<RemoteStoreState> = {}) {
  const prior = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Unexpected transport") } })
  try {
    store.container.setState(state => ({ ...state, activeDeviceID: "dev_mac", activeSessionID: "ses_root", team,
      view: { ...createSessionView("ses_root"), sourceEpoch: "source", messages }, ...patch }))
    return renderToString(() => createComponent(RemoteProvider, {
      createStore: () => ({ ...store, load: async () => {} }),
      get children() {
        const reader = createReadingRoom(createAtelierView(() => false, null), () => true, () => false)
        const props = { reader, jump: () => {}, inspect: () => {}, openOwner: () => {}, projects: [], machines: [] }
        return createComponent(QuickActivity, props)
      },
    }))
  } finally {
    store.dispose()
    if (prior) Object.defineProperty(globalThis, "window", prior)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

describe("Activity projection", () => {
  const rows = (html: string) => Array.from(html.matchAll(/<button [^>]*class="quick-dock__event"[^>]*>(.*?)<\/button>/gs), hit => hit[1]!.replace(/<[^>]+>/g, ""))
  test("Focus with Changes closed keeps committed turn order during recovery and excludes queued input", () => {
    const expected = ["Second answer", "Run tests", "Second prompt", "First answer", "Delegated to writer", "First prompt"]
    const before = rows(activity())
    expect(before).toHaveLength(expected.length)
    expected.forEach((label, index) => expect(before[index]).toContain(label))
    expect(rows(activity({ generation: 2, live: { sessionID: "ses_root", status: "recovering", verified: true } }))).toEqual(before)
    expect(rows(activity({ generation: 3, view: { ...createSessionView("ses_root"), sourceEpoch: "source", messages: structuredClone(messages) } }))).toEqual(before)
  })

  test("reloaded Step times cannot swap committed answers or make an unrelated Session actionable", () => {
    const early = { kind: "assistant", id: "msg_early", created: 201, completed: 900, parts: [{ kind: "text", text: "Earlier step", ordinal: 0 }] } as const
    const later = { ...early, id: "msg_later", created: 202, completed: 600, parts: [{ kind: "text", text: "Later step", ordinal: 0 }] } as const
    const view = { ...createSessionView("ses_root"), messages: [messages[0]!, early, later] }
    const actions = rows(activity({ view }))
    expect(actions[0]).toContain("Later step")
    expect(actions[1]).toContain("Earlier step")
    const other = activity({ view, activeSessionID: "ses_other" })
    expect(rows(other)).toEqual([])
    expect(other).not.toContain("Inspect bun test")
  })

  test("background tasks expose both owners, elapsed time and navigation independently of the transcript", () => {
    const html = activity({ view: createSessionView("ses_root") })
    expect(html).toContain("No activity yet.")
    expect(html).toContain("Inspect Check docs")
    expect(html).toContain("Inspect bun test")
    expect(html).toContain("writer · Check docs")
    expect(html).toContain("Elapsed")
    expect(html).toContain("View team")
    expect(html).toContain("View projects")
  })
})

describe("Activity navigation", () => {
  let server: ReturnType<typeof Bun.spawn>
  let browser: Awaited<ReturnType<typeof launchBrowser>>
  let url: string
  beforeAll(async () => {
    const chrome = process.env.YCODING_WEB_CHROME
    if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")
    const port = await freePort()
    url = `http://127.0.0.1:${port}/verify/remote.html`
    server = Bun.spawn(["bunx", "--no-install", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
      cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore",
    })
    for (let i = 0; i < 100; i++) {
      if (await fetch(url).then(response => response.ok, () => false)) break
      await Bun.sleep(100)
    }
    browser = await launchBrowser(chrome, 1440, 900)
  }, 240_000)
  afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

  const until = async (page: Page, expression: string) => {
    const deadline = performance.now() + 60_000
    while (performance.now() < deadline) {
      if (await page.evaluate(expression) === true) return
      await Bun.sleep(25)
    }
    throw new Error(`Timed out waiting for ${expression}`)
  }
  const activate = async (page: Page, selector: string) => {
    const element = `document.querySelector(${JSON.stringify(selector)})`
    await until(page, `!!${element}?.getClientRects().length`)
    await page.evaluate(`${element}.focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
  }
  const open = async (page: Page) => {
    await page.navigate(`${url}?view=chat&team=two&childTranscript=ready&responseProbe=1&sessionView=focus`)
    await until(page, `!!document.querySelector('.composer-resident:not([inert]) .composer__input')`)
    await page.evaluate(`responseSnapshot(Array.from({length: 6}, (_, i) => [
      {id: 'msg_q' + i, type: 'user', text: 'Prompt ' + i, time: {created: 1000 + i, consumed: 1000 + i}},
      {id: 'msg_a' + i, type: 'assistant', agent: 'writer', content: [{type: 'text', text: 'Answer ' + i}], time: {created: 1000 + i, completed: 1000 + i}}
    ]).flat(), [], false)`)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 5 }))`)
    await until(page, `!!document.querySelector('.quick-dock [data-shell-id="sh_team"] button')`)
    await page.evaluate(`window.headCount = remoteOperationReport().operations['session.snapshot']; window.fact = document.querySelector('.quick-dock__event[data-message-id="msg_a1"]'); window.fact.focus(); remoteDisconnect()`)
    await until(page, `remoteOperationReport().operations['session.snapshot'] > window.headCount && !!document.querySelector('.quick-dock [data-shell-id="sh_team"] button')`)
  }

  test("the compact desk exposes each quick panel action above the review strip", async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(950, 816)
      await page.setReducedMotion(true)
      await page.navigate(`${url}?view=chat&sessionView=focus&acceptedPreview=1#screen/5`)
      for (const [screen, actions] of [[5, ["View team", "View projects"]], [6, ["All settings", "Voice & audio", "Live Control", "Privacy & permissions"]]] as const) {
        await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: ${screen} }))`)
        const dock = `document.querySelector('.quick-dock[data-screen="${screen}"]')`
        await until(page, `!!${dock}?.querySelector('.quick-dock__row')`)
        for (const label of actions) {
          expect(await page.evaluate(`(() => {
            const button = [...${dock}.querySelectorAll('.quick-dock__row')].find(item => item.innerText.trim() === ${JSON.stringify(label)})
            if (!button) return false
            button.scrollIntoView({block: 'nearest', behavior: 'instant'})
            const rect = button.getBoundingClientRect(), bottom = document.querySelector('#checkBar')?.getBoundingClientRect().top ?? innerHeight
            return rect.top >= 0 && rect.bottom <= bottom && [rect.top + 3,rect.bottom - 3].every(y => button.contains(document.elementFromPoint(rect.left + rect.width / 2,y)))
          })()`), label).toBe(true)
        }
      }
    } finally { await page.close() }
  }, 60_000)

  test("Sessions, Activity and Artifacts share the v3 header, navigation and row rhythm", async () => {
    const page = await browser.openPage()
    try {
      await page.navigate(`${url}?view=chat&acceptedPreview=1&sessionView=focus`)
      await until(page, `!!document.querySelector('.conversation-pane [data-message-id="msg_assistant"]')`)
      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 4 }))`)
      await until(page, `!!document.querySelector('.quick-dock__session')`)
      expect(await page.evaluate(`(() => {
        const dock = document.querySelector('.quick-dock'), box = node => node.getBoundingClientRect()
        const body = dock.querySelector('.quick-dock__body'), nav = dock.querySelector('nav')
        const library = body.querySelector('.quick-dock__row'), create = body.querySelector('.button'), session = body.querySelector('.quick-dock__session')
        return [box(dock.closest('#session-companion-panel').querySelector('.reader-panel__bar')).height, box(nav).height,
          box(library).top - box(nav).bottom, box(library).left - box(body).left, box(library).height,
          box(create).top - box(library).bottom, box(create).height, box(session).top - box(create).bottom, box(session).height].map(Math.round)
      })()`)).toEqual([64, 41, 17, 19, 42, 11, 40, 11, 42])
      await activate(page, '.quick-dock nav button')
      await until(page, `!!document.querySelector('.quick-dock__event')`)
      expect(await page.evaluate(`document.querySelector('.quick-dock nav').offsetHeight`)).toBe(41)
      expect(await page.evaluate(`(() => {
        const body = document.querySelector('.quick-dock__body')
        const chats = body.querySelector('.quick-dock__row').getBoundingClientRect()
        const heading = body.querySelector('h3').getBoundingClientRect()
        return Math.round(heading.top - chats.bottom)
      })()`)).toBe(34)
      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 20 }))`)
      await until(page, `!!document.querySelector('.quick-dock .artifact-dock')`)
      expect(await page.evaluate(`(() => {
        const dock = document.querySelector('.quick-dock'), body = getComputedStyle(dock.querySelector('.quick-dock__body'))
        return [dock.closest('#session-companion-panel').querySelector('.reader-panel__bar').offsetHeight,
          dock.querySelector('nav').offsetHeight, body.paddingTop, body.paddingLeft]
      })()`)).toEqual([64, 41, "17px", "19px"])
    } finally { await page.close() }
  }, 240_000)

  test("reconnect preserves focused facts and Open Timeline locates the earlier reply, not the live tail", async () => {
    const page = await browser.openPage()
    try {
      await open(page)
      expect(await page.evaluate(`document.activeElement === window.fact`)).toBe(true)
      expect(await page.evaluate(`window.fact.querySelector('strong').textContent`)).toBe("Answer 1")
      expect(await page.evaluate(`window.fact.querySelector('time').textContent`)).toMatch(/^\d\d:\d\d$/)
      expect(await page.evaluate(`[...document.querySelectorAll('.quick-dock__event')].map(row => row.dataset.messageId)`)).toEqual(["msg_a5", "msg_q5", "msg_a4", "msg_q4", "msg_a3", "msg_q3", "msg_a2", "msg_q2", "msg_a1", "msg_q1", "msg_a0", "msg_q0"])
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `document.activeElement?.textContent.trim() === 'Open Timeline'`)
      await page.pressKey("Escape", "Escape", 27)
      await until(page, `document.activeElement === window.fact && !document.querySelector('.quick-dock :popover-open')`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await activate(page, '.quick-dock :popover-open button')
      await until(page, `document.querySelector('.swimlanes__card[aria-pressed=true]')?.textContent.includes('Answer 1')`)
      await activate(page, '.evidence-desk [aria-label="Inspect in Focus"]')
      await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] [data-message-id="msg_a1"]')`)
      expect(await page.evaluate(`new URLSearchParams(location.search).get('session_id')`)).toBe("ses_fixture")
    } finally { await page.close() }
  }, 240_000)

  test("after reconnect the second task and the shell reach distinct recorded owners", async () => {
    const page = await browser.openPage()
    try {
      await open(page)
      await activate(page, '.quick-dock [data-task-id="ses_second"] button')
      await until(page, `document.querySelector('.team-ops__detail-desc')?.textContent === 'Inspect source'`)
      await activate(page, '.op-page__back')
      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 5 }))`)
      await activate(page, '.quick-dock [data-shell-id="sh_team"] button')
      await activate(page, '[data-detail="shell"] .team-ops__inline-link')
      await until(page, `document.querySelector('.team-ops__detail-desc')?.textContent === 'Fix flaky suite'`)
      await activate(page, '[data-detail="agent"] button[aria-label="Open session ses_child"]')
      await until(page, `!!document.querySelector('.conversation-pane [data-message-id="ses_child_reply"]')`)
    } finally { await page.close() }
  }, 240_000)
})
