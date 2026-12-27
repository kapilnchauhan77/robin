import FluidAudio
import Foundation

struct HearOptions {
    let modelDirectory: URL
    let language: CohereAsrConfig.Language
    let mode: CohereAsrConfig.TranscriptMode

    init?(arguments: [String]) {
        guard arguments.count == 6 else { return nil }
        var values: [String: String] = [:]
        for index in stride(from: 0, to: arguments.count, by: 2) {
            guard values.updateValue(arguments[index + 1], forKey: arguments[index]) == nil else { return nil }
        }
        guard let path = values["--model"], path.hasPrefix("/"),
              let code = values["--language"], let language = CohereAsrConfig.Language(rawValue: code),
              let name = values["--mode"], let mode = CohereAsrConfig.TranscriptMode(rawValue: name)
        else { return nil }

        self.modelDirectory = URL(fileURLWithPath: path, isDirectory: true)
        self.language = language
        self.mode = mode
    }
}

@MainActor
enum HearSession {
    typealias Recognize = ([Float]) async throws -> String

    private static let maxBytes = 35 * 16_000 * 2

    private enum InputError: Error {
        case malformedFrame
    }

    static func run(
        arguments: [String],
        input: FileHandle = .standardInput,
        output: FileHandle = .standardOutput,
        load: (HearOptions) async throws -> Recognize
    ) async -> Int32 {
        guard let options = HearOptions(arguments: arguments) else { return 64 }

        let recognize: Recognize
        do {
            recognize = try await load(options)
        } catch {
            return 70
        }

        do {
            try output.write(contentsOf: Data("{\"ready\":true}\n".utf8))
            let encoder = JSONEncoder()
            while let audio = try readFrame(from: input) {
                let response: [String: String]
                do {
                    response = ["text": try await recognize(audio)]
                } catch {
                    response = ["error": "transcription_failed"]
                }
                var line = try encoder.encode(response)
                line.append(0x0a)
                try output.write(contentsOf: line)
            }
            return 0
        } catch is InputError {
            return 65
        } catch {
            return 74
        }
    }

    private static func readFrame(from input: FileHandle) throws -> [Float]? {
        let header = try readExactly(4, from: input)
        guard !header.isEmpty else { return nil }
        guard header.count == 4 else { throw InputError.malformedFrame }
        let length = header.withUnsafeBytes { Int(UInt32(littleEndian: $0.loadUnaligned(as: UInt32.self))) }
        guard length > 0, length <= maxBytes, length.isMultiple(of: 2) else {
            throw InputError.malformedFrame
        }

        let pcm = try readExactly(length, from: input)
        guard pcm.count == length else { throw InputError.malformedFrame }
        return pcm.withUnsafeBytes { bytes in
            stride(from: 0, to: length, by: 2).map { offset in
                let sample = Int16(littleEndian: bytes.loadUnaligned(fromByteOffset: offset, as: Int16.self))
                return Float(sample) / 32_768
            }
        }
    }

    private static func readExactly(_ count: Int, from input: FileHandle) throws -> Data {
        var data = Data()
        while data.count < count,
              let chunk = try input.read(upToCount: count - data.count), !chunk.isEmpty {
            data.append(chunk)
        }
        return data
    }
}
