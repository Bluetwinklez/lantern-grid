// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Pivot field buttons use the surface color for the active theme.

use egui::{Color32, RawInput, Rect, Shape, pos2, vec2};
use lantern_grid_engine::Session;
use lantern_grid_ui_egui::{SheetApp, theme};
use serde_json::json;

/// Builds a pivot report at D3 and returns the painted shapes after six frames in the caller's light or dark mode.
fn render_pivot_field_buttons(dark: bool) -> Vec<Shape> {
    let mut session = Session::new();
    session.new_workbook();
    session.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Sales"], ["East", 100], ["West", 80]]})).unwrap();
    session
        .execute("insert.pivotTable", json!({"source": "Sheet1!A1:B3", "destination": "Sheet1!D3", "rows": ["Region"], "values": ["Sales"]}))
        .unwrap();
    session.execute("selection.set", json!({"cell": "D3"})).unwrap();

    let mut app = crate::common::app(session);
    app.ui.dark = dark;
    let ctx = egui::Context::default();
    lantern_grid_ui_egui::framework::install_headless(&ctx);
    let mut output = egui::FullOutput::default();
    for _ in 0..6 {
        output = ctx.run_ui(RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))), ..Default::default() }, |ui| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        });
        output.textures_delta.clear();
    }
    output.shapes.into_iter().map(|shape| shape.shape).collect()
}

fn field_button_fill(shapes: &[Shape], label: &str) -> Color32 {
    let text = shapes
        .iter()
        .find_map(|shape| match shape {
            Shape::Text(text) if text.galley.text() == label => Some(text),
            _ => None,
        })
        .unwrap_or_else(|| panic!("pivot field button {label:?} was not painted"));
    let text_rect = text.galley.rect.translate(text.pos.to_vec2());
    shapes
        .iter()
        .filter_map(|shape| match shape {
            Shape::Rect(rect) if rect.rect.contains(text_rect.center()) => Some(rect),
            _ => None,
        })
        .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
        .unwrap_or_else(|| panic!("pivot field button {label:?} has no painted background"))
        .fill
}

#[test]
fn pivot_field_button_surfaces_follow_the_active_theme() {
    for (dark, expected) in [(false, theme::Tokens::light().ribbon), (true, theme::Tokens::dark().ribbon)] {
        let shapes = render_pivot_field_buttons(dark);
        assert_eq!(field_button_fill(&shapes, "Region ▾"), expected, "dark mode: {dark}");
    }
}

fn flatten(shape: Shape, out: &mut Vec<Shape>) {
    match shape {
        Shape::Vec(shapes) => shapes.into_iter().for_each(|s| flatten(s, out)),
        s => out.push(s),
    }
}

#[test]
fn the_field_list_scrollbar_sits_at_the_pane_edge() {
    // Regression test for #1485: with enough source fields to scroll, the field list's scrollbar
    // sat just right of the longest (short) field name instead of at the pane's right edge.
    use egui_kittest::kittest::Queryable as _;
    let names: Vec<String> = (1..=14).map(|i| format!("F{i}")).collect();
    let mut session = Session::new();
    session.new_workbook();
    session.execute("range.setValues", json!({"range": "A1", "values": [names.clone(), (1..=14).collect::<Vec<i32>>()]})).unwrap();
    session.execute("insert.pivotTable", json!({"source": "Sheet1!A1:N2", "destination": "Sheet1!A5", "rows": ["F1"], "values": ["F2"]})).unwrap();
    session.execute("selection.set", json!({"cell": "A5"})).unwrap();
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(lantern_grid_ui_egui::framework::install_headless)
        .with_size(vec2(1200.0, 800.0))
        .build_ui_state(
            |ui, app: &mut SheetApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            SheetApp::new(session, Default::default()),
        );
    h.run_steps(4);
    let field = |h: &egui_kittest::Harness<'_, SheetApp>| h.get_all_by_label("F1").map(|n| n.rect()).max_by(|a, b| a.left().total_cmp(&b.left())).expect("the field list names F1");
    let first = field(&h);
    // A floating scrollbar is drawn while the pointer is over its area.
    h.get_all_by_label("F1").max_by(|a, b| a.rect().left().total_cmp(&b.rect().left())).expect("the field list names F1").hover();
    h.run_steps(3);
    let mut shapes = Vec::new();
    h.output().shapes.iter().for_each(|c| flatten(c.shape.clone(), &mut shapes));
    let bar = shapes
        .iter()
        .filter_map(|s| match s {
            Shape::Rect(r) if r.fill.a() > 0 && r.rect.width() <= 12.0 && r.rect.height() >= 20.0 && r.rect.left() > first.left() => Some(r.rect),
            _ => None,
        })
        .max_by(|a, b| a.right().total_cmp(&b.right()))
        .expect("the field list draws a scrollbar");
    assert!(bar.right() > 1200.0 - 20.0, "the scrollbar {bar:?} sits at the pane's right edge, not beside the field names ({first:?})");
}

#[test]
fn refresh_on_edit_checkbox_keeps_the_report_in_step_with_its_source() {
    use egui_kittest::kittest::Queryable as _;
    let mut session = Session::new();
    session.new_workbook();
    session.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Sales"], ["East", 100], ["West", 80]]})).unwrap();
    session
        .execute("insert.pivotTable", json!({"source": "Sheet1!A1:B3", "destination": "Sheet1!D3", "rows": ["Region"], "values": ["Sales"]}))
        .unwrap();
    session.execute("selection.set", json!({"cell": "D3"})).unwrap();
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(lantern_grid_ui_egui::framework::install_headless)
        .with_size(vec2(1200.0, 900.0))
        .build_ui_state(
            |ui, app: &mut SheetApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            SheetApp::new(session, Default::default()),
        );
    h.run_steps(4);
    let auto = |h: &egui_kittest::Harness<'_, SheetApp>| h.state().session.active().unwrap().wb.active().unwrap().pivots[0].auto_refresh;
    assert!(!auto(&h));
    h.get_by_label("Refresh on edit").click();
    h.run_steps(4);
    assert!(auto(&h), "the checkbox turns Refresh on edit on");
    assert!(h.state().message.is_none());
    // A source edit now updates the report's grand total (E6: East, West, Grand Total).
    h.state_mut().session.execute("range.setValues", json!({"range": "B2", "values": [[150]]})).unwrap();
    h.run_steps(2);
    let total = h.state().session.active().unwrap().wb.active().unwrap().value(lantern_grid_engine::core::CellRef::parse("E6").unwrap());
    assert_eq!(total, lantern_grid_engine::core::Value::Number(230.0));
}
