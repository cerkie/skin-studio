//! The edits page: the list of edits of a picture, and running them over many pictures at once.
use super::*;

pub(super) fn num_row(ui: &mut Ui, bufs: &mut HashMap<String, String>, id: &str, label: &str, value: usize) -> Option<usize> {
    let cur = value.to_string();
    let buf = bufs.entry(id.to_string()).or_insert_with(|| cur.clone());
    let resp = th::text_row(ui, id, label, buf);
    let text = buf.clone();
    let mut out = None;
    if resp.changed() {
        if let Ok(v) = text.trim().parse::<usize>() {
            out = Some(v);
        }
    } else if !resp.has_focus() && text != cur {
        bufs.insert(id.to_string(), cur);
    }
    out
}

/// The step that a slider over `range` moves by: 1, 2 or 5 times a power of ten, giving 40 to 100 positions, so that round values
/// (8, 0.5, 80) can be hit exactly.
/// The edits that can be added, with what a new one starts as (for the menu, and for the layout audit). `centered`: the picture is an
/// element osu! draws by its middle (a trim then takes evenly from opposite sides).
pub fn add_menu_items(cw: usize, ch: usize, centered: bool) -> Vec<(&'static str, Op)> {
    vec![
            ("Resize", Op::Resize { w: cw, h: ch, mode: Resample::Smooth }),
            ("Crop", Op::Crop { x: 0, y: 0, w: cw, h: ch }),
            ("Flip left-right", Op::Flip { horizontal: true }),
            ("Flip up-down", Op::Flip { horizontal: false }),
            ("Rotate right", Op::Rotate { quarter_turns: 1 }),
            ("Rotate left", Op::Rotate { quarter_turns: 3 }),
            ("Trim border", Op::Trim { threshold: 0.0, keep_center: centered }),
            ("Expand border", Op::Expand { amount: 16, fill: Fill::Clear }),
            ("Color", Op::Adjust { brightness: 0.0, contrast: 0.0, saturation: 0.0, hue: 0.0 }),
            ("Tint", Op::Tint { rgb: [1.0, 0.4, 0.6], strength: 0.5 }),
            ("Opacity", Op::Opacity { factor: 1.0 }),
            ("Invert", Op::Invert),
            ("Blur", Op::Blur { sigma: 1.5 }),
            ("Sharpen", Op::Sharpen { amount: 0.8, sigma: 1.2 }),
            // no grain (the dither when saving already hides the steps) and no room for the fade unless osu! draws it by its middle
            ("Deband", Op::Deband { radius: 64.0, threshold: 3.0, iterations: 4, grain: 0.0, grain_size: 1.0, kind: Grain::None, mono: true, room: centered, luma: LumaScale::off(), limit: 0.0, elast: 3.0, protect: Mask { invert: true, ..Mask::off() }, adv: edit::Advanced::default(), target: Target::Both }),
            ("Dehalo", Op::Dehalo(Dehalo::default())),
            ("Denoise", Op::Denoise(Denoise::default())),
            ("Anti-alias", Op::AntiAlias(AntiAlias::default())),
            ]
}

