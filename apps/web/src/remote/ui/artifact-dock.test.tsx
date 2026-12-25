import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { createRoot, onCleanup } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import type { RemoteMessageView, SessionView } from "../projection"
import { createRemoteStore, type RemoteStoreState } from "../store"
import type { TeamTaskView } from "../team-read"

function renderDock(patch: Partial<RemoteStoreState> = {}): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: () => { throw new Error("Rendering must not connect") },
  })
  try {
    store.container.setState((current) => ({ ...current, ...patch }))
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <ArtifactDockLoader />
      </RemoteProvider>
    ))
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

let cachedDock: typeof import("./artifact-dock") | undefined
function ArtifactDockLoader() {
  if (!cachedDock) throw new Error("artifact-dock module not loaded")
  return <cachedDock.ArtifactDock />
}

const sessionDir = "/workspace/ycoding"

const sampleTask: TeamTaskView = {
  sessionID: "ses_child_verify",
  parentID: "ses_root",
  description: "Verify render output",
  agent: "worker",
  state: "completed",
  revision: 2,
  updatedAt: 1_700_000_000_000,
}

const sampleMessages: readonly RemoteMessageView[] = [
  {
    kind: "assistant",
    id: "msg_1",
    created: 1_700_000_001_000,
    parts: [
      {
        kind: "text",
        ordinal: 0,
        text: "Generated [release report](./reports/summary.html), animation /workspace/ycoding/media/demo.gif, guide docs/guide.md, and note src/main.rs:42 plus source src/app.ts.",
      },
      {
        kind: "tool",
        callID: "call_1",
        name: "write",
        status: "completed",
        input: { path: "reports/metrics.csv" },
        content: [{ kind: "text", text: "Wrote /workspace/ycoding/reports/bundle/" }],
      },
    ],
  },
  {
    kind: "system",
    id: "msg_2",
    created: 1_700_000_002_000,
    text: "Child task completed: ~/.ycoding/data/tasks/ses_child_verify/verification.md and /Users/dev/.ycoding/data/tasks/ses_child_verify/screens/",
  },
  {
    kind: "shell",
    id: "msg_3",
    shellID: "sh_1",
    command: "render-preview",
    status: "exited",
    exit: 0,
    created: 1_700_000_003_000,
    output: {
      text: "Saved /workspace/ycoding/out/clip.mp4",
      cursor: 36,
      size: 36,
      truncated: false,
    },
  },
]

const sampleView: SessionView = {
  id: "ses_root",
  title: "Release verification",
  status: "idle",
  messages: sampleMessages,
  requests: [],
  unhandledEvents: 0,
  capturedChanges: [
    {
      placementMessageID: "msg_1",
      path: "/workspace/ycoding/reports/summary.html",
      additions: 12,
      deletions: 3,
      status: "modified",
      files: [],
    },
    {
      placementMessageID: "msg_1",
      path: "/workspace/ycoding/src/app.ts",
      additions: 4,
      deletions: 1,
      status: "modified",
      files: [],
    },
    {
      placementMessageID: "msg_1",
      path: "/workspace/ycoding/audio/briefing.mp3",
      additions: 1,
      deletions: 0,
      status: "created",
      files: [],
    },
  ],
}

