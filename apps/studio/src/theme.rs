//! lazer's overlay design language, taken from its source (OverlayColourProvider with the Purple scheme, FormControl*,
//! SwitchButton, FormSliderBar, RoundedButton, SettingsSidebar, SettingsSection): flat rows with a 5 px corner, a 2.5 px
//! border that appears on hover (gray-violet) and focus (the highlight color), 250 ms color transitions, an outlined
//! switch that fills when on, slider bars with a 10 px nub, buttons filled with Color3 and lightened on hover.
use egui::{emath::easing, Align2, Color32, CornerRadius, FontFamily, FontId, Id, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};

/// OverlayColourProvider(hue 255). Values computed from its `getColor(saturation, lightness)` table.
pub mod pal {
    use egui::Color32;
    /// The one purple of filled things: buttons, the active pills, and the fill of every slider.
    pub const COLOR3: Color32 = Color32::from_rgb(0x5e, 0x45, 0xc4);
    pub const HIGHLIGHT1: Color32 = Color32::from_rgb(0x8c, 0x66, 0xff);
    pub const CONTENT1: Color32 = Color32::from_rgb(0xff, 0xff, 0xff);
    pub const CONTENT2: Color32 = Color32::from_rgb(0xe0, 0xdb, 0xf0);
    pub const LIGHT1: Color32 = Color32::from_rgb(0xc2, 0xb8, 0xe0);
    pub const LIGHT3: Color32 = Color32::from_rgb(0xa3, 0x94, 0xd1);
    pub const LIGHT4: Color32 = Color32::from_rgb(0x66, 0x4d, 0xb2);
    pub const DARK1: Color32 = Color32::from_rgb(0x50, 0x47, 0x6b);
    pub const DARK2: Color32 = Color32::from_rgb(0x45, 0x3d, 0x5c);
    pub const DARK3: Color32 = Color32::from_rgb(0x39, 0x33, 0x4c);
    pub const DARK4: Color32 = Color32::from_rgb(0x2e, 0x29, 0x3d);
    pub const BACKGROUND1: Color32 = Color32::from_rgb(0x61, 0x5c, 0x70);
    pub const BACKGROUND4: Color32 = Color32::from_rgb(0x30, 0x2e, 0x38);
    pub const BACKGROUND5: Color32 = Color32::from_rgb(0x24, 0x22, 0x2a);
    pub const BACKGROUND6: Color32 = Color32::from_rgb(0x18, 0x17, 0x1c);
    /// `Background4.Darken(0.1)`: the resting color of a form control.
    pub const CONTROL: Color32 = Color32::from_rgb(0x2c, 0x2a, 0x33);
    /// OsuColor.Pink3, the pink of a settings button; PinkDark for hover.
    pub const PINK3: Color32 = Color32::from_rgb(0xcc, 0x33, 0x78);
}

use pal::*;

pub fn lerp_c(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

pub fn lighten(c: Color32, amount: f32) -> Color32 {
    // osu-framework's Lighten: multiply towards white
    let f = |v: u8| ((v as f32 * (1.0 + 0.5 * amount) + 255.0 * amount).min(255.0)) as u8;
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

pub fn darken(c: Color32, amount: f32) -> Color32 {
    let f = |v: u8| (v as f32 / (1.0 + amount)) as u8;
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

/// Makes the next panel slide (`egui::Panel::show_collapsible`) take `secs`: the time egui animates with is set for it and handed back by
/// the returned function, which the panel's contents call first (and the caller calls again after it, for when the panel is closed).
pub fn slide_time(ctx: &egui::Context, secs: f32) -> impl Fn() + Clone {
    let before = ctx.global_style().animation_time;
    ctx.global_style_mut(|s| s.animation_time = if reduce_motion() { 0.0 } else { secs });
    let ctx = ctx.clone();
    move || ctx.global_style_mut(|s| s.animation_time = before)
}

static REDUCE_MOTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The Settings menu's "Reduce motion" (`Config::reduce_motion`): things that travel, hop or spread then stay still; fades and color
/// changes are kept.
pub fn reduce_motion() -> bool {
    REDUCE_MOTION.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_reduce_motion(on: bool) {
    REDUCE_MOTION.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn ease(ui: &Ui, id: Id, target: bool) -> f32 {
    ui.ctx().animate_bool_with_time_and_easing(id, target, 0.25, easing::cubic_out)
}

/// A control drawn here, for screen readers and the keyboard: what it is and what it is called (`info`), and while Tab has moved to
/// it, a ring in the highlight color just outside `rect` (a click does not focus these controls, so the ring is only the keyboard's).
pub fn control(ui: &Ui, resp: &Response, rect: Rect, radius: u8, info: egui::WidgetInfo) {
    resp.widget_info(|| info.clone());
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.expand(1.0), CornerRadius::same(radius.saturating_add(1)), Stroke::new(2.0, HIGHLIGHT1), StrokeKind::Outside);
    }
}

/// The left and right arrows for a slider: -1, 0 or +1, and whether Shift was held. While the keyboard has the slider (`id`), the
/// arrows are its own instead of moving the focus to the next control.
pub fn arrow_keys(ui: &Ui, id: Id) -> (f32, bool) {
    if ui.memory(|m| m.has_focus(id)) {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
    }
    ui.input_mut(|i| {
        let shift = i.modifiers.shift;
        let l = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) || i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowLeft);
        let r = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) || i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowRight);
        (r as i32 as f32 - l as i32 as f32, shift)
    })
}

/// When `fit_text` cut a text short, the whole of it as a tip over where the cut text was painted (`at`).
pub fn cut_tip(ui: &Ui, id: &str, at: Rect, cut: bool, full: &str) {
    if cut {
        ui.interact(at, ui.scope_id().with(("cut", id)), Sense::hover()).on_hover_text(full);
    }
}

/// The screen reader's description of a button called `label`.
pub fn named(role: egui::Role, enabled: bool, label: impl ToString) -> egui::WidgetInfo {
    egui::WidgetInfo::labeled(role, enabled, label)
}

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}
pub fn light() -> FontFamily {
    FontFamily::Name("regular".into())
}

/// Inter, embedded: regular for light text, medium for body text, then two heavier weights.
pub fn set_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let b: [&'static [u8]; 4] = [include_bytes!("../ui/fonts/Inter-Regular.otf"), include_bytes!("../ui/fonts/Inter-Medium.otf"), include_bytes!("../ui/fonts/Inter-SemiBold.otf"), include_bytes!("../ui/fonts/Inter-Bold.otf")];
    for (i, label) in ["light", "body", "semibold", "bold"].iter().enumerate() {
        fonts.font_data.insert(label.to_string(), std::sync::Arc::new(egui::FontData::from_static(b[i])));
    }
    fonts.families.insert(FontFamily::Proportional, vec!["body".into()]);
    fonts.families.insert(light(), vec!["light".into()]);
    fonts.families.insert(semibold(), vec!["semibold".into()]);
    fonts.families.insert(bold(), vec!["bold".into()]);
    ctx.set_fonts(fonts);
}

