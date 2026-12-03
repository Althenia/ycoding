# Configuration reference

This document is the canonical configuration reference for the current YCoding repository. It is derived from the live Schema and runtime discovery code.

## Configure by task

Provider usage reads may retrieve credit balances: OpenAI API keys use an undocumented legacy credit-grants endpoint returning aggregate API credits, while managed Claude Code accounts use the OAuth profile and organization prepaid endpoints. These reads are best effort and may be unauthorized or unsupported. USD balances are separate from subscription quotas, extra-usage spend, and locally recorded usage; absent balances remain unreported.

| Task                                      | Read                                                                                                                                                                       |
| ----------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Choose which configuration wins           | [Discovery and precedence](#runtime-configuration-discovery-and-precedence), [JSON/JSONC](#json-and-jsonc-behavior).                                                       |
| Connect an account and choose a model     | [Providers and models](#providers-and-models), [profiles](#provider-profiles), [Claude Code accounts](#claude-code-account-profiles), [model selectors](#model-selectors). |
| Control agent authority                   | [Permissions](#permissions), [agents](#agents), [guardrails](#guardrail-configuration-and-custom-files).                                                                   |
| Extend repository behavior                | [Commands](#commands), [skills and instructions](#skills-and-ambient-instructions), [plugins](#plugins-and-hooks), [MCP](#mcp).                                            |
| Turn capabilities off for an evaluation   | [Capability toggles](#capability-toggles), [isolated runs](#per-run-configuration-and-isolated-runs).                                                                      |
| Manage context and knowledge              | [Compaction](#compaction-and-experimental-settings), [workspace memory](#workspace-memory), [provider efficiency](#provider-efficiency).                                   |
| Adjust presentation and service operation | [CLI/TUI](#clitui-configuration), [managed service](#managed-service-configuration).                                                                                       |

Runtime settings belong in `ycoding.json` or `ycoding.jsonc`; terminal preferences belong in `cli.json`. These surfaces do not substitute for each other.

For a [local app-server connection](./executor-bridge.md#local-app-server), pass the matching service registration to `native-executor --registration`, select one directory with `--workspace`, and choose stdio or a private Unix socket with `--listen`. These are process arguments, not keys in `ycoding.json`.

## Workspace memory

The `memory` runtime object enables explicit repository-memory and shared-knowledge operations. It defaults to `enabled: true`, `max_concept_bytes: 65536`, `max_bundle_bytes: 8388608`, and `max_concepts: 1000`. Its optional `path` selects the managed base instead of `<YCoding data directory>/memory`; `~/` uses the user home and relative paths use the repository's main checkout, or the current Location outside Git. Fields merge independently in normal configuration order.

Setting `enabled: false` preserves existing files. Enabling memory does not create storage, extract transcripts, or recall concepts into prompts. See [Workspace knowledge memory](./memory.md) for examples, workspace identity, permissions, update conflicts, retrieval bounds, and offline graph use.

## Configuration surfaces

YCoding has three independent configuration surfaces:

| Surface                       | Files                                                                                                         | Scope                                                                                                                                  |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| Runtime configuration         | `ycoding.json`, `ycoding.jsonc`, `.ycoding/ycoding.json`, `.ycoding/ycoding.jsonc`                            | Models, agents, permissions, MCP, providers, plugins, skills, commands, references, compaction, formatters, LSP, and runtime behavior. |
| CLI/TUI configuration         | `cli.json` in the YCoding global config directory                                                             | Theme, keybindings, notifications, prompt behavior, transcript presentation, mouse, and terminal integration.                          |
| Managed-service configuration | `service.json`, `service-local.json`, or `service-<channel-hash>.json` in the YCoding global config directory | Managed background-server hostname, port, and private password.                                                                        |

The obsolete files `tui.json` and `kv.json` have no effect. Project-local `.ycoding/tui.json` is not a supported configuration source.

## Global directories

YCoding resolves directories through `xdg-basedir` and appends the `ycoding` namespace.

| Purpose                        | Base                                                     |
| ------------------------------ | -------------------------------------------------------- |
| Configuration                  | `$XDG_CONFIG_HOME/ycoding`, or the platform XDG fallback |
| State and service registration | `$XDG_STATE_HOME/ycoding`, or the platform XDG fallback  |
| Data and logs                  | `$XDG_DATA_HOME/ycoding`, or the platform XDG fallback   |
| Cache                          | `$XDG_CACHE_HOME/ycoding`, or the platform XDG fallback  |

`YCODING_CONFIG_DIR` overrides the global configuration directory used by the process.

### Native Interaction helper

On macOS, the built executable resolves `YCoding Interaction.app` beside itself. The helper must match the pinned YCoding release certificate and its bundle identifier `app.ycoding.interaction`; there is no runtime path or trust override. The Chrome extension connection is available only on `127.0.0.1` and only if the helper passes its startup check. The helper shows the consent panel for each new Chrome profile. When the YCoding service runs as a launchd agent, macOS attributes the helper's Accessibility access to `ycoding`, the CLI binary that starts the helper: **Privacy & Security > Accessibility** lists and controls the grant under `ycoding`, not under YCoding Interaction. Enable `ycoding` there before approving a macOS window. See [Chrome setup](./browser-extension.md#connect-chrome) for setup and [Session Interaction](../specs/interaction.md) for approval and control.

`bun run build:tui` builds the executable, the signed macOS Interaction helper, and the bundled Chrome extension in `dist/tui/<target>/bin`. `bun run install:local` installs that build under `~/.local/bin` on macOS and Linux. On macOS both signatures must match the release certificate before replacement. `--preserve-computer-helper` retains the existing signed Interaction helper without copying, replacing or launching it; its signature must verify before staging. An incomplete build or an invalid signature leaves the existing installation in place.

On POSIX systems, YCoding creates a missing log directory with owner-only permissions and restricts the active log file to mode `0600`. An existing log directory must be owned by the current user and inaccessible to group and other users. Startup preserves its mode and existing logs. If the directory is unsafe, startup continues with diagnostic logging disabled and reports how the directory must be secured to resume logging.

While the full-screen TUI owns the terminal, Node process warnings go to the YCoding log as `Node process warning` entries with their name, message and stack. Node's default stderr warning output is restored when the TUI exits.

The server-hosted remote connector writes warning-level diagnostics to the active YCoding log file in `$XDG_DATA_HOME/ycoding/log` with `component=remote-connector`. A relay-close entry records the close code and whether the connector reconnects. A state transition records `from`, `state`, and, when known, `retryable`. A startup or recovery failure records a fixed `cause` category (`authorization_rejected`, `setup_failed`, `startup_failed`, or `recovery_failed`); a rejected credential exchange also records its `operation` (`enroll`, `challenge`, `token`, or `refresh`) and HTTP `status`. Startup failures identify the `stage` (`lock`, `bridge`, or `connect`); local API failures retain their fixed `kind` category. Failure entries omit raw error text and bodies, URLs, paths, credentials, bearer tokens, and frame payloads. A remote request that takes 1 s or longer on the machine writes `slow remote request <operation> took <N>ms on this device`, naming only the operation and duration. Session-scoped reads verify the Session with one `session.get` at its recorded Location, scanning the full Session inventory only for an ID the connector has not yet seen; captured-change summaries are reused while every member Session's durable event position is unchanged and read paged `message.capturedInputs` projections when recomputed.

When `$XDG_CONFIG_HOME` is `~/.config`, the global JSONC source is `~/.config/ycoding/ycoding.jsonc`. Compaction helper selection reads the merged runtime configuration from this normal discovery chain; it does not use a separate helper-only configuration file.

On startup the native runtime creates any missing standard directories in the global config root: `agents/`, `commands/`, `guardrails/`, `plugins/`, `prompts/` and `skills/`. It seeds a minimal `ycoding.jsonc`, built-in role definitions in `agents/`, and shared templates in `prompts/` wherever those paths are absent. Model-family templates are materialized when a selected route first needs them. See [built-in role prompts](./repository-resources.md#built-in-role-prompts) for the Markdown layout and migration. It preserves existing files and reports any invalid required path or failed creation. Runtime prompt resolution reads the canonical files. Startup without a `harness` object leaves adaptation off.

## Runtime configuration discovery and precedence

Configuration entries are assembled from lowest to highest priority. For scalar values, the latest document that defines the field wins. Agents, commands, providers, plugins, permissions, and similar domains apply their own ordered merge behavior.

The document order is:

1. Global `ycoding.json`.
2. Global `ycoding.jsonc`.
3. The file named by `YCODING_CONFIG`, when set.
4. Direct `ycoding.json` and `ycoding.jsonc` files discovered from broad ancestors toward the current working directory.
5. `ycoding.json` and `ycoding.jsonc` inside ancestor `.ycoding` directories, from broad ancestors toward the current working directory.
6. Authenticated well-known integration configuration.
7. `YCODING_CONFIG_CONTENT`, which has the highest priority.

Example order:

```text
global -> explicit file -> project -> inline content
```

Within one directory, `ycoding.jsonc` is loaded after `ycoding.json` and therefore has higher priority for fields it defines.

Project discovery walks upward from the current directory. It is not limited to the detected project root. Set `YCODING_CONFIG_PROJECT_DISABLE=true` or `YCODING_DISABLE_PROJECT_CONFIG=true` to disable project discovery.

## JSON and JSONC behavior

Both JSON and JSONC support:

- `//` comments;
- trailing commas;
- unknown properties, which are dropped individually with diagnostics;
- `$schema` metadata;
- environment substitution with `{env:NAME}`;
- file substitution with `{file:path}`.

Only an unparsable JSON/JSONC document is skipped as a whole. For a parsed document, the runtime drops removed or unknown keys and the smallest schema-invalid unit, preserving unrelated settings. Invalid named MCP server, provider, command, or reference values drop only that entry; invalid agent fields are dropped individually when the agent remains structurally valid. Invalid permission rules fail closed: a readable nonempty action is denied on every resource, and an unreadable action or non-array ruleset denies every action in that global or agent ruleset. Valid rules retain their order, followed by the recovered denies, so later rules in the same ruleset cannot override recovery; normal precedence between configuration scopes is unchanged. Any invalid `guardrails` value becomes `{ "enabled": true }`, using default limits. The runtime logs `ignored config file with invalid JSON` for unparsable documents and one `recovered config item` warning per dropped or fail-closed item. The Location-scoped `GET /api/config/diagnostics` endpoint returns the document `path`, `reason`, and short `message`, plus `jsonPath` for parsed items and `failClosed: true` for security recovery. The TUI shows error toasts and lists diagnostics under Configuration in Status, with wrapping JSON-path/message details and a `fails closed` marker.

`{file:path}` is resolved relative to the containing configuration file. Absolute paths and `~/` are supported. The referenced file is trimmed and inserted as a JSON string fragment. A `{file:...}` token inside a `//` comment is not resolved.

Example:

```jsonc
{
  "username": "{env:USER}",
  "mcp": {
    "servers": {
      "private": {
        "type": "remote",
        "url": "https://mcp.example.com",
        "headers": {
          "Authorization": "Bearer {file:./secrets/mcp-token.txt}",
        },
      },
    },
  },
}
```

Missing environment variables become an empty string. A missing `{file:...}` reference fails configuration loading for that Location and is shown as a configuration error.

The configuration JSON Schema is generated from the runtime-owned `Config.Info` Schema during the public web build. Its public endpoint is [`https://ycoding.althenia.app/ycoding.schema.json`](https://ycoding.althenia.app/ycoding.schema.json). Publish the built web assets before using the endpoint.

After deployment, use the endpoint in `ycoding.jsonc` for editor validation:

```jsonc
{
  "$schema": "https://ycoding.althenia.app/ycoding.schema.json",
}
```

Use the generated YCoding schema endpoint rather than a different product's schema.

## Capability toggles

The `capabilities` object controls runtime capability availability so a Session sees exactly the instructions, skills, tools, and integrations a run intends, for example an evaluation without `AGENTS.md`, with one skill, or without MCP. Every field is optional; an omitted field keeps its documented default. The object works in every configuration layer, including global and project files, `YCODING_CONFIG_CONTENT`, and `ycoding run --config`. Each leaf field is last-wins across layers in the normal [precedence](#runtime-configuration-discovery-and-precedence) order, and a list replaces the list from a lower layer instead of merging with it.

```jsonc
{
  "capabilities": {
    "instructions": { "global": false, "project": true, "exclude": ["*/vendor/*/AGENTS.md"] },
    "builtin_instructions": { "deny": ["environment", "date"] },
    "skills": { "allow": ["review"] },
    "tools": { "deny": ["websearch", "webfetch", "interaction"] },
    "mcp": { "enabled": false },
    "plugins": { "enabled": false },
    "home_roots": false,
    "websearch_provider": "exa",
  },
}
```

`builtin_instructions`, `skills`, `tools`, `mcp`, and `plugins` share one selection shape:

| Field     | Type     | Effect                                                                  |
| --------- | -------- | ----------------------------------------------------------------------- |
| `enabled` | boolean  | `false` turns off every item; default `true`.                           |
| `allow`   | string[] | When set, only matching items stay available; an empty list keeps none. |
| `deny`    | string[] | Matching items are unavailable; deny wins over allow.                   |

Names in `skills`, `tools`, `mcp`, and `plugins` are wildcard patterns: `*` matches any characters and `?` matches one character. `builtin_instructions` accepts only the closed block names listed below.

| Field                  | Effect                                                                                                                                                                                                                                                                                                                                     |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `instructions.global`  | `false` skips `<global YCoding config>/AGENTS.md`.                                                                                                                                                                                                                                                                                         |
| `instructions.project` | `false` skips every project `AGENTS.md`: upward discovery from the project root and nested files the `read` tool would otherwise inject after a read.                                                                                                                                                                                      |
| `instructions.exclude` | Wildcard patterns matched against absolute `AGENTS.md` paths; a matching file is skipped by both upward discovery and `read` injection.                                                                                                                                                                                                    |
| `builtin_instructions` | Built-in blocks by name: `environment`, `date`, `subagent-reuse`, `shell-memory`, `git-worktree`, `git-attribution`, `decision-input`, `decision-use`, `task-completion`, `memory`, and `model-guidance`.                                                                                                       |
| `skills`               | Skills by ID from every source: global and ancestor `.ycoding`, `~/.agents` and `~/.claude` and their ancestor roots, the `skills` array, MCP-served skills (IDs as shown in the skill catalog), and the built-in `ycoding`, `chatgpt-connectors`, `browser-use`, `computer-use` and `report` skills. `enabled: false` also hides the `skill` tool.                  |
| `tools`                | Tools by registered name (see below). A hidden tool is absent from the model's tool list and from CodeMode, and a call to it fails as an unknown tool.                                                                                                                                                                                     |
| `mcp`                  | MCP servers by configured name under `mcp.servers`. An excluded server never starts, so its tools, instructions, prompts, resources, and skills are absent; a server added at runtime under an excluded name stays `disabled`.                                                                                                             |
| `plugins`              | External plugins by plugin ID: configured packages and files and auto-discovered `plugin`/`plugins` files. `enabled: false` loads none of them. `allow`/`deny` match the plugin's exported ID, so a listed package or file is imported to read its ID but an excluded plugin never activates. Built-in `ycoding.*` plugins are unaffected. |
| `home_roots`           | `false` omits the `~/.agents` and `~/.claude` ecosystem roots, including their skills stored under `~/.agents/skills`. Project `.agents` and `.claude` directories below the home directory still load.                                                                                                         |
| `no_question_ask`      | `true` hides the built-in `question` tool and its instruction block. Defaults to `false`; it does not answer or cancel pending questions or affect Forms, child questions, recovery, permissions, or guardrail reviews. |
| `websearch_provider`   | `exa` or `parallel` pins the `websearch` provider for every Session. Without it the provider comes from `YCODING_WEBSEARCH_PROVIDER`, then `YCODING_ENABLE_PARALLEL`/`YCODING_ENABLE_EXA`, then a stable choice derived from the Session ID.                                                                                               |

Built-in tool names are `decision`, `edit`, `glob`, `goal`, `grep`, `interaction`, `memory`, `patch`, `project`, `question`, `read`, `shell`, `skill`, `subagent`, `subagent_control`, `subagent_report`, `task_complete`, `todowrite`, `webfetch`, `websearch`, `worktree`, and `write`. MCP tools are named `<server>_<tool>` with characters other than letters, digits, `_`, and `-` replaced by `_`, so `"deny": ["github_*"]` hides one server's tools; plugin tools use their registered name or `<namespace>_<tool>`. CodeMode's `execute` wrapper is shown whenever at least one CodeMode tool remains; it is hidden only by `enabled: false` or an explicit deny, and `allow` lists need not name it. Tool toggles filter the same catalog that permission rules filter: a tool also disappears when an effective permission wholly denies its action.

A built-in instruction block that describes a tool is omitted while the selected agent cannot call that tool, whether a capability toggle hides it, a permission or Session ceiling wholly denies it, or the subagent mode removes it: `subagent-reuse` needs `subagent`, `shell-memory` needs `shell`, `decision-input` needs `question`, `decision-use` needs `decision`, `task-completion` needs `task_complete`, and `memory` needs `memory` and `memory.enabled`. `model-guidance` has no tool dependency; turning it off hides the model's [incident guidance](./runtime.md#model-incidents) and reports `enabled: false` for that Location. MCP server instructions follow the same rule for the server's tools and `execute`.

`human-input` is not a supported built-in instruction selector. Configuration using it is invalid; YCoding does not alias it or rewrite external configuration. Use `decision-input`.

Toggles are evaluated per Location, so a main Session and its subagents in the same Location see the same capabilities, and `YCODING_CONFIG_CONTENT` or `--config` applies to every Location of that server. MCP toggles, like `mcp.servers`, are read when a Location's services boot; other toggles follow configuration reloads and apply from the next model step or tool call. A block that is turned off during a Session is removed from its instruction state. Toggles narrow capabilities only: they never grant a permission, and a skill or tool hidden by a toggle cannot be loaded or called by explicit ID.

### Per-run configuration and isolated runs

`ycoding run` accepts two flags for reproducible runs. Both start a private server for the run, like `--standalone`, and cannot be combined with `--server`:

| Flag              | Effect                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| ----------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--config <file>` | Reads a JSON/JSONC runtime configuration document (relative paths resolve from the current directory) and passes it to the private server as `YCODING_CONFIG_CONTENT`, so it is the highest-priority layer above global, `YCODING_CONFIG`, project, and well-known configuration. `{file:…}` references inside it resolve from the run directory. An unreadable or unparsable file fails the run before a server starts, and so does a `YCODING_CONFIG_CONTENT` already set in the environment. |
| `--isolated`      | Gives the private server a new temporary data directory (`XDG_DATA_HOME`) and a database inside it, overriding `YCODING_DB`, and removes the directory after the server stops. The server's Sessions, logs, managed tool output, and default workspace-memory location live there, so it never opens the user's database. Global configuration, cache, and state directories are unchanged.                                                                             |

Stored provider credentials live in the database, so an `--isolated` run cannot use them: supply provider keys through environment variables or providers declared in the configuration (for example in the `--config` document). Each `--isolated` run starts with no Sessions, so `--continue` and `--session` find nothing from earlier runs.

```sh
ycoding run --isolated --config eval.jsonc --model openai/gpt-5 "Fix the failing test"
```

### JSON run output

`ycoding run --format json` writes one JSON object per line to standard output. Every line has `type`, `timestamp` (epoch milliseconds), and `sessionID`. Besides `text`, `reasoning`, `tool_use`, and `error` lines, the run reports its metrics in three line types. Default text output prints none of them. Fields the runtime does not report are absent, never zero.

- `step_start`: `part.agent` and `part.model` (`providerID`, `id`, and `variant` or `profile` when selected) for the step.
- `step_finish`: `part.reason`, `part.cost` (USD), and `part.tokens` (`input`, `output`, `reasoning`, `cache.read`, `cache.write`). It adds `part.contextLimit`, `part.contextBreakdown`, and `part.providerCache` only when the step reports them.
- `run_finish`: exactly one line after the last event, including after an `error` line and after an interrupted run. It is not written when the run fails before the prompt is submitted or when prompt admission fails with an error.

The run holds every `session.step.failed` event of error type `provider.invalid-output` until the run ends. When the run succeeds, the held failure writes no `error` line and leaves the exit status unchanged; text output prints its message as a dim notice on standard error. When the run fails, or when a step failure of any other type arrives first, the held failure is written as an `error` line before it and the exit status is 1. When the run ends interrupted, the held failure is written as an `error` line and the exit status is 130 when the process received an interrupt signal and 1 otherwise. A succeeded run whose only step ended without settling therefore writes `step_start`, no `step_finish`, and `run_finish` with status `succeeded`.

`run_finish` fields:

| Field        | Meaning                                                                                                                                                                                                                                                                                                              |
| ------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `status`     | `succeeded`, `failed` (an error line, a failed execution, or a rejected permission, question, form, or guardrail), or `interrupted`.                                                                                                                                                                                 |
| `durationMs` | Wall time from just before prompt admission to the end of the run.                                                                                                                                                                                                                                                   |
| `steps`      | Ended and failed steps of the run's own Session.                                                                                                                                                                                                                                                                     |
| `turns`      | Turns of the run's own Session in the run (see the turn rule below).                                                                                                                                                                                                                                                 |
| `tokens`     | Token usage summed over those steps, and `cost`, their summed USD cost.                                                                                                                                                                                                                                              |
| `context`    | `limit`, the last positive context window a step reported, and `peakInput`, the largest `input + cache.read + cache.write` of one step. Each is omitted when no step reported it.                                                                                                                                    |
| `models`     | Distinct model references the steps used.                                                                                                                                                                                                                                                                            |
| `total`      | Provider-request usage of the whole run window: `tokens`, `requests` (`logical` requests, `physical` attempts including retries, and `helpers`, the non-step requests such as titles and compaction), `cost` with `costProvenance`, and `steps` and `turns` summed over the run's Session and its subagent Sessions. |
| `children`   | One entry per descendant Session: `sessionID`, `kind`, `agent`, `tokens`, `requests`, and `cost` with `costProvenance`, plus `status`, `steps`, and `turns` for subagents and `steps` for helpers when observed.                                                                                                     |
| `usageError` | Replaces `total` and `children` when the usage reads fail; the other fields are still written.                                                                                                                                                                                                                       |

`total` and `children` come from the Session usage report of the run's Session, which covers the Session, its subagent Sessions, and their hidden compaction helper Sessions, limited to provider requests recorded from the prompt's admission time to the run's last event. Title requests are recorded under the Session they name. `cost` is absent when no request in scope has a recorded or catalog-estimated price; `costProvenance` is `recorded` or `current_catalog`. A `subagent` child has the task `status` (`starting`, `running`, `waiting`, `cancelling`, `cancelled`, `completed`, `failed`, or `lost`) read at the end of the run and zero usage when it made no request in the window. A `helper` child is a hidden Session without a task record and has no `status`. The run ends when its own Session settles, so background subagents may still be running; `total` and `children` include the requests recorded up to that moment, and a request still in flight reports the usage recorded so far. A step is one logical model call, counted when it ends or fails. A turn is one execution of a Session, from `session.execution.started` to its terminal execution event, that promoted at least one input; steers promoted during that execution belong to the same turn, while a queued input or a notice that wakes an idle Session starts another. An execution that promoted no input (an empty wake or a compaction-only drain) is not a turn. Counts come from the events the run observes for the run's Session and its descendants, so a subagent reports `steps` and `turns` only for the part of its work that happens before the run ends, and a helper reports `steps` only when the run observed its steps, never a fabricated zero. The run ends at the first terminal execution event of its own Session, so its own `turns` is 1 unless it ends before promoting any input, in which case it is 0. Exit codes are unchanged.

```json
{"type":"step_start","timestamp":1791950288605,"sessionID":"ses_1","part":{"type":"step-start","agent":"god","model":{"providerID":"openai","id":"gpt-5"}}}
{"type":"run_finish","timestamp":1791950288735,"sessionID":"ses_1","status":"succeeded","durationMs":405,"steps":2,"tokens":{"input":110,"output":30,"reasoning":0,"cache":{"read":140,"write":0}},"cost":0.02,"context":{"limit":400000,"peakInput":150},"models":[{"providerID":"openai","id":"gpt-5"}],"turns":1,"total":{"tokens":{"input":110,"output":30,"reasoning":0,"cache":{"read":140,"write":0}},"requests":{"logical":2,"physical":2,"helpers":0},"cost":0.02,"costProvenance":"recorded","steps":2,"turns":1},"children":[]}
```

## Terminal installation and commands

The maintained installer and CLI updater require Apple Silicon for v0.13.0 and for v0.13.2 or later. On Intel macOS or Linux x64, select a historical version with a matching archive, such as v0.13.1. The shell installer takes `YCODING_VERSION`; `ycoding update` takes `--version`.

On a new installation, `curl -fsSL https://ycoding.althenia.app/install.sh | sh` selects the newest stable Rust release and installs a checksum-verified executable in `~/.local/bin`. It stops if no stable Rust release is available. The installer refuses to replace a Bun executable or start over when it finds Bun data without a Rust store. Use `YCODING_VERSION=0.12.2 sh install.sh` to keep Bun, or `sh install.sh --replace-bun` for a clean Rust install that leaves Bun data on disk. Run these commands with the downloaded installer. Installation does not require a separate Bun runtime. The installer adds the binary directory to PATH only when needed; unsupported shells receive manual PATH guidance.

`ycoding` opens the interactive terminal interface. `ycoding --model <[profile#]provider/model[#variant]> "prompt"` executes a direct non-interactive run instead. `ycoding run --help` lists the explicit run command's options; `--config <file>` and `--isolated` give one run its own configuration document and data directory (see [per-run configuration and isolated runs](#per-run-configuration-and-isolated-runs)). These paths share the existing durable Session execution and permission handling.

The native macOS and Linux CLI supports `ycoding service <start|stop|restart|status>`. These commands use the installed sibling runtime, the compiled channel and the current user's YCoding state directory. Run `ycoding service --help` for usage.

- `start` waits for authenticated readiness and reuses an already-running owner, including one from another version.
- `status` reports the running endpoint and PID, a stopped service, or a startup or ownership error.
- `stop` asks the verified local owner to shut down gracefully. Repeated stops succeed. A valid registration pointing to a refused connection counts as stopped once the service lease is free.
- `restart` starts a stopped service, or stops the verified owner before launching its replacement against the same store. Stopping the service interrupts executing Sessions and disconnects clients sharing that service. Let active work finish first.

The CLI verifies the authenticated instance ID, version, PID and local service lease. On Linux it checks the owner's open files through procfs. On macOS it uses the system `lsof`. A malformed registration, conflicting owner, authentication failure or unconfirmed shutdown produces an error. Commands return 0 on success, 1 for runtime failures and 2 for invalid usage.

Managed and private servers run the native runtime payload, not an in-process JavaScript backend. A private server reports readiness only after native initialization and remains scoped to its caller's stdin lease. Closing that lease stops the private server; disconnecting a client from a shared or explicitly selected server does not stop that server.

Native readiness covers store validation and any required upgrade, listener setup, and recovery of durable Session and Project state. Reading Session inventory does not initialize Location services or connect to their MCP servers. Startup restores saved pending Forms before serving requests. Retention sweeps, Session cleanup, latency housekeeping, and opening and rebuilding the analytics mirror run after readiness. Startup logs report time, current resident memory, and peak resident memory for each phase. If a platform cannot report a memory measurement, the log records its status instead. Maintenance failures are logged separately from readiness.

Packaged frontends validate and extract their embedded runtime payload. Source execution uses `YCODING_RUNTIME_EXECUTABLE` when explicitly supplied; otherwise it reads the configured Cargo target directory and selects the platform's debug runtime executable. Runtime selection never builds an executable or substitutes a different toolchain, target, or cache location. Missing metadata or an unavailable executable fails startup.

Rust uses `core.redb` in the stable runtime data directory, `ycoding.redb` in the beta data directory, and `ycoding-<channel>.redb` in other channels. Creating the Rust store does not import Sessions from `ycoding.db` or change Bun's database or its sidecars. `YCODING_DISABLE_CHANNEL_DB=1` or `true` selects the stable store name for a named channel; beta keeps its own slot. `YCODING_DB` selects an explicit native store path (relative paths resolve from the runtime data directory) or `:memory:`. An existing SQLite file at an explicitly selected path is rejected without migration.

Native Store commits save redb's allocator state so recovery can reopen the last committed state without rebuilding the allocator. Startup recovers an unclean store in a private staging directory beside the original. On macOS, it uses a copy-on-write clone when the volume supports it and copies the file otherwise. If the saved allocator state is unavailable, redb performs a full repair on the staged copy. Startup replaces the original only after recovery and validation succeed. On Unix, startup removes up to 64 private, marked recovery stages older than seven days after validating the selected store and acquiring both the recovery lease and the database lock. Unmarked stages, active recovery work, and published backups are retained. A current-format pre-prune backup with a matching completion marker and store identity does not require a pre-upgrade copy. When a pre-upgrade copy is present, startup also verifies the backup against that copy. Startup and live pruning retries verify an unsealed first pre-prune backup against the current store rows before recording its completion. A mismatch preserves both files and blocks pruning.

If the primary file is missing while a native backup or recovery stage remains, startup refuses to initialize an empty store. Check the configured database path and preserve the complete file family. An interruption during a pre-prune backup upgrade can leave that backup requiring redb repair. Startup repairs a private copy, verifies its identity and every migrated row against the retained pre-upgrade snapshot, and then publishes and reseals it. Missing evidence, incompatible catalogs and a storage budget too small for staging require operator attention. The diagnostic distinguishes these failures from a competing store owner and a full filesystem.

`ycoding decision list [--json]` lists [pending decisions](#pending-decisions) and their decide commands.

`ycoding decision watch <root> --family --follow [--state <file>] [--deliver dot|<thread>]... [--timeout <seconds>]` keeps a read-only native observer armed until cancellation. It writes IDs-only JSON lines for pending requests, observed request/reply/end events, reconciled disappearance, durable execution/Step/input/work-completion events, activity, ownership changes, Project escalations, gaps, readiness, heartbeat and closure. Output includes category, Session/request/event IDs, sequence, event type, fingerprint/revision when reported, and root activity; it excludes titles, summaries, answers, prompts, tool arguments and directories. `--json` is accepted; follow output is JSON lines with or without it. In follow mode `--timeout` is the heartbeat interval (default 300 seconds, range 1–3600), not an observation deadline. Pending decisions, empty pending lists, idle, child completion, execution settlement and accepted work-completion events do not end the observer. A later admission remains observable. Follow requires a root Session and rejects `--input`, `--after` and `--checkpoint`; omitting `--follow` retains the one-shot behavior below.

Session activity includes the Session's execution, descendant managed tasks in `starting`, `running` or `cancelling`, and running shells owned by the Session or any descendant. An idle main transcript can therefore belong to a running Session family. A settled shell awaiting notification remains outstanding, not running. A pending native decision is reported separately as `needs-decision` (Waiting in Session lists). A `supervising` task is an idle owner retaining Project members: unfinished, not executing, not waiting for an answer, and not completed. TUI subagent counts include unfinished owners; shell counts include only running family shells across their Locations. Execution-only controls continue to use the Session's own execution state.

Follow state defaults to `<data>/tasks/decision-follow/<server-hash>/<root>.json` under the configured application data directory. `--state` selects another private file. State holds acknowledged durable cursors, pending identities, request/terminal dedup ledgers and observed ownership, bound to the exact root and native endpoint hash. Existing private version-1 state is restored without a format conversion or reset. A server restart refreshes the epoch from the new connection, validates saved cursors for present members against current snapshots, fences old-stream events and resumes retained history after those cursors. Inconsistent connection/snapshot epochs, ahead cursors, invalid identity or oversized state fail without replacing it. Complete family discovery includes compaction descendants and every continuation page. Limits are 1 MiB per state file, 8192 retained Session cursors and entries per ledger, and 8192 events per gap re-read. `--max-pages <n>` bounds each discovery and task reconciliation independently (default and maximum 32768, minimum 1). Its exhaustion diagnostic identifies the read and selected limit; retain the state and increase a lower page budget before resuming. Reaching a hard storage or identity ceiling requires a runtime with a larger supported recovery budget, not deleting cursors, pending events or dedup records. Cursors advance only after material output and state save succeed; irrelevant durable events consume no event ledger. Request identity includes kind, Session, request ID and its reported fingerprint/revision; decisions with material native options or typed actions also carry a SHA-256 fingerprint. A re-issued identity is a new observation, never a replayed decision.

Family membership and live subscriptions have separate lifetimes. `--max-readers <n>` limits live Session subscriptions (default 16, range 1–64), not the number of observed family members. The root retains a live reader. Other slots cover current running or outstanding work, active managed tasks and pending decisions. Startup and global recovery replay every present member to its sync marker; members without a live slot use sequential finite log reads. A global durable invalidation for a member without a live reader replays its retained log from its last observed position, even when every live slot is occupied. Running or decision-waiting members beyond the live pool use this same finite-replay path; activity does not require a dedicated subscription. Busy, retry and idle status transitions, and task reconciliation, re-evaluate live membership. An idle descendant can release its live reader after admitted output drains; it stays in the family and continues receiving global-invalidated recovery. Pending delivery remains in the independent durable outbox and does not require an idle Session to hold a live slot. Neither retirement nor absence from a later family discovery deletes its saved cursor, pending delivery or dedup history. Re-entry uses the latest acknowledged cursor, not the initial invocation's cursor or a fresh snapshot baseline. A disconnected global stream triggers complete discovery and retained replay, including members that had no live reader. No ready line is emitted until all starting readers and finite replays have synchronized.

State files must be owner-only regular files without hard links; symlinked state files/directories remain rejected. The state file's directory must be owned by the current user and not writable by group or others; a missing directory is created with mode `0700`. For a path below a symlinked directory, `state-invalid` names the canonical replacement `--state` path only when that path's directory is missing or passes the same ownership check. Otherwise, and for any shared or foreign directory, it names no path and states the directory requirement and that omitting `--state` uses the default private location. On macOS use a private directory below `/private/tmp`, not its `/tmp` alias, for example `mkdir -m 700 /private/tmp/ycoding-watch-<unique>` then `--state /private/tmp/ycoding-watch-<unique>/state.json`. The shared temporary directory itself is not a private state parent. An exclusive sibling `.lock` permits one writer; interrupted processes may leave a lock that an operator must inspect before removing. Writes use a private temporary file, flush and atomic replacement. Do not share or modify state while its observer runs.

Follow uses the native global stream and bounded per-Session following subscriptions as its primary input. The public global stream carries durable Session identities and sequences; it is volatile and fails closed on subscriber overflow. Retained per-Session logs recover those events across disconnection or subscription retirement. Follow reads family snapshots, outstanding work, task states, ownership and pending requests at startup and after detected disconnects. Task, review, shell and Project invalidations read missing projections as needed, including child questions. A root execution terminal never stamps the family idle: its post-cleanup status invalidation triggers an outstanding-work read and reader reconciliation. If that invalidation is missed, reconnect or one recovery read on the next heartbeat resolves the settling state. Healthy silence and ordinary heartbeats never poll. A live log sequence discontinuity emits a `gap` with unknown resolution and performs a bounded retained-log re-read before later events; filtered or pruned sequences do not prove an event's outcome. A pending request is attention or blocked work, not permission granted. A reply is only an observed reply. Execution start, failure, interruption, settlement, later admission and accepted `session.work.completed` receipts retain distinct types; only a current accepted root work receipt proves completion. Disappearance without an observed reply is unknown, never inferred approval. Ownership changes and releases report identities only; Project escalation is distinct from routine member notification and grants no decision authority.

Live managed-child questions come from the waiting task view, not `decision list`: their `child-question` identity contains the child Session, question ID, task revision and parent Session. The receipt names `session.subagent.answer`; its parameters are `parentID`, `childID` (the receipt's `sessionID`) and `questionID` (the receipt's `id`). No answer is included or submitted. A deferred question is represented by its Review item instead, without a second live question identity. Observed answers resolve the correlated question; other disappearance is unknown. Discovery races trigger at most two family rediscoveries. `ready` is emitted only after every newly opened Session log has reported its sync marker. Project deletion, Master replacement and member removal retire tracked ownership, with one unknown-resolution release observation per previously owned entry. A task-list read that reports a missing Session tracked only through Project ownership does not stop observation; current Project membership retires removed entries, including unowned entries without a release observation. Missing root or discovered family Sessions and all other task-list failures remain fatal.

`--deliver dot|<thread>` (repeatable, at most 8 targets) pushes follow events to Dot threads through `dots.thread.send`, the route behind `ycoding dots send`, so the Dot's root conversation or a task thread receives them without polling. The literal `dot` targets the Dot's current root conversation: every delivery pass reads `rootThreadID` from `dots.threads` (which reads the Dot's root thread from ChatGPT) and sends there, so a rotated root receives later messages. Any other value is a literal task thread ID. It requires `--family --follow`, Dots access On, and, for each thread ID, a thread that `ycoding dots threads` lists; an unlisted thread, or `dot` while the Dot reports no root conversation, fails with `[delivery-target-unavailable]` before anything is sent. For the root and every descendant it delivers execution `started`, `succeeded`, `failed` and `interrupted` events, accepted `session.work.completed` receipts, pending or observed permission, guardrail, Question, Form, review-box and live child-question requests, including Project escalations, and Project ownership changes and releases (`owner-changed`, `owner-released`, including removed ownership records). A watch that starts without saved ownership reports each member's current owner as an ownership line with `snapshot: true`; delivery sends these as one entry per Project, labelled as its ownership when the watch started (current state, not a change), after the watch is ready. Later ownership lines, and every ownership line of a watch resumed from state that holds ownership, are changes and are delivered as changes. Readiness, heartbeats, activity, gaps, closure, Step, input and shell events, and request replies or endings are not delivered; a request that ends before its message is sent is dropped from the outbox.

Each delivery pass sends one message per thread with at most 20 events. The message names the root Session and the event count, then states: "Settle these only within existing authority: deny rules, permission ceilings, and hard or custom-rule guardrail reviews require the user's explicit approval. Act on the user's behalf only when the user authorized it in this chat; otherwise ask the user. This message approves nothing, and YCoding answered no decision by sending it." Each event lists its kind and IDs and its supported commands:

- Execution and work-completion events: `ycoding api session.log --param sessionID=<session> --param after=<seq-1> --param follow=false` and `ycoding api session.snapshot --param sessionID=<session> --param limit=50`.
- Permission, guardrail, Question, Form and review requests: the item's line and decide commands exactly as `ycoding decision list` prints them, including its Session title and summary, and `ycoding decision list --json`. An item whose text exceeds 1500 characters is named with an instruction to run `ycoding decision list --json`. A request that the decision list no longer shows is sent with its IDs and a note that it may have settled.
- Ownership changes and releases: the Project, member and owner IDs with the change type and revision, `ycoding api coordination.get --param groupID=<project>` and `ycoding api session.get --param sessionID=<member>`.
- Live child questions: the `ycoding api session.subagent.answer --param parentID=<parent> --param childID=<child> --param questionID=<question> --data '{"text":"<answer:text>"}'` template and `ycoding api session.subagent.list --param parentID=<parent>`.

Reconciliation keeps the `reason` and single-line `evidence` fields in follow JSON and version-1 delivery state. Delivery renders the evidence as separate State, Work, Counts, Action and read-command lines. Current lost or failed Sessions require recovery even while other work progresses; that summary warns against interrupting progressing work. Active recovery uses known counts without querying root todos; its Work line directs inspection of affected Sessions and leaves progressing work alone. Settled failed or lost child tasks outside the current Session failures remain counted under `recovery-needed`, with a distinct review state. Idle summaries read the open root todo count and prefer the `in_progress` item, otherwise the first open item, with at most 180 characters of its content; todo read errors propagate. Counts include pending requests, lost Sessions, failed Sessions, other settled failed/lost child tasks and Project members. Idle summaries count unique idle Project member Sessions without member/owner lists. Current recovery IDs appear once, at most three within a 320-character list, with an omitted count. Native subagent and Project read commands provide inspection: one Project uses `coordination.get`; multiple Projects use `coordination.list` to find their IDs, then `ycoding api coordination.get --param groupID=<project>` reads each membership. `Inspect/resume` uses the one-shot `ycoding decision watch <root> --family`, not a second continuous observer. Pending requests and Project escalations retain their separate exact identities and supported decision commands; summary compaction never truncates those events. Saved evidence from an older observer remains readable as text; it is not reconstructed from a truncated historical paragraph.

Delivery sends messages only; it never answers, approves or replays a decision. Every message uses mode `send`. A send to the Dot's current root conversation posts through the Dot's messaging room, resuming a paused Dot runtime first, with the batch's `clientMessageID` as the idempotency token. A send to a task thread uses `turn/addUserMessage` without a queue mode, after the thread's `thread/resume` subscription succeeds. When `thread/resume` or `turn/addUserMessage` is rejected because the thread is archived (`thread_archived`), the send calls `thread/unarchive` once, re-subscribes with `thread/resume` and sends `turn/addUserMessage` with the same `clientMessageID`; an unknown `thread/unarchive` outcome reports admission `unknown`. It starts a turn on an idle thread and joins an active turn, whatever status the thread reports.

The state file records delivery as `delivery: { announced, targets: [{ target, outbox, inflight? }] }`: announced request identities, and per `--deliver` value (`dot` or the thread ID, never a resolved root) the undelivered events and at most one in-flight batch `{ threadID, clientMessageID, events }` naming the thread it was sent to. Only events whose follow receipt and state save have both completed are sent. A batch and its `clientMessageID`, a UUID derived from the root Session, the resolved thread and the batch's event identities, are saved before the send. When `dot` resolves to a different root while a batch is in flight, the batch moves to the new root with a new `clientMessageID` derived from that root; if the old root admitted it with an unknown outcome, the message can appear in both conversations. Admissions `started`, `steered` and `duplicate` record the batch as delivered and remove it. An `unknown` admission or a transport failure keeps the batch and resends the same `clientMessageID` with capped exponential backoff, so a message admitted earlier is reported `duplicate` instead of appearing twice. Every attempt writes one stdout line `{"kind":"delivery","target","threadID","clientMessageID","mode","outcome","admission"?,"rejection"?,"events"}` with outcome `delivered`, `unknown` or `failed`. A failed line carries the rejection ChatGPT returned, when it returned one, as `rejection: { code?, errorCode?, errorType?, message? }`: the JSON-RPC code, the string `data.code` and `data.errorType`, and the message with control characters replaced, at most 1000 characters. When a `dot` send is rejected with `thread not found`, the observer resumes the Dot runtime once and retries if `rootThreadID` has rotated; otherwise it fails as below. A rejected send or Dots read, or ten consecutive unconfirmed passes, end the observer with `[delivery-failed]` and exit 1; for a rejected send the stderr line adds the thread ID and the rejection; the in-flight batch and outbox stay in the state file. A restart with the same state resends the in-flight batch first, then the remaining events, and never re-sends a delivered batch. A request is announced once while it stays pending; a re-observed identity of the same request is not re-sent until an observed reply or ending, or until both the decision list and the pending identities stop showing it. Restarting with an existing state file keeps the in-flight batch and outbox of each retained `--deliver` target and starts each newly added target with an empty outbox, so it receives new events only. It fails with `[delivery-targets-changed]` when no `--deliver` target is given or when a removed target still has an in-flight batch or undelivered events. Delivery is at-least-once: a crash after a confirmed send and before its save resends the same batch ID. Limits are 8 targets, 20 events per message, 8192 queued events per thread and 8192 announced requests; exceeding a ledger limit stops with `[budget-exhausted]`.

Native `Transport` failures and EOF reconnect with abortable capped exponential backoff. Subscription and recovery reads stop after ten consecutive unhealthy failures. A usable epoch-matching global event after completed recovery resets its failure count; a validated `log.synced` after acknowledged replay resets a log's failure count. Only acknowledged material event/request progress resets backoff; connect/readiness/sync/heartbeat alone do not. Every global recovery re-reads current pending requests. Auth/status, malformed data, epoch mismatch, arbitrary errors, output failures and storage failures remain fail-closed. No retry implies an overflow diagnosis. Cancellation closes subscriptions, drains admitted output and releases the writer lock. Output admission is bounded by `max-readers + 3`: one per live Session reader, one finite replay, the global processor and one heartbeat. A slow consumer backpressures them. The generated client bounds each SSE text buffer at 16 Mi code units; the live pool, one finite replay, global stream and possible nested gap reads bound their count by `2 * max-readers + 2`, independently of family size. At the default 16 readers, those text buffers alone can occupy about 1.1 GiB with two-byte strings; decoded objects, temporary copies and transport buffers add memory. Reduce `--max-readers` for a lower stream-memory ceiling without narrowing family coverage. A consumer that never drains can block output and recovery, and cannot receive diagnostics through that blocked output.

From a source checkout, inspect availability with `ycoding decision watch --help`. A bounded source invocation is `ycoding decision watch <root> --family --follow --state <existing-private-state> --deliver <existing-thread> --max-readers 16 --max-pages 32768 --server <native-endpoint>`. Reuse the exact root, endpoint and literal delivery target stored for the observer. Unbundled source uses the local channel's `service-local.json` registration by default. State created against a release server registered in `service.json` requires that original endpoint through `--server`; a matching registration supplies its authentication without a password flag. Endpoint identity is exact, including a trailing slash. A different endpoint remains rejected; do not edit the saved hash or reset the state to cross that boundary. Verify the selected executable advertises both resource flags before using them; a source edit does not update a previously built or installed executable. Only the operator resumes one observer after availability is verified. Keep the existing state intact, inspect a held writer lock rather than removing it, and do not launch a second observer against another state file to bypass that lock. Retained delivery starts only after observation readiness and its state save succeed. A source or synthetic delivery check does not prove installed availability or delivery to a real conversation.

Each receipt is emitted before its cursor and dedup identities are saved. Serialized updates commit only emitted or previously delivered observations; output failure cannot advance their saved state during later output, cancellation or cleanup. Delivery is at-least-once, not exactly-once: a crash or save failure after output can replay the same material identity on explicit resumption. Recovery is limited by retained native history and current ephemeral requests; pruned history and requests that appeared and disappeared during a gap cannot be reconstructed. Consumers deduplicate by request kind/Session/request ID or Session/event ID/sequence, never timestamps. Output success does not acknowledge an external consumer. JSON heartbeats prove process liveness only; the current native API cannot distinguish healthy silence from a silent half-open connection. Follow requires an active foreground process or native shell task and cannot wake a finished external cloud task. Shell background execution has a finite tool timeout and no automatic process restart; no daemon or per-window agent rearm is provided.

Follow failures report sanitized classifications, including `epoch-mismatch`, `state-lock-held`, `state-invalid`, `state-conflict`, `cursor-ahead`, `budget-exhausted`, `output-failed` and `observer-failed`; raw filesystem/native messages and request contents are not printed. A well-formed saved identity with a different endpoint reports `[state-invalid]` with `selected native endpoint does not match the saved server identity; retain the state and select its original endpoint`, without printing either endpoint or hash. The symlinked-parent diagnostic alone includes the canonical form of the explicitly selected state path. Resolver warnings use `server-version-mismatch` without endpoint or version strings in follow mode. `state-lock-held` refers to the selected state file; inspect its writer before retrying, without automatically removing its lock. A restarted server keeps valid durable cursors; an inconsistent epoch within one connection remains an error.

`ycoding decision watch <session> [--input <inputID>] [--after <seq>] [--family] [--timeout <seconds>] [--json]` reads Session state, replays logs, and subscribes to events over the native v5 connection. It prints one bounded result and exits 2 when that Session has a pending decision, printing up to 20 items with their decide commands; an item too large for the 256 KiB output budget is named with an instruction to run `ycoding decision list --json`, and no command is truncated. A listed item can settle by its own mode or appear twice while it moves to the review box; each decide command rechecks it. It exits 0 when the execution settles or the input is rejected, with input IDs, start and settle times, the start and end events as `{ id, seq }` while retained history holds them, any error, and up to 4000 characters of the final response. Exit 0 reports only that an execution settled, never that the work is finished. With `--input`, the status `succeeded`, `failed`, or `interrupted` is reported only when retained history proves which execution ran that input; when settled-history pruning has removed that proof, the status is `unknown`, which is not success. Without `--input`, it returns when any execution settles after its starting point and lists that execution's inputs only when retained history proves them. It exits 3 after the timeout (default 300, at most 3600 seconds) with progress: `running` only while the connected service reports the Session active, `unconfirmed` when retained history shows an open execution the service does not report or when the work assessment could not be read, otherwise `idle`. `idle` therefore requires a completed assessment. When the work assessment cannot be read before the deadline, a settled or timeout result, with or without `--family`, reports it explicitly: JSON carries `assessment: "unavailable"` instead of `work`, and text prints `Work not assessed`; a timeout's text state then says the Session state could not be assessed, so whether it is executing is unknown. Then run `ycoding decision list --json` for pending decisions and re-run the printed resume command or a watch without `--family`; a missing assessment is never evidence of completed work or of no pending decisions. It exits 1 on an error such as an unknown Session or an input that ran at or before `--after`. `--after` reads Session events after that sequence; pass the `session.snapshot` watermark captured before admitting the input. Without `--after`, a watch with `--input` reads the whole Session history and one without it starts at the current watermark. Decision and timeout results print a resume command whose cursor replays any open execution; a settled result prints a next-transition command that drops the consumed `--input` and starts after the terminal event. Both keep `--server` or `--standalone`, a non-default `--timeout`, and `--json`. A dropped event stream is resubscribed and state is re-read. `--family` includes the work and decisions of a root Session's descendants and is rejected for a child Session. The watch only reads: it never answers, approves, resumes, or retries a decision or any work, and it wakes no idle Dots conversation.

With `--family`, a descendant execution settlement or a post-cleanup status invalidation can return `outcome: "family"` with exit 0, bounded `changes` identifying the observed Sessions and events, and current owner `work`. A child terminal or completion receipt never becomes the root's execution result or accepted completion. The root's `--input` correlation remains open in the resume command. Family watches follow at most 64 Sessions, including the root, through public durable logs; larger families fail explicitly. Discovery uses at most 128 pages, and each log reconnects at most ten times. Current pending decisions are reconciled after connection and reconnection, not reconstructed from durable history.

`--checkpoint <token>` resumes a `--family` watch across invocations. Family JSON results include the token, and every family resume command carries it. The token is base64url-encoded JSON owned by the CLI: `{ version: 1, rootSessionID, sourceEpoch, cursors: [{ sessionID, after? }] }`. It contains only history positions, never permission, work, or completion authority. Tokens are limited to 64 KiB, one unique cursor per Session, and at most 64 Sessions including the root. An explicit `--after` must equal the checkpoint's root cursor. Unknown versions, mismatched roots, duplicate IDs, invalid cursors, and extra fields are rejected. Resumption revalidates current family membership and state; a changed server process epoch refreshes snapshots and fences old-stream events without discarding valid durable cursors. A checkpoint cursor ahead of current retained history is rejected; restart without that checkpoint and its `--after` cursor. Newly discovered descendants after the initial baseline, including discovery on reconnect or checkpoint resume, replay retained history. Cursors preserve unfinished root correlation and child settlement reads; pruned history cannot prove a result that is no longer retained.

Settled, family, and timeout results include a bounded work assessment, refreshed on relevant events and at exit without polling. `work.state` is the first that applies:

| State | Meaning |
| --- | --- |
| `needs-decision` | A pending decision is in scope, or a child task is waiting (the authoritative waiting count includes children not listed), or a listed child task carries a question or a stopped-recovery review |
| `running` | The Session executes, a descendant managed task is starting/running/cancelling, or a family shell runs |
| `supervising` | An idle owner retains attached Project members, with no pending user decision |
| `lost` | The service restarted while the work was active and did not resume it |
| `background` | Child tasks are active (by the authoritative count, including children not listed), scoped Sessions or shells still run, the watched Session has pending inputs, or, in a `--family` watch, a non-target Session of the family appears in `session.outstanding` (queued input, active task, undelivered task notice, active goal, running shell job, or active execution); without `--family`, descendants are ignored, and Sessions outside the family never count |
| `unconfirmed` | Retained history shows an open execution the connected service does not report active; it is never assumed lost |
| `completed` | A current accepted `session.work.completed` receipt exists |
| `incomplete` | An execution ended or a receipt existed but none is current (absent, or superseded by a later input or execution), or todos are open without a current receipt |
| `idle` | Nothing ran, settled, or remains open |

`work` also carries `receipt` `{ id, seq, inputID, assistantMessageID, current }` when one is retained; the target Session's open todo count with up to 10 items; up to 20 decision items within 256 KiB with their exact IDs and decide commands, naming oversized items and counting omitted ones; child tasks with Session, parent, state, revision, description, and any question or recovery review ID, at most 10 per parent across at most 20 parent Sessions, with counts of tasks and parents not listed; the child summary counts, which include children not listed but count no stopped-recovery reviews, so a recovery review on an unlisted child task is not reported without `--family`; `--family` includes every descendant's `decision.list` items, review items included, regardless of task pages; scoped running and lost Session IDs; and the pending-input count. Open todos listed beside a current receipt do not cancel it. Only an accepted completion receipt reports finished work; a settled execution or an idle Session does not. A Session the connected service does not report active is not called lost: `lost` comes only from the service's record of work a restart interrupted.

`ycoding api <operationID>` calls a named operation on the selected server. For example, `ycoding api session.get --param sessionID=<id>` reads one Session. Named operations on the native runtime write the result as JSON and exit 0 on success, or report the operation error on stderr and exit 1.

`ycoding api <METHOD> <path>` sends an HTTP request and writes its response body to stdout, adding a trailing newline when missing. HTTP 2xx responses exit 0; a 204 response produces no output. Non-2xx responses keep the same stdout body, print `ycoding: API request failed: HTTP <status>` on stderr, and exit 1.

**Keep machine awake** controls the backend, not the viewing browser. Toggle its manual preference with `/keep-awake`, the TUI palette, or web **Settings → Machine**. Effective keep-awake is the manual preference OR any deferred Session family. Turning the preference off while defer is active retains the hold until the last family wakes. The manual preference starts off on every backend start; durable deferred families rehydrate their holds.

On macOS, `/usr/bin/caffeinate -d -i -w <pid>` holds idle system and display sleep for the backend. Status `display` reports the display inhibitor independently of lid control. The Bun backend also declares user activity immediately and every second while keep-awake is active. It releases that assertion on disable, inhibitor failure, and shutdown. Bun reports native activity assertion results in `activity`; Rust leaves that field unreported. A display hold does not show whether the screen is unlocked. Deliberate locks, an already-locked screen, and managed security policy remain in effect. YCoding sends no synthetic input or unlock request.

On macOS, the backend that owns the shared lid lock sets an unprivileged lid-sleep flag and clears it when keep-awake ends. macOS can clear this flag during power-source, display, or wake changes. Rust reports the result of setting the flag in `lid` and does not hold system sleep. A `lid` value of `on` does not confirm that the Mac will stay awake with its lid closed. Physical closed-lid operation on AC, battery, and power transitions requires device verification. Battery operation drains the battery and a closed lid traps heat. Linux and Windows report keep-awake as unsupported.

The Bun backend also supports an optional system sleep hold. With the sudoers rule installed by `ycoding keep-awake setup`, the lid-lock owner runs `sudo -n /usr/bin/pmset -a disablesleep 1` when keep-awake turns on and `... disablesleep 0` when it turns off or the backend stops. The rule permits only those two commands without a password; removal is `sudo rm /etc/sudoers.d/ycoding-keep-awake`. While `system` is `on`, choosing Sleep and low-battery sleep do not sleep the machine. Without the rule `system` reads `setup`. The armed record stores the system hold so startup can restore normal sleep after an owner exits unexpectedly.


Web **Settings → Machine** presents machines in a horizontal row with their online state and a Connect action. Double-click a displayed name or activate its **Edit name** button to edit it in place; Enter or Save applies the name after account confirmation and Escape or Cancel discards it. Empty input or the hostname clears the alias. Display aliases are trimmed, single-line names of 1–48 characters stored against the stable device ID in the owner's account and shared across browsers through account reads. Saving requires an authenticated same-origin request for a nonrevoked device; offline devices can be renamed. The real hostname remains unchanged and visible. Failed saves preserve the draft and reported name; uncertain requests are not replayed automatically. Browser-local names are not read or imported.

If another YCoding process owns the lid lock, lid status is `held`, not `on`, and identifies that foreign ownership separately from this process's idle assertion. A sleeping non-owner acquires the lock on its next reapply, within one second after the owner releases it; lid control can lapse until that tick.

Each category is independent: `manual` waits for a typed decision without a helper call; `auto` applies deterministic rules only; `yolo` removes every blocker in that category. Permissions YOLO immediately allows ask, explicit-decision, deny and ceiling requests with `via: yolo` and `reply: once`, while preserving Project coordinator separation. Guardrails YOLO reserves the action and emits an allow decision immediately, including hard, catastrophic, destructive, custom deny/review, invalid configuration, disabled guardrail configuration and prior rejections; no evaluator or human review can stop it. Answers YOLO settles option, multi-select, free-text, open, explicit-decision, Form and child questions with valid evaluator output or a deterministic valid fallback. Physical external OAuth redirects remain external when no synthetic answer is valid. Auto remains deterministic and model-free: permissions approve asking requests without overriding explicit denies, ceilings or explicit-decision requirements; guardrails approve ordinary standard reviews only while defer is off, never hard or custom-rule reviews; answers use a valid explicit default or exactly one Recommended option. Manual requests wait for a typed decision or, while defer is active, move to the review box. Goals add no permission or guardrail authority.

The default modes new root Sessions start in are the only autonomy values stored in configuration: `autonomy.defaults.permissions`, `autonomy.defaults.guardrails` and `autonomy.defaults.answers` (each `manual`, `auto` or `yolo`; omitted means `manual`). They are read from the global `ycoding.json` or `ycoding.jsonc` only; project files cannot set them. A `yolo` entry is honored only when `autonomy.defaults.yolo_accepted_at.<category>` holds a nonnegative integer (epoch milliseconds) recording the risk acceptance; otherwise that category starts in Manual. Autonomous settings, opened from the TUI or Desktop approval chip, write both keys when you save a YOLO default and removes the acceptance when you save Manual or Auto. A global configuration with any validation diagnostic starts new Sessions in Manual.

The guardrail settings (`guardrails.decide_reviews`, `guardrails.decide_hard_reviews`, and the caps) are read when a Location's services start. A configuration reload does not rebuild a running Location's services, so changes apply after the backend restarts or that Location's services are rebuilt; no immediate hot reload is provided. The autonomy modes are durable Session state and take effect immediately within their scopes. `guardrails` resolves as the highest-priority defined object, not a deep merge: a higher-priority `guardrails` object that omits `decide_reviews` leaves verification on, because omission means on; only an explicit `false` in the winning object disables it, whatever lower-priority files say.

Auto remains deterministic and model-free: permissions approve asking requests without overriding explicit denies, ceilings or explicit-decision requirements; guardrails approve ordinary standard reviews only while defer is off, never hard or custom-rule reviews; answers use a valid explicit default or exactly one Recommended option. Manual requests wait for a typed decision or, while defer is active, move to the review box. Goals add no permission or guardrail authority. Changing an effective category to YOLO immediately reconciles its pending requests once across affected family and managed-task descendants. Permission and guardrail waits are allowed once and stale category review items are withdrawn with reason `autonomy`, without replaying actions. Question, Form and child-question waits receive valid automatic answers; deferred answer delivery retains synthetic YOLO provenance rather than fabricating human input.

`/defer` toggles the persistent root-family `defer: {}` presence marker without changing category modes or the goal. User prompts, steers, slash commands, shell input and skill input do not disable defer. Only an explicit toggle or `{ defer: false }` disables it. Enabling defer holds machine keep-awake and moves unresolved manual requests into the review box; disabling it releases the family hold. Startup restores persisted holds before serving Sessions without resuming provider work. Trusted System observations describe defer state, keep-awake status, battery drain and closed-lid heat.

The TUI palette, Status dialog, and web control report **Checking** until the backend answers, rather than assuming Off. The web control shows **Unavailable** for an unreachable machine or unavailable operation, **Unsupported** for an unsupported platform, and **Error** for a backend inhibitor failure. A failed or unknown change remains visible without claiming it took effect; reconnect does not replay or rearm it. Keep-awake does not preserve execution or network connectivity through manual sleep. Lid-closed operation requires reported lid control and device verification; an unavailable or unconfirmed lid part may allow the machine to sleep.

`ycoding update` checks GitHub Releases and replaces an installed release only after verifying its archive checksum and contents. Without `--version`, it installs the latest release only when that release is newer than the running version; when the running version is the same or newer, it says so and exits with status 0 without downloading an archive. `ycoding update --version <version>` installs that published version whether it is older or newer. It checks every archive entry, accepting only regular files and directories and rejecting links, devices, absolute or parent-relative paths, unsafe or duplicate names, entries above the size limit, and archives with more than 1024 entries; it requires the files the release version needs and extracts only those, so additional archive entries are ignored and never written. In a terminal it redraws one progress line: a download bar with percentage and megabytes when the release reports its size (otherwise the megabytes received), then checksum verification and installation; redirected output prints each phase once. macOS releases from 0.2.0 through 0.7.0 contain `ycoding` and `ycoding-computer-helper`; 0.7.1 contains those files plus the signed `ycoding-computer-helper.app` bundle. From 0.12.0, macOS releases contain `ycoding`, the `YCoding Interaction.app` bundle, and the `ycoding-chrome-extension` folder; the installer and updater verify both `ycoding` and the app against the pinned YCoding Code Signing certificate before changing the installation, then retire a sibling `YCoding Computer Use.app`. macOS releases from 0.7.2 through 0.11.12 contain `ycoding`, the `YCoding Computer Use.app` bundle, and `ycoding-chrome-extension`; for those releases the installer and updater require the app's signature to verify (`codesign --verify --deep --strict`) but do not compare its signing identity with the installed app's, and macOS may request renewed Privacy & Security authorization when an update changes the app's signing identity, as described under native computer use; installing one removes a sibling `ycoding-computer-helper` and `ycoding-computer-helper.app`. Self-update preserves and restores the installed files and apps together if replacement fails. Explicit rollback to a published pre-0.2.0 macOS version accepts its historical single-file archive and leaves any sibling helper unchanged. Linux releases through 0.7.1 are single-file, and later Linux releases add `ycoding-chrome-extension`; installing a later release on either platform replaces that folder and restores it if replacement fails. Self-update supports macOS arm64/x64 and Linux x64, matching the shell installer. Development builds must be rebuilt locally: `bun run build:tui` writes the executable, the macOS `YCoding Computer Use.app`, and `ycoding-chrome-extension` together under `dist/tui/<target>/bin`, and `bun run install:local` copies all of them into `~/.local/bin` on macOS and Linux. It fails without changing the installation when the build is incomplete or the macOS app fails signature verification, and replaces each installed item by rename so a running `ycoding` keeps its open executable. Each build re-signs the app ad hoc unless `YCODING_MACOS_SIGNING_IDENTITY` names a signing identity. After installing, `install:local` reads the installed app's actual signature and prints whether it is ad-hoc signed, in which case each build has a different code requirement and you remove the old **YCoding Computer Use** Privacy & Security entries and allow the new one when prompted, or signed by a named certificate, in which case macOS decides whether existing grants apply. Windows users must exit YCoding and replace the executable from the release ZIP manually.

After `ycoding update` installs a release, it applies the release to the running background server without opening the TUI. It looks for a background server of any version; when none is running it prints `No background server is running; nothing to restart`. Otherwise it reads the server's work with `GET /api/session/outstanding` and counts the Sessions in its `running` list: Sessions with an executing drain or a live background shell. When none is running it restarts the server through the managed restart that `ycoding service restart` uses, so the replacement starts from the newly installed executable, and prints `Restarted the background server`. Admitted inputs, settled shell notices, subagent notices, and active goals that are not running do not delay the restart. A restart interrupts executing Sessions and a server start never resumes them, so a server with running Sessions keeps running: the command prints how many Sessions have running work and that `ycoding service restart` applies the update once they finish. `ycoding update --force` (`-f`) restarts the server even while Sessions are running: it prints `Interrupting <n> running Session(s) to restart the background server...` with the number of running Sessions read just before the restart, then `Restarted the background server`; without running Sessions the flag changes nothing. When the outstanding-work read fails or takes longer than five seconds, an unforced update leaves the server running and reports `ycoding service restart`. With `--force`, the command reports that running work could not be checked and restarts anyway, potentially interrupting it. Neither outcome changes the exit status. A failed restart leaves the update installed, reports the failure and `ycoding service restart` on standard error, and exits with status 1. A failed or rolled-back install, and an installation that is already current, never query or restart the server. The executable that runs `ycoding update` performs these steps, not the release it installs, so an update run by a release without them requires `ycoding service restart` to apply the installed release to a running server.

The background update check resolves the newest release from the same GitHub Releases source and only announces its availability with the explicit `ycoding update` command. It never downloads release assets, installs an update, replaces executables, or restarts the application. An omitted `autoupdate`, `true`, and `"notify"` all enable notice-only checks for patch, minor, and major releases; `false` disables the check. Installation requires the user to run `ycoding update`.

After the managed service accepts a stop, `ycoding service stop` and `ycoding service restart` wait up to two minutes for registration removal and release of the service election lock after store shutdown. If cleanup times out or another owner appears, the command fails.

### Desktop client transport

`ycoding desktop-bridge --stdio [--server <url> | --standalone]` is recognized but returns `Desktop bridge is unavailable: authenticated caller binding is not supported` before backend discovery. No generic stdio launch is supported, including a claimed human or app caller. The command does not resolve an endpoint, open a transport, consume identity frames, or acquire a private-server lease.

The local endpoint's URL and optional Basic credentials do not carry an authenticated native execution context or its permission ceiling. Caller IDs, peer roles, approval flags, renderer options, and environment assertions cannot establish that authority. A verified caller binding is required before a desktop stdio producer can be enabled; shared-service credentials are not a substitute.

### Meeting capture

Meeting requires the native Bun-built `ycoding` executable. The Node CLI excludes Meeting; `meeting` and `serve --meeting` exit nonzero with an error directing you to the native executable, without starting a meeting server or arming capture.

`ycoding meeting [directory] [--no-open]` starts a private server with the bundled meeting runtime for the directory (default: the current directory), arms a meeting, and opens or prints its local live page; it reuses a meeting runtime that already serves the directory. `ycoding serve --meeting` starts a server with the same runtime plugin. The live page owns browser-tab audio capture using its per-bridge view key, with fresh participant consent and an optional microphone; no capture extension or pairing is required. Keep it open while recording. Speech prerequisites and recording consent are described in [meeting intelligence](./meeting-intelligence.md#ycoding-meeting).

### Local coordination

Use **Projects** to name a Project, choose its Master Session, and add root Sessions across directories. Neither the Master nor a member needs to use a Git repository. Each Session belongs to at most one Project. The TUI, Desktop and Web **Add** controls attach eligible Sessions with `coordination.attach`; **New session** creates a Session at the selected directory and attaches it. Both keep the Session's own permissions, guardrails, answers, goal and defer settings. Attaching a running Session does not restart it or change its history. Repeating the same attachment reconciles without creating another membership. The clients default ownership to the Master. **Remove** detaches a settled member and keeps its Session and history. **Delete Session** deletes the Session itself.

The Master's native `project create` and member lists supplied to `coordination.create` or `coordination.update` initialize joining members with the Master's effective permissions, guardrails and answers modes. Goal and defer are not copied. Set a member's own modes to change them; that choice persists. Its subagents inherit through the ordinary Session-family rules.

A new Master or member Session is created at exactly the directory chosen in the TUI: an absolute path, or `~` resolved against the TUI home, with no rewrite to a repository root. The server admits a root Session's explicit Location (without a workspace) by resolving `~` against the machine home, creating the directory when it is missing, recording it as an opened Project directory, and then creating the Session. A relative path, or a path that is a file or cannot be created as a directory, is rejected with an invalid-request error and leaves creation unperformed so the choice can be corrected. Projects exposes direct delete hints: confirmation deletes only the selected Project metadata, preserving Sessions, histories and files; cancellation changes nothing. The waiting-state `?` marker remains a status glyph.

The local operations are the native v5 operations `coordination.settings`, `coordination.list`, `coordination.create`, `coordination.get`, `coordination.update`, `coordination.delete`, `coordination.attach`, and `coordination.detach`; `attach` and `detach` act as the Project's Master. Updates require the current revision. `ycoding coordination list|get|create|update|delete` calls the matching v5 operation: `--group <id>` names the Project for get, update and delete, and `--data '<json>'` supplies the create or update body (update includes `revision`). It prints `{"data": …}` as JSON, prints nothing for a deletion, and writes the backend's error message to stderr with exit code 1, for example `Stale revision` after a stale update. See the [Project contract](../specs/coordination.md) for request and response shapes.

A new Master or member Session uses the selected directory without rewriting it to a repository root. Enter an absolute path for the Session's machine: `/work/notes` on POSIX, or a drive-absolute path such as `C:\work\notes` or a UNC share path such as `\\server\share\notes` on Windows. Use `~` or `~/notes` for the machine's home directory; Windows also accepts `~\notes`. Relative paths such as `C:notes` and `../notes` are not accepted. The Web, TUI and Desktop clients trim only the outer whitespace and forward the typed path without resolving `~` or rewriting its separators; the Desktop app does not probe or create the folder on its own machine, because the backend may be a shared remote one. The backend validates the path on its own operating system, creates a missing directory, records it as opened, then creates the Session. An invalid, inaccessible or non-directory path leaves creation unperformed. Confirming **Delete Project** deletes only Project metadata and preserves Sessions, histories and files.

Native `project create` accepts exactly one placement: `directory` for a chosen folder, `projectID` for an existing repository's canonical directory, or `name` with optional absolute `repository` for an explicit managed worktree. Only worktree creation needs Git, worktree capability and worktree permissions. The receipt reports the actual Location, enrollment and saved model. `project model` reads the saved `{ providerID, id, profile?, variant? }` or null. A persistent replacement supplies both `model` and exact `expectedModel` (null means unset), validates the target at the member's Location, and waits for a safe Step boundary without interrupting or waking execution. Omitted profile or variant clears that field. A stale comparison requires fresh readback, not a blind retry. `send.model` is a separate temporary override and does not change the saved selection.

Project settings contain optional delegated-decision narrowing and `concurrency`, a positive integer or null. At the limit, a send to an idle member is refused rather than placed in a Project queue. A user message in the Master chat activates the Project. Interrupting the Master or restarting the backend pauses dispatch; another user message resumes it. Member notifications go only to their recorded live owner, including a supervising owner. Routine notifications without a live owner are held durably, not copied into the Master transcript. Unowned material failures and decision requests use a distinct IDs-only Project escalation to the Master. Questions, forms, permission asks and guardrail reviews raised by a member's subagents and their descendants are routed as that member's requests and carry `requestSessionID`; the owner answers or escalates them with the member's Session ID, and they do not block sends to the member. Pending requests remain answerable or escalatable while dispatch is paused; observing an escalation grants no authority to answer them.

Routine delegated decisions are enabled by default through the user-level `coordination.delegated_decisions` configuration. Its `enabled`, `categories`, `actions`, `resources`, and `expires_at` fields centrally constrain every group; project configuration cannot broaden this policy. Per-group decision policy can only narrow it. Set `enabled` to false globally to revoke routine delegation. Invalid policy fails closed. The recorded owner and Master settle authorized routine requests through `answer` in every autonomy mode, Manual included. `approve` allows once, `decline` rejects with rationale as member feedback, and a validated answer settles a question or Form. Hard/custom reviews and requests marked `requireExplicitDecision` require a native human decision; safe declines remain available where the native control permits them. Invalid guardrail configuration cannot be approved and returns `configuration-invalid`. Explicit denies, ceilings, safety/platform gates and deferred review-box decisions retain their native authority. Ordinary outside-repository reviews are not categorically human-only. `inspect` reports a heuristic delegation class as risk information, not approval authority. A refused, uncertain or failed answer is escalated through member → owner → Master → human without replaying the request. Delegation grants no Project-edit authority: the Master's family remains unable to edit files or run non-read-only shell commands.

The default categories are `question`, `permission`, and `review`. Optional `actions` and `resources` contain wildcard patterns; every requested resource must match. `expires_at` is a Unix timestamp in milliseconds. An empty category list disables delegation. Omitted group narrowing inherits the global policy; a group's empty `delegatedDecisions.categories` list disables its delegation.

```json
{
  "coordination": {
    "delegated_decisions": {
      "enabled": false
    }
  }
}
```

External-notification filters are client preferences, not Project settings. TUI `attention.coordination` stores `scope` (`all`, `coordinators`, or `selected`), selected Master `sessionIDs`, and optional `categories` (`question`, `permission`, `review`, `failure`, `completion`). The persisted value `coordinators` selects Masters. Web preferences are per browser and phone push preferences are per subscription. Pending controls and in-app notices remain visible; filtering grants no decision authority.

### Desktop app

If the local managed service reports a startup failure, Desktop shows a backend error and offers explicit retry in Settings. If a private backend exits before publishing its endpoint, Desktop shows a local startup error. Check the local configuration and data store before retrying.

The native macOS app stores its backend choice in `~/Library/Application Support/app.ycoding.desktop/backend-preferences.json`. The file contains the mode and, when set, a credential-free shared HTTP(S) origin. Loading preferences does not connect. Desktop reports a malformed or unreadable file and leaves it in place. An explicit Shared URL connects only to that origin, using `YCODING_PASSWORD` or `YCODING_SERVER_PASSWORD` from the app process environment. Own mode starts a private child from the verified app bundle.

Shared with no URL attaches to the compatible local managed service. If the registration is absent or a valid local registration's TCP endpoint refuses the connection, Desktop can start the verified bundled runtime. The runtime rechecks ownership under the managed-service lock before publishing a new registration. Desktop does not stop or replace a running Shared service, including an incompatible one. A malformed registration or an authentication, health, or protocol error from a responding service does not authorize replacement. The native TUI also starts the local managed service on launch or reconnect when its registration is absent or the valid registered endpoint refuses the connection. Shared startup uses the launching process's runtime environment: the global config directory is `YCODING_CONFIG_DIR`, an absolute `$XDG_CONFIG_HOME/ycoding`, or `~/.config/ycoding` by default. Local and release builds use their compiled channels to select the service file.

The native Rust Desktop app (`apps/desktop`) keeps shortcut overrides in `settings.json` in the same directory, under `keybindings`: each Desktop command ID maps to `{ "key": <key>, "modifier": "primary" | "primary-shift" | "control" }` or `null` to unbind it. The file accepts JSONC. Desktop reads it at launch and ignores unknown commands, invalid keys and conflicting overrides. **Settings → Keyboard shortcuts** edits the same overrides: choose a command, select **Record shortcut** and press ⌘ or Ctrl with a letter, digit, arrow or punctuation key (Shift only with letters and arrows), or use **Unbind**, **Use default** or **Reset all shortcuts**. The editor rejects text-editing and app-menu chords and any chord already assigned to another command, and names the command that owns it. Each accepted change applies to the window immediately and is written to `keybindings` in place, keeping the file's comments and other keys; when the file cannot be written, the change still applies to the window and Desktop reports that shortcuts could not be saved.

Open **Models** from the chat controls or command palette. **Recent** lists models from assistant messages observed in opened Sessions, newest first, with a separate row for each named profile or provider-default selection. Desktop retains these entries across launches and reconnects in its local preferences, separately for Own mode, the managed service, and each Shared origin. **All Models** uses the selected Session or workspace catalog and groups entries by provider. Rows show the profile selection and the catalog context limit for the provider default or its active named profile. Other profiles can be selectable with context unavailable. Up and Down navigate search results, Enter selects the highlighted model and Escape returns to the invoking control. Choose **Switch model** to commit a Session change or **Use for new chat** to stage the choice for a new chat.

Native Desktop Settings opens the **Models & Providers** and **MCP** inventories for the current Session Location or a directory chosen from the workspace. These views read provider and server state. Credential and server configuration forms are separate Bun Desktop features.

`/theme`, `/themes`, or **Settings → Appearance → Open Appearance** opens the Desktop color scheme and animations dialog. Changes apply to the current window and save to the same display preferences. Escape or **Close** returns focus to the invoking control. A named argument such as `/theme dark` applies the listed scheme directly.

The same `settings.json` holds display preferences under `presentation`:

| Field        | Values                                                                                                                         | Default    |
| ------------ | ------------------------------------------------------------------------------------------------------------------------------ | ---------- |
| `theme`      | `system`, `light`, `dark`, `onedark-light`, `onedark-dark`, `onedark-pro`, `high-contrast-light` or `high-contrast-dark`       | `system`   |
| `animations` | `true` or `false`                                                                                                              | `true`     |
| `thinking`   | `show` expands model reasoning; `hide` collapses it                                                                            | `hide`     |
| `grouping`   | `auto` groups consecutive tool calls; `none` shows each call separately                                                        | `auto`     |
| `companion`  | `auto` or `hide`; Desktop keeps the stored value when it rewrites `presentation`, and the native window shows no companion     | `hide`     |
| `diff`       | `{ "view": "auto" \| "split" \| "unified", "wrap": "word" \| "none", "tree": <boolean>, "single": <boolean> }`                 | `{ "view": "auto", "wrap": "word", "tree": true, "single": false }` |

Desktop reads `presentation` at launch and replaces a missing, unknown or invalid field with its default; a value longer than 4096 bytes is ignored. `/themes <id>`, the palette's theme entries, **Animations** and `/toggle-thinking` update the window's preference and write `presentation` in place, keeping the file's comments and other keys. A theme sets the window to its light or dark appearance, and `system` follows macOS. The palette, slash completion and shortcut editor do not offer the companion; a typed `/companion` reports that it is not available in the native Desktop window and keeps the draft. When the file cannot be written, the change still applies to the window and Desktop reports that the preference could not be saved. `/themes` with an unlisted ID reports "Choose a listed theme from Appearance." and changes nothing.

`stashes` holds up to 50 prompt drafts, newest first. Each entry is `{ "id": <string>, "text": <nonempty string>, "createdAt": <milliseconds>, "directory"?: <string>, "picks"?: [<pick>] }`, where each pick is a composer `@` mention, `{ "kind": "file", "display": <string>, "uri": <file:// URI> }` or `{ "kind": "agent", "display": <string>, "name": <string> }`, whose `display` appears in `text`. Desktop drops invalid entries and invalid picks when it reads the list. The **Stash or restore the prompt** palette command saves a nonempty composer draft with its file and agent picks as the newest entry and clears the composer; with an empty composer, and from `/stash` typed in the composer, it moves the newest entry back into the composer with its picks, so the restored draft sends the same file and agent attachments. When the list cannot be written, the draft stays in the composer.

### Local MoQ connection

The TUI and Desktop exchange v5 operations and events with the runtime over MoQ draft-16 on WebTransport (HTTP/3 over QUIC). At startup the runtime binds one UDP socket on the host of its HTTP listener at an OS-assigned port and generates a self-signed ECDSA P-256 certificate, valid for at most 14 days, that is never written to disk. Authenticated `/api/health` reports `moq.port` and `moq.certificateSha256`; the client connects to `https://<health host>:<moq.port>/moq/v5/local` and accepts only a certificate matching a reported digest. The client sends the same `Authorization` value it uses for health in the MoQ SETUP authorization token; a missing or wrong credential closes the connection with `4401`.

Bun clients use the same MoQ session over QMux WebSocket at `/moq/v5/local` on the HTTP port, with subprotocol `qmux-01.moqt-16` and the usual Basic `Authorization` and `Origin` checks on the upgrade. Health discovery remains HTTP.

An explicit `--server` backend must be reachable on its reported UDP port from the client; the port changes on every runtime start, and no WebSocket transport is used for the TUI or Desktop.

### Remote access

`ycoding remote` gives the authenticated owner of an enrolled machine access to every Session in that machine's backend through a relay deployment. The local process keeps execution authority; see [Runtime behavior](./runtime.md#remote-relay-agent) for backend-derived Location, authorization, reconnection, and frame-bounding rules.

The connected Web workspace automatically sends bounded, content-free timing batches to its selected machine through that authenticated relay. Only the local Server stores these samples in SQLite: reads include at most 10,000 rows from the last seven days, and expired rows are pruned while the Server runs or at its next start. The relay retains no samples. Settings → Web latency shows the last 60 tab-local measurements and can read saved rows from the selected machine; clearing the tab report does not delete SQLite rows. Account and relay-local timings remain tab-local. See [remote runtime behavior](./runtime.md#remote-relay-agent) for bounds and failure states.

The standalone terminal artifact and the full CLI expose the same remote subcommands and handlers. Remote access does not require a separate full-CLI installation.

Outside **Projects**, the browser's **New session** composer selects an opened directory recorded by the backend. Open a missing directory on that machine, then use **Refresh repositories**. Project creation and member creation also accept a typed directory on the selected machine. Neither flow initializes a Git repository. New Sessions use the selected directory's configured `default_agent` and `model` when no Session-specific selection exists; configure providers and credentials on the machine.

| Command                                                                               | Purpose                                                                                                                                                                                                                        |
| ------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `ycoding remote enroll <enrollmentID> [--name <name>] [--relay <origin>] [--replace] [--server <url> \| --standalone]` | Enroll the resolved backend with a relay. The one-use enrollment code is read from the terminal, never argv. |
| `ycoding remote connect [--relay <origin>] [--server <url> \| --standalone]`          | Turn on the resolved server's remote connection and return once it is on; `--standalone` stays in the foreground until Ctrl-C.                                                                                                 |
| `ycoding remote disconnect [--server <url> \| --standalone]`                          | Turn off the resolved server's remote connection.                                                                                                                                                                             |
| `ycoding remote status [--server <url> \| --standalone]`                              | Read enrollment, credential state, local server address, backend Session count, and connection state from the resolved backend. An unenrolled backend reports only that it is not enrolled. |
| `ycoding remote sessions [--server <url> \| --standalone]`                            | List every Session in the backend through its authoritative Location.                                                                                                                                                          |

`ycoding remote enroll` requires a relay origin, and `--replace` is required before an existing device identity can be overwritten. The backend creates and stores the device identity and performs enrollment. Remote commands accept only a loopback backend; `ycoding remote connect` requires an enrolled device.

The machine's remote connection belongs to the local server. The managed background service hosts it, so it stays enabled while that service runs, including when no TUI is open; a `--standalone` private server hosts its own connection for its lifetime. The TUI reads and changes the native server's Remote connection setting through authenticated `remote.get` and `remote.set` v5 calls over its local MoQ connection. The `remote.set` call takes `{ enabled }`. `off` means disabled, `connecting` means enabled and starting or recovering, `on` means the relay socket is open, and `error` means setup or authentication requires attention; an optional message supplies details. The TUI command palette offers one **Remote connection** toggle whose indicator is green for ● on and grey for ● off, ● connecting, or ● error; every TUI attached to the same server shows the same backend state, refreshed every 2 seconds outside a pending switch. Selecting `off` enables the connection; selecting `connecting`, `on`, or `error` disables it. If the TUI cannot read the connection state, selecting Remote connection shows the read error and leaves the saved choice unchanged. If the connector reports a failure before it reaches `on`, the TUI shows the reason without requiring another command. A second toggle during a pending enable requests disable, and stale reads or replies cannot restore the superseded state. Turning it on shows the owner-access notice: connecting grants the machine owner access to every existing and future Session on that backend. An unenrolled machine reports an error with the command to run, `ycoding remote enroll <enrollmentID>`. The server stores the on/off choice atomically in `remote.json` under the YCoding state directory, restores it when it starts, and stops the connection without clearing that choice when it shuts down; an unreadable stored choice reports an error instead of connecting.

An enabled server connector waits until the application is installed and the server reports ready before reading Session inventory or authenticating with the relay. Failed boot, disable, or shutdown cancels pending startup. While enabled, the server retries recoverable startup failures and local connector-lock contention after 1, 2, 4, 8, 16, then at most 30 seconds between attempts; the transport owns ordinary socket reconnection. Each authentication exchange and socket opening has a 30-second deadline. A refresh HTTP 401 permits one challenge/token exchange with the enrolled P-256 key, because a consumed or unknown refresh credential does not establish device revocation. Success atomically stores the new refresh credential. Refresh HTTP 403/410 and challenge/token HTTP 401/403/410 remain terminal and retain the stored identity. Concurrent connection openings share one pending authentication and socket opening. Credential-rotation and connection-recycle failures return to the server's recovery owner instead of leaving an enabled connector without a socket. Disabling or shutting down aborts pending authentication, cancels recovery, and prevents late startup work from reopening the connection or replacing credentials. Missing or invalid enrollment, rejected device authentication, relay-origin mismatch, and unsafe local endpoints remain actionable errors rather than automatic reenrollment. After repairing a terminal setup or authentication error, an explicit `ycoding remote connect` makes a fresh attempt; in the TUI, turn the errored connection off and then on. One connector lock under the YCoding data directory allows a single connection per machine; a stale lock is reclaimed when acquisition is retried.

Native Dots access is separate from the browser connection and uses the [Dots profile configuration](#dots-profiles). The browser relay exposes only global access and connection-status administration, not native task or decision Channels. Incoming Relay MCP, its OAuth and Events routes, local-app tools, and artifact demos are not configuration surfaces. Configured [external MCP servers](#mcp) and the separate [Task MCP gateway](#inbound-task-mcp) are unaffected.

The retained generic Preview Worker and relay use `PREVIEW_ORIGINS` and authenticated agent capability frames. The current CLI has no preview settings, registration, or lease producer. See [Preview wire boundary](../specs/local-http-apps.md) and [Remote relay deployment](./remote-deployment.md#app-preview-worker) for the infrastructure boundary and its functional limits.

Local state lives outside any repository checkout:

| File                    | Location                                                                            | Contents                                                                                                                                         |
| ----------------------- | ----------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| `remote.json`           | Global configuration directory: `$XDG_CONFIG_HOME/ycoding`, or `YCODING_CONFIG_DIR` | Optional `relayURL` and retained Session entries; those entries do not authorize or restrict remote access.                                     |
| `remote-device.json`    | Global state directory: `$XDG_STATE_HOME/ycoding`                                   | The device identity: device ID, name, relay origin, P-256 public key, P-256 private key, and the rotated refresh credential.                     |
| `remote.json`           | Global state directory: `$XDG_STATE_HOME/ycoding`                                   | The machine's remote connection on/off choice, written atomically by the local server.                                                           |
| `remote-connector.lock` | Global data directory: `$XDG_DATA_HOME/ycoding`                                     | The PID of the server process that holds this machine's remote connection.                                                                       |

The configuration and device files are written through a temporary file and renamed into place with mode `0600`, and a symbolic link at either path is refused instead of followed. The device private key never leaves the machine, and credentials travel only in request bodies and the WebSocket upgrade header, never in a URL, a flag, or an environment variable. A malformed file fails explicitly and is left in place for the operator. Credential requests never follow redirects, and a rejected, revoked, or expired device credential is terminal: the device must be enrolled again.

Relay sign-in is restricted by a server-only allowlist. `GOOGLE_ALLOWED_EMAILS` holds comma-, whitespace-, or newline-separated Google addresses matched exactly after trimming and lowercasing, with no wildcards or domain suffixes, and it is never returned through an API, a redirect, a log, or the browser bundle. Admission requires a configured entry, a Google-verified email, and an exact match; a missing or empty list denies every Google sign-in. The relay deployment also supplies `GOOGLE_CLIENT_ID` and the `GOOGLE_CLIENT_SECRET` secret.

Provisioning is an operator action in `infra/cloudflare`. `wrangler.jsonc` selects the Durable Object and D1 bindings, the static-assets binding for the built web client, and the custom domain; the Google secrets are set with `wrangler secret put`.

### Remote attachments in the Bun clients

The Bun terminal launcher reads a managed attachment with
`ycoding remote attachment --profile /absolute/path/to/profile.json <sessionID> <digest>`.
It writes JSON containing the MIME type, byte count and base64 data after the relay settles the read and the SHA-256 digest matches.

Keep the profile in a private file readable only by the client user. Set `origin` to the HTTPS relay origin, `deviceID` to the enrolled device, and `sessionToken` to the current signed-in owner's `yc_session` cookie value. To use this route for the Bun Desktop attachment view or the interactive TUI’s **Export Remote attachment** command, set `backendURL` in the profile to the exact local backend URL for that device and set `YCODING_REMOTE_ATTACHMENT_PROFILE` to the profile's absolute path when launching the client. The TUI saves the selected attachment to a private temporary file and shows its path. Other backend selections use their ordinary local attachment reader. Refresh the profile when the owner's session expires.

Each Remote read opens an authenticated v5 client connection to the device and consumes the declared attachment over draft-16 QMux WebSocket. A failed read requires a fresh request. Session events and mutations continue on their existing connections.

## Rejected configuration keys

A rejected key is dropped with a diagnostic; the rest of its document still loads. Rejected keys are:

```text
logLevel
server
command
reference
snapshot
plugin
autoshare
disabled_providers
enabled_providers
small_model
mode
agent
provider
permission
tools
attachment
layout
decisions
```

Removed or unknown keys are dropped individually without discarding unrelated settings. Each dropped item is logged and exposed through `GET /api/config/diagnostics` with its document path, JSON path, reason, and message; security recovery also carries `failClosed: true`. The TUI reports ignored documents, dropped items, and fail-closed recovery with distinct error toasts and Configuration entries in Status.

The MCP shape where server names appear directly under `mcp` is also rejected. Use `mcp.servers`.

## Complete top-level runtime fields

| Field                   | Type                                  | Purpose                                                                                               |
| ----------------------- | ------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `$schema`               | string                                | Optional editor metadata only.                                                                        |
| `shell`                 | string                                | Preferred shell for terminal and shell execution.                                                     |
| `shell_sandbox`         | `disabled`, `optional`, or `required` | Shell isolation policy.                                                                               |
| `shell_memory_limit_mb` | non-negative integer                  | Default shell command process-tree memory limit in MiB; zero disables the default.                    |
| `model`                 | model selector                        | Default model.                                                                                        |
| `model_fallbacks`       | record                                | Models that rerun a failing Step, keyed by `provider/model`; see [Model fallbacks](#model-fallbacks). |
| `default_agent`         | string                                | Default selectable primary agent.                                                                     |
| `autoupdate`            | boolean or `notify`                   | Notice-only update checks; `false` disables checks. Installation is always manual.                    |
| `share`                 | `manual`, `auto`, or `disabled`       | Session sharing policy accepted by Schema.                                                            |
| `enterprise.url`        | string                                | Enterprise sharing endpoint accepted by Schema.                                                       |
| `username`              | string                                | Display and telemetry identity.                                                                       |
| `permissions`           | permission rules                      | Global ordered tool permission rules.                                                                 |
| `agents`                | record                                | Built-in overrides and custom agents.                                                                 |
| `snapshots`             | boolean                               | Undo/revert snapshot behavior.                                                                        |
| `watcher.ignore`        | string array                          | Watcher ignore patterns.                                                                              |
| `formatter`             | boolean or formatter record           | Built-in formatter enablement and overrides.                                                          |
| `lsp`                   | boolean or LSP record                 | Built-in language-server enablement and overrides.                                                    |
| `attachments`           | object                                | Attachment processing, currently image limits and resizing.                                           |
| `tool_output`           | object                                | Tool-output truncation limits.                                                                        |
| `mcp`                   | object                                | MCP defaults and named servers.                                                                       |
| `account_connectors`    | object                                | Opt-in ChatGPT and Claude account tools, selected profiles, and per-connector policy.                   |
| `dots`                  | object                                | Opt-in external Dot conversation peer; `enabled` defaults to false; `name` sets this computer's label. |
| `compaction`            | object                                | Selective-compaction retention, budget, manifest, and advisory policy.                                |
| `session_retention`     | object                                | Global-only idle Session family deletion; see [Session retention](#session-retention).                |
| `analytics_retention`   | object                                | Global-only usage and latency fact retention; see [Analytics retention](#analytics-retention).        |
| `skills`                | string array                          | Additional skill directories or HTTP(S) sources.                                                      |
| `commands`              | record                                | Named slash commands.                                                                                 |
| `instructions`          | string array                          | Accepted by Schema, but no current runtime consumer reads this field. Do not rely on it.              |
| `capabilities`          | object                                | [Capability toggles](#capability-toggles) for instructions, skills, tools, MCP, plugins.              |
| `instruction_max_bytes` | positive integer                      | Maximum bytes loaded from each ambient instruction file; default 51,200, maximum 1,048,576.           |
| `references`            | record                                | Named local or Git context sources.                                                                   |
| `plugins`               | array                                 | Ordered plugin additions, options, and removals.                                                      |
| `providers`             | record                                | Provider and model overrides.                                                                         |
| `memory`                | object                                | On-demand workspace knowledge enablement, base path, and concept/bundle limits.                       |
| `harness`               | object                                | Recursive harness adaptation: `enabled`, `mode`, probe budgets and the authorization ceiling. Omit the object, set `"enabled": false`, or select `"mode": "disabled"` to turn adaptation off. See [harness.md](./harness.md#configuration). |
| `efficiency`            | object                                | Helper-model, prompt-cache, and provider-continuation policy.                                         |
| `image_analyzer`        | object                                | Image analysis fallback for text-only models.                                                         |
| `experimental`          | object                                | Subagent depth and resource policies.                                                                 |

### Shell memory limits

`shell_sandbox` delegates isolation to an enforceable runtime backend. No shell sandbox backend is bundled: `optional` runs without sandboxing and reports a warning, while `required` rejects execution when no backend is available. A managed worktree is not sandbox-allowed by default.

The model-facing shell `timeout` input is not a configuration field. It accepts whole milliseconds up to 3,600,000 (one hour); omission or `0` selects the finite 600,000 ms default. Values above one hour are rejected. A foreground command that remains active after 300,000 ms is moved to the background without being terminated; its selected timeout still applies.

`shell_memory_limit_mb` sets the Location-wide default for non-interactive shell commands. The shell tool's `memory_limit_mb` input overrides it for one command; zero explicitly selects unlimited memory. Omission uses the configured default, and omission with no default remains unlimited.

A finite limit supplies `GOMEMLIMIT=<limit>MiB` to Go runtimes and appends `--max-old-space-size=<limit>` to `NODE_OPTIONS` for Node processes. Bun does not expose an inherited heap-size option equivalent to Node's, so Bun itself is governed by the sampled process-tree ceiling while child Go or Node runtimes receive their soft hints.

On macOS and Linux, YCoding samples aggregate resident memory for the detached shell process group every 250 milliseconds and terminates the group with status `memory-limit` after a sample exceeds the limit. Sampling can overshoot between checks, shared pages can be counted more than once, and a command that deliberately creates a new process group can escape aggregate accounting. This is resource control, not a security boundary or a kernel hard limit. Windows rejects a finite shell memory limit because the current process abstraction cannot assign the command to a Job Object before it starts.

POSIX shell termination records the original leader's PID and start identity, checks group membership before each signal, sends SIGTERM, and allows three seconds before escalating to SIGKILL. An observed empty group or a live replacement leader permanently ends that handle's ownership; otherwise cleanup signals the group even after its leader exits. Confirmation after SIGKILL is bounded to one second, independently of stream closure. These intervals apply to explicit removal, timeout, memory-limit enforcement, failed output capture, and service or process-scope cleanup; they are not configurable. Descendants that leave the group are outside this boundary and are not signalled; one that holds the capture pipe open delays a normal exit's settlement until timeout, memory-limit enforcement, removal, or teardown, while timeout and memory-limit enforcement end capture at end of file, 100 ms without new data, or 1 s after the forced drain began, whichever comes first. Ownership-read, signalling, or confirmation failures make removal fail and retain live process tracking, its ledger row, and output. Timeout and memory-limit commands receive their corresponding terminal statuses only after successful cleanup; cleanup errors fail waiters rather than report successful cancellation. Windows retains `taskkill /T /F` tree termination.

### Field defaults and nested Schema contract

The field reference below expands the overview. `unset` means the field is optional in Schema and has no default specified here.

| Field path                                        | Exact type or closed values                                                    | Default         | Operational remark                                                                                       |
| ------------------------------------------------- | ------------------------------------------------------------------------------ | --------------- | -------------------------------------------------------------------------------------------------------- |
| `$schema`                                         | string                                                                         | unset           | Editor metadata only.                                                                                    |
| `shell`                                           | string                                                                         | unset           | Shell executable or command selector.                                                                    |
| `shell_sandbox`                                   | `disabled` \| `optional` \| `required`                                         | unset           | Shell isolation policy.                                                                                  |
| `shell_memory_limit_mb`                           | non-negative integer `<= 1048576`                                              | unset           | Default sampled resident-memory limit in MiB; zero means unlimited.                                      |
| `model`                                           | model selector                                                                 | unset           | Session/agent model fallback.                                                                            |
| `model_fallbacks`                                 | record of `provider/model` to at most 3 distinct model selectors               | unset           | Ordered models that rerun a Step when its model is unavailable, out of quota, or exhausts retries.       |
| `default_agent`, `username`                       | string                                                                         | unset           | Primary agent ID and display identity.                                                                   |
| `autoupdate`                                      | boolean \| `notify`                                                            | unset           | Notice-only checks; `false` disables them.                                                               |
| `share`                                           | `manual` \| `auto` \| `disabled`                                               | unset           | Sharing policy.                                                                                          |
| `enterprise.url`                                  | string                                                                         | unset           | Enterprise endpoint.                                                                                     |
| `permissions`                                     | ordered `[{ action: string, resource: string, effect: allow \| deny \| ask }]` | unset           | Global permission rules.                                                                                 |
| `agents`                                          | record of `Config.Agent`                                                       | unset           | Inline agent definitions and overrides.                                                                  |
| `snapshots`                                       | boolean                                                                        | unset           | Snapshot switch.                                                                                         |
| `watcher`                                         | `Config.Watcher`                                                               | unset           | Watcher filters.                                                                                         |
| `formatter`                                       | boolean \| record of `Config.Formatter.Entry`                                  | unset           | Formatter enablement and overrides.                                                                      |
| `lsp`                                             | boolean \| record of `Config.LSP.Entry`                                        | unset           | Language-server enablement and overrides.                                                                |
| `attachments`, `tool_output`, `mcp`, `compaction` | their named `Config.*` object                                                  | unset           | Runtime tooling and context controls.                                                                    |
| `guardrails`                                      | `Config.Guardrail`                                                             | unset           | Root-Session-family guardrail configuration; custom-source and reply rules are documented below.         |
| `skills`, `instructions`                          | string[]                                                                       | unset           | Extra skill sources; `instructions` has no current ambient-discovery consumer.                           |
| `instruction_max_bytes`                           | positive integer `<= 1048576`                                                  | `51200`         | Per-ambient-instruction UTF-8 byte cap.                                                                  |
| `commands`                                        | record of `Config.Command`                                                     | unset           | Inline slash commands.                                                                                   |
| `references`                                      | record of `Config.Reference.Entry`                                             | unset           | Named local or Git context sources.                                                                      |
| `plugins`                                         | (`string` \| `{ package: string, options?: Record<string, unknown> }`)[]       | unset           | Ordered runtime plugin directives.                                                                       |
| `providers`                                       | record of `Config.Provider`                                                    | unset           | Provider/model overrides.                                                                                |
| `provider_usage`                                  | `Config.ProviderUsage`                                                         | unset           | Read-only provider-usage client bridge.                                                                  |
| `efficiency`                                      | `Config.Efficiency`                                                            | runtime-derived | Helper-model, cache, and continuation policy.                                                            |
| `image_analyzer`                                  | `Config.ImageAnalyzer`                                                         | unset           | Vision fallback for text-only models: provider/model, prompt, and thresholds.                            |
| `dots`                                            | `Config.Dots`                                                                  | disabled        | Set `enabled: true` to enable the external Dot conversation peer for the Location.                       |
| `capabilities`                                    | `Config.Capabilities`                                                          | unset           | Capability toggles; each leaf is last-wins across layers. See [Capability toggles](#capability-toggles). |
| `experimental`                                    | `Config.Experimental`                                                          | unset           | Experimental runtime policy.                                                                             |

| Nested field path                                                                                                            | Exact type or closed values                                                                                     | Default                         | Operational remark                                                                                                                                                                |
| ---------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------- | ------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `agents.<id>.model`                                                                                                          | model selector                                                                                                  | unset                           | Agent model override.                                                                                                                                                             |
| `agents.<id>.request.headers`, `.request.body`                                                                               | string record, JSON record                                                                                      | unset                           | Provider request overlays.                                                                                                                                                        |
| `agents.<id>.system`, `.description`                                                                                         | string                                                                                                          | unset                           | System instruction and display description.                                                                                                                                       |
| `agents.<id>.mode`                                                                                                           | `subagent` \| `primary` \| `all`                                                                                | unset                           | Agent availability.                                                                                                                                                               |
| `agents.<id>.hidden`, `.disabled`                                                                                            | boolean                                                                                                         | unset                           | Visibility and disable switches.                                                                                                                                                  |
| `agents.<id>.color`                                                                                                          | `#RRGGBB` \| `primary` \| `secondary` \| `accent` \| `success` \| `warning` \| `error` \| `info`                | unset                           | TUI color.                                                                                                                                                                        |
| `agents.<id>.steps`                                                                                                          | positive integer                                                                                                | unset                           | Agent step allowance.                                                                                                                                                             |
| `agents.<id>.permissions`                                                                                                    | `Permission.Rule[]`                                                                                             | unset                           | Agent permission additions.                                                                                                                                                       |
| `commands.<name>.template`                                                                                                   | string                                                                                                          | required                        | Command prompt template.                                                                                                                                                          |
| `commands.<name>.description`, `.agent`                                                                                      | string                                                                                                          | unset                           | Picker description and agent ID.                                                                                                                                                  |
| `commands.<name>.model`                                                                                                      | model selector                                                                                                  | unset                           | Command model override.                                                                                                                                                           |
| `commands.<name>.subtask`                                                                                                    | boolean                                                                                                         | unset                           | Subtask request.                                                                                                                                                                  |
| `references.<name>`                                                                                                          | string \| `{ repository: string, branch?, description?, hidden? }` \| `{ path: string, description?, hidden? }` | required per entry              | Reference source.                                                                                                                                                                 |
| `mcp.timeout.startup`, `.catalog`, `.execution`                                                                              | positive integer milliseconds                                                                                   | runtime-derived                 | Global timeout overrides.                                                                                                                                                         |
| `mcp.servers.<name>`                                                                                                         | local \| remote server object                                                                                   | required per entry              | Discriminated by `.type`.                                                                                                                                                         |
| local `.command`                                                                                                             | string[]                                                                                                        | required                        | Stdio command and arguments.                                                                                                                                                      |
| local `.cwd`, `.environment`, `.disabled`, `.timeout`                                                                        | string, string record, boolean, timeout object                                                                  | unset                           | Local-server options; relative `cwd` resolves from workspace.                                                                                                                     |
| remote `.url`                                                                                                                | string                                                                                                          | required                        | Remote MCP endpoint.                                                                                                                                                              |
| remote `.headers`, `.disabled`, `.timeout`                                                                                   | string record, boolean, timeout object                                                                          | unset                           | Remote-server options.                                                                                                                                                            |
| local/remote `.codemode`                                                                                                     | boolean                                                                                                         | `true`                          | `false` also advertises direct provider tool definitions; visible tools remain in Code Mode.                                                                                      |
| remote `.oauth`                                                                                                              | `false` \| OAuth object                                                                                         | unset                           | OAuth configuration.                                                                                                                                                              |
| `.oauth.client_id`, `.client_secret`, `.scope`, `.redirect_uri`                                                              | string                                                                                                          | unset                           | OAuth client fields.                                                                                                                                                              |
| `.oauth.callback_port`                                                                                                       | integer `1..65535`                                                                                              | unset                           | Local OAuth callback port.                                                                                                                                                        |
| `providers.<id>.name`, `.package`                                                                                            | string                                                                                                          | unset                           | Provider identity/implementation override.                                                                                                                                        |
| `providers.<id>.env`                                                                                                         | string[]                                                                                                        | unset                           | Credential variable names; never place credential values in config.                                                                                                               |
| `providers.<id>.settings`, `.headers`, `.body`                                                                               | JSON record, string record, JSON record                                                                         | unset                           | Provider request overlays.                                                                                                                                                        |
| `providers.<id>.catalog.source`                                                                                              | `openai-models`                                                                                                 | unset                           | Optional model catalog discovery for a configured provider.                                                                                                                       |
| `providers.<id>.models.<id>.modelID`, `.family`, `.name`, `.package`                                                         | model ID, model family, string, string                                                                          | unset                           | Model identity.                                                                                                                                                                   |
| model `.settings`, `.headers`, `.body`                                                                                       | JSON record, string record, JSON record                                                                         | unset                           | Model request overlays.                                                                                                                                                           |
| model `.capabilities.tools`                                                                                                  | boolean                                                                                                         | unset                           | Tool-call declaration.                                                                                                                                                            |
| model `.capabilities.input`, `.output`                                                                                       | string[]                                                                                                        | unset                           | Input/output modality names.                                                                                                                                                      |
| model `.variants[]`                                                                                                          | `{ id: variant ID, settings?, headers?, body? }`                                                                | unset                           | Named request variants.                                                                                                                                                           |
| model `.cost`                                                                                                                | cost object \| cost object[]                                                                                    | unset                           | USD-per-million input/output cost; optional cache and context-tier data.                                                                                                          |
| model `.disabled`                                                                                                            | boolean                                                                                                         | unset                           | Model disable switch.                                                                                                                                                             |
| model `.limit.context`, `.input`, `.output`                                                                                  | integer                                                                                                         | unset                           | Declared model limits.                                                                                                                                                            |
| model `.api`                                                                                                                 | `chat` \| `responses`                                                                                           | unset                           | OpenAI-compatible request surface; `responses` overrides the source default and the catalog value.                                                                                |
| `formatter.<name>`                                                                                                           | `{ disabled?, command?: string[], environment?: Record<string, string>, extensions?: string[] }`                | unset                           | Formatter override.                                                                                                                                                               |
| `lsp.<name>`                                                                                                                 | `{ disabled: true }` \| `{ command: string[], extensions?, disabled?, env?, initialization? }`                  | unset                           | LSP override.                                                                                                                                                                     |
| `attachments.image.auto_resize`                                                                                              | boolean                                                                                                         | unset                           | Image resizing.                                                                                                                                                                   |
| `attachments.image.max_width`, `.max_height`, `.max_base64_bytes`                                                            | positive integer                                                                                                | unset                           | Image limits.                                                                                                                                                                     |
| `tool_output.max_lines`, `.max_bytes`                                                                                        | positive integer                                                                                                | unset                           | Output truncation thresholds; `max_bytes` also bounds stored base64 strings in structured tool metadata.                                                                          |
| `watcher.ignore`                                                                                                             | string[]                                                                                                        | unset                           | Watcher ignore patterns.                                                                                                                                                          |
| `compaction.keep_recent_messages`                                                                                            | non-negative integer                                                                                            | `20`                            | Number of newest complete messages protected from selective exclusion. Model-switch boundary advice requires an explicit value.                                                   |
| `compaction.reserved_output_tokens`                                                                                          | non-negative integer                                                                                            | `0`                             | Output-token reservation used by compaction helper requests.                                                                                                                      |
| `compaction.context_safety_margin_tokens`                                                                                    | non-negative integer                                                                                            | `4096`                          | Tokens reserved from the model input budget before context-pressure and model-switch fit calculations. The request output reserve is subtracted in addition.                                                                            |
| `compaction.timeout_seconds`                                                                                                 | non-negative integer                                                                                            | `60`                            | Total provider-assisted checkpoint-generation budget across all helper calls; expiry stops helper traffic and uses the local canonical checkpoint, while `0` disables the budget. |
| `goal.stall_timeout_seconds` | positive integer | `600` | When the Session or one of its ancestors has an active goal, stop a tool call after this many seconds without a progress update, or fail a provider stream after this many seconds without an event. Every progress update a tool publishes restarts its clock, including the one-second progress of a running shell, which stays bounded by its own process timeout. An open permission, question, guardrail or Form request in the Session, or the Session waiting as a managed child task for its parent's answer, restarts the clock instead of stopping the call. |
| `compaction.max_output_tokens`                                                                                               | non-negative integer                                                                                            | `0`                             | Compaction helper output cap; `0` uses the model cap.                                                                                                                             |
| `compaction.max_manifest_bytes`                                                                                              | non-negative integer                                                                                            | `65536`                         | UTF-8 cap for one strict ContextManifest candidate.                                                                                                                               |
| `compaction.max_internal_passes`                                                                                             | non-negative integer                                                                                            | `8`                             | Maximum physical manifest-generation calls, including repair attempts.                                                                                                            |
| `compaction.advisory`                                                                                                        | `false` \| `{ consider_percent, strongly_advised_percent }`                                                     | `{ 70, 90 }`                    | Disables automatic soft-pressure admission or sets ordered integer thresholds from 1 through 99. Mandatory pressure at the hard cap is independent of this switch.                |
| `guardrails.enabled`                                                                                                         | boolean                                                                                                         | unset                           | Guardrail switch.                                                                                                                                                                 |
| `guardrails.max_concurrent_shells`, `.max_concurrent_subagents`, `.max_pending_reviews`, `.shell_wait_seconds`               | positive integer                                                                                                | unset                           | Root-Session-family caps for running shells, running subagents, pending reviews, and open review-box items; seconds a shell waits for a slot.                                     |
| `provider_usage.codex_app_server.command`                                                                                    | non-empty string                                                                                                | required when object is present | Direct executable, not a shell command.                                                                                                                                           |
| `provider_usage.codex_app_server.args`                                                                                       | string[]                                                                                                        | unset                           | Executable arguments.                                                                                                                                                             |
| `provider_usage.codex_app_server.cwd`                                                                                        | string                                                                                                          | unset                           | Client working directory.                                                                                                                                                         |
| `provider_usage.codex_app_server.timeout_ms`                                                                                 | positive integer `<= 30000`                                                                                     | unset                           | App-server timeout.                                                                                                                                                               |
| `efficiency.title`                                                                                                           | `local` \| `model` \| `off`                                                                                     | `local`                         | Title policy.                                                                                                                                                                     |
| `efficiency.helper_models.title`, `.goal`, `.decision`, `.prediction`, `.prompt`, `.compaction.main`, `.compaction.subagent` | model selector \| `session`                                                                                     | `session`                       | Independent model selection for title, goal, decision, next-message prediction, prompt drafting, and ContextManifest helpers.                                                     |
| `efficiency.prompt_cache.anthropic_ttl`                                                                                      | `adaptive` \| `5m` \| `1h`                                                                                      | `adaptive`                      | Cache lifetime policy.                                                                                                                                                            |
| `efficiency.prompt_cache.openai_mode`                                                                                        | `auto` \| `implicit` \| `explicit`                                                                              | `auto`                          | OpenAI cache lowering.                                                                                                                                                            |
| `efficiency.prompt_cache.openai_extended_retention`                                                                          | boolean                                                                                                         | `false`                         | Pre-GPT-5.6 OpenAI `24h` retention request.                                                                                                                   |
| `efficiency.prompt_cache.family_scope`                                                                                       | `session` \| `family-experiment`                                                                                | `session`                       | Experimental compatible-family cache keys for selected-context direct public OpenAI HTTP requests; other routes retain Session isolation.                                         |
| `efficiency.openai_responses_continuation`                                                                                   | `auto` \| `on` \| `off`                                                                                         | `auto`                          | Response continuation policy.                                                                                                                                                     |
| `efficiency.openai_responses_state`                                                                                          | `stored` \| `stateless`                                                                                         | `stored`                        | Direct OpenAI Responses storage mode. Stored mode permits compatible response-ID continuation; stateless mode replays opaque provider state.                                      |
| `experimental.subagent_depth`                                                                                                | non-negative integer                                                                                            | `1`                             | Maximum nesting depth.                                                                                                                                                            |
| `experimental.policies`                                                                                                      | `Config.Policy.Info[]`                                                                                          | unset                           | Ordered configured-resource policies.                                                                                                                                             |

### Provider-usage reporting

`provider_usage` configures only the optional Codex app-server fields above. Its output appears separately as **Codex app-server** with unknown account attribution; it does not replace or inherit a stored profile's quota. Provider usage refreshes use credentials already stored for the matching YCoding integration; they do not discover credentials from another application's files, keychain, or browser cookies. GitHub Copilot reuses the OAuth credential configured for `github-copilot`.

After unsuccessful Copilot model discovery, YCoding removes previously discovered Copilot model entries so stale models cannot remain selectable.

Copilot model discovery identifies itself as the `vscode-chat` integration, which the Copilot models endpoint requires before returning the account's model catalog.

For `github.com` accounts, the read-only, best-effort refresh queries `GET https://api.github.com/copilot_internal/user`. A paid plan's `premium_interactions` bucket is presented as **AI credits** used against its monthly allotment; enabled, reported overage is **Extra usage**. Free-plan Chat and Completions windows appear only when a finite allowance is reported. Org-managed seats can report a personal AI-credit count without a per-seat percentage; when billing access permits, `GET /user/orgs` and the organization billing usage summary add separate **Org credits** (the whole org's gross credit quantity) and **Org spend** (the whole org's billed net amount). Billing lookup failures do not remove personal credit data. No account email, token, or raw response reaches Protocol or the TUI.

OpenRouter always attempts `GET https://openrouter.ai/api/v1/credits` with its configured account key, even without management metadata. When permitted, **Credits** measures lifetime usage against purchased credits and **Balance** is remaining credit; a 401/403 on this optional call leaves balance absent while `/key` spend remains available. `/key` supplies measured Today, This Week, and This Month spend and a Key Limit only for capped keys. Its current-window used amount is the cap minus `limit_remaining`, not lifetime key usage.

Claude Code OAuth exposes Session, Weekly, model-scoped weekly, and Extra usage from Anthropic's usage endpoint; Codex OAuth or a configured app-server exposes Session, Weekly, Spark, reset credits, and Extra usage. A stored xAI Grok OAuth login exposes the shared weekly pool and pay-as-you-go cap; a stored OpenCode Go key exposes its account-wide Session, Weekly, and Monthly percentages; and a stored Z.ai or Z.ai Coding Plan key exposes Session, Weekly, and Web Searches. These provider-internal metrics are best effort. The Usage view separately shows **YCoding local** Today spend from retained, priced provider requests for available Claude, OpenAI/Codex, Grok, OpenCode Go, and OpenCode Zen providers. This provider-wide local amount is not attributed to a credential profile, does not read another application's session logs, and is not an account-wide provider charge; unpriced requests cannot create a dollar amount, while a recorded $0.00 remains a measured zero. Missing values stay unreported.

## Model selectors

A model selector may be a string:

```json
"openrouter/openai/gpt-5#high"
```

or an explicit object:

```json
{
  "providerID": "openrouter",
  "model": "openai/gpt-5",
  "variant": "high"
}
```

The variant is optional; omission uses the selected model's settings and is not a named variant. YCoding does not create `default` or `base` variants for omission. Every explicit variant ID must be offered by the selected model, or model resolution fails with `VariantUnavailableError`; source-offered IDs retain their names and settings. An offered `none` variant can select reasoning effort `none` on OpenAI models or disable thinking on DeepSeek. The TUI variant cycle includes an offered `none` variant.

Catalog reasoning variants reach the provider request in each provider's own format: DeepSeek variants send `thinking: { type: "enabled" | "disabled" }` and the requested `reasoning_effort`, which DeepSeek maps server-side; native OpenRouter variants send their `reasoning` object (`effort`, `enabled`, or `max_tokens`), merged with any configured OpenRouter reasoning options.

## Model fallbacks

`model_fallbacks` maps a `provider/model` key to an ordered list of at most three model selectors:

```jsonc
{
  "model_fallbacks": {
    "anthropic/claude-opus-5": ["openai/gpt-6-sol#high", "Work#anthropic/claude-opus-5"],
  },
}
```

- The key covers every variant and profile of that model. The model ID may contain `/`; `#` is not allowed in a key.
- Entries use the model selector forms above. An entry may name the same model with another variant or profile, but not the bare key itself; entries must be distinct.
- An entry runs on the profile it names, or on the provider default when it names none.
- Only the list of the Session's selected model is used; the lists of fallback models are ignored, so chains do not continue or cycle.
- The nearest configuration document that sets `model_fallbacks` supplies the whole map.
- Entries are resolved when used. An entry whose model, variant, or provider package is unavailable counts as a failed candidate, and the next entry is tried. An entry whose profile is missing or unavailable fails the Step without trying further entries.

A Step switches to the next untried entry only before observable output, and only when the model is unavailable, reports exhausted quota or no route, asks for a retry delay beyond 120 seconds, or still fails after its retries. See [model fallback](./runtime.md#model-fallback) for the full failure classes and Step behavior.

## Provider efficiency

The optional `efficiency` block controls provider-request amplification and prompt caching:

```jsonc
{
  "efficiency": {
    "title": "local",
    "helper_models": {
      "title": "openai/gpt-5-mini#low",
      "goal": "openai/gpt-5-mini#low",
      "compaction": {
        "main": "session",
        "subagent": "openai/gpt-5-mini#low",
      },
    },
    "prompt_cache": {
      "anthropic_ttl": "adaptive",
      "openai_mode": "auto",
      "openai_extended_retention": false,
    },
    "openai_responses_continuation": "auto",
    "openai_responses_state": "stored",
  },
}
```

| Field                                    | Values                         | Default    | Purpose                                                                                                          |
| ---------------------------------------- | ------------------------------ | ---------- | ---------------------------------------------------------------------------------------------------------------- |
| `title`                                  | `local`, `model`, `off`        | `local`    | Generate Session titles locally, with a model, or not at all.                                                    |
| `helper_models.title`                    | model selector, `session`      | `session`  | Model for model-generated Session titles.                                                                        |
| `helper_models.prediction`               | model selector, `session`      | `session`  | Model for next-message prediction; an explicit `agents.prediction.model` takes precedence.                       |
| `helper_models.prompt`                   | model selector, `session`      | `session`  | Model for `/prompt` drafts; an explicit `agents.prompt.model` takes precedence.                                  |
| `helper_models.goal`                     | model selector, `session`      | `session`  | Model for model-based goal synthesis.                                                                            |
| `helper_models.decision`                 | model selector, `session`      | `session`  | Model for hidden decision-agent judgments; an explicit `agents.decision.model` takes precedence.                 |
| `helper_models.compaction.main`          | model selector, `session`      | `session`  | Model for ContextManifest generation in main chats.                                                              |
| `helper_models.compaction.subagent`      | model selector, `session`      | `session`  | Model for ContextManifest generation in child Sessions.                                                          |
| `prompt_cache.anthropic_ttl`             | `adaptive`, `5m`, `1h`         | `adaptive` | Choose Anthropic-compatible cache lifetime behavior.                                                             |
| `prompt_cache.openai_mode`               | `auto`, `implicit`, `explicit` | `auto`     | Select OpenAI prompt-cache behavior according to model and route capabilities.                                   |
| `prompt_cache.openai_extended_retention` | boolean                        | `false`    | Request `24h` cache retention for supported pre-GPT-5.6 OpenAI models.                       |
| `prompt_cache.family_scope`              | `session`, `family-experiment` | `session`  | Select default Session-local keys or the capability-gated family experiment.                                     |
| `openai_responses_continuation`          | `auto`, `on`, `off`            | `auto`     | Reuse compatible durable direct OpenAI Responses state when state mode is `stored` and effective storage allows. |
| `openai_responses_state`                 | `stored`, `stateless`          | `stored`   | Select provider-stored response-ID continuation or stateless opaque replay for direct OpenAI Responses.          |

`prompt_cache.anthropic_ttl: "adaptive"` gives root Session steps the one-hour bucket from their first request. Child Sessions and title, goal, and compaction requests get the five-minute bucket. A request source never changes its TTL, because changing it misses every cache entry written earlier. Models without published extended-TTL support always use five minutes.

`prompt_cache.family_scope: "family-experiment"` applies only to direct public OpenAI HTTP Responses requests with GPT-5.6-or-later generated breakpoints, a valid admitted shared-context snapshot and verified account identity. Compatible requests within the stored root family can share the experimental key; account, model, variant, effective options, permissions, tools, system, Location, connection or snapshot differences partition it. `openai_mode: "implicit"`, Codex, WebSockets, OpenRouter and other routes keep Session-local keys. The setting changes neither provider retention nor continuation ownership. It makes no live cache-hit or savings guarantee; see [provider efficiency](./provider-efficiency.md#selected-context-and-compatible-family-experiments).

## Image analysis fallback

Text-only models cannot natively receive `image/*` media. When `image_analyzer` is configured, YCoding replaces provider images with a deterministic text description so any agent gets consistent understanding. Provider images are managed user attachments and inline `data:` PNG, JPEG, GIF, or WebP images in completed local tool results. A tool-result image's description replaces that image in place inside the same tool result, so the tool call ID and the tool's text are unchanged. Durable Session history keeps the original image. Provider-executed tool results are sent unchanged, and YCoding never fetches a tool-result URI to analyze it.

Multimodal models (those whose `capabilities.input` contains `image/*` or `vision`) bypass the fallback and receive media natively.

Configuration:

```jsonc
{
  // Preferred selector string ([profile#]provider/model[#variant])
  "image_analyzer": {
    "enabled": true,
    "model": "anthropic/claude-sonnet-4",
    "prompt": "Custom prompt (optional)",
    "max_images": 4,
    "max_bytes": 5242880,
  },
  // Legacy separate fields also accepted:
  // "image_analyzer": { "enabled": true, "provider": "anthropic", "model": "claude-sonnet-4", "variant": "high" }
}
```

| Field                 | Type                  | Default                                               | Purpose                                                                                                                         |
| --------------------- | --------------------- | ----------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `enabled`             | boolean               | `true` when `model` is resolvable, otherwise disabled | Enable/disable fallback. `false` forces passthrough to managed-attachment metadata.                                             |
| `model`               | model selector string | unset                                                 | Vision model used to analyze images (e.g. `"anthropic/claude-sonnet-4"` or `"openai/gpt-4o"`). Required when `enabled` is true. |
| `provider`            | string                | unset                                                 | Legacy alternative to `model` selector when `model` is a plain id without `/`.                                                  |
| `variant`             | string                | unset                                                 | Variant id when using `provider`/`model` separate fields. Ignored if `model` already contains `#variant`.                       |
| `prompt` / `template` | string                | standard pattern                                      | Custom prompt that replaces the built-in comprehensive pattern. `template` is an alias for `prompt`.                            |
| `max_images`          | positive integer      | unset                                                 | Maximum images analyzed per request; excess images become failure notes.                                                        |
| `max_bytes`           | positive integer      | unset                                                 | Maximum bytes per image; oversized images become failure notes.                                                                 |

Standard pattern prompt (used when `prompt` is omitted) is deterministic across agents and instructs the vision model to emit ONLY valid TOON matching the structured schema. The standard prompt is embedded from `apps/core/src/tools/builtin/image-analyzer.json` by `apps/core/src/session/image_analyzer.rs` (schema version `1`). It preserves the 7 comprehensive sections as structured fields but in token-efficient tabular form per Chad Vision TOON 4.1 (2-space indent, explicit `[N]` and `{fields}`, tabular for uniform arrays, list-form for non-uniform):

- `version`, `image{name,mime,digest,bytes,description?}`, `scene{overview}`, `objects[N]{type,count,description}`, `text_ocr[N]{content,location}`, `layout{arrangement,spatial,composition}`, `colors{palette[],style,mood}`, `details[]`, `confidence{level,uncertainties[]}`

Prompt embeds the TOON header template as a concrete ` ```toon` example and instructs: “Output ONLY valid TOON matching schema below, 2-space indent, explicit `[N]` and `{fields}`, no JSON, no markdown wrapper except optional ` ```toon` block, tabular for uniform arrays, list-form for non-uniform”. Example header: `objects[2]{type,count,description}:` followed by CSV rows. Token-efficient vs prior free-text 7-heading prose; agent extracts the ` ```toon` block verbatim without re-parsing prose. Measured/visible vs inferred separation via `confidence.uncertainties` aligns with Chad Vision practices.

Fallback replaces each `media` part with a single text block preserving TOON verbatim:

````
[Image Analysis: <filename> (<mime>) via <provider/model>]

```toon
version: "1"
image:
  name: photo.png
  ...
scene:
  overview: ...
objects[2]{type,count,description}:
  cat,1,...
...
```

Original description: ... (if present)
SHA-256: ...
Bytes: ...

````

TOON is validated via `@toon-format/toon` decode when available (`stripToonFences` + `isValidToon`), with metadata (SHA-256, Bytes) kept outside the block for efficient extraction.

Graceful degradation: if the configured vision model is unavailable, the provider is not configured, the request fails, or thresholds are exceeded, the image is not dropped. A failure note with the same header prefix and preserved SHA-256/bytes/description is inserted instead of media, so the agent still sees that an image was present.

Caching and TeamView: the vision analysis is a separate provider request and does not change the stable system/tool prompt-cache prefix of the main request. Each successful description is reused per image content digest, vision model, and effective prompt for the life of the runtime process, so later steps replay byte-identical user messages and make no further vision request for that image. Failed analyses are retried on a later step, and a runtime restart analyzes each image once more. TeamView remains a durable chronological Synthetic user-authority observation; tool semantics are unchanged.

`prompt_cache.openai_mode: "auto"` uses hybrid caching for direct OpenAI Responses requests on GPT-5.6 and later. Requests without a plugin-owned volatile suffix send request-wide implicit mode, keep OpenAI's managed implicit breakpoint, and reserve that breakpoint one of OpenAI's latest 50 read candidates. A request ending in plugin-owned volatile context instead compiles with request-wide explicit mode, keeps that suffix unmarked, and uses all 50 candidates for stable explicit boundaries. In ordinary implicit mode YCoding emits at most 49 explicit `input_text` candidates: one combined system-text marker when system text exists, then eligible non-volatile user and local tool-result text boundaries. `"explicit"` disables the managed breakpoint and uses at most 50 explicit candidates. OpenAI can write the latest three explicit candidates plus the managed breakpoint in implicit mode, or the latest four explicit candidates in explicit mode. Assistant replay remains unmarked `output_text`; marked local tool results use `input_text` inside `function_call_output.output` while structured media remains unchanged. Tool definitions, tool calls, provider-executed tool results, and plugin-owned volatile messages receive no generated marker. Older public OpenAI models remain implicit. ChatGPT Codex requests are key-only for every model: YCoding emits none of `prompt_cache_breakpoint`, `prompt_cache_options`, or `prompt_cache_retention`, and uses the Session-scoped prompt-cache key for `session-id`, `thread-id`, and `x-client-request-id`; the explicitly selected WebSocket route also uses it for process-local socket affinity. Default provider keys derive from the Session ID and baseline namespace; the explicit `family_scope` experiment changes only eligible public OpenAI HTTP keys. Request-shape tests do not verify live Codex cache reuse, which remains provider-controlled without a hit-rate guarantee. OpenAI-compatible gateways and unsupported model families omit GPT-5.6-only fields. `"implicit"` disables YCoding's generated explicit markers.

Direct OpenAI GPT-5.6 Responses requests automatically request `reasoning.context: "all_turns"` and enable server-side compaction at `200000` rendered tokens. In `stateless` mode, encrypted compaction items are retained outside public Session messages and replayed only for the same provider model. In `stored` mode, compatible requests may instead continue with `previous_response_id`. Direct OpenAI is Responses-only; configured third-party OpenAI-compatible Chat remains a separate route family. ChatGPT OAuth uses Codex HTTP/SSE by default. Set `providers.openai.settings.transport` to `"websocket"` to select the distinct Codex WebSocket route; `"http"` or omission selects HTTP/SSE, and neither route falls back to the other.

The native OpenAI and ChatGPT/Codex routes do not consume `chunkTimeout`, `headerTimeout`, or `timeout` from `providers.openai.settings`. `chunkTimeout` and `timeout` are AI-SDK adapter controls for providers resolved through an AI-SDK package, while `headerTimeout` currently has no runtime consumer. These fields do not prevent an established Codex SSE socket from being reset; native Codex recovery uses the bounded transport retry policy documented in [`runtime.md`](./runtime.md).

ChatGPT OAuth authorization uses the `Codex Desktop` originator. Authenticated model, catalog, quota, account connector, native Library and Dots requests share `originator: Codex Desktop` and `User-Agent: Codex Desktop/26.1013.31256 (<platform>; <architecture>)`. Local Codex app-server quota initialization uses the same name and version. Direct OpenAI API-key requests retain their own identity. Signed file-transfer destinations receive only the transfer headers required by their signature, never the account bearer or account identity.

Daybreak is OpenAI's Trusted Access for Cyber program with two access levels, `daybreak_blue` and `daybreak_red`, selected per Session as `session.daybreak`; an absent value is off and requests keep standard safeguards. ChatGPT connections discover Daybreak availability from the authenticated Codex model catalog at startup and when the active connection changes. Catalog requests use Codex catalog client version `0.163.0-alpha.10.2`, independently of the YCoding release version. Each ordinary model entry advertising `daybreak_blue` or `daybreak_red` in `available_access_programs.cyber` carries an advertised `daybreak` list containing exactly those programs. Discovery runs in the background with a three-second timeout; missing, unknown, invalid, or unavailable metadata never blocks ordinary model use. Changing the connection clears the previous account's discovery, and late responses cannot restore it.

Use `/daybreak blue`, `/daybreak red`, or `/daybreak off`, or the Daybreak command in the landing or Session command palette. Without an argument, `/daybreak` cycles off → blue → red → off, offering only programs the selected model profile advertises. An explicit named profile uses its own advertised programs, including an empty list; it does not inherit model-wide programs. The provider default uses the model-wide advertisement. The model picker lists ordinary models, not separate Daybreak entries. A landing selection updates the header immediately without creating a Session; it is saved durably as `session.daybreak.set` after Session creation and before the first prompt or explicit goal starts. A Session toggle saves the selection immediately. If saving fails, the prompt or goal does not start. The header shows `Daybreak Blue` or `Daybreak Red` beside the current model name; an unsupported model, profile, or provider shows the saved selection as `(inactive)`. Switching back to a supported model or profile restores the selected mode; `/daybreak off` clears it and removes the indicator.

Requests carry `access_programs: { cyber: <program> }` only when the provider is `openai`, the credential is ChatGPT OAuth, the resolved route is a Codex HTTP or WebSocket backend route, and the active model advertises the selected program. Unsupported models, API-key credentials, custom providers, GPT through OpenRouter, Anthropic, and DeepSeek omit the field while retaining the stored Session selection. Discovery is not entitlement: missing metadata does not establish an authorization denial, and neither plan names nor a ChatGPT UI toggle grant inference access. OpenAI still enforces authorization. Daybreak does not change YCoding permissions, guardrails, or autonomy.

The Core `websearch` tool is provider-independent local search backed by Exa or Parallel. It is distinct from `OpenAI.webSearch(...)`, which adds OpenAI-hosted `web_search` to a direct Responses request and executes at OpenAI.

When `openai_extended_retention` is true, supported pre-GPT-5.6 direct OpenAI requests use `prompt_cache_retention: "24h"`. GPT-5.6-and-later `auto` and `explicit` requests use `prompt_cache_options.ttl: "30m"`; `30m` is that model family's only supported minimum reuse lifetime, not a hard expiry, and OpenAI applies a separate 24-hour maximum. The setting remains false by default because pre-GPT-5.6 extended provider retention may have different privacy and eligibility properties.

`openai_responses_continuation` never changes `openai_responses_state`. The default `stored` state sends `store: true` on direct OpenAI Responses requests; choose `stateless` to send `store: false` and disable response-ID continuation. Enabling extended cache retention or stored Responses state may change provider data-retention behavior; make that choice explicitly.

The default `local` title mode makes no provider request. Set `title` to `model` for model-generated titles; `title: "off"` leaves the initial generated Session title unchanged. Explicit `/goal <text>` calculation always uses a model, while resuming a retained goal does not recalculate it.

### Next-message prediction

| Key                                        | Type                        | Default   | Contract                                                                                                                                                                                        |
| ------------------------------------------ | --------------------------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `efficiency.helper_models.prediction`      | model selector or `session` | `session` | Resolve like the title helper: explicit `agents.prediction.model` wins, otherwise use this selection or the Session/default model.                                                              |
| TUI `keybinds["prompt.prediction.accept"]` | key binding                 | `right`   | Tab or this configurable shortcut fills only while the prompt is empty and a matching ghost suggestion is shown; never sends. Tab and the configured shortcut retain normal behavior otherwise. |

Predictions run only when requested with `/suggest [hint]` in the TUI or web composer; no configuration key enables or disables them. The command opens a dialog with **Project memory (this repository)** and **Global memory (shared knowledge)**, both unselected by default. The hidden primary `prediction` agent has its own prediction system prompt and no tools. Override its prompt with `agents.prediction.system` if needed. The helper receives the latest user and assistant text, bounded to 2,000 and 4,000 characters, and the optional hint, bounded to 2,000 characters. Each selected memory scope adds at most three search hits with snippets of at most 600 characters when the selected agent's effective `memory_read` is `allow` or `ask`; `deny` skips that scope, and memory failures degrade to conversation-only prediction. Accepted output is a single line of 2–40 words and at most 400 characters. Prediction requests use ordinary provider pricing, usage, and privacy policies, including accounting for partial usage before cancellation. Input admission or agent, model, or profile selection cancels in-flight prediction. The TUI and web dismiss on typing, Escape, or new Session activity and reject late suggestions for the dismissed assistant source. TUI acceptance uses Tab or its configurable shortcut, defaulting to Right; web acceptance uses Tab, Right, or **Use suggestion**. Tab retains normal behavior when no suggestion is shown. Neither acceptance path sends or replaces a nonempty draft.

```json
{
  "efficiency": { "helper_models": { "prediction": "session" } }
}
```

### Prompt generation

| Key                               | Type                        | Default   | Contract                                                                                                                       |
| --------------------------------- | --------------------------- | --------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `efficiency.helper_models.prompt` | model selector or `session` | `session` | Resolve like the title helper: explicit `agents.prompt.model` wins, otherwise use this selection or the Session/default model. |

Prompt drafts run only when requested with `/prompt <intent>` in the TUI or web composer; no configuration key enables or disables them. The hidden primary `prompt` agent has its own prompt-drafting system prompt and no tools; override it with `agents.prompt.system` if needed. The helper receives the mode (`start`, `steer`, `queue`, or `goal`), the trimmed intent of at most 4,000 characters, the latest user text and assistant text parts bounded to 2,000 and 4,000 characters when present, and at most three snippets of at most 600 characters from each selected memory scope whose selected agent's effective `memory_read` is `allow` or `ask`; `deny` skips that scope, and memory failures degrade to drafting without snippets. Accepted output is at most 8,000 characters and may span lines. Prompt requests use ordinary provider pricing, usage, and privacy policies and are accounted under source `prompt`, including partial usage before cancellation. A newer request for the same Session, or moving, deleting, or archiving the Session, cancels an in-flight request; input admission and execution do not.

```json
{
  "efficiency": { "helper_models": { "prompt": "session" } }
}
```

### Goal helper selection

Configure the goal pre-prompt with `agents.goal.system`. This helper synthesizes objectives and generates context-aware synthetic steers for activation, resume, and continuation. Select its model with `agents.goal.model` or `efficiency.helper_models.goal`; leave both unset to use the current Session model. For example:

```jsonc
{
  "agents": {
    "goal": {
      "system": "Derive one concise, verifiable objective from the user's explicit request and conversation. Return only the objective.",
    },
  },
  "efficiency": {
    "helper_models": { "goal": "session" },
  },
}
```

An unavailable configured model, failed provider request, or empty calculation leaves the prior goal unchanged. The runtime does not fall back to raw input or another model on that failure. The user replaces objectives explicitly; ordinary chat and agent goal-tool calls cannot rewrite them.

For titles, goals, and decision judgments, an explicit model on the matching hidden agent takes precedence over `efficiency.helper_models.<role>`; a missing value or `session` uses the current Session model. Local selective-compaction manifests resolve `helper_models.compaction.main` for main chats and `.subagent` for child Sessions before creating the helper child. An explicit configured compaction model takes precedence over the agent-pinned model; a missing value or `session` retains the existing `agent model`, then owner-Session-model precedence. A subagent owner's `session` value means that subagent's own model. An explicitly selected helper model without a profile uses that provider's default profile, even when the helper owner selected another profile; inheriting the whole Session model retains its profile. Local jobs reuse a deterministic taskless child Session with the hidden primary `compaction` agent, the selected model, and provider/cache identity isolated from the owner. On a ChatGPT/Codex Responses route, remote compaction uses the owner Session's model regardless of the helper selection; if remote compaction fails, the same job uses the configured local helper. Direct OpenAI and eligible Copilot Responses can compact inline on their Session model without calling a helper. This changes no configuration shape.

## Permissions

Permissions are evaluated in order. Each rule has:

```json
{
  "action": "read",
  "resource": "src/**",
  "effect": "allow"
}
```

`effect` is `allow`, `deny`, or `ask`.

Interactive and deferred permission approval for the Session remember the exact canonical action and the displayed resource patterns. Matching later requests in that Session proceed without another permission prompt; other actions, resources and Sessions remain subject to their own rules. These approvals survive TUI reconnects and Location runtime recreation within the same backend, and are cleared when the Session is deleted or the backend restarts. Existing explicitly saved Project permissions retain their stored scope. Explicit denies, ceilings and human-only requests take precedence.

Automatic handling uses durable `{ mode: "normal", permissions, guardrails, answers, goal?, defer? }`. Each category is independent: `manual` waits for a typed decision without a helper call; `auto` applies deterministic rules only; `yolo` removes every blocker in that category. Permissions YOLO immediately allows ask, explicit-decision, deny and ceiling requests with `via: yolo` and `reply: once`, while preserving Project coordinator separation. Guardrails YOLO reserves the action and emits an allow decision immediately, including hard, catastrophic, destructive, custom deny/review, invalid configuration, disabled guardrail configuration and prior rejections; no evaluator or human review can stop it. Answers YOLO settles option, multi-select, free-text, open, explicit-decision, Form and child questions with valid evaluator output or a deterministic valid fallback. Physical external OAuth redirects remain external when no synthetic answer is valid.

Effective permissions use `yolo` over `auto` over `manual` across managed-task ancestors, preferring the local Session on ties. Guardrails use the root family choice. Answers use local or inherited `yolo` before local `auto`; an ancestor’s `auto` answers do not propagate. `inherited` identifies the supplying Session. A local Manual setting cannot cancel inherited YOLO authority.

The TUI, Desktop, and Web require explicit in-dialog risk acceptance before enabling a new YOLO category. The warning states that YOLO disables all blockers in that category, including hard, catastrophic, and destructive guardrails, permission blocks, and all questions, free-text questions, and open questions, to push progression aggressively; the user assumes full responsibility for every resulting action. `Accept risk & enable YOLO` saves the selection; Cancel or Escape saves nothing. Manual and Auto apply directly. An unchanged YOLO category needs no new warning.

Stored legacy `sleep` presence markers normalize to `defer: {}` on read; subsequent writes contain only `defer`. Historical immutable review events with reason `sleep_entry` remain decodable; new events use `defer_entry`. Stored obsolete review fields are ignored. Malformed autonomy state reads as Manual categories.

For noninteractive runs, `ycoding run --permissions <mode>`, `--guardrails <mode>`, and `--answers <mode>` (each `manual`, `yolo`, or `auto`) set the corresponding durable Session categories before admitting the prompt; each is independent, and omitting one preserves an adopted Session's stored value. A failed autonomy update prevents prompt admission.

The noninteractive client does not approve requests locally: any remaining permission, question, form, or human guardrail blocker is rejected or cancelled and the run exits unsuccessfully. Runtime graded review delegation and sleep handling operate independently of this client.

Home-directory expansion applies to path resources for `external_directory`, `read`, and `edit`. It does not rewrite shell command text.

System temporary directories are exempt from ordinary outside-repository review and the `external_directory` ask: the runtime's temporary directory (`TMPDIR` when set), `/tmp`, `/private/tmp`, `/var/tmp`, `/private/var/tmp`, `/var/folders`, and `/private/var/folders`. Resolve targets and roots through symlinks before checking containment, including existing ancestors of new files. `/tmp` and `/private/tmp` identify the same directory where the system aliases them. Prefix lookalikes, `..` escapes, and symlinks resolving outside these roots receive no temp exemption. Explicit permission denies and Session ceilings still apply, including across directory aliases. This exemption grants only path scope: other tool permissions, mandatory human decisions, custom guardrails, destructive-action rules, and hard reviews remain in force. Project, ancestor, and home deletion protections also apply when those directories are inside temp.

The `worktree` permission controls listing and creating managed Git worktrees; its built-in default is `allow`, and the read-only BTW advisor asks. Creation also passes through the Session `file_mutation` guardrail. Managed worktrees are stored at `<data>/worktrees/<repo-key>/<name>`, where `repo-key` is `repo_` plus the SHA-256 of the canonical Git common directory, and branch names match directory names. Every checkout listed for the same Git repository (the main checkout and its linked worktrees) is treated as internal for `external_directory`. Built-in agents also allow `external_directory` for `<data>/*`, so the data directory and every descendant, including every managed worktree and another repository's, is reachable without an outside-directory prompt, and the Session guardrail exempts it as a data-directory descendant. Explicit permission denies and Session ceilings still apply to this default. Other outside paths remain external unless covered by the temporary-directory exemption above. Checkout trust comparisons use strict native filesystem resolution for Windows short-name aliases and require both checkout containment and matching canonical Git common directories. Canonicalization failures do not grant checkout trust.

The `interaction` tool asks `interaction` for every operation on a grant, adds `computer` for a macOS window or `browser_read` for a Chrome target, `browser_interact` or `browser_navigate` for actions, and `browser_script` for Script and Code mode runs. Resources are the granted origin and pathname, or the macOS bundle ID. Built-in agents ask for `browser_script` by default; the other interaction actions follow the agent's general rules. Each `browser_script` request carries the run mode, the SHA-256 digest of the source and a single-line source preview of at most 200 characters in its metadata, and the TUI, Web and Desktop permission prompts show the mode, the preview and the first 12 characters of the digest. An explicit `browser_script` rule, a remembered approval or an autonomy mode settles it like any other `ask` action.

`glob` and `grep` search roots must resolve inside the active Location, including through symlinks. `grep` also accepts an absolute file path directly inside YCoding's managed tool-output directory. A direct file search checks `read` permission before scanning; a directory search checks `read` for each matched file before returning any results. A denied match rejects the search result. `webfetch` checks its `webfetch` URL permission before every HTTP redirect destination, refusing an unapproved destination and limiting chains to ten redirects.

Example:

```jsonc
{
  "permissions": [
    { "action": "read", "resource": "**", "effect": "allow" },
    { "action": "edit", "resource": "src/**", "effect": "ask" },
    { "action": "external_directory", "resource": "~/secrets/**", "effect": "deny" },
  ],
}
```

## Agents

Agents can be defined inline under `agents` or as Markdown resources. See [`repository-resources.md`](./repository-resources.md#agents).

Inline shape:

```jsonc
{
  "default_agent": "god",
  "agents": {
    "reviewer": {
      "description": "Review changes without editing files",
      "mode": "subagent",
      "model": "openrouter/anthropic/claude-sonnet-4",
      "color": "info",
      "steps": 20,
      "permissions": [{ "action": "edit", "resource": "**", "effect": "deny" }],
    },
  },
}
```

When `default_agent` is omitted, YCoding selects the maintained `god` primary agent. Agent listings place the effective default first, so a new TUI session starts with `god` while an explicit `default_agent` remains authoritative. The selectable built-in primaries are `GSD`, `architech`, `god`, and `yangi`; maintained subagents are `occam`, `omoikane`, `wittgenstein`, and `zeus`. Primaries orchestrate implementation through their own bounded subagents. `GSD` (Get shit done) emphasizes the shortest safe delivery path, early independent lanes and verified integration; coupled changes stay under one execution owner. Focused regressions and required affected checks remain mandatory. The visible `btw` advisor and hidden `compaction`, `title`, `goal`, `decision`, and `summary` helpers remain registered. `decision` is a hidden primary helper with all tools denied. `compaction` remains `mode: primary`; its internal taskless child Session does not create a managed subagent task. `build`, `plan`, `explore`, `general`, `analyze`, and `brainstorm` are not built-ins.

Web Session collections and Project root choices exclude child Sessions and compaction helpers identified by the `compaction` agent or the reserved `ses_compaction_` ID prefix, not by their titles. Direct Session reads preserve child metadata, side chats and parent navigation.

Agent fields:

- `model`;
- `request.headers` and `request.body`;
- `system`;
- `description`;
- `mode`: `subagent`, `primary`, or `all`;
- `hidden`;
- `color`: six-digit hex or `primary`, `secondary`, `accent`, `success`, `warning`, `error`, `info`;
- `steps`;
- `disabled`;
- `permissions`.

## Commands

Commands may be inline or Markdown resources. See [`repository-resources.md`](./repository-resources.md#commands).

```jsonc
{
  "commands": {
    "review": {
      "template": "Review the current diff and report concrete defects.",
      "description": "Review the current change",
      "agent": "reviewer",
      "model": "openrouter/anthropic/claude-sonnet-4",
      "subtask": true,
    },
  },
}
```

## Skills and ambient instructions

`skills` accepts local directories, `~/` paths, relative paths, and HTTP(S) URLs.

```jsonc
{
  "skills": ["./team-skills", "~/shared/skills", "https://example.com/skills/archive"],
  "instruction_max_bytes": 102400,
}
```

Ambient instructions currently come from:

- `AGENTS.md` in the global YCoding config directory;
- `AGENTS.md` discovered from the project root toward the current directory, plus nested `AGENTS.md` files injected after a `read` below the current directory;
- MCP server instructions;
- activated skills;
- explicit durable session instruction injection.

The top-level `instructions` field is Schema-accepted but not connected to current instruction discovery. [`capabilities.instructions`](#capability-toggles) turns off global or project `AGENTS.md` files or excludes individual files.

## References

Reference names cannot contain `/`, whitespace, a backtick, or a comma.

A string beginning with `.`, `/`, or `~` is a local path. Other strings are treated as Git repository references.

```jsonc
{
  "references": {
    "service": "../service",
    "platform": {
      "repository": "https://github.com/example/platform.git",
      "branch": "main",
      "description": "Platform contracts",
      "hidden": false,
    },
    "runbooks": {
      "path": "~/runbooks",
      "description": "Private operational runbooks",
    },
  },
}
```

Relative local paths resolve from the containing configuration file.

## Plugins and hooks

The native-only [meeting runtime](./meeting-intelligence.md#configuration) configures speech, processing, analysis, knowledge bindings and retention through runtime plugin `options`. Its TUI entrypoint belongs in global `cli.json` `plugins`; there is no top-level `meeting` configuration key. In the native Bun-built executable, `ycoding meeting [directory] [--no-open]` loads the bundled runtime plugin without a `plugins` entry; it uses the meeting data directory's saved `settings.json`, or the documented defaults. `ycoding serve --meeting` starts a server with that plugin. Plugin loading never downloads weights or starts recording.

Plugins are applied in order.

```jsonc
{
  "plugins": [
    "ycoding.some-built-in",
    { "package": "@example/ycoding-plugin", "options": { "strict": true } },
    "./.ycoding/plugins/local.ts",
    "-ycoding.unwanted-plugin",
  ],
}
```

Rules:

- a string adds a built-in ID, package, or file;
- `{ package, options }` adds a plugin with options;
- relative files resolve from the containing config file;
- a leading `-` disables/removes a matching plugin ID;
- `*` and `<prefix>.*` selectors are supported;
- local `.ycoding/plugin/*.ts|js` and `.ycoding/plugins/*.ts|js` files are auto-discovered.

Hooks are registered by plugins. There is no top-level `hooks` configuration key. Current hook domains are AI SDK, Session, and Tool.

## MCP

MCP configuration is nested under `mcp.servers`.

MCP server definitions are read when a Location's services boot. Changes to `mcp.servers` take effect after the server restarts or the Location is evicted and initialized again.

```jsonc
{
  "mcp": {
    "timeout": {
      "startup": 15000,
      "catalog": 10000,
      "execution": 120000,
    },
    "servers": {
      "local-tools": {
        "type": "local",
        "command": ["bun", "run", "./tools/mcp.ts"],
        "cwd": ".",
        "environment": { "MODE": "local" },
        "codemode": true,
      },
      "remote-tools": {
        "type": "remote",
        "url": "https://mcp.example.com",
        "headers": { "Authorization": "Bearer {env:MCP_TOKEN}" },
        "oauth": false,
        "codemode": true,
      },
    },
  },
}
```

Local server fields:

- `command`: required string array;
- `cwd`: optional, relative to the workspace; the resolved working directory (the Location directory when unset) must exist and be a directory, otherwise the server fails with `Working directory does not exist: <path>` or `Working directory is not a directory: <path>` without starting a process;
- `environment`;
- `disabled`;
- `codemode`;
- `timeout`.

Remote server fields:

- `url`;
- `headers`;
- `oauth`: object or `false`;
- `disabled`;
- `codemode`;
- `timeout`.

OAuth fields are `client_id`, `client_secret`, `scope`, `callback_port`, and `redirect_uri`.

MCP `codemode: false` provides direct tool definitions as well as Code Mode calls. Tool permissions and capability filters apply to both; disabling `execute` disables Code Mode while leaving independently advertised direct tools available. Plugin registrations can likewise set `codemode: false` for direct access. Downstream agent routes that receive tools through the private `ycoding` MCP server also get individual definitions for eligible Code Mode tools, even when the source uses `codemode: true`. There is no extra permission grant, and inference API routes retain their configured tool exposure.

YCoding negotiates the MCP protocol revision with local stdio and remote Streamable HTTP servers alike. It first sends `server/discover` offering revision `2026-07-28`. A server that supports that revision connects on it: no `initialize` handshake runs, every request carries the `io.modelcontextprotocol/protocolVersion`, client-information, and client-capabilities `_meta` envelope, and Streamable HTTP requests also carry the `MCP-Protocol-Version`, `Mcp-Method`, and `Mcp-Name` headers. An unsupported-protocol-version error (`-32022`) that lists a revision of `2026-07-28` or later fails the connection, because the server is a 2026-era server without a revision YCoding supports. Any other answer falls back to the `initialize` handshake offering `2025-11-25`; the server may answer with `2025-06-18`, `2025-03-26`, `2024-11-05`, or `2024-10-07`. A local server receives the probe in the process YCoding starts for the connection. When that process answers with an error, the `initialize` handshake runs in the same process. When it exits or does not answer within 5 seconds, or within the startup timeout if that is shorter, YCoding stops it and starts the command once more for the `initialize` handshake, which has its own startup timeout. A remote server that answers the probe with HTTP 5xx or an unusable reply, or does not answer within the startup timeout, fails to connect; HTTP 401 runs the OAuth handling below. For the life of the YCoding process, a server configuration that connected on a 2025-era revision connects again with `initialize` and no probe; a connection failure discards that knowledge, so the next connection probes again. A `2026-07-28` server receives `server/discover` on every connection because its answer supplies the server's capabilities.

On `2026-07-28` connections, a server asks for input by returning `input_required` from a tool call, prompt, or resource read; YCoding answers form and URL elicitations through the same forms it uses for 2025-era `elicitation/create` requests and retries the call. A URL elicitation completes when the form is answered, because `2026-07-28` has no elicitation-complete notification. Tool, prompt, and resource list changes arrive on a `subscriptions/listen` stream that YCoding opens once per connection when the server advertises `listChanged`; changes made after the server ends that stream are not received until the server reconnects. YCoding does not request server log notifications on `2026-07-28` connections. When a 2025-era Streamable HTTP server answers a request in an existing session with HTTP 404, YCoding runs `initialize` once for the expired session and retries the request, unless the request was cancelled or timed out meanwhile; if that `initialize` fails, the connection closes. A tool whose `outputSchema` cannot be compiled is called without output validation; the other tools of that server keep theirs.

A remote server's OAuth credentials are stored as profiles of its integration, keyed by server name and URL, and every Location and process sharing the data directory uses them. Each connection uses the integration's active profile and reads the stored credential on every request, so a token refreshed or rotated by one connection is used by all of them. When the server rejects the access token, the connection refreshes it with the stored refresh token and retries the request. It keeps the stored refresh token when the token response omits one and stores the rotated token when one is returned. Within one process, a refresh token is exchanged once. Concurrent identical refresh requests share that exchange. When the exchange returns a rotated refresh token, later requests presenting the exchanged token reuse its result until a request presents the rotated token. When a refresh is rejected after the stored token has already been replaced, the connection retries with the replacement. When the token still stored is rejected, the connection removes that profile and reports `needs_auth`. Access tokens are refreshed only after the server rejects them, not ahead of their expiry. Simultaneous refreshes of one single-use refresh token from different processes are not coordinated. Stored tokens and dynamically registered client information record the issuer of the authorization server that produced them, and a credential recorded for a different authorization server is not presented; a credential stored without an issuer is treated as issued by the authorization server discovered when it is used and records that issuer the next time its tokens are saved. The interactive login checks the callback's `state` and then validates its `iss` parameter against the authorization server's metadata before redeeming the code or showing an error the callback reports, and dynamic client registration declares `application_type` `native` for loopback or custom-scheme redirect URIs and `web` otherwise.

Failed token exchanges, including failures while reading the response body, are removed from the shared exchange cache. Later requests can try the exchange again; transport and body-read failures do not invalidate credentials.

A mid-session rejection of the latest refresh token fails the current tool call with an authentication requirement and withdraws the server's tools. Further tool calls fail without contacting the server until the connection is authenticated; no other stored profile is used to retry the failed call.

A successful tool-catalog read replaces the output-schema validator engine. The refreshed schema applies even when its `$id` is unchanged; calls already in flight keep the validator captured before the refresh.

Default MCP timeouts are:

| Phase                                                       | Default    |
| ----------------------------------------------------------- | ---------- |
| Transport startup, protocol negotiation, and initialization | 30 seconds |
| Catalog discovery such as `tools/list` and `prompts/list`   | 30 seconds |
| Tool and prompt execution                                   | 12 hours   |

Override a phase globally under `mcp.timeout` or per server under that server's `timeout`. Package-manager launchers such as `npx -y ...` may need a larger startup or catalog timeout on first use.

The TUI displays configured MCP servers in `/mcps`, the status dialog, the sidebar, and the Home/Session footer. Footer counts use `connected/configured` form so failed or pending servers remain visible.

Initial MCP failures and authentication requirements are shown in MCP and Status rather than corner toasts, including the first transition from `pending` to either state. Once a server has settled, a later transition into `failed` or `needs_auth` produces a toast; repeated reads of the same state do not repeat the alert. Selecting an MCP entry in Status opens the MCP dialog for details and connection actions.

An MCP server that declares both the Resources capability and the `io.modelcontextprotocol/skills` extension can publish MCP skills. YCoding lists only validated entry metadata—server label, `SKILL.md` URI, frontmatter, and declared manifest—during catalog discovery; it does not retrieve `SKILL.md` or supporting-file bytes while connecting or listing. The extension is unavailable when either declaration is absent. Loading a selected skill retrieves its declared entry and content only after approval; see [repository resources](./repository-resources.md#mcp-resources-and-prompts) for the content and activation rules.

Status meanings:

| Status                      | Meaning                                                                                                    |
| --------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `pending`                   | The transport is starting or the initial tool catalog is still loading.                                    |
| `connected`                 | Initialization and initial `tools/list` completed successfully.                                            |
| `disabled`                  | Disabled by configuration or disconnected for the current runtime.                                         |
| `needs_auth`                | The remote server requires its registered OAuth flow.                                                      |
| `needs_client_registration` | OAuth requires an explicit client registration.                                                            |
| `failed`                    | Startup, initialization, or initial tool discovery failed. Open the MCP dialog to inspect the exact error. |

Each failed or authorization-blocked connection logs an `mcp connect failed` warning with the server name, the Location `directory`, the resolved `cwd` for local servers, and the status.

YCoding reads the `ycoding` configuration namespace only. Copy required MCP definitions explicitly into the current configuration format.

## Providers and models

The Rust TUI's **Connect a service** menu lists **OpenAI** (`openai`), **Anthropic** (`anthropic`), **OpenRouter** (`openrouter`), **Antigravity**, and **Custom OpenAI-compatible Endpoint**. Configure a custom endpoint with its own provider ID, an OpenAI-compatible package,
and an explicit `settings.baseURL`. Desktop and Web can connect profiles for endpoints already
configured on the machine; add a new endpoint in the machine’s configuration or terminal `/connect`.
A compatible endpoint can use an API key, or no credential if the endpoint allows it. An explicit
compatible route under `openai` requires a base URL and cannot use a ChatGPT OAuth profile.
Selecting a retired provider reports `Provider no longer supported` without choosing another model.
Stored credentials and Session history retain their original provider IDs.

Provider entries support:

- `name`;
- credential environment names in `env`;
- package override in `package`;
- request `settings`, `headers`, and `body` overlays;
- named `models`.

The terminal’s `/connect` menu includes **Custom OpenAI-compatible Endpoint**. Its dialog writes a provider into the existing global
`ycoding.json` or `ycoding.jsonc` (preferring JSON when both exist), or creates `ycoding.json`
when neither exists. It preserves unrelated provider fields and model entries, and allows an
optional `openai-models` catalog source plus model entries with required IDs and optional names,
families, API types, and disabled flags. API keys are stored as named integration credential
profiles; the provider config refers to that integration so model requests resolve the active
profile. Existing profiles can be selected and activated from the dialog. When profile-backed model
discovery uses the endpoint, its URL must use HTTPS or loopback HTTP, contain no embedded URL
credentials, and not redirect; config-key and header-based catalog discovery keeps its existing
behavior. The dialog highlights the selected catalog source and API type with a filled background.

### Provider profiles

In the Rust TUI, choose **Antigravity** in **Connect a service**:

The subscription and API-key choices have different execution and billing boundaries. [Google's terms](https://antigravity.google/terms/) permit using the unmodified Antigravity agent through supported interfaces, including MCP and ACP, but prohibit repurposing it as a raw model backend for another agent loop. For caller-controlled Gemini inference, select the Gemini API route with its own credential. YCoding does not make that switch for you.

- **Subscription (Headless CLI)** uses the current `agy` login without creating a YCoding profile or using a Gemini API key. The connection check shows **Linked · agy** and adds the CLI models to **Select model** only when the official agent reports a Google AI Pro or Ultra tier and lists models. Choose a model and, when the catalog lists variants, a reasoning option. YCoding checks the subscription, model and option against the agent before sending each prompt. Sessions and clients on the same backend read the same verified subscription inventory, subject to each Location’s provider policy. A temporary listing failure keeps the last verified models available; a confirmed sign-out, loss of subscription, or executable change invalidates that link. The CLI owns the login, and each Session keeps its own conversation. Run the connection check again to refresh the list. If `agy` is missing on macOS or Linux, press `c` to copy `curl -fsSL https://antigravity.google/cli/install.sh | bash` and run it in your own terminal. Other platforms show the official installation guide. If signed out, press Enter to run `agy acp --login` in the terminal, or `c` to copy the command. Returning from a successful login checks the subscription again. Press `r` to retry after installation or a failed check. The connection dialog closes once the check finds usable models. If an older Session still has the provider ID `agy`, select its model again under `antigravity`.
- Antigravity runs through the official CLI's [Agent Client Protocol](https://antigravity.google/docs/cli/acp). YCoding reviews the launch under the Session's shell permissions and guardrails and starts the agent in an empty working directory with the CLI sandbox enabled and optional default customizations disabled. Per-launch settings select Antigravity's own backend and disable personal credit fallback without changing the CLI's saved settings. The CLI sandbox does not satisfy `shell_sandbox: required`; YCoding refuses the launch under that setting. The Session supplies its instructions and history and records streamed replies. The launch is reviewed when the ACP session opens; follow-up turns reuse the open session (see Steps and provider attempts in `docs/runtime.md`). Antigravity retains its provider controls. YCoding tools run under the Session's permissions and guardrails in its Location. For Antigravity's own tools, YCoding selects a one-time rejection when offered and otherwise declines the permission request without saving a decision. This governs requests the agent sends to YCoding; it is not a general switch for Antigravity's built-in tools. The model picker shows context capacity only when the backend has reported it for the selected model and variant. It does not reuse another selection’s capacity.
- The ACP route publishes the Session's available built-in, plugin, and MCP tools as individual tools on the private `ycoding` MCP server. The relay belongs to the ACP conversation and accepts an authenticated tool subprocess again if the previous one disconnects. Antigravity can request `mcp_ycoding_<name>` or send `call_mcp_tool` addressed to `ycoding`. In both cases YCoding checks the exact tool and arguments against the relay call before dispatch. A YCoding child requires `subagent` on that server and the exact agent ID listed in its description; Antigravity's `invoke_subagent` does not create a YCoding child. The stream carries text and any exposed reasoning. Antigravity can report combined token usage when its prompt ends. YCoding counts that report once, not once per MCP call. A context update reports occupied tokens and window size separately; cumulative prompt usage does not measure occupancy. Missing counters or prices do not establish zero usage or cost. The agent must report a context capacity before the selection can run.
- **API key (Google AI API key)** opens the backend's Google Gemini integration when it is available in the provider catalog. Name and manage API-key profiles as you would for other providers. Select a model from the `google` provider to use the key through YCoding's Gemini adapter, with YCoding's normal permissions and guardrails. This route does not run `agy`, change its settings, or use its cached login or model slugs.

A provider may hold several named profiles: multiple accounts or multiple API keys for the same
provider. A profile is the stored credential's user-facing name. Connecting asks for that name
(`/connect`, the TUI command palette's `Connect integration`, its model selector's connect action, or the web palette's `Connect provider`),
and re-using a name updates that profile instead of replacing the provider's credentials.

In the web, **Connect provider** uses the selected machine and current Session or landing repository.
API keys and manual authorization codes pass through the authenticated relay and are stored only by
the machine's credential owner. A successful connection creates or replaces the named profile and
makes it that provider's global default; it does not reselect an existing Session's explicit profile.
The dialog offers registered key, remote-capable OAuth, and command methods. Loopback-only or
undeclared OAuth methods state that sign-in must happen on the backend machine. A registered command
runs on that machine and may still require local browser interaction. Failed or unknown outcomes
require checking authentication status or refreshing profiles before an explicit retry; writes are
never automatically replayed. Model/profile selection uses **Select provider and model** and retains
the composer's existing pending-selection and draft behavior.

Browser model switches allow five minutes for settlement. An unknown outcome permits one fresh read
of the same selected Session on the same connection, without repeating the mutation. All four model
reference fields must match. An already-selected explicit profile cannot confirm an uncertain profile
rebind. An unresolved outcome stays unknown and asks for state inspection; rejection stays failed.

One profile per provider is its default profile; a model reference without a profile uses it. A Session
can select an eligible named profile alongside its model independently of that default, so two Sessions
or subagents can use different accounts for the same provider and model simultaneously. Selecting a
Session profile does not change the default. In the TUI provider dialog, the default profile is marked
**Default profile** and every other stored profile offers **Make `<name>` the default**.
**Use provider default** clears explicit selection. Provider usage reports supported stored profiles;
provider-wide local spend is not per-profile billing.

Model availability, effort variants, and Daybreak access follow the selected profile. A model offered
only by another named profile stays selectable with that profile; it is not usable through an
ineligible provider default. Authenticated custom-provider discovery maintains each stored profile's
own inventory and request settings.

Provider and model configuration overlays apply to every eligible profile, including the default
profile. Configured packages, endpoints, headers, request bodies, and effort variants remain
authoritative after account-specific discovery; selecting a profile does not discard them or
borrow another account's discovered settings.

The public model reference carries the user-chosen `profile` name. Structured configuration selectors
accept it too. String shorthand uses `[profile#]provider/model[#variant]`; omitting the profile uses
the provider's default profile:

```text
Work#openai/gpt-6-luna#high
openai/gpt-6-luna#high
```

Use structured selectors for profile names containing `/` or `#`.

```jsonc
{
  "model": {
    "providerID": "openai",
    "model": "gpt-6-luna",
    "variant": "high",
    "profile": "Work",
  },
}
```

Profile names resolve only within that provider's integration. A missing, renamed, removed, or replaced
explicit profile blocks provider work instead of selecting another account. Re-selecting the same
named profile explicitly restores its binding after replacement. Ordinary token refresh does not
change the selected account. Reusing a Session or admitted-input ID retains its original binding.

Model controls and the Session header distinguish explicit profiles from the provider default. Pending
changes apply before prompt admission; failure preserves the draft. An unavailable saved selection
stays visible with a recovery action. Helpers and subagents keep their existing model precedence. An
explicitly chosen helper model with no profile uses the chosen provider's default profile; only
inheriting the whole owning Session model retains its profile. Explicit profile names select accounts
only within their provider. See the
[profile isolation contract](../specs/provider-profiles.md).

### Connection state, refresh, reconnect and key replacement

Every stored profile reports a connection state: **Connected**, **Expired** (an OAuth sign-in whose
access token is past its expiry), or **Refresh failed** with the last refresh error. A refresh failure
lasts until a later refresh succeeds or the profile's value is replaced, and is kept in the Server
process only. A provider with no stored profile is **Not linked**; environment-variable connections
carry no state. Server credential connections expose the state as `status` (`connected`, `expired`,
`refresh_failed`) with the failure text in `message`.

Each surface offers the same three actions on an existing profile:

- **Refresh** (OAuth profiles) forces a token refresh with the stored refresh token and reports
  success or the exact failure. It leaves the profile unchanged when it fails. A key profile cannot be
  refreshed.
- **Reconnect** (OAuth profiles) reruns the full sign-in for that profile. The stored credential is
  replaced in place, keeping its ID and name, only after the new sign-in succeeds; cancelling or
  failing the sign-in leaves the old credential intact. The sign-in asks for no profile name and asks
  for a method only when the provider has several OAuth methods.
- **Replace key** (key profiles) stores a new key in the same profile, keeping its ID and name. A key
  for an unconnected provider uses the ordinary connect flow.

Entered keys are masked in the TUI and the web, and never appear in responses, state projections,
toasts, errors or logs.

In the TUI, `/connect` lists each provider with its state (`Linked · Work (expired)`,
`Not linked`). Selecting a connected provider opens its profile dialog: each profile shows its state,
**Refresh `<name>`** and **Reconnect `<name>`** for OAuth profiles, **Replace key for `<name>`** for key
profiles, plus **Add profile**, **Make `<name>` the default** and **Disconnect `<name>`**. In the web,
**Connect provider** shows the same state and actions through the authenticated relay.

The native Rust TUI runs the same OAuth and command sign-in methods from `/connect`, **Reconnect
`<name>`**, and the MCP dialog for a server in `needs_auth` state. It asks any method prompts, starts the
attempt with `integration.oauth.connect` or `integration.command.connect`, and shows the returned
authorization URL, instructions, `c copy` and, when the attempt offers it, `e enter authorization
code`. It never opens the browser on its own; a left click on the URL opens it with `open` (macOS) or
`xdg-open`. It polls the attempt status every 500 ms,
reports failure and expiry as error toasts, and cancels an unsettled attempt when its dialog closes. A
successful `/connect` sign-in closes the dialog with `Connected <name>`; it does not open the model
selector. The native **Custom OpenAI-compatible Endpoint** entry shows `Configure custom endpoints in
the YCoding config` instead of the endpoint editor.

Server routes: `POST /api/credential/{credentialID}/refresh` returns
`{ status: "refreshed", expires }` or `{ status: "failed", message }`. `POST
/api/integration/{integrationID}/connect/oauth` and `POST /api/integration/{integrationID}/connect/key`
accept an optional `credentialID` naming an existing profile of that integration to replace in place;
an unknown profile or one from another integration is rejected with HTTP 400. From the shell:
`ycoding api credential.refresh --param credentialID=<id>`, and
`ycoding api integration.connect.key --param integrationID=<id> -d '{"key":"<key>","credentialID":"<id>"}'`
or `integration.oauth.connect` with `{"methodID":"<method>","inputs":{},"credentialID":"<id>"}`.

When a provider request fails because its sign-in expired or was revoked, the runtime refreshes the
credential once and retries once. If the refresh fails, or the retry is rejected again, the Session
reports an authentication error naming the provider and directing the user to **Reconnect** it from
`/connect`.

### ChatGPT account connectors

`account_connectors.chatgpt` enables the selected account's native Library tools and hosted MCP catalog. It is disabled when omitted or when `enabled` is false; disabled configuration makes no discovery requests and advertises neither surface.

```jsonc
{
  "account_connectors": {
    "chatgpt": {
      "enabled": true,
      "profile": "personal",
      "connectors": {
        "connector_allowed": "allow",
        "connector_blocked": "deny",
      },
    },
  },
}
```

`profile` selects an existing named OpenAI ChatGPT OAuth profile. When omitted, an OpenAI Session uses its selected model profile; other Sessions use the active OpenAI profile. API keys are not supported. Connector policies use stable catalog connector IDs, not display names. Omitted connector policies allow discovery; `deny` removes that connector's tools and rejects previously captured calls. Tools without a valid connector identity are rejected.

Tools appear in Code Mode at `tools.chatgpt.<connector>.<operation>`, for example `tools.chatgpt.sites.get_project`. The built-in `chatgpt-connectors` skill tells agents how to find available connector tools with Code Mode search, call them, handle their permissions and failures, and use the Library operations. See [Account connector Code Mode paths](#account-connector-code-mode-paths). Tool schemas and executable bindings are captured per model request. Profile replacement, changes to implicit profile selection, and configuration disablement invalidate captured calls. Explicit model-profile bindings remain pinned across global activation changes. Calls recheck these boundaries after permission settlement. A disabled captured connector call returns a configuration error instructing the agent not to retry that connector and to use a permitted native or local tool.

Local Sessions use native tools or the local service for YCoding operations, not YCoding's ChatGPT connectors. To enforce this in configuration, deny each installed YCoding connector's stable ID in `account_connectors.chatgpt.connectors`. A matching `permissions` deny on its registered `chatgpt_<normalized connector ID>_*` action also blocks captured permission requests. Friendly Code Mode paths are not permission-rule keys.

Account connector actions default to the `ask` permission, including externally writing actions. Explicit permission rules, inherited ceilings, saved grants, Session guardrails, and autonomy remain applicable. Tool descriptions and read-only annotations are untrusted provider data and grant no execution authority.

The client uses only YCoding's stored ChatGPT credential and existing refresh flow. It connects directly to `https://chatgpt.com/backend-api/ps/mcp` with the `Authorization` bearer and `ChatGPT-Account-Id` headers, without launching native clients, reading their credential stores, copying desktop cookies, or claiming desktop attestation. The endpoint advertises MCP revision `2026-07-28` through `server/discover` but omits that revision's required `resultType` on list results, so the client always uses the `initialize` handshake, which negotiates `2025-11-25`. Tool definitions keep their output schemas as published, including top-level `anyOf` unions; YCoding validates arguments and results against them. A confirmed HTTP 401 permits one same-profile refresh and retry. Other HTTP failures and tool failures are surfaced without account rotation or uncertain-call replay. Backend access and subscription restrictions remain authoritative.

Only tools returned by the authenticated catalog are available. Install or reconnect a connector and complete additional consent in ChatGPT. YCoding does not automatically initiate connector setup or grant consent. When catalog discovery fails, including missing profiles, required authorization, backend rejection, unsupported schemas, and listings that violate the negotiated MCP revision, that provider's tools are unavailable for the model request and the Session continues without them. The backend log records the warning `account connector tools unavailable` with the connector server (`chatgpt-account-connectors` or `claude-account-connectors`) and the failure message, never credentials. Each later model request retries discovery. Connector requests do not change model reasoning, prompt-cache policy, usage accounting, or quota reporting.

Hosted tools that declare no output schema return their text to Code Mode when structured content is null or absent. Tools that declare an output schema must return structured content that matches it.

Connector-hosted file references are separate from Library IDs and managed attachment URIs. For example, Google Drive `upload_file` takes a `file_uri` with a connector `file_id` and `download_url`, not a local path or a Library upload receipt. If the authorized flow cannot supply the reference required by the receiving tool, stop without sending the file.

#### Native Library files

The native Library surface calls ChatGPT's first-party file APIs directly; it does not pass through the hosted MCP catalog. A hosted catalog failure does not remove these tools when their selected profile and managed attachment storage remain available.

| Code Mode operation | Input | Result |
| --- | --- | --- |
| `tools.chatgpt.library.prepare` | Local `path` | `status: "prepared"`, managed `attachmentURI`, `name`, `mimeType`, and `bytes`; no upload or network request. |
| `tools.chatgpt.library.list` | Optional `cursor`, `limit` from 1–100, and `query` | One page of file metadata and its opaque next cursor. An empty page can still have a cursor. |
| `tools.chatgpt.library.materialize` | Mounted `fileID`, `name`, optional `mimeType` | The resulting file ID. Creates a file copy without retrieval indexing. |
| `tools.chatgpt.library.download` | Library `fileID` | A verified managed attachment URI, byte count and confined local file path. |
| `tools.chatgpt.library.upload` | Managed `attachmentURI`, `name`, `mimeType` | File and Library identities after confirmed processing and persistence. |

Preparation reads an authorized nonempty regular file of at most 20 MiB into managed attachment storage. It requires `read` permission and, for an external path, `external_directory` permission; it resolves the path again after approval. File transfers use the existing 20 MiB managed-attachment limit. Callers cannot select an arbitrary download URL or output directory. Authentication stays on the fixed ChatGPT API origin; signed transfers reject redirects and unsupported destinations and never receive the account bearer. Upload creation, byte transfer and processing are separate phases; an uncertain write, including a principal change after dispatch, is not retried automatically. Permission actions are `read` for preparation and `chatgpt_library_list`, `chatgpt_library_materialize`, `chatgpt_library_download`, and `chatgpt_library_upload` for the other operations; ordinary permission, guardrail and account-binding checks apply to each call. Account replacement or profile changes invalidate captured operations.

Successful Library listing does not establish upload or materialization eligibility. Unsupported transfer destinations and unverified processing responses fail explicitly without reporting successful persistence.

The CCA executor also has an explicitly selected private helper channel; see [the CCA executor contract](../specs/dots-cca-executor.md#private-library-helper-channel). It does not change the default or custom hosted catalog and is not proof of an installed or live upload.

#### Account skills read-proof transport

The authenticated account skills read endpoint `GET /api/integration/openai/account-skills` exposes a Location-scoped read-proof transport for ChatGPT account skills. It requires valid Session provenance (`sessionID`), verifies Location and agent ownership, pins the effective or configured profile, and asserts `chatgpt_account_skills_read` permission before dispatch. Requests target the fixed ChatGPT API base `https://chatgpt.com/backend-api` with fixed routes `/hazelnuts?scope=installed&include_permissions=true` and optional detail `/hazelnuts/{id}?include_permissions=true`. Missing provenance, profile conflicts, and permission denials fail closed with HTTP 400 before network dispatch. When a specific skill ID pin is requested, it is verified against the installed list items after the list GET; an unlisted ID fails closed with HTTP 400 before any detail GET dispatch. An unsupported integration parameter returns HTTP 400. Responses return integer HTTP status codes (`status: 200`); detail responses expose `status` and `keys` rather than raw entity descriptions. Upstream HTTP errors are sanitized to prevent credential or payload leakage.

Live file writes require an explicitly selected account and approved synthetic payload; a passing local test is not service-eligibility evidence.

### Dots profiles

User-facing controls describe the Dot's conversations as **Dot threads**. The CLI identifier `ycoding dots tasks`, native operation `dots.task.updates`, task IDs, and stored `no_task` / `task_settled` reason keys retain their wire meanings. Labels grant no attachment, message-admission or decision authority.

Dots is disabled by default. Configure it in trusted global configuration:

```json
{ "dots": { "enabled": true, "profile": "<OpenAI OAuth profile>", "name": "Studio desk" } }
```

The top-level `dots.enabled` boolean defaults to false. Enabling requires an explicit `dots.profile` matching exactly one OpenAI OAuth credential with an account identity. Project configuration cannot enable the native Host. Selection never falls back to the active profile, Session model profile, or another account. Native connections pin the profile, credential ID, account ID, and account generation; configuration or credential replacement retires their Channels.

A local **Allow access** grant uses YCoding’s task permissions for files and commands. The separate access-only administration path can enable the native host executor, which runs admitted requests as the host user without a sandbox or per-operation approval. Turning access Off revokes new native access. It does not settle pending Session decisions.

`dots.name` is the display label this computer registers with ChatGPT: 1–100 printable ASCII characters without leading or trailing spaces, read only from trusted global configuration. A new registration without it uses the host name followed by a six-character suffix derived from this installation's ID, such as `studio.local (3f9a1c)`, so installations sharing a host name stay distinguishable; an existing registration without it keeps the label it was registered with. The label is presentation only: it is never part of the connection pin, native source receipts, Channel or scope validity, routing, attachment, or authentication, and changing it retires no Channel, candidate, or scope. A changed label is sent at the next existing registration point of each transport: the native connection refreshes its saved enrollment with the stored server and installation IDs on its next connection, and the CCA executor, after registering its stored executor, renames it with `custom_display_name` for its stored installation (see [the CCA executor contract](../specs/dots-cca-executor.md#service-lifecycle)). A rename reuses the existing installation, enrollment, and account binding. A native rename refresh answered with another server or environment, or reporting the enrollment missing, is rejected without saving, adopting, re-enrolling, or connecting, and that label is not retried until the connector restarts. A CCA rename answered with a different executor that confirms the requested name adopts the returned executor and re-registers the transport under it; a mismatched name or no confirmation saves no label, keeps the stored executor, is recorded in the enrollment state, and is not retried for that label across restarts. Each host run also reconciles a completed enrollment once against the server for its own installation ID, adopting a changed executor the same way, so a stale stored ID cannot strand the account. YCoding adopts only server-confirmed IDs for its own installation and never renames one account to match another: each OS account keeps its own executor, installation ID, and `dots.name` label. `connection.hostname` in `dots.get` remains the machine name.

The service persists one installation ID in `remote-control.json` in the YCoding state directory before either transport registers, and reuses it across restarts for both. A state file whose installation ID is missing or unreadable is an error and is never rewritten with a new ID.

One backend-wide access preference is a separate persisted opt-in, Off at revision 0 when absent. On covers every existing and future eligible Session on that backend, including native-created roots and managed descendants. Neither Session creation nor historical family preferences enable it. Missing, deleted, archived, and foreign-owned Sessions remain ineligible. The remote web client exposes this preference as Connect/Disconnect in **Dots connection**. Profile selection remains in trusted global configuration.

In YCoding Desktop, open **Dots access** from the header. In the terminal, enter `/dots`. Choose **Allow access**, check the displayed profile, and confirm. YCoding enables access for eligible Sessions on this backend and asks ChatGPT to attach this computer for Dot tasks. Other computers stay attached. Opening the app or dismissing the confirmation grants nothing. If Dots was not configured at service startup, set the profile and restart the local YCoding service before granting access. YCoding never substitutes another signed-in account.

Check the computer status after consent. Access **On** is a local choice; **Attached** is the state ChatGPT reports. Task usability and cloud readiness are separate observations. If attachment is refused or cannot be confirmed, refresh status. If access is On and the computer is detached, choose **Finish access** in Desktop or **Use this computer for Dot threads** in `/dots` to review the attachment again. Turning local access Off prevents new work without disconnecting the computer in ChatGPT, revoking OAuth, or interrupting admitted work. Use the separate detach control to remove the upstream attachment.

`dots.get` (`GET /api/dots`) returns `{ data: { access: { enabled, revision }, configuration: { ready, profile?, consentBinding?, message? }, connection: { state, hostname?, name?, message? }, computer?: { state, name?, target?, message?, readiness?, usableForTasks?, dotEnvironment? } } }`. `connection.name` is the registered native label; `computer.name` is the observed CCA display name. `dots.set` (`PUT /api/dots`) accepts only `{ enabled, expectedRevision }` and returns the same status envelope. `dots.attach` (`POST /api/dots/computer`, also `ycoding dots attach`) accepts `{ replaceOthers: boolean, expectedTarget? }`: `false` attaches this computer's Dots executor while leaving the user's other computers attached, while an explicit `true` detaches the user's other desktops from the Dot. Either way it returns the same envelope with the state ChatGPT lists afterwards. New callers forward the displayed `computer.target`; it identifies the observed Dot, thread and environment with an opaque binding revision, not authorization. Which computer runs a Dots task is chosen in ChatGPT through its primary-computer selection, a separate installation preference applying to the next turn. `computer.state` is `attached`, `detached`, `unavailable`, or `removed`; `removed` is returned only by `dots.remove`. `computer.readiness` (`connected`, `offline`, or `unknown`) is the cloud environment registry's view of this executor, `computer.usableForTasks` is ChatGPT's `can_use_for_tasks` flag for this computer, and `computer.dotEnvironment` is `{ status, capabilities: [{ type, status }] }` from the Dot's environment status; each is omitted when its read fails or does not decode. `dots.detach` (`POST /api/dots/computer/detach`, also `ycoding dots detach`) accepts `{ expectedTarget? }`, posts one disconnect request only for an attached computer that ChatGPT allows to disconnect, and returns the re-read state. `dots.remove` (`POST /api/dots/computer/remove`, also `ycoding dots remove`) accepts `{ expectedTarget? }`, deletes only this computer from the ChatGPT account when ChatGPT allows deletion, then marks the local enrollment removed and turns Dots access off. All three operations require normal authentication, with no Session or Location input. Stale revisions conflict; a same-value current write does not increment its revision. Enabling requires available prerequisites; Off does not. Configuration readiness and selected profile, global consent, and actual connection state are displayed separately. `unavailable` means no process-owned transport is attached; `connected` means transport attachment, not proof that an external conversation is open. The connector owns start, stop, and automatic retry; there is no extra retry control. Off retires native authority without stopping admitted execution or consuming pending decisions.

The Dot conversation commands talk to your Dot through this server while Dots access is On: `ycoding dots threads` lists the Dot's root and task threads and its tasks; `ycoding dots tasks [<task>] [--cursor <c>] [--limit <n>]` lists tasks or one task's updates; `ycoding dots read <thread> [--cursor <c>] [--limit <n>]` prints a page of the thread transcript; `ycoding dots send <thread> <text> [--queue]` subscribes to the thread with `thread/resume` when this connection has not yet done so, then sends one message that joins the active turn or starts a turn on an idle thread; `--queue` adds `mode: "queue"` to `turn/addUserMessage` so the message waits behind the active turn. ChatGPT.app sends Dot messages without queueing, and ChatGPT can reject a queued message. A rejected subscription or message makes the command exit 1 with the request error followed by `ChatGPT rejection code <code>, type <errorType>, error <errorCode>: <message>` for the parts ChatGPT returned, with control characters replaced; `ycoding dots interrupt <thread> <turn>` stops a turn; `ycoding dots resume` resumes the Dot runtime; `ycoding dots requests <thread>` lists the Dot's pending approval and input requests for that thread; and `ycoding dots respond <thread> <request> --decision accept|acceptForSession|decline|cancel` or `--answers '{"<question>":["<answer>"]}'` answers one of them. Every command accepts `--server <url>`. A message or answer is sent once; when its outcome is unknown the command exits 1 and asks you to read the thread before trying again. Only threads your Dot lists can be read or messaged, and permission-profile requests cannot be answered from YCoding.

Native task admission and typed decisions use the private server-process Channel. Permissions, hard/custom guardrails, Forms, Questions, managed-child questions, deferred reviews, and recovery require exact candidates, source identity, revision, and live authorization. Explicit denies, ceilings, ownership, archive state, and one-shot settlement remain enforced. Prompt text supplies no decision authority. Native thread creation accepts an absolute path to any existing local directory, which YCoding opens as a project location without creating it; no configuration key controls this. Eligible roots with pending decisions are announced to the connected client immediately. See [the native Dots contract](../specs/dots-native-connector.md).

#### Native notifications and cloud task lifetime

Connected native clients receive exact pending decisions through `item/tool/requestUserInput` and resolution through `serverRequest/resolved`. Watched YCoding roots report changed activity through `thread/status/changed`, including descendant tasks and running shell jobs. Permission and user-input waits have separate flags. Idle, supervising and an execution settlement do not certify completed work; a root stays active while descendants or shells run. A failed escalation pending-decision read does not stop status refreshes; a root snapshot that cannot be read sends no status change. Notification text grants no approval and settles nothing.

Delivery requires a client-opened native stream with the current profile, credential/account generation, environment, connection and global-access revision. Off, archive, ownership loss or connection retirement ends delivery. Reconnect reads current state and pending candidates; missed lifecycle notifications are not replayed. `connected` and computer `attached` do not prove that a cloud conversation is listening.

These notifications can update a connected client's view; they do not steer a cloud task or wake an idle or finished Dots conversation. App-server `thread/resume`, `turn/start` and `turn/steer` are client-to-host requests; YCoding receives them for its own Sessions and does not send them to the cloud execution host. The separate CCA executor answers harness-initiated operations and cannot push an unsolicited Session report or restart cloud execution. See [native reach and direction](../specs/dots-native-connector.md#reach-and-direction).

#### Pending decisions

`ycoding decision list` calls the native v5 `decision.list` operation without a Location selector. It returns pending permission asks, guardrail asks, questions and forms from loaded Location services, plus open durable review-box items from all non-archived Sessions. It does not load missing services to discover requests. Each item includes its kind, Session ID and title, directory, item ID, summary, optional answer options, and exact decide commands as `decide[].argv`.

The terminal listing shows these items and shell-quoted commands; `--json` returns the item array. Open-ended answers use command templates marked `template: true` in JSON and `[template]` in terminal output, with `<answer:…>` placeholders. Replace each entire quoted placeholder, including its quotes, with a JSON value matching the item's options and the supplied hint. A conditional form's `<answer:fields>` placeholder takes the complete answer object with only active fields. See [Dots action decisions](./runtime.md#cca-executor) for refusals and identical retries.

#### Dots operator skill

At startup the service writes the bundled `session-operator` skill to `<data>/dots/skills/session-operator/SKILL.md`, updating the file when its contents differ and removing the `<data>/dots/skills/ycoding-operator/SKILL.md` file that earlier versions installed. V advertises `<data>/dots/skills` as the `ycoding-dots-skills` capability root alongside `codex-home-skills` at `~/.agents/skills`. YCoding's own skill sources do not include the Dots skill directory by default. Cloud consumption of a root ID other than `codex-home-skills` requires live verification.

#### CCA proof scripts

The standalone CCA proof scripts (`cca-executor-register-proof`, `cca-executor-connect-proof`, `cca-executor-task-proof`) reuse this credential selection: an explicit `--profile` argument, or the `dots.profile` OpenAI OAuth credential when `dots.enabled` is true. They introduce no configuration keys of their own; in particular, they ignore `dots.name` (the register proof takes `--display-name`, default the host name), and nothing under `cca` or any other top-level field configures them. Registration state lives in an explicit `--state <path>` file (created mode `0600`, never overwritten), and the connect and task proofs consume that same file. For the task proof, `--root <absolute-dir>` names an existing directory and is the consent boundary: every executed command and file operation is contained to it.

### Claude account connectors

`account_connectors.claude` independently enables connectors installed in a Claude account. It is off when omitted or when `enabled` is false; disabled configuration reads no Claude credentials and makes no connector requests.

```jsonc
{
  "account_connectors": {
    "claude": {
      "enabled": true,
      "profile": "personal",
      "connectors": {
        "installed-server-id": "allow",
        "blocked-server-id": "deny",
      },
    },
  },
}
```

`profile` selects an existing YCoding-managed Claude OAuth profile. When omitted, an Anthropic Session uses its selected model profile; other Sessions use the active Anthropic profile. API keys, federation credentials, and inference-only setup tokens are unsupported. The existing grant must include `user:mcp_servers`; missing scope requires reconnecting that profile, never copying another client's credentials or switching accounts.

Discovery reads `https://api.anthropic.com/v1/mcp_servers?limit=1000&include_additional_installs=true` with the `mcp-servers-2025-12-04` beta and API version `2023-06-01`. Connector policies address the returned server installation IDs, not names or upstream URLs. Omitted policies allow discovery. Denied and ineligible connectors are not connected. Tools are discovered and called only through `https://mcp-proxy.anthropic.com/v1/mcp/<encoded-server-id>`; the account credential is never forwarded to the returned upstream URL. Requests use the Claude Code client identity: discovery sends the same `claude-cli/<version> (external, sdk-cli)` user agent as Claude Code account model requests, and proxy requests send `User-Agent: claude-code/<version> (cli)`, `Accept-Encoding: identity`, and a process-stable `X-Mcp-Client-Session-Id`, which the proxy requires. `ANTHROPIC_CLI_VERSION` sets `<version>`. Incomplete catalogs requiring further account-discovery pagination are explicit failures. MCP tool discovery follows pagination and caps the combined catalog at 8,192 tools.

Tools appear in Code Mode at `tools.claude.<connector>.<operation>`, built the same way from the server's display name and tool name. Calls retain their request-local profile binding, recheck configuration and credential generation after permission review, validate input and output schemas, and use existing Session guardrails. Actions default to `ask`; explicit rules and permission ceilings still apply. Organization-blocked tools and invalid organization permission values are excluded. Organization-`ask` tools and tools marked `anthropic/requiresUserInteraction: true` require a fresh human decision on every call: saved approvals, allow rules, and Auto cannot approve them; permissions YOLO admits them once. These prompts offer one-time approval or rejection. While defer is active, the review box holds the decision.

### Account connector Code Mode paths

- `<connector>` is the connector's display name (ChatGPT `connector_name`, Claude `display_name`) in lowercase, with each run of characters other than letters and digits replaced by `_`, trimmed and limited to 40 characters.
- `<operation>` is the upstream tool name normalized the same way without lowercasing and limited to 56 characters. A leading `<connector>_` is dropped when a valid name remains, so the ChatGPT tool `ycoding_session_catalog` of connector `YCoding` is `tools.chatgpt.ycoding.session_catalog`.
- A connector segment that is empty, does not start with a letter, or comes from `constructor`, `prototype` or `__proto__` becomes `connector_<suffix>`; an operation segment in the same case becomes `operation_<suffix>`. `<suffix>` is the first six hex digits of the SHA-256 of the connector ID, or of the connector ID, a NUL character and the tool name.
- Connectors whose segments match, and operations of one connector whose segments match, all get `_<suffix>` appended, independent of catalog order. A segment that still matches another fails that provider's catalog with the colliding path named, and the backend log records it.
- The account and profile are not part of the path; each request binds one profile per provider.
- The path is only the Code Mode call path. Permission rules, saved approvals, `capabilities.tools` patterns and the default `chatgpt_*` and `claude_*` `ask` rules match the tool's registered name, `<provider>_<normalized connector ID>_<normalized tool name>_<12-digit hash>`, and permission resources and guardrail targets keep the connector ID and original tool name.

Authentication uses the existing managed Claude credential source and refresh implementation. Refreshed grants preserve their scopes when the response omits scope and persist explicit reductions. An unclassified HTTP 401 permits one same-profile reload or refresh and retry. A classified `X-Mcp-Error-Code` failure, entitlement rejection, or other failure never rotates accounts or replays an uncertain tool call. Install connectors and complete upstream authentication in Claude; connector setup, resource browsing, and consent initiation are not performed by this path. Account access remains subject to Anthropic's backend policy.

### Claude Code account profiles

The Anthropic integration offers **Claude Code account** as an OAuth method alongside the separate `ANTHROPIC_API_KEY` method. API-key profiles use the Anthropic API catalog and send requests through the native Messages adapter, which preserves the caller's system and user roles. Claude Code account enrollment uses the configured executable or `claude` on `PATH`. Start from `/connect`, the command palette's **Connect integration**, or the model selector's connect action; choose **Anthropic**, then **Claude Code account**, and name the profile. YCoding runs `claude auth login --claudeai` with `CLAUDE_CONFIG_DIR` set to an isolated profile directory `claude-profiles/<profile-source>` under the runtime data directory (for example `~/.local/share/ycoding/claude-profiles/`; `ycoding-runtime --paths` prints the data directory). Every later status check, model discovery and adapter launch for that profile sets `CLAUDE_CONFIG_DIR` to the same directory, so several profiles can be signed in and used at the same time. The ordinary Claude CLI login and its default configuration remain separate.

On macOS and Linux, install the standalone [Claude Agent ACP adapter](https://github.com/agentclientprotocol/claude-agent-acp/releases) 0.114.0 or later and Claude Code 2.1.328 or later. YCoding finds both executables on the managed runtime's `PATH` unless you configure their absolute paths. YCoding does not install either program. This transport requires no Bun, Node.js or JavaScript SDK installation. Claude Code handles sign-in and the adapter launches that same CLI for inference. A named account can link before the adapter is available, but it stays out of the model picker until discovery succeeds. If a discovery probe fails or returns no verified models, the connection lists the reason separately from its sign-in status. The next catalog reconciliation retries discovery. A successful probe clears the warning for that account generation; other profiles keep their own results.

| Variable | Value |
| --- | --- |
| `YCODING_CLAUDE_EXECUTABLE` | Optional absolute path to the installed Claude Code executable |
| `YCODING_CLAUDE_AGENT_ACP` | Optional absolute path to the standalone `claude-agent-acp` executable |

YCoding records the isolated sign-in directory as the named profile's source. Before discovery, `claude auth status` must confirm a subscription login in that directory. The standalone adapter starts in a private, empty workspace and uses the sign-in directory only as its Claude configuration directory. Discovery sends no prompts and exposes no tools. The picker uses the selected profile's ACP inventory. A unique label match can suggest an exact catalog ID; it does not verify that ID. Before recording an explicit model switch, YCoding asks the adapter to select the exact ID and checks what it confirms. It checks the account generation, exact model ID, and requested effort again before it submits a prompt. A failed check stops the selection or turn. YCoding does not borrow the default CLI login, switch to an API key, or retry with another model.

In **Select model**, each Anthropic model ID appears once, with a choice of profile when more than one account offers it. YCoding does not offer an effort level unless the adapter publishes it for that model. The Rust ACP client streams text and reasoning from Claude Code and preserves literal tool-argument fragments. A tool preview cannot run anything. Claude Code receives the Session's eligible built-in, plugin, and MCP tools individually through YCoding's private MCP relay over a Unix socket. Only a matching tool call reaches YCoding's dispatcher, which applies the Session's normal permissions and guardrails. Claude Code's native tools, skills, hooks, auto memory and connectors are disabled for this route; enabled YCoding skills remain available through YCoding's tools.

The ACP session carries follow-up turns and pending tool results. YCoding checks history and call IDs before continuing it and retains the verified Claude Code initialization for that connection. A fresh turn starts a new ACP session if the system prompt, tool declarations, or output budget changes. Restarting the runtime or switching from another provider also opens a fresh session with the committed conversation labeled as history. YCoding labels slash-leading text as the current request so the adapter receives it as model input rather than running a local command. Pending tools cannot move to a different ACP session. Cancelling a turn closes the adapter and CLI. The route accepts text and a supported output-token limit. Direct attachment content, HTTP overrides, custom sampling, and a required tool choice are unavailable.

If the adapter reports that authentication is required, the model picker asks for a signed-in Claude Code profile. During execution the Session reports a provider authentication failure and does not replay the request. When Claude Code reports an invalid request, the Session error includes the HTTP status, recognized upstream error type, and allowlisted rejected field. Missing or unrecognized details appear as `unknown`. Tool schema errors identify the schema without exposing tool indexes or property names. YCoding does not retain the upstream response body or headers in the error.

Claude Code and Antigravity ACP requests use the same Session runner, durable Session records and client MoQ connection as other model routes. Provider processes do not own the Session store or client connection. They do own their inner inference loop: receiving a YCoding tool result can trigger another model call inside the existing ACP prompt. [Anthropic's Agent SDK requirements](https://platform.claude.com/docs/en/agent-sdk/overview) require prior approval to offer Claude.ai login or rate limits in a third-party product. An authenticated CLI profile is not evidence of that approval. Anthropic Messages with separately authorized Claude Platform credentials supports caller-controlled inference without an ACP agent.

The Claude CLI opens the browser. YCoding asks it to print the full subscription sign-in link, checks that it uses HTTPS and the Claude subscription endpoint, and shows the link in the TUI while the attempt is pending. If the attempt offers manual code entry, press `e` and enter the code; the same attempt continues polling until it settles. In the Anthropic integration's profile menu, **Add profile** starts another sign-in, **Use <name>** activates an existing profile, and **Disconnect <name>** removes one. Reusing a profile name replaces that profile's sign-in and activates it; new names retain their own account. The first available name is `default`, and when that name is taken, the prompt offers the next unused `profile-<number>` name.

The isolated Claude CLI profile owns its OAuth credentials. On macOS, Claude Code uses a Keychain entry scoped to the profile directory and OS user. YCoding does not pass a shell `USER` override to sign-in, status, or headless execution. If the Keychain cannot save the login, Claude Code can use the profile's `.credentials.json`, which it also uses on Linux. If that file exists, YCoding requires a regular file with no symbolic or hard links. YCoding does not expose the profile's internal source identifier or Keychain entry. Reconnect the named profile if its directory is missing, the CLI reports it is signed out, or the credential refresh fails. If the CLI reports an API key, an external OAuth token, or a third-party provider, reconnect with a Claude subscription. A status response that does not match the selected directory or cannot verify authentication stops the request. Signing in to the default Claude CLI directory does not sign in a named YCoding profile.

## Decisions

Current guardrails YOLO admits all actions without standard-match verification or a graded evaluator; hard, catastrophic, destructive, custom deny/review and invalid-configuration cases are included. Historical assessments remain readable. Auto remains deterministic and model-free: permissions approve asking requests without overriding explicit denies, ceilings or explicit-decision requirements; guardrails approve ordinary standard reviews only while defer is off, never hard or custom-rule reviews; answers use a valid explicit default or exactly one Recommended option. Manual requests wait for a typed decision or, while defer is active, move to the review box. Goals add no permission or guardrail authority.

Agent judgments use `decision` with `provider: "agent"` and `request: { state, questions }`. Predicate, choice, score and bounded text judgments are advisory and cannot certify completion. Choice grades preserve exact choices, finite confidence and bounded evidence. Runtime answers YOLO uses the hidden `yolo-answer` helper; permissions and guardrails YOLO admit directly. The unsupported top-level `decisions` configuration key remains invalid.

The selected decision model receives bounded Session task context with source provenance. Explicit judgments remain advisory. Answers YOLO prefers valid evaluator output; errors, refusal, timeout, low confidence and invalid or empty output use a deterministic valid answer instead of waiting or deferring. Prefer a Recommended option, then a valid option or field default, then bounded progression text, a valid minimum or zero numeric value, or `true`, respecting conditional fields, types and bounds. Automatic replies retain YOLO attribution and never become human replies.

Unreadable or invalid guardrail configuration requires human review even if a decision model selects allow. Correct the configuration before relying on automatic assessment; model approval cannot substitute for unknown policy.

The hidden decision agent uses the selected model's regular authentication, privacy, quota, and billing route. Credentials are managed through the selected model integration and never passed as decision-tool inputs or results. Shared agent guidance directs bounded classification, option choice, grading, ranking, unverifiable predicates, and recommendations before `question`, using only authorized evidence.

Requests supply JSON state and 1–32 uniquely named `predicate`, `choice`, `score`, or `text` questions. Choices use `{ value, description }`; scores use `{ label, description }` levels with distinguishable adjacent criteria; text questions use optional `maxLength` (1 to 8192, default 8192). Batch independent questions and separate dependent ones. Verify factual claims with tests, grep, typechecks, or inventory rather than judging them. Reuse unchanged judgments and preserve explicit owner choices. See [explicit runtime judgments](./runtime.md#explicit-decision-judgments) and the [decision contract](../specs/decisions.md).

### Decision agent

The hidden primary `decision` agent evaluates JSON state and bounded questions without execution tools. Its ID is reserved for the decision tool, not foreground Session or command selection. Baseline and advisory judgments select `agents.decision.model`, then `efficiency.helper_models.decision`, then the owner Session/default model. A helper value of `"session"` selects the owner model unless an agent pin takes precedence.

YOLO answer judgments select `agents.yolo-answer.model`, then the decision-agent pin, configured decision helper and owner Session/default model. References preserve exact profiles and variants; unavailable profiles are not substituted. Permission and guardrail YOLO admission requires no evaluator or provider availability.

Without an agent pin or explicit helper model, each evaluation reads the current owner Session model. Subsequent Session-model changes apply to subsequent evaluations. Before the Session selects a model, normal default-model resolution applies. Unsupported inherited routes retain a typed failure and human review; they do not imply approval or select an unrelated model.

| Key                                 | Selection                                                                       |
| ----------------------------------- | ------------------------------------------------------------------------------- |
| `efficiency.helper_models.decision` | Shared helper override, or `"session"` for inheritance; omission also inherits. |
| `agents.decision.model`             | Ordinary decision-agent pin, ahead of the shared helper override.               |
| `agents.yolo-permission.model` | Reserved evaluator pin; immediate permissions YOLO admission does not call it. |
| `agents.yolo-guardrail.model` | Reserved evaluator pin; immediate guardrails YOLO admission does not call it. |
| `agents.yolo-answer.model`          | Highest-priority pin for YOLO question and form judgments.                      |

Select an explicit shared helper:

```jsonc
{
  "efficiency": {
    "helper_models": { "decision": "openai/gpt-6.1-sol" },
  },
}
```

Model selections also accept `{ "providerID": "openai", "model": "gpt-6.1-sol", "profile": "Work" }`. The short form `"Work#openai/gpt-6.1-sol"` selects the same named profile; append `#<variant>` to select an advertised variant. The named profile must exist for that provider.

The implemented adapter requests schema-constrained generation and validates the complete typed result locally. Admitted native routes are OpenAI Responses HTTP/WebSocket, OpenAI Chat, Anthropic Messages, and ChatGPT Codex HTTP (`openai-codex-responses`). Codex WebSocket and unverified compatibility/AI SDK bridge routes remain unsupported. Adapter support establishes the encoded request shape, not support by every endpoint or model using that protocol. A provider rejection remains a typed failure. The selected model's existing authentication, privacy, quotas, and pricing apply; local Session history and results remain durable.

Retain the owner Session model for the helper:

```jsonc
{
  "efficiency": { "helper_models": { "decision": "session" } },
}
```

Confidence is self-reported and uncalibrated. Every question type can abstain for insufficient evidence: the helper returns `type: refusal`, null `answer`, `choice`, and `score`, and confidence `0`. Refusal is distinct from a real option or low-confidence pick. The tool preserves that structured result and adds a model-visible explanation to gather missing evidence or ask the user. Set the action threshold by the cost of being wrong; treat refusal, errors, low or close confidence, and disagreement with evidence as uncertainty. Judgments never grant permission, supply the user's answer, or prove completion.

Advisory evaluations make at most two provider attempts on their selected route. YOLO evaluations make at most three provider attempts across the configured recovery chain, with at most two on one candidate. Both share a 60-second total deadline covering model-key preflight, resolution, attempts, joined waits, and cache rechecks, with a 25-second per-attempt limit; standard-match verification retains its 15-second outer deadline. Unavailable or unsupported candidates consume no provider attempt. Malformed or truncated output, timeouts, and eligible transient failures can recover within those bounds. Invalid-output repair adds a fixed schema reminder without replaying the malformed text. Refusal, authentication failure, invalid input, non-retryable provider failures, and interruption do not trigger route hopping. Exhaustion returns a typed helper failure; answers YOLO then supplies a valid deterministic fallback without a human handoff.

Decision output starts at 4,096 tokens and eligible truncation recovery can increase it to 8,192 within model limits. Input and output are bounded to 1 MiB; dispatched attempts retain usage. Stale asynchronous answers cannot override current autonomy or a settled request. Answers YOLO prefers valid evaluator output; errors, refusal, timeout, low confidence and invalid or empty output use a deterministic valid answer instead of waiting or deferring. Prefer a Recommended option, then a valid option or field default, then bounded progression text, a valid minimum or zero numeric value, or `true`, respecting conditional fields, types and bounds. Automatic replies retain YOLO attribution and never become human replies.

Schema-invalid calls return tool errors identifying the field path, expected shape/allowed values, and a minimal valid request without echoing evidence or secrets. Empty questions explicitly request one bounded question or skipping the tool. Settled errors distinguish unavailable models, invalid requests, oversized input, provider failure, timeout, invalid or truncated output, refusal, and unsupported structured output. Guardrail handoffs retain the reason without inventing a choice or confidence. A caller must not retry an unchanged failed judgment automatically. See the [decision contract](../specs/decisions.md#decision-agent-inputs).


### Cursor

The `cursor` identity remains in stored credentials and Session history. It is not a runnable provider.

Model entries support:

- `modelID`, `family`, `name`, and `package`;
- request overlays;
- `capabilities.tools`, `capabilities.input`, and `capabilities.output`;
- variants as an array of `{ id, settings?, headers?, body? }`;
- cost information;
- `disabled`;
- `limit.context`, `limit.input`, and `limit.output`;
- `api`, the OpenAI-compatible request surface (`chat` or `responses`) documented below.

OpenAI-compatible endpoints resolve their request surface with the source code default first,
then any value discovered by the catalog, then an explicit `api` on the provider `settings`
(`providers.<id>.settings.api`) or on a model entry (`providers.<id>.models.<id>.api`). The
model entry value wins over the provider value, and either overrides the chat default and any
catalog value. An omitted `api` keeps the chat-completions route; set it to `responses` to use
the OpenAI Responses route against the configured `baseURL`.

A provider with `catalog.source: "openai-models"` discovers models from its authenticated
`GET <baseURL>/models` endpoint. Discovered records may publish `name`, `capabilities`,
`limit`, and `variants`; those values are imported directly and override matching standard
catalog metadata for that provider model. This lets self-hosted OpenAI-compatible endpoints
report their real context/input/output limits and named request variants without duplicating
every model in YCoding configuration. One discovery result is shared by every Location for five
minutes per provider ID, endpoint, request headers, and credential; a failed discovery logs one
warning for that shared result and leaves its models undiscovered. A configuration change, a
connection change, or `POST /api/provider/refresh` discovers again.

### Runpod Serverless Jobs workers

Runpod Jobs routes, OpenCode Zen, and OpenCode Go are not runnable provider choices. Their existing IDs and stored history are unchanged. An endpoint that directly exposes an OpenAI-compatible API can be configured as a custom endpoint with its own ID.

## Formatter, LSP, attachment, and output settings

Formatter configuration is `false`, `true`, or a record:

```jsonc
{
  "formatter": {
    "prettier": {
      "command": ["bun", "x", "prettier", "--write", "$FILE"],
      "extensions": [".ts", ".tsx"],
      "environment": { "NODE_ENV": "development" },
    },
  },
}
```

Each formatter entry supports `disabled`, `command`, `environment`, and `extensions`.

LSP configuration is `false`, `true`, or a record. A server entry supports `command`, `extensions`, `disabled`, `env`, and `initialization`. `{ "disabled": true }` is also accepted.

```jsonc
{
  "attachments": {
    "image": {
      "auto_resize": true,
      "max_width": 2048,
      "max_height": 2048,
      "max_base64_bytes": 8000000,
    },
  },
  "tool_output": {
    "max_lines": 2000,
    "max_bytes": 200000,
  },
  "watcher": {
    "ignore": ["node_modules/**", "dist/**"],
  },
}
```

Location file monitoring becomes ready after its applicable workspace and Git-directory subscriptions have acquired their watchers and registered consumers. Watcher startup retains the native-subscription timeout and fallback behavior; disabled monitoring does not block Location initialization. Closing a watcher's owner while its native subscription is still starting waits until that subscription resolves or the 10-second native-subscription timeout selects the fallback, then releases the watcher, so a short-lived process exits instead of staying alive on an orphaned subscription.

## Compaction and experimental settings

```jsonc
{
  "compaction": {
    "keep_recent_messages": 20,
    "reserved_output_tokens": 4096,
    "context_safety_margin_tokens": 4096,
    "timeout_seconds": 60,
    "max_output_tokens": 4096,
    "max_manifest_bytes": 65536,
    "max_internal_passes": 8,
    "advisory": {
      "consider_percent": 70,
      "strongly_advised_percent": 90,
    },
  },
  "experimental": {
    "subagent_depth": 2,
    "policies": [],
  },
}
```

Soft thresholds are runtime-owned. A Session starts background compaction once when it rises from normal pressure to `consider`, and once more only if it rises to `advised`. A successful or deduplicated admission latches the level until pressure returns to normal; a failed admission unlatches it for a later retry. Mandatory pressure never starts this soft path. No cooldown or polling configuration is required.

`experimental.subagent_depth` defaults to `1` when omitted.

## Guardrail configuration and custom files

Defer converts unresolved manual waits across family Locations into durable review-box items; a failure in one producer does not skip later producers or descendants. New deferrals obey `max_pending_reviews`; defer-entry conversion and managed-child restart recovery holds may exceed it. Review decisions do not change defer state or replay actions. Outside an effective YOLO category, current typed decision, fingerprint, ownership, deny and ceiling checks remain enforced. YOLO category changes supersede that category’s pending items instead of leaving execution blocked.

`guardrails` controls the Location-scoped root-Session-family safety service:

```jsonc
{
  "guardrails": {
    "enabled": true,
    "decide_reviews": true,
    "decide_hard_reviews": true,
    "max_concurrent_shells": 8,
    "shell_wait_seconds": 60,
    "max_concurrent_subagents": 8,
    "max_pending_reviews": 16,
    "hard_review_expiry_minutes": 1440,
  },
}
```

| Field                                 | Exact type       | Default             | Operational remark                                                                                                                                                                                                                                               |
| ------------------------------------- | ---------------- | ------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `guardrails.enabled`                  | boolean          | `true`              | Enables the guardrail service; no configuration or approval reply overrides a standard catastrophic deny.                                                                                                                                                        |
| `guardrails.decide_reviews` | boolean | `true` when omitted | Retained configuration; does not block immediate guardrails YOLO admission. |
| `guardrails.decide_hard_reviews` | boolean | `true` | Retained configuration; does not block immediate guardrails YOLO admission. |
| `guardrails.max_concurrent_shells`    | positive integer | `8`                 | Running-shell cap per root Session family, including background shells.                                                                                                                                                                                          |
| `guardrails.shell_wait_seconds`       | positive integer | `60`                | How long a shell over the cap waits, first come first served, before failing with the limit.                                                                                                                                                                     |
| `guardrails.max_concurrent_subagents` | positive integer | `8`                 | Running-subagent cap per root Session family.                                                                                                                                                                                                                    |
| `guardrails.max_pending_reviews`      | positive integer | `16`                | Cap on pending live reviews plus open review-box items of every kind per root Session family. Defer-entry conversion and restart recovery holds are exempt.                                                                                                      |
| `guardrails.hard_review_expiry_minutes` | positive integer | `1440` | Minutes after its first ask that a pending hard review expires. Expiry rejects the review with reason `expired`, fails the waiting action without running it, and records no model incident. |

Temporary-path exemptions apply only to outside-repository scope. Deny filesystem-root, exact user-home, and system-directory deletion. Require hard review for project/ancestor and direct home-child deletion, destructive Git, force push, and destructive database statements. Destructive Git and force-push rules match each command of a compound command separately, including Git directory options; flags of another command, such as a later `rm -f`, never count toward a Git command. Require ordinary review for outside-repository mutations. Reviews follow the guardrails mode, YOLO evaluator, graded delegation, and hard-review configuration rules above. Exempt every checkout of this repository sharing its Git common directory, temporary roots, recognized read-only shell commands (including `cd`, `exit`, `ps`, `pgrep`, `lsof`), read-only compound segments without outside redirection, and YCoding's global config/data/cache/state/tmp/bin/log/repos descendants from ordinary review. Treat interpreter script arguments and non-shell heredoc bodies as executed code, not outside operands; a non-exempt outside working directory still requires review. Effective `external_directory: allow` paths use the same directory-glob and `~` expansion as permissions; `ask` and `deny` do not otherwise exempt them. Mixed non-exempt targets stay reviewed. These exemptions never weaken hard reviews or denies. Publication, production deployment, security-policy changes, and MCP execution have no standard guardrail rule.

Custom rule files are direct `guardrails/*.md` children of the global config directory and each discovered repository `Config.Directory`; nested directories are not scanned. Source layers evaluate nearest repository first, then broader repositories, then the global directory. Within a layer, rules sort by descending numeric `priority`, then deterministic lexical file path and rule ID. See [`guardrails-and-provider-usage.md`](./guardrails-and-provider-usage.md#custom-guardrails) for the complete file contract and the unoverrideable catastrophic-deny, reply, and transient-approval rules.

## CLI/TUI configuration

The terminal client reads one global file:

```text
<YCoding config directory>/cli.json
```

It accepts JSONC and preserves comments when the TUI updates settings.

Example:

```jsonc
{
  "theme": { "name": "ycoding", "mode": "dark" },
  "leader": { "timeout": 2000 },
  "scroll": { "speed": 1, "acceleration": true },
  "attention": {
    "enabled": true,
    "notifications": true,
    "sound": true,
    "volume": 0.4,
    "sound_pack": "ycoding.default",
    "sounds": {
      "permission": "~/sounds/permission.wav",
      "done": "~/sounds/done.wav",
    },
  },
  "diffs": { "wrap": "word", "tree": true, "single": false, "view": "auto" },
  "terminal": { "title": true, "copy_on_select": false },
  "prompt": { "editor": true, "paste": "compact" },
  "session": {
    "sidebar": "auto",
    "scrollbar": true,
    "thinking": "show",
    "grouping": "auto",
  },
  "hints": { "onboarding": true },
  "debug": { "devtools": false, "timing": false },
  "animations": true,
  "mouse": true,
}
```

Defaults applied by the TUI:

| Setting                   | Default           |
| ------------------------- | ----------------- |
| `attention.enabled`       | `true`            |
| `attention.notifications` | `true`            |
| `attention.sound`         | `true`            |
| `attention.volume`        | `0.4`             |
| `attention.sound_pack`    | `ycoding.default` |
| `leader.timeout`          | `2000` ms         |
| `mouse`                   | `true`            |

All other `cli.json` fields are optional and remain `unset` until configured. The schema-recognized field paths are:

| Field path                                                         | Exact type or closed values                       | Default               | Operational remark                                                                                                                                                                                                                                                                                                     |
| ------------------------------------------------------------------ | ------------------------------------------------- | --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `theme.name`                                                       | string                                            | unset                 | Discovered theme ID: a built-in such as `ycoding`, `one-dark`, `one-dark-pro`, or `high-contrast`, or a custom theme file. A standalone theme that omits `text.separator`, `text.hint`, or `text.label` reads them as its own `text.subdued`; an unreadable custom theme file is skipped without affecting the others. |
| `theme.mode`                                                       | `system` \| `dark` \| `light`                     | unset                 | Unset and `system` both follow the terminal.                                                                                                                                                                                                         |
| `keybinds.<command>`                                               | key-sequence override                             | unset                 | The supported command names and default bindings are owned by `apps/tui/src/keymap.rs`.                                                                                                                                                                                                                    |
| `plugins[]`                                                        | string \| `{ package: string, options?: record }` | unset                 | TUI-side plugin directives, separate from Core runtime plugins.                                                                                                                                                                                                                                                        |
| `leader.timeout`                                                   | positive integer milliseconds                     | `2000`                | Wait time after the leader key.                                                                                                                                                                                                                                                                                        |
| `scroll.speed`                                                     | number `>= 0.001`                                 | unset                 | Distance per scroll-input tick.                                                                                                                                                                                                                                                                                        |
| `scroll.acceleration`                                              | boolean                                           | unset                 | Repeated-input acceleration.                                                                                                                                                                                                                                                                                           |
| `attention.enabled`, `.notifications`, `.sound`                    | boolean                                           | `true`                | Master alerts, system notifications, and attention sound.                                                                                                                                                                                                                                                              |
| `attention.volume`                                                 | number `0..1`                                     | `0.4`                 | Attention-sound volume.                                                                                                                                                                                                                                                                                                |
| `attention.sound_pack`                                             | string                                            | `ycoding.default`     | Active sound-pack ID.                                                                                                                                                                                                                                                                                                  |
| `attention.sounds.<event>`                                         | string                                            | unset                 | Event is `default`, `question`, `permission`, `error`, `done`, or `subagent_done`.                                                                                                                                                                                                                                     |
| `diffs.wrap`                                                       | `word` \| `none`                                  | unset                 | Diff line wrapping.                                                                                                                                                                                                                                                                                                    |
| `diffs.tree`, `.single`                                            | boolean                                           | unset                 | File-tree visibility and single-patch view.                                                                                                                                                                                                                                                                            |
| `diffs.view`                                                       | `auto` \| `split` \| `unified`                    | unset                 | `auto` selects from terminal width.                                                                                                                                                                                                                                                                                    |
| `terminal.title`                                                   | boolean                                           | unset                 | Terminal title updates.                                                                                                                                                                                                                                                                                                |
| `terminal.copy_on_select`                                          | boolean                                           | `true` except Windows | Copy a dialog's mouse selection when it is released; main screens require an explicit copy action.                                                                                                                                                                                                                     |
| `prompt.editor`                                                    | boolean                                           | unset                 | Adds active editor file or selection to prompt context.                                                                                                                                                                                                                                                                |
| `prompt.paste`                                                     | `compact` \| `full`                               | unset                 | Large-paste presentation.                                                                                                                                                                                                                                                                                              |
| `session.sidebar`                                                  | `auto` \| `hide`                                  | unset                 | `auto` shows the sidebar when width permits.                                                                                                                                                                                                                                                                           |
| `session.scrollbar`                                                | boolean                                           | unset                 | Transcript scrollbar.                                                                                                                                                                                                                                                                                                  |
| `session.thinking`                                                 | `show` \| `hide`                                  | unset                 | Default reasoning visibility.                                                                                                                                                                                                                                                                                          |
| `session.grouping`                                                 | `auto` \| `none`                                  | unset                 | Related transcript-item grouping.                                                                                                                                                                                                                                                                                      |
| `hints.onboarding`, `debug.devtools`, `debug.timing`, `animations` | boolean                                           | unset                 | Guidance, diagnostics, and animation switches.                                                                                                                                                                                                                                                                         |
| `mouse`                                                            | boolean                                           | `true`                | Terminal mouse capture.                                                                                                                                                                                                                                                                                                |

Attention sound names are `default`, `question`, `permission`, `error`, `done`, and `subagent_done`. System notifications for attention events are requested while the terminal is blurred or before it has reported its focus, and are suppressed while it is known to be focused; delivery also depends on the terminal's notification support and the operating system's notification settings for that terminal.

`terminal.copy_on_select` controls copy-on-select in dialogs. When enabled (the default except on Windows), releasing a dialog's mouse selection copies it. Main screens always require an explicit copy action. With terminal mouse capture enabled, drag over visible text in the transcript, header, footer, or Session sidebar, or drag in the composer to select draft text. Type to replace the selected draft text or press Backspace or Delete to remove it. Use `Ctrl+C` on every supported platform or `Cmd+C` on macOS to copy a selection. A successful copy shows a “Copied to clipboard” info toast at the terminal's top right. Selection copy consumes `Ctrl+C` and cannot exit the application. Without a selection, `Ctrl+C` keeps its prompt behavior and requires two presses to exit from an empty prompt.

`Esc` dismisses a focused popup or clears a text selection that owns the key. Otherwise, the `session_interrupt` binding (`Esc` by default) sends an interrupt immediately when the current Session is running and the client can write. It preserves the composer draft and does not interrupt an idle Session. Use the command palette to interrupt an idle Session with an active goal or effective YOLO mode. `Esc` never exits YCoding.

`keybinds` is a record of command names to key sequences. The complete current key map lives in `apps/tui/src/keymap.rs`; that file is authoritative when bindings are added or renamed.

The focused prompt reads the host clipboard on `ctrl+v` or `super+v` when the terminal forwards the key. Set `keybinds.input_paste` to change these shortcuts or use `none` to unbind them. Terminal bracketed paste remains available.

**Remove editor context** dismisses the current editor selection from the native TUI prompt. Configure `keybinds.prompt_editor_context_clear` to give it a shortcut. It is unbound by default.

The native TUI’s Goal, reviewed side-chat export, Usage text filters, and custom UTC date range dialogs accept a single-stroke override at `keybinds["dialog.prompt.submit"]`. Return submits by default.

`session_find` opens Find in loaded history in the current Session. Its default is `ctrl+shift+g`; set `keybinds.session_find` in `cli.json` to override it. The command palette also provides **Find in loaded history**.

`keybinds.session_task_pin_toggle` defaults to `p` and pins or unpins the selected child task while the TUI Subagents composer list is focused.

The TUI `plugins` array has the same string or `{ package, options }` shape, but it configures terminal-side plugins rather than Core runtime plugins.

Built-in TUI selectors settle before optional plugin loading; see [terminal plugin ordering](./repository-resources.md#ordered-enablement-and-removal). Optional plugins do not delay the Home or Session shell. Status lists their loading and failure states.

Assistant and compaction transcript text always renders as Markdown. There is no syntax-source display setting.

## Managed-service configuration

The background service uses a channel-specific file in the global YCoding config directory:

| Channel                                | File                              |
| -------------------------------------- | --------------------------------- |
| `latest`                               | `service.json`                    |
| `local`                                | `service-local.json`              |
| Other channel, including branch builds | `service-<SHA-1-of-channel>.json` |

Shape:

```json
{
  "hostname": "127.0.0.1",
  "port": 29706,
  "password": "private-generated-value"
}
```

`hostname`, `port`, and `password` are optional. The password is generated and persisted with mode `0600` when absent.
HTTP requests authenticate with `Authorization: Basic` using the username `ycoding` and the configured password. Query-string credentials do not authenticate requests.

Default managed ports are deterministic and product-namespaced:

```text
10000 + (first 32 bits of SHA-1("ycoding:<channel>") mod 50000)
```

This prevents branch builds of YCoding from colliding with another product process using the same channel name.

The terminal and the desktop app in shared mode reuse a healthy local service from the channel's registration, including when the client and server versions differ. They start a managed service when one is needed. The managed service prefers the configured or default port. If another process occupies it, startup gives any concurrent YCoding launch time to register, then asks the operating system for a free port if needed. The actual address is published in the service registration. `ycoding serve --service --port <port>` requires the specified port when starting a new service. `ycoding --standalone` starts a private server.

One managed service owns each registration. The native service acquires an OS process lock at `<registration>.lock` before binding a port. File-backed databases also use a lock at `<database>.service.lock` before database recovery and application startup. The `latest`, `beta`, and `prod` channels share `ycoding.db`, so only one of their managed services runs at once. The locks are released when the owning process exits.

Database initialization adds a partial index for Session IDs whose autonomy goal status is `active`. Its migration preserves existing Session, message, and event records and does not change the database format.

The matching registration file is stored in the YCoding state directory. It contains the service instance ID, version, URL, PID, and private password. Do not hand-edit a live registration file.

Managed-service startup checks readiness more frequently during its initial wait, then uses a slower polling cadence. Polling delays are capped by the remaining startup wait and do not shorten the backoff between server spawn attempts. Both Effect and Promise clients return only a healthy, compatible service in the `ready` state.

## Chrome extension connection

The Chrome setup command in the landing, Mini and Session palettes shows the [Chrome setup steps](./browser-extension.md#connect-chrome). Use the signed macOS package with Chrome on the same Mac and YCoding listening on `127.0.0.1`. The extension popup connects to `http://127.0.0.1:42188` by default; change **Local service address** under its advanced settings for another loopback port. The first connection from a Chrome profile shows a match code in the popup and opens a YCoding Interaction panel on the Mac with the profile label and the same code. Allow it only when both codes match; Deny, closing the panel, or waiting 60 seconds refuses the profile. An allowed profile receives its own credential and reconnects automatically whenever the service is reachable. The service keeps only a SHA-256 digest of each credential, for at most 32 profiles, in `interaction-chrome-profiles.json` under the YCoding state directory. Forgetting the profile from the popup deletes the credential in the extension and in the service. The terminal does not create a Session or display enrollment credentials, and enrollment grants no tab access.

## Isolated browser availability

The native terminal’s **Isolated browser** command reads the current Session’s status and configuration errors. Press `r` to refresh or Escape to close. The Bun terminal also starts temporary headless browsing explicitly from this command. The implementation requires macOS arm64 and installed Google Chrome major 152 or newer in its standard application location. It does not install Chrome, accept an arbitrary executable or debugging endpoint, or reuse a personal profile. Unsupported environments report unavailable; matching the version does not bypass startup capability checks.

The URL must use HTTP or HTTPS without embedded credentials. Stop the paired Chrome bridge before starting isolated mode, or stop isolated mode before creating extension pairing. Browser permissions and Session guardrails still govern model actions. See the [isolated-browser contract](../specs/isolated-browser.md) for temporary-state semantics, restrictions, and environment-specific validation evidence and limits.

## Session retention

```json
{
  "session_retention": {
    "days": 7,
    "records_days": 7
  }
}
```

| Key                              | Type             | Default | Effect                                                                                                                                           |
| -------------------------------- | ---------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| `session_retention.days`         | positive integer | `7`     | Delete a root Session family once every member has been idle for longer than this many days.                                                     |
| `session_retention.records_days` | positive integer | `7`     | Remove Session-owned provider-request, usage, file-change and context-exclusion records after this idle period; skip locally executing Sessions. |

`session_retention` is global-only: the server reads it from the global configuration directory, `YCODING_CONFIG`, and `YCODING_CONFIG_CONTENT`, and ignores it in project configuration, because one SQLite database serves every project. Retention is read when a sweep runs; the first sweep loads it in the background. See [automatic Session retention](./runtime.md#automatic-session-retention) for family scope, exemptions, scheduling, and the cross-process limitation.

`records_days` does not change whole-family deletion under `days` or analytics retention. Exactly the configured idle interval remains retained; cleanup applies only after that boundary. Resuming after record cleanup preserves available ordinary transcript content but cannot replay deleted provider reasoning/tool state or recover expired captured-change and context-exclusion records from analytics. Both keys require integers greater than zero.

## Analytics retention

```json
{
  "analytics_retention": {
    "usage_days": 30,
    "latency_days": 30,
    "incident_days": 30
  }
}
```

| Key                                 | Type             | Default | Effect                                                                                                                  |
| ----------------------------------- | ---------------- | ------- | ----------------------------------------------------------------------------------------------------------------------- |
| `analytics_retention.usage_days`    | positive integer | `30`    | Retain usage analytics by request creation time independently of Session deletion and activity.                         |
| `analytics_retention.latency_days`  | positive integer | `30`    | Retain machine-local latency samples by server receipt time, subject to the existing 10,000-row cap.                    |
| `analytics_retention.incident_days` | positive integer | `30`    | Retain [model incidents](./runtime.md#model-incidents) by incident time independently of Session deletion and activity. |

These keys are global-only and use the global configuration directory, `YCODING_CONFIG`, and `YCODING_CONFIG_CONTENT`; project configuration cannot change them. Each sweep reads current global values. Exactly the configured period remains retained; older facts are eligible for cleanup. Values must be integers greater than zero. Usage and incident cleanup run at startup and hourly in bounded, yielding batches; latency cleanup keeps its startup/read/write/hourly schedule. Provider quota observations remain bounded process-local history and are not persisted by either setting.

## Question lifetime

Required-answer questions, Forms, and task-backed child questions have no elapsed-time expiry or configuration knob. They remain pending until answered, explicitly cancelled, or invalidated by their owning lifecycle. The Session's effective answers mode governs automatic answers; time enables neither and approves no permission or guardrail request.

Question-service requests are process-local. A clean shutdown saves pending Forms owned by bound Sessions for restoration; global Forms and settled Forms do not return. Task-backed child questions retain their durable waiting state. A malformed checkpoint row with a verified Session owner prevents Form access for that owner; startup refuses a damaged checkpoint that cannot be safely attributed.

## Native store space reclamation

The native runtime stores its records in redb. Retention removes eligible records, and reclaim can compact unused pages when the database is exclusively available. An open read snapshot or savepoint can prevent that compaction without blocking the writer or invalidating the snapshot. Apparent file length alone is not a measure of live history or of disk blocks allocated.

## Pruning backup

History pruning has no configuration key. The first file-backed prune requires a verified `<database>.pre-prune-backup` beside the database and free space of at least the apparent database size plus 1 GiB to create it. YCoding writes a consistent snapshot to a private file and verifies the catalog, identity, integrity and rows before publishing the file and `.complete` marker. Keep both files. A backup that cannot be verified does not authorize deletion. Restoring a backup also discards changes made since the snapshot; preserve the current database before any offline recovery.

## Runtime environment variables

Stable operator-facing variables:

| Variable                         | Effect                                                                        |
| -------------------------------- | ----------------------------------------------------------------------------- |
| `YCODING_CONFIG`                 | Explicit runtime config file.                                                 |
| `YCODING_CONFIG_CONTENT`         | Highest-priority inline runtime config.                                       |
| `YCODING_CONFIG_DIR`             | Override global configuration directory.                                      |
| `YCODING_CONFIG_PROJECT_DISABLE` | Disable project config discovery.                                             |
| `YCODING_DISABLE_PROJECT_CONFIG` | Alias for disabling project config discovery.                                 |
| `YCODING_PASSWORD`               | Password for an explicitly connected or standalone server.                    |
| `YCODING_SERVER_PASSWORD`        | Server-password alias.                                                        |
| `YCODING_DB`                     | Override database path.                                                       |
| `YCODING_MODELS_URL`             | Override model catalog URL.                                                   |
| `YCODING_MODELS_PATH`            | Read model catalog from a local file.                                         |
| `YCODING_DISABLE_MODELS_FETCH`   | Disable model-catalog network refresh.                                        |
| `YCODING_DISABLE_AUTOUPDATE`     | Disable update checks.                                                        |
| `YCODING_LOG_LEVEL`              | Logging threshold.                                                            |
| `YCODING_PRINT_LOGS`             | Print logs to the terminal.                                                   |
| `YCODING_CLIENT`                 | Client identity reported by the process.                                      |
| `YCODING_SIMULATE`               | Enable simulation backend behavior.                                           |
| `YCODING_GIT_BASH_PATH`          | Windows Git Bash path.                                                        |
| `YCODING_FILEWATCHER_DISABLE`    | Disable filesystem watcher.                                                   |
| `YCODING_DISABLE_FILEWATCHER`    | Alternate filesystem-watcher disable switch.                                  |
| `YCODING_DISABLE_FFF`            | Disable the FFF filesystem backend.                                           |
| `YCODING_WEBSEARCH_PROVIDER`     | Select web-search provider unless `capabilities.websearch_provider` pins one. |
| `YCODING_TERMINAL`               | Override terminal identity used by shell and PTY behavior.                    |
| `YCODING_REMOTE_URL`             | Relay origin used by the `ycoding remote` commands.                           |

Build, packaging, test, and internal diagnostic variables are not stable end-user configuration. Examples include `YCODING_VERSION`, `YCODING_CHANNEL`, native-library paths, Drive simulation variables, and the internal managed-service startup-error file.

`YCODING_REMOTE_URL` is a relay origin: HTTPS only, except that plain HTTP is accepted for `localhost`, `127.0.0.1`, and `[::1]` development. It must not carry credentials, a query, a fragment, or a path. A `--relay` flag takes precedence over the environment, which takes precedence over the origin stored by `ycoding remote enroll`. Device credentials are bound to the enrolled origin, so an override that changes the origin is refused before any credential is sent.

## Reload behavior

YCoding watches runtime configuration directories and explicit files. Changes are debounced by 100 ms and publish `config.updated`.

Agent, command, plugin, and skill files inside watched `.ycoding` or global config directories reload even when the JSON document list itself is unchanged.

Ecosystem skill roots such as `~/.claude/skills` and `~/.agents/skills` are not watched. Skill files are re-read whenever skills are listed so edits and deletions are still reflected.

Project `ycoding.json`, `ycoding.jsonc`, and `.ycoding` entries are watched only when they existed at the last discovery, so one created afterwards is not detected automatically. The TUI command palette's **Refresh models and providers** command calls `POST /api/provider/refresh` for the current Location. The server rediscovers every configuration source, publishes `config.updated` even when the document list is unchanged, and reruns provider model discovery such as `openai-models` catalogs; the refreshed catalog arrives through `catalog.updated`, and the TUI then reloads that Location's model and provider lists. Environment variables are read by the running server process and do not change through a refresh.

CLI/TUI `cli.json` updates are serialized, written atomically through a temporary file, and preserve existing JSONC comments.

The native Rust TUI (`apps/tui`) reads the same `cli.json` through the shared `ycoding-jsonc` crate. It applies `leader.timeout`, `session.sidebar`, `session.thinking`, `session.scrollbar`, `session.grouping`, `theme.name`, `theme.mode`, `terminal.title`, `animations`, `diffs.wrap`, and `keybinds`, and saves `prompt.editor` and `prompt.paste`. The sidebar toggle saves `session.sidebar`, `/thinking` (alias `/toggle-thinking`) saves `session.thinking`, **Toggle session scrollbar** saves `session.scrollbar`, **Show tool calls individually** / **Group related tool calls** saves `session.grouping` (`none` or `auto`), confirming a theme in `/themes` saves `theme.name`, **Lock theme mode** saves the current `theme.mode`, **Unlock theme mode** saves `theme.mode: "system"`, and **Switch to light mode** / **Switch to dark mode** saves the selected mode, **Disable terminal title** / **Enable terminal title** saves `terminal.title`, **Disable animations** / **Enable animations** saves `animations`, **Disable diff wrapping** / **Enable diff wrapping** saves `diffs.wrap` (`none` or `word`), **Disable file context** / **Enable file context** saves `prompt.editor`, and **Disable paste summary** / **Enable paste summary** saves `prompt.paste` (`full` or `compact`), each with the same atomic, comment-preserving write. With `terminal.title` enabled (the default) the terminal title reads `YC | <Session title>`, truncated to 37 characters and `...` beyond 40, or `YCoding` on Home and for default Session titles; disabling it clears the title once and stops updates. `animations: false` replaces spinner frames with `⋯`. `diffs.wrap: "none"` clips each inline transcript diff line to one row. `prompt.editor` controls editor-context attachment. Paste summaries are a Bun TUI feature. `session.scrollbar: true` narrows the transcript by three columns and draws its scrollbar track; `session.grouping: "none"` renders each exploration tool call on its own row. Prompt stashes share the Bun TUI's `prompt-stash.jsonl` in the YCoding state directory and keep at most 50 entries. A file that is not valid JSONC is never overwritten; the change still applies to the open window and reports `Failed to update CLI config`. The native theme picker lists the built-in themes and renders the selected theme in the chosen dark or light mode; it does not discover custom theme files, and an unknown `theme.name` renders as `ycoding`. Explicit `light` and `dark` modes stay fixed. An unset or `system` mode follows terminal color-mode reports, with dark mode until the terminal reports a mode. **Telemetry: on** / **Telemetry: off** toggles this machine's telemetry consent through the runtime rather than `cli.json`.


In Ratatui's `/diff` viewer, `diffs.tree` controls the file tree, `diffs.single` controls single-patch navigation, and `diffs.view` saves the unified or split preference. Split uses unified layout when the patch area is narrower than 100 columns.

The native TUI honors `keybinds` for `leader`, `app_exit`, `command_list`, `help_show`, `sidebar_toggle`, `session_new`, `session_list`, `session_fork`, `session_rename`, `session_share`, `session_interrupt`, `session_compact`, `session_queued_prompts`, `session_child_first`, `project_members`, `model_list`, `model_cycle_recent`, `model_cycle_recent_reverse`, `model_cycle_favorite`, `model_cycle_favorite_reverse`, `mcp_list`, `agent_list`, `agent_cycle`, `agent_cycle_reverse`, `variant_cycle`, `messages_page_up`, `messages_page_down`, `messages_first`, `messages_last`, `messages_last_user`, `messages_undo`, `messages_redo`, `scrollbar_toggle`, `session_background`, `session_parent`, `session_child_cycle`, `session_child_cycle_reverse`, `session_quick_switch_1` through `session_quick_switch_9`, `prompt_stash`, `prompt_stash_pop`, `prompt_stash_list`, `stash_delete`, `session_find`, `messages_copy`, `messages_line_up`, `messages_line_down`, `messages_half_page_up`, `messages_half_page_down`, `messages_next`, `messages_previous`, `messages_next_user`, `messages_previous_user`, `theme_switch_mode`, `theme_mode_lock`, `terminal_suspend`, `terminal_title_toggle`, `app_toggle_animations`, `app_toggle_file_context`, `app_toggle_diffwrap`, `app_toggle_paste_summary`, and `prompt_steer`. `messages_first`, `messages_last`, and `messages_last_user` act only while the prompt is empty, and `session_parent` and the child-cycle bindings act only from an empty prompt in a subagent Session. Defaults are defined in `apps/tui/src/keymap.rs`. A value is a key string, a key-stroke object, a `{ "key": ... }` binding object, or an array of them; comma-separated strings list alternatives, `<leader>` prefixes a leader sequence, and `"none"` or `false` removes every binding for the command. An override replaces the command's defaults. Unknown command names are ignored, and an entry whose value or any alternative does not parse keeps its default. The native TUI supports single key strokes and leader-prefixed strokes; other multi-stroke sequences never match. Like the Bun TUI, it enables bracketed paste, focus reporting, the kitty keyboard protocol with disambiguated escape codes and alternate keys (`CSI > 5 u`), and xterm `modifyOtherKeys` level 1 while it owns the terminal, and restores them on exit and suspend. It decodes kitty `CSI u` key events (repeats act as presses and releases are ignored), xterm modifier sequences (`CSI 1;<mod> <key>`, `CSI <n>;<mod> ~`, and `CSI 27;<mod>;<code> ~`), Escape-prefixed `alt` strokes, and F1 through F12 (F1 through F35 under the kitty protocol), so `ctrl`, `shift`, `alt`, `super`, and `hyper` combinations, including the default `session_find`, line, half-page, and message-navigation bindings, match whenever the terminal reports them. A terminal without either keyboard protocol sends `ctrl+shift` letters as plain `ctrl` letters and `ctrl+h`, `ctrl+i`, `ctrl+j`, and `ctrl+m` as Backspace, Tab, newline, and Return. `input_newline` defaults to `shift+return`, `ctrl+return`, `alt+return`, and `ctrl+j` in the main composer. The terminal must report a modified Return distinctly. A plain line-feed byte is treated as `ctrl+j`. Other native input surfaces keep their existing newline behavior. `ctrl+d` exits only from an empty prompt. The command palette and the help dialog show the effective bindings. The command palette and native Select dialogs honor single-stroke overrides for dialog.select.prev, dialog.select.next, dialog.select.page_up, dialog.select.page_down, dialog.select.home, dialog.select.end, and dialog.select.submit. Usage report navigation has its own controls. The leader-relative `r` (decision requests), `k` (kill a shell or cancel a subagent), and `⇧u` (usage) shortcuts follow the configured leader key and are not configurable.

The native TUI also accepts single-stroke overrides for `input_move_up`, `input_move_down`, `input_backspace`, and `input_delete` while editing a draft. `dialog.mcp.toggle` controls the selected MCP server. The Approval dialog uses `dialog.autonomous.mode_previous`, `dialog.autonomous.mode_next`, `dialog.autonomous.all_manual`, `dialog.autonomous.all_yolo`, and `dialog.autonomous.all_auto`. Enabling YOLO requires confirmation. In the Approval dialog, `dialog.autonomous.default_save` (S) saves the selected category’s local mode for new root Sessions, and `dialog.autonomous.default_reset` (R) resets that category to Manual. Saving a YOLO default requires its own confirmation. Shell Output uses `shell_output_back` (Escape) and `shell_output_kill` (Ctrl+D) for the selected running shell. Killing a shell requires verification and confirmation.

Use `session_task_pin_toggle` (`p`) to pin or unpin the selected task in the Subagents picker. Use `dialog.move_session.refresh` (Ctrl+R) to reload the Move Session directory list without choosing a destination. Both accept single-stroke overrides.

In Move Session, press `dialog.move_session.delete` (Ctrl+D) twice on the selected Git worktree copy to request removal. If the backend reports that force is required, review the file changes and confirm separately. Cancel is the initial choice. Deleting the current copy requires a known project checkout to return to.

In Move Session for an existing project-bound Session, `dialog.move_session.new` (Ctrl+M) opens the copy-name prompt. Use `dialog.project_copy.generate` (Tab) to replace the name with a generated adjective and noun. Terminals that report Ctrl+M as Return keep the directory selection action. Configure a distinct override in those terminals.

The command autocomplete popup accepts `prompt.autocomplete.prev`, `prompt.autocomplete.next`, `prompt.autocomplete.hide`, `prompt.autocomplete.select`, and `prompt.autocomplete.complete`. The main composer submits with `input_submit` (Return) or `prompt_submit` (unbound by default). An open autocomplete popup handles selection and completion before the composer can submit. These controls accept a single stroke or a leader-prefixed stroke.

The native main composer accepts `input_word_forward`, `input_word_backward`, and `input_delete_word_forward`. Word movement recognizes punctuation, Unicode spaces, and transitions between ASCII and CJK words. Movement and deletion treat each image, compact-paste, and editor-reference marker as one unit. In a nonempty draft, `input_buffer_home` and `input_buffer_end` move to the beginning or end of the whole draft, and `input_delete_line` removes the current logical line and its separator. Home and End can still navigate the transcript from an empty draft. The `input_visual_line_home` and `input_visual_line_end` bindings move to the edge of the draft’s current wrapped row using the composer width.

The main composer’s `input_select_left` and `input_select_right` bindings extend a selection by grapheme or by a complete attachment marker. `input_select_all` selects the whole draft. Shift+Left, Shift+Right, and Super+A are the respective defaults. Use `input_select_line_home` and `input_select_line_end` (Ctrl+Shift+A/E) to extend to the logical line edge, or `input_select_buffer_home` and `input_select_buffer_end` (Shift+Home/End) to extend to the draft edge. Press the logical-line shortcut again at the edge to extend into the adjoining line. Use `input_select_word_forward` and `input_select_word_backward` (Alt+Shift+F/B or Alt+Shift+Right/Left) to extend by word. Use `input_select_up` and `input_select_down` (Shift+Up/Down) to extend across displayed rows, retaining the desired column through shorter rows. Use `input_select_visual_line_home` and `input_select_visual_line_end` (Alt+Shift+A/E) to extend to the visible row edges. The composer wraps at word boundaries and breaks words wider than a row at grapheme boundaries. Plain horizontal movement collapses the selection to its corresponding edge. Typing or pasting replaces the selection, while Backspace or Delete removes it.

The main composer’s `input_undo` and `input_redo` bindings reverse local draft edits, including attachment staging and deletion. Replacing or clearing the draft resets its edit history, including when submission releases the draft. Changing Sessions also resets the edit history. The editor retains up to 50 changes per direction and bounds retained attachment and text data.

The native composer uses `history_previous` (Up) and `history_next` (Down). At the beginning or end of the draft, these keys recall up to 50 loaded, consumed text-only prompts in the current Session. Recall leaves unsent text and attachments in place. It uses the loaded transcript and does not create a separate persistent prompt-history file.

Native palette commands also honor `docs_open`, `diff_open`, `editor_open`, `theme_list`, `status_view`, `debug_view`, `session_export`, `session_copy`, `session_move`, `session_timeline`, `provider_connect`, `variant_list`, `display_thinking`, and `prompt_skills`. Session-only commands remain unavailable from Home.

The Ratatui Session picker accepts single-stroke overrides for `session_archive`, `session_delete`, `session_pin_toggle`, and `session_rename`. Its archive prompt and second-press delete guard still apply. The diff viewer accepts single-stroke overrides for `diff_close`, `diff_toggle`, `diff_expand`, `diff_expand_all`, `diff_collapse`, `diff_switch_focus`, `diff_next_hunk`, `diff_previous_hunk`, `diff_next_file`, `diff_previous_file`, `diff_toggle_file_tree`, `diff_single_patch`, `diff_switch_source`, and `diff_toggle_view`. Shift+Tab remains a reverse focus alias. The source chooser keeps its own keys.

The native Workspaces route honors `workspaces.back`, `workspaces.open`, `workspaces.delete`, `workspaces.forget`, and `workspaces.refresh`. It shows their effective shortcuts on screen. Its default Ctrl+X opens the workspace forget confirmation while this route is active. The leader retains its normal shortcuts outside Workspaces.

## Troubleshooting

- Unparsable JSON/JSONC skips the affected document and logs `ignored config file with invalid JSON`. For parsed documents, removed or unknown keys and schema-invalid units are dropped individually, with one `recovered config item` warning each. Invalid permission rules become action-wide or scope-wide denies; invalid `guardrails` values keep guardrails enabled with default limits. Inspect `GET /api/config/diagnostics` or the TUI Status dialog for the document path, JSON path, reason, message, and `fails closed` marker. The TUI also shows an error toast when a diagnostic is loaded.
- A missing `{file:...}` reference fails configuration loading for that Location and surfaces as a configuration error; it does not skip only that document.
- `instructions` is accepted but currently inactive; use `AGENTS.md` or skills.
- `tui.json`, `kv.json`, `config.json`, and project `.ycoding/tui.json` are not read.
- A managed-service port conflict is not fixed by deleting session data. Change the channel service config port or use `ycoding --standalone`.
- Run with `--log-level all` and `YCODING_PRINT_LOGS=1` when investigating configuration discovery.
- A Location builds its services lazily, per request, and a later request that needs more services extends the same Location. Each build step writes one `location services booted` log line with the Location `directory`, `workspaceID`, that step's `durationMs`, and a `stages` map of construction milliseconds for only the services that step built; use it to identify a slow Location build stage. A request whose services are already built writes no line. Building or releasing a Location publishes no `catalog.updated`, `agent.updated`, `command.updated`, `skill.updated`, `reference.updated`, `integration.updated`, or `plugin.*` events, including changes made by the Location's first plugin generation. The first account model inventory load (Cursor, GitHub Copilot, and ChatGPT Daybreak discovery) and each MCP server's first prompt list arrive after the build without blocking it; they publish `catalog.updated` or `command.updated` only when a client has already read that Location's model or provider endpoints, or its command list, since the Location was loaded. Later changes publish as usual, and a catalog rebuild that leaves the catalog unchanged publishes nothing. The agent, command, skill, and reference lists wait for the first plugin generation attempt to finish. Reading `coordination.settings` rereads the global configuration and publishes `config.updated` only when it changed.

## Inbound task MCP

`ycoding mcp serve` is an opt-in localhost task endpoint with an external OAuth issuer, JWKS URL, exact public resource URL, and one approved subject. It is separate from configured outbound MCP servers and from the primary API listener. See [Task MCP configuration and Cloudflare Tunnel setup](./task-mcp.md) for all flags, access controls, limits, and lifecycle behavior.
