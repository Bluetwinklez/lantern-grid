// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use super::geo::Geo;
use super::{
    BorderLine, BorderStyle, CellRef, CfCache, CfLook, Color, Color32, FontId, HAlign, MAX_COLS, Painter, PatternType, Pos2, RangeRef, Rect, Sheet,
    Stroke, Style, Underline, VAlign, Value, Workbook, pos2, theme, vec2,
};

/// Resolved look of a cell for painting.
pub(super) struct Look {
    pub(super) style: Style,
    pub(super) fill: Option<Color32>,
}

pub(super) fn col32(c: Color, wb: &Workbook, default: Color32) -> Color32 {
    c.resolve(&wb.theme).map(theme::color32).unwrap_or(default)
}

pub(super) fn numfmt_color(c: lantern_grid_engine::numfmt::FormatColor) -> Color32 {
    c.rgb().map(|[r, g, b]| Color32::from_rgb(r, g, b)).unwrap_or(Color32::BLACK)
}

/// Last column of a Center Across Selection run starting at `start`: it extends over following columns (up to `limit`) while `continues` holds.
pub(super) fn center_across_end(start: u32, limit: u32, continues: impl Fn(u32) -> bool) -> u32 {
    let mut end = start;
    while end < limit && end + 1 < MAX_COLS && continues(end + 1) {
        end += 1;
    }
    end
}

pub(super) fn look(wb: &Workbook, si: usize, sh: &Sheet, c: CellRef, cf: &mut CfCache) -> (Look, Option<CfLook>) {
    let mut style = wb.styles.get(sh.style_id(c)).clone();
    if let Some(t) = sh.table_at(c) {
        style = lantern_grid_engine::tables::table_cell_shown_style(wb, si, t, cf.table_edges(sh, t), c);
    }
    let cfl = cf.look(wb, si, c);
    if let Some(l) = &cfl
        && let Some(st) = &l.style
    {
        if st.fill.pattern != PatternType::None {
            style.fill = st.fill;
        }
        if st.font.color != Color::Auto {
            style.font.color = st.font.color;
        }
        if st.font.bold {
            style.font.bold = true;
        }
        if st.font.italic {
            style.font.italic = true;
        }
        if st.font.underline != Underline::None {
            style.font.underline = st.font.underline;
        }
        if st.font.strike {
            style.font.strike = true;
        }
        // In a differential style General means "not set" (#1163).
        if st.num_fmt.as_str() != "General" {
            style.num_fmt = st.num_fmt.clone();
        }
        if st.align.reading_order.is_some() {
            style.align.reading_order = st.align.reading_order;
        }
        for (dst, src) in [
            (&mut style.borders.left, st.borders.left),
            (&mut style.borders.right, st.borders.right),
            (&mut style.borders.top, st.borders.top),
            (&mut style.borders.bottom, st.borders.bottom),
        ] {
            if !src.is_none() {
                *dst = src;
            }
        }
    }
    let mut fill = match style.fill.pattern {
        PatternType::None => None,
        PatternType::Solid => style.fill.fg.resolve(&wb.theme).map(theme::color32),
        _ => {
            // Patterns: approximate with a blend of foreground and background.
            let fg = style.fill.fg.resolve(&wb.theme).unwrap_or([0, 0, 0]);
            let bg = style.fill.bg.resolve(&wb.theme).unwrap_or([255, 255, 255]);
            Some(Color32::from_rgb(
                ((fg[0] as u16 + bg[0] as u16 * 3) / 4) as u8,
                ((fg[1] as u16 + bg[1] as u16 * 3) / 4) as u8,
                ((fg[2] as u16 + bg[2] as u16 * 3) / 4) as u8,
            ))
        }
    };
    if let Some(l) = &cfl
        && let Some(rgb) = l.scale_fill
    {
        fill = Some(theme::color32(rgb));
    }
    (Look { style, fill }, cfl)
}

/// Text for a value with General narrowing to the available width.
pub(super) fn display_text(
    wb: &Workbook,
    sh: &Sheet,
    c: CellRef,
    v: &Value,
    st: &Style,
    width_px: f32,
    char_w: f32,
) -> (String, Option<Color32>, bool, Option<(char, usize)>) {
    if sh.show_formulas
        && let Some(f) = sh.cell(c).and_then(|x| x.formula.as_ref())
    {
        return (format!("={}", f.text), None, false, None);
    }
    if !sh.show_zeros && v.as_f64() == Some(0.0) {
        return (String::new(), None, false, None);
    }
    let code = st.num_fmt.as_str();
    // A checkbox cell draws TRUE/FALSE (and empty) as a box; other values show as General.
    if code == "checkbox" && matches!(v, Value::Bool(_) | Value::Empty) {
        return (String::new(), None, false, None);
    }
    if code == "General"
        && let Value::Number(n) = v
    {
        let max_chars = ((width_px - 4.0) / char_w).floor().max(1.0) as usize;
        return match lantern_grid_engine::numfmt::format_general_fit(*n, max_chars.min(11)) {
            Some(t) => (t, None, true, None),
            None => ("#".repeat(max_chars.max(1)), None, true, None),
        };
    }
    let f = lantern_grid_engine::display::format(v, code, wb);
    (f.text, f.color.map(numfmt_color), f.numeric, f.fill)
}

