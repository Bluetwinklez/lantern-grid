// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! The fonts installed on the machine, so the font list can offer them and cells can render with
//! them (#4).
//!
//! egui has no font discovery of its own and panics when asked for a family that was never bound
//! to font data. So we do both halves: scan the platform's font folders for family names (a read
//! of each font file's `name` table — damaged or unreadable files yield nothing, never a panic),
//! and bind the files a workbook actually uses into the families
//! [`theme::font_definitions`](crate::theme::font_definitions) assembles.
//!
//! Native only: on wasm there are no system fonts, every function here reports "nothing", and the
//! font list is the standard [`crate::ribbon::FONTS`] set.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;

/// A font file is skipped by the scan past this size: a catalog only needs each face's name, and a
/// damaged or enormous file must not turn startup into a long read.
#[cfg(not(target_arch = "wasm32"))]
const MAX_FONT_FILE: u64 = 64 << 20;

/// Reads a font file of at most [`MAX_FONT_FILE`] bytes, even when it grows after it was found.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_font(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    #[cfg(test)]
    READ_ATTEMPTS.with(|count| count.set(count.get() + 1));
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_FONT_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FONT_FILE + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_FONT_FILE).then_some(bytes)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    static READ_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Share successful loads between role fonts, script fallbacks and workbook bindings. A collection
/// shares one blob for all its faces, but each requested index must be valid.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn font_file(path: &std::path::Path, index: u32) -> Option<egui::epaint::text::Blob> {
    use egui::epaint::text::Blob;
    static FILES: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Blob>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
    let mut files = FILES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(blob) = files.get(path) {
        let bytes: &[u8] = (**blob).as_ref();
        return crate::theme::font_parses(bytes, index).then(|| blob.clone());
    }
    let bytes = read_font(path)?;
    if !crate::theme::font_parses(&bytes, index) {
        log::warn!("skipping font {} (face {index}): not a font file egui can read", path.display());
        return None;
    }
    let blob: Blob = std::sync::Arc::new(bytes);
    files.insert(path.to_path_buf(), blob.clone());
    Some(blob)
}

fn face_data(face: &Face) -> Option<egui::FontData> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let blob = font_file(&face.path, face.index)?;
        Some(egui::FontData::from_blob(blob, face.index))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = face;
        None
    }
}

/// A face keeps at most this many family names, so a hostile `name` table can't grow the catalog.
#[cfg(not(target_arch = "wasm32"))]
const MAX_FAMILY_NAMES: usize = 16;

/// One face of one installed font file.
#[derive(Clone, Debug)]
pub struct Face {
    /// Typographic family name, e.g. `"Segoe UI"` (the English one when the font has it): what the
    /// font list shows.
    pub family: String,
    /// Every family name the face carries, `family` first, then each language's typographic and
    /// legacy family names (`"Malgun Gothic"`, `"맑은 고딕"`). A workbook may name the font by any of
    /// them: Korean Excel saves `맑은 고딕` (#1898).
    pub names: Vec<String>,
    /// The file the face lives in.
    pub path: PathBuf,
    /// Face index within the file (collections hold several, e.g. a family's Regular and Bold).
    pub index: u32,
    /// Weight implied by the face's style name (400 = regular).
    pub weight: f32,
    /// Whether the style name reads as italic or oblique.
    pub italic: bool,
}

/// The font folders of the platform (the system's and the user's). Empty on wasm.
pub fn system_font_dirs() -> Vec<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        Vec::new()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
        if cfg!(target_os = "macos") {
            dirs.extend(["/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "/Library/Fonts"].map(Into::into));
            if let Some(h) = &home {
                dirs.push(h.join("Library/Fonts"));
            }
        } else if cfg!(windows) {
            let root = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
            dirs.push(root.join("Fonts"));
            if let Some(l) = std::env::var_os("LOCALAPPDATA") {
                dirs.push(PathBuf::from(l).join("Microsoft\\Windows\\Fonts"));
            }
        } else {
            dirs.extend(["/usr/share/fonts", "/usr/local/share/fonts", "/usr/share/fonts/TTF"].map(Into::into));
            if let Some(h) = &home {
                dirs.push(h.join(".fonts"));
                dirs.push(h.join(".local/share/fonts"));
            }
        }
        dirs
    }
}

/// Weight implied by a style name (`"Bold"` → 700, `"Light"` → 300).
#[cfg(not(target_arch = "wasm32"))]
fn style_weight(style: &str) -> f32 {
    let s: String = style.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    const TABLE: &[(&str, f32)] = &[
        ("hairline", 100.0),
        ("thin", 100.0),
        ("extralight", 200.0),
        ("ultralight", 200.0),
        ("light", 300.0),
        ("medium", 500.0),
        ("demibold", 600.0),
        ("semibold", 600.0),
        ("extrabold", 800.0),
        ("ultrabold", 800.0),
        ("bold", 700.0),
        ("black", 900.0),
        ("heavy", 900.0),
    ];
    TABLE.iter().find(|(k, _)| s.contains(k)).map(|(_, w)| *w).unwrap_or(400.0)
}

impl Face {
    /// Whether the face goes by `name` in any language.
    pub fn answers_to(&self, name: &str) -> bool {
        self.names.iter().any(|n| n.eq_ignore_ascii_case(name))
    }
}

/// Whether a style name reads as italic or oblique.
#[cfg(not(target_arch = "wasm32"))]
fn style_italic(style: &str) -> bool {
    let s: String = style.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    s.contains("italic") || s.contains("oblique")
}

