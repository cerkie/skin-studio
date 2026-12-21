//! The picture being edited and the element being created, with zoom and pan.
use super::*;

/// The zoom the mouse wheel asks for over a canvas, from `z` (screen points per picture pixel): one notch is one step of the
/// zoom shown (`zoom_step`), so 100, 200, 400 and 800 % are always landed on. A trackpad's small scrolls add up to a notch.
fn wheel_zoom(ui: &Ui, z: f32) -> Option<f32> {
    let key = egui::Id::NULL.with("sk-wheel-zoom");
    // in notches: a mouse wheel reports lines (one a notch), a trackpad points (40 of them a notch, as egui counts a line)
    let dy: f32 = ui.input(|i| {
        i.raw.events.iter().filter_map(|e| match e {
            egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, .. } => Some(delta.y),
            egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, .. } => Some(delta.y / 40.0),
            egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Page, delta, .. } => Some(delta.y * 3.0),
            _ => None,
        }).sum()
    });
    if dy == 0.0 {
        return None;
    }
    let mut acc = ui.data(|d| d.get_temp::<f32>(key).unwrap_or(0.0)) + dy;
    let notches = acc.trunc();
    acc -= notches;
    ui.data_mut(|d| d.insert_temp(key, acc));
    if notches == 0.0 {
        return None;
    }
    let ppp = ui.ctx().pixels_per_point();
    let mut pct = z * ppp * 100.0;
    for _ in 0..notches.abs() as usize {
        pct = zoom_step(pct, notches > 0.0);
    }
    Some(pct / 100.0 / ppp)
}

/// The next zoom (in % of the picture's pixels on the screen) up or down: steps of 25 % from 25 to 400 %, of 50 % to 800 % and of
/// 100 % above, 5 % below 25 % (for very large pictures); a zoom between steps goes to the next step.
pub(super) fn zoom_step(pct: f32, up: bool) -> f32 {
    let grid = |p: f32| if p < 25.0 { 5.0 } else if p < 400.0 { 25.0 } else if p < 800.0 { 50.0 } else { 100.0 };
    let next = if up {
        let g = grid(pct + 0.01);
        ((pct / g + 1e-3).floor() + 1.0) * g
    } else {
        let g = grid(pct - 0.01);
        ((pct / g - 1e-3).ceil() - 1.0) * g
    };
    next.clamp(5.0, 6400.0)
}

