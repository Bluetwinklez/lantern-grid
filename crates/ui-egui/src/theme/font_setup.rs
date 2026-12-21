// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use super::font_fallback::{load_fallback, load_preferred_arabic};
use super::{Arc, Color32, FontData, FontDefinitions, FontFamily, FontId};

/// A font from the optional lantern-fonts build input (`LANTERN_FONTS_DIR` at build time; see
/// <https://github.com/Bluetwinklez/lantern-fonts> and its `docs/integration.md`). The slice is empty
/// when the app is built without the checkout; nothing is downloaded and no font is in this repo.
#[derive(Debug)]
pub struct LanternFont {
    pub family: &'static str,
    pub style: &'static str,
    /// ISO 15924 scripts the family is intended for, from the lantern-fonts manifest.
    pub scripts: &'static [&'static str],
    source: FontSource,
}

#[allow(dead_code)] // Either source can be absent in a particular build's generated table.
#[derive(Clone, Copy, Debug)]
enum FontSource {
    Embedded(&'static [u8]),
    #[cfg(not(target_arch = "wasm32"))]
    Local { file: &'static str, build_path: &'static str },
}

/// Script requests accumulate for the lifetime of a Context. A later workbook-font bind
/// must retain the fallbacks already requested by another document or viewport.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FallbackDemand(std::collections::BTreeSet<&'static str>);

impl FallbackDemand {
    fn wants(&self, scripts: &[&str]) -> bool {
        scripts.iter().any(|script| self.0.contains(*script))
    }

    pub(crate) fn current(ctx: &egui::Context) -> Self {
        ctx.data(|d| d.get_temp(Self::id())).unwrap_or_default()
    }

    fn id() -> egui::Id {
        egui::Id::unique("grid-font-fallback-demand")
    }
}

/// Record scripts from text entering layout without doing font I/O on the paint thread.
/// Han variants overlap in Unicode, so any Han ideograph also requests the native Chinese face.
pub(crate) fn request_text_fallbacks(ctx: &egui::Context, text: &str) {
    if text.is_ascii() {
        return;
    }
    let changed = ctx.data_mut(|d| {
        let demand = d.get_temp_mut_or_default::<FallbackDemand>(FallbackDemand::id());
        let before = demand.0.len();
        demand.0.extend(text.chars().flat_map(fallback_scripts).copied());
        demand.0.len() != before
    });
    if changed {
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
}

fn fallback_scripts(c: char) -> &'static [&'static str] {
    match c as u32 {
        0x0370..=0x03ff | 0x1f00..=0x1fff => &["Grek"],
        0x0400..=0x052f | 0x2de0..=0x2dff | 0xa640..=0xa69f => &["Cyrl"],
        0x0530..=0x058f => &["Armn"],
        0x0590..=0x05ff | 0xfb1d..=0xfb4f => &["Hebr"],
        0x0600..=0x08ff | 0xfb50..=0xfdff | 0xfe70..=0xfeff => &["Arab"],
        0x0900..=0x097f => &["Deva"],
        0x0980..=0x09ff => &["Beng"],
        0x0a00..=0x0a7f => &["Guru"],
        0x0a80..=0x0aff => &["Gujr"],
        0x0b00..=0x0b7f => &["Orya"],
        0x0b80..=0x0bff => &["Taml"],
        0x0c00..=0x0c7f => &["Telu"],
        0x0c80..=0x0cff => &["Knda"],
        0x0d00..=0x0d7f => &["Mlym"],
        0x0d80..=0x0dff => &["Sinh"],
        0x0e00..=0x0e7f => &["Thai"],
        0x0e80..=0x0eff => &["Laoo"],
        0x0f00..=0x0fff => &["Tibt"],
        0x1000..=0x109f | 0xaa60..=0xaa7f | 0xa9e0..=0xa9ff => &["Mymr"],
        0x10a0..=0x10ff | 0x1c90..=0x1cbf | 0x2d00..=0x2d2f => &["Geor"],
        0x1200..=0x137f | 0x1380..=0x139f | 0x2d80..=0x2ddf | 0xab00..=0xab2f => &["Ethi"],
        0x1780..=0x17ff | 0x19e0..=0x19ff => &["Khmr"],
        0x3040..=0x30ff | 0x31f0..=0x31ff | 0xff66..=0xff9f => &["Jpan", "Hira", "Kana", "Hrkt"],
        0x3100..=0x312f | 0x31a0..=0x31bf => &["Hant", "Bopo"],
        0x1100..=0x11ff | 0x3130..=0x318f | 0xa960..=0xa97f | 0xac00..=0xd7ff | 0xffa0..=0xffdc => &["Hang", "Kore"],
        0x3000..=0x303f | 0x3400..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af => &["Hani", "Hans", "Hant", "Jpan"],
        _ => &[],
    }
}

impl LanternFont {
    /// CJK fallback faces share the primary baseline; symbols keep their centered metrics.
    fn font_data(&self) -> Option<FontData> {
        let mut data = match self.source {
            FontSource::Embedded(bytes) => FontData::from_static(bytes),
            #[cfg(not(target_arch = "wasm32"))]
            FontSource::Local { file, build_path } => {
                use std::path::Path;
                let configured = std::env::var_os("LANTERN_FONTS_DIR")
                    .and_then(|dir| Path::new(&dir).canonicalize().ok())
                    .and_then(|root| root.join(file).canonicalize().ok().filter(|path| path.starts_with(&root)));
                let blob = configured.as_deref().and_then(|path| crate::fonts::font_file(path, 0))
                    .or_else(|| crate::fonts::font_file(Path::new(build_path), 0))?;
                FontData::from_blob(blob, 0)
            }
        };
        data.tweak.set_baseline_fallback(
            self.scripts
                .iter()
                .any(|script| matches!(*script, "Hani" | "Hans" | "Hant" | "Jpan" | "Hira" | "Kana" | "Hrkt" | "Hang" | "Kore" | "Bopo")),
        );
        Some(data)
    }
}

mod lantern_fonts {
    #[allow(unused_imports)]
    use super::{FontSource, LanternFont};
    include!(concat!(env!("OUT_DIR"), "/lantern_fonts.rs"));
}

/// The light or dark value of a colour, by mode.
pub(super) fn pick<T>(dark: bool, light: T, dark_value: T) -> T {
    if dark { dark_value } else { light }
}

pub const UI: &str = "ui";

pub const UI_BOLD: &str = "ui-bold";

pub const CELL: &str = "cell";

pub const CELL_BOLD: &str = "cell-bold";

pub const CELL_ITALIC: &str = "cell-italic";

pub const CELL_BOLD_ITALIC: &str = "cell-bold-italic";

pub const SERIF: &str = "serif";

pub const MONO: &str = "mono";

/// Equation faces: a maths font (upright letters, operators, Greek, double-struck and script
/// letters), its italic for variables, and a bold. System fonts only; nothing is bundled.
pub const MATH: &str = "math";

pub const MATH_ITALIC: &str = "math-italic";

pub const MATH_BOLD: &str = "math-bold";

pub fn ui_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(UI.into()))
}

