# Repository resources

YCoding discovers repository-owned resources from `.ycoding` directories while walking upward from the current working directory. Broader ancestor directories load before nearer directories, so nearer resource definitions override or extend earlier definitions according to their domain rules.

The same directory structure is supported globally under the YCoding configuration directory.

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
│   └── incident-response.md
├── skills/
│   └── backend-practices/
│       └── SKILL.md
├── plugin/
│   └── project.ts
├── plugins/
│   └── policy.js
├── guardrails/
│   └── production.md
└── themes/
    └── company-dark.json
```

The hidden primary `prediction` agent is an internal next-message helper with no tools. Its system prompt and model can be configured through `agents.prediction`; it resolves the explicit agent model before `efficiency.helper_models.prediction` and the Session/default model. Prediction runs only when requested with `/suggest [hint]`, whose dialog selects project and global memory scopes; each selected scope requires the calling selected agent's effective `memory_read` to be `allow` or `ask`. Snippets are sent only to the helper, never injected into Session prompts. See [prediction configuration](./configuration.md#next-message-prediction).

The hidden primary `prompt` agent is an internal prompt-drafting helper with no tools. Its system prompt and model can be configured through `agents.prompt`; it resolves the explicit agent model before `efficiency.helper_models.prompt` and the Session/default model. Prompt generation runs only when requested with `/prompt <intent>`. The dialog selects a mode (`start`, `steer`, `queue`, or `goal`) and project and global memory scopes; each selected scope requires the calling selected agent's effective `memory_read` to be `allow` or `ask`. The helper returns one draft for the composer. Nothing is admitted or sent. Snippets are sent only to the helper, never injected into Session prompts.

Supported project resource domains are:

- runtime configuration;
- agents;
- commands;
- skills;
- runtime plugins and hooks;
- terminal themes.
- custom guardrail rule files.

Maintained built-in agent Markdown frontmatter is the source for each built-in's description, mode, color, and request temperature. Visible primary and subagent built-ins use role-specific temperatures from 0.4 to 0.6. Their shared prompt requires current todo state and tool calls constructed from supplied schemas or discovered signatures rather than capability prose. Invalid-input results identify fields to correct only after the preceding call is known not to have mutated state; denial and unavailability are distinct, and uncertain mutations are never automatically replayed. Effective permissions remain runtime defaults and policies, not agent-file frontmatter. Configured Markdown agents continue to use the normal configuration merge.

Active coordination roles add the `ycoding/coordination-voice` instruction source for master Sessions. It specifies the owner's first-person instruction channel, assignment-based agent and reasoning selection, and a receipt reason for every dispatch. Exact agent IDs and model variants must be available in the target Location. Decision claims require recorded instructions or current delegation. Originating Session identity is audit metadata, not a sender persona. Native control settlement remains separate from message text.

Use `project create` with `directory` for a chosen folder, including a non-Git folder, a repository subfolder, or a folder that does not yet exist. Pass an absolute path, `~`, or `~/…`. Use `projectID` to place the root member at an existing repository Project's canonical directory; the global Project ID does not identify a folder. Use `name` and optional `repository` only for an explicitly requested managed worktree. Members use the instructions, skills, commands, and configuration at their own Location. Master and supervisor guidance delegates edits and checks to members, retains ownership until authorized release or transfer, and requires reconciliation before one bounded recovery attempt. Settled ownership is released without deleting Session or Project history. Native human gates, hard/custom approvals and requests marked `requireExplicitDecision` cannot be answered by prompt text or coordinator authority.

The scoped `project` tool exposes `list`, `inspect`, `send`, `answer`, `escalate`, `interrupt`, `assign`, `release`, `remove`, `attach`, `create` and `model`. The Master uses `attach` with `sessionID` and optional `ownerSessionID` to add an existing root Session at its recorded directory, Git or not, without moving, recreating or waking it; the Session keeps its own model, Location, history, permission ceiling and autonomy modes. A recorded directory outside the Master's Location needs the Master's `external_directory` approval, and deny rules and the Master's permission ceiling refuse it. The Master and recorded owner use `model` to read the member's saved selection and replace its complete reference with an exact `expectedModel` comparison, including profile and variant presence. This control is separate from `send.model`, which overrides only the input's execution. See [Project coordination](../specs/coordination.md) for creation receipts, ownership and native control contracts.

There is no generic `.ycoding/tool` loader. Custom tools must be provided by a plugin or MCP server.

The Dots executor provisions the `session-operator` skill and its CLI diagnostics reference in the advertised `ycoding-dots-skills` root and provisions the native plugin manifest, enabled `ycoding_app` stdio MCP server definition, and intercepted launcher marker in the advertised `ycoding-app-tools@ycoding` root. Those resources serve Dot roots and child threads; they are not added to YCoding's own skill discovery. Private Dots MCP discovery reads eligible tools from the explicit target Session's current registry, including its agent, capabilities, permissions, and Location-owned extensions. It does not install a second global tool catalog or infer a Location from cloud thread metadata. Extension revision 6 carries a typed assistant or external invocation source; extensions must not assume that every call has an assistant-message ID. Runner-only tools are excluded from standalone external discovery. See [Dot integration](./executor-bridge.md#dot-integration).

## Built-in workspace memory

The built-in `memory` tool stores explicit folder-scoped knowledge outside repository resource discovery. Configure it through the runtime `memory` object; it does not scan `.ycoding` for concepts or automatically load knowledge as instructions. Its actions are `status`, `list`, `search`, `read`, `write`, offline `graph` export, and explicit maintenance: `delete`, `trash`, `restore`, `purge`, and `vacuum`. See [Workspace knowledge memory](./memory.md) for storage, format, permissions, search, and maintenance semantics.

## Built-in Git worktrees

The built-in `worktree` tool accepts `{ action: "list" }` or `{ action: "create", name }`. Names must match `^[a-z0-9][a-z0-9-]{0,62}$`. Listing returns each repository worktree's path, branch when known, and whether it contains the current Location. Creation uses the project-copy service and creates `<data>/worktrees/<repo-key>/<name>` on branch `<name>`; it does not switch the current Session Location. `repo-key` is `repo_` plus SHA-256 of the canonical Git common directory. Permission action `worktree` defaults to allow (ask for the read-only BTW advisor), and creation also uses the Session `file_mutation` guardrail. The tool has no remove action; deletion remains a human action in Manage workspaces.

## Built-in task completion signal

The provider-visible `task_complete` tool records an explicit local completion signal after the agent verifies its work. It has no input, remote configuration, HTTP request, or external permission; its successful durable tool call can trigger the TUI completion alert after root settlement if no child task or root-owned background shell remains active. Do not call it for idle, partial results, or routine progress.

There is no supported project `.ycoding/tui.json`. Terminal preferences are global in `cli.json`.

## Discovery boundaries and priority

YCoding discovers:

- every ancestor `ycoding.json` and `ycoding.jsonc`;
- every ancestor `.ycoding` directory;
- every ancestor `.claude` and `.agents` directory for skill compatibility;
- the global YCoding config directory;
- global `~/.claude` and `~/.agents` skill directories when present, unless `capabilities.home_roots` is `false`.

[Capability toggles](./configuration.md#capability-toggles) narrow what discovery exposes: `capabilities.home_roots: false` omits `~/.claude` and `~/.agents` (including when the project lies below the home directory), and `capabilities.skills`, `tools`, `mcp`, `plugins`, and `instructions` filter the discovered resources by ID, name, or path.

Runtime config document order is documented in [`configuration.md`](./configuration.md#runtime-configuration-discovery-and-precedence).

Resource-specific rules:

| Resource   | Discovery                                                                                                                     |
| ---------- | ----------------------------------------------------------------------------------------------------------------------------- |
| Agents     | Recursive `agent/**/*.md` and `agents/**/*.md` inside YCoding config directories.                                             |
| Commands   | Recursive `command/**/*.md` and `commands/**/*.md` inside YCoding config directories.                                         |
| Skills     | `<directory>/SKILL.md` under each skill source; the first `SKILL.md` in a directory ends descent. |
| Plugins    | Direct children only: `plugin/*.{ts,js}` and `plugins/*.{ts,js}`.                                                             |
| Themes     | Direct `themes/*.json` files.                                                                                                 |
| Guardrails | Direct children only: `guardrails/*.md` under the global config directory and every discovered repository `Config.Directory`. |

A resource file must parse and validate successfully. Invalid files are skipped rather than partially loaded.

## Guardrail custom-file location

`guardrails/*.md` contains direct-child custom rule files under the global YCoding config directory and every discovered repository `Config.Directory`. Nested directories are not scanned. Repository source layers evaluate from the nearest directory to broader ancestors, followed by the global directory. Within one source layer, rules sort by descending numeric priority and then deterministic lexical file path and rule ID.

Each enabled file is one YAML-frontmatter rule with an operator-facing Markdown explanation body. The fields are `id` (non-empty string), `enabled` (boolean, default `true`), `decision` (`allow` \| `ask` \| `deny`), non-empty `actions` and `resources` pattern arrays, `reason` (non-empty string), and `priority` (integer, default `0`). The first matching custom source layer decides after any catastrophic standard deny and before standard review or allow behavior. Enabled invalid configuration fails mutation actions closed with review while preserving its source-layer position. See [`guardrails-and-provider-usage.md`](./guardrails-and-provider-usage.md#custom-guardrails) for reply and notification behavior.

## Custom-file contract index

The detailed sections below are authoritative. This index makes scope, recursion, ID derivation, body handling, and omitted-field behavior explicit in one place. `unset` means the field is optional; it does not imply a default that is not verified by a runtime consumer.

| Resource             | Global and repository paths                                                                                                                                   | Recursion / ID                                                                                                                               | Body and fields                                                                                                                                                                                      | Merge, defaults, and remarks                                                                                                                                                             |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Agents               | `<global config>/agent/**/*.md`, `<global config>/agents/**/*.md`; `.ycoding/agent/**/*.md`, `.ycoding/agents/**/*.md`                                        | Recursive. ID is the path below `agent` or `agents` without `.md`.                                                                           | Markdown body is `system`. Frontmatter: `model`, `request.headers`, `request.body`, `description`, `mode` (`subagent` \| `primary` \| `all`), `hidden`, `color`, `steps`, `disabled`, `permissions`. | Same ID updates the earlier or built-in definition; request objects merge and permission rules append. Every frontmatter field is unset when omitted; the body is optional.              |
| Commands             | `<global config>/command/**/*.md`, `<global config>/commands/**/*.md`; `.ycoding/command/**/*.md`, `.ycoding/commands/**/*.md`                                | Recursive. Name is the path below `command` or `commands` without `.md`.                                                                     | Markdown body is required `template`. Frontmatter: `description`, `agent`, `model`, `subtask`.                                                                                                       | Configured or Markdown command with the same name wins over an MCP prompt. Every frontmatter field is unset when omitted.                                                                |
| Skills               | `<global config>/skill` and `skills`; ancestor `.ycoding/skill` and `skills`; compatible `.claude/skills`, `.agents/skills`; configured local/HTTP(S) sources | `<directory>/SKILL.md`. The ID is the directory name; root `*.md` and nested `SKILL.md` files are not skills. | Markdown is the skill content. Frontmatter: `name`, `description`, `license`, `compatibility`, `allowed-tools`, `metadata`; recognized metadata includes `display-name`, `slash`, `conflicts`, `instruction-conflicts` and the activation keys. | `name` and `description` are required and validated against the Agent Skills specification; a violating skill is skipped with a diagnostic. Compatibility roots contribute skills only and are re-read on demand. |
| Plugins              | `<global config>/plugin/*.{ts,js}`, `<global config>/plugins/*.{ts,js}`; equivalent `.ycoding` paths                                                          | Direct children only; nested files are not auto-discovered. Plugin identity is supplied by its exported plugin definition.                   | TypeScript or JavaScript module; options come from JSON `{ package, options }`.                                                                                                                      | JSON directives run after auto-discovered files and can remove exact, `*`, or `<prefix>.*` IDs. There is no Markdown body or frontmatter format.                                         |
| Themes               | `<global config>/themes/*.json`; `.ycoding/themes/*.json`                                                                                                     | Direct children only. ID is filename without `.json`.                                                                                        | Theme JSON shape is owned by the `ThemeFile` schema in `packages/tui/src/theme/schema.ts`.                                                                                                           | Global, broad ancestor, then nearer project files load in order; later equal IDs replace earlier files.                                                                                  |
| Ambient instructions | `<global config>/AGENTS.md`; project-root-to-current-directory `AGENTS.md` files                                                                              | Direct `AGENTS.md` file at each discovered level; no recursive filename glob. There is no derived instruction ID exposed as a resource name. | Whole file is instruction content, truncated per `instruction_max_bytes`.                                                                                                                            | Broader context precedes narrower context. Top-level JSON `instructions` is Schema-accepted but is not a current discovery source.                                                       |
| Guardrails           | `<global config>/guardrails/*.md`; each discovered repository `Config.Directory` `/guardrails/*.md`                                                           | Direct children only; one file is one rule and its `id` comes from frontmatter.                                                              | Body is operator-facing explanation. Frontmatter is `id`, `enabled`, `decision` (`allow` \| `ask` \| `deny`), `actions`, `resources`, `reason`, `priority`.                                          | `enabled` defaults to `true`; `priority` defaults to `0`. Nearest repository layer, then broader repository, then global. See the dedicated guardrail document for reply/reuse behavior. |

## Agents

Agents can be declared in JSON configuration or Markdown files.

### Markdown location and ID

Markdown frontmatter is parsed per read without retaining full documents in a process-wide cache. Sanitized retries preserve the same parsing boundary, and malformed documents remain errors on repeated reads.

Files are discovered recursively under `agent` or `agents`.

```text
.ycoding/agents/backend/reviewer.md
```

The agent ID is the relative path without the leading directory or `.md` suffix:

```text
backend/reviewer
```

### Markdown format

YAML frontmatter supplies agent fields. The Markdown body becomes the agent system prompt.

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
| `disabled`        | boolean                      | Remove or disable this agent definition.   |
| `permissions`     | permission rules             | Agent-specific permission additions.       |

The body is stored as `system`.

### Merge behavior

- Global permission rules are applied to every agent.
- An agent with the same ID updates the existing built-in or earlier definition.
- `disabled: true` removes the agent.
- Request headers and body objects are merged.
- Permission rules are appended in source order.
- A Markdown agent records its source file as an allowed agent location.

`default_agent` is configured in JSON, not Markdown frontmatter.

### Primary versus subagent

- `primary`: selectable as the foreground Session agent.
- `subagent`: intended for background child Sessions and not selectable as a primary agent.
- `all`: available in both contexts.

An omitted mode preserves a built-in mode or uses the runtime default for a new agent.

The maintained primary catalog includes `GSD`, `architech`, `god`, and `yangi`; `god` is the default. Primaries answer read-only requests and orchestrate implementation through their own bounded subagents. `GSD` (Get shit done) emphasizes the critical path and early independent lanes; each primary retains its specialist decision and reporting style. Changed-work reports state the outcome and exact checks and leave the captured-path inventory to the native change summaries. See [Built-in agents](./runtime.md#built-in-agents) for roles and permission boundaries. Configure `{"default_agent": "GSD"}` in JSON to select it by default.

## Commands

Commands can be declared in JSON or Markdown files.

### Markdown location and name

```text
.ycoding/commands/release/verify.md
```

The slash-command name is:

```text
release/verify
```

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

| Field         | Type           | Meaning                               |
| ------------- | -------------- | ------------------------------------- |
| `description` | string         | Command picker description.           |
| `agent`       | string         | Agent selected for command execution. |
| `model`       | model selector | Model override.                       |
| `subtask`     | boolean        | Execute as a subtask where supported. |

The body is required because it supplies `template`.

Commands may use the runtime command-template features supported by `packages/core/src/command.ts`, including argument text and shell interpolation. Treat shell interpolation as real shell execution under the selected permission policy.

MCP prompts also appear as commands. A configured or Markdown command with the same name takes priority over an MCP prompt.

## Built-in role prompts

The native built-in agent catalog reads role definitions from `agents/<id>.md` and shared templates from `prompts/*.md`. Each canonical file is resolved first in the global config root and then in `<global config>/repos/<repo_id>/` for bound Git Locations. A seeded definition has `builtin_role: true`, which keeps the built-in composition. An unmarked agent file still uses normal agent configuration precedence. For built-in definitions, the optional `id` matches the filename stem and `description` is nonempty. The definition can also set `mode`, `hidden`, `color` and request settings. The runtime injects the Markdown body.

Primary agents assemble `project.md`, their role body, `notice.md` and `main.md`. Subagents assemble `project.md`, their role body and `child.md`. Standalone Sessions use `standalone.md` after the role’s opening sentence. BTW and the built-in helpers read their own role definitions by ID. An explicit agent system prompt takes precedence over `prompts/base.md` or the model-family prompt. The initial `AGENTS.md` snapshot follows the selected system prompt. The file lookup and instruction update paths are available with Harness² off.

Startup seeds absent global resources from assets bundled in the native runtime. The layout upgrade imports definitions from the former `agents/builtin/` tier first, or from recognized misplaced `prompts/<id>.md` files on earlier installations. Shared workflow scaffolding such as `main.md` stays in `prompts/`. A file named `goal.md` used by the hidden Goal agent belongs to that agent. The archive at `.legacy-prompts-v1/` retains the original contents and file metadata for recognized legacy prompts whose bodies match valid canonical replacements. Differing or uncertain legacy files and existing canonical customizations remain in place.

`prompts/base.md` is the shared fallback. When an agent lacks its own system prompt, the resolved model ID or catalog family selects the model-family template, subject to the built-in prompt plugin settings. GPT and the o-series use `gpt.md`, GPT Codex uses `codex.md`, Gemini uses `gemini.md`, Claude uses `anthropic.md`, and Kimi, Trinity and Muse Spark use `kimi.md`, `trinity.md` and `meta.md` respectively. A gateway can use the same template as a direct route. Template selection has no effect on provider enablement or transport. The separate official Antigravity CLI advisory path does not use these model-family templates.

A missing family template is materialized on first use from a matching legacy `.txt` file or from the bundled asset. Existing canonical overrides are read first. The upgrade archives existing family Markdown files only when they exactly match the previously generated defaults and have no unresolved legacy counterpart. Startup works offline and needs no provider credentials to prepare shared resources.

`guardrails/*.md` files are declarative native policy. Frontmatter supplies `id`, `enabled`, `decision`, `actions`, `resources`, `reason` and optional `priority`. The body is explanatory. The native evaluator applies the same rules with adaptation on or off. Generated harness guardrail guidance does not edit or authorize these policy files.

## Skills

For Git Locations, the native runtime discovers skills in `<global config>/repos/<repo_id>/skills/` and agents in the matching `agents/` directory. These layers sit between the shipped defaults and existing configured sources, including `<global config>/skills/` and `<global config>/agents/`. The skill's location identifies its winning source, and the catalog applies configured skill capabilities.

Skills are reusable instruction bundles discovered from local directories or configured HTTP(S) sources.

### Sources

YCoding adds skill sources from:

- `<global config>/skill`;
- `<global config>/skills`;
- every ancestor `.ycoding/skill`;
- every ancestor `.ycoding/skills`;
- `~/.claude/skills` and ancestor `.claude/skills`;
- `~/.agents/skills` and ancestor `.agents/skills`;
- each local path or HTTP(S) URL in the runtime `skills` array.

`.claude` and `.agents` are compatibility skill roots only. They do not define YCoding agents or commands.

Local skill listings re-read and parse the current Markdown bytes without adding full documents to a process-wide parser cache. Unquoted colons in frontmatter scalar values use the YAML block-scalar fallback; malformed frontmatter remains invalid on repeated reads.

`capabilities.skills` filters skills by ID after discovery from every source above, MCP-served skills, and the built-in `ycoding`, `chatgpt-connectors`, `browser-use`, `computer-use` and `report` skills; a filtered skill is absent from the catalog and cannot be loaded by explicit ID. `capabilities.skills.enabled: false` also hides the `skill` tool.

### Supported layouts

A skill is a directory that contains a `SKILL.md` file:

```text
skills/
└── incident-response/
    └── SKILL.md
```

The skill ID is the directory name and must equal the frontmatter `name`. Discovery stops at the first `SKILL.md` in a directory, so a `SKILL.md` nested under `references/` or `assets/` is supporting content, not a second skill. Root-level `*.md` files are not skills. The five built-in skills use the same packaged `SKILL.md` documents in the native and Bun catalogs. An embedded plugin source can still supply its body directly.

A skill that violates the Agent Skills specification is skipped and reported as a discovery diagnostic: a `name` that is not lowercase letters, digits and single hyphens (at most 64 characters) or differs from the directory name, a missing or empty `description` (at most 1024 characters), a `compatibility` over 500 characters, or non-string `license`, `allowed-tools` and `compatibility` values. `metadata` must be a mapping.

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
- `slash`: `"true"` or `"false"`; exposes the skill as slash-invokable;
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

Set `metadata.activation` to `manual` to require explicit selection. An explicit request for a denied or missing skill does not select a similarly named skill.

Use `activation: auto` inside `metadata` to opt into cue-based selection. The `events`, `commands`, `paths`, `keywords` and `tags` values are comma-separated strings, not YAML arrays. For example, `commands: "cargo check"` matches the admitted argv `cargo check --workspace`, but not `cargo checker` or a prompt quoting that command. `paths: "rust/**/*.rs"` matches a selected path inside the workspace. An exact tag match can select an eligible skill; implicit relevance also uses BM25 over skill names, IDs, descriptions, tags and keywords, with a minimum score and ID ordering for ties. Deterministic cues take precedence. Weak or unrelated prompts can select no skill. Tags do not grant permission or change a skill's activation mode.

