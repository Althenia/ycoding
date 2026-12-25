import { describe, expect, test } from "bun:test"
import { readOpenedWorkspace, readWorkspaces } from "../queries"

describe("workspace list parsing (Connector_Workspace field 6 branch)", () => {
  test("parses optional branch string, preserves absence, and rejects non-string branch values", () => {
    expect(
      readWorkspaces({
        data: [
          {
            id: "ws_alpha",
            projectID: "prj_alpha",
            directory: "/Users/dev/ycoding",
            name: "ycoding",
            branch: "experience-parity",
          },
          {
            id: "ws_beta",
            projectID: "prj_beta",
            directory: "/Users/dev/api-server",
            name: "api-server",
          },
        ],
      }),
    ).toEqual([
      {
        id: "ws_alpha",
        projectID: "prj_alpha",
        directory: "/Users/dev/ycoding",
        name: "ycoding",
        branch: "experience-parity",
      },
      {
        id: "ws_beta",
        projectID: "prj_beta",
        directory: "/Users/dev/api-server",
        name: "api-server",
      },
    ])

    const parsedWithoutBranch = readWorkspaces({
      data: [{ id: "ws_gamma", projectID: "prj_gamma", directory: "/Users/dev/docs" }],
    })
    expect(parsedWithoutBranch).toBeDefined()
    expect(Object.hasOwn(parsedWithoutBranch![0]!, "branch")).toBe(false)

    expect(
      readWorkspaces({
        data: [{ id: "ws_bad", projectID: "prj_bad", directory: "/Users/dev/bad", branch: 123 }],
      }),
    ).toBeUndefined()
    expect(
      readWorkspaces({
        data: [{ id: "ws_null", projectID: "prj_null", directory: "/Users/dev/null", branch: null }],
      }),
    ).toBeUndefined()
    expect(
      readOpenedWorkspace({
        data: {
          workspace: {
            id: "ws_open",
            projectID: "prj_open",
            directory: "/Users/dev/open",
            branch: "feat/open-folder",
          },
        },
      }),
    ).toEqual({
      id: "ws_open",
      projectID: "prj_open",
      directory: "/Users/dev/open",
      branch: "feat/open-folder",
    })
  })
})

describe("WorkspacesPage v3 interior (#81) static contracts", () => {
  test("binds New chat and New project actions to detailWorkspace so hidden filtered rows cannot be targeted", async () => {
    const tsx = await Bun.file(new URL("./workspaces.tsx", import.meta.url)).text()
    expect(tsx).toContain("disabled={!connected() || detailWorkspace() === undefined}")
    expect(tsx).not.toContain("currentWorkspace() === undefined")
    expect(tsx).toContain("remote.store.selectWorkspace(workspace.id)")
    expect(tsx).not.toContain("workspaceBranchMeta")
    expect(tsx).not.toContain("team")
    expect(tsx).toContain("<Show when={detailOpen()}>")
    expect(tsx).toContain('<h3 class="workspaces-section__title">Folder explorer</h3>')
    expect(tsx).toContain("SELECTED WORKSPACE")
    expect(tsx).toContain("CURRENT WORKSPACE")
  })

  test("uses 154px hero with unsquashed right-aligned ridge, gradient scrim, proportional path, single-column shell, and no --pref vars", async () => {
    const css = await Bun.file(new URL("./workspaces.css", import.meta.url)).text()
    expect(css).toContain('url("../office/assets/office-ridge.svg")')
    expect(css).toContain("block-size: 154px")
    expect(css).toContain("inline-size: 462px")
    expect(css).toContain("linear-gradient(")
    expect(css).toContain("var(--yc-font-sans)")
    expect(css).toContain("var(--yc-plane-recess)")
    expect(css).toContain("var(--yc-plane-chrome)")
    expect(css).toContain("var(--yc-plane-selected)")
    expect(css).toContain("var(--yc-accent-graphic)")
    expect(css).toContain("var(--yc-line-divider)")
    expect(css).toContain("var(--yc-hit-min)")
    expect(css).not.toContain("--pref-")
    expect(css).not.toMatch(/scrollbar-width|scrollbar-color|::-webkit-scrollbar/)
    expect(css).not.toMatch(/grid-template-columns:\s*(15\.5rem|18\.75rem)/)
    expect(css).not.toMatch(/\.workspace-nav__chevron\s*\{\s*display:\s*none/)
  })
})

test("Workspaces keeps its counts and filter under More", async () => {
  const source = await Bun.file(new URL("./workspaces.tsx", import.meta.url)).text()
  const more = source.slice(source.indexOf('<details class="preferences__more"><summary>More</summary>'))
  expect(more.slice(0, more.indexOf("</details>"))).toContain('aria-label="Filter workspaces"')
})
