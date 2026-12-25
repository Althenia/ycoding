import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"
import { freePort } from "./free-port"

let port = 0
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer")
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore", stderr: "ignore",
  })
  for (let attempt = 0; attempt < 300; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 1440, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Workspace fixture did not start")
})

afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

async function openSheet(page: Awaited<ReturnType<typeof browser.openPage>>) {
  await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  for (let attempt = 0; attempt < 1200 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet .session-row, .overlay--sessions-sheet .session-list') !== null`); attempt++) await Bun.sleep(25)
}

async function fixture(query: string) {
  const page = await browser.openPage()
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  for (let attempt = 0; attempt < 600; attempt++) {
    if (await page.evaluate(`!!document.querySelector('.top-bar__switcher')`)) break
    await Bun.sleep(50)
  }
  await page.evaluate("document.fonts.ready")
  return page
}

for (const width of [390, 1440]) test(`Team discovers descendants through named controls at ${width}px without taking their owner's authority`, async () => {
  const page = await fixture("view=chat&presentation=conversation&team=two&descendants=1&childTranscript=ready")
  const wait = async (condition: string) => {
    for (let attempt = 0; attempt < 1200; attempt++) {
      if (await page.evaluate(condition)) return
      await Bun.sleep(25)
    }
    throw new Error(`Descendant navigation did not settle: ${condition}`)
  }
  try {
    await page.setViewport(width, 900)
    await page.setCoarsePointer(width === 390)
    await page.setReducedMotion(true)
    expect(await page.evaluate(`window.providerAuthState().sessions.some(session=>['ses_grandchild','ses_deep'].includes(session.id))`)).toBe(false)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    await wait(`!!document.querySelector('[aria-label="Expand Team"]')`)
    await page.evaluate(`document.querySelector('[aria-label="Expand Team"]').click();document.querySelector('[data-action="inspect-child"]').click()`)
    await wait(`!!document.querySelector('.team-conversation__message')`)
    expect(await page.evaluate(`!!document.querySelector('[aria-label="Children of Fix flaky suite"]')`)).toBe(true)
    await wait(`!!document.querySelector('[aria-label="Inspect Verify descendant"]')`)
    await page.evaluate(`document.querySelector('[aria-label="Inspect Verify descendant"]').click()`)
    await wait(`document.querySelector('.team-overview__inspector > p')?.textContent==='Verify descendant'`)
    await wait(`!!document.querySelector('[aria-label="Inspect Inspect deeper work"]')`)
    expect(await page.evaluate(`document.querySelector('.team-overview__inspector').querySelectorAll('form,[data-action="cancel"],[data-action="pin"],[data-action="confirm"]').length`)).toBe(0)
    await page.evaluate(`document.querySelector('[aria-label="Inspect Inspect deeper work"]').click()`)
    await wait(`document.querySelector('.team-overview__inspector > p')?.textContent==='Inspect deeper work'`)
    await wait(`document.querySelector('.team-conversation').textContent.includes('Transcript from ses_deep.')`)
    expect(await page.evaluate(`window.providerAuthState().activeSessionID`)).toBe("ses_fixture")
    expect(await page.evaluate(`window.providerAuthState().team.tasks.map(task=>task.sessionID)`)).toEqual(["ses_child", "ses_second"])
    expect(await page.evaluate(`window.requestLog.filter(row=>['session.subagent.cancel','session.subagent.answer','session.prompt','session.review.decide'].includes(row.operation)).length`)).toBe(0)
    await page.evaluate(`document.querySelector('[aria-label="Back to Verify descendant"]').click()`)
    await wait(`document.querySelector('.team-overview__inspector > p')?.textContent==='Verify descendant'`)
    await page.evaluate(`document.querySelector('[aria-label="Back to Fix flaky suite"]').click()`)
    await wait(`document.querySelector('.team-overview__inspector > p')?.textContent==='Fix flaky suite'`)
    expect(await page.evaluate(`document.documentElement.scrollWidth>innerWidth`)).toBe(false)
    expect(await page.evaluate(`window.descendantListReads.map(row=>row.sessionID)`)).toEqual(["ses_child", "ses_grandchild", "ses_deep"])
    await page.evaluate(`document.querySelector('[aria-label="Inspect Verify descendant"]').click()`)
    await wait(`document.querySelector('.team-overview__inspector > p')?.textContent==='Verify descendant'`)
    await page.evaluate(`[...document.querySelectorAll('.team-overview__inspector button')].find(button=>button.textContent.includes('Open child Session')).click()`)
    await wait(`window.providerAuthState().activeSessionID==='ses_grandchild' && window.providerAuthState().team?.rootID==='ses_child' && window.providerAuthState().team.status==='ready'`)
    expect(await page.evaluate(`window.providerAuthState().selectedSessionInfo.parentID`)).toBe("ses_child")
    expect(await page.evaluate(`window.providerAuthState().team.rootID`)).toBe("ses_child")
    expect(await page.evaluate(`window.providerAuthState().team.tasks.map(task=>task.sessionID)`)).toEqual(["ses_grandchild", "ses_grand_sibling"])
    expect(await page.evaluate(`[...document.querySelectorAll('.composer,.mini-composer__mount')].every(element=>element.getClientRects().length===0||element.closest('[inert]')!==null)`)).toBe(true)
    expect(await page.evaluate(`!!document.querySelector('[aria-label="Main session"]')`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('[aria-label="Next subagent"]').disabled`)).toBe(false)
    await page.evaluate(`document.querySelector('[aria-label="Main session"]').click()`)
    await wait(`window.providerAuthState().activeSessionID==='ses_child'`)
  } finally { await page.close() }
}, 90_000)

test("owned controls keep the typography floor and expose dismissible keyboard tooltips", async () => {
  const page = await fixture("view=chat&acceptedPreview=1&presentation=conversation")
  try {
    const floors = await page.evaluate(`(()=>{const root=document.querySelector('.app');return [...root.querySelectorAll('*')].filter(element=>element.getClientRects().length && [...element.childNodes].some(node=>node.nodeType===Node.TEXT_NODE && node.textContent.trim()) && parseFloat(getComputedStyle(element).fontSize)<12).map(element=>({class:element.className,size:getComputedStyle(element).fontSize}))})()`)
    expect(floors).toEqual([])
    expect(await page.evaluate(`document.querySelectorAll('.app :is(button,a,input,select,textarea,summary)[title]').length`)).toBe(0)
    await page.evaluate(`document.querySelector('[aria-label="Open command palette"]').focus()`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('[role="tooltip"]')`); attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('[role="tooltip"]')?.textContent`)).toBe("Command palette (Ctrl+K)")
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-describedby')?.split(' ').includes(document.querySelector('[role="tooltip"]').id)`)).toBe(true)
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('[role="tooltip"]')===null`)).toBe(true)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Open command palette")
    await page.setViewport(390, 844)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('#session-companion-panel [aria-label="Expand Team"]')`); attempt++) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('#session-companion-panel [aria-label="Expand Team"]').focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('dialog[open] .overlay__close')`); attempt++) await Bun.sleep(25)
    await page.evaluate(`Promise.allSettled(document.querySelector('dialog[open]').getAnimations({subtree:true}).filter(animation=>animation.effect?.getComputedTiming().iterations!==Infinity).map(animation=>animation.finished)).then(()=>undefined)`)
    await page.evaluate(`(()=>{const button=document.querySelector('dialog[open] .overlay__close');button.blur();button.focus()})()`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('dialog[open] [role="tooltip"]')`); attempt++) await Bun.sleep(25)
    await page.evaluate(`new Promise(resolve=>requestAnimationFrame(resolve))`)
    const tooltip = await page.evaluate(`(()=>{const tip=document.querySelector('dialog[open] [role="tooltip"]'),box=tip.getBoundingClientRect();return{x:box.x+box.width/2,y:box.y+box.height/2,visible:box.width>0&&box.height>0&&getComputedStyle(tip).visibility==='visible',dialog:tip.closest('dialog').matches(':modal'),described:document.activeElement.getAttribute('aria-describedby').split(' ').includes(tip.id)}})()`, value => { const record = decodeRecord(value); return { x: decodeNumber(record.x), y: decodeNumber(record.y), visible: decodeBoolean(record.visible), dialog: decodeBoolean(record.dialog), described: decodeBoolean(record.described) } })
    expect(tooltip).toMatchObject({ visible: true, dialog: true, described: true })
    await page.mouse("mouseMoved", tooltip.x, tooltip.y)
    await Bun.sleep(180)
    expect(await page.evaluate(`document.querySelector('[role="tooltip"]')?.contains(document.elementFromPoint(${tooltip.x},${tooltip.y}))`)).toBe(true)
    const trigger = await page.evaluate(`(()=>{const box=document.querySelector('dialog[open] .overlay__close').getBoundingClientRect();return{x:box.x+box.width/2,y:box.y+box.height/2}})()`, value => { const record = decodeRecord(value); return { x: decodeNumber(record.x), y: decodeNumber(record.y) } })
    await page.mouse("mouseMoved", trigger.x, trigger.y)
    await page.pressEscape()
    expect(await page.evaluate(`({tooltip:!!document.querySelector('[role="tooltip"]'),dialog:!!document.querySelector('dialog[open]'),focused:document.activeElement===document.querySelector('dialog[open] .overlay__close')})`)).toEqual({ tooltip: false, dialog: true, focused: true })
    await page.mouse("mouseMoved", trigger.x + 3, trigger.y)
    await page.evaluate(`(()=>{const button=document.querySelector('dialog[open] .overlay__close');button.querySelector('svg').dispatchEvent(new PointerEvent('pointerover',{bubbles:true,relatedTarget:button}));button.dispatchEvent(new PointerEvent('pointerover',{bubbles:true,relatedTarget:button.querySelector('svg')}));})()`)
    expect(await page.evaluate(`document.querySelector('[role="tooltip"]')===null`)).toBe(true)
    await page.pressEscape()
    for (let attempt = 0; attempt < 1200 && await page.evaluate(`!!document.querySelector('dialog[open]')`); attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('dialog[open]')===null`)).toBe(true)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Expand Team")
    expect(await page.evaluate(`document.querySelector('[role="tooltip"]')===null`)).toBe(true)
    await page.pressEscape()
    for (let attempt = 0; attempt < 1200 && await page.evaluate(`!!document.querySelector('#session-companion-panel:not([aria-hidden="true"])')`); attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Open Team")
  } finally { await page.close() }
}, 90_000)

for (const [name, query, ready] of [
  ["Projects", "scenario=coordination-projects-1440", ".project-box"],
  ["Sessions", "scenario=session-list-1440", ".sessions-table"],
  ["Workspaces", "view=workspaces", ".workspaces-page"],
  ["Usage", "scenario=usage-quotas-1440", ".usage-page"],
  ["Settings", "scenario=autonomy-goal-notification-settings-1440", ".settings"],
] as const) test(`Sessions sheet remains searchable and marks the current destination on ${name}`, async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
    await page.evaluate(`new Promise((resolve,reject)=>{const end=performance.now()+30000;const check=()=>{if(document.querySelector(${JSON.stringify(ready)}))return resolve(true);if(performance.now()>end)return reject(new Error('Route did not settle'));requestAnimationFrame(check)};check()})`)
    await page.setViewport(1440, 900)
    await openSheet(page)
    const sheet = await page.evaluate(`(()=>{const sheet=document.querySelector('.overlay--sessions-sheet');return{search:sheet.querySelectorAll('input[aria-label="Search sessions"]').length,list:sheet.querySelectorAll('.session-list').length,destinations:[...sheet.querySelectorAll('.destinations__label')].map(e=>e.textContent.trim()),current:[...sheet.querySelectorAll('.destinations [aria-current="page"]')].map(e=>e.dataset.destination),replacements:document.querySelectorAll('.workspace__rail,.activity-bar,.project-rail,.workspace-nav').length}})()`)
    expect(sheet).toEqual({ search: 1, list: 1, destinations: ["Chat", "Sessions", "Projects", "Workspaces", "Usage", "Settings"], current: [name.toLowerCase()], replacements: 0 })
  } finally { await page.close() }
}, 90_000)

for (const query of ["scenario=conversation-workspace-390", "scenario=session-list-390"]) test(`phone Sessions sheet exposes six reachable destinations on ${query}`, async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('.top-bar__switcher')`); attempt++) await Bun.sleep(25)
    await openSheet(page)
    const navigation = await page.evaluate(`(()=>{const links=[...document.querySelectorAll('.overlay--sessions-sheet .destinations a')];return{labels:links.map(e=>e.querySelector('.destinations__label').textContent.trim()),targets:links.every(e=>{const b=e.getBoundingClientRect();return b.width>=44&&b.height>=44}),current:links.filter(e=>e.getAttribute('aria-current')==='page').map(e=>e.dataset.destination),shell:document.querySelectorAll('.bottom-nav,.activity-bar,.workspace__rail').length,overflow:document.documentElement.scrollWidth>innerWidth}})()`)
    expect(navigation).toEqual({ labels: ["Chat", "Sessions", "Projects", "Workspaces", "Usage", "Settings"], targets: true, current: [query.includes("session-list") ? "sessions" : "chat"], shell: 0, overflow: false })
  } finally { await page.close() }
}, 90_000)