pub(crate) fn wrapped_cell_text_y(valign: VAlign, rect: Rect, gh: f32, z: f32) -> f32 {
    let y_top = rect.top() + 1.5 * z;
    // Not clamped to `y_top`: text taller than the row overflows upward (Bottom) or both ways
    // (Center), and the cell's clip rect trims it, so Middle and Bottom stay distinct from Top.
    let y_bottom = rect.bottom() - gh - 0.5 * z;
    match valign {
        VAlign::Top => y_top,
        VAlign::Center | VAlign::Justify | VAlign::Distributed => (y_top + y_bottom) / 2.0,
        VAlign::Bottom => y_bottom,
    }
}

/// Bounds of the primary font's line boxes, excluding extra row height added only for fallbacks.
/// Centered fallbacks do not identify that baseline; empty or centered-only rows use their layout bounds.
pub(crate) fn galley_baseline_bounds(galley: &egui::Galley) -> (f32, f32) {
    let row_bounds = |row: &egui::epaint::text::PlacedRow| {
        row.glyphs
            .iter()
            .find(|glyph| {
                glyph.font_face_align == egui::epaint::text::FallbackAlign::Baseline
                    || (glyph.font_face_ascent == glyph.font_ascent && glyph.font_face_height == glyph.font_height)
            })
            .map_or((row.rect().top(), row.rect().bottom()), |glyph| {
                let top = row.pos.y + glyph.pos.y - glyph.font_ascent;
                (top, top + glyph.font_height)
            })
    };
    let first = galley.rows.first().map(|row| row_bounds(row).0);
    let last = galley.rows.last().map(|row| row_bounds(row).1);
    first.zip(last).unwrap_or((0.0, galley.size().y))
}

pub(crate) fn cell_text_y(valign: VAlign, rect: Rect, gh: f32, z: f32) -> f32 {
    let y_top = wrapped_cell_text_y(VAlign::Top, rect, gh, z);
    wrapped_cell_text_y(valign, rect, gh, z).max(y_top)
}

/// Where to put a `TextShape` holding a galley of `size` turned by `angle` (egui radians, so
/// negative for upward text) for it to sit in `rect` per the cell's alignment. egui turns the
/// galley about `pos`, its top-left corner, so the turned box is placed first and `pos` follows.
/// General keeps the text at the left. Bottom (the default) puts upward text at the bottom, but
/// downward text at the top, where it starts reading.
pub(crate) fn rotated_text_pos(rect: Rect, size: egui::Vec2, angle: f32, h: HAlign, v: VAlign, pad: f32, indent: f32) -> Pos2 {
    let rot = egui::emath::Rot2::from_angle(angle);
    let turned = Rect::from_points(&[vec2(0.0, 0.0), vec2(size.x, 0.0), vec2(0.0, size.y), size].map(|c| (rot * c).to_pos2()));
    let x = match h {
        HAlign::Center | HAlign::CenterAcross | HAlign::Distributed => rect.center().x - turned.width() / 2.0,
        HAlign::Right => rect.right() - pad - indent - turned.width(),
        _ => rect.left() + pad + indent,
    };
    let y = match v {
        VAlign::Center | VAlign::Justify | VAlign::Distributed => rect.center().y - turned.height() / 2.0,
        VAlign::Bottom if angle < 0.0 => rect.bottom() - pad - turned.height(),
        _ => rect.top() + pad,
    };
    pos2(x, y) - turned.min.to_vec2()
}

/// A merged range, where it is drawn, and the visible rows and columns.
#[derive(Clone, Copy)]
pub(super) struct MergedArea {
    pub(super) m: RangeRef,
    pub(super) rect: Rect,
    pub(super) rows: (u32, u32),
    pub(super) cols: (u32, u32),
}

