//! Persistent user settings store and native macOS-style Preferences window
//! (centered icon toolbar tabs + right-aligned two-column form grid + minimal footer).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use captr_core::settings::{
    AppSettings, Hotkey, HotkeyKey, HotkeyModifiers, LanguagePreference, ResolvedLanguage,
    SaveLocation, ThemePreference, ToolbarToolId,
};
use captr_platform::{
    PermissionStatus, PlatformServices, ReleaseUpdateInfo, check_for_update,
    open_file_in_default_app, open_url_in_browser,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::theme::{ActiveTheme, Theme, ThemeMode};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, ClickEvent, Context, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions, Render,
    StatefulInteractiveElement, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    point, px, rgba, size, svg,
};

use crate::i18n::{
    Strings, fmt_hotkey_conflict, fmt_hotkey_failed, fmt_hotkey_updated, fmt_record_hotkey_updated,
    fmt_save_updated, resolve_language, strings,
};

/// Active top-toolbar tab in [`PreferencesView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreferencesTab {
    /// Capture shortcut, save location, appearance, and language.
    #[default]
    General,
    /// Inline capture toolbar tool visibility and order.
    Toolbar,
    /// Progressive macOS Screen Recording and Accessibility permissions.
    Permissions,
    /// Visual keycap reference for Overlay and Smart Pin shortcuts.
    Shortcuts,
}

