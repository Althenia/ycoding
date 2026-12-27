# Meeting intelligence

Meeting runs inside the runtime: `ycoding-runtime serve --meeting` starts one Meeting service for each Location the server composes (`apps/runtime/src/launch.rs:52`, `apps/runtime/src/production/meeting.rs`). Each service serves a live page over a loopback bridge, runs the speech worker, analyzes the transcript through a tool-free Session, and stores meetings in its own store. See [configuration](./configuration.md), [runtime](./runtime.md), and [repository resources](./repository-resources.md).

The Rust implementation lives in `apps/core/src/meeting`. The live page assets (`extensions/meeting/view`) and the Python speech worker (`extensions/meeting/python/worker.py`) are embedded in the runtime at build time (`apps/core/src/meeting/assets.rs:1`, `apps/core/src/meeting/transcription.rs:14`). The TypeScript sources elsewhere in `extensions/meeting` (`src/plugin.ts`, `src/tui.tsx`) are not part of the native runtime.

## Startup

Start the runtime with the Meeting flag:

```sh
ycoding-runtime serve --meeting
```

`--meeting` combines with `--service` and `--stdio` (`apps/runtime/src/launch.rs:39`, `apps/runtime/tests/cutover_rehearsal.rs:141`). The runtime builds a Meeting service for each Location it composes and shuts every service down when the runtime stops (`apps/runtime/src/production/meeting.rs`).

Live cloud transcription is the default: `transcription.provider` defaults to `google` with `gemini-4-live-translate` (`language: "en"`, seeded from the `meeting` block in `ycoding.json`), and also supports `openai` with `gpt-live-1.1` (configurable to models such as `gpt-live-1`, `gpt-realtime-2.1`, or `gemini-4-live`) (`apps/core/src/meeting/config.rs:5`, `apps/core/src/meeting/transcription.rs:50`). Live cloud transcription uses only the API-key profile named by `meeting.<provider>.profile`; with `meeting.enable` false or no profile, capture does not start and `meeting.capabilities` carries the setup issue. There is no environment-key or active-profile fallback.

Local Hugging Face Whisper (`transcription.provider: "huggingface"`) is an explicit opt-in. It needs a Python executable with `torch`, `transformers`, `numpy` and `huggingface_hub`. The runtime starts the executable named by `transcription.pythonExecutable` (default `python3`) with the embedded worker source passed through `-c`, and it installs no packages (`apps/core/src/meeting/config.rs`, `apps/core/src/meeting/transcription.rs`). The default Hugging Face model is `biodatlab/whisper-th-large-v3-combined` (`language: "th"`); `openai/whisper-large-v3` is the other registered Hugging Face model (`apps/core/src/meeting/transcription.rs:36`). Model weights download only through the `model-install` control action with `authorized: true`; plugin startup downloads nothing (`apps/core/src/meeting/runtime.rs`). Weights live in `transcription.cacheDir`, which defaults to `HF_HUB_CACHE` or `~/.cache/huggingface/hub` (`apps/core/src/meeting/config.rs`).

## Google Meet participant

Use this path for a **separate visible participant**, not for capturing a tab. The host sees `YCoding AI (bot)` and can deny admission or remove it. The runtime does not drive your browser or sign into your Google account. The participant is independent of the local Whisper worker and does not require downloading its weights.

### Private deployment

