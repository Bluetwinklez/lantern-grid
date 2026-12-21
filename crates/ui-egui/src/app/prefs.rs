// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
#[cfg(not(target_arch = "wasm32"))]
use super::updates_ui;
use super::{SheetApp, desktop_theme};

/// Set (to anything) to keep the desktop app from looking for updates as it starts, whatever the
/// preference says. Help ▸ Check for Updates… still works.
pub const NO_UPDATE_CHECK_ENV: &str = "LANTERN_GRID_NO_UPDATE_CHECK";

impl SheetApp {
    /// Runs a command and shows its error in a message box (for menu/ribbon clicks).
    /// Follow the desktop's light/dark choice while the app runs (Linux; the desktop app calls
    /// this once — tests and embedders don't start the watcher thread).
    pub fn watch_desktop_theme(&mut self) {
        self.desktop_theme = desktop_theme::DesktopTheme::start();
    }

    /// Apply the host's accessibility preferences without changing the saved UI settings.
    pub fn set_system_accessibility(&mut self, high_contrast: bool, reduced_motion: bool) {
        self.system_high_contrast = high_contrast;
        self.system_reduced_motion = reduced_motion;
    }

    pub(crate) fn animations_enabled(&self) -> bool {
        self.ui.animations && !self.system_reduced_motion
    }

    pub(super) fn sync_animation_preference(&mut self, ctx: &egui::Context) {
        if self.animations_enabled() {
            if let Some(times) = self.animation_times.take() {
                ctx.all_styles_mut(|s| s.animation_time = if s.visuals.dark_mode { times[1] } else { times[0] });
            }
        } else if self.animation_times.is_none() {
            self.animation_times = Some([ctx.style_of(egui::Theme::Light).animation_time, ctx.style_of(egui::Theme::Dark).animation_time]);
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
        }
    }

    /// Follows the desktop/system theme preference and records the effective theme.
    pub(super) fn sync_theme_preference(&mut self, ctx: &egui::Context) {
        let high_contrast = self.system_high_contrast || self.ui.high_contrast;
        super::theme::sync_high_contrast(ctx, high_contrast);
        let preference = match (
            high_contrast,
            self.ui.system_theme,
            ctx.system_theme().or_else(|| self.desktop_dark.map(|d| if d { egui::Theme::Dark } else { egui::Theme::Light })),
        ) {
            (true, _, _) | (false, true, Some(egui::Theme::Dark)) => egui::ThemePreference::Dark,
            (false, true, Some(egui::Theme::Light)) => egui::ThemePreference::Light,
            _ => self.ui.theme_preference(),
        };
        if ctx.options(|o| o.theme_preference) != preference {
            ctx.set_theme(preference);
            ctx.request_repaint();
        }
        self.effective_dark = ctx.theme() == egui::Theme::Dark;
    }

    /// Whether the desktop app looks for a newer release as it starts: only when the person turned
    /// it on ([`crate::UiState::check_for_updates_at_start`], off by default) and
    /// [`NO_UPDATE_CHECK_ENV`] isn't set.
    pub fn update_check_at_start(&self) -> bool {
        self.ui.check_for_updates_at_start && std::env::var_os(NO_UPDATE_CHECK_ENV).is_none()
    }

    /// Look for a newer release once, in the background, as the desktop app starts (a no-op on the
    /// web), if [`SheetApp::update_check_at_start`]: call it after the preferences are loaded. A
    /// found release opens the update prompt; nothing is shown when Lantern Grid is current. A
    /// nightly channel has no update feed of its own: the Launcher installs and replaces it.
    pub fn start_update_check(&mut self) {
        if !self.update_check_at_start() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if crate::channel::stable_services_allowed() {
            updates_ui::start(self, false);
        }
    }

    /// Help ▸ Check for Updates…: look now, and say so when Lantern Grid is up to date or the check fails.
    pub fn check_for_updates(&mut self) {
        // Never from the nightly channel: a check would download into, and record in, the stable
        // app's folders, and an install would replace a Launcher-managed copy.
        if !crate::channel::stable_services_allowed() {
            self.message = Some((crate::channel::name().into(), "Lantern Grid Nightly is updated by Lantern.".into()));
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        updates_ui::start(self, true);
        #[cfg(target_arch = "wasm32")]
        {
            self.message = Some(("Lantern Grid".into(), "The web version is always the latest release.".into()));
        }
    }

    /// Starts the install helper of an update that is ready, so it installs once the process has
    /// exited (a no-op on the web, and when no update is ready). Call it in `on_exit` when the
    /// process ends there, since the app is then never dropped.
    pub fn start_pending_update(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        updates_ui::start_pending_update(self);
    }
}

#[cfg(test)]
mod tests {
    use super::SheetApp;
    use crate::theme::{self, Tokens};
    use egui::{Context, Theme};
    use lantern_grid_engine::Session;
    use serde_json::json;

    #[test]
    fn system_accessibility_overrides_appearance_without_changing_saved_preferences() -> Result<(), serde_json::Error> {
        let ctx = Context::default();
        theme::apply(&ctx, false);
        ctx.all_styles_mut(|s| s.animation_time = if s.visuals.dark_mode { 0.2 } else { 0.1 });
        let mut app = SheetApp::new(Session::new(), Default::default());
        app.set_system_accessibility(true, true);
        app.sync_theme_preference(&ctx);
        app.sync_animation_preference(&ctx);
        assert_eq!(Tokens::get(&ctx), Tokens::high_contrast());
        assert_eq!(app.ui.theme_mode(), "light");
        assert!(app.ui.animations);
        assert!(!app.animations_enabled());
        for theme in [Theme::Light, Theme::Dark] {
            assert_eq!(ctx.style_of(theme).animation_time, 0.0);
        }

        app.set_system_accessibility(false, false);
        app.sync_theme_preference(&ctx);
        app.sync_animation_preference(&ctx);
        assert_eq!(Tokens::get(&ctx), Tokens::light());
        assert!(app.animations_enabled());
        assert_eq!(ctx.style_of(Theme::Light).animation_time, 0.1);
        assert_eq!(ctx.style_of(Theme::Dark).animation_time, 0.2);

        assert_eq!(app.run("view.theme", json!({"mode": "highContrast"})), Ok(json!({"mode": "highContrast"})));
        app.sync_theme_preference(&ctx);
        assert_eq!(Tokens::get(&ctx), Tokens::high_contrast());
        let saved = serde_json::to_value(&app.ui)?;
        let restored: crate::UiState = serde_json::from_value(saved)?;
        assert_eq!(restored.theme_mode(), "highContrast");
        Ok(())
    }
}
