// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! File menu: new, open, save, close, export, properties, options.

use serde_json::{Value as Json, json};

use super::{CommandSpec, Result, Session, always, bad, bool_param, cmd, edit, has_doc, ok, str_param, target_sheet, u32_param};
use crate::{DocState, EngineError};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "file.new", "New Workbook", ["File"], Some("Cmd+N"), "{sample?: \"budget\"|\"sales\"|\"grades\"}", always, new_workbook),
        cmd!(noundo "file.open", "Open…", ["File"], Some("Cmd+O"), "{path} | {name, base64}, plus {password} for a password-protected workbook, {modifyPassword} for one with a password to modify (or {readOnly: true} to open it without; Save then asks for a new file), and {csvAsText?: bool} to keep every csv/tsv/txt field as text, with no number or date conversion (lgrid, json and scjson workbooks, xlsx, xlsm, xls import, xlsb and ods data import, csv, tsv, txt)", always, open),
        cmd!(noundo "file.save", "Save", ["File"], Some("Cmd+S"), "{path?, keepFormat?: bool, overwrite?: bool} (format selected by extension; content loss requires `keepFormat: true`; replacing a changed workbook requires `overwrite: true`)", has_doc, save),
        cmd!(noundo "file.saveAs", "Save As…", ["File"], Some("Cmd+Shift+S"), "{path?, format?, keepFormat?: bool, overwrite?: bool} (.lgrid, .xlsx, .xlsm, .xltm, .csv, .tsv, .html, or .pdf for a PDF of the active sheet); without `path` the dialog opens, suggesting `format` if given", has_doc, save_as),
        cmd!(query "file.saveBytes", "Encode Workbook", [], None, "{format?: xlsx|xlsm|xltm|lgrid|csv|tsv|html} → {name, base64}", has_doc, save_bytes),
        cmd!(noundo "file.close", "Close", ["File"], Some("Cmd+W"), "{force?: bool, document?: bool} (closes the active window, or with `document` the workbook and all its windows; the workbook closes with its last window)", has_doc, close),
        cmd!(noundo "file.exportCsv", "Export as CSV", ["File", "Export"], None, "{path, sheet?, values?: bool, exactPath?: bool} → {path, bytes}: writes the cells as displayed, like Excel's Save As CSV; `values: true` writes raw values instead (full-precision numbers, ISO 8601 dates and times, TRUE/FALSE); `exactPath: true` preserves the given filename", has_doc, |s, p| export(s, p, "csv")),
        cmd!(noundo "file.exportHtml", "Save as Web Page", ["File", "Export"], None, "{path, exactPath?: bool}; `exactPath: true` preserves the given filename", has_doc, |s, p| export(s, p, "html")),
        cmd!("file.properties", "Properties", ["File"], None, "{title?, subject?, author?, company?, keywords?, description?}", has_doc, properties),
        cmd!(
            query "file.options",
            "Options",
            ["File"],
            None,
            "{} → {calculation: {mode, iterative, maxIterations, maxChange, precisionAsDisplayed}} for the active workbook (the interface opens File › Options; change settings with their own commands, e.g. formulas.calculationOptions, view.theme, app.language.set)",
            always,
            options
        ),
        cmd!(noundo "window.activate", "Switch Window", ["Window"], None, "{window} | {doc} | {index} (a window id, a workbook id, or the workbook's position in the list)", has_doc, activate_window),
        cmd!(noundo "window.close", "Close Window", ["Window"], None, "{window?, doc?, force?: bool} → {closed, document}: closes a window (the active one by default); its workbook closes with its last window, asking first when it has unsaved changes unless `force`", has_doc, close_window),
        cmd!(query "window.list", "Windows", ["Window"], None, "{} → [{window, doc, index, title, dirty, active, hidden}]", always, |s, _| Ok(s.window_list())),
    ]
}

fn new_workbook(s: &mut Session, p: &Json) -> Result<Json> {
    let i = match str_param(p, "sample") {
        Some(name) => {
            let wb = crate::sample::build(name).ok_or_else(|| bad("file.new", format!("unknown sample `{name}`")))?;
            let title = crate::sample::title(name);
            s.add_document(DocState::new(wb, None, title, crate::Trust::Local))
        }
        None => s.new_workbook(),
    };
    Ok(json!({"index": i, "title": s.doc()?.display_title()}))
}

fn open(s: &mut Session, p: &Json) -> Result<Json> {
    if let Some(result) = existing_path(s, p)? {
        return Ok(result);
    }
    if str_param(p, "base64").is_none() && str_param(p, "path").is_none() {
        s.ui_requests.push(crate::UiRequest::Dialog("open".into(), json!({})));
        return ok();
    }
    Ok(install_open(s, prepare_open(p)?))
}

fn open_path_index(s: &Session, path: &str) -> Option<usize> {
    s.documents().iter().position(|d| {
        d.path.as_deref().or_else(|| d.disk_source.as_ref().map(|(source, _)| source.as_str())).is_some_and(|source| same_file(source, path))
    })
}

