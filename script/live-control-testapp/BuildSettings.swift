import AppKit
import SwiftUI

private let move: DispatchSourceSignal = {
    signal(SIGUSR1, SIG_IGN)
    let source = DispatchSource.makeSignalSource(signal: SIGUSR1, queue: .main)
    source.setEventHandler {
        guard let window = NSApp.windows.first(where: \.isVisible) else { return }
        window.setFrameOrigin(NSPoint(x: window.frame.minX + 40, y: window.frame.minY - 30))
        Ledger.record("moved")
    }
    source.resume()
    return source
}()

struct BuildSettingsView: View {
    @State private var jobs = 4.0
    @State private var optimize = false
    @State private var output = "app-debug"
    @State private var applied = 0

    var body: some View {
        Form {
            Section("Compilation") {
                Slider(value: $jobs, in: 1...16, step: 1) { Text("Parallel jobs") }
                    .accessibilityLabel("Parallel jobs")
                Text("Parallel jobs: \(Int(jobs))")
                Toggle("Optimize for size", isOn: $optimize)
                TextField("Output name", text: $output)
                    .accessibilityLabel("Output name")
            }
            Button("Apply build settings") { applied += 1 }
        }
        .padding(16)
        .frame(width: 420, height: 260)
        .onChange(of: jobs) { _, value in Ledger.record("jobs \(Int(value))") }
        .onChange(of: optimize) { _, value in Ledger.record("optimize \(value)") }
        .onChange(of: output) { _, value in Ledger.record("output \(value)") }
        .onChange(of: applied) { _, value in Ledger.record("applied \(value)") }
    }
}

@main
struct BuildSettingsApp {
    @MainActor
    static func main() {
        _ = move
        Ledger.run(title: "Build Settings", size: NSSize(width: 420, height: 260), content: BuildSettingsView())
    }
}
