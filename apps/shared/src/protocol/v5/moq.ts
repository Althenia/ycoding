export const MOQ_SUBPROTOCOL = "qmux-01.moqt-16"

export type MoqSide = "initiator" | "responder"

export type MoqCarrierState = {
  readonly v: 1
  readonly side: MoqSide
  readonly flags: number
  readonly counters: readonly number[]
  readonly pending: boolean
}

type Bytes = Uint8Array<ArrayBuffer>

export type MoqClose = { readonly code?: number; readonly reason: string }

export type MoqReceive = {
  readonly send: readonly Bytes[]
  readonly frames: readonly Bytes[]
  readonly ready: boolean
  readonly close?: MoqClose
  readonly failure?: "protocol" | "limit"
}

export const MOQ_NAMESPACE = ["ycoding", "v5"] as const
export const MOQ_RECORD_BYTES = 16_382
export const MOQ_REQUEST_NOT_SUPPORTED = 0x3
// Draft-15 renumbered REQUEST_ERROR: DOES_NOT_EXIST is 0x10; 0x4 is only draft-14's TRACK_DOES_NOT_EXIST.
export const MOQ_REQUEST_DOES_NOT_EXIST = 0x10

const parametersFrame = 0x3f5153300d0a0d0an
const pingFrame = 0x348c67529ef8c7bdn
const pongFrame = 0x348c67529ef8c7ben
const connectionWindow = 4 * 1024 * 1024
const groupWindow = 2 * 1024 * 1024
const controlWindow = 65_536
const bidiWindow = 8
const uniStreams = 4
const requestWindow = 32
const partialRequests = 4
const extensionBytes = 65_536
const headerBytes = 32
// moq-net Setup Option: the peer must not send unsolicited PUBLISH_NAMESPACE.
const solicitOption = 0x40b5a
const reasonBytes = 1_024
const utf8 = new TextEncoder()
const namespaceBytes = MOQ_NAMESPACE.map((part) => utf8.encode(part))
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
] as const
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
] as const
const optionalCounters = new Set<string>(["peerSubscription", "subscriptionAlias", "headerAlias", "groupStream"])