test("project context keeps the shared Session search and its draft through route changes", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=coordination-projects-1440`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('[aria-label="Open Master conversation for Release train"]')`); attempt++) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('[aria-label="Open Master conversation for Release train"]').click()`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('.top-bar .project-context-toggle')`); attempt++) await Bun.sleep(25)
    await openSheet(page)
    expect(await page.evaluate(`document.querySelector('.overlay--sessions-sheet .destinations [aria-current="page"]').dataset.destination`)).toBe("chat")
    expect(await page.evaluate(`document.querySelectorAll('.overlay--sessions-sheet .session-list').length`)).toBe(1)
    await page.evaluate(`(()=>{const input=document.querySelector('.overlay--sessions-sheet [aria-label="Search sessions"]');input.value='Stream';input.dispatchEvent(new InputEvent('input',{bubbles:true}));document.querySelector('.overlay--sessions-sheet [href="/remote/sessions"]').click()})()`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('.sessions-page') && !document.querySelector('.overlay--sessions-sheet')`); attempt++) await Bun.sleep(25)
    await openSheet(page)
    expect(await page.evaluate(`document.querySelector('.overlay--sessions-sheet [aria-label="Search sessions"]').value`)).toBe("Stream")
    expect(await page.evaluate(`document.querySelectorAll('.overlay--sessions-sheet .session-list').length`)).toBe(1)
  } finally { await page.close() }
}, 90_000)

test("Sessions sheet preserves complete long session names in non-overlapping rows", async () => {
  const page = await fixture("view=chat&paletteAcceptance=1&acceptanceLongTitles=1")
  try {
    await openSheet(page)
    await page.evaluate("document.fonts.ready")
    const layout = await page.evaluate(`(() => {
      const sheet=document.querySelector('.overlay--sessions-sheet'), rows=[...sheet.querySelectorAll('.session-row')], labels=rows.map(row=>row.querySelector('.session-row__name'));
      const boxes=rows.map(row=>row.getBoundingClientRect()).sort((a,b)=>a.top-b.top), edge=sheet.getBoundingClientRect();
      return {rows:rows.length,inside:edge.left>=0&&edge.right<=innerWidth,wraps:labels.every(label=>getComputedStyle(label).whiteSpace==='normal'),
        clipped:labels.some(label=>label.scrollWidth>label.clientWidth+1||label.scrollHeight>label.clientHeight+1),
        overlaps:boxes.some((box,i)=>i>0&&box.top<boxes[i-1].bottom-1),
        overflow:document.documentElement.scrollWidth>innerWidth}; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, rows: (decodeNumber)(record["rows"]), inside: (decodeBoolean)(record["inside"]), wraps: (decodeBoolean)(record["wraps"]), clipped: (decodeBoolean)(record["clipped"]), overlaps: (decodeBoolean)(record["overlaps"]), overflow: (decodeBoolean)(record["overflow"]) } })
    expect(layout.rows).toBeGreaterThan(0)
    expect(layout.inside).toBe(true)
    expect(layout.wraps).toBe(true)
    expect(layout.clipped).toBe(false)
    expect(layout.overlaps).toBe(false)
    expect(layout.overflow).toBe(false)
  } finally { await page.close() }
}, 90_000)