An event rule can match `session.input.promoted`, `command.invoked`, `path.selected`, `session.compacted`, `session.recovered` or `memory.changed`. These refer to runtime transitions, not words in a prompt. Successful compaction and managed-task resumption can select a skill for the next request even without new input. `memory.changed` is recorded for the calling Session when a `memory` tool write, supersede, retire, delete or restore commits a content change; an unchanged rewrite records nothing, and the cue selects a skill once for the next request that follows. Selection still checks the current source and permissions and does not run the procedure.

A malformed `conflicts` or `instruction-conflicts` value causes that skill file to be skipped.

Invoke a registered local skill with `$skill-id` at the start of a prompt or after whitespace, followed by whitespace, supported punctuation, or the end of the prompt. The runtime records the request and loads its instructions before model execution on every prompt-entry surface; this explicit invocation is independent of `metadata.activation`. Existing active skills are not loaded twice. Unknown dollar tokens remain text. If an explicitly recorded skill becomes unavailable or permission-denied before execution, the input stays pending and the runtime reports the failure rather than asking the model to decide whether to load it.

### Where knowledge lives

- Memory holds durable, verified knowledge: facts, decisions and their sources.
- Skills hold procedures: how to do a kind of task, when it applies and what it needs.
- Session history holds events: what was asked, tried and decided in one Session.
- Harness configuration holds behavior: permissions, agents, commands, hooks and provider settings.

