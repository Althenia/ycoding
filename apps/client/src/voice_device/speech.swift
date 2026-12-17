import AVFoundation
import Foundation

#if canImport(Speech) && compiler(>=6.2)
import Speech

private func copy(_ message: String, _ buffer: UnsafeMutablePointer<CChar>?, _ length: Int) {
    guard let buffer, length > 0 else { return }
    let bytes = Array(message.utf8.prefix(length - 1))
    for (index, byte) in bytes.enumerated() { buffer[index] = CChar(bitPattern: byte) }
    buffer[bytes.count] = 0
}

private func blocking<T>(_ operation: @escaping () async -> T) -> T {
    let done = DispatchSemaphore(value: 0)
    var value: T?
    Task.detached {
        value = await operation()
        done.signal()
    }
    done.wait()
    return value!
}

private enum Prepared {
    case ready(SpeechTranscriber, AVAudioFormat)
    case failed(String)
}

private func prepare(_ identifier: String, install: Bool) async -> Prepared {
    guard SpeechTranscriber.isAvailable else {
        return .failed("On-device SpeechTranscriber is not available on this Mac. Choose the sherpa-onnx speech route.")
    }
    guard let locale = await SpeechTranscriber.supportedLocale(equivalentTo: identifier.isEmpty ? Locale.current : Locale(identifier: identifier)) else {
        return .failed("On-device transcription does not support the language \(identifier.isEmpty ? Locale.current.identifier : identifier). Choose another language or the sherpa-onnx speech route.")
    }
    let transcriber = SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [.volatileResults], attributeOptions: [])
    if install {
        do {
            if let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
                try await request.downloadAndInstall()
            }
        } catch {
            return .failed("Installing the on-device speech assets for \(locale.identifier) failed: \(error.localizedDescription)")
        }
    }
    var status = await AssetInventory.status(forModules: [transcriber])
    if status == .supported, (try? await AssetInventory.reserve(locale: locale)) != nil {
        status = await AssetInventory.status(forModules: [transcriber])
    }
    guard status == .installed else {
        return .failed("The on-device speech assets for \(locale.identifier) are not installed (\(status)). Install them from live-control settings before starting voice.")
    }
    guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber]) else {
        return .failed("On-device transcription offers no audio format for \(locale.identifier).")
    }
    return .ready(transcriber, format)
}

private final class AppleSpeech: @unchecked Sendable {
    let analyzer: SpeechAnalyzer
    let input: AsyncStream<AnalyzerInput>.Continuation
    let source = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 48000, channels: 1, interleaved: false)!
    let converter: AVAudioConverter
    let target: AVAudioFormat
    let lock = NSLock()
    var results: [(String, Bool)] = []
    var failure: String?
    var reader: Task<Void, Never>?

    init(_ analyzer: SpeechAnalyzer, _ input: AsyncStream<AnalyzerInput>.Continuation, _ target: AVAudioFormat) {
        self.analyzer = analyzer
        self.input = input
        self.target = target
        converter = AVAudioConverter(from: source, to: target)!
    }

    func push(_ text: String, _ stable: Bool) {
        lock.lock()
        if let last = results.last, !last.1 {
            results[results.count - 1] = (text, stable)
        } else if results.count < 256 {
            results.append((text, stable))
        }
        lock.unlock()
    }

    func accept(_ samples: UnsafePointer<Int16>, _ count: UInt32) -> Bool {
        guard let buffer = AVAudioPCMBuffer(pcmFormat: source, frameCapacity: count) else { return false }
        buffer.frameLength = count
        buffer.int16ChannelData![0].update(from: samples, count: Int(count))
        let capacity = AVAudioFrameCount(Double(count) * target.sampleRate / source.sampleRate) + 32
        guard let converted = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return false }
        var supplied = false
        var error: NSError?
        let status = converter.convert(to: converted, error: &error) { _, state in
            if supplied {
                state.pointee = .noDataNow
                return nil
            }
            supplied = true
            state.pointee = .haveData
            return buffer
        }
        guard status != .error else { return false }
        if converted.frameLength > 0 { input.yield(AnalyzerInput(buffer: converted)) }
        return true
    }

    func fail(_ message: String) {
        lock.lock()
        failure = message
        lock.unlock()
    }

    func poll(_ text: UnsafeMutablePointer<CChar>?, _ length: Int) -> Int32 {
        lock.lock()
        defer { lock.unlock() }
        if let failure {
            copy(failure, text, length)
            return -1
        }
        guard !results.isEmpty else { return 0 }
        let (value, stable) = results.removeFirst()
        copy(value, text, length)
        return stable ? 2 : 1
    }
}

