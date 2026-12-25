import { expect, test } from "bun:test"
import { resolve } from "node:path"

const runner = resolve(import.meta.dir, "final.sh")
const root = resolve(import.meta.dir, "../../..")
const launch = (args: string[], values: Record<string, string> = {}) => {
  const result = Bun.spawnSync(["bash", runner, ...args], { cwd: root, env: { PATH: process.env.PATH, ...values } })
  return { exit: result.exitCode, text: result.stdout.toString() + result.stderr.toString() }
}

test("usage identifies local-only input and output without starting a service", () => {
  const help = launch(["--help"])
  expect(help.exit).toBe(0)
  for (const key of ["--check", "--run", "OUTPUT", "YCODING_WEB_CHROME", "BEFORE_TREE", "AFTER_TREE"]) expect(help.text).toContain(key)
})

test("no arguments and no explicit browser cannot run a measurement", () => {
  expect(launch([]).exit).toBe(2)
  const result = launch(["--check", "/tmp/quota-dry-output"])
  expect(result.exit).toBe(2)
  expect(result.text).toContain("YCODING_WEB_CHROME")
})

test("the checkout is not an output destination even through a relative path", () => {
  const result = launch(["--check", "script/../apps"], { YCODING_WEB_CHROME: process.execPath })
  expect(result.exit).toBe(2)
  expect(result.text).toContain("outside")
})

test("a shared baseline and candidate cannot produce matched evidence", () => {
  const result = launch(["--check", "/tmp/quota-dry-output"], { YCODING_WEB_CHROME: process.execPath, BEFORE_TREE: root, AFTER_TREE: root })
  expect(result.exit).toBe(2)
  expect(result.text).toContain("distinct")
})

test("importing the measurement module is inert", async () => {
  const measurement = await import("./measure")
  expect(typeof measurement.measure).toBe("function")
})
