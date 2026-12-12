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
export const interactionChromeHostManifestDescription = "Reports the local YCoding service address to the YCoding Interaction extension"
export const interactionChromeHostOrigins = ["chrome-extension://gdhiogddidamidlaagllklagfnghpjmn/"]
export const interactionApplication = {
  name: "YCoding Interaction.app",
  executable: "ycoding-interaction",
  identifier: "app.ycoding.interaction",
  displayName: "YCoding Interaction",
} as const

function layoutLevel(version: string) {
  const match = /^([0-9]+)[.]([0-9]+)[.]([0-9]+)(?=$|[+-])/.exec(version)
  if (!match) return -1
  if (Number(match[1]) !== 0) return 16
  const minor = Number(match[2])
  if (minor >= 7 && minor <= 15) return minor
  return minor === 0 || (minor === 1 && Number(match[3]) === 1) ? 15 : 16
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
  const level = layoutLevel(version)
  return level >= 0 && level !== 15
}
