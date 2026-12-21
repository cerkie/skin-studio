//! Painting the curves, the colour track and the dope sheet.
use super::*;

pub(super) fn curves(ui: &mut Ui, c: &mut Ctx, bg: &egui::Response, tau: f32) {
    if c.st.motion.prop == COLOR_LANE {
        colour_track(ui, c, bg, tau);
        return;
    }
    let prop = c.st.motion.prop;
    let (pid, label) = LANES[prop];
    let col = PROP_COLORS[prop];
    let total = c.total;
    let parsed = &c.st.settings;
    let nk = parsed.prop(pid).clone();
    let ekeys = read(&c.st.settings, pid);
    let p = ui.painter().clone();
    let plot = c.plot;

    // the value range: fitted to the curve unless zoomed by hand, and held still while a key is dragged
    let rid = ui.scope_id().with(("motion-range", pid));
    let dragging = c.st.motion.drag.is_some();
    let mut range = c.st.motion.vrange.unwrap_or_else(|| value_range(c.st, pid, total));
    if dragging {
        if let Some(h) = ui.memory(|m| m.data.get_temp::<(f32, f32)>(rid)) {
            range = h;
        }
    }
    ui.memory_mut(|m| {
        if dragging {
            m.data.insert_temp(rid, range);
        } else {
            m.data.remove::<(f32, f32)>(rid);
        }
    });
    let (lo, hi) = range;
    let to_y = |v: f32| plot.bottom() - (v - lo) / (hi - lo) * plot.height();
    let from_y = |y: f32| lo + (plot.bottom() - y) / plot.height() * (hi - lo);

    // horizontal grid with labels
    let vstep = nice_step(34.0 / plot.height() * (hi - lo));
    let mut v = (lo / vstep).ceil() * vstep;
    let mut vguard = 0;
    while v <= hi && vguard < 200 {
        vguard += 1;
        let y = to_y(v);
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(if v.abs() < vstep * 0.01 { 30 } else { 10 })));
        p.text(Pos2::new(plot.left() - 8.0, y), Align2::RIGHT_CENTER, nice(v), font(12.0), LIGHT3);
        v += vstep;
    }
    p.text(Pos2::new(plot.right() - 8.0, plot.top() + 12.0), Align2::RIGHT_CENTER, label, FontId::new(13.0, crate::theme::semibold()), LIGHT3);
    // Interact with keys BEFORE painting the curve and dots so both follow the pointer with zero 1-frame lag.
    let vpp = ((hi - lo) / plot.height()) as f64;
    let mut key_resps: Vec<(usize, bool)> = Vec::with_capacity(ekeys.len());
    let mut any_moved = false;
    for (i, k) in ekeys.iter().enumerate() {
        let t = k.at(total);
        let pos = Pos2::new(c.to_x(t), to_y(k.v as f32));
        if pos.x < plot.left() - 10.0 || pos.x > plot.right() + 10.0 {
            continue;
        }
        let r = ui.interact(Rect::from_center_size(pos, Vec2::splat(26.0)), ui.scope_id().with(("mkey", prop, i)), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Grab);
        any_moved |= key_drag(ui, c, &r, prop, i, Some(vpp));
        key_resps.push((i, r.hovered() || r.dragged() || r.is_pointer_button_down_on()));
    }
    let (ekeys, nk) = if any_moved {
        let p2 = &c.st.settings;
        (read(&c.st.settings, pid), p2.prop(pid).clone())
    } else {
        (ekeys, nk)
    };

    // the curve
    let steps = (plot.width() / 3.0) as usize;
    let pts: Vec<Pos2> = (0..=steps).map(|i| {
        let t = c.t0 + i as f32 / steps as f32 * (c.t1 - c.t0);
        Pos2::new(plot.left() + i as f32 / steps as f32 * plot.width(), to_y(keys::eval(&nk, t.clamp(0.0, total), total)).clamp(plot.top() - 40.0, plot.bottom() + 40.0))
    }).collect();
    let clipped = p.with_clip_rect(plot);
    clipped.add(Shape::line(pts, Stroke::new(2.6, col)));

    // box select
    let (t0, t1) = (c.t0, c.t1);
    let boxed = background(ui, c, bg, |r| {
        ekeys.iter().enumerate().filter(|(_, k)| r.contains(Pos2::new(plot.left() + (k.at(total) - t0) / (t1 - t0) * plot.width(), to_y(k.v as f32)))).map(|(i, _)| (prop, i)).collect()
    });
    let _ = boxed;
    if bg.double_clicked() {
        if let Some(m) = bg.interact_pointer_pos() {
            if plot.contains(m) {
                c.st.motion.remember(&c.st.settings);
                let t = c.from_x(m.x);
                let t = if c.snap_step > 0.0 { (t / c.snap_step).round() * c.snap_step } else { t.round() };
                let mut keys = ekeys.clone();
                let nk2 = EKey { t: Some(t.clamp(0.0, total) as f64), v: ((from_y(m.y) * 1000.0).round() / 1000.0) as f64, e: "linear".into() };
                keys.push(nk2.clone());
                sort(&mut keys);
                write(&mut c.st.settings, pid, &keys);
                c.st.motion.sel = vec![(prop, keys.iter().position(|k| *k == nk2).unwrap_or(0))];
                commit(c.st);
            }
        }
    }

    // segment pills: click to choose the easing of that step
    for i in 0..ekeys.len().saturating_sub(1) {
        let (a, b) = (&ekeys[i], &ekeys[i + 1]);
        let (ta, tb) = (a.at(total), b.at(total));
        let w = (tb - ta) / (c.t1 - c.t0) * plot.width();
        if w < 66.0 {
            continue;
        }
        let tm = (ta + tb) * 0.5;
        let pos = Pos2::new(c.to_x(tm), to_y(keys::eval(&nk, tm, total)));
        if !plot.contains(pos) {
            continue;
        }
        let r = Rect::from_center_size(pos, Vec2::new(34.0, 22.0));
        let resp = ui.interact(r, ui.scope_id().with(("mseg", prop, i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("Easing: {} (click to change)", a.e));
        let eh = crate::theme::ease(ui, resp.id.with("h"), resp.hovered());
        p.rect_filled(r, CornerRadius::same(5), crate::theme::lerp_c(BACKGROUND5, DARK3, eh));
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, crate::theme::lerp_c(Color32::from_white_alpha(28), col, eh)), StrokeKind::Inside);
        ease_thumb(&p, Rect::from_min_max(r.min + Vec2::new(8.0, 5.0), r.max - Vec2::new(8.0, 5.0)), &a.e, CONTENT1);
        let cur = a.e.clone();
        let mut picked = None;
        egui::Popup::menu(&resp).gap(4.0).show(|ui| {
            picked = ease_picker(ui, &cur);
        });
        if let Some(e) = picked {
            c.st.motion.remember(&c.st.settings);
            let mut keys2 = ekeys.clone();
            let sel = c.st.motion.selected_in(prop);
            // the chosen easing goes to every selected step, or just this one when this step's key is not selected
            if sel.contains(&i) {
                for s in sel {
                    keys2[s].e = e.clone();
                }
            } else {
                keys2[i].e = e;
            }
            write(&mut c.st.settings, pid, &keys2);
            commit(c.st);
        }
    }

    // the playhead's value
    if tau >= c.t0 && tau <= c.t1 {
        let val = keys::eval(&nk, tau, total);
        let y = to_y(val);
        let x = c.to_x(tau);
        p.circle_filled(Pos2::new(x, y), 4.0, Color32::from_rgb(0xff, 0x66, 0x9d));
        let (lx, al) = if x + 64.0 > plot.right() { (x - 8.0, Align2::RIGHT_CENTER) } else { (x + 8.0, Align2::LEFT_CENTER) };
        let ly = (y - 10.0).clamp(plot.top() + 10.0, plot.bottom() - 10.0);
        p.text(Pos2::new(lx, ly), al, nice(val), font(12.0), Color32::from_rgb(0xff, 0xa8, 0xc6));
    }

    // paint the key dots at their live updated positions
    for (i, k) in ekeys.iter().enumerate() {
        let t = k.at(total);
        let pos = Pos2::new(c.to_x(t), to_y(k.v as f32));
        if pos.x < plot.left() - 10.0 || pos.x > plot.right() + 10.0 {
            continue;
        }
        let selected = c.st.motion.sel.contains(&(prop, i));
        let active = key_resps.iter().find(|(ki, _)| *ki == i).is_some_and(|(_, a)| *a);
        if active || selected {
            p.circle_filled(pos, 12.0, Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, if selected { 64 } else { 40 }));
        }
        p.circle_filled(pos, 6.5, if selected { Color32::WHITE } else { CONTENT1 });
        p.circle_stroke(pos, 6.5, Stroke::new(2.2, col));
        if active {
            tooltip(&p, plot, pos, &format!("{} ms, {}", t.round(), nice(k.v as f32)));
        }
    }
}

