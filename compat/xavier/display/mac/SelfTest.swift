// SPDX-License-Identifier: MIT
import CoreGraphics
import Foundation

enum SelfTest {
    private static func check(_ value: @autoclosure () -> Bool, _ message: String) throws {
        if !value() { throw DisplayError("Self-test failed: " + message) }
    }

    static func run() throws {
        let width = 640, height = 360, pixels = width * height
        func header(_ w: Int, _ h: Int) -> Data {
            Data("YUV4MPEG2 W\(w) H\(h) F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n".utf8)
        }
        var payload = Data(repeating: 16, count: pixels / 2)
        payload.append(Data(repeating: 235, count: pixels / 4))
        payload.append(Data(repeating: 63, count: pixels / 4)) // BT.709 red
        for value: UInt8 in [102, 240] {
            payload.append(Data(repeating: 128, count: 3 * pixels / 16))
            payload.append(Data(repeating: value, count: pixels / 16))
        }
        let first = header(width, height) + payload
        let stream = first + Data("FRAME\n".utf8) + payload
        let decoder = try Y4MDecoder()
        var frames = [CGImage]()
        var start = 0
        let sizes = [1, 11, 32768, 63, 64913]
        var i = 0
        while start < stream.count {
            let end = min(start + sizes[i % sizes.count], stream.count)
            try decoder.feed(stream[start..<end]) { frames.append($0) }
            start = end
            i += 1
        }
        try decoder.finish()
        try check(frames.count == 2, "fragmented headers and consecutive frames")
        let source = frames[0]
        try check(source.width == width && source.height == height, "decoded dimensions")
        var rgba = [UInt8](repeating: 0, count: pixels * 4)
        let rendered = rgba.withUnsafeMutableBytes { bytes -> Bool in
            guard let ctx = CGContext(data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                    bytesPerRow: width * 4, space: source.colorSpace!,
                    bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue)
            else { return false }
            ctx.draw(source, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        try check(rendered, "offline Quartz rendering")
        func rgb(_ y: Int) -> [UInt8] { Array(rgba[(y * width * 4)..<(y * width * 4 + 3)]) }
        try check(rgb(8).allSatisfy { $0 <= 1 }, "limited-range black")
        try check(rgb(210).allSatisfy { $0 >= 254 }, "limited-range white")
        let red = rgb(340)
        try check(red[0] >= 252 && red[1] <= 2 && red[2] <= 2, "BT.709 chroma and channel order")

        for (w, h) in [(960, 540), (1920, 1080)] {
            let d = try Y4MDecoder()
            var image: CGImage?
            try d.feed(header(w, h) + Data(repeating: 128, count: w * h * 3 / 2)) { image = $0 }
            try check(image?.width == w && image?.height == h, "supported \(w) × \(h)")
        }
        for broken in [header(99999, 4), Data(repeating: 65, count: 513), header(width, height) + Data([0])] {
            let d = try Y4MDecoder()
            var rejected = false
            do { try d.feed(broken) { _ in }; try d.finish() } catch { rejected = true }
            try check(rejected, "reject malformed or truncated stream")
        }
        var keys = Keyboard()
        try check(keys.translate(code: 0, characters: "a", plain: "a", flags: []) == .bytes([97]), "ASCII")
        try check(keys.translate(code: 126, characters: "", plain: "", flags: []) == .bytes([27,91,65]), "ANSI arrow")
        try check(keys.translate(code: 123, characters: "", plain: "", flags: .command) == .bytes([29,27,91,68]), "focus")
        try check(keys.translate(code: 36, characters: "\r", plain: "\r", flags: .command) == .bytes([29,13]), "terminal")
        try check(keys.translate(code: 3, characters: "f", plain: "f", flags: .command) == .bytes([29,102]), "fullscreen")
        try check(keys.translate(code: 30, characters: "\u{1d}", plain: "]", flags: .control) == .consumed, "leader")
        try check(keys.translate(code: 34, characters: "i", plain: "i", flags: []) == .bytes([29,105]), "pointer")
        try check(keys.translate(code: 12, characters: "q", plain: "q", flags: .command) == .unhandled, "macOS shortcut")
        try testRelay(frame: first)
    }

    private static func testRelay(frame: Data) throws {
        let files = FileManager.default
        let dir = files.temporaryDirectory.appendingPathComponent("keruba-display-test-" + UUID().uuidString)
        try files.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? files.removeItem(at: dir) }
        try frame.write(to: dir.appendingPathComponent("frame"))
        let script = dir.appendingPathComponent("fixture")
        func install(_ body: String) throws {
            let lines = "#!/bin/sh\nset -eu\ncd \"$(dirname \"$0\")\"\n" + body
            try Data(lines.utf8).write(to: script)
            try files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: script.path)
        }
        func wait(_ relay: Relay, until: (RelayState) -> Bool) throws -> RelayState {
            let deadline = ProcessInfo.processInfo.systemUptime + 8
            repeat {
                let state = relay.takeState()
                if until(state) { return state }
                Thread.sleep(forTimeInterval: 0.01)
            } while ProcessInfo.processInfo.systemUptime < deadline
            throw DisplayError("Self-test timed out waiting for fixture relay.")
        }
        try install("""
        while [ ! -f gate ]; do sleep 0.02; done
        cat frame
        printf 'STATUS Test started\\nREADY\\n' >&2
        received=$(od -An -tx1 | tr -d '[:space:]')
        [ "$received" = "411d78" ]
        """)
        let ready = try Relay(executable: script)
        defer { ready.stop() }
        ready.send([0x5a]) // Before READY, discarded.
        try Data().write(to: dir.appendingPathComponent("gate"))
        let live = try wait(ready) { $0.ready && $0.frameCount > 0 }
        try check(live.status == "Test started", "relay stderr status")
        ready.send([0x41])
        ready.stop()
        ready.stop()
        let end = try wait(ready) { $0.exited != nil }
        try check(end.exited == 0 && end.error == nil, "ready-gated input and one stop chord plus EOF")

        try install("""
        received=$(od -An -tx1 | tr -d '[:space:]')
        [ -z "$received" ]
        """)
        let startup = try Relay(executable: script)
        startup.stop()
        let early = try wait(startup) { $0.exited != nil }
        try check(early.exited == 0, "stop during startup sends EOF")

        try install("""
        printf 'ERROR Video unavailable' >&2
        exit 6
        """)
        let failure = try Relay(executable: script)
        let failed = try wait(failure) { $0.exited != nil }
        try check(failed.exited == 6 && failed.error == "Video unavailable", "failure status and unterminated stderr line")
    }
}