/// Every face in `data` as `(index, family, names, style)`, where `names` holds every family name
/// (see [`Face::names`]). Damaged data yields nothing, never a panic.
#[cfg(not(target_arch = "wasm32"))]
fn file_faces(data: &[u8]) -> Vec<(u32, String, Vec<String>, String)> {
    use skrifa::raw::FileRef;
    use skrifa::{MetadataProvider, string::StringId};
    let count = match FileRef::new(data) {
        Ok(FileRef::Font(_)) => 1,
        Ok(FileRef::Collection(c)) => c.len(),
        Err(_) => return Vec::new(),
    };
    let name = |f: &skrifa::FontRef<'_>, ids: &[StringId]| -> Option<String> {
        ids.iter().find_map(|id| f.localized_strings(*id).english_or_first().map(|s| s.to_string()).filter(|s| !s.is_empty()))
    };
    let family_ids = [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME];
    (0..count)
        .filter_map(|i| {
            let f = skrifa::FontRef::from_index(data, i).ok()?;
            let family = name(&f, &family_ids)?;
            let mut names = vec![family.clone()];
            for s in family_ids.iter().flat_map(|id| f.localized_strings(*id)) {
                if names.len() >= MAX_FAMILY_NAMES {
                    break;
                }
                let s = s.to_string();
                if !s.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&s)) {
                    names.push(s);
                }
            }
            let style = name(&f, &[StringId::TYPOGRAPHIC_SUBFAMILY_NAME, StringId::SUBFAMILY_NAME]).unwrap_or_else(|| "Regular".into());
            Some((i, family, names, style))
        })
        .collect()
}

/// A collection header naming more faces than this is treated as damaged by the scan.
#[cfg(not(target_arch = "wasm32"))]
const MAX_SCAN_FACES: u32 = 256;

/// The scan reads at most this much of a face's `name` table.
#[cfg(not(target_arch = "wasm32"))]
const MAX_NAME_TABLE: u32 = 1 << 20;

/// Reads exactly `len` bytes at `offset`, counting them for the tests.
#[cfg(not(target_arch = "wasm32"))]
fn read_at(file: &mut std::fs::File, offset: u64, len: usize) -> Option<Vec<u8>> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf).ok()?;
    #[cfg(test)]
    SCAN_BYTES.with(|count| count.set(count.get() + len));
    Some(buf)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    static SCAN_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(not(target_arch = "wasm32"))]
fn be_u16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

#[cfg(not(target_arch = "wasm32"))]
fn be_u32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The `name` table of the face whose table directory starts at `offset`, wrapped in a minimal
/// one-table font (a table directory and the `name` table): all [`file_faces`] needs.
#[cfg(not(target_arch = "wasm32"))]
fn name_only_font(file: &mut std::fs::File, offset: u64) -> Option<Vec<u8>> {
    let header = read_at(file, offset, 12)?;
    let tables = be_u16(&header, 4)? as usize;
    let dir = read_at(file, offset + 12, tables * 16)?;
    let (name_offset, name_len) = dir.chunks_exact(16).find(|r| &r[0..4] == b"name").and_then(|r| Some((be_u32(r, 8)?, be_u32(r, 12)?)))?;
    let name_len = name_len.min(MAX_NAME_TABLE);
    let name = read_at(file, u64::from(name_offset), name_len as usize)?;
    let mut font: Vec<u8> = Vec::with_capacity(28 + name.len());
    font.extend(0x0001_0000u32.to_be_bytes());
    for x in [1u16, 16, 0, 0] {
        font.extend(x.to_be_bytes());
    }
    font.extend(b"name");
    font.extend(0u32.to_be_bytes());
    font.extend(28u32.to_be_bytes());
    font.extend(name_len.to_be_bytes());
    font.extend(name);
    Some(font)
}

/// Every face of the font file at `path`, as [`file_faces`] gives them, reading only each face's
/// table directory and `name` table rather than the whole file. Damaged files yield nothing.
#[cfg(not(target_arch = "wasm32"))]
fn scan_file_faces(path: &std::path::Path) -> Vec<(u32, String, Vec<String>, String)> {
    let Ok(mut file) = std::fs::File::open(path) else { return Vec::new() };
    let Some(head) = read_at(&mut file, 0, 12) else { return Vec::new() };
    let offsets: Vec<u64> = if &head[0..4] == b"ttcf" {
        let Some(count) = be_u32(&head, 8).filter(|n| *n <= MAX_SCAN_FACES) else { return Vec::new() };
        let Some(table) = read_at(&mut file, 12, count as usize * 4) else { return Vec::new() };
        table.chunks_exact(4).filter_map(|c| be_u32(c, 0)).map(u64::from).collect()
    } else {
        vec![0]
    };
    let mut out = Vec::new();
    for (i, offset) in offsets.into_iter().enumerate() {
        let Some(font) = name_only_font(&mut file, offset) else { continue };
        if let Some((_, family, names, style)) = file_faces(&font).into_iter().next() {
            out.push((i as u32, family, names, style));
        }
    }
    out
}

/// What an earlier run's scan found, by file path: a file whose size and modification time are
/// unchanged isn't opened again. Kept as JSON in the file [`set_scan_cache`] names; a missing or
/// damaged one is an empty cache.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct ScanCache {
    version: u32,
    files: std::collections::BTreeMap<String, CachedFile>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct CachedFile {
    len: u64,
    /// Seconds and nanoseconds since 1970.
    modified: (u64, u32),
    /// As [`scan_file_faces`] gives them; empty for a file that isn't a readable font.
    faces: Vec<(u32, String, Vec<String>, String)>,
}

/// Changes when the scan reads something else from a file.
#[cfg(not(target_arch = "wasm32"))]
const SCAN_CACHE_VERSION: u32 = 1;

/// A cache file past this size isn't ours.
#[cfg(not(target_arch = "wasm32"))]
const MAX_SCAN_CACHE: u64 = 32 << 20;

#[cfg(not(target_arch = "wasm32"))]
impl ScanCache {
    fn load(path: &std::path::Path) -> ScanCache {
        let read = || -> Option<ScanCache> {
            if std::fs::metadata(path).ok()?.len() > MAX_SCAN_CACHE {
                return None;
            }
            serde_json::from_slice(&std::fs::read(path).ok()?).ok()
        };
        read().filter(|c| c.version == SCAN_CACHE_VERSION).unwrap_or_default()
    }

