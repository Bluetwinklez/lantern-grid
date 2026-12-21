// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
#[cfg(test)]
use super::clock::monotonic_ms;
use super::clock::now_ms;
use super::services::{Chrome, Services};
use super::state::{NoticeKind, OpenWindow, SaveAnswer, SheetView};
#[cfg(not(target_arch = "wasm32"))]
use super::updates_ui;
use super::{
    CellRef, HashMap, INTERFACE_SCALE_MAX, INTERFACE_SCALE_MIN, Json, Notice, Perf, RangeRef, Session, SheetApp, UiRequest, UiState, backstage,
    clamp_interface_scale, clean_error, control, desktop_theme, dialogs, editor, floating_pictures, formula_bar, formula_locale, grid, i18n, json,
    keytips, macro_ui, panes, pivot_pane, printing, ribbon, tabs, text_box, theme, widgets,
};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod background;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod calculation;
mod clipboard;
mod commands;
mod editing;
#[cfg(test)]
pub(crate) use editing::{DRAFT_CODE_HIDDEN, DRAFT_SHEET_GONE};
pub(crate) mod files;
mod fonts;
mod input;
mod keys;
pub(crate) mod prefs;
mod print;
mod quit;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod recovery;
mod view;

pub(crate) fn workbook_window_title(title: &str, dirty: bool, lang: i18n::Language) -> String {
    if dirty {
        crate::channel::window_title(&format!("{title} — {}", lang.tr("Edited")))
    } else {
        crate::channel::window_title(title)
    }
}

impl SheetApp {
    /// Constructs a `SheetApp` with default UI, grid, printing, control and screenshot state and the caller's session and services.
    pub fn new(session: Session, services: Services) -> SheetApp {
        // Desktop: an edit with many dependent formulas is recalculated on a worker.
        #[cfg(not(target_arch = "wasm32"))]
        let session = {
            let mut session = session;
            if session.defer_recalc_over.is_none() {
                session.defer_recalc_over = Some(calculation::DEFER_RECALC_OVER);
            }
            session
        };
        SheetApp {
            session,
            ui: UiState::default(),
            chrome: Chrome::default(),
            views: HashMap::new(),
            editor: None,
            text_box_editor: None,
            dialog: None,
            backstage: None,
            message: None,
            toast: None,
            notice: None,
            services,
            printing: Default::default(),
            print_feedback_seen: None,
            synthetic: Default::default(),
            ctrl_wheel: false,
            synthetic_pending: false,
            synthetic_injected_at_pass: None,
            control_rx: None,
            grid: grid::GridState {
                last_border: "bottom".into(),
                last_fill: "#FFFF00".into(),
                last_font_color: "#C00000".into(),
                ..Default::default()
            },
            perf: Perf::default(),
            fonts_ready: false,
            fonts_set: false,
            fonts_painted: false,
            fonts_refresh: true,
            fonts_demand: theme::FallbackDemand::default(),
            #[cfg(not(target_arch = "wasm32"))]
            fonts_job: None,
            prepared_fonts: false,
            selection_stats: None,
            #[cfg(not(target_arch = "wasm32"))]
            selection_stats_job: None,
            #[cfg(not(target_arch = "wasm32"))]
            file_jobs: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            recovery: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            calculation: None,
            #[cfg(not(target_arch = "wasm32"))]
            deferred_calc: None,
            #[cfg(not(target_arch = "wasm32"))]
            wake_background_logic: false,
            fonts_bound: Vec::new(),
            fonts_seen: (0, 0),
            fonts_rebind: false,
            fonts_chart_cache_dirty: false,
            fonts_han: None,
            effective_dark: false,
            desktop_theme: desktop_theme::DesktopTheme::default(),
            desktop_dark: None,
            system_high_contrast: false,
            system_reduced_motion: false,
            animation_times: None,
            name_box: None,
            keytips: keytips::KeyTips::default(),
            shots: control::Shots::default(),
            capture_epoch: 0,
            capture_geometry: None,
            capture_geometry_from_raw: false,
            selected_object: None,
            chart_cache: Default::default(),
            clipboard_text_at_copy: None,
            cut_text: None,
            tab_run: None,
            macros: macro_ui::MacroUi::default(),
            started: now_ms(),
            allow_close: false,
            window_controls: false,
            viewport_commands: Vec::new(),
            bring_forward: false,
            open_switch_windows: false,
            ui_window: None,
            parked: HashMap::new(),
            native_windows: false,
            arrange_windows: None,
            #[cfg(not(target_arch = "wasm32"))]
            updates_rt: Default::default(),
            framework_dialogs: Default::default(),
            framework_host: crate::framework::host(),
        }
    }

    /// One-time context setup for the fonts and visuals needed to paint. The installed font
    /// catalog is started after the first paint; workbook fonts are bound once it is available.
    pub fn setup_context(ctx: &egui::Context, dark: bool) {
        lantern_ui::fonts::load(ctx, theme::startup_font_definitions());
        theme::apply(ctx, dark);
    }

    /// Sets up the first paint. The app applies language-specific fallbacks after it has painted.
    pub fn setup_context_for_language(ctx: &egui::Context, dark: bool, _language: i18n::Language) {
        Self::setup_context(ctx, dark);
    }

