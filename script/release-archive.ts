import { createHash } from "node:crypto"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { discordVoiceDirectory, discordVoiceManifest, discordVoiceRelativeBackend, discordVoiceTargets, firstLinuxVersion, includesLinuxArchive, isLinuxAlpha, predatesLinuxRelease, interactionApplication, interactionChromeHostExecutable, interactionExtensionDirectory, interactionExtensionFiles, includesDesktopArchive, legacyExtensionFiles, usesChromeHostLayout, usesInteractionLayout, usesNativeReleaseLayout, usesSplitLayout } from "./release-layout"

const targets = ["darwin-arm64", "darwin-x64", "linux-x64", "windows-x64"] as const
type Target = typeof targets[number]
const computerUseApplication = {
  name: "YCoding Computer Use.app",
  executable: "ycoding-computer-use",
  identifier: "app.ycoding.computer-use",
  displayName: "YCoding Computer Use",
}
const desktopApplication = "YCoding Desktop.app"
const runtimeExecutable = "ycoding-runtime"
const desktopExecutable = "ycoding-desktop"
const backendRuntime = `backend/${runtimeExecutable}`
const backendManifest = "backend-manifest.json"
const interactionAgent = `${interactionApplication.name}/Contents/Library/LaunchAgents/app.ycoding.interaction.agent.plist`
const runtimeMode = /^-[r-][w-]x[r-]-[x-][r-]-[x-][+@.]?$/

function helperPayload(app: { name: string; executable: string }, agent: boolean) {
  return [
    `${app.name}/`, `${app.name}/Contents/`, `${app.name}/Contents/Info.plist`,
    `${app.name}/Contents/MacOS/`, `${app.name}/Contents/MacOS/${app.executable}`,
    `${app.name}/Contents/Resources/`, `${app.name}/Contents/Resources/YCoding.icns`,
    `${app.name}/Contents/_CodeSignature/`, `${app.name}/Contents/_CodeSignature/CodeResources`,
    ...(agent ? [`${app.name}/Contents/Library/`, `${app.name}/Contents/Library/LaunchAgents/`, interactionAgent] : []),
  ]
}

function payload(binary: string, withApplication: boolean, version: string, agent: boolean) {
  const interaction = usesInteractionLayout(version)
  const app = interaction ? interactionApplication : computerUseApplication
  const extension = interaction ? interactionExtensionFiles : legacyExtensionFiles
  return [
    binary,
    ...(usesSplitLayout(version) ? [runtimeExecutable] : []),
    ...(usesChromeHostLayout(version) ? [interactionChromeHostExecutable] : []),
    `${interactionExtensionDirectory}/`,
    ...extension.map((file) => `${interactionExtensionDirectory}/${file}`),
    ...new Set(extension.filter((file) => file.includes("/")).map((file) => `${interactionExtensionDirectory}/${file.slice(0, file.lastIndexOf("/"))}/`)),
    ...(withApplication ? helperPayload(app, interaction && agent) : []),
  ].sort()
}

function includesApplication(target: Target, version: string) {
  if (!target.startsWith("darwin")) return false
  if (usesInteractionLayout(version)) return true
  const core = version.split("+")[0]!
  const numbers = core.split("-")[0]!.split(".").map(Number)
  return numbers[0]! > 0 || numbers[1]! > 7 || (numbers[1] === 7 && (numbers[2]! > 1 || (numbers[2] === 1 && !core.includes("-"))))
}

function filename(target: Target, version: string) {
  return `ycoding-${version}-${target}.${target === "windows-x64" ? "zip" : "tar.gz"}`
}

function executable(target: Target) {
  return target === "windows-x64" ? "ycoding.exe" : "ycoding"
}

function archiveExecutable(target: Target, version: string) {
  return target !== "windows-x64" && usesNativeReleaseLayout(version) ? "ycoding-native" : executable(target)
}

function desktopFilename(version: string) {
  return `YCoding-Desktop-v${version}-darwin-arm64.zip`
}

function releaseTargets(version: string): readonly Target[] {
  if (version === firstLinuxVersion) return ["linux-x64"]
  return usesNativeReleaseLayout(version) ? ["darwin-arm64"] : targets
}

export function releaseArchives(version: string) {
  return [...releaseTargets(version).map((target) => filename(target, version)), ...(includesDesktopArchive(version) ? [desktopFilename(version)] : [])]
}

export function historicalRustArchives(version: string) {
  if (!/^0\.13\.0(?:$|[+-])/.test(version)) return undefined
  return [...targets.map((target) => filename(target, version)), desktopFilename(version)]
}

function desktopPayload(hash: string) {
  return ["", "Contents/", "Contents/Frameworks/", "Contents/Info.plist", "Contents/MacOS/", "Contents/MacOS/launcher", "Contents/Resources/", "Contents/Resources/AppIcon.icns", "Contents/Resources/metadata.json", `Contents/Resources/${hash}.tar.zst`, "Contents/_CodeSignature/", "Contents/_CodeSignature/CodeResources"]
    .map((entry) => `${desktopApplication}/${entry}`)
    .sort()
}

const nativeDesktopPayload = ["", "Contents/", "Contents/Info.plist", "Contents/MacOS/", `Contents/MacOS/${desktopExecutable}`, "Contents/Resources/",
  "Contents/Resources/AppIcon.icns", "Contents/Resources/backend/", `Contents/Resources/${backendRuntime}`, `Contents/Resources/${backendManifest}`,
  "Contents/_CodeSignature/", "Contents/_CodeSignature/CodeResources"].map((entry) => `${desktopApplication}/${entry}`).sort()
const speechLibrary = "Contents/Frameworks/libycoding_speech.dylib"
const nativeSpeechPayload = [...nativeDesktopPayload, ...["Contents/Frameworks/", speechLibrary].map((entry) => `${desktopApplication}/${entry}`)].sort()
const helpers = `${desktopApplication}/Contents/Helpers/`
const helperBinary = `${helpers}${interactionApplication.name}/Contents/MacOS/${interactionApplication.executable}`
const nativeInteractionPayload = [...nativeSpeechPayload, helpers, ...helperPayload(interactionApplication, true).map(entry => `${helpers}${entry}`)].sort()
const nativeLayout = (entries: string[]) => [nativeDesktopPayload, nativeSpeechPayload, nativeInteractionPayload].some((expected) => JSON.stringify(entries) === JSON.stringify(expected))