/// Writes `contents` to `path` atomically (temp file in the same directory + rename).
fn write_atomic(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

/// Thread-safe, disk-backed settings container shared across overlay, Smart Pin,
/// and Preferences views.
#[derive(Clone)]
pub struct SharedSettings {
    inner: Arc<RwLock<AppSettings>>,
    path: Option<PathBuf>,
    /// Monotonic revision of the latest requested write (latest-wins).
    revision: Arc<AtomicU64>,
    /// Serializes background writers so the file is never written concurrently.
    write_lock: Arc<Mutex<()>>,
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
            revision: Arc::default(),
            write_lock: Arc::default(),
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
            revision: Arc::default(),
            write_lock: Arc::default(),
        }
    }

    /// Returns a cloned snapshot of the current [`AppSettings`].
    #[must_use]
    pub fn get(&self) -> AppSettings {
        self.inner.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// Returns the monotonic revision incremented on every [`Self::update`].
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Mutates settings and persists them to disk if backed by a file path.
    pub fn update(&self, f: impl FnOnce(&mut AppSettings)) -> AppSettings {
        let updated = match self.inner.write() {
            Ok(mut guard) => {
                f(&mut guard);
                guard.clone()
            }
            Err(_) => return self.get(),
        };
        let rev = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(path) = &self.path {
            let contents = updated.to_config_string();
            let latest = Arc::clone(&self.revision);
            let lock = Arc::clone(&self.write_lock);
            let path = path.clone();
            // Persist off the UI thread; superseded writes are skipped and the
            // file is replaced atomically via a temp file + rename.
            std::thread::spawn(move || {
                let _guard = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if latest.load(Ordering::SeqCst) != rev {
                    return;
                }
                if let Err(err) = write_atomic(&path, &contents) {
                    tracing::warn!(error = %err, path = %path.display(), "failed to persist Captr settings");
                }
            });
        }
        updated
    }

    /// Resolves the active destination directory for saved PNG screenshots.
    #[must_use]
    pub fn save_directory(&self) -> PathBuf {
        let current = self.get();
        if let Some(custom) = current.custom_save_dir {
            let candidate = PathBuf::from(custom);
            if candidate.is_dir() {
                return candidate;
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let dir = PathBuf::from(home).join(current.save_location.home_subdir());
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
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::System => {
            if captr_platform::services::system_prefers_dark_mode() {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        }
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
        self.open_inner(settings, services, false, cx);
    }

    /// Opens or focuses the Preferences window and immediately checks GitHub
    /// Releases for a newer version.
    pub fn open_and_check_updates(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        cx: &mut App,
    ) {
        self.open_inner(settings, services, true, cx);
    }

    fn open_inner(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        trigger_update_check: bool,
        cx: &mut App,
    ) {
        if let Ok(guard) = self.handle.lock()
            && let Some(existing) = *guard
            && existing
                .update(cx, |root, window, cx| {
                    // Menu-bar (Accessory) apps stay behind the frontmost app
                    // unless the process is activated. `makeKeyAndOrderFront`
                    // alone does not raise an already-open Preferences window.
                    cx.activate(true);
                    window.activate_window();
                    if trigger_update_check && let Ok(view) = root.downcast::<PreferencesView>() {
                        view.update(cx, |prefs, cx| {
                            prefs.active_tab = PreferencesTab::General;
                            prefs.trigger_update_check(cx);
                        });
                    }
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
                size(px(640.0), px(576.0)),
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
            cx.new(|cx| {
                let mut view = PreferencesView::new(settings, services, reg.clone(), window, cx);
                if trigger_update_check {
                    view.trigger_update_check(cx);
                }
                view
            })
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyTarget {
    Capture,
    Record,
}

#[derive(Debug, Clone, Default)]
enum UpdateCheckState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseUpdateInfo),
    Failed(String),
}

/// Native macOS-style Preferences view (centered icon toolbar + two-column form + footer).
pub struct PreferencesView {
    settings: SharedSettings,
    services: PlatformServices,
    registry: PreferencesWindowRegistry,
    active_tab: PreferencesTab,
    save_menu_open: bool,
    recording_target: Option<HotkeyTarget>,
    focus_handle: FocusHandle,
    status_note: Option<String>,
    update_state: UpdateCheckState,
    launch_at_login_enabled: bool,
    cached_settings: AppSettings,
    cached_settings_rev: u64,
    screen_recording_granted: bool,
    accessibility_granted: bool,
}

impl Drop for PreferencesView {
    fn drop(&mut self) {
        if self.recording_target.is_some() {
            let _ = self.services.overlay.set_hotkeys_suspended(false);
        }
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
        let cached_settings = settings.get();
        let cached_settings_rev = settings.revision();
        let initial_note = if captr_platform::startup_hotkey_failed() {
            let lang = resolve_language(cached_settings.language);
            let label = cached_settings.capture_hotkey.display_label();
            Some(fmt_hotkey_failed(lang, &label))
        } else {
            None
        };
        let launch_at_login_enabled = services.launch_at_login.is_enabled();
        let screen_recording_granted =
            services.permissions.screen_recording_status() == PermissionStatus::Granted;
        let accessibility_granted =
            services.permissions.accessibility_status() == PermissionStatus::Granted;
        Self {
            settings,
            services,
            registry,
            active_tab: PreferencesTab::General,
            save_menu_open: false,
            recording_target: None,
            focus_handle,
            status_note: initial_note,
            update_state: UpdateCheckState::Idle,
            launch_at_login_enabled,
            cached_settings,
            cached_settings_rev,
            screen_recording_granted,
            accessibility_granted,
        }
    }

    fn refresh_permission_statuses(&mut self) {
        self.screen_recording_granted =
            self.services.permissions.screen_recording_status() == PermissionStatus::Granted;
        self.accessibility_granted =
            self.services.permissions.accessibility_status() == PermissionStatus::Granted;
    }

    fn toggle_launch_at_login(&mut self, checked: bool, cx: &mut Context<Self>) {
        if let Err(err) = self.services.launch_at_login.set_enabled(checked) {
            self.status_note = Some(err.to_string());
        } else {
            self.status_note = None;
        }
        self.launch_at_login_enabled = self.services.launch_at_login.is_enabled();
        cx.notify();
    }

    fn toggle_diagnostics(&mut self, checked: bool, cx: &mut Context<Self>) {
        self.settings.update(|s| s.diagnostics_enabled = checked);
        crate::diagnostics::set_diagnostics_enabled(checked);
        cx.notify();
    }

    fn export_diagnostic_logs(&mut self, cx: &mut Context<Self>) {
        let save_dir = self.settings.save_directory();
        let lang = resolve_language(self.settings.get().language);
        match crate::diagnostics::export_diagnostic_logs(&save_dir) {
            Ok(path) => {
                let _ = open_file_in_default_app(&path);
                self.status_note = Some(format!(
                    "{}: {}",
                    strings(lang).logs_exported,
                    path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().to_string()
                    )
                ));
            }
            Err(err) => {
                self.status_note = Some(err);
            }
        }
        cx.notify();
    }

    fn trigger_update_check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateCheckState::Checking) {
            return;
        }
        self.update_state = UpdateCheckState::Checking;
        cx.notify();
        let current_ver = env!("CARGO_PKG_VERSION").to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { check_for_update("hengistchan/captr", &current_ver) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.update_state = match result {
                    Ok(Some(info)) => UpdateCheckState::Available(info),
                    Ok(None) => UpdateCheckState::UpToDate,
                    Err(err) => UpdateCheckState::Failed(err.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Switches the active toolbar tab.
    pub fn select_tab(&mut self, tab: PreferencesTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            if self.recording_target.take().is_some() {
                let _ = self.services.overlay.set_hotkeys_suspended(false);
            }
            self.active_tab = tab;
            self.save_menu_open = false;
            self.status_note = None;
            if tab == PreferencesTab::Permissions {
                self.refresh_permission_statuses();
            }
            cx.notify();
        }
    }

    fn start_recording_hotkey(
        &mut self,
        target: HotkeyTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_target == Some(target) {
            self.cancel_recording_hotkey(cx);
            return;
        }
        self.save_menu_open = false;
        self.recording_target = Some(target);
        self.status_note = None;
        let _ = self.services.overlay.set_hotkeys_suspended(true);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn cancel_recording_hotkey(&mut self, cx: &mut Context<Self>) {
        if self.recording_target.take().is_some() {
            let _ = self.services.overlay.set_hotkeys_suspended(false);
            cx.notify();
        }
    }

    fn apply_hotkey(&mut self, target: HotkeyTarget, hotkey: Hotkey, cx: &mut Context<Self>) {
        let current = self.settings.get();
        let lang = resolve_language(current.language);
        let label = hotkey.display_label();
        let other = match target {
            HotkeyTarget::Capture => current.record_hotkey,
            HotkeyTarget::Record => current.capture_hotkey,
        };
        if hotkey == other {
            self.status_note = Some(fmt_hotkey_conflict(lang, &label));
            cx.notify();
            return;
        }

        let result = match target {
            HotkeyTarget::Capture => self.services.overlay.set_capture_hotkey(hotkey),
            HotkeyTarget::Record => self.services.overlay.set_record_hotkey(hotkey),
        };
        self.recording_target = None;
        let _ = self.services.overlay.set_hotkeys_suspended(false);

        match result {
            Ok(()) => {
                self.settings.update(|s| match target {
                    HotkeyTarget::Capture => s.capture_hotkey = hotkey,
                    HotkeyTarget::Record => s.record_hotkey = hotkey,
                });
                self.status_note = Some(match target {
                    HotkeyTarget::Capture => fmt_hotkey_updated(lang, &label),
                    HotkeyTarget::Record => fmt_record_hotkey_updated(lang, &label),
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, hotkey = %label, "failed to register custom hotkey");
                self.status_note = Some(fmt_hotkey_failed(lang, &label));
            }
        }
        cx.notify();
    }

    fn reset_hotkey(&mut self, target: HotkeyTarget, cx: &mut Context<Self>) {
        let default = match target {
            HotkeyTarget::Capture => Hotkey::DEFAULT_CAPTURE,
            HotkeyTarget::Record => Hotkey::DEFAULT_RECORD,
        };
        self.apply_hotkey(target, default, cx);
    }

    fn select_save_location(&mut self, loc: SaveLocation, cx: &mut Context<Self>) {
        let lang = resolve_language(self.settings.get().language);
        self.save_menu_open = false;
        self.settings.update(|s| {
            s.save_location = loc;
            s.custom_save_dir = None;
        });
        let display = format!("~/{}", loc.home_subdir());
        self.status_note = Some(fmt_save_updated(lang, &display));
        cx.notify();
    }

    fn choose_custom_save_dir(&mut self, cx: &mut Context<Self>) {
        self.save_menu_open = false;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let raw = chosen.to_string_lossy().to_string();
            let _ = this.update(cx, |view, cx| {
                let lang = resolve_language(view.settings.get().language);
                view.settings.update(|s| {
                    s.custom_save_dir = Some(raw.clone());
                });
                let display = shorten_home_path(&raw);
                view.status_note = Some(fmt_save_updated(lang, &display));
                cx.notify();
            });
        })
        .detach();
    }

    fn select_theme(&mut self, pref: ThemePreference, window: &mut Window, cx: &mut Context<Self>) {
        self.save_menu_open = false;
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
        self.save_menu_open = false;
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

    fn toggle_toolbar_tool(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| s.toolbar.toggle(tool));
        cx.notify();
    }

    fn move_toolbar_tool_up(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| {
            s.toolbar.move_up(tool);
        });
        cx.notify();
    }

    fn move_toolbar_tool_down(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| {
            s.toolbar.move_down(tool);
        });
        cx.notify();
    }

    fn reset_toolbar_tools(&mut self, cx: &mut Context<Self>) {
        self.settings.update(|s| s.toolbar.reset());
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.recording_target {
            let key = event.keystroke.key.as_str();
            let mods = HotkeyModifiers {
                cmd: event.keystroke.modifiers.platform,
                ctrl: event.keystroke.modifiers.control,
                alt: event.keystroke.modifiers.alt,
                shift: event.keystroke.modifiers.shift,
            };
            if key == "escape" && mods.is_empty() {
                self.cancel_recording_hotkey(cx);
                cx.stop_propagation();
                return;
            }
            if matches!(
                key,
                "shift"
                    | "control"
                    | "alt"
                    | "platform"
                    | "meta"
                    | "command"
                    | "option"
                    | "capslock"
                    | "fn"
            ) {
                cx.stop_propagation();
                return;
            }
            let lang = resolve_language(self.settings.get().language);
            let t = strings(lang);
            let Some(parsed_key) = HotkeyKey::from_token(key) else {
                self.status_note = Some(t.hotkey_unsupported_key.to_string());
                cx.stop_propagation();
                cx.notify();
                return;
            };
            let hotkey = Hotkey::new(mods, parsed_key);
            if !hotkey.is_valid() {
                self.status_note = Some(t.hotkey_need_modifier.to_string());
                cx.stop_propagation();
                cx.notify();
                return;
            }
            cx.stop_propagation();
            self.apply_hotkey(target, hotkey, cx);
            return;
        }

        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;
        if key == "escape" && self.save_menu_open {
            self.save_menu_open = false;
            cx.notify();
            return;
        }
        if key == "escape" || (cmd && key == "w") {
            window.remove_window();
            return;
        }
        if cmd {
            match key {
                "1" => self.select_tab(PreferencesTab::General, cx),
                "2" => self.select_tab(PreferencesTab::Toolbar, cx),
                "3" => self.select_tab(PreferencesTab::Permissions, cx),
                "4" => self.select_tab(PreferencesTab::Shortcuts, cx),
                _ => {}
            }
            return;
        }
        if key == "tab" {
            let tabs = [
                PreferencesTab::General,
                PreferencesTab::Toolbar,
                PreferencesTab::Permissions,
                PreferencesTab::Shortcuts,
            ];
            let idx = tabs.iter().position(|&t| t == self.active_tab).unwrap_or(0);
            let next = if shift {
                (idx + tabs.len() - 1) % tabs.len()
            } else {
                (idx + 1) % tabs.len()
            };
            self.select_tab(tabs[next], cx);
        }
    }

    fn render_hotkey_recorder(
        &self,
        target: HotkeyTarget,
        hotkey: Hotkey,
        default_hotkey: Hotkey,
        t: &'static Strings,
        p: NativePalette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_recording = self.recording_target == Some(target);
        let is_custom = hotkey != default_hotkey;
        let recorder_id = match target {
            HotkeyTarget::Capture => "capture-hotkey-recorder",
            HotkeyTarget::Record => "record-hotkey-recorder",
        };
        let reset_id = match target {
            HotkeyTarget::Capture => "capture-hotkey-reset",
            HotkeyTarget::Record => "record-hotkey-reset",
        };

        let mut row = div()
            .w_full()
            .p(px(3.0))
            .rounded(px(8.0))
            .bg(if is_recording {
                p.blue_tint_bg
            } else {
                p.track_bg
            })
            .border_1()
            .border_color(if is_recording {
                p.blue_tint_border
            } else {
                p.subtle_border
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(
                div()
                    .id(recorder_id)
                    .flex_1()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(if is_recording {
                            p.blue_tint_hover
                        } else {
                            p.hover_bg
                        })
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_recording_hotkey(target, window, cx);
                    }))
                    .child(if is_recording {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                svg()
                                    .path("icons/keyboard.svg")
                                    .size(px(13.0))
                                    .text_color(p.blue_tint_fg),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.blue_tint_fg)
                                    .child(t.hotkey_press_prompt),
                            )
                    } else {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(p.segment_active_bg)
                                    .border_1()
                                    .border_color(p.btn_border)
                                    .text_xs()
                                    .text_color(p.active_fg)
                                    .child(hotkey.display_label()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.caption)
                                    .child(t.hotkey_click_to_record),
                            )
                    }),
            );

        if is_custom && !is_recording {
            row = row.child(
                div()
                    .id(reset_id)
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .bg(p.btn_bg)
                    .border_1()
                    .border_color(p.btn_border)
                    .hover(|s| s.bg(p.btn_hover))
                    .active(|s| s.bg(p.tab_active_bg))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(p.fg)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.reset_hotkey(target, cx);
                    }))
                    .child(t.hotkey_reset),
            );
        }

        row
    }

    fn render_general_tab(
        &self,
        current: &AppSettings,
        lang: ResolvedLanguage,
        t: &'static Strings,
        p: NativePalette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let capture_recorder = self.render_hotkey_recorder(
            HotkeyTarget::Capture,
            current.capture_hotkey,
            Hotkey::DEFAULT_CAPTURE,
            t,
            p,
            cx,
        );
        let record_recorder = self.render_hotkey_recorder(
            HotkeyTarget::Record,
            current.record_hotkey,
            Hotkey::DEFAULT_RECORD,
            t,
            p,
            cx,
        );

        let save_display = format_save_display(current, lang, t);
        let mut save_row = div()
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(5.0))
            .child(
                div()
                    .w_full()
                    .p(px(3.0))
                    .rounded(px(8.0))
                    .bg(p.track_bg)
                    .border_1()
                    .border_color(p.subtle_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("save-location-dropdown-trigger")
                            .flex_1()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover_bg))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_menu_open = !this.save_menu_open;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(
                                        svg()
                                            .path("icons/folder.svg")
                                            .size(px(14.0))
                                            .text_color(p.folder_blue),
                                    )
                                    .child(div().text_xs().text_color(p.fg).child(save_display)),
                            )
                            .child(
                                svg()
                                    .path("icons/chevron-down.svg")
                                    .size(px(13.0))
                                    .text_color(p.muted),
                            ),
                    )
                    .child(
                        div()
                            .id("choose-save-dir-btn")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .bg(p.btn_bg)
                            .border_1()
                            .border_color(p.btn_border)
                            .hover(|s| s.bg(p.btn_hover))
                            .active(|s| s.bg(p.tab_active_bg))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(p.fg)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_custom_save_dir(cx);
                            }))
                            .child(t.btn_choose_dir),
                    ),
            );

        if self.save_menu_open {
            let mut menu = div()
                .w_full()
                .p(px(3.0))
                .rounded(px(7.0))
                .bg(p.menu_bg)
                .border_1()
                .border_color(p.btn_border)
                .flex()
                .flex_col()
                .gap(px(2.0));
            for (idx, loc) in SaveLocation::all().iter().copied().enumerate() {
                let selected = current.custom_save_dir.is_none() && current.save_location == loc;
                let item_label = format_preset_label(loc, lang, t);
                menu = menu.child(
                    div()
                        .id(("save-preset-opt", idx))
                        .w_full()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(if selected {
                            p.segment_active_bg
                        } else {
                            rgba(0x00000000).into()
                        })
                        .hover(|s| s.bg(p.hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .text_color(if selected { p.active_fg } else { p.fg })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_save_location(loc, cx);
                        }))
                        .child(item_label),
                );
            }
            save_row = save_row.child(menu);
        }

        save_row = save_row.child(caption_text(t.save_location_desc, p));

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
            .gap(px(16.0))
            .child(form_row(
                t.capture_shortcut,
                t.colon,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(5.0))
                    .child(capture_recorder)
                    .child(caption_text(t.capture_shortcut_desc, p)),
                p,
            ))
            .child(form_row(
                t.record_shortcut,
                t.colon,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(5.0))
                    .child(record_recorder)
                    .child(caption_text(t.record_shortcut_desc, p)),
                p,
            ))
            .child(form_row(t.save_location, t.colon, save_row, p))
            .child(form_row(
                t.appearance,
                t.colon,
                div().flex().items_start().child(theme_seg),
                p,
            ))
            .child(form_row(
                t.language,
                t.colon,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(5.0))
                    .child(lang_seg)
                    .child(caption_text(t.language_desc, p)),
                p,
            ))
            .child(form_row(
                t.launch_at_login,
                t.colon,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(5.0))
                    .child(
                        Switch::new("launch-at-login-switch")
                            .checked(self.launch_at_login_enabled)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.toggle_launch_at_login(*checked, cx);
                            })),
                    )
                    .child(caption_text(t.launch_at_login_desc, p)),
                p,
            ))
            .child(form_row(
                t.diagnostics_label,
                t.colon,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                Switch::new("diagnostics-switch")
                                    .checked(current.diagnostics_enabled)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.toggle_diagnostics(*checked, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("export-diagnostic-logs-btn")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .bg(p.btn_bg)
                                    .border_1()
                                    .border_color(p.btn_border)
                                    .hover(|s| s.bg(p.btn_hover))
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(p.fg)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_diagnostic_logs(cx);
                                    }))
                                    .child(t.btn_export_logs),
                            ),
                    )
                    .child(caption_text(t.diagnostics_desc, p)),
                p,
            ))
            .child(form_row(
                t.updates_label,
                t.colon,
                self.render_updates_control(t, p, cx),
                p,
            ))
    }

    fn render_updates_control(
        &self,
        t: &'static Strings,
        p: NativePalette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut row = div().flex().items_center().gap(px(8.0)).flex_wrap();
        let checking = matches!(self.update_state, UpdateCheckState::Checking);
        row = row.child(
            div()
                .id("check-updates-btn")
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .bg(p.btn_bg)
                .border_1()
                .border_color(p.btn_border)
                .hover(|s| s.bg(p.btn_hover))
                .cursor_pointer()
                .text_xs()
                .text_color(p.fg)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.trigger_update_check(cx);
                }))
                .child(if checking {
                    t.updates_checking
                } else {
                    t.btn_check_updates
                }),
        );

        match &self.update_state {
            UpdateCheckState::Idle | UpdateCheckState::Checking => {}
            UpdateCheckState::UpToDate => {
                row = row.child(div().text_xs().text_color(p.muted).child(format!(
                    "{} (v{})",
                    t.updates_up_to_date,
                    env!("CARGO_PKG_VERSION")
                )));
            }
            UpdateCheckState::Available(info) => {
                let url = info.html_url.clone();
                let copied_msg = t.updates_brew_copied;
                row = row
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(0x38BDF8FF))
                            .child(info.tag_name.clone()),
                    )
                    .child(
                        div()
                            .id("copy-brew-upgrade-btn")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .bg(p.btn_bg)
                            .border_1()
                            .border_color(p.btn_border)
                            .hover(|s| s.bg(p.btn_hover))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(p.fg)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this
                                    .services
                                    .clipboard
                                    .write_text("brew upgrade --cask captr");
                                this.status_note = Some(copied_msg.to_string());
                                cx.notify();
                            }))
                            .child(t.btn_copy_brew),
                    )
                    .child(
                        div()
                            .id("open-release-url-btn")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .bg(p.btn_bg)
                            .border_1()
                            .border_color(p.btn_border)
                            .hover(|s| s.bg(p.btn_hover))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(p.fg)
                            .on_click(cx.listener(move |_, _, _, _| {
                                let _ = open_url_in_browser(&url);
                            }))
                            .child(t.btn_open_release),
                    );
            }
            UpdateCheckState::Failed(err) => {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(rgba(0xF87171FF))
                        .child(err.clone()),
                );
            }
        }
        row
    }

    fn render_permissions_tab(
        &self,
        current: &AppSettings,
        t: &'static Strings,
        p: NativePalette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let screen_ok = self.screen_recording_granted;
        let ax_ok = self.accessibility_granted;

        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(form_row(
                t.screen_recording,
                t.colon,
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
                            .child(mac_neutral_button(
                                "req-screen-recording",
                                if screen_ok {
                                    t.btn_refresh
                                } else {
                                    t.btn_grant
                                },
                                p,
                                cx.listener(|this, _, _, cx| {
                                    if this.services.permissions.screen_recording_status()
                                        != PermissionStatus::Granted
                                    {
                                        let _ =
                                            this.services.permissions.request_screen_recording();
                                    }
                                    this.refresh_permission_statuses();
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(caption_text(t.screen_recording_desc, p)),
                p,
            ))
            .child(form_row(
                t.ui_element_snap,
                t.colon,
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
                                    .gap(px(9.0))
                                    .child(mac_capsule_toggle(
                                        "toggle-ui-snap",
                                        current.ui_element_snap,
                                        p,
                                        cx.listener(|this, _, _, cx| {
                                            let next = !this.settings.get().ui_element_snap;
                                            this.toggle_ui_element_snap(next, cx);
                                        }),
                                    ))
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
                                div().child(mac_blue_tint_button(
                                    "grant-ax",
                                    t.btn_grant_ax,
                                    p,
                                    cx.listener(|this, _, _, cx| {
                                        let t =
                                            strings(resolve_language(this.settings.get().language));
                                        let _ = this.services.permissions.request_accessibility();
                                        this.refresh_permission_statuses();
                                        this.status_note = Some(t.note_ax_prompted.to_string());
                                        cx.notify();
                                    }),
                                ))
                            } else {
                                div()
                            }),
                    )
                    .child(caption_text(t.ui_element_snap_desc, p)),
                p,
            ));

        if current.ui_element_snap && !ax_ok {
            col = col.child(form_row(
                "",
                "",
                div()
                    .text_size(px(12.0))
                    .text_color(p.warning_amber)
                    .child(t.ax_needed_hint),
                p,
            ));
        }

        col
    }

    fn render_toolbar_tab(
        &self,
        current: &AppSettings,
        t: &'static Strings,
        p: NativePalette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let visible = &current.toolbar.visible_tools;
        let hidden: Vec<ToolbarToolId> = ToolbarToolId::all()
            .into_iter()
            .filter(|id| !visible.contains(id))
            .collect();

        let mut list = div().flex().flex_col().gap(px(6.0));
        for (idx, &tool) in visible.iter().enumerate() {
            let can_up = idx > 0;
            let can_down = idx + 1 < visible.len();
            let tool_key = tool as usize;
            list = list.child(
                div()
                    .id(("tb-row-vis", tool_key))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(p.track_bg)
                    .border_1()
                    .border_color(p.top_divider)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                Switch::new(("tb-switch-vis", tool_key))
                                    .checked(true)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_toolbar_tool(tool, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(p.fg)
                                    .child(t.toolbar_tool_label(tool)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                Button::new(("tb-up", tool_key))
                                    .xsmall()
                                    .ghost()
                                    .disabled(!can_up)
                                    .label("↑")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_toolbar_tool_up(tool, cx);
                                    })),
                            )
                            .child(
                                Button::new(("tb-down", tool_key))
                                    .xsmall()
                                    .ghost()
                                    .disabled(!can_down)
                                    .label("↓")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_toolbar_tool_down(tool, cx);
                                    })),
                            ),
                    ),
            );
        }

        for tool in hidden {
            let tool_key = tool as usize;
            list = list.child(
                div()
                    .id(("tb-row-hid", tool_key))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(p.track_bg)
                    .border_1()
                    .border_color(p.top_divider)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                Switch::new(("tb-switch-hid", tool_key))
                                    .checked(false)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_toolbar_tool(tool, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(p.caption)
                                    .child(t.toolbar_tool_label(tool)),
                            ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(caption_text(t.nav_toolbar_desc, p))
                    .child(mac_blue_tint_button(
                        "tb-reset-default",
                        t.btn_reset_default,
                        p,
                        cx.listener(|this, _, _, cx| {
                            this.reset_toolbar_tools(cx);
                        }),
                    )),
            )
            .child(list)
    }

    fn render_shortcuts_tab(&self, t: &'static Strings, p: NativePalette) -> impl IntoElement {
        div()
            .flex()
            .gap(px(28.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.caption)
                            .pb(px(2.0))
                            .child(t.shortcuts_capture_group),
                    )
                    .child(shortcut_item(t.sc_ocr, &["O"], p))
                    .child(shortcut_item(t.sc_pin, &["P"], p))
                    .child(shortcut_item(t.tip_scroll, &["G"], p))
                    .child(shortcut_item(t.sc_color, &["C"], p))
                    .child(shortcut_item(t.sc_copy, &["⌘", "C"], p))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], p))
                    .child(shortcut_item(t.sc_tools, &["V/R/E/L/A", "D/H/M/S/N/T"], p))
                    .child(shortcut_item(t.sc_undo, &["⌘", "Z / ⇧⌘Z"], p))
                    .child(shortcut_item(t.sc_exit, &["Esc"], p)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.caption)
                            .pb(px(2.0))
                            .child(t.shortcuts_pin_group),
                    )
                    .child(shortcut_item(t.sc_pin_zoom, &["Scroll / - +"], p))
                    .child(shortcut_item(t.sc_pin_opacity, &["⌘Scroll / [ ]"], p))
                    .child(shortcut_item(t.sc_pin_reset, &["0"], p))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], p))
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
    tab_inactive_fg: Hsla,
    active_fg: Hsla,
    fg: Hsla,
    muted: Hsla,
    caption: Hsla,
    top_divider: Hsla,
    footer_divider: Hsla,
    track_bg: Hsla,
    segment_active_bg: Hsla,
    subtle_border: Hsla,
    hover_bg: Hsla,
    menu_bg: Hsla,
    btn_bg: Hsla,
    btn_hover: Hsla,
    btn_border: Hsla,
    blue_tint_bg: Hsla,
    blue_tint_hover: Hsla,
    blue_tint_border: Hsla,
    blue_tint_fg: Hsla,
    folder_blue: Hsla,
    granted_dot: Hsla,
    granted_fg: Hsla,
    inactive_dot: Hsla,
    toggle_track_off: Hsla,
    toggle_track_on: Hsla,
    warning_amber: Hsla,
}