fn activate_open_path(s: &mut Session, i: usize) -> Json {
    s.set_active(i);
    json!({"index": i, "alreadyOpen": true})
}

/// A parsed and calculated workbook ready to attach to the session.
pub struct PreparedOpen {
    doc: DocState,
    warnings: Vec<String>,
}

/// Checks file access on the submitting thread before returning a job that can cross threads.
pub struct OpenJob {
    params: Json,
}

impl OpenJob {
    pub fn path(path: &str) -> Result<Self> {
        crate::io::script_sandbox_check(path)?;
        Ok(Self { params: json!({"path": path}) })
    }

    pub fn params(&self) -> &Json {
        &self.params
    }

    pub fn prepare(self) -> (Json, Result<PreparedOpen>) {
        let prepared = prepare_open(&self.params);
        (self.params, prepared)
    }
}

/// Reads, imports and calculates a workbook without access to the live session.
fn prepare_open(p: &Json) -> Result<PreparedOpen> {
    let mut disk_source = None;
    let (name, bytes) = if let Some(b) = str_param(p, "base64") {
        (str_param(p, "name").unwrap_or("Book.xlsx").to_string(), crate::io::base64_decode(b).ok_or_else(|| bad("file.open", "invalid base64"))?)
    } else {
        let path = str_param(p, "path").ok_or_else(|| bad("file.open", "missing path"))?;
        let (bytes, modified) = crate::io::read_file_with_mtime(path)?;
        disk_source = Some((path.to_string(), modified));
        (path.to_string(), bytes)
    };
    let (mut wb, warnings, kind, encrypted) =
        crate::io::open_bytes_with_kind(&name, &bytes, str_param(p, "password"), bool_param(p, "csvAsText").unwrap_or(false))?;
    // A password to modify: the right one or a read-only open, or the workbook doesn't open.
    let mut read_only = false;
    if let Some(hash) = wb.write_reservation.as_ref().and_then(|r| r.password.as_ref()) {
        read_only = bool_param(p, "readOnly").unwrap_or(false);
        match str_param(p, "modifyPassword") {
            _ if read_only => {}
            None => return Err(EngineError::Other(format!("'{name}' {}", crate::io::MODIFY_PASSWORD_REQUIRED))),
            Some(pw) if !hash.verify(pw).map_err(|e| bad("file.open", e))? => {
                return Err(EngineError::Other(crate::io::WRONG_PASSWORD.into()));
            }
            Some(_) => {}
        }
    }
    wb.source_dir = str_param(p, "path").and_then(crate::io::source_dir);
    // What `CELL("filename")` reports (#1489). A workbook opened from bytes knows its name but
    // never a folder, so it reports `[name]Sheet` with none; an import reports the file it came
    // from, as Excel does, even though Save must still ask where to put the .xlsx.
    wb.source_path = match str_param(p, "path") {
        Some(path) => crate::io::source_path(path),
        None => Some(std::path::PathBuf::from(&name)),
    };
    use crate::io::FileKind;
    let imported = matches!(kind, FileKind::Ods | FileKind::Xlsb | FileKind::Xls)
        || (matches!(kind, FileKind::Csv | FileKind::Html) && FileKind::from_path(&name) == Some(FileKind::Xls));
    let title = if imported {
        format!("{} (imported).xlsx", std::path::Path::new(&name).file_stem().and_then(std::ffi::OsStr::to_str).unwrap_or("Book"))
    } else {
        std::path::Path::new(&name).file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("Book").to_string()
    };
    // An import has no save target: ordinary Save must ask for a new destination. Neither does a
    // workbook decrypted with its password, so Save never replaces the encrypted original with
    // an unprotected copy.
    let path = str_param(p, "path").filter(|_| !imported && !encrypted && !read_only).map(str::to_string);
    // Someone else may have made the file: its active content asks before it runs.
    let mut doc = DocState::new(wb, path, title, crate::Trust::FromFile);
    doc.disk_source = disk_source;
    if read_only {
        doc.read_only_source = str_param(p, "path").map(str::to_string);
    }
    doc.content_kind = Some(kind);
    Ok(PreparedOpen { doc, warnings })
}

/// Completes a background open under the ordinary command rules. If another caller opened the
/// same file in the meantime, keep the live document and discard the prepared copy.
pub fn finish_open(s: &mut Session, params: Json, prepared: Result<PreparedOpen>) -> Result<Json> {
    s.execute_with("file.open", params, |s, p, _| {
        if let Some(result) = existing_path(s, p)? {
            return Ok(result);
        }
        Ok(install_open(s, prepared?))
    })
}

/// The UI can bring an already open path forward without starting a disk read.
pub fn open_existing(s: &mut Session, params: &Json) -> Option<Result<Json>> {
    let path = str_param(params, "path").filter(|_| str_param(params, "base64").is_none())?;
    if let Err(e) = crate::io::script_sandbox_check(path) {
        return Some(Err(e));
    }
    let i = open_path_index(s, path)?;
    Some(s.execute_with("file.open", params.clone(), |s, _, _| Ok(activate_open_path(s, i))))
}

