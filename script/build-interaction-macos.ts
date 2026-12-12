import { mkdir } from "node:fs/promises"
import path from "node:path"
import { interactionApplication } from "./release-layout"

const sources = path.resolve(import.meta.dir, "interaction-macos")
const computer = path.resolve(import.meta.dir, "computer-use")
const icon = path.resolve(import.meta.dir, "../assets/brand/ycoding-icon-512.png")
const signing = path.resolve(import.meta.dir, "macos-signing.sh")

function run(command: string[]) {
  const result = Bun.spawnSync(command, {
    env: Object.fromEntries(Object.entries({ HOME: process.env.HOME, TMPDIR: process.env.TMPDIR, LANG: "C", PATH: "/usr/bin:/bin" })
      .flatMap(([key, value]) => value === undefined ? [] : [[key, value]])),
    stdin: "ignore", stdout: "pipe", stderr: "pipe",
  })
  if (result.success) return
  const diagnostics = result.stderr.toString().split("\n")
    .filter((line) => /\/(?:interaction-macos|computer-use)\/[^/:]+\.swift:\d+:\d+: (?:warning|error):|^macOS signing: /.test(line))
  for (const diagnostic of diagnostics.slice(0, 15)) console.error(diagnostic)
  throw new Error(`${path.basename(command[0])} exited ${result.exitCode}`)
}

export async function buildInteractionMacOS(application: string, arch = process.arch) {
  if (process.platform !== "darwin" || (arch !== "arm64" && arch !== "x64")) throw new Error("A supported macOS host is required")
  if (!path.isAbsolute(application) || path.basename(application) !== interactionApplication.name) {
    throw new Error(`Supply a new absolute ${interactionApplication.name} path`)
  }
  await mkdir(application, { mode: 0o700 })
  const contents = path.join(application, "Contents")
  const macOS = path.join(contents, "MacOS")
  const resources = path.join(contents, "Resources")
  await mkdir(macOS, { recursive: true })
  await mkdir(resources)
  run(["/usr/bin/xcrun", "swiftc", "-O", "-parse-as-library", "-D", "YCODING_INTERACTION", "-target", `${arch === "arm64" ? "arm64" : "x86_64"}-apple-macosx14.0`,
    "-import-objc-header", path.join(computer, "CGVirtualDisplay.h"), path.join(computer, "main.swift"),
    ...["Fence.swift", "ForegroundWatch.swift", "InteractionWindows.swift", "BackgroundInput.swift", "WindowHost.swift", "ControlPanel.swift", "Service.swift"].map((name) => path.join(sources, name)),
    "-o", path.join(macOS, interactionApplication.executable)])
  run(["/usr/bin/sips", "-s", "format", "icns", icon, "--out", path.join(resources, "YCoding.icns")])
  await Bun.write(path.join(contents, "Info.plist"), `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>${interactionApplication.identifier}</string>
<key>CFBundleExecutable</key><string>${interactionApplication.executable}</string>
<key>CFBundleName</key><string>YCoding Interaction</string>
<key>CFBundleDisplayName</key><string>YCoding Interaction</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>YCoding.icns</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>LSUIElement</key><true/>
</dict></plist>
`)
  run(["/bin/sh", signing, "sign", "interaction", application])
  return application
}

if (import.meta.main) {
  const application = process.argv[2]
  if (!application || process.argv.length > 3) throw new Error("Usage: build-interaction-macos.ts <absolute app path>")
  console.log(await buildInteractionMacOS(application))
}
