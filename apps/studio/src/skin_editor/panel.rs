//! The panel of the skin editor: the rail of pages, search, the elements page, and the canvas while nothing is open.
use super::*;

const PANEL_W: f32 = 470.0;
const SIDEBAR_W: f32 = 152.0;

/// The whole skin editor under the toolbar: a panel on the left that is laid out like the one of the Followpoints tab (a rail of pages and the
/// page next to it), the picture on the right.
pub fn draw(root: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    ed.live_viewport = None;
    // (the 1x / @2x switch in the Zoom menu is kept with the other choices)
    if ed.pair_zoom != h.cfg.pair_zoom {
        h.cfg.pair_zoom = ed.pair_zoom;
    }
    if std::mem::take(&mut ed.close_requested) {
        if ed.unsaved_count() > 0 {
            h.confirm(crate::studio::PendingConfirm::CloseSkin);
        } else {
            ed.close_skin();
        }
    }
    if let Some(p) = ed.open_requested.take() {
        if ed.unsaved_count() > 0 {
            h.confirm(crate::studio::PendingConfirm::OpenSkin(p));
        } else {
            open_preview_skin(ed, h, &p);
        }
    }
    // Ctrl+Z/Y for the edit list, plus canvas shortcuts (F/0 = Fit, 1 = 100%, B/\ = Before/After, S = Split) when not typing or in a popup
    if !root.ctx().memory(|m| m.focused().is_some()) {
        let popup_open = egui::Popup::is_any_open(root.ctx());
        let (redo_k, undo_k, fit_k, one_k, cmp_k, split_k) = root.input_mut(|i| {
            let none = egui::Modifiers::NONE;
            (
                i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z),
                !popup_open && (i.consume_key(none, egui::Key::F) || i.consume_key(none, egui::Key::Num0)),
                !popup_open && i.consume_key(none, egui::Key::Num1),
                !popup_open && (i.consume_key(none, egui::Key::B) || i.consume_key(none, egui::Key::Backslash)),
                !popup_open && i.consume_key(none, egui::Key::S),
            )
        });
        let tx = h.tx.clone();
        if redo_k {
            if ed.page == SkinPage::Create {
                ed.creator.redo();
            } else if ed.page == SkinPage::Sounds {
                ed.sounds.do_redo();
            } else {
                ed.redo(&tx);
            }
        } else if undo_k {
            if ed.page == SkinPage::Create {
                ed.creator.undo();
            } else if ed.page == SkinPage::Sounds {
                ed.sounds.do_undo();
            } else {
                ed.undo(&tx);
            }
        }
        if ed.source.is_some() || ed.page == SkinPage::Create {
            if fit_k {
                ed.zoom = 0.0;
                ed.pan = Vec2::ZERO;
            } else if one_k {
                ed.zoom = 1.0 / root.ctx().pixels_per_point();
                ed.pan = Vec2::ZERO;
            } else if cmp_k {
                ed.show = if ed.show == Show::Before { Show::After } else { Show::Before };
            } else if split_k {
                ed.show = Show::Split;
            }
        }
    }
    let mut panel_open = h.cfg.panel_open;
    let restore = th::slide_time(root.ctx(), 0.22);
    egui::Panel::left("skin_panel").exact_size(PANEL_W).resizable(false).frame(egui::Frame::new().fill(BACKGROUND4).inner_margin(egui::Margin::ZERO)).show_collapsible(root, &mut panel_open, |ui| {
        restore();
        let full = ui.max_rect();
        let side = Rect::from_min_max(full.min, Pos2::new(full.left() + SIDEBAR_W, full.bottom()));
        let body = Rect::from_min_max(Pos2::new(full.left() + SIDEBAR_W, full.top()), full.max);
        th::vgradient(ui.painter(), body, th::lighten(BACKGROUND4, 0.05), th::darken(BACKGROUND4, 0.08));
        th::vgradient(ui.painter(), side, th::lighten(BACKGROUND5, 0.03), th::darken(BACKGROUND5, 0.12));
        for i in 0..14 {
            let x = full.right() + i as f32 * 1.6;
            ui.painter().rect_filled(Rect::from_min_max(Pos2::new(x, full.top()), Pos2::new(x + 1.7, full.bottom())), 0.0, Color32::from_black_alpha((70.0 * (1.0 - i as f32 / 14.0).powi(2)) as u8));
        }
        let searching = ed.search_open || !ed.search.trim().is_empty();
        ui.scope_builder(egui::UiBuilder::new().max_rect(side), |ui| {
            ui.add_space(10.0);
            let mut item = |ui: &mut Ui, page: SkinPage, name: &str, icon: usize| {
                let resp = th::sidebar_item(ui, name, icon, ed.page == page && !searching);
                let show_dot = match page {
                    SkinPage::Edits => ed.dirty || !ed.stash.is_empty(),
                    SkinPage::Sounds => ed.sounds.has_unsaved(),
                    SkinPage::Ini => ed.ini.dirty,
                    SkinPage::Create => ed.creator.dirty,
                    _ => false,
                };
                if show_dot {
                    ui.painter().circle_filled(Pos2::new(resp.rect.right() - 18.0, resp.rect.center().y), 3.0, Color32::from_rgb(0xff, 0xad, 0x4d));
                }
                if resp.clicked() {
                    ed.page = page;
                    ed.search.clear();
                    ed.search_open = false;
                }
            };
            // the pages that work on the skin, in the order they are used: the elements and their edits, then what works on the
            // skin as a whole, then how it is written out (a little space between the groups)
            for (k, group) in RAIL.iter().enumerate() {
                if k > 0 {
                    ui.add_space(8.0);
                }
                for &(page, name, icon) in *group {
                    item(ui, page, name, icon);
                }
            }
            // the search sits with the pages, as in the Followpoints half; its box opens over the page while it is used
            ui.add_space(8.0);
            let open_search = th::sidebar_item(ui, "Search", 10, searching).clicked();
            // making a new element is something else: it has the bottom of the rail, under a line (just under the others when the
            // window is short)
            let y = (side.bottom() - 10.0 - 46.0).max(ui.cursor().top() + 17.0);
            ui.painter().line_segment([Pos2::new(side.left() + 22.0, y - 9.0), Pos2::new(side.right() - 16.0, y - 9.0)], Stroke::new(1.0, Color32::from_white_alpha(22)));
            ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_size(Pos2::new(side.left(), y), Vec2::new(side.width(), 46.0))), |ui| {
                item(ui, SkinPage::Create, "Create", 0);
            });
            if open_search {
                ed.search_open = true;
                ed.search_focus = true;
            }
        });
        if searching {
            search_page(ui, ed, body);
            return;
        }
        match ed.page {
            SkinPage::Elements => elements_page(ui, ed, h, body),
            SkinPage::Create => scrolled(ui, "skin-create", body, |ui| create_page(ui, ed, h)),
            SkinPage::Edits => scrolled(ui, "skin-edits", body, |ui| edits_page(ui, ed, h)),
            SkinPage::Sounds => crate::skin_sounds::sounds_page(ui, ed, h, body),
            SkinPage::Scan => scrolled(ui, "skin-scan", body, |ui| scan_page(ui, ed, h)),
            SkinPage::Ini => scrolled(ui, "skin-ini", body, |ui| ini_page(ui, ed, h)),
            SkinPage::Output => scrolled(ui, "skin-output", body, |ui| output_page(ui, ed, h)),
            SkinPage::Mix => scrolled(ui, "skin-mix", body, |ui| crate::skin_mix::mix_page(ui, ed, h)),
        }
    });
    restore();
    let central_fill = if ed.live_preview && ed.dir.is_some() { Color32::TRANSPARENT } else { BACKGROUND6 };
    egui::CentralPanel::default().frame(egui::Frame::new().fill(central_fill)).show(root, |ui| {
        canvas(ui, ed, h);
    });
}

