import { expect, test } from "bun:test"
import type { JSX } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { boundContextHistory, contextHistoryLimit, createSessionView, readSnapshot } from "../projection"
import { createRemoteStore, type RemoteStoreState } from "../store"
import { FocusContext } from "./focus-context"
import { originalHistory } from "./focus-context-model"

function render(state: Partial<RemoteStoreState>): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  try {
    store.container.setState(current => ({ ...current, activeSessionID: "ses_a", ...state }))
    return renderToString((): JSX.Element => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}><FocusContext /></RemoteProvider>)
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

const model = { providerID: "openai", id: "gpt-synthetic" }
const breakdown = { system: 12_000, tools: 48_000, user: 60_000, assistant: 150_000, reasoning: 41_812, toolCalls: 90_000, other: 10_000 }
const screenshot = { ...createSessionView("ses_a"), model, contextWindow: { model, used: 276_408, limit: 500_000, breakdown } }
const text = (html: string) => html.replace(/<!--[\s\S]*?-->/g, "").replace(/<[^>]+>/g, " ").replace(/\s+/g, " ")

test("Context opens with the measured window, every category and its sections without another click", () => {
  const html = render({ view: screenshot, sessionUsage: { sessionID: "ses_a", total: { cost: 1.25, costCoverage: { pricedRequests: 1, unpricedRequests: 0 }, tokens: 1234, usageReportedRequests: 2, logical: 2 } } })
  const visible = text(html)
  for (const heading of ["Current context", "Estimated input by category", "Context history", "Session usage", "Child task costs"]) expect(visible).toContain(heading)
  expect(visible).toContain("276,408 of 500,000 tokens used")
  expect(visible).toContain("223,592 remaining")
  expect(visible).toContain("55% used")
  expect(visible).toContain("411,812 estimated input tokens")
  for (const [label, tokens, share] of [["System", "12,000", "2.9%"], ["Tools", "48,000", "11.7%"], ["User", "60,000", "14.6%"], ["Assistant", "150,000", "36.4%"], ["Reasoning", "41,812", "10.2%"], ["Tool calls", "90,000", "21.9%"], ["Other", "10,000", "2.4%"]] as const)
    expect(visible).toMatch(new RegExp(`${label} ${tokens} ${share.replace(".", "\\.")}`))
  expect(html).toContain("<table")
  expect(visible).toContain("Reported tokens 1,234")
  expect(visible).toContain("No context measurements yet.")
  expect(visible).toContain("This response did not include cache counts.")
  expect(visible).toContain("Cache hit not reported")
  expect(visible.replace("Cache hit not reported", "")).not.toMatch(/Not reported|costCoverage|observedGenerationDurationNs|incomplete|unreported/i)
  expect(html).not.toMatch(/aria-expanded="false"[^>]*>\s*<span>Estimated input/)
})

test("Context history plots measured steps, keeps gaps and marks compaction", () => {
  const history = [
    { at: Date.UTC(2026, 11, 16, 14, 0), used: 120_000, limit: 500_000, model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 5), model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 6), compaction: true as const, model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 10), used: 276_408, limit: 500_000, model: "openai/gpt-synthetic" },
  ]
  const visible = text(render({ view: { ...screenshot, contextHistory: history } }))
  expect(visible).toContain("Step at 14:00 UTC: 120,000 of 500,000 tokens")
  expect(visible).toContain("Step at 14:05 UTC: no measurement")
  expect(visible).toContain("Compaction at 14:06 UTC")
  expect(visible).toContain("Step at 14:10 UTC: 276,408 of 500,000 tokens")
  expect(visible).not.toContain("No context measurements yet.")
})

test("the snapshot records bounded context history from completed steps and compactions", () => {
  const assistant = (id: string, completed: number, input: number) => ({ type: "assistant", id, model: { providerID: "openai", id: "gpt-synthetic" }, time: { created: completed - 1, completed },
    tokens: { input, output: 10, reasoning: 0, cache: { read: 0, write: 0 } }, diagnostics: { contextLimit: 500_000 } })
  const snapshot = readSnapshot({ messages: [assistant("a1", 1_000, 100_000), { type: "assistant", id: "a2", time: { created: 1_500, completed: 2_000 } }, { type: "compaction", id: "c1", status: "completed", time: { created: 2_500 } }, assistant("a3", 4_000, 50_000)] })
  expect(snapshot?.contextHistory).toEqual([
    { at: 1_000, used: 100_010, limit: 500_000, model: "openai/gpt-synthetic" },
    { at: 2_000, model: undefined },
    { at: 2_500, compaction: true },
    { at: 4_000, used: 50_010, limit: 500_000, model: "openai/gpt-synthetic" },
  ])
})

