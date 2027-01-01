import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../../../context"
import { createRemoteHttp } from "../../../http"
import { createSessionView, readCapturedChangesPage, readMessageList, type SessionView } from "../../../projection"
import { createRemoteStore } from "../../../store"
import { createAtelierView } from "../../atelier-view"
import { computePatchHash } from "../../focus-changes"
import { createReadingRoom } from "../../reading-room"
import type { PhoneProps, PhoneTarget } from "../contract"
import { Changes } from "./changes"
import { Evidence } from "./evidence"

const sessionID = "ses_review"
const path = "src/reply.txt"
const first = "@@ -1 +1 @@\n-before\n+SelectedEdit"
const second = "@@ -3 +3 @@\n-old\n+OtherEdit"
const patch = (diff: string, file = path) => ({ file, patch: diff, status: "modified", additions: 1, deletions: 1 })
const tool = (id: string, files: readonly unknown[], name = "edit", status = "completed") => ({
  type: "tool", id, name, time: { created: 2, completed: 3 }, state: { status, input: { path }, structured: { files }, content: [{ type: "text", text: `Result of ${id}` }] },
})
const assistant = (id: string, content: readonly unknown[]) => ({ type: "assistant", id, time: { created: 2, completed: 4 }, agent: "builder", model: { id: "m", providerID: "p" }, content })
const captured = (placementMessageID: string, diffs: readonly string[], file = path) => ({
  placementMessageID, path: file, additions: diffs.length, deletions: diffs.length, status: "modified" as const,
  files: diffs.map(diff => ({ path: file, diff, additions: 1, deletions: 1, status: "modified" as const })),
})
const view = (replies: readonly unknown[], changes: readonly unknown[]): SessionView => ({
  ...createSessionView(sessionID), sourceEpoch: "source-a",
  messages: readMessageList({ data: [{ type: "user", id: "msg_prompt", text: "Change the reply", time: { created: 1 } }, ...replies] }),
  capturedChanges: readCapturedChangesPage({ data: changes })!.data,
})
const request = { sessionID, messageID: "msg_edit", callID: "selected", itemID: "tool:selected", revision: "source-a" }
const selected = tool("selected", [patch(first)])
const unexpected = (): never => { throw new Error("Inspecting a recorded patch must not start another operation") }

function render(input: SessionView, target: PhoneTarget = request, id: "tool" | "diff" = "tool") {
  const prior = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: unexpected })
  store.container.setState(state => ({ ...state, activeDeviceID: "dev_test", activeSessionID: input.id, view: input,
    selectedSessionInfo: { id: input.id, directory: "/work", title: "Review", updatedAt: 4, archived: false },
    connection: { kind: "connected", deviceName: "Local" }, transport: { kind: "open" }, live: { status: "live", sessionID: input.id, verified: true },
  }))
  const Page = () => {
    const props: PhoneProps = {
      id, target, reader: createReadingRoom(createAtelierView(() => false, null), () => true, () => true),
      go: unexpected, tab: unexpected, back: unexpected, showSheet: unexpected, newChat: unexpected, openSession: unexpected,
      notify: unexpected, draft: unexpected, connect: unexpected, dots: unexpected,
      get projects() { return unexpected() }, get office() { return unexpected() }, get inbox() { return unexpected() },
      get meeting() { return unexpected() }, get meetingDraft() { return unexpected() },
    }
    return id === "tool" ? Evidence(props) : Changes(props)
  }
  try {
    return renderToString(() => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}><Page/></RemoteProvider>)
  } finally {
    store.dispose()
    if (prior) Object.defineProperty(globalThis, "window", prior)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

test("Tool details links the selected call's patch even when the last assistant owns its placement", () => {
  const html = render(view([assistant("msg_edit", [selected]), assistant("msg_end", [{ type: "text", text: "Done" }])], [captured("msg_end", [first])]))
  expect(html).toContain("Result of selected")
  expect(html).toContain(`aria-description="${path} · Open"`)
})

test("Tool details never borrows another call's file, even on the same message or with identical diff text", () => {
  const sibling = "src/sibling.txt"
  const html = render(view([assistant("msg_edit", [selected, tool("sibling", [patch(first, sibling)])])], [captured("msg_edit", [first], sibling), captured("msg_edit", [first])]))
  expect(html).toContain(`aria-description="${path} · Open"`)
  expect(html).not.toContain(sibling)
})

test("A missing, failed, ambiguous or replaced patch cannot link to a different captured revision", () => {
  for (const call of [tool("selected", []), tool("selected", [patch(second)]), tool("selected", [patch(first)], "edit", "error"), tool("selected", [patch(first)], "shell")]) {
    const html = render(view([assistant("msg_edit", [call])], [captured("msg_edit", [first])]))
    expect(html).toContain('data-call-id="selected"')
    expect(html).not.toContain('aria-label="Source file"')
  }
  for (const changes of [[captured("msg_edit", [first, first])], [captured("msg_edit", [first]), captured("msg_edit", [first])]]) {
    expect(render(view([assistant("msg_edit", [selected])], changes))).not.toContain('aria-label="Source file"')
  }
})

test("An identical edit in another prompt cannot supply the missing patch", () => {
  const input = view([assistant("msg_edit", [selected]), { type: "user", id: "msg_next", text: "Retry", time: { created: 5 } }, assistant("msg_later", [selected])], [captured("msg_later", [first])])
  expect(render(input)).not.toContain('aria-label="Source file"')
  expect(render(input, { ...request, messageID: "msg_later" })).toContain(`aria-description="${path} · Open"`)
})

test("A diff route scoped to a missing call cannot fall back to a real group with a matching path and revision", () => {
  const group = captured("msg_edit", [first])
  const input = view([assistant("msg_edit", [selected])], [group])
  const target = { sessionID, messageID: "msg_edit", file: path, revision: computePatchHash(group) }
  const html = render(input, { ...target, callID: "removed" }, "diff")
  expect(html).not.toContain("SelectedEdit")
  expect(html).toContain("no longer available")
  const ordinary = render(input, target, "diff")
  expect(ordinary).toContain("SelectedEdit")
  expect(ordinary).toContain("Mark reviewed")
})

function openedRevision(input: SessionView) {
  const html = render(input)
  const revision = html.match(/data-revision="([^"]+)"/)?.[1]?.replaceAll("&quot;", '"')
  expect(revision).toBeTruthy()
  return { ...request, file: path, revision }
}

