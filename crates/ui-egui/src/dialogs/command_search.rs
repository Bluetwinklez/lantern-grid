use lantern_grid_engine::core::CellRef;

use super::{Dialog, Key, SheetApp, json, vec2};

struct SearchCommand {
    id: &'static str,
    label: &'static str,
    menu: String,
    shortcut: Option<String>,
}

fn matching_commands(app: &SheetApp, query: &str, mac: bool) -> Vec<SearchCommand> {
    let lang = app.ui.language;
    let query = query.trim().to_lowercase();
    let matches = |text: &str| text.to_lowercase().contains(&query);
    let document = app.session.active();
    let can_split = app.grid.tab_split.is_some() && document.is_some_and(|d| d.wb.view.show_sheet_tabs && d.wb.view.show_horizontal_scroll);
    let can_freeze = document.and_then(|d| d.wb.active()).is_some();
    let ui_commands = [
        ("ui.widenSheetTabs", "Widen Sheet Tabs", can_split),
        ("ui.narrowSheetTabs", "Narrow Sheet Tabs", can_split),
        ("ui.freezeRowsAboveSelection", "Freeze Rows Above Active Cell", can_freeze),
        ("ui.freezeColumnsBeforeSelection", "Freeze Columns Before Active Cell", can_freeze),
    ];
    ui_commands
        .into_iter()
        .filter(|&(id, label, enabled)| enabled && (matches(id) || matches(label) || matches(lang.tr(label))))
        .map(|(id, label, _)| SearchCommand { id, label: lang.tr(label), menu: lang.tr_tab("View").to_owned(), shortcut: None })
        .chain(app.session.commands().into_iter().filter_map(|c| {
            // Search exposes the editable Page Setup form, including all six ruler margins.
            let source = if c.id == "pageLayout.pageSetup" { "Custom Margins…" } else { c.label };
            let label = if c.id == "pageLayout.pageSetup" { lang.tr(source) } else { source };
            (c.enabled && (matches(c.id) || matches(c.label) || matches(source) || matches(label))).then(|| SearchCommand {
                id: c.id,
                label,
                menu: c.menu.join(" › "),
                shortcut: c.shortcut_for_platform(mac),
            })
        }))
        .take(40)
        .collect()
}

fn run_search_command(app: &mut SheetApp, id: &str) {
    match id {
        "pageLayout.pageSetup" => app.open_dialog("pageSetup", json!({})),
        "ui.widenSheetTabs" | "ui.narrowSheetTabs" => {
            if let Some(document) = app.session.active() {
                let points = if id == "ui.widenSheetTabs" { 24.0 } else { -24.0 };
                app.grid.tab_split_step = Some((document.uid, points));
            }
        }
        "ui.freezeRowsAboveSelection" | "ui.freezeColumnsBeforeSelection" => {
            let Some(document) = app.session.active() else { return };
            let Some(sheet) = document.wb.active() else { return };
            let (rows, cols) = sheet.freeze.unwrap_or_default();
            let active = document.selection.active;
            let boundary = if id == "ui.freezeRowsAboveSelection" { (active.row, cols) } else { (rows, active.col) };
            if boundary != (rows, cols) {
                let cell = CellRef::new(boundary.0, boundary.1).a1();
                app.run_or_alert("view.freezePanes", json!({"cell": cell}));
            }
        }
        _ => app.run_or_alert(id, json!({})),
    }
}

