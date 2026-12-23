import { createAuthService } from "../../src/auth/service"
import { createRouter } from "../../src/router"
import { createMemoryAuthStore } from "../support/memory-store"
import { testEndpoints } from "../support/google"

const publicKey = { kty: "EC", crv: "P-256", x: "A".repeat(43), y: "A".repeat(43) } as const
const store = createMemoryAuthStore()
const service = createAuthService(store)
const browser = await service.signIn({ provider: "google", subject: "native-relay-owner" })
for (const [id, name] of [["dev_online", "studio.local"], ["dev_offline", "laptop.local"], ["dev_revoked", "old.local"]] as const)
  await store.insertDevice({ id, userID: browser.userID, name, publicKey, createdAt: Date.now() })
await service.revokeDevice({ deviceID: "dev_revoked", userID: browser.userID })
const router = createRouter({
  service,
  endpoints: testEndpoints(),
  allowedEmails: new Set(),
  rateLimit: () => true,
  fetch: Object.assign(async () => { throw new Error("Unexpected outbound request") }, { preconnect: () => {} }),
  relay: { getByName: (name) => ({ fetch: async () => Response.json({ online: name.endsWith(":dev_online") }) }) },
})
const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: router })
console.log(JSON.stringify({ origin: `http://127.0.0.1:${server.port}`, cookie: `yc_session=${browser.token}`, account: browser.userID }))
process.stdin.on("end", () => process.exit(0))
process.stdin.resume()
