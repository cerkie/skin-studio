//! The settings panel: its fields, search, the tabs, and the settings and file menus.
use super::*;
use engine::settings::Settings;

/// Where a row finds its setting.
type Get<T> = fn(&mut Settings) -> &mut T;

/// A setting a text row edits: how it is shown in the box and read back from what is typed.
trait FieldValue: Sized {
    fn show(&self) -> String;
    fn parse(text: &str) -> Option<Self>;
}

impl FieldValue for f32 {
    fn show(&self) -> String {
        state::fmt_num(*self as f64)
    }
    fn parse(text: &str) -> Option<f32> {
        text.trim().parse().ok()
    }
}

impl FieldValue for usize {
    fn show(&self) -> String {
        self.to_string()
    }
    fn parse(text: &str) -> Option<usize> {
        text.trim().parse::<f64>().ok().filter(|v| *v >= 0.0).map(|v| v.round() as usize)
    }
}

/// A colour, typed as #rrggbb.
impl FieldValue for [f32; 3] {
    fn show(&self) -> String {
        let b = |v: f32| v.round().clamp(0.0, 255.0) as u8;
        format!("#{:02x}{:02x}{:02x}", b(self[0]), b(self[1]), b(self[2]))
    }
    fn parse(text: &str) -> Option<[f32; 3]> {
        state::hex_to_rgb(text).map(|c| c.map(|x| x as f32))
    }
}

/// The settings a new session starts from, for the sliders' double-click.
fn defaults() -> Settings {
    static D: std::sync::LazyLock<Settings> = std::sync::LazyLock::new(presets::startup);
    D.clone()
}

fn num<T: FieldValue>(ui: &mut Ui, st: &mut Studio, id: &str, label: &str, get: Get<T>) {
    let cur = get(&mut st.settings).show();
    let buf = st.bufs.entry(id.to_string()).or_insert_with(|| cur.clone());
    let is_color = id.ends_with("_color");
    let (resp, row_rect) = th::text_row_pad(ui, id, label, buf, if is_color { 34.0 } else { 0.0 });
    let text = buf.clone();
    if resp.changed() {
        if let Some(v) = T::parse(&text) {
            st.edit(|s| *get(s) = v);
        }
    } else if !resp.has_focus() && text != cur {
        st.bufs.insert(id.to_string(), cur.clone());
    }
    if is_color {
        let rgb = state::hex_to_rgb(&text).or_else(|| state::hex_to_rgb(&cur)).unwrap_or([255, 255, 255]);
        let sw = Rect::from_center_size(Pos2::new(row_rect.right() - 22.0, row_rect.center().y), Vec2::new(24.0, 24.0));
        if let Some(c) = swatch_picker(ui, id, sw, rgb) {
            let hex = format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
            if let Some(v) = T::parse(&hex) {
                st.edit(|s| *get(s) = v);
            }
            st.bufs.insert(id.to_string(), hex);
        }
    }
}

/// A number setting on the standard `value_slider_def` (drag, arrow keys, double-click to reset, or click-to-type).
#[allow(clippy::too_many_arguments)]
fn slider_field(ui: &mut Ui, st: &mut Studio, id: &str, label: &str, lo: f32, hi: f32, hard: (f32, f32), step: f32, display: f32, fmt: impl Fn(f32) -> String, get: Get<f32>) {
    let mut v = *get(&mut st.settings);
    let def_v = Some(*get(&mut defaults()));
    let text = fmt(v);
    if th::value_slider_def(ui, id, label, &text, &mut v, (lo, hi), hard, step, display, def_v) {
        let v = if step >= 1.0 { v.round() } else { (v * 1000.0).round() / 1000.0 };
        st.edit(|s| *get(s) = v);
        st.bufs.remove(id);
    }
}

pub(super) fn toggle(ui: &mut Ui, st: &mut Studio, id: &str, label: &str, get: Get<bool>) {
    let mut on = *get(&mut st.settings);
    if th::switch_row(ui, id, label, &mut on) {
        st.edit(|s| *get(s) = on);
        st.bufs.clear();
    }
}

/// Where a setting a search finds lives: a tab of the panel, or the toolbar's Settings menu.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Tab(Tab),
    Settings,
}

/// Every setting a search can find, and where it lives.
const SEARCHABLE: &[(Place, &str)] = {
    use Place::{Settings, Tab as T};
    &[
        (T(Tab::Animation), "Start from an effect preset"), (T(Tab::Animation), "Source image"), (T(Tab::Animation), "Custom image"), (T(Tab::Animation), "Canvas width"), (T(Tab::Animation), "Canvas height"),
        (T(Tab::Animation), "Seamless line"), (T(Tab::Animation), "Circle size CS"), (T(Tab::Animation), "Approach rate AR"), (T(Tab::Animation), "Soften"), (T(Tab::Animation), "Tightness"), (T(Tab::Animation), "Thickness"), (T(Tab::Animation), "Tile overlap"),
        (T(Tab::Timing), "Frame rate fps"), (T(Tab::Timing), "Speed"), (T(Tab::Timing), "Total duration"), (T(Tab::Timing), "Time shift"), (T(Tab::Timing), "Make the time shift the base"), (T(Tab::Timing), "Fit the speed to the window"), (T(Tab::Timing), "Appear after"), (T(Tab::Timing), "Disappear at"), (T(Tab::Timing), "Appear / disappear window"), (T(Tab::Timing), "Blank at the end"),
        (T(Tab::Timing), "Fade in"), (T(Tab::Timing), "Fade out"), (T(Tab::Timing), "Copies in a row"), (T(Tab::Timing), "Play forward and back"), (T(Tab::Timing), "Play once"),
        (T(Tab::Look), "Color keys tint"), (T(Tab::Look), "Add a color"), (T(Tab::Look), "Outline"), (T(Tab::Look), "Outline color"), (T(Tab::Look), "Drop shadow"), (T(Tab::Look), "Shadow blur"), (T(Tab::Look), "Debanding"), (T(Tab::Look), "Smooth a banded source image"),
        (T(Tab::Gameplay), "Skin"), (T(Tab::Gameplay), "Hitsounds"), (T(Tab::Gameplay), "Snaking sliders in out"), (T(Tab::Gameplay), "Hit lighting"), (T(Tab::Gameplay), "HUD & judgements"), (T(Tab::Gameplay), "Imperfect play 100 50 miss"), (T(Tab::Gameplay), "Background dim"), (T(Tab::Gameplay), "Background blur"), (T(Tab::Gameplay), "Cursor size"), (T(Tab::Gameplay), "Sound"), (T(Tab::Gameplay), "Volume"), (T(Tab::Gameplay), "Music volume"), (T(Tab::Gameplay), "Hitsound volume"), (T(Tab::Gameplay), "Music offset"), (T(Tab::Gameplay), "Automatic offset per map"),
        (Settings, "Interface size scale"), (Settings, "Reduce motion animation"),(Settings, "Prefer dedicated GPU graphics"), (Settings, "GPU-accelerated edits graphics"),
    ]
};