test("collectSessionArtifacts extracts genuine session and child-task artifact links, deduplicates, and excludes source lines", async () => {
  const model = await import("./artifact-dock-model")
  const result = model.collectSessionArtifacts({
    sessionID: "ses_root",
    sessionDirectory: sessionDir,
    messages: sampleMessages,
    capturedChanges: sampleView.capturedChanges,
    tasks: [sampleTask],
  })

  expect(result.session.map((item) => item.path)).toEqual([
    "/workspace/ycoding/reports/summary.html",
    "/workspace/ycoding/media/demo.gif",
    "/workspace/ycoding/docs/guide.md",
    "/workspace/ycoding/reports/metrics.csv",
    "/workspace/ycoding/reports/bundle/",
    "/workspace/ycoding/out/clip.mp4",
    "/workspace/ycoding/audio/briefing.mp3",
  ])
  expect(result.session.find((item) => item.path === "/workspace/ycoding/reports/summary.html")?.changed).toBe(true)
  expect(result.session.find((item) => item.path === "/workspace/ycoding/reports/summary.html")?.label).toBe("release report")
  expect(result.session.find((item) => item.path === "/workspace/ycoding/media/demo.gif")?.kind).toBe("gif")
  expect(result.session.find((item) => item.path === "/workspace/ycoding/reports/bundle/")?.kind).toBe("folder")
  expect(result.session.find((item) => item.path === "/workspace/ycoding/audio/briefing.mp3")?.kind).toBe("audio")
  expect(result.session.some((item) => item.path.includes("src/main.rs"))).toBe(false)
  expect(result.session.some((item) => item.path.includes("src/app.ts"))).toBe(false)

  expect(result.childTasks.map((item) => item.path)).toEqual([
    "~/.ycoding/data/tasks/ses_child_verify/verification.md",
    "/Users/dev/.ycoding/data/tasks/ses_child_verify/screens/",
  ])
  expect(result.childTasks[0]?.ownerSessionID).toBe("ses_child_verify")
  expect(result.childTasks[0]?.ownerLabel).toBe("Verify render output")
  expect(result.childTasks[1]?.kind).toBe("folder")
})

test("collectSessionArtifacts keeps same-session task files under session and handles missing directory safely", async () => {
  const model = await import("./artifact-dock-model")
  const result = model.collectSessionArtifacts({
    sessionID: "ses_root",
    messages: [
      {
        kind: "assistant",
        id: "m1",
        created: 1,
        parts: [{ kind: "text", ordinal: 0, text: "Notes at ~/.ycoding/data/tasks/ses_root/notes.md and ./relative.png" }],
      },
    ],
    tasks: [],
  })
  expect(result.session.map((item) => item.path)).toEqual(["~/.ycoding/data/tasks/ses_root/notes.md"])
  expect(result.childTasks).toEqual([])
})

test("classifyLocalPreview supports media, animated GIFs, SVG, docs, isolated HTML, code/text, and flags unsupported binaries", async () => {
  const model = await import("./artifact-dock-model")
  expect(model.classifyLocalPreview("demo.gif", "").kind).toBe("image")
  expect(model.classifyLocalPreview("chart.svg", "image/svg+xml").kind).toBe("image")
  expect(model.classifyLocalPreview("photo.webp", "").kind).toBe("image")
  expect(model.classifyLocalPreview("voice.mp3", "").kind).toBe("audio")
  expect(model.classifyLocalPreview("clip.webm", "video/webm").kind).toBe("video")
  expect(model.classifyLocalPreview("report.html", "").kind).toBe("html")
  expect(model.classifyLocalPreview("notes.md", "").kind).toBe("markdown")
  expect(model.classifyLocalPreview("metrics.csv", "").kind).toBe("csv")
  expect(model.classifyLocalPreview("rows.tsv", "").kind).toBe("tsv")
  expect(model.classifyLocalPreview("spec.pdf", "").kind).toBe("pdf")
  expect(model.classifyLocalPreview("main.rs", "").kind).toBe("text")
  expect(model.classifyLocalPreview("config.toml", "").kind).toBe("text")
  expect(model.classifyLocalPreview("trace.zip", "application/zip").kind).toBe("unsupported")
  expect(model.classifyLocalPreview("weights.bin", "").kind).toBe("unsupported")
})

test("isolatedLocalHtmlDocument strips meta and base tags, enforces strict CSP, and disables link navigation", async () => {
  const model = await import("./artifact-dock-model")
  const doc = model.isolatedLocalHtmlDocument('<meta http-equiv="refresh" content="0;url=https://evil.test"><base href="https://evil.test/"><h1>Hello</h1><a href="https://evil.test">x</a>')
  expect(doc).toContain("Content-Security-Policy")
  expect(doc).toContain("default-src 'none'")
  expect(doc).toContain("form-action 'none'")
  expect(doc).toContain("a{pointer-events:none}")
  expect(doc).not.toContain('http-equiv="refresh"')
  expect(doc).not.toContain("<base ")
  expect(doc).toContain("<h1>Hello</h1>")
})

