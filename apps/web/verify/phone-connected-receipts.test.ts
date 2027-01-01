import { Database } from "bun:sqlite"
import { expect, setSystemTime, test } from "bun:test"
import { strict } from "node:assert"
import { createHash } from "node:crypto"
import { copyFile, link, mkdir, mkdtemp, readFile, readdir, realpath, rename, rm, symlink, writeFile } from "node:fs/promises"
import { dirname, join } from "node:path"
import { tmpdir } from "node:os"
import { runInNewContext } from "node:vm"
import { Connector_ErrorSchema, ContentKind, create, encodeStrict, FrameSchema, MoqCarrier, WireLimit, type Frame } from "@ycoding-ai/remote"
import { remoteWebSocketURL } from "@ycoding-ai/remote/endpoint"
import { prepareRemoteRequest, writeWireMessage } from "@ycoding-ai/remote/wire"
import { checkDestination, phoneAudit } from "./phone-connected-evidence"
import { settledReads } from "./phone-connected-layouts"
import { checkReads, phoneNetwork } from "./phone-connected-observer"
import { phoneDirectories, scopeChecks } from "./phone-connected-runtime"
import { sheetReads } from "./phone-connected-sheet-reads"
import { verifyRecovery } from "./wide-connected-evidence"

const device = "dev_enrolled"
const chat = "ses_connected"
const workspace = "wsp_selected"

const issued = Date.UTC(2026, 11, 1)
const refresh = 30 * 24 * 60 * 60 * 1_000
const renewal = 9 * 60 * 1_000
const origin = "http://127.0.0.1:12345"
const scope = (issuedAt = issued) => ({
  sessions: [[chat, "Private title", undefined, undefined, undefined, undefined]],
  watermark: { type: "log.synced", aggregateID: chat, seq: 2 },
  autonomy: { permissions: "manual", revision: 1 },
  device: {
    deviceID: device, name: "Local acceptance", relayOrigin: origin, enrolledAt: issued - 2,
    credentialState: "valid", credentialExpiresAt: issuedAt + refresh,
  },
})
const digest = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex")

async function leaseFixture() {
  const persist = await realpath(await mkdtemp(join(tmpdir(), "phone-lease-")))
  const directory = join(persist, "v3/d1/miniflare-D1DatabaseObject")
  await mkdir(directory, { recursive: true })
  const path = join(directory, `${"a".repeat(64)}.sqlite`)
  const sqlite = new Database(path)
  sqlite.exec(await readFile(new URL("../../../infra/cloudflare/migrations/0001_auth.sql", import.meta.url), "utf8"))
  sqlite.exec(`INSERT INTO "user" (id, created_at) VALUES ('synthetic', 1)`)
  for (const id of [device, "dev_other"]) {
    sqlite.query(`INSERT INTO device(id,user_id,name,public_key_jwk,key_algorithm,created_at)
      VALUES (?, 'synthetic', 'Local acceptance', '{}', 'P-256', ?)`).run(id, issued - 1)
  }
  const pair = (at: number, previous?: number, id = device) => {
    sqlite.query(`INSERT INTO device_credential(id,device_id,kind,created_at,expires_at)
      VALUES (?,?, 'access',?,?), (?,?, 'refresh',?,?)`).run(
      `synthetic-access-${at}`, id, at, at + 600_000, `synthetic-refresh-${at}`, id, at, at + refresh,
    )
    if (previous !== undefined) sqlite.query(`UPDATE device_credential SET revoked_at=?, rotated_to=? WHERE id=?`)
      .run(at, `synthetic-refresh-${at}`, `synthetic-refresh-${previous}`)
  }
  pair(issued)
  setSystemTime(issued + 1_000)
  return {
    ...scopeChecks({ origin, deviceID: device, persist }),
    sqlite, pair, path,
    async [Symbol.asyncDispose]() {
      setSystemTime()
      sqlite.close()
      await rm(persist, { recursive: true })
    },
  }
}

test("a private scope keeps full raw hashes and permits only a proven same-device refresh chain", async () => {
  await using run = await leaseFixture()
  const original = scope()
  const before = await run.scopeReceipt(original)
  expect(before.lease.raw).toBe(digest(original))
  expect(before.lease.parts).toEqual({
    sessions: digest(original.sessions), watermark: digest(original.watermark),
    device: digest(original.device), autonomy: digest(original.autonomy),
  })
  expect(before.lease.expiresAt).toBe(issued + refresh)
  expect(before.lease.observedAt).toBe(issued + 1_000)
  const identical = await run.scopeReceipt(original)
  await run.assertUnchanged(before, identical)
  const next = issued + renewal
  run.pair(next, issued)
  setSystemTime(next + 1)
  const unchanged = await readFile(run.path)
  const after = await run.scopeReceipt(scope(next))
  expect(after.snapshot).toBe(before.snapshot)
  expect(after.lease.raw).toBe(digest(scope(next)))
  expect(after.lease.raw).not.toBe(before.lease.raw)
  expect(after.lease.parts.device).not.toBe(before.lease.parts.device)
  expect(after.lease.lineage).toEqual([issued + refresh, next + refresh])
  expect(JSON.stringify(after)).not.toMatch(/dev_enrolled|ses_connected|Local acceptance|Private title|synthetic|127\.0\.0\.1/)
  await run.assertUnchanged(before, after)
  expect((await readFile(run.path)).equals(unchanged)).toBe(true)
  await strict.rejects(run.assertUnchanged(after, before), /regressed/)
  run.pair(next + renewal, next)
  setSystemTime(next + renewal + 1)
  await run.assertUnchanged(before, await run.scopeReceipt(scope(next + renewal)))
})

test("lease movement cannot conceal a genuine mutation, altered receipt or different runtime", async () => {
  await using run = await leaseFixture()
  const initial = await run.scopeReceipt(scope())
  const before = { ...initial, epoch: "initial", pin: null, pending: [], consent: { noticeVersion: 1 } }
  const next = issued + renewal
  run.pair(next, issued)
  setSystemTime(next + 1)
  const current = scope(next)
  const receipt = await run.scopeReceipt(current)
  const after = { ...before, ...receipt }
  await run.assertUnchanged(before, after)
  for (const change of [
    { epoch: "replaced" }, { pin: 1 }, { consent: { noticeVersion: 2 } }, { pending: [1] }, { extra: true },
    { snapshot: "0".repeat(64) }, { lease: { ...after.lease, raw: initial.lease.raw } },
    { lease: { ...after.lease, lineage: [] } }, { lease: initial.lease },
  ]) await strict.rejects(run.assertUnchanged(before, { ...after, ...change }))
  for (const change of [
    { sessions: [] }, { sessions: [[chat, "Changed title"]] }, { watermark: { ...current.watermark, seq: 3 } },
    { autonomy: { ...current.autonomy, revision: 2 } }, { autonomy: { ...current.autonomy, permissions: "auto" } },
    { device: { ...current.device, enrolledAt: issued - 3 } }, { hiddenChange: true },
    { sessions: [[chat, "Private title", null, undefined, undefined, undefined]] },
  ]) {
    const changed = await run.scopeReceipt({ ...current, ...change })
    await strict.rejects(run.assertUnchanged(initial, changed))
  }
  await using other = await leaseFixture()
  await strict.rejects(run.assertUnchanged(initial, await other.scopeReceipt(scope())), /independent receipts/)
})

test("expired, revoked, missing, unissued, future and foreign leases cannot establish a scope", async () => {
  await using run = await leaseFixture()
  const original = scope()
  for (const change of [
    { credentialState: "revoked" }, { credentialState: "expired" }, { credentialState: "not_authenticated" },
    { credentialExpiresAt: undefined }, { credentialExpiresAt: null }, { credentialExpiresAt: issued + 1_000 },
    { credentialExpiresAt: issued + refresh + 1 }, { credentialExpiresAt: Number.MAX_SAFE_INTEGER + 1 },
    { credentialExpiresAt: String(issued + refresh) }, { credentialExpiresAt: Number.NaN },
    { deviceID: "dev_other" }, { relayOrigin: "https://example.org" }, { name: "Re-enrolled" },
    { enrolledAt: issued + 3 }, { refreshToken: "synthetic-only" },
  ]) await strict.rejects(run.scopeReceipt({ ...original, device: { ...original.device, ...change } }))
  setSystemTime(issued + refresh)
  await strict.rejects(run.scopeReceipt(original), /Invalid remote lease/)
})

test("a larger expiry alone is not proof of private D1 rotation", async () => {
  const next = issued + renewal
  for (const corrupt of [
    "UPDATE device SET revoked_at=1",
    "UPDATE device_credential SET rotated_to=NULL WHERE revoked_at IS NOT NULL",
    "UPDATE device_credential SET revoked_at=revoked_at+1 WHERE revoked_at IS NOT NULL",
    "UPDATE device_credential SET revoked_at=NULL WHERE revoked_at IS NOT NULL",
    "UPDATE device_credential SET rotated_to='orphan' WHERE revoked_at IS NOT NULL",
    "UPDATE device_credential SET rotated_to=id WHERE revoked_at IS NOT NULL",
    "UPDATE device_credential SET device_id='dev_other' WHERE revoked_at IS NOT NULL",
    "DELETE FROM device_credential WHERE kind='access'",
    "DELETE FROM device_credential WHERE revoked_at IS NOT NULL",
    "UPDATE device_credential SET expires_at=expires_at+1 WHERE revoked_at IS NOT NULL",
    "UPDATE device_credential SET revoked_at=1 WHERE kind='refresh' AND revoked_at IS NULL",
  ]) {
    await using run = await leaseFixture()
    const before = await run.scopeReceipt(scope())
    run.pair(next, issued)
    run.sqlite.exec(corrupt)
    setSystemTime(next + 1)
    await strict.rejects(run.scopeReceipt(scope(next)).then(after => run.assertUnchanged(before, after)))
  }
})

