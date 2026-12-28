import { describe, expect, test } from "bun:test"
import { decodeCompatible, decodeLossless, session_pending_edit_RequestSchema, session_remove_RequestSchema } from "../protocol/v5/index"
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
  test("permanent deletion binds the original scope and command without widening reversible inputs", () => {
    for (const commandID of ["x", "🟣".repeat(64)]) {
      expect(validRemoteInput("session.remove", { commandID })).toBe(true)
      const request = prepareRemoteRequest("session.remove", { sessionID: "ses_target", input: { commandID } })
      expect(request.scope.target).toMatchObject({ case: "session", value: "ses_target" })
      const decoded = decodeCompatible(session_remove_RequestSchema, request.payload)
      expect(decodeLossless(decoded.params!.sessionID!)).toBe("ses_target")
      expect(decodeLossless(decoded.params!.commandID!)).toBe(commandID)
      expect(validRemoteInput("session.archive", { commandID })).toBe(false)
    }
    expect(validRemoteInput("session.remove", undefined)).toBe(true)
    for (const input of [{ commandID: "" }, { commandID: "🟣".repeat(64) + "x" }, { commandID: 3 }, { sessionID: "ses_other" }, { removed: true }])
      expect(validRemoteInput("session.remove", input)).toBe(false)
  })

  test("pending edits use message params and an explicit revision with unchanged multiline text", () => {
    const input = { messageID: "msg_pending", expectedRevision: 0, text: "First\n  second " }
    expect(validRemoteInput("session.pending.edit", input)).toBe(true)
    for (const override of [{ expectedRevision: undefined }, { expectedRevision: -1 }, { expectedRevision: 0.2 }, { text: "  " }, { messageID: "" }, { delivery: "queue" }]) {
      expect(validRemoteInput("session.pending.edit", { ...input, ...override })).toBe(false)
    }
    const request = prepareRemoteRequest("session.pending.edit", { sessionID: "ses_fixture", input })
    const decoded = decodeCompatible(session_pending_edit_RequestSchema, request.payload)
    if (!decoded.params?.sessionID || !decoded.params.messageID || !decoded.payload?.text) throw new Error("Missing pending edit fields")
    expect(decodeLossless(decoded.params.sessionID)).toBe("ses_fixture")
    expect(decodeLossless(decoded.params.messageID)).toBe(input.messageID)
    expect(Number(decoded.payload.expectedRevision)).toBe(0)
    expect(decodeLossless(decoded.payload.text)).toBe(input.text)
  })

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

    expect(validRemoteInput("session.archive", undefined)).toBe(true)
    expect(validRemoteInput("session.archive", {})).toBe(true)
    expect(validRemoteInput("session.archive", { removed: true })).toBe(true)
    expect(validRemoteInput("session.archive", { removed: false })).toBe(true)
    expect(validRemoteInput("session.archive", { removed: "yes" })).toBe(false)
    expect(validRemoteInput("session.archive", { removed: true, extra: true })).toBe(false)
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

    const archivePlain = prepareRemoteRequest("session.archive", { sessionID: "ses_1" })
    const decodedArchivePlain = decodeCompatible(remotePayloadCodecs.get("session.archive")!.request.schema, archivePlain.payload)
    expect("payload" in decodedArchivePlain ? decodedArchivePlain.payload : undefined).toBeUndefined()

    const archiveRemoved = prepareRemoteRequest("session.archive", { sessionID: "ses_1", input: { removed: true } })
    const archiveSchema = remotePayloadCodecs.get("session.archive")!.request.schema
    const decodedArchiveRemoved = decodeCompatible(archiveSchema, archiveRemoved.payload)
    if (archiveSchema.fields.some((field) => field.name === "payload")) {
      expect(Reflect.get(decodedArchiveRemoved, "payload")).toMatchObject({ removed: true })
    }

    const relocate = prepareRemoteRequest("session.relocate", { sessionID: "ses_1", input: { workspaceID: "ws_1" } })
    const decodedRelocate = decodeCompatible(session_relocate_RequestSchema, relocate.payload)
    expect(decodeLossless(decodedRelocate.params!.sessionID!)).toBe("ses_1")
    expect(decodeLossless(decodedRelocate.payload!.workspaceID!)).toBe("ws_1")
  })
})
