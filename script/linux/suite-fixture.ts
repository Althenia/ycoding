import fs from "node:fs/promises"
import path from "node:path"

export const sha = (bytes: string | ArrayBuffer) => new Bun.CryptoHasher("sha256").update(bytes).digest("hex")

const folders = ["store", "core", "runtime", "tui"]
const manifest = "[package]\n"
export const listedManifests = folders.map((name) => `100644 ${sha(manifest)}  apps/${name}/Cargo.toml\n`).join("")
export const passed = "running 1 test\ntest a_case ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"
export const failed = "running 1 test\ntest a_case ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n"

export function suiteRecords(output: string, source: string) {
  const folder = path.join(output, `suites-${source.slice(0, 12)}`)
  const inventory = sha(folders.map((name) => `${name}-lib\tycoding-${name}\tlib\tlib\t1\n`).sort().join(""))
  const record = async (system: string, name: string, options: { log?: string; exit?: number | "timeout"; attempt?: number; machine?: string } = {}) => {
    const attempt = options.attempt ?? 1
    const log = options.log ?? passed
    const base = path.join(folder, system, `${name}-lib.${attempt}`)
    await Bun.write(`${base}.log`, log)
    await Bun.write(`${base}.json`, `${JSON.stringify({ source, inventory, program: `${name}-lib`, attempt, platform: { os: system, machine: options.machine ?? "x86_64" }, executable: "e".repeat(64), exit: options.exit ?? 0, log: sha(log) })}\n`)
  }
  const report = () => {
    const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "suites.py"), "report", output, folder, source], { stdout: "pipe", stderr: "pipe" })
    if (result.exitCode !== 0) throw new Error(result.stderr.toString())
  }
  const cause = (key: string, given: { [key: string]: unknown } = {}) => {
    const [system, name] = [key.split("/")[0]!, key.split("/")[1]!.split("::")[0]!]
    const log = path.join(folder, system, `${name}.${given.attempt ?? 1}.log`)
    return Bun.file(log).text().then((text) => Bun.write(path.join(output, "suite-causes.json"), JSON.stringify({ [key]: { class: "environment", evidence: "the clock file is absent", source, system, program: name, attempt: 1, log: sha(text), ...given } })))
  }
  const create = async () => {
    for (const name of folders) await Bun.write(path.join(output, `source/apps/${name}/Cargo.toml`), manifest)
    await Bun.write(path.join(folder, "metadata.json"), JSON.stringify({ packages: folders.map((name) => ({ name: `ycoding-${name}`, manifest_path: `/src/apps/${name}/Cargo.toml`, targets: [{ name: "lib", kind: ["lib"], test: true }] })) }))
    for (const system of ["ubuntu-24.04", "debian-13"])
      for (const name of folders) await record(system, name)
    report()
  }
  const edit = async (file: string, change: (text: string) => string) => {
    const before = await Bun.file(file).text()
    const after = change(before)
    if (after === before) throw new Error(`${file} did not change`)
    await Bun.write(file, after)
  }
  return { output, folder, record, report, cause, create, edit, remove: (file: string) => fs.rm(path.join(folder, file)) }
}
