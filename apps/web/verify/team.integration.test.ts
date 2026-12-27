import { afterAll, beforeAll, expect, test } from "bun:test"
import { join } from "node:path"
import { launchBrowser, decodeArray, decodeBoolean, decodeLiteral, decodeNullable, decodeNumber, decodeOptional, decodeRecord, decodeString, decodeUnion } from "./cdp"

const port = 4396
const executable = process.env.YCODING_WEB_CHROME
const captureDirectory = process.env.YCODING_WEB_CAPTURE_DIR
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60; attempt += 1) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 1440, 900)
      const warm = await browser.openPage()
      try {
        await warm.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
        await warm.evaluate(`new Promise((resolve) => { const done = () => document.querySelector('[aria-label="Open Team"]') !== null && (observer.disconnect(), resolve(true)); const observer = new MutationObserver(done); observer.observe(document, { childList: true, subtree: true }); done() })`)
      } finally { await warm.close() }
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Team fixture did not start")
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

test("Session companion Activity exposes Team sections as tabs", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[aria-label="Open Team"]') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('#team-panel-shell .team-view__shell') !== null`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`(() => {
      const team = document.querySelector('#companion-activity .team-view')
      const sections = [...team.querySelectorAll(':scope > section[id^="team-panel-"]')]
      return {
        tabs: [...team.querySelectorAll('[role="tab"]')].map((tab) => tab.dataset.tab),
        sections: sections.map((section) => ({ id: section.id, label: section.getAttribute('aria-label'), visible: section.getClientRects().length > 0 })),
        summary: team.querySelector('.team-view__session-summary') !== null,
      }
    })()`)).toEqual({ tabs: ["subagents", "review", "shell", "side-chats"], sections: [
      { id: "team-panel-subagents", label: "Subagents", visible: true },
      { id: "team-panel-review", label: "Review", visible: false },
      { id: "team-panel-shell", label: "Shell", visible: false },
      { id: "team-panel-side-chats", label: "Side chats", visible: false },
    ], summary: false })
  } finally { await page.close() }
}, 15_000)

test("companion Team tabs navigate by keyboard on phone and desktop", async () => {
  for (const width of [390, 1440]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[aria-label="Open Team"]') !== null`); attempt += 1) await Bun.sleep(25)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__task') !== null`); attempt += 1) await Bun.sleep(25)
      await page.evaluate(`document.querySelector('.team-view [data-tab="review"]').click()`)
      expect(await page.evaluate(`document.querySelector('.team-view [aria-selected="true"]')?.getAttribute('data-tab')`)).toBe("review")
      await page.evaluate(`document.querySelector('.team-view [data-tab="subagents"]').click()`)
      await page.evaluate(`document.querySelector('.team-view [data-tab="subagents"]').focus()`)
      expect(await page.evaluate(`document.activeElement?.getAttribute('data-tab')`)).toBe("subagents")
      await page.pressKey("ArrowRight", "ArrowRight", 39)
      expect(await page.evaluate(`document.querySelector('.team-view [aria-selected="true"]')?.getAttribute('data-tab')`)).toBe("review")
      expect(await page.evaluate(`document.activeElement?.getAttribute('data-tab')`)).toBe("review")
      expect(await page.evaluate(`document.querySelector('#team-panel-review').hidden`)).toBe(false)
      await page.pressKey("ArrowRight", "ArrowRight", 39)
      expect(await page.evaluate(`document.activeElement?.getAttribute('data-tab')`)).toBe("shell")
      await page.pressKey("End", "End", 35)
      expect(await page.evaluate(`document.activeElement?.getAttribute('data-tab')`)).toBe("side-chats")
      await page.pressKey("Home", "Home", 36)
      expect(await page.evaluate(`document.activeElement?.getAttribute('data-tab')`)).toBe("subagents")
    } finally { await page.close() }
  }
}, 30_000)

test("an accepted Team shell kill stays pending until the shell reports an exit", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[aria-label="Open Team"]') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('#team-panel-shell') !== null`); attempt += 1) await Bun.sleep(25)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__shell')?.textContent.includes('running') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__shell')?.textContent.includes('running') ?? false`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view__shell [data-action="kill"]').click(); document.querySelector('dialog[aria-label="Kill shell"] [data-action="confirm"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__shell')?.textContent.includes('kill requested') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`({ text: document.querySelector('.team-view__shell')?.textContent ?? '', kill: document.querySelector('.team-view__shell [data-action="kill"]') !== null })`, decodeRecord)).toMatchObject({ kill: false })
    expect(await page.evaluate(`document.querySelector('.team-view__shell').textContent`, decodeString)).toMatch(/kill requested · exit not confirmed/)
    expect(await page.evaluate(`document.querySelector('.team-view__shell').textContent.includes('exited') || document.querySelector('.team-view__shell').textContent.includes('killed')`)).toBe(false)
    expect(await page.evaluate(`window.remoteMutationReport().filter((item) => item.operation === 'session.team.shell.control').length`)).toBe(1)
  } finally { await page.close() }
}, 15_000)

test("a failed Team shell poll stays paused after row removal until an explicit retry", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&shellReadFailure`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`(() => { let serial = 0; const timers = new Map(); window.setInterval = (callback) => { const id = ++serial; timers.set(id, callback); return id }; window.clearInterval = (id) => timers.delete(id); window.tickShell = () => [...timers.values()].forEach((callback) => callback()); document.querySelector('.team-view [data-tab="shell"]').click(); document.querySelector('.team-view__shell [data-action="output"]').click() })()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__output')?.textContent.includes('Tests passed') ?? false`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`window.tickShell()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view')?.textContent.includes('Shell output is unavailable') ?? false`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`window.teamDropShell()`)
    await page.evaluate(`(async () => { for (let index = 0; index < 3; index++) { window.tickShell(); await Promise.resolve(); await Promise.resolve() } })()`)
    expect(await page.evaluate(`window.teamEvents().filter((event) => event.startsWith('output:')).length`)).toBe(2)
    expect(await page.evaluate(`document.querySelector('.team-view__output')?.textContent.includes('Shell output is unavailable') ?? false`)).toBe(true)
    await page.evaluate(`[...document.querySelectorAll('.team-view__output button')].find((button) => button.textContent === 'Retry output').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__output')?.textContent.includes('Final bytes before exit') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`window.teamEvents().filter((event) => event.startsWith('output:')).length`)).toBe(3)
    expect(await page.evaluate(`document.querySelector('.team-view__output')?.textContent.includes('Final bytes before exit') && !document.querySelector('.team-view__output')?.textContent.includes('Shell output is unavailable')`)).toBe(true)
  } finally { await page.close() }
}, 15_000)

