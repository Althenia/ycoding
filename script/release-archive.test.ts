import { readFileSync } from "node:fs"
import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { publishRelease, releaseArchives } from "./release-archive"
import { copyChromeExtension } from "./chrome-extension"
import { verifyStagedMac } from "./local-macos"
import { listedManifests, suiteRecords } from "./linux/suite-fixture"

const script = path.join(import.meta.dir, "release-archive.ts")
const version = "0.12.0"
const targets = ["darwin-arm64", "darwin-x64", "linux-x64"] as const
const extension = ["icons/ycoding-128.png", "icons/ycoding-16.png", "icons/ycoding-32.png", "icons/ycoding-48.png", "manifest.json", "popup.css", "popup.html", "popup.js", "protocol.js", "service-worker.js"]
const app = "YCoding Computer Use.app"
const interactionFiles = ["icons/active-16.png", "icons/active-32.png", "icons/idle-128.png", "icons/idle-16.png", "icons/idle-32.png", "icons/idle-48.png",
  "manifest.json", "panel.css", "panel.html", "panel.js", "popup.css", "popup.html", "popup.js", "service-worker.js"]
const desktop = "YCoding Desktop.app"
const desktopArchive = `YCoding-Desktop-v${version}-darwin-arm64.zip`
const windowsArchive = `ycoding-${version}-windows-x64.zip`
const splitVersion = "0.14.0-rc.1"
const runtimeBytes = "synthetic signed Rust runtime\n"
const runtimePath = "backend/ycoding-runtime"
const sha256 = (value: string) => new Bun.CryptoHasher("sha256").update(value).digest("hex")

const macStage = process.env.YCODING_TEST_MAC_STAGE
test.skipIf(!macStage)("extracted local Mac package binds the full Desktop backend to the CLI", async () => {
  if (!macStage || !path.isAbsolute(macStage)) throw new Error("Expected an absolute inspection path")
  const resources = path.join(macStage, "desktop/Contents/Resources")
  const backend = path.join(resources, "backend")
  const manifest = await Bun.file(path.join(resources, "backend-manifest.json")).json()
  const files = (await fs.readdir(backend, { recursive: true, withFileTypes: true }))
    .filter((entry) => entry.isFile()).map((entry) => path.relative(resources, path.join(entry.parentPath, entry.name)))
  expect(Object.keys(manifest.files).sort()).toEqual(files.sort())
  expect(files).toContain("backend/discord-voice/SHA256SUMS.json")
  expect(manifest.version).toBe(process.env.YCODING_TEST_MAC_VERSION)
  expect(await verifyStagedMac(macStage)).toBe(await fs.realpath(macStage))
})

test("native Desktop packaging declares why it accesses the microphone and system audio", async () => {
  const producer = await Bun.file(path.join(import.meta.dir, "build-desktop-release.sh")).text()
  const plist = producer.match(/<plist version="1\.0">[\s\S]*?<\/plist>/)?.[0]
  expect(plist).toBeDefined()
  expect(plist).toContain("<key>NSAudioCaptureUsageDescription</key><string>YCoding captures system audio when you start meeting transcription.</string>")
  expect(plist).toContain("<key>NSMicrophoneUsageDescription</key><string>YCoding uses your microphone only when you start a voice conversation.</string>")
})

test("native Desktop packaging bundles the signed on-device speech library where the client loads it", async () => {
  const producer = await Bun.file(path.join(import.meta.dir, "build-desktop-release.sh")).text()
  const loader = await Bun.file(path.join(import.meta.dir, "../apps/client/src/voice_device/speech.rs")).text()
  expect(loader).toContain('dir.join("../Frameworks/libycoding_speech.dylib")')
  expect(producer).toContain('speech="$contents/Frameworks/libycoding_speech.dylib"')
  expect(producer).toContain('cp "$speech_library" "$speech"')
  expect(producer.indexOf('sign speech "$speech"')).toBeLessThan(producer.indexOf('sign desktop "$app"'))
  expect(producer).toContain("speech: {inputSha256: $speech_input, sha256: $speech}")
})

const speechLibrary = "Contents/Frameworks/libycoding_speech.dylib"

async function nativeDesktopFixture(root: string, release: string, runtime = runtimeBytes, speech = true) {
  const source = path.join(root, "desktop", desktop)
  const contents = path.join(source, "Contents")
  await Bun.write(path.join(contents, "Info.plist"), `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>app.ycoding.desktop</string>
<key>CFBundleExecutable</key><string>ycoding-desktop</string>
<key>CFBundleIconFile</key><string>AppIcon.icns</string>
<key>NSMicrophoneUsageDescription</key><string>YCoding uses your microphone only when you start a voice conversation.</string>
<key>CFBundleShortVersionString</key><string>${release.split(/[-+]/)[0]}</string>
<key>CFBundleVersion</key><string>${release.split(/[-+]/)[0]}</string>
<key>YCodingReleaseVersion</key><string>${release}</string>
</dict></plist>\n`)
  await Bun.write(path.join(contents, "MacOS/ycoding-desktop"), "synthetic native Desktop executable\n")
  await fs.chmod(path.join(contents, "MacOS/ycoding-desktop"), 0o755)
  await Bun.write(path.join(contents, "Resources/AppIcon.icns"), "synthetic icon\n")
  await Bun.write(path.join(contents, "Resources", runtimePath), runtime)
  await fs.chmod(path.join(contents, "Resources", runtimePath), 0o755)
  await Bun.write(path.join(contents, "Resources/backend-manifest.json"), JSON.stringify({ version: release, files: { [runtimePath]: sha256(runtime) } }))
  await Bun.write(path.join(contents, "_CodeSignature/CodeResources"), "synthetic signature\n")
  if (speech) await Bun.write(path.join(source, speechLibrary), "synthetic signed speech library\n")
  return source
}

function zipDesktop(source: string, archive: string) {
  expect(Bun.spawnSync(["zip", "-qry", archive, desktop], { cwd: path.dirname(source) }).exitCode).toBe(0)
}