A skill links to knowledge with `related` instead of copying it, and a memory concept links to the skill that uses it. Do not store a procedure in memory, an event log in a skill, or a setting in either.

### Loading and reload

Directory skill files are read whenever the skill list is requested. This avoids stale skill content in ecosystem roots that are not watched.

Once a local skill activates, supporting reads use the directory retained by that durable activation, not another source currently selected for the same catalog ID. `skill({ id, resource })` reads one requested file relative to that loaded directory or accepts an absolute path lexically inside it. Both lexical and realpath containment and the normal external_directory/read authorization remain required. A missing file or unusable activation directory fails without searching another source. Instruction text cannot supply directory provenance. A symlinked base is resolved and its canonical target authorized for each read; local content is not frozen at activation. Compaction, agent switches and conflict deactivation end access through that activation. Catalog listing and sampled file names do not eagerly inject supporting file contents.

HTTP(S) sources are pulled and their resolved directories are memoized for the current Location lifetime.

Skill availability is filtered through the selected agent's `skill` permission rules.

## Plugins

The [meeting runtime](./meeting-intelligence.md) has separate runtime and TUI entrypoints. Native `/meeting` commands register through the TUI keymap and `/meeting start` prints the authenticated live page address for page-owned capture; the read-only `meeting_history` tool uses the runtime tool transform.

