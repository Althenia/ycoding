import AppKit

let size = NSSize(width: 640, height: 400)
let image = NSImage(size: size)
image.lockFocusFlipped(true)
NSColor(calibratedWhite: 0.97, alpha: 1).setFill()
NSRect(origin: .zero, size: size).fill()
NSColor(calibratedWhite: 0.85, alpha: 1).setFill()
NSRect(x: 0, y: 0, width: 640, height: 40).fill()
let title: [NSAttributedString.Key: Any] = [.font: NSFont.boldSystemFont(ofSize: 18), .foregroundColor: NSColor.black]
let body: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 16), .foregroundColor: NSColor.black]
("Build Settings" as NSString).draw(at: NSPoint(x: 250, y: 10), withAttributes: title)
("Parallel jobs" as NSString).draw(at: NSPoint(x: 40, y: 150), withAttributes: body)
NSColor.gray.setFill()
NSBezierPath(roundedRect: NSRect(x: 200, y: 157, width: 360, height: 6), xRadius: 3, yRadius: 3).fill()
NSColor.systemBlue.setFill()
NSBezierPath(ovalIn: NSRect(x: 280, y: 150, width: 20, height: 20)).fill()
("4" as NSString).draw(at: NSPoint(x: 580, y: 150), withAttributes: body)
("Optimization level" as NSString).draw(at: NSPoint(x: 40, y: 230), withAttributes: body)
NSColor.white.setFill()
NSRect(x: 200, y: 226, width: 160, height: 28).fill()
("Release" as NSString).draw(at: NSPoint(x: 210, y: 230), withAttributes: body)
NSColor.systemBlue.setFill()
NSBezierPath(roundedRect: NSRect(x: 500, y: 330, width: 100, height: 36), xRadius: 6, yRadius: 6).fill()
("Save" as NSString).draw(at: NSPoint(x: 532, y: 338), withAttributes: [.font: NSFont.systemFont(ofSize: 16), .foregroundColor: NSColor.white])
image.unlockFocus()
guard let tiff = image.tiffRepresentation, let bitmap = NSBitmapImageRep(data: tiff),
      let png = bitmap.representation(using: .png, properties: [:]) else { exit(1) }
try png.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
