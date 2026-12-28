import fs from "node:fs/promises"
import path from "node:path"

type Program = { name: string; package: string; kind: string; target: string; harness: boolean }
type Metadata = { packages: { name: string; manifest_path: string; targets: { name: string; kind: string[]; test?: boolean }[] }[] }
type Manifest = { test?: { name: string; harness?: boolean }[]; bin?: { name: string; harness?: boolean }[] }
type Cause = { class?: string; evidence?: string; source?: string; system?: string; program?: string; attempt?: number; log?: string }
type Record = { carried_from?: string; carried_inputs?: string; carried_web?: string; source?: string; inventory?: string; program?: string; attempt?: number; platform?: { os?: string; machine?: string }; executable?: string; exit?: number | "timeout"; log?: string }

const packages = ["ycoding-store", "ycoding-core", "ycoding-runtime", "ycoding-tui"]
const passing = ["test assumption", "environment"]
const classes = [...passing, "product fault"]
const recordName = /^(.+)\.([1-9][0-9]*)\.json$/

const sha256 = (bytes: string | ArrayBuffer) => new Bun.CryptoHasher("sha256").update(bytes).digest("hex")
const digestOf = async (file: string) => (await Bun.file(file).exists()) ? sha256(await Bun.file(file).arrayBuffer()) : undefined
const entries = (folder: string) => fs.readdir(folder).then((names) => names.sort(), () => [])

async function inventory(folder: string, output: string, sourceList: string) {
  const list = await Bun.file(sourceList).text()
  const lines = list.split("\n").filter(Boolean)
  const listed = new Set(lines.map((line) => line.slice(line.indexOf(" ") + 1)))
  const common = new Bun.CryptoHasher("sha256")
  const web = new Bun.CryptoHasher("sha256")
  for (const line of lines) {
    const file = line.slice(line.indexOf("  ") + 2)
    if (/^(docs\/|[^/]*\.md$|apps\/desktop\/.*\.rs$)/.test(file)) continue
    const key = file.startsWith("apps/web/") ? web : common
    key.update(`${line}\n`)
  }
  const inputs = { source: sha256(list), common: common.digest("hex"), web: web.digest("hex") }
  const metadata = await Bun.file(path.join(folder, "metadata.json")).json() as Metadata
  const found = await Promise.all(metadata.packages.filter((item) => packages.includes(item.name)).map(async (item) => {
    const directory = path.basename(path.dirname(item.manifest_path))
    const relative = `apps/${directory}/Cargo.toml`
    const bytes = await Bun.file(path.join(output, "source", relative)).text()
    if (!listed.has(`${sha256(bytes)}  ${relative}`)) throw new Error(`Invalid Linux proof: ${relative} is not the manifest of the frozen source`)
    const manifest = Bun.TOML.parse(bytes) as Manifest
    const plain = [...manifest.test ?? [], ...manifest.bin ?? []].filter((target) => target.harness === false).map((target) => target.name)
    return item.targets.flatMap((target): Program[] => {
      const kind = ["lib", "bin", "test"].find((value) => target.kind.includes(value))
      return kind && target.test
        ? [{ name: `${directory}-${target.name}`, package: item.name, kind, target: target.name, harness: !plain.includes(target.name) }]
        : []
    })
  }))
  const programs = found.flat().sort((left, right) => left.name < right.name ? -1 : 1)
  return { programs, inputs, hash: sha256(programs.map((item) => `${item.name}\t${item.package}\t${item.kind}\t${item.target}\t${Number(item.harness)}\n`).join("")) }
}

function summary(text: string) {
  const running = [...text.matchAll(/^running (\d+) tests?$/gm)]
  const results = [...text.matchAll(/^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out.*$/gm)]
  const final = results.at(-1)
  if (!final || !running.length || running.length !== results.length || text.slice(final.index + final[0].length).trim()) return
  const counts = final.slice(1).map(Number)
  if (counts.slice(0, 4).reduce((sum, value) => sum + value, 0) !== Number(running[0]![1]) || counts[4] !== 0) return
  return counts.slice(0, 3)
}

