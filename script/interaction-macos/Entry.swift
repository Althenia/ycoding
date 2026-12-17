@main
struct InteractionService {
    @MainActor
    static func main() {
        #if YCODING_INTERACTION_TEST_APPROVAL
        HelperMain.run(authentication: TestOwnerApproval(), picking: TestTargetPicking(bundleID: testTarget()))
        #else
        HelperMain.run(authentication: DeviceOwnerAuthentication(), picking: ChooserPicking())
        #endif
    }
}

#if YCODING_INTERACTION_TEST_APPROVAL
final class TestOwnerApproval: OwnerAuthentication {
    @MainActor func confirm(_ reason: String) async throws {}
    @MainActor func cancel() {}
}

private func testTarget() -> String? {
    if let value = ProcessInfo.processInfo.environment["YCODING_INTERACTION_TEST_TARGET"], !value.isEmpty { return value }
    let sidecar = Bundle.main.bundleURL.deletingPathExtension().appendingPathExtension("test-target")
    return (try? String(contentsOf: sidecar, encoding: .utf8))?.trimmingCharacters(in: .whitespacesAndNewlines)
}
#endif