pub fn ui_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(UI_BOLD.into()))
}

/// Resolves a workbook font against the definitions active in this Context. A pending font set
/// or a font installed in another Context cannot supply a family for the current layout.
/// Call after egui has begun its first pass.
pub fn cell_family(ctx: &egui::Context, name: &str, bold: bool, italic: bool) -> FontFamily {
    ctx.fonts(|f| active_cell_family(f.definitions(), name, bold, italic)).unwrap_or(FontFamily::Proportional)
}

fn active_cell_family(fonts: &FontDefinitions, name: &str, bold: bool, italic: bool) -> Option<FontFamily> {
    let has_fonts = |family: &FontFamily| fonts.families.get(family).is_some_and(|chain| !chain.is_empty());
    let role = FontFamily::Name(crate::fonts::role_key(name, bold, italic).into());
    if has_fonts(&role) {
        return Some(role);
    }
    let fallback = FontFamily::Name(fallback_cell_role(name, bold, italic).into());
    has_fonts(&fallback).then_some(fallback)
}

fn fallback_cell_role(name: &str, bold: bool, italic: bool) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.contains("courier") || lower.contains("mono") || lower.contains("consolas") {
        return MONO;
    }
    if lower.contains("times")
        || lower.contains("georgia")
        || lower.contains("cambria")
        || lower.contains("serif") && !lower.contains("sans")
        || lower.contains("garamond")
    {
        return SERIF;
    }
    match (bold, italic) {
        (true, true) => CELL_BOLD_ITALIC,
        (true, false) => CELL_BOLD,
        (false, true) => CELL_ITALIC,
        (false, false) => CELL,
    }
}

/// Width in points, at 100% zoom, of one line of cell text drawn as the grid draws it: in the
/// face [`cell_family`] picks, which on a machine without the named font is a wider or narrower
/// substitute (#1316). If the Context has neither the workbook face nor the built-in cell role,
/// use the engine's estimate.
///
/// `exact` lays the text out (a galley kept until the end of the frame); otherwise the glyph
/// advances are summed without kerning, which is cheap and never narrower. This takes the
/// Context lock (`fonts_mut`): never call it, or run a command, while an egui lock is held.
pub fn cell_text_width(ctx: &egui::Context, text: &str, font: &lantern_grid_engine::model::Font, exact: bool) -> f32 {
    request_text_fallbacks(ctx, text);
    ctx.fonts_mut(|f| {
        let family = active_cell_family(f.definitions(), &font.name, font.bold, font.italic)?;
        let id = FontId::new(font.size * 96.0 / 72.0, family);
        Some(if exact {
            f.layout_no_wrap(text.to_owned(), id, Color32::PLACEHOLDER).size().x
        } else {
            // Half a point covers the galley's rounding of its width up to the pixel grid.
            text.chars().map(|c| f.glyph_width(&id, c)).sum::<f32>() + 0.5
        })
    })
    .unwrap_or_else(|| lantern_grid_engine::cmd::format::approx_text_width(text, font.size, font.bold))
}