private struct Failure: Error {
    let message: String
}

private func open(_ identifier: String) async -> Result<AppleSpeech, Failure> {
    let transcriber: SpeechTranscriber
    let format: AVAudioFormat
    switch await prepare(identifier, install: false) {
    case let .ready(module, compatible):
        transcriber = module
        format = compatible
    case let .failed(message):
        return .failure(Failure(message: message))
    }
    let (stream, continuation) = AsyncStream.makeStream(of: AnalyzerInput.self, bufferingPolicy: .bufferingOldest(1024))
    let analyzer = SpeechAnalyzer(modules: [transcriber])
    let speech = AppleSpeech(analyzer, continuation, format)
    do {
        try await analyzer.start(inputSequence: stream)
    } catch {
        return .failure(Failure(message: "On-device transcription could not start: \(error.localizedDescription)"))
    }
    speech.reader = Task.detached {
        do {
            for try await result in transcriber.results {
                speech.push(String(result.text.characters), result.isFinal)
            }
        } catch {
            speech.fail("On-device transcription stopped: \(error.localizedDescription)")
        }
    }
    return .success(speech)
}

@_cdecl("yc_apple_speech_status")
public func yc_apple_speech_status(_ locale: UnsafePointer<CChar>, _ install: Bool, _ error: UnsafeMutablePointer<CChar>?, _ length: Int) -> Int32 {
    let identifier = String(cString: locale)
    switch blocking({ await prepare(identifier, install: install) }) {
    case .ready: return 1
    case let .failed(message):
        copy(message, error, length)
        return 0
    }
}

@_cdecl("yc_apple_speech_open")
public func yc_apple_speech_open(_ locale: UnsafePointer<CChar>, _ error: UnsafeMutablePointer<CChar>?, _ length: Int) -> UnsafeMutableRawPointer? {
    let identifier = String(cString: locale)
    switch blocking({ await open(identifier) }) {
    case let .success(speech): return Unmanaged.passRetained(speech as AnyObject).toOpaque()
    case let .failure(failure):
        copy(failure.message, error, length)
        return nil
    }
}

@_cdecl("yc_apple_speech_accept")
public func yc_apple_speech_accept(_ handle: UnsafeMutableRawPointer, _ samples: UnsafePointer<Int16>, _ count: UInt32) -> Bool {
    let speech = Unmanaged<AnyObject>.fromOpaque(handle).takeUnretainedValue() as! AppleSpeech
    return speech.accept(samples, count)
}

@_cdecl("yc_apple_speech_poll")
public func yc_apple_speech_poll(_ handle: UnsafeMutableRawPointer, _ text: UnsafeMutablePointer<CChar>?, _ length: Int) -> Int32 {
    let speech = Unmanaged<AnyObject>.fromOpaque(handle).takeUnretainedValue() as! AppleSpeech
    return speech.poll(text, length)
}

@_cdecl("yc_apple_speech_finish")
public func yc_apple_speech_finish(_ handle: UnsafeMutableRawPointer) {
    let speech = Unmanaged<AnyObject>.fromOpaque(handle).takeUnretainedValue() as! AppleSpeech
    speech.input.finish()
    blocking {
        try? await speech.analyzer.finalizeAndFinishThroughEndOfInput()
        await speech.reader?.value
    }
}

@_cdecl("yc_apple_speech_close")
public func yc_apple_speech_close(_ handle: UnsafeMutableRawPointer) {
    let speech = Unmanaged<AnyObject>.fromOpaque(handle).takeRetainedValue() as! AppleSpeech
    speech.input.finish()
    blocking {
        await speech.analyzer.cancelAndFinishNow()
        speech.reader?.cancel()
        await speech.reader?.value
    }
}
#else
@_cdecl("yc_apple_speech_status")
public func yc_apple_speech_status(_ locale: UnsafePointer<CChar>, _ install: Bool, _ error: UnsafeMutablePointer<CChar>?, _ length: Int) -> Int32 {
    let message = Array("This build has no SpeechAnalyzer support. Choose the sherpa-onnx speech route.".utf8.prefix(max(length - 1, 0)))
    if let error, length > 0 {
        for (index, byte) in message.enumerated() { error[index] = CChar(bitPattern: byte) }
        error[message.count] = 0
    }
    return 0
}
#endif
