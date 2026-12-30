# YCoding documentation

This directory holds the engineering documentation for YCoding. Each page has one job; this index says which.

New to the codebase? Read [architecture](./architecture.md) first. It follows a prompt, a tool approval and a reconnect through the source and names the owner of every decision. Keep the [glossary](./glossary.md) open beside it.

## Authority

When sources disagree, the higher entry wins:

1. Executable behavior and targeted tests in the checkout.
2. Public contracts in `apps/schema` and `protocol/ycoding/v5`.
3. Runtime implementation in `apps/core`, `apps/runtime`, `apps/ai` and `apps/store`.
4. Client implementation in `apps/client`, `apps/tui`, `apps/desktop` and `apps/web`.
5. The pages in `docs/` and the contracts in `specs/`.
6. Package-level `AGENTS.md` and `DESIGN.md`.

A plan, a proposal, a backlog or a release note never overrides source.

## Current behavior

These pages specify what the source does.

| Page | Job |
| --- | --- |
| [`architecture.md`](./architecture.md) | The component map: ownership, dependency direction, transports, events, storage, recovery, execution ownership, and what is not current behavior. |
| [`glossary.md`](./glossary.md) | One definition per term, with the page that specifies it. |
| [`runtime.md`](./runtime.md) | Session, autonomy, subagent, Project, skill, instruction, restart and transcript behavior in detail. |
| [`configuration.md`](./configuration.md) | Runtime, terminal, service, provider, MCP, permission and environment configuration, and the command surface. |
| [`repository-resources.md`](./repository-resources.md) | Discovery of agents, commands, skills, instructions, references and guardrail rule files; plugin kinds and process extensions; tools. |
| [`guardrails-and-provider-usage.md`](./guardrails-and-provider-usage.md) | Operator guide to permission rules, custom guardrail files, caps, replies and provider quota sources. |
| [`memory.md`](./memory.md) | OKF v0.3 repository memory and shared knowledge: format, write authority, lifecycle, storage. |
| [`cue-retrieval.md`](./cue-retrieval.md) | Cue & Recall: selecting skills and memories for a request, receipts and restore, and the retrieval engine. |
| [`harness.md`](./harness.md) | Harness²: contrasts, lessons, delivery, proof from use, storage, operator commands and events. |
| [`acp-agent-backends-plan.md`](./acp-agent-backends-plan.md) | The execution contract for subscription providers reached through ACP: who runs inference, tools and approvals. |
| [`provider-efficiency.md`](./provider-efficiency.md) | Provider request amplification, prompt-cache capabilities, continuation, diagnostics and benchmarks. |
| [`executor-bridge.md`](./executor-bridge.md) | The local app-server and the Dot integration. |
| [`browser-extension.md`](./browser-extension.md) | Chrome pairing, tab control, installation and mutation limits. |
| [`computer-use.md`](./computer-use.md) | Native macOS desktop control, permissions and packaging. |
| [`meeting-intelligence.md`](./meeting-intelligence.md) | Host capture, Google Meet participation, YMinutes setup and import, private evidence review, linked work and retention. |
| [`task-mcp.md`](./task-mcp.md) | The runtime's local MCP endpoint and the `ycoding mcp` stdio bridge. |
| [`remote-deployment.md`](./remote-deployment.md) | Operating the relay: deployment inputs, logging and privacy limits, backup and recovery. |
| [`product-direction.md`](./product-direction.md) | Maintained product scope and priorities. |
| [`ycoding-migration.md`](./ycoding-migration.md) | Canonical YCoding identifiers and upstream attribution policy. |
| [`releases/README.md`](./releases/README.md) | Release targets and workflow invariants. Release notes are `releases/v<version>.md`. |
| [`../specs/README.md`](../specs/README.md) | Cross-module contracts and decision records. |
| [`../DESIGN.md`](../DESIGN.md), [`../apps/tui/DESIGN.md`](../apps/tui/DESIGN.md), [`../apps/web/DESIGN.md`](../apps/web/DESIGN.md), [`../apps/desktop/DESIGN.md`](../apps/desktop/DESIGN.md) | Brand and per-surface design rules. |
| [`../CONTRIBUTING.md`](../CONTRIBUTING.md) | Checkout, setup, component locations, checks, commits. |
| [`../AGENTS.md`](../AGENTS.md) | Invariants and required checks for coding agents. |

## Not current behavior

These pages record proposals, deferred work or plans. Do not cite them as behavior.

| Page | What it is |
| --- | --- |
| [`desktop-backlog.md`](./desktop-backlog.md) | Deferred Desktop work. |
| [`tui-redesign-backlog.md`](./tui-redesign-backlog.md) | Proposed and deferred TUI work. |
| [`windows-runtime-backlog.md`](./windows-runtime-backlog.md) | Deferred Windows process, storage and guardrail work. |
| [`future-office.md`](./future-office.md) | A proposal for an office surface. |
| `../plans/` | Working plans and verification notes. |