test("Team output advances under continuous task updates and reads one final statusless page", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&statuslessShell`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]').click(); document.querySelector('.team-view__shell [data-action="output"]').click(); window.pressure = setInterval(() => window.teamRefresh(), 50)`)
    const count = () => page.evaluate(`window.teamEvents().filter((event) => event.startsWith('output:')).length`, decodeNumber)
    for (let attempt = 0; attempt < 100 && await count() < 2; attempt += 1) await Bun.sleep(25)
    expect(await count()).toBe(2)
    await page.evaluate(`clearInterval(window.pressure); window.teamDropShell()`)
    for (let attempt = 0; attempt < 100 && await count() < 3; attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__output')?.textContent.includes('Final bytes before exit')`)).toBe(true)
    await Bun.sleep(1_100)
    expect(await count()).toBe(3)
  } finally { await page.close() }
}, 15_000)

test("an opened Team shell catches final output after its live row disappears", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]').click(); document.querySelector('.team-view__shell [data-action="output"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__output')?.textContent.includes('Tests passed') ?? false`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`window.teamDropShell()`)
    for (let attempt = 0; attempt < 120 && !await page.evaluate(`document.querySelector('.team-view__output')?.textContent.includes('Final bytes before exit') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__shell') === null && document.querySelector('.team-view__output')?.textContent.includes('Final bytes before exit') && document.querySelector('.team-view__command code')?.textContent === 'bun test'`)).toBe(true)
  } finally { await page.close() }
}, 15_000)

test("a completed background shell tool polls its running and exited shell state", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&backgroundShellLifecycle`)
    const watch = `document.querySelector('.transcript-tool[data-call-id="call_watch"]')`
    const toggle = `${watch}.querySelector('.transcript-tool__toggle')`
    const output = `${watch}.querySelector('.transcript-tool__body .transcript-shell-output')?.textContent ?? ''`
    for (let attempt = 0; attempt < 100 && !await page.evaluate(`!!${watch}?.querySelector('.transcript-tool__toggle')`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`${toggle}.querySelector('.transcript-tool__name').textContent`)).toBe("bun test")
    expect(await page.evaluate(`${toggle}.outerHTML`)).not.toContain("--watch")
    await page.evaluate(`${toggle}.click()`)
    for (let attempt = 0; attempt < 200 && !await page.evaluate(`(${output}).includes('final-output')`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(output)).toContain("running-output")
    expect(await page.evaluate(output)).toContain("final-output")
  } finally { await page.close() }
}, 15_000)

test("Team shell lists a marked preview and opens the complete command on demand", async () => {
  if (!browser) throw new Error("Browser not started")
  const command = `cat <<'EOF'\n${"command content ".repeat(100)}\nEOF`
  for (const [width, height, theme] of [[390, 844, "light"], [1440, 900, "dark"]] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&longShell&theme=${theme}`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('#team-panel-shell') !== null`); attempt += 1) await Bun.sleep(25)
      await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]')?.click()`)
      expect(await page.evaluate(`document.querySelector('.team-view__shell .team-view__title').textContent`)).toBe(`${command.slice(0, 255)}…`)
      expect(await page.evaluate(`window.teamEvents()`)).toEqual([])
      await page.evaluate(`document.querySelector('.team-view__shell [data-action="output"]').click()`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__command code')?.textContent.endsWith('EOF') ?? false`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('.team-view__command code').textContent`)).toBe(command)
      expect(await page.evaluate(`document.querySelector('.team-view__shell .team-view__title').textContent`)).toBe(`${command.slice(0, 255)}…`)
      expect(await page.evaluate(`window.teamEvents()`)).toEqual(["output:ses_root:sh_1"])
      expect(await page.evaluate(`({ overflow: document.documentElement.scrollWidth > innerWidth, wrap: getComputedStyle(document.querySelector('.team-view__command code')).overflowWrap })`)).toEqual({ overflow: false, wrap: "anywhere" })
    } finally { await page.close() }
  }
}, 20_000)

test("Office-selected managed child opens read-only Conversation instead of a prompt composer", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=office&theme=light`)
    for (let attempt = 0; attempt < 100 && !await page.evaluate(`document.querySelector('.office-roster__row[data-session-id="ses_child"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.office-roster__row[data-session-id="ses_child"]').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.office-roster__row[data-session-id="ses_child"]')?.getAttribute('aria-current') === 'true'`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.presentation-switch [role="radio"]:first-child').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.top-bar__title')?.textContent.includes('Child: fix flaky suite') ?? false`); attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`[...document.querySelectorAll('.composer, .mini-composer__mount')].every((element) => element.getClientRects().length === 0 || element.closest('[inert]') !== null)`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Main session"]') !== null`)).toBe(true)
  } finally { await page.close() }
}, 20_000)

test("Conversation Team reads do not start Office-only family activity polling", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
    for (let attempt = 0; attempt < 80 && await page.evaluate(`window.remoteOperationReport?.().operations['session.subagent.list'] ?? 0`) === 0; attempt += 1) await Bun.sleep(50)
    const report = await page.evaluate(`({ taskReads: window.remoteOperationReport?.().operations['session.subagent.list'] ?? 0, activityReads: window.remoteOperationReport?.().operations['session.family.activity'] ?? 0, office: document.querySelector('.office-workspace') !== null, operations: window.remoteOperationReport?.().operations ?? {}, selected: document.querySelector('.top-bar__title')?.textContent ?? null })`)
    expect(report).toMatchObject({ taskReads: 1, activityReads: 0, office: false, selected: "Stream remote output safely" })
  } finally { await page.close() }
})

test("real remote Team opens on phone, tablet, and desktop with no Office activity reads", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const [width, height] of [[390, 844], [820, 1180], [1440, 900]] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[aria-label="Open Team"]') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]') !== null`); attempt += 1) await Bun.sleep(25)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]')?.textContent.includes('$0.25') ?? false`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`[...document.querySelectorAll('.team-view__task[data-session-id="ses_child"] .team-view__usage-cell')].map((cell) => cell.querySelector('dt').textContent + '=' + cell.querySelector('dd').textContent)`)).toEqual(["Tokens (inclusive)=20", "Cost (inclusive)=$0.25", "Context=800 / 2,000", "Step cache=75% hit"])
      expect(await page.evaluate(`document.querySelector('#session-companion-panel:not([inert]) .team-view [role="tablist"]') !== null && [...document.querySelectorAll('.team-view > section[role="tabpanel"]')].map((section) => section.id).join() === 'team-panel-subagents,team-panel-review,team-panel-shell,team-panel-side-chats' && document.querySelector('.team-view__task[data-session-id="ses_child"]') !== null && document.querySelector('.team-view')?.closest('dialog') === null && document.documentElement.scrollWidth <= innerWidth && (window.remoteOperationReport().operations['session.family.activity'] ?? 0) === 0`)).toBe(true)
    } finally { await page.close() }
  }
}, 30_000)