/// The rail's pages in their groups: the elements and their edits; what works on the skin as a whole; how it is written out. (Create
/// has the bottom of the rail.)
const RAIL: [&[(SkinPage, &str, usize)]; 3] = [
    &[(SkinPage::Elements, "Elements", 1), (SkinPage::Edits, "Edits", 5), (SkinPage::Sounds, "Sounds", 12)],
    &[(SkinPage::Mix, "Mix", 11), (SkinPage::Scan, "Scan", 7), (SkinPage::Ini, "skin.ini", 3)],
    &[(SkinPage::Output, "Output", 9)],
];

/// What the skin editor's search finds besides the edits (which it finds by their names): the settings and actions of each page.
const SEARCHABLE: &[(SkinPage, &str)] = &[
    (SkinPage::Elements, "Elements list filter"), (SkinPage::Elements, "Skin to edit"), (SkinPage::Elements, "Open a skin (.osk)"), (SkinPage::Elements, "Open a skin folder"), (SkinPage::Elements, "Open a picture"),
    (SkinPage::Edits, "Add an edit"), (SkinPage::Edits, "Carry edits to the next element"), (SkinPage::Edits, "Filter presets"), (SkinPage::Edits, "Save current edits as preset"), (SkinPage::Edits, "Apply saved preset"),
    (SkinPage::Edits, "Batch apply to all elements"), (SkinPage::Edits, "Undo the last batch"), (SkinPage::Edits, "Remove every edit"),
    (SkinPage::Sounds, "Hitsounds waveform leading silence trim normalize WAV"),
    (SkinPage::Mix, "Bring parts of another skin into this one"), (SkinPage::Mix, "Make a new skin of parts"),
    (SkinPage::Scan, "Scan the skin for problems"), (SkinPage::Scan, "Missing elements"),
    (SkinPage::Ini, "Skin name"), (SkinPage::Ini, "Author"), (SkinPage::Ini, "Skin version"), (SkinPage::Ini, "Cursor: expand, centre, rotate"), (SkinPage::Ini, "Combo colors"), (SkinPage::Ini, "Slider border, track and ball colors"),
    (SkinPage::Ini, "Fonts: hit circle, score and combo prefix and overlap"), (SkinPage::Ini, "Layered hitsounds"), (SkinPage::Ini, "Spinner settings"), (SkinPage::Ini, "Song select text colors"),
    (SkinPage::Output, "Output format, dither"), (SkinPage::Output, "Save the 1x with the @2x"), (SkinPage::Output, "Scale full skin @2x 1x"), (SkinPage::Output, "Generate missing @2x from 1x"),
    (SkinPage::Output, "Generate missing 1x from @2x"), (SkinPage::Output, "Upscale mode"), (SkinPage::Output, "Backups"), (SkinPage::Output, "Restore all original backups"),
    (SkinPage::Create, "Create a new element"), (SkinPage::Create, "Element templates"), (SkinPage::Create, "Layers"),
];

