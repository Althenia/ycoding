import { expect, test } from "bun:test"
import { appendArtifactPage, positionBook, previewBlocked, artifactThumbnail, artifactBlob, artifactRange, artifactResponse, chunkSize, previewable, tableRows, type ArtifactReader } from "./artifact"
import { streamRequest } from "../pwa/artifact-stream"
import { detectTranscriptLinks, parseFileReference } from "./ui/transcript-links"

test("artifact previews distinguish reports, documents and media from captured source and unknown binary files", () => {
  for (const file of ["report.HTML", "root/page.htm", "docs.pdf", "chart.svg", "screen.avif", "log.csv", "case.md", "recording.webm", "sound.wav"]) expect(previewable(file)).toBe(true)
  for (const file of ["docs/guide.md", "index.html", "records.csv"]) expect(previewable(file, 12)).toBe(false)
  for (const file of ["src/code.ts", "main.js", "page.html.zip", "blob.bin", "a.mp4.txt"]) expect(previewable(file)).toBe(false)
})

test("single byte ranges use exclusive end internally and refuse invalid and multi-range requests", () => {
  expect(artifactRange(null, 0)).toEqual({ start: 0, end: 0 })
  expect(artifactRange("bytes=8-", 12)).toEqual({ start: 8, end: 12 })
  expect(artifactRange("bytes=-3", 12)).toEqual({ start: 9, end: 12 })
  expect(artifactRange("bytes=5-16", 12)).toEqual({ start: 5, end: 12 })
  for (const bad of ["bytes=-", "bytes=-0", "bytes=12-", "bytes=5-4", "bytes=0-1,3-5", "rows=0-1"]) expect(artifactRange(bad, 12)).toBeUndefined()
})

test("streaming reads only the requested region, preserves the full size and does not cache private bytes", async () => {
  const calls: number[][] = []
  const size = 9 * chunkSize
  const read: ArtifactReader = async (offset, length) => {
    calls.push([offset, length])
    return { data: new Uint8Array(length).fill(calls.length), size }
  }
  const signal = new AbortController().signal
  const start = 5 * chunkSize
  const last = start + chunkSize + 1
  const response = artifactResponse(read, size, "video/webm", `bytes=${start}-${last}`, signal)
  expect(response.status).toBe(206)
  expect(response.headers.get("Content-Range")).toBe(`bytes ${start}-${last}/${size}`)
  expect(response.headers.get("Cache-Control")).toBe("no-store")
  const bytes = new Uint8Array(await response.arrayBuffer())
  expect(bytes.length).toBe(chunkSize + 2)
  expect(bytes.at(-1)).toBe(2)
  expect(artifactResponse(read, size, "video/webm", `bytes=${size}-`, signal).status).toBe(416)
  expect(calls).toEqual([[start, chunkSize], [start + chunkSize, 2]])
})

test("a changed file or aborted selection cannot produce a completed artifact", async () => {
  const controller = new AbortController()
  const read: ArtifactReader = async (offset, length) => ({ size: chunkSize + (offset ? 2 : 1), data: new Uint8Array(length) })
  const changed = await artifactBlob(read, "image/jpeg", controller.signal, chunkSize + 1).catch((error: unknown) => error)
  expect(changed).toEqual(new Error("File changed. Refresh the preview."))
  controller.abort()
  const aborted = await artifactBlob(read, "image/jpeg", controller.signal, 1).catch((error: unknown) => error)
  expect(aborted).toBe(controller.signal.reason)
})

