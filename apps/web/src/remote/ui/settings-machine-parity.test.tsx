import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { DeviceSettings, MachineSettings } from "./settings"

function withRemoteState(render: () => ReturnType<typeof MachineSettings>): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "", origin: "http://127.0.0.1:4173" } } })
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: () => {
      throw new Error("Rendering must not connect")
    },
  })
  try {
    store.container.setState((current) => ({
      ...current,
      owner: { id: "owner_parity_test", expiresAt: Date.now() + 60_000 },
      activeDeviceID: "dev_1",
      connection: { kind: "connected", deviceName: "Primary Mac" },
      devices: [
        { id: "dev_1", name: "mac-primary", alias: "Primary Mac", status: "active", online: true, createdAt: 1_680_000_000_000, lastSeenAt: 1_700_000_000_000 },
        { id: "dev_2", name: "mac-secondary", status: "active", online: false, createdAt: 1_680_000_000_000, lastSeenAt: 1_700_000_000_000 },
        { id: "dev_3", name: "mac-revoked", status: "revoked", online: false, createdAt: 1_680_000_000_000, lastSeenAt: 1_690_000_000_000 },
      ],
    }))
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        {render()}
      </RemoteProvider>
    ))
  } finally {
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else delete (globalThis as { window?: unknown }).window
  }
}

describe("settings #59/#67/#109 black-box parity", () => {
  test("#59 compact MachineSettings collapses keep-awake safety details on desktop and provides in-place Refresh", () => {
    const html = withRemoteState(() => <MachineSettings phoneLayout={false} compact />)
    expect(html).toContain('id="machine-selected-name"')
    expect(html).toContain("Primary Mac")
    expect(html).toContain('aria-label="Refresh"')
    expect(html).toContain(">Refresh<")
    expect(html).toContain("Keep-awake safety details")
    expect(html).toContain('aria-controls="machine-awake-safety"')
    expect(html).toContain('aria-expanded="false"')
  })

  test("standalone MachineSettings without compact keeps desktop caveat open for keep-awake contract", () => {
    const html = withRemoteState(() => <MachineSettings phoneLayout={false} />)
    expect(html).toContain('id="machine-awake-caveat"')
    expect(html).not.toContain("Keep-awake safety details")
  })

  test("#67 pairingCard DeviceSettings renders dedicated centered card with disclosure before issuing and without Devices table or leaked credentials", () => {
    const html = withRemoteState(() => <DeviceSettings pairingCard />)
    expect(html).toContain("data-pairing-stage")
    expect(html).toContain("data-pairing-card")
    expect(html).toContain("Pair this device")
    expect(html).toContain('class="device-access-note"')
    expect(html).toContain("All existing and future Sessions are accessible while this device is connected.")
    expect(html).toContain("Create enrollment code")
    expect(html).toContain(">Cancel<")
    expect(html).toContain('aria-label="Refresh"')
    expect(html).not.toContain('id="device-settings"')
    expect(html).not.toContain('aria-label="Registered devices"')
    expect(html).not.toContain("device-table")
    expect(html).not.toContain("123405")
    expect(html).not.toContain("data-enrollment-expires")
    expect(html).not.toContain("Enrollment code (shown once)")
  })

  test("#63 DeviceSettings without pairingCard keeps full Devices section and table unaffected", () => {
    const html = withRemoteState(() => <DeviceSettings />)
    expect(html).toContain('id="device-settings"')
    expect(html).toContain('aria-label="Registered devices"')
    expect(html).toContain("Primary Mac")
    expect(html).toContain("Create enrollment code")
    expect(html).not.toContain("data-pairing-card")
  })

  test("#109 MachineSettings filters rows by query and status without losing alias rename labels", () => {
    const onlineOnly = withRemoteState(() => (
      <MachineSettings phoneLayout={false} compact filterQuery="Primary" statusFilter="online" showRefresh={false} />
    ))
    expect(onlineOnly).toContain('data-device-id="dev_1"')
    expect(onlineOnly).toContain('aria-label="Edit name of Primary Mac"')
    expect(onlineOnly).not.toContain('data-device-id="dev_2"')
    expect(onlineOnly).not.toContain('data-device-id="dev_3"')
    expect(onlineOnly).not.toContain('aria-label="Refresh"')

    const emptyMatch = withRemoteState(() => (
      <MachineSettings phoneLayout={false} compact filterQuery="nonexistent-host" statusFilter="all" showRefresh={false} />
    ))
    expect(emptyMatch).toContain("No devices match the current filter.")
  })
})