fn page_name(page: SkinPage) -> &'static str {
    if page == SkinPage::Create {
        return "Create";
    }
    RAIL.iter().flat_map(|g| g.iter()).find(|(p, _, _)| *p == page).map_or("", |(_, n, _)| n)
}

/// The search over the page: its box at the top, the results under it (a page and its settings, or an edit: that opens the Edits
/// page with the list of edits to add). It closes once its box is empty and left.
fn search_page(ui: &mut Ui, ed: &mut SkinEditor, body: Rect) {
    let boxr = Rect::from_min_size(body.min, Vec2::new(body.width(), 56.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(boxr), |ui| {
        let resp = th::search_box(ui, boxr, &mut ed.search);
        if ed.search_focus {
            resp.request_focus();
            ed.search_focus = false;
        } else if !resp.has_focus() && ed.search.trim().is_empty() {
            ed.search_open = false;
        }
    });
    let rest = Rect::from_min_max(Pos2::new(body.left(), boxr.bottom()), body.max);
    let q = crate::ui::search_query(&ed.search)
        .replace("fps", "framerate");
    if q.is_empty() {
        return;
    }
    let edits: Vec<&'static str> = add_menu_items(1, 1, false).into_iter().map(|(n, _)| n).collect();
    scrolled(ui, "skin-search", rest, |ui| {
        th::section_header(ui, "Search");
        let mut hits = 0;
        let mut go: Option<(SkinPage, bool)> = None;
        for &(page, label) in SEARCHABLE {
            if label.to_lowercase().contains(&q) {
                hits += 1;
                if crate::ui::search_hit(ui, label, page_name(page)) {
                    go = Some((page, false));
                }
            }
        }
        for name in edits.into_iter().filter(|n| n.to_lowercase().contains(&q)) {
            hits += 1;
            if crate::ui::search_hit(ui, name, "Edits: add it to the open element") {
                go = Some((SkinPage::Edits, true));
            }
        }
        if hits == 0 {
            th::note(ui, "Nothing matches that.");
        }
        if let Some((page, add)) = go {
            ed.page = page;
            ed.add_open = add && ed.source.is_some();
            ed.search.clear();
            ed.search_open = false;
        }
    });
}

/// A page that scrolls on its own inside `body`, remembering its own scroll position across tab switches.
fn scrolled(ui: &mut Ui, id: &str, body: Rect, f: impl FnOnce(&mut Ui)) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(body.width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            f(ui);
            ui.add_space(40.0);
        });
    });
}

