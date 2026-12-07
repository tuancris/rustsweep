import AppKit

let width = 580
let height = 260
guard let bitmap = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: width * 2, pixelsHigh: height * 2,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
), let context = NSGraphicsContext(bitmapImageRep: bitmap) else { exit(1) }
bitmap.size = NSSize(width: width, height: height)

NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = context
let scale = NSAffineTransform()
scale.scale(by: 2)
scale.concat()
let bounds = NSRect(x: 0, y: 0, width: width, height: height)
NSColor(srgbRed: 0.96, green: 0.96, blue: 0.97, alpha: 1).setFill()
bounds.fill()

let arrow = NSBezierPath()
arrow.move(to: NSPoint(x: 251, y: 134))
arrow.line(to: NSPoint(x: 329, y: 134))
arrow.move(to: NSPoint(x: 315, y: 148))
arrow.line(to: NSPoint(x: 329, y: 134))
arrow.line(to: NSPoint(x: 315, y: 120))
arrow.lineWidth = 3.5
arrow.lineCapStyle = .round
arrow.lineJoinStyle = .round
NSColor(srgbRed: 0.72, green: 0.29, blue: 0.13, alpha: 1).setStroke()
arrow.stroke()
NSGraphicsContext.restoreGraphicsState()

guard let png = bitmap.representation(using: .png, properties: [:]) else { exit(1) }
try png.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
