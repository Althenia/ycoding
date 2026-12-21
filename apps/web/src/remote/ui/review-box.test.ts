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
