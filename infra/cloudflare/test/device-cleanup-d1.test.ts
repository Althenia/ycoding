import { expect, test } from "bun:test"
import { Database } from "bun:sqlite"
import { migratedDatabase, sqliteD1 } from "./support/d1-sqlite"
import { createD1AuthStore } from "../src/auth/d1-store"

function databasePort(sqlite: Database): D1Database {
  const value: unknown = {
    prepare: (sql: string) => ({ bind: (...values: (string | number | null)[]) => ({
      run: async () => ({ meta: { changes: sqlite.prepare(sql).run(...values).changes } }),
      all: async () => ({ results: sqlite.prepare(sql).all(...values) }),
      first: async () => sqlite.prepare(sql).get(...values) ?? null,
    }) }),
    batch: async (statements: readonly { run: () => Promise<unknown> }[]) => {
      sqlite.exec("BEGIN")
      try {
        const results = []
        for (const statement of statements) results.push(await statement.run())
        sqlite.exec("COMMIT")
        return results
      } catch (cause) {
        sqlite.exec("ROLLBACK")
        throw cause
      }
    },
  }
  if (!isD1Database(value)) throw new Error("SQLite D1 port is incomplete")
  return value
}

function isD1Database(value: unknown): value is D1Database {
  return typeof value === "object" && value !== null && typeof Reflect.get(value, "prepare") === "function" &&
    typeof Reflect.get(value, "batch") === "function"
}

test("D1 cleanup removes only owned revoked devices and their dependent metadata without a migration", async () => {
  const sqlite = new Database(":memory:")
  try {
    sqlite.exec("PRAGMA foreign_keys = ON")
    sqlite.exec(await Bun.file(new URL("../migrations/0001_auth.sql", import.meta.url)).text())
    for (const user of ["owner", "other"]) sqlite.prepare('INSERT INTO "user" (id, created_at) VALUES (?, 1)').run(user)
    for (const [id, userID, revoked] of [["old1", "owner", 1], ["old2", "owner", 2], ["active", "owner", null], ["foreign", "other", 3]] as const) {
      sqlite.prepare("INSERT INTO device (id, user_id, name, public_key_jwk, key_algorithm, created_at, revoked_at) VALUES (?, ?, ?, ?, 'P-256', 1, ?)")
        .run(id, userID, id, "{}", revoked)
      sqlite.prepare("INSERT INTO device_credential (id, device_id, kind, created_at, expires_at) VALUES (?, ?, 'access', 1, 100)").run(`cred_${id}`, id)
      sqlite.prepare("INSERT INTO device_challenge (id, device_id, nonce, created_at, expires_at) VALUES (?, ?, 'nonce', 1, 100)").run(`chl_${id}`, id)
      sqlite.prepare("INSERT INTO enrollment (id, code_hash, user_id, created_at, expires_at, device_id) VALUES (?, ?, ?, 1, 100, ?)").run(`enr_${id}`, id, userID, id)
    }
    const store = createD1AuthStore(databasePort(sqlite))
    await store.deleteRevokedDevices("owner", "active")
    await store.deleteRevokedDevices("owner", "foreign")
    expect(sqlite.prepare("SELECT id FROM device ORDER BY id").all().map((row) => row.id)).toEqual(["active", "foreign", "old1", "old2"])
    await store.deleteRevokedDevices("owner", "old1")
    await store.deleteRevokedDevices("owner", "old1")
    expect(sqlite.prepare("SELECT id FROM device ORDER BY id").all().map((row) => row.id)).toEqual(["active", "foreign", "old2"])
    await store.deleteRevokedDevices("owner")
    await store.deleteRevokedDevices("owner")
    for (const table of ["device", "device_credential", "device_challenge", "enrollment"]) {
      const field = table === "device" ? "id" : "device_id"
      expect(sqlite.prepare(`SELECT ${field} AS device FROM ${table} ORDER BY 1`).all().map((row) => row.device)).toEqual(["active", "foreign"])
    }
  } finally { sqlite.close() }
})

