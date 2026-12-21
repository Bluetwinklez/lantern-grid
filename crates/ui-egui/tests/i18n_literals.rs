//! Guard the crate's production source against raw English string literals in UI widget calls.
use std::path::{Path, PathBuf};

const METHOD_CALLS: &[&str] = &[
    "label",
    "button",
    "small_button",
    "checkbox",
    "selectable_label",
    "radio",
    "radio_value",
    "selected_text",
    "strong",
    "heading",
    "hint_text",
    "on_hover_text",
    "on_disabled_hover_text",
];

const TYPE_CONSTRUCTORS: &[(&str, &str)] = &[
    ("Button", "new"),
    ("Button", "selectable"),
    ("Checkbox", "new"),
    ("Label", "new"),
    ("RichText", "new"),
    ("WidgetInfo", "labeled"),
    ("WidgetInfo", "selected"),
];

#[derive(Debug, PartialEq)]
enum Tok {
    Ident(String),
    Punct(char),
    Str { text: String, line: usize },
}

fn has_ascii_letter(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_alphabetic())
}

fn has_ascii_letter_outside_braces(s: &str) -> bool {
    let mut depth = 0_usize;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '{' => depth += 1,
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 && c.is_ascii_alphabetic() => return true,
            _ => {}
        }
    }
    false
}

#[allow(clippy::cognitive_complexity)]
fn tokenize_production(source: &str) -> Vec<Tok> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    let mut line = 1_usize;
    let mut test_module = false;
    let mut test_depth = 0_usize;

    while at < chars.len() {
        if chars.get(at..at + 12) == Some(&['#', '[', 'c', 'f', 'g', '(', 't', 'e', 's', 't', ')', ']']) {
            at += 12;
            test_module = true;
            continue;
        }
        if chars.get(at..at + 2) == Some(&['/', '/']) {
            while at < chars.len() && chars[at] != '\n' {
                at += 1;
            }
            continue;
        }
        if chars.get(at..at + 2) == Some(&['/', '*']) {
            at += 2;
            let mut depth = 1_usize;
            while at < chars.len() && depth > 0 {
                if chars.get(at..at + 2) == Some(&['/', '*']) {
                    depth += 1;
                    at += 2;
                } else if chars.get(at..at + 2) == Some(&['*', '/']) {
                    depth -= 1;
                    at += 2;
                } else {
                    if chars[at] == '\n' {
                        line += 1;
                    }
                    at += 1;
                }
            }
            continue;
        }
        if chars[at] == 'r' && matches!(chars.get(at + 1), Some('"' | '#')) {
            let start = at;
            let mut probe = at + 1;
            while chars.get(probe) == Some(&'#') {
                probe += 1;
            }
            if chars.get(probe) == Some(&'"') {
                let hashes = probe - start - 1;
                let str_line = line;
                at = probe + 1;
                let begin = at;
                while at < chars.len() {
                    if chars[at] == '"' && (1..=hashes).all(|n| chars.get(at + n) == Some(&'#')) {
                        break;
                    }
                    if chars[at] == '\n' {
                        line += 1;
                    }
                    at += 1;
                }
                if !test_module {
                    out.push(Tok::Str { text: chars[begin..at].iter().collect(), line: str_line });
                }
                at += 1 + hashes;
                continue;
            }
        }
        if chars[at] == '"' {
            let str_line = line;
            at += 1;
            let mut text = String::new();
            while at < chars.len() {
                let c = chars[at];
                at += 1;
                if c == '\n' {
                    line += 1;
                }
                if c == '"' {
                    break;
                }
                if c == '\\' && at < chars.len() {
                    if chars[at] == '\n' {
                        line += 1;
                    }
                    match chars[at] {
                        'n' => text.push('\n'),
                        'r' => text.push('\r'),
                        't' => text.push('\t'),
                        '0' => text.push('\0'),
                        '\n' => {}
                        escaped => text.push(escaped),
                    }
                    at += 1;
                } else {
                    text.push(c);
                }
            }
            if !test_module {
                out.push(Tok::Str { text, line: str_line });
            }
            continue;
        }
        if chars[at] == '\'' && chars.get(at + 1) == Some(&'\\') {
            at += 3;
            while at < chars.len() && chars[at] != '\'' && chars[at] != '\n' {
                at += 1;
            }
            if chars.get(at) == Some(&'\n') {
                line += 1;
            }
            at += 1;
            continue;
        }
        if chars[at] == '\'' && chars.get(at + 2) == Some(&'\'') {
            at += 3;
            continue;
        }

        let c = chars[at];
        if c == '\n' {
            line += 1;
            at += 1;
            continue;
        }
        if test_module {
            match c {
                '{' => test_depth += 1,
                '}' => {
                    test_depth = test_depth.saturating_sub(1);
                    if test_depth == 0 {
                        test_module = false;
                    }
                }
                ';' if test_depth == 0 => test_module = false,
                _ => {}
            }
            at += 1;
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let begin = at;
            while at < chars.len() && (chars[at].is_ascii_alphanumeric() || chars[at] == '_') {
                at += 1;
            }
            out.push(Tok::Ident(chars[begin..at].iter().collect()));
            continue;
        }
        if !c.is_whitespace() {
            out.push(Tok::Punct(c));
        }
        at += 1;
    }
    out
}

