# Glossary

One definition per term, with the page that specifies it. Source uses these words with these meanings.

## Runtime and clients

| Term | Meaning | Specified in |
| --- | --- | --- |
| Runtime | The `ycoding-runtime` process. It owns Sessions, storage, model requests, tools and decisions. | [Architecture](./architecture.md#executables) |
| Client | A program that sends v5 operations and renders results and events: the TUI, Desktop, the Web workspace, `ycoding api`. A client holds no canonical state. | [Architecture](./architecture.md#component-map) |
| Edition | A runtime implementation with its own store. This workspace builds the Rust edition; the Bun runtime of the 0.12 line is a separate edition. | [Architecture](./architecture.md#editions) |
| Managed service | The background runtime that `ycoding service start` runs and local clients use by default. | [Configuration](./configuration.md) |
| Private runtime | A runtime that one client starts for itself, for example with `ycoding --standalone`. This is a launch choice and is unrelated to a standalone Session. | [Architecture](./architecture.md#executables) |
| Location | The directory-scoped environment a bound Session runs in: configuration, agents, tools, permissions and instructions for that directory. | [Architecture](./architecture.md#state-scopes) |
| v5 | The YCoding application protocol: protobuf Frames, operations and the connection state machine. | [Architecture](./architecture.md#transport) |
| Operation | One named v5 request such as `session.prompt`. Its descriptor lists the peer roles that may call it, its scope, and whether it mutates. | `protocol/ycoding/v5` |
| Peer role | Who is speaking on a v5 connection: `LOCAL_CLIENT`, `REMOTE_CLIENT`, `RELAY`, `AGENT` or `SERVER`. | `protocol/ycoding/v5/foundation.proto` |
| MoQ | Media over QUIC Transport draft-16, used as the carrier for v5 Frames. | [MoQ transport](../specs/moq-transport.md) |
| QMux | A QUIC-style stream multiplexer over one WebSocket. It carries MoQ where QUIC is unavailable. | [MoQ transport](../specs/moq-transport.md) |
| Relay | The Cloudflare Worker that authenticates a browser user and an enrolled device and forwards v5 frames between them. It executes nothing. | [Architecture](./architecture.md#remote-transport) |
| Connector | The runtime's outbound connection to the relay. | [Architecture](./architecture.md#remote-transport) |
| Enrollment | Registering a machine's device identity with the relay for one account. | [Remote deployment](./remote-deployment.md) |
| Source epoch | An identifier of one runtime event source. A client discards events and snapshots from another epoch. | [Architecture](./architecture.md#snapshots-watermarks-and-gaps) |

## Sessions and execution

| Term | Meaning | Specified in |
| --- | --- | --- |
| Session | A durable conversation: its event log, projected messages, pending inputs, autonomy state and tasks. | [Runtime](./runtime.md#sessions) |
| Bound Session | A Session placed in a Location, with its agent's full tool set. | [Architecture](./architecture.md#sessions) |
| Standalone Session | A Session that runs on a reduced runner with four tools and an explicit model. | [Architecture](./architecture.md#sessions) |
| Root Session | A Session with no parent. Guardrails apply to a root Session and all its descendants as one family. | [Runtime](./runtime.md#session-guardrails) |
| Admission | The durable write that accepts an input before any model work: an admitted event, a pending row and a receipt. | [Architecture](./architecture.md#trace-a-prompt) |
| Pending input | An admitted input that the runner has not promoted. | [Runtime](./runtime.md#durable-admission) |
| Steer | A delivery mode: the input is promoted at the next Step boundary. Prompts steer by default. | [Runtime](./runtime.md#prompt-delivery) |
| Queue | A delivery mode: the input waits until the Session would go idle. | [Runtime](./runtime.md#prompt-delivery) |
| Promotion | Moving a pending input into the transcript as a user message. | [Architecture](./architecture.md#trace-a-prompt) |
| Consumption | The later fact that a promoted input reached the model, recorded after the first provider stream event. | [Architecture](./architecture.md#trace-a-prompt) |
| Wake | The advisory signal that asks the run coordinator to drain a Session. | [Architecture](./architecture.md#trace-a-prompt) |
| Drain | One run of the runner loop for a Session, from a wake until no continuation remains. | [Runtime](./runtime.md#execution-ownership) |
| Step | One logical model call and the tool calls it produces. A Step can have more than one physical provider attempt. | [Runtime](./runtime.md#steps-and-provider-attempts) |
| Turn | Reserved for all Steps from a prompt's promotion until the Session would go idle. It is not used for a single model call. | [Runtime](./runtime.md#steps-and-provider-attempts) |
| Durable event | A fact appended to a Session's ordered event log in the core store. | [Architecture](./architecture.md#events) |
| Live delta | A streaming fragment or progress item that the event feed delivers and never stores. | [Architecture](./architecture.md#events) |
| Event feed | The runtime's single stream of committed durable events and live items. | [Architecture](./architecture.md#events) |
| Sequence | A Session's durable event number, allocated without gaps. Pruning can later delete stored events. | [Architecture](./architecture.md#storage) |
| Snapshot | A read that returns a window of projected messages together with a watermark. | [Architecture](./architecture.md#snapshots-watermarks-and-gaps) |
| Watermark | The latest event sequence covered by a snapshot. | [Architecture](./architecture.md#snapshots-watermarks-and-gaps) |
| Resynchronization | Reading a fresh snapshot after a gap, after subscribing again when the stream ended. | [Architecture](./architecture.md#trace-a-reconnect) |
| Compaction | Replacing older model-visible history with a Session checkpoint and summary. It is not memory. | [Runtime](./runtime.md#transcript-history) |
| Prompt cache | A provider's reuse of a stable request prefix. It is not memory; YCoding keeps only diagnostics about it. | [Provider efficiency](./provider-efficiency.md) |

## Ownership and decisions

| Term | Meaning | Specified in |
| --- | --- | --- |
| Agent | A configured role: prompt, model, tools and permission rules. | [Repository resources](./repository-resources.md) |
| Subagent | A managed child Session that a parent launches in the background. | [Runtime](./runtime.md#subagents) |
| TeamView | The bounded view of a Session's direct children that the runtime gives the parent. | [Runtime](./runtime.md#subagents) |
| Project | A coordination group of root Sessions under one Master. Its ID starts with `cgrp_`. A repository Project ID is a different thing: it places a Session. | [Projects](../specs/coordination.md) |
| Project work | An outcome the Master tracks across Board tasks: a one-time assignment, a standing responsibility or a scheduled routine. The acceptance check belongs to the outcome; the task link belongs to the attempt. | [Tracked Project work](../specs/coordination.md#tracked-project-work) |
| Master | The one coordinating root Session of a Project. | [Architecture](./architecture.md#projects) |
| Supervisor | A managed subagent of the Master that is recorded as a member's owner. | [Architecture](./architecture.md#projects) |
| Executor | Any Session in a Project that is not the Master and owns no member: a member, a descendant of one, or a Master's subagent that owns nothing. | [Architecture](./architecture.md#projects) |
| Coordinator | A permission state, not a role: every Session in a Master's family, which may not edit files or run mutating shell commands. | [Architecture](./architecture.md#projects) |
| Permission | A rule that allows, asks about or denies an action on a resource for an agent. | [Configuration](./configuration.md#permissions) |
| Permission ceiling | Deny rules a Session inherits and cannot loosen. | [Architecture](./architecture.md#subagents) |
| Guardrail | A review or denial of a high-impact action, applied to the whole root Session family and independent of permissions. | [Guardrails](./guardrails-and-provider-usage.md) |
| Review item | A durable record of a decision deferred to the review box. | [Runtime](./runtime.md#review-box) |
| Autonomy | Three independent modes, for permissions, guardrails and answers, each `manual`, `approve_for_me` or `auto`, plus root-family execution mode (`sandboxed` or `full_access`). | [Runtime](./runtime.md#autonomy) |
| Defer | A root-family setting that turns unresolved manual waits into review items. | [Runtime](./runtime.md#review-box) |
| Goal | A durable objective set by the user with `/goal` or by the Session with the `goal` tool, that the runtime keeps pursuing until it is completed, stopped or exhausted. | [Runtime](./runtime.md#goal-decision-loop) |

## Guidance, recall and knowledge

| Term | Meaning | Specified in |
| --- | --- | --- |
| Instruction | Text the runner places in the system part of a request: the agent prompt, built-in blocks, `AGENTS.md` files. | [Runtime](./runtime.md#instructions) |
| Skill | Loadable guidance for a task, activated explicitly or by a cue. | [Repository resources](./repository-resources.md) |
| Harness² | Repository lessons, observations of verified checks and separately enabled experiments. Guidance grants no authority. | [Harness](./harness.md) |
| Learning | Evidence about a strategy or the policy that chose it, including costs, failed transfers and decisions to keep the current policy. | [Features and Learning](./runtime.md#features-and-learning) |
| Embedding profile | A pinned local model and its preprocessing rules. A ready model does not imply complete coverage of a collection. | [Profile controls](./cue-retrieval.md#profile-controls) |
| Lesson | A cue and a text saved after one observed contrast, offered again for the same failure or path. | [Harness](./harness.md#lessons) |
| Experience | An OKF concept type: a lesson with a cue label and its evidence. | [Memory](./memory.md#experiences) |
| Cue | A runtime transition that can activate a skill, such as a command, a path, compaction or recovery. | [Cue & Recall](./cue-retrieval.md#flow) |
| Recall | Selecting skills and repository memories for one prompt, and the durable record of that selection. | [Cue & Recall](./cue-retrieval.md) |
| Selection | The references chosen for one prompt, stored by identity and position without bodies. | [Cue & Recall](./cue-retrieval.md#receipts-and-restore) |
| Reference | One memory or skill body placed in a request. | [Cue & Recall](./cue-retrieval.md#flow) |
| Receipt | The durable `session.recall.recorded` event: what was injected, restored or rejected, and why. | [Cue & Recall](./cue-retrieval.md#receipts-and-restore) |
| Abstention | Recall injecting nothing. The receipt names the reason, such as `no_match`, `below_threshold`, `explicit_unavailable` or `out_of_budget`. | [Cue & Recall](./cue-retrieval.md#flow) |
| OKF | Open Knowledge Format v0.3: a bundle of linked Markdown concepts with YAML frontmatter. | [Memory](./memory.md#okf-in-one-page) |
| Concept | One OKF Markdown file with a `type`. | [Memory](./memory.md#okf-in-one-page) |
| Repository memory | The OKF bundle shared by every worktree of one Git repository. It is the only scope eligible for automatic recall. | [Memory](./memory.md#repository-identity-and-storage) |
| Shared knowledge | The OKF bundle that spans repositories. It is never recalled automatically. | [Memory](./memory.md#automatic-recall) |
| Embedding model | The local `BAAI/bge-small-en-v1.5` model used for semantic ranking. It is not a conversational model. | [Cue & Recall](./cue-retrieval.md#embedding-model-provisioning) |

## Meetings

| Term | Meaning | Specified in |
| --- | --- | --- |
| Moment | A timed observation in a meeting. Its local revision can change on correction; a source revision identifies the imported observation. Only finalized moments can support findings. | [Engineering review](./meeting-intelligence.md#engineering-review) |
| Finding | A reviewable conclusion that cites moments and can include inspected sources and acceptance criteria. Confirmation alone does not start work. | [Linked work](./meeting-intelligence.md#linked-work) |
| YMinutes | An independent local MCP server for scoped recording packages and evidence retrieval. It neither runs the engineering analysis nor speaks to the room. | [Setup](./meeting-intelligence.md#yminutes-setup) |

## Integrations

| Term | Meaning | Specified in |
| --- | --- | --- |
| ACP | Agent Client Protocol. YCoding hosts `agy` and `claude-agent-acp` through it. | [Execution contract](./acp-agent-backends-plan.md) |
| Native Dots | The private connection that lets a ChatGPT Dot work on this computer. | [Native Dots](../specs/dots-native-connector.md) |
| CCA executor | The process and filesystem executor behind the Dots connection. | [CCA executor](../specs/dots-cca-executor.md) |
| App-server | `native-executor`: a local server for thread-and-turn clients. | [Executor bridge](./executor-bridge.md#local-app-server) |
