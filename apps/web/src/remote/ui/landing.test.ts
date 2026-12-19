import { expect, test } from "bun:test"
import { LANDING_SUGGESTIONS, landingGreeting, livingCanvasLive, recentSessionCards, relativeTime } from "./landing-model"

const now = Date.UTC(2026, 11, 11, 12, 0, 0)

test("landing has no separate New Meeting button or Meeting starter card", async () => {
  const landing = await Bun.file(new URL("new-session.tsx", import.meta.url)).text()
  expect(landing).not.toMatch(/NewMeeting\b/)
  expect(landing).not.toContain("meeting-new")
  expect(LANDING_SUGGESTIONS.some(item => item.title.includes("Meeting"))).toBe(false)
})
const session = (id: string, init: Partial<Parameters<typeof recentSessionCards>[0][number]> = {}) => ({ id, title: `Session ${id}`, updatedAt: now - 60_000, archived: false, ...init })

test("offers four starter cards with distinct titles, a one-line hint and a distinct kind each", () => {
  expect(LANDING_SUGGESTIONS.length).toBe(4)
  expect(new Set(LANDING_SUGGESTIONS.map((card) => card.title)).size).toBe(4)
  expect(LANDING_SUGGESTIONS.every((card) => card.title.trim() !== "" && card.hint.trim() !== "" && !card.hint.includes("\n"))).toBe(true)
  expect(new Set(LANDING_SUGGESTIONS.map((card) => card.kind)).size).toBe(4)
})

test("the greeting follows the local hour", () => {
  expect([0, 4, 5, 11, 12, 17, 18, 23].map(landingGreeting)).toEqual(["Good evening.", "Good evening.", "Good morning.", "Good morning.", "Good afternoon.", "Good afternoon.", "Good evening.", "Good evening."])
})

test("the living canvas plays only while the landing is visible, active and animated", () => {
  const live = { visible: true, active: true, animations: true, reducedMotion: false }
  expect(livingCanvasLive(live)).toBe(true)
  expect(livingCanvasLive({ ...live, visible: false })).toBe(false)
  expect(livingCanvasLive({ ...live, active: false })).toBe(false)
  expect(livingCanvasLive({ ...live, animations: false })).toBe(false)
  expect(livingCanvasLive({ ...live, reducedMotion: true })).toBe(false)
})

test("relative time reads just now, minutes, hours, days and then a date", () => {
  expect(relativeTime(now - 10_000, now)).toBe("just now")
  expect(relativeTime(now - 5 * 60_000, now)).toBe("5m ago")
  expect(relativeTime(now - 3 * 3_600_000, now)).toBe("3h ago")
  expect(relativeTime(now - 2 * 86_400_000, now)).toBe("2d ago")
  expect(relativeTime(now - 30 * 86_400_000, now)).toBe("Nov 11")
  expect(relativeTime(now + 5_000, now)).toBe("just now")
})

test("recent cards keep root, unarchived Sessions by latest activity, at most four, with reported status only", () => {
  const cards = recentSessionCards([
    session("old", { updatedAt: now - 9 * 86_400_000, running: false }),
    session("child", { parentID: "old" }),
    session("archived", { archived: true }),
    session("run", { running: true, activeAt: now - 1_000, directory: "/work/atelier" }),
    session("wait", { attention: true, running: false, updatedAt: now - 120_000 }),
    session("fail", { failed: true, running: false, updatedAt: now - 180_000 }),
    session("unknown", { updatedAt: now - 240_000 }),
  ], (item) => item.directory === undefined ? "No workspace" : "atelier", now)
  expect(cards.map((card) => card.id)).toEqual(["run", "wait", "fail", "unknown"])
  expect(cards.map((card) => [card.status, card.statusLabel])).toEqual([["running", "Running"], ["waiting", "Waiting"], ["failed", "Failed"], ["unreported", "Status not received"]])
  expect(cards[0]).toMatchObject({ title: "Session run", workspace: "atelier", time: "just now" })
  expect(cards[1]?.workspace).toBe("No workspace")
})

test("an idle Session reported as not running shows Idle", () => {
  expect(recentSessionCards([session("a", { running: false })], () => "repo", now)[0]).toMatchObject({ status: "idle", statusLabel: "Idle" })
})

test("Atelier gap: landing titles use the app heading role and the open shelf keeps keyboard focus visible", async () => {
  const css = await Bun.file(new URL("landing.css", import.meta.url)).text()
  expect(css).toMatch(/\.landing-starter__title \{[^}]*var\(--yc-font-serif\)/)
  expect(css).toMatch(/\.landing \.landing-card__title \{[^}]*var\(--yc-font-serif\)/)
  expect(css).toMatch(/\.landing \.landing-card:focus-visible \{[^}]*var\(--yc-focus-glow\)/)
  expect(css.match(/\.landing-recent__empty \{[^}]*\}/)?.[0]).not.toMatch(/border|background/)
})
