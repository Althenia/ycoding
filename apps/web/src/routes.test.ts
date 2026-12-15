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
