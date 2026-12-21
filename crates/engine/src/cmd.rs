// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! The command registry. Ids follow Excel's ribbon (`home.bold`, `insert.chart`,
//! `data.sortAscending`) plus primitive editing commands (`cell.set`, `selection.set`).

pub mod analysis;
pub mod controls;
pub mod data;
pub mod draw;
pub mod edit;
pub mod equation;
pub mod extra;
pub mod file;
pub mod forecast;
pub mod format;
pub mod formulas;
pub mod insert;
pub mod inspect;
pub mod macros;
pub mod pivot;
pub mod print;
pub mod python;
pub mod quick_analysis;
pub mod review;
pub mod sheet;
pub mod slicer;
pub mod solver;
pub mod spelling;
pub mod stash;
pub mod view;
pub mod whatif;
pub mod wordart;

use lantern_grid_calc::Key;
use lantern_grid_core::{CellRef, RangeRef};
use lantern_grid_model::Workbook;
use serde::Serialize;
use serde_json::Value as Json;

use crate::{DocState, EngineError, Result, Selection, Session};

pub type Run = fn(&mut Session, &Json) -> Result<Json>;
pub type Enabled = fn(&Session) -> std::result::Result<(), String>;

pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Ribbon/menu placement, e.g. `["Home", "Font"]`. Empty = not in menus.
    pub menu: &'static [&'static str],
    /// Portable notation: `Cmd` is ⌘ on macOS and Ctrl elsewhere.
    pub shortcut: Option<&'static str>,
    /// macOS override when its key differs. Equal to `shortcut` marks a Mac-only shortcut
    /// (Align Left/Center): other platforms show none. See [`CommandInfo::shortcut_for_platform`].
    pub shortcut_mac: Option<&'static str>,
    pub params: &'static str,
    pub enabled: Enabled,
    pub run: Run,
    pub journal: bool,
    pub undoable: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommandInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub menu: Vec<&'static str>,
    pub shortcut: Option<&'static str>,
    pub shortcut_mac: Option<&'static str>,
    pub params: &'static str,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
}

impl CommandInfo {
    /// Format the portable shortcut notation for the runtime operating system.
    pub fn shortcut_for_platform(&self, mac: bool) -> Option<String> {
        let keys = if mac {
            self.shortcut_mac.or(self.shortcut)
        } else if self.shortcut_mac.is_some() && self.shortcut_mac == self.shortcut {
            // An identical Mac override marks a Mac-only display shortcut.
            // The portable field remains unchanged for legacy CLI consumers.
            None
        } else {
            self.shortcut
        }?;
        if mac {
            return Some(keys.to_owned());
        }
        Some(keys.split('+').map(|part| if part == "Cmd" { "Ctrl" } else { part }).collect::<Vec<_>>().join("+"))
    }
}

impl CommandSpec {
    pub fn info(&self, s: &Session) -> CommandInfo {
        let e = (self.enabled)(s);
        CommandInfo {
            id: self.id,
            label: self.label,
            menu: self.menu.to_vec(),
            shortcut: self.shortcut,
            shortcut_mac: self.shortcut_mac,
            params: self.params,
            enabled: e.is_ok(),
            disabled_reason: e.err(),
        }
    }
}

/// Params that hold a secret: `password`, or a name ending in `Password`.
pub fn is_secret_param(key: &str) -> bool {
    key == "password" || key.ends_with("Password")
}

/// The params as the journal records them: secret params are left out, so a password never
/// reaches the journal dialog, `engine.journal` or a recorded script (saved in the workbook).
/// Replaying such an entry runs the command without that param.
pub fn journal_params(params: &Json) -> Json {
    match params {
        Json::Object(o) => Json::Object(o.iter().filter(|(k, _)| !is_secret_param(k)).map(|(k, v)| (k.clone(), v.clone())).collect()),
        other => other.clone(),
    }
}

pub fn always(_: &Session) -> std::result::Result<(), String> {
    Ok(())
}
pub fn has_doc(s: &Session) -> std::result::Result<(), String> {
    s.active().map(|_| ()).ok_or_else(|| "no workbook open".into())
}
pub fn can_undo(s: &Session) -> std::result::Result<(), String> {
    has_doc(s)?;
    not_grouping(s)?;
    if s.active().is_some_and(|d| !d.undo.is_empty()) { Ok(()) } else { Err("nothing to undo".into()) }
}
pub fn can_redo(s: &Session) -> std::result::Result<(), String> {
    has_doc(s)?;
    not_grouping(s)?;
    if s.active().is_some_and(|d| !d.redo.is_empty()) { Ok(()) } else { Err("nothing to redo".into()) }
}
/// Undo and Redo wait while an undo group is open on the active document (an action that spans
/// several calls is still running).
fn not_grouping(s: &Session) -> std::result::Result<(), String> {
    if s.active().is_some_and(|d| s.in_group(d.uid)) { Err("finish or stop the running action first (automate.stopAction)".into()) } else { Ok(()) }
}
pub fn has_clipboard(s: &Session) -> std::result::Result<(), String> {
    has_doc(s)?;
    if s.clipboard.is_some() { Ok(()) } else { Err("the clipboard is empty".into()) }
}

macro_rules! cmd {
    ($id:literal, $label:literal, [$($m:literal),*], $sc:expr, $params:literal, $en:expr, $run:expr) => {
        $crate::cmd::CommandSpec { id: $id, label: $label, menu: &[$($m),*], shortcut: $sc, shortcut_mac: None, params: $params, enabled: $en, run: $run, journal: true, undoable: true }
    };
    (query $id:literal, $label:literal, [$($m:literal),*], $sc:expr, $params:literal, $en:expr, $run:expr) => {
        $crate::cmd::CommandSpec { id: $id, label: $label, menu: &[$($m),*], shortcut: $sc, shortcut_mac: None, params: $params, enabled: $en, run: $run, journal: false, undoable: false }
    };
    (noundo $id:literal, $label:literal, [$($m:literal),*], $sc:expr, $params:literal, $en:expr, $run:expr) => {
        $crate::cmd::CommandSpec { id: $id, label: $label, menu: &[$($m),*], shortcut: $sc, shortcut_mac: None, params: $params, enabled: $en, run: $run, journal: true, undoable: false }
    };
}
pub(crate) use cmd;

pub fn command_specs() -> &'static [CommandSpec] {
    static SPECS: std::sync::OnceLock<Vec<CommandSpec>> = std::sync::OnceLock::new();
    SPECS.get_or_init(|| {
        let mut v = Vec::new();
        v.extend(file::specs());
        v.extend(crate::recovery::specs());
        v.extend(edit::specs());
        v.extend(format::specs());
        v.extend(sheet::specs());
        v.extend(insert::specs());
        v.extend(controls::specs());
        v.extend(equation::specs());
        v.extend(data::specs());
        v.extend(formulas::specs());
        v.extend(review::specs());
        v.extend(view::specs());
        v.extend(inspect::specs());
        v.extend(extra::specs());
        v.extend(macros::specs());
        v.extend(draw::specs());
        v.extend(wordart::specs());
        v.extend(spelling::specs());
        v.extend(solver::specs());
        v.extend(pivot::specs());
        v.extend(python::specs());
        v.extend(slicer::specs());
        v.extend(whatif::specs());
        v.extend(forecast::specs());
        v.extend(analysis::specs());
        v.extend(print::specs());
        v.extend(quick_analysis::specs());
        v
    })
}

pub fn find_command(id: &str) -> Option<&'static CommandSpec> {
    if let Some(spec) = command_specs().iter().find(|c| c.id == id) {
        return Some(spec);
    }
    // Commands registered by UI integration tests (pending keytips go live
    // the moment their command lands, with no table edit).
    test_commands().iter().find(|c| c.id == id).copied()
}

static TEST_COMMANDS: std::sync::Mutex<Vec<&CommandSpec>> = std::sync::Mutex::new(Vec::new());

/// Test-only: register an extra command so UI integration tests can prove a pending
/// keytip becomes live the moment its command lands (see crates/ui-egui/tests/keytips.rs).
/// Not part of the public API; harmless no-op for production callers who never call it.
#[doc(hidden)]
pub fn register_test_command(id: &'static str, run: Run) {
    // Leaked intentionally: test commands live for the whole process.
    let spec: &'static CommandSpec = Box::leak(Box::new(CommandSpec {
        id,
        label: id,
        menu: &[],
        shortcut: None,
        shortcut_mac: None,
        params: "",
        enabled: |_| Ok(()),
        run,
        journal: true,
        undoable: false,
    }));
    test_commands().push(spec);
}

/// Test-only: an undoable command, to exercise how `execute` records its step.
#[cfg(test)]
pub(crate) fn register_undoable_test_command(id: &'static str, run: Run) {
    let spec: &'static CommandSpec = Box::leak(Box::new(CommandSpec {
        id,
        label: id,
        menu: &[],
        shortcut: None,
        shortcut_mac: None,
        params: "",
        enabled: |_| Ok(()),
        run,
        journal: false,
        undoable: true,
    }));
    test_commands().push(spec);
}

