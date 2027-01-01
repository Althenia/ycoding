import AppKit

private final class FirstMouseButton: NSButton {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

private final class BackgroundPanel: NSPanel {
    static let sharedSpaces: NSWindow.CollectionBehavior = [.canJoinAllApplications, .canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
    static func activeScreen() -> NSScreen? {
        let location = NSEvent.mouseLocation
        return NSScreen.screens.first(where: { $0.frame.contains(location) }) ?? NSScreen.main ?? NSScreen.screens.first
    }
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

@MainActor
protocol WindowPicking {
    func pick(_ request: WindowChoiceRequest, options: [(UUID, String)]) async -> UUID?
}

struct ChooserPicking: WindowPicking {
    func pick(_ request: WindowChoiceRequest, options: [(UUID, String)]) async -> UUID? {
        guard !options.isEmpty, (try? HelperMain.preparePanels()) != nil, let chooser = WindowChooser(options: options) else { return nil }
        return await chooser.select(until: request.expiresAt)
    }
}

#if YCODING_INTERACTION_TEST_APPROVAL
struct TestTargetPicking: WindowPicking {
    let bundleID: String?

    func pick(_ request: WindowChoiceRequest, options: [(UUID, String)]) async -> UUID? {
        guard let bundleID else { return nil }
        let offered = Set(options.map(\.0))
        return request.windows.first { $0.target.bundleID == bundleID && offered.contains($0.id) }?.id
    }
}
#endif

@MainActor
final class WindowChooser: NSObject, NSWindowDelegate {
    private let panel: BackgroundPanel
    private let popup: NSPopUpButton
    private let options: [(UUID, String)]
    private var waiter: CheckedContinuation<UUID?, Never>?
    private var expiry: Timer?

    init?(options: [(UUID, String)]) {
        guard !options.isEmpty, let screen = BackgroundPanel.activeScreen() else { return nil }
        let area = screen.visibleFrame.insetBy(dx: 16, dy: 16)
        guard area.width >= 460, area.height >= 160 else { return nil }
        self.options = options
        let frame = NSRect(x: area.maxX - 460, y: area.maxY - 145, width: 460, height: 136)
        panel = BackgroundPanel(contentRect: frame, styleMask: [.titled, .closable, .nonactivatingPanel], backing: .buffered, defer: false)
        popup = NSPopUpButton(frame: NSRect(x: 16, y: 54, width: 428, height: 30), pullsDown: false)
        super.init()

        panel.title = "YCoding Window Control"
        panel.level = .statusBar
        panel.animationBehavior = .none
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.collectionBehavior = BackgroundPanel.sharedSpaces
        panel.delegate = self
        let content = NSView(frame: NSRect(origin: .zero, size: frame.size))
        content.wantsLayer = true
        content.layer?.backgroundColor = NSColor(srgbRed: 36 / 255, green: 40 / 255, blue: 47 / 255, alpha: 1).cgColor
        let prompt = NSTextField(labelWithString: "Choose one window for this Session.")
        prompt.frame = NSRect(x: 16, y: 99, width: 428, height: 19)
        prompt.font = NSFont(name: "Geist", size: 13) ?? .systemFont(ofSize: 13, weight: .semibold)
        prompt.textColor = NSColor(srgbRed: 242 / 255, green: 243 / 255, blue: 245 / 255, alpha: 1)
        popup.setAccessibilityLabel("Window to control")
        popup.addItems(withTitles: options.map { $0.1 })
        popup.font = NSFont(name: "Geist", size: 12) ?? .systemFont(ofSize: 12)
        let cancel = FirstMouseButton(title: "Cancel", target: self, action: #selector(cancelled))
        cancel.frame = NSRect(x: 256, y: 13, width: 90, height: 30)
        cancel.keyEquivalent = "\u{1B}"
        cancel.bezelStyle = .rounded
        let select = FirstMouseButton(title: "Continue", target: self, action: #selector(selected))
        select.frame = NSRect(x: 354, y: 13, width: 90, height: 30)
        select.keyEquivalent = "\r"
        select.bezelStyle = .rounded
        select.bezelColor = NSColor(srgbRed: 103 / 255, green: 215 / 255, blue: 164 / 255, alpha: 1)
        for view in [prompt, popup, cancel, select] as [NSView] { content.addSubview(view) }
        panel.contentView = content
    }

    func select(until expiresAt: Int64) async -> UUID? {
        let remaining = TimeInterval(expiresAt) / 1000 - Date.now.timeIntervalSince1970
        guard remaining > 0 else { return nil }
        return await withCheckedContinuation { continuation in
            waiter = continuation
            let timer = Timer(timeInterval: remaining, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated { self?.finish(nil) }
            }
            expiry = timer
            RunLoop.main.add(timer, forMode: .common)
            panel.orderFrontRegardless()
        }
    }

    func windowWillClose(_ notification: Notification) { finish(nil) }

    @objc private func cancelled() { finish(nil) }

    @objc private func selected() {
        let index = popup.indexOfSelectedItem
        finish(panel.isVisible && options.indices.contains(index) ? options[index].0 : nil)
    }

    private func finish(_ id: UUID?) {
        expiry?.invalidate()
        expiry = nil
        panel.orderOut(nil)
        let continuation = waiter
        waiter = nil
        continuation?.resume(returning: id)
    }
}
