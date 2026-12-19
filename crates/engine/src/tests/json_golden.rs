// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Byte-for-byte checks on the native JSON workbook (`.lgrid`, formerly `.json` and `.scjson`). The files in
//! `crates/engine/tests/golden` were written before the format moved to `lantern-lantern-grid-format`
//! (Bluetwinklez/lantern-libs). Saving the same workbook must give the same bytes, and opening a
//! golden file and saving it again must give it back.
//! `LANTERN_GRID_BLESS_GOLDEN=1` rewrites them. Only do that for a deliberate format change.

use std::path::PathBuf;

use serde_json::json;

use super::s;
use crate::Session;

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("golden").join(name)
}

fn check(name: &str, actual: &[u8]) {
    let path = golden(name);
    if std::env::var_os("LANTERN_GRID_BLESS_GOLDEN").is_some() {
        std::fs::write(&path, actual).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        return;
    }
    let expected = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(expected == actual, "{name} changed ({} bytes, golden has {})", actual.len(), expected.len());
}

fn save(s: &mut Session) -> Vec<u8> {
    let r = s.execute("file.saveBytes", json!({"format": "lgrid"})).unwrap();
    assert!(r["name"].as_str().unwrap().ends_with(".lgrid"));
    crate::io::base64_decode(r["base64"].as_str().unwrap()).unwrap()
}

fn open(s: &mut Session, name: &str, bytes: &[u8]) {
    s.execute("file.open", json!({"name": name, "base64": crate::io::base64_encode(bytes)})).unwrap();
}

/// A workbook with text, numbers, a formula, a style, a number format, a second sheet and a macro.
fn book() -> Session {
    let mut s = s();
    for (cell, input) in [("A1", "Item"), ("B1", "Qty"), ("A2", "Äpfel ✓"), ("B2", "3.5"), ("A3", "Pears"), ("B3", "2"), ("B4", "=SUM(B2:B3)")] {
        s.execute("cell.set", json!({"cell": cell, "input": input})).unwrap();
    }
    s.execute("home.bold", json!({"range": "A1:B1"})).unwrap();
    s.execute("home.numberFormat", json!({"range": "B2:B4", "format": "0.00"})).unwrap();
    s.execute("macro.save", json!({"name": "Fill", "steps": [{"command": "cell.set", "params": {"cell": "C1", "input": "x"}}]})).unwrap();
    s
}

#[test]
fn a_save_writes_the_golden_workbook_bytes() {
    let mut s = book();
    check("book.json", &save(&mut s));
}

#[test]
fn the_golden_workbook_opens_and_saves_back_unchanged() {
    let bytes = std::fs::read(golden("book.json")).unwrap();
    for name in ["book.json", "book.scjson", "book.LGRID"] {
        let mut s = s();
        open(&mut s, name, &bytes);
        assert_eq!(super::v(&s, "B4"), lantern_grid_core::Value::Number(5.5), "{name}");
        assert!(save(&mut s) == bytes, "{name} saved back differently");
    }
}

