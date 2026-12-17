//! Crash recovery: copies of unsaved workbooks in a folder the host chooses (the app data
//! folder), so a crash, power loss or logoff doesn't lose them.
//!
//! The host takes a [`Snapshot`] of each workbook with unsaved changes ([`Session::recovery_snapshot`],
//! cheap: the workbook is shared, not copied) and writes it off the UI thread ([`Snapshot::write`]).
//! Each open workbook keeps one recovery id for the session, so its next snapshot replaces the
//! last one. A clean save of the workbook ([`crate::cmd::file`]) and closing it delete its copy;
//! what is left in the folder at the next start is what a crash left behind:
//! `file.recovery.list`, `file.recovery.open` and `file.recovery.discard` offer it.
//!
//! A copy is two files: `<id>.lgrid` (the workbook, native format) and `<id>.meta.json` (its
//! title, the file it came from and when it was taken), each written atomically
//! ([`crate::io::write_file`]), the workbook first, so a listed copy always has its workbook.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lantern_grid_model::Workbook;
use serde_json::{Value as Json, json};

use crate::cmd::{CommandSpec, always, bad, cmd, str_param};
use crate::{DocState, EngineError, Result, Session, Trust};

/// The extension of a copy's workbook file.
const DATA_EXT: &str = "lgrid";
/// The ending of a copy's description file.
const META_SUFFIX: &str = ".meta.json";
/// The version of the description file.
const META_VERSION: u64 = 1;

/// A workbook with unsaved changes, ready to be written as a recovery copy.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// The copy's id: the file names in the recovery folder.
    pub id: String,
    /// The workbook's `DocState::uid` in the session that took it.
    pub doc: u64,
    /// The workbook's revision when it was taken.
    pub revision: u64,
    pub title: String,
    /// The file the workbook came from, if any.
    pub path: Option<String>,
    wb: Arc<Workbook>,
}

impl Snapshot {
    /// Writes the copy into `dir` (created if missing), replacing an earlier copy with this id.
    /// Safe to call off the UI thread.
    pub fn write(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).map_err(|e| EngineError::Other(format!("{}: {e}", dir.display())))?;
        let bytes = crate::io::save_bytes(&self.wb, "recovery.lgrid")?;
        crate::io::write_file(&data_path(dir, &self.id).to_string_lossy(), &bytes)?;
        let meta = json!({
            "version": META_VERSION,
            "id": self.id,
            "title": self.title,
            "path": self.path,
            "savedAt": now_ms(),
            "bytes": bytes.len(),
        });
        let meta = serde_json::to_vec_pretty(&meta).map_err(|e| EngineError::Other(e.to_string()))?;
        crate::io::write_file(&meta_path(dir, &self.id).to_string_lossy(), &meta)
    }
}

/// One copy in the recovery folder, as `file.recovery.list` reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub path: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub saved_at: f64,
    pub bytes: u64,
}

impl Entry {
    pub fn to_json(&self) -> Json {
        json!({"id": self.id, "title": self.title, "path": self.path, "savedAt": self.saved_at, "bytes": self.bytes})
    }
}

/// The copies in `dir`, newest first. Unreadable descriptions and copies whose workbook file is
/// missing are left out; a missing folder has none.
pub fn list(dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Entry> = read
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let id = name.strip_suffix(META_SUFFIX)?;
            if !valid_id(id) || !data_path(dir, id).is_file() {
                return None;
            }
            let meta: Json = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
            Some(Entry {
                id: id.to_string(),
                title: meta.get("title").and_then(Json::as_str).unwrap_or("Recovered workbook").to_string(),
                path: meta.get("path").and_then(Json::as_str).map(str::to_string),
                saved_at: meta.get("savedAt").and_then(Json::as_f64).unwrap_or(0.0),
                bytes: meta.get("bytes").and_then(Json::as_u64).unwrap_or(0),
            })
        })
        .collect();
    out.sort_by(|a, b| b.saved_at.total_cmp(&a.saved_at).then_with(|| a.id.cmp(&b.id)));
    out
}

