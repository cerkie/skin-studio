//! The export window, for the two things the application exports:
//! - the followpoint frames: which sizes are written, the folder they go to (one exported to before, a skin's folder, or any other),
//!   and what else happens to that folder (frames an earlier, longer animation left there are removed, the frame rate is written
//!   into its skin.ini, it is opened afterwards);
//! - the skin open in the skin editor, packed into an .osk: its file name, the folder (one exported to before, osu!lazer's exports,
//!   the desktop, downloads, or any other), and what happens after (the folder is opened, the .osk is opened in osu! to import it).
use std::path::{Path, PathBuf};

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::studio::{How, PickKind, Studio};
use crate::theme::{self as th, pal::*, Kind};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum What {
    #[default]
    Followpoints,
    Skin,
}

#[derive(Default)]
pub struct ExportWin {
    pub open: bool,
    pub what: What,
    /// The folder chosen.
    pub dest: Option<PathBuf>,
    /// The folders offered (name, folder, what it is), made when the window opens.
    places: Vec<(String, PathBuf, &'static str)>,
    /// What the chosen folder holds now: the folder looked at; with followpoints how many frames and whether it has a skin.ini,
    /// with a skin whether an .osk of that name is there (as 1).
    seen: Option<(PathBuf, usize, bool)>,
    /// The skin: the name of the .osk (without .osk), how many files and bytes go in it, and whether edits are not saved yet.
    pub name: String,
    pack: (usize, u64),
    unsaved: bool,
    /// When exporting followpoints into an open osu!lazer working copy, offer to pack it as an .osk right after.
    pub pack_after: bool,
}

impl ExportWin {
    /// Opens the window for the followpoint frames, offering the currently open skin (even if it is a lazer working copy),
    /// the folders exported to before, and the folders of the skins found.
    pub fn show(&mut self, recent: &[String], skins: &[(String, String)], open_skin: Option<(String, PathBuf)>) {
        let work = game::work_dir();
        let mut places = recent_places(recent);
        if let Some((label, p)) = open_skin {
            if p.is_dir() {
                places.retain(|(_, q, _)| q != &p);
                let tag = if p.starts_with(&work) { "Open (lazer)" } else { "Open" };
                places.insert(0, (label, p, tag));
            }
        }
        // the skins that are folders of their own (lazer's skins live in its database: what is listed for them is a copy)
        for (label, p) in skins {
            let p = PathBuf::from(p);
            if p.is_dir() && !p.starts_with(&work) && !places.iter().any(|(_, q, _)| q == &p) {
                places.push((label.clone(), p, "Skin"));
            }
        }
        self.pack_after = false;
        self.start(What::Followpoints, places);
    }

    /// Opens the window for packing a skin into an .osk named `name`, with `pack` (files, bytes) in it.
    pub fn show_skin(&mut self, recent: &[String], name: String, pack: (usize, u64), unsaved: bool) {
        let mut places = recent_places(recent);
        for (label, p) in crate::paths::osk_places() {
            if !places.iter().any(|(_, q, _)| q == &p) {
                places.push((label, p, "Folder"));
            }
        }
        self.name = name;
        self.pack = pack;
        self.unsaved = unsaved;
        self.start(What::Skin, places);
    }

    fn start(&mut self, what: What, places: Vec<(String, PathBuf, &'static str)>) {
        if self.what != what || self.dest.as_ref().is_none_or(|d| !d.is_dir() || !places.iter().any(|(_, q, _)| q == d)) {
            self.dest = places.first().map(|(_, p, _)| p.clone());
        }
        self.what = what;
        self.places = places;
        self.seen = None;
        self.open = true;
    }

    /// A folder chosen with the system's folder picker: it is offered first, and chosen.
    pub fn picked(&mut self, p: PathBuf) {
        if !self.places.iter().any(|(_, q, _)| q == &p) {
            let tag = if p.join("skin.ini").is_file() { "Skin" } else { "Folder" };
            self.places.insert(0, (folder_name(&p), p.clone(), tag));
        }
        self.dest = Some(p);
    }

    /// The .osk's file name: the name given, without what Windows does not allow in a file name.
    pub fn osk_name(&self) -> String {
        let n: String = self.name.chars().filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control()).collect();
        let n = n.trim().trim_end_matches('.').trim();
        format!("{}.osk", if n.is_empty() { "skin" } else { n })
    }
}

/// The folders exported to before that are still there.
fn recent_places(recent: &[String]) -> Vec<(String, PathBuf, &'static str)> {
    recent
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .map(|p| {
            let tag = if p.join("skin.ini").is_file() { "Skin" } else { "Recent" };
            (folder_name(&p), p, tag)
        })
        .collect()
}

fn folder_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string())
}

