import Foundation
import AVFoundation
import Speech

/// Frame energy -> "when did the speaker last go quiet".
final class EnergyTracker: @unchecked Sendable {
    private let lock = NSLock()
    private var floor = 0.003
    private var carry: [Float] = []
    private var lastLoudEndMs: Double?
    private var quietFrames = 0

    /// `arrivalMs` = wall-clock time of the last sample in `p`.
    func feed(_ p: UnsafePointer<Float>, count: Int, rate: Double, arrivalMs: Double) {
        lock.lock(); defer { lock.unlock() }
        let fs = max(1, Int(rate * 0.02))
        var all = carry
        all.append(contentsOf: UnsafeBufferPointer(start: p, count: count))
        let total = all.count
        var k = 0
        while (k + 1) * fs <= total {
            var sum = 0.0
            for i in (k * fs)..<((k + 1) * fs) { let v = Double(all[i]); sum += v * v }
            let rms = (sum / Double(fs)).squareRoot()
            let end = (k + 1) * fs
            let frameEndMs = arrivalMs - Double(total - end) / rate * 1000.0
            if rms > max(0.015, 3 * floor) {
                lastLoudEndMs = frameEndMs
                quietFrames = 0
            } else {
                quietFrames += 1
                floor = floor * 0.995 + rms * 0.005
            }
            k += 1
        }
        carry = Array(all[(k * fs)...])
    }

    /// nil while loud frames are still arriving (or before any speech).
    var speechEndMs: Double? {
        lock.lock(); defer { lock.unlock() }
        guard let e = lastLoudEndMs, quietFrames >= 5 else { return nil }
        return e
    }
}

/// Live mic or test file -> SpeechAnalyzer -> protocol transcript messages.
final class Ears: @unchecked Sendable {
    let daemon: Daemon
    let audioFile: String?
    var onStatus: ((String) -> Void)?

    private let tracker = EnergyTracker()
    private let lock = NSLock()
    private var paused = false
    private var engine: AVAudioEngine?
    private var utterance = 1
    private var lastText = ""
    private var sentEnd: Double?

    init(daemon: Daemon, audioFile: String?) { self.daemon = daemon; self.audioFile = audioFile }

    func start() { Task { await run() } }

    func setPaused(_ p: Bool) {
        lock.lock(); paused = p; lock.unlock()
        if let e = engine { if p { e.pause() } else { try? e.start() } }
        onStatus?(p ? "Paused" : (audioFile != nil ? "Listening (test audio)" : "Listening"))
    }
    private var isPaused: Bool { lock.lock(); defer { lock.unlock() }; return paused }

    private func run() async {
        if audioFile == nil {
            let ok = await AVCaptureDevice.requestAccess(for: .audio)
            if !ok { log("microphone denied"); onStatus?("Microphone access needed"); return }
        }
        let tr = SpeechTranscriber(locale: Locale(identifier: "en-US"), transcriptionOptions: [],
                                   reportingOptions: [.volatileResults, .fastResults], attributeOptions: [])
        let an = SpeechAnalyzer(modules: [tr])
        guard let fmt = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [tr]) else {
            log("no analyzer format"); onStatus?("Speech model unavailable"); return
        }
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        do { try await an.start(inputSequence: stream) }
        catch { log("analyzer start failed: \(error.localizedDescription)"); onStatus?("Speech model unavailable"); return }