    /// Best effort: without it the next run only scans again.
    fn save(&self, path: &std::path::Path) {
        let Some(name) = path.to_str() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(bytes) = serde_json::to_vec(self)
            && let Err(e) = lantern_grid_engine::io::write_file(name, &bytes)
        {
            log::warn!("the font list wasn't kept for the next start: {e}");
        }
    }

    /// The faces of the font file at `path`, from this cache when the file is unchanged, else
    /// scanned. They are noted in `next`, the cache the finished scan leaves.
    fn faces(&self, path: &std::path::Path, meta: &std::fs::Metadata, next: &mut ScanCache) -> Vec<(u32, String, Vec<String>, String)> {
        let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| (d.as_secs(), d.subsec_nanos()));
        let (Some(name), Some(modified)) = (path.to_str(), modified) else { return scan_file_faces(path) };
        let file = match self.files.get(name) {
            Some(f) if f.len == meta.len() && f.modified == modified => f.clone(),
            _ => CachedFile { len: meta.len(), modified, faces: scan_file_faces(path) },
        };
        let faces = file.faces.clone();
        next.files.insert(name.to_string(), file);
        faces
    }
}

/// Where the scan's result is kept between runs; see [`set_scan_cache`].
#[cfg(not(target_arch = "wasm32"))]
static SCAN_CACHE: OnceLock<PathBuf> = OnceLock::new();

/// Keeps the scan's result in the file `path` between runs. Called by the desktop app before the
/// scan starts; without it every run scans every font file.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_scan_cache(path: PathBuf) {
    let _ = SCAN_CACHE.set(path);
}

/// [`scan_dirs`] with what the last run left in the file `cache`, which is updated when a font
/// was added, changed or removed.
#[cfg(not(target_arch = "wasm32"))]
fn scan_dirs_cached(dirs: &[PathBuf], cache: &std::path::Path) -> Vec<Face> {
    let known = ScanCache::load(cache);
    let (faces, next) = scan_dirs_with(dirs, &known);
    if next != known {
        next.save(cache);
    }
    faces
}

/// Catalog every face under `dirs`, recursing into subfolders. A folder reached twice (through a
/// symlink) is read once, so a link back to a parent ends the walk.
#[cfg(not(target_arch = "wasm32"))]
pub fn scan_dirs(dirs: &[PathBuf]) -> Vec<Face> {
    scan_dirs_with(dirs, &ScanCache::default()).0
}

#[cfg(not(target_arch = "wasm32"))]
fn scan_dirs_with(dirs: &[PathBuf], known: &ScanCache) -> (Vec<Face>, ScanCache) {
    let mut next = ScanCache { version: SCAN_CACHE_VERSION, ..Default::default() };
    let mut out: Vec<Face> = Vec::new();
    let mut stack: Vec<PathBuf> = dirs.to_vec();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    while let Some(dir) = stack.pop() {
        let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen_dirs.insert(key) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_font = path
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc" | "otc"));
            if !is_font {
                continue;
            }
            let Some(meta) = std::fs::metadata(&path).ok().filter(|m| m.len() <= MAX_FONT_FILE) else { continue };
            for (index, family, names, style) in known.faces(&path, &meta, &mut next) {
                out.push(Face { family, names, path: path.clone(), index, weight: style_weight(&style), italic: style_italic(&style) });
            }
        }
    }
    (out, next)
}

#[cfg(target_arch = "wasm32")]
pub fn scan_dirs(_dirs: &[PathBuf]) -> Vec<Face> {
    Vec::new()
}

static CATALOG: OnceLock<Vec<Face>> = OnceLock::new();

/// The catalog of installed faces, scanned on first use. Blocks until the scan finishes.
pub fn catalog() -> &'static [Face] {
    CATALOG.get_or_init(|| {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(cache) = SCAN_CACHE.get() {
            return scan_dirs_cached(&system_font_dirs(), cache);
        }
        scan_dirs(&system_font_dirs())
    })
}

/// The catalog if the scan has finished, else `None` — never blocks, for use while painting.
fn catalog_now() -> Option<&'static [Face]> {
    CATALOG.get().map(Vec::as_slice)
}

/// Start cataloging the installed fonts on a background thread, so the first frame doesn't wait for
/// it. A no-op on wasm and after the scan has started.
pub fn start_scan() {
    #[cfg(not(target_arch = "wasm32"))]
    start_scan_with_notify(|| {});
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn start_scan_with_notify(notify: impl FnOnce() + Send + 'static) {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        if CATALOG.get().is_none() {
            // A failed spawn leaves the scan to the first blocking lookup.
            let _ = std::thread::Builder::new().name("font-scan".into()).spawn(move || {
                catalog();
                notify();
            });
        }
    });
}

/// Whether the background scan has finished.
pub fn scan_done() -> bool {
    CATALOG.get().is_some()
}

/// The faces of one installed family, by any of its names, regular-weight first (the order roles
/// pick from).
pub fn faces_of(family: &str) -> Vec<Face> {
    catalog_now().map(|cat| faces_named(cat, family)).unwrap_or_default()
}

/// The faces in `cat` that go by `wanted`. When two families claim one name the winner is fixed,
/// not left to the scan's directory order: a family whose own (English) name it is wins, else the
/// family of the first claiming face by path and index. Only the faces that carry the name are
/// kept, so a legacy name (`"Arial Black"`, name ID 1) picks its own face out of its family.
fn faces_named(cat: &[Face], wanted: &str) -> Vec<Face> {
    let mut v: Vec<Face> = if cat.iter().any(|f| f.family.eq_ignore_ascii_case(wanted)) {
        cat.iter().filter(|f| f.family.eq_ignore_ascii_case(wanted)).cloned().collect()
    } else {
        let owner = cat.iter().filter(|f| f.answers_to(wanted)).min_by(|a, b| a.path.cmp(&b.path).then(a.index.cmp(&b.index)));
        match owner {
            Some(o) => cat.iter().filter(|f| f.family.eq_ignore_ascii_case(&o.family) && f.answers_to(wanted)).cloned().collect(),
            None => Vec::new(),
        }
    };
    v.sort_by(|a, b| a.weight.total_cmp(&b.weight).then(a.italic.cmp(&b.italic)).then(a.index.cmp(&b.index)));
    v
}