test("real remote Team cancels, kills, creates and opens a BTW side chat; managed child rejects crafted prompt", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[aria-label="Open Team"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]').click(); document.querySelector('dialog[aria-label="Cancel subagent"] [data-action="confirm"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]')?.textContent.includes('cancelling') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]')?.textContent.includes('cancelling') ?? false`)).toBe(true)
    await page.evaluate(`window.remoteTeamControl.cancelled()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]')?.textContent.includes('cancelled') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]')?.textContent.includes('cancelled') ?? false`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__shell [data-action="kill"]') !== null`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__shell [data-action="kill"]').getClientRects().length > 0`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view__shell [data-action="kill"]').click(); document.querySelector('dialog[aria-label="Kill shell"] [data-action="confirm"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__shell')?.textContent.includes('kill requested') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__shell')?.textContent.includes('kill requested') ?? false`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.team-view__shell')?.textContent.includes('killed') ?? false`)).toBe(false)
    await page.evaluate(`window.remoteTeamControl.shellKilled()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__shell [data-action="kill"]') === null && !(document.querySelector('.team-view__shell')?.textContent.includes('kill requested') ?? false)`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__shell [data-action="kill"]') === null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.team-view__shell')?.textContent.includes('kill requested') ?? false`)).toBe(false)
    await page.evaluate(`document.querySelector('.team-view [data-tab="side-chats"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view [data-action="new-side-chat"]') !== null`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view [data-action="new-side-chat"]').getClientRects().length > 0`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view [data-action="new-side-chat"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.composer textarea') !== null`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.composer, .mini-composer__mount') !== null && document.querySelector('.subagent-bar') === null`)).toBe(true)
    await page.evaluate(`(() => { const field=document.querySelector('.composer textarea'); field.value='Review the result'; field.dispatchEvent(new InputEvent('input',{ bubbles:true })); document.querySelector('.composer button[aria-label="Send prompt"]').click() })()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`window.remoteMutationReport().some((item) => item.operation === 'session.prompt' && item.input?.text === 'Review the result')`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`window.remoteMutationReport().some((item) => item.operation === 'session.prompt' && item.input?.text === 'Review the result')`)).toBe(true)
    expect(await page.evaluate(`window.remoteTeamControl.prompt('ses_child')`)).toBe("subagent_read_only")
    expect(await page.evaluate(`window.remoteTeamControl.prompt(window.remoteTeamControl.createdID())`)).toBe("ok")
  } finally { await page.close() }
}, 30_000)

test("an older connector keeps the task page readable but requires a machine update for Team controls", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two&teamControls=unsupported`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[aria-label="Open Team"]') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('#team-panel-subagents [role="status"]')?.textContent.includes('Update YCoding') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]') !== null && document.querySelector('.team-view__task [data-action="cancel"]') === null && document.querySelector('#team-panel-subagents [role="status"]')?.textContent.includes('Update YCoding') === true`)).toBe(true)
    expect(await page.evaluate(`window.remoteOperationReport().operations['session.subagent.cancel'] ?? 0`)).toBe(0)
    expect(await page.evaluate(`[...document.querySelectorAll('.team-view__task[data-session-id="ses_child"] .team-view__usage-cell[data-slot="tokens"], .team-view__task[data-session-id="ses_child"] .team-view__usage-cell[data-slot="cost"]')].map((cell) => cell.dataset.state + '=' + cell.querySelector('dd').textContent)`)).toEqual(["unsupported=Update YCoding", "unsupported=Update YCoding"])
    expect(await page.evaluate(`window.remoteOperationReport().operations['session.taskCosts'] ?? 0`)).toBe(1)
  } finally { await page.close() }
}, 15_000)

test("Team cards state known, partial, unreported and unsupported inclusive task costs distinctly", async () => {
  if (!browser) throw new Error("Browser not started")
  const states: readonly (readonly [string, readonly string[]])[] = [
    ["known", ["value=20", "value=$0.25"]],
    ["partial", ["value=20", "value=at least $0.25 recorded · so far"]],
    ["unreported", ["value=20", "value=No price for this request"]],
    ["unsupported", ["unsupported=Update YCoding", "unsupported=Update YCoding"]],
  ]
  for (const [variant, expected] of states) for (const [width, height] of [[390, 844], [1440, 900]] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two&taskCosts=${variant}`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[aria-label="Open Team"]') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      const slots = `[...document.querySelectorAll('.team-view__task[data-session-id="ses_child"] .team-view__usage-cell[data-slot="tokens"], .team-view__task[data-session-id="ses_child"] .team-view__usage-cell[data-slot="cost"]')].map((cell) => cell.dataset.state + '=' + cell.querySelector('dd').textContent)`
      for (let attempt = 0; attempt < 120 && !(await page.evaluate(slots, decodeArray(decodeString))).every((slot) => !slot.startsWith("loading")) ; attempt += 1) await Bun.sleep(25)
      for (let attempt = 0; attempt < 120 && (await page.evaluate(slots, decodeArray(decodeString))).join() !== expected.join(); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(slots)).toEqual([...expected])
      expect(await page.evaluate(`[...document.querySelectorAll('.team-view__task[data-session-id="ses_child"] .team-view__usage-cell[data-slot="tokens"] dt, .team-view__task[data-session-id="ses_child"] .team-view__usage-cell[data-slot="cost"] dt')].map((label) => label.textContent)`)).toEqual(["Tokens (inclusive)", "Cost (inclusive)"])
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll('.team-view__usage-cell')].every((cell) => cell.scrollWidth <= cell.clientWidth + 1)`)).toBe(true)
      const usageLayout = await page.evaluate(`(()=>{const usage=document.querySelector('.team-view__task[data-session-id="ses_child"] .team-view__usage');return{readable:[...usage.querySelectorAll('dt')].every(label=>label.scrollWidth<=label.clientWidth+1),tops:[...usage.querySelectorAll('dd')].map(value=>Math.round(value.getBoundingClientRect().top)),columns:getComputedStyle(usage).gridTemplateColumns.split(' ').length}})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, readable: (decodeBoolean)(record["readable"]), tops: (decodeArray(decodeNumber))(record["tops"]), columns: (decodeNumber)(record["columns"]) } })
      expect(usageLayout.readable).toBe(true)
      expect(usageLayout.tops[0]).toBe(usageLayout.tops[1])
      expect(usageLayout.tops[2]).toBe(usageLayout.tops[3])
      expect(new Set(usageLayout.tops).size).toBe(usageLayout.columns === 2 ? 2 : 1)
    } finally { await page.close() }
  }
}, 60_000)

test("a family shell owned by a BTW child retains the side-chat title", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&sideShell`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]').click()`)
    expect(await page.evaluate(`[...document.querySelectorAll('.team-view__owner h3')].map((item) => item.textContent?.trim())`)).toEqual(["Main session", "Side chat · Quick question"])
  } finally { await page.close() }
})