fn existing_path(s: &mut Session, p: &Json) -> Result<Option<Json>> {
    let Some(path) = str_param(p, "path").filter(|_| str_param(p, "base64").is_none()) else { return Ok(None) };
    crate::io::script_sandbox_check(path)?;
    Ok(open_path_index(s, path).map(|i| activate_open_path(s, i)))
}

fn install_open(s: &mut Session, prepared: PreparedOpen) -> Json {
    let PreparedOpen { doc, warnings } = prepared;
    // Replace an untouched blank Book1 like Excel does.
    if s.documents().len() == 1
        && s.active().is_some_and(|d| {
            d.path.is_none() && d.disk_source.is_none() && !d.is_dirty() && d.undo.is_empty() && d.wb.sheets.iter().all(|sh| sh.cells.is_empty())
        })
    {
        s.close_document(0);
    }
    let i = s.add_document(doc);
    // The decrypted-workbook notice is for the info bar, not a message box.
    let shown: Vec<&str> = warnings.iter().map(String::as_str).filter(|w| *w != crate::io::DECRYPTED_NOTICE).collect();
    if !shown.is_empty() {
        let mut message = shown.iter().take(5).copied().collect::<Vec<_>>().join("\n\n");
        if shown.len() > 5 {
            message.push_str(&format!("\n\n{} additional import warnings.", shown.len() - 5));
        }
        s.ui_requests.push(crate::UiRequest::Message(message));
    }
    let d = &s.documents()[i];
    json!({"index": i, "title": d.display_title(), "sheets": d.wb.sheets.iter().map(|s| s.name.clone()).collect::<Vec<_>>(), "warnings": warnings})
}

/// Whether two paths name one file, whatever their spelling (`./book.xlsx`, a symlink).
fn same_file(a: &str, b: &str) -> bool {
    a == b || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(x, y)| x == y)
}

fn save(s: &mut Session, p: &Json) -> Result<Json> {
    let path = match str_param(p, "path").map(str::to_string).or_else(|| s.active().and_then(|d| d.path.clone())) {
        Some(p) => p,
        None => {
            s.ui_requests.push(crate::UiRequest::Dialog("saveAs".into(), json!({})));
            return ok();
        }
    };
    // Saving as PDF prints the active sheet without changing the workbook's save state.
    let job = SaveJob::for_params(s.doc()?, path, p)?.with_backup(s.prefs.backup_on_save);
    if is_pdf(&job.path) {
        job.check_destination()?;
        return super::print::export_pdf(s, &json!({"path": job.path}));
    }
    job.check_format(bool_param(p, "keepFormat").unwrap_or(false))?;
    let result = job.write_workbook(&job.wb)?;
    drop(job);
    Ok(result.apply(s, false).expect("synchronous save still owns its document revision"))
}

/// The start of the error a save gets when its format would lose content ([`SaveJob::check_format`]).
pub const LOSSY_SAVE: &str = "would lose: ";

/// Whether an error (as text) is the one a save gets when its format would lose content.
pub fn is_lossy_save(e: &str) -> bool {
    e.contains(LOSSY_SAVE)
}

/// The person-facing sentence of a lossy-save error ("Saving as CSV keeps … would be lost."),
/// without the hint for programs.
pub fn lossy_save_text(e: &str) -> Option<String> {
    let rest = e.split_once(LOSSY_SAVE)?.1;
    Some(rest.split_once(LOSSY_HINT).map_or(rest, |(text, _)| text).trim().to_string())
}

const LOSSY_HINT: &str = " Run again with `keepFormat: true`";

/// The warning shown before a save that omits the VBA project.
pub const VBA_SAVE_LOSS: &str = "Saving in this format would remove the workbook's VBA macros.";

/// The original file's content disagrees with the format implied by its name.
pub const SAVE_FORMAT_MISMATCH: &str = "This file's contents do not match its extension. Use Save As to save to a different file.";

pub const SAVE_FILE_CHANGED: &str = "This file has changed on disk since you opened or saved it.";

pub fn is_changed_save(e: &str) -> bool {
    e == EngineError::Confirm(SAVE_FILE_CHANGED.into()).to_string()
}

fn modified(path: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|metadata| metadata.modified()).ok()
}

