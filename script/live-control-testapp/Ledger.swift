import AppKit
import SwiftUI

enum Ledger {
    private static let events: FileHandle? = ProcessInfo.processInfo.environment["LIVE_CONTROL_EVENTS"]
        .flatMap { FileHandle(forWritingAtPath: $0) }

    static func record(_ event: String) {
        guard let events else { return }
        events.seekToEndOfFile()
        events.write(Data((event + "\n").utf8))
    }

    @MainActor
    static func run(title: String, size: NSSize, content: some View) -> Never {
        let environment = ProcessInfo.processInfo.environment
        if environment["YCODING_TEST_ISOLATED_MACOS"] != "1" {
            guard environment["YCODING_TEST_ISOLATED_MACOS"] == nil,
                  environment["CI"] == nil, environment["SSH_CONNECTION"] == nil, environment["SSH_TTY"] == nil,
                  environment["LIVE_CONTROL_EVENTS"] == nil, Bundle.main.bundleIdentifier == "local.synthetic.BuildSettings",
                  CommandLine.arguments.dropFirst().elementsEqual(["--local-mac"]) else { exit(77) }
        }
        let app = NSApplication.shared
        _ = app.setActivationPolicy(.accessory)
        let window = NSWindow(contentRect: NSRect(origin: NSPoint(x: 160, y: 240), size: size), styleMask: [.titled, .miniaturizable],
                              backing: .buffered, defer: false)
        window.title = title
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: content)
        window.orderBack(nil)
        record("ready \(getpid()) window \(window.windowNumber)")
        app.run()
        exit(0)
    }
}
