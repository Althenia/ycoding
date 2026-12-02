# Remote access contract (`@ycoding-ai/remote` + `infra/cloudflare`)

This document specifies the current behaviour of the Cloudflare relay and its two
WebSocket peers. Authoritative code: `packages/remote/src/index.ts` (envelope,
parsers, limits, close codes, operation allowlist, auth request/response shapes)
and `infra/cloudflare/src` (relay, authentication, routing). The authoritative
local session API is `packages/protocol` (`specs`).

Consumers: the local agent transport in `packages/cli`, the remote client in
`apps/web`, and this worker. Any change to the envelope, operation names, or error
vocabulary changes the contract for all three at once.

## 1. Endpoints

| Method | Path | Auth | Origin | Purpose |
| --- | --- | --- | --- | --- |
| `GET` | `/api/auth/google/start` | none | not required (navigation) | Begin Google OIDC; sets the one-use transaction cookie and redirects |
| `GET` | `/api/auth/google/callback` | transaction cookie | not required (provider redirect) | Complete OIDC; sets the browser session cookie |
| `POST` | `/api/auth/invite` | one-use invite token | same-origin required | Redeem once; return one access key and set the browser session cookie |
| `POST` | `/api/auth/key` | access key | same-origin required | Sign the invited owner in with a 30-day browser session cookie |
| `POST` | `/api/admin/invites` | admin bearer | not required | Create an invite and return its fragment-only URL once |
| `GET` | `/api/admin/invites` | admin bearer | not required | List invite metadata without secrets |
| `DELETE` | `/api/admin/invites/:id` | admin bearer | not required | Close devices and delete the invite and its account |
| `POST` | `/api/auth/session/refresh` | browser session | same-origin required | Rotate the browser session cookie once past half life |
| `POST` | `/api/auth/logout` | browser session | same-origin required | Revoke the browser session and close its relay sockets |
| `GET` | `/api/me` | browser session | not required | Owner, session expiry, and device list (read-only, no `Set-Cookie`) |
| `GET` | `/api/devices` | browser session | not required | `{ devices: RemoteDeviceInfo[] }` (pinned `DevicesResponse`) |
| `PATCH` | `/api/devices/:deviceID/alias` | browser session | same-origin required | Save `{ alias: string | null }` for this owner's active device; return `{ deviceID, alias }` |
| `GET` | `/api/push/key` | browser session | not required | `{ publicKey }`; `503` if VAPID is unavailable |
| `POST` | `/api/push/subscriptions` | browser session | same-origin required | Upsert `{ endpoint, keys: { p256dh, auth }, categories, coordinationFilter? }` as this browser's registration, or renew `{ endpoint, keys, replaces }`; `404` if `replaces` is not this account's subscription |
| `DELETE` | `/api/push/subscriptions` | browser session | same-origin required | Remove `{ endpoint }` for this account |
| `POST` | `/api/admin/push/test` | admin bearer | none (operator client) | Send one test alert to the registered `{ accountID, endpoint }` pair; `{ outcome, status? }`, `404` unknown, `429` within 60 s; acceptance does not confirm OS display |
| `POST` | `/api/devices/enrollments` | browser session | same-origin required | Mint a one-use enrollment code |
| `POST` | `/api/devices/enroll` | enrollment code | none (native agent) | Register a device public key |
| `POST` | `/api/devices/challenge` | none (rate limited) | none (native agent) | Mint a one-use device challenge |
| `POST` | `/api/devices/token` | challenge signature | none (native agent) | Issue access + refresh credentials |
| `POST` | `/api/devices/refresh` | refresh credential | none (native agent) | Rotate credentials |
| `POST` | `/api/devices/:deviceID/revoke` | browser session | same-origin required | Revoke a device, its credentials, and its live sockets |
| `DELETE` | `/api/devices/:deviceID` | browser session | same-origin required | Remove one revoked device record of this account; `409` for an active device |
| `DELETE` | `/api/devices/revoked` | browser session | same-origin required | Remove every revoked device record of this account |
| `GET` | `/ws/v4/client` | browser session cookie | same-origin required | Browser/phone relay connection |
| `GET` | `/ws/v4/agent` | device access token | not required | Local agent relay connection |
| `GET` | `/moq/v5/client` | browser session cookie | same-origin required | v5 browser relay connection: MoQ draft-16 over QMux WebSocket (`qmux-01.moqt-16`) |
| `GET` | `/moq/v5/agent` | device access token | not required | v5 native connector relay connection: MoQ draft-16 over QMux WebSocket (`qmux-01.moqt-16`) |
| `GET` | `/api/remote/devices/:deviceID/sessions/:sessionID/messages/:messageID` | browser session cookie | same-origin required | Read one projected message |
| `GET` | `/api/remote/devices/:deviceID/sessions/:sessionID/attachments/:digest` | browser session cookie | same-origin required | Read one Session attachment |
| `GET` | `/health` | none | not required | Database liveness probe |

`RemoteDeviceInfo.alias` is optional and nullable account-owned metadata. An alias is a trimmed single-line string of 1–48 characters; null clears it. Device `name` remains the real hostname. Alias requests accept only `alias`, never an owner, hostname, or replacement identity. The update is conditional on the stable device ID, authenticated owner, and absence of revocation in one database statement. Unknown, foreign, and revoked devices return the same `404`; absent or expired browser authentication returns `401`, failed origin checks return `403`, malformed input returns `400`, and methods other than PATCH return `405`. Device credentials do not authorize this route. Reads through `/api/me` and `/api/devices` expose the canonical alias only to the owning account. Saving an alias does not change credentials, presence, enrollment, or relay connections.

The web client displays the canonical alias, or the hostname when it is absent or null, on every machine surface. It never reads or imports browser-local alias storage. Saves retain the reported name until acknowledged, preserve the draft on failure, and are not replayed automatically. Other clients obtain updated names through their account reads; alias changes do not create a relay notification or a polling loop.

Every WebSocket connection is authenticated. Browser sign-in, enrollment, device
challenge/token exchange, and liveness retain the explicit authentication rules in
the table. Incoming MCP resources, MCP OAuth, discovery, and Events routes are not
served; unmatched worker-owned paths return JSON `404`.

Static assets are served from the web lane's build (`apps/web/dist`) through the
`ASSETS` binding with `not_found_handling: single-page-application`. Routing is
explicit, not navigation-header dependent:

- `run_worker_first` covers `/api`, `/api/*`, `/ws`, `/ws/*`, `/health`, `/`,
  `/remote`, `/remote/*`, `/docs`, `/docs/*`, `/changelog`, `/changelog/*`,
  `/.well-known`, and `/.well-known/*`, so
  the worker always sees relay and HTML entry routes first. API, auth, and relay
  routes can therefore never be replaced by the SPA fallback, including for a
  top-level browser navigation to an API path.
- Every path under the `/api`, `/ws`, `/.well-known`, and `/health` prefixes belongs to the worker,
  matched or not: an unmatched one returns a JSON `404` (never the SPA shell), so a
  client that expects JSON never receives HTML.
- The worker delegates every path it does not own to `ASSETS`, and the asset layer
  rewrites an unmatched path to `/index.html` (`200`), which is what makes public
  deep links such as `/remote/session/<id>` work. Hashed assets under `/assets/`
  are not in `run_worker_first` and are served directly by the asset layer.
- Hashed assets under `/assets/` are not in `run_worker_first` and are served
  directly by the asset layer, without a Worker invocation.

Every response the worker generates or delegates carries baseline security
headers: `x-content-type-options: nosniff`, `referrer-policy:
strict-origin-when-cross-origin`, `x-frame-options: DENY`,
`cross-origin-opener-policy: same-origin`, `permissions-policy: camera=(),
microphone=(), geolocation=()`, and
`strict-transport-security: max-age=31536000; includeSubDomains`. Existing origin
headers (content type, cache control, ETag) are preserved, and the relay upgrade
response is returned untouched. A `Content-Security-Policy` for the SPA itself is
the web lane's call, because it depends on the app's inline styles, fonts, and
connect targets; if that lane adds one it belongs in a `_headers` file next to the
built assets (the current build has none).

Origin policy (browsers omit `Origin` on ordinary same-origin `GET`, and
JavaScript cannot set it):

- Read-only account `GET` routes do not require `Origin` and do not mutate state. Session content reads require a matching `Origin`, or `Sec-Fetch-Site: same-origin` when the browser omits `Origin`. An explicit cross-site request is rejected.
- Mutating cookie-authenticated routes (`POST /api/auth/session/refresh`,
  `POST /api/auth/logout`, `POST /api/devices/enrollments`,
  `POST /api/auth/invite`, `POST /api/auth/key`,
  `POST /api/devices/:deviceID/revoke`, `DELETE /api/devices/:deviceID`,
  `DELETE /api/devices/revoked`) require a present, exactly matching
  `Origin` (`https://<host>` for `https`, `http://<host>` on localhost
  development) and additionally reject `Sec-Fetch-Site: cross-site`.
- Browser WebSocket upgrades at `/ws/v4/client` and `/moq/v5/client` require an exact same-origin
  `Origin`; a missing `Origin` is rejected.
- `/api/auth/google/start` and `/api/auth/google/callback` are navigations and
  require no `Origin`; they are protected by the one-use transaction cookie,
  `state`, PKCE, and the ID token binding.
- Agent routes (`POST /api/devices/enroll|challenge|token|refresh`, `/ws/v4/agent`, `/moq/v5/agent`)
  carry no browser cookie and never require an `Origin`; they are rate limited.

`GET /api/*` responses and authentication responses are `Cache-Control: no-store`. No `GET` route writes
cookies: browser session rotation is only `POST /api/auth/session/refresh`.

## 2. Authentication

### 2.1 Browser (Google OIDC, authorization code + PKCE)

1. `GET /api/auth/google/start` generates `state`, `nonce`, and a PKCE verifier,
   stores them in `oauth_transaction` keyed by the SHA-256 hash of a random
   `yc_oauth` cookie value, and redirects to Google with
   `response_type=code`, `code_challenge_method=S256`, `scope=openid email profile`.
   `redirect_after` must be a same-origin path beginning with `/remote`; anything
   else falls back to `/remote/`.
2. `GET /api/auth/google/callback` requires the `yc_oauth` cookie and consumes the
   transaction exactly once. A `state` mismatch also consumes the transaction, so
   state cannot be guessed repeatedly. It exchanges the code with the verifier and
   validates the returned `id_token`:

   - `alg` is `RS256` and the `kid` resolves through the bounded Google JWKS cache.
   - Signature verifies against the JWKS key.
   - `iss` is `accounts.google.com` or `https://accounts.google.com`.
   - `aud` equals the configured client ID; `azp`, when present, also equals it.
   - `exp` is present and strictly in the future; `iat` is present and not in the
     future beyond clock skew; `nbf` when present is not in the future.
   - `nonce` equals the value bound to the transaction.
   - `sub` is a non-empty string.

   - The account is admitted only when the normalized `email` claim exactly
     matches an entry in the server-only `GOOGLE_ALLOWED_EMAILS` allowlist and the
     token asserts `email_verified === true`. A missing or empty allowlist denies
     every account. Matching is `trim()` + lowercase, exact: no wildcards, no
     domain suffixes, no substring matches. Ownership is still the issuer/subject
     pair; the email is only an admission check and is never stored as identity.

   Failures, including an unapproved or unverified account, redirect to
   `/remote/?auth=error` with no provider detail, and no configured address is
   ever returned, logged, or emitted. Success mints a browser session and sets the
   `yc_session` cookie.
3. Browser sessions are opaque 32-byte tokens; only the SHA-256 hash is stored.
   They expire after 30 days and are revoked on logout. Rotation past half life
   happens only on `POST /api/auth/session/refresh`; `GET /api/me` stays
   read-only so a `GET` cannot write a cookie.
4. `POST /api/auth/logout`, session expiry, and device revocation all close the
   affected live relay sockets, including a socket that is only receiving session
   events. Expiry is enforced proactively by a Durable Object alarm scheduled at
   the earliest credential expiry, not only when the next command arrives.

Cookie attributes: `HttpOnly; Secure; SameSite=Lax; Path=/` (`yc_session`) and
`HttpOnly; Secure; SameSite=Lax; Path=/api/auth` (`yc_oauth`). Cookies carry
bearer-equivalent authority; never log or echo them. No credential appears in a
URL sent to the server. A one-use invite token is carried only in the fragment
of `/remote/invite#<token>`; the page removes the fragment from browser history
before redemption. Fragments are never transmitted in HTTP requests or Referer.
The agent token travels in `Authorization: Bearer`, the browser credential in
a cookie, and the `?device=` query carries an opaque device identifier that is
always re-checked for ownership.

### 2.1a Invite and access-key sign-in

An operator whose `ADMIN_API_KEY` has at least 32 characters authenticates to
`/api/admin/*` with a timing-safely checked bearer value. Missing configuration
returns `404`; missing or wrong credentials return `401`, and failed attempts are
rate-limited per client address. Admin routes use no cookies or CORS. Creation
accepts an optional trimmed 1–64-character label and returns `{ id, url, label,
createdAt }` once. Listing returns newest-first `{ invites: [{ id, label,
createdAt, redeemedAt }] }` without secrets; pending `redeemedAt` is `null`.

