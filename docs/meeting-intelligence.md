# Meeting intelligence

The `ycoding` executable built from this workspace has no `meeting` command, and the terminal interface has no `/meeting` commands. Meeting runs inside the runtime: `ycoding-runtime serve --meeting` starts one Meeting service for each Location the server composes (`apps/runtime/src/launch.rs:52`, `apps/runtime/src/production/meeting.rs`). Each service serves a live page over a loopback bridge, runs the speech worker, analyzes the transcript through a tool-free Session, and stores meetings in its own store. See [configuration](./configuration.md), [runtime](./runtime.md), and [repository resources](./repository-resources.md).

The Rust implementation lives in `apps/core/src/meeting`. The live page assets (`extensions/meeting/view`) and the Python speech worker (`extensions/meeting/python/worker.py`) are embedded in the runtime at build time (`apps/core/src/meeting/assets.rs:1`, `apps/core/src/meeting/transcription.rs:14`). The TypeScript sources elsewhere in `extensions/meeting` (`src/plugin.ts`, `src/tui.tsx`) are not part of the native runtime.

## Startup

Start the runtime with the Meeting flag:

```sh
ycoding-runtime serve --meeting
```

`--meeting` combines with `--service` and `--stdio` (`apps/runtime/src/launch.rs:39`, `apps/runtime/tests/cutover_rehearsal.rs:141`). The runtime builds a Meeting service for each Location it composes and shuts every service down when the runtime stops (`apps/runtime/src/production/meeting.rs:112`).

Speech recognition needs a Python executable with `torch`, `transformers`, `numpy` and `huggingface_hub`. The runtime starts the executable named by `transcription.pythonExecutable` (default `python3`) with the embedded worker source passed through `-c`, and it installs no packages (`apps/core/src/meeting/config.rs:287`, `apps/core/src/meeting/transcription.rs:606`). The default model is `biodatlab/whisper-th-large-v3-combined`; `openai/whisper-large-v3` is the other registered Hugging Face model (`apps/core/src/meeting/config.rs:5`, `apps/core/src/meeting/transcription.rs:40`). Model weights download only through the `model-install` control action with `authorized: true`; plugin startup downloads nothing (`apps/core/src/meeting/runtime.rs:341`). Weights live in `transcription.cacheDir`, which defaults to `HF_HUB_CACHE` or `~/.cache/huggingface/hub` (`apps/core/src/meeting/config.rs:536`).

### `ycoding meeting`

The `ycoding` executable has no `meeting` command, so a meeting is armed and its page address obtained through the bridge below.

The service publishes `bridge.json` in its meeting directory with the bridge `url`, the controller `token` and the runtime `pid`, and removes it on shutdown (`apps/core/src/meeting/discovery.rs:7`, `apps/core/src/meeting/service.rs:305`). A client posts JSON to `<url>/control` with `Authorization: Bearer <token>`. `/control` rejects any request that carries an `Origin` header (`apps/core/src/meeting/bridge.rs:320`, `apps/core/src/meeting/client.rs:46`).

The `action` field selects one of `start`, `stop`, `status`, `summary`, `plan`, `transcript`, `knowledge-review`, `models`, `config`, `select`, `configure`, `model-select`, `model-install`, `approve`, `reject`, `confirm`, `reject-finding`, `correct`, `delete`, `retry`, `reconcile`, `view` and `owner-view`. Other fields are limited to `meetingID`, `sessionID`, `title`, `proposalID`, `findingID`, `segmentID`, `model`, `text`, `config`, `authorized` and `confirmed` (`apps/core/src/meeting/runtime.rs:28`, `apps/core/src/meeting/runtime.rs:1538`). `view` returns `{ "url": "http://127.0.0.1:<port>/view#key=<view-key>" }`; `owner-view` returns the same address with `&owner=<owner-key>` appended to the fragment (`apps/core/src/meeting/bridge.rs:500`). The two keys are independent per-bridge credentials.

## Live page

The page is served only on the numeric loopback address and is authenticated by the view key in its URL fragment. It shows connection and capture readiness, the live transcript, findings, summary, plan, proposals, health and audio metrics. Keep the full address private; the page removes the fragment from the browser history on load (`extensions/meeting/view/app.js:21`).

Capture runs in the page. The page asks for consent, optionally a separate microphone, and uses Chrome's native tab picker to share the meeting tab's audio. A cancelled picker, a selection without audio, or a denied microphone leaves capture stopped. Tab audio and microphone audio are separate sources; use headphones to limit acoustic echo. Stop explicitly when the meeting ends. The runtime ends a capture whose heartbeat has been missing for 15 seconds (`apps/core/src/meeting/runtime.rs:26`, `apps/core/src/meeting/service.rs:330`).

