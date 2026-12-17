import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { ReplyReactions, ratingAfter } from "./reply-reactions"

const noop = async () => undefined

test("the latest settled reply offers thumbs up, thumbs down and regenerate with the stored rating pressed", () => {
  const html = renderToString(() => <ReplyReactions rating="up" regenerate="ready" onRate={noop} onRegenerate={noop} />)
  expect(html).toContain('role="group"')
  expect(html).toContain('aria-label="Reply reactions"')
  expect(html).toMatch(/aria-label="Good reply"[^>]*aria-pressed="true"|aria-pressed="true"[^>]*aria-label="Good reply"/)
  expect(html).toMatch(/aria-label="Bad reply"[^>]*aria-pressed="false"|aria-pressed="false"[^>]*aria-label="Bad reply"/)
  expect(html).toContain('aria-label="Regenerate reply"')
  expect(html).not.toMatch(/aria-label="Regenerate reply"[^>]*disabled/)
})

test("an earlier reply keeps its thumbs but cannot be regenerated, and a busy Session disables regenerate", () => {
  const earlier = renderToString(() => <ReplyReactions regenerate="hidden" onRate={noop} onRegenerate={noop} />)
  expect(earlier).toContain('aria-label="Good reply"')
  expect(earlier).not.toContain("Regenerate reply")
  const busy = renderToString(() => <ReplyReactions regenerate="busy" onRate={noop} onRegenerate={noop} />)
  expect(busy).toMatch(/aria-label="Regenerate reply"[^>]*disabled|disabled[^>]*aria-label="Regenerate reply"/)
})

test("choosing the pressed thumb clears the rating and the other thumb replaces it", () => {
  expect(ratingAfter(undefined, "up")).toBe("up")
  expect(ratingAfter("up", "up")).toBeUndefined()
  expect(ratingAfter("up", "down")).toBe("down")
})

test("reaction controls use quiet ink, a pressed accent and touch-size targets", async () => {
  const sheet = await readStylesheet("../remote/ui/reply-reactions.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".reply-reactions__button")).toMatchObject({ color: "var(--yc-ink-secondary)", background: "transparent" })
  expect(base('.reply-reactions__button[aria-pressed="true"]').color).toBe("var(--yc-accent-graphic)")
  const coarse = declarationsWhere(sheet, (rule) => rule.header === ".reply-reactions__button" && rule.conditions.some((condition) => condition.includes("pointer:coarse")))
  expect(coarse["min-inline-size"]).toBe("var(--yc-hit-min)")
})
