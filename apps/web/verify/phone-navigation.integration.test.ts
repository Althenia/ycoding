import { expect, test } from "bun:test"
import { caseLimit, decodeNumber, decodeRecord, until, type Page } from "./cdp"
import { startPhoneRuntime } from "./phone-connected-runtime"

const roots = ["Home", "Chats", "Runs", "Meet", "Explore"]
const nav = 'nav[aria-label="Main navigation"]'
const field = 'textarea[aria-label="Message YCoding"]'
const screen = (id: string) => `Boolean(document.querySelector('.phone[data-phone-screen="${id}"]'))`
const action = (name: string) => `[...document.querySelectorAll('button')].find(node => node.checkVisibility() && !node.disabled && !node.closest('[inert]') && (node.getAttribute('aria-label') || node.textContent.trim()) === ${JSON.stringify(name)})`
const position = `document.querySelector('.phone__scroll').scrollTop`
const dialog = `document.querySelector('dialog[open]')`
const draft = `document.querySelector('${field}')`

async function steady(page: Page) {
  await until(page, "document.getAnimations().every(item => item.effect?.getComputedTiming().iterations === Infinity || (!item.pending && item.playState !== 'running'))")
}

async function center(page: Page, control: string) {
  await until(page, `Boolean(${control})`)
  await steady(page)
  const point = await page.evaluate(`(() => {
    const target = ${control}
    target.scrollIntoView({ block: 'nearest', behavior: 'instant' })
    const rect = target.getBoundingClientRect()
    const x = rect.x + rect.width / 2, y = rect.y + rect.height / 2
    if (!target.contains(document.elementFromPoint(x, y))) throw Error('Target covered: ' + target.getAttribute('aria-label'))
    return { x, y, width: rect.width, height: rect.height }
  })()`, decodeRecord)
  expect(decodeNumber(point.width)).toBeGreaterThanOrEqual(44)
  expect(decodeNumber(point.height)).toBeGreaterThanOrEqual(44)
  return { x: decodeNumber(point.x), y: decodeNumber(point.y) }
}

async function tap(page: Page, name: string) {
  const point = await center(page, action(name))
  await page.touch("touchStart", point.x, point.y)
  await page.touch("touchEnd")
}

async function drag(page: Page, x: number, y: number, dx: number, dy: number, cancel = false) {
  await steady(page)
  await page.touch("touchStart", x, y)
  for (const step of [0.25, 0.5, 0.75, 1]) await page.touch("touchMove", x + dx * step, y + dy * step)
  await page.touch(cancel ? "touchCancel" : "touchEnd")
  await page.evaluate("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))")
}

async function type(page: Page, selector: string, text: string) {
  await until(page, `Boolean(document.querySelector('${selector}'))`)
  await page.evaluate(`(() => {
    const field = document.querySelector('${selector}')
    field.focus()
    field.value = ${JSON.stringify(text)}
    field.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText' }))
  })()`)
}