pub(super) fn edits_page(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    th::section_header(ui, "Edits");
    if ed.source.is_none() {
        th::note(ui, "Pick an element on the Elements page to edit it.");
        return;
    }
    if let Some(p) = &ed.current {
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let (w, h) = ed.out_dims();
        small_line(ui, &format!("{name}  ·  {} × {} → {w} × {h}", ed.source.as_ref().map_or(0, |s| s.w), ed.source.as_ref().map_or(0, |s| s.h)));
    }
    let before = ed.steps.clone();
    let mut changed = false;
    {
        // undo and redo, and the way to add an edit
        let tx = h.tx.clone();
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            if th::button(ui, "Undo", Kind::Dark, !ed.undo.is_empty()).on_hover_text("Undo the last change to the edits (Ctrl+Z)").clicked() {
                ed.undo(&tx);
            }
            if th::button(ui, "Redo", Kind::Dark, !ed.redo.is_empty()).on_hover_text("Redo it (Ctrl+Y)").clicked() {
                ed.redo(&tx);
            }
            if th::button_fixed(ui, 112.0, if ed.add_open { "Cancel" } else { "+ Add edit" }, Kind::Accent, true).clicked() {
                ed.add_open = !ed.add_open;
            }
        });
        ui.add_space(8.0);
    }
    if ed.add_open {
        let (cw, ch) = ed.out_dims();
        let centered = ed.current.as_ref().and_then(|p| p.file_stem()).is_some_and(|s| engine::elements::is_centered(&s.to_string_lossy()));
        let items = add_menu_items(cw, ch, centered);
        let labels: Vec<&str> = items.iter().map(|(l, _)| *l).collect();
        if let Some(i) = th::button_grid(ui, &labels, 2, Kind::Dark) {
            // the new edit is open and the others fold away, so that its settings are in view
            for step in &mut ed.steps {
                step.folded = true;
            }
            ed.steps.push(Step::new(items[i].1.clone()));
            ed.bufs.clear();
            ed.add_open = false;
            changed = true;
        }
        ui.add_space(6.0);
    }
    let (mut remove, mut up, mut down, mut toggle_vis) = (None, None, None, None);
    let n = ed.steps.len();
    for i in 0..n {
        let (iw, ih) = ed.input_dims(i);
        let (folded, is_off) = (ed.steps[i].folded, !ed.steps[i].on);
        // a title line: fold, name, and the buttons that toggle, move and remove the edit
        let width = ui.available_width() - 22.0;
        let (r, _) = ui.allocate_exact_size(Vec2::new(width + 22.0, 36.0), Sense::hover());
        let r = Rect::from_min_size(r.min + Vec2::new(12.0, 3.0), Vec2::new(width, 30.0));
        let head = ui.interact(r, ui.scope_id().with(("head", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hh = th::ease(ui, head.id.with("h"), head.hovered());
        ui.painter().rect_filled(r, CornerRadius::same(6), th::lerp_c(BACKGROUND5, th::lighten(BACKGROUND5, 0.04), hh));
        // the fold arrow
        let c = r.left_center() + Vec2::new(16.0, 0.0);
        let arrow = if folded { vec![c + Vec2::new(-2.5, -4.5), c + Vec2::new(3.0, 0.0), c + Vec2::new(-2.5, 4.5)] } else { vec![c + Vec2::new(-4.5, -2.5), c + Vec2::new(0.0, 3.0), c + Vec2::new(4.5, -2.5)] };
        ui.painter().add(egui::Shape::convex_polygon(arrow, if is_off { LIGHT3 } else { LIGHT1 }, Stroke::NONE));
        let title_font = FontId::new(15.0, th::semibold());
        let title_budget = (r.width() - 32.0 - 122.0).max(40.0);
        let title = th::fit_text(ui.painter(), &format!("{}. {}", i + 1, ed.steps[i].op.name()), &title_font, title_budget);
        ui.painter().text(r.left_center() + Vec2::new(32.0, 0.0), Align2::LEFT_CENTER, title, title_font, if is_off { LIGHT3 } else { CONTENT1 });
        let icon_btn = |ui: &mut Ui, id: &str, right: f32, tip: &str, draw: &dyn Fn(&egui::Painter, Pos2, Color32)| -> bool {
            let b = Rect::from_center_size(Pos2::new(r.right() - right, r.center().y), Vec2::new(26.0, 24.0));
            let resp = ui.interact(b, ui.scope_id().with((id, i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
            let h = th::ease(ui, resp.id.with("h"), resp.hovered());
            if h > 0.01 {
                ui.painter().rect_filled(b, CornerRadius::same(5), Color32::from_rgba_unmultiplied(DARK3.r(), DARK3.g(), DARK3.b(), (h * 255.0) as u8));
            }
            draw(ui.painter(), b.center(), th::lerp_c(LIGHT1, CONTENT1, h));
            th::control(ui, &resp, b, 5, th::named(egui::Role::Button, true, tip));
            resp.clicked()
        };
        let mut clicked_btn = false;
        if icon_btn(ui, "rm", 16.0, "Remove this edit", &|p, c, col| {
            p.line_segment([c + Vec2::new(-4.5, -4.5), c + Vec2::new(4.5, 4.5)], Stroke::new(1.8, col));
            p.line_segment([c + Vec2::new(-4.5, 4.5), c + Vec2::new(4.5, -4.5)], Stroke::new(1.8, col));
        }) {
            remove = Some(i);
            clicked_btn = true;
        }
        if i + 1 < n && icon_btn(ui, "dn", 44.0, "Move down (later)", &|p, c, col| {
            p.add(egui::Shape::line(vec![c + Vec2::new(-4.5, -2.0), c + Vec2::new(0.0, 2.5), c + Vec2::new(4.5, -2.0)], Stroke::new(1.8, col)));
        }) {
            down = Some(i);
            clicked_btn = true;
        }
        if i > 0 && icon_btn(ui, "up", 72.0, "Move up (earlier)", &|p, c, col| {
            p.add(egui::Shape::line(vec![c + Vec2::new(-4.5, 2.0), c + Vec2::new(0.0, -2.5), c + Vec2::new(4.5, 2.0)], Stroke::new(1.8, col)));
        }) {
            up = Some(i);
            clicked_btn = true;
        }
        if icon_btn(ui, "vis", 100.0, if is_off { "Show this edit (currently hidden)" } else { "Hide this edit (bypass)" }, &|p, c, col| {
            let ec = if is_off { LIGHT3 } else { col };
            let pts_top: Vec<Pos2> = (-4..=4).map(|k| { let t = k as f32 / 4.0; c + Vec2::new(t * 7.0, -(1.0 - t * t) * 4.2) }).collect();
            let pts_bot: Vec<Pos2> = (-4..=4).map(|k| { let t = k as f32 / 4.0; c + Vec2::new(t * 7.0, (1.0 - t * t) * 4.2) }).collect();
            p.add(egui::Shape::line(pts_top, Stroke::new(1.5, ec)));
            p.add(egui::Shape::line(pts_bot, Stroke::new(1.5, ec)));
            p.circle_filled(c, 2.0, ec);
            if is_off {
                p.line_segment([c + Vec2::new(-6.0, 5.5), c + Vec2::new(6.0, -5.5)], Stroke::new(1.8, PINK3));
            }
        }) {
            toggle_vis = Some(i);
            clicked_btn = true;
        }
        if head.clicked() && !clicked_btn {
            ed.steps[i].folded = !folded;
        }
        if !folded {
            let hd = ed.current.as_ref().and_then(|p| p.file_stem()).is_some_and(|s| s.to_string_lossy().to_lowercase().ends_with("@2x"));
            let SkinEditor { steps, bufs, keep_aspect, .. } = ed;
            changed |= op_controls(ui, bufs, &mut steps[i].op, i, (iw, ih), keep_aspect, hd);
        }
        ui.add_space(6.0);
    }
    let mut vis_changed = false;
    if let Some(i) = toggle_vis {
        ed.steps[i].on = !ed.steps[i].on;
        vis_changed = true;
    }
    if let Some(i) = remove {
        ed.steps.remove(i);
    }
    if let Some(i) = up {
        ed.steps.swap(i - 1, i);
    }
    if let Some(i) = down {
        ed.steps.swap(i, i + 1);
    }
    let moved = remove.is_some() || up.is_some() || down.is_some();
    if moved {
        ed.bufs.clear();
        changed = true;
    }
    if n == 0 && !ed.add_open {
        th::note(ui, "No edits yet. Add one with + Add edit; they apply from the first to the last.");
    }
    if n > 1 && th::button_wide(ui, "Remove every edit", Kind::Dark, true).clicked() {
        ed.steps.clear();
        ed.bufs.clear();
        changed = true;
    }
    th::switch_row(ui, "sk-keep", "Carry edits to the next element", &mut ed.keep_edits);
    // Saved reusable filter presets
    ed.ensure_presets();
    // (only once there is a preset to use or edits to keep as one)
    if !ed.presets.is_empty() || !ed.steps.is_empty() {
        th::subsection_header(ui, "Filter presets");
    }
    if !ed.presets.is_empty() {
        let names: Vec<String> = ed.presets.iter().map(|(n, _)| n.clone()).collect();
        if let Some(k) = th::dropdown_row(ui, "sk-preset-load", "Apply saved preset", "Choose a preset...", &names) {
            let ops = ed.presets[k].1.clone();
            ed.set_ops(ops);
            ed.bufs.clear();
            changed = true;
        }
        if let Some(k) = th::dropdown_row(ui, "sk-preset-del", "Delete a preset...", "Pick preset to delete...", &names) {
            let name = ed.presets[k].0.clone();
            h.confirm(crate::studio::PendingConfirm::DeletePreset(k, name));
        }
    }
    if !ed.steps.is_empty() {
        th::text_row(ui, "sk-preset-name", "Preset name", &mut ed.preset_name);
        if th::button_wide(ui, "Save current edits as preset", Kind::Dark, !ed.preset_name.trim().is_empty()).clicked() {
            let name = ed.preset_name.trim().to_string();
            let active_ops = ed.active_ops();
            if !active_ops.is_empty() {
                if let Some(slot) = ed.presets.iter_mut().find(|(n, _)| n == &name) {
                    slot.1 = active_ops;
                } else {
                    ed.presets.push((name.clone(), active_ops));
                }
                ed.save_presets();
                ed.preset_name.clear();
                *h.status = format!("Saved preset \"{name}\"");
            }
        }
    }
    // the edits on many pictures at once: the frames of this animation, or every (filtered) picture
    let active_ops = ed.active_ops();
    let skin_dir = ed.dir.clone();
    if let (Some(dir), Some(cur)) = (skin_dir, ed.current.clone()) {
        let frames = ed.frames_of(&cur);
        let q = ed.filter.trim().to_lowercase();
        let targets: Vec<PathBuf> = ed.files.iter().filter(|f| q.is_empty() || f.name.to_lowercase().contains(&q)).map(|f| f.path.clone()).collect();
        let (many_frames, many) = (frames.len() > 1, targets.len() > 1);
        if !active_ops.is_empty() && (many_frames || many) || ed.last_batch {
            th::subsection_header(ui, "Batch apply");
        }
        if !active_ops.is_empty() && many_frames {
            let base = engine::elements::split_name(&cur.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()).0;
            if th::button_wide(ui, &format!("Apply to all {} frames of {base}", frames.len()), Kind::Purple, true).on_hover_text("The same edits on every frame of this animation, sized to each one.").clicked() {
                run_batch(ed, h, frames, active_ops.clone());
            }
        }
        // sizes in pixels follow each picture (`Op::for_picture`)
        let batch_tip = "Sizes in pixels follow each element: an @2x gets twice the blur radius of a 1x, a resize keeps its proportions, and a crop is only done on elements of this size.";
        if !active_ops.is_empty() && many {
            let lbl = if q.is_empty() { format!("Apply to all {} elements", targets.len()) } else { format!("Apply to {} filtered elements", targets.len()) };
            if th::button_wide(ui, &lbl, Kind::Dark, true).on_hover_text(batch_tip).clicked() {
                run_batch(ed, h, targets, active_ops.clone());
            }
        }
        if ed.last_batch && th::button_wide(ui, "Undo the last batch", Kind::Dark, true).on_hover_text("Put back every file the last batch changed or made").clicked() {
            undo_batch(ed, h, &dir);
        }
    }
    let ops_changed = changed && !ed.steps.iter().map(|s| &s.op).eq(before.iter().map(|s| &s.op));
    if vis_changed || ops_changed {
        // (a slider dragged is one step; adding, removing, moving or hiding an edit is a step of its own)
        let discrete = vis_changed || moved || ed.steps.len() != before.len();
        ed.push_undo(before, !discrete);
        ed.dirty = true;
        let tx = h.tx.clone();
        ed.recompute(&tx);
    }
}

/// The pictures of the skin that are frames of the same animation as `path`, at its resolution (`path` among them), by frame.
impl SkinEditor {
    pub fn frames_of(&self, path: &Path) -> Vec<PathBuf> {
        let part = |p: &Path| engine::elements::split_name(&p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        let (base, frame, hd) = part(path);
        if frame.is_none() {
            return vec![];
        }
        let mut found: Vec<(u32, PathBuf)> = self
            .files
            .iter()
            .filter(|f| f.path.parent() == path.parent())
            .filter_map(|f| {
                let (b, fr, h) = part(&f.path);
                (b == base && h == hd).then_some((fr?, f.path.clone()))
            })
            .collect();
        found.sort();
        found.into_iter().map(|(_, p)| p).collect()
    }
}

/// Does `ops` (set up on the picture that is open) on every one of `targets`, on a worker. Each picture gets the edits as they fit
/// it (`Op::for_picture`: sizes in pixels follow its resolution, a resize its size, a crop only a picture of the same size). With
/// `Config::save_1x`, an @2x brings its 1x along and a 1x whose @2x is in the batch is made from that one. Every file it changes or
/// makes is kept in `.skin-studio-backup/last-batch` first, for "Undo the last batch" (`UndoRecord`).
pub(super) fn run_batch(ed: &mut SkinEditor, h: &mut Host, targets: Vec<PathBuf>, ops: Vec<Op>) {
    let (Some(dir), Some(reference), Some(src)) = (ed.dir.clone(), ed.current.clone(), ed.source.clone()) else { return };
    let (output, save_1x) = (ed.output, h.cfg.save_1x);
    let tx = h.tx.clone();
    *h.status = format!("Applying edits to {} elements...", targets.len());
    std::thread::spawn(move || {
        // the size of the open picture before each edit
        let mut ref_dims = Vec::with_capacity(ops.len());
        let mut im = (*src).clone();
        for op in &ops {
            ref_dims.push((im.w, im.h));
            im = edit::apply(&im, op);
        }
        let mut record = UndoRecord::start(&dir, "batch");
        let in_batch: std::collections::HashSet<PathBuf> = targets.iter().cloned().collect();
        let (mut done, mut skipped, mut failed, mut cropless) = (0usize, 0usize, 0usize, 0usize);
        let mut modified = Vec::new();
        for p in &targets {
            // its @2x is in the batch too and writes it
            if save_1x && in_batch.contains(&p.with_file_name(format!("{}@2x.png", p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()))) {
                continue;
            }
            let Ok(img) = files::load_picture(p) else { failed += 1; continue };
            if img.w <= 1 && img.h <= 1 {
                skipped += 1;
                continue;
            }
            let k = resolution_ratio(&reference, p);
            let mut cur = img;
            for (op, from) in ops.iter().zip(&ref_dims) {
                match op.for_picture(*from, (cur.w, cur.h), k) {
                    Some(o) => cur = edit::apply(&cur, &o),
                    None => cropless += 1,
                }
            }
            record.keep(p);
            let _ = back_up_once(p);
            if files::save_picture(p, &cur, output).is_err() {
                failed += 1;
                continue;
            }
            done += 1;
            modified.push(p.clone());
            if save_1x {
                if let Some(one) = one_x_of(p) {
                    record.keep(&one);
                    if write_1x(p, &cur, output).is_ok() {
                        modified.push(one);
                    }
                }
            }
        }
        record.finish();
        let mut msg = format!("Batch applied to {done} elements");
        if skipped + failed > 0 {
            msg += &format!(" ({skipped} skipped, {failed} failed)");
        }
        if cropless > 0 {
            msg += &format!("; the crop was left out on {cropless} elements of another size");
        }
        let _ = tx.send(Msg::SkinReloadFiles { msg, modified, resolved_downscale: None });
    });
}

/// Puts back what the last batch or mix changed (from `.skin-studio-backup/last-batch`) and removes the files it made.
pub fn undo_batch(ed: &mut SkinEditor, h: &mut Host, dir: &Path) {
    let undo = dir.join(".skin-studio-backup").join("last-batch");
    let kind = std::fs::read_to_string(undo.join(".kind")).unwrap_or_else(|_| "batch".into());
    let mut modified = Vec::new();
    let mut stack = vec![undo.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if e.file_name() != ".made" && e.file_name() != ".kind" {
                if let Ok(rel) = p.strip_prefix(&undo) {
                    let to = dir.join(rel);
                    if std::fs::copy(&p, &to).is_ok() {
                        modified.push(to);
                    }
                }
            }
        }
    }
    for rel in std::fs::read_to_string(undo.join(".made")).unwrap_or_default().lines().filter(|l| !l.is_empty()) {
        let p = dir.join(rel);
        if std::fs::remove_file(&p).is_ok() {
            modified.push(p);
        }
    }
    let _ = std::fs::remove_dir_all(&undo);
    let tx = h.tx.clone();
    ed.after_disk_mutation(&modified, None, &tx);
    *h.status = format!("Put back {} files from before the last {}", modified.len(), kind.trim());
}
