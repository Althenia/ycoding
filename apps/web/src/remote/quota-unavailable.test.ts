import { describe, expect, test } from "bun:test"

describe("Provider quotas on a machine without the usage service", () => {
  test("read as one plain sentence instead of the service error", async () => {
    const source = await Bun.file(new URL("./queries.ts", import.meta.url)).text()
    expect(source).toContain('outcome.error.code === "service_unavailable" && input.operation === "providerUsage.list" ? "Provider quotas are not available on this machine right now."')
  })
})