test("D1 provenance rejects missing, substituted, linked and ambiguous stores without logging identifiers", async () => {
  await using run = await leaseFixture()
  const original = scope()
  await run.scopeReceipt(original)
  const alternate = join(dirname(run.path), `${"b".repeat(64)}.sqlite`)
  await copyFile(run.path, alternate)
  await strict.rejects(run.scopeReceipt(original), /^Error: Missing or unsafe private D1 store$/)
  await rename(run.path, `${run.path}.original`)
  await strict.rejects(run.scopeReceipt(original), /replaced/)
  await rm(alternate)
  await strict.rejects(run.scopeReceipt(original), /Missing or unsafe/)
  await symlink(`${run.path}.original`, run.path)
  await strict.rejects(run.scopeReceipt(original), /Missing or unsafe/)
  await rm(run.path)
  await copyFile(`${run.path}.original`, run.path)
  await strict.rejects(run.scopeReceipt(original), /replaced/)
})

test("Miniflare namespace metadata is not a second D1 object or credential source", async () => {
  await using run = await leaseFixture()
  using metadata = new Database(join(dirname(run.path), "metadata.sqlite"))
  metadata.exec("CREATE TABLE namespace_metadata(dummy INTEGER)")
  const receipt = await run.scopeReceipt(scope())
  expect(receipt.lease.lineage).toEqual([issued + refresh])
})

test("an idle, checkpointed WAL database remains readable without creating sidecars", async () => {
  await using run = await leaseFixture()
  run.sqlite.exec("PRAGMA journal_mode=WAL; PRAGMA wal_checkpoint(TRUNCATE)")
  const before = await run.scopeReceipt(scope())
  run.sqlite.close()
  for (const suffix of ["-wal", "-shm"]) await rm(run.path + suffix, { force: true })
  const contents = await readFile(run.path)
  expect([...contents.subarray(18, 20)]).toEqual([2, 2])
  const directory = dirname(run.path)
  const files = await readdir(directory)
  expect(files).toHaveLength(1)
  for (const turn of [1, 2]) {
    setSystemTime(issued + 1_000 + turn)
    await run.assertUnchanged(before, await run.scopeReceipt(scope()))
    expect(await readdir(directory)).toEqual(files)
    expect(await readFile(run.path)).toEqual(contents)
  }
  using writer = new Database(run.path)
  writer.exec("UPDATE device SET revoked_at=1")
  await strict.rejects(run.scopeReceipt(scope()), /D1/)
})

test("a private D1 read sees uncheckpointed rotations and rejects the stale main-file lease", async () => {
  await using run = await leaseFixture()
  run.sqlite.exec("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; PRAGMA wal_checkpoint(TRUNCATE)")
  const before = await run.scopeReceipt(scope())
  const contents = await readFile(run.path)
  const next = issued + renewal
  run.pair(next, issued)
  setSystemTime(next + 1)
  const wal = await readFile(run.path + "-wal")
  expect(wal.byteLength).toBeGreaterThan(0)
  await strict.rejects(run.scopeReceipt(scope()), /D1/)
  const current = await run.scopeReceipt(scope(next))
  await run.assertUnchanged(before, current)
  expect(current.lease.lineage).toEqual([issued + refresh, next + refresh])
  expect(await readFile(run.path)).toEqual(contents)
  expect(await readFile(run.path + "-wal")).toEqual(wal)
})

test("an idle private D1 store never follows a linked journal or a second hard link", async () => {
  await using run = await leaseFixture()
  await run.scopeReceipt(scope())
  for (const suffix of ["-wal", "-shm", "-journal"]) {
    const other = run.path + suffix
    await symlink(run.path, other)
    await strict.rejects(run.scopeReceipt(scope()), /Missing or unsafe/)
    await rm(other)
    await link(run.path, other)
    await strict.rejects(run.scopeReceipt(scope()), /Missing or unsafe/)
    await rm(other)
  }
})

test("D1 rejects incomplete live sidecars rather than creating an index or ignoring a journal", async () => {
  for (const suffix of ["-wal", "-shm"]) {
    await using run = await leaseFixture()
    run.sqlite.exec("PRAGMA journal_mode=WAL; UPDATE device SET created_at=created_at+1; PRAGMA wal_checkpoint(TRUNCATE)")
    run.sqlite.close()
    await rm(run.path + suffix, { force: true })
    const other = run.path + (suffix === "-shm" ? "-wal" : "-shm")
    await writeFile(other, "", { flag: "a" })
    const before = await readdir(dirname(run.path))
    await strict.rejects(run.scopeReceipt(scope()), /Missing or unsafe private D1/)
    expect(await readdir(dirname(run.path))).toEqual(before)
  }
})

const corruptions = [
    "UPDATE device SET name='substituted'",
    "UPDATE device SET created_at=1",
    "UPDATE device SET created_at=created_at+1",
    "UPDATE device_credential SET device_id='dev_other' WHERE kind='refresh' AND revoked_at IS NULL",
    "UPDATE device_credential SET rotated_to='synthetic-access-' || revoked_at WHERE revoked_at IS NOT NULL",
    "INSERT INTO device_credential SELECT 'duplicate',device_id,kind,created_at,expires_at,revoked_at,rotated_to FROM device_credential WHERE kind='refresh' AND revoked_at IS NULL",
    "INSERT INTO device_credential SELECT 'foreign-link','dev_other',kind,created_at,expires_at,revoked_at,rotated_to FROM device_credential WHERE kind='refresh' AND revoked_at IS NOT NULL",
    "UPDATE device_credential SET id='replacement' WHERE kind='refresh' AND revoked_at IS NOT NULL",
] as const

for (const [index, damage] of corruptions.entries()) {
  test(`a larger lease does not validate a D1 identity or lineage substitution ${index + 1}`, async () => {
    await using run = await leaseFixture()
    const before = await run.scopeReceipt(scope())
    run.pair(issued + renewal, issued)
    run.sqlite.exec(damage)
    setSystemTime(issued + renewal + 1)
    await strict.rejects(run.scopeReceipt(scope(issued + renewal)).then(after => run.assertUnchanged(before, after)), /D1/, damage)
  })
}

const unselected = { deviceID: device, workspaceID: workspace, sessionID: null, viewID: null, connected: true }
const focus = { ...unselected, sessionID: chat, viewID: chat }
const frame = (screen: string) => ({
  screen, ready: true, busy: false, selected: screen === "focus" ? focus : unselected,
  deviceID: screen === "focus" ? device : null, sessionID: screen === "focus" ? chat : null,
  specimenLabels: ["Ready"],
})

test("a phone receipt checks the rendered connection, even when the URL has no device", () => {
  for (const screen of ["home", "explore", "search", "directory", "mention"]) {
    const pass = frame(screen)
    expect(() => checkDestination(pass, screen, device, null)).not.toThrow()
    for (const selected of [undefined, null, { ...unselected, deviceID: null }, { ...unselected, deviceID: "dev_other" },
      { ...unselected, workspaceID: null }, { ...unselected, workspaceID: "" },
      { ...unselected, connected: false }, { ...unselected, sessionID: chat }, { ...unselected, viewID: chat }]) {
      expect(() => checkDestination({ ...pass, selected }, screen, device, null)).toThrow()
    }
    for (const change of [{ deviceID: "dev_other" }, { sessionID: chat }, { screen: "focus" }, { busy: true }, { ready: false }, { ready: undefined }]) {
      expect(() => checkDestination({ ...pass, ...change }, screen, device, null)).toThrow()
    }
  }
})

test("a Focus receipt needs the same live view, selected Session, device and deep link", () => {
  const pass = frame("focus")
  expect(() => checkDestination(pass, "focus", device, chat)).not.toThrow()
  for (const change of [{ sessionID: null }, { deviceID: null }, { sessionID: "ses_other" }, { selected: { ...focus, viewID: null } },
    { selected: { ...focus, viewID: "ses_other" } }, { selected: { ...focus, sessionID: "ses_other" } }]) {
    expect(() => checkDestination({ ...pass, ...change }, "focus", device, chat)).toThrow()
  }
})

test("an initial read cannot settle on a folder, mention or project loading notice; an example is not a read", () => {
  for (const [id, label] of [["directory", "Opening folder…"], ["mention", "Checking agents and resources…"], ["projects", "Loading projects…"]] as const) {
    expect(() => checkDestination({ ...frame(id), specimenLabels: [label] }, id, device, null)).toThrow()
  }
  expect(() => checkDestination({ ...frame("recovery"), specimenLabels: ["Loading conversation…"] }, "recovery", device, null)).not.toThrow()
})

test("a phone workspace is separate from the process temp, profile and evidence directory", () => {
  const location = "/private/acceptance/host-123"
  const storage = join(tmpdir(), "runtime-123")
  const dirs = phoneDirectories(location, storage)
  expect(dirname(dirs.location)).toBe(location)
  expect(dirname(dirs.root)).toBe(storage)
  expect(dirs.cwd).toBe(join(dirs.location, "workspace"))
  expect(dirs.profile).toBe(join(dirs.root, "profile"))
  expect(dirs.temp).toBe(join(dirs.root, "tmp"))
  const second = phoneDirectories(location, storage)
  expect(second.root).not.toBe(dirs.root)
  expect(second.cwd).not.toBe(dirs.cwd)
  expect(() => phoneDirectories(storage, storage)).toThrow()
  expect(() => phoneDirectories(join(storage, "nested"), storage)).toThrow()
  expect(() => phoneDirectories(location, join(location, "state"))).toThrow()
  for (const physical of ["/tmp", "/private/tmp/work", "/var/tmp/work", "/private/var/tmp/t", "/private/var/folders/ab/id/T/work", "/var/folders/x/y/T", "/private/else/../tmp/other"]) {
    expect(() => phoneDirectories(physical, "/isolated/temp")).toThrow()
  }
  expect(() => phoneDirectories("/private/temporary-location", "/isolated/temp")).not.toThrow()
})