test("Office alone enables family activity reads and returns to task-only watching in Conversation", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=office&team=two`)
    for (let attempt = 0; attempt < 100 && await page.evaluate(`window.remoteOperationReport?.().operations['session.family.activity'] ?? 0`) === 0; attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`window.remoteOperationReport?.().operations['session.family.activity'] ?? 0`)).toBeGreaterThan(0)
    await page.evaluate(`document.querySelector('.presentation-switch [role="radio"]:first-child').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.office-workspace') === null`); attempt += 1) await Bun.sleep(25)
    const before = await page.evaluate(`window.remoteOperationReport().operations['session.family.activity'] ?? 0`)
    await Bun.sleep(3_200)
    expect(await page.evaluate(`window.remoteOperationReport().operations['session.family.activity'] ?? 0`)).toBe(before)
  } finally { await page.close() }
}, 12_000)

test("Team tabs keep keyed rows, counts, and navigation across phone, tablet, and desktop themes", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [820, 1180], [1440, 900]] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&theme=${theme}`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`(() => ({ tabs: [...document.querySelectorAll('.team-view [role="tab"]')].map((item) => item.textContent.trim()), headings: [...document.querySelectorAll('.team-view__group-heading h3')].map((item) => item.textContent.trim()), sections: [...document.querySelectorAll('.team-view__section h3')].map((item) => item.textContent.trim()), rows: document.querySelectorAll('.team-view__task').length, overflow: document.documentElement.scrollWidth > innerWidth, sheet: document.querySelector('.team-view')?.closest('dialog[open]') !== null, smallTargets: [...document.querySelectorAll('.team-view button')].filter((button) => button.getClientRects().length > 0 && button.getBoundingClientRect().height < (innerWidth < 768 || matchMedia('(pointer: coarse)').matches ? 43.5 : 31.5)).map((button) => button.textContent.trim() + ':' + button.getBoundingClientRect().height) }))()`)).toEqual({ tabs: width < 768 ? [] : ["Subagents 4", "Shell 1", "Side chats 1"], headings: width < 768 ? ["Shell processes", "Subagent tasks", "Side chats"] : [], sections: ["ACTIVE", "INACTIVE"], rows: 3, overflow: false, sheet: width < 768, smallTargets: [] })
      if (captureDirectory) await Bun.write(join(captureDirectory, `team-${width}-${theme}-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
      await page.evaluate(`window.teamRow = document.querySelector('.team-view__task[data-session-id="ses_child"]'); window.teamRefresh()`)
      expect(await page.evaluate(`window.teamRow === document.querySelector('.team-view__task[data-session-id="ses_child"]')`)).toBe(true)
      await page.evaluate(`window.teamComplete('ses_child')`)
      expect(await page.evaluate(`window.teamRow === document.querySelector('.team-view__task[data-session-id="ses_child"]') && window.teamRow.previousElementSibling?.classList.contains('team-view__section') === false`)).toBe(true)
      await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]')?.click(); document.querySelector('.team-view [data-tab="subagents"]')?.click()`)
      expect(await page.evaluate(`window.teamRow === document.querySelector('.team-view__task[data-session-id="ses_child"]')`)).toBe(true)
      await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]').click()`)
      expect(await page.evaluate(`window.teamSelected()`)).toBe("ses_child")
    } finally { await page.close() }
  }
}, 30_000)

test("Team pins children with a named control and moves them into the Pinned group", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.setViewport(390, 844)
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team`)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="pin"]').click()`)
    expect(await page.evaluate(`document.querySelector('.team-view__section h3')?.textContent === 'Pinned' && document.querySelector('.team-view__task[data-session-id="ses_child"] [aria-label="Unpin Review test coverage"]')?.getBoundingClientRect().height >= 44`)).toBe(true)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual(["pin:ses_child"])
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="unpin"]').click()`)
    expect(await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="pin"]') !== null && document.querySelector('.team-view__section h3')?.textContent !== 'Pinned'`)).toBe(true)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual(["pin:ses_child", "unpin:ses_child"])
  } finally { await page.close() }
}, 30_000)

test("Team cards keep identity, order, focus and geometry while usage loads and progress arrives", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const [width, height] of [[390, 844], [1440, 900]] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&crowded&usage=loading`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]') !== null`); attempt += 1) await Bun.sleep(50)
      const snapshot = `(() => [...document.querySelectorAll('.team-view__task')].map((card) => ({ id: card.dataset.sessionId, top: Math.round(card.getBoundingClientRect().top), height: Math.round(card.getBoundingClientRect().height), cells: card.querySelectorAll('.team-view__usage-cell').length, skeletons: card.querySelectorAll('.team-view__skeleton').length })))()`
      const before = await page.evaluate(snapshot, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, id: (decodeString)(record["id"]), top: (decodeNumber)(record["top"]), height: (decodeNumber)(record["height"]), cells: (decodeNumber)(record["cells"]), skeletons: (decodeNumber)(record["skeletons"]) } }))
      expect(before.length).toBeGreaterThanOrEqual(5)
      expect(before.every((card) => card.cells === 4 && card.skeletons === 4)).toBe(true)
      await page.evaluate(`window.teamNodes = [...document.querySelectorAll('.team-view__task, .team-view__usage-cell')]; document.querySelector('.team-view__task[data-session-id="ses_extra_2"] [data-action="open"]').focus({preventScroll:true})`)
      await page.evaluate(`window.teamUsage('ses_child'); window.teamUsage('ses_waiting'); window.teamUsage('ses_done'); window.teamUsage('ses_extra_1')`)
      const after = await page.evaluate(snapshot, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, id: (decodeString)(record["id"]), top: (decodeNumber)(record["top"]), height: (decodeNumber)(record["height"]), cells: (decodeNumber)(record["cells"]), skeletons: (decodeNumber)(record["skeletons"]) } }))
      expect(after.map((card) => [card.id, card.top, card.height])).toEqual(before.map((card) => [card.id, card.top, card.height]))
      expect(after.every((card) => card.skeletons === 0 && card.cells === 4)).toBe(true)
      expect(await page.evaluate(`window.teamNodes.every((node) => node.isConnected)`)).toBe(true)
      expect(await page.evaluate(`[...document.querySelectorAll('.team-view__task[data-session-id="ses_child"] .team-view__usage-cell dd')].map((item) => item.textContent)`)).toEqual(["20", "$0.25", "800 / 2,000", "75% hit"])

      const order = `[...document.querySelectorAll('.team-view__task')].map((card) => card.dataset.sessionId)`
      const ordered = await page.evaluate(order)
      await page.evaluate(`window.teamProgress('ses_extra_1'); window.teamProgress('ses_extra_3'); window.teamProgress('ses_extra_1')`)
      expect(await page.evaluate(order)).toEqual(ordered)
      expect(await page.evaluate(`window.teamNodes.every((node) => node.isConnected) && document.activeElement === document.querySelector('.team-view__task[data-session-id="ses_extra_2"] [data-action="open"]')`)).toBe(true)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }
}, 30_000)

