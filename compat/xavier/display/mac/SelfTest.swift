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
        try testPointer()
        try testLaunchAvailability()
        try testRelay(frame: first)
    }

    private static func testPointer() throws {
        for scale: CGFloat in [1, 2] {
            let bounds = CGRect(x: 0, y: 0, width: 800 * scale, height: 600 * scale)
            for (w, h) in [(640, 360), (960, 540), (1920, 1080)] {
                let r = PreviewGeometry.imageRect(in: bounds, width: w, height: h)
                try check(r == CGRect(x: 0, y: 75 * scale, width: 800 * scale, height: 450 * scale), "letterbox fit")
                func at(_ x: CGFloat, _ y: CGFloat, clamp: Bool = false) -> GuestPixel? {
                    PreviewGeometry.guest(at: CGPoint(x: x * scale, y: y * scale), in: r, clamping: clamp)
                }
                try check(at(0, 525) == GuestPixel(x: 1, y: 1), "top-left guest pixel")
                try check(at(400, 300) == GuestPixel(x: 961, y: 541), "center at either backing scale")
                try check(at(800, 75) == GuestPixel(x: 1920, y: 1080), "bottom-right guest pixel")
                try check(at(50, 74) == nil && at(800.5, 100) == nil, "reject margins")
                try check(at(-5, -10, clamp: true) == GuestPixel(x: 1, y: 1080), "clamped drag")
            }
        }
        let wide = PreviewGeometry.imageRect(in: CGRect(x: 10, y: 4, width: 2001, height: 900), width: 960, height: 540)
        try check(wide == CGRect(x: 211, y: 4, width: 1600, height: 900), "pixel-aligned pillarbox with offset")

        var pointer = GuestPointer()
        let a = GuestPixel(x: 1, y: 1), b = GuestPixel(x: 1680, y: 715)
        func packet(_ event: PointerEvent) -> String? { pointer.encode(event).map { String(decoding: $0, as: UTF8.self) } }
        try check(packet(.motion(nil, a)) == "\u{1b}[<35;1;1M", "hover")
        for button in [GuestButton.left, .middle, .right] {
            try check(packet(.motion(button, a)) == nil && packet(.up(button, a)) == nil, "ignore unowned drag/release")
            try check(packet(.down(button, a)) == "\u{1b}[<\(button.rawValue);1;1M", "press")
            try check(packet(.down(button, a)) == nil && packet(.motion(nil, b)) == nil, "no duplicate down or hover during drag")
            try check(packet(.motion(button, b)) == "\u{1b}[<\(32 + button.rawValue);1680;715M", "drag")
            try check(packet(.up(button, b)) == "\u{1b}[<\(button.rawValue);1680;715m", "release")
        }
        try check(packet(.wheel(up: true, a)) == "\u{1b}[<64;1;1M" && packet(.wheel(up: false, a)) == "\u{1b}[<65;1;1M", "scroll")
        _ = packet(.down(.left, a))
        _ = packet(.down(.right, b))
        let releases = pointer.releaseAll().map { String(decoding: $0, as: UTF8.self) }
        try check(releases == ["\u{1b}[<2;1680;715m", "\u{1b}[<0;1680;715m"] && pointer.releaseAll().isEmpty, "cancel every held button once")
        var sample = RelayState()
        sample.pointerSupported = true
        sample.frameCount = 1
        sample.lastFrameTime = 100
        try check(!sample.acceptsInput(at: 101, pointer: true), "fresh pointer needs READY")
        sample.ready = true
        try check(sample.acceptsInput(at: 102.99, pointer: true) && !sample.acceptsInput(at: 103, pointer: true), "stale-frame cut-off")
        var wheel = WheelSteps()
        try check(wheel.take(delta: 6, precise: true) == 0 && wheel.take(delta: 10, precise: true) == 1, "trackpad accumulation")
        try check(wheel.take(delta: -2, precise: false) == -2, "discrete wheel ticks")
    }

    private static func testLaunchAvailability() throws {
        var sample = RelayState()
        sample.lastFrameTime = 40
        sample.frameCount = 1
        sample.ready = true
        try check(!sample.offersTide && !sample.canLaunch(.tide, at: 40), "older relays hide Tide")
        try check(sample.canLaunch(.showcase, at: 40), "existing GPU demo still available")
        sample.tideSupported = true
        try check(!sample.offersTide && !sample.canLaunch(.tide, at: 40), "Tide requires pointer support")
        sample.pointerSupported = true
        try check(sample.offersTide && sample.canLaunch(.tide, at: 42.9), "fresh advertised Tide")
        try check(!sample.canLaunch(.tide, at: 43), "Tide requires fresh video")
        sample.ready = false
        try check(!sample.canLaunch(.tide, at: 40), "Tide requires READY")
        sample.ready = true
        sample.shellUntouched = false
        try check(!sample.canLaunch(.tide, at: 40) && !sample.canLaunch(.showcase, at: 40), "both launchers require untouched input")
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
        let corner = GuestPixel(x: 1, y: 1)
        try check(!ready.sendPointer(.down(.left, corner)), "legacy relay ignores pointer input")
        try check(!live.offersTide && !ready.launch(.tide), "older relay receives no Tide command")
        ready.send([0x41])
        try check(!ready.launch(.showcase), "typed input disables the existing demo")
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
        printf 'READY\\nPOINTER\\n' >&2
        while [ ! -f begin-frame ]; do sleep 0.02; done
        cat frame
        while [ ! -f end-video ]; do sleep 0.02; done
        exec 1>&-
        cat >pointer-bytes
        """)
        let interactive = try Relay(executable: script)
        defer { interactive.stop() }
        _ = try wait(interactive) { $0.ready && $0.pointerSupported }
        try check(!interactive.sendPointer(.down(.right, corner)), "capability before video")
        try Data().write(to: dir.appendingPathComponent("begin-frame"))
        _ = try wait(interactive) { $0.frameCount > 0 }
        // Exceed pipe capacity while the fixture is deliberately not reading.
        // Edges, earlier keyboard data and the stop chord must arrive in order.
        let bulk = [UInt8](repeating: 65, count: 512)
        for _ in 0..<320 { interactive.send(bulk) }
        try check(interactive.sendPointer(.motion(nil, corner)), "admit hover")
        try check(interactive.sendPointer(.down(.right, corner)), "admit press")
        let far = GuestPixel(x: 1920, y: 1080)
        try check(interactive.sendPointer(.down(.middle, far)), "admit second press")
        try Data().write(to: dir.appendingPathComponent("end-video"))
        _ = try wait(interactive) { $0.videoEnded }
        try check(!interactive.sendPointer(.motion(.right, far)), "no new motion after video ends")
        try check(interactive.sendPointer(.up(.middle, far)), "allow paired release after video ends")
        interactive.stop()  // Also releases right before the stop chord.
        let done = try wait(interactive) { $0.exited != nil }
        try check(done.exited == 0 && done.error == nil, "pointer relay ended normally")
        let actual = try Data(contentsOf: dir.appendingPathComponent("pointer-bytes"))
        let suffix = "\u{1b}[<35;1;1M\u{1b}[<2;1;1M\u{1b}[<1;1920;1080M\u{1b}[<1;1920;1080m\u{1b}[<2;1920;1080m"
        let expected = Data(repeating: 65, count: 320 * 512) + Data(suffix.utf8) + Data([0x1d, 0x78])
        try check(actual == expected, "ordered delivery under backpressure, stale release and stop cleanup")

        try install("""
        printf 'POINTER\\nTI' >&2
        printf 'DE\\nREADY\\n' >&2
        cat frame
        cat >launch-bytes
        """)
        func exerciseLauncher(_ expected: String, action: (Relay) throws -> Void) throws {
            let station = try Relay(executable: script)
            defer { station.stop() }
            let live = try wait(station) { $0.ready && $0.frameCount > 0 }
            try check(live.offersTide && live.canLaunch(.tide, at: ProcessInfo.processInfo.systemUptime), "parse advertised Tide and pointer capabilities")
            try action(station)
            try check(!station.launch(.showcase) && !station.launch(.tide), "used shell rejects both launchers")
            station.stop()
            let end = try wait(station) { $0.exited != nil }
            try check(end.exited == 0 && end.error == nil, "launcher fixture cleanup")
            let bytes = try Data(contentsOf: dir.appendingPathComponent("launch-bytes"))
            try check(bytes == Data(expected.utf8) + Data([0x1d, 0x78]), "exact accepted input and Return")
        }
        try exerciseLauncher("\u{1b}[<35;1;1Msh /run/board/play-tide\r") { station in
            try check(station.sendPointer(.motion(nil, corner)), "hover admitted before launch")
            try check(station.launch(.tide), "launch Tide after hover")
        }
        try exerciseLauncher("/opt/sway/showcase --cuda\r") { station in
            try check(station.launch(.showcase), "launch existing GPU demo")
        }
        try exerciseLauncher("z") { station in
            try check(station.send([0x7a]), "manual keyboard input before launch")
        }
        try exerciseLauncher("\u{1b}[<0;1;1M\u{1b}[<0;1;1m") { station in
            try check(station.sendPointer(.down(.left, corner)), "manual click before launch")
        }

        try install("""
        printf 'ERROR Video unavailable' >&2
        exit 6
        """)
        let failure = try Relay(executable: script)
        let failed = try wait(failure) { $0.exited != nil }
        try check(failed.exited == 6 && failed.error == "Video unavailable", "failure status and unterminated stderr line")
    }
}