/// Deletes the copy `id` from `dir` (both files). Whether there was one.
pub fn discard(dir: &Path, id: &str) -> bool {
    if !valid_id(id) {
        return false;
    }
    let data = std::fs::remove_file(data_path(dir, id)).is_ok();
    let meta = std::fs::remove_file(meta_path(dir, id)).is_ok();
    data || meta
}

/// Whether `id` can name a copy: letters, digits and `-` only, so it never leaves the folder.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn data_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.{DATA_EXT}"))
}

fn meta_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}{META_SUFFIX}"))
}

#[cfg(not(target_arch = "wasm32"))]
fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

#[cfg(target_arch = "wasm32")]
fn now_ms() -> f64 {
    0.0
}

/// A recovery id no other session picks: this process, the time and the workbook.
fn new_id(doc: u64) -> String {
    #[cfg(not(target_arch = "wasm32"))]
    let (pid, nanos) = (
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64),
    );
    #[cfg(target_arch = "wasm32")]
    let (pid, nanos) = (0u32, 0u64);
    format!("{pid:x}-{nanos:x}-{doc}")
}

impl Session {
    /// A snapshot of open workbook `doc` for its recovery copy, or `None` when it has no unsaved
    /// changes (or isn't open). Gives the workbook its recovery id the first time.
    pub fn recovery_snapshot(&mut self, doc: u64) -> Option<Snapshot> {
        let d = self.docs.iter().find(|d| d.uid == doc && d.is_dirty())?;
        let (title, path, revision, wb) = (d.display_title(), d.path.clone(), d.revision, d.wb.clone());
        let id = self.recovery_ids.entry(doc).or_insert_with(|| new_id(doc)).clone();
        Some(Snapshot { id, doc, revision, title, path, wb })
    }

    /// Snapshots of every open workbook with unsaved changes.
    pub fn recovery_snapshots(&mut self) -> Vec<Snapshot> {
        let docs: Vec<u64> = self.docs.iter().filter(|d| d.is_dirty()).map(|d| d.uid).collect();
        docs.into_iter().filter_map(|uid| self.recovery_snapshot(uid)).collect()
    }

    /// The recovery id of open workbook `doc`, once it has one.
    pub fn recovery_id(&self, doc: u64) -> Option<&str> {
        self.recovery_ids.get(&doc).map(String::as_str)
    }

    /// Deletes the recovery copy of open workbook `doc` (it was saved, or closed on purpose).
    pub fn discard_recovery(&mut self, doc: u64) {
        if let Some(id) = self.recovery_ids.remove(&doc)
            && let Some(dir) = &self.recovery_dir
        {
            discard(dir, &id);
        }
    }

    fn recovery_folder(&self, cmd: &str) -> Result<PathBuf> {
        self.recovery_dir.clone().ok_or_else(|| bad(cmd, "this session keeps no recovery copies"))
    }
}

pub(crate) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "file.recovery.list", "Recovered Workbooks", [], None, "{} → [{id, title, path, savedAt, bytes}]: copies of unsaved workbooks a crash left behind, newest first", always, list_cmd),
        cmd!(noundo "file.recovery.open", "Open Recovered Workbook", [], None, "{id} → opens the copy as a new unsaved workbook (it stays in the folder until that workbook is saved or closed)", always, open_cmd),
        cmd!(noundo "file.recovery.discard", "Discard Recovered Workbook", [], None, "{id} → {discarded}: deletes that copy only", always, discard_cmd),
    ]
}

fn id_param<'a>(cmd: &str, p: &'a Json) -> Result<&'a str> {
    let id = str_param(p, "id").ok_or_else(|| bad(cmd, "missing `id`"))?;
    if !valid_id(id) {
        return Err(bad(cmd, "`id` must be the id of a copy from file.recovery.list"));
    }
    Ok(id)
}

