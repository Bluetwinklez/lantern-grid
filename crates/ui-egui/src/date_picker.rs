// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Calendar for the selected worksheet cell. The cursor is a workbook date serial.

use egui::{Key, Modifiers, Rect, Sense, Ui, pos2, vec2};
use lantern_grid_engine::core::date::{DateSystem, datetime_from_serial, days_in_month_in, max_serial, serial_from_ymd};
use lantern_grid_engine::core::region::{self, Region};
use lantern_grid_engine::core::{CellRef, RangeRef};
use lantern_grid_engine::model::{ErrorStyle, Sheet, ValidationKind, Workbook};
use serde_json::json;

use crate::grid::Geo;
use crate::icons::{self, Icon};
use crate::{SheetApp, theme::Tokens};

pub(crate) const LABEL: &str = "Date Picker";

#[derive(Clone, Copy)]
pub(crate) struct Picker {
    document: u64,
    sheet_uid: u64,
    system: DateSystem,
    cell: CellRef,
    day: i64,
}

pub(crate) fn eligible(wb: &Workbook, sh: &Sheet, cell: CellRef) -> bool {
    if let Some(rule) = sh.validations.iter().find(|rule| rule.ranges.iter().any(|r| r.contains(cell))) {
        if rule.kind == ValidationKind::Date {
            return true;
        }
        if rule.kind == ValidationKind::List {
            return false;
        }
    }
    let format = lantern_grid_engine::display::number_format(wb.styles.get(sh.style_id(cell)).num_fmt.as_str());
    format.date_shape(sh.value(cell).as_f64().unwrap_or(0.0)).is_some_and(|(date, _)| date)
}

fn today(system: DateSystem) -> i64 {
    let now = lantern_grid_engine::calc::now_serial();
    let serial = lantern_grid_engine::core::date::serial_in_system(system, now);
    (serial.floor() as i64).clamp(first_day(system), max_serial(system))
}

fn first_day(system: DateSystem) -> i64 {
    i64::from(system == DateSystem::D1900)
}

pub(crate) fn open(app: &mut SheetApp, cell: CellRef) -> bool {
    let Some(doc) = app.session.active() else { return false };
    let sheet = doc.wb.active_sheet();
    let Some(sh) = doc.wb.sheet(sheet) else { return false };
    let cell = sh.merge_at(cell).map_or(cell, |r| r.start);
    if !doc.selection.contains(cell) || !eligible(&doc.wb, sh, cell) || app.editor.is_some() || app.dialog.is_some() {
        return false;
    }
    let system = doc.wb.date_system;
    let day = sh.value(cell).as_f64().map(f64::floor).filter(|d| (*d >= first_day(system) as f64) && *d <= max_serial(system) as f64);
    let day = day.map_or_else(|| today(system), |d| d as i64);
    app.grid.date_picker = Some(Picker { document: doc.uid, sheet_uid: sh.uid.get(), system, cell, day });
    true
}

fn month_start(system: DateSystem, year: i32, month: u32, first_weekday: usize) -> Option<(i64, usize)> {
    let serial = serial_from_ymd(system, i64::from(year), i64::from(month), 1)?;
    let weekday = datetime_from_serial(system, serial)?.weekday as usize;
    Some((serial as i64, (weekday + 7 - first_weekday) % 7))
}

fn move_month(system: DateSystem, day: i64, step: i32) -> i64 {
    let Some(date) = datetime_from_serial(system, day as f64) else { return day };
    let month = date.year * 12 + date.month as i32 - 1 + step;
    let (year, month) = (month.div_euclid(12), month.rem_euclid(12) as u32 + 1);
    let dom = date.day.min(days_in_month_in(system, year, month));
    serial_from_ymd(system, i64::from(year), i64::from(month), i64::from(dom)).map_or(day, |n| n as i64)
}

fn commit(app: &mut SheetApp, picker: Picker, day: i64, region: &Region) {
    let Some(doc) = app.session.active() else { return };
    let validation = lantern_grid_engine::cmd::data::check_validation(&doc.wb, doc.wb.active_sheet(), picker.cell, &day.to_string());
    if let Some((rule, message)) = validation {
        if rule.error_style == ErrorStyle::Stop {
            let title = if rule.error_title.is_empty() { app.ui.language.tr(LABEL).to_owned() } else { rule.error_title };
            app.message = Some((title, message));
            return;
        }
        app.toast = Some((message, crate::now_ms()));
    }
    app.run_or_alert("cell.set", json!({"cell": picker.cell.a1(), "dateSerial": day, "dateRegion": region.tag}));
}