function nativeDesktopDigest(manifest: string, plist: string, version: string, voice: Record<string, string>) {
  const dictionary = /^(?:<\?xml version="1\.0" encoding="UTF-8"\?>\s*)?(?:<!DOCTYPE plist PUBLIC "-\/\/Apple\/\/DTD PLIST 1\.0\/\/EN" "http:\/\/www\.apple\.com\/DTDs\/PropertyList-1\.0\.dtd">\s*)?<plist version="1\.0">\s*<dict>([\s\S]*?)<\/dict>\s*<\/plist>\s*$/.exec(plist)?.[1]
  const property = /<key>([A-Za-z0-9]+)<\/key>\s*<string>([^<>&]*)<\/string>/g
  if (dictionary === undefined || dictionary.replace(property, "").trim()) throw new Error("Invalid desktop release payload: Info.plist")
  const properties = [...dictionary.matchAll(property)]
  const values = new Map(properties.map((match) => [match[1], match[2]]))
  if (values.size !== properties.length) throw new Error("Invalid desktop release payload: duplicate Info.plist key")
  const core = version.split(/[+-]/, 1)[0]!
  for (const [key, value] of [["CFBundleIdentifier", "app.ycoding.desktop"], ["CFBundleExecutable", desktopExecutable], ["CFBundleIconFile", "AppIcon.icns"],
    ["CFBundleVersion", core], ["CFBundleShortVersionString", core], ["YCodingReleaseVersion", version]] as const)
    if (values.get(key) !== value) throw new Error(`Invalid desktop release payload: ${key}`)

  return verifyBackendManifest(manifest, version, voice)
}

const object = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

function verifyBackendManifest(manifest: string, version: string, voice: Record<string, string>) {
  if (Buffer.byteLength(manifest) > 1024 * 1024) throw new Error("Invalid desktop release payload: backend manifest size")
  const count = 1 + Object.keys(voice).length
  const parsed: unknown = (() => { try { return JSON.parse(manifest) } catch { return undefined } })()
  if (!object(parsed) || Object.keys(parsed).length !== 2 || parsed.version !== version || !object(parsed.files) || Object.keys(parsed.files).length !== count ||
    [...manifest.matchAll(/"(?:[^"\\]|\\.)*"([ \t\n\r]*:)?/gs)].filter((match) => match[1] !== undefined).length !== count + 2)
    throw new Error("Invalid desktop release payload: backend manifest")
  for (const [file, sha] of Object.entries(voice)) {
    if (parsed.files[file] !== sha) throw new Error("Invalid desktop release payload: backend helper digest mismatch")
  }
  const digest = parsed.files[backendRuntime]
  if (typeof digest !== "string" || !/^[a-f0-9]{64}$/.test(digest)) throw new Error("Invalid desktop release payload: backend manifest runtime digest")
  return digest
}

function desktopHash(metadata: string, plist: string) {
  const parsed: unknown = (() => { try { return JSON.parse(metadata) } catch { return undefined } })()
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) throw new Error("Invalid desktop release payload: metadata")
  const fields = parsed as Record<string, unknown>
  if (fields.identifier !== "app.ycoding.desktop" || fields.name !== "YCoding Desktop" || fields.channel !== "stable" || typeof fields.hash !== "string" || !/^[0-9a-z]+$/.test(fields.hash))
    throw new Error("Invalid desktop release payload: metadata")
  for (const [key, value] of [["CFBundleIdentifier", "app.ycoding.desktop"], ["CFBundleExecutable", "launcher"], ["CFBundleIconFile", "AppIcon"]] as const)
    if (!new RegExp(`<key>${key}</key>\\s*<string>${value.replaceAll(".", "\\.")}</string>`).test(plist)) throw new Error(`Invalid desktop release payload: ${key}`)
  return fields.hash
}

function run(command: string[], cwd?: string) {
  const result = Bun.spawnSync(command, { cwd, env: { ...process.env, COPYFILE_DISABLE: "1" }, stdout: "pipe", stderr: "pipe" })
  if (result.exitCode !== 0) throw new Error(`Release archive command failed (${command[0]}): ${result.stderr.toString().slice(0, 2000)}`)
  return result.stdout.toString().replaceAll("\r\n", "\n")
}

async function archiveDigest(command: string[]) {
  const child = Bun.spawn(command, { stdout: "pipe", stderr: "inherit" })
  const hash = createHash("sha256")
  for await (const chunk of child.stdout) hash.update(chunk)
  if (await child.exited !== 0) throw new Error("Failed to read runtime bytes from release archive")
  return hash.digest("hex")
}

const desktopDiscordVoicePrefix = `${desktopApplication}/Contents/Resources/${discordVoiceRelativeBackend}/`
const cliDiscordVoicePrefix = `${discordVoiceDirectory}/`
const discordVoiceNode = (target: Target) => target === "windows-x64" ? "node.exe" : "node"
const discordVoiceCoreFiles = (target: Target) => [discordVoiceManifest, discordVoiceNode(target), "src/cli.ts", "package.json"]

function discordVoiceTarget(target: Target) {
  return target === "darwin-arm64" || target === "linux-x64" || target === "windows-x64"
    ? discordVoiceTargets[target]
    : undefined
}

function checkDiscordVoiceWithSdk(args: string[], label: string) {
  const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "yecho-sdk.py"), ...args], {
    stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 60_000,
  })
  if (result.exitCode !== 0) {
    throw new Error(`${label}: ${result.stderr.toString().trim() || result.stdout.toString().trim() || "unverified Discord voice helper"}`)
  }
  return result.stdout.toString()
}

async function verifyDiscordVoiceDirectory(directory: string, target: Target) {
  const yechoTarget = discordVoiceTarget(target)
  if (!yechoTarget) throw new Error(`Invalid release payload: Discord voice helper is unsupported for ${target}`)
  checkDiscordVoiceWithSdk(["--check-helper", directory, "--target", yechoTarget], "Invalid release payload: Discord voice helper")
  return fileDigest(path.join(directory, discordVoiceManifest))
}