pub(super) fn canvas(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    if ed.live_preview && ed.dir.is_some() {
        live_preview_canvas(ui, ed, h);
        return;
    }
    if ed.page == SkinPage::Sounds {
        crate::skin_sounds::sounds_canvas(ui, ed, h);
        return;
    }
    if ed.page == SkinPage::Create {
        creator_canvas(ui, ed);
        return;
    }
    let full = ui.max_rect();
    if ed.result.is_none() && ed.source.is_none() {
        if ed.dir.is_some() {
            let r = Rect::from_min_size(Pos2::new(full.right() - 108.0, full.top() + 10.0), Vec2::new(96.0, 30.0));
            if th::pill(ui, r, "sk-live-empty", "In-game", false, true, "Preview this skin (with unsaved edits and skin.ini changes) live in gameplay") {
                ed.live_preview = true;
            }
        }
        empty_canvas(ui, ed, h, full);
        return;
    }
    let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), 44.0));
    let area = Rect::from_min_max(Pos2::new(full.left(), bar.bottom()), full.max);
    let ctx = ui.ctx().clone();
    let ppp = ctx.pixels_per_point();
    let tx = h.tx.clone();
    // --- the bar over the picture
    ui.painter().rect_filled(bar, 0.0, BACKGROUND5);
    let x = std::cell::Cell::new(bar.left() + 12.0);
    let place = |w: f32| {
        let r = Rect::from_min_size(Pos2::new(x.get(), bar.top() + 7.0), Vec2::new(w, 30.0));
        x.set(x.get() + w + 6.0);
        r
    };
    let pill = |ui: &mut Ui, r: Rect, label: &str, on: bool, tip: &str| -> bool {
        th::pill(ui, r, &format!("sk-{label}"), label, on, true, tip)
    };
    // before / after / split, then the zoom and the background as menus, then Boost
    for (s, label, w, tip) in [
        (Show::After, "After", 62.0, "The picture with the edits (B or \\ to compare)"),
        (Show::Before, "Before", 62.0, "The picture as it was loaded (B or \\ to compare)"),
        (Show::Split, "Split", 58.0, "Before on the left, after on the right (S)"),
    ] {
        if pill(ui, place(w), label, ed.show == s, tip) {
            ed.show = s;
        }
    }
    x.set(x.get() + 12.0);
    let zooms: [(&str, f32); 5] = [("Fit", 0.0), ("100%", 1.0 / ppp), ("200%", 2.0 / ppp), ("400%", 4.0 / ppp), ("800%", 8.0 / ppp)];
    let zoom_now = zooms.iter().find(|(_, z)| (ed.zoom - z).abs() < 1e-3).map(|(l, _)| l.to_string()).unwrap_or_else(|| format!("{:.0}%", ed.zoom * ppp * 100.0));
    let zl = format!("Zoom: {zoom_now}");
    let zr = place(th::menu_chip_width(ui, &zl));
    let zresp = th::menu_chip(ui, zr, "sk-zoom", &zl, "How big the picture is shown (the wheel zooms too; F or 0 fits it, 1 is 100%)");
    egui::Popup::menu(&zresp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(4.0).show(|ui| {
        ui.set_width(290.0);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        for (label, z) in zooms {
            if crate::ui::menu_row(ui, label, if label == "Fit" { "F" } else if label == "100%" { "1" } else { "" }, if label == "Fit" { "Fit the picture in the window" } else { "One pixel of the picture is this many pixels of the screen" }, true) {
                ed.zoom = z;
                ed.pan = Vec2::ZERO;
                ui.close();
            }
        }
        ui.add_space(6.0);
        // going between a picture's 1x and @2x keeps it where it is on the screen: at 800% on the @2x, the 1x is shown at 1600%
        th::switch_row(ui, "sk-pair-zoom", "Same size for 1x and @2x", &mut ed.pair_zoom);
    });
    let backs: [(Bg, &str); 4] = [(Bg::Dark, "Black"), (Bg::Grey, "Gray"), (Bg::Light, "Light"), (Bg::Check, "Checker")];
    // (in a narrow window the menu goes by the colour alone, and goes when even that has no room)
    let bname = backs.iter().find(|(b, _)| *b == ed.bg).map(|(_, l)| *l).unwrap_or("Black");
    let room = |w: f32| x.get() + w <= bar.right() - 12.0;
    let bl = [format!("Background: {bname}"), bname.to_string()].into_iter().find(|l| room(th::menu_chip_width(ui, l)));
    if let Some(bl) = bl {
        let br = place(th::menu_chip_width(ui, &bl));
        let bresp = th::menu_chip(ui, br, "sk-back", &bl, "What is behind the picture");
        egui::Popup::menu(&bresp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(4.0).show(|ui| {
            ui.set_width(150.0);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for (b, label) in backs {
                if crate::ui::menu_row(ui, label, "", "What is behind the picture", true) {
                    ed.bg = b;
                    ui.close();
                }
            }
        });
    }
    x.set(x.get() + 6.0);
    if x.get() + 56.0 <= bar.right() - 12.0 && pill(ui, place(56.0), "Boost", ed.boost, "Amplify dark tones and banding on screen (does not affect saved file)") {
        ed.boost = !ed.boost;
        ed.tex = [None, None];
    }
    // the first original of the file (when it was saved over): Before shows it instead of the file as it was opened
    let original = ed.original_picture();
    if original.is_some() && x.get() + 76.0 <= bar.right() - 12.0 && pill(ui, place(76.0), "Original", ed.compare_original, "Before shows the first original of this file (kept in .skin-studio-backup), not the file as it was opened") {
        ed.compare_original = !ed.compare_original;
    }
    // the frames of an animation: step through them, the view stays where it is
    let mut go_to: Option<PathBuf> = None;
    if let Some(cur) = ed.current.clone() {
        let frames = ed.frames_of(&cur);
        if let Some(k) = frames.iter().position(|p| *p == cur).filter(|_| frames.len() > 1) {
            let label = format!("Frame {} / {}", k + 1, frames.len());
            let lw = ui.painter().layout_no_wrap(label.clone(), FontId::new(13.5, th::semibold()), CONTENT1).size().x + 12.0;
            if x.get() + 6.0 + 2.0 * 30.0 + lw + 12.0 <= bar.right() - 12.0 {
                x.set(x.get() + 6.0);
                let unfocused = ui.ctx().memory(|m| m.focused().is_none());
                let prev_k = unfocused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Comma));
                if pill(ui, place(30.0), "‹", false, "The frame before (,)") || prev_k {
                    go_to = Some(frames[(k + frames.len() - 1) % frames.len()].clone());
                }
                let lr = place(lw);
                ui.painter().text(lr.center(), Align2::CENTER_CENTER, label, FontId::new(13.5, th::semibold()), CONTENT2);
                let next_k = unfocused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Period));
                if pill(ui, place(30.0), "›", false, "The next frame (.)") || next_k {
                    go_to = Some(frames[(k + 1) % frames.len()].clone());
                }
            }
        }
    }
    if ed.dir.is_some() {
        let live_r = Rect::from_min_size(Pos2::new(bar.right() - 96.0, bar.top() + 7.0), Vec2::new(84.0, 30.0));
        if live_r.left() > x.get() + 6.0 && th::pill(ui, live_r, "sk-live-btn", "In-game", false, true, "Preview unsaved edits, skin.ini, Create and Mix live in gameplay") {
            ed.live_preview = true;
        }
    }
    if let Some(p) = go_to {
        if ui.ctx().memory(|m| m.focused().is_none()) {
            let _ = ed.open_picture(&p, Some(&tx));
        }
    }
    // --- the picture
    let Some(after) = ed.result.clone().or_else(|| ed.source.clone()) else {
        ui.painter().rect_filled(area, 0.0, BACKGROUND6);
        let f = FontId::new(16.0, th::light());
        let msg = th::fit_text(ui.painter(), "Open a skin or a picture, then pick a picture from the list", &f, area.width() - 32.0);
        ui.painter().text(area.center(), Align2::CENTER_CENTER, msg, f, LIGHT3);
        return;
    };
    let before = match original.filter(|_| ed.compare_original) {
        Some(o) => o,
        None => ed.source.clone().unwrap_or_else(|| after.clone()),
    };
    let (iw, ih) = (after.w as f32, after.h as f32);
    // Dedicated 30 px bottom status strip so the caption always has clean contrast on every background.
    let stage = Rect::from_min_max(area.min, Pos2::new(area.right(), (area.bottom() - 30.0).max(area.top() + 1.0)));
    let status_bar = Rect::from_min_max(Pos2::new(area.left(), stage.bottom()), area.max);
    let fit = ((stage.width() - 40.0) / iw).min((stage.height() - 40.0) / ih).max(0.01);
    let z = if ed.zoom == 0.0 { fit } else { ed.zoom };
    // Register canvas first, then split divider on top so the 18 px divider wins hit-testing while panning works everywhere else.
    let resp = ui.interact(stage, ui.scope_id().with("sk-canvas"), Sense::click_and_drag());
    let mut split_dragged = false;
    let sx = stage.left() + stage.width() * ed.split;
    if ed.show == Show::Split {
        let h = Rect::from_center_size(Pos2::new(sx, stage.center().y), Vec2::new(18.0, stage.height()));
        let hr = ui.interact(h, ui.scope_id().with("sk-split"), Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if hr.dragged() {
            ed.split = ((sx + hr.drag_delta().x - stage.left()) / stage.width().max(1.0)).clamp(0.02, 0.98);
            split_dragged = true;
        }
    }
    if resp.dragged() && !split_dragged {
        ed.pan += resp.drag_delta();
    }
    if resp.hovered() {
        if let Some(new) = wheel_zoom(ui, z) {
            let old = z;
            if let Some(m) = ui.input(|i| i.pointer.hover_pos()) {
                // keep the point under the pointer where it is
                let c = stage.center() + ed.pan;
                ed.pan = (m - stage.center()) - (m - c) * (new / old);
            }
            ed.zoom = new;
        }
    }
    let z = if ed.zoom == 0.0 { fit } else { ed.zoom };
    let size = Vec2::new(iw * z, ih * z);
    let rect = Rect::from_center_size(stage.center() + ed.pan, size);
    let painter = ui.painter().with_clip_rect(stage);
    match ed.bg {
        Bg::Grey => {
            painter.rect_filled(stage, 0.0, Color32::from_gray(0x80));
        }
        Bg::Dark => {
            painter.rect_filled(stage, 0.0, Color32::BLACK);
        }
        Bg::Light => {
            painter.rect_filled(stage, 0.0, Color32::from_gray(0xe6));
        }
        Bg::Check => {
            // Single repeating 2x2 NEAREST quad (2 triangles total instead of thousands of per-tile rects at 480 Hz).
            let c0 = Color32::from_rgb(0x22, 0x20, 0x29);
            let c1 = Color32::from_rgb(0x30, 0x2d, 0x3a);
            let tex = ed.check_tex.get_or_insert_with(|| {
                let ci = egui::ColorImage { size: [2, 2], source_size: Vec2::new(2.0, 2.0), pixels: vec![c0, c1, c1, c0] };
                ctx.load_texture("skin-check", ci, egui::TextureOptions::NEAREST_REPEAT)
            });
            let tile = 24.0; // 2x2 pixels = 12 pt per checker square
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(stage.width() / tile, stage.height() / tile));
            painter.image(tex.id(), stage, uv, Color32::WHITE);
        }
    }
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    let tex_after = ed.texture(&ctx, 1, &after);
    let sx = stage.left() + stage.width() * ed.split;
    match ed.show {
        Show::After => {
            painter.image(tex_after.id(), rect, uv, Color32::WHITE);
        }
        Show::Before => {
            let t = ed.texture(&ctx, 0, &before);
            let r = Rect::from_center_size(rect.center(), Vec2::new(before.w as f32 * z, before.h as f32 * z));
            painter.image(t.id(), r, uv, Color32::WHITE);
        }
        Show::Split => {
            let t = ed.texture(&ctx, 0, &before);
            let r = Rect::from_center_size(rect.center(), Vec2::new(before.w as f32 * z, before.h as f32 * z));
            ui.painter().with_clip_rect(Rect::from_min_max(stage.min, Pos2::new(sx, stage.bottom()))).image(t.id(), r, uv, Color32::WHITE);
            ui.painter().with_clip_rect(Rect::from_min_max(Pos2::new(sx, stage.top()), stage.max)).image(tex_after.id(), rect, uv, Color32::WHITE);
            painter.line_segment([Pos2::new(sx, stage.top()), Pos2::new(sx, stage.bottom())], Stroke::new(2.0, Color32::from_rgb(0xff, 0x66, 0xab)));
            painter.circle_filled(Pos2::new(sx, stage.center().y), 7.0, Color32::from_rgb(0xff, 0x66, 0xab));
            if stage.width() > 240.0 {
                let badge_font = FontId::new(12.0, th::semibold());
                for (lbl, pos, align) in [("Before", Pos2::new(stage.left() + 12.0, stage.top() + 12.0), Align2::LEFT_TOP), ("After", Pos2::new(stage.right() - 12.0, stage.top() + 12.0), Align2::RIGHT_TOP)] {
                    let g = painter.layout_no_wrap(lbl.to_string(), badge_font.clone(), CONTENT1);
                    let bsize = g.size() + Vec2::new(14.0, 6.0);
                    let brect = if align == Align2::LEFT_TOP { Rect::from_min_size(pos, bsize) } else { Rect::from_min_size(Pos2::new(pos.x - bsize.x, pos.y), bsize) };
                    painter.rect_filled(brect, CornerRadius::same(4), Color32::from_rgba_unmultiplied(0x17, 0x15, 0x1e, 185));
                    painter.galley(brect.min + Vec2::new(7.0, 3.0), g, CONTENT1);
                }
            }
        }
    }
    let border_col = if ed.bg == Bg::Light { Color32::from_black_alpha(36) } else { Color32::from_white_alpha(30) };
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, border_col), egui::StrokeKind::Outside);
    // --- bottom status strip
    ui.painter().rect_filled(status_bar, 0.0, BACKGROUND5);
    ui.painter().line_segment([status_bar.left_top(), status_bar.right_top()], Stroke::new(1.0, Color32::from_white_alpha(12)));
    let name = ed.current.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let rest = if (before.w, before.h) == (after.w, after.h) { format!("   {} × {} px   {:.0}%", after.w, after.h, z * ppp * 100.0) } else { format!("   {} × {} px  →  {} × {} px   {:.0}%", before.w, before.h, after.w, after.h, z * ppp * 100.0) } + if ed.busy { "   working..." } else { "" };
    let info_font = FontId::new(13.0, FontFamily::Proportional);
    let rest_w = ui.painter().layout_no_wrap(rest.clone(), info_font.clone(), CONTENT1).size().x;
    let name = th::fit_text(ui.painter(), &name, &info_font, (status_bar.width() - 32.0 - rest_w).max(40.0));
    ui.painter().text(Pos2::new(status_bar.left() + 16.0, status_bar.center().y), Align2::LEFT_CENTER, name + &rest, info_font, CONTENT2);
}