const read = (operation: string, fields: Record<string, unknown> = {}) => [
  { event: "request", request: operation, operation, scope: "machine", ...fields },
  { event: "result", request: operation, operation, outcome: "success", settlement: "COMPLETED", ...(operation === "session.list" ? { stale: false } : {}) },
]
const loading = [
  { event: "open", deviceID: device },
  ...read("notice.subscribe"),
  ...read("telemetry.consent.get"),
  { event: "request", request: "workspace.list", operation: "workspace.list", scope: "machine", sessionsOnly: true },
  { event: "result", request: "workspace.list", operation: "workspace.list", outcome: "success", settlement: "COMPLETED", workspaces: [{ id: workspace, local: true }] },
  ...read("session.list", { workspaceID: workspace }),
  { event: "subscribe", track: "index", requestID: 1 },
  { event: "subscribeOk", track: "index", requestID: 1 },
].map(row => ({ ...row, generation: 1 }))
const inspect = (id: string, extra: Record<string, unknown>[], sessionID: string | null = null) => {
  const tracks = sessionID ? ["index", `session/${sessionID}/live`] : ["index"]
  return checkReads(id, { deviceID: device, workspaceID: workspace, sessionID }, [
    ...loading, ...extra.map(row => ({ generation: 1, ...row })),
  ], tracks)
}

test("a carrier close or socket frame error invalidates passive evidence even after all replies settled", () => {
  expect(() => inspect("home", [])).not.toThrow()
  for (const item of [
    { event: "socketError", socketError: true },
    { event: "carrierClose", code: 1000, reason: "disposed", outgoing: true },
    { event: "carrierClose", code: 1002, reason: "LIMIT:heartbeat-timeout", outgoing: false },
    { event: "carrierClose", code: null, reason: "other", outgoing: false },
  ]) expect(() => inspect("home", [item])).toThrow(/disconnect/)
})

const pageTarget = { deviceID: device, workspaceID: workspace, sessionID: null }
const pageQuery = { workspace, limit: 25, order: "active", parentID: null, background: "exclude", searchFields: "summary" }
const pageHash = createHash("sha256").update(prepareRemoteRequest("session.list", { input: pageQuery }).payload).digest("hex")

function pageVisit() {
  const list = { event: "request", operation: "session.list", scope: "machine", workspaceID: workspace, queryHash: pageHash }
  const inventory = { event: "request", operation: "workspace.list", scope: "machine", sessionsOnly: true }
  const reply = { event: "result", outcome: "success", settlement: "COMPLETED" }
  const listed = { ...reply, operation: inventory.operation, workspaces: [{ id: workspace, local: true }] }
  const rows: Record<string, unknown>[] = [
    { event: "open", deviceID: device },
    { event: "subscribe", track: "index", requestID: 4 },
    { event: "subscribeOk", track: "index", requestID: 4 },
    ...read("notice.subscribe").map(row => ({ ...row, request: "1" })),
    ...read("telemetry.consent.get").map(row => ({ ...row, request: "2" })),
    { ...inventory, request: "3" }, { ...listed, request: "3" },
    { ...list, request: "7" },
    { event: "inventoryInvalidated", outgoing: false },
    { event: "cancel", request: "7", operation: list.operation, outgoing: true, matched: true, target: "request" },
    { ...inventory, request: "9" }, { ...listed, request: "9" },
    { ...list, request: "11" }, { ...reply, operation: list.operation, request: "11", stale: false },
  ]
  return rows.map((row, i): Record<string, unknown> => ({ generation: 1, atMs: i + 1, ...row }))
}

function pageObserver(trace: Record<string, unknown>[], following: Record<string, unknown>[][] = []) {
  const batches = [[], ...following]
  return {
    trace, generation: () => 1, active: () => ["index"], duplicates: () => [],
    flush: async () => {
      const batch = batches.shift()
      strict(batch, "Unexpected extra observer flush")
      trace.push(...batch)
    },
  }
}

test("P048 waits through cancellation, inventory discovery and current first-page replacement before measuring", async () => {
  const rows = pageVisit()
  const observer = pageObserver(rows.slice(0, 12), [rows.slice(12, 14), rows.slice(14, 15), rows.slice(15)])
  const before = await settledReads(observer, "changes", pageTarget)
  expect(observer.trace).toEqual(rows)
  expect(before.count).toBe(rows.length)
  expect(before.superseded).toEqual([{ generation: 1, request: "7", invalidation: 10, inventory: "9", replacement: "11", queryHash: pageHash }])
  expect(checkDestination(frame("changes"), "changes", device, null)).toEqual(pageTarget)
  expect(() => checkReads("changes", pageTarget, rows, ["index"])).toThrow(/cancelled/)
  const after = await settledReads(pageObserver(rows), "changes", pageTarget, before)
  expect(after.superseded).toEqual(before.superseded)
  expect(rows).toEqual(pageVisit())
})

test("an invalid phone cancellation fails at its first flush, even with a missing replacement", async () => {
  const rows = pageVisit().slice(0, 12)
  const failing = (patch: Record<string, unknown>, extra: Record<string, unknown>[] = []) => {
    const trace = [...rows.slice(0, -1), { ...rows.at(-1), ...patch }, ...extra]
    return settledReads(pageObserver(trace), "changes", pageTarget)
  }
  for (const patch of [{ outgoing: false }, { matched: false }, { target: "transfer" }, { operation: "session.pin" },
    { request: "elsewhere" }, { generation: 2 }, { request: "1" }]) await strict.rejects(failing(patch), /cancel|generation|connection/i)
  for (const event of ["close", "socketError", "unsubscribe", "subscribeError", "publishDone", "trackFailed", "carrierClose", "lateResult"]) {
    await strict.rejects(failing({}, [{ event, generation: 1, atMs: 13 }]), /disconnect|lost|late/i)
  }
  await strict.rejects(failing({}, [{ ...rows.at(-1), atMs: 13 }]), /cancel/i)
  await strict.rejects(settledReads(pageObserver(rows.toSpliced(10, 1)), "changes", pageTarget), /invalidat/i)
  await strict.rejects(settledReads(pageObserver(rows.toSpliced(10, 0, rows[10]!)), "changes", pageTarget), /invalidat/i)
  await strict.rejects(failing({}, [{ ...pageVisit()[15], request: "7" }]), /late/i)
  await strict.rejects(failing({}, [{ ...pageVisit()[14], workspaceID: "wsp_else" }]), /workspace/i)
})

test("a canceled page is still not an answer while the replacement or an independent read is pending", async () => {
  const rows = pageVisit()
  const carousel = read("session.list").map((row, i) => ({ ...row, generation: 1, request: "8", atMs: 12.1 + i / 10 }))
  const status = read("session.status").map((row, i) => ({ ...row, generation: 1, request: "12", atMs: 17 + i }))
  const observer = pageObserver(rows.slice(0, 12), [carousel, rows.slice(12, 15), [rows[15]!, status[0]!], [status[1]!]])
  const proof = await settledReads(observer, "changes", pageTarget)
  expect(proof.count).toBe(20)
  expect(proof.superseded.map(row => [row.request, row.replacement])).toEqual([["7", "11"]])
  const before = await settledReads(pageObserver(rows.slice(0, 9).concat(rows.slice(14))), "changes", pageTarget)
  const later = rows.slice(9).map((row, index) => ({ ...row, atMs: index + 17, ...(row.request === "11" ? { request: "18" } : {}) }))
  const after = pageObserver([...rows.slice(0, 9), ...rows.slice(14), ...later])
  await strict.rejects(settledReads(after, "changes", pageTarget, before), /after phone frame/)
})

test("a phone page must settle on the same socket and query before the frame, not a late or unrelated reply", async () => {
  const rows = pageVisit()
  const run = (trace: Record<string, unknown>[]) => settledReads(pageObserver(trace), "changes", pageTarget)
  const other = createHash("sha256").update(prepareRemoteRequest("session.list", { input: { ...pageQuery, limit: 24 } }).payload).digest("hex")
  for (const [index, patch] of [
    [0, { deviceID: "dev_other" }], [2, { requestID: 6 }], [9, { scope: "session" }], [9, { queryHash: undefined }],
    [10, { outgoing: true }], [10, { generation: 2 }], [11, { matched: false }], [11, { outgoing: false }],
    [11, { target: "transfer" }], [11, { operation: "session.pin" }], [11, { request: "8" }],
    [12, { sessionsOnly: false }], [13, { workspaces: [{ id: workspace, local: false }] }],
    [14, { workspaceID: "wsp_else" }], [14, { scope: "workspace" }], [14, { queryHash: other }], [14, { atMs: 1 }],
    [15, { stale: true }], [15, { stale: undefined }], [15, { outcome: "error" }], [15, { settlement: "DURABLY_ADMITTED" }],
    [15, { generation: 2 }], [15, { operation: "session.get" }],
  ] as const) {
    await strict.rejects(run(rows.map((row, i) => i === index ? { ...row, ...patch } : row)))
  }
  for (const index of [2, 9, 10, 11, 12, 13, 14, 15]) await strict.rejects(run(rows.toSpliced(index, 1)))
  for (const extra of [rows[11]!, rows[15]!, { ...rows[15], request: "7" }, { event: "lateResult", operation: "session.list", request: "7" },
    { event: "close" }, { event: "subscribeError" }, { event: "http", method: "POST" }]) {
    await strict.rejects(run([...rows, { generation: 1, ...extra, atMs: rows.length + 1 }]))
  }
  await strict.rejects(settledReads({ ...pageObserver(rows), active: () => [] }, "changes", pageTarget))
  await strict.rejects(settledReads({ ...pageObserver(rows), generation: () => 2 }, "changes", pageTarget))
  await strict.rejects(settledReads(pageObserver(rows), "usage", pageTarget))
  const ordinary = rows.toSpliced(9, 5)
  const before = await run(ordinary)
  expect(before.superseded).toEqual([])
  const after = pageObserver([...rows, { event: "lateResult", generation: 1, request: "7", operation: "session.list", atMs: 17 }])
  await strict.rejects(settledReads(after, "changes", pageTarget, await run(rows)), /late/i)
})

