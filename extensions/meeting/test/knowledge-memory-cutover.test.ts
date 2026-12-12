import { createHash } from "node:crypto"
import fs from "node:fs/promises"
import { tmpdir } from "node:os"
import path from "node:path"
import { expect, test } from "bun:test"
import { createMeetingMemoryStore } from "../src/knowledge-memory"
import { createContextRetriever } from "../src/context-retriever"

const retired = "Memory root was migrated; this writer is retired."
const contentFor = (title: string, body: string) => `---\ntype: decision\ntitle: ${title}\n---\n\n${body}\n`
const revisionOf = (text: string) => createHash("sha256").update(text, "utf8").digest("hex")

type Patchable = "writeFile" | "lstat"

async function makeWritable(target: string): Promise<void> {
  const info = await fs.lstat(target).catch(() => undefined)
  if (!info || info.isSymbolicLink()) return
  await fs.chmod(target, 0o700).catch(() => undefined)
  if (!info.isDirectory()) return
  for (const entry of await fs.readdir(target).catch(() => [])) await makeWritable(path.join(target, entry))
}

async function workspace() {
  const directory = await fs.mkdtemp(path.join(tmpdir(), "meeting-cutover-repo-"))
  const dataHome = await fs.mkdtemp(path.join(tmpdir(), "meeting-cutover-data-"))
  const init = Bun.spawnSync(["git", "init", "-q"], { cwd: directory })
  expect(init.exitCode).toBe(0)
  const base = path.join(await fs.realpath(dataHome), "ycoding", "memory")
  return {
    store: createMeetingMemoryStore({ directory, dataHome }),
    base,
    directory,
    dataHome,
    async [Symbol.asyncDispose]() {
      await makeWritable(directory)
      await makeWritable(dataHome)
      await fs.rm(directory, { recursive: true, force: true })
      await fs.rm(dataHome, { recursive: true, force: true })
    },
  }
}

async function publish(base: string) {
  await fs.mkdir(path.join(base, ".cutover"), { recursive: true })
  await fs.writeFile(path.join(base, ".cutover", "pointer"), "generation-1\n")
}

async function snapshot(directory: string): Promise<string[]> {
  const entries = await fs.readdir(directory, { withFileTypes: true }).catch(() => [])
  const lines = await Promise.all(
    entries.map(async (entry) => {
      const target = path.join(directory, entry.name)
      if (entry.isDirectory()) return [`d ${target}`, ...(await snapshot(target))]
      return [`f ${target} ${createHash("sha256").update(await fs.readFile(target)).digest("hex")}`]
    }),
  )
  return lines.flat().sort()
}

async function refused(run: Promise<unknown>) {
  const error = await run.then(
    () => undefined,
    (failure: unknown) => failure,
  )
  expect(error).toBeDefined()
  expect((error as Error).message).toBe(retired)
}

function publishOnce(method: Patchable, base: string, when: (target: string) => boolean) {
  const original = fs[method] as (...args: unknown[]) => Promise<unknown>
  let fired = false
  ;(fs as unknown as Record<string, unknown>)[method] = async (...args: unknown[]) => {
    if (!fired && typeof args[0] === "string" && when(args[0])) {
      fired = true
      await publish(base)
    }
    return original.apply(fs, args)
  }
  return {
    fired: () => fired,
    restore: () => {
      ;(fs as unknown as Record<string, unknown>)[method] = original
    },
  }
}

async function midFlight(
  method: Patchable,
  when: (target: string) => boolean,
  operate: (store: ReturnType<typeof createMeetingMemoryStore>, revision: string) => Promise<unknown>,
) {
  await using w = await workspace()
  const seeded = contentFor("Seed", "Seeded decision.")
  const created = await w.store.apply({ scope: "knowledge", id: "seed", operation: "create", content: seeded, expectedRevision: "new" })
  expect(created.status).toBe("applied")
  const before = await snapshot(w.base)
  const patch = publishOnce(method, w.base, when)
  const outcome = await operate(w.store, revisionOf(seeded)).then(
    () => undefined,
    (failure: unknown) => failure,
  )
  patch.restore()
  expect(patch.fired()).toBe(true)
  expect((outcome as Error | undefined)?.message).toBe(retired)
  expect((await snapshot(w.base)).filter((line) => !line.includes(".cutover"))).toEqual(before)
}

