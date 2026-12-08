//! Compile-time checked multi-language UI string catalog (`English` and
//! `简体中文`), resolved from [`LanguagePreference`] and the host OS locale.

use std::sync::OnceLock;

use captr_core::settings::{
    LanguagePreference, ResolvedLanguage, SaveLocation, ThemePreference, ToolbarToolId,
};

static SYSTEM_LOCALE: OnceLock<Option<String>> = OnceLock::new();

/// Resolves a [`LanguagePreference`] using the host machine's native preferred
/// language (`NSLocale::preferredLanguages` on macOS, falling back to `LC_ALL` / `LANG`).
#[must_use]
pub fn resolve_language(pref: LanguagePreference) -> ResolvedLanguage {
    let locale = SYSTEM_LOCALE.get_or_init(captr_platform::system_locale);
    pref.resolve_with_locale(locale.as_deref())
}

/// Complete set of user-facing strings for a single [`ResolvedLanguage`].
#[derive(Debug, Clone, Copy)]
pub struct Strings {
    // Preferences window
    pub prefs_window_title: &'static str,
    pub prefs_subtitle: &'static str,
    pub nav_general: &'static str,
    pub nav_toolbar: &'static str,
    pub nav_permissions: &'static str,
    pub nav_shortcuts: &'static str,
    pub nav_general_desc: &'static str,
    pub nav_toolbar_desc: &'static str,
    pub nav_permissions_desc: &'static str,
    pub nav_shortcuts_desc: &'static str,
    pub btn_reset_default: &'static str,
    pub capture_shortcut: &'static str,
    pub capture_shortcut_desc: &'static str,
    pub save_location: &'static str,
    pub save_location_desc: &'static str,
    pub appearance: &'static str,
    pub appearance_desc: &'static str,
    pub language: &'static str,
    pub language_desc: &'static str,
    pub version_label: &'static str,
    pub colon: &'static str,
    pub btn_choose_dir: &'static str,
    pub status_up_to_date: &'static str,
    pub lang_system: &'static str,
    pub lang_en: &'static str,
    pub lang_zh_cn: &'static str,
    pub theme_dark: &'static str,
    pub theme_light: &'static str,
    pub theme_system: &'static str,
    pub save_desktop: &'static str,
    pub save_pictures: &'static str,
    pub save_downloads: &'static str,
    pub screen_recording: &'static str,
    pub screen_recording_desc: &'static str,
    pub ui_element_snap: &'static str,
    pub ui_element_snap_desc: &'static str,
    pub badge_granted: &'static str,
    pub badge_required: &'static str,
    pub badge_opt_in: &'static str,
    pub btn_refresh: &'static str,
    pub btn_grant: &'static str,
    pub ax_needed_hint: &'static str,
    pub btn_grant_ax: &'static str,
    pub shortcuts_capture_group: &'static str,
    pub shortcuts_pin_group: &'static str,
    pub sc_ocr: &'static str,
    pub sc_pin: &'static str,
    pub sc_color: &'static str,
    pub sc_copy: &'static str,
    pub sc_save: &'static str,
    pub sc_tools: &'static str,
    pub sc_undo: &'static str,
    pub sc_exit: &'static str,
    pub sc_pin_zoom: &'static str,
    pub scroll_too_fast: &'static str,
    pub sc_pin_opacity: &'static str,
    pub sc_pin_reset: &'static str,
    pub sc_pin_menu: &'static str,
    pub note_ax_needed: &'static str,
    pub note_ui_snap_on: &'static str,
    pub note_ui_snap_off: &'static str,
    pub note_ax_prompted: &'static str,

