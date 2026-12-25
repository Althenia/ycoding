import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"

const script = path.join(import.meta.dir, "frozen.py")

function run(...args: string[]) {
  return Bun.spawnSync(["python3", "-B", script, ...args], { stdout: "pipe", stderr: "pipe" })
}

async function frozen() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-frozen-"))
  const folder = path.join(root, "source")
  await Bun.write(path.join(folder, "script/build.sh"), "#!/bin/sh\n")
  await fs.chmod(path.join(folder, "script/build.sh"), 0o755)
  await Bun.write(path.join(folder, "README.md"), "frozen\n")
  await fs.symlink("README.md", path.join(folder, "link.md"))
  const list = `${folder}.sha256`
  await Bun.write(list, run("list", folder).stdout)
  return { root, folder, list }
}

test("an unchanged frozen folder passes and its list names mode, SHA-256 and path", async () => {
  const fixture = await frozen()
  try {
    const sha256 = new Bun.CryptoHasher("sha256").update("frozen\n").digest("hex")
    expect(await Bun.file(fixture.list).text()).toContain(`100644 ${sha256}  README.md\n`)
    expect(await Bun.file(fixture.list).text()).toContain("  script/build.sh\n")
    expect(run("check", fixture.folder, fixture.list).exitCode).toBe(0)
  } finally {
    await fs.rm(fixture.root, { recursive: true, force: true })
  }
})

test.each([
  ["changed content", (folder: string) => Bun.write(path.join(folder, "README.md"), "other\n"), "changed: README.md"],
  ["changed mode", (folder: string) => fs.chmod(path.join(folder, "script/build.sh"), 0o644), "changed: script/build.sh"],
  ["a missing file", (folder: string) => fs.rm(path.join(folder, "README.md")), "missing: README.md"],
  ["an extra file", (folder: string) => Bun.write(path.join(folder, "script/extra.sh"), "x\n"), "extra: script/extra.sh"],
])("a frozen folder with %s is refused and the file is named", async (_, change, message) => {
  const fixture = await frozen()
  try {
    await change(fixture.folder)
    const result = run("check", fixture.folder, fixture.list)
    expect(result.exitCode).toBe(1)
    expect(result.stdout.toString()).toContain(message)
  } finally {
    await fs.rm(fixture.root, { recursive: true, force: true })
  }
})

test("a sync writes only changed files with a new time, removes the others and keeps the named folders", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "frozen-sync-"))
  const at = (file: string) => path.join(root, file)
  for (const [file, text] of [["new/apps/same.rs", "a"], ["new/apps/changed.rs", "b"], ["old/apps/same.rs", "a"], ["old/apps/changed.rs", "a"], ["old/apps/gone.rs", "a"], ["old/target/built", "a"]] as const) await Bun.write(at(file), text)
  const long = new Date("2020-01-01T00:00:00Z")
  for (const file of ["old/apps/same.rs", "old/apps/changed.rs", "new/apps/changed.rs"]) await fs.utimes(at(file), long, long)
  const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "frozen.py"), "sync", at("new"), at("old"), "target"], { stdout: "pipe" })
  expect(result.stdout.toString()).toBe("1 files written, 1 removed\n")
  expect((await fs.stat(at("old/apps/same.rs"))).mtime).toEqual(long)
  expect((await fs.stat(at("old/apps/changed.rs"))).mtime.getTime()).toBeGreaterThan(long.getTime())
  expect(await Bun.file(at("old/apps/changed.rs")).text()).toBe("b")
  expect(await Bun.file(at("old/apps/gone.rs")).exists()).toBe(false)
  expect(await Bun.file(at("old/target/built")).exists()).toBe(true)
  await fs.rm(root, { recursive: true })
})