fn calendar(ui: &mut Ui, picker: &mut Picker, system: DateSystem, region: &Region, lang: crate::i18n::Language) -> Option<i64> {
    let date = datetime_from_serial(system, picker.day as f64)?;
    let (start, offset) = month_start(system, date.year, date.month, region.first_weekday())?;
    let count = days_in_month_in(system, date.year, date.month) as usize;
    ui.horizontal(|ui| {
        let previous = ui.small_button("‹").on_hover_text(lang.tr("Previous Month"));
        previous.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, lang.tr("Previous Month")));
        if previous.clicked() {
            previous.surrender_focus();
            picker.day = move_month(system, picker.day, -1);
        }
        ui.label(format!("{} {}", region.months[date.month as usize - 1], date.year));
        let next = ui.small_button("›").on_hover_text(lang.tr("Next Month"));
        next.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, lang.tr("Next Month")));
        if next.clicked() {
            next.surrender_focus();
            picker.day = move_month(system, picker.day, 1);
        }
    });
    let mut picked = None;
    egui::Grid::new("calendar_days").min_col_width(24.0).show(ui, |ui| {
        for column in 0..7 {
            ui.label(region.weekdays_abbr[(region.first_weekday() + column) % 7]);
        }
        ui.end_row();
        for index in 0..(offset + count).div_ceil(7) * 7 {
            if let Some(dom) = index.checked_sub(offset).filter(|&day| day < count) {
                let serial = start + dom as i64;
                if ui.selectable_label(picker.day == serial, (dom + 1).to_string()).clicked() {
                    picked = Some(serial);
                }
            } else {
                ui.label("");
            }
            if index % 7 == 6 {
                ui.end_row();
            }
        }
    });
    if ui.button(lang.tr("Today")).clicked() {
        picked = Some(today(system));
    }
    picked
}

/// The floating calendar owns the grid keyboard while open.
pub(crate) fn show(app: &mut SheetApp, ui: &mut Ui, geo: &Geo, sh: &Sheet, wb: &Workbook) -> bool {
    let mut picker = app.grid.date_picker.take();
    let Some(doc) = app.session.active() else { return false };
    if app.dialog.is_some() || app.message.is_some() || app.editor.is_some() || app.text_box_editor.is_some() {
        return false;
    }
    let active = doc.selection.active;
    let active = sh.merge_at(active).map_or(active, |range| range.start);
    picker = picker.filter(|p| p.document == doc.uid && p.sheet_uid == sh.uid.get() && p.system == wb.date_system && p.cell == active);
    let cell = picker.map_or(active, |p| p.cell);
    if !eligible(wb, sh, cell) || geo.hidden_under_frozen(sh, cell) {
        return false;
    }
    let cell_rect = geo.range_rect(sh, sh.merge_at(cell).unwrap_or_else(|| RangeRef::cell(cell)));
    if !cell_rect.intersect(geo.cells).is_positive() {
        return false;
    }
    let lang = app.ui.language;
    let region = region::lookup(lang.code());
    let size = cell_rect.height().clamp(16.0, 22.0);
    let right = (cell_rect.right() + 1.0).min(geo.cells.right() - size);
    let icon = geo.mirror_rect(Rect::from_min_size(pos2(right, cell_rect.top()), vec2(size, size)));
    let button = ui.interact(icon, ui.id().with("date_picker_button"), Sense::click());
    let t = Tokens::get(ui.ctx());
    ui.painter().rect_filled(icon, 2.0, t.menu_bg);
    icons::paint_on_sheet(ui.painter(), icon.shrink(2.0), Icon::Calendar, t.text);
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, lang.tr(LABEL)));
    let button = button.on_hover_text(lang.tr(LABEL));
    if button.clicked() {
        button.surrender_focus();
        if picker.is_none() {
            open(app, cell);
            ui.ctx().request_repaint();
        }
        return true;
    }
    let Some(picker) = picker else { return false };
    show_calendar(app, ui, geo, cell_rect, picker, region);
    true
}