fn test_commands() -> std::sync::MutexGuard<'static, Vec<&'static CommandSpec>> {
    match TEST_COMMANDS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

// ---------------------------------------------------------------- param validation

/// Top-level JSON object keys accepted by each built-in command (`None` for test-only commands).
/// Any other key is refused by [`validate_params`], so a parameter a handler starts to read goes
/// here and into the command's `params` text (`documented_params_are_accepted` compares the two).
pub fn allowed_params(id: &str) -> Option<&'static [&'static str]> {
    Some(match id {
        // file.rs
        "file.new" => &["sample"],
        "file.open" => &["path", "base64", "name", "password", "csvAsText", "readOnly", "modifyPassword"],
        "file.save" => &["path", "keepFormat", "overwrite"],
        "file.saveAs" => &["path", "format", "keepFormat", "overwrite"],
        "file.saveBytes" => &["format"],
        "file.close" => &["document", "force"],
        "file.exportCsv" => &["path", "sheet", "range", "cell", "exactPath", "values"],
        "file.exportHtml" => &["path", "sheet", "range", "cell", "exactPath"],
        "file.properties" => &["title", "subject", "author", "company", "keywords", "description"],
        "file.options" | "window.list" => &[],
        "window.activate" => &["index", "window", "doc"],
        "window.close" => &["window", "doc", "force"],

        // recovery.rs
        "file.recovery.list" => &[],
        "file.recovery.open" | "file.recovery.discard" => &["id"],

        // edit/*
        "cell.set" => &["cell", "sheet", "range", "array", "dateSerial", "input", "value", "dateRegion"],
        "range.setValues" => &["range", "cell", "sheet", "values", "parse"],
        "range.fill" => &["range", "cell", "sheet", "input"],
        "selection.set" => &["sheet", "range", "cell", "active"],
        "selection.move" => &["dr", "dc", "extend", "jump", "page"],
        "selection.next" => &["forward", "byRow"],
        "selection.nextCorner"
        | "edit.selectAll"
        | "selection.currentRegion"
        | "selection.row"
        | "selection.column"
        | "edit.clearClipboard"
        | "edit.beginEdit" => &[],
        "edit.goTo" => &["list", "reference", "range", "record"],
        "edit.goToSpecial" => &["kind"],
        "edit.undo" | "edit.redo" => &["steps"],
        "edit.copy" | "edit.cut" => &["sheet", "range", "cell", "html"],
        "edit.paste" => &["text", "html", "at", "sheet", "range", "cell"],
        "range.move" => &["sheet", "range", "cell", "to", "overwrite"],
        "edit.pasteSpecial" => &["what", "operation", "skipBlanks", "transpose", "link", "sheet", "range", "cell", "at"],
        "edit.clearAll"
        | "edit.clearFormats"
        | "edit.clearContents"
        | "edit.clearComments"
        | "edit.clearHyperlinks"
        | "edit.fillDown"
        | "edit.fillRight"
        | "edit.fillUp"
        | "edit.fillLeft"
        | "edit.flashFill" => &["sheet", "range", "cell"],
        "edit.autoFill" => &["sheet", "range", "cell", "source", "target", "mode"],
        "edit.fillSeries" => &["sheet", "range", "cell", "direction", "type", "step", "stop", "dateUnit"],
        "edit.find" => &["what", "matchCase", "wholeCell", "regex", "lookIn", "byColumns", "all", "within"],
        "edit.replace" => &["what", "with", "matchCase", "wholeCell", "regex", "all", "within"],
        "edit.formatPainter" => &["apply", "sticky"],

        // format/*
        "home.bold"
        | "home.italic"
        | "home.strikethrough"
        | "home.superscript"
        | "home.subscript"
        | "home.wrapText"
        | "home.shrinkToFit"
        | "home.lockCell"
        | "home.alignLeft"
        | "home.alignCenter"
        | "home.alignRight"
        | "home.justify" => &["on", "sheet", "range", "cell"],
        "home.underline" | "home.doubleUnderline" => &["style", "on", "sheet", "range", "cell"],
        "home.fontName" | "home.cellStyle" => &["name", "sheet", "range", "cell"],
        "home.fontSize" => &["size", "sheet", "range", "cell"],
        "home.increaseFontSize"
        | "home.decreaseFontSize"
        | "home.alignTop"
        | "home.alignMiddle"
        | "home.alignBottom"
        | "home.increaseIndent"
        | "home.decreaseIndent"
        | "home.mergeCenter"
        | "home.mergeAcross"
        | "home.mergeCells"
        | "home.centerAcrossSelection"
        | "home.unmergeCells"
        | "home.percent"
        | "home.comma"
        | "home.increaseDecimal"
        | "home.decreaseDecimal" => &["sheet", "range", "cell"],
        "home.fontColor" | "home.fillColor" => &["color", "sheet", "range", "cell"],
        "home.borders" => &["preset", "color", "style", "sheet", "range", "cell"],
        "home.formatCells" => &["style", "sheet", "range", "cell"],
        "home.orientation" => &["angle", "sheet", "range", "cell"],
        "home.numberFormat" => &["code", "format", "sheet", "range", "cell"],
        "home.accounting" => &["symbol", "sheet", "range", "cell"],
        "home.rowHeight" => &["height", "points", "rows", "sheet", "range", "cell"],
        "home.columnWidth" => &["width", "chars", "cols", "sheet", "range", "cell"],
        "home.autofitRowHeight" | "home.hideRows" | "home.unhideRows" => &["rows", "sheet", "range", "cell"],
        "home.autofitColumnWidth" | "home.hideColumns" | "home.unhideColumns" => &["cols", "sheet", "range", "cell"],
        "home.defaultWidth" => &["width", "sheet", "range", "cell"],

        // sheet/*
        "home.insertRows" | "home.deleteRows" => &["rows", "range", "count", "sheet", "cell"],
        "home.insertColumns" | "home.deleteColumns" => &["cols", "range", "count", "sheet", "cell"],
        "sheet.moveColumns" => &["cols", "range", "count", "before", "sheet", "cell"],
        "home.insertCells" | "home.deleteCells" => &["shift", "range", "cell", "sheet"],
        "home.insertCopiedCells" => &["sheet", "range", "cell", "at", "shift"],
        "home.insertSheet" => &["name", "before"],
        "home.deleteSheet" | "sheet.hide" | "sheet.unhide" | "sheet.activate" => &["sheet", "range", "cell"],
        "sheet.rename" => &["sheet", "range", "cell", "name"],
        "sheet.move" => &["sheet", "range", "cell", "copy", "to"],
        "sheet.tabColor" => &["sheet", "range", "cell", "color"],
        "sheet.next" | "sheet.previous" => &[],

        // insert/*
        "insert.table" | "home.formatAsTable" => &["range", "cell", "sheet", "header", "name", "style", "table"],
        "table.totalRow"
        | "table.bandedRows"
        | "table.bandedColumns"
        | "table.headerRow"
        | "table.firstColumn"
        | "table.lastColumn" => &["table", "on"],
        "table.style" => &["table", "style"],
        "table.rename" => &["table", "name"],
        "table.convertToRange" => &["table"],
        "table.totalFunction" => &["table", "column", "function"],
        "insert.chart" | "insert.recommendedCharts" => {
            &["range", "cell", "sheet", "type", "subtype", "at", "title", "width", "height", "mode", "anchorMode"]
        }
        "insert.chartRecommendations" => &["range", "cell", "sheet"],
        "chart.set" | "chart.changeType" => &[
            "chart",
            "at",
            "quartiles",
            "type",
            "subtype",
            "dataTable",
            "dataTableKeys",
            "dataTableHorizontalBorder",
            "dataTableVerticalBorder",
            "dataTableOutline",
            "title",
            "legend",
            "dataLabels",
            "gridlines",
            "style",
            "holeSize",
            "firstSliceAngle",
            "xTitle",
            "yTitle",
            "width",
            "height",
            "dx",
            "dy",
        ],
        "chart.switchRowColumn" | "chart.delete" => &["chart"],
        "insert.sparkline" => &["range", "location", "type", "markers"],
        "insert.picture" => &["placement", "base64", "path", "at", "alt", "mime", "width", "height", "mode", "anchorMode"],
        "insert.shape" | "insert.textBox" => &["kind", "at", "fill", "line", "width", "height", "mode", "anchorMode", "text"],
        "shape.setText" => &["id", "text"],
        "object.delete" => &["id", "kind"],
        "object.move" => &["id", "kind", "at", "rotation", "dx", "dy", "width", "height"],
        "object.setAnchorMode" => &["id", "kind", "mode", "anchorMode"],
        "insert.link" => &["sheet", "range", "cell", "remove", "target", "text", "tooltip"],
        "link.open" => &["url", "target", "sheet", "range", "cell"],
        "review.newNote" | "review.newComment" | "review.replyComment" => &["sheet", "range", "cell", "text", "author"],
        "review.resolveComment" => &["sheet", "range", "cell", "resolved"],
        "review.deleteComment" | "review.showNote" => &["sheet", "range", "cell"],
        "insert.symbol" => &["char"],
        "home.conditionalFormat" => &["range", "cell", "sheet", "rule"],
        "home.clearRules" => &["sheet", "range", "cell"],
        "home.manageRules" => &["sheet", "range", "cell", "delete", "moveUp", "moveDown", "edit", "rule"],
        "insert.icons" => &["name", "size", "at", "color", "mode", "anchorMode"],

        // controls.rs
        "insert.button" => &["at", "cell", "dx", "dy", "width", "height", "mode", "anchorMode", "macro", "input", "output", "command", "params", "text"],
        "insert.slider" | "insert.spinButton" => {
            &["horizontal", "at", "cell", "dx", "dy", "width", "height", "mode", "anchorMode", "min", "max", "step", "page", "link", "value"]
        }
        "control.format" => &["id", "text", "name", "print", "locked", "horizontal", "min", "max", "step", "page", "value", "link"],
        "control.assign" => &["id", "macro", "input", "output", "command", "params", "clear"],
        "control.setValue" => &["id", "value"],
        "control.press" => &["id", "approve", "onConflict", "overwrite", "timeLimit"],
        "control.list" => &[],

        // equation.rs
        "insert.equation" => &["latex", "size", "color", "cell", "at"],
        "equation.edit" => &["id", "latex"],

        // data/*
        "data.sortAscending" | "data.sortDescending" => &["sheet", "range", "cell", "column"],
        "data.sort" => &["sheet", "range", "cell", "header", "orientation", "matchCase", "keys"],
        "data.filter" => &["sheet", "range", "cell"],
        "data.filterBy" => &["column", "clear", "values", "identities", "blanks", "custom", "top", "aboveAverage"],
        "data.clearFilter" | "data.reapply" | "data.circleInvalid" => &[],
        "data.removeDuplicates" => &["sheet", "range", "cell", "header", "columns"],
        "data.textToColumns" => &["range", "cell", "sheet", "delimiters", "other", "fixedWidths", "treatConsecutive", "textQualifier", "destination"],
        "data.validation" => &[
            "range",
            "cell",
            "sheet",
            "clear",
            "type",
            "operator",
            "errorStyle",
            "formula1",
            "formula2",
            "ignoreBlank",
            "dropdown",
            "inputTitle",
            "inputMessage",
            "errorTitle",
            "errorMessage",
        ],
        "data.validate" => &["cell", "input"],
        "data.validationList" => &["cell", "search"],
        "data.group" | "data.ungroup" => &["sheet", "range", "cell", "rows", "cols", "by"],
        "data.hideDetail" | "data.showDetail" => &["rows", "cols", "by", "level"],
        "data.showLevels" => &["rows", "cols"],
        "data.outlineSettings" => &["sheet", "range", "cell", "summaryBelow", "summaryRight"],
        "data.subtotal" => &["sheet", "range", "cell", "header", "groupBy", "function", "columns"],
        "data.flashFill" => &["range", "cell", "sheet"],

        // formulas.rs
        "formulas.calculationOptions" => &["mode", "iterative", "maxIterations", "maxChange", "precisionAsDisplayed"],
        "formulas.autoSum" => &["function", "range", "cell", "enter"],
        "formulas.insertFunction" => &["name"],
        "formulas.functions" => &["category", "search"],
        "formulas.defineName" => &["name", "oldName", "force", "scope", "refersTo", "comment", "oldScope"],
        "formulas.deleteName" => &["name", "force", "scope"],
        "formulas.nameManager" | "formulas.removeArrows" | "formulas.errorChecking" | "formulas.calculateNow" | "formulas.calculateSheet" => &[],
        "formulas.createFromSelection" => &["range", "cell", "top", "left", "bottom", "right", "replace", "force"],
        "formulas.pasteName" => &["list", "name", "at"],
        "formulas.tracePrecedents" | "formulas.traceDependents" | "formulas.traceError" => &["cell"],
        "formulas.selectPrecedents" | "formulas.selectDependents" => &["cell", "all"],
        "formulas.showFormulas" => &["on"],
        "formulas.convertToNumber" => &["sheet", "range", "cell"],
        "formulas.evaluateFormula" | "formulas.evaluate" => &["formula", "cell"],

        // review.rs
        "review.protectSheet" => &[
            "sheet",
            "range",
            "cell",
            "selectLockedCells",
            "selectUnlockedCells",
            "formatCells",
            "formatColumns",
            "formatRows",
            "insertColumns",
            "insertRows",
            "deleteColumns",
            "deleteRows",
            "sort",
            "autofilter",
            "password",
        ],
        "review.unprotectSheet" => &["sheet", "range", "cell", "password"],
        "review.protectWorkbook" => &["on", "password"],
        "review.workbookStatistics"
        | "review.checkAccessibility"
        | "review.previousComment"
        | "review.nextComment"
        | "review.convertToComments" => &[],
        "review.allowEditRanges" => &["sheet", "range", "cell", "action", "title", "password", "newTitle"],
        "review.showComments" | "review.showAllNotes" => &["on"],

        // view.rs
        "view.freezePanes" | "view.freezeTopRow" | "view.freezeFirstColumn" | "view.unfreezePanes" => &["sheet", "range", "cell"],
        "view.gridlines"
        | "view.headings"
        | "view.showZeros"
        | "view.showOutlineSymbols"
        | "view.showObjects"
        | "view.showSheetTabs"
        | "view.showHorizontalScrollBar"
        | "view.showVerticalScrollBar"
        | "view.rightToLeft"
        | "view.formulaBar"
        | "pageLayout.printGridlines"
        | "pageLayout.printHeadings" => &["on"],
        "view.statusBar" => &["average", "count", "numericalCount", "minimum", "maximum", "sum"],
        "view.zoom" => &["percent"],
        "view.zoom100" => &[],
        "view.zoomToSelection" => &["viewWidth", "viewHeight"],
        "pageLayout.orientation" => &["orientation"],
        "pageLayout.size" => &["paper"],
        "pageLayout.margins" => &["preset", "left", "right", "top", "bottom", "header", "footer"],
        "pageLayout.printArea" => &["clear", "range", "cell"],
        "pageLayout.printTitles" => &["rows", "cols"],
        "pageLayout.scaleToFit" => &["scale", "width", "height"],
        "pageLayout.breaks" => &["cell", "insert", "remove", "reset"],
        "pageLayout.headerFooter" => &[
            "sheet",
            "range",
            "cell",
            "part",
            "section",
            "page",
            "text",
            "header",
            "footer",
            "firstHeader",
            "firstFooter",
            "evenHeader",
            "evenFooter",
            "differentFirst",
            "differentOddEven",
            "scaleWithDoc",
            "alignWithMargins",
        ],
        "pageLayout.theme" => &["name", "colors", "majorFont", "minorFont"],

        // inspect.rs
        "document.inspect" | "selection.stats" | "history.list" => &[],
        "sheet.read" => &["range", "cell", "sheet", "formulas", "formatted"],
        "cell.get" => &["cell", "sheet", "range"],
        "app.commands" => &["search"],

        // extra/*
        "chart.addElement" => &[
            "chart",
            "element",
            "on",
            "position",
            "dataTable",
            "dataTableKeys",
            "dataTableHorizontalBorder",
            "dataTableVerticalBorder",
            "dataTableOutline",
            "series",
            "forward",
            "backward",
            "displayEquation",
            "displayRSquared",
            "type",
            "order",
            "period",
        ],
        "chart.quickLayout" => &["chart", "layout"],
        "chart.changeColors" => &["chart", "colors", "palette"],
        "chart.selectData" => &["chart", "range", "byRows", "categories", "removeSeries"],
        "chart.setValuesRange" => &["chart", "range"],
        "chart.move" => &["chart", "sheet", "at"],
        "chart.formatSelection" => &["chart", "series", "color"],
        "chart.shapeFill" => &["kind", "color", "id", "chart", "series"],
        "chart.shapeOutline" => &["kind", "color", "id"],
        "arrange.bringForward" | "arrange.sendBackward" => &["id", "kind", "toFront", "toBack"],
        "arrange.selectionPane"
        | "view.split"
        | "view.newWindow"
        | "view.macros"
        | "data.queriesConnections"
        | "automate.allScripts"
        | "automate.stopAction"
        | "home.addIns"
        | "formulas.recentlyUsed"
        | "formulas.financial"
        | "formulas.logical"
        | "formulas.text"
        | "formulas.dateTime"
        | "formulas.lookupReference"
        | "formulas.mathTrig" => &[],
        "arrange.align" | "arrange.group" => &["kind", "ids", "align"],
        "arrange.rotate" => &["kind", "flip", "id"],
        "view.normal" | "view.pageLayout" | "view.pageBreakPreview" => &["sheet", "range", "cell"],
        "view.customViews" => &["save", "show", "delete"],
        "view.arrangeAll" => &["arrange", "activeWorkbook"],
        "view.hideWindow" | "view.switchWindows" => &["window", "doc"],
        "view.unhideWindow" => &["window", "doc", "index"],
        "view.ruler" => &["on"],
        "table.resize" => &["range", "table"],
        "table.removeDuplicates" => &["table", "sheet", "range", "cell", "header", "columns"],
        "data.fromTextCsv" | "data.getData" => &["text", "path", "delimiter", "sheet"],
        "data.fromTableRange" => &["range", "cell"],
        "automate.recordActions" => &["stop", "name"],
        "automate.newScript" => &["name", "commands"],
        "automate.runScript" => &["name", "trusted", "timeLimit"],
        "automate.trustScripts" => &["trusted"],
        "automate.deleteScript" => &["name"],
        "insert.checkbox" | "cell.toggleCheckbox" => &["sheet", "range", "cell"],
        "pageLayout.themeColors" => &["name", "colors", "majorFont", "minorFont"],
        "pageLayout.themeFonts" => &["major", "minor"],
        "pageLayout.themeEffects" => &["name"],
        "pageLayout.background" => &["clear", "placement", "base64", "path", "at", "alt", "mime", "width", "height", "mode", "anchorMode"],
        "home.drawBorder" => &["edge", "preset", "color", "style", "sheet", "range", "cell"],
        "home.newCellStyle" => &["name", "fromCell"],
        "formulas.moreFunctions" => &["category"],
        "formulas.useInFormula" => &["name"],
        "formulas.watchWindow" => &["add", "remove"],

        // macros/*
        "macro.list" => &[],
        "macro.get" | "macro.delete" => &["name"],
        "macro.rename" => &["name", "to"],
        "macro.save" => &["macro", "replace", "v", "name", "description", "shortcut", "inputs", "steps", "output", "permissions"],
        "macro.run" => &["name", "inputs", "output", "approve", "onConflict", "overwrite", "timeLimit"],
        "macro.check" => &["name", "inputs", "output", "onConflict", "overwrite", "timeLimit"],
        "macro.record" => &["stop", "cancel", "relative", "name", "shortcut", "description"],
        "macro.debug" => &["action", "breakpointsOnly", "keep", "step", "breakpoints", "name", "inputs", "output", "approve", "onConflict", "overwrite", "timeLimit"],

        // draw.rs
        "draw.pen" => &["on", "color", "width"],
        "draw.eraser" => &["on"],
        "draw.lasso" => &[],
        "draw.stroke" => &["points", "color", "width"],
        "draw.inkToShape" => &["id"],

        // wordart.rs
        "insert.wordArt" => &[
            "style",
            "text",
            "at",
            "mode",
            "anchorMode",
            "fill",
            "outline",
            "outlineWidth",
            "shadow",
            "bold",
            "italic",
            "fontSize",
            "width",
            "height",
        ],
        "wordArt.set" => &["id", "style", "text", "fill", "outline", "outlineWidth", "shadow", "bold", "italic", "fontSize"],

        // spelling.rs
        "review.spelling" => &["sheet", "range", "cell"],
        "review.addToDictionary" | "review.thesaurus" => &["word"],
        "review.changeSpelling" => &["word", "to", "all", "cell"],

        // solver.rs
        "data.solver" => &[
            "saved",
            "objective",
            "setObjective",
            "set",
            "goal",
            "to",
            "value",
            "variables",
            "changing",
            "byChanging",
            "constraints",
            "nonNegative",
            "method",
            "maxEvaluations",
            "integerOptimality",
            "populationSize",
            "mutationRate",
            "randomSeed",
            "convergence",
            "generationsWithoutImprovement",
            "requireBounds",
            "keep",
            "saveModel",
            "reports",
        ],
        "data.solverReport" => &[
            "reports",
            "model",
            "values",
            "original",
            "message",
            "skipNotOptimal",
            "objective",
            "setObjective",
            "set",
            "goal",
            "to",
            "value",
            "variables",
            "changing",
            "byChanging",
            "constraints",
            "nonNegative",
            "method",
            "maxEvaluations",
            "integerOptimality",
            "populationSize",
            "mutationRate",
            "randomSeed",
            "convergence",
            "generationsWithoutImprovement",
            "requireBounds",
            // A `data.solver` result with `reports` added is accepted as it is.
            "status",
            "evaluations",
            "changed",
            "skippedReports",
        ],
        "data.solverSaveModel" => &["model", "to", "overwrite"],
        "data.solverLoadModel" => &["from"],
        "data.solverReset" => &[],

        // pivot/*
        "insert.pivotTable" => &["source", "range", "name", "destination", "location", "replace", "rows", "columns", "values", "filters"],
        "insert.recommendedPivotTables" => {
            &["source", "range", "apply", "destination", "location", "name", "replace", "rows", "columns", "values", "filters"]
        }
        "table.summarizePivot" => {
            &["table", "source", "range", "name", "destination", "location", "replace", "rows", "columns", "values", "filters"]
        }
        "pivot.calculatedField" => &["pivot", "replace", "name", "delete", "formula", "values"],
        "insert.pivotChart" => &["pivot", "type", "subtype", "at", "title", "width", "height", "mode", "anchorMode"],
        "pivot.fields" | "pivot.fieldList" | "pivot.delete" => &["pivot"],
        "pivot.list" => &[],
        "pivot.addField" => &["pivot", "replace", "field", "area", "func", "name", "position"],
        "pivot.removeField" => &["pivot", "replace", "field", "area"],
        "pivot.moveField" => &["pivot", "replace", "field", "from", "to", "position"],
        "pivot.valueSettings" => &["pivot", "replace", "field", "index", "func", "showAs", "name", "numberFormat"],
        "pivot.filter" => &["pivot", "replace", "field", "selected"],
        "pivot.sort" => &["pivot", "replace", "field", "order", "by"],
        "pivot.group" => &["pivot", "replace", "field", "by"],
        "pivot.collapse" => &["pivot", "replace", "field", "collapse", "items"],
        "pivot.layout" | "pivot.reportLayout" | "pivot.style" => {
            &["pivot", "replace", "layout", "subtotals", "style", "grandTotalsRows", "grandTotalsCols", "showHeaders"]
        }
        "pivot.grandTotals" => {
            &["pivot", "replace", "mode", "rows", "cols", "layout", "subtotals", "style", "grandTotalsRows", "grandTotalsCols", "showHeaders"]
        }
        "pivot.subtotals" => {
            &["pivot", "replace", "mode", "subtotals", "layout", "style", "grandTotalsRows", "grandTotalsCols", "showHeaders"]
        }
        "pivot.refresh" => &["pivot", "replace"],
        "data.refreshAll" => &["replace"],
        "pivot.changeSource" => &["pivot", "replace", "source", "range"],
        "pivot.showDetails" => &["cell"],
        "pivot.options" => &["pivot", "enableShowDetails", "autoRefresh", "replace"],

        // python.rs
        "python.set" => &["cell", "sheet", "range", "code", "output"],
        "python.output" => &["cell", "sheet", "range", "mode"],

        // slicer.rs
        "insert.slicer" | "table.insertSlicer" => &["table", "sheet", "range", "cell", "column", "at", "columns", "width", "height"],
        "slicer.toggle" => &["slicer", "value", "multi"],
        "slicer.selectAll" | "slicer.clear" | "slicer.delete" => &["slicer"],

        // whatif/*
        "data.goalSeek" => &["set", "changing", "to"],
        "data.scenarioManager" => &["sheet"],
        "data.scenarioAdd" => &["name", "changing", "values", "comment", "replace"],
        "data.scenarioShow" | "data.scenarioDelete" => &["name"],
        "data.scenarioSummary" => &["resultCells"],
        "data.dataTable" => &["range", "rowInput", "columnInput"],
        "data.advancedFilter" => &["range", "criteria", "unique", "copyTo"],
        "data.consolidate" => &["function", "topRow", "leftColumn", "sources", "destination"],

        // forecast.rs
        "data.forecastSheet" => &[
            "seasonality",
            "fillMissing",
            "aggregate",
            "confidenceInterval",
            "confidence",
            "chart",
            "statistics",
            "timeline",
            "values",
            "range",
            "end",
            "forecastStart",
            "periods",
        ],

        // analysis.rs
        "data.analysisToolPak" => &[
            "tool",
            "outputTo",
            "output",
            "outputRange",
            "newSheet",
            "overwrite",
            "range",
            "input",
            "labels",
            "groupedBy",
            "summary",
            "confidence",
            "kthLargest",
            "kthSmallest",
            "bins",
            "binRange",
            "cumulative",
            "pareto",
            "inputY",
            "y",
            "inputX",
            "x",
            "constantZero",
            "residuals",
            "standardizedResiduals",
            "normalProbability",
            "interval",
            "standardErrors",
            "damping",
            "alpha",
            "range1",
            "range2",
            "hypothesizedDifference",
            "difference",
            "rowsPerSample",
            "variance1",
            "variance2",
            "inverse",
            "seed",
            "variables",
            "distribution",
            "from",
            "to",
            "step",
            "repeatEach",
            "repeatSequence",
            "count",
            "mean",
            "standardDeviation",
            "p",
            "trials",
            "lambda",
            "valueRange",
            "values",
            "method",
            "samples",
            "period",
        ],

        // print/*
        "file.exportPdf" => &["path", "sheets", "range", "fitToPage", "exactPath"],
        "file.print" => &["path", "sheets", "range", "fitToPage"],
        "file.printPreview" => &["sheets", "range", "fitToPage", "page"],
        "pageLayout.pageSetup" => &[
            "sheet",
            "range",
            "cell",
            "orientation",
            "pageOrder",
            "paper",
            "margins",
            "left",
            "right",
            "top",
            "bottom",
            "header",
            "footer",
            "titleRows",
            "titleCols",
            "printArea",
            "rowBreaks",
            "colBreaks",
            "scale",
            "fitWidth",
            "fitHeight",
            "fitToPage",
            "centerH",
            "centerV",
            "gridlines",
            "headings",
        ],

        // quick_analysis.rs
        "analysis.addTotal" => &["function", "direction", "overwrite", "range", "cell", "sheet"],
        "analysis.addSparklines" => &["direction", "type", "markers", "overwrite", "range", "cell", "sheet"],

        _ => return None,
    })
}

