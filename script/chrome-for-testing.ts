import { access, constants, mkdir, rm } from "node:fs/promises"
import path from "node:path"

export const metadataURL = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json"
export const minimumMajor = 152
const platform = "mac-arm64"
const executable = "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
const maxMetadataBytes = 1024 * 1024
const maxArchiveBytes = 512 * 1024 * 1024

export async function provision(input: { readonly destination: string; readonly metadataURL?: string }) {
  const metadata = await download(input.metadataURL ?? metadataURL, maxMetadataBytes)
  const stable = readStable(metadata)
  const archive = await download(stable.url, maxArchiveBytes)

  await rm(input.destination, { recursive: true, force: true })
  await mkdir(input.destination, { recursive: true })
  const archivePath = path.join(input.destination, "chrome.zip")
  await Bun.write(archivePath, archive)
  const extraction = Bun.spawnSync(["unzip", "-q", "-o", archivePath, "-d", input.destination], { stdout: "pipe", stderr: "pipe" })
  if (extraction.exitCode !== 0) throw new Error(`Failed to extract Chrome for Testing: ${extraction.stderr.toString().trim()}`)
  await rm(archivePath)

  const binary = path.join(input.destination, executable)
  await access(binary, constants.X_OK).catch(() => {
    throw new Error("The Chrome for Testing archive did not contain an executable browser")
  })
  const version = browserVersion(binary)
  if (version !== stable.version) throw new Error(`Chrome for Testing reported ${version} instead of ${stable.version}`)
  return binary
}

export function browserVersion(binary: string, env?: Record<string, string>) {
  const reported = Bun.spawnSync([binary, "--version"], { stdout: "pipe", stderr: "pipe", env })
  const version = /\b(\d+\.\d+\.\d+\.\d+)\b/.exec(reported.stdout.toString())?.[1]
  if (reported.exitCode !== 0 || !supportedVersion(version)) throw new Error(`Expected Chrome >= ${minimumMajor}, received ${version ?? "no version"}`)
  return version
}

function supportedVersion(value: unknown): value is string {
  return typeof value === "string" && /^\d+\.\d+\.\d+\.\d+$/.test(value) && Number(value.split(".")[0]) >= minimumMajor
}

async function download(url: string, limit: number) {
  const target = new URL(url)
  if (target.protocol !== "https:" && !(target.protocol === "http:" && target.hostname === "127.0.0.1"))
    throw new Error(`Refusing to download from a non-HTTPS address: ${target.origin}`)
  const response = await fetch(target, { redirect: "error" })
  if (!response.ok) throw new Error(`Download failed with HTTP ${response.status}: ${target.origin}${target.pathname}`)
  const bytes = new Uint8Array(await response.arrayBuffer())
  if (bytes.byteLength > limit) throw new Error(`Download exceeds ${limit} bytes: ${target.origin}${target.pathname}`)
  return bytes
}

function readStable(bytes: Uint8Array) {
  const root = record(JSON.parse(new TextDecoder().decode(bytes)))
  const stable = record(record(root.channels).Stable)
  if (!supportedVersion(stable.version)) throw new Error(`Expected Stable Chrome for Testing >= ${minimumMajor}`)
  const downloads = record(stable.downloads).chrome
  const entry = Array.isArray(downloads) ? downloads.map(record).find((item) => item.platform === platform) : undefined
  if (typeof entry?.url !== "string") throw new Error(`Chrome for Testing metadata has no ${platform} download`)
  return { version: stable.version, url: entry.url }
}

function record(value: unknown): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value))
    throw new Error("Chrome for Testing metadata has an unexpected shape")
  return Object.fromEntries(Object.entries(value))
}

if (import.meta.main) {
  const destination = process.argv[2]
  if (!destination) {
    console.error("usage: bun script/chrome-for-testing.ts <destination-directory>")
    process.exit(2)
  }
  if (process.platform !== "darwin" || process.arch !== "arm64") {
    console.error(`Chrome for Testing provisioning supports darwin/arm64, got ${process.platform}/${process.arch}`)
    process.exit(1)
  }
  await provision({ destination: path.resolve(destination) }).then(
    (binary) => console.log(binary),
    (error) => {
      console.error(error instanceof Error ? error.message : String(error))
      process.exit(1)
    },
  )
}