pub fn install(ctx: &egui::Context) {
    set_fonts(ctx);

    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(0.0, 4.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(0);
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = true;
    style.spacing.scroll.floating_width = 4.0;
    style.spacing.scroll.foreground_color = false;
    style.visuals.dark_mode = true;
    style.visuals.panel_fill = BACKGROUND4;
    style.visuals.window_fill = BACKGROUND5;
    style.visuals.extreme_bg_color = BACKGROUND5;
    style.visuals.faint_bg_color = BACKGROUND5;
    style.visuals.window_corner_radius = CornerRadius::same(5);
    style.visuals.window_stroke = Stroke::new(1.0, DARK1);
    style.visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 90);
    style.visuals.selection.stroke = Stroke::new(1.0, HIGHLIGHT1);
    style.visuals.text_cursor.stroke = Stroke::new(2.0, HIGHLIGHT1);
    for w in [&mut style.visuals.widgets.noninteractive, &mut style.visuals.widgets.inactive, &mut style.visuals.widgets.hovered, &mut style.visuals.widgets.active, &mut style.visuals.widgets.open] {
        w.fg_stroke = Stroke::new(1.0, CONTENT1);
        w.corner_radius = CornerRadius::same(5);
    }
    style.visuals.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    style.visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    style.visuals.widgets.hovered.bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.hovered.weak_bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    style.visuals.widgets.active.bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.active.weak_bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.active.bg_stroke = Stroke::NONE;
    style.visuals.popup_shadow = egui::Shadow::NONE;
    style.visuals.window_shadow = egui::Shadow::NONE;
    ctx.all_styles_mut(|s| *s = style.clone());
}

// ------------------------------------------------------------------------------------------------ text
/// Small outlined glyphs for the sidebar, in the style of lazer's line icons (about 20 px).
pub fn icon_glyph(p: &egui::Painter, c: Pos2, which: usize, col: Color32) {
    let s = Stroke::new(1.6, col);
    let v = |x: f32, y: f32| c + Vec2::new(x, y);
    match which {
        // effect: a sparkle
        0 => {
            for (a, b) in [((0.0, -9.0), (0.0, 9.0)), ((-9.0, 0.0), (9.0, 0.0))] {
                p.line_segment([v(a.0, a.1), v(b.0, b.1)], s);
            }
            p.line_segment([v(-4.5, -4.5), v(4.5, 4.5)], s);
            p.line_segment([v(-4.5, 4.5), v(4.5, -4.5)], s);
        }
        // source: a picture
        1 => {
            p.rect_stroke(Rect::from_center_size(c, Vec2::new(18.0, 14.0)), CornerRadius::same(3), s, StrokeKind::Middle);
            p.add(Shape::line(vec![v(-7.0, 4.0), v(-2.0, -1.0), v(1.0, 2.0), v(4.0, -2.0), v(7.0, 3.0)], s));
            p.circle_stroke(v(-3.5, -3.0), 1.6, s);
        }
        // timing: a clock
        2 => {
            p.circle_stroke(c, 9.0, s);
            p.add(Shape::line(vec![v(0.0, -5.0), v(0.0, 0.0), v(4.0, 2.5)], s));
        }
        // motion: a curve with an arrowhead
        3 => {
            p.add(Shape::line(vec![v(-9.0, 6.0), v(-4.0, -2.0), v(1.0, 3.0), v(7.0, -5.0)], s));
            p.add(Shape::line(vec![v(2.0, -6.5), v(7.0, -5.0), v(5.5, 0.0)], s));
        }
        // color: a palette
        4 => {
            p.circle_stroke(c, 9.0, s);
            for (x, y) in [(-3.5, -3.0), (2.5, -4.0), (4.5, 1.5), (-4.5, 3.0)] {
                p.circle_filled(v(x, y), 1.5, col);
            }
        }
        // finish: sliders
        5 => {
            for (y, x) in [(-5.5, -3.0), (0.0, 3.5), (5.5, -1.0)] {
                p.line_segment([v(-9.0, y), v(9.0, y)], s);
                p.circle_filled(v(x, y), 2.6, col);
            }
        }
        // preview: a play button
        6 => {
            p.circle_stroke(c, 9.0, s);
            p.add(Shape::convex_polygon(vec![v(-2.5, -4.5), v(-2.5, 4.5), v(4.5, 0.0)], col, Stroke::NONE));
        }
        // history: a clock with a back arrow
        7 => {
            p.circle_stroke(c, 8.0, s);
            p.add(Shape::line(vec![v(0.0, -4.0), v(0.0, 0.0), v(3.0, 2.0)], s));
            p.add(Shape::line(vec![v(-9.5, -3.0), v(-8.0, -0.5), v(-5.5, -2.5)], s));
        }
        // import: a tray with an arrow down
        8 => {
            p.add(Shape::line(vec![v(-8.0, 2.0), v(-8.0, 8.0), v(8.0, 8.0), v(8.0, 2.0)], s));
            p.line_segment([v(0.0, -8.0), v(0.0, 3.0)], s);
            p.add(Shape::line(vec![v(-4.0, -1.0), v(0.0, 3.5), v(4.0, -1.0)], s));
        }
        // search: a magnifier
        10 => {
            let m = v(-2.0, -2.0);
            p.circle_stroke(m, 6.5, s);
            p.line_segment([m + Vec2::new(4.8, 4.8), m + Vec2::new(9.5, 9.5)], s);
        }
        // mix: two circles that overlap
        11 => {
            p.circle_stroke(v(-3.5, 0.0), 6.0, s);
            p.circle_stroke(v(3.5, 0.0), 6.0, s);
        }
        // sounds: a speaker with sound waves
        12 => {
            p.add(Shape::convex_polygon(vec![v(-8.5, -3.0), v(-4.0, -3.0), v(0.5, -7.0), v(0.5, 7.0), v(-4.0, 3.0), v(-8.5, 3.0)], col, Stroke::NONE));
            for rad in [4.0f32, 7.5] {
                let pts: Vec<Pos2> = (-4..=4).map(|k| { let a = k as f32 / 4.0 * 0.85; v(1.5 + rad * a.cos(), rad * a.sin()) }).collect();
                p.add(Shape::line(pts, Stroke::new(1.5, col)));
            }
        }
        // export / output: a tray with an arrow up
        _ => {
            p.add(Shape::line(vec![v(-8.0, 2.0), v(-8.0, 8.0), v(8.0, 8.0), v(8.0, 2.0)], s));
            p.line_segment([v(0.0, 3.0), v(0.0, -8.0)], s);
            p.add(Shape::line(vec![v(-4.0, -4.0), v(0.0, -8.5), v(4.0, -4.0)], s));
        }
    }
}

/// lazer's settings search box: a magnifier at the right, a hint while empty, and a clear button when non-empty.
pub fn search_box(ui: &mut Ui, rect: Rect, text: &mut String) -> Response {
    ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(46));
    ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, Color32::from_white_alpha(10)));
    search_edit(ui, rect, text, "type to search", 20.0, 20.0)
}

/// A search field with rounded corners, for a window (the hint says what can be searched).
pub fn search_field(ui: &mut Ui, rect: Rect, text: &mut String, hint: &str) -> Response {
    ui.painter().rect_filled(rect, CornerRadius::same(8), Color32::from_black_alpha(46));
    ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, Color32::from_white_alpha(12)), egui::StrokeKind::Inside);
    search_edit(ui, rect, text, hint, 16.0, 14.0)
}

