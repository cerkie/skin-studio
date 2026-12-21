//! The toolbar's own buttons: the panel toggle, the guide, the mode switch and the logo.
use super::*;

/// The button that shows or folds away the panel on the left (in both halves of the application).
pub(super) fn panel_toggle(ui: &mut Ui, st: &mut Studio) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(34.0, 34.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if st.cfg.panel_open { "Hide the side panel (Ctrl+B)" } else { "Show the side panel (Ctrl+B)" });
    let hov = th::ease(ui, resp.id.with("h"), resp.hovered());
    if hov > 0.01 {
        ui.painter().rect_filled(r, CornerRadius::same(8), Color32::from_white_alpha((hov * 22.0) as u8));
    }
    let col = th::lerp_c(LIGHT1, CONTENT1, hov);
    let icon = Rect::from_center_size(r.center(), Vec2::new(18.0, 14.0));
    ui.painter().rect_stroke(icon, CornerRadius::same(3), Stroke::new(1.5, col), egui::StrokeKind::Inside);
    // the panel inside the icon fills in and empties with the real one
    let open = th::ease(ui, resp.id.with("open"), st.cfg.panel_open);
    let strip = Rect::from_min_size(icon.min, Vec2::new(6.5, icon.height()));
    ui.painter().line_segment([Pos2::new(strip.right(), icon.top()), Pos2::new(strip.right(), icon.bottom())], Stroke::new(1.5, col));
    if open > 0.01 {
        let filled = Rect::from_min_size(strip.min, Vec2::new(strip.width() * open, strip.height()));
        ui.painter().rect_filled(filled, CornerRadius { nw: 3, sw: 3, ne: 0, se: 0 }, col.gamma_multiply(open));
    }
    th::control(ui, &resp, r, 8, th::named(egui::Role::Button, true, if st.cfg.panel_open { "Hide the side panel" } else { "Show the side panel" }));
    let key = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::B));
    if resp.clicked() || key {
        st.cfg.panel_open = !st.cfg.panel_open;
    }
}

/// The compact `?` help button on the right side of the toolbar: opens Guide and Keyboard shortcuts.
pub(super) fn help_menu(ui: &mut Ui, st: &mut Studio) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(34.0, 34.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Guide and keyboard shortcuts (F1 or ?)");
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let hov = th::ease(ui, resp.id.with("h"), resp.hovered() || open);
    let bg_a = (8.0 + hov * 16.0) as u8;
    ui.painter().rect_filled(r, CornerRadius::same(8), Color32::from_white_alpha(bg_a));
    let stroke_col = th::lerp_c(Color32::from_white_alpha(24), Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), 120), hov);
    ui.painter().rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0, stroke_col), egui::StrokeKind::Inside);
    let col = th::lerp_c(LIGHT1, CONTENT1, hov);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, "?", FontId::new(15.0, th::semibold()), col);
    th::control(ui, &resp, r, 8, th::named(egui::Role::Button, true, "Help: guide and keyboard shortcuts"));
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(6.0).show(|ui| {
        ui.set_width(236.0);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        if menu_row(ui, "Guide", "", "What is what, and where to start", true) {
            st.show_guide = !st.show_guide;
            ui.close();
        }
        if menu_row(ui, "Keyboard shortcuts", "F1 / ?", "All keyboard shortcuts", true) {
            st.show_hotkeys = !st.show_hotkeys;
            ui.close();
        }
    });
}

