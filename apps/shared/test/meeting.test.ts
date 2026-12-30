import { isFieldSet } from "@bufbuild/protobuf"
import type { DescMessage } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"
import {
  create,
  decodeCompatible,
  decodeStrict,
  encodeLossless,
  encodeStrict,
  MeetingCapabilitiesRequestSchema,
  MeetingCapabilitiesSchema,
  MeetingControlRequestSchema,
  MeetingIntelligenceRequestSchema,
  MeetingIntelligenceSchema,
  MeetingJoinRequestSchema,
  MeetingSegmentSchema,
  MeetingSnapshotRequestSchema,
  MeetingSnapshotSchema,
  MeetingStartRequestSchema,
  operationIDsByRole,
  operations,
  PeerRole,
  ScopeKind,
  Sensitivity,
} from "../src/protocol/v5"
import { UnsupportedVariant } from "../src/protocol/v5/validate"

function varint(value: number): number[] {
  return value < 0x80 ? [value] : [(value & 0x7f) | 0x80, ...varint(Math.floor(value / 0x80))]
}

function withVarintField(bytes: Uint8Array, tag: number, value = 1) {
  return new Uint8Array([...bytes, ...varint(tag * 8), ...varint(value)])
}

function withLengthField(bytes: Uint8Array, tag: number, payload: Uint8Array) {
  return new Uint8Array([...bytes, ...varint(tag * 8 + 2), ...varint(payload.byteLength), ...payload])
}

function fieldNumbers(schema: DescMessage) {
  return schema.fields.map((field) => field.number)
}

function reservedNumbers(schema: DescMessage) {
  return schema.proto.reservedRange.flatMap((range) =>
    Array.from({ length: range.end - range.start }, (_, offset) => range.start + offset),
  )
}

function fieldByNumber(schema: DescMessage, number: number) {
  const field = schema.fields.find((entry) => entry.number === number)
  if (!field) throw new Error(`missing field ${number} on ${schema.typeName}`)
  return field
}

test("meeting operations are private Location calls locally and Workspace-only over Remote", () => {
  const meeting = operations.filter((entry) => entry.diagnosticName.startsWith("meeting."))
  const names = [
    "capabilities",
    "start",
    "join",
    "snapshot",
    "control",
    "prompt",
    "speak",
    "leave",
    "intelligence",
    "list",
    "rename",
    "review",
    "revise",
  ]
  expect(meeting.map((entry) => entry.diagnosticName)).toEqual(names.map((name) => `meeting.${name}`))
  expect(meeting.map((entry) => entry.operationId)).toEqual(Array.from({ length: names.length }, (_, i) => 7000 + i))
  for (const entry of meeting) {
    expect(entry.roles).toEqual([PeerRole.LOCAL_CLIENT, PeerRole.REMOTE_CLIENT, PeerRole.RELAY])
    expect(entry.scope).toBe(ScopeKind.LOCATION)
    expect(entry.sensitivity).toBe(Sensitivity.PRIVATE)
    expect(entry.roleScopes).toHaveLength(2)
    for (const role of [PeerRole.REMOTE_CLIENT, PeerRole.RELAY]) {
      expect(entry.roleScopes.find((rule) => rule.role === role)?.scopes).toEqual([ScopeKind.WORKSPACE])
      expect(operationIDsByRole[role]).toContain(entry.operationId)
    }
  }
})

test("private engineering model and live speech selections round-trip independently", () => {
  const start = create(MeetingStartRequestSchema, {
    query: { location: { directory: encodeLossless("/project"), workspace: encodeLossless("workspace") } },
    requestId: encodeLossless("start"),
    engineeringModel: { id: encodeLossless("engineering"), providerID: encodeLossless("provider") },
    liveModel: encodeLossless("speech"),
    liveProfile: encodeLossless("profile"),
    voice: encodeLossless("voice"),
  })
  expect(fieldNumbers(MeetingStartRequestSchema)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10])
  expect(reservedNumbers(MeetingStartRequestSchema)).toEqual([])
  expect(decodeStrict(MeetingStartRequestSchema, encodeStrict(MeetingStartRequestSchema, start))).toEqual(start)
  for (const tag of [9, 10]) expect(isFieldSet(start, fieldByNumber(MeetingStartRequestSchema, tag))).toBe(false)
})