/// Whether epaint can open face `index` of this font file and it maps characters to glyphs.
/// epaint panics (in `Context::set_fonts`, i.e. on startup) on a face it can't open, so every font
/// file we did not ship is checked first with the same parser and the same call epaint makes
/// (`skrifa::FontRef::from_index`): a corrupt file, something that is not an sfnt at all, or a
/// collection index past the end is rejected instead of crashing the app (#226). A face whose
/// character map is unreadable (a truncated file) would open but draw nothing, so it is refused
/// too and the next candidate gets its turn.
pub(crate) fn font_parses(bytes: &[u8], index: u32) -> bool {
    use skrifa::MetadataProvider;
    skrifa::FontRef::from_index(bytes, index).is_ok_and(|font| font.charmap().has_map())
}

/// Loads the first candidate that exists and parses. A file that exists but can't be parsed is
/// skipped with a warning and the next candidate is tried.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn try_load(paths: &[(&str, u32)]) -> Option<FontData> {
    for (p, index) in paths {
        if let Some(blob) = crate::fonts::font_file(std::path::Path::new(p), *index) {
            return Some(FontData::from_blob(blob, *index));
        }
    }
    None
}

/// Last line of defence before [`FontDefinitions`] reach egui: drops every face epaint could not
/// parse (and its key from every family), so a bad font costs a fallback, never a crash.
pub(crate) fn drop_unparseable_fonts(fonts: &mut FontDefinitions) {
    let bad: Vec<String> = fonts.font_data.iter().filter(|(_, fd)| !font_parses(fd.bytes(), fd.index)).map(|(k, _)| k.clone()).collect();
    for key in &bad {
        log::warn!("dropping font {key:?}: egui can't parse it");
        fonts.font_data.remove(key);
    }
    if !bad.is_empty() {
        for chain in fonts.families.values_mut() {
            chain.retain(|k| !bad.contains(k));
        }
    }
}

/// egui's bundled monospace face, used as the last-resort symbol fallback (see `Hack-Regular.ttf`
/// in `epaint_default_fonts`). It is present whenever egui is built with `default_fonts`.
const HACK: &str = "Hack";

/// The permitted lantern-fonts faces with their `FontDefinitions` keys, in manifest order. Empty
/// without a `LANTERN_FONTS_DIR` checkout at build time. The filter is repeated here so a stale
/// generated table can never smuggle in a barred face or a web-build face outside the allowlist.
pub(super) fn lantern_font_faces() -> Vec<(String, &'static LanternFont)> {
    let wasm = cfg!(target_arch = "wasm32");
    lantern_fonts::LANTERN_FONTS
        .iter()
        .enumerate()
        .filter(|(_, font)| !crate::lantern_fonts_policy::barred(font.family))
        .filter(|(_, font)| !wasm || crate::lantern_fonts_policy::web_allowed(font.family, font.style))
        .map(|(i, font)| (format!("lantern-{i}-{}-{}", font.family, font.style), font))
        .collect()
}

/// Adds the optional lantern-fonts faces to `fonts` and returns their keys.
fn add_lantern_fonts(fonts: &mut FontDefinitions, demand: Option<&FallbackDemand>) -> Vec<String> {
    let mut keys = Vec::new();
    for (key, font) in lantern_font_faces() {
        let wanted = crate::lantern_fonts_policy::default_face(font.family, font.style)
            || demand.is_none_or(|demand| demand.wants(font.scripts));
        if wanted && let Some(data) = font.font_data() {
            fonts.font_data.insert(key.clone(), Arc::new(data));
            keys.push(key);
        }
    }
    keys
}

/// Whether this build was configured with any permitted lantern-fonts faces.
pub fn lantern_fonts_loaded() -> bool {
    !lantern_fonts::LANTERN_FONTS.is_empty()
}

/// Whether the native-only Simplified Chinese lantern face is available. Native release builds
/// embed it, while ordinary native builds may load it from the checkout.
pub fn chinese_font_loaded() -> bool {
    lantern_font_faces().iter().any(|(_, f)| f.family == "LXGW WenKai Lite" && f.style == "Regular" && f.font_data().is_some())
}

/// Whether this build was made with `LANTERN_FONTS_REQUIRED=1`. Acceptance tests must fail rather
/// than skip when this is true and the faces are absent.
pub fn lantern_fonts_required() -> bool {
    lantern_fonts::LANTERN_FONTS_REQUIRED
}