/// Whether a file name is one of the animation's frames: `followpoint-N.png` or `followpoint-N@2x.png`.
pub fn is_frame_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let Some(rest) = n.strip_prefix("followpoint-").and_then(|r| r.strip_suffix(".png")) else { return false };
    let rest = rest.strip_suffix("@2x").unwrap_or(rest);
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

/// The followpoint frames in a folder.
pub fn frame_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    rd.flatten().filter(|e| is_frame_file(&e.file_name().to_string_lossy())).map(|e| e.path()).collect()
}

/// Writes `AnimationFramerate: fps` into the [General] section of the folder's skin.ini, changing nothing else in it (the first
/// original is kept in `.skin-studio-backup`, as the skin editor does).
pub fn set_ini_framerate(dir: &Path, fps: &str) -> Result<(), String> {
    let p = dir.join("skin.ini");
    let bytes = std::fs::read(&p).map_err(|e| format!("skin.ini: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "skin.ini is not UTF-8 text, so AnimationFramerate was not written.".to_string())?;
    let backup = dir.join(".skin-studio-backup");
    if !backup.join("skin.ini").exists() {
        std::fs::create_dir_all(&backup).map_err(|e| e.to_string())?;
        std::fs::copy(&p, backup.join("skin.ini")).map_err(|e| e.to_string())?;
    }
    std::fs::write(&p, with_framerate(&text, fps)).map_err(|e| format!("skin.ini: {e}"))
}

fn with_framerate(text: &str, fps: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let line = format!("AnimationFramerate: {fps}");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let (mut general, mut at, mut done) = (false, None, false);
    for (i, l) in lines.iter_mut().enumerate() {
        let t = l.trim();
        if t.starts_with('[') {
            general = t.eq_ignore_ascii_case("[general]");
            if general {
                at = Some(i);
            }
            continue;
        }
        if general && t.split_once(':').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("animationframerate")) {
            *l = line.clone();
            done = true;
            break;
        }
    }
    if !done {
        match at {
            Some(i) => lines.insert(i + 1, line),
            None => {
                lines.insert(0, "[General]".into());
                lines.insert(1, line);
            }
        }
    }
    let mut out = lines.join(nl);
    if text.ends_with('\n') || text.is_empty() {
        out.push_str(nl);
    }
    out
}

/// Opens a folder in the file manager, a file with the program the system opens it with (an .osk: osu!, which imports it), or a web
/// address in the browser.
pub fn open_path(p: impl AsRef<std::ffi::OsStr>) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(p.as_ref()).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(p.as_ref()).spawn();
}

const PAD: f32 = 20.0;
const ROW_H: f32 = 48.0;

fn caption(ui: &mut Ui, w: f32, s: &str) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::hover());
    ui.painter().text(Pos2::new(r.left(), r.top() + 4.0), Align2::LEFT_TOP, s, FontId::new(14.0, th::semibold()), LIGHT1);
}

/// Rows of the settings panels (switches, text fields) in the window. They keep 12 points free on the left and 10 on the right:
/// they get that much more room, in a child that is not laid out in the window, so the room does not widen it; the space they took
/// is taken in the window after.
fn rows<R>(ui: &mut Ui, w: f32, f: impl FnOnce(&mut Ui) -> R) -> R {
    let top = ui.cursor().min;
    let mut rows = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(Pos2::new(top.x - 12.0, top.y), Vec2::new(w + 22.0, 400.0))));
    rows.spacing_mut().item_spacing = Vec2::ZERO;
    let r = f(&mut rows);
    ui.allocate_exact_size(Vec2::new(w, rows.min_rect().height()), Sense::hover());
    r
}

