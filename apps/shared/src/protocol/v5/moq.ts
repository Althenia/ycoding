export const MOQ_SUBPROTOCOL = "qmux-01.moqt-16"

export type MoqSide = "initiator" | "responder"
export type MoqMode = "legacy" | "tracks" | "auto"
export type MoqActiveMode = "legacy" | "tracks"

type Bytes = Uint8Array<ArrayBuffer>

type OutSubgroupTuple = readonly [number, number, number, number, number, number]
type OutTrackTuple = readonly [number, string, number, number, number, readonly OutSubgroupTuple[]]
type InTrackTuple = readonly [number, string, number, number, number?]
type InStreamTuple = readonly [number, number, number, number, number, number, number]

export type MoqCarrierStateV1 = {
  readonly v: 1
  readonly side: MoqSide
  readonly flags: number
  readonly counters: readonly number[]
  readonly pending: boolean
}

export type MoqCarrierStateV2 = {
  readonly v: 2
  readonly nextHandle?: number
  readonly side: MoqSide
  readonly configured: MoqMode
  readonly mode?: MoqActiveMode
  readonly flags: number
  readonly counters: readonly number[]
  readonly outTracks?: readonly OutTrackTuple[]
  readonly inTracks?: readonly InTrackTuple[]
  readonly inStreams?: readonly InStreamTuple[]
  readonly pending: boolean
}

export type MoqCarrierState = MoqCarrierStateV1 | MoqCarrierStateV2

export type MoqClose = { readonly code?: number; readonly reason: string }

export type MoqTrackFrame = {
  readonly track: string
  readonly requestID: number
  readonly wireRequestID?: number
  readonly subgroup: number
  readonly bytes: Bytes
}

export type MoqTrackEvent =
  | { readonly type: "subscribe"; readonly requestID: number; readonly track: string; readonly receiptID?: string }
  | { readonly type: "subscribeOk"; readonly requestID: number; readonly track: string; readonly alias: number }
  | {
      readonly type: "subscribeError"
      readonly requestID: number
      readonly track: string
      readonly code: number
      readonly reason: string
    }
  | { readonly type: "unsubscribe"; readonly requestID: number; readonly track: string }
  | {
      readonly type: "publishDone"
      readonly requestID: number
      readonly track: string
      readonly code: number
      readonly streamCount: number
      readonly reason: string
    }
  | {
      readonly type: "subgroupReset"
      readonly requestID: number
      readonly track: string
      readonly subgroup: number
      readonly code: number
    }
  | { readonly type: "subgroupEnded"; readonly requestID: number; readonly track: string; readonly subgroup: number }
  | { readonly type: "trackFailed"; readonly requestID: number; readonly track: string; readonly code?: number }

export type MoqReceive = {
  readonly send: readonly Bytes[]
  readonly frames: readonly Bytes[]
  readonly ready: boolean
  readonly close?: MoqClose
  readonly failure?: "protocol" | "limit"
  readonly mode?: MoqActiveMode
  readonly trackFrames?: readonly MoqTrackFrame[]
  readonly events?: readonly MoqTrackEvent[]
}

export type MoqReceiveResult = MoqReceive & {
  readonly trackFrames: readonly MoqTrackFrame[]
  readonly events: readonly MoqTrackEvent[]
}

export const MOQ_NAMESPACE = ["ycoding", "v5"] as const
export const MOQ_TRACKS_NAMESPACE = ["ycoding", "v5", "tracks"] as const
export const MOQ_CONTROL_TRACK = "control"
export const MOQ_RECORD_BYTES = 16_382

export const MOQ_RESET_DELIVERY_TIMEOUT = 0x2

export const MOQ_PUBLISH_DONE_INTERNAL_ERROR = 0x0
export const MOQ_PUBLISH_DONE_UNAUTHORIZED = 0x1
export const MOQ_PUBLISH_DONE_TRACK_ENDED = 0x2
export const MOQ_PUBLISH_DONE_GOING_AWAY = 0x4
export const MOQ_PUBLISH_DONE_TOO_FAR_BEHIND = 0x6

export const MOQ_REQUEST_ERROR_UNAUTHORIZED = 0x1
export const MOQ_REQUEST_ERROR_NOT_SUPPORTED = 0x3
// Draft-15 renumbered REQUEST_ERROR: DOES_NOT_EXIST is 0x10; 0x4 is only draft-14's TRACK_DOES_NOT_EXIST.
export const MOQ_REQUEST_ERROR_DOES_NOT_EXIST = 0x10
export const MOQ_REQUEST_NOT_SUPPORTED = MOQ_REQUEST_ERROR_NOT_SUPPORTED
export const MOQ_REQUEST_DOES_NOT_EXIST = MOQ_REQUEST_ERROR_DOES_NOT_EXIST

const parametersFrame = 0x3f5153300d0a0d0an
const pingFrame = 0x348c67529ef8c7bdn
const pongFrame = 0x348c67529ef8c7ben
const connectionWindow = 4 * 1024 * 1024
const groupWindow = 2 * 1024 * 1024
const controlWindow = 65_536
const bidiWindow = 8
const uniWindow = 64
const legacyUniStreams = 4
const requestWindow = 64
const maxPendingDynamic = requestWindow * 4
const deliveryParameter = 0x594302
const partialRequests = 4
const extensionBytes = 65_536
const headerBytes = 32
const probeStreamID = 4
// moq-net Setup Option: the peer must not send unsolicited PUBLISH_NAMESPACE.
const solicitOption = 0x40b5a
const reasonBytes = 1_024
const utf8 = new TextEncoder()
const utf8Decode = new TextDecoder()
const namespaceBytes = MOQ_NAMESPACE.map((part) => utf8.encode(part))
const tracksNamespaceBytes = MOQ_TRACKS_NAMESPACE.map((part) => utf8.encode(part))
const controlTrackBytes = utf8.encode(MOQ_CONTROL_TRACK)

const v1FlagCount = 10
const flagNames = [
  "started",
  "peerParams",
  "setup",
  "subscribeSent",
  "subscribed",
  "accepted",
  "header",
  "extensions",
  "ended",
  "closed",
  "probeOpened",
  "probeDone",
] as const

const v1CounterCount = 27
const counterNames = [
  "peerData",
  "sentData",
  "controlSent",
  "controlLimit",
  "groupSent",
  "groupLimit",
  "peerBidi",
  "peerUni",
  "replyLimit",
  "recvData",
  "dataGranted",
  "controlRecv",
  "controlGranted",
  "groupRecv",
  "groupGranted",
  "bidiOpened",
  "bidiGranted",
  "uniOpened",
  "requestLimit",
  "requestGranted",
  "requestNext",
  "peerSubscription",
  "subscriptionAlias",
  "headerAlias",
  "groupStream",
  "nextOut",
  "nextIn",
  "uniGranted",
  "outUniNext",
  "peerUniLimit",
  "peerBidiRemoteLimit",
  "localRequestNext",
  "baseRequestId",
  "probeSent",
  "probeLimit",
  "probeRecv",
  "probeGranted",
] as const

const optionalCounters = new Set<string>([
  "peerSubscription",
  "subscriptionAlias",
  "headerAlias",
  "groupStream",
  "baseRequestId",
])

type FlagName = (typeof flagNames)[number]
type CounterName = (typeof counterNames)[number]
type State = Record<FlagName, boolean> & Record<CounterName, number>
type Phase = "header" | "delta" | "extensionLength" | "extension" | "length" | "payload"
type Reply = { readonly id: number; data: Uint8Array; offset: number; limit: number; readonly fin: boolean }

type OutSubgroupStream = {
  id: number
  readonly requestID: number
  readonly subgroup: number
  readonly priority: number
  sent: number
  limit: number
  readonly out: Uint8Array[]
  queuedBytes: number
  nextOut: number
  fin: boolean
  closed: boolean
}

type OutTrack = {
  readonly requestID: number
  readonly track: string
  readonly alias: number
  readonly priority: number
  streamCount: number
  ending?: string
  readonly subgroups: Map<number, OutSubgroupStream>
}

type InTrack = {
  readonly requestID: number
  readonly wireRequestID: number
  readonly track: string
  alias: number
  accepted: boolean
  streamCount: number
  ending?: Extract<MoqTrackEvent, { type: "publishDone" }>
}

type InUniStream = {
  readonly id: number
  recv: number
  granted: number
  phase: Phase
  pendingBytes: number[]
  skip: number
  payload: Bytes
  written: number
  header: boolean
  extensions: boolean
  alias: number
  subgroup: number
  nextIn: number
  kind: "pending" | "base" | "dynamic" | "discarded"
  readonly pendingFrames: Bytes[]
  failed?: boolean
  ended?: { readonly kind: "fin" } | { readonly kind: "reset"; readonly code: number }
}

type BlockedRequest = {
  readonly requestID: number
  readonly kind: "probe" | "base"
  readonly data: Bytes
}

type RestoredCarrier = {
  readonly nextHandle?: number
  readonly side: MoqSide
  readonly configured: MoqMode
  readonly mode?: MoqActiveMode
  readonly state: State
  readonly outTracks: Map<number, OutTrack>
  readonly outUniById: Map<number, OutSubgroupStream>
  readonly inTracks: Map<number, InTrack>
  readonly inTrackByAlias: Map<number, InTrack>
  readonly inUniStreams: Map<number, InUniStream>
}

class Failure extends Error {
  constructor(readonly kind: "protocol" | "limit") {
    super(`MoQ carrier ${kind} failure`)
  }
}

function check(condition: boolean, kind: "protocol" | "limit" = "protocol"): asserts condition {
  if (!condition) throw new Failure(kind)
}

export class MoqCarrier {
  readonly side: MoqSide
  readonly #configured: MoqMode
  readonly #maxIncomingFrameBytes: number
  readonly #state: State
  readonly #emitted: Bytes[] = []
  readonly #received: Bytes[] = []
  readonly #trackFrames: MoqTrackFrame[] = []
  readonly #events: MoqTrackEvent[] = []
  readonly #requests = new Map<number, Uint8Array>()
  readonly #controlOut: Uint8Array[] = []
  readonly #groupOut: Uint8Array[] = []
  readonly #probeOut: Uint8Array[] = []
  readonly #replies: Reply[] = []
  readonly #queued: Uint8Array[] = []
  readonly #blockedRequests: BlockedRequest[] = []
  readonly #pendingDynamic = new Map<number, { track: string; receipts: boolean }>()
  #nextHandle: number
  readonly #lastServed = new Map<number, number>()
  readonly #pendingPeerSubscribes = new Map<number, string>()
  readonly #outTracks: Map<number, OutTrack>
  readonly #outUniById: Map<number, OutSubgroupStream>
  readonly #inTracks: Map<number, InTrack>
  readonly #inTrackByAlias: Map<number, InTrack>
  readonly #inUniStreams: Map<number, InUniStream>
  #mode?: MoqActiveMode
  #control: Uint8Array = new Uint8Array(0)
  #probeIn: Uint8Array = new Uint8Array(0)
  #blockedRequestLimit = -1
  #blockedUniLimit = -1
  #close?: MoqClose