/// The subset of `names` that is installed, sorted and deduped. These are the families whose files
/// get bound for a workbook, under the name the workbook uses: that is the name
/// [`cell_family`](crate::theme::cell_family) looks up, so `맑은 고딕` binds as `맑은 고딕`, not as
/// the catalog's `Malgun Gothic`.
pub fn installed_among(names: &[String]) -> Vec<String> {
    catalog_now().map(|cat| installed_in(cat, names)).unwrap_or_default()
}

/// [`installed_among`] over a given catalog. Names dedupe exactly, not case-folded: a role key is
/// built from the cell's exact string, so `Calibri` and `calibri` each need their own binding (the
/// font data behind them is shared, see [`face_key`]).
fn installed_in(cat: &[Face], names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for wanted in names {
        if seen.insert(wanted.as_str()) && cat.iter().any(|f| f.answers_to(wanted)) {
            out.push(wanted.clone());
        }
    }
    out.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
    out
}

/// The font list a combo box shows: the standard [`crate::ribbon::FONTS`] names first (what Excel
/// offers, and what we substitute), then every other installed family A–Z. Never blocks: until the
/// background scan finishes it returns just the standard names.
pub fn families() -> Vec<String> {
    family_list().into_owned()
}

/// The full list, built once after the scan has finished.
static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static FAMILY_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`families`] without a copy: a dialog drawn every frame borrows the list, which is sorted and
/// deduplicated once after the scan instead of on every frame. Until the scan finishes it is just
/// the standard names.
pub fn family_list() -> std::borrow::Cow<'static, [String]> {
    let standard = || crate::ribbon::FONTS.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let Some(cat) = catalog_now() else { return std::borrow::Cow::Owned(standard()) };
    let list = FAMILIES.get_or_init(|| {
        #[cfg(test)]
        FAMILY_BUILDS.with(|count| count.set(count.get() + 1));
        let mut out = standard();
        let mut seen: HashSet<String> = out.iter().map(|s| s.to_lowercase()).collect();
        let mut installed: Vec<String> = cat.iter().map(|f| f.family.clone()).collect();
        installed.sort_by_key(|a| a.to_lowercase());
        installed.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        for f in installed {
            if seen.insert(f.to_lowercase()) {
                out.push(f);
            }
        }
        out
    });
    std::borrow::Cow::Borrowed(list.as_slice())
}

/// The egui family name for one role of one family: `fnt:{family}:{b|n}{i|n}`.
pub fn role_key(family: &str, bold: bool, italic: bool) -> String {
    format!("fnt:{family}:{}{}", if bold { 'b' } else { 'n' }, if italic { 'i' } else { 'n' })
}

/// The face to use for a role, or `None` when the family has no faces. Missing bold/italic faces
/// fall back to the family's regular face, so every bound role has data behind it.
fn pick_face(faces: &[Face], bold: bool, italic: bool) -> Option<&Face> {
    let regular = || faces.iter().find(|f| !f.italic && (f.weight - 400.0).abs() < 1.0);
    let exact = |wanted_bold: bool, wanted_italic: bool| {
        faces.iter().find(|f| f.italic == wanted_italic && if wanted_bold { f.weight >= 600.0 } else { f.weight < 600.0 })
    };
    (match (bold, italic) {
        (true, true) => exact(true, true).or_else(|| exact(true, false)).or_else(|| exact(false, true)),
        (true, false) => exact(true, false),
        (false, true) => exact(false, true),
        (false, false) => None,
    })
    .or_else(regular)
    .or_else(|| faces.first())
}

/// A stable key for a face's font data, one per file and index: every name a family is bound under
/// (`Malgun Gothic`, `맑은 고딕`) shares the data instead of loading the file again.
fn face_key(face: &Face) -> String {
    format!("fnt-src:{}:{}", face.path.display(), face.index)
}

/// Bind one installed family's faces into `fonts` under `family` (the name the workbook uses), one
/// egui family per cell role, and return the
/// role keys that are now bound. A role with no exact face chains to the family's regular face, so
/// no role is ever left pointing at missing data (egui panics on that). A family with no faces
/// binds nothing.
///
/// Each role's chain ends with egui's default proportional fonts, so glyphs the installed font
/// lacks (emoji, a stray script) still render.
pub fn bind_faces(fonts: &mut egui::FontDefinitions, family: &str, faces: &[Face]) -> Vec<String> {
    if faces.is_empty() {
        return Vec::new();
    }
    let base: Vec<String> = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    let mut bound: Vec<String> = Vec::new();
    for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
        let Some(primary) = pick_face(faces, bold, italic) else { continue };
        let role = role_key(family, bold, italic);
        let mut chain: Vec<String> = Vec::new();
        // The face the role's text is actually drawn in: the first one whose file could be read.
        let mut drawn: Option<&Face> = None;
        for face in [Some(primary), pick_face(faces, false, false)] {
            let Some(face) = face else { continue };
            let key = face_key(face);
            if chain.contains(&key) {
                continue;
            }
            if !fonts.font_data.contains_key(&key) {
                let Some(fd) = face_data(face) else { continue };
                fonts.font_data.insert(key.clone(), std::sync::Arc::new(fd));
            }
            chain.push(key);
            drawn.get_or_insert(face);
        }
        let Some(drawn) = drawn else { continue };
        // Imitate what the drawn face lacks: italic when it is upright; bold when it is the family's
        // plain face (the family has no bold of its own, or the bold file couldn't be read).
        let own_bold = pick_face(faces, false, italic).is_none_or(|plain| face_key(plain) != face_key(primary));
        set_synthetic(&role, SLANT, italic && !drawn.italic);
        set_synthetic(&role, BOLD, bold && (face_key(drawn) != face_key(primary) || !own_bold));
        chain.extend(base.iter().cloned());
        fonts.families.insert(egui::FontFamily::Name(role.clone().into()), chain);
        bound.push(role);
    }
    bound
}

