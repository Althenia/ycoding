import { describe, expect, test } from "bun:test"
import { breadcrumbSegments, formatEntrySize, validateNewFolderName } from "./path-picker"
import { readFsBrowse, readOpenedWorkspace } from "../queries"

describe("RemotePathPicker helpers", () => {
  test("builds breadcrumbs relative to home on POSIX paths", () => {
    expect(breadcrumbSegments("/Users/me/Workspace/ycoding", "/Users/me")).toEqual([
      { label: "~", path: "/Users/me" },
      { label: "Workspace", path: "/Users/me/Workspace" },
      { label: "ycoding", path: "/Users/me/Workspace/ycoding" },
    ])
  })

  test("builds root breadcrumbs outside home and for Windows drives", () => {
    expect(breadcrumbSegments("/srv/apps/api", "/Users/me")).toEqual([
      { label: "/", path: "/" },
      { label: "srv", path: "/srv" },
      { label: "apps", path: "/srv/apps" },
      { label: "api", path: "/srv/apps/api" },
    ])
    expect(breadcrumbSegments("C:\\Work\\Repo", "D:\\Home")).toEqual([
      { label: "C:\\", path: "C:\\" },
      { label: "Work", path: "C:\\Work" },
      { label: "Repo", path: "C:\\Work\\Repo" },
    ])
  })

  test("validates new folder names against separators, traversal, control characters and UTF-8 length", () => {
    expect(validateNewFolderName("  my-app  ")).toEqual({ name: "my-app" })
    for (const bad of ["", "   ", ".", "..", "a/b", "a\\b", "bad\u0000name", "x".repeat(256)]) {
      expect("error" in validateNewFolderName(bad)).toBe(true)
    }
  })

  test("formats entry sizes cleanly", () => {
    expect(formatEntrySize(undefined)).toBe("")
    expect(formatEntrySize(512)).toBe("512 B")
    expect(formatEntrySize(2048)).toBe("2.0 KiB")
    expect(formatEntrySize(3 * 1024 * 1024)).toBe("3.0 MiB")
  })
})

describe("fs.browse and workspace.open wire parsers", () => {
  test("parses valid fs.browse payloads and rejects malformed entries", () => {
    const parsed = readFsBrowse({
      data: {
        directory: "/Users/me/Workspace",
        parent: "/Users/me",
        home: "/Users/me",
        truncated: false,
        entries: [
          { name: "ycoding", path: "/Users/me/Workspace/ycoding", type: "directory" },
          { name: "notes.md", path: "/Users/me/Workspace/notes.md", type: "file", size: 42 },
        ],
      },
    })
    expect(parsed).toEqual({
      directory: "/Users/me/Workspace",
      parent: "/Users/me",
      home: "/Users/me",
      truncated: false,
      entries: [
        { name: "ycoding", path: "/Users/me/Workspace/ycoding", type: "directory" },
        { name: "notes.md", path: "/Users/me/Workspace/notes.md", type: "file", size: 42 },
      ],
    })
    expect(readFsBrowse({ data: { directory: "", home: "/Users/me", entries: [], truncated: false } })).toBeUndefined()
    expect(readFsBrowse({ data: { directory: "/a", home: "/a", entries: [{ name: "x", path: "/a/x", type: "symlink" }], truncated: false } })).toBeUndefined()
  })

  test("parses workspace.open payloads", () => {
    expect(readOpenedWorkspace({
      data: {
        workspace: { id: "wsp_1", projectID: "prj_1", directory: "/srv/app", name: "app" },
      },
    })).toEqual({ id: "wsp_1", projectID: "prj_1", directory: "/srv/app", name: "app" })
    expect(readOpenedWorkspace({ data: {} })).toBeUndefined()
  })
})

describe("Responsive Atelier contracts for Workspaces and Path Picker", () => {
  test("Workspaces uses single-column register with accessible detail disclosure and gates bottom sheets to phoneLayout", async () => {
    const [css, tsx] = await Promise.all([
      Bun.file(new URL("./workspaces.css", import.meta.url)).text(),
      Bun.file(new URL("./workspaces.tsx", import.meta.url)).text(),
    ])
    expect(css).toContain("block-size: 154px")
    expect(css).toContain("inline-size: 462px")
    expect(css).not.toMatch(/grid-template-columns:\s*(15\.5rem|18\.75rem)/)
    expect(tsx).toMatch(/<details\b[^>]*class="workspaces-disclosure"[^>]*open=\{detailOpen\(\)\}/)
    expect(tsx).toContain("when={props.phoneLayout && sheetWorkspace()")
    expect(tsx).toContain("<InlineDirectoryExplorer")
    expect(tsx).toContain("<RemotePathPicker")
  })

  test("Top bar renders project-topbar as a flush Atelier strip without a floating card box", async () => {
    const topBarCss = await Bun.file(new URL("./top-bar.css", import.meta.url)).text()
    const rule = topBarCss.match(/\.project-topbar \{([^}]*)\}/)?.[1] ?? ""
    expect(rule).toContain("background: var(--yc-plane-chrome)")
    expect(rule).not.toContain("box-shadow")
    expect(rule).not.toContain("border-radius")
  })
})