/// The colour of the tint over time: a bar of the colours it passes through, with a key at every colour that was chosen. (The curves view of
/// the colour lane: there is no value to draw a curve of.)
fn colour_track(ui: &mut Ui, c: &mut Ctx, bg: &egui::Response, tau: f32) {
    let prop = COLOR_LANE;
    let total = c.total;
    let parsed = c.st.settings.clone();
    let on = c.st.settings.color_on;
    let ekeys = read(&c.st.settings, "color");
    let p = ui.painter().clone();
    let plot = c.plot;
    let clipped = p.with_clip_rect(plot);
    let bar_y = (plot.center().y + 4.0).min(plot.bottom() - 34.0);
    let bar = Rect::from_center_size(Pos2::new(plot.center().x, bar_y), Vec2::new(plot.width(), (plot.height() * 0.36).clamp(24.0, 66.0)));
    let rgb_at = |t: f32| {
        let col = keys::eval_color(&parsed.color_keys, t.clamp(0.0, total), total);
        Color32::from_rgb(col[0].round().clamp(0.0, 255.0) as u8, col[1].round().clamp(0.0, 255.0) as u8, col[2].round().clamp(0.0, 255.0) as u8)
    };
    let cols = (plot.width() / 3.0).ceil() as usize;
    for s in 0..cols {
        let x0 = plot.left() + s as f32 * 3.0;
        let col = rgb_at(c.from_x(x0 + 1.5));
        let col = if on { col } else { Color32::from_rgb(col.r() / 3, col.g() / 3, col.b() / 3) };
        clipped.rect_filled(Rect::from_min_max(Pos2::new(x0, bar.top()), Pos2::new((x0 + 3.0).min(plot.right()), bar.bottom())), CornerRadius::ZERO, col);
    }
    p.rect_stroke(bar, CornerRadius::ZERO, Stroke::new(1.0, Color32::from_white_alpha(24)), StrokeKind::Inside);
    p.text(Pos2::new(plot.right() - 8.0, plot.top() + 12.0), Align2::RIGHT_CENTER, if on { "Color" } else { "Color (the tint is off: editing a key turns it on)" }, FontId::new(13.0, crate::theme::semibold()), Color32::from_white_alpha(70));

    let (t0, t1) = (c.t0, c.t1);
    background(ui, c, bg, |r| ekeys.iter().enumerate().filter(|(_, k)| r.contains(Pos2::new(plot.left() + (k.at(total) - t0) / (t1 - t0) * plot.width(), bar.center().y))).map(|(i, _)| (prop, i)).collect());
    // double-click to add a key with the colour that is there
    if bg.double_clicked() {
        if let Some(m) = bg.interact_pointer_pos() {
            if plot.contains(m) {
                c.st.motion.remember(&c.st.settings);
                let t = c.from_x(m.x);
                let t = if c.snap_step > 0.0 { (t / c.snap_step).round() * c.snap_step } else { t.round() };
                let t = t.clamp(0.0, total);
                let col = rgb_at(t);
                let mut keys = ekeys.clone();
                let new = EKey { t: Some(t as f64), v: pack_rgb([col.r(), col.g(), col.b()]), e: "linear".into() };
                keys.push(new.clone());
                sort(&mut keys);
                write(&mut c.st.settings, "color", &keys);
                c.st.motion.sel = vec![(prop, keys.iter().position(|k| *k == new).unwrap_or(0))];
                commit(c.st);
            }
        }
    }
    // the easing of each step, on the bar
    for i in 0..ekeys.len().saturating_sub(1) {
        let (a, b) = (&ekeys[i], &ekeys[i + 1]);
        let (ta, tb) = (a.at(total), b.at(total));
        if (tb - ta) / (c.t1 - c.t0) * plot.width() < 66.0 {
            continue;
        }
        let pill_y = (bar.top() - 16.0).max(plot.top() + 34.0);
        let pos = Pos2::new(c.to_x((ta + tb) * 0.5), pill_y);
        if !plot.contains(pos) {
            continue;
        }
        let r = Rect::from_center_size(pos, Vec2::new(34.0, 22.0));
        let resp = ui.interact(r, ui.scope_id().with(("mseg", prop, i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("Easing: {} (click to change)", a.e));
        let eh = crate::theme::ease(ui, resp.id.with("h"), resp.hovered());
        p.rect_filled(r, CornerRadius::same(5), crate::theme::lerp_c(BACKGROUND5, DARK3, eh));
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, Color32::from_white_alpha(28)), StrokeKind::Inside);
        ease_thumb(&p, Rect::from_min_max(r.min + Vec2::new(8.0, 5.0), r.max - Vec2::new(8.0, 5.0)), &a.e, CONTENT1);
        let cur = a.e.clone();
        let mut picked = None;
        egui::Popup::menu(&resp).gap(4.0).show(|ui| {
            picked = ease_picker(ui, &cur);
        });
        if let Some(e) = picked {
            c.st.motion.remember(&c.st.settings);
            let mut keys2 = ekeys.clone();
            keys2[i].e = e;
            write(&mut c.st.settings, "color", &keys2);
            commit(c.st);
        }
    }
    // the colour under the playhead
    if tau >= c.t0 && tau <= c.t1 {
        let x = c.to_x(tau);
        let col = rgb_at(tau);
        p.circle_filled(Pos2::new(x, bar.bottom() + 12.0), 5.0, col);
        p.circle_stroke(Pos2::new(x, bar.bottom() + 12.0), 5.0, Stroke::new(1.5, Color32::WHITE));
        // (on the left of the dot when the right is too close to the edge for the code)
        let (lx, al) = if x + 80.0 > plot.right() { (x - 10.0, Align2::RIGHT_CENTER) } else { (x + 10.0, Align2::LEFT_CENTER) };
        p.text(Pos2::new(lx, bar.bottom() + 12.0), al, hex_of([col.r(), col.g(), col.b()]), font(12.0), LIGHT1);
    }
    // the keys
    for (i, k) in ekeys.iter().enumerate() {
        let t = k.at(total);
        let pos = Pos2::new(c.to_x(t), bar.center().y);
        if pos.x < plot.left() - 10.0 || pos.x > plot.right() + 10.0 {
            continue;
        }
        let r = ui.interact(Rect::from_center_size(pos, Vec2::new(22.0, bar.height())), ui.scope_id().with(("mckey", i)), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Grab);
        key_drag(ui, c, &r, prop, i, None);
        let selected = c.st.motion.sel.contains(&(prop, i));
        let active = r.hovered() || r.dragged();
        let rgb = unpack_rgb(k.v);
        let rad = if active { 9.0 } else { 8.0 };
        let diamond = vec![Pos2::new(pos.x, pos.y - rad - 2.0), Pos2::new(pos.x + rad, pos.y), Pos2::new(pos.x, pos.y + rad + 2.0), Pos2::new(pos.x - rad, pos.y)];
        p.add(Shape::convex_polygon(diamond, Color32::from_rgb(rgb[0], rgb[1], rgb[2]), Stroke::new(if selected { 2.6 } else { 1.8 }, if selected { Color32::WHITE } else { Color32::from_black_alpha(160) })));
        if active {
            tooltip(&p, plot, pos, &format!("{} ms, {}", t.round(), hex_of(rgb)));
        }
    }
}

