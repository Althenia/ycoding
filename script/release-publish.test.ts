import { afterEach, expect, test } from "bun:test"
import { createHash } from "node:crypto"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { publish, type Manifest } from "./release-publish"

type Asset = { id: number; name: string; state: "uploaded" | "starter"; content: Uint8Array; digest?: string | null }
type Fault = "reject" | "applied-reject" | "starter" | "corrupt"
type Call = { method: string; path: string; name?: string; makeLatest?: unknown }

const repository = "example/ycoding"
const tag = "v0.12.0"
const releaseID = 42
const otherID = 41
const temporary: string[] = []
const servers: Array<{ stop: (force: boolean) => unknown }> = []

afterEach(async () => {
  await Promise.all(servers.splice(0).map((server) => server.stop(true)))
  await Promise.all(temporary.splice(0).map((directory) => rm(directory, { recursive: true, force: true })))
})

const sha256 = (content: Uint8Array) => createHash("sha256").update(content).digest("hex")
const bytes = (text: string) => new TextEncoder().encode(text)
const byText = (left: string, right: string) => (left < right ? -1 : left > right ? 1 : 0)

function github(
  options: {
    readonly assets: ReadonlyArray<{ name: string; content: string; state?: Asset["state"] }>
    readonly fault?: (call: Call) => Fault | undefined
    readonly digests?: "present" | "null"
    readonly latestTag?: string
    readonly latest?: () => number
    readonly tag?: string
    readonly draft?: boolean
    readonly list?: (release: ReturnType<typeof releaseRecord>) => unknown
  } = { assets: [] },
) {
  let nextID = 1000
  const calls: Call[] = []
  const release = {
    id: releaseID,
    tag_name: options.tag ?? tag,
    name: "YCoding 0.11.0",
    body: "old notes",
    draft: options.draft ?? false,
    prerelease: false,
  }
  const assets = new Map<number, Asset>(
    options.assets.map((asset, index) => [
      index + 1,
      { id: index + 1, name: asset.name, state: asset.state ?? "uploaded", content: bytes(asset.content) },
    ]),
  )
  let latest = options.latestTag ? otherID : releaseID
  const view = (asset: Asset) => ({
    id: asset.id,
    name: asset.name,
    state: asset.state,
    size: asset.content.byteLength,
    digest: options.digests === "null" ? null : `sha256:${sha256(asset.content)}`,
    browser_download_url: `https://example.invalid/${asset.name}`,
  })
  const releaseView = () => ({ ...release, assets: [...assets.values()].map(view) })
  const named = (name: string) => [...assets.values()].find((asset) => asset.name === name)
  const server = Bun.serve({
    port: 0,
    async fetch(request) {
      const url = new URL(request.url)
      const route = url.pathname.replace(`/repos/${repository}`, "")
      const parsed: unknown = request.method === "PATCH" ? await request.json() : undefined
      const body = new Map<string, unknown>(typeof parsed === "object" && parsed !== null ? Object.entries(parsed) : [])
      const call: Call = {
        method: request.method,
        path: route,
        makeLatest: body.get("make_latest"),
        name:
          url.searchParams.get("name") ??
          ((value) => (typeof value === "string" ? value : undefined))(body.get("name")),
      }
      calls.push(call)
      const fault = options.fault?.(call)
      if (fault === "reject") return new Response("injected failure", { status: 500 })
      if (request.method === "GET" && route === `/releases/tags/${release.tag_name}` && !release.draft) return Response.json(releaseView())
      if (request.method === "GET" && route === "/releases") {
        const records = options.list ? options.list(releaseRecord(release)) : [releaseView()]
        return Response.json(Array.isArray(records) ? records.slice((Number(url.searchParams.get("page") ?? 1) - 1) * 100, Number(url.searchParams.get("page") ?? 1) * 100) : records)
      }
      if (request.method === "GET" && route === `/releases/${releaseID}`) return Response.json(releaseView())
      if (request.method === "GET" && route === "/releases/latest") {
        const id = options.latest?.() ?? latest
        return Response.json({ ...releaseView(), id, tag_name: id === otherID ? options.latestTag ?? "v0.12.2" : release.tag_name })
      }
      if (request.method === "GET" && route === `/releases/${releaseID}/assets`)
        return Response.json(
          url.searchParams.get("page") === "1" || !url.searchParams.get("page") ? [...assets.values()].map(view) : [],
        )
      const assetRoute = /^\/releases\/assets\/(\d+)$/.exec(route)
      if (assetRoute) {
        const asset = assets.get(Number(assetRoute[1]))
        if (!asset) return new Response("missing", { status: 404 })
        if (request.method === "GET")
          return request.headers.get("accept") === "application/octet-stream"
            ? new Response(asset.content)
            : Response.json(view(asset))
        if (request.method === "DELETE") {
          assets.delete(asset.id)
          return fault === "applied-reject"
            ? new Response("lost", { status: 502 })
            : new Response(null, { status: 204 })
        }
        if (request.method === "PATCH") {
          const name = String(body.get("name"))
          if (named(name) && named(name)!.id !== asset.id) return new Response("exists", { status: 422 })
          asset.name = name
          if (fault === "corrupt") asset.content = bytes("tampered")
          return fault === "applied-reject" ? new Response("lost", { status: 502 }) : Response.json(view(asset))
        }
      }
      if (request.method === "POST" && route === `/releases/${releaseID}/assets`) {
        const name = url.searchParams.get("name")!
        if (named(name)) return new Response("exists", { status: 422 })
        const content = new Uint8Array(await request.arrayBuffer())
        const stored: Asset = {
          id: nextID++,
          name,
          state: fault === "starter" ? "starter" : "uploaded",
          content: fault === "corrupt" ? bytes("tampered") : content,
        }
        assets.set(stored.id, stored)
        if (fault === "applied-reject" || fault === "starter") return new Response("upstream failure", { status: 502 })
        return Response.json(view(stored), { status: 201 })
      }
      if (request.method === "PATCH" && route === `/releases/${releaseID}`) {
        Object.assign(release, {
          ...(body.get("name") === undefined ? {} : { name: body.get("name") }),
          ...(body.get("body") === undefined ? {} : { body: body.get("body") }),
          ...(body.get("draft") === undefined ? {} : { draft: body.get("draft") }),
          ...(body.get("prerelease") === undefined ? {} : { prerelease: body.get("prerelease") }),
        })
        if (body.get("make_latest") === "true") latest = releaseID
        return fault === "applied-reject" ? new Response("lost", { status: 502 }) : Response.json(releaseView())
      }
      if (request.method === "PATCH" && route === `/releases/${otherID}`) {
        if (body.get("make_latest") === "true") latest = otherID
        return Response.json({ id: otherID })
      }
      return new Response("unhandled", { status: 404 })
    },
  })
  servers.push(server)
  const base = `http://127.0.0.1:${server.port}`
  return {
    calls,
    release,
    assets,
    names: () => Object.fromEntries([...assets.values()].map((asset) => [asset.name, asset.id])),
    mutations: () => calls.filter((call) => call.method !== "GET"),
    latest: async () => (await fetch(`${base}/repos/${repository}/releases/latest`)).json(),
    base,
  }
}

