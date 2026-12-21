//! The keyboard, zoom and pan, and dragging keys or a selection box.
use super::*;

pub(super) fn keyboard(ui: &mut Ui, st: &mut Studio, total: f32, step: f32) {
    let tau = playhead(st).unwrap_or(st.motion.last_tau);
    let (cmd, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
    let pressed = |k: Key| ui.input(|i| i.key_pressed(k));
    let consume = |k: Key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
    let (redo_k, undo_k) = ui.input_mut(|i| {
        let m = egui::Modifiers::COMMAND;
        let ms = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        (i.consume_key(ms, Key::Z) || i.consume_key(m, Key::Y), i.consume_key(m, Key::Z))
    });
    if redo_k {
        redo(st);
    } else if undo_k {
        undo(st);
    }
    if consume(Key::Delete) || consume(Key::Backspace) {
        delete_selected(st);
    }
    if consume(Key::Escape) {
        st.motion.sel.clear();
    }
    if cmd && pressed(Key::A) {
        let pr = st.motion.prop;
        st.motion.sel.clear();
        let props: Vec<usize> = if st.motion.curves { vec![pr] } else { (0..LANES.len()).collect() };
        for p in props {
            for i in 0..read(&st.settings, LANES[p].0).len() {
                st.motion.sel.push((p, i));
            }
        }
    }
    if cmd && pressed(Key::C) {
        let sel = st.motion.selected_in(st.motion.prop);
        let keys = read(&st.settings, LANES[st.motion.prop].0);
        st.motion.clip = sel.iter().filter_map(|i| keys.get(*i).cloned()).collect();
    }
    if cmd && pressed(Key::V) && !st.motion.clip.is_empty() {
        let pid = LANES[st.motion.prop].0;
        st.motion.remember(&st.settings);
        let mut keys = read(&st.settings, pid);
        let first = st.motion.clip[0].t.unwrap_or(0.0);
        let at = tau.round() as f64;
        let mut added = vec![];
        for k in st.motion.clip.clone() {
            let t = (k.t.unwrap_or(total as f64) - first + at).clamp(0.0, total as f64);
            if keys.iter().any(|e| e.t == Some(t)) {
                continue;
            }
            let nk = EKey { t: Some(t), v: k.v, e: k.e };
            keys.push(nk.clone());
            added.push(nk);
        }
        sort(&mut keys);
        st.motion.sel = added.iter().filter_map(|a| keys.iter().position(|k| k == a)).map(|i| (st.motion.prop, i)).collect();
        write(&mut st.settings, pid, &keys);
        commit(st);
    }
    if !cmd && pressed(Key::K) {
        add_key_at_playhead(st, total);
    }
    if !cmd && pressed(Key::F) {
        st.motion.view = None;
        st.motion.vrange = None;
    }
    if consume(Key::Space) {
        st.anim.playing = !st.anim.playing;
    }
    if !st.motion.sel.is_empty() {
        let k = if shift { 10.0 } else { 1.0 };
        if consume_with(ui, Key::ArrowLeft) {
            nudge(st, -step * k, 0.0, total);
        }
        if consume_with(ui, Key::ArrowRight) {
            nudge(st, step * k, 0.0, total);
        }
        if st.motion.curves && st.motion.prop != COLOR_LANE {
            let (lo, hi) = st.motion.vrange.unwrap_or_else(|| value_range(st, LANES[st.motion.prop].0, total));
            let vs = nice_step((hi - lo) / 200.0) as f64 * k as f64;
            if consume_with(ui, Key::ArrowUp) {
                nudge(st, 0.0, vs, total);
            }
            if consume_with(ui, Key::ArrowDown) {
                nudge(st, 0.0, -vs, total);
            }
        }
    }
}

fn consume_with(ui: &mut Ui, k: Key) -> bool {
    ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k) || i.consume_key(egui::Modifiers::SHIFT, k))
}