  private constructor(restored: RestoredCarrier, maxIncomingFrameBytes: number) {
    if (!Number.isSafeInteger(maxIncomingFrameBytes) || maxIncomingFrameBytes < 1)
      throw new RangeError("maxIncomingFrameBytes must be a positive integer")
    this.side = restored.side
    this.#configured = restored.configured
    this.#mode = restored.mode
    this.#maxIncomingFrameBytes = maxIncomingFrameBytes
    this.#state = restored.state
    this.#nextHandle = restored.nextHandle ?? restored.state.localRequestNext
    for (const entry of restored.inTracks.values()) this.#nextHandle = Math.max(this.#nextHandle, entry.requestID + 2)
    this.#outTracks = restored.outTracks
    this.#outUniById = restored.outUniById
    this.#inTracks = restored.inTracks
    this.#inTrackByAlias = restored.inTrackByAlias
    this.#inUniStreams = restored.inUniStreams
  }

  static create(options: { side: MoqSide; maxIncomingFrameBytes: number; mode?: MoqMode }) {
    if (options.side !== "initiator" && options.side !== "responder") throw new TypeError("Invalid MoQ side")
    const configured = options.mode ?? "auto"
    if (configured !== "legacy" && configured !== "tracks" && configured !== "auto")
      throw new TypeError("Invalid MoQ mode")
    const initial: Partial<Record<CounterName, number>> = {
      dataGranted: connectionWindow,
      controlGranted: controlWindow,
      groupGranted: groupWindow,
      bidiGranted: bidiWindow,
      uniGranted: uniWindow,
      requestGranted: requestWindow,
      localRequestNext: options.side === "initiator" ? 0 : 1,
      probeGranted: controlWindow,
    }
    const state = stateFrom(
      () => false,
      (name) => initial[name] ?? (optionalCounters.has(name) ? -1 : 0),
    )
    return new MoqCarrier(
      {
        side: options.side,
        configured,
        mode: undefined,
        state,
        outTracks: new Map(),
        outUniById: new Map(),
        inTracks: new Map(),
        inTrackByAlias: new Map(),
        inUniStreams: new Map(),
      },
      options.maxIncomingFrameBytes,
    )
  }

  static restore(state: MoqCarrierState, options: { maxIncomingFrameBytes: number }) {
    return new MoqCarrier(restoredCarrier(state), options.maxIncomingFrameBytes)
  }

  get ready() {
    return this.#state.subscribed && this.#state.accepted
  }

  get mode(): MoqActiveMode | undefined {
    return this.#mode
  }

  get ended() {
    return this.#state.ended
  }

