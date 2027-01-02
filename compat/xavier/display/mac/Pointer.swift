// SPDX-License-Identifier: MIT
import CoreGraphics

struct GuestPixel: Equatable {
    let x: Int
    let y: Int
}

/// Both drawing and hit testing use this pixel-aligned rectangle in backing coordinates.
enum PreviewGeometry {
    static func imageRect(in backing: CGRect, width: Int, height: Int) -> CGRect {
        guard backing.width > 0, backing.height > 0, width > 0, height > 0 else { return .zero }
        let scale = min(backing.width / CGFloat(width), backing.height / CGFloat(height))
        let w = (CGFloat(width) * scale).rounded(), h = (CGFloat(height) * scale).rounded()
        return CGRect(x: (backing.midX - w / 2).rounded(), y: (backing.midY - h / 2).rounded(),
                      width: w, height: h)
    }

    static func guest(at point: CGPoint, in rect: CGRect, clamping: Bool) -> GuestPixel? {
        guard rect.width > 0, rect.height > 0, point.x.isFinite, point.y.isFinite else { return nil }
        let u = (point.x - rect.minX) / rect.width, v = (rect.maxY - point.y) / rect.height
        if !clamping && (!(0...1).contains(u) || !(0...1).contains(v)) { return nil }
        let x = min(1919, Int(min(1, max(0, u)) * 1920))
        let y = min(1079, Int(min(1, max(0, v)) * 1080))
        return GuestPixel(x: x + 1, y: y + 1)
    }
}

enum GuestButton: Int {
    case left = 0, middle = 1, right = 2
}

enum InputKind { case normal, press, release, motion }

enum PointerEvent {
    case down(GuestButton, GuestPixel)
    case up(GuestButton, GuestPixel)
    case motion(GuestButton?, GuestPixel)
    case wheel(up: Bool, GuestPixel)

    var kind: InputKind {
        switch self {
        case .down: return .press
        case .up: return .release
        case .motion: return .motion
        case .wheel: return .normal
        }
    }
}

/// Tracks the guest's pressed buttons independently of the host's current button mask.
struct GuestPointer {
    private var held: [GuestButton] = []
    private var last: GuestPixel?

    mutating func encode(_ event: PointerEvent) -> [UInt8]? {
        let code: Int, point: GuestPixel
        var suffix = "M"
        switch event {
        case let .down(button, p):
            guard !held.contains(button) else { return nil }
            held.append(button)
            (code, point) = (button.rawValue, p)
        case let .up(button, p):
            guard let index = held.firstIndex(of: button) else { return nil }
            held.remove(at: index)
            (code, point, suffix) = (button.rawValue, p, "m")
        case let .motion(button, p):
            if let button {
                guard held.contains(button) else { return nil }
                code = 32 + button.rawValue
            } else {
                guard held.isEmpty else { return nil }
                code = 35
            }
            point = p
        case let .wheel(up, p):
            (code, point) = (up ? 64 : 65, p)
        }
        last = point
        return Array("\u{1b}[<\(code);\(point.x);\(point.y)\(suffix)".utf8)
    }

    mutating func releaseAll() -> [[UInt8]] {
        guard let last else { return [] }
        return held.reversed().compactMap { encode(.up($0, last)) }
    }
}

struct WheelSteps {
    private var remainder = 0.0

    mutating func take(delta: Double, precise: Bool) -> Int {
        guard delta.isFinite, delta != 0 else { return 0 }
        if !precise { return (delta < 0 ? -1 : 1) * Int(min(12, max(1, abs(delta).rounded()))) }
        if (remainder < 0) != (delta < 0) { remainder = 0 }
        let lines = remainder + delta / 16
        let whole = lines.rounded(.towardZero)
        remainder = lines - whole
        return Int(max(-12, min(12, whole)))
    }
}
