import { afterAll, beforeAll, expect, test } from "bun:test"
import { caseLimit, decodeArray, decodeNumber, decodeRecord, until, type Page } from "./cdp"
import { current, editor, element, idle, input, named, openResult, openSearch, point, ready, tab, tap } from "./phone-connected-actions"
import { events, inspectPhone, startEvidence, tracePhone, waitForDestination, type Evidence } from "./phone-connected-evidence"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"

let run: PhoneRuntime
let evidence: Evidence
let session: string
const reader = element(".phone__scroll")
const body = ".phone__page"

beforeAll(async () => {
  run = await startPhoneRuntime()
  evidence = await startEvidence(run)
  session = await run.create("Connected geometry · หน้าจอโทรศัพท์")
  const page = await run.open()
  try {
    await ready(page, run.url())
    await run.verifyTelemetryOff(page)
  } finally {
    await page.close()
  }
}, 360_000)

afterAll(async () => {
  await run?.close()
}, 180_000)

async function visit(check: (page: Page) => Promise<void>, focus = false) {
  const page = await run.open()
  try {
    await tracePhone(page, true)
    await page.setSafeAreaInsets(9, 12)
    await ready(page, run.url(focus ? session : undefined))
    await until(
      page,
      focus
        ? `Boolean(${named("Activity", body)})`
        : `Boolean(document.querySelector('.phone-workspace__device[data-online=true]'))`,
    )
    await current(page, focus ? "focus" : "home")
    await check(page)
  } finally {
    await page.close()
  }
}

test(
  "Connected phone leaves 30px after the last Explore and search result above the safe tab bar",
  async () => {
    await visit(async (page) => {
      await tab(page, "Explore", "explore")
      const ends = []
      for (const screen of ["explore", "search"]) {
        if (screen === "search") await openSearch(page)
        expect(await page.evaluate(`${reader}.scrollTop`)).toBe(0)
        await page.wheel(195, 400, 0, 10000)
        await until(
          page,
          `${reader}.scrollTop > 0 && ${reader}.scrollTop === ${reader}.scrollHeight - ${reader}.clientHeight`,
        )
        await evidence.state(page, screen, "end")
        ends.push(
          await page.evaluate(`(() => {
        const list = ${reader}, rows = list.querySelectorAll('button[data-destination]')
        const last = rows[rows.length - 1], box = last.getBoundingClientRect()
        return { count:rows.length, last:last.dataset.destination, rect:[box.x,box.y,box.width,box.height],
          gap:list.getBoundingClientRect().bottom-box.bottom, exposed:last.contains(document.elementFromPoint(20,box.bottom-1)) }
      })()`),
        )
        if (screen === "explore") await tab(page, "Explore", "explore")
      }
      const approved = { count: 157, last: "farewell", rect: [18, 682, 354, 48], gap: 30, exposed: true }
      expect(ends).toEqual([approved, approved])
    })
  },
  caseLimit,
)

