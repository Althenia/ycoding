import { expect, test } from "bun:test"
import { rejects } from "node:assert/strict"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { checkLaunch, recoveryFlags } from "./recovery-chrome"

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
