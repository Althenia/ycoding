---
type: Runbook
title: Configuration Surfaces
description: YCoding has three independent configuration surfaces for runtime behavior,
  terminal presentation and managed-service identity, with explicit precedence, fail-closed
  recovery and a fixed command set.
tags:
- configuration-precedence
- jsonc-recovery
- runtime-store
- remote-connector
- autonomy-modes
sources:
- id: config-doc
  resource: repo:///docs/configuration.md
- id: repo-resources
  resource: repo:///docs/repository-resources.md
- id: migration
  resource: repo:///docs/ycoding-migration.md
generated:
  by: agent:ycoding
  at: '2027-01-01T12:02:30+00:00'
verified: []
---


## Configuration Surfaces

YCoding has three independent configuration surfaces: runtime configuration in `ycoding.json` or `ycoding.jsonc`, terminal preferences in the global `cli.json`, and managed-service settings in `service.json`, `service-local.json` or `service-<channel-hash>.json`.[^config-doc]
The obsolete `tui.json` and `kv.json` files have no effect, and a project-local `.ycoding/tui.json` is not a supported configuration source.[^config-doc]
YCoding resolves global configuration, state, data and cache directories through `xdg-basedir` with a `ycoding` namespace, and `YCODING_CONFIG_DIR` overrides the global configuration directory.[^config-doc]

## Runtime Discovery and Precedence

YCoding assembles runtime configuration from lowest to highest priority: global files, the file named by `YCODING_CONFIG`, project files discovered upward from the working directory, ancestor project `.ycoding` directories, excluding any directory containing global runtime roots, authenticated well-known integration configuration, and `YCODING_CONFIG_CONTENT`.[^config-doc]
Within one directory, `ycoding.jsonc` loads after `ycoding.json` and wins for the fields it defines.[^config-doc]
Both formats accept comments, trailing commas, `$schema` metadata, `{env:NAME}` substitution and `{file:path}` substitution, and a missing `{file:...}` reference fails configuration loading for that Location.[^config-doc]

Native and polling filesystem watches have independent startup capacity and a ten-second deadline per attempt. Native errors, timeouts and saturation select polling; a saturated polling start fails without queuing.[^config-doc]

## Invalid Configuration Recovery

JSONC edits use only spaces and tabs for indentation, including after nested multiline values. YCoding skips only an unparsable JSON or JSONC document as a whole; a parsed document drops removed or unknown keys and the smallest schema-invalid unit while unrelated settings survive.[^config-doc]
An invalid named MCP server, provider, command or reference value drops only that entry, and MCP servers belong under `mcp.servers`.[^config-doc]
Invalid permission rules fail closed: a readable nonempty action is denied on every resource, an unreadable action or non-array ruleset denies every action, and valid rules keep their order ahead of the recovered denies.[^config-doc]
Any invalid `guardrails` value becomes `{ "enabled": true }` with default limits, and the Location-scoped `config.diagnostics` operation reports each dropped item with its path, reason and message, marking security recovery with `failClosed: true`.[^config-doc]

## Terminal Commands and Runtime Store

Meeting initializes on demand or when each Location is composed with `ycoding-runtime serve --meeting`. Each Location reads its own optional `participant.json` and private `attendee.token` beside tab-capture settings. `participant.json` live overrides inherit the selected `meeting.<provider>` block from `ycoding.json` when omitted, while Meeting live cloud transcription defaults to `google` / `gemini-4-live-translate` (seeded from `meeting.google`, also supporting `openai` / `gpt-live-1.1`) with local Hugging Face Whisper as an explicit opt-in. Live voice uses an API-key profile in the credential service. These files are outside project configuration.[^config-doc]

A blank Meet link asks for local capture with the microphone off by default. The host needs enabled Meeting, its provider profile and transcription setup, not the bot credential used for Join. For a pending remote offer, choose **Share on this computer** in the runtime machine’s `/meetings` view, then confirm locally.[^config-doc]

[Recording imports](./meeting-intelligence.md) use a local `mcp.servers.yminutes` entry. The `uv run --frozen --project` command selects the absolute YMinutes checkout. Omit `cwd` so the server inherits the Location. Neither native live profiles nor document bindings configure that server. Passive capture needs an explicit device and provider on the runtime machine. A live source must be `mic` or `remote` audio.[^config-doc]

