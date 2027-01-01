# TUI guide

`apps/tui` is the `ycoding-tui` crate: the terminal client and the `ycoding` command line. It renders runtime state and sends typed operations through `ycoding-client`; it must never become a place where Session state, execution, storage or recall ranking is decided.

## Owns

- Terminal rendering, input and keymap, dialogs, the composer, transcript presentation, the Session rail, notifications and the decision dock.
- Process startup and runtime discovery (`launch.rs`, `launch/`), and the `service`, `update`, `api`, `decision` and `mcp` subcommands ([executables](../../docs/architecture.md#executables)).
- Not here: durable Session behavior (`apps/core`, `apps/runtime`), wire shapes (`apps/schema`, `protocol/ycoding/v5`) and the transport (`apps/client`, `apps/moq`). The package contract is [`specs/tui-package.md`](../../specs/tui-package.md); visual rules are in [`DESIGN.md`](./DESIGN.md).

## Layout

The crate is one binary (`src/main.rs`) with no library target. The interactive client builds on Unix and Windows; on Windows it runs only against `--server`. The `api`, `decision` and `mcp` subcommands, managed and private runtime launch, `service` and `update` stay `#[cfg(unix)]`.

| Path | Responsibility |
| --- | --- |
| `build.rs` | macOS system speech framework and Swift runtime link options for the CLI |
| `src/main.rs`, `src/launch.rs`, `src/launch/` | Argument parsing, `VERSION`, subcommand dispatch, managed, private or repair runtime startup, `config`, `service` and `update` (`launch/unix/update.rs` embeds `script/install.sh`) |
| `src/updates.rs` | App-scoped terminal release checks, update notice, explicit install confirmation and completion; the embedded installer in `launch/unix/update.rs` owns selection and verification |
| `src/session/destinations.rs`, `src/session/destinations/` | Screen identities, contextual targets and actions for the terminal finder |
| `src/switcher.rs` | Session library, pin and search results, archive, workspace removal and permanent deletion across entry points |
| `src/session.rs` | The `App` state, the event loop, reconnect and prompt submission |
| `src/team.rs`, `src/team_motion.rs` | One current-run roster for the footer, Activity, Running and Team, and its clock-driven figures and state marks |
| `src/session/inspection.rs`, `src/session/inspection/team.rs`, `src/session/inspection/team/panel.rs` | Recorded searches and the Team & shells dialog, including focus, responsive layout and hit targets |
| `src/session/task_control.rs`, `src/session/retirement.rs` | Selected-run actions, pending and uncertain outcomes, and confirmation and receipt checks for finished agents |
| `src/projects.rs`, `src/project_home.rs`, `src/project_views.rs`, `src/project_members.rs`, `src/project_form.rs` | Projects list, selected Project’s outcome brief, Master conversation navigation, roster, settings and creation forms |
| `src/session/member_execution.rs` | Local Master `/sandbox members full_access` and `/sandbox members sandboxed` commands, fresh Project resolution and per-member execution readback |
| `src/meeting.rs`, `src/meeting/` | Meetings (`/meetings`, `/meeting`): `meeting.capabilities` readiness gating for Voice and Meeting, single-Start capture, host and Session activity, cited evidence and explicit speech review. Use the current Location and existing Session composer, not a separate chat or audio client. |
| `src/meeting/engineering.rs`, `src/meeting/engineering/display.rs` | Private project history and evidence. The reader owns scoped selection, forms and correlation for `meeting.review`, `meeting.revise` and `meeting.rename`. The display measures the available page, preserves source text and paints both columns together. |
| `src/meeting/engineering/media.rs` | One cancellable, revision-bound preview for the selected moment. Verify binary results with `ycoding_client::meeting::Preview` before mounting a frame or offering local clip playback. |
| `src/feed.rs`, `src/wire.rs`, `src/transcript.rs` | The `index` and per-Session `session/<id>/live` event tracks (with legacy fallback), JSON field access to client results, the resident transcript, watermark and `LiveOverlay` delta state |
| `src/view.rs`, `src/message.rs`, `src/rail.rs`, `src/chrome.rs` | Frame composition (including the management-page chrome and page names), transcript rows, sidebar and model speed inks |
| `src/sheet.rs`, `src/sheet_view.rs` | The Atelier model derived from resident state (prompt units, Board lanes, sheets and wires, folios, the output-first plan) and its rendering of the active view only: Board (borderless sheets with state bars, unframed gates with plain keyed actions), Focus title, and the region that hosts the Timeline |
| `src/wires.rs` | The pure rasterizer for pending-decision wires: a seeded sweep sampled into braille dots or a 4-connected box-drawing path, and the dash pattern |
| `src/spine.rs` | The Focus Sheet spine: nodes on event rows, the solid thread between them and the flowing live segment, and subagent twigs, painted over blank gutter cells of the visible transcript |
| `src/river.rs` | The Timeline: the ribbon of prompt units (segment widths, state colours, now-cursor) and the selected unit's git-graph lanes (forks, merges, failed caps, nodes, cards), drawn on the desk canvas with one hotspot per segment and node |
| `src/farewell.rs` | The exit banner printed to a terminal stdout after the TUI closes: the wordmark and the `ycoding --session <id>` command that reopens the Session that was open |
| `src/intro.rs` | The landing and sidebar landscapes, animation and motion controls |
| `src/atelier.rs`, `src/home.rs` | Terminal header, index, footer, common page and composer geometry, pointer targets and landing view |
| `src/answer.rs` | Interactive answers (`ycoding-ui` v1 and v2): readable in-place block rows for the transcript, the Explore sheet with keyboard controls, presets, chart summaries and tables, parts, baseline comparison, saved scenarios and undo, and the companion link that opens the exact block on the Web |
| `src/live.rs` | The single work line above the composer and its effective interrupt action. Running counts belong in the footer. |
| `src/ink.rs` | Colour depth tiers (`NO_COLOR`, 16, 256, truecolour) and their quantization, OKLCH blends, gradients, the shimmer band, the eight subagent hues and eased counters |
| `src/text_selection.rs`, `src/message_menu.rs` | Content-anchored transcript selection and canonical copy, and the message action menu |
| `src/terminal.rs`, `src/terminal_text.rs`, `src/style.rs`, `src/theme.rs` | The `Frame` cell model and input decoder, escaping of untrusted text, cell style types, theme resolution |
| `src/ui/` | The iocraft render loop and the only writer of terminal bytes: raw mode, input, resize, canvas diff (`ansi.rs`), Kitty image flush (`images.rs`), CLI update progress bar (`progress.rs`), lifecycle and panic restore, and the Windows console backend (`windows.rs`, with the platform-neutral record translation in `console.rs`) ([rendering contract](../../specs/tui-rendering.md)) |
| `src/graphics/`, `src/pictures.rs`, `src/image_view.rs` | Bounded image decode, Kitty graphics commands and the placement store; the client image cache; the draft attachment tray and image preview |
| `src/attachment.rs`, `src/video.rs`, `src/video/` | Generated image receipts, video status, verified original transfers, poster and explicit player handoff. Check `generated_image_` and `generated_video_` on `--bin ycoding-tui`. |
| `src/operations.rs` | The Running tasks and Team and processes page: agents and shells as one tree with filters, agent and shell detail, project stop, restart, removal and restore. Reads and writes only through runtime operations; removed and stopped sets live for the open app only |
| `src/tool_page.rs`, `src/tool_page/`, `src/session/tool_pages.rs` | The v3 Attach, More tools, voice and meeting menus and the pages for chat location, session management, the goal, side chats, profile and effort, tool details and Cue & Recall, with their key handling. Pages read resident state and act through existing commands and operations |
| `src/files.rs` | The palette-opened files and artifacts browser: workspace tree, conversation artifacts, recorded task files, app results as text, save a copy and open the original. Reads only through runtime operations and holds no file handle |
| `src/undo.rs` | The Undo review: the files the recorded Step snapshots would restore, a second working-diff read before the guarded `session.revert.stage`, and the staged-revert notice. |
| `src/clipboard.rs` | Native clipboard reads and writes through `arboard` |
| `src/dialog.rs`, `src/dock.rs`, `src/decision.rs`, `src/review_dialog.rs` | Dialog panels (centered pickers and the management-page sheet with its list and detail panes), the decision dock and typed decision settlement |
| `src/composer.rs`, `src/composer_editor.rs`, `src/keymap.rs`, `src/palette.rs`, `src/slash.rs` | Prompt editing, key bindings, command palette and slash commands |
| `src/usage/dashboard.rs`, `src/usage/features.rs` | Match Features to the ready dashboard by revision and observation time. Keep Learning outcomes separate from activity and missing readings distinct from zero. Check `usage_features_match_the_prepared_dashboard_and_keep_the_draft` in `terminal_workbench`. |
| `src/usage.rs`, `src/usage/controls.rs` | The Usage page and its incidents; `controls.rs` holds the day charts, the UTC or local time zone saved as `usage.timeZone`, opening the source of a row and retrying a failed read |
| `src/context_page.rs` | The Context page: measured ring, turn history, the five category rows with their children, and the step details |
| `src/manage.rs` | The System overview (`/system`) and Machine manager (`/machines`) pages |
| `src/machine_menu.rs` | The Team page’s machine menu, limited to the connected runtime |
| `src/interaction.rs`, `src/interaction/voice.rs` | Mac window status and the local microphone for an attached grant. Only a fresh press can start listening. A status read or reconnect cannot start the microphone. |
| `src/voice.rs` | Session-local conversational voice controls and device-state presentation; audio and transport belong to `ycoding-client` |
| `src/account.rs` | Account & devices, Sign in, Workspace invitation and Pair a device pages, and the relay enrollment rules shared with `ycoding remote` |
| `src/attention.rs` | Terminal notification dispatch: apply event preferences and content privacy before OSC 9 output. Host authorization and lock-screen presentation belong to the terminal and operating system. |
| `src/controls.rs`, `src/controls/` | Notification settings, meeting defaults and recaps, Machine & pairing, Privacy & permissions and Start YCoding pages; `controls/backend.rs` owns the saved start choice in `cli.json` (`backend`) |
| `src/api.rs`, `src/decision_cli/`, `src/mcp_stdio.rs`, `src/remote_cli.rs`, `assets/cli-surface.json` | Non-interactive subcommands; the JSON file lists the operations `ycoding api` accepts |
| `src/testing.rs`, `src/testing/shell.rs`, `tests/fixtures/` | Panel encoding and fixture lookup. Derive expected shell cells from the reference panels and handoff, never from the current render. |
| `tests/*.rs`, `tests/decision_cli/` | Binary-level integration tests |

## Rules

- Dependencies are `ycoding-client`, `ycoding-crash`, `ycoding-jsonc`, `ycoding-protocol` and `ycoding-schema`. `ycoding-moq` is a dev-dependency for fake peers. Never add `ycoding-core` or `ycoding-runtime`; a client reaches the runtime only through the v5 protocol ([dependency direction](../../docs/architecture.md#dependency-direction)). Async execution runs on `compio` (`compio::runtime::Runtime`) with runtime-neutral sync primitives (`async-channel`, `futures-channel`, `maitake-sync`, `see::sync`) and no direct `tokio` dependency.
- The transcript follows the snapshot rules in [transcript history](../../docs/runtime.md#transcript-history): newest 100 messages (`transcript::PAGE`), the opaque `before` cursor for older pages, events at or below the watermark discarded, `LiveOverlay` delta keying and settlement so late deltas after part, tool, step or execution settlement are ignored immediately, and a resync on explicit loss or source change, never a sequence skip alone ([reconnect trace](../../docs/architecture.md#trace-a-reconnect)). Do not materialize a transcript from an event for a Session that is not resident.
- For a matching contract, transcript reads advertise only cached canonical row or segment revisions scoped to the runtime origin, Session and source epoch. A reconnect revalidates loaded cursor ranges before reapplying them; streamed overlays and optimistic rows are never advertised as canonical.
- Find starts on resident turns. A nonempty query follows prepared older transcript cursors serially. Close, clear and Session switch stop further reads; ordinary open still reads only the newest window.
- A row whose message or part is not resident takes zero terminal lines ([rendering guarantees](../../docs/runtime.md#rendering-guarantees)).
- Pass every runtime-provided string through `terminal_text::safe` or `safe_multiline` before it reaches a `Frame`, so control and bidirectional characters are shown as `\u{..}` escapes.
- A pending permission, guardrail or question wait lives in the client process only. Prompt, command, skill and Cloud Dot thread sends enter a per-session outbox with stable idempotent input IDs, reconcile against reloaded state and retry automatically until admitted; non-idempotent mutations never replay automatically when their outcome is unknown.
- Clean screen switches (`Switch`, `Home`, `Landing`, `Resume`) run in place on the live `Client` and `EventFeed` (`set_sessions` updates only the active/focused `session/<id>/live` tracks while `index` stays subscribed); reconnects preserve last-confirmed execution, project, swarm, branch and usage state while revalidating.
- Opaque overlays replace cells, including their padding. Use `Canvas::opaque` on a populated canvas or the row compositor in `dialog.rs` for a `Frame`. Preserve the visible halves of links, not fragments of wide characters. `Canvas::band` is a tint, not an eraser.
- A task index notice updates the swarm board and invalidates the composer listing for its recorded parent. A question transition alone is not a decision request; use the authoritative task read for its contents.
- The command count follows a verified family's shell notices at once. Coalesce `session.team.shell.list` confirmations after 750 ms of quiet, with at most ten seconds of deferral. Allow one list read in flight and at least 1,010 ms after settlement before the next. Space ordinary refreshes at least 125 ms apart for the first eight seconds after reconnecting. A reply never brings back an ended or deleted command (`src/shell.rs`).
- Show the observed cause of a failed read (`ycoding_client::Error` text: close code, settlement, or refusal type with its typed server `message`), never only `<operation> was not available`. A transient track end or `PUBLISH_DONE` resubscribes only that track (`index` or `session/<id>/live`) on the same connection with bounded backoff on repeated failures while sibling tracks keep delivering; terminal or rejected session tracks (`TrackEnded`, `Unauthorized`, `Rejected`) and per-session stream/subscription errors isolate to that session without resubscribe storms or connection teardown. Only connection loss or a source epoch change shows `Reconnecting…` ([Connections and streams](../../AGENTS.md#connections-and-streams)).
- A settled assistant message that ends a response without text (a failed step, or a clean stop with no subagents or running shells) shows the YCoding signature and the cause or no-answer line once; tool-call steps, running tools, interrupted steps and a running execution stay quiet. `view.rs` keys the transcript layout cache on the closing and waiting flags (`message::tests::settled_reasoning_and_tools_only_response_ends_with_the_answer_header`, `message::tests::waiting_on_background_work_shows_no_empty_answer_until_it_finishes`).
- Remove unused code and dependencies in the same change; keep `ycoding-tui` clean under Clippy and `-D dead_code -D unused`.
- Only `src/ui/` writes escape sequences to the terminal. Images reach the screen as `graphics::Slice` values on a `Line`; never emit Kitty commands elsewhere, and delete only image IDs the process allocated.
- Decisions go through `decision.rs` with the request's own Session and ID. A prompt, a transcript line or a dialog default never answers a request.
- `New Meeting` (`/new-meeting`) is removed; Meet URLs pasted in the normal composer start meetings lazily via the agent `meeting` tool, while `/meetings` and `/meeting` open the Meetings picker. Opening the picker reads readiness from `meeting.capabilities` and host state without starting capture. Disabled Voice, Live Control, and Meeting controls stay visible with `[disabled]` status and verbatim `setup_issue` text and refuse to start. Keep the microphone off by default. With no Meet link, `meeting.start` requests host consent for the selected source. Switch or retry through `meeting.control` on the same meeting and private Session. Only `capture_state` of `flowing` with fresh audio means recording, not Ready or a successful request. A validated link uses `meeting.join` instead. Keep speech off by default and independent of participation mode. Refresh room state after loss, never replay `meeting.start` or speech or promote meeting text to a prompt. Leaving does not stop the private Session. Verify `meeting::tests`, `session::tests::meeting_entry` and `session::oracle::meeting_private_composer_reconciles_a_lost_wake_without_replay_or_cross_session_send`.
- Open Meetings with F6 or `/meetings`. `e` opens Engineering, `i` imports a project recording or saved `yminutes://` package, and `p` opens Passive recording. Enter the runtime device ID, use Tab to move between fields and Left/Right to choose a source and provider. Screen capture requires Google. Do not infer a device, provider or Session. `P` stops a YMinutes recording or resumes an interrupted stop against its original Session, never the current viewer’s. An unknown outcome requires a read before another action. Private Live Translate cannot enable public speech.
- On a saved recap `E` opens the same meeting in Engineering. Inside the reader `/` searches, `n` reads the next page, Page Up/Down scroll the visible evidence and Esc returns by identity. `?` lists current keys. Keep selector and form submission bindings separate. `a` asks privately, Tab selects project files and `x` requests cancellation. Corrections keep the original. Offer `y` confirm, `d` draft and `w` start only for the matching revision and available evidence. `o` opens the linked work Session. Never switch, submit a composer draft, speak, or repeat a write on refresh. Test through `meeting::tests::engineering_` and `controls::tests::meeting_recaps_` with synthetic v5 results and iocraft frames.
- In Engineering, `f` requests a frame, `l` requests a clip and only Space starts or stops local playback. Esc closes the preview first. Drop the transfer, clip and terminal image on navigation, loss of access or disconnect. Do not log, cache, export, launch an opener or turn a media handle into a URL. On a Meet link, Tab selects Participant or Private Copilot. Check the route again after preparation; never substitute another audience or provider. Cover both paths with `meeting::tests::engineering_preview_` and `meeting::tests::engineering_translate_`.
- Unit tests live in `#[cfg(test)]` modules inside `src/` and run with `--bin ycoding-tui`. Panel fixtures in `tests/fixtures/*.panel` and `*.tsv` are expected output: change one only when the displayed result is meant to change, and review the diff cell by cell.
- `assets/cli-surface.json` maps `ycoding api` names to operations; `api.rs` resolves each against `OPERATIONS` and accepts only operations whose roles include `LocalClient`. Keep `coordination.memberExecution` out of the generic CLI, including its canonical-name fallback. Only an explicit local Master TUI command may submit it, using the revision and member count from a fresh `coordination.list`. Never retry the mutation automatically or route its arguments to model admission.
- Do not add a keybinding without an entry in `keymap.rs`; `docs/configuration.md` names that file as the authority for `keybinds`.
- `ycoding update` runs only the installer embedded from `script/install.sh`; never add a second archive, checksum or signature check here or execute a downloaded script. It and `/update` pass an installed Desktop (`YCODING_DESKTOP_APP`, else `~/Applications`) to the installer so Desktop, terminal and runtime move together; only without one do they use `--cli-only`. For a non-migrating same-version update on macOS without `--force`, use its registration-only repair, not a reinstall or service restart. Keep interactive and automatic checks read-only. Restart the service through the newly installed `ycoding service restart`, never in-process, because this process carries the previous `VERSION`.
- `ycoding config <update|restore>` passes its arguments to the bundled sibling `ycoding-runtime config` and keeps its exit code; `ycoding-tui` reads and writes no config file for it. `ycoding update` runs the installed `config update --check` and prints one line when shipped texts differ.
- `ycoding service compact` stops the managed runtime if running, invokes the bundled sibling `ycoding-runtime compact` binary to compact the closed store offline (`CompactionMode::Maximum`), and restarts the service if it was running; `ycoding-tui` never opens or depends on `ycoding-store`.
- `main` installs the `ycoding-crash` panic hook first (component `tui`). It records only a fatal main-thread panic, once, and keeps the original panic report and exit behavior; never add panic text, paths or payloads to it ([crash records](../../docs/runtime.md#crash-records)).

## Changing it

1. Read [`DESIGN.md`](./DESIGN.md) and its `extends` chain before any visual change. Change the rule first, then the code.
2. Write the failing test beside the module you change. For a displayed result, assert a rendered `Frame` (`testing::encode`, `testing::compare`, or the iocraft canvas through `testing::grid`) at the widths the surrounding tests use, for example 110x50 and 80x24.
3. For new subcommand behavior add a case to `tests/operator_cli.rs` or `tests/decision_cli.rs`; for process lifecycle use `tests/private_startup.rs`, and for the repair Session that replaces a failed local start `tests/repair_session.rs` (its command-environment cases run the built `ycoding-runtime` beside the test binary). `tests/operator_peer.rs` covers `api` and `update` against a fake runtime, fake `curl`/`uname` and release archives signed through `script/macos-signing.sh`; the signed cases need the pinned identity and print a skip notice without it.
4. Update the page that owns the behavior in the same change: `docs/runtime.md` for Session and transcript behavior, `docs/configuration.md` for flags, settings and keybinds, `docs/architecture.md` for the command table.
5. Adding a crate dependency or a test file means running the workspace check below and `bun run check:rust-notices` when a third-party crate changes.

## Checks

Run from the repository root:

```sh
cargo test --locked -p ycoding-tui --bin ycoding-tui -- session::workbench_tests:: session::terminal_matrix:: session::tool_pages::detail_acceptance:: switcher::tests::
cargo build --locked -p ycoding-runtime
cargo test --locked -p ycoding-tui --test terminal_workbench
cargo test --locked -p ycoding-tui --bin ycoding-tui session::decision_dock_design_tests
cargo test --locked -p ycoding-tui --bin ycoding-tui -- member_execution member_sandbox sandbox_command_autonomous
cargo test --locked -p ycoding-tui --bin ycoding-tui remote_cli
cargo test --locked -p ycoding-tui --bin ycoding-tui account
cargo test --locked -p ycoding-tui --bin ycoding-tui -- session::team_tests:: session::retirement_tests:: session::recorded_history_tests:: overlay_edges_ team_motion::
cargo test --locked -p ycoding-tui --bin ycoding-tui -- controls meeting::tests saved_machine attention::tests session::tests::notifications_selector
cargo test --locked -p ycoding-tui --test operator_cli
cargo test --locked -p ycoding-tui --test operator_peer
cargo test --locked -p ycoding-tui --test decision_cli
cargo test --locked -p ycoding-tui --test private_startup
cargo build -p ycoding-runtime && cargo test --locked -p ycoding-tui --test repair_session
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-tui --all-targets -- -D warnings
```

- `terminal_workbench` needs the sibling runtime and a private temporary directory. For the atlas, point `YCODING_TUI_LAYOUT` at the approved checklist and `YCODING_TUI_CAPTURE` at a fresh output directory. Use `YCODING_TUI_MATRIX` for hit records from the unit matrix. Keep captures outside the checkout.
- `theme::tests::design_md_tokens_match_the_ycoding_theme` fails when the `DESIGN.md` color tokens drift from the role constants and the daylight table, or a text pair drops below its contrast floor. `sheet::tests` and `session::sheet_tests` cover the Board, Focus Sheet, Timeline, output-first, gate, top bar, status footer and page-chrome rules; every `DESIGN.md` rule, Atelier `T` and restored `S` surface contract, names its own cases. Lint a changed design file with `python3 ~/.agents/skills/daedalus/scripts/design_md.py lint apps/tui/DESIGN.md --strict`.
- Select unit tests by module path, for example `cargo test --locked -p ycoding-tui --bin ycoding-tui theme::tests::unset_and_system_theme_modes_follow_light_terminal_reports -- --exact`.
- Integration tests sit directly under `tests/` and register themselves, because the package has no `[[test]]` entries. Put a new file there, never in a subdirectory, and run `python3 script/rust-workspace-check.py` ([layout rules](../../script/rust_test_layout.py)).
- `tests/private_startup.rs` and `tests/operator_peer.rs` start the real binary and a fake MoQ peer. They run locally and in CI, never against a deployed runtime.
