// SPDX-License-Identifier: MIT
import CoreGraphics
import Darwin
import Foundation

/// Two pipe readers publish to a single slot. The UI samples it at display cadence.
struct RelayState {
    var ready = false
    var status = "Starting relay…"
    var error: String?
    var latestFrame: CGImage?
    var frameCount = 0
    var lastFrameTime: TimeInterval = 0
    var stopRequested = false
    var videoEnded = false
    var exited: Int32?
    var signalled = false
}

final class Relay {
    private let process = Process()
    private let input = Pipe()
    private let lock = NSLock()
    private var state = RelayState()
    private var inputClosed = false  // Input and stop are owned by the UI thread.

    init(executable: URL, half: Bool = false) throws {
        let output = Pipe(), errors = Pipe()
        let decoder = try Y4MDecoder()
        let fd = input.fileHandleForWriting.fileDescriptor
        guard fcntl(fd, F_SETNOSIGPIPE, 1) != -1, fcntl(fd, F_SETFL, O_NONBLOCK) != -1 else {
            throw DisplayError("Cannot configure relay input.")
        }
        process.executableURL = executable
        process.arguments = half ? ["--half"] : []
        process.standardInput = input
        process.standardOutput = output
        process.standardError = errors
        try process.run()

        let group = DispatchGroup()
        let queue = DispatchQueue.global(qos: .userInitiated)
        queue.async(group: group) { [self] in
            var valid = true
            readPipe(output.fileHandleForReading) { data in
                guard valid else { return }
                do {
                    try decoder.feed(data) { image in
                        update {
                            $0.latestFrame = image
                            $0.lastFrameTime = ProcessInfo.processInfo.systemUptime
                            $0.frameCount += 1
                        }
                    }
                } catch {
                    recordError(error)
                    valid = false
                }
            }
            if valid && !lock.withLock({ state.stopRequested }) {
                do { try decoder.finish() } catch { recordError(error) }
            }
            update { $0.videoEnded = true }
        }
        queue.async(group: group) { [self] in
            var line = Data(), oversized = false
            readPipe(errors.fileHandleForReading) { data in
                for byte in data {
                    if byte == 10 {
                        if !oversized { consumeMessage(line) }
                        line.removeAll(keepingCapacity: true)
                        oversized = false
                    } else if line.count < 512 {
                        line.append(byte)
                    } else {
                        oversized = true
                    }
                }
            }
            if !line.isEmpty && !oversized { consumeMessage(line) }
        }
        queue.async(group: group) { [self] in process.waitUntilExit() }
        group.notify(queue: queue) { [self] in
            update {
                $0.exited = process.terminationStatus
                $0.signalled = process.terminationReason == .uncaughtSignal
                $0.ready = false
            }
        }
    }

    private func readPipe(_ file: FileHandle, consume: (Data) -> Void) {
        defer { try? file.close() }
        let fd = file.fileDescriptor
        var bytes = [UInt8](repeating: 0, count: 65536)
        while true {
            var request = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
            let result = poll(&request, 1, 250)
            if result == 0 {
                // A departed child can leave its pipe inherited by another process.
                if !process.isRunning { return }
                continue
            }
            if result < 0 {
                if errno == EINTR { continue }
                recordError(DisplayError("Cannot poll the relay stream."))
                return
            }
            let n = bytes.withUnsafeMutableBytes { Darwin.read(fd, $0.baseAddress, $0.count) }
            if n == 0 { return }
            if n < 0 {
                if errno == EINTR || errno == EAGAIN { continue }
                recordError(DisplayError("Cannot read the relay stream."))
                return
            }
            autoreleasepool { consume(Data(bytes.prefix(n))) }
        }
    }

    private func consumeMessage(_ bytes: Data) {
        let line = String(decoding: bytes, as: UTF8.self).trimmingCharacters(in: .controlCharacters)
        if line == "READY" {
            update { $0.ready = true }
        } else if line.hasPrefix("STATUS ") {
            update { $0.status = String(line.dropFirst(7)) }
        } else if line.hasPrefix("ERROR ") {
            update { if $0.error == nil { $0.error = String(line.dropFirst(6)) } }
        }
    }

    private func update(_ change: (inout RelayState) -> Void) {
        lock.lock()
        defer { lock.unlock() }
        change(&state)
    }

    private func recordError(_ error: Error) {
        update { if $0.error == nil { $0.error = error.localizedDescription } }
    }

    func takeState() -> RelayState {
        lock.lock()
        defer { lock.unlock() }
        let copy = state
        state.latestFrame = nil
        return copy
    }

    func send(_ bytes: [UInt8]) {
        guard !inputClosed, !bytes.isEmpty, bytes.count <= 512, process.isRunning else { return }
        let eligible = lock.withLock {
            state.ready && state.frameCount > 0 && state.error == nil && !state.videoEnded &&
                ProcessInfo.processInfo.systemUptime - state.lastFrameTime < 3
        }
        if eligible && !write(bytes) { recordError(DisplayError("The relay stopped accepting keyboard input.")) }
    }

    private func write(_ bytes: [UInt8]) -> Bool {
        bytes.withUnsafeBytes { buffer in
            var sent: Int
            repeat {
                sent = Darwin.write(input.fileHandleForWriting.fileDescriptor, buffer.baseAddress, buffer.count)
            } while sent == -1 && errno == EINTR
            return sent == buffer.count
        }
    }

    func stop() {
        guard !inputClosed else { return }
        inputClosed = true
        let ready = lock.withLock {
            state.stopRequested = true
            return state.ready
        }
        DispatchQueue.global(qos: .userInitiated).async { [self] in
            defer { try? input.fileHandleForWriting.close() }
            guard ready, process.isRunning else { return }
            let chord: [UInt8] = [0x1d, 0x78]
            if !write(chord) && (errno == EAGAIN || errno == EWOULDBLOCK) {
                // Input writes fit PIPE_BUF, so an EAGAIN leaves the entire chord unsent.
                var request = pollfd(fd: input.fileHandleForWriting.fileDescriptor, events: Int16(POLLOUT), revents: 0)
                if poll(&request, 1, 2_000) > 0 { _ = write(chord) }
            }
        }
        // Give the relay and the board time to restore the default boot path.
        DispatchQueue.main.asyncAfter(deadline: .now() + 150) { [weak self] in
            guard let self, self.process.isRunning else { return }
            self.recordError(DisplayError("Relay cleanup timed out."))
            self.process.terminate()
        }
    }
}
