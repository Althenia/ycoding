# Web package guide

## Design rules

Use Daedalus for frontend reviews. Follow the [repository review checks](../../AGENTS.md#design-rules) for R27 and W158, including the local `Daedalus continuity` cases. Run `bun test --cwd apps/web ./src/styles/design-md.test.ts` and `python3 ~/.agents/skills/daedalus/scripts/design_md.py lint apps/web/DESIGN.md --strict` from the repository root.

Read [`../../DESIGN.md`](../../DESIGN.md) and [`DESIGN.md`](./DESIGN.md) before changing web UI; their approved rules bind. `src/styles/design-md.test.ts` fails when `DESIGN.md` token values drift from `src/styles/tokens.css`, and `src/styles/contrast.test.ts` holds color pairs, including every scrollbar thumb state, to their ratios.

## Project Home

`ProjectsPage` mounts the same `ProjectHome` in the wide detail pane and the phone inspection sheet. A selected Home link names the coordination `group_id` and `device_id`; it does not select the Master Session, settle an Inbox request, or send a draft. **Open Master conversation** opens the ordinary Session. Composer drafts stay resident and inert while visiting Home.

Home reads `coordination.continuity` without `sinceRevision`. `project-continuity.ts` rejects another group's, Master's, activation's or revision's publication before display. It does not rank outcomes or treat recorded Project decisions as permission. Inbox reads `coordination.get` participant requests and links to their Sessions. Reconnect and durable inventory, coordination or decision signals revalidate; streaming text does not. A known authority or identity loss clears the publication. Same-identity unavailable reads can retain explicitly stale observations, not active request controls.

Keep keyboard focus and the visible action anchored during Home refreshes. A native close event from an already unmounted sheet must not dismiss the destination Session. Run `bun test --cwd apps/web ./src/remote/ui/projects.test.tsx ./src/remote/queries.test.ts ./test/remote-project-continuity.test.ts` and the configured-Chrome `bun test --cwd apps/web verify/projects.integration.test.ts verify/mobile-native.integration.test.ts`. Use `YCODING_WEB_CAPTURE_DIR` for private fixture captures from the Projects tests.

## Browser integration verification

### Connected evidence and native composition

Keep one `EvidenceContext.Provider` around the selected workspace, including the resident composer. Board and Timeline use the owning message as well as the event ID when returning to an attempt. A command preview can identify a displayed subject but never a prior success. Timeline history uses `historyKey` for both endpoints and the inspected event, excludes gates and rechecks the selected range before opening evidence.

`evidence-model.ts` validates a selected output line, file and diff side, or source rows against the same event. `NativeCard` scopes model IDs to the owning reply part; local calculations and model IDs are not tool results. Keep row indexes in source order coordinates, not filtered positions. Rebuild the selected excerpt from current evidence before sending. An existing reference must be removed before replacing its selection. Return to evidence reopens the frozen comparison without resubmitting it.

`src/remote/ui/reading-room.tsx` owns the selected Session's Board exploration, Timeline history and evidence context. `evidence-model.ts` joins a Timeline event to its exact message and tool call, with captured files attributed to the message only. The Board's terminal rows open that attempt in Focus. Locate in Timeline keeps the same event. Use shared `commandPreview` for display only. Compare prior success requires an earlier matching full command and working directory with a confirmed zero exit. Attach both adds removable references, not text or a pending prompt. Explicit Send checks the resident revisions again with `evidencePrompt` before sending through the existing composer. The client does not replay the command. Stale items remain visible for removal.

`src/remote/view-model.ts` separates only the complete terminal [recorded context](../../specs/session.md#connected-context) from a user prompt for display. Render labels and excerpts as untrusted text, not Markdown. Keep the original for delivery, copy, edit, retry and revision checks. Check the sent bubble and previews with `bun test --cwd apps/web ./src/remote/ui/conversation-folio.test.tsx ./src/remote/ui/evidence-model.test.ts`.

`src/remote/ui/native-composition.tsx` renders assistant components from the shared `@ycoding-ai/remote/atelier` decoder. Keep the renderer separate from recorded tool results and the existing sandboxed artifact viewer. Only the shared `calculate` function evaluates local parameters. Keep malformed or partial component source readable and never turn text into an action.

Run `bun test --cwd apps/web ./src/remote/ui/evidence-model.test.ts ./src/remote/ui/evidence-source.test.tsx ./src/remote/ui/atelier-data.test.tsx ./src/remote/ui/native-composition.test.tsx ./src/remote/ui/atelier-views.test.tsx ./src/remote/ui/board-model.test.ts ./src/remote/ui/board-sheet.test.tsx ./src/remote/ui/prompt-units.test.ts ./src/remote/ui/timeline-model.test.ts`. With the supported headless browser below, run `bun test --cwd apps/web verify/connected-evidence.integration.test.ts`. Set `YCODING_EVIDENCE_CAPTURE_DIR` to a fresh private absolute directory to retain the synthetic renders.

For Activity counts and compact footer continuity, run `bun test --cwd apps/web ./src/remote/ui/status-footer-model.test.ts ./src/remote/ui/team-model.test.ts ./test/remote-team.test.ts` and, with the same headless browser, `bun test --cwd apps/web verify/guardrail-family.integration.test.ts verify/remote-shell-layout.integration.test.ts -t 'Session activity order|replaces the phone Team bar'`.

### Meeting

`src/remote/meeting.ts` owns project history, scoped `meeting.review` reads and guarded `meeting.revise` changes. `src/remote/ui/meeting-engineering.tsx` owns the private review, correction, evidence reader and recording import. Match the connected computer, workspace and generation before using a reply. Keep draft text in memory only. Recheck the selected revision and its finalized evidence after reconnect or an uncertain change. Refresh is read-only. Keep the recording provider choice explicit for a file and omit it for a saved package. Never start passive capture from Web; only stop or recover a reported YMinutes passive recording with its original Session. Live Translate permits only an explicitly selected Private Copilot with room speech off. Reject a public mode before Start, Join or a change of mode. Never silently switch profile, audience or capture source. A clip or frame is a cancellable read via `meeting.revise` for one finalized moment and revision. Check identity, size, type and SHA-256 before display. Keep its bytes out of logs, caches and Session inputs. Release the preview when it closes or its authority changes. A draft does not start implementation. Open the linked Session through the normal Session route and return to the reviewed scope. Check `bun test --cwd apps/web ./src/remote/ui/meeting-engineering.test.tsx ./src/remote/ui/meeting-recents.test.tsx` and the local `verify/meeting-v3-parity.integration.test.ts` cases for private review, exact reader recovery and work navigation.

`src/remote/meeting.ts` sends workspace-scoped participant operations. Never pass a Location, key or connector URL. In New meeting the Meet link is optional. Keep the microphone off by default. With no Meet link, `meeting.start` requests host consent for the selected source. Switch or retry through `meeting.control` on the same meeting and private Session. Only `capture_state` of `flowing` with fresh audio means recording, not Ready or a successful request. A validated link uses `meeting.join` instead. Keep the host page URL private. A link sent in chat uses the separate `meeting` tool. Use the returned Session for private work. Reconnect reads snapshots, never replays a participant action. Keep `meeting.prompt` private and its optional transcript evidence off by default. An unconfirmed admission requires checking the Session and an explicit same-ID retry or discard, not automatic resubmission. Only `meeting.speak` carries the separately reviewed statement. The Meeting bar reads activity from the selected Session; participant snapshots never imply work completion. `readMeetingReadiness` and `readVoiceReadiness` decode `meeting.capabilities` for the selected machine and workspace; the shell reads it once per device, generation and workspace, clears the previous answer when that scope changes and never rereads on streaming updates. Not ready, unknown or failed readiness shows disabled controls with the server `setup_issue` and sends nothing. Check `bun test --cwd apps/web src/remote/wire.test.ts src/remote/ui/meeting.test.tsx` and the local browser cases in `verify/new-session.integration.test.ts` and `verify/meeting-v3-parity.integration.test.ts` with the browser below. Check blank, invalid and valid links separately.

`src/remote/decision-dock.ts` selects automatic cards for Board, Focus and Timeline, not the Review inventory. Check `bun test --cwd apps/web ./src/remote/decision-dock.test.ts` and the local `Defer preserves` cases in `verify/reading-room.integration.test.ts` for explicit Review, composer focus and reconnect.

### Voice & audio

`src/remote/ui/voice-audio-settings.tsx` owns the draft, `voice-preference.ts` owns browser preferences and `voice-audition.ts` owns one preview generation. `voice-preview.ts` requests only sample output from the selected machine. The machine owns the provider and API-key profile (`voice.provider`, `voice.<provider>.profile`); the browser stores and sends no profile. `voiceGate` in `voice-preference.ts` is the single readiness check: unknown, loading, failed, off or unconfigured readiness disables cloud chat, auditions, Save & try and Live Control voice with its reason, and there is no active-profile or browser fallback. `VoiceAudioPanel` offers On this device and the configured provider and shows the profile read-only. Run `bun test --cwd apps/web ./src/remote/voice-preference.test.ts ./src/remote/voice-audition.test.ts ./src/remote/voice-preview.test.ts ./src/remote/ui/voice-audio-settings.test.tsx ./src/remote/ui/voice-control.test.tsx` and the configured Chrome `bun test --cwd apps/web verify/voice-audio.integration.test.ts verify/voice-audio-text-scale.integration.test.ts verify/voice-chat.integration.test.ts`.

`src/remote/voice-output.ts` owns browser speaker selection, presented by `src/remote/ui/voice-output.tsx` and `voice-output.css`. Apply the selection to the next Web Audio playback. A missing selected speaker blocks playback rather than redirecting it; device speech follows the operating system. Check `bun test --cwd apps/web ./src/remote/voice-session.test.ts ./src/remote/ui/voice-audio-settings.test.tsx`.

### Notifications

Keep task failure separate from task completion. Apply the system notification content choice on the page and in the service worker. In-app sounds are separate from voice output. Check `bun test --cwd apps/web ./src/remote/notifications.test.ts ./src/remote/ui/notifications.test.ts ./src/remote/ui/settings-v3.test.tsx` and the store notification cases below. Browser fixtures prove the payload, not what the operating system displays.

### Live control

`src/remote/interaction-control.ts` reads `session.interaction.status` strictly: an unknown `control` mode or malformed `task` hides the row instead of rendering control. Steering, Pause and Stop action go through `session.interaction.control` (`{generation, action, text?, source: "typed"}`); Resume and Stop control keep their own operations. A mutation runs once and never replays. Stop control, Pause and Stop action stay available while a correction is held: Pause suspends the grant, Stop action cancels the current work and keeps it, Stop control revokes it, and a repeated one of the same kind is not sent twice. A late success or failure of a superseded correction changes neither the busy state nor the notice. The client names the controlled machine from the status `machine`, else the selected machine. Live Control voice shares the `voice` readiness above; until it is ready the row shows a disabled Voice button with the setup reason. `src/remote/live-control.ts` turns recorded `session.synthetic` facts (`metadata.liveControl`) into Focus notices and Timeline `control` cards and places one Board `live` sheet on the anchored prompt; these facts are never steer prompts. Run `bun test --cwd apps/web ./src/remote/interaction-control.test.ts ./src/remote/live-control.test.ts ./src/remote/projection.test.ts` and, with the configured browser, `bun test --cwd apps/web verify/interaction-control.integration.test.ts`.

### Local browser setup

`bun test` loads `test/solid-preload.ts` through `bunfig.toml` to compile JSX with the installed `vite-plugin-solid` compiler in SSR mode. Keep DOM rendering checks in the real-browser integration suites; the Bun source suites have no browser DOM.

Browser-driven checks are local-only integration tests and must not run from `src` unit suites or CI. From the repository root, provision a Chrome for Testing build (major 152 or newer), then run selected product-state, responsive-layout, design-contract, or public-route files:

```sh
browser="$(bun script/chrome-for-testing.ts .cache/chrome-for-testing)"
YCODING_WEB_CHROME="$browser" bun test --cwd apps/web verify/public-fidelity.integration.test.ts
```

`YCODING_WEB_CHROME` is required. `script/chrome-for-testing.ts` downloads Stable Chrome for Testing, checks the minimum major and verifies the archive against its metadata. Web checks also accept an installed Chrome or Chromium executable at version 152 or newer. Extension checks use Chrome for Testing. Native paired-browser acceptance retains its installed Chrome host. Integration tests start local Vite servers and use Chrome DevTools Protocol without adding a package dependency. Remote fixture states use product scenario names; viewport dimensions and all other fixture query parameters remain explicit.

Run `bun test --cwd apps/web verify/focus-inspector.integration.test.ts` with `YCODING_WEB_CHROME` set to check the Focus route and the mounted inspector at 320px and 440px. Set `YCODING_FOCUS_CAPTURE_DIR` to a fresh absolute private directory for original synthetic PNGs. Mounted tests isolate inspector behavior; only route tests cover shell integration.

`verify/scrollbar.integration.test.ts` is the only suite that launches Chrome with visible scrollbars (`launchBrowser(..., { scrollbars: true })`). The other suites pass `--hide-scrollbars`, which hides styled scrollbars but still reserves `scrollbar-gutter`, so their geometry includes the reserved gutter; assert scrollbar rendering only in the visible-scrollbar suite.

Use native wheel, touch, keyboard, or jump controls to leave latest-follow before positioning a conversation reader. Do not use `scrollIntoView()` alone for this transition. Await the reader's visible navigation state before measuring hover, focus, or hit targets.

## Transcript selection, copy, message actions and links

The [runtime connector test](../runtime/README.md) can run the transcript evidence journey against a synthetic producer through a real local relay.

`verify/transcript-interactions.integration.test.ts` drives native mouse drag, wheel, copy command, Escape and clicks against the remote fixture. Run it after changing `src/remote/ui/{virtual-rows,transcript-nav,transcript-copy,markdown,transcript-links,conversation}` or `verify/cdp.ts` (`bun test --cwd apps/web verify/transcript-interactions.integration.test.ts` with `YCODING_WEB_CHROME` set).

`src/remote/ui/artifact-preview.tsx` owns Session previews above virtual rows. Keep report code in the opaque `artifact-report.tsx` frame, never in the application document. `src/pwa/artifact-stream.ts` passes private ranges between the active page and service worker without storing bytes. Run `bun test src/remote/artifact.test.ts src/pwa/offline.test.ts src/service-worker.push.test.ts` and the transcript browser check above for this path.

## Subscription media

`src/remote/presentation/media-results.ts` identifies local tool results, including nested calls. `src/remote/ui/image-results.tsx` and `video-results.tsx` present them. Before reading content, `src/remote/store.ts` checks the resolved kind and actions for status, poster and original. `src/remote/video-artifact.ts` pins each range to the resolved revision. Job actions prepare drafts; opening history must not contact a provider.

Run `bun test ./src/remote/video-artifact.test.ts ./src/remote/store.test.ts` and the `subscription images:` and `subscription videos:` cases in `verify/accepted-ui-static.integration.test.ts` with the verification build.


## Managed image reuse

Bound resolved managed-image reuse to 32 sources and 8 MiB of data-URL text, evicting least-recently used sources without invalidating mounted previews or lightboxes. Coalesce pending reads independently of that resolved budget; never abort a pending read for cache eviction. Preserve MIME validation, explicit retry, and selection/connection teardown. Evicted sources may be fetched again.

Run `bun test test/remote-image.test.ts src/remote/image-cache.test.ts` and the configured-Chrome `bun test verify/image-cache.integration.test.ts` after changing this cache or its ownership.

## Prompt delivery and reconnect stability

Session voice uses `src/remote/voice-session.ts` to own one explicit start through stop and `src/remote/voice-remote.ts` to consume the shared authenticated voice stream. `src/remote/voice-audio.ts` and `voice-audio-worklet.js` own browser capture and playback; do not retain or log PCM. Voice playback interruption never calls the Session work interrupt. A hidden or switched Session releases both the browser audio resources and the stream. The voice document policy belongs to the Worker, and navigation across the Remote boundary loads a new document; an offline shell does not replay a microphone grant.

Exercise `bun test --cwd apps/web ./src/remote/voice-audio.test.ts ./src/remote/voice-session.test.ts ./src/remote/ui/voice-control.test.tsx ./test/remote-voice.test.ts ./src/routes.test.ts ./src/pwa/offline.test.ts`. The [Worker route tests](../../infra/cloudflare/test/router.test.ts) exercise the document boundary with synthetic requests. With the configured Chrome, also run `bun test --cwd apps/web verify/voice-chat.integration.test.ts verify/voice-document.integration.test.ts`; the voice render uses a synthetic AudioContext media source, never a microphone.

Use `productionTimers: true` with `transportFixture` to exercise the Web factory's actual cadence and backoff. Run `bun test --cwd apps/web ./src/remote/transport-lifecycle.test.ts ./src/remote/transport-liveness.test.ts ./test/remote-unsubscribe.test.ts ./test/remote-track-fragments.test.ts ./src/remote/store-notifications.test.ts` from the root. For real sockets use the [local recovery driver](../../infra/cloudflare/AGENTS.md#browser-recovery). Its Chrome launch guard is tested separately with `bun test --cwd apps/web ./verify/recovery-chrome.test.ts`.

Prompt, command and skill submissions stay accepted while offline, reconnecting or loading placement: the composer releases its draft immediately into an optimistic user bubble with the animated `.delivery-status__dots` receipt, queues the send under its stable idempotent `messageID`, reconciles against reloaded snapshot and pending state on reconnect, and retries automatically with bounded backoff without rendering red send-error strips or error toasts.

A refused or unconfirmed model switch is not an idempotent admission. Only transient switch failures retry automatically. Keep its submitted prompt or command and attachments on hold without automatic replay, including across reconnects, until the user explicitly retries or discards it. Check `test/remote-session-send.test.ts` and `src/remote/ui/conversation-folio.test.tsx`.

For a prompt with reviewed evidence, the composer passes a local revision check to `sendPrompt`, never a wire field. Check it again before preparation and dispatch. Hold failed or uncertain admissions for explicit recovery, retaining their original input ID and showing the observed reason. Reconnect may reconcile an admission, not replay the ask. An explicit retry must still match the original source. Check `src/remote/store.test.ts` and `src/remote/ui/conversation-folio.test.tsx`.

Reopen, close, offline hold/wake and same-device reconnect transitions batch state updates atomically and retain last-confirmed rail, carousel, catalog, team, todo, workspace, MCP App, interaction and captured-change state while revalidating in the background.

The store's `live` state (`loading`, `live`, `recovering`, `unavailable`, a `verified` flag and the observed cause) owns selected-Session recovery. One subscription attempt runs per connection and selection; a lost track, a reconnect, the machine's `status` frame or `inventoryInvalidated` resumes a recovering Session, and a refusal that names the Session (`not_found`, `unauthorized`, `forbidden`, `session_not_allowed`) waits for `inventoryInvalidated` or a reopen. Nothing polls while the machine is away. The transport settles a typed `AGENT_UNAVAILABLE` at once (offline reporting depends on it), settles a typed `OUTCOME_UNKNOWN` as unknown without replay, and never repeats a read a dropped connection cut off: an older connector closes the connection on an operation it does not know. Run `bun test src/remote/recovery.test.ts src/remote/transport-resend.test.ts src/remote/store.test.ts` after changing this lifecycle.

Only the head snapshot for the current connection, selected Session, and live subscription completes hydration. History pages never complete hydration. Reuse paged history only when the new head overlaps a previously confirmed row from the same Session and source epoch. A new source epoch replaces the old projection and its cursors, even if the new watermark is lower. Public durable sequences can skip; a skip alone does not trigger repair. Inventory notifications coalesce into watermark probes. A failed probe or a watermark already covered by the view does not trigger a head read. If a repair fails, a later probe can retry against the same newer watermark.

A loss during a head read or its follow-up state reads queues one more repair on the same live subscription. Switching Sessions aborts obsolete selection reads, not mutations or subscription settlement. Family shell invalidations share one read and coalesce into one trailing refresh. Cover both transport mappings and the Team controls with `bun test ./test/remote-sync.test.ts ./test/remote-team.test.ts`.

Record one `transcript.load` sample when an owned head is applied, including ordinary opens, switches and reloads. The sample times the head read through application, not browser paint; canceled or obsolete heads and older pages do not contribute a completion sample. Machine uploads use the existing telemetry consent and batch rules.

A segmented read claims only locally held row revisions and SHA-256 byte segments from the same device, Session and source. Validate the ordered page and its reconstructed byte size before publishing it. Revalidate earlier loaded pages along the new cursor chain after a gap; a head match alone cannot certify an older row. Legacy conditional replies keep their existing head-only behavior.

## In-app web update

The production service worker (`src/service-worker.ts`, built to `sw.js`) carries `__YCODING_BUILD__`, the digest from `buildIdentity` in `src/pwa/update-protocol.ts` of the built `index.html`. `vite.config.ts` computes it, so every client build that changes a hashed bundle also changes the worker's bytes. A first install takes control at once. A newer worker precaches and then waits; only an `ycoding:activate-update` message from a page makes it call `skipWaiting()`.

`src/pwa/update.ts` (`appUpdate`, started by `src/pwa/register.ts`) offers a waiting or still-installing build once it is installed behind a controlled page. It checks for a new build every 30 minutes and when the page becomes visible again or comes back online, at most once a minute. `UpdateNotice` (`src/pwa/update-notice.tsx`, mounted in the root route) renders on every route in a browser tab and in the installed app. Nothing reloads without the reader's action. **Update** holds while unsent work is open: composer drafts and attachments (including other resident Sessions), uploads, answers in an open form, or a message still being delivered. The workspace and composer register their retained work with `appUpdate.holdWhile` and release their checks on unmount. Otherwise it hands control to the waiting build and reloads once it controls the page, re-checking unsent work before that reload. When another tab already handed control over, **Update** reloads at once. **Later** hides the offer until a newer build installs. The update replaces only the web client; it never updates a connected machine's runtime. Run `bun test src/pwa/update.test.ts src/pwa/update-notice.test.tsx src/pwa/offline.test.ts` after changing this flow.

## Fatal records

`src/boot.tsx` and `src/lib/crash.ts` record a failed start (`boot`) or an unhandled root render failure (`root_render`) as a bounded, fixed-field entry under `localStorage["ycoding.crash"]`, once per page load, and rethrow the original error. Never store an error message, stack, URL, route or payload there, and never record an error an inner boundary handled. Run `bun test src/boot.test.tsx`; the record's contract is in [Crash records](../../docs/runtime.md#crash-records).

## Composer discovery

`store.loadCatalog` starts two `catalog.get` reads per Session or workspace: `commandsOnly: true` in the input and an ordinary full read. A scoped command result updates slash and palette options without enabling agent, model or skill controls. The full result supersedes it. A replacement Session source invalidates both lanes; never let a late reply repopulate that target. Retry refreshes discovery only, not the draft. Keep local actions independent of both reads and keep template execution on the runtime.

Run `bun test --cwd apps/web ./src/remote/ui/composer-logic.test.ts ./src/remote/ui/composer-action.test.ts ./src/remote/ui/conversation-folio.test.tsx ./src/remote/recovery.test.ts ./test/remote-session-send.test.ts ./test/remote-data.test.ts ./verify/remote-catalog-recovery.integration.test.ts`. With the configured browser, run `bun test --cwd apps/web verify/model-replay.integration.test.ts -t 'instant slash'`.
