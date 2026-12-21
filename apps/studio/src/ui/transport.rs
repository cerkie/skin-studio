//! The transport bar under the gameplay preview: play, seek, speed and volume.
use super::*;

pub(super) fn transport(ui: &mut Ui, r: Rect, st: &mut Studio, sv: &SessionView, out: &mut UiOut) {
    let loaded = sv.loaded;
    // play and the speed: the same size, the same gap
    let (bw, bh, bgap) = (44.0, 36.0, 8.0);
    let btn = Rect::from_min_size(Pos2::new(r.left() + 14.0, r.center().y - bh / 2.0), Vec2::new(bw, bh));
    let mut bresp = ui.interact(btn, ui.scope_id().with("play"), Sense::click());
    if loaded {
        bresp = bresp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if sv.playing { "Pause (Space)" } else { "Play (Space)" });
    }
    let bhov = th::ease(ui, bresp.id.with("h"), bresp.hovered() && loaded);
    ui.painter().rect_filled(btn, CornerRadius::same(5), if !loaded { BACKGROUND4 } else { th::lerp_c(COLOR3, th::lighten(COLOR3, 0.2), bhov) });
    let play_fg = if loaded { Color32::WHITE } else { BACKGROUND1 };
    if loaded && sv.playing {
        for dx in [-5.0, 5.0] {
            ui.painter().rect_filled(Rect::from_center_size(btn.center() + Vec2::new(dx, 0.0), Vec2::new(4.0, 14.0)), 1.0, play_fg);
        }
    } else {
        let c = btn.center();
        ui.painter().add(egui::Shape::convex_polygon(vec![c + Vec2::new(-5.0, -8.0), c + Vec2::new(-5.0, 8.0), c + Vec2::new(8.0, 0.0)], play_fg, Stroke::NONE));
    }
    th::control(ui, &bresp, btn, 5, th::named(egui::Role::Button, loaded, if sv.playing { "Pause" } else { "Play" }));
    if loaded && bresp.clicked() {
        out.toggle_play = true;
    }
    // a new random map, next to play (the die; F2 does the same)
    let nm = Rect::from_min_size(Pos2::new(btn.right() + bgap, btn.top()), Vec2::new(bw, bh));
    let mut nresp = ui.interact(nm, ui.scope_id().with("newmap"), Sense::click());
    if loaded {
        nresp = nresp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Play a different random map (F2)");
    }
    let nhov = th::ease(ui, nresp.id.with("h"), nresp.hovered() && loaded);
    ui.painter().rect_filled(nm, CornerRadius::same(5), if !loaded { BACKGROUND4 } else { th::lerp_c(DARK2, DARK3, nhov) });
    {
        let c = nm.center();
        let die_fg = if loaded { CONTENT1 } else { BACKGROUND1 };
        let sq = Rect::from_center_size(c, Vec2::new(16.0, 16.0));
        ui.painter().rect_stroke(sq, CornerRadius::same(3), Stroke::new(1.8, die_fg), egui::StrokeKind::Middle);
        for (dx, dy) in [(-4.0, -4.0), (4.0, 4.0), (0.0, 0.0), (4.0, -4.0), (-4.0, 4.0)] {
            ui.painter().circle_filled(c + Vec2::new(dx, dy), 1.6, die_fg);
        }
    }
    th::control(ui, &nresp, nm, 5, th::named(egui::Role::Button, loaded, "Play a different random map"));
    if loaded && nresp.clicked() {
        st.new_map();
    }
    // playback speed: a chip that opens a slider
    let sp = Rect::from_min_size(Pos2::new(nm.right() + bgap, btn.top()), Vec2::new(bw, bh));
    let mut spresp = ui.interact(sp, ui.scope_id().with("speed"), Sense::click());
    if loaded {
        spresp = spresp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Playback speed");
    }
    let sphov = th::ease(ui, spresp.id.with("h"), spresp.hovered() && loaded);
    ui.painter().rect_filled(sp, CornerRadius::same(5), if !loaded { BACKGROUND4 } else { th::lerp_c(DARK2, DARK3, sphov) });
    let sp_fg = if !loaded { BACKGROUND1 } else if (st.cfg.speed - 1.0).abs() < 0.001 { CONTENT2 } else { HIGHLIGHT1 };
    ui.painter().text(sp.center(), Align2::CENTER_CENTER, format!("{}x", fmt_speed(st.cfg.speed)), FontId::new(14.0, FontFamily::Proportional), sp_fg);
    th::control(ui, &spresp, sp, 5, th::named(egui::Role::Button, loaded, format!("Playback speed: {}x", fmt_speed(st.cfg.speed))));
    if !loaded {
        return;
    }
    egui::Popup::menu(&spresp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(8.0).show(|ui| {
        ui.set_width(250.0);
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Playback speed").color(CONTENT2).size(14.0));
        let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
        let mut f = (st.cfg.speed - 0.1) / 1.9;
        if mini_slider(ui, "speedbar", area, &mut f, |f| format!("{}x", fmt_speed(0.1 + f * 1.9))) {
            st.cfg.speed = (((0.1 + f * 1.9) * 20.0).round() / 20.0).clamp(0.1, 2.0);
            out.speed = Some(st.cfg.speed);
        }
        let presets = [0.25f32, 0.5, 0.75, 1.0, 1.5];
        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
        let gap = 5.0;
        let pw = (row.width() - gap * (presets.len() as f32 - 1.0)) / presets.len() as f32;
        for (i, v) in presets.into_iter().enumerate() {
            let pr = Rect::from_min_size(Pos2::new(row.left() + i as f32 * (pw + gap), row.top()), Vec2::new(pw, 28.0));
            let lbl = format!("{}x", fmt_speed(v));
            let on = (st.cfg.speed - v).abs() < 0.005;
            if th::pill(ui, pr, &format!("sp-{i}"), &lbl, on, true, "") {
                st.cfg.speed = v;
                out.speed = Some(v);
            }
        }
        ui.add_space(4.0);
    });
    // right side, from the edge inwards: time, volume slider, mute button
    // (what does not fit in a narrow window is left out: first the volume and the position bar, then the time)
    let right_room = r.right() - sp.right() - 30.0;
    if right_room < 100.0 {
        return;
    }
    let time = format!("{} / {}", fmt_time(sv.clock - sv.start), fmt_time(sv.end - sv.start));
    // (tabular digits: the clock keeps its width as it counts, so it does not jump)
    th::text_tabular(ui.painter(), Pos2::new(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER, &time, FontId::new(14.0, FontFamily::Proportional), CONTENT2);
    if right_room < 320.0 {
        return;
    }
    let vol_w = 108.0;
    let vol = Rect::from_min_max(Pos2::new(r.right() - 14.0 - 96.0 - vol_w, r.center().y - 12.0), Pos2::new(r.right() - 14.0 - 96.0 - 8.0, r.center().y + 12.0));
    let mute = Rect::from_center_size(Pos2::new(vol.left() - 22.0, r.center().y), Vec2::new(32.0, 32.0));
    let mresp = ui.interact(mute, ui.scope_id().with("mute"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if st.cfg.muted { "Unmute" } else { "Mute" });
    let mhov = th::ease(ui, mresp.id.with("h"), mresp.hovered());
    let col = th::lerp_c(LIGHT1, CONTENT1, mhov);
    let c = mute.center();
    ui.painter().add(egui::Shape::convex_polygon(vec![c + Vec2::new(-9.0, -3.5), c + Vec2::new(-4.0, -3.5), c + Vec2::new(1.0, -8.0), c + Vec2::new(1.0, 8.0), c + Vec2::new(-4.0, 3.5), c + Vec2::new(-9.0, 3.5)], col, Stroke::NONE));
    if st.cfg.muted || st.cfg.volume <= 0.0 {
        ui.painter().line_segment([c + Vec2::new(4.0, -4.0), c + Vec2::new(11.0, 4.0)], Stroke::new(2.0, col));
        ui.painter().line_segment([c + Vec2::new(4.0, 4.0), c + Vec2::new(11.0, -4.0)], Stroke::new(2.0, col));
    } else {
        for (i, rad) in [5.0f32, 9.0].iter().enumerate() {
            if st.cfg.volume > 0.0 + 0.45 * i as f32 {
                let pts: Vec<Pos2> = (-6..=6).map(|k| { let a = k as f32 / 6.0 * 0.9; c + Vec2::new(2.0 + rad * a.cos(), rad * a.sin()) }).collect();
                ui.painter().add(egui::Shape::line(pts, Stroke::new(1.8, col)));
            }
        }
    }
    th::control(ui, &mresp, mute, 6, th::named(egui::Role::Button, true, if st.cfg.muted { "Unmute" } else { "Mute" }));
    if mresp.clicked() {
        st.cfg.muted = !st.cfg.muted;
        if !st.cfg.muted && st.cfg.volume <= 0.0 {
            st.cfg.volume = 0.1;
        }
        out.volume = Some(st.effective_volume());
    }
    let vresp = ui.interact(vol, ui.scope_id().with("vol"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let vheld = vresp.is_pointer_button_down_on();
    if let Some(x) = held_x(ui, &vresp) {
        let v = bar_frac(vol, x);
        st.cfg.volume = v;
        st.cfg.muted = v <= 0.0;
        out.volume = Some(st.effective_volume());
    }
    // from the keyboard: 5% a press, 1% with Shift
    if vresp.has_focus() {
        let (dir, fine) = th::arrow_keys(ui, vresp.id);
        if dir != 0.0 {
            let from = if st.cfg.muted { 0.0 } else { st.cfg.volume };
            st.cfg.volume = (from + dir * if fine { 0.01 } else { 0.05 }).clamp(0.0, 1.0);
            st.cfg.muted = st.cfg.volume <= 0.0;
            out.volume = Some(st.effective_volume());
        }
    }
    let shown = if st.cfg.muted { 0.0 } else { st.cfg.volume };
    let vx = th::mini_track(ui, "vol", vol, shown, vresp.hovered() || vheld);
    th::control(ui, &vresp, vol, 6, egui::WidgetInfo { current_text_value: Some(format!("{:.0}%", shown * 100.0)), ..egui::WidgetInfo::slider(true, shown as f64, "Volume") });
    if vheld {
        bubble(ui, Pos2::new(vx, vol.top() - 6.0), &format!("{:.0}%", shown * 100.0));
    }
    let mut bar_right = mute.left() - 22.0;
    if st.cfg.muted && bar_right - sp.right() > 210.0 {
        let chip = Rect::from_center_size(Pos2::new(mute.left() - 48.0, r.center().y), Vec2::new(76.0, 24.0));
        if th::pill(ui, chip, "muted-hint", "Sound off", false, true, "Audio starts muted: click to unmute") {
            st.cfg.muted = false;
            if st.cfg.volume <= 0.0 {
                st.cfg.volume = 0.1;
            }
            out.volume = Some(st.effective_volume());
        }
        bar_right = chip.left() - 14.0;
    }
    let bar = Rect::from_min_max(Pos2::new(sp.right() + 22.0, r.center().y - 14.0), Pos2::new(bar_right, r.center().y + 14.0));
    // (in a very narrow window there is no room for a position bar between the buttons and the volume)
    if bar.width() < 80.0 {
        return;
    }
    let resp = ui.interact(bar, ui.scope_id().with("seek"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let held = resp.is_pointer_button_down_on();
    let f = if sv.end > sv.start { ((sv.clock - sv.start) / (sv.end - sv.start)).clamp(0.0, 1.0) } else { 0.0 };
    th::mini_track(ui, "seek", bar, f, resp.hovered() || held);
    th::control(ui, &resp, bar, 6, egui::WidgetInfo { current_text_value: Some(format!("{} of {}", fmt_time(sv.clock - sv.start), fmt_time(sv.end - sv.start))), ..egui::WidgetInfo::slider(true, f as f64, "Position") });
    // from the keyboard: 5 seconds a press, 1 with Shift
    if resp.has_focus() && sv.end > sv.start {
        let (dir, fine) = th::arrow_keys(ui, resp.id);
        if dir != 0.0 {
            let secs = if fine { 1000.0 } else { 5000.0 };
            out.seek = Some((f + dir * secs / (sv.end - sv.start)).clamp(0.0, 1.0));
        }
    }
    if resp.hovered() || held {
        if let Some(p) = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.hover_pos())) {
            let hf = bar_frac(bar, p.x);
            let hx = th::track_x(bar, hf);
            bubble(ui, Pos2::new(hx, bar.top() - 4.0), &fmt_time((sv.end - sv.start) * hf));
        }
    }
    if let Some(x) = held_x(ui, &resp) {
        out.seek = Some(bar_frac(bar, x));
    }
}