  snapshot(): MoqCarrierState {
    const outTracks: OutTrackTuple[] = [...this.#outTracks.values()].map((track) => [
      track.requestID,
      track.track,
      track.alias,
      track.priority,
      track.streamCount,
      [...track.subgroups.values()].map(
        (stream): OutSubgroupTuple => [
          stream.subgroup,
          stream.id,
          stream.priority,
          stream.sent,
          stream.limit,
          stream.nextOut,
        ],
      ),
    ])
    const inTracks: InTrackTuple[] = [...this.#inTracks.values()]
      .filter((track) => track.accepted)
      .map((track): InTrackTuple => track.requestID === track.wireRequestID
        ? [track.requestID, track.track, track.alias, track.streamCount]
        : [track.requestID, track.track, track.alias, track.streamCount, track.wireRequestID])
    const inStreams: InStreamTuple[] = [...this.#inUniStreams.values()]
      .filter((stream) => stream.kind === "dynamic" || stream.kind === "discarded")
      .map((stream) => [
        stream.id,
        stream.recv,
        stream.granted,
        stream.alias,
        stream.subgroup,
        stream.nextIn,
        (stream.header ? 1 : 0) | (stream.extensions ? 2 : 0) | (stream.kind === "discarded" ? 4 : 0),
      ])
    return {
      v: 2,
      ...(this.#nextHandle > this.#state.localRequestNext && { nextHandle: this.#nextHandle }),
      side: this.side,
      configured: this.#configured,
      ...(this.#mode ? { mode: this.#mode } : {}),
      flags: flagNames.reduce((bits, name, index) => (this.#state[name] ? bits | (1 << index) : bits), 0),
      counters: counterNames.map((name) => this.#state[name]),
      ...(outTracks.length > 0 ? { outTracks } : {}),
      ...(inTracks.length > 0 ? { inTracks } : {}),
      ...(inStreams.length > 0 ? { inStreams } : {}),
      pending: this.#pending(),
    }
  }

  start() {
    if (this.#state.started) throw new Error("MoQ carrier already started")
    this.#state.started = true
    const limits = (
      [
        [4, connectionWindow],
        [5, controlWindow],
        [6, controlWindow],
        [7, groupWindow],
        [8, bidiWindow],
        [9, this.#state.uniGranted],
      ] as const
    ).map(([key, value]) => join(varint(key), sized(varint(value))))
    this.#emit(join(varint(parametersFrame), sized(join(...limits))))
    return this.#records()
  }

  receive(message: Uint8Array): MoqReceiveResult {
    if (!this.#state.started) throw new Error("MoQ carrier not started")
    if (this.#state.ended)
      return {
        send: [],
        frames: [],
        trackFrames: [],
        events: [],
        ready: this.ready,
        ...(this.#mode ? { mode: this.#mode } : {}),
      }
    const failure = this.#guard(() => this.#record(message))
    const frames = this.#received.splice(0)
    const trackFrames = this.#trackFrames.splice(0)
    const events = this.#events.splice(0)
    const close = this.#close
    this.#close = undefined
    if (failure || this.#state.ended) {
      this.#state.ended = true
      this.#discard()
      this.#emitted.length = 0
      return {
        send: [],
        frames,
        trackFrames,
        events,
        ready: this.ready,
        ...(this.#mode ? { mode: this.#mode } : {}),
        ...(close && { close }),
        ...(failure && { failure }),
      }
    }
    this.#grant()
    this.#flush()
    return {
      send: this.#records(),
      frames,
      trackFrames,
      events,
      ready: this.ready,
      ...(this.#mode ? { mode: this.#mode } : {}),
    }
  }

  send(frame: Uint8Array) {
    if (frame.length === 0) throw new TypeError("MoQ objects cannot be empty")
    if (this.#state.ended) return []
    if (!this.#state.accepted) {
      this.#queued.push(frame)
      return []
    }
    this.#object(frame)
    this.#flush()
    return this.#records()
  }

  subscribe(track: string, receipts = false): { readonly requestID: number; readonly send: readonly Bytes[] } {
    if (track.length === 0) throw new TypeError("MoQ track name cannot be empty")
    if (this.#mode !== "tracks") throw new Error("MoQ carrier is not in tracks mode")
    if (this.#state.ended) throw new Error("MoQ carrier has ended")
    if (this.#pendingDynamic.size >= maxPendingDynamic) throw new RangeError("MoQ pending subscribe limit exceeded")
    const requestID = Math.max(this.#state.localRequestNext, this.#nextHandle)
    if (!Number.isSafeInteger(requestID + 2)) throw new RangeError("MoQ request handle exhausted")
    this.#nextHandle = requestID + 2
    this.#pendingDynamic.set(requestID, { track, receipts })
    this.#drainBlockedRequests()
    this.#flush()
    return { requestID, send: this.#records() }
  }

  #sendDynamic(requestID: number, track: string, receipts: boolean) {
    const wireRequestID = this.#allocLocalRequest()
    this.#inTracks.set(wireRequestID, { requestID, wireRequestID, track, alias: -1, accepted: false, streamCount: 0 })
    const encoded = message(
      0x03,
      join(
        varint(wireRequestID),
        encodeNamespace(tracksNamespaceBytes),
        sized(utf8.encode(track)),
        varint(receipts ? 2 : 1),
        varint(0x10),
        varint(1),
        ...(receipts ? [varint(deliveryParameter - 0x10), varint(1)] : []),
      ),
    )
    this.#controlOut.push(encoded)
  }

  unsubscribe(requestID: number): readonly Bytes[] {
    if (this.#state.ended) return []
    if (this.#pendingDynamic.delete(requestID)) return []
    const entry = [...this.#inTracks.values()].find((item) => item.requestID === requestID)
    if (!entry) return []
    this.#inTracks.delete(entry.wireRequestID)
    if (entry.alias >= 0) {
      this.#inTrackByAlias.delete(entry.alias)
      this.#discardIncomingAlias(entry.alias, true)
    }
    this.#controlOut.push(message(0x0a, varint(entry.wireRequestID)))
    this.#pruneOrphanPendingStreams()
    this.#flush()
    return this.#records()
  }

  acceptSubscribe(requestID: number, priority = 0): readonly Bytes[] {
    if (!Number.isInteger(priority) || priority < 0 || priority > 255)
      throw new RangeError("MoQ priority must be an integer between 0 and 255")
    if (this.#state.ended) return []
    const track = this.#pendingPeerSubscribes.get(requestID)
    if (track === undefined) return []
    this.#pendingPeerSubscribes.delete(requestID)
    const alias = requestID
    this.#outTracks.set(requestID, {
      requestID,
      track,
      alias,
      priority,
      streamCount: 0,
      subgroups: new Map(),
    })
    this.#controlOut.push(message(0x04, join(varint(requestID), varint(alias), varint(0))))
    this.#flush()
    return this.#records()
  }

  rejectSubscribe(requestID: number, code: number, reason: string): readonly Bytes[] {
    if (!Number.isSafeInteger(code) || code < 0) throw new RangeError("Invalid MoQ request error code")
    if (this.#state.ended) return []
    if (!this.#pendingPeerSubscribes.delete(requestID)) return []
    this.#controlOut.push(requestError(requestID, code, reason))
    this.#flush()
    return this.#records()
  }

  sendOnTrack(
    requestID: number,
    frame: Uint8Array,
    options?: { readonly subgroup?: number; readonly priority?: number },
  ): readonly Bytes[] {
    if (frame.length === 0) throw new TypeError("MoQ objects cannot be empty")
    if (this.#state.ended) return []
    const track = this.#outTracks.get(requestID)
    if (!track || track.ending !== undefined) return []
    const subgroup = options?.subgroup ?? 0
    if (!Number.isSafeInteger(subgroup) || subgroup < 0) throw new RangeError("Invalid MoQ subgroup")
    const priority = options?.priority ?? track.priority
    if (!Number.isInteger(priority) || priority < 0 || priority > 255)
      throw new RangeError("MoQ priority must be an integer between 0 and 255")
    const stream = this.#subgroupStream(track, subgroup, priority)
    if (stream.fin || stream.closed) throw new Error("MoQ subgroup stream already ended")
    const header = join(varint(0), varint(frame.length))
    stream.out.push(header, frame)
    stream.queuedBytes += header.length + frame.length
    stream.nextOut++
    this.#flush()
    return this.#records()
  }

  resetSubgroup(requestID: number, subgroup: number, code = MOQ_RESET_DELIVERY_TIMEOUT): readonly Bytes[] {
    if (!Number.isSafeInteger(code) || code < 0) throw new RangeError("Invalid MoQ reset code")
    if (this.#state.ended) return []
    const track = this.#outTracks.get(requestID)
    const stream = track?.subgroups.get(subgroup)
    if (!track || !stream || stream.closed) return []
    stream.out.length = 0
    stream.queuedBytes = 0
    stream.closed = true
    track.subgroups.delete(subgroup)
    this.#outUniById.delete(stream.id)
    if (stream.sent > 0)
      this.#emit(join(varint(0x04), varint(stream.id), varint(code), varint(stream.sent)))
    if (stream.sent === 0) {
      this.#releaseUnopened(stream)
      track.streamCount--
    }
    this.#flush()
    return this.#records()
  }

  finishSubgroup(requestID: number, subgroup: number): readonly Bytes[] {
    if (this.#state.ended) return []
    const track = this.#outTracks.get(requestID)
    const stream = track?.subgroups.get(subgroup)
    if (!track || !stream || stream.fin || stream.closed) return []
    stream.fin = true
    this.#flush()
    return this.#records()
  }

  publishDone(requestID: number, code: number, reason: string): readonly Bytes[] {
    if (!Number.isSafeInteger(code) || code < 0) throw new RangeError("Invalid MoQ publish done code")
    if (this.#state.ended) return []
    const track = this.#outTracks.get(requestID)
    if (!track) return []
    if (code === MOQ_PUBLISH_DONE_TRACK_ENDED) {
      track.ending = reason
      for (const stream of track.subgroups.values()) stream.fin = true
      this.#flush()
      return this.#records()
    }
    this.#outTracks.delete(requestID)
    const closing: { readonly id: number; readonly sent: number }[] = []
    for (const stream of track.subgroups.values()) {
      stream.out.length = 0
      stream.queuedBytes = 0
      stream.closed = true
      this.#outUniById.delete(stream.id)
      if (stream.sent === 0) {
        this.#releaseUnopened(stream)
        track.streamCount--
        continue
      }
      closing.push({ id: stream.id, sent: stream.sent })
    }
    track.subgroups.clear()
    this.#controlOut.push(
      message(0x0b, join(varint(requestID), varint(code), varint(track.streamCount), sized(utf8.encode(reason)))),
    )
    this.#flush()
    for (const stream of closing)
      this.#emit(join(varint(0x04), varint(stream.id), varint(MOQ_RESET_DELIVERY_TIMEOUT), varint(stream.sent)))
    return this.#records()
  }

  trackQueuedBytes(requestID: number): number {
    const track = this.#outTracks.get(requestID)
    if (!track) return 0
    return [...track.subgroups.values()].reduce((total, stream) => total + stream.queuedBytes, 0)
  }

  close(code: number, reason: string) {
    if (!Number.isSafeInteger(code) || code < 0) throw new RangeError("Invalid close code")
    if (this.#state.closed) return []
    if (this.#state.started && !this.#state.ended) this.#flush()
    const text = utf8.encode(reason).subarray(0, reasonBytes)
    this.#state.ended = true
    this.#state.closed = true
    this.#discard()
    this.#emit(join(varint(0x1d), varint(code + 64), sized(text)))
    return this.#records()
  }

  #guard(work: () => void) {
    try {
      work()
      return undefined
    } catch (error) {
      if (error instanceof Failure) return error.kind
      throw error
    }
  }

  #pending() {
    const baseOrDynamicInPending = [...this.#inUniStreams.values()].some(
      (stream) =>
        stream.kind === "pending" ||
        stream.pendingFrames.length > 0 ||
        stream.pendingBytes.length > 0 ||
        (stream.phase !== "delta" && stream.phase !== "header"),
    )
    const dynamicOutPending = [...this.#outUniById.values()].some(
      (stream) => stream.out.length > 0 || (stream.fin && !stream.closed),
    )
    const unresolvedSubscribes = [...this.#inTracks.values()].some((track) => !track.accepted || track.ending !== undefined)
    return (
      this.#control.length > 0 ||
      this.#probeIn.length > 0 ||
      this.#probeOut.length > 0 ||
      (this.#state.probeOpened && !this.#state.probeDone) ||
      this.#requests.size > 0 ||
      this.#controlOut.length > 0 ||
      this.#groupOut.length > 0 ||
      this.#replies.length > 0 ||
      this.#queued.length > 0 ||
      this.#blockedRequests.length > 0 ||
      this.#pendingDynamic.size > 0 ||
      this.#pendingPeerSubscribes.size > 0 ||
      unresolvedSubscribes ||
      dynamicOutPending ||
      [...this.#outTracks.values()].some((track) => track.ending !== undefined) ||
      baseOrDynamicInPending
    )
  }

  #discard() {
    this.#controlOut.length = 0
    this.#groupOut.length = 0
    this.#probeOut.length = 0
    this.#replies.length = 0
    this.#queued.length = 0
    this.#blockedRequests.length = 0
    this.#pendingDynamic.clear()
    this.#requests.clear()
    this.#pendingPeerSubscribes.clear()
    this.#outTracks.clear()
    this.#outUniById.clear()
    this.#inTracks.clear()
    this.#inTrackByAlias.clear()
    this.#inUniStreams.clear()
    this.#control = new Uint8Array(0)
    this.#probeIn = new Uint8Array(0)
  }

  #emit(frame: Bytes) {
    this.#emitted.push(frame)
  }

  #records() {
    const records = this.#emitted.reduce<{ parts: Bytes[]; size: number }[]>((groups, frame) => {
      const last = groups.at(-1)
      if (last && last.size + frame.length <= MOQ_RECORD_BYTES) {
        last.parts.push(frame)
        last.size += frame.length
        return groups
      }
      groups.push({ parts: [frame], size: frame.length })
      return groups
    }, [])
    this.#emitted.length = 0
    return records.map((record) => (record.parts.length === 1 ? record.parts[0]! : join(...record.parts)))
  }

  #record(message: Uint8Array) {
    check(message.length > 0 && message.length <= MOQ_RECORD_BYTES)
    const record = new Cursor(message)
    while (record.remaining > 0 && !this.#state.ended) {
      const type = record.big()
      if (type === 0n) continue
      if (type === parametersFrame) {
        this.#parameters(record)
        continue
      }
      check(this.#state.peerParams)
      if (type >= 0x08n && type <= 0x0fn) this.#stream(Number(type), record)
      if (type < 0x08n || type > 0x0fn) this.#transport(type, record)
    }
  }

  #transport(type: bigint, record: Cursor) {
    const state = this.#state
    if (type === pingFrame) {
      this.#emit(join(varint(pongFrame), varint(record.big())))
      return
    }
    if (type === 0x04n) {
      const id = record.number()
      const code = record.limit()
      this.#reset(id, code, record.limit())
      return
    }
    if (type === 0x05n) {
      const id = record.number()
      const code = record.limit()
      this.#stopSending(id, code)
      return
    }
    if (type === 0x11n) {
      this.#maxStreamData(record.number(), record.limit())
      return
    }
    if (type === 0x1cn) {
      record.big()
      record.big()
      this.#peerClose(-1n, record.sized())
      return
    }
    if (type === 0x1dn) {
      this.#peerClose(record.big() - 64n, record.sized())
      return
    }
    if (type === 0x15n) record.big()
    if (type === pongFrame || type === 0x14n || type === 0x15n || type === 0x16n || type === 0x17n) {
      record.big()
      return
    }
    check(type === 0x10n || type === 0x12n || type === 0x13n)
    const value = record.limit()
    if (type === 0x10n) state.peerData = Math.max(state.peerData, value)
    if (type === 0x12n) state.peerBidi = Math.max(state.peerBidi, value)
    if (type === 0x13n) {
      state.peerUni = Math.max(state.peerUni, value)
      if (state.peerUni > this.#blockedUniLimit) this.#blockedUniLimit = -1
    }
  }

  #peerClose(code: bigint, reason: Uint8Array) {
    const text = utf8Decode.decode(reason)
    this.#close =
      code >= 0n && code <= BigInt(Number.MAX_SAFE_INTEGER) ? { code: Number(code), reason: text } : { reason: text }
    this.#state.ended = true
    this.#state.closed = true
  }

  #parameters(record: Cursor) {
    const state = this.#state
    check(!state.peerParams)
    const options = new Cursor(record.sized())
    const seen = new Set<bigint>()
    while (options.remaining > 0) {
      const key = options.big()
      const value = new Cursor(options.sized())
      check(!seen.has(key))
      seen.add(key)
      check(key !== 0n && key !== 2n && key !== 3n && (key < 0x0an || key > 0x10n))
      if (key < 4n || key > 9n) continue
      const limit = value.limit()
      check(value.remaining === 0)
      if (key === 4n) state.peerData = limit
      if (key === 5n) {
        state.replyLimit = limit
        if (this.side === "responder") state.controlLimit = limit
      }
      if (key === 6n) {
        state.peerBidiRemoteLimit = limit
        if (this.side === "initiator") {
          state.controlLimit = limit
          state.probeLimit = limit
        }
      }
      if (key === 7n) {
        state.peerUniLimit = limit
        state.groupLimit = limit
      }
      if (key === 8n) state.peerBidi = limit
      if (key === 9n) state.peerUni = limit
    }
    state.peerParams = true
    // CLIENT_SETUP waits for the peer's stream limits, which start at zero in QMux.
    if (this.side === "initiator") this.#controlOut.push(this.#setupMessage(0x20))
  }

  #stream(type: number, record: Cursor) {
    const state = this.#state
    const id = record.number()
    const offset = type & 4 ? record.number() : 0
    const data = type & 2 ? record.sized() : record.take(record.remaining)
    const fin = (type & 1) !== 0
    state.recvData += data.length
    check(state.recvData <= state.dataGranted)
    const peerBit = this.side === "initiator" ? 1 : 0
    const uni = (id & 2) !== 0
    if (id === 0) return this.#controlData(offset, data, fin)
    if (id === probeStreamID && this.side === "initiator") return this.#probeData(offset, data, fin)
    check((id & 1) === peerBit)
    if (uni) return this.#groupData(id, offset, data, fin)
    this.#requestData(id, offset, data, fin)
  }

  #controlData(offset: number, data: Uint8Array, fin: boolean) {
    const state = this.#state
    check(!fin && offset === state.controlRecv && (this.side === "responder" || state.controlSent > 0))
    state.controlRecv += data.length
    check(state.controlRecv <= state.controlGranted)
    if (this.side === "responder") state.bidiOpened = Math.max(state.bidiOpened, 1)
    const bytes = join(this.#control, data)
    const consumed = this.#messages(bytes, (type, body) => this.#controlMessage(type, body))
    this.#control = bytes.slice(consumed)
  }

  #probeData(offset: number, data: Uint8Array, fin: boolean) {
    const state = this.#state
    check(state.probeOpened && offset === state.probeRecv)
    state.probeRecv += data.length
    check(state.probeRecv <= state.probeGranted)
    const bytes = join(this.#probeIn, data)
    const consumed = this.#messages(bytes, (type, body) => this.#probeMessage(type, body))
    this.#probeIn = bytes.slice(consumed)
    if (fin) check(state.probeDone && this.#probeIn.length === 0)
  }

  #probeMessage(type: number, body: Cursor) {
    const state = this.#state
    if (!state.probeDone) {
      if (type === 0x07) {
        check(body.number() === 0)
        body.parameters()
        check(body.remaining === 0)
        state.probeDone = true
        if (this.#mode === undefined) {
          this.#mode = "tracks"
          this.#subscribeWhenAllowed()
          return
        }
        check(this.#mode === "tracks")
        return
      }
      if (type === 0x05) {
        check(body.number() === 0)
        body.number()
        body.big()
        body.sized()
        check(body.remaining === 0)
        state.probeDone = true
        check(this.#configured !== "tracks")
        if (this.#mode === undefined) {
          this.#mode = "legacy"
          this.#subscribeWhenAllowed()
        }
        return
      }
      check(false)
    }
    check(type === 0x08 || type === 0x0e)
    body.namespace()
    check(body.remaining === 0)
  }

  #messages(bytes: Uint8Array, handle: (type: number, body: Cursor) => void) {
    const next = (offset: number) => {
      const header = varintAt(bytes, offset)
      if (!header || header[1] + 2 > bytes.length) return undefined
      const end = header[1] + 2 + ((bytes[header[1]]! << 8) | bytes[header[1] + 1]!)
      if (end > bytes.length) return undefined
      handle(header[0], new Cursor(bytes.subarray(header[1] + 2, end)))
      return end
    }
    let consumed = 0
    for (let end = next(0); end !== undefined; end = next(end)) consumed = end
    return consumed
  }

  #requestData(id: number, offset: number, data: Uint8Array, fin: boolean) {
    const state = this.#state
    const index = Math.floor(id / 4)
    check(index < state.bidiGranted)
    const opened = index >= state.bidiOpened
    if (opened) state.bidiOpened = index + 1
    const partial = this.#requests.get(id)
    if (!opened && partial === undefined) return
    check(offset === (partial?.length ?? 0))
    const bytes = join(partial ?? new Uint8Array(0), data)
    this.#requests.delete(id)
    const consumed = this.#messages(bytes.subarray(0, Math.min(bytes.length, firstMessageEnd(bytes))), (type, body) =>
      this.#namespaceRequest(id, type, body),
    )
    if (consumed > 0 || fin) return
    check(this.#requests.size < partialRequests)
    this.#requests.set(id, bytes)
  }

  #groupData(id: number, offset: number, data: Uint8Array, fin: boolean) {
    const state = this.#state
    const index = Math.floor(id / 4)
    check(index < state.uniGranted && state.subscribeSent)
    state.uniOpened = Math.max(state.uniOpened, index + 1)
    let stream = this.#inUniStreams.get(id)
    if (!stream) {
      check(offset === 0)
      check([...this.#inUniStreams.values()].filter((item) => item.kind === "pending").length < uniWindow, "limit")
      if (this.#mode === "legacy") check(state.groupStream === -1)
      stream = newInUniStream(id, 0, groupWindow)
      this.#inUniStreams.set(id, stream)
    }
    check(offset === stream.recv && stream.ended === undefined)
    stream.recv += data.length
    check(stream.recv <= stream.granted)
    if (stream.failed && stream.kind === "pending") {
      if (fin) stream.ended = { kind: "fin" }
      return
    }
    if (stream.kind === "base") state.groupRecv = stream.recv
    const incoming = stream
    const fault = this.#guard(() => {
      if (incoming.kind !== "discarded") this.#objects(incoming, data)
      if (fin) this.#handleIncomingFin(incoming)
    })
    if (!fault) return
    if (stream.kind === "pending" && stream.header && state.subscribed) {
      stream.failed = true
      stream.pendingFrames.length = 0
      stream.pendingBytes = []
      stream.payload = new Uint8Array(0)
      if (fin) stream.ended = { kind: "fin" }
      else this.#emit(join(varint(0x05), varint(id), varint(MOQ_RESET_DELIVERY_TIMEOUT)))
      return
    }
    if (stream.kind !== "dynamic") throw new Failure(fault)
    const track = this.#inTrackByAlias.get(stream.alias)
    if (fin) stream.ended = { kind: "fin" }
    this.#failSubgroup(stream, track)
    if (track) this.#completeIncomingTrack(track)
  }

  #discardStream(stream: InUniStream, stopCode?: number) {
    if (stream.ended) {
      this.#inUniStreams.delete(stream.id)
      return
    }
    if (stopCode !== undefined && !stream.failed && stream.kind !== "discarded")
      this.#emit(join(varint(0x05), varint(stream.id), varint(stopCode)))
    stream.kind = "discarded"
    stream.phase = "delta"
    stream.pendingFrames.length = 0
    stream.payload = new Uint8Array(0)
    stream.pendingBytes = []
  }

  #failSubgroup(stream: InUniStream, track?: InTrack) {
    this.#discardStream(stream, MOQ_RESET_DELIVERY_TIMEOUT)
    if (!track) return
    const requestID = track.requestID
    if (stream.subgroup === 0) {
      track.ending = undefined
      this.#events.push({ type: "trackFailed", track: track.track, requestID })
      return
    }
    this.#events.push({ type: "subgroupReset", track: track.track, requestID, subgroup: stream.subgroup, code: MOQ_RESET_DELIVERY_TIMEOUT })
  }

  #handleIncomingFin(stream: InUniStream) {
    if (stream.kind === "discarded") {
      this.#inUniStreams.delete(stream.id)
      return
    }
    if (stream.kind === "base" || this.#mode === "legacy") check(false)
    if (stream.kind === "pending") {
      check(stream.header && stream.phase === "delta" && stream.pendingBytes.length === 0)
      stream.ended = { kind: "fin" }
      return
    }
    check(stream.phase === "delta" && stream.pendingBytes.length === 0)
    this.#inUniStreams.delete(stream.id)
    const track = this.#inTrackByAlias.get(stream.alias)
    if (!track) return
    if (stream.subgroup >= 1)
      this.#events.push({
        type: "subgroupEnded",
        requestID: track.requestID,
        track: track.track,
        subgroup: stream.subgroup,
      })
    this.#completeIncomingTrack(track)
  }

  #objects(stream: InUniStream, data: Uint8Array) {
    const length = data.length
    const step = (at: number): number => {
      if (stream.kind === "discarded") return length
      if (stream.phase === "payload") {
        const count = Math.min(stream.payload.length - stream.written, length - at)
        stream.payload.set(data.subarray(at, at + count), stream.written)
        stream.written += count
        if (stream.written < stream.payload.length) return at + count
        const payload = stream.payload
        stream.payload = new Uint8Array(0)
        stream.written = 0
        stream.nextIn++
        stream.phase = "delta"
        this.#deliverObject(stream, payload)
        return at + count
      }
      if (stream.phase === "extension") {
        const count = Math.min(stream.skip, length - at)
        stream.skip -= count
        if (stream.skip === 0) stream.phase = "length"
        return at + count
      }
      stream.pendingBytes.push(data[at]!)
      if (stream.phase === "header") {
        this.#header(stream)
        return at + 1
      }
      if (stream.pendingBytes.length < 1 << (stream.pendingBytes[0]! >> 6)) return at + 1
      const value = varintAt(stream.pendingBytes, 0)?.[0] ?? -1
      stream.pendingBytes = []
      this.#field(stream, value)
      return at + 1
    }
    for (let at = 0; at < length; ) at = step(at)
  }

  #deliverObject(stream: InUniStream, payload: Bytes) {
    if (stream.kind === "base") {
      this.#state.nextIn++
      this.#received.push(payload)
      return
    }
    if (stream.kind === "dynamic") {
      const track = this.#inTrackByAlias.get(stream.alias)
      if (!track) return
      this.#trackFrames.push({
        track: track.track,
        requestID: track.requestID,
        ...(track.requestID !== track.wireRequestID && { wireRequestID: track.wireRequestID }),
        subgroup: stream.subgroup,
        bytes: payload,
      })
      return
    }
    if (stream.kind === "pending") stream.pendingFrames.push(payload)
  }

  #header(stream: InUniStream) {
    const bytes = stream.pendingBytes
    check(bytes.length <= headerBytes)
    const type = varintAt(bytes, 0)
    if (!type) return
    const priority = type[0] >= 0x10 && type[0] <= 0x1d
    const base = priority ? type[0] : type[0] - 0x20
    check(base >= 0x10 && base <= 0x1d && (base & 6) !== 6)
    const alias = varintAt(bytes, type[1])
    const group = alias && varintAt(bytes, alias[1])
    const subgroup = group && ((base & 4) === 0 ? ([0, group[1]] as const) : varintAt(bytes, group[1]))
    if (!alias || !group || !subgroup) return
    const end = subgroup[1] + (priority ? 1 : 0)
    if (bytes.length < end) return
    check(bytes.length === end && group[0] === 0)
    stream.header = true
    // moq-net 0.3.24 attaches timestamp extensions to every pre-draft-20 object; they are skipped unread.
    stream.extensions = (base & 1) !== 0
    stream.alias = alias[0]
    stream.subgroup = subgroup[0]
    stream.pendingBytes = []
    stream.phase = "delta"
    this.#classifyStream(stream)
  }

  #classifyStream(stream: InUniStream) {
    const state = this.#state
    const isBase =
      this.#mode === "legacy" || (state.subscriptionAlias !== -1 && stream.alias === state.subscriptionAlias)
    if (isBase) {
      stream.kind = "base"
      check(stream.subgroup === 0)
      check(state.groupStream === -1 || state.groupStream === stream.id)
      check(state.subscriptionAlias === -1 || state.subscriptionAlias === stream.alias)
      check(state.headerAlias === -1 || state.headerAlias === stream.alias)
      state.groupStream = stream.id
      state.groupRecv = stream.recv
      state.groupGranted = stream.granted
      state.header = true
      state.extensions = stream.extensions
      state.headerAlias = stream.alias
      return
    }
    const dynamic = this.#inTrackByAlias.get(stream.alias)
    if (dynamic) {
      stream.kind = "dynamic"
      dynamic.streamCount++
      check(!this.#hasActiveSubgroup(stream.alias, stream.subgroup, stream.id))
      return
    }
    const hasPendingSubscribe = !state.subscribed || [...this.#inTracks.values()].some((track) => !track.accepted)
    if (hasPendingSubscribe) {
      stream.kind = "pending"
      return
    }
    stream.kind = "discarded"
    this.#emit(join(varint(0x05), varint(stream.id), varint(0)))
  }

  #hasActiveSubgroup(alias: number, subgroup: number, excludeID: number) {
    return [...this.#inUniStreams.values()].some(
      (entry) =>
        entry.id !== excludeID &&
        entry.kind === "dynamic" &&
        entry.alias === alias &&
        entry.subgroup === subgroup &&
        entry.ended === undefined,
    )
  }

  #field(stream: InUniStream, value: number) {
    check(value >= 0)
    if (stream.phase === "delta") {
      check(value === 0)
      stream.phase = stream.extensions ? "extensionLength" : "length"
      return
    }
    if (stream.phase === "extensionLength") {
      check(value <= extensionBytes)
      stream.skip = value
      stream.phase = value > 0 ? "extension" : "length"
      return
    }
    check(value > 0)
    check(value <= this.#maxIncomingFrameBytes, "limit")
    if (stream.kind === "pending") {
      const pending = [...this.#inUniStreams.values()].filter((item) => item.kind === "pending")
      check(pending.reduce((count, item) => count + item.pendingFrames.length, 0) < 1024, "limit")
      const bytes = pending.reduce((sum, item) => sum + item.payload.length + item.pendingFrames.reduce((n, frame) => n + frame.length, 0), 0)
      check(bytes + value <= connectionWindow, "limit")
    }
    stream.payload = new Uint8Array(value)
    stream.written = 0
    stream.phase = "payload"
  }

  #reset(id: number, code: number, finalSize: number) {
    const state = this.#state
    check(finalSize >= 0 && id !== 0)
    if (id === probeStreamID && this.side === "initiator") {
      check(state.probeDone)
      this.#probeIn = new Uint8Array(0)
      return
    }
    const peerBit = this.side === "initiator" ? 1 : 0
    check((id & 1) === peerBit)
    if ((id & 2) === 0) {
      const index = Math.floor(id / 4)
      check(index < state.bidiGranted)
      state.bidiOpened = Math.max(state.bidiOpened, index + 1)
      this.#requests.delete(id)
      return
    }
    const index = Math.floor(id / 4)
    check(index < state.uniGranted)
    state.uniOpened = Math.max(state.uniOpened, index + 1)
    const stream = this.#inUniStreams.get(id)
    if (this.#mode === "legacy" || id === state.groupStream || stream?.kind === "base") check(false)
    if (!stream) {
      check(finalSize <= groupWindow)
      state.recvData += finalSize
      check(state.recvData <= state.dataGranted)
      return
    }
    check(finalSize >= stream.recv && finalSize <= stream.granted)
    state.recvData += finalSize - stream.recv
    check(state.recvData <= state.dataGranted)
    if (stream.kind === "discarded") {
      this.#inUniStreams.delete(id)
      return
    }
    if (stream.kind === "pending") {
      if (!stream.header) {
        this.#inUniStreams.delete(id)
        return
      }
      stream.pendingBytes = []
      stream.payload = new Uint8Array(0)
      stream.written = 0
      stream.skip = 0
      stream.phase = "delta"
      stream.ended = { kind: "reset", code }
      return
    }
    this.#inUniStreams.delete(id)
    const track = this.#inTrackByAlias.get(stream.alias)
    if (!track) return
    if (stream.subgroup >= 1) {
      this.#events.push({
        type: "subgroupReset",
        requestID: track.requestID,
        track: track.track,
        subgroup: stream.subgroup,
        code,
      })
      this.#completeIncomingTrack(track)
      return
    }
    track.ending = undefined
    this.#events.push({ type: "trackFailed", requestID: track.requestID, track: track.track, code })
  }

  #stopSending(id: number, code: number) {
    check(id !== 0 && id !== this.#groupId())
    if (id === probeStreamID && this.side === "initiator") {
      check(this.#state.probeDone)
      this.#probeOut.length = 0
      return
    }
    const replyIndex = this.#replies.findIndex((reply) => reply.id === id)
    if (replyIndex >= 0) {
      this.#replies.splice(replyIndex, 1)
      return
    }
    const outStream = this.#outUniById.get(id)
    if (!outStream) return
    outStream.out.length = 0
    outStream.queuedBytes = 0
    outStream.closed = true
    this.#outUniById.delete(id)
    const track = this.#outTracks.get(outStream.requestID)
    track?.subgroups.delete(outStream.subgroup)
    if (outStream.sent > 0 || Math.floor(outStream.id / 4) < this.#state.peerUni)
      this.#emit(join(varint(0x04), varint(outStream.id), varint(code), varint(outStream.sent)))
  }

  #maxStreamData(id: number, limit: number) {
    const state = this.#state
    if (id === 0) state.controlLimit = Math.max(state.controlLimit, limit)
    if (id === probeStreamID && this.side === "initiator") state.probeLimit = Math.max(state.probeLimit, limit)
    if (id === this.#groupId()) state.groupLimit = Math.max(state.groupLimit, limit)
    this.#replies.filter((reply) => reply.id === id).forEach((reply) => (reply.limit = Math.max(reply.limit, limit)))
    const outStream = this.#outUniById.get(id)
    if (outStream) outStream.limit = Math.max(outStream.limit, limit)
  }

  #groupId() {
    return this.side === "initiator" ? 2 : 3
  }

  #ownLegacyTrack() {
    return utf8.encode(this.side)
  }

  #peerLegacyTrack() {
    return utf8.encode(this.side === "initiator" ? "responder" : "initiator")
  }

  #allocLocalRequest() {
    const id = this.#state.localRequestNext
    this.#state.localRequestNext += 2
    return id
  }

  #releaseUnopened(stream: OutSubgroupStream) {
    const state = this.#state
    const lastID = (this.side === "initiator" ? 2 : 3) + (state.outUniNext - 1) * 4
    if (lastID !== stream.id) {
      const last = this.#outUniById.get(lastID)
      if (!last || last.sent > 0) return
      this.#outUniById.delete(lastID)
      last.id = stream.id
      this.#outUniById.set(last.id, last)
    }
    state.outUniNext--
  }

  #subgroupStream(track: OutTrack, subgroup: number, priority: number): OutSubgroupStream {
    const existing = track.subgroups.get(subgroup)
    if (existing) return existing
    const state = this.#state
    const index = Math.max(state.outUniNext, 1)
    state.outUniNext = index + 1
    const id = (this.side === "initiator" ? 2 : 3) + index * 4
    const header =
      subgroup === 0
        ? join(varint(0x10), varint(track.alias), varint(0), Uint8Array.of(priority))
        : join(varint(0x14), varint(track.alias), varint(0), varint(subgroup), Uint8Array.of(priority))
    const stream: OutSubgroupStream = {
      id,
      requestID: track.requestID,
      subgroup,
      priority,
      sent: 0,
      limit: state.peerUniLimit,
      out: [header],
      queuedBytes: header.length,
      nextOut: 0,
      fin: false,
      closed: false,
    }
    track.streamCount++
    track.subgroups.set(subgroup, stream)
    this.#outUniById.set(id, stream)
    return stream
  }

  #controlMessage(type: number, body: Cursor) {
    const state = this.#state
    const handlers: Record<number, () => void> = {
      0x03: () => this.#subscribe(body),
      0x04: () => this.#subscribeOk(body),
      0x05: () => this.#requestError(body),
      0x06: () => this.#publishNamespace(body),
      0x0a: () => this.#unsubscribe(body),
      0x0b: () => this.#publishDone(body),
      0x0d: () => this.#unsupported(body.number()),
      0x15: () => this.#maxRequestID(body.limit()),
      0x16: () => this.#unsupported(body.number()),
      0x1a: () => this.#requestsBlocked(body),
      0x1d: () => this.#unsupported(body.number()),
    }
    if (!state.setup) {
      this.#setup(type, body)
      return
    }
    const handler = handlers[type]
    if (handler) {
      handler()
      return
    }
    check([0x02, 0x07, 0x09, 0x0c, 0x10, 0x14, 0x17].includes(type))
  }

  #requestsBlocked(body: Cursor) {
    body.limit()
    check(body.remaining === 0)
    this.#grantRequests(true)
  }

  #maxRequestID(limit: number) {
    const state = this.#state
    state.requestLimit = Math.max(state.requestLimit, limit)
    if (state.requestLimit > this.#blockedRequestLimit) this.#blockedRequestLimit = -1
    this.#drainBlockedRequests()
    this.#maybeStartProbe()
    this.#subscribeWhenAllowed()
  }

  #enqueueLocalRequest(requestID: number, kind: BlockedRequest["kind"], data: Bytes) {
    if (requestID < this.#state.requestLimit) {
      if (kind === "probe") this.#probeOut.push(data)
      if (kind !== "probe") this.#controlOut.push(data)
      return
    }
    this.#blockedRequests.push({ requestID, kind, data })
    this.#notifyRequestsBlocked()
  }

  #drainBlockedRequests() {
    while (this.#blockedRequests.length > 0 && this.#blockedRequests[0]!.requestID < this.#state.requestLimit) {
      const next = this.#blockedRequests.shift()!
      if (next.kind === "probe") this.#probeOut.push(next.data)
      if (next.kind !== "probe") this.#controlOut.push(next.data)
    }
    for (const [id, pending] of this.#pendingDynamic) {
      if (this.#state.localRequestNext >= this.#state.requestLimit) break
      this.#pendingDynamic.delete(id)
      this.#sendDynamic(id, pending.track, pending.receipts)
    }
    if (this.#blockedRequests.length > 0 || this.#pendingDynamic.size > 0) this.#notifyRequestsBlocked()
  }

  #notifyRequestsBlocked() {
    const limit = this.#state.requestLimit
    if (this.#blockedRequestLimit === limit) return
    this.#blockedRequestLimit = limit
    this.#controlOut.push(message(0x1a, varint(limit)))
  }

  #unsupported(id: number) {
    this.#peerRequest(id)
    this.#controlOut.push(requestError(id, MOQ_REQUEST_ERROR_NOT_SUPPORTED, "not supported"))
  }

  #setup(type: number, body: Cursor) {
    const state = this.#state
    check(type === (this.side === "initiator" ? 0x21 : 0x20))
    const options = body.parameters()
    check(body.remaining === 0)
    const limit = options.get(2n)
    state.requestLimit = typeof limit === "bigint" ? clamp(limit) : 0
    state.setup = true
    if (this.side === "responder") {
      this.#controlOut.push(this.#setupMessage(0x21))
      return
    }
    if (this.#configured === "legacy") {
      this.#mode = "legacy"
      this.#subscribeWhenAllowed()
      return
    }
    this.#maybeStartProbe()
  }

  #setupMessage(type: number) {
    return message(
      type,
      join(varint(2), varint(2), varint(this.#state.requestGranted), varint(solicitOption - 2), varint(1)),
    )
  }

  #maybeStartProbe() {
    const state = this.#state
    if (this.side !== "initiator" || !state.setup || this.#configured === "legacy" || state.probeOpened) return
    if (this.#mode !== undefined) return
    state.probeOpened = true
    const id = this.#allocLocalRequest()
    const payload = message(0x11, join(varint(id), encodeNamespace(tracksNamespaceBytes), varint(1), varint(0)))
    this.#enqueueLocalRequest(id, "probe", payload)
  }

  #subscribeWhenAllowed() {
    const state = this.#state
    if (!state.setup || state.subscribeSent || this.#mode === undefined) return
    const id = this.#allocLocalRequest()
    state.subscribeSent = true
    state.baseRequestId = id
    const namespace = this.#mode === "tracks" ? tracksNamespaceBytes : namespaceBytes
    const track = this.#mode === "tracks" ? controlTrackBytes : this.#peerLegacyTrack()
    // No location filter: moq-net ignores filters before draft-20 and serves the open group from object 0.
    const encoded = message(
      0x03,
      join(varint(id), encodeNamespace(namespace), sized(track), varint(1), varint(0x10), varint(1)),
    )
    this.#enqueueLocalRequest(id, "base", encoded)
  }

  #acceptBaseSubscribe(id: number) {
    const state = this.#state
    check(!state.accepted)
    state.accepted = true
    state.peerSubscription = id
    state.outUniNext = Math.max(state.outUniNext, 1)
    // Without a Largest Location moq-net sends no joining FETCH and reads the group from object 0.
    this.#controlOut.push(message(0x04, join(varint(id), varint(id), varint(0))))
    this.#groupOut.push(join(varint(0x10), varint(id), varint(0), Uint8Array.of(0)))
    this.#queued.splice(0).forEach((frame) => this.#object(frame))
  }

  #subscribe(body: Cursor) {
    const id = body.number()
    this.#peerRequest(id)
    const space = body.namespace()
    const track = body.sized()
    const options = body.parameters()
    check(body.remaining === 0)
    if (options.get(0x10n) === 0n) {
      this.#controlOut.push(requestError(id, MOQ_REQUEST_ERROR_NOT_SUPPORTED, "forward required"))
      return
    }
    const isTracksControl = sameParts(space, tracksNamespaceBytes) && same(track, controlTrackBytes)
    const isLegacyBase = sameParts(space, namespaceBytes) && same(track, this.#ownLegacyTrack())
    if (this.#mode === undefined) {
      if (this.side === "responder" && isTracksControl && this.#configured !== "legacy") {
        this.#mode = "tracks"
        this.#acceptBaseSubscribe(id)
        this.#subscribeWhenAllowed()
        return
      }
      if (isLegacyBase && this.#configured !== "tracks") {
        this.#mode = "legacy"
        this.#acceptBaseSubscribe(id)
        this.#subscribeWhenAllowed()
        return
      }
      this.#controlOut.push(requestError(id, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found"))
      return
    }
    if (this.#mode === "legacy") {
      if (!isLegacyBase) {
        this.#controlOut.push(requestError(id, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found"))
        return
      }
      this.#acceptBaseSubscribe(id)
      return
    }
    if (!sameParts(space, tracksNamespaceBytes)) {
      this.#controlOut.push(requestError(id, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found"))
      return
    }
    if (same(track, controlTrackBytes)) {
      this.#acceptBaseSubscribe(id)
      return
    }
    const trackName = utf8Decode.decode(track)
    if (trackName.length === 0) {
      this.#controlOut.push(requestError(id, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found"))
      return
    }
    check(!this.#pendingPeerSubscribes.has(id) && !this.#outTracks.has(id))
    this.#pendingPeerSubscribes.set(id, trackName)
    const receiptID = options.get(BigInt(deliveryParameter)) === 1n ? "delivery:" + id : undefined
    this.#events.push({ type: "subscribe", requestID: id, track: trackName, ...(receiptID && { receiptID }) })
  }

  #subscribeOk(body: Cursor) {
    const state = this.#state
    const id = body.number()
    const alias = body.number()
    body.parameters()
    check(body.remaining === 0)
    if (id === state.baseRequestId) {
      check(state.subscribeSent && !state.subscribed)
      check(state.headerAlias === -1 || state.headerAlias === alias)
      check(!this.#inTrackByAlias.has(alias))
      state.subscribed = true
      state.subscriptionAlias = alias
      this.#resolvePendingBaseStreams(alias)
      this.#pruneOrphanPendingStreams()
      return
    }
    const entry = this.#inTracks.get(id)
    if (!entry) return
    check(!entry.accepted && alias !== state.subscriptionAlias && !this.#inTrackByAlias.has(alias))
    entry.accepted = true
    entry.alias = alias
    this.#inTrackByAlias.set(alias, entry)
    this.#events.push({ type: "subscribeOk", requestID: entry.requestID, track: entry.track, alias })
    this.#resolvePendingDynamicStreams(entry)
    this.#pruneOrphanPendingStreams()
  }

  #resolvePendingBaseStreams(alias: number) {
    const state = this.#state
    const matches = [...this.#inUniStreams.values()].filter(
      (stream) => stream.kind === "pending" && stream.header && stream.alias === alias,
    )
    check(matches.length <= 1)
    const stream = matches[0]
    if (!stream) return
    check(stream.subgroup === 0 && state.groupStream === -1 && stream.ended === undefined)
    stream.kind = "base"
    state.groupStream = stream.id
    state.groupRecv = stream.recv
    state.groupGranted = stream.granted
    state.header = true
    state.extensions = stream.extensions
    state.headerAlias = alias
    for (const frame of stream.pendingFrames.splice(0)) {
      state.nextIn++
      this.#received.push(frame)
    }
  }

  #resolvePendingDynamicStreams(entry: InTrack) {
    const matches = [...this.#inUniStreams.values()].filter(
      (stream) => stream.kind === "pending" && stream.header && stream.alias === entry.alias,
    )
    for (const stream of matches) {
      entry.streamCount++
      if (stream.failed || this.#hasActiveSubgroup(entry.alias, stream.subgroup, stream.id)) {
        this.#failSubgroup(stream, entry)
        continue
      }
      stream.kind = "dynamic"
      for (const frame of stream.pendingFrames.splice(0))
        this.#trackFrames.push({
          track: entry.track,
          requestID: entry.requestID,
          ...(entry.requestID !== entry.wireRequestID && { wireRequestID: entry.wireRequestID }),
          subgroup: stream.subgroup,
          bytes: frame,
        })
      if (!stream.ended) continue
      const ended = stream.ended
      this.#inUniStreams.delete(stream.id)
      if (ended.kind === "fin") {
        if (stream.subgroup >= 1)
          this.#events.push({
            type: "subgroupEnded",
            requestID: entry.requestID,
            track: entry.track,
            subgroup: stream.subgroup,
          })
        continue
      }
      if (stream.subgroup >= 1) {
        this.#events.push({
          type: "subgroupReset",
          requestID: entry.requestID,
          track: entry.track,
          subgroup: stream.subgroup,
          code: ended.code,
        })
        continue
      }
      entry.ending = undefined
      this.#events.push({ type: "trackFailed", requestID: entry.requestID, track: entry.track, code: ended.code })
    }
    this.#completeIncomingTrack(entry)
  }

  #pruneOrphanPendingStreams() {
    const hasPendingSubscribe = !this.#state.subscribed || [...this.#inTracks.values()].some((track) => !track.accepted)
    if (hasPendingSubscribe) return
    for (const stream of this.#inUniStreams.values()) {
      if (stream.kind !== "pending" || !stream.header) continue
      this.#discardStream(stream, 0)
    }
  }

  #discardIncomingAlias(alias: number, sendStop: boolean) {
    for (const stream of this.#inUniStreams.values()) {
      if (!stream.header || stream.alias !== alias || stream.kind === "base") continue
      this.#discardStream(stream, sendStop ? 0 : undefined)
    }
  }

  #requestError(body: Cursor) {
    const id = body.number()
    const code = body.number()
    body.big()
    const reason = utf8Decode.decode(body.sized())
    check(body.remaining === 0)
    if (id === this.#state.baseRequestId) {
      check(this.#state.subscribed)
      return
    }
    const entry = this.#inTracks.get(id)
    if (!entry) return
    this.#inTracks.delete(id)
    if (entry.alias >= 0) this.#inTrackByAlias.delete(entry.alias)
    this.#events.push({ type: "subscribeError", requestID: entry.requestID, track: entry.track, code, reason })
    this.#pruneOrphanPendingStreams()
  }

  #unsubscribe(body: Cursor) {
    const id = body.number()
    check(body.remaining === 0)
    check(id !== this.#state.peerSubscription)
    const pendingTrack = this.#pendingPeerSubscribes.get(id)
    if (pendingTrack !== undefined) {
      this.#pendingPeerSubscribes.delete(id)
      this.#events.push({ type: "unsubscribe", requestID: id, track: pendingTrack })
      return
    }
    const outTrack = this.#outTracks.get(id)
    if (!outTrack) return
    this.#outTracks.delete(id)
    for (const stream of outTrack.subgroups.values()) {
      const hadUnsent = stream.out.length > 0
      stream.out.length = 0
      stream.queuedBytes = 0
      stream.closed = true
      this.#outUniById.delete(stream.id)
      if (stream.sent === 0) {
        this.#releaseUnopened(stream)
        continue
      }
      if (!hadUnsent) {
        this.#emit(join(varint(0x0f), varint(stream.id), varint(stream.sent), varint(0)))
        continue
      }
      this.#emit(join(varint(0x04), varint(stream.id), varint(MOQ_RESET_DELIVERY_TIMEOUT), varint(stream.sent)))
    }
    outTrack.subgroups.clear()
    this.#events.push({ type: "unsubscribe", requestID: id, track: outTrack.track })
  }

  #publishDone(body: Cursor) {
    const id = body.number()
    const code = body.number()
    const streamCount = body.number()
    const reason = utf8Decode.decode(body.sized())
    check(body.remaining === 0)
    check(id !== this.#state.baseRequestId)
    const entry = this.#inTracks.get(id)
    if (!entry) return
    const event = { type: "publishDone", requestID: entry.requestID, track: entry.track, code, streamCount, reason } as const
    if (code === MOQ_PUBLISH_DONE_TRACK_ENDED && entry.accepted) {
      entry.ending = event
      this.#completeIncomingTrack(entry)
      return
    }
    this.#endIncomingTrack(entry, event)
  }

  #completeIncomingTrack(entry: InTrack) {
    const done = entry.ending
    if (!done || entry.streamCount < done.streamCount) return
    for (const stream of this.#inUniStreams.values())
      if (stream.kind === "dynamic" && stream.alias === entry.alias && stream.subgroup === 0) return
    this.#endIncomingTrack(entry, done)
  }

  #endIncomingTrack(entry: InTrack, event: Extract<MoqTrackEvent, { type: "publishDone" }>) {
    this.#inTracks.delete(entry.wireRequestID)
    if (entry.alias >= 0) {
      this.#inTrackByAlias.delete(entry.alias)
      this.#discardIncomingAlias(entry.alias, false)
    }
    this.#events.push(event)
    this.#pruneOrphanPendingStreams()
  }

  #publishNamespace(body: Cursor) {
    const id = body.number()
    this.#peerRequest(id)
    const space = body.namespace()
    body.parameters()
    check(body.remaining === 0)
    const accepted =
      (this.#configured !== "tracks" && sameParts(space, namespaceBytes)) ||
      (this.#configured !== "legacy" && sameParts(space, tracksNamespaceBytes))
    this.#controlOut.push(
      accepted
        ? message(0x07, join(varint(id), varint(0)))
        : requestError(id, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found"),
    )
  }

  #namespaceRequest(stream: number, type: number, body: Cursor) {
    check(type === 0x11)
    const id = body.number()
    this.#peerRequest(id)
    const prefix = body.namespace()
    body.number()
    body.parameters()
    check(body.remaining === 0)
    const advertised =
      this.#configured === "legacy"
        ? [namespaceBytes]
        : this.#configured === "tracks"
          ? [tracksNamespaceBytes]
          : [tracksNamespaceBytes, namespaceBytes]
    const suffixes = advertised
      .filter((space) => prefix.length <= space.length && sameParts(prefix, space.slice(0, prefix.length)))
      .map((space) => space.slice(prefix.length))
    const matches = suffixes.length > 0
    const data = matches
      ? join(
          message(0x07, join(varint(id), varint(0))),
          ...suffixes.map((suffix) => message(0x08, encodeNamespace(suffix))),
        )
      : requestError(id, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found")
    this.#replies.push({ id: stream, data, offset: 0, limit: this.#state.replyLimit, fin: !matches })
  }

  #peerRequest(id: number) {
    const state = this.#state
    check(id % 2 === (this.side === "initiator" ? 1 : 0) && id < state.requestGranted)
    state.requestNext = Math.max(state.requestNext, id + 2)
    this.#grantRequests(false)
  }

  #grantRequests(blocked: boolean) {
    const state = this.#state
    if (!blocked && state.requestGranted - state.requestNext >= requestWindow / 2) return
    const granted = state.requestNext + requestWindow
    if (granted <= state.requestGranted) return
    state.requestGranted = granted
    this.#controlOut.push(message(0x15, varint(granted)))
  }

  #object(frame: Uint8Array) {
    this.#groupOut.push(join(varint(0), varint(frame.length)), frame)
    this.#state.nextOut++
  }

  #grant() {
    const state = this.#state
    if (state.dataGranted - state.recvData < connectionWindow / 2) {
      state.dataGranted = state.recvData + connectionWindow
      this.#emit(join(varint(0x10), varint(state.dataGranted)))
    }
    if (state.controlGranted - state.controlRecv < controlWindow / 2) {
      state.controlGranted = state.controlRecv + controlWindow
      this.#emit(join(varint(0x11), varint(0), varint(state.controlGranted)))
    }
    if (this.side === "initiator" && state.probeOpened && state.probeGranted - state.probeRecv < controlWindow / 2) {
      state.probeGranted = state.probeRecv + controlWindow
      this.#emit(join(varint(0x11), varint(probeStreamID), varint(state.probeGranted)))
    }
    for (const stream of this.#inUniStreams.values()) {
      if (stream.ended !== undefined || stream.kind === "discarded") continue
      if (stream.granted - stream.recv >= groupWindow / 2) continue
      stream.granted = stream.recv + groupWindow
      if (stream.kind === "base") state.groupGranted = stream.granted
      this.#emit(join(varint(0x11), varint(stream.id), varint(stream.granted)))
    }
    if (state.bidiGranted - state.bidiOpened < bidiWindow / 2) {
      state.bidiGranted = state.bidiOpened + bidiWindow
      this.#emit(join(varint(0x12), varint(state.bidiGranted)))
    }
    if (state.uniGranted - state.uniOpened < uniWindow / 2) {
      state.uniGranted = state.uniOpened + uniWindow
      this.#emit(join(varint(0x13), varint(state.uniGranted)))
    }
  }

  #flush() {
    const state = this.#state
    if (!state.peerParams) return
    if (this.side === "responder" || state.controlSent > 0 || state.peerBidi > 0)
      state.controlSent += this.#drain(this.#controlOut, 0, state.controlSent, state.controlLimit)
    if (this.side === "initiator" && this.#probeOut.length > 0 && (state.probeSent > 0 || state.peerBidi >= 2))
      state.probeSent += this.#drain(this.#probeOut, probeStreamID, state.probeSent, state.probeLimit)
    this.#replies.forEach((reply) => {
      const sent = this.#drain([reply.data.subarray(reply.offset)], reply.id, reply.offset, reply.limit, reply.fin)
      reply.offset += sent
    })
    this.#replies.splice(0, this.#replies.length, ...this.#replies.filter((reply) => reply.offset < reply.data.length))
    if (state.accepted && (state.groupSent > 0 || state.peerUni > 0))
      state.groupSent += this.#drain(this.#groupOut, this.#groupId(), state.groupSent, state.groupLimit)
    const priorities = [
      ...new Set(
        [...this.#outUniById.values()]
          .filter((stream) => !stream.closed && (stream.out.length > 0 || stream.fin))
          .map((stream) => stream.priority),
      ),
    ].sort((a, b) => a - b)
    for (const priority of priorities) {
      for (;;) {
        const last = this.#lastServed.get(priority) ?? -1
        const band = [...this.#outUniById.values()]
          .filter((stream) => !stream.closed && stream.priority === priority && (stream.out.length > 0 || stream.fin))
          .sort((a, b) => Number(a.id <= last) - Number(b.id <= last) || a.id - b.id)
        if (!band.length) break
        let progressed = false
        for (const stream of band) {
          if (stream.closed) continue
          const index = Math.floor(stream.id / 4)
          if (stream.sent === 0 && index >= state.peerUni) {
            if (this.#blockedUniLimit !== state.peerUni) {
              this.#blockedUniLimit = state.peerUni
              this.#emit(join(varint(0x17), varint(state.peerUni)))
            }
            continue
          }
          const hadBytes = stream.out.length > 0
          if (hadBytes) {
            const sent = this.#drain(stream.out, stream.id, stream.sent, stream.limit, stream.fin, MOQ_RECORD_BYTES)
            if (sent > 0) {
              this.#lastServed.set(stream.priority, stream.id)
              stream.sent += sent
              stream.queuedBytes -= sent
              progressed = true
            }
          }
          if (!hadBytes && stream.fin) {
            this.#emit(join(varint(0x0f), varint(stream.id), varint(stream.sent), varint(0)))
            progressed = true
          }
          if (stream.fin && stream.out.length === 0) {
            stream.closed = true
            this.#outUniById.delete(stream.id)
            this.#outTracks.get(stream.requestID)?.subgroups.delete(stream.subgroup)
          }
        }
        if (!progressed) break
      }
    }
    for (const track of this.#outTracks.values()) {
      if (track.ending === undefined || track.subgroups.size > 0) continue
      this.#outTracks.delete(track.requestID)
      this.#controlOut.push(
        message(0x0b, join(varint(track.requestID), varint(MOQ_PUBLISH_DONE_TRACK_ENDED), varint(track.streamCount), sized(utf8.encode(track.ending)))),
      )
    }
    if (state.controlSent > 0 && this.#controlOut.length > 0)
      state.controlSent += this.#drain(this.#controlOut, 0, state.controlSent, state.controlLimit)
  }

  #drain(queue: Uint8Array[], id: number, offset: number, limit: number, fin = false, maxBytes = Infinity) {
    const state = this.#state
    const step = (at: number) => {
      const head = queue[0]
      if (!head) return undefined
      const room = MOQ_RECORD_BYTES - 1 - varint(id).length - varint(at).length - 2
      const count = Math.min(head.length, limit - at, state.peerData - state.sentData, room)
      if (count <= 0) return undefined
      const last = count === head.length && queue.length === 1
      this.#emit(
        join(varint(fin && last ? 0x0f : 0x0e), varint(id), varint(at), varint(count), head.subarray(0, count)),
      )
      state.sentData += count
      queue[0] = head.subarray(count)
      if (count === head.length) queue.shift()
      return at + count
    }
    let sent = offset
    for (let at = step(offset); at !== undefined; at = step(at)) {
      sent = at
      if (sent - offset >= maxBytes) break
    }
    return sent - offset
  }
}

