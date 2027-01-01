# Crash guide

`ycoding-crash` writes the one-line, bounded record of a fatal panic for the native processes. It must never read, format or store a panic message, location, backtrace, payload, path or any user content.

## Owns

- `install(component, build, channel)`: installs a panic hook that records a panic starting on the installing (main) thread, then calls the previous hook.
- `correlate(run)`: replaces the random run identity with the runtime's diagnostic run ID.
- `Recorder`, `retain`, `log_directory`, `timestamp`: the record format, 16 KiB retention and the per-channel `log/crash.log` location.
- `ensure_private_directory`: the owner-only log directory check that Core's diagnostic logger shares.
- `signals::install(signals, notify)` and `signals::install_with_signal(signals, notify)` (Unix): self-pipe delivery of termination signals for the runtime, TUI, `ycoding decision` and `native-executor`. The handler only calls `write(2)` with the signal byte; a dedicated thread runs `notify` once. Dropping the returned `Handlers` restores default delivery. Callers never use `compio::signal`, whose handler wakes a task from signal context and can abort the process while `std` is spawning a thread.

Where each record lives and what it omits is specified in [Crash records](../../docs/runtime.md#crash-records).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/lib.rs` | Panic hook, record format, retention and log directory |
| `src/signals.rs` | Self-pipe signal helper (Unix) |
| `tests/records.rs` | Format, redaction, once-only, retention, permissions and path rules against a `Recorder` |
| `tests/signals.rs` | Delivers a real signal to the process: the listener thread wakes once, repeated signals during thread spawns do not abort, and drop restores default delivery |
| `tests/process.rs` | `harness = false`; re-runs its own executable with a real hook installed and checks exit codes, the chained hook, one record per fatal failure and no record for contained failures |

## Rules

- The crate depends on no workspace crate and no third-party crate except `libc` on Unix. `script/rust-workspace-check.py` enforces the workspace edge.
- A record carries only the static component, validated build and channel, a validated run, the process ID and a timestamp. Every dynamic value goes through `token`.
- Record only a panic that starts on the installing thread, and only once per process. A reporter failure is swallowed, never printed and never panics; the previous hook always runs.
- The log directory must keep the owner-only checks, and the file is opened without following symlinks.
- `log_directory` must stay equal to `Roots::runtime(...).log` for the same environment and channel. `apps/runtime/tests/crash_records.rs` checks it.

## Changing it

1. Add the failing case to `tests/records.rs` or `tests/process.rs`.
2. Change `src/lib.rs`, then update [Crash records](../../docs/runtime.md#crash-records) and the paths that name the file.
3. Add the entry call to any new native process `main` and name the component in the docs.

## Checks

```sh
cargo test --locked -p ycoding-crash
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-crash --all-targets -- -D warnings
python3 script/rust-workspace-check.py
```