/// A search's query, as the settings' names are matched against it (someone who types "colour" finds the colors too).
pub(crate) fn search_query(s: &str) -> String {
    s.trim().to_lowercase().replace("colour", "color").replace("hit sound", "hitsound")
}

/// One result of a search: what was found, and where it is under it. True when it is clicked.
pub(crate) fn search_hit(ui: &mut Ui, label: &str, place: &str) -> bool {
    let w = ui.available_width() - 22.0;
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 46.0 + th::ROW_GAP), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let r = Rect::from_min_size(r.min + Vec2::new(12.0, 0.0), Vec2::new(r.width(), r.height() - th::ROW_GAP));
    let h = th::ease(ui, resp.id.with("h"), resp.hovered());
    ui.painter().rect_filled(r, CornerRadius::same(5), th::lerp_c(CONTROL, DARK3, h));
    let lf = FontId::new(15.0, FontFamily::Proportional);
    let shown = th::fit_text(ui.painter(), label, &lf, (r.width() - 20.0).max(20.0));
    ui.painter().text(r.left_center() + Vec2::new(10.0, -8.0), Align2::LEFT_CENTER, shown, lf, CONTENT1);
    ui.painter().text(r.left_center() + Vec2::new(10.0, 10.0), Align2::LEFT_CENTER, place, FontId::new(12.0, th::light()), LIGHT3);
    th::control(ui, &resp, r, 5, th::named(egui::Role::Button, true, format!("{label}, in {place}")));
    resp.clicked()
}

pub(super) fn search_results(ui: &mut Ui, st: &mut Studio) {
    let q = search_query(&st.search.text);
    th::section_header(ui, "Search");
    let mut hits = 0;
    for (place, label) in SEARCHABLE {
        if !label.to_lowercase().contains(&q) {
            continue;
        }
        hits += 1;
        let tab_name = match place {
            Place::Tab(tab) => TABS.iter().find(|(t, _)| t == tab).map(|(_, n)| *n).unwrap_or(""),
            Place::Settings => "Settings (in the toolbar)",
        };
        if search_hit(ui, label, tab_name) {
            match place {
                Place::Tab(tab) => st.tab = *tab,
                Place::Settings => st.open_settings = true,
            }
            st.search.text.clear();
        }
    }
    if hits == 0 {
        th::note(ui, &format!("No settings match “{}”. Press Escape to clear the search.", st.search.text.trim()));
    }
}

pub(super) fn tab_animation(ui: &mut Ui, st: &mut Studio) {
    let list = presets::effect_names();
    if let Some(i) = th::tipped(ui, "A ready-made animation to start from. It brings its own timing; everything after it is yours to change.", |ui| th::dropdown_row(ui, "effect", "Start from an effect", "Choose an effect...", &list)) {
        st.apply_effect(&list[i].clone());
    }
    th::subsection_header(ui, "Source");
    let sources = presets::source_names();
    let cur = st.settings.preset.clone();
    if let Some(i) = th::dropdown_row(ui, "source", "Source image", &cur, &sources) {
        st.set_source(&sources[i].clone());
    }
    if cur == "Custom image..." {
        let img = st.settings.image.clone();
        th::status_line(ui, if img.is_empty() { "No image chosen yet." } else { &img });
        if th::button_wide(ui, "Choose image…", Kind::Purple, true).clicked() {
            st.pick(PickKind::CustomImage, How::File);
        }
    }
    // the canvas follows the source picture; a custom image is where it is set by hand
    if cur == "Custom image..." || fold(ui, "canvas", "Canvas size") {
        num(ui, st, "width", "Canvas width (px)", |s| &mut s.width);
        num(ui, st, "height", "Canvas height (px)", |s| &mut s.height);
    }
    if st.settings.is_seamless() {
        th::subsection_header(ui, "Seamless line");
        // (the live view uses the playing map's CS and AR so the line always joins up; these are what gets exported)
        let export_tip = "Used for the exported images. The live view uses the playing map's, so the line always joins up there.";
        th::tipped(ui, export_tip, |ui| {
            num(ui, st, "sl_cs", "Circle size (CS)", |s| &mut s.sl_cs);
            num(ui, st, "sl_ar", "Approach rate (AR)", |s| &mut s.sl_ar);
        });
        slider_field(ui, st, "sl_soft", "Soften", 0.0, 150.0, (0.0, 1000.0), 1.0, 1.0, |v| format!("{:.0} ms", v), |s| &mut s.sl_soft);
        slider_field(ui, st, "sl_tight", "Tightness", 0.0, 1.0, (0.0, 1.0), 0.01, 100.0, |v| format!("{:.0}%", v * 100.0), |s| &mut s.sl_tight);
        slider_field(ui, st, "sl_thick", "Thickness", 1.0, 20.0, (0.5, 100.0), 0.5, 1.0, |v| format!("{v:.1} px"), |s| &mut s.sl_thick);
        slider_field(ui, st, "sl_alpha", "Opacity", 0.0, 1.0, (0.0, 1.0), 0.01, 100.0, |v| format!("{:.0}%", v * 100.0), |s| &mut s.sl_alpha);
        slider_field(ui, st, "sl_overlap", "Tile overlap", 0.0, 1.0, (0.0, 1.0), 0.01, 100.0, |v| format!("{:.0}%", v * 100.0), |s| &mut s.sl_overlap);
    }
}