/// Keys older versions' dialogs sent along with the real parameters (form state the command never
/// read). Macros and scripts recorded from those dialogs still hold them, so they stay ignored
/// instead of stopping the run.
fn recorded_form_keys(id: &str) -> &'static [&'static str] {
    match id {
        "view.zoom" | "view.zoomToSelection" => &["preset", "percent", "viewWidth", "viewHeight"],
        "data.textToColumns" => &["tab", "semicolon", "comma", "space"],
        "data.removeDuplicates" | "data.subtotal" => &["columnsText"],
        "data.analysisToolPak" => &["pick", "askOverwrite"],
        "data.solver" | "data.solverReport" => {
            &["newLhs", "newOp", "newRhs", "optionsView", "optionsBackup", "askModelOverwrite", "modelNote", "modelArea", "modelRange"]
        }
        _ => &[],
    }
}

/// Refuses parameters that are not a JSON object and keys the command does not know: a misspelled
/// key would otherwise be ignored and the command would act on its default (the active cell).
pub(crate) fn validate_params(id: &str, params: &Json) -> Result<()> {
    let Some(allowed) = allowed_params(id) else {
        return Ok(());
    };
    let Some(obj) = params.as_object() else {
        return Err(bad(id, "parameters must be a JSON object"));
    };
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) && !recorded_form_keys(id).contains(&key.as_str()) {
            return Err(bad(id, format!("unknown parameter `{key}`")));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- param helpers

pub(crate) fn bad(cmd: &str, msg: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: cmd.into(), msg: msg.into() }
}
pub(crate) fn str_param<'a>(p: &'a Json, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Json::as_str)
}
pub(crate) fn f64_param(p: &Json, key: &str) -> Option<f64> {
    p.get(key).and_then(Json::as_f64)
}
pub(crate) fn bool_param(p: &Json, key: &str) -> Option<bool> {
    p.get(key).and_then(Json::as_bool)
}
pub(crate) fn u32_param(p: &Json, key: &str) -> Option<u32> {
    p.get(key).and_then(Json::as_u64).map(|v| v.min(u32::MAX as u64) as u32)
}