/// Shows enabled engine commands and actions that need the UI.
pub(super) fn command_search(app: &mut SheetApp, ui: &mut egui::Ui, d: &mut Dialog, confirm: &mut bool) {
    let (down, up, home, end, pgup, pgdn) = ui.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
            i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
            i.consume_key(egui::Modifiers::CTRL, Key::Home),
            i.consume_key(egui::Modifiers::CTRL, Key::End),
            i.consume_key(egui::Modifiers::NONE, Key::PageUp),
            i.consume_key(egui::Modifiers::NONE, Key::PageDown),
        )
    });
    let width = ui.available_width();
    let r = ui.add(
        egui::TextEdit::singleline(&mut d.search).desired_width(width).hint_text(app.ui.language.tr("Type a command, e.g. freeze, chart, bold…")),
    );

    if !d.focus_initialized {
        r.request_focus();
        d.focus_initialized = true;
    }

    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    let cmds = matching_commands(app, &d.search, mac);

    let last = cmds.len().saturating_sub(1);

    let row_h = ui.spacing().interact_size.y.max(20.0);
    let row_step = row_h + ui.spacing().item_spacing.y;

    const LIST_HEIGHT: f32 = 320.0;

    let page_size = ((LIST_HEIGHT / row_step).floor() as usize).saturating_sub(1).max(1);

    if down {
        d.list_index = (d.list_index + 1).min(last);
    }
    if up {
        d.list_index = d.list_index.saturating_sub(1);
    }
    if pgdn {
        d.list_index = (d.list_index + page_size).min(last);
    }
    if pgup {
        d.list_index = d.list_index.saturating_sub(page_size);
    }
    if home {
        d.list_index = 0;
    }
    if end {
        d.list_index = last;
    }

    d.list_index = d.list_index.min(last);

    egui::ScrollArea::vertical().max_height(LIST_HEIGHT).auto_shrink([true, false]).show(ui, |ui| {
        let scroll_area_width = ui.available_width();
        for (i, SearchCommand { id, label, menu, shortcut }) in cmds.iter().enumerate() {
            let text = match shortcut {
                Some(keys) => format!("{label}  ({keys})    {menu}"),
                None => format!("{label}    {menu}"),
            };
            let r = ui.add(egui::Button::selectable(i == d.list_index, text.clone()).truncate().min_size(vec2(scroll_area_width, 20.0)));

            if (down || up || home || end || pgup || pgdn) && i == d.list_index && !ui.clip_rect().contains_rect(r.rect) {
                r.scroll_to_me(Some(if down || end || pgdn { egui::Align::Max } else { egui::Align::Min }));
            }

            if r.clicked() {
                d.list_index = i;
                *confirm = true;
            }

            r.on_hover_text(format!("{text}\n{id}"));
        }
    });
    if ui.input(|i| i.key_pressed(Key::Enter)) {
        *confirm = true;
    }
    if *confirm && let Some(command) = cmds.get(d.list_index) {
        app.dialog = None;
        run_search_command(app, command.id);
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogs::Field;

    #[test]
    fn command_search_exposes_keyboard_equivalents_for_drag_only_actions() {
        for mac in [false, true] {
            let modifiers = egui::Modifiers { alt: true, ctrl: !mac, mac_cmd: mac, command: true, ..egui::Modifiers::NONE };
            assert_eq!(crate::keymap::lookup(Key::P, None, modifiers, mac), Some(crate::keymap::Shortcut::Dialog("commandSearch", json!({}))));
        }
        let mut session = lantern_grid_engine::Session::new();
        session.new_workbook();
        let mut app = SheetApp::new(session, Default::default());
        let ctx = egui::Context::default();
        let frame = |app: &mut SheetApp| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 500.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| crate::tabs::sheet_tabs(app, ui));
            out.textures_delta.clear();
        };
        frame(&mut app);

        for (query, id) in [
            ("widen sheet tabs", "ui.widenSheetTabs"),
            ("narrow sheet tabs", "ui.narrowSheetTabs"),
            ("custom margins", "pageLayout.pageSetup"),
            ("freeze rows above active cell", "ui.freezeRowsAboveSelection"),
            ("freeze columns before active cell", "ui.freezeColumnsBeforeSelection"),
        ] {
            assert!(matching_commands(&app, query, false).iter().any(|c| c.id == id), "missing {id}");
        }

        let uid = app.session.active().unwrap().uid;
        let before = app.grid.tab_split.unwrap().left();
        run_search_command(&mut app, "ui.widenSheetTabs");
        frame(&mut app);
        let wide = app.grid.tab_shares[&uid];
        frame(&mut app);
        assert!(app.grid.tab_split.unwrap().left() > before);
        run_search_command(&mut app, "ui.narrowSheetTabs");
        frame(&mut app);
        assert!(app.grid.tab_shares[&uid] < wide);

        run_search_command(&mut app, "pageLayout.pageSetup");
        let setup = app.dialog.take().expect("the margin command opens Page Setup");
        assert_eq!(setup.command, Some("pageLayout.pageSetup"));
        for key in ["left", "right", "top", "bottom", "header", "footer"] {
            assert!(setup.fields.iter().any(|field| matches!(field, Field::Number { key: name, .. } if *name == key)));
        }

        app.run("view.freezePanes", json!({"cell": "B2"})).unwrap();
        app.run("selection.set", json!({"range": "D5"})).unwrap();
        let frozen = |app: &SheetApp| app.session.active().unwrap().wb.active().unwrap().freeze;
        run_search_command(&mut app, "ui.freezeRowsAboveSelection");
        assert_eq!(frozen(&app), Some((4, 1)));
        run_search_command(&mut app, "ui.freezeColumnsBeforeSelection");
        assert_eq!(frozen(&app), Some((4, 3)));
        app.run("selection.set", json!({"range": "A1"})).unwrap();
        run_search_command(&mut app, "ui.freezeRowsAboveSelection");
        assert_eq!(frozen(&app), Some((0, 3)));
        run_search_command(&mut app, "ui.freezeColumnsBeforeSelection");
        assert_eq!(frozen(&app), None);
    }
}
