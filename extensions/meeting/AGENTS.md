# Meeting extension guide

`extensions/meeting` holds the two non-Rust parts of Meeting intelligence that the native runtime embeds at build time (the live page in `view/` and the Python speech worker in `python/worker.py`) next to an older TypeScript plugin in `src/` that the native runtime does not load. It must never become a second Meeting implementation: capture admission, the bridge, storage, analysis and every credential belong to `apps/core/src/meeting`.

## Owns

- `view/`: the page-owned capture and review UI served at `/view` ([`view/AGENTS.md`](./view/AGENTS.md), [`view/DESIGN.md`](./view/DESIGN.md)).
- `python/worker.py`, `python/test_worker.py` and `python/requirements.txt`: the transcription worker the runtime starts with `python3 -c` and the embedded source, plus its hash-pinned dependency lock.

It does not own the bridge contract, routes, limits, settings or persistence ([Meeting intelligence](../../docs/meeting-intelligence.md), `apps/core/src/meeting`), nor how Meeting starts (`ycoding-runtime serve --meeting`, `apps/runtime/src/production/meeting.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `view/` | Static page assets embedded by `apps/core/src/meeting/assets.rs`. |
| `python/worker.py` | Embedded by `apps/core/src/meeting/transcription.rs` (`include_str!`); decodes float32 PCM, resamples, runs Whisper, and reports missing modules with `requirements.txt` and `transcription.pythonExecutable`. |
| `python/requirements.txt` | Hash-pinned dependency lock (`huggingface-hub`, `numpy`, `torch`, `transformers`, `safetensors`, `tokenizers`, etc.) for an isolated worker environment. |
| `python/test_worker.py` | `unittest` cases for the worker; it imports `worker` from its own directory. |
| `src/` | TypeScript plugin, TUI and bridge client from the earlier edition (`plugin.ts`, `tui.tsx`, `bridge.ts`, `runtime.ts`, `store.ts`, ...). Not compiled into the runtime. |
| `test/` | Bun tests for `src/` and `view/`, plus `test/fixture/stable-meeting`. |
| `script/` | `smoke.ts`, `dev.ts`, `model.ts` for the TypeScript plugin. |
| `package.json`, `bunfig.toml`, `tsconfig.json` | Package `@ycoding-ai/meeting`, outside the root workspaces. |

## Rules

- Change behavior in Rust first. A change to a route, message, limit or setting edits `apps/core/src/meeting` and `docs/meeting-intelligence.md`; do not extend `src/` to match.
- Do not add an import that connects `src/` to the runtime, and do not add a route, credential or configuration key to `view/` that the Rust bridge does not define.
- The worker installs nothing and downloads nothing; the runtime passes its source on the command line, so it must not import a sibling file. Model download happens only through the runtime's `model-install` action with `authorized: true`.
- Audio never leaves the process: `storage.retainAudio` must be `false`. Add no code that writes audio, transcripts or keys to disk or logs from the page or worker.
- The package depends on `workspace:*` packages (`@ycoding-ai/plugin`, `@ycoding-ai/client`, `@ycoding-ai/tui`) and on `catalog:` entries (`@opentui/*`, `zod`) that this repository's root `package.json` does not provide. `bun install` and the package scripts (`test`, `typecheck`, `dev`, `model`) cannot resolve them here; its `.sqlite`, audio and model files are git-ignored.
- TypeScript style: [root `AGENTS.md`](../../AGENTS.md#style).

## Changing it

1. Page change: follow [`view/AGENTS.md`](./view/AGENTS.md); the Rust bridge test is the proof that matters.
2. Worker change: add the failing `unittest` case in `python/test_worker.py`, then edit `worker.py`. If the line-delimited JSON request and reply framing on stdin and stdout changes, update `apps/core/src/meeting/transcription.rs` and `apps/core/tests/meeting_transcription.rs` in the same change.
3. Behavior or contract change: update `docs/meeting-intelligence.md`, and `docs/configuration.md` when a setting changes.

## Checks

```sh
python3 extensions/meeting/python/test_worker.py
cargo test --locked -p ycoding-core --test meeting_bridge
cargo test --locked -p ycoding-core --test meeting_transcription
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
bun run lint
```

The Python tests import `numpy` inside the cases that resample audio, and the worker imports `torch` lazily when it loads a model. The other `apps/core/tests/meeting_*.rs` files (`ask`, `audio`, `config`, `discovery`, `flow`, `history`, `intelligence`, `mcp`, `owner`, `runtime`, `service`, `session`, `store`) cover the rest of the runtime side; run the ones whose behavior you touch. `bun run lint` covers `extensions/meeting/view` only.
