<div align="center">

# Captr

**截取、标注、离线识字、悬浮贴图 —— 一气呵成。**

一款基于 **Rust** 与 **[`gpui-kit`](https://gpui-kit.com)** 打造的开源、GPU 加速现代桌面截图应用。<br/>
专为 macOS 15+ 深度打磨，架构上已为社区扩展 Windows / Linux 后端做好准备。

[English](./README.md) · [简体中文](./README.zh-CN.md)

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](./LICENSE-MIT)
[![Platform: macOS 15+](https://img.shields.io/badge/macOS-15%2B-18181B.svg)](#快速上手)
[![Built with Rust & GPUI](https://img.shields.io/badge/Rust-GPUI-orange.svg)](https://gpui-kit.com)

<br/>

<img src="./docs/assets/smart-snap-loupe.png" alt="Captr 智能吸附与圆形像素放大镜" width="820" />

</div>

---

## 为什么做 Captr？

很多截图工具要么笨重卡顿（套壳 Electron、每次截完都要弹出厚重的独立编辑器），要么把离线 OCR、悬浮贴图这些高频刚需锁在付费墙后面。

**Captr** 安静地常驻在菜单栏，不占 Dock 图标。按下快捷键的一瞬间，所有显示器以原生 Retina 分辨率并行冻结；120fps 丝滑吸附窗口、顺手画个箭头或打上微信同款模糊马赛克、直接离线提取文字，或者把关键信息钉在桌面上对照参考 —— 全程不打断你的心流。

---

## 核心能力

### 🎯 瞬时多屏冻结与智能吸附
- **多屏混合 DPI 原生高清**：基于 macOS 15+ `ScreenCaptureKit` 并行抓取每块显示器的物理像素画面，自动适配 1x / 2x 混合缩放，不残留系统光标。
- **120fps 窗口与控件级吸附**：触发瞬间缓存窗口 Z-Order 几何信息，移动鼠标零延迟吸附；在偏好设置中按需开启辅助功能权限后，还能进一步实现 `AXUIElement` 控件级精准吸附。
- **高精度圆形像素放大镜**：真正的抗锯齿圆形裁切，外黑内白双层中心准星在纯白/纯黑背景下都一目了然；下方附带等宽字体 `#HEX (x, y)` 色值胶囊、四象限防裁切自动翻转，按 `C` 一键复制色值。

### ✏️ 轻量磨砂胶囊条与双模式马赛克
没有多余的重型编辑窗口。工具条以克制的磨砂玻璃胶囊形态紧贴选区下方，靠近屏幕边缘时自动向上翻转或停靠底边，**二级属性栏永远朝远离选区的方向展开，绝不遮挡画面**。

<div align="center">
  <img src="./docs/assets/annotations-toolbar.png" alt="Captr 磨砂悬浮工具栏与矢量标注" width="820" />
</div>

- **矢量标注**：箭头、矩形标注，支持多色预设、粗细切换（`S / M / L`）与完整撤销/重做（`⌘Z` / `⌘⇧Z`）。
- **四合一打码（像素马赛克 × 高斯模糊，框选 × 自由涂抹）**：既支持经典方块马赛克，也内置类似微信/飞书的平滑高斯模糊；既可以框选一片区域，也可以像画笔一样自由涂抹。

### 🔍 选区内离线原位 OCR
按下 `O`（或点击 **OCR**），直接调用 macOS 原生 Apple Vision（`VNRecognizeTextRequest`）在本地约 150ms 内完成中英混排与代码识别。无需联网、不上传图片，直接在选区上单击或拖框选字，按 `⌘C` 即可复制。

<div align="center">
  <img src="./docs/assets/in-selection-ocr.png" alt="Captr 选区内原位离线 OCR" width="820" />
</div>

### 📌 增强型桌面贴图（Smart Pin）
按 `P` 将任意截图变成无边框置顶悬浮窗：
- **丝滑缩放**：支持触控板**双指捏合缩放**、鼠标滚轮缩放，或直接拖拽任意边角等比缩放。
- **透明度与鼠标穿透**：`⌘ + 滚轮`（或 `[` / `]`）实时调透明度；`⌘T` 一键开启鼠标穿透，随时可从菜单栏一键解除。
- **贴图内直接 OCR**：对悬浮在桌面上的参考图直接按 `O` 即可选字复制。
- **极简交互**：右键或悬停右上角 `⋯` 展开微工具栏，双击或按 `Esc` 立即关闭。

### ⚙️ macOS 原生质感偏好设置
自动跟随 macOS 系统语言（支持简体中文 / English），支持深色与浅色主题、全局快捷键热切换、自定义截图保存目录选择器以及渐进式隐私权限引导。

<div align="center">
  <img src="./docs/assets/preferences-general.png" alt="Captr 通用偏好设置" width="405" />
  &nbsp;
  <img src="./docs/assets/preferences-permissions.png" alt="Captr 权限与吸附设置" width="405" />
</div>

---

## 快捷键速查

| 场景 | 功能 | 快捷键 / 手势 |
| :--- | :--- | :--- |
| **全局** | 冻结所有屏幕并开始截图 | `⌘⇧X` *（可在设置中热切换）* |
| **截图遮罩** | 复制当前像素 `#HEX` 色值 | `C` |
| **截图遮罩** | 选区内离线 OCR 识字 | `O` |
| **截图遮罩** | 将选区钉在桌面上（贴图） | `P` |
| **截图遮罩** | 复制图片（或选中的 OCR 文字） | `⌘C` / `Enter` |
| **截图遮罩** | 保存 PNG 到默认/自定义目录 | `⌘S` |
| **截图遮罩** | 撤销 / 重做标注 | `⌘Z` / `⌘⇧Z` |
| **截图遮罩** | 退出 OCR / 取消截图 | `Esc` |
| **悬浮贴图** | 缩放贴图 | 双指捏合 / 滚轮 / 拖拽边角 |
| **悬浮贴图** | 调节透明度 | `⌘ + 滚轮` 或 `[` / `]` |
| **悬浮贴图** | 切换鼠标穿透 | `⌘T` *（可从菜单栏解锁）* |
| **悬浮贴图** | 恢复 100% 大小与不透明 | `0` |
| **悬浮贴图** | 展开快捷菜单 | 右键点击 |

---

## 快速上手

### 环境要求
- **macOS 15+**（Apple Silicon / Intel）
- **Rust** 工具链（Edition 2024）

### 本地运行
```bash
git clone https://github.com/hengistchan/captr.git
cd captr

# 启动菜单栏应用
cargo run -p captr-app
```

### 一键打包独立 `.app`
```bash
# 生成 target/bundle/Captr.app（内置 LSUIElement 配置与本地签名）
./scripts/bundle-macos.sh
```

> **关于隐私权限**：首次截图时仅需授予**屏幕录制**权限即可使用全部核心功能与窗口吸附；**辅助功能**权限完全按需开启，未授权时会自动静默降级为窗口级吸附。

---

## 架构概览

Captr 采用严格的单向 Crate 依赖边界，确保核心领域逻辑零 OS/UI 依赖、100% 可单测，同时方便社区贡献跨平台后端：

```text
crates/
├── core/       # 纯 Rust 领域逻辑（坐标换算、智能吸附、矢量标注与模糊、OCR/贴图状态机、防遮挡布局）
├── platform/   # 跨平台 Trait 抽象与 macOS 15+ 实现（ScreenCaptureKit / objc2 / Apple Vision）
└── app/        # 基于 gpui-kit 的 GPUI 视图与编排（支持可选 `gpui-fast` feature）
scripts/
└── bundle-macos.sh
```

```bash
# 运行全部单元测试与 Metal 离屏视觉 E2E 测试
cargo test --workspace

# 格式化与严格 Clippy 检查
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

欢迎共建 **Windows** / **Linux** 后端！所有系统能力均收敛在 `crates/platform/src/traits.rs` 中，详见 [CONTRIBUTING.md](./CONTRIBUTING.md) 与 [AGENTS.md](./AGENTS.md)。

---

## 开源协议

采用 [MIT](./LICENSE-MIT) 与 [Apache-2.0](./LICENSE-APACHE) 双许可协议，可任选其一使用。
