// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use super::{Json, Notice, NoticeKind, OpenWindow, SheetApp, clean_error, json};

#[cfg(not(target_arch = "wasm32"))]
use super::background::Background;
#[cfg(not(target_arch = "wasm32"))]
use lantern_grid_engine::{
    Result as EngineResult,
    cmd::file::{self, ExportJob, OpenJob, PreparedOpen, SaveJob, WrittenExport, WrittenSave},
};

#[cfg(not(target_arch = "wasm32"))]
type OpenResult = (Json, EngineResult<PreparedOpen>);

#[cfg(not(target_arch = "wasm32"))]
enum WriteResult {
    Save(WrittenSave),
    Export(WrittenExport),
}

#[cfg(not(target_arch = "wasm32"))]
struct PendingWrite {
    id: &'static str,
    params: Json,
    autosave: bool,
    /// The workbook (`DocState::uid`) being written.
    doc: u64,
    job: Background<EngineResult<WriteResult>>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) struct FileJobs {
    queued_opens: std::collections::VecDeque<OpenJob>,
    open: Option<Background<OpenResult>>,
    write: Option<PendingWrite>,
    /// A print job's PDF being rendered (see `SheetApp::print_now`).
    pub(super) print: Option<Background<EngineResult<file::RenderedPrint>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileJobs {
    pub(super) fn progress(&self) -> Option<&'static str> {
        if let Some(write) = &self.write {
            Some(if write.id.starts_with("file.export") { "Exporting workbook..." } else { "Saving workbook..." })
        } else if self.open.is_some() {
            Some("Opening workbook...")
        } else {
            None
        }
    }

    pub(super) fn writing(&self) -> bool {
        self.write.is_some()
    }
}

