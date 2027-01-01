import AppKit

guard ProcessInfo.processInfo.environment["YCODING_TEST_ISOLATED_MACOS"] == "1" else { exit(77) }
let directory = Bundle.main.bundleURL.deletingLastPathComponent()
let events = try FileHandle(forWritingTo: directory.appendingPathComponent("events"))
func record(_ event: String) {
    events.write(Data((event + "\n").utf8))
}

final class Receiver: NSObject {
    @objc func click() { record("click") }
}

let app = NSApplication.shared
var front: pid_t?
var pointer: NSPoint?
let frame = CGRect(x: 50, y: 70, width: 148, height: 76)
func window() -> (NSWindow, NSTextField) {
    let window = NSWindow(contentRect: frame, styleMask: [.titled], backing: .buffered, defer: false)
    window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .canJoinAllApplications]
    let field = NSTextField(frame: CGRect(x: 8, y: 39, width: 130, height: 28))
    window.contentView!.addSubview(field)
    window.initialFirstResponder = field
    return (window, field)
}
let (cover, other) = window()
let (target, field) = window()
let receiver = Receiver()
let button = NSButton(title: "Probe", target: receiver, action: #selector(Receiver.click))
button.frame = CGRect(x: 8, y: 5, width: 130, height: 30)
target.contentView!.addSubview(button)
DispatchQueue.main.async {
    cover.orderBack(nil)
    target.orderBack(nil)
}
let deadline = Date().addingTimeInterval(30)
var ready = false
var typed = false
let spaceWatch = NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.activeSpaceDidChangeNotification, object: nil, queue: .main) { _ in
    if ready { record("active Space changed"); exit(1) }
}
for name in [NSApplication.didBecomeActiveNotification, NSWindow.didBecomeKeyNotification] {
    NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in record(name.rawValue) }
}
let monitor = NSEvent.addLocalMonitorForEvents(matching: [.scrollWheel, .leftMouseDown]) { event in
    record(event.window != target ? "wrong window" : event.type == .scrollWheel ? "scroll" : "down")
    return event
}
Timer.scheduledTimer(withTimeInterval: 0.01, repeats: true) { _ in
    if Date() >= deadline || !FileManager.default.fileExists(atPath: directory.path) { exit(0) }
    let above = CGWindowListCopyWindowInfo(.optionOnScreenAboveWindow, CGWindowID(target.windowNumber)) as? [[String: Any]]
    let covered = above?.contains { ($0[kCGWindowNumber as String] as? Int) == cover.windowNumber } == true
    if !ready && covered && app.isRunning {
        front = NSWorkspace.shared.frontmostApplication?.processIdentifier
        pointer = NSEvent.mouseLocation
        ready = true
        record("ready \(getpid()) \(target.windowNumber)")
    }
    let current = NSWorkspace.shared.frontmostApplication
    let focusUnchanged = front != nil && front == current?.processIdentifier
    let pointerUnchanged = pointer == NSEvent.mouseLocation
    if ready && (!covered || !focusUnchanged || !pointerUnchanged || !other.stringValue.isEmpty) {
        let targetFront = current?.processIdentifier == getpid()
        let helperFront = current?.bundleIdentifier == "app.ycoding.interaction"
        record("covered=\(covered) focusUnchanged=\(focusUnchanged) siblingEmpty=\(other.stringValue.isEmpty) pointerUnchanged=\(pointerUnchanged) targetFront=\(targetFront) helperFront=\(helperFront)")
        exit(1)
    }
    if !typed && field.stringValue == "z" {
        typed = true
        record("typed")
    }
}
app.run()