test("ArtifactDock renders dock body without outer header/nav/close and never fabricates reference sample entries", async () => {
  cachedDock = await import("./artifact-dock")
  const emptyHtml = renderDock({
    activeDeviceID: "dev_1",
    activeSessionID: "ses_root",
    view: { id: "ses_root", status: "idle", messages: [], requests: [], unhandledEvents: 0 },
  })
  expect(emptyHtml).toContain('class="artifact-dock"')
  expect(emptyHtml).not.toContain("<header")
  expect(emptyHtml).not.toContain("Close Artifacts")
  expect(emptyHtml).not.toContain("Release notes.md")
  expect(emptyHtml).not.toContain("Voice sample")
  expect(emptyHtml).not.toContain("Bicycle assembly")
  expect(emptyHtml).not.toContain("Rollout scenarios")
  expect(emptyHtml).toContain("No artifact links in this Session yet.")
  expect(emptyHtml).toContain("Local previews")
  expect(emptyHtml).toContain("Open file")
  expect(emptyHtml).toContain("Files stay in this tab. Closing or reloading clears them.")
  expect(emptyHtml).toContain('type="file"')
})

test("ArtifactDock renders genuine session and child-task artifact links and ignores stale views from another session", async () => {
  cachedDock = await import("./artifact-dock")
  const html = renderDock({
    activeDeviceID: "dev_1",
    activeSessionID: "ses_root",
    selectedSessionInfo: { id: "ses_root", title: "Release", directory: sessionDir, updatedAt: 1, archived: false },
    view: sampleView,
    team: {
      rootID: "ses_root",
      status: "ready",
      tasks: [sampleTask],
      pageLoading: false,
      shells: [],
      shellStatus: "ready",
      sideChats: [],
      sideChatStatus: "ready",
      sideChatLoading: false,
    },
  })
  expect(html).toContain("Session artifacts")
  expect(html).toContain("release report")
  expect(html).toContain("demo.gif")
  expect(html).toContain("Changed")
  expect(html).toContain("Child tasks")
  expect(html).toContain("verification.md")
  expect(html).toContain("Verify render output")

  const staleHtml = renderDock({
    activeDeviceID: "dev_1",
    activeSessionID: "ses_other",
    view: sampleView,
  })
  expect(staleHtml).not.toContain("release report")
  expect(staleHtml).not.toContain("verification.md")
  expect(staleHtml).toContain("No artifact links in this Session yet.")

  const noSessionHtml = renderDock({
    activeDeviceID: "dev_1",
    activeSessionID: undefined,
    view: undefined,
  })
  expect(noSessionHtml).toContain("Open a Session to inspect its artifacts.")
  expect(noSessionHtml).toContain("Open file")
})

test("createLocalUrlRegistry revokes every created object URL on release and dispose", async () => {
  const model = await import("./artifact-dock-model")
  const created: string[] = []
  const revoked: string[] = []
  let next = 0
  const registry = model.createLocalUrlRegistry({
    createObjectURL: () => {
      const value = `blob:ycoding-test/${++next}`
      created.push(value)
      return value
    },
    revokeObjectURL: (value) => {
      revoked.push(value)
    },
  })
  const first = registry.create(new Blob(["a"], { type: "text/plain" }))
  const second = registry.create(new Blob(["b"], { type: "image/gif" }))
  expect(created).toEqual([first, second])
  registry.revoke(first)
  expect(revoked).toEqual([first])
  registry.revokeAll()
  expect(revoked).toEqual([first, second])
  registry.revokeAll()
  expect(revoked).toEqual([first, second])
})

test("artifact-preview resolves code and text MIME types safely and refuses binary files with NUL bytes", async () => {
  const preview = await import("./artifact-preview")
  expect(preview.previewMimeForPath("src/main.rs", "application/octet-stream")).toBe("text/plain")
  expect(preview.previewMimeForPath("config.toml", "application/octet-stream")).toBe("application/toml")
  expect(preview.previewMimeForPath("notes.md", "application/octet-stream")).toBe("text/markdown")
  expect(preview.previewMimeForPath("report.html", "application/octet-stream")).toBe("text/html")
  expect(preview.previewMimeForPath("anim.gif", "application/octet-stream")).toBe("image/gif")
  expect(preview.previewMimeForPath("spec.pdf", "application/octet-stream")).toBe("application/pdf")
  expect(preview.previewMimeForPath("blob.bin", "application/octet-stream")).toBe("application/octet-stream")
  expect(preview.previewMimeForPath("archive.zip", "application/zip")).toBe("application/zip")
  expect(preview.isTextMime("text/x-log")).toBe(true)
  expect(preview.isTextMime("application/sql")).toBe(true)
  expect(preview.isTextMime("application/toml")).toBe(true)
  expect(preview.hasBinaryNulByte(new Uint8Array([65, 66, 0, 67]))).toBe(true)
  expect(preview.hasBinaryNulByte(new Uint8Array([65, 66, 67, 10]))).toBe(false)
})