    // Inline overlay toolbar & toasts
    pub tb_ocr: &'static str,
    pub tb_pin: &'static str,
    pub tb_save: &'static str,
    pub tb_copy: &'static str,
    pub tb_copy_text: &'static str,
    pub tb_mosaic_pixel: &'static str,
    pub tb_mosaic_blur: &'static str,
    pub tb_mosaic_area: &'static str,
    pub tb_mosaic_brush: &'static str,
    pub tip_arrow: &'static str,
    pub tip_rect: &'static str,
    pub tip_ellipse: &'static str,
    pub tip_line: &'static str,
    pub tip_pen: &'static str,
    pub tip_highlighter: &'static str,
    pub tip_mosaic: &'static str,
    pub tip_spotlight: &'static str,
    pub tip_numbered: &'static str,
    pub tip_text: &'static str,
    pub text_placeholder: &'static str,
    pub tip_undo: &'static str,
    pub tip_redo: &'static str,
    pub tip_ocr: &'static str,
    pub tip_scroll: &'static str,
    pub tip_pin: &'static str,
    pub tip_save: &'static str,
    pub tip_copy: &'static str,
    pub tip_size_small: &'static str,
    pub tip_size_medium: &'static str,
    pub tip_size_large: &'static str,
    pub tip_fill_none: &'static str,
    pub tip_fill_translucent: &'static str,
    pub tip_fill_solid: &'static str,
    pub tip_dim_light: &'static str,
    pub tip_dim_medium: &'static str,
    pub tip_dim_dark: &'static str,
    pub toast_recognizing: &'static str,
    pub toast_no_text: &'static str,
    pub toast_ocr_failed: &'static str,

    // Smart Pin toasts
    pub pin_ocr_loading: &'static str,
    pub pin_no_text: &'static str,
    pub pin_copied_image: &'static str,

    // Screen Recording
    pub record_shortcut: &'static str,
    pub record_shortcut_desc: &'static str,
    pub rec_start: &'static str,
    pub rec_stop: &'static str,
    pub rec_cancel: &'static str,
    pub rec_sys_audio: &'static str,
    pub rec_mic: &'static str,
    pub rec_mic_denied: &'static str,
    pub rec_saving: &'static str,
    pub rec_preview_title: &'static str,
    pub rec_preview_loading: &'static str,
    pub rec_preview_ready: &'static str,
    pub rec_play: &'static str,
    pub rec_pause: &'static str,
    pub rec_open_player: &'static str,
    pub rec_discard: &'static str,
    pub rec_copy_file: &'static str,
    pub rec_save_local: &'static str,
    pub rec_click_highlight: &'static str,
    pub rec_keystrokes: &'static str,
    pub rec_keystrokes_denied: &'static str,
    pub rec_trimming: &'static str,
    pub rec_trim_reset: &'static str,

    // Launch at Login & Updates
    pub launch_at_login: &'static str,
    pub launch_at_login_desc: &'static str,
    pub updates_label: &'static str,
    pub btn_check_updates: &'static str,
    pub updates_checking: &'static str,
    pub updates_up_to_date: &'static str,
    pub btn_copy_brew: &'static str,
    pub btn_open_release: &'static str,
    pub updates_brew_copied: &'static str,
    pub diagnostics_label: &'static str,
    pub diagnostics_desc: &'static str,
    pub btn_export_logs: &'static str,
    pub logs_exported: &'static str,
    pub hotkey_press_prompt: &'static str,
    pub hotkey_click_to_record: &'static str,
    pub hotkey_need_modifier: &'static str,
    pub hotkey_unsupported_key: &'static str,
    pub hotkey_reset: &'static str,
}