test("A tool diff shows only its own hunk, never the other edit or a review of the entire group", () => {
  const input = view([assistant("msg_edit", [selected, tool("sibling", [patch(second)])]), assistant("msg_end", [{ type: "text", text: "Done" }])], [captured("msg_end", [second, first]), captured("msg_end", [second], "src/unrelated.txt")])
  const target = openedRevision(input)
  const html = render(input, target, "diff")
  expect(html).toContain("SelectedEdit")
  expect(html).toContain("+1  −1")
  expect(html).not.toContain("OtherEdit")
  expect(html).not.toContain("src/unrelated.txt")
  expect(html).not.toContain("Mark reviewed")
  expect(html).toContain("Review full file")
  expect(html).toContain("Return to source")
  expect(html).toContain("Copy diff")
})

test("Opening a retained source link checks the call and source epoch again, even with the same captured patch", () => {
  const changes = [captured("msg_edit", [first])]
  const input = view([assistant("msg_edit", [selected])], changes)
  const target = openedRevision(input)
  expect(render(input, target, "diff")).toContain("Mark reviewed")
  for (const revised of [
    { ...input, sourceEpoch: "source-b" },
    view([assistant("msg_edit", [tool("other", [patch(first)])])], changes),
    view([assistant("msg_edit", [tool("selected", [patch(second)])])], changes),
    view([assistant("msg_edit", [selected, selected])], changes),
    view([assistant("msg_edit", [selected])], [captured("msg_edit", [second])]),
  ]) {
    const html = render(revised, target, "diff")
    expect(html).toContain("no longer available")
    expect(html).not.toContain("SelectedEdit")
    expect(html).not.toContain("OtherEdit")
    expect(html).not.toContain("Attach captured file")
  }
})

test("A multi-file patch and a nested edit expose their recorded paths, not their neighboring calls", () => {
  const other = "src/other.txt"
  const inputs = [patch(first), patch(second, other)]
  const nested = { ...tool("selected", [], "execute"), state: { status: "completed", input: {}, content: [], structured: { toolCalls: [
    { id: "call_ok", name: "write", status: "completed", structured: { files: [patch(first)] } },
    { id: "call_failed", name: "edit", status: "error", structured: { files: [patch(second, other)] } },
  ] } } }
  const changes = [captured("msg_edit", [first]), captured("msg_edit", [second], other)]
  for (const name of ["patch", "apply_patch"]) {
    const html = render(view([assistant("msg_edit", [tool("selected", inputs, name)])], changes))
    expect(html).toContain(`aria-description="${path} · Open"`)
    expect(html).toContain(`aria-description="${other} · Open"`)
  }
  const html = render(view([assistant("msg_edit", [nested])], changes))
  expect(html).toContain(`aria-description="${path} · Open"`)
  expect(html).not.toContain(`aria-description="${other} · Open"`)
})

test("A new final reply can move a captured group without changing the selected attempt", () => {
  const input = view([assistant("msg_edit", [selected])], [captured("msg_edit", [first])])
  const target = openedRevision(input)
  const revised = view([assistant("msg_edit", [selected]), assistant("msg_end", [{ type: "text", text: "Done" }])], [captured("msg_end", [first])])
  const html = render(revised, target, "diff")
  expect(html).toContain("SelectedEdit")
  expect(html).not.toContain("no longer available")
})

test("Incomplete tool targets never open a full file by matching only the message and hash", () => {
  const group = captured("msg_edit", [first])
  const input = view([assistant("msg_edit", [selected])], [group])
  const html = render(input, { sessionID, messageID: "msg_edit", itemID: "tool:selected", file: path, revision: computePatchHash(group) }, "diff")
  expect(html).toContain("no longer available")
  expect(html).not.toContain("SelectedEdit")
})
