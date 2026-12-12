export const moqAttachmentProtocol = "qmux-01.moqt-16"

const attachmentNamespace = ["ycoding", "attachment"]
const transportParameters = 0x3f5153300d0a0d0an
const pingRequest = 0x348c67529ef8c7bdn
const pingResponse = 0x348c67529ef8c7ben
const recordLimit = 16_382
const controlLimit = 4_096
const pieceLimit = 65_536
const transferLimit = 32 * 1024 * 1024
const requestLimit = 4
const controlID = 0
const namespaceID = 4
const groupStreamID = 3
const encoder = new TextEncoder()
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true })

function requireWire(condition: boolean): asserts condition {
  if (!condition) throw new Error("Invalid attachment protocol data")
}

function varint(value: number | bigint) {
  let remaining = BigInt(value)
  const width = remaining < 64n ? 1 : remaining < 16_384n ? 2 : remaining < 1_073_741_824n ? 4 : 8
  const tag = (width === 1 ? 0 : width === 2 ? 1 : width === 4 ? 2 : 3) << 6
  const bytes = new Uint8Array(width)
  for (let i = width - 1; i >= 0; i--) {
    bytes[i] = Number(remaining & 255n) | (i === 0 ? tag : 0)
    remaining >>= 8n
  }
  return bytes
}

function join(...parts: Uint8Array[]) {
  const result = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0))
  let offset = 0
  for (const part of parts) {
    result.set(part, offset)
    offset += part.length
  }
  return result
}

function sized(bytes: Uint8Array) {
  return join(varint(bytes.length), bytes)
}

function message(type: number, body: Uint8Array) {
  return join(varint(type), Uint8Array.of(body.length >> 8, body.length & 255), body)
}

class Cursor {
  offset = 0

  constructor(readonly bytes: Uint8Array) {}

  get remaining() {
    return this.bytes.length - this.offset
  }

  take(length: number) {
    requireWire(length <= this.remaining)
    const start = this.offset
    this.offset += length
    return this.bytes.subarray(start, this.offset)
  }

  variable() {
    const first = this.take(1)[0]
    requireWire(first !== undefined)
    let value = BigInt(first & 63)
    for (const byte of this.take((1 << (first >> 6)) - 1)) value = (value << 8n) | BigInt(byte)
    return value
  }

  number(max = Number.MAX_SAFE_INTEGER) {
    const value = this.variable()
    requireWire(value <= BigInt(max))
    return Number(value)
  }

  sized() {
    return this.take(this.number(this.remaining))
  }

  namespace() {
    return Array.from({ length: this.number(32) }, () => decoder.decode(this.sized()))
  }
}

function readParameters(body: Cursor, handle: (key: bigint, value: Uint8Array | bigint) => void) {
  const count = body.number(64)
  let key = 0n
  for (let index = 0; index < count; index++) {
    key += body.variable()
    handle(key, key & 1n ? body.sized() : body.variable())
  }
  requireWire(body.remaining === 0)
}

function streamState() {
  return { received: 0, sent: 0, limit: 0, pending: new Uint8Array(0) }
}