function releaseRecord(release: { id: number; tag_name: string; name: string; body: string; draft: boolean; prerelease: boolean }) {
  return { ...release }
}

const original = [
  { name: "ycoding-0.11.0-darwin-arm64.tar.gz", content: "old darwin" },
  { name: "ycoding-0.11.0-checksums.txt", content: "old sums" },
  { name: "LICENSE", content: "license" },
]

async function files(entries: ReadonlyArray<{ name: string; content: string }>) {
  const root = await mkdtemp(path.join(os.tmpdir(), "ycoding-release-publish-"))
  temporary.push(root)
  await Promise.all(entries.map((entry) => writeFile(path.join(root, entry.name), entry.content)))
  return { root, paths: entries.map((entry) => path.join(root, entry.name)) }
}

const replacement = [
  { name: "ycoding-0.11.0-darwin-arm64.tar.gz", content: "new darwin" },
  { name: "ycoding-0.11.0-checksums.txt", content: "new sums" },
  { name: "LICENSE", content: "license 2" },
]

async function run(server: ReturnType<typeof github>, entries = replacement, runID = "77-1") {
  const local = await files(entries)
  const manifestPath = path.join(local.root, "manifest.json")
  const result = await publish({
    apiURL: server.base,
    uploadURL: server.base,
    token: "test-token",
    repository,
    tag: server.release.tag_name,
    title: "YCoding 0.11.0",
    notes: "new notes",
    run: runID,
    files: local.paths,
    manifest: manifestPath,
  })
  const manifest: Manifest = await Bun.file(manifestPath).json()
  return { result, manifest }
}