/// An object anchor mode from Excel's wording or the model's: `"moveAndSize"`/`"twoCell"`,
/// `"moveOnly"`/`"oneCell"`, `"absolute"`/`"don't move or size"` (case-insensitive).
pub(crate) fn anchor_mode_param(p: &Json) -> Option<lantern_grid_model::AnchorMode> {
    parse_anchor_mode(str_param(p, "mode").or_else(|| str_param(p, "anchorMode"))?)
}

pub(crate) fn parse_anchor_mode(s: &str) -> Option<lantern_grid_model::AnchorMode> {
    match s.to_ascii_lowercase().replace([' ', '-', '_', '\''], "").as_str() {
        "moveandsize" | "moveandsizeandcells" | "twocell" => Some(lantern_grid_model::AnchorMode::MoveAndSize),
        "moveonly" | "movebutdontsize" | "movebutdontsizewithcells" | "onecell" => Some(lantern_grid_model::AnchorMode::MoveOnly),
        "absolute" | "dontmoveorsize" | "dontmoveorsizewithcells" | "none" => Some(lantern_grid_model::AnchorMode::Absolute),
        _ => None,
    }
}

/// The wire name of an anchor mode (matches the `mode` param of [`anchor_mode_param`]).
pub(crate) fn anchor_mode_name(m: lantern_grid_model::AnchorMode) -> &'static str {
    match m {
        lantern_grid_model::AnchorMode::MoveAndSize => "moveAndSize",
        lantern_grid_model::AnchorMode::MoveOnly => "moveOnly",
        lantern_grid_model::AnchorMode::Absolute => "absolute",
    }
}
pub(crate) fn ok() -> Result<Json> {
    Ok(Json::Null)
}

