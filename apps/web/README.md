# @ycoding-ai/web

The YCoding public site and remote workspace: a SolidJS application built with Vite.

Ownership: everything under `apps/web/**`. Root manifests, lockfile, CI workflows, the Cloudflare relay, and the shared contract package are owned elsewhere.

## Review a check

On Board, filter by `failed`, select sheets with Space, or open a terminal attempt in Focus. Select an output line or a line in a recorded change. **Locate in Timeline** finds that same attempt; **Inspect history** narrows the events by range and kind. **Compare prior success** uses a matching recorded command and working directory, not just the command shown on the card. **Return to live** resumes following the Session without rerunning anything.

**Attach reference** or **Attach both** adds removable context to the draft. For a model table or chart, select rows or points and inspect the containing reply to use that selection. Your question stays editable. Remove a stale reference before sending. **Send** submits the question and labeled, untrusted excerpts. Use **Return to evidence** (under **Panels** on phones) to review the comparison again.

## Scripts

| Script | Purpose |
| --- | --- |
| `bun run dev` | Vite development server on port 3002. |
| `bun run build` | Production build into `dist/`, including `sw.js` at the site root. |
| `bun run preview` | Serve the built output for inspection. |
| `bun run test` | `bun test ./src`. |
| `bun run test:integration` | `bun test ./test`. Requires a production build and fails when `dist/` is missing. |
| `bun run typecheck` | `bun check`. |

## Dependencies

Runtime: `solid-js` (catalog) and `@ycoding-ai/remote` (workspace) for the relay envelope, operation list, and HTTP response types.
Development: `vite`, `vite-plugin-solid`, `typescript`, `@types/bun`, `@tsconfig/bun`.
Routing, theming, icons, dialogs, and the service worker are implemented here without additional packages.

## Surfaces

- `/` — landing page: hero, capability strip, local-execution trust section, install guidance, remote status.
- `/docs/*` — documentation shell with grouped navigation, keyboard search, on-page headings, code blocks with local scrolling and copy, and honest empty states.
- `/changelog` — curated release history with year and change-type filters.
- `/remote`, `/remote/sessions`, `/remote/usage`, `/remote/settings` — the remote workspace: device and session header, session list, conversation with streamed assistant text, tool and terminal output, permission/guardrail/question replies, sticky composer with explicit delivery mode, interrupt, autonomy and goal controls, dismissible in-app notices for live events, and device enrollment plus notification preferences.
- `/sw.js`, `/manifest.webmanifest`, `/offline.html`, `/robots.txt`, `/sitemap.xml` — PWA shell files plus crawler metadata. `sitemap.xml` is emitted by the build from the published documentation allowlist; `robots.txt` disallows the private workspace and names the sitemap.

## Sending from the composer

Type `/` for local actions. In a Session, `/goal` followed by an objective works without waiting for discovery. Configured commands such as `/dev:xxxx ship now` appear as soon as the machine reports them. The browser sends the name and arguments, never a locally expanded template. An unresolved command stays in the editor with its attachments. **Retry catalog** refreshes the list without submitting anything. Send again when ready. A path such as `/tmp/a.txt` is plain text; an unknown name becomes ordinary text only after full discovery.

Model and effort changes apply on the next send. You can keep typing while the switch is pending. A refused or unconfirmed switch holds that submission separately from newer drafts. Check the Session, then choose **Retry model switch and send** or discard it. Sending an answer or changing approval does not wait for model selection.

## Boundaries

- **New Meeting** opens from New chat. Choose a workspace, engineering agent and model, live provider, saved profile and voice. Start a private Session without joining, or enter a Google Meet link or code and choose **Join meeting**. The visible self-hosted participant waits for the host to admit it. Speech is off by default. Participation defaults to **When addressed**; choose **Active** to allow responses without a direct address when speech is enabled. **Listen only** and **Private** keep the participant silent. If the selected agent isn't confirmed, **Retry agent change** checks the existing Session and retries only that selection. Join separately afterward. Use Meeting details to check admission, read reported notes or review the text before explicitly choosing **Speak**. Reconnect refreshes status without sending anything again. Chat, tools, approvals and work after leaving stay in the normal Session. Reopen the current meeting through New Meeting in the same workspace. The browser never joins directly or asks for a provider key.