const EN: Strings = Strings {
    prefs_window_title: "Captr Preferences",
    prefs_subtitle: "Fast desktop screenshot & OCR",
    nav_general: "General",
    nav_toolbar: "Toolbar",
    nav_permissions: "Permissions",
    nav_shortcuts: "Shortcuts",
    nav_general_desc: "Capture shortcut, save destination, theme, and language",
    nav_toolbar_desc: "Show, hide, and reorder inline annotation tools",
    nav_permissions_desc: "Progressive macOS privacy permissions & Smart Snap",
    nav_shortcuts_desc: "Keyboard and mouse gestures for Overlay and Smart Pin",
    btn_reset_default: "Reset Default",
    capture_shortcut: "Capture Shortcut",
    capture_shortcut_desc: "Global hotkey to freeze all active displays",
    save_location: "Save Location",
    save_location_desc: "Default folder for PNG exports",
    appearance: "Appearance",
    appearance_desc: "Theme for Preferences chrome",
    language: "Language",
    language_desc: "Display language (System follows macOS)",
    version_label: "Version",
    colon: ":",
    btn_choose_dir: "Choose…",
    status_up_to_date: "Up to date",
    lang_system: "System",
    lang_en: "English",
    lang_zh_cn: "简体中文",
    theme_dark: "Dark",
    theme_light: "Light",
    theme_system: "Auto",
    save_desktop: "Desktop",
    save_pictures: "Pictures",
    save_downloads: "Downloads",
    screen_recording: "Screen Recording",
    screen_recording_desc: "Required for ScreenCaptureKit & window snap (relaunch Captr after granting)",
    ui_element_snap: "UI-Element Smart Snap",
    ui_element_snap_desc: "Optional AXUIElement control snap (degrades cleanly)",
    badge_granted: "Granted",
    badge_required: "Required",
    badge_opt_in: "Opt-in",
    btn_refresh: "Refresh",
    btn_grant: "Grant",
    ax_needed_hint: "Accessibility permission is needed for UI-element snap.",
    btn_grant_ax: "Grant Accessibility",
    shortcuts_capture_group: "Capture Overlay",
    shortcuts_pin_group: "Smart Pin",
    sc_ocr: "In-selection OCR",
    sc_pin: "Pin to screen",
    sc_color: "Copy pixel HEX",
    sc_copy: "Copy image / text",
    sc_save: "Save PNG",
    sc_tools: "Switch annotation tools",
    sc_undo: "Undo annotation",
    sc_exit: "Exit mode / cancel",
    sc_pin_zoom: "Zoom pin (pinch / scroll / edge)",
    scroll_too_fast: "Scroll slower",
    sc_pin_opacity: "Adjust opacity",
    sc_pin_reset: "Reset 100% scale & alpha",
    sc_pin_menu: "Open actions menu",
    note_ax_needed: "Grant Accessibility permission below to activate UI-element Smart Snap",
    note_ui_snap_on: "UI-element Smart Snap enabled",
    note_ui_snap_off: "Using fast window-level Smart Snap",
    note_ax_prompted: "Opened System Settings → Accessibility (re-toggle if rebuilt)",

    tb_ocr: "OCR",
    tb_pin: "Pin",
    tb_save: "Save",
    tb_copy: "Copy",
    tb_copy_text: "Copy Text",
    tb_mosaic_pixel: "Pixel",
    tb_mosaic_blur: "Blur",
    tb_mosaic_area: "Area",
    tb_mosaic_brush: "Brush",
    tip_arrow: "Arrow (A)",
    tip_rect: "Rectangle (R)",
    tip_ellipse: "Ellipse (E)",
    tip_line: "Line (L)",
    tip_pen: "Pen (D)",
    tip_highlighter: "Highlighter (H)",
    tip_mosaic: "Mosaic / Blur (M)",
    tip_spotlight: "Spotlight (S)",
    tip_numbered: "Numbered Step (N)",
    tip_text: "Text (T)",
    text_placeholder: "Type text…",
    tip_undo: "Undo (⌘Z)",
    tip_redo: "Redo (⇧⌘Z)",
    tip_ocr: "OCR Text (O)",
    tip_scroll: "Scroll Capture (G)",
    tip_pin: "Pin to Screen (P)",
    tip_save: "Save PNG (⌘S)",
    tip_copy: "Copy (⏎ / ⌘C)",
    tip_size_small: "Small",
    tip_size_medium: "Medium",
    tip_size_large: "Large",
    tip_fill_none: "Outline",
    tip_fill_translucent: "Translucent Fill",
    tip_fill_solid: "Solid Fill",
    tip_dim_light: "Light Dim (35%)",
    tip_dim_medium: "Medium Dim (55%)",
    tip_dim_dark: "Dark Dim (75%)",
    toast_recognizing: "Recognizing text…",
    toast_no_text: "No text detected in selection",
    toast_ocr_failed: "OCR failed",

    pin_ocr_loading: "OCR…",
    pin_no_text: "No text detected",
    pin_copied_image: "Copied image",

    record_shortcut: "Record shortcut",
    record_shortcut_desc: "Global hotkey to start screen recording",
    rec_start: "Record",
    rec_stop: "Stop",
    rec_cancel: "Cancel recording (Esc)",
    rec_sys_audio: "System Audio",
    rec_mic: "Mic",
    rec_mic_denied: "Grant Microphone permission in System Settings",
    rec_saving: "Saving…",
    rec_preview_title: "Recording Preview",
    rec_preview_loading: "Loading preview…",
    rec_preview_ready: "Recording ready",
    rec_play: "Play",
    rec_pause: "Pause",
    rec_open_player: "Open in Player",
    rec_discard: "Discard",
    rec_copy_file: "Copy to Clipboard",
    rec_save_local: "Save to Disk",
    rec_click_highlight: "Clicks",
    rec_keystrokes: "Keys",
    rec_keystrokes_denied: "Grant Accessibility permission in System Settings for Keystroke HUD",
    rec_trimming: "Trimming…",
    rec_trim_reset: "Reset Trim",

    launch_at_login: "Launch at Login",
    launch_at_login_desc: "Start Captr automatically in the menu bar when you log in",
    updates_label: "Updates",
    btn_check_updates: "Check for Updates",
    updates_checking: "Checking…",
    updates_up_to_date: "You're up to date",
    btn_copy_brew: "Copy brew upgrade",
    btn_open_release: "Release Page",
    updates_brew_copied: "Copied `brew upgrade --cask captr`",
    diagnostics_label: "Diagnostics",
    diagnostics_desc: "Send anonymous crash & error reports (never screenshots, OCR text, or paths)",
    btn_export_logs: "Export Logs",
    logs_exported: "Diagnostic log exported",
    hotkey_press_prompt: "Press shortcut… (Esc to cancel)",
    hotkey_click_to_record: "Click to record",
    hotkey_need_modifier: "Include ⌘, ⌥, or ⌃ (or use F1–F12)",
    hotkey_unsupported_key: "Unsupported key for global shortcut",
    hotkey_reset: "Reset",
};