The invite token is 32 random bytes encoded as base64url. The recipient opens
`/remote/invite#<token>` and presses **Accept invite** to redeem; loading the
page never redeems. The Worker atomically creates a separate owner, consumes the
token, stores a hash of the 20-byte access key, and creates a 30-day browser
session. It returns the grouped access key exactly once; unknown, used, or
deleted invites return a generic `404`. The owner can sign in from another
device with the 32-character Crockford base32 key, formatted as eight groups of
four. Input is uppercased, whitespace and hyphens are removed, and `O` maps to
`0` while `I` and `L` map to `1`; malformed or deleted keys return `401`.
Both browser routes require same-origin requests, are rate-limited per client
address, and revoke a presented prior browser session before setting the new
cookie. Every response uses `Cache-Control: no-store`. Only SHA-256 hashes of
invite tokens, access keys, and browser session tokens are stored.

Deleting an invite closes every client and agent socket on its owner's devices,
then atomically removes the invite and user. User deletion cascades to browser
sessions, identity, devices, device credentials, enrollments, and push
subscriptions; associated OAuth transactions are removed as well. Access is
invalid everywhere afterward. Another invite creates a new independent owner.

### 2.2 Device enrollment (one use)

1. An authenticated browser calls `POST /api/devices/enrollments` and receives
   `{ enrollmentID, code, expiresAt }`. `code` is shown once, is stored only as a
   SHA-256 hash, and expires after 10 minutes.
2. The local agent generates an ECDSA P-256 keypair, keeps the private key on the
   device, and calls `POST /api/devices/enroll` with
   `{ enrollmentID, code, name, publicKey }` where `publicKey` is
   `{ kty: "EC", crv: "P-256", x, y }` (unpadded base64url, 32-byte coordinates).
3. Consumption atomically updates `enrollment` where `consumed_at IS NULL AND
   expires_at > now`; a second attempt with the same code fails. A wrong code does
   not consume the enrollment, and the endpoint is rate limited.

### 2.3 Device credentials (challenge signing, rotated)

1. `POST /api/devices/challenge` with `{ deviceID }` returns
   `{ challengeID, nonce, expiresAt }`. Challenges are one-use and expire after 2
   minutes. Unknown and revoked devices return the same generic failure so the
   endpoint does not disclose device existence.
2. The device signs `deviceSignaturePayload(challengeID, nonce)` —
   exactly `"ycoding-device-v1\n<challengeID>\n<nonce>"` — with ECDSA P-256 /
   SHA-256 and sends `POST /api/devices/token` with
   `{ deviceID, challengeID, signature }`. The signature is the raw
   `r || s` 64-byte ECDSA value in unpadded base64url.
3. Success consumes the challenge, validates the signature against the stored
   public key, records `last_seen_at`, and returns
   `{ accessToken, accessExpiresAt, refreshToken, refreshExpiresAt }` (access 10
   minutes, refresh 30 days; both stored as hashes only). A replay of the same
   challenge or signature fails because the challenge is consumed.
4. `POST /api/devices/refresh` rotates: the presented refresh credential is
   revoked atomically with issuing the new pair. A revoked device, revoked
   credential, expired credential, or a non-refresh credential all fail.
5. `POST /api/devices/:deviceID/revoke` (browser owner only) marks the device
   revoked, revokes its credentials, and notifies the device's Durable Object to
   close the agent and client sockets.
6. `DELETE /api/devices/:deviceID` (browser owner only) removes that revoked
   device record in one batch with its credentials, challenges, and linked
   enrollment records, and answers `204`. The caller's own active device answers
   `409` (revoke it first); an unknown, foreign, or already removed device answers
   `204` without a change. `DELETE /api/devices/revoked` removes every revoked
   device record of the owner the same way.

### 2.4 Authorization invariant

Every browser relay command path requires an authenticated owner, an authenticated device
owned by that account, a non-revoked device, and a live browser session. The local
agent resolves scoped Session IDs against its backend before execution. The relay
checks session expiry and applies the bounded D1 revalidation policy below rather
than trusting the connection's upgrade state for its lifetime.

## 3. Relay transport

### 3.1 Connections

- `/ws/v4/client` and `/moq/v5/client` require a valid browser session cookie, a present same-origin `Origin`, and a `device` query that names a non-revoked device belonging to the signed-in owner.
- `/ws/v4/agent` and `/moq/v5/agent` require `Authorization: Bearer <accessToken>`. The token must be an unexpired, unrevoked `access` credential for a non-revoked device.
- A v5 upgrade must offer exactly `Sec-WebSocket-Protocol: qmux-01.moqt-16`; the `101` response selects exactly that token. Any other offer, including a list that contains it, returns `400` before authentication and no socket is created. v4 upgrades offer no subprotocol.
- The Worker derives the owner and device from authorization. Version 4 uses the existing `<ownerID>:<deviceID>` Durable Object; version 5 uses `v5:<ownerID>:<deviceID>`. Neither object pairs peers or forwards frames across versions. Missing or unsupported versions, including the raw-protobuf paths `/ws/v5/client` and `/ws/v5/agent`, return `404` before upgrade.
- The worker strips every inbound `x-ycoding-*` header and re-derives trusted relay
  headers itself. Browser-supplied internal headers are never honored.
- Device access tokens cannot authenticate a client socket. Browser cookies cannot authenticate an agent socket. Missing or invalid authentication returns `401`; a missing or foreign client `Origin` and a device belonging to another owner return `403`.
- One agent connection is authoritative per device and relay version. The relay refuses a competing
  connection while the current agent is live. An agent that has gone stale can be replaced; the
  relay closes its old connection with `1012`.
- Browser-session logout and rotation, and device revocation, push a close to every
  Durable Object the owner may hold sockets in. Both versions are notified for each owned device.
- Revocation is also enforced without the push: a restored connection re-validates
  authority when the object wakes. Commands and Session-event delivery reuse a
  successful session/device check for at most `5s`. Status and every notice fanout
  freshly validate each recipient and recheck connection ownership and expiry
  after the lookup. Browser-session revocation or expiry closes the recipient
  (`4401`); a failed fresh authority lookup closes it with retryable `1011` and
  sends no status or notice frame. An authority lookup failure does not mark
  notice storage unavailable.

### 3.1a Binary v5

Each v5 relay socket is one MoQ Transport draft-16 session over QMux WebSocket, as specified in [`specs/moq-transport.md`](../../specs/moq-transport.md). The runtime connector and the browser are initiators; the relay is the responder on both legs and starts its carrier when it accepts the upgrade. Each MoQ object carries exactly one complete binary `ycoding.v5.Frame`. The relay terminates MoQ per socket, applies v5 authorization and forwarding to the decoded Frames, and encodes every outgoing Frame onto the other leg's carrier; it never forwards MoQ objects opaquely. The carrier queues Frames until the peer's subscription is accepted; handing a Frame to the carrier is not v5 consumption, and v5 credits remain the only delivery authority.

The canonical connection rules, roles and operations are defined by `packages/protocol/src/v5` and the matching Rust protocol. The relay rejects a text WebSocket message, a carrier failure, a malformed Frame and invalid version or role negotiation before dispatching an operation: it sends the QMux `CONNECTION_CLOSE` for the v5 application-protocol close (`1008` before establishment, `1002` after) and then closes the WebSocket with that code. A v5 close with code `c` is sent as QMux `CONNECTION_CLOSE` with application error `c + 64`; the relay closes the WebSocket with `c` 250 ms later unless the peer closes first, and ignores further input on that socket. A peer's QMux close is answered with the relay's QMux close and handled as that peer's WebSocket close. The v4 socket rejects binary frames and retains the JSON contract below.

The relay Durable Object keeps v5 sockets across hibernation. Each socket's attachment holds its identity and its MoQ carrier state, and, when every forward has settled and no carrier is pending, the relay snapshot of that generation. A carrier is pending while it holds a partially received record or object, output blocked by flow control, or Frames queued before the peer subscribed; the relay treats that as work in progress and keeps a one-second retry timer armed so the object stays awake until the carrier drains. The serialized attachment is measured before it is stored and must fit the platform limit of 16,384 bytes; a relay snapshot that does not fit leaves only the identity and carrier state. A wake restores each carrier from its attachment and continues the original sockets. A wake that finds no restorable relay snapshot, or a carrier with pending or inconsistent state, closes the affected sockets with `1012`.

The relay forwards the sessionless Dots operations `dots.get`, `dots.set`, `dots.attach`, `dots.detach` and `dots.remove` between the browser and the connector. The conversation operations (`dots.threads`, `dots.task.updates`, `dots.thread.*` and `dots.resume`) are not remote-client operations; a browser that requests one is closed with `1002` and the connector never receives it.

An authorized Session unsubscribe retires only that socket’s interest. It succeeds when the stream has already ended. An active subscription must match the requested Session. The client accepts frames already in flight until the successful unsubscribe reply, including the stream’s final event batch and StreamEnd.

The v5 frame and Hello or Ready body must name the same contract revision as the receiving peer. A revision mismatch closes the socket before dispatch and reports the local and peer versions. The authenticated role must also match. Peers that differ only in contract digest connect and log the two digests once per connection. Add optional fields and operations within a revision without changing existing wire shapes. Unknown optional fields are ignored. An unknown operation or request variant returns a typed `unknown_operation` error for that request and leaves the socket available for other operations.

A v5 message or attachment read starts on the authenticated WebSocket as `session.message` or `session.attachment.read`. An HTTP bulk declaration carries a connection epoch, request ID and transfer ID. The browser sends those values as `connectionEpoch`, `requestID` and `transferID` on the matching Session content URL. Each value must occur once. The binary relay validates the declaration against the live connection, browser session, device, Session and content ID. A request with incomplete or invalid selectors never falls back to v4. Requests without any of those selectors retain the v4 JSON read behavior.

A Web attachment read upgrades `GET /api/remote/devices/{deviceID}/sessions/{sessionID}/attachments/{digest}` with the same three selectors. The browser offers only `Sec-WebSocket-Protocol: qmux-01.moqt-16` and requires that exact token in the `101` response. The upgrade uses the same-origin browser session cookie and `Origin`, not an agent credential. The upgrade and HTTP body compete for a single live attachment admission. A different owner cannot open it, and a stale or occupied admission returns `409` without a socket. Existing HTTP callers keep their body route; the browser's MoQ reader does not fall back to it.

After draft-16 SETUP, the browser subscribes to namespace `ycoding/attachment` and the track named by the client-side `transferID`. Group `0`, subgroup `0`, contains the attachment bytes in consecutive object order. The v5 bulk reader starts after the relay accepts the subscription and returns v5 consumption credit on the original control socket. The v5 declaration supplies length and MIME type. The reader waits for a clean MoQ group FIN, successful publisher termination, the exact declared byte count, and successful v5 `BulkEnd` before giving the image to the app. Closing the MoQ socket after clean EOF does not cancel v5 settlement. An interruption before EOF, cancellation, or Durable Object eviction retires the pending transfer. A fresh `session.attachment.read` gets new request and transfer selectors. The browser never reopens the old binding or replays a sent command write. Agent attachment declarations and pieces still use the authenticated v5 control socket.

`GET /api/me` and `GET /api/devices` return v4 `online` status by default. `?relay=5` selects v5 presence with the same response schema.

### 3.2 JSON v4 envelope

Version 4 uses one JSON object per WebSocket frame, discriminated by `type`.