pub fn is_pdf(path: &str) -> bool {
    std::path::Path::new(path).extension().and_then(std::ffi::OsStr::to_str).is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Immutable snapshot of the document and the metadata needed to write it.
pub struct SaveJob {
    document: u64,
    revision: u64,
    wb: std::sync::Arc<lantern_grid_model::Workbook>,
    sheet: usize,
    path: String,
    kind: Option<crate::io::FileKind>,
    read_only_source: Option<String>,
    saving_in_place: bool,
    format_mismatch: bool,
    /// The modification time that must still match at replacement, if tracked.
    expected_mtime: Option<Option<std::time::SystemTime>>,
    /// Keep the file being replaced as `<path>.bak`.
    backup: bool,
}

impl SaveJob {
    pub fn new(d: &DocState, path: String) -> Result<Self> {
        crate::io::script_sandbox_check(&path)?;
        use crate::io::FileKind;
        let original = d.path.as_deref().filter(|src| same_file(src, &path));
        let saving_in_place = original.is_some();
        let destination_kind = FileKind::from_path(&path);
        let format_mismatch = original.zip(d.content_kind).is_some_and(|(src, content)| {
            [src, path.as_str()].into_iter().any(|name| is_pdf(name) || FileKind::from_path(name).is_some_and(|kind| kind != content))
        });
        // A workbook with an unknown or missing extension can keep its actual format in place.
        let kind = destination_kind.or(d.content_kind.filter(|k| saving_in_place && matches!(k, FileKind::Xlsx | FileKind::Json)));
        let expected_mtime = d.disk_source.as_ref().and_then(|(source, time)| time.filter(|_| same_file(source, &path)).map(Some));
        Ok(Self {
            document: d.uid,
            revision: d.revision,
            wb: d.wb.clone(),
            sheet: d.wb.active_sheet(),
            path,
            kind,
            read_only_source: d.read_only_source.clone(),
            saving_in_place,
            format_mismatch,
            expected_mtime,
            backup: false,
        })
    }

    /// Keeps the file this save replaces as `<path>.bak` when `on` ([`crate::Prefs::backup_on_save`]).
    pub fn with_backup(mut self, on: bool) -> Self {
        self.backup = on;
        self
    }

    pub fn for_params(d: &DocState, path: String, params: &Json) -> Result<Self> {
        let mut job = Self::new(d, path)?;
        if job.expected_mtime.is_some() && bool_param(params, "overwrite") == Some(true) {
            job.expected_mtime = Some(modified(&job.path));
        }
        Ok(job)
    }

    pub fn check_disk(&self) -> Result<()> {
        if self.expected_mtime.is_some_and(|expected| modified(&self.path) != expected) {
            return Err(EngineError::Confirm(SAVE_FILE_CHANGED.into()));
        }
        Ok(())
    }

    /// Checks the destination and refuses content loss unless the caller accepts it.
    pub fn check_format(&self, keep_format: bool) -> Result<()> {
        self.check_destination()?;
        if keep_format {
            return Ok(());
        }
        let Some(kind) = self.kind else { return Ok(()) };
        let lost = crate::io::save_losses(&self.wb, kind);
        let vba_loss = crate::io::drops_vba_project(&self.wb, &self.path, kind);
        if vba_loss && lost.is_empty() {
            return Err(EngineError::Other(format!(
                "{LOSSY_SAVE}{VBA_SAVE_LOSS}{LOSSY_HINT} to keep this format anyway, or save as .xlsm, .xltm or .lgrid."
            )));
        }
        if lost.is_empty() {
            return Ok(());
        }
        let format = match kind {
            crate::io::FileKind::Csv => "CSV",
            crate::io::FileKind::Tsv => "tab-separated text",
            _ => "a web page",
        };
        let lost = match lost.as_slice() {
            [one] => (*one).to_string(),
            [init @ .., last] => format!("{} and {last}", init.join(", ")),
            [] => String::new(),
        };
        let vba_warning = if vba_loss { format!(" {VBA_SAVE_LOSS}") } else { String::new() };
        let workbook_extension = if vba_loss { "xlsm" } else { "xlsx" };
        Err(EngineError::Other(format!(
            "{LOSSY_SAVE}Saving as {format} keeps only the values of the active sheet, so {lost} would be lost.{vba_warning}{LOSSY_HINT} to keep this format anyway, or save as a workbook (.{workbook_extension} or .{}) to keep everything.",
            crate::io::NATIVE_EXTENSION
        )))
    }

    fn check_destination(&self) -> Result<()> {
        if self.format_mismatch {
            return Err(bad("file.save", SAVE_FORMAT_MISMATCH));
        }
        if self.read_only_source.as_deref().is_some_and(|src| same_file(src, &self.path)) {
            return Err(bad("file.save", "is reserved by its author and open read-only. Save As to another file."));
        }
        if !self.saving_in_place && crate::io::is_legacy_native_path(&self.path) {
            return Err(bad("file.save", "Use .lgrid to save a new Lantern Grid workbook file."));
        }
        Ok(())
    }

    /// Serializes and writes the captured revision. The caller serializes writes in submission order.
    pub fn write(self) -> Result<WrittenSave> {
        // The live workbook's active sheet is atomic and changes on window activation.
        let wb = (*self.wb).clone();
        wb.set_active_sheet(self.sheet);
        self.write_workbook(&wb)
    }

    fn write_workbook(&self, wb: &lantern_grid_model::Workbook) -> Result<WrittenSave> {
        self.check_destination()?;
        self.check_disk()?;
        let rebased = crate::io::source_dir(&self.path).and_then(|f| lantern_grid_xlsx::rebase_links(wb, &f));
        let wb = rebased.as_ref().unwrap_or(wb);
        let bytes = match self.kind {
            Some(kind) => crate::io::save_bytes_as(wb, &self.path, kind)?,
            None => crate::io::save_bytes(wb, &self.path)?,
        };
        if self.backup {
            crate::io::back_up_file(&self.path)?;
        }
        let modified = crate::io::write_file_checked(&self.path, &bytes, || self.check_disk())?;
        let distinct = (self.kind == Some(crate::io::FileKind::Xlsx)).then(|| distinct_count_fields(wb));
        let full_fidelity = matches!(self.kind, Some(crate::io::FileKind::Xlsx | crate::io::FileKind::Json));
        let source = full_fidelity.then(|| crate::io::source_path(&self.path));
        Ok(WrittenSave {
            document: self.document,
            revision: self.revision,
            snapshot: self.wb.clone(),
            path: self.path.clone(),
            bytes: bytes.len(),
            distinct,
            source,
            kind: self.kind,
            modified,
        })
    }
}

pub struct WrittenSave {
    document: u64,
    revision: u64,
    snapshot: std::sync::Arc<lantern_grid_model::Workbook>,
    path: String,
    bytes: usize,
    distinct: Option<Vec<(usize, usize, usize)>>,
    // An outer Some means this was a full-fidelity save, even if the path could not be resolved.
    source: Option<Option<std::path::PathBuf>>,
    kind: Option<crate::io::FileKind>,
    modified: Option<std::time::SystemTime>,
}

impl WrittenSave {
    fn apply(self, s: &mut Session, explicit_destination: bool) -> Option<Json> {
        let index = s.document_index(self.document)?;
        let d = &mut s.docs[index];
        let same_snapshot = std::sync::Arc::ptr_eq(&self.snapshot, &d.wb);
        let current = d.revision == self.revision && same_snapshot;
        let new_destination = explicit_destination && d.path.as_deref() != Some(self.path.as_str());
        // A stale in-place write still replaced the file and must advance its disk baseline.
        if d.disk_source.as_ref().is_some_and(|(path, _)| same_file(path, &self.path))
            || (current && d.path.as_deref().is_some_and(|path| same_file(path, &self.path)))
        {
            d.disk_source = Some((self.path.clone(), self.modified));
        }
        if !current && (!new_destination || self.source.is_none()) {
            return None;
        }
        let distinct_notice = current && self.distinct.is_some_and(|fields| {
            let notice = fields.iter().any(|f| !d.distinct_disclosed.contains(f));
            d.distinct_disclosed = fields;
            notice
        });
        let clean = current && self.source.is_some();
        if let Some(file) = self.source {
            // Set the new CELL("filename") source before taking the clean snapshot. A stale
            // completion can share the live Arc after an undo, so detach it to keep it dirty.
            if d.wb.source_path != file || (!current && same_snapshot) {
                std::sync::Arc::make_mut(&mut d.wb).source_path = file;
            }
            // Track what was written so undoing to the old file's saved revision stays dirty.
            d.saved = if current { d.wb.clone() } else { self.snapshot };
            d.path = Some(self.path.clone());
            d.disk_source = Some((self.path.clone(), self.modified));
            d.content_kind = self.kind;
        }
        // Saved in full: its recovery copy is no longer needed.
        if clean {
            s.discard_recovery(self.document);
        }
        if distinct_notice {
            s.ui_requests.push(crate::UiRequest::Message(DISTINCT_COUNT_NOTICE.into()));
        }
        Some(json!({"path": self.path, "bytes": self.bytes}))
    }

    /// Applies a current save, or adopts an explicit workbook destination while preserving newer edits.
    pub fn finish(self, s: &mut Session, id: &str, params: Json) {
        // The desktop Save As picker submits file.save with an explicit path.
        let explicit_destination = id == "file.saveAs" || (id == "file.save" && str_param(&params, "path").is_some());
        if self.apply(s, explicit_destination).is_some() && s.journal_paused == 0 {
            s.push_journal(id, super::journal_params(&params));
        }
    }
}

/// Shown when a workbook with a Distinct Count PivotTable value field is saved as .xlsx for the first time (#3336): the
/// file stores a plain Count that only Lantern Grid's private marker turns back into Distinct Count.
const DISTINCT_COUNT_NOTICE: &str = "This workbook has a pivot table with a Distinct Count value field. The .xlsx file stores the field as a plain Count with a marker that only Lantern Grid reads. Refreshing the pivot table in another app can show a plain count.";

/// Every Distinct Count value field of the workbook, as (sheet, pivot, value) positions.
fn distinct_count_fields(wb: &lantern_grid_model::Workbook) -> Vec<(usize, usize, usize)> {
    let mut fields = Vec::new();
    for (si, sheet) in wb.sheets.iter().enumerate() {
        for (pi, pt) in sheet.pivots.iter().enumerate() {
            for (vi, v) in pt.values.iter().enumerate() {
                if v.func == lantern_grid_model::PivotFunc::DistinctCount {
                    fields.push((si, pi, vi));
                }
            }
        }
    }
    fields
}

fn save_as(s: &mut Session, p: &Json) -> Result<Json> {
    if str_param(p, "path").is_none() {
        // `format` picks the kind the dialog suggests (Save as Workbook after a lossy save).
        let mut params = match str_param(p, "format") {
            Some(f) => json!({"format": f}),
            None => json!({}),
        };
        if bool_param(p, "keepFormat") == Some(true) {
            params["keepFormat"] = json!(true);
        }
        s.ui_requests.push(crate::UiRequest::Dialog("saveAs".into(), params));
        return ok();
    }
    save(s, p)
}

fn save_bytes(s: &mut Session, p: &Json) -> Result<Json> {
    let fmt = str_param(p, "format").unwrap_or("xlsx");
    let d = s.doc()?;
    let title = d.display_title();
    let stem = std::path::Path::new(&title).file_stem().and_then(|x| x.to_str()).unwrap_or("Book");
    let mut name = format!("{stem}.{fmt}");
    if crate::io::is_legacy_native_path(&name) {
        name = format!("{stem}.{}", crate::io::NATIVE_EXTENSION);
    }
    // The file name goes into a PivotChart's link to its PivotTable.
    let bytes = crate::io::save_bytes(&d.wb, &name)?;
    if fmt == "xlsx" && !distinct_count_fields(&d.wb).is_empty() {
        s.ui_requests.push(crate::UiRequest::Message(DISTINCT_COUNT_NOTICE.into()));
    }
    Ok(json!({"name": name, "base64": crate::io::base64_encode(&bytes), "bytes": bytes.len()}))
}

/// File › Close closes the active window; the workbook closes with its last window.
fn close(s: &mut Session, p: &Json) -> Result<Json> {
    if !bool_param(p, "document").unwrap_or(false)
        && let Some(id) = s.active_window()
        && let Some(doc) = s.window(id).map(|w| w.doc_uid)
        && s.windows().iter().filter(|w| w.doc_uid == doc).count() > 1
    {
        s.close_window(id);
        return Ok(json!({"closed": true, "document": false}));
    }
    let force = bool_param(p, "force").unwrap_or(false);
    let d = s.doc()?;
    if d.is_dirty() && !force {
        s.ui_requests.push(crate::UiRequest::Dialog("saveChanges".into(), json!({"title": d.display_title()})));
        return Ok(json!({"closed": false, "dirty": true}));
    }
    let i = s.active_index();
    s.close_document(i);
    Ok(json!({"closed": true}))
}

fn export(s: &mut Session, p: &Json, ext: &str) -> Result<Json> {
    let path = str_param(p, "path").ok_or_else(|| bad("file.export", "missing `path`"))?.to_string();
    let d = s.doc()?;
    let wb = (*d.wb).clone();
    if p.get("sheet").is_some() {
        wb.set_active_sheet(target_sheet(s, p)?);
    }
    write_export(&wb, &path, ext, p)
}

pub(crate) fn export_path(path: &str, ext: &str, p: &Json) -> String {
    let has_suffix = path.rsplit_once('.').is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext));
    if has_suffix || bool_param(p, "exactPath") == Some(true) { path.to_string() } else { format!("{path}.{ext}") }
}