test(
  "Connected phone centers header, list and example ink without moving icons, touch targets or selection",
  async () => {
    await visit(async (page) => {
      const misses: string[] = []
      const check = async (title: string, labels: Record<string, number>) => {
        const frame = await inspectPhone(page)
        const controls = decodeArray(decodeRecord)(frame.controls)
        const text = decodeArray(decodeRecord)(frame.text)
        const heading = text.filter(row => row.header)
        expect(heading.map(row => row.label)).toEqual([title])
        const centered = (row: Record<string, unknown>, expected: number) => {
          const actual = decodeNumber(row.inkMid)
          if (Math.abs(actual - expected) > 0.51) misses.push(`${title}: ${String(row.label)} at ${actual}, expected ${expected}`)
        }
        centered(heading[0]!, 38)
        for (const [name, center] of Object.entries(labels)) {
          const matched = text.filter(row => row.layer === "content" && row.label === name)
          expect(matched, name).toHaveLength(1)
          const row = matched[0]!
          centered(row, center)
          if (name === "Send guidance") expect([row.x, row.weight]).toEqual([33, "550"])
          if (name === "Waiting for approval") {
            expect(row.control).toBe(-1)
            continue
          }
          const control = decodeRecord(controls[decodeNumber(row.control)])
          expect(decodeNumber(control.y) + decodeNumber(control.height) / 2).toBe(center)
          expect(control.height).toBe(title === "Settings" ? 62 : 48)
          expect([control.x, control.width]).toEqual(title === "Explore" ? [18, 354] : [20, 350])
          expect(control.hit).toBe(true)
          if (title === "Explore" || title === "Settings") {
            const icon = decodeRecord(control.icon)
            expect(decodeNumber(icon.y) + decodeNumber(icon.height) / 2).toBe(center)
          }
        }
      }
      await check("YCoding", {})
      await tab(page, "Explore", "explore")
      await check("Explore", { "Session library": 394 })
      await openResult(page, "settings", "Settings")
      await check("Settings", { Appearance: 147, Workspace: 209, Notifications: 271 })
      await tap(page, named("Back", ".phone__header"))
      await current(page, "explore")
      await openResult(page, "buttons", "Actions & feedback")
      const actions = { "Apply changes": 134, "Waiting for approval": 506, Offline: 599 }
      await check("Actions & feedback", { ...actions, Retry: 692 })
      await tap(page, named("Retry", ".pd-reference"))
      await check("Actions & feedback", { ...actions, Reset: 692 })
      expect(await page.evaluate(`document.querySelector('.pd-reference button:disabled').innerText`)).toBe("Offline")
      await tap(page, named("Back", ".phone__header"))
      await current(page, "explore")
      await openResult(page, "composers", "Composer states")
      await check("Composer states", { "Send guidance": 506, Retry: 599 })
      const draft = 'textarea[aria-label="Editing example"]'
      await input(page, draft, "Held draft")
      await page.evaluate(`${element(draft)}.setSelectionRange(1, 4, 'backward')`)
      const queue = named("Queued · Edit", ".pd-reference")
      expect(await page.evaluate(`${queue}.getAttribute('aria-checked')`)).toBe("true")
      await tap(page, queue)
      const selected = named("Queue next message", ".pd-reference")
      for (const width of [320, 430, 390]) {
        await page.setMobileViewport(width, 844)
        await idle(page)
        expect(await page.evaluate(`${selected}.getAttribute('aria-checked')`)).toBe("false")
        expect(await page.evaluate(`((node) => [node.value, node.selectionStart, node.selectionEnd, node.selectionDirection])(${element(draft)})`)).toEqual(["Held draft", 1, 4, "backward"])
      }
      expect(await page.evaluate(`document.querySelector('.phone__tabs [aria-current="page"]').innerText`)).toBe("Explore")
      expect(misses).toEqual([])
    })
  },
  caseLimit,
)