type FlagName = (typeof flagNames)[number]
type CounterName = (typeof counterNames)[number]
type State = Record<FlagName, boolean> & Record<CounterName, number>
type Phase = "header" | "delta" | "extensionLength" | "extension" | "length" | "payload"
type Reply = { readonly id: number; data: Uint8Array; offset: number; limit: number; readonly fin: boolean }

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
  readonly #maxIncomingFrameBytes: number
  readonly #state: State
  readonly #emitted: Bytes[] = []
  readonly #received: Bytes[] = []
  readonly #requests = new Map<number, Uint8Array>()
  readonly #controlOut: Uint8Array[] = []
  readonly #groupOut: Uint8Array[] = []
  readonly #replies: Reply[] = []
  readonly #queued: Uint8Array[] = []
  #control: Uint8Array = new Uint8Array(0)
  #phase: Phase
  #pendingBytes: number[] = []
  #skip = 0
  #payload: Bytes = new Uint8Array(0)
  #written = 0
  #close?: MoqClose

  private constructor(side: MoqSide, maxIncomingFrameBytes: number, state: State) {
    if (!Number.isSafeInteger(maxIncomingFrameBytes) || maxIncomingFrameBytes < 1)
      throw new RangeError("maxIncomingFrameBytes must be a positive integer")
    this.side = side
    this.#maxIncomingFrameBytes = maxIncomingFrameBytes
    this.#state = state
    this.#phase = state.header ? "delta" : "header"
  }

  static create(options: { side: MoqSide; maxIncomingFrameBytes: number }) {
    if (options.side !== "initiator" && options.side !== "responder") throw new TypeError("Invalid MoQ side")
    const initial: Partial<Record<CounterName, number>> = {
      dataGranted: connectionWindow,
      controlGranted: controlWindow,
      groupGranted: groupWindow,
      bidiGranted: bidiWindow,
      requestGranted: requestWindow,
    }
    return new MoqCarrier(
      options.side,
      options.maxIncomingFrameBytes,
      stateFrom(
        () => false,
        (name) => initial[name] ?? (optionalCounters.has(name) ? -1 : 0),
      ),
    )
  }

  static restore(state: MoqCarrierState, options: { maxIncomingFrameBytes: number }) {
    return new MoqCarrier(state.side, options.maxIncomingFrameBytes, restoredState(state))
  }

  get ready() {
    return this.#state.subscribed && this.#state.accepted
  }

  snapshot(): MoqCarrierState {
    return {
      v: 1,
      side: this.side,
      flags: flagNames.reduce((bits, name, index) => (this.#state[name] ? bits | (1 << index) : bits), 0),
      counters: counterNames.map((name) => this.#state[name]),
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
        [9, uniStreams],
      ] as const
    ).map(([key, value]) => join(varint(key), sized(varint(value))))
    this.#emit(join(varint(parametersFrame), sized(join(...limits))))
    return this.#records()
  }

  receive(message: Uint8Array): MoqReceive {
    if (!this.#state.started) throw new Error("MoQ carrier not started")
    if (this.#state.ended) return { send: [], frames: [], ready: this.ready }
    const failure = this.#guard(() => this.#record(message))
    const frames = this.#received.splice(0)
    const close = this.#close
    this.#close = undefined
    if (failure || this.#state.ended) {
      this.#state.ended = true
      this.#discard()
      this.#emitted.length = 0
      return { send: [], frames, ready: this.ready, ...(close && { close }), ...(failure && { failure }) }
    }
    this.#grant()
    this.#flush()
    return { send: this.#records(), frames, ready: this.ready }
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
    return (
      this.#control.length > 0 ||
      this.#requests.size > 0 ||
      this.#pendingBytes.length > 0 ||
      (this.#phase !== "delta" && this.#phase !== "header") ||
      this.#controlOut.length > 0 ||
      this.#groupOut.length > 0 ||
      this.#replies.length > 0 ||
      this.#queued.length > 0
    )
  }

  #discard() {
    this.#controlOut.length = 0
    this.#groupOut.length = 0
    this.#replies.length = 0
    this.#queued.length = 0
    this.#requests.clear()
    this.#control = new Uint8Array(0)
    this.#pendingBytes = []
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
      record.big()
      this.#reset(id, record.limit())
      return
    }
    if (type === 0x05n) {
      const id = record.number()
      record.big()
      this.#stopSending(id)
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
    if (type === 0x13n) state.peerUni = Math.max(state.peerUni, value)
  }

  #peerClose(code: bigint, reason: Uint8Array) {
    const text = new TextDecoder().decode(reason)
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
      if (key === 5n) state.replyLimit = limit
      if (key === 6n && this.side === "initiator") state.controlLimit = limit
      if (key === 5n && this.side === "responder") state.controlLimit = limit
      if (key === 7n) state.groupLimit = limit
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
    check(index < uniStreams && state.subscribeSent)
    state.uniOpened = Math.max(state.uniOpened, index + 1)
    if (state.groupStream === -1) state.groupStream = id
    check(id === state.groupStream && offset === state.groupRecv)
    state.groupRecv += data.length
    check(state.groupRecv <= state.groupGranted)
    this.#objects(data)
    check(!fin)
  }

  #objects(data: Uint8Array) {
    const state = this.#state
    const length = data.length
    const step = (at: number): number => {
      if (this.#phase === "payload") {
        const count = Math.min(this.#payload.length - this.#written, length - at)
        this.#payload.set(data.subarray(at, at + count), this.#written)
        this.#written += count
        if (this.#written < this.#payload.length) return at + count
        this.#received.push(this.#payload)
        this.#payload = new Uint8Array(0)
        this.#written = 0
        state.nextIn++
        this.#phase = "delta"
        return at + count
      }
      if (this.#phase === "extension") {
        const count = Math.min(this.#skip, length - at)
        this.#skip -= count
        if (this.#skip === 0) this.#phase = "length"
        return at + count
      }
      this.#pendingBytes.push(data[at]!)
      if (this.#phase === "header") {
        this.#header()
        return at + 1
      }
      if (this.#pendingBytes.length < 1 << (this.#pendingBytes[0]! >> 6)) return at + 1
      const value = varintAt(this.#pendingBytes, 0)?.[0] ?? -1
      this.#pendingBytes = []
      this.#field(value)
      return at + 1
    }
    for (let at = 0; at < length; ) at = step(at)
  }

  #header() {
    const state = this.#state
    const bytes = this.#pendingBytes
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
    check(bytes.length === end && group[0] === 0 && subgroup[0] === 0)
    check(state.subscriptionAlias === -1 || state.subscriptionAlias === alias[0])
    state.header = true
    // moq-net 0.3.24 attaches timestamp extensions to every pre-draft-20 object; they are skipped unread.
    state.extensions = (base & 1) !== 0
    state.headerAlias = alias[0]
    this.#pendingBytes = []
    this.#phase = "delta"
  }

  #field(value: number) {
    check(value >= 0)
    if (this.#phase === "delta") {
      check(value === 0)
      this.#phase = this.#state.extensions ? "extensionLength" : "length"
      return
    }
    if (this.#phase === "extensionLength") {
      check(value <= extensionBytes)
      this.#skip = value
      this.#phase = value > 0 ? "extension" : "length"
      return
    }
    check(value > 0)
    check(value <= this.#maxIncomingFrameBytes, "limit")
    this.#payload = new Uint8Array(value)
    this.#written = 0
    this.#phase = "payload"
  }

  #reset(id: number, finalSize: number) {
    check(finalSize >= 0 && id !== 0 && (id & 1) === (this.side === "initiator" ? 1 : 0) && (id & 2) === 0)
    const index = Math.floor(id / 4)
    check(index < this.#state.bidiGranted)
    this.#state.bidiOpened = Math.max(this.#state.bidiOpened, index + 1)
    this.#requests.delete(id)
  }

  #stopSending(id: number) {
    check(id !== 0 && id !== this.#groupId())
    const index = this.#replies.findIndex((reply) => reply.id === id)
    if (index >= 0) this.#replies.splice(index, 1)
  }

  #maxStreamData(id: number, limit: number) {
    const state = this.#state
    if (id === 0) state.controlLimit = Math.max(state.controlLimit, limit)
    if (id === this.#groupId()) state.groupLimit = Math.max(state.groupLimit, limit)
    this.#replies.filter((reply) => reply.id === id).forEach((reply) => (reply.limit = Math.max(reply.limit, limit)))
  }

  #groupId() {
    return this.side === "initiator" ? 2 : 3
  }

  #ownTrack() {
    return utf8.encode(this.side)
  }

  #peerTrack() {
    return utf8.encode(this.side === "initiator" ? "responder" : "initiator")
  }

  #requestID() {
    return this.side === "initiator" ? 0 : 1
  }

  #controlMessage(type: number, body: Cursor) {
    const state = this.#state
    const handlers: Record<number, () => void> = {
      0x03: () => this.#subscribe(body),
      0x04: () => this.#subscribeOk(body),
      0x05: () => check(body.number() !== this.#requestID() || state.subscribed),
      0x06: () => this.#publishNamespace(body),
      0x0a: () => check(body.number() !== state.peerSubscription),
      0x0b: () => check(body.number() !== this.#requestID()),
      0x0d: () => this.#unsupported(body.number()),
      0x15: () => this.#maxRequestID(body.limit()),
      0x16: () => this.#unsupported(body.number()),
      0x1a: () => this.#grantRequests(true),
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
    check([0x02, 0x07, 0x09, 0x0c, 0x10, 0x17].includes(type))
  }

  #maxRequestID(limit: number) {
    this.#state.requestLimit = Math.max(this.#state.requestLimit, limit)
    this.#subscribeWhenAllowed()
  }

  #unsupported(id: number) {
    this.#peerRequest(id)
    this.#controlOut.push(requestError(id, MOQ_REQUEST_NOT_SUPPORTED, "not supported"))
  }

  #setup(type: number, body: Cursor) {
    const state = this.#state
    check(type === (this.side === "initiator" ? 0x21 : 0x20))
    const options = body.parameters()
    check(body.remaining === 0)
    const limit = options.get(2n)
    state.requestLimit = typeof limit === "bigint" ? clamp(limit) : 0
    state.setup = true
    if (this.side === "responder") this.#controlOut.push(this.#setupMessage(0x21))
    this.#subscribeWhenAllowed()
  }

  #setupMessage(type: number) {
    return message(
      type,
      join(varint(2), varint(2), varint(this.#state.requestGranted), varint(solicitOption - 2), varint(1)),
    )
  }

  #subscribeWhenAllowed() {
    const state = this.#state
    if (!state.setup || state.subscribeSent || this.#requestID() >= state.requestLimit) return
    state.subscribeSent = true
    // No location filter: moq-net ignores filters before draft-20 and serves the open group from object 0.
    this.#controlOut.push(
      message(
        0x03,
        join(
          varint(this.#requestID()),
          encodeNamespace(namespaceBytes),
          sized(this.#peerTrack()),
          varint(1),
          varint(0x10),
          varint(1),
        ),
      ),
    )
  }

  #subscribe(body: Cursor) {
    const state = this.#state
    const id = body.number()
    this.#peerRequest(id)
    const space = body.namespace()
    const track = body.sized()
    const options = body.parameters()
    check(body.remaining === 0)
    const refusal =
      options.get(0x10n) === 0n
        ? requestError(id, MOQ_REQUEST_NOT_SUPPORTED, "forward required")
        : !sameParts(space, namespaceBytes) || !same(track, this.#ownTrack())
          ? requestError(id, MOQ_REQUEST_DOES_NOT_EXIST, "not found")
          : undefined
    if (refusal) {
      this.#controlOut.push(refusal)
      return
    }
    check(!state.accepted)
    state.accepted = true
    state.peerSubscription = id
    // Without a Largest Location moq-net sends no joining FETCH and reads the group from object 0.
    this.#controlOut.push(message(0x04, join(varint(id), varint(id), varint(0))))
    this.#groupOut.push(join(varint(0x10), varint(id), varint(0), Uint8Array.of(0)))
    this.#queued.splice(0).forEach((frame) => this.#object(frame))
  }

  #subscribeOk(body: Cursor) {
    const state = this.#state
    check(body.number() === this.#requestID() && state.subscribeSent && !state.subscribed)
    const alias = body.number()
    body.parameters()
    check(state.headerAlias === -1 || state.headerAlias === alias)
    state.subscribed = true
    state.subscriptionAlias = alias
  }

  #publishNamespace(body: Cursor) {
    const id = body.number()
    this.#peerRequest(id)
    const space = body.namespace()
    body.parameters()
    check(body.remaining === 0)
    this.#controlOut.push(
      sameParts(space, namespaceBytes)
        ? message(0x07, join(varint(id), varint(0)))
        : requestError(id, MOQ_REQUEST_DOES_NOT_EXIST, "not found"),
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
    const matches = prefix.length <= namespaceBytes.length && sameParts(prefix, namespaceBytes.slice(0, prefix.length))
    const data = matches
      ? join(
          message(0x07, join(varint(id), varint(0))),
          message(0x08, encodeNamespace(namespaceBytes.slice(prefix.length))),
        )
      : requestError(id, MOQ_REQUEST_DOES_NOT_EXIST, "not found")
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
    if (state.groupStream !== -1 && state.groupGranted - state.groupRecv < groupWindow / 2) {
      state.groupGranted = state.groupRecv + groupWindow
      this.#emit(join(varint(0x11), varint(state.groupStream), varint(state.groupGranted)))
    }
    if (state.bidiGranted - state.bidiOpened < bidiWindow / 2) {
      state.bidiGranted = state.bidiOpened + bidiWindow
      this.#emit(join(varint(0x12), varint(state.bidiGranted)))
    }
  }

  #flush() {
    const state = this.#state
    if (!state.peerParams) return
    if (this.side === "responder" || state.controlSent > 0 || state.peerBidi > 0)
      state.controlSent += this.#drain(this.#controlOut, 0, state.controlSent, state.controlLimit)
    this.#replies.forEach((reply) => {
      const sent = this.#drain([reply.data.subarray(reply.offset)], reply.id, reply.offset, reply.limit, reply.fin)
      reply.offset += sent
    })
    this.#replies.splice(0, this.#replies.length, ...this.#replies.filter((reply) => reply.offset < reply.data.length))
    if (state.accepted && (state.groupSent > 0 || state.peerUni > 0))
      state.groupSent += this.#drain(this.#groupOut, this.#groupId(), state.groupSent, state.groupLimit)
  }

  #drain(queue: Uint8Array[], id: number, offset: number, limit: number, fin = false) {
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
    for (let at = step(offset); at !== undefined; at = step(at)) sent = at
    return sent - offset
  }
}