test("meeting proposals commit as before while no cutover pointer exists", async () => {
  await using w = await workspace()
  const first = contentFor("First", "First decision.")
  const created = await w.store.apply({ scope: "knowledge", id: "voice/first", operation: "create", content: first, expectedRevision: "new" })
  expect(created).toMatchObject({ status: "applied", revision: revisionOf(first) })
  const second = contentFor("First", "Revised decision.")
  const replaced = await w.store.apply({ scope: "knowledge", id: "voice/first", operation: "replace", content: second, expectedRevision: revisionOf(first) })
  expect(replaced).toMatchObject({ status: "applied", revision: revisionOf(second) })
  expect(await fs.readFile(path.join(w.base, "knowledge", "voice", "first.md"), "utf8")).toBe(second)
  expect(await fs.stat(path.join(w.base, ".cutover")).then(() => true, () => false)).toBe(false)
})

test("meeting proposals are refused with the retired message and leave every byte untouched", async () => {
  await using w = await workspace()
  const seeded = contentFor("Seed", "Seeded decision.")
  await w.store.apply({ scope: "knowledge", id: "seed", operation: "create", content: seeded, expectedRevision: "new" })
  await publish(w.base)
  const before = await snapshot(w.base)
  const fresh = contentFor("Fresh", "Fresh decision.")
  await refused(w.store.apply({ scope: "knowledge", id: "fresh", operation: "create", content: fresh, expectedRevision: "new" }))
  await refused(w.store.apply({ scope: "knowledge", id: "nested/fresh", operation: "create", content: fresh, expectedRevision: "new" }))
  await refused(w.store.apply({ scope: "knowledge", id: "seed", operation: "replace", content: fresh, expectedRevision: revisionOf(seeded) }))
  await refused(w.store.apply({ scope: "repository", id: "fresh", operation: "create", content: fresh, expectedRevision: "new" }))
  expect(await snapshot(w.base)).toEqual(before)
})

test("a retired meeting root leaves no storage behind when it never existed", async () => {
  await using w = await workspace()
  await publish(w.base)
  const before = await snapshot(w.base)
  await refused(w.store.apply({ scope: "knowledge", id: "fresh", operation: "create", content: contentFor("Fresh", "Fresh."), expectedRevision: "new" }))
  expect(await snapshot(w.base)).toEqual(before)
})

test("a pointer published after the write lock is held refuses before the directory is created", async () => {
  await midFlight(
    "lstat",
    (target) => target.endsWith(path.join("knowledge", "deep")),
    (store) => store.apply({ scope: "knowledge", id: "deep/fresh", operation: "create", content: contentFor("Fresh", "Fresh."), expectedRevision: "new" }),
  )
})

test("a pointer published after the write lock is held refuses before the temporary file is written", async () => {
  await midFlight(
    "lstat",
    (target) => target.endsWith(path.join("knowledge", "fresh.md")),
    (store) => store.apply({ scope: "knowledge", id: "fresh", operation: "create", content: contentFor("Fresh", "Fresh."), expectedRevision: "new" }),
  )
})

test("a pointer published after the write lock is held refuses the rename of a created concept", async () => {
  await midFlight(
    "writeFile",
    (target) => target.endsWith(".tmp"),
    (store) => store.apply({ scope: "knowledge", id: "fresh", operation: "create", content: contentFor("Fresh", "Fresh."), expectedRevision: "new" }),
  )
})

test("a pointer published after the write lock is held refuses the rename of a replacement", async () => {
  await midFlight(
    "writeFile",
    (target) => target.endsWith(".tmp"),
    (store, revision) => store.apply({ scope: "knowledge", id: "seed", operation: "replace", content: contentFor("Seed", "Changed."), expectedRevision: revision }),
  )
})

type Workspace = Awaited<ReturnType<typeof workspace>>

const limits = { enabled: true, max_concept_bytes: 65536, max_bundle_bytes: 8388608, max_concepts: 1000 }

