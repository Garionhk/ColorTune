// Draws the app icon: swift icon.swift <output.png>
import AppKit
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 1024, pixelsHigh: 1024,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let orange = NSColor(red: 1, green: 0x6A / 255.0, blue: 0, alpha: 1)
NSColor(red: 10 / 255.0, green: 10 / 255.0, blue: 11 / 255.0, alpha: 1).setFill()
NSBezierPath(roundedRect: NSRect(x: 100, y: 100, width: 824, height: 824), xRadius: 185, yRadius: 185).fill()
// Before and after: an outlined half and a filled half.
let center = NSPoint(x: 512, y: 512)
orange.setFill()
orange.setStroke()
let half = NSBezierPath()
half.appendArc(withCenter: center, radius: 250, startAngle: -90, endAngle: 90)
half.close()
half.fill()
let ring = NSBezierPath(ovalIn: NSRect(x: 277, y: 277, width: 470, height: 470))
ring.lineWidth = 30
ring.stroke()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