function newInUniStream(id: number, recv: number, granted: number): InUniStream {
  return {
    id,
    recv,
    granted,
    phase: "header",
    pendingBytes: [],
    skip: 0,
    payload: new Uint8Array(0),
    written: 0,
    header: false,
    extensions: false,
    alias: -1,
    subgroup: 0,
    nextIn: 0,
    kind: "pending",
    pendingFrames: [],
  }
}

function restoredCarrier(state: MoqCarrierState): RestoredCarrier {
  if (typeof state !== "object" || state === null) throw new TypeError("Invalid MoQ carrier state")
  if (state.v === 1) return restoredV1(state)
  if (state.v === 2) return restoredV2(state)
  throw new TypeError("Invalid MoQ carrier state")
}

function restoredV1(state: MoqCarrierStateV1): RestoredCarrier {
  const valid =
    (state.side === "initiator" || state.side === "responder") &&
    Number.isSafeInteger(state.flags) &&
    state.flags >= 0 &&
    state.flags < 1 << v1FlagCount &&
    typeof state.pending === "boolean" &&
    Array.isArray(state.counters) &&
    state.counters.length === v1CounterCount &&
    state.counters.every(
      (value, index) => Number.isSafeInteger(value) && value >= (optionalCounters.has(counterNames[index]!) ? -1 : 0),
    )
  if (!valid) throw new TypeError("Invalid MoQ carrier state")
  if (state.pending) throw new Error("MoQ carrier state has pending partial input or output")
  const v1Flag = (name: FlagName) => {
    const index = flagNames.indexOf(name)
    return index < v1FlagCount && (state.flags & (1 << index)) !== 0
  }
  const v1Counter = (name: CounterName) => {
    const index = counterNames.indexOf(name)
    return index < v1CounterCount ? state.counters[index]! : 0
  }
  const subscribedSent = v1Flag("subscribeSent")
  const accepted = v1Flag("accepted")
  const baseRequestId = subscribedSent ? (state.side === "initiator" ? 0 : 1) : -1
  const extras: Partial<Record<CounterName, number>> = {
    uniGranted: legacyUniStreams,
    outUniNext: accepted ? 1 : 0,
    peerUniLimit: v1Counter("groupLimit"),
    peerBidiRemoteLimit: v1Counter("controlLimit"),
    localRequestNext: (state.side === "initiator" ? 0 : 1) + (subscribedSent ? 2 : 0),
    baseRequestId,
    probeSent: 0,
    probeLimit: 0,
    probeRecv: 0,
    probeGranted: controlWindow,
  }
  const restored = stateFrom(v1Flag, (name) => extras[name] ?? v1Counter(name))
  validateBaseState(restored)
  const inUniStreams = new Map<number, InUniStream>()
  if (restored.groupStream >= 0) inUniStreams.set(restored.groupStream, restoredBaseStream(restored))
  return {
    side: state.side,
    configured: "legacy",
    mode: restored.setup ? "legacy" : undefined,
    state: restored,
    outTracks: new Map(),
    outUniById: new Map(),
    inTracks: new Map(),
    inTrackByAlias: new Map(),
    inUniStreams,
  }
}