impl Render for PreferencesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rev = self.settings.revision();
        if rev != self.cached_settings_rev {
            self.cached_settings = self.settings.get();
            self.cached_settings_rev = rev;
        }
        let lang = resolve_language(self.cached_settings.language);
        let t = strings(lang);

        let is_dark = cx.theme().is_dark();
        let p = if is_dark {
            NativePalette {
                bg: rgba(0x141416FF).into(),
                toolbar_bg: rgba(0x18181BFF).into(),
                tab_active_bg: rgba(0xFFFFFF14).into(), // rgba(255,255,255,0.08)
                tab_inactive_fg: rgba(0xFFFFFF73).into(), // rgba(255,255,255,0.45)
                active_fg: rgba(0xFFFFFFFF).into(),     // pure white
                fg: rgba(0xF4F4F5EB).into(),            // crisp neutral primary
                muted: rgba(0xFFFFFFAD).into(),         // secondary label (AA)
                caption: rgba(0xFFFFFF9E).into(),       // rgba(255,255,255,0.62, >= 5.5:1 AA)
                top_divider: rgba(0xFFFFFF0D).into(),   // rgba(255,255,255,0.05)
                footer_divider: rgba(0xFFFFFF0F).into(), // rgba(255,255,255,0.06)
                track_bg: rgba(0xFFFFFF0A).into(),      // rgba(255,255,255,0.04)
                segment_active_bg: rgba(0xFFFFFF1F).into(), // rgba(255,255,255,0.12)
                subtle_border: rgba(0xFFFFFF0D).into(),
                hover_bg: rgba(0xFFFFFF0F).into(),
                menu_bg: rgba(0x1C1C1FFF).into(),
                btn_bg: rgba(0xFFFFFF14).into(), // rgba(255,255,255,0.08)
                btn_hover: rgba(0xFFFFFF1F).into(),
                btn_border: rgba(0xFFFFFF1A).into(),
                blue_tint_bg: rgba(0x0A84FF26).into(), // rgba(10,132,255,0.15)
                blue_tint_hover: rgba(0x0A84FF38).into(),
                blue_tint_border: rgba(0x0A84FF4D).into(),
                blue_tint_fg: rgba(0x409CFFFF).into(), // bright macOS blue
                folder_blue: rgba(0x38BDF8FF).into(),
                granted_dot: rgba(0x4ADE80B8).into(), // muted soft green dot
                granted_fg: rgba(0x86EFACD9).into(),  // gentle non-glaring green
                inactive_dot: rgba(0xFFFFFF4D).into(), // dim grey dot
                toggle_track_off: rgba(0xFFFFFF1C).into(),
                toggle_track_on: rgba(0x30D158CC).into(),
                warning_amber: rgba(0xF59E0BB3).into(), // rgba(245,158,11,0.70)
            }
        } else {
            NativePalette {
                bg: rgba(0xFAFAFAFF).into(),
                toolbar_bg: rgba(0xF4F4F5FF).into(),
                tab_active_bg: rgba(0x18181B0F).into(),
                tab_inactive_fg: rgba(0x18181B73).into(),
                active_fg: rgba(0x18181BFF).into(),
                fg: rgba(0x18181BFF).into(),
                muted: rgba(0x52525BFF).into(),
                caption: rgba(0x18181BA6).into(), // >= 5.2:1 WCAG AA contrast on #FAFAFA
                top_divider: rgba(0x18181B0F).into(),
                footer_divider: rgba(0x18181B12).into(),
                track_bg: rgba(0x18181B0B).into(),
                segment_active_bg: rgba(0xFFFFFFFF).into(),
                subtle_border: rgba(0x18181B12).into(),
                hover_bg: rgba(0x18181B0A).into(),
                menu_bg: rgba(0xFFFFFFFF).into(),
                btn_bg: rgba(0x18181B0D).into(),
                btn_hover: rgba(0x18181B17).into(),
                btn_border: rgba(0x18181B1A).into(),
                blue_tint_bg: rgba(0x007AFF1A).into(),
                blue_tint_hover: rgba(0x007AFF29).into(),
                blue_tint_border: rgba(0x007AFF40).into(),
                blue_tint_fg: rgba(0x0066D6FF).into(),
                folder_blue: rgba(0x0284C7FF).into(),
                granted_dot: rgba(0x22C55ECC).into(),
                granted_fg: rgba(0x15803DE6).into(),
                inactive_dot: rgba(0x18181B45).into(),
                toggle_track_off: rgba(0x18181B24).into(),
                toggle_track_on: rgba(0x22C55ED9).into(),
                warning_amber: rgba(0xB45309CC).into(),
            }
        };

        // Top macOS toolbar: centered window title + centered icon-above-label tabs.
        let toolbar = div()
            .flex_shrink_0()
            .w_full()
            .bg(p.toolbar_bg)
            .pt(px(10.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .border_b_1()
            .border_color(p.top_divider)
            .child(div().text_sm().text_color(p.fg).child(t.prefs_window_title))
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
                        "tab-toolbar",
                        "icons/paintbrush.svg",
                        t.nav_toolbar,
                        self.active_tab == PreferencesTab::Toolbar,
                        p,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Toolbar, cx);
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

        let tab_content = match self.active_tab {
            PreferencesTab::General => {
                div().child(self.render_general_tab(&self.cached_settings, lang, t, p, cx))
            }
            PreferencesTab::Toolbar => {
                div().child(self.render_toolbar_tab(&self.cached_settings, t, p, cx))
            }
            PreferencesTab::Permissions => {
                div().child(self.render_permissions_tab(&self.cached_settings, t, p, cx))
            }
            PreferencesTab::Shortcuts => div().child(self.render_shortcuts_tab(t, p)),
        };

        let body = div()
            .id(("prefs-body-scroll", self.active_tab as usize))
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scrollbar()
            .child(
                div()
                    .w_full()
                    .px(px(28.0))
                    .py(px(18.0))
                    .flex()
                    .flex_col()
                    .child(tab_content),
            );

        // Minimal macOS-native footer status bar: optional left note + bottom-right version & status.
        let footer = div()
            .flex_shrink_0()
            .w_full()
            .px(px(16.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(p.footer_divider)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.caption)
                    .child(self.status_note.clone().unwrap_or_default()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.0))
                    .text_color(p.caption)
                    .child(format!("v{}", env!("CARGO_PKG_VERSION")))
                    .child(
                        svg()
                            .path("icons/circle-check.svg")
                            .size(px(12.0))
                            .text_color(p.caption),
                    )
                    .child(t.status_up_to_date),
            );

        div()
            .id("captr-preferences-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .rounded(px(12.0))
            .overflow_hidden()
            .bg(p.bg)
            .text_color(p.fg)
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(body)
            .child(footer)
    }
}