test("bounded context history keeps markers and extremes while downsampling older steps", () => {
  const points = Array.from({ length: 400 }, (_, index) => index === 50 ? { at: index, compaction: true as const } : { at: index, used: index === 10 ? 999_999 : index, limit: 1_000_000, model: "openai/gpt-synthetic" })
  const bounded = boundContextHistory(points)
  expect(bounded.length).toBeLessThanOrEqual(contextHistoryLimit)
  expect(bounded.some((point) => point.compaction)).toBe(true)
  expect(bounded.some((point) => point.used === 999_999)).toBe(true)
  expect(bounded.at(-1)).toEqual(points.at(-1))
})

test("compaction turn inspection exposes aria-pressed, adjacent turn navigation and ring entrance animation", async () => {
  const history = [
    { at: Date.UTC(2026, 11, 16, 14, 0), used: 180_000, limit: 500_000, model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 6), compaction: true as const, model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 10), used: 90_000, limit: 500_000, model: "openai/gpt-synthetic" },
  ]
  const html = render({ view: { ...screenshot, contextHistory: history } })
  expect(html).toContain('aria-pressed="true"')
  expect(html).toContain("Previous turn")
  expect(html).toContain("Next turn")
  const css = await Bun.file(`${import.meta.dir}/focus-context.css`).text()
  expect(css).toContain("@keyframes focus-ring-enter")
  expect(css).toContain("prefers-reduced-motion: reduce")
  expect(css).toMatch(/animation:\s*none/)
})

test("unmeasured Context preserves the v3 neutral empty ring frame without numeric progress", () => {
  const html = render({ view: createSessionView("ses_a") })
  const visible = text(html)
  expect(html).not.toContain("focus-ring")
  expect(html).not.toContain('role="progressbar"')
  expect(html).not.toContain("focus-context__ring-arc")
  expect(html).toContain("focus-context__ring-svg--empty")
  expect(html).toContain('data-state="empty"')
  expect(html).toContain("focus-context__plot-svg")
  expect(visible).toContain("No context measurements yet.")
  expect(visible).toContain("— / —")
  for (const label of ["Conversation", "Tool results", "Source files", "Memory", "Instructions"]) {
    expect(visible).toContain(label)
  }
  expect(visible).toContain("Cache hit")
  expect(visible).toContain("Session cost")
  expect(visible).toContain("Compare subagents")
  expect(visible).not.toContain("0% used")
  expect(visible).not.toContain("$0.00")
})

test("stale Context shows a neutral empty ring without numeric progress or previous-model diagnostics", () => {
  const previousModel = { providerID: "openai", id: "gpt-previous" }
  const html = render({
    view: {
      ...screenshot,
      model,
      contextWindow: {
        ...screenshot.contextWindow,
        model: previousModel,
        stepDiagnostics: { cacheRead: 90_000, cacheWrite: 10_000, hitRatio: 0.9, uncachedInput: 10_000, output: 1_200, reasoning: 0 },
      },
    },
  })
  const visible = text(html)
  expect(html).not.toContain("focus-ring")
  expect(html).not.toContain('role="progressbar"')
  expect(html).not.toContain("focus-context__ring-arc")
  expect(html).toContain("focus-context__ring-svg--empty")
  expect(html).toContain('data-state="stale"')
  expect(visible).toContain("The model changed after the last measurement")
  expect(visible).toContain("This response did not include cache counts.")
  expect(visible).not.toContain("90.0%")
  expect(visible).not.toContain("Cache read")
  expect(visible).not.toContain("411,812")
})

