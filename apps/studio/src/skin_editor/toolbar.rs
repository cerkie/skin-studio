//! The skin editor's part of the toolbar, and saving.
use super::*;

/// The skin editor's File menu in the toolbar (with a dot while something is unsaved).
pub fn toolbar(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    let has_dir = ed.dir.is_some();
    let can_save = ed.current.is_some() || has_dir;
    let unsaved = ed.unsaved_count();
    let dirty = unsaved > 0;
    let resp = th::button(ui, "File", Kind::Ghost, true);
    if dirty {
        let d = Pos2::new(resp.rect.right() - 7.0, resp.rect.top() + 8.0);
        ui.painter().circle_filled(d, 3.5, Color32::from_rgb(0xff, 0xad, 0x4d));
    }
    let resp = if dirty { resp.on_hover_text(format!("{unsaved} unsaved change(s)")) } else { resp };
    let mut clicked: Option<usize> = None;
    let save_all_lbl = if unsaved > 0 { format!("Save all ({unsaved})") } else { "Save all".into() };
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(6.0).show(|ui| {
        ui.set_width(290.0);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let items: [(&str, &str, &str, bool); 7] = [
            ("Open a skin (.osk)...", "", "A skin archive (.osk or .zip)", true),
            ("Open a skin folder...", "", "A skin's folder", true),
            ("Open a picture...", "", "A single PNG picture", true),
            ("Save", "Ctrl+S", "Save what is open on this page (backups kept in .skin-studio-backup).", can_save),
            (&save_all_lbl, "", "Save every unsaved picture, sound, skin.ini, and created element", dirty),
            ("Save as...", "Ctrl+Shift+S", "Save the open picture as a new file", ed.current.is_some()),
            ("Close skin", "", "Close the open skin (prompts if there are unsaved changes)", can_save),
        ];
        for (k, (label, keys, tip, enabled)) in items.into_iter().enumerate() {
            if k == 3 || k == 6 {
                ui.add_space(4.0);
            }
            if crate::ui::menu_row(ui, label, keys, tip, enabled) {
                clicked = Some(k);
                ui.close();
            }
        }
    });
    match clicked {
        Some(0) => h.pick(PickKind::SkinEditSkin, How::File),
        Some(1) => h.pick(PickKind::SkinEditSkin, How::Folder),
        Some(2) => h.pick(PickKind::SkinEditPicture, How::File),
        Some(3) => save_page(ed, h),
        Some(4) => match ed.save_all(h) {
            Ok(n) => *h.status = format!("Saved {n} item(s)."),
            Err(e) => *h.status = format!("Could not save all: {e}"),
        },
        Some(5) => h.pick(PickKind::SkinEditSaveAs, How::Save),
        Some(6) => {
            if ed.unsaved_count() > 0 {
                h.confirm(crate::studio::PendingConfirm::CloseSkin);
            } else {
                ed.close_skin();
            }
        }
        _ => {}
    }
}

/// Saves what the page that is open is about: Sounds, skin.ini, the element being created, or the picture (Ctrl+S and File > Save).
pub fn save_page(ed: &mut SkinEditor, h: &mut Host) {
    if ed.page == SkinPage::Sounds && ed.dir.is_some() {
        if let Some(dir) = ed.dir.clone() {
            match ed.sounds.save_current(&dir, h.ctx) {
                Ok(Some(name)) => {
                    ed.refresh_backups();
                    h.skin_changed();
                    *h.status = format!("Saved {name}");
                }
                Ok(None) => *h.status = "Select a sound first.".into(),
                Err(e) => *h.status = format!("Could not save WAV: {e}"),
            }
        }
    } else if ed.page == SkinPage::Ini && ed.dir.is_some() {
        do_save_ini(ed, h);
    } else if ed.page == SkinPage::Create && ed.dir.is_some() {
        do_save_creator(ed, h);
    } else if ed.current.is_some() {
        do_save(ed, h);
    } else if ed.ini.dirty && ed.dir.is_some() {
        do_save_ini(ed, h);
    }
}

pub fn do_save(ed: &mut SkinEditor, h: &mut Host) {
    match ed.save() {
        Ok(p) => {
            let mut msg = format!("Saved {}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            // an @2x brings its 1x along, so the two do not drift apart
            if h.cfg.save_1x && one_x_of(&p).is_some() {
                let img = ed.result.clone().or_else(|| ed.source.clone());
                match img.map(|im| write_1x(&p, &im, ed.output)) {
                    Some(Ok(one)) => {
                        msg += " and its 1x";
                        let tx = h.tx.clone();
                        ed.after_disk_mutation(&[one], None, &tx);
                    }
                    Some(Err(e)) => msg += &format!(" (the 1x could not be written: {e})"),
                    None => {}
                }
            }
            h.skin_changed();
            *h.status = msg;
        }
        Err(e) => *h.status = format!("Could not save: {e}"),
    }
}

pub fn do_save_ini(ed: &mut SkinEditor, h: &mut Host) {
    let Some(dir) = ed.dir.clone() else { return };
    match ed.ini.save_to_dir(&dir) {
        Ok(()) => {
            ed.refresh_backups();
            h.skin_changed();
            *h.status = "Saved skin.ini".into();
        }
        Err(e) => *h.status = format!("Could not save skin.ini: {e}"),
    }
}

pub fn do_save_creator(ed: &mut SkinEditor, h: &mut Host) {
    let Some(dir) = ed.dir.clone() else { return };
    let out = ed.output;
    match ed.creator.save_to_skin(&dir, out) {
        Ok((p2, p1)) => {
            let tx = h.tx.clone();
            let name = p2.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            ed.after_disk_mutation(&[p2, p1], None, &tx);
            h.skin_changed();
            *h.status = format!("Saved {name} + 1x pair");
        }
        Err(e) => *h.status = format!("Could not save element: {e}"),
    }
}

/// The line at the right of the toolbar.
pub fn title(ed: &SkinEditor) -> String {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    match (&ed.current, &ed.dir) {
        (Some(p), Some(d)) => format!("{} / {}", name(d), name(p)),
        (Some(p), None) => name(p),
        (None, Some(d)) => name(d),
        _ => String::new(),
    }
}
