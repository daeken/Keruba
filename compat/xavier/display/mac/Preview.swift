// SPDX-License-Identifier: MIT
import AppKit

final class Preview: NSView {
    var frameImage: CGImage? { didSet { needsDisplay = true } }
    var caption: String? { didSet { if caption != oldValue { needsDisplay = true } } }
    var emptyText = "Display offline" { didSet { if emptyText != oldValue { needsDisplay = true } } }
    var keyboardEnabled = false { didSet { if !keyboardEnabled { keyboard.expectingChord = false } } }
    var perform: ((KeyAction) -> Void)?
    private var keyboard = Keyboard()

    override var acceptsFirstResponder: Bool { true }
    override var isOpaque: Bool { true }

    override func mouseDown(with event: NSEvent) { window?.makeFirstResponder(self) }
    override func resignFirstResponder() -> Bool {
        keyboard.expectingChord = false
        return super.resignFirstResponder()
    }
    override func keyDown(with event: NSEvent) { _ = handle(event) }
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if window?.firstResponder === self, event.modifierFlags.contains(.command), handle(event) { return true }
        return super.performKeyEquivalent(with: event)
    }

    private func handle(_ event: NSEvent) -> Bool {
        guard keyboardEnabled else { return false }
        let action = keyboard.translate(code: event.keyCode, characters: event.characters ?? "",
            plain: event.charactersIgnoringModifiers ?? "", flags: event.modifierFlags)
        guard action != .unhandled else { return false }
        perform?(action)
        return true
    }

    override func draw(_ dirtyRect: NSRect) {
        NSColor(srgbRed: 0.042, green: 0.049, blue: 0.052, alpha: 1).setFill()
        bounds.fill()
        if let image = frameImage, let context = NSGraphicsContext.current?.cgContext {
            let backing = convertToBacking(bounds)
            let scale = min(backing.width / CGFloat(image.width), backing.height / CGFloat(image.height))
            let w = (CGFloat(image.width) * scale).rounded(), h = (CGFloat(image.height) * scale).rounded()
            let destination = CGRect(x: (backing.midX - w / 2).rounded(), y: (backing.midY - h / 2).rounded(),
                                     width: w, height: h)
            context.interpolationQuality = scale >= 1 ? .none : .high
            context.draw(image, in: convertFromBacking(destination))
            if let caption {
                let text = NSAttributedString(string: caption, attributes: [
                    .font: NSFont.systemFont(ofSize: 11, weight: .medium), .foregroundColor: NSColor.white
                ])
                let size = text.size()
                let badge = CGRect(x: bounds.maxX - size.width - 30, y: bounds.maxY - size.height - 22,
                                   width: size.width + 18, height: size.height + 10)
                NSColor.black.withAlphaComponent(0.70).setFill()
                NSBezierPath(roundedRect: badge, xRadius: 5, yRadius: 5).fill()
                text.draw(at: CGPoint(x: badge.minX + 9, y: badge.minY + 5))
            }
        } else {
            let text = NSAttributedString(string: emptyText, attributes: [
                .font: NSFont.systemFont(ofSize: 13, weight: .medium),
                .foregroundColor: NSColor(white: 0.63, alpha: 1)
            ])
            let icon = NSImage(systemSymbolName: "display", accessibilityDescription: nil)?
                .withSymbolConfiguration(.init(pointSize: 25, weight: .light)
                    .applying(.init(paletteColors: [NSColor(srgbRed: 0.36, green: 0.79, blue: 0.73, alpha: 1)])))
            if let icon {
                icon.draw(in: CGRect(x: bounds.midX - icon.size.width / 2, y: bounds.midY + 1,
                                     width: icon.size.width, height: icon.size.height),
                          from: .zero, operation: .sourceOver, fraction: 0.85)
            }
            text.draw(at: CGPoint(x: bounds.midX - text.size().width / 2, y: bounds.midY - text.size().height - 8))
        }
    }
}