- **Head metadata is route-owned and single-sourced.** `src/seo/metadata.ts` resolves one metadata object per path. Published pages get a canonical URL on `https://ycoding.althenia.app`, a description, and OpenGraph plus Twitter summaries; the private workspace and unknown or unpublished paths get `noindex,nofollow` and no canonical. Canonical URLs are built from the normalized path alone, so query strings and fragments never reach the head. The client owns these tags at runtime, while `index.html` carries the matching pre-hydration baseline for crawlers and social previews that do not run JavaScript. `src/seo/sitemap.ts` lists the same public routes and derives from `PUBLIC_DOC_PATHS`, so the sitemap follows the documentation allowlist instead of a second URL list.
- **Public documentation is authored, not generated.** `src/content/docs/pages/*` holds the allowlisted pages; `registry.ts` maps them to the approved routes. `src/content/boundary.test.ts` fails the build if published copy leaks relay topology, hosting provider names, internal package paths, private plans, or credential-shaped values, and `registry.test.ts` fails if a page appears outside the approved route list.
- **The service worker caches the static shell only.** `src/pwa/offline.ts` owns the precache list and the blocked-path policy; `src/service-worker.ts` never intercepts API, authentication, or socket traffic and registers no background sync or mutation queue.
- **Alerts are live-only.** `src/remote/notifications.ts` maps the payloads the relay forwards to the five configured categories and delivers them into the store's in-app notice list and, only when the browser already granted permission, to a desktop alert with fixed generic wording. A category keeps one in-app notice, so repeats replace instead of stacking. The store derives alerts where a live event reaches the projection, so an event dropped as a duplicate raises one alert and the snapshot, history, and reconnect paths raise none. Alerts end with the connection that raised them: sign-out, a rejected credential, a new connection (a device switch or a manual reconnect), a deliberate disconnect, and store disposal close the notices and the desktop alerts, while an automatic reconnect keeps them. A deliberate close raises no device-disconnected alert. The delivery itself stays usable, so the next connection raises its own alerts. `NotificationSettings` requests browser permission only from its explicit button.
- **One session subscription per connection.** The relay registers a client's subscriptions per socket and the agent refcounts them, so `session.unsubscribe` is only sent for a session the live connection registered. Selecting another session releases the previous one, a selection that loses a race releases the subscription it registered itself, and a connection that replaces another starts with no subscriptions and ignores the replaced socket's late status.
- **Remote data is real or absent.** The workspace renders the store's state and keeps the account separate from the relay connection: checking the account, signed-out, not-configured, no machine enrolled, no machine selected, connecting, connected, offline, or error. An open authenticated relay that rejects the current `session.list` request with `agent_unavailable` marks the selected device offline while retaining the signed-in owner and enrolled devices; a later successful advertised list restores the connected state. Other read failures and closed sockets remain connection errors rather than claims that the device is offline. A browser whose account read has not settled yet is shown as checking the account, never as signed out, and a signed-in account with no usable machine is never rendered as signed out either. It never renders sample conversations, and an action that fails to settle stays visible as an unknown outcome instead of being replayed automatically.
- **Mobile machine selection is explicit.** Below 480px, the machine picker is a keyboard-contained dialog. Selecting an option stages it until **Confirm Selection**; Escape, the close control, or the backdrop discards that choice and returns focus to the trigger. Wider layouts select immediately from the popover. Only currently available options can be confirmed.
- **Session creation uses backend choices.** New session appears in Sessions, the conversation sidebar, and the empty conversation. The dialog lists previously opened repositories from `workspace.list` and sends only an opaque workspace ID and a fresh Session ID to `session.create`. Creation stays idle until the user sends a prompt. Unknown outcomes retain the same ID for an explicit check or retry; closing the dialog does not cancel creation or navigate after late success. Selecting an existing Session opens Conversation directly.
- **Drafts belong to the remote store.** Unsent text is held per Session through remote-route navigation and same-machine reconnects, including an account refresh that reports the selected machine offline. A machine switch, explicit disconnect, sign-out, or store disposal clears it. Page reloads do not retain drafts.
- **One account read owns the account state.** `GET /api/me?relay=5` is the source of the owner, the device list, and the automatic single-device connection. Both account and device-list reads (`GET /api/devices?relay=5`) report v5 connector presence without changing the response shape. A read applies only while its account context still owns the store. Sign-out, a rejected relay device, a deliberate disconnect, and a newer read all invalidate a read that is still in flight. A relay rejection tears down the selected device and refreshes the account without first deleting the signed-in owner: a 401 or 403 answer signs the browser out, while a failed refresh retains the known account. Device history remains available to settings; automatic connection selects only the single active device, never a revoked one.
- **Keep the one-use enrollment code separate from the identifier.** `enrollmentInstructions` builds `ycoding remote enroll <enrollmentID> --relay <origin>` for the current site; the one-use code is displayed separately and never enters the command, because the CLI reads it from a hidden prompt.
- **Streaming is contract-driven.** `src/remote/projection.ts` projects the actual `packages/schema` event payloads, including `Model.Ref` objects rather than strings, and counts events it does not display. `session.snapshot` loads durable history only: a finalized text or reasoning ordinal is protected against delayed fragments, a fragment for an unfinished ordinal still streams, and fragments received while a snapshot is in flight are replayed on top of it. The durable `Event.Seq` watermark advances per session aggregate, so duplicates are dropped and a gap forces exactly one canonical re-read.
- **Full messages and managed images belong to the live connection.** A v5 resync marker refreshes the Session snapshot and can name a projected message to read with `session.message`. Managed images use `session.attachment.read`. When the socket declares bulk delivery, the browser sends an authenticated, same-origin GET to `/api/remote/devices/:deviceID/sessions/:sessionID/messages/:messageID` or `/attachments/:digest` under the same Session path. The GET carries `connectionEpoch`, `requestID`, and `transferID` from that declaration. The browser validates the bounded protobuf or image body and waits for the socket's terminal result before displaying it. Selection changes cancel the old read. The service worker leaves `/ws` and `/api` on the network and never caches these reads.
- **Terminal output keeps the device's page and its limits.** The projection keeps the `Shell.Output` page the device sent — its text, `cursor`, `size`, and `truncated` — on both the live `session.shell.*` events and the snapshot message; no local character cap drops device output. The collapsed view is a pure preview (`previewText`), "Show more" renders the whole fetched page, and the device's own limit is a separate notice (`shellOutputNotice`) that names the retained byte count, so a "Show more" control never stands in for output the device did not send.
- **Reading past the first page is one explicit request per click.** `RemoteStore.loadShellOutputPage` sends one `session.shell.output` request for the session that owns the shell, carrying the shell's own recorded ID, the client's absolute byte cursor, and a 65 536-byte page budget, and appends the returned page to the page already held under one byte cursor. It never pages on its own and never polls: a page that adds nothing while the device still holds bytes renders as a held incomplete character with a retry, and the control disappears once the cursor reaches the captured size. "Show more"/"Show less" expands only the text the client already holds and stays separate from "Load output"/"Load more output". Loading, a refused or failed request, an unsettled read, and an unsupported operation are each reported through `shellOutputPaging` without changing the text. A page is applied only while the selection that opened the read still owns the view, only to the shell it names, and bytes a durable update already delivered are dropped instead of repeated. A shell tool part renders the same control for the shell the device reported in `structured.shellID`; no capture path or marker text is ever read.
- **Tool detail keeps what the device sent.** Tool parts retain the `ToolState.*.structured` record (`shellID`, truncation state, exit status) for correlation, and tool text renders as received: the projection rewrites no marker text and strips no device path from the authenticated owner's own output.
- **Captured file changes come from the connector's own summary.** The store reads every page of `session.capturedChanges.list` for the selected Session and renders one Edited files card on each prompt segment's last assistant message from it; the unfinished segment's card stays hidden while the Session runs. The browser reads no file-change ledger, and an older machine without the operation shows no card and no error.