test("meeting offers carry only the source and explicit mic choice and preserve the same room on switch", () => {
  expect(fieldNumbers(MeetingControlRequestSchema)).toEqual([1, 2, 3, 4, 5, 6, 7])
  for (const source of ["meet-tab", "system-audio"]) {
    const choice = { captureSource: encodeLossless(source), includeMic: source === "system-audio" }
    const start = create(MeetingStartRequestSchema, { query: {}, requestId: encodeLossless("start"), ...choice })
    const sent = decodeStrict(MeetingStartRequestSchema, encodeStrict(MeetingStartRequestSchema, start))
    expect(sent).toEqual(start)
    expect(isFieldSet(sent, fieldByNumber(MeetingStartRequestSchema, 10))).toBe(true)
    const control = create(MeetingControlRequestSchema, {
      query: {},
      meetingId: encodeLossless("room"),
      requestId: encodeLossless("switch"),
      action: encodeLossless("capture"),
      ...choice,
    })
    const decoded = decodeStrict(MeetingControlRequestSchema, encodeStrict(MeetingControlRequestSchema, control))
    expect(decoded).toEqual(control)
    expect(isFieldSet(decoded, fieldByNumber(MeetingControlRequestSchema, 7))).toBe(true)
  }
  for (const invalid of ["", "x".repeat(33)]) {
    const input = { query: {}, requestId: encodeLossless("request"), captureSource: encodeLossless(invalid) }
    expect(() => encodeStrict(MeetingStartRequestSchema, create(MeetingStartRequestSchema, input))).toThrow(
      "text constraint",
    )
    const control = create(MeetingControlRequestSchema, {
      ...input,
      meetingId: encodeLossless("room"),
      action: encodeLossless("capture"),
    })
    expect(() => encodeStrict(MeetingControlRequestSchema, control)).toThrow("text constraint")
  }
})

test("direct join sends only the target, speaking choice and optional capture fields while keeping 5 and 6 reserved", () => {
  const join = create(MeetingJoinRequestSchema, {
    query: {},
    meetingId: encodeLossless("meeting"),
    requestId: encodeLossless("join"),
    meet: encodeLossless("abc-defg-hij"),
    speakingEnabled: false,
  })
  const bytes = encodeStrict(MeetingJoinRequestSchema, join)
  const decoded = decodeStrict(MeetingJoinRequestSchema, bytes)
  expect(decoded).toEqual(join)
  expect(fieldNumbers(MeetingJoinRequestSchema)).toEqual([1, 2, 3, 4, 7, 8, 9, 10])
  expect(reservedNumbers(MeetingJoinRequestSchema)).toEqual([5, 6])
  for (const number of [8, 9, 10]) {
    const field = fieldByNumber(MeetingJoinRequestSchema, number)
    expect(field.proto.label).toBe(1)
    expect(isFieldSet(decoded, field)).toBe(false)
  }
  expect(() => decodeStrict(MeetingJoinRequestSchema, bytes.slice(0, -2))).toThrow("required presence")
  for (const tag of [5, 6]) {
    const wire = withVarintField(bytes, tag)
    expect(() => decodeStrict(MeetingJoinRequestSchema, wire)).toThrow("unknown field")
    expect(() => decodeCompatible(MeetingJoinRequestSchema, wire)).toThrow(UnsupportedVariant)
    expect(() => decodeCompatible(MeetingJoinRequestSchema, wire)).toThrow("reserved field")
  }
  const future = withVarintField(bytes, 11)
  expect(() => decodeStrict(MeetingJoinRequestSchema, future)).toThrow("unknown field")
  expect(decodeCompatible(MeetingJoinRequestSchema, future)).toEqual(join)
  const withCapture = create(MeetingJoinRequestSchema, {
    query: {},
    meetingId: encodeLossless("meeting"),
    requestId: encodeLossless("join"),
    meet: encodeLossless("abc-defg-hij"),
    speakingEnabled: false,
    source: encodeLossless("system-audio"),
    includeMic: true,
  })
  const decodedCapture = decodeStrict(MeetingJoinRequestSchema, encodeStrict(MeetingJoinRequestSchema, withCapture))
  expect(decodedCapture).toEqual(withCapture)
  expect(isFieldSet(decodedCapture, fieldByNumber(MeetingJoinRequestSchema, 9))).toBe(true)
  expect(isFieldSet(decodedCapture, fieldByNumber(MeetingJoinRequestSchema, 10))).toBe(true)
  for (const invalid of [
    create(MeetingJoinRequestSchema, {
      query: {},
      meetingId: encodeLossless("meeting"),
      requestId: encodeLossless("join"),
      meet: encodeLossless("abc-defg-hij"),
      speakingEnabled: false,
      mode: encodeLossless("x".repeat(33)),
    }),
    create(MeetingJoinRequestSchema, {
      query: {},
      meetingId: encodeLossless("meeting"),
      requestId: encodeLossless("join"),
      meet: encodeLossless("abc-defg-hij"),
      speakingEnabled: false,
      source: encodeLossless("x".repeat(33)),
    }),
  ]) {
    expect(() => encodeStrict(MeetingJoinRequestSchema, invalid)).toThrow("text constraint")
  }
})

