import { expect, test } from "bun:test"

test("rejects malformed input through the protocol", async () => {
  const process = Bun.spawn(["bun", "run", "./src/index.ts"], {
    cwd: import.meta.dir + "/..",
    stdin: "pipe",
    stdout: "pipe",
    stderr: "pipe",
  })
  process.stdin.write("not-json\n")
  process.stdin.end()
  const output = await new Response(process.stdout).text()
  expect(await process.exited).toBe(1)
  expect(output.trim()).toBe(JSON.stringify({ type: "error", kind: "protocol" }))
})
