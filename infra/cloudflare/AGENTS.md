# Cloudflare Worker guide

`infra/cloudflare` is the `ycoding-cloud` Worker: Google sign-in, native app sign-in, device enrollment, Web Push, invites, the `DeviceRelay` Durable Object that routes frames between a runtime's connector and its owner's browser, the `PreviewDirectory` Durable Object, and the static asset layer for `apps/web/dist`. It must never become a place that holds Session content, runs a tool, reads a repository or chooses a Location.

## Owns

- Authentication, browser sessions, device credentials, ownership checks and the trusted relay headers.
- Relay state machines for the v4 JSON sockets (`/ws/v4/*`) and the v5 MoQ-over-QMux sockets (`/moq/v5/*`).
- D1 migrations, `cloudflare.config.ts` and `preview/cloudflare.config.ts`, the Vite configs that build them, and the generated `.cloudflare/types/index.d.ts` (`cf workers types`, gitignored).

It does not own the wire types or parsers (`apps/shared/src/remote`, `apps/shared/src/protocol/v5`), the connector that dials in (`apps/runtime/src/connector`), or the public site content (`apps/web`). Operating the deployment is specified in [`docs/remote-deployment.md`](../../docs/remote-deployment.md); transport is in [`specs/moq-transport.md`](../../specs/moq-transport.md); app preview is in [`specs/local-http-apps.md`](../../specs/local-http-apps.md).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/index.ts` | Worker entry: builds the router once, exports `DeviceRelay` and `PreviewDirectory`, runs the cron cleanup sweep. |
| `src/d1-cost.ts` | Fixed-name D1 operation accounting from result metadata, aggregated outside D1 |
| `src/router.ts`, `src/http.ts` | Routes, origin and CSRF guards, rate limits, security headers, bounded bodies. |
| `src/env.ts` | The `WorkerEnv` bindings and secrets the code reads. |
| `src/auth/` | Google OIDC, JWKS, allowlist, crypto, auth service and its D1 store. |
| `src/relay/core.ts`, `src/relay/binary-core.ts` | Transport-free state machines for v4 and v5. No Cloudflare imports. |
| `src/relay/voice-tracks.ts` | Authenticated, ephemeral one-to-one v5 voice pairs. |
| `src/relay/durable-object.ts`, `binary-adapter.ts`, `moq-attachment-wire.ts` | `DeviceRelay` adapter: sockets, storage, MoQ carrier. |
| `src/relay/notice-store.ts`, `quota-claims.ts`, `read-admission.ts`, `mcp-events.ts`, `preview.ts` | Notification rows, quota-pace claims, read admission, MCP authorization types, preview relay. |
| `src/push/`, `src/invite/` | Web Push (VAPID) and one-use invites with D1 stores. |
| `src/preview/` | The separate `ycoding-preview` Worker and its directory Durable Object. |
| `cloudflare.config.ts`, `vite.config.ts` | The `ycoding-cloud` Worker configuration read by `cf`, and its Vite build through `@cloudflare/vite-plugin` (`publicDir` is `apps/web/dist`). |
| `preview/` | The separate `ycoding-preview` Worker project: its own `cloudflare.config.ts`, Vite config and manifest. |
| `migrations/` | Ordered D1 SQL, `0001_auth.sql` onward. |
| `test/` | Unit tests (`*.test.ts`), `support/` doubles, `integration/` harnesses, `smoke.ts`. |

## Rules

- Forward frames; never interpret them. The relay stores no message text, tool output or transcript. D1 and Durable Object storage hold only the metadata [Stored metadata and retention](../../docs/remote-deployment.md#stored-metadata-and-retention) lists. A new column or key that could carry Session content is a defect.
- Check authenticated user and device ownership before any forward. No route accepts a URL, path or method from a client for proxying. A remote request never names a Location.
- Prune a live track only if it still owns its name after asynchronous authorization. Subgroup 0 retains the reliable queue and stall limits. A browser that cannot immediately accept a delta gets a reset for that subgroup only. Remember up to 16 reset subgroup IDs per browser track across hibernation; at capacity, skip deltas until a recorded subgroup ends.
- Mirror `voice/v1/<clientEpoch>/out` and its reverse `in` only between the original Ready tracks-mode peers. Never fan out, translate to RPC, or issue event receipts. Bound pending authorization to eight packets per direction and end the pair on carrier backpressure. Voice pairs keep the relay awake; never include packets in attachments, snapshots, diagnostics or storage. Run `bun test --cwd infra/cloudflare ./test/relay-voice.test.ts` for negotiation, ownership, bounds, faults and wake behavior.
- Keep `core.ts` and `binary-core.ts` free of Cloudflare imports so role separation, ownership, limits and revocation stay testable without a Worker. Put sockets and storage in the adapters.
- Sign-in fails closed: a missing or empty `GOOGLE_ALLOWED_EMAILS` denies everyone. `/api/admin/*` answers `404` unless `ADMIN_API_KEY` is set and at least 32 characters. Never log or return secrets, tickets, cookies or the allowlist.
- Every `/ws`, `/moq`, `/api`, `/health`, `/remote`, `/docs`, `/changelog` and `/` request reaches the Worker through `assets.run_worker_first`. Add a Worker route to `worker.assets.runWorkerFirst` in `cloudflare.config.ts` in the same change, or the asset layer masks it; `test/config.test.ts` pins the list.
- `.cloudflare/types/index.d.ts` is generated by `cf workers types`. Never edit it; run `bun run generate:cloudflare-types` after changing bindings, vars or `exports`.
- Migrations are append-only and numbered. Never edit an applied file. Production `cf d1 migrations apply`, restores need explicit approval, and the release workflow does not apply migrations; follow the [ordered change procedure](../../docs/remote-deployment.md#ordered-change-procedure). Document which Worker version needs which migration in `docs/remote-deployment.md`.
- Imports from `apps/shared` use relative paths (`../../../../apps/shared/src/remote/index`); the Worker has no package dependency on it. Changing a wire shape is a public-contract change under the root rules.
- Run no tests or scripts against the deployed origin without authorization. `test/smoke.ts <origin>` is read-only and credential-free but still targets a live system.
- TypeScript style: [root `AGENTS.md`](../../AGENTS.md#style).

## Changing it

1. Add the failing case first in the closest `test/<area>.test.ts` (`relay-core`, `relay-authority`, `relay-moq`, `router`, `auth-service`, `push-*`, `preview-*`). Use `test/support/` doubles (`d1-sqlite.ts` runs real migrations on in-memory SQLite) and fake only Cloudflare and Google boundaries.
2. A schema change adds `migrations/NNNN_name.sql`, extends a migration test (for example `push-migration.test.ts`) and updates the store that reads it.
3. A binding, route, var or Durable Object change edits `cloudflare.config.ts` (and `preview/cloudflare.config.ts` when the preview Worker is affected), then regenerates types and updates `test/config.test.ts`.
4. Update `docs/remote-deployment.md` for deployment inputs, secrets, stored metadata or procedures, and `docs/architecture.md#remote-transport` for routing changes.

## Browser recovery

From the repository root, run `YCODING_WEB_CHROME="$browser" bun infra/cloudflare/test/integration/browser-recovery.ts 100` with an absolute Chrome or Chromium 152+ executable and a private temporary directory in `TMPDIR`. The driver creates a fresh profile, requires `--use-mock-keychain` and `--password-store=basic`, and keeps the renderer sandbox enabled. If Chrome cannot initialize its sandbox, stop that check. Never use a personal profile. Keep this local-only integration out of CI.

The driver uses local D1, the Worker, a synthetic MoQ agent and a loopback WebSocket fault proxy. It interrupts an unanswered mutation, checks that the browser does not replay it and verifies a fresh read, snapshot watermark and two ordered live events after each reconnection. It prints one JSON sample per cycle. Read and first-live times start when the proxy admits new connections again; detection, time to the successful dial, handshake and Ping RTT are separate. `bun infra/cloudflare/test/integration/browser-recovery.ts 3 --bun` checks the three fault modes without launching Chrome. It does not count as browser or native-runtime evidence.

## Checks

```sh
bun test --cwd infra/cloudflare ./test/<file>.test.ts            # named files only
bun run typecheck:cloudflare   # generated types are current, then tsc
bun run build:cloudflare       # cf deploy --dry-run for both Workers; run bun run build:web first
bun run lint
```

CI runs `mcp-boundary`, `relay-core`, `auth-service`, `push-coordination-filter`, `device-alias`, `relay-authority`, `relay-handoff`, `relay-http`, `relay-mcp`, `relay-resync`, `relay-moq`, `relay-request-budget`, selected `router` cases, `typecheck:cloudflare` and `build:cloudflare` ([`test.yml`](../../.github/workflows/test.yml)). `bun run test:cloudflare` runs `test/*.test.ts` only; files under `test/integration/` are local harnesses that start the Worker through `test/support/local-worker.ts` (`cf dev` over a scratch Vite project with local D1 and Durable Objects). Those that import `packages/` sources (`versioned-relay*`, `rust-runtime.ts`, `real-flow.ts`, `moq-attachment.integration.test.ts`) do not run from this checkout.
