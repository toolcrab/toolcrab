// Renders an SVG to square PNGs with a transparent background, using AppKit's SVG support.
//
//   swift scripts/render-svg.swift <input.svg> <output-dir> <name>=<pixels> ...
//
// Each <name>=<pixels> pair writes <output-dir>/<name>.png at <pixels> x <pixels>.
import AppKit

let args = CommandLine.arguments
guard args.count >= 4 else {
    FileHandle.standardError.write("usage: render-svg.swift <input.svg> <output-dir> <name>=<pixels> ...\n".data(using: .utf8)!)
    exit(2)
}
guard let image = NSImage(contentsOf: URL(fileURLWithPath: args[1])) else {
    FileHandle.standardError.write("cannot read \(args[1]) as an image\n".data(using: .utf8)!)
    exit(1)
}
let outDir = URL(fileURLWithPath: args[2])

for spec in args[3...] {
    let parts = spec.split(separator: "=")
    guard parts.count == 2, let px = Int(parts[1]), px > 0 else {
        FileHandle.standardError.write("bad size spec: \(spec)\n".data(using: .utf8)!)
        exit(2)
    }
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8,
        samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
        bytesPerRow: 0, bitsPerPixel: 0)!
    rep.size = NSSize(width: px, height: px)
    NSGraphicsContext.saveGraphicsState()
    let ctx = NSGraphicsContext(bitmapImageRep: rep)!
    ctx.imageInterpolation = .high
    NSGraphicsContext.current = ctx
    NSColor.clear.set()
    NSRect(x: 0, y: 0, width: px, height: px).fill()
    image.draw(in: NSRect(x: 0, y: 0, width: px, height: px))
    NSGraphicsContext.restoreGraphicsState()
    let png = rep.representation(using: .png, properties: [:])!
    try png.write(to: outDir.appendingPathComponent("\(parts[0]).png"))
}
