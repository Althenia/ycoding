# Native terminal client

`ycoding-tui` 0.14.1 runs directly in a Unix terminal. It does not use Bun, Node.js, or an Electron application. Use the `ycoding-runtime` file shipped alongside it for local connections. `ycoding-tui --help` and `ycoding-tui --version` work without a terminal or backend.

```sh
ycoding-tui ~/work/my-project
ycoding-tui --continue ~/work/my-project
ycoding-tui --session ses_… ~/work/my-project
ycoding-tui --workspace wrk_… ~/work/my-project
ycoding-tui --standalone ~/work/my-project
ycoding-tui --server https://backend.example ~/work/my-project
```

The directory defaults to the current directory. `--continue` opens the most recent root Session in that Location; `--session` opens that exact Session only if it belongs to the resolved Location and workspace.

## Connections

- By default, the sibling runtime resolves the service registration path with `--paths`. The terminal checks registered identity against authenticated runtime health. If no service is registered during startup, it starts the bundled runtime in service mode. A version mismatch is eligible for replacement only after the registered instance accepts an authenticated shutdown request for its exact identity. An unconfirmed shutdown does not trigger a replacement. Closing the terminal leaves the managed runtime running.
- `--server` accepts an HTTP(S) origin without a path, embedded credentials, query, or fragment. Set `YCODING_PASSWORD` when that endpoint requires it. There is no local-service fallback. Use HTTPS for a nonlocal endpoint.
- `--standalone` starts only the bundled sibling with `serve --stdio --port 0`, checks the loopback readiness address and authenticated child identity, and keeps the child's stdin pipe open for the terminal's lifetime. It closes that pipe on exit. This mode does not use or change the managed registration and never reconnects to a managed runtime.

During recovery the terminal keeps its composer and transcript visible. It reconnects to the selected connection mode, subscribes to events, and reads a fresh Session snapshot before enabling prompt submission. To reload older history, press Page Up near the top of the loaded transcript. Ctrl+R refreshes canonical reads without replaying writes.

## Keyboard

| Key | Action |
| --- | --- |
| Enter | Send a prompt with steer delivery, or start a Session with the first prompt |
| Ctrl+Q | Queue a follow-up |
| Ctrl+J | Insert a newline in the draft |
| Page Up / Page Down | Scroll the transcript |
| Ctrl+X, L / Ctrl+X, N | List Sessions in this Location / create a new Session |
| Ctrl+X, D | Send with steer delivery |
| Ctrl+X, Q | Inspect pending inputs; `s` steers and `d` withdraws the selected input |
| Ctrl+X, R | Inspect pending decisions; Enter opens the request, Tab chooses an action, and Ctrl+G confirms it |
| Escape, then Ctrl+G | Confirm interruption of the running Session within five seconds |
| Ctrl+X, ? | Open keyboard help |
| Ctrl+C | Exit the terminal |

Request cancellation or rejection affects only the displayed request. Session interruption is separate. The decision editor displays the owning Session and request identifiers. Questions accept a JSON array of answer arrays using the offered labels; Forms accept a JSON object keyed by field name. Home and Session views also list pending Forms for the current Location. Direct child answers are literal text. The runtime validates the reply and remains the authority for every decision.

If a prompt result is uncertain, the terminal keeps the original text and its receipt, and does not retry admission or wake. `/discard-send` returns the receipt text to the composer and clears local send tracking. It does not cancel, undo, or replay backend work. Pasted text enters the editor as text, not as key presses or a slash command. Set `NO_COLOR` to use the terminal's own colors.