for (const query of ["invite"]) test(`auth composition centers its native content without submission for ${query}`, async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(query === "invite" ? `http://127.0.0.1:${port}/remote/invite#${"A".repeat(43)}` : `http://127.0.0.1:${port}/verify/remote.html?${query}`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('.sign-in__panel')`); attempt++) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove();document.querySelector('.fixture__controls')?.remove()`)
    const geometry = await page.evaluate(`(()=>{const children=[...document.querySelector('.invite-stage').children].filter(e=>e.getClientRects().length).map(e=>e.getBoundingClientRect()),top=Math.min(...children.map(b=>b.top)),bottom=Math.max(...children.map(b=>b.bottom)),bar=document.querySelector('.sign-in__bar').getBoundingClientRect();return{offset:Math.abs((top+bottom)/2-(bar.bottom+innerHeight)/2),overflow:document.documentElement.scrollWidth>innerWidth,heading:!!document.querySelector('.sign-in__title')}})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, offset: (decodeNumber)(record["offset"]), overflow: (decodeBoolean)(record["overflow"]), heading: (decodeBoolean)(record["heading"]) } })
    expect(geometry.offset).toBeLessThanOrEqual(1)
    expect(geometry.overflow).toBe(false)
    expect(geometry.heading).toBe(true)
  } finally { await page.close() }
}, 90_000)

test("signed-out sign-in places its panel near the top of the content column as v3 does (W106)", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?account=signedout`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('.sign-in__panel')`); attempt++) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove();document.querySelector('.fixture__controls')?.remove()`)
    const geometry = await page.evaluate(`(()=>{const panel=document.querySelector('.sign-in__panel').getBoundingClientRect(),content=document.querySelector('.sign-in__content'),style=getComputedStyle(content),frame=content.getBoundingClientRect(),left=frame.left+parseFloat(style.paddingLeft),right=frame.left+content.clientWidth-parseFloat(style.paddingRight),heading=document.querySelector('.sign-in__heading').getBoundingClientRect();return{centre:Math.abs((panel.left+panel.right)/2-(left+right)/2),gap:Math.abs(panel.top-heading.bottom-innerHeight*0.06),width:panel.width,overflow:document.documentElement.scrollWidth>innerWidth}})()`, (value: unknown) => { const record = decodeRecord(value); return { centre: decodeNumber(record["centre"]), gap: decodeNumber(record["gap"]), width: decodeNumber(record["width"]), overflow: decodeBoolean(record["overflow"]) } })
    expect(geometry.centre).toBeLessThanOrEqual(1)
    expect(geometry.gap).toBeLessThanOrEqual(1)
    expect(geometry.width).toBeLessThanOrEqual(475)
    expect(geometry.overflow).toBe(false)
  } finally { await page.close() }
}, 90_000)

