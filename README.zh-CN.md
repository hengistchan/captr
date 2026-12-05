# Captr

[English](./README.md) | [简体中文](./README.zh-CN.md)

一款基于 **Rust** 与 **[`gpui-kit`](https://gpui-kit.com)** 构建的开源、现代、极速桌面截图软件 —— macOS 15+ 优先，架构上为社区扩展 Windows / Linux 后端预留了清晰接口。

## 核心规划特性

- **常驻菜单栏（无 Dock 图标）**：全局快捷键触发，瞬间冻结当前各显示器画面。
- **窗口与元素智能吸附（Smart Snap）**：基于 `CGWindowList` 内存缓存实现 120fps 窗口级吸附，支持在设置中按需开启辅助功能（`AXUIElement`）控件级吸附；附带圆形像素放大镜（取色）与像素标尺。
- **选区下方磨砂玻璃胶囊条**：不弹重型独立编辑窗，工具条紧贴选区下方，聚焦高频操作：箭头、矩形、马赛克/模糊、撤销/重做、OCR、贴图（Pin）、保存、复制。
- **选区内原位离线 OCR**：调用 macOS 原生 Apple Vision（`VNRecognizeTextRequest`）离线识别中英混排与代码，直接在选区上划词复制。
- **增强型桌面贴图（Smart Pin）**：无边框置顶悬浮，支持滚轮缩放、透明度调节、快捷键切换鼠标穿透（Click-through）及贴图原位划词复制文字。

## Workspace 目录结构

```text
crates/
├── core/       # 纯 Rust 领域逻辑（零 GPUI / OS 依赖，100% 可单测）
├── platform/   # 跨平台 Trait 抽象与 macOS 15+ 实现（ScreenCaptureKit / objc2 / Vision）
└── app/        # 基于 gpui-kit 的桌面主程序（支持可选 gpui-fast feature）
```

## 本地开发

```bash
# 运行全部单元测试
cargo test --workspace

# 本地运行菜单栏应用（macOS）
cargo run -p captr-app

# 验证可选 gpui-fast feature 编译
cargo check --workspace --features gpui-fast
```

## 开源协议

采用 [MIT](./LICENSE-MIT) 与 [Apache-2.0](./LICENSE-APACHE) 双许可协议。
