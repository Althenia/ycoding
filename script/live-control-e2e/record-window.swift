import AppKit
import AVFoundation
import Foundation
import ScreenCaptureKit

final class Finished: NSObject, SCRecordingOutputDelegate, @unchecked Sendable {
    private let lock = NSLock()
    private var outcome: Result<Void, Error>?
    private var waiter: CheckedContinuation<Void, Error>?

    func recordingOutput(_ recordingOutput: SCRecordingOutput, didFailWithError error: Error) { settle(.failure(error)) }

    func recordingOutputDidFinishRecording(_ recordingOutput: SCRecordingOutput) { settle(.success(())) }

    func wait() async throws {
        try await withCheckedThrowingContinuation { continuation in
            let ready = lock.withLock { () -> Result<Void, Error>? in
                if outcome == nil { waiter = continuation }
                return outcome
            }
            if let ready { continuation.resume(with: ready) }
        }
    }

    private func settle(_ result: Result<Void, Error>) {
        let pending = lock.withLock { () -> CheckedContinuation<Void, Error>? in
            outcome = result
            defer { waiter = nil }
            return waiter
        }
        pending?.resume(with: result)
    }
}

final class Termination: @unchecked Sendable {
    private let source = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .global())
    private let lock = NSLock()
    private var waiter: CheckedContinuation<Void, Never>?

    init() {
        signal(SIGTERM, SIG_IGN)
        source.setEventHandler { [weak self] in self?.finish() }
        source.resume()
    }

    func wait(seconds: Double) async {
        await withCheckedContinuation { continuation in
            lock.withLock { waiter = continuation }
            DispatchQueue.global().asyncAfter(deadline: .now() + seconds) { [weak self] in self?.finish() }
        }
    }

    private func finish() {
        let pending = lock.withLock { () -> CheckedContinuation<Void, Never>? in
            defer { waiter = nil }
            return waiter
        }
        pending?.resume()
    }
}

@main
struct RecordWindow {
    static func main() async throws {
        guard ProcessInfo.processInfo.environment["YCODING_TEST_ISOLATED_MACOS"] == "1" else { exit(77) }
        let arguments = CommandLine.arguments
        guard arguments.count == 4, let pid = Int32(arguments[1]), let seconds = Double(arguments[2]) else {
            FileHandle.standardError.write(Data("Usage: record-window <owner pid> <max seconds> <output.mov>\n".utf8))
            exit(64)
        }
        _ = await MainActor.run { NSApplication.shared }
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: false)
        guard let window = content.windows.first(where: { $0.owningApplication?.processID == pid && $0.frame.width >= 100 }) else {
            FileHandle.standardError.write(Data("No window owned by pid \(pid)\n".utf8))
            exit(66)
        }
        let configuration = SCStreamConfiguration()
        configuration.width = Int(window.frame.width * 2)
        configuration.height = Int(window.frame.height * 2)
        configuration.minimumFrameInterval = CMTime(value: 1, timescale: 30)
        configuration.showsCursor = false
        let stream = SCStream(filter: SCContentFilter(desktopIndependentWindow: window), configuration: configuration, delegate: nil)
        let output = SCRecordingOutputConfiguration()
        output.outputURL = URL(fileURLWithPath: arguments[3])
        output.outputFileType = .mov
        let finished = Finished()
        try stream.addRecordingOutput(SCRecordingOutput(configuration: output, delegate: finished))
        try await stream.startCapture()
        let termination = Termination()
        print("recording window \(window.windowID) of pid \(pid)")
        await termination.wait(seconds: seconds)
        do {
            try await stream.stopCapture()
        } catch let error as SCStreamError where error.code == .attemptToStopStreamState {
            print("stream already stopped")
        }
        try await finished.wait()
        print("saved \(arguments[3])")
    }
}
