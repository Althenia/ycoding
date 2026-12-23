import { describe, expect, test } from "bun:test"
import { captureFocusAnchor, captureVisibleFocusAnchor, resolveFocusAnchor, type CachedFocusPosition, type FocusAnchorHost } from "./shell-model"

type MockRow = {
  readonly id: string
  readonly top: number
  reads: number
}

function makeScrollHost(options: {
  readonly scrollTop: number
  readonly scrollHeight: number
  readonly clientHeight: number
  readonly bounds?: { readonly top: number; readonly bottom: number; readonly width: number; readonly height: number }
  readonly connected?: boolean
  readonly hidden?: FocusAnchorHost["hidden"]
  readonly hiddenAttribute?: "" | "until-found"
  readonly hiddenAncestor?: boolean
  readonly inertAncestor?: boolean
  readonly transcriptPresent?: boolean
  readonly transcriptHidden?: FocusAnchorHost["hidden"]
  readonly transcriptExiting?: boolean
  readonly rows?: MockRow[]
}): FocusAnchorHost {
  const bounds = options.bounds ?? { top: 56, bottom: 756, width: 390, height: 700 }
  const hidden: FocusAnchorHost["hidden"] =
    options.hidden ?? (options.hiddenAttribute === "until-found" ? "until-found" : options.hiddenAttribute === "")
  const rows = (options.rows ?? []).map((entry) => ({
    getAttribute: (name: string) => (name === "data-message-id" ? entry.id : null),
    getBoundingClientRect: () => {
      entry.reads += 1
      return { top: entry.top, bottom: entry.top + 80, left: 0, right: bounds.width, width: bounds.width, height: 80 }
    },
  }))
  const transcript = options.transcriptPresent === false ? null : {
    isConnected: true,
    hidden: options.transcriptHidden ?? false,
    closest: (selector: string) => (options.transcriptExiting && selector.includes("route-panel--exiting") ? {} : null),
    querySelectorAll: (selector: string) => (selector === "[data-message-id]" ? rows : []),
  }
  return {
    isConnected: options.connected ?? true,
    hidden,
    scrollTop: options.scrollTop,
    scrollHeight: options.scrollHeight,
    clientHeight: options.clientHeight,
    closest: (selector: string) =>
      (options.inertAncestor && selector.includes("[inert]")) ||
      ((options.hiddenAttribute !== undefined || options.hiddenAncestor) && selector.includes("[hidden]"))
        ? {}
        : null,
    getBoundingClientRect: () => bounds,
    querySelector: (selector: string) => (selector === ".transcript" ? transcript : null),
  }
}