const originalIDs: Record<string, number> = {
  "ycoding-0.11.0-darwin-arm64.tar.gz": 1,
  "ycoding-0.11.0-checksums.txt": 2,
  LICENSE: 3,
}

function expectOriginalPublicNames(server: ReturnType<typeof github>) {
  const names = server.names()
  for (const [name, id] of Object.entries(originalIDs)) expect(names[name]).toBe(id)
}

test("a failed staged upload leaves public names unchanged and removes the staged assets", async () => {
  const server = github({
    assets: original,
    fault: (call) => (call.method === "POST" && call.name?.endsWith("checksums.txt") ? "reject" : undefined),
  })
  const { result, manifest } = await run(server)
  expect(result.status).toBe("restored")
  expectOriginalPublicNames(server)
  expect(Object.keys(server.names()).filter((name) => name.startsWith("staged-"))).toEqual([])
  expect(server.mutations().some((call) => call.method === "PATCH")).toBe(false)
  expect(manifest.status).toBe("restored")
})

test("a staged digest mismatch blocks every rename", async () => {
  const server = github({
    assets: original,
    fault: (call) => (call.method === "POST" && call.name?.endsWith("darwin-arm64.tar.gz") ? "corrupt" : undefined),
  })
  const { result } = await run(server)
  expect(result.status).toBe("restored")
  expectOriginalPublicNames(server)
  expect(server.mutations().some((call) => call.method === "PATCH")).toBe(false)
})

test("without a reported digest the staged bytes are downloaded and a mismatch blocks every rename", async () => {
  const server = github({
    assets: original,
    digests: "null",
    fault: (call) => (call.method === "POST" && call.name?.endsWith("LICENSE") ? "corrupt" : undefined),
  })
  const { result } = await run(server)
  expect(result.status).toBe("restored")
  expectOriginalPublicNames(server)
  expect(server.calls.some((call) => call.method === "GET" && /^\/releases\/assets\/\d+$/.test(call.path))).toBe(true)
  expect(server.mutations().some((call) => call.method === "PATCH")).toBe(false)
})

test("a verified swap points every public name at a new asset, renames the checksums last and retains prior assets", async () => {
  const server = github({ assets: original, digests: "null" })
  const { result, manifest } = await run(server)
  expect(result.status).toBe("published")
  const names = server.names()
  for (const entry of replacement) {
    const asset = server.assets.get(names[entry.name]!)!
    expect(new TextDecoder().decode(asset.content)).toBe(entry.content)
    expect(names[`prior-77-1-${entry.name}`]).toBe(originalIDs[entry.name])
  }
  const publicRenames = server.calls.filter(
    (call) => call.method === "PATCH" && call.path.startsWith("/releases/assets/") && !call.name?.startsWith("prior-"),
  )
  expect(publicRenames.at(-1)?.name).toBe("ycoding-0.11.0-checksums.txt")
  expect(server.release).toMatchObject({ name: "YCoding 0.11.0", body: "new notes", draft: false, prerelease: false })
  expect(manifest.status).toBe("published")
  expect(manifest.final.map((asset) => asset.name).toSorted(byText)).toEqual(
    [...replacement.map((entry) => entry.name), ...replacement.map((entry) => `prior-77-1-${entry.name}`)].toSorted(
      byText,
    ),
  )
  expect(manifest.original.map((asset) => asset.id).toSorted((left, right) => left - right)).toEqual([1, 2, 3])
})

