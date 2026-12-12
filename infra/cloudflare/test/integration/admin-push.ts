import type { Subprocess } from "bun"
import { rm } from "node:fs/promises"
import { join } from "node:path"
import { generateVapidKeys } from "../../script/vapid-keys"
import { base64UrlEncode, sha256Hex } from "../../src/auth/crypto"
import { deriveWebPushKeys } from "../../src/push/crypto"
import { createLocalWorker, migrateLocal, queryLocal, reservePort, startLocalWorker, type LocalWorker } from "../support/local-worker"

const root = new URL("../../../../", import.meta.url).pathname
const port = await reservePort()
const origin = `http://127.0.0.1:${port}`
const adminKey = "A".repeat(48)
const accountID = "usr_admin_local_owner"
const otherAccountID = "usr_admin_local_other"
const cookieToken = "admin-push-local-cookie"
const sessionFor = (outcome: string) => outcome === "accepted" ? cookieToken : `${cookieToken}-${outcome}`
const endpoint = (outcome: string) => `https://fcm.googleapis.com/fcm/send/admin-local-${outcome}`
let worker: Subprocess | undefined
let local: LocalWorker | undefined
let pushStub: { port: number | undefined; stop: (closeActive?: boolean) => unknown } | undefined

try {
  const vapid = await generateVapidKeys()
  const receiver = await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, true, ["deriveBits"])
  const receiverBytes = new Uint8Array(await crypto.subtle.exportKey("raw", receiver.publicKey))
  const auth = crypto.getRandomValues(new Uint8Array(16))
  const requests: { path: string; method: string; encoding: string | null; body: Uint8Array }[] = []
  pushStub = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: async (request) => {
    const path = new URL(request.url).pathname
    requests.push({ path, method: request.method, encoding: request.headers.get("content-encoding"), body: new Uint8Array(await request.arrayBuffer()) })
    return new Response(null, { status: path === "/push/rejected" ? 403 : path === "/push/expired" ? 410 : 201 })
  } })
  local = await createLocalWorker({
    name: "ycoding-admin-push-local",
    entrypoint: join(root, "infra/cloudflare/test/integration/push-stub-worker.ts"),
    define: { PUSH_STUB_PORT: pushStub.port ?? 0 },
    vars: { ADMIN_API_KEY: adminKey, VAPID_PUBLIC_KEY: vapid.VAPID_PUBLIC_KEY, VAPID_PRIVATE_KEY: vapid.VAPID_PRIVATE_KEY, VAPID_SUBJECT: "mailto:local-test@example.invalid" },
  })
  await migrateLocal(local, join(root, "infra/cloudflare/migrations"))
  const now = Date.now()
  await queryLocal(local, [
    `INSERT INTO "user" (id, created_at) VALUES ('${accountID}', ${now}), ('${otherAccountID}', ${now});`,
    `INSERT INTO browser_session (id, user_id, created_at, expires_at) VALUES ('${await sha256Hex(cookieToken)}', '${accountID}', ${now}, ${now + 600_000});`,
    ...await Promise.all(["rejected", "expired", "unreachable"].map(async (outcome) =>
      `INSERT INTO browser_session (id, user_id, created_at, expires_at) VALUES ('${await sha256Hex(sessionFor(outcome))}', '${accountID}', ${now}, ${now + 600_000});`)),
    ...await Promise.all(["accepted", "rejected", "expired", "unreachable"].map(async (outcome) =>
      `INSERT INTO push_subscription (endpoint, account_id, browser_session_id, p256dh, auth, created_at) VALUES ('${endpoint(outcome)}', '${accountID}', '${await sha256Hex(sessionFor(outcome))}', '${base64UrlEncode(receiverBytes)}', '${base64UrlEncode(auth)}', ${now});`)),
  ].join("\n"))
  const occupied = await fetch(`${origin}/health`).then(() => true, () => false)
  expect(!occupied, "Chosen port already serves another process")
  worker = await startLocalWorker(local, port)
  const call = (body: unknown, options: { bearer?: string; cookie?: boolean; path?: string; method?: string } = { bearer: adminKey }) =>
    fetch(`${origin}${options.path ?? "/api/admin/push/test"}`, { method: options.method ?? "POST",
      headers: { "content-type": "application/json", ...(options.bearer === undefined ? {} : { authorization: `Bearer ${options.bearer}` }),
        ...(options.cookie ? { cookie: `yc_session=${cookieToken}`, origin } : {}) }, body: JSON.stringify(body) })
  const target = { accountID, endpoint: endpoint("accepted") }
  expect((await fetch(`${origin}/api/me`, { headers: { cookie: `yc_session=${cookieToken}` } })).status === 200, "Fixture cookie is not authenticated")
  for (const options of [{}, { cookie: true }, { bearer: "wrong-admin-key" }])
    expect((await call(target, options)).status === 401, "Admin push accepted missing or invalid Bearer authentication")
  expect((await call(target, { bearer: adminKey, path: "/api/push/test", cookie: true })).status === 404, "Removed cookie endpoint remains reachable")
  expect((await call({ ...target, accountID: otherAccountID })).status === 404, "Another account can target the registered endpoint")
  expect((await call({ ...target, keys: { auth: "forbidden" } })).status === 400, "Admin endpoint accepted caller-supplied keys")
  expect((await call({ ...target, endpoint: "https://example.invalid/collector" })).status === 400, "Admin endpoint accepted an arbitrary destination")
  expect(requests.length === 0, "A denied request reached the push stand-in")

  for (const outcome of ["accepted", "rejected", "expired", "unreachable"] as const) {
    const before = requests.length
    const response = await call({ accountID, endpoint: endpoint(outcome) })
    expect(response.status === 200, `${outcome} returned API status ${response.status}`)
    const expected = { outcome, ...(outcome === "unreachable" ? {} : { status: outcome === "accepted" ? 201 : outcome === "rejected" ? 403 : 410 }) }
    expect(JSON.stringify(await response.json()) === JSON.stringify(expected), `${outcome} returned a dishonest delivery outcome`)
    expect(requests.length === before + (outcome === "unreachable" ? 0 : 1), `${outcome} sent to more than the claimed subscription`)
    if (outcome === "expired") {
      expect((await call({ accountID, endpoint: endpoint(outcome) })).status === 404, "Expired subscription remains registered")
      continue
    }
    expect((await call({ accountID, endpoint: endpoint(outcome) })).status === 429, `${outcome} did not retain the per-subscription rate claim`)
    expect(requests.length === before + (outcome === "unreachable" ? 0 : 1), "Rate-limited request delivered another push")
  }
  expect(requests.map((request) => request.path).join(",") === "/push/accepted,/push/rejected,/push/expired", "Push target routing changed")
  const sent = requests[0]
  expect(sent.method === "POST" && sent.encoding === "aes128gcm", "Registered target did not receive an encrypted Web Push POST")
  const sender = sent.body.slice(21, 86)
  const publicSender = await crypto.subtle.importKey("raw", sender, { name: "ECDH", namedCurve: "P-256" }, false, [])
  const shared = new Uint8Array(await crypto.subtle.deriveBits({ name: "ECDH", public: publicSender }, receiver.privateKey, 256))
  const keys = await deriveWebPushKeys(shared, auth, receiverBytes, sender, sent.body.slice(0, 16))
  const key = await crypto.subtle.importKey("raw", keys.cek, "AES-GCM", false, ["decrypt"])
  const clear = new Uint8Array(await crypto.subtle.decrypt({ name: "AES-GCM", iv: keys.nonce }, key, sent.body.slice(86)))
  expect(new TextDecoder().decode(clear.slice(0, -1)) === '{"category":"test"}', "Test push carried caller-controlled payload")
  console.log("PASS: local workerd+D1 admin push authentication, exact ownership, old-route removal, validation, rate claims, encrypted test payload, and accepted/rejected/expired/unreachable outcomes; 3 local push POSTs, no real delivery")
} finally {
  worker?.kill()
  if (worker) await worker.exited
  pushStub?.stop(true)
  if (local) await rm(local.root, { recursive: true, force: true })
}

function expect(condition: boolean, message: string) {
  if (!condition) throw new Error(message)
}
