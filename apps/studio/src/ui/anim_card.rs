//! The animation card: the followpoint animation played on its own, with its zoom.
use super::*;

const CARD_HEADER: f32 = 40.0;
const ANIM_ZOOMS: [f32; 10] = [0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 6.0, 8.0];

pub(super) fn next_anim_zoom(k: f32, up: bool, fit: f32) -> f32 {
    if up {
        ANIM_ZOOMS.iter().copied().find(|z| *z > k + 0.01 && *z <= fit + 0.01).unwrap_or(k)
    } else {
        ANIM_ZOOMS.iter().rev().copied().find(|z| *z < k - 0.01).unwrap_or(ANIM_ZOOMS[0])
    }
}

/// Stable canvas dimensions for the animation preview card: uses the configured canvas width/height (so toggling outline or
/// drop shadow does not abruptly resize the dock column), or the frame bounds for Seamless Line.
fn card_base_dims(st: &Studio) -> (usize, usize) {
    let (mw, mh) = st.frames.iter().flatten().fold((1usize, 1usize), |a, f| (a.0.max(f.w), a.1.max(f.h)));
    if st.settings.is_seamless() {
        return (mw, mh);
    }
    let (cw, ch) = (st.settings.width, st.settings.height);
    let scale = if st.settings.hires { 2 } else { 1 };
    if cw > 0 && ch > 0 {
        (cw * scale, ch * scale)
    } else {
        (mw, mh)
    }
}

/// How many screen pixels each pixel of the animation gets, as `(now, max_zoom)` from `ANIM_ZOOMS`.
/// All zoom steps up to 800% are available; the card's outer box clamps cleanly to `anim_limit`.
pub(super) fn card_scale(st: &Studio) -> (f32, f32) {
    let max_z = ANIM_ZOOMS[ANIM_ZOOMS.len() - 1];
    let k = st.anim.zoom.clamp(ANIM_ZOOMS[0], max_z);
    (k, max_z)
}

/// The least width the preview column needs for its controls (the play button, the frame counter, the speed button), in points.
pub(crate) fn card_min_width(st: &Studio) -> f32 {
    let digits = |v: usize| v.to_string().len() as f32;
    let chars = 2.0 * digits(st.frames.len()) + digits(st.fps.round() as usize) + 10.0;
    (12.0 + 38.0 + 12.0 + chars * 6.9 + 10.0 + 52.0 + 12.0).max(260.0)
}

/// The size of the animation card: the configured canvas at its zoom, clamped to `anim_limit` and at least `card_min_width`.
pub(crate) fn anim_card_size(ctx: &egui::Context, st: &Studio) -> Vec2 {
    let (bw, bh) = card_base_dims(st);
    let ppp = ctx.pixels_per_point();
    let k = card_scale(st).0;
    let (iw, ih) = (bw as f32 * k / ppp, bh as f32 * k / ppp);
    let max_w = st.anim.limit.0.max(card_min_width(st));
    let max_h = st.anim.limit.1.max(CARD_HEADER + 40.0 + 90.0);
    Vec2::new((iw + 16.0).clamp(card_min_width(st), max_w), (CARD_HEADER + ih + 90.0).min(max_h))
}