test(
  "Connected phone centers the Create project fields and keeps the empty native submit row disabled",
  async () => {
    await visit(async (page) => {
      await tab(page, "Explore", "explore")
      await openResult(page, "newproject", "Create project")
      await waitForDestination(page, "newproject")
      const frame = await inspectPhone(page)
      const text = decodeArray(decodeRecord)(frame.text).filter(row => row.layer === "content")
      const controls = decodeArray(decodeRecord)(frame.controls)
      const offsets: string[] = []
      for (const [label, center] of [
        ["One Master session coordinates the work.", 88], ["Name", 160], ["Outcome", 220],
        ["Location", 281], ["Create project", 343], ["Confirm", 343],
      ] as const) {
        const matches = text.filter(row => row.label === label)
        expect(matches, label).toHaveLength(1)
        const row = matches[0]!
        expect(row.lines, label).toBe(1)
        const ink = decodeNumber(row.inkMid)
        if (Math.abs(ink - center) > 0.51) offsets.push(`${label} ink ${ink}, expected ${center}`)
        if (label === "Name" || label === "Outcome") {
          const field = controls.find(item => item.name === (label === "Name" ? "Project name" : label))!
          expect(field.hit).toBe(true)
          expect(decodeNumber(field.height)).toBeGreaterThanOrEqual(44)
          expect(decodeNumber(field.y) + decodeNumber(field.height) / 2).toBe(center)
        }
        if (label !== "Location" && label !== "Create project") continue
        const button = decodeRecord(controls[decodeNumber(row.control)])
        expect(button).toMatchObject({ name: label, x: 20, width: 350, height: 62, hit: true,
          kind: label === "Create project" ? "submit" : "button", disabled: label === "Create project" })
        const mid = decodeNumber(button.y) + 31
        if (mid !== center) offsets.push(`${label} row ${mid}, expected ${center}`)
        if (Math.abs(ink - mid) > 0.51) offsets.push(`${label} ink ${ink}, row ${mid}`)
        const icon = decodeRecord(button.icon)
        expect(decodeNumber(icon.y) + decodeNumber(icon.height) / 2).toBe(mid)
      }
      expect(offsets).toEqual([])
      expect(await page.evaluate(`Array.from(document.querySelectorAll('form[aria-label="Create project"] label.phone-project-field'), label => {
        const {x, y, width, height} = label.getBoundingClientRect()
        return [label.control.getAttribute('aria-label'), x, y, width, height]
      })`)).toEqual([["Project name", 20, 130, 350, 60], ["Outcome", 20, 190, 350, 60]])
      expect(await page.evaluate(`document.querySelectorAll('form[aria-label="Create project"] button:not([type=button])').length`)).toBe(1)
    })
  },
  caseLimit,
)

async function returnFocus(page: Page, screen: string, name: string, title: string) {
  const trigger = named(name, name === "Run details" ? ".phone__header" : body)
  const target = await point(page, trigger)
  const anchor = `(() => {
    const button = ${trigger}, box = button.getBoundingClientRect(), list = ${reader}
    return {radius:getComputedStyle(button).borderRadius, rect:[box.x,box.y-list.getBoundingClientRect().top,box.width,box.height], top:list.scrollTop}
  })()`
  const before = await page.evaluate(anchor, decodeRecord)
  await evidence.state(page, screen, name.replaceAll(" ", "-") + "-before")
  await page.touch("touchStart", target.x, target.y)
  await page.touch("touchEnd")
  await until(
    page,
    `Boolean(document.querySelector('dialog[open][aria-label="${title}"]')?.contains(document.activeElement))`,
  )
  await page.pressEscape()
  await until(page, `!document.querySelector('dialog[open]') && document.activeElement === ${trigger}`)
  await current(page, screen)
  await evidence.state(page, screen, name.replaceAll(" ", "-"))
  expect(
    await page.evaluate(
      `document.activeElement.matches(':focus-visible') && getComputedStyle(document.activeElement).outlineStyle === 'solid' && getComputedStyle(document.activeElement).outlineWidth === '2px'`,
    ),
  ).toBe(true)
  if (name === "Switch workspace") {
    const png = await page.screenshot()
    const ink = await page.evaluate(`(async () => {
      const image = await createImageBitmap(new Blob([Uint8Array.fromBase64('${png}')], {type:'image/png'}))
      const canvas = new OffscreenCanvas(image.width,image.height), ctx = canvas.getContext('2d')
      ctx.drawImage(image,0,0)
      image.close()
      const box = document.activeElement.getBoundingClientRect(), scale = canvas.width / innerWidth
      const x = box.x + box.width / 2, y = box.y + box.height / 2
      return [[box.left,y,1,0],[box.right,y,-1,0],[x,box.top,0,1],[x,box.bottom,0,-1]].map(([left,top,dx,dy])=>{
        const edge = Array.from({length:6*scale},(_,index)=>(index+.5)/scale-3)
        return edge.filter(d => {
          const [r,g,b,a] = ctx.getImageData(Math.floor((left+d*dx)*scale),Math.floor((top+d*dy)*scale),1,1).data
          return r===115 && g===227 && b===189 && a===255
        }).length / scale
      })
    })()`)
    expect(ink).toEqual([2, 2, 2, 2])
  }
  const after = await page.evaluate(anchor, decodeRecord)
  expect([after.rect, after.top]).toEqual([before.rect, before.top])
  return [name, before.radius, after.radius]
}

