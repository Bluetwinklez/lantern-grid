//! Table slicers in XLSX packages.
//!
//! A table slicer is written as Excel writes one: a slicer cache part per slicer
//! (`xl/slicerCaches/slicerCacheN.xml`, naming the table by its `id` and the column by its
//! one-based position), listed by the workbook's `x15:slicerCaches` extension with a
//! `Slicer_…` defined name; a slicer part per sheet (`xl/slicers/slicerN.xml`) listed by the
//! sheet's `x15:slicerList` extension; and a frame in the sheet's drawing that places it.
//! The slicer's selection is the table's own filter, which the table part already holds.
//!
//! Reading goes the other way: the drawing reader adds each slicer frame with its name
//! ([`crate::drawing::read_drawing`]), [`read_sheet`] finds its cache in the sheet's slicer
//! parts and [`resolve`] binds it to the table and column the cache names. A slicer that can't
//! be bound (a PivotTable slicer, a missing part) is dropped with a warning.

use std::collections::HashSet;
use std::fmt::Write as _;

use lantern_grid_model::{FilterCriterion, Sheet, Workbook};

use crate::IoError;
use crate::package::Rel;
use crate::read::Ctx;
use crate::write::{NS_MAIN, Out, Rels, XML_DECL};
use crate::xml::esc_attr;

const NS_X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const NS_X15: &str = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";
const NS_MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const REL_SLICER: &str = "http://schemas.microsoft.com/office/2007/relationships/slicer";
const REL_SLICER_CACHE: &str = "http://schemas.microsoft.com/office/2007/relationships/slicerCache";
const CT_SLICER: &str = "application/vnd.ms-excel.slicer+xml";
const CT_SLICER_CACHE: &str = "application/vnd.ms-excel.slicerCache+xml";
/// The sheet extension listing the sheet's table slicers.
pub(crate) const SHEET_EXT_URI: &str = "{3A4CF648-6AED-40f4-86FF-DC5316D8AED3}";
/// The workbook extension listing the table slicer caches.
pub(crate) const WORKBOOK_EXT_URI: &str = "{46BE6895-7355-4a93-B00E-2C351335B9C9}";
/// The slicer cache extension that binds the cache to a table column.
const TABLE_CACHE_EXT_URI: &str = "{2F2917AC-EB37-4324-AD4E-5DD8C200BD13}";
/// Height of a slicer button, in EMU (Excel's default).
const ROW_HEIGHT: u32 = 241_300;
/// Most slicers written or read for one workbook.
const MAX_SLICERS: usize = 4096;
/// Largest `columnCount` the format accepts.
const MAX_COLUMNS: u32 = 20_000;

/// A slicer to write: its index in the sheet's `slicers`, its name and its cache's name.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedSlicer {
    pub index: usize,
    pub name: String,
    pub cache: String,
}

/// A slicer cache to write: its name, the column's name as written, the table's `id` and the
/// column's one-based position in the table.
#[derive(Clone, Debug, PartialEq)]
struct PlannedCache {
    name: String,
    source: String,
    table_id: u32,
    column: u32,
}

/// The table slicers of a workbook being written.
#[derive(Default)]
pub struct SlicerPlan {
    sheets: Vec<Vec<PlannedSlicer>>,
    caches: Vec<PlannedCache>,
    parts: u32,
}