In the terminal, F2 or Ctrl+P opens All screens, and F3 through F6 open Chat, Board, Timeline and Meetings. Ctrl+X then `/` opens Commands. F1 opens the keyboard guide. In Chat and Timeline, `panel_sessions` (Shift+F6) toggles Sessions, `panel_evidence` (F7) toggles Changes or Inspector, and `panel_menu` (F8) toggles the Panels menu.[^config-doc]
In Chat navigation, T opens Team & shells and R toggles Running. M pauses decorative motion, not execution. Comma opens Voice & audio and Shift+I inspects the microphone. The `chat_` and `team_` bindings apply in their respective contexts.[^config-doc]

Terminal shortcuts are edited from Help or from **Keyboard shortcuts** in Settings, and changes are written to `keybinds.<command>` in `cli.json` and apply at once. A conflicting or prompt-shadowing stroke is refused with its reason, and the Stop bindings cannot be left without a working key.[^config-doc]

A configured slash name can include a colon. `/dev:xxxx build docs` passes `build docs` to `dev:xxxx`.[^config-doc]

The `ycoding` executable accepts the interactive form plus `service`, `update`, `api`, `decision` and `mcp`, and it has no `run` command.[^config-doc]
On installer-managed Apple silicon installations, `/update` checks or offers the exact version for confirmation. It leaves the running service alone. On macOS a same-version `ycoding update` without force or migration repairs missing Chrome host registrations without reinstalling or restarting. The current installer also supports standalone `--repair-chrome-host` for an older CLI. The global `autoupdate: false` setting and `YCODING_DISABLE_AUTOUPDATE` suppress only automatic TUI checks.[^config-doc]
`ycoding api <operation>` calls one named v5 operation on the selected runtime and prints its result as JSON.[^config-doc]
A private runtime started with `--standalone` takes its configuration and store from environment variables such as `YCODING_CONFIG`, `YCODING_CONFIG_CONTENT`, the XDG directories and `YCODING_DB`, and `YCODING_DB=:memory:` gives a disposable store with no persisted Sessions.[^config-doc]
The runtime keeps Sessions in one redb file in the data directory, named `core.redb` on the `latest` and `prod` channels, `ycoding.redb` on the beta channel and `ycoding-<channel>.redb` on other channels.[^config-doc]
Global `session_retention.days` (default `7`) controls idle family deletion, independent expiry of eligible finished children and data-directory housekeeping. Record cleanup has its own `records_days` setting. Latency reports apply `analytics_retention.latency_days` to server receipt time without starting cleanup.[^config-doc]
Global `provider_usage.refresh_interval_seconds` (integer 1–86400, default `300`, invalid values falling back to `300`) controls the monotonic provider-limit refresh interval and live-reloads on Location configuration reload; consecutive transient failures retain the last good snapshot as `stale`, back off exponentially up to at least one hour (or the configured interval when longer), reset on recovery, and preserve active `Retry-After` deadlines across reloads.[^config-doc]

Startup only adds missing mandatory config files; shipped prompts, roles and commands replace existing ones only through `ycoding config update`, which backs them up for `ycoding config restore`.[^config-doc]

An upgrade from Core catalog 10, 11, 12 or 13 to catalog 14 temporarily preserves `<database>.pre-upgrade-v14-backup`. Verified readiness allows cleanup of upgrade-owned rollback copies; keep a separate closed family for downgrade. Downgrading requires a closed store and a matching file family from the original catalog, including any pre-prune backup and marker. Preserve the upgraded family separately: restoring the backup loses subsequent writes in the restored store.[^config-doc]

Interrupting a Project Master pauses dispatch and tracked-work reviews across restarts until the next user message in the Master chat. A restart alone does not pause a Project.[^config-doc]

Desktop starts new local runtimes with login shell exports (trying interactive login first, falling back to non-interactive login and standard user/Homebrew/mise tool directories) so local shells and MCP servers can resolve commands on the user’s PATH. Shared mode reuses a healthy compatible local service on the channel even when its version differs, and a running shared service keeps its original environment.[^config-doc]
On Apple Silicon, the installer installs Desktop and the terminal together unless given `--cli-only`. An installed Desktop checks every four hours and applies a newer release when no Session is running. Linux x64 receives the terminal, runtime and Chrome host without Desktop.[^config-doc]

Interaction checks `interaction` and `computer` permissions before named Mac window discovery. The signed helper checks Accessibility without displaying a second approval dialog. The Mac window microphone uses `live_control.speech`, not a Voice Chat route. Shell and sandbox escalation approvals cover matching literal command keys separately, with exact-line fallback.[^config-doc]

The Apple Silicon prereleases 0.5.0-alpha.1 through 0.5.0-alpha.8 require an explicit version. A managed alpha.1 through alpha.7 installation can select `ycoding update --version 0.5.0-alpha.8`. Use the tagged installer to replace a local build of the same version. Back up the closed store and previous programs together before upgrading. Repeat an interrupted installation with the same target. If the launcher is missing, use the tagged installer with the original `YCODING_DESKTOP_APP` setting for a combined Mac installation. Returning to an earlier release requires restoring its matching pre-upgrade data and programs together.[^config-doc]