    /// Per-frame logic (control channel, screenshots). Call before `ui`.
    pub fn logic(&mut self, ctx: &egui::Context) {
        self.ensure_text_width(ctx);
        // A keytip control request lives one frame: the ribbon consumes it during `ui`, and
        // anything that never reached a control (collapsed ribbon, tab switch) is dropped. One
        // made with a switch to the control's tab waits, with its window, for the next `ui` of
        // that window.
        self.ui.keytip_invoke = None;
        // Floating pictures' textures go with their workbook, even when no sheet is painted.
        let open: Vec<u64> = self.session.documents().iter().map(|d| d.uid).collect();
        floating_pictures::forget_closed(ctx, &open);
        self.chart_cache.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).retain_docs(open.iter().copied());
        if let Some(answer) = self.desktop_theme.take_change() {
            self.desktop_dark = Some(answer);
        }
        // The geometry captures are bound to. Native frames recorded it from their fresh
        // `RawInput` in `raw_input_hook` (including hidden logic-only ticks); the epoch is
        // monotonic, so a resize back to the original values is still a new epoch and old pixels
        // are never saved with new geometry.
        let capture_geometry = control::current_capture_geometry(self, ctx);
        control::note_capture_geometry(self, capture_geometry);
        // Drain before admission: completed or timed-out captures release their slots and
        // reservation first, so a new request is never refused for budget that is about to free.
        // Screenshot results, deadlines and geometry validation belong to `logic`; `ui` only
        // issues the capture command (after every widget, so a command cannot be missed).
        control::drain_screenshots(self, ctx);
        control::poll(self, ctx);
        // Printing feedback is polled once per frame, here, so hidden windows and logic-only
        // frames still see worker completion. `ui` and the desktop app no longer poll it.
        self.poll_printing(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        updates_ui::tick(self, ctx);
        // Files read asynchronously (web file picker, dropped files).
        self.poll_async_opens();
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_file_jobs(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_calculation(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_deferred_calc(ctx);
        self.autosave(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.recovery_tick(ctx);
        self.update_title(ctx);
        self.request_hidden_paint(ctx);
        // One window always shows a workbook, unless each workbook has a native window of its own
        // (`doc_windows` decides what having none left means).
        if self.session.active().is_none() && !self.native_windows {
            self.session.new_workbook();
        }
        // Include workbooks installed by completed opens in this pass's font discovery.
        self.apply_font_state(ctx);
        self.sync_theme_preference(ctx);
        self.sync_animation_preference(ctx);
        self.follow_active_window();
    }

    /// Window title, next to the close/autosave state: `ViewportCommand::Title` is valid outside a
    /// pass and a control-channel rename while hidden updates it on return.
    fn update_title(&mut self, ctx: &egui::Context) {
        // Native windows get theirs from `doc_windows`.
        if self.native_windows {
            return;
        }
        let Some(d) = self.session.active() else { return };
        let title = workbook_window_title(&d.display_title(), d.is_dirty(), self.ui.language);
        if self.grid.last_title.as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.grid.last_title = Some(title);
        }
    }

    /// A queued/settling capture with a capturable size and an unapplied synthetic step both need
    /// a real `ui` pass. Once a capture is issued, its `Screenshot` command's own `wants_paint`
    /// paints the hidden window; after that a full hidden pass every frame only wastes CPU. A
    /// minimized request has no size, so no hidden pass can reach issuance: the restore pass issues
    /// it instead. Native eframe honours `RequestPaintWhileHidden`; the web runner does not (hidden
    /// tabs only run `run_logic`), so a hidden web tab queues the work until it is shown again.
    /// This is a shared eframe web follow-up, not a Lantern Grid-local workaround, and the control
    /// protocol documents the limitation.
    fn request_hidden_paint(&self, ctx: &egui::Context) {
        if !(self.shots.needs_hidden_paint() || self.synthetic_pending || !self.synthetic.is_empty()) {
            return;
        }
        // The web runner has no `RequestPaintWhileHidden`; sending it there only logs an
        // unhandled command. A visible tab still gets the repaint below; a hidden tab keeps the
        // work queued (see the shared eframe follow-up in docs/egui-037-local-followups.md).
        #[cfg(not(target_arch = "wasm32"))]
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        ctx.request_repaint();
    }

    /// Lays out the whole window.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.fonts_ready || self.fonts_rebind {
            ctx.request_repaint();
            return;
        }
        let t0 = now_ms();
        // A script may have switched windows since the last frame.
        self.follow_active_window();
        // This window's key tip request that waited for this frame (its tab or ribbon was just
        // shown); any other window's request was dropped before it.
        self.ui.keytip_invoke = self.ui.keytip_invoke_next.take();
        text_box::before_ui(self, &ctx);
        // Another window came forward without going through a command (which settles drafts
        // first): the draft goes into its own window instead of floating over this one. If its
        // workbook refuses it, its window comes back to the front with the draft open.
        if self.draft_elsewhere() {
            self.commit_edit(0, 0, false, false);
        }
        // The language the widgets translate with this frame (see `i18n::current`).
        i18n::set_current(&ctx, self.ui.language);
        let t = theme::Tokens::get(&ctx);
        // A host can turn the File tab off while Backstage is already open: close it.
        if !self.chrome.file_tab {
            self.backstage = None;
        }
        // Keytips opened the File view (Alt, F): its letters keep working there.
        if self.backstage.is_none() || self.keytips.prefix().is_some() {
            self.ribbon_keys(&ctx);
        }
        if self.chrome.title_bar {
            ribbon::title_bar(self, ui);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(label) = self.file_jobs.progress().or(self.calculation.as_ref().map(|_| "Calculating workbook...")) {
            ui.horizontal(|ui| {
                if self.animations_enabled() {
                    ui.spinner();
                }
                ui.label(self.ui.language.tr(label));
            });
        }
        if self.backstage.is_some() {
            // File tab: the Backstage view replaces everything below the title bar.
            backstage::show(self, ui);
        } else {
            ribbon::show(self, ui);
            widgets::notice_bar(self, ui);
            // Python mode edits only in the formula bar: it shows while a Python edit is open,
            // also when the preference hides it.
            if self.session.prefs.formula_bar || self.editor.as_ref().is_some_and(|e| e.python) {
                formula_bar::show(self, ui);
            }
            if self.ui.status_bar {
                tabs::status_bar(self, ui);
            }
            tabs::sheet_tabs(self, ui);
            pivot_pane::show(self, ui);
            panes::show(self, ui);
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.grid_bg)).show(ui, |ui| {
                let g0 = now_ms();
                grid::show(self, ui);
                self.perf.grid_ms = now_ms() - g0;
            });
        }
        // An existing message owns Enter/Escape before the underlying dialog.
        // A newly created message is still shown in the same frame (#2189).
        let had_message = self.message.is_some();
        if had_message {
            widgets::message_box(self, &ctx);
        }
        dialogs::show(self, &ctx);
        macro_ui::forget_closed_editor(self);
        macro_ui::question_box(self, &ctx);
        #[cfg(not(target_arch = "wasm32"))]
        recovery::prompt_box(self, &ctx);
        if !had_message {
            widgets::message_box(self, &ctx);
        }
        widgets::toast(self, &ctx);
        // Last, so its resize cursors win over the widgets under the window edges.
        ribbon::window_frame(self, &ctx);
        // The update flow and the framework dialogs run once per frame, in the root window.
        if ctx.viewport_id() == egui::ViewportId::ROOT {
            #[cfg(not(target_arch = "wasm32"))]
            updates_ui::show(self, &ctx);
            self.run_framework_dialogs(ui);
        }
        self.flush_viewport_commands(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        if std::mem::take(&mut self.wake_background_logic) {
            // A menu command or file drop in a child window still needs root logic to poll.
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        // Requests are admitted in `logic`, for the root viewport, so only its pass issues them.
        if ctx.viewport_id() == egui::ViewportId::ROOT {
            control::issue_screenshots(self, &ctx);
        }
        if !ctx.input(|i| i.focused) {
            // Nothing else to do.
        }
        let now = now_ms();
        self.perf.frame_ms = now - t0;
        if self.perf.last > 0.0 {
            let dt = now - self.perf.last;
            if dt > 0.0 {
                self.perf.fps = self.perf.fps * 0.9 + 100.0 / dt;
            }
        }
        self.perf.last = now;
        if !self.prepared_fonts && !self.fonts_painted {
            self.fonts_painted = true;
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !self.prepared_fonts {
            let ctx = ctx.clone();
            crate::fonts::start_scan_with_notify(move || ctx.request_repaint_of(egui::ViewportId::ROOT));
        }
        // The step is applied only after a completed UI pass. A discarded or repeated pass of the
        // same frame must not offer it again (grid sizing calls `ui` more than once per frame);
        // provenance is the injected pass number, so only a pass that missed input handling is
        // re-offered by `raw_input_hook`.
        // Synthetic input reaches the root viewport only (`raw_input_hook`), so its pass consumes it.
        if self.synthetic_pending && ctx.viewport_id() == egui::ViewportId::ROOT {
            self.synthetic.pop_front();
            self.synthetic_pending = false;
            self.synthetic_injected_at_pass = None;
        }
    }

    /// Current selection's top-left cell text as A1 (for the Name Box).
    pub fn name_box_text(&self) -> String {
        let Some(d) = self.session.active() else { return String::new() };
        let sel = &d.selection;
        let cur = sel.current();
        // A named range that exactly matches shows its name.
        let sh = d.wb.active();
        if let Some(sh) = sh {
            for n in &d.wb.names {
                let target = n.formula.replace('$', "");
                let (sheet, body) = match target.rsplit_once('!') {
                    Some((s, b)) => (Some(lantern_grid_engine::core::unquote_sheet(s)), b.to_string()),
                    None => (None, target.clone()),
                };
                if sheet.as_deref().is_none_or(|s| s.eq_ignore_ascii_case(&sh.name)) && RangeRef::parse(&body) == Some(cur) {
                    return n.name.clone();
                }
            }
        }
        if self.grid.drag_select && !cur.is_single() {
            return format!("{}R x {}C", cur.height(), cur.width());
        }
        sel.active.a1()
    }

    pub(crate) fn flush_viewport_commands(&mut self, ctx: &egui::Context) {
        for command in self.viewport_commands.drain(..) {
            ctx.send_viewport_cmd(command);
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    /// Builds a key-A press or release event without modifiers.
    fn key_event(pressed: bool) -> egui::Event {
        egui::Event::Key { key: egui::Key::A, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE }
    }

    /// Returns a test app with a new workbook and default services.
    fn app() -> SheetApp {
        let mut session = Session::new();
        session.new_workbook();
        SheetApp::new(session, Services::default())
    }

    /// One headless pass; a test has no renderer for the texture atlas delta (0.37 panics when it
    /// is dropped unapplied).
    fn ui_pass(ctx: &egui::Context, raw: egui::RawInput, f: impl FnMut(&mut egui::Ui)) -> egui::FullOutput {
        let mut out = ctx.run_ui(raw, f);
        out.textures_delta.clear();
        out
    }

    #[test]
    /// Only one synthetic step is offered, is not duplicated by a hidden logic-only tick, and press/release remain distinct batches.
    fn a_hidden_logic_tick_keeps_one_unapplied_synthetic_step() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.synthetic.push_back(vec![key_event(true)]);
        app.synthetic.push_back(vec![key_event(false)]);

        let mut first = egui::RawInput::default();
        app.raw_input_hook(&ctx, &mut first);
        assert_eq!(first.events.len(), 1, "only one step is offered");
        assert!(app.synthetic_pending);
        assert_eq!(app.synthetic.len(), 2, "a logic-only frame does not consume the step");

        // eframe carries the unconsumed `RawInput` into the next pass, so the hook offers the step
        // only once; a hidden logic-only tick does not duplicate it or offer the release.
        let mut second = egui::RawInput::default();
        app.raw_input_hook(&ctx, &mut second);
        assert!(second.events.is_empty(), "an unapplied step is not injected a second time");
        assert_eq!(app.synthetic.len(), 2, "press and release stay distinct batches");
    }

    #[cfg(all(unix, not(target_vendor = "apple")))]
    #[test]
    /// A synthetic Ctrl+wheel touch followed by a plain wheel move gets a zero-delta End inserted before the move.
    fn synthetic_wheel_events_end_a_stuck_ctrl_touch() {
        use egui::{Event, Modifiers, MouseWheelUnit, TouchPhase, vec2};
        let ctx = egui::Context::default();
        let mut app = app();
        let wheel = |modifiers| Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Unknown,
            delta: vec2(0.0, 3.0),
            phase: TouchPhase::Move,
            modifiers,
        };
        app.synthetic.push_back(vec![wheel(Modifiers::CTRL)]);
        app.synthetic.push_back(vec![wheel(Modifiers::NONE)]);
        let mut raw = egui::RawInput::default();
        app.raw_input_hook(&ctx, &mut raw);
        assert_eq!(raw.events, vec![wheel(Modifiers::CTRL)]);
        // A UI pass applied the first batch.
        app.synthetic.pop_front();
        app.synthetic_pending = false;
        app.synthetic_injected_at_pass = None;
        let mut raw = egui::RawInput::default();
        app.raw_input_hook(&ctx, &mut raw);
        let end = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Unknown,
            delta: egui::Vec2::ZERO,
            phase: TouchPhase::End,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(raw.events, vec![end, wheel(Modifiers::NONE)]);
    }

    /// Returns raw input with a screen rect at the given size.
    fn raw_with_size(size: egui::Vec2) -> egui::RawInput {
        egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() }
    }

    #[test]
    fn first_frame_loads_only_the_latin_set() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = app();
        app.ui.language = i18n::Language::Ja;
        SheetApp::setup_context_for_language(&ctx, app.ui.dark, app.ui.language);
        let defaults = egui::FontDefinitions::default();
        let latin_roles =
            [theme::UI, theme::UI_BOLD, theme::CELL, theme::CELL_BOLD, theme::CELL_ITALIC, theme::CELL_BOLD_ITALIC, theme::SERIF, theme::MONO]
                .map(|role| format!("sys-{role}"));
        // Check both launcher setup and the app's startup gate in the first paintable pass.
        for _ in 0..2 {
            let _ = ui_pass(&ctx, egui::RawInput::default(), |ui| {
                app.apply_font_state(ui.ctx());
                ui.ctx().fonts(|view| {
                    let definitions = view.definitions();
                    for key in definitions.font_data.keys() {
                        assert!(defaults.font_data.contains_key(key) || latin_roles.contains(key), "unexpected startup face: {key}");
                    }
                    for role in [theme::UI, theme::CELL, theme::MATH] {
                        let chain = &definitions.families[&egui::FontFamily::Name(role.into())];
                        assert!(!chain.is_empty());
                        assert!(chain.iter().all(|key| definitions.font_data.contains_key(key)));
                    }
                });
            });
        }
        assert!(app.fonts_ready);
        #[cfg(not(target_arch = "wasm32"))]
        assert!(app.fonts_job.is_none());
    }

