import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { questionAnswers } from "./review-box"

test("question decisions send one answer list per question in question order, empty when unanswered", () => {
  expect(questionAnswers(3, { q0: "main", q1: ["a", "b"] })).toEqual([["main"], ["a", "b"], []])
  expect(questionAnswers(1, { q0: "" })).toEqual([[]])
})

test("review submission guard binds to exact item revision (itemID, kind, created) and rejects stale/settled/unsupported items", async () => {
  const mod = await import("./review-box")
  const { reviewItemRevisionKey, isReviewItemCurrent } = mod as {
    reviewItemRevisionKey: (item: { readonly itemID: string; readonly kind: string; readonly created: number }) => string
    isReviewItemCurrent: (
      items: readonly { readonly itemID: string; readonly kind: string; readonly created: number }[],
      expectedKey: string,
      reviewStatus?: "ready" | "error" | "unsupported",
    ) => boolean
  }
  const itemA = { itemID: "rev_1", kind: "permission", created: 100 }
  const itemB = { itemID: "rev_1", kind: "permission", created: 200 }
  const itemC = { itemID: "rev_1", kind: "guardrail", created: 100 }
  const keyA = reviewItemRevisionKey(itemA)
  expect(keyA).not.toBe(reviewItemRevisionKey(itemB))
  expect(keyA).not.toBe(reviewItemRevisionKey(itemC))
  expect(isReviewItemCurrent([itemA], keyA, "ready")).toBe(true)
  expect(isReviewItemCurrent([itemB], keyA, "ready")).toBe(false)
  expect(isReviewItemCurrent([itemC], keyA, "ready")).toBe(false)
  expect(isReviewItemCurrent([], keyA, "ready")).toBe(false)
  expect(isReviewItemCurrent([itemA], keyA, "error")).toBe(false)
  expect(isReviewItemCurrent([itemA], keyA, "unsupported")).toBe(false)
})

test("review-box.tsx exposes View diff, Escape back, list Arrow/Home/End navigation, and guards synchronous double submit without non-null item assertion", () => {
  const source = readFileSync(join(import.meta.dir, "review-box.tsx"), "utf8")
  expect(source).toContain('data-action="view-diff"')
  expect(source).toContain('ycoding:open-companion')
  expect(source).toContain("ArrowDown")
  expect(source).toContain("ArrowUp")
  expect(source).toContain("Escape")
  expect(source).toContain("Home")
  expect(source).toContain("End")
  expect(source).not.toContain('items().find((item) => item.itemID === id)!')
  expect(source).toContain("inFlight")
})

test("filterDecisionHistory separates verified manual and decision-model records and excludes coordinator, unrecorded and closed rows", async () => {
  const { filterDecisionHistory } = await import("./review-box")
  const entries = [
    { sessionID: "ses_1", requestID: "req_auto", created: 100, reply: "once" as const, decidedBy: "decision-model" as const },
    { sessionID: "ses_1", requestID: "req_manual", created: 150, reply: "once" as const, decidedBy: "manual" as const },
    { sessionID: "ses_1", requestID: "req_coord", created: 200, reply: "always" as const, decidedBy: "coordinator" as const },
    { sessionID: "ses_1", requestID: "req_unrecorded", created: 300, reply: "reject" as const },
    { sessionID: "ses_1", requestID: "req_expired", created: 400, reply: "reject" as const, closed: "expired" as const },
    { sessionID: "ses_1", requestID: "req_cancelled", created: 500, reply: "reject" as const, closed: "cancelled" as const, decidedBy: "manual" as const },
  ]
  expect(filterDecisionHistory(entries, "all").map((entry) => entry.requestID)).toEqual(["req_auto", "req_manual", "req_coord", "req_unrecorded", "req_expired", "req_cancelled"])
  expect(filterDecisionHistory(entries, "automatic").map((entry) => entry.requestID)).toEqual(["req_auto"])
  expect(filterDecisionHistory(entries, "manual").map((entry) => entry.requestID)).toEqual(["req_manual"])
})

test("standalone team-review surface declares the team-panel container so responsive split and back button rules apply", () => {
  const css = readFileSync(join(import.meta.dir, "team-view.css"), "utf8")
  expect(css).toMatch(/\.review-box\[data-suite-surface="team-review"\]\s*\{[^}]*container:\s*team-panel\s*\/\s*inline-size/)
})

test("Team review reads as a list of requests: no extra heading, no loose Skill conflict button", () => {
  const source = readFileSync(join(import.meta.dir, "review-box.tsx"), "utf8")
  const page = source.slice(source.indexOf("export function TeamReviewPage"), source.indexOf("export function DecisionHistoryPage"))
  expect(page).toContain('<details class="preferences__more"><summary>More</summary><SkillConflict /></details>')
  expect(page).toContain('class="review-box__icon"')
  const css = readFileSync(join(import.meta.dir, "team-view.css"), "utf8")
  expect(css).toContain('.review-box[data-suite-surface="team-review"] .companion__heading { display: none; }')
})

test("a Decision history row is titled in words, not with rule identifiers", () => {
  const source = readFileSync(join(import.meta.dir, "decision-grades.tsx"), "utf8")
  expect(source).toContain("<strong>Guardrail decision</strong>")
})