test("Team docks right in the workbench below the full header and preserves the same companion across tabs (W173)", async () => {
  const page = await fixture("ledger=1&view=chat&presentation=conversation&team=five&childQuestion=1")
  try {
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove();document.querySelector('.fixture__controls')?.remove()`)
    await page.setReducedMotion(true)
    const geometry = () => page.evaluate(`['.workspace__main','.composer-resident .composer'].map(selector=>{const box=document.querySelector(selector).getBoundingClientRect();return [box.left,box.top,box.width,box.height]})`)
    const before = await geometry()
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('.team-view__task')`); attempt++) await Bun.sleep(25)
    const bounds = () => page.evaluate(`(()=>{const panel=document.querySelector('#session-companion-panel'),box=panel.getBoundingClientRect(),header=panel.querySelector('.companion__header').getBoundingClientRect(),title=panel.querySelector('.rl-pane-kicker'),range=document.createRange();range.selectNodeContents(title);return{width:box.width,top:box.top,headerRight:document.querySelector('.app__head').getBoundingClientRect().right,headerBottom:document.querySelector('.app__head').getBoundingClientRect().bottom,actionsFit:[...panel.querySelectorAll('.companion__header button')].every(button=>{const b=button.getBoundingClientRect();return b.left>=header.left&&b.right<=header.right&&b.top>=header.top&&b.bottom<=header.bottom}),titleFits:range.getBoundingClientRect().width<=title.getBoundingClientRect().width,overflow:document.documentElement.scrollWidth>innerWidth}})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), top: (decodeNumber)(record["top"]), headerRight: (decodeNumber)(record["headerRight"]), headerBottom: (decodeNumber)(record["headerBottom"]), actionsFit: (decodeBoolean)(record["actionsFit"]), titleFits: (decodeBoolean)(record["titleFits"]), overflow: (decodeBoolean)(record["overflow"]) } })
    const initial = await bounds()
    expect(initial).toMatchObject({ actionsFit: true, titleFits: true, overflow: false })
    expect(initial.width).toBe(Math.min(358, Math.floor(1440 * 0.45)))
    expect(initial.top).toBeCloseTo(initial.headerBottom, 0)
    expect(await page.evaluate(`document.querySelector('.workspace__scroll').getBoundingClientRect().right <= document.querySelector('#session-companion-panel').getBoundingClientRect().left + 0.5`)).toBe(true)
    expect(await page.evaluate(`[document.querySelector('#session-companion-panel').dataset.mode, document.querySelector('#session-companion-panel').dataset.edge, Math.round(document.querySelector('.workspace__main').getBoundingClientRect().right - document.querySelector('#session-companion-panel').getBoundingClientRect().right)].join()`)).toBe("docked,right,0")
    expect(initial.headerRight).toBeCloseTo(1440, 0)
    expect(await geometry()).toEqual(before)
    expect(await page.evaluate(`new Set([...document.querySelectorAll('.team-view__task')].map(row=>row.dataset.sessionId)).size + ':' + document.querySelectorAll('.team-view__task').length`)).toBe('5:5')
    expect(await page.evaluate(`!!document.querySelector('.team-view__usage')`)).toBe(true)
    await page.evaluate(`window.retainedCompanion=document.querySelector('#session-companion-panel');document.querySelector('.companion [role="tab"][aria-controls$="context"]').click()`)
    expect(await bounds()).toEqual(initial)
    expect(await geometry()).toEqual(before)
    await page.evaluate(`document.querySelector('.companion [role="tab"][aria-controls$="activity"]').click()`)
    expect(await page.evaluate(`window.retainedCompanion===document.querySelector('#session-companion-panel')`)).toBe(true)
    expect(await bounds()).toEqual(initial)
    expect(await geometry()).toEqual(before)
    await page.evaluate(`document.querySelector('[aria-label="Close Session companion"]').click()`)
    expect(await page.evaluate(`document.activeElement===document.querySelector('[aria-label="Open Team"]')`)).toBe(true)
  } finally { await page.close() }
}, 90_000)

test("narrow desktop Activity keeps task titles and inclusive usage labels readable", async () => {
  const page = await fixture("ledger=1&view=chat&presentation=conversation&team=five&childQuestion=1")
  try {
    await page.setReducedMotion(true)
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove();document.querySelector('.fixture__controls')?.remove();document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`document.querySelectorAll('.team-view__task').length===5`); attempt++) await Bun.sleep(25)
    const layout = await page.evaluate(`(()=>{const rows=[...document.querySelectorAll('.team-view__task')];return{labels:rows.every(row=>[...row.querySelectorAll('dt')].every(label=>label.scrollWidth<=label.clientWidth+1)),titles:rows.every(row=>{const title=row.querySelector('.team-view__title');return title.scrollHeight<=title.clientHeight+1}),slots:[...rows[0].querySelectorAll('dt')].map(label=>label.textContent),overflow:document.documentElement.scrollWidth>innerWidth}})()`)
    expect(layout).toEqual({ labels: true, titles: true, slots: ["Tokens (inclusive)", "Cost (inclusive)", "Context", "Step cache"], overflow: false })
  } finally { await page.close() }
}, 90_000)

test("selected-child inspector retains complete inclusive usage labels in its 320px column", async () => {
  const page = await fixture("ledger=1&view=chat&presentation=conversation&team=four&childTranscript=1&childQuestion=1")
  try {
    await page.setReducedMotion(true)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('[aria-label="Expand Team"]')`); attempt++) await Bun.sleep(25)
    await page.evaluate(`document.querySelector('[aria-label="Expand Team"]').click();document.querySelector('[data-action="inspect-child"]').click()`)
    const layout = await page.evaluate(`(()=>{const panel=document.querySelector('.team-overview__inspector');return{width:panel.getBoundingClientRect().width,labels:[...panel.querySelectorAll('dt')].every(label=>label.scrollWidth<=label.clientWidth+1),slots:[...panel.querySelectorAll('dt')].map(label=>label.textContent)}})()`)
    expect(layout).toEqual({ width: 320, labels: true, slots: ["Tokens (inclusive)", "Cost (inclusive)", "Context", "Step cache"] })
  } finally { await page.close() }
}, 90_000)

