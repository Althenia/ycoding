---
type: Workflow
title: Engineering Meetings
description: Review finalized meeting evidence against selected project revisions,
  correct observations and hand confirmed work to a private Session.
tags:
- meeting
- yminutes
- project-evidence
- harness
- session-handoff
generated:
  by: agent:ycoding
  at: '2027-01-01T07:18:50+00:00'
verified: []
sources:
- id: review
  resource: repo:///docs/meeting-intelligence.md#engineering-review
- id: setup
  resource: repo:///docs/meeting-intelligence.md#yminutes-setup
- id: mcp
  resource: repo:///specs/plugin-mcp.md#meeting-consumer
- id: wire
  resource: repo:///specs/wire-operation-inventory.md#engineering-review
- id: lifecycle
  resource: repo:///docs/meeting-intelligence.md#persistence-privacy-and-recovery
- id: work
  resource: repo:///docs/meeting-intelligence.md#linked-work
- id: live
  resource: repo:///docs/meeting-intelligence.md#joining-and-operating
- id: speech
  resource: repo:///docs/meeting-intelligence.md#configuration
---


## Evidence and review

The optional local Whisper worker uses the configured Python interpreter with pinned dependencies. Transcription requires an existing local model; installation is a separate operation.[^speech]

The native Meeting service owns history. Opening a saved review does not open a device, run analysis or submit work. The [v5 read](./session-protocol.md) pages cards or timed moments and their findings, separately from explicit changes.[^wire][^review]

[Configure](./configuration.md) the independent `yminutes` stdio server in the Location. Use a project file with an explicit provider or a scoped package handle without a new transcription. After a lost reply, inspect the saved meeting and YMinutes status. If a package was saved before its evidence page failed, reopen the package in the original Session to finish that meeting without another transcription.[^setup][^mcp]

Select a visual moment with a frame ID or an unmixed speech interval of up to 5 minutes. A preview requires retained media and `artifact_read_v1` on that result. A handle alone is not playable. Read the specified revision in aligned 524,288-byte chunks and verify the complete size and digest before opening. Requesting a clip does not start playback. Only play verified audio on a private output. The host must read at most 16 MiB in 524,288-byte chunks and check the full length and SHA-256. Without the descriptor, update YMinutes and continue with the transcript. Do not fetch a whole resource or submit the recording again.[^review][^mcp][^wire]

Passive capture selects one microphone or remote audio source on the runtime computer. Import screen evidence from a recording or package. YMinutes receives `record: false`; a provider can still receive the input. Use the original project Session to stop. Recovery checks the original capture before requesting another stop. A gap counts towards partial coverage, not as a quotation.[^setup][^mcp][^wire]

Only finalized moments can support a finding. Project citations identify the inspected line range and a content digest, not a Git commit. A project impact needs a project citation. The tool-free Session model performs analysis; only inspected paths can cue [Harness² lessons](./harness.md). Corrections retain the original and invalidate dependent confirmations. An interrupted analysis may have a committed checkpoint. Inspect the private Session before continuing; the same unresolved batch is blocked.[^review]

A participant needs admission before voice opens. The prepared profile, provider, model, voice and connector must still match at Join. Google Live Translate requires private mode with speaking off. A finished translation is not proof of original wording, and an input preview cannot become a quote because the output ended. A failed audio window is not automatically sent to a second cloud provider.[^live][^speech]

## Linked work and retention

Confirmation does not execute work. Drafting links a private Session for a current confirmed finding with acceptance criteria. Explicit implementation admits a stable input. Review can show patches and shell exits from earlier Steps of that input. Open the [linked Session](./session.md) for full commands, changes and test results. A completed response is not proof that a check passed.[^work]

Quoted meeting text cannot select a skill. Starting implementation uses the evidence you reviewed. If a correction commits first, you must review the new evidence. A later correction does not stop work already accepted.[^work]

When corrected or reanalyzed evidence invalidates the reviewed scope, the previous Session remains readable. Its patch and checks do not apply to the revision. Confirm the new finding and draft it again before starting work.[^work]

Private work stays out of room speech. Workspaces at the same real path have separate Meeting histories when explicitly bound, but may share a YMinutes package store. Providers and configured document servers can receive evidence. A saved passive capture ID protects the meeting from deletion and retention even after restart. Deletion and expiry remove the local Meeting records and live Ask history. Core removes private analysis and its Ask children and reconciles interrupted cleanup against retained meetings on startup. Source recordings, YMinutes packages, external documents and independent Sessions remain.[^lifecycle]

[^speech]: repo:///docs/meeting-intelligence.md#configuration
[^wire]: repo:///specs/wire-operation-inventory.md#engineering-review
[^review]: repo:///docs/meeting-intelligence.md#engineering-review
[^setup]: repo:///docs/meeting-intelligence.md#yminutes-setup
[^mcp]: repo:///specs/plugin-mcp.md#meeting-consumer
[^live]: repo:///docs/meeting-intelligence.md#joining-and-operating
[^work]: repo:///docs/meeting-intelligence.md#linked-work
[^lifecycle]: repo:///docs/meeting-intelligence.md#persistence-privacy-and-recovery
