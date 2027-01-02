// SPDX-License-Identifier: MIT
import AppKit

final class Preview: NSView {
    var frameImage: CGImage? { didSet { needsDisplay = true } }
    var caption: String? { didSet { if caption != oldValue { needsDisplay = true } } }
    var emptyText = "Display offline" { didSet { if emptyText != oldValue { needsDisplay = true } } }
    var keyboardEnabled = false { didSet { if !keyboardEnabled { keyboard.expectingChord = false } } }
    var perform: ((KeyAction) -> Void)?
    private var keyboard = Keyboard()
    var pointerEnabled = false { didSet { if oldValue && !pointerEnabled { cancelPointer() } } }
    var performPointer: ((PointerEvent) -> Void)?
    var releaseButtons: (() -> Void)?
    private var pointerArea: NSTrackingArea?
    private var pendingMotion: PointerEvent?
    private var wheel = WheelSteps()

    private var imageRect: CGRect {
        guard let image = frameImage else { return .zero }
        return PreviewGeometry.imageRect(in: convertToBacking(bounds), width: image.width, height: image.height)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let pointerArea { removeTrackingArea(pointerArea) }
        let area = NSTrackingArea(rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
                                  owner: self, userInfo: nil)
        addTrackingArea(area)
        pointerArea = area
    }

    private func pixel(_ event: NSEvent, clamp: Bool = false) -> GuestPixel? {
        guard pointerEnabled, window?.isKeyWindow == true, window?.attachedSheet == nil else { return nil }
        let backing = convertToBacking(convert(event.locationInWindow, from: nil))
        return PreviewGeometry.guest(at: backing, in: imageRect, clamping: clamp)
    }

    func cancelPointer() {
        pendingMotion = nil
        wheel = WheelSteps()
        releaseButtons?()
    }

    func flushPointerMotion() {
        if let pendingMotion { performPointer?(pendingMotion) }
        pendingMotion = nil
    }

    private func press(_ event: NSEvent, _ button: GuestButton) {
        window?.makeFirstResponder(self)
        guard let p = pixel(event) else { return }
        pendingMotion = nil
        performPointer?(.down(button, p))
    }

    private func release(_ event: NSEvent, _ button: GuestButton) {
        guard let p = pixel(event, clamp: true) else { return }
        // A release carries the final coordinates, including when outside the image.
        flushPointerMotion()
        performPointer?(.up(button, p))
    }

    private func move(_ event: NSEvent, _ button: GuestButton? = nil) {
        pendingMotion = pixel(event, clamp: button != nil).map { .motion(button, $0) }
    }

    override func mouseMoved(with event: NSEvent) { move(event) }
    override func mouseExited(with event: NSEvent) {
        if case .motion(nil, _) = pendingMotion { pendingMotion = nil }
    }
    override func mouseDragged(with event: NSEvent) { move(event, .left) }
    override func rightMouseDragged(with event: NSEvent) { move(event, .right) }
    override func otherMouseDragged(with event: NSEvent) {
        if event.buttonNumber == 2 { move(event, .middle) } else { super.otherMouseDragged(with: event) }
    }
    override func mouseUp(with event: NSEvent) { release(event, .left) }
    override func rightMouseDown(with event: NSEvent) {
        if pointerEnabled { press(event, .right) } else { super.rightMouseDown(with: event) }
    }
    override func rightMouseUp(with event: NSEvent) { release(event, .right) }
    override func otherMouseDown(with event: NSEvent) {
        if pointerEnabled && event.buttonNumber == 2 { press(event, .middle) } else { super.otherMouseDown(with: event) }
    }
    override func otherMouseUp(with event: NSEvent) {
        if event.buttonNumber == 2 { release(event, .middle) } else { super.otherMouseUp(with: event) }
    }
    override func scrollWheel(with event: NSEvent) {
        guard let p = pixel(event) else { super.scrollWheel(with: event); return }
        if event.phase.contains(.began) { wheel = WheelSteps() }
        let count = wheel.take(delta: event.scrollingDeltaY, precise: event.hasPreciseScrollingDeltas)
        if count != 0 { pendingMotion = nil }
        for _ in 0..<abs(count) { performPointer?(.wheel(up: count > 0, p)) }
    }

    override var acceptsFirstResponder: Bool { true }
    override var isOpaque: Bool { true }

    override func mouseDown(with event: NSEvent) { press(event, .left) }
    override func resignFirstResponder() -> Bool {
        keyboard.expectingChord = false
        cancelPointer()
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
            let destination = imageRect
            context.interpolationQuality = destination.width >= CGFloat(image.width) ? .none : .high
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