test("meeting read opt-ins stay optional on the descriptor boundary and remain compatible across peers", () => {
  expect(fieldNumbers(MeetingCapabilitiesRequestSchema)).toEqual([1, 2])
  expect(reservedNumbers(MeetingCapabilitiesRequestSchema)).toEqual([])
  const voiceRoutesFlag = fieldByNumber(MeetingCapabilitiesRequestSchema, 2)
  expect(voiceRoutesFlag.name).toBe("include_voice_routes")
  expect(voiceRoutesFlag.proto.label).toBe(1)
  const baseCapabilitiesRequest = create(MeetingCapabilitiesRequestSchema, { query: {} })
  const baseCapabilitiesRequestBytes = encodeStrict(MeetingCapabilitiesRequestSchema, baseCapabilitiesRequest)
  const decodedBaseCapabilitiesRequest = decodeStrict(MeetingCapabilitiesRequestSchema, baseCapabilitiesRequestBytes)
  expect(decodedBaseCapabilitiesRequest).toEqual(baseCapabilitiesRequest)
  expect(isFieldSet(decodedBaseCapabilitiesRequest, voiceRoutesFlag)).toBe(false)
  for (const includeVoiceRoutes of [true, false]) {
    const request = create(MeetingCapabilitiesRequestSchema, { query: {}, includeVoiceRoutes })
    const decoded = decodeStrict(
      MeetingCapabilitiesRequestSchema,
      encodeStrict(MeetingCapabilitiesRequestSchema, request),
    )
    expect(decoded).toEqual(request)
    expect(isFieldSet(decoded, voiceRoutesFlag)).toBe(true)
    expect(decoded.includeVoiceRoutes).toBe(includeVoiceRoutes)
  }
  const futureCapabilitiesRequest = withVarintField(baseCapabilitiesRequestBytes, 3)
  expect(() => decodeStrict(MeetingCapabilitiesRequestSchema, futureCapabilitiesRequest)).toThrow("unknown field")
  expect(decodeCompatible(MeetingCapabilitiesRequestSchema, futureCapabilitiesRequest)).toEqual(baseCapabilitiesRequest)

  expect(fieldNumbers(MeetingCapabilitiesSchema)).toEqual(Array.from({ length: 14 }, (_, i) => i + 1))
  expect(reservedNumbers(MeetingCapabilitiesSchema)).toEqual([])
  const voiceRoutesField = fieldByNumber(MeetingCapabilitiesSchema, 14)
  expect(voiceRoutesField.name).toBe("voice_routes")
  expect(voiceRoutesField.proto.label).toBe(1)
  const baseCapabilities = create(MeetingCapabilitiesSchema, {
    enabled: true,
    configured: true,
    providers: [encodeLossless("openai")],
  })
  const baseCapabilitiesBytes = encodeStrict(MeetingCapabilitiesSchema, baseCapabilities)
  const decodedBaseCapabilities = decodeStrict(MeetingCapabilitiesSchema, baseCapabilitiesBytes)
  expect(decodedBaseCapabilities).toEqual(baseCapabilities)
  expect(isFieldSet(decodedBaseCapabilities, voiceRoutesField)).toBe(false)
  const capabilitiesWithRoutes = create(MeetingCapabilitiesSchema, {
    enabled: true,
    configured: true,
    providers: [encodeLossless("openai")],
    voiceRoutes: {
      choices: [{ provider: "openai", label: "Voice", model: "gpt-realtime", token: "a".repeat(64), selected: true }],
      revision: "b".repeat(64),
    },
  })
  const decodedCapabilitiesWithRoutes = decodeStrict(
    MeetingCapabilitiesSchema,
    encodeStrict(MeetingCapabilitiesSchema, capabilitiesWithRoutes),
  )
  expect(decodedCapabilitiesWithRoutes).toEqual(capabilitiesWithRoutes)
  expect(isFieldSet(decodedCapabilitiesWithRoutes, voiceRoutesField)).toBe(true)
  expect(() =>
    encodeStrict(
      MeetingCapabilitiesSchema,
      create(MeetingCapabilitiesSchema, {
        enabled: true,
        configured: true,
        voiceRoutes: {
          choices: [
            { provider: "openai", label: "Voice", model: "gpt-realtime", token: "a".repeat(63), selected: true },
          ],
        },
      }),
    ),
  ).toThrow("text constraint")
  const futureCapabilities = withLengthField(baseCapabilitiesBytes, 15, new Uint8Array([1, 2]))
  expect(() => decodeStrict(MeetingCapabilitiesSchema, futureCapabilities)).toThrow("unknown field")
  expect(decodeCompatible(MeetingCapabilitiesSchema, futureCapabilities)).toEqual(baseCapabilities)

  expect(fieldNumbers(MeetingSnapshotRequestSchema)).toEqual([1, 2, 3])
  expect(reservedNumbers(MeetingSnapshotRequestSchema)).toEqual([])
  const snapshotChannelFlag = fieldByNumber(MeetingSnapshotRequestSchema, 3)
  expect(snapshotChannelFlag.name).toBe("include_transcript_channels")
  expect(snapshotChannelFlag.proto.label).toBe(1)
  const baseSnapshotRequest = create(MeetingSnapshotRequestSchema, { query: {}, meetingId: encodeLossless("meeting") })
  const baseSnapshotRequestBytes = encodeStrict(MeetingSnapshotRequestSchema, baseSnapshotRequest)
  const decodedBaseSnapshotRequest = decodeStrict(MeetingSnapshotRequestSchema, baseSnapshotRequestBytes)
  expect(decodedBaseSnapshotRequest).toEqual(baseSnapshotRequest)
  expect(isFieldSet(decodedBaseSnapshotRequest, snapshotChannelFlag)).toBe(false)
  for (const includeTranscriptChannels of [true, false]) {
    const request = create(MeetingSnapshotRequestSchema, {
      query: {},
      meetingId: encodeLossless("meeting"),
      includeTranscriptChannels,
    })
    const decoded = decodeStrict(MeetingSnapshotRequestSchema, encodeStrict(MeetingSnapshotRequestSchema, request))
    expect(decoded).toEqual(request)
    expect(isFieldSet(decoded, snapshotChannelFlag)).toBe(true)
    expect(decoded.includeTranscriptChannels).toBe(includeTranscriptChannels)
  }
  const futureSnapshotRequest = withVarintField(baseSnapshotRequestBytes, 4)
  expect(() => decodeStrict(MeetingSnapshotRequestSchema, futureSnapshotRequest)).toThrow("unknown field")
  expect(decodeCompatible(MeetingSnapshotRequestSchema, futureSnapshotRequest)).toEqual(baseSnapshotRequest)

  expect(fieldNumbers(MeetingIntelligenceRequestSchema)).toEqual([1, 2, 3])
  expect(reservedNumbers(MeetingIntelligenceRequestSchema)).toEqual([])
  const intelligenceChannelFlag = fieldByNumber(MeetingIntelligenceRequestSchema, 3)
  expect(intelligenceChannelFlag.name).toBe("include_transcript_channels")
  expect(intelligenceChannelFlag.proto.label).toBe(1)
  const baseIntelligenceRequest = create(MeetingIntelligenceRequestSchema, {
    query: {},
    meetingId: encodeLossless("meeting"),
  })
  const baseIntelligenceRequestBytes = encodeStrict(MeetingIntelligenceRequestSchema, baseIntelligenceRequest)
  const decodedBaseIntelligenceRequest = decodeStrict(MeetingIntelligenceRequestSchema, baseIntelligenceRequestBytes)
  expect(decodedBaseIntelligenceRequest).toEqual(baseIntelligenceRequest)
  expect(isFieldSet(decodedBaseIntelligenceRequest, intelligenceChannelFlag)).toBe(false)
  for (const includeTranscriptChannels of [true, false]) {
    const request = create(MeetingIntelligenceRequestSchema, {
      query: {},
      meetingId: encodeLossless("meeting"),
      includeTranscriptChannels,
    })
    const decoded = decodeStrict(
      MeetingIntelligenceRequestSchema,
      encodeStrict(MeetingIntelligenceRequestSchema, request),
    )
    expect(decoded).toEqual(request)
    expect(isFieldSet(decoded, intelligenceChannelFlag)).toBe(true)
    expect(decoded.includeTranscriptChannels).toBe(includeTranscriptChannels)
  }
  const futureIntelligenceRequest = withVarintField(baseIntelligenceRequestBytes, 4)
  expect(() => decodeStrict(MeetingIntelligenceRequestSchema, futureIntelligenceRequest)).toThrow("unknown field")
  expect(decodeCompatible(MeetingIntelligenceRequestSchema, futureIntelligenceRequest)).toEqual(baseIntelligenceRequest)
})