test("collectSessionArtifacts extracts structured.artifacts and file:// references without duplicating paths", async () => {
  const model = await import("./artifact-dock-model")
  const result = model.collectSessionArtifacts({
    sessionID: "ses_root",
    sessionDirectory: sessionDir,
    messages: [
      {
        kind: "assistant",
        id: "m_struct",
        created: 1,
        parts: [
          {
            kind: "tool",
            callID: "c_1",
            name: "export",
            status: "completed",
            content: [],
            structured: {
              reportPath: "file:///workspace/ycoding/reports/summary.html",
              artifacts: [
                { path: "/workspace/ycoding/reports/summary.html" },
                "/Users/dev/.ycoding/data/tasks/ses_child_2/trace.zip",
              ],
            },
          },
        ],
      },
    ],
    tasks: [
      {
        sessionID: "ses_child_2",
        parentID: "ses_root",
        description: "Capture trace",
        state: "completed",
        revision: 1,
        updatedAt: 2,
      },
    ],
  })
  expect(result.session.map((item) => item.path)).toEqual(["/workspace/ycoding/reports/summary.html"])
  expect(result.childTasks.map((item) => item.path)).toEqual(["/Users/dev/.ycoding/data/tasks/ses_child_2/trace.zip"])
  expect(result.childTasks[0]?.kind).toBe("archive")
  expect(result.childTasks[0]?.ownerLabel).toBe("Capture trace")
})

