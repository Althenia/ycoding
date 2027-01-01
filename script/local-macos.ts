import { copyFile, cp, lstat, mkdir, realpath, writeFile } from "node:fs/promises"
import path from "node:path"
import { compileInteractionMacOS } from "./build-interaction-macos"
import { copyChromeExtension } from "./chrome-extension"
import { desktopBackendManifest } from "./release-archive"
import { discordVoiceDirectory, interactionApplication, interactionChromeHostExecutable } from "./release-layout"

const root = path.resolve(import.meta.dir, "..")

function expectedVersion() {
  const version = process.env.YCODING_VERSION
  if (!version || !/^\d+[.]\d+[.]\d+(?:[-+][0-9A-Za-z.+-]+)?$/.test(version)) throw new Error("Set YCODING_VERSION to the local build version")
  return version
}

function checkVoiceHelper(directory: string) {
  const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "yecho-sdk.py"), "--check-helper", directory, "--target", "darwin-arm64"], {
    stdin: "ignore", stdout: "inherit", stderr: "inherit", timeout: 60_000,
  })
  if (!result.success) throw new Error("Unverified Discord helper")
}

function checkVoiceRelative(runtime: string) {
  const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "yecho-sdk.py"), "--check-relative", runtime, "--target", "darwin-arm64"], {
    stdin: "ignore", stdout: "inherit", stderr: "inherit", timeout: 60_000,
  })
  if (!result.success) throw new Error(`Discord voice route unavailable beside ${runtime}; Google Meet tab and Attendee routes are unaffected`)
}

export async function verifyStagedMac(destination: string) {
  if (process.platform !== "darwin" || process.arch !== "arm64") throw new Error("Requires an Apple Silicon Mac")
  if (!path.isAbsolute(destination)) throw new Error("Expected an absolute staging directory")
  const resolved = await realpath(destination)
  const binRuntime = path.join(resolved, "bin", "ycoding-runtime")
  const resources = path.join(resolved, "desktop/Contents/Resources")
  const backendRuntime = path.join(resources, "backend/ycoding-runtime")
  for (const runtime of [binRuntime, backendRuntime]) {
    const info = await lstat(runtime)
    if (!info.isFile() || info.isSymbolicLink() || !info.size || (info.mode & 0o7122) !== 0o100) {
      throw new Error("Invalid staged runtime executable: " + runtime)
    }
    checkVoiceRelative(runtime)
  }
  const manifest = path.join(resources, "backend-manifest.json")
  const info = await lstat(manifest)
  if (!info.isFile() || info.size > 1024 * 1024 || await Bun.file(manifest).text() !== await desktopBackendManifest(resources, expectedVersion()))
    throw new Error("Desktop backend manifest does not match the staged files")
  if (!Bun.spawnSync(["/usr/bin/cmp", "-s", binRuntime, backendRuntime]).success) throw new Error("CLI and Desktop runtimes differ")
  for (const name of ["LICENSE", "NOTICE"]) {
    const info = await lstat(path.join(resolved, name))
    if (!info.isFile() || info.isSymbolicLink() || !info.size) throw new Error("Missing staged license file: " + name)
  }
  return resolved
}

export async function stageLocalMac(release: string, speech: string, helper: string, output: string) {
  if (process.platform !== "darwin" || process.arch !== "arm64") throw new Error("Requires an Apple Silicon Mac")
  if (![release, speech, helper, output].every((value) => path.isAbsolute(value))) throw new Error("Expected absolute paths")
  const destination = path.join(await realpath(path.dirname(output)), path.basename(output))
  if (!path.relative(root, destination).startsWith("../")) throw new Error("Local staging belongs outside the checkout")
  const inputs = ["ycoding-tui", "ycoding-runtime", "ycoding-desktop", interactionChromeHostExecutable].map((name) => path.join(release, name))
  if (path.basename(speech) !== "libycoding_speech.dylib") throw new Error("Expected the native speech library")
  for (const file of [...inputs, speech]) {
    const info = await lstat(file)
    if (!info.isFile() || !info.size || (file !== speech && !(info.mode & 0o100))) throw new Error("Invalid local binary: " + file)
  }
  const version = expectedVersion()
  checkVoiceHelper(helper)
  await mkdir(destination, { mode: 0o700 })
  const bin = path.join(destination, "bin")
  const desktop = path.join(destination, "desktop/Contents")
  await Promise.all([mkdir(bin), mkdir(desktop, { recursive: true })])
  const interaction = path.join(bin, interactionApplication.name)
  const voice = path.join(bin, discordVoiceDirectory)
  await compileInteractionMacOS(interaction)
  await copyChromeExtension(bin)
  await cp(helper, voice, { recursive: true, force: false, errorOnExist: true, verbatimSymlinks: true })
  await mkdir(path.join(desktop, "MacOS"))
  await mkdir(path.join(desktop, "Frameworks"))
  const backend = path.join(desktop, "Resources/backend")
  await mkdir(backend, { recursive: true })
  await copyFile(path.join(release, "ycoding-desktop"), path.join(desktop, "MacOS/ycoding-desktop"))
  await copyFile(speech, path.join(desktop, "Frameworks", path.basename(speech)))
  await cp(interaction, path.join(desktop, "Helpers", interactionApplication.name), { recursive: true })
  await cp(voice, path.join(backend, discordVoiceDirectory), { recursive: true, force: false, errorOnExist: true, verbatimSymlinks: true })
  for (const directory of [bin, backend]) await copyFile(path.join(release, "ycoding-runtime"), path.join(directory, "ycoding-runtime"))
  const resources = path.dirname(backend)
  await writeFile(path.join(resources, "backend-manifest.json"), await desktopBackendManifest(resources, version), { flag: "wx" })
  await copyFile(path.join(release, "ycoding-tui"), path.join(bin, "ycoding"))
  await copyFile(path.join(release, interactionChromeHostExecutable), path.join(bin, interactionChromeHostExecutable))
  for (const name of ["LICENSE", "NOTICE"]) await copyFile(path.join(root, name), path.join(destination, name))
  return verifyStagedMac(destination)
}

if (import.meta.main) {
  const args = process.argv.slice(2)
  if (args.length === 2 && args[0] === "--verify") {
    console.log(await verifyStagedMac(args[1]!))
  } else if (args.length === 4) {
    console.log(await stageLocalMac(args[0]!, args[1]!, args[2]!, args[3]!))
  } else {
    throw new Error("Usage: local-macos.ts <release-dir> <speech-library> <discord-voice> <new-output> | --verify <staged-dir>")
  }
}
