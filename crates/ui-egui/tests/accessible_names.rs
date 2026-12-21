//! Accessibility checks for ribbon, status-bar, and widget buttons.

mod common;

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use lantern_grid_engine::Session;
use lantern_grid_ui_egui::icons::Icon;
use lantern_grid_ui_egui::widgets::{glyph_button, icon_button, toggle_button};

#[test]
fn every_button_in_the_main_window_has_a_non_empty_name() {
    let mut session = Session::new();
    session.new_workbook();
    let h = common::os_harness(session, egui::os::OperatingSystem::Windows);

    let buttons: Vec<_> = h.query_all_by_role(Role::Button).collect();
    assert!(!buttons.is_empty(), "expected buttons in the main window");
    for button in &buttons {
        let name = button.accesskit_node().label().unwrap_or_default();
        assert!(!name.trim().is_empty(), "button has an empty accessible name: {:?}", button.accesskit_node().role());
    }

    for expected in ["Bold", "Italic", "Zoom In", "Zoom Out", "Page Break Preview", "Page Layout", "Normal"] {
        assert!(h.query_by_label(expected).is_some(), "expected accessible button named {expected:?}");
    }

    for checkbox in h.query_all_by_role(Role::CheckBox) {
        let name = checkbox.accesskit_node().label().unwrap_or_default();
        assert!(!name.trim().is_empty(), "checkbox has an empty accessible name");
    }
}

#[test]
fn widget_buttons_expose_descriptive_accessible_names() {
    let mut h = common::builder::<()>().build_ui(|ui| {
        let _ = icon_button(ui, Icon::Plus, egui::Color32::WHITE, "Zoom In", egui::vec2(18.0, 18.0));
        let _ = toggle_button(ui, Icon::Bold, true, "Bold");
        let _ = glyph_button(ui, '✓', "Insert check mark");
        let _ = glyph_button(ui, '\u{221E}', "Infinity");
    });
    h.run_steps(2);

    let names: Vec<String> = h.query_all_by_role(Role::Button).map(|n| n.accesskit_node().label().unwrap_or_default()).collect();
    assert_eq!(names.len(), 4, "expected 4 buttons, got {names:?}");
    for name in &names {
        assert!(!name.trim().is_empty(), "empty button name in {names:?}");
        assert!(!name.starts_with("U+"), "glyph_button leaked codepoint name {name:?}");
    }
    for expected in ["Zoom In", "Bold", "Insert check mark", "Infinity"] {
        assert!(names.iter().any(|n| n == expected), "missing {expected:?} in {names:?}");
    }
}