async function logicalRoot(w: Workspace, scope: "knowledge" | "repository") {
  if (scope === "knowledge") return path.join(w.base, "knowledge")
  const common = await fs.realpath(path.join(w.directory, ".git"))
  return path.join(w.base, "repository", `repo_${createHash("sha256").update(common).digest("hex")}`)
}

async function nativeList(w: Workspace, scope: "knowledge" | "repository", approvedRoot?: string) {
  const executable = process.env.YCODING_RUNTIME_EXECUTABLE
  if (!executable) throw new Error("YCODING_RUNTIME_EXECUTABLE must name the runtime built from this tree")
  const workspaceReal = await fs.realpath(w.directory)
  const request = {
    operation: "memory",
    action: "list",
    scope,
    approvedRoot: approvedRoot ?? (await logicalRoot(w, scope)),
    directory: workspaceReal,
    data: path.join(await fs.realpath(w.dataHome), "ycoding"),
    home: await fs.realpath(w.dataHome),
    limits,
    repository: { directory: workspaceReal, commonDirectory: path.join(workspaceReal, ".git"), worktrees: [workspaceReal] },
  }
  const child = Bun.spawn([executable, "--ycoding-internal-resources-v1"], { stdin: new Blob([JSON.stringify(request)]), stdout: "pipe", stderr: "pipe", env: {} })
  const text = await new Response(child.stdout).text()
  expect(await child.exited).toBe(0)
  return JSON.parse(text) as { ok: boolean; code?: string; value?: { concepts: { id: string }[] } }
}

async function firstUse(w: Workspace) {
  for (const scope of ["knowledge", "repository"] as const) expect((await nativeList(w, scope)).ok).toBe(true)
  expect(await fs.stat(path.join(w.base, ".cutover", "pointer")).then(() => true, () => false)).toBe(true)
}

const sharedNote = contentFor("Shared latency", "Shared latency budget for every meeting.")
const keepNote = contentFor("Keep latency", "Repository latency decision.")

async function seeded() {
  const w = await workspace()
  for (const [scope, id, content] of [["knowledge", "shared", sharedNote], ["repository", "keep", keepNote]] as const) {
    expect((await w.store.apply({ scope, id, operation: "create", content, expectedRevision: "new" })).status).toBe("applied")
  }
  return w
}

async function expectSourceReads(store: Workspace["store"]) {
  expect(await store.read({ scope: "knowledge", id: "shared" })).toMatchObject({ id: "shared", content: sharedNote, revision: revisionOf(sharedNote) })
  expect(await store.read({ scope: "repository", id: "keep" })).toMatchObject({ id: "keep", content: keepNote, revision: revisionOf(keepNote) })
  expect((await store.search({ scope: "knowledge", query: "latency" })).map((hit) => hit.id)).toEqual(["shared"])
  expect((await store.search({ scope: "repository", query: "latency" })).map((hit) => hit.id)).toEqual(["keep"])
}

async function plantInRetiredRoots(w: Workspace) {
  const control = path.join(w.base, ".cutover")
  const planted: string[] = []
  for (const name of await fs.readdir(control)) {
    if (!name.startsWith("retained")) continue
    const retiredRoot = path.join(control, name)
    if (await fs.stat(path.join(retiredRoot, "shared.md")).then(() => true, () => false)) {
      await fs.writeFile(path.join(retiredRoot, "planted.md"), contentFor("Planted", "planted latency decoy in the retired root."))
      planted.push(path.join(retiredRoot, "planted.md"))
    }
  }
  return planted
}

test("meeting reads serve the old roots before the cutover", async () => {
  await using w = await seeded()
  await expectSourceReads(w.store)
}, 60_000)

test("meeting reads after a production first use serve the published generation", async () => {
  await using w = await seeded()
  await firstUse(w)
  await expectSourceReads(w.store)
}, 60_000)

test("meeting reads never show entries planted in the retired root after publication", async () => {
  await using w = await seeded()
  await firstUse(w)
  expect((await plantInRetiredRoots(w)).length).toBeGreaterThan(0)
  await expectSourceReads(w.store)
  expect(await w.store.read({ scope: "knowledge", id: "planted" })).toBeUndefined()
  expect((await w.store.search({ scope: "knowledge", query: "decoy" })).map((hit) => hit.id)).toEqual([])
}, 60_000)