fn search_edit(ui: &mut Ui, rect: Rect, text: &mut String, hint: &str, size: f32, inset: f32) -> Response {
    let edit_rect = Rect::from_min_max(Pos2::new(rect.left() + inset, rect.center().y - size * 0.62), Pos2::new(rect.right() - 56.0, rect.center().y + size * 0.62));
    let resp = put_free(ui, edit_rect, egui::TextEdit::singleline(text).hint_text(RichText::new(hint).color(LIGHT3).size(size)).frame(egui::Frame::NONE).desired_width(edit_rect.width()).font(FontId::new(size, FontFamily::Proportional)).text_color(CONTENT1).margin(egui::Margin::ZERO));
    if (resp.has_focus() || resp.lost_focus()) && !text.is_empty() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        text.clear();
    }
    let c = Pos2::new(rect.right() - 28.0, rect.center().y);
    if !text.is_empty() {
        let cr = Rect::from_center_size(c, Vec2::splat(28.0));
        let cresp = ui.interact(cr, ui.scope_id().with("search-clear"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Clear search (Esc)");
        let h = ease(ui, cresp.id.with("h"), cresp.hovered());
        if h > 0.01 {
            ui.painter().rect_filled(cr, CornerRadius::same(5), Color32::from_white_alpha((h * 26.0) as u8));
        }
        let col = lerp_c(LIGHT1, CONTENT1, h);
        ui.painter().line_segment([c + Vec2::new(-5.5, -5.5), c + Vec2::new(5.5, 5.5)], Stroke::new(2.0, col));
        ui.painter().line_segment([c + Vec2::new(-5.5, 5.5), c + Vec2::new(5.5, -5.5)], Stroke::new(2.0, col));
        control(ui, &cresp, cr, 5, named(egui::Role::Button, true, "Clear search"));
        if cresp.clicked() {
            text.clear();
        }
    } else {
        let mc = c + Vec2::new(-2.0, -1.0);
        ui.painter().circle_stroke(mc, 7.5, Stroke::new(2.4, CONTENT1));
        ui.painter().line_segment([mc + Vec2::new(5.5, 5.5), mc + Vec2::new(11.0, 11.0)], Stroke::new(2.6, CONTENT1));
    }
    resp
}

/// Soft triangles drifting upwards behind a coloured button, as lazer draws behind its own.
fn button_triangles(ui: &Ui, rect: Rect, col: Color32, label: &str) {
    let calm = reduce_motion();
    if !calm {
        // Keep drifting button triangles animating at the monitor's native refresh rate (capped at 1000 Hz in app.rs).
        ui.ctx().request_repaint();
    }
    let t = if calm { 0.0 } else { ui.ctx().input(|i| i.time) as f32 };
    let p = ui.painter().with_clip_rect(rect);
    // seeded by the label, not the position, so scrolling the panel does not shift the pattern
    let seed = label.bytes().fold(17i32, |a, b| a.wrapping_mul(31).wrapping_add(b as i32));
    for k in 0..6 {
        let h = ((seed + k * 7919).wrapping_mul(2654435761u32 as i32) as u32 >> 8) as f32 / 16777216.0;
        let size = 22.0 + 30.0 * ((h * 13.0).fract());
        let speed = 6.0 + 10.0 * ((h * 7.0).fract());
        let x = rect.left() + rect.width() * ((h * 5.0 + k as f32 * 0.17).fract());
        let travel = rect.height() + size * 2.0;
        let y = rect.bottom() + size - ((t * speed + h * 100.0) % travel);
        let tri = vec![Pos2::new(x, y - size * 0.6), Pos2::new(x - size * 0.5, y + size * 0.4), Pos2::new(x + size * 0.5, y + size * 0.4)];
        p.add(Shape::convex_polygon(tri, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 20), Stroke::NONE));
    }
}

/// A rectangle filled with a vertical gradient (no rounded corners).
pub fn vgradient(p: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(rect.left_top(), top);
    m.colored_vertex(rect.right_top(), top);
    m.colored_vertex(rect.right_bottom(), bottom);
    m.colored_vertex(rect.left_bottom(), bottom);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(Shape::mesh(m));
}

/// A rectangle filled with a horizontal gradient (no rounded corners).
pub fn hgradient(p: &egui::Painter, rect: Rect, left: Color32, right: Color32) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(rect.left_top(), left);
    m.colored_vertex(rect.right_top(), right);
    m.colored_vertex(rect.right_bottom(), right);
    m.colored_vertex(rect.left_bottom(), left);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(Shape::mesh(m));
}

/// A soft drop shadow under a rounded rectangle.
pub fn shadow(p: &egui::Painter, rect: Rect, radius: u8, strength: u8) {
    for i in 0..8 {
        let g = 1.0 + i as f32 * 2.2;
        let a = (strength as f32 * (1.0 - i as f32 / 8.0).powi(2) / 5.0) as u8;
        p.rect_filled(rect.translate(Vec2::new(0.0, 4.0)).expand(g), CornerRadius::same(radius.saturating_add(i as u8 * 2)), Color32::from_black_alpha(a));
    }
}

pub fn text(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(s).size(size).color(color)
}

/// Section title: lazer sets these in Torus Alternate at 30, above a 2 px Background6 rule.
pub fn section_header(ui: &mut Ui, s: &str) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.label(text(s, 30.0, CONTENT1).family(light()));
    });
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 3.0), Sense::hover());
    let acc = Rect::from_min_size(Pos2::new(rect.left() + 16.0, rect.top()), Vec2::new(rect.width() - 32.0, 2.0));
    hgradient(ui.painter(), acc, HIGHLIGHT1, Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), 0));
    ui.add_space(6.0);
}

/// Subsection header (OsuFont size 20 in SettingsSubsection).
pub fn subsection_header(ui: &mut Ui, s: &str) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(17.0);
        ui.label(text(s, 20.0, CONTENT1).family(light()));
    });
    ui.add_space(4.0);
}

// ------------------------------------------------------------------------------------------------ form controls
/// The background of a form control: resting fill, a hover border and a focus border, eased over 250 ms.
struct Bg {
    slot: egui::layers::ShapeIdx,
}

fn bg_begin(ui: &mut Ui) -> Bg {
    Bg { slot: ui.painter().add(Shape::Noop) }
}

fn bg_end(ui: &mut Ui, bg: Bg, rect: Rect, id: Id, hovered: bool, focused: bool, disabled: bool) {
    let h = ease(ui, id.with("hover"), hovered || focused);
    let f = ease(ui, id.with("focus"), focused);
    let fill = if disabled { BACKGROUND4 } else { lerp_c(CONTROL, lerp_c(BACKGROUND5, DARK4, 0.5), h) };
    let border = lerp_c(lerp_c(fill, LIGHT4, h), HIGHLIGHT1, f);
    let mut shapes = vec![Shape::rect_filled(rect, CornerRadius::same(5), fill)];
    if h > 0.01 {
        shapes.push(Shape::rect_stroke(rect.shrink(1.25), CornerRadius::same(4), Stroke::new(2.5, border), StrokeKind::Middle));
    }
    ui.painter().set(bg.slot, Shape::Vec(shapes));
}

const PAD: f32 = 9.0;

/// The empty space under every row of a settings panel.
pub const ROW_GAP: f32 = 8.0;

/// Place a widget at an exact rectangle without touching the layout cursor. (`Ui::put` pulls the cursor back to the bottom of
/// the widget, which made every row that holds a text box shorter than the space it was given.)
pub fn put_free(ui: &mut Ui, rect: Rect, widget: impl egui::Widget) -> Response {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    child.add(widget)
}

/// A caption above a single-line text box.
pub fn text_row(ui: &mut Ui, id: &str, caption_text: &str, buf: &mut String) -> Response {
    text_row_pad(ui, id, caption_text, buf, 0.0).0
}

/// A caption above a single-line text box, leaving `right_pad` points clear on the right (e.g. for a colour swatch).
/// Returns `(text_edit_response, outer_row_rect)`.
pub fn text_row_pad(ui: &mut Ui, id: &str, caption_text: &str, buf: &mut String, right_pad: f32) -> (Response, Rect) {
    let rid = ui.scope_id().with(id);
    let width = ui.available_width() - 22.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 54.0 + ROW_GAP), Sense::hover());
    let rect = Rect::from_min_size(rect.min + Vec2::new(12.0, 0.0), Vec2::new(rect.width(), rect.height() - ROW_GAP));
    let bg = bg_begin(ui);
    let cap_font = FontId::new(14.0, light());
    let cap = fit_text(ui.painter(), caption_text, &cap_font, (rect.width() - 2.0 * PAD - right_pad).max(20.0));
    ui.painter().text(rect.min + Vec2::new(PAD, PAD - 1.0), Align2::LEFT_TOP, cap, cap_font, CONTENT2);
    let edit_rect = Rect::from_min_size(rect.min + Vec2::new(PAD, PAD + 17.0), Vec2::new((rect.width() - 2.0 * PAD - right_pad).max(20.0), 20.0));
    let resp = put_free(ui,
        edit_rect,
        egui::TextEdit::singleline(buf).id(rid).frame(egui::Frame::NONE).desired_width(edit_rect.width()).font(FontId::new(16.0, FontFamily::Proportional)).text_color(CONTENT1).margin(egui::Margin::ZERO),
    );
    ui.ctx().accesskit_node_builder(resp.id, |n| n.set_label(caption_text));
    let hovered = ui.rect_contains_pointer(rect);
    bg_end(ui, bg, rect, rid, hovered, resp.has_focus(), false);
    (resp, rect)
}