Trusted Effect/Promise plugins have `context.mcp.servers()`, `tools()`, `readResource({server, uri})`, and `callTool({server, name, args?})`. These reuse the current Location's MCP services and errors, not a separate registry, authentication flow or annotation-based authorization.

Plugins extend runtime domains and can register tools, hooks, agents, commands, skills, integrations, references, provider transforms, and Session behavior.

### Auto-discovered files

Project and global YCoding config directories auto-discover direct files only:

```text
.ycoding/plugin/project.ts
.ycoding/plugins/policy.js
```

Nested files are not auto-discovered.

### Native TUI frontend manifests

The native Unix TUI can display opted-in frontend packages from the local managed or standalone backend. Put npm package specs in `frontendManifests` in the user’s `cli.json`, for example:

```json
{ "frontendManifests": ["@example/status-panel@1.0.0"] }
```

The backend applies its existing frontend package authorization and verified installation. The TUI accepts a JSON `./tui` entrypoint (including `tui.json`) only from the local package cache and checks its SHA-256 against the verified receipt. Its version 1 format is:

```json
{
  "version": 1,
  "id": "example.status",
  "routes": [{ "name": "status", "title": "Extension status", "lines": ["Ready"] }],
  "slots": [{ "name": "home.bottom", "lines": ["Example extension status"] }]
}
```

