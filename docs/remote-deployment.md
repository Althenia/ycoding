# Remote relay deployment and operations

Operator reference for the `ycoding-cloud` relay Worker and the `ycoding-preview` app preview Worker in `infra/cloudflare`. It covers the deployment inputs, the logging surfaces and their privacy limits, and the backup, migration, and recovery procedures for the D1 metadata store.

The relay carrier and its durable state are specified in the [MoQ v5 transport contract](../specs/moq-transport.md). The frame, operation and limit definitions that the Web client and the relay share are in [`apps/shared/src/remote`](../apps/shared/src/remote/index.ts), and the operations are in `protocol/ycoding/v5`. Local usage and relay configuration are in [`configuration.md`](./configuration.md#remote-access).

Device account aliases require `0008_device_alias.sql` before deploying a Worker that reads or writes the field. This additive migration gives each device a nullable alias without changing its stable identity, hostname, ownership, credentials, or enrollment. Unset aliases are null. Browser-local names are not imported. The release workflow does not apply D1 migrations; production application requires separate authorization and the backup and migration procedure below.

## Deployment inputs

`infra/cloudflare/cloudflare.config.ts` is the committed deployment definition (`cf` reads it through `@cloudflare/vite-plugin`):

| Input          | Value                                                                                                                                  |
| -------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| Worker         | `ycoding-cloud` (`worker.name` in `cloudflare.config.ts`)                                                                              |
| Custom domain  | `ycoding.althenia.app`                                                                                                                 |
| Durable Object | `DEVICE_RELAY`, class `DeviceRelay`, SQLite storage, separate v4 `userId:deviceId` and v5 `v5:userId:deviceId` instances                 |
| Durable Object | `PREVIEW_DIRECTORY`, class `PreviewDirectory`, SQLite storage, one instance named `global` (app preview origin bindings, ticket and cookie digests) |
| Variable       | `PREVIEW_ORIGINS`, empty in the checked-in file, which keeps app preview off                                                           |
| `workers.dev`  | `workersDev: true` (the relay's `workers.dev` alias is live); `previewUrls: false`                                                    |
| D1 binding     | `DB` → database `ycoding-prod-db` (`database_id` `3384fc56-42d6-40a1-af04-5a75bd391132`)                                               |
| Static assets  | `ASSETS` from `apps/web/dist` (`infra/cloudflare/vite.config.ts` `publicDir`), `notFoundHandling: "none"`, with `runWorkerFirst` for `/api`, `/.well-known`, `/ws`, `/moq`, `/health`, `/remote`, `/docs`, `/changelog` and `/`   |
| Cron trigger   | `17 * * * *`, the bounded cleanup sweep                                                                                                |
| Secrets        | `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `GOOGLE_ALLOWED_EMAILS`, `ADMIN_API_KEY`, `VAPID_PUBLIC_KEY`, `VAPID_PRIVATE_KEY`, `VAPID_SUBJECT`, set with `cf workers secrets update` and never stored in the repository |

`apps/web/public/_headers` serves every content-hashed file under `/assets/` with `Cache-Control: public, max-age=31536000, immutable`. HTML pages, the service worker, the manifest, and other unhashed files keep Cloudflare's default `public, max-age=0, must-revalidate`, so a deployment takes effect on the next load; API and relay responses are `no-store`. `_headers` rules apply only to responses the asset layer serves directly; `/`, `/docs`, `/changelog`, and `/remote` pass through the Worker's `run_worker_first` routes, which return the asset layer's default caching headers with the Worker's security headers. A browser revalidates HTML with `If-None-Match` only while the response keeps its `ETag`; Cloudflare removes the `ETag` from HTML when a feature that rewrites HTML, such as Email Obfuscation or Automatic HTTPS Rewrites, is enabled on the zone.

`GOOGLE_ALLOWED_EMAILS` fails closed: a missing or empty value denies every Google sign-in, and the value is never returned to a client or logged.

Generate a separate operator key locally with `openssl rand -base64 48` and store it in `YCODING_ADMIN_API_KEY` outside the repository. Set `ADMIN_API_KEY` as a Worker secret; a missing value or one shorter than 32 characters makes every `/api/admin/*` route return `404`. Never place the key in a URL, source file, shell history, logs, or a public page. The admin API uses `Authorization: Bearer $YCODING_ADMIN_API_KEY` and never a browser cookie.

```sh
cf workers secrets update ADMIN_API_KEY --worker ycoding-cloud --type secret_text --text "$YCODING_ADMIN_API_KEY"
```

After applying `0003_invite.sql` and `0010_invite_expires.sql` through the procedure below, create an invite with a label and optional `expiresInSeconds` (safe integer from `1` through `31536000`), inspect its non-secret metadata, and delete it by ID when access must end. Creation returns a one-use URL with the secret only in its fragment; hand it directly to the recipient and do not retain the response. Omitting `expiresInSeconds` leaves `expiresAt` null under the legacy non-expiring invite contract. `0010_invite_expires.sql` adds the nullable `expires_at` column without setting an expiry on existing rows. Deletion closes the account's device sockets and removes the account.

```sh
curl -fsS -X POST 'https://ycoding.althenia.app/api/admin/invites' -H "Authorization: Bearer $YCODING_ADMIN_API_KEY" -H 'Content-Type: application/json' -d '{"label":"Recipient"}'
curl -fsS 'https://ycoding.althenia.app/api/admin/invites' -H "Authorization: Bearer $YCODING_ADMIN_API_KEY"
curl -fsS -X DELETE 'https://ycoding.althenia.app/api/admin/invites/<invite-id>' -H "Authorization: Bearer $YCODING_ADMIN_API_KEY"
```

Web Push uses one VAPID key pair. Generate it locally with `bun infra/cloudflare/script/vapid-keys.ts`, keep the private value private, and set `VAPID_PUBLIC_KEY`, `VAPID_PRIVATE_KEY`, and `VAPID_SUBJECT` (an operator-owned `mailto:` or `https:` URI) as Worker secrets. While any of them is missing or invalid, `GET /api/push/key` answers `503`, browsers report push as unavailable, and the relay sends no pushes. Rotating the pair invalidates existing browser subscriptions until each browser subscribes again. Apply `0002_push.sql`, `0004_push_categories.sql`, and `0007_push_quota_pace.sql` with the migration procedure below before deploying a Worker that stores subscriptions; the release workflow builds and deploys but does not apply D1 migrations. `0004_push_categories.sql` adds each subscription's System categories and last test-alert time; it keeps every existing row and enables all three categories on it until that browser next registers its own choices. `0007_push_quota_pace.sql` adds the quota-pace category and enables it on every existing row; a Worker that stores quota-pace choices cannot store or read subscriptions until it is applied. `0009_push_coordination_filter.sql` adds the nullable `coordination_filter` column that the push store selects and writes, so apply it before deploying a Worker that stores subscriptions.

### Push device ownership

`GET /api/devices/<deviceID>/ownership` checks a single active device against the current browser session. An empty `204` confirms ownership. A missing, expired or revoked browser session returns `401`; unknown, revoked and other owners’ devices all return the same `404`. Other methods return `405`. Responses use `Cache-Control: no-store` and never rotate a cookie. The check reads the browser session and, only for a valid session, the named device in D1. It reads no presence, returns no device list and sends no request to a Durable Object. The existing device list keeps its presence behavior. For delayed delivery and fallback see [System alerts](./runtime.md#remote-relay-agent).

### Operator push test

`POST /api/admin/push/test` accepts exactly `{ "accountID": "<existing-account-id>", "endpoint": "<registered-push-endpoint>" }` with the admin Bearer credential. Browser cookies do not authorize it. The target must already be registered to that account; the request supplies no keys, payload, or category overrides and never broadcasts to other subscriptions.

Use the account ID returned as `user.id` by that user's authenticated `/api/me` response. Retrieve the exact endpoint from the browser's push subscription or an authorized private lookup of `push_subscription` filtered by `account_id`. A subscription identifies a browser installation, not an enrolled backend machine. Do not query or expose its encryption keys.

Keep the request body in a restricted file outside the repository, represented below as `target.json`. Disable shell tracing and keep the endpoint and admin credential out of command arguments, logs, and diagnostic artifacts.

```sh
printf 'header = "Authorization: Bearer %s"\n' "$YCODING_ADMIN_API_KEY" |
  curl --config - --silent --show-error --fail-with-body \
    --request POST 'https://ycoding.althenia.app/api/admin/push/test' \
    --header 'Content-Type: application/json' \
    --data-binary @target.json
```

HTTP `200` returns `{ "outcome": "accepted" | "rejected" | "expired" | "unreachable", "status"?: <push-service HTTP status> }`. `accepted` confirms push-service acceptance, not OS display. `expired` removes the expired stored subscription; `unreachable` omits the status. A subscription can be tested once per 60 seconds, including unsuccessful delivery attempts. Route errors are `400` for invalid input, `401` for missing or invalid Bearer authentication, `404` for a missing account/subscription pair or disabled admin configuration, `405` for the wrong method, `429` for a rate limit, and `503` for unavailable Web Push configuration. Responses are not cached.

Commands below run from the repository root with the pinned `cf` CLI (root devDependency, `1.0.0-rc.7`, which matches the Build Output `v1` that the Vite plugin writes). Run `cd infra/cloudflare` first for `cf deploy`, `cf workers types`, and D1 commands that default to `./migrations`. Use a `cf` binary of that version; the global `cf` 0.15 cannot read the Build Output.

### Relay upgrades and rollback

The relay accepts JSON at `/ws/v4/client` and `/ws/v4/agent` and v5 protobuf Frames carried by MoQ draft-16 over QMux WebSocket at `/moq/v5/client` and `/moq/v5/agent`. A v5 upgrade must offer exactly the subprotocol `qmux-01.moqt-16`, which the `101` response selects; any other offer returns `400` before authentication and opens no socket. Both legs negotiate the carrier mapping via `SUBSCRIBE_NAMESPACE`: peers that advertise `ycoding/v5/tracks` use the multi-track mapping (`control`, `index`, `session/<id>/live`, `session/<id>/log/<subID>`, `bulk/<transferID>`), while legacy peers negotiate down to the single-subgroup `ycoding/v5` mapping on the same revision-5 operations. The relay closes a v5 connection by sending the MoQ application close (code + 64) and closing the WebSocket with the v5 code 250 ms later unless the peer closes first. The Worker terminates MoQ on each leg and forwards v5 Frames and dynamic tracks through its v5 relay core; it never forwards MoQ objects opaquely. A client and agent must use the same version; the Worker never translates between v4 and v5. See the [MoQ transport contract](../specs/moq-transport.md). Missing and unsupported WebSocket versions return `404`. Both versions use the same account, browser session and device credentials. No migration is needed to enable v5.

Deploy the Worker and the Web assets from the same release. The Web workspace at `/remote` reads device presence with `?relay=5` and connects only at `/moq/v5/client`, so it reaches native devices, which connect at `/moq/v5/agent`. A `GET` or `HEAD` for `/remote/rust` or any path below it answers `308` to the same path under `/remote`, keeping the query string and fragment (`infra/cloudflare/src/router.ts`, the `/remote` handling before the asset fallthrough). The v4 socket paths serve agents of the Bun 0.12 edition, whose source is not in this workspace; the Web client in this workspace does not connect to them. Wait for active Sessions to finish before restarting the local service with `ycoding service restart`. The relay deployment does not change local stores or require reenrollment.

The v5 relay and native client can ship independently when their contract revisions match and changes within the revision are additive. A digest warning identifies the local and peer schemas without interrupting the connection. A close reason naming two versions means the peers cannot exchange requests. Record the active Worker version before deploying, then verify that an installed device reaches `on` in `ycoding remote status` and that a client built from the deployed revision connects. Roll back to the recorded Worker version if either check fails. A Worker rollback does not reverse database migrations.

When a replacement agent connects, the relay retires a missing or non-open incumbent socket without waiting for its close callback. A delayed callback cannot remove the new connection. An open incumbent remains subject to the delivery timeout, including for peers that have not negotiated a shorter heartbeat.

The v5 relay uses in-memory timers for binary protocol deadlines. It schedules a durable alarm only for the next credential expiry or agent offline confirmation and updates that alarm only when the deadline changes. The relay does not ping its peers; agents and browsers ping the relay. Before an agent credential expires, the local connector refreshes its access credential through `/api/devices/refresh` (or `/api/devices/token`), and the Worker notifies `/_ycoding/v5/renew-agent` on the device's v5 Durable Object to extend the live agent's `credentialExpiresAt`, persist the updated WebSocket attachment, and advance the alarm without closing the connection. An agent that has delivered no frame for the 30-second delivery timeout, or whose agent credential expires without renewal, no longer blocks a replacement connection or counts as online, and the relay starts its offline confirmation from the last frame it received. When an agent connection drops, the relay ends orphaned browser event subscriptions with `StreamEnd` (or `PUBLISH_DONE` on dynamic tracks) so surviving browsers resubscribe cleanly once an agent is available.

In `ycoding/v5/tracks` mode, the first browser subscribing to `session/<id>/live` opens one upstream subscription to the agent (authorized by the runtime through `remote_derived::target::verify`), and additional browsers watching that Session share that upstream track while the relay fans out live objects without storing message text, tool output, or transcripts; when the last browser unsubscribes, the relay unsubscribes upstream. Each browser leg enforces its own per-track pending-byte cap (`WireLimit.EVENT_WINDOW_BYTES`) and stall timeout (half the delivery timeout): a slow browser receives `PUBLISH_DONE` `TOO_FAR_BEHIND` (`0x6`) and has only that track reset, leaving its connection, other tracks, the upstream subscription, and other browsers unaffected. On the legacy `ycoding/v5` mapping, the relay credits an agent Frame once every recipient credits its copy, and a recipient that holds an agent Frame for half the delivery timeout is closed (or its HTTP transfer cancelled) so one slow browser cannot exhaust the agent's delivery budget. Both legs slide MoQ `MAX_REQUEST_ID` (`0x15`, responding to `REQUESTS_BLOCKED` `0x1a`) and QMux `MAX_STREAMS` (bidirectional `0x12` and unidirectional `0x13`) as windows reach half capacity so repeated track resubscriptions and delta subgroup turnover stay connected without hitting stream or request limits.

When no request, transfer or delivery is in progress, the relay stores its connection state, including each socket's MoQ and QMux carrier state and active track metadata, in each WebSocket attachment and leaves no timer pending, so an idle object can hibernate and resume the same connections when the next message arrives. If that state cannot be stored, the relay keeps a one-second timer, retries the snapshot, and closes the sockets with `1012` and reason `EPOCH:relay-restarted` if the object is rebuilt without it. Workerd can remove a socket from the object's socket list before it runs that socket's close event; a Frame the relay addresses to such a socket ends only that leg, as a peer close with observed code `1006`, and never fails the leg whose message produced the Frame. To investigate Durable Object request usage, group `durableObjectsInvocationsAdaptiveGroups` by object name, invocation type, and hour. Alarm invocations each count as a request; Cloudflare applies a separate billing ratio to inbound WebSocket messages. Monitor duration separately: an outstanding timer can prevent an object from hibernating.

### Notification protocol cutover

Deploy the Worker and web assets together. Each web build ships a service worker carrying that build's identity. Open tabs and installed web apps therefore show **A new version of YCoding is ready** within 30 minutes, or when they return to the foreground. **Update** reloads into the new build once unsent work is sent or cleared; reload every open remote tab and installed web app this way before using remote controls or notifications after the deployment. A waiting service worker does not replace JavaScript already running in a page until the reader updates. Notification ownership requires the current client and its `notice.present` frame; unsupported clients can reject that frame and reconnect until reloaded. There is no old-client compatibility path. Browser sign-in and enrolled device credentials remain valid.

Apply `0011_push_label.sql` through the procedure below before deploying a Worker that reads or writes the push label. It adds the nullable `label` and `used_at` columns to `push_subscription` and changes no existing row; a Worker deployed before it cannot register push.

The browser-owned push registration schema requires `0005_push_browser_owner.sql`. This migration recreates only `push_subscription`, resetting its registrations and requiring a verified browser-session owner for every new row. It does not change Sessions, authentication, device enrollment, browser category preferences, or unread notices in Durable Object storage.

After source validation, use the approved migration procedure below to record a recovery bookmark, verify that only the reviewed migration is unapplied, and apply it before the gated release deployment. The release workflow does not apply it. Push registration remains unavailable to the older Worker between migration and deployment; a delayed or failed deployment extends that pause. Other remote controls remain available. After deployment, each browser or installed web app must reopen. An existing subscription re-registers automatically when notification permission is granted; otherwise the user checks **Settings → Notifications → Push to this device** and restores it if needed. Background push resumes when that browser registers again.

A Worker rollback alone neither restores cleared registrations nor makes an older registration writer compatible with the required ownership column. Prefer a compatible roll-forward. A database restore requires separate approval and consideration of every intervening metadata write, not just push registrations.

### App preview Worker

`infra/cloudflare/preview/cloudflare.config.ts` defines `ycoding-preview`, the generic lease-bound preview Worker. Its routing and security contract is in [Preview wire boundary](../specs/local-http-apps.md). The frame types (`preview.state`, `preview.allocate`, `preview.lease`, `preview.revoke`) and the `preview.http` operation are defined in [`apps/shared/src/remote/preview.ts`](../apps/shared/src/remote/preview.ts). This boundary authenticates enrolled agent connections and directory credentials independently of incoming MCP. The runtime connector neither advertises preview capability nor produces registrations or leases. Deploying these Workers does not expose a local service.

| Input           | Value                                                                                                   |
| --------------- | ------------------------------------------------------------------------------------------------------- |
| Worker          | `ycoding-preview`: no routes or custom domains in the checked-in file, `preview_urls: false`            |
| Durable Objects | `DEVICE_RELAY` and `PREVIEW_DIRECTORY`, both bound from `script_name: "ycoding-cloud"`                  |
| Variable        | `PREVIEW_ORIGINS`, empty in the checked-in file, which answers `404` to every request                   |
| Logs            | `observability.enabled: false`; the Worker writes no custom logs                                         |
| Secrets, D1     | None                                                                                                    |

The relay Worker exports `PreviewDirectory` and binds it as `PREVIEW_DIRECTORY`; deploying the relay provisions that namespace without a D1 migration. An empty relay `PREVIEW_ORIGINS` rejects preview capability and new allocations without freeing historical origin bindings. Cloudflare rejects the preview Worker's cross-script bindings until `ycoding-cloud` exports both classes, so deploy the relay first. The release workflow deploys the preview Worker after the relay only when the `YCODING_APP_PREVIEW_DEPLOY` repository variable is `true`.

Production app preview is not enabled, and its hosting is not approved. Each preview origin serves one registration ever and is never freed, so the origin list is the total number of previews the deployment can serve; a single `workers.dev` hostname serves at most one. Preview infrastructure configuration requires all of the following; it supplies no missing agent producer:

1. Obtain the owner's approval of an owned isolated domain that meets the [deployment prerequisites](../specs/local-http-apps.md#deployment-prerequisites), with one provisioned exact HTTPS host per registration. Keep preview origins isolated from the authentication site and one another; sibling subdomains alone do not establish cookie isolation.
2. Add a custom-domain route for each exact host to `infra/cloudflare/preview/cloudflare.config.ts` (`worker.domains`), and set the same comma-separated host origins as `PREVIEW_ORIGINS` there and in `infra/cloudflare/cloudflare.config.ts`. If any host is a `workers.dev` hostname of the relay's account, also set the relay's `workersDev: false`. Regenerate types with `bun run generate:cloudflare-types` and run `bun run check:cloudflare`.
3. Deploy the relay through the release workflow, then the preview Worker with `bun run deploy:cloudflare-preview` or by setting `YCODING_APP_PREVIEW_DEPLOY` to `true` before the release tag.
4. Verify without credentials that `curl -sS -o /dev/null -w '%{http_code}\n' https://<preview host>/` prints `404` (no lease prefix) and that the same request with `-X POST` prints `405`. These checks prove route rejection only. End-to-end preview additionally requires an authenticated agent implementing the wire contract, allocation, lease issuance, bootstrap response, HTTP dispatch, and revocation; the native runtime provides none of those functions.

Extending the origin list adds capacity; removing an origin from it stops serving that origin, and the directory still never binds it to a new registration. To turn app preview off, set the relay's `PREVIEW_ORIGINS` back to empty and deploy the relay. The relay then declines preview capability and answers `503` for requests without an advertising agent. Deleting the preview Worker is a separate operator action.

Real-time logs of `ycoding-preview` contain bootstrap URLs with their one-use tickets and `cookie` headers. Treat any tail of that Worker as credential-bearing: view it only in a private operator terminal and never retain or share it.

## Native app sign-in

A native application signs a person in without handling their provider credentials.

1. The application creates a random verifier and state, listens on `127.0.0.1` on a random port and opens `GET /api/auth/native/authorize?app&host&redirect_uri&state&code_challenge` in the browser. `redirect_uri` is exactly `http://127.0.0.1:<port>/callback` with a port from 1024, and `code_challenge` is the base64url SHA-256 of the verifier.
2. A signed-in person sees the application, computer name and account and chooses Allow or Cancel. Signed out, the page offers Google sign-in that returns to the same request. The decision is a same-origin form `POST` to the same path.
3. Allow redirects to the loopback address with a one-use `code` and the `state`; Cancel redirects with `error=cancelled`. The code lasts 5 minutes and is bound to the account, the challenge and that address. It is stored hashed in `oauth_transaction` under a `native:` key.
4. The application posts `{ code, verifier, redirectUri }` to `POST /api/auth/native/token` with the relay's `Origin`. Success is `204` with a `yc_session` cookie for a new browser session. The first attempt consumes the code; a wrong verifier or address answers `400`, an expired code `410`.

The session is an ordinary `browser_session` row: the existing session, origin and mutation checks apply, `POST /api/auth/logout` revokes it without ending other sessions, and no migration is needed. Deploy the Worker before shipping a client that offers sign-in.

## Stored metadata and retention

D1 stores authentication and device metadata and Web Push subscriptions. Historical MCP authorization tables remain stored but provide no active ingress or authorization route. D1 holds no transcripts, message projections, streaming deltas, tool output, Session contents, or file contents; the header of `0001_auth.sql` states that contract and no D1 table has a column for them.

Each `DeviceRelay` Durable Object keeps this state in its own SQLite and key-value storage (`infra/cloudflare/src/relay/notice-store.ts`, `quota-claims.ts`, `durable-object.ts`):

| Storage | Contents |
| --- | --- |
| `notice` table | One row per notification: sequence number, category, Session ID and creation time. |
| `attention_alert` table | Per Session ID, the last alerted need and its time, used to repeat approval alerts at most every ten minutes. |
| `notice_sync` table | One flag that records whether notification storage is unavailable. |
| Key-value `completion:<sessionID>`, `completionSync` | The highest completion sequence seen for each Session and whether the first completion sync finished. |
| Key-value `quota:<key>` | Quota-pace claims: an expiry time and member identifiers, at most 512 keys with 64 members each. |
| Storage `offlineCheck` | The owner ID, device ID and close time of an agent whose offline confirmation is pending. |
| Storage `lastStatus` (v4 relay only) | The last status frame from the agent: running and attention Session ID lists and attention details, which can include a Session title. |
| WebSocket attachment | Per socket, the connection identity, MoQ/QMux carrier state, active track metadata, and subscription state needed to resume after hibernation, within the platform's 16 KiB serialized limit. |
| Alarm | The next credential expiry or agent offline confirmation. |

None of these holds message text, tool output, file contents or a transcript. The titles in `lastStatus` are the only Session text the relay writes to storage. The relay forwards every other frame without storing it. `PREVIEW_DIRECTORY` stores origin bindings, ticket hashes and cookie hashes ([App preview Worker](#app-preview-worker)).

A signed-in browser creates a 10-minute, one-use enrollment code with `POST /api/devices/enrollments`. `GET` on the same path returns the account's pending enrollments as `{ "enrollments": [{ "enrollmentID", "createdAt", "expiresAt" }] }`, newest first and only for that account; used, revoked and expired ones are not listed, and no code or digest is returned. The same session and same-origin checks as creation apply to `POST /api/devices/enrollments/{enrollmentID}/revoke`, which answers `204` and stops that code at once, and to `.../{enrollmentID}/replace`, which revokes it and returns a new one. Repeating either on a revoked or expired code succeeds. A code that already enrolled a device answers `409` and issues nothing; revoke that device instead. Another account's enrollment ID and an unknown one answer the same `404`. Only the code's SHA-256 digest is stored, and no response returns an earlier code.

Authenticated `GET /api/devices` and `GET /api/me` return each retained device with `online: boolean`. The Worker reports v4 presence by default and v5 presence for `?relay=5`, which the Web client sends (`apps/web/src/remote/http.ts:94-95`). The chosen relay must have an authenticated agent for that owner and device; v5 presence also reports `true` while an agent is attaching or a closed agent's offline confirmation is pending. A revoked device and any failed presence read report `false`. `status`, `lastSeenAt`, and enrollment alone never mark a device online. Offline devices remain in these lists, and revoked devices remain until the owner removes them from Settings. The device picker connects only to active devices that are online for its relay version.

| Table                            | Contents                                                                                                       |
| -------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| `user`, `identity`               | Account identity: internal user ID and the provider plus provider subject.                                     |
| `browser_session`                | Browser sign-in sessions; the row ID is the SHA-256 digest of the `yc_session` cookie token.                   |
| `device`                         | Device ID, owner, name, public JWK, algorithm, and timestamps. The device private key never leaves the device. |
| `device_credential`              | Hashed access and refresh credentials with expiry and revocation markers.                                      |
| `enrollment`, `device_challenge` | Short-lived, single-use enrollment and challenge rows. A revoked enrollment keeps `consumed_at` with no `device_id`. |
| `oauth_transaction`              | Google OIDC transaction state, nonce, code verifier, and redirect target; also one-use native app sign-in codes.                                      |
| `mcp_device`, `mcp_client`, `mcp_authorization`, `mcp_grant`, `mcp_code`, `mcp_token` | Historical metadata retained from `0006_relay_mcp.sql`; not used for current relay admission or credential issuance. |
| `push_subscription`              | Web Push endpoint, owning account and verified browser-session identity, the browser's P-256 and auth keys, creation time, the optional coordination and per-Project filters, a failure count, the four System category choices (agent completed, approval requested, machine offline, quota pace), the last test-alert time, and an optional coordination filter (JSON with a scope of `all`, `coordinators` or `selected`, optional Session IDs and optional categories) added by `0009_push_coordination_filter.sql`, and an optional device label and last-use time added by `0011_push_label.sql`. |
| `invite`                         | Invite ID, optional label, dates, user ID after redemption, and SHA-256 hashes of the invite token and access key; neither secret is stored. |

Single-use rows contain plaintext values required by the protocol: `oauth_transaction.nonce` and `code_verifier` (10-minute lifetime), and `device_challenge.nonce` (2-minute lifetime). The OAuth nonce travels in the Google authorization redirect; the verifier stays server-side. The device challenge nonce is returned to the enrolling agent. Historical MCP authorization rows may retain their former nonce and verifier fields. Do not log these values.

The bounded sweep deletes expired rows from `oauth_transaction`, `device_challenge`, `enrollment`, `browser_session`, and `device_credential` seven days after expiry, at most 500 rows per table per pass. Historical MCP tables are outside this sweep. It runs hourly by cron. Leave `CLEANUP_INTERVAL_MS` unset when cron is configured. An explicit value also enables per-isolate request-time cleanup for environments without a scheduler (10 seconds to 24 hours, one hour for an invalid setting). Invites with `expires_at` reject redemption atomically at or after that timestamp with HTTP `410` without creating an account or session; legacy invites with `NULL` `expires_at` do not expire. Redeemed invites retain their account, access key, and active browser sessions past the invite link's `expires_at`, and reuse returns HTTP `404`. Invites are not entered into the expiry sweep. Google accounts have no deletion path here; revoking a device closes its sockets but retains its account identity. Deleting an invite removes its invited account, associated OAuth transactions, browser sessions, identity, devices, credentials, enrollments, and push subscriptions. An account keeps at most 10 push subscriptions; subscribing again evicts the oldest. A subscription is deleted when the browser unsubscribes, when its push service answers `404` or `410`, after five other consecutive delivery failures, or with its account. No other retention period is promised.

No user-facing privacy policy is published from this repository. The durable data-handling contract is the header of [`0001_auth.sql`](../infra/cloudflare/migrations/0001_auth.sql) and the comments in [`env.ts`](../infra/cloudflare/src/env.ts); a public privacy notice is a web-lane product artifact.

## D1 capacity planning

[Cloudflare pricing](https://developers.cloudflare.com/d1/platform/pricing/) sets a Free reference of 5 million rows read and 100,000 rows written per account per UTC day. This is not a measurement of the deployed account. Reserve more than half for other databases and bursts: alert outside D1 at 2 million reads or 40,000 writes. Use account totals for capacity, not the sum of [sampled per-statement estimates](https://developers.cloudflare.com/d1/observability/metrics-analytics/). Keep relay Durable Object storage and local runtime accounting separate.

For ten continuously connected devices, a ten-minute access lifetime with a one-minute renewal lead gives 160 windows per device-day. A cold day costs two initial credential inserts plus 159 rotations of two inserts and one update: 479 changed table rows per device, about 20 per hour. Another 320 rows eventually expire. A conservative steady-state planning allowance counting the table, primary key and two secondary indexes on each insert and delete, and one update per rotation, is 17 writes per window, or 27,200 writes per day for ten devices. This leaves 12,800 writes to the alert for enrollment, recovery, push, browser sessions and other metadata. At one browser and one device check per second per device, budget 1,728,000 indexed single-row reads per day plus 272,000 to the alert for additional lookups, non-covering indexes and maintenance. Verify actual rows with D1 metadata; local SQLite changes exclude index charges and do not measure billed reads.

The Worker conditionally issues both token rows and consumes the previous refresh in one D1 batch. A losing rotation writes neither replacement. Unchanged healthy push registration checks the live browser binding but does not rewrite the subscription. Changes to ownership, keys, delivery failures or preferences still reconcile. Media content stays on the producing runtime, not in these tables.

The relay checks both endpoints at request and response time. An inline range in the local MoQ fixture costs two browser-session and four device lookups, not one pair. At 1,000 additional seeks per device-day across ten devices, allow another 60,000 point lookups before index and maintenance costs. This leaves 212,000 reads to the alert if each lookup costs one row. Bulk transfers and additional tabs require separate measurements. A daily D1 limit reported at the Worker request boundary returns HTTP 429 with `Retry-After` until the next UTC day; no request is automatically replayed by that handler.

## Observability and logging

The Worker and relay aggregate `d1-usage` by fixed operation name for browser, device, credential and push lookups, credential issue and rotation, push reconciliation and auth cleanup. Each isolate emits a summary after 64 calls or an error. Rows come from D1 metadata and are omitted when missing. These diagnostic batches can be incomplete on eviction and are not billing totals. They contain no parameters or query text.

Current application capability:

- Push delivery emits sanitized `web-push` outcome records.
- The v5 relay writes one JSON line per diagnostic with `component: "relay-v5"` (`infra/cloudflare/src/relay/binary-core.ts`, `RelayDiagnostic`). `peer.established` names the leg `role`, its relay-assigned `connection` epoch, wire `mode`, `revision` and 12-digit `contract` prefix. `peer.closed` names the epoch, `initiator` (`relay` or `peer`), the fixed relay `stage` that decided the close, `code`, a fixed `reason`, whether the leg was established and `uptimeMs`. The WebSocket close reason the relay sends joins that category and stage with a colon, such as `EPOCH:agent-lost-transfer` or `DIRECTION:subscription-scope`; socket-level closes use the same form (`EPOCH:relay-restarted`, `EPOCH:carrier-restore-failed`, `EPOCH:carrier-missing`, `EPOCH:message-failed`, `LIMIT:carrier-state`, `TRANSFER:read-failed`), and a reason that names two contract versions stays plain text. `request.failed` records a request the relay settled itself with the browser leg's epoch and request ID, the operation, the relay `stage` (`agent-lost`, `agent-unavailable`, `agent-request-refused` or `backend-epoch-missing`) and the code `agent_unavailable` or `outcome_unknown`. For `session.create`, `session.get`, `session.list`, `session.snapshot` and `workspace.list`, `request.forwarded` joins the browser leg's epoch and request ID to the agent leg's, and `request.settled` records `success`, `error` with the declared error type, or `cancelled` with `elapsedMs`. These records carry no owner, device, Session, workspace or payload data. Other request paths have no custom diagnostic logging.
- Web latency batches cross the relay as the v5 `telemetry.append` operation, and the runtime appends them to its `web_latency` store table (`apps/runtime/src/handlers.rs:47`, `apps/runtime/src/telemetry.rs:206`, `apps/store/src/resources/records.rs:212`). The Worker does not store or log their sample bodies, and D1 has no latency table.
- `GET /health` is the only observability endpoint. It runs `SELECT 1` against D1 and returns `{"status":"ok"}` with `200`, or `{"status":"error"}` with `503`. It deliberately omits provider and database detail.

Platform log surfaces:

- Real-time logs (`cf observability tail`, dashboard **Logs → Live**) stream invocation events, custom logs, errors, and uncaught exceptions without storing them. An event carries the request method, URL, and request/response headers. High traffic can force sampling, which drops messages.
- Workers Logs persists invocation and custom logs when the Worker's `observability` setting is enabled. `cloudflare.config.ts` does not set `observability`, so persistence follows the account default for this Worker. The provider caps retention at 7 days on Workers Paid and 3 days on Workers Free. Push sends log `web-push` outcomes with event category, push-service host, subscription count, and HTTP status or fixed error class; no endpoint path, keys, account, device, or Session identifier is logged.

Verify the account's logging settings before relying on persistence or retention.

Crash coverage: the Worker keeps no crash record of its own. A request error the router catches logs `Relay request failed` and returns `500`; an uncaught exception or an isolate the platform terminates appears only in the platform surfaces above, where Cloudflare owns retention. See [Crash records](./runtime.md#crash-records).

The local connector diagnostic records the relay close code and reason. A `1008`
with `Agent message rate exceeded` means more than 500 agent frames arrived in
ten seconds; after upgrading the connector, verify a busy Session runs and stops
without another such close. Confirm the browser remains subscribed, then run a
Session to completion and separately create one unresolved human approval: each
should yield one fixed-copy push per subscribed device when the browser is closed.
Check only aggregate subscription/failure counts and locally observed notification
delivery; a successful push-service response is not proof of device display.

Use the sanitized `web-push` outcomes in a private live tail to distinguish
no attempt, a failed attempt, and an accepted request; retain only category,
service host, target count, status, and fixed error class. An accepted response
still requires a browser-side notification check.

### Privacy rules for logging

- Never log, copy into diagnostic artifacts, or retain the Google client secret, the `GOOGLE_ALLOWED_EMAILS` value, `ADMIN_API_KEY`, invite tokens, access keys, `yc_session` or `yc_oauth` cookie tokens, enrollment codes, challenge nonces, device access or refresh credentials, the VAPID private key, push subscription endpoints or keys, or D1 export contents. The one-time invite URL and access-key response are handed only to the intended recipient; that recipient may use the explicit Copy action to store the key safely.
- Do not add request-body logging to `/api/auth/*` or `/api/devices/*`.
- Real-time log events can contain `cookie` and `authorization` request headers and full query strings. Treat raw tail output as sensitive: do not paste it into Git, an issue, a chat, or a CI artifact. Keep only the method, an allowlisted route path without query strings, and outcome; omit headers and credentials from every excerpt.

### Minimum sanitized health check

Read-only; request the liveness probe and retain only its outcome. The tail can include other successful GET invocations, so view it only in a private operator terminal and never capture its raw output.

```sh
# Terminal 1: stream only successful GET invocations as JSON.
cf observability tail --worker ycoding-cloud   # narrow with --filters to successful GET invocations; see cf observability tail --help

# Terminal 2: request the liveness probe.
curl -sS -o /dev/null -w '%{http_code}\n' https://ycoding.althenia.app/health
```

Expected: the curl prints `200` and the tail shows a `GET /health` event with `outcome: "ok"`. Retain only that fact; close the tail and do not keep the raw event. A `503` reports a database failure without exposing detail; investigate through the D1 surfaces below.

## Backup, migration, and recovery

Recovery mechanisms available for the metadata store:

- D1 Time Travel is always on and requires no enablement. It restores a database to any minute in the last 30 days on Workers Paid, or 7 days on Workers Free; bookmarks outside that window are invalid. A restore overwrites the database in place, cancels in-flight queries, and returns the previous bookmark so the restore itself can be undone.
- `cf d1 migrations apply` applies only migrations not yet recorded in the `d1_migrations` bookkeeping table and takes no backup; capture the Time Travel bookmark first (step 2 below). A migration that fails is not recorded as applied, and the previously applied migrations remain. Confirm with `cf d1 migrations list` after any failure.
- `cf` 1.0.0-rc.7 has no D1 export command. The ordered procedure therefore uses Time Travel bookmarks as the only recovery point; an export is not part of it.

No other retention or backup guarantee exists. The Time Travel window and the Workers Logs window are provider limits, not commitments of this repository.

### Ordered change procedure

1. Confirm the operator session with `cf auth whoami` and identify the production database binding (`DB`, `ycoding-prod-db`) in `infra/cloudflare/cloudflare.config.ts`.
2. Record the pre-change recovery point:

   ```sh
   cf d1 get 3384fc56-42d6-40a1-af04-5a75bd391132
   cf d1 time-travel get-bookmark 3384fc56-42d6-40a1-af04-5a75bd391132
   ```

   Confirm the returned database `uuid` and `name` match the production `DB` binding in `infra/cloudflare/cloudflare.config.ts`. Save the returned Time Travel bookmark. The bookmark is a recovery coordinate, not a credential.

3. List unapplied migrations (read-only):

   ```sh
   cd infra/cloudflare && cf d1 migrations list 3384fc56-42d6-40a1-af04-5a75bd391132
   ```

   Review every listed file under `infra/cloudflare/migrations/` and obtain explicit approval for the complete pending set. Stop if it differs from the reviewed set.

4. Apply the migration to production, after approval:

   ```sh
   cd infra/cloudflare && cf d1 migrations apply 3384fc56-42d6-40a1-af04-5a75bd391132
   ```

5. Validate: `cf d1 migrations list 3384fc56-42d6-40a1-af04-5a75bd391132` reports nothing unapplied, `GET /health` returns `200`, and the affected route's checks in the next section pass.
6. Record the post-change bookmark (`cf d1 time-travel get-bookmark`) and a summary of the apply output: command, migration count, and outcome. Do not retain row contents.

### Failure recovery

- A failed migration is not recorded by `cf d1 migrations apply`; the previously applied migrations remain. Re-run `cf d1 migrations list`, correct the migration file, and re-apply after review. Do not hand-edit production rows to force the expected state.
- For a wrong or destructive change, stop writes, obtain explicit approval, then restore to the pre-change bookmark:

  ```sh
  cf d1 time-travel restore 3384fc56-42d6-40a1-af04-5a75bd391132 --bookmark <pre-change bookmark>
  ```

  Restore overwrites the database in place and cancels in-flight queries. Save the previous bookmark the command returns so the restore can itself be undone.

- Do not rehearse a restore against production. The non-destructive checks below do not prove restoration; a recovery rehearsal requires a separate approved database.

### Approval gates

- Production schema change (`d1 migrations apply --remote`): explicit approval.
- Time Travel restore or any point-in-time recovery: explicit approval; it is destructive and in place.
- Deployment, secret updates, settings changes, and deleting a database are separate operator actions and are not part of these procedures.

## Repository checks

These are non-destructive and do not touch the deployed relay:

```sh
bun run build:cloudflare      # cf deploy --dry-run for the relay and preview Workers; builds and validates without uploading
bun run test:cloudflare       # router, authentication, relay, and app preview unit tests
bun run typecheck:cloudflare  # cf workers types regenerates the bindings, then a Worker typecheck
bun infra/cloudflare/test/smoke.ts <origin>  # read-only, credential-free auth-boundary checks
```

`infra/cloudflare/test/integration/versioned-relay.ts` takes one phase (`boundary`, `editions`, `rollback`, `native`, `usage` or `messages`) and needs `YCODING_RELAY_ACCEPTANCE_SCRATCH` set to an absolute directory. Its peers and fixtures import sources under `packages/` (`packages/cli`, `packages/client`, `packages/remote`, `packages/ai`) that this workspace does not contain, so the harness does not run from this checkout. No package script runs it.

The smoke command checks only the supplied origin's unauthenticated boundaries. The repository checks do not prove authenticated production traffic, a production migration, or a restore.