async function desktopVoiceFiles(directory: string): Promise<Record<string, string>> {
  const digest = await verifyDiscordVoiceDirectory(directory, "darwin-arm64")
  const manifest = await fs.readFile(path.join(directory, discordVoiceManifest))
  if (createHash("sha256").update(manifest).digest("hex") !== digest) throw new Error("Discord helper manifest changed")
  const entries: unknown = JSON.parse(manifest.toString("utf8"))
  if (!object(entries)) throw new Error("Invalid Discord helper inventory")
  const files: Record<string, string> = { [discordVoiceRelativeBackend + "/" + discordVoiceManifest]: digest }
  for (const [name, value] of Object.entries(entries)) {
    if (typeof value !== "string" || !/^[0-9a-f]{64}$/.test(value)) throw new Error("Invalid helper checksum")
    files[discordVoiceRelativeBackend + "/" + name] = value
  }
  return files
}

export async function desktopBackendManifest(resources: string, version: string) {
  const files = await fs.readdir(path.join(resources, "backend"))
  if (files.some((file) => file !== runtimeExecutable && file !== discordVoiceDirectory)) throw new Error("Unexpected Desktop backend file")
  const voice = files.includes(discordVoiceDirectory) ? await desktopVoiceFiles(path.join(resources, discordVoiceRelativeBackend)) : {}
  const runtime = await fileDigest(path.join(resources, backendRuntime))
  const manifest = JSON.stringify({ version, files: { [backendRuntime]: runtime, ...voice } }) + "\n"
  verifyBackendManifest(manifest, version, voice)
  return manifest
}

function verifyDiscordVoiceRelative(runtime: string, target: Target) {
  const yechoTarget = discordVoiceTarget(target)
  if (!yechoTarget) throw new Error(`Invalid release payload: Discord voice helper is unsupported for ${target}`)
  checkDiscordVoiceWithSdk(["--check-relative", runtime, "--target", yechoTarget], "Invalid release payload: Discord voice relative lookup")
}

function splitDiscordVoiceEntries(entries: readonly string[], prefix: string, target: Target, version: string) {
  const rootEntry = prefix.slice(0, -1)
  if (entries.includes(rootEntry)) throw new Error("Invalid release archive entries: discord-voice must be a directory")
  const voice = entries.filter((entry) => entry.startsWith(prefix))
  if (voice.length === 0) return { rest: [...entries], voice: [] as string[] }
  if (!usesSplitLayout(version)) throw new Error(`Invalid release archive entries: discord-voice requires split layout (${version})`)
  if (!discordVoiceTarget(target)) throw new Error(`Invalid release archive entries: discord-voice is unsupported for ${target}`)
  if (voice.length > 8192) throw new Error("Invalid release archive entries: discord-voice exceeds entry limit")
  const seen = new Set<string>()
  const required = new Set(discordVoiceCoreFiles(target).map((name) => `${prefix}${name}`))
  for (const name of voice) {
    const trimmed = name.replace(/\/$/, "")
    if (["*", "?", "[", "]"].some((char) => trimmed.includes(char)))
      throw new Error("Invalid release archive entries: wildcard in discord-voice path")
    if (!trimmed || trimmed.startsWith("/") || trimmed.includes("//") || trimmed.includes("\\") || /[\x00-\x1f\x7f]/.test(trimmed) || /(?:^|\/)\.\.?(?:\/|$)/.test(trimmed))
      throw new Error(`Invalid release archive entries: unsafe discord-voice path ${name}`)
    const key = trimmed.toLowerCase()
    if (seen.has(key)) throw new Error(`Invalid release archive entries: duplicate discord-voice path ${name}`)
    seen.add(key)
    required.delete(name)
  }
  if (required.size > 0)
    throw new Error(`Invalid release archive entries: discord-voice missing ${[...required].join(", ")}`)
  return { rest: entries.filter((entry) => !entry.startsWith(prefix)), voice }
}

async function tree(directory: string, prefix = "", allowEmptyUnder?: string): Promise<string[]> {
  return (await Promise.all((await fs.readdir(directory)).map(async (name) => {
    const relative = `${prefix}${name}`
    const info = await fs.lstat(path.join(directory, name))
    if (info.isDirectory()) return [`${relative}/`, ...await tree(path.join(directory, name), `${relative}/`, allowEmptyUnder)]
    const allowEmpty = allowEmptyUnder !== undefined && relative.startsWith(allowEmptyUnder)
    if (!info.isFile() || info.isSymbolicLink() || (!allowEmpty && info.size === 0)) throw new Error(`Invalid release payload: ${relative}`)
    return [relative]
  }))).flat().sort()
}

async function validatePayload(directory: string, target: Target, version: string) {
  const withApplication = target.startsWith("darwin")
  const app = usesInteractionLayout(version) ? interactionApplication : computerUseApplication
  const entries = await tree(directory, "", cliDiscordVoicePrefix)
  const split = splitDiscordVoiceEntries(entries, cliDiscordVoicePrefix, target, version)
  if (JSON.stringify(split.rest.sort()) !== JSON.stringify(payload(executable(target), withApplication, version, split.rest.includes(interactionAgent))))
    throw new Error("Invalid release payload: unexpected or missing entries")
  for (const file of [target === "windows-x64" ? undefined : "ycoding", withApplication ? `${app.name}/Contents/MacOS/${app.executable}` : undefined].filter((file) => file !== undefined))
    if (((await fs.stat(path.join(directory, file))).mode & 0o111) === 0) throw new Error(`Invalid release payload: ${file} is not executable`)
  if (usesSplitLayout(version) && ((await fs.stat(path.join(directory, runtimeExecutable))).mode & 0o7122) !== 0o100)
    throw new Error(`Invalid release payload: ${runtimeExecutable} has an invalid executable mode`)
  if (usesChromeHostLayout(version) && ((await fs.stat(path.join(directory, interactionChromeHostExecutable))).mode & 0o7122) !== 0o100)
    throw new Error(`Invalid release payload: ${interactionChromeHostExecutable} has an invalid executable mode`)
  if (split.voice.length > 0) {
    await verifyDiscordVoiceDirectory(path.join(directory, discordVoiceDirectory), target)
    verifyDiscordVoiceRelative(path.join(directory, runtimeExecutable), target)
  }
  if (!withApplication) return split.voice.length > 0
  const plist = await Bun.file(path.join(directory, app.name, "Contents/Info.plist")).text()
  for (const [key, value] of [["CFBundleIdentifier", app.identifier], ["CFBundleDisplayName", app.displayName], ["CFBundleIconFile", "YCoding.icns"]])
    if (!plist.includes(`<key>${key}</key><string>${value}</string>`)) throw new Error(`Invalid release payload: ${key}`)
  return split.voice.length > 0
}

