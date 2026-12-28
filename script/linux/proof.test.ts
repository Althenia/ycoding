import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { failed, listedManifests, passed, sha, suiteRecords } from "./suite-fixture"
import { validateSuite } from "./suite-proof"

const script = path.join(import.meta.dir, "proof.py")
const checks = await Bun.file(path.join(import.meta.dir, "checks.json")).json() as { step: string; check: string; requires: string[] }[]
const named = checks.map((item) => item.step.replace("{version}", "0.4.7"))
const steps = [...new Set(["package-0.4.7", "fixture-0.4.8", ...named.filter((step) => step !== "sandbox-ubuntu-24.04-qemu")])]
const readings = ["ycoding-native needs glibc 2.38", "ycoding-runtime needs glibc 2.38", "ycoding-chrome-host needs glibc 2.34"]
const sandboxed = "PASS full: a command runs inside bubblewrap and cannot write outside the workspace"
const frozen = `${listedManifests}100644 ${sha("readme")}  README.md\n100644 ${sha("desktop")}  apps/desktop/src/main.rs\n100644 ${sha("web")}  apps/web/src/index.ts\n100644 ${sha("guide")}  docs/guide.md\n`
const source = sha(frozen)

const rosetta = "UNPROVEN full: this bubblewrap cannot run under Rosetta emulation; the command did not run"

function run(output: string, command: string, ...args: string[]) {
  return Bun.spawnSync(["python3", "-B", script, command, output, source, ...args], { stdout: "pipe", stderr: "pipe" })
}

async function archive(output: string, folder: string, version: string, bytes: string) {
  const name = `ycoding-${version}-linux-x64.tar.gz`
  await Bun.write(path.join(output, `${folder}-${version}`, name), bytes)
  await Bun.write(path.join(output, `${folder}-${version}`, `ycoding-${version}-checksums.txt`), `${sha(bytes)}  ${name}\n`)
}

function receipts(output: string, only = steps) {
  for (const step of only) expect(run(output, "receipt", "0.4.7", step).exitCode).toBe(0)
}

