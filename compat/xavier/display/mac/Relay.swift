// SPDX-License-Identifier: MIT
import CoreGraphics
import Darwin
import Foundation

/// Two pipe readers publish to a single slot. The UI samples it at display cadence.
struct RelayState {
    var ready = false
    var pointerSupported = false
    var tideSupported = false
    var shellUntouched = true
    var offersTide: Bool { tideSupported && pointerSupported }
    var status = "Starting relay…"
    var error: String?
    var latestFrame: CGImage?
    var frameCount = 0
    var lastFrameTime: TimeInterval = 0
    var stopRequested = false
    var videoEnded = false
    var exited: Int32?
    var signalled = false

    func hasFreshVideo(at now: TimeInterval) -> Bool {
        frameCount > 0 && !videoEnded && now - lastFrameTime < 3
    }

    func acceptsInput(at now: TimeInterval, pointer: Bool) -> Bool {
        ready && (!pointer || pointerSupported) && error == nil && !stopRequested && hasFreshVideo(at: now)
    }

    func canLaunch(_ demo: StationDemo, at now: TimeInterval) -> Bool {
        shellUntouched && (demo != .tide || offersTide) && acceptsInput(at: now, pointer: demo == .tide)
    }
}

final class Relay {
    private let process = Process()
    private let input = Pipe()
    private let lock = NSLock()
    private var state = RelayState()
    private var inputClosed = false  // Input and stop are owned by the UI thread.

    private var pointer = GuestPointer()
    private let writer = DispatchQueue(label: "Keruba.Display.Input")
    private let inputSlots = DispatchSemaphore(value: 512)
    private let motionSlot = DispatchSemaphore(value: 1)
    private var writerFailed = false  // Accessed only on writer.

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
        } else if line == "POINTER" {
            update { $0.pointerSupported = true }
        } else if line == "TIDE" {
            update { if !$0.ready { $0.tideSupported = true } }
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

    private func acceptsInput(requirePointer: Bool) -> Bool {
        guard !inputClosed, process.isRunning else { return false }
        return lock.withLock {
            state.acceptsInput(at: ProcessInfo.processInfo.systemUptime, pointer: requirePointer)
        }
    }

    @discardableResult
    func send(_ bytes: [UInt8]) -> Bool {
        guard !bytes.isEmpty, bytes.count <= 512, acceptsInput(requirePointer: false), enqueue(bytes) else { return false }
        update { $0.shellUntouched = false }
        return true
    }

    // All input entry points run on the UI thread. Check again here in case a
    // menu action arrives after a key or click, before the next display refresh.
    @discardableResult
    func launch(_ demo: StationDemo) -> Bool {
        guard !inputClosed, process.isRunning,
              lock.withLock({ state.canLaunch(demo, at: ProcessInfo.processInfo.systemUptime) }) else { return false }
        return send(demo.command)
    }

    @discardableResult
    func sendPointer(_ event: PointerEvent) -> Bool {
        // Only outstanding, previously admitted presses can generate a release.
        // Allow their matching releases even when the image has since gone stale.
        guard !inputClosed, event.kind == .release || acceptsInput(requirePointer: true) else { return false }
        var next = pointer
        guard let bytes = next.encode(event), enqueue(bytes, kind: event.kind) else { return false }
        pointer = next
        if event.kind == .press { update { $0.shellUntouched = false } }
        return true
    }

    func releasePointer() {
        guard !inputClosed else { return }
        for bytes in pointer.releaseAll() { _ = enqueue(bytes, kind: .release) }
    }

    /// Keep event order across keyboard and mouse input. Only motion can be
    /// superseded during a slow read. Each held button has a reserved release.
    private func enqueue(_ bytes: [UInt8], kind: InputKind = .normal) -> Bool {
        let slot = kind == .motion ? motionSlot : inputSlots
        let reservedSlot = kind != .release && slot.wait(timeout: .now()) == .success
        if kind != .release && !reservedSlot {
            if kind == .motion { return false }
            recordError(DisplayError("Relay input queue is full."))
            // Admit the triggering press and its subsequent release. The latched
            // error closes admission for new input until the relay is restarted.
            if kind != .press { return false }
        }
        writer.async { [self] in
            defer { if reservedSlot { slot.signal() } }
            if !writerFailed && !writePacket(bytes) {
                writerFailed = true
                recordError(DisplayError("The relay stopped accepting input."))
                try? input.fileHandleForWriting.close()
            }
        }
        return true
    }

    private func writePacket(_ bytes: [UInt8]) -> Bool {
        let fd = input.fileHandleForWriting.fileDescriptor
        // All packets fit PIPE_BUF. A full pipe accepts the whole packet or none.
        let deadline = ProcessInfo.processInfo.systemUptime + 8
        return bytes.withUnsafeBytes { buffer in
            while process.isRunning {
                let n = Darwin.write(fd, buffer.baseAddress, buffer.count)
                if n == buffer.count { return true }
                if n >= 0 { return false }
                if errno == EINTR { continue }
                guard errno == EAGAIN || errno == EWOULDBLOCK else { return false }
                let seconds = deadline - ProcessInfo.processInfo.systemUptime
                guard seconds > 0 else { return false }
                var request = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
                let result = poll(&request, 1, Int32(ceil(seconds * 1000)))
                if result <= 0 && !(result == -1 && errno == EINTR) { return false }
            }
            return false
        }
    }

    func stop() {
        guard !inputClosed else { return }
        releasePointer()
        inputClosed = true
        let ready = lock.withLock {
            state.stopRequested = true
            return state.ready
        }
        writer.async { [self] in
            guard !writerFailed else { return }
            defer { try? input.fileHandleForWriting.close() }
            if ready && process.isRunning { _ = writePacket([0x1d, 0x78]) }
        }
        // Give the relay and the board time to restore the default boot path.
        DispatchQueue.main.asyncAfter(deadline: .now() + 150) { [weak self] in
            guard let self, self.process.isRunning else { return }
            self.recordError(DisplayError("Relay cleanup timed out."))
            self.process.terminate()
        }
    }
}