Choose a route in the Extensions category of the command palette and press Escape to return. The manifest can supply plain text to `app.bottom`, `home.bottom`, and `sidebar.content`. Native controls and pending reviews take precedence. The native manifest format has no callbacks, package code execution, or access to Session data. JavaScript and Solid/OpenTUI packages continue to use the Bun frontend.

### Effect plugin

```ts
import { define } from "@ycoding-ai/plugin/effect/plugin"
import { Effect } from "effect"

export default define({
  id: "company.project-policy",
  effect: Effect.fn(function* (ctx) {
    yield* ctx.tool.transform((draft) => {
      // Register or modify declared tool behavior.
    })
  }),
})
```

The Effect plugin function runs in a managed Scope. Registrations are cleaned up when the plugin is reloaded or disabled.

### Promise plugin

```ts
import { define } from "@ycoding-ai/plugin/promise/plugin"

export default define({
  id: "company.project-policy",
  async setup(ctx) {
    // Register Promise-plugin behavior.
    return async () => {
      // Optional cleanup.
    }
  },
})
```

### Plugin context

Current plugin domains are:

- `agent`;
- `aisdk`;
- `catalog`;
- `command`;
- `event`;
- `integration`;
- `plugin` Client API;
- `reference`;
- `session`;
- `skill`;
- `tool`.