/// Live in-game preview inside the skin editor canvas: renders a compact top bar and leaves `area` transparent so the
/// 480 Hz wgpu gameplay preview renders directly behind it with unsaved edits / skin.ini / Create applied in-memory.
fn live_preview_canvas(ui: &mut Ui, ed: &mut SkinEditor, h: &Host) {
    let full = ui.max_rect();
    let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), 44.0));
    let area = Rect::from_min_max(Pos2::new(full.left(), bar.bottom()), full.max);
    ui.painter().rect_filled(bar, 0.0, BACKGROUND5);
    let x = std::cell::Cell::new(bar.left() + 12.0);
    let place = |w: f32| {
        let r = Rect::from_min_size(Pos2::new(x.get(), bar.top() + 7.0), Vec2::new(w, 30.0));
        x.set(x.get() + w + 6.0);
        r
    };
    if th::pill(ui, place(68.0), "sk-live-pic", "Picture", false, true, "Back to the picture / element canvas") {
        ed.live_preview = false;
    }
    let _ = th::pill(ui, place(76.0), "sk-live-on", "In-game", true, true, "Live gameplay preview with unsaved skin edits");
    x.set(x.get() + 8.0);
    if th::pill(ui, place(88.0), "sk-live-play", "Play / Pause", false, true, "Toggle playback") {
        ed.live_action = Some(LiveAction::TogglePlay);
    }
    if th::pill(ui, place(96.0), "sk-live-map", "Random map", false, true, "Load another random map (F2)") {
        ed.live_action = Some(LiveAction::NewMap);
    }
    if th::pill(ui, place(96.0), "sk-live-spin", "Next spinner", false, true, "Jump right before the next spinner") {
        ed.live_action = Some(LiveAction::NextSpinner);
    }
    x.set(x.get() + 6.0);
    if x.get() + 52.0 <= bar.right() - 12.0 && th::pill(ui, place(52.0), "sk-live-hud", "HUD", h.cfg.show_hud, true, "Show or hide judgements and HUD") {
        ed.live_action = Some(LiveAction::ToggleHud);
    }
    let note = if ed.dirty || ed.ini.dirty || ed.page == SkinPage::Create { "Live unsaved preview" } else { "Live skin preview" };
    let nf = FontId::new(12.5, th::light());
    let nw = ui.painter().layout_no_wrap(note.into(), nf.clone(), LIGHT3).size().x;
    if x.get() + nw + 16.0 <= bar.right() {
        ui.painter().text(Pos2::new(bar.right() - 14.0, bar.center().y), Align2::RIGHT_CENTER, note, nf, LIGHT3);
    }
    ed.live_viewport = Some(area);
}

