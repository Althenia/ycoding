import { expect, test } from "bun:test"
import { createHash } from "node:crypto"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import os from "node:os"
import path from "node:path"

test("the CLI retries an interrupted attachment as a fresh verified read", async () => {
  const directory = await mkdtemp(path.join(os.tmpdir(), "ycoding-relay-"))
  const profile = path.join(directory, "profile.json")
  const bytes = Buffer.from(Uint8Array.from({ length: 65_537 }, (_, index) => index % 251))
  const digest = createHash("sha256").update(bytes).digest("hex")
  try {
    await writeFile(profile, JSON.stringify({
      origin: "https://relay.example.test", deviceID: "dev_fixture", sessionToken: "a".repeat(43),
    }), { mode: 0o600 })
    async function read(digest: string, reset = false) {
      const child = Bun.spawn([
        process.execPath, "--no-install", "--preload", path.join(import.meta.dir, "attachment-cli-peer.ts"),
        path.resolve(import.meta.dir, "../../../packages/cli/src/index.ts"),
        "remote", "attachment", "--profile", profile, "ses_fixture", digest,
      ], {
        env: { ...process.env, XDG_DATA_HOME: directory, YCODING_FIXTURE_RESET: reset ? "1" : "" },
        stdout: "pipe", stderr: "pipe", timeout: 20000,
      })
      const [code, stdout, stderr] = await Promise.all([
        child.exited, new Response(child.stdout).text(), new Response(child.stderr).text(),
      ])
      return { code, stdout, stderr }
    }
    const interrupted = await read(digest, true)
    expect(interrupted.code).not.toBe(0)
    expect(interrupted.stdout).toBe("")
    expect(interrupted.stderr).toContain("Remote attachment read did not complete")
    const fresh = await read(digest)
    expect(fresh.code, fresh.stderr).toBe(0)
    expect(JSON.parse(fresh.stdout)).toEqual({ mime: "image/png", bytes: bytes.length, data: bytes.toString("base64") })
    const corrupt = await read("0".repeat(64))
    expect(corrupt.code).not.toBe(0)
    expect(corrupt.stdout).toBe("")
    expect(corrupt.stderr).toContain("Remote attachment digest mismatch")
  } finally {
    await rm(directory, { recursive: true, force: true })
  }
}, 70000)
