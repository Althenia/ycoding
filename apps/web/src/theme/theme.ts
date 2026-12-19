import { browserStorage, readStored, writeStored, type StorageLike } from "../lib/storage"
import { DEFAULT_SCHEME, SCHEME_STORAGE_KEY, isSchemeID, schemeBackground, type SchemeID } from "./schemes"

export const THEME_STORAGE_KEY = "ycoding.theme"
const THEME_PREFERENCES = ["light", "dark", "system"] as const

export type ThemePreference = (typeof THEME_PREFERENCES)[number]
export type ResolvedTheme = "light" | "dark"
export type AnimationsPreference = "on" | "off"
export const ANIMATIONS_STORAGE_KEY = "ycoding.animations"

function isThemePreference(value: unknown): value is ThemePreference {
  return typeof value === "string" && (THEME_PREFERENCES as readonly string[]).includes(value)
}

export function normalizeThemePreference(value: unknown): ThemePreference {
  return isThemePreference(value) ? value : "light"
}

export function resolveTheme(preference: ThemePreference, systemPrefersDark: boolean): ResolvedTheme {
  if (preference === "system") return systemPrefersDark ? "dark" : "light"
  return preference
}

export function nextThemePreference(current: ThemePreference): ThemePreference {
  if (current === "light") return "dark"
  if (current === "dark") return "system"
  return "light"
}

export function themePreferenceLabel(preference: ThemePreference): string {
  if (preference === "light") return "Light"
  if (preference === "dark") return "Dark"
  return "System"
}

export function readThemePreference(storage: StorageLike | null | undefined = browserStorage()): ThemePreference {
  return normalizeThemePreference(readStored(storage, THEME_STORAGE_KEY, normalizeThemePreference))
}

export function writeThemePreference(
  storage: StorageLike | null | undefined,
  preference: ThemePreference,
): boolean {
  return writeStored(storage, THEME_STORAGE_KEY, preference)
}

export function normalizeAnimationsPreference(value: unknown): AnimationsPreference {
  return value === "off" ? "off" : "on"
}

export function readAnimationsPreference(storage: StorageLike | null | undefined = browserStorage()): AnimationsPreference {
  return normalizeAnimationsPreference(readStored(storage, ANIMATIONS_STORAGE_KEY, normalizeAnimationsPreference))
}

export function writeAnimationsPreference(storage: StorageLike | null | undefined, preference: AnimationsPreference): boolean {
  return writeStored(storage, ANIMATIONS_STORAGE_KEY, preference)
}

export function normalizeSchemePreference(value: unknown): SchemeID {
  return isSchemeID(value) ? value : DEFAULT_SCHEME
}

export function readSchemePreference(storage: StorageLike | null | undefined = browserStorage()): SchemeID {
  return normalizeSchemePreference(readStored(storage, SCHEME_STORAGE_KEY, normalizeSchemePreference))
}

export function writeSchemePreference(storage: StorageLike | null | undefined, scheme: SchemeID): boolean {
  return writeStored(storage, SCHEME_STORAGE_KEY, scheme)
}

export const DEFAULT_CANVAS = { light: "#fbf9f4", dark: "#0b0e15" } as const

export const WORKBENCH_CANVAS = { light: "#f3f3f9", dark: "#0d0e13" } as const

export function themeColor(scheme: SchemeID, resolved: ResolvedTheme, workbench = false): string {
  return schemeBackground(scheme, resolved) ?? (workbench ? WORKBENCH_CANVAS : DEFAULT_CANVAS)[resolved]
}