test("subscription videos: private seeks above 20 MiB and complete transfers stay inside 512 KiB reads", async () => {
  const limit = 524288
  const start = 20 * 1024 * 1024 + 42
  const size = 128 * 1024 * 1024
  const calls: number[][] = []
  const bytes = new Uint8Array(2 * limit + 7).map((_, index) => index % 239)
  const signal = new AbortController().signal
  const reader = (total: number, from: number): ArtifactReader => async (offset, length, _signal, revision) => {
    expect(revision).toBe("v3")
    calls.push([offset, length])
    return { size: total, revision, mime: "video/mp4", data: bytes.slice(offset - from, offset - from + length) }
  }
  const response = artifactResponse(reader(size, start), size, "video/mp4", `bytes=${start}-${start + bytes.length - 1}`, signal, "v3", limit)
  expect(response.status).toBe(206)
  expect(response.headers.get("Cache-Control")).toBe("no-store")
  expect(new Uint8Array(await response.arrayBuffer())).toEqual(bytes)
  expect(calls).toEqual([[start, limit], [start + limit, limit], [start + 2 * limit, 7]])
  calls.length = 0
  const original = await artifactBlob(reader(bytes.length, 0), "video/mp4", signal, bytes.length, "v3", limit)
  expect(new Uint8Array(await original.arrayBuffer())).toEqual(bytes)
  expect(calls).toEqual([[0, limit], [limit, limit], [2 * limit, 7]])
})

test("the preview worker does not intercept unrelated URLs and refuses malformed and expired requests", async () => {
  const origin = "https://browser.test"
  const request = (path: string) => streamRequest(new Request(new URL(path, origin)), origin, { get: async () => undefined })
  expect(request("/api/health")).toBeUndefined()
  expect(request("https://other.test/_artifact/one/two")).toBeUndefined()
  expect((await request("/_artifact/one/file.html"))?.status).toBe(404)
  expect((await request(`/_artifact/one/${crypto.randomUUID()}`))?.status).toBe(410)
})

test("table previews preserve empty fields, quoted delimiters and multiline cells or fall back to source", () => {
  expect(tableRows(',A,B\r\n1,"hello, world","a""b"\r\n2,"3\n4",\n', ',')).toEqual([["", "A", "B"], ["1", "hello, world", 'a"b'], ["2", "3\n4", ""]])
  expect(tableRows("a,b\tc", "\t")).toEqual([["a,b", "c"]])
  expect(tableRows('a,"broken', ',')).toBeUndefined()
})

test("transcript links preserve evidence directories with trailing slashes, encoded spaces and Unicode", () => {
  const plain = detectTranscriptLinks("Check ~/.ycoding/data/tasks/ses_abc/evidence-run4-xyz/ for the 312 files.")
  expect(plain.filter((s) => s.kind === "file").map((s) => s.reference.path)).toEqual([
    "~/.ycoding/data/tasks/ses_abc/evidence-run4-xyz/",
  ])
  expect(parseFileReference("~/.ycoding/data/tasks/ses_abc/evidence%20run4%20%E2%9C%93/", true)?.path).toBe(
    "~/.ycoding/data/tasks/ses_abc/evidence run4 ✓/",
  )
  expect(parseFileReference("./evidence-run4/", true)?.path).toBe("./evidence-run4/")
})

test("same-size revision replacement aborts blob and range reads instead of combining chunks", async () => {
  const signal = new AbortController().signal
  let chunk = 0
  const read: ArtifactReader = async (_offset, length) => ({
    size: chunkSize + 4,
    revision: ++chunk === 1 ? "rev_1" : "rev_2",
    data: new Uint8Array(length).fill(chunk),
  })
  const blobErr = await artifactBlob(read, "video/mp4", signal, chunkSize + 4, "rev_1").catch((e: unknown) => e)
  expect(blobErr).toEqual(new Error("File changed. Refresh the preview."))
  chunk = 0
  const resp = artifactResponse(read, chunkSize + 4, "video/mp4", `bytes=0-${chunkSize + 3}`, signal, "rev_1")
  const streamErr = await resp.arrayBuffer().catch((e: unknown) => e)
  expect(streamErr).toEqual(new Error("File changed. Refresh the preview."))
})

test("a pinned artifact refuses a missing revision on both preview and seek", async () => {
  const read: ArtifactReader = async (_offset, length) => ({ size: 4, data: new Uint8Array(length) })
  const signal = new AbortController().signal
  const blob = artifactBlob(read, "text/plain", signal, 4, "rev_1")
  const range = artifactResponse(read, 4, "video/mp4", "bytes=2-3", signal, "rev_1")
  const results = await Promise.allSettled([blob, range.arrayBuffer()])
  expect(results.map(item => item.status)).toEqual(["rejected", "rejected"])
})