function restoredV2(state: MoqCarrierStateV2): RestoredCarrier {
  const valid =
    (state.side === "initiator" || state.side === "responder") &&
    (state.configured === "legacy" || state.configured === "tracks" || state.configured === "auto") &&
    (state.mode === undefined || state.mode === "legacy" || state.mode === "tracks") &&
    Number.isSafeInteger(state.flags) &&
    state.flags >= 0 &&
    state.flags < 1 << flagNames.length &&
    typeof state.pending === "boolean" &&
    Array.isArray(state.counters) &&
    state.counters.length === counterNames.length &&
    state.counters.every(
      (value, index) => Number.isSafeInteger(value) && value >= (optionalCounters.has(counterNames[index]!) ? -1 : 0),
    ) &&
    (state.outTracks === undefined || Array.isArray(state.outTracks)) &&
    (state.inTracks === undefined || Array.isArray(state.inTracks)) &&
    (state.inStreams === undefined || Array.isArray(state.inStreams))
  if (!valid) throw new TypeError("Invalid MoQ carrier state")
  if (state.pending) throw new Error("MoQ carrier state has pending partial input or output")
  const restored = stateFrom(
    (name) => (state.flags & (1 << flagNames.indexOf(name))) !== 0,
    (name) => state.counters[counterNames.indexOf(name)]!,
  )
  validateBaseState(restored)
  if (state.nextHandle !== undefined && (!isNonNegInt(state.nextHandle) || state.nextHandle < restored.localRequestNext ||
    state.nextHandle % 2 !== restored.localRequestNext % 2)) throw new TypeError("Invalid MoQ request handle")
  const outTracks = new Map<number, OutTrack>()
  const outUniById = new Map<number, OutSubgroupStream>()
  for (const tuple of state.outTracks ?? []) {
    if (
      !Array.isArray(tuple) ||
      tuple.length !== 6 ||
      !isNonNegInt(tuple[0]) ||
      typeof tuple[1] !== "string" ||
      tuple[1].length === 0 ||
      !isNonNegInt(tuple[2]) ||
      !isByte(tuple[3]) ||
      !isNonNegInt(tuple[4]) ||
      !Array.isArray(tuple[5]) ||
      outTracks.has(tuple[0])
    )
      throw new TypeError("Inconsistent MoQ carrier state")
    const subgroups = new Map<number, OutSubgroupStream>()
    for (const sub of tuple[5]) {
      if (
        !Array.isArray(sub) ||
        sub.length !== 6 ||
        !isNonNegInt(sub[0]) ||
        !isNonNegInt(sub[1]) ||
        !isByte(sub[2]) ||
        !isNonNegInt(sub[3]) ||
        !isNonNegInt(sub[4]) ||
        !isNonNegInt(sub[5]) ||
        sub[3] > sub[4] ||
        subgroups.has(sub[0]) ||
        outUniById.has(sub[1])
      )
        throw new TypeError("Inconsistent MoQ carrier state")
      const stream: OutSubgroupStream = {
        subgroup: sub[0],
        id: sub[1],
        priority: sub[2],
        sent: sub[3],
        limit: sub[4],
        nextOut: sub[5],
        requestID: tuple[0],
        out: [],
        queuedBytes: 0,
        fin: false,
        closed: false,
      }
      subgroups.set(sub[0], stream)
      outUniById.set(sub[1], stream)
    }
    if (tuple[4] < subgroups.size) throw new TypeError("Inconsistent MoQ carrier state")
    outTracks.set(tuple[0], {
      requestID: tuple[0],
      track: tuple[1],
      alias: tuple[2],
      priority: tuple[3],
      streamCount: tuple[4],
      subgroups,
    })
  }
  const inTracks = new Map<number, InTrack>()
  const handles = new Set<number>()
  const inTrackByAlias = new Map<number, InTrack>()
  for (const tuple of state.inTracks ?? []) {
    if (
      !Array.isArray(tuple) ||
      (tuple.length !== 4 && tuple.length !== 5) ||
      !isNonNegInt(tuple[0]) ||
      typeof tuple[1] !== "string" ||
      tuple[1].length === 0 ||
      !isNonNegInt(tuple[2]) ||
      !isNonNegInt(tuple[3]) ||
      (tuple.length === 5 && (!isNonNegInt(tuple[4]) || tuple[4] >= tuple[0] || tuple[4] % 2 !== tuple[0] % 2)) ||
      inTracks.has(tuple[4] ?? tuple[0]) || handles.has(tuple[0]) ||
      inTrackByAlias.has(tuple[2])
    )
      throw new TypeError("Inconsistent MoQ carrier state")
    const entry: InTrack = { requestID: tuple[0], wireRequestID: tuple[4] ?? tuple[0], track: tuple[1], alias: tuple[2], accepted: true, streamCount: tuple[3] }
    handles.add(entry.requestID)
    inTracks.set(entry.wireRequestID, entry)
    inTrackByAlias.set(tuple[2], entry)
  }
  const inUniStreams = new Map<number, InUniStream>()
  if (restored.groupStream >= 0) inUniStreams.set(restored.groupStream, restoredBaseStream(restored))
  for (const tuple of state.inStreams ?? []) {
    if (
      !Array.isArray(tuple) ||
      tuple.length !== 7 ||
      !isNonNegInt(tuple[0]) ||
      !isNonNegInt(tuple[1]) ||
      !isNonNegInt(tuple[2]) ||
      !Number.isSafeInteger(tuple[3]) ||
      tuple[3] < -1 ||
      !isNonNegInt(tuple[4]) ||
      !isNonNegInt(tuple[5]) ||
      !isNonNegInt(tuple[6]) ||
      tuple[6] > 7 ||
      tuple[1] > tuple[2] ||
      inUniStreams.has(tuple[0])
    )
      throw new TypeError("Inconsistent MoQ carrier state")
    const header = (tuple[6] & 1) !== 0
    const extensions = (tuple[6] & 2) !== 0
    const discarded = (tuple[6] & 4) !== 0
    const stream = newInUniStream(tuple[0], tuple[1], tuple[2])
    stream.header = header
    stream.extensions = extensions
    stream.alias = tuple[3]
    stream.subgroup = tuple[4]
    stream.nextIn = tuple[5]
    stream.phase = header ? "delta" : "header"
    stream.kind = discarded ? "discarded" : "dynamic"
    inUniStreams.set(tuple[0], stream)
  }
  return {
    side: state.side,
    configured: state.configured,
    mode: state.mode,
    nextHandle: state.nextHandle,
    state: restored,
    outTracks,
    outUniById,
    inTracks,
    inTrackByAlias,
    inUniStreams,
  }
}