test("Team keeps one titled header, sheet padding, and a non-overlapping older control", async () => {
  if (!browser) throw new Error("Browser not started")
  const reports: { readonly width: number; readonly theme: string; readonly headings: number; readonly closes: number; readonly count: string; readonly left: number; readonly right: number; readonly token: number; readonly olderClear: boolean; readonly listScrolls: boolean; readonly olderVisible: boolean }[] = []
  for (const theme of ["light", "dark"] as const) for (const width of [390, 768] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&crowded&theme=${theme}`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__more') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`(() => { const panel = document.querySelector('.team-view'), body = panel.closest('dialog')?.querySelector('.overlay__body'); if (body) body.scrollTop = body.scrollHeight; else panel.querySelector('.team-view__list').scrollTop = panel.querySelector('.team-view__list').scrollHeight })()`)
      if (captureDirectory) await Bun.write(join(captureDirectory, `team-settings-${width}-${theme}-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
      const layout = await page.evaluate(`(() => {
        const panel = document.querySelector('.team-view'), sheet = panel.closest('dialog'), head = sheet?.querySelector('.overlay__head') ?? panel.querySelector('.team-view__header');
        const body = sheet?.querySelector('.overlay__body'), card = panel.querySelector('.team-view__task'), list = panel.querySelector('.team-view__list'), more = panel.querySelector('.team-view__more');
        const container = (body ?? panel).getBoundingClientRect(), content = (card ?? list).getBoundingClientRect(), older = more.getBoundingClientRect();
        return { headings: [...head.querySelectorAll('.overlay__title, h2')].filter(node => node.textContent.trim() === 'Team').length + [...panel.querySelectorAll('h2')].filter(node => node.textContent.trim() === 'Team' && !head.contains(node)).length,
          closes: [...(sheet ?? panel).querySelectorAll('button[aria-label="Close Team"]')].filter(button => button.getClientRects().length).length,
          count: head.textContent.trim(), left: content.left - container.left, right: container.right - content.right,
          token: parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--yc-space-4')),
          olderClear: [...panel.querySelectorAll('.team-view__task')].every(task => { const box = task.getBoundingClientRect(); return older.bottom <= box.top || older.top >= box.bottom + parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--yc-space-2')) || older.right <= box.left || older.left >= box.right }),
          listScrolls: list.scrollHeight > list.clientHeight + 1,
          olderVisible: !body || (older.top >= body.getBoundingClientRect().top && older.bottom <= body.getBoundingClientRect().bottom) };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, headings: (decodeNumber)(record["headings"]), closes: (decodeNumber)(record["closes"]), count: (decodeString)(record["count"]), left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), token: (decodeNumber)(record["token"]), olderClear: (decodeBoolean)(record["olderClear"]), listScrolls: (decodeBoolean)(record["listScrolls"]), olderVisible: (decodeBoolean)(record["olderVisible"]) } })
      reports.push({ width, theme, ...layout })
    } finally { await page.close() }
  }
  for (const layout of reports) {
    expect(layout.headings, JSON.stringify(layout)).toBe(1)
    expect(layout.closes).toBe(1)
    expect(layout.count).toContain("6 active")
    if (layout.width === 390) {
      expect(layout.left).toBeGreaterThanOrEqual(layout.token)
      expect(layout.right).toBeGreaterThanOrEqual(layout.token)
      expect(layout.listScrolls).toBe(false)
      expect(layout.olderVisible).toBe(true)
    }
    expect(layout.olderClear).toBe(true)
  }
}, 30_000)

test("Team controls confirm cancellation and shell kill, answer a blocked child, and page side chats", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.setViewport(390, 844)
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]').click()`)
    expect(await page.evaluate(`document.querySelector('dialog[aria-label="Cancel subagent"][open]') !== null`)).toBe(true)
    await page.evaluate(`document.querySelector('dialog[aria-label="Cancel subagent"] [data-action="keep"]').click()`)
    expect(await page.evaluate(`(() => { const dialog = document.querySelector('dialog[aria-label="Cancel subagent"]'); return { present: !!dialog, open: dialog?.open ?? false, inert: dialog?.inert ?? false } })()`)).toEqual({ present: true, open: false, inert: true })
    for (let attempt = 0; attempt < 20 && await page.evaluate(`document.querySelector('dialog[aria-label="Cancel subagent"]') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual([])
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]').click(); document.querySelector('dialog[aria-label="Cancel subagent"] [data-action="confirm"]').click()`)
    for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('dialog[aria-label="Cancel subagent"]')?.open === true`, decodeBoolean); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`(() => { const dialog = document.querySelector('dialog[aria-label="Cancel subagent"]'); return { present: !!dialog, inert: dialog?.inert ?? false } })()`)).toEqual({ present: true, inert: true })
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]')?.textContent.includes('cancelling') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual(["cancel:ses_child"])
    await page.evaluate(`window.teamComplete('ses_child')`)
    expect(await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]')?.textContent.includes('cancelled') ?? false`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_waiting"] [data-action="answer"]').click()`)
    await page.evaluate(`(() => { const field=document.querySelector('.team-answer textarea'); field.value='staging'; field.dispatchEvent(new InputEvent('input',{bubbles:true})); document.querySelector('.team-answer button[type="submit"]').click() })()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`window.teamEvents().some((item) => item.startsWith('answer:'))`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`window.teamEvents()`)).toContain("answer:ses_waiting:qst_1:staging")
    expect(await page.evaluate(`document.querySelector('.team-view__owner')?.textContent ?? ''`)).toBe("Main session")
    await page.evaluate(`document.querySelector('.team-view__shell [data-action="output"]').click()`)
    expect(await page.evaluate(`window.teamEvents()`)).toContain("output:ses_root:sh_1")
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__output')?.textContent.includes('Tests passed') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view__output')?.textContent ?? ''`)).toContain("Tests passed")
    await page.evaluate(`document.querySelector('.team-view__shell [data-action="kill"]').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog[aria-label="Kill shell"][open]') !== null`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`({ confirm: document.querySelector('dialog[aria-label="Kill shell"][open]') !== null, dialogs: [...document.querySelectorAll('dialog[open]')].map((item) => item.getAttribute('aria-label')), killDisabled: document.querySelector('.team-view__shell [data-action="kill"]')?.disabled ?? true, events: window.teamEvents() })`)).toMatchObject({ confirm: true, killDisabled: false })
    await page.evaluate(`document.querySelector('dialog[aria-label="Kill shell"] [data-action="confirm"]').click()`)
    expect(await page.evaluate(`window.teamEvents()`)).toContain("kill:sh_1")
    await page.evaluate(`document.querySelector('.team-view__side-chat [data-action="open"]').click()`)
    expect(await page.evaluate(`window.teamSelected()`)).toBe("ses_btw")
    await page.evaluate(`document.querySelector('.team-view [data-action="new-side-chat"]').click()`)
    expect(await page.evaluate(`window.teamSelected()`)).toBe("ses_btw_new")
    expect(await page.evaluate(`window.teamEvents()`)).toContain("open:ses_btw_new")
    await page.evaluate(`document.querySelector('.team-view [data-action="older-side-chats"]').click()`)
    expect(await page.evaluate(`window.teamEvents()`)).toContain("older:sidechats")
  } finally { await page.close() }
}, 20_000)

