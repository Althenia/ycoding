# TUI rendering, images and clipboard

Status: Implemented on branch `iocraft-migration` for 0.16.0; not yet released.

This record fixes the boundary contracts for replacing the Ratatui draw path in `apps/tui` with iocraft 0.9.7 and for native terminal images and clipboard attachments. Source wins where it disagrees with this file.

## Pipeline

- The controller (`session.rs`) remains the only owner of `App` state. Terminal input, runtime events and job replies are commands; the controller applies them, then projects an owned, `Send` view model when a paint is due. Input requests an immediate paint. A visible stream delta requests a paint immediately if at least 16 ms have passed since the last draw with pending deltas. Otherwise the burst shares one deadline at the end of that interval. Input can draw pending deltas early, but input alone does not reset the stream deadline. Ready input and feed batches take turns. Each transcript layout retains at most 800 message layouts with a 16 MiB weight limit; eviction can keep a matching message and its height without its rendered rows. An oversized message still renders even when the cache cannot retain it.
- The projection is published through a latest-value cell. The iocraft render loop subscribes to it, so a burst of changes renders once (coalescing). No fixed frame interval runs; an animation arms one deadline only while something animates.
- One iocraft component tree renders every screen, overlay and image. Taffy computes region layout; components draw cells. Terminal bytes come only from the YCoding `TerminalBackend` (`apps/tui/src/ui/backend.rs`): text diff, cursor, title, modes, Kitty graphics and clipboard writes. No other module writes escape sequences to the terminal.
- iocraft skips `write_canvas` when the canvas is unchanged. Images, cursor and title are flushed in `end_frame`, which runs for every frame, so an image-only change reaches the terminal.
- Input is read and decoded by the backend and delivered to the controller as typed keys without loss of Kitty keyboard detail. On Unix, resize arrives from `SIGWINCH` with pixel geometry from `TIOCGWINSZ`.
- The terminal is restored on normal exit, on panic (hook runs before the crash hook's report returns) and on `SIGTERM`, `SIGINT` and `SIGHUP`. Suspend (`SIGTSTP`, external editor) releases and re-acquires every mode.
- On Windows (`apps/tui/src/ui/windows.rs`) raw mode sets `ENABLE_VIRTUAL_TERMINAL_PROCESSING` on `CONOUT$` and `ENABLE_VIRTUAL_TERMINAL_INPUT` on `CONIN$` while clearing line input, echo, processed input and QuickEdit, so the same mode and canvas bytes drive the console. One thread reads `CONIN$` input records only while raw mode is held, turns key characters into the UTF-8 byte stream a Unix terminal sends (`ui/console.rs`) and feeds the same decoder, so keys, mouse and paste decode identically; Ctrl+C arrives as input. Resize comes from window-buffer-size records and a `GetConsoleScreenBufferInfo` check at least every 100 ms, without pixel geometry until the terminal answers the cell-size probe. Original console modes return on normal exit, on panic and on console Ctrl+Break, close, logoff and shutdown events (`SetConsoleCtrlHandler`). A console has no job control, so the suspend key does nothing there.

## Terminal geometry and input

Use the same integer cells for the [Workbench page](../apps/tui/DESIGN.md#layout), text, links, images, cursor and pointer. A page owns only its visible body. Translate both coordinates once, including any local heading rows the outer shell already provides. A covering layer replaces the targets below it. Navigation cannot use hidden rows or empty padding as fallback controls.

A press and release must identify the same current action on the same subject. Reject a drag, resize, changed revision, retired Session or intervening layer. Moving a highlight is not approval. Search never runs a destructive command. Restore the draft, its caret and the reading position on dismissal. Retain the active view across reconnect without reissuing an uncertain operation.

## Images

- Supported inputs: PNG, JPEG, WebP and GIF (animated GIF plays when the terminal supports Kitty animation). The format is sniffed from bytes, never from a filename or MIME claim.
- Limits (checked before and during decode): 20 MiB encoded, 8192 px per side, 64 MiB decoded RGBA per image, 120 GIF frames and 64 MiB of decoded frames, 128 MiB decoded cache, 8 images in the decode queue. Exceeding a limit yields a typed refusal shown as a fallback label; it never panics or stalls input. image-rs `max_alloc` is treated as best effort, so dimensions are validated from the header first.
- Decode and resize run on the blocking pool, never in render. Originals stay untouched; resized variants are derived per target cell box.
- Placement uses Kitty Unicode placeholders: the image is transmitted once (`a=t`, PNG `f=100`, chunked, quiet), a virtual placement is created (`a=p,U=1`), and the component draws placeholder cells. Text over an image (dialogs, toasts, selection) therefore occludes it, and scrolling or clipping moves the cells.
- Image IDs and placement IDs come from a per-process allocator; only those IDs are ever deleted, using `a=d,d=i` (placement) or `d=I` (placement and data). `d=a`/`d=A` are never sent.
- Capability is checked actively with `a=q` plus a device-attributes fence. Without a confirmed reply, images use a half-block fallback drawn from the same bounded thumbnail; text is never sent as graphics.
- Clearing the screen, reconnecting, suspend/resume and terminal resets drop the transmitted set and re-transmit on demand. Eviction is LRU by decoded bytes.
- A `Line` carries image slices (one per image row it shows). The producer marks the slice cells with the conceal attribute; the surface draws an image cell only where that mark survives, so any overlay that repaints a cell (toast, rail, panel) occludes it, and a modal backdrop drops the line's images.
- Views: inline images (fit to width), thumbnails (the draft's attachment tray above the prompt and transcript attachment chips), and a full-screen preview. Preview starts by fitting the image to the available canvas, including scaling small images up without changing their aspect ratio. Original mode shows the image at 1:1, with panning if it exceeds the canvas. The preview keeps the filename and close hint separate from the canvas, and places zoom, fit, original, pan and draft-only shortcuts in the footer. Session attachments load through `session.attachment.read`, at most four at a time per Session.
- Markdown images render inline only for `data:image/...;base64` URIs and `ycoding-attachment://sha256/<hex>` references. `http` and `https` images stay links; the TUI never fetches remote images on behalf of model output.

## Untrusted content

Filenames, URIs, Markdown, tool output and image bytes never control terminal bytes. Text is escaped by `terminal_text::safe`; hyperlinks are emitted only for `http`, `https` and `mailto` URLs that parse, and for local paths that resolve inside the Session Location; every hyperlink target is percent-encoded. Image commands are built from typed fields; the only payload is base64 the backend produced.

## Clipboard and composer

- Reads use `arboard` on macOS, Windows and Linux (files first, then image, then text). A format probe that fails, such as an X11 owner answering `text/uri-list` with another type, does not stop the read: the next format is tried, and the first failure is reported only when no format has content. Images are re-encoded to PNG; file attachments keep their original bytes. No subprocess or scripting bridge is used.
- With Ghostty 1.4 the backend enables paste events (mode 5522). A paste event, `Ctrl+V` and a bracketed paste are each handled exactly once; a paste event reads the local native clipboard, also when the runtime is remote.
- A terminal file drop reaches the focused composer as paste, never as inferred keystrokes. Paste accepts local paths and `file:` URIs, one per line or separated by spaces or tabs. A literal path takes precedence; quotes and Unix backslash escapes can protect spaces. Only a complete list of supported files becomes ordered draft attachments. Mixed or malformed text stays text with normalized line endings. The same type checks and per-file and aggregate byte limits apply as for clipboard files.
- A draft owns text plus ordered attachments with thumbnails; attachments can be previewed and removed. Drafts are kept per Session while switching. Bytes are transferred only on submit, through the existing `session.attachment.upload` chunks (managed) or inline `data:` URIs when under the inline budget. No wire contract changes.

## Acceptance

Each item is observable and has a focused test or a recorded manual run:

1. `cargo tree -p ycoding-tui` lists no `ratatui`, `ratatui-crossterm`, `tui-textarea-2` or `tui-markdown`.
2. Panel fixtures in `apps/tui/tests/fixtures` match the [terminal design](../apps/tui/DESIGN.md) through the iocraft tree. Check both edges of each breakpoint, active hit cells, long input, compact layouts and the 168×48 reference.
3. An image-only change (decode finished, preview zoom) emits Kitty bytes while the text canvas is unchanged.
4. A dialog drawn over an image hides the image cells; closing it restores them without re-transmitting.
5. Deleting or replacing an image emits only deletes for IDs the process allocated.
6. Oversized, truncated and mislabeled images produce a fallback label and no graphics bytes.
7. A filename or URL containing control characters renders escaped and yields no extra escape sequence.
8. `Ctrl+V` with an image on the clipboard adds one attachment; a paste event plus a bracketed paste for the same action add one.
9. Switching Sessions keeps each draft's text and attachments; submit uploads each attachment once and clears only that draft.
10. Exit, panic and `SIGTERM` leave the terminal in cooked mode with the main screen, cursor and default modes restored.