/// A bundled-face character with the same meaning as `c`, for interface chrome whose exact symbol
/// no bundled face has (`✕`, `✓`, `⌃`). Document text still needs a real glyph; this is only a
/// display fallback and never changes the characters a command inserts or stores.
pub fn symbol_fallback(c: char) -> Option<char> {
    match c {
        '✕' => Some('×'),
        '✓' => Some('✔'),
        '⌃' => Some('^'),
        _ => None,
    }
}

/// `text` with every character the current font set cannot draw replaced by its semantic fallback
/// (see [`symbol_fallback`]). Used by chrome tooltips so a host without symbol faces never paints
/// a tofu box; it is not applied to workbook text.
pub fn available_text(ui: &egui::Ui, text: &str) -> String {
    let font = ui_font(13.0);
    text.chars().map(|c| if ui.ctx().fonts_mut(|f| f.has_glyph(&font, c)) { c } else { symbol_fallback(c).unwrap_or(c) }).collect()
}

/// The family, style and scripts of every configured lantern-fonts face (empty without the input).
pub fn lantern_font_scripts() -> impl Iterator<Item = (&'static str, &'static str, &'static [&'static str])> {
    lantern_font_faces().into_iter().map(|(_, f)| (f.family, f.style, f.scripts))
}

/// Whether one available lantern-fonts face maps every non-whitespace character in `text`. Tests use
/// this to tell "the pinned fixture covers this script" from "this host has no face for it",
/// without trusting a manifest script tag alone.
pub fn lantern_fonts_cover(text: &str) -> bool {
    lantern_font_faces().iter().any(|(_, f)| {
        use skrifa::MetadataProvider;
        let Some(data) = f.font_data() else {
            return false;
        };
        let Ok(font) = skrifa::FontRef::from_index(data.bytes(), data.index) else {
            return false;
        };
        let map = font.charmap();
        text.chars().filter(|c| !c.is_whitespace()).all(|c| map.map(c).is_some())
    })
}

#[cfg(target_arch = "wasm32")]
pub(super) fn try_load(_paths: &[(&str, u32)]) -> Option<FontData> {
    None
}

fn home_fonts(file: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    format!("{home}/Library/Fonts/{file}")
}

/// Every file in `files` under every directory in `dirs`, directory first, in the same order a
/// nested loop over the directories would add them.
pub(super) fn in_dirs(dirs: &[&str], files: &[&str]) -> Vec<String> {
    dirs.iter().flat_map(|d| files.iter().map(move |f| format!("{d}/{f}"))).collect()
}