Plugin options come from `{ package, options }` configuration entries.

### Ordered enablement and removal

Runtime JSON configuration can add, configure, or remove plugins:

```jsonc
{
  "plugins": [
    "company.project-policy",
    { "package": "@company/ycoding-plugin", "options": { "mode": "strict" } },
    "./plugins/local.ts",
    "-ycoding.unwanted",
  ],
}
```

A remove selector can be an exact ID, `*`, or a prefix ending in `.*`.

Explicit JSON plugin operations are applied after auto-discovered files, so configuration can disable an auto-discovered or built-in plugin.

`capabilities.plugins` applies after these operations to external plugins only (configured packages and files and auto-discovered files): `enabled: false` loads none, and `allow`/`deny` match the exported plugin ID, so an excluded plugin is imported to read its ID but never activates. Built-in `ycoding.*` plugins are unaffected.

Terminal-side plugins use global `cli.json`, separately from runtime plugin discovery. TUI startup first applies built-in enable/disable selectors in configuration order, then exposes the Home and Session shell before loading optional plugins. Disabled built-in UI is not mounted during startup. Optional directives retain their configuration order, including enable and remove operations on optional plugins; loading and failure states are available in Status.

## Hooks

Hooks are a plugin API, not a standalone repository file format.

The current runtime hook domains are:

- AI SDK hooks;
- Session hooks;
- Tool hooks.

A plugin registers hooks through its domain context. Hook registrations are scoped to the active plugin generation and are removed during plugin reload.

Session context hooks receive the selected catalog model plus the resolved executable `routeID`. The route identity can differ for the same catalog reference after credential-aware provider resolution, so route-specific context behavior must use `routeID` rather than infer transport capability from the model reference. A Session context hook that fails emits a Session-scoped warning and adds a model-visible notice that its changes may be incomplete; the remaining context hooks still run, and the request proceeds.

Do not create `.ycoding/hooks.json`, `.ycoding/hooks/`, or a top-level `hooks` config key; the current runtime does not discover them.

## Tools

`/defer` toggles the persistent root-family `defer: {}` presence marker without changing category modes or the goal. User prompts, steers, slash commands, shell input and skill input do not disable defer. Only an explicit toggle or `{ defer: false }` disables it. Enabling defer holds machine keep-awake and moves unresolved manual requests into the review box; disabling it releases the family hold. Startup restores persisted holds before serving Sessions without resuming provider work. Trusted System observations describe defer state, keep-awake status, battery drain and closed-lid heat. The TUI, Desktop, and Web require explicit in-dialog risk acceptance before enabling a new YOLO category. The warning states that YOLO disables all blockers in that category, including hard, catastrophic, and destructive guardrails, permission blocks, and all questions, free-text questions, and open questions, to push progression aggressively; the user assumes full responsibility for every resulting action. `Accept risk & enable YOLO` saves the selection; Cancel or Escape saves nothing. Manual and Auto apply directly. An unchanged YOLO category needs no new warning. Auto remains deterministic and model-free: permissions approve asking requests without overriding explicit denies, ceilings or explicit-decision requirements; guardrails approve ordinary standard reviews only while defer is off, never hard or custom-rule reviews; answers use a valid explicit default or exactly one Recommended option. Manual requests wait for a typed decision or, while defer is active, move to the review box. Goals add no permission or guardrail authority.