test("measured Context includes focus-ring class, v3 metrics strip, Compare subagents, chart animations and reduced-motion opt-out", async () => {
  const history = [
    { at: Date.UTC(2026, 11, 16, 14, 0), used: 120_000, limit: 500_000, model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 2), used: 180_000, limit: 500_000, model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 5), model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 10), used: 276_408, limit: 500_000, model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 12), used: 310_000, limit: 500_000, model: "openai/gpt-synthetic" },
  ]
  const html = render({
    view: {
      ...screenshot,
      contextHistory: history,
      contextWindow: {
        ...screenshot.contextWindow,
        stepDiagnostics: { cacheRead: 90_000, cacheWrite: 10_000, hitRatio: 0.9, uncachedInput: 10_000, output: 1_200, reasoning: 0 },
      },
    },
    sessionUsage: { sessionID: "ses_a", total: { cost: 1.25, costCoverage: { pricedRequests: 1, unpricedRequests: 0 }, tokens: 1234, usageReportedRequests: 2, logical: 2 } },
  })
  const visible = text(html)
  expect(html).toContain("focus-ring")
  expect(html).toContain("--focus-row-tone:")
  expect(visible).toContain("Cache hit 90.0%")
  expect(visible).toContain("Session cost $1.25")
  expect(visible).toContain("Compare subagents")
  expect(html).toContain("focus-context__plot-area")
  expect(html).toContain("focus-context__plot-unmeasured")
  expect((html.match(/class="focus-context__plot-line"/g) ?? []).length).toBe(2)
  expect((html.match(/class="focus-context__plot-area"/g) ?? []).length).toBe(2)
  expect((html.match(/class="focus-context__plot-dot"/g) ?? []).length).toBe(4)
  const css = await Bun.file(`${import.meta.dir}/focus-context.css`).text()
  expect(css).toContain("@keyframes focus-plot-draw")
  expect(css).toContain("@keyframes focus-area-fade")
  expect(css).toContain("@keyframes focus-bar-grow")
  expect(css).toMatch(/@media\s*\(prefers-reduced-motion:\s*reduce\)[\s\S]*\.focus-context__plot-line[\s\S]*animation:\s*none/)
})

test("isolated measured turns around an unmeasured step render dots without a bridging line", () => {
  const history = [
    { at: Date.UTC(2026, 11, 16, 14, 0), used: 120_000, limit: 500_000, model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 5), model: "openai/gpt-synthetic" },
    { at: Date.UTC(2026, 11, 16, 14, 10), used: 276_408, limit: 500_000, model: "openai/gpt-synthetic" },
  ]
  const html = render({ view: { ...screenshot, contextHistory: history } })
  expect((html.match(/class="focus-context__plot-line"/g) ?? []).length).toBe(0)
  expect((html.match(/class="focus-context__plot-dot"/g) ?? []).length).toBe(2)
  expect((html.match(/class="focus-context__plot-unmeasured"/g) ?? []).length).toBe(1)
})

test("FocusInspector handles ycoding-screen 14/15/40/41 by activating the Context tab and forwarding screen selection", async () => {
  const source = await Bun.file(`${import.meta.dir}/focus-inspector.tsx`).text()
  expect(source).toContain("ycoding-screen")
  expect(source).toContain("parseScreenNumber")
  expect(source).toContain("initialScreen")
})