fn list_cmd(s: &mut Session, _: &Json) -> Result<Json> {
    let dir = s.recovery_folder("file.recovery.list")?;
    // This session's own copies are of workbooks that are still open.
    let live: Vec<&String> = s.recovery_ids.values().collect();
    Ok(Json::Array(list(&dir).iter().filter(|e| !live.contains(&&e.id)).map(Entry::to_json).collect()))
}

fn open_cmd(s: &mut Session, p: &Json) -> Result<Json> {
    const CMD: &str = "file.recovery.open";
    let id = id_param(CMD, p)?.to_string();
    let dir = s.recovery_folder(CMD)?;
    if s.recovery_ids.values().any(|v| *v == id) {
        return Err(bad(CMD, "that copy is of a workbook open in this session"));
    }
    let entry = list(&dir).into_iter().find(|e| e.id == id).ok_or_else(|| bad(CMD, "no such copy"))?;
    let bytes = std::fs::read(data_path(&dir, &id)).map_err(|e| EngineError::Other(format!("{id}: {e}")))?;
    let (wb, warnings) = crate::io::open_bytes("recovery.lgrid", &bytes)?;
    // A copy is read from disk like any file; it opens unsaved, with no file of its own, so
    // saving it never replaces a file that may have changed since without asking where.
    let title = format!("{} (Recovered)", std::path::Path::new(&entry.title).file_stem().and_then(|t| t.to_str()).unwrap_or("Book"));
    let mut doc = DocState::new(wb, None, title, Trust::FromFile);
    doc.saved = Arc::new((*doc.wb).clone());
    let uid = doc.uid;
    let i = s.add_document(doc);
    // Its next copy replaces this one; saving or closing it deletes it.
    s.recovery_ids.insert(uid, id.clone());
    let d = &s.documents()[i];
    Ok(json!({"index": i, "id": id, "title": d.display_title(), "path": entry.path, "savedAt": entry.saved_at, "warnings": warnings}))
}

fn discard_cmd(s: &mut Session, p: &Json) -> Result<Json> {
    const CMD: &str = "file.recovery.discard";
    let id = id_param(CMD, p)?;
    let dir = s.recovery_folder(CMD)?;
    Ok(json!({"discarded": discard(&dir, id)}))
}

#[cfg(test)]
mod tests {
    use lantern_grid_core::CellRef;
    use serde_json::json;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lantern-grid-recovery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn session(dir: &Path) -> Session {
        let mut s = Session::new();
        s.recovery_dir = Some(dir.to_path_buf());
        s
    }

    /// Every sheet's name and every cell's value and formula, to compare two workbooks.
    fn content(wb: &Workbook) -> Vec<(String, Vec<(CellRef, String, Option<String>)>)> {
        wb.sheets
            .iter()
            .map(|sh| {
                let mut cells: Vec<_> = sh.cells.iter().map(|(at, c)| (at, format!("{:?}", c.value), c.formula.as_ref().map(|f| f.text.to_string()))).collect();
                cells.sort_by_key(|(at, ..)| (at.row, at.col));
                (sh.name.clone(), cells)
            })
            .collect()
    }

