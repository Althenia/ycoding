import { expect, test } from "bun:test"
import { artifactBlob, artifactRange, artifactResponse, chunkSize, previewable, tableRows, type ArtifactReader } from "./artifact"
import { streamRequest } from "../pwa/artifact-stream"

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