/// Roles drawn with a face that lacks their slant or weight (Arial Black has one face only), as
/// `{role}|slant` and `{role}|bold`. Excel imitates the missing style (observed in its PDF: a cell in
/// Arial Black, bold italic, is slanted by 1/3 and outlined about 1/36 of its size thick).
static SYNTHETIC: OnceLock<std::sync::RwLock<HashSet<String>>> = OnceLock::new();
const SLANT: &str = "slant";
const BOLD: &str = "bold";

fn synthetic() -> &'static std::sync::RwLock<HashSet<String>> {
    SYNTHETIC.get_or_init(|| std::sync::RwLock::new(HashSet::new()))
}

fn set_synthetic(role: &str, style: &str, on: bool) {
    let mut set = synthetic().write().unwrap_or_else(|e| e.into_inner());
    let key = format!("{role}|{style}");
    if on {
        set.insert(key);
    } else {
        set.remove(&key);
    }
}

fn is_synthetic(family: &egui::FontFamily, style: &str) -> bool {
    match family {
        egui::FontFamily::Name(role) if role.starts_with("fnt:") => {
            synthetic().read().unwrap_or_else(|e| e.into_inner()).contains(&format!("{role}|{style}"))
        }
        _ => false,
    }
}

/// Does the resolved cell font family need an imitated slant?
pub(crate) fn is_slanted(family: &egui::FontFamily) -> bool {
    is_synthetic(family, SLANT)
}