test("device revocation preserves retired MCP rows and only revokes owned credentials", async () => {
  const sqlite = new Database(":memory:")
  try {
    sqlite.exec("PRAGMA foreign_keys = ON")
    sqlite.exec(await Bun.file(new URL("../migrations/0001_auth.sql", import.meta.url)).text())
    sqlite.exec(await Bun.file(new URL("../migrations/0006_relay_mcp.sql", import.meta.url)).text())
    sqlite.exec(`INSERT INTO "user" (id, created_at) VALUES ('owner', 1), ('other', 1);
      INSERT INTO device (id, user_id, name, public_key_jwk, key_algorithm, created_at)
        VALUES ('device', 'owner', 'Synthetic device', '{}', 'P-256', 1);
      INSERT INTO device_credential (id, device_id, kind, created_at, expires_at) VALUES ('credential', 'device', 'access', 1, 100);
      INSERT INTO mcp_device VALUES ('device', 1, 'epoch_test', 1);
      INSERT INTO mcp_client (client_id,kind,name,redirect_uris,auth_method,created_at) VALUES ('client', 'dcr', 'Synthetic client', '[]', 'none', 1);
      INSERT INTO mcp_grant (id,client_id,device_id,owner_id,resource,scope,enable_epoch,consented_at,expires_at)
        VALUES ('grant','client','device','owner','https://relay.example.invalid/api/mcp/devices/device','ycoding:remote','epoch_test',1,100);
      INSERT INTO mcp_token (token_hash,grant_id,kind,created_at,expires_at) VALUES ('synthetic_hash','grant','access',1,100);`)
    const store = createD1AuthStore(databasePort(sqlite))
    expect(await store.revokeDevice("device", "other", 2)).toBe(false)
    expect(sqlite.prepare("SELECT COUNT(*) AS n FROM mcp_grant").get()?.n).toBe(1)
    expect(sqlite.prepare("SELECT revoked_at FROM device_credential").get()?.revoked_at).toBeNull()
    expect(await store.revokeDevice("device", "owner", 3)).toBe(true)
    expect(sqlite.prepare("SELECT revoked_at FROM device").get()?.revoked_at).toBe(3)
    expect(sqlite.prepare("SELECT revoked_at FROM device_credential").get()?.revoked_at).toBe(3)
    expect(sqlite.prepare("SELECT COUNT(*) AS n FROM mcp_grant").get()?.n).toBe(1)
    expect(sqlite.prepare("SELECT COUNT(*) AS n FROM mcp_token").get()?.n).toBe(1)
    expect(sqlite.prepare("SELECT enabled FROM mcp_device").get()?.enabled).toBe(1)
  } finally { sqlite.close() }
})

test("D1 issues both credentials or neither and a lost rotation writes no rows", async () => {
  const sqlite = await migratedDatabase()
  try {
    sqlite.exec(`INSERT INTO "user" (id, created_at) VALUES ('owner', 1);
      INSERT INTO device (id, user_id, name, public_key_jwk, key_algorithm, created_at)
        VALUES ('device', 'owner', 'Synthetic device', '{}', 'P-256', 1)`)
    const store = createD1AuthStore(sqliteD1(sqlite))
    const pair = (n: number) => ({ deviceID: "device", issuedAt: n, accessID: `a${n}`, refreshID: `r${n}`, accessExpiresAt: n + 10, refreshExpiresAt: n + 100 })
    const changes = () => sqlite.query("SELECT total_changes() AS n").get()?.n
    expect(await store.issueCredentials(pair(1))).toBe(true)
    expect(await store.issueCredentials(pair(2), "r1")).toBe(true)
    const committed = changes()
    expect(await store.issueCredentials(pair(3), "r1")).toBe(false)
    expect(await store.issueCredentials(pair(3), "a2")).toBe(false)
    expect(await store.issueCredentials(pair(102), "r2")).toBe(false)
    expect(changes()).toBe(committed)
    sqlite.exec("CREATE TRIGGER refuse_rotation BEFORE UPDATE ON device_credential BEGIN SELECT RAISE(ABORT, 'storage failure'); END")
    await expect(store.issueCredentials(pair(4), "r2")).rejects.toThrow("storage failure")
    expect(sqlite.query("SELECT id FROM device_credential WHERE revoked_at IS NULL ORDER BY id").all()).toEqual([{ id: "a1" }, { id: "a2" }, { id: "r2" }])
    sqlite.exec("UPDATE device SET revoked_at = 5")
    expect(await store.issueCredentials(pair(6), "r2")).toBe(false)
    expect(await store.issueCredentials(pair(6))).toBe(false)
    expect(sqlite.query("SELECT COUNT(*) AS n FROM device_credential").get()?.n).toBe(4)
  } finally { sqlite.close() }
})