    fn ids(s: &mut Session) -> Vec<String> {
        let list = s.execute("file.recovery.list", json!({})).unwrap();
        list.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn a_copy_is_written_listed_reopened_discarded_and_dropped_by_a_clean_save() {
        let dir = temp("cycle");
        let mut s = session(&dir);
        s.new_workbook();
        let first = s.doc().unwrap().uid;
        assert!(s.recovery_snapshot(first).is_none(), "nothing unsaved, nothing to keep");
        s.execute("cell.set", json!({"cell": "A1", "input": "hello"})).unwrap();
        s.execute("home.insertSheet", json!({})).unwrap();
        s.execute("cell.set", json!({"cell": "B2", "input": "=1+2"})).unwrap();
        let a = s.recovery_snapshot(first).unwrap();
        a.write(&dir).unwrap();
        // The next copy of the same workbook replaces the last one.
        assert_eq!(s.recovery_snapshot(first).unwrap().id, a.id);
        a.write(&dir).unwrap();
        s.new_workbook();
        s.execute("cell.set", json!({"cell": "A1", "input": "other"})).unwrap();
        let second = s.doc().unwrap().uid;
        let b = s.recovery_snapshots().into_iter().find(|x| x.doc == second).unwrap();
        b.write(&dir).unwrap();
        assert_ne!(a.id, b.id);
        // The session that wrote them doesn't list its own open workbooks' copies.
        assert!(ids(&mut s).is_empty());

        // After a crash: a new session finds both.
        let mut t = session(&dir);
        let mut found = ids(&mut t);
        found.sort();
        let mut want = vec![a.id.clone(), b.id.clone()];
        want.sort();
        assert_eq!(found, want);
        let entry = list(&dir).into_iter().find(|e| e.id == a.id).unwrap();
        assert_eq!(entry.title, "Book1");
        assert!(entry.saved_at > 0.0 && entry.bytes > 0);

        // Reopened, it equals the original, unsaved and without a file.
        let r = t.execute("file.recovery.open", json!({"id": a.id})).unwrap();
        assert_eq!(r["title"], "Book1 (Recovered)");
        let original = s.documents().iter().find(|d| d.uid == first).unwrap().wb.clone();
        let d = t.doc().unwrap();
        assert_eq!(content(&d.wb), content(&original));
        assert!(d.is_dirty() && d.path.is_none());
        assert_eq!(d.trust, Trust::FromFile);
        assert!(t.execute("file.recovery.open", json!({"id": a.id})).is_err(), "already open here");

        // Discarding removes only that copy.
        let r = t.execute("file.recovery.discard", json!({"id": b.id})).unwrap();
        assert_eq!(r["discarded"], true);
        assert_eq!(ids(&mut session(&dir)), vec![a.id.clone()]);
        assert!(data_path(&dir, &a.id).is_file());

        // A clean save of the reopened workbook deletes its copy.
        let saved = dir.join("saved").join("book.lgrid");
        std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
        t.execute("file.save", json!({"path": saved})).unwrap();
        assert!(!data_path(&dir, &a.id).exists() && !meta_path(&dir, &a.id).exists());
        assert!(ids(&mut session(&dir)).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_a_workbook_deletes_its_copy() {
        let dir = temp("close");
        let mut s = session(&dir);
        s.new_workbook();
        s.execute("cell.set", json!({"cell": "A1", "input": "x"})).unwrap();
        let uid = s.doc().unwrap().uid;
        let snap = s.recovery_snapshot(uid).unwrap();
        snap.write(&dir).unwrap();
        assert!(data_path(&dir, &snap.id).is_file());
        s.execute("file.close", json!({"force": true, "document": true})).unwrap();
        assert!(!data_path(&dir, &snap.id).exists());
        assert!(s.recovery_id(uid).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ids_never_leave_the_folder_and_no_folder_means_no_copies() {
        let dir = temp("ids");
        let mut s = session(&dir);
        let long = "a".repeat(65);
        for id in ["", "../x", "a/b", "a\\b", "..", "x.y", long.as_str()] {
            assert!(!valid_id(id), "{id}");
            assert!(s.execute("file.recovery.open", json!({"id": id})).is_err(), "{id}");
            assert!(s.execute("file.recovery.discard", json!({"id": id})).is_err(), "{id}");
        }
        assert!(valid_id("1a2b-3c-7"));
        assert!(ids(&mut s).is_empty(), "a missing folder has no copies");
        let mut none = Session::new();
        none.new_workbook();
        assert!(none.execute("file.recovery.list", json!({})).is_err());
        assert!(none.execute("file.recovery.open", json!({"id": "1-2-3"})).is_err());
        assert_eq!(none.documents().len(), 1);
    }
}
