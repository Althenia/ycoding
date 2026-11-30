import type { Connection, Decision } from "@ycoding-ai/protocol/v5/connection"
import { ContentKind, decodeLossless } from "@ycoding-ai/protocol/v5"
import { openMoqAttachment } from "./moq-attachment"

type BulkDeclaration = Extract<Decision, { type: "httpBulkStart" }>
type BulkReadOptions = { now: () => number; apply: (decisions: Decision[]) => void; signal?: AbortSignal }
type BulkReader = Pick<ReadableStreamDefaultReader<Uint8Array>, "cancel" | "releaseLock"> & {
  read(): Promise<{ done: true } | { done: false; value: Uint8Array }>
}

export function httpBulkQuery(connection: Connection, declaration: BulkDeclaration) {
  return new URLSearchParams({
    connectionEpoch: connection.connectionEpoch,
    requestID: declaration.start.requestId,
    transferID: declaration.start.transferId,
  })
}

export function readHttpBulk(
  connection: Connection,
  declaration: BulkDeclaration,
  response: Response,
  options: BulkReadOptions,
) {
  return readBulkBody(connection, declaration, options, async () => {
    const start = declaration.start
    const mime =
      start.contentKind === ContentKind.ASSET ? decodeLossless(declaration.metadata!.mime!) : "application/x-protobuf"
    if (
      response.status !== 200 ||
      response.headers.get("content-length") !== String(start.byteCount) ||
      response.headers.get("x-ycoding-connection-epoch") !== connection.connectionEpoch ||
      response.headers.get("x-ycoding-transfer-id") !== start.transferId ||
      response.headers.get("content-type") !== mime ||
      (response.headers.has("content-encoding") && response.headers.get("content-encoding") !== "identity")
    ) {
      await response.body?.cancel()
      throw new Error("HTTP bulk declaration mismatch")
    }
    return response.body
  })
}

export function readMoqBulk(
  connection: Connection,
  declaration: BulkDeclaration,
  url: URL,
  options: BulkReadOptions & { signal: AbortSignal; createSocket?: (url: string, protocol: string) => WebSocket },
) {
  return readBulkBody(connection, declaration, options, () => {
    const start = declaration.start
    if (start.contentKind !== ContentKind.ASSET) throw new Error("MoQ bulk declaration is not an attachment")
    url.search = httpBulkQuery(connection, declaration).toString()
    return openMoqAttachment(url, start.transferId, start.byteCount, options.signal, options.createSocket)
  })
}

async function readBulkBody(
  connection: Connection,
  { start }: BulkDeclaration,
  options: BulkReadOptions,
  open: () => Promise<ReadableStream<Uint8Array> | null>,
) {
  const capacity = Math.min(65536, Number(start.byteCount))
  let reader: BulkReader | undefined
  let reserved = false
  try {
    reader = (await open())?.getReader()
    if (!reader && start.byteCount !== 0n) throw new Error("Missing bulk body")
    options.signal?.throwIfAborted()
    if (!connection.reservation.reserve(capacity)) throw new Error("Bulk reader reservation exceeded")
    reserved = true
    const piece = new Uint8Array(capacity)
    let used = 0
    let received = 0n
    options.apply(connection.beginHttpBody(start.transferId, connection.connectionEpoch, options.now()))
    requireLiveConnection(connection)
    if (reader) for (;;) {
      options.signal?.throwIfAborted()
      const chunk = await nextChunk(reader, options.signal)
      if (chunk.done) break
      if (received + BigInt(chunk.value.length) > start.byteCount)
        throw new Error("Bulk body exceeds declared length")
      received += BigInt(chunk.value.length)
      let offset = 0
      while (offset < chunk.value.length) {
        const count = Math.min(piece.length - used, chunk.value.length - offset)
        piece.set(chunk.value.subarray(offset, offset + count), used)
        used += count
        offset += count
        if (used !== piece.length) continue
        options.apply(connection.receiveHttpPiece(start.transferId, piece, options.now()))
        requireLiveConnection(connection)
        used = 0
      }
    }
    if (received !== start.byteCount) throw new Error("Bulk body is incomplete")
    if (used) {
      options.apply(connection.receiveHttpPiece(start.transferId, piece.subarray(0, used), options.now()))
      requireLiveConnection(connection)
    }
    options.apply(connection.completeHttpBody(start.transferId, options.now()))
    requireLiveConnection(connection)
    return { transferID: start.transferId, bytes: received }
  } catch (cause) {
    options.apply(connection.cancelTransfer(start.transferId, options.now()))
    if (reader) {
      try {
        await reader.cancel(cause)
      } catch (cancelError) {
        const failure = new AggregateError([cause, cancelError], "Bulk read and cancellation failed")
        throw failure
      }
    }
    throw cause
  } finally {
    if (reserved) connection.reservation.release(capacity)
    reader?.releaseLock()
  }
}

function requireLiveConnection(connection: Connection) {
  if (connection.state === "closed") throw new Error("HTTP owning connection closed")
}

async function nextChunk(reader: Pick<BulkReader, "read">, signal?: AbortSignal) {
  if (!signal) return reader.read()
  signal.throwIfAborted()
  return new Promise<Awaited<ReturnType<typeof reader.read>>>((resolve, reject) => {
    const abort = () => reject(signal.reason)
    signal.addEventListener("abort", abort, { once: true })
    reader
      .read()
      .then(resolve, reject)
      .finally(() => signal.removeEventListener("abort", abort))
  })
}