#[test]
fn the_legacy_byte_save_formats_return_a_lgrid_name() {
    let mut s = book();
    let expected = save(&mut s);
    for format in ["json", "scjson"] {
        let saved = s.execute("file.saveBytes", json!({"format": format})).unwrap();
        assert!(saved["name"].as_str().unwrap().ends_with(".lgrid"));
        assert_eq!(crate::io::base64_decode(saved["base64"].as_str().unwrap()).unwrap(), expected);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn legacy_workbook_saves_in_place_and_save_as_creates_a_lgrid_copy() {
    let dir = std::env::temp_dir().join(format!("lantern-grid-native-{}-{}", std::process::id(), super::unique_nonce()));
    std::fs::create_dir(&dir).unwrap();
    let bytes = std::fs::read(golden("book.json")).unwrap();
    for ext in ["json", "scjson"] {
        let legacy = dir.join(format!("from-{ext}.{ext}"));
        let native = legacy.with_extension("lgrid");
        let mut session = s();
        std::fs::write(&legacy, &bytes).unwrap();
        std::fs::write(&native, b"existing sibling").unwrap();
        session.execute("file.open", json!({"path": legacy})).unwrap();
        assert_eq!(super::v(&session, "B4"), lantern_grid_core::Value::Number(5.5));
        session.execute("cell.set", json!({"cell": "B3", "input": "8"})).unwrap();
        let saved = session.execute("file.save", json!({})).unwrap();
        assert_eq!(saved["path"].as_str(), legacy.to_str());
        assert_eq!(std::fs::read(&native).unwrap().as_slice(), b"existing sibling");
        let updated = std::fs::read(&legacy).unwrap();
        assert_ne!(updated, bytes);
        std::fs::remove_file(&native).unwrap();

        let saved = session.execute("file.saveAs", json!({"path": native})).unwrap();
        assert_eq!(saved["path"].as_str(), native.to_str());
        assert_eq!(std::fs::read(&legacy).unwrap(), updated);
        assert_eq!(std::fs::read(&native).unwrap(), updated);
        let mut reopened = s();
        reopened.execute("file.open", json!({"path": native})).unwrap();
        assert_eq!(super::v(&reopened, "B4"), lantern_grid_core::Value::Number(11.5));

        let legacy_copy = legacy.with_file_name("new.scjson");
        let error = session.execute("file.saveAs", json!({"path": legacy_copy})).unwrap_err();
        assert!(error.to_string().contains(".lgrid"));
        assert!(!legacy_copy.exists());
        std::fs::remove_file(legacy).unwrap();
        std::fs::remove_file(native).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn editing_during_background_save_as_keeps_the_new_path_for_the_next_save() {
    use crate::cmd::file::SaveJob;

    let dir = std::env::temp_dir().join(format!("lantern-grid-save-as-{}-{}", std::process::id(), super::unique_nonce()));
    std::fs::create_dir(&dir).unwrap();
    let bytes = std::fs::read(golden("book.json")).unwrap();
    for (ext, command) in [("json", "file.saveAs"), ("scjson", "file.save")] {
        let legacy = dir.join(format!("from-{ext}.{ext}"));
        let native = legacy.with_extension("lgrid");
        let path = native.to_str().unwrap();
        std::fs::write(&legacy, &bytes).unwrap();
        let mut session = s();
        session.execute("file.open", json!({"path": legacy})).unwrap();
        session.execute("cell.set", json!({"cell": "B3", "input": "8"})).unwrap();

        let job = SaveJob::new(session.doc().unwrap(), path.into()).unwrap();
        job.check_format(false).unwrap();
        session.execute("cell.set", json!({"cell": "B3", "input": "9"})).unwrap();
        job.write().unwrap().finish(&mut session, command, json!({"path": path}));

        let doc = session.doc().unwrap();
        assert_eq!(doc.path.as_deref(), Some(path));
        assert!(doc.is_dirty());
        let mut reopened = s();
        open(&mut reopened, "snapshot.lgrid", &std::fs::read(&native).unwrap());
        assert_eq!(super::v(&reopened, "B3"), lantern_grid_core::Value::Number(8.0));

        let saved = session.execute("file.save", json!({})).unwrap();
        assert_eq!(saved["path"].as_str(), Some(path));
        assert!(!session.doc().unwrap().is_dirty());
        assert_eq!(std::fs::read(&legacy).unwrap(), bytes);
        open(&mut reopened, "updated.lgrid", &std::fs::read(&native).unwrap());
        assert_eq!(super::v(&reopened, "B3"), lantern_grid_core::Value::Number(9.0));
        std::fs::remove_file(legacy).unwrap();
        std::fs::remove_file(native).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn macros_in_a_newer_format_are_written_back_as_the_file_held_them() {
    // The save that splices kept macros back into `macros` goes through a JSON value.
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(golden("book.json")).unwrap()).unwrap();
    v["macros"].as_array_mut().unwrap().push(json!({"name": "Future", "v": lantern_grid_model::MACRO_VERSION + 1, "extra": [1, 2]}));
    let mut s = s();
    open(&mut s, "kept.json", &serde_json::to_vec_pretty(&v).unwrap());
    check("kept.json", &save(&mut s));
}

#[test]
fn what_is_not_a_json_workbook_says_so() {
    let err = crate::io::open_bytes("bad.json", b"{\"sheets\": 7}").unwrap_err().to_string();
    check("bad.error.txt", err.as_bytes());
}
