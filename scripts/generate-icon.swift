#!/usr/bin/env swift
import AppKit
import CoreGraphics
import Foundation

let size: CGFloat = 1024
let outPath = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "assets/AppIcon-1024.png"

guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
      let ctx = CGContext(
        data: nil,
        width: Int(size),
        height: Int(size),
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: colorSpace,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
      )
else {
    fputs("Failed to create CGContext\n", stderr)
    exit(1)
}

func color(_ hex: UInt32, _ alpha: CGFloat = 1.0) -> CGColor {
    let r = CGFloat((hex >> 16) & 0xFF) / 255.0
    let g = CGFloat((hex >> 8) & 0xFF) / 255.0
    let b = CGFloat(hex & 0xFF) / 255.0
    return CGColor(colorSpace: colorSpace, components: [r, g, b, alpha])!
}

// macOS Big Sur / Sequoia icon canvas grid: 824x824 squircle centered in 1024x1024 (100px margin)
let inset: CGFloat = 100
let tileRect = CGRect(x: inset, y: inset, width: size - inset * 2, height: size - inset * 2)
let cornerRadius: CGFloat = tileRect.width * 0.2237
let tilePath = CGPath(roundedRect: tileRect, cornerWidth: cornerRadius, cornerHeight: cornerRadius, transform: nil)

// 1. Drop shadow behind icon tile
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -18), blur: 36, color: color(0x000000, 0.45))
ctx.addPath(tilePath)
ctx.setFillColor(color(0x090D18, 1.0))
ctx.fillPath()
ctx.restoreGState()

// 2. Clip to icon squircle tile
ctx.saveGState()
ctx.addPath(tilePath)
ctx.clip()

// Base deep obsidian-indigo to midnight-slate gradient
let bgColors = [color(0x0B1020), color(0x111B33), color(0x0A1624)] as CFArray
let bgGrad = CGGradient(colorsSpace: colorSpace, colors: bgColors, locations: [0.0, 0.52, 1.0])!
ctx.drawLinearGradient(
    bgGrad,
    start: CGPoint(x: tileRect.minX, y: tileRect.maxY),
    end: CGPoint(x: tileRect.maxX, y: tileRect.minY),
    options: []
)

// Subtle emerald-teal aurora glow (bottom-right)
let tealGrad = CGGradient(
    colorsSpace: colorSpace,
    colors: [color(0x10B981, 0.26), color(0x0EA5E9, 0.10), color(0x000000, 0.0)] as CFArray,
    locations: [0.0, 0.48, 1.0]
)!
ctx.drawRadialGradient(
    tealGrad,
    startCenter: CGPoint(x: tileRect.maxX - 140, y: tileRect.minY + 180),
    startRadius: 0,
    endCenter: CGPoint(x: tileRect.maxX - 140, y: tileRect.minY + 180),
    endRadius: 520,
    options: [.drawsBeforeStartLocation]
)

// Subtle sky-blue aurora glow (top-left)
let blueGrad = CGGradient(
    colorsSpace: colorSpace,
    colors: [color(0x38BDF8, 0.24), color(0x6366F1, 0.08), color(0x000000, 0.0)] as CFArray,
    locations: [0.0, 0.5, 1.0]
)!
ctx.drawRadialGradient(
    blueGrad,
    startCenter: CGPoint(x: tileRect.minX + 180, y: tileRect.maxY - 140),
    startRadius: 0,
    endCenter: CGPoint(x: tileRect.minX + 180, y: tileRect.maxY - 140),
    endRadius: 480,
    options: [.drawsBeforeStartLocation]
)

// Subtle top specular highlight band
let topGloss = CGGradient(
    colorsSpace: colorSpace,
    colors: [color(0xFFFFFF, 0.14), color(0xFFFFFF, 0.0)] as CFArray,
    locations: [0.0, 1.0]
)!
ctx.drawLinearGradient(
    topGloss,
    start: CGPoint(x: size / 2, y: tileRect.maxY),
    end: CGPoint(x: size / 2, y: tileRect.maxY - 260),
    options: []
)

