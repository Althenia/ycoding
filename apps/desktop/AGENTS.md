# Desktop guide

`apps/desktop` is the `ycoding-desktop` crate: the macOS application, a GPUI window over a Rust controller that talks to a runtime through `ycoding-client`. It must never become a second runtime, an HTTP forwarder or a store of record; it shows what the backend reports and sends typed, revision-fenced requests.

## Owns

- The controller (`DesktopApplication`), the view state it publishes, the GPUI window and its pages, native menus, notifications and accessibility announcements, preferences, bundled-runtime verification and the update installer.
- Not here: Session behavior and persistence (`apps/core`, `apps/runtime`), wire shapes and transport (`apps/schema`, `protocol/ycoding/v5`, `apps/client`, `apps/moq`) and release workflow (`.github/workflows/release.yml`, `script/build-desktop-release.sh`). The behavior contract is [`specs/desktop.md`](../../specs/desktop.md); visual rules are in [`DESIGN.md`](./DESIGN.md).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/main.rs` | macOS entry point; requires the `Contents/MacOS/ycoding-desktop` bundle layout and picks the preference directory |
| `src/application.rs`, `src/ui.rs`, `src/live_overlay.rs` | `DesktopApplication`, the `Application` trait (`submit(Intent)`, `snapshot()` returning `Arc<State>`, `shutdown()`), and in-memory streaming delta overlay over `ycoding_client::live_deltas::LiveOverlay` |
| `src/runtime.rs` | `CompioHandle` bridging the `compio` controller runtime to GPUI, plus `TaskHandle`, `JoinSet`, `spawn_blocking` and timers |
| `src/backend.rs`, `src/resources.rs`, `src/connection.rs`, `src/client.rs` | Own and shared backend lifecycle, bundle and runtime verification, connection generations, the `ycoding-client` adapter |
| `src/workspace.rs`, `src/pending.rs`, `src/management.rs`, `src/usage.rs`, `src/folders.rs` | Revision-fenced reads and mutations for Sessions, requests, settings panels, usage and folders |
| `src/atelier.rs` | Pure Atelier model: prompt units, the continuous Board (every unit's lanes and links plus the prompt-to-prompt chronology), column reflow and arrow travel, derived only from reported transcript, Team, captured-change and request state |
| `src/view.rs`, `src/presentation.rs`, `src/preferences.rs`, `src/settings.rs` | Pure view state, theme and display preferences, persisted choices |
| `src/gpui_host.rs`, `src/gpui_host/` | The GPUI window, intent dispatch and per-page hosts |
| `src/timeline.rs` | Pure Timeline model: the continuous chronology of resident units (root thread, subagent lanes that fork and merge, events, gutter offsets), derived only from reported state |
| `src/gpui_host/atelier/timeline.rs`, `src/gpui_host/atelier/living.rs` | Painted Timeline threads and event cards; the landing's living canvas |
| `src/gpui_host/reading.rs` | Reading Room panel controls, captured Changes, Sessions and Timeline selection |
| `src/gpui_host/atelier.rs`, `src/gpui_host/atelier_image.rs` | Atelier workspace chrome, the Board, local Board navigation, the live `Working` row and managed image preview presentation |
| `src/gpui_host/shell.rs`, `src/gpui_host/icons.rs`, `src/gpui_host/motion.rs` | The flat Atelier top bar with the wordmark and BOARD, FOCUS and TIMELINE tabs, the Session switcher sheet, the landing page, text state labels, hand-drawn icons and the motion helpers whose counters prove idle frames request no animation |
| `src/gpui_host/companion_window.rs` | The separate companion window: a card over the selected Session with its latest reply, a follow-up field sent through the main composer and the way back to the main window (D98) |
| `src/gpui_host/glow.rs`, `src/gpui_host/footer.rs` | The processing glow around the composer and the `Working` shimmer (root R24, D96), and the status footer built from reported policy, model, context, cache, Team and shell state (D97) |
| `src/gpui_view.rs`, `src/gpui_view/`, `src/gpui_input.rs` | Rendering of `State` and the native text input. `gpui_view/transcript_selection.rs` owns transcript selection, drag auto-scroll, canonical-Markdown copy, link opening and the message overlay; `TranscriptUi` carries its state from `gpui_host.rs` into `transcript()` |
| `src/appkit.rs`, `src/attention.rs` | AppKit calls GPUI lacks (menus, user notifications, VoiceOver announcements) and the scoped, deduplicated attention events behind them |
| `src/keyboard.rs`, `src/shortcuts.rs`, `src/slash.rs`, `src/palette.rs`, `src/commands.rs` | Shortcuts, slash commands and the command palette |
| `src/updates.rs`, `src/updates/` | Release discovery and signed-bundle installation. An installed signed bundle checks once at launch (`application.rs`); `ui::DesktopUpdates::notice` drives the status-footer update item, which opens Settings → Updates and never installs ([in-app updates](../../specs/desktop.md#in-app-updates)) |
| `build.rs` | Generates `ShellPalette` constants from the `DESIGN.md` front matter |
| `tests/`, `examples/` | Integration suites, `appkit_smoke` and the `visual_scene` capture harness |

## Rules

- Dependencies are `ycoding-client`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-protocol` and `ycoding-schema`. Never add `ycoding-core` or `ycoding-runtime`. Async controller work runs on `compio` via `CompioHandle` (`src/runtime.rs`) with runtime-neutral sync primitives (`async-channel`, `futures-channel`, `maitake-sync`) and no direct `tokio` dependency. GPUI, `gpui_platform`, `gpui_macos`, `objc2` and `block2` are macOS-only; the controller modules compile and test on other targets, the window does not.
- The window renders `State` and submits `Intent`. It builds no network request, holds no credential and decides nothing from transcript or event content, which is data ([backend ownership](../../specs/desktop.md#backend-ownership)).
- Every read and non-idempotent mutation carries the connection revision: stale read results never trigger mutations, and uncertain non-idempotent mutations are never retried automatically. Prompt and Cloud Dot thread sends enter a per-session outbox with stable idempotent input IDs, rebind across reconnect, reconcile against reloaded state and retry automatically until admitted ([chat workspace](../../specs/desktop.md#chat-workspace)).
- During reconnect and background refresh, retain last-confirmed read-only Session, rail, Dot thread, companion and page state while keeping mutating controls disabled until the active revision revalidates.
- The backend credential exists only in the Rust connection owner and the spawned child's environment. Keep it out of arguments, preferences, logs, view state and errors.
- Bundled runtime launch goes through the verified manifest in `resources.rs` ([bundle and release](../../specs/desktop.md#bundle-and-release)). Never resolve the runtime through `PATH` or the app executable.
- Display text is redacted and size-bounded before it enters `State`; an event over 16,384 UTF-8 bytes becomes a resync signal.
- Transcript refresh uses `session.snapshot`. On a matching contract, scope conditional claims to the backend origin, Session and source epoch; validate the current cursor chain before replacing previously paged rows. With older peers, retain older paged rows only when the fresh head overlaps on the same Session and source epoch and no compaction checkpoint invalidates that overlap. Reject stale watermarks.
- Find starts on resident turns. A nonempty query follows prepared older transcript cursors serially. Close, clear and Session switch stop further reads; ordinary open still reads only the newest window.
- On MoQ track-mapped runtimes, `NativeClient` subscribes to the persistent `index` track (driving rail, directory, usage, project and attention invalidation from `IndexNotice`s) plus `session/<id>/live` tracks only for the selected Session, distinct active companion owner, and focused child/subagent sessions (falling back transparently to `Scope::Global` on legacy peers). Transient track-local `PublishDone` / `ResyncRequired` faults, a `Limit` refusal and a timed-out or failed Session track subscribe resubscribe only the affected track and emit `IndexResync` or `SessionResync(id)` without entering `Reconnecting`; terminal/rejected Session tracks (`TrackEnded`, `Unauthorized`, `Rejected`) stop resubscribing until deselected while sibling tracks stay live. Live text, reasoning, tool input and tool progress deltas update the active transcript in memory through `live_overlay.rs` (`LiveOverlay`) instead of triggering full `session.snapshot` reloads, and settle immediately on durable boundary events.
- Task index notices refresh the rail. Refresh the selected page only for a matching task, parent or root. Progress and background transitions update the Team page without a conversation read.
- Transcript text segments register their layout during paint and carry a stable per-message key; never key selection by revision or frame. Link activation is never interpreted as a shell command, and the opener refuses executables, application bundles and scripts. The `selection` token comes from `DESIGN.md` through `build.rs`.
- `build.rs` reads `DESIGN.md` and panics when a theme lacks a required role. Edit color tokens in `DESIGN.md` first; `presentation::tests::shell_palette_matches_all_desktop_design_roles` checks each role.
- `tests/keyboard_shortcuts.rs` and `tests/slash_commands.rs` compile `src/keyboard.rs` and `src/slash.rs` with `#[path]`, and `src/application.rs` and `src/connection.rs` include `tests/workspace_support/mod.rs` and `tests/lifecycle_support/mod.rs`. Keep `slash.rs` free of `crate::` imports and `keyboard.rs` dependent only on `crate::slash`.
- The `local-bundle` feature selects the `app.ycoding.desktop.local` preference directory and disables the update installer. The `visual-fixture` feature exists only for `examples/visual_scene.rs`.
- Updates install only from the explicit Settings action for the checked version with the backend disconnected. Use the shared release manifest for both archives and the embedded `script/install.sh` for the matching terminal installation. Never install, disconnect or restart from a notice, a launch check or a test; tests stay synthetic (no `app_root`, no release request).
- Remove unused and dead code in the same change; keep `ycoding-desktop` clean under Clippy and `-D dead_code -D unused`.
- `main` installs the `ycoding-crash` panic hook first (component `desktop`). It records only a fatal main-thread panic, once, and keeps the original panic report and exit behavior; never add panic text, paths or payloads to it ([crash records](../../docs/runtime.md#crash-records)).

## Changing it

Use Daedalus for frontend reviews. Follow the [repository review checks](../../AGENTS.md#design-rules) for R27 and D99 and the palette, strict lint and `gpui_atelier` checks below.

1. Read [`DESIGN.md`](./DESIGN.md) and its `extends` chain before a visual change. Change the rule first, then the view, tests and `DESIGN.md` together.
2. Put controller behavior in the controller modules and test it without a window: `tests/workspace_controller.rs` and `tests/pending_controller.rs` drive `DesktopApplication` through the fake client in `tests/workspace_support/mod.rs`. Add the failing case there first.
3. Put presentation behavior in view state (`ui.rs`, `view.rs`) and prove it with the `src/*_tests.rs` modules, then with a `tests/gpui_*.rs` case that renders through `gpui::TestAppContext`.
4. Fixtures under `tests/fixtures/*.json` are loaded with `include_str!` from `src/`; edit them only with the test that reads them.
5. Update the owning page in the same change: `specs/desktop.md` for controller behavior and limits, `docs/configuration.md` for settings and environment, and the release note for user-visible changes. A wire change starts in `protocol/ycoding/v5`.

## Checks

Run from the repository root; the GPUI suites need macOS.

```sh
cargo test --locked -p ycoding-desktop --test workspace_controller
cargo test --locked -p ycoding-desktop --test pending_controller
cargo test --locked -p ycoding-desktop --test slash_commands --test keyboard_shortcuts
cargo test --locked -p ycoding-desktop --test gpui_shell
cargo test --locked -p ycoding-desktop --lib presentation::tests::shell_palette_matches_all_desktop_design_roles
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-desktop --all-targets -- -D warnings
```

- Replace `gpui_shell` with the `gpui_*` file that covers the page you changed (`gpui_connection`, `gpui_input`, `gpui_navigation`, `gpui_pending`, `gpui_rail`, `gpui_requests`, `gpui_transcript`, `gpui_usage`, `gpui_workspace`).
- Lint a changed design file with `python3 ~/.agents/skills/daedalus/scripts/design_md.py lint apps/desktop/DESIGN.md --strict`.
- For Atelier geometry, build `cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene`, then run `cargo test --locked -p ycoding-desktop --features visual-fixture --test gpui_atelier`.
- Capture the native Focus inspector alone with `cargo run --locked -p ycoding-desktop --features visual-fixture --example visual_scene -- focus-context-expanded <output-directory> 440x1008`. Choose `320xHEIGHT` or `440xHEIGHT` (600–4000 points). `focus-activity`, `focus-review`, `focus-running`, `focus-changes` and `focus-context` take an optional `-expanded` (keyboard focus), `-loading`, `-empty`, `-unavailable` or `-error` suffix. Also use `focus-context-stale`, `focus-activity-waiting` and `focus-review-waiting`. `focus-review-input` requires an active macOS window and permission to capture it. It records the empty field, the filled field and the draft retained after a not-sent result in the fixture window with `/usr/sbin/screencapture` because the Metal image omits AppKit text. It types into the native field and checks that Enter delivers exactly one scoped answer. `focus-journey` traverses the tabs, opens a waiting child with Enter and checks focus and disclosure through a synthetic stream update, reconnect and recovery before work ends. Each scene writes a native PNG and geometry JSON. Choose a height the screen can accommodate. Expanded Context also captures the bottom after scrolling. Expanded Review checks sending, not-sent, explicit retry and unconfirmed results against a synthetic sink. Expanded Changes also opens Scope and View. The journey records Running before, during and after reconnect. Use a fresh output directory for synthetic preferences. The fixture mounts `Desktop::companion_panel` at the specified width, not the shell or its docking logic. Summary and expanded Context captures require the Session policy control to fit; increase the height if needed.
- Capture synthetic scenes with `cargo run --locked -p ycoding-desktop --features visual-fixture --example visual_scene -- <scene> <output-directory>` (scene names are in `examples/visual_scene.rs`; the Atelier scenes include `atelier-default`, `atelier-canvas`, `atelier-sending`, `atelier-model`, `atelier-slash-home` (`/session` with no workspace selected), `atelier-slash-board`, `atelier-slash-timeline`, `atelier-focus`, `atelier-processing` (a running Session with no pending gate: the composer glow and the `Working` row; its manifest records `glow`), `atelier-companion-window` (captures the separate companion window opened over Focus), `atelier-timeline`, `atelier-recovery` (an unavailable Timeline with two pending prompts), `atelier-timeline-v2` (a continuous graph with a finished and a running subagent lane and a pending gate), `atelier-home`, `atelier-home-v2` (landing studio with the living canvas; the fixture clock fixes the greeting hour and now, and a 14 s cycle loops at 70 frames of 200 ms), `atelier-switcher`, `atelier-settings`, `atelier-usage`, `atelier-projects`, `atelier-workspaces`, `atelier-team`, `atelier-sessions`, `atelier-dots`, `atelier-gates` (three pending decisions), `atelier-palette` (the command palette over Focus with one pending gate), `atelier-palette-calm` (the same without a gate) and `atelier-palette-empty` (a query with no match; `atelier-palette` with `--frames` types a query a letter at a time); `visual_scene --timeline-click`, `--first-send`, `--model-apply`, `--composer-paste`, `--landing-slash` and `--landing-click` are opt-in AppKit journeys; append `-motion` to a scene to run it with animations on and record `pulsingWires` in its manifest; add `--frames <count> --frame-ms <ms>` after the viewport to also write `frame-NNN.png` at advancing pulse-clock values (a deterministic clock, never wall time; the pulse period is 2000 ms, so 60 frames at 66.6667 ms loop seamlessly for a GIF); append `-daylight` to any of them for the light theme, and pass a taller viewport such as `1440x2600`, up to 2560×4000, to capture a full page). `cargo run --locked -p ycoding-desktop --example appkit_smoke` checks the native text input.
- Test files sit directly under `tests/` and register by name because the package has no `[[test]]` entries; helper directories (`workspace_support`, `lifecycle_support`, `session_tools`) are modules, not targets. Run `python3 script/rust-workspace-check.py` after adding one.
- Window, VoiceOver and packaged-bundle behavior need a real macOS check; a unit or GPUI test does not replace it. Use no real user preferences, credentials or installed daemon.
