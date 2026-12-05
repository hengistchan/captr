//! Persistent user settings store and native macOS-style Preferences window
//! (centered icon toolbar tabs + right-aligned two-column form grid).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use captr_core::settings::{
    AppSettings, CaptureHotkeyPreset, LanguagePreference, SaveLocation, ThemePreference,
};
use captr_platform::{PermissionStatus, PlatformServices};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::theme::{ActiveTheme, Theme, ThemeMode};
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, ClickEvent, Context, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    point, px, rgba, size, svg,
};

use crate::i18n::{
    Strings, fmt_hotkey_failed, fmt_hotkey_updated, fmt_save_updated, resolve_language, strings,
};

/// Active top-toolbar tab in [`PreferencesView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreferencesTab {
    /// Capture shortcut, save location, appearance, and language.
    #[default]
    General,
    /// Progressive macOS Screen Recording and Accessibility permissions.
    Permissions,
    /// Visual keycap reference for Overlay and Smart Pin shortcuts.
    Shortcuts,
}

/// Thread-safe, disk-backed settings container shared across overlay, Smart Pin,
/// and Preferences views.
#[derive(Clone)]
pub struct SharedSettings {
    inner: Arc<RwLock<AppSettings>>,
    path: Option<PathBuf>,
}

impl Default for SharedSettings {
    fn default() -> Self {
        Self::in_memory(AppSettings::default())
    }
}

impl SharedSettings {
    /// Creates an in-memory settings store (ideal for tests).
    #[must_use]
    pub fn in_memory(settings: AppSettings) -> Self {
        Self {
            inner: Arc::new(RwLock::new(settings)),
            path: None,
        }
    }

    /// Loads persisted settings from the default user config path, falling back
    /// cleanly to [`AppSettings::default`] if the file does not exist yet.
    #[must_use]
    pub fn load_default() -> Self {
        let path = default_config_path();
        let loaded = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|raw| AppSettings::from_config_string(&raw))
            .unwrap_or_default();
        Self {
            inner: Arc::new(RwLock::new(loaded)),
            path,
        }
    }

    /// Returns a copy of the current [`AppSettings`].
    #[must_use]
    pub fn get(&self) -> AppSettings {
        self.inner.read().map(|g| *g).unwrap_or_default()
    }

    /// Mutates settings and persists them to disk if backed by a file path.
    pub fn update(&self, f: impl FnOnce(&mut AppSettings)) -> AppSettings {
        let updated = match self.inner.write() {
            Ok(mut guard) => {
                f(&mut guard);
                *guard
            }
            Err(_) => return self.get(),
        };
        if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(err) = std::fs::write(path, updated.to_config_string()) {
                tracing::warn!(error = %err, path = %path.display(), "failed to persist Captr settings");
            }
        }
        updated
    }

    /// Resolves the active destination directory for saved PNG screenshots.
    #[must_use]
    pub fn save_directory(&self) -> PathBuf {
        let loc = self.get().save_location;
        if let Ok(home) = std::env::var("HOME") {
            let dir = PathBuf::from(home).join(loc.home_subdir());
            if dir.is_dir() {
                return dir;
            }
        }
        PathBuf::from(".")
    }
}

fn default_config_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    #[cfg(target_os = "macos")]
    {
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Captr")
                .join("settings.conf"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("captr")
                .join("settings.conf"),
        )
    }
}

/// Applies a [`ThemePreference`] to `gpui-component`'s global [`Theme`].
pub fn apply_theme_preference(pref: ThemePreference, window: Option<&mut Window>, cx: &mut App) {
    let mode = match pref {
        ThemePreference::Dark | ThemePreference::System => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
    };
    Theme::change(mode, window, cx);
}

/// Ensures at most one Preferences window is open at a time.
#[derive(Clone, Default)]
pub struct PreferencesWindowRegistry {
    handle: Arc<Mutex<Option<AnyWindowHandle>>>,
}

