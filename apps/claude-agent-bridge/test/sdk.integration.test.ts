import { expect, test } from "bun:test"
import { copyFile, chmod, mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createInterface } from "node:readline"
import { Readable } from "node:stream"

test("the official SDK starts the selected CLI and emits subscription and stream receipts", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ycoding-bridge-test-"))
  try {
    const executable = join(directory, "claude")
    await copyFile(join(import.meta.dir, "fixtures", "claude.mjs"), executable)
    await chmod(executable, 0o700)
    const bridge = Bun.spawn(["bun", "run", "./src/index.ts"], {
      cwd: join(import.meta.dir, ".."),
      stdin: "pipe",
      stdout: "pipe",
      stderr: "pipe",
    })
    const lines = createInterface({ input: Readable.fromWeb(bridge.stdout) })[Symbol.asyncIterator]()
    const send = (value: unknown) => {
      bridge.stdin.write(JSON.stringify(value) + "\n")
      bridge.stdin.flush()
    }
    const next = async (): Promise<unknown> => {
      const line = await lines.next()
      if (line.done) throw new Error("Claude Agent SDK bridge closed before sending a receipt")
      return JSON.parse(line.value)
    }
    try {
      const model = "claude-haiku-5-5"
      send({ type: "open", executable, model, tools: [] })
      const ready = await next()
      expect(ready).toMatchObject({
        type: "ready",
        version: "2.1.335",
        model,
        account: { apiProvider: "firstParty", subscriptionType: "Claude Team" },
      })
      expect(JSON.stringify(ready)).not.toContain("private@example.invalid")
      send({ type: "prompt", text: "synthetic prompt" })
      expect(await next()).toMatchObject({ type: "event", message: { type: "system", subtype: "init", model } })
      expect(await next()).toMatchObject({
        type: "event",
        message: { type: "assistant", message: { content: [{ type: "text", text: "synthetic reply" }] } },
      })
      expect(await next()).toMatchObject({
        type: "event",
        message: {
          type: "result",
          usage: { input_tokens: 7, cache_read_input_tokens: 3, cache_creation_input_tokens: 2, output_tokens: 4 },
        },
      })
      send({ type: "close", interrupt: false })
      bridge.stdin.end()
      expect(await bridge.exited).toBe(0)
    } finally {
      bridge.kill()
      await bridge.exited
    }
  } finally {
    await rm(directory, { recursive: true, force: true })
  }
}, 15_000)