/// Candidate font files per role, in preference order.
pub(super) fn candidates(role: &str) -> Vec<(String, u32)> {
    let mac_sys = "/System/Library/Fonts";
    let mac_sup = "/System/Library/Fonts/Supplemental";
    let win = std::env::var("WINDIR").map(|w| format!("{w}\\Fonts")).unwrap_or_else(|_| "C:\\Windows\\Fonts".into());
    // ChromeOS's Linux container (Crostini) mounts the host's fonts under `chromeos/` (#1762).
    let lin = ["/usr/share/fonts/truetype", "/usr/share/fonts", "/usr/local/share/fonts", "/usr/share/fonts/TTF", "/usr/share/fonts/chromeos"];
    let mut v: Vec<(String, u32)> = Vec::new();
    let mut add = |s: String, i: u32| v.push((s, i));
    match role {
        "ui" => {
            add(format!("{mac_sys}/SFNS.ttf"), 0);
            add(format!("{mac_sys}/HelveticaNeue.ttc"), 0);
            add(format!("{win}\\segoeui.ttf"), 0);
            for p in in_dirs(
                &lin,
                &["cantarell/Cantarell-Regular.otf", "noto/NotoSans-Regular.ttf", "dejavu/DejaVuSans.ttf", "liberation/LiberationSans-Regular.ttf"],
            ) {
                add(p, 0);
            }
            // Fedora keeps each family in its own package folder (#54).
            add("/usr/share/fonts/abattis-cantarell-fonts/Cantarell-Regular.otf".into(), 0);
            add("/usr/share/fonts/google-noto/NotoSans-Regular.ttf".into(), 0);
            add("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf".into(), 0);
            add("/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf".into(), 0);
        }
        "ui-bold" => {
            add(format!("{mac_sys}/HelveticaNeue.ttc"), 1);
            add(format!("{win}\\segoeuib.ttf"), 0);
            for p in in_dirs(&lin, &["noto/NotoSans-Bold.ttf", "dejavu/DejaVuSans-Bold.ttf", "liberation/LiberationSans-Bold.ttf"]) {
                add(p, 0);
            }
            add("/usr/share/fonts/google-noto/NotoSans-Bold.ttf".into(), 0);
            add("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf".into(), 0);
            add("/usr/share/fonts/liberation-sans-fonts/LiberationSans-Bold.ttf".into(), 0);
        }
        "cell" | "cell-bold" | "cell-italic" | "cell-bold-italic" => {
            let (carlito, calibri_win, calibri_mac, arial_mac, arial_win, lib, dejavu) = match role {
                "cell" => {
                    ("Carlito-Regular.ttf", "calibri.ttf", "Calibri.ttf", "Arial.ttf", "arial.ttf", "LiberationSans-Regular.ttf", "DejaVuSans.ttf")
                }
                "cell-bold" => (
                    "Carlito-Bold.ttf",
                    "calibrib.ttf",
                    "Calibri Bold.ttf",
                    "Arial Bold.ttf",
                    "arialbd.ttf",
                    "LiberationSans-Bold.ttf",
                    "DejaVuSans-Bold.ttf",
                ),
                "cell-italic" => (
                    "Carlito-Italic.ttf",
                    "calibrii.ttf",
                    "Calibri Italic.ttf",
                    "Arial Italic.ttf",
                    "ariali.ttf",
                    "LiberationSans-Italic.ttf",
                    "DejaVuSans-Oblique.ttf",
                ),
                _ => (
                    "Carlito-BoldItalic.ttf",
                    "calibriz.ttf",
                    "Calibri Bold Italic.ttf",
                    "Arial Bold Italic.ttf",
                    "arialbi.ttf",
                    "LiberationSans-BoldItalic.ttf",
                    "DejaVuSans-BoldOblique.ttf",
                ),
            };
            // Calibri if the user has it installed system-wide (never from an Office bundle).
            add(format!("/Library/Fonts/{calibri_mac}"), 0);
            add(home_fonts(calibri_mac), 0);
            add(format!("{win}\\{calibri_win}"), 0);
            for p in in_dirs(&lin, &[&format!("crosextra/{carlito}"), &format!("carlito/{carlito}")]) {
                add(p, 0);
            }
            // Fedora keeps each family in its own package folder, as for the UI fonts (#54).
            add(format!("/usr/share/fonts/google-carlito-fonts/{carlito}"), 0);
            add(home_fonts(carlito), 0);
            add(format!("{mac_sup}/{arial_mac}"), 0);
            add(format!("{win}\\{arial_win}"), 0);
            for p in in_dirs(&lin, &[&format!("liberation/{lib}"), &format!("dejavu/{dejavu}")]) {
                add(p, 0);
            }
            add(format!("/usr/share/fonts/liberation-sans-fonts/{lib}"), 0);
            add(format!("/usr/share/fonts/dejavu-sans-fonts/{dejavu}"), 0);
        }
        "serif" => {
            add(format!("{mac_sup}/Times New Roman.ttf"), 0);
            add(format!("{win}\\times.ttf"), 0);
            for p in in_dirs(&lin, &["liberation/LiberationSerif-Regular.ttf", "dejavu/DejaVuSerif.ttf"]) {
                add(p, 0);
            }
            add("/usr/share/fonts/liberation-serif-fonts/LiberationSerif-Regular.ttf".into(), 0);
            add("/usr/share/fonts/dejavu-serif-fonts/DejaVuSerif.ttf".into(), 0);
        }
        "math" => {
            add(format!("{mac_sup}/STIXTwoMath.otf"), 0);
            add(format!("{win}\\cambria.ttc"), 1);
            for p in in_dirs(
                &lin,
                &[
                    "opentype/stix/STIXTwoMath-Regular.otf",
                    "stix/STIXTwoMath-Regular.otf",
                    "opentype/lmodern/latinmodern-math.otf",
                    "dejavu/DejaVuSerif.ttf",
                    "liberation/LiberationSerif-Regular.ttf",
                ],
            ) {
                add(p, 0);
            }
            add(format!("{mac_sup}/Times New Roman.ttf"), 0);
            add(format!("{win}\\times.ttf"), 0);
        }
        "math-italic" => {
            add(format!("{mac_sup}/STIXTwoText-Italic.ttf"), 0);
            add(format!("{mac_sup}/Times New Roman Italic.ttf"), 0);
            add(format!("{win}\\cambriai.ttf"), 0);
            add(format!("{win}\\timesi.ttf"), 0);
            for p in
                in_dirs(&lin, &["opentype/stix/STIXTwoText-Italic.otf", "liberation/LiberationSerif-Italic.ttf", "dejavu/DejaVuSerif-Italic.ttf"])
            {
                add(p, 0);
            }
        }
        "math-bold" => {
            add(format!("{mac_sup}/Times New Roman Bold.ttf"), 0);
            add(format!("{win}\\cambriab.ttf"), 0);
            add(format!("{win}\\timesbd.ttf"), 0);
            for p in in_dirs(&lin, &["opentype/stix/STIXTwoText-Bold.otf", "liberation/LiberationSerif-Bold.ttf", "dejavu/DejaVuSerif-Bold.ttf"]) {
                add(p, 0);
            }
        }
        "mono" => {
            add(format!("{mac_sys}/SFNSMono.ttf"), 0);
            add(format!("{mac_sys}/Menlo.ttc"), 0);
            add(format!("{win}\\consola.ttf"), 0);
            for p in in_dirs(&lin, &["dejavu/DejaVuSansMono.ttf"]) {
                add(p, 0);
            }
            add("/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf".into(), 0);
            // Fedora installs DejaVu Sans Mono only on request. Liberation Mono comes with LibreOffice
            // (in Workstation and KDE by default), Noto Sans Mono (variable, Regular by default) always.
            for p in in_dirs(&lin, &["liberation/LiberationMono-Regular.ttf"]) {
                add(p, 0);
            }
            add("/usr/share/fonts/liberation-mono-fonts/LiberationMono-Regular.ttf".into(), 0);
            add("/usr/share/fonts/google-noto-vf/NotoSansMono[wght].ttf".into(), 0);
        }
        _ => {}
    }
    v
}