pub(super) fn zoom_and_pan(ui: &mut Ui, st: &mut Studio, bg: &egui::Response, plot: Rect, view: (f32, f32), total: f32) {
    let (t0, t1) = view;
    if bg.hovered() {
        let (scroll, shift, ptr) = ui.input(|i| (i.smooth_scroll_delta.y, i.modifiers.shift, i.pointer.hover_pos()));
        if scroll.abs() > 0.1 {
            let f = (-scroll * 0.004).exp();
            if shift && st.motion.curves {
                // zoom the values around the pointer
                let (lo, hi) = st.motion.vrange.unwrap_or_else(|| value_range(st, LANES[st.motion.prop].0, total));
                if let Some(m) = ptr {
                    let at = lo + (plot.bottom() - m.y) / plot.height() * (hi - lo);
                    st.motion.vrange = Some((at - (at - lo) * f, at + (hi - at) * f));
                }
            } else if let Some(m) = ptr {
                let at = t0 + (m.x - plot.left()) / plot.width() * (t1 - t0);
                let (n0, n1) = (at - (at - t0) * f, at + (t1 - at) * f);
                let (n0, n1) = (n0.max(-total * 0.05), n1.min(total * 1.05));
                st.motion.view = if n1 - n0 >= total * 1.0 { None } else { Some((n0, n1.max(n0 + 5.0))) };
            }
        }
    }
    // middle-drag pans
    let (mid, delta, down) = ui.input(|i| (i.pointer.middle_down(), i.pointer.delta(), i.pointer.hover_pos()));
    if mid && down.is_some_and(|q| plot.expand(8.0).contains(q)) {
        let dt = -delta.x / plot.width() * (t1 - t0);
        st.motion.view = Some((t0 + dt, t1 + dt));
        if st.motion.curves {
            let (lo, hi) = st.motion.vrange.unwrap_or_else(|| value_range(st, LANES[st.motion.prop].0, total));
            let dv = delta.y / plot.height() * (hi - lo);
            st.motion.vrange = Some((lo + dv, hi + dv));
        }
    }
}

pub(super) fn value_range(st: &Studio, pid: &str, total: f32) -> (f32, f32) {
    let parsed = &st.settings;
    let nk = parsed.prop(pid).clone();
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for i in 0..=80 {
        let v = keys::eval(&nk, i as f32 / 80.0 * total, total);
        lo = lo.min(v);
        hi = hi.max(v);
    }
    for k in &nk {
        lo = lo.min(k.v);
        hi = hi.max(k.v);
    }
    if hi - lo < 1e-3 {
        lo -= 0.5;
        hi += 0.5;
    }
    let pad = (hi - lo) * 0.2;
    (lo - pad, hi + pad)
}