| `type` | Direction | Shape |
| --- | --- | --- |
| `request` | client → relay → agent | `{ type:"request", id, operation, sessionID?, input? }` |
| `response` | agent → relay → client | `{ type:"response", id, ok:true, value, chunk? }` or `{ type:"response", id, ok:false, error:{ code, message } }` |
| `event` | agent → relay → clients | `{ type:"event", sessionID, event }` |
| `events` | agent → relay → clients | `{ type:"events", sessionID, events:[event,...] }` (1–64 entries) |
| `sessions` | agent → relay → clients | `{ type:"sessions" }` |
| `status` | agent → relay → clients | `{ type:"status", running:[rootSessionID,...], attention:[rootSessionID,...], outstanding?:[rootSessionID,...], failed?:[rootSessionID,...] }` |
| `completions` | agent → relay only | `{ type:"completions", data:[{ id, seq, created, sessionID },...], more:boolean }` |
| `request` (`notice.subscribe`, `notice.list`, `notice.read`, `notice.readAll`) | client → relay | `{ type:"request", id, operation, input? }`; answered by the relay itself, never forwarded to the agent |
| `notice.added` | relay → subscribed clients | `{ type:"notice.added", notices:[Notice,...], total }` (1–100 entries) |
| `notice.removed` | relay → subscribed clients | `{ type:"notice.removed", ids:[noticeID,...], total }` |
| `notice.cleared` | relay → subscribed clients | `{ type:"notice.cleared" }` |
| `notice.unavailable` | relay → subscribed clients | `{ type:"notice.unavailable" }` |
| `notice.offline` | relay → subscribed clients | `{ type:"notice.offline", at }` (confirmed machine outage; `at` is the agent's close time) |
| `notice.offline` | relay → the requesting client | `{ type:"notice.offline", at }` (no agent right now; `at` is the relay clock when it found none); sent before the `1012` close, never raises an alert |
| `notice.present` | relay → one subscribed client per browser | `{ type:"notice.present", items:[{ kind:"notice", notice:Notice } \| { kind:"offline", at },...] }` (1–100 unique items; the only frame that raises a page System alert) |
| `cancel` | client → relay; relay → agent | client: `{ type:"cancel", id }` with the client's own request `id`; agent: `{ type:"cancel", id }` with the relay-generated request ID |
| `priority` | client → relay; relay → agent | client: `{ type:"priority", mode:"interactive"\|"background" }`; agent: `{ type:"priority", clientID, mode }` |
| `subscriptions` | relay → agent | `{ type:"subscriptions", clientID, sessionIDs:[...] }` |
| `ping` | either direction | `{ type:"ping" }` |
| `pong` | either direction | `{ type:"pong" }` |

`id` is a client-generated correlation ID matching `^[A-Za-z0-9_-]{1,64}$`.
`operation` is one of the fixed operations in section 3.4. `sessionID` matches
`^ses[A-Za-z0-9_-]+$` (≤128 chars). `input`, when present, is a JSON object; the
relay forwards it verbatim and does not interpret it. `event` is forwarded
verbatim as the local `packages/protocol` event payload; each `events` entry is
one such payload.

Relay rules:

- **Correlation IDs are translated.** Two clients may legitimately use the same
  `id`. The relay rewrites each client request to a fresh, relay-generated ID
  before forwarding, and rewrites the matching agent response back to the
  originating client's ID. Agents therefore never see colliding IDs, and a
  response is delivered only to the client that issued the corresponding request.
  Unknown or already-settled IDs are dropped.
- `event` and `events` frames are delivered only to clients subscribed to that
  `sessionID`, unchanged, after the same authority check. A batch is one frame
  for one session and is never split or merged by the relay.
- `cancel` from a client removes that client's own in-flight request whose client
  `id` matches, then sends the agent `cancel` with the relay-generated ID. Lookup
  is scoped to the sending connection, so a client never cancels another client's
  request even when both use the same `id`. The relay does not answer a
  `cancel`, ignores an unknown or settled `id`, and drops any later agent
  response for the cancelled request. A `cancel` counts against the client
  request rate.
- `priority` from a client sets that connection's mode (default `interactive`),
  which persists across relay hibernation. The relay forwards it to the agent as
  `{ type:"priority", clientID, mode }` using the connection ID that `subscriptions`
  uses. When the agent connects, and when a client attaches, the relay sends a
  `background` client's `priority` right after its `subscriptions` snapshot. The
  relay sends no `priority` frame for a detached client; the empty
  `subscriptions` snapshot is the agent's signal to drop that client. Agents and
  clients that send a frame kind not valid for their role are closed with `1003`.
- `sessions` is a bounded invalidation, never an inventory. The client responds by
  rereading the Session groups and the selected group's first `session.list` page.
  The agent sends it for membership and list-metadata changes, not for activity
  that only advances a Session's updated time.
- `status` reports root families with foreground execution or a live background
  shell, roots needing human attention, and
  optional `outstanding` roots with non-executing work. An absent `outstanding`
  means none. It includes admitted inputs, background shell notices, active
  subagent tasks or undelivered parent notices, and active goals, excluding roots
  already in `running`. Attention includes pending human requests and the latest
  failed execution in a family until any member starts another execution.
  Optional `failed` lists the attention roots whose only reason is that failed
  execution, so every `failed` ID is also in `attention`; a root with a pending
  human request is never in `failed`. An absent `failed` means none.
  Each list contains unique Session IDs and at
  most 500 entries. The agent sends it on connection and coalesces changed
  execution/request/work state to at most one later frame per 250 ms. The relay
  validates and broadcasts it unchanged to each device client; a new client
  receives the latest frame from the live agent. Execution-only changes read
  the aggregate outstanding-work read's `running` set without rescanning
  pending requests; request transitions and inventory changes refresh the
  pending-request set before publishing. The connector reads persisted failed
  state on connect and updates it from execution start/failure events afterward.

- `completions` carries at most 200 explicit accepted work receipts per frame.
  Each receipt has a bounded `evt_` ID, positive safe-integer per-Session `seq`,
  nonnegative safe-integer epoch-millisecond `created`, and a bounded root
  `sessionID`; a frame cannot repeat a Session. Neither browser requests nor
  relay-to-browser frames accept this envelope. The connector obtains receipts
  from authenticated `GET /api/session/completions`, never from transcript text
  or idle status. It sends every page in Session-ID order, sets `more` while a
  next page exists, and sends a final frame even for an empty read. Connection
  opens, local event-stream recovery, explicit `session.work.completed` events,
  and periodic inventory refreshes synchronize receipts. Reads and queued sends
  are fenced to their connection opening; failed reads or sends retry from the
  first page without declaring a partial synchronization complete. Only the
  latest accepted receipt per root is reconciled after an interruption.

- The client's registered subscription is updated when a `session.subscribe` or
  `session.unsubscribe` response succeeds.
- The relay is the only per-client subscription authority. After each successful
  subscription settlement it sends that client's complete bounded snapshot to the
  agent. An empty snapshot deletes the client from the agent's derived index.
- Agent attach sends one snapshot for every live authorized browser client,
  including clients restored from Durable Object attachments. Browser attach sends
  its current snapshot when an agent is already present. Detach, expiry, logout,
  and revocation send an empty snapshot before removing the client. A response that
  arrives after detach has no pending correlation and cannot recreate interest.
- Hibernation restoration completes before new upgrades or messages are admitted.
  It restores the surviving agent first, then sends an empty snapshot for every
  restored browser rejected for expiry, authorization, or invalid subscriptions.
- The agent parses `subscriptions` only on its relay-control surface; the browser
  parser rejects the frame. It clears the derived per-client index whenever the
  relay connection closes or opens, then forwards an event only when the union of
  current snapshots contains that Session. Subscribe and unsubscribe operations
  validate backend Session access but do not mutate an independent local refcount.
- The agent serializes all outbound frames at least 25 ms apart, leaving room
  under the relay's 500-message-per-10-second window for heartbeats and control
  traffic. A burst of up to 4,096 live events waits in the agent's bounded
  authorization queue; if that bound is exceeded, the agent reconnects for
  client snapshot and history reconciliation. Status changes are sent separately
  from that event queue and a failed status send remains eligible for the next read.
- In-flight requests per client are capped; a client disconnect drops its pending
  requests, and the client must treat those outcomes as unknown.

Web Push subscribes only through cookie-authenticated, same-origin HTTP writes.
Endpoints must use HTTPS on `fcm.googleapis.com`,
`updates.push.services.mozilla.com`, `web.push.apple.com`, a subdomain of
`push.apple.com`, or a subdomain of `notify.windows.com`; URL credentials,
nonstandard ports, and fragments are rejected. `p256dh` is an uncompressed
65-byte P-256 public point and `auth` is 16 bytes, both unpadded base64url.
Each subscription belongs to the verified browser session that wrote it, taken
only from the request's session cookie, never from the request body. Registration
and renewal check that the account and browser session remain live in the same
transaction as every mutation. Expiry, revocation, or rotation during request
processing returns `401` without changing any subscription. A browser holds at
most one subscription. Registering or renewing replaces that browser's
previous subscription in the same transaction, and registering an endpoint
another browser holds moves it to the registering browser. Rotating a browser
session moves its subscription to the replacement session in the transaction
that installs it. An account retains at most ten subscriptions; a new one
evicts the oldest. The relay stores only endpoint, browser encryption keys,
account owner, owning browser session, created time, consecutive failures, the
last test-alert time, the subscription's System categories, and its optional
coordination filter as JSON in the nullable `coordination_filter` column
(migration `0009_push_coordination_filter.sql`; existing rows read `NULL`, meaning
no coordination filter). It deletes a 404/410 endpoint or one that
reaches five other failed deliveries.

`categories` is `{ "agent-completed", "approval-requested", "machine-offline" }`,
each a boolean and all three required. Each subscription receives only the
categories it enabled; the browser sends its System switches when it enables
push, on every workspace load, and whenever a System switch changes, and reports
a failed update as unsaved. A renewal `{ endpoint, keys, replaces }` comes from the
service worker when the browser replaces a subscription: the relay copies the
replaced subscription's categories to the new endpoint, assigns it to the
renewing browser session, and deletes the replaced row atomically; when the
replaced row is gone it answers `404` and stores
nothing, so the next workspace load registers the active subscription with that
browser's own choices. Exactly one of `categories` or `replaces` is present. A
browser that replaces its subscription without reporting the replaced one sends
no renewal; that browser receives no closed-app push until YCoding next loads in
it and registers the active subscription, which replaces the unreported old
endpoint.

A registration may also carry `coordinationFilter: { scope, sessionIDs?, categories? }`,
where `scope` is `all`, `coordinators`, or `selected`, `sessionIDs` holds at most 128
Master root Session IDs, and `categories` holds at most the five values
`question`, `permission`, `review`, `failure`, and `completion`. Re-registering
without the filter clears it; a renewal keeps the replaced subscription's filter.
The filter narrows external push delivery only and never changes native pending
reviews or controls. The connector attaches backend-verified `coordinatorSessionIDs`
to status details, completion receipts, and blocked frames only when the frame's
source Session itself is a Project's Master in `coordination.list`, carrying
that Session's own ID; member and unrelated sources carry no attribution. The relay
copies that attribution onto its push events and never accepts it from a browser.
An absent `categories` allows every mapped category and an empty array
mutes all of them: `agent-completed` maps to `completion`, an approval need of
`question`, `permission`, or `review` maps to itself, `blocked` maps to `review`,
and `failed` or `lost` map to `failure`. Both restricted scopes require the source
Session itself to be a verified Master: scope `selected` additionally requires
that exact source ID to be selected (an empty selection notifies none), and any
scope other than `all` withholds delivery when a Session source has no verified
coordinator attribution. Machine-level notifications without a Session source keep
their separate policy. A stored filter that no longer parses reads as an empty
selection, never as `all`.

`POST /api/admin/push/test` requires the configured admin Bearer credential and
accepts exactly `{ accountID, endpoint }` for an existing registered pair. The
endpoint must pass the same HTTPS push-host allowlist as registration. It sends
one push with plaintext `{ category: "test" }`, TTL 60, high urgency, and no
Topic, using only stored encryption keys. Browser cookies cannot authorize the
route. It admits one test per subscription per 60 seconds, including failed
delivery attempts; it never sends to an arbitrary destination or broadcasts.
The answer is `{ outcome: "accepted" | "rejected" | "expired", status }` with the
push service's HTTP status, or `{ outcome: "unreachable" }` when no response
arrived within the 10-second delivery deadline. `expired` (404/410) deletes the subscription. Acceptance means the push
service took the message, not that the device displayed it.

The first `status` frame after agent connect or Durable Object restore is a
silent attention baseline. Later newly attentive roots emit `approval-requested`.
Work-finished notices come only from accepted `completions` receipts. The first
receipt synchronization is silent through its first `more:false` frame. The
Durable Object persists that initialization marker and a per-Session sequence
high-water mark. Each newer received receipt atomically advances its mark and
inserts an `agent-completed` notice before push dispatch. Duplicate or older
receipts, reconnects, process restarts, and reading or clearing notices cannot
replay that completion. Failed storage rolls back both changes, reports notice
sync unavailability, and leaves the receipt retryable; no completion push is
sent without its stored notice. Running, outstanding, and transcript transitions
never create work-finished notices.
The push plaintext has only `{ category, sessionID, deviceID, noticeID? }`;
`noticeID` names the stored notice and is absent only when notice storage failed.
Browsers tag a notice alert `ycoding-<deviceID>-<noticeID>`, so the page alert
and the push for one notice replace each other while each new notice alerts on
its own. Machine offline uses `{ category: "machine-offline", deviceID, offlineAt }`
and the tag `ycoding-<deviceID>-offline-<offlineAt>`, where `offlineAt` is the close
time stored in the confirmed offline check. Every plaintext is encrypted using RFC 8291
`aes128gcm` and authenticated using RFC 8292 ES256 VAPID. The JWT audience is
the endpoint origin and expires within twelve hours. Approval uses TTL 3600
and high urgency; completed work uses TTL 600 and normal urgency; machine offline
uses TTL 3600 and normal urgency. A Topic of at most 32 base64url characters
derived from the Session ID (device ID for machine offline) and category
collapses repeats that the push service has not delivered yet.

When the authoritative agent connection for a device closes for any reason, the
relay stores one pending offline check in the device's Durable Object storage
and sets its alarm `RemoteLimits.agentOfflineConfirmMs` (40 s, two agent
heartbeat intervals) later. Any agent connection that attaches for that device
before then deletes the check, so credential rotation, frame-bound recycling,
and a short network drop raise nothing whatever close code the agent used. A
browser closing, a replaced agent's late close, and a reconnect snapshot never
create a check. When the alarm finds the check due and no agent attached, it
reads the device's authority while keeping the check, so a failed read leaves
the check for the alarm's retry. It then deletes the check unless an agent
attached or another confirmation settled it during the read, and, if the device
is still active, sends `notice.offline` with the check's close time to every
notice-subscribed browser of that device and one `machine-offline` push to each
subscription that enabled it. That frame adds the in-app entry only; its System
alert follows the presentation rule in section 3.2a, so one outage raises at most
one alert per browser while a later outage alerts again. The check
survives hibernation, and a close delivered after a wake still counts.

`notice.offline` has two meanings, told apart by when it arrives. The notice sent
after the 40 s check means the outage is confirmed; it is the only path that
sends a push and the only one that can raise a System alert. A client request
that reaches the relay while no agent is attached gets one `notice.offline` on
its own connection, with `at` set to the relay clock at that moment, and then the
relay closes that connection with `1012`. That notice means only "no agent right
now": it reaches no other browser, sends no push, raises no alert, and creates no
offline check. A client that receives it stops reconnecting on its own schedule
and retries on a capped backoff, on a visible page, on network return, or on an
explicit refresh, and treats the machine as reachable only after the agent
answers a request.

The relay drops pushes beyond twenty events per device per minute, machine
offline included, and never waits for delivery before forwarding status frames. Notice storage is
independent of this push limit.

### 3.2a Device notices

The relay keeps one unread notice log per device and shares it with every browser
of that device's owner. A `Notice` is `{ id, category, sessionID, createdAt }` with
`category` `approval-requested` or `agent-completed`, a positive monotonic
`ntc_<sequence>` id, and `createdAt` in epoch milliseconds. The log holds ids,
categories, Session IDs, and times only; browsers resolve titles themselves.
Each notice occupies a row in the device's SQLite-backed Durable Object storage.
No age limit, count limit, or push-rate limit removes or suppresses stored notices.
Deleting the device deletes its log.

- A connection receives no notice frame until it sends `notice.subscribe`
  (no `input`); the relay answers with the newest page `{ notices, next?, total, unavailable }`
  (at most 50 notices, newest first) and persists the opt-in on the connection,
  so a wake from hibernation still delivers additions and removals. The page is
  a read, never a new event: clients must not alert on it. `notice.list` requires
  `{ before: "ntc_<sequence>" }` and returns the next older page with the same
  shape; `next` is present only when an older page exists. The browser retains
  at most 200 synced rows and loads older pages on request.
- `notice.read` (`input: { ids }`, 1–100 unique ids) and `notice.readAll` (no
  `input`) remove notices. A read is idempotent: unknown or already removed ids are
  ignored, and the relay broadcasts `notice.removed` only for ids it removed.
  `notice.readAll` clears all rows in one operation and broadcasts `notice.cleared`.
  Nothing else removes a stored notice.
- Push delivery is separately limited to 20 transitions per device per minute.
  If a write fails, the relay broadcasts `notice.unavailable` and later page
  replies carry `unavailable: true`; existing rows remain readable and can be
  dismissed or cleared with `notice.readAll`. The browser shows a sync error
  rather than claiming all transitions were saved.
- System alerts have one owner per browser, where a browser is the relay-verified
  browser session behind its authentication cookie. For each new notice or
  confirmed outage the presenter is the earliest-attached notice-subscribed
  connection of that browser. When the event is pushed, the relay waits for the
  push outcomes, each naming the browser session that owns its subscription.
  Every push request is abandoned as `unreachable` when the push service has not
  answered within 10 seconds, and is never retried. A browser whose subscription
  the push service accepted keeps the alert with its service worker. Every other
  browser that had a presenter when the event was admitted, including one whose
  push is `unreachable`, one without a subscription, one whose push was not sent (its
  category is off), rejected, or expired, and every browser when the subscription
  read failed before any request, gets `notice.present` sent to its presenter at
  the time the outcomes settle. Every event beyond the push limit gets
  `notice.present` at once. Before sending a page fallback, the relay freshly
  validates the current presenter's session/device authority, including after
  asynchronous push settlement. A settled outcome with no attached subscribed
  connection in that browser is dropped, so a later tab never replays it. The
  relay keeps the event that admitted a push open until the outcomes settle and
  any fallback is sent. Browsers raise a System alert only from
  `notice.present`; `notice.added` and `notice.offline` update the in-app list
  only.
- Notice requests need the client's own authority (a live, unrevoked browser
  session for the device's owner) but no connected agent; a failed authority check
  closes the connection like any other request.
- Notice requests count toward the client request rate and are bounded by the
  client frame size; malformed notice frames or inputs are rejected by the strict
  parser before they reach the log.

Frames from one connection are processed strictly in arrival order. A frame that
awaits an authority check cannot let a later frame from the same peer overtake it,
so a client's requests reach the agent in the order they were sent (each carrying
its own relay-generated id) and a client's responses and events arrive in the
order the relay emitted them. Each connection owns its queue: queues drain
independently, a queue entry lives only as long as its queued frames, and a frame
that fails does not block the frames behind it. Ordering is per connection only —
nothing is promised across connections, between the two roles, or between a
response and unrelated events.

