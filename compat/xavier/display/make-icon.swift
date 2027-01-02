// SPDX-License-Identifier: MIT
// Create the app's vector monitor and K at each native Finder size.
import AppKit

func render(size: Int, at url: URL) throws {
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    let graphics = NSGraphicsContext(bitmapImageRep: bitmap)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = graphics
    let c = graphics.cgContext
    c.scaleBy(x: CGFloat(size) / 1024, y: CGFloat(size) / 1024)
    let tile = NSBezierPath(roundedRect: NSRect(x: 102, y: 102, width: 820, height: 820),
                            xRadius: 184, yRadius: 184)
    let ink = NSColor(srgbRed: 0.026, green: 0.065, blue: 0.104, alpha: 1)
    let light = NSColor(srgbRed: 0.125, green: 0.257, blue: 0.298, alpha: 1)
    let teal = NSColor(srgbRed: 0.365, green: 0.954, blue: 0.845, alpha: 1)
    let white = NSColor(srgbRed: 0.918, green: 0.972, blue: 1, alpha: 1)
    c.saveGState()
    c.setShadow(offset: CGSize(width: 0, height: -13), blur: 19,
                color: NSColor.black.withAlphaComponent(0.30).cgColor)
    ink.setFill()
    tile.fill()
    c.restoreGState()
    NSGradient(starting: ink, ending: light)!.draw(in: tile, angle: 78)
    white.withAlphaComponent(0.16).setStroke()
    tile.lineWidth = 6
    tile.stroke()

    let small = size <= 32
    if !small {
        let monitor = NSBezierPath(roundedRect: NSRect(x: 219, y: 322, width: 586, height: 429),
                                   xRadius: 53, yRadius: 53)
        ink.withAlphaComponent(0.46).setFill()
        monitor.fill()
        white.withAlphaComponent(0.91).setStroke()
        monitor.lineWidth = 34
        monitor.stroke()
        c.move(to: CGPoint(x: 418, y: 245))
        c.addLine(to: CGPoint(x: 606, y: 245))
        c.setLineWidth(37)
        c.setLineCap(.round)
        c.strokePath()
    }
    c.translateBy(x: 512, y: small ? 512 : 537)
    let factor = small ? 1.86 : 1
    c.scaleBy(x: factor, y: factor)
    c.setLineWidth(66)
    c.setLineJoin(.round)
    c.setLineCap(.round)
    c.setStrokeColor(teal.cgColor)
    c.move(to: CGPoint(x: -98, y: 105))
    c.addLine(to: CGPoint(x: -98, y: -105))
    c.move(to: CGPoint(x: -84, y: -27))
    c.addLine(to: CGPoint(x: 81, y: 108))
    c.move(to: CGPoint(x: -10, y: 23))
    c.addLine(to: CGPoint(x: 98, y: -105))
    c.strokePath()
    NSGraphicsContext.restoreGraphicsState()
    try bitmap.representation(using: .png, properties: [:])!.write(to: url, options: .withoutOverwriting)
}

let dir = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
for points in [16, 32, 128, 256, 512] {
    for factor in [1, 2] {
        let suffix = factor == 1 ? "" : "@2x"
        let url = dir.appendingPathComponent("icon_\(points)x\(points)\(suffix).png")
        try render(size: points * factor, at: url)
    }
}
