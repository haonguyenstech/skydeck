// Renders the Skydeck app icon (the "Blossom" orb on a dark squircle).
// Usage: swift scripts/make-icon.swift <out-dir>
// Writes <out-dir>/skydeck-1024.png; package-macos.sh turns it into AppIcon.icns.

import AppKit
import SwiftUI

struct Blossom: View {
    var body: some View {
        ZStack {
            // macOS icon grid: 824 pt body inside a 1024 canvas.
            RoundedRectangle(cornerRadius: 186, style: .continuous)
                .fill(LinearGradient(colors: [Color(red: 0.09, green: 0.11, blue: 0.2),
                                              Color(red: 0.02, green: 0.03, blue: 0.07)],
                                     startPoint: .top, endPoint: .bottom))
                .overlay(
                    RoundedRectangle(cornerRadius: 186, style: .continuous)
                        .strokeBorder(LinearGradient(colors: [.white.opacity(0.22), .white.opacity(0.02)],
                                                     startPoint: .top, endPoint: .bottom), lineWidth: 3)
                )
                .frame(width: 824, height: 824)
                .shadow(color: .black.opacity(0.45), radius: 24, y: 14)

            Canvas { context, size in
                let center = CGPoint(x: size.width / 2, y: size.height / 2)
                let colors: [Color] = [
                    Color(red: 0.25, green: 0.85, blue: 0.95),
                    Color(red: 0.3, green: 0.5, blue: 1),
                    Color(red: 0.62, green: 0.4, blue: 1),
                    Color(red: 1, green: 0.42, blue: 0.75),
                    Color(red: 0.35, green: 0.95, blue: 0.75),
                ]
                func petals(_ ctx: inout GraphicsContext, scale: CGFloat, opacity: Double) {
                    for index in 0..<5 {
                        var petal = ctx
                        petal.translateBy(x: center.x, y: center.y)
                        petal.rotate(by: .radians(Double(index) * 2 * .pi / 5 - .pi / 2 + 0.2))
                        let rect = CGRect(x: -18 * scale, y: -95 * scale, width: 250 * scale, height: 190 * scale)
                        petal.fill(Path(ellipseIn: rect), with: .color(colors[index].opacity(opacity)))
                    }
                }
                context.drawLayer { glow in
                    glow.addFilter(.blur(radius: 70))
                    petals(&glow, scale: 1.15, opacity: 0.85)
                }
                context.drawLayer { crisp in
                    crisp.blendMode = .plusLighter
                    petals(&crisp, scale: 0.95, opacity: 0.6)
                }
                let core: CGFloat = 92
                context.fill(Path(ellipseIn: CGRect(x: center.x - core, y: center.y - core, width: core * 2, height: core * 2)),
                             with: .radialGradient(Gradient(colors: [.white, .white.opacity(0.85), .white.opacity(0)]),
                                                   center: center, startRadius: 0, endRadius: core * 1.25))
            }
            .frame(width: 824, height: 824)
            .clipShape(RoundedRectangle(cornerRadius: 186, style: .continuous))
        }
        .frame(width: 1024, height: 1024)
    }
}

let out = CommandLine.arguments.dropFirst().first ?? "."
MainActor.assumeIsolated {
    let renderer = ImageRenderer(content: Blossom())
    renderer.scale = 1
    renderer.isOpaque = false
    guard let image = renderer.cgImage else { fatalError("render failed") }
    let rep = NSBitmapImageRep(cgImage: image)
    let png = rep.representation(using: .png, properties: [:])!
    let url = URL(fileURLWithPath: out).appendingPathComponent("skydeck-1024.png")
    try! png.write(to: url)
    print(url.path)
}