Usage opens with one dashboard read that requests a provider refresh. The main Refresh button also requests one. Section retries and uncached report filters read without forcing a provider refresh, and filters request only the reports they change. While the dashboard is preparing, an inventory invalidation from the connected machine reads the waiting sections without forcing a refresh. Pushes during a read share one follow-up if sections are still preparing; ready or failed sections do not start another read. If the report selection changes during settlement, the old reply cannot replace the current overview, quotas, or reports.

## Deployment expectations

The built `dist/` is served at the product origin with an SPA fallback to `index.html`. A separate asset-publishing step (owned by the parent) exports the installer, configuration schema, and example configuration so these canonical paths resolve:

- `/install.sh`
- `/ycoding.schema.json`
- `/examples/ycoding.jsonc`
- `/sitemap.xml` — emitted by `vite build` from the documentation allowlist, not by the asset publisher

`src/content/site.ts` is the single place that references them.

## Brand assets

`public/brand/ycoding-mark.svg`, `public/icons/icon-256.png`, `public/icons/icon-512.png`, and `public/icons/icon-maskable-512.png` are byte-identical copies of the canonical files in `assets/brand`. The any-purpose app icon centers the Y within about 62% of the tile; the manifest declares the full-bleed `icon-maskable-512.png` as its only maskable icon, and it is also the `apple-touch-icon`, so platform masks keep padding around the mark. `src/brand-assets.test.ts` fails if a copy drifts; regeneration belongs to the repository brand generator, not this package.

## Verification