/// The welcome card over the gameplay view: what the application makes and the few steps to it, in plain words. It shows on the first
/// start and from the Guide button.
pub(super) fn guide(ui: &mut Ui, st: &mut Studio) {
    let screen = ui.ctx().content_rect();
    if screen.width() < 360.0 || screen.height() < 300.0 {
        return;
    }
    let steps: [(&str, &str); 3] = [
        ("Followpoints", "Pick an effect in Animation, tune Timing and Look, refine keyframes in Motion, then Export."),
        ("Skin editor", "Edit PNGs, trim and master hitsounds, mix parts from other skins, edit skin.ini, or create new elements."),
        ("Live preview", "Watch your changes on real osu!lazer and osu!stable maps. Press F1 or ? anytime for keyboard shortcuts."),
    ];
    let w = (screen.width() - 48.0).min(480.0);
    let mut close = false;
    blur_behind(ui.ctx());
    // a modal in the middle of the window: nothing behind it can be clicked; the dimming is the blur's (blur.rs)
    let resp = egui::Modal::new(ui.scope_id().with("welcome-guide")).frame(egui::Frame::NONE).backdrop_color(Color32::TRANSPARENT).show(ui.ctx(), |ui| {
        egui::Frame::new().fill(BACKGROUND4).stroke(Stroke::new(1.0, Color32::from_white_alpha(24))).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::same(22)).show(ui, |ui| {
            ui.set_width(w - 44.0);
            ui.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);
            ui.label(th::text("Welcome to Skin Studio", 24.0, CONTENT1).family(th::semibold()));
            ui.add_space(8.0);
            ui.add(egui::Label::new(th::text("Edit osu! skins, mix assets, master hitsounds, and animate followpoints with live gameplay preview.", 14.5, CONTENT2)).wrap());
            ui.add_space(16.0);
            for (n, (title, body)) in steps.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(26.0, 26.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 13.0, COLOR3);
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, (n + 1).to_string(), FontId::new(14.0, th::semibold()), CONTENT1);
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.label(th::text(*title, 15.5, CONTENT1).family(th::semibold()));
                        ui.add_space(2.0);
                        ui.add(egui::Label::new(th::text(*body, 13.5, LIGHT1)).wrap());
                    });
                });
                ui.add_space(12.0);
            }
            ui.add_space(4.0);
            let mut tour = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
                close = th::button_fixed(ui, 130.0, "Get started", Kind::Purple, true).clicked();
                if th::button_fixed(ui, 124.0, "Timing tour", Kind::Dark, true).on_hover_text("What each Timing setting does").clicked() {
                    tour = Some(crate::tour::Which::Timing);
                }
                if th::button_fixed(ui, 124.0, "Motion tour", Kind::Dark, true).on_hover_text("How the keyframe editor works").clicked() {
                    tour = Some(crate::tour::Which::Motion);
                }
            });
            if let Some(w) = tour {
                st.mode = Mode::Followpoints;
                crate::tour::start(st, w);
                close = true;
            }
        });
    });
    // a click outside closes it, except on the very first start, when it has to be read and closed with its button (or Escape)
    let outside = resp.backdrop_response.clicked() && st.cfg.welcomed;
    if close || outside || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        st.show_guide = false;
        if !st.cfg.welcomed {
            st.cfg.welcomed = true;
        }
    }
}

/// Followpoints or Skin editor: the two halves of the application, as two tabs in the toolbar.
pub(super) fn mode_switch(ui: &mut Ui, st: &mut Studio) {
    for (n, (m, label, tip)) in [(Mode::Followpoints, "Followpoints", "Make followpoint animations and see them on a map"), (Mode::Skin, "Skin editor", "Edit the elements of a skin")].into_iter().enumerate() {
        if n > 0 {
            ui.add_space(12.0);
        }
        let galley = ui.painter().layout_no_wrap(label.to_string(), FontId::new(15.0, th::semibold()), CONTENT1);
        let (r, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 36.0, 34.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
        let on = st.mode == m;
        // the same animation as the entries of the sidebar: the pill fades in with the pointer and more with the selection, the text changes
        // colour with it, and the bar under the selected tab grows out from the middle
        let hov = th::ease(ui, resp.id.with("hov"), resp.hovered());
        let sel = th::ease(ui, resp.id.with("sel"), on);
        let col = if on { CONTENT1 } else { th::lerp_c(LIGHT3, LIGHT1, hov) };
        let fill_a = (hov * 22.0).max(sel * 44.0) as u8;
        if fill_a > 0 {
            ui.painter().rect_filled(r, CornerRadius::same(8), Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), fill_a));
        }
        let bar_w = (r.width() - 24.0) * sel;
        if bar_w > 0.5 {
            ui.painter().rect_filled(Rect::from_center_size(Pos2::new(r.center().x, r.bottom() - 2.0), Vec2::new(bar_w, 3.0)), CornerRadius::same(2), Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), (sel * 255.0) as u8));
        }
        ui.painter().galley(r.center() - galley.size() * 0.5, galley, col);
        th::control(ui, &resp, r, 8, egui::WidgetInfo::selected(egui::Role::Tab, true, on, label));
        if resp.clicked() {
            st.mode = m;
        }
    }
    ui.add_space(8.0);
    ui.painter().line_segment([Pos2::new(ui.cursor().left(), ui.max_rect().center().y - 12.0), Pos2::new(ui.cursor().left(), ui.max_rect().center().y + 12.0)], Stroke::new(1.0, Color32::from_white_alpha(20)));
}

