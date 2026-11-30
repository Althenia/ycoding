const protocol = "qmux-01.moqt-16"
const parameters = 0x3f5153300d0a0d0an
const ping = 0x348c67529ef8c7bdn
const pong = 0x348c67529ef8c7ben
const recordLimit = 16_382
const controlLimit = 4_096
const pieceLimit = 65_536
const groupWindow = pieceLimit + 9
const transferLimit = 32n * 1024n * 1024n
const groupStream = 3
const groupHeader = [0x18, 0, 0]
const bindingID = /^[A-Za-z0-9_-]{1,64}$/
const utf8 = new TextEncoder()

function check(condition: boolean): asserts condition {
  if (!condition) throw new Error("Invalid MoQ attachment record")
}

function integer(value: number | bigint) {
  let rest = BigInt(value)
  const tag = rest < 64n ? 0 : rest < 16_384n ? 1 : rest < 1_073_741_824n ? 2 : 3
  const bytes = new Uint8Array(1 << tag)
  for (let index = bytes.length - 1; index >= 0; index--) {
    bytes[index] = Number(rest & 255n) | (index === 0 ? tag << 6 : 0)
    rest >>= 8n
  }
  return bytes
}

function join(...parts: Uint8Array[]) {
  const bytes = new Uint8Array(parts.reduce((length, part) => length + part.length, 0))
  let offset = 0
  for (const part of parts) {
    bytes.set(part, offset)
    offset += part.length
  }
  return bytes
}

function sized(bytes: Uint8Array) {
  return join(integer(bytes.length), bytes)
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

  byte() {
    const value = this.bytes[this.offset]
    check(value !== undefined)
    this.offset++
    return value
  }

  integer() {
    const first = this.byte()
    let value = BigInt(first & 63)
    for (const byte of this.take((1 << (first >> 6)) - 1)) value = (value << 8n) | BigInt(byte)
    return value
  }

  number(max = Number.MAX_SAFE_INTEGER) {
    const value = this.integer()
    check(value <= BigInt(max))
    return Number(value)
  }

  sized() {
    return this.take(this.number(this.remaining))
  }
}

function validateBinding(url: URL, transferID: string, byteCount: bigint) {
  const [epoch, ...extraEpochs] = url.searchParams.getAll("connectionEpoch")
  const [request, ...extraRequests] = url.searchParams.getAll("requestID")
  const [track, ...extraTracks] = url.searchParams.getAll("transferID")
  const globals: object = globalThis
  const page = "location" in globals ? globals.location : undefined
  const origin = typeof page === "object" && page !== null && "origin" in page && typeof page.origin === "string"
    ? page.origin.replace(/^http/, "ws")
    : undefined
  if (
    (url.protocol !== "ws:" && url.protocol !== "wss:") || url.username || url.password || url.hash ||
    (origin !== undefined && url.origin !== origin) ||
    !bindingID.test(transferID) || track !== transferID || extraTracks.length !== 0 ||
    !epoch || !bindingID.test(epoch) || extraEpochs.length !== 0 ||
    !request || !/^[1-9][0-9]{0,19}$/.test(request) || BigInt(request) > 0xffff_ffff_ffff_ffffn || extraRequests.length !== 0 ||
    byteCount < 0n || byteCount > transferLimit
  ) throw new TypeError("Invalid attachment binding")
}

