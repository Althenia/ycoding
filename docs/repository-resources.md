# Repository resources

YCoding discovers repository-owned resources from `.ycoding` directories while walking upward from the Session's Location directory. Broader ancestor directories load before nearer directories, so nearer resource definitions override or extend earlier definitions according to their domain rules.

The same directory structure is supported globally under the YCoding configuration directory: `$YCODING_CONFIG_DIR`, else `$XDG_CONFIG_HOME/ycoding`, else `~/.ycoding/config`.

## Supported resource tree

```text
.ycoding/
├── ycoding.json
├── ycoding.jsonc
├── agent/
│   └── reviewer.md
├── agents/
│   └── backend/
│       └── architect.md
├── command/
│   └── review.md
├── commands/
│   └── release/
│       └── verify.md
├── skill/
│   └── incident-response/
│       └── SKILL.md
├── skills/
│   └── backend-practices/
│       └── SKILL.md
└── guardrails/
    └── production.md
```

The global configuration directory additionally holds `prompts/` (shared prompt templates) and, for each Git repository, `repos/<repo_id>/` with its own `agents/`, `skills/` and `prompts/`; see [Built-in role prompts](#built-in-role-prompts). Startup creates `agents/`, `commands/`, `guardrails/`, `plugins/`, `prompts/` and `skills/` in the global directory when they are absent. The runtime reads no file under `plugin/` or `plugins/`.

The hidden primary `prediction` agent is an internal next-message helper with no tools. Its system prompt and model can be configured through `agents.prediction`; it resolves the explicit agent model before `efficiency.helper_models.prediction` and the Session/default model. In the default `efficiency.prediction: "auto"` mode, the runtime automatically triggers prediction when an eligible root Session settles into an idle state; `/suggest [hint]` can also request a fresh prediction with optional project and global memory scopes, where each selected scope requires the calling selected agent's effective `memory_read` to be `allow` or `ask`. Snippets are sent only to the helper, never injected into Session prompts. See [prediction configuration](./configuration.md#next-message-prediction).

The hidden primary `prompt` agent is an internal prompt-drafting helper with no tools. Its system prompt and model can be configured through `agents.prompt`; it resolves the explicit agent model before `efficiency.helper_models.prompt` and the Session/default model. Prompt generation runs only when requested with `/prompt <intent>`. The dialog selects a mode (`start`, `steer`, `queue`, or `goal`) and project and global memory scopes; each selected scope requires the calling selected agent's effective `memory_read` to be `allow` or `ask`. The helper returns one draft for the composer. Nothing is admitted or sent. Snippets are sent only to the helper, never injected into Session prompts.

Supported project resource domains are:

- runtime configuration;
- agents;
- commands;
- skills;
- built-in plugin selection and process extensions;
- custom guardrail rule files;
- references and MCP servers declared in configuration.

Maintained built-in agent Markdown frontmatter is the source for each built-in's description, mode, color, and request temperature. Visible primary and subagent built-ins use role-specific temperatures from 0.4 to 0.6. Their shared prompt requires current todo state and tool calls constructed from supplied schemas or discovered signatures rather than capability prose. Invalid-input results identify fields to correct only after the preceding call is known not to have mutated state; denial and unavailability are distinct, and uncertain mutations are never automatically replayed. Effective permissions remain runtime defaults and policies, not agent-file frontmatter. Configured Markdown agents continue to use the normal configuration merge.

Active coordination roles add the `ycoding/coordination-voice` instruction source for master Sessions. It specifies the owner's first-person instruction channel, assignment-based agent and reasoning selection, and a receipt reason for every dispatch. Exact agent IDs and model variants must be available in the target Location. Decision claims require recorded instructions or current delegation. Originating Session identity is audit metadata, not a sender persona. Native control settlement remains separate from message text.

Use `project create` with `directory` for a chosen folder, including a non-Git folder, a repository subfolder, or a folder that does not yet exist. Pass an absolute path, `~`, or `~/…`. Use `projectID` to place the root member at an existing repository Project's canonical directory; the global Project ID does not identify a folder. Use `name` and optional `repository` only for an explicitly requested managed worktree. Members use the instructions, skills, commands, and configuration at their own Location. Master and supervisor guidance delegates edits and checks to members, retains ownership until authorized release or transfer, and requires reconciliation before one bounded recovery attempt. Settled ownership is released without deleting Session or Project history. Native human gates, hard/custom approvals and requests marked `requireExplicitDecision` cannot be answered by prompt text or coordinator authority.

The scoped `project` tool exposes `list`, `inspect`, `send`, `answer`, `escalate`, `interrupt`, `assign`, `release`, `remove`, `attach`, `create` and `model`. Only the Master may use `work`, `track`, `link`, `prioritize` and `resolve` to manage [tracked Project work](../specs/coordination.md#tracked-project-work). The Master uses `attach` with `sessionID` and optional `ownerSessionID` to add an existing root Session at its recorded directory, Git or not, without moving, recreating or waking it; the Session keeps its own model, Location, history, permission ceiling and autonomy modes. A recorded directory outside the Master's Location needs the Master's `external_directory` approval, and deny rules and the Master's permission ceiling refuse it. The Master and recorded owner use `model` to read the member's saved selection and replace its complete reference with an exact `expectedModel` comparison, including profile and variant presence. This control is separate from `send.model`, which overrides only the input's execution. See [Project coordination](../specs/coordination.md) for creation receipts, ownership and native control contracts.

There is no generic `.ycoding/tool` loader. Custom tools come from a process extension or an MCP server.

The Dots executor provisions the `session-operator` skill and its CLI diagnostics reference in the advertised `ycoding-dots-skills` root and provisions the native plugin manifest, enabled `ycoding_app` stdio MCP server definition, and intercepted launcher marker in the advertised `ycoding-app-tools@ycoding` root. Those resources serve Dot roots and child threads; they are not added to YCoding's own skill discovery. Private Dots MCP discovery reads eligible tools from the explicit target Session's current registry, including its agent, capabilities, permissions, and Location-owned extensions. It does not install a second global tool catalog or infer a Location from cloud thread metadata. Runner-only tools are excluded from standalone external discovery. See [Dot integration](./executor-bridge.md#dot-integration).

## Built-in workspace memory

The built-in `memory` tool stores explicit folder-scoped knowledge outside repository resource discovery. Configure it through the runtime `memory` object; it does not scan `.ycoding` for concepts or load knowledge as instructions. Its actions are `status`, `template`, `list`, `search`, `read`, `write`, `review`, `supersede`, `retire`, offline `graph` export, `model-install`, and explicit maintenance: `delete`, `trash`, `restore`, `purge`, and `vacuum`. The runner recalls repository concepts automatically when memory is enabled, the request includes the `memory` tool, and effective permission for both `memory` and `memory_read` is `allow`; see [Automatic recall](./memory.md#automatic-recall). See [Workspace knowledge memory](./memory.md) for storage, format, permissions, search, and maintenance semantics.

## Built-in Git worktrees

The built-in `worktree` tool accepts `{ action: "list" }` or `{ action: "create", name }`. Names must match `^[a-z0-9][a-z0-9-]{0,62}$`. Listing returns each repository worktree's path, branch when known, and whether it contains the current Location. Creation uses the project-copy service and creates `<data>/worktrees/<repo-key>/<name>` on branch `<name>`; it does not switch the current Session Location. `repo-key` is `repo_` plus SHA-256 of the canonical Git common directory. Permission action `worktree` defaults to allow (ask for the read-only BTW advisor), and creation also uses the Session `file_mutation` guardrail. The tool has no remove action; deletion remains a human action in Manage workspaces.

The built-in `lsp` tool answers symbol-aware questions through language servers: `definition`, `declaration`, `implementation`, `type_definition`, `references`, `hover`, `document_symbols`, `workspace_symbols`, `incoming_calls`, `outgoing_calls`, `diagnostics`, `rename`, `code_actions`, `status` and `restart`. Servers come from the built-in catalog plus the `lsp` configuration key. See [Language servers](./runtime.md#language-servers) and [LSP settings](./configuration.md#formatter-lsp-attachment-and-output-settings).

## Built-in task completion signal

The provider-visible `task_complete` tool records an explicit local completion signal after the agent verifies its work. It has no input, remote configuration, HTTP request, or external permission; its successful durable tool call can trigger the TUI completion alert after root settlement if no child task or root-owned background shell remains active. Do not call it for idle, partial results, or routine progress.

Terminal preferences are global in `cli.json`; there is no project terminal configuration file.

## Discovery boundaries and priority

YCoding discovers:

- in every directory from the Location directory up to the filesystem root, `ycoding.json`, `ycoding.jsonc`, and the `.ycoding`, `.claude` and `.agents` directories;
- the global YCoding config directory and its `.ycoding` subdirectory;
- global `~/.claude` and `~/.agents` directories when present, unless `capabilities.home_roots` is `false`.

[Capability toggles](./configuration.md#capability-toggles) narrow what discovery exposes: `capabilities.home_roots: false` omits `~/.claude` and `~/.agents` (including when the project lies below the home directory), and `capabilities.skills`, `tools`, `mcp`, `plugins`, and `instructions` filter the discovered resources by ID, name, or path.

Runtime config document order is documented in [`configuration.md`](./configuration.md#runtime-configuration-discovery-and-precedence).

Ancestor discovery skips a `.ycoding` directory containing global runtime roots. When a global `.claude` or `.agents` directory is also an ancestor, discovery includes it only once in its global position.

Discovery assembles one ordered entry list: global `~/.claude` and ancestor `.claude` directories, then the same for `.agents`, then the global config directory (its `ycoding.json(c)` followed by the directory itself) and its `.ycoding` subdirectory, then ancestor `ycoding.json(c)` files from the broadest to the nearest, then ancestor `.ycoding` directories from the broadest to the nearest. A later entry overrides or extends an earlier one with the same ID. Markdown agents and commands therefore apply after every `ycoding.json(c)` document, and a nearer `.ycoding` directory applies after a broader one.

Resource-specific rules:

| Resource   | Discovery                                                                                                                                                  |
| ---------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Agents     | Recursive `agent/**/*.md` and `agents/**/*.md` inside the global config directory, its `.ycoding` subdirectory and every `.ycoding` directory; for a Git Location also `<global config>/repos/<repo_id>/agents/**/*.md`. |
| Commands   | Recursive `command/**/*.md` and `commands/**/*.md` inside the global config directory, its `.ycoding` subdirectory and every `.ycoding` directory.         |
| Skills     | `<directory>/SKILL.md` under each skill source; the first `SKILL.md` in a directory ends descent.                                                          |
| Guardrails | Direct children only: `guardrails/*.md` inside the global config directory, its `.ycoding` subdirectory and every `.ycoding` directory.                    |

A resource file must parse and validate successfully. An invalid agent, command or skill file is skipped and reported as a discovery diagnostic with reason `invalid-frontmatter`; an invalid guardrail file stays in its layer and fails closed (see [Guardrail custom-file location](#guardrail-custom-file-location)). A file that is empty is skipped without a diagnostic. Frontmatter is YAML by default; `---json` selects JSON, and a `js`, `javascript`, `ts` or `typescript` frontmatter language is rejected as executable frontmatter.

## Guardrail custom-file location

`guardrails/*.md` contains direct-child custom rule files under the global YCoding config directory, its `.ycoding` subdirectory and every discovered `.ycoding` directory. Only regular files with the `.md` extension are read; nested directories and symbolic links are skipped. Layers evaluate from the nearest `.ycoding` directory to broader ancestors, then the global `.ycoding` subdirectory, then the global directory. Within one layer, files load in lexical path order and rules sort by descending numeric priority, then by file order.

Each file is one YAML-frontmatter rule with an operator-facing Markdown explanation body. The fields are `id` (non-empty string), `enabled` (boolean, default `true`), `decision` (`allow`, `ask`, or `deny`), non-empty `actions` and `resources` pattern arrays, `reason` (non-empty string), and `priority` (integer, default `0`). Other frontmatter keys are ignored. A file with `enabled: false` is skipped. A file that cannot be parsed or fails validation does not load; while it exists, the layer answers every action other than `read`, `glob`, `grep`, `webfetch` and `websearch` with a review under rule ID `configuration.invalid`, unless a higher-priority custom `deny` in that layer matches first.

Evaluation order for one request: layers evaluate from nearest repository `.ycoding` directory outward to the global directory, selecting the first layer with a matching rule (or an enabled invalid file on mutation actions); within a layer, matching rules sort by descending priority then file order, and a matching `deny` wins over an invalid-file review. Actions matching no rule are allowed. See [`guardrails-and-provider-usage.md`](./guardrails-and-provider-usage.md#custom-guardrails) for reply and notification behavior.

## Custom-file contract index

The detailed sections below are authoritative. This index makes scope, recursion, ID derivation, body handling, and omitted-field behavior explicit in one place. `unset` means the field is optional; it does not imply a default that is not verified by a runtime consumer.

| Resource             | Global and repository paths                                                                                                                                   | Recursion / ID                                                                                                                               | Body and fields                                                                                                                                                                                      | Merge, defaults, and remarks                                                                                                                                                             |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Agents               | `<global config>/agent/**/*.md`, `<global config>/agents/**/*.md`; `.ycoding/agent/**/*.md`, `.ycoding/agents/**/*.md`                                        | Recursive. ID is the path below `agent` or `agents` without `.md`.                                                                           | Markdown body is `system`. Frontmatter: `model`, `request.headers`, `request.body`, `description`, `mode` (`subagent` \| `primary` \| `all`), `hidden`, `color`, `steps`, `disabled`, `permissions`. | Same ID updates the earlier or built-in definition; request objects merge and permission rules append. A new agent has mode `all`. Every frontmatter field is unset when omitted; the body is optional. |
| Commands             | `<global config>/command/**/*.md`, `<global config>/commands/**/*.md`; `.ycoding/command/**/*.md`, `.ycoding/commands/**/*.md`                                | Recursive. Name is the path below `command` or `commands` without `.md`.                                                                     | Markdown body is the `template`. Frontmatter: `description`, `agent`, `model`, `subtask`.                                                                                                            | A configured or Markdown command wins over an MCP prompt of the same name. Every frontmatter field is unset when omitted.                                                                |
| Skills               | `<global config>/skill` and `skills`; `<global config>/repos/<repo_id>/skills`; `.ycoding/skill` and `skills`; `.claude/skills`, `.agents/skills`; configured local/HTTP(S) sources | `<directory>/SKILL.md`. The ID is the directory name; root `*.md` and nested `SKILL.md` files are not skills.                                | Markdown is the skill content. Frontmatter: `name`, `description`, `license`, `compatibility`, `allowed-tools`, `metadata`; recognized metadata includes `display-name`, `slash`, `conflicts`, `instruction-conflicts` and the activation keys. | `name` and `description` are required and validated against the Agent Skills specification; a violating skill is skipped with a diagnostic. Compatibility roots contribute skills only. |
| Plugins              | Built-in plugin IDs; `extensions` entries in configuration                                                                                                     | A built-in ID is a dotted name such as `ycoding.tool.read`; an extension identity is chosen in its entry.                                    | No file format. `plugins` holds selectors; `extensions` holds `{ identity, executable, args, grants }`.                                                                                                | See [Plugins](#plugins). JavaScript and TypeScript plugin files are not loaded.                                                                                                          |
| Ambient instructions | `<global config>/AGENTS.md`; `AGENTS.md` in the Location directory and each ancestor up to the project root                                                  | Direct `AGENTS.md` file at each discovered level; no recursive filename glob. There is no derived instruction ID exposed as a resource name. | Whole file is instruction content, replaced by an omission notice when larger than the inline limit.                                                                                                | The global file comes first, then project files from the Location directory outward. Top-level JSON `instructions` is Schema-accepted but is not a discovery source.                      |
| Guardrails           | `<global config>/guardrails/*.md`; `.ycoding/guardrails/*.md` in each discovered directory                                                                    | Direct children only; one file is one rule and its `id` comes from frontmatter.                                                              | Body is operator-facing explanation. Frontmatter is `id`, `enabled`, `decision` (`allow` \| `ask` \| `deny`), `actions`, `resources`, `reason`, `priority`.                           | `enabled` defaults to `true`; `priority` defaults to `0`. Nearest layer first. See the dedicated guardrail document for reply/reuse behavior.                                           |

## Agents

Agents can be declared in JSON configuration or Markdown files.

### Markdown location and ID

Files are discovered recursively under `agent` or `agents`, in the directories listed in [Discovery boundaries and priority](#discovery-boundaries-and-priority). Symbolic links are followed; a directory cycle is not descended twice.

```text
.ycoding/agents/backend/reviewer.md
```

The agent ID is the relative path without the leading directory or `.md` suffix:

```text
backend/reviewer
```

### Markdown format

YAML frontmatter supplies agent fields. The Markdown body, trimmed, becomes the agent system prompt.

```markdown
---
description: Reviews backend changes for correctness and maintainability
mode: subagent
model: openrouter/anthropic/claude-sonnet-4
color: info
steps: 20
hidden: false
permissions:
  - action: read
    resource: "**"
    effect: allow
  - action: edit
    resource: "**"
    effect: deny
---

Review the current change against repository contracts.
Report concrete defects with file and symbol evidence.
Do not edit files.
```

Supported frontmatter fields:

| Field             | Type                         | Meaning                                    |
| ----------------- | ---------------------------- | ------------------------------------------ |
| `model`           | model selector               | Agent-specific model and optional variant. |
| `request.headers` | record                       | Provider request headers.                  |
| `request.body`    | JSON record                  | Provider request body overlay.             |
| `description`     | string                       | Picker and status description.             |
| `mode`            | `subagent`, `primary`, `all` | Availability and intended use.             |
| `hidden`          | boolean                      | Hide from normal selection.                |
| `color`           | semantic name or `#RRGGBB`   | TUI presentation color.                    |
| `steps`           | positive integer             | Agent step limit.                          |
| `disabled`        | boolean                      | Remove this agent definition.              |
| `permissions`     | permission rules             | Agent-specific permission additions.       |

Other frontmatter keys are ignored. A value of the wrong type causes the file to be skipped with an `invalid-frontmatter` diagnostic.

The body is stored as `system`. For every agent that is not one of the built-in utility helpers, a non-empty configured `system` is preceded by the shared `project.md` prompt.

`~` and `$HOME` at the start of an `external_directory`, `read` or `edit` permission resource expand to the home directory.

### Merge behavior

- Top-level `permissions` rules are appended to every agent.
- An agent with the same ID updates the existing built-in or earlier definition.
- `disabled: true` removes the agent.
- Request headers and body objects are merged key by key.
- Permission rules are appended in source order.
- A new agent starts with mode `all`, an allow rule for every action, and an `ask` rule for `external_directory`.
- A Markdown agent records its source file as an allowed agent location.

`default_agent` is configured in JSON, not Markdown frontmatter.

### Primary versus subagent

- `primary`: selectable as the foreground Session agent.
- `subagent`: intended for background child Sessions and not selectable as a primary agent.
- `all`: available in both contexts.

An omitted mode preserves a built-in mode or uses `all` for a new agent. A hidden agent, and the `btw` advisor, are never offered as a foreground selection.

The default agent is the configured `default_agent` when it is selectable, else `god`, else the first selectable agent. The maintained primary catalog includes `GSD`, `architech`, `god`, and `yangi`. Primaries answer read-only requests and orchestrate implementation through their own bounded subagents. `GSD` (Get shit done) emphasizes the critical path and early independent lanes; each primary retains its specialist decision and reporting style. Changed-work reports state the outcome and exact checks and leave the captured-path inventory to the native change summaries. See [Built-in agents](./runtime.md#built-in-agents) for roles and permission boundaries. Configure `{"default_agent": "GSD"}` in JSON to select it by default.

## Commands

Commands can be declared in JSON or Markdown files.

Native clients read `command.list` for the active Location. Remote clients request `catalog.get` with `commandsOnly: true` for a Session or advertised workspace. This projection contains names and descriptions, not templates. A result belongs to the requesting source and Location, not to a later selection. Clients pass a selected name and its argument text to `session.command`; only the runtime evaluates the template.

### Markdown location and name

```text
.ycoding/commands/release/verify.md
```

The slash-command name is:

```text
release/verify
```

When two Markdown files in one directory produce the same name (for example `command/x.md` and `commands/x.md`), the later file in path order replaces the earlier one.

### Markdown format

Frontmatter supplies command options. The body becomes the command template.

```markdown
---
description: Verify the release candidate
agent: reviewer
model: openrouter/anthropic/claude-sonnet-4
subtask: true
---

Inspect the current release diff.
Run the owning verification commands.
Report exact failures and evidence.

User arguments: $ARGUMENTS
```

Supported fields:

| Field         | Type           | Meaning                                                              |
| ------------- | -------------- | -------------------------------------------------------------------- |
| `description` | string         | Command picker description.                                          |
| `agent`       | string         | Agent the Session switches to when the command runs.                 |
| `model`       | model selector | Model the Session switches to when the command runs.                 |
| `subtask`     | boolean        | Stored and listed with the command; command execution does not read it. |

The body, trimmed, supplies `template`.

A template expands in this order:

1. `$1`, `$2`, … take the whitespace-separated arguments typed after the command name; a quoted argument keeps its spaces, and the highest-numbered placeholder takes all remaining arguments.
2. `$ARGUMENTS` takes the complete argument text.
3. When the template contains neither form and arguments were typed, the argument text is appended after a blank line.
4. Each ``!`command` `` segment is replaced by the combined output of `command`, run with the configured or preferred shell in the Session directory with no standard input. At most two segments run at once.

Treat shell interpolation as real shell execution: the command evaluator runs it directly rather than through the `shell` tool.

Running a command whose `agent` differs from the Session's agent switches the Session to that agent. The Session model switches to the command's `model`, else to the model of the command's `agent`, else to the model chosen for the input.

A built-in `init` command (guided `AGENTS.md` setup) and `review` command (review uncommitted changes, a commit, a branch or a pull request) are registered unless the `ycoding.command` plugin is disabled. A configured or Markdown command with the same name replaces their template and description.

MCP prompts are also runnable as commands named `<server>:<prompt>`, with characters outside letters, digits, `_` and `-` replaced by `_`. Typed arguments fill the prompt's declared arguments by position. A configured or Markdown command with the same name takes priority over an MCP prompt.

## Built-in role prompts

The `goal` tool lets every Session, including a subagent, set, update, stop and clear its own Goal; its schema states the rules ([Goals](./runtime.md#autonomy)). Bound Sessions discover `session_control` through `ycoding.tool.session-control`; standalone Sessions retain their four-tool set. Neither `goal` nor `session_control` is an external Session tool. Project controllers discover `status` through the scoped `project` tool, not a general Session selector.

Edit the shipped [role definitions](../apps/core/src/resources/agent/agents/) and [shared prompts](../apps/core/src/resources/agent/prompts/) in `apps/core`. The [base and model-family prompts](../apps/core/src/session/system_prompt/) belong to the Session generator. These are the source files; do not mirror them at the repository root. The `agents/` and `prompts/` paths below are editable runtime configuration, not additional source directories.

The built-in agent catalog reads role definitions from `agents/<id>.md` and shared templates from `prompts/*.md`. Each canonical file is resolved first in the global config root and then in `<global config>/repos/<repo_id>/` for bound Git Locations. A seeded definition has `builtin_role: true`, which keeps the built-in composition. An unmarked agent file still uses normal agent configuration precedence. For built-in definitions, the optional `id` matches the filename stem and `description` is nonempty. The definition can also set `mode`, `hidden`, `color` and request settings. The runtime injects the Markdown body.

When copying a configured prompt back into the bundled assets, copy its Markdown body. Keep the bundled role metadata, including mode, color and request settings. Seeding supplies `id` and `builtin_role` for roles; these fields are not part of the prompt text. Command sources live in `apps/core/src/resources/command/commands/`, where `dev/analyze.md` becomes `commands/dev:analyze.md` in the config folder.

Primary agents assemble `project.md`, their role body, `notice.md` and `main.md`. Subagents assemble `project.md`, their role body and `child.md`. Standalone Sessions use `standalone.md` after the role's opening sentence. BTW and the built-in helpers read their own role definitions by ID. An explicit agent system prompt takes precedence over `prompts/base.md` or the model-family prompt. The initial `AGENTS.md` snapshot follows the selected system prompt.

Bound main and subagent prompts require a separate `scratchpad.md` for each Session under the YCoding tasks directory. The agent updates it as facts, agreements, blockers, checks and todos change, and reopens the same file on resume. Standalone Sessions keep these notes in context because they lack filesystem tools.

The shared execution prompt directs agents to choose reversible defaults from evidence, inspect failed attempts before trying a different approach, and compare the result with the original request. The [individual personas](runtime.md#built-in-agents) specify how each agent chooses a next step and what evidence it returns. A blocked tool or child task does not transfer debugging to the requester. Approval and secure input still use their native channels.

Startup writes only missing mandatory files from the assets bundled in the native runtime: the shared prompts, `prompts/base.md` and the role definitions. It writes the bundled commands on the first setup only and never changes, moves or archives an existing file. [`ycoding config update`](./configuration.md#update-shipped-prompts-agents-and-commands) is the only way shipped texts replace the ones in the config folder. Shared workflow scaffolding such as `main.md` stays in `prompts/`. A file named `goal.md` used by the hidden Goal agent belongs to that agent.

`prompts/base.md` is the shared fallback. When an agent lacks its own system prompt, the resolved model ID or catalog family selects the model-family template. A model ID or family containing `gpt`, `o1` or `o3` uses `gpt.md`, or `codex.md` when it also contains `codex`; `gemini-` uses `gemini.md`; `claude` uses `anthropic.md`; `kimi` and `trinity` use `kimi.md` and `trinity.md`. A gateway can use the same template as a direct route. Disabling the matching `ycoding.system-prompt.*` built-in plugin removes its family from selection. Template selection has no effect on provider enablement or transport. The separate official Antigravity CLI advisory path does not use these model-family templates.

Without a `prompts/<family>.md` override, the bundled template is used from the program and no file is written. Startup works offline and needs no provider credentials to prepare shared resources.

`guardrails/*.md` files are declarative native policy; see [Guardrail custom-file location](#guardrail-custom-file-location). Generated harness guardrail guidance does not edit or authorize these policy files.

## Skills

For Git Locations, the runtime also discovers skills in `<global config>/repos/<repo_id>/skills/` and agents in the matching `agents/` directory. The repository skill directory is added after every other skill source, so it overrides a same-ID skill from any of them. The repository agent directory is applied before every other agent definition, so any other definition with the same ID updates it. The skill's location identifies its winning source, and the catalog applies configured skill capabilities.

Skills are reusable instruction bundles. [MCP-served skills](#loading-an-mcp-skill) have a server and entry URI, separate from the local and HTTP(S) source order below.

### Sources

YCoding builds the skill source list in this order, and a later source replaces an earlier skill with the same ID:

1. the five built-in skills (`ycoding`, `chatgpt-connectors`, `browser-use`, `computer-use`, `report`), present unless the `ycoding.skill` plugin is disabled;
2. `~/.claude/skills`, then `.claude/skills` in each ancestor directory from the Location directory outward;
3. `~/.agents/skills`, then `.agents/skills` in each ancestor directory from the Location directory outward;
4. `<global config>/skill` and `<global config>/skills`, then `skill` and `skills` in each `.ycoding` directory from the broadest to the nearest;
5. each local path or HTTP(S) URL in the runtime `skills` array, in document order;
6. `<global config>/repos/<repo_id>/skills` for a Git Location.

`.claude` and `.agents` are compatibility skill roots only. They do not define YCoding agents or commands.

A `skills` entry that is a path resolves relative to the Location directory, or from the home directory when it begins with `~/`. An HTTP(S) entry names a base URL whose `index.json` is `{ "skills": [{ "name", "version"?, "files": [...] }] }`; each listed skill must include `SKILL.md`, and every file is fetched from the same origin into `<cache>/skills/<digest of the URL>/<name>/`. A failed index fetch is a discovery diagnostic and the source contributes no skills. Pulled directories are memoized for the Location's lifetime.

Skill listings re-read and parse the current Markdown bytes without adding full documents to a process-wide parser cache. A malformed frontmatter block remains invalid on repeated reads.

`capabilities.skills` filters skills by ID after discovery from every source above, MCP-served skills, and the built-in skills; a filtered skill is absent from the catalog and cannot be loaded by explicit ID. `capabilities.skills.enabled: false` also hides the `skill` tool.

A skill is in scope for a Session when its file lies under the Session's project directory or under `~/.agents/skills`, `~/.claude/skills` or `<global config>/skills`; automatic selection and recall consider only in-scope skills.

Web and Desktop Management views present read-only skill metadata (`id`, `source`, `scope`, `slash`, `autoinvoke`, `description`, and reported conflicts) without exposing filesystem paths or raw skill bodies remotely. Per-Session activation state comes from `session.skills`, distinguishing `Active`, `Inactive`, `Available` (not active in the current Session), and `Conflict`. When `session.skills` is unavailable or fails, clients report `Unavailable` and omit fabricated zero counts instead of defaulting to `0`. Web offers **Activate in Session** only for an inactive skill on an open connected Session.

### Supported layouts

A skill is a directory that contains a `SKILL.md` file:

```text
skills/
└── incident-response/
    └── SKILL.md
```

The skill ID is the directory name and must equal the frontmatter `name` after Unicode NFKC normalization. Discovery stops at the first `SKILL.md` in a directory, so a `SKILL.md` nested under `references/` or `assets/` is supporting content, not a second skill. Root-level `*.md` files are not skills.

A skill that violates the Agent Skills specification is skipped and reported as a discovery diagnostic: a `name` that is empty, longer than 64 characters, not lowercase, starting or ending with a hyphen, containing consecutive hyphens, containing characters other than letters, digits and hyphens, or differing from the directory name; a missing or blank `description` (at most 1024 characters); a `compatibility` that is empty or over 500 characters; or non-string `license`, `allowed-tools` and `compatibility` values. `metadata` must be a mapping.

### Skill format

```markdown
---
name: incident-response
description: Diagnose production incidents with evidence-first triage. Use when an alert fires or a deploy misbehaves.
metadata:
  display-name: Incident Response
  slash: "true"
  conflicts: destructive-recovery
  instruction-conflicts: emergency-readonly
---

# Incident Response

Establish impact, timeline, and current state before proposing changes.
Collect logs and runtime evidence at each component boundary.
```

Frontmatter fields:

| Field           | Type   | Meaning                                       |
| --------------- | ------ | --------------------------------------------- |
| `name`          | string | Skill ID; equals the directory name.          |
| `description`   | string | What the skill does and when to use it.       |
| `license`       | string | Optional license name or reference.           |
| `compatibility` | string | Optional environment requirements.            |
| `allowed-tools` | string | Optional pre-approved tools.                  |
| `metadata`      | object | String-valued keys, listed below.             |

Metadata keys:

- `display-name`: name shown in pickers; defaults to `name`;
- `slash`: `"true"` or `"false"` (a YAML boolean is also accepted); exposes the skill as slash-invokable;
- `conflicts`: comma-separated conflicting skill IDs;
- `instruction-conflicts`: comma-separated conflicting instruction IDs;
- `purpose`: one sentence on what the skill achieves;
- `applicability`: when the skill applies and when it does not;
- `triggers`: comma-separated situations or phrases that should bring the skill to mind;
- `capabilities`: comma-separated names of what the skill can do;
- `prerequisites`: tools, access or state the skill needs;
- `related`: comma-separated IDs of related skills and memory concepts;
- `tags`: comma-separated lowercase labels;
- `activation`, `version`, `keywords`, `events`, `commands` and `paths`: cue-based selection, described below.

Each descriptive key (`purpose`, `applicability`, `triggers`, `capabilities`, `prerequisites`, `related`) is a nonempty string of at most 1024 characters. A skill with a non-string, blank or longer value is skipped with a discovery diagnostic. Descriptive keys never trigger activation by themselves.

Discovery builds one retrieval document for every permitted skill, whichever source supplied it, so Cue and Recall find skills without a separate registration step. The document keeps the frontmatter `description` as its description and indexes `triggers` with `keywords`, `capabilities` with the skill ID as identifiers, and `related` as relationships. `purpose`, `applicability` and `prerequisites` lead the indexed body. Each document records the source path, a content hash and a revision.

A skill that does not set `slash` is not slash-invokable.

A `metadata.activation` of any value other than `auto` makes the skill manual: it loads only through an explicit request. An explicit request for a denied or missing skill does not select a similarly named skill.

Set `activation: auto` inside `metadata` to opt into cue-based selection. The `events`, `commands`, `paths`, `keywords` and `tags` values are comma-separated strings, not YAML arrays. For example, `commands: "cargo check"` matches the admitted argv `cargo check --workspace`, but not `cargo checker` or a prompt quoting that command. `paths: "rust/**/*.rs"` matches a selected path inside the workspace. An exact tag match can select an eligible skill; implicit relevance also uses BM25 over skill names, IDs, descriptions, tags and keywords, with a minimum score and ID ordering for ties. Deterministic cues take precedence. Weak or unrelated prompts can select no skill. Tags do not grant permission or change a skill's activation mode.

`activation: auto` is valid only when `version`, if present, is a nonblank string; every cue value is a comma-separated list without empty items; no `events` item contains whitespace; and every `paths` item is workspace-relative. Otherwise the skill loads but stays manual.

An event rule can match `session.input.promoted`, `command.invoked`, `path.selected`, `session.compacted`, `session.recovered` or `memory.changed`. These refer to runtime transitions, not words in a prompt. Successful compaction and managed-task resumption can select a skill for the next request even without new input. `memory.changed` is recorded for the calling Session when a `memory` tool write, supersede, retire, delete or restore commits a content change; an unchanged rewrite records nothing, and the cue selects a skill once for the next request that follows. Selection still checks the current source and permissions and does not run the procedure.

A malformed `conflicts` or `instruction-conflicts` value (not a string, or a list with an empty item) causes that skill file to be skipped.

Invoke a registered skill with `$skill-id` at the start of a prompt or after whitespace, followed by whitespace, one of `! " ' ( ) , . : ; ? ` ]`, or the end of the prompt. The runtime records the request and loads its instructions before model execution on every prompt-entry surface; this explicit invocation is independent of `metadata.activation`. Existing active skills are not loaded twice. Unknown dollar tokens remain text. If an explicitly recorded skill becomes unavailable or permission-denied before execution, the input stays pending and the runtime reports the failure rather than asking the model to decide whether to load it.

### Where knowledge lives

| Question | Where it lives | Owning page |
| --- | --- | --- |
| What happened in one Session | Session history: messages, durable events and provider-request records | [Runtime](./runtime.md) |
| What was learned | OKF memory: durable, verified facts, decisions and their sources | [Memory](./memory.md) |
| What belongs in this request | Cue & Recall, which selects concepts and skills and records a receipt | [Cue & Recall](./cue-retrieval.md) |
| What to do differently next time | Harness², which saves lessons from observed failures and offers them again | [Harness²](./harness.md) |
| How to do a kind of task | Skills: when the procedure applies and what it needs | This page |
| What the runtime does | Harness configuration: permissions, agents, commands, hooks and provider settings | [Configuration](./configuration.md) |

Provider prompt caching and compaction checkpoints are Session mechanics, not stores of knowledge. [What memory is not](./memory.md#what-memory-is-not) separates them from memory.

A skill links to knowledge with `related` instead of copying it, and a memory concept links to the skill that uses it. Do not store a procedure in memory, an event log in a skill, or a setting in either.

### Loading and reload

Directory skill files are read whenever the skill list is requested. This avoids stale skill content in ecosystem roots.

Once a local skill activates, supporting reads use the directory retained by that durable activation, not another source currently selected for the same catalog ID. `skill({ id, resource })` reads one requested file relative to that loaded directory or accepts an absolute path lexically inside it. Both lexical and realpath containment and the normal external_directory/read authorization remain required. A missing file or unusable activation directory fails without searching another source. Instruction text cannot supply directory provenance. A symlinked base is resolved and its canonical target authorized for each read; local content is not frozen at activation. Compaction, agent switches and conflict deactivation end access through that activation. Catalog listing and sampled file names do not eagerly inject supporting file contents.

Skill availability is filtered through the selected agent's `skill` permission rules.

Local `skill.list` reports each skill's optional `source` (`builtin`, `project`, `global`, `directory`, or `url`), optional `scope` (`project` or `global` under the same project and `~/.agents/skills`, `~/.claude/skills`, `<global config>/skills` eligibility roots above, without widening automatic selection or recall), and `autoinvoke`. Remote `catalog.get` projects the same optional `source`, `scope`, and `autoinvoke` metadata without exposing `location`, `content`, or raw URLs. Per-Session activation state (active, inactive, and conflicts) continues to be read from `session.skills`.

## Plugins

Plugins are native. The runtime has no loader for JavaScript or TypeScript plugin files or npm plugin packages: nothing reads `plugin/` or `plugins/` directories, a `plugins` entry that names a file or package loads nothing, and the Effect and Promise plugin SDK modules have no runtime in this workspace. The `plugins` configuration key selects built-in plugins; third-party behavior comes from process extensions and MCP servers.

Four kinds of plugin exist:

- Built-in plugins. Each has an ID such as `ycoding.tool.read`, `ycoding.skill`, `ycoding.command`, `ycoding.variant`, `ycoding.system-prompt.openai` or `ycoding.provider.dynamic`. Local `plugin.list` and remote `catalog.get` (`plugins.items`) return read-only entries `{ id, kind?, tools? }` (`kind`: `builtin` or `extension`; `tools` wire list as `items`) for active plugins in the Location, preferring logical `declared_id()` for active extensions and including live dynamically registered or removed extension tools once reported. Absent plugin metadata (`kind` or `tools`) stays omitted rather than being fabricated as zero tools. Both surfaces emit sanitized logical plugin IDs and logical tool names only (bounded to at most 200 plugins and 256 tools per plugin) and never expose filesystem paths, commands, URLs, or secrets. In the TUI, `/plugins` and the Status dialog's `Plugins` row open a read-only, config-only inventory of loaded plugins and supplied tools (distinguishing unreported tool metadata from `0 tools`). Only some IDs can be disabled: the `ycoding.tool.*` plugins except `ycoding.tool.conversation-compact`, `ycoding.command`, `ycoding.skill`, `ycoding.variant`, `ycoding.provider.dynamic` and the `ycoding.system-prompt.*` plugins. Removing any other built-in ID leaves it active and adds a `$.plugins` diagnostic.
- Process extensions, declared under the `extensions` configuration key.
- Plugins attached by a parent process that launched the runtime with `--plugin-parent-fd` and `--plugin-parent-cleanup-fd`. Their IDs come from the parent's manifest and obey the `plugins` selectors and `capabilities.plugins`.
- Rust plugins: a self-contained executable that `ycoding-runtime harness plugin-init <identity> <binary>` runs once inside a sandbox. This works on Linux only and requires an enabled Harness² and an approval recorded for the identity and binary hash in `harness/approvals.json` under the state directory. A Rust plugin has no tools, hooks or configuration in the current runtime, and nothing registers Rust plugin tools in a Session.

### Process extensions

A process extension is a separate executable that the runtime launches when a Location starts and talks to over the framed protocol in `protocol/ycoding/extension/v6/extension.proto` (revision 6). Configure each one under `extensions`:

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
        {
          "family": "hooks",
          "scopes": ["tool.execute.before"],
          "action": "extension.family",
          "resources": ["company"],
        },
      ],
    },
  ],
}
```

An entry accepts exactly `identity`, `executable`, `args` and `grants`. `identity` is at most 128 characters of letters, digits, `_`, `.` and `-`. `executable` is an absolute path to an existing regular file with an execute bit. `args` holds at most 64 strings of at most 4096 bytes each. `grants` is required, has at most 64 entries and must not be empty. A later entry with the same `identity` replaces the earlier one. The extension runs with the Location directory as its working directory.

Executables ending in `.rs`, `.js`, `.ts`, `.mjs` or `.cjs`, and executables named `node`, `bun`, `npm` or `npx`, are rejected. The singular `plugin`, top-level `npm` and singular `provider` keys, and provider `npm`, `package` or `plugin` declarations that do not name a native package, are rejected.

A grant names a capability family and the host-side permission it runs under:

| Family          | Grant fields                                  | Valid scopes                                                                                   |
| --------------- | --------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| `tools`         | `namespace`, `tools`, `action`, `resources`   | Tool names; each registers as `<namespace>_<tool>` with `.` in the namespace replaced by `_`.  |
| `hooks`         | `scopes`, `action`, `resources`               | `session.context`, `tool.execute.before`, `tool.execute.after`.                                |
| `transforms`    | `scopes`, `action`, `resources`               | `agents`, `commands`, `references`, `skills`, `catalog`, `tools`.                              |
| `registrations` | `scopes`, `action`, `resources`               | `agents`, `commands`, `skills`, `catalog`.                                                     |
| `events`        | `scopes`, `action`, `resources`               | `*` or an event name from the event manifest, except names beginning `credential` or `auth`.   |
| `mcp`           | `scopes`, `action`, `resources`               | MCP server names; see [Plugin MCP domain](../specs/plugin-mcp.md).                             |
| `auth`          | `scopes`, `action`, `resources`               | Any non-empty scope name.                                                                      |
| `session`       | `scopes`, `action`, `resources`               | `create`, `get`, `prompt`, `generate`, `command`, `synthetic`, `interrupt`.                    |
| `providers`     | `scopes`, `action`, `resources`               | `aisdk:<package>` names.                                                                       |

Session context hooks receive the selected catalog model plus the resolved executable `routeID`. The route identity can differ for the same catalog reference after credential-aware provider resolution, so route-specific context behavior must use `routeID`. A Session context hook cannot reorder, rewrite, duplicate or drop a host message, including one without an ID. Host messages keep their origin, role, content, metadata and position. A trusted hook can append new context, not claim an existing identity or supply native provider state. An invalid transformation is rejected.

A failed hook invocation emits a Session-scoped warning and appends a model-visible notice that its changes may be incomplete. Remaining hooks still run. A notice already sent stays in its original position in eligible Session history; it is not a new user input or an approval.

Extension launch happens before any Session exists, so no approval can be requested. Configured permission rules that match a launch or grant apply first: a `deny` rule fails the extension with a permission error and an `ask` rule fails it as unable to obtain approval. When no rule matches, configuration trust admits it. An extension that fails to start is recorded as an extension diagnostic and the remaining extensions still start. A call that exceeds its deadline is not rolled back, and a call with an unknown outcome is never replayed automatically.

`capabilities.plugins` filters attached and Rust plugin identities, not `extensions` entries.

### Native TUI frontend manifests

The native TUI can display opted-in frontend packages from the local managed or standalone backend. Put npm package specs in `frontendManifests` in the user's `cli.json`, for example:

```json
{ "frontendManifests": ["@example/status-panel@1.0.0"] }
```

The TUI reads at most eight distinct non-empty specs of at most 2048 bytes, resolves them one at a time through the `frontendPackage.resolve` operation, and applies the backend's frontend package authorization and verified installation. The package entrypoint is its `./tui` export. The TUI accepts the entrypoint only when it has a `.json` extension, lies in the local package cache at `<cache>/ycoding/packages`, is at most 32 KiB, and matches the SHA-256 in the verified receipt. Its version 1 format is:

```json
{
  "version": 1,
  "id": "example.status",
  "routes": [{ "name": "status", "title": "Extension status", "lines": ["Ready"] }],
  "slots": [{ "name": "home.bottom", "lines": ["Example extension status"] }]
}
```

A manifest has at most 12 routes and 3 slots, each with at most 16 lines of at most 512 bytes. Choose a route in the Extensions category of the command palette and press Escape to return. The manifest can supply plain text to `app.bottom`, `home.bottom`, and `sidebar.content`. Native controls and pending reviews take precedence. The format has no callbacks, package code execution, or access to Session data. A package whose entrypoint is not a version 1 JSON manifest is not shown.

### Ordered enablement and removal

Runtime JSON configuration can add, configure, or remove plugin IDs:

```jsonc
{
  "plugins": [
    "ycoding.tool.read",
    "-ycoding.tool.webfetch",
    "-ycoding.system-prompt.*",
  ],
}
```

A string or `{ package, options }` entry re-adds the plugins whose ID it matches, and an entry starting with `-` removes them. A selector can be an exact ID, `*`, or a prefix ending in `.*`. Entries apply in document order across the configuration documents in discovery order, so a later entry wins. An entry that matches no built-in or attached plugin ID has no effect and loads nothing.

`capabilities.plugins` applies after these operations to attached plugins and Rust plugins: `enabled: false` loads none, and `allow`/`deny` match the plugin ID. Built-in `ycoding.*` plugins are unaffected.

Terminal-side selectors use global `cli.json`, separately from runtime plugin selection. The TUI evaluates `plugins` entries from the end of the list, so the last matching entry decides whether a built-in terminal feature is enabled; no match means enabled.

## Hooks

Hooks are an extension capability, not a standalone repository file format. A process extension registers them through a `hooks` grant: `session.context`, `tool.execute.before` and `tool.execute.after`. Registrations belong to the extension's generation and end when the extension stops or the Location reloads.

Do not create `.ycoding/hooks.json`, `.ycoding/hooks/`, or a top-level `hooks` config key; the runtime does not discover them, and an unknown top-level key is dropped with a `removed-keys` diagnostic.

## Tools

Built-in tools come from the built-in plugins named `ycoding.tool.*`: `patch`, `edit`, `glob`, `grep`, `question`, `read`, `shell`, `skill`, `subagent`, `subagent_control`, `subagent_report`, `todowrite`, `task_complete`, `memory`, `webfetch`, `websearch`, `write`, `goal`, `session_control`, `decision`, `browser`, `interaction`, `computer`, `lsp` and `worktree`. Disabling a plugin ID in `plugins` removes its tool. See [capability toggles](./configuration.md#capability-toggles) for the toggle that hides tools by name.

Only a runtime compiled with `subscription-media` registers [`image_gen` and `video_gen`](#subscription-media-tools). They do not need a repository plugin or separate media server.

YCoding does not auto-load `.ycoding/tool/*` or `.ycoding/tools/*`. Custom tools come from:

1. a process extension with a `tools` grant;
2. an MCP server under `mcp.servers`;
3. a built-in runtime tool.

Plugin and MCP lifecycles provide validation, permissions, cancellation, and cleanup that arbitrary source-file loading would bypass.

`capabilities.tools` allows or denies tools by registered name, including MCP tools named `<server>_<tool>`, through the same catalog filter that permission rules use. `capabilities.tools.enabled: false` also removes `execute`.

The built-in `decision` tool accepts `{ provider: "agent", request }` with JSON `state` and one to 32 named predicate, choice, multiselect, score, ranking or text questions. Permission action `decision` governs the call. See [Decisions](./configuration.md#decisions) and [agent input and TOON](../specs/decisions.md#decision-agent-inputs). The hidden `decision` agent has every workspace write and execution tool denied and is not selectable as a foreground agent. A judgment from the `decision` tool never grants permission, approval or completion.

Permissions, guardrails and answers are independent autonomy categories (`manual`, `approve_for_me`, `auto`); see [Autonomy](./runtime.md#autonomy) for `/defer`, `/approve-for-me`, `/sandbox`, and what each mode settles. A configured permission deny, a ceiling deny and a Project coordinator deny apply in every permission mode.

Native Dots task admission and typed decisions use private server-process Channels, not agent tools or Code Mode. See [Native Dots access](./runtime.md#native-dots-access).

The `execute` tool runs a program in the built-in Code Mode language, which supports common JavaScript data operations, functions, control flow, awaited tool calls and `search({ query })`. Modules, imports, classes, generators, timers, `fetch` and `eval` are unavailable. One program makes at most 1000 tool calls and returns at most 1 MiB. `execute` lists visible built-in and MCP tools, and a plugin tool registered with `codemode: false` also stays available as a direct definition. A catalog entry does not grant permission; calls use the same leaf permission and guardrail checks as direct calls. Downstream agent routes with a private `ycoding` MCP server, including Antigravity, speak MCP `2026-07-28` and publish the `ycoding-tools` MCP skill (`skill://ycoding-tools/SKILL.md`) so the connected ACP provider can discover the Session's exposed tools.

First discover the local read and search tools and an MCP issue lookup:

```js
return search({ query: "read grep files and MCP issue lookup" })
```

The following second program is illustrative: it applies only if search returns these exact paths and signatures, including an installed `tracker` server. Its issue fields depend on that server's result schema. Independent reads run in parallel; the subsequent lookup uses a filtered local result and returns only the needed fields.

```js
const [file, matches] = await Promise.all([
  tools.read({ path: "README.md" }),
  tools.grep({ pattern: "ISSUE-[0-9]+", path: "docs", limit: 10 }),
])
const keys = matches.flatMap((match) => match.text.match(/ISSUE-[0-9]+/g) ?? [])
if (keys.length === 0) return { matches: 0 }
const issue = await tools.tracker.lookup({ key: keys[0] })
return { readType: file.type, issue: { key: issue.key, status: issue.status } }
```

Use actual returned signatures and relevant matches. Await calls whose completion matters, and reduce returned data to the fields needed by the task.

Compaction is runtime-owned rather than a model tool; see [Runtime](./runtime.md).

The built-in `interaction` tool requests native approval for a specific Chrome tab or macOS window and uses fresh observation revisions and element IDs. It requires separate confirmation for irreversible actions. Browser control requires the paired Chrome extension; see [Session Interaction](./runtime.md#session-interaction). The browser and isolated-browser operations are separate from the model tool catalog.

### Subscription media tools

Both tools require a bound coding Session and `subscription-media`, enabled by default. Flow also requires an extension that implements the [Flow adapter](../specs/interaction.md#google-flow-adapter), which the bundled extension includes and advertises as `flowVersion: 1` only after the user grants the optional `downloads` permission and `chrome.downloads.{download,search,cancel}` are available. An eligible child Session can use its own attachments and jobs, not the parent's. In Code Mode, discover the tool with `return search({ query: "image_gen" })` or `return search({ query: "video_gen" })` and use the returned path. Direct and nested calls use the same [permissions](./configuration.md#media-permissions) and [subscription routes](./configuration.md#subscription-media). Starting a generation can consume included credits.

For a new image or video, supply a nonempty `prompt` of at most 16 KiB of UTF-8 after trimming. Pass only selected media. Each input has a `role` and one source: a permitted local `path` or an `attachmentURI` from this Session (`ycoding-attachment://sha256/` followed by 64 lowercase hex digits). A video `source` can instead name a completed `jobID`. Do not pass URLs, encoded bytes or credentials. An optional `savePath` copies the original bytes without converting or replacing a different file.

#### Image generation and editing

Direct `image_gen` arguments for one image:

```json
{
  "operation": "generate",
  "provider": "gpt_image",
  "prompt": "Create a cobalt paper crane app icon.",
  "background": "transparent"
}
```

`generate` takes zero to five ordered `references`, all with role `reference`. For `edit`, supply one `target` and up to four `reference` entries in the intended order. PNG, JPEG and WebP inputs are limited to 20 MiB each and 40 MiB in total. Core rejects images over 8,192 pixels on either side or 16,777,216 pixels in total. Only GPT Image accepts `background` (`transparent` or `opaque`); it requests opaque by default. Size, aspect ratio and style belong in the brief; they are not enforced fields.

An explicit `provider` wins. Otherwise an edit inherits the target's known provider, even for a local copy whose bytes match a generated image in this Session. With no known target provider, Core prefers the eligible subscription matching the Session (`openai` for GPT Image; `antigravity`, `agy` or `google` for Nano Banana), then the sole eligible route. If both remain possible, a single `question` asks which subscription to use. An unavailable explicit or inherited route fails. Select the provider explicitly to send an earlier image to a different provider.

Code Mode edit of a selected local file:

```js
return await tools.image_gen({
  operation: "edit",
  provider: "nano_banana",
  prompt: "Change the teapot to blue. Keep its shape and lighting.",
  references: [{ role: "target", path: "assets/teapot.jpg" }]
})
```

The [image result](../apps/core/src/tools/builtin/image_gen.tool.json) contains an `image` object with `uri`, `file`, `provider`, `operation`, `width`, `height` and `transparent`. Use `image.uri` as the next `attachmentURI`. An edit returns a new result without overwriting the target.

If generation succeeds but `export` is `failed`, call `image_gen` with only `operation: "save"`, one `target` in `references` with that `attachmentURI`, and a new `savePath`. Saving returns `export: "saved"` without another provider request. A timeout or disconnect after dispatch is not evidence that generation failed; do not repeat it automatically.

#### Video jobs

Direct `video_gen` arguments for one background job:

```json
{
  "operation": "generate",
  "route": "flow",
  "prompt": "A red paper sailboat moves across a quiet pond.",
  "duration": 6,
  "aspectRatio": "16:9",
  "savePath": "assets/sailboat.mp4"
}
```

| `operation` | Ordered `inputs` |
| --- | --- |
| `generate` | None. |
| `animate` | A `first` image, then an optional `last` image. |
| `reference` | One to three `reference` images, not boundary frames. |
| `edit`, `extend` | One `source` video first, then up to three `reference` images. For an earlier Flow clip, put `jobID` in the `source` entry, not at the top level. The original account, project and item must still match. |

`route` defaults to `auto`, which selects Flow. Explicit `acp` is unavailable. The [video schema](../apps/core/src/tools/builtin/video_gen.tool.json) accepts exactly one output (`outputs: 1`), `aspectRatio` of `16:9` (default) or `9:16`, and optional boolean `audio` (omit to keep the observed setting). The table gives local input limits, not a guarantee of account access or available Flow controls.

| `model` | Operations | `resolution` | Time in whole seconds |
| --- | --- | --- | --- |
| `omni_flash_1_2` (default) | All five | `720p` (default) or `360p` | `duration` 3–15, default 6. For `extend`, supply `extendBy` 3–10 instead of `duration`. |
| `veo_3_1_lite` | `generate`, `animate`, `reference` | `720p` | `duration` 4, 6 or 8, default 6. References require and default to 8. |

The first receipt identifies the job, not a playable clip. Keep `video.jobID`. A clip selected by `jobID` stays intact; the new job refers to it by `parentJobID`. In a later Code Mode call, replace this illustrative ID with the one returned in this Session:

```js
return await tools.video_gen({ operation: "status", jobID: "vid_0123456789abcdef0123456789abcdef" })
```

`status`, `cancel` and `resume` take only `operation` and `jobID`. `status` reads the saved revision, stage and settings without contacting Flow. `progress`, `estimatedCredits` and `confirmedCredits` appear only when known. `resume` never repeats Generate or reopens a `cancelled` or `completed` job.

| What happened | What to do with the existing job |
| --- | --- |
| Work is running | Use `cancel` to stop locally. `remoteMayContinue: true` means Flow may still use credits. Cancelling a finished job returns its receipt. |
| The browser grant is paused | Follow [Interaction takeover and Resume](./browser-extension.md#google-flow-video-jobs). Do not start another job. |
| Submission is `uncertain` and no item is known | Check Flow directly. A matching prompt or a recent tile cannot identify the result. YCoding will not click Generate again. |
| Tracking or downloading a known item was interrupted | Use `resume` to check the same item in the original account and project before downloading. Missing credit data does not rule out a match. |
| Local verification failed after a recorded transfer | Keep the exact downloaded file. `resume` checks that transfer without uploading or submitting again. |
| The job is `completed` but `export` is `failed` | Use `save` with the same `jobID` and a new `.mp4` `savePath`. The verified original is still available. |

Only `completed` jobs expose `video.original` and `video.poster`. The original MP4 can be up to 128 MiB; ordinary attachments still have a 20 MiB limit. For an extension, `video.duration` is the requested increase in seconds and `video.original.durationMs` is the verified total duration.

## Themes

The native TUI ships its themes built in. A theme is chosen by name, and the repository and global configuration directories supply no theme files. List and switch themes with `/themes` or the **Switch theme** command, or select one globally in `cli.json`:

```jsonc
{
  "theme": {
    "name": "github",
    "mode": "dark",
  },
}
```

`theme.name` is a built-in theme name; an unknown name selects the default theme `ycoding`. `theme.mode` is `dark`, `light` or `system`, and the palette's theme-mode and theme-lock commands write it. [`apps/tui/DESIGN.md`](../apps/tui/DESIGN.md) owns the theme roles.

## Instructions and AGENTS.md

YCoding automatically loads ambient `AGENTS.md` files from:

- `<global YCoding config>/AGENTS.md`;
- the Location directory and each ancestor directory up to the project root.

Files load in that order: the global file, then the project file nearest the Location directory, then broader ones. Each instruction source is rendered under `Instructions from: <path>`. A file larger than the inline limit is not truncated; its place is taken by a notice with the byte count, source path, SHA-256 and a request to load the relevant sections with the `read` tool. The ambient limit is 51,200 bytes. `instruction_max_bytes` (1 to 1,048,576) sets the limit for nested `AGENTS.md` files injected after a `read`.

After a successful `read` inside the Location, `AGENTS.md` files between the read target's directory and the Location directory (the Location directory's own file excluded) are injected once per Session as durable synthetic instructions. `capabilities.instructions.global: false` skips the global file; `capabilities.instructions.project: false` skips both project discovery and this nested injection; `capabilities.instructions.exclude` skips matching absolute paths in both.

The ambient instruction source reads the files again before each model step. The initial value becomes durable instruction state; later changes are observed at a subsequent step boundary and rendered as an instruction update ("These instructions replace all previously loaded ambient instructions."), and removing every file renders "Previously loaded instructions no longer apply." A file that cannot be read keeps the previous value.

The JSON `instructions` array is accepted by Schema but is not read by instruction discovery. Use `AGENTS.md`, skills, MCP instructions, or explicit session instruction injection.

## References

References are configured in JSON rather than separate files.

```jsonc
{
  "references": {
    "backend": "../backend",
    "platform": {
      "repository": "https://github.com/company/platform.git",
      "branch": "main",
      "description": "Shared platform code",
    },
  },
}
```

A reference alias is nonempty and contains no whitespace, `/`, backtick or comma; an invalid alias is skipped with an `invalid-alias` diagnostic. A string starting with `.`, `/` or `~`, or an object with `path`, is a local path; anything else is a Git repository. Local paths starting with `~/` resolve from the home directory and other relative paths from the directory of the containing config file (the Location directory for configuration without a file). Git sources are cloned into the YCoding-managed repository cache under the data directory. An unparsable repository is skipped with `invalid-repository`, an invalid branch with `invalid-branch`, and two aliases for one repository with different branches with `branch-conflict`. A later definition of an alias replaces an earlier one.

A Session lists a reference to the model when it has a `description`, is not `hidden: true`, one of `read`, `glob`, `grep` or `shell` is available to the agent, and neither `read` nor `external_directory` is denied for its path. The list is sorted by name and rendered as `<available_references>` with each reference's name, path and description; later changes are rendered as additions, removals or a replacement list.

## MCP resources and prompts

MCP servers are configured under `mcp.servers`, not as `.ycoding` source files.

An MCP server can contribute:

- tools;
- prompts, exposed through the command catalog;
- instructions;
- static resources;
- resource templates;
- skills.

See [MCP configuration](./configuration.md#mcp) for local and remote servers, protocol negotiation and authentication.

### Loading an MCP skill

The server must declare `resources` and `extensions["io.modelcontextprotocol/skills"]` in its capabilities. `skills/list` supplies metadata only: the `SKILL.md` URI, frontmatter and file manifest. Connecting and listing never fetch file contents. The model sees the permitted skill’s catalog ID, name, description and configured server name. The ID comes from the **configured server and URI**, not the server’s self-reported name or the skill name alone.

Pass the catalog `id` to the `skill` tool, or supply `server` and the full `uri` instead. Do not combine the two forms. Direct lookup uses `skills/get` and works even if `skills/list` omitted the entry. For example, with a server configured as `loopback`:

```json
{"server":"loopback","uri":"skill://support/issue-triage/SKILL.md"}
```

Both forms check the current entry and respect `capabilities.skills`. A fixed manifest must include `SKILL.md` and contain at most **512 files and 16 MiB total**, including that file. Each file needs a unique `uri` inside the skill directory, its raw byte `size` and a `digest` of `sha256:` followed by 64 lowercase hexadecimal digits. The frontmatter `name` must match the directory and the [skill name and description rules](#supported-layouts) apply. Invalid entries are omitted from listings and fail direct lookup. A `dynamic` manifest can be listed but not loaded.

Before `resources/read`, YCoding checks `skill` permission against the skill ID and the complete manifest for that server and URI. The response must contain exactly one matching part: text or a canonical base64 blob. YCoding checks the original byte count and SHA-256 digest without changing line endings or Unicode. `SKILL.md` must decode as UTF-8 and every parsed frontmatter field must match the entry.

The first successful load returns `skillID` and up to 10 supporting file names. The completed tool message retains the verified entry for the [active Session skill](./runtime.md#skills). To read a file, use the same address or pass the returned ID as `id` and add a relative `resource`:

```json
{"server":"loopback","uri":"skill://support/issue-triage/SKILL.md","resource":"references/routing.md"}
```

The read repeats the permission and byte checks against the **retained** manifest. Absolute paths, traversal, unlisted files and changed bytes fail. Reloading the same active manifest returns `alreadyActive`; a changed manifest requires a new permission check. Directory listing is optional (`directoryRead: true`) and never expands the manifest.

Reading a nested `SKILL.md` does not activate it. The tool neither installs files locally nor executes them. Digests verify bytes, not publisher trust; instructions and `allowed-tools` grant no authority.

## Reload behavior

The runtime watches the global config directory and every discovered `.ycoding`, `.claude` and `.agents` directory, plus configuration files outside those directories. A change to a watched file, other than under a `plugin` or `plugins` directory, triggers a rebuild of the Location after a 100 ms quiet period. A rebuild that fails keeps the current generation active and keeps watching.

Important limits:

- agent, command and skill discovery reads files at rebuild time; an `agents/` or `commands/` directory is recursive;
- skills use `SKILL.md` files at any depth below a source, stopping at the first one in a directory.

## Validation checklist

When adding a resource:

1. Put it in a supported directory and extension.
2. Use valid YAML frontmatter where required.
3. Keep the derived ID or command name unique.
4. Verify model selectors and agent IDs exist.
5. Apply explicit permissions for tools, external directories, and skills.
6. Restart only if the watcher reports a reload failure; normal edits are hot-reloaded.
7. Read `config.diagnostics` and run with `YCODING_PRINT_LOGS=1` if the resource does not appear.

## Unsupported patterns

The following are not resource contracts:

- JavaScript or TypeScript plugin files, npm plugin packages, and `plugin`, `npm` or `provider` configuration keys;
- `.ycoding/themes/*.json` theme files;
- project `.ycoding/tui.json`, global `tui.json` or `kv.json`;
- `.ycoding/tool/**` arbitrary tool loading;
- `.ycoding/hooks/**` or a top-level `hooks` configuration key;
- configuration namespaces belonging to other products.