const ZH_CN: Strings = Strings {
    prefs_window_title: "Captr 偏好设置",
    prefs_subtitle: "极速原生截图、OCR 与悬浮贴图",
    nav_general: "通用",
    nav_toolbar: "工具栏",
    nav_permissions: "权限与吸附",
    nav_shortcuts: "快捷键",
    nav_general_desc: "全局截图快捷键、保存路径、外观主题与语言",
    nav_toolbar_desc: "自定义内联标注工具栏的显示、隐藏与排列顺序",
    nav_permissions_desc: "渐进式 macOS 隐私权限与智能吸附配置",
    nav_shortcuts_desc: "截图遮罩层与悬浮贴图的快捷操作一览",
    btn_reset_default: "恢复默认",
    capture_shortcut: "截图快捷键",
    capture_shortcut_desc: "全局触发并冻结当前所有显示器画面",
    save_location: "保存位置",
    save_location_desc: "保存 PNG 截图时的默认目录",
    appearance: "外观主题",
    appearance_desc: "偏好设置窗口的外观风格",
    language: "界面语言",
    language_desc: "默认跟随 macOS 系统首选语言",
    version_label: "版本",
    colon: "：",
    btn_choose_dir: "选择目录...",
    status_up_to_date: "已更新",
    lang_system: "跟随系统",
    lang_en: "English",
    lang_zh_cn: "简体中文",
    theme_dark: "深色",
    theme_light: "浅色",
    theme_system: "自动",
    save_desktop: "桌面",
    save_pictures: "图片",
    save_downloads: "下载",
    screen_recording: "屏幕录制权限",
    screen_recording_desc: "ScreenCaptureKit 截屏与窗口吸附所需（授权后需重启 Captr 生效）",
    ui_element_snap: "控件级智能吸附",
    ui_element_snap_desc: "可选 AXUIElement 控件吸附（未授权自动降级）",
    badge_granted: "已授权",
    badge_required: "必需",
    badge_opt_in: "按需开启",
    btn_refresh: "刷新",
    btn_grant: "授权",
    ax_needed_hint: "开启控件级吸附需要授予 macOS 辅助功能权限。",
    btn_grant_ax: "前往授权",
    shortcuts_capture_group: "截图遮罩",
    shortcuts_pin_group: "悬浮贴图",
    sc_ocr: "选区内离线 OCR",
    sc_pin: "贴图置顶",
    sc_color: "复制像素 HEX 色值",
    sc_copy: "复制图片 / 选中文字",
    sc_save: "保存为 PNG",
    sc_tools: "切换标注工具",
    sc_undo: "撤销标注",
    sc_exit: "退出模式 / 取消截图",
    sc_pin_zoom: "双指捏合 / 滚轮 / 拖边角缩放",
    scroll_too_fast: "请放慢滚动",
    sc_pin_opacity: "调节透明度",
    sc_pin_reset: "恢复 100% 大小与透明度",
    sc_pin_menu: "展开操作菜单",
    note_ax_needed: "请在下方授予「辅助功能」权限以启用控件级吸附",
    note_ui_snap_on: "已开启控件级智能吸附",
    note_ui_snap_off: "已切换为极速窗口级吸附",
    note_ax_prompted: "已打开「系统设置 → 辅助功能」（重新编译后需重新勾选并点击刷新）",

    tb_ocr: "OCR",
    tb_pin: "贴图",
    tb_save: "保存",
    tb_copy: "复制",
    tb_copy_text: "复制文字",
    tb_mosaic_pixel: "像素",
    tb_mosaic_blur: "模糊",
    tb_mosaic_area: "框选",
    tb_mosaic_brush: "涂抹",
    tip_arrow: "箭头 (A)",
    tip_rect: "矩形 (R)",
    tip_ellipse: "椭圆 (E)",
    tip_line: "直线 (L)",
    tip_pen: "画笔 (D)",
    tip_highlighter: "荧光笔 (H)",
    tip_mosaic: "马赛克 / 模糊 (M)",
    tip_spotlight: "聚光灯 (S)",
    tip_numbered: "序号标注 (N)",
    tip_text: "文字 (T)",
    text_placeholder: "输入文字…",
    tip_undo: "撤销 (⌘Z)",
    tip_redo: "重做 (⇧⌘Z)",
    tip_ocr: "识别文字 (O)",
    tip_scroll: "滚动长截图 (G)",
    tip_pin: "贴图置顶 (P)",
    tip_save: "保存 PNG (⌘S)",
    tip_copy: "复制 (⏎ / ⌘C)",
    tip_size_small: "小",
    tip_size_medium: "中",
    tip_size_large: "大",
    tip_fill_none: "仅描边",
    tip_fill_translucent: "半透明填充",
    tip_fill_solid: "实心填充",
    tip_dim_light: "轻度压暗 (35%)",
    tip_dim_medium: "中度压暗 (55%)",
    tip_dim_dark: "深度压暗 (75%)",
    toast_recognizing: "正在识别文字…",
    toast_no_text: "选区内未检测到文字",
    toast_ocr_failed: "OCR 识别失败",

    pin_ocr_loading: "识别中…",
    pin_no_text: "未检测到文字",
    pin_copied_image: "已复制图片",

    record_shortcut: "录屏快捷键",
    record_shortcut_desc: "随时唤起区域/窗口录屏的全局快捷键",
    rec_start: "开始录制",
    rec_stop: "停止",
    rec_cancel: "取消录制 (Esc)",
    rec_sys_audio: "系统音频",
    rec_mic: "麦克风",
    rec_mic_denied: "请在系统设置中授予麦克风权限",
    rec_saving: "正在保存…",
    rec_preview_title: "录屏预览",
    rec_preview_loading: "正在加载预览…",
    rec_preview_ready: "录制已完成",
    rec_play: "播放",
    rec_pause: "暂停",
    rec_open_player: "用播放器打开",
    rec_discard: "丢弃",
    rec_copy_file: "复制到剪贴板",
    rec_save_local: "保存到本地",
    rec_click_highlight: "点击高亮",
    rec_keystrokes: "按键回显",
    rec_keystrokes_denied: "请在系统设置中授予辅助功能权限以启用按键回显",
    rec_trimming: "正在裁剪…",
    rec_trim_reset: "重置裁剪",

    launch_at_login: "登录时启动",
    launch_at_login_desc: "开机登录后自动在菜单栏启动 Captr",
    updates_label: "软件更新",
    btn_check_updates: "检查更新",
    updates_checking: "正在检查…",
    updates_up_to_date: "已是最新版本",
    btn_copy_brew: "复制 brew 升级命令",
    btn_open_release: "打开发布页",
    updates_brew_copied: "已复制 `brew upgrade --cask captr`",
    diagnostics_label: "诊断与日志",
    diagnostics_desc: "发送匿名崩溃与错误日志（绝不上报截图、OCR 文字或个人路径）",
    btn_export_logs: "导出诊断日志",
    logs_exported: "诊断日志已导出",
    hotkey_press_prompt: "请按下快捷键…（Esc 取消）",
    hotkey_click_to_record: "点击录制",
    hotkey_need_modifier: "请包含 ⌘、⌥ 或 ⌃ 修饰键（或使用 F1–F12）",
    hotkey_unsupported_key: "该按键不支持设为全局快捷键",
    hotkey_reset: "重置",
};