/// One line of small text, cut at the start when it is too long (the end of a path is the part that matters).
pub(super) fn small_line(ui: &mut Ui, s: &str) {
    let font = FontId::new(13.0, th::light());
    let max_w = (ui.available_width() - 34.0).max(40.0);
    let shown = th::fit_text_start(ui.painter(), s, &font, max_w);
    ui.horizontal(|ui| {
        ui.add_space(17.0);
        ui.label(th::text(shown, 13.0, LIGHT3).family(th::light()));
    });
    ui.add_space(4.0);
}

fn elements_page(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host, body: Rect) {
    if ed.files.is_empty() {
        scrolled(ui, "skin-pictures-empty", body, |ui| {
            th::section_header(ui, "Elements");
            skin_dropdown(ui, ed, h);
            if ed.dir.is_some() {
                th::note(ui, "There are no elements (.png) in this skin.");
            } else if h.skins.is_empty() {
                small_line(ui, "Open a skin or a picture from File.");
            } else {
                small_line(ui, "Pick one of your skins, or open one from File.");
            }
        });
        return;
    }
    // search, as at the top of the other pages' panel
    let search_rect = Rect::from_min_size(body.min, Vec2::new(body.width(), 56.0));
    th::search_box(ui, search_rect, &mut ed.filter);
    let rest = Rect::from_min_max(Pos2::new(body.left(), body.top() + 56.0), body.max);
    let q = ed.filter.trim().to_lowercase();
    let matching: Vec<usize> = (0..ed.files.len()).filter(|i| q.is_empty() || ed.files[*i].name.to_lowercase().contains(&q)).collect();
    // rows of the list: a picture, or the header of a sub folder (its name and how many of its pictures match), which folds it
    enum Row {
        Pic(usize),
        Folder(String, usize),
    }
    let folder_of = |i: usize| ed.files[i].name.rsplit_once('/').map(|(f, _)| f.to_string());
    let mut list: Vec<Row> = Vec::new();
    let mut last: Option<String> = None;
    for &i in &matching {
        let f = folder_of(i);
        if f.is_some() && f != last {
            let n = matching.iter().filter(|&&j| folder_of(j) == f).count();
            list.push(Row::Folder(f.clone().unwrap(), n));
        }
        // a search shows the pictures of folded folders too
        if f.as_ref().is_none_or(|f| !q.is_empty() || !ed.folded.contains(f)) {
            list.push(Row::Pic(i));
        }
        last = f;
    }
    let rows = &matching;
    let mut open: Option<PathBuf> = None;
    let mut toggle: Option<String> = None;
    ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| {
        ui.set_width(rest.width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let total = ed.files.len();
        th::section_header(ui, &if q.is_empty() { format!("Elements ({total})") } else { format!("Elements ({} of {total})", rows.len()) });
        skin_dropdown(ui, ed, h);
        if let Some(dir) = preview_skin_not_listed(h) {
            if ed.dir.as_deref() != Some(dir.as_path()) && th::button_wide(ui, "Edit the skin picked for the preview", Kind::Dark, true).clicked() {
                open_preview_skin(ed, h, &dir);
            }
        }
        if rows.is_empty() {
            th::note(ui, "No picture matches the search.");
        }
        let row_h = 40.0;
        egui::ScrollArea::vertical().id_salt("skin-pictures").auto_shrink([false, false]).show_rows(ui, row_h, list.len(), |ui, range| {
            for i in range {
                let fi = match &list[i] {
                    Row::Pic(fi) => *fi,
                    Row::Folder(name, n) => {
                        let width = ui.available_width() - 22.0;
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(width + 22.0, row_h), Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let r = Rect::from_min_size(r.min + Vec2::new(12.0, 1.0), Vec2::new(width, row_h - 2.0));
                        let folded = q.is_empty() && ed.folded.contains(name);
                        let hov = th::ease(ui, resp.id.with("h"), resp.hovered());
                        if hov > 0.01 {
                            ui.painter().rect_filled(r, CornerRadius::same(5), Color32::from_rgba_unmultiplied(DARK2.r(), DARK2.g(), DARK2.b(), (hov * 255.0) as u8));
                        }
                        // a chevron that points right when folded, down when open
                        let c = Pos2::new(r.left() + 22.0, r.center().y);
                        let pts = if folded { vec![c + Vec2::new(-2.5, -5.0), c + Vec2::new(2.5, 0.0), c + Vec2::new(-2.5, 5.0)] } else { vec![c + Vec2::new(-5.0, -2.5), c + Vec2::new(0.0, 2.5), c + Vec2::new(5.0, -2.5)] };
                        ui.painter().add(egui::Shape::line(pts, Stroke::new(1.8, CONTENT2)));
                        ui.painter().text(Pos2::new(r.left() + 46.0, r.center().y), Align2::LEFT_CENTER, format!("{name}/"), FontId::new(14.0, th::semibold()), CONTENT1);
                        ui.painter().text(r.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, format!("{n} elements"), FontId::new(12.5, FontFamily::Proportional), LIGHT3);
                        if resp.clicked() && q.is_empty() {
                            toggle = Some(name.clone());
                        }
                        continue;
                    }
                };
                let f = &ed.files[fi];
                let on = ed.current.as_deref() == Some(f.path.as_path());
                let is_dirty = (on && ed.dirty) || ed.stash.contains_key(&f.path);
                let width = ui.available_width() - 22.0;
                let (r, resp) = ui.allocate_exact_size(Vec2::new(width + 22.0, row_h), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let r = Rect::from_min_size(r.min + Vec2::new(12.0, 1.0), Vec2::new(width, row_h - 2.0));
                let hov = th::ease(ui, resp.id.with("h"), resp.hovered() && !on);
                if on {
                    ui.painter().rect_filled(r, CornerRadius::same(5), Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 54));
                } else if hov > 0.01 {
                    ui.painter().rect_filled(r, CornerRadius::same(5), Color32::from_rgba_unmultiplied(DARK2.r(), DARK2.g(), DARK2.b(), (hov * 255.0) as u8));
                }
                // a picture of a sub folder is indented under its header and goes by its own name
                let (indent, short) = match f.name.rsplit_once('/') { Some((_, file)) => (16.0, file), None => (0.0, f.name.as_str()) };
                let box_ = Rect::from_center_size(Pos2::new(r.left() + 22.0 + indent, r.center().y), Vec2::splat(30.0));
                ui.painter().rect_filled(box_, CornerRadius::same(3), Color32::from_gray(0x2a));
                if let Some((t, sz)) = ed.thumbs.get(&f.path) {
                    let fit = (30.0 / sz[0].max(1) as f32).min(30.0 / sz[1].max(1) as f32);
                    let size = Vec2::new(sz[0] as f32 * fit, sz[1] as f32 * fit).min(Vec2::splat(30.0));
                    ui.painter().image(t.id(), Rect::from_center_size(box_.center(), size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                let name_x = r.left() + 46.0 + indent;
                let size_text = f.size.map(|(w, h)| format!("{w} × {h}"));
                let size_font = FontId::new(12.5, FontFamily::Proportional);
                let size_w = size_text.as_ref().map(|s| ui.painter().layout_no_wrap(s.clone(), size_font.clone(), LIGHT3).size().x + 14.0).unwrap_or(0.0);
                let dot_w = if is_dirty { 14.0 } else { 0.0 };
                let name_font = FontId::new(14.0, FontFamily::Proportional);
                let name_budget = (r.right() - name_x - size_w - dot_w - 8.0).max(24.0);
                let name = th::fit_text(ui.painter(), short, &name_font, name_budget);
                let cut = name != short;
                ui.painter().text(Pos2::new(name_x, r.center().y), Align2::LEFT_CENTER, name, name_font, if on { CONTENT1 } else { CONTENT2 });
                if is_dirty {
                    ui.painter().circle_filled(Pos2::new(r.right() - size_w - 6.0, r.center().y), 3.0, Color32::from_rgb(0xff, 0xad, 0x4d));
                }
                if let Some(stxt) = size_text {
                    ui.painter().text(r.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, stxt, size_font, LIGHT3);
                }
                if cut {
                    resp.clone().on_hover_text(&f.name);
                }
                if resp.clicked() {
                    open = Some(f.path.clone());
                }
            }
        });
    });
    if let Some(name) = toggle {
        if !ed.folded.remove(&name) {
            ed.folded.insert(name);
        }
    }
    if let Some(p) = open {
        let tx = h.tx.clone();
        match ed.open_picture(&p, Some(&tx)) {
            Ok(()) => ed.page = SkinPage::Edits,
            Err(e) => *h.status = e,
        }
    }
}

/// The skins osu!lazer and osu!stable have (the same list as the skin of the gameplay preview), to open one without a file dialog;
/// each says where it is from. The last entry closes the skin that is open.
fn skin_dropdown(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    if h.skins.is_empty() && ed.dir.is_none() {
        return;
    }
    let names: Vec<String> = h.skins.iter().map(|(l, _)| l.strip_suffix(" (osu!lazer)").unwrap_or(l).to_string()).collect();
    let tags: Vec<&str> = h.skins.iter().map(|(_, p)| crate::paths::skin_source(p)).collect();
    let open_now = |p: &str| {
        let p = Path::new(p);
        let dir = game::realm::skin_copy_dir(p);
        ed.dir.as_deref() == Some(dir.as_deref().unwrap_or(p)) || ed.packed_from.as_deref() == Some(p)
    };
    let (cur, cur_tag) = match h.skins.iter().position(|(_, p)| open_now(p)) {
        Some(i) => (names[i].clone(), tags[i]),
        None if ed.dir.is_some() => (ed.packed_from.as_deref().or(ed.dir.as_deref()).and_then(|d| d.file_stem()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), "imported"),
        None => ("Choose a skin...".into(), ""),
    };
    let close = ed.dir.is_some().then_some("Close this skin");
    // (done when the page has been drawn: the list under it is of the skin open now)
    match th::dropdown_row_tagged(ui, "skin-ed-skin", "Skin", &cur, cur_tag, &names, &tags, close) {
        Some(th::Picked::Clear) => ed.close_requested = true,
        Some(th::Picked::Item(i)) => ed.open_requested = Some(PathBuf::from(&h.skins[i].1)),
        None => {}
    }
}

pub fn open_preview_skin(ed: &mut SkinEditor, h: &mut Host, dir: &Path) {
    match ed.open_skin(dir) {
        Ok(()) => {
            let tx = h.tx.clone();
            ed.load_thumbs(&tx);
        }
        Err(e) => *h.status = e,
    }
}

/// The skin of the gameplay preview when it is not one of the dropdown's (opened from a file): it gets a button of its own.
fn preview_skin_not_listed(h: &Host) -> Option<PathBuf> {
    let dir = h.preview_skin.clone()?;
    (!h.skins.iter().any(|(_, p)| Path::new(p) == dir.as_path() || game::realm::skin_copy_dir(Path::new(p)).as_deref() == Some(dir.as_path()))).then_some(dir)
}

/// The middle of the editor while no picture is open: what to do next, with the buttons for it.
pub(super) fn empty_canvas(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host, area: Rect) {
    ui.painter().rect_filled(area, 0.0, BACKGROUND6);
    let col_w = 300.0f32.min(area.width() - 32.0);
    let has_skin = ed.dir.is_some();
    let n = if has_skin { 0.0 } else { 3.0 };
    let col_h = 64.0 + n * (40.0 + th::ROW_GAP);
    let col = Rect::from_center_size(area.center(), Vec2::new(col_w + 24.0, col_h));
    let title = if has_skin { "Pick an element from the list on the left" } else { "No skin open" };
    ui.painter().text(Pos2::new(col.center().x, col.top() + 12.0), Align2::CENTER_CENTER, title, FontId::new(20.0, th::semibold()), CONTENT1);
    let sub = if has_skin { "Its edits go in the Edits page, and save over it with Ctrl+S." } else { "Pick one of your skins on the left, or open one:" };
    let f = FontId::new(14.0, th::light());
    let sub = th::fit_text(ui.painter(), sub, &f, area.width() - 32.0);
    ui.painter().text(Pos2::new(col.center().x, col.top() + 40.0), Align2::CENTER_CENTER, sub, f, LIGHT3);
    if has_skin {
        return;
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(col.left(), col.top() + 64.0), col.max)), |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        if th::button_wide(ui, "Open a skin (.osk)...", Kind::Purple, true).clicked() {
            h.pick(PickKind::SkinEditSkin, How::File);
        }
        if th::button_wide(ui, "Open a skin folder...", Kind::Dark, true).clicked() {
            h.pick(PickKind::SkinEditSkin, How::Folder);
        }
        if th::button_wide(ui, "Open a picture...", Kind::Dark, true).clicked() {
            h.pick(PickKind::SkinEditPicture, How::File);
        }
    });
}