test("phone navigation: one live shell, five roots and a bounded Explore history with native return", async () => {
  const runtime = await startPhoneRuntime()
  try {
    const id = await runtime.create("Navigate on the phone")
    const page = await runtime.open(390, 844)
    try {
      await page.setSafeAreaInsets(9, 12)
      await page.navigate(runtime.url())
      await until(page, `document.body.innerText.includes('Navigate on the phone') || Boolean(document.querySelector('.app .top-bar'))`)
      expect(await page.evaluate(`[...document.querySelectorAll('${nav} button')].map(button => button.textContent.trim())`)).toEqual(roots)
      await until(page, screen("home"))
      await steady(page)
      expect(await page.evaluate(`document.querySelector('.phone__page')?.getAttribute('aria-busy')`)).toBe("false")
      await runtime.verifyTelemetryOff(page)
      expect(await page.evaluate(`(() => {
        const bounds = selector => document.querySelector(selector).getBoundingClientRect()
        const workspace = bounds('button[aria-label="Switch workspace"]'), bar = bounds('${nav} button')
        return { header: bounds('.phone__header').height, bar: [bar.top, bar.width, bar.height],
          workspace: [workspace.left, workspace.top, workspace.width, workspace.height],
          owners: document.querySelectorAll('.phone').length,
          desktops: document.querySelectorAll('.workspace__rail, .top-bar, .workspace__main, .atelier-tabs').length }
      })()`)).toEqual({ header: 67, bar: [760, 78, 72], workspace: [20, 77, 350, 157], owners: 1, desktops: 0 })
      const palette = `[getComputedStyle(document.querySelector('.phone')).backgroundColor, document.querySelector('meta[name="theme-color"]').content,
        ...[...document.querySelectorAll('nav[aria-label="Main navigation"] button')].map(button => getComputedStyle(button).color)]`
      expect(await page.evaluate(palette)).toEqual(["rgb(13, 14, 19)", "#0d0e13", "rgb(115, 227, 189)", ...Array(4).fill("rgb(152, 153, 172)")])
      await page.setColorScheme("light")
      await until(page, `document.documentElement.dataset.theme === 'light'`)
      expect(await page.evaluate(palette)).toEqual(["rgb(243, 243, 249)", "#f3f3f9", "rgb(6, 97, 74)", ...Array(4).fill("rgb(90, 93, 114)")])
      expect(await page.evaluate(`[...document.querySelectorAll('${nav} button:not([aria-current])')].map(button => [
        getComputedStyle(button.querySelector('svg')).stroke, getComputedStyle(button.querySelector('.phone-ink')).color
      ])`)).toEqual(Array(4).fill(["rgb(90, 93, 114)", "rgb(90, 93, 114)"]))
      await page.setColorScheme("dark")
      await until(page, `document.documentElement.dataset.theme === 'dark'`)
      expect(await page.evaluate(`[document.querySelector('.phone-button'), document.querySelector('.phone-chat button')].map(node => node.getBoundingClientRect().height)`)).toEqual([50, 72])
      await tap(page, "Explore")
      await until(page, screen("explore"))
      await steady(page)
      expect(await page.evaluate(`new Set([...document.querySelectorAll('.phone__scroll button[data-destination]')].map(button => button.dataset.destination)).size`)).toBe(157)
      expect(await page.evaluate(`[...document.querySelectorAll('.phone__scroll .phone-search, button[data-destination]')].map(button => {
        const r = button.getBoundingClientRect()
        return [r.left, r.width, r.height]
      })`)).toEqual([[20, 350, 46], ...Array(157).fill([18, 354, 48])])
      await page.evaluate(`${position}=1060`)
      await until(page, `${position}===1060`)
      await tap(page, "Chats")
      await until(page, `Boolean(document.querySelector('.phone [data-session-id="${id}"]'))`)
      expect(await page.evaluate(`document.querySelector('.phone__page .phone-row').getBoundingClientRect().height`)).toBe(62)
      await tap(page, "Explore")
      await until(page, `${screen("explore")} && Math.abs(${position}-1060)<=1`)
      await tap(page, "Find screens")
      await until(page, screen("search"))
      const search = 'input[aria-label="Search screens"]'
      await type(page, search, "xyzzynodestination")
      await until(page, `document.body.innerText.includes('No matching screens')`)
      for (const [title, id, tab] of [["Pending prompts", "pending", "Chats"], ["Running tasks", "tasks", "Runs"], ["Audio source", "source", "Meet"], ["Board", "board", "Explore"]] as const) {
        await type(page, search, title)
        await tap(page, title)
        await until(page, screen(id))
        expect(await page.evaluate(`document.querySelector('${nav} [aria-current="page"]').textContent`)).toBe(tab)
        await tap(page, "Back")
        await until(page, `${screen("search")} && document.querySelector('${search}').value===${JSON.stringify(title)}`)
        expect(await page.evaluate(`document.querySelector('${nav} [aria-current="page"]').textContent`)).toBe("Explore")
      }
      await type(page, search, "Quota")
      await tap(page, "Provider quotas")
      await until(page, screen("quota"))
      await page.evaluate("history.back()")
      await until(page, `${screen("search")} && document.querySelector('${search}').value==='Quota'`)
      await page.pressEscape()
      await until(page, `${screen("explore")} && Math.abs(${position}-1060)<=1`)
      await page.evaluate("history.forward()")
      await until(page, `${screen("search")} && document.querySelector('${search}').value==='Quota'`)
      await page.evaluate("history.forward()")
      await until(page, screen("quota"))
      await tap(page, "Back")
      await until(page, screen("search"))
      await page.evaluate("history.back()")
      await until(page, `${screen("explore")} && Math.abs(${position}-1060)<=1`)
      expect(await runtime.absent(id)).toBe(false)
    } finally {
      await page.close()
    }
  } finally {
    await runtime.close()
  }
}, caseLimit)

