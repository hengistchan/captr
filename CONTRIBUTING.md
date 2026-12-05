# Contributing to Captr

Thank you for your interest in contributing to **Captr**! Before opening a pull request, please read [AGENTS.md](./AGENTS.md) for the workspace architecture rules and macOS platform guidelines.

## Architecture Overview

- `crates/core` (`captr-core`): Pure Rust domain logic (coordinate math, Retina/DPI scaling, Z-order window hit-testing, vector annotations, OCR layout, pin transforms). **Zero GPUI or OS dependencies.**
- `crates/platform` (`captr-platform`): Cross-platform traits (`ScreenCapturer`, `WindowDetector`, `UiElementDetector`, `OcrEngine`, `ClipboardProvider`, `GlobalHotkeyManager`, `TrayManager`, `WindowOverlayExt`, `PermissionChecker`) and OS backends (`src/macos/`, with extension points for `windows` and `linux`).
- `crates/app` (`captr-app`): GPUI application built on `gpui-kit`.

## Standards

- **Language**: All code, comments, rustdoc, commit messages, and PR descriptions must be in **English**.
- **Commits**: Follow [Conventional Commits](https://www.conventionalcommits.org/) with crate scopes (e.g., `feat(core): ...`, `fix(platform/macos): ...`).
- **Safety**: Avoid `.unwrap()` / `.expect()` in production code. Every `unsafe` block must include a `// SAFETY: ...` comment.
- **License**: All contributions are dual-licensed under `MIT OR Apache-2.0`.

## Local Verification

Run these checks before submitting a PR:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo tree -p captr-core
```
