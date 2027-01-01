import { copyFile, cp, lstat, mkdir, realpath } from "node:fs/promises"
import path from "node:path"
import { compileInteractionMacOS } from "./build-interaction-macos"
import { copyChromeExtension } from "./chrome-extension"
import { interactionApplication, interactionChromeHostExecutable } from "./release-layout"

const root = path.resolve(import.meta.dir, "..")

function checkVoiceHelper(directory: string) {
  const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "yecho-sdk.py"), "--check-helper", directory, "--target", "darwin-arm64"], {
    stdin: "ignore", stdout: "inherit", stderr: "inherit", timeout: 60_000,
  })
  if (!result.success) throw new Error("Unverified Discord helper")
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
  checkVoiceHelper(helper)
  await mkdir(destination, { mode: 0o700 })
  const bin = path.join(destination, "bin")
  const desktop = path.join(destination, "desktop")
  await Promise.all([mkdir(bin), mkdir(desktop)])
  const interaction = path.join(bin, interactionApplication.name)
  const voice = path.join(bin, "discord-voice")
  await compileInteractionMacOS(interaction)
  await copyChromeExtension(bin)
  await cp(helper, voice, { recursive: true, force: false, errorOnExist: true })
  checkVoiceHelper(voice)
  await mkdir(path.join(desktop, "MacOS"))
  await mkdir(path.join(desktop, "Frameworks"))
  const backend = path.join(desktop, "Resources/backend")
  await mkdir(backend, { recursive: true })
  await copyFile(path.join(release, "ycoding-desktop"), path.join(desktop, "MacOS/ycoding-desktop"))
  await copyFile(speech, path.join(desktop, "Frameworks", path.basename(speech)))
  await cp(interaction, path.join(desktop, "Helpers", interactionApplication.name), { recursive: true })
  await cp(voice, path.join(backend, "discord-voice"), { recursive: true })
  checkVoiceHelper(path.join(backend, "discord-voice"))
  for (const directory of [bin, backend]) await copyFile(path.join(release, "ycoding-runtime"), path.join(directory, "ycoding-runtime"))
  await copyFile(path.join(release, "ycoding-tui"), path.join(bin, "ycoding"))
  await copyFile(path.join(release, interactionChromeHostExecutable), path.join(bin, interactionChromeHostExecutable))
  for (const name of ["LICENSE", "NOTICE"]) await copyFile(path.join(root, name), path.join(destination, name))
  return destination
}

if (import.meta.main) {
  const args = process.argv.slice(2)
  if (args.length !== 4) throw new Error("Usage: local-macos.ts <release-dir> <speech-library> <discord-voice> <new-output>")
  console.log(await stageLocalMac(args[0]!, args[1]!, args[2]!, args[3]!))
}