test("the publication command selects Latest only for stable Rust at least as new as the current Rust release", () => {
  const cases = [
    ["v0.13.1", "v0.12.2", "true"],
    ["v0.13.1", "v0.13.1", "true"],
    ["v0.13.10", "v0.13.2", "true"],
    ["v0.13.2", "v0.13.10", "false"],
    ["v0.12.2", "v0.13.1", "false"],
    ["v0.14.0-beta.1", "v0.13.1", "false"],
    ["desktop-v0.14.0", "v0.13.1", "false"],
  ] as const
  for (const [tag, latest, expected] of cases) {
    const result = Bun.spawnSync([process.execPath, path.join(import.meta.dir, "release-publish.ts"), "latest", tag, latest])
    expect(result.exitCode).toBe(0)
    expect(result.stdout.toString().trim()).toBe(expected)
  }
})

test("a verified Rust release replaces the Bun release as GitHub Latest", async () => {
  const server = github({ assets: original, tag: "v0.13.1", latestTag: "v0.12.2" })
  const { result } = await run(server)
  expect(result.status).toBe("published")
  expect(server.release).toMatchObject({ draft: false, prerelease: false, tag_name: "v0.13.1" })
  expect(await server.latest()).toMatchObject({ id: releaseID, tag_name: "v0.13.1" })
})

test("repairing a historical Bun or older Rust release keeps the newer Rust release as Latest", async () => {
  for (const [tag, assets, successor] of [["v0.12.2", original, replacement], ["v0.13.0", oldRust, appleSilicon]] as const) {
    const server = github({ assets, tag, latestTag: "v0.13.1" })
    const { result } = await run(server, successor)
    expect(result.status).toBe("published")
    expect(await server.latest()).toMatchObject({ id: otherID, tag_name: "v0.13.1" })
    expect(server.mutations().some((call) => call.makeLatest === "true")).toBe(false)
  }
})

test("a Rust prerelease stays out of Latest when its assets are repaired", async () => {
  const server = github({ assets: original, tag: "v0.14.0-beta.1", latestTag: "v0.13.1" })
  const { result } = await run(server)
  expect(result.status).toBe("published")
  expect(server.release.prerelease).toBe(true)
  expect(await server.latest()).toMatchObject({ id: otherID, tag_name: "v0.13.1" })
})

test("a lost Latest update response is reconciled without issuing a second update", async () => {
  const server = github({
    assets: original,
    tag: "v0.13.1",
    latestTag: "v0.12.2",
    fault: (call) => call.makeLatest === "true" ? "applied-reject" : undefined,
  })
  const { result } = await run(server)
  expect(result.status).toBe("published")
  expect(await server.latest()).toMatchObject({ id: releaseID, tag_name: "v0.13.1" })
  expect(server.mutations().filter((call) => call.makeLatest === "true")).toHaveLength(1)
})

test("a rename failure restores every public name to its original asset", async () => {
  const server = github({
    assets: original,
    fault: (call) =>
      call.method === "PATCH" && call.name === "LICENSE" && Number(call.path.split("/").at(-1)) >= 1000
        ? "reject"
        : undefined,
  })
  const { result, manifest } = await run(server)
  expect(result.status).toBe("restored")
  expectOriginalPublicNames(server)
  expect(Object.keys(server.names()).some((name) => name.startsWith("prior-"))).toBe(false)
  expect(manifest.status).toBe("restored")
})

test("an upload whose response is lost is reconciled from the release instead of being uploaded again", async () => {
  const server = github({
    assets: original,
    fault: (call) => (call.method === "POST" && call.name?.endsWith("LICENSE") ? "applied-reject" : undefined),
  })
  const { result } = await run(server)
  expect(result.status).toBe("published")
  expect(server.calls.filter((call) => call.method === "POST" && call.name?.endsWith("LICENSE"))).toHaveLength(1)
})

test("an upload left incomplete by the service is not replayed and blocks every rename", async () => {
  const server = github({
    assets: original,
    fault: (call) => (call.method === "POST" && call.name?.endsWith("LICENSE") ? "starter" : undefined),
  })
  const { result, manifest } = await run(server)
  expect(result.status).toBe("restored")
  expectOriginalPublicNames(server)
  expect(server.calls.filter((call) => call.method === "POST" && call.name?.endsWith("LICENSE"))).toHaveLength(1)
  expect(server.mutations().some((call) => call.method === "PATCH")).toBe(false)
  expect(manifest.error).toContain("LICENSE")
})