impl SlicerPlan {
    /// The slicers written on sheet `si`.
    pub fn sheet(&self, si: usize) -> &[PlannedSlicer] {
        self.sheets.get(si).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// `base`, or `base` with the first number from 1 that makes it new in `taken` (compared in
/// ASCII lower case); the result is recorded in `taken`.
fn unique(base: &str, sep: &str, taken: &mut HashSet<String>) -> String {
    if taken.insert(base.to_ascii_lowercase()) {
        return base.to_string();
    }
    let mut n = 1u32;
    loop {
        let candidate = format!("{base}{sep}{n}");
        if taken.insert(candidate.to_ascii_lowercase()) || n == u32::MAX {
            return candidate;
        }
        n += 1;
    }
}

/// A defined-name-safe spelling of `text` (letters, digits and `_`).
fn name_part(text: &str) -> String {
    let s: String = text.chars().take(200).map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if s.is_empty() { "Slicer".to_string() } else { s }
}

/// Names and caches for every slicer of `wb` whose table and column the writer writes. A slicer
/// whose table or column is gone is not written.
pub(crate) fn plan(wb: &Workbook) -> SlicerPlan {
    let mut plan = SlicerPlan::default();
    if wb.sheets.iter().all(|s| s.slicers.is_empty()) {
        return plan;
    }
    let tables = crate::sheet_write::written_tables(wb);
    let mut cache_names: HashSet<String> = wb.names.iter().map(|n| n.name.to_ascii_lowercase()).collect();
    let mut slicer_names: HashSet<String> = HashSet::new();
    let mut count = 0usize;
    for sheet in &wb.sheets {
        let mut list = vec![];
        for (index, sl) in sheet.slicers.iter().enumerate() {
            if count >= MAX_SLICERS {
                break;
            }
            let Some((t, table_id, cols)) = tables.iter().find(|(t, _, _)| t.name.eq_ignore_ascii_case(&sl.table)) else { continue };
            let Some(ci) = t.column_index(&sl.column) else { continue };
            let Some(source) = cols.get(ci) else { continue };
            let Ok(column) = u32::try_from(ci + 1) else { continue };
            count += 1;
            let label = if sl.caption.trim().is_empty() { source.as_str() } else { sl.caption.trim() };
            let name = unique(label, " ", &mut slicer_names);
            let cache = unique(&format!("Slicer_{}", name_part(source)), "", &mut cache_names);
            plan.caches.push(PlannedCache { name: cache.clone(), source: source.clone(), table_id: *table_id, column });
            list.push(PlannedSlicer { index, name, cache });
        }
        plan.sheets.push(list);
    }
    plan
}

/// Writes the slicer part of `sheet` for its planned slicers; returns its relationship id.
pub(crate) fn write_sheet_part(sheet: &Sheet, planned: &[PlannedSlicer], rels: &mut Rels, out: &mut Out) -> Option<String> {
    if planned.is_empty() {
        return None;
    }
    let mut x = format!("{XML_DECL}<slicers xmlns=\"{NS_X14}\" xmlns:mc=\"{NS_MC}\" mc:Ignorable=\"x\" xmlns:x=\"{NS_MAIN}\">");
    for p in planned {
        let Some(sl) = sheet.slicers.get(p.index) else { continue };
        let caption = if sl.caption.trim().is_empty() { sl.column.as_str() } else { sl.caption.as_str() };
        let _ = write!(
            x,
            "<slicer name=\"{}\" cache=\"{}\" caption=\"{}\" columnCount=\"{}\" rowHeight=\"{ROW_HEIGHT}\"/>",
            esc_attr(&p.name),
            esc_attr(&p.cache),
            esc_attr(caption),
            sl.columns.clamp(1, MAX_COLUMNS)
        );
    }
    x.push_str("</slicers>");
    out.slicers.parts = out.slicers.parts.saturating_add(1);
    let n = out.slicers.parts;
    out.part(&format!("xl/slicers/slicer{n}.xml"), Some(CT_SLICER), x.into_bytes());
    Some(rels.add_uri(REL_SLICER, &format!("../slicers/slicer{n}.xml")))
}

/// The sheet extension listing the slicer part `rid`.
pub(crate) fn sheet_ext(rid: &str) -> String {
    format!(
        "<ext uri=\"{SHEET_EXT_URI}\" xmlns:x15=\"{NS_X15}\"><x15:slicerList xmlns:x14=\"{NS_X14}\"><x14:slicer r:id=\"{}\"/></x15:slicerList></ext>",
        esc_attr(rid)
    )
}

/// The `Slicer_…` defined names Excel expects beside the slicer caches.
pub(crate) fn defined_names(out: &Out) -> String {
    let mut s = String::new();
    for c in &out.slicers.caches {
        let _ = write!(s, "<definedName name=\"{}\">#N/A</definedName>", esc_attr(&c.name));
    }
    s
}

/// Writes the slicer cache parts; returns the workbook extension listing them ("" without any).
pub(crate) fn write_caches(out: &mut Out, wb_rels: &mut Rels) -> String {
    let caches = out.slicers.caches.clone();
    if caches.is_empty() {
        return String::new();
    }
    let mut ext = format!("<ext uri=\"{WORKBOOK_EXT_URI}\" xmlns:x15=\"{NS_X15}\"><x15:slicerCaches xmlns:x14=\"{NS_X14}\">");
    for (i, c) in caches.iter().enumerate() {
        let n = i + 1;
        let x = format!(
            "{XML_DECL}<slicerCacheDefinition xmlns=\"{NS_X14}\" xmlns:mc=\"{NS_MC}\" mc:Ignorable=\"x\" xmlns:x=\"{NS_MAIN}\" name=\"{}\" sourceName=\"{}\"><extLst><x:ext uri=\"{TABLE_CACHE_EXT_URI}\" xmlns:x15=\"{NS_X15}\"><x15:tableSlicerCache tableId=\"{}\" column=\"{}\"/></x:ext></extLst></slicerCacheDefinition>",
            esc_attr(&c.name),
            esc_attr(&c.source),
            c.table_id,
            c.column
        );
        out.part(&format!("xl/slicerCaches/slicerCache{n}.xml"), Some(CT_SLICER_CACHE), x.into_bytes());
        let rid = wb_rels.add_uri(REL_SLICER_CACHE, &format!("slicerCaches/slicerCache{n}.xml"));
        let _ = write!(ext, "<x14:slicerCache r:id=\"{rid}\"/>");
    }
    ext.push_str("</x15:slicerCaches></ext>");
    ext
}

// ---------------------------------------------------------------- reading

/// Slicers read so far: (model sheet index, slicer id, cache name).
#[derive(Default)]
pub(crate) struct SlicersIn {
    pending: Vec<(usize, u32, String)>,
}

/// Reads the slicer parts of the sheet part `part` (model sheet `si`): each slicer frame the
/// drawing reader added gets its caption, button columns and cache.
pub(crate) fn read_sheet(cx: &mut Ctx<'_>, part: &str, sheet: &mut Sheet, si: usize, found: &mut SlicersIn) -> Result<(), IoError> {
    if sheet.slicers.is_empty() {
        return Ok(());
    }
    let rels = cx.pkg.rels(part)?;
    for rel in rels.iter().filter(|r| r.kind == "slicer" && !r.external) {
        let Some(x) = cx.optional_xml(&rel.target)? else { continue };
        for e in x.kids("slicer").take(MAX_SLICERS) {
            let (Some(name), Some(cache)) = (e.attr("name"), e.attr("cache")) else { continue };
            let pending = &found.pending;
            let Some(sl) = sheet
                .slicers
                .iter_mut()
                .find(|s| s.table.is_empty() && s.caption == name && !pending.iter().any(|(psi, id, _)| *psi == si && *id == s.id))
            else {
                continue;
            };
            sl.caption = e.attr("caption").unwrap_or(name).to_string();
            sl.columns = e.attr_u32("columnCount").unwrap_or(1).clamp(1, MAX_COLUMNS);
            let id = sl.id;
            found.pending.push((si, id, cache.to_string()));
        }
    }
    Ok(())
}

/// Binds the slicers read to their tables through the workbook's slicer caches. Slicers that
/// can't be bound are dropped with a warning. Returns the names of the caches used (ASCII lower
/// case): their `Slicer_…` defined names are not workbook names.
pub(crate) fn resolve(cx: &mut Ctx<'_>, wb: &mut Workbook, wb_rels: &[Rel], found: SlicersIn) -> Result<HashSet<String>, IoError> {
    let mut used = HashSet::new();
    if wb.sheets.iter().all(|s| s.slicers.is_empty()) {
        return Ok(used);
    }
    // (cache name, table id in the file, one-based column)
    let mut caches: Vec<(String, u32, u32)> = vec![];
    for rel in wb_rels.iter().filter(|r| r.kind == "slicerCache" && !r.external).take(MAX_SLICERS) {
        let Some(x) = cx.optional_xml(&rel.target)? else { continue };
        let Some(name) = x.attr("name") else { continue };
        let table = x.child("extLst").into_iter().flat_map(|l| l.kids("ext")).find_map(|e| e.child("tableSlicerCache"));
        if let Some(t) = table
            && let (Some(table_id), Some(column)) = (t.attr_u32("tableId"), t.attr_u32("column"))
        {
            caches.push((name.to_string(), table_id, column));
        }
    }
    // (sheet, slicer id, table name, column name, selection)
    let mut bound: Vec<(usize, u32, String, String, Option<Vec<String>>)> = vec![];
    for (si, id, cache) in &found.pending {
        let Some((cache_name, table_id, column)) = caches.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(cache)) else { continue };
        let Some((_, table_name)) = cx.table_file_ids.iter().find(|(fid, _)| fid == table_id) else { continue };
        let Some(table) = wb.sheets.iter().flat_map(|s| s.tables.iter()).find(|t| t.name.eq_ignore_ascii_case(table_name)) else { continue };
        let Some(ci) = column.checked_sub(1) else { continue };
        let Some(col) = table.columns.get(ci as usize) else { continue };
        let selected = table.filter.iter().find(|(o, _)| *o == ci).and_then(|(_, c)| match c {
            FilterCriterion::Values { values, .. } => Some(values.clone()),
            _ => None,
        });
        used.insert(cache_name.to_ascii_lowercase());
        bound.push((*si, *id, table.name.clone(), col.name.clone(), selected));
    }
    for (si, id, table, column, selected) in bound {
        if let Some(sheet) = wb.sheet_mut(si)
            && let Some(sl) = sheet.slicers.iter_mut().find(|s| s.id == id)
        {
            sl.table = table;
            sl.column = column;
            sl.selected = selected;
        }
    }
    let mut dropped = 0usize;
    for si in 0..wb.sheets.len() {
        if wb.sheets.get(si).is_some_and(|s| s.slicers.iter().any(|sl| sl.table.is_empty()))
            && let Some(sheet) = wb.sheet_mut(si)
        {
            let before = sheet.slicers.len();
            sheet.slicers.retain(|sl| !sl.table.is_empty());
            dropped += before - sheet.slicers.len();
        }
    }
    if dropped > 0 {
        cx.warn(format!(
            "{dropped} slicer{} that {} not filter a table (PivotTable slicers, timelines…) {} dropped",
            if dropped == 1 { "" } else { "s" },
            if dropped == 1 { "does" } else { "do" },
            if dropped == 1 { "was" } else { "were" }
        ));
    }
    Ok(used)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use lantern_grid_core::{CellRef, RangeRef, Value};
    use lantern_grid_model::*;

    use crate::{read_xlsx, write_xlsx};

    fn table() -> Table {
        Table {
            id: 1,
            name: "Sales".into(),
            range: RangeRef::parse("A1:B5").unwrap(),
            header_row: true,
            totals_row: false,
            columns: ["Region", "Amount"]
                .iter()
                .map(|n| TableColumn { name: (*n).into(), totals: TotalsFn::None, totals_label: None, formula: None, unique_name: None, xml: None })
                .collect(),
            style: String::new(),
            banded_rows: true,
            banded_cols: false,
            first_col: false,
            last_col: false,
            filter_button: true,
            filter: vec![],
            table_type: None,
            connection_id: None,
        }
    }

    fn book(selected: Option<Vec<String>>) -> Workbook {
        let mut wb = Workbook::new();
        let s = wb.sheet_mut(0).unwrap();
        s.set_value(CellRef::new(0, 0), Value::text("Region"));
        s.set_value(CellRef::new(0, 1), Value::text("Amount"));
        for (i, r) in ["East", "West", "East", "North"].iter().enumerate() {
            s.set_value(CellRef::new(1 + i as u32, 0), Value::text(*r));
            s.set_value(CellRef::new(1 + i as u32, 1), Value::Number(i as f64));
        }
        let mut t = table();
        if let Some(values) = &selected {
            t.filter = vec![(0, FilterCriterion::Values { values: values.clone(), blanks: false, identities: vec![] })];
        }
        s.tables.push(t);
        let anchor = Anchor { cell: CellRef::new(1, 4), dx: 0.0, dy: 0.0, width: 144.0, height: 200.0, ..Default::default() };
        s.slicers.push(Slicer { id: 7, table: "Sales".into(), column: "Region".into(), caption: "Region".into(), anchor, selected, columns: 2 });
        wb
    }

    fn part(bytes: &[u8], name: &str) -> Option<String> {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
        let mut f = zip.by_name(name).ok()?;
        let mut s = String::new();
        f.read_to_string(&mut s).ok()?;
        Some(s)
    }

    #[test]
    fn a_table_slicer_survives_an_xlsx_round_trip() {
        let wb = book(Some(vec!["East".into()]));
        let bytes = write_xlsx(&wb).unwrap();
        let cache = part(&bytes, "xl/slicerCaches/slicerCache1.xml").expect("slicer cache part");
        assert!(cache.contains("tableSlicerCache tableId=\"1\" column=\"1\""), "{cache}");
        assert!(part(&bytes, "xl/slicers/slicer1.xml").expect("slicer part").contains("cache=\"Slicer_Region\""));
        let workbook = part(&bytes, "xl/workbook.xml").unwrap();
        assert!(workbook.contains("<definedName name=\"Slicer_Region\">#N/A</definedName>"), "{workbook}");
        assert!(workbook.contains(super::WORKBOOK_EXT_URI));

        let (back, report) = read_xlsx(&bytes).unwrap();
        assert!(report.warnings.iter().all(|w| !w.contains("slicer") && !w.contains("extension")), "{:?}", report.warnings);
        let s = back.sheet(0).unwrap();
        assert_eq!(s.slicers.len(), 1);
        let sl = &s.slicers[0];
        assert_eq!((sl.table.as_str(), sl.column.as_str(), sl.caption.as_str(), sl.columns), ("Sales", "Region", "Region", 2));
        assert_eq!(sl.anchor.cell, CellRef::new(1, 4));
        assert_eq!(sl.selected.as_deref(), Some(&["East".to_string()][..]));
        assert!(back.names.is_empty(), "the cache's name is not a workbook name: {:?}", back.names);

        // Saved again, it keeps its names: nothing piles up.
        let again = write_xlsx(&back).unwrap();
        let (third, _) = read_xlsx(&again).unwrap();
        assert_eq!(third.sheet(0).unwrap().slicers.len(), 1);
        assert!(part(&again, "xl/workbook.xml").unwrap().contains("<definedName name=\"Slicer_Region\">"));
    }

    #[test]
    fn a_slicer_without_its_table_is_not_written() {
        let mut wb = book(None);
        wb.sheet_mut(0).unwrap().tables.clear();
        let bytes = write_xlsx(&wb).unwrap();
        assert!(part(&bytes, "xl/slicerCaches/slicerCache1.xml").is_none());
        assert!(part(&bytes, "xl/slicers/slicer1.xml").is_none());
        let (back, _) = read_xlsx(&bytes).unwrap();
        assert!(back.sheet(0).unwrap().slicers.is_empty());
    }
}
