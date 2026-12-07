export const interactionExtensionDirectory = "ycoding-chrome-extension"
export const interactionSigningSHA1 = "9dd524184b0db949ffac7f0ada0ae860ac7f5f85"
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
export const interactionChromeHostManifestDescription = "Reports the local YCoding service address to the YCoding Interaction extension"
export const interactionChromeHostOrigins = ["chrome-extension://gdhiogddidamidlaagllklagfnghpjmn/"]
export const interactionApplication = {
  name: "YCoding Interaction.app",
  executable: "ycoding-interaction",
  identifier: "app.ycoding.interaction",
  displayName: "YCoding Interaction",
} as const

export function usesInteractionLayout(version: string) {
  const match = /^([0-9]+)[.]([0-9]+)[.]([0-9]+)(?=$|[+-])/.exec(version)
  if (!match) return false
  return Number(match[1]) > 0 || Number(match[2]) >= 12
}

export function usesChromeHostLayout(version: string) {
  const match = /^([0-9]+)[.]([0-9]+)[.]([0-9]+)(?=$|[+-])/.exec(version)
  if (!match) return false
  return Number(match[1]) > 0 || Number(match[2]) >= 15
}

export function usesNativeReleaseLayout(version: string) {
  const match = /^([0-9]+)[.]([0-9]+)[.]([0-9]+)(?=$|[+-])/.exec(version)
  return match !== null && (Number(match[1]) > 0 || Number(match[2]) >= 13)
}

export function includesDesktopArchive(version: string) {
  const match = /^([0-9]+)[.]([0-9]+)[.]([0-9]+)(?=$|[+-])/.exec(version)
  return match !== null && Number(match[1]) === 0 && Number(match[2]) < 15
}