/// The rows drawn since `top` (12 points in from the left, 10 from the right, as the settings rows are), for the Timing tour.
fn anchor_rows(ui: &Ui, name: &str, top: f32) {
    let r = Rect::from_min_max(Pos2::new(ui.max_rect().left() + 12.0, top), Pos2::new(ui.max_rect().right() - 10.0, ui.cursor().min.y - th::ROW_GAP));
    crate::tour::anchor_scrolled(ui, name, r);
}

pub(super) fn tab_timing(ui: &mut Ui, st: &mut Studio) {
    th::subsection_header(ui, "Speed and length");
    let top = ui.cursor().min.y;
    num(ui, st, "fps", "Frame rate (fps, at most 1000)", |s| &mut s.fps);
    duration_row(ui, st);
    anchor_rows(ui, "t-speed", top);
    let top = ui.cursor().min.y;
    num(ui, st, "shift", "Time shift (ms; - waits, + skips ahead)", |s| &mut s.shift);
    {
        let shifted = st.settings.shift.abs() >= 0.5;
        if th::button_wide(ui, "Make the time shift the base", Kind::Dark, shifted).on_hover_text("Writes the shift into the keyframes (the animation looks the same) and sets it back to 0; undo is in the Motion editor").clicked() {
            crate::motion::bake_shift(st);
        }
    }
    anchor_rows(ui, "t-shift", top);
    let top = ui.cursor().min.y;
    if th::button_wide(ui, "Set speed to fit the window", Kind::Dark, true).on_hover_text("Makes the animation exactly as long as the time between Appear after and Disappear at").clicked() {
        // the whole animation between "Appear after" and "Disappear at"
        let s = &st.settings;
        let span = if s.clamp_mode { s.disappear } else { s.disappear - s.lead };
        if span <= 0.0 {
            st.status = "Set \"Disappear at\" (later than \"Appear after\") first, then fit the speed to that window.".into();
        } else {
            let speed = (s.design_length() / span * 1000.0).round() / 1000.0;
            st.edit(|s| s.speed = speed);
            st.bufs.remove("total_duration");
        }
    }
    anchor_rows(ui, "t-fit", top);
    th::subsection_header(ui, "Window");
    let top = ui.cursor().min.y;
    num(ui, st, "lead", "Appear after (ms)", |s| &mut s.lead);
    num(ui, st, "disappear", "Disappear at (ms, 0 = never)", |s| &mut s.disappear);
    num(ui, st, "tail", "Blank at the end (ms)", |s| &mut s.tail);
    num(ui, st, "fade_in", "Fade in (ms)", |s| &mut s.fade_in);
    num(ui, st, "fade_out", "Fade out (ms)", |s| &mut s.fade_out);
    anchor_rows(ui, "t-window", top);
    let top = ui.cursor().min.y;
    let modes = ["shift".to_string(), "clamp".to_string()];
    if let Some(i) = th::dropdown_row(ui, "window_mode", "Appear / disappear window", &modes[st.settings.clamp_mode as usize], &modes) {
        st.edit(|s| s.clamp_mode = i == 1);
    }
    anchor_rows(ui, "t-mode", top);
    th::subsection_header(ui, "Repeat");
    let top = ui.cursor().min.y;
    num(ui, st, "copies", "Copies in a row", |s| &mut s.copies);
    toggle(ui, st, "pingpong", "Play forward and back", |s| &mut s.pingpong);
    toggle(ui, st, "no_loop", "Play once (pad to a point's life)", |s| &mut s.no_loop);
    anchor_rows(ui, "t-repeat", top);
}

/// The length of the animation, which is how fast it plays: typed in milliseconds, with the speed that comes to (the `speed` setting,
/// 1 = as designed) shown next to it.
fn duration_row(ui: &mut Ui, st: &mut Studio) {
    let s = &st.settings;
    let cur = format!("{}", (s.real_length() * 10.0).round() / 10.0);
    let buf = st.bufs.entry("total_duration".to_string()).or_insert_with(|| cur.clone());
    let resp = th::text_row(ui, "total_duration", &format!("Total duration (ms)  ·  {:.2}x speed", s.speed), buf);
    let text = buf.clone();
    if resp.changed() {
        if let Ok(v) = text.trim().parse::<f32>() {
            if v > 0.0 {
                let speed = (s.design_length() / v * 10000.0).round() / 10000.0;
                st.edit(|s| s.speed = speed);
            }
        }
    } else if !resp.has_focus() && text != cur {
        st.bufs.insert("total_duration".to_string(), cur);
    }
}

/// How the animation looks: its color (the tint and its color keys, which also have a lane in the motion editor), outline, shadow,
/// and the debanding of its frames.
pub(super) fn tab_look(ui: &mut Ui, st: &mut Studio) {
    th::subsection_header(ui, "Color");
    tab_color(ui, st);
    tab_finish(ui, st);
}

fn tab_color(ui: &mut Ui, st: &mut Studio) {
    let mut on = st.settings.color_on;
    if th::switch_row(ui, "color_on", "Tint the animation", &mut on) {
        st.motion.remember(&st.settings);
        st.settings.color_on = on;
        st.bufs.clear();
        st.edited();
    }
    if !on {
        return;
    }
    slider_field(ui, st, "color_strength", "Strength", 0.0, 1.0, (0.0, 1.0), 0.01, 100.0, |v| format!("{:.0}%", v * 100.0), |s| &mut s.color_strength);
    th::subsection_header(ui, "Color keys");
    let keys = st.settings.color_keys.clone();
    for (i, k) in keys.iter().enumerate() {
        color_row(ui, st, i, k);
    }
    if th::button_wide(ui, "Add a color", Kind::Dark, true).clicked() {
        st.motion.remember(&st.settings);
        state::add_color(&mut st.settings);
        st.bufs.clear();
        st.edited();
    }
}