/// A range parameter (`"A1:B2"`, `"Sheet2!A1"`, `"B:B"`), defaulting to the current selection's
/// areas.
pub(crate) fn target_ranges(s: &Session, p: &Json) -> Result<Vec<RangeRef>> {
    if let Some(r) = str_param(p, "range").or_else(|| str_param(p, "cell")) {
        let (_, body) = split_sheet(r);
        let mut out = Vec::new();
        for part in body.split(',') {
            out.push(RangeRef::parse(part).ok_or_else(|| bad("range", format!("not a range: `{part}`")))?);
        }
        return Ok(out);
    }
    Ok(s.doc()?.selection.ranges.clone())
}

/// A `rows`/`cols` parameter: `3:5` and `B:C`, or a single `3` or `B`.
pub(crate) fn parse_lines(t: &str) -> Option<RangeRef> {
    RangeRef::parse(t).or_else(|| if t.contains(':') { None } else { RangeRef::parse(&format!("{t}:{t}")) })
}

pub(crate) fn target_range(s: &Session, p: &Json) -> Result<RangeRef> {
    Ok(target_ranges(s, p)?.first().copied().unwrap_or_default())
}

/// The sheet a call names (`sheet` param or a `Sheet!` prefix on `range`), else the active one.
pub(crate) fn target_sheet(s: &Session, p: &Json) -> Result<usize> {
    let d = s.doc()?;
    if let Some(v) = p.get("sheet") {
        if let Some(i) = v.as_u64() {
            return if (i as usize) < d.wb.sheets.len() { Ok(i as usize) } else { Err(bad("sheet", "no such sheet")) };
        }
        if let Some(n) = v.as_str() {
            return d.wb.sheet_index(n).ok_or_else(|| bad("sheet", format!("no sheet named `{n}`")));
        }
    }
    if let Some(r) = str_param(p, "range").or_else(|| str_param(p, "cell"))
        && let (Some(sh), _) = split_sheet(r)
    {
        return d.wb.sheet_index(&sh).ok_or_else(|| bad("range", format!("no sheet named `{sh}`")));
    }
    Ok(d.wb.active_sheet())
}

pub(crate) use lantern_grid_core::split_sheet;

/// A single-cell parameter. Absent or null is `Ok(None)` (callers default it); a value that is not
/// a cell reference, or that names a sheet other than the active one, is an error rather than a
/// silent fallback to some other cell.
pub(crate) fn cell_param(s: &Session, p: &Json, key: &str) -> Result<Option<CellRef>> {
    cell_param_on(s, p, key, s.doc()?.wb.active_sheet())
}

/// Like [`cell_param`], for a command that operates on `sheet` (a `Sheet!` prefix must name it).
pub(crate) fn cell_param_on(s: &Session, p: &Json, key: &str, sheet: usize) -> Result<Option<CellRef>> {
    let t = match p.get(key) {
        None | Some(Json::Null) => return Ok(None),
        Some(Json::String(t)) => t,
        Some(v) => return Err(bad("cell", format!("invalid cell reference `{v}` for `{key}`"))),
    };
    let (sh, body) = split_sheet(t);
    let c = CellRef::parse(body).ok_or_else(|| bad("cell", format!("invalid cell reference `{t}` for `{key}`")))?;
    if let Some(name) = sh
        && s.doc()?.wb.sheet_index(&name) != Some(sheet)
    {
        return Err(bad("cell", format!("`{t}` for `{key}` names a sheet other than the one this command works on")));
    }
    Ok(Some(c))
}

/// Applies an edit to a copy of the active workbook, then recalculates and commits it.
/// `changed` collects cells whose content changed; set `structural` for row/column/sheet edits
/// (full recalc).
pub struct Ctx<'a> {
    pub wb: Workbook,
    pub changed: Vec<Key>,
    pub structural: bool,
    /// Recalculate every formula without the other effects of `structural` (table headers are not
    /// resynchronized, array formulas are still checked): for edits that change only what a
    /// function reads, like sheet protection.
    pub recalc_all: bool,
    pub sel: &'a mut Selection,
    /// Rows whose automatic height should be recomputed (sheet, row).
    pub fit_rows: Vec<(usize, u32)>,
    /// The command applied sheet protection itself (row/column inserts and deletes the
    /// protection allows), so cells it shifts aren't refused as edits of locked cells.
    pub protection_checked: bool,
    /// The structural edits the command made, in order (the sheet's name, the edit), as
    /// references were rewritten for them.
    pub edits: Vec<(String, lantern_grid_formula::adjust::Edit)>,
}

pub(crate) fn edit<R>(s: &mut Session, f: impl FnOnce(&mut Ctx) -> Result<R>) -> Result<R> {
    let d = s.doc_mut()?;
    commit(d, |cx| {
        let r = f(cx)?;
        crate::tables::sync_headers(cx);
        Ok(r)
    })
}

fn wall_clock() -> std::time::Duration {
    std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default()
}