test("focus-context.css is self-contained inside companion: resets buttons, owns .focus-row/h3/dl styles, and locks .focus-ring to 112x112", async () => {
  const css = await Bun.file(`${import.meta.dir}/focus-context.css`).text()
  expect(css).toMatch(/\.focus-context\s+\.focus-context__ring-svg\.focus-ring\s*\{[\s\S]*?inline-size:\s*112px;[\s\S]*?block-size:\s*112px;[\s\S]*?margin:\s*0;/)
  expect(css).toMatch(/\.focus-context\s+\.focus-context__ring-svg\.focus-ring::after\s*\{\s*content:\s*none;\s*\}/)
  expect(css).toMatch(/\.focus-context\s+:where\(button\)\s*\{[\s\S]*?appearance:\s*none;[\s\S]*?background:\s*transparent;/)
  expect(css).toMatch(/\.focus-context\s+\.focus-row\s*\{/)
  expect(css).toMatch(/\.focus-context\s+\.focus-heading\s*\{/)
  expect(css).toMatch(/\.focus-context\s+h3\s*\{/)
  expect(css).toMatch(/\.focus-context\s+dl\s*>\s*div\s*\{/)
  expect(css).toMatch(/\.focus-context\s+\.focus-disclosure\s*\{/)
})

test("focus-context.css provides scroll-margin reachability and compact companion density", async () => {
  const css = await Bun.file(`${import.meta.dir}/focus-context.css`).text()
  expect(css).toContain("scroll-margin-block")
  expect(css).toMatch(/\.focus-context__ring-row\s*\{[\s\S]*?padding-block:\s*10px\s+12px;/)
  expect(css).toMatch(/\.focus-context__breakdown-row\s*\{[\s\S]*?min-block-size:\s*31px;/)
})

test("FocusContext preserves parentDetails, refetches child snapshot, and scrolls tool breakdown on screen 15", async () => {
  const source = await Bun.file(`${import.meta.dir}/focus-context.tsx`).text()
  expect(source).toContain("parentDetails")
  expect(source).toContain("childQuery().refetch()")
  expect(source).toContain("scrollIntoView")
  expect(source).toContain("focus-context-group-tools")
})

test("measured ring arcs sum to the displayed used percentage instead of overflowing when breakdown exceeds used", () => {
  const html = render({ view: screenshot })
  const matches = [...html.matchAll(/class="focus-context__ring-arc"[^>]*stroke-dasharray="([^"\s]+) 100"/g)]
  expect(matches.length).toBe(4)
  const dashes = matches.map((match) => Number(match[1]))
  const sumWithGaps = dashes.reduce((acc, value) => acc + value + 0.66, 0)
  expect(sumWithGaps).toBeCloseTo((276_408 / 500_000) * 100, 1)
  expect(sumWithGaps).toBeLessThan(56)
})

test("Context history renders compaction-metric turns even when raw contextHistory lacks used tokens", () => {
  const html = render({
    view: {
      ...screenshot,
      contextHistory: [{ at: 2_000, compaction: true as const, model: "openai/gpt-synthetic" }],
      compactionHistory: {
        data: [
          {
            jobID: "cmp_1",
            trigger: "auto",
            status: "completed" as const,
            created: 2_000,
            metrics: { excludedMessages: 4, excludedParts: 8, inputTokens: 240_000, retainedTokens: 136_000 },
          },
        ],
        truncated: false,
        completedBefore: 0,
        completedCount: 1,
        totalSavedTokens: 104_000,
      },
    },
  })
  const visible = text(html)
  expect(visible).not.toContain("No context measurements yet.")
  expect(visible).toContain("Compacted at turn 1 · −104k")
  expect(visible).toContain("240k → 136k")
})

test("the whole stored history is named with its size, its first message and what is gone", () => {
  expect(originalHistory({ messages: 1_204, estimatedTokens: 2_104_000, earliestMessageID: "msg_first", complete: false }))
    .toBe("Whole history: 1,204 messages, about 2,104,000 tokens (estimate). The first one stored is msg_first. Earlier messages are no longer stored.")
  expect(originalHistory({ messages: 0, estimatedTokens: 0, complete: true }))
    .toBe("Whole history: 0 messages, about 0 tokens (estimate). No message is stored.")
})

test("FocusContext passes real goal.text and renders child.gapNote plus exact token count tooltips", async () => {
  const source = await Bun.file(`${import.meta.dir}/focus-context.tsx`).text()
  expect(source).toContain("autonomy?.goal?.text")
  expect(source).not.toContain("goalText = () => isChildSource() ? undefined : parentView()?.autonomy?.goal?.status")
  expect(source).toContain("child.gapNote")
  expect(source).toContain("buildRingArcs")
  expect(source).toContain("arcDashLength")
  const html = render({ view: screenshot })
  expect(html).toContain('title="276,408 of 500,000 tokens"')
  expect(html).toContain('title="223,592 tokens left"')
  const css = await Bun.file(`${import.meta.dir}/focus-context.css`).text()
  expect(css).toMatch(/\.focus-context__breakdown-part\s*\{[\s\S]*?display:\s*grid;/)
  expect(css).toMatch(/\.focus-context__breakdown-part\s+\.focus-context__gap-note\s*\{[\s\S]*?grid-column:\s*1\s*\/\s*-1;/)
})

test("a recovering Session usage read is busy only on the selected Session and does not announce a terminal failure", () => {
  const state = { view: screenshot, connection: { kind: "connected", deviceName: "Studio" } } as const
  const failure = { code: "service_unavailable", message: "This Usage report is queued for preparation" }
  const recovering = { sessionID: "ses_a", unavailable: true, recovering: true, failure } as const
  const pending = render({ ...state, sessionUsage: recovering })
  expect(pending).toMatch(/<section[^>]*aria-labelledby="focus-context-usage"[^>]*aria-busy="true"/)
  expect(pending).toMatch(/role="status"[^>]*>Reading Session usage…/)
  expect(text(pending)).not.toMatch(/read failed|Refresh context to try again|\$0\.00/)
  expect(pending).not.toContain('title="Session usage read failed"')
  const other = render({ ...state, sessionUsage: { ...recovering, sessionID: "ses_other" } })
  expect(other).not.toContain('aria-busy="true"')
  const exhausted = render({ ...state, sessionUsage: { sessionID: "ses_a", unavailable: true, failure } })
  expect(exhausted).not.toContain('aria-busy="true"')
  expect(exhausted).toContain('role="alert" data-failure-code="service_unavailable"')
  expect(text(exhausted)).toContain("The latest Session usage read failed: This Usage report is queued for preparation. Refresh context to try again.")
  expect(text(exhausted)).not.toContain("Reading Session usage")
})

test("failed initial Session usage read shows alert without contradictory Reading Session usage fallback", () => {
  const failedInitial = render({
    view: screenshot,
    connection: { kind: "connected", deviceName: "Studio" },
    sessionUsage: {
      sessionID: "ses_a",
      unavailable: true,
      failure: { code: "unavailable", message: "Usage preparation failed and is retrying" },
    },
  })
  const initialVisible = text(failedInitial)
  expect(initialVisible).toContain("The latest Session usage read failed: Usage preparation failed and is retrying. Refresh context to try again.")
  expect(initialVisible).not.toContain("Reading Session usage")
  expect(failedInitial).toContain('data-failure-code="unavailable"')
  expect(failedInitial).toContain('title="Session usage read failed"')

  const failedReread = render({
    view: screenshot,
    connection: { kind: "connected", deviceName: "Studio" },
    sessionUsage: {
      sessionID: "ses_a",
      unavailable: true,
      failure: { code: "timeout", message: "The request timed out." },
      total: { cost: 1.25, costCoverage: { pricedRequests: 1, unpricedRequests: 0 }, tokens: 1234, usageReportedRequests: 2, logical: 2 },
    },
  })
  const rereadVisible = text(failedReread)
  expect(rereadVisible).toContain("The latest Session usage read failed: The request timed out. Showing the last confirmed values.")
  expect(rereadVisible).not.toContain("Reading Session usage")
  expect(failedReread).toContain('data-failure-code="timeout"')
  expect(rereadVisible).toContain("$1.25")
})

test("Context dock orders measured ring, history, breakdown children, cache and cost sections", async () => {
  const html = render({ view: screenshot })
  const order = [
    'aria-labelledby="focus-context-current"',
    'aria-labelledby="focus-context-history"',
    'aria-labelledby="focus-context-categories"',
    'aria-labelledby="focus-context-cache"',
    'aria-labelledby="focus-context-usage"',
    'aria-labelledby="focus-context-children"',
  ].map(marker => html.indexOf(marker))
  for (const position of order) expect(position).toBeGreaterThan(-1)
  for (let index = 1; index < order.length; index += 1) {
    expect(order[index]!).toBeGreaterThan(order[index - 1]!)
  }
  const css = await Bun.file(`${import.meta.dir}/focus-context.css`).text()
  expect(css).toContain(".focus-context__usage-alert")
})

test("A model without a context limit reads as unknown, never as an empty or full window", () => {
  const history = [{ at: Date.UTC(2026, 11, 23, 9, 0), model: "openai/gpt-synthetic", unlimited: true as const }]
  const visible = text(render({ view: { ...createSessionView("ses_a"), model, contextHistory: history } }))
  expect(visible).toContain("This model has no known context limit, so its window is unknown. Set limit.context to measure it.")
  expect(visible).toContain("— used")
  expect(visible).not.toMatch(/NaN|Infinity|\b0% used|100% used|The model changed/)
})

test("the Context source select names an untitled Session the way the rest of the page does, never by its timestamp", () => {
  const html = render({ view: { ...screenshot, title: "New session - 2026-12-26T06:20:00.000Z" } })
  const options = html.slice(html.indexOf('id="focus-context-source"'), html.indexOf("</select>"))
  expect(text(options)).toContain("New session")
  expect(options).not.toContain("2026-12-26T")
})

test("compact Context preserves space for the first category after the open tool results", async () => {
  const css = await Bun.file(`${import.meta.dir}/focus-context.css`).text()
  expect(css).toMatch(/#focus-context-group-tools\s*\{[^}]*scroll-margin-block-end:\s*var\(--yc-space-10\)/)
  expect(css).toMatch(/@media\s*\(max-height:\s*845px\)[\s\S]*\.focus-context__plot-wrap\s*\{[^}]*block-size:\s*var\(--yc-space-12\)/)
})
