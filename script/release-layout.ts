export const interactionExtensionDirectory = "ycoding-chrome-extension"
export const legacyExtensionFiles = [
  "icons/ycoding-128.png", "icons/ycoding-16.png", "icons/ycoding-32.png", "icons/ycoding-48.png",
  "manifest.json", "popup.css", "popup.html", "popup.js", "protocol.js", "service-worker.js",
] as const
export const interactionExtensionFiles = [
  "icons/active-16.png", "icons/active-32.png", "icons/idle-128.png", "icons/idle-16.png", "icons/idle-32.png", "icons/idle-48.png",
  "manifest.json", "panel.css", "panel.html", "panel.js", "popup.css", "popup.html", "popup.js", "service-worker.js",
] as const
export const interactionChromeHostExecutable = "ycoding-chrome-host"
export const interactionChromeHostIdentifier = "app.ycoding.chrome-host"
export const interactionChromeHostManifest = "com.ycoding.extension"
export const interactionChromeHostManifestDescription = "Discovers YCoding and pairs a Chrome profile on Connect"
export const interactionChromeHostOrigins = ["chrome-extension://gdhiogddidamidlaagllklagfnghpjmn/"]
export const interactionApplication = {
  name: "YCoding Interaction.app",
  executable: "ycoding-interaction",
  identifier: "app.ycoding.interaction",
  displayName: "YCoding Interaction",
} as const
export const discordVoiceDirectory = "discord-voice"
export const discordVoiceManifest = "SHA256SUMS.json"
export const discordVoiceRelativeBackend = `backend/${discordVoiceDirectory}`
export const discordVoiceTargets = {
  "darwin-arm64": "darwin-arm64",
  "linux-x64": "linux-x64",
  "windows-x64": "win32-x64",
} as const

function layoutLevel(version: string) {
  const match = /^([0-9]+)[.]([0-9]+)[.]([0-9]+)(?=$|[+-])/.exec(version)
  if (!match) return -1
  if (Number(match[1]) !== 0) return 16
  const minor = Number(match[2])
  if (minor >= 7 && minor <= 15) return minor
  return minor === 0 ? 15 : 16
}

export const firstLinuxVersion = "0.4.3-alpha.2"

export function isLinuxAlpha(version: string) {
  return version === firstLinuxVersion || version === "0.4.3-alpha.3"
}

export function predatesLinuxRelease(version: string) {
  if (isLinuxAlpha(version)) return false
  const match = /^0[.]([0-9]+)[.]([0-9]+)(?=$|[+-])/.exec(version)
  if (!match) return false
  const minor = Number(match[1])
  return minor < 4 || (minor === 4 && Number(match[2]) < 7)
}

export function includesLinuxArchive(version: string) {
  if (["0.5.0-alpha.1", "0.5.0-alpha.2", "0.5.0-alpha.3", "0.5.0-alpha.4", "0.5.0-alpha.5", "0.5.0-alpha.6", "0.5.0-alpha.7", "0.5.0-alpha.8", "0.5.0-alpha.9", "0.5.0-beta.1"].includes(version) || predatesLinuxRelease(version)) return false
  const level = layoutLevel(version)
  const minor = Number(version.split(".")[1])
  return level === 16 && (!version.startsWith("0.") || minor <= 6 || minor >= 17)
}

export function usesInteractionLayout(version: string) {
  return layoutLevel(version) >= 12
}

export function usesChromeHostLayout(version: string) {
  return layoutLevel(version) >= 15
}

export function usesNativeReleaseLayout(version: string) {
  return layoutLevel(version) >= 13
}

export function usesSplitLayout(version: string) {
  return layoutLevel(version) >= 14
}

export function includesDesktopArchive(version: string) {
  if (version === firstLinuxVersion) return false
  const level = layoutLevel(version)
  return level >= 0 && level !== 15
}