test("phone navigation: a filtered chat list and its selected row survive opening a chat and closing a sheet", async () => {
  const runtime = await startPhoneRuntime()
  try {
    const first = await runtime.create("Keep my filtered chat")
    const other = await runtime.create("Separate result")
    const page = await runtime.open()
    try {
      await page.navigate(runtime.url())
      await tap(page, "Chats")
      const chosen = `document.querySelector('[data-session-id="${first}"] button')`
      const sibling = `document.querySelector('[data-session-id="${other}"] button')`
      await until(page, `Boolean(${chosen} && ${sibling})`)
      await tap(page, "Find a session")
      const search = 'input[aria-label="Find a session"]'
      await type(page, search, "filtered")
      await until(page, `${chosen}?.disabled === false && !${sibling}`)
      await tap(page, "Keep my filtered chat")
      await until(page, `${screen("focus")} && !!${draft}`)
      await tap(page, "More")
      await tap(page, "Close Session actions")
      await until(page, `!${dialog} && document.activeElement===${action("More")}`)
      await page.evaluate("history.back()")
      await until(page, `${screen("sessions")} && ${chosen}?.disabled === false && !${sibling}`)
      expect(await page.evaluate(`document.querySelector('${search}')?.value`)).toBe("filtered")
      expect(await page.evaluate(`document.activeElement===${chosen}`)).toBe(true)
      await tap(page, "Clear filters")
      await until(page, `Boolean(${chosen} && ${sibling})`)
      expect(await runtime.api("session.pending.list", first)).toEqual([])
    } finally {
      await page.close()
    }
  } finally {
    await runtime.close()
  }
}, caseLimit)

test("phone navigation: unconfirmed sign-out allows an account check, then a guest sees no private route content", async () => {
  const runtime = await startPhoneRuntime()
  try {
    const name = "Private chat on one machine"
    const id = await runtime.create(name)
    const page = await runtime.open()
    try {
      await page.navigate(runtime.url())
      const listed = `document.body.innerText.includes(${JSON.stringify(name)})`
      await until(page, listed)
      await tap(page, "Account")
      const confirm = async () => {
        await tap(page, "Sign out")
        await until(page, `Boolean(${action("Cancel")})`)
        expect(await page.evaluate(`({
          modal: ${dialog}?.matches(':modal'), name: ${dialog}?.getAttribute('aria-label'),
          consent: document.querySelectorAll('.phone .telemetry-consent').length,
          inert: document.querySelector('.phone__scroll').inert,
          focused: document.activeElement===${action("Cancel")},
          described: document.getElementById(${dialog}?.getAttribute('aria-describedby'))?.innerText
        })`)).toEqual({modal:true, name:"Sign out of this browser?", consent:0, inert:true, focused:true,
          described:"This browser will disconnect. Enrolled machines and their Sessions keep running."})
      }
      expect(await page.evaluate(`document.querySelectorAll('.phone .telemetry-consent').length`)).toBe(0)
      await confirm()
      for (const [reverse, label] of [[false, "Sign out"], [false, "Close Sign out of this browser?"], [true, "Sign out"], [true, "Cancel"]] as const) {
        await page.pressKey("Tab", "Tab", 9, undefined, reverse ? 8 : 0)
        expect(await page.evaluate(`document.activeElement===${action(label)}`)).toBe(true)
      }
      await tap(page, "Cancel")
      await until(page, `!${dialog} && document.activeElement===${action("Sign out")}`)
      expect(await page.evaluate(screen("account"))).toBe(true)
      await confirm()
      await page.pressEscape()
      await until(page, `!${dialog} && document.activeElement===${action("Sign out")}`)
      await confirm()
      const before = await center(page, action("Sign out"))
      await page.setOffline(true)
      try {
        await until(page, `!navigator.onLine && !document.querySelector('.phone .telemetry-consent')`)
        expect(await center(page, action("Sign out"))).toEqual(before)
        await tap(page, "Sign out")
        await until(page, `${screen("home")} && Boolean(${action("Retry account")})`)
        expect(await page.evaluate(`document.body.innerText`)).toContain("Sign-out was not confirmed")
        expect(await page.evaluate(listed)).toBe(false)
      } finally {
        await page.setOffline(false)
      }
      await tap(page, "Retry account")
      await until(page, listed)
      await tap(page, "Account")
      await tap(page, "Sign out")
      await until(page, `Boolean(${action("Cancel")})`)
      await tap(page, "Sign out")
      await until(page, screen("signin"))
      await page.navigate(`${runtime.url(id)}#phone/context`)
      await until(page, `${screen("signin")} && Boolean(${action("Device code")})`)
      await tap(page, "Device code")
      await until(page, screen("code"))
      await tap(page, "Back to sign in")
      await until(page, screen("signin"))
      expect(await page.evaluate(`({chat:${listed}, editor:!!${draft}, tabs:!!document.querySelector('${nav}'), url:location.href})`)).toEqual({chat:false, editor:false, tabs:false, url:`${runtime.url(id)}#phone/context`})
      expect(await runtime.absent(id)).toBe(false)
    } finally {
      await page.close()
    }
  } finally {
    await runtime.close()
  }
}, caseLimit)

