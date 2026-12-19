import { describe, expect, test } from "bun:test"
import {
  ANIMATIONS_STORAGE_KEY,
  THEME_STORAGE_KEY,
  nextThemePreference,
  normalizeAnimationsPreference,
  normalizeSchemePreference,
  normalizeThemePreference,
  readAnimationsPreference,
  readSchemePreference,
  readThemePreference,
  resolveTheme,
  themeColor,
  themePreferenceLabel,
  writeAnimationsPreference,
  writeSchemePreference,
  writeThemePreference,
} from "./theme"
import { SCHEME_IDS, SCHEME_STORAGE_KEY } from "./schemes"

function storage(initial: Record<string, string> = {}) {
  const entries = new Map(Object.entries(initial))
  return {
    getItem: (key: string) => entries.get(key) ?? null,
    setItem: (key: string, value: string) => {
      entries.set(key, value)
    },
  }
}

describe("resolveTheme", () => {
  test("honors an explicit preference regardless of the system setting", () => {
    expect(resolveTheme("light", true)).toBe("light")
    expect(resolveTheme("dark", false)).toBe("dark")
  })

  test("follows the system setting for the system preference", () => {
    expect(resolveTheme("system", true)).toBe("dark")
    expect(resolveTheme("system", false)).toBe("light")
  })
})

describe("normalizeThemePreference", () => {
  test.each(["light", "dark", "system"])("accepts %p", (value) => {
    expect(normalizeThemePreference(value)).toBe(value)
  })

  test.each(["sepia", "", undefined, 2])("falls back to daylight for %p", (value) => {
    expect(normalizeThemePreference(value)).toBe("light")
  })
})

describe("nextThemePreference", () => {
  test("cycles light, dark, system", () => {
    expect(nextThemePreference("light")).toBe("dark")
    expect(nextThemePreference("dark")).toBe("system")
    expect(nextThemePreference("system")).toBe("light")
  })

  test("labels every preference", () => {
    expect(themePreferenceLabel("light")).toBe("Light")
    expect(themePreferenceLabel("dark")).toBe("Dark")
    expect(themePreferenceLabel("system")).toBe("System")
  })
})

describe("theme preference persistence", () => {
  test("reads a stored preference", () => {
    expect(readThemePreference(storage({ [THEME_STORAGE_KEY]: "dark" }))).toBe("dark")
  })

  test("falls back to daylight for absent storage, blocked storage, and invalid values", () => {
    expect(readThemePreference(undefined)).toBe("light")
    expect(readThemePreference(storage())).toBe("light")
    expect(readThemePreference(storage({ [THEME_STORAGE_KEY]: "midnight" }))).toBe("light")
    expect(
      readThemePreference({
        getItem: () => {
          throw new Error("storage disabled")
        },
        setItem: () => {},
      }),
    ).toBe("light")
  })

  test("writes and reports failure without throwing", () => {
    const target = storage()
    expect(writeThemePreference(target, "dark")).toBe(true)
    expect(target.getItem(THEME_STORAGE_KEY)).toBe("dark")
    expect(writeThemePreference(undefined, "dark")).toBe(false)
    expect(
      writeThemePreference(
        {
          getItem: () => null,
          setItem: () => {
            throw new Error("quota exceeded")
          },
        },
        "dark",
      ),
    ).toBe(false)
  })
})

describe("scheme preference persistence", () => {
  test.each([...SCHEME_IDS])("accepts and round-trips %p", (scheme) => {
    expect(normalizeSchemePreference(scheme)).toBe(scheme)
    const target = storage()
    expect(writeSchemePreference(target, scheme)).toBe(true)
    expect(readSchemePreference(target)).toBe(scheme)
  })

  test.each(["solarized", "", undefined, 2])("falls back to the default scheme for %p", (value) => {
    expect(normalizeSchemePreference(value)).toBe("default")
  })

  test("falls back to the default scheme for absent, blocked, and invalid storage and reports failed writes", () => {
    expect(readSchemePreference(undefined)).toBe("default")
    expect(readSchemePreference(storage({ [SCHEME_STORAGE_KEY]: "midnight" }))).toBe("default")
    expect(
      readSchemePreference({
        getItem: () => {
          throw new Error("storage disabled")
        },
        setItem: () => {},
      }),
    ).toBe("default")
    expect(writeSchemePreference(undefined, "onedark")).toBe(false)
  })

  test("keeps the scheme in its own key so the mode preference stays untouched", () => {
    const target = storage({ [THEME_STORAGE_KEY]: "light" })
    writeSchemePreference(target, "onedark")
    expect(readThemePreference(target)).toBe("light")
  })
})

describe("first-paint theme script", () => {
  test("index.html reads the same storage key the app writes", async () => {
    const html = await Bun.file(new URL("../../index.html", import.meta.url)).text()
    expect(html).toContain(`localStorage.getItem("${THEME_STORAGE_KEY}")`)
    expect(html).toContain("dataset.theme")
  })
})

describe("animations preference", () => {
  test("defaults to on, accepts only off as a change and round-trips through storage", () => {
    expect(normalizeAnimationsPreference(undefined)).toBe("on")
    expect(normalizeAnimationsPreference("slow")).toBe("on")
    expect(normalizeAnimationsPreference("off")).toBe("off")
    const store = storage()
    expect(readAnimationsPreference(store)).toBe("on")
    expect(writeAnimationsPreference(store, "off")).toBe(true)
    expect(store.getItem(ANIMATIONS_STORAGE_KEY)).toBe("off")
    expect(readAnimationsPreference(store)).toBe("off")
  })
})

describe("themeColor", () => {
  test("the workbench paints the default palette's canvas, also for a scheme that has no palette in the active mode", () => {
    expect(themeColor("default", "light", true)).toBe("#f3f3f9")
    expect(themeColor("default", "dark", true)).toBe("#0d0e13")
    expect(themeColor("onedark-pro", "light", true)).toBe("#f3f3f9")
  })

  test("the public site keeps the paper canvas and an alternate scheme with a palette keeps its own", () => {
    expect(themeColor("default", "light", false)).toBe("#fbf9f4")
    expect(themeColor("default", "dark", false)).toBe("#0b0e15")
    expect(themeColor("onedark-pro", "light", false)).toBe("#fbf9f4")
    expect(themeColor("onedark", "dark", true)).toBe(themeColor("onedark", "dark", false))
  })

  test("the workbench canvases equal the palette that workbench.css paints", async () => {
    const sheet = await Bun.file(new URL("../styles/workbench.css", import.meta.url)).text()
    const canvas = (selector: string) => sheet.match(new RegExp(`${selector.replace(/[[\]().]/g, "\\$&")} \\{[^}]*--yc-plane-canvas: (#[0-9a-f]{6})`))?.[1]
    expect(canvas(':root[data-scheme="default"]:has(.app)')).toBe(themeColor("default", "light", true))
    expect(canvas(':root[data-scheme="default"][data-theme="dark"]:has(.app)')).toBe(themeColor("default", "dark", true))
  })
})