/// The list of folders to choose from, and the button for any other.
fn places(ui: &mut Ui, st: &mut Studio, w: f32) {
    caption(ui, w, "Save to");
    let places = st.export.places.clone();
    if places.is_empty() {
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::hover());
        ui.painter().text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, "No folder yet: choose one below.", FontId::new(14.0, th::light()), CONTENT2);
    } else {
        let list_h = (places.len() as f32 * (ROW_H + 6.0) - 6.0).min(5.0 * (ROW_H + 6.0) - 6.0);
        egui::ScrollArea::vertical().id_salt("export-places").max_height(list_h).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let rw = ui.available_width();
            for (i, (name, path, tag)) in places.iter().enumerate() {
                if i > 0 {
                    ui.add_space(6.0);
                }
                let (r, resp) = ui.allocate_exact_size(Vec2::new(rw, ROW_H), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let on = st.export.dest.as_ref() == Some(path);
                let hov = th::ease(ui, resp.id.with("h"), resp.hovered());
                let sel = th::ease(ui, resp.id.with("s"), on);
                ui.painter().rect_filled(r, CornerRadius::same(8), th::lerp_c(th::lerp_c(BACKGROUND5, DARK3, hov), th::darken(COLOR3, 0.35), sel));
                if sel > 0.01 {
                    ui.painter().rect_stroke(r.shrink(1.0), CornerRadius::same(7), Stroke::new(2.0, COLOR3.gamma_multiply(sel)), StrokeKind::Middle);
                }
                let tf = FontId::new(12.0, th::semibold());
                let tw = ui.painter().layout_no_wrap(tag.to_string(), tf.clone(), LIGHT3).size().x;
                let text_w = r.width() - 28.0 - tw - 16.0;
                let nf = FontId::new(14.5, th::semibold());
                ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 8.0), Align2::LEFT_TOP, th::fit_text(ui.painter(), name, &nf, text_w), nf, CONTENT1);
                let pf = FontId::new(12.0, th::light());
                ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 28.0), Align2::LEFT_TOP, th::fit_text_start(ui.painter(), &path.display().to_string(), &pf, text_w), pf, LIGHT3);
                ui.painter().text(Pos2::new(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER, *tag, tf, LIGHT3);
                if resp.clicked() {
                    st.export.dest = Some(path.clone());
                }
            }
        });
    }
    ui.add_space(8.0);
    if th::button_fixed(ui, 200.0, "Choose another folder...", Kind::Dark, true).clicked() {
        st.pick(PickKind::ExportDir, How::Folder);
    }
}

fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb < 10.0 { format!("{mb:.1} MB") } else { format!("{mb:.0} MB") }
}