### 3.3 Bounded responses (no silent truncation)

A response whose JSON text exceeds the agent frame bound must be sent as ordered
chunks instead of being truncated or dropped:

```json
{"type":"response","id":"a","ok":true,"value":"<slice of the JSON text>","chunk":{"index":0,"last":false}}
```

`value` is a UTF-16 slice of the JSON text of the complete response value;
concatenating the slices in `index` order reproduces the exact text, which the
client parses once `last` is true. The relay enforces: at most
`maxChunksPerResponse` (64) chunks per response, indices starting at 0 and
increasing by exactly 1, no frame after `last`, and no chunk marker on a failed
response. A violation closes the agent with `1008`. `packages/remote` exports
`parseChunkedValue` for the client side.

Large `session.messages` results are chunked through the relay. `session.log`
(`session.log`) remains the incremental read via `after`.
`session.snapshot` reads the full projection when no window is requested, or
returns newest-first pages requested with `limit` (1–200) and an opaque `before`
cursor (at most 256 characters) in ascending message order. Each page includes
Session metadata, `sourceEpoch`, and a watermark read atomically with its
messages. The agent retries a window at smaller limits until its encoded
response fits 64 chunks; one message that cannot fit returns
`message_too_large`.

### 3.4 Operations (closed operation set)

The relay rejects anything outside this list with `unknown_operation`. The agent
validates the listed `input` fields and maps them onto local operations; workspace
grouping and Session-list filters are derived from backend metadata.