function restoredBaseStream(restored: State): InUniStream {
  const stream = newInUniStream(restored.groupStream, restored.groupRecv, restored.groupGranted)
  stream.header = restored.header
  stream.extensions = restored.extensions
  stream.alias = restored.headerAlias
  stream.subgroup = 0
  stream.nextIn = restored.nextIn
  stream.phase = restored.header ? "delta" : "header"
  stream.kind = "base"
  return stream
}

function validateBaseState(restored: State) {
  const consistent =
    restored.sentData <= restored.peerData &&
    restored.controlSent <= restored.controlLimit &&
    restored.groupSent <= restored.groupLimit &&
    restored.probeSent <= restored.probeLimit &&
    restored.recvData <= restored.dataGranted &&
    restored.controlRecv <= restored.controlGranted &&
    restored.groupRecv <= restored.groupGranted &&
    restored.probeRecv <= restored.probeGranted &&
    restored.bidiOpened <= restored.bidiGranted &&
    restored.uniOpened <= restored.uniGranted &&
    restored.requestNext <= restored.requestGranted &&
    restored.accepted === restored.peerSubscription >= 0 &&
    restored.subscribed === restored.subscriptionAlias >= 0 &&
    restored.header === restored.headerAlias >= 0 &&
    (restored.header ? restored.groupStream >= 0 : restored.nextIn === 0) &&
    (!restored.extensions || restored.header) &&
    (!restored.subscribed || restored.subscribeSent) &&
    restored.subscribeSent === restored.baseRequestId >= 0 &&
    (!restored.subscribeSent || restored.setup) &&
    (!restored.probeDone || restored.probeOpened) &&
    (!restored.setup || restored.peerParams) &&
    (!restored.peerParams || restored.started) &&
    (!restored.closed || restored.ended) &&
    (restored.accepted || (restored.nextOut === 0 && restored.groupSent === 0)) &&
    (restored.groupStream === -1 || restored.subscribeSent) &&
    (!restored.subscribed || restored.headerAlias === -1 || restored.headerAlias === restored.subscriptionAlias)
  if (!consistent) throw new TypeError("Inconsistent MoQ carrier state")
}

