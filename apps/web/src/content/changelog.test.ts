import { describe, expect, test } from "bun:test"
import { RELEASES, changeTagCounts, releaseYears } from "./changelog"

const tags = ["Added", "Changed", "Fixed"] as const

describe("release entries", () => {
  test("lists the current releases newest first", async () => {
    const versions = RELEASES.map((entry) => entry.version)
    expect(versions).toEqual(["0.5.0-beta.1", "0.5.0-alpha.9", "0.5.0-alpha.8", "0.5.0-alpha.7", "0.5.0-alpha.6", "0.5.0-alpha.5", "0.5.0-alpha.4", "0.5.0-alpha.3", "0.5.0-alpha.2", "0.5.0-alpha.1", "0.4.3-alpha.3", "0.4.3-alpha.2", "0.4.3-alpha.1", "0.4.6", "0.4.5", "0.4.4", "0.4.3", "0.4.2", "0.4.1", "0.4.0", "0.3.9", "0.3.8", "0.3.7", "0.3.6", "0.3.5", "0.3.4", "0.3.3", "0.3.2", "0.3.1", "0.3.0", "0.2.3", "0.2.2", "0.2.1", "0.2.0", "0.1.4", "0.1.3", "0.1.2", "0.1.1", "0.1.0"])
    expect(releaseYears(RELEASES)).toEqual(["2027", "2026"])
    const directory = new URL("../../../../docs/releases/", import.meta.url)
    const notes = Array.from(new Bun.Glob("v*.md").scanSync(Bun.fileURLToPath(directory)))
    expect(versions).not.toContain("0.5.0")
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
    const throughAlpha9 = RELEASES.filter((entry) => entry.version !== "0.5.0-beta.1")
    const throughAlpha8 = throughAlpha9.filter((entry) => entry.version !== "0.5.0-alpha.9")
    const throughAlpha7 = throughAlpha8.filter((entry) => entry.version !== "0.5.0-alpha.8")
    const throughAlpha6 = throughAlpha7.filter((entry) => entry.version !== "0.5.0-alpha.7")
    const throughAlpha5 = throughAlpha6.filter((entry) => entry.version !== "0.5.0-alpha.6")
    const throughAlpha4 = throughAlpha5.filter((entry) => entry.version !== "0.5.0-alpha.5")
    const throughAlpha3 = throughAlpha4.filter((entry) => entry.version !== "0.5.0-alpha.4")
    const prior = throughAlpha3.filter((entry) => !["0.5.0-alpha.2", "0.5.0-alpha.3"].includes(entry.version))
    expect(changeTagCounts(prior)).toEqual({ Added: 102, Changed: 234, Fixed: 247 })
    expect(changeTagCounts(throughAlpha3.slice(1))).toEqual({ Added: 104, Changed: 238, Fixed: 259 })
    expect(changeTagCounts(throughAlpha3)).toEqual({ Added: 105, Changed: 240, Fixed: 263 })
    expect(changeTagCounts(throughAlpha4)).toEqual({ Added: 109, Changed: 242, Fixed: 266 })
    expect(changeTagCounts(throughAlpha5)).toEqual({ Added: 112, Changed: 244, Fixed: 269 })
    expect(changeTagCounts(throughAlpha6)).toEqual({ Added: 118, Changed: 248, Fixed: 276 })
    expect(changeTagCounts(throughAlpha7)).toEqual({ Added: 120, Changed: 255, Fixed: 280 })
    expect(changeTagCounts(throughAlpha8)).toEqual({ Added: 123, Changed: 257, Fixed: 284 })
    expect(changeTagCounts(throughAlpha9)).toEqual({ Added: 124, Changed: 258, Fixed: 288 })
    expect(changeTagCounts(RELEASES)).toEqual({ Added: 143, Changed: 275, Fixed: 312 })
  })

  test.each([
    { version: "0.5.0-beta.1", date: "2027-01-02", terms: ["Grok 4.7", "Desktop", "xAI", "verification link and code", "ycoding update --version 0.5.0-beta.1"] },
    { version: "0.5.0-alpha.9", date: "2027-01-02", terms: ["Grok 4.7", "subscription-only", "Desktop", "microphone", "ycoding update --version 0.5.0-alpha.9"] },
    { version: "0.5.0-alpha.8", date: "2027-01-01", terms: ["Grok 4.7", "xhigh", "Antigravity ACP", "model.list", "ycoding update --version 0.5.0-alpha.8"] },
    { version: "0.5.0-alpha.7", date: "2027-01-01", terms: ["Team & shells", "Keep task", "full pane width", "Dock icon", "Antigravity ACP", "Interaction", "ycoding update --version 0.5.0-alpha.7"] },
    { version: "0.5.0-alpha.6", date: "2026-12-31", terms: ["Cue & Recall", "Harness²", "off by default", "Desktop", "Remove finished agents", "ycoding update --version 0.5.0-alpha.6"] },
    { version: "0.5.0-alpha.5", date: "2026-12-30", terms: ["MCP", "SKILL.md", "Interaction", "microphone", "background", "ycoding update --version 0.5.0-alpha.5"] },
    { version: "0.5.0-alpha.4", date: "2026-12-30", terms: ["Meetings", "YMinutes", "Thai", "acceptance criteria", /\bsubagents\b/i, "one hour", "ycoding update --version 0.5.0-alpha.4"] },
    { version: "0.5.0-alpha.3", date: "2026-12-29", terms: ["Steer current turn", "Voice Chat", "Approve all", "flags", "pending", "Interaction", "speaker", "ycoding update --version 0.5.0-alpha.3"] },
    { version: "0.5.0-alpha.2", date: "2026-12-29", terms: ["F2", "Ctrl+X", "F3", "Board", "Timeline", "F6", "draft", "Escape", "Undo", "Copy last", "ellipsis", "previews", "tool output", "reasoning"] },
  ])("Apple Silicon prerelease %p explains its controls and requires a pinned opt-in", async (item) => {
    const entry = RELEASES.find((release) => release.version === item.version)
    expect(entry?.title).toContain("Apple Silicon")
    const note = await Bun.file(new URL(`../../../../docs/releases/v${item.version}.md`, import.meta.url)).text()
    const intro = note.split("\n")[2]!
    expect(intro).toMatch(/^Pre-release for macOS on Apple Silicon only\. No Linux build\..*ycoding service stop.*closed store.*programs.*together/)
    expect(intro).toContain(`curl -fsSL https://raw.githubusercontent.com/Althenia/ycoding/v${item.version}/script/install.sh | YCODING_VERSION=${item.version} sh`)
    expect(intro.indexOf("closed store")).toBeLessThan(intro.indexOf("curl -fsSL"))
    expect(note).not.toMatch(/installed automatically|Linux x64|linux-x64|\/v0\.5\.0\/|YCODING_VERSION=0\.5\.0\s|\bLatest\b/)
    expect(note.match(/^## .+$/gm)).toEqual(["## Added", "## Changed", "## Fixed"])
    expect(entry!.version).toBe(item.version)
    expect(entry!.title).toStartWith("Pre-release: ")
    expect(entry!.date).toBe(item.date)
    for (const term of item.terms) {
      if (typeof term === "string") {
        expect(note).toContain(term)
        continue
      }
      expect(note).toMatch(term)
    }
    for (const change of entry!.changes) {
      expect(change.text.split(/\s+/).length).toBeLessThanOrEqual(20)
      expect(change.text).toEndWith(".")
    }
  })

  test("alpha.7 keeps its claims within the Mac preview", () => {
    const preview = RELEASES.find((entry) => entry.version === "0.5.0-alpha.7")!
    const listed = preview.changes.map((entry) => entry.text).join("\n")
    expect(listed).toContain("Team & shells")
    expect(listed).toContain("full pane width")
    expect(listed).toContain("Dock icon")
    expect(listed).toContain("changed-history error")
    expect(listed).toContain("Antigravity ACP")
    expect(listed).not.toMatch(/YEcho|image generation|video generation|Flow video|google flow|\bweb\b|\bphone\b|\bPWA\b|faster|speedup|proven savings/i)
  })

  test("alpha.6 keeps experimental learning opt-in and limits its claims to the Mac preview", () => {
    const preview = RELEASES.find((entry) => entry.version === "0.5.0-alpha.6")!
    const listed = preview.changes.map((entry) => entry.text).join("\n")
    expect(listed).toContain("not promoted automatically")
    expect(listed).toContain("busiest hour")
    expect(listed).toContain("requests by provider")
    expect(listed).toContain("zero requests")
    expect(listed).toContain("Inspect")
    expect(listed).toContain("reconnecting")
    expect(listed).not.toMatch(/YEcho|image generation|video generation|Flow video|smarter|proven savings|\bPWA\b/i)
  })

  test("0.5.0-alpha.5 lists only the ready MCP, skill and Interaction changes", async () => {
    const entries = RELEASES.filter((entry) => entry.version === "0.5.0-alpha.5")
    expect(changeTagCounts(entries)).toEqual({ Added: 3, Changed: 2, Fixed: 3 })
    const entry = entries[0]!
    const listed = entry.changes.map((change) => change.text).join("\n")
    for (const term of ["MCP", "SKILL.md", "Interaction", "microphone", "background"]) expect(listed).toContain(term)
    const note = await Bun.file(new URL("../../../../docs/releases/v0.5.0-alpha.5.md", import.meta.url)).text()
    expect(note.split("\n")[2]).toContain("`ycoding update --version 0.5.0-alpha.5`")
    for (const text of [note, entry.title, listed]) {
      expect(text).not.toMatch(/\b(?:subscriptions?|image generation|video generation|Google Flow|Veo)\b|Harness(?:²|\^?2)/i)
    }
  })

  test("0.5.0-alpha.2 keeps the reliability fixes and distinguishes the earlier local build", async () => {
    const entry = RELEASES.find((release) => release.version === "0.5.0-alpha.2")!
    expect(entry.title).toContain("Apple Silicon")
    const note = await Bun.file(new URL("../../../../docs/releases/v0.5.0-alpha.2.md", import.meta.url)).text()
    expect(note.split("\n")[2]).toMatch(/Apple Silicon.*ycoding service stop.*closed store.*programs.*together/i)
    expect(note).not.toMatch(/installed automatically|Linux x64/)
    expect(note).toContain("earlier local build")
    expect(note).toContain("tagged installer")
    expect(note).toContain("ycoding update --version 0.5.0-alpha.2")
    expect(note).not.toContain("0.5.0-alpha.3")
    for (const phrase of ["draft", "descendants", "confirmation", "Removed", "Archived", "backup"]) expect(note).toContain(phrase)
    for (const change of entry.changes) expect(change.text.split(/\s+/).length).toBeLessThanOrEqual(20)
  })

  test("0.5.0-alpha.1 is an opt-in Apple Silicon release with a version-pinned installer", async () => {
    const entry = RELEASES.find((release) => release.version === "0.5.0-alpha.1")!
    expect(entry.version).toBe("0.5.0-alpha.1")
    expect(entry.date).toBe("2026-12-28")
    expect(entry.title).toStartWith("Pre-release: ")
    expect(entry.title).toContain("Apple Silicon")
    const note = await Bun.file(new URL("../../../../docs/releases/v0.5.0-alpha.1.md", import.meta.url)).text()
    const intro = note.split("\n")[2]!
    expect(intro).toContain("Pre-release for macOS on Apple Silicon only")
    expect(intro).toContain("No Linux build")
    expect(intro).toContain("curl -fsSL https://raw.githubusercontent.com/Althenia/ycoding/v0.5.0-alpha.1/script/install.sh | YCODING_VERSION=0.5.0-alpha.1 sh")
    expect(note).not.toMatch(/\/v0\.5\.0\/|linux-x64|YCODING_VERSION=0\.5\.0\s|\bLatest\b/)
    expect(note.match(/^## .+$/gm)).toEqual(["## Added", "## Changed", "## Fixed"])
  })

  test("the Mac alpha warns about the new store before offering the installer", async () => {
    const note = await Bun.file(new URL("../../../../docs/releases/v0.5.0-alpha.1.md", import.meta.url)).text()
    const intro = note.split("\n")[2]!
    expect(intro).toMatch(/before upgrading.*ycoding service stop.*back up.*closed store.*old programs.*together.*curl -fsSL/i)
    const changes = RELEASES.find((release) => release.version === "0.5.0-alpha.1")!.changes.map((change) => change.text).join("\n")
    expect(changes).toContain("first release to use the new Usage data format")
    expect(changes).toContain("`ycoding service stop`")
    expect(changes).toContain("closed store and the old programs together")
    expect(changes).toContain("Never open the upgraded store with an older version")
    expect(changes).toContain("`ycoding update --version 0.5.0-alpha.1`")
    expect(changes).toContain("pre-upgrade backup")
  })

  test("the Mac alpha distinguishes reversible actions, partial reports and limits on the Changes list", () => {
    const items = RELEASES.find((release) => release.version === "0.5.0-alpha.1")!.changes.map((change) => change.text)
    const listed = items.join("\n")
    expect(listed).toMatch(/Remove from workspace.*Removed/)
    expect(listed).toMatch(/Archive.*Archived.*Restore/)
    expect(listed).toMatch(/Delete permanently.*descendants.*cannot be undone/)
    expect(listed).toContain("edits by stopped or failed subagents are not listed there")
    expect(listed).not.toContain("lists every change the Session made")
    for (const text of ["Guided tour", "Page Up", "Jump to live", "Load more", "Short follow-ups", "Claude Code 2.1.358", "Haiku 5.5", "cache reads", "zero", "incomplete"]) {
      expect(listed).toContain(text)
    }
    expect(listed).not.toMatch(/measured savings|reduced costs|faster answers|higher cache hit|Linux|\bweb app\b/i)
    expect(new Set(items).size).toBe(items.length)
    for (const item of items) {
      expect(item.split(/\s+/).length, item).toBeLessThanOrEqual(20)
      expect(item, item).not.toMatch(/[.!?]\s+[A-Z]/)
      expect(item, item).toEndWith(".")
    }
  })

  test("the opt-in Mac and Linux alpha lists both platforms and pins its installer", async () => {
    const note = await Bun.file(new URL("../../../../docs/releases/v0.4.3-alpha.3.md", import.meta.url)).text()
    const entry = RELEASES.find((release) => release.version === "0.4.3-alpha.3")!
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