impl PreferencesWindowRegistry {
    /// Opens the Preferences window or focuses the existing one.
    pub fn open_or_focus(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        cx: &mut App,
    ) {
        if let Ok(guard) = self.handle.lock()
            && let Some(existing) = *guard
            && existing
                .update(cx, |_, window, _| {
                    window.activate_window();
                })
                .is_ok()
        {
            return;
        }

        let lang = resolve_language(settings.get().language);
        let t = strings(lang);
        let reg = self.clone();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(560.0), px(430.0)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some(t.prefs_window_title.into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.0), px(12.0))),
            }),
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: true,
            ..WindowOptions::default()
        };

        match cx.open_window(options, |window, cx| {
            apply_theme_preference(settings.get().theme, Some(window), cx);
            cx.new(|cx| PreferencesView::new(settings, services, reg.clone(), window, cx))
        }) {
            Ok(handle) => {
                if let Ok(mut guard) = self.handle.lock() {
                    *guard = Some(handle.into());
                }
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to open Preferences window");
            }
        }
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.handle.lock() {
            *guard = None;
        }
    }
}

/// Native macOS-style Preferences view (centered icon toolbar + two-column form).
pub struct PreferencesView {
    settings: SharedSettings,
    services: PlatformServices,
    registry: PreferencesWindowRegistry,
    active_tab: PreferencesTab,
    focus_handle: FocusHandle,
    status_note: Option<String>,
}

impl Drop for PreferencesView {
    fn drop(&mut self) {
        self.registry.clear();
    }
}

impl PreferencesView {
    /// Creates a new [`PreferencesView`].
    pub fn new(
        settings: SharedSettings,
        services: PlatformServices,
        registry: PreferencesWindowRegistry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Self {
            settings,
            services,
            registry,
            active_tab: PreferencesTab::General,
            focus_handle,
            status_note: None,
        }
    }

