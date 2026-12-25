import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import solidPlugin from "vite-plugin-solid"
import type * as Entry from "../../../test/keyed-pages.entry"
import type { TestNode } from "../../../test/keyed-pages.harness"

const harness = resolve(import.meta.dir, "../../../test/keyed-pages.harness.ts")
const transform = solidPlugin({ solid: { generate: "universal", moduleName: harness }, hot: false }).transform
if (typeof transform !== "function") throw new Error("The Solid compiler must provide a transform hook")
const compile: OmitThisParameter<typeof transform> = transform

let directory = ""
let pages: typeof Entry

beforeAll(async () => {
  directory = await mkdtemp(join(tmpdir(), "keyed-pages-"))
  const built = await Bun.build({
    entrypoints: [resolve(import.meta.dir, "../../../test/keyed-pages.entry.ts")],
    outdir: directory,
    target: "browser",
    plugins: [{
      name: "keyed-pages",
      setup(build) {
        build.onResolve({ filter: /^\.\.\/context$|ui\/icon$|^\.\/workspace-overview$/ }, () => ({ path: harness }))
        build.onLoad({ filter: /\.css$/ }, () => ({ contents: "", loader: "js" }))
        build.onLoad({ filter: /\.tsx$/ }, async (args) => {
          const result = await compile(await Bun.file(args.path).text(), args.path)
          if (!result || typeof result === "string" || !result.code) throw new Error(`Solid did not compile ${args.path}`)
          return { contents: result.code, loader: "ts" }
        })
      },
    }],
  })
  if (!built.success) throw new AggregateError(built.logs, "The page bundle did not build")
  pages = await import(built.outputs[0]!.path)
})

afterAll(() => rm(directory, { recursive: true, force: true }))

const all = (root: TestNode, tag: string): TestNode[] => [...(root.tag === tag ? [root] : []), ...root.children.flatMap((child) => all(child, tag))]
const text = (root: TestNode): string => root.tag === "#text" ? root.text : root.children.map(text).join("")

function mount(page: "CueRecallPage" | "PendingMessagesPage" | "PromptMapPage", state: Record<string, unknown>) {
  pages.update(state)
  const root = pages.createRoot()
  const component = pages[page] as unknown as (props: object) => TestNode
  const dispose = pages.render(() => pages.createComponent(component, {}), root)
  return { root, dispose }
}

const recall = (message: string, ...ids: string[]) => ({
  kind: "recall", id: message, created: 1,
  entry: {
    id: message, key: message, created: 1, trigger: "auto", methods: ["bm25"], outcome: "injected", elapsedMs: 1, injectedTokens: 5,
    items: ids.map((id) => ({ kind: "memory", id, stage: "injected", method: "bm25", reason: "matched", source: { id: `concepts/${id}`, revision: "1" } })),
  },
})
const session = (messages: unknown[]) => ({ activeSessionID: "ses_a", mutations: [], drafts: {}, view: { id: "ses_a", title: "Recall", messages,
  recall: { cues: {}, whole: true, entries: messages.flatMap((message) => { const row = message as { readonly kind: string; readonly entry?: unknown }; return row.kind === "recall" ? [row.entry] : [] }) } } })

test("an opened recall source stays open and focused while the Session updates", () => {
  const { root, dispose } = mount("CueRecallPage", session([recall("msg_2", "alpha", "beta")]))
  const source = (name: string) => all(root, "details").find((row) => text(all(row, "summary")[0]!) === `memory ${name}`)
  const opened = source("beta")!
  const summary = all(opened, "summary")[0]!
  opened.props.open = true
  pages.focus(summary)

  pages.update(session([recall("msg_2", "alpha", "beta"), recall("msg_3", "gamma")]))
  pages.update(session([recall("msg_1", "older"), recall("msg_2", "alpha", "beta"), recall("msg_3", "gamma")]))

  expect(source("beta")).toBe(opened)
  expect(pages.focusedNode()).toBe(summary)
  expect(all(root, "details").map((row) => [text(all(row, "summary")[0]!), row.props.open === true])).toEqual([
    ["memory older", false], ["memory alpha", false], ["memory beta", true], ["memory gamma", false],
  ])
  dispose()
})

test("a queued message being edited keeps its field and focus while the Session updates", () => {
  const queued = (id: string, value: string) => ({ kind: "user", id, state: "pending", delivery: "queue", text: value, created: 1 })
  const { root, dispose } = mount("PendingMessagesPage", session([queued("msg_a", "first")]))
  const field = all(root, "input")[0]!
  pages.focus(field)

  pages.update(session([queued("msg_a", "first"), queued("msg_b", "second")]))

  expect(all(root, "input")[0]).toBe(field)
  expect(pages.focusedNode()).toBe(field)
  expect(all(root, "input").map((input) => input.props.value)).toEqual(["first", "second"])
  dispose()
})

test("a focused prompt stays focused when the next prompt arrives", () => {
  const prompt = (id: string, value: string) => ({ kind: "user", id, text: value, created: 1 })
  const { root, dispose } = mount("PromptMapPage", session([prompt("msg_a", "first")]))
  const prompts = () => all(all(root, "ul")[0]!, "button")
  const row = prompts()[0]!
  pages.focus(row)

  pages.update(session([prompt("msg_a", "first"), prompt("msg_b", "second")]))

  expect(prompts()[0]).toBe(row)
  expect(pages.focusedNode()).toBe(row)
  expect(prompts().map(text)).toEqual(["firstTurn 1", "secondTurn 2"])
  dispose()
})

test("the recall list holds every receipt the Session holds, whatever the transcript still shows", () => {
  const rows = ["first", "middle", "last"].map((name) => recall(`msg_${name}`, name))
  const state = session(rows)
  const { root, dispose } = mount("CueRecallPage", { ...state, view: { ...state.view, messages: [rows[0]!, rows[2]!] } })
  expect(all(root, "summary").map(text)).toEqual(["memory first", "memory middle", "memory last"])
  dispose()
})
