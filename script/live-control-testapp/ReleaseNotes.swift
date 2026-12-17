import SwiftUI

struct ReleaseNotesView: View {
    @State private var version = "0.0.1"
    @State private var drafts = 0

    var body: some View {
        Form {
            TextField("Release version", text: $version)
                .accessibilityLabel("Release version")
            Button("Save draft") { drafts += 1 }
        }
        .padding(16)
        .frame(width: 360, height: 140)
        .onChange(of: version) { _, value in Ledger.record("version \(value)") }
        .onChange(of: drafts) { _, value in Ledger.record("drafts \(value)") }
    }
}

@main
struct ReleaseNotesApp {
    @MainActor
    static func main() {
        Ledger.run(title: "Release Notes", size: NSSize(width: 360, height: 140), content: ReleaseNotesView())
    }
}