test("Activity keeps its companion header reachable while scrolling real task content", async () => {
  const page = await fixture("ledger=1&view=chat&presentation=conversation&team=five&childQuestion=1")
  try {
    await page.setReducedMotion(true)
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove();document.querySelector('.fixture__controls')?.remove();document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`document.querySelectorAll('.team-view__task').length===5`); attempt++) await Bun.sleep(25)
    await page.evaluate(`const panel=document.querySelector('#session-companion-panel .reader-panel__body');panel.scrollTop=panel.scrollHeight;new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))`)
    const position = await page.evaluate(`(()=>{const panel=document.querySelector('#session-companion-panel .reader-panel__body'),header=panel.querySelector('.companion__header'),close=document.querySelector('#session-companion-panel .reader-panel__bar [aria-label="Close Session companion"]'),box=close.getBoundingClientRect();return{scrolled:panel.scrollTop>0,top:panel.getBoundingClientRect().top+panel.clientTop,headerTop:header.getBoundingClientRect().top,closeVisible:document.elementsFromPoint(box.x+box.width/2,box.y+box.height/2).includes(close)}})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, scrolled: (decodeBoolean)(record["scrolled"]), top: (decodeNumber)(record["top"]), headerTop: (decodeNumber)(record["headerTop"]), closeVisible: (decodeBoolean)(record["closeVisible"]) } })
    expect(position.scrolled).toBe(true)
    expect(position.headerTop).toBeCloseTo(position.top, 0)
    expect(position.closeVisible).toBe(true)
  } finally { await page.close() }
}, 90_000)

test("Ledger Changes shows four captured files and an expanded unified patch inside the companion", async () => {
  const page = await fixture("ledger=1&view=chat&presentation=conversation&capturedChanges=four")
  try {
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    await page.evaluate(`document.querySelector('.companion [role="tab"][aria-controls$="changes"]').click()`)
    for (let attempt = 0; attempt < 1200 && await page.evaluate(`document.querySelectorAll('.companion .file-change-card__file-toggle').length`) !== 4; attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelectorAll('.companion .file-change-card__file-toggle').length`)).toBe(4)
    expect(await page.evaluate(`document.querySelector('.companion .file-change-card__file-toggle').getAttribute('aria-expanded')`)).toBe('true')
    const patch = await page.evaluate(`(()=>{const panel=document.querySelector('.companion'),diff=panel.querySelector('.file-change-card__diff'),unified=diff.querySelector('.file-change-card__unified'),split=diff.querySelector('.file-change-card__split');return {unified:!!unified.getClientRects().length,split:!!split.getClientRects().length,content:unified.textContent.includes('align-items: baseline'),diffScrollsVertically:diff.scrollHeight>diff.clientHeight,companionScrollsVertically:panel.parentElement.scrollHeight>panel.parentElement.clientHeight,contained:diff.getBoundingClientRect().right<=panel.getBoundingClientRect().right,overflow:document.documentElement.scrollWidth>innerWidth}})()`)
    expect(patch).toEqual({ unified: true, split: false, content: true, diffScrollsVertically: false, companionScrollsVertically: true, contained: true, overflow: false })
  } finally { await page.close() }
}, 90_000)