fn write_export(wb: &lantern_grid_model::Workbook, path: &str, ext: &str, p: &Json) -> Result<Json> {
    let target = export_path(path, ext, p);
    let bytes = if ext == "csv" && bool_param(p, "values").unwrap_or(false) {
        crate::io::csv_values_bytes(wb)?
    } else {
        let kind = if ext == "csv" { crate::io::FileKind::Csv } else { crate::io::FileKind::Html };
        crate::io::save_bytes_as(wb, &target, kind)?
    };
    crate::io::write_file(&target, &bytes)?;
    Ok(json!({"path": target, "bytes": bytes.len()}))
}

/// An export always writes the workbook revision selected at submission.
pub struct ExportJob {
    wb: std::sync::Arc<lantern_grid_model::Workbook>,
    sheet: usize,
    title: String,
    source_path: String,
    id: &'static str,
    params: Json,
}

impl ExportJob {
    pub fn new(s: &Session, id: &'static str, params: Json) -> Result<Self> {
        let d = s.doc()?;
        if let Some(path) = str_param(&params, "path") {
            crate::io::script_sandbox_check(path)?;
        }
        let sheet = if matches!(id, "file.exportCsv" | "file.exportHtml") && params.get("sheet").is_some() {
            target_sheet(s, &params)?
        } else {
            d.wb.active_sheet()
        };
        Ok(Self {
            wb: d.wb.clone(),
            sheet,
            title: d.display_title(),
            source_path: d.path.clone().unwrap_or_default(),
            id,
            params,
        })
    }

