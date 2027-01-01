# Configuration reference

This document is the canonical configuration reference for the current YCoding repository. It is derived from the live Schema and runtime discovery code.

## Configure by task

Provider usage reads may retrieve credit balances: OpenAI API keys use an undocumented legacy credit-grants endpoint returning aggregate API credits, while managed Claude Code accounts use the OAuth profile and organization prepaid endpoints. These reads are best effort and may be unauthorized or unsupported. USD balances are separate from subscription quotas, extra-usage spend, and locally recorded usage; absent balances remain unreported.

| Task                                      | Read                                                                                                                                                                       |
| ----------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Choose which configuration wins           | [Discovery and precedence](#runtime-configuration-discovery-and-precedence), [JSON/JSONC](#json-and-jsonc-behavior).                                                       |
| Connect an account and choose a model     | [Providers and models](#providers-and-models), [profiles](#provider-profiles), [Claude Code accounts](#claude-code-account-profiles), [model selectors](#model-selectors). |
| Check optional media support              | [Subscription media](#subscription-media), [media permissions](#media-permissions), [tool examples](./repository-resources.md#subscription-media-tools). |
| Control agent authority                   | [Permissions](#permissions), [agents](#agents), [guardrails](#guardrail-configuration-and-custom-files).                                                                   |
| Extend repository behavior                | [Commands](#commands), [skills and instructions](#skills-and-ambient-instructions), [plugins](#plugins-and-hooks), [MCP](#mcp).                                            |
| Turn capabilities off for an evaluation   | [Capability toggles](#capability-toggles), [isolated runs](#per-run-configuration-and-isolated-runs).                                                                      |
| Manage context and knowledge              | [Compaction](#compaction-and-experimental-settings), [workspace memory](#workspace-memory), [provider efficiency](#provider-efficiency).                                   |
| Adjust presentation and service operation | [CLI/TUI](#clitui-configuration), [managed service](#managed-service-configuration).                                                                                       |

Runtime settings belong in `ycoding.json` or `ycoding.jsonc`; terminal preferences belong in `cli.json`. These surfaces do not substitute for each other.

For a [local app-server connection](./executor-bridge.md#local-app-server), pass the matching service registration to `native-executor --registration`, select one directory with `--workspace`, and choose stdio or a private Unix socket with `--listen`. These are process arguments, not keys in `ycoding.json`.

## Workspace memory

The `memory` runtime object enables explicit repository-memory and shared-knowledge operations. It defaults to `enabled: true`, `max_concept_bytes: 65536`, `max_bundle_bytes: 8388608`, and `max_concepts: 1000`. Its optional `path` selects the managed base instead of `<YCoding data directory>/memory`; `~/` uses the user home and relative paths use the repository's main checkout, or the current Location outside Git. Fields merge independently in normal configuration order.

Setting `enabled: false` preserves existing files. Enabling memory does not create storage or extract transcripts. When memory is enabled and a request includes the `memory` tool, the runner recalls repository concepts into the request under the permission rule (`apps/core/src/session/runner/mod.rs:2695`); see [automatic recall](./memory.md#automatic-recall) and the [permission boundary](./memory.md#permission-boundary). See [Workspace knowledge memory](./memory.md) for examples, workspace identity, permissions, update conflicts, retrieval bounds, and offline graph use.

Model installation is explicit. Use [profile controls](./cue-retrieval.md#profile-controls) for status, offline indexing, pause and resume. The [activation checks](./cue-retrieval.md#profile-evidence-and-activation) require matching evidence before a staged profile can replace the current one. Search never downloads weights.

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

| Purpose                        | Base                                                                 |
| ------------------------------ | -------------------------------------------------------------------- |
| Configuration                  | `$XDG_CONFIG_HOME/ycoding`, or `~/.ycoding/config`                    |
| State and service registration | `$XDG_STATE_HOME/ycoding`, or `~/.ycoding/state`                      |
| Data and logs                  | `$XDG_DATA_HOME/ycoding`, or `~/.ycoding/data`                        |
| Cache                          | `$XDG_CACHE_HOME/ycoding`, or `~/.ycoding/cache`                      |

When an `XDG_*_HOME` variable is unset or empty, its directory falls back to `~/.ycoding`. The beta channel uses `~/.ycoding/beta/{config,state,data,cache}`, and its XDG overrides use `$XDG_*_HOME/ycoding-beta`. On startup YCoding automatically migrates the legacy `~/.config/ycoding`, `~/.local/state/ycoding`, `~/.local/share/ycoding` and `~/.cache/ycoding` directories to these defaults.

Migration does not follow symlinked directory paths below the home directory. It holds the legacy store and service leases during the move; stop any legacy runtime before retrying. When source and destination are on different filesystems, YCoding stages each copy privately and publishes it before removing the original. A failed copy leaves the original in place. A merge keeps conflicting files at both locations unless the destination is a default seed.

`YCODING_CONFIG_DIR` overrides the global configuration directory used by the process.

### Native Interaction helper

On macOS, the runtime resolves `YCoding Interaction.app` beside the frontend executable it was started with (`apps/runtime/src/launch.rs:24`, `apps/core/src/platform/interaction/macos.rs:18`). The helper must match the pinned YCoding release certificate and its bundle identifier `app.ycoding.interaction`; there is no runtime path or trust override. The Chrome extension connection is available only on `127.0.0.1` and only if the helper passes its startup check. Choose **Connect** in the Chrome extension to pair a profile. The signed helper checks Accessibility when attaching to a Mac window. Missing access stops the request without opening a system dialog. In **System Settings > Privacy & Security > Accessibility**, allow **YCoding Interaction** and request the window again. An earlier grant for the `ycoding` CLI is not a substitute for the helper's own access. The startup check and Chrome profile pairing do not request Accessibility. See [Chrome setup](./browser-extension.md#connect-chrome) for setup and [Session Interaction](../specs/interaction.md) for approval and control.

The release archive carries `YCoding Interaction.app` and `ycoding-chrome-extension` beside `ycoding`; see [packaging and installation](./computer-use.md#packaging-and-installation). A source build compiles the Interaction app with `script/build-interaction-macos.ts`.

On POSIX systems, YCoding creates a missing log directory with owner-only permissions and restricts the active log file to mode `0600`. An existing log directory must be owned by the current user and inaccessible to group and other users. Startup preserves its mode and existing logs. If the directory is unsafe, startup continues with diagnostic logging disabled and reports how the directory must be secured to resume logging. The same directory holds `crash.log`, the bounded fatal-panic record of the native processes ([crash records](./runtime.md#crash-records)).

The runtime's remote connector logs `remote connector failed` at warning level with a fixed `cause` (`authorization_rejected`, `setup_failed`, or `startup_failed`), the startup `stage` (`inventory`, `credentials`, or `socket`), and, for a server or transport failure, a `kind` (`apps/runtime/src/connector/transport.rs:409`). The entries carry no raw error text, URLs, paths, credentials, bearer tokens, or frame payloads.

When `$XDG_CONFIG_HOME` is unset, the global JSONC source is `~/.ycoding/config/ycoding.jsonc`. Compaction helper selection reads the merged runtime configuration from this normal discovery chain; it does not use a separate helper-only configuration file.

On startup the native runtime creates any missing standard directories in the global config root: `agents/`, `commands/`, `guardrails/`, `plugins/`, `prompts/` and `skills/`. It restores only missing mandatory files: `ycoding.jsonc`, the five shared prompts, `prompts/base.md`, the built-in role definitions in `agents/` and the default guardrail rules. The bundled commands are written on the first setup only (no `ycoding.json` or `ycoding.jsonc` yet), so a deleted command stays deleted. Startup never rewrites, moves or archives an existing file. Anything already at `ycoding.json` or `ycoding.jsonc`, a link that leads nowhere included, counts as that file: nothing is written there, and the start is not a first setup. Model-family prompts are read from the program unless a file overrides them. See [built-in role prompts](./repository-resources.md#built-in-role-prompts) for the Markdown layout. Startup reports any invalid required path or failed creation. Startup without a `harness` object leaves adaptation off. New shipped texts reach an existing config folder only through [`ycoding config update`](#update-shipped-prompts-agents-and-commands).

## Runtime configuration discovery and precedence

Configuration entries are assembled from lowest to highest priority. For scalar values, the latest document that defines the field wins. Agents, commands, providers, plugins, permissions, and similar domains apply their own ordered merge behavior.

The document order is:

1. Global `ycoding.json`.
2. Global `ycoding.jsonc`.
3. The file named by `YCODING_CONFIG`, when set.
4. Direct `ycoding.json` and `ycoding.jsonc` files discovered from broad ancestors toward the current working directory.
5. `ycoding.json` and `ycoding.jsonc` inside project `.ycoding` directories, from broad ancestors toward the current working directory. Discovery excludes a `.ycoding` directory containing global runtime roots; global configuration enters through the first two layers.
6. Authenticated well-known integration configuration.
7. `YCODING_CONFIG_CONTENT`, which has the highest priority.

Example order:

```text
global -> explicit file -> project -> inline content
```

Within one directory, `ycoding.jsonc` is loaded after `ycoding.json` and therefore has higher priority for fields it defines.

Project discovery walks upward from the current directory. It is not limited to the detected project root. Set `YCODING_CONFIG_PROJECT_DISABLE=true` or `YCODING_DISABLE_PROJECT_CONFIG=true` to disable project discovery.

## JSON and JSONC behavior

When a nested object spans several lines but closes on the same line as its last value, the editor inserts a new sibling on a separate line. Only spaces and tabs are reused for indentation.

Both JSON and JSONC support:

- `//` comments;
- trailing commas;
- unknown properties, which are dropped individually with diagnostics;
- `$schema` metadata;
- environment substitution with `{env:NAME}`;
- file substitution with `{file:path}`.

A settings document is skipped as a whole when it is not valid JSON/JSONC, cannot be read (a dangling link, a looping link, a folder in its place or no read permission), or has a `{file:...}` reference that cannot be read; [unknown rules](#unknown-rules) then apply. A project `.ycoding`, `.claude` or `.agents` link that loops is left out and named the same way, and the project opens. A global document that cannot be read is never replaced: startup leaves it as it is, and saving a setting into it fails. For a parsed document, the runtime drops removed or unknown keys and the smallest schema-invalid unit, preserving unrelated settings. Invalid named MCP server, provider, command, or reference values drop only that entry; invalid agent fields are dropped individually when the agent remains structurally valid. Invalid permission rules fail closed: a readable nonempty action is denied on every resource, and an unreadable action or non-array ruleset denies every action in that global or agent ruleset. Valid rules retain their order, followed by the recovered denies, so later rules in the same ruleset cannot override recovery; normal precedence between configuration scopes is unchanged. Any invalid `guardrails` value becomes `{ "enabled": true }`, using default limits. The runtime logs `ignored config file with invalid JSON` for skipped documents and one `recovered config item` warning per dropped or fail-closed item. The Location-scoped `config.diagnostics` operation returns the document `path`, `reason`, and short `message`, plus `jsonPath` for parsed items and `failClosed: true` for security recovery. The TUI shows an error toast for a skipped document and lists diagnostics under Configuration in Status, with wrapping JSON-path/message details and a `fails closed` marker.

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

Missing environment variables become an empty string. A `{file:...}` reference that cannot be read skips the document that holds it; the start goes on and the diagnostic names the document and the reference.

### Unknown rules

A skipped document, or an agent file that cannot be read or parsed, may have held a deny. Until it is fixed and the configuration is reloaded:

- every tool that a rule would allow asks first, reads included; configured denies stay. `todowrite`, `question`, `goal` and `task_complete` do not ask,
- permissions and guardrails act as Manual, whatever the Session is set to, and guardrails stay enabled,
- saved project rules and earlier approvals are not used. An approval typed while a file is broken counts for that Session and its subagents, in memory only,
- hidden helpers and automatic recall skip what would ask, as they do for any `ask`.

The `invalid-json` diagnostic names the file and the cause. An unreadable or invalid guardrail rule file keeps asking for every action that changes something and is never approved automatically.

The configuration JSON Schema is the checked-in file `script/ycoding.schema.json`, which `script/build-web-assets.ts` copies into the public web build. Its public endpoint is [`https://ycoding.althenia.app/ycoding.schema.json`](https://ycoding.althenia.app/ycoding.schema.json). Publish the built web assets before using the endpoint.

After deployment, use the endpoint in `ycoding.jsonc` for editor validation:

```jsonc
{
  "$schema": "https://ycoding.althenia.app/ycoding.schema.json",
}
```

Use the generated YCoding schema endpoint rather than a different product's schema.

## Capability toggles

The `capabilities` object controls runtime capability availability so a Session sees exactly the instructions, skills, tools, and integrations a run intends, for example an evaluation without `AGENTS.md`, with one skill, or without MCP. Every field is optional; an omitted field keeps its documented default. The object works in every configuration layer, including global and project files, `YCODING_CONFIG`, and `YCODING_CONFIG_CONTENT`. Each leaf field is last-wins across layers in the normal [precedence](#runtime-configuration-discovery-and-precedence) order, and a list replaces the list from a lower layer instead of merging with it.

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

Built-in tool names are `decision`, `edit`, `glob`, `goal`, `grep`, `interaction`, `lsp`, `memory`, `patch`, `project`, `question`, `read`, `session_control`, `shell`, `skill`, `subagent`, `subagent_control`, `subagent_report`, `task_complete`, `todowrite`, `webfetch`, `websearch`, `worktree`, and `write`. Only a runtime compiled with the non-default `subscription-media` feature registers `image_gen` and `video_gen`. MCP tools are named `<server>_<tool>` with characters other than letters, digits, `_`, and `-` replaced by `_`, so `"deny": ["github_*"]` hides one server's tools; plugin tools use their registered name or `<namespace>_<tool>`. CodeMode's `execute` wrapper is shown whenever at least one CodeMode tool remains; it is hidden only by `enabled: false` or an explicit deny, and `allow` lists need not name it. Tool toggles filter the same catalog that permission rules filter: a tool also disappears when an effective permission wholly denies its action.

A built-in instruction block that describes a tool is omitted while the selected agent cannot call that tool, whether a capability toggle hides it, a permission or Session ceiling wholly denies it, or the subagent mode removes it: `subagent-reuse` needs `subagent`, `shell-memory` needs `shell`, `decision-input` needs `question`, `decision-use` needs `decision`, `task-completion` needs `task_complete`, and `memory` needs `memory` and `memory.enabled`. `model-guidance` has no tool dependency; turning it off hides the model's [incident guidance](./runtime.md#model-incidents) and reports `enabled: false` for that Location. MCP server instructions follow the same rule for the server's tools and `execute`.

`human-input` is not a supported built-in instruction selector. Configuration using it is invalid; YCoding does not alias it or rewrite external configuration. Use `decision-input`.

Toggles are evaluated per Location, so a main Session and its subagents in the same Location see the same capabilities, and `YCODING_CONFIG_CONTENT` or `--config` applies to every Location of that server. MCP toggles, like `mcp.servers`, are read when a Location's services boot; other toggles follow configuration reloads and apply from the next model step or tool call. A block that is turned off during a Session is removed from its instruction state. Toggles narrow capabilities only: they never grant a permission, and a skill or tool hidden by a toggle cannot be loaded or called by explicit ID.

### Per-run configuration and isolated runs

The `ycoding` executable has no `run` command, so it has no `--config`, `--isolated`, `--model`, `--permissions`, `--guardrails` or `--answers` flag. A private runtime (`ycoding --standalone`, `ycoding api --standalone <operation>`, `ycoding mcp --standalone`) is a `ycoding-runtime serve --stdio` child process that inherits the caller's environment (`apps/tui/src/launch.rs:591`, `apps/runtime/src/launch.rs:417`). These variables give it its own configuration and store:

| Variable | Effect |
| --- | --- |
| `YCODING_CONFIG_CONTENT` | A JSON/JSONC runtime configuration document with the highest priority (see [discovery and precedence](#runtime-configuration-discovery-and-precedence)). |
| `YCODING_CONFIG` | The path of one JSON/JSONC configuration file, loaded after the global documents. |
| `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `YCODING_CONFIG_DIR` | Relocate the global directories, including the data directory that holds the store (`apps/runtime/src/launch.rs:420`). |
| `YCODING_DB` | A store file name resolved from the data directory, or `:memory:` for a disposable store with no persisted Sessions (`apps/runtime/src/launch.rs:1940`). |

A `:memory:` store holds no stored provider credentials. Each such run starts with no Sessions, so `-c` and `-s` find nothing from earlier runs.

```sh
YCODING_DB=:memory: YCODING_CONFIG=/absolute/path/eval.jsonc ycoding --standalone
```

### JSON run output

The `ycoding` executable has no `run` command and no `--format json` output, so the `step_start`, `step_finish` and `run_finish` records do not exist. Machine-readable output comes from `ycoding api <operation>`, which prints one JSON value per call (and one `data: <json>` block per event for an event-stream operation), and from `ycoding decision list --json` and `ycoding decision watch --json` (`apps/tui/src/api.rs:405`). Read Session events with `ycoding api session.log --param sessionID=<id> --param follow=false`; read usage with `ycoding api usage.report` or `ycoding api usage.get`.

## Terminal installation and commands

The terminal executable `ycoding` and the runtime executable `ycoding-runtime` accept these commands.

| Command | Purpose | Source |
| --- | --- | --- |
| `ycoding [--server <url> \| --standalone \| --managed] [-c \| -s <session>] [--workspace <id>] [directory]` | Open the interactive terminal interface on the managed runtime (default), an explicit endpoint, or a private runtime. `-h` and `-V` print help and the version without a backend. | `apps/tui/src/main.rs:141`, `apps/tui/src/launch.rs:9` |
| `ycoding service <start\|stop\|restart\|status\|compact>` | Control the managed background runtime and offline store compaction (macOS and Linux). | `apps/tui/src/launch/unix/service.rs:13` |
| `ycoding config <update\|restore>` | Bring the prompts, agents and commands in the global config folder to the shipped version, or put the previous files back (macOS and Linux). | `apps/tui/src/launch/unix/config.rs` |
| `ycoding update [--version <version>] [-f \| --force]` | Replace the installer-managed installation with a verified release (with TTY progress bar on `stderr`), then restart an idle managed runtime or force reinstall and restart regardless with `-f`/`--force` (macOS and Linux). | `apps/tui/src/launch/unix/update.rs` |
| `ycoding api [--server <url> \| --standalone] [--param key=value] [-d <json>] [-H <name:value>] <operation>` | Call one v5 operation and print its result as JSON. | `apps/tui/src/api.rs:166` |
| `ycoding decision <list\|watch>` | List pending decisions or observe a Session family. | `apps/tui/src/decision_cli/command.rs` |
| `ycoding mcp [--stdio] [--server <url> \| --standalone]` | Bridge MCP stdio to the runtime's `POST /mcp`. | `apps/tui/src/mcp_stdio.rs:13` |
| `ycoding remote [--server <url> \| --standalone] <enroll\|connect\|disconnect\|status\|sessions>` | Enroll this machine with a relay and control its remote connection (macOS and Linux); see [Remote access](#remote-access). | `apps/tui/src/remote_cli.rs` |
| `ycoding-runtime [serve] [--hostname <host>] [--port <port>] [--service \| --stdio] [--cors <origin>] [--meeting] [--frontend-executable <path>] [--paths]` | Run the runtime. | `apps/runtime/src/launch.rs:38` |
| `ycoding-runtime harness status\|restore\|report\|validate\|adopt\|rollback\|plugin-init` | Inspect lessons and maintain harness resources. | `apps/runtime/src/launch.rs` |
| `ycoding-runtime harness preview\|start\|results\|cancel\|revert` | [Inspect or control a rebuild-planning trial](./harness.md#operator-commands). Starting one requires explicit trial opt-in and can use provider quota. | `apps/runtime/src/launch.rs` |
| `ycoding-runtime harness discover\|learning\|revert-learning` | Compare local source checks, inspect Learning or restore the previous learning policy. `discover` needs trial opt-in. | `apps/runtime/src/launch.rs` |

The `ycoding` executable has no `run`, `serve`, `dots`, `coordination`, `meeting`, `keep-awake` or `desktop-bridge` command, no `mcp serve` form, and no one-shot `--model <model> "prompt"` mode: its parser accepts only the flags above and one optional directory. A positional argument that is not an existing directory fails with `"<name>" is not a ycoding command or an existing directory`, and an existing non-directory fails with `"<name>" is not a directory`, before the terminal check. The operations behind several of those names exist as v5 operations, which `ycoding api` calls by name: `ycoding api keepAwake.get`, `ycoding api coordination.list`, `ycoding api dots.threads`. The operation names are the entries of `apps/tui/assets/cli-surface.json`. `/system` opens the System overview with every management page, and `/machines` opens the Machine manager. Terminal slash commands such as `/connect`, `/pair`, `/dots`, `/keep-awake`, `/defer`, `/goal`, `/always-ask`, `/approve-for-me`, `/auto` and `/sandbox` are listed in `apps/tui/src/palette.rs`.

The [0.5.0-alpha.7 installer](./releases/v0.5.0-alpha.7.md) supports Apple Silicon only. It uses the same store format as [alpha.1](./releases/v0.5.0-alpha.1.md), [alpha.2](./releases/v0.5.0-alpha.2.md), [alpha.3](./releases/v0.5.0-alpha.3.md), [alpha.4](./releases/v0.5.0-alpha.4.md), [alpha.5](./releases/v0.5.0-alpha.5.md) and [alpha.6](./releases/v0.5.0-alpha.6.md). On [Linux x64](./ubuntu.md), use 0.4.3-alpha.3. The Linux archive includes the terminal, runtime and Chrome host without Desktop. Linux needs a processor with AVX and glibc 2.38 or newer; the installer and `ycoding update` refuse another machine before changing anything and say why. On Apple Silicon, for combined releases including v0.1.0, it installs `~/Applications/YCoding Desktop.app` and the terminal installation from one release. Set `YCODING_DESKTOP_APP` to an absolute path ending in `/YCoding Desktop.app` to replace the Desktop installed there instead; its parent must be owned by you or by the system, as `/Applications` is. It checks both archives against the same checksum manifest, verifies the signed app and requires identical runtime bytes. To install only the terminal and its runtime, run `sh install.sh --cli-only` with the downloaded installer. Terminal updates (`ycoding update` and `/update`) find an installed `YCoding Desktop.app` in `YCODING_DESKTOP_APP`, else in `~/Applications` and replace it together with the terminal and runtime; a terminal-only installation uses `--cli-only`. A temporarily missing app during recovery does not turn a combined installation into a terminal-only one. A Desktop whose release differs from the selected one counts as out of date, so `ycoding update` brings it to the installed release even when the terminal is current. A running Desktop notices the replaced bundle within a minute and restarts onto it once no work or unsaved draft defers it.

On a new installation, `curl -fsSL https://ycoding.althenia.app/install.sh | sh` selects the newest stable Rust release and installs a checksum-verified executable in `~/.ycoding/bin`. It stops if no stable Rust release is available. The installer refuses to replace a Bun executable or start over when it finds Bun data without a Rust store. Leave an existing Bun installation in place or run `sh install.sh --replace-bun` for a clean Rust install that leaves Bun data on disk. Run these commands with the downloaded installer. Installation does not require a separate Bun runtime. The installer adds the binary directory to PATH only when needed; unsupported shells receive manual PATH guidance.

The installer places `ycoding` (the archive's `ycoding-native`) and the sibling `ycoding-runtime` in `~/.ycoding/bin`, together with the Interaction app and the Chrome extension for releases that include them (`script/install.sh:368`, `script/install.sh:599`). The installer-managed Apple Silicon TUI checks for newer stable releases in the background. Set `autoupdate: false` in the global `ycoding.json` or `ycoding.jsonc`, or `YCODING_DISABLE_AUTOUPDATE=1` in the process environment, to suppress automatic checks. A global settings file that cannot be read or parsed suppresses them too. The default, `true` and `"notify"` only notify. Choose **Check for updates** in the command palette or type `/update` to check manually. When an update is available, select its footer notice or use `/update` again to review and confirm the exact version. The embedded installer verifies the release and replaces the local installation without restarting the running service. Reopen YCoding after current work finishes to use the new version.

`ycoding update` runs the copy of `script/install.sh` compiled into the executable, so every update passes the same checksum, archive inventory, pinned designated requirement, receipt and rollback checks as a fresh install, and no downloaded script is executed. When `stderr` is a TTY it renders a single-line progress bar across release check, checksums, download, verification, extraction, signatures, install, and server restart; non-TTY `stderr` emits no progress escape sequences. The shell installer and `ycoding update` automatically migrate verified legacy `~/.local/bin` installations to `~/.ycoding/bin` when no new executable exists. It works only when the running executable is the installer-managed `$HOME/.ycoding/bin/ycoding` or the eligible legacy executable; any other copy, such as a development build, reports that self-update is unavailable. It first runs the installer with `--check`, which prints the version recorded in a verified release receipt (`-` when the receipt or its digests do not match) and the selected release, and exits before any download. Without `--version` or `--force`, the installer selects the newest stable `v*` release from `releases?per_page=20`, and the update proceeds only when it is newer than the installed version, except that a legacy installation also migrates when the selected release is the installed version; otherwise it reports that the installation is up to date or newer and downloads nothing. An older release is never installed this way, at either path. `--version <version>` selects a published release subject to platform and store compatibility. `-f` / `--force` reinstalls a compatible release even when the selected version matches or is older than the installed version, and runs `ycoding service restart` regardless of whether the server is stopped, idle, busy, or uncheckable. A failed verification or replacement leaves the previous installation in place and exits with status 1. After a non-forced replacement it reads `session.outstanding` from the registered managed runtime: with none running it reports that there is nothing to restart; with no running Session work it restarts the runtime through the newly installed `ycoding service restart`; with running work or an unreadable status it leaves the runtime running and asks for `ycoding service restart` later. A failed restart keeps the update installed and exits with status 1.

On macOS, when the selected version matches and neither migration nor `--force` applies, `ycoding update` also runs the embedded installer’s `--repair-chrome-host` mode. It adds missing [Chrome host registrations](./browser-extension.md#service-address-discovery) without changing executables or restarting the service. A repair failure warns without failing the version check. For an older CLI, run `sh install.sh --repair-chrome-host` with the current downloaded script. That standalone command performs no network request and exits nonzero on verification or registration failure. `--check` remains read-only.

### Numbered alpha updates

On Apple Silicon, close the clients and run `ycoding service stop`. Keep the old programs and an independent [backup of the closed store](#core-store-downgrade) together. To opt in, run `ycoding update --version 0.5.0-alpha.7` from a managed alpha.1 through alpha.6 installation. For a new installation or to replace a local build with the same version, use the [tagged installer](../README.md#quick-start). Automatic checks select stable releases only. Opening a store from before 0.5.0-alpha.1 upgrades the Usage format. Never point those older binaries at the upgraded store.

### Interrupted Mac updates

Repeat the same versioned command with the same `YCODING_DESKTOP_APP` setting. A combined install checks both the terminal and Desktop, including the saved receipts for a replacement in progress. If the old launcher is missing or cannot resume, run the full installer:

```sh
curl -fsSL https://raw.githubusercontent.com/Althenia/ycoding/v0.5.0-alpha.7/script/install.sh | YCODING_VERSION=0.5.0-alpha.7 sh
```

Use `--cli-only` only for a terminal-only installation. Do not add `--force` to finish a replacement. A staged release or a higher-numbered backup cannot make an incompatible downgrade safe. To return to a version before 0.5.0-alpha.1, stop the service and restore the original programs with their matching pre-upgrade data. Keep the newer store separate so work since the upgrade is not lost.

### Service commands

The native macOS and Linux CLI supports `ycoding service <start|stop|restart|status|compact>`. These commands use the installed sibling runtime, the compiled channel and the current user's YCoding state directory. Run `ycoding service --help` for usage.

- `start` waits for authenticated readiness and reuses an already-running owner, including one from another version.
- `status` reports the running endpoint and PID, a stopped service, or a startup or ownership error.
- `stop` asks the verified local owner to shut down gracefully. Repeated stops succeed. A valid registration pointing to a refused connection counts as stopped once the service lease is free.
- `restart` starts a stopped service, or stops the verified owner before launching its replacement against the same store. Stopping the service interrupts executing Sessions and disconnects clients sharing that service. Let active work finish first.

The CLI verifies the authenticated instance ID, version, PID and local service lease. On Linux it checks the owner's open files through procfs. On macOS it uses the system `lsof`. A malformed registration, conflicting owner, authentication failure or unconfirmed shutdown produces an error. Commands return 0 on success, 1 for runtime failures and 2 for invalid usage.

The managed service is `ycoding-runtime serve --service` and a private runtime is `ycoding-runtime serve --stdio`; the terminal starts either as a child process next to its own executable (`apps/tui/src/launch.rs:198`, `apps/tui/src/launch.rs:431`, `apps/tui/src/launch.rs:591`). A private runtime prints one JSON readiness line and stops when its stdin closes (`apps/runtime/src/launch.rs:50`). Disconnecting a client from a shared or explicitly selected server does not stop that server.

Native readiness covers store validation and any required upgrade, listener setup, and recovery of durable Session and Project state. Reading Session inventory does not initialize Location services or connect to their MCP servers. Startup restores saved pending Forms before serving requests. Retention sweeps, Session cleanup, latency housekeeping, and opening and rebuilding the analytics mirror run after readiness. Startup logs report time, current resident memory, and peak resident memory for each phase. If a platform cannot report a memory measurement, the log records its status instead. Maintenance failures are logged separately from readiness.

The terminal looks for `ycoding-runtime` beside its own executable and fails startup when it is missing (`apps/tui/src/launch.rs:198`).

The runtime keeps Sessions in one redb file in the data directory: `core.redb` for the `latest` and `prod` channels, `ycoding.redb` for the beta channel, and `ycoding-<channel>.redb` for other channels (`apps/runtime/src/launch.rs:1956`). The `ycoding` executable starts its runtime on the `latest` channel unless it was built with another `YCODING_CHANNEL`; `ycoding-runtime` started directly without `YCODING_CHANNEL` uses the `local` channel. `YCODING_DISABLE_CHANNEL_DB=1` or `true` selects the stable name for a named channel; beta keeps its own slot. `YCODING_DB` selects an explicit store file (a relative name resolves from the data directory) or `:memory:` (`apps/runtime/src/launch.rs:1940`). The Bun-edition importer in `apps/store/src/bun_import.rs` has no caller in the workspace, so the runtime imports no Bun data.

Native Store commits save redb's allocator state so recovery can reopen the last committed state without rebuilding the allocator. Startup recovers an unclean store in a private staging directory beside the original. On macOS, it uses a copy-on-write clone when the volume supports it and copies the file otherwise. If the saved allocator state is unavailable, redb performs a full repair on the staged copy. Startup replaces the original only after recovery and validation succeed. The storage budget charges the staged copy as the original's replacement rather than as a second store, so recovery needs no budget headroom for the copy, and a store that has reached its budget still recovers and opens. On Unix, startup removes up to 64 private, marked recovery stages older than seven days after validating the selected store and acquiring both the recovery lease and the database lock. Unmarked stages, active recovery work, and published backups are retained. A current-format pre-prune backup with a matching completion marker and store identity does not require a pre-upgrade copy. When a pre-upgrade copy is present, startup also verifies the backup against that copy. Startup and live pruning retries verify an unsealed first pre-prune backup against the current store rows before recording its completion. A mismatch preserves both files and blocks pruning.

A serving runtime checks the free space on the volume that holds the Store before each write. A write that adds data needs 256 MiB free. Below 256 MiB free, every write it would still admit must first put 8 MiB beside the Store and remove it, because a full volume can report free space it then refuses; a failed attempt counts as a full disk. Deletions, retention and pruning, a write that starts or ends a run, and the writes that record what a started Step produced (its text, reasoning, tool calls, tool results, end and usage) need 32 MiB. A refused write does not start a transaction and does not fence the writer: the process keeps running and the next write succeeds once space is free. `session.prompt` and the other calls that admit input answer `InvalidRequestError` with kind `disk-full` and the message `Not sent: less than 256 MB free on this disk. Free some space, then send again.` A run that is already going finishes its current Step and keeps the reply and tool results, then stops before the next one with `Stopped: less than 256 MB free on this disk. Free some space, then send again.` The conversation keeps that ending, so it is still there after space is free and after a client reopens. A tool result over 4 MiB is not saved below 256 MiB free: the tool is recorded as failed with unknown effects. Below 32 MiB no write is accepted. The writes that end a run, a Step or a tool then wait and are tried again every second, so the turn ends by itself once space is free, waiting messages run, and no tool is run again. A runtime that is stopping does not wait; the next start settles that run.

If the primary file is missing while a native backup or recovery stage remains, startup refuses to initialize an empty store. Check the configured database path and preserve the complete file family. An interruption during a pre-prune backup upgrade can leave that backup requiring redb repair. Startup repairs a private copy, verifies its identity and every migrated row against the retained pre-upgrade snapshot, and then publishes and reseals it. Missing evidence and incompatible catalogs require operator attention. The diagnostic distinguishes these failures from a competing store owner and a full filesystem.

`ycoding decision list [--json]` lists [pending decisions](#pending-decisions) and their decide commands.

`ycoding decision watch <root> --family --follow [--state <file>] [--deliver dot|<thread>]... [--timeout <seconds>]` keeps a read-only native observer armed until cancellation. It writes IDs-only JSON lines for pending requests, observed request/reply/end events, reconciled disappearance, durable execution/Step/input/work-completion events, activity, ownership changes, Project escalations, gaps, readiness, heartbeat and closure. Output includes category, Session/request/event IDs, sequence, event type, fingerprint/revision when reported, and root activity; it excludes titles, summaries, answers, prompts, tool arguments and directories. `--json` is accepted; follow output is JSON lines with or without it. In follow mode `--timeout` is the heartbeat interval (default 300 seconds, range 1–3600), not an observation deadline. Pending decisions, empty pending lists, idle, child completion, execution settlement and accepted work-completion events do not end the observer. A later admission remains observable. Follow requires a root Session and rejects `--input`, `--after` and `--checkpoint`; omitting `--follow` retains the one-shot behavior below.

Session activity includes the Session's execution, descendant managed tasks in `starting`, `running` or `cancelling`, and running shells owned by the Session or any descendant. An idle main transcript can therefore belong to a running Session family. A settled shell awaiting notification remains outstanding, not running. A pending native decision is reported separately as `needs-decision` (Waiting in Session lists). A `supervising` task is an idle owner retaining Project members: unfinished, not executing, not waiting for an answer, and not completed. TUI subagent counts include unfinished owners; shell counts include only running family shells across their Locations. Execution-only controls continue to use the Session's own execution state.

Follow state defaults to `<data>/tasks/decision-follow/<server-hash>/<root>.json` under the configured application data directory. `--state` selects another private file. State holds acknowledged durable cursors, pending identities, request/terminal dedup ledgers and observed ownership, bound to the exact root and native endpoint hash. Existing private version-1 state is restored without a format conversion or reset. A server restart refreshes the epoch from the new connection, validates saved cursors for present members against current snapshots, fences old-stream events and resumes retained history after those cursors. Inconsistent connection/snapshot epochs, ahead cursors, invalid identity or oversized state fail without replacing it. Complete family discovery includes compaction descendants and every continuation page. Limits are 1 MiB per state file, 8192 retained Session cursors and entries per ledger, and 8192 events per gap re-read. `--max-pages <n>` bounds each discovery and task reconciliation independently (default and maximum 32768, minimum 1). Its exhaustion diagnostic identifies the read and selected limit; retain the state and increase a lower page budget before resuming. Reaching a hard storage or identity ceiling requires a runtime with a larger supported recovery budget, not deleting cursors, pending events or dedup records. Cursors advance only after material output and state save succeed; irrelevant durable events consume no event ledger. Request identity includes kind, Session, request ID and its reported fingerprint/revision; decisions with material native options or typed actions also carry a SHA-256 fingerprint. A re-issued identity is a new observation, never a replayed decision.

Family membership and live subscriptions have separate lifetimes. `--max-readers <n>` limits live Session subscriptions (default 16, range 1–64), not the number of observed family members. The root retains a live reader. Other slots cover current running or outstanding work, active managed tasks and pending decisions. Startup and global recovery replay every present member to its sync marker; members without a live slot use sequential finite log reads. A global durable invalidation for a member without a live reader replays its retained log from its last observed position, even when every live slot is occupied. Running or decision-waiting members beyond the live pool use this same finite-replay path; activity does not require a dedicated subscription. Busy, retry and idle status transitions, and task reconciliation, re-evaluate live membership. An idle descendant can release its live reader after admitted output drains; it stays in the family and continues receiving global-invalidated recovery. Pending delivery remains in the independent durable outbox and does not require an idle Session to hold a live slot. Neither retirement nor absence from a later family discovery deletes its saved cursor, pending delivery or dedup history. Re-entry uses the latest acknowledged cursor, not the initial invocation's cursor or a fresh snapshot baseline. A disconnected global stream triggers complete discovery and retained replay, including members that had no live reader. No ready line is emitted until all starting readers and finite replays have synchronized.

State files must be owner-only regular files without hard links; symlinked state files/directories remain rejected. The state file's directory must be owned by the current user and not writable by group or others; a missing directory is created with mode `0700`. For a path below a symlinked directory, `state-invalid` names the canonical replacement `--state` path only when that path's directory is missing or passes the same ownership check. Otherwise, and for any shared or foreign directory, it names no path and states the directory requirement and that omitting `--state` uses the default private location. On macOS use a private directory below `/private/tmp`, not its `/tmp` alias, for example `mkdir -m 700 /private/tmp/ycoding-watch-<unique>` then `--state /private/tmp/ycoding-watch-<unique>/state.json`. The shared temporary directory itself is not a private state parent. An exclusive sibling `.lock` permits one writer; interrupted processes may leave a lock that an operator must inspect before removing. Writes use a private temporary file, flush and atomic replacement. Do not share or modify state while its observer runs.

Follow uses the native global stream and bounded per-Session following subscriptions as its primary input. The public global stream carries durable Session identities and sequences; it is volatile and fails closed on subscriber overflow. Retained per-Session logs recover those events across disconnection or subscription retirement. Follow reads family snapshots, outstanding work, task states, ownership and pending requests at startup and after detected disconnects. Task, review, shell and Project invalidations read missing projections as needed, including child questions. A root execution terminal never stamps the family idle: its post-cleanup status invalidation triggers an outstanding-work read and reader reconciliation. If that invalidation is missed, reconnect or one recovery read on the next heartbeat resolves the settling state. Healthy silence and ordinary heartbeats never poll. A live log sequence discontinuity emits a `gap` with unknown resolution and performs a bounded retained-log re-read before later events; filtered or pruned sequences do not prove an event's outcome. A pending request is attention or blocked work, not permission granted. A reply is only an observed reply. Execution start, failure, interruption, settlement, later admission and accepted `session.work.completed` receipts retain distinct types; only a current accepted root work receipt proves completion. Disappearance without an observed reply is unknown, never inferred approval. Ownership changes and releases report identities only; Project escalation is distinct from routine member notification and grants no decision authority.

Live managed-child questions come from the waiting task view, not `decision list`: their `child-question` identity contains the child Session, question ID, task revision and parent Session. The receipt names `session.subagent.answer`; its parameters are `parentID`, `childID` (the receipt's `sessionID`) and `questionID` (the receipt's `id`). No answer is included or submitted. A deferred question is represented by its Review item instead, without a second live question identity. Observed answers resolve the correlated question; other disappearance is unknown. Discovery races trigger at most two family rediscoveries. `ready` is emitted only after every newly opened Session log has reported its sync marker. Project deletion, Master replacement and member removal retire tracked ownership, with one unknown-resolution release observation per previously owned entry. A task-list read that reports a missing Session tracked only through Project ownership does not stop observation; current Project membership retires removed entries, including unowned entries without a release observation. Missing root or discovered family Sessions and all other task-list failures remain fatal.

`--deliver dot|<thread>` (repeatable, at most 8 targets) pushes follow events to Dot threads through the `dots.thread.send` operation (`apps/tui/src/decision_cli/delivery.rs:344`), so the Dot's root conversation or a task thread receives them without polling. The literal `dot` targets the Dot's current root conversation: every delivery pass reads `rootThreadID` from `dots.threads` (which reads the Dot's root thread from ChatGPT) and sends there, so a rotated root receives later messages. Any other value is a literal task thread ID. It requires `--family --follow`, Dots access On, and, for each thread ID, a thread that `dots.threads` lists; an unlisted thread, or `dot` while the Dot reports no root conversation, fails with `[delivery-target-unavailable]` before anything is sent. For the root and every descendant it delivers execution `started`, `succeeded`, `failed` and `interrupted` events, accepted `session.work.completed` receipts, pending or observed permission, guardrail, Question, Form, review-box and live child-question requests, including Project escalations, and Project ownership changes and releases (`owner-changed`, `owner-released`, including removed ownership records). A watch that starts without saved ownership reports each member's current owner as an ownership line with `snapshot: true`; delivery sends these as one entry per Project, labelled as its ownership when the watch started (current state, not a change), after the watch is ready. Later ownership lines, and every ownership line of a watch resumed from state that holds ownership, are changes and are delivered as changes. Readiness, heartbeats, activity, gaps, closure, Step, input and shell events, and request replies or endings are not delivered; a request that ends before its message is sent is dropped from the outbox.

Each delivery pass sends one message per thread with at most 20 events. The message names the root Session and the event count, then states: "Settle these only within existing authority: deny rules, permission ceilings, and hard or custom-rule guardrail reviews require the user's explicit approval. Act on the user's behalf only when the user authorized it in this chat; otherwise ask the user. This message approves nothing, and YCoding answered no decision by sending it." Each event lists its kind and IDs and its supported commands:

- Execution and work-completion events: `ycoding api session.log --param sessionID=<session> --param after=<seq-1> --param follow=false` and `ycoding api session.snapshot --param sessionID=<session> --param limit=50`.
- Permission, guardrail, Question, Form and review requests: the item's line and decide commands exactly as `ycoding decision list` prints them, including its Session title and summary, and `ycoding decision list --json`. An item whose text exceeds 1500 characters is named with an instruction to run `ycoding decision list --json`. A request that the decision list no longer shows is sent with its IDs and a note that it may have settled.
- Ownership changes and releases: the Project, member and owner IDs with the change type and revision, `ycoding api coordination.get --param groupID=<project>` and `ycoding api session.get --param sessionID=<member>`.
- Live child questions: the `ycoding api session.subagent.answer --param parentID=<parent> --param childID=<child> --param questionID=<question> --data '{"text":"<answer:text>"}'` template and `ycoding api session.subagent.list --param parentID=<parent>`.

Reconciliation keeps the `reason` and single-line `evidence` fields in follow JSON and version-1 delivery state. Delivery renders the evidence as separate State, Work, Counts, Action and read-command lines. Current lost or failed Sessions require recovery even while other work progresses; that summary warns against interrupting progressing work. Active recovery uses known counts without querying root todos; its Work line directs inspection of affected Sessions and leaves progressing work alone. Settled failed or lost child tasks outside the current Session failures remain counted under `recovery-needed`, with a distinct review state. Idle summaries read the open root todo count and prefer the `in_progress` item, otherwise the first open item, with at most 180 characters of its content; todo read errors propagate. Counts include pending requests, lost Sessions, failed Sessions, other settled failed/lost child tasks and Project members. Idle summaries count unique idle Project member Sessions without member/owner lists. Current recovery IDs appear once, at most three within a 320-character list, with an omitted count. Native subagent and Project read commands provide inspection: one Project uses `coordination.get`; multiple Projects use `coordination.list` to find their IDs, then `ycoding api coordination.get --param groupID=<project>` reads each membership. `Inspect/resume` uses the one-shot `ycoding decision watch <root> --family`, not a second continuous observer. Pending requests and Project escalations retain their separate exact identities and supported decision commands; summary compaction never truncates those events. Saved evidence from an older observer remains readable as text; it is not reconstructed from a truncated historical paragraph.

Delivery sends messages only; it never answers, approves or replays a decision. Every message uses mode `send`. A send to the Dot's current root conversation posts through the Dot's messaging room, resuming a paused Dot runtime first, with the batch's `clientMessageID` as the idempotency token. A send to a task thread uses `turn/addUserMessage` without a queue mode, after the thread's `thread/resume` subscription succeeds. When `thread/resume` or `turn/addUserMessage` is rejected because the thread is archived (`thread_archived`), the send calls `thread/unarchive` once, re-subscribes with `thread/resume` and sends `turn/addUserMessage` with the same `clientMessageID`; an unknown `thread/unarchive` outcome reports admission `unknown`. It starts a turn on an idle thread and joins an active turn, whatever status the thread reports.

The state file records delivery as `delivery: { announced, targets: [{ target, outbox, inflight? }] }`: announced request identities, and per `--deliver` value (`dot` or the thread ID, never a resolved root) the undelivered events and at most one in-flight batch `{ threadID, clientMessageID, events }` naming the thread it was sent to. Only events whose follow receipt and state save have both completed are sent. A batch and its `clientMessageID`, a UUID derived from the root Session, the resolved thread and the batch's event identities, are saved before the send. When `dot` resolves to a different root while a batch is in flight, the batch moves to the new root with a new `clientMessageID` derived from that root; if the old root admitted it with an unknown outcome, the message can appear in both conversations. Admissions `started`, `steered` and `duplicate` record the batch as delivered and remove it. An `unknown` admission or a transport failure keeps the batch and resends the same `clientMessageID` with capped exponential backoff, so a message admitted earlier is reported `duplicate` instead of appearing twice. Every attempt writes one stdout line `{"kind":"delivery","target","threadID","clientMessageID","mode","outcome","admission"?,"rejection"?,"events"}` with outcome `delivered`, `unknown` or `failed`. A failed line carries the rejection ChatGPT returned, when it returned one, as `rejection: { code?, errorCode?, errorType?, message? }`: the JSON-RPC code, the string `data.code` and `data.errorType`, and the message with control characters replaced, at most 1000 characters. When a `dot` send is rejected with `thread not found`, the observer resumes the Dot runtime once and retries if `rootThreadID` has rotated; otherwise it fails as below. A rejected send or Dots read, or ten consecutive unconfirmed passes, end the observer with `[delivery-failed]` and exit 1; for a rejected send the stderr line adds the thread ID and the rejection; the in-flight batch and outbox stay in the state file. A restart with the same state resends the in-flight batch first, then the remaining events, and never re-sends a delivered batch. A request is announced once while it stays pending; a re-observed identity of the same request is not re-sent until an observed reply or ending, or until both the decision list and the pending identities stop showing it. Restarting with an existing state file keeps the in-flight batch and outbox of each retained `--deliver` target and starts each newly added target with an empty outbox, so it receives new events only. It fails with `[delivery-targets-changed]` when no `--deliver` target is given or when a removed target still has an in-flight batch or undelivered events. Delivery is at-least-once: a crash after a confirmed send and before its save resends the same batch ID. Limits are 8 targets, 20 events per message, 8192 queued events per thread and 8192 announced requests; exceeding a ledger limit stops with `[budget-exhausted]`.

Native `Transport` failures and EOF reconnect with abortable capped exponential backoff. Subscription and recovery reads stop after ten consecutive unhealthy failures. A usable epoch-matching global event after completed recovery resets its failure count; a validated `log.synced` after acknowledged replay resets a log's failure count. Only acknowledged material event/request progress resets backoff; connect/readiness/sync/heartbeat alone do not. Every global recovery re-reads current pending requests. Auth/status, malformed data, epoch mismatch, arbitrary errors, output failures and storage failures remain fail-closed. No retry implies an overflow diagnosis. Cancellation closes subscriptions, drains admitted output and releases the writer lock. A consumer that never drains can block output and recovery, and cannot receive diagnostics through that blocked output.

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

`ycoding api <operation>` calls a named v5 operation on the selected runtime. An operation name is a `diagnostic_name` in `protocol/ycoding/v5/*.proto` whose roles include `LOCAL_CLIENT`; an unknown name fails with `Operation not found: <name>`. Path parameters and query fields come from `--param key=value`, the JSON request body from `-d` or `--data`, and Location selection from `-H x-ycoding-directory:<percent-encoded directory>` and `-H x-ycoding-workspace:<id>`; a Session-scoped operation takes `sessionID` or `parentID` and rejects Location headers, and one whose parameters name neither, such as `session.capturedChanges.list`, takes `--param sessionID=<id>`. For example, `ycoding api session.get --param sessionID=<id>` reads one Session. A successful call prints its result as one line of JSON and exits 0, and an event-stream operation prints one `data: <json>` block per event. A server error prints its JSON body on stdout, prints `ycoding: API request failed: <tag>` on stderr, and exits 1 (`apps/tui/src/api.rs:166`, `apps/tui/src/api.rs:405`, `apps/tui/src/main.rs:210`).

**Keep machine awake** controls the backend, not the viewing browser. Toggle its manual preference with `/keep-awake`, the TUI palette, web **Settings → Machine**, or the `keepAwake.get` and `keepAwake.set` operations through `ycoding api`. Effective keep-awake is the manual preference OR any deferred Session family. Turning the preference off while defer is active retains the hold until the last family wakes. The manual preference is saved and applied again at every backend start; it is off only until you first turn it on. Durable deferred families rehydrate their holds.

On macOS, `/usr/bin/caffeinate -d -i -s -w <pid>` holds idle system and display sleep for the backend, and system sleep while the Mac is on external power. Status `display` reports the display inhibitor independently of lid control. The `activity` status field is unreported (`apps/core/src/platform/keep_awake/mod.rs:223`). A display hold does not show whether the screen is unlocked. Deliberate locks, an already-locked screen, and managed security policy remain in effect. YCoding sends no synthetic input or unlock request.

On macOS, the backend that owns the shared lid lock also sets the lid-sleep flag of `IOPMrootDomain`, which needs no administrator rights. macOS's own power daemon writes the same flag and can clear it, and a closed Mac then sleeps at once. The backend sets it again on every lid, power-source, display and wake notification and once a second. No assertion without an Apple entitlement applies to closing the lid, so the two mechanisms have different reach. On external power, the system-sleep assertion keeps the Mac running in dark wake, with the display off, even when the flag is lost. On battery only the flag applies, and the Mac can still sleep. macOS writes its `AppleClamshellCausesSleep` record only on lid, power-source and display changes. Until it has written that record after the backend set the flag, the status says "Lid protection is on; macOS has not confirmed it yet"; `lid` is `error` when the call fails or a record written since says closing the lid sleeps the Mac. While the Mac runs on battery, every app also says "On battery, macOS may still sleep when you close the lid." The power source is read from macOS.

The flag stays set while the backend restarts. A separate guard process clears it about 30 seconds after the backend that owned it is gone without a successor, whether it was stopped, crashed or was uninstalled. Turning keep-awake off clears it at once. Neither clears it while a YCoding backend of another account on the Mac holds it. A reboot also clears it. Physical closed-lid operation on AC, battery and power transitions requires device verification. Battery operation drains the battery and a closed lid traps heat. Linux and Windows report keep-awake as unsupported.


Web **Settings → Machine** presents machines in a horizontal row with their online state and a Connect action. Double-click a displayed name or activate its **Edit name** button to edit it in place; Enter or Save applies the name after account confirmation and Escape or Cancel discards it. Empty input or the hostname clears the alias. Display aliases are trimmed, single-line names of 1–48 characters stored against the stable device ID in the owner's account and shared across browsers through account reads. Saving requires an authenticated same-origin request for a nonrevoked device; offline devices can be renamed. The real hostname remains unchanged and visible. Failed saves preserve the draft and reported name; uncertain requests are not replayed automatically. Browser-local names are not read or imported.

If another YCoding process owns the lid lock, lid status is `held`, not `on`, and identifies that foreign ownership separately from this process's idle assertion. A sleeping non-owner acquires the lock on its next reapply, within one second after the owner releases it; lid control can lapse until that tick.

Each category is independent: `manual` waits for a typed decision without a helper call; `approve_for_me` invokes the hidden `decision` helper model with task context and approves or answers once only when confident (`>= 0.6`), escalating fail-closed to the user on risk, uncertainty, or failure; `auto` applies category-specific automatic rules; Answers Auto uses a model for eligible questions without a valid default or unique recommendation. Permissions Auto settles every `ask` permission request once (`via: auto-permission`, `reply: once`), including explicit-decision requests and prior rejections; configured denies, permission ceilings, Project coordinator denies and native spending still hold. Guardrails Auto approves every guardrail `ask` review deterministically regardless of whether defer is active; `deny` rules always block. Answers Auto first uses a valid explicit default or unique `(Recommended)` option. Otherwise, ordinary choice and free-text Questions, Forms without external fields, and managed child questions use the hidden tool-less `auto` agent and typed decision engine with bounded transcript and task context. The helper uses the Session’s selected model, profile and variant unless `agents.auto.model` overrides them. An unavailable route, refusal or uncertain answer leaves the request unanswered for live handling or Defer; no alternative model or profile is substituted. Settlement validates the answer and rechecks the same request and inherited authority. Forms with external acknowledgment fields require an explicit reply; no automatic answer or model review can acknowledge them. Native spending, external actions, recovery and approvals retain their own gates. Manual requests wait for a typed decision or, while defer is active, move to the review box. Goals add no permission or guardrail authority.

The default modes new root Sessions start in are the only autonomy values stored in configuration: `autonomy.defaults.permissions`, `autonomy.defaults.guardrails` and `autonomy.defaults.answers` (each `manual`, `approve_for_me`, or `auto`; omitted means `manual`) and `autonomy.defaults.execution` (`sandboxed` or `full_access`; omitted means `sandboxed`). Validation rejects any other value. The Web quick panel and Workspace settings read and write them. `autonomyDefaults.get` reports `execution` only when the request sets `includeExecution`, and `autonomyDefaults.set` only when it sets `includeExecution` or `execution`, so a 0.4.2 client keeps decoding the reply. They are read from the global `ycoding.json` or `ycoding.jsonc` only; project files cannot set them. Autonomous settings, opened from the TUI or Desktop approval chip, write them directly. A global configuration with any validation diagnostic starts new Sessions in Manual.

The guardrail settings (`guardrails.enabled`, `max_concurrent_shells`, `shell_wait_seconds`, `max_concurrent_subagents`, and `max_pending_reviews`) are read when a Location's services start. A configuration reload does not rebuild a running Location's services, so changes apply after the backend restarts or that Location's services are rebuilt; no immediate hot reload is provided. The autonomy modes and execution mode (`sandboxed` default or `full_access`) are durable Session state and take effect immediately within their scopes (execution mode switches apply to later shell commands only).

Changing an effective category to Auto reconciles its pending requests once across affected family and managed-task descendants: permission asks and guardrail `ask` reviews settle under Auto rules, eligible Question, Form and child-question waits are reconsidered under Answers Auto, and superseded permission and guardrail reviews are withdrawn with reason `autonomy`, without replaying actions. Deferred answers stay in Review.

For a choice without a unique recommendation, Answers Auto grades the options without opening a live request. The ChatGPT Codex HTTP route supports strict JSON for this assessment; the Codex WebSocket route does not. An unsupported route leaves the question unanswered without contacting the provider or switching transports.

`/defer` toggles the persistent root-family `defer: {}` presence marker without changing category modes or the goal. User prompts, steers, slash commands, shell input and skill input do not disable defer. Only an explicit toggle or `{ defer: false }` disables it. Enabling defer holds machine keep-awake and moves unresolved manual requests into the review box; disabling it releases the family hold. Startup restores persisted holds before serving Sessions without resuming provider work. Trusted System observations describe defer state, keep-awake status, battery drain and closed-lid heat.

The TUI palette, Status dialog, and web control report **Checking** until the backend answers, rather than assuming Off. The web control shows **Unavailable** for an unreachable machine or unavailable operation, **Unsupported** for an unsupported platform, and **Error** for a backend inhibitor failure. A failed or unknown change remains visible without claiming it took effect; reconnect does not replay or rearm it. Keep-awake does not preserve execution or network connectivity through manual sleep. Lid-closed operation requires reported lid control and device verification; an unavailable or unconfirmed lid part may allow the machine to sleep.

After the managed service accepts a stop, `ycoding service stop` and `ycoding service restart` wait up to two minutes for registration removal and release of the service election lock after store shutdown. A managed service that has not finished shutting down 60 seconds after the stop began exits with status `70` ([managed recovery](./runtime.md#managed-recovery-and-shutdown-deadline)). If cleanup times out or another owner appears, the command fails.

### Core store downgrade

Runtimes built for Core catalogs 10 through 13 refuse a catalog 14 store. Installing the older binary does not undo the upgrade. **Restoring a backup rolls back every write since that backup**, not just Project work.

1. Identify the [store selected by the channel or `YCODING_DB`](./architecture.md#storage). Before upgrading, keep a complete copy of its closed file family. The upgrade to catalog 14 temporarily saves `<database>.pre-upgrade-v14-backup` beside the primary file, for example `core.redb.pre-upgrade-v14-backup`. The suffix names the target version, not the contents. An existing pre-prune backup gets its own copy, `<database>.pre-prune-backup.pre-upgrade-v14-backup`. Once the upgraded runtime opens the store and announces readiness, it reclaims verified, upgrade-owned copies. Do not rely on those temporary copies for a later downgrade.
2. Before restoring, close clients that could restart the runtime, stop private runtimes and use `ycoding service stop` for the managed service. Confirm shutdown and that no process holds the store open. Preserve the entire upgraded family separately so later writes remain recoverable.
3. Restore a verified, matching file family from the original catalog at the original paths while the store is closed. Use the primary database from your closed pre-upgrade family, not the pre-prune snapshot. Keep any pre-prune backup with its matching `.complete` marker and companion files; do not mix versions. If a consistent set is unavailable, keep the upgraded store and use a compatible runtime.

### Desktop client transport

The `ycoding` executable has no `desktop-bridge` command, and Desktop (`apps/desktop`) uses no stdio bridge. Desktop reaches a runtime through `ycoding_client` with one of three endpoints: an explicit origin, a private runtime started from the application bundle, or the managed service named by its registration (`apps/desktop/src/client.rs:61`, `apps/desktop/src/main.rs:41`). Authentication and the transport are those of the [local MoQ connection](#local-moq-connection).

### Meeting capture

The `ycoding` executable has no `meeting` command. The production runtime can initialize Meeting on demand; `ycoding-runtime serve --meeting` starts the service when each Location is composed. Its private page on the runtime machine handles consent for tab audio or supported system audio. The microphone starts off. For a [capture request](./runtime.md#meeting-intelligence), enable `meeting.enable`, select a `meeting.<provider>.profile` and meet the [transcription requirements](./meeting-intelligence.md). A participant bot credential is needed for joining a call, not for requesting capture.

A remote request cannot grant access. On the machine running YCoding, open `/meetings`, select the pending meeting and choose **Share on this computer**. Confirm the source on the private page. Retry and source changes require fresh consent. Opening the list alone starts nothing.

[Recording imports](./meeting-intelligence.md#yminutes-setup) and [passive capture](./meeting-intelligence.md#passive-capture-inputs) use the independent local `mcp.servers.yminutes` definition, not `meeting.<provider>` or the `knowledge.bindings` document list. Use the exact `uv run --frozen --project <absolute-yminutes-project> yminutes mcp` argument array and omit `cwd` so the server inherits the current Location. Keep the YMinutes provider credentials in its host environment. For a passive source, choose the runtime machine’s device ID and provider explicitly. Select `mic` or `remote` audio. Screen evidence requires a recording or an existing package.

For [private analysis](./meeting-intelligence.md#engineering-review), select `analysis.model` in the Meeting settings. [Harness²](./harness.md#configuration) can supply existing lessons for inspected paths; enabling it does not select a model or authorize a file read.

### Local coordination

Use **Projects** to name a Project, choose its Master Session, and add root Sessions across directories. Neither the Master nor a member needs to use a Git repository. Each Session belongs to at most one Project. The TUI, Desktop and Web **Add** controls attach eligible Sessions with `coordination.attach`; **New session** creates a Session at the selected directory and attaches it. Both keep the Session's own permissions, guardrails, answers, execution mode, goal and defer settings. Attaching a running Session does not restart it or change its history. Repeating the same attachment reconciles without creating another membership. The clients default ownership to the Master. **Remove** detaches a settled member without waking it or deleting its history. For an inactive failed member, [restart-loss notices](./runtime.md#local-coordination) can remain undelivered. **Delete Session** deletes the Session itself.

The Master's native `project create` and member lists supplied to `coordination.create` or `coordination.update` initialize joining members with the Master's effective permissions, guardrails and answers modes. Execution mode, Goal and defer are not copied. A fresh root created by `project create` never copies the Master's mode; it starts in the saved `autonomy.defaults.execution`, which is `sandboxed` when unset. Existing roots keep their execution mode. Set a member's own modes to change them; that choice persists. Its subagents inherit through the ordinary Session-family rules.

To set execution for the current roster only, open the Project’s Master Session in the local TUI. Type `/sandbox members full_access` or `/sandbox members sandboxed` on its own line and press Enter. The TUI reports each member’s effective mode, whether it changed and any error. This one-time operation leaves the Master unchanged and sets no default for future members. Plain `/sandbox` toggles only the current root family.

A new Master or member Session is created at exactly the directory chosen in the TUI: an absolute path, or `~` resolved against the TUI home, with no rewrite to a repository root. The server admits a root Session's explicit Location (without a workspace) by resolving `~` against the machine home, creating the directory when it is missing, recording it as an opened Project directory, and then creating the Session. A relative path, or a path that is a file or cannot be created as a directory, is rejected with an invalid-request error and leaves creation unperformed so the choice can be corrected. Projects exposes direct delete hints: confirmation deletes only the selected Project metadata, preserving Sessions, histories and files; cancellation changes nothing. The waiting-state `?` marker remains a status glyph.

The local operations are the native v5 operations `coordination.settings`, `coordination.list`, `coordination.create`, `coordination.get`, `coordination.board`, `coordination.update`, `coordination.delete`, `coordination.attach`, and `coordination.detach`; `attach` and `detach` act as the Project's Master. Updates require the current revision. The local TUI uses `coordination.memberExecution` for the member commands above; `ycoding api` and model tools do not expose that operation. `ycoding api coordination.list`, `coordination.get`, `coordination.create`, `coordination.update` and `coordination.delete` call the matching operation: `--param groupID=<id>` names the Project for get, update and delete, and `--data '<json>'` supplies the create or update body (update includes `revision`). The result prints as JSON, and a failure prints the server's error body and exits 1 (`apps/tui/assets/cli-surface.json`, `apps/tui/src/api.rs:166`). See the [Project contract](../specs/coordination.md) for request and response shapes.

A new Master or member Session uses the selected directory without rewriting it to a repository root. Enter an absolute path for the Session's machine: `/work/notes` on POSIX, or a drive-absolute path such as `C:\work\notes` or a UNC share path such as `\\server\share\notes` on Windows. Use `~` or `~/notes` for the machine's home directory; Windows also accepts `~\notes`. Relative paths such as `C:notes` and `../notes` are not accepted. The Web, TUI and Desktop clients trim only the outer whitespace and forward the typed path without resolving `~` or rewriting its separators; the Desktop app does not probe or create the folder on its own machine, because the backend may be a shared remote one. The backend validates the path on its own operating system, creates a missing directory, records it as opened, then creates the Session. An invalid, inaccessible or non-directory path leaves creation unperformed. Confirming **Delete Project** deletes only Project metadata and preserves Sessions, histories and files.

Native `project create` accepts exactly one placement: `directory` for a chosen folder, `projectID` for an existing repository's canonical directory, or `name` with optional absolute `repository` for an explicit managed worktree. Only worktree creation needs Git, worktree capability and worktree permissions. The receipt reports the actual Location, enrollment and saved model. `project model` reads the saved `{ providerID, id, profile?, variant? }` or null. A persistent replacement supplies both `model` and exact `expectedModel` (null means unset), validates the target at the member's Location, and waits for a safe Step boundary without interrupting or waking execution. Omitted profile or variant clears that field. A stale comparison requires fresh readback, not a blind retry. `send.model` is a separate temporary override and does not change the saved selection.

Give the Master an outcome and an observable acceptance check in chat. Specify an interval only for a routine. Ask the Master to list tracked work or change priorities in the same chat; these are [Master tool actions](../specs/coordination.md#tracked-project-work), not settings or `coordination.*` operations. Deleting a Project also deletes its tracking records.

Project settings contain optional delegated-decision narrowing and `concurrency`, a positive integer or null. At the limit, a send to an idle member is refused rather than placed in a Project queue. A user message in the Master chat activates the Project. Interrupting the Master pauses dispatch and tracked-work reviews until the next user message in that chat. A restart preserves an interruption pause but does not itself pause a Project. Member notifications go only to their recorded live owner, including a supervising owner. Routine notifications without a live owner are held durably, not copied into the Master transcript. Unowned material failures and decision requests use a distinct IDs-only Project escalation to the Master. Questions, forms, permission asks and guardrail reviews raised by a member's subagents and their descendants are routed as that member's requests and carry `requestSessionID`; the owner answers or escalates them with the member's Session ID, and they do not block sends to the member. Pending requests remain answerable or escalatable while dispatch is paused; observing an escalation grants no authority to answer them.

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

In the Web app, **Settings → Notifications → Notification content** applies across tabs in the same browser profile. **Session title and status** is the default. **Hide details** keeps new System alerts generic even while the app is closed. This preference does not change in-app notices or the [ownership check for detailed push delivery](./runtime.md#remote-relay-agent).

### Desktop app

**Settings → Updates** checks for stable `v<version>` releases. **Install update** requires a signed Apple Silicon app, both archives and their checksum manifest. Disconnect the backend and finish or stash unsaved work first. Installing updates the current app bundle and the terminal installation in `~/.ycoding/bin`, including both copies of the runtime. Restart Desktop to use the new app. Updating the files does not restart a running shared service.

When starting a private runtime or discovering a local shared service, Desktop loads exports such as `PATH` from an interactive login shell (`-ilc`, up to 10 seconds and 1 MiB, bounded by start/end markers so background children cannot hang the probe). It uses an executable absolute `$SHELL`, otherwise the account’s login shell, falling back to `/bin/zsh`. For zsh, this includes `.zprofile` and `.zshrc`. If the interactive probe fails or times out, Desktop falls back to a non-interactive login shell (`-lc`, up to 5 seconds, and `/bin/zsh -lc` for non-POSIX shells) and ensures existing standard tool directories (`~/.ycoding/bin`, `~/.local/share/mise/shims`, `~/.local/bin`, `~/.cargo/bin`, `/opt/homebrew/bin`, `/opt/homebrew/sbin`, `/usr/local/bin`, `/usr/local/sbin`) appear ahead of `/usr/bin` when not already in `PATH`. The probe does not change the app environment or receive the backend passwords. Local MCP servers and shells inherit the runtime environment, not shell aliases or functions. A running shared service keeps the environment it started with.

If the local managed service reports a startup failure, Desktop shows a backend error and offers explicit retry in Settings. If a private backend exits before publishing its endpoint, Desktop shows a local startup error. Check the local configuration and data store before retrying.

The native macOS app stores its backend choice in `~/Library/Application Support/app.ycoding.desktop/backend-preferences.json`. The file contains the mode and, when set, a credential-free shared HTTP(S) origin. Loading preferences does not connect. Desktop reports a malformed or unreadable file and leaves it in place. Entering a Shared URL connects only to that origin, using `YCODING_PASSWORD` or `YCODING_SERVER_PASSWORD` from the app process environment. At launch, if neither password is set and a saved HTTP loopback address refuses the connection, is unavailable or requires authentication, Desktop switches once to local managed discovery. Settings and Retry then use the managed service for this run without overwriting the saved URL. Remote addresses and HTTPS never switch automatically. Own mode starts a private child from the verified app bundle.

The workbench layout lives beside it in `workbench.json` (format version 1, at most 256 KiB). It is keyed per scope, by backend mode (`own`, `shared` or `unselected`) and workbench (`main` or `meeting`), and stores each panel's docked or floating layout (open and collapsed state, selected tab, dock edge and size per edge, floating and pre-expansion rectangles) together with each window's last normal content rectangle, display and maximized state. Desktop reads it before a window's first layout and writes it atomically when a gesture, keyboard or menu change completes and on clean close. A missing, malformed, future-version or oversized file, an invalid rectangle or a removed tab is recovered to a valid default layout. If a save fails, the window keeps its current layout and shows `Layout changes will be lost when this window closes.` See [Desktop workbench](../specs/desktop.md) for panel behavior.

Interactive answer state lives beside it in `scenarios.json` (format version 1, at most 1 MiB and 256 records), keyed by backend mode, Session, message and block. It keeps the values a reader changed for the same source revision and the scenarios they saved, never camera or pointer state, and is written atomically when an interaction ends. A missing or malformed file starts empty; deleting a Session removes its records. See [Desktop chat workspace](../specs/desktop.md) for behavior.

Shared with no URL attaches to the compatible local managed service. If the registration is absent or a valid local registration's TCP endpoint refuses the connection, Desktop can start the verified bundled runtime. The runtime rechecks ownership under the managed-service lock before publishing a new registration. Desktop does not stop or replace a running Shared service, including an incompatible one. A malformed registration or an authentication, health, or protocol error from a responding service does not authorize replacement. The native TUI also starts the local managed service on launch or reconnect when its registration is absent or the valid registered endpoint refuses the connection. Shared startup uses the launching process's runtime environment: the global config directory is `YCODING_CONFIG_DIR`, an absolute `$XDG_CONFIG_HOME/ycoding`, or `~/.ycoding/config` by default. Local and release builds use their compiled channels to select the service file.

In Desktop, ⌘P and ⌘K toggle the command palette even with the composer focused. Ctrl+P opens it outside text fields. Remapping or unbinding **Commands** replaces these defaults. Escape dismisses the active control without minimizing the window.

The native Rust Desktop app (`apps/desktop`) keeps shortcut overrides in `settings.json` in the same directory, under `keybindings`: each Desktop command ID maps to `{ "key": <key>, "modifier": "primary" | "primary-shift" | "control" }` or `null` to unbind it. The file accepts JSONC. Desktop reads it at launch and ignores unknown commands, invalid keys and conflicting overrides. **Settings → Keyboard shortcuts** edits the same overrides: choose a command, select **Record shortcut** and press ⌘ or Ctrl with a letter, digit, arrow or punctuation key (Shift only with letters and arrows), or use **Unbind**, **Use default** or **Reset all shortcuts**. The editor rejects text-editing and app-menu chords and any chord already assigned to another command, and names the command that owns it. Each accepted change applies to the window immediately and is written to `keybindings` in place, keeping the file's comments and other keys; when the file cannot be written, the change still applies to the window and Desktop reports that shortcuts could not be saved.

Click the model in the Desktop footer or open **Models** from the command palette. **Recent** lists models from assistant messages observed in opened Sessions, newest first, with a separate row for each named profile or provider-default selection. Desktop retains these entries across launches and reconnects in its local preferences, separately for Own mode, the managed service, and each Shared origin. **All Models** uses the selected Session or workspace catalog and groups entries by provider. Rows show the profile selection and the catalog context limit for the provider default or its active named profile. Other profiles can be selectable with context unavailable. Up and Down navigate search results, Enter selects the highlighted model and Escape returns to the invoking control. A valid active profile or provider default shows the model controls immediately. Drag **Effort** to a supported variant, use the arrow keys to step through variants, or press Home for the default and End for the last variant. Choose **Switch model** to commit a Session change or **Use for new chat** to stage the choice for a new chat.

Native Desktop Settings opens the **Models & Providers** and **MCP** inventories for the current Session Location or a directory chosen from the workspace. These views read provider and server state.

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

The runtime also accepts the same MoQ session over QMux WebSocket at `/moq/v5/local` on the HTTP port (`apps/runtime/src/server.rs:179`, `apps/moq/src/websocket.rs:28`), with subprotocol `qmux-01.moqt-16` and the usual Basic `Authorization` and `Origin` checks on the upgrade. Health discovery remains HTTP.

On macOS and Linux, `ycoding --server http://127.0.0.1:42889` can connect without a password in the environment when that exact address and port appear in your private managed registration. The CLI resolves the state directory through its sibling runtime when available (or the standard YCoding state directory otherwise) and checks the current channel’s registration, `service.json`, `service-local.json`, and channel-hashed `service-<hash>.json` registrations in that directory, skipping any stale registration whose service lease file exists and is not held. It verifies the registered server identity and never starts or replaces a service for `--server`. A nonempty `YCODING_PASSWORD` or `YCODING_SERVER_PASSWORD` takes precedence. The CLI never uses a registration for HTTPS, hostnames (including `localhost`), remote addresses, or a different port.

An explicit `--server` backend must be reachable on its reported UDP port from the client; the port changes on every runtime start, and no WebSocket transport is used for the TUI or Desktop.

### Remote access

Remote access gives the authenticated owner of an enrolled machine access to every Session in that machine's backend through a relay deployment. The runtime's connector owns the connection and the local process keeps execution authority; see [Runtime behavior](./runtime.md#remote-relay-agent) for backend-derived Location, authorization, reconnection, and frame-bounding rules. Enabling the connection grants the signed-in owner access to every existing and future Session on that backend.

The terminal entry points are `ycoding remote`, the TUI command palette's **Remote connection** toggle, and `ycoding api remote.get` and `ycoding api remote.set` (`apps/tui/src/remote_cli.rs`, `apps/tui/src/services.rs:2195`). `remote.set` takes `{ "enabled": <boolean> }`; `remote.get` returns the connection state (`off`, `connecting`, `on`, or `error`), an optional message, and the enrolled device summary (`apps/runtime/src/connector/lifecycle.rs:16`, `apps/runtime/src/connector/operations.rs:227`).

In the TUI, Settings search finds **Account & devices**, **Sign in**, **Workspace invitation** and **Pair a device** (`apps/tui/src/account.rs`). Account shows this machine from `remote.get` and connects or disconnects through `remote.set`. Sign in calls `remote.enroll` with the code masked; **Remote connection** opens it when the machine is not enrolled. The profile, the list of registered devices and enrollment codes belong to a signed-in browser account, which the terminal does not hold: those pages open or name the Web address.

**Workspace invitation**, in the terminal and the Mac app, takes a pasted invite link, shows the issuer, and on explicit acceptance sends the token once to that issuer. Only a `201` carrying a complete 32-character access key counts as accepted; the key is shown once in that dialog and is never written to a file, log, draft or history. Every other failure after sending, including a lost reply, reads as not confirmed. Nothing is sent again by itself, and after an unconfirmed try a `404` or `410` on a manual retry is not reported as a used or expired link. Closing the dialog drops the link, token and key, and a later answer is discarded.

Settings search and the command palette also open **Meeting defaults**, **Machine & pairing**, **Privacy & permissions** and **Start YCoding** (`apps/tui/src/controls.rs`). Meeting defaults are kept in `cli.json` under `meeting` (`source`, `include_mic`, `language`, `follow`); with no Meet link the chosen source and microphone request local consent for that meeting. Joining a valid Meet link sends these choices with `meeting.join`. Neither saved defaults nor a successful request grant permission to record. Start YCoding keeps the start choice under `backend` (`machines`, `use`): the managed backend (default), a dedicated runtime or a saved machine address without credentials. It applies to the next interactive start when none of `--server`, `--standalone` or `--managed` is given, not to subcommands. An unreachable saved machine stops the start with its address; YCoding does not switch to another backend.

`remote.enroll` is a runtime operation whose payload carries `relayOrigin`, `enrollmentID`, `code`, an optional `name`, and an optional `replace` flag (`apps/runtime/src/connector/operations.rs:15`, `protocol/ycoding/v5/platform.proto:3419`). Its client entry point is `ycoding remote enroll`; it has no entry in `apps/tui/assets/cli-surface.json`.

`ycoding remote [--server <url> | --standalone] <command>` accepts `--server` or `--standalone` before or after the command and runs on macOS and Linux only, like `ycoding api` (`apps/tui/src/remote_cli.rs`).

| Command | Behavior |
| --- | --- |
| `ycoding remote enroll <enrollmentID> [--name <name>] [--relay <origin>] [--replace]` | Calls `remote.enroll` at Machine scope. `--relay` defaults to `https://ycoding.althenia.app`. The one-use code is never an argument: the command reads it at a hidden `Enrollment code: ` prompt when standard input is a terminal, or as one line from standard input otherwise. Without `--name` the runtime uses the host name. `--replace` replaces an existing enrollment; without it an already enrolled machine fails with `already_enrolled`. Prints `Enrolled <name> (<deviceID>) with <relayOrigin>.` and `Run ycoding remote connect to turn on the connection.` |
| `ycoding remote connect [--relay <origin>]` | Requires an enrolled device and otherwise fails with `Enroll this device first: ycoding remote enroll <enrollmentID>.`; a given `--relay` must equal the enrolled relay origin. Calls `remote.set` with `{ "enabled": true }` and polls `remote.get` until the state is `on`, then prints `Remote connection: on`. It fails with the runtime message on `error`, and fails when the state is still `connecting` after 60 seconds. With `--standalone` it then stays in the foreground until Ctrl-C, because the private server owns the connection. |
| `ycoding remote disconnect` | Calls `remote.set` with `{ "enabled": false }` and prints the resulting state. |
| `ycoding remote status` | Calls `remote.get` and prints the device name and ID, relay origin, credential state, connection state with its message, and that the connected owner can reach every existing and future Session on this backend. |
| `ycoding remote sessions` | Lists root Sessions (`session.list` at Machine scope, `parentID` null, newest first) as `<sessionID>  <title>  <directory>` lines. |

The connection belongs to the runtime process. The managed service hosts it while the service runs, including when no terminal is open. The runtime stores the on/off choice in `remote.json` under the YCoding state directory, restores it at startup, and does not read a stored choice that is a symbolic link, is not a regular file, or exceeds 1,024 bytes (`apps/runtime/src/connector/lifecycle.rs:86`, `apps/runtime/src/connector/lifecycle.rs:225`). One operating-system lock, `remote-connector.lock` under the data directory, allows one connection per machine; a runtime that cannot take it retries after 60 seconds (`apps/runtime/src/launch.rs:1419`, `apps/runtime/src/connector/transport.rs:49`).

An enabled connector first lists the Session inventory, then reads the enrolled device and its credentials within 30 seconds, then upgrades a WebSocket to the relay's agent path within 10 seconds, sending the access credential as a bearer token on the upgrade (`apps/runtime/src/connector/transport.rs:467`, `apps/runtime/src/connector/transport.rs:497`). It retries recoverable failures starting at 1 second and capping at 30 seconds, and a connection that stays established for 60 seconds resets the delay (`apps/runtime/src/connector/transport.rs:46`). A relay answer of 401 or 403 is reported as an `authorization_rejected` failure.

The connected Web workspace sends bounded, content-free timing batches to its selected machine through the authenticated relay, subject to the machine-wide telemetry consent (`telemetry.consent.get` and `telemetry.consent.set`). The runtime stores them in the `web_latency` table of the core store through `telemetry.append` (`apps/store/src/resources/records.rs:212`). `telemetry.list` pages newest first, excluding rows older than `analytics_retention.latency_days` without waiting for a cleanup transaction (`apps/core/src/telemetry/mod.rs`, [Analytics retention](#analytics-retention)). The relay retains no samples. Settings → Web latency shows the last 60 tab-local measurements and can read saved rows from the selected machine; clearing the tab report does not delete stored rows. See [remote runtime behavior](./runtime.md#remote-relay-agent) for bounds and failure states.

Outside **Projects**, the browser's **New session** composer selects an opened directory recorded by the backend. Open a missing directory on that machine, then use **Refresh repositories**. Project creation and member creation also accept a typed directory on the selected machine. Neither flow initializes a Git repository. New Sessions use the selected directory's configured `default_agent` and `model` when no Session-specific selection exists; configure providers and credentials on the machine.

Native Dots access is separate from the browser connection and uses the [Dots profile configuration](#dots-profiles). The browser relay exposes only global access and connection-status administration, not native task or decision Channels. Incoming Relay MCP, its OAuth and Events routes, local-app tools, and artifact demos are not configuration surfaces. Configured [external MCP servers](#mcp) and the separate [Task MCP gateway](#inbound-task-mcp) are unaffected.

The retained generic Preview Worker and relay use `PREVIEW_ORIGINS` and authenticated agent capability frames. The current CLI has no preview settings, registration, or lease producer. See [Preview wire boundary](../specs/local-http-apps.md) and [Remote relay deployment](./remote-deployment.md#app-preview-worker) for the infrastructure boundary and its functional limits.

Local state lives outside any repository checkout:

| File | Location | Contents |
| --- | --- | --- |
| `remote-device.json` | Global state directory: `$XDG_STATE_HOME/ycoding` | The device identity: device ID, name, relay origin, P-256 public key, P-256 private key, and the rotated refresh credential (`apps/core/src/remote.rs:15`). |
| `remote.json` | Global state directory: `$XDG_STATE_HOME/ycoding` | The machine's remote connection on/off choice, written atomically by the runtime (`apps/runtime/src/connector/lifecycle.rs:86`). |
| `remote-connector.lock` | Global data directory: `$XDG_DATA_HOME/ycoding` | The lock that holds this machine's remote connection (`apps/runtime/src/connector/mod.rs:15`). |

The device and preference files are written through a temporary file and renamed into place with mode `0600`, and a symbolic link at either path is refused instead of followed (`apps/core/src/remote.rs:547`, `apps/runtime/src/connector/lifecycle.rs:236`). The device private key never leaves the machine, and credentials travel only in request bodies and the WebSocket upgrade header, never in a URL, a flag, or an environment variable. A malformed file fails explicitly and is left in place for the operator. Credential requests never follow redirects, and a rejected, revoked, or expired device credential is terminal: the device must be enrolled again.

Relay sign-in is restricted by a server-only allowlist. `GOOGLE_ALLOWED_EMAILS` holds comma-, whitespace-, or newline-separated Google addresses matched exactly after trimming and lowercasing, with no wildcards or domain suffixes, and it is never returned through an API, a redirect, a log, or the browser bundle. Admission requires a configured entry, a Google-verified email, and an exact match; a missing or empty list denies every Google sign-in. The relay deployment also supplies `GOOGLE_CLIENT_ID` and the `GOOGLE_CLIENT_SECRET` secret.

Provisioning is an operator action in `infra/cloudflare`. `infra/cloudflare/cloudflare.config.ts` selects the Durable Object and D1 bindings, the static-assets binding for the built web client, and the custom domain; the Google secrets are set with `cf workers secrets update`.

### Remote attachments

The `ycoding` executable has no `remote attachment` command, and no native client in this workspace reads managed attachments through a relay profile. Native clients read an attachment with the `session.attachment.read` operation over their local connection, and the browser reads it over its authenticated relay connection (`apps/tui/assets/cli-surface.json`, `infra/cloudflare/src/relay/binary-core.ts`).

### Update shipped prompts, agents and commands

Installing a release never changes the files in your config folder. `ycoding config update --check` lists what differs from the shipped texts, writes nothing and exits 0 when the folder is current and 1 when something would change. `ycoding config update` applies the list:

```text
updated   prompts/main.md
added     commands/dev:plan.md
kept      agents/zeus.md (your own agent under a built-in name, without `builtin_role: true`)
1 added, 1 updated, 1 kept, 42 current in <config>
Previous files: <config>/.backups/20261224-120000
Undo with: ycoding config restore
```

- Prompts and roles keep the file's own frontmatter; only the body is replaced. Commands are replaced whole but keep your `agent`, `model` and `subtask`. An existing model-family prompt is updated; an absent one stays absent.
- `ycoding.jsonc`, `cli.json`, `tui.json`, guardrails, skills, plugins, `AGENTS.md`, credentials, `repos/` and files YCoding does not ship are never touched.
- The previous files go to `<config>/.backups/<YYYYMMDD-HHMMSS>/` before the first write; the 10 newest backups are kept, and a backup that holds files saved by `restore` is never removed. `<config>/.backups/.gitignore` keeps the backups out of a Git repository in the config folder. A write that fails puts the files already written back and exits 1. A symbolic link at a shipped path, its folder, `.backups` or its lock file is refused, and a second command running at the same time stops with a message. A folder under `.backups/` counts as a backup only when everything in it proves that `config update` made it: a real folder with a timestamp name, a manifest that names shipped files once each, the copies those records need, and nothing else but the `unfinished` mark, `edited-<time>/` folders, a temporary file of an interrupted command and the Finder's `.DS_Store`. A link, a hard-linked or unreadable file or any other entry disqualifies the folder: it is never restored from or removed. `restore` uses the newest folder that passes. Pruning removes only finished backups without saved edits, temporary files or `.DS_Store`, one checked file at a time and never a whole tree; other folders stay and do not count towards the 10. Temporary files have random names and are never written over an existing file; a killed command can leave one behind.
- `ycoding config restore` puts the newest backup back and removes what that update added unless you edited it since. Run it again if it is interrupted; it also finishes undoing an interrupted update. A backup stays marked unfinished until its update or restore completes. If you run `config update` again instead, the new backup takes over the original files from the unfinished one and keeps edits made in between under `edited-<time>/`, so one `restore` still returns the files from before the interrupted run. A file you edited after the update is saved under `edited-<time>/` inside that backup first.

The commands run the bundled `ycoding-runtime config` against the channel's global config folder. They work with the service running or stopped and never start it, stop it or open the store. When `ycoding update` finds shipped texts that differ from the folder, it ends with `Your prompts, agents and commands were not changed. See what is new: ycoding config update --check`.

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

Removed or unknown keys are dropped individually without discarding unrelated settings. Each dropped item is logged and exposed through `config.diagnostics` with its document path, JSON path, reason, and message; security recovery also carries `failClosed: true`. The TUI reports ignored documents, dropped items, and fail-closed recovery with distinct error toasts and Configuration entries in Status.

The MCP shape where server names appear directly under `mcp` is also rejected. Use `mcp.servers`.

## Complete top-level runtime fields

| Field                   | Type                                  | Purpose                                                                                               |
| ----------------------- | ------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `$schema`               | string                                | Optional editor metadata only.                                                                        |
| `shell`                 | string                                | Preferred shell for terminal and shell execution.                                                     |
| `sandbox`               | object                                | OS shell sandbox writable roots (`writable_paths`) and network policy (`deny` or `allow`, default `deny`). |
| `shell_memory_limit_mb` | non-negative integer                  | Default shell command process-tree memory limit in MiB; zero disables the default.                    |
| `model`                 | model selector                        | Default model.                                                                                        |
| `model_context_window_tokens` | positive integer                  | Global cap for larger model context windows; defaults to `500000`.                                    |
| `model_fallbacks`       | record                                | Models that rerun a failing Step, keyed by `provider/model`; see [Model fallbacks](#model-fallbacks). |
| `default_agent`         | string                                | Default selectable primary agent.                                                                     |
| `autoupdate`            | boolean or `notify`                   | Global TUI preference. `false` disables automatic checks, not `/update`.                    |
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
| `compaction`            | object                                | Selective-compaction retention, budget, and manifest policy.                                             |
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
| `harness`               | object                                | Repository lessons, first-pass checks and separately opted-in local experiments. `enabled: true` opts into learning. A mode alone enables neither learning nor trials. Trusted `trials: true` opts into trials, sequential by default. `enabled: false` or `mode: "disabled"` disables both. See [limits and operator trust](./harness.md#configuration) and [commands](./harness.md#operator-commands). |
| `efficiency`            | object                                | Helper-model, prompt-cache, and provider-continuation policy.                                         |
| `image_analyzer`        | object                                | Image analysis fallback for text-only models.                                                         |
| `live_control`          | object                                | Live control planner, speech, visual sharing and panel preferences; read from the global file only. See [Live control](#live-control). |
| `voice`                 | object                                | Shared Voice Chat and Live Control cloud voice: `enable`, `provider`, `openai`, `google`; see [Conversational voice providers](#conversational-voice-providers). |
| `meeting`               | object                                | Meeting capture and live transcription: `enable`, `provider`, `google`, `openai`; see [Conversational voice providers](#conversational-voice-providers). |
| `experimental`          | object                                | Subagent depth and resource policies.                                                                 |

### Shell sandboxing and memory limits

Every root Session family starts in `sandboxed` execution mode by default and can switch to `full_access` through `session.autonomy.set` (`{ "execution": "sandboxed" | "full_access" }`), `/sandbox`, or the client autonomy controls. Mode switches apply to later shell commands only; running commands keep the mode they started in. In `sandboxed` mode, agent shell commands run under the platform OS sandbox backend (macOS `/usr/bin/sandbox-exec`, Linux `bwrap`) and never fall back silently. When no backend is available or the backend cannot confine the command, an agent `shell` call asks the `sandbox_escalation` permission with the backend's reason in its metadata and removes file and network restrictions only after approval; a command you run yourself from a client fails with an error naming the missing backend.

In **Full Access**, YCoding runs the configured shell directly, without adding an OS sandbox. On macOS this includes commands such as `/usr/bin/open`. Permissions, Session guardrails, restrictions inherited from the host process and macOS privacy controls still apply.

In **Sandboxed** mode on macOS, agent shell commands require Seatbelt even after a one-command escalation. They cannot send Apple events or execute `/usr/bin/open`, `/usr/bin/osascript`, `/usr/bin/shortcuts` or `/usr/bin/automator`. These automation restrictions do not apply to commands you enter directly in a client, PTYs or language servers. Use [Session Interaction](./runtime.md#session-interaction) for app and browser control.

`sandbox` configures the sandbox policy in global and project configuration:
- `sandbox.writable_paths`: optional array of additional writable directory paths (absolute or `~/`). By default, writes are allowed only to the Location workspace root (VCS worktree root or Location directory), the Git common directory when inside a Git checkout, system temp roots (`/tmp`, `/private/tmp`, `/var/tmp`, `/private/var/tmp`, `/var/folders`, `/private/var/folders`, `$TMPDIR`), YCoding global data/state/cache/tmp/log directories, the supported harness CLI homes `~/.claude`, `~/.claude.json`, and `~/.gemini` when they exist, and `/dev/null`, ttys, and `/dev/fd`.
- Top-level `permissions` rules with action `external_directory` and effect `allow` also add writable roots. A resource written as an absolute or `~/` directory ending in `/*` or `/**` (for example `~/.ycoding/config/**`) adds that directory when the configured rules resolve its contents to `allow` and no overlapping configured `deny` or `ask` rule applies. Relative resources, parent traversal, and directory names containing another wildcard are excluded. Overlap checks conservatively include ancestor and descendant patterns, aliases and unresolved paths, including `*` action rules. Effective Session and agent `deny` rules also exclude overlapping roots; agent allows and remembered approvals do not add roots.
- `sandbox.network`: `"deny"` (default, loopback and Unix sockets only on macOS, `--unshare-net` on Linux) or `"allow"`.

The former `shell_sandbox` key is removed and rejected by configuration validation.

When the sandbox blocks a command, the model reruns it with `escalate: true` on the `shell` tool. The call asks the `sandbox_escalation` permission (built-in agents default to `ask`) with the same POSIX segment resources and `<token> *` prefix grants as `shell`, lifts filesystem and network restrictions for that command after approval, and leaves the Session in Sandboxed mode. The Session's permission mode settles every `sandbox_escalation` request: Manual asks you, Approve for me lets the reviewer model approve or escalate to you, and Auto approves. Every sandboxed process starts through `shell`, so network commands and shell calls made from `execute` code mode escalate the same way. An `always` reply records a durable root-family grant that applies while Sandboxed. Explicit denies, ceilings and guardrails still apply, and Full Access ignores `escalate`. Running `agy` through `shell` follows these same rules, even when the executable also serves a configured provider.

The model-facing shell tool waits for the result unless called with `background: true`. Its `timeout` input is not a configuration field. It accepts whole milliseconds up to 3,600,000 (one hour); omission or `0` selects the finite 600,000 ms default. Values above one hour are rejected. A foreground command that remains active after 300,000 ms is moved to the background without being terminated; its selected timeout still applies.

`shell_memory_limit_mb` sets the Location-wide default for non-interactive shell commands. The shell tool's `memory_limit_mb` input overrides it for one command; zero explicitly selects unlimited memory. Omission uses the configured default, and omission with no default remains unlimited.

A finite limit supplies `GOMEMLIMIT=<limit>MiB` to Go runtimes and appends `--max-old-space-size=<limit>` to `NODE_OPTIONS` for Node processes. Child Go and Node runtimes receive these soft hints (`apps/core/src/platform/shell/mod.rs:217`).

On macOS and Linux, YCoding samples aggregate resident memory for the detached shell process group every 250 milliseconds and terminates the group with status `memory-limit` after a sample exceeds the limit. Sampling can overshoot between checks, shared pages can be counted more than once, and a command that deliberately creates a new process group can escape aggregate accounting. This is resource control, not a security boundary or a kernel hard limit. Windows rejects a finite shell memory limit because the current process abstraction cannot assign the command to a Job Object before it starts.

POSIX shell termination records the original leader's PID and start identity, checks group membership before each signal, sends SIGTERM, and allows three seconds before escalating to SIGKILL. An observed empty group or a live replacement leader permanently ends that handle's ownership; otherwise cleanup signals the group even after its leader exits. Confirmation after SIGKILL is bounded to one second, independently of stream closure. These intervals apply to explicit removal, timeout, memory-limit enforcement, failed output capture, and service or process-scope cleanup; they are not configurable. Descendants that leave the group are outside this boundary and are not signalled; one that holds the capture pipe open delays a normal exit's settlement until timeout, memory-limit enforcement, removal, or teardown, while timeout and memory-limit enforcement end capture at end of file, 100 ms without new data, or 1 s after the forced drain began, whichever comes first. Ownership-read, signalling, or confirmation failures make removal fail and retain live process tracking, its ledger row, and output. Timeout and memory-limit commands receive their corresponding terminal statuses only after successful cleanup; cleanup errors fail waiters rather than report successful cancellation. Windows retains `taskkill /T /F` tree termination.

### Field defaults and nested Schema contract

The field reference below expands the overview. `unset` means the field is optional in Schema and has no default specified here.

| Field path                                        | Exact type or closed values                                                    | Default         | Operational remark                                                                                       |
| ------------------------------------------------- | ------------------------------------------------------------------------------ | --------------- | -------------------------------------------------------------------------------------------------------- |
| `$schema`                                         | string                                                                         | unset           | Editor metadata only.                                                                                    |
| `shell`                                           | string                                                                         | unset           | Shell executable or command selector.                                                                    |
| `sandbox`                                         | `{ writable_paths?: string[], network?: "deny" \| "allow" }`                   | `network: "deny"` | OS shell sandbox additional writable paths (absolute or `~/`) and network policy.                       |
| `shell_memory_limit_mb`                           | non-negative integer `<= 1048576`                                              | unset           | Default sampled resident-memory limit in MiB; zero means unlimited.                                      |
| `model`                                           | model selector                                                                 | unset           | Session/agent model fallback.                                                                            |
| `model_context_window_tokens`                     | positive integer                                                               | `500000`        | Global default cap applied when a model reports a larger context window.                                  |
| `model_fallbacks`                                 | record of `provider/model` to at most 3 distinct model selectors               | unset           | Ordered models that rerun a Step when its model is unavailable, out of quota, or exhausts retries.       |
| `default_agent`, `username`                       | string                                                                         | unset           | Primary agent ID and display identity.                                                                   |
| `autoupdate`                                      | boolean \| `notify`                                                            | unset           | Global TUI update notices; `false` disables automatic checks.                                                               |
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
| `live_control`                                    | `Config.LiveControl`                                                           | defaults below  | Live control preferences; only the global `ycoding.json`/`ycoding.jsonc` is read.                        |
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
| `providers.<id>.route`                                                                                                       | `oauth` \| `acp` (`anthropic`) | `oauth` | Execution route for `anthropic` managed Claude Code accounts: direct Claude Code Messages OAuth over HTTP (`oauth`) or local `claude-agent-acp` over ACP (`acp`). Anthropic API keys always use direct HTTP Messages. Antigravity has no route setting; the connection chooses it (see [Antigravity routes](#antigravity-routes)). |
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
| model `.limit.context`, `.input`, `.output`                                                                                  | positive integer (`.context`, `.input`), integer (`.output`)                                                    | unset                           | Declared model limits. A positive `limit.input` caps the model's input budgeting window alongside `limit.context` and is capped by the effective context window. A model with no known `limit.context` is sent without YCoding's input budget check: nothing compacts it automatically or retries an overflow (the error shows the provider's message and the `limit.context` key to set), `/compact` refuses until a limit is set, no output cap is sent without `limit.output`, and clients show its window as unknown. |
| model `.api`                                                                                                                 | `chat` \| `responses`                                                                                           | unset                           | OpenAI-compatible request surface; `responses` overrides the source default and the catalog value.                                                                                |
| `formatter.<name>`                                                                                                           | `{ disabled?, command?: string[], environment?: Record<string, string>, extensions?: string[] }`                | unset                           | Formatter override.                                                                                                                                                               |
| `lsp.<name>`                                                                                                                 | `{ disabled: true }` \| `{ command: string[], extensions?, disabled?, env?, initialization? }`                  | unset                           | LSP override.                                                                                                                                                                     |
| `attachments.image.auto_resize`                                                                                              | boolean                                                                                                         | unset                           | Image resizing.                                                                                                                                                                   |
| `attachments.image.max_width`, `.max_height`, `.max_base64_bytes`                                                            | positive integer                                                                                                | unset                           | Image limits.                                                                                                                                                                     |
| `tool_output.max_lines`, `.max_bytes`                                                                                        | positive integer                                                                                                | unset                           | Output truncation thresholds; `max_bytes` also bounds stored base64 strings in structured tool metadata.                                                                          |
| `watcher.ignore`                                                                                                             | string[]                                                                                                        | unset                           | Watcher ignore patterns.                                                                                                                                                          |
| `compaction.keep_recent_messages`                                                                                            | non-negative integer                                                                                            | `20`                            | Upper bound of newest complete messages a compaction retains while they fit within half of the target input budget. A request that must be sent now may keep fewer. Model-switch boundary advice requires an explicit value. |
| `compaction.reserved_output_tokens`                                                                                          | non-negative integer                                                                                            | `0`                             | Output-token reservation used by compaction helper requests.                                                                                                                      |
| `compaction.context_safety_margin_tokens`                                                                                    | non-negative integer                                                                                            | `4096`                          | Tokens subtracted from the effective input window to compute the hard input cap (`effective_input_window - compaction.context_safety_margin_tokens`, with no output-token reservation) for context-pressure and model-switch fit calculations. |
| `compaction.timeout_seconds`                                                                                                 | non-negative integer                                                                                            | `60`                            | Total provider-assisted checkpoint-generation budget across all helper calls; expiry stops helper traffic and uses the local canonical checkpoint. With `0` help ends after 600 seconds. |
| `goal.stall_timeout_seconds` | positive integer | `600` | When the Session or one of its ancestors has an active goal, stop a tool call after this many seconds without a progress update, or fail a provider stream after this many seconds without an event. Every progress update a tool publishes restarts its clock, including the one-second progress of a running shell, which stays bounded by its own process timeout. An open permission, question, guardrail or Form request in the Session, or the Session waiting as a managed child task for its parent's answer, restarts the clock instead of stopping the call. |
| `compaction.max_output_tokens`                                                                                               | non-negative integer                                                                                            | `0`                             | Compaction helper output cap, never raised; `0` uses the model cap. A helper that cannot work within it is not called.                                                                                                                             |
| `compaction.max_manifest_bytes`                                                                                              | non-negative integer                                                                                            | `65536`                         | UTF-8 cap for one strict ContextManifest candidate.                                                                                                                               |
| `compaction.max_internal_passes`                                                                                             | non-negative integer                                                                                            | `8`                             | Maximum physical manifest-generation calls, including repair attempts.                                                                                                            |
| `compaction.advisory`                                                                                                        | any                                                                                                             | unset                           | Accepted from earlier versions and without effect: automatic compaction starts at 70% of the input budget and aims for 40%.                                                       |
| `guardrails.enabled`                                                                                                         | boolean                                                                                                         | unset                           | Guardrail switch.                                                                                                                                                                 |
| `guardrails.max_concurrent_shells`, `.max_concurrent_subagents`, `.max_pending_reviews`, `.shell_wait_seconds`               | positive integer                                                                                                | unset                           | Root-Session-family caps for running shells, running subagents, pending reviews, and open review-box items; seconds a shell waits for a slot.                                     |
| `provider_usage.refresh_interval_seconds`                                                                                    | integer 1–86400                                                                                                 | `300`                           | Minimum interval between scheduled provider inquiries in seconds. Global configuration only.                                                                                      |
| `provider_usage.codex_app_server.command`                                                                                    | non-empty string                                                                                                | required when object is present | Direct executable, not a shell command.                                                                                                                                           |
| `provider_usage.codex_app_server.args`                                                                                       | string[]                                                                                                        | unset                           | Executable arguments.                                                                                                                                                             |
| `provider_usage.codex_app_server.cwd`                                                                                        | string                                                                                                          | unset                           | Client working directory.                                                                                                                                                         |
| `provider_usage.codex_app_server.timeout_ms`                                                                                 | positive integer `<= 30000`                                                                                     | unset                           | App-server timeout.                                                                                                                                                               |
| `efficiency.title`                                                                                                           | `local` \| `model` \| `off`                                                                                     | `local`                         | Title policy.                                                                                                                                                                     |
| `efficiency.prediction`                                                                                                      | `auto` \| `manual` \| `off`                                                                                     | `auto`                          | Next-message prediction policy (`auto` generates on idle settlement, `manual` runs only on `/suggest`, `off` disables prediction).                                                |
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

Set `provider_usage.refresh_interval_seconds` in the global configuration file (`ycoding.jsonc` or `ycoding.json` in the global configuration directory, `~/.ycoding/config` by default or `YCODING_CONFIG_DIR`); a Location configuration reload applies the updated interval without restarting the runtime. The value is an integer from 1 to 86400 seconds; an absent, non-integer or out-of-range value uses the default of 300 seconds (five minutes). For example, `{"provider_usage":{"refresh_interval_seconds":120}}` selects two minutes. A dedicated provider-limit worker checks loaded Locations even with Usage closed, independently of local usage publication. Checks for one provider account run on a fixed monotonic schedule counted from its first check (0, 300, 600 seconds with the default; 0, 120, 240 with 120): a check that became overdue while the machine slept runs once on wake instead of once per missed slot. Consecutive transient failures retain the last good snapshot as `stale`, back off exponentially up to at least one hour (or the configured interval when longer), and reset to the configured schedule on recovery; a provider's `Retry-After` defers the next check until it expires and is preserved across interval reloads. Local request accounting follows committed events independently of this interval. Refreshing the dashboard requests prepared data in the background and returns at once; it never forces a provider inquiry outside this schedule.

`provider_usage.codex_app_server` configures the optional Codex app-server. Set the command in trusted global configuration before startup, not in a project. Prefer an absolute executable path. `timeout_ms` applies per RPC (100–30,000 ms, default 3,000 ms). Its output appears separately as **Codex app-server** with unknown account attribution; it does not replace or inherit a stored profile's quota. Provider usage refreshes use credentials already stored for the matching YCoding integration; they do not discover credentials from another application's files, keychain, or browser cookies.

Antigravity quota needs no configuration. On the ACP route (no Antigravity OAuth profile connected), the refresh worker runs the same `agy` executable as the ACP route as `agy usage --json` and reports the CLI's signed-in account as one **Antigravity** snapshot; YCoding never reads the CLI's credentials itself. See [provider usage](../specs/provider-usage.md#antigravity-cli).

OpenRouter always attempts `GET https://openrouter.ai/api/v1/credits` with its configured account key, even without management metadata. When permitted, **Credits** measures lifetime usage against purchased credits and **Balance** is remaining credit; a 401/403 on this optional call leaves balance absent while `/key` spend remains available. `/key` supplies measured Today, This Week, and This Month spend and a Key Limit only for capped keys. Its current-window used amount is the cap minus `limit_remaining`, not lifetime key usage.

Claude Code OAuth exposes Session, Weekly, model-scoped weekly, and Extra usage from Anthropic's usage endpoint; Codex OAuth or a configured app-server exposes Session, Weekly, Spark, reset credits, and Extra usage. These provider-internal metrics are best effort. The Usage view separately shows **YCoding local** Today spend from retained, priced provider requests for available Claude and OpenAI/Codex providers. This provider-wide local amount is not attributed to a credential profile, does not read another application's session logs, and is not an account-wide provider charge; unpriced requests cannot create a dollar amount, while a recorded $0.00 remains a measured zero. Missing values stay unreported.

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

To override the Session model used by Answers Auto, set the existing hidden agent selector:

```json
{
  "agents": {
    "auto": {
      "model": { "providerID": "openai", "model": "example-fast", "profile": "example" }
    }
  }
}
```

The profile and variant are optional. Use a model and profile available in your own configuration; this selector never falls back to another model or profile. Without it, Answers Auto uses the Session’s selected model, profile and variant.

The variant is optional; omission uses the selected model's settings and is not a named variant. YCoding does not create `default` or `base` variants for omission. Every explicit variant ID must be offered by the selected model, or model resolution fails with `VariantUnavailableError`; source-offered IDs retain their names and settings. An offered `none` variant can select reasoning effort `none` on OpenAI models. The TUI variant cycle includes an offered `none` variant.

Catalog reasoning variants reach the provider request in each provider's own format: native OpenRouter variants send their `reasoning` object (`effort`, `enabled`, or `max_tokens`), merged with any configured OpenRouter reasoning options.

`gpt-6.3-astra` and `gpt-6.3-astra-fast` also offer the `persistent` variant. It can run for hours and use much more quota. Requests send reasoning effort `disabled`, the value Codex sends for it, and add developer text that asks the model to keep working until the goal is verified, with a deadline 24 hours away that is renewed every 12 hours while the variant stays selected. The text and budget come from the account's Codex model catalog when it carries them, and a ChatGPT account whose catalog does not list `persistent` is not offered it. Choosing another variant appends a message that ends the mode. The variant grants no permission, Stop ends the run as always, and nothing selects it automatically: helpers, the decision model and subagents that do not name it use the model without it.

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
- On an explicit OpenAI organization, project or API-key spending ceiling, the runner skips other models on the exhausted profile. It does not search for an account outside the configured list.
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

`prompt_cache.anthropic_ttl: "adaptive"` requests a one-hour lifetime for root Session steps on eligible models and five minutes for child steps, compaction helpers and models without extended-TTL support. This applies only when markers are sent. Model-generated titles and goal calculations omit generated markers. The setting does not establish what the provider retained or charged.

`prompt_cache.family_scope: "family-experiment"` applies only to direct public OpenAI HTTP Responses requests with GPT-5.6-or-later generated breakpoints, a valid admitted shared-context snapshot and verified account identity. Compatible requests within the stored root family can share the experimental key; the family root, baseline namespace, actual model, variant, route, connection, effective semantic options and selected-context digest partition it. Permissions are enforced separately; an equal key does not authorize identical content. `openai_mode: "implicit"`, Codex, WebSockets, OpenRouter and other routes keep Session-local keys. The setting changes neither provider retention nor continuation ownership. It makes no live cache-hit or savings guarantee; see [provider efficiency](./provider-efficiency.md#selected-context-and-compatible-family-experiments).

## Live control

`live_control` holds the preferences for [Session Interaction](./runtime.md#session-interaction) live control: which model plans each step, where speech and visual context go, and how the floating panel behaves. YCoding reads it only from the global `ycoding.json` and `ycoding.jsonc`; a project file cannot choose a planner, widen visual sharing or turn off `local_only`. Invalid units are dropped with a `config.diagnostics` entry, and an unreadable global file leaves every default in place. Settings never start a microphone, a capture stream or a planner request on launch.

A working local-only configuration, with a non-OpenAI model served by `llama-server` on loopback:

```jsonc
{
  "providers": {
    "llama": {
      "name": "Local llama-server",
      "package": "@ai-sdk/openai-compatible",
      "settings": { "baseURL": "http://127.0.0.1:8080/v1" },
      "models": { "qwen3-8b": { "name": "Qwen3 8B (local)" } }
    }
  },
  "live_control": {
    "planner": "llama/qwen3-8b",
    "local_only": true,
    "speech": { "input": "system", "output": "system", "language": "en-US", "stop_phrases": ["stop control"] },
    "visual": "local",
    "target": "ask",
    "mode": "attended",
    "shortcut": "cmd+shift+l",
    "pointer_speed": "normal",
    "keep_typing_focus": true,
    "login_agent": false,
    "instructions": "Prefer keyboard actions."
  }
}
```

| Field | Values | Default | Effect |
| --- | --- | --- | --- |
| `planner` | `session` or a [model selector](#model-selectors) | `session` | The model that plans each step. `session` inherits the Session's selected model and profile. A missing or unavailable model is reported; YCoding never selects another model. |
| `local_only` | boolean | `false` | Refuses a planner whose route is not HTTP on a loopback host (`localhost`, `127.0.0.0/8`, `::1`) with the gap `local planner`, instead of switching models or sending data off the Mac. |
| `speech.input` | `system`, `local`, `off` | `system` | `system` uses on-device Apple speech recognition; `local` uses the local streaming recognizer (sherpa-onnx) with the model directory in `speech.local_model`; `off` keeps typing only. |
| `speech.output` | `system`, `silent` | `system` | Local speech synthesis or no spoken output. `silent` also refuses the optional cloud-voice progress speech described under [conversational voice providers](#conversational-voice-providers). |
| `speech.language`, `speech.voice` | non-blank string | system locale and voice | Recognition and local synthesis language (BCP 47) and the installed voice identifier. A cloud voice chosen in Voice & audio is separate and is used for Live Control only after the opt-in below. |
| `speech.stop_phrases` | non-blank string[] | client default | Local phrases that trigger Stop control while listening, independent of the planner. |
| `speech.local_model` | non-blank path | unset | Model directory for `speech.input: "local"`. |
| `visual` | `off`, `local`, `planner` | `off` | `local` allows window-scoped capture and on-device text recognition only; `planner` also sends one bounded window image per step to the planner when its catalog lists image input. |
| `target` | `ask`, `suggest_last` | `ask` | `suggest_last` preselects the previously approved app in the target picker; the user still selects it and a new grant is issued. |
| `mode` | `attended`, `background`, `show` | `attended` | Default panel mode: Work with me, Work in background, or read-only Show me. |
| `shortcut` | non-blank string | client default | Shortcut that opens the floating panel. |
| `pointer_speed` | `slow`, `normal`, `fast`, `instant` | `normal` | Speed of the visible pointer in attended mode. The service reads it from the global configuration when it starts and sends it with each attended or show-me attach. |
| `keep_typing_focus` | boolean | `true` | Keeps keyboard focus in the steering field so typing while the microphone is on is a correction. |
| `login_agent` | boolean | `false` | When `true`, the macOS service runs `ycoding-interaction --login-agent register` at start, adding the YCoding Interaction shortcut agent as a login item. It is never registered otherwise; setting it back to `false` does not remove an existing login item. |
| `instructions` | string | unset | Extra planner instructions appended to the planner system text. |

The runtime writes these preferences with `Configuration::write_live_control` and resets them with `Configuration::reset_live_control`, which replaces the section with `{}` in the global file while preserving comments and unrelated keys. Both writes are refused unless the Location's mutation policy allows global configuration changes.

### Planner routing

The planner is routed by the capabilities the selected model's catalog entry and route verify, never by brand or model name:

| Verified capability | Channel | Behavior |
| --- | --- | --- |
| `capabilities.tools` | Tool | One forced `live_control_step` tool call. Its input is validated and mapped to the existing `interaction` operation. |
| No tools, route supports JSON schema output | Proposal | The model receives numbered controls (labels, roles, allowed actions, no control IDs) and must answer with exactly one strictly typed JSON proposal. Extra text, unknown controls, a stale revision or an action the control does not allow is rejected before dispatch, with one bounded correction; a second rejection leaves the planner in guidance mode with no action. |
| Neither | Guidance | The model explains where to act. Its prose is shown to the user and never parsed for commands. |
| `capabilities.input` lists `image` or `vision`, and `visual: "planner"` | Adds an image | One bounded window frame per step. A suggested point must name the current frame, lie inside the window and resolve to exactly one observed control; otherwise the location is highlighted and the user is asked to act. |

The proposal schema offers a `point` field only when a frame is shared with the planner. Show me requests only highlight or guidance steps. A new intent revision (a correction, pause or Stop) cancels the in-flight planner request and its late answer is discarded. Missing capabilities are reported by name and remedy: `structured action output`, `image input` and `local planner`.

### Talker loop

Each live-control Session runs one talker loop (`planner::talker::talk`) beside the Session runner, so steering never waits for a Step or its tool calls to finish. It keeps only the newest observation and the newest frame, and streams each proposal as events:

| Event | Meaning |
| --- | --- |
| `Begin` | A planner request started for an intent revision and observation revision, stamped with the capture time of the newest frame. |
| `Delta` | Streamed model text for preview; never executed. Deltas may be dropped under backpressure. |
| `Ready` | A validated plan for that intent. Only a `Ready` proposal may be turned into an `interaction` input. |
| `Cancelled` | The proposal ended without a plan: `superseded` (a new instruction), `stop_action` (the Stop action control), `stopped` (Stop control), `planner_offline`, or the pause reason, such as `user_takeover`. |

A committed instruction (typed, or a stable spoken transcript) cancels the in-flight proposal before it can become `Ready` and plans the new intent; while a task is live, the instruction is a correction and the planner sees it after the instruction it corrects. Pause cancels the in-flight proposal and plans nothing until Resume, which carries the new intent revision and waits for a fresh observation. The Stop action ends the live task, so the next instruction starts a new one. Revisable speech never starts a plan; while the user is speaking a finished proposal is held and released when speech ends, or discarded if the speech becomes a correction. After an action the next step is planned only from a fresh observation revision, with the last outcomes as context; a highlight or guidance step ends the task, and one instruction plans at most eight steps.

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

Daybreak is OpenAI's Trusted Access for Cyber program with two access levels, `daybreak_blue` and `daybreak_red`, selected per Session as `session.daybreak`; an absent value is off and requests keep standard safeguards. ChatGPT connections discover Daybreak availability from the authenticated Codex model catalog at startup and when the active connection changes. Catalog requests use Codex catalog client version `0.177.4`, independently of the YCoding release version. Each ordinary model entry advertising `daybreak_blue` or `daybreak_red` in `available_access_programs.cyber` carries an advertised `daybreak` list containing exactly those programs. Discovery runs in the background with a three-second timeout; missing, unknown, invalid, or unavailable metadata never blocks ordinary model use. Changing the connection clears the previous account's discovery, and late responses cannot restore it.

Use `/daybreak blue`, `/daybreak red`, or `/daybreak off`, or the Daybreak command in the landing or Session command palette. Without an argument, `/daybreak` cycles off → blue → red → off, offering only programs the selected model profile advertises. An explicit named profile uses its own advertised programs, including an empty list; it does not inherit model-wide programs. The provider default uses the model-wide advertisement. The model picker lists ordinary models, not separate Daybreak entries. A landing selection updates the header immediately without creating a Session; it is saved durably as `session.daybreak.set` after Session creation and before the first prompt or explicit goal starts. A Session toggle saves the selection immediately. If saving fails, the prompt or goal does not start. The header shows `Daybreak Blue` or `Daybreak Red` beside the current model name; an unsupported model, profile, or provider shows the saved selection as `(inactive)`. Switching back to a supported model or profile restores the selected mode; `/daybreak off` clears it and removes the indicator.

Requests carry `access_programs: { cyber: <program> }` only when the provider is `openai`, the credential is ChatGPT OAuth, the resolved route is a Codex HTTP or WebSocket backend route, and the active model advertises the selected program. Unsupported models, API-key credentials, custom providers, GPT through OpenRouter, and Anthropic omit the field while retaining the stored Session selection. Discovery is not entitlement: missing metadata does not establish an authorization denial, and neither plan names nor a ChatGPT UI toggle grant inference access. OpenAI still enforces authorization. Daybreak does not change YCoding permissions, guardrails, or autonomy.

The Core `websearch` tool is provider-independent local search backed by Exa or Parallel. The Exa route calls the hosted Exa MCP `web_search_advanced_exa` tool with Exa 3.0 Dynamic Highlights enabled and `enableHighlights` set. `type` is `auto` (default) or `lite`; `lite` serves cached content only and rejects `contextMaxCharacters` and `maxAgeHours`. `maxAgeHours` of `0` fetches live content, and omitting it uses cached content with live fallback. Parallel ignores `numResults`, `type`, `contextMaxCharacters`, and `maxAgeHours`. `EXA_API_KEY`, when set, is sent in the `x-api-key` header and never in the URL. An MCP result flagged `isError` fails the tool call. It is distinct from `OpenAI.webSearch(...)`, which adds OpenAI-hosted `web_search` to a direct Responses request and executes at OpenAI.

When `openai_extended_retention` is true, supported pre-GPT-5.6 direct OpenAI requests use `prompt_cache_retention: "24h"`. GPT-5.6-and-later `auto` and `explicit` requests send `prompt_cache_options.ttl` (`"30m"` by default, with `"12h"` also supported as a minimum reuse lifetime); neither is a hard expiry and OpenAI applies a separate 24-hour maximum. Direct OpenAI Responses also accepts `serviceTier` values `"auto"`, `"default"`, `"flex"`, `"priority"`, and `"ultrafast"`. The `openai_extended_retention` setting remains false by default because pre-GPT-5.6 extended provider retention may have different privacy and eligibility properties.

`openai_responses_continuation` never changes `openai_responses_state`. The default `stored` state sends `store: true` on direct OpenAI Responses requests; choose `stateless` to send `store: false` and disable durable response-ID continuation. A validated follow-up on the same socket can still reuse a process-local anchor. On direct OpenAI HTTP and WebSocket routes, request-body settings cannot change `store` or insert, replace or clear `previous_response_id`. Matching values and unrelated fields remain valid. Provider and model defaults cannot choose a response ID or its input boundary. See [OpenAI Responses continuation](./provider-efficiency.md#openai-responses-continuation). Enabling extended cache retention or stored Responses state may change provider data-retention behavior; make that choice explicitly.

The default `local` title mode makes no provider request. Set `title` to `model` for model-generated titles; `title: "off"` leaves the initial generated Session title unchanged. Explicit `/goal <text>` calculation always uses a model, while resuming a retained goal does not recalculate it.

### Next-message prediction

| Key                                        | Type                        | Default   | Contract                                                                                                                                                                                        |
| ------------------------------------------ | --------------------------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `efficiency.prediction`                    | `auto` \| `manual` \| `off` | `auto`    | Runtime prediction mode. `auto` generates one follow-up suggestion when an eligible root Session becomes idle, `manual` runs only on `/suggest`, and `off` disables both.                       |
| `efficiency.helper_models.prediction`      | model selector or `session` | `session` | Resolve like the title helper: explicit `agents.prediction.model` wins, otherwise use this selection or the Session/default model.                                                              |
| TUI `keybinds["prompt.prediction.accept"]` | key binding                 | `right`   | Tab or this configurable shortcut fills only while the prompt is empty and a ghost suggestion is shown; never sends. Tab and the configured shortcut retain normal behavior otherwise.          |

Next-message prediction is owned and driven by the runtime. In the default `auto` mode, the Location's prediction service watches Session state transitions and generates one suggestion per completed assistant reply once an eligible root Session becomes idle, caches it in memory, includes it in `session.snapshot`, and pushes live updates and clear events (`text: ""`) over `session.prediction.updated`. `/suggest [hint]` in the TUI or web composer opens a dialog with **Project memory (this repository)** and **Global memory (shared knowledge)**, both unselected by default, to request a fresh suggestion with optional memory scopes and hint. The hidden primary `prediction` agent has its own prediction system prompt and no tools. Override its prompt with `agents.prediction.system` if needed. The helper receives the latest user and assistant text, bounded to 2,000 and 4,000 characters, and the optional hint, bounded to 2,000 characters. Each selected memory scope adds at most three search hits with snippets of at most 600 characters when the selected agent's effective `memory_read` is `allow` or `ask`; `deny` skips that scope, and memory failures degrade to conversation-only prediction. Accepted output is a single line of 2–40 words and at most 400 characters. Prediction requests use ordinary provider pricing, usage, and privacy policies, including accounting for partial usage before cancellation. When the Session stops being eligible (input admission, execution start, active goal, open review or live ask, active child task, agent/model switch, revert, move, archive, or delete), the runtime cancels in-flight prediction, evicts its cached suggestion, and emits a clear update. The TUI and web simply render the runtime's current prediction state as ghost text when the composer input is empty; typing or Escape hides it locally. TUI acceptance uses Tab or its configurable shortcut, defaulting to Right; web acceptance uses Tab, Right, or **Use suggestion**. Tab retains normal behavior when no suggestion is shown. Neither acceptance path sends or replaces a nonempty draft.

```json
{
  "efficiency": { "prediction": "auto", "helper_models": { "prediction": "session" } }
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

An unavailable configured model, failed provider request, or empty calculation leaves the prior goal unchanged. The runtime does not fall back to raw input or another model on that failure. Ordinary chat never rewrites an objective; the user replaces it with `/goal`, and the Session can change its own with the `goal` tool ([Goals](./runtime.md#autonomy)).

For titles, goals, and decision judgments, an explicit model on the matching hidden agent takes precedence over `efficiency.helper_models.<role>`; a missing value or `session` uses the current Session model. Local selective-compaction manifests resolve `helper_models.compaction.main` for main chats and `.subagent` for child Sessions before creating the helper child. An explicit configured compaction model takes precedence over the agent-pinned model; `session` selects the owner Session model directly, while a missing value retains the existing agent-model then owner-Session-model precedence. A subagent owner's `session` value means that subagent's own model. An explicitly selected helper model without a profile uses that provider's default profile, even when the helper owner selected another profile; inheriting the whole Session model retains its profile. If the inherited provider has no helper route, compaction uses the local canonical checkpoint generator without substituting another provider. Local jobs reuse a deterministic taskless child Session with the hidden primary `compaction` agent, the selected model, and provider/cache identity isolated from the owner. On a ChatGPT/Codex Responses route, remote compaction uses the owner Session's model regardless of the helper selection; if remote compaction fails, the same job uses the configured local helper. Direct OpenAI Responses can compact inline on its Session model without calling a helper. This changes no configuration shape.

## Permissions

The built-in `session_control` permission uses the action name (`get`, `todos`, `history`, `rename`, `pin` or `unpin`) as its resource. The `goal` permission uses the action name (`get`, `set`, `update`, `report`, `rework`, `complete`, `stop` or `clear`) as its resource. These controls check permission and guardrail policy. Disable the respective tools with `-ycoding.tool.session-control` or `-ycoding.tool.goal` in the plugin list. Neither tool can set autonomy categories, execution mode or defer.

Permissions are evaluated in order. Each rule has:

```json
{
  "action": "read",
  "resource": "src/**",
  "effect": "allow"
}
```

`effect` is `allow`, `deny`, or `ask`.

Interactive and deferred permission `always` replies record a durable root-family `session.permission.approved.1` grant tagged with the family's active execution mode (`sandboxed` or `full_access`). The grant survives restarts and applies across all Sessions in the root family without writing a project rule. Sandboxed grants apply only while Sandboxed; Full Access grants apply in both modes. For cleanly parsed POSIX shell commands, the command splits at pipelines, `&&`, `||`, and `;` (unwrapping `timeout`, `nohup`, `nice`, and `env` with assignments), evaluates each segment as a resource, and grants `<token> *` per literal executable. A change in arguments, flags, whitespace or simple quoting of that executable can reuse the grant. A second command needs its own coverage. Shell and sandbox escalation grants are separate. Substitutions, backticks, `$((…))`, brace expansion, non-literal command names, fd/network redirections, execution-changing assignments such as `PATH=…`, inline programs such as `sh -c`, and parse failures fall back to exact-line matching. Windows uses exact lines. An exact line is not a wildcard pattern. Existing saved Project permissions remain listed and removable and apply in both modes. Explicit denies, ceilings, coordinator denies, and native spending take precedence.

Automatic handling uses durable `{ mode: "normal", permissions, guardrails, answers, execution?, goal?, defer? }`. Each category is independent: `manual` waits for a typed decision without a helper call; `auto` applies category-specific automatic rules; Answers Auto uses a model for eligible questions without a valid default or unique recommendation. Permissions Auto settles every `ask` permission request once (`via: auto-permission`, `reply: once`), including explicit-decision requests and prior rejections; configured denies, permission ceilings, Project coordinator denies and native spending still hold. Guardrails Auto approves every guardrail `ask` review deterministically regardless of whether defer is active; `deny` rules always block. Answers Auto first uses a valid explicit default or unique `(Recommended)` option. Otherwise, ordinary choice and free-text Questions, Forms without external fields, and managed child questions use the hidden tool-less `auto` agent and typed decision engine with bounded transcript and task context. The helper uses the Session’s selected model, profile and variant unless `agents.auto.model` overrides them. An unavailable route, refusal or uncertain answer leaves the request unanswered for live handling or Defer; no alternative model or profile is substituted. Settlement validates the answer and rechecks the same request and inherited authority. Native spending, external actions, recovery and approvals retain their own gates.

Effective permissions use `auto` over `approve_for_me` over `manual` across managed-task ancestors, preferring the local Session on ties. Guardrails and execution mode use the root family choice. Answers use `auto` over `approve_for_me` over `manual` across managed-task ancestors. `inherited` identifies the supplying Session. A local Manual setting cannot cancel inherited Auto or Approve for me authority. Stored Session autonomy holding the retired value `yolo` reads as `auto`.

The TUI, Desktop, and Web apply Manual, Approve for me, Auto, and execution-mode selections directly.

Stored legacy `sleep` presence markers normalize to `defer: {}` on read; subsequent writes contain only `defer`. Historical immutable review events with reason `sleep_entry` remain decodable; new events use `defer_entry`. Stored obsolete review fields are ignored. Malformed autonomy state reads as Manual categories and Sandboxed execution.

Set a Session's categories with the approval item in the TUI status footer, `/always-ask`, `/approve-for-me`, or `/auto` (all three together), `/sandbox` (toggles execution mode), or the `session.autonomy.get` and `session.autonomy.set` operations through `ycoding api`; each category is independent. The `ycoding` executable has no `run` command and no `--permissions`, `--guardrails` or `--answers` flag.

Home-directory expansion applies to path resources for `external_directory`, `read`, and `edit`. It does not rewrite shell command text.

System temporary directories are exempt from ordinary outside-repository review and the `external_directory` ask: the runtime's temporary directory (`TMPDIR` when set), `/tmp`, `/private/tmp`, `/var/tmp`, `/private/var/tmp`, `/var/folders`, and `/private/var/folders`. Resolve targets and roots through symlinks before checking containment, including existing ancestors of new files. `/tmp` and `/private/tmp` identify the same directory where the system aliases them. Prefix lookalikes, `..` escapes, and symlinks resolving outside these roots receive no temp exemption. Explicit permission denies and Session ceilings still apply, including across directory aliases. This exemption grants only path scope: other tool permissions, mandatory human decisions, custom guardrails, destructive-action rules, and hard reviews remain in force. Project, ancestor, and home deletion protections also apply when those directories are inside temp.

The `lsp` tool asserts `lsp` and `read` on the target file before any file-based action, asks `external_directory` first for a path outside the Location, and asserts `lsp` on `*` for `restart`; both default to the `*` allow rule. Starting a language server asserts `lsp_server` with the resource `<origin>:<command line>`, where `origin` is `builtin`, `global` or `project` and the command line is the resolved launch command, for example `project:nixd` or `builtin:rust-analyzer`. The built-in default is `ask` for `project:*`, so a server that a project configuration defines needs approval before its executable runs; `builtin:*` and `global:*` follow the `*` allow rule. A refused server is skipped with a note in the result. The Session `write`, `edit` and `patch` diagnostics feedback starts servers through the same `lsp_server` check. Applying a code action that carries a server command asserts `lsp_command` with the resource `<server id>:<command>`, defaulting to `ask`. `rename` and code-action edits pass the `edit`, `external_directory` and `file_mutation` checks of the `edit` tool for every file they touch before anything is written. Server processes launch under the Session's execution mode and sandbox restrictions; when the sandbox cannot confine one it does not start.

The `worktree` permission controls listing and creating managed Git worktrees; its built-in default is `allow`, and the read-only BTW advisor asks. Creation also passes through the Session `file_mutation` guardrail. Managed worktrees are stored at `<data>/worktrees/<repo-key>/<name>`, where `repo-key` is `repo_` plus the SHA-256 of the canonical Git common directory, and branch names match directory names. Clean, merged, unreferenced managed worktrees older than `session_retention.days` are reclaimed automatically during [data directory housekeeping](./runtime.md#data-directory-housekeeping). Every checkout listed for the same Git repository (the main checkout and its linked worktrees) is treated as internal for `external_directory`. Built-in agents also allow `external_directory` for `<data>/*`, so the data directory and every descendant, including every managed worktree and another repository's, is reachable without an outside-directory prompt, and the Session guardrail exempts it as a data-directory descendant. Explicit permission denies and Session ceilings still apply to this default. Other outside paths remain external unless covered by the temporary-directory exemption above. Checkout trust comparisons use strict native filesystem resolution for Windows short-name aliases and require both checkout containment and matching canonical Git common directories. Canonicalization failures do not grant checkout trust.

The `interaction` tool asks `interaction` for every operation on a grant, adds `computer` for a macOS window or `browser_read` for a Chrome target, `browser_interact` or `browser_navigate` for actions, and `browser_script` for Script and Code mode runs. Resources are the granted origin and pathname, or the macOS bundle ID. For a named Mac app, discovery checks `interaction` on the platform and bundle and `computer` on the bundle before listing any windows. Only the signed runtime can attach through the [Mac helper](./computer-use.md#ycoding-interaction-helper-on-macos). A Chrome `confirm` for an irreversible action asks `browser_irreversible` for the same resources instead of a native extension prompt. Built-in agents ask for `browser_script` and `browser_irreversible` by default, so the Session's permission mode settles them; the other interaction actions follow the agent's general rules. Each `browser_script` request carries the run mode, the SHA-256 digest of the source and a single-line source preview of at most 200 characters in its metadata, and the TUI, Web and Desktop permission prompts show the mode, the preview and the first 12 characters of the digest. An explicit `browser_script` rule, a remembered approval or an autonomy mode settles it like any other `ask` action.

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

### Media permissions

These rules narrow the [optional generation tools](#subscription-media). They cannot register them.

Use `capabilities.tools` to hide `image_gen` or `video_gen` from both direct calls and Code Mode. To restrict a particular operation, use these permission actions and resources. The same pairs also identify the tool's guardrail reservations.

| Action | Resource | What it covers |
| --- | --- | --- |
| `image_gen` | `gpt_image` or `nano_banana` | Generate or edit with the selected subscription. The selected provider must also pass catalog policy. Nano Banana also checks `shell` for the fixed CLI launch. |
| `image_gen` | `save` | Copy an existing Session image without calling a provider. |
| `video_gen` | `flow` | Start or continue work on a Flow job. |
| `video_gen` | `status`, `cancel`, `resume` or `save` | Manage a job in the requesting Session. Resume also requires `flow`; a new job with `savePath` also requires `save`. |

If two image routes remain eligible and neither takes precedence, choosing one uses `question` on `*`. Without a valid choice, Core sends no image request.

Local inputs require `read`. An export requires `edit` and the `file_mutation` guardrail, plus `read` to compare an existing file. Outside paths also pass `external_directory` where applicable. A matching existing copy can be reused; a different file is never overwritten. The tool permission does not grant file access.

Flow checks `interaction`, `browser_read` and `browser_interact` on the granted Flow URLs. Before upload or prompt entry, `browser_irreversible` covers the chargeable submission with the effective settings and estimated credits. The `browser_owned_open` and `browser_mutation` guardrails apply. These checks use the existing Session policy, not a second spending approval or permission to buy credits. See the [Interaction contract](../specs/interaction.md#google-flow-adapter) for site, takeover and Stop rules.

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

When `default_agent` is omitted, YCoding selects the maintained `god` primary agent; when `default_agent` names an agent that is not selectable (a subagent, a hidden agent or an unknown ID), it selects `god`, then the first selectable agent. Agent listings place the effective default first. The selectable built-in primaries are `GSD`, `architech`, `god`, and `yangi`; maintained subagents are `occam`, `omoikane`, `wittgenstein`, and `zeus`. Primaries orchestrate implementation through their own bounded subagents. `GSD` (Get shit done) emphasizes the shortest safe delivery path, early independent lanes and verified integration; coupled changes stay under one execution owner. Focused regressions and required affected checks remain mandatory. The visible `btw` advisor (a subagent that allows read, search and web tools and asks before edits, writes, patches, shell and worktree actions) and the hidden primary helpers `compaction`, `title`, `goal`, `prediction`, `prompt`, `decision`, and `summary` remain registered; every hidden helper denies all tools. `compaction` remains `mode: primary`; its internal taskless child Session does not create a managed subagent task. `build`, `plan`, `explore`, `general`, `analyze`, and `brainstorm` are not built-ins.

Clients without access to the file read and change three of these machine-wide settings through `agent.settings.get` and `agent.settings.set`: `default_agent`, `capabilities.skills.enabled` and `memory.enabled`. A set writes only the named keys into the global `ycoding.json`, keeps comments and every other key, and is refused when the global `ycoding.jsonc` overrides a named key. A project configuration can still override each value for its project. The read also reports how the runtime was started: `shared` (`serve --service`), `private` (`serve --stdio`) or `standalone`. Skills have no manual activation mode; the setting turns them on or off. Remote access follows the same owner device check as the integration switches, and the MCP connector does not expose either operation.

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

A colon is part of a configured command name. For example, `/dev:xxxx build docs` selects `dev:xxxx` and supplies `build docs` as its arguments. If discovery fails, retry the catalog before submitting an unresolved command.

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

`template` is required; `description`, `agent`, `model` and `subtask` are optional. A template accepts `$1`, `$2`, `$ARGUMENTS` and ``!`shell command` `` interpolation. `subtask` is stored and listed; running a command does not read it. The built-in `init` and `review` commands are present unless the `ycoding.command` plugin is removed, and a configured command with the same name overrides their template and description.

## Skills and ambient instructions

`skills` accepts local directories, `~/` paths, relative paths (relative to the Location directory), and HTTP(S) URLs. See [Skills](./repository-resources.md#skills) for source order, validation and HTTP index format.

```jsonc
{
  "skills": ["./team-skills", "~/shared/skills", "https://example.com/skills/archive"],
  "instruction_max_bytes": 102400,
}
```

Ambient instructions currently come from:

- `AGENTS.md` in the global YCoding config directory;
- `AGENTS.md` in the Location directory and each ancestor up to the project root, nearest first, plus nested `AGENTS.md` files injected after a `read` below the Location directory;
- MCP server instructions;
- activated skills;
- explicit durable session instruction injection.

`instruction_max_bytes` (1 to 1,048,576) is the inline size limit for the nested `AGENTS.md` files injected after a `read`. Ambient `AGENTS.md` files use a fixed limit of 51,200 bytes. A file over its limit is replaced by a notice that gives its path, byte count and SHA-256 and asks the model to `read` the relevant sections.

The top-level `instructions` field is Schema-accepted but not connected to instruction discovery. [`capabilities.instructions`](#capability-toggles) turns off global or project `AGENTS.md` files or excludes individual files.

## References

Reference names are nonempty and cannot contain `/`, whitespace, a backtick, or a comma; an invalid name is skipped with an `invalid-alias` diagnostic.

A string beginning with `.`, `/`, or `~`, or an object with `path`, is a local path. Other strings and objects with `repository` are Git repository references.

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

Relative local paths resolve from the directory of the containing configuration file, and `~/` from the home directory. Git references are cloned into the repository cache under the data directory. See [References](./repository-resources.md#references) for listing rules and diagnostics.

## Plugins and hooks

Desktop and Web settings keep two machine-wide switches, Plugins and MCP servers, in `integration-switches.json` under the state root. Both start on. Plugins off loads no process extension; built-in tools stay. MCP servers off disconnects every server. Configuration is kept, and a configured disable or deny still wins when a switch is on. A file that cannot be read keeps both off.

The [meeting runtime](./meeting-intelligence.md#configuration) reads its settings from `settings.json` in its meeting directory, or from built-in defaults; the top-level `meeting` key supplies its defaults and readiness (see [Conversational voice providers](#conversational-voice-providers)), and there is no runtime plugin `options` entry for it. `ycoding-runtime serve --meeting` starts it, and the `ycoding` executable has no `meeting` command. Starting it downloads no model weights and starts no recording. The independent [Google Meet participant](./meeting-intelligence.md#google-meet-participant) reads private per-Location `participant.json` and `attendee.token` files. Its OpenAI or Google live profile must use a key from the credential service, not the engineering Session binding.

The runtime loads no JavaScript or TypeScript plugin files and no npm plugin packages. `plugins` selects built-in plugins, `extensions` declares process extensions, and the `.ycoding/plugin/` and `.ycoding/plugins/` directories are not read. See [Plugins](./repository-resources.md#plugins).

Built-in plugin selectors apply in order:

```jsonc
{
  "plugins": ["ycoding.tool.read", "-ycoding.tool.webfetch", "-ycoding.system-prompt.*"],
}
```

Rules:

- a string or `{ package, options }` entry re-adds the plugins whose ID it matches;
- a leading `-` removes the matching plugin IDs;
- a selector is an exact ID, `*`, or a prefix ending in `.*`;
- an entry that matches no built-in or attached plugin ID has no effect;
- only the `ycoding.tool.*` plugins (except `ycoding.tool.conversation-compact`), `ycoding.command`, `ycoding.skill`, `ycoding.variant`, `ycoding.provider.dynamic` and `ycoding.system-prompt.*` can be removed; removing another built-in ID leaves it active and adds a diagnostic.

Process extensions use `extensions`:

```jsonc
{
  "extensions": [
    {
      "identity": "company.policy",
      "executable": "/opt/company/bin/ycoding-policy",
      "args": ["--mode", "strict"],
      "grants": [
        {
          "family": "tools",
          "namespace": "company",
          "tools": ["lookup"],
          "action": "extension.lookup",
          "resources": ["company"],
        },
      ],
    },
  ],
}
```

Each entry takes exactly `identity`, `executable` (an absolute path to an executable file), `args` and `grants`. See [Process extensions](./repository-resources.md#process-extensions) for the grant families and launch rules.

Hooks are registered by process extensions through `hooks` grants. There is no top-level `hooks` configuration key. Hook scopes are `session.context`, `tool.execute.before` and `tool.execute.after`.

## MCP

Define local and remote servers under `mcp.servers`. A successful Location reload applies changed definitions and removes deleted ones without restarting unchanged servers. If a replacement fails to start, the runtime rejects the reload and attempts to restore the previous definitions. The [server filter](#capability-toggles) stays fixed for the lifetime of the MCP service.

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

### Negotiation and timeouts

YCoding first sends `server/discover` over local stdio or remote Streamable HTTP. A server advertising `2026-07-28` uses that revision without `initialize`. Every modern request carries the protocol version, client information and client capabilities in `params._meta`. HTTP adds `MCP-Protocol-Version`, `Mcp-Method` and, where applicable, `Mcp-Name`. Modern HTTP uses JSON or SSE responses to POST, not a protocol session.

Older servers can reject discovery with “method not found” (`-32601`) or an HTTP 4xx response without a JSON-RPC error, other than 401 or 403. YCoding then sends `initialize`, offering `2025-11-25`, and accepts that revision or `2025-06-18`, `2025-03-26`, `2024-11-05` or `2024-10-07`. It completes the handshake with `notifications/initialized`.

A malformed modern discovery result, a routing header mismatch (`-32020`), a missing required client capability (`-32021`) or an unsupported-version error (`-32022`) advertising only incompatible modern revisions fails the connection instead of triggering a downgrade. A remote timeout or transport failure is not a legacy reply.

| Phase | Default |
| --- | --- |
| Local stdio discovery probe | 5 seconds |
| Remote discovery and each initialization handshake | 30 seconds |
| Catalog requests such as `tools/list` and `prompts/list` | 30 seconds |
| Tool calls, prompts, `skills/get` and ordinary resource reads | 12 hours |

Set positive milliseconds in `mcp.timeout` or override individual fields in `mcp.servers.<name>.timeout`. An explicit `startup` replaces **both** discovery and initialization defaults. For example, `"startup": 15000` gives a cold local process 15 seconds to answer the probe and, if needed, a separate 15 seconds to initialize. Use `catalog` and `execution` for the other phases.

When a local server answers with a legacy reply, YCoding reuses the process. If the process exits or stays silent during discovery, YCoding stops it and starts the command once more for initialization. If the server exits with an error before it is ready, YCoding reports the exit code without exposing stderr, even if a helper holds the output open.

Modern connections repeat discovery on reconnect. Legacy connections skip it until a connection failure, cache eviction or runtime restart. An expired legacy HTTP session (404) gets one reinitialization and retry for an eligible request. Cancelled or timed-out requests are not replayed; failed reinitialization closes the connection.

### Server input and capabilities

The client advertises roots, Skills, MCP Apps and elicitation (forms and URLs). It does not offer model sampling, argument completion or MCP task execution. On `2026-07-28`, YCoding opens one `subscriptions/listen` stream for the tool, prompt and resource catalogs that declare `listChanged`. It does not subscribe to server logs or individual resources. If the stream ends, updates resume on reconnect.

A modern `input_required` result belongs to the call that returned it. Legacy `elicitation/create` uses the HTTP response stream or `_meta.relatedRequestId`; without either, there must be exactly one active `tools/call`, `prompts/get` or `resources/read`. YCoding declines ambiguous, conflicting, unknown, ended or task-related requests. It also declines unsupported forms, requests for secrets and questions without a Session that can answer them.

The calling Session’s answer mode applies. Submitting a form sends `accept`, cancelling sends `decline`, and an unanswered form sends `cancel`. Only valid field defaults apply. Invalid types, bounds, lengths, choices, selection counts or missing required fields leave the form open. A URL form displays a link without opening it, requires an explicit reply even in Auto and returns only the action. Ending the call or connection withdraws its form. A disconnected call fails rather than sending a late answer to a new connection. Silent HTTP loss may only become visible on the next request.

A successful tool-catalog refresh replaces changed output validators even when the schema’s `$id` is unchanged. In-flight calls keep the prior validator. If an `outputSchema` cannot compile, successful results still require `structuredContent`, but YCoding cannot validate its shape.

### Remote OAuth

Set `oauth: false` to disable OAuth. Otherwise, profiles are shared by configured server name and URL within a data directory. A connection selects the active OAuth profile and rereads that account before requests. Replacing or removing it cannot silently switch the call to another profile.

Browser sign-in requires authorization-server metadata with an exact issuer match, the authorization code flow and S256 PKCE. OAuth endpoints require HTTPS except on loopback. A configured `client_id` skips dynamic registration. Otherwise registration must return a nonblank client ID and include the requested redirect URI. The callback checks its target, `Host` and any `Origin`, then `state` and `iss` before displaying a server error or exchanging a code. An advertised issuer parameter is mandatory; a supplied issuer must always match exactly, including a trailing slash.

A 401 challenge can trigger a refresh and retry. YCoding does not refresh proactively at expiry. A 403 `insufficient_scope` challenge beyond a known grant needs interactive sign-in. Reconnect the same profile within 10 minutes to request the previous and additional scopes together. A refresh cannot silently expand the grant.

Refresh preserves omitted scopes and refresh tokens. Identical concurrent refreshes share an exchange within one process, not across processes. Transport or body-read failures leave credentials intact.

If the server rejects the latest stored refresh token, YCoding removes that credential, fails the call and marks the server `needs_auth`. Only that server’s tools disappear. Further calls fail locally until you sign in or select a valid profile. YCoding never retries the failed call with another profile. See [Core’s OAuth checks](../apps/core/README.md#mcp-oauth).

### Server status and extensions

Open `/mcps` in the TUI to inspect each server, connect, disconnect or authorize it. The MCP sidebar section shows connected and configured counts. Runtime diagnostics lists servers that need attention; selecting one opens the MCP dialog.

A server can publish skills by declaring `resources` and `io.modelcontextprotocol/skills`. Neither connection nor catalog discovery downloads skill files. See [loading an MCP skill](./repository-resources.md#loading-an-mcp-skill) for lookup by ID or server and URI, permissions and file verification.

For MCP Apps (SEP-1865), YCoding advertises `io.modelcontextprotocol/ui` with `mimeTypes: ["text/html;profile=mcp-app"]`. A server with `resources` can attach a `ui://` resource to a tool definition through `_meta.ui.resourceUri` or `_meta["ui/resourceUri"]`. App-only tools exclude `"model"` from `_meta.ui.visibility` and are hidden from model registration. An active App can call tools visible to `"app"` on its own server.

After a successful top-level assistant call, `mcp.app.view` can expose the App and its `_meta.ui.csp`, `_meta.ui.permissions` and `_meta.ui.prefersBorder` settings. `mcp.app.call` and `mcp.app.resource` route `tools/call` and `resources/read` back to the owning server (`apps/runtime/src/mcp.rs`, `apps/web/src/remote/ui/mcp-app.tsx`).

Status meanings:

| Status                      | Meaning                                                                                                    |
| --------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `pending`                   | The transport is starting or the initial tool catalog is still loading.                                    |
| `connected`                 | Negotiation succeeded and the initial tool catalog loaded, if the server offers tools.                     |
| `disabled`                  | Disabled by configuration or disconnected for the current runtime.                                         |
| `needs_auth`                | The remote server requires its registered OAuth flow.                                                      |
| `needs_client_registration` | OAuth requires an explicit client registration.                                                            |
| `failed`                    | Startup, negotiation or initial tool discovery failed. Open the MCP dialog to inspect the exact error.     |

YCoding reads the `ycoding` configuration namespace only. Copy required MCP definitions explicitly into the current configuration format.

## Conversational voice providers

Configure runtime defaults under the top-level `voice` key in `ycoding.json` or `ycoding.jsonc` (`apps/core/src/resources/config/voice.rs`):

- `voice`: shared by Voice Chat and native Live Control speech. `enable` (default `false`), `provider` (`openai` default, or `google`), and one block per provider. `voice.openai` defaults to `model: "gpt-live-1.1"`, `voice: "vesper"`, `persona: "direct"`, `locale: "en-US"`; `voice.google` defaults to `model: "gemini-4-live"`, `voice: "Kore"`, `persona: "direct"`, `locale: "en-US"`. Each block takes an optional `profile`, the name of an API-key profile under **Integrations**. An OpenAI model starting `gpt-realtime` uses the OpenAI Realtime wire; any other OpenAI model uses the OpenAI Live wire.
- `meeting`: `enable` (default `false`), `provider` (`google` default, or `openai`), `meeting.google` (`model: "gemini-4-live-translate"`, `voice: "Charon"`, `target_language: "en"`, `echo_target_language: false`) and `meeting.openai` (`model: "gpt-live-1.1"`, `voice: "vesper"`, `target_language: "en"`), each with an optional `profile`. It seeds Meeting live transcription and the participant defaults.
- `meeting.capabilities` reports Meeting and Voice readiness independently. Meeting requires an enabled runtime and a nonblank profile for the selected provider. Without voice route discovery, Voice readiness checks `voice.enable` and the selected provider’s profile name. With discovery, `voice_configured` means at least one eligible route exists. Controls stay visible when unavailable and show the setup issue or a message that no account is available.
- The earlier `voice.assistant` and `voice.interpreter` keys and the `YCODING_VOICE` and `YCODING_EXPERIMENTAL_VOICE` environment flags are not read. A configuration that still contains them boots; the keys are ignored and the feature stays off until the new keys are set.

To offer both cloud providers in **Settings → Voice & audio**, set `voice.enable` to `true` in global configuration and set `voice.openai.profile` and `voice.google.profile` to their respective API-key profile names from **Integrations**. Each provider block names one profile. `voice.provider` sets the default, not a fallback. A Location can restrict the choices: its effective route must match the global block, and both policies must allow the provider. A project file alone cannot add a cloud account to the picker. Local-only control disables cloud route discovery.

Remote and Desktop can request the [configured routes](../specs/wire-operation-inventory.md#voice-media) without opening a Session or starting Meeting. Each available choice shows the provider, profile label and model. The runtime omits labels that could expose keys, account emails or credential IDs. A saved choice identifies that route with an opaque token. It does not edit configuration, activate an account or change the Session model or its fallback chain. A client without route discovery uses the configured default; supplying a profile name cannot switch accounts.

| Provider | Runtime integration | Wire and default model and voice |
| --- | --- | --- |
| `openai` | `openai` (OpenAI API) | Live wire (`/v1/live/sessions`): `gpt-live-1.1`, `vesper` (also `gpt-live-1`). Realtime wire (`/v1/realtime`) for models starting `gpt-realtime`, such as `gpt-realtime-2.1`, `marin`. |
| `google` | `google` (Gemini Developer API) | `gemini-4-live`, `Kore` (voice); `gemini-4-live-translate`, `Charon` (meeting). |

Desktop keeps the voice preferences in `voice.json`; Remote imports `ycoding.voice.provider` in the same browser. Direct, Guide and Coach change spoken delivery, not the coding model or its permissions. Speed is available only where the engine supports it. Glass, Felt and Off apply to transition sounds; Off does not silence spoken replies. Reset defaults changes only the open draft. Cancel discards it, and Save & try persists it for the next connection. Never put keys or model credentials in these preferences.

In a browser, **Settings → Voice & audio** → **Output device** selects the speaker for the next Web Audio call, cloud sample or cue. The selection is saved in this browser and is not sent to the runtime. When the browser cannot list or route other speakers, it shows **System default**. An unavailable saved speaker blocks playback before a cloud preview starts or voice chat opens the microphone. Losing that output during playback closes the audio instead of redirecting it. Select another speaker or **System default** to resume. Choosing an output and previewing a sample do not open the microphone. Device speech follows the operating system’s audio route.

An installed voice is auditioned on the local device. A cloud audition needs a supported runtime and an authorized account, not a Session, Meeting or microphone permission. A sessionless audition uses global settings and provider policy. It sends a fixed sample that can incur provider charges, never microphone audio, screen content, tools or Session history. Live Control uses the separate trusted `live_control.speech` settings for local recognition and synthesis, including disabled input and silent output, and uses a cloud voice only after the opt-in below.

Each audition, route check, conversation and Live Control summary resolves the chosen profile again. Exactly one API-key credential must match its name for that provider. OAuth and subscription accounts do not qualify. A changed voice configuration, replaced credential or unavailable account can invalidate a saved choice. Select an available route again; the runtime never substitutes the active account, an environment key, another provider or a coding model. Voice packets and preferences carry neither keys nor credential IDs. See [voice selection and audition](../specs/moq-transport.md#voice-selection-and-audition) for the wire fields.

Before Voice chat asks for the microphone, the client asks the runtime to check the route: provider permitted, named profile present, unique and an API key, Session eligible. The check never contacts the provider. A disabled provider, a missing, renamed, duplicate or OAuth profile, or a disconnected machine refuses the start and the microphone stays closed. The check repeats on every start and reconnect.

Live Control uses `live_control.speech` for local input and output. The Mac window pill uses that input for spoken corrections, including on a paused background grant. It does not start a Voice Chat or resume the grant. Cloud speech uses the top-level `voice` block shared with Voice Chat and requires `voice.enable` and a configured profile. A disabled cloud voice control shows the setup issue in its tooltip. On Desktop, an opt-in under the selected cloud source in Voice & audio is off by default and is enabled per cloud source; switching provider requires a new opt-in. It speaks only the current task summary of the active Live Control grant, as output-only audio. It sends no microphone audio, history, screen content or tools, and it is not a preview. Enabling it states that the summary goes to the selected provider and can incur cost. `live_control.speech.output: "silent"` and `local_only` refuse it, and Stop, Pause, a correction or an owner change cut pending and buffered audio. Without the opt-in, Live Control recognizes and speaks through the local `live_control.speech` routes only; microphone audio is never sent to a cloud voice provider by Live Control. Missing credentials, provider policy refusal and connection failures do not switch accounts or providers. Stop and start again to replace a connection. See [voice behavior](./runtime.md#conversational-voice) and the [native terminal controls](#tui-voice-conversation).

On macOS, allow microphone access for the actual host under **System Settings → Privacy & Security → Microphone**. For the TUI this is the terminal app. For Desktop grant access to YCoding. For Web check both the browser and the site's microphone permission. Select a working input and output in **System Settings → Sound**. If a saved speaker is disconnected, reconnect it or choose an available output under **Voice & audio** before starting. Try the built-in microphone and speakers to isolate a headset or virtual device. A successful voice preview checks playback only.

Voice Chat uses the microphone. To include another app's audio use [Meeting capture](./meeting-intelligence.md#live-page) and explicitly select the tab or system audio. [Conversational voice](./runtime.md#conversational-voice) describes how to steer the current Session while it works.

Native voice conversations require macOS microphone access. In a secure browser context, only the same-origin Remote app document (`/remote` and its subpaths) can request microphone access. Direct navigation and entry from the public app use the Remote document policy. Start and browser permission are both required. A stricter upstream restriction still applies. Public pages cannot request microphone access; camera and geolocation remain denied.

## Providers and models

The Rust TUI's **Connect a service** menu lists **OpenAI** (`openai`), **Anthropic** (`anthropic`), **OpenRouter** (`openrouter`), **Grok** (`grok`), **Antigravity ACP**, **Antigravity OAuth** (when the OAuth identity is configured), and **Custom OpenAI-compatible Endpoint**. Configure a custom endpoint with its own provider ID, an OpenAI-compatible package,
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
- route selection in `route` (`"oauth"` or `"acp"`, `anthropic` only; Antigravity ignores it);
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

For the OpenAI API, organization and project settings also scope model discovery and Responses continuation identity. They do not select a Codex OAuth account. Direct public Responses requests for [GPT-6.3 Astra](https://developers.openai.com/api/docs/models/gpt-6.3-astra) support fixed efforts `low`, `medium`, `high`, `xhigh` and `max` and [Fast](https://developers.openai.com/api/docs/guides/fast-mode) (`fast` or `priority`), not Ultrafast. Catalog visibility is not proof of entitlement. A project can disallow a tier even if the model is accessible. See [direct API estimates](./provider-efficiency.md#direct-api-estimates-and-subscription-usage).

### Subscription media

The default runtime does not offer these generation tools. The following routes describe the optional `subscription-media` build. A provider login or a permission grant cannot add the tools to a default build. The bundled extension does not support Flow jobs.

These are [tool arguments](./repository-resources.md#subscription-media-tools), not `ycoding.json` provider IDs or coding model selectors. `image_analyzer` controls [image analysis](#image-analysis-fallback), not generation. Neither tool accepts credentials, service URLs or a profile override.

- **GPT Image** (`provider: "gpt_image"`) requires an OpenAI ChatGPT browser or headless OAuth profile. A Session with an explicitly selected `openai` profile uses that binding. Otherwise Core checks the active OpenAI profile, even when another provider handles coding. An API key, failed refresh or replaced binding cannot select a different account. Reconnect or reselect the intended ChatGPT profile if necessary. Text access does not establish image entitlement.
- **Nano Banana** (`provider: "nano_banana"`) requires the official local `agy` executable on Unix and a CLI login reporting Google AI Pro or Ultra through ACP. A linked Antigravity OAuth profile does not supply that login or redirect this tool to Google Interactions. The [dedicated ACP client](./acp-agent-backends-plan.md#image-only-antigravity-acp) refuses unverified native execution, missing capabilities or an unsafe output. It disables personal credits and uses neither a Gemini API key nor Vertex AI.
- **Google Flow** (`route: "flow"` or `"auto"`) uses the signed-in account in the [paired Chrome profile](#chrome-extension-connection), independently of `agy`. The extension must support [Flow transfers](./browser-extension.md#google-flow-video-jobs). The Session needs its own inactive tab at [Google Flow](https://labs.google/fx/tools/flow); an existing Interaction can block the grant. Before uploading media, Core requires a verifiable private project, the requested controls in the standard video composer, a recognized Google AI Plus, Pro or Ultra subscription and sufficient included credits. Missing or ambiguous controls, an account change or a paid-overage prompt can block the request. `route: "acp"` fails locally; it does not open Chrome.

For video, use the runtime machine's normal `Downloads` directory. Core looks for the exact Chrome transfer under `~/Downloads/YCoding/`, never the newest file. Secure media import requires Unix and trusted `ffmpeg` and `ffprobe` executables in the same [supported directory](../apps/core/src/tools/builtin/video_gen/verify.rs), not merely on `PATH`. A completed Flow item can still fail local verification. Check the existing job before retrying a download or import; do not submit generation again.

### Antigravity routes

The `antigravity` provider has two routes, and the connection chooses between them; there is no configuration key. A `providers.antigravity.route` value from an earlier configuration is accepted and ignored. The Rust TUI's **Connect a service** menu lists both as **Antigravity ACP** and **Antigravity OAuth**:

- **Antigravity ACP** is the route whenever no Antigravity OAuth profile is saved. It launches the local signed-in official `agy` CLI over ACP as `agy --settings <session settings> acp --disable-telemetry --include-default-customizations=false` in a fresh empty mode-`0700` isolated temporary workspace (`apps/core/src/tools/builtin/antigravity/acp.rs:16`, `apps/core/src/tools/builtin/antigravity/acp.rs:181`). The session settings turn `useG1Credits` off, set `agentMode` to `""`, `toolPermission` to `"strict"`, and `allowNonWorkspaceAccess` to `false`, deny all native file, command, unsandboxed, URL, download and subagent actions, and ask on `mcp(*)`. Text-only steps additionally deny `mcp(*)`. The capability boundary declares `native_tools_disabled: true` and `isolated_workspace: true` (`apps/core/src/resources/downstream/mod.rs:86`). YCoding answers `session/request_permission` with `allow_once` only for a well-formed bridged `ycoding` MCP call matching one advertised tool on the Step (or `list_resources` / `read_resource` on that bridged `ycoding` server while tools are advertised), and rejects native tools, non-bridged MCP servers, unmatched calls, and all requests when no YCoding tools are advertised (`apps/core/src/resources/acp/language.rs`). Every YCoding tool call runs through YCoding permissions, guardrails, Location, and transcript recording. YCoding starts `agy` directly as the host user outside the shell sandbox for inference and capacity probes. Standard Manual and Sandboxed settings require no launch prompt. To review new connections, set `shell` to `ask` for the resolved executable and its arguments. A matching `shell` deny, ceiling or guardrail still blocks launch. The native provider launch does not use `sandbox_escalation` or save a path grant. Running `agy` through `shell` still follows the Session sandbox and escalation rules. It requires an active Google AI Pro or Ultra subscription reported by `agy`. See [ACP agent backends](./acp-agent-backends-plan.md).
- **Antigravity OAuth** becomes the route as soon as an Antigravity OAuth profile is saved, for every Location, and sends requests to the direct Google Interactions route (`POST /v1beta/interactions:createPerUserQuota`) without invoking `agy`. Connect a named profile by choosing **Antigravity OAuth** in **Connect a service**; while one is linked, **Antigravity ACP** reads `Inactive while Antigravity OAuth is linked` and its action opens OAuth profile management instead of the `agy` check. The TUI accepts an ACP connection only when the backend returns the `antigravity` provider and at least one `antigravity` model with package `antigravity-acp`, the refreshed provider list holds exactly one `antigravity` provider with that package, and every `antigravity` model carries it; a response from the OAuth route, or one that arrives after an OAuth profile was linked, is rejected with `Antigravity OAuth owns this connection` and never closes the dialog or resumes the picker. Disconnecting the last OAuth profile returns the provider to the ACP route. Sign-in uses Google OAuth authorization code flow with loopback PKCE and a device-bound DPoP P-256 key. Refresh keeps the DPoP key and latest nonce inside the encrypted credential, retries a fresh nonce and server clock correction at most once each, and requires sign-in again after the refresh grant expires or is revoked.

The fixed plan catalog contains `gemini-4-hydrogen`, `gemini-4-neon`, `gemini-4-carbon`, and `gemini-3.5-flash-lite`, with the reasoning levels offered by each model. Direct OAuth plan requests report zero usage cost. The ACP route uses [catalog price estimates](./provider-efficiency.md#request-diagnostics) for reported tokens when the selected model has pricing. None of these routes falls back to `GOOGLE_GENERATIVE_AI_API_KEY`, `GEMINI_API_KEY`, or another provider credential. Select the separate `google` provider to use a Gemini API key.

The OAuth route requires all four OpenClaw identity values; without them **Antigravity OAuth** is not offered. Empty, partial, or control-character values fail closed, and values are never logged:

- `YCODING_ANTIGRAVITY_CLIENT_ID`
- `YCODING_ANTIGRAVITY_CLIENT_SECRET`
- `YCODING_ANTIGRAVITY_USER_AGENT`
- `YCODING_ANTIGRAVITY_X_GOOG_API_CLIENT`

Cargo builds read these variables from the process environment. Local source builds also read the ignored repository-root `.env`. When built in GitHub Actions, release runtimes receive the same names through Actions secrets. The local stable build supplies them to the compiler without copying `.env` into the source archive. The values must identify OpenClaw exactly; YCoding supplies no tracked defaults. OpenClaw identity is transport metadata only: `system_instruction` contains YCoding's actual composed system instructions and receives no OpenClaw persona prefix. The access token, refresh token, DPoP private key, nonce, and refresh expiry remain private credential data and are excluded from provider headers other than the bearer access token and from catalog or diagnostic output.

`providers.anthropic.route` selects how managed Claude Code accounts under the `anthropic` provider run in `ycoding.json` or `ycoding.jsonc`:

```json
{
  "providers": {
    "anthropic": {
      "route": "oauth"
    }
  }
}
```

- `"oauth"` (default) runs managed Claude Code accounts over the direct Claude Code Messages HTTP route using YCoding's native Anthropic Messages transport, request identity, and token refresh.
- `"acp"` routes managed Claude Code accounts through the standalone `claude-agent-acp` adapter and local `claude` CLI in an isolated workspace with native tools disabled and YCoding tools exposed over the private `ycoding` MCP bridge (`@ycoding-ai/ai/providers/claude-agent`). Model and effort inventories are discovered per profile through the adapter; discovery failures surface on the profile's connection status without blocking other profiles.
- Anthropic API keys and `ANTHROPIC_API_KEY` environment credentials always use the direct public Anthropic Messages HTTP route regardless of `providers.anthropic.route`.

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

### Grok subscription

The `grok` provider connects a Grok subscription with one method, **Subscription (OAuth)**
(`subscription`), which works from a remote client. It needs no configuration, reads no
`XAI_API_KEY` or other API key, and never falls back to another credential. The retired `xai`
provider stays retired; Grok does not import its credentials.

Sign-in is the RFC 8628 device flow against the pinned issuer `https://auth.x.ai`. Before starting,
YCoding reads the issuer's OpenID discovery document without following redirects and requires the
exact issuer, HTTPS device, token and revocation endpoints on the issuer origin, the device-code
grant, the `none` token authentication method and every requested scope. The dialog shows the
HTTPS verification link and the user code; open it on any device. YCoding polls at the provider's
interval (5 seconds when omitted), adds 5 seconds on `slow_down`, stops on denial or expiry, and
settles as an unknown outcome after three consecutive network, `429` or `5xx` failures. The token
response must be a Bearer token with a refresh token and `expires_in`. Cancelling stops polling; a
cancelled attempt never stores a profile. Refresh uses the stored refresh token and keeps it when
the provider does not rotate it.

Models are discovered per profile with the profile's bearer token from
`GET https://api.x.ai/v1/models`, described by `GET https://api.x.ai/v1/language-models`. A listed
model appears when a described model matches its ID or an alias and produces text; YCoding keeps no
allowlist. Context limits and prices stay unknown. If either call fails, the profile offers no models.
Tool support is assumed for every discovered model because the API does not report it.

Requests use the xAI Responses API at `https://api.x.ai/v1` with the OAuth access token as
`Authorization: Bearer`. By default each Step opens `wss://api.x.ai/v1/responses` and sends one
`response.create`. Only when that upgrade fails before anything is sent (connection failure or
HTTP `404`, `405`, `426` or `501`) does the Step use `POST /v1/responses` with SSE; `401`, `403` and
`429` are reported as provider errors. Set `settings.transport` to `"http"` on the `grok` provider or
model to always use SSE. See [provider efficiency](./provider-efficiency.md) for the wire body.

Removing a Grok profile deletes it locally first, then revokes its refresh token at the discovered
revocation endpoint. `credential.remove` reports `{ revocation: "revoked" }` when the provider
confirmed it and `{ revocation: "unconfirmed" }` otherwise; the TUI then warns that the sign-in may
still be valid at the provider. Providers without revocation omit the field.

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

Server operations: `credential.refresh` returns `{ status: "refreshed", expires }` or `{ status: "failed", message }`. `credential.remove` returns `{ revocation? }`, set only for integrations that revoke on removal (see [Grok subscription](#grok-subscription)). `integration.oauth.connect` and `integration.connect.key` accept an optional `credentialID` naming an existing profile of that integration to replace in place; an unknown profile or one from another integration is rejected as an invalid request. From the shell:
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

Tools appear in Code Mode at `tools.chatgpt.<connector>.<operation>`, for example `tools.chatgpt.sites.get_project`. While connector tools are available, the system context names each connected connector with its path prefix, at most 40 connectors and 2 KiB, so agents use the matching connector without being asked. Connector tools are never added to model requests as tool definitions; Code Mode `search` finds them. The built-in `chatgpt-connectors` skill tells agents how to find available connector tools with Code Mode search, call them, handle their permissions and failures, and use the Library operations. See [Account connector Code Mode paths](#account-connector-code-mode-paths). Tool schemas and executable bindings are captured per model request. Profile replacement, changes to implicit profile selection, and configuration disablement invalidate captured calls. Explicit model-profile bindings remain pinned across global activation changes. A retained listing supports search, not authorization. Before sending arguments, including on a retry, YCoding requests a fresh `tools/list` on the connection that will run the tool. The operation must be unique, still enabled and bound to the same connector and schemas. Gateway tools require the authenticated gateway's connector ID. For a plugin's own server the installed-plugin list must also confirm the plugin and the same server identity and URL before and after the server answers. YCoding checks the selected account, sign-in, connector policy and current catalog again after those replies. A missing or superseded confirmation refuses the call without sending its arguments. The grant covers one dispatch: an expired MCP session or a request for further input does not replay the operation. A temporary failure need not change the prompt or prevent other tools from confirming their own access. A disabled captured connector call returns a configuration error instructing the agent not to retry that connector and to use a permitted native or local tool.

Local Sessions use native tools or the local service for YCoding operations, not YCoding's ChatGPT connectors. To enforce this in configuration, deny each installed YCoding connector's stable ID in `account_connectors.chatgpt.connectors`. A matching `permissions` deny on its registered `chatgpt_<normalized connector ID>_*` action also blocks captured permission requests. Friendly Code Mode paths are not permission-rule keys.

Once enabled, the built-in permission default is `allow` for ChatGPT connector tools and Library actions, including external writes. A matching `permissions` rule can require approval (`ask`) or block a call (`deny`). The `claude_*` rule uses `ask` instead. Connector policies, account grants, inherited ceilings, saved approvals, Session guardrails and autonomy still apply. Tool descriptions and read-only annotations are untrusted provider data and grant no execution authority.

The client uses only YCoding's stored ChatGPT credential and existing refresh flow. It connects directly to `https://chatgpt.com/backend-api/ps/mcp` with the `Authorization` bearer and `ChatGPT-Account-Id` headers, without launching native clients, reading their credential stores, copying desktop cookies, or claiming desktop attestation. The endpoint advertises MCP revision `2026-07-28` through `server/discover` but omits that revision's required `resultType` on list results, so the client always uses the `initialize` handshake, which negotiates `2025-11-25`. Tool definitions keep their output schemas as published, including top-level `anyOf` unions; YCoding validates arguments and results against them. A confirmed HTTP 401 permits one same-profile refresh and retry, and a renewed access token opens a new connection. Other HTTP failures and tool failures are surfaced without account rotation or uncertain-call replay. Backend access and subscription restrictions remain authoritative.

Only tools returned by the authenticated catalog are available. Install or reconnect a connector and complete additional consent in ChatGPT. YCoding does not automatically initiate connector setup or grant consent. YCoding loads the ChatGPT catalog in the background when a Location loads and offers each source's tools as soon as that source answers. A reloaded Location starts with the list already known for the same sign-in. Only the first prompts after a service start wait for the list, for at most 3 seconds in total; a list that arrives later is added at the end of the conversation. A source that is slow or fails (the installed plugins, the app details, the hosted catalog or one plugin's MCP server) keeps the tools it last listed for the same sign-in while the runtime process lives. A source that never listed any offers none, and a rejected sign-in, a disabled configuration or a denied connector drops its tools at once. The backend log records the warning `ChatGPT connector source failed` with the source and reason, never credentials; `tools.chatgpt.plugins.list` and `tools.chatgpt.plugins.refresh` return it in `failures`; and YCoding loads the catalog again after 5 seconds, doubling to 5 minutes, until it succeeds. A tool with an empty name or an input schema that is not an object is left out and named in `failures`. `tools.chatgpt.plugins.list` and `tools.chatgpt.plugins.search` return 20 plugins a page unless `limit` says otherwise. Connector requests do not change model reasoning, prompt-cache policy, usage accounting, or quota reporting.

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

The authenticated `integration.accountSkills.read` operation exposes a Location-scoped read-proof transport for ChatGPT account skills. It requires valid Session provenance (`sessionID`), verifies Location and agent ownership, pins the effective or configured profile, and asserts `chatgpt_account_skills_read` permission before dispatch. Requests target the fixed ChatGPT API base `https://chatgpt.com/backend-api` with fixed routes `/hazelnuts?scope=installed&include_permissions=true` and optional detail `/hazelnuts/{id}?include_permissions=true`. Missing provenance, profile conflicts, and permission denials fail closed as invalid requests before network dispatch. When a specific skill ID pin is requested, it is verified against the installed list items after the list GET; an unlisted ID fails closed as an invalid request before any detail GET dispatch. An unsupported integration parameter is an invalid request. Responses return integer HTTP status codes (`status: 200`); detail responses expose `status` and `keys` rather than raw entity descriptions. Upstream HTTP errors are sanitized to prevent credential or payload leakage.

Live file writes require an explicitly selected account and approved synthetic payload; a passing local test is not service-eligibility evidence.

### Dots profiles

User-facing controls describe the Dot's conversations as **Dot threads**. The native operation `dots.task.updates`, task IDs, and stored `no_task` / `task_settled` reason keys retain their wire meanings. Labels grant no attachment, message-admission or decision authority.

Dots is disabled by default. Configure it in trusted global configuration:

```json
{ "dots": { "enabled": true, "profile": "<OpenAI OAuth profile>", "name": "Studio desk" } }
```

The top-level `dots.enabled` boolean defaults to false. Enabling requires an explicit `dots.profile` matching exactly one OpenAI OAuth credential with an account identity. Project configuration cannot enable the native Host. Selection never falls back to the active profile, Session model profile, or another account. Native connections pin the profile, credential ID, account ID, and account generation; configuration or credential replacement retires their Channels.

**Allow access** enables the authenticated native host executor. Dot tasks can read and write local files and run commands as the host user without a sandbox or per-operation YCoding approval. Direct YCoding Session tools retain their target's permissions, guardrails, and ownership rules. Turning access Off revokes new native access and subscriptions without undoing admitted work or settling pending Session decisions.

`dots.name` is the display label this computer registers with ChatGPT: 1–100 printable ASCII characters without leading or trailing spaces, read only from trusted global configuration. A new registration without it uses the host name followed by a six-character suffix derived from this installation's ID, such as `studio.local (3f9a1c)`, so installations sharing a host name stay distinguishable; an existing registration without it keeps the label it was registered with. The label is presentation only: it is never part of the connection pin, native source receipts, Channel or scope validity, routing, attachment, or authentication, and changing it retires no Channel, candidate, or scope. A changed label is sent at the next existing registration point of each transport: the native connection refreshes its saved enrollment with the stored server and installation IDs on its next connection, and the CCA executor, after registering its stored executor, renames it with `custom_display_name` for its stored installation (see [the CCA executor contract](../specs/dots-cca-executor.md#service-lifecycle)). A rename reuses the existing installation, enrollment, and account binding. A native rename refresh answered with another server or environment, or reporting the enrollment missing, is rejected without saving, adopting, re-enrolling, or connecting, and that label is not retried until the connector restarts. A CCA rename answered with a different executor that confirms the requested name adopts the returned executor and re-registers the transport under it; a mismatched name or no confirmation saves no label, keeps the stored executor, is recorded in the enrollment state, and is not retried for that label across restarts. Each host run also reconciles a completed enrollment once against the server for its own installation ID, adopting a changed executor the same way, so a stale stored ID cannot strand the account. YCoding adopts only server-confirmed IDs for its own installation and never renames one account to match another: each OS account keeps its own executor, installation ID, and `dots.name` label. `connection.hostname` in `dots.get` remains the machine name.

The service persists one installation ID in `remote-control.json` in the YCoding state directory before either transport registers, and reuses it across restarts for both. A state file whose installation ID is missing or unreadable is an error and is never rewritten with a new ID.

One backend-wide access preference is a separate persisted opt-in, Off at revision 0 when absent. On covers every existing and future eligible Session on that backend, including native-created roots and managed descendants. Neither Session creation nor historical family preferences enable it. Missing, deleted, archived, and foreign-owned Sessions remain ineligible. The remote web client exposes this preference as Connect/Disconnect in **Dots connection**. Profile selection remains in trusted global configuration.

In YCoding Desktop, open **Dots access** from the header. In the terminal, enter `/dots`. Choose **Allow access**, check the displayed profile, and confirm. YCoding enables access for eligible Sessions on this backend and asks ChatGPT to attach this computer for Dot tasks. Other computers stay attached. Opening the app or dismissing the confirmation grants nothing. If Dots was not configured at service startup, set the profile and restart the local YCoding service before granting access. YCoding never substitutes another signed-in account.

Check the computer status after consent. Access **On** is a local choice; **Attached** is the state ChatGPT reports. Task usability and cloud readiness are separate observations. If attachment is refused or cannot be confirmed, refresh status. If access is On and the computer is detached, choose **Finish access** in Desktop or **Use this computer for Dot threads** in `/dots` to review the attachment again. Turning local access Off prevents new work without disconnecting the computer in ChatGPT, revoking OAuth, or interrupting admitted work. Use the separate detach control to remove the upstream attachment.

`dots.get` returns `{ data: { access: { enabled, revision }, configuration: { ready, profile?, consentBinding?, message? }, connection: { state, hostname?, name?, message? }, computer?: { state, name?, target?, message?, readiness?, usableForTasks?, dotEnvironment? } } }`. `connection.name` is the registered native label; `computer.name` is the observed CCA display name. `dots.set` accepts only `{ enabled, expectedRevision }` and returns the same status envelope. `dots.attach` accepts `{ replaceOthers: boolean, expectedTarget? }`: `false` attaches this computer's Dots executor while leaving the user's other computers attached, while an explicit `true` detaches the user's other desktops from the Dot. Either way it returns the same envelope with the state ChatGPT lists afterwards. New callers forward the displayed `computer.target`; it identifies the observed Dot, thread and environment with an opaque binding revision, not authorization. Which computer runs a Dots task is chosen in ChatGPT through its primary-computer selection, a separate installation preference applying to the next turn. `computer.state` is `attached`, `detached`, `unavailable`, or `removed`; `removed` is returned only by `dots.remove`. `computer.readiness` (`connected`, `offline`, or `unknown`) is the cloud environment registry's view of this executor, `computer.usableForTasks` is ChatGPT's `can_use_for_tasks` flag for this computer, and `computer.dotEnvironment` is `{ status, capabilities: [{ type, status }] }` from the Dot's environment status; each is omitted when its read fails or does not decode. `dots.detach` accepts `{ expectedTarget? }`, posts one disconnect request only for an attached computer that ChatGPT allows to disconnect, and returns the re-read state. `dots.remove` accepts `{ expectedTarget? }`, deletes only this computer from the ChatGPT account when ChatGPT allows deletion, then marks the local enrollment removed and turns Dots access off. All three operations require normal authentication, with no Session or Location input. Stale revisions conflict; a same-value current write does not increment its revision. Enabling requires available prerequisites; Off does not. Configuration readiness and selected profile, global consent, and actual connection state are displayed separately. `unavailable` means no process-owned transport is attached; `connected` means transport attachment, not proof that an external conversation is open. The connector owns start, stop, and automatic retry; there is no extra retry control. Off retires native authority without stopping admitted execution or consuming pending decisions.

The Dot conversation operations talk to your Dot through this runtime while Dots access is On. Call them with `ycoding api`: `dots.threads` lists the Dot's root and task threads and its tasks; `dots.task.updates` (`taskID` parameter, optional `cursor` and `limit` query) lists one task's updates; `dots.thread.read` (`threadID`, optional `cursor` and `limit`) reads a page of a thread transcript; `dots.thread.send` (`threadID`, body `text`, `clientMessageID`, `mode`) subscribes to the thread when this connection has not yet done so, then sends one message; `dots.thread.interrupt` (`threadID`, body `turnID`) stops a turn; `dots.resume` resumes the Dot runtime; `dots.thread.requests` (`threadID`) lists the thread's pending approval and input requests; and `dots.thread.respond` (`threadID`, body `decision` or `answers`) answers one of them (`protocol/ycoding/v5/resources.proto:1021`, `apps/tui/assets/cli-surface.json`). Only threads your Dot lists can be read or messaged, and permission-profile requests cannot be answered from YCoding. A message or answer is sent once, and a send whose outcome is unknown is never replayed automatically; read the thread before trying again.

Native task admission and typed decisions use the private server-process Channel. Permissions, hard/custom guardrails, Forms, Questions, managed-child questions, deferred reviews, and recovery require exact candidates, source identity, revision, and live authorization. Explicit denies, ceilings, ownership, archive state, and one-shot settlement remain enforced. Prompt text supplies no decision authority. Native thread creation accepts an absolute path to any existing local directory, which YCoding opens as a project location without creating it; no configuration key controls this. Eligible roots with pending decisions are announced to the connected client immediately. See [the native Dots contract](../specs/dots-native-connector.md).

#### Native notifications and cloud task lifetime

Connected native clients receive exact pending decisions through `item/tool/requestUserInput` and resolution through `serverRequest/resolved`. Watched YCoding roots report changed activity through `thread/status/changed`, including descendant tasks and running shell jobs. Permission and user-input waits have separate flags. Idle, supervising and an execution settlement do not certify completed work; a root stays active while descendants or shells run. A failed escalation pending-decision read does not stop status refreshes; a root snapshot that cannot be read sends no status change. Notification text grants no approval and settles nothing.

Delivery requires a client-opened native stream with the current profile, credential/account generation, environment, connection and global-access revision. Off, archive, ownership loss or connection retirement ends delivery. Reconnect reads current state and pending candidates; missed lifecycle notifications are not replayed. `connected` and computer `attached` do not prove that a cloud conversation is listening.

These notifications can update a connected client's view; they do not steer a cloud task or wake an idle or finished Dots conversation. App-server `thread/resume`, `turn/start` and `turn/steer` are client-to-host requests; YCoding receives them for its own Sessions and does not send them to the cloud execution host. The separate CCA executor answers harness-initiated operations and cannot push an unsolicited Session report or restart cloud execution. See [native reach and direction](../specs/dots-native-connector.md#reach-and-direction).

#### Pending decisions

`ycoding decision list` calls the native v5 `decision.list` operation without a Location selector. It returns pending permission asks, guardrail asks, questions and forms from loaded Location services, plus open durable review-box items from all non-archived Sessions. It does not load missing services to discover requests. Each item includes its kind, Session ID and title, directory, item ID, summary, optional answer options, and exact decide commands as `decide[].argv`.

The terminal listing shows these items and shell-quoted commands; `--json` returns the item array. Open-ended answers use command templates marked `template: true` in JSON and `[template]` in terminal output, with `<answer:…>` placeholders. Replace each entire quoted placeholder, including its quotes, with a JSON value matching the item's options and the supplied hint. A conditional form's `<answer:fields>` placeholder takes the complete answer object with only active fields. See [Dots action decisions](./runtime.md#cca-executor) for refusals and identical retries.

#### Dots operator skill

The authenticated executor advertises the private `ycoding_app` MCP server through one provisioned `ycoding-app-tools@ycoding` stdio plugin, intercepted in-process on `process/start` for `ycoding-dots-mcp --stdio`. `environmentConfig/read` does not add a second top-level MCP registration. The selected plugin needs no user-created MCP entry, extra credential, external runtime, or listener, and placing the launcher outside an authenticated Dots executor does not grant access. It exposes Session lifecycle, wait, activity and transcript read-back, Project, Decision, and Subagent controls mirroring the YCoding CLI (`mcp__ycoding_app__*`), alongside target-scoped `session_tools_list`, `session_tool_call`, and MCP Events. Session-scoped tool discovery and calls require an explicit eligible Session and use that Session's recorded Location and tool configuration. The application request ID on a mutating call is independent of the JSON-RPC request ID and must be retained when checking an uncertain outcome. See [Dot integration](./executor-bridge.md#dot-integration).

At startup the service provisions the bundled `session-operator` skill and its CLI diagnostics reference beneath `<data>/dots/skills/session-operator` and the `ycoding-app-tools` plugin (`.codex-plugin/plugin.json`, `.mcp.json` with `mcpServers.ycoding_app`, and the `ycoding-dots-mcp` launcher marker) beneath `<data>/dots/plugins/ycoding-app-tools`, updating only files whose contents differ. The skill uses `mcp__ycoding_app__*` discovery, Session controls, tools, and event subscriptions; CLI diagnostics are an explicit fallback when that interface is unavailable. The executor advertises `codex-home-skills` (`~/.agents/skills`), `ycoding-dots-skills` (`<data>/dots/skills`), and `ycoding-app-tools@ycoding` (`<data>/dots/plugins/ycoding-app-tools`). YCoding's own skill sources do not include the Dots directories by default. Cloud consumption of custom plugin root IDs requires live verification.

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

Tools appear in Code Mode at `tools.claude.<connector>.<operation>`, built the same way from the server's display name and tool name. Calls retain their request-local profile binding, recheck configuration and credential generation after permission review, validate input and output schemas, and use existing Session guardrails. Actions default to `ask`; explicit rules and permission ceilings still apply. Organization-blocked tools and invalid organization permission values are excluded. Organization-`ask` tools and tools marked `anthropic/requiresUserInteraction: true` require a fresh human decision in `manual` and `approve_for_me` modes: saved approvals and allow rules do not approve them, while `auto` permissions admit them once. These prompts offer one-time approval or rejection. While defer is active, the review box holds the decision.

### Account connector Code Mode paths

- `<connector>` is the connector's display name (ChatGPT `connector_name`, Claude `display_name`) in lowercase, with each run of characters other than letters and digits replaced by `_`, trimmed and limited to 40 characters.
- `<operation>` is the upstream tool name normalized the same way without lowercasing and limited to 56 characters. A leading `<connector>_` is dropped when a valid name remains, so the ChatGPT tool `ycoding_session_catalog` of connector `YCoding` is `tools.chatgpt.ycoding.session_catalog`.
- A connector segment that is empty, does not start with a letter, or comes from `constructor`, `prototype` or `__proto__` becomes `connector_<suffix>`; an operation segment in the same case becomes `operation_<suffix>`. `<suffix>` is the first six hex digits of the SHA-256 of the connector ID, or of the connector ID, a NUL character and the tool name.
- Connectors whose segments match, and operations of one connector whose segments match, all get `_<suffix>` appended, independent of catalog order. A segment that still matches another fails that provider's catalog with the colliding path named, and the backend log records it.
- The account and profile are not part of the path; each request binds one profile per provider.
- The path is only the Code Mode call path. Permission rules, saved approvals and `capabilities.tools` patterns match the tool's registered name, `<provider>_<normalized connector ID>_<normalized tool name>_<12-digit hash>`. Permission resources and guardrail targets keep the connector ID and original tool name. See [ChatGPT account connectors](#chatgpt-account-connectors) for the provider-specific permission defaults.

Authentication uses the existing managed Claude credential source and refresh implementation. Refreshed grants preserve their scopes when the response omits scope and persist explicit reductions. An unclassified HTTP 401 permits one same-profile reload or refresh and retry. A classified `X-Mcp-Error-Code` failure, entitlement rejection, or other failure never rotates accounts or replays an uncertain tool call. Install connectors and complete upstream authentication in Claude; connector setup, resource browsing, and consent initiation are not performed by this path. Account access remains subject to Anthropic's backend policy.

### Claude Code account profiles

The Anthropic integration offers **Claude Code account** as an OAuth method alongside the separate `ANTHROPIC_API_KEY` method. `providers.anthropic.route` selects how managed Claude Code accounts execute: `"oauth"` (default) uses the direct Claude Code Messages HTTP route identifying as Claude Code 2.1.358 by default, while `"acp"` discovers `@ycoding-ai/ai/providers/claude-agent` account models and executes through `claude-agent-acp` ([provider routes](./architecture.md#who-performs-inference-and-who-runs-tools)). API-key profiles remain separate and always use direct Anthropic Messages over HTTP. The managed `sdk-cli` route sends the native Agent SDK system identity, `You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.`, as its own system block after the billing fingerprint and before YCoding's instructions. Claude Code account profiles require the `claude` executable on `PATH` for sign-in and credential refresh (and for ACP model discovery and execution when `providers.anthropic.route` is `"acp"`), not for `"oauth"` model execution. Start from `/connect`, the command palette's **Connect integration**, or the model selector's connect action; choose **Anthropic**, then **Claude Code account**, and name the profile. YCoding runs `claude auth login --claudeai` with `CLAUDE_CONFIG_DIR` set to an isolated profile directory `claude-profiles/<profile-name>` under the runtime data directory, where `<profile-name>` is the lowercase slug of the profile name (`Work` signs in under `claude-profiles/work`; a name another profile already uses gets a `-2`, `-3`, … suffix, and a name without ASCII letters or digits uses `claude`). The ordinary Claude CLI login and its default configuration remain separate.

| Variable | Value |
| --- | --- |
| `YCODING_CLAUDE_EXECUTABLE` | Optional absolute path to the installed Claude Code executable used for sign-in and credential refresh |
| `ANTHROPIC_CLI_VERSION` | Claude Code client version used by managed account requests; defaults to `2.1.358` |
| `ANTHROPIC_USER_AGENT` | Optional complete managed-account request user agent override |

The Session's selected Anthropic credential determines the isolated profile used for token refresh and native Messages requests. An omitted profile uses the active Anthropic profile. A missing selected profile, or expired credentials that refresh cannot restore, fails before provider traffic and requires sign-in again. The runtime does not borrow another profile, the CLI's default login, or an API key. Managed requests preserve the selected profile across retries and record their binding by Session, provider, model, and account.

The Claude CLI opens the browser. YCoding asks it to print the full subscription sign-in link, checks that it uses HTTPS and the Claude subscription endpoint, and shows the link in the TUI while the attempt is pending. If the attempt offers manual code entry, press `e` and enter the code; the same attempt continues polling until it settles. In the Anthropic integration's profile menu, **Add profile** starts another sign-in, **Use <name>** activates an existing profile, and **Disconnect <name>** removes one. Reusing a profile name replaces that profile's sign-in in the same directory and activates it; new names retain their own account. Each profile owns exactly one directory: **Disconnect**, a reconnect that moves a profile to a different directory (including a profile still stored under an older UUID directory name), and a sign-in that fails or is cancelled delete the directory and its keychain item once no profile references it.

The isolated Claude CLI profile owns its OAuth credentials. On macOS, Claude Code uses a Keychain entry scoped to the profile directory and OS user. If the Keychain cannot save the login, Claude Code can use the profile's `.credentials.json`, which it also uses on Linux. If that file exists, YCoding requires a regular file with no symbolic or hard links. Reconnect the named profile if its directory is missing, the CLI reports it is signed out, or credential refresh fails. API-key authentication remains separate and is not converted into a Claude Code account profile.

## Decisions

Permissions Auto settles asking requests without overriding explicit denies, ceilings, coordinator denies, or native spending limits; Guardrails Auto approves `ask` reviews while `deny` rules block. Answers Auto first uses a valid explicit default or unique `(Recommended)` option. Otherwise, ordinary choice and free-text Questions, Forms without external fields, and managed child questions use the hidden tool-less `auto` agent and typed decision engine with bounded transcript and task context. The helper uses the Session’s selected model, profile and variant unless `agents.auto.model` overrides them. An unavailable route, refusal or uncertain answer leaves the request unanswered for live handling or Defer; no alternative model or profile is substituted. Settlement validates the answer and rechecks the same request and inherited authority. Native spending, external actions, recovery and approvals retain their own gates. `approve_for_me` evaluates permission asks, guardrail `ask` reviews, and questions through the native Decision Engine using the hidden `decision` model and bounded read-only workspace tools, approving or answering once only when confident (`>= 0.8`) and escalating to the user on risk or uncertainty. Manual requests wait for a typed decision or, while defer is active, move to the review box. Goals add no permission or guardrail authority.

Agent judgments use `decision` with `provider: "agent"` and `request: { state, questions }`. Predicate, choice, multiselect, score, ranking and bounded text judgments are advisory and cannot certify completion. Choice grades preserve exact choices, finite confidence and bounded evidence. The unsupported top-level `decisions` configuration key remains invalid.

The selected decision model receives bounded Session task context with source provenance. Explicit judgments remain advisory.

Unreadable or invalid guardrail configuration requires human review even if a decision model selects allow. Correct the configuration before relying on automatic assessment; model approval cannot substitute for unknown policy.

The hidden decision agent uses the selected model's regular authentication, privacy, quota, and billing route. Credentials are managed through the selected model integration and never passed as decision-tool inputs or results. Shared agent guidance directs bounded classification, option choice, grading, ranking, unverifiable predicates, and recommendations before `question`, using only authorized evidence.

Requests supply JSON state and 1–32 uniquely named `predicate`, `choice`, `multiselect`, `score`, `ranking` or `text` questions. Choices keep their string or Boolean values. Multiselect accepts `minItems` and `maxItems`; ranking accepts `topK`. Scores use either labeled levels or numeric `min` and `max` bounds. Text questions use optional `maxLength` (1 to 8192, default 8192). Batch independent questions and separate dependent ones. Verify factual claims with tests, grep, typechecks, or inventory rather than judging them. Reuse unchanged judgments and preserve explicit owner choices. See [explicit runtime judgments](./runtime.md#explicit-decision-judgments) and the [decision contract](../specs/decisions.md).

### Decision agent

The hidden primary `decision` agent evaluates JSON state and bounded questions without execution tools. Its ID is reserved for the decision tool, not foreground Session or command selection. Baseline and advisory judgments select `agents.decision.model`, then `efficiency.helper_models.decision`, then the owner Session/default model. A helper value of `"session"` selects the owner model unless an agent pin takes precedence.

References preserve exact profiles and variants; unavailable profiles are not substituted.

Without an agent pin or explicit helper model, each evaluation reads the current owner Session model. Subsequent Session-model changes apply to subsequent evaluations. Before the Session selects a model, normal default-model resolution applies. Unsupported inherited routes retain a typed failure and human review; they do not imply approval or select an unrelated model.

| Key                                 | Selection                                                                       |
| ----------------------------------- | ------------------------------------------------------------------------------- |
| `efficiency.helper_models.decision` | Shared helper override, or `"session"` for inheritance; omission also inherits. |
| `agents.decision.model`             | Ordinary decision-agent pin, ahead of the shared helper override.               |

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

Advisory evaluations make at most two provider attempts on their selected route within a 60-second total deadline covering model-key preflight, resolution, attempts, joined waits, and cache rechecks, with a 25-second per-attempt limit. An unavailable or unsupported route consumes no provider attempt. Malformed or truncated output, timeouts, and eligible transient failures can retry within those bounds. Refusal, authentication failure, invalid input, non-retryable provider failures, and interruption do not trigger route hopping. Exhaustion returns a typed helper failure.

Decision output starts at 4,096 tokens and eligible truncation recovery can increase it to 8,192 within model limits. Input and output are bounded to 1 MiB. The response marks missing or partial usage with `usageComplete: false`; a missing cache count is unknown, not zero. Stale asynchronous answers cannot override current autonomy or a settled request.

Schema-invalid calls return tool errors identifying the field path, expected shape/allowed values, and a minimal valid request without echoing evidence or secrets. Empty questions explicitly request one bounded question or skipping the tool. Settled errors distinguish unavailable models, invalid requests, oversized input, provider failure, timeout, invalid or truncated output, refusal, and unsupported structured output. Guardrail handoffs retain the reason without inventing a choice or confidence. A caller must not retry an unchanged failed judgment automatically. See the [decision contract](../specs/decisions.md#decision-agent-inputs).


### Model entries and compatible catalogs

Model entries support:

- `modelID`, `family`, `name`, and `package`;
- request overlays;
- `capabilities.tools`, `capabilities.input`, and `capabilities.output`;
- variants as an array of `{ id, settings?, headers?, body? }`;
- cost information;
- `disabled`;
- `limit.context`, `limit.input`, and `limit.output`;
- `api`, the OpenAI-compatible request surface (`chat` or `responses`) documented below.

`model_context_window_tokens` is global-only. It defaults to `500000` and caps every larger
catalog or discovered model `limit.context` and `limit.input` before Session budgeting,
model-picker display, and request diagnostics use them, including in standalone Sessions and on the
local Antigravity ACP route. Models with smaller windows keep their reported limit. Set the value
in the global `ycoding.json` or `ycoding.jsonc`, `YCODING_CONFIG`, or
`YCODING_CONFIG_CONTENT`; project configuration cannot change it. An explicit
`providers.<id>.models.<id>.limit.context` remains the final per-model override.

```jsonc
{
  "model_context_window_tokens": 1000000,
}
```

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
connection change, or the `provider.refresh` operation discovers again.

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

LSP configuration is `false`, `true`, or a record. `false` turns every language server off, including the built-in catalog, and the `lsp` tool then answers only `status` and `restart`; `true` and an absent key use the built-in catalog. A record maps a server ID to an entry and layers over the built-in catalog in configuration order, a later document overriding an earlier one for the same ID. An entry supports `command`, `extensions`, `disabled`, `env`, and `initialization`. `{ "disabled": true }` removes that server, built-in or custom. An entry with `command` (a non-empty array of strings, the executable first) replaces the built-in server's launch command and its fallbacks, or defines a new server. `extensions` replaces the matched file extensions (entries are lowercased and a missing leading `.` is added) and drops the built-in exact file-name matches. `env` is a string map applied to the server process; a `PATH` entry also becomes the search path used to find the executable. `initialization` is a JSON object sent as `initializationOptions`. Entries that do not parse are ignored.

```jsonc
{
  "lsp": {
    "rust-analyzer": { "env": { "RUST_LOG": "warn" } },
    "yaml": { "disabled": true },
    "nix": { "command": ["nixd"], "extensions": [".nix"] },
  },
}
```

Built-in servers are `rust-analyzer`, `typescript` (TypeScript and JavaScript), `python` (`pyright-langserver`, then `basedpyright-langserver`, then `pylsp`), `gopls`, `jdtls`, `clangd`, `csharp` (`csharp-ls`, then `OmniSharp`), `kotlin`, `bash`, `html`, `css`, `json` and `yaml`. A server starts only when its executable is on `PATH` (or the entry's `env.PATH`); otherwise the `lsp` result reports that it was not found. YCoding never installs servers. A language server runs in the workspace root of the file it serves. The root is the nearest (`Nearest`) or outermost (`Outermost`) ancestor directory, within the Location, that holds one of the server's root markers (for example `Cargo.toml` for `rust-analyzer`, `go.mod` for `gopls`, `pyproject.toml` for `python`), and falls back to the Location directory. A custom server has no root markers, so its root is the Location directory.

Each server records an origin. A server defined or modified by a document inside the global configuration directory has origin `global`; any other document, such as a project `ycoding.json`, gives origin `project`; an untouched built-in has origin `builtin`. The origin selects the `lsp_server` permission resource described under [Permissions](#permissions). The catalog is read when a Location's services boot.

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

Location file monitoring becomes ready after its applicable workspace and Git-directory subscriptions have acquired their watchers and registered consumers. Disabled monitoring does not block Location initialization. Each native start has a ten-second deadline. Native errors, timeouts and unavailable startup slots select polling, which has its own ten-second startup deadline and capacity. An unavailable polling slot fails immediately. Both modes apply directory ignores. [Core filesystem watches](../apps/core/README.md#location-scoped-platform-effects) describes the limits and how polling detects changes.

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
  },
  "experimental": {
    "subagent_depth": 2,
    "policies": [],
  },
}
```

Automatic compaction starts in the background at 70% of the input budget and aims for 40%, in Location and standalone Sessions alike. Neither value is a setting; an existing `compaction.advisory` is ignored. [Runtime](./runtime.md) describes the rule.

`experimental.subagent_depth` defaults to `1` when omitted.

## Guardrail configuration and custom files

Defer converts unresolved manual waits across family Locations into durable review-box items; a failure in one producer does not skip later producers or descendants. New deferrals obey `max_pending_reviews`; defer-entry conversion and managed-child restart recovery holds may exceed it. Review decisions do not change defer state or replay actions. Current typed decision, fingerprint, ownership, deny and ceiling checks remain enforced. A category change to Auto supersedes that category’s pending items Auto settles instead of leaving execution blocked.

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
| `guardrails.enabled`                  | boolean          | `true`              | Enables the guardrail service; configured `deny` rules block regardless of mode or approval.                                                                                                                                                                   |
| `guardrails.max_concurrent_shells`    | positive integer | `8`                 | Running-shell cap per root Session family, including background shells.                                                                                                                                                                                          |
| `guardrails.shell_wait_seconds`       | positive integer | `60`                | How long a shell over the cap waits, first come first served, before failing with the limit.                                                                                                                                                                     |
| `guardrails.max_concurrent_subagents` | positive integer | `8`                 | Running-subagent cap per root Session family.                                                                                                                                                                                                                    |
| `guardrails.max_pending_reviews`      | positive integer | `16`                | Cap on pending live reviews plus open review-box items of every kind per root Session family. Defer-entry conversion and restart recovery holds are exempt.                                                                                                      |

Only configured `guardrails/*.md` rules classify actions as `allow`, `ask`, or `deny` (there is no built-in classifier or hard/normal review split). On startup, bootstrap writes missing default rule files into global `guardrails/` without overwriting existing user files: 4 baseline rules (`destructive-git`, `force-push`, `destructive-sql`, and `home-root-deletion` as `deny`) plus 6 dangerous-shell `ask` rules (`dangerous-removal`, `inline-script-execution`, `shell-substitution-and-redirection`, `privilege-and-system-mutation`, `remote-code-and-exfiltration`, `dangerous-sed`). `deny` rules block in every mode; `ask` rules prompt in `manual`, run the Decision Engine reviewer in `approve_for_me` (approving once when confident or escalating to the user), and are approved automatically in `auto`.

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
    "needs_input": true,
    "task_complete": true,
    "task_failed": true,
    "cue": "event",
    "show_session_title": false,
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

| Setting                        | Default           |
| ------------------------------ | ----------------- |
| `attention.enabled`            | `true`            |
| `attention.notifications`      | `true`            |
| `attention.sound`              | `true`            |
| `attention.needs_input`        | `true`            |
| `attention.task_complete`      | `true`            |
| `attention.task_failed`        | `true`            |
| `attention.cue`                | `event`           |
| `attention.show_session_title` | `false`           |
| `attention.volume`             | `0.4`             |
| `attention.sound_pack`         | `ycoding.default` |
| `leader.timeout`               | `2000` ms         |
| `mouse`                        | `true`            |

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
| `attention.needs_input`                                            | boolean                                           | `true`                | Alert when a request needs input.                                                                                                                                                                                                                                                                                      |
| `attention.task_complete`                                          | boolean                                           | `true`                | Alert when a task finishes successfully.                                                                                                                                                                                                                                                                               |
| `attention.task_failed`                                            | boolean                                           | `true`                | Alert when a task fails.                                                                                                                                                                                                                                                                                               |
| `attention.cue`                                                    | `event` \| `glass` \| `felt`                      | `event`               | Use the event sound or a Glass or Felt cue.                                                                                                                                                                                                                                                                            |
| `attention.show_session_title`                                     | boolean                                           | `false`               | Include only the matching Session title with the fixed notification status.                                                                                                                                                                                                                                            |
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
| `session.sidebar`                                                  | `auto` \| `hide`                                  | unset                 | `auto` and unset show it at 120 columns or wider; closing it there saves `hide`.                                                                                                                                                                                                                                       |
| `usage.timeZone`                                                   | `utc` \| `local`                                  | unset                 | Zone for Usage days and hours. `z` on the Usage page saves it; unset means `utc`. |
| `session.scrollbar`                                                | boolean                                           | unset                 | Transcript scrollbar.                                                                                                                                                                                                                                                                                                  |
| `session.thinking`                                                 | `show` \| `hide`                                  | unset                 | Default reasoning visibility.                                                                                                                                                                                                                                                                                          |
| `session.grouping`                                                 | `auto` \| `none`                                  | unset                 | Related transcript-item grouping.                                                                                                                                                                                                                                                                                      |
| `hints.onboarding`, `debug.devtools`, `debug.timing`, `animations` | boolean                                           | unset                 | Guidance, diagnostics, and animation switches.                                                                                                                                                                                                                                                                         |
| `mouse`                                                            | boolean                                           | `true`                | Terminal mouse capture.                                                                                                                                                                                                                                                                                                |
| `office.start_view`                                                | `conversation` \| `office`                        | `conversation`        | Default TUI workspace view on launch.                                                                                                                                                                                                                                                                                  |
| `office.labels`                                                    | boolean                                           | `true`                | Show agent names beside roles and states in the TUI Office floor.                                                                                                                                                                                                                                                      |
| `office.follow`                                                    | boolean                                           | `true`                | Keep the TUI Office floor centered on the selected agent.                                                                                                                                                                                                                                                              |
| `office.bubbles`                                                   | `off` \| `status` \| `excerpt`                    | `status`              | Speech bubble mode in the TUI Office floor.                                                                                                                                                                                                                                                                            |
| `office.quality`                                                   | `standard` \| `battery`                           | `standard`            | Standard animations or static battery-saver rendering in the TUI Office floor.                                                                                                                                                                                                                                         |

In **Settings → Notifications**, Needs your input, Task complete and Task failed are independent of one another. The master switch and each delivery channel still apply. **Status only** sends a fixed status. **Include text** may add the matching Session title, never raw failure text, a prompt or command arguments. Reset restores the alert and content choices without changing the volume (default `0.4`) or coordination filters.

The `event` cue uses the sound for the event: `default`, `question`, `permission`, `error`, `done` or `subagent_done`. Select `glass` or `felt` for an alternative cue. The terminal emits OSC 9 only for eligible alerts when it is not focused. A successful handoff does not establish operating-system permission, a visible banner, lock-screen presentation or audible playback.

`terminal.copy_on_select` controls copy-on-select in dialogs. When enabled (the default except on Windows), releasing a dialog's mouse selection copies it. Main screens always require an explicit copy action. With terminal mouse capture enabled, drag over visible text in the transcript, header, footer, or Session sidebar, or drag in the composer to select draft text. Type to replace the selected draft text or press Backspace or Delete to remove it. Use `Ctrl+C` on every supported platform or `Cmd+C` on macOS to copy a selection. A successful copy shows a “Copied to clipboard” info toast at the terminal's top right. Selection copy consumes `Ctrl+C` and cannot exit the application. Without a selection, `Ctrl+C` keeps its prompt behavior and requires two presses to exit from an empty prompt.

`Esc` dismisses a focused popup or clears a text selection that owns the key. Otherwise, the `session_interrupt` binding (`Esc` by default) sends an interrupt immediately when the current Session is running and the client can write. It preserves the composer draft and does not interrupt an idle Session. Use the command palette to interrupt an idle Session with an active goal. `Esc` never exits YCoding.

`keybinds` is a record of command names to key sequences. The complete current key map lives in `apps/tui/src/keymap.rs`; that file is authoritative when bindings are added or renamed.

The focused prompt reads the host clipboard on `ctrl+v` or `super+v` when the terminal forwards the key. Set `keybinds.input_paste` to change these shortcuts or use `none` to unbind them. Terminal bracketed paste remains available.

**Remove editor context** dismisses the current editor selection from the native TUI prompt. Configure `keybinds.prompt_editor_context_clear` to give it a shortcut. It is unbound by default.

The native TUI’s Goal, reviewed side-chat export, Usage text filters, and custom UTC date range dialogs accept a single-stroke override at `keybinds["dialog.prompt.submit"]`. Return submits by default.

`session_find` opens Find in active history in the current Session. Its default is `ctrl+shift+g`; set `keybinds.session_find` in `cli.json` to override it. The command palette also provides **Find in active history**.

`keybinds.session_task_pin_toggle` defaults to `p` and pins or unpins the selected child task while the TUI Subagents composer list is focused.

`messages_explore` (default `<leader>j`, `ctrl+x j` with the default leader) opens the interactive answer explorer for the latest interactive answer in the loaded Session, and inside it the single-stroke `dialog.answer.baseline` (`b`), `dialog.answer.clear` (`c`), `dialog.answer.save` (`s`), `dialog.answer.undo` (`u`), `dialog.answer.reset` (`r`), `dialog.answer.isolate` (`i`), `dialog.answer.hide` (`h`), `dialog.answer.show_all` (`a`), `dialog.answer.table` (`t`) and `dialog.answer.companion` (`o`) bindings pin or clear the comparison baseline, save a scenario, undo or reset inputs, isolate, hide or show scene parts, toggle the table view and open the answer in the companion. Up and Down select rows; on the last one, Down, PageDown and End scroll to the content below it and Up returns. Closing the explorer keeps each block's camera and its selected, isolated and hidden parts until the TUI exits or the Session is deleted.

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

The terminal and the desktop app in shared mode reuse a healthy local service from the channel's registration, including when the client and server versions differ. They start a managed service when one is needed. The managed service prefers the configured or default port. If another process occupies it, startup gives any concurrent YCoding launch time to register, then asks the operating system for a free port if needed. The actual address is published in the service registration. `ycoding-runtime serve --service --port <port>` binds the specified port and startup fails when another process holds it (`apps/runtime/src/launch.rs:1131`). `ycoding --standalone` starts a private runtime.

One managed service owns each registration. The native service acquires an OS process lock at `<registration>.lock` before binding a port. File-backed databases also use a store lock (`runtime.lock` or `runtime-<channel>.lock` in the data directory, or `<database>.runtime.lock` for `YCODING_DB`) before database recovery and application startup. The `latest`, `beta`, and `prod` channels share `ycoding.db`, so only one of their managed services runs at once. A managed service takes the registration lock before the store lock and releases the store lock first. During ordered shutdown it withdraws its registration before closing its listener. A managed launch waits up to 75 seconds for a starting or retiring owner when it cannot reuse a compatible registration and the election lock is still held. A managed launch that finds the store locked while its own registration lock is free (another channel's managed service or a `--stdio` or default-mode runtime owns the store) yields without starting and exits with status 0. It records `Another runtime owns the selected store. Stop its owner before retrying.` in its startup-error file, and the terminal reports that message at once instead of waiting for a registration (`apps/runtime/src/launch.rs`, `apps/tui/src/launch.rs`). The locks are released when the owning process exits.

Database initialization adds a partial index for Session IDs whose autonomy goal status is `active`. Its migration preserves existing Session, message, and event records and does not change the database format.

The matching registration file is stored in the YCoding state directory. It contains the service instance ID, version, URL, PID, and private password. Do not hand-edit a live registration file.

Managed-service startup polls the registration and the authenticated health response every 100 ms for up to 80 seconds (`apps/tui/src/launch.rs`). The terminal connects only when the registration, the health response and the expected version agree. If the registration is absent or its endpoint refuses a connection while the owner still holds `<registration>.lock`, the terminal waits for the owner to retire instead of starting a replacement.

## Chrome extension connection

The Chrome setup command in the landing, Mini and Session palettes shows the [Chrome setup steps](./browser-extension.md#connect-chrome). Use the signed macOS package with Chrome on the same Mac and YCoding listening on `127.0.0.1`. The extension [discovers the service port](./browser-extension.md#service-address-discovery) on connection and reconnect. Choose **Connect** once in the popup to authorize this Chrome profile. An allowed profile receives its own credential and reconnects automatically whenever the service is reachable. The service keeps only a SHA-256 digest of each credential, for at most 32 profiles, in `interaction-chrome-profiles.json` under the YCoding state directory. Forgetting the profile from the popup deletes the credential in the extension and in the service. The terminal does not create a Session or display enrollment credentials, and enrollment grants no tab access.

## Isolated browser availability

The native terminal’s **Isolated browser** command reads the current Session’s status and configuration errors. Press `r` to refresh or Escape to close. The implementation requires macOS arm64 and installed Google Chrome major 152 or newer in its standard application location. It does not install Chrome, accept an arbitrary executable or debugging endpoint, or reuse a personal profile. Unsupported environments report unavailable; matching the version does not bypass startup capability checks.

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
| `session_retention.days`         | positive integer | `7`     | After this much idle time, delete eligible root Session families and, separately, eligible finished managed children. Reclaim eligible `Roots.data` artifacts (`tasks/`, `decision-follow/`, `shell/`, `snapshot/`, `tool-output/`, and clean, merged, unreferenced `worktrees/`). |
| `session_retention.records_days` | positive integer | `7`     | Remove Session-owned provider-request, usage, file-change and context-exclusion records after this idle period; skip locally executing Sessions. |

`session_retention` is global-only because one runtime store serves every project. The server reads it from the global configuration directory, `YCODING_CONFIG`, and `YCODING_CONFIG_CONTENT`, never from project configuration. Retention is read when a sweep runs; the first sweep loads it in the background. See [automatic Session retention](./runtime.md#automatic-session-retention) and [data directory housekeeping](./runtime.md#data-directory-housekeeping) for family and child protections, scheduling, data-directory gates and the cross-process limitation.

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

These keys are global-only and use the global configuration directory, `YCODING_CONFIG`, and `YCODING_CONFIG_CONTENT`; project configuration cannot change them. Each sweep reads current global values. Exactly the configured period remains retained; older facts are eligible for cleanup. Values must be integers greater than zero. Usage and incident cleanup run at startup and hourly in bounded, yielding batches; latency reads apply the current receipt-time cutoff immediately, while startup, accepted writes and hourly maintenance remove expired rows. Provider quota observations remain bounded process-local history and are not persisted by either setting.

## Question lifetime

Required-answer questions, Forms, and task-backed child questions have no elapsed-time expiry or configuration knob. They remain pending until answered, explicitly cancelled, or invalidated by their owning lifecycle. The Session's effective answers mode governs automatic answers; time enables neither and approves no permission or guardrail request.

Question-service requests are process-local. A clean shutdown saves pending Forms owned by bound Sessions for restoration; global Forms and settled Forms do not return. Task-backed child questions retain their durable waiting state. A malformed checkpoint row with a verified Session owner prevents Form access for that owner; startup refuses a damaged checkpoint that cannot be safely attributed.

## Native store space reclamation

The native runtime stores its records in redb. Retention removes eligible records, and redb reuses their freed pages for later writes, so the file stops growing while retention keeps pace, but it does not shrink. The runtime never compacts the open store, because compaction takes the database exclusively and stalls Session reads. An open read snapshot or savepoint delays reuse of the pages it references without blocking the writer. Apparent file length alone is not a measure of live history or of disk blocks allocated.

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
| `YCODING_MODELS_URL`             | Override the models.dev-compatible catalog base URL or direct `api.json` URL. |
| `YCODING_MODELS_PATH`            | Read model catalog from a local file.                                         |
| `YCODING_DISABLE_MODELS_FETCH`   | Disable model-catalog network refresh.                                        |
| `YCODING_DISABLE_AUTOUPDATE`     | Disable automatic TUI update checks, not `/update`.                                                        |
| `YCODING_LOG_LEVEL`              | Logging threshold.                                                            |
| `YCODING_PRINT_LOGS`             | Print logs to the terminal.                                                   |
| `YCODING_CLIENT`                 | Client identity reported by the process.                                      |
| `YCODING_SEND_WITNESS`           | Diagnostic, off when unset: a path that does not exist yet, to which a native client appends one line per connection opened, request sent (marked `list` for a shell command list read and `other` for every other request, never its name or payload) and connection closed. |
| `YCODING_SIMULATE`               | Enable simulation backend behavior.                                           |
| `YCODING_GIT_BASH_PATH`          | Windows Git Bash path.                                                        |
| `YCODING_FILEWATCHER_DISABLE`    | Disable filesystem watcher.                                                   |
| `YCODING_DISABLE_FILEWATCHER`    | Alternate filesystem-watcher disable switch.                                  |
| `YCODING_DISABLE_FFF`            | Disable the FFF filesystem backend.                                           |
| `YCODING_WEBSEARCH_PROVIDER`     | Select web-search provider unless `capabilities.websearch_provider` pins one. |
| `YCODING_TERMINAL`               | Override terminal identity used by shell and PTY behavior.                    |

Build, packaging, test, and internal diagnostic variables are not stable end-user configuration. Examples include `YCODING_VERSION`, `YCODING_CHANNEL`, native-library paths, Drive simulation variables, and the internal managed-service startup-error file.

## Reload behavior

YCoding watches runtime configuration directories and explicit files. Changes are debounced by 100 ms and publish `config.updated`.

Agent, command, plugin, and skill files inside watched `.ycoding` or global config directories reload even when the JSON document list itself is unchanged.

Ecosystem skill roots such as `~/.claude/skills` and `~/.agents/skills` are not watched. Skill files are re-read whenever skills are listed so edits and deletions are still reflected.

Project `ycoding.json`, `ycoding.jsonc`, and `.ycoding` entries are watched only when they existed at the last discovery, so one created afterwards is not detected automatically. The TUI command palette's **Refresh models and providers** command calls the `provider.refresh` operation for the current Location. The server rediscovers every configuration source, publishes `config.updated` even when the document list is unchanged, and reruns provider model discovery such as `openai-models` catalogs; the refreshed catalog arrives through `catalog.updated`, and the TUI then reloads that Location's model and provider lists. Environment variables are read by the running server process and do not change through a refresh.

CLI/TUI `cli.json` updates are serialized, written atomically through a temporary file, and preserve existing JSONC comments. Saving `cli.json` does not reload any running Location; a change to another watched configuration source does, and the runtime log records each reload's cause and file.

The native Rust TUI (`apps/tui`) reads the same `cli.json` through the shared `ycoding-jsonc` crate. It applies `leader.timeout`, `session.sidebar`, `session.thinking`, `session.scrollbar`, `session.grouping`, `theme.name`, `theme.mode`, `terminal.title`, `animations`, `diffs.wrap`, and `keybinds`, and saves `prompt.editor` and `prompt.paste`. The sidebar toggle saves `session.sidebar`, `/thinking` (alias `/toggle-thinking`) saves `session.thinking`, **Toggle session scrollbar** saves `session.scrollbar`, **Show tool calls individually** / **Group related tool calls** saves `session.grouping` (`none` or `auto`), confirming a theme in `/themes` saves `theme.name`, **Lock theme mode** saves the current `theme.mode`, **Unlock theme mode** saves `theme.mode: "system"`, and **Switch to light mode** / **Switch to dark mode** saves the selected mode, **Disable terminal title** / **Enable terminal title** saves `terminal.title`, **Disable animations** / **Enable animations** saves `animations`, **Disable diff wrapping** / **Enable diff wrapping** saves `diffs.wrap` (`none` or `word`), **Disable file context** / **Enable file context** saves `prompt.editor`, and **Disable paste summary** / **Enable paste summary** saves `prompt.paste` (`full` or `compact`), each with the same atomic, comment-preserving write. With `terminal.title` enabled (the default) the terminal title reads `YC | <Session title>`, truncated to 37 characters and `...` beyond 40, or `YCoding` on Home and for default Session titles; disabling it clears the title once and stops updates. `animations: false` replaces spinner frames with `⋯` and stills the live row's shimmer, the breathing gates and the landing intro. The TUI draws in truecolour when `COLORTERM` is `truecolor` or `24bit` (or `TERM` names a `direct` terminal), quantizes to the nearest xterm-256 step when `TERM` contains `256`, maps each colour role to its ANSI colour without gradients otherwise, and writes no colour when `NO_COLOR` is set to a non-empty value or `TERM` is `dumb`. `terminal.braille: false` draws the Board's pending-gate wires with box-drawing dashes and rounded corners instead of braille dots, for fonts without braille glyphs (default `true`). `diffs.wrap: "none"` clips each inline transcript diff line to one row. `prompt.editor` controls editor-context attachment. `session.scrollbar: true` narrows the transcript by three columns and draws its scrollbar track; `session.grouping: "none"` renders each exploration tool call on its own row. Prompt stashes share the Bun TUI's `prompt-stash.jsonl` in the YCoding state directory and keep at most 50 entries. A file that cannot be read or is not a JSONC object is left out, so the terminal starts with its defaults and names the file and the cause in an error toast. Such a file is never overwritten; a change still applies to the open window and reports `Failed to update CLI config`. The native theme picker lists the built-in themes and renders the selected theme in the chosen dark or light mode; it does not discover custom theme files, and an unknown `theme.name` renders as `ycoding`. Explicit `light` and `dark` modes stay fixed. An unset or `system` mode follows terminal color-mode reports, with dark mode until the terminal reports a mode. **Telemetry: on** / **Telemetry: off** toggles this machine's telemetry consent through the runtime rather than `cli.json`. The native Settings dialog also reads, saves, and resets the Office floor preferences in `cli.json`: `office.start_view` (`conversation` or `office`), `office.labels` (boolean), `office.follow` (boolean), `office.bubbles` (`off`, `status`, or `excerpt`), and `office.quality` (`standard` or `battery`).


In the TUI's `/diff` viewer, `diffs.tree` controls the file tree, `diffs.single` controls single-patch navigation, and `diffs.view` saves the unified or split preference. Split uses unified layout when the patch area is narrower than 100 columns. `d` chooses This turn, Working tree, Main branch or Captured; `<` and `>` change the turn, `y` copies the selected patch, `o` opens the file and `c` returns to the message that changed it. On the Context page `s` switches the source between the open Session and its listed subagents.

### TUI voice conversation

In a selected Session, open **Voice conversation** in the command palette or run `/voice`. Native capture and playback require macOS. In the dialog, `1` selects Gemini Live or `2` selects OpenAI Realtime; `s` starts the selected provider. While active, `m` mutes or unmutes the microphone, `i` interrupts voice playback only, and `x` stops voice. Escape closes the dialog without stopping audio; reopen it from the palette or the **Voice** state in the Session footer. These keys are dialog-local, not configurable global bindings. The selection is temporary and does not change the Session model. The dialog names the system default output device; the TUI cannot select another one. See [TUI conversational voice](./runtime.md#tui-conversational-voice) for lifecycle behavior.

### TUI keybindings

Press F2 or Ctrl+P (`command_list`) to search **All screens** by name, group or ID. Outside an editor, `/` and `:` also open search and `?` opens Help. To search commands instead, press Ctrl+X then `/` (`command_search`), or type `/commands` in the composer. The finder opens a screen, not its action: selecting Delete, for example, still requires a target and confirmation.

| Default | Binding | Opens or changes |
| --- | --- | --- |
| F1, `<leader>?` | `help_show` | Keyboard guide (F1) or compact shortcut help (`<leader>?`) |
| F3 | `view_focus` | Chat |
| F4 | `view_board` | Board |
| F5 | `view_timeline` | Timeline |
| F6 | `view_meetings` | Meetings, without starting capture |
| Shift+F3 | `board_column` | Board column |
| Shift+F4 | `board_classic` | Board layout |
| Shift+F6 | `panel_sessions` | Sessions panel |
| F11, Shift+F2 | `model_cycle_recent`, `model_cycle_recent_reverse` | Next or previous recent model |

To edit shortcuts, press Ctrl+X then `?` and Enter, or choose **Keyboard shortcuts** in the F1 guide or Settings. Type to find a binding, press Enter and then the new stroke or leader sequence, or Escape to cancel. The editor writes `keybinds.<command>` to `cli.json`, keeps comments, applies the change at once and shows keys named for the platform. It saves nothing and names the reason when another command in the same context holds the stroke, when the stroke is the leader, when Ctrl+Q or Ctrl+R would shadow Queue prompt or Refresh, or when a bare printable key would type into the prompt. Ctrl+R resets the selected binding (saved as `null`), Ctrl+A twice resets every binding and keeps `leader`, and Delete saves `"none"`. The Stop bindings `session_interrupt` and `interaction_stop` cannot be unbound, and a saved value that leaves either without a working key is replaced by its default. If the file cannot be written, the old binding stays and the editor says so.

In a Session, `more_tools` (F10) opens More tools over the current view or one of its destinations. A check mark identifies the open page. Escape or the same shortcut dismisses the menu without leaving that page. The composer’s voice menu shows the current voice and persona. Both the voice and meeting menus link directly to Voice & audio. Open Meeting defaults separately for recording settings.

In Chat and Timeline, `panel_sessions` toggles the searchable Sessions list. `panel_evidence` (F7) toggles Changes in Focus or Inspector in Timeline. `panel_menu` (F8) opens or closes the Panels menu. Use the arrow keys to choose a panel, Enter to toggle it and Escape to dismiss the menu.

In Chat navigation, `chat_team` (T) opens [Team & shells](./runtime.md#subagents) and `chat_running` (R) toggles Running. `workspace_index` (B) changes sidebar width, `landscape_toggle` (L) folds the landscape and `landscape_motion` (M) pauses or restores decorative motion. `chat_audio` (comma) opens Voice & audio. `chat_input` (Shift+I) inspects the microphone without starting capture. Lowercase i enters the composer. `chat_return` (C), `chat_new` (N), `chat_history` (H) and `chat_usage` (U) open Chat, a new conversation, recorded searches and Usage.

In Team, `team_active` (Left) and `team_finished` (Right) switch tabs. `team_search` (/) starts a search. `team_next` (Tab) and `team_previous` (Shift+Tab) move among controls. A focused editor owns text and paste. Esc dismisses the current layer first.

The native TUI honors `keybinds` for `leader`, `app_exit`, `command_list`, `command_search`, `help_show`, `sidebar_toggle`, `session_new`, `session_list`, `session_fork`, `session_rename`, `session_share`, `session_interrupt`, `session_compact`, `session_queued_prompts`, `session_child_first`, `project_members`, `model_list`, `model_cycle_recent`, `model_cycle_recent_reverse`, `model_cycle_favorite`, `model_cycle_favorite_reverse`, `mcp_list`, `agent_list`, `agent_cycle`, `agent_cycle_reverse`, `variant_cycle`, `messages_page_up`, `messages_page_down`, `messages_first`, `messages_last`, `messages_last_user`, `messages_return`, `messages_undo`, `messages_redo`, `scrollbar_toggle`, `session_background`, `session_parent`, `session_child_cycle`, `session_child_cycle_reverse`, `session_quick_switch_1` through `session_quick_switch_9`, `prompt_stash`, `prompt_stash_pop`, `prompt_stash_list`, `stash_delete`, `session_find`, `messages_copy`, `messages_menu`, `messages_line_up`, `messages_line_down`, `messages_half_page_up`, `messages_half_page_down`, `messages_next`, `messages_previous`, `messages_next_user`, `messages_previous_user`, `theme_switch_mode`, `theme_mode_lock`, `terminal_suspend`, `terminal_title_toggle`, `app_toggle_animations`, `app_toggle_file_context`, `app_toggle_diffwrap`, `app_toggle_paste_summary`, `prompt_steer`, and the Atelier view bindings. `view_toggle` (`<leader>f`) switches between the Focus Sheet and the Board. The Focus Sheet always shows each unit’s transcript details inline. The additional keys `1`, `2`, `3`, `<leader>` plus the digit and `alt` plus the digit switch to Board, Chat and Timeline respectively, and `view_next` (`<leader>tab`) and `view_previous` (`<leader>shift+tab`) cycle them. On the Focus Sheet the bare digits type into the composer, so the leader and `alt` forms switch there and leave the draft untouched; terminals that do not send Option as Meta (Ghostty by default) deliver `alt+1` as a printable glyph, so use the leader forms there. `session_quick_switch_1` through `session_quick_switch_9` default to `<leader>alt+1` through `<leader>alt+9`. On the Board and Timeline the composer does not take keys: `board_left`, `board_down`, `board_up` and `board_right` (`h`/`j`/`k`/`l` and arrows), `board_next` (`tab`) and `board_previous` (`shift+tab`) move between sheets (on the Timeline every one of them moves one unit, and moving before the first unit loads older history), `board_open` (`return`) opens the focused unit in Focus or loads older history from the folio, `board_back` (`escape`) leaves the Timeline or returns from a unit opened on the Board, `board_follow` (`f`) follows the newest unit again, and `gate_allow_once` (`y`), `gate_allow_session` (`a`) and `gate_deny` (`n`) settle the matching action of a focused permission or guardrail gate on the Board, also inside the decision dock, when the request offers that action and takes no typed answer. Use the mouse to select visible controls or the wheel to scroll. A pointer press and release must resolve to the same target. `messages_first`, `messages_last`, and `messages_last_user` act only while the prompt is empty, `messages_return` (`<leader>.`) returns to the reading position left by the last jump in the current Session, and `session_parent` and the child-cycle bindings act only from an empty prompt in a subagent Session. Defaults are defined in `apps/tui/src/keymap.rs`. A value is a key string, a key-stroke object, a `{ "key": ... }` binding object, or an array of them; comma-separated strings list alternatives, `<leader>` prefixes a leader sequence, and `"none"` or `false` removes every binding for the command. An override replaces the command's defaults. Unknown command names are ignored, and an entry whose value or any alternative does not parse keeps its default. The native TUI supports single key strokes and leader-prefixed strokes; other multi-stroke sequences never match. It enables bracketed paste, focus reporting, the kitty keyboard protocol with disambiguated escape codes and alternate keys (`CSI > 5 u`), and xterm `modifyOtherKeys` level 1 while it owns the terminal, and restores them on exit and suspend. It decodes kitty `CSI u` key events (repeats act as presses and releases are ignored), xterm modifier sequences (`CSI 1;<mod> <key>`, `CSI <n>;<mod> ~`, and `CSI 27;<mod>;<code> ~`), Escape-prefixed `alt` strokes, and F1 through F12 (F1 through F35 under the kitty protocol), so `ctrl`, `shift`, `alt`, `super`, and `hyper` combinations, including the default `session_find`, line, half-page, and message-navigation bindings, match whenever the terminal reports them. A terminal without either keyboard protocol sends `ctrl+shift` letters as plain `ctrl` letters and `ctrl+h`, `ctrl+i`, `ctrl+j`, and `ctrl+m` as Backspace, Tab, newline, and Return. `input_newline` defaults to `shift+return`, `ctrl+return`, `alt+return`, and `ctrl+j` in the main composer. The terminal must report a modified Return distinctly. A plain line-feed byte is treated as `ctrl+j`. Other native input surfaces keep their existing newline behavior. `ctrl+d` exits only from an empty prompt. Ctrl+C copies a draft selection, clears a non-empty draft or closes an open dialog; otherwise it asks, and a second press within 2 seconds quits. Work in the service goes on. `<leader>q` quits from any view, and `session_queued_prompts` defaults to `<leader>Q`. The command palette and the help dialog show the effective bindings. The command palette and native Select dialogs honor single-stroke overrides for dialog.select.prev, dialog.select.next, dialog.select.page_up, dialog.select.page_down, dialog.select.home, dialog.select.end, and dialog.select.submit. Usage report navigation has its own controls. The leader-relative `r` (decision requests), `k` (kill a shell or cancel a subagent), and `⇧u` (usage) shortcuts follow the configured leader key and are not configurable.

The Usage page keeps its own keys. `z` switches days and hours between UTC (the default) and the terminal's local time and saves `usage.timeZone` (`utc` or `local`) in `cli.json`. On Overview and Quota, `p` switches the chart between 7 days and 4 weeks, `[` and `]` inspect one day, `Escape` restores the totals and `j` opens Projects for the same period. On a Session, project, task or prompt row or its details, `j` opens what the row belongs to; on a task, `u` opens its owner Session. On Incidents, `t` re-reads a failed read.

The native TUI also accepts single-stroke overrides for `input_move_up`, `input_move_down`, `input_backspace`, and `input_delete` while editing a draft. `dialog.mcp.toggle` controls the selected MCP server. The Approval dialog uses `dialog.autonomous.mode_previous`, `dialog.autonomous.mode_next`, `dialog.autonomous.all_manual`, and `dialog.autonomous.all_auto` to cycle each category across `Manual`, `Approve for me`, and `Auto` and switch Execution between `Sandboxed` and `Full Access`. In the Approval dialog, `dialog.autonomous.default_save` (S) saves the selected category’s local mode for new root Sessions, and `dialog.autonomous.default_reset` (R) resets that category to Manual. Shell Output uses `shell_output_back` (Escape) and `shell_output_kill` (Ctrl+D) for the selected running shell. Killing a shell requires verification and confirmation. The shell tab and the output page name the keys as configured: the leader then `k` stops the selected running command, and with `leader` set to `none` the output page names the `shell_output_kill` key instead. `input_attachment_preview` (Alt+V) opens the image preview for the draft's first image attachment; clicking a thumbnail in the attachment tray above the prompt opens that image, and `dialog.attachment.preview` (Space) previews the selected Session attachment in the Export attachment dialog. The preview uses `dialog.image.zoom_in` (=), `dialog.image.zoom_out` (-), `dialog.image.fit` (0), `dialog.image.original` (1), `dialog.image.next` (Tab) and `dialog.image.previous` (Shift+Tab) to cycle draft images, and `dialog.image.remove` (Delete) to drop the shown draft image; the arrow keys pan and Escape closes it.

Use `session_task_pin_toggle` (`p`) to pin or unpin the selected task in the Subagents picker. Use `dialog.move_session.refresh` (Ctrl+R) to reload the Move Session directory list without choosing a destination. Both accept single-stroke overrides.

In Move Session, press `dialog.move_session.delete` (Ctrl+D) twice on the selected Git worktree copy to request removal. If the backend reports that force is required, review the file changes and confirm separately. Cancel is the initial choice. Deleting the current copy requires a known project checkout to return to.

In Move Session for an existing project-bound Session, `dialog.move_session.new` (Ctrl+M) opens the copy-name prompt. Use `dialog.project_copy.generate` (Tab) to replace the name with a generated adjective and noun. Terminals that report Ctrl+M as Return keep the directory selection action. Configure a distinct override in those terminals.

The command autocomplete popup accepts `prompt.autocomplete.prev`, `prompt.autocomplete.next`, `prompt.autocomplete.hide`, `prompt.autocomplete.select`, and `prompt.autocomplete.complete`. The main composer submits with `input_submit` (Return) or `prompt_submit` (unbound by default). An open autocomplete popup handles selection and completion before the composer can submit. These controls accept a single stroke or a leader-prefixed stroke.

The native main composer accepts `input_word_forward`, `input_word_backward`, and `input_delete_word_forward`. Word movement recognizes punctuation, Unicode spaces, and transitions between ASCII and CJK words. Movement and deletion treat each image, compact-paste, and editor-reference marker as one unit. In a nonempty draft, `input_buffer_home` and `input_buffer_end` move to the beginning or end of the whole draft, and `input_delete_line` removes the current logical line and its separator. Home and End can still navigate the transcript from an empty draft. The `input_visual_line_home` and `input_visual_line_end` bindings move to the edge of the draft’s current wrapped row using the composer width.

The main composer’s `input_select_left` and `input_select_right` bindings extend a selection by grapheme or by a complete attachment marker. `input_select_all` selects the whole draft. Shift+Left, Shift+Right, and Super+A are the respective defaults. Use `input_select_line_home` and `input_select_line_end` (Ctrl+Shift+A/E) to extend to the logical line edge, or `input_select_buffer_home` and `input_select_buffer_end` (Shift+Home/End) to extend to the draft edge. Press the logical-line shortcut again at the edge to extend into the adjoining line. Use `input_select_word_forward` and `input_select_word_backward` (Alt+Shift+F/B or Alt+Shift+Right/Left) to extend by word. Use `input_select_up` and `input_select_down` (Shift+Up/Down) to extend across displayed rows, retaining the desired column through shorter rows. Use `input_select_visual_line_home` and `input_select_visual_line_end` (Alt+Shift+A/E) to extend to the visible row edges. The composer wraps at word boundaries and breaks words wider than a row at grapheme boundaries. Plain horizontal movement collapses the selection to its corresponding edge. Typing or pasting replaces the selection, while Backspace or Delete removes it.

The main composer’s `input_undo` and `input_redo` bindings reverse local draft edits, including attachment staging and deletion. Replacing or clearing the draft resets its edit history, including when submission releases the draft. Changing Sessions also resets the edit history. The editor retains up to 50 changes per direction and bounds retained attachment and text data.

The native composer uses `history_previous` (Up) and `history_next` (Down). At the beginning or end of the draft, these keys recall up to 50 loaded, consumed text-only prompts in the current Session. Recall leaves unsent text and attachments in place. It uses the loaded transcript and does not create a separate persistent prompt-history file.

Native palette commands also honor `docs_open`, `diff_open`, `editor_open`, `theme_list`, `status_view`, `debug_view`, `session_export`, `session_copy`, `session_move`, `session_timeline`, `provider_connect`, `variant_list`, `display_thinking`, and `prompt_skills`. Session-only commands remain unavailable from Home.

The TUI Session picker accepts single-stroke overrides for `session_archive`, `session_delete`, `session_pin_toggle`, and `session_rename`. Its archive prompt and second-press delete guard still apply. The diff viewer accepts single-stroke overrides for `diff_close`, `diff_toggle`, `diff_expand`, `diff_expand_all`, `diff_collapse`, `diff_switch_focus`, `diff_next_hunk`, `diff_previous_hunk`, `diff_next_file`, `diff_previous_file`, `diff_toggle_file_tree`, `diff_single_patch`, `diff_switch_source`, and `diff_toggle_view`. Shift+Tab remains a reverse focus alias. The source chooser keeps its own keys.

The native Workspaces route honors `workspaces.back`, `workspaces.open`, `workspaces.delete`, `workspaces.forget`, `workspaces.refresh`, and `workspaces.add_folder` (`ctrl+n`, which starts a typed folder path). It shows their effective shortcuts on screen. Its default Ctrl+X opens the workspace forget confirmation while this route is active. The leader retains its normal shortcuts outside Workspaces.

## Troubleshooting

- A document that is not valid JSON/JSONC, cannot be read or refers to a file that cannot be read is skipped and logs `ignored config file with invalid JSON`; [unknown rules](#unknown-rules) apply until it is fixed. For parsed documents, removed or unknown keys and schema-invalid units are dropped individually, with one `recovered config item` warning each. Invalid permission rules become action-wide or scope-wide denies; invalid `guardrails` values keep guardrails enabled with default limits. Inspect `config.diagnostics` or the TUI Status dialog for the document path, JSON path, reason, message, and `fails closed` marker. The TUI also shows an error toast when it loads a skipped document.
- `instructions` is accepted but currently inactive; use `AGENTS.md` or skills.
- `tui.json`, `kv.json`, `config.json`, and project `.ycoding/tui.json` are not read.
- A managed-service port conflict is not fixed by deleting session data. Change the channel service config port or use `ycoding --standalone`.
- Run with `--log-level all` and `YCODING_PRINT_LOGS=1` when investigating configuration discovery.
- A Location builds its services lazily, per request, and a later request that needs more services extends the same Location. Each build step writes one `location services booted` log line with the Location `directory`, `workspaceID`, that step's `durationMs`, and a `stages` map of construction milliseconds for only the services that step built; use it to identify a slow Location build stage. A request whose services are already built writes no line. Building or releasing a Location publishes no `catalog.updated`, `agent.updated`, `command.updated`, `skill.updated`, `reference.updated`, `integration.updated`, or `plugin.*` events, including changes made by the Location's first plugin generation. The first account model inventory load (such as ChatGPT Daybreak discovery) and each MCP server's first prompt list arrive after the build without blocking it; they publish `catalog.updated` or `command.updated` only when a client has already read that Location's model or provider endpoints, or its command list, since the Location was loaded. Later changes publish as usual, and a catalog rebuild that leaves the catalog unchanged publishes nothing. The agent, command, skill, and reference lists wait for the first plugin generation attempt to finish. Reading `coordination.settings` rereads the global configuration and publishes `config.updated` only when it changed.

## Inbound task MCP

The connector and local `ycoding_app` catalog describe the same `session_autonomy_set` options. In `input.payload`, send a nonempty subset of `permissions`, `guardrails` and `answers` (`manual`, `approve_for_me` or `auto`), or send `defer` (boolean) or `execution` (`sandboxed` or `full_access`) separately. Only send user-authorized changes. Local mutations require a distinct `requestID`. Discovery does not grant Session or settings access.

The `ycoding` executable has no `mcp serve` command, and this workspace has no OAuth-protected task gateway. `ycoding mcp` is a stdio bridge to the runtime's local `POST /mcp` endpoint; see [Task MCP gateway](./task-mcp.md).
