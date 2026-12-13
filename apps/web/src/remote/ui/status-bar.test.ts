import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { approvalModeWord } from "../autonomy"
import { goalControlExpanded } from "./status-bar"

const phone = "@media (max-width: 767px)"
const sheet = await readStylesheet("../remote/ui/status-bar.css")
const source = await Bun.file(new URL("./status-bar.tsx", import.meta.url)).text()
const composerSheet = await readStylesheet("../remote/ui/composer.css")
const phoneRule = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.includes(phone))
const metadataRule = (header: string) => phoneRule(`:is(.composer__summary, .session-status--metadata) ${header}`)
const baseRule = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)

test("Atelier Goal details use a paper sheet with plain set and stop actions", () => {
  expect(baseRule(".session-status__popover")).toMatchObject({ "border-radius": "var(--yc-radius-sheet)", "box-shadow": "var(--yc-elevation-float)" })
  expect(baseRule(":is(.session-status__goal-popover,.session-status__goal-sheet) button")).toMatchObject({ background: "transparent", color: "var(--yc-accent-ink)", "min-block-size": "var(--yc-hit-min)" })
  expect(baseRule(':is(.session-status__goal-popover,.session-status__goal-sheet) button:not([type="submit"])')).toEqual({ color: "var(--yc-danger-ink)" })
})

test("the composer has no bottom-left Working status or portalled activity replacement", async () => {
  const composer = await Bun.file(new URL("./composer.tsx", import.meta.url)).text()
  expect(composer).not.toContain("TranscriptActivityRow")
  expect(source).not.toContain(">Working<")
  expect(composer).not.toContain(">Working<")
})

test("the phone autonomy word is the shared effective mode word, or Mixed when categories differ", () => {
  expect(approvalModeWord({ permissions: "manual", guardrails: "manual", answers: "manual" })).toBe("Always Ask")
  expect(approvalModeWord({ permissions: "approve_for_me", guardrails: "approve_for_me", answers: "approve_for_me" })).toBe("Approve for me")
  expect(approvalModeWord({ permissions: "auto", guardrails: "auto", answers: "auto" })).toBe("Auto")
  expect(approvalModeWord({ permissions: "auto", guardrails: "manual", answers: "manual" })).toBe("Mixed")
  expect(approvalModeWord({ permissions: "manual", guardrails: "approve_for_me", answers: "auto" })).toBe("Mixed")
})

test("no status control renders a category code or compact autonomy glyphs", () => {
  expect(source).not.toMatch(/mode-compact|autonomous-compact|summary\(\)\.compact|compact:/)
  expect(sheet.rules.some((rule) => /mode-compact|autonomous-compact/.test(rule.header))).toBe(false)
})

test("status words and the autonomy and goal controls wrap at every width instead of clipping", () => {
  expect(baseRule(".session-status")["flex-wrap"]).toBe("wrap")
  expect(baseRule(".session-status__modes")["flex-wrap"]).toBe("wrap")
  expect(sheet.rules.some((rule) => rule.conditions.some((condition) => condition.includes("479px")) && /session-status__mode|autonomous-label/.test(rule.header))).toBe(false)
})

test("the autonomy icon stays visible at every width and the phone control keeps one label and a 44px target", () => {
  expect(baseRule(".session-status__autonomous-icon")).toMatchObject({ display: "inline-flex", color: "var(--yc-accent-ink)" })
  expect(phoneRule(".session-status__autonomous-icon")).toMatchObject({ display: "block" })
  const targets = declarationsWhere(sheet, (rule) => rule.conditions.includes(phone) && /session-status__autonomous-trigger/.test(rule.header) && /session-status__goal-trigger/.test(rule.header))
  expect(targets["min-block-size"]).toBe("var(--yc-hit-min)")
  expect(targets["min-inline-size"]).toBe("var(--yc-hit-min)")
})

test("below 768px mode, sleep and review words and the active goal take full-width lines in readable words", () => {
  expect(phoneRule(".composer__summary > .session-status")).toMatchObject({ display: "contents" })
  expect(metadataRule(".session-status__modes")).toMatchObject({ flex: "1 1 auto", order: "2" })
  expect(metadataRule(".session-status__active-goal")).toMatchObject({ flex: "1 1 100%", order: "3", "max-inline-size": "none" })
  expect(metadataRule(".session-status__mode")["min-block-size"]).toBe("28px")
})

test("the phone Goal control opens a focus-contained sheet while wider widths keep the anchored popover", () => {
  expect(source).toContain("<Modal")
  expect(source).toContain("session-status__goal-sheet")
  expect(source).toContain("session-status__goal-popover")
  expect(source).toContain("(max-width: 767px)")
  expect(declarationsWhere(sheet, (rule) => rule.header.includes(".session-status__goal-sheet") && rule.header.includes("input"))["min-block-size"]).toBe("var(--yc-hit-min)")
})