test("a rename whose response is lost is reconciled from the asset instead of being sent again", async () => {
  const server = github({
    assets: original,
    fault: (call) => (call.method === "PATCH" && call.name === "LICENSE" ? "applied-reject" : undefined),
  })
  const { result } = await run(server)
  expect(result.status).toBe("published")
  expect(server.calls.filter((call) => call.method === "PATCH" && call.name === "LICENSE")).toHaveLength(1)
})

test("a failed restoration is reported unrestored with the exact public names left in place", async () => {
  const server = github({
    assets: original,
    fault: (call) =>
      call.method === "PATCH" &&
      (call.name === "LICENSE" || call.name === "ycoding-0.11.0-darwin-arm64.tar.gz") &&
      server.calls.filter((entry) => entry.method === "PATCH" && entry.name === "LICENSE").length > 0
        ? "reject"
        : undefined,
  })
  const { result, manifest } = await run(server)
  expect(result.status).toBe("unrestored")
  expect(manifest.status).toBe("unrestored")
  expect(manifest.final.length).toBeGreaterThan(0)
  for (const asset of manifest.final) expect(server.names()[asset.name]).toBe(asset.id)
  expect(manifest.error).toBeDefined()
})

test("a failed metadata update restores the original public names", async () => {
  const server = github({
    assets: original,
    fault: (call) =>
      call.method === "PATCH" && call.path === `/releases/${releaseID}` && call.name === "YCoding 0.11.0"
        ? "reject"
        : undefined,
  })
  const { result } = await run(server)
  expect(result.status).toBe("restored")
  expectOriginalPublicNames(server)
  expect(server.release.body).toBe("old notes")
})

test("a final verification failure restores the original assets and metadata", async () => {
  const server = github({ assets: original, tag: "v0.13.1", latestTag: "v0.12.2", latest: () => otherID })
  const { result, manifest } = await run(server)
  expect(result.status).toBe("restored")
  expectOriginalPublicNames(server)
  expect(server.release).toMatchObject({ name: "YCoding 0.11.0", body: "old notes" })
  expect(manifest.error).toMatch(/latest/i)
  expect(await server.latest()).toMatchObject({ id: otherID, tag_name: "v0.12.2" })
})

test("a public asset that no longer matches its verified digest after the swap restores the original assets", async () => {
  const server = github({
    assets: original,
    tag: "v0.13.1",
    latestTag: "v0.12.2",
    fault: (call) =>
      call.method === "PATCH" && call.name === "LICENSE" && Number(call.path.split("/").at(-1)) >= 1000
        ? "corrupt"
        : undefined,
  })
  const { result, manifest } = await run(server)
  expect(result.status).toBe("restored")
  expectOriginalPublicNames(server)
  expect(server.release).toMatchObject({ name: "YCoding 0.11.0", body: "old notes" })
  expect(manifest.error).toContain("LICENSE")
  expect(server.mutations().some((call) => call.makeLatest === "true")).toBe(false)
  expect(await server.latest()).toMatchObject({ id: otherID, tag_name: "v0.12.2" })
})

test("another replacement retains both generations of prior assets", async () => {
  const server = github({ assets: active })
  const original = server.names()
  const first = await run(server, incoming)
  expect(first.result.status).toBe("published")
  const next = fullRelease("second successor")
  const second = await run(server, next, "78-1")
  expect(second.result.status).toBe("published")
  const names = server.names()
  expect(Object.keys(names)).toHaveLength(next.length * 3)
  for (const asset of next) {
    expect(names[`prior-77-1-${asset.name}`]).toBe(original[asset.name])
    expect(names[`prior-78-1-${asset.name}`]).toBe(first.manifest.staged.find((entry) => entry.name === asset.name)?.id)
    expect(server.assets.get(names[asset.name]!)?.content).toEqual(bytes(asset.content))
  }
  expect(server.mutations().some((call) => call.method === "DELETE")).toBe(false)
})