fn color_row(ui: &mut Ui, st: &mut Studio, i: usize, k: &engine::keys::Key<[f32; 3]>) {
    let rid = ui.scope_id().with(("col", i));
    let width = ui.available_width() - 22.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 38.0 + th::ROW_GAP), Sense::hover());
    let rect = Rect::from_min_size(rect.min + Vec2::new(12.0, 0.0), Vec2::new(rect.width(), rect.height() - th::ROW_GAP));
    let row_hov = th::ease(ui, rid.with("rh"), ui.rect_contains_pointer(rect));
    ui.painter().rect_filled(rect, CornerRadius::same(5), th::lerp_c(CONTROL, DARK3, row_hov * 0.35));
    if row_hov > 0.01 {
        ui.painter().rect_stroke(rect, CornerRadius::same(5), Stroke::new(1.0, Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), (row_hov * 110.0) as u8)), egui::StrokeKind::Inside);
    }
    let hex = k.v.show();
    let rgb = state::hex_to_rgb(&hex).unwrap_or([255, 255, 255]);
    if let Some(c) = swatch_picker(ui, &format!("col{i}"), Rect::from_min_size(Pos2::new(rect.left() + 8.0, rect.top() + 8.0), Vec2::new(22.0, 22.0)), rgb) {
        st.motion.remember_coalesced(&st.settings);
        let hex = format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
        state::edit_color(&mut st.settings, i, 1, &hex);
        st.bufs.insert(format!("col:{i}:1"), hex);
        st.edited();
    }
    let cur = [state::fmt_time(k.t), hex.clone()];
    let mut x = rect.left() + 40.0;
    for (f, w) in [(0usize, 52.0f32), (1, 78.0)] {
        let key = format!("col:{i}:{f}");
        let buf = st.bufs.entry(key.clone()).or_insert_with(|| cur[f].clone());
        let r = Rect::from_min_size(Pos2::new(x, rect.top() + 9.0), Vec2::new(w, 20.0));
        let resp = th::put_free(ui, r, egui::TextEdit::singleline(buf).id(rid.with(f)).frame(egui::Frame::NONE).desired_width(w).font(FontId::new(15.0, FontFamily::Proportional)).text_color(CONTENT1).margin(egui::Margin::ZERO));
        let text = buf.clone();
        if resp.changed() {
            st.motion.remember_coalesced(&st.settings);
            state::edit_color(&mut st.settings, i, f as i32, &text);
            st.edited();
        } else if !resp.has_focus() && text != cur[f] {
            st.bufs.insert(key, cur[f].clone());
        }
        ui.painter().line_segment([Pos2::new(x + w + 4.0, rect.top() + 8.0), Pos2::new(x + w + 4.0, rect.bottom() - 8.0)], Stroke::new(1.0, DARK1));
        x += w + 10.0;
    }
    let ease = k.ease.clone();
    let er = Rect::from_min_max(Pos2::new(x, rect.top() + 5.0), Pos2::new((rect.right() - 36.0).max(x + 24.0), rect.bottom() - 5.0));
    let resp = ui.interact(er, rid.with("ease"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("Easing: {ease} (click to change)"));
    let eh = th::ease(ui, resp.id.with("h"), resp.hovered());
    if eh > 0.01 {
        ui.painter().rect_filled(er, CornerRadius::same(4), Color32::from_rgba_unmultiplied(DARK3.r(), DARK3.g(), DARK3.b(), (eh * 255.0) as u8));
    }
    let efont = FontId::new(13.5, FontFamily::Proportional);
    let shown_ease = th::fit_text(ui.painter(), &ease, &efont, (er.width() - 8.0).max(12.0));
    ui.painter().text(er.left_center() + Vec2::new(4.0, 0.0), Align2::LEFT_CENTER, shown_ease, efont, th::lerp_c(CONTENT2, CONTENT1, eh));
    th::control(ui, &resp, er, 4, th::named(egui::Role::Button, true, format!("Easing: {ease}")));
    let mut picked = None;
    egui::Popup::menu(&resp).gap(2.0).show(|ui| {
        picked = crate::motion::ease_picker(ui, &ease);
    });
    if let Some(name) = picked {
        st.motion.remember(&st.settings);
        state::edit_color(&mut st.settings, i, 2, &name);
        st.edited();
    }
    let xr = Rect::from_center_size(Pos2::new(rect.right() - 18.0, rect.center().y), Vec2::new(26.0, 26.0));
    let xresp = ui.interact(xr, rid.with("rm"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Remove this color key");
    let xh = th::ease(ui, xresp.id.with("h"), xresp.hovered());
    let c = xr.center();
    let col = th::lerp_c(LIGHT3, CONTENT1, xh);
    ui.painter().line_segment([c + Vec2::new(-5.0, -5.0), c + Vec2::new(5.0, 5.0)], Stroke::new(2.0, col));
    ui.painter().line_segment([c + Vec2::new(-5.0, 5.0), c + Vec2::new(5.0, -5.0)], Stroke::new(2.0, col));
    th::control(ui, &xresp, xr, 6, th::named(egui::Role::Button, true, "Remove this color key"));
    if xresp.clicked() {
        st.motion.remember(&st.settings);
        state::remove_color(&mut st.settings, i);
        st.bufs.clear();
        st.edited();
    }
}

fn tab_finish(ui: &mut Ui, st: &mut Studio) {
    th::subsection_header(ui, "Outline");
    toggle(ui, st, "outline_on", "Outline", |s| &mut s.outline_on);
    if st.settings.outline_on {
        slider_field(ui, st, "outline_w", "Width", 0.0, 12.0, (0.0, 64.0), 0.5, 1.0, |v| format!("{v:.1} px"), |s| &mut s.outline_w);
        num(ui, st, "outline_color", "Color (#rrggbb)", |s| &mut s.outline_color);
        slider_field(ui, st, "outline_opacity", "Opacity", 0.0, 1.0, (0.0, 1.0), 0.01, 100.0, |v| format!("{:.0}%", v * 100.0), |s| &mut s.outline_opacity);
    }
    th::subsection_header(ui, "Drop shadow");
    th::tipped(ui, "Cast by the source image alone, so it does not change with the outline.", |ui| toggle(ui, st, "shadow_on", "Drop shadow", |s| &mut s.shadow_on));
    if st.settings.shadow_on {
        slider_field(ui, st, "shadow_dx", "Offset X", -20.0, 20.0, (-200.0, 200.0), 1.0, 1.0, |v| format!("{v:+.0} px"), |s| &mut s.shadow_dx);
        slider_field(ui, st, "shadow_dy", "Offset Y", -20.0, 20.0, (-200.0, 200.0), 1.0, 1.0, |v| format!("{v:+.0} px"), |s| &mut s.shadow_dy);
        slider_field(ui, st, "shadow_blur", "Blur", 0.0, 20.0, (0.0, 100.0), 0.5, 1.0, |v| format!("{v:.1} px"), |s| &mut s.shadow_blur);
        num(ui, st, "shadow_color", "Color (#rrggbb)", |s| &mut s.shadow_color);
        slider_field(ui, st, "shadow_opacity", "Opacity", 0.0, 1.0, (0.0, 1.0), 0.01, 100.0, |v| format!("{:.0}%", v * 100.0), |s| &mut s.shadow_opacity);
    }
    th::subsection_header(ui, "Debanding");
    th::tipped(ui, "Rebuilds the gradients of a custom image that was saved in 8 bits. The animation itself is always made without banding.", |ui| toggle(ui, st, "deband_on", "Smooth a banded source image", |s| &mut s.deband_on));
}

/// How the gameplay preview looks and sounds: the skin and the hitsounds, the gameplay effects and the sound. What plays (the map, the
/// mods, CS and AR) is in the Map menu over the view, the playback speed in the transport bar, and the app's own settings (interface
/// size, GPU) in the toolbar's Settings menu.
pub(super) fn tab_gameplay(ui: &mut Ui, st: &mut Studio, sv: &SessionView, out: &mut UiOut) {
    th::subsection_header(ui, "Skin");
    // where each skin is from, as the skin editor's list shows it; the last two items browse for one that is not listed
    let plain = |l: &str| l.strip_suffix(" (osu!lazer)").unwrap_or(l).to_string();
    let browse = ["Browse for a skin (.osk)…".to_string(), "Browse for a skin folder…".to_string()];
    let listed: Vec<String> = st.skins.iter().map(|(l, _)| plain(l)).collect();
    let listed_tags: Vec<&str> = st.skins.iter().map(|(_, p)| crate::paths::skin_source(p)).collect();
    let names: Vec<String> = std::iter::once("Argon Pro".to_string()).chain(listed.iter().cloned()).chain(browse.iter().cloned()).collect();
    let tags: Vec<&str> = std::iter::once("built in").chain(listed_tags.iter().copied()).chain(["", ""]).collect();
    let cur = plain(&st.skin_label());
    let cur_tag = if st.cfg.skin == "argon" || st.cfg.skin.is_empty() { "built in" } else { crate::paths::skin_source(&st.cfg.skin) };
    if let Some(th::Picked::Item(i)) = th::dropdown_row_tagged(ui, "skin", "Skin", &cur, cur_tag, &names, &tags, None) {
        match i {
            0 => st.cfg.skin = "argon".into(),
            i if i <= st.skins.len() => st.cfg.skin = st.skins[i - 1].1.clone(),
            i if i == st.skins.len() + 1 => st.pick(PickKind::Skin, How::File),
            _ => st.pick(PickKind::Skin, How::Folder),
        }
        if i <= st.skins.len() {
            st.request_reload(Reload::SameMap);
        }
    }
    // the hitsounds: the skin's own, another skin's, or one browsed for
    let names: Vec<String> = std::iter::once("The skin's own".to_string()).chain(listed.iter().cloned()).chain(browse.iter().cloned()).collect();
    let tags: Vec<&str> = std::iter::once("").chain(listed_tags.iter().copied()).chain(["", ""]).collect();
    let (cur, cur_tag) = if st.cfg.sound_skin.is_empty() {
        ("The skin's own".to_string(), "")
    } else {
        let shown = st.skins.iter().find(|(_, p)| *p == st.cfg.sound_skin).map(|(l, _)| plain(l)).unwrap_or_else(|| crate::studio::label(&st.cfg.sound_skin));
        (shown, crate::paths::skin_source(&st.cfg.sound_skin))
    };
    let hit_tip = "Where the hitsounds come from. Argon Pro has none of its own, so with it the game's default hitsounds play.";
    if let Some(th::Picked::Item(i)) = th::tipped(ui, hit_tip, |ui| th::dropdown_row_tagged(ui, "sound_skin", "Hitsounds", &cur, cur_tag, &names, &tags, None)) {
        match i {
            0 => st.cfg.sound_skin = String::new(),
            i if i <= st.skins.len() => st.cfg.sound_skin = st.skins[i - 1].1.clone(),
            i if i == st.skins.len() + 1 => st.pick(PickKind::SoundSkin, How::File),
            _ => st.pick(PickKind::SoundSkin, How::Folder),
        }
        if i <= st.skins.len() {
            st.request_reload(Reload::SameMap);
        }
    }
    th::subsection_header(ui, "Gameplay");
    let (mut si, mut so) = (st.cfg.snake_in, st.cfg.snake_out);
    let c1 = th::switch_row(ui, "snake_in", "Snaking in sliders", &mut si);
    let c2 = th::switch_row(ui, "snake_out", "Snaking out sliders", &mut so);
    if c1 || c2 {
        st.cfg.snake_in = si;
        st.cfg.snake_out = so;
        out.snaking = Some((si, so));
    }
    let mut hl = st.cfg.hit_lighting;
    if th::switch_row(ui, "hitlight", "Hit lighting", &mut hl) {
        st.cfg.hit_lighting = hl;
        out.hit_lighting = Some(hl);
    }
    let (mut hud, mut imp) = (st.cfg.show_hud, st.cfg.imperfect_play);
    let h1 = th::tipped(ui, "Shows the skin's hit judgements (300, 100, 50, miss), combo, score, accuracy, and health bar.", |ui| th::switch_row(ui, "show_hud", "HUD & judgements", &mut hud));
    let h2 = hud && th::tipped(ui, "Mixes in 100s, 50s, and misses with combo breaks and health drops so you can inspect every judgement sprite.", |ui| th::switch_row(ui, "imperfect_play", "Imperfect play (100 / 50 / miss)", &mut imp));
    if h1 || h2 {
        st.cfg.show_hud = hud;
        st.cfg.imperfect_play = imp;
        out.hud = Some((hud, imp));
    }
    let mut dim = st.cfg.bg_dim;
    if th::tipped(ui, "How dark the map background is behind the playfield (100% is solid black).", |ui| th::value_slider_def(ui, "bg_dim", "Background dim", &format!("{:.0}%", dim * 100.0), &mut dim, (0.0, 1.0), (0.0, 1.0), 0.01, 100.0, Some(1.0))) {
        st.cfg.bg_dim = dim;
        out.bg_dim = Some(dim);
    }
    let mut blur = st.cfg.bg_blur;
    if th::tipped(ui, "Blur applied to the map background behind the playfield, like osu!lazer's background blur.", |ui| th::value_slider_def(ui, "bg_blur", "Background blur", &format!("{:.0}%", blur * 100.0), &mut blur, (0.0, 1.0), (0.0, 1.0), 0.01, 100.0, Some(0.0))) {
        st.cfg.bg_blur = blur;
        out.bg_blur = Some(blur);
    }
    let mut c = st.cfg.cursor_scale;
    if th::value_slider_def(ui, "cursor", "Cursor size", &format!("{:.0}%", st.cfg.cursor_scale * 100.0), &mut c, (0.5, 2.0), (0.3, 3.0), 0.01, 100.0, Some(1.0)) {
        st.cfg.cursor_scale = c;
        out.cursor = Some(c);
    }
    th::tipped(ui, "Keys: Space pauses (so does a click on the view), Left and Right seek 5 s, , and . step 5 ms (Shift: 1 ms; hold to rewind/play), N jumps to next spinner, Up and Down change volume, F2 plays a random map.", |ui| th::subsection_header(ui, "Sound"));
    let mut on = !st.cfg.muted;
    if th::tipped(ui, "Off until you turn it on.", |ui| th::switch_row(ui, "sound", "Sound", &mut on)) {
        st.cfg.muted = !on;
        out.volume = Some(st.effective_volume());
    }
    let mut v = st.cfg.volume;
    if th::tipped(ui, "Up and Down change it from anywhere.", |ui| th::value_slider_def(ui, "volume", "Volume", &format!("{:.0}%", st.cfg.volume * 100.0), &mut v, (0.0, 1.0), (0.0, 1.0), 0.01, 100.0, Some(0.10))) {
        st.cfg.volume = v;
        st.cfg.muted = v <= 0.0;
        out.volume = Some(st.effective_volume());
    }
    // the music and the hitsounds against each other, both under the volume
    let (mut mv, mut hv) = (st.cfg.music_volume, st.cfg.hit_volume);
    let m1 = th::value_slider_def(ui, "music_volume", "Music volume", &format!("{:.0}%", mv * 100.0), &mut mv, (0.0, 1.0), (0.0, 1.0), 0.01, 100.0, Some(1.0));
    let m2 = th::value_slider_def(ui, "hit_volume", "Hitsound volume", &format!("{:.0}%", hv * 100.0), &mut hv, (0.0, 1.0), (0.0, 1.0), 0.01, 100.0, Some(1.0));
    if m1 || m2 {
        st.cfg.music_volume = mv;
        st.cfg.hit_volume = hv;
        out.mix = Some(st.mix());
    }
    // the music offset, in whole milliseconds: Shift while dragging is ten times slower, the arrow keys over it move 1 ms, a click on the number types one
    let mut off = st.cfg.offset_ms.round();
    let off_text = if off == 0.0 { "0 ms".to_string() } else { format!("{off:+.0} ms") };
    let off_tip = if st.cfg.auto_offset {
        "Moves the song against the map (+ plays it later); hitsounds stay on the objects. The automatic offset lines each song up by itself, so this is only a nudge to taste: 0 plays it as measured."
    } else {
        "Moves the song against the map (+ plays it later); hitsounds stay on the objects. The clock is put together as osu!lazer's is (its fixed Windows offset, the map's online offset and your own offset of it in lazer), so this is the same as lazer's Audio offset."
    };
    if th::tipped(ui, off_tip, |ui| th::value_slider_def(ui, "offset_ms", "Music offset", &off_text, &mut off, (-75.0, 75.0), (-1000.0, 1000.0), 1.0, 1.0, Some(0.0))) {
        st.cfg.offset_ms = off;
        out.offset = Some(off);
    }
    if let Some(m) = sv.map_offset.filter(|m| m.abs() >= 0.5 && !st.cfg.auto_offset) {
        th::status_line(ui, &format!("This map's offsets in osu!lazer add {m:+.0} ms."));
    }
    // the offset of each map worked out from its music, on top of the music offset (the map is loaded again so it starts listening)
    let mut auto = st.cfg.auto_offset;
    let auto_tip = "Experimental. Lines each map's song up with its objects by itself, for each timing section, so the hitsounds land on its beats; the music offset then only nudges it. Off, maps are timed exactly as in osu!lazer and the music offset is lazer's Audio offset.";
    if th::tipped(ui, auto_tip, |ui| th::switch_row(ui, "auto_offset", "Automatic offset per map", &mut auto)) {
        st.cfg.auto_offset = auto;
        st.request_reload(Reload::SameMap);
    }
    if st.cfg.auto_offset {
        th::status_line(ui, sv.auto_offset.as_deref().unwrap_or("Starts with the next map that loads."));
    }
}

/// The app's own settings, for both halves of it: the interface size and the GPU. A menu from the toolbar's Settings button.
pub(super) fn settings_menu(ui: &mut Ui, st: &mut Studio) {
    let resp = th::button(ui, "Settings", Kind::Ghost, true).on_hover_text("Interface size and GPU");
    // (a search result opens it; otherwise the button toggles it as any menu: replacing the menu's own command with nothing would
    // leave it shut)
    let open = if std::mem::take(&mut st.open_settings) { Some(egui::SetOpenCommand::Bool(true)) } else { resp.clicked().then_some(egui::SetOpenCommand::Toggle) };
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(6.0).open_memory(open).show(|ui| {
        ui.set_width(400.0);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        th::subsection_header(ui, "Interface");
        // a slider from 50% to 200% in steps of 10%; the size changes when it is let go (the slider is part of the interface, so it
        // would move under the pointer while it is dragged)
        let shown = st.ui_pending.unwrap_or(st.ui_now);
        let mut v = shown.clamp(0.5, 2.0);
        let text = format!("{}%", (shown * 100.0).round() as i32);
        if th::tipped(ui, "Ctrl + and Ctrl - change it from anywhere; Ctrl 0 goes back to 100%.", |ui| th::value_slider_def(ui, "ui_scale", "Interface size", &text, &mut v, (0.5, 2.0), (0.5, 2.0), 0.1, 100.0, Some(1.0))) {
            st.ui_pending = Some(v);
        }
        if st.ui_pending.is_some() && !ui.input(|i| i.pointer.any_down()) {
            if let Some(x) = st.ui_pending.take() {
                st.cfg.ui_scale = x;
            }
        }
        let mut calm = st.cfg.reduce_motion;
        if th::tipped(ui, "Panels appear without sliding and the logo does not hop. Fades stay.", |ui| th::switch_row(ui, "reduce_motion", "Reduce motion", &mut calm)) {
            st.cfg.reduce_motion = calm;
            th::set_reduce_motion(calm);
        }
        th::subsection_header(ui, "GPU");
        // (the graphics are set up once, when the app starts)
        let mut fast = st.cfg.high_performance_gpu;
        if th::tipped(ui, "On laptops with two GPUs, use the dedicated one. Applies after a restart.", |ui| th::switch_row(ui, "gpu_power", "Prefer dedicated GPU", &mut fast)) {
            st.cfg.high_performance_gpu = fast;
        }
        let mut edits = st.cfg.gpu_edits;
        if th::tipped(ui, "Blur, sharpen, deband, denoise and anti-alias run on the GPU. Off, the CPU does them.", |ui| th::switch_row(ui, "gpu_edits", "GPU-accelerated edits", &mut edits)) {
            st.cfg.gpu_edits = edits;
            engine::gpu::set_allowed(edits);
        }
        let edits_on = match engine::gpu::found() {
            Some(Some(n)) if st.cfg.gpu_edits => format!(" Edits run on {n}."),
            Some(None) if st.cfg.gpu_edits => " Edits run on the CPU (no GPU with compute shaders was found).".into(),
            _ if !st.cfg.gpu_edits => " Edits run on the CPU.".into(),
            _ => String::new(),
        };
        if !st.gpu_info.is_empty() {
            th::status_line(ui, &format!("{}{edits_on}", st.gpu_info));
        }
        ui.add_space(8.0);
    });
}

/// A row that folds the settings under it away (folded at first); returns whether it is open.
pub(super) fn fold(ui: &mut Ui, id: &str, label: &str) -> bool {
    fold_default(ui, id, label, false)
}

/// A collapsible row whose initial open state follows `default_open` (or stays open when `default_open` turns true).
pub(super) fn fold_default(ui: &mut Ui, id: &str, label: &str, default_open: bool) -> bool {
    let key = egui::Id::NULL.with(("fold", id));
    let mut open = ui.data(|d| d.get_temp::<bool>(key).unwrap_or(default_open));
    if default_open && !open {
        open = true;
    }
    let w = ui.available_width() - 22.0;
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0 + th::ROW_GAP), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let r = Rect::from_min_size(r.min + Vec2::new(12.0, 0.0), Vec2::new(r.width(), r.height() - th::ROW_GAP));
    let h = th::ease(ui, resp.id.with("h"), resp.hovered());
    if h > 0.01 {
        ui.painter().rect_filled(r, CornerRadius::same(5), Color32::from_white_alpha((h * 14.0) as u8));
    }
    let t = th::ease(ui, resp.id.with("open"), open);
    let c = Pos2::new(r.left() + 16.0, r.center().y);
    // the chevron turns from pointing right to pointing down
    let closed = [Vec2::new(-2.5, -5.0), Vec2::new(2.5, 0.0), Vec2::new(-2.5, 5.0)];
    let opened = [Vec2::new(-5.0, -2.5), Vec2::new(0.0, 2.5), Vec2::new(5.0, -2.5)];
    let pts = (0..3).map(|i| c + closed[i] + (opened[i] - closed[i]) * t).collect();
    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.8, CONTENT2)));
    ui.painter().text(Pos2::new(r.left() + 32.0, r.center().y), Align2::LEFT_CENTER, label, FontId::new(15.0, FontFamily::Proportional), th::lerp_c(CONTENT2, CONTENT1, h));
    th::control(ui, &resp, r, 5, egui::WidgetInfo::selected(egui::Role::Button, true, open, label));
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(key, open));
    }
    open
}

