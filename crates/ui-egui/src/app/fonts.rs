// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use super::{SheetApp, theme};
use crate::fonts;

impl SheetApp {
    /// Mark caller-supplied definitions as already installed. The test harness supplies
    /// [`theme::pinned_font_definitions`] and snapshots prepare their workbook faces upfront.
    /// Production uses [`Self::setup_context`] and binds the remaining faces after the first paint.
    #[doc(hidden)]
    pub fn use_prepared_fonts(&mut self) {
        self.prepared_fonts = true;
        self.fonts_ready = true;
        self.fonts_set = true;
        self.fonts_rebind = false;
        self.fonts_chart_cache_dirty = false;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.fonts_job = None;
        }
        self.fonts_han = Some(theme::HanOrder::of(self.ui.language));
        self.fonts_bound = self.used_fonts();
        self.fonts_seen = self.fonts_key();
    }

    /// Whether the native font scan and binding have settled for this workbook state.
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn fonts_settled(&self) -> bool {
        self.fonts_ready
            && self.fonts_painted
            && !self.fonts_refresh
            && self.fonts_job.is_none()
            && !self.fonts_chart_cache_dirty
            && fonts::scan_done()
            && self.fonts_seen == self.fonts_key()
    }

    /// The font names the open workbooks use: every style's font plus the theme's heading/body
    /// fonts. These are the families [`fonts`] binds an installed file for. Every workbook's, as
    /// each may be showing in a window of its own.
    pub fn used_fonts(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for d in self.session.documents() {
            names.extend(d.wb.styles.iter().map(|(_, s)| s.font.name.clone()));
            names.push(d.wb.theme.major_font.clone());
            names.push(d.wb.theme.minor_font.clone());
            // Text boxes and shapes name their own typefaces.
            names.extend(d.wb.sheets.iter().flat_map(|sh| sh.shapes.iter().filter_map(|s| s.format.font.clone())));
        }
        names
    }

    /// The open workbooks' (uid, revision), folded: [`Self::used_fonts`] changes only with it.
    fn fonts_key(&self) -> (u64, u64) {
        self.session
            .documents()
            .iter()
            .fold((0u64, 0u64), |(uid, rev), d| (uid.wrapping_mul(31).wrapping_add(d.uid), rev.wrapping_mul(31).wrapping_add(d.revision)))
    }

    /// Installs the text-width closure once, on the first frame.
    pub(super) fn ensure_text_width(&mut self, ctx: &egui::Context) {
        if self.session.text_width.is_some() {
            return;
        }
        let ctx = ctx.clone();
        self.session.text_width = Some(std::sync::Arc::new(move |text, font, exact| theme::cell_text_width(&ctx, text, font, exact)));
    }

    /// Advances startup, language changes and workbook font binding.
    pub(super) fn apply_font_state(&mut self, ctx: &egui::Context) {
        // A pending synthetic step owns the next real `ui` pass: `ui` returns at the font gate
        // before it handles input, so a font change requested now would consume the step without
        // applying it. Delay the change one frame; the hidden-paint request keeps it coming.
        let defer_font_change = self.synthetic_pending || !self.synthetic.is_empty();
        if !defer_font_change && self.fonts_han.is_some_and(|han| han != theme::HanOrder::of(self.ui.language)) {
            self.fonts_ready = false;
            self.fonts_set = false;
        }
        if !self.fonts_ready {
            self.start_font_setup(ctx);
        } else if self.fonts_rebind {
            // A font-set change made last frame is active now.
            self.fonts_rebind = false;
            self.chart_cache.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        } else {
            if self.fonts_chart_cache_dirty {
                // The full definitions queued on the previous frame are active now.
                self.fonts_chart_cache_dirty = false;
                self.chart_cache.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
            }
            if !defer_font_change && !self.prepared_fonts && self.fonts_painted {
                self.refresh_fonts(ctx);
            }
        }
    }

    /// Installs the startup roles and keeps the one-frame gate on Han-order changes. Until the
    /// full definitions are ready, a language change keeps drawing with the active fonts.
    fn start_font_setup(&mut self, ctx: &egui::Context) {
        if self.fonts_set {
            self.fonts_ready = true;
            if self.prepared_fonts || !self.fonts_painted {
                self.chart_cache.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
            }
            if self.fonts_painted && !self.prepared_fonts {
                // The next logic pass can start the full font job.
                ctx.request_repaint();
            }
            return;
        }
        if self.prepared_fonts {
            lantern_ui::fonts::load(ctx, theme::pinned_font_definitions());
            theme::apply(ctx, self.ui.dark);
        } else if self.fonts_han.is_none() {
            SheetApp::setup_context_for_language(ctx, self.ui.dark, self.ui.language);
        }
        self.fonts_set = true;
        self.fonts_refresh = true;
        self.fonts_han = Some(theme::HanOrder::of(self.ui.language));
        ctx.request_repaint();
    }

    /// Prepares the complete set for the current Han order and workbook fonts. The native worker
    /// owns file I/O and parsing. The web build only has embedded faces and defers them past paint.
    fn refresh_fonts(&mut self, ctx: &egui::Context) {
        let language = self.ui.language;
        theme::request_text_fallbacks(ctx, language.name());
        #[cfg(not(target_arch = "wasm32"))]
        let han = theme::HanOrder::of(language);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((requested_han, job)) = &self.fonts_job {
            let Some(result) = job.poll(ctx) else { return };
            let current = *requested_han == han;
            self.fonts_job = None;
            match result {
                Ok(definitions) if current => self.install_full_fonts(ctx, definitions),
                Ok(_) => {}
                Err(err) => log::warn!("font setup failed: {err}"),
            }
        }
        let demand = theme::FallbackDemand::current(ctx);
        let mut refresh = std::mem::take(&mut self.fonts_refresh) || self.fonts_demand != demand;
        self.fonts_demand = demand.clone();
        if fonts::scan_done() {
            let seen = self.fonts_key();
            if seen != self.fonts_seen {
                let used = self.used_fonts();
                self.fonts_seen = seen;
                refresh |= used != self.fonts_bound;
                self.fonts_bound = used;
            }
        }
        if !refresh {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let used = self.fonts_bound.clone();
            match super::background::Background::start("grid-fonts", move || theme::workbook_font_definitions(language, &used, Some(&demand))) {
                Ok(job) => {
                    self.fonts_job = Some((han, job));
                    // The next poll registers the worker's repaint callback.
                    ctx.request_repaint();
                }
                Err(err) => log::warn!("could not start font setup: {err}"),
            }
        }
        #[cfg(target_arch = "wasm32")]
        self.install_full_fonts(ctx, theme::workbook_font_definitions(language, &[], Some(&demand)));
    }

    /// Keep handling input with the active definitions until egui activates the new set.
    fn install_full_fonts(&mut self, ctx: &egui::Context, definitions: egui::FontDefinitions) {
        lantern_ui::fonts::load(ctx, definitions);
        self.fonts_chart_cache_dirty = true;
        ctx.request_repaint();
    }
}