At launch, Desktop can fall back once to managed discovery if a saved Shared HTTP loopback endpoint is unavailable, refuses the connection or rejects authentication and no environment password is set. This does not rewrite the saved address or change how manual connections work.[^config-doc]

In `cli.json`, `attention.needs_input`, `attention.task_complete` and `attention.task_failed` default to `true` and gate each event independently of the master and channel switches. `attention.cue` defaults to `event`; `glass` and `felt` select other sounds. `attention.show_session_title` defaults to `false`. Include text may add the matching Session title, never a raw error. Reset notifications preserves the volume (default `0.4`) and coordination filters. OSC 9 delivery to an unfocused terminal does not prove an operating-system banner or audible sound.[^config-doc]

For Antigravity, sign in to the official `agy` CLI on the runtime host. `ycoding api model.list` shows the permitted ACP models and their variants. Neither a saved Antigravity OAuth profile nor `providers.antigravity.route` selects a different route.[^config-doc]

## Memory and Harness Settings

The YCoding `memory` runtime object defaults to `enabled: true`, `max_concept_bytes: 65536`, `max_bundle_bytes: 8388608` and `max_concepts: 1000`, and `enabled: false` preserves existing files.[^config-doc]
Enabling memory creates no storage and extracts no transcripts, and when memory is enabled and a request includes the `memory` tool, the runner recalls repository concepts into the request under the permission rule.[^config-doc]
Repository learning requires explicit `harness.enabled: true` outside `disabled` mode. A mode or limits alone do not enable it. The experimental `trials` switch is independent and defaults to false, including for existing `adaptive` configurations. A repository cannot opt the machine in.[^config-doc]
[Repository Memory and OKF](./memory.md), [Cue and Recall](./cue-recall.md) and [Harness² Lessons](./harness.md) describe the behavior behind these settings.

## Remote Access and Autonomy

In the Web app, **Notification content** is shared across tabs in one browser profile. The default is **Session title and status**. **Hide details** keeps System alerts generic, even when the app is closed, without changing the in-app notification center.[^config-doc]

Remote access is a runtime connector that `ycoding remote` (`enroll`, `connect`, `disconnect`, `status`, `sessions`), the TUI command palette's Remote connection toggle, or the `remote.get` and `remote.set` operations control, and enabling it grants the signed-in owner access to every existing and future Session on that backend.[^config-doc] The TUI's Settings search also finds Account & devices, Sign in, Workspace invitation and Pair a device; account and device lists, enrollment codes and invitation acceptance stay with the signed-in browser.
Permissions, guardrails and answers are independent autonomy categories, each set to `manual`, `approve_for_me` or `auto`, alongside root-family execution mode (`sandboxed` default or `full_access`).[^config-doc]
Plain `/sandbox` toggles the current root family. In the Project’s Master Session, the local TUI accepts `/sandbox members full_access` or `/sandbox members sandboxed` for the current roster only. These commands set no default for future members.[^config-doc]
The `session_control` permission uses `get`, `todos`, `history`, `rename`, `pin` or `unpin` as its resource. The `goal` permission uses the action name as its resource. Neither tool changes autonomy modes.[^config-doc]
The connector and local `ycoding_app` catalog describe category changes separately from `defer` and `execution`. Local mutations require `requestID` and changes require user authorization.[^config-doc]
Permissions Auto settles every `ask` request once, including explicit-decision requests and prior rejections, while a Project coordinator deny, an explicit deny in configured permission rules, a Session ceiling deny and native spending still apply.[^config-doc]
Decision judgments use the `decision` tool with `provider: "agent"` and the hidden decision agent, whose model comes from `agents.decision.model`, then `efficiency.helper_models.decision`, then the owner Session or default model, and the top-level `decisions` key is rejected. The tool reports only known usage subtotals, marks partial or missing usage with `usageComplete: false` and preserves reported cache zeros.[^config-doc]
Live control preferences live in the top-level `live_control` key, read only from the global `ycoding.json` and `ycoding.jsonc`; `planner` inherits the owning Session's model by default, `local_only` refuses a non-loopback planner instead of switching models, `visual` defaults to `off`, and the planner channel (tool call, typed JSON proposal or guidance only) follows the model's verified capabilities, never its name.[^config-doc]

A missing recommendation does not force Manual handling. Answers Auto can assess an eligible question on the selected route. An unsupported route leaves it unanswered without a transport switch.[^config-doc]