/// A caption and the current choice, a chevron, and a list that opens below. Returns the index picked.
pub fn dropdown_row(ui: &mut Ui, id: &str, caption_text: &str, current: &str, items: &[String]) -> Option<usize> {
    match dropdown_row_tagged(ui, id, caption_text, current, "", items, &[], None) {
        Some(Picked::Item(i)) => Some(i),
        _ => None,
    }
}

/// What was done with a `dropdown_row_tagged`.
pub enum Picked {
    Item(usize),
    /// Its clear button (an x by the chevron) was clicked.
    Clear,
}

/// `dropdown_row` with a small tag at the right of every item (and of the current choice): where it comes from, say. With `clear`
/// (its tip), a small x by the chevron clears the choice.
#[allow(clippy::too_many_arguments)]
pub fn dropdown_row_tagged(ui: &mut Ui, id: &str, caption_text: &str, current: &str, current_tag: &str, items: &[String], tags: &[&str], clear: Option<&str>) -> Option<Picked> {
    let rid = ui.scope_id().with(id);
    let width = ui.available_width() - 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 54.0 + ROW_GAP), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let rect = Rect::from_min_size(rect.min + Vec2::new(12.0, 0.0), Vec2::new(rect.width(), rect.height() - ROW_GAP));
    let bg = bg_begin(ui);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let cap_font = FontId::new(14.0, light());
    let cap = fit_text(ui.painter(), caption_text, &cap_font, (rect.width() - 2.0 * PAD - 26.0).max(20.0));
    ui.painter().text(rect.min + Vec2::new(PAD, PAD - 1.0), Align2::LEFT_TOP, cap, cap_font, CONTENT2);
    let label_font = FontId::new(16.0, FontFamily::Proportional);
    let tag_font = FontId::new(12.0, semibold());
    let tag_w = |ui: &Ui, t: &str| if t.is_empty() { 0.0 } else { ui.painter().layout_no_wrap(t.to_string(), tag_font.clone(), LIGHT3).size().x + 12.0 };
    let clear_w = if clear.is_some() { 30.0 } else { 0.0 };
    let cur_tag_w = tag_w(ui, current_tag);
    let label = fit_text(ui.painter(), current, &label_font, rect.width() - 2.0 * PAD - 26.0 - cur_tag_w - clear_w);
    ui.painter().text(rect.min + Vec2::new(PAD, PAD + 17.0), Align2::LEFT_TOP, label, label_font, CONTENT1);
    if !current_tag.is_empty() {
        ui.painter().text(Pos2::new(rect.right() - PAD - 26.0 - clear_w, rect.min.y + PAD + 26.0), Align2::RIGHT_CENTER, current_tag, tag_font.clone(), LIGHT3);
    }
    let mut picked = None;
    if let Some(tip) = clear {
        // (added after the row, so it is the one under the pointer)
        let r = Rect::from_center_size(Pos2::new(rect.right() - PAD - 8.0 - 30.0, rect.center().y), Vec2::splat(26.0));
        let cr = ui.interact(r, rid.with("clear"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
        let h = ease(ui, cr.id.with("h"), cr.hovered());
        if h > 0.01 {
            ui.painter().rect_filled(r, CornerRadius::same(6), Color32::from_white_alpha((h * 26.0) as u8));
        }
        let col = lerp_c(LIGHT3, CONTENT1, h);
        let c = r.center();
        for d in [Vec2::new(4.5, 4.5), Vec2::new(4.5, -4.5)] {
            ui.painter().line_segment([c - d, c + d], Stroke::new(1.8, col));
        }
        control(ui, &cr, r, 6, named(egui::Role::Button, true, tip));
        if cr.clicked() {
            picked = Some(Picked::Clear);
        }
    }
    // the chevron turns over while the list is open
    let t = ease(ui, rid.with("chev"), open);
    let c = Pos2::new(rect.right() - PAD - 8.0, rect.center().y);
    let s = 1.0 - 2.0 * t;
    ui.painter().add(Shape::line(vec![c + Vec2::new(-6.0, -3.0 * s), c + Vec2::new(0.0, 3.0 * s), c + Vec2::new(6.0, -3.0 * s)], Stroke::new(2.0, CONTENT1)));
    resp.widget_info(|| egui::WidgetInfo { current_text_value: Some(current.to_string()), ..named(egui::Role::ComboBox, true, caption_text) });
    bg_end(ui, bg, rect, rid, resp.hovered(), open || resp.has_focus(), false);
    egui::Popup::menu(&resp).width(rect.width()).gap(2.0).show(|ui| {
        ui.set_min_width(rect.width());
        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for (i, it) in items.iter().enumerate() {
                let (r, ir) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
                let sel = it == current;
                if ir.hovered() {
                    ui.painter().rect_filled(r, CornerRadius::same(4), DARK3);
                }
                let item_font = FontId::new(16.0, FontFamily::Proportional);
                let tag = tags.get(i).copied().unwrap_or("");
                let shown = fit_text(ui.painter(), it, &item_font, r.width() - 20.0 - tag_w(ui, tag));
                let long = shown != *it;
                ui.painter().text(r.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, shown, item_font, if sel { HIGHLIGHT1 } else { CONTENT1 });
                if !tag.is_empty() {
                    ui.painter().text(r.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, tag, tag_font.clone(), LIGHT3);
                }
                if long {
                    ir.clone().on_hover_text(it);
                }
                control(ui, &ir, r, 4, egui::WidgetInfo::selected(egui::Role::MenuItem, true, sel, it));
                if ir.clicked() {
                    picked = Some(Picked::Item(i));
                    ui.close();
                }
            }
        });
    });
    picked
}

/// `text` drawn with every digit in a cell as wide as the widest digit (tabular figures), so a changing number such as a clock
/// keeps its width and does not shift what is around it. `anchor` places the whole text, as `Align2` does. Returns its rect.
pub fn text_tabular(painter: &egui::Painter, pos: Pos2, anchor: Align2, text: &str, font: FontId, color: Color32) -> Rect {
    let width = |t: String| painter.layout_no_wrap(t, font.clone(), color).size().x;
    let digit = ('0'..='9').map(|d| width(d.to_string())).fold(0.0f32, f32::max);
    let cells: Vec<(char, f32)> = text.chars().map(|c| (c, if c.is_ascii_digit() { digit } else { width(c.to_string()) })).collect();
    let total: f32 = cells.iter().map(|(_, w)| w).sum();
    let height = painter.layout_no_wrap("0".into(), font.clone(), color).size().y;
    let rect = anchor.anchor_size(pos, Vec2::new(total, height));
    let mut x = rect.left();
    for (c, w) in cells {
        painter.text(Pos2::new(x + w * 0.5, rect.center().y), Align2::CENTER_CENTER, c, font.clone(), color);
        x += w;
    }
    rect
}

