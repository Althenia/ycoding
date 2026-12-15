import { expect, test } from "bun:test"
import {
  create,
  decodeStrict,
  encodeLossless,
  encodeStrict,
  MeetingIntelligenceSchema,
  MeetingJoinRequestSchema,
  MeetingSnapshotSchema,
  MeetingStartRequestSchema,
  operationIDsByRole,
  operations,
  PeerRole,
  ScopeKind,
  Sensitivity,
} from "../src/protocol/v5"

test("meeting operations are private Location calls locally and Workspace-only over Remote", () => {
  const meeting = operations.filter((entry) => entry.diagnosticName.startsWith("meeting."))
  const names = ["capabilities", "start", "join", "snapshot", "control", "prompt", "speak", "leave", "intelligence"]
  expect(meeting.map((entry) => entry.diagnosticName)).toEqual(names.map((name) => `meeting.${name}`))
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
  expect(decodeStrict(MeetingStartRequestSchema, encodeStrict(MeetingStartRequestSchema, start))).toEqual(start)
})

test("direct join sends only the target, speaking choice and optional mode", () => {
  const join = create(MeetingJoinRequestSchema, {
    query: {},
    meetingId: encodeLossless("meeting"),
    requestId: encodeLossless("join"),
    meet: encodeLossless("abc-defg-hij"),
    speakingEnabled: false,
  })
  const bytes = encodeStrict(MeetingJoinRequestSchema, join)
  expect(decodeStrict(MeetingJoinRequestSchema, bytes)).toEqual(join)
  expect(MeetingJoinRequestSchema.fields.map((field) => field.number)).toEqual([1, 2, 3, 4, 7, 8])
  expect(() => decodeStrict(MeetingJoinRequestSchema, bytes.slice(0, -2))).toThrow("required presence")
  join.mode = encodeLossless("x".repeat(33))
  expect(() => encodeStrict(MeetingJoinRequestSchema, join)).toThrow("text constraint")
})

test("partial speech and finalized evidence have separate bounded results", () => {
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
  expect(decodeStrict(MeetingSnapshotSchema, encodeStrict(MeetingSnapshotSchema, snapshot))).toEqual(snapshot)
  expect(MeetingSnapshotSchema.fields.map((field) => field.number)).toEqual(Array.from({ length: 18 }, (_, i) => i + 1))
  const segment = { id: encodeLossless("segment"), text: encodeLossless("final") }
  const result = create(MeetingIntelligenceSchema, {
    meetingId,
    segments: [segment],
    findings: [
      {
        id: encodeLossless("finding"),
        text: segment.text,
        status: encodeLossless("unconfirmed"),
        segmentIds: [segment.id],
      },
    ],
  })
  expect(decodeStrict(MeetingIntelligenceSchema, encodeStrict(MeetingIntelligenceSchema, result))).toEqual(result)
  result.segments = Array.from({ length: 102 }, () => result.segments[0]!)
  expect(() => encodeStrict(MeetingIntelligenceSchema, result)).toThrow("collection limit")
})
