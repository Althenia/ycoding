import { expect, test } from "bun:test"
import { createHash } from "node:crypto"
import { mkdir, readdir, rm } from "node:fs/promises"
import path from "node:path"
import type { Subprocess } from "bun"
import { createLocalWorker, migrateLocal, queryLocal, reservePort, startLocalWorker } from "../support/local-worker"

test("local workerd and D1 retain owner-shared aliases across clients and restart", async () => {
  const root = new URL("../../../../", import.meta.url).pathname
  const migrationsDirectory = path.join(root, "infra/cloudflare/migrations")
  const databaseID = crypto.randomUUID()
  const worker = await createLocalWorker({
    name: "ycoding-alias-local",
    env: {
      DB: { type: "d1", name: "alias-local", id: databaseID },
      DEVICE_RELAY: { type: "durable-object", worker: "ycoding-alias-local", exportName: "DeviceRelay" },
      PREVIEW_DIRECTORY: { type: "durable-object", worker: "ycoding-alias-local", exportName: "PreviewDirectory" },
    },
    databaseID,
  })
  const migrations = path.join(worker.root, "migrations")
  const port = await reservePort()
  const origin = `http://127.0.0.1:${port}`
  let dev: Subprocess | undefined
  const start = async () => {
    dev = await startLocalWorker(worker, port)
  }
  try {
    await mkdir(migrations)
    for (const name of (await readdir(path.join(root, "infra/cloudflare/migrations"))).filter((name) => name.endsWith(".sql") && name < "0008_device_alias.sql"))
      await Bun.write(path.join(migrations, name), Bun.file(path.join(migrationsDirectory, name)))
    await migrateLocal(worker, migrations)
    const publicKey = JSON.stringify({ kty: "EC", crv: "P-256", x: "A".repeat(43), y: "A".repeat(43) })
    await queryLocal(worker, `INSERT INTO "user" (id, created_at) VALUES ('owner', 1), ('other', 1);
      INSERT INTO device (id, user_id, name, public_key_jwk, key_algorithm, created_at) VALUES ('dev_one', 'owner', 'synthetic-host.local', '${publicKey}', 'P-256', 1);
      INSERT INTO browser_session (id, user_id, created_at, expires_at) VALUES
        ('${createHash("sha256").update("synthetic-owner-one").digest("hex")}', 'owner', 1, ${Date.now() + 600_000}),
        ('${createHash("sha256").update("synthetic-owner-two").digest("hex")}', 'owner', 1, ${Date.now() + 600_000}),
        ('${createHash("sha256").update("synthetic-other").digest("hex")}', 'other', 1, ${Date.now() + 600_000});`)
    await Bun.write(path.join(migrations, "0008_device_alias.sql"), Bun.file(path.join(migrationsDirectory, "0008_device_alias.sql")))
    await migrateLocal(worker, migrations)
    await start()
    const patch = (alias: string | null, token = "synthetic-owner-one", requestOrigin = origin) => fetch(`${origin}/api/devices/dev_one/alias`, {
      method: "PATCH", headers: { origin: requestOrigin, cookie: `yc_session=${token}`, "content-type": "application/json" }, body: JSON.stringify({ alias }),
    })
    const read = async (token: string) => {
      const response = await fetch(`${origin}/api/me`, { headers: { cookie: `yc_session=${token}` } })
      expect(response.status).toBe(200)
      return await response.json() as { devices: { id: string; name: string; alias: string | null; online: boolean }[] }
    }
    expect((await read("synthetic-owner-one")).devices[0]).toMatchObject({ id: "dev_one", name: "synthetic-host.local", alias: null, online: false })
    expect((await patch("Studio")).status).toBe(200)
    expect((await read("synthetic-owner-two")).devices[0]).toMatchObject({ alias: "Studio", name: "synthetic-host.local" })
    expect((await patch("Denied", "synthetic-other")).status).toBe(404)
    expect((await read("synthetic-other")).devices).toEqual([])
    expect((await patch("Denied", "synthetic-owner-one", "https://other.test")).status).toBe(403)
    expect((await patch("x".repeat(49))).status).toBe(400)
    dev?.kill()
    if (dev) await dev.exited
    await start()
    expect((await read("synthetic-owner-two")).devices[0]).toMatchObject({ alias: "Studio", name: "synthetic-host.local" })
    expect((await patch(null)).status).toBe(200)
    expect((await read("synthetic-owner-two")).devices[0]).toMatchObject({ alias: null, name: "synthetic-host.local" })
  } finally {
    dev?.kill()
    if (dev) await dev.exited
    await rm(worker.root, { recursive: true, force: true })
  }
}, 120_000)