/// `text` cut with an ellipsis so that it is at most `max_w` points wide in `font`.
pub fn fit_text(painter: &egui::Painter, text: &str, font: &FontId, max_w: f32) -> String {
    let wide = |t: &str| painter.layout_no_wrap(t.to_string(), font.clone(), CONTENT1).size().x;
    if wide(text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if wide(&t) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

/// `text` cut at its start (with an ellipsis) so that it is at most `max_w` points wide: for paths, whose end is the part that matters.
pub fn fit_text_start(painter: &egui::Painter, text: &str, font: &FontId, max_w: f32) -> String {
    let wide = |t: &str| painter.layout_no_wrap(t.to_string(), font.clone(), CONTENT1).size().x;
    if wide(text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = "…".to_string() + &chars[chars.len() - mid..].iter().collect::<String>();
        if wide(&t) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    "…".to_string() + &chars[chars.len() - lo..].iter().collect::<String>()
}

/// An outlined pill that fills with the highlight color when on (SwitchButton, 56 x 16).
pub fn switch_row(ui: &mut Ui, id: &str, label: &str, on: &mut bool) -> bool {
    let rid = ui.scope_id().with(id);
    let width = ui.available_width() - 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 38.0 + ROW_GAP), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let rect = Rect::from_min_size(rect.min + Vec2::new(12.0, 0.0), Vec2::new(rect.width(), rect.height() - ROW_GAP));
    let bg = bg_begin(ui);
    let lbl_font = FontId::new(14.0, FontFamily::Proportional);
    let lbl = fit_text(ui.painter(), label, &lbl_font, (rect.width() - 2.0 * PAD - 64.0).max(20.0));
    ui.painter().text(rect.left_center() + Vec2::new(PAD, 0.0), Align2::LEFT_CENTER, lbl, lbl_font, CONTENT2);
    let mut changed = false;
    if resp.clicked() {
        *on = !*on;
        changed = true;
    }
    draw_switch(ui, rid, Pos2::new(rect.right() - PAD, rect.center().y), *on, resp.hovered());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, *on, label));
    bg_end(ui, bg, rect, rid, resp.hovered(), resp.has_focus(), false);
    changed
}

/// The switch of a switch row, drawn with its right end at `right` (its middle at `right.y`); `id` keeps its easing.
pub fn draw_switch(ui: &Ui, id: Id, right: Pos2, on: bool, hovered: bool) {
    let t = ease(ui, id.with("on"), on);
    let hov = ease(ui, id.with("sw"), hovered);
    let w = 56.0 * (0.75 + 0.25 * t);
    let sw = Rect::from_min_size(Pos2::new(right.x - 56.0 + (56.0 - w) / 2.0, right.y - 8.0), Vec2::new(w, 16.0));
    let border = lerp_c(lerp_c(LIGHT4, LIGHT3, hov), COLOR3, t);
    ui.painter().rect_filled(sw, CornerRadius::same(8), lerp_c(Color32::TRANSPARENT, border, t));
    ui.painter().rect_stroke(sw.shrink(1.0), CornerRadius::same(8), Stroke::new(2.0, border), StrokeKind::Middle);
}

/// Compact sibling of the settings slider for the transport bar and animation scrub: a thin rounded track, a purple fill up to the
/// knob, and a round off-white knob. Returns the knob's x position.
pub fn mini_track(ui: &Ui, id: &str, area: Rect, f: f32, hot: bool) -> f32 {
    let f = f.clamp(0.0, 1.0);
    let h = ease(ui, ui.scope_id().with(("mt", id)), hot);
    let c = area.center().y;
    let bar = Rect::from_min_max(Pos2::new(area.left(), c - TRACK_H * 0.5), Pos2::new(area.right(), c + TRACK_H * 0.5));
    let rad = CornerRadius::same((TRACK_H * 0.5) as u8);
    ui.painter().rect_filled(bar, rad, lerp_c(BACKGROUND5, Color32::BLACK, 0.15));
    let x = track_x(area, f);
    // (the fill runs to the knob's middle, so the knob covers where it ends, at 0 and at the end too)
    ui.painter().rect_filled(Rect::from_min_max(bar.min, Pos2::new(x, bar.bottom())), rad, COLOR3);
    let mcol = lerp_c(Color32::from_rgb(0xe8, 0xe4, 0xf6), Color32::WHITE, h);
    ui.painter().circle_filled(Pos2::new(x, c), KNOB_R, mcol);
    x
}

/// The transport sliders' track height and knob radius; the knob's middle travels from `KNOB_R` in from each end of the bar.
pub const TRACK_H: f32 = 6.0;
pub const KNOB_R: f32 = 7.0;

/// Where `mini_track` puts the knob's middle for `f` (0..1) on `bar`.
pub fn track_x(bar: Rect, f: f32) -> f32 {
    bar.left() + KNOB_R + (bar.width() - 2.0 * KNOB_R).max(1.0) * f.clamp(0.0, 1.0)
}

/// Shared eased pill button for docks, toolbars, speed popups and canvas bars.
pub fn pill_resp(ui: &mut Ui, r: Rect, id: &str, label: &str, on: bool, enabled: bool, tip: &str) -> Response {
    let mut resp = ui.interact(r, ui.scope_id().with(("pill", id)), if enabled { Sense::click() } else { Sense::hover() });
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    if !tip.is_empty() {
        resp = resp.on_hover_text(tip);
    }
    let hov = ease(ui, resp.id.with("h"), resp.hovered() && enabled);
    let act = ease(ui, resp.id.with("a"), on && enabled);
    let idle_bg = lerp_c(BACKGROUND6, DARK3, hov);
    let active_bg = lerp_c(COLOR3, lighten(COLOR3, 0.16), hov);
    let bg = if !enabled { BACKGROUND4 } else { lerp_c(idle_bg, active_bg, act) };
    let fg = if !enabled { BACKGROUND1 } else { lerp_c(lerp_c(LIGHT1, CONTENT1, hov), CONTENT1, act) };
    ui.painter().rect_filled(r, CornerRadius::same(5), bg);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::new(13.5, semibold()), fg);
    control(ui, &resp, r, 5, named(egui::Role::Button, enabled, label));
    resp
}