function contradicts(text: string, status: number, tests: number[], names: string[]) {
  const words = [...text.matchAll(/^test result: (\w+)\./gm)].map((match) => match[1])
  return words.length > 1 || (words.at(-1) === "ok") !== (tests[1] === 0) || tests[1] !== names.length || (status === 0) !== (tests[1] === 0)
}

function judge(text: string, harness: boolean, status: number | "timeout") {
  const tests = harness ? summary(text) : undefined
  const listed = [...text.matchAll(/^failures:\n((?:    \S+\n)+)/gm)].flatMap((block) => block[1]!.trim().split(/\s+/))
  const names = [...new Set([...[...text.matchAll(/^test (\S+) .*\.\.\. FAILED$/gm)].map((match) => match[1]!), ...listed])].sort()
  if (status === "timeout" || status < 0) return { verdict: "killed", tests: tests ?? [0, 0, 0], names }
  if (harness && !tests) return { verdict: "no-summary", tests: [0, 0, 0], names }
  if (harness && tests && contradicts(text, status, tests, names)) return { verdict: "contradiction", tests, names }
  if (status !== 0 || tests?.[1]) return { verdict: "failed", tests: tests ?? [0, 0, 0], names }
  return { verdict: "passed", tests: tests ?? [0, 0, 0], names: [] }
}