/// Begin, continue and end a key drag; `curves` lets the value move too. Returns true when a key moved on this frame.
pub(super) fn key_drag(ui: &mut Ui, c: &mut Ctx, r: &egui::Response, prop: usize, idx: usize, value_per_px: Option<f64>) -> bool {
    let additive = ui.input(|i| i.modifiers.shift || i.modifiers.command);
    let down_on = r.is_pointer_button_down_on();
    let press_origin = ui.input(|i| i.pointer.press_origin());
    let cur_pos = r.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()));
    let early_drag = down_on
        && c.st.motion.drag.is_none()
        && press_origin.zip(cur_pos).is_some_and(|(a, b)| (b - a).length() >= 2.0);
    let starting = r.drag_started() || early_drag;

    if r.clicked() || starting {
        let here = (prop, idx);
        let on = c.st.motion.sel.contains(&here);
        if additive && r.clicked() {
            if on {
                c.st.motion.sel.retain(|s| *s != here);
            } else {
                c.st.motion.sel.push(here);
            }
        } else if !on {
            if c.st.motion.curves && prop != c.st.motion.prop {
                select_prop(c.st, prop);
            }
            c.st.motion.sel = vec![here];
            c.st.motion.prop = prop;
        }
    }
    if starting && c.st.motion.drag.is_none() {
        c.st.motion.remember(&c.st.settings);
        let props: Vec<usize> = (0..LANES.len()).filter(|p| !c.st.motion.selected_in(*p).is_empty()).collect();
        let orig = props.iter().map(|p| (*p, read(&c.st.settings, LANES[*p].0))).collect();
        // measured from where the button went down, so the key does not lag behind the pointer by the drag threshold
        let start = press_origin.or(cur_pos).unwrap_or_default();
        c.st.motion.drag = Some(Drag { orig, start, moved: false, last_delta: (0.0, 0.0) });
    }
    let mut moved_now = false;
    let is_dragging = r.dragged() || (down_on && c.st.motion.drag.is_some());
    if is_dragging {
        if let (Some(d), Some(m)) = (c.st.motion.drag.as_ref(), cur_pos) {
            let (shift, alt, ctrl) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt, i.modifiers.command));
            let mut dx = m.x - d.start.x;
            let mut dy = m.y - d.start.y;
            if shift {
                // lock to the axis the pointer has gone furthest along
                if dx.abs() >= dy.abs() { dy = 0.0 } else { dx = 0.0 }
            }
            if value_per_px.is_none() {
                dy = 0.0;
            }
            let mut dt = dx / c.plot.width() * (c.t1 - c.t0);
            let orig = d.orig.clone();
            // snap the dragged key's own time to the grid
            if c.snap_step > 0.0 && !alt {
                if let Some((_, keys)) = orig.iter().find(|(p, _)| *p == prop) {
                    let t = keys[idx].at(c.total);
                    dt = ((t + dt) / c.snap_step).round() * c.snap_step - t;
                }
            }
            let mut dv = -(dy as f64) * value_per_px.unwrap_or(0.0);
            if ctrl {
                if let Some((_, keys)) = orig.iter().find(|(p, _)| *p == prop) {
                    let step = (nice_step(20.0 * value_per_px.unwrap_or(0.01) as f32)) as f64;
                    dv = ((keys[idx].v + dv) / step).round() * step - keys[idx].v;
                }
            }
            let changed = (dt - d.last_delta.0).abs() > 1e-4 || (dv - d.last_delta.1).abs() > 1e-6;
            if let Some(d) = c.st.motion.drag.as_mut() {
                d.moved |= dx.abs() + dy.abs() > 1.0;
                d.last_delta = (dt, dv);
            }
            if changed {
                apply_move(c.st, Some(&orig), dt, dv, c.total);
                commit(c.st);
                moved_now = true;
            }
        }
    }
    if r.drag_stopped() || (c.st.motion.drag.is_some() && !ui.input(|i| i.pointer.primary_down())) {
        if let Some(d) = c.st.motion.drag.take() {
            if d.moved {
                commit(c.st);
            }
        }
    }
    moved_now
}

/// Drag on empty space to box-select; click on empty space to clear; double-click to add. Returns the box while it is being drawn.
pub(super) fn background(ui: &mut Ui, c: &mut Ctx, bg: &egui::Response, hit: impl Fn(Rect) -> Vec<(usize, usize)>) -> Option<Rect> {
    if bg.drag_started_by(egui::PointerButton::Primary) && c.st.motion.drag.is_none() {
        // the box starts where the button went down, not where the pointer was when egui noticed the drag
        c.st.motion.boxsel = ui.input(|i| i.pointer.press_origin()).or(bg.interact_pointer_pos());
    }
    let mut rect = None;
    if let (Some(a), Some(b)) = (c.st.motion.boxsel, ui.input(|i| i.pointer.interact_pos())) {
        rect = Some(Rect::from_two_pos(a, b));
    }
    if bg.drag_stopped() {
        if let Some(r) = rect.take() {
            let add = ui.input(|i| i.modifiers.shift || i.modifiers.command);
            let found = hit(r);
            if !add {
                c.st.motion.sel.clear();
            }
            for f in found {
                if !c.st.motion.sel.contains(&f) {
                    c.st.motion.sel.push(f);
                }
            }
        }
        c.st.motion.boxsel = None;
    }
    if bg.clicked() && c.st.motion.drag.is_none() {
        c.st.motion.sel.clear();
    }
    if let Some(r) = rect {
        ui.painter().rect_filled(r, CornerRadius::same(2), Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 36));
        ui.painter().rect_stroke(r, CornerRadius::same(2), Stroke::new(1.0, HIGHLIGHT1), StrokeKind::Inside);
    }
    rect
}