/// A pill that opens a menu: what is chosen now, and a chevron (the menu is shown with `egui::Popup::menu` on the response).
pub fn menu_chip(ui: &mut Ui, r: Rect, id: &str, label: &str, tip: &str) -> Response {
    let resp = ui.interact(r, ui.scope_id().with(("chip", id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
    let hov = ease(ui, resp.id.with("h"), resp.hovered());
    ui.painter().rect_filled(r, CornerRadius::same(5), lerp_c(BACKGROUND6, DARK3, hov));
    let fg = lerp_c(LIGHT1, CONTENT1, hov);
    ui.painter().text(Pos2::new(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, label, FontId::new(13.5, semibold()), fg);
    let c = Pos2::new(r.right() - 12.0, r.center().y + 0.5);
    ui.painter().add(Shape::line(vec![c + Vec2::new(-3.5, -2.0), c + Vec2::new(0.0, 2.0), c + Vec2::new(3.5, -2.0)], Stroke::new(1.6, fg)));
    control(ui, &resp, r, 5, named(egui::Role::Button, true, label));
    resp
}

/// How wide a `menu_chip` with this label is.
pub fn menu_chip_width(ui: &Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_string(), FontId::new(13.5, semibold()), CONTENT1).size().x + 34.0
}

pub fn pill(ui: &mut Ui, r: Rect, id: &str, label: &str, on: bool, enabled: bool, tip: &str) -> bool {
    pill_resp(ui, r, id, label, on, enabled, tip).clicked() && enabled
}

pub fn slider_row_def(ui: &mut Ui, id: &str, caption_text: &str, value_text: &str, v: &mut f32, step: f32, default_f: Option<f32>) -> (bool, Option<String>) {
    let rid = ui.scope_id().with(id);
    let width = ui.available_width() - 22.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 66.0 + ROW_GAP), Sense::hover());
    let rect = Rect::from_min_size(rect.min + Vec2::new(12.0, 0.0), Vec2::new(rect.width(), rect.height() - ROW_GAP));
    let bg = bg_begin(ui);
    // the caption has the whole width of the row, the number and the bar are on the line under it
    let cap_font = FontId::new(14.0, light());
    let cap = fit_text(ui.painter(), caption_text, &cap_font, rect.width() - 2.0 * PAD);
    ui.painter().text(rect.min + Vec2::new(PAD, PAD - 1.0), Align2::LEFT_TOP, cap, cap_font, CONTENT2);
    let bar_left = rect.left() + (rect.width() * 0.36).max(96.0);
    // the number: a click turns it into a box to type in. Enter takes what was typed; Escape, or a click anywhere else, drops it.
    let val_rect = Rect::from_min_size(Pos2::new(rect.left() + PAD - 4.0, rect.top() + 26.0), Vec2::new(bar_left - rect.left() - PAD - 2.0, 30.0));
    let edit_id = rid.with("edit");
    let mut typed = None;
    let mut open: Option<(String, u32)> = ui.memory(|m| m.data.get_temp::<(String, u32)>(edit_id));
    if let Some((text, age)) = open.as_mut() {
        let r = put_free(ui, val_rect.shrink2(Vec2::new(4.0, 2.0)), egui::TextEdit::singleline(text).id(edit_id).frame(egui::Frame::NONE).desired_width(val_rect.width() - 8.0).font(FontId::new(16.0, FontFamily::Proportional)).text_color(CONTENT1).margin(egui::Margin::ZERO));
        ui.ctx().accesskit_node_builder(r.id, |n| n.set_label(caption_text));
        *age += 1;
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
        // the box got its focus when it was opened: when it no longer has it (a click elsewhere), it is closed
        let gone = *age > 2 && !r.has_focus();
        if enter {
            typed = Some(text.clone());
            ui.memory_mut(|m| m.data.remove::<(String, u32)>(edit_id));
            ui.memory_mut(|m| m.surrender_focus(edit_id));
        } else if esc || gone {
            ui.memory_mut(|m| m.data.remove::<(String, u32)>(edit_id));
            ui.memory_mut(|m| m.surrender_focus(edit_id));
        } else {
            let t = (text.clone(), *age);
            ui.memory_mut(|m| m.data.insert_temp(edit_id, t));
        }
    } else {
        let val_font = FontId::new(16.0, FontFamily::Proportional);
        let shown = fit_text(ui.painter(), value_text, &val_font, val_rect.width() - 4.0);
        ui.painter().text(Pos2::new(rect.left() + PAD, val_rect.center().y), Align2::LEFT_CENTER, shown, val_font, CONTENT1);
        let click = ui.interact(val_rect, rid.with("val"), Sense::click()).on_hover_cursor(egui::CursorIcon::Text).on_hover_text("Click to type a value");
        control(ui, &click, val_rect, 5, named(egui::Role::Button, true, format!("Type a value for {caption_text}: {value_text}")));
        if click.clicked() {
            let start: String = value_text.split_whitespace().next().unwrap_or("").trim_end_matches(['%', '°', 'x']).trim_start_matches('+').to_string();
            ui.memory_mut(|m| {
                m.data.insert_temp(edit_id, (start, 0u32));
                m.request_focus(edit_id);
            });
        }
    }
    let bar = Rect::from_min_max(Pos2::new(bar_left, rect.top() + 28.0), Pos2::new(rect.right() - PAD, rect.bottom() - 8.0));
    // the marker is a slim vertical pill: it stays 3 px clear of the ends of the bar, so it is whole at 0% and at 100%
    let room = 8.0 + 2.0 * 3.0;
    let resp = ui.interact(bar, rid.with("bar"), Sense::click_and_drag()).on_hover_text("Drag · Shift for fine · Double-click to reset");
    let mut changed = false;
    let raw_id = rid.with("raw");
    let init_id = rid.with("init");
    let def_f = match default_f {
        Some(d) => d.clamp(0.0, 1.0),
        None => ui.memory_mut(|m| *m.data.get_temp_mut_or_insert_with(init_id, || *v)),
    };
    let shift = ui.input(|i| i.modifiers.shift);
    if resp.double_clicked() {
        ui.memory_mut(|m| m.data.remove::<f32>(raw_id));
        if (def_f - *v).abs() > 1e-5 {
            *v = def_f;
            changed = true;
        }
    } else {
        if resp.drag_started() || (resp.is_pointer_button_down_on() && !ui.memory(|m| m.data.get_temp::<f32>(raw_id).is_some())) {
            ui.memory_mut(|m| m.data.insert_temp(raw_id, *v));
        }
        if resp.dragged() || resp.clicked() || resp.is_pointer_button_down_on() {
            if let Some(p) = resp.interact_pointer_pos() {
                let travel = bar.width() - room;
                let mut raw = ui.memory(|m| m.data.get_temp::<f32>(raw_id)).unwrap_or(*v);
                if shift && resp.dragged() {
                    // slow: ten times less than the pointer moves, from where the value is
                    raw = (raw + resp.drag_delta().x / travel * 0.1).clamp(0.0, 1.0);
                } else {
                    raw = ((p.x - bar.left() - room / 2.0) / travel).clamp(0.0, 1.0);
                }
                ui.memory_mut(|m| m.data.insert_temp(raw_id, raw));
                if (raw - *v).abs() > 1e-5 {
                    *v = raw;
                    changed = true;
                }
            }
        } else {
            ui.memory_mut(|m| m.data.remove::<f32>(raw_id));
        }
    }
    // the arrow keys, over the slider or while the keyboard has it
    if resp.has_focus() || (resp.hovered() && !ui.memory(|m| m.focused().is_some())) {
        let (dir, fast) = arrow_keys(ui, resp.id);
        if dir != 0.0 {
            *v = (*v + dir * step.max(1e-4) * if fast { 10.0 } else { 1.0 }).clamp(0.0, 1.0);
            changed = true;
        }
    }
    let hov = ease(ui, rid.with("h"), resp.hovered() || resp.dragged());
    let p = ui.painter();
    // a rounded bar, the purple up to the value, and the slim pill of the marker at the end of it
    let corner = CornerRadius::same(7);
    p.rect_filled(bar, corner, lerp_c(BACKGROUND5, Color32::BLACK, 0.15));
    let kx = bar.left() + room / 2.0 + (bar.width() - room) * *v;
    // At the ends the fill does not move: what is added or taken away there is a sliver, and it fades. At 0% the sliver of fill behind the
    // marker fades out; at 100% the sliver in front of it fades in, so the bar is full. (A fill that slid away at 0% took all of the purple
    // with it, which looked far more drastic than a few more pixels of purple appearing at 100%.) The fill is cut from the shape of the bar.
    // The marker has a little momentum: flicked all the way to an end it overshoots a few pixels and springs back. (The value itself stays
    // between 0 and 100%, and the marker cannot be dragged past the ends: only the bounce moves it there.)
    let spring_id = rid.with("spring");
    let (mut off, mut vel, prev_v): (f32, f32, f32) = ui.memory(|m| m.data.get_temp(spring_id)).unwrap_or((0.0, 0.0, *v));
    let dt = ui.input(|i| i.stable_dt).clamp(0.001, 0.05);
    if resp.dragged() {
        let at_end = *v >= 1.0 || *v <= 0.0;
        let was_at_end = prev_v >= 1.0 || prev_v <= 0.0;
        if at_end && !was_at_end {
            // arriving at an end with speed: the marker goes on a little in that direction
            let dir = if *v >= 1.0 { 1.0 } else { -1.0 };
            let along = ui.input(|i| i.pointer.velocity().x) * dir;
            // (how far it overshoots follows how fast it arrived: a slow arrival does not move it at all)
            if along > 150.0 {
                vel += dir * ((along - 150.0) * 0.10).min(200.0);
            }
        }
    }
    let (stiff, damp) = (460.0, 19.0);
    // (it always settles back to the end, also while the button is still held)
    vel += (-stiff * off - damp * vel) * dt;
    off = (off + vel * dt).clamp(-6.0, 6.0);
    if off.abs() < 0.02 && vel.abs() < 0.5 {
        off = 0.0;
        vel = 0.0;
    }
    ui.memory_mut(|m| m.data.insert_temp(spring_id, (off, vel, *v)));
    let kxv = kx + off;
    let empty = ui.ctx().animate_bool_with_time(rid.with("empty"), *v <= 0.0, 0.10);
    // the fill is one solid purple at any value (only the sliver at 0% fades, see above)
    let faded = |a: f32| Color32::from_rgba_unmultiplied(COLOR3.r(), COLOR3.g(), COLOR3.b(), (a.clamp(0.0, 1.0) * 255.0) as u8);
    // 100%: the fill reaches past the marker to the end of the bar as the value comes up to it (over the last 6%, so it follows the marker and
    // nothing snaps), while the marker keeps its place in its track
    let reach = ((*v - 0.94) / 0.06).clamp(0.0, 1.0);
    let reach = reach * reach * (3.0 - 2.0 * reach);
    let fill_to = kxv + (bar.right() - kxv) * reach;
    if empty < 0.99 {
        p.with_clip_rect(Rect::from_min_max(bar.min, Pos2::new(fill_to, bar.bottom()))).rect_filled(bar, corner, faded(1.0 - empty));
    }
    p.rect_filled(Rect::from_center_size(Pos2::new(kxv, bar.center().y), Vec2::new(8.0, bar.height() - 6.0)), CornerRadius::same(4), lerp_c(Color32::from_rgb(0xea, 0xe5, 0xff), Color32::WHITE, hov));
    resp.widget_info(|| egui::WidgetInfo { current_text_value: Some(value_text.to_string()), ..egui::WidgetInfo::slider(true, *v as f64, caption_text) });
    bg_end(ui, bg, rect, rid, resp.hovered() || resp.dragged(), resp.has_focus(), false);
    (changed, typed)
}

/// What a range slider moves over: `min..max` in whole `step`s (so every value it shows can be landed on). A typed number is read as
/// `per_unit` shown units to 1 of the value (100 for a value shown in percent), may go as far as `hard`, and is snapped to the step
/// when `snap_typed`. Double-clicking goes back to `default`.
struct Range {
    min: f32,
    max: f32,
    step: f32,
    hard: (f32, f32),
    per_unit: f32,
    snap_typed: bool,
    default: Option<f32>,
}

/// A slider row over a `Range`, showing `shown`; the number can be typed into (a click on it opens a box). True when the value
/// changed.
fn range_slider(ui: &mut Ui, id: &str, caption: &str, shown: &str, v: &mut f32, r: Range) -> bool {
    let range = (r.max - r.min).max(1e-6);
    let snap = |x: f32| ((x / r.step).round() * r.step * 1e5).round() / 1e5;
    let mut f = ((*v - r.min) / range).clamp(0.0, 1.0);
    let def_f = r.default.map(|d| ((d - r.min) / range).clamp(0.0, 1.0));
    let (moved, typed) = slider_row_def(ui, id, caption, shown, &mut f, r.step / range, def_f);
    let mut to = moved.then(|| snap(r.min + f * range).clamp(r.min, r.max));
    if let Some(x) = typed.as_deref().and_then(typed_number) {
        let x = x / r.per_unit;
        to = Some(if r.snap_typed { snap(x) } else { x }.clamp(r.hard.0, r.hard.1));
    }
    match to {
        Some(x) if (x - *v).abs() > 1e-6 => {
            *v = x;
            true
        }
        _ => false,
    }
}

/// A slider row over `min..max` that moves in round steps (`nice_step`), showing `show` of the value. A typed number is taken as it
/// is, inside the range. Double-clicking goes back to `default` (when given). True when the value changed.
pub fn slider(ui: &mut Ui, id: &str, label: &str, v: &mut f32, min: f32, max: f32, default: Option<f32>, show: impl Fn(f32) -> String) -> bool {
    range_slider(ui, id, label, &show(*v), v, Range { min, max, step: nice_step(max - min), hard: (min, max), per_unit: 1.0, snap_typed: false, default })
}

/// A slider row over `min..max` in whole `step`s, showing `shown`. A typed number is in units of `1 / per_unit` (100 for a value shown in
/// percent), snapped to the step and may go beyond the bar as far as `hard`. Double-clicking goes back to `default_v`. True when the
/// value changed.
#[allow(clippy::too_many_arguments)]
pub fn value_slider_def(ui: &mut Ui, id: &str, caption: &str, shown: &str, v: &mut f32, (min, max): (f32, f32), hard: (f32, f32), step: f32, per_unit: f32, default_v: Option<f32>) -> bool {
    range_slider(ui, id, caption, shown, v, Range { min, max, step, hard, per_unit, snap_typed: true, default: default_v })
}

/// The step of a slider over `range`: one over twenty or more units moves in whole ones, so that no value is skipped; a shorter one in
/// 1, 2 or 5 times a power of ten, some 80 steps over the bar.
fn nice_step(range: f32) -> f32 {
    if range >= 20.0 {
        return 1.0;
    }
    let raw = (range / 80.0).max(1e-4);
    let p = 10f32.powf(raw.log10().floor());
    let m = raw / p;
    p * if m >= 5.0 { 5.0 } else if m >= 2.0 { 2.0 } else { 1.0 }
}

/// The first number in a text typed by the user (a unit after it, like "ms" or "%", is ignored).
fn typed_number(s: &str) -> Option<f32> {
    let t: String = s.trim().chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | ',')).collect();
    t.replace(',', ".").parse::<f32>().ok()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Color3, the settings button.
    Purple,
    /// The pink of destructive-looking or primary actions.
    Pink,
    /// A dark button for secondary actions.
    Dark,
    /// No fill until hovered (the toolbar).
    Ghost,
    /// A fully rounded primary action.
    Accent,
}

