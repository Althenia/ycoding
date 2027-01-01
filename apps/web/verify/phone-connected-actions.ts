import { strict } from "node:assert"
import { decodeNumber, decodeRecord, decodeString, until, type Page } from "./cdp"

export const nav = `nav[aria-label="Main navigation"]`
export const tabs = ["Home", "Chats", "Runs", "Meet", "Explore"]
export const editor = 'textarea[aria-label="Message YCoding"]'
export const searchBox = 'input[type="search"][aria-label="Search screens"]'
export const screen = `document.querySelector('.phone[data-phone-screen]')?.dataset.phoneScreen`
export const element = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`
export const named = (name: string, parent = "") =>
  `Array.from(document.querySelectorAll(${JSON.stringify(`${parent} :is(button, a, [role=button], [role=switch])`.trim())})).find(node => node.getClientRects().length && !node.closest('[inert],[hidden]') && (node.getAttribute('aria-label') ?? node.innerText).trim() === ${JSON.stringify(name)})`

export async function point(page: Page, control: string) {
  const box = await page.evaluate(
    `(() => {
    const button = ${control}
    if (!button || !button.getClientRects().length) return {reason:'not rendered'}
    if (button.matches(':disabled,[aria-disabled=true]') || button.closest('[inert]')) return {reason:'disabled'}
    button.scrollIntoView({block:'nearest', inline:'nearest', behavior:'instant'})
    const rect = button.getBoundingClientRect()
    const x = rect.x + rect.width / 2, y = rect.y + rect.height / 2
    const hit = document.elementFromPoint(x,y)
    if (!button.contains(hit)) return {reason:'obscured', by:hit?.tagName, x,y}
    return {x,y,width:rect.width,height:rect.height}
  })()`,
    decodeRecord,
  )
  if (box.reason) throw new Error(`Expected an operable ${control}; observed ${JSON.stringify(box)}`)
  return {
    x: decodeNumber(box.x),
    y: decodeNumber(box.y),
    width: decodeNumber(box.width),
    height: decodeNumber(box.height),
  }
}

export async function tap(page: Page, control: string) {
  const target = await point(page, control)
  await page.touch("touchStart", target.x, target.y)
  await page.touch("touchEnd")
}

export async function drag(page: Page, x: number, y: number, dx: number, dy: number, cancel = false) {
  await page.touch("touchStart", x, y)
  for (let step = 1; step <= 6; step++) await page.touch("touchMove", x + (dx * step) / 6, y + (dy * step) / 6)
  await page.touch(cancel ? "touchCancel" : "touchEnd")
  await idle(page)
}

export async function typeText(page: Page, text: string) {
  for (const character of text) {
    const code = character.toUpperCase().charCodeAt(0)
    await page.pressKey(
      character,
      /^[a-z]$/i.test(character) ? `Key${character.toUpperCase()}` : "",
      /^[a-z0-9 ]$/i.test(character) ? code : 0,
      character,
    )
  }
}

export async function idle(page: Page) {
  await page.evaluate(
    `document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))`,
  )
  await until(
    page,
    `document.getAnimations().every(animation => animation.effect?.getComputedTiming().iterations === Infinity || (!animation.pending && animation.playState !== 'running'))`,
  )
}

export async function ready(page: Page, url: string) {
  await page.navigate(url)
  const content = url === `${new URL(url).origin}/remote`
    ? '.phone__page[aria-busy="false"] .phone-workspace__device[data-online="true"]'
    : '.phone__page[aria-busy="false"]'
  await until(
    page,
    `document.readyState === 'complete' && Boolean(${element(`.phone[data-phone-screen] ${content}, .app .top-bar__switcher`)})`,
  )
  await idle(page)
}

export async function current(page: Page, expected: string) {
  await idle(page)
  strict.deepEqual(
    await page.evaluate(`Array.from(document.querySelectorAll('.phone[data-phone-screen]'), n=>n.dataset.phoneScreen)`),
    [expected],
  )
}

export async function tab(page: Page, name: string, expected: string) {
  await tap(page, named(name, nav))
  await current(page, expected)
  strict.deepEqual(
    await page.evaluate(
      `Array.from(document.querySelectorAll('${nav} [aria-current="page"]'), node=>node.innerText.trim())`,
    ),
    [name],
  )
}

export async function openSearch(page: Page) {
  await tap(page, named("Find a screen or component"))
  await current(page, "search")
  strict.equal(await page.evaluate(`document.activeElement === ${element(searchBox)}`), true)
}

export async function openResult(page: Page, id: string, title: string) {
  const button = element(`button[data-destination="${id}"]`)
  strict.equal(await page.evaluate(`${button}?.innerText.trim()`), title)
  await tap(page, button)
  await current(page, id)
}

export async function input(page: Page, selector: string, text: string) {
  await tap(page, element(selector))
  await typeText(page, text)
  strict.equal(await page.evaluate(`${element(selector)}.value`, decodeString), text)
}
