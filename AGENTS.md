# AGENTS.md — Captr Engineering Constitution

This document defines the architecture boundaries, open-source standards, macOS platform pitfalls, and verification commands for **Captr** — an open-source, ultra-fast modern desktop screenshot application built with Rust and `gpui-kit` (macOS 15+ first, designed for community Windows/Linux backends).

All contributors (human and AI agents) must follow these rules before proposing or writing code.

---

## 1. Product Scope & Confirmed Decisions

- **Project Name & Namespace**: `Captr` (Cargo crates: `captr-core`, `captr-platform`, `captr-app`).
- **License**: Dual-licensed under `MIT OR Apache-2.0` (`LICENSE-MIT` + `LICENSE-APACHE`).
- **UI Stack**: `gpui-kit` from crates.io (default stable backend; `gpui-fast` exposed as an optional Cargo feature flag).
  - Core capture experience (dimmed overlay, Smart Snap highlight, pixel loupe & color picker, dimension ruler, inline frosted-glass toolbar, vector annotations, in-selection OCR text layer, borderless Smart Pin) is built with `gpui-base` + GPUI `canvas`.
  - Outer chrome (Preferences, Hotkeys, Theme/Icon settings, Recording Preview) uses `gpui-component` wrapped via `gpui_kit::open_window` (`Root`), reads colors from `cx.theme()` (always mutating global theme colors through `Theme::update`, never `Theme::global_mut`, so `theme.colors` and `theme.tokens` stay in sync), uses `rem`-based scale helpers and standard controls (`Button`, `ButtonGroup`, `Switch`, `Link`, `Kbd`, `DropdownMenu`), provides keyboard `focus_visible` rings, and follows desktop pointer conventions (default arrow cursor on controls; pointing hand only on external `Link`s).
- **Multi-Monitor & Mixed-DPI**: **Per-Display Overlay** — triggering capture spawns one borderless overlay window per active display, each freezing its own frame at its native `backingScaleFactor`. A single selection is confined to its originating display.
- **Permission Strategy**: **Progressive authorization** — Screen Recording permission is requested on first use (enabling window-level Smart Snap via `CGWindowList` with zero extra permissions). Accessibility permission (`AXUIElement` for UI-element Smart Snap) is opt-in via Settings and silently degrades to window-level snap when unavailable.
- **Explicit Non-Goals (Do Not Build)**:
  - No automatic privacy redaction (Auto-redact / PII scrubbing).
  - No heavy standalone image editor window — all capture actions live in the inline frosted-glass toolbar beneath the selection.

---

## 2. Cargo Workspace Architecture & Hard Boundaries

```text
Captr/
├── Cargo.toml                  # Workspace manifest & shared dependency versions
├── AGENTS.md                   # This file
├── LICENSE-MIT
├── LICENSE-APACHE
├── CONTRIBUTING.md
├── README.md                   # English documentation
├── README.zh-CN.md             # Simplified Chinese documentation
├── .github/workflows/ci.yml    # fmt + clippy + test CI pipeline
├── scripts/                    # macOS .app bundling & packaging scripts
└── crates/
    ├── core/                   # captr-core: pure Rust domain logic
    ├── platform/               # captr-platform: OS trait abstractions & backends
    │   └── src/
    │       ├── lib.rs          # Trait definitions & platform-agnostic DTOs
    │       └── macos/          # macOS 15+ implementation (ScreenCaptureKit, objc2, Vision)
    └── app/                    # captr-app: GPUI binary, overlay canvas, pin windows, settings
```

### Dependency Direction (Strict DAG)

```text
captr-app  ──►  captr-platform  ──►  captr-core
     └──────────────────────────────►┘
```

### Architectural Red Lines (MUST NOT Violate)

1. **`captr-core` is 100% Pure Rust**:
   - Owns: coordinate math (`LogicalPoint`, `PhysicalPoint`, `DisplayRect`), Retina/DPI conversion, Z-order window hit-testing, selection clamping & resize handles, vector annotation models (Arrow, Rectangle, Blur/Mosaic), undo/redo command stack, OCR text-box hit-testing & selection merging, and Smart Pin transform/opacity state.
   - **FORBIDDEN**: Any dependency on `gpui`, `gpui-kit`, `gpui-component`, `objc2`, `core-graphics`, `raw-window-handle`, or OS-specific crates.
   - Must pass `cargo test -p captr-core` on any OS without a display server.

