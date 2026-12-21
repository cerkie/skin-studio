//! The scan, create, skin.ini and output pages.
use super::*;

/// Skin-wide artifact scanner: finds poor 1x downscales (compared to @2x), banding, bright/dark haloing, aliasing, and noise.
pub(super) fn scan_page(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    th::section_header(ui, "Scan");
    let Some(dir) = ed.dir.clone() else {
        th::note(ui, "Open a skin folder or .osk on the Elements page to scan it.");
        return;
    };
    let btn_label = if ed.scan_running { "Scanning..." } else { "Scan skin for issues" };
    if th::button_wide(ui, btn_label, Kind::Accent, !ed.scan_running).on_hover_text("Checks every PNG for poor 1x downscales, banding, halos, aliasing and noise, and the skin as a whole: skin.ini, 1x and @2x pairs, file sizes and animation frames. 1×1 blank files are skipped.").clicked() {
        ed.scan_running = true;
        *h.status = "Scanning skin assets...".into();
        let tx = h.tx.clone();
        let filling = ed.filling();
        std::thread::spawn(move || {
            // (a skin still being filled is finished first)
            if let Some(f) = filling {
                let _ = f.finish();
            }
            let report = engine::scan::scan_skin(&dir);
            let _ = tx.send(Msg::SkinScanDone(report));
        });
    }
    missing_elements(ui, ed);
    let Some(report) = ed.scan_report.clone() else { return };
    let clean = report.total_files.saturating_sub(report.flagged.len() + report.skipped_blank);
    small_line(ui, &format!("{} files · {} flagged · {} clean · {} blank", report.total_files, report.flagged.len(), clean, report.skipped_blank));
    if !report.notes.is_empty() {
        th::subsection_header(ui, &format!("The skin as a whole ({})", report.notes.len()));
        for n in &report.notes {
            note_row(ui, n.file.as_deref().unwrap_or("Skin"), &n.text, n.severity);
        }
    }
    if report.flagged.is_empty() {
        th::note(ui, "No picture has an issue.");
        return;
    }
    th::subsection_header(ui, &format!("Elements ({})", report.flagged.len()));
    let fixable_count = report.flagged.iter().filter(|item| {
        (item.pair_2x.is_some() && item.issues.iter().any(|i| matches!(i.kind, engine::scan::IssueKind::PoorDownscale))) || !item.suggested_ops.is_empty()
    }).count();
    if fixable_count > 0 && th::button_wide(ui, &format!("Apply suggested fixes to all {fixable_count} flagged"), Kind::Purple, true).on_hover_text("Runs every suggested fix (including clean 1x downscales from @2x) in one undoable batch. Originals are backed up first.").clicked() {
        let items: Vec<_> = report.flagged.iter().map(|i| (i.path.clone(), i.pair_2x.clone(), i.issues.iter().any(|k| matches!(k.kind, engine::scan::IssueKind::PoorDownscale)), i.suggested_ops.clone())).collect();
        let (dir_b, output, save_1x, tx) = (ed.dir.clone().unwrap_or_default(), ed.output, h.cfg.save_1x, h.tx.clone());
        *h.status = format!("Applying suggested fixes to {fixable_count} files...");
        std::thread::spawn(move || {
            let mut undo = files::UndoRecord::start(&dir_b, "scan");
            let mut modified = Vec::new();
            let mut fixed = 0usize;
            let mut failed = 0usize;
            for (path, pair_2x, poor_ds, ops) in items {
                if poor_ds {
                    if let Some(p2) = pair_2x {
                        if let Ok(hi) = files::load_picture(&p2) {
                            undo.keep(&path);
                            let _ = files::back_up_once(&path);
                            let out = edit::resize(&hi, (hi.w / 2).max(1), (hi.h / 2).max(1), Resample::Smooth);
                            if files::save_picture(&path, &out, output).is_ok() {
                                fixed += 1;
                                modified.push(path);
                            } else {
                                failed += 1;
                            }
                            continue;
                        }
                    }
                }
                if !ops.is_empty() {
                    if let Ok(img) = files::load_picture(&path) {
                        let out = edit::apply_all(&img, &ops);
                        undo.keep(&path);
                        let _ = files::back_up_once(&path);
                        if files::save_picture(&path, &out, output).is_ok() {
                            fixed += 1;
                            modified.push(path.clone());
                            if save_1x {
                                if let Some(d1) = files::one_x_of(&path) {
                                    undo.keep(&d1);
                                    if let Ok(d) = files::write_1x(&path, &out, output) {
                                        modified.push(d);
                                    }
                                }
                            }
                        } else {
                            failed += 1;
                        }
                    } else {
                        failed += 1;
                    }
                }
            }
            undo.finish();
            let msg = if failed > 0 { format!("Applied fixes to {fixed} files ({failed} failed). Undo is available on the Output page.") } else { format!("Applied suggested fixes to {fixed} files. Undo is available on the Output page.") };
            let _ = tx.send(Msg::SkinReloadFiles { msg, modified, resolved_downscale: None });
        });
    }
    let mut inspect: Option<(PathBuf, Vec<Op>)> = None;
    let mut regen: Option<(PathBuf, PathBuf)> = None;
    for (idx, item) in report.flagged.iter().enumerate() {
        let width = ui.available_width() - 22.0;
        let tags: Vec<&str> = item.issues.iter().map(|i| i.label.as_str()).collect();
        let summary = tags.join(" · ");
        let has_regen = item.pair_2x.is_some() && item.issues.iter().any(|i| matches!(i.kind, engine::scan::IssueKind::PoorDownscale));
        let card_h = 92.0;
        let (r, _) = ui.allocate_exact_size(Vec2::new(width + 22.0, card_h + 6.0), Sense::hover());
        let r = Rect::from_min_size(r.min + Vec2::new(12.0, 2.0), Vec2::new(width, card_h));
        ui.painter().rect_filled(r, CornerRadius::same(6), CONTROL);
        // Thumbnail box (40x40, bottom at r.top() + 50)
        let tbox = Rect::from_min_size(r.min + Vec2::new(10.0, 10.0), Vec2::splat(40.0));
        ui.painter().rect_filled(tbox, CornerRadius::same(4), Color32::from_gray(0x22));
        if let Some((t, sz)) = ed.thumbs.get(&item.path) {
            let fit = (38.0 / sz[0].max(1) as f32).min(38.0 / sz[1].max(1) as f32);
            let size = Vec2::new(sz[0] as f32 * fit, sz[1] as f32 * fit).min(Vec2::splat(38.0));
            ui.painter().image(t.id(), Rect::from_center_size(tbox.center(), size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        let tx = tbox.right() + 10.0;
        // Row 1: full-width filename (never collides with dimensions)
        let nf = FontId::new(14.5, th::semibold());
        let name = th::fit_text(ui.painter(), &item.name, &nf, (r.right() - tx - 10.0).max(40.0));
        ui.painter().text(Pos2::new(tx, r.top() + 10.0), Align2::LEFT_TOP, name, nf, CONTENT1);
        // Row 2: issue tags on the left, measured dimensions on the right
        let dims_str = format!("{} × {}", item.dims.0, item.dims.1);
        let df = FontId::new(12.0, th::light());
        let dims_w = ui.painter().layout_no_wrap(dims_str.clone(), df.clone(), LIGHT3).size().x;
        let sf = FontId::new(12.5, FontFamily::Proportional);
        let shown_sum = th::fit_text(ui.painter(), &summary, &sf, (r.right() - tx - dims_w - 18.0).max(30.0));
        ui.painter().text(Pos2::new(tx, r.top() + 31.0), Align2::LEFT_TOP, shown_sum, sf, Color32::from_rgb(0xff, 0xad, 0x4d));
        ui.painter().text(Pos2::new(r.right() - 10.0, r.top() + 32.0), Align2::RIGHT_TOP, dims_str, df, LIGHT3);
        // Hovering the header always shows full filename, dimensions, and detailed per-issue findings
        let head_tip_rect = Rect::from_min_max(Pos2::new(tx, r.top() + 6.0), Pos2::new(r.right() - 6.0, r.top() + 52.0));
        let details = item.issues.iter().map(|i| format!("• {}: {}", i.label, i.detail)).collect::<Vec<_>>().join("\n");
        ui.interact(head_tip_rect, ui.scope_id().with(("sc-tip", idx)), Sense::hover())
            .on_hover_text(format!("{} ({} × {})\n{}", item.name, item.dims.0, item.dims.1, details));
        // Row 3: action buttons cleanly below thumbnail and text (y = r.top() + 58..82)
        let mut bx = r.left() + 10.0;
        let by = r.top() + 58.0;
        if has_regen {
            if let Some(p2) = &item.pair_2x {
                let br = Rect::from_min_size(Pos2::new(bx, by), Vec2::new(146.0, 24.0));
                if th::pill(ui, br, &format!("sc-rg-{idx}"), "Redo 1x from @2x", true, true, "Replace 1x with a clean zero-ringing downscale of @2x (backs up original)") {
                    regen = Some((item.path.clone(), p2.clone()));
                }
                bx += 152.0;
            }
        }
        let has_ops = !item.suggested_ops.is_empty();
        let ir = Rect::from_min_size(Pos2::new(bx, by), Vec2::new(if has_ops { 116.0 } else { 84.0 }, 24.0));
        let ilbl = if has_ops { "Inspect & fix" } else { "Inspect" };
        if th::pill(ui, ir, &format!("sc-in-{idx}"), ilbl, false, true, "Open in Split view with suggested edits loaded") {
            inspect = Some((item.path.clone(), item.suggested_ops.clone()));
        }
    }
    if let Some((dst_1x, src_2x)) = regen {
        let output = ed.output;
        let tx = h.tx.clone();
        let name = dst_1x.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        std::thread::spawn(move || {
            let (msg, ok) = match edit::load_png(&src_2x) {
                Ok(hi) => {
                    if let (Some(dir), Some(fname)) = (dst_1x.parent(), dst_1x.file_name()) {
                        let backup = dir.join(".skin-studio-backup");
                        let kept = backup.join(fname);
                        if dst_1x.is_file() && !kept.exists() {
                            let _ = std::fs::create_dir_all(&backup);
                            let _ = std::fs::copy(&dst_1x, &kept);
                        }
                    }
                    let out = edit::resize(&hi, (hi.w / 2).max(1), (hi.h / 2).max(1), Resample::Smooth);
                    match edit::save_png_with(&dst_1x, &out, output) {
                        Ok(()) => (format!("Regenerated {name} from @2x"), true),
                        Err(e) => (format!("Could not save {name}: {e}"), false),
                    }
                }
                Err(e) => (format!("Could not read @2x: {e}"), false),
            };
            let modified = if ok { vec![dst_1x.clone()] } else { vec![] };
            let resolved_downscale = ok.then_some(dst_1x);
            let _ = tx.send(Msg::SkinReloadFiles { msg, modified, resolved_downscale });
        });
    }
    if let Some((path, ops)) = inspect {
        let tx = h.tx.clone();
        if let Err(e) = ed.open_picture(&path, Some(&tx)) {
            *h.status = e;
        } else {
            if !ops.is_empty() {
                ed.set_ops(ops);
                ed.dirty = true;
                ed.recompute(&tx);
            }
            ed.show = Show::Split;
            ed.page = SkinPage::Edits;
        }
    }
}

/// A line of a list of findings: a dot by how bad it is, what it is about, and the text (wrapped).
fn note_row(ui: &mut Ui, title: &str, text: &str, severity: f32) {
    let width = ui.available_width() - 22.0;
    let tf = FontId::new(14.0, th::semibold());
    let bf = FontId::new(13.0, FontFamily::Proportional);
    let galley = ui.painter().layout(text.to_string(), bf, CONTENT2, (width - 34.0).max(60.0));
    let h = 26.0 + galley.size().y + 10.0;
    let (r, _) = ui.allocate_exact_size(Vec2::new(width + 22.0, h + 4.0), Sense::hover());
    let r = Rect::from_min_size(r.min + Vec2::new(12.0, 2.0), Vec2::new(width, h));
    ui.painter().rect_filled(r, CornerRadius::same(6), CONTROL);
    let dot = if severity >= 0.75 { PINK3 } else if severity >= 0.35 { Color32::from_rgb(0xff, 0xad, 0x4d) } else { LIGHT3 };
    ui.painter().circle_filled(Pos2::new(r.left() + 14.0, r.top() + 16.0), 4.0, dot);
    let shown = th::fit_text(ui.painter(), title, &tf, (width - 34.0).max(40.0));
    ui.painter().text(Pos2::new(r.left() + 26.0, r.top() + 8.0), Align2::LEFT_TOP, shown, tf, CONTENT1);
    ui.painter().galley(Pos2::new(r.left() + 26.0, r.top() + 28.0), galley, CONTENT2);
}

/// The standard elements the skin has no picture of, by group (a group opens on a click), each with what the game does without it and,
/// where the element creator has a template for it, a way to make it.
fn missing_elements(ui: &mut Ui, ed: &mut SkinEditor) {
    let stems: Vec<String> = ed.files.iter().map(|f| f.name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&f.name).to_string()).collect();
    let gone = engine::elements::missing(stems.iter().map(String::as_str));
    th::subsection_header(ui, &format!("Missing elements ({})", gone.len()));
    if gone.is_empty() {
        th::note(ui, "The skin has a picture of every standard element.");
        return;
    }
    let mut create: Option<&'static engine::elements::Element> = None;
    let mut groups: Vec<&str> = gone.iter().map(|e| e.group).collect();
    groups.dedup();
    for g in groups {
        let in_group: Vec<&&'static engine::elements::Element> = gone.iter().filter(|e| e.group == g).collect();
        let key = format!("missing-open:{g}");
        let open = ed.folded.contains(&key);
        // a title line like an edit card's: the fold arrow, then the group
        let width = ui.available_width() - 22.0;
        let (r, _) = ui.allocate_exact_size(Vec2::new(width + 22.0, 36.0), Sense::hover());
        let r = Rect::from_min_size(r.min + Vec2::new(12.0, 3.0), Vec2::new(width, 30.0));
        let head = ui.interact(r, ui.scope_id().with(("missing", g)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hh = th::ease(ui, head.id.with("h"), head.hovered());
        ui.painter().rect_filled(r, CornerRadius::same(6), th::lerp_c(BACKGROUND5, th::lighten(BACKGROUND5, 0.04), hh));
        let c = r.left_center() + Vec2::new(16.0, 0.0);
        let arrow = if !open { vec![c + Vec2::new(-2.5, -4.5), c + Vec2::new(3.0, 0.0), c + Vec2::new(-2.5, 4.5)] } else { vec![c + Vec2::new(-4.5, -2.5), c + Vec2::new(0.0, 3.0), c + Vec2::new(4.5, -2.5)] };
        ui.painter().add(egui::Shape::convex_polygon(arrow, LIGHT1, Stroke::NONE));
        ui.painter().text(r.left_center() + Vec2::new(32.0, 0.0), Align2::LEFT_CENTER, format!("{g} ({})", in_group.len()), FontId::new(15.0, th::semibold()), CONTENT1);
        if head.clicked() {
            if open {
                ed.folded.remove(&key);
            } else {
                ed.folded.insert(key);
            }
        }
        if !open {
            continue;
        }
        for e in in_group {
            let width = ui.available_width() - 22.0;
            let (r, _) = ui.allocate_exact_size(Vec2::new(width + 22.0, 52.0), Sense::hover());
            let r = Rect::from_min_size(r.min + Vec2::new(12.0, 2.0), Vec2::new(width, 48.0));
            ui.painter().rect_filled(r, CornerRadius::same(6), CONTROL);
            let room = if e.template.is_some() { width - 96.0 } else { width - 20.0 };
            let tf = FontId::new(14.0, th::semibold());
            let title = th::fit_text(ui.painter(), &format!("{}  ·  {}", e.label, e.name), &tf, room.max(40.0));
            ui.painter().text(Pos2::new(r.left() + 12.0, r.top() + 7.0), Align2::LEFT_TOP, title, tf, CONTENT1);
            let bf = FontId::new(12.5, th::light());
            let what = th::fit_text(ui.painter(), e.missing, &bf, room.max(40.0));
            ui.painter().text(Pos2::new(r.left() + 12.0, r.top() + 27.0), Align2::LEFT_TOP, what, bf, LIGHT3);
            if e.template.is_some() {
                let br = Rect::from_min_size(Pos2::new(r.right() - 82.0, r.center().y - 13.0), Vec2::new(72.0, 26.0));
                if th::pill(ui, br, &format!("mk-{}", e.name), "Create", false, true, "Start this element in the element creator") {
                    create = Some(e);
                }
            }
        }
    }
    if let Some(e) = create {
        let dir = ed.dir.clone();
        let cr = &mut ed.creator;
        if let Some(kind) = e.template {
            cr.select_kind(kind, dir.as_deref());
            // the element's own file name (the template is shared: a 300 (katu) is made from the 300)
            cr.doc.name = match e.frames {
                engine::elements::Frames::Plain => format!("{}0", e.name),
                _ => e.name.to_string(),
            };
        }
        ed.page = SkinPage::Create;
    }
}

pub(super) fn create_page(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    use crate::element_creator::CreatorAction as A;
    let dir = ed.dir.clone();
    match crate::element_creator::draw_panel(ui, &mut ed.creator, dir.as_deref()) {
        A::None => {}
        A::SaveToSkin => do_save_creator(ed, h),
        A::PreviewInGame => preview_element(ed, h),
        A::PickImage(i) => h.pick(PickKind::CreatorImage(i), How::File),
        A::PickFont(i) => h.pick(PickKind::CreatorFont(i), How::File),
        A::SendToEdits => {
            let img = ed.creator.ensure_rendered();
            let stem = ed.creator.doc.name.trim().to_string();
            let stem = if stem.is_empty() { ed.creator.doc.kind.file_stem() } else { stem };
            let target = ed.dir.as_ref().map(|d| d.join(format!("{stem}@2x.png"))).unwrap_or_else(|| PathBuf::from(format!("{stem}@2x.png")));
            ed.current = Some(target);
            ed.source = Some(img);
            ed.steps.clear();
            ed.undo.clear();
            ed.redo.clear();
            ed.dirty = true;
            ed.zoom = 0.0;
            ed.pan = Vec2::ZERO;
            ed.page = SkinPage::Edits;
            let tx = h.tx.clone();
            ed.recompute(&tx);
            *h.status = "Sent rendered @2x element to Edits".into();
        }
    }
}

/// Copies the files of a skin folder into `to` (and its sub folders, one level, as a skin has them), only those that are new or
/// changed since the last copy; hidden folders (the backups) stay out. A copy of another skin is thrown away first.
fn mirror_skin(from: &Path, to: &Path) -> Result<(), String> {
    let stamp = to.join(".copied-from");
    if std::fs::read_to_string(&stamp).ok().as_deref() != Some(&from.to_string_lossy()) {
        let _ = std::fs::remove_dir_all(to);
    }
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let copy_dir = |src: &Path, dst: &Path| -> Result<(), String> {
        std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for e in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            let (p, name) = (e.path(), e.file_name());
            if name.to_string_lossy().starts_with('.') || !p.is_file() {
                continue;
            }
            let d = dst.join(&name);
            let meta = |q: &Path| std::fs::metadata(q).ok().map(|m| (m.len(), m.modified().ok()));
            if meta(&p) != meta(&d) {
                std::fs::copy(&p, &d).map_err(|e| e.to_string())?;
                if let (Ok(m), Ok(f)) = (std::fs::metadata(&p).and_then(|m| m.modified()), std::fs::File::options().write(true).open(&d)) {
                    let _ = f.set_modified(m);
                }
            }
        }
        Ok(())
    };
    copy_dir(from, to)?;
    for e in std::fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        let name = e.file_name();
        if e.path().is_dir() && !name.to_string_lossy().starts_with('.') {
            copy_dir(&e.path(), &to.join(&name))?;
        }
    }
    std::fs::write(&stamp, from.to_string_lossy().as_bytes()).map_err(|e| e.to_string())
}

/// Plays the creator's element in game without touching the skin: the skin is copied to a folder of its own (only what changed since
/// the last time), the element's @2x and 1x are written into the copy, and the gameplay preview plays the copy until it is stopped.
fn preview_element(ed: &mut SkinEditor, h: &mut Host) {
    let Some(dir) = ed.dir.clone() else { return };
    let to = game::work_dir().join("element-preview");
    let cr = &mut ed.creator;
    let stem = cr.doc.name.trim().trim_end_matches(".png").trim_end_matches("@2x").trim().to_string();
    let stem = if stem.is_empty() { cr.doc.kind.file_stem() } else { stem };
    let img = cr.ensure_rendered();
    let written = mirror_skin(&dir, &to).and_then(|()| {
        // (an element with frames is shown by its first one: the game would take name-0 over name)
        let first = std::fs::read_dir(&to).ok().into_iter().flatten().flatten().any(|e| e.file_name().to_string_lossy().to_lowercase().starts_with(&format!("{}-0", stem.to_lowercase())));
        let name = if first { format!("{stem}-0") } else { stem.clone() };
        edit::save_png_with(&to.join(format!("{name}@2x.png")), &img, ed.output)?;
        let small = edit::resize(&img, img.w.div_ceil(2).max(1), img.h.div_ceil(2).max(1), Resample::Smooth);
        edit::save_png_with(&to.join(format!("{name}.png")), &small, ed.output)
    });
    match written {
        Ok(()) => {
            h.preview_element(to, stem.clone());
            *h.status = format!("Playing with {stem}: the skin itself is not changed");
        }
        Err(e) => *h.status = format!("Could not prepare the preview: {e}"),
    }
}

pub(super) fn ini_page(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    let has_dir = ed.dir.is_some();
    if crate::skin_ini::draw_page(ui, &mut ed.ini, has_dir) {
        do_save_ini(ed, h);
    }
}

/// How the picture is stored when it is saved.
pub(super) fn output_page(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    th::section_header(ui, "Output");
    if ed.source.is_some() {
        let (w, h) = ed.out_dims();
        small_line(ui, &format!("The result is {w} × {h} pixels"));
    }
    let mut out = ed.output;
    th::tipped(ui, "Edits are done in 32-bit float; only the saved file is rounded to 8 bit, dithered for how osu! draws it. Files are always 8 bit: osu! rounds finer files down without dither, which brings the bands back.", |ui| th::switch_row(ui, "outdither", "Dither when rounding to 8 bit", &mut out.dither));
    if out != ed.output {
        ed.output = out;
        let tx = h.tx.clone();
        ed.recompute(&tx);
    }
    th::subsection_header(ui, "Scale full skin (@2x / 1x)");
    let has_dir = ed.dir.is_some();
    th::tipped(ui, "Made by area-averaging, so it has no ringing; the old 1x is backed up first.", |ui| th::switch_row(ui, "save-1x", "Saving an @2x also writes its 1x", &mut h.cfg.save_1x));
    let down_tip = "Area-averaged, so there is no ringing. 1×1 blank PNGs are skipped, and overwritten files are backed up into .skin-studio-backup.";
    if th::button_wide(ui, "Generate missing 1x from @2x", Kind::Purple, has_dir).on_hover_text(down_tip).clicked() {
        run_skin_scale(ed, h, ScaleJob::DownMissing);
    }
    if th::button_wide(ui, "Regenerate all 1x from @2x", Kind::Dark, has_dir).on_hover_text(down_tip).clicked() {
        run_skin_scale(ed, h, ScaleJob::DownAll);
    }
    let modes: Vec<String> = Resample::ALL.iter().map(|m| m.name().to_string()).collect();
    if let Some(k) = th::dropdown_row(ui, "scaleupmode", "Upscale mode (1x → @2x)", ed.scale_up_mode.name(), &modes) {
        ed.scale_up_mode = Resample::ALL[k];
    }
    if th::button_wide(ui, "Generate missing @2x from 1x", Kind::Dark, has_dir).on_hover_text("Made with the upscale mode above. 1×1 blank PNGs are skipped.").clicked() {
        run_skin_scale(ed, h, ScaleJob::UpMissing(ed.scale_up_mode));
    }
    // Backup restore viewer (uses the cached `backups` list, so no filesystem I/O per frame)
    if let Some(dir) = ed.dir.clone() {
        if ed.last_batch {
            th::subsection_header(ui, "Last batch / scan fix");
            if th::button_wide(ui, "Undo the last batch", Kind::Purple, true).on_hover_text("Put back every file changed or created by the last batch, scan fix, or sound trim").clicked() {
                undo_batch(ed, h, &dir);
            }
        }
        let backups = ed.backups.clone();
        if !backups.is_empty() {
            th::subsection_header(ui, &format!("Backups ({})", backups.len()));
            if th::button_wide(ui, "Restore all original backups...", Kind::Dark, true).on_hover_text("Copy every original backup back over the edited files (asks for confirmation first)").clicked() {
                h.confirm(crate::studio::PendingConfirm::RestoreAllBackups);
            }
            for (idx, (shown_name, bp, dest)) in backups.iter().enumerate() {
                let width = ui.available_width() - 22.0;
                let (r, _) = ui.allocate_exact_size(Vec2::new(width + 22.0, 36.0), Sense::hover());
                let r = Rect::from_min_size(r.min + Vec2::new(12.0, 2.0), Vec2::new(width, 32.0));
                ui.painter().rect_filled(r, CornerRadius::same(5), CONTROL);
                let nf = FontId::new(13.5, FontFamily::Proportional);
                let shown = th::fit_text(ui.painter(), shown_name, &nf, (r.width() - 86.0).max(30.0));
                let cut = shown != *shown_name;
                ui.painter().text(r.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, shown, nf, CONTENT2);
                if cut {
                    ui.interact(Rect::from_min_max(r.min, Pos2::new(r.right() - 78.0, r.bottom())), ui.scope_id().with(("bk-tip", idx)), Sense::hover()).on_hover_text(shown_name);
                }
                let br = Rect::from_center_size(Pos2::new(r.right() - 40.0, r.center().y), Vec2::new(66.0, 24.0));
                if th::pill(ui, br, &format!("bk-r-{idx}"), "Restore", false, true, "Copy original backup back over the edited file") {
                    match std::fs::copy(bp, dest) {
                        Ok(_) => {
                            let tx = h.tx.clone();
                            ed.stash.remove(dest);
                            if shown_name.eq_ignore_ascii_case("skin.ini") {
                                ed.ini = crate::skin_ini::SkinIniDoc::load_from_dir(&dir);
                            } else {
                                ed.after_disk_mutation(std::slice::from_ref(dest), None, &tx);
                            }
                            h.skin_changed();
                            *h.status = format!("Restored {shown_name}");
                        }
                        Err(e) => *h.status = format!("Could not restore {shown_name}: {e}"),
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ScaleJob {
    DownMissing,
    DownAll,
    UpMissing(Resample),
}

fn run_skin_scale(ed: &mut SkinEditor, h: &mut Host, job: ScaleJob) {
    let Some(dir) = ed.dir.clone() else { return };
    let output = ed.output;
    let tx = h.tx.clone();
    *h.status = "Scaling skin elements...".into();
    std::thread::spawn(move || {
        let files = list_pngs(&dir);
        let mut made = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;
        let mut modified = Vec::new();
        for f in files {
            let p = f.path;
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
            let Some(parent) = p.parent() else { continue };
            let is_2x = stem.ends_with("@2x");
            match job {
                ScaleJob::DownMissing | ScaleJob::DownAll => {
                    if !is_2x {
                        continue;
                    }
                    let base = &stem[..stem.len() - 3];
                    let dest = parent.join(format!("{base}.png"));
                    if matches!(job, ScaleJob::DownMissing) && dest.exists() {
                        skipped += 1;
                        continue;
                    }
                    let Ok(img) = edit::load_png(&p) else { failed += 1; continue };
                    if img.w <= 1 && img.h <= 1 {
                        skipped += 1;
                        continue;
                    }
                    if dest.is_file() {
                        let backup = parent.join(".skin-studio-backup");
                        let kept = backup.join(format!("{base}.png"));
                        if !kept.exists() {
                            let _ = std::fs::create_dir_all(&backup);
                            let _ = std::fs::copy(&dest, &kept);
                        }
                    }
                    let out = edit::resize(&img, (img.w / 2).max(1), (img.h / 2).max(1), Resample::Smooth);
                    if edit::save_png_with(&dest, &out, output).is_ok() { made += 1; modified.push(dest); } else { failed += 1; }
                }
                ScaleJob::UpMissing(mode) => {
                    if is_2x {
                        continue;
                    }
                    let dest = parent.join(format!("{stem}@2x.png"));
                    if dest.exists() {
                        skipped += 1;
                        continue;
                    }
                    let Ok(img) = edit::load_png(&p) else { failed += 1; continue };
                    if img.w <= 1 && img.h <= 1 {
                        skipped += 1;
                        continue;
                    }
                    let out = edit::resize(&img, img.w * 2, img.h * 2, mode);
                    if edit::save_png_with(&dest, &out, output).is_ok() { made += 1; modified.push(dest); } else { failed += 1; }
                }
            }
        }
        let msg = if failed > 0 {
            format!("Scaled {made} elements ({skipped} skipped, {failed} failed)")
        } else {
            format!("Scaled {made} elements ({skipped} skipped)")
        };
        let _ = tx.send(Msg::SkinReloadFiles { msg, modified, resolved_downscale: None });
    });
}