test(
  "Connected phone restores keyboard focus without changing the corners or moving the opener",
  async () => {
    const changes: unknown[] = []
    await visit(async (page) => {
      changes.push(await returnFocus(page, "home", "Switch workspace", "Switch workspace"))
      await tab(page, "Meet", "meet")
      changes.push(await returnFocus(page, "meet", "Choose audio source", "Audio source"))
    })
    await run.api("session.shell", session, {
      id: `msg_${crypto.randomUUID().replaceAll("-", "")}`,
      command: "printf geometry",
    })
    await visit(async (page) => {
      changes.push(await returnFocus(page, "focus", "Activity", "Completed steps"))
      changes.push(await returnFocus(page, "focus", "Run details", "Run details"))
      expect(await page.evaluate(`new URLSearchParams(location.search).get('session_id')`)).toBe(session)
    }, true)
    expect(changes).toEqual([
      ["Switch workspace", "23px", "23px"],
      ["Choose audio source", "17px", "17px"],
      ["Activity", "14px", "14px"],
      ["Run details", "0px", "0px"],
    ])
  },
  caseLimit,
)

test(
  "Connected phone jump controls never cover the reader or composer and keep the focused draft through resize",
  async () => {
    const id = await run.create("Jump controls")
    const line = "1. Inspect the file before applying changes. · ตรวจสอบก่อนแก้ไข"
    await run.api("session.shell", id, {
      id: `msg_${crypto.randomUUID().replaceAll("-", "")}`,
      command: `printf '%s\\n' '${line.repeat(14)}'`,
    })
    const page = await run.open()
    try {
      await tracePhone(page)
      await ready(page, run.url(id))
      const top = named("Jump to top", ".phone-latest")
      const latest = named("Jump to latest", ".phone-latest")
      const draft = "Hold this draft"
      await until(page, `Boolean(${named("Activity", body)})`)
      await input(page, editor, draft)
      await page.evaluate(`${element(editor)}.setSelectionRange(2,8,'backward')`)
      const inspect = async (target: string) => {
        await until(page, `Boolean(${target})`)
        await idle(page)
        const button = await point(page, target)
        const box = await page.evaluate(`(() => {
          const pane = ${reader}, field = ${element(editor)}
          return { reader:pane.getBoundingClientRect().bottom, field:field.getBoundingClientRect().top,
            top:pane.scrollTop, remaining:pane.scrollHeight - pane.clientHeight - pane.scrollTop,
            draft:field.value, selection:[field.selectionStart, field.selectionEnd, field.selectionDirection] }
        })()`, decodeRecord)
        expect(button.height).toBeGreaterThanOrEqual(44)
        expect(button.width).toBeGreaterThanOrEqual(44)
        expect(button.y - button.height / 2).toBeGreaterThanOrEqual(decodeNumber(box.reader))
        expect(button.y + button.height / 2).toBeLessThanOrEqual(decodeNumber(box.field))
        expect(box.draft).toBe(draft)
        return box
      }
      await page.setMobileViewport(390, 568)
      const bottom = await inspect(top)
      expect(bottom.selection).toEqual([2, 8, "backward"])
      expect(await page.evaluate(`document.activeElement === ${element(editor)}`)).toBe(true)
      expect(Math.abs(decodeNumber(bottom.remaining))).toBeLessThanOrEqual(1)
      await tap(page, top)
      await until(page, `${reader}.scrollTop <= 1`)
      expect(decodeNumber((await inspect(latest)).top)).toBeLessThanOrEqual(1)
      await page.setMobileViewport(320, 568)
      expect(decodeNumber((await inspect(latest)).top)).toBeLessThanOrEqual(1)
      await evidence.state(page, "focus", "jump-to-latest")
      await tap(page, latest)
      expect(Math.abs(decodeNumber((await inspect(top)).remaining))).toBeLessThanOrEqual(1)
    } finally {
      await page.close()
    }
  },
  caseLimit,
)