2. **`captr-platform` Owns All OS APIs Behind Traits**:
   - Defines cross-platform traits: `ScreenCapturer`, `WindowDetector`, `UiElementDetector`, `OcrEngine`, `ClipboardProvider`, `GlobalHotkeyManager`, `TrayManager`, `WindowOverlayExt`, and `PermissionChecker`.
   - macOS implementations live strictly under `crates/platform/src/macos/` gated with `#[cfg(target_os = "macos")]`.
   - Future Windows/Linux contributors must be able to add `src/windows/` or `src/linux/` without touching `captr-core` or GPUI views.
   - **FORBIDDEN**: Any dependency on `gpui` / `gpui-kit` UI types or rendering logic inside `captr-platform`. Window customization receives a `raw_window_handle::RawWindowHandle` (or `HasWindowHandle`).

3. **`captr-app` Owns GPUI Rendering & State Orchestration**:
   - Wires `captr-core` state machines to `captr-platform` trait objects and GPUI views.
   - **FORBIDDEN**: Direct `objc2`, AppKit, CoreGraphics, ScreenCaptureKit, or Win32/X11/Wayland calls inside `captr-app`. Always expose a clean capability through `captr-platform`.

---

## 3. Open-Source & Code Quality Standards

- **Language Policy**:
  - All Rust code, module/symbol names, inline comments, `///` rustdoc comments, error messages, commit messages, and PR descriptions **MUST be in English**.
  - User-facing README documentation is maintained in both `README.md` (English) and `README.zh-CN.md` (Simplified Chinese).