/// New, Open and Save in one menu, with a dot on it while there are unsaved changes.
pub(super) fn file_menu(ui: &mut Ui, st: &mut Studio) {
    let resp = th::button(ui, "File", Kind::Ghost, true);
    if st.dirty {
        let d = Pos2::new(resp.rect.right() - 7.0, resp.rect.top() + 8.0);
        ui.painter().circle_filled(d, 3.5, Color32::from_rgb(0xff, 0xad, 0x4d));
    }
    // the file that is open (the toolbar leaves its path out when it has no room for it)
    let mut tip: Vec<String> = st.path.iter().map(|p| p.display().to_string()).collect();
    if st.dirty {
        tip.push("Unsaved changes".into());
    }
    let resp = if tip.is_empty() { resp } else { resp.on_hover_text(tip.join("\n")) };
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(6.0).show(|ui| {
        ui.set_width(400.0);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        if menu_row(ui, "New", "", "Start again from the default animation", true) {
            if st.dirty {
                st.confirm = Some(crate::studio::PendingConfirm::NewSettings);
            } else {
                st.new_settings();
            }
            ui.close();
        }
        if menu_row(ui, "Open…", "", "Open a saved settings file", true) {
            if st.dirty {
                st.confirm = Some(crate::studio::PendingConfirm::OpenSettings);
            } else {
                st.pick(PickKind::OpenSettings, How::File);
            }
            ui.close();
        }
        if menu_row(ui, "Save", "Ctrl+S", "Save the settings", true) {
            st.save();
            ui.close();
        }
        if menu_row(ui, "Save as…", "Ctrl+Shift+S", "Save the settings to a new file", true) {
            st.save_as();
            ui.close();
        }
        ui.add_space(6.0);
        let line = ui.cursor().top();
        ui.painter().line_segment([Pos2::new(ui.max_rect().left() + 6.0, line), Pos2::new(ui.max_rect().right() - 6.0, line)], Stroke::new(1.0, Color32::from_white_alpha(18)));
        ui.add_space(6.0);
        // as tall as the window leaves room for (the menu's own height is last frame's, so without a minimum an opened section got 64 points)
        let room = (ui.ctx().content_rect().bottom() - ui.cursor().top() - 24.0).clamp(160.0, 640.0);
        egui::ScrollArea::vertical().max_height(room).min_scrolled_height(room).show(ui, |ui| {
            if fold(ui, "export-history", &format!("History ({} saved)", st.history.len())) {
                tab_history(ui, st);
            }
            if fold(ui, "export-import", "Import from existing images") {
                tab_import(ui, st);
            }
            ui.add_space(6.0);
        });
    });
}

