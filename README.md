# Captr

[English](./README.md) | [简体中文](./README.zh-CN.md)

An open-source, ultra-fast modern desktop screenshot application built with **Rust** and **[`gpui-kit`](https://gpui-kit.com)** — macOS 15+ first, architected for community Windows and Linux backends.

## Planned MVP Highlights

- **Menu-Bar-Only (No Dock Icon)**: Instant global hotkey capture that freezes all displays in place.
- **Smart Snap**: 120fps window-level snap via cached `CGWindowList` geometry, plus opt-in UI-element snap (`AXUIElement`), paired with a circular pixel loupe (color picker) and dimension ruler.
- **Inline Frosted-Glass Toolbar**: Lightweight floating capsule directly beneath the selection — Arrow, Rectangle, Blur/Mosaic, Undo/Redo, OCR, Pin, Save, Copy. No heavy standalone editor window.
- **In-Selection Native OCR**: Offline Apple Vision (`VNRecognizeTextRequest`) text recognition directly over the frozen selection for drag-to-select & copy.
- **Smart Pin-to-Screen**: Borderless always-on-top floating pins with scroll zoom, opacity control, click-through toggle, and direct text selection.

## Workspace Layout

```text
crates/
├── core/       # Pure Rust domain logic (100% unit-testable, zero GPUI/OS deps)
├── platform/   # OS trait abstractions & macOS 15+ backend (ScreenCaptureKit, objc2, Vision)
└── app/        # GPUI binary built with gpui-kit (optional gpui-fast feature)
```

## Development

```bash
# Run unit tests
cargo test --workspace

# Run the menu-bar app locally (macOS)
cargo run -p captr-app

# Check optional gpui-fast backend feature
cargo check --workspace --features gpui-fast
```

## License

Dual-licensed under either of [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE) at your option.
