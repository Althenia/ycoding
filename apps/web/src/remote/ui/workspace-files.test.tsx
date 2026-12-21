import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { renderToString } from "solid-js/web"
import { WorkspaceFiles } from "./workspace-files"

const sampleFiles = [
  { path: "apps/web/src/remote/ui/workspace-files.tsx", uri: "file:///repo/apps/web/src/remote/ui/workspace-files.tsx", kind: "file" as const },
  { path: "apps/web/src/remote/ui/meeting.css", uri: "file:///repo/apps/web/src/remote/ui/meeting.css", kind: "file" as const },
  { path: "apps/web/src/remote/ui/reports/summary.html", uri: "file:///repo/apps/web/src/remote/ui/reports/summary.html", kind: "file" as const },
  { path: "apps/web/src/remote/ui/reports", uri: "file:///repo/apps/web/src/remote/ui/reports", kind: "directory" as const },
  { path: "README.md", uri: "file:///repo/README.md", kind: "file" as const },
]

test("renders session-scoped workspace file search and initial files as a genuine tree without arbitrary path entry", () => {
  const html = renderToString(() => (
    <WorkspaceFiles
      deviceID="dev_1"
      sessionID="ses_1"
      connected
      sessionDirectory="/Users/dev/ycoding"
      initialFiles={[
        { path: "src/VoicePreview.tsx", uri: "file:///repo/src/VoicePreview.tsx", kind: "file" },
        { path: "src/meeting.css", uri: "file:///repo/src/meeting.css", kind: "file" },
      ]}
      search={async () => ({ status: "ok", files: [] })}
      readFile={async () => new TextEncoder().encode("export const voice = true\n")}
      openFile={async () => {}}
    />
  ))
  expect(html).toContain("Workspace files")
  expect(html).toContain('role="tree"')
  expect(html).toContain('role="treeitem"')
  expect(html).toContain('aria-label="Folder path"')
  expect(html).toContain("ycoding")
  expect(html).toContain("VoicePreview.tsx")
  expect(html).toContain("meeting.css")
  expect(html).toContain('aria-label="Search workspace files"')
  expect(html).toContain('maxlength="200"')
  expect(html).not.toContain('placeholder="Enter path')
})

test("only exposes native opener for html and htm files matching session.file.open", async () => {
  const { canOpenHtmlPath } = await import("./workspace-files")
  expect(canOpenHtmlPath("reports/index.html")).toBe(true)
  expect(canOpenHtmlPath("reports/PAGE.HTM")).toBe(true)
  expect(canOpenHtmlPath("src/VoicePreview.tsx")).toBe(false)
  expect(canOpenHtmlPath("src/meeting.css")).toBe(false)
  expect(canOpenHtmlPath("reports/index.html.txt")).toBe(false)
})

test("buildFileTree organizes directories before files, deduplicates entries, and scopes to containing folder", async () => {
  const { buildFileTree, flattenVisibleTree, parentFolderPath, folderBreadcrumbs, ancestorFolders, normalizeWorkspacePath } = await import("./workspace-files")

  expect(normalizeWorkspacePath("./apps\\web//src/")).toBe("apps/web/src")
  expect(parentFolderPath("apps/web/src/remote/ui/workspace-files.tsx")).toBe("apps/web/src/remote/ui")
  expect(parentFolderPath("README.md")).toBe("")
  expect(folderBreadcrumbs("apps/web/src")).toEqual([
    { label: "apps", path: "apps" },
    { label: "web", path: "apps/web" },
    { label: "src", path: "apps/web/src" },
  ])
  expect(ancestorFolders("apps/web/src/a.ts")).toEqual(["apps", "apps/web", "apps/web/src"])

  const tree = buildFileTree(sampleFiles)
  expect(tree.map((node) => `${node.kind}:${node.name}`)).toEqual(["directory:apps", "file:README.md"])

  const collapsed = flattenVisibleTree(tree, new Set())
  expect(collapsed.map((node) => node.path)).toEqual(["apps", "README.md"])

  const expanded = flattenVisibleTree(tree, new Set(["apps", "apps/web", "apps/web/src", "apps/web/src/remote", "apps/web/src/remote/ui"]))
  expect(expanded.map((node) => node.path)).toEqual([
    "apps",
    "apps/web",
    "apps/web/src",
    "apps/web/src/remote",
    "apps/web/src/remote/ui",
    "apps/web/src/remote/ui/reports",
    "apps/web/src/remote/ui/meeting.css",
    "apps/web/src/remote/ui/workspace-files.tsx",
    "README.md",
  ])
  expect(expanded.find((node) => node.path === "apps/web/src/remote/ui/reports")?.kind).toBe("directory")

  const scoped = buildFileTree(sampleFiles, "apps/web/src/remote/ui")
  expect(scoped.map((node) => `${node.kind}:${node.name}`)).toEqual([
    "directory:reports",
    "file:meeting.css",
    "file:workspace-files.tsx",
  ])
  expect(scoped.every((node) => node.depth === 0)).toBe(true)
})

