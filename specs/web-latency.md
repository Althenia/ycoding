# Machine-local Web latency

## Consent and local storage

Telemetry is stored only in the user's local redb database; YCoding does not export these samples or provider-request latency to an outside telemetry service. OTLP export configured through `OTEL_EXPORTER_OTLP_*` is a separate, unchanged opt-in.

One machine-global consent row governs ingestion and provider-request latency recording. An absent row is undecided and disabled. `Telemetry.CurrentNoticeVersion` is `1`, and `Telemetry.NoticeVersion` accepts only `1`. `Telemetry.Consent` contains `enabled`, `noticeVersion`, and non-negative epoch-millisecond `decidedAt`. `Telemetry.ConsentState` contains the server's current `noticeVersion` and optional `consent`; undecided consent is omitted, not encoded as null or undefined.

Machine-scoped `telemetry.consent.get` returns `ConsentState`. `telemetry.consent.set` accepts `{ enabled, noticeVersion }` and returns `Consent`. These authenticated v5 operations have no Session or Location input. Consent persists across restarts. Disabling it purges telemetry in the consent transaction and fences derived reads. The `telemetry.append` operation checks consent in the same transaction as insertion and returns `TelemetryDisabled` without saving samples when consent is disabled or undecided.

## Client samples

`Telemetry.ClientSample` joins request and long-task samples in `Telemetry.Sample`: `{ kind: "client", at, surface, metric, durationMs }`. `surface` is `tui` or `web`, including the responsive mobile web client. `metric` is one of:

- `prompt.admit`: client send to durable admission acknowledged.
- `stream.delay`: server event timestamp to client receipt for a live Session event.
- `transcript.load`: request start to complete transcript rendered.
- `terminal.render`: TUI frame composition and drawing, sampled no more than once per minute while consent is enabled. Monitoring uses only a prepared aggregate of these retained samples.

Client durations are integer milliseconds from 0 through 600,000. Timestamps use canonical UTC millisecond strings. Unknown fields are rejected; no message content or identity is accepted. Cross-machine clock skew can affect `stream.delay`; it is not an isolated network or provider duration.

## Ingestion and reads

The remote Web client records a tab-local ring of at most 60 timing samples. A request sample contains a canonical UTC timestamp, fixed operation name, outcome, local queue duration, optional send-attempt-to-settlement duration, and total duration. A browser long-task sample contains only timestamp and duration. Web client samples cover `prompt.admit`, `stream.delay` only for live events carrying a server timestamp, and `transcript.load` after a current snapshot is applied. The account HTTP read, relay-local notice operations, and telemetry consent/latency operations remain tab-local because they have no selected-machine attribution or would record telemetry writes themselves. Sampled request input, response data, paths, URLs, Session/device/account identifiers, raw errors, and long-task attribution never enter the report or ingestion body. `settlementMs` includes relay, network, local backend, and response assembly or time until an unknown outcome; it is not model or screen-paint latency.

Browser consent requests use the same machine operations over the relay. An undecided machine shows a non-blocking notice; Agree and Not now persist a decision. An older connector's unsupported operation hides the notice and is treated as disabled.

An authenticated browser uses the selected device's versioned relay socket to send `telemetry.append` with `{ samples }` of 1–20 rows. The relay enforces ownership of that device and the closed operation/input shape, forwards the bounded frame to its authenticated local connector, and retains no sample. The runtime validates the complete batch for `telemetry.append`; it never accepts a caller-selected URL, method, Session, Location, or device ID. The local `Telemetry.Batch` Schema rejects unknown fields and non-finite, negative, or over-600,000 ms durations. Long tasks require at least 50 ms. `account.read`, relay notices, and all consent/latency operations are not persisted as samples. An append returns `{ accepted }` after the canonical transaction commits. Expired rows and rows displaced by the sample cap are removed in that transaction. If that removal requires a purge of the derived analytics store, the same commit fences affected reads until analytics maintenance completes. Append does not wait for that maintenance.

The browser sends automatically only while the selected machine has enabled consent, at most one batch each ten seconds. Off or undecided consent sends nothing. A `TelemetryDisabled` append stops uploads and refreshes consent. An unconfirmed mutation is not replayed; unsent work can wait for the same machine's reconnect while consent remains enabled. The Diagnostics toggle is labeled **Save telemetry on this machine** and states that saving requires consent. The Settings status distinguishes a confirmed save, pending work, unknown settlement, failure, and unsupported machine. Clear empties the tab-local ring and drops queued unsent rows, but cannot revoke an in-flight or already saved batch; local redb rows remain until their retention boundary.

The machine-global `web_latency` table in redb stamps `receivedAt` on admission and retains at most 10,000 samples. Global-only `analytics_retention.latency_days` is a positive integer, default 30. Every read filters by server receipt time and retains the exact cutoff. Startup, accepted writes and hourly maintenance remove expired rows. `telemetry.list` walks backward from an exclusive ID cursor. Retired operations and expired rows do not consume page slots. It returns at most 200 rows (default 60), or an empty page when consent is disabled or undecided. The report releases its snapshot before the analytics privacy fence; a changed privacy generation cannot publish a stale page. A read never initiates pruning or mirror reconstruction. Browser Settings discards results from a replaced connection. Consent and the durable provider-request ledger have separate lifetimes from these samples.
