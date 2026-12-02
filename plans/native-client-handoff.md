# Native client parity handoff

Branch `native-client-parity`. It is one squashed commit on `main` 6435125. The Bun TUI and Bun Desktop are still the reference, and both stay in the repo until full parity. Nothing is merged, tagged or published.

## Verifying parity

Rust tests replay keys into `App` and compare the frames cell by cell (text, fg, bg, bold) with Bun oracle captures. The captures are generated into `rust/crates/tui/tests/fixtures/` by `script/tui-oracle-fixtures.sh` from the capture scripts in `packages/tui/test/oracle-capture/*.capture.ts`. They freeze the wall clock, pin spinners to their first frame, deliver the Session record after the Session route mounts, and wait for the fixture network to settle, so a re-capture is byte-identical. A Rust oracle test whose fixture is missing fails and names the script.

## Done

### TUI (oracle-matched)

- Session screen: header, composer, footer and leader hints.
- Session rail: docked and overlay layouts, with the session, context, goal, todo and MCP sections.
- MCP servers dialog (`/mcps` and the palette): list, connect/disconnect toggle with the per-row loading state, the failed-server error view with scroll and OSC 52 copy, and empty and filtered states. Authorization (`needs_auth`) shows Bun's unavailable-method toast, because the native client has no integration OAuth flow.
- Slash completion menu in a session.
- Command palette.
- Agent picker (`⌃x a`), Tab agent cycling, pending `→ Agent` in the header, and `session.switchAgent` before send.
- Session actions: rename, compact, undo (pages older history), redo, share, goal toggle, `/goal`, and `/defer`.
- Fork session picker.
- Subagent picker (↓ at the end of the draft, `⌃x ↓`) with its Subagents, Shell and Side chats tabs: tab switching, key navigation, attach, pin, cancel (`⌃x k`), answer (`r` opens the child), recovery continue (`⇧c`), older and newer pages, and the empty and loading states. The rail Subagents section reads the same page.
- Model cycles: recent, favorite and variant (F2, shift+F2, `⌃t`), using Bun's `model.json`.
- Provider usage route: overview, quota, the report tabs, and the group/range/filter dialogs. 40 fixtures.
- Projects: list, new, settings, members and delete. Manage workspaces: list, delete copy and forget.
- Transcript:
  - user bubbles and receipts, assistant markdown, reasoning;
  - tool rows, plus exploration groups, edit/patch blocks and file changes;
  - running states, notices, skill rows, switch rows and shell rows;
  - history labels, and the provider-error header;
  - syntax highlighting of fenced code blocks (`transcript-code-*`, `transcript-data-*`).
- `/diff` viewer: file tree, patch order and syntax-highlighted patch lines (`history-diff-*`).

### Desktop

All of this is logic tested on Linux:
- Command palette model.
- Shortcuts and key input.
- Composer completion: built-ins, then backend commands, then skills.
- Rail filters and pin, the "N loaded · more" footer.
- Session list width and collapse saved to `layout.json`.
- Connection banner with Retry and Open Settings.

The AppKit wiring in `appkit.rs` exists. Its first macOS build showed two errors, which are now fixed. It has not been rebuilt since, and nothing has been run in the app.

## Gaps, in priority order