- **Commit Convention**: Use [Conventional Commits](https://www.conventionalcommits.org/) with crate scopes, e.g.:
  - `feat(core): add Z-order window hit-testing`
  - `fix(platform/macos): convert AppKit Y-axis using primary display height`
  - `chore(ci): enforce clippy -D warnings`
- **Error Handling**:
  - Use `thiserror` for structured error enums in `captr-core` and `captr-platform`.
  - Use `anyhow` only in `captr-app` top-level orchestration.
  - **No `.unwrap()` or `.expect()` in production paths** (allowed only in `#[cfg(test)]`).
- **`unsafe` Discipline**:
  - Keep `unsafe` confined to `crates/platform/src/<os>/` FFI boundaries (`objc2`, CoreFoundation, `raw-window-handle`).
  - Every `unsafe` block **MUST** have a `// SAFETY: ...` comment explaining why invariants hold.
- **Formatting & Lints**:
  - Zero `cargo clippy --workspace --all-targets -- -D warnings` warnings.
  - Do not silence lints with `#[allow(...)]` unless tightly scoped and justified with a comment.
  - Export public APIs with concise `///` doc comments in `captr-core` and `captr-platform`.

---

## 4. macOS 15+ `NSWindow` & System Integration Pitfalls

macOS overlay and screenshot apps fail in subtle ways if these invariants are ignored. Always verify against this checklist when touching `crates/platform/src/macos/`:

1. **Menu-Bar-Only (No Dock Icon)**:
   - Production `.app` bundle sets `LSUIElement = true` in `Info.plist`.
   - At startup, also call `NSApplication::setActivationPolicy(NSApplicationActivationPolicy::Accessory)` so `cargo run` behaves identically during local development.

2. **Snapshot BEFORE Activating Overlay**:
   - When the global hotkey fires, **capture the display frames (`ScreenCaptureKit`) and snapshot window geometry (`CGWindowListCopyWindowInfo`) BEFORE showing or activating Captr's overlay windows**.
   - Otherwise, Captr's own overlay window will pollute the window list or cause the active app's focus/menus to dismiss before capture.

3. **Coordinate System Inversion (AppKit vs. CoreGraphics / GPUI)**:
   - AppKit (`NSScreen.frame`, `NSWindow.frame`) uses a **bottom-left origin** (Y increases upward, logical points).
   - CoreGraphics (`CGWindowListCopyWindowInfo`, `CGDisplayBounds`) and GPUI use a **top-left origin** (Y increases downward, logical points).
   - **Critical multi-monitor rule**: Convert global Y using the **primary display's height** (`screens[0].frame.size.height`), **never** the secondary monitor's height:
     ```text
     cg_y = primary_height - (appkit_y + rect_height)
     ```
   - Keep all coordinate conversions isolated in `captr-core` (pure functions with unit tests covering negative-origin secondary monitors, top/bottom arrangements, and mixed 1x/2x scale factors).

4. **Overlay Window Level, Spaces & Full-Screen Apps**:
   - To appear instantaneously over full-screen apps and the menu bar without triggering a macOS Space switch:
     - `styleMask`: `NSWindowStyleMask::Borderless`
     - `level`: `NSScreenSaverWindowLevel` (above Dock and menu bar; avoid `CGMaximumWindowLevel` which can interfere with system alerts).
     - `collectionBehavior`: `CanJoinAllSpaces | FullScreenAuxiliary | Stationary | IgnoresCycle`.
     - `isOpaque = false`, `hasShadow = false`, `backgroundColor = NSColor::clearColor()`.

5. **Borderless Window Keyboard Focus**:
   - A standard borderless `NSWindow` returns `false` from `canBecomeKeyWindow`, causing `Esc`, `Cmd+C`, and `Cmd+Z` to be dropped.
   - Ensure the overlay window can become key (via GPUI window options or `NSPanel` / `WindowOverlayExt` configuration) without forcing a Space switch.

6. **Per-Display Mixed-DPI Rendering**:
   - Never cache a single global `scale_factor`. Query each `NSScreen`'s `backingScaleFactor` independently.
   - Request `ScreenCaptureKit` frames at exact physical pixel dimensions (`logical_width * scale`, `logical_height * scale`) with `showsCursor = false` so the frozen backdrop is pixel-sharp on Retina displays and does not bake in a stale cursor.

7. **Modern macOS 15+ Capture API**:
   - Use `ScreenCaptureKit` (`SCShareableContent` + `SCScreenshotManager`) instead of the deprecated `CGWindowListCreateImage` (which is unavailable/restricted on macOS 15+ SDKs).
   - Cache `CGWindowListCopyWindowInfo` geometry in memory at trigger time so mouse-move Smart Snap hit-testing runs at 120fps with zero IPC per frame.

8. **Smart Pin Floating Windows**:
   - Smart Pin windows use `NSFloatingWindowLevel`, borderless style, and rounded clipping so they stay above regular app windows across Spaces.

9. **Permissions & Thread Safety**:
   - Check Screen Recording via `CGPreflightScreenCaptureAccess()`. If denied, guide the user cleanly to System Settings instead of silently capturing a blank wallpaper.
   - Check Accessibility via `AXIsProcessTrustedWithOptions` with `kAXTrustedCheckOptionPrompt = false` on startup/capture. Only prompt when the user explicitly enables UI-element Smart Snap in Settings.
   - **Main Thread Rule**: All `NSWindow` / AppKit calls must run on the macOS main thread (`MainThreadMarker` in `objc2`). Run `ScreenCaptureKit` capture and Apple Vision `VNRecognizeTextRequest` off the main thread, then dispatch results back to GPUI's foreground executor.

---

## 5. CI-Equivalent Local Verification Commands

Run these commands locally before every commit or PR. They mirror `.github/workflows/ci.yml`:

```bash
# 1. Formatting check (must pass with zero diffs)
cargo fmt --all -- --check

# 2. Strict Clippy lints across all workspace members & test targets
cargo clippy --workspace --all-targets -- -D warnings

# 3. Full workspace unit & integration tests
cargo test --workspace

# 4. Fast pure-domain feedback loop (no GUI/OS dependencies)
cargo test -p captr-core

# 5. Verify optional gpui-fast feature compiles cleanly (once wired in Stage 1)
cargo check --workspace --features gpui-fast
```

### Architecture Boundary Check

Verify `captr-core` never pulls in GPUI or macOS/OS crates:

```bash
cargo tree -p captr-core
# Must NOT contain: gpui, gpui-kit, gpui-component, objc2, core-graphics, raw-window-handle
```
