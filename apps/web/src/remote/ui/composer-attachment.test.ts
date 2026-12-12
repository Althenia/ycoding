import { expect, test } from "bun:test"
import { RemoteLimits } from "@ycoding-ai/remote"
import { encodeAttachment, attachmentLimit, attachmentCapacitySummary, attachmentIsImage, attachmentMime } from "./composer-attachment"

test("summarizes attachment capacity", () => {
  expect(attachmentCapacitySummary([{ size: RemoteLimits.maxAttachmentBytes }, { size: RemoteLimits.maxAttachmentBytes }])).toBe("2/64 files · 40 MiB / 40 MiB · 20 MiB per-file limit")
  expect(attachmentCapacitySummary([{ size: 5 }])).toBe("1/64 files · 5 B / 40 MiB · 20 MiB per-file limit")
})

test("encodes a named image as canonical base64 data URL for the file input", async () => {
  const file = new File([new Uint8Array([0, 1, 2, 253, 254, 255])], "capture.png", { type: "image/png" })
  expect(await encodeAttachment(file)).toMatchObject({ name: "capture.png", size: 6, mime: "image/png", uri: "data:image/png;base64,AAEC/f7/" })
})

test("bounds each file and aggregate decoded bytes before reading or sending", async () => {
  expect(attachmentLimit([{ size: RemoteLimits.maxAttachmentBytes + 1, name: "large.png" }])).toContain("20 MiB")
  expect(attachmentLimit([{ size: RemoteLimits.maxAttachmentBytes, name: "one" }, { size: RemoteLimits.maxAttachmentBytes, name: "two" }])).toBeUndefined()
  expect(attachmentLimit([{ size: RemoteLimits.maxAttachmentBytes, name: "one" }, { size: RemoteLimits.maxAttachmentBytes, name: "two" }, { size: 1, name: "three" }])).toContain("40 MiB")
  expect(attachmentLimit([{ size: 0, name: "empty" }])).toContain("empty")
  expect(attachmentLimit([{ size: 1, name: "x".repeat(257) }])).toContain("256")
  const text = new File(["hello"], "readme.txt", { type: "text/plain" })
  expect(await encodeAttachment(text)).toMatchObject({ uri: `data:${text.type};base64,aGVsbG8=` })
})

test("a pasted screenshot without a reported type is still sent and previewed as an image", async () => {
  const file = new File([new Uint8Array([137, 80, 78, 71])], "image.png", { type: "" })
  expect(await encodeAttachment(file)).toMatchObject({ name: "image.png", mime: "image/png", uri: expect.stringMatching(/^data:image\/png;base64,/) })
  expect(attachmentMime("shot.JPG", "application/octet-stream")).toBe("image/jpeg")
  expect(attachmentMime("clip.webp", "")).toBe("image/webp")
  expect(attachmentMime("notes.txt", "")).toBe("application/octet-stream")
  expect(attachmentMime("image.png", "image/avif")).toBe("image/avif")
  expect(attachmentIsImage({ name: "a.gif", mime: "application/octet-stream" })).toBe(true)
  expect(attachmentIsImage({ name: "a.pdf", mime: "application/pdf" })).toBe(false)
  expect(attachmentIsImage({ name: "photo", mime: "image/heic" })).toBe(true)
})

test("a browser clipboard file without an extension or image type still previews its PNG bytes, not a pasted path", async () => {
  const file = new File([Uint8Array.of(137, 80, 78, 71, 13, 10, 26, 10)], "clipboard", { type: "application/octet-stream" })
  const image = await encodeAttachment(file)
  expect(attachmentIsImage(image)).toBe(true)
  expect(image.uri).toBe("data:image/png;base64,iVBORw0KGgo=")
  expect(attachmentIsImage(await encodeAttachment(new File(["/tmp/image.png"], "clipboard")))).toBe(false)
})
