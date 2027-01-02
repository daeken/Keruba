// SPDX-License-Identifier: MIT
import AppKit

enum KeyAction: Equatable {
    case bytes([UInt8])
    case stop
    case consumed
    case unhandled
}

enum StationDemo: String {
    case showcase = "/opt/sway/showcase --cuda"
    case tide = "sh /run/board/play-tide"

    var command: [UInt8] { Array((rawValue + "\r").utf8) }
}

struct Keyboard {
    static let leader: UInt8 = 0x1d
    static let terminal: [UInt8] = [leader, 13]
    static let fullscreen: [UInt8] = [leader, 102]
    var expectingChord = false

    static func arrow(_ code: UInt16) -> [UInt8]? {
        let suffix: UInt8
        switch code {
        case 123: suffix = 68
        case 124: suffix = 67
        case 125: suffix = 66
        case 126: suffix = 65
        default: return nil
        }
        return [27, 91, suffix]
    }

    mutating func translate(code: UInt16, characters: String, plain: String,
                            flags: NSEvent.ModifierFlags) -> KeyAction {
        let mods = flags.intersection([.control, .command, .option, .shift])
        let wasChord = expectingChord
        expectingChord = false
        if mods == .command {
            if code == 36 || code == 76 { return .bytes(Self.terminal) }
            if let arrow = Self.arrow(code) { return .bytes([Self.leader] + arrow) }
            if plain.lowercased() == "f" { return .bytes(Self.fullscreen) }
            return .unhandled
        }
        if mods.contains(.command) || mods.contains(.option) { return .unhandled }
        if mods == .control && (plain == "]" || characters.utf8.elementsEqual([Self.leader])) {
            expectingChord = true
            return .consumed
        }
        if wasChord {
            if code == 53 { return .consumed }
            if let arrow = Self.arrow(code) { return .bytes([Self.leader] + arrow) }
            if code == 36 || code == 76 { return .bytes(Self.terminal) }
            if characters == "x" { return .stop }
            if characters.count == 1, "ijklr pfqhv".contains(characters), let key = characters.utf8.first {
                return .bytes([Self.leader, key])
            }
            return .consumed
        }
        if let arrow = Self.arrow(code) { return .bytes(arrow) }
        switch code {
        case 36, 76: return .bytes([13])
        case 48: return .bytes([9])
        case 51: return .bytes([127])
        case 53: return .bytes([27])
        default: break
        }
        if mods.contains(.control), let c = plain.uppercased().utf8.first, plain.utf8.count == 1 {
            if c == 32 { return .bytes([0]) }
            if (64...95).contains(c) { return .bytes([c & 31]) }
        }
        let bytes = Array(characters.utf8)
        guard !bytes.isEmpty, bytes.count <= 512, bytes.allSatisfy({ $0 < 128 }) else { return .unhandled }
        return .bytes(bytes)
    }
}