    /// Switches the active toolbar tab.
    pub fn select_tab(&mut self, tab: PreferencesTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.status_note = None;
            cx.notify();
        }
    }

    fn select_hotkey(&mut self, preset: CaptureHotkeyPreset, cx: &mut Context<Self>) {
        let lang = resolve_language(self.settings.get().language);
        match self.services.overlay.set_capture_hotkey(preset) {
            Ok(()) => {
                self.settings.update(|s| s.capture_hotkey = preset);
                self.status_note = Some(fmt_hotkey_updated(lang, preset.display_label()));
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to register selected capture hotkey");
                self.status_note = Some(fmt_hotkey_failed(lang, preset.display_label()));
            }
        }
        cx.notify();
    }

    fn select_save_location(&mut self, loc: SaveLocation, cx: &mut Context<Self>) {
        let lang = resolve_language(self.settings.get().language);
        self.settings.update(|s| s.save_location = loc);
        self.status_note = Some(fmt_save_updated(lang, loc.home_subdir()));
        cx.notify();
    }

    fn select_theme(&mut self, pref: ThemePreference, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.update(|s| s.theme = pref);
        apply_theme_preference(pref, Some(window), cx);
        cx.notify();
    }

    fn select_language(
        &mut self,
        pref: LanguagePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.update(|s| s.language = pref);
        let resolved = resolve_language(pref);
        let _ = self.services.overlay.set_shell_language(resolved);
        window.set_window_title(strings(resolved).prefs_window_title);
        self.status_note = None;
        cx.notify();
    }

    fn toggle_ui_element_snap(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let t = strings(resolve_language(self.settings.get().language));
        self.settings.update(|s| s.ui_element_snap = enabled);
        if enabled && self.services.permissions.accessibility_status() != PermissionStatus::Granted
        {
            self.status_note = Some(t.note_ax_needed.to_string());
        } else {
            self.status_note = Some(
                if enabled {
                    t.note_ui_snap_on
                } else {
                    t.note_ui_snap_off
                }
                .to_string(),
            );
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, _cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        if key == "escape" || (cmd && key == "w") {
            window.remove_window();
        }
    }

    fn render_general_tab(
        &self,
        current: AppSettings,
        t: &'static Strings,
        p: NativePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut hotkey_seg = mac_segmented_track(p);
        for (idx, preset) in CaptureHotkeyPreset::all().iter().copied().enumerate() {
            let active = current.capture_hotkey == preset;
            hotkey_seg = hotkey_seg.child(mac_segment(
                ("hotkey", idx),
                preset.display_label(),
                active,
                p,
                cx.listener(move |this, _, _, cx| this.select_hotkey(preset, cx)),
            ));
        }

        let mut save_seg = mac_segmented_track(p);
        for (idx, loc) in SaveLocation::all().iter().copied().enumerate() {
            let active = current.save_location == loc;
            save_seg = save_seg.child(mac_segment(
                ("save-loc", idx),
                t.save_location_label(loc),
                active,
                p,
                cx.listener(move |this, _, _, cx| this.select_save_location(loc, cx)),
            ));
        }

        let mut theme_seg = mac_segmented_track(p);
        for (idx, pref) in ThemePreference::all().iter().copied().enumerate() {
            let active = current.theme == pref;
            theme_seg = theme_seg.child(mac_segment(
                ("theme-pref", idx),
                t.theme_label(pref),
                active,
                p,
                cx.listener(move |this, _, window, cx| this.select_theme(pref, window, cx)),
            ));
        }

        let mut lang_seg = mac_segmented_track(p);
        for (idx, pref) in LanguagePreference::all().iter().copied().enumerate() {
            let active = current.language == pref;
            lang_seg = lang_seg.child(mac_segment(
                ("lang-pref", idx),
                t.language_label(pref),
                active,
                p,
                cx.listener(move |this, _, window, cx| this.select_language(pref, window, cx)),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(form_row(
                t.capture_shortcut,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(5.0))
                    .child(hotkey_seg)
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .child(t.capture_shortcut_desc),
                    ),
                p,
            ))
            .child(form_row(
                t.save_location,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(5.0))
                    .child(save_seg)
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .child(t.save_location_desc),
                    ),
                p,
            ))
            .child(form_row(
                t.appearance,
                div().flex().items_start().child(theme_seg),
                p,
            ))
            .child(form_row(
                t.language,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(5.0))
                    .child(lang_seg)
                    .child(div().text_xs().text_color(p.muted).child(t.language_desc)),
                p,
            ))
    }

    fn render_permissions_tab(
        &self,
        current: AppSettings,
        t: &'static Strings,
        p: NativePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let screen_ok =
            self.services.permissions.screen_recording_status() == PermissionStatus::Granted;
        let ax_ok = self.services.permissions.accessibility_status() == PermissionStatus::Granted;

        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(form_row(
                t.screen_recording,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(status_dot_row(
                                if screen_ok {
                                    t.badge_granted
                                } else {
                                    t.badge_required
                                },
                                screen_ok,
                                p,
                            ))
                            .child(mac_push_button(
                                "req-screen-recording",
                                if screen_ok {
                                    t.btn_refresh
                                } else {
                                    t.btn_grant
                                },
                                false,
                                p,
                                cx.listener(|this, _, _, cx| {
                                    if this.services.permissions.screen_recording_status()
                                        != PermissionStatus::Granted
                                    {
                                        let _ =
                                            this.services.permissions.request_screen_recording();
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .child(t.screen_recording_desc),
                    ),
                p,
            ))
            .child(form_row(
                t.ui_element_snap,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        Switch::new("toggle-ui-snap")
                                            .checked(current.ui_element_snap)
                                            .on_click(cx.listener(
                                                |this, checked: &bool, _, cx| {
                                                    this.toggle_ui_element_snap(*checked, cx);
                                                },
                                            )),
                                    )
                                    .child(status_dot_row(
                                        if ax_ok {
                                            t.badge_granted
                                        } else {
                                            t.badge_opt_in
                                        },
                                        ax_ok,
                                        p,
                                    )),
                            )
                            .child(if current.ui_element_snap && !ax_ok {
                                div().child(mac_push_button(
                                    "grant-ax",
                                    t.btn_grant_ax,
                                    true,
                                    p,
                                    cx.listener(|this, _, _, cx| {
                                        let t =
                                            strings(resolve_language(this.settings.get().language));
                                        let _ = this.services.permissions.request_accessibility();
                                        this.status_note = Some(t.note_ax_prompted.to_string());
                                        cx.notify();
                                    }),
                                ))
                            } else {
                                div()
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .child(t.ui_element_snap_desc),
                    ),
                p,
            ));

        if current.ui_element_snap && !ax_ok {
            col = col.child(form_row(
                "",
                div()
                    .text_xs()
                    .text_color(rgba(0xD97706FF))
                    .child(t.ax_needed_hint),
                p,
            ));
        }

        col
    }

    fn render_shortcuts_tab(&self, t: &'static Strings, p: NativePalette) -> impl IntoElement {
        div()
            .flex()
            .gap(px(28.0))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .pb(px(2.0))
                            .child(t.shortcuts_capture_group),
                    )
                    .child(shortcut_item(t.sc_ocr, &["O"], p))
                    .child(shortcut_item(t.sc_pin, &["P"], p))
                    .child(shortcut_item(t.sc_color, &["C"], p))
                    .child(shortcut_item(t.sc_copy, &["⌘", "C"], p))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], p))
                    .child(shortcut_item(t.sc_undo, &["⌘", "Z"], p))
                    .child(shortcut_item(t.sc_exit, &["Esc"], p)),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .pb(px(2.0))
                            .child(t.shortcuts_pin_group),
                    )
                    .child(shortcut_item(t.sc_pin_zoom, &["Scroll"], p))
                    .child(shortcut_item(t.sc_pin_opacity, &["⌘", "Scroll"], p))
                    .child(shortcut_item(t.sc_pin_pass, &["⌘", "T"], p))
                    .child(shortcut_item(t.sc_pin_reset, &["0"], p))
                    .child(shortcut_item(t.sc_pin_menu, &["Right-Click"], p))
                    .child(shortcut_item(t.sc_exit, &["Esc"], p)),
            )
    }
}