pub(crate) fn commit<R>(d: &mut DocState, f: impl FnOnce(&mut Ctx) -> Result<R>) -> Result<R> {
    // `LANTERN_GRID_PROFILE` timing, never on wasm where the clock traps. `elapsed` on the epoch
    // reads the wall clock without the (disallowed) `now`.
    let t0 = if cfg!(target_arch = "wasm32") { None } else { std::env::var_os("LANTERN_GRID_PROFILE").map(|_| wall_clock()) };
    let since = |t0: std::time::Duration| wall_clock().saturating_sub(t0);
    let mut sel = d.selection.clone();
    let mut ctx = Ctx {
        wb: (*d.wb).clone(),
        changed: Vec::new(),
        structural: false,
        recalc_all: false,
        sel: &mut sel,
        fit_rows: Vec::new(),
        protection_checked: false,
        edits: Vec::new(),
    };
    let r = f(&mut ctx)?;
    let Ctx { mut wb, mut changed, structural, recalc_all, mut fit_rows, protection_checked, edits, .. } = ctx;
    // Equations whose source changed (or that arrived without a layout, as from a paste) are
    // laid out here, so painting only ever reads the cache.
    wb.refresh_equations();
    if !protection_checked {
        check_protection(&d.wb, &wb, &d.unlocked_ranges)?;
    }
    if !structural {
        check_arrays(&d.wb, &wb)?;
    }
    if wb.calc.precision_as_displayed {
        round_edited_as_displayed(&d.wb, &mut wb, &mut changed, structural);
    }
    if let Some(log) = d.touched.as_mut() {
        for (si, c) in changed.iter().take(TOUCH_LOG_LIMIT.saturating_sub(log.len())) {
            if let Some(sh) = wb.sheet(*si) {
                log.push((sh.name.clone(), *c));
            }
        }
    }
    if let Some(log) = d.edits.as_mut() {
        log.extend(edits);
    }
    if changed.len() <= 200_000 {
        fit_rows.extend(changed.iter().map(|(s, c)| (*s, c.row)));
    }
    if let Some(t0) = t0 {
        eprintln!("commit: edit {:?}, {} changed", since(t0), changed.len());
    }
    // An earlier edit in this command may have left its recalculation for later (see
    // `Session::defer_recalc_over`): it is done with this one.
    let mut keys: Vec<lantern_grid_calc::Key> = Vec::new();
    let mut full = structural || recalc_all;
    match d.deferred.take() {
        Some(crate::Deferred::Cells(left)) => keys = left,
        Some(crate::Deferred::Taken) => full = true,
        None => {}
    }
    if full {
        d.calc.recalc_all(&mut wb);
    } else if !changed.is_empty() || !keys.is_empty() {
        keys.extend(changed.iter().copied());
        let defer = d.defer_over.is_some_and(|limit| !has_auto_refresh_pivots(&wb) && dependents_exceed(&d.calc.graph, &keys, limit));
        if defer {
            d.deferred = Some(crate::Deferred::Cells(keys));
        } else {
            d.calc.cells_changed(&mut wb, &keys);
        }
    }
    controls::sync_linked_values(&mut wb);
    // PivotTables with Refresh on edit follow their (recalculated) source, then whatever reads
    // their reports is recalculated. One pass: a report feeding another such report's source
    // updates that one on the next edit.
    if let Some(report_cells) = crate::pivot::auto_refresh(&d.wb, &mut wb) {
        if report_cells.is_empty() {
            d.calc.recalc_all(&mut wb);
        } else {
            d.calc.cells_changed(&mut wb, &report_cells);
        }
    }
    if let Some(t0) = t0 {
        eprintln!("commit: + recalc {:?}", since(t0));
    }
    fit_rows.sort_unstable();
    fit_rows.dedup();
    let mut sweep: Option<(usize, MergeSweep)> = None;
    let mut left = MERGE_FIT_WORK;
    for (si, row) in fit_rows {
        if sweep.as_ref().is_none_or(|(at, _)| *at != si) {
            if let Some((_, old)) = &sweep {
                left = old.left();
            }
            sweep = Some((si, MergeSweep::new(left)));
        }
        if let Some((_, sw)) = sweep.as_mut() {
            fit_row_height(&mut wb, si, row, sw);
        }
    }
    if let Some(t0) = t0 {
        eprintln!("commit: + rows {:?}", since(t0));
    }
    d.wb = std::sync::Arc::new(wb);
    d.selection = sel;
    Ok(r)
}

/// Whether more than `limit` formulas depend, directly or through other formulas, on the cells
/// in `changed`. Stops counting past `limit`, so a large edit costs at most that many visits.
fn dependents_exceed(graph: &lantern_grid_calc::recalc::Graph, changed: &[lantern_grid_calc::Key], limit: usize) -> bool {
    let mut seen: std::collections::HashSet<lantern_grid_calc::Key> = std::collections::HashSet::new();
    let mut stack: Vec<lantern_grid_calc::Key> = changed.to_vec();
    let mut found: Vec<lantern_grid_calc::Key> = Vec::new();
    while let Some((sheet, cell)) = stack.pop() {
        found.clear();
        graph.dependents(sheet, cell, &mut found);
        for &k in &found {
            if seen.insert(k) {
                if seen.len() > limit {
                    return true;
                }
                stack.push(k);
            }
        }
    }
    false
}

/// A PivotTable that refreshes on edit reads recalculated values in the same command, so a
/// workbook with one never leaves its recalculation for later.
fn has_auto_refresh_pivots(wb: &Workbook) -> bool {
    wb.sheets.iter().any(|sh| sh.pivots.iter().any(|p| p.auto_refresh))
}

/// "Set precision as displayed": a number typed, pasted or reformatted is stored as its format
/// shows it (Excel rounds a constant when it is entered and when its cell's format changes,
/// observed through COM). Only cells the edit touched are visited, so this costs nothing for
/// the rest of the workbook; formula cells whose format changed are recalculated, and the
/// recalculation rounds them. A structural edit recalculates everything anyway, so it only
/// rounds its constants (a sheet the edit created, for one, holds written numbers).
fn round_edited_as_displayed(old: &Workbook, wb: &mut Workbook, changed: &mut Vec<lantern_grid_calc::Key>, structural: bool) {
    let mut prec = lantern_grid_calc::DisplayedPrecision::new();
    for si in 0..wb.sheets.len() {
        let Some(after) = wb.sheets.get(si) else { continue };
        // Sheets are matched by name. A sheet the edit created has no earlier version, so all of
        // its cells are new.
        let before = old.sheet_index(&after.name).and_then(|i| old.sheets.get(i));
        if before.is_some_and(|b| std::sync::Arc::ptr_eq(b, after)) {
            continue;
        }
        let diffs: Vec<CellRef> = match before {
            Some(before) => before.cells.diff(&after.cells),
            None => after.cells.iter().map(|(c, _)| c).collect(),
        };
        let mut anchors = std::collections::HashSet::new();
        for &c in &diffs {
            if !structural && after.cell(c).is_some_and(|cell| cell.formula.is_some()) {
                changed.push((si, c));
                anchors.insert(c);
            }
        }
        let updates = displayed_updates(&mut prec, wb, si, diffs.iter().copied());
        // A spill destination is no stored cell: reformatting it (or its row or column) leaves
        // no change in the store, so its anchor is recalculated to round the new element.
        if let (Some(before), false) = (before, structural) {
            for (&anchor, range) in &after.spill_ranges {
                if !anchors.contains(&anchor)
                    && (diffs.iter().any(|d| range.contains(*d))
                        || line_styles_differ(&before.rows, &after.rows, range.start.row, range.end.row)
                        || line_styles_differ(&before.cols, &after.cols, range.start.col, range.end.col))
                {
                    changed.push((si, anchor));
                }
            }
        }
        if updates.is_empty() {
            continue;
        }
        let Some(sh) = wb.sheet_mut(si) else { continue };
        for (c, r) in updates {
            if let Some(cell) = sh.cells.get_mut(c) {
                cell.value = lantern_grid_core::Value::Number(r);
                if !structural {
                    changed.push((si, c));
                }
            }
        }
    }
}

/// Whether any row or column style in `lo..=hi` differs between two sheets' line maps.
fn line_styles_differ(
    before: &std::collections::BTreeMap<u32, lantern_grid_model::LineInfo>,
    after: &std::collections::BTreeMap<u32, lantern_grid_model::LineInfo>,
    lo: u32,
    hi: u32,
) -> bool {
    let style = |m: &std::collections::BTreeMap<u32, lantern_grid_model::LineInfo>, k: u32| m.get(&k).and_then(|l| l.style);
    after.range(lo..=hi).any(|(k, l)| l.style != style(before, *k)) || before.range(lo..=hi).any(|(k, l)| l.style != style(after, *k))
}

/// Turning "Set precision as displayed" on rounds every number constant in the workbook to its
/// format, permanently (Excel warns "Data will permanently lose accuracy"). Formulas are rounded
/// by the recalculation that follows.
pub(crate) fn round_all_constants_as_displayed(wb: &mut Workbook) {
    let mut prec = lantern_grid_calc::DisplayedPrecision::new();
    for si in 0..wb.sheets.len() {
        let Some(sh) = wb.sheets.get(si) else { continue };
        let updates = displayed_updates(&mut prec, wb, si, sh.cells.iter().map(|(c, _)| c));
        if updates.is_empty() {
            continue;
        }
        let Some(sh) = wb.sheet_mut(si) else { continue };
        for (c, r) in updates {
            if let Some(cell) = sh.cells.get_mut(c) {
                cell.value = lantern_grid_core::Value::Number(r);
            }
        }
    }
}

/// The constants among `cells` on sheet `si` whose value the option changes, with their rounded
/// values. A locked constant on a protected sheet keeps its value: protection keeps its content,
/// and rounding it by its format would change the content that the sheet protects.
fn displayed_updates(
    prec: &mut lantern_grid_calc::DisplayedPrecision,
    wb: &Workbook,
    si: usize,
    cells: impl Iterator<Item = CellRef>,
) -> Vec<(CellRef, f64)> {
    let Some(sh) = wb.sheet(si) else { return Vec::new() };
    cells
        .filter(|&c| !(sh.is_protected() && wb.styles.get(sh.style_id(c)).protection.locked))
        .filter_map(|c| {
            let cell = sh.cell(c)?;
            match cell.value {
                lantern_grid_core::Value::Number(n) if cell.formula.is_none() => {
                    let r = prec.round(wb, si, c, n);
                    (r.to_bits() != n.to_bits()).then_some((c, r))
                }
                _ => None,
            }
        })
        .collect()
}
/// The most cells a dry run's touch log keeps; a footprint whose log is full may be missing writes
/// that kept a cell's value, so a shift is refused then.
pub(crate) const TOUCH_LOG_LIMIT: usize = 1_000_000;

/// Excel's message for an edit of a locked cell on a protected sheet.
pub(crate) const PROTECTED: &str = "The cell or chart you're trying to change is on a protected sheet.";