/// Returns the static localized [`Strings`] table for `lang`.
#[must_use]
pub const fn strings(lang: ResolvedLanguage) -> &'static Strings {
    match lang {
        ResolvedLanguage::En => &EN,
        ResolvedLanguage::ZhCn => &ZH_CN,
    }
}

impl Strings {
    /// Localized label for a [`LanguagePreference`] option.
    #[must_use]
    pub const fn language_label(&self, pref: LanguagePreference) -> &'static str {
        match pref {
            LanguagePreference::System => self.lang_system,
            LanguagePreference::English => self.lang_en,
            LanguagePreference::SimplifiedChinese => self.lang_zh_cn,
        }
    }

    /// Localized label for a [`ThemePreference`] option.
    #[must_use]
    pub const fn theme_label(&self, pref: ThemePreference) -> &'static str {
        match pref {
            ThemePreference::Dark => self.theme_dark,
            ThemePreference::Light => self.theme_light,
            ThemePreference::System => self.theme_system,
        }
    }

    /// Localized label for a [`SaveLocation`] option.
    #[must_use]
    pub const fn save_location_label(&self, loc: SaveLocation) -> &'static str {
        match loc {
            SaveLocation::Desktop => self.save_desktop,
            SaveLocation::Pictures => self.save_pictures,
            SaveLocation::Downloads => self.save_downloads,
        }
    }
}

