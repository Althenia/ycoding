import Foundation

enum LocalMacTest {
    static var requested: Bool {
        CommandLine.arguments.dropFirst().elementsEqual(["--local-mac"])
    }

    static func requireConsole() {
        let environment = ProcessInfo.processInfo.environment
        guard requested, environment["YCODING_TEST_ISOLATED_MACOS"] == nil,
              environment["CI"] == nil, environment["SSH_CONNECTION"] == nil,
              environment["SSH_TTY"] == nil, environment["PILL_RENDER_DIR"] == nil,
              environment["YCODING_OVERLAY_RENDER_DIR"] == nil, environment["LIVE_CONTROL_EVENTS"] == nil,
              WindowHost.awake() else {
            print("REFUSED: local tests require --local-mac on an unlocked local console without recording")
            exit(77)
        }
    }
}