test("phone navigation: edge, sheet and chat gestures use strict thresholds, never a destructive shortcut", async () => {
  const runtime = await startPhoneRuntime()
  try {
    const id = await runtime.create("Swipe without removal")
    const page = await runtime.open(390, 844)
    try {
      await page.setReducedMotion(true)
      await page.navigate(runtime.url(id))
      await until(page, `document.body.innerText.includes('Swipe without removal')`)
      expect(await page.evaluate(screen("focus"))).toBe(true)
      expect(await page.evaluate(`[...document.querySelectorAll('.phone__header button')].map(button => {
        const r = button.getBoundingClientRect()
        return [r.x, r.y, r.width, r.height]
      })`)).toEqual([[0, 3, 54, 52], [56, 4, 278, 50], [336, 4, 54, 50]])
      expect(await page.evaluate(`document.querySelector('.phone__heading strong').textContent`)).toBe("Swipe without removal")
      await tap(page, "More")
      await until(page, `${dialog}?.getAttribute('aria-label')==='Session actions'`)
      expect(await page.evaluate(`(() => {
        const sheet = ${dialog}.querySelector('.overlay__surface').getBoundingClientRect()
        const close = ${action("Close Session actions")}
        const hit = close.getBoundingClientRect(), glyph = close.querySelector('svg').getBoundingClientRect()
        return { target: [sheet.right - hit.left, hit.top - sheet.top, hit.width, hit.height],
          icon: [glyph.left - hit.left, glyph.top - hit.top, glyph.width, glyph.height],
          operable: close.contains(document.elementFromPoint(hit.left + 2, hit.top + hit.height / 2)) }
      })()`)).toEqual({ target: [57, 20, 48, 48], icon: [14, 14, 20, 20], operable: true })
      const grip = await page.evaluate(`${dialog}.querySelector('.overlay__surface').getBoundingClientRect().top + 12`, decodeNumber)
      for (const [dy, cancel] of [[64, false], [85, true]] as const) {
        await drag(page, 195, grip, 0, dy, cancel)
        expect(await page.evaluate(`Boolean(${dialog})`)).toBe(true)
      }
      await drag(page, 195, grip, 0, 65)
      await until(page, `!${dialog} && document.activeElement===${action("More")}`)
      await tap(page, "More")
      await tap(page, "Delete permanently")
      await until(page, screen("delete"))
      expect(await page.evaluate(`document.activeElement===${action("Cancel")}`)).toBe(true)
      await steady(page)
      expect(await page.evaluate(`!${dialog} && document.activeElement===${action("Cancel")}`)).toBe(true)
      for (const [x, dx, dy, cancel] of [[47, 68, 0, false], [48, 69, 0, false], [47, 69, 50, false], [47, 69, 1, true]] as const) {
        await drag(page, x, 365, dx, dy, cancel)
        expect(await page.evaluate(screen("delete"))).toBe(true)
      }
      await drag(page, 47, 365, 69, 49)
      await until(page, screen("focus"))
      expect(await runtime.absent(id)).toBe(false)
      await tap(page, "Back")
      await until(page, screen("sessions"))
      const row = await center(page, `document.querySelector('.phone [data-session-id="${id}"] button')`)
      for (const [dx, dy, cancel] of [[-50, 0, false], [-51, 47, false], [-51, 0, true]] as const) {
        await drag(page, row.x, row.y, dx, dy, cancel)
        expect(await page.evaluate(`Boolean(${action("Remove")})`)).toBe(false)
        expect(await page.evaluate(screen("sessions"))).toBe(true)
      }
      await drag(page, row.x, row.y, -51, 46)
      await until(page, `Boolean(${action("Remove")})`)
      expect(await page.evaluate(`(() => { const r = ${action("Remove")}.getBoundingClientRect(); return [r.x, r.width, r.height] })()`)).toEqual([276, 94, 72])
      expect(await runtime.absent(id)).toBe(false)
      await tap(page, "Remove")
      await until(page, `${screen("delete")} && document.body.innerText.includes('Swipe without removal')`)
      expect(await page.evaluate(`document.activeElement===${action("Cancel")}`)).toBe(true)
      await tap(page, "Cancel")
      await until(page, screen("sessions"))
      expect(await runtime.absent(id)).toBe(false)
    } finally {
      await page.close()
    }
  } finally {
    await runtime.close()
  }
}, caseLimit)