The built-in `decision` tool accepts `{ provider: "agent", request }`. Requests contain JSON `state` and ordered named questions and expose validated model-estimate results as TOON. Permission action `decision` uses resource `agent`; an explicit denial blocks the call. Credentials stay outside agent arguments and results. Send only evidence authorized for disclosure to the helper model route. The hidden primary `decision` agent and the hidden `yolo-permission`, `yolo-guardrail`, and `yolo-answer` evaluators have all tools denied, are reserved for internal evaluation rather than foreground Session or command selection, and use `agents.decision.model`, then `efficiency.helper_models.decision`, then the owner Session/default model, over the same authentication route. Its confidence is self-reported and uncalibrated. See [agent input and TOON](../specs/decisions.md#decision-agent-inputs) and [configuration](./configuration.md#decisions).

Explicit `decision` calls provide advisory predicate, choice, score and bounded text judgments. Graded choices return each supplied alternative exactly once. Such judgments grant no execution authority. Runtime permissions and guardrails YOLO admit requests without a helper; answers YOLO uses `yolo-answer` with deterministic valid fallback. Answers YOLO prefers valid evaluator output; errors, refusal, timeout, low confidence and invalid or empty output use a deterministic valid answer instead of waiting or deferring. Prefer a Recommended option, then a valid option or field default, then bounded progression text, a valid minimum or zero numeric value, or `true`, respecting conditional fields, types and bounds. Automatic replies retain YOLO attribution and never become human replies.

Native Dots task admission and typed decisions use private server-process Channels, not agent tools or Code Mode. Trusted global enablement and an explicit pinned OpenAI OAuth profile gate the Host. A separate persisted global preference defaults Off and, when On, covers every existing and future eligible Session on the backend. Session creation and historical family preferences do not enable it. The built-in **Dots connection** command is available from TUI and web landing, root, and child views and shows configuration, profile, machine, access, and actual transport status. Clients administer only sessionless `dots.get/set`, with an exact global revision required for writes. Candidate, source, revision, ownership, archive, deny, ceiling, and connection-lifetime checks remain enforced. Off retires native authority without stopping admitted work or consuming pending decisions. Historical events and external attribution remain readable; uncertain work is never replayed automatically. See [Native Dots access](./runtime.md#native-dots-access).

YCoding does not auto-load `.ycoding/tool/*.ts` or `.ycoding/tools/*.ts`.

`capabilities.tools` allows or denies tools by registered name, including MCP tools named `<server>_<tool>`, through the same catalog filter that permission rules use; see [capability toggles](./configuration.md#capability-toggles) for the built-in tool names.

The `execute` catalog exposes visible built-in, plugin, and MCP tools. Search for an intent and copy the exact returned path and signature; a catalog entry does not grant permission. Calls use the same leaf permission and guardrail checks as direct calls. A plugin registration or MCP server with `codemode: false` also advertises direct definitions, which remain available if `execute` is disabled separately. Downstream agent routes with a private `ycoding` MCP server, including Antigravity, also list eligible Code Mode tools individually while Code Mode is enabled, speak MCP `2026-07-28` (with legacy `initialize` fallback), and publish the `ycoding-tools` MCP skill (`io.modelcontextprotocol/skills`, `skill://ycoding-tools/SKILL.md` and `skill://ycoding-tools/references/TOOLS.md`) so the connected ACP provider can discover invocation names, workflows, and parameter schemas for the Session's exposed tools.

For example, first discover the local read and search tools and an MCP issue lookup:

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

Local selective compaction is runtime-owned rather than a model tool. At configured `consider` pressure, the context hook durably admits and starts or joins one process-global background worker without waiting for settlement. It admits once more only if the same pressure cycle rises to `advised`, and rearms after returning to `normal`; failed admission remains retryable, while successful or deduplicated admission latches. `mandatory` never starts this soft path. Explicit `/compact` and the mandatory hard-limit gate remain synchronous settlement paths, and all three paths share one per-Session admission gate. Local compaction resolves the configured `efficiency.helper_models.compaction.main` or `.subagent` model and reuses a deterministic taskless child Session with that model and the hidden built-in `compaction` agent, which remains `mode: primary`. The worker validates a bounded canonical TOON checkpoint containing objective, requirements, acceptance criteria, progress, pending work, decisions, blockers, skills, and a bounded fact capsule for every covered source item. Helper timeout or failure uses the local canonical fallback. Required semantic evidence that cannot fit fails closed; arbitrary covered bytes are not guaranteed to survive lossy compression. Codex remote compaction uses the owner model without a helper and falls back to local compaction if the remote request fails. Activation creates a new immutable context revision without deleting canonical messages or transcript events.

Custom tools must not depend on destructive summary replacement.

Custom tools must be supplied through:

1. a YCoding plugin using the Tool domain;
2. an MCP server under `mcp.servers`;
3. a built-in runtime tool.

This distinction is intentional: plugin and MCP lifecycles provide validation, permissions, cancellation, and cleanup that arbitrary source-file loading would bypass.

The built-in `interaction` tool is registered through the Location-scoped internal plugin lifecycle. It requests native approval for a specific Chrome tab or macOS window and uses fresh observation revisions and element IDs. It requires separate confirmation for irreversible actions; isolated Chrome does not support those actions. The Browser and IsolatedBrowser HTTP and SDK contracts are separate from the model tool catalog.

## Themes

Terminal themes are JSON files under `themes`:

```text
<global YCoding config>/themes/company-dark.json
.ycoding/themes/company-dark.json
```

Discovery order is:

1. global theme directory;
2. broad ancestor `.ycoding/themes` directories;
3. nearer `.ycoding/themes` directories.

Files are direct `*.json` children. The theme ID is the filename without `.json`. Later files with the same ID replace earlier files.

Theme shape is owned by the TUI Effect schema `ThemeFile` in `packages/tui/src/theme/schema.ts`. A theme file requires `version: 2` and at least one of `light` or `dark`; `$schema` and `standalone` are optional.

Select a theme globally in `cli.json`:

```jsonc
{
  "theme": {
    "name": "company-dark",
    "mode": "dark",
  },
}
```

## Instructions and AGENTS.md

YCoding automatically loads ambient `AGENTS.md` files from:

- `<global YCoding config>/AGENTS.md`;
- the project root through the current working directory.

The current working directory can therefore add narrower instructions than an ancestor directory.

Each instruction source is rendered with its source path. `instruction_max_bytes` controls per-file truncation.

After a successful `read` inside the Location, `AGENTS.md` files between the read target and the Location root (exclusive) are injected once per Session as durable synthetic instructions. `capabilities.instructions.global: false` skips the global file; `capabilities.instructions.project: false` skips both project discovery and this nested injection; `capabilities.instructions.exclude` skips matching absolute paths in both.

The Location-scoped instruction discovery reads the global file when assembling Session context before each model step. The initial value becomes durable instruction state; later file changes are observed at a subsequent step boundary and rendered as an instruction update rather than silently rewriting earlier history.

The JSON `instructions` array is currently accepted by Schema but is not read by runtime instruction discovery. Use `AGENTS.md`, skills, MCP instructions, or explicit session instruction injection.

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

References become named external context sources. Local paths resolve relative to the containing config file; Git sources are cloned into YCoding-managed data storage.

## MCP resources and prompts

MCP servers are configured under `mcp.servers`, not as `.ycoding` source files.

An MCP server can contribute:

- tools;
- prompts, exposed through the command catalog;
- instructions;
- static resources;
- resource templates.

Servers declaring the Resources capability and `io.modelcontextprotocol/skills` can also contribute MCP-served skills. Discovery exposes metadata only: the host-assigned server label, a `SKILL.md` URI, frontmatter, and a declared resource manifest. Listing and selecting metadata never read skill-file bytes. The pair of server label and URI gives the model-facing skill identity; the server's self-reported name does not replace the configured label.

Loading an MCP-served skill is lazy and requires the `skill` tool permission. For a fixed manifest, YCoding first binds approval to a digest-derived identity of the server, skill URI, and complete resource manifest, then fetches `SKILL.md`. It verifies the retrieved file's manifest membership, size, digest, and parsed frontmatter before content reaches the model. Dynamic manifests are listed but cannot load. Supporting resources are read only by a later `skill` call for an already active skill, from the manifest retained by its durable activation; unlisted, changed, malformed, or escaping resource references fail without exposing bytes or downloading files to disk.

See [`configuration.md`](./configuration.md#mcp) for local and remote server shapes.

## Reload behavior

Global and `.ycoding` directories are watched. Creating, modifying, renaming, or deleting agent, command, plugin, skill, config, or theme files triggers the relevant reload path.

Important limits:

- plugin auto-discovery is one directory level deep;
- theme discovery is one directory level deep;
- agents and commands are recursive;
- skills use root `*.md` or recursive `SKILL.md`;
- `.claude/skills` and `.agents/skills` are re-read on demand, not watched.

## Validation checklist

When adding a resource:

1. Put it in a supported directory and extension.
2. Use valid YAML frontmatter where required.
3. Keep the derived ID or command name unique.
4. Verify model selectors and agent IDs exist.
5. Apply explicit permissions for tools, external directories, and skills.
6. Restart only if the watcher reports a reload failure; normal edits are hot-reloaded.
7. Inspect logs with `--log-level all` and `YCODING_PRINT_LOGS=1` if the resource does not appear.

## Unsupported inherited patterns

The following inherited patterns are not current YCoding resource contracts:

- configuration namespaces belonging to other products;
- project `.ycoding/tui.json`;
- global `tui.json` or `kv.json`;
- `.ycoding/tool/**` arbitrary tool loading;
- `.ycoding/hooks/**` or top-level `hooks` configuration;
- legacy plugin export shapes;
- other products' schema or documentation URLs as YCoding authority.