    pub fn write(self) -> Result<WrittenExport> {
        let wb = (*self.wb).clone();
        wb.set_active_sheet(self.sheet);
        let request = match self.id {
            "file.exportPdf" => super::print::export_pdf_snapshot(&wb, &self.title, &self.source_path, &self.params)?.1,
            "file.exportCsv" | "file.exportHtml" => {
                let path = str_param(&self.params, "path").ok_or_else(|| bad("file.export", "missing `path`"))?;
                let ext = if self.id == "file.exportCsv" { "csv" } else { "html" };
                write_export(&wb, path, ext, &self.params)?;
                None
            }
            _ => return Err(bad("file.export", "unsupported export command")),
        };
        Ok(WrittenExport { request, id: self.id, params: self.params })
    }
}

pub struct WrittenExport {
    request: Option<crate::UiRequest>,
    id: &'static str,
    params: Json,
}

impl WrittenExport {
    pub fn finish(self, s: &mut Session) {
        s.ui_requests.extend(self.request);
        if s.journal_paused == 0 {
            s.push_journal(self.id, super::journal_params(&self.params));
        }
    }
}

/// A print renders the workbook revision selected at submission, off the UI thread.
pub struct PrintJob {
    wb: std::sync::Arc<lantern_grid_model::Workbook>,
    title: String,
    source_path: String,
    params: Json,
}