test("phone navigation: composing, selection and a scoped draft survive keyboard and mode changes without a send", async () => {
  const runtime = await startPhoneRuntime()
  try {
    const first = await runtime.create("Preserve this draft")
    const second = await runtime.create("Independent draft")
    const page = await runtime.open(390, 844)
    try {
      await page.navigate(runtime.url(first))
      await until(page, `document.body.innerText.includes('Preserve this draft')`)
      expect(await page.evaluate(`Boolean(${draft}) && !document.querySelector('${nav}')`)).toBe(true)
      const text = "keep 🫧 สวัสดี\nsecond line"
      await type(page, field, text)
      await page.evaluate(`(() => {
        const editor = ${draft}
        editor.setSelectionRange(0,4,'forward')
        editor.dispatchEvent(new KeyboardEvent('keydown', { key:'Enter', code:'Enter', bubbles:true, isComposing:true }))
      })()`)
      for (const [width, height, coarse, phone] of [[767, 844, false, true], [768, 844, false, false], [844, 599, false, false], [844, 599, true, true], [844, 600, true, false], [390, 844, true, true]] as const) {
        await page.setCoarsePointer(coarse)
        await page.setViewport(width, height)
        const selector = phone ? field : ".composer-resident textarea"
        await until(page, `Boolean(document.querySelector('${selector}'))`)
        await steady(page)
        expect(await page.evaluate(`(() => {
          const field = document.querySelector('${selector}')
          return { value: field.value, selection: [field.selectionStart,field.selectionEnd],
            phone: !!document.querySelector('.phone'), wide: !!document.querySelector('.top-bar'),
            fits: document.documentElement.scrollWidth <= innerWidth }
        })()`)).toEqual({ value: text, selection: [0, 4], phone, wide: !phone, fits: true })
      }
      await tap(page, "Back")
      await tap(page, "Independent draft")
      await until(page, `${screen("focus")} && location.search.includes(${JSON.stringify(second)})`)
      expect(await page.evaluate(`${draft}.value`)).toBe("")
      await tap(page, "Back")
      await tap(page, "Preserve this draft")
      await until(page, `${screen("focus")} && ${draft}?.value===${JSON.stringify(text)}`)
      expect(decodeRecord(await runtime.api("session.get", first))).toMatchObject({ id: first, title: "Preserve this draft" })
      expect(await page.evaluate(`document.querySelectorAll('.phone [data-message-id]').length`)).toBe(0)
    } finally {
      await page.close()
    }
  } finally {
    await runtime.close()
  }
}, caseLimit)