test("the Goal control reports expanded while either its popover or its phone sheet is open", () => {
  expect(goalControlExpanded({ popover: false, leaving: false, sheet: false })).toBe(false)
  expect(goalControlExpanded({ popover: true, leaving: false, sheet: false })).toBe(true)
  expect(goalControlExpanded({ popover: true, leaving: true, sheet: false })).toBe(false)
  expect(goalControlExpanded({ popover: false, leaving: false, sheet: true })).toBe(true)
  expect(source).toContain("aria-expanded={goalControlExpanded(")
})

test("the status group sits inline in the composer chip row", () => {
  expect(baseRule(".composer__controls .session-status")).toMatchObject({ flex: "0 1 auto", order: "0", "padding-block-start": "0" })
  expect(baseRule(".session-status")).toMatchObject({ flex: "0 1 auto", "min-inline-size": "0" })
  expect(baseRule(".composer__controls .session-status__active-goal")).toMatchObject({ flex: "1 1 16ch", "max-inline-size": "48ch" })
  expect(sheet.rules.some((rule) => rule.header.includes(".composer__dock .session-status"))).toBe(false)
})

test("the phone Goal control keeps one width whether or not it shows an iteration count", () => {
  expect(phoneRule(".session-status__goal-trigger")["min-inline-size"]).toBe("4rem")
  expect(baseRule(".session-status__autonomous-trigger,.session-status__goal-trigger")["padding-inline"]).toBe("0")
})

test("the status group carries no transient status slot and an in-flight goal shows its progress inside the Goal control", () => {
  expect(source).not.toMatch(/session-status__slot|goal-setting/)
  expect(sheet.rules.some((rule) => /session-status__slot|goal-setting/.test(rule.header))).toBe(false)
  expect(sheet.rules.filter(rule => rule.header.includes(".session-status__goal-trigger:has("))).toEqual([])
  expect(source).toContain('data-goal-progress={requestLabel() ? "" : undefined}')
  expect(source).toMatch(/<Show when=\{requestLabel\(\)\}>\s*<span class="session-status__goal-progress"/)
  expect(baseRule('.session-status__goal-trigger[data-goal-progress] > :not(.session-status__goal-progress)')).toMatchObject({ visibility: "hidden" })
  expect(baseRule(".session-status__goal-progress")).toMatchObject({ position: "absolute", inset: "0" })
})

test("metadata relocated into the conversation retains full wrapping words without another scroller", () => {
  expect(baseRule(".session-status--metadata :is(.session-status__mode,.session-status__mode-full,.session-status__active-goal)")).toMatchObject({ "min-inline-size":"0", overflow:"visible", "overflow-wrap":"anywhere", "white-space":"normal" })
  expect(baseRule(".session-status--metadata .session-status__active-goal")).toMatchObject({ flex:"1 1 100%", "max-inline-size":"none" })
})

test("the Autonomous, Execution and Goal controls and the mode words are plain text without a chip, inline-start bar or inner rule (root DESIGN.md R16)", () => {
  expect(baseRule(".session-status__autonomous-trigger,.session-status__goal-trigger")).toMatchObject({ border: "0", "border-radius": "0", background: "transparent" })
  expect(baseRule(".session-status__execution-trigger")).toMatchObject({ border: "0", background: "transparent", color: "var(--yc-success-ink)" })
  expect(baseRule(".session-status__execution-trigger--full")).toEqual({ color: "var(--yc-warning-ink)" })
  for (const tone of ["on", "attention", "neutral"]) expect(baseRule(`.session-status__mode--${tone}`).background).toBeUndefined()
  expect(sheet.rules.some((rule) => rule.conditions.some((condition) => condition.includes("min-width:768px")) && /session-status__(autonomous|goal|execution)-trigger/.test(rule.header))).toBe(false)
  expect(sheet.rules.some((rule) => Object.keys(rule.declarations).some((property) => property === "border-inline-start" || property === "border-inline-start-color"))).toBe(false)
  expect(baseRule(".composer__controls .session-status")["border-block-start"]).toBeUndefined()
})

test("the Autonomous control reads as secondary text, an active or setting Goal uses the amber goal accent and the labels read Approval: and Goal off", () => {
  expect(baseRule(".session-status__autonomous-trigger,.session-status__goal-trigger")).toMatchObject({ background: "transparent", color: "var(--yc-ink-secondary)" })
  expect(baseRule(".session-status__goal-trigger--active")).toEqual({ color: "var(--yc-warning-ink)" })
  expect(source).toContain('<span class="session-status__autonomous-label">{approval()}</span>')
  expect(declarationsWhere(composerSheet, (rule) => rule.header === ".composer .composer-toolbar__items .session-status__autonomous-label::before" && rule.conditions.length === 0).content).toBe('"Approval: "')
  expect(source).toContain('<Show when={goalActive()} fallback={<span>off</span>}>')
  expect(baseRule(":is(.session-status__goal-popover,.session-status__goal-sheet) button")).toBeDefined()
})