fn show_calendar(app: &mut SheetApp, ui: &mut Ui, geo: &Geo, cell_rect: Rect, mut picker: Picker, region: &Region) {
    let lang = app.ui.language;
    let system = picker.system;
    let key = ui.input_mut(|i| {
        [Key::Escape, Key::Enter, Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown, Key::PageUp, Key::PageDown]
            .into_iter()
            .find(|&key| i.consume_key(Modifiers::NONE, key))
    });
    if key == Some(Key::Escape) {
        release_focus(ui);
        return;
    }
    picker.day = match key {
        Some(Key::ArrowLeft) => picker.day - 1,
        Some(Key::ArrowRight) => picker.day + 1,
        Some(Key::ArrowUp) => picker.day - 7,
        Some(Key::ArrowDown) => picker.day + 7,
        Some(Key::PageUp) => move_month(system, picker.day, -1),
        Some(Key::PageDown) => move_month(system, picker.day, 1),
        _ => picker.day,
    }
    .clamp(first_day(system), max_serial(system));
    let above = cell_rect.bottom() + 250.0 > ui.ctx().content_rect().bottom() && cell_rect.top() - 250.0 >= ui.ctx().content_rect().top();
    let (anchor, pivot) = match (above, geo.rtl) {
        (false, false) => (cell_rect.left_bottom(), egui::Align2::LEFT_TOP),
        (false, true) => (cell_rect.left_bottom(), egui::Align2::RIGHT_TOP),
        (true, false) => (cell_rect.left_top(), egui::Align2::LEFT_BOTTOM),
        (true, true) => (cell_rect.left_top(), egui::Align2::RIGHT_BOTTOM),
    };
    let position = geo.mirror_pos(anchor);
    let mut picked = (key == Some(Key::Enter)).then_some(picker.day);
    let area =
        egui::Area::new(ui.id().with("date_picker_popup")).fixed_pos(position).pivot(pivot).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                let clicked = calendar(ui, &mut picker, system, region, lang);
                picked = clicked.or(picked);
            });
        });
    if let Some(day) = picked {
        release_focus(ui);
        commit(app, picker, day, region);
    } else if !crate::grid::editor::popup_dismissed(&area.response, true) {
        app.grid.date_picker = Some(picker);
    }
}

fn release_focus(ui: &Ui) {
    ui.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{DateSystem, Workbook, datetime_from_serial, eligible, month_start, move_month, serial_from_ymd};
    use lantern_grid_engine::core::{CellRef, RangeRef};
    use lantern_grid_engine::model::{NumFmt, Validation, ValidationKind};

    #[test]
    fn month_grid_accounts_for_week_start_and_the_workbook_leap_day() {
        let sys = DateSystem::D1900;
        assert_eq!(month_start(sys, 2024, 2, 0).unwrap().1, 4);
        assert_eq!(month_start(sys, 2024, 2, 1).unwrap().1, 3);
        let january = serial_from_ymd(sys, 1900, 1, 31).unwrap();
        assert_eq!(move_month(sys, january as i64, 1), 60);
        assert_eq!(datetime_from_serial(sys, 60.0).unwrap().day, 29);
        assert_eq!(month_start(DateSystem::D1904, 1904, 1, 0), Some((0, 5)));
    }

    #[test]
    fn date_format_and_validation_offer_a_calendar_but_time_format_does_not() {
        let mut wb = Workbook::new();
        let date = wb.styles.derive(Default::default(), |st| st.num_fmt = NumFmt::new("yyyy-mm-dd"));
        let time = wb.styles.derive(Default::default(), |st| st.num_fmt = NumFmt::new("h:mm"));
        let [a, b, c] = [CellRef::new(0, 0), CellRef::new(0, 1), CellRef::new(0, 2)];
        let sh = wb.sheet_mut(0).unwrap();
        sh.set_style(a, date);
        sh.set_style(b, time);
        sh.validations.push(Validation { kind: ValidationKind::Date, ranges: vec![RangeRef::cell(c)], ..Validation::default() });
        let sh = wb.active().unwrap();
        assert!(eligible(&wb, sh, a));
        assert!(!eligible(&wb, sh, b));
        assert!(eligible(&wb, sh, c));
    }
}