/// Does the resolved cell font family need imitated bold?
pub(crate) fn is_emboldened(family: &egui::FontFamily) -> bool {
    is_synthetic(family, BOLD)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The font combo asks for the list every frame; after the scan it is built at most once and
    /// then borrowed, never rebuilt (audit P11).
    #[test]
    fn the_family_list_is_built_once_and_then_borrowed() {
        let _ = catalog();
        FAMILY_BUILDS.with(|count| count.set(0));
        let first = family_list();
        let again = family_list();
        let third = family_list();
        assert!(matches!(first, std::borrow::Cow::Borrowed(_)));
        assert_eq!(first.as_ptr(), again.as_ptr());
        assert_eq!(first.as_ptr(), third.as_ptr());
        assert!(FAMILY_BUILDS.with(std::cell::Cell::get) <= 1, "the list was rebuilt");
        assert_eq!(families(), first.to_vec());
        assert!(first.len() >= crate::ribbon::FONTS.len());
    }

    #[test]
    fn style_names_map_to_weight_and_slant() {
        assert_eq!(style_weight("Bold"), 700.0);
        assert_eq!(style_weight("SemiBold Italic"), 600.0);
        assert_eq!(style_weight("Regular"), 400.0);
        assert_eq!(style_weight("Light Oblique"), 300.0);
        assert!(style_italic("Bold Italic") && style_italic("Oblique"));
        assert!(!style_italic("Bold"));
        // The weight table is checked in order, so "extralight" wins over "light".
        assert_eq!(style_weight("ExtraLight"), 200.0);
    }

    #[test]
    fn role_keys_are_stable_and_distinct() {
        assert_eq!(role_key("Segoe UI", false, false), "fnt:Segoe UI:nn");
        assert_eq!(role_key("Segoe UI", true, false), "fnt:Segoe UI:bn");
        assert_eq!(role_key("Segoe UI", false, true), "fnt:Segoe UI:ni");
        assert_eq!(role_key("Segoe UI", true, true), "fnt:Segoe UI:bi");
    }

    #[test]
    fn damaged_or_non_font_files_contribute_nothing() {
        assert!(file_faces(b"ttcf\x00\x01\x00\x00\xff\xff\xff\xff").is_empty());
        assert!(file_faces(b"not a font at all").is_empty());
        assert!(file_faces(&[]).is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_scan_catalogs_fonts_and_reads_each_folder_once() {
        let dir = std::env::temp_dir().join(format!("lantern-grid-fonts-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Sub")).expect("temp dir");
        std::fs::write(dir.join("Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).expect("write");
        std::fs::write(dir.join("damaged.ttf"), b"ttcf\x00\x01\x00\x00\xff\xff\xff\xff").expect("write");
        std::fs::write(dir.join("readme.txt"), b"not a font").expect("write");
        // The same folder listed twice (once through `Sub/..`) is read once.
        let faces = scan_dirs(&[dir.clone(), dir.join("Sub/..")]);
        let families: Vec<&str> = faces.iter().map(|f| f.family.as_str()).collect();
        assert_eq!(families, ["Ubuntu"], "one face, family read from the name table");
        assert_eq!(faces[0].weight, 300.0, "“Light” reads as weight 300");
        assert!(!faces[0].italic);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_scan_reads_only_the_table_directory_and_name_table() {
        let dir = std::env::temp_dir().join(format!("lantern-grid-fonts-bounded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let data = epaint_default_fonts::UBUNTU_LIGHT;
        std::fs::write(dir.join("Ubuntu-Light.ttf"), data).expect("write");
        let reads_before = READ_ATTEMPTS.with(std::cell::Cell::get);
        let bytes_before = SCAN_BYTES.with(std::cell::Cell::get);
        let faces = scan_dirs(std::slice::from_ref(&dir));
        let scanned = SCAN_BYTES.with(std::cell::Cell::get) - bytes_before;
        assert_eq!(faces.iter().map(|f| f.family.as_str()).collect::<Vec<_>>(), ["Ubuntu"]);
        assert_eq!(faces[0].weight, 300.0);
        assert_eq!(READ_ATTEMPTS.with(std::cell::Cell::get), reads_before, "no whole-file read");
        assert!(scanned > 0 && scanned < data.len() / 4, "read {scanned} of {} bytes", data.len());
        // The bounded read finds what a whole-file parse finds.
        let whole: Vec<String> = file_faces(data).into_iter().map(|(_, family, ..)| family).collect();
        assert_eq!(whole, ["Ubuntu"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The next run's scan opens only the fonts that changed since the last one.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_unchanged_font_is_not_read_again_by_the_next_scan() {
        let dir = std::env::temp_dir().join(format!("lantern-grid-fonts-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fonts = dir.join("fonts");
        std::fs::create_dir_all(&fonts).expect("temp dir");
        std::fs::write(fonts.join("Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).expect("write");
        std::fs::write(fonts.join("damaged.ttf"), b"ttcf\x00\x01\x00\x00\xff\xff\xff\xff").expect("write");
        let cache = dir.join("settings").join("font-scan.json");
        let scan = || {
            let before = SCAN_BYTES.with(std::cell::Cell::get);
            let mut families: Vec<String> = scan_dirs_cached(std::slice::from_ref(&fonts), &cache).into_iter().map(|f| f.family).collect();
            families.sort();
            (families, SCAN_BYTES.with(std::cell::Cell::get) - before)
        };
        let (first, read) = scan();
        assert_eq!(first, ["Ubuntu"]);
        assert!(read > 0 && cache.is_file());
        assert_eq!(scan(), (first.clone(), 0), "nothing changed: no font file is read, the damaged one included");
        // A new file is read, the others are not; a removed one leaves the list.
        std::fs::write(fonts.join("added.ttf"), font_with_names(&[(EN, 1, "Added"), (EN, 2, "Regular")])).expect("write");
        let (second, added) = scan();
        assert_eq!(second, ["Added", "Ubuntu"]);
        assert!(added > 0 && added < read, "{added} of {read}");
        std::fs::remove_file(fonts.join("added.ttf")).expect("remove");
        assert_eq!(scan(), (first.clone(), 0));
        assert!(!std::fs::read_to_string(&cache).expect("cache").contains("Added"));
        // A changed file (another size here) is read again, and a damaged cache only costs a scan.
        std::fs::write(fonts.join("Ubuntu-Light.ttf"), font_with_names(&[(EN, 1, "Changed"), (EN, 2, "Regular")])).expect("write");
        assert_eq!(scan().0, ["Changed"]);
        std::fs::write(&cache, b"{").expect("write");
        let (last, read) = scan();
        assert_eq!(last, ["Changed"]);
        assert!(read > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_bounded_scan_reads_every_face_of_a_collection() {
        // A two-face collection whose faces share one name table.
        let single = font_with_names(&[(EN, 1, "Pair"), (EN, 2, "Bold")]);
        let name = &single[28..];
        let mut ttc: Vec<u8> = b"ttcf".to_vec();
        ttc.extend(0x0001_0000u32.to_be_bytes());
        ttc.extend(2u32.to_be_bytes());
        ttc.extend(20u32.to_be_bytes());
        ttc.extend(48u32.to_be_bytes());
        let name_at: u32 = 20 + 28 + 28;
        for _ in 0..2 {
            ttc.extend(0x0001_0000u32.to_be_bytes());
            for x in [1u16, 16, 0, 0] {
                ttc.extend(x.to_be_bytes());
            }
            ttc.extend(b"name");
            ttc.extend(0u32.to_be_bytes());
            ttc.extend(name_at.to_be_bytes());
            ttc.extend((name.len() as u32).to_be_bytes());
        }
        ttc.extend(name);
        let path = std::env::temp_dir().join(format!("lantern-grid-fonts-pair-{}.ttc", std::process::id()));
        std::fs::write(&path, &ttc).expect("write");
        let faces = scan_file_faces(&path);
        assert_eq!(faces.iter().map(|(i, family, _, style)| (*i, family.as_str(), style.as_str())).collect::<Vec<_>>(), [(0, "Pair", "Bold"), (1, "Pair", "Bold")]);
        assert!(scan_file_faces(&path.with_extension("missing")).is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_back_to_a_parent_folder_ends_the_scan() {
        let dir = std::env::temp_dir().join(format!("lantern-grid-fonts-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Sub")).expect("temp dir");
        std::fs::write(dir.join("Sub/Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).expect("write");
        std::os::unix::fs::symlink(&dir, dir.join("Sub/loop")).expect("symlink");
        assert_eq!(scan_dirs(std::slice::from_ref(&dir)).len(), 1, "the loop doesn't multiply faces");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn binding_a_family_binds_all_four_roles_and_never_stores_missing_data() {
        let dir = std::env::temp_dir().join(format!("lantern-grid-fonts-bind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("Ubuntu-Light.ttf");
        std::fs::write(&path, epaint_default_fonts::UBUNTU_LIGHT).expect("write");
        let face = Face { family: "Ubuntu".into(), names: vec!["Ubuntu".into()], path, index: 0, weight: 300.0, italic: false };

        let mut fonts = egui::FontDefinitions::default();
        let bound = bind_faces(&mut fonts, "Ubuntu", std::slice::from_ref(&face));
        assert_eq!(bound.len(), 4, "regular, bold, italic and bold-italic roles");
        for key in &bound {
            let chain = fonts.families.get(&egui::FontFamily::Name(key.as_str().into())).expect("role family");
            assert!(chain.iter().all(|k| fonts.font_data.contains_key(k)), "every chained key has data");
        }
        // A family with no faces binds nothing and never touches the map.
        assert!(bind_faces(&mut fonts, "No Such Font", &[]).is_empty());
        std::fs::File::create(&face.path).expect("sparse file").set_len(MAX_FONT_FILE + 1).expect("oversized file");
        assert!(read_font(&face.path).is_none(), "an oversized font is not read");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn second_bind_reads_no_file() {
        let path = std::env::temp_dir().join(format!("lantern-grid-fonts-rebind-{}.ttf", std::process::id()));
        std::fs::write(&path, epaint_default_fonts::UBUNTU_LIGHT).expect("write fixture");
        let face = Face { family: "Rebind Fixture".into(), names: vec![], path, index: 0, weight: 400.0, italic: false };
        let mut first = egui::FontDefinitions::default();
        let mut second = egui::FontDefinitions::default();
        let reads_before = READ_ATTEMPTS.with(std::cell::Cell::get);
        assert_eq!(bind_faces(&mut first, &face.family, std::slice::from_ref(&face)).len(), 4);
        let reads_after_first = READ_ATTEMPTS.with(std::cell::Cell::get);
        assert_eq!(reads_after_first, reads_before + 1);
        std::fs::remove_file(&face.path).expect("remove fixture");
        assert_eq!(bind_faces(&mut second, &face.family, std::slice::from_ref(&face)).len(), 4);
        assert_eq!(READ_ATTEMPTS.with(std::cell::Cell::get), reads_after_first);
        let key = face_key(&face);
        assert_eq!(first.font_data[&key].bytes().as_ptr(), second.font_data[&key].bytes().as_ptr());
    }

    #[test]
    fn styles_a_family_has_no_face_for_are_imitated() {
        let dir = std::env::temp_dir().join(format!("lantern-grid-fonts-synthetic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        // One font file stands in for every face; each face is its own (path, index) by its name.
        let face = |family: &str, file: &str, weight: f32, italic: bool| {
            let path = dir.join(file);
            std::fs::write(&path, epaint_default_fonts::UBUNTU_LIGHT).expect("write");
            Face { family: family.into(), names: vec![family.into()], path, index: 0, weight, italic }
        };
        let mut fonts = egui::FontDefinitions::default();
        // Like Arial Black: one face, whatever its weight.
        let _ = bind_faces(&mut fonts, "One Face", &[face("One Face", "one.ttf", 900.0, false)]);
        let full = [
            face("Full", "full.ttf", 400.0, false),
            face("Full", "full-b.ttf", 700.0, false),
            face("Full", "full-i.ttf", 400.0, true),
            face("Full", "full-bi.ttf", 700.0, true),
        ];
        let _ = bind_faces(&mut fonts, "Full", &full);
        // Bold and italic faces whose files can't be read: the regular face draws them, imitated.
        let gone = |file: &str, weight: f32, italic: bool| Face { path: dir.join(file), ..face("Gone", "gone.ttf", weight, italic) };
        let broken = [face("Gone", "gone.ttf", 400.0, false), gone("missing-b.ttf", 700.0, false), gone("missing-i.ttf", 400.0, true)];
        let _ = bind_faces(&mut fonts, "Gone", &broken);
        let slanted = |name, bold| is_slanted(&egui::FontFamily::Name(role_key(name, bold, true).into()));
        let emboldened = |name, italic| is_emboldened(&egui::FontFamily::Name(role_key(name, true, italic).into()));
        assert!(slanted("One Face", false) && slanted("One Face", true));
        assert!(emboldened("One Face", false) && emboldened("One Face", true));
        assert!(slanted("Gone", false) && emboldened("Gone", false), "the regular face stands in, imitated");
        assert!(!slanted("Full", false) && !slanted("Full", true), "its own italic faces are drawn as they are");
        assert!(!emboldened("Full", false) && !emboldened("Full", true), "its own bold faces are drawn as they are");
        let fallback = egui::FontFamily::Name(crate::theme::CELL_BOLD_ITALIC.into());
        assert!(!is_slanted(&fallback) && !is_emboldened(&fallback));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A font that is just a table directory and a `name` table holding `records` as
    /// `(Windows language id, name id, text)`: all [`file_faces`] reads.
    #[cfg(not(target_arch = "wasm32"))]
    fn font_with_names(records: &[(u16, u16, &str)]) -> Vec<u8> {
        fn be(v: &mut Vec<u8>, x: u16) {
            v.extend_from_slice(&x.to_be_bytes());
        }
        let mut name: Vec<u8> = Vec::new();
        let mut strings: Vec<u8> = Vec::new();
        for x in [0, records.len() as u16, (6 + 12 * records.len()) as u16] {
            be(&mut name, x);
        }
        for (language, id, text) in records {
            let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
            // Platform 3 (Windows), encoding 1 (Unicode BMP).
            for x in [3, 1, *language, *id, utf16.len() as u16, strings.len() as u16] {
                be(&mut name, x);
            }
            strings.extend(utf16);
        }
        name.extend(strings);
        let mut font: Vec<u8> = 0x0001_0000u32.to_be_bytes().to_vec();
        for x in [1, 16, 0, 0] {
            be(&mut font, x);
        }
        font.extend(b"name");
        font.extend(0u32.to_be_bytes());
        font.extend(28u32.to_be_bytes());
        font.extend((name.len() as u32).to_be_bytes());
        font.extend(name);
        font
    }

    const EN: u16 = 0x0409;
    const KO: u16 = 0x0412;

    fn face(family: &str, names: &[&str], path: &str, weight: f32) -> Face {
        Face { family: family.into(), names: names.iter().map(|s| s.to_string()).collect(), path: path.into(), index: 0, weight, italic: false }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_face_keeps_its_family_names_in_every_language() {
        // Korean Excel saves `맑은 고딕`, so the Korean name has to be kept next to the English one (#1898).
        let font = font_with_names(&[(EN, 1, "Malgun Gothic"), (EN, 2, "Regular"), (KO, 1, "맑은 고딕"), (KO, 2, "보통")]);
        let faces = file_faces(&font);
        assert_eq!(faces.len(), 1);
        let (_, family, names, style) = &faces[0];
        assert_eq!(family, "Malgun Gothic", "the font list keeps the English name");
        assert_eq!(names, &["Malgun Gothic", "맑은 고딕"]);
        assert_eq!(style, "Regular");

        // Both name IDs are kept: a legacy family name (ID 1) names a single face (#1606).
        let font = font_with_names(&[(EN, 1, "Noto Sans KR Medium"), (EN, 2, "Regular"), (EN, 16, "Noto Sans KR"), (EN, 17, "Medium")]);
        let (_, family, names, _) = &file_faces(&font)[0];
        assert_eq!(family, "Noto Sans KR");
        assert_eq!(names, &["Noto Sans KR", "Noto Sans KR Medium"]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_name_table_full_of_names_is_capped() {
        let texts: Vec<String> = (0..100).map(|i| format!("Family {i}")).collect();
        let records: Vec<(u16, u16, &str)> = texts.iter().enumerate().map(|(i, t)| (0x0400 + i as u16, 1, t.as_str())).collect();
        let (_, _, names, _) = &file_faces(&font_with_names(&records))[0];
        assert_eq!(names.len(), MAX_FAMILY_NAMES);
    }

    #[test]
    fn a_family_is_found_by_any_of_its_names() {
        let names = ["Malgun Gothic", "맑은 고딕"];
        let cat = [face("Malgun Gothic", &names, "malgunbd.ttf", 700.0), face("Malgun Gothic", &names, "malgun.ttf", 400.0)];
        for wanted in ["Malgun Gothic", "malgun gothic", "맑은 고딕"] {
            let found: Vec<f32> = faces_named(&cat, wanted).iter().map(|f| f.weight).collect();
            assert_eq!(found, [400.0, 700.0], "{wanted:?}: both faces, regular first");
        }
        assert!(faces_named(&cat, "맑은").is_empty(), "a part of a name is not a name");
        assert!(faces_named(&cat, "").is_empty());
    }

    #[test]
    fn a_name_two_families_claim_has_a_fixed_owner() {
        let a = face("Alpha", &["Alpha", "공유"], "a/alpha.ttf", 400.0);
        let b = face("Beta", &["Beta", "공유"], "b/beta.ttf", 400.0);
        // Whatever order the scan saw the files in, the first by path wins.
        for cat in [[a.clone(), b.clone()], [b.clone(), a.clone()]] {
            let found = faces_named(&cat, "공유");
            assert_eq!(found.iter().map(|f| f.family.as_str()).collect::<Vec<_>>(), ["Alpha"]);
        }
        // A family's own name beats another family's alias, even one scanned earlier.
        let c = face("Gamma", &["Gamma", "Beta"], "0/gamma.ttf", 400.0);
        let found = faces_named(&[c, b], "Beta");
        assert_eq!(found.iter().map(|f| f.family.as_str()).collect::<Vec<_>>(), ["Beta"]);
    }

    #[test]
    fn a_legacy_name_picks_its_own_face_out_of_the_family() {
        let cat = [
            face("Noto Sans KR", &["Noto Sans KR"], "NotoSansKR-Regular.otf", 400.0),
            face("Noto Sans KR", &["Noto Sans KR", "Noto Sans KR Medium"], "NotoSansKR-Medium.otf", 500.0),
        ];
        assert_eq!(faces_named(&cat, "Noto Sans KR").len(), 2);
        let medium = faces_named(&cat, "Noto Sans KR Medium");
        assert_eq!(medium.iter().map(|f| f.weight).collect::<Vec<_>>(), [500.0]);
    }

    #[test]
    fn installed_names_are_kept_as_the_workbook_spells_them() {
        // The binding is keyed on the name `cell_family` looks up, so every spelling in use is
        // returned as written: the English and the Korean name both bind, over the same faces.
        let cat = [face("Malgun Gothic", &["Malgun Gothic", "맑은 고딕"], "malgun.ttf", 400.0)];
        let used: Vec<String> = ["맑은 고딕", "Malgun Gothic", "Not Installed", "맑은 고딕", "malgun gothic"].map(String::from).to_vec();
        assert_eq!(installed_in(&cat, &used), ["Malgun Gothic", "malgun gothic", "맑은 고딕"]);
        assert!(installed_in(&[], &used).is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_family_bound_under_two_names_shares_its_font_data() {
        let dir = std::env::temp_dir().join(format!("lantern-grid-fonts-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("Ubuntu-Light.ttf");
        std::fs::write(&path, epaint_default_fonts::UBUNTU_LIGHT).expect("write");
        let f = Face { family: "Ubuntu".into(), names: vec!["Ubuntu".into(), "우분투".into()], path, index: 0, weight: 300.0, italic: false };

        let mut fonts = egui::FontDefinitions::default();
        let before = fonts.font_data.len();
        let mut bound = bind_faces(&mut fonts, "Ubuntu", std::slice::from_ref(&f));
        bound.extend(bind_faces(&mut fonts, "우분투", std::slice::from_ref(&f)));
        assert!(bound.contains(&role_key("우분투", false, false)), "bound under the workbook's name");
        assert!(bound.contains(&role_key("Ubuntu", true, true)));
        assert_eq!(fonts.font_data.len(), before + 1, "one file, loaded once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On a Windows machine with Malgun Gothic, the real file carries its Korean name.
    #[cfg(windows)]
    #[test]
    fn malgun_gothic_answers_to_its_korean_name_when_installed() {
        let root = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        let Ok(data) = std::fs::read(root.join("Fonts").join("malgun.ttf")) else { return };
        let faces = file_faces(&data);
        assert!(faces.iter().any(|(_, family, names, _)| family == "Malgun Gothic" && names.iter().any(|n| n == "맑은 고딕")), "{faces:?}");
    }
}