/// A line of a menu: its label, a shortcut on the right, and a tip (greyed out and not clickable when it cannot be done now).
pub(crate) fn menu_row(ui: &mut Ui, label: &str, keys: &str, tip: &str, enabled: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    let resp = resp.on_hover_text(tip);
    if resp.hovered() && enabled {
        ui.painter().rect_filled(r, CornerRadius::same(4), DARK3);
    }
    ui.painter().text(r.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, label, FontId::new(15.0, FontFamily::Proportional), if enabled { CONTENT1 } else { LIGHT3 });
    if !keys.is_empty() {
        ui.painter().text(r.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, keys, FontId::new(13.0, th::light()), LIGHT3);
    }
    th::control(ui, &resp, r, 4, th::named(egui::Role::MenuItem, enabled, label));
    resp.clicked() && enabled
}

/// "Export" on the right edge of the toolbar: followpoint images in Followpoints mode, or the open skin as an .osk in Skin editor mode.
pub(super) fn export_buttons(ui: &mut Ui, st: &mut Studio) {
    if st.mode == Mode::Skin {
        let has_dir = st.skin_ed.dir.is_some();
        if th::button(ui, "Export", Kind::Accent, has_dir).on_hover_text("Export the skin as an .osk").clicked() {
            st.export_skin();
        }
    } else if th::button(ui, "Export", Kind::Accent, true).on_hover_text("Export the followpoint images: choose the sizes and the folder").clicked() {
        st.export();
    }
}