### Bridge contract

View requests use `Authorization: Bearer <view-key>`, the exact host `127.0.0.1:<port>`, and either no `Origin` or exactly `http://127.0.0.1:<port>`. A query string returns 400 `{error:"invalid_url"}`. Unknown paths return 404 `{error:"not_found"}`, a wrong method 405 `{error:"method_not_allowed"}`, a foreign origin 403 `{error:"invalid_origin"}`, and a wrong key 401 `{error:"unauthorized"}` (`apps/core/src/meeting/bridge.rs:296`). The view routes are:

| Route | Method | Body | Result |
| --- | --- | --- | --- |
| `/view/state` | GET | none | Fields `meeting`, `meetings`, `segments`, `findings`, `summary`, `plan`, `proposals`, `health`, `audio`, `analysis`, `config` and `ask`. No pairing field, owner key or controller credential. |
| `/view/control` | POST | exactly `{action:"stop"}` or `{action:"retry"}` | The controller state. |
| `/view/ask` | POST | exactly `{question}`, 1–2000 UTF-16 units after trimming | The answer. Replies 409 `{error:"busy"}` while another question runs, 502 `answer_failed`, or 503 `ask_unavailable`. |
| `/view/capture` | POST | one capture message | See below. |

`POST /view/capture` accepts strict JSON messages (`apps/core/src/meeting/bridge.rs:640`):

| Type | Exact fields |
| --- | --- |
| Start | `{type:"start", captureID, microphone:boolean, consent:true}` |
| Audio | `{type:"audio", captureID, source:"remote"\|"microphone", sequence, startMs, sampleRate, pcm}` |
| Stop | `{type:"stop", captureID, reason}` |
| Heartbeat | `{type:"heartbeat", captureID}` |

`captureID` is 1–128 ASCII letters, digits, underscores or hyphens. `sequence` is a nonnegative safe integer, `startMs` a finite nonnegative number, and `sampleRate` an integer from 1 to 192000. `pcm` is base64 of float32 little-endian samples, at most 1,024,000 characters. Stop `reason` is 1–256 UTF-16 units without control characters. The capture body limit is 1,048,576 bytes and other view POST bodies are limited to 16,384 bytes (`apps/core/src/meeting/bridge.rs:18`). An invalid message returns 400 `{error:"invalid_capture"}`. Admission pressure returns 429 `{error:"busy"}` with `Retry-After: 1` (`apps/core/src/meeting/bridge.rs:612`). A stop request or failed inference returns `{stop:true}`, with `reason:"inference_failed"` for a failed inference (`apps/core/src/meeting/runtime.rs:686`).

Owner settings use `Authorization: Bearer <owner-key>` with the same host and origin rules. The view key and the controller token are rejected there. `GET /view/owner/settings` returns the saved Ask model, the live model catalog, the MCP inventory and the knowledge and transcription settings. `POST /view/owner/settings` accepts a validated update, returns 422 `{error:"selection_unavailable"}` when a model, variant, profile or binding is absent from the live inventory, and persists nothing in that case (`apps/core/src/meeting/bridge.rs:24`, `apps/core/src/meeting/bridge.rs:471`, `apps/core/src/meeting/owner.rs`). These routes cannot call MCP tools, approve proposals or findings, control capture, or change any other configuration.

## Configuration

The service reads `settings.json` from its meeting directory and falls back to the built-in defaults when the file is absent; there is no top-level `meeting` key in `ycoding.json` (`apps/core/src/meeting/service.rs:334`, `apps/runtime/src/production/meeting.rs:153`). The configuration uses camelCase keys:

```json
{
  "transcription": {
    "provider": "huggingface",
    "model": "biodatlab/whisper-th-large-v3-combined",
    "language": "th",
    "task": "transcribe",
    "device": "auto",
    "chunkSeconds": 15,
    "overlapSeconds": 2
  },
  "streaming": { "enabled": true, "vad": true, "sampleRate": 16000, "maxBufferedSeconds": 60 },
  "vocabulary": { "preserveTechnicalTerms": true, "hints": ["Redis", "PostgreSQL"] },
  "fallback": { "enabled": true, "provider": null, "model": null },
  "analysis": { "model": "inherit", "askModel": "inherit", "incremental": true, "maxCharacters": 32000 },
  "knowledge": { "mcpEnabled": true, "autoApply": false, "requireApproval": true, "bindings": [] },
  "storage": { "provider": "sqlite", "retainAudio": false, "retentionDays": null }
}
```

