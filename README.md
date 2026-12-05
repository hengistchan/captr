<div align="center">

# Captr

**Snap, annotate, extract text, and pin — in a blink.**

An open-source, GPU-accelerated desktop screenshot app built with **Rust** and **[`gpui-kit`](https://gpui-kit.com)**.<br/>
Crafted for macOS 15+ today, architected cleanly for Windows and Linux tomorrow.

[English](./README.md) · [简体中文](./README.zh-CN.md)

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](./LICENSE-MIT)
[![Platform: macOS 15+](https://img.shields.io/badge/macOS-15%2B-18181B.svg)](#quick-start)
[![Built with Rust & GPUI](https://img.shields.io/badge/Rust-GPUI-orange.svg)](https://gpui-kit.com)

<br/>

<img src="./docs/assets/smart-snap-loupe.png" alt="Captr Smart Snap and Circular Pixel Loupe" width="820" />

</div>

---

## Why Captr?

Most screenshot tools either feel sluggish (Electron wrappers, heavy standalone editor windows) or hide everyday essentials like offline OCR and floating pins behind paywalls.

**Captr** lives quietly in your menu bar with zero Dock clutter. Hit one hotkey, freeze every monitor at native Retina sharpness, snap to any window at 120fps, draw an arrow or blur sensitive text, grab text with offline Apple Vision OCR, or pin the capture right on top of your workspace — all without ever leaving the screen you're working on.

---

## What It Does

### 🎯 Instant Multi-Monitor Capture & Smart Snap
- **Per-Display Retina Freeze**: Captures all connected displays in parallel via modern `ScreenCaptureKit` at each screen's native `backingScaleFactor` — no blurry scaling on mixed 1x/2x setups, no stale cursor baked in.
- **120fps Window & UI-Element Snap**: Window geometry is snapshotted once at trigger time for silky-smooth hovering. Need button-level precision? Enable optional Accessibility (`AXUIElement`) snap in Preferences — Captr degrades gracefully when it's off.
- **Pixel-Perfect Circular Loupe**: Anti-aliased circular magnifier with a high-contrast outer-black / inner-white reticle, monospace `#HEX (x, y)` readout, automatic 4-quadrant edge flipping, and one-key color copying (`C`).

### ✏️ Lightweight Inline Toolbar & Dual-Mode Mosaic
No heavy standalone editor window. Everything sits in a compact frosted-glass capsule right beneath your selection — and automatically flips above or docks inside when you're near screen edges, so the secondary bar never covers your selection.

<div align="center">
  <img src="./docs/assets/annotations-toolbar.png" alt="Captr Inline Frosted-Glass Toolbar and Annotations" width="820" />
</div>

- **Vector Annotations**: Crisp arrows and rectangles with preset colors, stroke widths (`S / M / L`), and full Undo / Redo (`⌘Z` / `⌘⇧Z`).
- **4-Way Redaction (Pixelate × Gaussian Blur, Area × Brush)**: Switch effortlessly between classic pixelated mosaic and smooth WeChat/Feishu-style Gaussian blur — either by dragging a rectangular region or painting freehand with a brush.

### 🔍 In-Selection Offline OCR
Press `O` (or click **OCR**) to run Apple Vision (`VNRecognizeTextRequest`) completely offline in ~150ms. Text blocks light up directly on top of your frozen selection — click or drag-select across English, Simplified/Traditional Chinese, or code, and hit `⌘C` to copy.

<div align="center">
  <img src="./docs/assets/in-selection-ocr.png" alt="Captr In-Selection Offline OCR" width="820" />
</div>

### 📌 Smart Pin-to-Screen
Press `P` to float any capture as a borderless, always-on-top reference window:
- **Fluid Resize & Zoom**: Trackpad **two-finger pinch**, mouse scroll wheel, or drag any edge/corner with locked aspect ratio.
- **Opacity & Click-Through**: Hold `⌘ + Scroll` (or `[` / `]`) to dial transparency; press `⌘T` to let mouse clicks pass straight through the pin (unlock anytime from the menu bar).
- **Direct In-Pin OCR**: Press `O` on any floating pin to select and copy text straight off it.
- **Clean Chrome**: Right-click or hover the minimal `⋯` pill for quick actions; double-click or press `Esc` to dismiss.

### ⚙️ Native macOS Preferences
A clean, bilingual (English / 简体中文, auto-following macOS locale) Preferences window with dark & light modes, live global hotkey switching, custom save directory picker, and progressive privacy permission controls.

<div align="center">
  <img src="./docs/assets/preferences-general.png" alt="Captr General Preferences" width="405" />
  &nbsp;
  <img src="./docs/assets/preferences-permissions.png" alt="Captr Permissions Preferences" width="405" />
</div>

---

## Shortcuts Cheat Sheet

| Context | Action | Shortcut |
| :--- | :--- | :--- |
| **Global** | Freeze all displays & start capture | `⌘⇧X` *(customizable in Preferences)* |
| **Capture Overlay** | Copy hovered pixel `#HEX` | `C` |
| **Capture Overlay** | In-selection offline OCR | `O` |
| **Capture Overlay** | Pin selection to screen | `P` |
| **Capture Overlay** | Copy image (or selected OCR text) | `⌘C` / `Enter` |
| **Capture Overlay** | Save PNG to default / custom folder | `⌘S` |
| **Capture Overlay** | Undo / Redo annotation | `⌘Z` / `⌘⇧Z` |
| **Capture Overlay** | Exit OCR / cancel capture | `Esc` |
| **Smart Pin** | Zoom pin | Two-finger pinch / `Scroll` / drag edge |
| **Smart Pin** | Adjust opacity | `⌘ + Scroll` or `[` / `]` |
| **Smart Pin** | Toggle click-through | `⌘T` *(unlock from menu bar)* |
| **Smart Pin** | Reset 100% scale & opacity | `0` |
| **Smart Pin** | Open quick actions menu | `Right-Click` |

---

## Quick Start

### Requirements
- **macOS 15+** (Apple Silicon or Intel)
- **Rust** toolchain (edition 2024)

### Run Locally
```bash
git clone https://github.com/hengistchan/captr.git
cd captr

# Launch the menu-bar app
cargo run -p captr-app
```

### Build a Standalone `.app` Bundle
```bash
# Produces target/bundle/Captr.app (LSUIElement menu-bar app + ad-hoc signing)
./scripts/bundle-macos.sh
```

> **Tip on Permissions**: Captr only asks for **Screen Recording** on first capture. **Accessibility** (for UI-element Smart Snap) is completely optional and can be enabled anytime in *Preferences → Permissions*.

---

## Architecture

Captr enforces a strict, clean crate DAG so platform backends stay isolated and domain logic stays 100% testable without a display server:

```text
crates/
├── core/       # Pure Rust domain logic (coords, Smart Snap, annotations, OCR/Pin state, layouts)
├── platform/   # Cross-platform OS traits + macOS 15+ backend (ScreenCaptureKit, objc2, Vision)
└── app/        # GPUI views & orchestration built with gpui-kit (optional `gpui-fast` feature)
scripts/
└── bundle-macos.sh
```

```bash
# Run all unit tests + offscreen Metal visual E2E tests
cargo test --workspace

# Check formatting and strict Clippy lints
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

Want to contribute a **Windows** or **Linux** backend? All OS integrations sit behind clean traits in `crates/platform/src/traits.rs` — see [CONTRIBUTING.md](./CONTRIBUTING.md) and [AGENTS.md](./AGENTS.md).

---

## License

Dual-licensed under either [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE), at your option.
