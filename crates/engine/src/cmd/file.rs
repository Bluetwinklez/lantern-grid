// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! File menu: new, open, save, close, export, properties, options.

use serde_json::{Value as Json, json};

use super::{CommandSpec, Result, Session, always, bad, bool_param, cmd, edit, has_doc, ok, str_param, target_sheet, u32_param};
use crate::{DocState, EngineError};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "file.new", "New Workbook", ["File"], Some("Cmd+N"), "{sample?: \"budget\"|\"sales\"|\"grades\"}", always, new_workbook),
        cmd!(noundo "file.open", "Open…", ["File"], Some("Cmd+O"), "{path} | {name, base64}, plus {password} for a password-protected workbook, {modifyPassword} for one with a password to modify (or {readOnly: true} to open it without; Save then asks for a new file), and {csvAsText?: bool} to keep every csv/tsv/txt field as text, with no number or date conversion (lgrid, json and scjson workbooks, xlsx, xlsm, xls import, xlsb and ods data import, csv, tsv, txt)", always, open),
        cmd!(noundo "file.save", "Save", ["File"], Some("Cmd+S"), "{path?, keepFormat?: bool} (xlsx by default, with .lgrid/.csv/.tsv/.html/.pdf selected by extension; a csv/tsv/html save that would lose other sheets or formulas is refused unless `keepFormat: true`)", has_doc, save),
        cmd!(noundo "file.saveAs", "Save As…", ["File"], Some("Cmd+Shift+S"), "{path, keepFormat?: bool} (.lgrid, .xlsx, .csv, .tsv, .html, or .pdf for a PDF of the active sheet); without `path` the dialog opens, suggesting `format` if given", has_doc, save_as),
        cmd!(query "file.saveBytes", "Encode Workbook", [], None, "{format?: xlsx|lgrid|csv|tsv|html} → {name, base64}", has_doc, save_bytes),
        cmd!(noundo "file.close", "Close", ["File"], Some("Cmd+W"), "{force?: bool, document?: bool} (closes the active window, or with `document` the workbook and all its windows; the workbook closes with its last window)", has_doc, close),
        cmd!(noundo "file.exportCsv", "Export as CSV", ["File", "Export"], None, "{path, sheet?, values?: bool} → {path, bytes}: writes the cells as displayed, like Excel's Save As CSV; `values: true` writes raw values instead (full-precision numbers, ISO 8601 dates and times, TRUE/FALSE)", has_doc, |s, p| export(s, p, "csv")),
        cmd!(noundo "file.exportHtml", "Save as Web Page", ["File", "Export"], None, "{path}", has_doc, |s, p| export(s, p, "html")),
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
    if let Some(path) = str_param(p, "path").filter(|_| str_param(p, "base64").is_none())
        && let Some(result) = activate_open_path(s, path)
    {
        return Ok(result);
    }
    if str_param(p, "base64").is_none() && str_param(p, "path").is_none() {
        s.ui_requests.push(crate::UiRequest::Dialog("open".into(), json!({})));
        return ok();
    }
    Ok(install_open(s, prepare_open(p)?))
}

fn activate_open_path(s: &mut Session, path: &str) -> Option<Json> {
    let i = s.documents().iter().position(|d| d.path.as_deref() == Some(path))?;
    s.set_active(i);
    Some(json!({"index": i, "alreadyOpen": true}))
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
    let (name, bytes) = if let Some(b) = str_param(p, "base64") {
        (str_param(p, "name").unwrap_or("Book.xlsx").to_string(), crate::io::base64_decode(b).ok_or_else(|| bad("file.open", "invalid base64"))?)
    } else {
        let path = str_param(p, "path").ok_or_else(|| bad("file.open", "missing path"))?;
        (path.to_string(), crate::io::read_file(path)?)
    };
    let format = lantern_grid_xlsx::sniff(&bytes);
    let encrypted = format == lantern_grid_xlsx::Format::Encrypted;
    let (mut wb, warnings) = crate::io::open_bytes_with(&name, &bytes, str_param(p, "password"), bool_param(p, "csvAsText").unwrap_or(false))?;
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
    let imported =
        matches!(crate::io::FileKind::from_path(&name), Some(crate::io::FileKind::Ods | crate::io::FileKind::Xlsb | crate::io::FileKind::Xls))
            || matches!(format, lantern_grid_xlsx::Format::Ods | lantern_grid_xlsx::Format::Xlsb | lantern_grid_xlsx::Format::Xls);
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
    if read_only {
        doc.read_only_source = str_param(p, "path").map(str::to_string);
    }
    if crate::io::FileKind::from_path(&name).is_none() && format == lantern_grid_xlsx::Format::Xlsx {
        doc.content_kind = Some(crate::io::FileKind::Xlsx);
    }
    Ok(PreparedOpen { doc, warnings })
}

