import { expect, test } from "bun:test"
import type { JSX } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { boundContextHistory, contextHistoryLimit, createSessionView, readSnapshot } from "../projection"
import { createRemoteStore, type RemoteStoreState } from "../store"
import { FocusContext } from "./focus-context"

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
  expect(visible).not.toMatch(/Not reported|costCoverage|observedGenerationDurationNs|incomplete|unreported/i)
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
  const snapshot = readSnapshot({ messages: [assistant("a1", 1_000, 100_000), { type: "assistant", id: "a2", time: { created: 1_500, completed: 2_000 } }, { type: "compaction", id: "c1", status: "completed", time: { created: 2_500, completed: 3_000 } }, assistant("a3", 4_000, 50_000)] })
  expect(snapshot?.contextHistory).toEqual([
    { at: 1_000, used: 100_010, limit: 500_000, model: "openai/gpt-synthetic" },
    { at: 2_000, model: undefined },
    { at: 3_000, compaction: true },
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
