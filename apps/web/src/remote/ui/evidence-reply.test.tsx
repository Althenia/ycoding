import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { createSessionView, readMessageList } from "../projection"
import { answerProse } from "./intelligent/answer"
import { EvidenceReading } from "./evidence-desk"
import { evidenceHistory, evidenceReference } from "./evidence-model"
import { promptUnits } from "./prompt-units"
import { transcriptContextMessages } from "./shell-model"
import { swimlanes } from "./timeline-model"

const block = JSON.stringify({ v: 2, op: "create", id: "rollout", kind: "simulator", title: "Team rollout", fallback: "120 people over 7 days", inputs: [{ id: "people", type: "slider", label: "People", min: 10, max: 500, step: 10, default: 120 }], nodes: [], views: [{ id: "vals", type: "values", items: ["people"] }] })
const reply = (body: string) => `Staged invite plan:\n\`\`\`ycoding-ui\n${body}\n\`\`\``
const messages = (text: string) => readMessageList({ data: [
  { id: "msg_ask", type: "user", time: { created: 1000 }, text: "Plan the rollout" },
  { id: "msg_answer", type: "assistant", agent: "god", model: { id: "m", providerID: "p" }, time: { created: 2000, completed: 3000 }, content: [{ type: "text", text }] },
] })
const recorded = (text: string) => {
  const view = { ...createSessionView("ses_fixture"), sourceEpoch: "one", messages: messages(text) }
  const nodes = swimlanes({ messages: view.messages, units: promptUnits(view.messages), changes: [], tasks: [], gates: [] }).nodes
  return evidenceHistory(view, nodes).find(item => item.node.kind === "reply")!
}
const shown = (text: string) => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
  const html = renderToString(() => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
    <EvidenceReading desk={{ marked: item => item, mark: () => {} }} item={recorded(text)} label="Reply" stale={false} />
  </RemoteProvider>)
  if (previous) Object.defineProperty(globalThis, "window", previous)
  else Reflect.deleteProperty(globalThis, "window")
  return html
}

test("recorded evidence shows a reply's view as the transcript does, never its JSON", () => {
  const html = shown(reply(block))
  expect(html).toContain("Staged invite plan:")
  expect(html).toContain("intelligent-block")
  expect(html).toContain("Team rollout")
  expect(html).not.toContain("ycoding-ui")
  expect(html).not.toContain("&quot;op&quot;")
})

test("recorded evidence states why an invalid view cannot be shown, without its JSON", () => {
  const html = shown(reply('{"v":2,"op":"create","id":"broken"'))
  expect(html).toContain("Staged invite plan:")
  expect(html).not.toContain("ycoding-ui")
  expect(html).toContain("Malformed UI component")
  expect(html).not.toContain("&quot;op&quot;")
  expect(html).not.toContain("&quot;id&quot;")
  expect(html).not.toContain("Component source")
})

test("one unsupported sibling leaves both accepted components readable without the rejected source", () => {
  const chart = { v: 1, id: "times", kind: "chart", title: "Duration", text: "Measured times", columns: ["Build", "Seconds"], rows: [["Bundle", "18"]] }
  const calculation = { ...chart, id: "batch", kind: "artifact", title: "Time saved", operation: "multiply" }
  const html = shown(reply([JSON.stringify(chart), JSON.stringify(calculation), '{"v":2}'].join("\n")))
  expect(html.match(/data-component="[^"]+"/g)).toEqual(['data-component="times"', 'data-component="batch"'])
  expect(html).toContain("Unsupported UI component")
  expect(html).toContain('aria-label="Parameter"')
  expect(html).not.toContain("Component source")
  expect(html).not.toContain("&quot;v&quot;")
})

test("places without room for a view print the reply's fallback text", () => {
  const item = recorded(reply(block))
  const places = [answerProse(reply(block)), evidenceReference(item)?.excerpt, transcriptContextMessages(messages(reply(block))).at(-1)?.summary]
  for (const text of places) {
    expect(text).toContain("120 people over 7 days")
    expect(text).not.toContain("ycoding-ui")
    expect(text).not.toContain('"op"')
  }
  expect(answerProse(reply(block), true)).toBe("Staged invite plan:")
  expect(answerProse('```ycoding-ui\n{"v":2,"op":"create"')).toBe("Partial UI composition")
})
