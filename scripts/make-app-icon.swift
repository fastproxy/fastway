import AppKit

let directory = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)

func color(_ red: CGFloat, _ green: CGFloat, _ blue: CGFloat, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: red, green: green, blue: blue, alpha: alpha)
}

func icon(pixels: Int) throws -> Data {
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
                                  bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                                  bytesPerRow: 0, bitsPerPixel: 0)!
    let context = NSGraphicsContext(bitmapImageRep: bitmap)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = context
    let cg = context.cgContext
    cg.scaleBy(x: CGFloat(pixels) / 1024, y: CGFloat(pixels) / 1024)

    let tile = NSBezierPath(roundedRect: NSRect(x: 100, y: 100, width: 824, height: 824), xRadius: 204, yRadius: 204)
    let shadow = NSShadow()
    shadow.shadowColor = color(0.01, 0.04, 0.10, 0.37)
    shadow.shadowBlurRadius = 42
    shadow.shadowOffset = NSSize(width: 0, height: -22)
    NSGraphicsContext.saveGraphicsState()
    shadow.set()
    color(0.04, 0.11, 0.23).setFill()
    tile.fill()
    NSGraphicsContext.restoreGraphicsState()
    NSGradient(starting: color(0.18, 0.31, 0.52), ending: color(0.035, 0.07, 0.16))!.draw(in: tile, angle: 290)
    color(0.59, 0.78, 0.95, 0.35).setStroke()
    tile.lineWidth = 9
    tile.stroke()

    let glow = NSBezierPath(ovalIn: NSRect(x: 252, y: 252, width: 520, height: 520))
    color(0.18, 0.63, 0.70, 0.12).setFill()
    glow.fill()
    color(0.37, 0.85, 0.94, 0.26).setStroke()
    glow.lineWidth = 8
    glow.stroke()

    let mark = NSBezierPath()
    mark.move(to: NSPoint(x: 574, y: 731))
    mark.line(to: NSPoint(x: 335, y: 477))
    mark.line(to: NSPoint(x: 495, y: 477))
    mark.line(to: NSPoint(x: 453, y: 294))
    mark.line(to: NSPoint(x: 693, y: 551))
    mark.line(to: NSPoint(x: 534, y: 551))
    mark.close()
    NSGradient(starting: color(0.83, 0.99, 1.00), ending: color(0.29, 0.82, 0.86))!.draw(in: mark, angle: 280)

    context.flushGraphics()
    NSGraphicsContext.restoreGraphicsState()
    return bitmap.representation(using: .png, properties: [:])!
}

for points in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let suffix = scale == 2 ? "@2x" : ""
        let destination = directory.appendingPathComponent("icon_\(points)x\(points)\(suffix).png")
        try icon(pixels: points * scale).write(to: destination)
    }
}
