import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { declarationsWhere, parseStylesheet } from "../../styles/css-rules"
import { RemoteProvider } from "../context"
import { createRemoteStore } from "../store"
import { createRemoteHttp } from "../http"
import { createSessionView } from "../projection"
import { encodeScenarioContent, scenarioKey } from "../scenario-sync"
import type { BoardChanges } from "./board-model"
import type { PromptUnit } from "./prompt-units"
import { SessionBoardLanes } from "./session-board-lanes"

function withWindow(run: () => void) {
  const prev = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  try { run() } finally {
    if (prev) Object.defineProperty(globalThis, "window", prev)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

const sampleUnits: readonly PromptUnit[] = [
  {
    id: "u1", promptID: "u1", prompt: "Inspect relay reconnect", attachments: [], messageIDs: ["u1", "a1"],
    status: "done", steps: 1, tools: 1, children: [], shells: [], recent: [],
    final: { messageID: "a1", ordinal: 0, text: "Reconnect resets stale track state." },
  },
  {
    id: "u2", promptID: "u2", prompt: "Review the backoff cap", attachments: [], messageIDs: ["u2", "a2"],
    status: "done", steps: 2, tools: 1, children: [], shells: [], recent: [{ callID: "t1", summary: "Read retry.rs", tone: "success" }],
    final: { messageID: "a2", ordinal: 0, text: "Capped retry delay at MAX_DELAY." },
  },
]

const sampleChanges: readonly BoardChanges[] = [
  {
    placementMessageID: "u2",
    files: [{ path: "apps/runtime/src/retry.rs", additions: 4, deletions: 1, diff: "@@ -1,2 +1,2 @@\n-old()\n+self.backoff.next().min(MAX_DELAY)" }],
  },
]

describe("populated SessionBoard v3 lanes (02.png)", () => {
  test("renders Conversation, Working result, and Saved lanes with real units and diffs and no placeholder items", () => {
    withWindow(() => {
      const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
      try {
        const html = renderToString(() => (
          <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
            <SessionBoardLanes
              title="Backoff review"
              units={sampleUnits}
              changes={sampleChanges}
              pendingCount={1}
              olderHistory={true}
              olderLoading={false}
              zoom={1}
              onOpenUnit={() => {}}
              onLoadOlder={() => {}}
              onJumpPending={() => {}}
              onJumpWorkflow={() => {}}
            />
          </RemoteProvider>
        ))
        expect(html).toContain('data-board-lane="conversation"')
        expect(html).toContain(">Conversation<")
        expect(html).toContain('data-board-lane="result"')
        expect(html).toContain(">Working result<")
        expect(html).toContain('data-board-lane="saved"')
        expect(html).toContain(">Saved<")
        expect(html).toContain("Inspect relay reconnect")
        expect(html).toContain("Review the backoff cap")
        expect(html).toContain("Capped retry delay at MAX_DELAY.")
        expect(html).toContain("apps/runtime/src/retry.rs")
        expect(html).toContain("1 pending request")
        expect(html).toContain("Load older history")
        expect(html).toContain("Workflow")
        expect(html).toContain('data-action="board-sessions"')
        expect(html).not.toContain("Bicycle assembly")
        expect(html).not.toContain("Design lab")
      } finally {
        store.dispose()
      }
    })
  })

  test("shows an honest empty Saved lane when no saved scenarios or diffs exist", () => {
    withWindow(() => {
      const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
      try {
        const html = renderToString(() => (
          <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
            <SessionBoardLanes
              title="Clean thread"
              units={sampleUnits.slice(0, 1)}
              changes={[]}
              pendingCount={0}
              olderHistory={false}
              olderLoading={false}
              zoom={0.85}
              onOpenUnit={() => {}}
              onLoadOlder={() => {}}
              onJumpPending={() => {}}
              onJumpWorkflow={() => {}}
            />
          </RemoteProvider>
        ))
        expect(html).toContain('data-detail="overview"')
        expect(html).toContain("No saved scenarios or diffs yet.")
        expect(html).not.toContain("pending request")
        expect(html).not.toContain("Load older history")
      } finally {
        store.dispose()
      }
    })
  })

  test("renders real shared saved scenarios from existing scenario store inside the Saved lane", () => {
    withWindow(() => {
      const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
      try {
        const text = [
          "Rollout plan",
          "```ycoding-ui",
          '{"v":2,"op":"create","id":"rollout","kind":"simulator","title":"Beta rollout","fallback":"Beta rollout","inputs":[{"id":"count","type":"slider","label":"Count","min":0,"max":100,"step":1,"default":50}],"nodes":[{"id":"total","label":"Total","expr":{"ref":"count"}}],"views":[{"id":"r","type":"values","items":["total"]}]}',
          "```",
        ].join("\n")
        const unit: PromptUnit = {
          id: "u_ui", promptID: "u_ui", prompt: "Compare rollout scenarios", attachments: [], messageIDs: ["u_ui", "a_ui"],
          status: "done", steps: 1, tools: 0, children: [], shells: [], recent: [],
          final: { messageID: "a_ui", ordinal: 0, text },
        }
        const key = { messageID: "a_ui", part: 0, blockID: "rollout" }
        store.container.setState((current) => ({
          ...current,
          view: {
            ...createSessionView("ses_1"),
            scenarios: {
              [scenarioKey(key)]: {
                ...key,
                head: 1,
                current: "scn_1",
                entries: [{
                  id: "scn_1",
                  action: "save",
                  label: "Monday cohort",
                  revision: 1,
                  created: 1,
                  content: encodeScenarioContent({
                    values: { count: 50 },
                    inputs: [{ id: "count", label: "Count", text: "50" }],
                    result: { id: "r", label: "Total", value: "50", amount: 50 },
                  }),
                }],
              },
            },
          },
        }))
        const html = renderToString(() => (
          <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
            <SessionBoardLanes
              title="Rollout"
              units={[unit]}
              changes={[]}
              pendingCount={0}
              olderHistory={false}
              olderLoading={false}
              zoom={1.15}
              onOpenUnit={() => {}}
              onLoadOlder={() => {}}
              onJumpPending={() => {}}
              onJumpWorkflow={() => {}}
            />
          </RemoteProvider>
        ))
        expect(html).toContain('data-detail="detail"')
        expect(html).toContain("Monday cohort")
        expect(html).toContain("Open prompt view")
        expect(html).not.toContain("No saved scenarios or diffs yet.")
        expect(html).toMatch(/<button[^>]*class="[^"]*session-board__saved-btn[^"]*"[^>]*>[\s\S]*Monday cohort/)
      } finally {
        store.dispose()
      }
    })
  })

  test("shows Open prompt view and interactive file rows in Saved without dead static entries", () => {
    withWindow(() => {
      const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
      try {
        const text = [
          "Interactive check",
          "```ycoding-ui",
          '{"v":2,"op":"create","id":"sim","kind":"simulator","title":"Budget sim","fallback":"Budget sim","inputs":[{"id":"n","type":"slider","label":"Count","min":0,"max":10,"step":1,"default":5}],"nodes":[{"id":"out","label":"Out","expr":{"ref":"n"}}],"views":[{"id":"r","type":"values","items":["out"]}]}',
          "```",
        ].join("\n")
        const unit: PromptUnit = {
          id: "u_only_typed", promptID: "u_only_typed", prompt: "Model budget", attachments: [], messageIDs: ["u_only_typed", "a_only_typed"],
          status: "done", steps: 1, tools: 0, children: [], shells: [], recent: [],
          final: { messageID: "a_only_typed", ordinal: 0, text },
        }
        const onlyTypedHtml = renderToString(() => (
          <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
            <SessionBoardLanes
              title="Budget"
              units={[unit]}
              changes={[]}
              pendingCount={0}
              olderHistory={false}
              olderLoading={false}
              zoom={1}
              onOpenUnit={() => {}}
              onLoadOlder={() => {}}
              onJumpPending={() => {}}
              onJumpWorkflow={() => {}}
            />
          </RemoteProvider>
        ))
        expect(onlyTypedHtml).toContain('data-action="open-prompt-view"')
        expect(onlyTypedHtml).toContain("Open prompt view")
        expect(onlyTypedHtml).toContain("No saved scenarios or diffs yet.")

        const withFileHtml = renderToString(() => (
          <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
            <SessionBoardLanes
              title="Backoff review"
              units={sampleUnits}
              changes={sampleChanges}
              pendingCount={0}
              olderHistory={false}
              olderLoading={false}
              zoom={1}
              onOpenUnit={() => {}}
              onLoadOlder={() => {}}
              onJumpPending={() => {}}
              onJumpWorkflow={() => {}}
            />
          </RemoteProvider>
        ))
        expect(withFileHtml).toMatch(/<button[^>]*class="[^"]*session-board__saved-btn[^"]*"[^>]*>[\s\S]*apps\/runtime\/src\/retry\.rs/)
      } finally {
        store.dispose()
      }
    })
  })

  test("session-board.tsx mounts SessionBoardLanes only when populated and retains CanvasView", async () => {
    const source = await Bun.file(new URL("./session-board.tsx", import.meta.url)).text()
    expect(source).toContain("SessionBoardLanes")
    expect(source).toContain("units().length > 0")
    expect(source).toContain("<CanvasView")
    expect(source).toContain("zoom={props.zoom}")
  })

  test("session-board-lanes.css matches reference 02.png three-lane proportions, equal heights, inherited app font and responsive stack", async () => {
    const css = await Bun.file(new URL("./session-board-lanes.css", import.meta.url)).text()
    const sheet = parseStylesheet("session-board-lanes.css", css)
    const lanes = declarationsWhere(sheet, (rule) => rule.header === ".session-board__lanes" && rule.conditions.length === 0)
    expect(lanes["grid-template-columns"]).toBe("minmax(190px, 1fr) minmax(0, 2.2fr) minmax(185px, 0.9fr)")
    expect(lanes["gap"]).toBe("18px")
    expect(lanes["align-items"]).toBe("stretch")
    const lane = declarationsWhere(sheet, (rule) => rule.header === ".session-board__lane" && rule.conditions.length === 0)
    expect(lane["border-radius"]).toBe("var(--yc-radius-composer)")
    expect(lane["grid-template-columns"]).toBe("minmax(0, 1fr)")
    for (const listSel of [".session-board__prompts", ".session-board__sublist", ".session-board__saved-list", ".session-board__diff", ".session-board__tools"]) {
      expect(declarationsWhere(sheet, (rule) => rule.header === listSel && rule.conditions.length === 0)["grid-template-columns"]).toBe("minmax(0, 1fr)")
    }
    expect(declarationsWhere(sheet, (rule) => rule.header === ".session-board__lane--result" && rule.conditions.some((c) => c.includes("740px")))["grid-row"]).toBe("1")
    for (const selector of [
      ".session-board__title",
      ".session-board__lane-title",
      ".session-board__prompt-btn",
      ".session-board__prose",
      ".session-board__saved-btn strong",
      ".session-board__empty",
    ]) {
      const decls = declarationsWhere(sheet, (rule) => rule.header === selector && rule.conditions.length === 0)
      expect(decls["font"] ?? "").not.toContain("--yc-font-sans")
      expect(decls["font-family"] ?? "").not.toContain("--yc-font-sans")
    }
    expect(declarationsWhere(sheet, (rule) => rule.header.includes(".session-board__saved-btn") && rule.conditions.some((c) => c.includes("coarse")))["min-block-size"]).toBe("var(--yc-hit-min)")
  })
})

const boardWith = (tasks: readonly unknown[], units: readonly PromptUnit[]) => {
  let html = ""
  withWindow(() => {
    const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
    try {
      store.container.setState((current) => ({ ...current, team: { ...current.team, tasks, shells: [] } as unknown as typeof current.team }))
      html = renderToString(() => (
        <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
          <SessionBoardLanes title="Release planning" units={units} changes={[]} pendingCount={0} olderHistory={false} olderLoading={false} zoom={1}
            onOpenUnit={() => {}} onOpenSession={() => {}} onLoadOlder={() => {}} onJumpPending={() => {}} onJumpWorkflow={() => {}} />
        </RemoteProvider>
      ))
    } finally {
      store.dispose()
    }
  })
  return html
}
const runningTask = { sessionID: "ses_atlas", parentID: "ses_root", description: "Verify the release build", agent: "Atlas", state: "running", revision: 1, updatedAt: 1_000, startedAt: Date.now() - 861_500 }

describe("Board live summary", () => {
  test("running work shows the summary with its owner, elapsed time and link in the Working result lane", () => {
    const html = boardWith([runningTask], sampleUnits)
    const lane = html.slice(html.indexOf('data-board-lane="result"'), html.indexOf('data-board-lane="saved"'))
    for (const text of ["focus-scenery", "Verify the release build", "Atlas", "14m 21s", 'data-session-id="ses_atlas"']) expect(lane).toContain(text)
  })

  test("a finished Board keeps its result without a summary", () => {
    const html = boardWith([{ ...runningTask, state: "completed" }], sampleUnits)
    expect(html).not.toContain("focus-scenery")
    expect(html).toContain("Capped retry delay at MAX_DELAY.")
  })

  test("a Board with no prompts and no work draws empty lanes and no summary", () => {
    const html = boardWith([], [])
    expect(html).not.toContain("focus-scenery")
    expect(html).toContain("No saved scenarios or diffs yet.")
  })

  test("the minimap and zoom controls sit under More as ordinary keyboard controls", async () => {
    const source = await Bun.file(new URL("./board.tsx", import.meta.url)).text()
    const at = source.indexOf('<details class="preferences__more canvas__more"><summary>More</summary>')
    const more = source.slice(at, source.indexOf("</details>", at))
    for (const part of ['aria-label="Board minimap"', 'aria-label="Zoom out"', "Reset to 100%", 'aria-label="Zoom in"']) expect(more).toContain(part)
    const css = await Bun.file(new URL("./board.css", import.meta.url)).text()
    expect(css).toContain(".canvas__dock { display:flex; flex-wrap:wrap;")
  })
})