function restoredState(state: MoqCarrierState): State {
  const valid =
    typeof state === "object" &&
    state !== null &&
    state.v === 1 &&
    (state.side === "initiator" || state.side === "responder") &&
    Number.isSafeInteger(state.flags) &&
    state.flags >= 0 &&
    state.flags < 1 << flagNames.length &&
    typeof state.pending === "boolean" &&
    Array.isArray(state.counters) &&
    state.counters.length === counterNames.length &&
    state.counters.every(
      (value, index) => Number.isSafeInteger(value) && value >= (optionalCounters.has(counterNames[index]!) ? -1 : 0),
    )
  if (!valid) throw new TypeError("Invalid MoQ carrier state")
  if (state.pending) throw new Error("MoQ carrier state has pending partial input or output")
  const restored = stateFrom(
    (name) => (state.flags & (1 << flagNames.indexOf(name))) !== 0,
    (name) => state.counters[counterNames.indexOf(name)]!,
  )
  const consistent =
    restored.sentData <= restored.peerData &&
    restored.controlSent <= restored.controlLimit &&
    restored.groupSent <= restored.groupLimit &&
    restored.recvData <= restored.dataGranted &&
    restored.controlRecv <= restored.controlGranted &&
    restored.groupRecv <= restored.groupGranted &&
    restored.bidiOpened <= restored.bidiGranted &&
    restored.uniOpened <= uniStreams &&
    restored.requestNext <= restored.requestGranted &&
    restored.accepted === restored.peerSubscription >= 0 &&
    restored.subscribed === restored.subscriptionAlias >= 0 &&
    restored.header === restored.headerAlias >= 0 &&
    (restored.header ? restored.groupStream >= 0 : restored.nextIn === 0) &&
    (!restored.extensions || restored.header) &&
    (!restored.subscribed || restored.subscribeSent) &&
    (!restored.subscribeSent || restored.setup) &&
    (!restored.setup || restored.peerParams) &&
    (!restored.peerParams || restored.started) &&
    (!restored.closed || restored.ended) &&
    (restored.accepted || (restored.nextOut === 0 && restored.groupSent === 0)) &&
    (restored.groupStream === -1 || restored.subscribeSent) &&
    (!restored.subscribed || restored.headerAlias === -1 || restored.headerAlias === restored.subscriptionAlias)
  if (!consistent) throw new TypeError("Inconsistent MoQ carrier state")
  return restored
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