test("phone navigation: create one fork, name and open its exact identity, preserve the original and previous fork", async () => {
  const runtime = await startPhoneRuntime()
  try {
    const source = await runtime.create("Retain this conversation")
    const previous = decodeRecord(await runtime.api("session.fork", source, {})).id
    if (typeof previous !== "string" || previous === source) throw new Error("The first fork was not independent")
    await runtime.api("session.rename", previous, { title: "Existing fork" })
    const page = await runtime.open(390, 844)
    try {
      await page.navigate(runtime.url(source))
      await until(page, `document.body.innerText.includes('Retain this conversation')`)
      expect(await page.evaluate(screen("focus"))).toBe(true)
      await tap(page, "More")
      await tap(page, "Fork from a message")
      await tap(page, "Latest reply")
      await until(page, screen("newfork"))
      expect(await page.evaluate(`Boolean(${action("Keep file context")})`)).toBe(false)
      const selector = 'input[aria-label="Fork title"]'
      await type(page, selector, "  ")
      expect(await page.evaluate(`Boolean(${action("Create fork")})`)).toBe(false)
      await type(page, selector, "ทดสอบ Copy")
      await until(page, `Boolean(${action("Create fork")})`)
      await page.evaluate(`(() => { const button = ${action("Create fork")}; button.click(); button.click() })()`)
      await until(page, `${screen("focus")} && document.querySelector('.phone__header').textContent.includes('ทดสอบ Copy')`)
      const id = await page.evaluate(`new URLSearchParams(location.search).get('session_id')`)
      if (typeof id !== "string" || id === previous || id === source) throw new Error("The new fork was not selected")
      const verify = async () => {
        const opened = decodeRecord(await runtime.api("session.get", id))
        expect(opened).toMatchObject({ id, title: "ทดสอบ Copy", fork: { sessionID: source } })
        expect(opened.parentID).toBeUndefined()
        expect(decodeRecord(await runtime.api("session.get", source))).toMatchObject({ id: source, title: "Retain this conversation" })
        expect(decodeRecord(await runtime.api("session.get", previous))).toMatchObject({ id: previous, title: "Existing fork", fork: { sessionID: source } })
      }
      await verify()
      await tap(page, "Back")
      await until(page, `${screen("focus")} && location.search.includes(${JSON.stringify(source)})`)
      await tap(page, "Back")
      await until(page, `${screen("sessions")} && document.querySelector('.phone [data-session-id="${id}"]')`)
      const ids = await page.evaluate(`[...document.querySelectorAll('.phone [data-session-id]')].map(row => row.dataset.sessionId).sort()`)
      expect(ids).toEqual([source, previous, id].sort())
      await tap(page, "ทดสอบ Copy")
      await until(page, `${screen("focus")} && location.search.includes(${JSON.stringify(id)})`)
      await verify()
    } finally {
      await page.close()
    }
  } finally {
    await runtime.close()
  }
}, caseLimit)

test("phone navigation: a message hold opens one sheet on the right message without admitting a follow-up", async () => {
  const runtime = await startPhoneRuntime()
  try {
    const id = await runtime.create("Check one held message")
    const messages = ["First queued prompt", "Second queued prompt"].map(text => ({ id: `msg_${crypto.randomUUID().replaceAll("-", "")}`, text, delivery: "queue", resume: false }))
    for (const message of messages) await runtime.api("session.prompt", id, message)
    const before = await runtime.api("session.pending.list", id)
    const page = await runtime.open(390, 844)
    try {
      await page.navigate(runtime.url(id))
      const row = `document.querySelector('[data-message-id="${messages[0]!.id}"]')`
      await until(page, `Boolean(${row})`)
      await type(page, field, "Preserve the next prompt")
      const bubble = `${row}.querySelector('.phone-prompt__bubble')`
      await center(page, bubble)
      const point = await page.evaluate(`(() => {
        const target = ${bubble}, rect = target.getBoundingClientRect()
        const x = Math.round(rect.left + 16), y = Math.round(rect.top + 6)
        if (document.elementFromPoint(x,y) !== target || document.elementFromPoint(x+7,y) !== target) throw Error('No exposed hold area on the chosen prompt')
        return {x,y}
      })()`, value => ({ x: decodeNumber(decodeRecord(value).x), y: decodeNumber(decodeRecord(value).y) }))
      const hold = async (travel: number, cancel: boolean) => {
        await page.touch("touchStart", point.x, point.y)
        await page.touch("touchMove", point.x + travel, point.y)
        if (cancel) await page.touch("touchCancel")
        await page.evaluate("new Promise(resolve=>setTimeout(()=>resolve(true),590))")
        if (!cancel) await page.touch("touchEnd")
        await steady(page)
      }
      await hold(7, false)
      expect(await page.evaluate(`Boolean(${dialog})`)).toBe(false)
      await hold(0, true)
      expect(await page.evaluate(`Boolean(${dialog})`)).toBe(false)
      await hold(6, false)
      await until(page, `${dialog}?.getAttribute('aria-label')==='Message actions'`)
      expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`)).toBe(1)
      expect(await page.evaluate(`${dialog}.innerText`)).toContain(messages[0]!.text)
      expect(await page.evaluate(`${dialog}.innerText`)).not.toContain(messages[1]!.text)
      await page.pressEscape()
      await until(page, `!${dialog} && ${row}.contains(document.activeElement)`)
      expect(await page.evaluate(`${draft}.value`)).toBe("Preserve the next prompt")
      expect(await runtime.api("session.pending.list", id)).toEqual(before)
    } finally {
      await page.close()
    }
  } finally {
    await runtime.close()
  }
}, caseLimit)
