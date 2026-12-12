# Preview wire boundary

The generic Preview extension connects an authenticated agent, the relay, `PreviewDirectory`, and the isolated preview Worker. Its frame parsers and limits live in [`apps/shared/src/remote/preview.ts`](../apps/shared/src/remote/preview.ts) and [`apps/shared/src/remote/app-preview.ts`](../apps/shared/src/remote/app-preview.ts); no separate frame contract document exists, and no component in this workspace produces these frames.

## Authority and lifecycle

Only an enrolled agent connection can advertise `preview.state`; the relay routes preview control frames only for the `agent` role ([`durable-object.ts`](../infra/cloudflare/src/relay/durable-object.ts)), so browser relay frames cannot carry preview controls. The relay enables that capability only when the advertised exact HTTPS origins equal its configured `PREVIEW_ORIGINS` set ([`relay/preview.ts`](../infra/cloudflare/src/relay/preview.ts)). Owner and device identity come from the authenticated connection, not frame input.

`preview.allocate` permanently binds a never-used configured origin to one owner, device, and registration digest. `preview.lease` associates that live binding with a one-use ticket digest, lease tag, and expiry. Expiry, revocation, agent close or replacement, and device revocation never free an origin for another registration ([`directory-store.ts`](../infra/cloudflare/src/preview/directory-store.ts)). A lease lives at most 900 seconds and a registration at most one hour; a device holds at most 64 live leases.

The Worker redeems a bootstrap ticket on its bound origin, requires the agent's `303` redirect into `/_r/<lease tag>/`, and binds the returned `__Host-ycoding-preview` cookie digest to that lease ([`preview/worker.ts`](../infra/cloudflare/src/preview/worker.ts)). Later requests require that prefix and exactly one cookie bound to its origin and lease. Invalid, expired, or mismatched credentials fail before device contact; the Worker checks them against directory records only.

Only bounded GET and HEAD requests cross `preview.http`; bodies, upgrades, arbitrary URLs, and unlisted headers are rejected. The request path is at most 4096 bytes, request headers come from a fixed allowlist, and a response body is at most 1,048,576 bytes of base64. The Worker forwards only the allowed response headers. A valid lease is routing authority, not a generic local-network proxy or evidence that an upstream application rendered.

## Functional limits

No `preview.state`, `preview.allocate`, `preview.lease`, or `preview.http` producer exists in the runtime, the TUI, the Desktop app, or the browser client: the frame names appear only in `apps/shared/src/remote/preview.ts` and its consumers in `infra/cloudflare`. The runtime stores only the connection on/off choice in `remote.json` (`apps/runtime/src/connector/lifecycle.rs`), and the browser client offers no local-app preview surface. No current command publishes a local service through this wire boundary; deploying the Workers alone does not supply one.

The wire types, lease directory, relay, and preview Worker do not establish an end-to-end application integration or external host interoperability. The device-side gateway `RemoteAppPreview.create` in `app-preview.ts` has one caller, a synthetic device in `infra/cloudflare/test/preview-worker.test.ts`. WebSocket/SSE application tunnels, cookie-based upstream login, and arbitrary local-port exposure are not provided by this boundary.

## Deployment prerequisites

Both checked-in Cloudflare configurations (`infra/cloudflare/cloudflare.config.ts` and `infra/cloudflare/preview/cloudflare.config.ts`) leave `PREVIEW_ORIGINS` empty. The preview Worker has no checked-in host routes, and the release workflow deploys it only when `YCODING_APP_PREVIEW_DEPLOY` is `true` (`.github/workflows/release.yml`). Infrastructure configuration requires approval of isolated owned HTTPS origins, DNS/TLS and exact host routing, and matching origin lists in the relay and preview Worker. Each origin serves at most one registration ever; sibling subdomains alone do not establish cookie isolation.

An authenticated advertising agent must independently implement the frame contract before valid allocations, leases, bootstrap responses, or HTTP responses can exist. No replacement producer is defined here. See [Remote relay deployment](../docs/remote-deployment.md#app-preview-worker) for the retained infrastructure inputs and rejection-only checks.

## Verification

[`infra/cloudflare/test/preview-directory.test.ts`](../infra/cloudflare/test/preview-directory.test.ts), [`preview-relay.test.ts`](../infra/cloudflare/test/preview-relay.test.ts), and [`preview-worker.test.ts`](../infra/cloudflare/test/preview-worker.test.ts) cover allocation, permanent origin binding, ticket/cookie/lease checks, authenticated device routing, expiry, revocation, and HTTP limits with synthetic producers. The workspace has no test file for the frame parsers in `apps/shared/src/remote/preview.ts` or the gateway in `app-preview.ts` apart from these.

These source checks establish no deployed preview origin or live external-host rendering.