/// The window, over everything while it is open.
pub fn window(root: &mut Ui, st: &mut Studio) {
    if !st.export.open {
        return;
    }
    crate::ui::blur_behind(root.ctx());
    let screen = root.ctx().content_rect();
    let w = (screen.width() - 80.0).clamp(320.0, 560.0);
    let what = st.export.what;
    // what the chosen folder holds, looked at once per folder
    if let Some(d) = &st.export.dest {
        if st.export.seen.as_ref().is_none_or(|(p, ..)| p != d) {
            st.export.seen = Some(match what {
                What::Followpoints => (d.clone(), frame_files(d).len(), d.join("skin.ini").is_file()),
                What::Skin => (d.clone(), d.join(st.export.osk_name()).is_file() as usize, false),
            });
        }
    }
    let (existing, has_ini) = st.export.seen.as_ref().map(|(_, n, ini)| (*n, *ini)).unwrap_or((0, false));
    let mut close = false;
    let mut go = None;
    let mut save_first = false;
    let frame = egui::Frame::new().fill(BACKGROUND4).stroke(Stroke::new(1.0, Color32::from_white_alpha(24))).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::same(PAD as i8));
    let resp = egui::Modal::new(root.scope_id().with("export-window")).frame(frame).backdrop_color(Color32::TRANSPARENT).show(root.ctx(), |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let frames = st.frames.len();
        let fps = crate::state::fmt_num(st.settings.fps as f64);
        let (title, what_line) = match what {
            What::Followpoints => ("Export followpoints", format!("{frames} frames at {fps} fps, saved as followpoint-0.png to followpoint-{}.png", frames.saturating_sub(1))),
            What::Skin => ("Export skin", format!("{} files, {}, packed into one .osk", st.export.pack.0, megabytes(st.export.pack.1))),
        };
        let (head, _) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::hover());
        ui.painter().text(Pos2::new(head.left(), head.center().y), Align2::LEFT_CENTER, title, FontId::new(22.0, th::semibold()), CONTENT1);
        let (sub, _) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
        let sf = FontId::new(13.5, th::light());
        ui.painter().text(Pos2::new(sub.left(), sub.center().y), Align2::LEFT_CENTER, th::fit_text(ui.painter(), &what_line, &sf, w), sf, CONTENT2);
        ui.add_space(18.0);

        // ---- the sizes of the frames, or the name of the .osk
        match what {
            What::Followpoints => {
                caption(ui, w, "Sizes");
                let cur = st.settings.export.clone();
                let (row, _) = ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::hover());
                let gap = 8.0;
                let pw = (w - gap * 2.0) / 3.0;
                for (k, (key, label, tip)) in [("1x", "1x", "followpoint-N.png only"), ("2x", "@2x", "followpoint-N@2x.png only"), ("both", "Both", "followpoint-N.png and followpoint-N@2x.png")].into_iter().enumerate() {
                    let r = Rect::from_min_size(Pos2::new(row.left() + k as f32 * (pw + gap), row.top()), Vec2::new(pw, 32.0));
                    if th::pill(ui, r, &format!("exp-size-{k}"), label, cur == key, true, tip) {
                        st.edit(|s| s.export = key.to_string());
                    }
                }
                ui.add_space(18.0);
            }
            What::Skin => {
                let before = st.export.osk_name();
                rows(ui, w, |ui| th::text_row(ui, "exp-osk-name", "File name (.osk)", &mut st.export.name));
                if st.export.osk_name() != before {
                    st.export.seen = None;
                }
                ui.add_space(10.0);
            }
        }

        places(ui, st, w);
        ui.add_space(18.0);

        // ---- what else happens
        caption(ui, w, "Options");
        let is_lazer_copy = st.export.dest.as_ref().is_some_and(|d| d.starts_with(game::work_dir()));
        rows(ui, w, |ui| match what {
            What::Followpoints => {
                th::tipped(ui, "Deletes higher-numbered followpoint-N.png files left over from a previous export with more frames.", |ui| {
                    th::switch_row(ui, "exp-clean", "Delete leftover followpoint frames", &mut st.cfg.export_clean)
                });
                // (only a folder with a skin.ini has a frame rate to set)
                if has_ini {
                    th::switch_row(ui, "exp-fps", &format!("Write AnimationFramerate: {fps} into skin.ini"), &mut st.cfg.export_set_fps);
                }
                if is_lazer_copy && st.skin_ed.dir.as_ref() == st.export.dest.as_ref() {
                    th::switch_row(ui, "exp-pack", "Open .osk export next to import into osu!lazer", &mut st.export.pack_after);
                }
                th::switch_row(ui, "exp-open", "Open the folder when done", &mut st.cfg.export_open);
            }
            What::Skin => {
                th::switch_row(ui, "exp-osk-import", "Open it in osu! when done (imports the skin)", &mut st.cfg.osk_import);
                th::switch_row(ui, "exp-open", "Open the folder when done", &mut st.cfg.export_open);
            }
        });
        ui.add_space(6.0);

        // ---- what will happen, and the two buttons
        let summary = match what {
            What::Followpoints => {
                let sizes = if st.settings.export == "both" { 2 } else { 1 };
                let mut s = format!("Writes {} images.", frames * sizes);
                if existing > 0 {
                    s += &if st.cfg.export_clean { format!(" The {existing} followpoint images in the folder now are replaced.") } else { format!(" Replaces those of the {existing} followpoint images in the folder that have the same names.") };
                }
                if !has_ini && st.export.dest.is_some() {
                    s += " The folder has no skin.ini.";
                }
                s
            }
            What::Skin => {
                let name = st.export.osk_name();
                let mut s = format!("Saves {name}.");
                if existing > 0 {
                    s += &format!(" The {name} in the folder now is replaced.");
                }
                if st.export.unsaved {
                    s += " You have unsaved edits in the skin editor: use Save all & Export to include them.";
                }
                s
            }
        };
        ui.add(egui::Label::new(th::text(summary, 13.5, CONTENT2)).wrap());
        ui.add_space(16.0);
        let (bar, _) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::hover());
        let bw = 120.0;
        let can = st.export.dest.is_some() && (what == What::Skin || frames > 0);
        if what == What::Skin && st.export.unsaved {
            let sbw = 156.0;
            let save_r = Rect::from_min_size(Pos2::new(bar.right() - sbw, bar.top()), Vec2::new(sbw, 32.0));
            let export_r = Rect::from_min_size(Pos2::new(save_r.left() - 8.0 - bw, bar.top()), Vec2::new(bw, 32.0));
            let cancel_r = Rect::from_min_size(Pos2::new(export_r.left() - 8.0 - 96.0, bar.top()), Vec2::new(96.0, 32.0));
            if ui.put(cancel_r, |ui: &mut Ui| th::button_fixed(ui, 96.0, "Cancel", Kind::Dark, true)).clicked() {
                close = true;
            }
            if ui.put(export_r, |ui: &mut Ui| th::button_fixed(ui, bw, "Export as-is", Kind::Dark, can)).clicked() && can {
                go = st.export.dest.clone();
            }
            if ui.put(save_r, |ui: &mut Ui| th::button_fixed(ui, sbw, "Save all & Export", Kind::Accent, can)).clicked() && can {
                st.export.unsaved = false;
                go = st.export.dest.clone();
                save_first = true;
            }
        } else {
            let export_r = Rect::from_min_size(Pos2::new(bar.right() - bw, bar.top()), Vec2::new(bw, 32.0));
            let cancel_r = Rect::from_min_size(Pos2::new(export_r.left() - 10.0 - bw, bar.top()), Vec2::new(bw, 32.0));
            if ui.put(cancel_r, |ui: &mut Ui| th::button_fixed(ui, bw, "Cancel", Kind::Dark, true)).clicked() {
                close = true;
            }
            if ui.put(export_r, |ui: &mut Ui| th::button_fixed(ui, bw, "Export", Kind::Accent, can)).clicked() && can {
                go = st.export.dest.clone();
            }
        }
    });
    if save_first {
        let _ = st.with_editor(|ed, h| ed.save_all(h));
    }
    if let Some(dir) = go {
        match what {
            What::Followpoints => st.export_to(dir),
            What::Skin => st.export_skin_to(dir),
        }
    } else if close || resp.should_close() {
        st.export.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_rate_goes_into_general_and_nothing_else_changes() {
        let ini = "// my skin\r\n[General]\r\nName: x\r\nanimationframerate : 30\r\n\r\n[Colours]\r\nCombo1: 1,2,3\r\n";
        assert_eq!(with_framerate(ini, "60"), "// my skin\r\n[General]\r\nName: x\r\nAnimationFramerate: 60\r\n\r\n[Colours]\r\nCombo1: 1,2,3\r\n");
        // not there yet: right under [General], also when [General] is not the first section
        let ini = "[Colours]\nAnimationFramerate: 5\n[General]\nName: x";
        assert_eq!(with_framerate(ini, "24"), "[Colours]\nAnimationFramerate: 5\n[General]\nAnimationFramerate: 24\nName: x");
        assert_eq!(with_framerate("Name: x\n", "24"), "[General]\nAnimationFramerate: 24\nName: x\n");
    }

    #[test]
    fn only_animation_frames_count_as_frames() {
        for yes in ["followpoint-0.png", "FollowPoint-12@2x.PNG", "followpoint-3@2x.png"] {
            assert!(is_frame_file(yes), "{yes}");
        }
        for no in ["followpoint.png", "followpoint@2x.png", "followpoint-.png", "followpoint-1a.png", "followpoint-1.jpg", "followpoint-1@2x.png.bak"] {
            assert!(!is_frame_file(no), "{no}");
        }
    }

    #[test]
    fn an_osk_name_is_a_file_name() {
        let mut w = ExportWin { name: "  my: skin? (v2) ".into(), ..Default::default() };
        assert_eq!(w.osk_name(), "my skin (v2).osk");
        w.name = "<>|".into();
        assert_eq!(w.osk_name(), "skin.osk");
    }
}
