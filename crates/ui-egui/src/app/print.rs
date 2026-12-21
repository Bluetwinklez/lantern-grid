// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use super::{Json, SheetApp, json, now_ms, printing};

#[cfg(not(target_arch = "wasm32"))]
use super::background::Background;
#[cfg(not(target_arch = "wasm32"))]
use lantern_grid_engine::cmd::file::PrintJob;

impl SheetApp {
    /// Web: `file.exportPdf` without a path returns the PDF as base64; hand it to the browser as a download.
    pub(super) fn deliver_pdf(&self, result: &Json) {
        if result.get("path").is_some() {
            return;
        }
        if let Some(dl) = &self.services.download
            && let Some(b) = result.get("base64").and_then(Json::as_str).and_then(lantern_grid_engine::io::base64_decode)
        {
            let title = self.session.active().map(|d| d.display_title()).unwrap_or_else(|| "Book1".into());
            dl(&std::path::Path::new(&title).with_extension("pdf").to_string_lossy(), &b);
        }
    }

    /// Asks for a `.pdf` path with the save picker, then re-runs `file.exportPdf` with it. Other
    /// params (range, sheets, fitToPage) are kept. A cancelled picker does nothing.
    pub(super) fn export_pdf_with_picker(&mut self, mut params: Json) {
        if !self.commit_edit(0, 0, false, false) {
            return;
        }
        let title = self.session.active().map(|d| d.display_title()).unwrap_or_else(|| "Book1".into());
        let stem = std::path::Path::new(&title).file_stem().and_then(std::ffi::OsStr::to_str).unwrap_or("Book1").to_string();
        let Some(pick) = &self.services.pick_save else { return };
        let Some(path) = pick(&format!("{stem}.pdf")) else { return };
        match &mut params {
            Json::Object(map) => {
                map.insert("path".into(), Json::String(path));
                map.insert("exactPath".into(), Json::Bool(true));
            }
            other => *other = json!({"path": path, "exactPath": true}),
        }
        self.run_or_alert("file.exportPdf", params);
    }

    /// Builds the selected sheets' print-ready PDF and hands it to the desktop worker or the
    /// browser. Rendering errors use the usual alert; asynchronous spooler errors stay visible
    /// on the Print page. The engine command still returns PDF bytes without submitting.
    pub fn print_now(&mut self, params: Json) {
        #[cfg(not(target_arch = "wasm32"))]
        match self.start_print_render(&params) {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                self.alert(error);
                return;
            }
        }
        if let Err(error) = self.submit_print(params) {
            self.alert(error);
        }
    }

    /// Desktop printing renders the PDF on a worker, so a large print job doesn't freeze the
    /// window; [`Self::poll_printing`] hands the finished PDF to the printer. Returns whether a job
    /// was started: writing to a path, macro debugging and recording keep the synchronous route.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn start_print_render(&mut self, params: &Json) -> Result<bool, String> {
        if self.services.print_native.is_none()
            || params.get("path").and_then(Json::as_str).is_some_and(|p| !p.is_empty())
            || self.session.macro_debug.is_some()
            || self.session.recorder.is_some()
        {
            return Ok(false);
        }
        self.finish_deferred_calc_now();
        if !self.printing.ready() {
            return Err("Select an available printer in File > Print before submitting.".into());
        }
        if self.file_jobs.print.is_some() || self.printing.busy() {
            return Err("A print job is already being submitted.".into());
        }
        self.settle_drafts()?;
        let job = PrintJob::new(&self.session, params.clone()).map_err(|e| e.to_string())?;
        let job = Background::start("workbook-print", move || job.render()).map_err(|e| e.to_string())?;
        self.file_jobs.print = Some(job);
        self.wake_background_logic = true;
        Ok(true)
    }

    /// Whether a print job is still being rendered on its worker.
    pub fn print_render_pending(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.file_jobs.print.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Hands a finished background render to the printer.
    #[cfg(not(target_arch = "wasm32"))]
    fn poll_print_render(&mut self, ctx: &egui::Context) {
        let Some(outcome) = self.file_jobs.print.as_ref().and_then(|job| job.poll(ctx)) else { return };
        self.file_jobs.print = None;
        let rendered = match outcome {
            Ok(Ok(rendered)) => rendered,
            Ok(Err(e)) => {
                self.alert(e.to_string());
                return;
            }
            Err(e) => {
                self.alert(e.into());
                return;
            }
        };
        let bytes = rendered.finish(&mut self.session);
        self.after_engine();
        let Some(submit) = &self.services.print_native else { return };
        if self.printing.begin(submit(bytes, self.printing.settings.clone())).is_err() {
            self.alert("A print job is already being submitted.".into());
        } else {
            self.print_feedback_seen = None;
        }
    }

    pub(super) fn submit_print(&mut self, params: Json) -> Result<Json, String> {
        if self.services.print_native.is_some() && !self.printing.ready() {
            return Err("Select an available printer in File > Print before submitting.".into());
        }
        let pdf = self.run("file.print", params)?;
        let encoded = pdf.get("base64").and_then(Json::as_str).ok_or("The print command did not produce a PDF.")?;
        let bytes = lantern_grid_engine::io::base64_decode(encoded).ok_or("Couldn't decode the generated PDF.")?;
        let len = bytes.len();
        if let Some(submit) = &self.services.print_native {
            self.printing.begin(submit(bytes, self.printing.settings.clone())).map_err(|_| "A print job is already being submitted.".to_owned())?;
            self.print_feedback_seen = None;
        } else if let Some(print) = &self.services.print {
            print(&bytes);
        } else {
            return Err("Printing is unavailable here; export a PDF instead.".into());
        }
        Ok(json!({"printing": true, "bytes": len, "pending": self.services.print_native.is_some()}))
    }

    /// Terminal feedback also reaches the normal window when printing starts through control.
    /// Polls printing feedback. Called once per frame from [`Self::logic`]; the direct calls in
    /// `tests/native_print.rs` deliberately bypass the lifecycle to test this helper alone.
    pub fn poll_printing(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_print_render(ctx);
        self.printing.poll(ctx);
        if self.printing.message == self.print_feedback_seen {
            return;
        }
        self.print_feedback_seen = self.printing.message.clone();
        let Some(message @ (printing::Feedback::Submitted(_) | printing::Feedback::Failed(_) | printing::Feedback::WorkerStopped)) =
            self.printing.message.clone()
        else {
            return;
        };
        let text = printing::feedback(&message, self.ui.language, |label| self.ui.language.tr(label).to_owned());
        if matches!(message, printing::Feedback::Submitted(_)) {
            self.toast = Some((text, now_ms()));
        } else {
            self.alert(text);
        }
    }
}