test("leftover staged assets from an earlier run stop publication before any change", async () => {
  const server = github({ assets: [...original, { name: "staged-76-1-LICENSE", content: "earlier" }] })
  const { result, manifest } = await run(server)
  expect(result.status).toBe("refused")
  expect(server.mutations()).toEqual([])
  expect(manifest.error).toContain("staged-76-1-LICENSE")
})

const publicChecksums = "ycoding-0.12.0-checksums.txt"
function fullRelease(label: string, version = "0.12.0", arm64Only = false) {
  const covered = [`ycoding-${version}-darwin-arm64.tar.gz`,
    ...(arm64Only ? [] : [`ycoding-${version}-darwin-x64.tar.gz`, `ycoding-${version}-linux-x64.tar.gz`, `ycoding-${version}-windows-x64.zip`]),
    `YCoding-Desktop-v${version}-darwin-arm64.zip`, "LICENSE", "NOTICE"].map((name) => ({ name, content: `${label}: ${name}\n` }))
  return [...covered, { name: `v${version}.md`, content: `${label}: release notes\n` }, {
    name: `ycoding-${version}-checksums.txt`, content: covered.map(({ name, content }) => `${sha256(bytes(content))}  ${name}\n`).join(""),
  }]
}

const active = fullRelease("active")
const incoming = fullRelease("successor")
const historical = fullRelease("historical").map((asset) => ({ ...asset, name: `prior-44881817344-1-${asset.name}` }))

function snapshot(server: ReturnType<typeof github>) {
  return [...server.assets.values()].map((asset) => ({ id: asset.id, name: asset.name, digest: `sha256:${sha256(asset.content)}` }))
}

const oldRust = fullRelease("published", "0.13.0")
const appleSilicon = fullRelease("candidate", "0.13.0", true)

test("successive combined replacements retain both archives and swap the shared manifest last", async () => {
  const version = "0.1.2"
  const server = github({ tag: `v${version}`, assets: fullRelease("existing", version, true), latestTag: "v0.1.1" })
  for (const runID of ["77-1", "78-1"]) {
    const before = snapshot(server)
    const successor = fullRelease(runID, version, true)
    const { result, manifest } = await run(server, successor, runID)
    expect(result.status, manifest.error).toBe("published")
    expect(manifest.renames.at(-1)?.to).toBe(`ycoding-${version}-checksums.txt`)
    expect(snapshot(server).slice(0, before.length)).toEqual(before.map((asset) =>
      asset.name.startsWith("prior-") ? asset : { ...asset, name: `prior-${runID}-${asset.name}` }))
    expect(snapshot(server).slice(before.length).map((asset) => asset.name)).toEqual(successor.map((asset) => asset.name))
  }
  expect(server.mutations().some((call) => call.method === "DELETE")).toBe(false)
})

test("draft lookup publishes a complete Apple Silicon release and preserves existing assets", async () => {
  const existing = fullRelease("existing", "0.14.0", true)
  const successor = fullRelease("new", "0.14.0", true)
  const server = github({ tag: "v0.14.0", draft: true, assets: existing, latestTag: "v0.13.1" })
  const before = snapshot(server)
  expect((await run(server, successor)).result.status).toBe("published")
  expect(snapshot(server).slice(0, before.length)).toEqual(before.map((asset) => ({ ...asset, name: `prior-77-1-${asset.name}` })))
  expect(await server.latest()).toMatchObject({ id: releaseID })
  expect(server.calls.some((call) => call.path.startsWith("/releases/tags/"))).toBe(false)
})

test("draft lookup scans later pages and reconciles a lost metadata response without replay", async () => {
  const server = github({ tag: "v0.14.0", draft: true, assets: [], latestTag: "v0.13.1",
    list: (release) => [...Array.from({ length: 100 }, (_, i) => ({ ...release, id: i + 100, tag_name: `v1.0.${i}` })), release],
    fault: (call) => call.method === "PATCH" && call.path === `/releases/${releaseID}` && call.name ? "applied-reject" : undefined,
  })
  expect((await run(server, fullRelease("new", "0.14.0", true))).result.status).toBe("published")
  expect(server.mutations().filter((call) => call.path === `/releases/${releaseID}` && call.name)).toHaveLength(1)
  expect(server.calls.filter((call) => call.method === "GET" && call.path === "/releases")).toHaveLength(2)
})