// 3. Viewfinder corner brackets (glowing #38BDF8 sky blue)
let vfInset: CGFloat = 248
let vfRect = CGRect(x: vfInset, y: vfInset, width: size - vfInset * 2, height: size - vfInset * 2)
let armLen: CGFloat = 112
let bRadius: CGFloat = 34
let strokeW: CGFloat = 30

func drawCornerBrackets(in c: CGContext, strokeColor: CGColor, lineWidth: CGFloat, blur: CGFloat, shadowColor: CGColor?) {
    c.saveGState()
    if let sc = shadowColor {
        c.setShadow(offset: .zero, blur: blur, color: sc)
    }
    c.setStrokeColor(strokeColor)
    c.setLineWidth(lineWidth)
    c.setLineCap(.round)
    c.setLineJoin(.round)

    // Top-left
    c.beginPath()
    c.move(to: CGPoint(x: vfRect.minX, y: vfRect.maxY - armLen))
    c.addArc(tangent1End: CGPoint(x: vfRect.minX, y: vfRect.maxY),
             tangent2End: CGPoint(x: vfRect.minX + armLen, y: vfRect.maxY),
             radius: bRadius)
    c.addLine(to: CGPoint(x: vfRect.minX + armLen, y: vfRect.maxY))
    c.strokePath()

    // Top-right
    c.beginPath()
    c.move(to: CGPoint(x: vfRect.maxX - armLen, y: vfRect.maxY))
    c.addArc(tangent1End: CGPoint(x: vfRect.maxX, y: vfRect.maxY),
             tangent2End: CGPoint(x: vfRect.maxX, y: vfRect.maxY - armLen),
             radius: bRadius)
    c.addLine(to: CGPoint(x: vfRect.maxX, y: vfRect.maxY - armLen))
    c.strokePath()

    // Bottom-right
    c.beginPath()
    c.move(to: CGPoint(x: vfRect.maxX, y: vfRect.minY + armLen))
    c.addArc(tangent1End: CGPoint(x: vfRect.maxX, y: vfRect.minY),
             tangent2End: CGPoint(x: vfRect.maxX - armLen, y: vfRect.minY),
             radius: bRadius)
    c.addLine(to: CGPoint(x: vfRect.maxX - armLen, y: vfRect.minY))
    c.strokePath()

    // Bottom-left
    c.beginPath()
    c.move(to: CGPoint(x: vfRect.minX + armLen, y: vfRect.minY))
    c.addArc(tangent1End: CGPoint(x: vfRect.minX, y: vfRect.minY),
             tangent2End: CGPoint(x: vfRect.minX, y: vfRect.minY + armLen),
             radius: bRadius)
    c.addLine(to: CGPoint(x: vfRect.minX, y: vfRect.minY + armLen))
    c.strokePath()
    c.restoreGState()
}

// Soft outer glow + crisp sky-blue bracket + subtle white specular core
drawCornerBrackets(in: ctx, strokeColor: color(0x38BDF8, 0.95), lineWidth: strokeW, blur: 28, shadowColor: color(0x38BDF8, 0.55))
drawCornerBrackets(in: ctx, strokeColor: color(0xBAE6FD, 0.65), lineWidth: 8, blur: 0, shadowColor: nil)

// 4. Center precision optical lens / pixel-loupe glass ring
let center = CGPoint(x: size / 2, y: size / 2)
let outerR: CGFloat = 154
let innerR: CGFloat = 112

// Outer lens dark glass disc with shadow
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 28, color: color(0x000000, 0.55))
let lensGrad = CGGradient(
    colorsSpace: colorSpace,
    colors: [color(0x1E293B, 0.95), color(0x0F172A, 0.98)] as CFArray,
    locations: [0.0, 1.0]
)!
ctx.addEllipse(in: CGRect(x: center.x - outerR, y: center.y - outerR, width: outerR * 2, height: outerR * 2))
ctx.clip()
ctx.drawLinearGradient(
    lensGrad,
    start: CGPoint(x: center.x, y: center.y + outerR),
    end: CGPoint(x: center.x, y: center.y - outerR),
    options: []
)
ctx.restoreGState()