test("loading older subagents appends the next page without replacing resident rows", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.setViewport(390, 844)
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`window.teamRow = document.querySelector('.team-view__task[data-session-id="ses_child"]'); document.querySelector('#team-panel-subagents .team-view__more').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_old"]') !== null`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`window.teamRow === document.querySelector('.team-view__task[data-session-id="ses_child"]') && document.querySelector('#team-panel-subagents .team-view__more') === null`)).toBe(true)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual(["older:subagents"])
  } finally { await page.close() }
})

test("a stale confirmation cannot cancel a terminal child or kill an exited shell", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]').click(); window.teamComplete('ses_child')`)
    expect(await page.evaluate(`document.querySelector('dialog[aria-label="Cancel subagent"] [data-action="confirm"]')?.disabled === true`)).toBe(true)
    await page.evaluate(`document.querySelector('dialog[aria-label="Cancel subagent"] [data-action="confirm"]').click()`)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual([])
    await page.evaluate(`document.querySelector('dialog[aria-label="Cancel subagent"] [data-action="keep"]').click(); document.querySelector('.team-view [data-tab="shell"]').click(); document.querySelector('.team-view__shell [data-action="kill"]').click(); window.teamShellExit('sh_1')`)
    expect(await page.evaluate(`document.querySelector('dialog[aria-label="Kill shell"] [data-action="confirm"]')?.disabled === true`)).toBe(true)
    await page.evaluate(`document.querySelector('dialog[aria-label="Kill shell"] [data-action="confirm"]').click()`)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual([])
  } finally { await page.close() }
})

test("an uncertain cancellation stays unresolved and does not replay", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&cancelOutcome=unknown`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]').click(); document.querySelector('dialog[aria-label="Cancel subagent"] [data-action="confirm"]').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view [role="alert"]')?.textContent.includes('Outcome unknown') ?? false`); attempt += 1) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.team-view [role="alert"]')?.textContent ?? ''`)).toContain("Outcome unknown")
    expect(await page.evaluate(`window.teamEvents()`)).toEqual(["cancel:ses_child"])
    expect(await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]')?.textContent.includes('running') ?? false`)).toBe(true)
  } finally { await page.close() }
})

test("unsupported Team operations ask for a device update without exposing unusable controls", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&unsupported`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view [role="tablist"]') !== null`); attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`document.getElementById('team-panel-subagents')?.textContent ?? ''`)).toContain("Update YCoding")
    expect(await page.evaluate(`document.querySelector('.team-view [data-action="cancel"]') === null`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view [data-tab="shell"]').click()`)
    expect(await page.evaluate(`document.getElementById('team-panel-shell')?.textContent ?? ''`)).toContain("Update YCoding")
    expect(await page.evaluate(`document.querySelector('.team-view [data-action="kill"]') === null`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view [data-tab="side-chats"]').click()`)
    expect(await page.evaluate(`document.getElementById('team-panel-side-chats')?.textContent ?? ''`)).toContain("Update YCoding")
    expect(await page.evaluate(`document.querySelector('.team-view [data-action="new-side-chat"]') === null`)).toBe(true)
  } finally { await page.close() }
})

test("switching families invalidates a pending confirmation and old Team rows", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]').click(); window.teamSwitchRoot()`)
    expect(await page.evaluate(`document.querySelector('dialog[aria-label="Cancel subagent"]') === null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"]') === null && document.querySelector('.team-view__task[data-session-id="ses_other_child"]') !== null`)).toBe(true)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual([])
  } finally { await page.close() }
})

test("a late uncertain cancellation from the old family cannot report on the new one", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&cancelOutcome=deferred`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="cancel"]').click(); document.querySelector('dialog[aria-label="Cancel subagent"] [data-action="confirm"]').click(); window.teamSwitchRoot(); window.teamReleaseCancel()`)
    expect(await page.evaluate(`document.querySelector('.team-view [role="alert"]') === null && document.querySelector('.team-view__task[data-session-id="ses_other_child"]') !== null`)).toBe(true)
    expect(await page.evaluate(`window.teamEvents()`)).toEqual(["cancel:ses_child"])
  } finally { await page.close() }
})