async function section(page: Page, label: string) {
  const action = named(label, ".phone-section")
  await point(page, action)
  return page.evaluate(
    `(() => {
    const button = ${action}, box = button.getBoundingClientRect(), text = document.createRange()
    text.selectNodeContents(button)
    const heading = button.parentElement.querySelector('h2'), title = heading.getBoundingClientRect()
    return { label:button.innerText.trim(), width:box.width, height:box.height, inset:innerWidth-box.right,
      labelInset:innerWidth-box.right+parseFloat(getComputedStyle(button).paddingInlineEnd),
      aligned:text.getBoundingClientRect().right<=innerWidth-20 && text.getBoundingClientRect().left>=box.left,
      separate:title.right<=box.left && heading.scrollWidth<=heading.clientWidth,
      inside:button.scrollWidth<=button.clientWidth && title.left>=20 && ${reader}.scrollWidth===${reader}.clientWidth,
      leftHit:button.contains(document.elementFromPoint(innerWidth-106,box.top+22)), y:box.top+22 }
  })()`,
    decodeRecord,
  )
}

test(
  "Connected phone section actions keep the 20px text gutter and respond across the 94 by 44 target",
  async () => {
    await visit(async (page) => {
      for (const [label, screen, next] of [
        ["All runs", "home", "team"],
        ["See all", "home", "sessions"],
        ["View all", "meet", "recaps"],
      ] as const) {
        if (label === "See all") await tab(page, "Home", "home")
        if (label === "View all") await tab(page, "Meet", "meet")
        const box = await section(page, label)
        await evidence.state(page, screen, label.replaceAll(" ", "-"))
        expect(box).toMatchObject({
          label,
          width: 94,
          height: 44,
          inset: 14,
          labelInset: 20,
          aligned: true,
          separate: true,
          inside: true,
          leftHit: true,
        })
        const cursor = (await events(page)).length
        await page.touch("touchStart", 284, decodeNumber(box.y))
        await page.touch("touchEnd")
        await current(page, next)
        expect(
          (await events(page))
            .slice(cursor)
            .filter((e) => e.action === "click")
            .map((e) => e.label),
        ).toEqual([label])
      }
    })
  },
  caseLimit,
)

test(
  "Connected phone keeps section names readable with larger text in light mode and yields to wide Remote",
  async () => {
    await visit(async (page) => {
      await page.setMobileViewport(320, 568)
      await page.setColorScheme("light")
      await page.setReducedMotion(true)
      await until(
        page,
        `document.documentElement.dataset.theme==='light' && innerWidth===320 && matchMedia('(prefers-reduced-motion: reduce)').matches`,
      )
      await tab(page, "Explore", "explore")
      await openResult(page, "setappearance", "Appearance")
      const size = element('select[aria-label="Text size"]')
      await until(page, `Boolean(${size})`)
      await page.evaluate(
        `(() => {const node=${size}; node.value='Large'; node.dispatchEvent(new Event('change',{bubbles:true}))})()`,
      )
      await until(page, `document.documentElement.dataset.textSize==='Large'`)
      await tab(page, "Home", "home")
      for (const label of ["All runs", "See all", "View all"]) {
        if (label === "View all") await tab(page, "Meet", "meet")
        const box = await section(page, label)
        expect(box).toMatchObject({
          label,
          inset: 14,
          labelInset: 20,
          aligned: true,
          separate: true,
          inside: true,
          leftHit: true,
        })
        expect(decodeNumber(box.width)).toBeGreaterThanOrEqual(94)
        expect(decodeNumber(box.height)).toBeGreaterThanOrEqual(44)
      }
      await evidence.state(page, "meet", "large")
      await page.setMobileViewport(768, 600)
      await until(page, `Boolean(document.querySelector('.top-bar__switcher')) && !document.querySelector('.phone')`)
      expect(await page.evaluate(`document.querySelectorAll('.top-bar__switcher').length`)).toBe(1)
    })
  },
  caseLimit,
)