function isNonNegInt(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0
}

function isByte(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 255
}

function stateFrom(flag: (name: FlagName) => boolean, counter: (name: CounterName) => number): State {
  return {
    started: flag("started"),
    peerParams: flag("peerParams"),
    setup: flag("setup"),
    subscribeSent: flag("subscribeSent"),
    subscribed: flag("subscribed"),
    accepted: flag("accepted"),
    header: flag("header"),
    extensions: flag("extensions"),
    ended: flag("ended"),
    closed: flag("closed"),
    probeOpened: flag("probeOpened"),
    probeDone: flag("probeDone"),
    peerData: counter("peerData"),
    sentData: counter("sentData"),
    controlSent: counter("controlSent"),
    controlLimit: counter("controlLimit"),
    groupSent: counter("groupSent"),
    groupLimit: counter("groupLimit"),
    peerBidi: counter("peerBidi"),
    peerUni: counter("peerUni"),
    replyLimit: counter("replyLimit"),
    recvData: counter("recvData"),
    dataGranted: counter("dataGranted"),
    controlRecv: counter("controlRecv"),
    controlGranted: counter("controlGranted"),
    groupRecv: counter("groupRecv"),
    groupGranted: counter("groupGranted"),
    bidiOpened: counter("bidiOpened"),
    bidiGranted: counter("bidiGranted"),
    uniOpened: counter("uniOpened"),
    requestLimit: counter("requestLimit"),
    requestGranted: counter("requestGranted"),
    requestNext: counter("requestNext"),
    peerSubscription: counter("peerSubscription"),
    subscriptionAlias: counter("subscriptionAlias"),
    headerAlias: counter("headerAlias"),
    groupStream: counter("groupStream"),
    nextOut: counter("nextOut"),
    nextIn: counter("nextIn"),
    uniGranted: counter("uniGranted"),
    outUniNext: counter("outUniNext"),
    peerUniLimit: counter("peerUniLimit"),
    peerBidiRemoteLimit: counter("peerBidiRemoteLimit"),
    localRequestNext: counter("localRequestNext"),
    baseRequestId: counter("baseRequestId"),
    probeSent: counter("probeSent"),
    probeLimit: counter("probeLimit"),
    probeRecv: counter("probeRecv"),
    probeGranted: counter("probeGranted"),
  }
}