/// The outline segments of merged area `m` drawn at `rect`: the top and left edges come from the
/// first row's and first column's cells, the bottom and right edges from the last row's and last
/// column's cells, one segment per visible cell (limited to the visible `rows` × `cols`).
pub(super) fn merged_edges(wb: &Workbook, si: usize, sh: &Sheet, geo: &Geo, area: MergedArea, cf: &mut CfCache) -> Vec<(BorderLine, [Pos2; 2])> {
    let MergedArea { m, rect, rows, cols } = area;
    let mut out = Vec::new();
    let (cs, ce) = (m.start.col.max(cols.0), m.end.col.min(cols.1));
    for col in cs..=ce {
        if sh.col_width(col) == 0.0 {
            continue;
        }
        let (x0, x1) = (geo.x(sh, col), geo.x_end(sh, col));
        let top = look(wb, si, sh, CellRef::new(m.start.row, col), cf).0.style.borders.top;
        let bottom = look(wb, si, sh, CellRef::new(m.end.row, col), cf).0.style.borders.bottom;
        out.push((top, [pos2(x0, rect.top()), pos2(x1, rect.top())]));
        out.push((bottom, [pos2(x0, rect.bottom()), pos2(x1, rect.bottom())]));
    }
    let (rs, re) = (m.start.row.max(rows.0), m.end.row.min(rows.1));
    for row in rs..=re {
        if sh.row_height(row) == 0.0 {
            continue;
        }
        let (y0, y1) = (geo.y(sh, row), geo.y_end(sh, row));
        let left = look(wb, si, sh, CellRef::new(row, m.start.col), cf).0.style.borders.left;
        let right = look(wb, si, sh, CellRef::new(row, m.end.col), cf).0.style.borders.right;
        out.push((left, [pos2(rect.left(), y0), pos2(rect.left(), y1)]));
        out.push((right, [pos2(rect.right(), y0), pos2(rect.right(), y1)]));
    }
    out
}

/// One cell's text as a layout job, wrapped at `wrap` (`f32::INFINITY`: one line). `slant` draws it
/// oblique, for an italic cell whose font has no italic face (see [`crate::fonts::is_slanted`]).
pub(super) fn cell_job(text: String, font: FontId, color: Color32, wrap: f32, slant: bool) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple(text, font, color, wrap);
    for section in &mut job.sections {
        section.format.italics = slant;
    }
    job
}

/// Paints one cell's text; `bold_dx` > 0 paints it again that far right, to thicken a bold cell
/// whose font has no bold face (see [`crate::fonts::is_emboldened`]).
pub(super) fn paint_cell_galley(p: &Painter, pos: Pos2, galley: std::sync::Arc<egui::Galley>, color: Color32, bold_dx: f32) {
    if bold_dx > 0.0 {
        p.galley(pos + egui::vec2(bold_dx, 0.0), galley.clone(), color);
    }
    p.galley(pos, galley, color);
}

/// The smaller font that makes `text` fit in `room` points of width (Shrink to fit), or `None`
/// when it already fits at its own size.
pub(super) fn shrink_font(p: &Painter, text: &str, font: &FontId, room: f32) -> Option<FontId> {
    let natural = p.layout_no_wrap(text.to_string(), font.clone(), Color32::PLACEHOLDER).size().x;
    let room = room.max(1.0);
    if natural.is_nan() || natural <= room {
        return None;
    }
    // Glyph advances don't scale exactly linearly (rounding), so leave a little slack.
    let size = (font.size * room / natural * 0.97).max(1.0);
    Some(FontId::new(size, font.family.clone()))
}

pub(crate) fn paint_border(p: &Painter, pts: [Pos2; 2], style: BorderStyle, col: Color32) {
    let w = style.width();
    let (a, b) = (pts[0], pts[1]);
    match style {
        BorderStyle::Double => {
            let horiz = (a.y - b.y).abs() < 0.5;
            let off = if horiz { vec2(0.0, 1.5) } else { vec2(1.5, 0.0) };
            p.line_segment([a - off, b - off], Stroke::new(1.0, col));
            p.line_segment([a + off, b + off], Stroke::new(1.0, col));
        }
        BorderStyle::Dashed
        | BorderStyle::MediumDashed
        | BorderStyle::DashDot
        | BorderStyle::MediumDashDot
        | BorderStyle::DashDotDot
        | BorderStyle::MediumDashDotDot
        | BorderStyle::SlantDashDot => {
            p.extend(egui::Shape::dashed_line(&[a, b], Stroke::new(w, col), 4.0, 2.0));
        }
        BorderStyle::Dotted | BorderStyle::Hair => {
            p.extend(egui::Shape::dotted_line(&[a, b], col, 2.0, w * 0.5));
        }
        _ => {
            p.line_segment([a, b], Stroke::new(w, col));
        }
    }
}