test.each(["missing", "duplicate", "invalid", "invalid metadata", "failed"])("draft lookup rejects %s release lists before mutation", async (kind) => {
  const server = github({ tag: "v0.14.0", draft: true, assets: [], latestTag: "v0.13.1",
    list: (release) => kind === "missing" ? [] : kind === "duplicate" ? [release, { ...release, id: 99 }] : kind === "invalid" ? [{ id: 1 }] : kind === "invalid metadata" ? [{ ...release, draft: null }] : [release],
    fault: (call) => kind === "failed" && call.method === "GET" && call.path === "/releases" ? "reject" : undefined,
  })
  const error = await run(server, []).then(() => undefined, (error: unknown) => error)
  expect(error).toBeInstanceOf(Error)
  expect(server.calls.some((call) => call.path === "/releases")).toBe(true)
  expect(server.mutations()).toEqual([])
})

test("draft lookup restores draft metadata and assets after verification fails", async () => {
  const server = github({ tag: "v0.14.0", draft: true, assets: original, latestTag: "v0.13.1", latest: () => otherID })
  const before = snapshot(server)
  const releaseBefore = { ...server.release }
  expect((await run(server)).result.status).toBe("restored")
  expect(server.release).toEqual(releaseBefore)
  expect(snapshot(server)).toEqual(before)
})

test("tag publication archives all nine older Rust assets and does not move Latest backward", async () => {
  const server = github({ tag: "v0.13.0", assets: oldRust, latestTag: "v0.13.4" })
  const before = snapshot(server)
  expect((await run(server, appleSilicon)).result.status).toBe("published")
  const after = snapshot(server)
  expect(after.slice(0, 9)).toEqual(before.map((asset) => ({ ...asset, name: `prior-77-1-${asset.name}` })))
  expect(after.slice(9).map(({ name, digest }) => ({ name, digest }))).toEqual(appleSilicon.map(({ name, content }) => ({ name, digest: `sha256:${sha256(bytes(content))}` })))
  expect(server.release.tag_name).toBe("v0.13.0")
  expect(server.release.body).toBe("new notes")
  expect(await server.latest()).toMatchObject({ id: otherID, tag_name: "v0.13.4" })
  expect(server.mutations().filter((call) => call.path.startsWith("/releases/assets/")).at(-1)?.name).toBe("ycoding-0.13.0-checksums.txt")
  expect(server.mutations().some((call) => call.method === "DELETE")).toBe(false)
  expect((await run(server, fullRelease("next", "0.13.0", true), "78-1")).result.status).toBe("published")
  expect(snapshot(server).slice(0, 9)).toEqual(after.slice(0, 9))
})

test("a failed Apple Silicon replacement restores all nine old assets, metadata and Latest", async () => {
  let latestChanged = false
  let injectMismatch = true
  const server = github({ tag: "v0.13.0", assets: oldRust, latestTag: "v0.12.2", fault: (call) => {
    if (call.method === "PATCH" && call.path === `/releases/${releaseID}` && call.makeLatest === "true") latestChanged = true
    if (latestChanged && injectMismatch && call.method === "GET" && call.path === "/releases/latest") {
      injectMismatch = false
      return "reject"
    }
    return undefined
  } })
  const before = snapshot(server)
  const releaseBefore = { ...server.release }
  const { result } = await run(server, appleSilicon)
  expect(result.status).toBe("restored")
  expect(latestChanged).toBe(true)
  expect(snapshot(server)).toEqual(before)
  expect(server.release).toEqual(releaseBefore)
  expect(await server.latest()).toMatchObject({ id: otherID, tag_name: "v0.12.2" })
})