/// The animation playing in a card: a title with its size and fold buttons, the frames, a scrub bar, and play, frame count and speed.
pub(crate) fn anim_card(ctx: &egui::Context, ui: &mut Ui, st: &mut Studio, origin: Pos2) {
    let n = st.frames.len();
    let (mw, mh) = st.frames.iter().flatten().fold((1usize, 1usize), |a, f| (a.0.max(f.w), a.1.max(f.h)));
    let now = std::time::Instant::now();
    let dt = now.duration_since(st.anim.last).as_secs_f32() * 1000.0;
    st.anim.last = now;
    if st.anim.playing && !st.anim.scrub {
        st.anim.pos += dt.min(100.0) * st.anim.speed;
        ctx.request_repaint();
    }
    let loop_ms = if n > 0 { n as f32 * 1000.0 / st.fps.max(1.0) } else { 1.0 };
    st.anim.pos = st.anim.pos.rem_euclid(loop_ms);
    let idx = if n > 0 { ((st.anim.pos * st.fps / 1000.0) as usize).min(n - 1) } else { 0 };
    if st.anim.tex.is_none() || st.anim.idx != idx || st.anim.gen != st.atlas_gen {
        let bg = [0x18, 0x17, 0x1c, 255];
        let mut px = vec![0u8; mw * mh * 4];
        for p in px.chunks_mut(4) {
            p.copy_from_slice(&bg);
        }
        if let Some(Some(f)) = st.frames.get(idx) {
            let (ox, oy) = ((mw - f.w) / 2, (mh - f.h) / 2);
            for y in 0..f.h {
                for x in 0..f.w {
                    let q = f.px[y * f.w + x];
                    let o = ((oy + y) * mw + ox + x) * 4;
                    for k in 0..3 {
                        px[o + k] = (q[k] * 255.0 + px[o + k] as f32 * (1.0 - q[3])).min(255.0) as u8;
                    }
                }
            }
        }
        let img = egui::ColorImage::from_rgba_unmultiplied([mw, mh], &px);
        match &mut st.anim.tex {
            // written in place: a whole new image makes a new texture on the GPU, for every frame of the animation
            Some(tex) if tex.size() == [mw, mh] => tex.set_partial([0, 0], img, egui::TextureOptions::NEAREST),
            Some(tex) => tex.set(img, egui::TextureOptions::NEAREST),
            None => st.anim.tex = Some(ctx.load_texture("anim", img, egui::TextureOptions::NEAREST)),
        }
        st.anim.idx = idx;
        st.anim.gen = st.atlas_gen;
    }
    let Some(tex) = st.anim.tex.clone() else { return };
    // Size the card from the stable base canvas, while drawing the actual (possibly outline/shadow-padded) frame centered inside it.
    let (bw, bh) = card_base_dims(st);
    let ppp = ctx.pixels_per_point();
    let (k, k_fit) = card_scale(st);
    let (box_w, box_h) = (bw as f32 * k / ppp, bh as f32 * k / ppp);
    let (iw, ih) = (mw as f32 * k / ppp, mh as f32 * k / ppp);
    // (the dock paints the column behind it: no card of its own)
    let card = Rect::from_min_size(origin, anim_card_size(ctx, st));
    let w = card.width();
    ui.painter().text(card.min + Vec2::new(8.0, CARD_HEADER * 0.5), Align2::LEFT_CENTER, "Preview", FontId::new(15.0, th::semibold()), CONTENT2);
    let btn = |ui: &mut Ui, id: &str, right: f32, enabled: bool, draw: &dyn Fn(&egui::Painter, Pos2, Color32), tip: &str| -> bool {
        let r = Rect::from_center_size(Pos2::new(card.right() - right, card.top() + CARD_HEADER * 0.5), Vec2::new(30.0, 28.0));
        let mut resp = ui.interact(r, ui.scope_id().with(id), Sense::click()).on_hover_text(tip);
        if enabled {
            resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        let hov = th::ease(ui, resp.id.with("h"), resp.hovered() && enabled);
        if hov > 0.01 {
            ui.painter().rect_filled(r, CornerRadius::same(5), Color32::from_rgba_unmultiplied(DARK2.r(), DARK2.g(), DARK2.b(), (hov * 255.0) as u8));
        }
        draw(ui.painter(), r.center(), if !enabled { Color32::from_white_alpha(40) } else { th::lerp_c(LIGHT1, CONTENT1, hov) });
        enabled && resp.clicked()
    };
    let next_up = next_anim_zoom(k, true, k_fit);
    let next_dn = next_anim_zoom(k, false, k_fit);
    if btn(ui, "animbigger", 22.0, next_up > k + 0.01, &|p, c, col| {
        p.line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(5.0, 0.0)], Stroke::new(2.0, col));
        p.line_segment([c + Vec2::new(0.0, -5.0), c + Vec2::new(0.0, 5.0)], Stroke::new(2.0, col));
    }, &if next_up > k + 0.01 { format!("Show the animation larger ({}%)", (next_up * 100.0).round() as i32) } else { "Maximum zoom (800%)".to_string() }) {
        st.anim.zoom = next_up;
        st.cfg.anim_zoom = next_up;
    }
    ui.painter().text(Pos2::new(card.right() - 62.0, card.top() + CARD_HEADER * 0.5), Align2::CENTER_CENTER, format!("{}%", (k * 100.0).round() as i32), FontId::new(13.0, th::semibold()), LIGHT1);
    if btn(ui, "animsmaller", 102.0, next_dn < k - 0.01, &|p, c, col| {
        p.line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(5.0, 0.0)], Stroke::new(2.0, col));
    }, &if next_dn < k - 0.01 { format!("Show the animation smaller ({}%)", (next_dn * 100.0).round() as i32) } else { "Smallest zoom".to_string() }) {
        st.anim.zoom = next_dn;
        st.cfg.anim_zoom = next_dn;
    }
    // Snap preview box edges to exact physical pixels and draw the 1-physical-pixel border in screen space
    // so fractional zooms (150%, 75%) stay crisp and uniform and outline/shadow never clips the border.
    let snap = |v: f32| (v * ppp).round() / ppp;
    let stage_h = (card.height() - CARD_HEADER - 90.0).max(1.0);
    let stage = Rect::from_min_size(Pos2::new(card.left() + 8.0, card.top() + CARD_HEADER), Vec2::new((w - 16.0).max(1.0), stage_h));
    let raw_box = Rect::from_center_size(stage.center(), Vec2::new(box_w.min(stage.width()), box_h.min(stage.height())));
    let box_rect = Rect::from_min_max(Pos2::new(snap(raw_box.min.x), snap(raw_box.min.y)), Pos2::new(snap(raw_box.max.x), snap(raw_box.max.y)));
    ui.painter().rect_filled(box_rect, CornerRadius::ZERO, Color32::from_rgb(0x18, 0x17, 0x1c));
    let fit = Rect::from_center_size(box_rect.center(), Vec2::new(iw, ih));
    let fit = Rect::from_min_size(Pos2::new(snap(fit.min.x), snap(fit.min.y)), fit.size());
    ui.painter().with_clip_rect(box_rect).image(tex.id(), fit, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    ui.painter().rect_stroke(box_rect, CornerRadius::ZERO, Stroke::new(1.0 / ppp, Color32::from_rgb(0x50, 0x47, 0x6b)), egui::StrokeKind::Inside);
    // a scrub bar over the frames of the animation
    let bar = Rect::from_min_size(Pos2::new(card.left() + 12.0, card.bottom() - 82.0), Vec2::new(w - 24.0, 24.0));
    let sresp = ui.interact(bar, ui.scope_id().with("animseek"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let sheld = sresp.is_pointer_button_down_on();
    st.anim.scrub = sheld;
    if let Some(x) = held_x(ui, &sresp) {
        st.anim.pos = bar_frac(bar, x).min(0.999) * loop_ms;
    }
    th::mini_track(ui, "animseek", bar, st.anim.pos / loop_ms, sresp.hovered() || sheld);
    if sheld {
        let fx = th::track_x(bar, st.anim.pos / loop_ms);
        bubble(ui, Pos2::new(fx, bar.top() - 4.0), &format!("{} ms", st.anim.pos.round() as i32));
    }
    // play / pause (a round button), the frame count, and the speed
    let ctrl = Rect::from_min_size(Pos2::new(card.left() + 12.0, card.bottom() - 48.0), Vec2::new(w - 24.0, 38.0));
    let play = Rect::from_min_size(ctrl.min, Vec2::new(38.0, 38.0));
    let resp = ui.interact(play, ui.scope_id().with("animplay"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if st.anim.playing { "Pause the preview (Space)" } else { "Play the preview (Space)" });
    let phov = th::ease(ui, resp.id.with("h"), resp.hovered());
    let fill = th::lerp_c(COLOR3, th::lighten(COLOR3, 0.18), phov);
    ui.painter().circle_filled(play.center(), 19.0, fill);
    let c = play.center();
    if st.anim.playing {
        for dx in [-4.5, 4.5] {
            ui.painter().rect_filled(Rect::from_center_size(c + Vec2::new(dx, 0.0), Vec2::new(4.0, 14.0)), 1.5, Color32::WHITE);
        }
    } else {
        ui.painter().add(egui::Shape::convex_polygon(vec![c + Vec2::new(-5.0, -8.0), c + Vec2::new(-5.0, 8.0), c + Vec2::new(9.0, 0.0)], Color32::WHITE, Stroke::NONE));
    }
    if resp.clicked() {
        st.anim.playing = !st.anim.playing;
    }
    ui.painter().text(Pos2::new(play.right() + 12.0, ctrl.center().y - 8.0), Align2::LEFT_CENTER, if st.anim.playing { "Playing" } else { "Paused" }, FontId::new(14.0, th::semibold()), CONTENT1);
    // the frame number, the count and the rate each have a place of their own, so that nothing shifts when the digits change
    {
        let font = FontId::new(11.5, FontFamily::Proportional);
        let wide = ui.painter().layout_no_wrap("8".repeat(n.max(1).to_string().len()), font.clone(), LIGHT3).size().x;
        let (x0, y) = (play.right() + 12.0, ctrl.center().y + 9.0);
        ui.painter().text(Pos2::new(x0 + wide, y), Align2::RIGHT_CENTER, format!("{}", idx + 1), font.clone(), LIGHT3);
        ui.painter().text(Pos2::new(x0 + wide, y), Align2::LEFT_CENTER, format!("/{}  ·  {} fps", n.max(1), st.fps.round() as i32), font, LIGHT3);
    }
    let chip = Rect::from_min_size(Pos2::new(ctrl.right() - 52.0, ctrl.center().y - 14.0), Vec2::new(52.0, 28.0));
    let cresp = ui.interact(chip, ui.scope_id().with("animspeed"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Animation playback speed");
    let chov = th::ease(ui, cresp.id.with("h"), cresp.hovered());
    ui.painter().rect_filled(chip, CornerRadius::same(5), th::lerp_c(DARK2, DARK3, chov));
    ui.painter().text(chip.center(), Align2::CENTER_CENTER, format!("{}x", fmt_speed(st.anim.speed)), FontId::new(13.0, FontFamily::Proportional), if (st.anim.speed - 1.0).abs() < 0.001 { CONTENT2 } else { HIGHLIGHT1 });
    egui::Popup::menu(&cresp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(8.0).show(|ui| {
        ui.set_width(240.0);
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Animation speed").color(CONTENT2).size(14.0));
        let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
        let mut f = (st.anim.speed - 0.05) / 1.95;
        if mini_slider(ui, "animspeedbar", area, &mut f, |f| format!("{}x", fmt_speed(0.05 + f * 1.95))) {
            st.anim.speed = (((0.05 + f * 1.95) * 20.0).round() / 20.0).clamp(0.05, 2.0);
        }
        let presets = [0.1f32, 0.25, 0.5, 1.0, 2.0];
        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
        let gap = 5.0;
        let pw = (row.width() - gap * (presets.len() as f32 - 1.0)) / presets.len() as f32;
        for (i, v) in presets.into_iter().enumerate() {
            let pr = Rect::from_min_size(Pos2::new(row.left() + i as f32 * (pw + gap), row.top()), Vec2::new(pw, 28.0));
            let lbl = format!("{}x", fmt_speed(v));
            let on = (st.anim.speed - v).abs() < 0.005;
            if th::pill(ui, pr, &format!("asp-{i}"), &lbl, on, true, "") {
                st.anim.speed = v;
            }
        }
        ui.add_space(4.0);
    });
}