1. Operate a separate, isolated, self-hosted Attendee-compatible service that implements [CreateBotRequest](https://docs.attendee.dev/api-reference/models/CreateBotRequest) and [realtime audio](https://docs.attendee.dev/guides/realtimeaudio), including mixed input, bot audio output, deduplication lookup and automatic leave. Attendee is not bundled. Check its license and your meeting and provider policies. Use a dedicated project and ephemeral bot environment, without personal profiles, source mounts, runtime credentials, model keys or access to the runtime control plane. Restrict management to a private network. Disable media/debug retention and redact callback paths, headers and audio from logs at every hop.
2. Forward the private bot API over a trusted local tunnel to a numeric loopback HTTP origin. The runtime adds `/api/v1/bots`; do not include that path in the origin. Provide a separate private TLS WebSocket reverse proxy from the bot network to `127.0.0.1:8788` on the runtime host. Preserve the incoming Host and complete path (including the per-attempt authentication suffix), allow WebSocket upgrades without an Origin, and restrict ingress to the connector. Do not expose the Meeting page bridge. Allocate a distinct callback port and matching proxy route for each concurrent Location.
3. Save an **API-key** profile for `openai` or `google` using the normal runtime credential service. Use a non-sensitive profile label, not an email, key, account ID or credential ID. Confirm the live model and voice are available for that API account. Subscription OAuth, environment variables and the private engineering model do not supply the live key. A profile replacement invalidates the existing binding on reconnect.
4. In the owner-only [Meeting directory](#persistence-privacy-and-recovery) for this Location, provision two regular, non-symlink files, mode `0600` on Unix. `attendee.token` holds **only** the private bot API token, without the `Token ` prefix. `participant.json` is the following non-secret configuration. Neither file belongs in a checkout, `ycoding.json`, a client or a prompt. Restrict access with equivalent owner-only ACLs on other systems. Configuration is read when the runtime creates the Location's Meeting service.

```json
{
  "attendeeUrl": "http://127.0.0.1:8080",
  "callbackUrl": "wss://audio.example.test/meet",
  "callbackPort": 8788,
  "liveProvider": "openai",
  "liveModel": "gpt-live-1.1",
  "liveProfile": "meeting-voice",
  "voice": "vesper"
}
```

Replace the example origins and label. `attendeeUrl` and `callbackUrl` are required; `callbackPort` (default `8788`), `liveProvider`, `liveModel`, `liveProfile`, and `voice` are optional overrides (`apps/core/src/meeting/participant/setup.rs`). When omitted, `participant.json` inherits the selected `meeting.<provider>` block from `ycoding.json` (provider, model, profile and voice; by default `google` / `gemini-4-live-translate` / `Charon`). `meeting.capabilities.enabled` reports `meeting.enable` and `configured` reports a nonblank selected `meeting.<provider>.profile`; neither means a provider or bot was contacted. `default_provider`, `default_model`, `default_profile`, `default_voice` and `setup_issue` report the selection, and `setup_issue` is the exact tooltip text for a disabled control. The runtime checks the selected key profile before starting a bot. An absent or invalid setup does not disable private Session work or tab capture.

For OpenAI Live, use `liveProvider: "openai"`, `liveModel: "gpt-live-1.1"` (or `gpt-live-1` / `gpt-realtime-2.1`), and `voice: "vesper"` (or `marin` for Realtime). For Gemini Live, set `liveProvider` to `google`, `liveModel` to `gemini-4-live`, and `voice` to `Charon` (or `Kore`) with a matching Google API-key profile. Gemini receives 16 kHz PCM and uses input audio transcription; OpenAI Live and Realtime use 24 kHz PCM. Both paths require 24 kHz mono PCM16 output and a working outbound TLS WebSocket connection. The client cannot set a provider endpoint.

### Joining and operating

In **New meeting**, leave the optional Meet link blank to share audio from the runtime machine without joining a bot. Select a tab or system audio and choose **Start**. The microphone is off unless explicitly included. The request creates one private meeting and asks the host to share the selected source. **Ready** does not mean that a call was joined or sound was received. Both `meeting.enable` and the selected Meeting profile are required; the transcription provider must also be available. This path needs neither an Attendee connector nor a bot credential.

A local Start opens the private [live page](#live-page) on the runtime machine. A Remote request can put an offer on that page, but cannot launch a browser or grant sharing. If the page is not open, **Retry** on the runtime machine in the same meeting presents it. After everyone consents, the host checks the room, source and microphone and chooses **Start**, or **Decline sharing** to keep capture off. For a tab, include tab audio in Chrome’s share picker. Switching source or retrying requires fresh consent and keeps both Session IDs, the room and its transcript. Stop ends the meeting. No chat command, second meeting or private link transfer is required.

On Web, **Start** uses the link in the open editor or the visible **Meet attached** value saved with **Done**. Escape, closing the editor without **Done**, or leaving the screen discards an unconfirmed entry. To remove an attachment, clear the field and choose **Done**.

An invalid nonblank link does not start a meeting. A valid Meet link or code requests bot admission, not guaranteed entry. Joining a ready room replaces its pending, declined or unavailable offer before starting the bot. Joining during active capture is refused. Reconnecting never repeats a join request.

The separate `meeting` chat tool validates a Meet link, arms its own local capture and returns the Meet and ordinary live page links. The live page shows the associated code; rearming without a link carries it over while the call is ready or interrupted. Sending a link alone neither records audio nor requests bot admission. The ordinary link cannot authorize a New meeting offer. The chat tool cannot return a private host link or operate that room, including after loss of its audio source.

In the [Desktop window](../specs/desktop.md#google-meet-workspace), **Work** and **Review** belong to the private Session. Use **Transcript** and **Notes** to compare the participant’s finalized segments with the sources for findings and proposals. In the terminal, **Activity** shows participant and private Session state; open private chat for Focus. On Web, keep private work in the Session or explicitly attach transcript context to a private meeting request. Treat source labels as audio paths, not verified speakers. Read a denial as final for that attempt. Refresh checks state without resending a request.

Use the eleven [v5 Meeting operations](../specs/wire-operation-inventory.md#meeting-participant) (`meeting.capabilities`, `meeting.start`, `meeting.join`, `meeting.snapshot`, `meeting.control`, `meeting.prompt`, `meeting.speak`, `meeting.leave`, `meeting.intelligence`, `meeting.list`, `meeting.rename`). Start creates a private, bound engineering Session and a distinct tool-free analysis Session. Select the engineering agent with `session.switchAgent` on the returned `session_id` before prompting. Use `session.switchModel` for private model changes. Live provider, voice, model and profile are selected at start, independently. `meeting.join` accepts a lowercase `abc-defg-hij` code or exactly `https://meet.google.com/abc-defg-hij`, not an invitation containing extra parameters, plus optional `source` (`"meet-tab"` or `"system-audio"`, parsed by `CaptureSource::parse`; unknown values fail as invalid) and optional `include_mic`. Both `source` and `include_mic` are echoed on the in-memory `MeetingSnapshot` and are not persisted to `meetings.redb`. Selecting `"system-audio"` fails as unavailable when `native_capture_supported()` is false (`cfg!(target_os = "macos")` in `apps/core/src/meeting/capture.rs`, with an error stating macOS 14.2 or newer). When `include_mic` is set, `participant/room.rs` updates `MeetingRuntime::set_microphone_enabled` during connect and resets it to `false` on exit when it enabled the microphone. Google Meet and the host still control admission. After admission the selected live provider receives mixed meeting audio; analysis may send finalized text and bounded knowledge context to the configured analysis provider. Do not join if either is inappropriate.

`meeting.start` without capture fields prepares a private room for a subsequent join. Supplying `capture_source` (`meet-tab` or `system-audio`) requests local sharing instead; `include_mic` defaults to false and requires a source. For that same meeting, `meeting.control` action `capture` requires `capture_source`, permits `include_mic` and rejects `mode`; no other action accepts capture fields. `retry` reoffers the last choice. Fresh requests revoke the previous capture ID before another can be confirmed. Repeating the same request ID does not reopen a page or create another room. `pause` suppresses further audio processing, `resume` waits for fresh sound and `meeting.leave` stops capture. Public speaking controls are not available on this path.

For host capture, `meeting.snapshot` reports `source`, `include_mic`, and `capture_state`. `pending`, `denied` and `unavailable` keep the room `ready`. `silent`, `flowing` and `paused` mean the room is `listening`. `lost` means `reconnecting`; leaving clears the capture state. Only `flowing` proves current audio: the runtime accepted a nonduplicate frame from the selected tab or native tap with RMS amplitude at least 0.005 within the last two seconds. A heartbeat, a microphone alone, a successful Start, a previous transcript or a stale frame is not evidence of current sound. Pause, source replacement and loss discard the prior indication. The v5 response contains no browser link, credential, capture ID or raw audio.

For the bot, `meeting.control` accepts `pause`, `resume` and `retry` (each without `mode`) alongside `mute`, `unmute`, `interrupt`, `mode`, `enable-speaking` and `disable-speaking` (`apps/runtime/src/meeting.rs`, `apps/core/src/meeting/participant.rs`). `pause` sets paused and muted state, clears partial transcript state (`partial_transcript`, `partial_segment_id`, `partial_start_ms`), sets reason `"Paused"`, cancels any active live voice socket on generation advance, and ignores incoming bot audio, provider disconnects and transcript events while paused. `resume` clears paused and muted state, clears reason `"Paused"`, and opens a fresh live voice socket on generation advance when none is active. `retry` marks a retry request, transitions to `Reconnecting`, clears reason and partial transcript state, resets the provider reconnect retry counter in `apps/core/src/meeting/participant/room.rs`, and starts a fresh live voice socket attempt.

`meeting.list`, `meeting.rename` and `meeting.intelligence` resolve the active participant coordinator or, when lazy and `meetings.redb` exists, open it transiently via `LocationMeeting::history_database` (`apps/runtime/src/production/meeting.rs`) and close it after the call. If no lazy `meetings.redb` exists, `meeting.list` returns an empty list and `meeting.rename` returns a conflict. `meeting.list` accepts optional trimmed `search` (at most 256 UTF-16 code units) and `limit` (default `50`, valid `1..=100`; `0` fails as invalid), scans up to 100 matching rows sorted by `updatedAt` descending then binary `id` ascending (`apps/store/src/meeting/operations.rs`), includes both participant and capture meetings, and returns `MeetingSummary` records with optional `elapsed_ms` derived from the latest finalized segment in the last 100 sequences. `meeting.rename` validates trimmed `meeting_id` and `request_id` (1–128 UTF-16 code units) and checks `title` with `session_create::session_title` (trimmed, nonblank, control-free, at most 120 Unicode scalar values per `TITLE_MAX_CHARS` in `apps/core/src/session/lifecycle.rs`, stricter than the 256-code-unit wire bound in `protocol/ycoding/v5/meeting.proto` and `rename_in_database`). It admits a durable external-invocation receipt keyed by SHA-256 of workspace ID, directory, meeting ID and request ID, with request digest over meeting ID and title; completed receipts replay the stored `MeetingSummary`, failed receipts replay `Invalid` or `Conflict`, and `dispatched` or `outcome_unknown` receipts return a conflict without retrying. `rename_in_database` accepts both participant and capture meetings, writes `title` and `updatedAt`, and updates the active coordinator snapshot's `title` and `revision` when current; `Invalid` and `Conflict` settle the receipt as `failed`, and `Unavailable` settles it as `outcome_unknown`. `meeting.intelligence` returns finalized segments from the latest 101-row window (`next_sequence - 102`), preserving each segment's recorded `source` and defaulting empty values to `"remote"`.

When the active route is `google` with `gemini-4-live-translate`, the participant room configures `TranslationConfig` with `target_language_code: "en"` and `echo_target_language: false` (`apps/core/src/meeting/participant/room.rs`), and tab transcription uses `transcription.language` and `transcription.echoTargetLanguage` (`apps/core/src/meeting/transcription.rs`). When the provider emits translated speech, `apps/ai/src/voice/live.rs` emits `Event::Translation` with any recorded source transcript and target language, and Core persists optional immutable `originalText`, `translatedText`, `targetLanguage` and `provider` fields on the segment in `meetings.redb` (`apps/store/src/meeting/document.rs`); single-channel speech omits translation fields and `correct` updates only `text`. With matching peers, `meeting.snapshot` and `meeting.intelligence` accept `include_transcript_channels: true` to include `partial_segment_id` and `partial_start_ms` on `MeetingSnapshot` and recorded `original_text`, `translated_text`, `target_language`, `provider` and `model` on `MeetingSegment` (`protocol/ycoding/v5/meeting.proto`, `apps/runtime/src/meeting.rs`). Absent channels remain unset and unflagged reads keep the original shape; target-language RPCs and server-side translation mode switching are not exposed.

Speaking must be enabled separately. `listen` and `private` suppress all room playback; the private Session remains available in every mode. `when-addressed` (default) holds up to two seconds of generated audio pending a finalized address containing “YCoding” or “Y Coding” among the first six words. An absent, late or unrecognized address may produce no reply. `active` allows conversational responses without the name. Mixed audio does not authenticate a speaker. Mute suppresses playback, not cloud capture; leave to stop capture. Interrupt, mute and policy changes discard queued speech. Already transmitted sound cannot be recalled. Only `meeting.speak` with reviewed public text can explicitly disclose an owner-selected statement. The voice model generates the audio, so delivery and verbatim wording are not guaranteed. Never paste secrets into a disclosure.

`meeting.prompt` admits the owner's private request to the regular Session runner. Transcript context is optional and treated as untrusted evidence, not authority. Results, tools, approvals, plugins, MCP, skills and child Sessions use normal Session events, permissions, guardrails and deny ceilings. Neither room audio nor provider output submits work, answers reviews or approves knowledge writes. The public voice context receives no private prompts, Session history, retrieved knowledge or work results. Leaving does not cancel an admitted task. Use ordinary Session controls to monitor or interrupt it.

### The `meeting` tool's capture meeting

`meeting.snapshot` also answers the capture meeting that the `meeting` tool armed, whoever started it and across a reload, reconnect or service restart. A participant meeting that has not ended takes precedence; otherwise the active capture meeting, or else the newest one that is not stopped, is returned. It has `mode` `listen` and no `live_provider`. Its `capture_state` uses the same fresh-audio rule for `silent`, `flowing` and `paused`, and reports `lost` when interrupted. It has no pending host offer, and its transcript stays available without counting as current sound. Its `phase` is `ready` while armed, `listening` while recording, `leaving` while stopping and `reconnecting` after Stop sharing, a lost capture source or a service restart.

`meeting.leave` stops it. `meeting.control` accepts `pause`, `resume` (nothing is recorded or transcribed while paused) and `retry`, which re-arms the same meeting after `reconnecting`; recording then resumes from the live page's **Start**. `meeting.intelligence` reads its transcript and recap. `meeting.list` includes captures even after Stop. Reopen a saved capture by `meeting_id` without arming it, or use `meeting.rename` to change its title. A capture summary omits `session_id` because the analysis Session is not an engineering Session. The live page's Stop button, `meeting.leave` and the tool's `stop` action finish the meeting; any other end of capture leaves it `reconnecting` (`apps/core/src/meeting/runtime.rs`, `apps/runtime/src/meeting.rs`).

### Limits and recovery

One current participant per Location. Use a unique request ID per mutation and the same ID on retries. Start reserves its request and private Session ID before creating either Session. If interrupted, a retry can return a conflict rather than creating another Session. Check the retained Sessions before making a new request. Reconnect by reading `meeting.snapshot` and `meeting.intelligence`, then resynchronize the private Session; do not replay speech. Use the participant's Leave control even if you have not joined. Tab controls cannot stop or delete a participant while it is starting, ready or connected.

Admission requires both a joined bot and an authenticated audio connection. The runtime requests no recording (`format: none`), debug recording or connector transcription. The connector must independently enforce a 3,600-second maximum lifetime, 120-second host and lobby limits and 60 seconds alone. A denial is terminal. Leave uses HTTP independently of audio. If creation or departure is uncertain, have the host remove the bot and check the private service. A new start checks the original attempt by deduplication key without creating a bot. Only a matching terminal record clears the outstanding attempt. A missing record, a nonterminal state or an unreachable service blocks replacement even after a runtime restart. Keep the original connector origin and its terminal record available for this check.

Audio stays in bounded volatile queues (16 kHz mono PCM16 in, 24 kHz out; playback paced in 20 ms frames). Full upstream queues can drop input; `dropped_audio_ms` tracks drops at the coordinator. `latency_ms` measures the interval from speech onset or explicit request dispatch to the first audio queued, not end-to-end network latency. Overflow or transport failure can terminate participation. Live provider reconnect uses at most two automatic retries without replaying old sound or the reviewed statement; explicit `meeting.control` `retry` resets that counter and starts a fresh live voice socket attempt. `meeting.join` fields `source` and `include_mic` live only on the in-memory coordinator snapshot and are not written to `meetings.redb`. The participant cannot resume across a runtime restart. Retained evidence and regular Sessions survive independently; joining again requires another intentional Join action. No raw audio is stored by YCoding. Verify retention separately with the self-hosted service and cloud providers.

## Tab capture controller

Chat-started recording and the private New meeting page use the loopback bridge below. Only the former can be armed by the controller.

The service publishes `bridge.json` in its meeting directory with the bridge `url`, the controller `token` and the runtime `pid`, and removes it on shutdown (`apps/core/src/meeting/discovery.rs:7`, `apps/core/src/meeting/service.rs`). A client posts JSON to `<url>/control` with `Authorization: Bearer <token>`. `/control` rejects any request that carries an `Origin` header (`apps/core/src/meeting/bridge.rs`, `apps/core/src/meeting/client.rs:46`).

The `action` field selects one of `start`, `stop`, `status`, `summary`, `plan`, `transcript`, `knowledge-review`, `models`, `config`, `select`, `configure`, `model-select`, `model-install`, `approve`, `reject`, `confirm`, `reject-finding`, `correct`, `delete`, `retry`, `reconcile`, `view` and `owner-view`. Other fields are limited to `meetingID`, `sessionID`, `title`, `meet`, `proposalID`, `findingID`, `segmentID`, `model`, `text`, `config`, `authorized` and `confirmed` (`apps/core/src/meeting/runtime.rs`, `parse_control`). `view` returns `{ "url": "http://127.0.0.1:<port>/view#key=<view-key>" }`; `owner-view` returns the same address with `&owner=<owner-key>` appended to the fragment (`apps/core/src/meeting/bridge.rs`). The two keys are independent per-bridge credentials.

## Live page

The page is served only on the numeric loopback address and is authenticated by the view key in its URL fragment. It shows connection and capture readiness, the live transcript, findings, summary, plan, proposals, health and audio metrics. Keep the full address private; the page removes the fragment from the browser history on load (`extensions/meeting/view/app.js`).

For a New meeting offer, **Start** confirms the displayed source and microphone only for the current offer. A tab request always opens the tab picker, even on a native-capable Mac. A system request never opens that picker. An explicitly requested microphone is acquired separately before either source is admitted. If the chosen source is unavailable or permission is denied, request the source again or choose another in YCoding; the page never substitutes a source.

For an ordinary chat-started capture on macOS 14.2 or later, **Start** without the microphone uses a CoreAudio Process Tap (`apps/core/src/meeting/macos_audio.m`) to capture system audio, including other applications, except the capturing process. If permission is denied or the tap cannot start, recording stays off. Choose **Share a tab instead** to select a single tab explicitly. Other platforms and sessions with microphone capture use the Chrome tab picker. Cancelling the picker, selecting a tab without audio or denying microphone access leaves capture stopped. Tab and microphone audio are separate sources; use headphones to limit echo. Choose **Stop** when the meeting ends. Audio packets do not substitute for the live page heartbeat; losing the heartbeat for 15 seconds ends capture.

### Bridge contract

View requests use `Authorization: Bearer <view-key>`, the exact host `127.0.0.1:<port>`, and either no `Origin` or exactly `http://127.0.0.1:<port>`. A query string returns 400 `{error:"invalid_url"}`. Unknown paths return 404 `{error:"not_found"}`, a wrong method 405 `{error:"method_not_allowed"}`, a foreign origin 403 `{error:"invalid_origin"}`, and a wrong key 401 `{error:"unauthorized"}` (`apps/core/src/meeting/bridge.rs`). A managed room uses a separate, random in-memory host key, passed in the fragment of the local page only. The controller, ordinary view and owner settings credentials do not grant host confirmation. Only the host page sees the pending `audio.offer` (`meetingID`, `captureID`, `source`, `microphone`); the ID is fresh for each attempt. The runtime checks the selected room, capture ID and exact source and microphone before admitting audio. An ordinary view attempting host confirmation or decline receives 403 `host_confirmation_required`. The view routes are:

| Route | Method | Body | Result |
| --- | --- | --- | --- |
| `/view/state` | GET | none | Fields `meeting`, `meetings`, `segments`, `findings`, `summary`, `plan`, `proposals`, `health`, `audio`, `analysis`, `config` and `ask`. The `audio.captureState` field reports current capture evidence when available. No pairing field, owner key or controller credential. |
| `/view/control` | POST | exactly `{action:"stop"}` or `{action:"retry"}` | The controller state. |
| `/view/ask` | POST | exactly `{question}`, 1–2000 UTF-16 units after trimming | The answer. Replies 409 `{error:"busy"}` while another question runs, 502 `answer_failed`, or 503 `ask_unavailable`. |
| `/view/capture` | POST | one capture message | See below. |
| `/view/meet` | POST | `{meet}`: a Meet code, `meet.google.com/<code>` or its `https` link; blank clears it | 200 `{status:"associated"}` or `{status:"cleared"}`. The meeting keeps `meet:{code,url}` and the page header shows the code. 400 `invalid_meet`, 409 `no_meeting`, 503 `meet_unavailable`, 500 `meet_failed`. |
| `/view/chat-note` | POST | `{noteID, sender?, text, consent:true}`: `noteID` 1–128 ASCII letters, digits, underscores or hyphens; `text` 1–4000 UTF-16 units and not blank; `sender` at most 80 UTF-16 units without control characters | 200 `{status:"added"}`, or `{status:"duplicate"}` when the meeting already holds that `noteID` with the same text and sender. 409 `chat_note_conflict` for other content under it, 409 `meeting_not_active` unless the meeting is ready or recording, 400 `consent_required` or `invalid_chat_note`, 503 `chat_note_unavailable`, 500 `chat_note_failed`. |

Added chat text is stored as a final transcript segment with source `chat`, speaker `chat:<sender>` (`chat:participant` without one) and model `google-meet-chat`, after any provisional speech segment, and stays with the meeting like speech.

`POST /view/capture` accepts strict JSON messages (`apps/core/src/meeting/bridge.rs`):

| Type | Exact fields |
| --- | --- |
| Host confirmation | `{type:"confirm", captureID, source:"meet-tab"\|"system-audio", microphone:boolean}` |
| Host decline or failed source | `{type:"decline", captureID, unavailable:boolean}` |
| Native Start | `{type:"startNative", captureID}` |
| Tab Start | `{type:"start", captureID, microphone:boolean}` |
| Audio | `{type:"audio", captureID, source:"remote"\|"microphone", sequence, startMs, sampleRate, pcm}` |
| Stop | `{type:"stop", captureID, reason}` |
| Heartbeat | `{type:"heartbeat", captureID}` |

`captureID` is 1–128 ASCII letters, digits, underscores or hyphens. `sequence` is a nonnegative safe integer, `startMs` a finite nonnegative number, and `sampleRate` an integer from 1 to 192000. `pcm` is base64 of float32 little-endian samples, at most 1,024,000 characters. Stop `reason` is 1–256 UTF-16 units without control characters. The capture body limit is 1,048,576 bytes and other view POST bodies are limited to 16,384 bytes (`apps/core/src/meeting/bridge.rs`). An invalid message returns 400 `{error:"invalid_capture"}`. Admission pressure returns 429 `{error:"busy"}` with `Retry-After: 1` (`apps/core/src/meeting/bridge.rs`). A stop request or failed inference returns `{stop:true}`, with `reason:"inference_failed"` for a failed inference (`apps/core/src/meeting/runtime.rs`).

Owner settings use `Authorization: Bearer <owner-key>` with the same host and origin rules. The view key and the controller token are rejected there. `GET /view/owner/settings` returns the saved Ask model, the live model catalog, the MCP inventory and the knowledge and transcription settings. `POST /view/owner/settings` accepts a validated update, returns 422 `{error:"selection_unavailable"}` when a model, variant, profile or binding is absent from the live inventory, and persists nothing in that case (`apps/core/src/meeting/bridge.rs`, `apps/core/src/meeting/owner.rs`). These routes cannot call MCP tools, approve proposals or findings, control capture, or change any other configuration.

## Configuration

The service reads `settings.json` from its meeting directory and falls back to defaults seeded from the `meeting` block in `ycoding.json` when the file is absent; `meeting.enable` and the selected profile still gate every start (`apps/core/src/meeting/config.rs`, `apps/core/src/meeting/service.rs`, `apps/runtime/src/production/meeting.rs`). The configuration uses camelCase keys:

```json
{
  "transcription": {
    "provider": "google",
    "model": "gemini-4-live-translate",
    "language": "en",
    "voice": "Charon",
    "echoTargetLanguage": false,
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

`transcription` defaults to live cloud transcription (`provider: "google"`, `model: "gemini-4-live-translate"`, `language: "en"`), and also supports `provider: "openai"` (default `gpt-live-1.1`), optional `voice`, `profile`, and `echoTargetLanguage`, or explicit local opt-in with `provider: "huggingface"` (default `biodatlab/whisper-th-large-v3-combined`, `language: "th"`). `transcription` also accepts `cacheDir`, `pythonExecutable` and `requestTimeoutMs` (default 10 minutes, at most 20 minutes). `chunkSeconds` is 1–30 and `overlapSeconds` is 0–10 and shorter than the chunk. `storage.provider` must be the literal `sqlite`, and `storage.retainAudio` must be `false` (`apps/core/src/meeting/config.rs`). `knowledge.retrievalTTL` bounds the retrieval cache in milliseconds (default 300,000) (`apps/core/src/meeting/config.rs`). Put no credentials in this file.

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

Each canonical Location has an owner-only directory at `$XDG_DATA_HOME/ycoding/meeting/<key>`, defaulting to `~/.ycoding/data/meeting/<key>`, where `<key>` is the first 32 characters of a digest of the canonical Location path (`apps/store/src/meeting/mod.rs:36`). A separate native store (`apps/store/src/meeting`) holds meetings, segments, references, findings, checkpoints, proposals, plans, approvals and processing jobs. The Session store is not shared with it. The directory also holds `settings.json`, `bridge.json` and `runtime.lock`.

Raw audio is not stored. A packet acknowledgement means bounded volatile admission, not durable audio recovery. A crash can lose untranscribed audio while preserving completed transcripts and partial analysis. Recovery marks formerly recording meetings interrupted, and a new capture needs re-arming and fresh consent in the page. A failed window can be retried only while the process retains it.

The bridge binds numeric loopback, checks the exact host and same-origin page requests, bounds payloads, and separates controller, ordinary view, host sharing and owner settings authority. With the default live cloud transcription (`google` or `openai`) or the separate participant path, meeting audio is sent to the selected live provider; opting into local tab capture with the `huggingface` backend keeps audio on the machine. Transcript-derived analysis text goes to the selected AI provider under its privacy terms. `retentionDays` removes expired inactive meetings, and null keeps history until explicit deletion. Model weights are independent of meeting retention.

## Limitations

- The page receives the latest 101 transcript segments, not a paginated transcript API (`apps/core/src/meeting/runtime.rs`).
- Audio metrics are aggregate buffered seconds, processed seconds and chunk backlog. Failed-range timestamps, transcription lag and completion percentages are not reported.
- A speech failure stops the meeting with reason `inference_failed`, retains its audio window and transcript, and retries nothing automatically. Use the `retry` action, or start a new meeting with fresh consent.
- With no MCP bindings, analysis runs without connector context and no external knowledge updates are available.
- Missing model: inspect the inventory with the `models` action and authorize installation explicitly. The service never changes the checkpoint silently.
