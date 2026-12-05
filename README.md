# Captr

[English](./README.md) | [简体中文](./README.zh-CN.md)

An open-source, ultra-fast modern desktop screenshot application built with **Rust** and **[`gpui-kit`](https://gpui-kit.com)** — macOS 15+ first, architected for community Windows and Linux backends.

## MVP Features

- **Menu-Bar-Only (No Dock Icon)**: Instant global hotkey capture (`⌘⇧X` default, configurable live in Preferences) that freezes all active displays in parallel at native Retina DPI.
- **Smart Snap**: 120fps window-level snap via cached `CGWindowList` geometry, plus progressive opt-in UI-element snap (`AXUIElement`) in Preferences, paired with a circular pixel loupe (`C` to copy HEX) and dimension ruler.
- **Inline Frosted-Glass Toolbar**: Lightweight floating capsule directly beneath the selection — Arrow, Rectangle, Blur/Mosaic, Undo/Redo, OCR, Pin, Save, Copy. No heavy standalone editor window.
- **In-Selection Native OCR**: Fast (~150ms) offline Apple Vision (`VNRecognizeTextRequest`) text recognition for English & Chinese directly over the frozen selection for click/drag-to-select & copy.
- **Smart Pin-to-Screen**: Borderless always-on-top floating pins with aspect-locked edge/corner resize, scroll zoom, `⌘+Scroll` opacity control, click-through toggle (`⌘T`, unlockable from menu bar), right-click / minimal `⋯` Lucide icon menu, and direct in-pin OCR text selection.
- **Preferences & Packaging**: `gpui-component` Preferences window for live hotkey switching, save directory, theme, and progressive permissions, plus a one-command macOS `.app` bundler (`scripts/bundle-macos.sh`).

## Workspace Layout

```text
crates/
├── core/       # Pure Rust domain logic (100% unit-testable, zero GPUI/OS deps)
├── platform/   # OS trait abstractions & macOS 15+ backend (ScreenCaptureKit, objc2, Vision)
└── app/        # GPUI binary built with gpui-kit (optional gpui-fast feature)
scripts/
└── bundle-macos.sh  # Release macOS .app bundle script (LSUIElement + ad-hoc signing)
```

## Development

```bash
# Run unit & Metal visual E2E tests
cargo test --workspace

# Run the menu-bar app locally (macOS)
cargo run -p captr-app

# Build a standalone macOS .app bundle (target/bundle/Captr.app)
./scripts/bundle-macos.sh

# Check optional gpui-fast backend feature
cargo check --workspace --features gpui-fast
```

## License

Dual-licensed under either of [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE) at your option.