test("stable 0.5.0 needs its own 0.5.1 fixture and rejects earlier package receipts", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-proof-stable-"))
  try {
    await archive(root, "package", "0.5.0", "stable bytes")
    await archive(root, "fixture", "0.5.1", "private bytes")
    for (const step of ["package-0.5.0", "fixture-0.5.1"]) {
      await Bun.write(path.join(root, `${step}.log`), "built")
      expect(run(root, "receipt", "0.5.0", step).exitCode).toBe(0)
      expect(run(root, "current", "0.5.0", step).exitCode).toBe(0)
      expect(await Bun.file(path.join(root, "done", `${step}.json`)).json()).toMatchObject({ version: "0.5.0", next: "0.5.1", source, step })
      expect(run(root, "current", "0.4.7", step).exitCode).not.toBe(0)
    }
    await refused(root, "oldest-glibc: ", "0.5.0")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test.each(["0.4.3-alpha.2", "0.4.3-alpha.3"])("the Linux alpha %s verifies its own package and uses a stable update fixture", async (version) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-proof-alpha-"))
  await archive(root, "package", version, "release bytes")
  await archive(root, "fixture", "0.4.8", "fixture bytes")
  for (const step of [`package-${version}`, "fixture-0.4.8"]) {
    await Bun.write(path.join(root, `${step}.log`), "built")
    expect(run(root, "receipt", version, step).exitCode).toBe(0)
    expect(run(root, "current", version, step).exitCode).toBe(0)
    expect(await Bun.file(path.join(root, "done", `${step}.json`)).json()).toMatchObject({ version, next: "0.4.8", source, step })
  }
})

test.each(["0.4.3-alpha.1", "0.4.3-alpha.4", "0.4.3-alpha.40", "0.4.3-alpha.4+other", "0.4.4-alpha.4"])("the Linux proof refuses %s before selecting an update fixture", (version) => {
  const result = Bun.spawnSync(["python3", "-B", script, "fixture", version], { stdout: "pipe", stderr: "pipe" })
  expect(result.exitCode).not.toBe(0)
  expect(result.stdout.toString()).toBe("")
})

async function proven(lines: Record<string, string[]> = {}, also: string[] = []) {
  const output = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-proof-"))
  await archive(output, "package", "0.4.7", "release bytes")
  await archive(output, "fixture", "0.4.8", "fixture bytes")
  for (const step of [...steps, ...also]) {
    const required = checks.filter((item) => item.step.replace("{version}", "0.4.7") === step).flatMap((item) => item.requires)
    const usual = step === "oldest-glibc" ? readings : step === "journey-ubuntu-24.04-full" ? [sandboxed] : step === "journey-debian-13-full" ? [rosetta] : []
    if (step.startsWith("suite-")) continue
    await Bun.write(path.join(output, `${step}.log`), [...required.map((line) => line.replaceAll("{version}", "0.4.7")), ...(lines[step] ?? usual), ""].join("\n"))
  }
  await Bun.write(path.join(output, "source.sha256"), frozen)
  await suiteRecords(output, source).create()
  receipts(output, [...steps, ...also])
  return output
}

async function refused(output: string, open: string, version = "0.4.7") {
  const result = run(output, "prove", version)
  expect(result.exitCode).not.toBe(0)
  expect(result.stdout.toString()).toContain(`Open: ${open}`)
  expect(await Bun.file(path.join(output, `linux-proof-${version}.json`)).exists()).toBe(false)
}

test("passed steps for the files on disk give one proof with the archive digest and the exact version lines", async () => {
  const output = await proven()
  try {
    const result = run(output, "prove", "0.4.7")
    expect(result.exitCode, result.stdout.toString()).toBe(0)
    const proof = await Bun.file(path.join(output, "linux-proof-0.4.7.json")).json()
    expect(proof.source).toBe(source)
    expect(proof.archive).toEqual({ name: "ycoding-0.4.7-linux-x64.tar.gz", size: 13, sha256: sha("release bytes") })
    expect(proof.versions).toEqual(["ycoding-tui 0.4.7", "ycoding-runtime 0.4.7"])
    for (const [key, file] of [
      ["checksums", "package-0.4.7/ycoding-0.4.7-checksums.txt"],
      ["fixture", "fixture-0.4.8/ycoding-0.4.8-linux-x64.tar.gz"],
      ["fixtureChecksums", "fixture-0.4.8/ycoding-0.4.8-checksums.txt"],
    ] as const) {
      const bytes = await Bun.file(path.join(output, file)).text()
      expect(proof[key]).toEqual({ name: path.basename(file), size: bytes.length, sha256: sha(bytes) })
    }
    expect(proof.checks).toHaveLength(checks.length)
    expect(proof.checks.filter((entry: { check: string }) => entry.check === "sandbox").map((entry: { system: string; mode: string }) => `${entry.system} ${entry.mode}`).sort()).toEqual(["debian-13 qemu", "ubuntu-24.04 journey"])
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test.each([
  ["another version of the same source", async () => {}, "oldest-glibc: ", "0.4.9"],
  ["changed archive bytes", (output: string) => archive(output, "package", "0.4.7", "rebuilt bytes"), "package-0.4.7: no receipt", "0.4.7"],
  ["a deleted archive", (output: string) => fs.rm(path.join(output, "package-0.4.7/ycoding-0.4.7-linux-x64.tar.gz")), "package-0.4.7: no receipt", "0.4.7"],
  ["a receipt from older bytes", async (output: string) => {
    await archive(output, "package", "0.4.7", "rebuilt bytes")
    receipts(output, steps.filter((step) => step !== "journey-debian-13-full"))
  }, "journey-debian-13-full: no receipt", "0.4.7"],
  ["a changed log", (output: string) => Bun.write(path.join(output, "oldest-glibc.log"), "ycoding-tui 0.4.7\n"), "oldest-glibc: ", "0.4.7"],
] as const)("%s gives no proof", async (_, change, open, version) => {
  const output = await proven()
  try {
    await change(output)
    await refused(output, open, version)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test.each([
  ["an UNPROVEN that no QEMU run can close", { "journey-debian-13-full": ["UNPROVEN full: nothing ran"] }, "journey-debian-13-full: UNPROVEN"],
  ["FAILED in a log", { "journey-debian-13-full": ["FAILED something"] }, "journey-debian-13-full: its log contains FAILED"],
  ["an UNPROVEN in the QEMU run itself", { "sandbox-debian-13-qemu": [rosetta] }, "sandbox-debian-13-qemu: UNPROVEN"],
])("%s gives no proof", async (_, lines, open) => {
  const output = await proven(lines)
  try {
    await refused(output, open)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test("version lines of 0.4.70 give no proof", async () => {
  const output = await proven()
  try {
    await Bun.write(path.join(output, "oldest-glibc.log"), [...readings, "ycoding-tui 0.4.70", "ycoding-runtime 0.4.70", ""].join("\n"))
    receipts(output, ["oldest-glibc"])
    await refused(output, 'oldest-glibc: its log has no line "ycoding-tui 0.4.7"')
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test.each([
  ["journey-debian-13-restricted", "restricted"],
  ["browser-ubuntu-24.04", "browser"],
] as const)("%s with the right archive but the wrong installed runtime gives no proof", async (step, mode) => {
  const output = await proven()
  try {
    const log = path.join(output, `${step}.log`)
    const before = await Bun.file(log).text()
    const expected = `PASS ${mode}: installed ycoding-tui 0.4.7 and ycoding-runtime 0.4.7`
    const after = before.replace(expected, `${expected}0`)
    await Bun.write(log, after)
    receipts(output, [step])
    await refused(output, `${step}: its log has no line "${expected}"`)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test("Ubuntu's Rosetta line is not closed by Debian's QEMU run", async () => {
  const output = await proven({ "journey-ubuntu-24.04-full": [rosetta] })
  try {
    await refused(output, "journey-ubuntu-24.04-full: UNPROVEN")
    expect(run(output, "prove", "0.4.7").stdout.toString()).toContain("Open: sandbox-ubuntu-24.04-qemu")
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test("Ubuntu's Rosetta line is closed by a QEMU run of Ubuntu with the same archive", async () => {
  const output = await proven({ "journey-ubuntu-24.04-full": [rosetta] }, ["sandbox-ubuntu-24.04-qemu"])
  try {
    expect(run(output, "prove", "0.4.7").exitCode).toBe(0)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test.each(["journey-ubuntu-24.04-full", "journey-ubuntu-24.04-restricted", "oldest-glibc"])("an unrelated UNPROVEN in %s stays open with every QEMU receipt", async (step) => {
  const required = checks.filter((item) => item.step === step).flatMap((item) => item.requires).map((line) => line.replaceAll("{version}", "0.4.7"))
  const output = await proven({ [step]: [...required, ...(step === "oldest-glibc" ? readings : []), sandboxed, "UNPROVEN full: nothing ran"] }, ["sandbox-ubuntu-24.04-qemu"])
  try {
    await refused(output, `${step}: UNPROVEN full: nothing ran`)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test.each([
  ["no receipt", async (output: string) => fs.rm(path.join(output, "done/sandbox-debian-13-qemu.json"))],
  ["a receipt for another archive digest", async (output: string) => {
    await archive(output, "package", "0.4.7", "rebuilt bytes")
    receipts(output, steps.filter((step) => step !== "sandbox-debian-13-qemu"))
  }],
])("Debian's Rosetta line with %s from its QEMU run gives no proof", async (_, change) => {
  const output = await proven()
  try {
    await change(output)
    await refused(output, "journey-debian-13-full: UNPROVEN")
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test.each(["package-0.4.7", "fixture-0.4.8"])("a missing or old receipt of %s gives no proof", async (step) => {
  const output = await proven()
  try {
    await fs.rm(path.join(output, `done/${step}.json`))
    await refused(output, `${step}: no receipt`)
    receipts(output, [step])
    await Bun.write(path.join(output, `${step}.log`), "another attempt\n")
    await refused(output, `${step}: no receipt`)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test("a new fixture leaves the glibc and browser receipts current and the journeys stale", async () => {
  const output = await proven()
  try {
    await archive(output, "fixture", "0.4.8", "rebuilt fixture")
    const current = (step: string) => run(output, "current", "0.4.7", step).exitCode === 0
    expect(["oldest-glibc", "browser-ubuntu-24.04", "browser-debian-13", "journey-debian-13-full"].map(current)).toEqual([true, true, true, false])
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test.each([
  ["two of three readings", readings.slice(0, 2), "needs one readable glibc reading of ycoding-chrome-host, found 0"],
  ["an empty reading", [...readings.slice(0, 2), "ycoding-chrome-host needs glibc "], "needs one readable glibc reading of ycoding-chrome-host"],
  ["a doubled reading", [...readings, readings[0]!], "needs one readable glibc reading of ycoding-native, found 2"],
  ["a newer reading", [...readings.slice(0, 2), "ycoding-chrome-host needs glibc 2.39"], "needs glibc 2.39, newer than 2.38"],
])("a glibc log with %s gives no proof", async (_, lines, open) => {
  const output = await proven({ "oldest-glibc": lines })
  try {
    const result = run(output, "prove", "0.4.7")
    expect(result.exitCode).not.toBe(0)
    expect(result.stdout.toString()).toContain(open)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

const step = "suite-debian-13-core"
const counted = (count: number) => `test result: FAILED. 0 passed; ${count} failed; 0 ignored; 0 measured; 0 filtered out\n`
const unnamed = `running 2 tests\ntest a_case ... FAILED\n${counted(2)}`
const both = `running 2 tests\ntest a_case ... FAILED\ntest b_case ... FAILED\n\nfailures:\n    a_case\n    b_case\n\n${counted(2)}`
const caused = async (records: Records, tests: string[]) => {
  const given: object[] = []
  for (const test of tests) {
    await records.cause(`debian-13/core-lib::${test}`)
    given.push(await Bun.file(path.join(records.output, "suite-causes.json")).json())
  }
  await Bun.write(path.join(records.output, "suite-causes.json"), JSON.stringify(Object.assign({}, ...given)))
}
const summed = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s"
const childOnly = `running 1 test\nchild| running 1 test\nchild| test a_case ... ok\nchild| ${summed}\n`
const prefixed = `${childOnly}test a_case ... ok\n${summed}\n`
const unprefixed = `running 1 test\nrunning 1 test\ntest a_case ... ok\n${summed}\n`
const logged = (log: string) => reported((records) => records.record("debian-13", "core", { log }))
type Records = ReturnType<typeof suiteRecords>
const lines = (change: (text: string) => string) => (records: Records, output: string) => records.edit(path.join(output, `${step}.log`), change)
const twice = (start: string) => lines((text) => text.replace(new RegExp(`^${start}.*$`, "m"), "$&\n$&"))
const reported = (change: (records: Records) => Promise<unknown>) => async (records: Records) => {
  await change(records)
  records.report()
}
const record = "debian-13/core-lib.1.json"
const value = (change: object) => async (records: Records) => records.edit(path.join(records.folder, record), (text) => JSON.stringify({ ...JSON.parse(text), ...change }))
const broke = async (records: Records, given?: { [key: string]: unknown }, log = failed, exit: number | "timeout" = 101, key = "debian-13/core-lib::a_case") => {
  await records.record("debian-13", "core", { log, exit })
  await records.cause(key, given)
}
const differs = "it does not match the records on disk"
const carried = { carried_from: "b".repeat(64), carried_inputs: sha(listedManifests) }
const stale = "debian-13/core-lib: stale"

test.each<[string, (records: Records, output: string) => Promise<unknown>, string | undefined]>([
  ["untouched records", async () => {}, undefined],
  ["a carried pass with matching inputs", reported(value(carried)), undefined],
  ["a carried pass with mismatched inputs", reported(value({ ...carried, carried_inputs: carried.carried_inputs.slice(0, 12) + "f".repeat(52) })), stale],
  ["a carried pass with a malformed origin", reported(value({ ...carried, carried_from: "not-a-source" })), stale],
  ["a carried pass with unrelated Web inputs", reported(value({ ...carried, carried_web: sha("") })), stale],
  ["a carried pass without its origin", reported(value({ carried_inputs: carried.carried_inputs })), stale],
  ["a carried pass without its inputs", reported(value({ carried_from: carried.carried_from })), stale],
  ["a carried failure with a cause", reported(async (records) => { await broke(records); await value(carried)(records) }), stale],
  ["a later fresh attempt after a carried pass", reported(async (records) => { await value(carried)(records); await records.record("debian-13", "core", { attempt: 2 }) }), undefined],
  ["a carried pass with its provenance removed", async (records, output) => {
    await reported(value(carried))(records)
    await lines((text) => text.replace(/^CARRIED .*\n/m, ""))(records, output)
  }, differs],
  ["a program listed twice", twice("PROGRAM core-lib"), differs],
  ["a record listed twice", twice("RECORD core-lib"), differs],
  ["a missing program and a count that agrees with itself", lines((text) => text.replace(/^(PROGRAM|RECORD) core-lib.*\n/gm, "").replace("CLOSED 1 of 1", "CLOSED 0 of 0")), differs],
  ["a program that is not in the inventory", lines((text) => text.replace("TOTAL", "PROGRAM core-ghost verdict=passed exit=0 passed=1 failed=0 ignored=0\nTOTAL").replace("1 of 1", "2 of 2")), differs],
  ["a program that never ran", reported(async (records) => { await records.remove(record) }), "debian-13/core-lib: unrun"],
  ["a changed record", value({ executable: "f".repeat(64) }), differs],
  ["a changed log", (records) => fs.appendFile(path.join(records.folder, "debian-13/core-lib.1.log"), "later\n"), "debian-13/core-lib: stale"],
  ["a record of another source", value({ source: "d".repeat(64) }), "debian-13/core-lib: stale"],
  ["a record of another system", value({ platform: { os: "ubuntu-24.04", machine: "x86_64" } }), "debian-13/core-lib: stale"],
  ["a record of another program", value({ program: "store-lib" }), "debian-13/core-lib: stale"],
  ["a record of another attempt", value({ attempt: 2 }), "debian-13/core-lib: stale"],
  ["an edited exit", value({ exit: 101 }), "debian-13/core-lib: contradiction, which no cause completes"],
  ["an unknown record", reported((records) => records.record("debian-13", "ghost")), "debian-13/ghost-lib.1.json: unknown record"],
  ["a timeout with a cause", reported((records) => broke(records, {}, "running 1 test\n", "timeout", "debian-13/core-lib")), "debian-13/core-lib: killed, which no cause completes"],
  ["no summary with a cause", reported((records) => broke(records, {}, "running 1 test\n", 0, "debian-13/core-lib")), "debian-13/core-lib: no-summary, which no cause completes"],
  ["a prefixed child beside the outer summary", logged(prefixed), undefined],
  ["a summary only a prefixed child printed", logged(childOnly), "debian-13/core-lib: no-summary, which no cause completes"],
  ["an unprefixed child that ended before its summary", logged(unprefixed), "debian-13/core-lib: no-summary, which no cause completes"],
  ["exit 0 with a counted failure and its cause", reported((records) => broke(records, {}, failed, 0)), "debian-13/core-lib::a_case: contradiction, which no cause completes"],
  ["a failing exit with no counted failure and a cause", reported((records) => broke(records, {}, passed, 101, "debian-13/core-lib")), "debian-13/core-lib: contradiction, which no cause completes"],
  ["two failures, one name and one cause", reported((records) => broke(records, {}, unnamed, 101)), "debian-13/core-lib::a_case: contradiction, which no cause completes"],
  ["a failed name under a summary of no failure", reported((records) => broke(records, {}, `running 1 test\ntest a_case ... FAILED\n${summed}\n`, 101)), "debian-13/core-lib::a_case: contradiction, which no cause completes"],
  ["two final summaries", reported((records) => broke(records, {}, failed + failed, 101)), "debian-13/core-lib::a_case: contradiction, which no cause completes"],
  ["an ok summary that counts a failure", reported((records) => broke(records, {}, failed.replace("FAILED. ", "ok. "), 101)), "debian-13/core-lib::a_case: contradiction, which no cause completes"],
  ["two failures that each have their cause", reported(async (records) => { await records.record("debian-13", "core", { log: both, exit: 101 }); await caused(records, ["a_case", "b_case"]) }), undefined],
  ["two failures with one cause", reported(async (records) => { await records.record("debian-13", "core", { log: both, exit: 101 }); await caused(records, ["a_case"]) }), "debian-13/core-lib::b_case: failed, no named cause"],
  ["a failure with its own cause", reported((records) => broke(records)), undefined],
  ["a cause of another source", reported((records) => broke(records, { source: "d".repeat(64) })), "debian-13/core-lib::a_case: failed, no named cause"],
  ["a cause of another system", reported((records) => broke(records, { system: "ubuntu-24.04" })), "debian-13/core-lib::a_case: failed, no named cause"],
  ["a cause of another program", reported((records) => broke(records, { program: "store-lib" })), "debian-13/core-lib::a_case: failed, no named cause"],
  ["a cause of an earlier attempt", reported(async (records) => { await broke(records); await records.record("debian-13", "core", { log: failed, exit: 101, attempt: 2 }) }), "debian-13/core-lib::a_case: failed, no named cause"],
  ["a cause of another log", reported((records) => broke(records, { log: "d".repeat(64) })), "debian-13/core-lib::a_case: failed, no named cause"],
  ["a cause without evidence", reported((records) => broke(records, { evidence: " " })), "debian-13/core-lib::a_case: failed, no named cause"],
  ["a product fault", reported((records) => broke(records, { class: "product fault" })), "debian-13/core-lib::a_case: product fault, blocked until the fix is in the source"],
  ["a passed second attempt beside a failed first", reported(async (records) => { await records.record("debian-13", "core", { log: failed, exit: 101 }); await records.record("debian-13", "core", { attempt: 2 }) }), undefined],
])("proof.py and the finalizer give one answer for %s", async (_, change, reason) => {
  const output = await proven()
  try {
    await change(suiteRecords(output, source), output)
    receipts(output, steps.filter((name) => name.startsWith("suite-")))
    const produced = run(output, "prove", "0.4.7")
    const finalized = await validateSuite(output, path.join(output, "source.sha256"), source, step, { system: "debian-13", mode: "core" }).then(() => undefined, (error: Error) => error.message)
    const opened = produced.stdout.toString().split("\n").filter((line) => line.startsWith(`Open: ${step}: `))
    expect(opened).toEqual(reason ? [`Open: ${step}: ${reason}`] : [])
    expect(produced.exitCode === 0).toBe(reason === undefined)
    expect(finalized).toBe(reason ? `Invalid Linux proof: ${step}: ${reason}` : undefined)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

test("a suite of another source and a missing receipt give no proof", async () => {
  const output = await proven()
  try {
    await fs.rm(path.join(output, `done/${step}.json`))
    await refused(output, `${step}: no receipt`)
    await suiteRecords(output, source).edit(path.join(output, `${step}.log`), (text) => text.replace(source, "d".repeat(64)))
    receipts(output, [step])
    await refused(output, `${step}: it is not the suite of this frozen source`)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})

const debian = "sandbox-debian-13-qemu"

test.each([
  ["no receipt", async (output: string) => fs.rm(path.join(output, `done/${debian}.json`))],
  ["a receipt for another archive", async (output: string) => {
    await archive(output, "package", "0.4.7", "rebuilt bytes")
    receipts(output, steps.filter((step) => step !== debian))
  }],
  ["a receipt of an older source", async (output: string) => {
    const receipt = path.join(output, `done/${debian}.json`)
    await Bun.write(receipt, (await Bun.file(receipt).text()).replace(source, "b".repeat(64)))
  }],
  ["a failed run", async (output: string) => {
    await fs.appendFile(path.join(output, `${debian}.log`), "FAILED something\n")
    receipts(output, [debian])
  }],
  ["a changed log", async (output: string) => fs.appendFile(path.join(output, `${debian}.log`), "later\n")],
  ["no log", async (output: string) => fs.rm(path.join(output, `${debian}.log`))],
])("Debian 13 with a sandboxed journey and %s from its QEMU run gives no proof", async (_, change) => {
  const output = await proven({ "journey-debian-13-full": [sandboxed] })
  try {
    await change(output)
    await refused(output, `${debian}: `)
  } finally {
    await fs.rm(output, { recursive: true, force: true })
  }
})