async function assess(output: string, folder: string, sourceList: string, source: string, system: string, packaged: string) {
  const { programs, inputs, hash } = await inventory(folder, output, sourceList)
  const causesFile = Bun.file(path.join(output, "suite-causes.json"))
  const causes = (await causesFile.exists() ? await causesFile.json() : {}) as { [key: string]: Cause }
  const logs = path.join(folder, system)
  const files = (await entries(logs)).filter((name) => name.endsWith(".json"))
  const own = programs.filter((item) => item.package === packaged)
  const judged = await Promise.all(own.map(async (program) => {
    const attempts = files.flatMap((file) => {
      const match = recordName.exec(file)
      return match?.[1] === program.name ? [Number(match[2])] : []
    }).sort((left, right) => left - right)
    const records = await Promise.all(attempts.map(async (attempt) => ({
      attempt,
      record: await digestOf(path.join(logs, `${program.name}.${attempt}.json`)),
      log: await digestOf(path.join(logs, `${program.name}.${attempt}.log`)),
    })))
    const last = records.at(-1)
    const state = await (async () => {
      const empty = { provenance: [] as string[], tests: [0, 0, 0], names: [] as string[] }
      if (!last) return { verdict: "unrun", exit: "None" as string | number, ...empty }
      const record = await Bun.file(path.join(logs, `${program.name}.${last.attempt}.json`)).json().catch(() => undefined) as Record | undefined
      const status = record?.exit
      const current = record && record.source === source && record.inventory === hash && record.program === program.name &&
        record.attempt === last.attempt && record.platform?.os === system && record.platform.machine === "x86_64" &&
        Object.keys(record.platform).length === 2 && /^[0-9a-f]{64}$/.test(record.executable ?? "") &&
        last.log !== undefined && record.log === last.log && (status === "timeout" || Number.isInteger(status))
      if (!current) return { verdict: "stale", exit: status ?? "None", ...empty }
      const carried = "carried_from" in record || "carried_inputs" in record || "carried_web" in record
      const readsWeb = ["runtime-combined_pressure", "runtime-connector_relay"].includes(program.name)
      const matches = !carried || (status === 0 && typeof record.carried_from === "string" && /^[0-9a-f]{64}$/.test(record.carried_from) &&
        source === inputs.source && record.carried_inputs === inputs.common && (readsWeb ? record.carried_web === inputs.web : !("carried_web" in record)))
      if (!matches) return { verdict: "stale", exit: status ?? "None", ...empty }
      const provenance = carried ? [`CARRIED ${program.name} from source=${record.carried_from}: it passed there, and its Rust code, tests, fixtures, Cargo files and compiler are the same here (inputs=${inputs.common.slice(0, 12)})`] : []
      return { exit: status!, provenance, ...judge(await Bun.file(path.join(logs, `${program.name}.${last.attempt}.log`)).text(), program.harness, status!) }
    })()
    const keys = state.verdict === "passed" ? [] : state.names.length ? state.names.map((test) => `${program.name}::${test}`) : [program.name]
    const failures = keys.map((key) => {
      const cause = causes[`${system}/${key}`]
      const bound = last && cause && classes.includes(cause.class ?? "") && cause.evidence?.trim() && cause.source === source &&
        cause.system === system && cause.program === program.name && cause.attempt === last.attempt && cause.log === last.log
      return { key, cause: bound ? { class: cause.class!, evidence: cause.evidence!.split(/\s+/).filter(Boolean).join(" ") } : undefined }
    })
    return { program, records, failures, ...state }
  }))
  const lines = [
    `SUITE source=${source} system=${system} package=${packaged}`,
    `INVENTORY ${hash}`,
    ...judged.flatMap((item) => [
      ...item.provenance,
      `PROGRAM ${item.program.name} verdict=${item.verdict} exit=${item.exit} passed=${item.tests[0]} failed=${item.tests[1]} ignored=${item.tests[2]}`,
      ...item.records.map((record) => `RECORD ${item.program.name} ${record.attempt} record=${record.record} log=${record.log ?? "missing"}`),
      ...item.failures.flatMap((failure) => [`FAILURE ${failure.key}`, ...failure.cause ? [`CAUSE ${failure.key} ${failure.cause.class}: ${failure.cause.evidence}`] : []]),
    ]),
  ]
  const unknown = files.filter((file) => !programs.some((item) => item.name === recordName.exec(file)?.[1]))
  const open = [
    ...own.length ? [] : [`${system}/${packaged}: the inventory has no program`],
    ...judged.flatMap((item) => item.failures.flatMap((failure) => {
      const name = `${system}/${failure.key}`
      if (item.verdict === "unrun" || item.verdict === "stale") return [`${name}: ${item.verdict}`]
      if (item.verdict !== "failed") return [`${name}: ${item.verdict}, which no cause completes`]
      if (!failure.cause) return [`${name}: failed, no named cause`]
      return passing.includes(failure.cause.class) ? [] : [`${name}: product fault, blocked until the fix is in the source`]
    })),
    ...unknown.map((file) => `${system}/${file}: unknown record`),
  ]
  const totals = [0, 1, 2].map((index) => judged.reduce((sum, item) => sum + item.tests[index]!, 0))
  const closed = judged.filter((item) => item.verdict === "passed" || item.verdict === "failed").length
  return {
    open,
    lines: [
      ...lines,
      ...unknown.map((file) => `UNKNOWN ${file}`),
      `TOTAL passed=${totals[0]} failed=${totals[1]} ignored=${totals[2]}`,
      `CLOSED ${closed} of ${own.length} programs`,
    ],
  }
}

export async function validateSuite(output: string, sourceList: string, source: string, step: string, needed: { system: string; mode: string }) {
  const written = await Bun.file(path.join(output, `${step}.log`)).text()
  const packaged = `ycoding-${needed.mode}`
  if (written.split("\n")[0] !== `SUITE source=${source} system=${needed.system} package=${packaged}`)
    throw new Error(`Invalid Linux proof: ${step}: it is not the suite of this frozen source`)
  const found = await assess(output, path.join(output, `suites-${source.slice(0, 12)}`), sourceList, source, needed.system, packaged)
  if (found.open.length) throw new Error(`Invalid Linux proof: ${step}: ${found.open[0]}`)
  if (written !== `${found.lines.join("\n")}\n`) throw new Error(`Invalid Linux proof: ${step}: it does not match the records on disk`)
}