| Remote operation | Session-scoped | Local Protocol identifier | Local route | `input` fields |
| --- | --- | --- | --- | --- |
| `workspace.list` | no | `session.list`, `project.list`, `project.directories` | `GET /api/session`, `GET /api/project`, `GET /api/project/:projectID/directories` | `sessionsOnly?` |
| `workspace.catalog` | no | Location-scoped catalog reads | `GET /api/agent`, `/api/model`, `/api/model/default`, `/api/provider`, `/api/command`, `/api/skill`, `/api/reference`, `/api/mcp/resource` | `workspace` |
| `workspace.file.find` | no | `fs.find` | `GET /api/fs/find` | `workspace`, `query`, `limit?` |
| `session.list` | no | `session.list`, `session.active` | `GET /api/session`, `GET /api/session/active` | `limit?`, `order?`, `search?`, `searchFields?`, `workspace?`, `status?`, `parentID?`, `background?`, `cursor?` |
| `session.active` | no | `session.active` | `GET /api/session/active` | — |
| `usage.providers` | no | `providerUsage.list` | `GET /api/provider/usage` | `refresh?` boolean |
| `usage.summary` | no | `usage.get` | `GET /api/usage` | — |
| `usage.report` | no | `usage.report` | `GET /api/usage/report` | `group`, `timeZone?`, `from?`, `to?`, `offset?`, `limit?`, `sort?`, `order?` |
| `usage.dashboard` | no | `usage.dashboard` | `POST /api/usage/dashboard` | `daily?`, `monthly?`, `breakdown?` (each a `usage.report` input), `refresh?` boolean |
| `machine.keepAwake.get` | no | `keepAwake.get` | `GET /api/keep-awake` | — |
| `machine.keepAwake.set` | no | `keepAwake.set` | `PUT /api/keep-awake` | `enabled` boolean |
| `machine.autonomyDefaults.get` | no | `autonomyDefaults.get` | `GET /api/autonomy-defaults` | — |
| `machine.autonomyDefaults.set` | no | `autonomyDefaults.set` | `PUT /api/autonomy-defaults` | at least one of `permissions`, `guardrails`, `answers`; optional `acceptYolo` boolean |
| `machine.telemetry.consent.get` | no | `telemetry.consent.get` | `GET /api/server/telemetry/consent` | — |
| `machine.telemetry.consent.set` | no | `telemetry.consent.set` | `PUT /api/server/telemetry/consent` | exactly `enabled` boolean and `noticeVersion: 1` |
| `machine.latency.append` | no | `telemetry.append` | `POST /api/server/web-latency` | `samples` (1–20 bounded anonymous rows) |
| `machine.latency.list` | no | `telemetry.list` | `GET /api/server/web-latency` | `limit?` (1–200), `before?` (opaque, ≤256 chars) |
| `coordination.settings` | no | `coordination.settings` | `GET /api/coordination/settings` | — |
| `coordination.list` | no | `coordination.list` | `GET /api/coordination` | — |
| `coordination.create` | no | `coordination.create` | `POST /api/coordination` | `name`, `masterSessionID`, `memberSessionIDs` |
| `coordination.get` | no | `coordination.get` | `GET /api/coordination/:groupID` | `groupID` |
| `coordination.board` | no | `coordination.board` | `GET /api/coordination/:groupID/board` | `groupID` |
| `mcp.app.view` | yes | `mcp.app.view` | `GET /api/session/:sessionID/mcp/app` | `messageID`, `callID`; the App comes from the originating server and result. Clients cannot name a resource URI or invoke tools through this route. |
| `coordination.update` | no | `coordination.update` | `PATCH /api/coordination/:groupID` | `groupID`, `revision`, `name?`, `masterSessionID?`, `memberSessionIDs?`, `settings?` |
| `coordination.delete` | no | `coordination.delete` | `DELETE /api/coordination/:groupID` | `groupID` |
| `coordination.attach` | no | `coordination.attach` | `POST /api/coordination/:groupID/members` | `groupID`, `sessionID`, `ownerSessionID?` |
| `coordination.detach` | no | `coordination.detach` | `DELETE /api/coordination/:groupID/members/:sessionID` | `groupID`, `sessionID` |
| `session.status` | no | `session.active`, `session.outstanding`, pending Session permission/form/guardrail reads | Local active, outstanding-work, and pending-request GET routes | — |
| `session.get` | yes | `session.get` | `GET /api/session/:sessionID` | — |
| `session.delete` | yes | `session.remove` | `DELETE /api/session/:sessionID` | — |
| `session.messages` | yes | `message.list` | `GET /api/session/:sessionID/message` | — |
| `session.capturedChanges.list` | yes | `message.list` | Verified root and dispatched direct-child reads at their backend Locations | `cursor?` (opaque, at most 256 chars) |
| `session.compaction.list` | yes | `message.list` | `GET /api/session/:sessionID/message` at the verified Session Location | — |
| `session.compact` | yes | `session.compact` | `POST /api/session/:sessionID/compact` at the verified Session Location | `id` (`cmp_` prefix, at most 128 characters) |
| `session.snapshot` | yes | `session.snapshot` | `GET /api/session/:sessionID/snapshot` | `limit?` (1–200), `before?` (requires limit; at most 256 chars) |
| `session.pending.list` | yes | `session.pending.list` | `GET /api/session/:sessionID/pending` | — |
| `session.attachment.read` | yes | `session.attachment.read` | `GET /api/session/:sessionID/attachment/:digest` | `digest` (64 lowercase hex) |
| `session.message.stream` | yes | `session.message` | `GET /api/session/:sessionID/message/:messageID` | `messageID` (HTTP stream relay-internal request) |
| `session.todo.list` | yes | `session.todo.list` | `GET /api/session/:sessionID/todo` | — |
| `session.catalog` | yes | Location-scoped catalog reads | Same routes as `workspace.catalog` at the verified Session Location | — |
| `session.file.find` | yes | `fs.find` | `GET /api/fs/find` at the verified Session Location | `query`, `limit?` |
| `session.subagent.list` | yes | `session.subagent.list` | `GET /api/session/:parentID/subagent` | `cursor?` |
| `session.pin` | yes | `session.pin` | `POST /api/session/:sessionID/pin` | — |
| `session.unpin` | yes | `session.unpin` | `DELETE /api/session/:sessionID/pin` | — |
| `session.subagent.cancel` | yes | `session.subagent.cancel` | `POST /api/session/:parentID/subagent/:childID/cancel` | `childID` |
| `session.subagent.answer` | yes | `session.subagent.answer` | `POST /api/session/:parentID/subagent/:childID/question/:questionID/answer` | `childID`, `questionID`, `text` |
| `session.team.economics` | yes | `session.get`, `session.diagnostics` | Bounded child reads at each recorded Location | `sessionIDs` (1–15 unique direct managed children) |
| `session.team.shell.list` | yes | `shell.list` | `GET /api/shell` at up to 16 verified family Locations | — |
| `session.team.shell.kill` | yes | `shell.get`, `shell.remove` | `GET`, `DELETE /api/shell/:id` at the verified owner Location | `shellID` |
| `session.side-chat.list` | yes | `session.list` | `GET /api/session?parentID=:rootID` | `cursor?` |
| `session.side-chat.create` | yes | `session.create`, `session.snapshot`, `session.synthetic` | `POST /api/session`, `GET /api/session/:rootID/snapshot`, `POST /api/session/:id/synthetic` | `id` |
| `session.family.activity` | yes | `session.active`, `session.snapshot` | `GET /api/session/active`, bounded `GET /api/session/:sessionID/snapshot` for executing members only | `sessionIDs` (zero to 15 unique direct child IDs) |
| `session.log` | yes | `session.log` | `GET /api/experimental/session/:sessionID/log` | `after?` |
| `session.subscribe` | yes | `event.subscribe` | `GET /api/event` (SSE) | — |
| `session.unsubscribe` | yes | — (tears down the agent's `event.subscribe` stream for that session) | — | — |
| `session.prompt` | yes | `session.prompt` | `POST /api/session/:sessionID/prompt` | `id?`, `text`, `files?`, `agents?`, `delivery?`, `resume?` |
| `session.attachment.upload` | yes | local agent upload buffer | none | `uploadID`, `index`, `last`, `data` |
| `session.command` | yes | `session.command` | `POST /api/session/:sessionID/command` | `id?`, `command`, `arguments?`, `files?`, `agents?`, `delivery?` |
| `session.skill` | yes | `session.skill` | `POST /api/session/:sessionID/skill` | `id?`, `skill`, `resume?` |
| `session.switchModel` | yes | `session.switchModel` | `POST /api/session/:sessionID/model` | `model` |
| `dots.get` | no | `dots.get` | `GET /api/dots` | — |
| `dots.set` | no | `dots.set` | `PUT /api/dots` | exactly `enabled` boolean and non-negative integer `expectedRevision` |
| `dots.attach` | no | `dots.attach` | `POST /api/dots/computer` | required boolean `replaceOthers`, optional `expectedTarget` |
| `dots.detach` | no | `dots.detach` | `POST /api/dots/computer/detach` | optional `expectedTarget` |
| `dots.remove` | no | `dots.remove` | `POST /api/dots/computer/remove` | optional `expectedTarget` |
| `session.switchAgent` | yes | `session.switchAgent` | `POST /api/session/:sessionID/agent` | `agent` |
| `session.interrupt` | yes | `session.interrupt` | `POST /api/session/:sessionID/interrupt` | — |
| `session.prediction` | yes | `session.prediction` | `POST /api/session/:sessionID/prediction` at the verified Session Location | `memory` (unique `repository` or `knowledge`, at most 2), `hint?` (string, at most 2000 characters) |
| `session.promptGenerate` | yes | `session.promptGenerate` | `POST /api/session/:sessionID/prompt-generate` at the verified Session Location | `mode` (`start`, `steer`, `queue`, or `goal`), `intent` (non-empty after trim, at most 4000 characters), `memory` (unique `repository` or `knowledge`, at most 2) |
| `session.permission.list` | yes | `session.permission.list` | `GET /api/session/:sessionID/permission` | — |
| `session.permission.reply` | yes | `session.permission.reply` | `POST /api/session/:sessionID/permission/:requestID/reply` | `requestID`, `reply`, `message?` |
| `session.guardrail.status` | yes | `session.guardrail.status` | `GET /api/session/:sessionID/guardrail` | — |
| `session.guardrail.request.list` | yes | `session.guardrail.request.list` | `GET /api/session/:sessionID/guardrail/request` | — |
| `session.guardrail.reply` | yes | `session.guardrail.request.reply` | `POST /api/session/:sessionID/guardrail/request/:requestID/reply` | `requestID`, `reply` |
| `session.guardrail.cancel` | yes | `session.guardrail.request.cancel` | `POST /api/session/:sessionID/guardrail/request/:requestID/cancel` | `requestID` |
| `session.guardrail.retry` | yes | `session.guardrail.request.retry` | `POST /api/session/:sessionID/guardrail/request/:requestID/retry` | `requestID` |
| `session.form.list` | yes | `session.form.list` | `GET /api/session/:sessionID/form` | — |
| `session.form.reply` | yes | `session.form.reply` | `POST /api/session/:sessionID/form/:formID/reply` | `formID`, `answer` |
| `session.form.cancel` | yes | `session.form.cancel` | `POST /api/session/:sessionID/form/:formID/cancel` | `formID` |
| `session.autonomy.get` | yes | `session.autonomy.get` | `GET /api/session/:sessionID/autonomy` | — |
| `session.autonomy.set` | yes | `session.autonomy.set` | `PUT /api/session/:sessionID/autonomy` | any of `permissions`, `guardrails`, `answers` (each `manual`, `yolo`, or `auto`) in one call, or `sleep` (boolean) alone; booleans and the former `yolo`/`autoPermission`/`autoGuardrail`/`autoAnswer` keys are invalid |
| `session.goal.set` | yes | `session.autonomy.set` | `PUT /api/session/:sessionID/autonomy` | `goal` (non-empty string), `maxNoProgress?` |
| `session.goal.stop` | yes | `session.autonomy.set` | `PUT /api/session/:sessionID/autonomy` | `goal: null` |
| `session.create` | no | `session.create`, `project.current` or `location.get` | `POST /api/session`, `GET /api/project/current` or `GET /api/location` | `id`, exactly one of `workspace` and `directory`, `agent?`, `model?`, `title?` |

`dots.get`, `dots.set`, `dots.attach`, `dots.detach` and `dots.remove` return `{ data: { access: { enabled, revision }, configuration: { ready, profile?, message? }, connection: { state, hostname?, message? }, computer?: { state, name?, target?, message?, readiness?, usableForTasks?, dotEnvironment? } } }`. Connection state is one of `unavailable`, `off`, `connecting`, `connected`, or `error`; computer state is one of `attached`, `detached`, `unavailable`, or `removed` (only `dots.remove` returns `removed`), with an optional message of at most 500 characters. `dots.attach` attaches this computer's Dots executor to the account's Dot, leaving the user's other computers attached unless the request sets the explicit `replaceOthers: true` replacing grant, and is a mutation: an unconfirmed outcome is reported as unknown and is never replayed. `dots.detach` posts one disconnect request for this computer; `dots.remove` deletes this computer from the ChatGPT account, marks the local enrollment removed and turns Dots access off; both are mutations that are never replayed. `readiness` is `connected`, `offline` or `unknown`, `usableForTasks` is a boolean, and `dotEnvironment` is `{ status, capabilities: [{ type, status }] }` with identifier strings (lowercase letters, digits, `_` and `-`, at most 64 characters) and at most 16 capabilities; each is omitted when unknown. Optional profile and hostname values are nonempty strings of at most 256 characters; messages are nonempty strings of at most 500 characters. Display strings exclude C0 and C1 control characters. Persisted access defaults off and applies to every existing and future Session on the authenticated backend; configuration readiness and connection state are separate observations. All five operations reject Session IDs and Location fields. `dots.set` uses the displayed exact revision; stale revisions fail without retry. The browser relay exposes no other Dots operation or private Channel. Native admission and typed decisions require an explicit pinned OpenAI OAuth profile and the private server-process Host; they have no HTTP fallback. Exact candidate, source, revision, access, ownership, archive, deny, ceiling, and connection-lifetime checks remain native-owned. An indeterminate write is reported as `outcome_unknown` and is never replayed automatically.

Coordination operations address the connected backend, never a frame `sessionID`, a directory, a workspace, or a caller-provided actor. Reads are `settings`, `list` and `get`; mutations are `create`, `update`, `delete`, `attach` and `detach`. The connector verifies supplied Master and member Session IDs against the backend inventory before creating or updating a Project. Locations and membership eligibility remain backend-owned. `attach` adds one existing root Session, at its own recorded directory, to the Project; it acts as the Project's Master, defaults the owner to the Master, and returns `{ data: { groupID, sessionID, location, ownerSessionID, reconciled } }`, where `reconciled: true` reports an existing identical membership. The connector verifies `sessionID` and `ownerSessionID` against the backend inventory; child, archived, standalone and other-Project Sessions are refused by the backend. `detach` removes only the membership, leaving the Session, its history and its work intact; the backend refuses it while the Session has active work or pending requests, and it returns `{ data: { sessionID, removed: true } }`. Neither operation accepts a caller-provided actor, Location, workspace or directory; an unconfirmed outcome is `outcome_unknown` and is never replayed. Each Project has one Master and up to 64 members. Updates require the expected non-negative `revision`; omitted fields are preserved, while `memberSessionIDs` and `settings` replace their whole values. Settings contain `concurrency` (positive integer or null) and optional `delegatedDecisions` narrowing. Names contain 1–120 characters and Project IDs use `cgrp_`. Successful reads, creates and updates return `{ data }`; deletion returns `{}` after the local 204 response. Owner authorization, native permission ceilings and uncertain-outcome handling are unchanged. Plain transport DTOs are `RemoteCoordinationSettings`, `RemoteCoordinationGroupSettings`, `RemoteCoordinationDelegatedDecisions`, `RemoteCoordinationMemberState`, `RemoteCoordinationPendingRequest`, `RemoteCoordinationParticipant`, `RemoteCoordinationGroup` and `RemoteCoordinationGroupSummary`. Participants carry backend-resolved Locations, live state, last activity, pending requests and optional `drivenBy`; Projects carry `active` and optional `pausedReason`.

`session.delete` requires the frame's `sessionID`, accepts no input fields, and resolves the Location from the backend inventory before calling `session.remove`. Success returns `{}`. Deleting a member Session removes its membership; deleting a Master Session deletes its Project. A Project deletion alone preserves all Sessions and their histories. Unconfirmed mutations return `outcome_unknown` and are not automatically replayed.

`session.compaction.list` returns `{ data, truncated, completedBefore, completedCount, totalSavedTokens }`. `data` contains the latest 100 job-backed compaction messages in chronological order, each with `jobID`, `trigger`, `status`, `created` (milliseconds), and completed `metrics` or failure `code` where applicable. `truncated` marks omitted older jobs; `completedBefore` counts completed jobs omitted from `data`. `completedCount` and `totalSavedTokens` cover all completed jobs, including omitted ones; savings is the sum of `inputTokens - retainedTokens`. The connector verifies the Session against its recorded Location, excludes message content and error text, and accepts no caller-selected path, cursor, or Location.

`session.prediction` asks the verified Session for one next-message suggestion. `memory` is required and contains only the unique values `repository` and `knowledge`, at most one of each. `hint` is an optional string of at most 2000 characters. The connector resolves the Session Location from the backend record and returns the local result unchanged: `{ status: "suggested", text }` or `{ status: "unavailable" }`. It accepts no caller placement. An unconfirmed request is `outcome_unknown` and is not replayed.

`session.promptGenerate` asks the verified Session for one draft prompt. `mode` is required and is `start`, `steer`, `queue`, or `goal`. `intent` is required, must contain a non-whitespace character, and is at most 4000 characters. `memory` is required and contains only the unique values `repository` and `knowledge`, at most one of each, and may be empty. The connector resolves the Session Location from the backend record and returns the local result unchanged: `{ status: "generated", text }` or `{ status: "unavailable" }`. Nothing is admitted or sent. It accepts no caller placement. An unconfirmed request is `outcome_unknown` and is not replayed.

`session.compact` requests manual compaction using its stable job ID and waits up to five minutes for settlement. An ended job returns `{ data: SessionCompaction.Result }`; a failed job reports a request failure rather than success. It accepts no arguments, files, caller placement, or managed-subagent direct input. It never becomes an ordinary provider prompt. A transport failure leaves the outcome unknown; an explicit retry retains the same job ID.

`machine.keepAwake.get` and `machine.keepAwake.set` address the connected backend, not a Session or Location, and reject `sessionID` and caller placement. The authenticated enrolled-device owner is their authorization boundary. Both return `{ data: { state, message? } }`, with `state` one of `off`, `on`, `unsupported`, and `error`, and a message of at most 200 characters. Unsupported and inhibitor errors are successful status responses, not transport failures. Enabling is runtime-only, initially off, and prevents idle system sleep on macOS until disabled or the backend exits. Manual sleep and lid closure remain effective. Other platforms report `unsupported`. Clients never persist or automatically re-enable this choice; an uncertain write may be followed by a fresh status read but is not automatically replayed.

`machine.autonomyDefaults.get` and `machine.autonomyDefaults.set` address the connected backend, not a Session or Location, and reject `sessionID` and caller placement. The authenticated enrolled-device owner is their authorization boundary. Both return `{ data: { permissions, guardrails, answers, yoloAcceptedAt? } }`, where each category is `manual`, `auto`, or `yolo` and `yoloAcceptedAt` holds the acceptance time in epoch milliseconds of each category that is `yolo`. `machine.autonomyDefaults.set` requires at least one of `permissions`, `guardrails`, and `answers`, changes only the supplied categories in the backend's global configuration, and accepts no other fields. Saving a category as `yolo` requires `acceptYolo: true` unless that category is already `yolo` with a recorded acceptance; otherwise the connector reports an invalid request on `acceptYolo` and writes nothing. Saving `manual` or `auto` drops the category's recorded acceptance. A `yolo` default without a recorded acceptance reads as `manual`. The defaults apply only to Sessions created afterward without a parent.

`machine.telemetry.consent.*`, `machine.latency.append`, and `machine.latency.list` address only the connected backend; none accepts a Session ID, Location, device ID, or caller-selected URL. The relay verifies browser ownership of its selected enrolled device before forwarding, while the connector validates every input and uses its authenticated loopback local Server. Consent is read and written only on that machine and never retained by the relay. Append accepts at most 20 rows containing a canonical UTC timestamp and either a fixed forwarded operation name, outcome and bounded integer queue/settlement/total durations, a browser long-task duration of at least 50 ms, or a web client timing sample with the exact `kind`, `at`, `surface: "web"`, `metric`, and `durationMs` fields. Account HTTP reads and relay-local notices are not attributed to a machine. Unknown fields, arbitrary strings, payloads, paths, headers, and metadata fail validation before the local write. An unconfirmed append is not replayed automatically. The local Server retains samples for up to 30 days and 10,000 rows, and the hosted relay stores none; an older connector rejects unsupported operations with `unknown_operation`. List reads recent rows in bounded pages with an opaque cursor.

`workspace.list` returns `{ data: RemoteWorkspaceInfo[] }`, where each item is
`{ id, projectID, directory, workspaceID?, name? }`. Without `sessionsOnly: true`,
the backend builds the creation inventory from existing Session Locations,
persisted ProjectDirectories, and non-global Project worktrees, then omits
directories that are unavailable. With `sessionsOnly: true`, it returns groups
from recorded Session Locations in the connector's inventory when their
directories exist. Both reads exclude the global project and directories inside
system temporary locations after realpath resolution: `os.tmpdir()`, `/tmp`,
`/private/tmp`, `/var/tmp`, and the per-user `var/folders/.../T` directories.
Directory containment rejects absolute relative-path results: paths on different
Windows drives or UNC shares are not descendants. The same boundary applies to
Session file and attachment containment.
Every item has the project name when reported or the directory basename.
A Session group is not permission to create a Session in an unavailable directory.
`id` is a deterministic, domain-separated SHA-256 identifier over the exact
project ID, directory, and optional Location workspace ID tuple; clients treat
it as opaque and backend-specific. The global Project's worktree is never a
workspace choice; non-Git directories come from recorded directories and Sessions.

`session.list` applies filters before cursor pagination. `workspace` selects the
opaque ID of one backend-derived Session group; it never supplies an execution
Location. `search` matches titles by default; `searchFields: "summary"` also
matches agent and `provider/model#variant` labels. `status: "running" | "idle"`
uses current backend activity: a root Session is running while any Session in
its family runs, and a child Session by its own activity; archived Sessions are
not idle. Omitted status
includes all states. `background: "exclude"` omits background Dots executor
Sessions (Session `origin: "dots-executor"`) before ordering, cursors, and
limits; omitted or `"include"` lists them. Only the durable `origin` classifies a
Session: titles, host names, models, and renames never change it, and Sessions
created through Dots `thread/start` or ordinary clients have no `origin`.
Sessions recorded before `origin` existed are classified only when a valid Dots
thread or unattributed executor mapping still names them; a background Session
whose mapping was already replaced stays unclassified and listed. Exclusion
changes no Session read by ID, transcript subscription, or Dots routing. An
older connector rejects `background` as an unknown field with `invalid_message`,
so a browser that sends it needs a connector that accepts it. `order` accepts `"asc"`, `"desc"` (default), `"pinned"`, or `"active"`.
Session list/get data carries the optional `time.active` of the latest terminal Step or execution event. The connector refreshes that Session's recorded activity on settlement and invalidates its list consumers when the activity timestamp changes, including when the Session is not subscribed for transcript events. Metadata-only `time.updated` changes do not trigger streaming list invalidations.
`session.pending.list` returns admitted but unpromoted user and synthetic inputs in admission order at the verified backend Session Location. The connector refuses more than 200 pending inputs or a response beyond the relay's bounded chunk limit rather than truncating the list. The browser reads it beside the projected Session window to restore processing and queued rows after reload or dropped events.
Goal text sent through `session.goal.set` or `session.autonomy.set` has a five-minute browser and connector-local deadline for synchronous synthesis and starting steer. `session.switchModel` uses the same five-minute allowance as compaction in the browser and connector-local adapter. The generic request deadline is 30 seconds, with narrower per-operation read and control overrides; goal stop and non-text autonomy updates do not use the extended deadline. The browser relay imposes no per-request lifetime.
Pinned order lists pins by ascending pin time, then unpinned Sessions by descending
update time and ID. Its opaque cursors include the pin sort key and support both
directions. Active order places running root families first, then descending
reported activity time (`time.active`, or `time.updated` when unreported), with
ascending Session ID breaking equal-time ties. Pins do not override active
order. Its cursors carry running state, the activity sort time, and Session ID
in both directions; running membership is evaluated on each request. `limit` defaults to 50 and is capped
at 200. Search, group, status, background,
and order changes start a new cursor traversal.

`session.subagent.list` reads one existing Protocol task page (at most 10 direct
children) for the verified parent Session at its backend Location. The optional
opaque `cursor` continues that parent's page; no browser-selected Location,
larger limit, mutation, or child subscription is accepted. The response keeps
the Protocol `{ data, summary, cursor }` shape and is chunked if needed. An
agent without this operation replies `unknown_operation`, which is an
unsupported team read rather than an empty team.

`session.capturedChanges.list` is a read-only Session-scoped captured-diff summary. The connector reads the addressed Session's complete projected transcript and splits it into prompt segments, each starting at a `user` message; `synthetic` runtime context and compaction do not split a segment. For every segment with an assistant message and a completed edit it returns file groups tagged with `placementMessageID`, the segment's last assistant message ID. A group is one path with the completed `edit`/`patch` diffs recorded in that segment in first-seen order; its counts sum the patch-derived counts of the diffs it lists, so they measure edit activity rather than net change. A segment without a completed edit returns nothing, an earlier segment's groups never appear under a later reply, and no durable file-change ledger is read. For a root Session the connector adds a direct child's completed edits only to the segment whose tool call dispatched them: a `subagent` launch names the child's first `user` message, a completed `subagent_control` `send` names the child's `synthetic` message whose ID derives from the parent's Session, assistant message, and call IDs, and a completed `answer` names the child's `synthetic` answer for its `questionID`; a dispatched child stretch runs from its message to the child's next `user` input, answer, or dispatched message, and edits after an unclaimed input or answer belong to no segment. The connector verifies each named child's current backend Location and direct ownership and skips a session that is not a direct non-side-chat child. The response is `{ data, cursor? }`; each group carries `placementMessageID`, `path`, `additions`, `deletions`, `status`, and its `files`. Each response carries at most 100 file groups with at most 512,000 serialized characters of group data before transport framing; an opaque Session-bound digest cursor continues the same summary, and a changed summary rejects that cursor. A file group too large for one page is labeled `unavailable`, with no patch or counted lines, rather than cut silently. The caller cannot supply a child ID, directory, workspace, or arbitrary limit. A connector without this operation answers `unknown_operation`. The browser omits the card without an error when the operation is unsupported or its response cannot be decoded; the runtime and browser client must agree on this closed response shape.

Team task and shell operations address a verified root Session; the connector verifies each
child at its recorded Location immediately before a child operation. Pin and unpin address the verified direct managed child Session itself and reject roots, unrelated Sessions, and BTW side chats. Cancel and
answer require a direct managed child (not a BTW side chat) and return its
durable task. Answer accepts a pending question ID and nonempty text of at most
8,192 characters. An unrelated or moved child is never controlled through a
browser-selected Location. `session.team.economics` accepts 1–15 distinct direct
managed child IDs, verifies the entire batch before any diagnostic read, and
returns reported cost, token counts, context usage and cache read/write/hit
fields. Unreported cache fields stay absent.

`session.team.shell.list` reads running shells from at most 16 distinct verified
root-family Locations, returns at most 50 rows with `{ id, ownerID, command,
status, startedAt, completedAt? }`, and reports truncation. Only shells whose
metadata identifies a current root or direct child at that shell's Location are
visible. Kill locates the shell under those family Locations and re-verifies its
metadata owner before removal; missing or unrelated ownership cannot authorize
output or removal. Output paging uses `session.shell.output` addressed to the
verified shell owner. No shell Location comes from the browser.

`session.side-chat.list` pages direct child Sessions at 50 per local page and
returns BTW rows only, retaining the backend cursor. `session.side-chat.create`
uses the caller's Session ID to adopt an exact retry under the root with agent
`btw`, then admits one deterministic-ID synthetic parent-history snapshot with
`resume: false`. The browser sends a separate prompt to that child. A partially
settled create is reported as unknown; it is not retried automatically.

`session.family.activity` addresses the verified root Session, and `sessionIDs`
names at most 15 direct children in the current backend inventory. The local
agent rejects unrelated IDs, reads process-local execution ownership once, and
returns `{ data: [{ sessionID, executing, activity? }] }` in requested order,
root first. `executing` is per Session, not the family's running indicator.
Only executing members have a bounded eight-message snapshot read at their own
recorded Location. Their optional `activity` has `kind` (`tool`, `thinking`, or
`replying`), `room` (`research`, `qa`, `meeting`, `developer`, or `hold`), and a
sanitized, at-most-80-character `text` summary. Raw input, transcript, tool
output, paths outside the basename, and reasoning text are not forwarded.
Idle members have no activity and require no Location message read. A connector
without this operation yields `unknown_operation`; the browser reports activity
as unsupported, never as inferred work.

Managed child Sessions (`parentID` set, agent other than `btw`) reject
`session.prompt`, `session.command`, `session.skill`, attachment upload, model and
agent switches, autonomy changes, and goal changes with `subagent_read_only`.
BTW child Sessions remain promptable. Reads, interruption, permission/form/
guardrail replies, and the owner's root Session are unaffected.

`session.create` accepts a client-generated `id`, exactly one of `workspace` and
`directory`, and optional `agent`, `model`, and `title`. `workspace` must match a
current inventory ID. The agent verifies the selected directory exists and that
`project.current` reports the inventory's project ID; a mismatch or unavailable
workspace returns `invalid_message` with refresh/reopen guidance. The inventory
includes non-Git directories recorded by a Session or ProjectDirectory, but not
the global Project row's worktree.

`directory` is a portable placement: `@ycoding-ai/remote` exports
`isSessionDirectoryPath(value)` as the one check the relay, the agent and web
clients share. It accepts a string of at most 4096 characters without NUL that is
`~`, `~/…`, `~\…`, a path starting with `/`, a drive-absolute path (`C:\…` or
`C:/…`), or a UNC path with exactly two leading backslashes and a nonblank server
and share. It rejects bare and dot-relative paths, `C:`, `C:foo`, incomplete UNC
paths, and the device namespaces `\\?\` and `\\.\`. Relays, the wire and clients
never normalize or rewrite the string. The path then runs on the connected
machine: the agent keeps that host's absolute-path rules, so a drive or UNC path is
refused on macOS and Linux, and expands `~\…` to the home directory only on
Windows (a macOS or Linux host never creates a literal `~\…` folder). The agent
expands and normalizes the path, rejects files and paths inside temporary
or standalone Session storage (including symlink destinations), and creates a
missing directory. It records the folder through `location.get` and creates the
bound root Session at the verified directory. A folder created before a failed
Session operation is not removed. The request accepts no parent, URL, method,
or header. `agent` is an explicit choice; omitting it uses the runtime configured
default. `model` is a validated
`{ providerID, id, variant? }` reference; omitting it uses the runtime default.
`title` is a string equal to its own trim, nonblank, at most 120 Unicode code points,
and free of U+0000–U+001F, U+007F–U+009F, U+202A–U+202E, and U+2066–U+2069; any
other value is rejected with `invalid_message`. A fresh Session is created with that
title in the same create call; omitting it uses the runtime default title.
Creation does not prompt or wake a model. A retry adopts an existing
root Session only when its project and exact Location match and never changes its
title; mismatched placement is rejected with `invalid_message`. The returned and re-read Session must match
the requested ID, project, Location, and root status before success is returned.

Catalog reads use only Location-scoped local reads and fail rather than return
partial data when a source fails. Output lists are capped at 100 agents, 500
models, 200 commands, 200 skills, 200 references, and 200 MCP resources;
source providers and each model's variant list are capped at 500 and 50;
oversized lists fail with `message_too_large`. Models belong to connected,
enabled providers. The Catalog includes agent ID/name/mode/hidden/description/
model, model provider ID/name/model ID/name/variant IDs, an available default
model reference, command name/description, skill ID/name/description/slash,
reference name/file URI/description, and resource name/URI/description. It
contains no credentials, provider headers, or raw provider payloads. The local
API does not expose a configured default agent or model default variant, so
neither field appears.

The three global usage reads expose the local Protocol responses without raw
provider credentials or account data. `usage.providers` uses the backend's
default Location and accepts only an optional boolean `refresh`; its response
is `{ data: ProviderUsage.Snapshot[] }` with the Location wrapper removed and
each normalized snapshot unchanged. `usage.summary`
returns `{ data: ProviderRequest.Summary }`. `usage.report` accepts the
`ProviderRequest.ReportInput` groups `model`, `hour`, `day`, `month`, `session`,
`project`, or `agent`, optional nonnegative UTC epoch-millisecond `from`/`to` with `from < to`,
optional validated IANA `timeZone` for local hour/day/month buckets (omission groups in UTC),
nonnegative `offset`, `limit` 1–200, and the Protocol sort/order values. It
returns `{ data: ProviderRequest.Report }`; no browser-selected Location is
accepted.

`usage.dashboard` is the composed Usage page read. It takes no Session and no
browser-selected Location. The input is any subset of `daily`, `monthly`, and
`breakdown`, each validated as a `usage.report` input when present, plus an
optional boolean `refresh`; `{}` is valid and any other field is rejected. It
returns `{ data: UsageDashboard.Info }`, a `status` union: `preparing`; `error`
with a `message`; or `ready` with `asOf`, `revision`, `summary`, `quota`, `live`,
and exactly the requested report slots. `asOf` and `revision` cover accounting
only. `live` is `UsageDashboard.Live`: process-memory generation activity
(`asOf`, `active`, `streaming`, optional aggregate `outputTokensPerSecond`,
at most 50 per-model entries, at most 120 five-second history points) that never
changes `revision`. Each report carries an overall `speed` across all grouped
rows (absent when no samples exist); report rows may carry `speed` p95/p99/mean
fields, request `outcomes`, and time-group `concurrency`.
`quota` is `{ status: "preparing" }`, `{ status: "ready", providers, forecast }`,
or `{ status: "error", message }` when the whole provider list failed: provider
quota snapshots and the forecast are a separate live overlay that can arrive
after the accounting is ready, and `message` is a fixed sanitized sentence. A response that omits a
requested slot or carries an unrequested one is unreadable. No slot has a
default. `preparing` and `error` are
successful responses, not Protocol errors, and a client never treats
`preparing` as ready data. `refresh` is a one-shot request to schedule a
provider and forecast refresh; it is not part of the view's identity, so a client
that polls a preparing view does not resend it. The connector issues one local
`usage.dashboard` call; it never splits it into `usage.providers`,
`usage.summary`, `usage.forecast`, or `usage.report` reads. A connector that does
not know the operation answers `unknown_operation`, which the browser reports as
unsupported without falling back to the separate reads.

File search accepts a nonempty query of at most 200 characters and a limit 1–50
(default 20). It returns `{ files: [{ path, uri, kind }] }` with Location-relative
forward-slash paths, file URLs, and file/directory kinds. Prompt and command
attachments use `{ uri, name?, description?, mention? }` when a file URL
resolves inside the Session Location after realpath, exactly matches a current
reference/resource Catalog URI, or names a completed upload for that Session.
The browser sends a local file in ordered `session.attachment.upload` requests:
`uploadID` is a random UUIDv4, `index` starts at zero, `last` marks the final
chunk, and `data` is canonical base64 of at most 28,000 characters. Each chunk
receives a response before the next is sent, respecting the client request-rate
window. The final response supplies `ycoding-upload://<uploadID>` for a prompt
or command `files[].uri`. The agent resolves only complete same-Session uploads
into canonical `data:application/octet-stream;base64,...` input for the local
Protocol; clients cannot submit a data URL directly or select a filesystem
Location. The agent retains at most 20 MiB decoded per file, 40 MiB decoded
and 64 upload IDs per connection; an upload expires 10 minutes after its latest chunk or use,
and every agent disconnect clears the buffer. Invalid, out-of-order, duplicate,
expired, oversized, or foreign-Session references fail before a local mutation.
`session.attachment.read` serves only a digest referenced by the verified
Session's managed user files, in a projected user message or in an admitted
prompt awaiting promotion, through the local attachment store. Its
response is `{ mime, bytes, data }` with base64 `data`; reads are capped at 10
MiB. An unreferenced, missing, damaged, or invalid stored file returns `not_found`
with a bounded local warning for store failures; a malformed digest
returns `invalid_message`, and an oversized file returns `message_too_large`.
Tool-result file URIs are not attachment-store references; inline `data:` image
content stays in the projected message.

For an oversized subscribed event, the agent sends
`{type:"event",sessionID,event:{type:"session.remote.oversized",id?,durable?,data:{sessionID,messageID?,truncated:true,omittedChars}}}`
instead of its payload, without closing the connection. This is a remote
invalidation, not a durable Session event; when the original event is durable,
its aggregate ID, sequence, and version are retained exactly so the browser can
advance its watermark without a false gap. `omittedChars` is the size of the
original serialized event frame; the event ID is retained when valid. The
optional message ID is taken from
the oversized event's message ID, assistant message ID, or input ID. A client
retrieves that indexed projected message with the same-origin, cookie-authenticated
`GET /api/remote/devices/:deviceID/sessions/:sessionID/messages/:messageID`.
The router verifies account/device ownership, then a per-device Durable Object
forwards one scoped `session.message.stream` read to the local agent. Bounded
WebSocket response chunks form the HTTP `application/json` body in a
`ReadableStream`; the browser makes one HTTP request, not one request per chunk.
The analogous `/attachments/:digest` route streams the bounded managed user-file
JSON result. A missing message or attachment returns HTTP 404, and an offline
agent returns 503. Cancelling the HTTP body detaches the relay request and
aborts the local read. An older connector that rejects the stream operation
returns HTTP 503 with `{error:{code:"unknown_operation"}}`; the browser offers
an update prompt, not an alternate read path. Without a message ID the browser
refreshes the Session window.
The relay Worker bundles the closed operation list; the deployed Worker must
include these operations before browser reads or uploads can reach the connector.
`session.command` returns `{ data: SessionPending.User }`;
successful `session.skill`, `session.switchModel`, and `session.switchAgent`
NoContent operations return `null`.

For operations mapped to one local route, response `value` is that route's HTTP
JSON body, except `session.compaction.list`, which projects the message list into
the bounded history above. `workspace.list` is the agent-derived inventory
described above. A `204 NoContent` response becomes
`{"ok":true,"value":null}`. A local error response becomes
`{"ok":false,"error":{"code":...,"message":...}}` with a stable contract code.
Required reconnect reads — `session.snapshot` (the Protocol `SessionProjection`
value), `session.active` (running state for the initial view and after
reconnect), `session.permission.list`, `session.guardrail.status`,
`session.guardrail.request.list`, `session.form.list`,
`session.todo.list`, and `session.autonomy.get` — exist so the browser can
rebuild running state, pending approvals, and autonomy state after a reconnect
instead of relying on ephemeral events.

`session.list` pages every Session in the connected backend unless
`background: "exclude"` is supplied, and `session.active`
reports running state for that same inventory. The authenticated enrolled-device
owner is the authorization boundary.

`session.permission.reply`, `session.guardrail.reply`, `session.guardrail.cancel`,
and `session.guardrail.retry` map a `requestID` path parameter. `session.guardrail.retry` follows the
local retry contract: Retry re-presents the same pending review. It re-publishes guardrail.asked for the unchanged request (same id, same created) and returns it. It never approves, rejects or settles the review and never runs its command. The review stays pending until a reply, cancel or expiry. `session.form.reply` and `session.form.cancel` map a `formID` path
parameter. The corresponding identifier is therefore explicit in each mutation's
`input`.

### 3.4b Local app preview

Preview is a generic, agent-bound extension of the v4 agent surface with a separate
preview Worker. It is disabled unless the relay's `PREVIEW_ORIGINS` lists at least one
exact HTTPS origin and an authenticated agent advertises exactly the same list. Browser
frames cannot carry preview frames, and the relay never sends a preview request to an
agent that has not advertised capability. The current CLI has no preview settings,
registration, lease-issuance, or HTTP-dispatch producer. The retained wire/Worker boundary
does not expose a local service by itself; see [Preview wire boundary](../../specs/local-http-apps.md).

| `type` | Direction | Shape |
| --- | --- | --- |
| `preview.state` | agent → relay | `{ type:"preview.state", id, origins:[origin,...] }`, capability advertisement by an authenticated agent |
| `preview.state.ack` | relay → agent | `{ type:"preview.state.ack", id, enabled }` |
| `preview.allocate` | agent → relay | `{ type:"preview.allocate", id, registration, expiresAt }` |
| `preview.allocate.ack` | relay → agent | `{ type:"preview.allocate.ack", id, origin }` or `{ type:"preview.allocate.ack", id, reason:"exhausted"\|"rejected" }` |
| `preview.lease` | agent → relay | `{ type:"preview.lease", id, origin, ticketHash, leaseTag, registration, expiresAt }` |
| `preview.lease.ack` | relay → agent | `{ type:"preview.lease.ack", id, ok }` |
| `preview.revoke` | agent → relay | `{ type:"preview.revoke" }` (every binding and lease of the device), `{ ..., registration }` (one registration), or `{ ..., ticketHash }` (one lease) |
| `request` (`preview.http`) | relay → agent | `{ type:"request", id, operation:"preview.http", input:{ origin, method, path, headers } }` |
| `response` | agent → relay | `value: { status, headers:[[name, value],...], body }`, chunked as in section 3.3 |

- Each origin is an exact HTTPS origin with no path, credentials, or wildcard; `origins`
  holds 1–64 distinct entries. `id` follows the correlation-ID pattern. `registration` is the
  lowercase hex SHA-256 registration digest supplied by the agent, and `ticketHash` that of the
  bootstrap ticket; plaintext registration identity and ticket do not cross the relay. `leaseTag` is 16
  random lowercase hex characters. `expiresAt` values are future safe-integer epoch
  milliseconds; the relay caps a registration binding at one hour and a lease at 15 minutes
  after it records them.
- The relay enables the capability only when `preview.state.origins` equals its configured
  `PREVIEW_ORIGINS` as a set. Enabling first ends every binding and deletes every lease of
  the device, records the capability on the agent connection (it survives hibernation), and
  answers `enabled: true`; otherwise it answers `enabled: false` and stores nothing. Every
  allocation, lease, and revocation is recorded with the owner and device of the
  authenticated agent connection, never from frame content.
- Origins are single-use. `preview.allocate` binds the first configured origin that has never
  been bound to the owner, device, and registration, permanently. Repeating it for the same
  live registration returns the same origin; an ended or expired registration is `rejected`,
  and when every configured origin is bound the answer is `exhausted`. Bindings are never
  deleted, so expiry, revocation, disconnection, and restarts never free an origin.
- `preview.lease` is accepted only on the origin bound to the same owner, device, and
  registration while that binding is current, for a new ticket digest and lease tag, and
  within 64 live leases per device.
- Preview controls count against one per-agent window of 120 frames per 10 s; exceeding it
  closes the agent with `1008`. A malformed preview control closes it with `1003`. Agent
  close or replacement and device revocation end the device's bindings and delete its leases.
- `preview.http` carries a configured origin, `GET` or `HEAD`, a path of at most 4,096 bytes
  beginning with `/`, and only the gateway request headers `accept`, `accept-language`,
  `content-type`, `range`, `if-range`, `if-none-match`, `if-modified-since`, `origin`, and
  `referer`, plus a `cookie` that is exactly `__Host-ycoding-preview=<token>`. Each header
  value is printable ASCII of at most 2,048 characters. The frame never carries a body, a URL,
  a host, or another credential. The response status is 200–599, at most 64 header pairs, and
  a base64 body of at most 1 MiB decoded.
- The relay forwards at most 32 concurrent preview requests per device, rechecks the device
  owner before each send, cancels with `cancel` on caller abort or after 30 seconds, and
  answers `503` when no advertising agent is connected.

The preview Worker (`ycoding-preview`) answers `404` on any origin outside its
`PREVIEW_ORIGINS`, accepts only `GET` and `HEAD` (`405` otherwise), and rejects upgrades
(`426`), request bodies (`413` above 64 KiB, `400` otherwise), oversized headers (`431`), and
paths above 4,096 bytes (`414`). It routes by credential through the `PreviewDirectory`
Durable Object. `GET /_ycoding/bootstrap?ticket=<token>` redeems the ticket digest once on its
bound origin; the device's `303` must redirect into `/_r/<leaseTag>/`, and the digest of its
single `__Host-ycoding-preview` cookie is bound to that lease. Every other request must be
`/_r/<leaseTag>/<path>` with a path the gateway accepts (`404` otherwise) and exactly one
preview cookie whose lease has that tag and origin. This lease binding rejects misrouted
requests; it does not isolate apps, which only distinct origins do. A never-bound origin
answers `404`; an ended or expired binding, an expired lease, or a dead lease tag `410`; an
unknown, used, or revoked credential `401`; and a cookie of another live lease on that
origin `409`, all without contacting a device. The Worker forwards accepted requests to the
owner's device Durable Object through the internal `POST /_ycoding/preview` route with the
trusted owner and device headers, forwards only the gateway response headers listed in
`RemoteAppPreview.responseHeaders`, sets `cache-control: no-store, no-transform`,
`referrer-policy: no-referrer`, and `x-content-type-options: nosniff`, drops every other
`set-cookie`, and logs nothing.

### 3.5 Idempotency and indeterminate outcomes

`session.create` uses its required Session ID to reconcile an exact retry at the
same root Location; another placement with that ID is rejected. Only
`session.prompt` accepts a durable prompt idempotency key: `input.id` is the
`SessionMessage.ID`. That ID belongs to one Session and input kind; its first
admission wins, including its text and delivery mode. A
client retrying an indeterminate `session.prompt` must reuse the same `input.id`.
Manual compaction uses its separate `SessionCompaction.ID`; retries of
`session.compact` retain that ID and join or read its durable job instead of
starting a second job.

The reply operations carry **no** idempotency key: permission and guardrail
replies use `"once" | "always" | "reject"`, and native Form replies carry typed
answer records. A retried reply is a new decision, not a reconciliation.
Clients must never automatically replay any request that failed with
`outcome_unknown` (`session.create`, `session.prompt`, `session.interrupt`, and
every Team mutation and reply included); they surface the outcome as unknown and let the user
decide.

### 3.6 Session discovery and authorization

The authenticated owner of an enrolled device may access all existing and future
Sessions in that device's backend. The agent resolves every scoped Session ID by
paging the backend's global list without a page-count cap, derives the current
Location from that record, and verifies the Session there before executing the
operation. Deleted and unknown IDs fail with `session_not_allowed`; moved Sessions
use their new backend-derived Location. No browser field selects a folder or URL.

The agent sends `{ "type": "sessions" }` after connect and when an inventory
refresh changes membership or Session metadata used for grouping, filtering, and
ordering. The relay broadcasts that small frame without persisting an inventory
or treating it as authorization. List and Session-group reads use the connector's
current inventory; they do not each trigger a full backend page sweep. Scoped
operations still verify the addressed Session at its authoritative Location.

The browser groups Sessions by workspace/repository in both the Sessions table and
the conversation sidebar. It requests 50 rows initially and fetches another cursor
page only on scroll demand. It retains at most three pages; scrolling back can
fetch an evicted page. Device, workspace, search, or filter changes invalidate the
old traversal. Connection and query-generation fences reject late results, and
only one page request is active for a traversal. Displayed counts describe loaded
rows, not an unreported backend total.

### 3.7 Bounds and close codes

| Bound | Value |
| --- | --- |
| Client frame | 32,768 chars (`message_too_large`) |
| Agent frame | 262,144 chars (`message_too_large`) |
| Chunks per response | 64 |
| In-flight requests per client | 32 |
| Client request rate | 120 per 10 s → close `1008` |
| Agent message rate | 500 per 10 s → close `1008` |
| Session-list page | 200 |
| Subscriptions per client | 64 |
| Events per `events` batch | 64 |
| Heartbeats | `{"type":"ping"}` is answered with `{"type":"pong"}` without waking the object |

The browser sends a liveness probe after 30 s without an incoming frame. Its
10 s response window starts when the rate-paced ping is transmitted; any received
frame satisfies it. A timeout retires the socket synchronously and reconnects
with backoff, independently of the old socket's close event. Hidden pages suspend
the watchdog. Foreground and network-online events probe an open connection or
immediately retry backoff. Unanswered sent requests have unknown outcomes; queued
unsent requests are unavailable. Neither is replayed automatically. Authorization
closures `4401` and `4403` are terminal and do not resume on these events.

| Close code | Meaning |
| --- | --- |
| `1000` | normal |
| `1003` | frame kind invalid for this connection's role or unparseable |
| `1008` | rate limit, chunk policy violation, or repeated policy violation |
| `1009` | frame exceeds the size bound |
| `1012` | replaced by a newer agent connection, or a client request that found no agent (preceded by `notice.offline`) |
| `4000` | browser liveness response window expired (`Relay heartbeat timed out`) |
| `4401` | credential expired, revoked, or invalid on an active path |
| `4403` | authenticated but not permitted (wrong owner, revoked device, role mismatch) |

### 3.8 Error codes

`invalid_message`, `message_too_large`, `unknown_operation`, `session_required`,
`session_not_allowed`, `not_subscribed`, `rate_limited`, `agent_unavailable`,
`outcome_unknown`, `forbidden`, `unauthorized`, `internal_error`.

`agent_unavailable` means no agent is connected; nothing was sent.
`outcome_unknown` means the request was already in flight when the agent
disconnected; the command may or may not have executed.

## 4. Storage

D1 stores authentication and device metadata: `user`, `identity`,
`browser_session`, `oauth_transaction`, `device`, `enrollment`, `device_challenge`,
`device_credential`. Migration: `infra/cloudflare/migrations/0001_auth.sql`. Web Push
and invitation metadata retain their separate tables and migrations. Historical
`mcp_device`, `mcp_client`, `mcp_authorization`, `mcp_grant`, `mcp_code`, and `mcp_token`
tables from `0006_relay_mcp.sql` remain stored; no current route issues or admits
credentials through them. Retained local events, migrations, and provenance are not
rewritten or deleted by ingress retirement.

The global `PreviewDirectory` Durable Object (one instance named `global`, SQLite storage)
stores origin bindings and lease rows. A binding holds the origin, owner and device IDs,
registration digest, bind time, expiry, and an ended flag; bindings are never deleted, so
each configured origin serves at most one registration. A lease row holds the ticket digest,
owner and device IDs, origin, lease tag, expiry, a redeemed flag, and the cookie digest after
bootstrap. It stores no ticket, cookie, app ID, path, header, or body. Revocation, agent close
or replacement, and device revocation end the affected bindings and delete their lease rows;
an expired lease row is deleted when it is looked up, and lease rows expired for more than an
hour are deleted when a later lease is registered.

The device's Durable Object stores its last status frame and its notice log
(section 3.2a); both are deleted when the device is revoked. It also stores at
most one pending machine-offline check (section 3.2), deleted when an agent
attaches or the check's alarm settles it.

D1 never stores transcripts, message projections, streaming deltas, tool output,
session contents, file contents, or Web latency samples. Session and latency
data stay on the user's machine and cross the relay only as live WebSocket frames.

Device private keys never leave the device. Stored as SHA-256 hashes: browser
session IDs (`yc_session` cookie tokens), enrollment codes, device credential
IDs (access and refresh tokens). Historical MCP tables retain their credential digests
and authorization metadata without active admission. Stored in plaintext in this database because the
protocol needs them: the OAuth transaction's `nonce` and PKCE `code_verifier`
(10-minute lifetime), and the device challenge `nonce` (2-minute lifetime). The OAuth
nonce travels in its authorization redirect, and the device nonce is returned for
signing; the verifier remains server-side. These values are never logged. Historical
MCP authorization rows may retain their former nonce and verifier fields.

Retention: expired or consumed `oauth_transaction`, `device_challenge`, and
`enrollment` rows, and expired `browser_session` and `device_credential` rows, are
deleted `7` days after expiry (enough to answer a recent-activity question) by a
bounded sweep: at most `500` rows per table, run at most once per hour per isolate
on request handling and hourly by the Worker's `scheduled` cron trigger. Both
triggers call the same sweep. `CLEANUP_INTERVAL_MS` optionally overrides the
request-path cadence; values outside `10000`–`86400000` ms fall back to the
one-hour default. Revoked
rows follow the same expiry-based retention; a revoked credential is still refused
immediately through its `revoked_at` marker long before deletion.

Historical MCP tables are outside the active retention sweep.

## 5. Configuration

Configuration:
- `GOOGLE_CLIENT_ID` — non-secret OAuth client ID.
- `GOOGLE_CLIENT_SECRET` — secret (`wrangler secret put`), never committed.
- `GOOGLE_ALLOWED_EMAILS` — secret, server-only sign-in allowlist: comma,
  whitespace, or newline separated Google addresses (`wrangler secret put
  GOOGLE_ALLOWED_EMAILS`). Missing or empty denies every sign-in, so a deployment
  that forgets it accepts nobody. Never add real addresses to this repository.
- Optional overrides used by local integration tests only: `GOOGLE_ISSUER`,
  `GOOGLE_AUTHORIZATION_ENDPOINT`, `GOOGLE_TOKEN_ENDPOINT`, `GOOGLE_JWKS_URI`.
- `PREVIEW_ORIGINS` — the exact single-use app-preview origins, separated by commas or
  whitespace. The checked-in value is empty, and an empty list or any invalid entry declines
  every `preview.state`, which disables app preview. `PREVIEW_DIRECTORY` binds
  the `PreviewDirectory` Durable Object exported by this Worker; the preview Worker binds it
  and `DEVICE_RELAY` from `ycoding-cloud` through `script_name`.
- Cron trigger `17 * * * *` runs the retention sweep.
- Static assets use the `ASSETS` binding and the routing rules in section 1.
  Regenerate worker types after any change to that block. The web build output
  must exist before bundling, because the asset directory is read at build time.

`RemoteLimits` carries two operation budgets that the browser passes explicitly and the local agent enforces. `dotsStatusMs` (30 s) bounds `dots.get` and `dots.set`; the native status read inside them is bounded by `dotsComputerObserveMs` (20 s). `dotsAttachMs` (90 s) bounds `dots.attach`, `dots.detach` and `dots.remove`, each of which observes, sends one request bounded by `dotsConnectMs` (15 s), and observes again. A deadline expiry is an unknown outcome, so a client re-reads rather than replaying the request.

## 6. Composed verification

`infra/cloudflare/test/integration/real-flow.ts` composes real components: an
isolated YCoding server process, the local agent bridge with its production
WebSocket transport, the credential module's own file-backed credential
orchestrator (reached through a package-anchored require), key generation,
signing, and enrollment, the remote client's store, transport, and http modules,
and this relay under the local Wrangler dev server with real D1, the real Durable
Object, the built assets, and a local Google OIDC stand-in. It asserts enrolled
device connection, complete backend Session discovery, backend-derived Location,
one admitted row per prompt message id with
exact-retry reconciliation, one real SessionRunner step executed against a local
provider stand-in with its streamed text reaching the client and its final
assistant content persisted canonically, a streamed durable session event,
reconnect reads with no mutation or execution replay, a real pending permission
request answered remotely with reject and then approve (each verified by whether
the shell command actually ran, with unauthorized replies refused and the request
left pending), ordinary and hard guardrail reviews raised by custom rules and
answered remotely, interrupt stopping a running step, and logout closing the client socket.

Verification limits, stated so they are not mistaken for covered behaviour:

- The model boundary is a stand-in: an OpenAI-compatible SSE endpoint on localhost
  with scripted text and tool calls. Provider identity, quotas, retries, rate
  limits, and vendor payload differences are not exercised.
- Approval coverage is the shell tool's ordinary permission request: a remote
  `reject` denies the tool and a remote `once` runs it, with an unknown request id
  shown to leave the request pending.
- Guardrail coverage uses custom configurable rules: an ordinary (`ask`) review
  resolved with `once`, and hard (`hard_review`) reviews where `once` runs the
  command and `reject` prohibits it. A hard review answered with `always` is
  accepted and consumed as a rejection (`infra/cloudflare/src` reports the
  decision, `packages/core` coerces the reply), the command never runs, and the
  same action afterwards raises a fresh review, so a hard review can never become
  a reusable approval. No guardrail review is auto-answered anywhere in the
  harness. The standard catastrophic `deny` ruleset, guardrail counters, and
  non-shell guardrail actions are not exercised.
- The credential orchestrator runs its challenge branch and persists the returned
  refresh token; the refresh-rotation branch is not exercised because the access
  credential never nears expiry within a run.
- No browser rendering participates: the client store and transport are driven
  in-process with injected cookie and origin headers.
- Durable-evidence limits: the harness asserts canonical reads through the relay
  and the local adapter, not D1 row contents other than the one-use enrollment,
  challenge, rotation, and retention checks in the companion suite.

## 7. Non-goals for this contract

- No second execution runtime: the relay routes frames and never runs sessions,
  models, tools, or permissions logic.
- No arbitrary proxy: the operation allowlist is closed, and the relay does not
  accept a URL, path, or method from a browser client. Preview independently forwards
  only bounded `GET` and `HEAD` paths on a single-use origin to an authenticated
  advertising agent selected by a directory credential.
- No incoming MCP/OAuth tool gateway, webhook Events, local-app registration, or
  artifact demos. Configured external MCP integrations are outside this relay contract.
- No public native Dots task or decision transport; only global access and status
  administration crosses HTTP and the browser relay.
- No transcript, event, or delta persistence anywhere in D1.
- Neither version accepts browser credentials on its agent socket or device credentials on its client socket.