async function validateArchive(file: string, target: Target, version: string): Promise<string | undefined> {
  const info = await fs.lstat(file)
  if (!info.isFile() || info.isSymbolicLink() || info.size === 0) throw new Error("Invalid release archive file")
  const binary = archiveExecutable(target, version)
  const zip = target === "windows-x64"
  if (zip && process.platform === "win32") {
    const [header, listing] = run(["7z", "l", "-slt", file]).split(/\n-{10,}\n/)
    if (!listing || !/^Type = zip$/m.test(header!)) throw new Error("Invalid release archive listing")
    const entries = listing.trim().split(/\n\n+/).map((entry) => {
      const name = /^Path = (.+)$/m.exec(entry)?.[1]
      const folder = /^Folder = \+$/m.test(entry) || /^Attributes = D/m.test(entry)
      if (!name || /^Symbolic Link =|^Hard Link =|^Attributes = .*\blrwx/m.test(entry) ||
        !folder && !/^Size = [1-9]\d*$/m.test(entry) && !name.replaceAll("\\", "/").startsWith(cliDiscordVoicePrefix))
        throw new Error("Invalid release archive entry")
      return `${name.replaceAll("\\", "/").replace(/\/$/, "")}${folder ? "/" : ""}`
    })
    const split = splitDiscordVoiceEntries(entries.sort(), cliDiscordVoicePrefix, target, version)
    if (JSON.stringify(split.rest.sort()) !== JSON.stringify(payload(binary, includesApplication(target, version), version, false))) throw new Error("Invalid release archive entries")
    run(["7z", "t", file])
    if (split.voice.length === 0) return undefined
    const temp = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-discord-voice-verify-"))
    try {
      run(["7z", "x", "-y", `-o${temp}`, file, `${discordVoiceDirectory}/*`])
      return await verifyDiscordVoiceDirectory(path.join(temp, discordVoiceDirectory), target)
    } finally {
      await fs.rm(temp, { recursive: true, force: true })
    }
  }
  const names = run(zip ? ["unzip", "-Z1", file] : ["tar", "-tzf", file]).replace(/\n$/, "").split("\n")
  const split = splitDiscordVoiceEntries(names, cliDiscordVoicePrefix, target, version)
  if (JSON.stringify([...split.rest].sort()) !== JSON.stringify(payload(binary, includesApplication(target, version), version, split.rest.includes(interactionAgent)))) throw new Error("Invalid release archive entries")
  const modes = run(zip ? ["unzip", "-Z", "-l", file] : ["tar", "-tzvf", file]).split("\n").filter((line) => /^[bcdhlps-][rwx-]/.test(line))
  if (modes.length !== names.length) throw new Error("Invalid release archive modes")
  const voiceNode = `${cliDiscordVoicePrefix}${discordVoiceNode(target)}`
  for (const [index, name] of names.entries()) {
    const mode = modes[index]!.split(/\s/)[0]!
    if (mode[0] !== (name.endsWith("/") ? "d" : "-")) throw new Error("Invalid release archive entry type")
    if (!zip && (name === binary || name.includes("/Contents/MacOS/") && !name.endsWith("/")) && !mode.includes("x")) throw new Error("Invalid release archive executable mode")
    if (usesSplitLayout(version) && name === runtimeExecutable) {
      const fields = modes[index]!.split(/\s+/)
      if (!runtimeMode.test(mode) || !(Number(fields[1]?.includes("/") ? fields[2] : fields[4]) > 0)) throw new Error("Invalid release archive executable mode or empty runtime")
    }
    if (!zip && name === voiceNode && !runtimeMode.test(mode)) throw new Error("Invalid release archive executable mode for discord-voice/node")
    if (zip && !name.endsWith("/") && !name.startsWith(cliDiscordVoicePrefix) && !(Number(modes[index]!.trim().split(/\s+/)[3]) > 0)) throw new Error("Invalid release archive empty entry")
  }
  if (zip) run(["unzip", "-t", file])
  if (split.voice.length === 0) return undefined
  const temp = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-discord-voice-verify-"))
  try {
    if (zip) run(["unzip", "-q", file, `${cliDiscordVoicePrefix}*`, "-d", temp])
    else run(["tar", "-xzf", file, "-C", temp, discordVoiceDirectory])
    return await verifyDiscordVoiceDirectory(path.join(temp, discordVoiceDirectory), target)
  } finally {
    await fs.rm(temp, { recursive: true, force: true })
  }
}