export function createMoqAttachmentWire(input: {
  socket: Pick<WebSocket, "send" | "close">
  namespace: string
  track: string
  open: () => Promise<ReadableStream<Uint8Array>>
}): { readonly finished: boolean; start(): void; receive(message: string | ArrayBuffer): void; close(): void } {
  requireWire(input.namespace === attachmentNamespace.join("/") && input.track.length > 0)
  const control = streamState()
  const namespace = streamState()
  const group = streamState()
  let started = false
  let closed = false
  let finished = false
  let parametersReceived = false
  let setupReceived = false
  let namespaceRequest: number | undefined
  let namespaceClosed = false
  let groupAllowed = false
  let peerCredit = 0
  let sent = 0
  let subscribeID: number | undefined
  let reader: ReadableStreamDefaultReader<Uint8Array> | undefined
  let wake: (() => void) | undefined

  function close(code = 1000) {
    if (closed) return
    closed = true
    wake?.()
    if (reader) void reader.cancel().catch(() => undefined)
    try {
      input.socket.close(code)
    } catch {
      return
    }
  }

  function send(id: number, stream: ReturnType<typeof streamState>, data: Uint8Array, fin = false) {
    const header = join(varint(fin ? 0x0f : 0x0e), varint(id), varint(stream.sent), varint(data.length))
    requireWire(header.length + data.length <= recordLimit && data.length <= credit(stream))
    input.socket.send(join(header, data))
    stream.sent += data.length
    sent += data.length
  }

  function credit(stream: ReturnType<typeof streamState>) {
    return Math.min(stream.limit - stream.sent, peerCredit - sent)
  }

  async function sendGroup(bytes: Uint8Array) {
    let offset = 0
    while (offset < bytes.length) {
      if (closed) return
      const length = groupAllowed ? Math.min(recordLimit - 16, bytes.length - offset, credit(group)) : 0
      if (length > 0) {
        send(groupStreamID, group, bytes.subarray(offset, offset + length))
        offset += length
      } else await new Promise<void>((resolve) => (wake = resolve))
    }
  }

  async function publish(request: number) {
    try {
      const source = await input.open()
      if (closed) {
        await source.cancel()
        return
      }
      reader = source.getReader()
      await sendGroup(Uint8Array.of(0x18, 0, 0, 128))
      let total = 0
      for (;;) {
        if (closed) return
        const result = await reader.read()
        if (closed) return
        if (result.done) {
          if (total === 0) await sendGroup(Uint8Array.of(0, 0, 0))
          if (closed) return
          send(groupStreamID, group, new Uint8Array(0), true)
          send(controlID, control, message(0x0b, join(varint(request), Uint8Array.of(2, 1, 0))))
          finished = true
          return
        }
        if (result.value.length === 0) continue
        total += result.value.length
        requireWire(result.value.length <= pieceLimit && total <= transferLimit)
        await sendGroup(join(Uint8Array.of(0), sized(result.value)))
      }
    } catch {
      close(1011)
    } finally {
      reader?.releaseLock()
      reader = undefined
    }
  }

  function controlMessage(type: number, body: Cursor) {
    if (!setupReceived) {
      requireWire(type === 0x20)
      readParameters(body, (key) => requireWire(key !== 1n && key !== 3n && key !== 5n))
      setupReceived = true
      send(controlID, control, message(0x21, Uint8Array.of(1, 2, requestLimit)))
      return
    }
    if (type === 0x0a) {
      const request = body.number(requestLimit - 1)
      requireWire(request === subscribeID && body.remaining === 0)
      close()
      return
    }
    requireWire(type === 0x03 && subscribeID === undefined)
    const request = body.number(requestLimit - 1)
    requireWire(request % 2 === 0 && request !== namespaceRequest)
    const parts = body.namespace()
    const track = decoder.decode(body.sized())
    if (parts.length !== 2 || !parts.every((part, i) => part === attachmentNamespace[i]) || track !== input.track) {
      close(1008)
      return
    }
    readParameters(body, (key, value) => {
      if (key === 0x10n) requireWire(value === 1n)
      else if (key === 0x20n) requireWire(typeof value === "bigint" && value <= 255n)
      else if (key === 0x22n) requireWire(typeof value === "bigint" && value <= 2n)
      else if (key === 0x21n)
        requireWire(value instanceof Uint8Array && value.length === 1 && (value[0] === 1 || value[0] === 2))
      else requireWire(key === 0x02n || key === 0x32n)
    })
    send(controlID, control, message(0x04, join(varint(request), Uint8Array.of(0, 0))))
    subscribeID = request
    void publish(request)
  }

  function namespaceMessage(type: number, body: Cursor) {
    requireWire(setupReceived && namespaceRequest === undefined && type === 0x11)
    const request = body.number(requestLimit - 1)
    requireWire(request % 2 === 0 && subscribeID !== request)
    const prefix = body.namespace()
    requireWire(body.number() === 1)
    readParameters(body, () => requireWire(false))
    const accepted = message(7, join(varint(request), Uint8Array.of(0)))
    const matches = prefix.length <= attachmentNamespace.length && prefix.every((part, i) => part === attachmentNamespace[i])
    const suffix = attachmentNamespace.slice(prefix.length).map((part) => sized(encoder.encode(part)))
    const advertised = message(8, join(varint(suffix.length), ...suffix))
    send(namespaceID, namespace, matches ? join(accepted, advertised) : accepted)
    namespaceRequest = request
  }

  function receiveStream(type: number, frame: Cursor) {
    const id = frame.number(namespaceID)
    requireWire(id === controlID || (id === namespaceID && !namespaceClosed))
    const stream = id === controlID ? control : namespace
    const offset = type & 4 ? frame.number(controlLimit) : 0
    const data = type & 2 ? frame.sized() : frame.take(frame.remaining)
    requireWire(stream.received === offset && offset + data.length <= controlLimit)
    stream.received += data.length
    const incoming = join(stream.pending, data)
    const header = new DataView(incoming.buffer, incoming.byteOffset, incoming.byteLength)
    let consumed = 0
    while (consumed < incoming.length) {
      if (closed) return
      const first = header.getUint8(consumed)
      const width = 1 << (first >> 6)
      if (incoming.length - consumed < width + 2) break
      const size = header.getUint16(consumed + width)
      const end = consumed + width + 2 + size
      requireWire(size <= controlLimit - width - 2)
      if (end > incoming.length) break
      const selector = new Cursor(incoming.subarray(consumed, consumed + width)).number()
      const body = new Cursor(incoming.subarray(consumed + width + 2, end))
      if (id === controlID) controlMessage(selector, body)
      else namespaceMessage(selector, body)
      consumed = end
    }
    stream.pending = incoming.subarray(consumed)
    if (type & 1) {
      requireWire(stream.pending.length === 0)
      if (id === controlID) close()
      else namespaceClosed = true
    }
  }

  function readTransportParameters(frame: Cursor) {
    requireWire(!parametersReceived)
    const params = new Cursor(frame.sized())
    const seen = new Set<bigint>()
    while (params.remaining) {
      const key = params.variable()
      const data = new Cursor(params.sized())
      requireWire(!seen.has(key))
      seen.add(key)
      if (key === 4n || key === 5n || key === 7n || key === 9n || key === 0x0571c59429cd0845n) {
        const value = data.variable()
        requireWire(data.remaining === 0)
        const bounded = value > BigInt(transferLimit + controlLimit * 2) ? transferLimit + controlLimit * 2 : Number(value)
        if (key === 4n) peerCredit = bounded
        if (key === 5n) control.limit = namespace.limit = bounded
        if (key === 7n) group.limit = bounded
        if (key === 9n) groupAllowed = value > 0n
        if (key === 0x0571c59429cd0845n) requireWire(value >= BigInt(recordLimit))
      }
    }
    parametersReceived = true
  }

  return {
    get finished() {
      return finished
    },
    start() {
      if (started || closed) return
      started = true
      const limit = varint(controlLimit)
      const params = join(
        Uint8Array.of(4),
        sized(varint(2 * controlLimit)),
        Uint8Array.of(6),
        sized(limit),
        Uint8Array.of(8, 1, 2),
      )
      try {
        input.socket.send(join(varint(transportParameters), sized(params)))
      } catch {
        close(1011)
      }
    },
    receive(data) {
      if (closed) return
      try {
        requireWire(started && typeof data !== "string" && data.byteLength > 0 && data.byteLength <= recordLimit)
        const frame = new Cursor(new Uint8Array(data))
        while (frame.remaining && !closed) {
          const type = frame.variable()
          if (type === 0n) continue
          if (type === transportParameters) readTransportParameters(frame)
          else {
            requireWire(parametersReceived)
            if (type >= 8n && type <= 15n) receiveStream(Number(type), frame)
            else if (type === 0x10n)
              peerCredit = Math.max(peerCredit, Math.min(Number(frame.variable()), transferLimit + controlLimit * 2))
            else if (type === 0x11n) {
              const id = frame.number(namespaceID)
              requireWire(id === controlID || id === namespaceID || id === groupStreamID)
              const stream = id === controlID ? control : id === namespaceID ? namespace : group
              stream.limit = Math.max(stream.limit, Math.min(Number(frame.variable()), transferLimit + controlLimit))
            } else if (type === 0x13n) groupAllowed = frame.variable() > 0n || groupAllowed
            else if (type === 0x12n || type === 0x14n || type === 0x16n || type === 0x17n) frame.variable()
            else if (type === 0x15n) {
              frame.variable()
              frame.variable()
            } else if (type === pingRequest) input.socket.send(join(varint(pingResponse), varint(frame.variable())))
            else if (type === pingResponse) frame.variable()
            else if (type === 0x1cn || type === 0x1dn) close()
            else if (type === 4n || type === 5n) {
              const id = frame.number(namespaceID)
              frame.variable()
              if (type === 4n) frame.variable()
              if (id === namespaceID) namespaceClosed = true
              else close()
            } else requireWire(false)
          }
        }
        const resume = wake
        wake = undefined
        resume?.()
      } catch {
        close(1002)
      }
    },
    close: () => close(),
  }
}
