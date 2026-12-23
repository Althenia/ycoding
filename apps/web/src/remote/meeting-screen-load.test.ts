import { expect, test } from "bun:test"
import { join } from "node:path"

test("a meeting screen loads once per real change, not once per unrelated store update", async () => {
  const run = Bun.spawn([process.execPath, "--conditions=browser", join(import.meta.dir, "../../test/meeting-screen-load.fixture.ts")], {
    stdout: "pipe",
    stderr: "pipe",
  })
  expect(await new Response(run.stderr).text()).toBe("")
  expect(JSON.parse(await new Response(run.stdout).text())).toEqual(["one", "two"])
})