fn tooltip(p: &egui::Painter, bounds: Rect, pos: Pos2, text: &str) {
    let g = p.layout_no_wrap(text.to_string(), font(12.0), CONTENT1);
    let size = g.size() + Vec2::new(14.0, 8.0);
    let mut rect = Rect::from_min_size(Pos2::new(pos.x - size.x * 0.5, pos.y - 18.0 - size.y), size);
    if rect.left() < bounds.left() {
        rect = rect.translate(Vec2::new(bounds.left() - rect.left(), 0.0));
    }
    if rect.right() > bounds.right() {
        rect = rect.translate(Vec2::new(bounds.right() - rect.right(), 0.0));
    }
    if rect.top() < bounds.top() {
        rect = rect.translate(Vec2::new(0.0, pos.y + 18.0 - rect.top()));
    }
    p.rect_filled(rect, CornerRadius::same(5), BACKGROUND6);
    p.rect_stroke(rect, CornerRadius::same(5), Stroke::new(1.0, LIGHT4), StrokeKind::Inside);
    p.galley(rect.min + Vec2::new(7.0, 4.0), g, CONTENT1);
}

pub(super) fn dope(ui: &mut Ui, c: &mut Ctx, bg: &egui::Response, tau: f32) {
    let p = ui.painter().clone();
    let plot = c.plot;
    let total = c.total;
    let rows = LANES.len();
    let row_h = plot.height() / rows as f32;
    let all: Vec<Vec<EKey>> = LANES.iter().map(|(pid, _)| read(&c.st.settings, pid)).collect();
    let clipped = p.with_clip_rect(plot);

    // row stripes and labels
    for (i, (_, label)) in LANES.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(plot.left(), plot.top() + i as f32 * row_h), Vec2::new(plot.width(), row_h));
        if c.st.motion.prop == i {
            clipped.rect_filled(r, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 18));
        } else if i % 2 == 1 {
            clipped.rect_filled(r, CornerRadius::ZERO, Color32::from_white_alpha(4));
        }
        p.text(Pos2::new(plot.left() - 8.0, r.center().y), Align2::RIGHT_CENTER, label.split(" (").next().unwrap_or(""), font(11.0), LIGHT3);
    }

    // bars between keys: brighter where the value changes
    for (i, keys) in all.iter().enumerate() {
        let y = plot.top() + (i as f32 + 0.5) * row_h;
        for w in keys.windows(2) {
            let (xa, xb) = (c.to_x(w[0].at(total)), c.to_x(w[1].at(total)));
            if i == COLOR_LANE {
                // the colours the tint passes through between the two keys
                let parsed = &c.st.settings;
                let cols = ((xb - xa) / 3.0).ceil().max(1.0) as usize;
                for s in 0..cols {
                    let x0 = xa + s as f32 * 3.0;
                    let x1 = (x0 + 3.0).min(xb);
                    let t = w[0].at(total) + (s as f32 + 0.5) / cols as f32 * (w[1].at(total) - w[0].at(total));
                    let col = keys::eval_color(&parsed.color_keys, t, total);
                    clipped.rect_filled(Rect::from_min_max(Pos2::new(x0, y - 4.0), Pos2::new(x1, y + 4.0)), CornerRadius::ZERO, Color32::from_rgb(col[0].round().clamp(0.0, 255.0) as u8, col[1].round().clamp(0.0, 255.0) as u8, col[2].round().clamp(0.0, 255.0) as u8));
                }
                continue;
            }
            let changes = (w[0].v - w[1].v).abs() > 1e-6;
            let r = Rect::from_min_max(Pos2::new(xa, y - 3.0), Pos2::new(xb, y + 3.0));
            clipped.rect_filled(r, CornerRadius::same(3), Color32::from_rgba_unmultiplied(PROP_COLORS[i].r(), PROP_COLORS[i].g(), PROP_COLORS[i].b(), if changes { 90 } else { 34 }));
        }
    }

    let (t0, t1) = (c.t0, c.t1);
    background(ui, c, bg, |r| {
        let mut found = vec![];
        for (i, keys) in all.iter().enumerate() {
            let y = plot.top() + (i as f32 + 0.5) * row_h;
            for (j, k) in keys.iter().enumerate() {
                if r.contains(Pos2::new(plot.left() + (k.at(total) - t0) / (t1 - t0) * plot.width(), y)) {
                    found.push((i, j));
                }
            }
        }
        found
    });
    // click on a row (not on a key) to choose that property
    if bg.clicked() {
        if let Some(m) = bg.interact_pointer_pos() {
            let i = (((m.y - plot.top()) / row_h) as usize).min(rows - 1);
            select_prop(c.st, i);
        }
    }

    for (i, keys) in all.iter().enumerate() {
        let y = plot.top() + (i as f32 + 0.5) * row_h;
        for (j, k) in keys.iter().enumerate() {
            let t = k.at(total);
            let pos = Pos2::new(c.to_x(t), y);
            if pos.x < plot.left() - 10.0 || pos.x > plot.right() + 10.0 {
                continue;
            }
            let r = ui.interact(Rect::from_center_size(pos, Vec2::new(20.0, row_h.min(26.0))), ui.scope_id().with(("mdkey", i, j)), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Grab);
            key_drag(ui, c, &r, i, j, None);
            let selected = c.st.motion.sel.contains(&(i, j));
            let active = r.hovered() || r.dragged();
            let rad = if active { 7.5 } else { 6.5 };
            let diamond = vec![Pos2::new(pos.x, pos.y - rad), Pos2::new(pos.x + rad, pos.y), Pos2::new(pos.x, pos.y + rad), Pos2::new(pos.x - rad, pos.y)];
            let fill = if i == COLOR_LANE { let c = unpack_rgb(k.v); Color32::from_rgb(c[0], c[1], c[2]) } else { PROP_COLORS[i] };
            p.add(Shape::convex_polygon(diamond, if selected && i != COLOR_LANE { Color32::WHITE } else { fill }, Stroke::new(if selected { 2.2 } else { 1.6 }, if selected { Color32::WHITE } else { Color32::from_black_alpha(120) })));
            if active {
                tooltip(&p, plot, pos, &format!("{}: {} ms, {}", LANES[i].1, t.round(), value_text(LANES[i].0, k.v)));
            }
        }
    }
    let _ = tau;
}
