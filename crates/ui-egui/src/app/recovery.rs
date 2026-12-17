// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Crash recovery, UI half: every [`INTERVAL_MS`] the workbooks with unsaved changes are written
//! as recovery copies (`lantern_grid_engine::recovery`) on a background thread; at start, copies
//! a crash left behind raise the restore prompt ([`Recovery::prompt`]); a clean save, a close and
//! a clean exit delete a workbook's copy.

use std::collections::HashMap;
use std::path::PathBuf;

use lantern_grid_engine::recovery::{self, Entry, Snapshot};

use super::background::Background;
use super::{SheetApp, json};

/// How often the unsaved workbooks are copied.
pub(crate) const INTERVAL_MS: f64 = 60_000.0;

/// What a round of copies did: (workbook uid, its revision, the copy's id, the outcome).
type Written = Vec<(u64, u64, String, Result<(), String>)>;

#[derive(Default)]
pub(crate) struct Recovery {
    /// `monotonic_ms` of the last round of copies.
    pub(crate) last: f64,
    job: Option<Background<Written>>,
    /// The revision of each workbook (by uid) whose copy is on disk.
    written: HashMap<u64, u64>,
    /// Copies a crash left behind, while the restore prompt asks about them.
    pub(crate) prompt: Option<Vec<Entry>>,
}

impl Recovery {
    /// The copies the restore prompt asks about (empty when it isn't up).
    pub fn pending(&self) -> &[Entry] {
        self.prompt.as_deref().unwrap_or_default()
    }

    /// Whether a round of copies is being written.
    pub fn writing(&self) -> bool {
        self.job.is_some()
    }
}

impl SheetApp {
    /// Keeps recovery copies in `dir` (the app data folder's `recovery`), and raises the restore
    /// prompt for copies a crash left there.
    pub fn start_recovery(&mut self, dir: PathBuf) {
        let left = recovery::list(&dir);
        self.session.recovery_dir = Some(dir);
        self.recovery.last = crate::monotonic_ms();
        self.recovery.prompt = (!left.is_empty()).then_some(left);
    }

    /// The copies the restore prompt asks about.
    pub fn recovery_prompt(&self) -> &[Entry] {
        self.recovery.pending()
    }

    /// Once per logic pass: takes in finished copies, deletes the copies of workbooks that have no
    /// unsaved changes any more, and every [`INTERVAL_MS`] copies the changed ones off the UI
    /// thread.
    pub(super) fn recovery_tick(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.session.recovery_dir.clone() else { return };
        if let Some(done) = self.recovery.job.as_ref().and_then(|j| j.poll(ctx)) {
            self.recovery.job = None;
            match done {
                Ok(done) => {
                    for (uid, revision, id, result) in done {
                        let still_wanted = self.session.recovery_id(uid) == Some(id.as_str())
                            && self.session.documents().iter().any(|d| d.uid == uid && d.is_dirty());
                        match result {
                            // Saved or closed while it was being written: the copy goes again.
                            Ok(()) if !still_wanted => {
                                recovery::discard(&dir, &id);
                            }
                            Ok(()) => {
                                self.recovery.written.insert(uid, revision);
                            }
                            Err(e) => log::warn!("recovery copy of a workbook was not written: {e}"),
                        }
                    }
                }
                Err(e) => log::warn!("recovery copies: {e}"),
            }
        }
        // Saved, or undone back to their saved state: no copy needed.
        let clean: Vec<u64> =
            self.session.documents().iter().filter(|d| !d.is_dirty() && self.session.recovery_id(d.uid).is_some()).map(|d| d.uid).collect();
        for uid in clean {
            self.session.discard_recovery(uid);
            self.recovery.written.remove(&uid);
        }
        let docs = self.session.documents();
        self.recovery.written.retain(|uid, _| docs.iter().any(|d| d.uid == *uid));
        if self.recovery.job.is_some() {
            return;
        }
        let dirty = self.session.documents().iter().any(|d| d.is_dirty());
        let now = crate::monotonic_ms();
        let wait = INTERVAL_MS - (now - self.recovery.last);
        if wait > 0.0 {
            if dirty {
                // Hidden windows get no input: wake up for the next round.
                ctx.request_repaint_after(std::time::Duration::from_millis(wait.ceil() as u64));
            }
            return;
        }
        self.recovery.last = now;
        let written = &self.recovery.written;
        let due: Vec<Snapshot> = self.session.recovery_snapshots().into_iter().filter(|s| written.get(&s.doc) != Some(&s.revision)).collect();
        if due.is_empty() {
            return;
        }
        let job = Background::start("workbook-recovery", move || {
            due.iter().map(|s| (s.doc, s.revision, s.id.clone(), s.write(&dir).map_err(|e| e.to_string()))).collect()
        });
        match job {
            Ok(job) => self.recovery.job = Some(job),
            Err(e) => log::warn!("recovery copies not started: {e}"),
        }
    }

    /// The restore prompt's answer for copy `id`: open it as an unsaved workbook, or discard it.
    pub fn answer_recovery(&mut self, id: &str, open: bool) {
        let command = if open { "file.recovery.open" } else { "file.recovery.discard" };
        if let Err(e) = self.run(command, json!({"id": id})) {
            self.alert(e);
        }
        if open {
            self.backstage = None;
        }
        if let Some(list) = self.recovery.prompt.as_mut() {
            list.retain(|e| e.id != id);
            if list.is_empty() {
                self.recovery.prompt = None;
            }
        }
    }

    /// "Later": the copies stay for the next start.
    pub fn dismiss_recovery_prompt(&mut self) {
        self.recovery.prompt = None;
    }

    /// At a clean exit: the copies of workbooks without unsaved changes go. Those with unsaved
    /// changes stay (the session ended without them being saved or discarded).
    pub fn discard_clean_recovery(&mut self) {
        let clean: Vec<u64> = self.session.documents().iter().filter(|d| !d.is_dirty()).map(|d| d.uid).collect();
        for uid in clean {
            self.session.discard_recovery(uid);
        }
    }
}

/// The restore prompt: each copy a crash left behind, with Open and Discard, and Later.
pub(crate) fn prompt_box(app: &mut SheetApp, ctx: &egui::Context) {
    if app.message.is_some() || app.recovery.prompt.is_none() || ctx.viewport_id() != egui::ViewportId::ROOT {
        return;
    }
    let entries = app.recovery.pending().to_vec();
    let lang = app.ui.language;
    let mut answer: Option<(String, bool)> = None;
    let mut later = false;
    egui::Modal::new(egui::Id::new("lantern_grid.recovery_prompt")).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.label(egui::RichText::new(lang.tr("Recovered Workbooks")).strong());
        ui.add(egui::Label::new(lang.tr("Lantern Grid kept copies of workbooks that had unsaved changes when it last closed. Open a copy to keep working on it, or discard it.")).wrap());
        ui.add_space(8.0);
        for e in &entries {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(&e.title);
                    if let Some(p) = &e.path {
                        ui.weak(p);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(lang.tr("Discard")).clicked() {
                        answer = Some((e.id.clone(), false));
                    }
                    if ui.button(lang.tr("Open")).clicked() {
                        answer = Some((e.id.clone(), true));
                    }
                });
            });
        }
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(lang.tr("Later")).clicked() || crate::framework::escape_pressed(ui.ctx()) {
                later = true;
            }
        });
    });
    if let Some((id, open)) = answer {
        app.answer_recovery(&id, open);
    } else if later {
        app.dismiss_recovery_prompt();
    }
}