/// A full-width settings button (RoundedButton: 5 px corner, lightened by 0.2 on hover).
pub fn button_wide(ui: &mut Ui, label: &str, kind: Kind, enabled: bool) -> Response {
    let width = ui.available_width() - 22.0;
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, 40.0 + ROW_GAP), if enabled { Sense::click() } else { Sense::hover() });
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    let rect = Rect::from_min_size(rect.min + Vec2::new(12.0, 0.0), Vec2::new(rect.width(), rect.height() - ROW_GAP));
    paint_button(ui, rect, &resp, label, kind, enabled);
    resp
}

/// Buttons of equal width in rows of `cols`, filling the width of the panel as `button_wide` does; returns the one that was clicked.
pub fn button_grid(ui: &mut Ui, labels: &[&str], cols: usize, kind: Kind) -> Option<usize> {
    let (gap, h) = (8.0, 34.0);
    let total = ui.available_width() - 22.0;
    let w = (total - gap * (cols as f32 - 1.0)) / cols as f32;
    let mut clicked = None;
    for (row, chunk) in labels.chunks(cols).enumerate() {
        let (area, _) = ui.allocate_exact_size(Vec2::new(total + 22.0, h + gap), Sense::hover());
        for (i, label) in chunk.iter().enumerate() {
            let rect = Rect::from_min_size(area.min + Vec2::new(12.0 + i as f32 * (w + gap), 0.0), Vec2::new(w, h));
            let resp = ui.interact(rect, ui.make_persistent_id(("grid_button", row, i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            paint_button(ui, rect, &resp, label, kind, true);
            if resp.clicked() {
                clicked = Some(row * cols + i);
            }
        }
    }
    clicked
}

/// A button sized to its text.
pub fn button(ui: &mut Ui, label: &str, kind: Kind, enabled: bool) -> Response {
    let galley = ui.painter().layout_no_wrap(label.to_string(), FontId::new(15.0, semibold()), CONTENT1);
    button_fixed(ui, galley.size().x + 28.0, label, kind, enabled)
}

/// A button with a fixed width (so toggling its label between e.g. "+ Add edit" and "Cancel" never shifts layout).
pub fn button_fixed(ui: &mut Ui, width: f32, label: &str, kind: Kind, enabled: bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, 32.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    paint_button(ui, rect, &resp, label, kind, enabled);
    resp
}

fn paint_button(ui: &mut Ui, rect: Rect, resp: &Response, label: &str, kind: Kind, enabled: bool) {
    let base = match kind {
        Kind::Purple => COLOR3,
        Kind::Pink => PINK3,
        Kind::Dark => DARK2,
        Kind::Ghost => Color32::TRANSPARENT,
        Kind::Accent => COLOR3,
    };
    let h = ease(ui, resp.id.with("btn"), resp.hovered() && enabled);
    let col = if !enabled {
        BACKGROUND4
    } else if kind == Kind::Ghost {
        Color32::from_white_alpha((h * 22.0) as u8)
    } else {
        lerp_c(base, lighten(base, 0.2), h)
    };
    let radius = if matches!(kind, Kind::Ghost | Kind::Accent) { 255 } else { 8 };
    let press = if resp.is_pointer_button_down_on() && enabled { 0.97 } else { 1.0 };
    let r = Rect::from_center_size(rect.center(), rect.size() * press);
    if kind == Kind::Accent && enabled {
        // a soft glow under the primary action
        for i in 1..5 {
            ui.painter().rect_filled(r.expand(i as f32 * 2.0), CornerRadius::same(255), Color32::from_rgba_unmultiplied(COLOR3.r(), COLOR3.g(), COLOR3.b(), ((0.35 + 0.65 * h) * 22.0 / i as f32) as u8));
        }
    }
    ui.painter().rect_filled(r, CornerRadius::same(radius), col);
    if enabled && matches!(kind, Kind::Purple | Kind::Pink) && r.width() > 120.0 {
        button_triangles(ui, r, lighten(base, 0.5), label);
    }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::new(15.0, semibold()), if enabled { CONTENT1 } else { BACKGROUND1 });
    control(ui, resp, r, radius, named(egui::Role::Button, enabled, label));
}

/// A note box (SettingsNote): Dark2 background, Content2 text, 8 px padding.
pub fn note(ui: &mut Ui, s: &str) {
    let w = ui.available_width() - 22.0;
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        egui::Frame::new().fill(DARK2).corner_radius(CornerRadius::same(5)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
            ui.set_width(w - 16.0);
            ui.add(egui::Label::new(text(s, 14.0, CONTENT2).family(semibold())).wrap());
        });
    });
    ui.add_space(ROW_GAP);
}