test("operation accounting separates missing D1 metadata from known zero and never records arguments", async () => {
  const sqlite = await migratedDatabase()
  try {
    const costs: unknown[] = []
    const store = createD1AuthStore(sqliteD1(sqlite), (cost) => costs.push(cost))
    expect(await store.findCredential("synthetic-private-value")).toBeUndefined()
    expect(costs).toEqual([{ operation: "credential.lookup", calls: 1, statements: 1, errors: 0 }])
    expect(JSON.stringify(costs)).not.toContain("synthetic-private-value")
  } finally { sqlite.close() }
})

test("D1 revokes only the owner's pending enrollment and the revoked code cannot be consumed", async () => {
  const sqlite = new Database(":memory:")
  try {
    sqlite.exec("PRAGMA foreign_keys = ON")
    sqlite.exec(await Bun.file(new URL("../migrations/0001_auth.sql", import.meta.url)).text())
    for (const user of ["owner", "other"]) sqlite.prepare('INSERT INTO "user" (id, created_at) VALUES (?, 1)').run(user)
    const store = createD1AuthStore(databasePort(sqlite))
    for (const id of ["enr_pending", "enr_used"])
      await store.insertEnrollment({ id, codeHash: id, userID: "owner", createdAt: 1, expiresAt: 100 })
    expect(await store.consumeEnrollment("enr_used", 2, "dev_1")).toBe(true)

    expect(await store.revokeEnrollment("enr_pending", "other", 3)).toBe(false)
    expect((await store.findEnrollment("enr_pending"))?.consumedAt).toBeUndefined()
    expect(await store.revokeEnrollment("enr_pending", "owner", 4)).toBe(true)
    expect(await store.revokeEnrollment("enr_pending", "owner", 5)).toBe(false)
    expect(await store.consumeEnrollment("enr_pending", 6, "dev_2")).toBe(false)
    expect(await store.revokeEnrollment("enr_used", "owner", 7)).toBe(false)
    expect(await store.findEnrollment("enr_pending")).toMatchObject({ consumedAt: 4 })
    expect((await store.findEnrollment("enr_pending"))?.deviceID).toBeUndefined()
    expect(await store.findEnrollment("enr_used")).toMatchObject({ consumedAt: 2, deviceID: "dev_1" })
  } finally { sqlite.close() }
})

test("D1 lists only the owner's unconsumed, unexpired enrollments without their code hashes", async () => {
  const sqlite = new Database(":memory:")
  try {
    sqlite.exec("PRAGMA foreign_keys = ON")
    sqlite.exec(await Bun.file(new URL("../migrations/0001_auth.sql", import.meta.url)).text())
    for (const user of ["owner", "other"]) sqlite.prepare('INSERT INTO "user" (id, created_at) VALUES (?, 1)').run(user)
    const store = createD1AuthStore(databasePort(sqlite))
    for (const [id, userID, createdAt, expiresAt] of [["enr_old", "owner", 1, 100], ["enr_new", "owner", 2, 101], ["enr_expired", "owner", 3, 50], ["enr_used", "owner", 4, 100], ["enr_revoked", "owner", 5, 100], ["enr_foreign", "other", 6, 100]] as const)
      await store.insertEnrollment({ id, codeHash: `hash_${id}`, userID, createdAt, expiresAt })
    await store.consumeEnrollment("enr_used", 10, "dev_1")
    await store.revokeEnrollment("enr_revoked", "owner", 10)

    expect(await store.listPendingEnrollments("owner", 50)).toEqual([
      { id: "enr_new", createdAt: 2, expiresAt: 101 },
      { id: "enr_old", createdAt: 1, expiresAt: 100 },
    ])
  } finally { sqlite.close() }
})