fn format_preset_label(loc: SaveLocation, lang: ResolvedLanguage, t: &'static Strings) -> String {
    match lang {
        ResolvedLanguage::ZhCn => {
            format!("~/{} ({})", loc.home_subdir(), t.save_location_label(loc))
        }
        ResolvedLanguage::En => format!("~/{}", loc.home_subdir()),
    }
}

fn format_save_display(
    current: &AppSettings,
    lang: ResolvedLanguage,
    t: &'static Strings,
) -> String {
    if let Some(custom) = &current.custom_save_dir {
        shorten_home_path(custom)
    } else {
        format_preset_label(current.save_location, lang, t)
    }
}

fn shorten_home_path(raw: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && let Some(rest) = raw.strip_prefix(&home)
    {
        if rest.is_empty() {
            return "~".to_string();
        }
        return format!("~{rest}");
    }
    raw.to_string()
}

fn caption_text(text: &'static str, p: NativePalette) -> impl IntoElement {
    div().text_size(px(11.5)).text_color(p.caption).child(text)
}

fn toolbar_tab(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    active: bool,
    p: NativePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fg = if active {
        p.active_fg
    } else {
        p.tab_inactive_fg
    };
    div()
        .id(id)
        .min_w(px(74.0))
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(if active {
            p.tab_active_bg
        } else {
            rgba(0x00000000).into()
        })
        .hover(|s| if active { s } else { s.bg(p.hover_bg) })
        .cursor_pointer()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(3.0))
        .on_click(on_click)
        .child(svg().path(icon_path).size(px(18.0)).text_color(fg))
        .child(div().text_xs().text_color(fg).child(label))
}

