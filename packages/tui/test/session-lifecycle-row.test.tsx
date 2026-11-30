import { foldRecallEvents } from "@ycoding-ai/client/cue-recall"
/** @jsxImportSource @opentui/solid */
import { testRender } from "@opentui/solid"
import { expect, test } from "bun:test"
import { For } from "solid-js"
import { foldLifecycleEvent, foldLifecycleEvents } from "@ycoding-ai/client/lifecycle"
import { SessionLifecycleRow } from "../src/routes/session/lifecycle-row"
import { reduceSessionRows } from "../src/routes/session/rows"
import { TestTuiContexts } from "./fixture/tui-environment"
import { createTuiResolvedConfig } from "./fixture/tui-runtime"

const recorded = (id: string, created: number, decision: string, basis: string) => ({
  type: "session.lifecycle.recorded",
  id,
  created,
  data: { sessionID: "ses_a", step: 2, decision, basis, recovery: decision === "recover", recalled: false },
})
const entry = foldLifecycleEvents([recorded("life_1", 20, "recover", "silent")]).entries[0]!

async function render(entries: readonly (typeof entry)[] = [entry]) {
  const [{ ConfigProvider }, { ThemeProvider }] = await Promise.all([import("../src/config"), import("../src/context/theme")])
  const app = await testRender(
    () => (
      <TestTuiContexts>
        <ConfigProvider config={createTuiResolvedConfig({ animations: false })}>
          <ThemeProvider mode="dark" source={{ discover: () => Promise.resolve({}) }}>
            <For each={entries}>{(item) => <SessionLifecycleRow entry={item} />}</For>
          </ThemeProvider>
        </ConfigProvider>
      </TestTuiContexts>
    ),
    { width: 120, height: 40 },
  )
  app.renderer.start()
  await app.waitForFrame((frame) => frame.includes("Retried for a reply"))
  return app
}

test("lifecycle row starts collapsed and expands to the recorded details", async () => {
  const app = await render()
  try {
    const frame = app.captureCharFrame()
    expect(frame).toContain("↻")
    expect(frame).toContain("step 2 · no reply")
    expect(frame).not.toContain("recall injected")
    const line = frame.split("\n").findIndex((text) => text.includes("Retried for a reply"))
    await app.mockMouse.click(4, line)
    await app.waitForFrame((next) => next.includes("recall injected"))
    const expanded = app.captureCharFrame()
    for (const text of ["decision recover", "ending no reply", "recovery step yes", "recall injected no"]) expect(expanded).toContain(text)
  } finally {
    app.renderer.destroy()
  }
})

test("mixed history and incoming events hide harness rows without dropping lifecycle records", async () => {
  const messages = [
    { type: "user", id: "first", text: "Q", time: { created: 10 } },
    { type: "assistant", id: "reply", agent: "build", model: { providerID: "p", id: "m" }, content: [{ type: "text", text: "Answer", time: { created: 30 } }], time: { created: 30 } },
  ] as never
  const history = foldLifecycleEvents([
    recorded("life_1", 20, "recover", "silent"),
    recorded("life_2", 21, "continue", "tool_results"),
    recorded("life_3", 22, "complete", "answered"),
    { type: "session.harness.proposed", id: "harness_history", created: 19, data: { sessionID: "ses_a", candidates: 2 } },
  ])
  const incoming = [
    { type: "session.harness.adopted", id: "harness_incoming", created: 39, data: { sessionID: "ses_a", version: "v2", parent: "v1" } },
    recorded("life_4", 40, "complete", "truncated"),
  ].reduce(foldLifecycleEvent, history)
  const recall = foldRecallEvents([{
    type: "session.recall.recorded", id: "recall_history", created: 18, data: {
      sessionID: "ses_a", key: "turn-one", trigger: "prompt", methods: ["bm25"], outcome: "injected", elapsedMs: 1, injectedTokens: 5,
      items: [{ kind: "memory", id: "build/linker", stage: "injected", method: "bm25", reason: "matched", source: { id: "memory:repository/build/linker", revision: "r1" } }],
    },
  }]).entries
  const assemble = ({ entries }: typeof history) => reduceSessionRows(messages, new Set(), false, undefined, recall, entries)
  const historicalRows = assemble(history)
  const liveRows = assemble(incoming)
  const rowIDs = (rows: typeof liveRows) => rows.map((row) => row.type === "lifecycle" ? row.entry.id : row.type === "message" ? row.messageID : row.type)

  expect(history.entries.map(({ id, kind }) => [id, kind])).toContainEqual(["harness_history", "harness"])
  expect(incoming.entries.filter(({ kind }) => kind === "harness").map(({ id }) => id)).toEqual(["harness_history", "harness_incoming"])
  expect([rowIDs(historicalRows), rowIDs(liveRows)]).toEqual([
    ["first", "recall", "life_1", "part"],
    ["first", "recall", "life_1", "part", "life_4"],
  ])
  const app = await render(liveRows.flatMap((row) => row.type === "lifecycle" ? [row.entry] : []))
  try {
    const frame = app.captureCharFrame()
    expect(frame).toContain("Retried for a reply")
    expect(frame).toContain("Stopped at the output limit")
    expect(frame).not.toContain("harness")
  } finally {
    app.renderer.destroy()
  }
})
