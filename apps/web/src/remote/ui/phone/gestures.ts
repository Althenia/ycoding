import { createEffect, on, onCleanup } from "solid-js"
import type { PhoneNavigation } from "./navigation"

type TouchStart = {
  readonly id: number
  readonly pointer?: number
  readonly x: number
  readonly y: number
  readonly sheet?: HTMLElement
  readonly chat?: string
  readonly message?: HTMLElement
  readonly edge: boolean
  readonly started: number
  held: boolean
  claimed: boolean
  moved: boolean
  timer?: number
}

const selected = () => document.getSelection()?.isCollapsed === false
const interactive = "input, textarea, select, a, summary, [contenteditable], [role=slider], [data-native-pan]"

export function bindPhoneGestures(host: HTMLElement, nav: PhoneNavigation) {
  let start: TouchStart | undefined
  let pointer: number | undefined
  let suppress = false
  const clear = () => {
    if (!start) return
    clearTimeout(start.timer)
    start.sheet?.style.removeProperty("translate")
    start = undefined
  }
  const cancel = () => {
    suppress = !!start
    clear()
  }
  const hold = (item: TouchStart) => {
    const row = item.message
    const messageID = row?.dataset.sourceMessage ?? row?.dataset.messageId
    if (start !== item || !row?.isConnected || !messageID || item.moved || item.held || nav.sheet() || selected()) return
    item.held = true
    suppress = true
    row.querySelector<HTMLElement>("[data-message-menu]")?.focus({ preventScroll: true })
    nav.showSheet("message", { sessionID: nav.page().owner, messageID })
  }
  const begin = (event: TouchEvent) => {
    if (event.touches.length !== 1 || event.defaultPrevented || start) return cancel()
    suppress = false
    const point = event.touches[0]
    const target = event.target
    if (!point || !(target instanceof Element) || selected() || target.closest(interactive)) return
    const sheet = target.closest<HTMLElement>(".phone-sheet__head")?.parentElement ?? undefined
    if (nav.sheet() && !sheet || sheet && target.closest("button")) return
    if (target.closest("dialog") && !sheet) return
    const chat = target.closest<HTMLElement>(".phone-chat[data-session-id]")?.dataset.sessionId
    const message = target.closest("button") ? undefined : target.closest<HTMLElement>(".phone-transcript__row[data-source-message]") ?? undefined
    const edge = !sheet && point.clientX < 48 && (nav.visit().stack.length > 1 || nav.visit().tab !== "home")
    if (!sheet && !chat && !message && !edge) return
    const item: TouchStart = {
      id: point.identifier, pointer, x: point.clientX, y: point.clientY, started: event.timeStamp,
      sheet, chat, message, edge, held: false, claimed: false, moved: false,
    }
    start = item
    if (message) item.timer = window.setTimeout(() => hold(item), 540)
  }
  const travel = (event: PointerEvent) => {
    const item = start
    if (!item?.message || item.moved || item.pointer !== event.pointerId) return
    if (Math.abs(event.clientX - item.x) + Math.abs(event.clientY - item.y) < 7) return
    clearTimeout(item.timer)
    item.moved = true
  }
  const move = (event: TouchEvent) => {
    const item = start
    if (!item) return
    const point = event.touches[0]
    if (!point || event.touches.length !== 1 || point.identifier !== item.id || selected()) return cancel()
    const dx = point.clientX - item.x
    const dy = point.clientY - item.y
    if (Math.abs(dx) + Math.abs(dy) < 7 && !item.moved) return
    clearTimeout(item.timer)
    item.moved = true
    if (!item.claimed) {
      if (item.sheet ? dy <= 0 || dy < Math.abs(dx) : Math.abs(dx) < Math.abs(dy) || (dx > 0 ? !item.edge : !item.chat)) {
        if (!item.message) clear()
        return
      }
      item.claimed = true
      suppress = true
    }
    if (event.cancelable) event.preventDefault()
    if (item.sheet && !matchMedia("(prefers-reduced-motion: reduce)").matches && !document.documentElement.matches('[data-motion="off"], [data-animations="off"]')) item.sheet.style.translate = `0 ${Math.max(0, dy)}px`
  }
  const end = (event: TouchEvent) => {
    const item = start
    const point = event.changedTouches[0]
    if (!item) return
    if (!point || point.identifier !== item.id || event.touches.length || selected()) return cancel()
    const dx = point.clientX - item.x
    const dy = point.clientY - item.y
    if (!item.moved && Math.abs(dx) + Math.abs(dy) < 7 && event.timeStamp - item.started >= 540) hold(item)
    clear()
    if (!item.claimed && !item.held && !(item.message && (item.moved || Math.abs(dx) + Math.abs(dy) >= 7))) return
    if (event.cancelable) event.preventDefault()
    if (item.held || !item.claimed) return
    if (item.sheet) {
      if (dy > 64 && item.sheet.isConnected) nav.back()
      return
    }
    if (item.edge && dx > 68 && Math.abs(dy) < 50) nav.back()
    if (item.chat && dx < -50 && Math.abs(dy) < 47) nav.setReveal(item.chat)
  }
  const consume = (event: MouseEvent) => {
    if (suppress && event.detail > 0) {
      event.preventDefault()
      event.stopImmediatePropagation()
      suppress = false
      return
    }
    if (!(event.target instanceof Element)) return
    if (nav.reveal() && !event.target.closest("[data-reveal-remove]")) {
      event.preventDefault()
      event.stopImmediatePropagation()
      nav.setReveal(undefined)
      return
    }
    const trigger = event.target.closest<HTMLElement>("button")
    if (trigger && !trigger.matches(":focus,:disabled") && (trigger.getAttribute("aria-haspopup") === "dialog" || trigger.closest("[data-session-id]"))) trigger.focus({ preventScroll: true })
  }
  const context = (event: MouseEvent) => {
    if (!selected() && start?.message && !start.moved) event.preventDefault()
  }
  const reset = (event: PointerEvent) => {
    if (event.pointerType === "touch") pointer = event.pointerId
    else suppress = false
  }
  const selection = () => { if (selected()) cancel() }
  const hidden = () => { if (document.hidden) cancel() }
  host.addEventListener("touchstart", begin, { passive: true })
  host.addEventListener("pointermove", travel, { passive: true })
  host.addEventListener("touchmove", move, { passive: false })
  host.addEventListener("touchend", end, { passive: false })
  host.addEventListener("touchcancel", cancel)
  host.addEventListener("contextmenu", context)
  host.addEventListener("pointerdown", reset)
  host.addEventListener("click", consume, true)
  document.addEventListener("selectionchange", selection)
  document.addEventListener("visibilitychange", hidden)
  createEffect(on(nav.page, clear, { defer: true }))
  onCleanup(() => {
    clear()
    host.removeEventListener("touchstart", begin)
    host.removeEventListener("pointermove", travel)
    host.removeEventListener("touchmove", move)
    host.removeEventListener("touchend", end)
    host.removeEventListener("touchcancel", cancel)
    host.removeEventListener("contextmenu", context)
    host.removeEventListener("pointerdown", reset)
    host.removeEventListener("click", consume, true)
    document.removeEventListener("selectionchange", selection)
    document.removeEventListener("visibilitychange", hidden)
  })
}
