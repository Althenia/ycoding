import { expect, test } from "bun:test"
import { createHash } from "node:crypto"
import fs from "node:fs/promises"
import path from "node:path"
import { Effect } from "effect"
import { memoryFixture, note } from "./lib/memory"

const retired = "Memory root was migrated; this writer is retired."
const generatedIndex = "---\ntype: Index\n---\n# orphan\n\nGenerated index. Edit concept Markdown, not this file.\n"

type Patchable = "writeFile" | "lstat" | "readdir"

async function populate(f: Awaited<ReturnType<typeof memoryFixture>>) {
  const status = await f.run(f.store.status())
  const keep = await f.run(f.store.write({ id: "keep", content: note("Keep") }))
  const gone = await f.run(f.store.write({ id: "gone", content: note("Gone") }))
  const trashed = await f.run(f.store.delete({ id: "gone", expectedDigest: gone.digest }))
  await fs.mkdir(path.join(status.root, "orphan"))
  await fs.writeFile(path.join(status.root, "orphan", "index.md"), generatedIndex)
  return { status, keep, trashed }
}

async function seed() {
  const f = await memoryFixture()
  const { status, keep, trashed } = await populate(f)
  const preview = await f.run(f.store.vacuum({}))
  expect(preview.removed).toEqual(["orphan/index.md"])
  expect(await fs.stat(path.join(status.base, ".cutover")).then(() => true, () => false)).toBe(false)
  return { f, base: status.base, root: status.root, keep, trashed, vacuumDigest: preview.digest }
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
      const bytes = await fs.readFile(target)
      return [`f ${target} ${createHash("sha256").update(bytes).digest("hex")}`]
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
  when: (root: string) => (target: string) => boolean,
  operate: (context: Awaited<ReturnType<typeof seed>>) => Promise<unknown>,
) {
  const context = await seed()
  try {
    const before = await snapshot(context.base)
    const patch = publishOnce(method, context.base, when(context.root))
    const outcome = await operate(context).then(
      () => undefined,
      (failure: unknown) => failure,
    )
    patch.restore()
    expect(patch.fired()).toBe(true)
    expect((outcome as Error | undefined)?.message).toBe(retired)
    const after = await snapshot(context.base)
    expect(after.filter((line) => !line.includes(".cutover"))).toEqual(before)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}

test("memory writes commit as before while no cutover pointer exists", async () => {
  const { f, base, root, keep, trashed, vacuumDigest } = await seed()
  try {
    expect(await f.run(f.store.vacuum({ dryRun: false, expectedDigest: vacuumDigest }))).toMatchObject({
      removed: ["orphan/index.md"],
    })
    await f.run(f.store.write({ id: "fresh", content: note("Fresh") }))
    await f.run(f.store.write({ id: "keep", content: note("Changed"), expectedDigest: keep.digest }))
    await f.run(f.store.restore({ trashID: trashed.trashID, expectedDigest: trashed.digest }))
    expect(await fs.stat(path.join(base, ".cutover")).then(() => true, () => false)).toBe(false)
    expect(await fs.readFile(path.join(root, "fresh.md"), "utf8")).toBe(note("Fresh"))
    expect(await fs.readFile(path.join(root, "keep.md"), "utf8")).toBe(note("Changed"))
    expect(await fs.readFile(path.join(root, "gone.md"), "utf8")).toBe(note("Gone"))
    expect(await fs.stat(path.join(root, "orphan")).then(() => true, () => false)).toBe(false)
  } finally {
    await f[Symbol.asyncDispose]()
  }
})

test("a vacuum preview before any cutover creates no migration and apply acts on the digest it reports", async () => {
  const { f, base, root, vacuumDigest } = await seed()
  try {
    const first = await f.run(f.store.vacuum({}))
    const second = await f.run(f.store.vacuum({ dryRun: true }))
    expect(first).toEqual(second)
    expect(first).toMatchObject({ dryRun: true, digest: vacuumDigest, removed: ["orphan/index.md"] })
    expect(await fs.stat(path.join(base, ".cutover")).then(() => true, () => false)).toBe(false)
    const applied = await f.run(f.store.vacuum({ dryRun: false, expectedDigest: first.digest }))
    expect(applied).toMatchObject({ dryRun: false, digest: first.digest, removed: ["orphan/index.md"] })
    expect(await fs.stat(path.join(root, "orphan")).then(() => true, () => false)).toBe(false)
    expect(await fs.stat(path.join(base, ".cutover")).then(() => true, () => false)).toBe(false)
  } finally {
    await f[Symbol.asyncDispose]()
  }
}, 60_000)

test("every mutating operation is refused with the retired message and leaves every byte untouched", async () => {
  const { f, base, keep, trashed, vacuumDigest } = await seed()
  try {
    await publish(base)
    const before = await snapshot(base)
    await refused(f.run(f.store.write({ id: "fresh", content: note("Fresh") })))
    await refused(f.run(f.store.write({ id: "nested/fresh", content: note("Fresh") })))
    await refused(f.run(f.store.write({ id: "keep", content: note("Changed"), expectedDigest: keep.digest })))
    await refused(f.run(f.store.write({ scope: "knowledge", id: "shared", content: note("Shared") })))
    await refused(f.run(f.store.delete({ id: "keep", expectedDigest: keep.digest })))
    await refused(f.run(f.store.restore({ trashID: trashed.trashID, expectedDigest: trashed.digest })))
    await refused(f.run(f.store.purge({ trashID: trashed.trashID, expectedDigest: trashed.digest })))
    await refused(f.run(f.store.vacuum({ dryRun: false, expectedDigest: vacuumDigest })))
    await refused(f.run(f.store.graph()))
    await refused(f.run(f.store.graph({ scope: "knowledge" })))
    expect(await snapshot(base)).toEqual(before)
  } finally {
    await f[Symbol.asyncDispose]()
  }
})

test("a retired memory root leaves no storage behind when it never existed", async () => {
  await using f = await memoryFixture()
  const status = await f.run(f.store.status())
  await publish(status.base)
  const before = await snapshot(status.base)
  await refused(f.run(f.store.write({ id: "fresh", content: note("Fresh") })))
  await refused(f.run(f.store.write({ scope: "knowledge", id: "shared", content: note("Shared") })))
  await refused(f.run(f.store.graph()))
  expect(await snapshot(status.base)).toEqual(before)
})

test("a pointer published after the lease is held still refuses the temporary-file commit", async () => {
  await midFlight(
    "writeFile",
    () => (target) => target.endsWith(".tmp"),
    ({ f }) => f.run(f.store.write({ id: "fresh", content: note("Fresh") })),
  )
})

test("a pointer published after the lease is held still refuses a replacement", async () => {
  await midFlight(
    "writeFile",
    () => (target) => target.endsWith(".tmp"),
    ({ f, keep }) => f.run(f.store.write({ id: "keep", content: note("Changed"), expectedDigest: keep.digest })),
  )
})

test("a pointer published after the lease is held still refuses a delete", async () => {
  await midFlight(
    "writeFile",
    () => (target) => target.endsWith(".tmp"),
    ({ f, keep }) => f.run(f.store.delete({ id: "keep", expectedDigest: keep.digest })),
  )
})

test("a pointer published after the lease is held still refuses a graph export", async () => {
  await midFlight(
    "writeFile",
    () => (target) => target.endsWith(".tmp"),
    ({ f }) => f.run(f.store.graph()),
  )
})

test("a pointer published after the lease is held still refuses a restore", async () => {
  await midFlight(
    "lstat",
    (root) => (target) => target.startsWith(path.join(root, "trash", "trash_")) && target.endsWith(".md"),
    ({ f, trashed }) => f.run(f.store.restore({ trashID: trashed.trashID, expectedDigest: trashed.digest })),
  )
})

test("a pointer published after the lease is held still refuses a purge", async () => {
  await midFlight(
    "lstat",
    (root) => (target) => target.startsWith(path.join(root, "trash", "trash_")) && target.endsWith(".md"),
    ({ f, trashed }) => f.run(f.store.purge({ trashID: trashed.trashID, expectedDigest: trashed.digest })),
  )
})

test("a pointer published after the lease is held still refuses a vacuum removal", async () => {
  await midFlight(
    "readdir",
    (root) => (target) => target === root,
    ({ f, vacuumDigest }) => f.run(f.store.vacuum({ dryRun: false, expectedDigest: vacuumDigest })),
  )
})

async function exists(target: string) {
  return fs.stat(target).then(() => true, () => false)
}

async function seedBoth() {
  const context = await seed()
  const shared = await context.f.run(context.f.store.write({ scope: "knowledge", id: "shared", content: note("Shared latency") }))
  return { ...context, shared }
}

async function expectSourceReads(
  store: Awaited<ReturnType<typeof seed>>["f"]["store"],
  context: Awaited<ReturnType<typeof seedBoth>>,
) {
  const run = context.f.run
  for (const [scope, id, digest, query] of [
    ["repository", "keep", context.keep.digest, "Keep"],
    ["knowledge", "shared", context.shared.digest, "latency"],
  ] as const) {
    expect((await run(store.list({ scope }))).concepts.map((item) => item.id)).toContain(id)
    expect(await run(store.read({ scope, id }))).toMatchObject({ id, digest })
    expect((await run(store.search({ scope, query }))).hits.map((item) => item.id)).toContain(id)
  }
}

test("native reads serve the old roots while the first-use migration is refused", async () => {
  const context = await seedBoth()
  try {
    await fs.writeFile(path.join(context.base, "repository", "stray.txt"), "not a root\n")
    await expectSourceReads(context.f.store, context)
    expect(await exists(path.join(context.base, ".cutover", "pointer"))).toBe(false)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("native reads after the first-use migration serve the published generation", async () => {
  const context = await seedBoth()
  try {
    await expectSourceReads(context.f.store, context)
    expect(await exists(path.join(context.base, ".cutover", "pointer"))).toBe(true)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("native reads after a reopen verify the generation without importing again", async () => {
  const context = await seedBoth()
  try {
    await expectSourceReads(context.f.store, context)
    const imported = await snapshot(context.base)
    await expectSourceReads(context.f.make(), context)
    expect(await snapshot(context.base)).toEqual(imported)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

async function expectReadOnlyViews(context: Awaited<ReturnType<typeof seedBoth>>, store = context.f.store) {
  const before = await snapshot(context.base)
  expect((await context.f.run(store.trash({}))).entries).toEqual([
    { id: "gone", trashID: context.trashed.trashID, digest: context.trashed.digest },
  ])
  expect(await context.f.run(store.vacuum({}))).toMatchObject({ dryRun: true, digest: context.vacuumDigest, removed: ["orphan/index.md"] })
  expect((await context.f.run(store.status())).base).toBe(context.base)
  expect(await snapshot(context.base)).toEqual(before)
}

async function retained(base: string) {
  const control = path.join(base, ".cutover")
  const names = (await fs.readdir(control)).filter((name) => name.startsWith("retained"))
  return names.map((name) => path.join(control, name))
}

async function plantDecoys(context: Awaited<ReturnType<typeof seedBoth>>) {
  await using decoy = await memoryFixture()
  const status = await decoy.run(decoy.store.status())
  const written = await decoy.run(decoy.store.write({ id: "decoy", content: note("Decoy") }))
  await decoy.run(decoy.store.delete({ id: "decoy", expectedDigest: written.digest }))
  const trash = path.join(status.root, "trash")
  let planted = 0
  for (const root of await retained(context.base)) {
    if (!(await exists(path.join(root, "keep.md")))) continue
    await fs.mkdir(path.join(root, "trash"), { recursive: true })
    for (const name of await fs.readdir(trash)) await fs.copyFile(path.join(trash, name), path.join(root, "trash", `${name}`))
    await fs.mkdir(path.join(root, "decoy-orphan"))
    await fs.writeFile(path.join(root, "decoy-orphan", "index.md"), generatedIndex)
    planted += 1
  }
  expect(planted).toBeGreaterThan(0)
  return (await fs.readdir(trash)).filter((name) => name.endsWith(".json")).map((name) => name.replace(/\.json$/, ""))
}

test("status, trash listing and vacuum preview keep working after the cutover pointer is published", async () => {
  const context = await seedBoth()
  try {
    await expectSourceReads(context.f.store, context)
    expect(await exists(path.join(context.base, ".cutover", "pointer"))).toBe(true)
    const before = await snapshot(context.base)
    expect((await context.f.run(context.f.store.trash({}))).entries.map((item) => item.trashID)).toEqual([context.trashed.trashID])
    expect(await context.f.run(context.f.store.vacuum({}))).toMatchObject({ dryRun: true, digest: context.vacuumDigest })
    expect((await context.f.run(context.f.store.status())).base).toBe(context.base)
    expect(await snapshot(context.base)).toEqual(before)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("trash listing and vacuum preview serve the old roots while the first-use migration is refused", async () => {
  const context = await seedBoth()
  try {
    await fs.writeFile(path.join(context.base, "repository", "stray.txt"), "not a root\n")
    await expectReadOnlyViews(context)
    expect(await exists(path.join(context.base, ".cutover", "pointer"))).toBe(false)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("trash listing and vacuum preview after a reopen read the generation without importing again", async () => {
  const context = await seedBoth()
  try {
    await expectSourceReads(context.f.store, context)
    await expectReadOnlyViews(context, context.f.make())
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("trash listing and vacuum preview fail closed after an interrupted first use until the next open resumes it", async () => {
  const context = await seedBoth()
  try {
    await expectSourceReads(context.f.store, context)
    await fs.rm(path.join(context.base, ".cutover", "pointer"))
    expect(await exists(path.join(context.base, ".cutover", "intent"))).toBe(true)
    await expect(context.f.run(context.f.store.trash({}))).rejects.toThrow()
    await expect(context.f.run(context.f.store.vacuum({}))).rejects.toThrow()
    expect(await exists(path.join(context.base, ".cutover", "pointer"))).toBe(false)
    await expectSourceReads(context.f.store, context)
    expect(await exists(path.join(context.base, ".cutover", "pointer"))).toBe(true)
    await expectReadOnlyViews(context)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("an existing receipt lists with the same fields before the cutover and after publication", async () => {
  const context = await seedBoth()
  try {
    const expected = { id: "gone", trashID: context.trashed.trashID, digest: context.trashed.digest }
    const before = await context.f.run(context.f.store.trash({}))
    expect(before).toMatchObject({ entries: [expected], total: 1, warnings: [] })
    expect(await exists(path.join(context.base, ".cutover"))).toBe(false)
    await expectSourceReads(context.f.store, context)
    expect(await exists(path.join(context.base, ".cutover", "pointer"))).toBe(true)
    expect(await context.f.run(context.f.store.trash({}))).toEqual(before)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("trash and vacuum preview reject a root other than the approved logical root", async () => {
  const context = await seedBoth()
  try {
    await expectSourceReads(context.f.store, context)
    const generation = JSON.parse(await fs.readFile(path.join(context.base, ".cutover", "pointer"), "utf8")) as { generation: string }
    const physical = path.join(context.base, ".cutover", `gen-${generation.generation}`, "knowledge")
    for (const other of [path.join(context.base, "knowledge"), physical]) {
      const location = "Memory location changed during approval; retry the operation."
      expect((await context.f.run(context.f.store.trash({}, other).pipe(Effect.flip))).message).toBe(location)
      expect((await context.f.run(context.f.store.vacuum({}, other).pipe(Effect.flip))).message).toBe(location)
    }
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("trash entries and orphans planted in the retired root never appear after publication", async () => {
  const context = await seedBoth()
  try {
    await expectSourceReads(context.f.store, context)
    const decoys = await plantDecoys(context)
    expect(decoys.length).toBeGreaterThan(0)
    const listed = (await context.f.run(context.f.store.trash({}))).entries.map((item) => item.trashID)
    for (const decoy of decoys) expect(listed).not.toContain(decoy)
    await expectReadOnlyViews(context)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)

test("mutations aimed at the retired root stay refused after a real publication", async () => {
  const context = await seedBoth()
  try {
    await expectSourceReads(context.f.store, context)
    const before = await snapshot(context.base)
    const { f, keep, trashed, vacuumDigest } = context
    await refused(f.run(f.store.write({ id: "fresh", content: note("Fresh") })))
    await refused(f.run(f.store.write({ id: "keep", content: note("Changed"), expectedDigest: keep.digest })))
    await refused(f.run(f.store.delete({ id: "keep", expectedDigest: keep.digest })))
    await refused(f.run(f.store.restore({ trashID: trashed.trashID, expectedDigest: trashed.digest })))
    await refused(f.run(f.store.purge({ trashID: trashed.trashID, expectedDigest: trashed.digest })))
    await refused(f.run(f.store.vacuum({ dryRun: false, expectedDigest: vacuumDigest })))
    await refused(f.run(f.store.graph()))
    expect(await snapshot(context.base)).toEqual(before)
  } finally {
    await context.f[Symbol.asyncDispose]()
  }
}, 120_000)