/// Completes a background open under the ordinary command rules. If another caller opened the
/// same file in the meantime, keep the live document and discard the prepared copy.
pub fn finish_open(s: &mut Session, params: Json, prepared: Result<PreparedOpen>) -> Result<Json> {
    s.execute_with("file.open", params, |s, p, _| {
        if let Some(path) = str_param(p, "path").filter(|_| str_param(p, "base64").is_none())
            && let Some(result) = activate_open_path(s, path)
        {
            return Ok(result);
        }
        Ok(install_open(s, prepared?))
    })
}

/// The UI can bring an already open path forward without starting a disk read.
pub fn open_existing(s: &mut Session, params: &Json) -> Option<Result<Json>> {
    let path = str_param(params, "path").filter(|_| str_param(params, "base64").is_none())?;
    s.documents().iter().any(|d| d.path.as_deref() == Some(path)).then(|| {
        s.execute_with("file.open", params.clone(), |s, _, _| Ok(activate_open_path(s, path).expect("path was found")))
    })
}

fn install_open(s: &mut Session, prepared: PreparedOpen) -> Json {
    let PreparedOpen { doc, warnings } = prepared;
    // Replace an untouched blank Book1 like Excel does.
    if s.documents().len() == 1
        && s.active().is_some_and(|d| d.path.is_none() && !d.is_dirty() && d.undo.is_empty() && d.wb.sheets.iter().all(|sh| sh.cells.is_empty()))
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
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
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
    let job = SaveJob::snapshot(s.doc()?, path);
    if is_pdf(&job.path) {
        job.check_destination()?;
        return super::print::export_pdf(s, &json!({"path": job.path}));
    }
    job.check_format(bool_param(p, "keepFormat").unwrap_or(false))?;
    let result = job.write_workbook(&job.wb)?;
    drop(job);
    Ok(result.apply(s).expect("synchronous save still owns its document revision"))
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
}

impl SaveJob {
    pub fn new(d: &DocState, path: String) -> Result<Self> {
        crate::io::script_sandbox_check(&path)?;
        Ok(Self::snapshot(d, path))
    }

    fn snapshot(d: &DocState, path: String) -> Self {
        // The document's own file keeps the format its content had when opened.
        let saving_in_place = d.path.as_deref() == Some(path.as_str());
        let kind = crate::io::FileKind::from_path(&path).or(d.content_kind.filter(|_| saving_in_place));
        Self {
            document: d.uid,
            revision: d.revision,
            wb: d.wb.clone(),
            sheet: d.wb.active_sheet(),
            path,
            kind,
            read_only_source: d.read_only_source.clone(),
            saving_in_place,
        }
    }

    /// Refuses a save whose format (CSV, tab-separated text, a web page) would lose content the
    /// workbook has (other sheets, formulas), unless `keep_format`: such a save keeps only the
    /// active sheet's values, so Save must not drop the rest without asking.
    pub fn check_format(&self, keep_format: bool) -> Result<()> {
        if keep_format {
            return Ok(());
        }
        let Some(kind) = self.kind else { return Ok(()) };
        let lost = crate::io::save_losses(&self.wb, kind);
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
        Err(EngineError::Other(format!(
            "{LOSSY_SAVE}Saving as {format} keeps only the values of the active sheet, so {lost} would be lost.{LOSSY_HINT} to keep this format anyway, or save as a workbook (.xlsx or .{}) to keep everything.",
            crate::io::NATIVE_EXTENSION
        )))
    }