async function validateDesktopPayload(app: string, version: string) {
  if (path.basename(app) !== desktopApplication) throw new Error("Invalid desktop release payload: application name")
  if (!(await fs.lstat(app)).isDirectory()) throw new Error("Invalid desktop release payload: application directory")
  const contents = path.join(app, "Contents")
  const entries = [`${desktopApplication}/`, ...(await tree(app, "", `Contents/Resources/${discordVoiceRelativeBackend}/`)).map((entry) => `${desktopApplication}/${entry}`)].sort()
  if (usesSplitLayout(version)) {
    const split = splitDiscordVoiceEntries(entries, desktopDiscordVoicePrefix, "darwin-arm64", version)
    if (!nativeLayout(split.rest.sort())) throw new Error("Invalid desktop release payload: unexpected or missing entries")
    const speech = await fs.lstat(path.join(app, speechLibrary)).catch(() => undefined)
    if (!speech?.isFile() || speech.size === 0) throw new Error("Invalid desktop release payload: speech library")
    const resources = path.join(contents, "Resources")
    const runtime = path.join(resources, backendRuntime)
    for (const file of [path.join(contents, "MacOS", desktopExecutable), runtime, ...(entries.includes(helperBinary) ? [path.join(path.dirname(app), helperBinary)] : [])])
      if (((await fs.stat(file)).mode & 0o7122) !== 0o100) throw new Error("Invalid desktop release payload: executable mode")
    const voice = split.voice.length ? await desktopVoiceFiles(path.join(resources, discordVoiceRelativeBackend)) : {}
    const digest = nativeDesktopDigest(await Bun.file(path.join(resources, backendManifest)).text(), await Bun.file(path.join(contents, "Info.plist")).text(), version, voice)
    const hash = createHash("sha256")
    for await (const chunk of Bun.file(runtime).stream()) hash.update(chunk)
    if (hash.digest("hex") !== digest) throw new Error("Invalid desktop release payload: backend runtime digest mismatch")
    if (split.voice.length > 0) {
      verifyDiscordVoiceRelative(runtime, "darwin-arm64")
    }
    return
  }
  const hash = desktopHash(await Bun.file(path.join(contents, "Resources/metadata.json")).text().catch(() => ""), await Bun.file(path.join(contents, "Info.plist")).text().catch(() => ""))
  if (JSON.stringify(entries) !== JSON.stringify(desktopPayload(hash))) throw new Error("Invalid desktop release payload: unexpected or missing entries")
  if (((await fs.stat(path.join(contents, "MacOS/launcher"))).mode & 0o111) === 0) throw new Error("Invalid desktop release payload: launcher is not executable")
}

async function validateDesktopArchive(file: string, version: string): Promise<{ runtimeDigest?: string; discordVoiceDigest?: string }> {
  const info = await fs.lstat(file)
  if (!info.isFile() || info.isSymbolicLink() || info.size === 0) throw new Error("Invalid desktop release archive file")
  const names = run(["unzip", "-Z1", file]).replace(/\n$/, "").split("\n")
  const native = usesSplitLayout(version)
  const zipContents = `${desktopApplication}/Contents`
  const zipRuntime = `${zipContents}/Resources/${backendRuntime}`
  const sorted = [...names].sort()
  const split = native ? splitDiscordVoiceEntries(sorted, desktopDiscordVoicePrefix, "darwin-arm64", version) : { rest: sorted, voice: [] as string[] }
  if (native ? !nativeLayout(split.rest.sort()) : JSON.stringify(sorted) !== JSON.stringify(desktopPayload(desktopHash(run(["unzip", "-p", file, `${zipContents}/Resources/metadata.json`]), run(["unzip", "-p", file, `${zipContents}/Info.plist`])))))
    throw new Error("Invalid desktop release archive entries")
  const modes = run(["unzip", "-Z", "-l", file]).split("\n").filter((line) => /^[bcdhlps-][rwx-]/.test(line))
  if (modes.length !== names.length) throw new Error("Invalid desktop release archive modes")
  const voiceNode = `${desktopDiscordVoicePrefix}${discordVoiceNode("darwin-arm64")}`
  for (const [index, name] of names.entries()) {
    const mode = modes[index]!.split(/\s/)[0]!
    if (mode[0] !== (name.endsWith("/") ? "d" : "-")) throw new Error("Invalid desktop release archive entry type")
    if (name.endsWith("/MacOS/launcher") && !mode.includes("x")) throw new Error("Invalid desktop release archive executable mode")
    if (native && !name.endsWith("/")) {
      if (!name.startsWith(desktopDiscordVoicePrefix) && !(Number(modes[index]!.split(/\s+/)[3]) > 0)) throw new Error("Invalid desktop release archive empty entry")
      if ((name === `${zipContents}/MacOS/${desktopExecutable}` || name === zipRuntime || name === helperBinary || name === voiceNode) && !runtimeMode.test(mode))
        throw new Error("Invalid desktop release archive executable mode")
    }
  }
  run(["unzip", "-t", file])
  if (!native) return {}
  const voice: Record<string, string> = {}
  if (split.voice.length > 0) {
    const temp = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-desktop-voice-verify-"))
    try {
      run(["unzip", "-q", file, `${desktopDiscordVoicePrefix}*`, "-d", temp])
      const extractedVoice = path.join(temp, desktopApplication, "Contents/Resources", discordVoiceRelativeBackend)
      Object.assign(voice, await desktopVoiceFiles(extractedVoice))
    } finally {
      await fs.rm(temp, { recursive: true, force: true })
    }
  }
  const digest = nativeDesktopDigest(run(["unzip", "-p", file, `${zipContents}/Resources/${backendManifest}`]), run(["unzip", "-p", file, `${zipContents}/Info.plist`]), version, voice)
  if (await archiveDigest(["unzip", "-p", file, zipRuntime]) !== digest) throw new Error("Invalid desktop release archive backend runtime digest mismatch")
  return { runtimeDigest: digest, discordVoiceDigest: voice[discordVoiceRelativeBackend + "/" + discordVoiceManifest] }
}

async function createDesktop(version: string, app: string, output: string) {
  await validateDesktopPayload(app, version)
  await fs.mkdir(output, { recursive: true })
  const file = path.join(output, desktopFilename(version))
  if (await Bun.file(file).exists()) throw new Error("Release archive already exists")
  run(["ditto", "-c", "-k", "--norsrc", "--noextattr", "--noqtn", "--noacl", "--keepParent", app, file])
  await validateDesktopArchive(file, version)
  console.log(`Prepared ${desktopFilename(version)}`)
}