test("partial speech, optional transcript channels and finalized evidence keep canonical numbers, reserved fields and bounds", () => {
  const meetingId = encodeLossless("meeting")
  const snapshot = create(MeetingSnapshotSchema, {
    meetingId,
    phase: encodeLossless("live"),
    mode: encodeLossless("when-addressed"),
    muted: false,
    speakingEnabled: true,
    revision: 4n,
    droppedAudioMs: 0n,
    partialTranscript: encodeLossless("partial"),
    speaking: false,
  })
  const snapshotBytes = encodeStrict(MeetingSnapshotSchema, snapshot)
  const decodedSnapshot = decodeStrict(MeetingSnapshotSchema, snapshotBytes)
  expect(decodedSnapshot).toEqual(snapshot)
  expect(fieldNumbers(MeetingSnapshotSchema)).toEqual([
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 21, 22, 23, 24, 25,
  ])
  expect(reservedNumbers(MeetingSnapshotSchema)).toEqual([19, 20])
  for (const expected of [
    { number: 21, name: "source" },
    { number: 22, name: "include_mic" },
    { number: 23, name: "partial_segment_id" },
    { number: 24, name: "partial_start_ms" },
    { number: 25, name: "capture_state" },
  ]) {
    const field = fieldByNumber(MeetingSnapshotSchema, expected.number)
    expect(field.name).toBe(expected.name)
    expect(field.proto.label).toBe(1)
    expect(isFieldSet(decodedSnapshot, field)).toBe(false)
  }
  for (const tag of [19, 20]) {
    for (const wire of [
      withVarintField(snapshotBytes, tag),
      withLengthField(snapshotBytes, tag, new Uint8Array([1])),
    ]) {
      expect(() => decodeStrict(MeetingSnapshotSchema, wire)).toThrow("unknown field")
      expect(() => decodeCompatible(MeetingSnapshotSchema, wire)).toThrow(UnsupportedVariant)
      expect(() => decodeCompatible(MeetingSnapshotSchema, wire)).toThrow("reserved field")
    }
  }
  for (const future of [
    withVarintField(snapshotBytes, 26),
    withLengthField(snapshotBytes, 26, new Uint8Array([1, 2])),
  ]) {
    expect(() => decodeStrict(MeetingSnapshotSchema, future)).toThrow("unknown field")
    expect(decodeCompatible(MeetingSnapshotSchema, future)).toEqual(snapshot)
  }
  const snapshotWithPartialMeta = create(MeetingSnapshotSchema, {
    meetingId,
    phase: encodeLossless("live"),
    mode: encodeLossless("when-addressed"),
    muted: false,
    speakingEnabled: true,
    revision: 4n,
    droppedAudioMs: 0n,
    partialTranscript: encodeLossless("partial"),
    speaking: false,
    source: encodeLossless("meet-tab"),
    includeMic: true,
    partialSegmentId: encodeLossless("seg_partial_1"),
    partialStartMs: 78000n,
    captureState: encodeLossless("flowing"),
  })
  const decodedPartialMeta = decodeStrict(
    MeetingSnapshotSchema,
    encodeStrict(MeetingSnapshotSchema, snapshotWithPartialMeta),
  )
  expect(decodedPartialMeta).toEqual(snapshotWithPartialMeta)
  for (const number of [21, 22, 23, 24, 25]) {
    expect(isFieldSet(decodedPartialMeta, fieldByNumber(MeetingSnapshotSchema, number))).toBe(true)
  }
  for (const partialSegmentId of [encodeLossless(""), encodeLossless("x".repeat(129))]) {
    expect(() =>
      encodeStrict(
        MeetingSnapshotSchema,
        create(MeetingSnapshotSchema, {
          meetingId,
          phase: encodeLossless("live"),
          mode: encodeLossless("when-addressed"),
          muted: false,
          speakingEnabled: true,
          revision: 4n,
          droppedAudioMs: 0n,
          speaking: false,
          partialSegmentId,
        }),
      ),
    ).toThrow("text constraint")
  }
  expect(() =>
    encodeStrict(
      MeetingSnapshotSchema,
      create(MeetingSnapshotSchema, {
        meetingId,
        phase: encodeLossless("live"),
        mode: encodeLossless("when-addressed"),
        muted: false,
        speakingEnabled: true,
        revision: 4n,
        droppedAudioMs: 0n,
        speaking: false,
        partialStartMs: 9007199254740992n,
      }),
    ),
  ).toThrow("integer constraint")

  expect(fieldNumbers(MeetingSegmentSchema)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10])
  expect(reservedNumbers(MeetingSegmentSchema)).toEqual([])
  for (const expected of [
    { number: 6, name: "original_text" },
    { number: 7, name: "translated_text" },
    { number: 8, name: "target_language" },
    { number: 9, name: "provider" },
    { number: 10, name: "model" },
  ]) {
    const field = fieldByNumber(MeetingSegmentSchema, expected.number)
    expect(field.name).toBe(expected.name)
    expect(field.proto.label).toBe(1)
  }
  const segmentId = encodeLossless("segment")
  const segmentText = encodeLossless("final")
  const segment = create(MeetingSegmentSchema, { id: segmentId, text: segmentText })
  const segmentBytes = encodeStrict(MeetingSegmentSchema, segment)
  const decodedSegment = decodeStrict(MeetingSegmentSchema, segmentBytes)
  expect(decodedSegment).toEqual(segment)
  for (const number of [6, 7, 8, 9, 10]) {
    expect(isFieldSet(decodedSegment, fieldByNumber(MeetingSegmentSchema, number))).toBe(false)
  }
  const futureSegmentBytes = withLengthField(segmentBytes, 11, new Uint8Array([1, 2, 3]))
  expect(() => decodeStrict(MeetingSegmentSchema, futureSegmentBytes)).toThrow("unknown field")
  expect(decodeCompatible(MeetingSegmentSchema, futureSegmentBytes)).toEqual(segment)
  const nestedFutureIntelligence = withLengthField(
    encodeStrict(MeetingIntelligenceSchema, create(MeetingIntelligenceSchema, { meetingId })),
    2,
    futureSegmentBytes,
  )
  expect(() => decodeStrict(MeetingIntelligenceSchema, nestedFutureIntelligence)).toThrow("unknown field")
  expect(decodeCompatible(MeetingIntelligenceSchema, nestedFutureIntelligence)).toEqual(
    create(MeetingIntelligenceSchema, { meetingId, segments: [segment] }),
  )
  const channelSegment = create(MeetingSegmentSchema, {
    id: encodeLossless("segment-channels"),
    text: encodeLossless("เปิดตัววันจันทร์"),
    source: encodeLossless("remote"),
    startMs: 1200n,
    endMs: 2400n,
    originalText: encodeLossless("Launch on Monday"),
    translatedText: encodeLossless("เปิดตัววันจันทร์"),
    targetLanguage: encodeLossless("th"),
    provider: encodeLossless("google"),
    model: encodeLossless("gemini-2.5-flash"),
  })
  const decodedChannelSegment = decodeStrict(MeetingSegmentSchema, encodeStrict(MeetingSegmentSchema, channelSegment))
  expect(decodedChannelSegment).toEqual(channelSegment)
  for (const number of [6, 7, 8, 9, 10]) {
    expect(isFieldSet(decodedChannelSegment, fieldByNumber(MeetingSegmentSchema, number))).toBe(true)
  }
  const originalOnlySegment = create(MeetingSegmentSchema, {
    id: encodeLossless("segment-original-only"),
    text: encodeLossless("Launch on Monday"),
    originalText: encodeLossless("Launch on Monday"),
    provider: encodeLossless("google"),
    model: encodeLossless("gemini-2.5-flash"),
  })
  const decodedOriginalOnly = decodeStrict(
    MeetingSegmentSchema,
    encodeStrict(MeetingSegmentSchema, originalOnlySegment),
  )
  expect(decodedOriginalOnly).toEqual(originalOnlySegment)
  expect(isFieldSet(decodedOriginalOnly, fieldByNumber(MeetingSegmentSchema, 6))).toBe(true)
  expect(isFieldSet(decodedOriginalOnly, fieldByNumber(MeetingSegmentSchema, 7))).toBe(false)
  expect(isFieldSet(decodedOriginalOnly, fieldByNumber(MeetingSegmentSchema, 8))).toBe(false)
  expect(isFieldSet(decodedOriginalOnly, fieldByNumber(MeetingSegmentSchema, 9))).toBe(true)
  expect(isFieldSet(decodedOriginalOnly, fieldByNumber(MeetingSegmentSchema, 10))).toBe(true)
  for (const invalid of [
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, originalText: encodeLossless("") }),
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, originalText: encodeLossless("x".repeat(16385)) }),
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, translatedText: encodeLossless("") }),
    create(MeetingSegmentSchema, {
      id: segmentId,
      text: segmentText,
      translatedText: encodeLossless("x".repeat(16385)),
    }),
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, targetLanguage: encodeLossless("") }),
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, targetLanguage: encodeLossless("x".repeat(65)) }),
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, provider: encodeLossless("") }),
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, provider: encodeLossless("x".repeat(33)) }),
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, model: encodeLossless("") }),
    create(MeetingSegmentSchema, { id: segmentId, text: segmentText, model: encodeLossless("x".repeat(257)) }),
  ]) {
    expect(() => encodeStrict(MeetingSegmentSchema, invalid)).toThrow("text constraint")
  }
  const result = create(MeetingIntelligenceSchema, {
    meetingId,
    segments: [segment, channelSegment, originalOnlySegment],
    findings: [
      {
        id: encodeLossless("finding"),
        text: segmentText,
        status: encodeLossless("unconfirmed"),
        segmentIds: [segmentId],
      },
    ],
  })
  expect(decodeStrict(MeetingIntelligenceSchema, encodeStrict(MeetingIntelligenceSchema, result))).toEqual(result)
  const overflow = create(MeetingIntelligenceSchema, {
    meetingId,
    segments: Array.from({ length: 102 }, () => segment),
  })
  expect(() => encodeStrict(MeetingIntelligenceSchema, overflow)).toThrow("collection limit")
})