        let reader = Task { [self] in
            do { for try await r in tr.results { handle(String(r.text.characters), final: r.isFinal) } }
            catch { log("results error: \(error.localizedDescription)") }
        }
        onStatus?(audioFile != nil ? "Listening (test audio)" : "Listening")
        if let f = audioFile {
            await feedFile(f, fmt: fmt, cont: cont)
            cont.finish()
            try? await an.finalizeAndFinishThroughEndOfInput()
            await reader.value
        } else {
            startMic(fmt: fmt, cont: cont)
        }
    }

    // MARK: results

    private func handle(_ text: String, final: Bool) {
        let heard = nowMs()
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let end = tracker.speechEndMs
        lock.lock()
        if (t.isEmpty || t == lastText) && !final { lock.unlock(); return }
        lastText = t
        sentEnd = end
        let u = utterance
        if final { utterance += 1; lastText = "" }
        lock.unlock()
        log("transcript u=\(u) words=\(wordCount(t)) final=\(final)")
        daemon.send(["type": "transcript", "utterance": u, "text": t, "final": final,
                     "t_speech_end": end as Any? ?? NSNull(), "t_heard": heard])
    }

    /// The recogniser often has the whole command before 100 ms of quiet has passed, so the text it sent carried no
    /// speech-end time. When that time becomes known, the same text goes again with it.
    private func speechEndChanged() {
        guard let end = tracker.speechEndMs else { return }
        lock.lock()
        guard end != sentEnd, !lastText.isEmpty else { lock.unlock(); return }
        sentEnd = end
        let u = utterance, t = lastText
        lock.unlock()
        daemon.send(["type": "transcript", "utterance": u, "text": t, "final": false, "t_speech_end": end, "t_heard": nowMs()])
    }

    // MARK: file

    private func feedFile(_ path: String, fmt: AVAudioFormat, cont: AsyncStream<AnalyzerInput>.Continuation) async {
        guard let file = try? AVAudioFile(forReading: URL(fileURLWithPath: path)),
              let all = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(file.length)),
              (try? file.read(into: all)) != nil, let conv = AVAudioConverter(from: file.processingFormat, to: fmt),
              let d = all.floatChannelData?[0] else { log("cannot read audio file"); return }
        let src = file.processingFormat
        let step = AVAudioFrameCount(src.sampleRate * 0.02)
        let t0 = Date()
        var pos: AVAudioFrameCount = 0
        while pos < all.frameLength {
            let n = min(step, all.frameLength - pos)
            if !isPaused, let chunk = AVAudioPCMBuffer(pcmFormat: src, frameCapacity: n) {
                chunk.frameLength = n
                memcpy(chunk.floatChannelData![0], d + Int(pos), Int(n) * 4)
                tracker.feed(chunk.floatChannelData![0], count: Int(n), rate: src.sampleRate, arrivalMs: nowMs())
                speechEndChanged()
                if let out = convert(chunk, conv, fmt) { cont.yield(AnalyzerInput(buffer: out)) }
            }
            pos += n
            let wait = Double(pos) / src.sampleRate - Date().timeIntervalSince(t0)
            if wait > 0 { try? await Task.sleep(nanoseconds: UInt64(wait * 1e9)) }
        }
        log("file fed")
    }

    private func convert(_ buf: AVAudioPCMBuffer, _ conv: AVAudioConverter, _ fmt: AVAudioFormat) -> AVAudioPCMBuffer? {
        let cap = AVAudioFrameCount(Double(buf.frameLength) * fmt.sampleRate / buf.format.sampleRate) + 16
        guard let out = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: cap) else { return nil }
        var fed = false
        _ = conv.convert(to: out, error: nil) { _, st in
            if fed { st.pointee = .noDataNow; return nil }
            fed = true; st.pointee = .haveData; return buf
        }
        return out.frameLength > 0 ? out : nil
    }

    // MARK: mic

    private func startMic(fmt: AVAudioFormat, cont: AsyncStream<AnalyzerInput>.Continuation) {
        let e = AVAudioEngine()
        let input = e.inputNode
        let inFmt = input.outputFormat(forBus: 0)
        guard inFmt.sampleRate > 0, let conv = AVAudioConverter(from: inFmt, to: fmt) else {
            log("no input device"); onStatus?("Microphone access needed"); return
        }
        input.installTap(onBus: 0, bufferSize: 1024, format: inFmt) { [self] buf, _ in
            if isPaused { return }
            let arrival = nowMs()
            if let ch = buf.floatChannelData?[0] {
                tracker.feed(ch, count: Int(buf.frameLength), rate: buf.format.sampleRate, arrivalMs: arrival)
                self.speechEndChanged()
            }
            if let out = convert(buf, conv, fmt) { cont.yield(AnalyzerInput(buffer: out)) }
        }
        do { try e.start(); engine = e; log("mic started") }
        catch { log("engine start failed: \(error.localizedDescription)"); onStatus?("Microphone access needed") }
    }
}