impl Focusable for PreferencesView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[derive(Clone, Copy)]
struct NativePalette {
    bg: Hsla,
    toolbar_bg: Hsla,
    tab_active_bg: Hsla,
    accent: Hsla,
    fg: Hsla,
    muted: Hsla,
    divider: Hsla,
    track_bg: Hsla,
    thumb_bg: Hsla,
    thumb_border: Hsla,
    btn_bg: Hsla,
    btn_hover: Hsla,
}

impl Render for PreferencesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.settings.get();
        let lang = resolve_language(current.language);
        let t = strings(lang);

        let is_dark = cx.theme().is_dark();
        let p = if is_dark {
            NativePalette {
                bg: rgba(0x1E1E1EFF).into(),
                toolbar_bg: rgba(0x252527FF).into(),
                tab_active_bg: rgba(0xFFFFFF14).into(),
                accent: rgba(0x38BDF8FF).into(),
                fg: rgba(0xF3F4F6FF).into(),
                muted: rgba(0x9CA3AFFF).into(),
                divider: rgba(0xFFFFFF18).into(),
                track_bg: rgba(0x00000044).into(),
                thumb_bg: rgba(0x3F3F46FF).into(),
                thumb_border: rgba(0xFFFFFF1A).into(),
                btn_bg: rgba(0xFFFFFF14).into(),
                btn_hover: rgba(0xFFFFFF22).into(),
            }
        } else {
            NativePalette {
                bg: rgba(0xFFFFFFFF).into(),
                toolbar_bg: rgba(0xF6F6F6FF).into(),
                tab_active_bg: rgba(0x0000000D).into(),
                accent: rgba(0x007AFFFF).into(),
                fg: rgba(0x1D1D1FFF).into(),
                muted: rgba(0x6E6E73FF).into(),
                divider: rgba(0x00000014).into(),
                track_bg: rgba(0x0000000D).into(),
                thumb_bg: rgba(0xFFFFFFFF).into(),
                thumb_border: rgba(0x0000001A).into(),
                btn_bg: rgba(0x0000000D).into(),
                btn_hover: rgba(0x00000017).into(),
            }
        };

        // Top macOS toolbar: centered window title + centered icon-above-label tabs.
        let toolbar = div()
            .w_full()
            .bg(p.toolbar_bg)
            .pt(px(10.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .border_b_1()
            .border_color(p.divider)
            .child(div().text_sm().text_color(p.fg).child(format!(
                "{}  v{}",
                t.prefs_window_title,
                env!("CARGO_PKG_VERSION")
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(toolbar_tab(
                        "tab-general",
                        "icons/sliders-horizontal.svg",
                        t.nav_general,
                        self.active_tab == PreferencesTab::General,
                        p,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::General, cx);
                        }),
                    ))
                    .child(toolbar_tab(
                        "tab-permissions",
                        "icons/shield-check.svg",
                        t.nav_permissions,
                        self.active_tab == PreferencesTab::Permissions,
                        p,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Permissions, cx);
                        }),
                    ))
                    .child(toolbar_tab(
                        "tab-shortcuts",
                        "icons/keyboard.svg",
                        t.nav_shortcuts,
                        self.active_tab == PreferencesTab::Shortcuts,
                        p,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Shortcuts, cx);
                        }),
                    )),
            );

        let mut body = div()
            .flex_1()
            .w_full()
            .px(px(28.0))
            .py(px(24.0))
            .flex()
            .flex_col()
            .justify_between();

        let tab_content = match self.active_tab {
            PreferencesTab::General => div().child(self.render_general_tab(current, t, p, cx)),
            PreferencesTab::Permissions => {
                div().child(self.render_permissions_tab(current, t, p, cx))
            }
            PreferencesTab::Shortcuts => div().child(self.render_shortcuts_tab(t, p)),
        };

        body = body.child(tab_content);

        if let Some(note) = &self.status_note {
            body = body.child(
                div()
                    .pt(px(8.0))
                    .text_xs()
                    .text_color(p.muted)
                    .child(note.clone()),
            );
        }

        div()
            .id("captr-preferences-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(p.bg)
            .text_color(p.fg)
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(body)
    }
}

