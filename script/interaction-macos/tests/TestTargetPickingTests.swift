import AppKit

@main
struct TestTargetPickingTests {
    @MainActor
    static func main() async throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print("FAIL: \(message)") }
        }

        let other = UUID()
        let settings = UUID()
        let notes = UUID()
        let request = try JSONDecoder().decode(WindowChoiceRequest.self, from: Data("""
        {"candidateID":"\(UUID())","sessionID":"ses_fixture","expiresAt":\(Int64(Date.now.timeIntervalSince1970 * 1000) + 30_000),
         "windows":[
          {"id":"\(other)","target":{"pid":11,"started":"1:1","bundleID":"com.example.Other","windowID":1}},
          {"id":"\(settings)","target":{"pid":12,"started":"1:2","bundleID":"local.synthetic.BuildSettings","windowID":2}},
          {"id":"\(notes)","target":{"pid":13,"started":"1:3","bundleID":"local.synthetic.ReleaseNotes","windowID":3}}]}
        """.utf8))
        let offered = [(other, "Other"), (settings, "BuildSettings"), (notes, "ReleaseNotes")]

        let picked = await TestTargetPicking(bundleID: "local.synthetic.BuildSettings").pick(request, options: offered)
        check(picked == settings, "The configured test target must be chosen without a chooser: \(String(describing: picked))")
        check(await TestTargetPicking(bundleID: "local.synthetic.Missing").pick(request, options: offered) == nil,
              "An unmatched test target must choose nothing")
        check(await TestTargetPicking(bundleID: nil).pick(request, options: offered) == nil,
              "Without a configured test target nothing is chosen")
        check(await TestTargetPicking(bundleID: "local.synthetic.BuildSettings").pick(request, options: [(other, "Other")]) == nil,
              "A window that was not offered must never be chosen")

        if failures > 0 { exit(1) }
        print("TestTargetPickingTests passed")
    }
}
