import AppKit
import ScreenCaptureKit
import Vision

struct RecognizedText: Codable, Equatable, Sendable {
    let text: String
    let frame: CGRect
}

enum Visual {
    static let frames = NewestOnly()

    static func lines(_ observations: [(String, CGRect)], size: CGSize) -> [RecognizedText] {
        observations.lazy.compactMap { text, normalized -> RecognizedText? in
            let clean = String(OverlayShape.sanitized(text).prefix(128)).trimmingCharacters(in: .whitespaces)
            guard !clean.isEmpty, !WindowSafety.sensitive(role: "AXStaticText", description: clean) else { return nil }
            let frame = CGRect(x: normalized.minX * size.width, y: (1 - normalized.maxY) * size.height,
                               width: normalized.width * size.width, height: normalized.height * size.height)
            return RecognizedText(text: clean, frame: frame.integral)
        }.prefix(64).map { $0 }
    }

    static func recognize(_ target: InteractionTarget, verify: PreviewFence) async throws -> [RecognizedText] {
        let token = frames.begin()
        func current() throws {
            try verify()
            guard frames.current(token) else { throw Refusal.staleRevision }
        }
        try current()
        try WindowHost.verifyTarget(target)
        guard CGPreflightScreenCaptureAccess() else { throw Refusal.permissionMissing }
        let shareable = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: false)
        try current()
        let windows = shareable.windows.filter {
            $0.windowID == target.windowID && $0.owningApplication?.processID == target.pid
                && $0.owningApplication?.bundleIdentifier == target.bundleID
        }
        guard windows.count == 1, let window = windows.first, window.frame.width >= 1, window.frame.height >= 1 else { throw Refusal.targetChanged }
        let scale = min(2, 1600 / window.frame.width, 1600 / window.frame.height)
        let config = SCStreamConfiguration()
        config.width = max(1, Int(window.frame.width * scale))
        config.height = max(1, Int(window.frame.height * scale))
        config.showsCursor = false
        config.ignoreShadowsSingleWindow = true
        let image = try await SCScreenshotManager.captureImage(contentFilter: SCContentFilter(desktopIndependentWindow: window), configuration: config)
        try current()
        let found = try await Task.detached(priority: .userInitiated) { () throws -> [(String, CGRect)] in
            let request = VNRecognizeTextRequest()
            request.recognitionLevel = .fast
            request.usesLanguageCorrection = false
            try VNImageRequestHandler(cgImage: image, options: [:]).perform([request])
            return (request.results ?? []).compactMap { observation in
                observation.topCandidates(1).first.map { ($0.string, observation.boundingBox) }
            }
        }.value
        try current()
        return lines(found, size: window.frame.size)
    }
}
