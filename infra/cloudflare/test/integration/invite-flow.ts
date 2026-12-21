import type { Subprocess } from "bun"
import { rm } from "node:fs/promises"
import { join } from "node:path"
import { PeerRole } from "../../../../apps/shared/src/protocol/v5"
import { createLocalWorker, migrateLocal, reservePort, startLocalWorker, type LocalWorker } from "../support/local-worker"
import { MoqPeer } from "./moq-peer"

const root = new URL("../../../../", import.meta.url).pathname
const port = await reservePort()
const origin = `http://127.0.0.1:${port}`
const adminKey = "A".repeat(48)
let worker: Subprocess | undefined
let local: LocalWorker | undefined
let silentV4: V4Client | undefined
let targetV4: V4Client | undefined
let targetV5: MoqPeer | undefined
let unrelatedV4: V4Client | undefined
let unrelatedV5: MoqPeer | undefined

try {
  local = await createLocalWorker({ name: "ycoding-invite-local", vars: { ADMIN_API_KEY: adminKey } })
  await migrateLocal(local, join(root, "infra/cloudflare/migrations"))
  worker = await startLocalWorker(local, port)
  const invitePage = await fetch(`${origin}/remote/invite`)
  if (invitePage.status !== 200 || !invitePage.headers.get("content-type")?.includes("text/html") ||
    !(await invitePage.text()).includes('id="app"')) throw new Error("Worker did not serve the invite SPA route")

  const admin = (method: string, path: string, body?: unknown) => fetch(`${origin}${path}`, { method,
    headers: { authorization: `Bearer ${adminKey}`, ...(body === undefined ? {} : { "content-type": "application/json" }) },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }) })
  const signed = (method: string, path: string, cookie?: string, body?: unknown) => fetch(`${origin}${path}`, { method,
    headers: { ...(cookie ? { cookie } : {}), ...(body === undefined ? {} : { origin, "content-type": "application/json" }) },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }) })

  const provisionInvited = async (label: string) => {
    const created = await admin("POST", "/api/admin/invites", { label })
    if (created.status !== 201) throw new Error(`Admin creation returned ${created.status}`)
    const invite: unknown = await created.json()
    if (!isRecord(invite) || typeof invite.id !== "string" || typeof invite.url !== "string") throw new Error("Invite response incomplete")
    const token = invite.url.split("#")[1]
    if (!token || new URL(invite.url).pathname !== "/remote/invite")
      throw new Error(`Invite did not use a fragment (${new URL(invite.url).origin}, ${new URL(invite.url).pathname})`)

    const accepted = await signed("POST", "/api/auth/invite", undefined, { token })
    if (accepted.status !== 201) throw new Error(`Invite redemption returned ${accepted.status}`)
    const firstCookie = cookie(accepted)
    const redeemed: unknown = await accepted.json()
    if (!isRecord(redeemed) || typeof redeemed.accessKey !== "string") throw new Error("Access key missing")
    const second = await signed("POST", "/api/auth/key", undefined, { accessKey: redeemed.accessKey })
    if (second.status !== 204) throw new Error(`Access key sign-in returned ${second.status}`)
    const secondCookie = cookie(second)
    for (const browserCookie of [firstCookie, secondCookie])
      if ((await signed("GET", "/api/me", browserCookie)).status !== 200) throw new Error("Invited browser could not read its account")

    const enrollmentResponse = await signed("POST", "/api/devices/enrollments", firstCookie, {})
    if (enrollmentResponse.status !== 200) throw new Error(`Enrollment returned ${enrollmentResponse.status}`)
    const enrollment: unknown = await enrollmentResponse.json()
    if (!isRecord(enrollment) || typeof enrollment.enrollmentID !== "string" || typeof enrollment.code !== "string") throw new Error("Enrollment incomplete")
    const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"])
    const jwk = await crypto.subtle.exportKey("jwk", pair.publicKey)
    const enrolled = await signed("POST", "/api/devices/enroll", undefined, { enrollmentID: enrollment.enrollmentID,
      code: enrollment.code, name: label, publicKey: { kty: "EC", crv: "P-256", x: jwk.x, y: jwk.y } })
    if (enrolled.status !== 200) throw new Error(`Device enrollment returned ${enrolled.status}`)
    const device: unknown = await enrolled.json()
    if (!isRecord(device) || typeof device.deviceID !== "string") throw new Error("Device ID missing")
    return { inviteID: invite.id, accessKey: redeemed.accessKey, firstCookie, secondCookie, deviceID: device.deviceID }
  }

  const failures: string[] = []

  // Required check 1 (original scenario): silent v4 socket with zero client frames must close within 10s.
  try {
    const silent = await provisionInvited("Silent v4 invite")
    silentV4 = await openV4Client(`ws://127.0.0.1:${port}/ws/v4/client?device=${silent.deviceID}`, { cookie: silent.firstCookie, origin })
    const deleted = await admin("DELETE", `/api/admin/invites/${silent.inviteID}`)
    if (deleted.status !== 204) throw new Error(`Admin deletion returned ${deleted.status}`)
    const closeCode = await within(silentV4.closed, 10_000, `Silent v4 client socket stayed open (readyState=${silentV4.socket.readyState})`)
    if (closeCode !== 4401 && closeCode !== 4403) throw new Error(`Unexpected silent v4 close code ${closeCode}`)
    for (const browserCookie of [silent.firstCookie, silent.secondCookie])
      if ((await signed("GET", "/api/me", browserCookie)).status !== 401) throw new Error("Deleted silent invite still authorized a browser")
    if ((await signed("POST", "/api/auth/key", undefined, { accessKey: silent.accessKey })).status !== 401)
      throw new Error("Deleted silent invite still authorized its key")
    console.log(`Check 1 passed (silent v4 no-client-frame <=10s): closed ${closeCode}`)
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error)
    console.error(`Check 1 failed (silent v4 no-client-frame <=10s): ${message}`)
    failures.push(`silent-v4-10s: ${message}`)
  }

  // Additional check 2: active v4 heartbeat + v5 MoqPeer target close with live unrelated-client exclusion.
  try {
    const target = await provisionInvited("Local invite")
    const unrelated = await provisionInvited("Unrelated invite")

    targetV4 = await openV4Client(`ws://127.0.0.1:${port}/ws/v4/client?device=${target.deviceID}`, { cookie: target.firstCookie, origin })
    await targetV4.ping()
    targetV5 = new MoqPeer(`ws://127.0.0.1:${port}/moq/v5/client?device=${target.deviceID}`, { cookie: target.secondCookie, origin }, PeerRole.REMOTE_CLIENT)
    await within(targetV5.ready, 10_000, "Target v5 client did not become ready")

    unrelatedV4 = await openV4Client(`ws://127.0.0.1:${port}/ws/v4/client?device=${unrelated.deviceID}`, { cookie: unrelated.firstCookie, origin })
    await unrelatedV4.ping()
    unrelatedV5 = new MoqPeer(`ws://127.0.0.1:${port}/moq/v5/client?device=${unrelated.deviceID}`, { cookie: unrelated.secondCookie, origin }, PeerRole.REMOTE_CLIENT)
    await within(unrelatedV5.ready, 10_000, "Unrelated v5 client did not become ready")

    const deleted = await admin("DELETE", `/api/admin/invites/${target.inviteID}`)
    if (deleted.status !== 204) throw new Error(`Admin deletion returned ${deleted.status}`)

    const v4CloseCode = await within(targetV4.closed, 10_000, `Target v4 heartbeat client socket stayed open (readyState=${targetV4.socket.readyState})`)
    if (v4CloseCode !== 4401) throw new Error(`Unexpected target v4 close code ${v4CloseCode}`)
    const v5Close = await within(targetV5.closed, 10_000, `Target v5 client socket stayed open (readyState=${targetV5.socket.readyState})`)
    if (v5Close.code !== 4403 || !targetV5.moqCloses.some((entry) => entry.code === 4403))
      throw new Error(`Unexpected target v5 close (${v5Close.code}, moq=${JSON.stringify(targetV5.moqCloses)})`)

    for (const browserCookie of [target.firstCookie, target.secondCookie])
      if ((await signed("GET", "/api/me", browserCookie)).status !== 401) throw new Error("Deleted invite still authorized a browser")
    if ((await signed("POST", "/api/auth/key", undefined, { accessKey: target.accessKey })).status !== 401)
      throw new Error("Deleted invite still authorized its key")

    if (unrelatedV4.socket.readyState !== WebSocket.OPEN) throw new Error(`Unrelated v4 socket closed (readyState=${unrelatedV4.socket.readyState})`)
    await unrelatedV4.ping()
    if (unrelatedV5.socket.readyState !== WebSocket.OPEN || unrelatedV5.connection.state !== "established" || unrelatedV5.moqCloses.length > 0)
      throw new Error(`Unrelated v5 client did not stay established (readyState=${unrelatedV5.socket.readyState}, state=${unrelatedV5.connection.state})`)
    if ((await signed("GET", "/api/me", unrelated.firstCookie)).status !== 200) throw new Error("Unrelated invite browser lost access")
    if ((await signed("POST", "/api/auth/key", undefined, { accessKey: unrelated.accessKey })).status !== 204)
      throw new Error("Unrelated invite key lost access")
    console.log("Check 2 passed (active v4 heartbeat + v5 MoqPeer + unrelated-client exclusion)")
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error)
    console.error(`Check 2 failed (active v4 heartbeat + v5 MoqPeer + unrelated-client exclusion): ${message}`)
    failures.push(`active-v4-v5-exclusion: ${message}`)
  }

  if (failures.length > 0) throw new Error(failures.join("; "))
  console.log("Local workerd invite flow passed: silent v4, heartbeat v4, v5 MoqPeer, and unrelated invite isolation")
} finally {
  silentV4?.socket.close()
  targetV4?.socket.close()
  targetV5?.stop()
  unrelatedV4?.socket.close()
  unrelatedV5?.stop()
  worker?.kill()
  if (worker) await worker.exited
  if (local) await rm(local.root, { recursive: true, force: true })
}

