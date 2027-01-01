import { expect, test } from "bun:test"
import { rejects } from "node:assert/strict"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { checkLaunch, recoveryFlags, withRecoveryChrome } from "./recovery-chrome"

test("recovery Chrome requires one new isolated profile, mock credentials and the renderer sandbox", async () => {
  const profile = await mkdtemp(join(tmpdir(), "ycoding-recovery-chrome-"))
  try {
    const flags = recoveryFlags(profile)
    expect(flags).toContain(`--user-data-dir=${profile}`)
    expect(flags).toContain("--use-mock-keychain")
    expect(flags).toContain("--password-store=basic")
    await checkLaunch(profile, flags)
    for (const remove of ["--use-mock-keychain", "--password-store=basic", `--user-data-dir=${profile}`])
      await rejects(checkLaunch(profile, flags.filter((flag) => flag !== remove)))
    for (const extra of ["--no-sandbox", "--disable-gpu-sandbox", "--disable-setuid-sandbox", "--user-data-dir=other", "--password-store=other"])
      await rejects(checkLaunch(profile, [...flags, extra]))
    await writeFile(join(profile, "existing"), "not fresh")
    await rejects(checkLaunch(profile, flags))
  } finally {
    await rm(profile, { recursive: true })
  }
})

test("withRecoveryChrome detects sandbox initialization failure from streamed stderr", async () => {
  const bin = await mkdtemp(join(tmpdir(), "ycoding-recovery-chrome-bin-"))
  const fakeChrome = join(bin, "chrome-headless-shell")
  try {
    await writeFile(fakeChrome, "#!/bin/sh\n[ \"$1\" = --version ] && { echo \"Chromium 999.0.0.0\"; exit 0; }\nprintf 'Failed to ' >&2\nprintf 'initialize sandbox\\n' >&2\nexec sleep 30\n", { mode: 0o755 })
    const pending = Promise.withResolvers<void>()
    await rejects(
      withRecoveryChrome(fakeChrome, new URL("http://127.0.0.1:1/"), pending.promise, 5_000),
      /Chrome sandbox initialization failed/,
    )
  } finally {
    await rm(bin, { recursive: true, force: true })
  }
})