A bare word argument selects by filename rather than by directory, so `bun test test` also matches source tests. The scripts pass explicit relative paths (`bun test ./src`, `bun test ./test`), which select by directory: `bun run test` selects the source suite and `bun run test:integration` selects the integration files under `test/`.

```
bun run typecheck
bun run test
bun run build
bun run test:integration
```

- `bun run test` states the source-level behavior: route matching, route head metadata (canonical, OpenGraph, and noindex decisions), sitemap routes drawn from the documentation allowlist, defensive storage, theme resolution and persistence, the service-worker cache policy, the documentation allowlist and publication boundary, changelog integrity, the online/offline notice rule, event projection, shell output metadata with its preview, device-limit, and page-control helpers, paged output merging with its duplicate-drop rule, tool structured retention, recorded file-change projection, notification categorisation, and notification channel gating.
- `bun run test:integration` states client behavior against real local boundaries: the relay envelope over a real HTTP and WebSocket double (`test/relay-double.ts`), snapshot synchronization (duplicate suppression, missed-sequence re-read, finalized-ordinal protection, fragments received during a reload), request replies, alert delivery from live events, alert lifetime across sign-out, credential rejection, and device switch, session subscription release including a superseded selection, recorded file-change ledger reads on selection and reconnect with live-record precedence over a pending read and a fence for a read that settles after the selection moved (`test/remote-file-changes.test.ts`), explicit shell-output page reads with their cursor, page budget, in-flight de-duplication, stalled held tail, unsupported-device copy, and fences for a selection or connection that moved while a page was in flight (`test/remote-shell-output.test.ts`), and the built artifact served by `vite preview` (routes, service worker, PWA files, responsive CSS).

The integration suite deliberately fails instead of skipping when `dist/` is absent, because an unbuilt artifact is a missing verification step.

### Browser verification fixture

`verify/remote.html` renders the real store, projection, and workspace components against a synthetic transport and account client. It exists to check interface behavior in a browser without a hosted relay or credentials.

```
YCODING_WEB_VERIFY=1 bun run build
bun run preview --host 127.0.0.1 --port 4319
# open http://127.0.0.1:4319/verify/remote.html  (add ?view=settings for the settings surface)
```

The fixture is an extra build input only when `YCODING_WEB_VERIFY=1` is set, and its page states that the data is synthetic. A production build must not contain it; confirm after `bun run build` that `dist/verify` does not exist.

The fixture's device answers `session.shell.output` with exactly one page per request under absolute byte cursors, including a capture whose second page carries multi-byte characters, a running shell whose first read holds an incomplete character, a shell the device does not serve paged output for, and a backgrounded shell tool. With `?connection=offline`, it instead keeps the synthetic browser relay open, advertises sessions, and rejects the list read with the relay's structured `agent_unavailable` response. `window.remoteShellOutputReport()` reports the rendered text, device-limit notice, page control, and request state per captured output, so a browser check reads what the real components painted instead of querying the DOM ad hoc.

Fixture limitations: the transport, account responses, devices, sessions, and transcripts are local stubs. It proves interface behavior only — dialog and drawer behavior, stream rendering, request replies including guardrail reviews, reconnect handling, and settings — and it is not evidence for account authentication, device enrollment, relay authorization, or session ownership, which require a configured deployment.

### Interface requirements the browser check verifies

- No page-level horizontal overflow at 320, 390, 768, 1024, 1280, and 1440 pixels across landing, docs, changelog, the remote workspace, settings, and the not-found route.
- Both themes render at 390x844, 1024x1366, and 1440x900 for landing, docs, changelog, and the remote conversation and approval surfaces.
- The stored theme preference is applied before first paint; explicit light and dark override the system preference, and `system` follows it in both directions.
- Offline status text meets the 4.5:1 normal-text contrast threshold against its translucent background in both themes.
- Search and drawer dialogs trap Tab, close on Escape, and return focus to the control that opened them.
- Reduced motion removes transitions, and a 200% zoom leaves no horizontal overflow.
- The composer stays visible and focusable while the transcript streams, and terminal output remains bounded with local scrolling.
- `verify/connected-evidence.integration.test.ts` verifies the `W161`–`W165` Living Atelier, Intelligent UI, and Connected Context journey in Chrome: Board zoom, filtering, and multi-select without hiding pending gates; interactive Focus compositions and isolated artifact expansion; Timeline location, range selection, comparison, and return to live; revision-bound selection-aware removable draft references; explicit single ask and return to evidence; and held-send handling on uncertain delivery without automatic replay.
- A deployment without API routes reports remote access as unavailable and lists no sessions, messages, or devices.

Authenticated account, device, and relay flows are outside this package's verification and depend on a configured deployment.