test("managed child bar navigates siblings and parent while BTW retains its composer", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=child`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.subagent-bar') !== null`); attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`document.querySelector('textarea[aria-label="Message main session"], textarea[aria-label="Message BTW"]') === null`)).toBe(true)
    await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Subagent details"]').click()`)
    expect(await page.evaluate(`document.querySelector('dialog[aria-label="Subagent details"][open]')?.textContent ?? ''`)).toContain("100% hit")
    expect(await page.evaluate(`document.querySelector('dialog[aria-label="Subagent details"][open]')?.textContent ?? ''`)).toContain("read not reported · write not reported")
    await page.pressEscape()
    await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Next subagent"]').click()`)
    expect(await page.evaluate(`window.teamSelected()`)).toBe("ses_done")
    await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Previous subagent"]').click()`)
    expect(await page.evaluate(`window.teamSelected()`)).toBe("ses_child")
    await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Main session"]').click()`)
    expect(await page.evaluate(`window.teamSelected()`)).toBe("ses_root")
    expect(await page.evaluate(`document.querySelector('textarea[aria-label="Message main session"]') !== null`)).toBe(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=btw`)
    expect(await page.evaluate(`document.querySelector('textarea[aria-label="Message BTW"]') !== null && document.querySelector('.subagent-bar') === null`)).toBe(true)
  } finally { await page.close() }
})

test("phone subagent context keeps task details out of the reading area", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const width of [320, 360, 390, 430]) {
    const page = await browser.openPage()
    try {
      await page.setMobileViewport(width, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two&theme=dark&childTranscript`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[aria-label="Open Team"]') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]') !== null`); attempt += 1) await Bun.sleep(25)
      await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]').click()`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.subagent-bar')?.getClientRects().length > 0 && document.querySelector('dialog[aria-label="Team"]') === null`); attempt += 1) await Bun.sleep(25)
      await page.evaluate(`Promise.allSettled([document.querySelector('.subagent-bar'),document.querySelector('.conversation-pane')].flatMap(element=>element.getAnimations({subtree:true})).filter(animation=>animation.effect?.getComputedTiming().iterations!==Infinity).map(animation=>animation.finished)).then(()=>undefined)`)
      await page.evaluate(`document.querySelector('[aria-label="Jump to top"]')?.click()`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`(() => {const row=document.querySelector('[data-message-id="msg_user"]'), root=document.querySelector('.workspace__scroll'); return row !== null && row.getBoundingClientRect().top >= root.getBoundingClientRect().top && row.getBoundingClientRect().top < root.getBoundingClientRect().bottom})()`); attempt += 1) await page.evaluate(`new Promise(resolve => requestAnimationFrame(resolve))`)
      expect(await page.evaluate(`(() => {const row=document.querySelector('[data-message-id="msg_user"]'), root=document.querySelector('.workspace__scroll'); return row !== null && row.getBoundingClientRect().top >= root.getBoundingClientRect().top && row.getBoundingClientRect().top < root.getBoundingClientRect().bottom})()`)).toBe(true)
      for (let attempt = 0; attempt < 80 && await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop !== 0`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('.conversation-pane')?.textContent.includes('Refactor the session sync and run the targeted tests.') ?? false`)).toBe(true)
      const layout = await page.evaluate(`(() => {
        const bar = document.querySelector('.subagent-bar')
        const tokens = getComputedStyle(document.documentElement)
        const maxHeight = 2 * parseFloat(tokens.getPropertyValue('--yc-control-h-dense')) + 2 * parseFloat(tokens.getPropertyValue('--yc-space-3')) + parseFloat(tokens.getPropertyValue('--yc-space-2')) + parseFloat(tokens.getPropertyValue('--yc-border-width'))
        return { compact: bar.getBoundingClientRect().height <= maxHeight, room: document.querySelector('.workspace__scroll').getBoundingClientRect().height > 3 * bar.getBoundingClientRect().height, visibleDetails: [...bar.querySelectorAll('.subagent-bar__description, .subagent-bar__metrics, .subagent-bar__rollup')].filter((item) => item.getClientRects().length > 0).length, overflow: document.documentElement.scrollWidth > innerWidth, smallTargets: [...bar.querySelectorAll('button')].filter((button) => button.getClientRects().length > 0 && (button.getBoundingClientRect().height < 43.5 || button.getBoundingClientRect().width < 43.5)).length }
      })()`)
      expect(layout).toEqual({ compact: true, room: true, visibleDetails: 0, overflow: false, smallTargets: 0 })
      if (width === 390 && captureDirectory) await Bun.write(join(captureDirectory, `subagent-closed-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
      await page.evaluate(`window.childTranscript = document.querySelector('.conversation-pane'); window.childScrollTop = document.querySelector('.workspace__scroll').scrollTop; document.querySelector('.subagent-bar [aria-label="Subagent details"]').focus({ preventScroll: true })`)
      expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label') === 'Subagent details'`)).toBe(true)
      await page.pressKey(" ", "Space", 32)
      expect(await page.evaluate(`document.querySelector('dialog[aria-label="Subagent details"][open]') !== null`)).toBe(true)
      expect(await page.evaluate(`(async () => {
        const dialog = document.querySelector('dialog[aria-label="Subagent details"][open]')
        const snapshots = () => window.remoteOperationReport().operations['session.snapshot']
        const before = snapshots()
        await window.remoteReloadMessages()
        return dialog !== null && snapshots() > before && window.providerAuthState().activeSessionID === 'ses_child' &&
          dialog === document.querySelector('dialog[aria-label="Subagent details"][open]') && dialog.contains(document.activeElement)
      })()`, decodeBoolean), "refreshing the selected child keeps the same open details and focus").toBe(true)
      await page.evaluate(`Promise.allSettled(document.querySelector('dialog[aria-label="Subagent details"]').getAnimations({ subtree: true }).filter(animation=>animation.effect?.getComputedTiming().iterations!==Infinity).map(animation=>animation.finished)).then(()=>undefined)`)
      if (width === 390 && captureDirectory) await Bun.write(join(captureDirectory, `subagent-details-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
      await page.pressEscape()
      expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label') === 'Subagent details'`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.conversation-pane') === window.childTranscript && document.querySelector('.workspace__scroll').scrollTop === window.childScrollTop`)).toBe(true)
    } finally { await page.close() }
  }
}, 30_000)

test("subagent details on a connector without task costs ask for an update instead of showing blank totals", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=child&accounting=unsupported`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.subagent-bar__agent') !== null`); attempt += 1) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Subagent details"]').click()`)
    expect(await page.evaluate(`[...document.querySelectorAll('dialog[aria-label="Subagent details"][open] .subagent-bar__metric dt')].map((item) => item.textContent)`)).toEqual(["Model", "Step cache"])
    expect(await page.evaluate(`document.querySelector('dialog[aria-label="Subagent details"][open] [role="status"]')?.textContent ?? ''`)).toBe("Update YCoding: this machine cannot report task tokens and cost.")
  } finally { await page.close() }
}, 15_000)

