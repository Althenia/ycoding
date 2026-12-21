import { expect, test } from "bun:test"
import { accessCapabilities, missingInteractionAccess } from "./access-capabilities"
import type { RemoteRequestOutcome } from "../transport"

const origin = { owner: "owner-a", deviceID: "dev_a", sessionID: "ses_a", generation: 1 }
const ok = (machine: string): RemoteRequestOutcome => ({ status: "ok", value: { data: { machine, capabilities: { accessibility: "missing" } } } })

test("failed and rejected access refreshes clear the machine and its permission report", async () => {
  const reports: unknown[] = []
  const reads = accessCapabilities(() => origin, report => reports.push(report))
  const ready = () => reads.refresh(async (scope, operation, request) => {
    expect(scope).toEqual({ deviceID: "dev_a", generation: 1 })
    expect(operation).toBe("session.interaction.capabilities")
    expect(request).toEqual({ sessionID: "ses_a", signal: expect.any(AbortSignal) })
    return ok("Office")
  })
  await ready()
  expect(reports.at(-1)).toEqual({ machine: "Office", capabilities: { accessibility: "missing" } })
  await reads.refresh(async () => ({ status: "failed", error: { code: "internal_error", message: "Unavailable" } }))
  expect(reports.at(-1)).toEqual({ machine: undefined, capabilities: {} })
  await ready()
  await reads.refresh(() => Promise.reject(new Error("Disconnected")))
  expect(reports.at(-1)).toEqual({ machine: undefined, capabilities: {} })
})

test("superseded or cross-source access responses never overwrite a newer report", async () => {
  let source = origin
  const machines: (string | undefined)[] = []
  const reads = accessCapabilities(() => source, report => machines.push(report.machine))
  const old = Promise.withResolvers<RemoteRequestOutcome>()
  const first = reads.refresh(() => old.promise)
  await reads.refresh(async () => ok("Current"))
  old.resolve(ok("Stale"))
  await first
  for (const change of [{ owner: "owner-b" }, { deviceID: "dev_b" }, { sessionID: "ses_b" }, { generation: 2 }]) {
    source = origin
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const pending = reads.refresh(() => held.promise)
    source = { ...origin, ...change }
    held.resolve(ok("Wrong machine"))
    await pending
  }
  expect(machines).toEqual(["Current"])
})

test("access recovery lists only permissions for the active control surface", () => {
  const missing = ["accessibility", "screenRecording", "microphone", "extensionAttended", "helperAttended", "other"]
  expect(missingInteractionAccess(missing, "macos")).toEqual(["accessibility", "screenRecording", "helperAttended"])
  expect(missingInteractionAccess(missing, "chrome")).toEqual(["extensionAttended"])
  expect(missingInteractionAccess(missing, undefined)).toEqual([])
})
