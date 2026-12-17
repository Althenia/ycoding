import AppKit

private final class PromptPanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
}

private final class PromptField: NSTextField {
    var onSubmit: (String) -> Void = { _ in }

    override func textDidEndEditing(_ notification: Notification) {
        super.textDidEndEditing(notification)
        guard (notification.userInfo?["NSTextMovement"] as? Int) == NSTextMovement.return.rawValue else { return }
        onSubmit(stringValue)
    }
}

@MainActor
final class PromptPill: NSObject {
    static func steerText(_ text: String) -> String? {
        let clean = OverlayShape.sanitized(text).replacingOccurrences(of: "  ", with: " ").trimmingCharacters(in: .whitespacesAndNewlines)
        return clean.isEmpty || clean.count > 4096 ? nil : clean
    }

    private let panel: PromptPanel
    private let field = PromptField()
    private let mic: NSButton
    private let close: NSButton
    private let submit: (String) -> Void
    private let voice: (Bool) -> Void
    private var listening = false

    init?(submit: @escaping (String) -> Void, voice: @escaping (Bool) -> Void) {
        guard let screen = Presence.activeScreen() else { return nil }
        let area = screen.visibleFrame
        let size = NSSize(width: 440, height: 56)
        let frame = NSRect(x: area.midX - size.width / 2, y: area.minY + 32, width: size.width, height: size.height)
        panel = PromptPanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        mic = NSButton(frame: NSRect(x: size.width - 44, y: 12, width: 28, height: 28))
        close = NSButton(frame: NSRect(x: 2, y: size.height - 20, width: 18, height: 18))
        self.submit = submit
        self.voice = voice
        super.init()
        Presence.float(panel)
        panel.becomesKeyOnlyIfNeeded = true
        panel.title = "Control computer"
        panel.setAccessibilityLabel("Control computer")

        let content = NSView(frame: NSRect(origin: .zero, size: size))
        let glass = Presence.glass(NSRect(x: 8, y: 6, width: size.width - 16, height: 40), radius: 20)
        content.addSubview(glass)
        field.frame = NSRect(x: 28, y: 15, width: size.width - 84, height: 22)
        field.placeholderAttributedString = NSAttributedString(string: "Control computer", attributes: [
            .foregroundColor: Presence.frost.withAlphaComponent(0.55), .font: Presence.font(13),
        ])
        field.font = Presence.font(13)
        field.textColor = Presence.frost
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.cell?.isScrollable = true
        field.cell?.usesSingleLineMode = true
        field.setAccessibilityLabel("Control computer")
        field.onSubmit = { [weak self] text in self?.send(text) }
        content.addSubview(field)

        Presence.circle(mic, symbol: "mic", label: "Start voice")
        mic.target = self
        mic.action = #selector(toggleVoice)
        content.addSubview(mic)
        Presence.circle(close, symbol: "xmark", label: "Close Control computer")
        close.target = self
        close.action = #selector(dismiss)
        content.addSubview(close)
        panel.contentView = content
    }

    var panels: [NSPanel] { [panel] }

    func show() { panel.orderFrontRegardless() }

    func hide() { panel.orderOut(nil) }

    private func send(_ text: String) {
        field.stringValue = ""
        guard let text = Self.steerText(text) else { return }
        submit(text)
    }

    @objc private func toggleVoice() {
        listening.toggle()
        Presence.circle(mic, symbol: listening ? "mic.fill" : "mic", label: listening ? "Stop voice" : "Start voice")
        voice(listening)
    }

    @objc private func dismiss() { hide() }
}