describe("Focus reading anchor capture and same-session cache", () => {
  test("captureFocusAnchor reads fresh visible offset lazily and stops at the first visible row", () => {
    const rows: MockRow[] = [
      { id: "msg_above", top: 10, reads: 0 },
      { id: "msg_first", top: 132, reads: 0 },
      { id: "msg_later", top: 260, reads: 0 },
    ]
    const host = makeScrollHost({ scrollTop: 900, scrollHeight: 2600, clientHeight: 700, rows })
    expect(captureFocusAnchor(host)).toEqual({
      kind: "anchor",
      position: { top: 900, key: "msg_first", offset: 76 },
    })
    expect(rows[0]!.reads).toBe(1)
    expect(rows[1]!.reads).toBe(1)
    expect(rows[2]!.reads).toBe(0)
  })

  test("captureFocusAnchor reports tail when within 1px of bottom and top-only anchor when no row starts inside viewport", () => {
    const tailHost = makeScrollHost({
      scrollTop: 1899.5,
      scrollHeight: 2600,
      clientHeight: 700,
      rows: [{ id: "msg_last", top: 120, reads: 0 }],
    })
    expect(captureFocusAnchor(tailHost)).toEqual({ kind: "tail" })

    const tallRowHost = makeScrollHost({
      scrollTop: 420,
      scrollHeight: 2600,
      clientHeight: 700,
      rows: [{ id: "msg_tall", top: -120, reads: 0 }],
    })
    expect(captureFocusAnchor(tallRowHost)).toEqual({
      kind: "anchor",
      position: { top: 420 },
    })
  })

  test("captureFocusAnchor returns unavailable when scrollHost or transcript is hidden, exiting, zero-sized, or unmounted", () => {
    expect(captureFocusAnchor(undefined)).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 700, hidden: true }))).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 700, hidden: "until-found" }))).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 700, hiddenAttribute: "" }))).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 700, hiddenAncestor: true }))).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 700, inertAncestor: true }))).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 0 }))).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 700, transcriptPresent: false }))).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 700, transcriptHidden: "until-found" }))).toEqual({ kind: "unavailable" })
    expect(captureFocusAnchor(makeScrollHost({ scrollTop: 400, scrollHeight: 2600, clientHeight: 700, transcriptExiting: true }))).toEqual({ kind: "unavailable" })
  })

  test("resolveFocusAnchor prefers fresh live capture over stale scroll-event cache and preserves latest-tail", () => {
    const staleCache: CachedFocusPosition = {
      sessionID: "ses_a",
      position: { top: 900, key: "msg_first", offset: 0 },
    }
    const fresh = resolveFocusAnchor({
      sessionID: "ses_a",
      liveSessionID: "ses_a",
      live: { kind: "anchor", position: { top: 900, key: "msg_first", offset: 176 } },
      cached: staleCache,
    })
    expect(fresh.anchor).toEqual({ top: 900, key: "msg_first", offset: 176 })
    expect(fresh.cached).toEqual({ sessionID: "ses_a", position: { top: 900, key: "msg_first", offset: 176 } })

    const tail = resolveFocusAnchor({
      sessionID: "ses_a",
      liveSessionID: "ses_a",
      live: { kind: "tail" },
      cached: fresh.cached,
    })
    expect(tail.anchor).toBeUndefined()
    expect(tail.cached).toEqual({ sessionID: "ses_a", position: undefined })
  })

  test("resolveFocusAnchor falls back to same-session cache only when unavailable and blocks cross-session leaks", () => {
    const sameSessionCache: CachedFocusPosition = {
      sessionID: "ses_a",
      position: { top: 640, key: "msg_4", offset: 48 },
    }
    const fallback = resolveFocusAnchor({
      sessionID: "ses_a",
      liveSessionID: "ses_a",
      live: { kind: "unavailable" },
      cached: sameSessionCache,
    })
    expect(fallback.anchor).toEqual({ top: 640, key: "msg_4", offset: 48 })

    const tailFallback = resolveFocusAnchor({
      sessionID: "ses_a",
      liveSessionID: "ses_a",
      live: { kind: "unavailable" },
      cached: { sessionID: "ses_a", position: undefined },
    })
    expect(tailFallback.anchor).toBeUndefined()

    const crossSession = resolveFocusAnchor({
      sessionID: "ses_b",
      liveSessionID: "ses_a",
      live: { kind: "anchor", position: { top: 640, key: "msg_4", offset: 48 } },
      cached: sameSessionCache,
    })
    expect(crossSession.anchor).toBeUndefined()

    const crossSessionUnavailable = resolveFocusAnchor({
      sessionID: "ses_b",
      liveSessionID: undefined,
      live: { kind: "unavailable" },
      cached: sameSessionCache,
    })
    expect(crossSessionUnavailable.anchor).toBeUndefined()
  })

  test("captureVisibleFocusAnchor skips DOM reads once conversation is hidden so route transitions keep the pre-navigation anchor", () => {
    const rows: MockRow[] = [{ id: "msg_first", top: 208, reads: 0 }]
    const transitioningHost = makeScrollHost({ scrollTop: 824, scrollHeight: 1600, clientHeight: 776, rows })
    const live = captureVisibleFocusAnchor(transitioningHost, false)
    expect(live).toEqual({ kind: "unavailable" })
    expect(rows[0]!.reads).toBe(0)
    const preserved = resolveFocusAnchor({
      sessionID: "ses_a",
      liveSessionID: "ses_a",
      live,
      cached: { sessionID: "ses_a", position: { top: 900, key: "msg_first", offset: 76 } },
    })
    expect(preserved.anchor).toEqual({ top: 900, key: "msg_first", offset: 76 })
  })
})