test("renders containing folder summary, honest count, and copy/open contract notes without inventing folder-reveal authority", () => {
  const html = renderToString(() => (
    <WorkspaceFiles
      deviceID="dev_1"
      sessionID="ses_1"
      connected
      initialFiles={sampleFiles}
      search={async () => ({ status: "ok", files: sampleFiles })}
      readFile={async () => new Uint8Array()}
      openFile={async () => {}}
    />
  ))
  expect(html).toContain("4 files")
  expect(html).toContain("1 folder")
  expect(html).not.toContain("Reveal in Finder")
  expect(html).not.toContain("Open folder on machine")
})

test("workspace-files.css uses design tokens, focus-visible, reduced motion, forced-colors, and companion sizing with no raw hex colors", () => {
  const css = readFileSync(join(import.meta.dir, "workspace-files.css"), "utf8")
  expect(css).toContain("--yc-")
  expect(css).toContain(":focus-visible")
  expect(css).toContain("@media (prefers-reduced-motion: reduce)")
  expect(css).toContain("@media (forced-colors: active)")
  expect(css).toContain(".companion .workspace-files")
  expect(css).toContain("overflow-wrap: anywhere")
  expect(css).toContain("@media (max-width: 767px), (pointer: coarse)")
  expect(css).toContain("var(--yc-hit-min)")
  expect(css.match(/#[0-9a-fA-F]{3,8}\b/g)).toBeNull()
})

test("rejects traversal and control-character paths in workspace path safety and tree building", async () => {
  const mod = await import("./workspace-files")
  const { isSafeWorkspacePath, buildFileTree } = mod as {
    isSafeWorkspacePath: (path: string) => boolean
    buildFileTree: typeof mod.buildFileTree
  }
  expect(isSafeWorkspacePath("src/VoicePreview.tsx")).toBe(true)
  expect(isSafeWorkspacePath("./src/a..b.ts")).toBe(true)
  expect(isSafeWorkspacePath("../secret.env")).toBe(false)
  expect(isSafeWorkspacePath("src/../../etc/passwd")).toBe(false)
  expect(isSafeWorkspacePath("src/bad\0name.ts")).toBe(false)
  expect(isSafeWorkspacePath("src/bad\nname.ts")).toBe(false)

  const tree = buildFileTree([
    { path: "../secret.env", uri: "file:///secret.env", kind: "file" },
    { path: "src/../../etc/passwd", uri: "file:///etc/passwd", kind: "file" },
    { path: "src/bad\0name.ts", uri: "file:///src/bad", kind: "file" },
    { path: "src/ok.ts", uri: "file:///repo/src/ok.ts", kind: "file" },
  ])
  expect(tree.map((node) => node.path)).toEqual(["src"])
  expect(tree[0]?.children.map((node) => node.path)).toEqual(["src/ok.ts"])
})

test("workspace-files.tsx handles search rejections, aborts in-flight requests on clear/disconnect, guards openFile staleness, and accepts focusPath", () => {
  const source = readFileSync(join(import.meta.dir, "workspace-files.tsx"), "utf8")
  expect(source).toContain("isSafeWorkspacePath")
  expect(source).toContain("focusPath")
  expect(source).not.toContain("const result = await props.search(trimmed)")
  expect(source).toContain("rowRefs.clear()")
  expect(source).toContain("if (!props.connected)")
  expect(source).toContain("const activeScope = scopeKey()")
})

test("workspace navigation never reinterprets an external absolute path as a relative match", async () => {
  const { isSafeWorkspacePath } = await import("./workspace-files")
  for (const path of ["/other/repo/page.html", "C:/other/page.html", "\\\\server\\docs\\x", "~/page.html", "."]) expect(isSafeWorkspacePath(path), path).toBe(false)
  expect(isSafeWorkspacePath("src/other/page.html")).toBe(true)
})
