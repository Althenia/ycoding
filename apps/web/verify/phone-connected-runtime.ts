import { constants, Database } from "bun:sqlite"
import { strict } from "node:assert"
import { createHash, randomBytes } from "node:crypto"
import fs, { lstat, mkdir, readdir, readFile, realpath, rm, symlink, unlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { basename, dirname, isAbsolute, join, resolve, sep } from "node:path"
import { pathToFileURL } from "node:url"
import { isDeepStrictEqual } from "node:util"
import {
  createLocalWorker,
  migrateLocal,
  reservePort,
  startLocalWorker,
} from "../../../infra/cloudflare/test/support/local-worker"
import { fixtureConfig } from "../../../script/web-quota/harness/measure"
import cliSurface from "../../tui/assets/cli-surface.json"
import { element, idle, tap } from "./phone-connected-actions"
import { buildIdentity } from "../src/pwa/update-protocol"
import { decodeArray, decodeNumber, decodeRecord, decodeString, launchBrowser, settled, until, type Page } from "./cdp"

export type PhoneRuntime = Awaited<ReturnType<typeof startPhoneRuntime>>

function absolute(key: string, fallback?: string) {
  const value = process.env[key] ?? fallback
  if (!value || !isAbsolute(value)) throw new Error(`Set ${key} to an absolute path`)
  return value
}

export function phoneDirectories(hosts: string, storage: string) {
  strict(isAbsolute(hosts) && isAbsolute(storage))
  strict.equal(resolve(hosts), hosts)
  strict.equal(resolve(storage), storage)
  strict(!/^\/(?:private\/)?(?:tmp|var\/(?:tmp|folders\/[^/]+\/[^/]+\/T))(?:\/|$)/.test(hosts), "The runtime does not advertise temporary workspaces")
  strict(!(hosts + sep).startsWith(storage + sep) && !(storage + sep).startsWith(hosts + sep),
    "Set YCODING_RELAY_ACCEPTANCE_SCRATCH outside of TMPDIR so Remote can advertise the workspace")
  const name = `phone-${randomBytes(12).toString("hex")}`
  const location = join(hosts, name)
  const root = join(storage, name)
  return { location, root, cwd: join(location, "workspace"), profile: join(root, "profile"), temp: join(root, "tmp") }
}

async function owned(path: string, file = false) {
  const actual = await lstat(path, { bigint: true })
  strict(file ? actual.isFile() : actual.isDirectory(), "Expected an unlinked file or directory")
  if (process.getuid) strict.equal(actual.uid, BigInt(process.getuid()), "Wrong acceptance path owner")
  return actual
}

const refreshLifetime = 30 * 24 * 60 * 60 * 1_000
const scopeHash = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex")

async function privateD1(persist: string) {
  const directory = join(persist, "v3/d1/miniflare-D1DatabaseObject")
  strict(await realpath(directory) === directory, "Linked private D1 directory")
  const directoryStamp = await owned(directory)
  const files = await readdir(directory)
  const stores = files.filter(name => name !== "metadata.sqlite" && name.endsWith(".sqlite"))
  const name = stores[0]
  strict(stores.length === 1 && name && /^[a-f0-9]{64}\.sqlite$/.test(name), "Expected one private D1 database")
  const sides = files.filter(file => file.startsWith(`${name}-`))
  for (const side of sides) strict((await owned(join(directory, side), true)).nlink === 1n, "Linked private D1 sidecar")
  const path = join(directory, name)
  const file = await owned(path, true)
  strict(file.nlink === 1n, "Linked private D1 file")
  strict(sides.includes(`${name}-wal`) === sides.includes(`${name}-shm`), "Incomplete D1 WAL sidecars")
  return {
    identity: { path, dev: file.dev, ino: file.ino },
    checkpoint: sides.length === 0 ? [directoryStamp.ctimeNs, file.ctimeNs, file.mtimeNs, file.size] : null,
  }
}

function refreshLineage(store: Awaited<ReturnType<typeof privateD1>>, deviceID: string, enrolledAt: number, expiresAt: number, observedAt: number) {
  const url = pathToFileURL(store.identity.path)
  if (store.checkpoint) url.searchParams.set("immutable", "1")
  using db = new Database(url.href, constants.SQLITE_OPEN_READONLY | constants.SQLITE_OPEN_URI | constants.SQLITE_OPEN_NOFOLLOW)
  const rows = db.query(`
    SELECT r.created_at AS issued, r.expires_at AS expiry, r.revoked_at AS revoked,
           r.rotated_to IS NOT NULL AS rotated, n.created_at AS successor, d.created_at AS enrolled,
           r.id AS refreshKey, a.id AS accessKey,
           (SELECT count(*) FROM device_credential p WHERE p.rotated_to=r.id) AS incoming
    FROM device_credential r
    JOIN device d ON d.id=r.device_id AND d.revoked_at IS NULL AND d.name='Local acceptance'
    LEFT JOIN device_credential n ON n.id=r.rotated_to AND n.device_id=r.device_id AND n.kind='refresh'
    LEFT JOIN device_credential a ON a.kind='access' AND a.device_id=r.device_id AND a.created_at=r.created_at
      AND a.expires_at=a.created_at+600000 AND a.revoked_at IS NULL AND a.rotated_to IS NULL
    WHERE r.kind='refresh' AND r.device_id=?
    ORDER BY r.created_at
  `).all(deviceID).map(decodeRecord)
  const identity = rows.map((row, index) => {
    const issued = decodeNumber(row.issued)
    const expiry = decodeNumber(row.expiry)
    const enrolled = decodeNumber(row.enrolled)
    strict(Number.isSafeInteger(issued) && enrolledAt <= enrolled && enrolled <= issued && issued <= observedAt,
      "Invalid local D1 refresh issue time")
    strict(row.incoming === (index === 0 ? 0 : 1) && row.accessKey && row.refreshKey && expiry === issued + refreshLifetime,
      "Invalid local D1 credential pair")
    const next = rows[index + 1]
    if (next) {
      const successor = decodeNumber(next.issued)
      strict(row.rotated === 1 && row.revoked === next.issued && row.successor === next.issued &&
        issued < successor && successor < expiry, "Unproven local D1 refresh rotation")
    } else {
      strict(row.rotated === 0 && row.revoked === null && expiry === expiresAt, "No active matching local D1 refresh")
    }
    return scopeHash([enrolled, issued, row.refreshKey, row.accessKey])
  })
  strict(identity.length > 0, "Missing local D1 refresh history")
  return { identity, lineage: Object.freeze(rows.map(row => decodeNumber(row.expiry))) }
}

export function scopeChecks(target: { origin: string; deviceID: string; persist: string }) {
  const observations = new WeakMap<object, { stable: Record<string, unknown>; identity: string[] }>()
  let store: Awaited<ReturnType<typeof privateD1>>["identity"] | undefined
  const inspect = () => privateD1(target.persist).catch(() => { throw new Error("Missing or unsafe private D1 store") })

  async function scopeReceipt(original: Record<string, unknown>) {
    const device = decodeRecord(original.device)
    strict(isDeepStrictEqual(Object.keys(device).sort(), ["credentialExpiresAt", "credentialState", "deviceID", "enrolledAt", "name", "relayOrigin"]),
      "Unexpected remote device fields")
    strict(device.deviceID === target.deviceID && device.relayOrigin === target.origin && device.name === "Local acceptance",
      "Remote enrollment does not match the private runtime")
    const enrolledAt = decodeNumber(device.enrolledAt)
    const expiresAt = decodeNumber(device.credentialExpiresAt)
    const observedAt = Date.now()
    strict(Number.isSafeInteger(enrolledAt) && enrolledAt > 0 && enrolledAt <= observedAt &&
      Number.isSafeInteger(expiresAt) && expiresAt > observedAt && device.credentialState === "valid", "Invalid remote lease")
    const stable = structuredClone(original)
    delete decodeRecord(stable.device).credentialExpiresAt
    const snapshot = scopeHash(stable)
    const raw = scopeHash(original)
    const parts = Object.freeze({
      sessions: scopeHash(original.sessions), watermark: scopeHash(original.watermark),
      device: scopeHash(device), autonomy: scopeHash(original.autonomy),
    })
    const current = await inspect()
    store ??= current.identity
    strict(isDeepStrictEqual(store, current.identity), "Private D1 store was replaced")
    const proof = refreshLineage(current, target.deviceID, enrolledAt, expiresAt, observedAt)
    strict(isDeepStrictEqual(current, await inspect()), "Private D1 store changed during the read")
    const lease = Object.freeze({ raw, parts, observedAt, expiresAt, lineage: proof.lineage })
    observations.set(lease, { stable, identity: proof.identity })
    return { snapshot, lease }
  }

  type Receipt = Awaited<ReturnType<typeof scopeReceipt>> & Record<string, unknown>
  async function assertUnchanged(before: Receipt, after: Receipt) {
    const first = before.lease
    const last = after.lease
    const start = observations.get(first)
    const end = observations.get(last)
    strict(start && end && first !== last, "Expected two independent receipts from this private runtime")
    strict(first.observedAt <= last.observedAt && first.expiresAt <= last.expiresAt, "Remote lease regressed")
    strict(first.lineage.every((expiry, i) => last.lineage[i] === expiry && start.identity[i] === end.identity[i]),
      "Private D1 refresh history changed")
    if (first.expiresAt === last.expiresAt) strict(first.raw === last.raw, "Raw scope changed without a refresh")
    if (first.expiresAt < last.expiresAt) {
      const successor = last.lineage[first.lineage.length]
      strict(successor && successor - refreshLifetime >= first.observedAt, "Refresh predates the first observation")
    }
    strict(before.snapshot === scopeHash(start.stable) && after.snapshot === scopeHash(end.stable), "Scope digest mismatch")
    strict(isDeepStrictEqual(start.stable, end.stable) && isDeepStrictEqual({ ...before, lease: null }, { ...after, lease: null }),
      "Browsing changed authoritative state")
  }

  return { scopeReceipt, assertUnchanged }
}

async function privateRoot(path: string) {
  const identity = await owned(path)
  strict.equal(await realpath(path), path)
  return async () => {
    const current = await owned(path)
    strict(current.dev === identity.dev && current.ino === identity.ino && await realpath(path) === path, "Private root was replaced")
    await rm(path, { recursive: true, maxRetries: 3 })
    strict.equal(await Bun.file(path).exists(), false)
  }
}

function parseOutput(text: string, operation: string): unknown {
  const parsed: unknown = JSON.parse(text)
  const projection = cliSurface.find((entry) => entry.method === operation || entry.operation === operation)
  if (projection?.cliResultPath) return parsed
  const envelope = decodeRecord(parsed)
  if (!("data" in envelope)) throw new Error(`${operation} returned no data`)
  return envelope.data
}

async function invite(page: Page, origin: string, admin: string) {
  const inventory = await fetch(`${origin}/api/admin/invites`, {
    redirect: "error", signal: AbortSignal.timeout(10_000), headers: { origin, authorization: `Bearer ${admin}` },
  })
  strict.equal(inventory.status, 200, "Wrong local worker")
  strict.equal(decodeArray(decodeRecord)(decodeRecord(await inventory.json()).invites).length, 0, "D1 is not fresh")
  const created = await fetch(`${origin}/api/admin/invites`, {
    method: "POST",
    redirect: "error",
    signal: AbortSignal.timeout(15_000),
    headers: { origin, authorization: `Bearer ${admin}`, "content-type": "application/json" },
    body: JSON.stringify({ label: "Local acceptance", expiresInSeconds: 180 }),
  })
  strict.equal(created.status, 201, "Local invitation creation")
  const link = new URL(decodeString(decodeRecord(await created.json()).url))
  strict(
    link.origin === origin && link.pathname === "/remote/invite" && !link.search && link.hash.length > 1,
    "Unexpected invitation target",
  )
  await page.navigate(link.href)
  const accept = `document.querySelector('[data-invite-card] .invite__actions button.button--primary:enabled')`
  await until(page, `!location.hash && ${accept}?.innerText === 'Accept invitation'`)
  await tap(page, element('button[aria-label="Theme: Light. Switch theme."]'))
  await until(page, `document.documentElement.dataset.theme === 'dark'`)
  await tap(page, element('button[aria-label="Theme: Dark. Switch theme."]'))
  await until(
    page,
    `document.documentElement.dataset.themePreference === 'system' && document.documentElement.dataset.theme === 'dark'`,
  )
  await tap(page, accept)
  await until(page, `Boolean(document.querySelector('[data-invite-card] #new-access-key[readonly]')?.value)`)
  return page.evaluate(
    `(async () => {
    const response = await fetch('/api/devices/enrollments', {method: 'POST', redirect: 'error'})
    if (response.status !== 200) throw Error('Local enrollment returned HTTP ' + response.status)
    return response.json()
  })()`,
    decodeRecord,
  )
}

export async function startPhoneRuntime() {
  const cli = absolute("YCODING_RELAY_RUST_CLI")
  const runtime = join(dirname(cli), "ycoding-runtime")
  const chrome = absolute("YCODING_WEB_CHROME")
  const assets = absolute("YCODING_RELAY_ACCEPTANCE_ASSETS", resolve(import.meta.dir, "../dist"))
  const scratch = absolute("YCODING_RELAY_ACCEPTANCE_SCRATCH")
  strict.equal(process.env.YCODING_WEB_VERIFY, undefined)
  await Promise.all([cli, runtime, chrome].map((file) => fs.access(file, fs.constants.X_OK)))
  await Promise.all([cli, runtime, join(assets, "index.html"), join(assets, "sw.js")].map(file => owned(file, true)))
  await owned(assets)
  const entry = await readFile(join(assets, "index.html"), "utf8")
  const build = await buildIdentity(entry)
  const sw = await readFile(join(assets, "sw.js"), "utf8")
  strict(sw.includes(build), "The worker does not identify this production index.html")
  await mkdir(scratch, { recursive: true, mode: 0o700 })
  const hosts = await realpath(scratch)
  const storage = await realpath(tmpdir())
  strict.equal(hosts, scratch)
  await Promise.all([owned(hosts), owned(storage)])
  const { location, root, cwd, profile, temp } = phoneDirectories(hosts, storage)
  await mkdir(root, { mode: 0o700 })
  const removeRoot = await privateRoot(root)
  const socketPath = Buffer.byteLength(temp) > 45 ? `/tmp/yc-${randomBytes(12).toString("hex")}` : temp
  const env = {
    HOME: join(root, "home"),
    TMPDIR: socketPath,
    XDG_STATE_HOME: join(root, "state"),
    XDG_CONFIG_HOME: join(root, "config"),
    XDG_CACHE_HOME: join(root, "cache"),
    XDG_DATA_HOME: join(root, "data"),
    PATH: process.env.PATH ?? "",
    LANG: process.env.LANG ?? "en_US.UTF-8",
    GIT_CEILING_DIRECTORIES: location,
    YCODING_CHANNEL: "latest",
    YCODING_DISABLE_MODELS_FETCH: "true",
    YCODING_CONFIG_PROJECT_DISABLE: "true",
    YCODING_DISABLE_AUTOUPDATE: "true",
    YCODING_DISABLE_UPDATE_CHECK: "true",
  }
  const launch = async (file: string, args: string[], input?: string) => {
    const child = Bun.spawn([file, ...args], {
      env,
      cwd,
      stdin: input === undefined ? "ignore" : new TextEncoder().encode(input + "\n"),
      stdout: "pipe",
      stderr: "pipe",
      timeout: 150_000,
    })
    const [code, text, diagnostic] = await Promise.all([
      child.exited,
      new Response(child.stdout).text(),
      new Response(child.stderr).text(),
    ])
    const tag = /API request failed: ([A-Za-z0-9_.]+Error)\b/.exec(diagnostic)?.[1]
    const failure = `${basename(file)} ${args.slice(0, 2).join(" ")} exited ${code}${tag ? ` (${tag})` : ""}`
    return { code, text, failure }
  }
  const command = async (args: string[], input?: string) => {
    const result = await launch(cli, args, input)
    if (result.code !== 0) throw new Error(result.failure)
    return result.text
  }
  const api = async (method: string, sessionID?: string, data?: Record<string, unknown>): Promise<unknown> => {
    const raw = await command([
      "api",
      method,
      ...(sessionID === undefined ? [] : ["--param", `sessionID=${sessionID}`]),
      ...(data === undefined ? [] : ["--data", JSON.stringify(data)]),
    ])
    if (!raw.trim() && cliSurface.some((item) => item.operation === method && item.empty)) return undefined
    return parseOutput(raw, method)
  }
  const usageReport = async (sessionID: string): Promise<{ status: "ok" } | { status: "unavailable"; message: string } | { status: "error"; message: string }> => {
    const result = await launch(cli, [
      "api",
      "session.usageReport",
      "--param",
      `sessionID=${sessionID}`,
      "--param",
      "group=model",
      "--param",
      "scope=session",
      "--param",
      "limit=1",
    ])
    if (result.code === 0) return { status: "ok" }
    let body: Record<string, unknown> | undefined
    try {
      const parsed: unknown = JSON.parse(result.text.trim())
      if (typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)) body = parsed as Record<string, unknown>
    } catch {
      body = undefined
    }
    if (body?._tag === "InvalidRequestError" && body.kind === "unavailable") {
      return { status: "unavailable", message: typeof body.message === "string" ? body.message : result.failure }
    }
    return { status: "error", message: `${result.failure}${typeof body?.message === "string" ? `: ${body.message}` : ""}` }
  }
  const meetingHistory = async () => {
    const result = await launch(cli, ["api", "meeting.list"])
    if (result.code === 0) return { exit: 0, meetings: decodeArray(decodeRecord)(JSON.parse(result.text)) }
    if (result.code !== 1 || !result.text.trim()) throw new Error(result.failure)
    const error = decodeRecord(JSON.parse(result.text))
    strict.equal(error._tag, "ServiceUnavailableError")
    strict.equal(error.message, "Enable Meeting with ycoding-runtime serve --meeting")
    return { exit: 1, unavailable: error.message }
  }
  const absent = async (id: string) => {
    const result = await launch(cli, ["api", "session.get", "--param", `sessionID=${id}`])
    if (result.code === 0) {
      strict.equal(decodeRecord(parseOutput(result.text, "session.get")).id, id)
      return false
    }
    if (result.code !== 1 || !result.text.trim()) throw new Error(result.failure)
    const error = decodeRecord(JSON.parse(result.text))
    if (error._tag === "SessionNotFoundError" && error.sessionID === id) return true
    throw new Error(`${result.failure}: expected SessionNotFoundError for the requested Session`)
  }
  const create = async (title: string, parentID?: string) => {
    const id = `ses_${randomBytes(16).toString("hex")}`
    const info = decodeRecord(
      await api("session.create", undefined, {
        id,
        title,
        ...(parentID === undefined ? { location: { directory: cwd } } : { parentID }),
      }),
    )
    strict.equal(info.id, id)
    strict.equal(info.parentID, parentID)
    strict.equal(info.title, title)
    strict.equal(decodeRecord(info.location).directory, cwd)
    return id
  }
  const cleanup: (() => Promise<void>)[] = []
  let removeLocation: (() => Promise<void>) | undefined
  const retire = async () => {
    const errors: unknown[] = []
    for (const stop of cleanup.reverse())
      await stop().catch((error: unknown) => {
        errors.push(error)
      })
    if (errors.length) throw new AggregateError(errors, `Private processes may remain; retained ${root}`)
    await removeLocation?.()
    await removeRoot()
  }
  let closing: Promise<void> | undefined
  const close = () => (closing ??= retire())
  const start = async () => {
    await mkdir(location, { mode: 0o700 })
    removeLocation = await privateRoot(location)
    await Promise.all(
      [
        cwd,
        profile,
        env.HOME,
        temp,
        env.XDG_CONFIG_HOME,
        env.XDG_CACHE_HOME,
        env.XDG_DATA_HOME,
        env.XDG_STATE_HOME,
      ].map(async (path) => {
        await mkdir(path, { mode: 0o700 })
        await owned(path)
        strict.equal(await realpath(path), path)
      }),
    )
    if (temp !== socketPath) {
      await symlink(temp, socketPath, "dir")
      cleanup.push(async () => {
        strict.equal(await realpath(socketPath), temp)
        await unlink(socketPath)
      })
    }
    const paths = await launch(runtime, ["--paths"])
    if (paths.code !== 0) throw new Error(paths.failure)
    const resolved = decodeRecord(JSON.parse(paths.text))
    strict.equal(resolved.namespace, "ycoding")
    for (const role of ["state", "data", "config", "cache"]) {
      const path = resolve(decodeString(resolved[role]))
      strict(path.startsWith(root + sep), `Non-private runtime ${role}`)
      await mkdir(path, { recursive: true, mode: 0o700 })
      await owned(path)
      strict.equal(await realpath(path), path, `Runtime ${role} leaves private storage`)
    }
    const name = decodeString(resolved.serviceFilename)
    strict.equal(name, "service.json")
    const registration = join(decodeString(resolved.state), name)
    strict.equal(await Bun.file(registration).exists(), false)
    const executable = await launch(runtime, ["--version"])
    strict.equal(executable.code, 0)
    const binaryVersion = executable.text.trim().match(/^ycoding-runtime (\S+)$/)?.[1]
    strict(binaryVersion && (await command(["--version"])).trim().split(/\s+/).includes(binaryVersion), "Mismatched executable pair")
    const peer = async (servicePort: number) => {
      await owned(registration, true)
      strict.equal(await realpath(registration), registration)
      const state = decodeRecord(await Bun.file(registration).json())
      strict(/^http:\/\/127\.0\.0\.1:\d+\/?$/.test(decodeString(state.url)), "Expected a private loopback service")
      strict.equal(new URL(decodeString(state.url)).port, String(servicePort), "Unexpected runtime endpoint")
      strict(Number.isSafeInteger(state.pid) && decodeNumber(state.pid) > 1)
      strict.equal(state.version, binaryVersion)
      strict(decodeString(state.id).length > 0)
      return decodeString(state.id)
    }
    const verifyService = async (port: number) => {
      const id = await peer(port)
      const health = decodeRecord(await api("health.get"))
      strict.equal(health.healthy, true)
      strict.equal(health.version, binaryVersion)
      strict.equal(health.sourceEpoch, id)
      strict.equal(await peer(port), id, "Service changed during health check")
      strict.equal(health.pid, decodeRecord(await Bun.file(registration).json()).pid)
      return id
    }
    const admin = randomBytes(48).toString("base64url")
    const relay = await createLocalWorker({
      name: "ycoding-phone",
      scratchRoot: root,
      publicDir: assets,
      vars: { ADMIN_API_KEY: admin },
    })
    Object.assign(relay.environment, { TMPDIR: env.TMPDIR, CF_SEND_TELEMETRY: "false", WRANGLER_SEND_METRICS: "false" })
    const vite = join(relay.root, "vite.config.ts")
    await writeFile(vite, fixtureConfig(await readFile(vite, "utf8"), relay.root))
    await migrateLocal(relay, resolve(import.meta.dir, "../../../infra/cloudflare/migrations"))
    const port = await reservePort()
    const origin = `http://127.0.0.1:${port}`
    const worker = await startLocalWorker(relay, port)
    cleanup.push(async () => {
      worker.kill("SIGTERM")
      const force = setTimeout(() => worker.kill("SIGKILL"), 10_000)
      await worker.exited.finally(() => clearTimeout(force))
    })
    const served = await fetch(origin + "/remote", { redirect: "error", signal: AbortSignal.timeout(20_000) })
    strict.equal(served.status, 200)
    strict.equal(worker.exitCode, null)
    strict.equal(
      await buildIdentity(await served.text()),
      build,
      "Local relay must serve the supplied production build",
    )
    const servicePort = await reservePort()
    strict(servicePort > 0 && servicePort !== port)
    await writeFile(join(decodeString(resolved.config), name), JSON.stringify({ hostname: "127.0.0.1", port: servicePort }), {
      mode: 0o600,
      flag: "wx",
    })
    let owner: string | undefined
    cleanup.push(async () => {
      if (!await Bun.file(registration).exists()) {
        strict(!owner, "Private runtime disappeared before shutdown")
        return
      }
      const registered = await peer(servicePort)
      if (owner) strict.equal(registered, owner, "Refusing to stop a replacement service")
      await command(["service", "stop"])
      strict.equal(await Bun.file(registration).exists(), false, "The private runtime is still registered")
    })
    await command(["service", "start"])
    owner = await verifyService(servicePort)
    const prepareMeetingCapture = async () => {
      const profile = "synthetic-capture"
      await writeFile(join(decodeString(resolved.config), "ycoding.json"), JSON.stringify({
        meeting: { enable: true, provider: "google", google: { profile } },
      }), { flag: "wx", mode: 0o600 })
      await command(["api", "integration.connect.key", "--param", "integrationID=google", "--data", JSON.stringify({
        label: profile, key: "synthetic-local-only",
      })])
    }
    const browser = await launchBrowser(chrome, 390, 844, {
      profile,
      env: {
        HOME: profile,
        CFFIXED_USER_HOME: profile,
        TMPDIR: env.TMPDIR,
        PATH: env.PATH,
        LANG: env.LANG,
      },
    })
    cleanup.push(() => browser.close())
    const [debugPort, debugPath] = (await readFile(join(profile, "DevToolsActivePort"), "utf8")).split("\n")
    strict(debugPort && /^\d+$/.test(debugPort) && Number(debugPort) > 0 && Number(debugPort) <= 65535)
    strict(debugPath && /^\/devtools\/browser\/[a-f0-9-]+$/.test(debugPath))
    const agent = await fetch(`http://127.0.0.1:${debugPort}/json/version`, { redirect: "error", signal: AbortSignal.timeout(5_000) })
    strict.equal(agent.status, 200)
    const running = decodeRecord(await agent.json())
    const endpoint = `ws://127.0.0.1:${debugPort}${debugPath}`
    strict.equal(running.webSocketDebuggerUrl, endpoint)
    const version = decodeString(running.Browser)
    const open = async (width = 390, height = 844): Promise<Page> => {
      const page = await browser.openPage()
      try {
        await page.onlyLocalOrigin(origin)
        await page.setMobileViewport(width, height)
        await page.setColorScheme("dark")
        return page
      } catch (cause) {
        await page.close()
        throw cause
      }
    }
    const signup = await open()
    strict.equal(worker.exitCode, null)
    strict.equal(await peer(servicePort), owner, "Private service changed before enrollment")
    const ticket = await invite(signup, origin, admin)
    const enrollmentID = decodeString(ticket.enrollmentID)
    await command(
      ["remote", "enroll", enrollmentID, "--relay", origin, "--name", "Local acceptance"],
      decodeString(ticket.code),
    )
    await command(["remote", "connect", "--relay", origin])
    const device = decodeRecord(decodeRecord(await api("remote.get")).device)
    const deviceID = decodeString(device.deviceID)
    strict(deviceID.length > 0)
    strict.equal(device.relayOrigin, origin)
    const verifyTelemetryOff = async (page: Page) => {
      strict.equal(await page.evaluate("location.origin"), origin)
      const settings = async () => decodeRecord(await api("telemetry.consent.get"))
      strict.deepEqual(await settings(), { noticeVersion: 1 })
      await idle(page)
      strict.equal(await page.evaluate(`document.querySelectorAll('.telemetry-consent').length`), 0)
      strict.equal(await page.evaluate(`document.body.innerText.includes('Help improve YCoding')`), false)
      strict.deepEqual(await settings(), { noticeVersion: 1 })
    }
    await settled(
      async () => {
        const devices = await signup.evaluate(
          `fetch('/api/devices?relay=5').then(r => r.json()).then(r => r.devices)`,
          decodeArray(decodeRecord),
        )
        return (
          devices.length === 1 &&
          devices[0]?.id === deviceID &&
          devices[0].status === "active" &&
          devices[0].online === true
        )
      },
      () => "Expected the enrolled device online in the authenticated browser",
    )
    await signup.close()
    const url = (sessionID?: string) =>
      sessionID === undefined
        ? `${origin}/remote`
        : `${origin}/remote/session?${new URLSearchParams({ session_id: sessionID, device_id: deviceID })}`
    const restart = async () => {
      const prior = await peer(servicePort)
      strict.equal(prior, owner)
      await command(["service", "restart"])
      owner = await verifyService(servicePort)
      strict.notEqual(owner, prior, "The runtime did not restart")
      await settled(
        async () => {
          const state = decodeRecord(await api("remote.get"))
          const current = decodeRecord(state.device)
          strict.equal(current.deviceID, deviceID)
          strict.equal(current.relayOrigin, origin)
          return state.state === "on"
        },
        () => "The same private device did not reconnect after restart",
      )
    }
    return {
      ...scopeChecks({ origin, deviceID, persist: relay.persist }),
      origin,
      deviceID,
      cli,
      cwd,
      root,
      binaryVersion,
      servicePort,
      workerPID: worker.pid,
      serviceEpoch: () => owner,
      debugPort,
      endpoint,
      version,
      env,
      browser,
      open,
      url,
      api,
      usageReport,
      verifyTelemetryOff,
      create,
      absent,
      meetingHistory,
      prepareMeetingCapture,
      restart,
      close,
      build,
    }
  }
  return start().catch(async (error: unknown) => {
    await close().catch((failure: unknown) => {
      throw new AggregateError([error, failure], "Connected startup and cleanup failed")
    })
    throw error
  })
}
