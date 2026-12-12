import { expect, test } from "bun:test"
import { admitContentRead } from "../../../src/relay/read-admission"
import type { RelayAuthority } from "../../../src/relay/read-admission"

test("only one HTTP read can claim a transfer after overlapping authorization", async () => {
  const identity = {
    connectionID: "browser-peer",
    role: "client" as const,
    ownerID: "owner-a",
    deviceID: "device-a",
    browserSessionID: "browser-a",
    credentialExpiresAt: 10,
  }
  const peer = { identity, connection: { state: "established", connectionEpoch: "epoch-a" } }
  const admission = {
    peer,
    cancelled: false,
    clientTransferID: "transfer-a",
    start: { byteCount: 1n, chunkCount: 1 },
    dispatch: {
      request: { scope: { target: { case: "session", value: "ses_attachment" } } },
      operation: { diagnosticName: "session.attachment.read" },
    },
  }
  const owningPeer = Object.assign(peer, { requests: new Map([["request-a", admission]]) })
  const headers = new Headers({
    "x-ycoding-owner": identity.ownerID,
    "x-ycoding-device": identity.deviceID,
    "x-ycoding-browser-session": identity.browserSessionID,
    "x-ycoding-connection-epoch": peer.connection.connectionEpoch,
    "x-ycoding-request-id": "request-a",
    "x-ycoding-transfer-id": "transfer-a",
    "x-ycoding-target-session": "ses_attachment",
    "x-ycoding-target-digest": "fixture-digest",
  })
  const httpReads = new Map<typeof admission, true>()
  const forwards = new Set([{ to: peer, key: "bulkStart:transfer-a", handed: 1n }])
  const entered = Promise.withResolvers<void>()
  const authorized = Promise.withResolvers<RelayAuthority>()
  let calls = 0
  const authority = {
    peers: new Map([[identity.connectionID, owningPeer]]),
    deps: {
      now: () => 1,
      authorizeClientCommand: () => {
        if (++calls === 2) entered.resolve()
        return authorized.promise
      },
      authorizeAgentCommand: async (): Promise<RelayAuthority> => ({ ok: false, reason: "unexpected_peer_role" }),
    },
    drop: () => {
      throw new Error("unexpected peer drop")
    },
  }
  const read = () =>
    admitContentRead(
      new Request("http://127.0.0.1/", { headers }),
      false,
      authority,
      httpReads,
      forwards,
      () => ({ sessionID: "ses_attachment", target: "fixture-digest" }),
      ({ admission }) => {
        httpReads.set(admission, true)
        return new Response(null)
      },
    )

  const reads = [read(), read()]
  await entered.promise
  authorized.resolve({ ok: true, ownerID: identity.ownerID })
  const responses = await Promise.all(reads)
  expect(responses.map((response) => response.status)).toEqual([200, 409])
  expect(await responses[1]!.text()).toBe("HTTP transfer is unavailable")
})