    #[test]
    /// A font-gated early-returning pass does not lose the queued step; the hook offers it again and a later real pass applies it.
    fn a_font_gated_pass_offers_the_synthetic_step_again() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        ctx.set_fonts(theme::font_definitions());
        let mut app = app();
        app.fonts_ready = true;
        app.fonts_set = true;
        // Binds `session.text_width`, as eframe's first frame does.
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        app.synthetic.push_back(vec![key_event(true)]);

        // The font gate returns before input handling; `begin_pass` has still consumed the events.
        app.fonts_rebind = true;
        let mut raw = raw_with_size(egui::vec2(900.0, 700.0));
        app.raw_input_hook(&ctx, &mut raw);
        assert_eq!(raw.events.len(), 1);
        let _ = ui_pass(&ctx, raw, |ui| app.ui(ui));
        assert!(app.synthetic_pending, "the early-returning pass did not apply the step");
        assert_eq!(app.synthetic.len(), 1, "the step is still queued");

        // A completed pass that did not apply it made the hook offer it again for a real pass.
        app.fonts_rebind = false;
        let mut raw = raw_with_size(egui::vec2(900.0, 700.0));
        app.raw_input_hook(&ctx, &mut raw);
        assert_eq!(raw.events.len(), 1, "the step is not lost across the font gate");
        let _ = ui_pass(&ctx, raw, |ui| app.ui(ui));
        assert!(!app.synthetic_pending);
        assert!(app.synthetic.is_empty(), "the real UI pass applied the step");
    }

    #[test]
    /// A language-driven font rebuild waits while a synthetic step is pending and proceeds once it is clear.
    fn a_pending_step_delays_a_font_change() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.fonts_ready = true;
        app.fonts_han = Some(theme::HanOrder::Chinese);
        app.ui.language = i18n::Language::Ja;
        app.synthetic.push_back(vec![key_event(true)]);
        app.synthetic_pending = true;
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        assert!(app.fonts_ready, "the font rebuild waits for the pass that applies the step");
        app.synthetic.clear();
        app.synthetic_pending = false;
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        assert!(!app.fonts_ready, "without pending input the language rebuild proceeds");
    }

    #[test]
    /// Logic ticks see fresh viewport and DPI information; resizing back to the original size still advances the capture epoch.
    fn a_hidden_logic_tick_sees_fresh_viewport_info_and_keeps_the_epoch_monotonic() {
        /// Runs one logic tick with the requested width and native scale.
        fn tick(ctx: &egui::Context, app: &mut SheetApp, width: f32, native_ppp: f32) {
            let mut raw =
                egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 400.0))), ..Default::default() };
            if let Some(viewport) = raw.viewports.get_mut(&egui::ViewportId::ROOT) {
                viewport.inner_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 400.0)));
                viewport.native_pixels_per_point = Some(native_ppp);
            }
            let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx));
        }
        let ctx = egui::Context::default();
        let mut app = app();
        tick(&ctx, &mut app, 800.0, 2.0);
        let first = app.capture_geometry.expect("the first logic tick records the geometry");
        assert_eq!(first.viewport, Some(egui::vec2(800.0, 400.0)));
        assert_eq!(first.pixels_per_point, 2.0, "native scale times the interface zoom");
        tick(&ctx, &mut app, 900.0, 2.0);
        let resized = app.capture_geometry.expect("geometry");
        assert_eq!(resized.viewport, Some(egui::vec2(900.0, 400.0)), "run_logic's ViewportInfo is the fresh size");
        let epoch = app.capture_epoch;
        tick(&ctx, &mut app, 800.0, 2.0);
        assert_eq!(app.capture_geometry.map(|g| g.viewport), Some(Some(egui::vec2(800.0, 400.0))));
        assert!(app.capture_epoch > epoch, "resizing back is still a new epoch: old pixels must not be saved");
    }

    #[test]
    /// A resize and a resize back both advance the capture epoch.
    fn the_capture_epoch_changes_even_when_the_geometry_returns() {
        /// Runs one UI pass at the requested width.
        fn tick(ctx: &egui::Context, app: &mut SheetApp, width: f32) {
            let raw =
                egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 400.0))), ..Default::default() };
            let _ = ui_pass(ctx, raw, |ui| app.logic(ui.ctx()));
        }
        let ctx = egui::Context::default();
        let mut app = app();
        tick(&ctx, &mut app, 800.0);
        let base = app.capture_epoch;
        tick(&ctx, &mut app, 900.0);
        let changed = app.capture_epoch;
        assert!(changed > base, "a resize increments the capture epoch");
        tick(&ctx, &mut app, 800.0);
        assert!(app.capture_epoch > changed, "resizing back is still a new epoch: old pixels must not be saved");
    }

    /// Extracts title viewport commands from a logic output.
    fn titles(out: &egui::LogicOutput) -> Vec<String> {
        out.viewport_commands
            .values()
            .flatten()
            .filter_map(|c| match c {
                egui::ViewportCommand::Title(title) => Some(title.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    /// A hidden logic tick saves a dirty file-backed workbook once and clears its dirty state.
    fn a_logic_only_tick_autosaves_a_dirty_workbook_once() {
        let ctx = egui::Context::default();
        let mut app = app();
        let dir = std::env::temp_dir().join(format!("lantern-grid-logic-autosave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("autosave.xlsx");
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "42"})).unwrap();
        app.ui.autosave = true;
        app.session.active_mut().unwrap().path = Some(path.to_string_lossy().into_owned());
        app.grid.last_autosave = monotonic_ms() - 3000.0;

        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while app.file_work_pending() {
                assert!(std::time::Instant::now() < deadline, "autosave did not complete");
                let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert!(path.exists(), "a hidden logic-only tick saves a dirty workbook with a file");
        assert!(!app.session.active().unwrap().is_dirty(), "the save clears the dirty state");
        let saved_at = app.grid.last_autosave;
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        assert_eq!(app.grid.last_autosave, saved_at, "the same change is not saved a second time");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs logic ticks until no file work is pending, with AutoSave's 2-second wait behind it.
    fn tick_autosave(ctx: &egui::Context, app: &mut SheetApp) {
        app.grid.last_autosave = monotonic_ms() - 3000.0;
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while app.file_work_pending() {
                assert!(std::time::Instant::now() < deadline, "autosave did not complete");
                let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }

    #[test]
    /// A save AutoSave can't make (here: the folder is gone) is not swallowed: the switch shows
    /// AutoSave failing and an info bar says why, once; a later save clears the failing state.
    fn a_failed_autosave_is_shown_not_swallowed() {
        let ctx = egui::Context::default();
        let mut app = app();
        let dir = std::env::temp_dir().join(format!("lantern-grid-autosave-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("missing folder").join("book.xlsx");
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "42"})).unwrap();
        app.ui.autosave = true;
        app.session.active_mut().unwrap().path = Some(path.to_string_lossy().into_owned());
        assert!(app.autosave_failure().is_none());

        tick_autosave(&ctx, &mut app);
        assert!(!path.exists());
        assert!(app.session.active().unwrap().is_dirty(), "nothing was saved");
        assert!(app.autosave_failure().is_some_and(|why| !why.is_empty()), "the switch shows AutoSave failing");
        let notice = app.notice.clone().expect("an info bar says AutoSave failed");
        assert_eq!(notice.kind, NoticeKind::Warning);
        assert!(notice.text.starts_with("AutoSave couldn't save this workbook"), "{}", notice.text);
        // It keeps trying without stacking messages; once the folder is back it saves and stops failing.
        app.notice = None;
        tick_autosave(&ctx, &mut app);
        assert!(app.notice.is_none(), "one message per failing workbook");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        tick_autosave(&ctx, &mut app);
        assert!(path.exists() && !app.session.active().unwrap().is_dirty());
        assert!(app.autosave_failure().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    /// A workbook opened with warnings ("N items handled differently") is not auto-saved over
    /// its original until the person saves it; after that save AutoSave goes on as usual.
    fn autosave_waits_for_an_explicit_save_after_open_warnings() {
        let ctx = egui::Context::default();
        let mut app = app();
        let dir = std::env::temp_dir().join(format!("lantern-grid-autosave-warned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Original.XLSX");
        app.ui.autosave = true;
        app.session.active_mut().unwrap().path = Some(path.to_string_lossy().into_owned());
        app.show_open_warnings(&serde_json::json!({"warnings": ["Pivot caches were rebuilt."]}));
        assert!(app.notice.as_ref().is_some_and(|n| n.text.contains(crate::app::files::AUTOSAVE_PAUSED)));
        let uid = app.session.active().unwrap().uid;
        assert!(app.autosave_paused(uid));
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "edited"})).unwrap();

        tick_autosave(&ctx, &mut app);
        assert!(!path.exists(), "AutoSave left the original alone");
        assert!(app.session.active().unwrap().is_dirty());
        assert!(app.autosave_paused(uid));

        // The person saves: the pause ends, and the next change is auto-saved (an upper-case
        // extension counts).
        app.run("file.save", serde_json::json!({})).unwrap();
        assert!(path.exists() && !app.session.active().unwrap().is_dirty());
        app.run("cell.set", serde_json::json!({"cell": "A2", "input": "more"})).unwrap();
        tick_autosave(&ctx, &mut app);
        assert!(!app.autosave_paused(uid));
        assert!(!app.session.active().unwrap().is_dirty(), "AutoSave saved the next change");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A workbook with a file at `name` in a fresh folder, and that folder.
    fn with_file(app: &mut SheetApp, test: &str, name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("lantern-grid-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        app.session.active_mut().unwrap().path = Some(path.to_string_lossy().into_owned());
        (dir, path)
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn exporting_q3_final_does_not_overwrite_q3_csv() {
        let mut app = app();
        let (dir, workbook) = with_file(&mut app, "export-picker-path", "Q3.lgrid");
        let existing = workbook.with_extension("csv");
        std::fs::write(&existing, "original CSV").unwrap();
        let chosen = dir.join("Q3.final");
        let picker_path = chosen.to_string_lossy().into_owned();
        app.services.pick_save = Some(Box::new(move |suggested| {
            assert_eq!(suggested, "Q3.csv");
            Some(picker_path.clone())
        }));
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "42"})).unwrap();

        assert!(crate::backstage::export_as(&mut app, "csv"));
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.file_work_pending() {
            assert!(std::time::Instant::now() < deadline, "export did not complete");
            let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "original CSV");
        assert_eq!(std::fs::read_to_string(&chosen).unwrap(), "42\r\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn macro_workbook_save_as_defaults_to_xlsm() {
        let mut app = app();
        let wb = std::sync::Arc::make_mut(&mut app.session.active_mut().unwrap().wb);
        wb.vba_project = Some(b"vba".to_vec().into());
        let suggested = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let capture = suggested.clone();
        app.services.pick_save = Some(Box::new(move |name| {
            *capture.lock().unwrap() = name.to_string();
            None
        }));

        app.run("file.saveAs", serde_json::json!({})).unwrap();
        assert_eq!(std::path::Path::new(suggested.lock().unwrap().as_str()).extension().unwrap(), "xlsm");
        app.open_backstage(crate::backstage::Page::SaveAs);
        assert_eq!(app.backstage.as_ref().unwrap().save_format, "xlsm");
        app.run("file.saveAs", serde_json::json!({"format": "xltm"})).unwrap();
        assert_eq!(std::path::Path::new(suggested.lock().unwrap().as_str()).extension().unwrap(), "xltm");
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn changed_mtime_raises_the_save_prompt() {
        use std::time::{Duration, UNIX_EPOCH};

        let mut app = app();
        let (dir, path) = with_file(&mut app, "changed-mtime", "book.lgrid");
        let original = lantern_grid_engine::io::save_bytes(&app.session.doc().unwrap().wb, "book.lgrid").unwrap();
        std::fs::write(&path, &original).unwrap();
        // Open through the real disk path, which records the original modification time.
        app.run("file.close", serde_json::json!({"force": true})).unwrap();
        app.run("file.open", serde_json::json!({"path": path})).unwrap();
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "edited"})).unwrap();
        let job = lantern_grid_engine::cmd::file::SaveJob::new(app.session.doc().unwrap(), path.to_str().unwrap().to_owned()).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(946_684_800)).unwrap();
        let error = job.write().err().expect("a queued save must also check the file");
        assert!(lantern_grid_engine::cmd::file::is_changed_save(&error.to_string()));

        app.run_or_alert("file.save", serde_json::json!({}));
        let question = app.macros.question.take().expect("changed file requires confirmation");
        assert_eq!(question.text, lantern_grid_engine::cmd::file::SAVE_FILE_CHANGED);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!app.file_work_pending());
        assert!(app.session.doc().unwrap().is_dirty());

        let mut confirmed = question.params;
        confirmed["overwrite"] = question.choices[0].1["overwrite"].clone();
        app.run(&question.command, confirmed).unwrap();
        assert_ne!(std::fs::read(&path).unwrap(), original);
        app.run("file.save", serde_json::json!({})).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saving_as_xlsx_warns_before_dropping_vba() {
        let mut app = app();
        let (dir, path) = with_file(&mut app, "vba-save-loss", "book.xlsm");
        let wb = std::sync::Arc::make_mut(&mut app.session.active_mut().unwrap().wb);
        wb.vba_project = Some(b"vba".to_vec().into());
        let plain = path.with_extension("xlsx");

        app.run_or_alert("file.saveAs", serde_json::json!({"path": plain}));
        let question = app.macros.question.take().expect("VBA loss requires confirmation");
        assert!(question.text.contains(lantern_grid_engine::cmd::file::VBA_SAVE_LOSS));
        assert_eq!(question.choices[1].1["format"], "xlsm");
        assert!(!plain.exists());
        app.run(&question.command, question.choices[0].1.clone()).unwrap();
        assert!(plain.exists());
        assert!(app.session.active().unwrap().wb.vba_project.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    /// Save on a CSV workbook whose other sheets or formulas would be lost asks first: Keep This
    /// Format writes it, Save as Workbook goes to Save As.
    fn saving_to_a_lossy_format_asks_keep_or_save_as_workbook() {
        let mut app = app();
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "=1+1"})).unwrap();
        app.run("home.insertSheet", serde_json::json!({})).unwrap();
        let (dir, path) = with_file(&mut app, "lossy-save", "data.csv");
        app.run_or_alert("file.save", serde_json::json!({}));
        assert!(app.message.is_none(), "{:?}", app.message);
        let q = app.macros.question.clone().expect("a question");
        assert!(q.text.contains("would be lost"), "{}", q.text);
        let labels: Vec<&str> = q.choices.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["Keep This Format", "Save as Workbook"]);
        assert_eq!(q.command, "file.saveAs");
        assert!(!path.exists(), "nothing was written before the answer");
        // Keep This Format: the same file, in its format.
        app.run(&q.command, q.choices[0].1.clone()).unwrap();
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    /// Quitting: Save on a CSV workbook that loses nothing settles it (it was saved in its own
    /// format, though CSV keeps it marked unsaved), so the quit goes on instead of asking again.
    fn quitting_after_a_same_format_save_settles_the_workbook() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "1"})).unwrap();
        let (dir, path) = with_file(&mut app, "quit-csv", "values.csv");
        let uid = app.session.active().unwrap().uid;
        assert!(app.answer_save_changes(SaveAnswer::Save, true, &ctx));
        assert!(path.exists());
        assert!(app.session.documents().iter().all(|d| d.uid != uid), "the workbook closed");
        assert!(app.allow_close, "the quit goes on");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    /// Quitting: Save on a CSV workbook that would lose a sheet goes to Save As and says why; it
    /// neither writes the CSV nor closes the workbook unsaved.
    fn quitting_with_a_lossy_save_goes_to_save_as() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "1"})).unwrap();
        app.run("home.insertSheet", serde_json::json!({})).unwrap();
        let (dir, path) = with_file(&mut app, "quit-lossy", "values.csv");
        let uid = app.session.active().unwrap().uid;
        app.answer_save_changes(SaveAnswer::Save, true, &ctx);
        assert!(!path.exists());
        assert!(app.session.documents().iter().any(|d| d.uid == uid && d.is_dirty()), "still open with its changes");
        assert!(app.message.as_ref().is_some_and(|(_, m)| m.contains("would be lost")), "{:?}", app.message);
        assert!(!app.allow_close);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    /// Crash recovery: a workbook with unsaved changes gets a recovery copy once the interval has
    /// passed (written off the UI thread); the next start finds it and raises the restore prompt,
    /// whose Open brings the workbook back; a clean save deletes the copy.
    fn unsaved_workbooks_get_recovery_copies_that_the_next_start_offers() {
        use lantern_grid_engine::recovery;
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("lantern-grid-ui-recovery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = app();
        app.start_recovery(dir.clone());
        assert!(app.recovery_prompt().is_empty(), "nothing was left behind");
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "kept"})).unwrap();
        let tick = |app: &mut SheetApp| {
            let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while app.recovery.writing() {
                assert!(std::time::Instant::now() < deadline, "the copy was not written");
                std::thread::sleep(std::time::Duration::from_millis(2));
                let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
            }
        };
        tick(&mut app);
        assert!(recovery::list(&dir).is_empty(), "no copy before the interval");
        app.recovery.last = monotonic_ms() - crate::app::recovery::INTERVAL_MS - 1.0;
        tick(&mut app);
        let left = recovery::list(&dir);
        assert_eq!(left.len(), 1, "one copy of the one unsaved workbook");
        assert_eq!(left[0].title, "Book1");
        // Unchanged since: the next round writes nothing new.
        let written_at = left[0].saved_at;
        app.recovery.last = monotonic_ms() - crate::app::recovery::INTERVAL_MS - 1.0;
        tick(&mut app);
        assert_eq!(recovery::list(&dir)[0].saved_at, written_at);

        // As after a crash: the next start raises the restore prompt for it.
        let mut next = self::app();
        next.start_recovery(dir.clone());
        assert_eq!(next.recovery_prompt().len(), 1);
        let id = next.recovery_prompt()[0].id.clone();
        next.answer_recovery(&id, true);
        assert!(next.recovery_prompt().is_empty());
        let d = next.session.active().unwrap();
        assert_eq!(d.wb.active().unwrap().value(CellRef::parse("A1").unwrap()).display(), "kept");
        assert!(d.is_dirty());

        // A clean save deletes the copy.
        let saved = dir.join("saved");
        std::fs::create_dir_all(&saved).unwrap();
        app.run("file.save", serde_json::json!({"path": saved.join("book.xlsx")})).unwrap();
        assert!(recovery::list(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs logic ticks until no file work is pending.
    #[cfg(not(target_arch = "wasm32"))]
    fn settle_file_work(ctx: &egui::Context, app: &mut SheetApp) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
            if !app.file_work_pending() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the file work did not complete");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    /// A save to a full-fidelity file puts it first in Recent, as opening it does: a workbook
    /// saved under a new name is listed under that name.
    fn a_full_fidelity_save_heads_the_recent_list() {
        let ctx = egui::Context::default();
        let mut app = app();
        let dir = std::env::temp_dir().join(format!("lantern-grid-recent-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("book.lgrid").to_string_lossy().into_owned();
        app.ui.recent = vec!["old.json".into()];
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "1"})).unwrap();
        app.run_file_action("file.saveAs", serde_json::json!({"path": path})).unwrap();
        settle_file_work(&ctx, &mut app);
        assert!(!app.session.active().unwrap().is_dirty(), "the workbook was saved");
        assert_eq!(app.ui.recent.first(), Some(&path), "{:?}", app.ui.recent);
        assert!(app.ui.recent.contains(&"old.json".to_string()));
        // A copy saved as CSV is not a workbook to reopen: Recent stays as it was.
        let csv = dir.join("copy.csv").to_string_lossy().into_owned();
        app.run_file_action("file.saveAs", serde_json::json!({"path": csv, "keepFormat": true})).unwrap();
        settle_file_work(&ctx, &mut app);
        assert!(!app.ui.recent.contains(&csv), "{:?}", app.ui.recent);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    /// AutoSave also saves an open workbook that is not the active one.
    fn autosave_saves_a_workbook_in_the_background() {
        let ctx = egui::Context::default();
        let mut app = app();
        let dir = std::env::temp_dir().join(format!("lantern-grid-autosave-background-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("other.xlsx");
        app.ui.autosave = true;
        app.run("file.new", serde_json::json!({})).unwrap();
        app.session.active_mut().unwrap().path = Some(path.to_string_lossy().into_owned());
        app.run("cell.set", serde_json::json!({"cell": "A1", "input": "42"})).unwrap();
        let other = app.session.active().unwrap().uid;
        app.session.set_active(0);
        assert_ne!(app.session.active().unwrap().uid, other, "the first workbook is active again");
        assert!(!app.session.active().unwrap().is_dirty());

        tick_autosave(&ctx, &mut app);
        let saved = app.session.documents().iter().find(|d| d.uid == other).unwrap();
        assert!(path.exists(), "the background workbook was written");
        assert!(!saved.is_dirty(), "and is saved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn autosave_matches_full_fidelity_kinds_in_any_case() {
        use crate::app::files::autosaves;
        for p in ["a.xlsx", "B.XLSX", "c.Xlsm", "d.lgrid", "E.LGRID"] {
            assert!(autosaves(p), "{p}");
        }
        for p in ["a.csv", "b.TXT", "c.html", "d.xls", "e.ods", "xlsx", "f.xlsx.bak"] {
            assert!(!autosaves(p), "{p}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_alert_with_a_path_translates_in_german() {
        let mut app = app();
        app.ui.language = i18n::Language::De;
        let (folder, _) = with_file(&mut app, "alert-{error}", "book.lgrid");
        let path = folder.to_str().unwrap();

        app.run_or_alert("file.open", serde_json::json!({"path": path}));
        std::fs::remove_dir(&folder).unwrap();

        let (_, message) = app.message.unwrap();
        assert_eq!(message, format!("Datei „{path}“ kann nicht geöffnet werden: Nur reguläre Dateien können geöffnet werden"));
    }

    #[test]
    fn the_dirty_window_title_uses_the_interface_language() {
        let lang = i18n::Language::De;
        assert_eq!(workbook_window_title("Buch", false, lang), crate::channel::window_title("Buch"));
        assert_eq!(workbook_window_title("Buch", true, lang), crate::channel::window_title("Buch — Bearbeitet"));
    }

    #[test]
    /// The title is sent on the first tick and after a rename, but not on every unchanged frame.
    fn a_logic_only_tick_updates_the_title_once_per_change() {
        let ctx = egui::Context::default();
        let mut app = app();
        let first = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        let title = app.session.active().unwrap().display_title().to_string();
        let expected = format!("{title}{}", if app.session.active().unwrap().is_dirty() { " — Edited" } else { "" });
        assert_eq!(titles(&first), [expected], "the first logic tick titles the window");
        let second = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        assert!(titles(&second).is_empty(), "an unchanged title is not sent every frame");

        app.session.active_mut().unwrap().title = "Renamed".into();
        let third = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        let expected = format!("Renamed{}", if app.session.active().unwrap().is_dirty() { " — Edited" } else { "" });
        assert_eq!(titles(&third), [expected], "a rename while hidden updates the title");
    }

    #[test]
    /// A hidden tick surfaces a failed print job in the app message.
    fn a_logic_only_tick_polls_printing_feedback() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.printing.printers.push(crate::printing::Printer::new("Queue").is_default(true));
        app.run("ui.printSettings", serde_json::json!({"printer": "Queue"})).unwrap();
        app.services.print_native = Some(Box::new(|_, _| {
            let (sender, receiver) = std::sync::mpsc::channel();
            sender.send(Err("printer is offline".into())).unwrap();
            receiver
        }));
        app.run("ui.printSubmit", serde_json::json!({})).unwrap();
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        assert_eq!(app.printing.message, Some(crate::printing::Feedback::Failed("printer is offline".into())));
        assert!(app.message.as_ref().is_some_and(|(_, text)| text.contains("printer is offline")), "logic surfaces the failure");
    }

    #[test]
    /// Pending synthetic input makes logic request a real hidden paint.
    fn a_pending_synthetic_step_requests_a_hidden_paint() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.synthetic.push_back(vec![key_event(true)]);
        app.synthetic_pending = true;
        let out = ui_pass(&ctx, egui::RawInput::default(), |ui| app.logic(ui.ctx()));
        let painted = out
            .viewport_output
            .get(&ctx.viewport_id())
            .is_some_and(|output| output.commands.iter().any(|c| matches!(c, egui::ViewportCommand::RequestPaintWhileHidden)));
        assert!(painted, "logic must ask for a real UI pass while a synthetic step is unapplied");
    }
}