/// Refuses an edit that changed what a locked cell on a protected sheet holds (its value or
/// formula), or that unlocked it, whichever command made it. Sheets are matched by name, so
/// moving, renaming or deleting a sheet isn't an edit of its cells. A sort or duplicate removal
/// that moves an unlocked cell with equal content onto a locked one changes no content but would
/// leave the cell editable, so the effective lock (row and column formats included) is compared
/// as well.
fn check_protection(old: &Workbook, new: &Workbook, unlocked: &[(String, String)]) -> Result<()> {
    for sh in &old.sheets {
        if !sh.is_protected() {
            continue;
        }
        let Some(after) = new.sheet_index(&sh.name).and_then(|i| new.sheets.get(i)) else { continue };
        if std::sync::Arc::ptr_eq(sh, after) || !after.is_protected() {
            continue;
        }
        for c in sh.cells.diff(&after.cells) {
            let unlocked_now = !new.styles.get(after.style_id(c)).protection.locked;
            if (unlocked_now || !same_content(sh.cell(c), after.cell(c)))
                && old.styles.get(sh.style_id(c)).protection.locked
                && let Some(m) = locked_cell_error(sh, c, unlocked)
            {
                return Err(EngineError::Other(m));
            }
        }
    }
    Ok(())
}

/// Refuses an action a protected sheet does not allow, by the tick box for it in Review ▸ Protect
/// Sheet. `what` names the action in the message. An unprotected sheet allows everything.
///
/// Cell edits are guarded separately, by whether the cell is locked (`locked_cell_error`): these
/// permissions are the ones that are not about one cell's contents.
pub(crate) fn refuse_unless_allowed(s: &Session, sheet: usize, what: &str, pick: fn(&lantern_grid_model::SheetProtection) -> bool) -> Result<()> {
    if s.doc()?.wb.sheet(sheet).is_some_and(|sh| sh.protection.as_ref().is_some_and(|pr| !pick(pr))) {
        return Err(EngineError::Other(format!("{what} isn't allowed on this protected sheet (Review › Unprotect Sheet).")));
    }
    Ok(())
}

/// Whether a locked cell on a protected sheet stays locked: `None` when it's in an Allow Edit
/// Range without a password or one unlocked in this session, else the message to show.
pub(crate) fn locked_cell_error(sh: &lantern_grid_model::Sheet, c: CellRef, unlocked: &[(String, String)]) -> Option<String> {
    let mut needs_password = None;
    for r in sh.edit_ranges.iter().filter(|r| r.contains(c)) {
        // A range limited to Windows users or groups (a security descriptor) can't be checked
        // here, so without a password it stays locked rather than opening to every editor.
        if (r.password.is_none() && r.security_descriptor.is_none()) || unlocked.iter().any(|(s, t)| *s == sh.name && *t == r.title) {
            return None;
        }
        if r.password.is_some() {
            needs_password.get_or_insert(r.title.as_str());
        }
    }
    Some(match needs_password {
        Some(t) => format!("The range \"{t}\" needs its password before it can be changed (Review › Allow Edit Ranges)."),
        None => PROTECTED.into(),
    })
}

/// Refuses an edit that put something into a cell of a multi-cell legacy array other than its
/// formula cell, while the array stays (Excel: "You can't change part of an array."). The array
/// would show its value there while the file kept the new content. Cells shifted by row and
/// column edits aren't edits of their content, so structural commits aren't checked.
fn check_arrays(old: &Workbook, new: &Workbook) -> Result<()> {
    for sh in &old.sheets {
        if sh.spill.is_empty() {
            continue;
        }
        let Some(after) = new.sheet_index(&sh.name).and_then(|i| new.sheets.get(i)) else { continue };
        if std::sync::Arc::ptr_eq(sh, after) {
            continue;
        }
        for c in sh.cells.diff(&after.cells) {
            let filled = after.cell(c).is_some_and(lantern_grid_model::Cell::has_content);
            if !filled || !sh.spill.contains_key(&c) || same_content(sh.cell(c), after.cell(c)) {
                continue;
            }
            let in_array = sh.spill_ranges.keys().any(|&anchor| {
                anchor != c
                    && after.cell(anchor).and_then(|x| x.formula.as_ref()).and_then(|f| f.array).is_some_and(|a| a.start == anchor && a.contains(c))
            });
            if in_array {
                return Err(EngineError::Other("You can't change part of an array.".into()));
            }
        }
    }
    Ok(())
}

/// Two cells hold the same value, formula or Python code (formats aside; a Python cell's result
/// is not something the person edits).
fn same_content(a: Option<&lantern_grid_model::Cell>, b: Option<&lantern_grid_model::Cell>) -> bool {
    let empty = |c: Option<&lantern_grid_model::Cell>| c.is_none_or(|c| !c.has_content());
    match (a, b) {
        (Some(a), Some(b)) => match (&a.formula, &b.formula) {
            (Some(x), Some(y)) => x.text == y.text && x.array == y.array,
            (None, None) => match (&a.py, &b.py) {
                (Some(x), Some(y)) => x.code == y.code && x.object == y.object,
                (None, None) => a.value == b.value,
                _ => false,
            },
            _ => false,
        },
        _ => empty(a) && empty(b),
    }
}

/// Lines a single text line needs when word-wrapped into `width` points. The grid wraps whole
/// words (egui's LayoutJob), so dividing the total width by the column width undercounts: each
/// drawn line ends early at the last word that fits. A word wider than the column breaks
/// mid-word, the way egui does. (#1969)
fn wrapped_line_count(line: &str, width: f32, size: f32, bold: bool) -> f32 {
    let word_w = |w: &str| crate::cmd::format::approx_text_width(w, size, bold);
    let space_w = word_w(" ");
    let mut lines = 1.0f32;
    let mut used = 0.0f32;
    for word in line.split_whitespace() {
        let w = word_w(word);
        if w > width {
            // wider than the column: egui fills the current line, then breaks it across lines
            if used > 0.0 {
                lines += 1.0;
            }
            let chunks = (w / width).ceil();
            lines += chunks - 1.0;
            used = w - (chunks - 1.0) * width;
            continue;
        }
        let gap = if used > 0.0 { space_w } else { 0.0 };
        if used + gap + w > width {
            lines += 1.0;
            used = w;
        } else {
            used += gap + w;
        }
    }
    lines
}

/// Recomputes an automatic row height from its content: the largest font, and wrapped text.
/// Rows with a user-set height keep it.
///
/// Line breaks in a cell's text count only when the cell wraps, as in Excel: with Wrap Text off
/// a multi-line value shows on one line and AutoFit gives a one-line row.
pub fn auto_row_height(wb: &mut Workbook, si: usize, row: u32) {
    let mut sweep = MergeSweep::new(MERGE_FIT_WORK);
    fit_row_height(wb, si, row, &mut sweep);
}

/// Most merge comparisons one auto-fit pass (a commit, or opening a workbook) makes. Past it the
/// remaining rows keep the heights they have rather than stall on a sheet whose merges overlap
/// the fitted rows many times over.
pub(crate) const MERGE_FIT_WORK: usize = 50_000_000;

/// The merged areas of one sheet that touch a row, for rows visited in ascending order: the
/// merges are sorted by first row once and swept, so fitting many rows never rescans every merge
/// per row. All comparisons count against [`MERGE_FIT_WORK`].
pub(crate) struct MergeSweep {
    /// Built on the first row that needs merge checks, so rows that return early never pay for it.
    by_start: Option<Vec<lantern_grid_core::RangeRef>>,
    next: usize,
    active: Vec<lantern_grid_core::RangeRef>,
    budget: usize,
    /// The first row was answered by a plain scan: a pass that fits one row never pays for a sort.
    scanned: bool,
}

impl MergeSweep {
    /// A sweep for one sheet's merges with `budget` comparisons left for the pass (carry
    /// [`MergeSweep::left`] of the previous sheet's sweep into the next). Every call to
    /// [`MergeSweep::at`] must pass that same sheet.
    pub(crate) fn new(budget: usize) -> Self {
        Self { by_start: None, next: 0, active: Vec::new(), budget, scanned: false }
    }

    /// Comparisons left for the rest of the pass.
    pub(crate) fn left(&self) -> usize {
        self.budget
    }

    /// Takes `n` comparisons from the budget; `false` once it is spent.
    fn charge(&mut self, n: usize) -> bool {
        match self.budget.checked_sub(n) {
            Some(rest) => {
                self.budget = rest;
                true
            }
            None => {
                self.budget = 0;
                false
            }
        }
    }

    /// The merges covering `row`, or `None` when the budget is spent. Rows must not decrease
    /// between calls (skipping rows is fine).
    fn at(&mut self, sh: &lantern_grid_model::Sheet, row: u32) -> Option<Vec<lantern_grid_core::RangeRef>> {
        if self.by_start.is_none() && !self.scanned {
            self.scanned = true;
            if !self.charge(sh.merges.len()) {
                return None;
            }
            return Some(sh.merges.iter().copied().filter(|m| !m.is_single() && m.start.row <= row && row <= m.end.row).collect());
        }
        if self.by_start.is_none() {
            // Sorting is about n log2 n comparisons, charged before it starts.
            let n = sh.merges.len();
            if !self.charge(n.saturating_mul((usize::BITS - n.leading_zeros()) as usize)) {
                return None;
            }
            let mut v: Vec<lantern_grid_core::RangeRef> = sh.merges.iter().copied().filter(|m| !m.is_single()).collect();
            v.sort_unstable_by_key(|m| m.start.row);
            self.by_start = Some(v);
        }
        let by_start = self.by_start.as_ref()?;
        while let Some(m) = by_start.get(self.next).filter(|m| m.start.row <= row) {
            self.active.push(*m);
            self.next += 1;
        }
        if !self.charge(self.active.len()) {
            return None;
        }
        self.active.retain(|m| m.end.row >= row);
        Some(self.active.clone())
    }
}

