import { expect, test } from "bun:test"
import { backendName } from "./settings-v3-pages"

test("the backend in use is a plain value that names the machine", () => {
  expect(backendName("shared", "Primary Mac")).toBe("Shared with other apps on Primary Mac")
  expect(backendName("private", "Primary Mac")).toBe("Its own")
  expect(backendName(undefined, "Primary Mac")).toBe("Not reported by this machine")
})

test("the address field accepts any text so a typed command reaches the refusal", async () => {
  expect(await Bun.file(new URL("./mcp-servers-section.tsx", import.meta.url)).text()).not.toContain('type="url"')
})