test("a sheet may observe one inbound inventory invalidation, never a write, cancellation, duplicate or foreign signal", () => {
  const target = { deviceID: device, workspaceID: workspace, sessionID: null }
  const signal = { event: "inventoryInvalidated", outgoing: false }
  const run = (...extra: Record<string, unknown>[]) => {
    const trace = [...loading, ...extra].map((row, index) => ({ generation: 1, atMs: index + 1, ...row }))
    return sheetReads("spaces", "home", target, trace, ["index"], loading.length, [])
  }
  expect(run(signal)).toEqual(run())
  expect(() => run(signal, signal)).toThrow()
  expect(() => run({ event: signal.event })).toThrow()
  for (const change of [{ outgoing: true }, { outgoing: 0 }, { generation: 2 }, { atMs: -1 }, { atMs: Infinity },
    { request: "session.list" }, { operation: "session.pin" }, { payload: {} }]) {
    expect(() => run({ ...signal, ...change })).toThrow()
  }
  expect(() => run(signal, ...read("session.pin", { scope: "session", sessionID: chat }))).toThrow()
  expect(() => run(signal, { event: "cancel", outgoing: true, matched: true, request: "session.list", target: "request", operation: "session.list" })).toThrow()
})

test("only the two initial queued admissions can supersede a redundant workspace page before the message sheet", () => {
  const target = { deviceID: device, workspaceID: workspace, sessionID: chat }
  const live = `session/${chat}/live`
  const before = [
    ...loading, { event: "subscribe", track: live, requestID: 2 }, { event: "subscribeOk", track: live, requestID: 2 },
    ...read("session.snapshot", { scope: "session", sessionID: chat }),
    ...read("session.pending.list", { scope: "session", sessionID: chat }),
  ]
  const queue = ["msg_first", "msg_target"].map((id, i) => ({ id, delivery: "queue", sessionID: chat, type: "user", admittedSeq: i + 1 }))
  const facts = queue.map(row => ({ event: "fact", track: live, requestID: 2, kind: "session.input.admitted", seq: String(row.admittedSeq), input: row.id }))
  const list = { event: "request", operation: "session.list", request: "35", scope: "machine", workspaceID: workspace, queryHash: pageHash }
  const cancel = { event: "cancel", operation: list.operation, request: "35", target: "request", outgoing: true, matched: true }
  const replacement = { ...list, request: "42" }
  const reply = { event: "result", operation: list.operation, request: "42", outcome: "success", settlement: "COMPLETED", stale: false }
  const events: Record<string, unknown>[] = [facts[0]!, list, cancel, replacement, facts[1]!, reply]
  const trace = (events: Record<string, unknown>[]) => [...before, ...events].map((row, i): Record<string, unknown> => ({ generation: 1, atMs: i + 1, ...row }))
  const run = (rows = events, start = before.length + events.length, pending = queue, sheet = "message") =>
    sheetReads(sheet, "focus", target, trace(rows), ["index", live], start, pending)
  expect(run([facts[0]!, facts[1]!], before.length + 2).superseded).toEqual([])
  const proof = run()
  expect(proof.superseded).toEqual([{ request: "35", replacement: "42" }])
  expect(proof.replies).toBe(7)
  expect(proof.failures).toEqual([])
  expect(() => checkReads("focus", target, trace(events), ["index", live])).toThrow()
  for (const change of [{ stale: true }, { stale: undefined }, { stale: 0 }, { bytes: 20, chunks: 1 }]) {
    const wrong = trace(events).map(row => row.request === "session.list" && row.event === "result" ? { ...row, ...change } : row)
    expect(() => sheetReads("message", "focus", target, wrong, ["index", live], wrong.length, queue)).toThrow()
    expect(() => run(events.with(5, { ...reply, ...change }))).toThrow()
  }
  for (const hash of [undefined, "", "not-a-hash"]) {
    expect(() => run(events.with(1, { ...list, queryHash: hash }).with(3, { ...replacement, queryHash: hash }))).toThrow()
  }
  const other = [{ ...list, request: "60" }, { ...cancel, request: "60" }, { ...replacement, request: "61" }, { ...reply, request: "61" }]
  const both = [...events, ...other]
  expect(run(both, before.length + both.length).superseded).toEqual([
    { request: "35", replacement: "42" }, { request: "60", replacement: "61" },
  ])
  expect(() => run(both)).toThrow()
  const duplicate = [facts[0]!, list, cancel, replacement, reply, ...other, facts[1]!]
  expect(() => run(duplicate, before.length + duplicate.length)).toThrow()
  const repeat = [...events, ...read("session.list", { workspaceID: workspace }).map(row => ({ ...row, request: "35" }))]
  expect(() => run(repeat, before.length + repeat.length)).toThrow()
  for (const row of [{ event: "unrecognized" }, { event: "fact" }, { event: "result", request: "missing" }, { event: "close" }])
    expect(() => run([...events, row])).toThrow()
  for (const op of ["session.snapshot", "session.messages", "session.attachment.read"])
    expect(() => run([...events, ...read(op, { scope: "session", sessionID: chat }).map(row => ({ ...row, request: "65" }))])).toThrow()
  const usage = read("session.usageReport", { scope: "session", sessionID: chat })
  const unavailable = { ...usage[1], outcome: "error", errorType: "ycoding.v5.InvalidRequestError", errorCode: "InvalidRequestError" }
  const withUsage = [...events, usage[0]!, unavailable]
  expect(run(withUsage, before.length + withUsage.length).failures).toEqual([
    { operation: "session.usageReport", errorType: "ycoding.v5.InvalidRequestError", errorCode: "InvalidRequestError" },
  ])
  expect(() => run(withUsage)).toThrow()
  for (const changes of [{ errorType: "ycoding.v5.UnauthorizedError" }, { errorCode: "secret" }, { outcome: "success" }])
    expect(() => run([...events, usage[0]!, { ...unavailable, ...changes }], before.length + withUsage.length)).toThrow()
  for (const [index, patch] of [
    [0, { seq: "0" }], [0, { input: "msg_target" }], [0, { track: "session/ses_wrong/live" }], [0, { requestID: 1 }],
    [1, { workspaceID: "wsp_other" }], [1, { operation: "session.snapshot" }], [1, { scope: "session" }],
    [1, { queryHash: undefined }], [3, { queryHash: undefined }], [3, { queryHash: "00".repeat(32) }],
    [2, { outgoing: false }], [2, { matched: false }], [2, { target: "transfer" }], [2, { generation: 2 }],
    [2, { request: "50" }], [2, { operation: "session.pin" }], [2, { event: "lateResult" }],
    [3, { request: "35" }], [3, { workspaceID: "wsp_else" }], [3, { generation: 2 }], [3, { atMs: 0 }],
    [4, { seq: "3" }], [5, { outcome: "error" }], [5, { settlement: "ACCEPTED" }], [5, { generation: 2 }],
  ] as const) expect(() => run(events.map((e, i) => i === index ? { ...e, ...patch } : e))).toThrow()
  for (const invalid of [
    events.filter(row => row !== cancel), events.filter(row => row !== reply), events.filter(row => row !== list),
    [facts[0]!, list, replacement, cancel, facts[1]!, reply], [list, cancel, facts[0]!, replacement, facts[1]!, reply],
    [...events, { ...reply, request: "35" }], [...events, cancel], [...events, { ...cancel, event: "lateResult" }],
  ]) expect(() => run(invalid, before.length + invalid.length)).toThrow()
  for (const count of [2, 3, 4, 5]) expect(() => run(events, before.length + count)).toThrow()
  for (const pending of [queue.slice(1), [queue[1]!, queue[0]!], [...queue, queue[0]!], queue.map(r => ({ ...r, delivery: "steer" }))])
    expect(() => run(events, before.length + events.length, pending)).toThrow()
  expect(() => run(events, before.length + events.length, queue, "manage")).toThrow()
})

function wireFixture() {
  const network = phoneNetwork({ origin, deviceID: device, cwd: "/private/diagnostic" })
  const event = (name: string, params: Record<string, unknown> = {}) =>
    network.observe(`Network.webSocket${name}`, { requestId: "socket-1", ...params })
  const open = () => event("Created", { url: remoteWebSocketURL(origin, device) })
  const frame = (outgoing: boolean, packet: Uint8Array) => event(outgoing ? "FrameSent" : "FrameReceived", {
    response: { opcode: 2, payloadData: Buffer.from(packet).toString("base64") },
  })
  open()
  return { event, frame, open, trace: network.trace, sockets: network.sockets, active: network.active }
}

function connectedCarrier(wire: ReturnType<typeof wireFixture>) {
  const client = MoqCarrier.create({ side: "initiator", maxIncomingFrameBytes: WireLimit.SERVER_FRAME_BYTES })
  const relay = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
  const send = (outgoing: boolean, packets: readonly Uint8Array[]) => {
    for (const packet of packets) {
      wire.frame(outgoing, packet)
      const received = (outgoing ? relay : client).receive(packet)
      expect(received.failure).toBeUndefined()
      send(!outgoing, received.send)
    }
  }
  const welcome = relay.start()
  send(true, client.start())
  send(false, welcome)
  const write = (outgoing: boolean, frame: Frame) => send(outgoing, (outgoing ? client : relay).send(encodeStrict(FrameSchema, frame)))
  return { send, write, client, relay }
}