/// What `add` draws (a settings row or a few), with `tip` shown when the pointer rests anywhere on it: the explanation of a setting
/// lives there instead of in a note box under it. The rows underneath keep working as they are (the tip area only senses hover).
pub fn tipped<R>(ui: &mut Ui, tip: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = ui.scope(add);
    let _ = ui.interact(r.response.rect, r.response.id.with("tip"), Sense::hover()).on_hover_text(tip);
    r.inner
}

/// A short line of status under a row (what a setting found or holds right now), quieter than a note; long text wraps.
pub fn status_line(ui: &mut Ui, s: &str) {
    egui::Frame::NONE.inner_margin(egui::Margin { left: 17, right: 17, top: 0, bottom: 4 }).show(ui, |ui| {
        ui.add(egui::Label::new(text(s, 13.0, LIGHT3).family(light())).wrap());
    });
}

/// One entry of the sidebar: icon-less text with the 4 px selection bar on the left.
pub fn sidebar_item(ui: &mut Ui, label: &str, icon: usize, selected: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let id = resp.id;
    let sel = ease(ui, id.with("sel"), selected);
    let hov = ease(ui, id.with("hov"), resp.hovered());
    let col = if selected { CONTENT1 } else { lerp_c(LIGHT3, LIGHT1, hov) };
    let pill = Rect::from_min_max(rect.left_top() + Vec2::new(14.0, 3.0), rect.right_bottom() - Vec2::new(8.0, 3.0));
    let fill_a = (hov * 22.0).max(sel * 44.0) as u8;
    if fill_a > 0 {
        ui.painter().rect_filled(pill, CornerRadius::same(8), Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), fill_a));
    }
    icon_glyph(ui.painter(), Pos2::new(rect.left() + 34.0, rect.center().y), icon, col);
    ui.painter().text(Pos2::new(rect.left() + 56.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::new(16.0, if selected { semibold() } else { FontFamily::Proportional }), col);
    let h = 14.0 + 12.0 * sel;
    let bar = Rect::from_center_size(Pos2::new(rect.left() + 8.0, rect.center().y), Vec2::new(4.0, h));
    ui.painter().rect_filled(bar, CornerRadius::same(2), Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), (sel * 255.0) as u8));
    control(ui, &resp, pill, 8, egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    resp
}

#[cfg(test)]
mod slider_tests {
    use super::*;

    #[test]
    fn sliders_move_in_round_steps_and_typed_numbers_are_read() {
        assert_eq!(nice_step(39.0), 1.0);
        assert_eq!(nice_step(1.0), 0.01);
        assert_eq!(nice_step(126.0), 1.0);
        assert_eq!(nice_step(255.0), 1.0);
        assert_eq!(nice_step(3.0), 0.02);
        // 8 is a multiple of the step of a 1..40 slider
        let step = nice_step(39.0);
        assert!(((8.0f32 / step).round() * step - 8.0).abs() < 1e-6);
        assert_eq!(typed_number("8"), Some(8.0));
        assert_eq!(typed_number(" 7,5 levels"), Some(7.5));
        assert_eq!(typed_number("-3 px"), Some(-3.0));
        assert_eq!(typed_number("abc"), None);
    }

    /// Drags a slider with the pointer through a few frames of a headless egui.
    #[test]
    fn a_slider_dragged_with_the_pointer_lands_on_round_values() {
        let ctx = egui::Context::default();
        let mut v = 6.0f32;
        let frame = |ctx: &egui::Context, events: Vec<egui::Event>, mods: egui::Modifiers, v: &mut f32| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0)));
            let _ = mods;
            raw.events = events;
            let _ = ctx.run_ui(raw, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                slider(ui, "t", "Threshold", v, 1.0, 40.0, None, |x| format!("{x:.1} levels"));
            });
        };
        frame(&ctx, vec![], egui::Modifiers::NONE, &mut v);
        // the bar is the right half of the row: x from 200 to ~390 at this width
        let press = |x: f32, y: f32| vec![egui::Event::PointerMoved(Pos2::new(x, y)), egui::Event::PointerButton { pos: Pos2::new(x, y), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE }];
        frame(&ctx, press(300.0, 30.0), egui::Modifiers::NONE, &mut v);
        for k in 0..6 {
            frame(&ctx, vec![egui::Event::PointerMoved(Pos2::new(300.0 + k as f32 * 2.0, 30.0))], egui::Modifiers::NONE, &mut v);
        }
        let steps = v / 1.0;
        assert!((steps - steps.round()).abs() < 1e-3, "{v} is a whole number");
        let after_fast = v;
        frame(&ctx, vec![egui::Event::PointerButton { pos: Pos2::new(312.0, 30.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }], egui::Modifiers::NONE, &mut v);
        assert!(after_fast > 6.0 && after_fast < 39.0, "{after_fast}");
    }
}