fn form_row(
    label: &'static str,
    colon: &'static str,
    content: impl IntoElement,
    p: NativePalette,
) -> impl IntoElement {
    let label_text = if label.is_empty() {
        String::new()
    } else {
        format!("{label}{colon}")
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
        .p(px(3.0))
        .rounded(px(8.0))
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
        .px(px(11.0))
        .py(px(4.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .text_xs()
        .bg(if active {
            p.segment_active_bg
        } else {
            rgba(0x00000000).into()
        })
        .text_color(if active { p.active_fg } else { p.muted })
        .hover(|s| if active { s } else { s.text_color(p.fg) })
        .active(|s| s.bg(p.segment_active_bg))
        .on_click(on_click)
        .child(label)
}

fn mac_neutral_button(
    id: &'static str,
    label: &'static str,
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
        .bg(p.btn_bg)
        .border_1()
        .border_color(p.btn_border)
        .hover(|s| s.bg(p.btn_hover))
        .active(|s| s.bg(p.tab_active_bg))
        .text_color(p.fg)
        .on_click(on_click)
        .child(label)
}

fn mac_blue_tint_button(
    id: &'static str,
    label: &'static str,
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
        .bg(p.blue_tint_bg)
        .border_1()
        .border_color(p.blue_tint_border)
        .hover(|s| s.bg(p.blue_tint_hover))
        .active(|s| s.bg(p.blue_tint_bg))
        .text_color(p.blue_tint_fg)
        .on_click(on_click)
        .child(label)
}

fn mac_capsule_toggle(
    id: &'static str,
    checked: bool,
    p: NativePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(36.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded(px(10.0))
        .bg(if checked {
            p.toggle_track_on
        } else {
            p.toggle_track_off
        })
        .border_1()
        .border_color(p.subtle_border)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_start()
        .when(checked, |this| this.justify_end())
        .on_click(on_click)
        .child(
            div()
                .w(px(14.0))
                .h(px(14.0))
                .rounded(px(7.0))
                .bg(rgba(0xFFFFFFFF)),
        )
}

fn status_dot_row(label: &'static str, ok: bool, p: NativePalette) -> impl IntoElement {
    let dot_color = if ok { p.granted_dot } else { p.inactive_dot };
    let text_color = if ok { p.granted_fg } else { p.muted };
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(div().w(px(7.0)).h(px(7.0)).rounded(px(3.5)).bg(dot_color))
        .child(div().text_sm().text_color(text_color).child(label))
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
                .border_color(p.subtle_border)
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