impl SheetApp {
    /// Whether a desktop file operation is queued or has a result waiting for the UI.
    pub fn file_work_pending(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.file_jobs.writing() || self.file_jobs.open.is_some() || !self.file_jobs.queued_opens.is_empty()
        }
        #[cfg(target_arch = "wasm32")]
        false
    }

    pub fn open_path(&mut self, path: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        match OpenJob::path(path) {
            Ok(job) => {
                self.file_jobs.queued_opens.push_back(job);
                self.wake_background_logic = true;
            }
            Err(e) => self.alert_open_error(Some(path), e.to_string()),
        }
        #[cfg(target_arch = "wasm32")]
        {
            let params = json!({"path": path});
            let result = self.run("file.open", params.clone());
            self.finish_open_request(params, result);
        }
    }

    fn finish_open_request(&mut self, mut params: Json, result: Result<Json, String>) {
        let path = params.get("path").and_then(Json::as_str);
        match result {
            Ok(r) => self.after_open(path, &r),
            Err(e) if e.contains(lantern_grid_engine::io::PASSWORD_REQUIRED) => self.open_dialog("openPassword", params),
            Err(e) if e.contains(lantern_grid_engine::io::MODIFY_PASSWORD_REQUIRED) => {
                params["modify"] = json!(true);
                self.open_dialog("openPassword", params);
            }
            Err(e) => self.alert_open_error(path, e),
        }
        self.after_engine();
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn poll_file_jobs(&mut self, ctx: &egui::Context) {
        if let Some(outcome) = self.file_jobs.open.as_ref().and_then(|job| job.poll(ctx)) {
            let failure = self.file_jobs.open.take().map(|job| job.failure()).unwrap_or_default();
            match outcome {
                Ok((params, prepared)) => {
                    // Opening adds a new document. Recheck drafts and duplicate paths against the
                    // live session before installing it or replacing an untouched blank workbook.
                    if self.settle_drafts().is_ok() {
                        let window = self.session.active_window();
                        let result = file::finish_open(&mut self.session, params.clone(), prepared).map_err(|e| e.to_string());
                        if self.session.active_window() != window {
                            self.backstage = None;
                        }
                        self.follow_active_window();
                        self.finish_open_request(params, result);
                    }
                }
                Err(_) => self.alert(failure),
            }
        }
        if self.file_jobs.open.is_none()
            && !self.dialog.as_ref().is_some_and(|d| d.name() == "openPassword")
            && self.window_with_dialog("openPassword").is_none()
            && let Some(open) = self.file_jobs.queued_opens.pop_front()
        {
            if let Err(e) = self.settle_drafts() {
                self.alert(e);
            } else if let Some(result) = file::open_existing(&mut self.session, open.params()) {
                if result.is_ok() {
                    self.backstage = None;
                    self.follow_active_window();
                }
                self.finish_open_request(open.params().clone(), result.map_err(|e| e.to_string()));
            } else {
                match Background::start("workbook-open", move || open.prepare()) {
                    Ok(job) => self.file_jobs.open = Some(job),
                    Err(e) => self.alert(e.to_string()),
                }
            }
            ctx.request_repaint();
        }
        if let Some(outcome) = self.file_jobs.write.as_ref().and_then(|pending| pending.job.poll(ctx)) {
            let Some(pending) = self.file_jobs.write.take() else { return };
            match outcome {
                Ok(Ok(result)) => {
                    match result {
                        WriteResult::Save(written) => {
                            written.finish(&mut self.session, pending.id, pending.params);
                            self.autosave_succeeded(pending.doc);
                            if !pending.autosave {
                                self.remember_saved(pending.doc);
                            }
                        }
                        WriteResult::Export(written) => written.finish(&mut self.session),
                    }
                    // AutoSave previously left engine requests for the next regular command.
                    if !pending.autosave {
                        self.after_engine();
                    }
                }
                Ok(Err(e)) if !pending.autosave => {
                    let error = e.to_string();
                    if file::is_changed_save(&error) {
                        self.ask_changed_save(pending.doc, &pending.params);
                    } else {
                        self.alert(error);
                    }
                }
                Err(_) if !pending.autosave => self.alert(pending.job.failure()),
                Ok(Err(e)) => self.autosave_failed(pending.doc, e.to_string()),
                Err(_) => self.autosave_failed(pending.doc, pending.job.failure()),
            }
        }
    }

    pub(crate) fn run_file_action(&mut self, id: &str, params: Json) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        self.finish_deferred_calc_now();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let disk_save = match id {
                "file.save" => Some("file.save"),
                "file.saveAs" => Some("file.saveAs"),
                _ => None,
            };
            if let Some(save) = disk_save
                && self.queue_disk_save(save, &params, false)?
            {
                return Ok(());
            }
            let disk_export = match id {
                "file.exportCsv" => Some("file.exportCsv"),
                "file.exportHtml" => Some("file.exportHtml"),
                "file.exportPdf" => Some("file.exportPdf"),
                _ => None,
            };
            if let Some(export) = disk_export
                && params.get("path").and_then(Json::as_str).is_some_and(|p| !p.is_empty())
                && self.session.macro_debug.is_none()
                && self.session.recorder.is_none()
            {
                if self.file_jobs.writing() {
                    return Err("A file write is already in progress. Try again when it finishes.".into());
                }
                self.settle_drafts()?;
                let job = ExportJob::new(&self.session, export, params).map_err(|e| e.to_string())?;
                let job = Background::start("workbook-export", move || job.write().map(WriteResult::Export)).map_err(|e| e.to_string())?;
                let doc = self.session.active().map_or(0, |d| d.uid);
                self.file_jobs.write = Some(PendingWrite { id: export, params: Json::Null, autosave: false, doc, job });
                self.wake_background_logic = true;
                return Ok(());
            }
        }
        self.run(id, params).map(|_| ())
    }

    /// Starts a desktop save when it has a disk target. Dialogs and command callers that need an
    /// immediate result keep using the synchronous command route.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn queue_disk_save(&mut self, id: &'static str, params: &Json, autosave: bool) -> Result<bool, String> {
        self.finish_deferred_calc_now();
        if !autosave {
            self.settle_drafts()?;
        }
        let Some(d) = self.session.active() else { return Ok(false) };
        let explicit_path = params.get("path").and_then(Json::as_str);
        let default_path = if id == "file.save" { d.path.as_deref() } else { None };
        let Some(path) = explicit_path.or(default_path) else { return Ok(false) };
        if file::is_pdf(path) || self.session.macro_debug.is_some() || self.session.recorder.is_some() {
            return Ok(false);
        }
        if self.file_jobs.writing() {
            return Err("A file write is already in progress. Try again when it finishes.".into());
        }
        if self.calculation.is_some() {
            return Err("A calculation is already in progress.".into());
        }
        let path = path.to_string();
        self.store_view_state();
        let doc = self.session.doc().map_err(|e| e.to_string())?;
        let uid = doc.uid;
        let backup = self.session.prefs.backup_on_save && !autosave;
        let job = SaveJob::for_params(doc, path, params).map_err(|e| e.to_string())?.with_backup(backup);
        // A format that would lose content asks first ([`SheetApp::ask_lossy_save`]).
        job.check_format(params.get("keepFormat").and_then(Json::as_bool) == Some(true)).map_err(|e| e.to_string())?;
        job.check_disk().map_err(|e| e.to_string())?;
        let job = Background::start("workbook-save", move || job.write().map(WriteResult::Save)).map_err(|e| e.to_string())?;
        self.file_jobs.write = Some(PendingWrite { id, params: params.clone(), autosave, doc: uid, job });
        self.wake_background_logic = true;
        Ok(true)
    }

    /// What follows a successful `file.open`: the workbook shows (not the Backstage), the Recent
    /// list (for a file on disk) and the open warnings notice. Shared by File › Open, the
    /// password dialog and the control channel.
    pub fn after_open(&mut self, path: Option<&str>, r: &Json) {
        self.backstage = None;
        if let Some(path) = path {
            self.add_recent(path);
        }
        self.show_open_warnings(r);
    }

    /// Puts `path` first in the Recent list.
    fn add_recent(&mut self, path: &str) {
        self.ui.recent.retain(|p| p != path);
        self.ui.recent.insert(0, path.to_string());
        self.ui.recent.truncate(20);
    }

    /// After a save of workbook `uid`: a full-fidelity file (`.xlsx`, `.xlsm`, `.lgrid`) heads
    /// the Recent list as an opened one does, so a `book.json` saved as `book.lgrid` is listed
    /// under its new name.
    #[cfg(not(target_arch = "wasm32"))]
    fn remember_saved(&mut self, uid: u64) {
        let path = self.session.documents().iter().find(|d| d.uid == uid).and_then(|d| d.path.clone());
        if let Some(path) = path.filter(|p| autosaves(p)) {
            self.add_recent(&path);
        }
    }

    /// Turns the `warnings` a `file.open` result carries into an info-bar notice, choosing the
    /// most important one (a preserved VBA project outranks, say, a skipped optional part).
    /// Kept deliberately generic: any open-time warning can reach the user this way.
    pub fn show_open_warnings(&mut self, r: &Json) {
        // The opened workbook's window shows them, however it was opened (a script may have run
        // `file.open` on the session directly).
        self.follow_active_window();
        let Some(list) = r.get("warnings").and_then(Json::as_array) else {
            self.notice = None;
            return;
        };
        let msgs: Vec<&str> = list.iter().filter_map(Json::as_str).collect();
        if msgs.is_empty() {
            // A clean open clears any notice left over from the previous document.
            self.notice = None;
            return;
        }
        let vba: Vec<&str> = msgs.iter().copied().filter(|m| m.to_lowercase().contains("macro") || m.contains("VBA")).collect();
        if !vba.is_empty() {
            // The reader says "dropped" when the VBA project was missing or unreadable; never promise to keep it then.
            let dropped = vba.iter().any(|m| m.contains("dropped"));
            let text = if dropped {
                "This workbook's VBA macros could not be loaded and were dropped, so they will not be in the saved file. Keep the original file."
            } else {
                "This workbook contains VBA macros. Lantern Grid keeps them when you save as .xlsm, but does not run them."
            };
            self.notice = Some(Notice { text: text.into(), kind: NoticeKind::Warning, action: Some(("What this means".into(), "macros".into())) });
        } else {
            let text = if msgs.len() == 1 {
                msgs[0].to_string()
            } else {
                format!("{} items in this file were handled differently. First: {}", msgs.len(), msgs[0])
            };
            self.notice = Some(Notice { text, kind: NoticeKind::Info, action: None });
        }
        // Saving it now could replace the original with a reduced copy: AutoSave waits for the
        // person to save it.
        if let Some(d) = self.session.active() {
            let (uid, saved) = (d.uid, d.saved.clone());
            self.grid.autosave_paused.retain(|(u, _)| *u != uid);
            self.grid.autosave_paused.push((uid, saved));
            if self.ui.autosave
                && let Some(n) = self.notice.as_mut()
            {
                n.text = format!("{} {}", n.text, self.ui.language.tr(AUTOSAVE_PAUSED));
            }
        }
    }

    /// The open windows in order, for the Switch Windows lists.
    pub fn open_windows(&self) -> Vec<OpenWindow> {
        let active = self.session.active_window();
        self.session
            .windows()
            .iter()
            .filter_map(|w| {
                let d = self.session.documents().iter().find(|d| d.uid == w.doc_uid)?;
                let title = self.session.window_title(w.id)?;
                Some(OpenWindow { window: w.id, doc: d.uid, title, dirty: d.is_dirty(), active: active == Some(w.id) })
            })
            .collect()
    }

    /// Opens files that arrived asynchronously (web file picker, dropped files).
    pub(super) fn poll_async_opens(&mut self) {
        let arrived: Vec<(String, Vec<u8>)> = self
            .services
            .inbox
            .as_ref()
            .map(|i| std::mem::take(&mut *i.lock().unwrap_or_else(std::sync::PoisonError::into_inner)))
            .unwrap_or_default();
        for (name, bytes) in arrived {
            let b64 = lantern_grid_engine::io::base64_encode(&bytes);
            match self.run("file.open", json!({"name": &name, "base64": &b64})) {
                // A file picked from File › Open (web) arrives here: show it, not the Backstage.
                Ok(r) => {
                    self.backstage = None;
                    self.show_open_warnings(&r);
                }
                Err(e) if e.contains(lantern_grid_engine::io::PASSWORD_REQUIRED) => {
                    self.backstage = None;
                    self.open_dialog("openPassword", json!({"name": name, "base64": b64}));
                }
                Err(e) if e.contains(lantern_grid_engine::io::MODIFY_PASSWORD_REQUIRED) => {
                    self.backstage = None;
                    self.open_dialog("openPassword", json!({"name": name, "base64": b64, "modify": true}));
                }
                Err(e) => self.message = Some(("Lantern Grid".into(), clean_error(&e))),
            }
            self.after_engine();
        }
    }

    /// AutoSave: save workbooks that have a file shortly after they change. This decision lives in
    /// `logic` so a hidden or logic-only frame still saves; the monotonic timestamp check keeps a
    /// forced hidden UI pass from saving the same change twice.
    pub(super) fn autosave(&mut self, ctx: &egui::Context) {
        // A pause lasts until the workbook is saved (its saved state changes) or closed.
        let docs = self.session.documents();
        self.grid.autosave_paused.retain(|(uid, saved)| docs.iter().any(|d| d.uid == *uid && std::sync::Arc::ptr_eq(&d.saved, saved)));
        let wanted = |d: &lantern_grid_engine::DocState| d.is_dirty() && d.path.as_deref().is_some_and(autosaves) && !self.autosave_paused(d.uid);
        let active_uid = self.session.active().map(|d| d.uid);
        let active_due = self.session.active().is_some_and(|d| wanted(d));
        // The active workbook first; then any other open workbook with unsaved changes.
        let background =
            if active_due { None } else { self.session.documents().iter().find(|d| Some(d.uid) != active_uid && wanted(*d)).map(|d| d.uid) };
        let dirty_xlsx = active_due || background.is_some();
        let now = crate::monotonic_ms();
        let autosave_due =
            self.ui.autosave && self.editor.is_none() && self.text_box_editor.is_none() && now - self.grid.last_autosave > 2000.0 && dirty_xlsx;
        #[cfg(not(target_arch = "wasm32"))]
        let autosave_due = autosave_due && !self.file_jobs.writing() && self.calculation.is_none() && self.deferred_calc.is_none();
        #[cfg(not(target_arch = "wasm32"))]
        if autosave_due && let Some(uid) = background {
            self.grid.last_autosave = now;
            match self.queue_background_autosave(uid) {
                Ok(()) => ctx.request_repaint(),
                Err(e) => {
                    self.autosave_failed(uid, e);
                    ctx.request_repaint_after(std::time::Duration::from_secs(2));
                }
            }
            return;
        }
        if autosave_due && background.is_none() {
            self.grid.last_autosave = now;
            #[cfg(not(target_arch = "wasm32"))]
            match self.queue_disk_save("file.save", &json!({}), true) {
                Ok(true) => ctx.request_repaint(),
                // A debug session keeps the regular command's lock and error.
                Ok(false) => self.autosave_now(),
                Err(e) => {
                    let uid = self.session.active().map_or(0, |d| d.uid);
                    self.autosave_failed(uid, e);
                    ctx.request_repaint_after(std::time::Duration::from_secs(2));
                }
            }
            #[cfg(target_arch = "wasm32")]
            self.autosave_now();
        } else if self.ui.autosave && dirty_xlsx {
            // Keep checking even when no input arrives while the window is hidden.
            ctx.request_repaint_after(std::time::Duration::from_secs(2));
        }
    }

    /// A save refused because its format (CSV, text, a web page) would lose the workbook's other
    /// sheets or formulas (`e`): asks "Keep This Format" (the same save with `keepFormat: true`)
    /// or "Save as Workbook". `params` are the refused save's.
    pub(crate) fn ask_lossy_save(&mut self, params: &Json, e: &str) {
        let active = self.session.active().map(|d| (d.uid, d.path.clone()));
        let Some((doc, own_path)) = active else { return self.alert(e.to_string()) };
        let Some(path) = params.get("path").and_then(Json::as_str).map(str::to_string).or(own_path) else {
            return self.alert(e.to_string());
        };
        self.ask_save_format(doc, json!({"path": path, "keepFormat": true}), self.save_loss_text(e));
    }

    /// Ask before replacing a workbook whose on-disk copy was changed by another writer.
    pub(crate) fn ask_changed_save(&mut self, doc: u64, params: &Json) {
        let Some(workbook) = self.session.documents().iter().find(|d| d.uid == doc) else { return };
        let Some(path) = params.get("path").and_then(Json::as_str).or(workbook.path.as_deref()) else { return };
        let lang = self.ui.language;
        self.macros.question = Some(crate::macro_ui::Question {
            doc,
            title: lang.tr("Save").into(),
            text: lang.tr(lantern_grid_engine::cmd::file::SAVE_FILE_CHANGED).into(),
            command: "file.save".into(),
            params: json!({"path": path, "keepFormat": params.get("keepFormat").and_then(Json::as_bool).unwrap_or(false)}),
            choices: vec![(lang.tr("Overwrite").into(), json!({"overwrite": true}))],
        });
    }

    pub(super) fn save_loss_text(&self, e: &str) -> String {
        use lantern_grid_engine::cmd::file::{VBA_SAVE_LOSS, lossy_save_text};

        lossy_save_text(e)
            .unwrap_or_else(|| clean_error(e))
            .replace(VBA_SAVE_LOSS, self.ui.language.tr(VBA_SAVE_LOSS))
    }

    pub(super) fn ask_save_format(&mut self, doc: u64, keep: Json, text: String) {
        let lang = self.ui.language;
        let format = if self.session.active().is_some_and(|d| d.wb.vba_project.is_some()) { "xlsm" } else { "xlsx" };
        self.macros.question = Some(crate::macro_ui::Question {
            doc,
            title: lang.tr("Keep This Format?").into(),
            text: format!("{text} {}", lang.tr("Keep this format, or save as a workbook to keep everything?")),
            command: "file.saveAs".into(),
            params: json!({}),
            choices: vec![(lang.tr("Keep This Format").into(), keep), (lang.tr("Save as Workbook").into(), json!({"format": format}))],
        });
    }

    /// AutoSave of workbook `uid`, which is open but not active: written on a worker like the
    /// active one's.
    #[cfg(not(target_arch = "wasm32"))]
    fn queue_background_autosave(&mut self, uid: u64) -> Result<(), String> {
        if self.session.macro_debug.is_some() || self.session.recorder.is_some() {
            return Ok(());
        }
        let params = json!({});
        let Some(d) = self.session.documents().iter().find(|d| d.uid == uid) else { return Ok(()) };
        let Some(path) = d.path.clone() else { return Ok(()) };
        let job = SaveJob::for_params(d, path, &params).map_err(|e| e.to_string())?;
        job.check_format(false).map_err(|e| e.to_string())?;
        job.check_disk().map_err(|e| e.to_string())?;
        let job = Background::start("workbook-save", move || job.write().map(WriteResult::Save)).map_err(|e| e.to_string())?;
        self.file_jobs.write = Some(PendingWrite { id: "file.save", params, autosave: true, doc: uid, job });
        self.wake_background_logic = true;
        Ok(())
    }

    /// AutoSave's save on the UI thread (a debug session, the web build), with its outcome noted.
    fn autosave_now(&mut self) {
        self.store_view_state();
        let uid = self.session.active().map_or(0, |d| d.uid);
        // AutoSave keeps no backup: it would replace the one from the person's last save.
        let backup = std::mem::take(&mut self.session.prefs.backup_on_save);
        let saved = self.session.run("file.save", json!({}));
        self.session.prefs.backup_on_save = backup;
        match saved {
            Ok(_) => self.autosave_succeeded(uid),
            Err(e) => self.autosave_failed(uid, e),
        }
    }

    /// Whether AutoSave is waiting for the person to save workbook `uid` (opened with warnings).
    pub fn autosave_paused(&self, uid: u64) -> bool {
        self.session.documents().iter().any(|d| {
            d.uid == uid && self.grid.autosave_paused.iter().any(|(u, saved)| *u == uid && std::sync::Arc::ptr_eq(&d.saved, saved))
        })
    }

    /// Why AutoSave could not save the active workbook, while it keeps failing.
    pub fn autosave_failure(&self) -> Option<&str> {
        let uid = self.session.active()?.uid;
        self.grid.autosave_failed.as_ref().filter(|(u, _)| *u == uid).map(|(_, why)| why.as_str())
    }

    /// A save of workbook `uid` went through: AutoSave is no longer failing for it.
    fn autosave_succeeded(&mut self, uid: u64) {
        if self.grid.autosave_failed.as_ref().is_some_and(|(u, _)| *u == uid) {
            self.grid.autosave_failed = None;
        }
    }

    /// AutoSave could not save workbook `uid`: the switch shows it failing and, the first time,
    /// an info bar says why (it keeps trying, so later failures don't stack messages).
    fn autosave_failed(&mut self, uid: u64, why: String) {
        let why = if lantern_grid_engine::cmd::file::is_changed_save(&why) {
            self.ui.language.tr(lantern_grid_engine::cmd::file::SAVE_FILE_CHANGED).to_string()
        } else {
            self.ui.language.tr(&clean_error(&why)).to_string()
        };
        let first = self.grid.autosave_failed.as_ref().is_none_or(|(u, _)| *u != uid);
        if first {
            let text = self.ui.language.tr_fill(AUTOSAVE_FAILED, &[("error", why.as_str())]);
            self.notice = Some(Notice { text, kind: NoticeKind::Warning, action: None });
        }
        self.grid.autosave_failed = Some((uid, why));
    }

    /// Flip AutoSave (title-bar switch / Options ▸ Save). Persisted with the other UI
    /// preferences, so it stays as the user left it across restarts (#1901).
    pub fn toggle_autosave(&mut self) {
        self.ui.autosave = !self.ui.autosave;
    }
}

/// Appended to the open warnings while AutoSave is on.
pub(crate) const AUTOSAVE_PAUSED: &str = "AutoSave is paused for this workbook until you save it.";
/// The info bar after AutoSave's first failure to save a workbook.
pub(crate) const AUTOSAVE_FAILED: &str = "AutoSave couldn't save this workbook: {error} Your latest changes are not saved yet.";

/// Whether AutoSave saves a workbook kept at `path`: the full-fidelity kinds (`.xlsx`, `.xlsm`,
/// the native `.lgrid`), whatever the case of the extension.
pub(crate) fn autosaves(path: &str) -> bool {
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    matches!(ext.as_deref(), Some("xlsx" | "xlsm")) || ext.as_deref() == Some(lantern_grid_engine::io::NATIVE_EXTENSION)
}
