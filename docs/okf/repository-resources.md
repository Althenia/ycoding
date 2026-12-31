---
type: Interface
title: Repository Resources and Discovery
description: YCoding discovers agents, commands, skills, instructions, references
  and guardrail rule files from global and upward .ycoding directories with ordered
  overrides and loads plugins only from native kinds.
tags:
- resource-discovery
- agent-markdown
- skill-sources
- process-extensions
- guardrail-files
sources:
- id: repo-resources
  resource: repo:///docs/repository-resources.md
- id: config-doc
  resource: repo:///docs/configuration.md
generated:
  by: agent:ycoding
  at: '2026-12-31T02:36:52+00:00'
verified: []
---

## Discovery Order

YCoding discovers `ycoding.json`, `ycoding.jsonc` and the `.ycoding`, `.claude` and `.agents` directories in every directory from the Location directory up to the filesystem root, plus the global YCoding config directory and its `.ycoding` subdirectory.[^repo-resources]
Global `~/.claude` and `~/.agents` directories are included unless `capabilities.home_roots` is `false`.[^repo-resources]
Discovery assembles one ordered list of entries from global `.claude` and `.agents` roots, the global config directory, its `.ycoding` subdirectory, ancestor `ycoding.json(c)` files and ancestor `.ycoding` directories from broadest to nearest, and a later entry overrides or extends an earlier one with the same ID. An ancestor `.ycoding` containing global runtime roots is skipped, and a global `.claude` or `.agents` root that is also an ancestor appears only once.[^repo-resources]
Startup creates `agents/`, `commands/`, `guardrails/`, `plugins/`, `prompts/` and `skills/` in the global config directory when they are missing.[^config-doc]

## Agents, Commands and Guardrails

YCoding reads agents from recursive `agent/**/*.md` and `agents/**/*.md` files, and the agent ID is the path below `agent` or `agents` without `.md`.[^repo-resources]
For a Git Location, YCoding also reads agents from `<global config>/repos/<repo_id>/agents/**/*.md`, and any other definition with the same ID updates that one.[^repo-resources]
Clients discover command names independently of models and skills. Remote `catalog.get` accepts `commandsOnly: true` in Session or workspace scope. The runtime evaluates templates through `session.command`.[^repo-resources]

YCoding reads commands from recursive `command/**/*.md` and `commands/**/*.md` files, and the Markdown body is the command template.[^repo-resources]
Custom guardrail rules come from direct-child `guardrails/*.md` files in the global config directory, its `.ycoding` subdirectory and every `.ycoding` directory, and symbolic links and nested directories are skipped.[^repo-resources]
An invalid agent, command or skill file is skipped with an `invalid-frontmatter` diagnostic, while an invalid guardrail file stays in its layer and fails closed.[^repo-resources]

## Skills

YCoding builds its skill sources in order: the five built-in skills, `~/.claude/skills` and ancestor `.claude/skills`, `~/.agents/skills` and ancestor `.agents/skills`, the global `skill` and `skills` directories followed by each `.ycoding` directory, entries in the runtime `skills` array, and `<global config>/repos/<repo_id>/skills` for a Git Location.[^repo-resources]
A later skill source replaces an earlier skill with the same ID.[^repo-resources]
A skill is a directory that contains `SKILL.md`, and discovery stops at the first `SKILL.md` in a directory.[^repo-resources]
Root-level `*.md` files are not skills, and `.claude` and `.agents` are compatibility roots for skills only.[^repo-resources]
Local `skill.list` and remote `catalog.get` include optional `source` (`builtin`, `project`, `global`, `directory`, or `url`), optional `scope` (`project` or `global` under the project directory or `~/.agents/skills`, `~/.claude/skills`, `<global config>/skills` without widening automatic selection or recall), and `autoinvoke` without exposing paths or content remotely, while per-Session activation state stays on `session.skills`.[^repo-resources] Web and Desktop Management views show this metadata read-only (`Active`, `Inactive`, `Available`, `Conflict`), report `Unavailable` without fabricating zero counts when `session.skills` fails, and Web offers **Activate in Session** for inactive skills on an open connected Session.[^repo-resources]

## Instructions and References

YCoding loads ambient `AGENTS.md` files from the global config directory first and then from the Location directory and each ancestor up to the project root, nearest file before broader ones.[^repo-resources]
A file larger than the 51,200-byte ambient limit is replaced by an omission notice, and `instruction_max_bytes` limits nested `AGENTS.md` files injected after a `read`.[^repo-resources]
The top-level JSON `instructions` array is accepted by the Schema but is not read by instruction discovery.[^repo-resources]
References are named local paths or Git repositories configured in JSON, and a Git reference is cloned into the YCoding-managed repository cache under the data directory.[^repo-resources]

## Plugins, Tools and Themes

A Session context hook cannot reorder, rewrite, duplicate or drop host messages, even when they have no ID. Only a trusted hook can append new messages. A failed hook adds a warning at that position; subsequent hooks still run.[^repo-resources]

The YCoding runtime has no loader for JavaScript or TypeScript plugin files or npm plugin packages, and it reads no file under `plugin/` or `plugins/`.[^repo-resources]
Plugins come in four kinds: built-in plugin IDs, process extensions declared under the `extensions` key, plugins attached by a parent process, and Rust plugins that run on Linux only.[^repo-resources] A Rust plugin is a self-contained executable that `ycoding-runtime harness plugin-init <identity> <binary>` runs once inside a sandbox, and it needs an enabled Harness² and an approval for the identity and binary hash.[^repo-resources]
Local `plugin.list` and remote `catalog.get` (`plugins.items`) expose read-only bounded `{ id, kind?, tools? }` entries (`builtin` or `extension`, logical names only, keeping absent metadata unreported instead of fabricating zero tools, and reflecting live extension tool registration updates once reported) without exposing paths or secrets; in the TUI, `/plugins` and the Status dialog's `Plugins` row open that read-only inventory.[^repo-resources]
YCoding does not auto-load `.ycoding/tool/*` or `.ycoding/tools/*`, and hooks come from a process extension rather than repository files.[^repo-resources]
The native TUI ships built-in themes only, and neither the repository nor the global configuration directory supplies theme files.[^repo-resources]
MCP servers are configured under `mcp.servers` rather than as `.ycoding` source files.[^repo-resources]
A server with Resources and the Skills extension can list skills without sending their contents. The `skill` tool accepts a catalog ID or a configured server name and full `SKILL.md` URI, including an unlisted entry. Loading requires a fixed manifest, content-bound permission and verified bytes. Supporting reads use the manifest held by that Session.[^repo-resources]

The `ycoding.tool.session-control` plugin supplies `session_control` in bound Sessions. Neither that tool nor `goal` is an external Session tool.[^repo-resources]
Only the Master may use the scoped `project` tool’s `work`, `track`, `link`, `prioritize` and `resolve` actions for tracked Project outcomes.[^repo-resources]

## Subscription media

Only a runtime compiled with `subscription-media` registers `image_gen` and `video_gen`, directly and through Code Mode. A child can use its own attachments and jobs, not its parent’s. Saving an existing image is a local copy. A video receipt identifies a job, not a verified clip. Reading status uses the saved revision and never contacts Flow.[^repo-resources]

## Related Concepts

- [Configuration Surfaces](./configuration.md)
- [Session Execution and Autonomy](./session.md)
- [Component Architecture and Ownership](./architecture.md)
- [Session Guardrails](./session-guardrails.md)

[^repo-resources]: repo:///docs/repository-resources.md
[^config-doc]: repo:///docs/configuration.md