class Cursor {
  offset = 0

  constructor(readonly bytes: Uint8Array) {}

  get remaining() {
    return this.bytes.length - this.offset
  }

  take(length: number) {
    check(length <= this.remaining)
    const start = this.offset
    this.offset += length
    return this.bytes.subarray(start, this.offset)
  }

  big() {
    check(this.remaining > 0)
    const first = this.bytes[this.offset]!
    const bytes = this.take(1 << (first >> 6))
    return bytes.subarray(1).reduce((value, byte) => (value << 8n) | BigInt(byte), BigInt(first & 63))
  }

  number() {
    const value = this.big()
    check(value <= BigInt(Number.MAX_SAFE_INTEGER))
    return Number(value)
  }

  limit() {
    return clamp(this.big())
  }

  sized() {
    return this.take(this.number())
  }

  namespace() {
    const count = this.number()
    check(count <= 32)
    return Array.from({ length: count }, () => this.sized())
  }

  parameters() {
    const count = this.number()
    check(count <= 64)
    const values = new Map<bigint, bigint | Uint8Array>()
    Array.from({ length: count }).reduce((previous: bigint, _, index) => {
      const key = index === 0 ? this.big() : previous + this.big()
      values.set(key, key % 2n === 0n ? this.big() : this.sized())
      return key
    }, 0n)
    return values
  }
}

function clamp(value: bigint) {
  return Number(value > BigInt(Number.MAX_SAFE_INTEGER) ? BigInt(Number.MAX_SAFE_INTEGER) : value)
}

function varintAt(bytes: ArrayLike<number>, offset: number): readonly [number, number] | undefined {
  if (offset >= bytes.length) return undefined
  const width = 1 << (bytes[offset]! >> 6)
  if (offset + width > bytes.length) return undefined
  const value = Array.from({ length: width - 1 }, (_, index) => bytes[offset + 1 + index]!).reduce(
    (total, byte) => total * 256 + byte,
    bytes[offset]! & 63,
  )
  check(Number.isSafeInteger(value))
  return [value, offset + width]
}

function firstMessageEnd(bytes: Uint8Array) {
  const header = varintAt(bytes, 0)
  if (!header || header[1] + 2 > bytes.length) return bytes.length
  return header[1] + 2 + ((bytes[header[1]]! << 8) | bytes[header[1] + 1]!)
}

function varint(value: number | bigint): Bytes {
  if (typeof value === "number" && value < 64) return Uint8Array.of(value)
  if (typeof value === "number" && value < 16_384) return Uint8Array.of(0x40 | (value >> 8), value & 255)
  if (typeof value === "number" && value < 1_073_741_824)
    return Uint8Array.of(0x80 | (value >>> 24), (value >>> 16) & 255, (value >>> 8) & 255, value & 255)
  const big = BigInt(value)
  const width = big < 64n ? 1 : big < 16_384n ? 2 : big < 1_073_741_824n ? 4 : 8
  const tag = BigInt(Math.log2(width)) << BigInt(width * 8 - 2)
  const encoded = big | tag
  return Uint8Array.from({ length: width }, (_, index) => Number((encoded >> BigInt((width - 1 - index) * 8)) & 255n))
}

function join(...parts: Uint8Array[]): Bytes {
  const bytes = new Uint8Array(parts.reduce((length, part) => length + part.length, 0))
  parts.reduce((offset, part) => {
    bytes.set(part, offset)
    return offset + part.length
  }, 0)
  return bytes
}

function sized(bytes: Uint8Array) {
  return join(varint(bytes.length), bytes)
}

function message(type: number, body: Uint8Array) {
  check(body.length <= 0xffff)
  return join(varint(type), Uint8Array.of(body.length >> 8, body.length & 255), body)
}

function requestError(id: number, code: number, reason: string) {
  return message(0x05, join(varint(id), varint(code), varint(0), sized(utf8.encode(reason))))
}

function encodeNamespace(parts: readonly Uint8Array[]) {
  return join(varint(parts.length), ...parts.map(sized))
}

function same(left: Uint8Array, right: Uint8Array) {
  return left.length === right.length && left.every((byte, index) => byte === right[index])
}

function sameParts(left: readonly Uint8Array[], right: readonly Uint8Array[]) {
  return left.length === right.length && left.every((part, index) => same(part, right[index]!))
}