/// Formats localized `"Copy (N)"` button text.
#[must_use]
pub fn fmt_copy_count(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("Copy ({count})"),
        ResolvedLanguage::ZhCn => format!("复制 ({count})"),
    }
}

/// Formats localized `"N text blocks — drag to select, ⌘C to copy"`.
#[must_use]
pub fn fmt_ocr_ready(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("{count} text blocks — drag to select, ⌘C to copy"),
        ResolvedLanguage::ZhCn => format!("识别到 {count} 处文字 — 拖拽选字，⌘C 复制"),
    }
}

/// Formats localized compact Smart Pin OCR ready toast.
#[must_use]
pub fn fmt_pin_ocr_ready(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("{count} blocks · ⌘C"),
        ResolvedLanguage::ZhCn => format!("{count} 处文字 · ⌘C"),
    }
}

/// Formats localized `"Copied text (N blocks)"`.
#[must_use]
pub fn fmt_copied_text(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("Copied text ({count} blocks)"),
        ResolvedLanguage::ZhCn => format!("已复制文字（{count} 处）"),
    }
}

/// Formats localized `"Copied #RRGGBB"`.
#[must_use]
pub fn fmt_copied_hex(lang: ResolvedLanguage, hex: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Copied {hex}"),
        ResolvedLanguage::ZhCn => format!("已复制 {hex}"),
    }
}