async function create(target: Target, version: string, directory: string, output: string) {
  const hasDiscordVoice = await validatePayload(directory, target, version)
  await fs.mkdir(output, { recursive: true })
  const file = path.join(output, filename(target, version))
  if (await Bun.file(file).exists()) throw new Error("Release archive already exists")
  const app = usesInteractionLayout(version) ? interactionApplication : computerUseApplication
  const binary = archiveExecutable(target, version)
  const entries = [...(usesSplitLayout(version) ? [runtimeExecutable] : []),
    ...(usesChromeHostLayout(version) ? [interactionChromeHostExecutable] : []),
    ...(hasDiscordVoice ? [discordVoiceDirectory] : []),
    interactionExtensionDirectory, ...(includesApplication(target, version) ? [app.name] : [])]
  const ownership = target !== "linux-x64" ? []
    : process.platform === "linux" ? ["--owner=root:0", "--group=root:0"]
    : ["--uid", "0", "--gid", "0", "--uname", "root", "--gname", "root"]
  const tar = ["tar", "-czf", file, ...ownership]
  if (binary !== executable(target)) {
    const staging = await fs.mkdtemp(path.join(output, ".native-release-"))
    try {
      await fs.copyFile(path.join(directory, executable(target)), path.join(staging, binary))
      run([...tar, "-C", staging, binary, "-C", directory, ...entries])
    } finally {
      await fs.rm(staging, { recursive: true, force: true })
    }
  } else {
    run(target !== "windows-x64" ? [...tar, binary, ...entries]
      : process.platform === "win32" ? ["7z", "a", "-tzip", "-mm=Deflate", file, binary, ...entries]
      : ["zip", "-qr", file, binary, ...entries], directory)
  }
  await validateArchive(file, target, version)
  console.log(`Prepared ${filename(target, version)}`)
}

async function fileDigest(file: string) {
  const info = await fs.lstat(file)
  if (!info.isFile()) throw new Error("Invalid release archive file")
  const hash = createHash("sha256")
  for await (const chunk of Bun.file(file).stream()) hash.update(chunk)
  return hash.digest("hex")
}

export async function publishRelease(
  version: string,
  inputs: readonly { name: string; source: string; digest: string }[],
  output: string,
  copy: (source: string, target: string) => Promise<void> = fs.copyFile,
) {
  await fs.mkdir(output, { recursive: true })
  if ((await fs.readdir(output)).length !== 0) throw new Error("Release output must be empty")
  const staging = await fs.mkdtemp(path.join(path.dirname(output), ".release-"))
  try {
    for (const input of inputs) {
      await copy(input.source, path.join(staging, input.name))
      if (await fileDigest(path.join(staging, input.name)) !== input.digest)
        throw new Error(`Release input changed while it was published: ${input.name}`)
    }
    await Bun.write(path.join(staging, `ycoding-${version}-checksums.txt`), inputs.map((input) => `${input.digest}  ${input.name}\n`).join(""))
    await fs.chmod(staging, 0o755)
    await fs.rmdir(output)
    await fs.rename(staging, output)
  } finally {
    await fs.rm(staging, { recursive: true, force: true })
  }
}

function onlyKeys(value: object, allowed: readonly string[], name: string) {
  const unknown = Object.keys(value).find((key) => !allowed.includes(key))
  if (unknown) throw new Error(`Invalid Linux proof: unknown key ${unknown} in ${name}`)
}

async function proofFileDigest(folder: string, name: string) {
  const file = path.join(folder, name)
  if (!(await Bun.file(file).exists())) throw new Error(`Invalid Linux proof: ${name} is missing beside the proof`)
  return fileDigest(file)
}

type RecordedFile = { name?: string; size?: number; sha256?: string }
type RecordedCheck = { check: string; system: string; mode: string; step?: string; statement?: string; log?: string; result: string }
type RequiredCheck = { check: string; system: string; mode: string; step: string; journey?: string; journeyProves?: boolean; statement?: string; requires: string[]; readings?: string[]; floor?: string }

const unprovenUnderRosetta = "UNPROVEN full: this bubblewrap cannot run under Rosetta emulation; the command did not run"