impl PrintJob {
    pub fn new(s: &Session, params: Json) -> Result<Self> {
        let d = s.doc()?;
        Ok(Self { wb: d.wb.clone(), title: d.display_title(), source_path: d.path.clone().unwrap_or_default(), params })
    }

    /// Renders the print-ready PDF. Touches no session state, so it can run on a worker.
    pub fn render(self) -> Result<RenderedPrint> {
        let (bytes, pages, request) = super::print::print_snapshot(&self.wb, &self.title, &self.source_path, &self.params)?;
        Ok(RenderedPrint { bytes, pages, request, params: self.params })
    }
}

/// A rendered print job waiting to be handed to the printer.
pub struct RenderedPrint {
    bytes: Vec<u8>,
    pages: usize,
    request: Option<crate::UiRequest>,
    params: Json,
}

impl RenderedPrint {
    pub fn pages(&self) -> usize {
        self.pages
    }

    /// Records the print like the `file.print` command does and returns the PDF bytes.
    pub fn finish(self, s: &mut Session) -> Vec<u8> {
        s.ui_requests.extend(self.request);
        if s.journal_paused == 0 {
            s.push_journal("file.print", super::journal_params(&self.params));
        }
        self.bytes
    }
}

fn properties(s: &mut Session, p: &Json) -> Result<Json> {
    edit(s, |cx| {
        let pr = &mut cx.wb.props;
        for (k, slot) in [
            ("title", &mut pr.title),
            ("subject", &mut pr.subject),
            ("author", &mut pr.author),
            ("company", &mut pr.company),
            ("keywords", &mut pr.keywords),
            ("description", &mut pr.description),
        ] {
            if let Some(v) = str_param(p, k) {
                *slot = v.to_string();
            }
        }
        Ok(serde_json::to_value(&cx.wb.props).unwrap_or_default())
    })
}

/// File › Options: reports the workbook-level settings and asks the interface to show its Options
/// page. Nothing changes here; every setting has its own command.
fn options(s: &mut Session, _: &Json) -> Result<Json> {
    s.ui_requests.push(crate::UiRequest::Dialog("options".into(), json!({})));
    let calculation = s.active().map(|d| {
        let c = &d.wb.calc;
        let mode = match c.mode {
            lantern_grid_model::CalcMode::Automatic => "automatic",
            lantern_grid_model::CalcMode::AutomaticExceptTables => "automaticExceptTables",
            lantern_grid_model::CalcMode::Manual => "manual",
        };
        json!({"mode": mode, "iterative": c.iterative, "maxIterations": c.max_iterations, "maxChange": c.max_change, "precisionAsDisplayed": c.precision_as_displayed})
    });
    Ok(json!({"calculation": calculation}))
}

fn activate_window(s: &mut Session, p: &Json) -> Result<Json> {
    let id = match u32_param(p, "index").filter(|_| p.get("window").is_none_or(Json::is_null) && p.get("doc").is_none_or(Json::is_null)) {
        Some(i) => {
            let uid = s.documents().get(i as usize).map(|d| d.uid).ok_or_else(|| bad("window.activate", "no such window"))?;
            s.doc_window(uid).ok_or_else(|| bad("window.activate", "no such window"))?
        }
        None if p.get("window").is_none_or(Json::is_null) && p.get("doc").is_none_or(Json::is_null) => {
            return Err(bad("window.activate", "missing `window`"));
        }
        None => super::extra::window_param(s, "window.activate", p)?,
    };
    s.unhide_window(id);
    ok()
}

fn close_window(s: &mut Session, p: &Json) -> Result<Json> {
    let id = super::extra::window_param(s, "window.close", p)?;
    let doc = s.window(id).map(|w| w.doc_uid).unwrap_or_default();
    if s.windows().iter().filter(|w| w.doc_uid == doc).count() > 1 {
        s.close_window(id);
        return Ok(json!({"closed": true, "document": false}));
    }
    let force = bool_param(p, "force").unwrap_or(false);
    let d = s.documents().iter().find(|d| d.uid == doc).ok_or(crate::EngineError::NoDocument)?;
    if d.is_dirty() && !force {
        let title = d.display_title();
        s.activate_window(id);
        s.ui_requests.push(crate::UiRequest::Dialog("saveChanges".into(), json!({"title": title})));
        return Ok(json!({"closed": false, "dirty": true}));
    }
    s.close_window(id);
    Ok(json!({"closed": true, "document": true}))
}