[`okf/`](./okf/index.md) is an OKF v0.3 bundle that summarizes these pages as linked concepts with their sources. It is derived from the pages above and carries no authority of its own.

## Ubuntu development

- [Run the Ubuntu pre-release and continue from source](./ubuntu.md)
- [Conversation history and decision checks on Ubuntu](./ubuntu-history-checks.md)

## Where a topic lives

| Topic | Page |
| --- | --- |
| How a prompt becomes a model request and a durable record | [Architecture: a prompt](./architecture.md#trace-a-prompt) |
| How a tool call is approved | [Architecture: a tool approval](./architecture.md#trace-a-tool-approval) |
| What survives a restart and what does not | [Architecture: failure and recovery](./architecture.md#failure-and-recovery), [Runtime: restart safety](./runtime.md#restart-safety) |
| How a client catches up after a gap | [Architecture: a reconnect](./architecture.md#trace-a-reconnect) |
| Talk to a Session | [Voice behavior](./runtime.md#conversational-voice), [provider credentials and microphone access](./configuration.md#conversational-voice-providers) |
| Compare a meeting with project files and tests | [Set up YMinutes](./meeting-intelligence.md#yminutes-setup), [review the evidence](./meeting-intelligence.md#engineering-review), [check the linked work](./meeting-intelligence.md#linked-work) |
| Local and remote transport | [Architecture: transport](./architecture.md#transport), [MoQ transport](../specs/moq-transport.md) |
| Which side runs inference and tools on each provider route | [Architecture: provider routes](./architecture.md#who-performs-inference-and-who-runs-tools) |
| What was recalled into a request and why | [Architecture: a recall receipt](./architecture.md#trace-a-recall-receipt), [Cue & Recall: receipts](./cue-retrieval.md#receipts-and-restore) |
| How knowledge is written and who may write it | [Memory](./memory.md#how-knowledge-enters-memory) |
| What Harness² may change | [Harness: guidance is not permission](./harness.md#guidance-is-not-permission) |
| Which commands `ycoding` accepts | [Architecture: executables](./architecture.md#executables), [Configuration](./configuration.md) |

## Placement

Use `docs/` for maintained product, contributor and operator behavior. Use `specs/` for cross-module contracts and decision records that are hard to recover from one source file. Put temporary plans under `plans/`; they are never current behavior.

The public site at `https://ycoding.althenia.app` is curated user documentation maintained in `apps/web`. It is not generated from this directory, and it must not include internal architecture, infrastructure topology, plans or private configuration. Build it with `bun run build:web`: Vite writes `apps/web/dist`, then `script/build-web-assets.ts` adds the installer and the published configuration assets.

Preview the public site locally:

```sh
bun run build:web
bun run --cwd apps/web preview --host 127.0.0.1 --port 4174
```

Open `http://127.0.0.1:4174/` and stop the preview with Ctrl-C. The preview serves static assets only; it provides no authentication and no relay, and it publishes nothing.

## Required updates

| Change | Update |
| --- | --- |
| Product scope or a release surface | `product-direction.md` and the root `README.md` |
| Component ownership, dependency direction, transport, storage or recovery | `architecture.md` |
| A term that appears in more than one page | `glossary.md` |
| Session, autonomy, subagent, Project, skill, guardrail or transcript behavior | `runtime.md` |
| Memory, Recall or Harness² | `memory.md`, `cue-retrieval.md`, `harness.md` |
| Provider request amplification, cache or continuation capability, efficiency measurement | `provider-efficiency.md` and `runtime.md` |
| An operation, a wire message or a Schema shape | The relevant `specs/` contract and the checked-in bindings |
| Runtime, terminal, service, provider, MCP, permission or environment configuration, or a command | `configuration.md` |
| Agent, command, skill, instruction, reference, extension, plugin, tool or resource discovery | `repository-resources.md` |
| Product identity, path, environment name or compatibility policy | `ycoding-migration.md` |
| A contributor rule or required check | `../AGENTS.md` or `../CONTRIBUTING.md` |

## Authoring rules

Write each page as a specification of current behavior, configuration, interfaces, limits and examples.

- Describe the current contract directly. Do not narrate change history ("no longer", "previously", "has been removed"). Migration instructions and release history have their own documents.
- Add no status banners, progress labels, delivery ledgers or test-run tracking.
- State a functional limitation in the section it limits. Functional state values such as `pending`, `connected`, `rejected` and `uncertain` are specified behavior.
- Never present a proposal, a plan or unverified behavior as a capability. Verify a statement against source before you write it, and name the source file when the reader will need it.
- Give each page one job and link to the owning page instead of restating it.
- Use Mermaid for diagrams and check that each one renders. Check that every relative link and heading anchor resolves and that every example command exists in source.

The pages listed under [Not current behavior](#not-current-behavior), `ycoding-migration.md`, `../specs/schema-changelog.md` and the decision records under `specs/` are exempt from the current-behavior rule.