test("subagent details preserve complete metrics and answer access without growing the dock", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const [width, theme, reduced] of [[320, "dark", false], [390, "light", true], [820, "dark", false], [1440, "light", false]] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, 844)
      await page.setCoarsePointer(width < 768)
      await page.setReducedMotion(reduced)
      await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=child&longChild&theme=${theme}`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.subagent-bar__agent') !== null`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('.subagent-bar__metrics') === null`)).toBe(true)
      expect(await page.evaluate(`({ contained: document.documentElement.scrollWidth <= innerWidth, title: document.querySelector('.subagent-bar__agent')?.getAttribute('data-tooltip') })`)).toEqual({ contained: true, title: "documentation-and-runtime-reviewer-with-a-long-agent-name" })
      await page.evaluate(`window.barNode = document.querySelector('.subagent-bar'); window.barHeight = window.barNode.getBoundingClientRect().height; document.querySelector('.subagent-bar [aria-label="Subagent details"]').click()`)
      expect(await page.evaluate(`[...document.querySelectorAll('dialog[aria-label="Subagent details"][open] .subagent-bar__metric')].map((item) => item.textContent)`)).toEqual(["Modelopenai/gpt-6-sol#high", "Tokens (inclusive)50,000,000", "Step cache100% hit · 4,000,000 read · 0 write", "Cost (inclusive)$25.00", "Context500,000 / 1,000,000"])
      expect(await page.evaluate(`document.querySelector('dialog[aria-label="Subagent details"][open]')?.textContent.includes('Review asynchronous worker behavior and connection lifetime safety across the selected workspace') && document.querySelector('.subagent-bar').getBoundingClientRect().height === window.barHeight && document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      await page.evaluate(`window.dialogNode = document.querySelector('dialog[aria-label="Subagent details"][open]'); window.teamUsage('ses_child'); window.teamRefresh()`)
      expect(await page.evaluate(`document.querySelector('dialog[aria-label="Subagent details"][open]') === window.dialogNode && document.querySelector('[data-metric="tokens"] dd')?.textContent === '20'`)).toBe(true)
      await page.pressEscape()
      expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label') === 'Subagent details'`)).toBe(true)
      for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('dialog[aria-label="Subagent details"]') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(25)
      await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Previous subagent"]').click()`)
      expect(await page.evaluate(`document.querySelector('textarea[aria-label="Answer subagent question"]')?.getClientRects().length > 0 && document.querySelector('dialog[aria-label="Subagent details"]') === null`)).toBe(true)
      await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Subagent details"]').click(); window.teamSelectedBefore = window.teamSelected(); window.teamSelect('ses_child')`)
      expect(await page.evaluate(`window.teamSelected() !== window.teamSelectedBefore && document.querySelector('dialog[aria-label="Subagent details"]') === null`)).toBe(true)
    } finally { await page.close() }
  }
}, 30_000)

test("Team regions and row actions are keyboard operable, and Escape closes the phone sheet", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.setViewport(390, 844)
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view__task [data-action="open"]') !== null`); attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`document.querySelectorAll('.team-view > section[role="region"]').length === 3 && document.querySelector('.team-view [role="tablist"]') === null`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]').focus()`)
    await page.pressKey(" ", "Space", 32)
    expect(await page.evaluate(`window.teamEvents()`)).toContain("open:ses_child")
    await page.pressEscape()
    expect(await page.evaluate(`(() => { const view = document.querySelector('.team-view'); return view === null || view.closest('dialog[inert]:not([open])') !== null })()`)).toBe(true)
    for (let attempt = 0; attempt < 20 && await page.evaluate(`document.querySelector('.team-view') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`document.querySelector('.team-view') === null`)).toBe(true)
  } finally { await page.close() }
})

test("standalone Team tabs support arrow, End and Home keys", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.team-view [data-tab="subagents"]') !== null`); attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`[...document.querySelectorAll('.team-view [role="tab"]')].every((tab) => { const panel=document.getElementById(tab.getAttribute('aria-controls')); return panel?.getAttribute('role')==='tabpanel' && panel.hidden === (tab.getAttribute('aria-selected')!=='true') })`)).toBe(true)
    await page.evaluate(`document.querySelector('.team-view [data-tab="subagents"]').focus()`)
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    expect(await page.evaluate(`document.querySelector('.team-view [aria-selected="true"]')?.getAttribute('data-tab') ?? ''`)).toBe("shell")
    await page.pressKey("End", "End", 35)
    expect(await page.evaluate(`document.querySelector('.team-view [aria-selected="true"]')?.getAttribute('data-tab') ?? ''`)).toBe("side-chats")
    await page.pressKey("Home", "Home", 36)
    expect(await page.evaluate(`document.querySelector('.team-view [aria-selected="true"]')?.getAttribute('data-tab') ?? ''`)).toBe("subagents")
  } finally { await page.close() }
})

test("phone companion closes through its inert exit and returns focus for each action", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const theme of ["light", "dark"]) for (const [reduced, method] of [[false, "back"], [false, "escape"], [false, "open-child"], [true, "back"]] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(390, 844)
      await page.setReducedMotion(reduced)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&theme=${theme}`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`(() => { const trigger=document.querySelector('[aria-label="Open Team"]'); return trigger !== null && !trigger.closest('[inert]') && trigger.getBoundingClientRect().width > 0 })()`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`(() => { const trigger=document.querySelector('[aria-label="Open Team"]'); window.teamOpener=trigger; trigger.focus() })()`)
      expect(await page.evaluate(`document.activeElement === window.teamOpener`)).toBe(true)
      await page.pressKey(" ", "Space", 32)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('#session-companion-panel:not([aria-hidden="true"])') !== null`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('#session-companion-panel:not([aria-hidden="true"])') !== null`)).toBe(true)
      if (method === "back") await page.evaluate(`document.querySelector('.companion__back').click()`)
      if (method === "escape") await page.pressEscape()
      if (method === "open-child") await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]').click()`)
      if (method === "open-child") expect(await page.evaluate(`(() => { const active = document.activeElement; return active?.getAttribute('aria-label') === 'Open Team' && active.getAttribute('aria-expanded') === 'false' && !active.closest('[inert]') && active.getClientRects().length > 0 })()`)).toBe(true)
      else expect(await page.evaluate(`document.activeElement === window.teamOpener && window.teamOpener.getAttribute('aria-expanded') === 'false'`)).toBe(true)
      expect(await page.evaluate(`(() => { const panel = document.querySelector('#session-companion-panel'); return !panel || (panel.inert && panel.getAttribute('aria-hidden') === 'true'); })()`, decodeBoolean)).toBe(true)
      if (method === "open-child") expect(await page.evaluate(`document.querySelector('.top-bar__title')?.textContent?.includes('Child: fix flaky suite') === true`)).toBe(true)
    } finally { await page.close() }
  }
}, 90_000)

test("phone companion reopens before its previous exit completes", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const theme of ["light", "dark"]) {
    const page = await browser.openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&theme=${theme}`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`(() => { const trigger=document.querySelector('[aria-label="Open Team"]'); return trigger !== null && !trigger.closest('[inert]') && trigger.getBoundingClientRect().width > 0 })()`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').focus()`)
      await page.pressKey(" ", "Space", 32)
      expect(await page.evaluate(`document.querySelector('#session-companion-panel:not([aria-hidden="true"])') !== null`)).toBe(true)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('#session-companion-panel').getAnimations().length === 0`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`(() => { window.companionPanel = document.querySelector('#session-companion-panel'); document.querySelector('.companion__back').click(); return window.companionPanel.inert && window.companionPanel.getAnimations().length > 0 && document.activeElement?.getAttribute('aria-label') === 'Open Team' })()`)).toBe(true)
      await page.pressKey(" ", "Space", 32)
      expect(await page.evaluate(`document.querySelectorAll('#session-companion-panel').length === 1 && document.querySelector('#session-companion-panel') === window.companionPanel && !window.companionPanel.inert`)).toBe(true)
    } finally { await page.close() }
  }
}, 20_000)