fn find_raw_literals_in_source(source: &str) -> Vec<(usize, String, String)> {
    let tokens = tokenize_production(source);
    let mut violations = Vec::new();
    let mut i = 0;

    while i < tokens.len() {
        let call_start = match tokens.get(i..i + 3) {
            Some([Tok::Punct('.'), Tok::Ident(m), Tok::Punct('(')]) if METHOD_CALLS.contains(&m.as_str()) => Some((m.clone(), i + 3)),
            _ => match tokens.get(i..i + 5) {
                Some([Tok::Ident(ty), Tok::Punct(':'), Tok::Punct(':'), Tok::Ident(m), Tok::Punct('(')])
                    if TYPE_CONSTRUCTORS.contains(&(ty.as_str(), m.as_str())) =>
                {
                    Some((format!("{ty}::{m}"), i + 5))
                }
                _ => None,
            },
        };

        if let Some((call_name, mut j)) = call_start {
            let label_arg = match call_name.as_str() {
                "checkbox" | "selectable_label" | "radio" | "Button::selectable" | "Checkbox::new" => 1,
                "radio_value" | "WidgetInfo::labeled" => 2,
                "WidgetInfo::selected" => 3,
                _ => 0,
            };
            let mut arg = 0;
            let mut depth = 1_usize;
            let mut brackets = 0_usize;
            while j < tokens.len() && depth > 0 {
                match &tokens[j] {
                    Tok::Punct('(') => depth += 1,
                    Tok::Punct(')') => depth -= 1,
                    Tok::Punct('[' | '{') => brackets += 1,
                    Tok::Punct(']' | '}') => brackets = brackets.saturating_sub(1),
                    // The values of radio buttons can be literal protocol identifiers.
                    Tok::Punct(',') if depth == 1 && brackets == 0 => arg += 1,
                    Tok::Str { text, line } if depth == 1 && arg == label_arg && has_ascii_letter(text) => {
                        violations.push((*line, call_name.clone(), text.clone()));
                    }
                    Tok::Ident(id) if depth == 1 && arg == label_arg && id == "format" => {
                        if let Some(Tok::Punct('!')) = tokens.get(j + 1)
                            && let Some(Tok::Punct('(')) = tokens.get(j + 2)
                            && let Some(Tok::Str { text, line }) = tokens.get(j + 3)
                            && (has_ascii_letter_outside_braces(text) || (text.trim() == "{}" && text.starts_with(' ') && text.ends_with(' ')))
                        {
                            violations.push((*line, format!("{call_name}(format!)"), text.clone()));
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
        }
        i += 1;
    }
    violations
}

fn check_file(path: &Path, files: &mut usize, failures: &mut Vec<String>) {
    *files += 1;
    let source = std::fs::read_to_string(path).expect("UTF-8 Rust source");
    for (line, call, text) in find_raw_literals_in_source(&source) {
        failures.push(format!("{}:{}: {call}({text:?})", path.display(), line));
    }
}

fn check_dir(dir: &Path, files: &mut usize, failures: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("UI source directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            check_dir(&path, files, failures);
        } else if path.extension().is_some_and(|ext| ext == "rs") && !is_external_test_module(&path) {
            check_file(&path, files, failures);
        }
    }
}

// The inline lexer ignores cfg(test) items. Out-of-line test modules need the
// same treatment, which is determined by the module declaration in their parent.
fn is_external_test_module(path: &Path) -> bool {
    if path.file_name().and_then(|name| name.to_str()) != Some("tests.rs") {
        return false;
    }
    let Some(parent) = path.parent() else { return false };
    let Ok(source) = std::fs::read_to_string(parent.with_extension("rs")) else { return false };
    source.lines().zip(source.lines().skip(1)).any(|(attr, declaration)| {
        matches!(attr.trim(), "#[cfg(test)]" | "#[cfg(all(test, not(target_arch = \"wasm32\")))]")
            && declaration.trim() == "mod tests;"
    })
}

#[test]
fn crate_routes_widget_literals_through_tr() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    assert!(src.join("lib.rs").is_file(), "missing crate source directory: {}", src.display());
    let mut files = 0;
    let mut failures = Vec::new();
    check_dir(&src, &mut files, &mut failures);
    assert!(failures.is_empty(), "Raw or padded UI literals in {}:\n{}", src.display(), failures.join("\n"));
}

#[test]
fn dialogs_route_widget_literals_through_tr() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/dialogs");
    assert!(dir.exists(), "missing dialogs directory: {}", dir.display());
    let mut files = 0;
    let mut failures = Vec::new();
    check_dir(&dir, &mut files, &mut failures);
    assert!(files >= 10, "only {files} dialog files scanned");
    assert!(failures.is_empty(), "Raw UI literals bypassing tr in src/dialogs/:\n{}", failures.join("\n"));
}

#[test]
fn macro_and_control_ui_route_widget_literals_through_tr() {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let targets = ["src/macro_editor.rs", "src/macro_ui.rs", "src/control_ui.rs"];
    let mut files = 0;
    let mut failures = Vec::new();
    for rel in targets {
        let path = base.join(rel);
        assert!(path.exists(), "missing source file: {}", path.display());
        check_file(&path, &mut files, &mut failures);
    }
    assert_eq!(files, targets.len());
    assert!(failures.is_empty(), "Raw UI literals bypassing tr:\n{}", failures.join("\n"));
}

#[test]
fn lint_rejects_raw_literals_and_allows_translated_or_symbolic() {
    let bad = r#"
        fn ui_bad(ui: &mut egui::Ui, b: &mut bool) {
            ui.label("Match case");
            ui.button("  OK  ");
            ui.button(format!(" {} ", lang.tr("OK")));
            ui.checkbox(b, "Within workbook");
            ui.radio_value(&mut mode, "fixed".to_string(), "Always this range:");
            ui.label(format!("Version {}", 1));
            ui.add(egui::Button::new("Delete"));
            ui.label(egui::RichText::new("No names defined").italics());
            ui.button("▾").on_hover_text("Open the macro in the step editor");
            ui.button("▾").on_disabled_hover_text(format!("Run until step {step}"));
            egui::ComboBox::from_id_salt("kind").selected_text("Absolute");
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Step {step}: {text}")));
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, breakpoint, "Breakpoint"));
        }
    "#;
    let hits = find_raw_literals_in_source(bad);
    assert_eq!(hits.len(), 13, "expected 13 violations, got {hits:?}");

    let good = r#"
        fn ui_good(ui: &mut egui::Ui, b: &mut bool, lang: Language) {
            ui.label(lang.tr("Match case"));
            ui.button(lang.tr("OK"));
            ui.checkbox(b, lang.tr("Within workbook"));
            ui.radio_value(&mut mode, "fixed".to_string(), lang.tr("Always this range:"));
            ui.label(lang.tr_fill("Version {v}", &[("v", "1")]));
            ui.label("%");
            ui.small_button("▲");
            ui.add(egui::Button::new(lang.tr("Cancel")).min_size(egui::vec2(64.0, 0.0)));
            ui.label(format!("{}. {kind}  {} {ranges}", 1, lang.tr("applies to")));
            response.on_hover_text(format!("{text}\n{id}"));
            ui.label(format!("{} ", separator));
            ui.button("▾").on_hover_text(lang.tr("Open the macro in the step editor"));
            ui.button("▾").on_disabled_hover_text(lang.tr_fill("Run until step {step}", &[("step", step)]));
            egui::ComboBox::from_id_salt("kind").selected_text(lang.tr("Absolute"));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, lang.tr_fill("Step {step}: {text}", values)));
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, breakpoint, lang.tr("Breakpoint")));
        }
        #[cfg(test)]
        mod tests {
            fn helper(ui: &mut egui::Ui) {
                ui.label("Test-only raw literal");
            }
        }
    "#;
    let hits = find_raw_literals_in_source(good);
    assert!(hits.is_empty(), "expected no violations, got {hits:?}");
}