    fn check_destination(&self) -> Result<()> {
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
        let rebased = crate::io::source_dir(&self.path).and_then(|f| lantern_grid_xlsx::rebase_links(wb, &f));
        let wb = rebased.as_ref().unwrap_or(wb);
        let bytes = match self.kind {
            Some(kind) => crate::io::save_bytes_as(wb, &self.path, kind)?,
            None => crate::io::save_bytes(wb, &self.path)?,
        };
        crate::io::write_file(&self.path, &bytes)?;
        let distinct = (self.kind == Some(crate::io::FileKind::Xlsx)).then(|| distinct_count_fields(wb));
        let full_fidelity = matches!(self.kind, Some(crate::io::FileKind::Xlsx | crate::io::FileKind::Json));
        let source = full_fidelity.then(|| crate::io::source_path(&self.path));
        Ok(WrittenSave {
            document: self.document,
            revision: self.revision,
            snapshot: std::sync::Arc::downgrade(&self.wb),
            path: self.path.clone(),
            bytes: bytes.len(),
            distinct,
            source,
        })
    }
}

pub struct WrittenSave {
    document: u64,
    revision: u64,
    snapshot: std::sync::Weak<lantern_grid_model::Workbook>,
    path: String,
    bytes: usize,
    distinct: Option<Vec<(usize, usize, usize)>>,
    // An outer Some means this was a full-fidelity save, even if the path could not be resolved.
    source: Option<Option<std::path::PathBuf>>,
}

impl WrittenSave {
    fn apply(self, s: &mut Session) -> Option<Json> {
        let index = s.document_index(self.document)?;
        let d = &mut s.docs[index];
        if d.revision != self.revision || self.snapshot.as_ptr() != std::sync::Arc::as_ptr(&d.wb) {
            return None;
        }
        let distinct_notice = self.distinct.is_some_and(|fields| {
            let notice = fields.iter().any(|f| !d.distinct_disclosed.contains(f));
            d.distinct_disclosed = fields;
            notice
        });
        let clean = self.source.is_some();
        if let Some(file) = self.source {
            // Set the new CELL("filename") source before taking the clean snapshot.
            if d.wb.source_path != file {
                std::sync::Arc::make_mut(&mut d.wb).source_path = file;
            }
            d.saved = d.wb.clone();
            d.path = Some(self.path.clone());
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

    /// Updates the live session only if the saved document still has the captured revision.
    pub fn finish(self, s: &mut Session, id: &str, params: Json) {
        if self.apply(s).is_some() && s.journal_paused == 0 {
            s.push_journal(id, super::journal_params(&params));
        }
    }
}

/// Shown when a workbook with a Distinct Count PivotTable value field is saved as .xlsx for the first time (#3336): the
/// file stores a plain Count that only Lantern Grid's private marker turns back into Distinct Count.
const DISTINCT_COUNT_NOTICE: &str = "This workbook has a PivotTable with a Distinct Count value field. In the .xlsx file it is stored as a plain Count plus a marker that only Lantern Grid reads, so Excel's Refresh turns it into a plain count.";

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
        let params = match str_param(p, "format") {
            Some(f) => json!({"format": f}),
            None => json!({}),
        };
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

fn write_export(wb: &lantern_grid_model::Workbook, path: &str, ext: &str, p: &Json) -> Result<Json> {
    let target = if path.ends_with(&format!(".{ext}")) { path.to_string() } else { format!("{path}.{ext}") };
    let bytes = if ext == "csv" && bool_param(p, "values").unwrap_or(false) {
        crate::io::csv_values_bytes(wb)?
    } else {
        crate::io::save_bytes(wb, &target)?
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
            snapshot: std::sync::Arc::downgrade(&d.wb),
            path: "saved.xlsx".into(),
            bytes: 1,
            distinct: None,
            source: Some(Some(std::path::PathBuf::from("saved.xlsx"))),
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