fn creator_canvas(ui: &mut Ui, ed: &mut SkinEditor) {
    let full = ui.max_rect();
    let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), 44.0));
    let area = Rect::from_min_max(Pos2::new(full.left(), bar.bottom()), full.max);
    let ctx = ui.ctx().clone();
    let ppp = ctx.pixels_per_point();

    // --- top bar
    ui.painter().rect_filled(bar, 0.0, BACKGROUND5);
    let x = std::cell::Cell::new(bar.left() + 12.0);
    let place = |w: f32| {
        let r = Rect::from_min_size(Pos2::new(x.get(), bar.top() + 7.0), Vec2::new(w, 30.0));
        x.set(x.get() + w + 6.0);
        r
    };
    let pill = |ui: &mut Ui, r: Rect, label: &str, on: bool, tip: &str| -> bool {
        th::pill(ui, r, &format!("cr-p-{label}"), label, on, true, tip)
    };
    let zooms: [(&str, f32); 5] = [("Fit", 0.0), ("100%", 1.0 / ppp), ("200%", 2.0 / ppp), ("400%", 4.0 / ppp), ("800%", 8.0 / ppp)];
    let zoom_now = zooms.iter().find(|(_, z)| (ed.zoom - z).abs() < 1e-3).map(|(l, _)| l.to_string()).unwrap_or_else(|| format!("{:.0}%", ed.zoom * ppp * 100.0));
    let zl = format!("Zoom: {zoom_now}");
    let zr = place(th::menu_chip_width(ui, &zl));
    let zresp = th::menu_chip(ui, zr, "cr-zoom", &zl, "Canvas pixel zoom (scroll wheel zooms; F or 0 fits, 1 is 100%)");
    egui::Popup::menu(&zresp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(4.0).show(|ui| {
        ui.set_width(170.0);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        for (label, z) in zooms {
            if crate::ui::menu_row(ui, label, if label == "Fit" { "F" } else if label == "100%" { "1" } else { "" }, "Show at this zoom", true) {
                ed.zoom = z;
                ed.pan = Vec2::ZERO;
                ui.close();
            }
        }
    });
    let backs: [(Bg, &str); 4] = [(Bg::Dark, "Black"), (Bg::Grey, "Gray"), (Bg::Light, "Light"), (Bg::Check, "Checker")];
    let bname = backs.iter().find(|(b, _)| *b == ed.bg).map(|(_, l)| *l).unwrap_or("Black");
    let bl = [format!("Background: {bname}"), bname.to_string()].into_iter().find(|l| x.get() + th::menu_chip_width(ui, l) <= bar.right() - 12.0);
    if let Some(bl) = bl {
        let br = place(th::menu_chip_width(ui, &bl));
        let bresp = th::menu_chip(ui, br, "cr-back", &bl, "Canvas background");
        egui::Popup::menu(&bresp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(4.0).show(|ui| {
            ui.set_width(150.0);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for (b, label) in backs {
                if crate::ui::menu_row(ui, label, "", "Canvas background", true) {
                    ed.bg = b;
                    ui.close();
                }
            }
        });
    }
    x.set(x.get() + 6.0);
    if x.get() + 56.0 <= bar.right() - 12.0 && pill(ui, place(56.0), "Boost", ed.boost, "Amplify dark tones and banding on screen") {
        ed.boost = !ed.boost;
        ed.creator_tex = None;
    }
    if x.get() + 62.0 <= bar.right() - 12.0 && pill(ui, place(62.0), "Guides", ed.creator.guides, "Toggle osu! center crosshair and size guide") {
        ed.creator.guides = !ed.creator.guides;
    }
    let is_tinted_kind = ed.creator.doc.kind.is_combo_tinted();
    let combos: Vec<[u8; 3]> = if ed.ini.combos.is_empty() {
        vec![[255, 192, 0], [0, 202, 0], [18, 124, 255], [242, 24, 57]]
    } else {
        ed.ini.combos.clone()
    };
    let tint_rgb = combos[ed.creator.combo_idx % combos.len()];
    if is_tinted_kind && x.get() + 88.0 <= bar.right() - 12.0 && pill(ui, place(88.0), "Combo tint", ed.creator.combo_tint, "Preview osu! combo color multiplication without baking it into the PNG") {
        ed.creator.combo_tint = !ed.creator.combo_tint;
        ed.creator_tex = None;
    }
    if is_tinted_kind && ed.creator.combo_tint && x.get() + 28.0 <= bar.right() - 8.0 {
        let sw = Rect::from_min_size(Pos2::new(x.get() + 2.0, bar.top() + 10.0), Vec2::splat(24.0));
        let resp = ui.interact(sw, ui.scope_id().with("cr-combo-cyc"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Click to cycle combo color");
        ui.painter().rect_filled(sw, CornerRadius::same(4), Color32::from_rgb(tint_rgb[0], tint_rgb[1], tint_rgb[2]));
        ui.painter().rect_stroke(sw, CornerRadius::same(4), Stroke::new(1.5, CONTENT1), egui::StrokeKind::Inside);
        if resp.clicked() {
            ed.creator.combo_idx = (ed.creator.combo_idx + 1) % combos.len();
            ed.creator_tex = None;
        }
    }
    if ed.dir.is_some() {
        let live_r = Rect::from_min_size(Pos2::new(bar.right() - 96.0, bar.top() + 7.0), Vec2::new(84.0, 30.0));
        if live_r.left() > x.get() + 6.0 && th::pill(ui, live_r, "cr-live-btn", "In-game", false, true, "Preview this element live inside the open skin") {
            ed.live_preview = true;
        }
    }

    // --- stage & rendering (runs on a background worker so slider drags stay smooth at 480 Hz)
    let Some(img) = ed.creator.poll_rendered(&ctx) else {
        ui.painter().rect_filled(area, 0.0, BACKGROUND6);
        return;
    };
    let (iw, ih) = (img.w as f32, img.h as f32);
    let stage = Rect::from_min_max(area.min, Pos2::new(area.right(), (area.bottom() - 30.0).max(area.top() + 1.0)));
    let status_bar = Rect::from_min_max(Pos2::new(area.left(), stage.bottom()), area.max);
    let fit = ((stage.width() - 40.0) / iw).min((stage.height() - 40.0) / ih).max(0.01);
    let z0 = if ed.zoom == 0.0 { fit } else { ed.zoom };
    let resp = ui.interact(stage, ui.scope_id().with("cr-canvas"), Sense::click_and_drag());
    if resp.dragged() {
        ed.pan += resp.drag_delta();
    }
    if resp.hovered() {
        if let Some(new) = wheel_zoom(ui, z0) {
            if let Some(m) = ui.input(|i| i.pointer.hover_pos()) {
                let c = stage.center() + ed.pan;
                ed.pan = (m - stage.center()) - (m - c) * (new / z0);
            }
            ed.zoom = new;
        }
    }
    let z = if ed.zoom == 0.0 { fit } else { ed.zoom };
    let rect = Rect::from_center_size(stage.center() + ed.pan, Vec2::new(iw * z, ih * z));

    let painter = ui.painter().with_clip_rect(stage);
    match ed.bg {
        Bg::Grey => { painter.rect_filled(stage, 0.0, Color32::from_gray(0x80)); }
        Bg::Dark => { painter.rect_filled(stage, 0.0, Color32::BLACK); }
        Bg::Light => { painter.rect_filled(stage, 0.0, Color32::from_gray(0xe6)); }
        Bg::Check => {
            let c0 = Color32::from_rgb(0x22, 0x20, 0x29);
            let c1 = Color32::from_rgb(0x30, 0x2d, 0x3a);
            let tex = ed.check_tex.get_or_insert_with(|| {
                let ci = egui::ColorImage { size: [2, 2], source_size: Vec2::new(2.0, 2.0), pixels: vec![c0, c1, c1, c0] };
                ctx.load_texture("skin-check", ci, egui::TextureOptions::NEAREST_REPEAT)
            });
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(stage.width() / 24.0, stage.height() / 24.0));
            painter.image(tex.id(), stage, uv, Color32::WHITE);
        }
    }

    let apply_tint = is_tinted_kind && ed.creator.combo_tint;
    let gen_key = ed.creator.rendered_gen;
    let tex = if let Some((k, b, at, rgb, t)) = &ed.creator_tex {
        if *k == gen_key && *b == ed.boost && *at == apply_tint && (!apply_tint || *rgb == tint_rgb) {
            t.clone()
        } else {
            ed.creator_tex = None;
            let shown_img = if apply_tint { crate::element_creator::apply_preview_tint(&img, tint_rgb) } else { (*img).clone() };
            let d = make_display(&shown_img, ed.output);
            let rgba = if ed.boost { boost_rgba(&d.rgba) } else { d.rgba };
            let t = ctx.load_texture("cr-preview", egui::ColorImage::from_rgba_premultiplied(d.size, &rgba), egui::TextureOptions::NEAREST);
            ed.creator_tex = Some((gen_key, ed.boost, apply_tint, tint_rgb, t.clone()));
            t
        }
    } else {
        let shown_img = if apply_tint { crate::element_creator::apply_preview_tint(&img, tint_rgb) } else { (*img).clone() };
        let d = make_display(&shown_img, ed.output);
        let rgba = if ed.boost { boost_rgba(&d.rgba) } else { d.rgba };
        let t = ctx.load_texture("cr-preview", egui::ColorImage::from_rgba_premultiplied(d.size, &rgba), egui::TextureOptions::NEAREST);
        ed.creator_tex = Some((gen_key, ed.boost, apply_tint, tint_rgb, t.clone()));
        t
    };

    painter.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    let border_col = if ed.bg == Bg::Light { Color32::from_black_alpha(36) } else { Color32::from_white_alpha(30) };
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, border_col), egui::StrokeKind::Outside);

    // Optional osu! guides: center crosshair + exact 236 px (@2x = 118 px radius) official osu! hitcircle boundary ring
    if ed.creator.guides {
        let gc = if ed.bg == Bg::Light { Color32::from_rgba_unmultiplied(COLOR3.r(), COLOR3.g(), COLOR3.b(), 90) } else { Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 90) };
        let c = rect.center();
        painter.line_segment([Pos2::new(rect.left(), c.y), Pos2::new(rect.right(), c.y)], Stroke::new(1.0, gc));
        painter.line_segment([Pos2::new(c.x, rect.top()), Pos2::new(c.x, rect.bottom())], Stroke::new(1.0, gc));
        if matches!(ed.creator.doc.kind, engine::create::ElementKind::HitCircle | engine::create::ElementKind::HitCircleOverlay | engine::create::ElementKind::ApproachCircle | engine::create::ElementKind::SliderBall) {
            painter.circle_stroke(c, 118.0 * z, Stroke::new(1.0, gc));
        }
    }

    // --- bottom status strip
    ui.painter().rect_filled(status_bar, 0.0, BACKGROUND5);
    ui.painter().line_segment([status_bar.left_top(), status_bar.right_top()], Stroke::new(1.0, Color32::from_white_alpha(12)));
    let stem = ed.creator.doc.name.trim().to_string();
    let stem = if stem.is_empty() { ed.creator.doc.kind.file_stem() } else { stem };
    let boost_tag = if ed.boost { "   Boost on" } else { "" };
    let info = format!("{stem}@2x.png   {} × {} px  (1x: {} × {})   {:.0}%{boost_tag}", img.w, img.h, (img.w / 2).max(1), (img.h / 2).max(1), z * ppp * 100.0);
    let info_font = FontId::new(13.0, FontFamily::Proportional);
    let shown = th::fit_text(ui.painter(), &info, &info_font, (status_bar.width() - 32.0).max(40.0));
    ui.painter().text(Pos2::new(status_bar.left() + 16.0, status_bar.center().y), Align2::LEFT_CENTER, shown, info_font, CONTENT2);
}