export async function openMoqAttachment(
  url: URL,
  transferID: string,
  byteCount: bigint,
  signal: AbortSignal,
  createSocket: (url: string, protocol: string) => WebSocket = (href, token) => new WebSocket(href, token),
): Promise<ReadableStream<Uint8Array>> {
  signal.throwIfAborted()
  validateBinding(url, transferID, byteCount)
  const socket = createSocket(url.href, protocol)
  socket.binaryType = "arraybuffer"
  const expected = Number(byteCount)

  return new Promise((resolve, reject) => {
    let phase: "upgrade" | "parameters" | "setup" | "subscribe" | "data" = "upgrade"
    let stopped = false
    let admitted = false
    let controlSent = 0
    let controlReceived = 0
    let groupReceived = 0
    let peerCredit = 0
    let peerControlCredit = 0
    let groupCredit = groupWindow
    let controlTail: Uint8Array = new Uint8Array(0)
    let groupFin = false
    let publishDone = false
    let groupHeaderBytes = 0
    let objectHeader: number[] = []
    let pending = 0
    let objectWireBytes = 0
    let objectSeen = false
    let total = 0
    const buffer = new Uint8Array(groupWindow)
    let written = 0
    let ready = 0
    let consumedWireBytes = 0
    let wantsData = false
    let output!: ReadableStreamDefaultController<Uint8Array>

    const body = new ReadableStream<Uint8Array>({
      start(controller) { output = controller },
      pull() {
        wantsData = true
        try { drain() } catch (error) { fail(error) }
      },
      cancel: stop,
    }, { highWaterMark: 0 })

    function stop() {
      if (stopped) return
      stopped = true
      socket.removeEventListener("open", opened)
      socket.removeEventListener("message", received)
      socket.removeEventListener("close", disconnected)
      socket.removeEventListener("error", disconnected)
      signal.removeEventListener("abort", aborted)
      try { socket.close() } catch { return }
    }

    function fail(reason: unknown) {
      if (stopped) return
      stop()
      if (admitted) output.error(reason)
      else reject(reason)
    }

    function disconnected() {
      if (!groupFin || !publishDone) fail(new Error("MoQ attachment disconnected before completion"))
    }

    function aborted() {
      fail(signal.reason)
    }

    function drain() {
      if (stopped) return
      if (wantsData && ready > 0) {
        const bytes = buffer.slice(0, ready)
        buffer.copyWithin(0, ready, written)
        written -= ready
        ready = 0
        wantsData = false
        output.enqueue(bytes)
        if (!groupFin && (pending > 0 || total < expected)) {
          groupCredit += consumedWireBytes
          socket.send(join(integer(0x11), integer(groupStream), integer(groupCredit), integer(0x10), integer(groupCredit + controlLimit)))
        }
        consumedWireBytes = 0
      }
      if (groupFin && publishDone && ready === 0) {
        output.close()
        stop()
      }
    }

    function sendControl(data: Uint8Array) {
      check(controlSent + data.length <= Math.min(peerCredit, peerControlCredit))
      socket.send(join(Uint8Array.of(0x0e, 0), integer(controlSent), sized(data)))
      controlSent += data.length
    }

    function opened() {
      try {
        if (socket.protocol !== protocol) throw new Error("MoQ attachment subprotocol was not negotiated")
        check(phase === "upgrade")
        phase = "parameters"
        const limits = join(
          Uint8Array.of(4), sized(integer(groupCredit + controlLimit)),
          Uint8Array.of(5), sized(integer(controlLimit)),
          Uint8Array.of(7), sized(integer(groupCredit)),
          Uint8Array.of(9, 1, 1),
        )
        socket.send(join(integer(parameters), sized(limits)))
      } catch (error) { fail(error) }
    }

    function receiveParameters(record: Cursor) {
      check(phase === "parameters")
      const options = new Cursor(record.sized())
      const seen = new Set<bigint>()
      while (options.remaining) {
        const key = options.integer()
        const value = new Cursor(options.sized())
        check(!seen.has(key))
        seen.add(key)
        if (key === 4n || key === 6n) {
          const credit = value.integer()
          check(value.remaining === 0)
          if (key === 4n) peerCredit = Number(credit)
          else peerControlCredit = Number(credit)
        }
      }
      phase = "setup"
      sendControl(Uint8Array.of(0x20, 0, 1, 0))
    }

    function control(type: number, message: Cursor) {
      if (phase === "setup") {
        check(type === 0x21)
        const count = message.number(64)
        let key = 0n
        let permitsSubscribe = false
        for (let index = 0; index < count; index++) {
          const delta = message.integer()
          check(index === 0 || delta > 0n)
          key += delta
          if (key === 2n) permitsSubscribe = message.integer() > 0n
          else if (key & 1n) message.sized()
          else message.integer()
        }
        check(permitsSubscribe && message.remaining === 0)
        const subscription = join(
          Uint8Array.of(0, 2), sized(utf8.encode("ycoding")), sized(utf8.encode("attachment")),
          sized(utf8.encode(transferID)), Uint8Array.of(0),
        )
        phase = "subscribe"
        sendControl(join(Uint8Array.of(3, 0, subscription.length), subscription))
      } else if (phase === "subscribe") {
        check(type === 4 && message.number() === 0 && message.number() === 0 && message.number() === 0 && message.remaining === 0)
        phase = "data"
      } else {
        check(phase === "data" && type === 0x0b && !publishDone)
        check(message.number() === 0 && message.number() === 2 && message.number() === 1)
        message.sized()
        check(message.remaining === 0)
        publishDone = true
      }
    }

    function controlData(data: Uint8Array) {
      const bytes = join(controlTail, data)
      const header = new DataView(bytes.buffer)
      let at = 0
      while (bytes.length - at >= 3) {
        const width = 1 << (header.getUint8(at) >> 6)
        if (bytes.length - at < width + 2) break
        const size = header.getUint16(at + width)
        const end = at + width + 2 + size
        check(size <= controlLimit - width - 2)
        if (end > bytes.length) break
        const type = new Cursor(bytes.subarray(at, at + width)).number()
        control(type, new Cursor(bytes.subarray(at + width + 2, end)))
        at = end
      }
      controlTail = bytes.subarray(at)
    }

    function groupData(data: Uint8Array) {
      const bytes = new Cursor(data)
      while (bytes.remaining) {
        if (groupHeaderBytes < 4) {
          const byte = bytes.byte()
          check(groupHeaderBytes === 3 || byte === groupHeader[groupHeaderBytes])
          groupHeaderBytes++
        } else if (pending > 0) {
          const chunk = bytes.take(Math.min(pending, bytes.remaining))
          check(written + chunk.length <= buffer.length)
          buffer.set(chunk, written)
          written += chunk.length
          pending -= chunk.length
          if (pending === 0) {
            ready = written
            consumedWireBytes += objectWireBytes
          }
        } else if (pending === -1) {
          check(bytes.byte() === 0)
          pending = 0
        } else {
          const byte = bytes.byte()
          if (objectHeader.length === 0) check(byte === 0 && (!objectSeen || total < expected))
          objectHeader.push(byte)
          const lengthPrefix = objectHeader[1]
          if (lengthPrefix === undefined) continue
          const width = 1 << (lengthPrefix >> 6)
          check(width <= 4)
          if (objectHeader.length !== width + 1) continue
          const length = new Cursor(Uint8Array.from(objectHeader.slice(1))).number(pieceLimit)
          check(width === integer(length).length && total + length <= expected && (length > 0 || expected === 0))
          total += length
          objectSeen = true
          objectWireBytes = objectHeader.length + length
          objectHeader = []
          pending = length === 0 ? -1 : length
        }
      }
    }

    function streamFrame(type: number, record: Cursor) {
      const id = record.number(groupStream)
      const offset = type & 4 ? record.number() : 0
      const data = type & 2 ? record.sized() : record.take(record.remaining)
      const fin = (type & 1) !== 0
      check(controlReceived + groupReceived + data.length <= controlLimit + groupCredit)
      if (id === 0) {
        check(!fin && offset === controlReceived && offset + data.length <= controlLimit)
        controlReceived += data.length
        controlData(data)
      } else {
        check(phase === "data" && id === groupStream && !groupFin && offset === groupReceived && offset + data.length <= groupCredit)
        groupReceived += data.length
        groupData(data)
        if (fin) {
          check(objectSeen && objectHeader.length === 0 && pending === 0 && total === expected)
          groupFin = true
        }
      }
    }

    function received(event: MessageEvent) {
      try {
        const data: unknown = event.data
        check(data instanceof ArrayBuffer && data.byteLength > 0 && data.byteLength <= recordLimit)
        check(phase !== "upgrade")
        const record = new Cursor(new Uint8Array(data))
        while (record.remaining) {
          const type = record.integer()
          if (type === 0n) continue
          if (type === parameters) receiveParameters(record)
          else {
            check(phase !== "parameters")
            if (type >= 8n && type <= 15n) streamFrame(Number(type), record)
            else if (type === ping) socket.send(join(integer(pong), integer(record.integer())))
            else if (type === pong) record.integer()
            else if (type === 0x10n) peerCredit = Math.max(peerCredit, Number(record.integer()))
            else if (type === 0x11n) {
              check(record.number() === 0)
              peerControlCredit = Math.max(peerControlCredit, Number(record.integer()))
            } else check(false)
          }
        }
        if (phase === "data" && !admitted) {
          admitted = true
          resolve(body)
        }
        drain()
      } catch (error) { fail(error) }
    }

    socket.addEventListener("open", opened)
    socket.addEventListener("message", received)
    socket.addEventListener("close", disconnected)
    socket.addEventListener("error", disconnected)
    signal.addEventListener("abort", aborted, { once: true })
    if (signal.aborted) aborted()
  })
}
