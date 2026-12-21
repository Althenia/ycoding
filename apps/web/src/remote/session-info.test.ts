import { describe, expect, test } from "bun:test"
import { applySessionEvent, createSessionView, readSnapshot } from "./projection"
import { readSessionInfo, selectedConnectorWorkspace } from "./store"

describe("remote Session location metadata", () => {
  test("standalone scope survives Session metadata projection", () => {
    expect(readSessionInfo({ id: "ses_standalone", title: "New", scope: "standalone" })).toMatchObject({ scope: "standalone" })
    expect(readSessionInfo({ id: "ses_bound", title: "Bound", scope: "bound" })).toMatchObject({ scope: "bound" })
  })

  test("retains the project and directory already carried by Session.Info", () => {
    expect(readSessionInfo({
      id: "ses_api",
      title: "Inspect API",
      projectID: "prj_api",
      location: { directory: "/work/api", workspaceID: "ws_local" },
      time: { updated: 42 },
    })).toEqual({
      id: "ses_api",
      title: "Inspect API",
      projectID: "prj_api",
      directory: "/work/api",
      workspaceID: "ws_local",
      scope: "bound",
      updatedAt: 42,
      archived: false,
    })
  })

  test("does not infer project metadata from a title or malformed fields", () => {
    for (const metadata of [
      {},
      { projectID: "", location: { directory: "" } },
      { projectID: 7, location: { directory: ["/work/api"] } },
      { projectID: null, location: null },
    ]) {
      expect(readSessionInfo({ id: "ses_api", title: "/work/api", ...metadata })).toEqual({
        id: "ses_api", title: "/work/api", scope: "bound", updatedAt: 0, archived: false,
      })
    }
  })

  test("preserves recognized Dots origins and ignores anything else", () => {
    expect(readSessionInfo({ id: "ses_dots", title: "Dots", origin: "dots-executor", time: { updated: 1 } })).toMatchObject({ id: "ses_dots", origin: "dots-executor" })
    expect(readSessionInfo({ id: "ses_bg", title: "Dots · unattributed", origin: "dots-unattributed", time: { updated: 1 } })).toMatchObject({ id: "ses_bg", origin: "dots-unattributed" })
    for (const origin of [undefined, null, "", "other", 7, ["dots-executor"], ["dots-unattributed"]])
      expect(readSessionInfo({ id: "ses_dots", title: "Dots", origin, time: { updated: 1 } })).not.toHaveProperty("origin")
  })

  test("reads activity separately from list update time", () => {
    expect(readSessionInfo({ id: "ses_api", title: "API", time: { updated: 42, active: 30 } })).toMatchObject({ updatedAt: 42, activeAt: 30 })
    expect(readSessionInfo({ id: "ses_api", title: "API", time: { updated: 42 } })?.activeAt).toBeUndefined()
  })

  test("distinguishes time.removed from regular time.archived and projects session.archived.removed", () => {
    expect(readSessionInfo({ id: "ses_arch", title: "Archived", time: { updated: 42, archived: 40 } })).toEqual({
      id: "ses_arch", title: "Archived", scope: "bound", updatedAt: 42, archived: true,
    })
    expect(readSessionInfo({ id: "ses_rem", title: "Removed", time: { updated: 42, archived: 40, removed: 41 } })).toEqual({
      id: "ses_rem", title: "Removed", scope: "bound", updatedAt: 42, archived: true, removed: true, removedAt: 41,
    })
    const snapshot = (time: Record<string, number>) => readSnapshot({
      sourceEpoch: "epoch_1",
      session: {
        id: "ses_rem",
        projectID: "prj_1",
        title: "Removed",
        location: { directory: "/work" },
        cost: 0,
        tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
        time: { created: 1, updated: 42, ...time },
      },
      messages: [],
      watermark: { aggregateID: "ses_rem", seq: 1 },
    })
    expect(snapshot({})).toMatchObject({ archived: false, removed: false })
    expect(snapshot({ archived: 40 })).toMatchObject({ archived: true, removed: false })
    expect(snapshot({ archived: 40, removed: 41 })).toMatchObject({ archived: true, removed: true })
    expect(snapshot({ removed: 41 })).toMatchObject({ archived: true, removed: true })

    const base = createSessionView("ses_rem")
    const archived = applySessionEvent(base, { type: "session.archived", data: {} }, 2)
    expect(archived.archived).toBe(true)
    expect(archived.removed).toBe(false)
    const removed = applySessionEvent(base, { type: "session.archived", data: { removed: true } }, 3)
    expect(removed.archived).toBe(true)
    expect(removed.removed).toBe(true)
    const restored = applySessionEvent(removed, { type: "session.unarchived", data: {} }, 4)
    expect(restored.archived).toBe(false)
    expect(restored.removed).toBe(false)
  })
})

describe("the connector workspace that scopes a selected Session's workspace requests", () => {
  const groups = [
    { id: "wsp_conn", projectID: "prj_api", directory: "/work/api", workspaceID: "wrk_loc", name: "api" },
    { id: "wsp_plain", projectID: "prj_api", directory: "/work/plain" },
    { id: "wsp_other", projectID: "prj_other", directory: "/work/other" },
  ]
  const session = (directory: string, workspaceID?: string) => ({ id: "ses_a", title: "A", scope: "bound" as const, projectID: "prj_api", directory, ...(workspaceID ? { workspaceID } : {}), updatedAt: 1, archived: false })

  test("a Session in a Location workspace resolves to the connector workspace that advertises it, never the Location workspace ID", () => {
    expect(selectedConnectorWorkspace({ sessionGroups: groups, selectedSessionInfo: session("/work/api", "wrk_loc"), selectedWorkspaceID: "wsp_other" })).toBe("wsp_conn")
    expect(selectedConnectorWorkspace({ sessionGroups: groups, selectedSessionInfo: session("/work/plain"), selectedWorkspaceID: "wsp_other" })).toBe("wsp_plain")
  })

  test("a Session whose workspace is no longer advertised scopes nothing rather than another workspace", () => {
    expect(selectedConnectorWorkspace({ sessionGroups: groups, selectedSessionInfo: session("/work/gone", "wrk_gone"), selectedWorkspaceID: "wsp_other" }, "wsp_new")).toBeUndefined()
  })

  test("a selected Session whose location has not been read yet keeps the selected workspace", () => {
    expect(selectedConnectorWorkspace({ sessionGroups: groups, selectedSessionInfo: { id: "ses_a", title: "A", scope: "bound", updatedAt: 1, archived: false }, selectedWorkspaceID: "wsp_conn" }, "wsp_new")).toBe("wsp_conn")
  })

  test("without a selected Session the selected workspace, then the new-session workspace, applies", () => {
    expect(selectedConnectorWorkspace({ sessionGroups: groups, selectedWorkspaceID: "wsp_other" }, "wsp_new")).toBe("wsp_other")
    expect(selectedConnectorWorkspace({ sessionGroups: groups }, "wsp_new")).toBe("wsp_new")
  })
})
