import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"

test.each([
  ["versions up to the floor", "printf 'a GLIBC_2.2.5 b\\nc GLIBC_2.38 d\\n'", 0, "ycoding-native needs glibc 2.38"],
  ["a newer version", "printf 'a GLIBC_2.39 b\\n'", 1, "needs a newer glibc than 2.38"],
  ["a failing objdump", "printf 'a GLIBC_2.34 b\\n'; exit 1", 1, ""],
  ["no version at all", ":", 1, "no glibc version was read"],
  ["an odd version", "printf 'GLIBC_PRIVATE\\nGLIBC_2 x\\n'", 1, "no glibc version was read"],
])("glibc check with %s", async (_, objdump, status, message) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-glibc-"))
  try {
    await Bun.write(path.join(root, "x86_64-linux-gnu-objdump"), `#!/bin/sh\n${objdump}\n`)
    await fs.chmod(path.join(root, "x86_64-linux-gnu-objdump"), 0o755)
    const result = Bun.spawnSync(["sh", path.join(import.meta.dir, "glibc.sh"), root, "2.38"], { env: { ...process.env, PATH: `${root}:${process.env.PATH}` }, stdout: "pipe", stderr: "pipe" })
    expect(result.exitCode === 0 ? 0 : 1).toBe(status)
    expect(result.stdout.toString() + result.stderr.toString()).toContain(message)
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})