async function validateProof(proofFile: string, sourceList: string, version: string, archive: { name: string; size: number; digest: string }) {
  if (!(await Bun.file(proofFile).exists())) throw new Error("Invalid Linux proof: the proof file is missing")
  const proof = await Bun.file(proofFile).json() as {
    version?: string
    source?: string
    versions?: string[]
    archive?: RecordedFile
    checksums?: RecordedFile
    fixture?: RecordedFile
    fixtureChecksums?: RecordedFile
    checks?: RecordedCheck[]
  }
  if (proof.version !== version || JSON.stringify(proof.versions) !== JSON.stringify([`ycoding-tui ${version}`, `ycoding-runtime ${version}`]))
    throw new Error(`Invalid Linux proof: it is not for version ${version}`)
  if (proof.source !== await fileDigest(sourceList)) throw new Error("Invalid Linux proof: it is for another source list")
  if (proof.archive?.name !== archive.name || proof.archive.size !== archive.size || proof.archive.sha256 !== archive.digest)
    throw new Error("Invalid Linux proof: it is for another Linux archive")
  onlyKeys(proof, ["version", "source", "versions", "archive", "checksums", "fixture", "fixtureChecksums", "checks"], "the proof")
  const folder = path.dirname(proofFile)
  const next = isLinuxAlpha(version) ? "0.4.8" : version.replace(/[0-9]+$/, (patch) => String(Number(patch) + 1))
  const sets = [
    { packaged: proof.archive, checksums: proof.checksums, directory: `package-${version}`, release: version },
    { packaged: proof.fixture, checksums: proof.fixtureChecksums, directory: `fixture-${next}`, release: next },
  ]
  for (const set of sets) {
    const files = [
      { recorded: set.packaged, name: filename("linux-x64", set.release) },
      { recorded: set.checksums, name: `ycoding-${set.release}-checksums.txt` },
    ]
    for (const file of files) {
      const relative = path.join(set.directory, file.name)
      const digest = await proofFileDigest(folder, relative)
      if (!file.recorded || file.recorded.name !== file.name || file.recorded.sha256 !== digest || file.recorded.size !== (await fs.stat(path.join(folder, relative))).size)
        throw new Error(`Invalid Linux proof: ${file.name} does not match the file beside the proof`)
      onlyKeys(file.recorded, ["name", "size", "sha256"], file.name)
    }
    if (await Bun.file(path.join(folder, set.directory, files[1]!.name)).text() !== `${set.packaged!.sha256}  ${files[0]!.name}\n`)
      throw new Error(`Invalid Linux proof: ${files[1]!.name} does not list ${files[0]!.name}`)
  }
  const required = await Bun.file(path.join(import.meta.dir, "linux/checks.json")).json() as RequiredCheck[]
  const matched = await Promise.all((proof.checks ?? []).map(async (entry) => {
    const needed = required.find((item) => item.check === entry.check && item.system === entry.system &&
      (entry.mode === item.mode || entry.mode === "journey" && item.journeyProves === true))
    const label = `${entry.check} on ${entry.system} (${entry.mode})`
    if (!needed) throw new Error(`Invalid Linux proof: unknown check ${label}`)
    onlyKeys(entry, ["check", "system", "mode", "statement", "step", "log", "result"], label)
    if (entry.result !== "passed") throw new Error(`Invalid Linux proof: ${label} did not pass`)
    const step = (entry.mode === "journey" ? needed.journey! : needed.step).replace("{version}", version)
    if (entry.step !== step || entry.statement !== needed.statement) throw new Error(`Invalid Linux proof: ${label} does not name its own step and statement`)
    if (entry.log !== await proofFileDigest(folder, `${step}.log`)) throw new Error(`Invalid Linux proof: the log of ${step} is not the one the proof names`)
    const lines = (await Bun.file(path.join(folder, `${step}.log`)).text()).split("\n")
    if (needed.check === "suite") await (await import("./linux/suite-proof")).validateSuite(folder, sourceList, proof.source!, step, needed)
    const failed = needed.check === "suite" ? undefined : lines.find((line) => line.includes("FAILED"))
    if (failed) throw new Error(`Invalid Linux proof: the log of ${step} contains "${failed}"`)
    const emulated = required.some((item) => item.journey?.replace("{version}", version) === step &&
      proof.checks!.some((other) => other.check === item.check && other.system === item.system && other.mode === "qemu"))
    const open = lines.find((line) => line.startsWith("UNPROVEN ") && !(emulated && line === unprovenUnderRosetta))
    if (open) throw new Error(`Invalid Linux proof: the log of ${step} leaves "${open}" open`)
    for (const program of needed.readings ?? []) {
      const prefix = `${program} needs glibc `
      const found = lines.filter((line) => line.startsWith(prefix)).map((line) => line.slice(prefix.length))
      if (found.length !== 1 || !/^[0-9]+(\.[0-9]+)+$/.test(found[0]!))
        throw new Error(`Invalid Linux proof: the log of ${step} needs one readable glibc reading of ${program}, found ${found.length}`)
      if (found[0]!.localeCompare(needed.floor!, "en", { numeric: true }) > 0)
        throw new Error(`Invalid Linux proof: ${program} needs glibc ${found[0]}, newer than ${needed.floor}`)
    }
    const absent = needed.requires.map((line) => line.replaceAll("{version}", version)).find((line) => !lines.includes(line))
    if (absent) throw new Error(`Invalid Linux proof: the log of ${step} has no line "${absent}"`)
    if (entry.mode === "qemu") {
      const receipt = Bun.file(path.join(folder, "done", `${step}.json`))
      const current = { step, system: needed.system, mode: needed.mode, source: proof.source, version, next, log: entry.log, archive: proof.archive!.sha256, fixture: proof.fixture!.sha256 }
      if (!(await receipt.exists()) || !Bun.deepEquals(await receipt.json(), current))
        throw new Error(`Invalid Linux proof: ${label} has no current receipt`)
    }
    return needed
  }))
  const missing = required.find((needed) => !matched.includes(needed))
  if (missing) throw new Error(`Invalid Linux proof: ${missing.check} on ${missing.system} (${missing.mode}) did not pass`)
  if (new Set(matched).size !== matched.length) throw new Error("Invalid Linux proof: a check is listed twice")
}

async function validateLinuxPrograms(archive: string, version: string) {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-linux-programs-"))
  try {
    run(["tar", "-xzf", archive, "-C", directory, "ycoding-native", runtimeExecutable, interactionChromeHostExecutable])
    for (const name of ["ycoding-native", runtimeExecutable, interactionChromeHostExecutable]) {
      const bytes = Buffer.from(await Bun.file(path.join(directory, name)).arrayBuffer())
      if (bytes.length < 20 || bytes.toString("latin1", 0, 6) !== "\x7fELF\x02\x01" || bytes.readUInt16LE(18) !== 0x3e)
        throw new Error(`Invalid Linux release program: ${name} is not an x86-64 ELF`)
      if (bytes.includes(`${version}-local`)) throw new Error(`Invalid Linux release program: ${name} is a local build`)
      const exact = new RegExp(`(?<![0-9])(?<![0-9]\\.)${version.replace(/[.+]/g, "\\$&")}(?![0-9])(?!\\.[0-9])(?![-+][0-9A-Za-z])`)
      if (name !== interactionChromeHostExecutable && !exact.test(bytes.toString("latin1")))
        throw new Error(`Invalid Linux release program: ${name} does not carry version ${version}`)
    }
  } finally {
    await fs.rm(directory, { recursive: true, force: true })
  }
}

async function verifyExtractedPackage(target: Target, version: string, archive: string) {
  const voiceDigest = await validateArchive(archive, target, version)
  if (!usesSplitLayout(version)) {
    console.log(`Extracted ${target} ${version}: verified (split layout not used; Discord voice helper not applicable)`)
    return
  }
  const temp = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-package-verify-"))
  try {
    if (target === "windows-x64") {
      if (process.platform === "win32") run(["7z", "x", "-y", `-o${temp}`, archive])
      else run(["unzip", "-q", archive, "-d", temp])
    } else {
      run(["tar", "-xzf", archive, "-C", temp])
    }
    const runtime = path.join(temp, runtimeExecutable)
    if (voiceDigest) {
      verifyDiscordVoiceRelative(runtime, target)
      console.log(`Discord voice route: ready (${target} helper at ${discordVoiceDirectory} beside ${runtimeExecutable}; manifest ${voiceDigest})`)
    } else {
      console.log(`Discord voice route: unavailable (discord_helper: missing ${discordVoiceDirectory} beside ${runtimeExecutable}). Google Meet tab and Attendee routes are unaffected.`)
    }
  } finally {
    await fs.rm(temp, { recursive: true, force: true })
  }
}