/// [`auto_row_height`] with the sheet's merges taken from `sweep`.
pub(crate) fn fit_row_height(wb: &mut Workbook, si: usize, row: u32, sweep: &mut MergeSweep) {
    // Out of budget: the row keeps the height it has.
    if sweep.left() == 0 {
        return;
    }
    let Some(sh) = wb.sheet(si) else { return };
    if sh.rows.get(&row).is_some_and(|i| i.custom) {
        return;
    }
    let default = sh.default_row_height;
    // Fast path: rows of default-size, unwrapped content keep the default height.
    let plain = sh.cells.row(row, 0, lantern_grid_core::MAX_COLS - 1).all(|(_, cell)| {
        let st = wb.styles.get(cell.style);
        st.font.size <= lantern_grid_model::DEFAULT_FONT_SIZE && !st.align.wrap
    });
    if plain {
        if sh.rows.get(&row).is_some_and(|i| i.size.is_some())
            && let Some(shm) = wb.sheet_mut(si)
            && let Some(e) = shm.rows.get_mut(&row)
        {
            {
                e.size = None;
                if *e == lantern_grid_model::LineInfo::default() {
                    shm.rows.remove(&row);
                }
            }
        }
        return;
    }
    let mut need: f32 = default;
    // The cell loop must not rescan every merge per cell: the merges touching this row are
    // picked out once, and per cell the candidates are re-checked (normally none or a couple;
    // a sheet with many merges and many saved columns would otherwise scan all of them per
    // cell, rows × merges × columns).
    // Rows are fitted in ascending order, so the merges touching this one come from a sweep over
    // the sheet's merges sorted once, not from a scan of all of them. Out of budget: the row keeps
    // the height it has.
    let Some(row_merges) = sweep.at(sh, row) else { return };
    for (c, cell) in sh.cells.row(row, 0, lantern_grid_core::MAX_COLS - 1) {
        if !sweep.charge(row_merges.len()) {
            return;
        }
        // Merged cells never auto-fit their rows, like Excel (column autofit skips them too).
        if row_merges.iter().any(|m| m.contains(CellRef::new(row, c))) {
            continue;
        }
        let st = wb.styles.get(cell.style);
        let size = st.font.size;
        // Scaled from an 11pt row's height, not the sheet's default: a sheet whose default
        // already fits a bigger font (21pt rows for 16pt text) would otherwise scale it twice.
        let line = (size * 1.8).round().max(lantern_grid_model::DEFAULT_ROW_HEIGHT * size / lantern_grid_model::DEFAULT_FONT_SIZE);
        let mut lines = 1.0f32;
        if !cell.value.is_empty() || cell.formula.is_some() {
            // Only a wrapping cell is laid out over several lines: each explicit line break
            // starts one, and each line folds at the column width.
            if st.align.wrap {
                let text = crate::display::cell_text(wb, sh, CellRef::new(row, c));
                let w = sh.col_width(c).max(1.0) - 6.0;
                lines = text.lines().map(|l| wrapped_line_count(l, w.max(1.0), size, st.font.bold)).sum::<f32>().max(1.0);
            }
        } else if st.font.size <= lantern_grid_model::DEFAULT_FONT_SIZE {
            continue;
        }
        let h = if lines > 1.0 { (size * 96.0 / 72.0 * 1.22 * lines + 5.0).ceil() } else { line };
        need = need.max(h.min(546.0));
    }
    let Some(shm) = wb.sheet_mut(si) else { return };
    let e = shm.rows.entry(row).or_default();
    e.size = if (need - default).abs() < 0.5 { None } else { Some(need) };
    if *e == lantern_grid_model::LineInfo::default() {
        shm.rows.remove(&row);
    }
}

impl Ctx<'_> {
    pub fn sheet_index(&self) -> usize {
        self.wb.active_sheet()
    }
    pub fn sheet_mut(&mut self, i: usize) -> Result<&mut lantern_grid_model::Sheet> {
        self.wb.sheet_mut(i).ok_or_else(|| EngineError::Other("no such sheet".into()))
    }
    pub fn touch(&mut self, sheet: usize, c: CellRef) {
        self.changed.push((sheet, c));
    }
}

#[cfg(test)]
mod merge_sweep_tests {
    use super::*;

    #[test]
    fn the_budget_carries_from_one_sheets_sweep_to_the_next() {
        let mut sheet = lantern_grid_model::Sheet::new("S");
        for r in ["A1:B2", "C1:D2", "E1:F2"] {
            sheet.merges.push(lantern_grid_core::RangeRef::parse(r).unwrap());
        }
        let mut first = MergeSweep::new(5);
        assert!(first.at(&sheet, 0).is_some(), "the first row is a plain scan: three comparisons");
        assert!(first.at(&sheet, 1).is_none(), "the second row needs the sort: six comparisons, two are left");
        assert_eq!(first.left(), 0);
        // The next sheet starts with what is left: nothing, so it fits nothing.
        let mut second = MergeSweep::new(first.left());
        assert!(second.at(&sheet, 0).is_none());
        assert!(MergeSweep::new(MERGE_FIT_WORK).at(&sheet, 0).is_some());
    }

    #[test]
    fn sorting_the_merges_is_charged() {
        let mut sheet = lantern_grid_model::Sheet::new("S");
        for r in ["A1:B2", "C1:D2", "E1:F2", "G1:H2"] {
            sheet.merges.push(lantern_grid_core::RangeRef::parse(r).unwrap());
        }
        // The first row costs a plain scan (4); from the second on the merges are sorted, about
        // 4 * 3 comparisons: 7 left is not enough, 12 plus the row's 4 is.
        let mut sweep = MergeSweep::new(11);
        assert!(sweep.at(&sheet, 0).is_some());
        assert!(sweep.at(&sheet, 1).is_none());
        assert_eq!(sweep.left(), 0);
        let mut sweep = MergeSweep::new(20);
        assert!(sweep.at(&sheet, 0).is_some() && sweep.at(&sheet, 1).is_some());
    }
}

#[cfg(test)]
mod param_validation_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_command_has_allowed_params() {
        for spec in command_specs() {
            assert!(allowed_params(spec.id).is_some(), "missing allowed_params entry for command `{}`", spec.id);
        }
    }

    /// The parameter names a command's `params` text documents: in its outer `{…}` groups, the
    /// words after `{`, `,` or `|` that a `?` or `:` follows.
    fn documented_params(text: &str) -> Vec<String> {
        let (mut names, mut word) = (Vec::new(), String::new());
        let (mut depth, mut quoted, mut name_next) = (0usize, false, false);
        for c in text.split('→').next().unwrap_or_default().chars() {
            if quoted {
                quoted = c != '"';
                continue;
            }
            if !word.is_empty() {
                if c.is_alphanumeric() {
                    word.push(c);
                    continue;
                }
                let name = std::mem::take(&mut word);
                if matches!(c, '?' | ':') {
                    names.push(name);
                }
            }
            match c {
                '"' => {
                    quoted = true;
                    name_next = false;
                }
                '{' | '(' | '[' => {
                    depth += 1;
                    name_next = c == '{' && depth == 1;
                }
                '}' | ')' | ']' => {
                    depth = depth.saturating_sub(1);
                    name_next = false;
                }
                ',' | '|' if depth == 1 => name_next = true,
                c if name_next && c.is_alphabetic() => {
                    word.push(c);
                    name_next = false;
                }
                c if !c.is_whitespace() => name_next = false,
                _ => {}
            }
        }
        names
    }

    #[test]
    fn documented_params_are_accepted() {
        assert_eq!(documented_params("{range?, to: \"C3, D4\", by?: a|b} | {all: true} → {count: n}"), ["range", "to", "by", "all"]);
        let mut checked = 0;
        for spec in command_specs() {
            let allowed = allowed_params(spec.id).unwrap_or_default();
            for name in documented_params(spec.params) {
                assert!(allowed.contains(&name.as_str()), "`{}` documents `{name}` but allowed_params refuses it", spec.id);
                checked += 1;
            }
        }
        assert!(checked > 900, "only {checked} documented parameters were found");
    }

    /// Every command refuses a key it does not know, before it does anything.
    #[test]
    fn every_command_rejects_an_unknown_parameter() {
        for spec in command_specs() {
            let err = validate_params(spec.id, &json!({"noSuchParam": 1})).unwrap_err();
            assert!(err.to_string().contains("noSuchParam"), "{}: {err}", spec.id);
        }
        // What a dialog of an older version recorded into a macro still runs.
        validate_params("view.zoom", &json!({"percent": 150, "preset": "150", "viewWidth": 800.0})).unwrap();
        validate_params("data.textToColumns", &json!({"delimiters": [","], "comma": true, "tab": false})).unwrap();
    }

    #[test]
    fn unknown_command_parameters_are_rejected() {
        let mut s = Session::new();
        s.new_workbook();

        let err = s.execute("cell.set", json!({"cel": "D1", "input": "5"})).unwrap_err();
        assert!(matches!(err, EngineError::BadParams { ref cmd, .. } if cmd == "cell.set"), "unexpected error: {err:?}");

        // The rejected command must not mutate A1 or dirty the workbook.
        let d = s.doc().unwrap();
        assert!(d.wb.sheet(0).unwrap().cell(CellRef::new(0, 0)).is_none());
        assert!(!d.is_dirty());

        // Valid parameters and empty objects still succeed.
        s.execute("cell.set", json!({"cell": "D1", "input": "5"})).unwrap();
        s.execute("edit.undo", json!({})).unwrap();

        // Non-object parameters are rejected too.
        let err = s.execute("cell.set", json!([1])).unwrap_err();
        assert!(matches!(err, EngineError::BadParams { ref cmd, .. } if cmd == "cell.set"), "unexpected error: {err:?}");
    }
}
