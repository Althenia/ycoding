import { expect, test } from "bun:test"

test("SPA transitions between public and Remote use a fresh document; nearby paths and internal routes do not", async () => {
  const routes = await import("./routes")
  expect(routes.crossesRemoteDocumentBoundary).toBeFunction()
  const crosses = routes.crossesRemoteDocumentBoundary
  expect(crosses("/docs", "/remote?device_id=dev_fixture#panel")).toBe(true)
  expect(crosses("/remote/session", "/docs/usage/remote#voice")).toBe(true)
  expect(crosses("/remote/session", "/remote/usage")).toBe(false)
  expect(crosses("/remote", "#remote-main")).toBe(false)
  expect(crosses("/remote-other", "/remoteish")).toBe(false)
  expect(crosses("/remote", "/remote%2fsettings")).toBe(true)
  expect(crosses("/docs", "//remote/settings")).toBe(false)
})

test("projectScreenRouteOptions preserves group_id and device_id only on /remote/projects and keeps hash", async () => {
  const routes = await import("./routes")
  expect(routes.projectScreenRouteOptions).toBeFunction()
  expect(
    routes.projectScreenRouteOptions("/remote/projects", { group_id: "cgrp_a", device_id: "dev_1", session_id: "ses_x" }, "screen/83"),
  ).toEqual({
    to: "/remote/projects",
    search: { group_id: "cgrp_a", device_id: "dev_1" },
    hash: "screen/83",
  })
  expect(
    routes.projectScreenRouteOptions("/remote/session", { session_id: "ses_x", device_id: "dev_1" }, "screen/84"),
  ).toEqual({
    to: "/remote/projects",
    hash: "screen/84",
  })
})

test("projectHomeRouteOptions keeps search and optional hash for review mode", async () => {
  const routes = await import("./routes")
  expect(routes.projectHomeRouteOptions).toBeFunction()
  expect(routes.projectHomeRouteOptions("cgrp_a", "dev_1", true, "screen/83")).toEqual({
    to: "/remote/projects",
    search: { group_id: "cgrp_a", device_id: "dev_1" },
    replace: true,
    hash: "screen/83",
  })
  expect(routes.projectHomeRouteOptions("cgrp_a", "dev_1", false)).toEqual({
    to: "/remote/projects",
    search: { group_id: "cgrp_a", device_id: "dev_1" },
    replace: false,
  })
  expect(routes.projectHomeRouteOptions(undefined, "dev_1", true, "screen/7")).toEqual({
    to: "/remote/projects",
    search: {},
    replace: true,
    hash: "screen/7",
  })
})

test("sessionsRouteOptions preserves active device_id and optional hash for #04, #71, and #73 navigation", async () => {
  const routes = await import("./routes")
  expect(routes.sessionsRouteOptions).toBeFunction()
  expect(routes.sessionsRouteOptions("dev_1")).toEqual({
    to: "/remote/sessions",
    search: { device_id: "dev_1" },
  })
  expect(routes.sessionsRouteOptions("dev_1", "screen/73")).toEqual({
    to: "/remote/sessions",
    search: { device_id: "dev_1" },
    hash: "screen/73",
  })
  expect(routes.sessionsRouteOptions(undefined)).toEqual({
    to: "/remote/sessions",
  })
  expect(routes.sessionsRouteOptions(undefined, "screen/71")).toEqual({
    to: "/remote/sessions",
    hash: "screen/71",
  })
})