`transcription` also accepts `cacheDir`, `pythonExecutable` and `requestTimeoutMs` (default 10 minutes, at most 20 minutes). `chunkSeconds` is 1–30 and `overlapSeconds` is 0–10 and shorter than the chunk. `storage.provider` must be the literal `sqlite`, and `storage.retainAudio` must be `false` (`apps/core/src/meeting/config.rs:260`, `apps/core/src/meeting/config.rs:486`). `knowledge.retrievalTTL` bounds the retrieval cache in milliseconds (default 300,000) (`apps/core/src/meeting/config.rs:475`). Put no credentials in this file.

`device` accepts `auto`, `cuda`, `mps` or `cpu`; an unavailable explicit device fails. The speech path is windowed chunk inference, not token-level streaming. Disabling `streaming.enabled` prevents live capture. Voice activity detection is an energy threshold, and the service performs no diarization.

`analysis.model: "inherit"` inherits the source Session's model and profile binding or uses normal model resolution when none is supplied. Overrides use `{providerID, id, variant?, profile?}`. `analysis.askModel` takes the same forms and selects the model for Ask questions only; `inherit` uses `analysis.model`. Incremental and final analysis use the meeting's analysis Session.

## Findings and review

All findings begin unconfirmed. Each finding and proposal cites finalized segment IDs from the supplied evidence, and owners and deadlines are recorded only when they appear verbatim in the evidence. A human records each decision with the `confirm`, `reject-finding`, `approve` and `reject` control actions; a model never confirms a finding or authorizes a write (`apps/core/src/meeting/intelligence.rs:30`, `apps/core/src/meeting/intelligence.rs:374`). `correct` preserves the raw segment, audits the correction and invalidates dependent confirmations and proposals. Remote audio is a mixed stream with unknown speaker identity, and microphone audio identifies a source, not a person.

Analysis uses one dedicated Session through tool-free generation. Its input is a bounded evidence batch and a rolling summary. Transcript and MCP content are untrusted data.

## MCP knowledge contract

Configure a server through normal `mcp.servers`, then bind operations explicitly in `knowledge.bindings` as `{server, search, read, write?, enabled?}`. Names are checked against the live Location registry, and tool descriptions never grant authority. A disabled binding, and every binding while `knowledge.mcpEnabled` is false, stays saved and retrieves nothing.

| Operation | Arguments | Response |
| --- | --- | --- |
| Search | `{query, limit: 3}` | `{documents: [...]}` with at most three entries |
| Read | `{id}` | `{id, revision, content}` |
| Replace | `{id, content, expectedRevision}` | An acknowledgement followed by a required read-back |

The writer must advertise required `id`, `content` and `expectedRevision` fields; a server without them leaves the proposal manual. Approval re-reads content and revision, and a stale source blocks the write. Read-back must show the proposed content and a changed revision. A failed write or read-back is uncertain and is never replayed (`apps/core/src/meeting/intelligence.rs:1025`, `apps/core/src/meeting/intelligence.rs:1283`, `apps/core/src/meeting/intelligence.rs:1344`).

## Persistence, privacy and recovery

Each canonical Location has an owner-only directory at `$XDG_DATA_HOME/ycoding/meeting/<key>`, defaulting to `~/.local/share/ycoding/meeting/<key>`, where `<key>` is the first 32 characters of a digest of the canonical Location path (`apps/store/src/meeting/mod.rs:36`). A separate native store (`apps/store/src/meeting`) holds meetings, segments, references, findings, checkpoints, proposals, plans, approvals and processing jobs. The Session store is not shared with it. The directory also holds `settings.json`, `bridge.json` and `runtime.lock`.

Raw audio is not stored. A packet acknowledgement means bounded volatile admission, not durable audio recovery. A crash can lose untranscribed audio while preserving completed transcripts and partial analysis. Recovery marks formerly recording meetings interrupted, and a new capture needs re-arming and fresh consent in the page. A failed window can be retried only while the process retains it.

The bridge binds numeric loopback, checks the exact host and same-origin page requests, bounds payloads, and separates controller, view and owner authority. With the Hugging Face backend, no audio leaves the machine. Transcript-derived analysis text goes to the selected AI provider under its privacy terms. `retentionDays` removes expired inactive meetings, and null keeps history until explicit deletion. Model weights are independent of meeting retention.

## Limitations

- The page receives the latest 101 transcript segments, not a paginated transcript API (`apps/core/src/meeting/runtime.rs:282`).
- Audio metrics are aggregate buffered seconds, processed seconds and chunk backlog. Failed-range timestamps, transcription lag and completion percentages are not reported.
- A speech failure stops the meeting with reason `inference_failed`, retains its audio window and transcript, and retries nothing automatically. Use the `retry` action, or start a new meeting with fresh consent.
- With no MCP bindings, analysis runs without connector context and no external knowledge updates are available.
- Missing model: inspect the inventory with the `models` action and authorize installation explicitly. The service never changes the checkpoint silently.