/// Builds the font set from system fonts (with egui's defaults as fallback), with the default
/// (non-Japanese) Han order. Never reads the host locale, so tests and snapshots are stable.
pub fn font_definitions() -> FontDefinitions {
    font_definitions_for_language(crate::i18n::Language::En)
}

/// Which Han face leads the fallback chain. Both Han faces cover kana and most kanji, so this only
/// decides glyph shapes (and which face catches a glyph the other lacks); switching between two
/// languages with the same order needs no font rebuild.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HanOrder {
    /// Japanese glyph shapes first (the interface is Japanese).
    Japanese,
    /// Simplified Chinese first: the widest Han coverage, for every other interface language.
    Chinese,
}

impl HanOrder {
    pub fn of(language: crate::i18n::Language) -> Self {
        if language == crate::i18n::Language::Ja { Self::Japanese } else { Self::Chinese }
    }
}

/// Prepares all available faces with the Han fallback order for the interface language.
pub fn font_definitions_for_language(language: crate::i18n::Language) -> FontDefinitions {
    font_definitions_with(language, &[])
}

/// The bundled faces plus all available faces from the pinned lantern-fonts checkout, with no
/// system-font probing or installed workbook-font binding.
///
/// Integration tests use this through their shared harness, so a minimal CI image and a developer
/// machine see the same font set. Lantern-fonts remains a pinned build input rather than a repository
/// asset; without it only egui's bundled faces are available, which is the documented no-font mode.
pub fn pinned_font_definitions() -> FontDefinitions {
    font_definitions_impl(crate::i18n::Language::En, Vec::new(), false)
}

/// [`font_definitions_for_language`] that also binds the workbook fonts in `used` that are
/// installed, so cells set in them render with them once these definitions are active.
pub fn font_definitions_with(language: crate::i18n::Language, used: &[String]) -> FontDefinitions {
    workbook_font_definitions(language, used, None)
}

pub(crate) fn workbook_font_definitions(
    language: crate::i18n::Language,
    used: &[String],
    demand: Option<&FallbackDemand>,
) -> FontDefinitions {
    let installed = crate::fonts::installed_among(used).into_iter().map(|family| {
        let faces = crate::fonts::faces_of(&family);
        (family, faces)
    });
    build_font_definitions(HanOrder::of(language), installed.collect(), true, true, demand)
}

/// The first frame needs the basic Latin roles. Script, maths and installed workbook faces are
/// added after that frame. Even deferred roles have a bundled chain so widgets can draw at once.
pub(crate) fn startup_font_definitions() -> FontDefinitions {
    static STARTUP: std::sync::OnceLock<FontDefinitions> = std::sync::OnceLock::new();
    STARTUP.get_or_init(|| build_font_definitions(HanOrder::Chinese, Vec::new(), true, false, None)).clone()
}

/// Builds the role font chains, script fallbacks, installed workbook fonts and optional lantern-font faces, then drops unparseable data.
pub(super) fn font_definitions_impl(
    language: crate::i18n::Language,
    installed: Vec<(String, Vec<crate::fonts::Face>)>,
    system: bool,
) -> FontDefinitions {
    build_font_definitions(HanOrder::of(language), installed, system, true, None)
}