fn tab_history(ui: &mut Ui, st: &mut Studio) {
    if th::button_wide(ui, "Save the current settings to history", Kind::Purple, true).on_hover_text("Every save and export is remembered too, so the settings behind a set of images are never lost.").clicked() {
        st.add_history();
    }
    let items = st.history.clone();
    for h in items {
        let width = ui.available_width() - 22.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 56.0 + th::ROW_GAP), Sense::hover());
        let rect = Rect::from_min_size(rect.min + Vec2::new(12.0, 0.0), Vec2::new(rect.width(), rect.height() - th::ROW_GAP));
        ui.painter().rect_filled(rect, CornerRadius::same(5), CONTROL);
        // the name stops where the buttons begin (the whole of it is in the tip)
        let name_font = FontId::new(15.0, th::semibold());
        let name = th::fit_text(ui.painter(), &h.name, &name_font, rect.right() - 92.0 - 32.0 - rect.left() - 18.0);
        let cut = name != h.name;
        ui.painter().text(rect.min + Vec2::new(9.0, 9.0), Align2::LEFT_TOP, name, name_font, CONTENT1);
        if cut {
            let tip = Rect::from_min_max(rect.min, Pos2::new(rect.right() - 92.0 - 32.0, rect.min.y + 30.0));
            ui.interact(tip, ui.scope_id().with(("histname", &h.name, &h.when)), Sense::hover()).on_hover_text(&h.name);
        }
        ui.painter().text(rect.min + Vec2::new(9.0, 31.0), Align2::LEFT_TOP, &h.when, FontId::new(13.0, th::light()), CONTENT2);
        let load = Rect::from_center_size(Pos2::new(rect.right() - 92.0, rect.center().y), Vec2::new(64.0, 30.0));
        let del = Rect::from_center_size(Pos2::new(rect.right() - 30.0, rect.center().y), Vec2::new(54.0, 30.0));
        let armed = st.hist_confirm.as_ref().is_some_and(|(id, at)| id == &h.id && at.elapsed().as_secs_f32() < 3.0);
        if st.hist_confirm.as_ref().is_some_and(|(_, at)| at.elapsed().as_secs_f32() >= 3.0) {
            st.hist_confirm = None;
        }
        for (r, label, base, which) in [
            (load, "Load", COLOR3, 0),
            (del, if armed { "Sure?" } else { "Delete" }, if armed { PINK3 } else { DARK2 }, 1),
        ] {
            let resp = ui.interact(r, ui.scope_id().with((&h.id, which)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let hov = th::ease(ui, resp.id.with("h"), resp.hovered());
            ui.painter().rect_filled(r, CornerRadius::same(5), th::lerp_c(base, th::lighten(base, 0.2), hov));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::new(13.0, th::semibold()), CONTENT1);
            th::control(ui, &resp, r, 5, th::named(egui::Role::Button, true, label));
            if resp.clicked() {
                if which == 0 {
                    st.hist_confirm = None;
                    st.load_history(&h.id);
                } else if armed {
                    st.hist_confirm = None;
                    st.delete_history(&h.id);
                } else {
                    st.hist_confirm = Some((h.id.clone(), std::time::Instant::now()));
                }
            }
        }
    }
}

fn tab_import(ui: &mut Ui, st: &mut Studio) {
    th::status_line(ui, if st.import.folder.is_empty() { "No folder chosen yet." } else { &st.import.folder });
    if th::button_wide(ui, "Choose the folder…", Kind::Purple, true).on_hover_text("A folder of followpoint-N.png files from any skin: the settings that most likely made them are worked out.").clicked() {
        st.pick(PickKind::ImportDir, How::Folder);
    }
    let mut fps = std::mem::take(&mut st.import.fps);
    th::text_row(ui, "import_fps", "Frame rate (leave empty to work it out)", &mut fps);
    st.import.fps = fps;
    if th::button_wide(ui, "Analyze", Kind::Pink, !st.import.folder.is_empty() && !st.import.running).clicked() {
        st.run_import();
    }
    if !st.import.report.is_empty() {
        let r = st.import.report.clone();
        th::note(ui, &r);
    }
    if th::button_wide(ui, "Use these settings in the editor", Kind::Purple, st.import.result.is_some()).clicked() {
        st.use_import();
    }
}