async function verifyExtractedDesktop(version: string, archive: string) {
  const desktop = await validateDesktopArchive(archive, version)
  if (!usesSplitLayout(version)) {
    console.log(`Extracted Desktop ${version}: verified (split layout not used; Discord voice helper not applicable)`)
    return
  }
  const temp = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-desktop-verify-"))
  try {
    run(["unzip", "-q", archive, "-d", temp])
    const runtime = path.join(temp, desktopApplication, "Contents/Resources", backendRuntime)
    if (desktop.discordVoiceDigest) {
      verifyDiscordVoiceRelative(runtime, "darwin-arm64")
      console.log(`Discord voice route: ready (Desktop helper at Contents/Resources/${discordVoiceRelativeBackend} beside ${backendRuntime}; manifest ${desktop.discordVoiceDigest})`)
    } else {
      console.log(`Discord voice route: unavailable (discord_helper: missing Contents/Resources/${discordVoiceRelativeBackend} beside ${backendRuntime}). Google Meet tab and Attendee routes are unaffected.`)
    }
  } finally {
    await fs.rm(temp, { recursive: true, force: true })
  }
}

async function finalize(version: string, directory: string, output: string, linux?: { proof: string; sourceList: string }) {
  const linuxArchive = filename("linux-x64", version)
  const expected = [...releaseArchives(version), ...(linux && version !== firstLinuxVersion ? [linuxArchive] : [])]
  if (JSON.stringify((await fs.readdir(directory)).sort()) !== JSON.stringify([...expected].sort()))
    throw new Error(`Expected exactly ${expected.length} release archives for ${version}`)
  await fs.mkdir(output, { recursive: true })
  if ((await fs.readdir(output)).length !== 0) throw new Error("Release output must be empty")
  const inputs = await Promise.all([
    ...expected.map((name) => ({ name, source: path.join(directory, name) })),
    ...["LICENSE", "NOTICE"].map((name) => ({ name, source: path.join(import.meta.dir, "..", name) })),
  ].map(async (input) => ({ ...input, digest: await fileDigest(input.source) })))
  let cliDiscordVoiceDigest: string | undefined
  for (const target of releaseTargets(version)) {
    const voiceDigest = await validateArchive(path.join(directory, filename(target, version)), target, version)
    if (target === "darwin-arm64") cliDiscordVoiceDigest = voiceDigest
  }
  if (includesDesktopArchive(version)) {
    const desktop = await validateDesktopArchive(path.join(directory, desktopFilename(version)), version)
    if (usesSplitLayout(version) && await archiveDigest(["tar", "-xOzf", path.join(directory, filename("darwin-arm64", version)), runtimeExecutable]) !== desktop.runtimeDigest)
      throw new Error("CLI and Desktop runtime digests do not match")
    if (usesSplitLayout(version) && cliDiscordVoiceDigest !== desktop.discordVoiceDigest)
      throw new Error("CLI and Desktop Discord voice helper digests do not match")
  }
  if (linux && version !== firstLinuxVersion) await validateArchive(path.join(directory, linuxArchive), "linux-x64", version)
  if (linux || version === firstLinuxVersion) await validateLinuxPrograms(path.join(directory, linuxArchive), version)
  if (linux) {
    await validateProof(linux.proof, linux.sourceList, version, {
      name: linuxArchive,
      size: (await fs.stat(path.join(directory, linuxArchive))).size,
      digest: inputs.find((input) => input.name === linuxArchive)!.digest,
    })
  }
  await publishRelease(version, inputs, output)
  console.log(`Validated ${expected.length} release archives and all ${inputs.length} asset checksums`)
}

if (import.meta.main) await main()

async function main() {
  const args = process.argv.slice(2)
  const version = args[args[0] === "create" || args[0] === "executable" || args[0] === "verify-extracted" ? 2 : 1]
  if (!version || !/^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$/.test(version)) throw new Error("Invalid release version")
  if ((args[0] === "create" && args.length === 5) || (args[0] === "executable" && args.length === 3) || (args[0] === "verify-extracted" && args.length === 4)) {
    const target = targets.find((target) => target === args[1])
    if (!target) throw new Error("Invalid release target")
    if (target === "linux-x64" && predatesLinuxRelease(version))
      throw new Error(`YCoding ${version} has no Linux build. Linux x64 releases start at ${firstLinuxVersion}`)
    if (!releaseTargets(version).includes(target) && !(target === "linux-x64" && includesLinuxArchive(version)))
      throw new Error(version === firstLinuxVersion ? `YCoding ${version} release archives are Linux x64 only` : `YCoding ${version} release archives are Apple Silicon only`)
    if (args[0] === "executable") console.log(archiveExecutable(target, version))
    else if (args[0] === "verify-extracted") await verifyExtractedPackage(target, version, path.resolve(args[3]!))
    else await create(target, version, path.resolve(args[3]!), path.resolve(args[4]!))
    return
  }
  if (args[0] === "backend-manifest" && args.length === 3) {
    process.stdout.write(await desktopBackendManifest(path.resolve(args[2]!), version))
    return
  }
  if (args[0] === "verify-desktop" && args.length === 3) {
    if (version === firstLinuxVersion) throw new Error(`YCoding ${version} release archives are Linux x64 only`)
    await verifyExtractedDesktop(version, path.resolve(args[2]!))
    return
  }
  if (args[0] === "create-desktop" && args.length === 4) {
    if (version === firstLinuxVersion) throw new Error(`YCoding ${version} release archives are Linux x64 only`)
    await createDesktop(version, path.resolve(args[2]!), path.resolve(args[3]!))
    return
  }
  if (args[0] === "finalize" && args.length === 4) {
    await finalize(version, path.resolve(args[2]!), path.resolve(args[3]!))
    return
  }
  if (args[0] === "finalize-joint" && args.length === 6) {
    if (!includesLinuxArchive(version)) throw new Error(`YCoding ${version} has no joint release. Linux x64 releases start at ${firstLinuxVersion}`)
    await finalize(version, path.resolve(args[2]!), path.resolve(args[3]!), { proof: path.resolve(args[4]!), sourceList: path.resolve(args[5]!) })
    return
  }
  throw new Error("Use executable <target> <version>, create <target> <version> <source> <output>, create-desktop <version> <application> <output>, verify-extracted <target> <version> <archive>, verify-desktop <version> <archive>, finalize <version> <source> <output> or finalize-joint <version> <source> <output> <proof file> <source list>")
}
