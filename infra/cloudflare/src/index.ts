/**
 * Worker entry for `ycoding-cloud`.
 *
 * Surface:
 * - `GET /health` liveness probe.
 * - `/api/auth/*`, `/api/me`, `/api/devices/*` authentication and device metadata.
 * - `/ws/v4/agent` (JSON) and `/moq/v5/agent` (MoQ draft-16 over QMux WebSocket) bearer-authenticated local agent sockets.
 * - `/ws/v4/client` (JSON) and `/moq/v5/client` (MoQ draft-16 over QMux WebSocket) same-origin browser session sockets.
 * - `/api/remote/devices/*` authenticated Session content streams.
 * - everything else is served from the asset binding (landing, docs, changelog,
 *   and the `/remote/*` SPA owned by the web lane).
 *
 * There is no unauthenticated relay path. Sign-in is restricted to the
 * server-side `GOOGLE_ALLOWED_EMAILS` allowlist and fails closed when unset.
 */

import { parseAllowedEmails } from "./auth/allowlist"
import { googleEndpoints } from "./auth/google"
import { createD1AuthStore } from "./auth/d1-store"
import { createAuthService } from "./auth/service"
import type { WorkerEnv } from "./env"
import { DeviceRelay } from "./relay/durable-object"
import { PreviewDirectory } from "./preview/directory"
import { boundedCleanupInterval, createRouter } from "./router"
import { createD1PushStore } from "./push/d1-store"
import { createD1InviteStore } from "./invite/d1-store"
import { createInviteService } from "./invite/service"

export { DeviceRelay, PreviewDirectory }

let router: ((request: Request) => Promise<Response>) | undefined

export default {
  fetch(request: Request, env: WorkerEnv): Promise<Response> {
    router ??= createRouter({
      service: createAuthService(createD1AuthStore(env.DB)),
      relay: env.DEVICE_RELAY,
      endpoints: googleEndpoints(env),
      allowedEmails: parseAllowedEmails(env),
      adminKey: env.ADMIN_API_KEY,
      invite: createInviteService(createD1InviteStore(env.DB)),
      ...(env.CLEANUP_INTERVAL_MS === undefined ? {} : { cleanupEveryMs: boundedCleanupInterval(env.CLEANUP_INTERVAL_MS) }),
      // Bind to a local: workerd rejects calling the global fetch as a member reference.
      fetch: (input, init) => globalThis.fetch(input, init),
      push: { store: createD1PushStore(env.DB), publicKey: env.VAPID_PUBLIC_KEY,
        privateKey: env.VAPID_PRIVATE_KEY, subject: env.VAPID_SUBJECT },
      ...(env.ASSETS === undefined ? {} : { assets: env.ASSETS }),
    })
    return router(request)
  },

  /** Scheduled sweep of expired authentication metadata (no session content). */
  async scheduled(_controller: ScheduledController, env: WorkerEnv): Promise<void> {
    await createAuthService(createD1AuthStore(env.DB)).cleanup()
  },
}
