import { describe, expect, test } from "bun:test"
import { readSessionInfo } from "./store"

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
})