/// The logo at the left of the toolbar. Pressing it plays the hitsound of the skin that is picked and the logo bounces: it jumps,
/// lands squashed, and settles after a few smaller hops, with a ring of light spreading from it.
pub(super) fn logo(ui: &mut Ui, st: &mut Studio) {
    // The logo is made for the screen it is on: the 512 pixel picture is averaged down to just above the size it is shown at, so that
    // the graphics card only has a little to shrink (a big picture squeezed by a small factor is what looks jagged)
    let want = ((50.0 * ui.ctx().pixels_per_point()).round() as usize).clamp(24, 512);
    if st.logo.tex.is_none() || st.logo.px != want {
        let mut dec = png::Decoder::new(std::io::Cursor::new(&include_bytes!("../../assets/icon-512.png")[..]));
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        if let Ok(mut r) = dec.read_info() {
            if let Some(len) = r.output_buffer_size() {
                let mut buf = vec![0; len];
                if let Ok(info) = r.next_frame(&mut buf) {
                    if info.color_type == png::ColorType::Rgba {
                        let big = engine::img::Img::from_straight_u8(info.width as usize, info.height as usize, &buf[..(info.width * info.height * 4) as usize]);
                        let small = engine::edit::resize(&big, want, want, engine::edit::Resample::Smooth);
                        let img = egui::ColorImage::from_rgba_premultiplied([want, want], &small.to_premult_u8());
                        st.logo.tex = Some(ui.ctx().load_texture("logo", img, egui::TextureOptions::LINEAR));
                        st.logo.px = want;
                    }
                }
            }
        }
    }
    let (slot, resp) = ui.allocate_exact_size(Vec2::new(56.0, 56.0), Sense::click());
    // nothing says that it can be pressed: the cursor stays the ordinary one and the logo does not react to the pointer
    th::control(ui, &resp, slot, 12, th::named(egui::Role::Button, true, "Play the skin's hitsound"));
    if resp.clicked() {
        st.logo.pressed = Some(std::time::Instant::now());
        let vol = st.effective_volume();
        if vol <= 0.0 {
            st.status = "The sound is off: turn it on to hear the hitsound".into();
        } else {
            match st.skin_hitsound() {
                // a hitsound is short and dry: a little above the music's own setting, never loud
                Some(path) => {
                    st.logo.sfx.play_file(&path, (vol * 2.5).min(0.6));
                }
                None => st.status = "This skin has no hitsound of its own".into(),
            }
        }
    }
    let since = st.logo.pressed.map(|t| t.elapsed().as_secs_f32());
    if since.is_some_and(|t| t < 1.45) {
        ui.ctx().request_repaint();
    }
    let (mut lift, mut sx, mut sy) = (0.0f32, 1.0f32, 1.0f32);
    let hover = 1.0;
    let calm = th::reduce_motion();
    if let Some(t) = since.filter(|t| *t < 1.4 && !calm) {
        let hop = (t * 9.0).sin().abs();
        let decay = (-t * 3.4).exp();
        lift = 15.0 * hop * decay;
        let air = (lift / 6.0).min(1.0);
        let land = (1.0 - hop * 6.0).max(0.0) * decay.sqrt(); // 1 right at a landing, 0 a moment later
        sx = 1.0 + 0.22 * land - 0.06 * air * decay;
        sy = 1.0 - 0.22 * land + 0.09 * air * decay;
    }
    let c = slot.center() + Vec2::new(0.0, 3.0); // the logo's feet are 3 points below the middle of the slot: it hops from there
    // a ring that spreads from the logo and fades (with less motion, it only fades)
    if let Some(t) = since.filter(|t| *t < 0.55) {
        let u = t / 0.55;
        let spread = if calm { 0.5 } else { 1.0 - (1.0 - u) * (1.0 - u) };
        ui.painter().circle_stroke(slot.center(), 14.0 + 20.0 * spread,Stroke::new(2.5 * (1.0 - u) + 0.5, Color32::from_rgba_unmultiplied(255, 95, 158, ((1.0 - u) * 170.0) as u8)));
    }
    if let Some(tex) = &st.logo.tex {
        let (hw, hh) = (20.0 * hover * sx, 20.0 * hover * sy);
        // squashing keeps the feet on the ground: the middle moves down by what the height gave up
        let mid = c + Vec2::new(0.0, -lift + (20.0 - hh) - 3.0);
        let mut mesh = egui::Mesh::with_texture(tex.id());
        for (p, uv) in [(Pos2::new(mid.x - hw, mid.y - hh), Pos2::new(0.0, 0.0)), (Pos2::new(mid.x + hw, mid.y - hh), Pos2::new(1.0, 0.0)), (Pos2::new(mid.x + hw, mid.y + hh), Pos2::new(1.0, 1.0)), (Pos2::new(mid.x - hw, mid.y + hh), Pos2::new(0.0, 1.0))] {
            mesh.vertices.push(egui::epaint::Vertex { pos: p, uv, color: Color32::WHITE });
        }
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        ui.painter().add(egui::Shape::mesh(mesh));
    }
}
