import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore, type RemoteStoreState } from "../store"
import { ArtifactDock, viewerTab } from "./artifact-dock"
import { WorkspaceFiles } from "./workspace-files"

const files = (page: boolean) => renderToString(() => <WorkspaceFiles
  page={page}
  deviceID="dev_a"
  sessionID="ses_a"
  connected
  initialFiles={[{ path: "VoicePreview.tsx", kind: "file", uri: "/w/VoicePreview.tsx" }, { path: "Release notes.md", kind: "file", uri: "/w/Release notes.md" }]}
  search={async () => ({ status: "ok", files: [] })}
  listDirectory={async () => ({ status: "ok", files: [] })}
  readFile={async () => new Uint8Array()}
  openFile={async () => {}}
/>)

test("the Workspace files page shows the path and each file with its type, without panel controls", () => {
  const html = files(true)
  expect(html).toContain("TypeScript")
  expect(html).toContain("Markdown")
  expect(html).not.toContain('role="treeitem"')
  expect(html).not.toContain('type="search"')
  expect(html).not.toContain("<h3")
})

test("the Session companion keeps its files tree and search", () => {
  const html = files(false)
  expect(html).toContain('role="treeitem"')
  expect(html).toContain('type="search"')
})

function viewer(patch: Partial<RemoteStoreState>) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  try {
    store.container.setState((current) => ({ ...current, ...patch }))
    return renderToString(() => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
      <ArtifactDock page={{ title: "Release evidence", onOpenShelf: () => {} }} />
    </RemoteProvider>)
  } finally {
    store.dispose()
    if (previous) Object.defineProperty(globalThis, "window", previous)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

test("the Artifact viewer page offers only the types the Session has and the shelf", () => {
  const html = viewer({
    activeDeviceID: "dev_a",
    activeSessionID: "ses_a",
    selectedSessionInfo: { id: "ses_a", directory: "/w" } as RemoteStoreState["selectedSessionInfo"],
    connection: { kind: "connected" } as RemoteStoreState["connection"],
    transport: { kind: "open" } as RemoteStoreState["transport"],
    view: { id: "ses_a", messages: [{ kind: "assistant", id: "msg_1", created: 1, parts: [{ kind: "text", ordinal: 0, text: "See [notes](./out/notes.md) and [site](./out/index.html)." }] }] } as unknown as RemoteStoreState["view"],
  })
  expect(html).toContain("Release evidence")
  expect(html).toContain(">Notes</button>")
  expect(html).toContain(">Web</button>")
  expect(html).not.toContain(">Audio</button>")
  expect(html).toContain("Open artifact shelf")
  expect(html).toContain('data-inline="true"')
})

test("a Session with no artifacts still says so and can open a local file", () => {
  const html = viewer({ activeDeviceID: "dev_a", activeSessionID: "ses_a" })
  expect(html).toContain("No artifacts in this Session yet.")
  expect(html).toContain("Open file")
})

test("each artifact kind has one viewer tab", () => {
  expect([viewerTab("markdown"), viewerTab("gif"), viewerTab("audio"), viewerTab("html"), viewerTab("archive")]).toEqual(["Notes", "Image", "Audio", "Web", "Files"])
})

test("screens 96 through 99 stay distinct full pages and bulleted lists show their markers", async () => {
  const shell = await Bun.file(new URL("./shell.tsx", import.meta.url)).text()
  const changes = await Bun.file(new URL("./focus-changes.tsx", import.meta.url)).text()
  expect(shell).toContain('if (screen === 96 || screen === 97 || screen === 98) return { screen, group: "Files & results" }')
  expect(shell).toContain('return { screen: 99, group: "Files & results" }')
  expect(shell).toContain('<Show when={spec().screen === 96}>')
  expect(shell).toContain('<Show when={spec().screen === 97 || spec().screen === 98}>')
  expect(shell).toContain('<FocusChanges room={reader} page={spec().screen === 97 ? 97 : 98}')
  expect(changes).toContain('const section = () => props.page === 97 ? "compare" : props.page === 98 ? "restore" : panelSection()')
  const sheet = await readStylesheet("../remote/ui/transcript.css")
  expect(declarationsWhere(sheet, (rule) => rule.header === ".transcript-md ul")["list-style"]).toBe("disc")
})
