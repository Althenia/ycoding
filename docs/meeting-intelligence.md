# Meeting intelligence

Use Meetings to check what was said or shown against the project. Open a saved meeting for [private engineering review](#engineering-review), [import a recording](#yminutes-setup), [share audio on the runtime machine](#live-page) or [join Google Meet as a visible participant](#google-meet-participant). Only the participant can speak to the room. A [private voice chat](./runtime.md#conversational-voice) belongs to a Session, not to a meeting.

The runtime owns the meeting history. Reading it does not open a device, call an analysis model or start work. **Private** means the room does not receive your question, project files, findings or work results. Selected providers and configured knowledge servers can receive data; review [what leaves the machine](#persistence-privacy-and-recovery) before choosing a source.

## Startup

The production runtime can start the Meeting service on demand for a Location. To start it as each Location is composed, launch the runtime with:

```sh
ycoding-runtime serve --meeting
```

`--meeting` combines with `--service` or `--stdio`. It does not enable a provider, open a microphone or join a room. Do not start a second runtime against an active store. Use the connected runtime's **Meetings** screen; `ycoding` has no `meeting` subcommand. For a live offer, [configure Meeting](./configuration.md#meeting-capture). For an import, configure the separate YMinutes server below. A missing bot credential is not a reason to install a speech model or change the project Session.

Live cloud transcription defaults to `google` with `gemini-4-live-translate` and English output. Google also supports `gemini-4-live`. The OpenAI default is `gpt-live-1.1`; other [supported live models](../apps/core/src/meeting/transcription.rs) include `gpt-live-1` and `gpt-realtime-2.1`. The `meeting` block in `ycoding.json` seeds the [transcription settings](#configuration). With `meeting.enable` false or no selected profile, `meeting.capabilities` reports a setup issue. Native live transcription needs the named API-key profile; there is no environment-key or active-profile fallback.

Local Hugging Face Whisper (`transcription.provider: "huggingface"`) is an explicit opt-in. It needs a Python executable with the pinned dependencies from `extensions/meeting/python/requirements.txt` (`torch`, `transformers`, `numpy` and `huggingface_hub`). The runtime starts the executable named by `transcription.pythonExecutable` (default `python3`) with the embedded worker source passed through `-c`, and it installs no packages (`apps/core/src/meeting/config.rs`, `apps/core/src/meeting/transcription.rs`). When a required module is absent, the worker returns a `ModuleNotFoundError` naming the missing module, `extensions/meeting/python/requirements.txt` and `transcription.pythonExecutable`. The default Hugging Face model is `biodatlab/whisper-th-large-v3-combined` (`language: "th"`); `openai/whisper-large-v3` is the other registered Hugging Face model (`apps/core/src/meeting/transcription.rs:36`). Model weights download only through the `model-install` control action with `authorized: true`; plugin startup downloads nothing (`apps/core/src/meeting/runtime.rs`). Weights live in `transcription.cacheDir`, which defaults to `HF_HUB_CACHE` or `~/.cache/huggingface/hub` (`apps/core/src/meeting/config.rs`).

## YMinutes setup

YMinutes is an independent Python application on the **runtime machine**. Its local MCP server supplies timestamped evidence, not a summary or a speaking participant. You need a YMinutes checkout with its lockfile, Python 3.13 or newer, `uv`, `ffmpeg` and `ffprobe` on the host. From the YMinutes checkout, prepare the locked environment and check local prerequisites:

```sh
uv sync --frozen
uv run --frozen yminutes doctor
```

The default doctor check does not contact a provider or prove that a device or account can be used. In the runtime's `ycoding.json`, merge this entry into [MCP servers](./configuration.md#mcp). Replace `/absolute/path/to/yminutes` with the absolute path to that checkout, **not** the project containing the recording:

```json
{
  "mcp": {
    "servers": {
      "yminutes": {
        "type": "local",
        "codemode": false,
        "command": ["uv", "run", "--frozen", "--project", "/absolute/path/to/yminutes", "yminutes", "mcp"]
      }
    }
  }
}
```

Leave `cwd` unset. The server runs over stdio from the Session's Location. `--project` selects the YMinutes installation; it does not change which files and packages the server can read. A YCoding live profile does not configure YMinutes. For cloud processing, the YMinutes process needs `OPENAI_API_KEY` for OpenAI or a Google key such as `GEMINI_API_KEY` for Google. Supply credentials through the trusted host environment, never a project file, tool argument, recording path or transcript.

YMinutes scopes packages by the real working directory under `YMINUTES_HOME` (default `~/.yminutes`). Sessions sharing both can see the same packages even when YCoding keeps their [Meeting histories](#persistence-privacy-and-recovery) separate. Use separate directories and private package stores for independent trust domains.

After changing `mcp.servers`, let the Location services restart or be recreated. Check that MCP is enabled, the `yminutes` server is connected and the chosen Session can see its [12 required tools](../specs/plugin-mcp.md#meeting-consumer). An absent server, a changed schema, a hidden tool or a denied source blocks that operation. Do not substitute another server or change a deny. Saved review pages do not require YMinutes to be online.

For [media previews](#preview-a-frame-or-clip), use a matching client and runtime and a YMinutes server that supports `resources/read`. Check for `artifact_read_v1` on the selected `get_screenshot` or `get_clip` result. The tool list and a successful transcript import do not prove that the server can deliver that file. No extra tool, filesystem grant or larger stdio limit is needed.

### Import a recording or package

1. Open an idle, bound root Session in the project. Finish any current capture or participant meeting. Choose **Import recording**. Paths refer to the runtime computer, not the browser or phone.
2. For an existing package, paste its complete `yminutes://<scope>/<id>/package` handle. YCoding checks it against YMinutes in this Location and reads the package without submitting the recording for transcription. For a new recording, enter a canonical project-relative file such as `recordings/review.mp4` and choose **Google** or **OpenAI** explicitly. The chosen service can receive the media. Do not submit a second copy of an active source.
3. Open the returned meeting and check coverage. **Partial** can mean a gap, a partial package or a provisional observation. Gaps count towards coverage, not as quotations. Compare the original text with any supplied translation and target language. No findings are generated merely by importing a package.

If the reply is lost, refresh history in the original project Session. A completed import with the same request ID and input resolves to the saved meeting. **Evidence pending** means the runtime has the package but not all its evidence. Reopen that package in the original Session to finish the same meeting without another transcription. If no handle was saved, check YMinutes status first. An unfinished reservation is not proof the provider failed. Do not change the title or request ID to resend the file.

### Passive capture inputs

Use passive capture for one independent source on the runtime computer. It is not a bot, a tab-sharing offer or a way to open a remote device. Close any active participant or capture first. Do not send a second copy of audio that is already being transcribed.

In the YMinutes environment on that computer, use `yminutes devices` to find the exact device ID. Check the host operating system’s audio capture permissions. With a local project Session open, press `p` in **Meetings**. Enter the ID, use Tab to move between fields and Left or Right to choose the provider and one source: `mic` or `remote` (system or application audio). The live transcription model is `gpt-live-transcribe` for OpenAI and `gemini-transcribe-live-1` for Google. The runtime checks the device, source, provider, model and capture capabilities against the response. YMinutes requires audio for live capture. To review screen evidence, import an authorized recording or package. No microphone is added for a screen request. The [passive request](../specs/wire-operation-inventory.md#engineering-review) sets `record: false` in YMinutes. The provider still receives the selected input and YMinutes can retain text evidence, but there is no recording for a later clip.

Check the returned meeting ID and `recording` state. If the reply is missing, refresh history rather than starting again. On a recognized passive YMinutes card, `P` requests stop or recovery using the original project Session. Remote can request that stop, not start device capture. Check for `imported` on the same ID, then review coverage.

An interruption alone does not prove that the device stopped or that the evidence was saved. Recovery checks the original capture with YMinutes. If it already stopped, the runtime can read the package without sending another stop. If it is still active but the original server connection is gone, check that source on the runtime machine. Do not open another device to recover a transcript.

## Engineering review

In the terminal open **Meetings** (`F6` or `/meetings`). In the meeting workspace, `e` opens engineering review and `i` opens import. Search history by title with `/`, open a meeting with Enter and use `n` for the next page. With a matching runtime, Remote also reads review cards for the selected workspace. If a client reports a contract mismatch, update the peer before trying a review action. The [wire contract](../specs/wire-operation-inventory.md#engineering-review) distinguishes these pages from the short recap.

1. Check the source, coverage and outstanding findings. A moment records a time range and source; for imported evidence it can include a track, precision, languages, flags and source revision. Times refer to that source's timeline, not a shared wall clock. A mixed track does not identify a person. A provisional moment can be displayed but cannot substantiate a finding.
2. Choose **Analyze** (`a`) and ask a focused question, for example “Does the contract still make `data_date` optional?” Include the relevant code, specification or test ranges. Use `api.json#L2-L2` for one line, `src/handler.rs#L20-L44` for a range or a bare relative path for up to the first 80 lines. The runtime checks the current project Session and its read policy. Choose at most 12 ranges, each up to 200 consecutive lines and 4,096 UTF-16 code units. An unavailable, empty or truncated selection is not evidence.
3. Open the finding and compare its cited moments with the original wording and any project excerpts. The project revision is a digest of the selected range and its content, **not a Git commit**. Reopening shows the saved excerpt, not the file as it stands now. Analyze the current selection again after a file changes. An `impact` finding requires a cited project revision. If no range was inspected, do not infer that the implementation was checked.
4. To check what was shown or heard, [preview a frame or clip](#preview-a-frame-or-clip) from that YMinutes moment. Opening a finding does not request media.
5. Correct a finalized moment if necessary. The local revision increases, the original remains available, and confirmations that relied on it need review. A correction does not edit the external package. For imported evidence, run **Analyze** again explicitly. Confirm or reject a finding only after comparing its current evidence.

The tool-free analysis Session receives a bounded batch of finalized moments, a rolling summary, the optional question and selected references. The host treats speech, chat, OCR, code, external documents and generated text as untrusted data. Only inspected project paths can cue [Harness² lessons](./harness.md#delivery). The Session model performs the analysis. A lesson neither supplies evidence nor grants permission.

One analysis owner processes a meeting's batches. A completed inspection with the same question, selected sources and no newer evidence does not need another generation. The job records a batch identity before dispatch and settles it with the results and checkpoint. **Cancel** requests an interruption of the analysis Session. It does not retract data already sent, undo a committed batch, stop capture or cancel linked work.

If the connection drops, read the current job, summary and findings first. A failed or interrupted job can still have a saved checkpoint. If the provider outcome is unknown, check the private analysis Session. The runtime blocks the same unresolved batch rather than sending it again. Do not change the question just to bypass that safeguard.

### Preview a frame or clip

Open the recording's project Session while it is idle. In engineering review, select a YMinutes moment. Requesting a clip does not start playback. Use headphones if other people might hear the selected speaker.

| Client | Request media for this moment | Play or dismiss a verified preview |
| --- | --- | --- |
| Terminal | Tab switches between findings and moments. Enter on a finding opens its cited moments. Press `f` for a frame or `l` for a clip. | Space plays or stops a clip. Stop Voice first. Esc cancels the request or closes the preview. With graphics off, the terminal shows the observation text instead of the frame. |
| Desktop | Choose **View frame** or **Get clip**. | Leave the live room before choosing **Play clip**. Use **Stop playback** or **Close preview**. |
| Remote | Under **Evidence** or **Cited moments**, choose **Get frame** or **Get clip**. | Use the browser's audio controls. **Cancel preview** stops a pending request. **Close preview** releases the media. |

A frame needs an OCR or visual observation with a frame ID. A clip needs a remote or microphone observation on one unmixed track with a positive interval of up to 5 minutes. Both require retained media. A passive source with recording off can supply text, not a preview. The time limit does not guarantee that the file fits. The size limit is **16 MiB** (16,777,216 bytes, inclusive).

A `yminutes://` handle identifies media in its original scope. It is not a playback URL. A [preview request](../specs/wire-operation-inventory.md#meeting-media-previews) names the saved moment and its current local revision. The host checks the original YMinutes evidence separately. A preview requires [bounded resource reads](../specs/plugin-mcp.md#bounded-yminutes-media) and verification of the complete file. Only the requesting client should display or play it. The preview is not part of the room audio or the analysis prompt.

If the moment changes or the connection drops, reopen the current evidence before selecting media again. A client that shows only a handle did not receive a playable preview. Check that the client and runtime both support previews. If the server supplies no read descriptor, update the configured YMinutes checkout on the runtime machine and reconnect it. For missing, expired or oversized media, continue with the transcript or choose a shorter available moment. Do not reimport the recording or request the entire file as a fallback.

### Linked work

Review the proposed scope and acceptance criteria. **Confirm** (`y`) records a decision, not a task. A current, confirmed finding with nonblank criteria can be drafted as a linked root Session. **Draft** (`d`) does not run it. **Start implementation** (`w`) submits the scope, criteria, meeting and finding IDs, cited moment IDs and source revisions as a private Session input. Use `o` to open the linked work. Ordinary Session permissions and guardrails apply. Nothing is spoken to the room.

The meeting quotes the reviewed text as data. A skill name such as `$example` in a finding does not select a skill. You can still choose a skill by typing it in the linked Session.

A correction and **Start implementation** cannot both change the same revision at once. If the correction wins, review the new evidence before starting. If the input was already accepted, the correction does not cancel the work. Check the linked Session to decide whether to stop it.

If a reply is lost, reopen the finding and check its linked Session before retrying. A repeated handoff for the same reviewed finding uses the saved Session link; implementation uses a stable input ID. `pending` means admitted, not completed. Review shows saved edits and shell exit codes from the linked input, including earlier Steps when the final reply contains only text. The read stops at the next user or shell input. A long run can show only part of the evidence. Open the linked Session for the command, full patch and test results. A completed reply is not a passing test. An unavailable link is not evidence that the work never started.

When a correction or new analysis invalidates the reviewed evidence, **Previous work** opens the earlier Session without showing its changes or test results as proof for the new revision. Review the updated sources and criteria, confirm the finding again and draft a new task. The task stays unresolved until you draft it. Use the new draft to start implementation. The original Session and its history remain available in the Session list.

## Google Meet participant

Use this path for a **separate visible participant**, not for capturing a tab. The host sees `YCoding AI (bot)` and can deny admission or remove it. The runtime does not drive your browser or sign into your Google account. The participant is independent of the local Whisper worker and does not require downloading its weights.

### Private deployment

1. Operate a separate, isolated, self-hosted Attendee-compatible service that implements [CreateBotRequest](https://docs.attendee.dev/api-reference/models/CreateBotRequest) and [realtime audio](https://docs.attendee.dev/guides/realtimeaudio), including mixed input, bot audio output, deduplication lookup and automatic leave. Attendee is not bundled. Check its license and your meeting and provider policies. Use a dedicated project and ephemeral bot environment, without personal profiles, source mounts, runtime credentials, model keys or access to the runtime control plane. Restrict management to a private network. Disable media/debug retention and redact callback paths, headers and audio from logs at every hop.
2. Forward the private bot API over a trusted local tunnel to a numeric loopback HTTP origin. The runtime adds `/api/v1/bots`; do not include that path in the origin. Provide a separate private TLS WebSocket reverse proxy from the bot network to `127.0.0.1:8788` on the runtime host. Preserve the incoming Host and complete path (including the per-attempt authentication suffix), allow WebSocket upgrades without an Origin, and restrict ingress to the connector. Do not expose the Meeting page bridge. Allocate a distinct callback port and matching proxy route for each concurrent Location.
3. Save and explicitly select an **API-key** profile for `openai` or `google` using the normal runtime credential service. Use a non-sensitive profile label, not an email, key, account ID or credential ID. Confirm the live model and voice are available for that API account. Subscription OAuth, environment variables and the private engineering model do not supply the live key. A profile named `default` is valid when selected; an omitted profile never chooses the active key.
4. In the owner-only [Meeting directory](#persistence-privacy-and-recovery) for this Location, provision two regular, non-symlink files, mode `0600` on Unix. `attendee.token` holds **only** the private bot API token, without the `Token ` prefix. `participant.json` is the following non-secret configuration. Neither file belongs in a checkout, `ycoding.json`, a client or a prompt. Restrict access with equivalent owner-only ACLs on other systems. The runtime reads the connector settings at Start and checks them again before Join.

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

For a visible participant, Start prepares the live route separately from the private engineering model. Join checks the current Meeting settings, connector, provider, model, voice and selected account before it asks for admission. If the connector changes or the profile is removed, replaced or recreated under the same label, prepare a new meeting. The provider cannot open while the bot is waiting for admission. Pause keeps admission but closes voice; Resume can open a fresh socket only after admission.

The separate `meeting` chat tool validates a Meet link, arms its own local capture and returns the Meet and ordinary live page links. The live page shows the associated code; rearming without a link carries it over while the call is ready or interrupted. Sending a link alone neither records audio nor requests bot admission. The ordinary link cannot authorize a New meeting offer. The chat tool cannot return a private host link or operate that room, including after loss of its audio source.

In the [Desktop window](../specs/desktop.md#google-meet-workspace), **Work** and **Review** belong to the private Session. Use **Transcript** and **Notes** to compare the participant’s finalized segments with the sources for findings and proposals. In the terminal, **Activity** shows participant and private Session state; open private chat for Focus. On Web, keep private work in the Session or explicitly attach transcript context to a private meeting request. Treat source labels as audio paths, not verified speakers. Read a denial as final for that attempt. Refresh checks state without resending a request.

The 13 private [v5 Meeting operations](../specs/wire-operation-inventory.md#meeting-participant) include [review and revision](../specs/wire-operation-inventory.md#engineering-review). Start creates a private, bound engineering Session and a distinct tool-free analysis Session. Select the engineering agent with `session.switchAgent` on the returned `session_id` before prompting. Use `session.switchModel` for private model changes. Live provider, voice, model and profile are selected at start, independently. `meeting.join` accepts a lowercase `abc-defg-hij` code or exactly `https://meet.google.com/abc-defg-hij`, not an invitation containing extra parameters, plus optional `source` (`"meet-tab"` or `"system-audio"`, parsed by `CaptureSource::parse`; unknown values fail as invalid) and optional `include_mic`. Both `source` and `include_mic` are echoed on the in-memory `MeetingSnapshot` and are not persisted to `meetings.redb`. Selecting `"system-audio"` fails as unavailable when `native_capture_supported()` is false (`cfg!(target_os = "macos")` in `apps/core/src/meeting/capture.rs`, with an error stating macOS 14.2 or newer). When `include_mic` is set, `participant/room.rs` updates `MeetingRuntime::set_microphone_enabled` during connect and resets it to `false` on exit when it enabled the microphone. Google Meet and the host still control admission. After admission the selected live provider receives mixed meeting audio; analysis may send finalized text and bounded knowledge context to the configured analysis provider. Do not join if either is inappropriate.

`meeting.start` without capture fields prepares a private room for a subsequent join. Supplying `capture_source` (`meet-tab` or `system-audio`) requests local sharing instead; `include_mic` defaults to false and requires a source. For that same meeting, `meeting.control` action `capture` requires `capture_source`, permits `include_mic` and rejects `mode`; no other action accepts capture fields. `retry` reoffers the last choice. Fresh requests revoke the previous capture ID before another can be confirmed. Repeating the same request ID does not reopen a page or create another room. `pause` suppresses further audio processing, `resume` waits for fresh sound and `meeting.leave` stops capture. Public speaking controls are not available on this path.

For host capture, `meeting.snapshot` reports `source`, `include_mic`, and `capture_state`. `pending`, `denied` and `unavailable` keep the room `ready`. `silent`, `flowing` and `paused` mean the room is `listening`. `lost` means `reconnecting`; leaving clears the capture state. Only `flowing` proves current audio: the runtime accepted a nonduplicate frame from the selected tab or native tap with RMS amplitude at least 0.005 within the last two seconds. A heartbeat, a microphone alone, a successful Start, a previous transcript or a stale frame is not evidence of current sound. Pause, source replacement and loss discard the prior indication. The v5 response contains no browser link, credential, capture ID or raw audio.

For the bot, `meeting.control` accepts `pause`, `resume` and `retry` (each without `mode`) alongside `mute`, `unmute`, `interrupt`, `mode`, `enable-speaking` and `disable-speaking` (`apps/runtime/src/meeting.rs`, `apps/core/src/meeting/participant.rs`). `pause` sets paused and muted state, clears partial transcript state (`partial_transcript`, `partial_segment_id`, `partial_start_ms`), sets reason `"Paused"`, cancels any active live voice socket on generation advance, and ignores incoming bot audio, provider disconnects and transcript events while paused. `resume` clears paused and muted state, clears reason `"Paused"`, and opens a fresh live voice socket on generation advance when none is active. `retry` marks a retry request, transitions to `Reconnecting`, clears reason and partial transcript state, resets the provider reconnect retry counter in `apps/core/src/meeting/participant/room.rs`, and starts a fresh live voice socket attempt.

`meeting.list`, `meeting.rename` and `meeting.intelligence` resolve the active participant coordinator or, when lazy and `meetings.redb` exists, open it transiently via `LocationMeeting::history_database` (`apps/runtime/src/production/meeting.rs`) and close it after the call. If no lazy `meetings.redb` exists, `meeting.list` returns an empty list and `meeting.rename` returns a conflict. `meeting.list` accepts optional trimmed `search` (at most 256 UTF-16 code units) and `limit` (default `50`, valid `1..=100`; `0` fails as invalid), scans up to 100 matching rows sorted by `updatedAt` descending then binary `id` ascending (`apps/store/src/meeting/operations.rs`), includes both participant and capture meetings, and returns `MeetingSummary` records with optional `elapsed_ms` derived from the latest finalized segment in the last 100 sequences. `meeting.rename` validates trimmed `meeting_id` and `request_id` (1–128 UTF-16 code units) and checks `title` with `session_create::session_title` (trimmed, nonblank, control-free, at most 120 Unicode scalar values per `TITLE_MAX_CHARS` in `apps/core/src/session/lifecycle.rs`, stricter than the 256-code-unit wire bound in `protocol/ycoding/v5/meeting.proto` and `rename_in_database`). It admits a durable external-invocation receipt keyed by SHA-256 of workspace ID, directory, meeting ID and request ID, with request digest over meeting ID and title; completed receipts replay the stored `MeetingSummary`, failed receipts replay `Invalid` or `Conflict`, and `dispatched` or `outcome_unknown` receipts return a conflict without retrying. `rename_in_database` accepts both participant and capture meetings, writes `title` and `updatedAt`, and updates the active coordinator snapshot's `title` and `revision` when current; `Invalid` and `Conflict` settle the receipt as `failed`, and `Unavailable` settles it as `outcome_unknown`. `meeting.intelligence` returns finalized segments from the latest 101-row window (`next_sequence - 102`), preserving each segment's recorded `source` and defaulting empty values to `"remote"`.

When the active route is `google` with `gemini-4-live-translate`, the participant room configures `TranslationConfig` with `target_language_code: "en"` and `echo_target_language: false` (`apps/core/src/meeting/participant/room.rs`), and tab transcription uses `transcription.language` and `transcription.echoTargetLanguage` (`apps/core/src/meeting/transcription.rs`). When the provider emits translated speech, `apps/ai/src/voice/live.rs` emits `Event::Translation` with any recorded source transcript and target language, and Core persists optional immutable `originalText`, `translatedText`, `targetLanguage` and `provider` fields on the segment in `meetings.redb` (`apps/store/src/meeting/document.rs`); single-channel speech omits translation fields and `correct` updates only `text`. With matching peers, `meeting.snapshot` and `meeting.intelligence` accept `include_transcript_channels: true` to include `partial_segment_id` and `partial_start_ms` on `MeetingSnapshot` and recorded `original_text`, `translated_text`, `target_language`, `provider` and `model` on `MeetingSegment` (`protocol/ycoding/v5/meeting.proto`, `apps/runtime/src/meeting.rs`). Absent channels remain unset and unflagged reads keep the original shape; target-language RPCs and server-side translation mode switching are not exposed.

Speaking must be enabled separately. `listen` and `private` suppress all room playback; the private Session remains available in every mode. `when-addressed` (default) holds up to two seconds of generated audio pending a finalized address containing “YCoding” or “Y Coding” among the first six words. An absent, late or unrecognized address may produce no reply. `active` allows conversational responses without the name. Mixed audio does not authenticate a speaker. Mute suppresses playback, not cloud capture; leave to stop capture. Interrupt, mute and policy changes discard queued speech. Already transmitted sound cannot be recalled. Only `meeting.speak` with reviewed public text can explicitly disclose an owner-selected statement. The voice model generates the audio, so delivery and verbatim wording are not guaranteed. Never paste secrets into a disclosure.

`meeting.prompt` admits the owner's private request to the regular Session runner. Transcript context is optional and treated as untrusted evidence, not authority. Results, tools, approvals, plugins, MCP, skills and child Sessions use normal Session events, permissions, guardrails and deny ceilings. Neither room audio nor provider output submits work, answers reviews or approves knowledge writes. The public voice context receives no private prompts, Session history, retrieved knowledge or work results. Leaving does not cancel an admitted task. Use ordinary Session controls to monitor or interrupt it.

The Google `gemini-4-live-translate` participant requires **Private Copilot** with speaking off. Join rejects other modes. Enabling speech or submitting reviewed text cannot override that restriction. For public conversation choose a speaking model such as `gemini-4-live` instead.

Live Translate needs a completed, uninterrupted turn that is not marked in progress. Only a channel the provider marks finished can supply evidence. A translation does not prove the original wording. GPT-Live input deltas can supply preview text, not saved quotes. Output completion, a quiet interval and a closed socket never confirm input. If the provider leaves text unconfirmed, check the capture error and retained transcript before deciding whether to retry.

### The `meeting` tool's capture meeting

`meeting.snapshot` also answers the capture meeting that the `meeting` tool armed, whoever started it and across a reload, reconnect or service restart. A participant meeting that has not ended takes precedence; otherwise the active capture meeting, or else the newest one that is not stopped, is returned. It has `mode` `listen` and no `live_provider`. Its `capture_state` uses the same fresh-audio rule for `silent`, `flowing` and `paused`, and reports `lost` when interrupted. It has no pending host offer, and its transcript stays available without counting as current sound. Its `phase` is `ready` while armed, `listening` while recording, `leaving` while stopping and `reconnecting` after Stop sharing, a lost capture source or a service restart.

`meeting.leave` stops it. `meeting.control` accepts `pause`, `resume` (nothing is recorded or transcribed while paused) and `retry`, which re-arms the same meeting after `reconnecting`; recording then resumes from the live page's **Start**. `meeting.intelligence` reads its transcript and recap. `meeting.list` includes captures even after Stop. Reopen a saved capture by `meeting_id` without arming it, or use `meeting.rename` to change its title. A capture summary omits `session_id` because the analysis Session is not an engineering Session. The live page's Stop button, `meeting.leave` and the tool's `stop` action finish the meeting; any other end of capture leaves it `reconnecting` (`apps/core/src/meeting/runtime.rs`, `apps/runtime/src/meeting.rs`).

### Limits and recovery

One current participant per Location. Use a unique request ID per mutation and the same ID on retries. Start reserves its request and private Session ID before creating either Session. If interrupted, a retry can return a conflict rather than creating another Session. Check the retained Sessions before making a new request. Reconnect by reading `meeting.snapshot` and `meeting.intelligence`, then resynchronize the private Session; do not replay speech. Use the participant's Leave control even if you have not joined. Tab controls cannot stop or delete a participant while it is starting, ready or connected.

Admission requires both a joined bot and an authenticated audio connection. The runtime requests no recording (`format: none`), debug recording or connector transcription. The connector must independently enforce a 3,600-second maximum lifetime, 120-second host and lobby limits and 60 seconds alone. A denial is terminal. Leave uses HTTP independently of audio. If creation or departure is uncertain, have the host remove the bot and check the private service. A new start checks the original attempt by deduplication key without creating a bot. Only a matching terminal record clears the outstanding attempt. A missing record, a nonterminal state or an unreachable service blocks replacement even after a runtime restart. Keep the original connector origin and its terminal record available for this check.

Audio stays in bounded volatile queues (16 kHz mono PCM16 in, 24 kHz out; playback paced in 20 ms frames). Full upstream queues can drop input; `dropped_audio_ms` tracks drops at the coordinator. `latency_ms` measures the interval from speech onset or explicit request dispatch to the first audio queued, not end-to-end network latency. Overflow or transport failure can terminate participation. Live provider reconnect uses at most two automatic retries without replaying old sound or the reviewed statement; explicit `meeting.control` `retry` resets that counter and starts a fresh live voice socket attempt. `meeting.join` fields `source` and `include_mic` live only on the in-memory coordinator snapshot and are not written to `meetings.redb`. The participant cannot resume across a runtime restart. Retained evidence and regular Sessions survive independently; joining again requires another intentional Join action. No raw audio is stored by YCoding. Verify retention separately with the self-hosted service and cloud providers.

## Tab capture controller

Chat-started recording and the private New meeting page use the loopback bridge below. Only the former can be armed by the controller.

The service publishes `bridge.json` in its meeting directory with the bridge `url`, the controller `token` and the runtime `pid`, and removes it on shutdown ([discovery](../apps/core/src/meeting/discovery.rs), [service](../apps/core/src/meeting/service.rs)). A [client](../apps/core/src/meeting/client.rs) posts JSON to `<url>/control` with `Authorization: Bearer <token>`. The [bridge](../apps/core/src/meeting/bridge.rs) rejects any `/control` request that carries an `Origin` header.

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

The service reads `settings.json` from its meeting directory and falls back to defaults seeded from the `meeting` block in `ycoding.json` when the file is absent; `meeting.enable` and the selected profile gate live capture offers, not access to saved review pages (`apps/core/src/meeting/config.rs`, `apps/core/src/meeting/service.rs`, `apps/runtime/src/production/meeting.rs`). The configuration uses camelCase keys:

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

Live transcription checks the explicitly selected profile at initialization and before sending each nonempty audio window. A changed credential or account generation invalidates that choice, even if the profile label is unchanged. A failed window is not automatically sent to another cloud provider. An explicitly configured local Hugging Face fallback can process it. Read the reported provider and model to see which route supplied the segment.

`device` accepts `auto`, `cuda`, `mps` or `cpu`; an unavailable explicit device fails. The speech path is windowed chunk inference, not token-level streaming. Disabling `streaming.enabled` prevents live capture. Voice activity detection is an energy threshold, and the service performs no diarization.

`analysis.model: "inherit"` inherits the source Session's model and profile binding or uses normal model resolution when none is supplied. Overrides use `{providerID, id, variant?, profile?}`. `analysis.askModel` takes the same forms and selects the model for Ask questions only; `inherit` uses `analysis.model`. Incremental and final analysis use the meeting's analysis Session.

## Findings and review

The [extraction parser](../apps/core/src/meeting/intelligence.rs) accepts a summary, findings and proposals. Each finding and proposal must cite 1–64 finalized `sourceSegmentIds` supplied for that meeting. A finding's optional `sourceIds` must resolve unambiguously to at most 12 supplied references. A document alone cannot substantiate an `impact` claim about the project. Optional `acceptance` must be nonblank and at most 2,048 UTF-16 code units. The speaker ID must match cited evidence; owner and deadline text must occur verbatim. These checks establish that a source exists, not that the model interpreted it correctly.

New findings are unconfirmed. A model cannot set a status. `confirm` and `reject-finding` review a finding; `approve` and `reject` apply separately to a knowledge proposal. A changed correction preserves the raw observation, updates the local revision and records an audit entry. Cited findings become stale, confirmed ones revert to unconfirmed, affected pending, approved, manual or failed proposals become stale and a dependent plan is rejected. Checkpoints covering the correction are invalidated. A past external write is not undone. Corrections can also add technical vocabulary to the saved settings.

## MCP knowledge contract

Configure a distinct server through normal `mcp.servers`, then bind operations explicitly in `knowledge.bindings` as `{server, search, read, write?, enabled?}`. Do not use `project` or `yminutes` as a document server. Checked project files and YMinutes packages are evidence, not writable knowledge targets. Names are checked against the live Location registry, and tool descriptions never grant authority. A disabled binding, and every binding while `knowledge.mcpEnabled` is false, stays saved and retrieves nothing. This setting does not configure the YMinutes MCP server.

| Operation | Arguments | Response |
| --- | --- | --- |
| Search | `{query, limit: 3}` | `{documents: [...]}` with at most three entries |
| Read | `{id}` | `{id, revision, content}` |
| Replace | `{id, content, expectedRevision}` | An acknowledgement followed by a required read-back |

The writer must advertise required `id`, `content` and `expectedRevision` fields; a server without them leaves the proposal manual. Approval re-reads content and revision, and a stale source blocks the write. Read-back must show the proposed content and a changed revision. A failed write or read-back is uncertain and is never replayed (see `apply_review` and `write_and_verify` in [Meeting intelligence](../apps/core/src/meeting/intelligence.rs)).

## Persistence, privacy and recovery

Meeting data lives in an owner-only directory at `$XDG_DATA_HOME/ycoding/meeting/<key>`, defaulting to `~/.ycoding/data/meeting/<key>`. Without an explicit workspace ID, the [directory key](../apps/store/src/meeting/mod.rs) is the first 32 hexadecimal digits of the canonical path's SHA-256 digest. For an explicitly bound workspace, the [runtime](../apps/runtime/src/production/meeting.rs) derives a separate key from that directory key and the encoded workspace ID. Two such workspaces at one path do not open each other's history or the unbound directory. This does not repartition the external YMinutes store.

The separate [Meeting store](../apps/store/README.md#meeting-store), `meetings.redb`, holds meetings, segments, references, findings, checkpoints, proposals, plans, approvals and processing jobs. It is not the Session store. The directory also holds `settings.json`, `bridge.json` and `runtime.lock`.

The Meeting store does not retain raw capture audio or preview bytes. A packet acknowledgement means bounded volatile admission, not durable audio recovery. A crash can lose untranscribed audio while preserving completed transcripts and partial analysis. Recovery marks formerly recording meetings interrupted, and a new capture needs re-arming and fresh consent in the page. A failed window can be retried only while the process retains it.

The bridge binds numeric loopback, checks the exact host and same-origin page requests, bounds payloads, and separates controller, ordinary view, host sharing and owner settings authority. With the default live cloud transcription (`google` or `openai`) or the separate participant path, meeting audio is sent to the selected live provider; opting into local tab capture with the `huggingface` backend keeps audio on the machine. Transcript-derived analysis text goes to the selected AI provider under its privacy terms. `retentionDays` removes expired inactive meetings, and null keeps history until explicit deletion. Model weights are independent of meeting retention.

The Meeting database can retain original and corrected text, citations and excerpts, package references, derived findings, approvals, checkpoints and job state. With configured knowledge bindings, searches may send up to 512 UTF-16 units derived from finalized text to each enabled server. The analysis model may receive selected excerpts and guidance as well as transcript text. Review those destinations even if transcription is local.

For permanent deletion, finish active capture and pending work on the Meeting runtime, then delete the current meeting revision. An unresolved participant departure or a saved passive capture ID protects the record from deletion and retention, including after restart. Deletion and expiry remove the Meeting record, its dependent rows and its live Ask history. The Session-backed service also removes the meeting’s private analysis Session and the private Ask Sessions beneath it. A durable list of Session IDs lets startup finish interrupted removal after checking the retained Meeting records. A shared Session stays while another meeting still references it.

Removal does **not** erase the original project Session, separately linked work, the source recording, YMinutes packages and clips, saved settings or material already received by providers or knowledge servers. Manage those records with their owners. A lost reply calls for a history read, not a second destructive request.

## Ownership and checks

| Path | Active owner and consumer | Local regression coverage |
| --- | --- | --- |
| Private voice | Native `apps/client/src/voice_device.rs` or browser `apps/shared/src/remote/voice.ts` → runtime voice tracks → `apps/core/src/session/voice.rs`. Session prompts and tools stay separate from room playback. | Core `session_voice`; Runtime `voice_chat`, `voice_media` |
| Tab or system audio | The embedded `extensions/meeting/view` page talks to Core's loopback bridge. `capture.rs`, `audio.rs` and `transcription.rs` handle input. `runtime.rs` writes confirmed results. The embedded `extensions/meeting/python/worker.py` supports local Whisper, not YMinutes. | Core `meeting_runtime`, `meeting_service`, `meeting_live_finality`, `meeting_live_transcription`; Runtime `meeting_clients` |
| Visible participant | `apps/runtime/src/meeting.rs` routes v5 requests to Core's `participant` coordinator, `attendee` transport and `participant/room.rs`. The room uses the AI live adapter and persists finalized segments. | Core `meeting::participant::`; AI `live`; Runtime `meeting_participant`; Store `meeting_store` |
| Recording and review | `apps/runtime/src/meeting/review.rs` checks placement. Core `sources.rs` uses the existing MCP registry and project read path; `runtime/review.rs` stores and pages evidence for clients. | Runtime `meeting_engineering`; Store `meeting_erasure` |
| Frame and clip previews | [Core](../apps/core/src/meeting/sources.rs) resolves the scoped artifact. [The wire contract](../specs/wire-operation-inventory.md#meeting-media-previews) separates handle lookup from preview bytes. The [native client](../apps/client/README.md#meeting-review) checks a binary result against its request. | Core [`meeting_passive`](../apps/core/tests/meeting_passive.rs); Runtime [`meeting_engineering`](../apps/runtime/tests/meeting_engineering_support/mod.rs); Protocol [`operation_generation`](../apps/protocol/tests/operation_generation.rs); Client `meeting::` |
| Analysis | Core `intelligence.rs` and `session/analysis.rs` use the Session runner. The Meeting store holds analysis results; `meeting_history` is a read-only tool, not a control or approval path. | Core `meeting_intelligence`, `meeting_reanalysis`, `meeting_session`, `meeting_history`, `prompt_prefix_stability` (`meeting::`) |

The native Meeting service and participant coordinator share one [YEcho host](../apps/core/src/meeting/yecho.rs) per Meeting runtime. It links the pinned v2 SDK with Meet and Discord support. The host resolves cloud credentials through the configured service, uses the private Attendee token file for Attendee only, and records pending room claims independently of the engine's in-memory event cursor. The SDK and the Attendee connector serialize room claims. Both check the other owner at reservation time, even if the Meeting was prepared before the other claim. An unresolved claim blocks another public attempt after restart. Confirmed deletion scrubs linked calls. Startup reconciles missing meeting records after retention.

The opt-in Core regression `private_stream_reaches_only_the_file_and_stops_on_cancellation` reads an independently supplied 24 kHz mono signed little-endian 16-bit PCM file from `YCODING_TEST_YECHO_PCM` (more than 960 samples and at most 10 seconds). It uses a private file sink, not a speaker or microphone. The input stays outside the checkout and the SDK exchange.

The SDK adapter distinguishes private tab listening, visible bots and Discord voice. Processing, retention, recap, forwarding and engineering analysis have separate consent checks. Private playback requires a configured output sink; `MeetingService::start` itself defaults to no private output sink and rejects audio rather than silently discarding it. On macOS, explicit local `meeting.start` (when capture is requested) and `meeting.join` bind the calling connection's `PrivateMediaSlot` lease to the lazy 24 kHz mono `AudioQueue` output sink (`MacPrivateAudioSink`, opened only on the first audio write) and release it on `meeting.leave` or shutdown; remote callers and non-macOS hosts remain unbound, and `SystemVoice` stays unconfigured until a client voice synthesizer is registered. The Apple Silicon alpha.8 release archives do not include the Discord voice helper. The existing participant controls still use the Attendee transport in the table above. Linking the SDK does not enable a Discord join from those controls. The live page and Python worker are separate build inputs; the TypeScript plugin and TUI under `extensions/meeting/src` are not loaded by this runtime.

For the [runtime integration case](../apps/runtime/tests/meeting_engineering.rs) and [Core source checks](../apps/core/tests/meeting_passive_support/mod.rs), set `YCODING_TEST_YMINUTES_PROJECT` to the absolute frozen YMinutes checkout. Provide `PATH` with `uv`, `ffmpeg` and `ffprobe`, and explicit `UV_PYTHON`, `UV_CACHE_DIR`, `UV_PROJECT_ENVIRONMENT` and `UV_OFFLINE` for an isolated, prepared environment. Run from the YCoding root:

```sh
cargo test --locked -p ycoding-core --test meeting_passive
cargo test --locked -p ycoding-runtime --test meeting_engineering
```

Both use a real local stdio server. The Core harness supplies a synthetic device and provider. The runtime case uses synthetic Thai and English evidence and a loopback model fixture. The `replay` provider reads supplied labels rather than recognizing speech. Neither test verifies provider recognition, microphone permissions, bot admission or audibility.

## Limitations

- The loopback live page receives the latest 101 transcript segments. Use [engineering review](#engineering-review) for paged evidence. An imported provisional observation remains provisional across recovery.
- Audio metrics are aggregate buffered seconds, processed seconds and chunk backlog. Failed-range timestamps, transcription lag and completion percentages are not reported.
- A speech failure stops the meeting with reason `inference_failed`, retains its audio window and transcript, and retries nothing automatically. Use the `retry` action, or start a new meeting with fresh consent.
- Without knowledge bindings, analysis has no document connector context or external knowledge updates. This does not prevent review of stored moments or authorized project excerpts.
- Missing model: inspect the inventory with the `models` action and authorize installation explicitly. The service never changes the checkpoint silently.