fn toolbar_tab(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    active: bool,
    p: NativePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fg = if active { p.accent } else { p.muted };
    div()
        .id(id)
        .min_w(px(74.0))
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .bg(if active {
            p.tab_active_bg
        } else {
            rgba(0x00000000).into()
        })
        .hover(|s| if active { s } else { s.bg(p.tab_active_bg) })
        .cursor_pointer()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(3.0))
        .on_click(on_click)
        .child(svg().path(icon_path).size(px(18.0)).text_color(fg))
        .child(div().text_xs().text_color(fg).child(label))
}

fn form_row(label: &'static str, content: impl IntoElement, p: NativePalette) -> impl IntoElement {
    let label_text = if label.is_empty() {
        String::new()
    } else {
        format!("{label}:")
    };
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(px(14.0))
        .child(
            div()
                .w(px(136.0))
                .pt(px(5.0))
                .flex()
                .justify_end()
                .text_sm()
                .text_color(p.fg)
                .child(label_text),
        )
        .child(div().flex_1().child(content))
}

fn mac_segmented_track(p: NativePalette) -> gpui_kit::Div {
    div()
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(p.track_bg)
        .flex()
        .items_center()
        .gap(px(2.0))
}

fn mac_segment(
    id: (&'static str, usize),
    label: &'static str,
    active: bool,
    p: NativePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .text_xs()
        .bg(if active {
            p.thumb_bg
        } else {
            rgba(0x00000000).into()
        })
        .border_1()
        .border_color(if active {
            p.thumb_border
        } else {
            rgba(0x00000000).into()
        })
        .text_color(if active { p.fg } else { p.muted })
        .hover(|s| if active { s } else { s.text_color(p.fg) })
        .on_click(on_click)
        .child(label)
}

fn mac_push_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    p: NativePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .text_xs()
        .bg(if primary { p.accent } else { p.btn_bg })
        .hover(|s| if primary { s } else { s.bg(p.btn_hover) })
        .text_color(if primary {
            rgba(0xFFFFFFFF).into()
        } else {
            p.fg
        })
        .on_click(on_click)
        .child(label)
}

fn status_dot_row(label: &'static str, ok: bool, p: NativePalette) -> impl IntoElement {
    let dot_color = if ok {
        rgba(0x22C55EFF)
    } else {
        rgba(0x9CA3AFFF)
    };
    div()
        .flex()
        .items_center()
        .gap(px(7.0))
        .child(div().w(px(8.0)).h(px(8.0)).rounded(px(4.0)).bg(dot_color))
        .child(div().text_sm().text_color(p.fg).child(label))
}

fn shortcut_item(label: &'static str, keys: &[&'static str], p: NativePalette) -> impl IntoElement {
    let mut keycaps = div().flex().items_center().gap(px(3.0));
    for &key in keys {
        keycaps = keycaps.child(
            div()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .bg(p.track_bg)
                .border_1()
                .border_color(p.thumb_border)
                .text_xs()
                .text_color(p.fg)
                .child(key),
        );
    }

    div()
        .w_full()
        .py(px(2.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(div().text_xs().text_color(p.fg).child(label))
        .child(keycaps)
}