const request = prepareRemoteRequest("session.interaction.status", { sessionID: chat })
const operationId = request.codec.operation.operationId
const requestFrame = (requestId: string) => create(FrameSchema, {
  revision: 5, body: { case: "request", value: { requestId, operationId, scope: request.scope, payload: request.payload } },
})
const cancelFrame = (kind: "requestId" | "transferId", value: string) => create(FrameSchema, {
  revision: 5, body: { case: "control", value: { kind: { case: "cancel", value: { target: { case: kind, value } } } } },
})
const transferFrame = (requestId: string, transferId: string) => create(FrameSchema, {
  revision: 5, body: { case: "bulkStart", value: {
    requestId, transferId, operationId, typeName: request.codec.result.schema.typeName,
    contentKind: ContentKind.TYPED_MESSAGE, byteCount: 5n, chunkCount: 1,
  } },
})

test("the phone observer binds the whole session.list query without recording its contents", () => {
  const wire = wireFixture()
  const carrier = connectedCarrier(wire)
  const base = { workspace, limit: 25, order: "active", background: "exclude", searchFields: "summary" }
  const query = { ...base, parentID: null }
  const inputs = [query, { parentID: null, ...base }, base, { ...query, limit: 24 }, { ...query, search: "private-filter" }]
  const expected = inputs.map((input, index) => {
    const page = prepareRemoteRequest("session.list", { input })
    const requestId = String(index + 1)
    carrier.write(true, create(FrameSchema, { revision: 5, body: { case: "request", value: {
      requestId, scope: page.scope, operationId: page.codec.operation.operationId, payload: page.payload,
    } } }))
    return createHash("sha256").update(page.payload).digest("hex")
  })
  carrier.write(true, requestFrame("6"))
  const pages = wire.trace.filter(row => row.event === "request" && row.operation === "session.list")
  expect(pages.map(row => row.queryHash)).toEqual(expected)
  expect(new Set(expected).size).toBe(4)
  expect(pages.every(row => row.scope === "machine" && row.workspaceID === workspace && row.generation === 1)).toBe(true)
  expect(wire.trace.at(-1)).not.toHaveProperty("queryHash")
  expect(JSON.stringify(wire.trace)).not.toMatch(/private-filter|payload|parentID|searchFields/)
})

test("a successful inline session.list distinguishes stale pages from current pages without exposing cursors", () => {
  const wire = wireFixture()
  const carrier = connectedCarrier(wire)
  const page = prepareRemoteRequest("session.list", { input: { workspace, limit: 25 } })
  const schema = page.codec.result.schema
  const readPage = (requestId: string, payload: Uint8Array, typeName = schema.typeName) => {
    const operationId = page.codec.operation.operationId
    carrier.write(true, create(FrameSchema, { revision: 5, body: { case: "request", value: {
      requestId, operationId, scope: page.scope, payload: page.payload,
    } } }))
    carrier.write(false, create(FrameSchema, { revision: 5, body: { case: "result", value: {
      requestId, operationId, settlement: page.codec.operation.settlement, outcome: { case: "success", value: { typeName, payload } },
    } } }))
  }
  for (const [index, flag] of [{}, { stale: false }, { stale: true }].entries()) {
    const data = { data: [], cursor: { next: "private-cursor" }, ...flag }
    readPage(String(index + 1), encodeStrict(schema, writeWireMessage(schema, { data })))
  }
  expect(wire.trace.filter(row => row.event === "result").map(row => row.stale)).toEqual([false, false, true])
  expect(() => readPage("4", new Uint8Array([0xff]))).toThrow()
  expect(() => readPage("5", new Uint8Array(), request.codec.result.schema.typeName)).toThrow()
  expect(wire.trace.filter(row => row.event === "result")).toHaveLength(3)
  expect(JSON.stringify(wire.trace)).not.toMatch(/private-cursor|payload|cursor/)
})

test("only an inbound inventory invalidation marks the wire between a page request and its explicit cancel", () => {
  const wire = wireFixture()
  const carrier = connectedCarrier(wire)
  const page = prepareRemoteRequest("session.list", { input: { workspace, parentID: null, limit: 25 } })
  const invalidate = create(FrameSchema, { revision: 5, body: { case: "control", value: { kind: { case: "inventoryInvalidated", value: {} } } } })
  carrier.write(true, create(FrameSchema, { revision: 5, body: { case: "request", value: {
    requestId: "7", operationId: page.codec.operation.operationId, scope: page.scope, payload: page.payload,
  } } }))
  carrier.write(true, invalidate)
  expect(wire.trace.at(-1)?.event).toBe("request")
  carrier.write(false, invalidate)
  carrier.write(true, cancelFrame("requestId", "7"))
  expect(wire.trace.map(row => row.event)).toEqual(["open", "request", "inventoryInvalidated", "cancel"])
  expect(wire.trace[2]).toEqual({ event: "inventoryInvalidated", generation: 1, outgoing: false, atMs: expect.any(Number) })
  expect(wire.trace[3]).toMatchObject({ request: "7", operation: "session.list", matched: true, outgoing: true, target: "request" })
  wire.event("Closed")
  wire.open()
  connectedCarrier(wire).write(false, invalidate)
  expect(wire.trace.at(-1)).toEqual({ event: "inventoryInvalidated", generation: 2, outgoing: false, atMs: expect.any(Number) })
})

test("request and transfer cancellations correlate only to pending reads on this socket and never count as replies", () => {
  const wire = wireFixture()
  const { write } = connectedCarrier(wire)
  write(true, requestFrame("10"))
  write(false, cancelFrame("requestId", "10"))
  write(true, cancelFrame("requestId", "private-unknown"))
  write(true, cancelFrame("requestId", "10"))
  write(true, cancelFrame("requestId", "10"))
  write(true, requestFrame("11"))
  write(false, transferFrame("11", "private-transfer"))
  write(true, cancelFrame("transferId", "private-unseen"))
  write(true, cancelFrame("transferId", "private-transfer"))
  write(true, requestFrame("12"))
  wire.event("Closed")
  wire.open()
  connectedCarrier(wire).write(true, cancelFrame("requestId", "12"))
  const cancel = { event: "cancel", atMs: expect.any(Number), generation: 1, target: "request", outgoing: true, matched: false }
  const operation = "session.interaction.status"
  expect(wire.trace.filter(row => row.event === "cancel")).toEqual([
    { ...cancel, outgoing: false }, cancel, { ...cancel, matched: true, request: "10", operation }, cancel,
    { ...cancel, target: "transfer" }, { ...cancel, target: "transfer", matched: true, request: "11", operation },
    { ...cancel, generation: 2 },
  ])
  expect(wire.trace.some(row => row.event === "result")).toBe(false)
  expect(JSON.stringify(wire.trace)).not.toContain("private")
  const readOne = read("notice.list")
  const cancellation = { event: "cancel", generation: 1, request: "notice.list", operation: "notice.list", matched: true, outgoing: true, target: "request" }
  expect(() => inspect("home", [readOne[0]!, cancellation])).toThrow()
  expect(() => inspect("home", [readOne[0]!, cancellation, readOne[1]!])).toThrow()
})

test("failed replies keep the declared tag or connector enum, not the message, kind, transfer or payload", () => {
  const wire = wireFixture()
  const { write } = connectedCarrier(wire)
  const schema = request.codec.errors.get("ycoding.v5.InvalidRequestError")!.schema
  const message = "private-message"
  const declared = { typeName: schema.typeName, payload: encodeStrict(schema, writeWireMessage(schema, {
    _tag: "InvalidRequestError", message, kind: "private-kind", field: "private-field",
  })) }
  const unavailable = { typeName: Connector_ErrorSchema.typeName, payload: encodeStrict(Connector_ErrorSchema,
    writeWireMessage(Connector_ErrorSchema, { code: "agent_unavailable", message })) }
  const result = { operationId, settlement: request.codec.operation.settlement }
  write(true, requestFrame("10"))
  write(false, create(FrameSchema, { revision: 5, body: { case: "result", value: {
    ...result, requestId: "10", outcome: { case: "error", value: declared },
  } } }))
  write(true, cancelFrame("requestId", "10"))
  expect(wire.trace.at(-1)).toEqual({ event: "cancel", atMs: expect.any(Number), generation: 1, outgoing: true, matched: false, target: "request" })
  write(true, requestFrame("11"))
  write(false, create(FrameSchema, { revision: 5, body: { case: "result", value: {
    ...result, requestId: "11", outcome: { case: "error", value: unavailable },
  } } }))
  write(true, requestFrame("12"))
  write(false, transferFrame("12", "private-transfer"))
  write(false, create(FrameSchema, { revision: 5, body: { case: "bulkEnd", value: {
    transferId: "private-transfer", byteCount: 0n, outcome: { case: "error", value: unavailable },
  } } }))
  const error = { event: "result", generation: 1, operation: "session.interaction.status", outcome: "error", settlement: "COMPLETED", atMs: expect.any(Number) }
  const connector = { ...error, errorType: "ycoding.v5.Connector_Error", errorCode: "agent_unavailable" }
  expect(wire.trace.filter(row => row.event === "result")).toEqual([
    { ...error, request: "10", errorType: "ycoding.v5.InvalidRequestError", errorCode: "InvalidRequestError" },
    { ...connector, request: "11" }, { ...connector, request: "12", bytes: 0, chunks: 0 },
  ])
  expect(JSON.stringify(wire.trace)).not.toMatch(/private|payload|message|field/)
})

