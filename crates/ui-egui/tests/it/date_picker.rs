use egui::{Event, Key, Modifiers};
use egui_kittest::kittest::Queryable;
use lantern_grid_engine::core::{CellRef, Value};
use serde_json::json;

use crate::support::{blank_harness, wait_for_file_work};

#[test]
fn calendar_keyboard_commit_and_cancel_use_the_selected_cell() {
    let mut h = blank_harness(6);
    let app = h.state_mut();
    app.run("cell.set", json!({"cell": "A1", "dateSerial": 45_000})).unwrap();
    app.run("selection.set", json!({"cell": "A1"})).unwrap();
    wait_for_file_work(&mut h);
    h.run_steps(4);

    for (key, modifiers) in [(Key::ArrowDown, Modifiers::ALT), (Key::ArrowRight, Modifiers::NONE), (Key::Enter, Modifiers::NONE)] {
        h.input_mut().events.push(Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers });
        h.input_mut().events.push(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers });
        h.run_steps(4);
        if modifiers.alt {
            assert!(h.query_by_label("Today").is_some(), "Alt+Down opens the calendar");
        }
    }
    let cell = CellRef::new(0, 0);
    let value = |app: &lantern_grid_ui_egui::SheetApp| app.session.active().unwrap().wb.active().unwrap().value(cell);
    assert_eq!(value(h.state()), Value::Number(45_001.0));

    assert_eq!(h.state_mut().run("cell.datePicker", json!({})).unwrap()["opened"], true);
    h.run_steps(4);
    for key in [Key::ArrowLeft, Key::Escape] {
        h.input_mut().events.push(Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.input_mut().events.push(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(4);
    }
    assert!(h.query_by_label("Today").is_none());
    assert_eq!(value(h.state()), Value::Number(45_001.0));
}