// Subtle 3x3 pixel grid inside lens
ctx.saveGState()
let innerRect = CGRect(x: center.x - innerR, y: center.y - innerR, width: innerR * 2, height: innerR * 2)
ctx.addEllipse(in: innerRect)
ctx.clip()

let cellGrad = CGGradient(
    colorsSpace: colorSpace,
    colors: [color(0x38BDF8, 0.35), color(0x0EA5E9, 0.14), color(0x0F172A, 0.92)] as CFArray,
    locations: [0.0, 0.55, 1.0]
)!
ctx.drawRadialGradient(
    cellGrad,
    startCenter: CGPoint(x: center.x - 28, y: center.y + 34),
    startRadius: 0,
    endCenter: center,
    endRadius: innerR,
    options: [.drawsBeforeStartLocation]
)

// Crisp pixel grid lines inside the loupe
ctx.setStrokeColor(color(0xE0F2FE, 0.18))
ctx.setLineWidth(2.5)
let step: CGFloat = 38
for i in -3...3 {
    let offset = CGFloat(i) * step
    ctx.move(to: CGPoint(x: center.x + offset, y: center.y - innerR))
    ctx.addLine(to: CGPoint(x: center.x + offset, y: center.y + innerR))
    ctx.move(to: CGPoint(x: center.x - innerR, y: center.y + offset))
    ctx.addLine(to: CGPoint(x: center.x + innerR, y: center.y + offset))
}
ctx.strokePath()

// Highlighted center pixel reticle
let reticleSize: CGFloat = 38
let reticleRect = CGRect(
    x: center.x - reticleSize / 2,
    y: center.y - reticleSize / 2,
    width: reticleSize,
    height: reticleSize
)
ctx.setFillColor(color(0x38BDF8, 0.42))
ctx.fill(reticleRect)
ctx.setStrokeColor(color(0xFFFFFF, 0.95))
ctx.setLineWidth(5)
ctx.stroke(reticleRect)
ctx.restoreGState()

// Metallic glass bevel ring around the lens
ctx.saveGState()
ctx.setStrokeColor(color(0xE2E8F0, 0.85))
ctx.setLineWidth(14)
ctx.addEllipse(in: CGRect(x: center.x - outerR + 7, y: center.y - outerR + 7, width: (outerR - 7) * 2, height: (outerR - 7) * 2))
ctx.strokePath()
ctx.restoreGState()

// 5. Luminous coral-red recording indicator dot (top-right inside viewfinder)
let dotCenter = CGPoint(x: vfRect.maxX - 88, y: vfRect.maxY - 88)
let dotR: CGFloat = 28
ctx.saveGState()
ctx.setShadow(offset: .zero, blur: 24, color: color(0xF43F5E, 0.85))
ctx.setFillColor(color(0xF43F5E, 1.0))
ctx.addEllipse(in: CGRect(x: dotCenter.x - dotR, y: dotCenter.y - dotR, width: dotR * 2, height: dotR * 2))
ctx.fillPath()
ctx.restoreGState()

// Inner highlight on recording dot
ctx.setFillColor(color(0xFFE4E6, 0.75))
ctx.addEllipse(in: CGRect(x: dotCenter.x - 10, y: dotCenter.y + 4, width: 14, height: 14))
ctx.fillPath()

// 6. Hairline specular inner border around the squircle tile
ctx.setStrokeColor(color(0xFFFFFF, 0.18))
ctx.setLineWidth(5)
ctx.addPath(tilePath)
ctx.strokePath()

ctx.restoreGState()

guard let cgImage = ctx.makeImage() else {
    fputs("Failed to render CGImage\n", stderr)
    exit(1)
}
let rep = NSBitmapImageRep(cgImage: cgImage)
guard let pngData = rep.representation(using: .png, properties: [:]) else {
    fputs("Failed to encode PNG\n", stderr)
    exit(1)
}
let outURL = URL(fileURLWithPath: outPath)
try FileManager.default.createDirectory(at: outURL.deletingLastPathComponent(), withIntermediateDirectories: true)
try pngData.write(to: outURL)
print("Generated \(outPath)")