test("only a Session usage rejection records a bounded availability class on direct and bulk replies", () => {
  const wire = wireFixture()
  const { write } = connectedCarrier(wire)
  const operation = "session.usageReport"
  const usage = prepareRemoteRequest(operation, { sessionID: chat, input: { group: "model", scope: "session", limit: 1 } })
  const descriptor = usage.codec.operation
  const schema = usage.codec.errors.get("ycoding.v5.InvalidRequestError")!.schema
  const failures = [
    ["unavailable", "unavailable"],
    [undefined, "unspecified"],
    ["unavailable-private", "other"],
    ["", "other"],
  ] as const
  for (const bulk of [false, true]) {
    for (const [index, [kind, usageFailure]] of failures.entries()) {
      const requestId = String(20 + index + (bulk ? failures.length : 0))
      const transferId = `private-transfer-${requestId}`
      const outcome = { case: "error", value: { typeName: schema.typeName, payload: encodeStrict(schema,
        writeWireMessage(schema, { _tag: "InvalidRequestError", message: "private-message", kind, field: "private-field" })) } } as const
      write(true, create(FrameSchema, { revision: 5, body: { case: "request", value: {
        operationId: descriptor.operationId, requestId, scope: usage.scope, payload: usage.payload,
      } } }))
      if (bulk) write(false, create(FrameSchema, { revision: 5, body: { case: "bulkStart", value: {
        requestId, transferId, operationId: descriptor.operationId, typeName: usage.codec.result.schema.typeName,
        contentKind: ContentKind.TYPED_MESSAGE, byteCount: 5n, chunkCount: 1,
      } } }))
      write(false, create(FrameSchema, { revision: 5, body: bulk
        ? { case: "bulkEnd", value: { transferId, byteCount: 0n, outcome } }
        : { case: "result", value: { requestId, operationId: descriptor.operationId, settlement: descriptor.settlement, outcome } },
      }))
      expect(wire.trace.at(-1)).toEqual({
        event: "result", generation: 1, operation, request: requestId, outcome: "error", settlement: "COMPLETED",
        atMs: expect.any(Number), errorType: schema.typeName, errorCode: "InvalidRequestError", usageFailure,
        ...(bulk ? { bytes: 0, chunks: 0 } : {}),
      })
    }
  }
  expect(JSON.stringify(wire.trace)).not.toMatch(/private|payload|message|field|kind/)
})

test("late replies cannot turn a cancellation into success, and only a matching result ID may be retained", () => {
  const wire = wireFixture()
  const { write } = connectedCarrier(wire)
  const schema = request.codec.result.schema
  const success = (requestId: string) => create(FrameSchema, { revision: 5, body: { case: "result", value: {
    requestId, operationId, settlement: request.codec.operation.settlement,
    outcome: { case: "success", value: { typeName: schema.typeName, payload: encodeStrict(schema,
      writeWireMessage(schema, { data: { state: "unavailable" } })) } },
  } } })
  write(true, requestFrame("5"))
  write(true, cancelFrame("requestId", "5"))
  write(false, success("5"))
  write(true, requestFrame("6"))
  write(false, success("6"))
  expect(wire.trace.filter(row => row.event === "lateResult")).toEqual([{
    event: "lateResult", request: "5", generation: 1, atMs: expect.any(Number), operation: "session.interaction.status",
  }])
  expect(wire.trace.filter(row => row.event === "result")).toEqual([{
    event: "result", request: "6", generation: 1, atMs: expect.any(Number), operation: "session.interaction.status",
    outcome: "success", settlement: "COMPLETED",
  }])
  expect(() => write(false, success("private-unknown"))).toThrow(/Unmatched/)
  expect(JSON.stringify(wire.trace)).not.toContain("private")
})

test("foreign result operation, unknown error schema and undeclared error codes never become observed settlements", () => {
  for (const mismatch of ["operation", "schema", "code"]) {
    const wire = wireFixture()
    const { write } = connectedCarrier(wire)
    const error = { typeName: mismatch === "schema" ? "private-type" : Connector_ErrorSchema.typeName,
      payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, {
        code: mismatch === "code" ? "forbidden" : "agent_unavailable", message: "private-message",
      })) }
    write(true, requestFrame("8"))
    const result = create(FrameSchema, { revision: 5, body: { case: "result", value: {
      requestId: "8", operationId: mismatch === "operation" ? prepareRemoteRequest("session.get", { sessionID: chat }).codec.operation.operationId : operationId,
      settlement: request.codec.operation.settlement, outcome: { case: "error", value: error },
    } } })
    expect(() => write(false, result)).toThrow(/Unmatched|Unexpected error type|does not match/)
    expect(wire.trace.some(row => row.event === "result")).toBe(false)
    expect(JSON.stringify(wire.trace)).not.toContain("private")
  }
})

test("render audit rejects a missing or substituted script before reading any page", async () => {
  expect(typeof phoneAudit).toBe("function")
  const path = join(import.meta.dir, "phone-connected-actions.ts")
  await strict.rejects(phoneAudit(undefined, {}), /render audit/)
  await strict.rejects(phoneAudit("relative.js", { auditPath: "relative.js" }), /render audit/)
  await strict.rejects(phoneAudit(path, { auditPath: path + ".other" }), /render audit/)
  await strict.rejects(phoneAudit(path, { auditPath: path, auditRender: "0".repeat(64) }), /render audit/)
  const auditRender = createHash("sha256").update(await readFile(path)).digest("hex")
  await strict.rejects(phoneAudit(path, { auditPath: path, auditRender }), /render audit/)
})

test("a pinned IIFE runs after the observation clock on each frame and its actual findings are retained", async () => {
  const dir = await mkdtemp(join(tmpdir(), "phone-audit-"))
  const path = join(dir, "checker.js")
  const script = `(function () {
    function auditRender() { return {findings:[{level:'error',code:'icon-label-offset'}],counts:{error:1,warning:0,info:0}} }
    globalThis.auditRender = auditRender;
  })()`
  const sha = createHash("sha256").update(script).digest("hex")
  const frame = { screen: "home", atMs: 4, viewport: { width: 390, height: 844 }, scroll: { top: 16 } }
  const context = {
    innerWidth: 390, innerHeight: 844, performance: { now: () => 5 },
    document: { querySelector: (name: string) => name === ".phone" ? { dataset: { phoneScreen: "home" } } : { scrollTop: 16 } },
  }
  const page = { evaluate: async (expression: string): Promise<unknown> => structuredClone(runInNewContext(expression, context)) }
  try {
    await writeFile(path, script, { flag: "wx" })
    const audit = await phoneAudit(path, { auditPath: path, auditRender: sha })
    for (const change of [{ screen: "search" }, { atMs: 6 }, { scroll: { top: 0 } }, { viewport: { width: 320, height: 568 } }])
      await strict.rejects(audit(page, { ...frame, ...change }), { name: "AssertionError" })
    strict.deepEqual(await audit(page, frame), {
      screen: "home", startedAt: 5, checkedAt: 5, viewport: [390, 844], scroll: 16, sha256: sha,
      findings: [{ level: "error", code: "icon-label-offset" }], counts: { error: 1, warning: 0, info: 0 },
    })
    expect("auditRender" in context).toBe(false)
  } finally { await rm(dir, { recursive: true }) }
})

test("a retired or rejected track keeps its code and only the two fixed agent reasons, not a socket close", () => {
  for (const [event, code, reason, safe] of [
    ["publishDone", 4, "agent-lost", "agent-lost"],
    ["subscribeError", 16, "agent-unavailable", "agent-unavailable"],
    ["subscribeError", 16, "agent-lost", "agent-lost"],
    ["publishDone", 1, "agent-lost\nprivate", "other"],
    ["subscribeError", 1, "agent-unavailable:private", "other"],
    ["publishDone", 6, "ARBITRARY_TOKEN", "other"],
  ] as const) {
    const wire = wireFixture()
    const { client, relay, send } = connectedCarrier(wire)
    const track = `session/${chat}/live`
    const request = client.subscribe(track, true)
    send(true, request.send)
    const requestID = request.requestID
    if (event === "publishDone") {
      send(false, relay.acceptSubscribe(requestID))
      expect(wire.active()).toEqual([track])
      send(false, relay.publishDone(requestID, code, reason))
    }
    if (event === "subscribeError") send(false, relay.rejectSubscribe(requestID, code, reason))
    expect(wire.trace.at(-1)).toEqual({ event, code, reason: safe, generation: 1, atMs: expect.any(Number), requestID, track })
    expect(JSON.stringify(wire.trace)).not.toMatch(/private|ARBITRARY_TOKEN/)
    expect(wire.active()).toEqual([])
    expect(wire.sockets()).toBe(1)
    expect(() => inspect("home", [wire.trace.at(-1)!])).toThrow(/disconnect/)
  }
})

