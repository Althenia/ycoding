import { expect, test } from "bun:test"
import { artifactBlob, artifactPositionKey, classifyArtifactError, positionBook, type ArtifactReader } from "./artifact"

const owner = "ses_owner"
const artifactID = `task:${owner}:notes`
const revisionOf = (bytes: Uint8Array) => `v1:${bytes.length}:${bytes.reduce((sum, byte) => (sum * 31 + byte) % 1_000_003, 7)}`

function owningRuntime(session: string, bytes: Uint8Array): ArtifactReader {
  const revision = revisionOf(bytes)
  return async (offset, length, _signal, expected) => {
    if (session !== owner && session !== "ses_parent") throw new Error("Artifact not allowed")
    if (expected !== undefined && expected !== revision) throw new Error("Artifact revision changed")
    return { size: bytes.length, data: bytes.slice(offset, offset + length), revision, mime: "text/plain" }
  }
}

const scope = (session: string) => ({ deviceID: "dev_1", sessionID: session, ownerSessionID: owner, artifactID })
const text = new TextEncoder().encode("0123456789abcdef")
const signal = new AbortController().signal

test("a synthetic task file keeps its reading position across Board, Focus and Timeline and a reconnect while the revision is unchanged", async () => {
  const positions = positionBook()
  const key = artifactPositionKey(scope(owner))
  const before = owningRuntime(owner, text)
  const head = await before(0, 0, signal)
  positions.remember(key, head.revision!, 8)

  for (const tab of ["board", "focus", "timeline"]) {
    expect(positions.recall(artifactPositionKey(scope(owner)), head.revision!), tab).toBe(8)
  }

  const after = owningRuntime(owner, text)
  const resumed = await after(0, 0, signal, head.revision)
  expect(resumed.revision).toBe(head.revision!)
  expect(positions.recall(key, resumed.revision!)).toBe(8)
  expect(await (await artifactBlob(after, "text/plain", signal, text.length, head.revision)).text()).toBe("0123456789abcdef")
})

test("a changed task file refuses the old revision and discards the saved position", async () => {
  const positions = positionBook()
  const key = artifactPositionKey(scope(owner))
  const head = await owningRuntime(owner, text)(0, 0, signal)
  positions.remember(key, head.revision!, 8)

  const changed = owningRuntime(owner, new TextEncoder().encode("ZZZZZZZZZZZZZZZZ"))
  const failure = await changed(8, 8, signal, head.revision).then(() => undefined, reason => reason)
  expect(classifyArtifactError(failure).kind).toBe("changed")
  const next = await changed(0, 0, signal)
  expect(positions.recall(key, next.revision!)).toBeUndefined()
  expect(positions.recall(key, head.revision!)).toBeUndefined()
})

test("a session outside the owner's grant is denied and positions never cross sessions, owners or devices", async () => {
  const stranger = owningRuntime("ses_stranger", text)
  const failure = await stranger(0, 0, signal).then(() => undefined, reason => reason)
  expect(classifyArtifactError(failure).kind).toBe("denied")

  const positions = positionBook()
  positions.remember(artifactPositionKey(scope(owner)), "r1", 5)
  expect(positions.recall(artifactPositionKey(scope("ses_stranger")), "r1")).toBeUndefined()
  expect(positions.recall(artifactPositionKey({ ...scope(owner), ownerSessionID: "ses_other" }), "r1")).toBeUndefined()
  expect(positions.recall(artifactPositionKey({ ...scope(owner), deviceID: "dev_2" }), "r1")).toBeUndefined()
  expect(positions.recall(artifactPositionKey(scope(owner), "sub/file.txt"), "r1")).toBeUndefined()
  expect(positions.recall(artifactPositionKey(scope(owner)), "r1")).toBe(5)
})