test("artifact-dock.css uses app tokens, reduced motion, and forced-colors with no private hex colors", () => {
  const css = readFileSync(join(import.meta.dir, "artifact-dock.css"), "utf8")
  expect(css).toContain("--yc-")
  expect(css).toContain("@media (prefers-reduced-motion: reduce)")
  expect(css).toContain("@media (forced-colors: active)")
  expect(css.match(/#[0-9a-fA-F]{3,8}\b/g)).toBeNull()
})

test("artifact-dock.css avoids redundant outer padding and matches v3 screen 20 row and heading metrics", () => {
  const css = readFileSync(join(import.meta.dir, "artifact-dock.css"), "utf8")
  expect(css).toMatch(/\.artifact-dock\s*\{[^}]*padding:\s*0\s*;/s)
  expect(css).toMatch(/\.artifact-dock__heading\s*\{[^}]*font:\s*610\s+17px\/1\.2/s)
  expect(css).not.toMatch(/\.artifact-dock__heading\s*\{[^}]*text-transform:\s*uppercase/s)
  expect(css).toMatch(/\.artifact-dock__row\s*\{[^}]*min-block-size:\s*max\(42px,/s)
  expect(css).toMatch(/\.artifact-dock__open-btn\s*\{[^}]*min-block-size:\s*max\(40px,/s)
})

test("artifact-preview.css covers offline alert tone and forced-colors accessibility without private hex colors", () => {
  const css = readFileSync(join(import.meta.dir, "artifact-preview.css"), "utf8")
  expect(css).toContain("@media (forced-colors: active)")
  expect(css).toContain('data-error-kind="offline"')
  expect(css.match(/#[0-9a-fA-F]{3,8}\b/g)).toBeNull()
})

test("artifact-dock.tsx checks binary NUL bytes for all text preview kinds and keeps truncated content clean", () => {
  const source = readFileSync(join(import.meta.dir, "artifact-dock.tsx"), "utf8")
  expect(source).not.toContain('if (kind === "text" && hasBinaryNulByte(')
  expect(source).not.toContain("Showing the first 512 KB.` : content")
})

test("session-scoped local file retention survives panel remount, isolates devices/sessions, assigns unique IDs, and holds no object URLs", async () => {
  const model = await import("./artifact-dock-model")
  const owner = model.createLocalFileRetention()
  const keyA = model.localFileScopeKey("dev_1", "ses_a")!
  const keyB = model.localFileScopeKey("dev_1", "ses_b")!
  const keyOtherDevice = model.localFileScopeKey("dev_2", "ses_a")!
  expect(model.localFileScopeKey(undefined, "ses_a")).toBeUndefined()
  expect(model.localFileScopeKey("dev_1", undefined)).toBeUndefined()
  expect(keyA).not.toBe(keyB)
  expect(keyA).not.toBe(keyOtherDevice)

  const first = new File(["alpha"], "alpha.txt", { type: "text/plain" })
  const second = new File(["beta"], "beta.md", { type: "text/markdown" })
  const added1 = owner.add(keyA, [first])
  expect(added1).toHaveLength(1)
  expect(owner.get(keyA).map((item) => item.file.name)).toEqual(["alpha.txt"])
  expect(owner.get(keyB)).toEqual([])
  expect(owner.get(keyOtherDevice)).toEqual([])

  const added2 = owner.add(keyA, [second])
  expect(added2[0]?.id).not.toBe(added1[0]?.id)
  expect(owner.get(keyA).map((item) => item.file.name)).toEqual(["alpha.txt", "beta.md"])

  owner.remove(keyA, added1[0]!.id)
  expect(owner.get(keyA).map((item) => item.file.name)).toEqual(["beta.md"])
  expect(owner.get(keyA).every((item) => !("url" in item) && !("previewUrl" in item))).toBe(true)

  expect(model.localFilesForOwner({}, keyA)).toEqual([])
  expect(model.localFileLifetimeNote(true)).toBe("Files stay in this tab. Closing or reloading clears them.")
  expect(model.localFileLifetimeNote(false)).toBe("Files stay here while this panel is open. Closing this panel or reloading clears them.")
})

test("ArtifactDock states accurate session-scoped or panel-scoped local file lifetime copy", async () => {
  cachedDock = await import("./artifact-dock")
  const withSession = renderDock({
    activeDeviceID: "dev_1",
    activeSessionID: "ses_1",
    view: sampleView,
  })
  expect(withSession).toContain("Files stay in this tab. Closing or reloading clears them.")
  expect(withSession.split("Files stay in this tab.")).toHaveLength(2)

  const withoutSession = renderDock({
    activeDeviceID: "dev_1",
    activeSessionID: undefined,
    view: undefined,
  })
  expect(withoutSession).toContain("Files stay here while this panel is open. Closing this panel or reloading clears them.")
})

test("local preview disposal inside a Solid reactive root revokes URLs cleanly", async () => {
  const model = await import("./artifact-dock-model")
  const revoked: string[] = []
  let disposeRoot: (() => void) | undefined
  createRoot((dispose) => {
    disposeRoot = dispose
    const registry = model.createLocalUrlRegistry({
      createObjectURL: () => "blob:ycoding-test/root-1",
      revokeObjectURL: (value) => revoked.push(value),
    })
    registry.create(new Blob(["hello"], { type: "text/plain" }))
    onCleanup(() => registry.revokeAll())
  })
  expect(revoked).toEqual([])
  disposeRoot?.()
  expect(revoked).toEqual(["blob:ycoding-test/root-1"])
})

test("artifact-dock.tsx resolves local preview opener lazily via findLocalRow on row click", () => {
  const source = readFileSync(new URL("./artifact-dock.tsx", import.meta.url), "utf8")
  expect(source).toContain("openLocalFile(item, () => findLocalRow(item.id) ?? event.currentTarget)")
})

test("the Artifact viewer page keeps Open file under More and the shelf on the page", async () => {
  const source = await Bun.file(new URL("./artifact-dock.tsx", import.meta.url)).text()
  expect(source).toMatch(/<details class="preferences__more"><summary>More<\/summary><button[^\n]*>Open file<\/button><\/details>\n\s*<Show when=\{sessionID\(\)\}>/)
})