test("observed QMux application closes keep decoded direction and code but never expose arbitrary peer text", () => {
  for (const [outgoing, code, reason, safe] of [
    [false, 1008, "INCOMPATIBLE:handshake-timeout", "INCOMPATIBLE:handshake-timeout"],
    [false, 1002, "LIMIT:delivery-timeout", "LIMIT:delivery-timeout"],
    [false, 1012, "EPOCH:agent-lost-transfer", "EPOCH:agent-lost-transfer"],
    [false, 4401, "DIRECTION:credential-expired", "DIRECTION:credential-expired"],
    [true, 4000, "Relay heartbeat timed out", "Relay heartbeat timed out"],
    [true, 1000, "disposed", "disposed"],
    [false, 1002, "LIMIT:delivery-timeout\nprivate", "other"],
    [false, 1012, "EPOCH:private", "other"],
    [true, 4000, "ARBITRARY_TOKEN", "other"],
  ] as const) {
    const wire = wireFixture()
    const carrier = MoqCarrier.create({ side: outgoing ? "initiator" : "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
    for (const bytes of carrier.start()) wire.frame(outgoing, bytes)
    for (const bytes of carrier.close(code, reason)) wire.frame(outgoing, bytes)
    expect(wire.trace.slice(1)).toEqual([
      { event: "carrierClose", generation: 1, atMs: expect.any(Number), outgoing, code, reason: safe },
    ])
    expect(JSON.stringify(wire.trace)).not.toMatch(/private|ARBITRARY_TOKEN/)
    expect(wire.sockets()).toBe(1)
    wire.event("Closed")
    expect(wire.sockets()).toBe(0)
    expect(wire.trace.map(row => row.event)).toEqual(["open", "carrierClose", "close"])
  }
})

test("a QMux transport close has no application code and does not retire a WebSocket", () => {
  const wire = wireFixture()
  const peer = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
  for (const bytes of peer.start()) wire.frame(false, bytes)
  wire.frame(false, new Uint8Array([0x1c, 0x00, 0x00, 0x00]))
  expect(wire.trace.slice(1)).toEqual([
    { event: "carrierClose", generation: 1, atMs: expect.any(Number), outgoing: false, code: null, reason: "other" },
  ])
  expect(wire.sockets()).toBe(1)
})

test("only the matching socket retirement emits close; frame errors carry a flag, not raw diagnostic text", () => {
  const wire = wireFixture()
  wire.event("FrameError", { requestId: "unobserved", errorMessage: "private" })
  wire.event("Closed", { requestId: "unobserved" })
  expect(wire.trace).toHaveLength(1)
  wire.event("FrameError", { errorMessage: "private" })
  expect(wire.trace.slice(1)).toEqual([{ event: "socketError", generation: 1, atMs: expect.any(Number), socketError: true }])
  expect(wire.sockets()).toBe(1)
  wire.event("Closed")
  wire.event("Closed")
  wire.event("FrameError", { errorMessage: "private" })
  wire.open()
  wire.event("Closed")
  expect(wire.trace.map(row => [row.event, row.generation])).toEqual([
    ["open", 1], ["socketError", 1], ["close", 1], ["open", 2], ["close", 2],
  ])
  expect(JSON.stringify(wire.trace)).not.toMatch(/private|socket-1|unobserved/)
})

test("a new generation cannot settle a lost read, even when the new reply reuses its identifier", () => {
  const readOne = read("notice.list")
  expect(() => inspect("home", readOne)).not.toThrow()
  const interrupted = [
    ...loading, { ...readOne[0], generation: 1 }, { event: "socketError", socketError: true, generation: 1 },
    { event: "close", generation: 1 }, { event: "open", generation: 2, deviceID: device },
    ...readOne.map(row => ({ ...row, generation: 2 })),
  ]
  expect(() => checkReads("home", { deviceID: device, sessionID: null, workspaceID: workspace }, interrupted, ["index"])).toThrow()
})

test("the connected matrix binds the exact device, advertised workspace, live Session and read results", () => {
  const exact = { deviceID: device, sessionID: null, workspaceID: workspace }
  expect(() => inspect("home", [])).not.toThrow()
  expect(() => inspect("focus", [
    ...read("session.snapshot", { scope: "session", sessionID: chat }),
    { event: "subscribe", track: `session/${chat}/live`, requestID: 2 },
    { event: "subscribeOk", track: `session/${chat}/live`, requestID: 2 },
  ], chat)).not.toThrow()
  expect(() => inspect("focus", [], chat)).toThrow()
  expect(() => checkReads("home", { ...exact, deviceID: "dev_else" }, loading, ["index"])).toThrow()
  expect(() => checkReads("home", { ...exact, workspaceID: "wsp_else" }, loading, ["index"])).toThrow()
  expect(() => checkReads("home", exact, loading.map(row => ({ ...row, workspaces: [{ id: workspace, local: false }] })), ["index"])).toThrow()
  expect(() => checkReads("home", exact, loading, [])).toThrow()
  expect(() => checkReads("home", exact, loading.slice(0, -2).concat(loading.slice(-1)), ["index"])).toThrow()
  expect(() => checkReads("home", exact, loading, ["index", `session/${chat}/live`])).toThrow()
  for (const extra of [read("session.remove"), read("meeting.join"), read("telemetry.consent.set"), read("unknown.request"),
    read("usage.dashboard", { refresh: true }), read("notice.subscribe"), read("session.get", { scope: "session", sessionID: chat }),
    read("catalog.get", { scope: "workspace", workspaceID: "wsp_else" }), [{ event: "http", method: "POST" }],
    [{ event: "close" }], [{ event: "unsubscribe", track: "index" }], [{ event: "subscribe", track: "index", requestID: 2 }],
    read("session.status").slice(0, 1)]) {
    expect(() => inspect("home", extra)).toThrow()
  }
})

test("an unrelated read, command list, different generation or failed read is not evidence of settled content", () => {
  const full = read("catalog.get", { scope: "workspace", workspaceID: workspace, commandsOnly: false })
  expect(() => inspect("mention", full)).not.toThrow()
  expect(() => inspect("directory", read("fs.browse", { includeFiles: false }))).not.toThrow()
  expect(() => inspect("usage", read("usage.dashboard", { refresh: false }))).not.toThrow()
  for (const extra of [[], full.slice(0, 1), full.toReversed(), [full[0]!, { ...full[1], generation: 2 }],
    [full[0]!, { ...full[1], outcome: "error" }], [full[0]!, { ...full[1], request: "other" }],
    read("catalog.get", { scope: "workspace", workspaceID: workspace, commandsOnly: true })]) {
    expect(() => inspect("mention", extra)).toThrow()
  }
  expect(() => inspect("directory", read("fs.browse", { includeFiles: true }))).toThrow()
  for (const [screen, operation, scope] of [
    ["status", "keepAwake.get", "machine"], ["dots", "dots.get", "machine"], ["monitor", "monitoring.get", "machine"],
    ["setapp", "update.get", "machine"], ["incident", "incident.report", "machine"], ["setworkspace", "autonomyDefaults.get", "machine"],
    ["setintegrations", "integration.switches.get", "global"],
  ] as const) {
    expect(() => inspect(screen, [])).toThrow()
    expect(() => inspect(screen, read(operation, { scope }))).not.toThrow()
  }
  expect(() => inspect("home", [{ event: "result", request: "orphan", operation: "notice.list", outcome: "success" }])).toThrow()
  expect(() => inspect("home", [{ event: "request", request: "orphan", operation: "catalog.get", scope: "workspace", workspaceID: workspace },
    { event: "result", request: "orphan", operation: "catalog.get", outcome: "unknown", settlement: "COMPLETED" }])).toThrow()
  expect(() => inspect("home", read("providerUsage.list", { refresh: true }))).toThrow()
  expect(() => inspect("home", [{ event: "request", request: "early", operation: "notice.list", generation: 1, scope: "machine" },
    { event: "result", request: "early", operation: "notice.list", outcome: "success", generation: 1, settlement: "COMPLETED" }, { event: "http", method: "DELETE" }])).toThrow()
  expect(() => inspect("mention", [full[0]!, { ...full[1], settlement: "DURABLY_ADMITTED" }])).toThrow()
  const meetings = ["meeting.capabilities", "meeting.review"].flatMap(operation => read(operation, { scope: "workspace", workspaceID: workspace }))
  expect(inspect("meet", meetings)).toEqual({ history: "success" })
  expect(inspect("recaps", [...meetings.slice(0, -1), { ...meetings.at(-1), outcome: "error" }])).toEqual({ history: "error" })
  expect(() => inspect("meet", meetings.slice(0, 2))).toThrow()
})

test("restart records session.usageReport unavailable replies and requires readiness within 60 s without weakening other errors or cases", () => {
  const target = { deviceID: device, workspaceID: workspace, sessionID: chat }
  const active = ["index", `session/${chat}/live`]
  const recoveryReads = [
    "session.snapshot", "session.todo.list", "session.autonomy.get", "session.permission.list",
    "session.guardrail.request.list", "session.form.list", "session.guardrail.status", "session.pending.list",
    "session.usageReport",
  ]
  const reqRow = (generation: number, id: string, operation: string, atMs: number, extra: Record<string, unknown> = {}) => ({
    event: "request", generation, request: id, operation, atMs,
    scope: operation === "session.form.list" ? "form" : "session",
    sessionID: chat, ...extra,
  })
  const okRow = (generation: number, id: string, operation: string, atMs: number, extra: Record<string, unknown> = {}) => ({
    event: "result", generation, request: id, operation, outcome: "success", settlement: "COMPLETED", atMs, ...extra,
  })
  const unavailableRow = (id: string, atMs: number, extra: Record<string, unknown> = {}) => ({
    event: "result", generation: 1, request: id, operation: "session.usageReport",
    outcome: "error", settlement: "COMPLETED", atMs,
    errorType: "ycoding.v5.InvalidRequestError", errorCode: "InvalidRequestError", usageFailure: "unavailable",
    ...extra,
  })
  const machinePair = (generation: number, base: number, t: number) => [
    reqRow(generation, String(base), "notice.subscribe", t, { scope: "machine", sessionID: undefined }),
    okRow(generation, String(base), "notice.subscribe", t + 1),
    reqRow(generation, String(base + 1), "telemetry.consent.get", t + 2, { scope: "machine", sessionID: undefined }),
    okRow(generation, String(base + 1), "telemetry.consent.get", t + 3),
    reqRow(generation, String(base + 2), "workspace.list", t + 4, { scope: "machine", sessionID: undefined, sessionsOnly: true }),
    okRow(generation, String(base + 2), "workspace.list", t + 5, { workspaces: [{ id: workspace, local: true }] }),
    reqRow(generation, String(base + 3), "session.list", t + 6, { scope: "machine", sessionID: undefined, workspaceID: workspace }),
    okRow(generation, String(base + 3), "session.list", t + 7, { stale: false }),
  ]
  const liveSegment = (generation: number, base: number, t: number, usageOverride?: (id: string) => Record<string, unknown>[]) =>
    recoveryReads.flatMap((op, i) => {
      const id = String(base + i)
      if (op === "session.usageReport" && usageOverride) return usageOverride(id)
      return [reqRow(generation, id, op, t + i * 2), okRow(generation, id, op, t + i * 2 + 1)]
    })
  const before = [
    { event: "open", deviceID: device, generation: 1, atMs: 10 },
    ...machinePair(1, 1, 20),
    { event: "subscribe", generation: 1, requestID: 1, track: "index", atMs: 30 },
    { event: "subscribeOk", generation: 1, requestID: 1, track: "index", atMs: 31 },
    { event: "subscribe", generation: 1, requestID: 2, track: active[1], atMs: 32 },
    { event: "subscribeOk", generation: 1, requestID: 2, track: active[1], atMs: 33 },
    ...liveSegment(1, 10, 40),
  ]
  const restartBase = [
    { event: "publishDone", generation: 1, requestID: 1, track: "index", code: 4, reason: "agent-lost", atMs: 1_000 },
    { event: "publishDone", generation: 1, requestID: 2, track: active[1], code: 4, reason: "agent-lost", atMs: 1_010 },
    { event: "subscribe", generation: 1, requestID: 3, track: "index", atMs: 1_100 },
    { event: "subscribeOk", generation: 1, requestID: 3, track: "index", atMs: 1_110 },
    { event: "subscribe", generation: 1, requestID: 4, track: active[1], atMs: 1_120 },
    { event: "subscribeOk", generation: 1, requestID: 4, track: active[1], atMs: 1_130 },
  ]
  const runRestart = (
    usageRows: Record<string, unknown>[],
    usageReadiness?: { attempts: number; elapsedMs: number; succeeded: boolean },
  ) => verifyRecovery(
    target,
    [...before, ...restartBase, ...liveSegment(1, 100, 1_200, () => usageRows)],
    { kind: "restart", offset: before.length, ...(usageReadiness ? { usageReadiness } : {}) },
    active,
  )

  expect(runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    okRow(1, "108", "session.usageReport", 2_800),
  ])).toEqual({ count: 0, msSinceRestart: [], afterSuccess: [], readyBy: "page", readyMs: 1_800 })

  expect(runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    unavailableRow("108", 2_800),
    reqRow(1, "109", "session.usageReport", 6_200),
    okRow(1, "109", "session.usageReport", 6_300),
  ])).toEqual({ count: 1, msSinceRestart: [1_800], afterSuccess: [], readyBy: "page", readyMs: 5_300 })

  expect(runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    unavailableRow("108", 2_800),
    reqRow(1, "109", "session.usageReport", 6_200),
    unavailableRow("109", 6_300),
    reqRow(1, "110", "session.usageReport", 9_700),
    okRow(1, "110", "session.usageReport", 9_800),
  ])).toEqual({ count: 2, msSinceRestart: [1_800, 5_300], afterSuccess: [], readyBy: "page", readyMs: 8_800 })

  expect(runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    unavailableRow("108", 2_800),
    reqRow(1, "109", "session.usageReport", 6_200),
    unavailableRow("109", 6_300),
  ], { attempts: 2, elapsedMs: 4_200, succeeded: true })).toEqual({
    count: 2, msSinceRestart: [1_800, 5_300], afterSuccess: [], readyBy: "harness", readyMs: 4_200,
  })

  // Unavailable following an earlier success is recorded with its ms (page retry).
  expect(runRestart([
    reqRow(1, "108", "session.usageReport", 1_050),
    okRow(1, "108", "session.usageReport", 1_064),
    reqRow(1, "109", "session.usageReport", 1_850),
    unavailableRow("109", 1_900),
    reqRow(1, "110", "session.usageReport", 2_950),
    okRow(1, "110", "session.usageReport", 3_000),
  ])).toEqual({ count: 1, msSinceRestart: [900], afterSuccess: [900], readyBy: "page", readyMs: 2_000 })

  // Unavailable following an earlier success with harness readiness within 60 s.
  expect(runRestart([
    reqRow(1, "108", "session.usageReport", 1_050),
    okRow(1, "108", "session.usageReport", 1_064),
    reqRow(1, "109", "session.usageReport", 1_850),
    unavailableRow("109", 1_900),
  ], { attempts: 2, elapsedMs: 2_500, succeeded: true })).toEqual({
    count: 1, msSinceRestart: [900], afterSuccess: [900], readyBy: "harness", readyMs: 2_500,
  })

  // Late out-of-order unavailable arriving after the latest request's success is recorded.
  expect(runRestart([
    reqRow(1, "108", "session.usageReport", 1_040),
    reqRow(1, "109", "session.usageReport", 1_050),
    okRow(1, "109", "session.usageReport", 1_064),
    unavailableRow("108", 1_900),
  ])).toEqual({ count: 1, msSinceRestart: [900], afterSuccess: [900], readyBy: "page", readyMs: 64 })

  // Unavailable following an earlier success exactly at the 60 s boundary stays inside the window.
  expect(runRestart([
    reqRow(1, "108", "session.usageReport", 1_050),
    okRow(1, "108", "session.usageReport", 1_064),
    reqRow(1, "109", "session.usageReport", 60_950),
    unavailableRow("109", 61_000),
    reqRow(1, "110", "session.usageReport", 61_000),
    okRow(1, "110", "session.usageReport", 61_000),
  ])).toEqual({ count: 1, msSinceRestart: [60_000], afterSuccess: [60_000], readyBy: "page", readyMs: 60_000 })

  // After the 60 s window, ok -> unavailable -> ok fails as a steady-state regression.
  expect(() => runRestart([
    reqRow(1, "108", "session.usageReport", 1_050),
    okRow(1, "108", "session.usageReport", 1_064),
    reqRow(1, "109", "session.usageReport", 61_000),
    unavailableRow("109", 61_001),
    reqRow(1, "110", "session.usageReport", 61_100),
    okRow(1, "110", "session.usageReport", 61_101),
  ])).toThrow(/became unavailable after succeeding/)

  // After the 60 s window, unavailable after success fails even when harness readiness succeeded.
  expect(() => runRestart([
    reqRow(1, "108", "session.usageReport", 1_050),
    okRow(1, "108", "session.usageReport", 1_064),
    reqRow(1, "109", "session.usageReport", 61_000),
    unavailableRow("109", 61_001),
  ], { attempts: 2, elapsedMs: 2_500, succeeded: true })).toThrow(/became unavailable after succeeding/)

  // Late out-of-order unavailable after the 60 s window fails even when latest ok succeeded inside 60 s.
  expect(() => runRestart([
    reqRow(1, "108", "session.usageReport", 1_040),
    reqRow(1, "109", "session.usageReport", 1_050),
    okRow(1, "109", "session.usageReport", 1_064),
    unavailableRow("108", 61_001),
  ])).toThrow(/became unavailable after succeeding/)

  expect(() => runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    unavailableRow("108", 2_800),
  ])).toThrow(/session\.usageReport.*unavailable.*60000 ms/)
  expect(() => runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    unavailableRow("108", 2_800),
  ], { attempts: 4, elapsedMs: 60_000, succeeded: false })).toThrow(/session\.usageReport.*unavailable.*60000 ms/)
  expect(() => runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    unavailableRow("108", 2_800),
    reqRow(1, "109", "session.usageReport", 61_000),
    okRow(1, "109", "session.usageReport", 61_001),
  ])).toThrow(/60000 ms/)
  expect(() => runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    unavailableRow("108", 2_800),
  ], { attempts: 4, elapsedMs: 60_001, succeeded: true })).toThrow(/60000 ms/)

  for (const bad of [
    unavailableRow("108", 2_800, { usageFailure: "unspecified" }),
    unavailableRow("108", 2_800, { usageFailure: "other" }),
    unavailableRow("108", 2_800, { errorCode: "OtherError" }),
    unavailableRow("108", 2_800, { errorType: "ycoding.v5.ServiceUnavailableError" }),
    (() => { const row = { ...unavailableRow("108", 2_800) }; delete (row as Record<string, unknown>).usageFailure; return row })(),
  ]) {
    expect(() => runRestart([
      reqRow(1, "108", "session.usageReport", 2_700),
      bad,
      reqRow(1, "109", "session.usageReport", 3_000),
      okRow(1, "109", "session.usageReport", 3_100),
    ], { attempts: 1, elapsedMs: 100, succeeded: true })).toThrow(/Read failed during recovery/)
  }

  expect(() => runRestart([
    reqRow(1, "108", "session.usageReport", 2_700),
    okRow(1, "108", "session.usageReport", 2_800),
    reqRow(1, "109", "session.usageReport", 3_000),
    unavailableRow("109", 3_100),
  ])).toThrow(/session\.usageReport.*unavailable.*60000 ms/)

  const badSnapshot = [
    ...before, ...restartBase,
    ...liveSegment(1, 100, 1_200).map(row => row.operation === "session.snapshot" && row.event === "result"
      ? { ...unavailableRow(String(row.request), 1_205), operation: "session.snapshot" }
      : row),
  ]
  expect(() => verifyRecovery(target, badSnapshot, {
    kind: "restart", offset: before.length, usageReadiness: { attempts: 1, elapsedMs: 100, succeeded: true },
  }, active)).toThrow()

  const offline = [
    ...before,
    { event: "close", generation: 1, atMs: 1_000 },
    { event: "open", deviceID: device, generation: 2, atMs: 1_010 },
    ...machinePair(2, 200, 1_020),
    { event: "subscribe", generation: 2, requestID: 1, track: "index", atMs: 1_030 },
    { event: "subscribeOk", generation: 2, requestID: 1, track: "index", atMs: 1_031 },
    { event: "subscribe", generation: 2, requestID: 2, track: active[1], atMs: 1_032 },
    { event: "subscribeOk", generation: 2, requestID: 2, track: active[1], atMs: 1_033 },
    ...liveSegment(2, 210, 1_040, () => [
      reqRow(2, "218", "session.usageReport", 1_100),
      { ...unavailableRow("218", 1_110), generation: 2 },
      reqRow(2, "219", "session.usageReport", 1_200),
      okRow(2, "219", "session.usageReport", 1_210),
    ]),
  ]
  expect(() => verifyRecovery(target, offline, { kind: "offline", offset: before.length }, active)).toThrow(/Read failed during recovery/)
  expect(() => verifyRecovery(target, offline, {
    kind: "offline", offset: before.length, usageReadiness: { attempts: 1, elapsedMs: 100, succeeded: true },
  }, active)).toThrow()
})