fn build_font_definitions(
    han: HanOrder,
    installed: Vec<(String, Vec<crate::fonts::Face>)>,
    system: bool,
    with_fallbacks: bool,
    demand: Option<&FallbackDemand>,
) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let base_prop: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let base_mono: Vec<String> = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    // The non-Latin fallback faces have to sit at the end of each chain: a Latin font owns Latin,
    // and epaint picks the first face that has the glyph, so they only catch their own scripts.
    let fallback = if system && with_fallbacks {
        let mut fallback = load_preferred_arabic(&mut fonts);
        fallback.extend(load_fallback(&mut fonts, han));
        fallback
    } else {
        Vec::new()
    };
    let hack = fonts.font_data.contains_key(HACK).then_some(HACK);
    for role in [UI, UI_BOLD, CELL, CELL_BOLD, CELL_ITALIC, CELL_BOLD_ITALIC, SERIF, MONO, MATH, MATH_ITALIC, MATH_BOLD] {
        let load_role = system && (with_fallbacks || !matches!(role, MATH | MATH_ITALIC | MATH_BOLD));
        let chain = build_role_chain(&mut fonts, role, &base_prop, &base_mono, &fallback, hack, load_role);
        fonts.families.insert(FontFamily::Name(role.into()), chain);
    }
    // Interface text (formula bar, name box, dialogs) falls back to the cell font before the
    // script faces: whatever a cell can draw, the formula bar can draw too, even where no script
    // fallback face was found (#349: macOS UI font without Hebrew, cells in Arial with it).
    bind_cell_fallback(&mut fonts, &fallback);
    // Default proportional text in widgets uses the UI font.
    if let Some(ui) = fonts.families.get(&FontFamily::Name(UI.into())).cloned() {
        fonts.families.insert(FontFamily::Proportional, ui);
    }
    // The framework's signature family follows the proportional one; a family left out draws
    // missing-glyph boxes. Its semibold role falls back to the proportional family when the
    // definitions have no semibold family.
    let proportional = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.insert(lantern_ui::fonts::FontRef::signature().family(), proportional);
    // Installed workbook fonts, so a cell's chosen font actually renders in it. They are bound
    // after the proportional chain has the script faces, which their chains end with.
    for (family, faces) in installed {
        let _ = crate::fonts::bind_faces(&mut fonts, &family, &faces);
    }
    // The optional lantern-fonts faces go at the very end of every family: a system or bundled face
    // that has the script keeps its glyph shapes, while the permitted OFL faces cover scripts and
    // symbols the host image lacks (Japanese, Korean, Thai, Arabic, Georgian and the UI symbols).
    // Chinese comes from the native-only OFL LXGW face when embedded; a system Han face still
    // leads, and the barred Noto CJK collection never enters.
    if with_fallbacks {
        append_lantern_faces(&mut fonts, demand);
    }
    drop_unparseable_fonts(&mut fonts);
    fonts
}

/// Builds one role family's chain: the loaded system face (or its role fallback), egui's bundled
/// proportional/monospace base, Hack's symbols, then the script fallbacks. Keys without font data
/// are dropped, as before.
fn build_role_chain(
    fonts: &mut FontDefinitions,
    role: &str,
    base_prop: &[String],
    base_mono: &[String],
    fallback: &[String],
    hack: Option<&str>,
    system: bool,
) -> Vec<String> {
    let mut chain: Vec<String> = Vec::new();
    let loaded = if system {
        let paths = candidates(role);
        let refs: Vec<(&str, u32)> = paths.iter().map(|(p, i)| (p.as_str(), *i)).collect();
        try_load(&refs)
    } else {
        None
    };
    if let Some(mut fd) = loaded {
        // Helvetica Neue Bold's own TrueType hints close Cyrillic е into ө at 13 pt on a Retina
        // screen (#1184). Core Text never runs them, so this draws it the way macOS does.
        if cfg!(target_os = "macos") && role == UI_BOLD {
            fd.tweak.hinting = Some(false);
        }
        let key = format!("sys-{role}");
        fonts.font_data.insert(key.clone(), Arc::new(fd));
        chain.push(key);
    } else if role == UI_BOLD {
        chain.push(format!("sys-{UI}"));
    } else if role.starts_with("cell-") {
        chain.push(format!("sys-{CELL}"));
    }
    // Equation faces fall back to the maths font (for the symbols a text face lacks), then to the
    // serif face.
    if role == MATH_ITALIC || role == MATH_BOLD {
        chain.push(format!("sys-{MATH}"));
    }
    if role.starts_with("math") {
        chain.push(format!("sys-{SERIF}"));
    }
    chain.extend(if role == MONO { base_mono.to_vec() } else { base_prop.to_vec() });
    // egui bundles Hack, a monospace face rich in arrows, triangles and keyboard symbols, but
    // 0.37 only puts it in the Monospace family. The interface draws ↑, ▲, ▼, ▸, ▾ and ↳ as
    // text (filter menus, ribbon, keytips), so add it behind the UI/cell and emoji faces; it
    // only catches characters those do not have.
    if let Some(hack) = hack
        && !chain.iter().any(|k| k.as_str() == hack)
    {
        chain.push(hack.to_string());
    }
    chain.extend(fallback.iter().cloned());
    chain.retain(|k| fonts.font_data.contains_key(k));
    chain
}

/// Inserts the loaded cell face before the script fallbacks of the interface families, so the
/// formula bar and dialogs can draw whatever a cell can (#349).
fn bind_cell_fallback(fonts: &mut FontDefinitions, fallback: &[String]) {
    let cell_key = format!("sys-{CELL}");
    if !fonts.font_data.contains_key(&cell_key) {
        return;
    }
    for role in [UI, UI_BOLD, SERIF, MONO] {
        if let Some(chain) = fonts.families.get_mut(&FontFamily::Name(role.into()))
            && !chain.contains(&cell_key)
        {
            let at = chain.iter().position(|k| fallback.contains(k)).unwrap_or(chain.len());
            chain.insert(at, cell_key.clone());
        }
    }
}