for (const [state, text, absent] of [
  ["empty", "No subagents have been launched.", "Subagents could not be loaded."],
  ["error", "Subagents could not be loaded.", "No subagents have been launched."],
] as const) test(`Team ${state} state stays explicit without simultaneous task rows`, async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/team-fixture.html?mode=team&${state}`)
    for (let attempt = 0; attempt < 1200 && !await page.evaluate(`!!document.querySelector('#team-panel-subagents [role="status"]')`); attempt++) await Bun.sleep(25)
    const display = await page.evaluate(`(()=>{const panel=document.querySelector('#team-panel-subagents');return{text:panel.textContent,rows:panel.querySelectorAll('.team-view__task').length,overflow:document.documentElement.scrollWidth>innerWidth}})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), rows: (decodeNumber)(record["rows"]), overflow: (decodeBoolean)(record["overflow"]) } })
    expect(display.text).toContain(text)
    expect(display.text).not.toContain(absent)
    expect(display.rows).toBe(0)
    expect(display.overflow).toBe(false)
  } finally { await page.close() }
}, 90_000)


test("Team overview inspects reported direct children without leaving the master conversation", async () => {
  const page = await fixture("view=chat&presentation=conversation&team=two&childTranscript=images&images=1&childQuestion=1")
  try {
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('[aria-label="Open Team"]')`); attempt++) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('.team-view__task')`); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`!!document.querySelector('[aria-label="Expand Team"]')`)).toBe(true)
    await page.evaluate(`document.querySelector('[aria-label="Expand Team"]').click()`)
    expect(await page.evaluate(`!!document.querySelector('.team-overview')`)).toBe(true)
    const before = await page.evaluate("location.href")
    await page.evaluate(`document.querySelector('.team-overview [data-action="inspect-child"]').click()`)
    expect(await page.evaluate(`!!document.querySelector('[aria-label="Selected child"]')`)).toBe(true)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('.team-conversation__message')`); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`document.querySelectorAll('.team-conversation__message').length`)).toBeGreaterThan(0)
    expect(await page.evaluate(`document.querySelector('.team-overview__children').getBoundingClientRect().bottom<innerHeight`)).toBe(true)
    expect(await page.evaluate(`(() => {
      const blockers = document.querySelector('.team-overview__blockers');
      const swarm = document.querySelector('.team-overview__swarm');
      const inspector = document.querySelector('.team-overview__inspector');
      return { blockersBeforeSwarm: blockers.getBoundingClientRect().bottom <= swarm.getBoundingClientRect().top,
        inspectorScrolls: inspector.scrollHeight > inspector.clientHeight && getComputedStyle(inspector).overflowY === 'auto' };
    })()`)).toEqual({ blockersBeforeSwarm: true, inspectorScrolls: true })
    expect(await page.evaluate(`document.querySelector('[aria-label="Blockers and escalations"]').textContent`)).toContain("May I update the scoped tests?")
    expect(await page.evaluate("location.href")).toBe(before)
    expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.team-conversation').textContent`)).not.toContain("[Image 1]")
    expect(await page.evaluate(`document.querySelector('.team-conversation').textContent`)).not.toContain("[Image 2]")
    await page.evaluate(`document.querySelector('.team-conversation__message:last-of-type').scrollIntoView({block:'end'})`)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`[...document.querySelectorAll('.team-conversation .transcript-image img')].filter(image=>image.naturalWidth>0).length === 3`); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`document.querySelectorAll('.team-conversation .transcript-image img').length`)).toBe(3)
    expect(await page.evaluate(`(()=>{const file=[...document.querySelectorAll('.team-conversation .transcript-file')].find(element=>element.textContent.includes('notes.txt'));return !!file && !file.closest('.team-conversation__prompt')})()`)).toBe(true)
    await page.pressEscape()
    for (let attempt = 0; attempt < 600 && await page.evaluate(`!!document.querySelector('.overlay--team-overview[open]')`, decodeBoolean); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`document.activeElement===document.querySelector('[aria-label="Expand Team"]')`)).toBe(true)
  } finally { await page.close() }
}, 90_000)