test("meeting reads after a reopen verify the generation without importing again", async () => {
  await using w = await seeded()
  await firstUse(w)
  const imported = await snapshot(w.base)
  await expectSourceReads(createMeetingMemoryStore({ directory: w.directory, dataHome: w.dataHome }))
  expect((await nativeList(w, "knowledge")).ok).toBe(true)
  expect(await snapshot(w.base)).toEqual(imported)
}, 60_000)

test("meeting reads after an interrupted first use resume with the next native open", async () => {
  await using w = await seeded()
  await firstUse(w)
  await fs.rm(path.join(w.base, ".cutover", "pointer"))
  await expect(w.store.read({ scope: "knowledge", id: "shared" })).rejects.toThrow()
  await firstUse(w)
  await expectSourceReads(createMeetingMemoryStore({ directory: w.directory, dataHome: w.dataHome }))
}, 60_000)

test("a context build uses the published content", async () => {
  await using w = await seeded()
  await firstUse(w)
  await plantInRetiredRoots(w)
  const retriever = createContextRetriever({ directory: w.directory, memory: w.store })
  const bundle = await retriever.retrieve({ query: "latency budget decision" })
  const memory = bundle.sources.filter((source) => source.kind === "knowledge").map((source) => source.id)
  expect(memory).toContain("knowledge:shared")
  expect(memory).not.toContain("knowledge:planted")
}, 60_000)

test("a write to the retired root is refused with the existing error after a real publication", async () => {
  await using w = await seeded()
  await firstUse(w)
  await refused(w.store.apply({ scope: "knowledge", id: "fresh", operation: "create", content: contentFor("Fresh", "Fresh."), expectedRevision: "new" }))
}, 60_000)

test("reads never fall back to the retired root when the pointer or generation is damaged", async () => {
  await using w = await seeded()
  await firstUse(w)
  const pointer = path.join(w.base, ".cutover", "pointer")
  const valid = await fs.readFile(pointer, "utf8")
  await fs.writeFile(pointer, "generation-1\n")
  await expect(w.store.read({ scope: "knowledge", id: "shared" })).rejects.toThrow()
  await expect(w.store.search({ scope: "knowledge", query: "latency" })).rejects.toThrow()
  const parsed = JSON.parse(valid) as { generation: string }
  const generation = path.join(w.base, ".cutover", `gen-${parsed.generation}`)
  await fs.writeFile(pointer, valid)
  const moved = `${generation}.moved`
  await fs.rename(generation, moved)
  await fs.symlink(moved, generation)
  await expect(w.store.read({ scope: "knowledge", id: "shared" })).rejects.toThrow()
}, 60_000)

test("another repository's memory never appears in this repository's reads", async () => {
  await using w = await seeded()
  await using other = await workspace()
  expect((await other.store.apply({ scope: "repository", id: "keep", operation: "create", content: contentFor("Other", "Other repository latency."), expectedRevision: "new" })).status).toBe("applied")
  await firstUse(w)
  expect((await w.store.read({ scope: "repository", id: "keep" }))?.content).toBe(keepNote)
  expect(await nativeList(w, "repository", await logicalRoot(other, "repository"))).toEqual({ ok: false, code: "UnsafePath" })
}, 60_000)

test("a physical generation path, a symlink to the logical root and the other scope's root are rejected by the native boundary", async () => {
  await using w = await seeded()
  await firstUse(w)
  const pointer = JSON.parse(await fs.readFile(path.join(w.base, ".cutover", "pointer"), "utf8")) as { generation: string }
  const generation = path.join(w.base, ".cutover", `gen-${pointer.generation}`)
  const alias = path.join(path.dirname(w.base), "alias")
  await fs.symlink(path.join(w.base, "knowledge"), alias)
  const rejected = { ok: false, code: "UnsafePath" }
  expect(await nativeList(w, "knowledge", path.join(generation, "knowledge"))).toEqual(rejected)
  expect(await nativeList(w, "knowledge", alias)).toEqual(rejected)
  expect(await nativeList(w, "knowledge", await logicalRoot(w, "repository"))).toEqual(rejected)
  expect(await nativeList(w, "repository", path.join(generation, "knowledge"))).toEqual(rejected)
}, 60_000)