test.each(["incomplete", "mixed", "corrupt", "unexpected"])("tag publication rejects %s retained Rust asset sets before writing", async (kind) => {
  const prior = oldRust.map((asset) => ({ ...asset, name: `prior-76-1-${asset.name}` }))
  if (kind === "incomplete") prior.shift()
  if (kind === "mixed") prior[0]!.name = prior[0]!.name.replace("0.13.0", "0.13.4")
  if (kind === "corrupt") prior[0]!.content = "other archive bytes"
  if (kind === "unexpected") prior.push({ name: "prior-76-1-unknown.txt", content: "unknown" })
  const server = github({ tag: "v0.13.0", assets: [...oldRust, ...prior], latestTag: "v0.13.4" })
  expect((await run(server, appleSilicon)).result.status).toBe("refused")
  expect(server.mutations()).toEqual([])
})

test("a complete successor swaps nine public files and leaves the nine older backups untouched", async () => {
  const server = github({ assets: [...active, ...historical] })
  const before = snapshot(server)
  const { result, manifest } = await run(server, incoming)
  expect(result.status).toBe("published")
  const after = snapshot(server)
  expect(after).toHaveLength(27)
  expect(after.filter((asset) => asset.name.startsWith("prior-44881817344-1-"))).toEqual(before.slice(9))
  expect(after.filter((asset) => asset.name.startsWith("prior-77-1-"))).toEqual(before.slice(0, 9).map((asset) => ({ ...asset, name: `prior-77-1-${asset.name}` })))
  for (const file of incoming) {
    const asset = after.find((entry) => entry.name === file.name)
    expect(asset?.id).toBeGreaterThanOrEqual(1000)
    expect(asset?.digest).toBe(`sha256:${sha256(bytes(file.content))}`)
  }
  expect(server.mutations().filter((call) => call.method === "PATCH" && call.path.startsWith("/releases/assets/")).at(-1)?.name).toBe(publicChecksums)
  expect(manifest.final.map(({ id, name, digest }) => ({ id, name, digest }))).toEqual(after)
  expect(server.mutations().every((call) => !before.slice(9).some((asset) => call.path === `/releases/assets/${asset.id}`))).toBe(true)
})

test("a failed successor restores public IDs and digests without touching the older backups", async () => {
  const server = github({
    assets: [...active, ...historical],
    fault: (call) => call.method === "PATCH" && call.path === `/releases/${releaseID}` && call.name !== undefined ? "reject" : undefined,
  })
  const before = snapshot(server)
  const { result, manifest } = await run(server, incoming)
  expect(result.status).toBe("restored")
  expect(snapshot(server)).toEqual(before)
  expect(manifest.final.map(({ id, name, digest }) => ({ id, name, digest }))).toEqual(before)
  expect(server.mutations().every((call) => !before.slice(9).some((asset) => call.path === `/releases/assets/${asset.id}`))).toBe(true)
})

test("restoration reports a changed original digest even when the original names and IDs are restored", async () => {
  const server = github({
    assets: [...active, ...historical],
    fault: (call) => call.method === "PATCH" && call.name === "prior-77-1-LICENSE" ? "corrupt" : undefined,
  })
  const { result, manifest } = await run(server, incoming)
  expect(result.status).toBe("unrestored")
  expect(manifest.error).toContain("LICENSE")
})

test.each([
  ["an incomplete prior set", [...active, ...historical.slice(1)], incoming],
  ["a missing current asset", [...active.slice(1), ...historical], incoming],
  ["a same-run collision", [...active, ...historical.map((asset) => ({ ...asset, name: asset.name.replace("44881817344-1", "77-1") }))], incoming],
  ["a staged remainder", [...active, ...historical, { name: "staged-75-1-LICENSE", content: "staged" }], incoming],
  ["a non-uploaded prior file", [...active, ...historical.slice(1), { ...historical[0]!, state: "starter" as const }], incoming],
  ["public content that differs from the active checksums", [{ ...active[0]!, content: "mixed generation" }, ...active.slice(1), ...historical], incoming],
  ["prior content that differs from its own checksums", [...active, { ...historical[0]!, content: "mixed generation" }, ...historical.slice(1)], incoming],
  ["an incomplete successor", [...active, ...historical], incoming.slice(1)],
])("publication refuses %s before changing anything", async (_, assets, successor) => {
  const server = github({ assets })
  const before = snapshot(server)
  const { result } = await run(server, successor)
  expect(result.status).toBe("refused")
  expect(server.mutations()).toEqual([])
  expect(snapshot(server)).toEqual(before)
})
