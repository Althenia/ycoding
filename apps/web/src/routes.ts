import type { LocationRewrite } from "@tanstack/solid-router"

/** Public site routes; `*slug` is a splat over the published documentation allowlist. */
export const PUBLIC_ROUTE_PATTERNS = ["/", "/docs", "/docs/*slug", "/changelog"] as const

export const REMOTE_ROOT = "/remote"

/** Remote workspace views; every entry has a fixture scenario in `verify/remote-scenarios.ts`. */
export const REMOTE_VIEWS = ["sessions", "session", "projects", "workspaces", "usage", "settings"] as const

export const REMOTE_ROUTE_PATHS = [REMOTE_ROOT, ...REMOTE_VIEWS.map((view) => `${REMOTE_ROOT}/${view}` as const)] as const
export const REMOTE_INVITE_PATH = `${REMOTE_ROOT}/invite`

export function isRemoteDocumentPath(pathname: string): boolean {
  return pathname === REMOTE_ROOT || pathname.startsWith(`${REMOTE_ROOT}/`)
}

export function crossesRemoteDocumentBoundary(currentPath: string, href: string): boolean {
  if (!href.startsWith("/") || href.startsWith("//")) return false
  return isRemoteDocumentPath(currentPath) !== isRemoteDocumentPath(new URL(href, "https://document.invalid").pathname)
}

export function remoteDocumentRedirect(documentPath: string | undefined, publicHref: string, preload: boolean) {
  if (preload || documentPath === undefined || !crossesRemoteDocumentBoundary(documentPath, publicHref)) return undefined
  return { href: publicHref, reloadDocument: true, replace: true } as const
}

export function canonicalRemotePath(pathname: string): string {
  return pathname.replace(/^\/remote(?:\/rust)+(?=\/|$)/, REMOTE_ROOT)
}

export function remoteRouteRewrite(): LocationRewrite {
  return {
    input: ({ url }) => {
      const pathname = url.pathname.replace(/\/{2,}/g, "/").replace(/(.)\/$/, "$1")
      url.pathname = pathname
      return url
    },
  }
}

export function projectScreenRouteOptions(
  pathname: string,
  search: Readonly<Record<string, unknown>>,
  hash?: string,
) {
  const preserved: Record<string, string> = {}
  if (pathname === `${REMOTE_ROOT}/projects`) {
    if (typeof search.group_id === "string") preserved.group_id = search.group_id
    if (typeof search.device_id === "string") preserved.device_id = search.device_id
  }
  return {
    to: `${REMOTE_ROOT}/projects` as const,
    ...(Object.keys(preserved).length > 0 ? { search: preserved } : {}),
    ...(hash ? { hash } : {}),
  }
}

export function projectHomeRouteOptions(
  groupID: string | undefined,
  deviceID: string | undefined,
  replace: boolean,
  hash?: string,
) {
  return {
    to: `${REMOTE_ROOT}/projects` as const,
    search: groupID === undefined ? {} : { group_id: groupID, ...(deviceID === undefined ? {} : { device_id: deviceID }) },
    replace,
    ...(hash ? { hash } : {}),
  }
}

export function sessionsRouteOptions(deviceID: string | undefined, hash?: string) {
  return {
    to: `${REMOTE_ROOT}/sessions` as const,
    ...(deviceID === undefined ? {} : { search: { device_id: deviceID } }),
    ...(hash ? { hash } : {}),
  }
}