1. **Desktop on macOS.** Rebuild, then check in the app: the palette (Cmd+K / Ctrl+P), completion, rail resize and collapse, the banner, and the pin note. Linux cannot compile `appkit.rs`, because the ring and aws-lc-sys build scripts need the macOS SDK.
2. **Settings (`tui.json`) in both native clients.** Decided: share core's JSONC module (`rust/crates/core/src/resources/config/jsonc.rs`; it depends only on `ycoding-schema`). Move it to `ycoding-schema` as `pub mod jsonc` with `pub fn parse` and `pub fn modify`, then add the readers to the clients. This unblocks keybinding overrides, Projects notifications and themes. It is not started, because the move has no consumer yet.
3. **TUI subagent picker leftovers.** The picker matches the `actions-subagents-*` fixtures, which cover only empty tabs. Still missing: the `c` task cost dialog, `n` new side chat (BTW creation), `⌃x k` kill from the Shell tab, and oracle fixtures for populated subagent, shell and side chat rows and for the rail Subagents section.
4. **TUI MCP servers dialog OAuth.** The dialog is oracle-matched; browser authorization for `needs_auth` servers still needs the integration OAuth flow.
5. **TUI transcript:**
   - Syntax highlighting (`highlight.rs`) runs tree-sitter 0.25.10 with Bun's grammar versions and highlight queries and parses UTF-16 like web-tree-sitter, so error recovery matches. It covers TypeScript, JavaScript, Markdown (with inline and fenced-code injections), Rust, Python, Bash and JSON. Bun also highlights Zig and the languages it downloads at runtime (Go, C, C++, Java, YAML, TOML, CSS, HTML and others in `packages/tui/src/parsers-config.ts`); the native TUI shows those as plain text. Bun's `diff` query does not compile against its grammar, so diff fences stay plain in both.
   - Transcript code blocks draw colour and bold only; the `/diff` viewer also draws italic and underline.
   - Expanded file changes use Bun's split `<diff>` view with highlighting when the diff area is at least 100 columns (DESIGN T3). The native TUI only has the unified view, which Bun leaves unhighlighted. Edit and ApplyPatch `<diff>` blocks are also missing. Both can reuse `highlight::lines`.
   - Inline diff expansion and click-to-expand.
   - Shell result summaries.
   - Question, Todowrite and Execute renderers.
   - Compaction fixtures.
   - Check that the event loop redraws on a timer so the spinners animate.
6. **TUI rail:** the swarm rows of the subagents section, and a scrollbar when the rail overflows. Bun does not mount its Skills rail section (`SkillsRailContent` is absent from `plugin/builtins.ts`), so the native rail has none. **Home screen:** the slash popup.
7. **Projects and Workspaces:**
   - Lists don't scroll.
   - Retry Project creation is missing.
   - Live refresh sees only the open session's events.
   - Workspace failures use the status line instead of toasts.
8. **Usage:** the stats graph and incidents tabs, the details dialog, mouse support, dialogs below 100 columns, and an end-to-end test for `⌃x ⇧u`.
9. **Desktop:**
   - Shortcuts editor and saved overrides.
   - Themes, companion, and archive/unarchive/delete.
   - Team inside a session.
   - Projects member workflows.
   - Management panels.
   - @-mentions.
10. **Rest of the Bun slash catalog and dialogs.** See `plans/native-client-parity.md`.
11. **Remove the Bun TUI and Desktop** entry points and packaging, but only once every flow above matches.

## Unfinished work not on this branch

Four agents were stopped partway, and none of their partial work is on this branch. Each worktree is local to the cloud session and is lost when it ends:
- `/home/user/wt-desktop` (branch `parity-desktop`): Desktop slice 4.
- `/home/user/wt-usage` (branch `parity-usage`): usage mouse clicks.
- `/home/user/wt-projects` (branch `parity-projects`): home-screen slash popup.
- `/home/user/wt-transcript` (branch `parity-transcript`): its finished commits are already on this branch; nothing extra is known to be there.

## Commands

Offline tests. Run them from `rust/`. Use toolchain 1.98.0, and have protoc installed.

```
cargo test -p ycoding-tui -p ycoding-desktop
cargo clippy -p ycoding-tui -p ycoding-desktop --all-targets
```

To generate the Bun oracle, run every capture script one at a time with `TZ=UTC` into an emptied fixtures directory:

```
script/tui-oracle-fixtures.sh
```

To re-capture one script, run `TZ=UTC bun test ./test/oracle-capture/<name>.capture.ts` from `packages/tui`. Running the directory matches no tests.

macOS build and launch, on Apple Silicon:

```
git fetch origin && git checkout native-client-parity
cd rust && cargo build -p ycoding-runtime -p ycoding-tui -p ycoding-desktop
./target/debug/ycoding-tui
./target/debug/ycoding-desktop
```

The TUI starts its own private runtime. On Linux this was checked by launching it and by the `private_startup` test. Desktop's private-runtime launch has not been verified, because it needs macOS.
