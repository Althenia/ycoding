import { isValidScreenNumber } from "../screen-index-model"

export function parseScreenDetail(event: Event): number | undefined {
  if (!(event instanceof CustomEvent)) return undefined
  const detail: unknown = event.detail
  return isValidScreenNumber(detail) ? detail : undefined
}

export function onScreenEvent(handler: (screen: number, event: Event) => void): () => void {
  if (typeof window === "undefined" || typeof window.addEventListener !== "function" || typeof window.removeEventListener !== "function") {
    return () => undefined
  }
  const target = window
  const listener = (event: Event) => {
    const screen = parseScreenDetail(event)
    if (screen !== undefined) handler(screen, event)
  }
  target.addEventListener("ycoding-screen", listener)
  return () => target.removeEventListener("ycoding-screen", listener)
}
