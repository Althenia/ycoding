import { describe, expect, test } from "bun:test"
import { decodeCompatible, decodeLossless } from "../protocol/v5/index"
import {
  isRemoteOperation,
  isRemoteSessionOperation,
  remotePayloadCodecs,
  remoteSessionActionAvailability,
  remoteSessionActionEligibilityReason,
  remoteSessionActionOperation,
  session_fork_RequestSchema,
  session_fork_ResultSchema,
  session_relocate_RequestSchema,
  session_relocate_ResultSchema,
  session_rename_RequestSchema,
  session_rename_ResultSchema,
  validRemoteInput,
} from "./index"
import {
  isRemoteSessionActionAuthorized,
  remoteSessionActionUnavailableReason,
  validSessionForkMessageID,
  validSessionRelocateWorkspaceID,
  validSessionRenameTitle,
} from "./session-actions"
import { prepareRemoteRequest } from "./wire"

describe("shared remote session action bindings and validators", () => {
  test("never exposes local session.move and binds move to session.relocate", () => {
    expect(remoteSessionActionOperation("rename")).toBe("session.rename")
    expect(remoteSessionActionOperation("fork")).toBe("session.fork")
    expect(remoteSessionActionOperation("move")).toBe("session.relocate")
    expect(remoteSessionActionOperation("unarchive")).toBe("session.unarchive")

    expect(isRemoteOperation("session.move")).toBe(false)
    expect(isRemoteSessionOperation("session.move")).toBe(false)
    expect(isRemoteOperation("session.rename")).toBe(true)
    expect(isRemoteSessionOperation("session.rename")).toBe(true)
    expect(isRemoteOperation("session.fork")).toBe(true)
    expect(isRemoteSessionOperation("session.fork")).toBe(true)
    expect(isRemoteOperation("session.relocate")).toBe(true)
    expect(isRemoteSessionOperation("session.relocate")).toBe(true)
  })

  test("validates session.rename, session.fork and session.relocate inputs strictly", () => {
    expect(validSessionRenameTitle("New title")).toBe(true)
    expect(validSessionRenameTitle("   ")).toBe(false)
    expect(validSessionRenameTitle("line1\nline2")).toBe(false)
    expect(validSessionRenameTitle("x".repeat(257))).toBe(false)

    expect(validSessionForkMessageID(undefined)).toBe(true)
    expect(validSessionForkMessageID("msg_abc-123")).toBe(true)
    expect(validSessionForkMessageID("bad_123")).toBe(false)

    expect(validSessionRelocateWorkspaceID("ws_opaque_123")).toBe(true)
    expect(validSessionRelocateWorkspaceID("")).toBe(false)
    expect(validSessionRelocateWorkspaceID("x".repeat(129))).toBe(false)

    expect(validRemoteInput("session.rename", { title: "Renamed" })).toBe(true)
    expect(validRemoteInput("session.rename", { title: "  " })).toBe(false)
    expect(validRemoteInput("session.rename", { title: "ok", extra: true })).toBe(false)
    expect(validRemoteInput("session.rename", undefined)).toBe(false)

    expect(validRemoteInput("session.fork", undefined)).toBe(true)
    expect(validRemoteInput("session.fork", {})).toBe(true)
    expect(validRemoteInput("session.fork", { messageID: "msg_123" })).toBe(true)
    expect(validRemoteInput("session.fork", { messageID: "not-a-msg" })).toBe(false)
    expect(validRemoteInput("session.fork", { directory: "/tmp" })).toBe(false)

    expect(validRemoteInput("session.relocate", { workspaceID: "ws_123" })).toBe(true)
    expect(validRemoteInput("session.relocate", { directory: "/tmp/repo" })).toBe(false)
    expect(validRemoteInput("session.relocate", { path: "/tmp/repo" })).toBe(false)
    expect(validRemoteInput("session.relocate", { workspaceID: "ws_123", directory: "/tmp/repo" })).toBe(false)
    expect(validRemoteInput("session.relocate", {})).toBe(false)
    expect(validRemoteInput("session.relocate", undefined)).toBe(false)
  })

  test("enforces idle root eligibility for rename, fork and relocate", () => {
    expect(remoteSessionActionEligibilityReason("rename", { parentID: "ses_root" })).toMatch(/root Session/i)
    expect(remoteSessionActionEligibilityReason("fork", { parentID: "ses_root" })).toMatch(/root Session/i)
    expect(remoteSessionActionEligibilityReason("move", { parentID: "ses_root" })).toMatch(/root Session/i)
    expect(remoteSessionActionEligibilityReason("move", { scope: "standalone", running: false })).toMatch(/idle workspace/i)
    expect(remoteSessionActionEligibilityReason("move", { scope: "bound", running: true })).toMatch(/idle workspace/i)
    expect(remoteSessionActionEligibilityReason("move", { scope: "bound", running: false })).toBeUndefined()
    expect(remoteSessionActionEligibilityReason("rename", { running: true })).toBeUndefined()
    expect(remoteSessionActionEligibilityReason("fork", { running: true })).toBeUndefined()
  })

  test("codec authorization and exports cover rename, fork and relocate", () => {
    for (const action of ["pin", "unpin", "archive", "unarchive", "remove", "rename", "fork", "move"] as const) {
      const op = remoteSessionActionOperation(action)
      expect(remotePayloadCodecs.has(op)).toBe(true)
      expect(isRemoteSessionActionAuthorized(action)).toBe(true)
      expect(remoteSessionActionUnavailableReason(action)).toBeUndefined()
    }

    expect(session_rename_RequestSchema.typeName).toBe("ycoding.v5.session_rename_Request")
    expect(session_rename_ResultSchema.typeName).toBe("ycoding.v5.session_rename_Result")
    expect(session_fork_RequestSchema.typeName).toBe("ycoding.v5.session_fork_Request")
    expect(session_fork_ResultSchema.typeName).toBe("ycoding.v5.session_fork_Result")
    expect(session_relocate_RequestSchema.typeName).toBe("ycoding.v5.session_relocate_Request")
    expect(session_relocate_ResultSchema.typeName).toBe("ycoding.v5.session_relocate_Result")

    const list = remoteSessionActionAvailability()
    expect(list.map((entry) => entry.operation)).toEqual([
      "session.pin",
      "session.unpin",
      "session.archive",
      "session.unarchive",
      "session.remove",
      "session.rename",
      "session.fork",
      "session.relocate",
    ])
  })

  test("encodes and decodes real v5 protobuf payloads for rename, fork and relocate", () => {
    const rename = prepareRemoteRequest("session.rename", { sessionID: "ses_1", input: { title: "Renamed" } })
    const decodedRename = decodeCompatible(session_rename_RequestSchema, rename.payload)
    expect(decodeLossless(decodedRename.params!.sessionID!)).toBe("ses_1")
    expect(decodeLossless(decodedRename.payload!.title!)).toBe("Renamed")

    const fork = prepareRemoteRequest("session.fork", { sessionID: "ses_1", input: { messageID: "msg_1" } })
    const decodedFork = decodeCompatible(session_fork_RequestSchema, fork.payload)
    expect(decodeLossless(decodedFork.params!.sessionID!)).toBe("ses_1")
    expect(decodeLossless(decodedFork.payload!.messageID!)).toBe("msg_1")

    const relocate = prepareRemoteRequest("session.relocate", { sessionID: "ses_1", input: { workspaceID: "ws_1" } })
    const decodedRelocate = decodeCompatible(session_relocate_RequestSchema, relocate.payload)
    expect(decodeLossless(decodedRelocate.params!.sessionID!)).toBe("ses_1")
    expect(decodeLossless(decodedRelocate.payload!.workspaceID!)).toBe("ws_1")
  })
})