/// The shape of one conditional-format icon. Icons of one set differ by shape as well as by colour,
/// so a reader who can't tell red from green still sees the level (audit U18).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum CfIconShape {
    /// An arrow pointing `degrees` counter-clockwise from the right: 90 up, 0 sideways, -90 down.
    Arrow(i32),
    /// A ring filled to this fraction from the bottom (ratings, quarters).
    Level(f32),
    Circle,
    Square,
    Triangle,
    Diamond,
    Cross,
}

/// The shape for icon `idx` (0 = the lowest values) of `set`, which has `n` icons.
pub(super) fn cf_icon_shape(set: &str, idx: usize, n: usize) -> CfIconShape {
    let n = n.max(1);
    let idx = idx.min(n - 1);
    let lower = set.to_ascii_lowercase();
    if lower.contains("arrow") {
        // Down for the lowest, up for the highest, the levels between tilted evenly (3: sideways).
        let step = 180 / (n as i32 - 1).max(1);
        CfIconShape::Arrow(-90 + step * idx as i32)
    } else if lower.contains("rating") || lower.contains("quarter") {
        CfIconShape::Level(idx as f32 / (n - 1).max(1) as f32)
    } else {
        // Lowest to highest; the best level is always a circle, the worst a diamond or a cross.
        let shapes: &[CfIconShape] = match n {
            0..=3 => &[CfIconShape::Diamond, CfIconShape::Triangle, CfIconShape::Circle],
            4 => &[CfIconShape::Diamond, CfIconShape::Triangle, CfIconShape::Square, CfIconShape::Circle],
            _ => &[CfIconShape::Cross, CfIconShape::Diamond, CfIconShape::Triangle, CfIconShape::Square, CfIconShape::Circle],
        };
        let at = idx + shapes.len().saturating_sub(n);
        shapes.get(at).or(shapes.last()).copied().unwrap_or(CfIconShape::Circle)
    }
}

/// The three corners of an arrow head centred on `c`, `s` from tip to centre, pointing `degrees`
/// counter-clockwise from the right, in clockwise order on screen.
pub(super) fn cf_arrow_points(c: Pos2, s: f32, degrees: i32) -> [Pos2; 3] {
    let a = (degrees as f32).to_radians();
    // Screen y grows downwards.
    let d = vec2(a.cos(), -a.sin());
    let perp = vec2(-d.y, d.x);
    let base = c - d * (0.1 * s);
    [c + d * s, base + perp * s, base - perp * s]
}

pub(super) fn paint_cf_icon(p: &Painter, r: Rect, set: &str, idx: usize) {
    let n = lantern_grid_engine::cf::icon_count(set);
    let palette3 = [Color32::from_rgb(0xD1, 0x3B, 0x2F), Color32::from_rgb(0xF2, 0xB8, 0x2E), Color32::from_rgb(0x2E, 0x9E, 0x4F)];
    let col = if n <= 3 {
        palette3.get(idx).copied().unwrap_or(Color32::GRAY)
    } else {
        let t = idx as f32 / (n - 1).max(1) as f32;
        Color32::from_rgb(
            (0xD1 as f32 * (1.0 - t) + 0x2E as f32 * t) as u8,
            (0x3B as f32 * (1.0 - t) + 0x9E as f32 * t) as u8,
            (0x2F as f32 * (1.0 - t) + 0x4F as f32 * t) as u8,
        )
    };
    let c = r.center();
    let s = r.width() / 2.0 - 0.5;
    match cf_icon_shape(set, idx, n) {
        CfIconShape::Arrow(degrees) => {
            let pts = cf_arrow_points(c, r.width() / 2.0, degrees);
            p.add(egui::Shape::convex_polygon(pts.to_vec(), col, Stroke::NONE));
        }
        CfIconShape::Level(frac) => {
            p.circle_stroke(c, s, Stroke::new(1.0, Color32::GRAY));
            p.rect_filled(
                Rect::from_min_size(pos2(r.left() + 2.0, r.bottom() - 2.0 - (r.height() - 4.0) * frac), vec2(r.width() - 4.0, (r.height() - 4.0) * frac)),
                1.0,
                Color32::from_rgb(0x2B, 0x7C, 0xD3),
            );
        }
        CfIconShape::Circle => {
            p.circle_filled(c, s, col);
        }
        CfIconShape::Square => {
            p.rect_filled(Rect::from_center_size(c, vec2(s * 1.6, s * 1.6)), 1.0, col);
        }
        CfIconShape::Triangle => {
            let pts = vec![pos2(c.x, c.y - s), pos2(c.x + s, c.y + 0.8 * s), pos2(c.x - s, c.y + 0.8 * s)];
            p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
        }
        CfIconShape::Diamond => {
            let pts = vec![pos2(c.x, c.y - s), pos2(c.x + s, c.y), pos2(c.x, c.y + s), pos2(c.x - s, c.y)];
            p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
        }
        CfIconShape::Cross => {
            let k = s * 0.75;
            let stroke = Stroke::new((s * 0.5).max(1.5), col);
            p.line_segment([pos2(c.x - k, c.y - k), pos2(c.x + k, c.y + k)], stroke);
            p.line_segment([pos2(c.x - k, c.y + k), pos2(c.x + k, c.y - k)], stroke);
        }
    }
}

