import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { SettingsPage } from "./settings-page"
import { createOfficeSettings } from "../office/storage"
import { OfficeSettings } from "./settings"
import { defaultOfficePreferences } from "../office/preferences"

const sections: Record<string, readonly string[]> = {
  notice: ["Attention", "Needs your input", "Task complete", "Task failed", "Delivery", "Attention sound", "System alerts", "Notification content", "Voice &amp; audio"],
  models: ["Conversation", "Default model", "Reasoning", "Provider profile", "Usage", "Refresh provider quotas", "Usage &amp; limits"],
  meetings: ["Recording defaults", "Audio source", "Include my microphone", "Transcript language", "Follow latest speech", "History"],
  control: ["Control pill", "Pill position", "Pause when I take over", "Screen highlights", "Stop immediately", "On this Mac", "System access", "Open Live Control"],
  machine: ["Connection", "Active machine", "Backend", "Keep machine awake", "Remote &amp; pairing", "Remote access", "Paired devices"],
  tools: ["Connections", "Plugins", "MCP servers", "Dots", "Browser", "Browser profile", "Saved permissions"],
  privacy: ["On this Mac", "Accessibility", "Microphone", "Data", "Save local measurements", "Review saved rules", "Diagnostics"],
  system: ["Application", "App mode", "Check for updates", "Machine status", "Diagnostics", "Show connection details", "Privacy &amp; permissions"],
  account: ["Personal", "Profile", "Registered devices", "Devices", "Selected machine", "Machine &amp; pairing"],
}

function inBrowser<T>(slug: string, run: () => T): T {
  const media = () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} })
  const values = {
    window: { location: { search: "", origin: "http://127.0.0.1:4173" }, matchMedia: media },
    location: { hash: `#settings/${slug}`, search: "", origin: "http://127.0.0.1:4173" },
  }
  const previous = Object.entries(values).map(([key, value]) => {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, key)
    Object.defineProperty(globalThis, key, { configurable: true, value })
    return [key, descriptor] as const
  })
  try {
    return run()
  } finally {
    previous.forEach(([key, descriptor]) => {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor)
      else Reflect.deleteProperty(globalThis, key)
    })
  }
}

function renderPage(slug: string, connected = false) {
  return inBrowser(slug, () => {
    const store = createRemoteStore({
      http: createRemoteHttp(),
      createTransport: () => {
        throw new Error("Rendering must not connect")
      },
  })
  store.container.setState((current) => ({
    ...current,
    owner: { id: "owner_v3", expiresAt: Date.now() + 60_000 },
    activeDeviceID: "dev_1",
    devices: [{ id: "dev_1", name: "Studio Mac", status: "active", online: true, createdAt: 1, lastSeenAt: 2 }],
    ...(connected ? { transport: { ...current.transport, kind: "open" as const }, connection: { kind: "connected" as const, deviceName: "Studio Mac" } } : {}),
  }))
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <SettingsPage phoneLayout={false} office={createOfficeSettings(null)} connect={() => {}} dots={() => {}} />
      </RemoteProvider>
    ))
  })
}

const text = (html: string) => html.slice(html.indexOf('class="settings"')).replace(/<!--[^>]*-->/g, "")

describe("v3 settings pages", () => {
  Object.entries(sections).forEach(([slug, labels]) => {
    test(`the ${slug} page shows the v3 sections and rows in order under a Reset button`, () => {
      const html = renderPage(slug)
      const body = text(html)
      const positions = labels.reduce<number[]>((found, label) => [...found, body.indexOf(`>${label}<`, found.at(-1) ?? 0)], [])
      expect(labels.filter((_, index) => positions[index]! < 0)).toEqual([])
      expect(html).toContain('class="preferences__reset"')
    })
  })

  test("notification delivery offers a real sound and lock-screen choice while quota scheduling remains machine-only", () => {
    const notice = text(renderPage("notice"))
    expect(notice).toContain('aria-label="Attention sound"')
    expect(notice).toContain('aria-label="Notification content"')
    for (const label of ["None", "Glass", "Felt", "Session title and status", "Hide details"]) expect(notice).toContain(`>${label}<`)
    const models = text(renderPage("models"))
    expect(models).toContain("provider_usage.refresh_interval_seconds")
    expect(models).toContain("5 minutes by default")
    expect(models).not.toContain('aria-label="Quota refresh interval"')
  })

  test("takeover reads Always on and the control page offers no dead control", () => {
    const html = renderPage("control")
    expect(text(html)).toContain("Always on")
    expect(html).not.toContain('role="switch"')
    expect(text(html)).not.toContain("Recenter</button>")
  })

  test("the browser profile the Web cannot change is plain text with its value, not a dead switch", () => {
    const tools = text(renderPage("tools"))
    expect(tools).toMatch(/Browser profile<\/strong>.*?class="preferences__value"[^>]*>(<!--[^>]*-->)*Chosen at each start/)
    expect(tools).not.toContain('aria-label="Browser profile"')
    expect(tools).not.toContain(">Isolated<")
  })

  test("the Office page has one Reset, in its header, and what it registers there restores the page's values", () => {
    const html = renderPage("office")
    expect(html).toMatch(/<button[^>]*class="preferences__reset"[^>]*aria-label="Reset Office"/)
    expect(html).not.toContain("Reset office appearance")
    const office = createOfficeSettings(null)
    office.present("office")
    office.update({ labels: false, followSelected: false })
    const registered: Array<() => void> = []
    inBrowser("office", () => renderToString(() => <OfficeSettings office={office} registerReset={(handler) => { if (handler) registered.push(handler) }} />))
    registered.at(-1)?.()
    expect(office.preferences()).toEqual(defaultOfficePreferences)
    expect(office.presentation()).toBe("conversation")
  })

  test("the backend and remote access are plain values, not dead controls", () => {
    const machine = text(renderPage("machine", true))
    expect(machine).toContain("Starting a dedicated backend is only possible in YCoding on that machine.")
    expect(machine).not.toContain('aria-label="Backend"')
    expect(machine).not.toContain('aria-label="Remote access"')
    expect(machine).toContain("Manage access from your other devices.")
  })

  test("remote access reads as not connected, never off, while the machine is out of reach", () => {
    const machine = text(renderPage("machine"))
    expect(machine).toContain("Not connected")
    expect(machine).not.toContain('aria-label="Remote access"')
  })
})

describe("v3 related pages", () => {
  const related = (slug: string) => {
    const body = text(renderPage(slug))
    const start = body.indexOf('id="related-pages-heading"')
    return start < 0 ? "" : body.slice(start)
  }

  test("account and devices links the machine manager and provider accounts", () => {
    expect(related("account")).toContain("Machine manager")
    expect(related("account")).toContain("Provider accounts")
  })

  test("meetings links meeting translation", () => {
    expect(related("meetings")).toContain("Meeting translation")
  })
})