test("closing a preview during the last read discards even a matching final chunk", async () => {
  const controller = new AbortController()
  const read: ArtifactReader = async () => {
    controller.abort(new Error("viewer closed"))
    return { size: 1, revision: "rev_1", data: Uint8Array.of(1) }
  }
  expect(await artifactBlob(read, "text/plain", controller.signal, 1, "rev_1").catch((error: unknown) => error)).toEqual(new Error("viewer closed"))
})

test("folder pagination never appends a different run, revision or subfolder", () => {
  const entry = { name: "a", path: "shots/a", kind: "file", size: 1, modifiedMs: 1, revision: "a", mime: "text/plain" }
  const page = { artifactID: "run4", revision: "r1", subpath: "shots", items: [entry], totalCount: 2, nextCursor: "first" }
  const next = { ...page, items: [{ ...entry, name: "b", path: "shots/b" }], nextCursor: undefined }
  expect(appendArtifactPage(page, next).items.map(item => item.name)).toEqual(["a", "b"])
  for (const mismatch of [{ artifactID: "run5" }, { revision: "r2" }, { subpath: "other" }, { items: page.items }]) {
    expect(() => appendArtifactPage(page, { ...next, ...mismatch })).toThrow("File changed")
  }
})

test("an on-demand thumbnail reads only a small revision-bound raster", async () => {
  const item = { path: "shot.png", name: "shot.png", kind: "image", mime: "image/png", thumbnail: true, revision: "r1", modifiedMs: 0, size: 3 }
  const calls: unknown[] = []
  const read: ArtifactReader = async (offset, length, _signal, revision) => {
    calls.push([offset, length, revision])
    return { data: Uint8Array.of(1, 2, 3), size: 3, revision }
  }
  const signal = new AbortController().signal
  for (const unsupported of [{ thumbnail: false }, { revision: "" }, { mime: "image/svg+xml" }, { size: chunkSize + 1 }]) {
    expect(await artifactThumbnail({ ...item, ...unsupported }, read, signal)).toBeUndefined()
  }
  expect(calls).toEqual([])
  expect((await artifactThumbnail(item, read, signal))?.size).toBe(3)
  expect(calls).toEqual([[0, 3, "r1"]])
})

test("reading and playback position returns only for the same artifact revision and stays bounded", () => {
  const book = positionBook(3)
  book.remember("task:a", "v1:10:1", 120)
  book.remember("task:b", "v1:20:1", 7.5)
  expect(book.recall("task:a", "v1:10:1")).toBe(120)
  expect(book.recall("task:b", "v1:20:1")).toBe(7.5)
  expect(book.recall("task:a", "v1:10:2")).toBeUndefined()
  expect(book.recall("task:a", "v1:10:1")).toBeUndefined()
  book.remember("task:c", "r", 1)
  book.remember("task:d", "r", 2)
  book.remember("task:e", "r", 3)
  expect(book.recall("task:b", "v1:20:1")).toBeUndefined()
  expect(book.recall("task:e", "r")).toBe(3)
  book.remember("task:e", "r", -4)
  expect(book.recall("task:e", "r")).toBe(0)
})

test("a preview cannot open while the machine is offline or its transport is not open, and can once both recover", () => {
  expect(previewBlocked({ transport: { kind: "idle" }, connection: { kind: "offline" } })).toBe(true)
  expect(previewBlocked({ transport: { kind: "open" }, connection: { kind: "offline" } })).toBe(true)
  expect(previewBlocked({ transport: { kind: "idle" }, connection: { kind: "connected" } })).toBe(true)
  expect(previewBlocked({ transport: { kind: "open" }, connection: { kind: "connecting" } })).toBe(false)
  expect(previewBlocked({ transport: { kind: "open" }, connection: { kind: "connected" } })).toBe(false)
})