#[cfg(test)]
mod background_save_tests {
    use super::*;

    fn saved_result(s: &Session) -> WrittenSave {
        let d = s.active().unwrap();
        WrittenSave {
            document: d.uid,
            revision: d.revision,
            snapshot: d.wb.clone(),
            path: "saved.xlsx".into(),
            bytes: 1,
            distinct: None,
            source: Some(Some(std::path::PathBuf::from("saved.xlsx"))),
            kind: Some(crate::io::FileKind::Xlsx),
            modified: None,
        }
    }

    #[test]
    fn background_file_jobs_check_the_submitting_threads_sandbox() {
        let mut s = Session::new();
        s.new_workbook();
        let _sandbox = crate::io::ScriptSandbox::enter();
        assert!(OpenJob::path("book.xlsx").is_err());
        assert!(SaveJob::new(s.doc().unwrap(), "book.xlsx".into()).is_err());
        assert!(ExportJob::new(&s, "file.exportCsv", json!({"path": "book.csv"})).is_err());
    }

    /// The optional backup: off, a save leaves only the workbook; on, the version it replaces stays
    /// as `<name>.bak`, one generation back.
    #[test]
    fn a_save_keeps_the_previous_version_as_bak_when_asked() {
        use lantern_grid_core::{CellRef, Value};
        let dir = std::env::temp_dir().join(format!("lantern-grid-save-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Book.xlsx");
        let bak = dir.join("Book.xlsx.bak");
        let a1 = |file: &std::path::Path| {
            let (wb, _) = crate::io::open_bytes("Book.xlsx", &std::fs::read(file).unwrap()).unwrap();
            wb.active().unwrap().value(CellRef::new(0, 0))
        };
        let mut s = Session::new();
        s.new_workbook();
        assert!(!s.prefs.backup_on_save, "off unless the person turns it on");
        let save = |s: &mut Session, text: &str| {
            s.execute("cell.set", json!({"cell": "A1", "input": text})).unwrap();
            s.execute("file.save", json!({"path": path.to_str().unwrap()})).unwrap();
        };
        save(&mut s, "one");
        save(&mut s, "two");
        assert!(!bak.exists());
        s.prefs.backup_on_save = true;
        save(&mut s, "three");
        assert_eq!((a1(&path), a1(&bak)), (Value::from("three"), Value::from("two")));
        save(&mut s, "four");
        assert_eq!((a1(&path), a1(&bak)), (Value::from("four"), Value::from("three")));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no temporary file is left");
        // A first save has nothing to keep.
        s.execute("file.save", json!({"path": dir.join("New.xlsx").to_str().unwrap()})).unwrap();
        assert!(!dir.join("New.xlsx.bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_completion_targets_the_saved_document_and_drops_stale_revisions() {
        let mut s = Session::new();
        let index = s.new_workbook();
        s.execute("cell.set", json!({"cell": "A1", "input": "1"})).unwrap();
        let stale = saved_result(&s);
        s.execute("cell.set", json!({"cell": "A1", "input": "2"})).unwrap();
        stale.finish(&mut s, "file.save", json!({}));
        assert!(s.active().unwrap().is_dirty());
        assert!(s.active().unwrap().path.is_none());

        let current = saved_result(&s);
        let other = s.new_workbook();
        current.finish(&mut s, "file.save", json!({}));
        assert_eq!(s.active_index(), other);
        assert_eq!(s.documents()[index].path.as_deref(), Some("saved.xlsx"));
        assert!(!s.documents()[index].is_dirty());
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn same_file_via_two_spellings_opens_once() {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("lantern-grid-open-alias-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("book.scjson");
    let alias = dir.join(".").join("book.scjson");
    assert_ne!(path.as_os_str(), alias.as_os_str(), "the spellings must differ");
    let bytes = crate::io::save_bytes(&lantern_grid_model::Workbook::new(), "book.lgrid").unwrap();
    std::fs::write(&path, bytes).unwrap();

    let mut session = Session::new();
    let alias = alias.to_str().unwrap();
    // Prepare a background open before the first spelling is installed.
    let (params, prepared) = OpenJob::path(alias).unwrap().prepare();
    assert!(prepared.is_ok());
    session.execute("file.open", json!({"path": path})).unwrap();
    let uid = session.doc().unwrap().uid;
    assert_eq!(session.execute("file.open", params.clone()).unwrap()["alreadyOpen"], true);
    assert_eq!(open_existing(&mut session, &params).unwrap().unwrap()["alreadyOpen"], true);
    assert_eq!(finish_open(&mut session, params, prepared).unwrap()["alreadyOpen"], true);
    assert_eq!(session.documents().len(), 1);
    assert_eq!(session.doc().unwrap().uid, uid);
    std::fs::remove_dir_all(dir).unwrap();
}