type V4Client = {
  readonly socket: WebSocket
  readonly closed: Promise<number>
  readonly ping: () => Promise<void>
}

async function openV4Client(url: string, headers: Record<string, string>): Promise<V4Client> {
  const socket = new WebSocket(url, { headers })
  const closed = new Promise<number>((resolve) => socket.addEventListener("close", (event) => resolve(event.code), { once: true }))
  const pongWaiters: (() => void)[] = []
  socket.addEventListener("message", (event) => {
    if (String(event.data) !== '{"type":"pong"}') return
    const waiter = pongWaiters.shift()
    if (waiter) waiter()
  })
  await within(new Promise<void>((resolve, reject) => {
    socket.addEventListener("open", () => resolve(), { once: true })
    socket.addEventListener("error", () => reject(new Error("Client socket failed to open")), { once: true })
  }), 10_000, "Client socket did not open")
  const ping = () => within(new Promise<void>((resolve, reject) => {
    pongWaiters.push(resolve)
    socket.addEventListener("close", () => reject(new Error("Client socket closed before pong")), { once: true })
    socket.send('{"type":"ping"}')
  }), 5_000, "Client socket did not answer heartbeat")
  return { socket, closed, ping }
}

function within<T>(promise: Promise<T>, ms: number, message: string): Promise<T> {
  return Promise.race([promise, Bun.sleep(ms).then(() => { throw new Error(message) })])
}

function cookie(response: Response): string {
  const value = response.headers.get("set-cookie")?.split(";")[0]
  if (!value || !value.startsWith("yc_session=")) throw new Error("Browser session cookie missing")
  return value
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}
