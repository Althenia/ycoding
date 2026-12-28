export type RelayConnection = {
  readonly connectionID: string
  readonly role: "agent" | "client"
  readonly ownerID: string
  readonly deviceID: string
  readonly browserSessionID: string
  readonly credentialExpiresAt: number
}

export type RelayAuthority =
  | { readonly ok: true; readonly ownerID: string }
  | { readonly ok: false; readonly reason: string }

type RelayPeer = {
  readonly identity: RelayConnection
  readonly connection: { readonly state: string; readonly connectionEpoch: string }
}

type Authority<P> = {
  readonly peers: ReadonlyMap<string, P>
  readonly deps: {
    readonly now: () => number
    readonly authorizeClientCommand: (sessionID: string, deviceID: string) => Promise<RelayAuthority>
    readonly authorizeAgentCommand: (deviceID: string) => Promise<RelayAuthority>
  }
  readonly drop: (peer: P, code: number, reason: string, stage: string) => void
}

export function relayPeerAlive<P extends RelayPeer>(peers: ReadonlyMap<string, P>, peer: P) {
  return peers.get(peer.identity.connectionID) === peer && peer.connection.state !== "closed"
}

export function relayPeerCurrent<P extends RelayPeer>(peer: P, { peers, deps, drop }: Authority<P>) {
  if (!relayPeerAlive(peers, peer)) return false
  if (deps.now() < peer.identity.credentialExpiresAt) return true
  drop(peer, 4401, "DIRECTION", "credential-expired")
  return false
}

export type TrackRecordChecks = Map<RelayConnection, Promise<RelayAuthority>>

export async function authorizeRelayPeer<P extends RelayPeer>(peer: P, context: Authority<P>, record?: TrackRecordChecks) {
  if (!relayPeerCurrent(peer, context)) return false
  const identity = peer.identity
  const check = record?.get(identity) ?? (identity.role === "agent"
    ? context.deps.authorizeAgentCommand(identity.deviceID)
    : context.deps.authorizeClientCommand(identity.browserSessionID, identity.deviceID))
  record?.set(identity, check)
  const authority = await check
  if (!relayPeerCurrent(peer, context)) return false
  if (!authority.ok || authority.ownerID !== peer.identity.ownerID) {
    context.drop(
      peer,
      !authority.ok && ["revoked_session", "expired_session"].includes(authority.reason) ? 4401 : 4403,
      "DIRECTION",
      authority.ok ? "owner-mismatch" : "authority-refused",
    )
    return false
  }
  return true
}

type Forward = { readonly to: RelayPeer; readonly key: string; readonly handed?: bigint }
type Transfer = { readonly peer: RelayPeer; readonly clientTransferID?: string }
type Declaration = { readonly byteCount: bigint; readonly chunkCount: number }
type PendingRead = Transfer & {
  readonly cancelled: boolean
  readonly start?: Declaration
  readonly dispatch: {
    readonly request: { readonly scope?: { readonly target: { readonly case: string | undefined; readonly value?: unknown } } }
    readonly operation: { readonly diagnosticName: string }
  }
}

export function pendingBulkStart<T extends Forward>(forwards: ReadonlySet<T>, admission: Transfer) {
  return [...forwards].find(
    (forward) => forward.to === admission.peer && forward.key === `bulkStart:${admission.clientTransferID}`,
  )
}

export async function admitContentRead<
  A extends PendingRead,
  P extends RelayPeer & { readonly requests: ReadonlyMap<string, A> },
>(
  request: Request,
  message: boolean,
  authority: Authority<P>,
  httpReads: ReadonlyMap<A, unknown>,
  forwards: ReadonlySet<Forward>,
  decodeTarget: (admission: A, message: boolean) => { target: string; sessionID: string },
  open: (read: { peer: P; admission: A; start: Declaration; epoch: string; transferID: string }) => Response,
): Promise<Response> {
  const epoch = request.headers.get("x-ycoding-connection-epoch")
  const requestID = request.headers.get("x-ycoding-request-id")
  const transferID = request.headers.get("x-ycoding-transfer-id")
  const peer = [...authority.peers.values()].find(
    (peer) =>
      peer.identity.role === "client" &&
      peer.identity.ownerID === request.headers.get("x-ycoding-owner") &&
      peer.identity.deviceID === request.headers.get("x-ycoding-device") &&
      peer.identity.browserSessionID === request.headers.get("x-ycoding-browser-session") &&
      peer.connection.connectionEpoch === epoch,
  )
  const admission = requestID ? peer?.requests.get(requestID) : undefined
  const start = admission?.start
  if (
    !peer ||
    !admission ||
    !start ||
    admission.cancelled ||
    admission.clientTransferID !== transferID ||
    httpReads.has(admission) ||
    pendingBulkStart(forwards, admission)?.handed === undefined ||
    !(await authorizeRelayPeer(peer, authority))
  )
    return new Response("HTTP transfer is not owned by this connection", { status: 409 })

  const scope = admission.dispatch.request.scope?.target
  const operation = admission.dispatch.operation.diagnosticName
  if (
    scope?.case !== "session" ||
    scope.value !== request.headers.get("x-ycoding-target-session") ||
    operation !== (message ? "session.message" : "session.attachment.read")
  )
    return new Response("Invalid HTTP transfer target", { status: 400 })

  const { target, sessionID } = decodeTarget(admission, message)
  if (
    sessionID !== scope.value ||
    target !== request.headers.get(message ? "x-ycoding-target-message" : "x-ycoding-target-digest")
  )
    return new Response("Invalid HTTP transfer target", { status: 400 })

  if (
    !relayPeerAlive(authority.peers, peer) ||
    admission.cancelled ||
    request.signal.aborted ||
    httpReads.has(admission) ||
    pendingBulkStart(forwards, admission)?.handed === undefined
  )
    return new Response("HTTP transfer is unavailable", { status: 409 })

  if (start.chunkCount !== Number((start.byteCount + 65535n) / 65536n))
    return new Response("Invalid HTTP piece declaration", { status: 400 })

  return open({ peer, admission, start, epoch: epoch!, transferID })
}
