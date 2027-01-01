# Product direction

YCoding is a standalone coding agent. The terminal application is the primary supported surface; the responsive remote web client controls the same local runtime. This document specifies maintained product scope; it is not a roadmap and does not promise unimplemented features.

## Product identity

YCoding owns its runtime, terminal experience, package names, configuration, storage, protocol, client, plugin API, and release artifact.

The product goal is a dependable, highly customizable coding-agent runtime with durable execution state, explicit orchestration, and provider-efficient model usage.

Latency and client-timing telemetry is local-only and consent-gated, disabled until the user enables the machine-wide choice.

Sessions and subagents can select named profiles independently for the same provider and model. Explicit selections remain bound to their accounts, with isolated authentication, provider state, and cache affinity; account replacement requires explicit reselection rather than automatic rotation.

A local [app-server](./executor-bridge.md#local-app-server) exposes Sessions to compatible thread-and-turn clients. For a ChatGPT Dot, grant access in YCoding instead: Desktop and `/dots` can attach this computer without starting a separate server. ChatGPT decides which attached computer receives a task.

## Priorities

### Concepts at a glance

| Concept                    | Purpose                                                                                                                 | Read more                                            |
| -------------------------- | ----------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| Session                    | Durable intent, history, pending input, and execution state.                                                            | [Runtime](./runtime.md)                              |
| Location                   | The folder-scoped runtime environment for configuration, tools, and model resolution.                                   | [Architecture](./architecture.md)                    |
| Agent and subagent         | Configured behavior and durable background delegation with inherited limits.                                            | [Repository resources](./repository-resources.md)    |
| Autonomy                   | Explicit control over automatic answers, approvals, and goal continuation.                                              | [Runtime](./runtime.md)                              |
| Permission and guardrail   | Tool authority and family-wide review of high-impact actions.                                                           | [Operator guide](./guardrails-and-provider-usage.md) |
| Interaction                 | One locally approved Chrome tab or macOS window per Session grant, with independent Stop. The `browser.*`, `isolatedBrowser.*` and `session.interaction.*` operations stay separate. | [Runtime](./runtime.md#session-interaction)         |
| Skill                      | Loadable guidance for agents.                                                                                           | [Repository resources](./repository-resources.md)    |
| Workspace memory           | Explicit linked knowledge, separate from transcripts and prompt caches.                                                 | [Memory](./memory.md)                                |
| Provider cache and quota   | Provider-owned reuse telemetry and read-only usage reporting.                                                           | [Provider efficiency](./provider-efficiency.md)      |
| Native Dots access         | Profile-pinned native control with global opt-in, connection information, and exact typed decisions.                     | [Runtime](./runtime.md#native-dots-access)            |

### 1. Terminal-first delivery

The terminal application is the primary product and release surface. `ycoding service <start|stop|restart|status>` starts, stops, restarts and inspects the managed local runtime independently of a terminal session.

Next-message prediction is runtime-driven (`efficiency.prediction`, defaulting to `"auto"`): the backend detects when an eligible root Session settles into an idle state, generates and caches one follow-up suggestion, serves it in `session.snapshot`, pushes live updates and clears via `session.prediction.updated`, and also supports on-demand `/suggest [hint]` with optional memory scopes. TUI and web render the backend prediction state as subdued ghost text and fill the composer on acceptance without sending.

`/prompt <intent>` drafts one prompt for review in the TUI or web composer. The caller chooses a mode (`start`, `steer`, `queue`, or `goal`) and the same project or global memory scopes. The draft uses the intent, bounded recent conversation, and selected memory, and it is never sent automatically.

Native Dots requires trusted global enablement and an explicitly selected OpenAI OAuth profile pinned to its credential, account, and account generation. A separate backend-wide access preference defaults Off and covers every existing and future eligible Session when On. Session creation and historical family preferences grant no access. The TUI and web **Dots connection** command works from landing, root, and child views and separates configuration, profile, machine, access, and actual transport state. Access changes use an exact global revision. Native task admission and typed decisions use private server-process Channels, not the browser relay or an HTTP fallback. Exact candidates, sources, and revisions preserve explicit denies, ceilings, ownership, archive state, and one-shot settlement for permissions, hard/custom guardrails, Forms, Questions, managed-child questions, deferred reviews, and recovery. Off retires native authority without stopping admitted work or consuming pending decisions. Prompt text grants no decision authority. A native client can create a root Session in any existing local directory and rename, archive, unarchive, or delete eligible roots; pending decisions are delivered to it immediately. Historical events, tables, and external attribution remain readable. See [Native Dots access](./runtime.md#native-dots-access).

The authenticated native Rust executor uses host-user authority for its admitted operations. The profile and access preference gate the channel. Per-operation Session decisions do not gate executor requests.

Direct YCoding tools use a separate, private MCP interface carried by that authenticated executor connection. Sessionless controls expose the backend inventory and Session lifecycle; Session-scoped discovery exposes eligible built-ins, configured MCP tools, and extensions under the target's current agent and Location. Direct invocation preserves normal tool permissions, guardrails, and Project ownership. External invocations have durable identities independent of assistant messages and cloud thread labels. A caller supplies a stable application request ID for a mutation; an interrupted operation with an unknown outcome is not replayed. Prompt receipts report admission, not completed work. Local protocol support does not establish that hosted ChatGPT selected this interface.

Changes that affect sessions, prompts, tools, permissions, subagents, skills, cache diagnostics, or transcript history must be proven through the CLI/TUI path.

Supported presentation surfaces are the terminal application and the SolidJS remote web client. The macOS Desktop app (`apps/desktop`, a Rust GPUI application) is published as the Apple silicon release asset `YCoding-Desktop-v<version>-darwin-arm64.zip` (`script/release-archive.ts:64-66`). The release workflow builds its executable with `cargo build --locked -p ycoding-desktop --bin ycoding-desktop`, and `script/build-desktop-release.sh` assembles `YCoding Desktop.app` and signs it with the pinned `althenia.dev` identity; the workflow has no notarization step. The executable starts only from `Contents/MacOS/ycoding-desktop` inside an application bundle (`apps/desktop/src/main.rs:30-58`). Desktop connects directly to a private bundled backend or an existing shared local backend and lists, reads, starts and continues that backend's native Sessions. The public site and remote client share `ycoding.althenia.app`. The public site publishes its documentation both as pages and as Markdown for AI agents (`/llms.txt`, `/llms-full.txt`, `/docs/<slug>.md`). Opening the remote client while signed out shows only an OAuth sign-in screen; Google is the supported provider. The browser and relay own no repository, shell, tool, model, or Session execution authority. There is no hosted-agent runtime, Electron shell, or native office client in the current product.

[Conversational voice](./runtime.md#conversational-voice) lets a user talk to an eligible Session while its agent works. The speech provider and coding model have separate jobs and usage. Voice does not confer decision authority.

### 2. Current runtime architecture

Supported contracts are the current session, configuration, plugin, client, event, and TUI paths.

New changes extend current contracts; there is one current runtime. Changing stored data requires an explicit, tested migration.

### 3. Durable execution

Sessions preserve user intent and execution state across ordinary process lifecycle boundaries.

Durable state owns prompt admission, session history, instructions, compaction results, orchestration records, and autonomy state. Process-local coordinators may optimize execution but cannot become the sole owner of user-visible state.

### 4. Explicit autonomy

Autonomy state is `{ mode: "normal", permissions, guardrails, answers, execution?, goal?, defer? }`; categories default to Manual and execution mode defaults to Sandboxed. Each category is independent: `manual` waits for a typed decision without a helper call; `approve_for_me` routes eligible decisions to native review; `auto` applies category-specific automatic rules. Permissions Auto settles every `ask` permission request once (`via: auto-permission`, `reply: once`), including explicit-decision requests and prior rejections; configured `deny` rules, permission ceilings, Project coordinator denies and native spending remain enforced. Guardrails Auto approves every guardrail `ask` review deterministically regardless of whether defer is active, while `deny` rules block in every mode. Answers Auto uses a valid explicit default or unique Recommended option first, then a tool-less typed helper for eligible ordinary questions and Forms without external fields. It uses the Session model, profile and variant unless `agents.auto.model` overrides them; unavailable or uncertain results remain unanswered. Native spending and external actions retain their own gates. An Auto or Goal answer uses the same model-visible format as a typed answer, and clients render settled questions without provenance lines.

- `manual`: unresolved decisions wait for typed input, or defer to the review box while defer is active; no helper model runs at ask time.
- `approve_for_me`: the native reviewer evaluates eligible requests and leaves uncertain cases to the user.
- `auto`: settles eligible permission asks and guardrail `ask` reviews under their rules and answers eligible questions under the rules above, within configured denies, ceilings, coordinator denies and native spending gates.
- `execution`: root-family mode (`sandboxed` default or `full_access`), toggled independently via `{ execution }` or `/sandbox`. Sandboxed confines agent shell commands via the OS sandbox backend (macOS Seatbelt, Linux `bwrap`) with no silent fallback; Full Access runs unconfined.
- `goal`: repeated progress toward a durable goal until completion, stop, or a bounded no-progress terminal state. Goal records `accepted` when durably accepted, resumes after restart from durable events without replaying settled work, and completes only after verified acceptance criteria (including no open rework and a passing shell run after the latest edit, write or patch in the family). It grants no permission or review authority.

Effective permissions and answers use `auto` over `approve_for_me` over `manual` across managed-task ancestors, preferring the local Session on ties. Guardrails and execution mode use the root family choice. `inherited` identifies the supplying Session.

Manual and Auto apply directly with no risk-acceptance dialog.

`/defer` toggles the persistent root-family `defer: {}` presence marker without changing category modes, execution mode or the goal. User prompts, steers, slash commands, shell input and skill input do not disable defer. Only an explicit toggle or `{ defer: false }` disables it. Enabling defer holds machine keep-awake and moves unresolved manual requests into the review box; disabling it releases the family hold. Startup restores persisted holds before serving Sessions without resuming provider work. Trusted System observations describe defer state, keep-awake status, battery drain and closed-lid heat.

Changing an effective category to Auto immediately reconciles its pending requests once across affected family and managed-task descendants. Pending permission waits that no deny covers are allowed once, a wait that a configured, ceiling or coordinator deny covers is refused, and stale category review items are withdrawn with reason `autonomy`, without replaying actions. Pending guardrail `ask` waits are approved once regardless of defer. Answers Auto reconsiders live Question, Form and child-question waits. Questions already in Review stay there for explicit decisions.

### 5. Durable background orchestration

Subagents are durable child sessions and run in the background. Parent sessions receive lifecycle updates and can inspect child state after reconnect or restart.

Orchestration preserves explicit agent selection, bounded nesting, permission ceilings, and parent-child ownership. An in-memory task list is not a substitute for durable orchestration.

Projects organize existing independent root Sessions across directories without reparenting them or merging their goals. Each Project has one Master. A member's recorded owner is the Master or one of the Master's subagents acting as Supervisor, and member Sessions do the work. Recorded ownership, dependency waits and task receipts (`recorded`, `dispatched`, `admitted`, `settled`) preserve responsibility and evidence; there are no lease controls. The TUI and web provide full-screen Projects controls, and the `coordination.*` operations (for example `ycoding api coordination.list`) expose the same backend operations. Web and phone notification filters affect external delivery only. Interrupting the Master pauses the Project, and that pause persists across a backend restart until the next user message in the Master chat. A Project's concurrency policy never removes hard runtime or resource limits. See [Projects](./architecture.md#projects).

The Master tracks outcomes from chat: one-time assignments, responsibilities to revisit after successful Board work and routines on an explicit interval. Members execute Board tasks. The Master checks the result against the requested outcome and records evidence. Follow-up depends on the local runtime, not an open client. See [Local coordination](./runtime.md#local-coordination).

### 6. Repository-native customization

Customization is a product capability. Supported domains include:

- agents and subagents;
- commands;
- skills and instruction sources;
- process extensions and built-in plugin selection;
- TUI slots;
- MCP servers, tools and [server-hosted skills](./repository-resources.md#loading-an-mcp-skill);
- model providers;
- [Meetings](./meeting-intelligence.md): local tab or supported system audio, a separate visible Google Meet participant, or an import through the optional YMinutes MCP server. [Private review](./meeting-intelligence.md#engineering-review) connects finalized evidence with selected project revisions. The owner decides whether to start work in a linked Session;
- Session guardrails and provider-usage sources.

### 7. Provider efficiency and correctness

Provider integration optimizes cost and cache reuse without changing semantic behavior.

Priorities include stable prompt prefixes, provider-specific cache controls, accurate cache telemetry, normalized usage and quota reporting, bounded retries, and explicit incompatibility handling. A cache optimization is incomplete if it lowers correctness or hides provider errors. Provider-usage diagnostics must not block model execution or expose credentials.

The hidden decision agent serves explicit agent-invoked advisory judgments and the native Decision Engine (including `approve_for_me` evaluations) through the configured helper or Session model's normal authentication route. Confidence is self-reported and uncalibrated; insufficient evidence permits refusal. Agent-invoked judgments grant no permission or approval and never certify completion or change the objective. See [configuration](./configuration.md#decisions).

The [Features and Learning view](./runtime.md#features-and-learning) distinguishes activity, delivery and verified outcomes. A tool call and its action are not two charges. [Harness²](./harness.md) keeps observations of first-pass checks separate from guidance and experiments. Uncertain evidence does not justify changing policy.

[Subscription media](./repository-resources.md#subscription-media-tools) belongs to the Session that requested it. Viewing an earlier result or retrying a local export must not start a paid operation. A lost response after submission is not permission to submit again.

### 8. Documentation and distribution

The Apple Silicon CLI and Desktop archives share the same signed runtime. The Linux x64 package includes the terminal, runtime and Chrome host without Desktop. The CLI, Desktop and web client share one version and changelog. The [0.5.0-alpha.1 pre-release](./releases/v0.5.0-alpha.1.md) includes only the two Apple Silicon packages. It uses local builds and does not deploy the site. The Apple Silicon [0.5.0-alpha.2 prerelease](./releases/v0.5.0-alpha.2.md) adds terminal navigation and fixes how the Mac app reads long replies. The [0.5.0-alpha.3 prerelease](./releases/v0.5.0-alpha.3.md) adds voice steering and scopes repeat approvals to the selected command or window. The [0.5.0-alpha.4 prerelease](./releases/v0.5.0-alpha.4.md) adds private engineering review in Meetings and removes the default one-hour subagent timeout. The [0.5.0-alpha.5 prerelease](./releases/v0.5.0-alpha.5.md) adds direct MCP skill lookup and [background Mac window control](./computer-use.md#background-actions) with spoken corrections. The [0.5.0-alpha.6 prerelease](./releases/v0.5.0-alpha.6.md) adds finished-agent removal, feature outcomes and Recall detail. Harness² learning is opt-in. The [0.5.0-alpha.7 prerelease](./releases/v0.5.0-alpha.7.md) adds direct child run controls, full-width Chat transcripts and recorded history reader fixes. The [0.5.0-alpha.8 prerelease](./releases/v0.5.0-alpha.8.md) includes [subscription media](./repository-resources.md#subscription-media-tools) by default. Neither Mac archive includes the Discord voice helper. Users must select Mac alphas explicitly. The [release guide](./releases/README.md) specifies the other tag triggers and the conditions for deploying a verified web build.

The public web build publishes a landing page, curated user documentation, a changelog, the generated configuration JSON Schema, an example `ycoding.jsonc`, and the shell installer. Public content contains usage, configuration, and troubleshooting guidance, not engineering architecture, internal infrastructure, database schemas, or implementation plans.

### 9. Remote ingress boundary

Remote access preserves the local runtime as the only execution authority. The Cloudflare Worker and its per-device Durable Object coordinate an outbound local-agent connection with authenticated browser clients. D1 stores authentication and device metadata, never conversation history, model reasoning, streamed output, or tool events.

Remote control requires an authenticated user, an authenticated enrolled device, and ownership of that device. Turning on the remote connection grants that owner access to all existing and future Sessions on the connected local backend. `ycoding remote enroll` enrolls the machine; `ycoding remote connect` and `ycoding remote disconnect`, the TUI command palette's **Remote connection** toggle, and `ycoding api remote.set` (payload `{ "enabled": <boolean> }`) change the connection ([Remote access](./configuration.md#remote-access)). The backend determines each Session's working directory; the browser cannot choose an arbitrary local Location. The operation set is closed; clients cannot proxy arbitrary local requests. Uncertain mutation outcomes must not trigger automatic replay. Reconnection preserves Session identity and reconciles against the existing local durable history.

The browser relay exposes only the closed remote operation set, including sessionless `dots.get/set` for global access and status administration `dots.attach` for attaching this computer to the account's Dot, `dots.detach` for detaching it, and `dots.remove` for deleting it from the account. Built-in clients attach without replacing other attached computers; an explicit API request may still choose replacement with `replaceOthers: true`. Native Dots Channels are private to the server process. The relay serves no incoming MCP/OAuth tool gateway, webhook Events, local-app registration tools, or artifact demo tools. Configured external MCP integrations and the separate [Task MCP gateway](./task-mcp.md) retain their own contracts.

The generic Preview wire boundary and isolated preview Worker remain separate from browser operations and native Dots. They require an authenticated advertising agent, exact configured origins, and digest-bound leases. The native runtime has no preview registration or lease producer, and the checked-in deployment has no preview origins; deploying the Worker alone does not make local services available. See [Preview wire boundary](../specs/local-http-apps.md).

The owner can create a Session from the connected machine's available, previously opened repositories, optionally choosing its agent and model; omitted choices use the machine's local defaults. The machine derives those choices from its recorded project directories and Session Locations, validates the selected directory, and creates an idle root Session. The new-session composer then opens that Session and submits its first prompt or command, if one was written; opening an existing Session goes to Session without submitting anything. A creation with an unknown outcome retains its Session ID for an explicit check or retry instead of creating another Session automatically.

Sessions and the conversation sidebar list root Sessions by workspace. Each workspace is a scroll-driven feed backed by cursor pages, not an eagerly downloaded full inventory. Search and status filters operate within the selected workspace before paging; families waiting for the user appear first, then running families, then the rest. Each group follows descending reported activity time, falling back to updated time when activity is unreported, with a stable Session ID tie-break; pins do not override that order. Waiting means attention without failure-only status. The filters are All, Waiting, Running, and Idle; Running excludes Waiting, and Idle excludes both and archived Sessions. The browser keeps a bounded three-page window and can retrieve evicted rows when scrolling back. Cursors bind to an ordering epoch; changed membership or activity requires a fresh window instead of silently skipping or repeating Sessions. The browser keeps resident rows while rebuilding the same bounded window around its visible anchor and publishes the settled pages together; a missing anchor starts at the first page. Interior reorders preserve the reader's viewport offset even when the anchor leaves the mounted virtual rows. A failed anchored refresh keeps the existing list and paging usable and reports its failure beside the list, including a machine-update message for unsupported anchor fields, without an alternate request. Sessions moved outside that window remain reachable through its previous and next cursors. Switching the feed's group or filter does not switch the active conversation.

The remote workspace presents the selected Session as Conversation, the default, or Office. Office is available when the viewport is at least 768px wide and either at least 600px tall or has a fine primary pointer. Otherwise Conversation appears regardless of the stored Office preference, and the Conversation–Office switch and Settings → Office section are hidden. The view switch sits above the workspace and marks waiting decisions on Conversation; Team is a compact icon with its active count beside Notifications in the header at every width. Resize preserves the selected Session and unsent draft.

Office is a shared pixel workspace with varied desk clusters, lounge seating, a meeting area, a pantry and a perimeter entrance. Up to sixteen characters keep exclusive workstation claims and stable human names. Only the selected Session's family appears: its root and that root's reported direct child tasks, never unrelated loaded Sessions. Each character follows its own Session execution rather than the root family's running mark. One bounded family-activity read supplies short truthful actions such as “Reading store.ts”, “Running bun test”, “Editing usage.css” or “Thinking”; a waiting member shows “Needs your decision”, while idle and terminal members have no state-word bubble. Explicit `unknown_operation` activity failures produce an update-required note; timeout and other transient failures remain retryable errors, and a later successful read restores reported actions. The accessible Agents roster shows names, agents and current actions, including characters outside the camera view. Every placed map prop has a stable object identity, room, name, walkable interaction spot, capacity, description, and explicit state. Runtime activity alone claims desk, reference, board, terminal, or leisure objects; capacity prevents exclusive objects from being shared. Hover or click opens an inspect card with the object's state and current user; object inspection has no keyboard route. Seeded room decoration and a local time-of-day tint add variation without inventing agent activity; reduced motion and low rendering quality suppress decorative animation.

Characters edit, read, test and coordinate at separate spots within their own workstation claim, retargeting immediately when activity changes. Their routes never cross another agent's claim. Idle members may visit shared seating; renewed work cancels an idle trip. Newly shown children enter through the entrance and departing or terminal children leave after any active report cue. Live, corroborated delegation and report cues appear in place, without replay on hydration, reconnect or visibility restoration. Reduced motion settles characters without travel. Selection within one family preserves identities, names, positions, walks, connection and drafts; a different family starts its own scene.

Office opens near the selected agent at a readable working scale. Camera controls zoom, fit, follow and return to Conversation. Drag, wheel and trackpad pan the zoomed floor; Shift-wheel pans horizontally and arrow keys pan when the floor has focus. Manual navigation suspends following without switching Sessions. Fit shows the entire floor and keeps that overview through resize, with centered margins when aspect ratios differ. The canvas uses the height left after headers and notices; the roster scrolls beside it on desktop and below it on tablets. Pending requests and the composer remain in Conversation. Settings → Office stores presentation, motion, bubbles, labels, following and rendering quality in the browser; reset changes only these cosmetic choices. The engine loads only while Office is shown, and Conversation remains usable if it cannot start.

The transcript distinguishes right-aligned user bubbles from left-aligned YCoding responses. Read indicators reflect consumed prompts, not delivery acknowledgements. Compact reasoning disclosures omit empty parts and mount their formatted content on demand. Successful compaction releases covered older messages from the browser view while preserving durable history and showing the latest compaction lifecycle. Subagent notifications render as compact status notices rather than raw payloads. The transcript follows new output only while the reader is at its bottom, and the selected Session's todo list sits above the composer in document flow, so it never covers the transcript.

The terminal opens **All screens** with F2 or Ctrl+P. Chat, Board and Timeline show the same Session. Navigation to a decision, recording or deletion never authorizes the action.

The Focus workspace reflows at desktop, tablet, and mobile breakpoints. Sessions, Usage, and Settings occupy one collapsible rail from 768px and one labeled bottom bar on phones. The rail's contextual body scrolls independently from primary navigation; its collapsed strip retains three named icon links and a restore action. Session detail keeps its title and Back to Sessions action above the transcript, with the composer docked below it. When the workspace runs as an installed app, page zoom is locked: pinch gestures do not zoom and focusing a text field does not zoom the page, while a browser tab keeps normal zoom. Public and remote routes expose a main landmark and mark the current navigation destination; dialogs retain keyboard focus inside their controls, and Settings radio groups support arrow, Home, and End selection with one tab stop per group. Light and dark themes, keyboard-accessible approvals, bounded tool/terminal output, and an accessible composer are required on each surface. Unsent prompt drafts belong to their selected Session and remain available through remote-route navigation and reconnects; switching machines, disconnecting explicitly, signing out, or leaving the remote workspace clears them. Drafts are not stored across page reloads. Offline mode never queues remote mutations.

The three primary destinations are Sessions (`/remote/sessions`), Usage (`/remote/usage`), and Settings (`/remote/settings`). New session is an explicit action opening the wordmark, repository picker, and composer at `/remote`. Selecting a Session opens its detail at `/remote/session?session_id=<id>&device_id=<id>`; both creation and detail keep Sessions current in primary navigation. A contextual Resume session action returns to the selected transcript from other screens. A project `+` opens `/remote?workspace_id=<opaque>&source=sessions|sidebar&device_id=<id>`; the opaque workspace and origin remain in the URL, and repository choice is disabled. If that originating repository is not available on the selected machine, creation reports it unavailable and does not choose another repository. Generic New session allows repository choice. Usage presents summary metrics as a divided strip and fits reports to its available column; Settings keeps its controls in flat headed sections. Route handoff uses a non-blocking 140ms opacity transition and removes motion under reduced motion.

The cached offline page provides Home, Documentation, and Changelog navigation and a **Retry** link to `/remote`. It follows the browser's light or dark color preference. Service-worker caching is limited to the public static shell, including its built entry script and stylesheet before activation; API, authentication, and WebSocket traffic is excluded. Activating a new shell-cache version removes prior YCoding shell caches while retaining unrelated origin caches, so the updated public shell remains usable when connectivity drops immediately afterward. An install prompt alone does not establish native PWA installation or standalone launch; those remain browser- and platform-managed operations. An installed app starts at the remote workspace, `/remote`.

Remote questions use the runtime's native Forms. The workspace renders string, multiselect, number, integer, boolean, and external-step fields, preserves defaults and conditional visibility, and submits typed answers or explicit cancellation. External steps expose HTTP(S) links and require acknowledgement. Only pending Forms owned by the selected Session can be answered; the local runtime validates every answer.

The machine picker lists online, active enrollments and states how many offline or revoked machines Settings manages. Wide desktop layouts expand the selector and its popover; machine names stay on one line and truncate with an ellipsis when necessary. Option text uses the same compact size as the selection control. On phones, selection is staged in a keyboard-contained sheet until **Confirm Selection**; dismissing the sheet keeps the current machine. Wider layouts select directly from the popover. When the selected machine goes offline, the workspace preserves its name, reconnect action, and last session list; that list stays read-only until the machine reconnects, rather than switching to another machine. Settings retains offline and revoked enrollments and exposes notification preferences for Work finished, Needs your attention, and Machine offline with independent In app and System channels, plus an opt-in Web Push subscription for this device that sends the categories whose System switch is on to a closed browser or installed app, and a test alert that reports whether the push service accepted it.

Both supported clients expose context-sensitive command palettes. The web offers One Dark, One Dark Pro, and High contrast as browser-local color schemes separate from its Light, Dark, and System mode; the terminal offers the corresponding named themes. Phone agent/model sheets follow the visual viewport so their controls stay above the on-screen keyboard. Composer suggestions remain anchored above the input and scroll within the visible space.

The web palette's provider/model action opens the current composer's existing profile and effort controls without changing its draft. Connect provider uses the selected backend's registered integration methods and profile store. Keys and manual authorization codes pass through the authenticated relay to that machine; connecting creates or replaces a named profile and changes its provider-wide default, while explicit Session selections remain bound to their accounts. Remote-capable device, polling, and manual-code login methods are offered; a method requiring a backend-local browser states that requirement. Authentication failures and uncertain outcomes remain explicit and mutations are never automatically replayed. Unresolved authorization attempts retain status checking and cancellation; profile refresh is available in failed, unknown, or unsupported states only after no attempt remains. Available models without adjustable effort show an explanation in Model settings, while unknown and blocked selections retain their own states.

## Compatibility policy

- **Durable data:** preserve current data or provide an explicit tested migration.
- **Protocol and client:** the contract is the v5 operation catalog in `protocol/ycoding/v5`. `apps/protocol/build.rs` generates the Rust bindings, and the checked-in TypeScript bindings in `apps/shared/src/protocol/generated` must match it.
- **Plugins:** current contracts only; breaking changes require Schema, protocol, tests, and documentation updates.
- **Configuration:** current Schema is authoritative; rejected keys are not accepted through hidden fallback paths.
- **External providers:** preserve provider-owned IDs, URLs, credentials, and names required for interoperability.

## Definition of complete

A product change is complete only when:

- the real runtime path is implemented;
- targeted regression tests pass;
- the affected crates build and pass their named tests, and affected web, shared and Worker workspaces pass their lint, typecheck and named tests;
- generated output is regenerated through its owning command (`apps/protocol/build.rs` for Rust protocol bindings, `bun run generate:cloudflare-types` for Worker types);
- TUI-visible behavior is verified in the terminal path;
- documentation matches the final behavior;
- no placeholder, mock-only path, stale product reference, or invented external endpoint is presented as production behavior.

## Task MCP surface

The runtime serves a local MCP endpoint at `POST /mcp`, and `ycoding mcp [--server <url> | --standalone]` bridges a stdio MCP client to it. This workspace has no OAuth-protected task gateway and the executable has no `mcp serve` command. See [Task MCP](./task-mcp.md).
