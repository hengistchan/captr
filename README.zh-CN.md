# Captr

[English](./README.md) | [简体中文](./README.zh-CN.md)

一款基于 **Rust** 与 **[`gpui-kit`](https://gpui-kit.com)** 构建的开源、现代、极速桌面截图软件 —— macOS 15+ 优先，架构上为社区扩展 Windows / Linux 后端预留了清晰接口。

## 核心特性

- **常驻菜单栏（无 Dock 图标）**：全局快捷键触发（默认 `⌘⇧X`，可在设置中热切换），并行冻结所有显示器原生 Retina 画面，支持全场景 `Esc` 无闪烁退出。
- **窗口与元素智能吸附（Smart Snap）**：基于 `CGWindowList` 内存缓存实现 120fps 窗口级吸附，支持在设置中按需开启辅助功能（`AXUIElement`）控件级吸附；附带圆形像素放大镜（按 `C` 复制 HEX 色值）与像素标尺。
- **选区下方磨砂玻璃胶囊条**：不弹重型独立编辑窗，工具条紧贴选区下方，聚焦高频操作：箭头、矩形、马赛克/模糊、撤销/重做、OCR、贴图（Pin）、保存、复制。
- **选区内原位离线 OCR**：调用 macOS 原生 Apple Vision（`VNRecognizeTextRequest`）约 150ms 离线识别中英混排与代码，直接在选区上单击或框选复制文字。
- **增强型桌面贴图（Smart Pin）**：无边框置顶悬浮，支持等比拖拽边角缩放、滚轮缩放、`⌘+滚轮` 调透明度、右键/小圆点展开矢量图标菜单、`⌘T` 鼠标穿透（可从菜单栏解锁）及贴图内直接 OCR 选字。
- **偏好设置与 `.app` 打包**：基于 `gpui-component` 的 Preferences 设置窗口（快捷键、保存目录、主题、渐进式权限管理）以及一键打包脚本 `scripts/bundle-macos.sh`。

## Workspace 目录结构

```text
crates/
├── core/       # 纯 Rust 领域逻辑（零 GPUI / OS 依赖，100% 可单测）
├── platform/   # 跨平台 Trait 抽象与 macOS 15+ 实现（ScreenCaptureKit / objc2 / Vision）
└── app/        # 基于 gpui-kit 的桌面主程序（支持可选 gpui-fast feature）
scripts/
└── bundle-macos.sh  # 构建 Release 版 Captr.app（含 LSUIElement 与本地签名）
```

## 本地开发

```bash
# 运行全部单元测试与 Metal 视觉 E2E 测试
cargo test --workspace

# 本地运行菜单栏应用（macOS）
cargo run -p captr-app

# 打包独立的 macOS 应用（输出至 target/bundle/Captr.app）
./scripts/bundle-macos.sh

# 验证可选 gpui-fast feature 编译
cargo check --workspace --features gpui-fast
```

## 开源协议

采用 [MIT](./LICENSE-MIT) 与 [Apache-2.0](./LICENSE-APACHE) 双许可协议。