/// Formats localized Smart Pin opacity toast.
#[must_use]
pub fn fmt_pin_opacity(lang: ResolvedLanguage, pct: u32) -> String {
    match lang {
        ResolvedLanguage::En => format!("{pct}% alpha"),
        ResolvedLanguage::ZhCn => format!("透明度 {pct}%"),
    }
}

/// Formats localized Preferences status note when capture shortcut changes.
#[must_use]
pub fn fmt_hotkey_updated(lang: ResolvedLanguage, label: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Capture shortcut updated to {label}"),
        ResolvedLanguage::ZhCn => format!("截图快捷键已更新为 {label}"),
    }
}

/// Formats localized Preferences status note when record shortcut changes.
#[must_use]
pub fn fmt_record_hotkey_updated(lang: ResolvedLanguage, label: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Record shortcut updated to {label}"),
        ResolvedLanguage::ZhCn => format!("录屏快捷键已更新为 {label}"),
    }
}

/// Formats localized Preferences status note when capture and record shortcuts collide.
#[must_use]
pub fn fmt_hotkey_conflict(lang: ResolvedLanguage, label: &str) -> String {
    match lang {
        ResolvedLanguage::En => {
            format!("{label} is already assigned to the other shortcut")
        }
        ResolvedLanguage::ZhCn => format!("{label} 已被另一项快捷键占用"),
    }
}

/// Formats localized Preferences status note when shortcut registration fails.
#[must_use]
pub fn fmt_hotkey_failed(lang: ResolvedLanguage, label: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Could not register {label} (may conflict with macOS)"),
        ResolvedLanguage::ZhCn => format!("无法注册 {label}（可能与系统快捷键冲突）"),
    }
}

/// Formats localized Preferences status note when save location changes.
#[must_use]
pub fn fmt_save_updated(lang: ResolvedLanguage, display_path: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Screenshots will save to {display_path}"),
        ResolvedLanguage::ZhCn => format!("截图将保存至 {display_path}"),
    }
}

impl Strings {
    /// Returns the localized tool name (with shortcut) for a [`ToolbarToolId`].
    #[must_use]
    pub const fn toolbar_tool_label(&self, tool: ToolbarToolId) -> &'static str {
        match tool {
            ToolbarToolId::Rectangle => self.tip_rect,
            ToolbarToolId::Ellipse => self.tip_ellipse,
            ToolbarToolId::Line => self.tip_line,
            ToolbarToolId::Arrow => self.tip_arrow,
            ToolbarToolId::Pen => self.tip_pen,
            ToolbarToolId::Highlighter => self.tip_highlighter,
            ToolbarToolId::Mosaic => self.tip_mosaic,
            ToolbarToolId::Spotlight => self.tip_spotlight,
            ToolbarToolId::Numbered => self.tip_numbered,
            ToolbarToolId::Text => self.tip_text,
        }
    }
}