test("Team preview opens the owning child Session to download its attachment", async () => {
  const page = await fixture("view=chat&presentation=conversation&team=two&childTranscript=images&images=1")
  try {
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('[aria-label="Open Team"]')`); attempt++) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('[aria-label="Expand Team"]')`); attempt++) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('[aria-label="Expand Team"]').click()`)
    await page.evaluate(`document.querySelector('.team-overview [data-action="inspect-child"]').click()`)
    const openFile = '.team-conversation [aria-label="Open child Session to download notes.txt"]'
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector(${JSON.stringify(openFile)})`); attempt++) await Bun.sleep(50)
    await page.evaluate(`document.querySelector(${JSON.stringify(openFile)}).click()`)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('[aria-label="Download notes.txt"]')`); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`window.providerAuthState().activeSessionID`)).toBe("ses_child")
    expect(await page.evaluate(`!!document.querySelector('[aria-label="Download notes.txt"]')`)).toBe(true)
  } finally { await page.close() }
}, 90_000)

for (const [state, failure] of [
  ["ready", undefined],
  ["unavailable", "Child conversation is unavailable because the relay request limit was reached."],
  ["failed", "Child conversation: Child snapshots are unavailable on this connector."],
  ["mismatched", "The device returned a different or unreadable child conversation."],
] as const) test(`selected child transcript ${state} response preserves the master and explicit refresh recovery`, async () => {
  const page = await fixture(`view=chat&presentation=conversation&team=two&childTranscript=${state}`)
  const wait = async (condition: string) => {
    for (let attempt = 0; attempt < 1200; attempt++) {
      if (await page.evaluate(condition)) return
      await Bun.sleep(25)
    }
    throw new Error(`Child transcript condition did not settle: ${condition}`)
  }
  try {
    const before = await page.evaluate(`({url:location.href,selected:window.providerAuthState().activeSessionID,master:window.providerAuthState().view.messages.map(message=>message.id)})`, (value: unknown) => { const record = decodeRecord(value); return { ...record, url: (decodeString)(record["url"]), selected: (decodeString)(record["selected"]), master: (decodeArray(decodeString))(record["master"]) } })
    expect(before.selected).toBe("ses_fixture")
    expect(before.master).toContain("msg_user")
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    await wait(`!!document.querySelector('.team-view__task')`)
    await page.evaluate(`document.querySelector('[aria-label="Expand Team"]').click()`)
    await page.evaluate(`document.querySelector('.team-overview [data-action="inspect-child"]').click()`)
    await wait(`!!document.querySelector('.team-conversation[aria-busy="false"]') && window.childSnapshotReads.length===1`)
    expect(await page.evaluate(`window.childSnapshotReads`)).toEqual([{ sessionID: "ses_child", input: { limit: 40 } }])
    if (failure) {
      expect(await page.evaluate(`document.querySelector('.team-conversation [role="alert"]')?.textContent`)).toBe(failure)
      expect(await page.evaluate(`document.querySelectorAll('.team-conversation__message').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('.team-conversation').textContent.includes('ses_wrong_child')`)).toBe(false)
      await page.evaluate(`document.querySelector('.team-conversation__heading button').click()`)
      await wait(`!!document.querySelector('.team-conversation[aria-busy="false"]') && window.childSnapshotReads.length===2`)
    }
    expect(await page.evaluate(`document.querySelector('.team-conversation__prompt').textContent`)).toBe("Prompt from ses_child.")
    expect(await page.evaluate(`document.querySelector('.team-conversation').textContent`)).toContain("Transcript from ses_child.")
    expect(await page.evaluate(`document.querySelector('.team-conversation .transcript-tool').textContent`)).toContain("Tool output from ses_child.")
    expect(await page.evaluate(`document.querySelectorAll('.team-conversation [role="alert"]').length`)).toBe(0)
    expect(await page.evaluate(`window.childSnapshotReads.length`)).toBe(failure ? 2 : 1)
    await page.evaluate(`document.querySelectorAll('.team-overview [data-action="inspect-child"]')[1].click()`)
    await wait(`document.querySelector('.team-conversation__prompt')?.textContent==='Prompt from ses_second.'`)
    expect(await page.evaluate(`document.querySelector('.team-conversation').textContent`)).toContain("Transcript from ses_second.")
    expect(await page.evaluate(`document.querySelector('.team-conversation').textContent`)).not.toContain("Transcript from ses_child.")
    expect(await page.evaluate(`window.childSnapshotReads.at(-1)`)).toEqual({ sessionID: "ses_second", input: { limit: 40 } })
    expect(await page.evaluate(`({url:location.href,selected:window.providerAuthState().activeSessionID,master:window.providerAuthState().view.messages.map(message=>message.id)})`)).toEqual(before)
  } finally { await page.close() }
}, 90_000)

test("Project coordination inspects members and reported requests without switching the attached Session", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=coordination-projects-1440`)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('[aria-label="Open Master conversation for Release train"]')`); attempt++) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('[aria-label="Open Master conversation for Release train"]').click()`)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('.top-bar .project-context-toggle')`); attempt++) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.top-bar .project-context-toggle').click()`)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('#project-context-panel:not([hidden]) [aria-label="Expand project coordination"]')`); attempt++) await Bun.sleep(50)
    const before = await page.evaluate("location.href")
    await page.evaluate(`document.querySelector('#project-context-panel [aria-label="Expand project coordination"]').click()`)
    expect(await page.evaluate(`document.querySelectorAll('.project-coordination [data-action="inspect-member"]').length`)).toBe(5)
    expect(await page.evaluate(`document.querySelector('[aria-label="Project pending requests"]').textContent`)).toContain("Which column should checkout read?")
    await page.evaluate(`Promise.allSettled(document.querySelector('.overlay--project-coordination .overlay__surface').getAnimations().map(animation => animation.finished)).then(() => true)`)
    expect(await page.evaluate(`(() => {
      const dialog = document.querySelector('.overlay--project-coordination');
      const bounds = selector => dialog.querySelector(selector).getBoundingClientRect();
      const body = bounds('.overlay__body');
      const master = bounds('.project-coordination__master');
      const members = bounds('.project-coordination__members');
      const pending = bounds('.project-coordination__pending');
      return { start: master.left - body.left, top: master.top - body.top, aligned: master.left === members.left && members.left === pending.left };
    })()`)).toEqual({ start: 24, top: 24, aligned: true })
    await page.evaluate(`document.querySelectorAll('.project-coordination [data-action="inspect-member"]')[1].click()`)
    expect(await page.evaluate(`!!document.querySelector('[aria-label="Selected project member"]')`)).toBe(true)
    expect(await page.evaluate("location.href")).toBe(before)
    expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
    await page.pressEscape()
    for (let attempt = 0; attempt < 600 && await page.evaluate(`!!document.querySelector('.overlay--project-coordination[open]')`, decodeBoolean); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`document.activeElement===document.querySelector('[aria-label="Expand project coordination"]')`)).toBe(true)
  } finally { await page.close() }
}, 90_000)

test("expanded Team keeps four reported children and a flush 320px inspector beside the master", async () => {
  const page = await fixture("ledger=1&view=chat&presentation=conversation&team=four&childQuestion=1&childTranscript=1")
  try {
    await page.setReducedMotion(true)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('.team-view__task')`); attempt++) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('[aria-label="Expand Team"]').click()`)
    await page.pressKey("Tab", "Tab", 9)
    await page.evaluate(`document.querySelector('.team-overview [data-action="inspect-child"]').focus()`)
    expect(await page.evaluate(`(() => {
      const control = document.activeElement;
      const card = control.closest('.team-overview__child');
      const ink = getComputedStyle(control);
      const button = control.getBoundingClientRect();
      const usage = card.querySelector('.team-view__usage').getBoundingClientRect();
      return {
        inset: button.left - card.getBoundingClientRect().left,
        focusClear: control.matches(':focus-visible') && ink.outlineStyle === 'solid' && button.bottom + parseFloat(ink.outlineWidth) + parseFloat(ink.outlineOffset) < usage.top,
      };
    })()`)).toEqual({ inset: 17, focusClear: true })
    await page.evaluate(`document.querySelector('.team-overview [data-action="inspect-child"]').click()`)
    const result = await page.evaluate(`(()=>{const inspector=document.querySelector('.team-overview__inspector'),box=inspector.getBoundingClientRect();return{children:document.querySelectorAll('.team-overview__child').length,width:box.width,right:box.right,border:getComputedStyle(document.querySelector('.team-overview__master')).borderTopWidth,state:document.querySelector('.team-overview__child .team-view__state').textContent.trim()}})()`)
    expect(result).toEqual({ children: 4, width: 320, right: 1440, border: "0px", state: "running" })
    expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('.team-overview__blocker').length`)).toBe(2)
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('.team-conversation__message')`); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`document.querySelectorAll('.team-conversation__message').length`)).toBeGreaterThan(0)
    expect(await page.evaluate(`document.querySelectorAll('.team-overview__child .team-view__state')[1].textContent.trim()`)).toBe("supervising")
    const before = await page.evaluate("location.href")
    await page.evaluate(`(()=>{const input=document.querySelector('.team-overview [aria-label="Answer subagent question"]');input.value='Proceed with the scoped tests';input.dispatchEvent(new InputEvent('input',{bubbles:true}));document.querySelector('.team-overview .team-answer button[type="submit"]').click();})()`)
    for (let attempt = 0; attempt < 600 && await page.evaluate(`document.querySelectorAll('.team-overview__blocker').length===2`, decodeBoolean); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`document.querySelectorAll('.team-overview__blocker').length`)).toBe(1)
    expect(await page.evaluate("location.href")).toBe(before)
  } finally { await page.close() }
}, 90_000)

test("pending Session decisions dock ahead of a blocked subagent question", async () => {
  const page = await fixture("view=chat&presentation=conversation&team=one&childQuestion=1")
  try {
    for (let attempt = 0; attempt < 600 && !await page.evaluate(`document.querySelector('#pending-requests .request--permission') !== null`); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`document.querySelector('#pending-requests .request--permission .request__header')?.textContent?.trim()`)).toBe("Permission · Shell · 1 of 4")
    expect(await page.evaluate(`document.querySelector('#pending-requests [data-child-question]')`)).toBeNull()
    expect(await page.evaluate(`document.querySelector('.request--permission button:not([disabled])') !== null`)).toBe(true)
  } finally { await page.close() }
}, 90_000)
