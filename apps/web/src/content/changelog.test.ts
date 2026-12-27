import { describe, expect, test } from "bun:test"
import { RELEASES, changeTagCounts, releaseYears } from "./changelog"

const tags = ["Added", "Changed", "Fixed"] as const

describe("release entries", () => {
  test("lists the current releases newest first", async () => {
    const versions = RELEASES.map((entry) => entry.version)
    expect(versions).toEqual(["0.4.3-alpha.3", "0.4.3-alpha.2", "0.4.3-alpha.1", "0.4.6", "0.4.5", "0.4.4", "0.4.3", "0.4.2", "0.4.1", "0.4.0", "0.3.9", "0.3.8", "0.3.7", "0.3.6", "0.3.5", "0.3.4", "0.3.3", "0.3.2", "0.3.1", "0.3.0", "0.2.3", "0.2.2", "0.2.1", "0.2.0", "0.1.4", "0.1.3", "0.1.2", "0.1.1", "0.1.0"])
    expect(releaseYears(RELEASES)).toEqual(["2026"])
    const directory = new URL("../../../../docs/releases/", import.meta.url)
    const notes = Array.from(new Bun.Glob("v*.md").scanSync(Bun.fileURLToPath(directory)))
    expect(notes.sort()).toEqual(versions.map((version) => `v${version}.md`).sort())
    for (const entry of RELEASES) {
      const text = await Bun.file(new URL(`v${entry.version}.md`, directory)).text()
      expect(text).toStartWith(`# YCoding v${entry.version}\n`)
      expect(entry.title.trim()).not.toBe("")
      expect(entry.date).toMatch(/^\d{4}-\d{2}-\d{2}$/)
      const changes = text.split(/^## /m).flatMap((section) => {
        const tag = tags.find((tag) => section.startsWith(`${tag}\n`))
        return tag ? Array.from(section.matchAll(/^- (.+)$/gm), (match) => ({ tag, text: match[1]! })) : []
      })
      expect(changes.length).toBeGreaterThan(0)
      const extra = [["Known problems", "Known problem"], ["Not tested in this release", "Not tested in this release"]].flatMap(([heading, label]) =>
        text.split(/^## /m).filter((section) => section.startsWith(`${heading}\n`)).flatMap((section) =>
          Array.from(section.matchAll(/^- (.+)$/gm), (match) => ({ tag: "Changed" as const, text: `${label}: ${match[1]!}` })),
        ),
      )
      expect(entry.changes).toEqual([...changes, ...extra])
      expect(entry.tags).toEqual([...new Set(changes.map((change) => change.tag))])
    }
  })

  test("counts the changes by category", () => {
    expect(changeTagCounts(RELEASES)).toEqual({ Added: 99, Changed: 225, Fixed: 227 })
  })

  test("the opt-in Mac and Linux alpha lists both platforms and pins its installer", async () => {
    const note = await Bun.file(new URL("../../../../docs/releases/v0.4.3-alpha.3.md", import.meta.url)).text()
    const entry = RELEASES[0]!
    expect(entry.version).toBe("0.4.3-alpha.3")
    expect(entry.date).toBe("2026-12-27")
    expect(entry.title).toStartWith("Pre-release: ")
    for (const name of ["Apple Silicon", "Linux x64"]) {
      expect(note).toContain(name)
      expect(entry.title).toContain(name)
    }
    expect(note).toContain("v0.4.3-alpha.3/script/install.sh | YCODING_VERSION=0.4.3-alpha.3 sh")
    expect(note).not.toContain("0.4.7")
  })

  test("the opt-in Ubuntu alpha identifies the Linux requirements and the exact download", async () => {
    const note = await Bun.file(new URL("../../../../docs/releases/v0.4.3-alpha.2.md", import.meta.url)).text()
    const entry = RELEASES.find((release) => release.version === "0.4.3-alpha.2")!
    expect(entry.version).toBe("0.4.3-alpha.2")
    expect(entry.title).toStartWith("Pre-release: ")
    for (const text of [note, entry.changes.map((change) => change.text).join("\n")]) {
      expect(text).toContain("Linux x64")
      expect(text).toContain("AVX")
      expect(text).toContain("glibc 2.38 or newer")
    }
    expect(note).toContain("ycoding-0.4.3-alpha.2-linux-x64.tar.gz")
    expect(note).toContain("ycoding-0.4.3-alpha.2-checksums.txt")
    expect(note).toContain("ycoding-native --standalone")
    expect(note).not.toContain("0.4.7")
  })

  test("leaves no placeholder in the 0.4.3-alpha.2 note or its changelog entry", async () => {
    const note = await Bun.file(new URL("../../../../docs/releases/v0.4.3-alpha.2.md", import.meta.url)).text()
    const entry = RELEASES.find((release) => release.version === "0.4.3-alpha.2")!
    for (const text of [note, entry.title, ...entry.changes.map((change) => change.text)]) {
      expect(text).not.toMatch(/\[(?:blank|tbd|todo|fill|xxx)\b|\b(?:TBD|TODO|XXX)\b/i)
    }
  })

  test("records the expected UTC release date for 0.4.0", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.0")?.date).toBe("2026-12-19")
  })

  test("records the expected UTC release date for 0.4.1", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.1")?.date).toBe("2026-12-21")
  })

  test("records the expected UTC release date for 0.4.2", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.2")?.date).toBe("2026-12-22")
  })

  test("records the expected UTC release date for 0.4.3", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.3")?.date).toBe("2026-12-23")
  })

  test("records the expected UTC release date for 0.4.4", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.4")?.date).toBe("2026-12-23")
  })

  test("records the expected UTC release date for 0.4.5", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.5")?.date).toBe("2026-12-24")
  })

  test("records the expected UTC release date for 0.4.3-alpha.1", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.3-alpha.1")?.date).toBe("2026-12-26")
  })

  test("records the expected UTC release date for 0.4.6", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.6")?.date).toBe("2026-12-24")
  })

  test("records the expected UTC release date for 0.4.3-alpha.2", () => {
    expect(RELEASES.find((entry) => entry.version === "0.4.3-alpha.2")?.date).toBe("2026-12-26")
  })
})