/// Black or white, whichever reads on `fill` (the threshold chart labels use).
pub(super) fn ink_on(fill: Color32) -> Color32 {
    let l = 0.299 * fill.r() as f32 + 0.587 * fill.g() as f32 + 0.114 * fill.b() as f32;
    if l < 150.0 { Color32::WHITE } else { Color32::BLACK }
}

/// The horizontal alignment to paint with. Cells are painted left to right and a right-to-left
/// sheet is mirrored afterwards, so an explicit Left or Right is swapped first to end up on the
/// side the user chose: Align Right stays on the right in either sheet direction, as in Excel.
/// General alignment is resolved from the value before this and follows the sheet direction.
pub(super) fn painted_halign(h: HAlign, rtl: bool) -> HAlign {
    match h {
        HAlign::Left if rtl => HAlign::Right,
        HAlign::Right if rtl => HAlign::Left,
        h => h,
    }
}

#[cfg(test)]
mod icon_shape_tests {
    use super::{CfIconShape, cf_arrow_points, cf_icon_shape};
    use egui::pos2;

    /// Snapshot of the shapes each kind of icon set paints, lowest level first: no two levels of a
    /// set share a shape, so the set reads without colour.
    #[test]
    fn icon_sets_differ_by_shape_not_only_colour() {
        let shapes = |set: &str, n: usize| (0..n).map(|i| cf_icon_shape(set, i, n)).collect::<Vec<_>>();
        use CfIconShape::{Arrow, Circle, Cross, Diamond, Square, Triangle};
        assert_eq!(shapes("3TrafficLights1", 3), [Diamond, Triangle, Circle]);
        assert_eq!(shapes("3Symbols", 3), [Diamond, Triangle, Circle]);
        assert_eq!(shapes("4TrafficLights", 4), [Diamond, Triangle, Square, Circle]);
        assert_eq!(shapes("5Boxes", 5), [Cross, Diamond, Triangle, Square, Circle]);
        assert_eq!(shapes("3Arrows", 3), [Arrow(-90), Arrow(0), Arrow(90)]);
        assert_eq!(shapes("5ArrowsGray", 5), [Arrow(-90), Arrow(-45), Arrow(0), Arrow(45), Arrow(90)]);
        assert_eq!(shapes("4Rating", 4).len(), 4);
        for (set, n) in [("3TrafficLights1", 3), ("3Signs", 3), ("4RedToBlack", 4), ("5Boxes", 5), ("3Arrows", 3), ("4Arrows", 4), ("5Arrows", 5), ("5Quarters", 5), ("4Rating", 4)] {
            let all = shapes(set, n);
            for (i, a) in all.iter().enumerate() {
                for b in &all[i + 1..] {
                    assert_ne!(a, b, "{set}: two levels share {a:?}");
                }
            }
        }
        // An index past the end is the top level, never a panic.
        assert_eq!(cf_icon_shape("3Signs", 9, 3), Circle);
    }

    /// The arrow corners match the up, down and sideways arrows painted before.
    #[test]
    fn arrow_corners_point_the_right_way() {
        let c = pos2(10.0, 10.0);
        let close = |a: [egui::Pos2; 3], b: [egui::Pos2; 3]| a.iter().zip(b).all(|(p, q)| (p.x - q.x).abs() < 1e-3 && (p.y - q.y).abs() < 1e-3);
        assert!(close(cf_arrow_points(c, 4.0, 90), [pos2(10.0, 6.0), pos2(14.0, 10.4), pos2(6.0, 10.4)]));
        assert!(close(cf_arrow_points(c, 4.0, -90), [pos2(10.0, 14.0), pos2(6.0, 9.6), pos2(14.0, 9.6)]));
        assert!(close(cf_arrow_points(c, 4.0, 0), [pos2(14.0, 10.0), pos2(9.6, 14.0), pos2(9.6, 6.0)]));
    }
}