ChatGPT account connectors are off unless enabled. The built-in permission default is `allow` for ChatGPT connector tools and Library actions, including external writes. The `claude_*` rule uses `ask`. Explicit permission rules use registered names, not Code Mode paths. Account grants, inherited ceilings and Session guardrails still apply.[^config-doc]

## Repository Resources and Identity

Repository resources load from `.ycoding` directories found while walking upward from the Location directory, and nearer definitions override or extend broader ones according to their domain rules.[^repo-resources]
The project resource domains are runtime configuration, agents, commands, skills, built-in plugin selection and process extensions, custom guardrail rule files, and references and MCP servers declared in configuration, and YCoding has no generic `.ycoding/tool` loader.[^repo-resources]
Configured servers negotiate `2026-07-28` through `server/discover` over stdio or Streamable HTTP. Older servers can use `initialize`. A malformed modern reply cannot trigger a downgrade.[^config-doc]
MCP servers declaring both the Resources capability and `io.modelcontextprotocol/ui` (SEP-1865 MCP Apps) can attach `ui://` views to tools, hide app-only tools from model registration via `_meta.ui.visibility`, and route interactive App `tools/call` and `resources/read` requests through `mcp.app.view`, `mcp.app.call`, and `mcp.app.resource`.[^config-doc]
YCoding's canonical identity is the `YCoding` product name, the `ycoding` executable, the `@ycoding-ai/*` package scope, the `YCODING_*` environment prefix, the `.ycoding` directory and the `x-ycoding-directory` and `x-ycoding-workspace` location headers.[^migration]

## Conversational Voice

The top-level `voice` block serves Voice Chat and Live Control; `meeting` configures Meeting independently. Each provider block names one API-key profile. `voice.provider` sets the default. The runtime ignores `voice.assistant`, `voice.interpreter` and `YCODING_VOICE`.[^config-doc]

Settings → Voice & audio can discover eligible Google and OpenAI profiles through `meeting.capabilities` without a Session. Global voice must be enabled and each configured route must match the effective Location settings and pass both provider policies. Discovery returns a safe label, model and opaque selection token. An empty list disables cloud selection. Without discovery, clients use the configured default. A saved choice changes neither the active account nor the coding model.[^config-doc]

Desktop and Remote retain speaker, persona, rate and transition cues separately. A fixed-sample cloud audition needs an authorized account but no microphone access, Meeting or open Session. A sessionless preview uses global settings. The runtime rechecks the chosen profile and configuration on each preview, check, call and cloud summary; a stale token requires a new selection. Live Control recognizes and speaks locally through trusted global `live_control.speech` unless a Desktop user opts in to cloud-voice progress speech; opening the floating control grants no input authority.[^config-doc]

The Web **Output device** choice is local to the browser. It applies to the next Web Audio call, sample or cue. A missing saved speaker blocks playback until the speaker returns or the user selects another output. Device speech follows the operating system’s route.[^config-doc]

Native Voice and live Meeting audio use only the API-key profile named by `voice.<provider>.profile` or `meeting.<provider>.profile`; the name is looked up exactly and never falls back to the active profile, an environment key, another provider or a coding model. OAuth does not substitute. Before the microphone opens, every start, including a fresh start after connection loss, sends a route check that resolves the profile without contacting the provider. Only Ready followed by a clean End approves it, anything else leaves the microphone closed, and a reconnect never starts capture by itself. Desktop can opt in, per selected cloud source and off by default, to speaking Live Control task summaries with that cloud voice; it is output-only, refuses `local_only` and silent output, and stops with Stop, Pause or a correction. Only a same-origin Remote document can request browser microphone access, after explicit Start and subject to browser and upstream restrictions.[^config-doc]

The default runtime includes `subscription-media`; builds without the feature omit both generation tools. Access is provider-specific. GPT Image needs ChatGPT OAuth. Nano Banana uses the official CLI login. Flow requires a compatible extension; the bundled extension includes the adapter and advertises `flowVersion: 1` only after the user grants optional download access and the required Chrome APIs are available. A coding model selection is not a media credential.[^config-doc]

## Related Concepts

- [Component Architecture and Ownership](./architecture.md)
- [Repository Resources and Discovery](./repository-resources.md)
- [Session Guardrails](./session-guardrails.md)
- [Provider Integration and Cache](./provider-integration.md)
- [Product Direction](./product-direction.md)
- [Repository Memory and OKF](./memory.md)
- [Harness² Lessons](./harness.md)

[^config-doc]: repo:///docs/configuration.md
[^repo-resources]: repo:///docs/repository-resources.md
[^migration]: repo:///docs/ycoding-migration.md