test("extension staging rejects a second extension directory before writing files", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-extension-stage-"))
  try {
    const extension = await copyChromeExtension(root)
    expect(await Bun.file(path.join(extension, "manifest.json")).exists()).toBe(true)
    await expect(copyChromeExtension(extension)).rejects.toThrow("bin directory")
    expect(await fs.readdir(extension)).not.toContain("ycoding-chrome-extension")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("0.15.1 packages the signed native layout without a separate Desktop archive", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-initial-archive-"))
  try {
    const source = await fixture(root, "darwin-arm64", version)
    for (const member of ["ycoding-runtime", "ycoding-chrome-host"]) {
      await Bun.write(path.join(source, member), member)
      await fs.chmod(path.join(source, member), 0o755)
    }
    const cli = execute(root, ["create", "darwin-arm64", "0.15.1", source, "prepared"])
    expect(cli.exitCode, cli.stderr.toString()).toBe(0)
    const result = execute(root, ["finalize", "0.15.1", "prepared", "release"])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const manifest = await fs.readFile(path.join(root, "release/ycoding-0.15.1-checksums.txt"), "utf8")
    expect(manifest.trim().split("\n")).toHaveLength(3)
    expect(manifest).toContain("ycoding-0.15.1-darwin-arm64.tar.gz")
    expect(execute(root, ["executable", "darwin-arm64", "0.15.1"]).stdout.toString()).toBe("ycoding-native\n")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

async function prepareNativeCli(root: string, release: string) {
  const source = await fixture(root, "darwin-arm64", version)
  await Bun.write(path.join(source, "ycoding-runtime"), runtimeBytes)
  await fs.chmod(path.join(source, "ycoding-runtime"), 0o755)
  if (release !== splitVersion) {
    await Bun.write(path.join(source, "ycoding-chrome-host"), "synthetic Chrome host\n")
    await fs.chmod(path.join(source, "ycoding-chrome-host"), 0o755)
  }
  const cli = execute(root, ["create", "darwin-arm64", release, source, "prepared"])
  expect(cli.exitCode, cli.stderr.toString()).toBe(0)
}

test.each([splitVersion, "0.1.0", "0.1.1", "0.1.2", "0.5.0-alpha.5", "0.5.0-alpha.6", "0.5.0-alpha.7", "0.5.0-alpha.8", "0.5.0-alpha.9"])("v%s checksums both native archives only with identical runtime bytes", async (releaseVersion) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-split-archive-"))
  try {
    await prepareNativeCli(root, releaseVersion)
    const missing = execute(root, ["finalize", releaseVersion, "prepared", "release"])
    expect(missing.exitCode).not.toBe(0)
    expect(missing.stderr.toString()).toContain("Expected exactly 2 release archives")
    const dir = path.join(root, "prepared")
    const cliArchive = path.join(dir, `ycoding-${releaseVersion}-darwin-arm64.tar.gz`)
    for (const [name, expected] of [["ycoding-native", "synthetic executable\n"], ["ycoding-runtime", runtimeBytes]] as const) {
      const entry = Bun.spawnSync(["tar", "-xOzf", cliArchive, name])
      expect(entry.exitCode).toBe(0)
      expect(entry.stdout.toString()).toBe(expected)
    }
    const app = await nativeDesktopFixture(root, releaseVersion, "a different signed runtime\n")
    const zip = path.join(dir, `YCoding-Desktop-v${releaseVersion}-darwin-arm64.zip`)
    if (process.platform === "darwin") {
      const archived = execute(root, ["create-desktop", releaseVersion, app, dir])
      expect(archived.exitCode, archived.stderr.toString()).toBe(0)
    } else zipDesktop(app, zip)
    const mismatching = execute(root, ["finalize", releaseVersion, dir, "release"])
    expect(mismatching.exitCode).not.toBe(0)
    expect(mismatching.stderr.toString()).toContain("CLI and Desktop runtime digests do not match")
    expect(await fs.readdir(path.join(root, "release"))).toEqual([])
    await fs.unlink(zip)
    await nativeDesktopFixture(root, releaseVersion)
    zipDesktop(app, zip)
    const final = execute(root, ["finalize", releaseVersion, dir, "release"])
    expect(final.exitCode, final.stderr.toString()).toBe(0)
    const release = path.join(root, "release")
    const checksums = `ycoding-${releaseVersion}-checksums.txt`
    const assets = ["LICENSE", "NOTICE", path.basename(zip), path.basename(cliArchive)]
    expect((await fs.readdir(release)).sort()).toEqual([...assets, checksums].sort())
    const records = (await Bun.file(path.join(release, checksums)).text()).trim().split("\n")
    expect(records.map((line) => line.slice(66)).sort()).toEqual(assets.sort())
    for (const record of records) {
      const hash = new Bun.CryptoHasher("sha256").update(await Bun.file(path.join(release, record.slice(66))).arrayBuffer()).digest("hex")
      expect(record.slice(0, 64)).toBe(hash)
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test.each([
  ["missing", "entries"], ["duplicate", "entries"], ["unsafe", "entries"], ["symlink", "entry type"],
  ["empty", "empty runtime"], ["nonexecutable", "executable mode"], ["writable", "executable mode"],
])("0.14 finalization rejects %s CLI runtime", async (kind, error) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-split-runtime-"))
  try {
    const source = await fixture(root, "darwin-arm64", version)
    const runtime = path.join(source, "ycoding-runtime")
    await fs.rename(path.join(source, "ycoding"), path.join(source, "ycoding-native"))
    if (kind === "symlink") await fs.symlink("ycoding-native", runtime)
    else await fs.writeFile(runtime, kind === "empty" ? "" : runtimeBytes, { mode: kind === "nonexecutable" ? 0o644 : 0o755 })
    if (kind === "writable") await fs.chmod(runtime, 0o777)
    const output = path.join(root, "prepared")
    await fs.mkdir(output)
    const runtimeEntries = kind === "missing" ? [] : kind === "duplicate" ? ["ycoding-runtime", "ycoding-runtime"] : kind === "unsafe" ? ["./ycoding-runtime"] : ["ycoding-runtime"]
    expect(Bun.spawnSync(["tar", "-czf", path.join(output, `ycoding-${splitVersion}-darwin-arm64.tar.gz`), "ycoding-native", ...runtimeEntries, "YCoding Interaction.app", "ycoding-chrome-extension"], { cwd: source, env: { ...process.env, COPYFILE_DISABLE: "1" } }).exitCode).toBe(0)
    zipDesktop(await nativeDesktopFixture(root, splitVersion), path.join(output, `YCoding-Desktop-v${splitVersion}-darwin-arm64.zip`))
    const final = execute(root, ["finalize", splitVersion, output, "release"])
    expect(final.exitCode).not.toBe(0)
    expect(final.stderr.toString()).toContain(error)
    expect(await fs.readdir(path.join(root, "release"))).toEqual([])
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test.each(["valid", "without speech library", "stray framework", "empty speech library", "wrong version", "wrong identifier", "wrong executable", "manifest digest", "manifest extra field", "manifest duplicate path", "manifest escape", "symlink runtime", "nonexecutable runtime", "missing seal", "extra asset"])("0.14 combined finalization validates %s app layout and metadata", async (kind) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-desktop-archive-"))
  try {
    const source = await nativeDesktopFixture(root, kind === "wrong version" ? "0.14.0" : splitVersion)
    const plist = path.join(source, "Contents/Info.plist")
    const resources = path.join(source, "Contents/Resources")
    const manifest = path.join(resources, "backend-manifest.json")
    if (kind === "wrong identifier") await Bun.write(plist, (await Bun.file(plist).text()).replace("app.ycoding.desktop", "app.other.desktop"))
    if (kind === "wrong executable") await Bun.write(plist, (await Bun.file(plist).text()).replace(">ycoding-desktop<", ">launcher<"))
    if (kind.startsWith("manifest")) {
      const json = await Bun.file(manifest).text()
      const digest = sha256(runtimeBytes)
      await Bun.write(manifest, kind === "manifest digest" ? json.replace(digest, "0".repeat(64))
        : kind === "manifest extra field" ? json.replace("{", '{"unexpected":true,')
        : kind === "manifest escape" ? json.replace(runtimePath, `../${runtimePath}`)
        : json.replace(`"${runtimePath}":`, `"${runtimePath}":"${digest}","${runtimePath}":`))
    }
    if (kind === "symlink runtime") {
      await fs.unlink(path.join(resources, runtimePath))
      await fs.symlink("../AppIcon.icns", path.join(resources, runtimePath))
    }
    if (kind === "nonexecutable runtime") await fs.chmod(path.join(resources, runtimePath), 0o644)
    if (kind === "missing seal") await fs.unlink(path.join(source, "Contents/_CodeSignature/CodeResources"))
    if (kind === "extra asset") await Bun.write(path.join(resources, "legacy.js"), "unexpected\n")
    if (kind === "without speech library") await fs.rm(path.join(source, "Contents/Frameworks"), { recursive: true })
    if (kind === "stray framework") await Bun.write(path.join(source, "Contents/Frameworks/libother.dylib"), "unexpected\n")
    if (kind === "empty speech library") await Bun.write(path.join(source, speechLibrary), "")
    const dir = path.join(root, "prepared")
    await prepareNativeCli(root, splitVersion)
    zipDesktop(source, path.join(dir, `YCoding-Desktop-v${splitVersion}-darwin-arm64.zip`))
    const final = execute(root, ["finalize", splitVersion, dir, "release"])
    const manifestPath = path.join(root, "release", `ycoding-${splitVersion}-checksums.txt`)
    if (kind === "valid" || kind === "without speech library") {
      expect(final.exitCode, final.stderr.toString()).toBe(0)
      expect((await Bun.file(manifestPath).text()).trim().split("\n")).toHaveLength(4)
    } else {
      expect(final.exitCode).not.toBe(0)
      expect(final.stderr.toString()).toMatch(/Invalid desktop release (?:archive|payload)/)
      expect(await Bun.file(manifestPath).exists()).toBe(false)
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

async function windowsFixture(root: string) {
  const source = path.join(root, "windows-x64")
  await Bun.write(path.join(source, "ycoding.exe"), "synthetic Windows executable\n")
  for (const file of interactionFiles) await Bun.write(path.join(source, "ycoding-chrome-extension", file), "synthetic extension\n")
  return source
}

test("Windows archive create yields a ZIP with ycoding.exe and exactly the fourteen compatible extension files", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-windows-release-"))
  try {
    const source = await windowsFixture(root)
    const result = execute(root, ["create", "windows-x64", version, source, "prepared"])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    expect(await fs.readdir(path.join(root, "prepared"))).toEqual([windowsArchive])
    const archive = path.join(root, "prepared", windowsArchive)
    const listing = Bun.spawnSync(["unzip", "-Z1", archive], { stdout: "pipe" })
    expect(listing.exitCode).toBe(0)
    expect(listing.stdout.toString().trim().split("\n").sort()).toEqual([
      "ycoding.exe", "ycoding-chrome-extension/", "ycoding-chrome-extension/icons/",
      ...interactionFiles.map((name) => `ycoding-chrome-extension/${name}`),
    ].sort())
    const extract = path.join(root, "extracted")
    expect(Bun.spawnSync(["unzip", "-q", archive, "-d", extract]).exitCode).toBe(0)
    expect(await Bun.file(path.join(extract, "ycoding.exe")).text()).toBe("synthetic Windows executable\n")
    for (const file of interactionFiles) expect(await Bun.file(path.join(extract, "ycoding-chrome-extension", file)).text()).toBe("synthetic extension\n")
    await fs.rename(path.join(source, "ycoding.exe"), path.join(source, "ycoding"))
    const missing = execute(root, ["create", "windows-x64", version, source, "missing"])
    expect(missing.exitCode).not.toBe(0)
    expect(missing.stderr.toString()).toContain("unexpected or missing entries")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("Interaction archives use the replacement extension and reject a coexistence payload", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-interaction-archive-"))
  try {
    const source = path.join(root, "payload")
    const directory = path.join(source, "ycoding-chrome-extension")
    await Bun.write(path.join(source, "ycoding"), "synthetic executable\n")
    await fs.chmod(path.join(source, "ycoding"), 0o755)
    for (const file of interactionFiles) await Bun.write(path.join(directory, file), "synthetic extension\n")
    const application = path.join(source, "YCoding Interaction.app", "Contents")
    await Bun.write(path.join(application, "MacOS/ycoding-interaction"), "synthetic helper\n")
    await fs.chmod(path.join(application, "MacOS/ycoding-interaction"), 0o755)
    await Bun.write(path.join(application, "Resources/YCoding.icns"), "synthetic icon\n")
    await Bun.write(path.join(application, "_CodeSignature/CodeResources"), "synthetic signature\n")
    await Bun.write(path.join(application, "Info.plist"), "<key>CFBundleIdentifier</key><string>app.ycoding.interaction</string><key>CFBundleDisplayName</key><string>YCoding Interaction</string><key>CFBundleIconFile</key><string>YCoding.icns</string>")
    const args = ["create", "darwin-arm64", "0.12.0-rc.1", source, "prepared"]
    const created = execute(root, args)
    expect(created.exitCode, created.stderr.toString()).toBe(0)
    await Bun.write(path.join(directory, "protocol.js"), "legacy artifact\n")
    const coexistence = execute(root, [...args.slice(0, -1), "coexistence"])
    expect(coexistence.exitCode).not.toBe(0)
    expect(coexistence.stderr.toString()).toContain("unexpected or missing entries")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})
test("Interaction archives carry the helper's login agent and reject any other launch agent", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-interaction-agent-archive-"))
  try {
    const source = path.join(root, "payload")
    for (const executable of ["ycoding", "ycoding-runtime", "ycoding-chrome-host"]) {
      await Bun.write(path.join(source, executable), "synthetic executable\n")
      await fs.chmod(path.join(source, executable), 0o755)
    }
    for (const file of interactionFiles) await Bun.write(path.join(source, "ycoding-chrome-extension", file), "synthetic extension\n")
    const application = path.join(source, "YCoding Interaction.app", "Contents")
    await Bun.write(path.join(application, "MacOS/ycoding-interaction"), "synthetic helper\n")
    await fs.chmod(path.join(application, "MacOS/ycoding-interaction"), 0o755)
    await Bun.write(path.join(application, "Resources/YCoding.icns"), "synthetic icon\n")
    await Bun.write(path.join(application, "_CodeSignature/CodeResources"), "synthetic signature\n")
    await Bun.write(path.join(application, "Info.plist"), "<key>CFBundleIdentifier</key><string>app.ycoding.interaction</string><key>CFBundleDisplayName</key><string>YCoding Interaction</string><key>CFBundleIconFile</key><string>YCoding.icns</string>")
    const agent = "YCoding Interaction.app/Contents/Library/LaunchAgents/app.ycoding.interaction.agent.plist"
    await Bun.write(path.join(source, agent), "login agent\n")
    const created = execute(root, ["create", "darwin-arm64", "0.3.4", source, "prepared"])
    expect(created.exitCode, created.stderr.toString()).toBe(0)
    const listing = Bun.spawnSync(["tar", "-tzf", path.join(root, "prepared", "ycoding-0.3.4-darwin-arm64.tar.gz")], { stdout: "pipe" }).stdout.toString().split("\n")
    expect(listing).toContain(agent)
    await Bun.write(path.join(application, "Library/LaunchAgents/other.plist"), "unexpected\n")
    const stray = execute(root, ["create", "darwin-arm64", "0.3.4", source, "stray"])
    expect(stray.exitCode).not.toBe(0)
    expect(stray.stderr.toString()).toContain("unexpected or missing entries")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})
test("Interaction archives require the panel and icons", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-interaction-panel-archive-"))
  try {
    const source = path.join(root, "payload")
    const directory = path.join(source, "ycoding-chrome-extension")
    await Bun.write(path.join(source, "ycoding"), "synthetic executable\n")
    await fs.chmod(path.join(source, "ycoding"), 0o755)
    for (const file of ["manifest.json", "popup.html", "popup.css", "popup.js", "service-worker.js"])
      await Bun.write(path.join(directory, file), "synthetic extension\n")
    const compact = execute(root, ["create", "linux-x64", "0.12.0", source, "compact"])
    expect(compact.exitCode).not.toBe(0)
    expect(compact.stderr.toString()).toContain("unexpected or missing entries")
    for (const file of ["panel.html", "panel.css", "panel.js", "icons/active-16.png", "icons/active-32.png", "icons/idle-16.png",
      "icons/idle-32.png", "icons/idle-48.png", "icons/idle-128.png"]) await Bun.write(path.join(directory, file), "synthetic extension\n")
    const panel = execute(root, ["create", "linux-x64", "0.12.0", source, "panel"])
    expect(panel.exitCode, panel.stderr.toString()).toBe(0)
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

const desktopEntries = ["", "Contents/", "Contents/Frameworks/", "Contents/Info.plist", "Contents/MacOS/", "Contents/MacOS/launcher", "Contents/Resources/", "Contents/Resources/AppIcon.icns", "Contents/Resources/metadata.json", "Contents/Resources/1z1pg577pmla1.tar.zst", "Contents/_CodeSignature/", "Contents/_CodeSignature/CodeResources"].map((entry) => `${desktop}/${entry}`).sort()

function execute(root: string, args: string[]) {
  return Bun.spawnSync([process.execPath, script, ...args], { cwd: root, stdout: "pipe", stderr: "pipe" })
}

test("archive executable command prints the canonical member for its target and version", () => {
  for (const [target, release, expected] of [
    ["darwin-arm64", "0.12.1", "ycoding"],
    ["darwin-arm64", "0.13.1", "ycoding-native"],
    ["darwin-arm64", "0.13.1-rc.1", "ycoding-native"],
    ["windows-x64", "0.12.1", "ycoding.exe"],
  ] as const) {
    const result = execute(import.meta.dir, ["executable", target, release])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    expect(result.stdout.toString()).toBe(`${expected}\n`)
  }
  for (const [target, release, error] of [["darwin", "0.13.0", "target"], ["darwin-arm64", "v0.13.0", "version"]] as const) {
    const result = execute(import.meta.dir, ["executable", target, release])
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr.toString()).toContain(`Invalid release ${error}`)
    expect(result.stdout.toString()).toBe("")
  }
})

test("Gate 4: Rust archives reject retired targets while Bun releases retain them", () => {
  for (const target of ["darwin-x64", "linux-x64", "windows-x64"]) {
    const current = execute(import.meta.dir, ["executable", target, "0.13.0"])
    expect(current.exitCode).not.toBe(0)
    expect(current.stderr.toString()).toContain("Apple Silicon")
    expect(execute(import.meta.dir, ["executable", target, "0.12.2"]).exitCode).toBe(0)
  }
  expect(execute(import.meta.dir, ["executable", "darwin-arm64", "0.13.2"]).stdout.toString()).toBe("ycoding-native\n")
})

async function fixture(root: string, target: string, release = "0.11.12") {
  const current = release === version
  const application = current ? "YCoding Interaction.app" : app
  const helper = current ? "ycoding-interaction" : "ycoding-computer-use"
  const display = current ? "YCoding Interaction" : "YCoding Computer Use"
  const identifier = current ? "app.ycoding.interaction" : "app.ycoding.computer-use"
  const source = path.join(root, target)
  await fs.mkdir(source)
  await Bun.write(path.join(source, "ycoding"), "synthetic executable\n")
  await fs.chmod(path.join(source, "ycoding"), 0o755)
  for (const file of current ? interactionFiles : extension) await Bun.write(path.join(source, "ycoding-chrome-extension", file), "synthetic extension\n")
  if (target.startsWith("darwin")) {
    await Bun.write(path.join(source, application, `Contents/MacOS/${helper}`), "synthetic helper\n")
    await fs.chmod(path.join(source, application, `Contents/MacOS/${helper}`), 0o755)
    await Bun.write(path.join(source, application, "Contents/Resources/YCoding.icns"), "synthetic icon\n")
    await Bun.write(path.join(source, application, "Contents/_CodeSignature/CodeResources"), "synthetic signature\n")
    await Bun.write(path.join(source, application, "Contents/Info.plist"), `<key>CFBundleIdentifier</key><string>${identifier}</string><key>CFBundleDisplayName</key><string>${display}</string><key>CFBundleIconFile</key><string>YCoding.icns</string>`)
  }
  return source
}

async function desktopFixture(root: string) {
  const source = path.join(root, "desktop", desktop)
  await fs.mkdir(path.join(source, "Contents/Frameworks"), { recursive: true })
  await Bun.write(path.join(source, "Contents/Info.plist"), "<plist>\n<dict>\n    <key>CFBundleExecutable</key>\n    <string>launcher</string>\n    <key>CFBundleIdentifier</key>\n    <string>app.ycoding.desktop</string>\n    <key>CFBundleIconFile</key>\n    <string>AppIcon</string>\n</dict>\n</plist>\n")
  await Bun.write(path.join(source, "Contents/MacOS/launcher"), "synthetic launcher\n")
  await fs.chmod(path.join(source, "Contents/MacOS/launcher"), 0o755)
  await Bun.write(path.join(source, "Contents/Resources/AppIcon.icns"), "synthetic icon\n")
  await Bun.write(path.join(source, "Contents/Resources/metadata.json"), JSON.stringify({ identifier: "app.ycoding.desktop", name: "YCoding Desktop", channel: "stable", hash: "1z1pg577pmla1" }, null, 2))
  await Bun.write(path.join(source, "Contents/Resources/1z1pg577pmla1.tar.zst"), "synthetic payload\n")
  await Bun.write(path.join(source, "Contents/_CodeSignature/CodeResources"), "synthetic signature\n")
  return source
}

async function archives(root: string, release = version) {
  const input = path.join(root, "downloaded")
  await fs.mkdir(input)
  for (const target of targets) {
    const source = await fixture(root, target, version)
    const filename = path.join(input, `ycoding-${release}-${target}.tar.gz`)
    const result = Bun.spawnSync(["tar", "-czf", filename, "ycoding", "ycoding-chrome-extension", ...(target.startsWith("darwin") ? ["YCoding Interaction.app"] : [])], { cwd: source, env: { ...process.env, COPYFILE_DISABLE: "1" } })
    expect(result.exitCode).toBe(0)
  }
  const windows = await windowsFixture(root)
  expect(Bun.spawnSync(["zip", "-qr", path.join(input, `ycoding-${release}-windows-x64.zip`), "ycoding.exe", "ycoding-chrome-extension"], { cwd: windows }).exitCode).toBe(0)
  await desktopFixture(root)
  expect(Bun.spawnSync(["zip", "-qr", path.join(input, `YCoding-Desktop-v${release}-darwin-arm64.zip`), desktop], { cwd: path.join(root, "desktop") }).exitCode).toBe(0)
  return input
}

test("0.13 archive create renames only the archived executable and preserves the public filename", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-release-layout-"))
  try {
    const release = "0.13.1-rc.1"
    for (const target of ["darwin-arm64"]) {
      const source = await fixture(root, target, version)
      const result = execute(root, ["create", target, release, source, "prepared"])
      expect(result.exitCode, result.stderr.toString()).toBe(0)
      const archive = path.join(root, "prepared", `ycoding-${release}-${target}.tar.gz`)
      const listing = Bun.spawnSync(["tar", "-tzf", archive])
      expect(listing.exitCode).toBe(0)
      const entries = listing.stdout.toString().trim().split("\n")
      expect(entries).toContain("ycoding-native")
      expect(entries).not.toContain("ycoding")
      expect(await Bun.file(path.join(source, "ycoding")).text()).toBe("synthetic executable\n")
      expect(await Bun.file(path.join(source, "ycoding-native")).exists()).toBe(false)
      const extract = path.join(root, `${target}-extract`)
      await fs.mkdir(extract)
      expect(Bun.spawnSync(["tar", "-xzf", archive, "-C", extract]).exitCode).toBe(0)
      expect(await Bun.file(path.join(extract, "ycoding-native")).text()).toBe("synthetic executable\n")
      expect((await fs.stat(path.join(extract, "ycoding-native"))).mode & 0o111).not.toBe(0)
    }
    const windows = await windowsFixture(root)
    const result = execute(root, ["create", "windows-x64", "0.12.1", windows, "prepared"])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const listing = Bun.spawnSync(["unzip", "-Z1", path.join(root, "prepared", "ycoding-0.12.1-windows-x64.zip")])
    expect(listing.exitCode).toBe(0)
    expect(listing.stdout.toString().trim().split("\n")).toContain("ycoding.exe")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("0.13 Unix archive finalize rejects the legacy executable but finalizes native archives", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-finalize-layout-"))
  try {
    const release = "0.13.1"
    const input = await archives(root, release)
    for (const target of targets.filter((target) => target !== "darwin-arm64")) await fs.rm(path.join(input, `ycoding-${release}-${target}.tar.gz`))
    await fs.rm(path.join(input, `ycoding-${release}-windows-x64.zip`))
    const wrong = execute(root, ["finalize", release, input, "rejected"])
    expect(wrong.exitCode).not.toBe(0)
    expect(wrong.stderr.toString()).toContain("Invalid release archive entries")
    await fs.rm(path.join(input, `ycoding-${release}-darwin-arm64.tar.gz`))
    const created = execute(root, ["create", "darwin-arm64", release, path.join(root, "darwin-arm64"), input])
    expect(created.exitCode, created.stderr.toString()).toBe(0)
    const result = execute(root, ["finalize", release, input, "release"])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    expect(await Bun.file(path.join(root, "release", `ycoding-${release}-checksums.txt`)).text()).toContain(`  ycoding-${release}-darwin-arm64.tar.gz\n`)
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

for (const target of targets)
  test(`native archive create preserves the complete ${target} payload and executable modes`, async () => {
    const version = "0.11.12"
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-archive-"))
    try {
      const source = await fixture(root, target)
      const result = execute(root, ["create", target, version, source, "prepared"])
      expect(result.exitCode, result.stderr.toString()).toBe(0)
      expect(await fs.readdir(path.join(root, "prepared"))).toEqual([`ycoding-${version}-${target}.tar.gz`])
      const extract = path.join(root, "extracted")
      await fs.mkdir(extract)
      expect(Bun.spawnSync(["tar", "-xzf", path.join(root, "prepared", `ycoding-${version}-${target}.tar.gz`), "-C", extract]).exitCode).toBe(0)
      expect((await fs.stat(path.join(extract, "ycoding"))).mode & 0o111).not.toBe(0)
      for (const file of extension) expect(await Bun.file(path.join(extract, "ycoding-chrome-extension", file)).text()).toBe("synthetic extension\n")
      if (target.startsWith("darwin")) expect((await fs.stat(path.join(extract, app, "Contents/MacOS/ycoding-computer-use"))).mode & 0o111).not.toBe(0)
    } finally {
      await fs.rm(root, { recursive: true, force: true })
    }
  })

for (const [release, included] of [["0.7.0", false], ["0.7.1-rc.1", false], ["0.7.1+build.1", true]] as const)
  test(`native archive create retains the signed-app version boundary for ${release}`, async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-version-"))
    try {
      const source = await fixture(root, "darwin-arm64")
      const result = execute(root, ["create", "darwin-arm64", release, source, "prepared"])
      expect(result.exitCode, result.stderr.toString()).toBe(0)
      const listing = Bun.spawnSync(["tar", "-tzf", path.join(root, "prepared", `ycoding-${release}-darwin-arm64.tar.gz`)], { stdout: "pipe" })
      expect(listing.stdout.toString().includes(app)).toBe(included)
    } finally {
      await fs.rm(root, { recursive: true, force: true })
    }
  })

if (process.platform === "darwin") test("native archive create excludes macOS extended-attribute metadata", async () => {
  const version = "0.11.12"
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-xattr-"))
  try {
    const source = await fixture(root, "darwin-arm64")
    expect(Bun.spawnSync(["xattr", "-w", "com.ycoding.fixture", "synthetic", path.join(source, "ycoding")]).exitCode).toBe(0)
    const result = execute(root, ["create", "darwin-arm64", version, source, "prepared"])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const listing = Bun.spawnSync(["tar", "-tzf", path.join(root, "prepared", `ycoding-${version}-darwin-arm64.tar.gz`)], { stdout: "pipe" })
    expect(listing.stdout.toString()).not.toContain("._")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

if (process.platform === "darwin") test("desktop archive create preserves the app bundle without macOS metadata", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-desktop-archive-"))
  try {
    const source = await desktopFixture(root)
    expect(Bun.spawnSync(["xattr", "-w", "com.ycoding.fixture", "synthetic", path.join(source, "Contents/MacOS/launcher")]).exitCode).toBe(0)
    const result = execute(root, ["create-desktop", version, source, "prepared"])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    expect(await fs.readdir(path.join(root, "prepared"))).toEqual([desktopArchive])
    const listing = Bun.spawnSync(["unzip", "-Z1", path.join(root, "prepared", desktopArchive)], { stdout: "pipe" }).stdout.toString().trim().split("\n")
    expect(listing.sort()).toEqual(desktopEntries)
    const extract = path.join(root, "extracted")
    expect(Bun.spawnSync(["unzip", "-q", path.join(root, "prepared", desktopArchive), "-d", extract]).exitCode).toBe(0)
    expect((await fs.stat(path.join(extract, desktop, "Contents/MacOS/launcher"))).mode & 0o111).not.toBe(0)
    expect(Bun.spawnSync(["xattr", path.join(extract, desktop, "Contents/MacOS/launcher")], { stdout: "pipe" }).stdout.toString()).not.toContain("com.ycoding.fixture")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

for (const invalid of ["nonexecutable launcher", "extra file", "missing icon", "payload hash mismatch", "wrong identifier", "renamed application", "unsigned bundle"])
  test(`desktop archive create rejects ${invalid} before writing an archive`, async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-desktop-invalid-"))
    try {
      let source = await desktopFixture(root)
      if (invalid === "nonexecutable launcher") await fs.chmod(path.join(source, "Contents/MacOS/launcher"), 0o644)
      if (invalid === "extra file") await Bun.write(path.join(source, "Contents/Resources/update.json"), "{}")
      if (invalid === "missing icon") await fs.unlink(path.join(source, "Contents/Resources/AppIcon.icns"))
      if (invalid === "payload hash mismatch") await fs.rename(path.join(source, "Contents/Resources/1z1pg577pmla1.tar.zst"), path.join(source, "Contents/Resources/other.tar.zst"))
      if (invalid === "wrong identifier") await Bun.write(path.join(source, "Contents/Resources/metadata.json"), JSON.stringify({ identifier: "app.example.desktop", name: "YCoding Desktop", channel: "stable", hash: "1z1pg577pmla1" }))
      if (invalid === "unsigned bundle") await fs.rm(path.join(source, "Contents/_CodeSignature"), { recursive: true })
      if (invalid === "renamed application") {
        await fs.rename(source, path.join(root, "desktop", "Other.app"))
        source = path.join(root, "desktop", "Other.app")
      }
      const result = execute(root, ["create-desktop", version, source, "prepared"])
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr.toString()).toContain("Invalid desktop release payload")
      expect(await Bun.file(path.join(root, "prepared", desktopArchive)).exists()).toBe(false)
    } finally {
      await fs.rm(root, { recursive: true, force: true })
    }
  })

for (const invalid of ["missing executable", "nonexecutable", "extra LICENSE", "extra NOTICE", "extra unknown", "extra nested extension", "extra app file", "missing icon", "empty signature", "invalid plist", "symlink"])
  test(`native archive create rejects ${invalid} before writing an archive`, async () => {
    const version = "0.11.12"
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-invalid-"))
    try {
      const source = await fixture(root, "darwin-arm64")
      if (invalid === "missing executable") await fs.unlink(path.join(source, "ycoding"))
      if (invalid === "nonexecutable") await fs.chmod(path.join(source, "ycoding"), 0o644)
      if (invalid.startsWith("extra ")) await Bun.write(path.join(source, invalid === "extra nested extension" ? "ycoding-chrome-extension/extra.js" : invalid === "extra app file" ? `${app}/Contents/extra` : invalid.slice(6)), "unexpected\n")
      if (invalid === "missing icon") await fs.unlink(path.join(source, app, "Contents/Resources/YCoding.icns"))
      if (invalid === "empty signature") await Bun.write(path.join(source, app, "Contents/_CodeSignature/CodeResources"), "")
      if (invalid === "invalid plist") await Bun.write(path.join(source, app, "Contents/Info.plist"), "<plist>wrong</plist>")
      if (invalid === "symlink") {
        await fs.unlink(path.join(source, app, "Contents/Resources/YCoding.icns"))
        await fs.symlink("../Info.plist", path.join(source, app, "Contents/Resources/YCoding.icns"))
      }
      const result = execute(root, ["create", "darwin-arm64", version, source, "prepared"])
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr.toString()).toContain("Invalid release payload")
      expect(await Bun.file(path.join(root, "prepared", `ycoding-${version}-darwin-arm64.tar.gz`)).exists()).toBe(false)
    } finally {
      await fs.rm(root, { recursive: true, force: true })
    }
  })

test("native archive finalize needs no installed dependencies and publishes only the checksum-covered files", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-finalize-"))
  try {
    const input = await archives(root)
    const checkout = path.join(root, "checkout")
    for (const file of ["script/release-archive.ts", "script/release-layout.ts", "LICENSE", "NOTICE"])
      await Bun.write(path.join(checkout, file), Bun.file(path.join(import.meta.dir, "..", file)))
    const result = Bun.spawnSync([process.execPath, path.join(checkout, "script/release-archive.ts"), "finalize", version, input, "release"], { cwd: root, stdout: "pipe", stderr: "pipe" })
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const files = await fs.readdir(path.join(root, "release"))
    expect(files.sort()).toEqual(["LICENSE", "NOTICE", `ycoding-${version}-checksums.txt`, desktopArchive, windowsArchive, ...targets.map((target) => `ycoding-${version}-${target}.tar.gz`)].sort())
    const lines = (await Bun.file(path.join(root, "release", `ycoding-${version}-checksums.txt`)).text()).trim().split("\n")
    expect(lines).toHaveLength(7)
    for (const line of lines) {
      expect(line).toMatch(/^[a-f0-9]{64}  /)
      expect(new Bun.CryptoHasher("sha256").update(await Bun.file(path.join(root, "release", line.slice(66))).arrayBuffer()).digest("hex")).toBe(line.slice(0, 64))
    }
    expect(await Bun.file(path.join(root, "release", "LICENSE")).text()).toBe(await Bun.file(path.join(import.meta.dir, "../LICENSE")).text())
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test.each(["0.13.0", "0.13.1", "0.13.1-rc.1"])("native archive finalize accepts only the two Apple Silicon archives for v%s", async (release) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-apple-silicon-release-"))
  try {
    const source = await fixture(root, "darwin-arm64", version)
    const cli = execute(root, ["create", "darwin-arm64", release, source, "prepared"])
    expect(cli.exitCode, cli.stderr.toString()).toBe(0)
    const application = await desktopFixture(root)
    const desktop = Bun.spawnSync(["zip", "-qr", path.join(root, "prepared", `YCoding-Desktop-v${release}-darwin-arm64.zip`), path.basename(application)], { cwd: path.dirname(application) })
    expect(desktop.exitCode, desktop.stderr.toString()).toBe(0)
    const result = execute(root, ["finalize", release, "prepared", "release"])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const lines = (await Bun.file(path.join(root, "release", `ycoding-${release}-checksums.txt`)).text()).trim().split("\n")
    expect(lines.map((line) => line.slice(66)).sort()).toEqual([
      "LICENSE", "NOTICE", `YCoding-Desktop-v${release}-darwin-arm64.zip`, `ycoding-${release}-darwin-arm64.tar.gz`,
    ])
    const extra = `ycoding-${release}-linux-x64.tar.gz`
    await Bun.write(path.join(root, "prepared", extra), "unexpected archive")
    const rejected = execute(root, ["finalize", release, "prepared", "extra"])
    expect(rejected.exitCode).not.toBe(0)
    expect(rejected.stderr.toString()).toContain("Expected exactly 2 release archives")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

for (const target of [...targets, "windows-x64", "desktop"])
  test(`native archive finalize rejects the missing ${target} target`, async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-missing-"))
    try {
      const input = await archives(root)
      await fs.unlink(path.join(input, target === "desktop" ? desktopArchive : target === "windows-x64" ? windowsArchive : `ycoding-${version}-${target}.tar.gz`))
      const result = execute(root, ["finalize", version, input, "release"])
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr.toString()).toContain("Expected exactly 5 release archives")
      expect(await Bun.file(path.join(root, "release", `ycoding-${version}-checksums.txt`)).exists()).toBe(false)
    } finally {
      await fs.rm(root, { recursive: true, force: true })
    }
  })

for (const invalid of ["wrong version", "extra file", "corrupt archive", "nonexecutable archive", "missing archive app", "extra archive entry", "oversized archive listing", "symlink archive entry", "linked archive", "nonempty output", "extra windows entry", "symlink windows entry", "extra desktop entry", "nonexecutable desktop launcher", "desktop payload hash mismatch", "unsigned desktop bundle"])
  test(`native archive finalize rejects ${invalid} without a checksum manifest`, async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-native-received-"))
    try {
      const input = await archives(root)
      const linux = path.join(input, `ycoding-${version}-linux-x64.tar.gz`)
      if (invalid === "wrong version") await fs.rename(linux, path.join(input, "ycoding-9.9.8-linux-x64.tar.gz"))
      if (invalid === "extra file") await Bun.write(path.join(input, "private.json"), "{}")
      if (invalid === "corrupt archive") await Bun.write(linux, "invalid archive")
      if (invalid === "nonexecutable archive") {
        await fs.chmod(path.join(root, "linux-x64/ycoding"), 0o644)
        expect(Bun.spawnSync(["tar", "-czf", linux, "ycoding", "ycoding-chrome-extension"], { cwd: path.join(root, "linux-x64"), env: { ...process.env, COPYFILE_DISABLE: "1" } }).exitCode).toBe(0)
      }
      if (invalid === "missing archive app") expect(Bun.spawnSync(["tar", "-czf", path.join(input, `ycoding-${version}-darwin-arm64.tar.gz`), "ycoding", "ycoding-chrome-extension"], { cwd: path.join(root, "darwin-arm64"), env: { ...process.env, COPYFILE_DISABLE: "1" } }).exitCode).toBe(0)
      if (invalid === "extra archive entry" || invalid === "oversized archive listing") {
        const extra = Array.from({ length: invalid === "oversized archive listing" ? 500 : 1 }, (_, index) => `${index}-${"fixture".repeat(20)}`)
        for (const name of extra) await Bun.write(path.join(root, "linux-x64", name), "unexpected\n")
        expect(Bun.spawnSync(["tar", "-czf", linux, "ycoding", "ycoding-chrome-extension", ...extra], { cwd: path.join(root, "linux-x64"), env: { ...process.env, COPYFILE_DISABLE: "1" } }).exitCode).toBe(0)
      }
      if (invalid === "symlink archive entry") {
        await fs.unlink(path.join(root, "linux-x64/ycoding"))
        await fs.symlink("ycoding-chrome-extension/manifest.json", path.join(root, "linux-x64/ycoding"))
        expect(Bun.spawnSync(["tar", "-czf", linux, "ycoding", "ycoding-chrome-extension"], { cwd: path.join(root, "linux-x64"), env: { ...process.env, COPYFILE_DISABLE: "1" } }).exitCode).toBe(0)
      }
      if (invalid === "linked archive") {
        await fs.rename(linux, path.join(root, "outside.tar.gz"))
        await fs.symlink(path.join(root, "outside.tar.gz"), linux)
      }
      if (invalid === "nonempty output") await Bun.write(path.join(root, "release/private.json"), "{}")
      if (invalid.includes("windows")) {
        const cwd = path.join(root, "windows-x64")
        const archive = path.join(input, windowsArchive)
        await fs.unlink(archive)
        if (invalid === "extra windows entry") await Bun.write(path.join(cwd, "ycoding-chrome-extension/extra.js"), "unexpected\n")
        else {
          await fs.unlink(path.join(cwd, "ycoding.exe"))
          await fs.symlink("ycoding-chrome-extension/manifest.json", path.join(cwd, "ycoding.exe"))
        }
        expect(Bun.spawnSync(["zip", "-qry", archive, "ycoding.exe", "ycoding-chrome-extension"], { cwd }).exitCode).toBe(0)
      }
      if (invalid.includes("desktop")) {
        const source = path.join(root, "desktop", desktop)
        if (invalid === "extra desktop entry") await Bun.write(path.join(source, "Contents/Resources/update.json"), "{}")
        if (invalid === "unsigned desktop bundle") await fs.rm(path.join(source, "Contents/_CodeSignature"), { recursive: true })
        if (invalid === "nonexecutable desktop launcher") await fs.chmod(path.join(source, "Contents/MacOS/launcher"), 0o644)
        if (invalid === "desktop payload hash mismatch") await fs.rename(path.join(source, "Contents/Resources/1z1pg577pmla1.tar.zst"), path.join(source, "Contents/Resources/other.tar.zst"))
        await fs.unlink(path.join(input, desktopArchive))
        expect(Bun.spawnSync(["zip", "-qr", path.join(input, desktopArchive), desktop], { cwd: path.join(root, "desktop") }).exitCode).toBe(0)
      }
      const result = execute(root, ["finalize", version, input, "release"])
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr.toString()).toMatch(/release archives|release archive|Release archive|Release output/)
      expect(await Bun.file(path.join(root, "release", `ycoding-${version}-checksums.txt`)).exists()).toBe(false)
    } finally {
      await fs.rm(root, { recursive: true, force: true })
    }
  })

test("Desktop-only finalization is not a release mode", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-desktop-finalize-"))
  try {
    const source = await nativeDesktopFixture(root, "0.1.2")
    await fs.mkdir(path.join(root, "prepared"))
    zipDesktop(source, path.join(root, "prepared/YCoding-Desktop-v0.1.2-darwin-arm64.zip"))
    for (const mode of ["finalize-desktop", "finalize"]) {
      const result = execute(root, [mode, "0.1.2", "prepared", "release"])
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr.toString()).toContain(mode === "finalize" ? "Expected exactly 2 release archives" : "Use executable")
    }
    expect(await fs.readdir(root)).not.toContain("release")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("release inventories distinguish combined builds from historical CLI-only releases", async () => {
  const { releaseArchives } = await import("./release-archive")
  for (const release of ["0.15.0", "0.15.1"]) expect(releaseArchives(release)).toEqual([
    `ycoding-${release}-darwin-arm64.tar.gz`,
  ])
  for (const release of ["0.1.0", "0.1.1", "0.1.2-rc.1", "0.1.2", "0.1.10", "0.2.0", "0.14.1", "0.16.0", "1.0.0"]) expect(releaseArchives(release)).toEqual([
    `ycoding-${release}-darwin-arm64.tar.gz`, `YCoding-Desktop-v${release}-darwin-arm64.zip`,
  ])
})

if (process.platform === "darwin") test("native Desktop create requires the bundled on-device speech library", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-desktop-speech-"))
  try {
    const missing = await nativeDesktopFixture(root, splitVersion, runtimeBytes, false)
    const refused = execute(root, ["create-desktop", splitVersion, missing, "refused"])
    expect(refused.exitCode).not.toBe(0)
    expect(refused.stderr.toString()).toContain("Invalid desktop release payload: speech library")
    const app = await nativeDesktopFixture(root, splitVersion)
    const created = execute(root, ["create-desktop", splitVersion, app, "prepared"])
    expect(created.exitCode, created.stderr.toString()).toBe(0)
    const listing = Bun.spawnSync(["unzip", "-Z1", path.join(root, "prepared", `YCoding-Desktop-v${splitVersion}-darwin-arm64.zip`)], { stdout: "pipe" }).stdout.toString()
    expect(listing).toContain(`${desktop}/${speechLibrary}`)
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

if (process.platform === "darwin") test("native Desktop accepts the complete Interaction helper and refuses an incomplete helper", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-desktop-interaction-"))
  try {
    const app = await nativeDesktopFixture(root, splitVersion)
    const helper = path.join(app, "Contents/Helpers/YCoding Interaction.app/Contents")
    for (const file of ["Info.plist", "MacOS/ycoding-interaction", "Resources/YCoding.icns", "_CodeSignature/CodeResources", "Library/LaunchAgents/app.ycoding.interaction.agent.plist"]) {
      await Bun.write(path.join(helper, file), "synthetic signed component\n")
    }
    await fs.chmod(path.join(helper, "MacOS/ycoding-interaction"), 0o755)
    const created = execute(root, ["create-desktop", splitVersion, app, "prepared"])
    expect(created.exitCode, created.stderr.toString()).toBe(0)
    await fs.unlink(path.join(helper, "_CodeSignature/CodeResources"))
    const refused = execute(root, ["create-desktop", splitVersion, app, "refused"])
    expect(refused.exitCode).not.toBe(0)
    expect(refused.stderr.toString()).toContain("unexpected or missing entries")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("the Ubuntu alpha advertises only its Linux package and keeps neighboring releases unchanged", () => {
  expect(releaseArchives("0.4.3-alpha.2")).toEqual(["ycoding-0.4.3-alpha.2-linux-x64.tar.gz"])
  expect(execute(import.meta.dir, ["executable", "darwin-arm64", "0.4.3-alpha.2"]).stderr.toString()).toContain("Linux x64 only")
  expect(execute(import.meta.dir, ["create-desktop", "0.4.3-alpha.2", "missing", "unused"]).stderr.toString()).toContain("Linux x64 only")
  for (const version of ["0.4.3-alpha.1", "0.4.3-alpha.3", "0.4.3-alpha.4", "0.4.6", "0.4.7"]) {
    expect(releaseArchives(version)).toEqual([`ycoding-${version}-darwin-arm64.tar.gz`, `YCoding-Desktop-v${version}-darwin-arm64.zip`])
  }
})

test.each(["0.4.3-alpha.2", "0.4.3-alpha.3", "0.4.7", "0.5.0-alpha.50", "0.5.0"])("Linux x64 is a release target from v%s while the Mac release keeps its archive list", (release) => {
  expect(execute(import.meta.dir, ["executable", "linux-x64", release]).stdout.toString()).toBe("ycoding-native\n")
  expect(execute(import.meta.dir, ["executable", "darwin-x64", release]).stderr.toString()).toContain(release === "0.4.3-alpha.2" ? "Linux x64 only" : "Apple Silicon")
})

test.each(["0.1.0", "0.4.3-alpha.1", "0.4.3-alpha.4", "0.4.3-alpha.30", "0.4.3-alpha.40", "0.4.3-alpha.5", "0.4.3", "0.4.6"])("Linux x64 is refused for v%s and the first Linux version is named", (release) => {
  const result = execute(import.meta.dir, ["executable", "linux-x64", release])
  expect(result.exitCode).not.toBe(0)
  expect(result.stderr.toString()).toContain(`YCoding ${release} has no Linux build. Linux x64 releases start at 0.4.3-alpha.2`)
})

test.each(["0.5.0-alpha.1", "0.5.0-alpha.2", "0.5.0-alpha.3", "0.5.0-alpha.4", "0.5.0-alpha.5", "0.5.0-alpha.6", "0.5.0-alpha.7", "0.5.0-alpha.8", "0.5.0-alpha.9", "0.5.0-beta.1"])("%s selects only Apple Silicon without changing adjacent releases", (version) => {
  expect(releaseArchives(version)).toEqual([`ycoding-${version}-darwin-arm64.tar.gz`, `YCoding-Desktop-v${version}-darwin-arm64.zip`])
  expect(execute(import.meta.dir, ["executable", "darwin-arm64", version]).stdout.toString()).toBe("ycoding-native\n")
  for (const target of ["darwin-x64", "linux-x64", "windows-x64"]) {
    const result = execute(import.meta.dir, ["executable", target, version])
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr.toString()).toContain("Apple Silicon only")
  }
  for (const release of ["0.5.0-alpha.10", "0.5.0-alpha.20", "0.5.0-alpha.30", "0.5.0-alpha.40", "0.5.0-alpha.50", "0.5.0-alpha.60", "0.5.0-alpha.70", "0.5.0-alpha.80", "0.5.0-rc.1", "0.5.0"]) {
    expect(releaseArchives(release)).toEqual([`ycoding-${release}-darwin-arm64.tar.gz`, `YCoding-Desktop-v${release}-darwin-arm64.zip`])
    expect(execute(import.meta.dir, ["executable", "linux-x64", release]).stdout.toString()).toBe("ycoding-native\n")
  }
})

const jointVersion = "0.4.7"
const jointMac = (release: string) => `ycoding-${release}-darwin-arm64.tar.gz`
const jointDesktop = (release: string) => `YCoding-Desktop-v${release}-darwin-arm64.zip`
const jointLinux = (release: string) => `ycoding-${release}-linux-x64.tar.gz`
const elf = (text: string, machine = 0x3e) => {
  const header = Buffer.alloc(64)
  header.write("\x7fELF\x02\x01\x01", "latin1")
  header.writeUInt16LE(machine, 18)
  return Buffer.concat([header, Buffer.from(text)])
}

async function linuxArchive(root: string, release: string, programs: Partial<Record<"ycoding" | "ycoding-runtime" | "ycoding-chrome-host", Buffer>> = {}) {
  await fs.rm(path.join(root, "linux-x64"), { recursive: true, force: true })
  const source = await fixture(root, "linux-x64", version)
  const contents = { ycoding: elf(`tui ${release}`), "ycoding-runtime": elf(`runtime ${release}`), "ycoding-chrome-host": elf("chrome host"), ...programs }
  for (const [name, bytes] of Object.entries(contents)) {
    await Bun.write(path.join(source, name), bytes)
    await fs.chmod(path.join(source, name), 0o755)
  }
  await fs.rm(path.join(root, "prepared", jointLinux(release)), { force: true })
  const created = execute(root, ["create", "linux-x64", release, source, "prepared"])
  expect(created.exitCode, created.stderr.toString()).toBe(0)
}

test("the Linux archive records root ownership instead of the build account on every member", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-linux-ownership-"))
  try {
    await linuxArchive(root, jointVersion)
    const archive = path.join(root, "prepared", jointLinux(jointVersion))
    const owners = Bun.spawnSync(["python3", "-I", "-B", "-c", `import sys, tarfile
with tarfile.open(sys.argv[1]) as archive:
    print(sum((m.uid, m.gid, m.uname, m.gname) != (0, 0, "root", "root") for m in archive))`, archive])
    expect(owners.exitCode, owners.stderr.toString()).toBe(0)
    expect(owners.stdout.toString().trim()).toBe("0")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

async function jointSet(root: string, release = jointVersion, desktopRuntime = runtimeBytes) {
  await prepareNativeCli(root, release)
  const app = await nativeDesktopFixture(root, release, desktopRuntime)
  const prepared = path.join(root, "prepared")
  if (process.platform === "darwin") {
    const archived = execute(root, ["create-desktop", release, app, prepared])
    expect(archived.exitCode, archived.stderr.toString()).toBe(0)
  } else zipDesktop(app, path.join(prepared, jointDesktop(release)))
  return prepared
}

type ProofEntry = { check: string; system: string; mode: string; step: string; statement?: string; log: string; result: string; [key: string]: unknown }
type LinuxProof = { version: string; source: string; versions: string[]; checks: ProofEntry[]; fixture: { sha256: string }; [key: string]: unknown }

const sha = (bytes: string | Buffer) => new Bun.CryptoHasher("sha256").update(bytes).digest("hex")

async function proofFolder(root: string, release: string) {
  await Bun.write(path.join(root, "source.sha256"), `100644 0000  README.md\n${listedManifests}`)
  const next = release === "0.5.0" ? "0.5.1" : "0.4.8"
  const packaged = async (folder: string, version: string, bytes: Buffer) => {
    const directory = `${folder}-${version}`
    const name = jointLinux(version)
    await Bun.write(path.join(root, directory, name), bytes)
    await Bun.write(path.join(root, directory, `ycoding-${version}-checksums.txt`), `${sha(bytes)}  ${name}\n`)
  }
  await packaged("package", release, Buffer.from(await Bun.file(path.join(root, "prepared", jointLinux(release))).arrayBuffer()))
  await packaged("fixture", next, Buffer.from("fixture bytes"))
  const checks = await Bun.file(path.join(import.meta.dir, "linux/checks.json")).json() as { check: string; system: string; mode: string; step: string; statement?: string; requires: string[] }[]
  const named = checks.map((entry) => ({ ...entry, step: entry.step.replace("{version}", release), requires: entry.requires.map((line) => line.replaceAll("{version}", release)) }))
  const readings = ["ycoding-native needs glibc 2.38", "ycoding-runtime needs glibc 2.38", "ycoding-chrome-host needs glibc 2.34"]
  for (const step of new Set(named.filter((entry) => entry.check !== "suite").map((entry) => entry.step)))
    await Bun.write(path.join(root, `${step}.log`), [...named.filter((entry) => entry.step === step).flatMap((entry) => entry.requires), ...(step === "oldest-glibc" ? readings : []), ""].join("\n"))
  const source = sha(await Bun.file(path.join(root, "source.sha256")).text())
  await suiteRecords(root, source).create()
  return { next, named }
}

async function linuxProof(root: string, release = jointVersion, change: (proof: LinuxProof) => void = () => {}) {
  const folder = await proofFolder(root, release)
  const recorded = async (directory: string, name: string) => {
    const bytes = Buffer.from(await Bun.file(path.join(root, directory, name)).arrayBuffer())
    return { name, size: bytes.length, sha256: sha(bytes) }
  }
  const proof = {
    version: release,
    source: sha(await Bun.file(path.join(root, "source.sha256")).text()),
    archive: await recorded(`package-${release}`, jointLinux(release)),
    checksums: await recorded(`package-${release}`, `ycoding-${release}-checksums.txt`),
    fixture: await recorded(`fixture-${folder.next}`, jointLinux(folder.next)),
    fixtureChecksums: await recorded(`fixture-${folder.next}`, `ycoding-${folder.next}-checksums.txt`),
    versions: [`ycoding-tui ${release}`, `ycoding-runtime ${release}`],
    checks: await Promise.all(folder.named.map(async (entry) => ({
      check: entry.check,
      system: entry.system,
      mode: entry.mode,
      step: entry.step,
      ...(entry.statement ? { statement: entry.statement } : {}),
      log: sha(await Bun.file(path.join(root, `${entry.step}.log`)).text()),
      result: "passed",
    }))),
  }
  for (const step of qemuSteps) receipt(root, release, step)
  change(proof)
  await Bun.write(path.join(root, "proof.json"), JSON.stringify(proof))
}

const qemuSteps = ["sandbox-ubuntu-24.04-qemu", "sandbox-debian-13-qemu"]

function receipt(root: string, release: string, step: string) {
  const source = new Bun.CryptoHasher("sha256").update(readFileSync(path.join(root, "source.sha256"))).digest("hex")
  const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "linux/proof.py"), "receipt", root, source, release, step])
  expect(result.exitCode, result.stderr.toString()).toBe(0)
}

const joint = (release = jointVersion) => ["finalize-joint", release, "prepared", "release", "proof.json", "source.sha256"]

test.each([jointVersion, "0.4.3-alpha.3", "0.5.0"])("finalize-joint publishes the Mac, Desktop and Linux archives with five checksums for %s", async (release) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-"))
  try {
    await jointSet(root, release)
    await linuxArchive(root, release)
    await linuxProof(root, release)
    const result = execute(root, joint(release))
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const assets = ["LICENSE", "NOTICE", jointDesktop(release), jointMac(release), jointLinux(release)]
    const checksums = `ycoding-${release}-checksums.txt`
    expect((await fs.readdir(path.join(root, "release"))).sort()).toEqual([...assets, checksums].sort())
    const records = (await Bun.file(path.join(root, "release", checksums)).text()).trim().split("\n")
    expect(records.map((record) => record.slice(66))).toEqual([jointMac(release), jointDesktop(release), jointLinux(release), "LICENSE", "NOTICE"])
    for (const record of records)
      expect(record.slice(0, 64)).toBe(new Bun.CryptoHasher("sha256").update(await Bun.file(path.join(root, "release", record.slice(66))).arrayBuffer()).digest("hex"))
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("stable 0.5.0 refuses an earlier fixture receipt, even with an otherwise complete Linux proof", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-stable-receipt-"))
  try {
    await jointSet(root, "0.5.0")
    await linuxArchive(root, "0.5.0")
    await linuxProof(root, "0.5.0")
    const record = path.join(root, "done/sandbox-debian-13-qemu.json")
    const original = await Bun.file(record).json()
    expect(original.next).toBe("0.5.1")
    await Bun.write(record, JSON.stringify({ ...original, next: "0.4.8" }))
    const denied = execute(root, joint("0.5.0"))
    expect(denied.exitCode).not.toBe(0)
    expect(denied.stderr.toString()).toContain("sandbox on debian-13 (qemu) has no current receipt")
    expect(await fs.readdir(path.join(root, "release"))).toEqual([])
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test.each([
  ["a missing Linux archive", "Expected exactly 3 release archives"],
  ["a missing Desktop archive", "Expected exactly 3 release archives"],
  ["an extra file", "Expected exactly 3 release archives"],
  ["the 0.4.8 fixture archive beside the set", "Expected exactly 3 release archives"],
  ["a renamed Linux archive", "Expected exactly 3 release archives"],
  ["a corrupt Linux archive", "Release archive command failed"],
  ["a linked Linux archive", "Invalid release archive file"],
  ["a Linux program of another version", "ycoding-runtime does not carry version 0.4.7"],
  ["a local Linux build", "is a local build"],
  ["a Linux program for another machine", "is not an x86-64 ELF"],
  ["a non-ELF Linux program", "is not an x86-64 ELF"],
  ["a Linux program that only carries 0.4.70", "ycoding-runtime does not carry version 0.4.7"],
  ["a Linux program that only carries 10.4.7", "ycoding-runtime does not carry version 0.4.7"],
])("finalize-joint refuses %s and leaves the output empty", async (kind, message) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-refused-"))
  try {
    const prepared = await jointSet(root)
    await linuxArchive(root, jointVersion, {
      ...(kind === "a Linux program of another version" ? { "ycoding-runtime": elf("runtime 0.4.8") } : {}),
      ...(kind === "a local Linux build" ? { ycoding: elf(`tui ${jointVersion}-local`) } : {}),
      ...(kind === "a Linux program for another machine" ? { "ycoding-chrome-host": elf("chrome host", 0xb7) } : {}),
      ...(kind === "a non-ELF Linux program" ? { "ycoding-chrome-host": Buffer.from("#!/bin/sh\n") } : {}),
      ...(kind === "a Linux program that only carries 0.4.70" ? { "ycoding-runtime": elf("runtime 0.4.70") } : {}),
      ...(kind === "a Linux program that only carries 10.4.7" ? { "ycoding-runtime": elf("runtime 10.4.7") } : {}),
    })
    await linuxProof(root)
    const linux = path.join(prepared, jointLinux(jointVersion))
    if (kind === "a missing Linux archive") await fs.rm(linux)
    if (kind === "a missing Desktop archive") await fs.rm(path.join(prepared, jointDesktop(jointVersion)))
    if (kind === "an extra file") await Bun.write(path.join(prepared, "notes.txt"), "extra\n")
    if (kind === "the 0.4.8 fixture archive beside the set") await Bun.write(path.join(prepared, jointLinux("0.4.8")), "fixture\n")
    if (kind === "a renamed Linux archive") await fs.rename(linux, path.join(prepared, jointLinux("0.4.8")))
    if (kind === "a corrupt Linux archive") await Bun.write(linux, "corrupt")
    if (kind === "a linked Linux archive") {
      await fs.rename(linux, path.join(root, "outside.tar.gz"))
      await fs.symlink(path.join(root, "outside.tar.gz"), linux)
    }
    const result = execute(root, joint())
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr.toString()).toContain(message)
    expect(await fs.readdir(path.join(root, "release")).catch(() => [])).toEqual([])
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("finalize-joint refuses a Desktop runtime that differs from the Mac CLI runtime", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-runtime-"))
  try {
    await jointSet(root, jointVersion, "a different signed runtime\n")
    await linuxArchive(root, jointVersion)
    await linuxProof(root)
    const result = execute(root, joint())
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr.toString()).toContain("runtime digests do not match")
    expect(await fs.readdir(path.join(root, "release"))).toEqual([])
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test.each(["0.4.3-alpha.4", "0.5.0-alpha.1", "0.5.0-alpha.2", "0.5.0-alpha.3", "0.5.0-alpha.4", "0.5.0-alpha.5", "0.5.0-alpha.6", "0.5.0-alpha.7", "0.5.0-alpha.8", "0.5.0-alpha.9"])("the Mac-only %s refuses joint publication and finalizes exactly four ordered checksums", async (release) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-mac-only-"))
  try {
    const prepared = await jointSet(root, release)
    const denied = execute(root, joint(release))
    expect(denied.exitCode).not.toBe(0)
    expect(denied.stderr.toString()).toContain(`YCoding ${release} has no joint release`)
    const packaged = execute(root, ["finalize", release, prepared, "release"])
    expect(packaged.exitCode, packaged.stderr.toString()).toBe(0)
    const files = [jointMac(release), jointDesktop(release), "LICENSE", "NOTICE"]
    const checksums = `ycoding-${release}-checksums.txt`
    const output = path.join(root, "release")
    expect((await fs.readdir(output)).sort()).toEqual([...files, checksums].sort())
    const lines = await Promise.all(files.map(async (name) => `${sha(await fs.readFile(path.join(output, name)))}  ${name}\n`))
    expect(await fs.readFile(path.join(output, checksums), "utf8")).toBe(lines.join(""))
    await Bun.write(path.join(prepared, jointLinux(release)), "unexpected archive")
    expect(execute(root, ["finalize", release, prepared, "extra"]).exitCode).not.toBe(0)
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("finalize-joint is refused before 0.4.7", () => {
  const result = execute(import.meta.dir, joint("0.4.6"))
  expect(result.exitCode).not.toBe(0)
  expect(result.stderr.toString()).toContain("YCoding 0.4.6 has no joint release. Linux x64 releases start at 0.4.3-alpha.2")
})

test("plain finalize for 0.4.8 still takes only the two Mac archives", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-plain-"))
  try {
    await jointSet(root, "0.4.8")
    const result = execute(root, ["finalize", "0.4.8", "prepared", "release"])
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    expect((await Bun.file(path.join(root, "release/ycoding-0.4.8-checksums.txt")).text()).trim().split("\n")).toHaveLength(4)
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("finalize-joint refuses a manifest that is not the frozen one", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-manifest-"))
  try {
    await jointSet(root)
    await linuxArchive(root, jointVersion)
    await linuxProof(root)
    await fs.appendFile(path.join(root, "source/apps/core/Cargo.toml"), "\n")
    const result = execute(root, joint())
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr.toString()).toContain("apps/core/Cargo.toml is not the manifest of the frozen source")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("finalize-joint accepts the proof proof.py writes, with a sandbox closed by its journey", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-produced-"))
  try {
    await jointSet(root)
    await linuxArchive(root, jointVersion)
    const folder = await proofFolder(root, jointVersion)
    await fs.rm(path.join(root, "sandbox-ubuntu-24.04-qemu.log"))
    await fs.appendFile(path.join(root, "journey-ubuntu-24.04-full.log"), "PASS full: a command runs inside bubblewrap and cannot write outside the workspace\n")
    const source = sha(await Bun.file(path.join(root, "source.sha256")).text())
    const proof = (command: string, ...args: string[]) => {
      const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "linux/proof.py"), command, root, source, jointVersion, ...args])
      expect(result.exitCode, result.stdout.toString() + result.stderr.toString()).toBe(0)
    }
    const steps = new Set([`package-${jointVersion}`, `fixture-${folder.next}`, ...folder.named.map((entry) => entry.step)])
    steps.delete("sandbox-ubuntu-24.04-qemu")
    for (const step of steps) {
      await fs.appendFile(path.join(root, `${step}.log`), "")
      proof("receipt", step)
    }
    proof("prove")
    await fs.rename(path.join(root, `linux-proof-${jointVersion}.json`), path.join(root, "proof.json"))
    const result = execute(root, joint())
    expect(result.exitCode, result.stderr.toString()).toBe(0)
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

const rosettaLine = "UNPROVEN full: this bubblewrap cannot run under Rosetta emulation; the command did not run"

test.each([
  ["FAILED in a log", "oldest-glibc", (text: string) => `${text}FAILED something\n`, "contains \"FAILED something\""],
  ["an UNPROVEN no QEMU run closes", "journey-debian-13-restricted", (text: string) => `${text}${rosettaLine}\n`, "open"],
  ["another UNPROVEN beside a QEMU run", "journey-debian-13-full", (text: string) => `${text}UNPROVEN public: nothing changed\n`, "open"],
  ["the Rosetta line in the QEMU run itself", "sandbox-debian-13-qemu", (text: string) => `${text}${rosettaLine}\n`, "open"],
  ["two of three glibc readings", "oldest-glibc", (text: string) => text.replace("ycoding-chrome-host needs glibc 2.34\n", ""), "reading of ycoding-chrome-host, found 0"],
  ["an empty glibc reading", "oldest-glibc", (text: string) => text.replace("ycoding-chrome-host needs glibc 2.34", "ycoding-chrome-host needs glibc "), "reading of ycoding-chrome-host"],
  ["a doubled glibc reading", "oldest-glibc", (text: string) => `${text}ycoding-native needs glibc 2.38\n`, "found 2"],
  ["a newer glibc reading", "oldest-glibc", (text: string) => text.replace("2.34", "2.39"), "newer than 2.38"],
  ["an unclosed suite program", "suite-debian-13-core", (text: string) => text.replace("CLOSED 1 of 1", "CLOSED 0 of 1"), "does not match the records on disk"],
  ["a suite of another source", "suite-debian-13-core", (text: string) => text.replace(/source=\w+/, `source=${"d".repeat(64)}`), "not the suite of this frozen source"],
  ["the Rosetta line that its QEMU run closes", "journey-debian-13-full", (text: string) => `${text}${rosettaLine}\n`, undefined],
] as const)("finalize-joint with %s in a proof log", async (_, step, change, message) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-log-"))
  try {
    await jointSet(root)
    await linuxArchive(root, jointVersion)
    await linuxProof(root)
    const log = path.join(root, `${step}.log`)
    const before = await Bun.file(log).text()
    const after = change(before)
    expect(after).not.toBe(before)
    await Bun.write(log, after)
    const proofFile = path.join(root, "proof.json")
    const proof = await Bun.file(proofFile).json() as LinuxProof
    await Bun.write(proofFile, JSON.stringify({ ...proof, checks: proof.checks.map((entry) => entry.step === step ? { ...entry, log: sha(after) } : entry) }))
    const result = execute(root, joint())
    expect(result.exitCode === 0, result.stderr.toString()).toBe(message === undefined)
    if (message) expect(result.stderr.toString()).toContain(message)
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test.each([
  ["no proof file", "the proof file is missing"],
  ["a proof of another version", "it is not for version 0.4.7"],
  ["version lines of 0.4.70 while the binary mentions 0.4.7", "it is not for version 0.4.7"],
  ["a proof of another source list", "another source list"],
  ["an archive swapped after the proof", "another Linux archive"],
  ["a check that is absent", "did not pass"],
  ["a missing suite", "suite on debian-13 (tui) did not pass"],
  ["a check that failed", "did not pass"],
  ["a failed entry beside a passed one", "did not pass"],
  ["a second entry for one check", "listed twice"],
  ["a contradictory second sandbox entry", "has no line"],
  ["an unknown check", "unknown check"],
  ["an unknown system", "unknown check"],
  ["an unknown sandbox mode", "unknown check"],
  ["an unknown key in the proof", "unknown key"],
  ["an unknown key in a check", "unknown key"],
  ["a check naming another step", "does not name its own step"],
  ["a changed log", "is not the one the proof names"],
  ["a missing log", "is missing beside the proof"],
  ["a changed fixture archive", "does not match the file beside the proof"],
  ["a changed checksum file", "does not match the file beside the proof"],
  ["a missing fixture record", "does not match the file beside the proof"],
  ["a sandbox accepted from a journey without its line", "has no line"],
])("finalize-joint refuses %s and leaves the output empty", async (kind, message) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-proof-"))
  try {
    await jointSet(root)
    await linuxArchive(root, jointVersion, { "ycoding-runtime": elf(`runtime ${jointVersion} built as 0.4.70`) })
    await linuxProof(root, jointVersion, (proof) => {
      if (kind === "a proof of another version") proof.version = "0.4.8"
      if (kind === "version lines of 0.4.70 while the binary mentions 0.4.7") proof.versions = ["ycoding-tui 0.4.7", "ycoding-runtime 0.4.70"]
      if (kind === "a proof of another source list") proof.source = "0".repeat(64)
      if (kind === "a check that is absent") proof.checks.shift()
      if (kind === "a missing suite") proof.checks.pop()
      if (kind === "a check that failed") proof.checks[0]!.result = "failed"
      const sandbox = proof.checks.find((entry) => entry.check === "sandbox")!
      if (kind === "a failed entry beside a passed one") proof.checks.push({ ...proof.checks[0]!, result: "failed" })
      if (kind === "a second entry for one check") proof.checks.push({ ...proof.checks[0]! })
      const journey = proof.checks.find((entry) => entry.step === `journey-${sandbox.system}-full`)!
      if (kind === "a contradictory second sandbox entry") proof.checks.push({ ...sandbox, mode: "journey", step: journey.step, log: journey.log })
      if (kind === "an unknown check") proof.checks.push({ ...proof.checks[0]!, check: "extra" })
      if (kind === "an unknown system") proof.checks.push({ ...proof.checks[0]!, system: "fedora-42" })
      if (kind === "an unknown sandbox mode") sandbox.mode = "rosetta"
      if (kind === "an unknown key in the proof") proof.note = "extra"
      if (kind === "an unknown key in a check") proof.checks[0]!.note = "extra"
      if (kind === "a check naming another step") sandbox.step = "journey-debian-13-full"
      if (kind === "a missing fixture record") delete (proof as Record<string, unknown>).fixture
      if (kind === "a sandbox accepted from a journey without its line") Object.assign(sandbox, { mode: "journey", step: journey.step, log: journey.log })
    })
    if (kind === "no proof file") await fs.rm(path.join(root, "proof.json"))
    if (kind === "a changed log") await fs.appendFile(path.join(root, "oldest-glibc.log"), "later line\n")
    if (kind === "a missing log") await fs.rm(path.join(root, "oldest-glibc.log"))
    if (kind === "a changed fixture archive") await Bun.write(path.join(root, "fixture-0.4.8", jointLinux("0.4.8")), "other fixture")
    if (kind === "a changed checksum file") await Bun.write(path.join(root, `package-${jointVersion}`, `ycoding-${jointVersion}-checksums.txt`), "other\n")
    if (kind === "an archive swapped after the proof") await linuxArchive(root, jointVersion, { "ycoding-chrome-host": elf("other bytes") })
    const result = execute(root, joint())
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr.toString()).toContain(message)
    expect(await fs.readdir(path.join(root, "release")).catch(() => [])).toEqual([])
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

async function releaseInputs(root: string) {
  return Promise.all(["first", "second"].map(async (name) => {
    await Bun.write(path.join(root, name), `${name} bytes\n`)
    return { name, source: path.join(root, name), digest: new Bun.CryptoHasher("sha256").update(`${name} bytes\n`).digest("hex") }
  }))
}

test.each([
  ["an input swapped between validation and copy", async (source: string, target: string) => {
    await Bun.write(target, source.endsWith("second") ? "other bytes\n" : await Bun.file(source).text())
  }, "Release input changed while it was published: second"],
  ["a copy failing halfway", async (source: string, target: string) => {
    if (source.endsWith("second")) throw new Error("synthetic disk full")
    await fs.copyFile(source, target)
  }, "synthetic disk full"],
])("publishing with %s leaves the output empty and the same publish then succeeds", async (_, copy, message) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-publish-"))
  try {
    const inputs = await releaseInputs(root)
    const output = path.join(root, "release")
    await expect(publishRelease(jointVersion, inputs, output, copy)).rejects.toThrow(message)
    expect(await fs.readdir(output)).toEqual([])
    expect((await fs.readdir(root)).sort()).toEqual(["first", "release", "second"])
    await publishRelease(jointVersion, inputs, output)
    expect((await fs.readdir(output)).sort()).toEqual(["first", "second", `ycoding-${jointVersion}-checksums.txt`])
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test("publishing into a filled output is refused and changes nothing there", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-publish-filled-"))
  try {
    const output = path.join(root, "release")
    await Bun.write(path.join(output, "first"), "earlier release\n")
    await expect(publishRelease(jointVersion, await releaseInputs(root), output)).rejects.toThrow("Release output must be empty")
    expect(await fs.readdir(output)).toEqual(["first"])
    expect(await Bun.file(path.join(output, "first")).text()).toBe("earlier release\n")
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})

test.each([
  ["no receipt", "has no current receipt"],
  ["a receipt for another archive", "has no current receipt"],
  ["a receipt of an older source", "has no current receipt"],
  ["a log that changed after its receipt", "has no current receipt"],
  ["a failed run", "contains \"FAILED something\""],
  ["no log", "is missing beside the proof"],
  ["a journey offered instead", "unknown check"],
] as const)("finalize-joint refuses a Debian 13 sandbox with %s", async (kind, message) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-joint-qemu-"))
  try {
    await jointSet(root)
    await linuxArchive(root, jointVersion)
    await linuxProof(root)
    const step = "sandbox-debian-13-qemu"
    const log = path.join(root, `${step}.log`)
    const recorded = path.join(root, `done/${step}.json`)
    const proofFile = path.join(root, "proof.json")
    const proof = await Bun.file(proofFile).json() as LinuxProof
    const sandbox = proof.checks.find((entry) => entry.step === step)!
    if (kind === "no receipt") await fs.rm(recorded)
    if (kind === "a receipt for another archive") await Bun.write(recorded, JSON.stringify({ ...await Bun.file(recorded).json(), archive: "0".repeat(64) }))
    if (kind === "a receipt of an older source") await Bun.write(recorded, JSON.stringify({ ...await Bun.file(recorded).json(), source: "0".repeat(64) }))
    if (kind === "a log that changed after its receipt" || kind === "a failed run") {
      await fs.appendFile(log, kind === "a failed run" ? "FAILED something\n" : "later\n")
      sandbox.log = sha(await Bun.file(log).text())
      if (kind === "a failed run") receipt(root, jointVersion, step)
    }
    if (kind === "no log") await fs.rm(log)
    if (kind === "a journey offered instead") {
      const journey = path.join(root, "journey-debian-13-full.log")
      await fs.appendFile(journey, "PASS full: a command runs inside bubblewrap and cannot write outside the workspace\n")
      const entry = proof.checks.find((item) => item.step === "journey-debian-13-full")!
      entry.log = sha(await Bun.file(journey).text())
      Object.assign(sandbox, { mode: "journey", step: entry.step, log: entry.log })
      await fs.rm(log)
      await fs.rm(recorded)
    }
    await Bun.write(proofFile, JSON.stringify(proof))
    const result = execute(root, joint())
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr.toString()).toContain(message)
    expect(await fs.readdir(path.join(root, "release")).catch(() => [])).toEqual([])
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
})