/// Appends the permitted lantern-fonts faces to every family, preserving the leading system or
/// bundled face's glyph shapes.
fn append_lantern_faces(fonts: &mut FontDefinitions, demand: Option<&FallbackDemand>) {
    let lantern = add_lantern_fonts(fonts, demand);
    if lantern.is_empty() {
        return;
    }
    for chain in fonts.families.values_mut() {
        for key in &lantern {
            if !chain.contains(key) {
                chain.push(key.clone());
            }
        }
    }
}

#[cfg(test)]
mod font_binding_tests {
    use super::*;

    /// Synthetic bytes make this metadata check independent of the host's installed fonts.
    #[test]
    fn lantern_cjk_scripts_opt_into_the_shared_baseline() {
        use egui::epaint::text::FallbackAlign;
        const CJK: &[&[&str]] = &[&["Hani", "Hans"], &["Hant", "Bopo"], &["Jpan", "Latn"], &["Hira", "Kana"], &["Hrkt", "Latn"], &["Hang", "Kore"]];
        for scripts in CJK {
            let font = LanternFont { family: "Synthetic", style: "Regular", scripts, source: FontSource::Embedded(epaint_default_fonts::UBUNTU_LIGHT) };
            assert_eq!(font.font_data().map(|data| data.tweak.fallback_align), Some(FallbackAlign::Baseline));
        }
        const OTHER: &[&[&str]] = &[&["Zsym", "Zsye"], &["Latn", "Arab"]];
        for scripts in OTHER {
            let font = LanternFont { family: "Synthetic", style: "Regular", scripts, source: FontSource::Embedded(epaint_default_fonts::UBUNTU_LIGHT) };
            assert_eq!(font.font_data().map(|data| data.tweak.fallback_align), Some(FallbackAlign::Center), "symbols and non-CJK keep their alignment");
        }
    }

    #[test]
    fn default_lantern_chain_has_only_required_faces_and_han_text_loads_fallbacks() {
        use crate::lantern_fonts_policy::{REQUIRED_FACES, default_face};

        let ctx = egui::Context::default();
        request_text_fallbacks(&ctx, "Quarterly report");
        let initial = FallbackDemand::current(&ctx);
        assert_eq!(initial, FallbackDemand::default());
        let required = lantern_font_faces().into_iter().filter(|(_, face)| default_face(face.family, face.style)).count();
        if lantern_fonts_required() {
            assert_eq!(required, REQUIRED_FACES.len());
        }
        let fonts = build_font_definitions(HanOrder::Chinese, Vec::new(), false, true, Some(&initial));
        for chain in fonts.families.values() {
            assert_eq!(chain.iter().filter(|key| key.starts_with("lantern-")).count(), required);
        }

        request_text_fallbacks(&ctx, "页面布局");
        let demand = FallbackDemand::current(&ctx);
        assert!(demand.wants(&["Hani", "Hans"]));
        assert!(!demand.wants(&["Thai"]));
        let fonts = build_font_definitions(HanOrder::Chinese, Vec::new(), false, true, Some(&demand));
        if lantern_fonts_required() && !cfg!(target_arch = "wasm32") {
            let faces = lantern_font_faces();
            let chinese = faces.iter().find(|(_, face)| face.family == "LXGW WenKai Lite");
            assert!(chinese.is_some_and(|(key, face)| {
                matches!(face.source, FontSource::Embedded(_))
                    && fonts.font_data.contains_key(key)
                    && fonts.families.values().all(|chain| chain.contains(key))
            }), "Han text loads the required native Chinese face into every family");
        }
    }

    #[test]
    fn a_name_that_is_not_an_installed_font_gets_a_built_in_role() {
        let fonts = pinned_font_definitions();
        for name in ["", "Calibri", "Courier New", "Times New Roman", "Grossly Missing Font", "\u{1F600}"] {
            for (b, i) in [(false, false), (true, false), (false, true), (true, true)] {
                let fallback = FontFamily::Name(fallback_cell_role(name, b, i).into());
                assert_eq!(active_cell_family(&fonts, name, b, i), Some(fallback), "{name:?} {b} {i}");
            }
        }
    }

    #[test]
    fn arbitrary_names_never_yield_an_unbound_family() {
        let fonts = pinned_font_definitions();
        for seed in 0..500u32 {
            let name: String =
                (0..(seed % 40)).map(|k| char::from_u32(0x20 + (seed.wrapping_mul(31).wrapping_add(k) % 0x5F)).unwrap_or('x')).collect();
            let family = active_cell_family(&fonts, &name, seed % 2 == 0, seed % 3 == 0).expect("built-in cell family");
            assert!(fonts.families.get(&family).is_some_and(|chain| !chain.is_empty()), "{name:?} → unbound {family:?}");
        }
    }
}
