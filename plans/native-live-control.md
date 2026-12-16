# Native live control plan (target: 0.3.4)

This plan records work scheduled for release 0.3.4. It is not current behavior. Verify every path below against the candidate revision before acting on it.

## Outcome

Replace the user-facing Computer Use flow with one native experience for speaking, typing, pointing, watching, interrupting and taking over a Mac target. It reuses the existing Session, model selector, permissions, `interaction` tool and signed helper, and works with any capable model, including a fully local route with no OpenAI account, key or model and with external egress denied.

Reference behavior: the public Skydive documentation. YCoding keeps its own identity, authority model and domain rules.

## Verified seams (checked at 1d9d2a2)

| Seam | Path | Plan consequence |
| --- | --- | --- |
| Agent tool | `apps/core/src/tools/builtin/interaction.rs` | Extend the `interaction` entry point; add no second executor. |
| Authority | `apps/core/src/platform/interaction/mod.rs`, `boundary.rs` | Every model route enters this boundary. Keep Session, target, generation, current observation, single-use confirmation and call deduplication checks. |
| Native helper | `script/interaction-macos/` (`Service.swift`, `BackgroundInput.swift`, `ControlPanel.swift`, `ForegroundWatch.swift`, `Fence.swift`, `InteractionWindows.swift`) | Add attended mode, overlay and input inhibition here; keep the background invariants. |
| Runtime API | `apps/runtime/src/interaction.rs` | Typed live-control state, steering, pause, stop and resume over existing authenticated routes. |
| Desktop control | `apps/desktop/src/interaction.rs` | Composer entry, floating panel and Stop. |
| Voice | `apps/runtime/src/voice.rs`, `apps/desktop/src/voice.rs` | Speech stays separate from the planner; add explicit live-control semantics. |
| Contracts | `specs/interaction.md`, `docs/computer-use.md`, `docs/configuration.md` | Update together with capability negotiation and helper protocol version. |
| Browser | `extensions/interaction-chrome` | Negotiated attended mode for one approved tab; web content stays the extension's responsibility. |

Audit the older `computer`, Dot and isolated-browser consumers before retiring any path.

## Components

1. **Speech input:** reuse the existing microphone owner. Add on-device streaming transcription via SpeechAnalyzer/SpeechTranscriber on supported macOS 26+ hardware and locales, plus a provider-neutral local backend (for example sherpa-onnx with a non-OpenAI model) for older systems and unsupported locales. Lazy-load the selected route. Typing works independently.
2. **Speech output:** local voice through AVSpeechSynthesizer or a compatible local synthesizer; a silent option; local barge-in suppresses playback and ignores YCoding's own voice.
3. **Observation:** fresh Accessibility tree for the exact window, or the extension's scoped tab representation: bounded labels, roles, allowed actions, stable target identity, transient control IDs and revision. OCR and visual grounding only under an explicit visual scope (ScreenCaptureKit, window-scoped, never attached to Session history).
4. **Planner:** the Session's selected model and provider adapters, routed by verified capability (structured tools, schema-constrained output, images, streaming, cancellation), never by brand. Text-only models answer through a dedicated, strictly typed proposal channel; chat prose is never scanned for commands.
5. **Execution:** the Rust authority validates each single-step proposal, checks live scope, dispatches through the helper or extension, re-observes and reports success only from an observed postcondition.
6. **Presentation:** native transparent overlay (pointer, spotlight, label, arrow, rectangle, freehand) bound to observed geometry and excluded from capture and hit testing; **Show me** is strictly read-only.

## Modes and steering

- **Work with me** (attended, foreground) and **Work in background** (existing) share one tool and authority. A background grant is never upgraded automatically. Each grant binds app identity, process lifetime, target, device, Session and mode, with a short-lived generation.
- Each correction raises a monotonically increasing intent revision; the native adapter rejects obsolete revisions immediately before input. One in-flight mutation per target, no speculative queues.
- Physical input or an unexpected focus change yields before the next input and shows **You have control**; resuming needs an explicit Resume and a fresh observation.
- **Stop action** cancels only the live-control task. **End voice** closes microphone and playback only. **Stop control** or a double Escape within one second blocks input at the helper, retires the generation and cancels pending approvals, capture, overlays, playback and planning. A visible Stop stays available without shortcuts; a local stop phrase works without the planner.
- Target loss, disconnect, expiry, lock, helper exit, shutdown or Session move/archive/delete invalidates authority. No gesture replay and no grant resumption after reconnect.
- Secure fields, OS permission dialogs, authentication, CAPTCHA and payment stay under direct user control.

## Workspace

Composer icon and compact floating panel (target, mode, listening, editable live transcript, correction field, current action, pause reason, pointer speed, takeover, Stop). Focus interleaves concise action summaries and verified outcomes; Board shows one live task on its real prompt; Timeline shows accepted instructions, corrections, pauses, approvals and verified outcomes as read-only history. TUI, Web and mobile expose state and permitted steering through existing authenticated routes and name the controlled machine; no new raw screen feed or remote enrollment.

## Budgets

Stop to native input block p95 under 50 ms; speech onset to playback suppression p95 under 100 ms; zero input dispatches after the stop barrier; zero D1 writes per frame, audio packet, cursor move or partial transcript; no capture, inference or polling while the feature is off. Measure against the 0.3.3 baseline and report remote and model latency separately.

## Acceptance

1. Provider independence: the same task through a tool-capable non-OpenAI route, a text-only local model using semantic observations and a controlled vision route; one full local speech-to-action-to-speech run with egress denied; typed control with microphone permission denied.
2. Native behavior in an isolated synthetic test app: highlight a named slider, change it under required approval, verify the actual value, correct the target mid-task; a second app and an approved Chrome tab; covered-window and other-Space background cases; scaling, window moves, permission loss.
3. Races: delayed planner answer, revised transcript, duplicate response, stale consent, target change, revoked scope, stalled capture, lost relay, helper crash, Stop during a gesture, with exact call counts and no stale or duplicate dispatch; takeover with the planner offline.
4. Workspace: Board → Focus → Timeline during speech and during a pending decision with one owner and no re-execution.
5. Endurance: 100 start/steer/pause/resume/stop cycles with idle, listening, active and post-stop resource comparison.
6. Delivery: architecture, schema, helper, protocol, Rust, Swift, Desktop, Web, TUI and extension checks; real Mac evidence from an isolated signed staging build; recordings of an interrupted command and of the complete non-OpenAI path.

## Sequencing

Starts after 0.3.3 is published, in its own dedicated worktree from the 0.3.3 main tip. Order: capability negotiation and helper protocol version → attended grant and input inhibition in the helper → intent revisions and Stop barrier in the Rust authority → typed proposal channel for text-only planners → local speech routes → overlay and **Show me** → workspace surfaces → measurements and recordings → release 0.3.4.
