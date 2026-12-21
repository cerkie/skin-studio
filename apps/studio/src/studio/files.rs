//! Saving and opening settings, exporting followpoints and skins, importing an animation and the history of settings.
use super::*;

impl Studio {
    pub fn save(&mut self) {
        self.after_save = None;
        match self.path.clone() {
            Some(p) => self.save_to(p),
            None => self.pick(PickKind::SaveSettings, How::Save),
        }
    }

    pub fn save_as(&mut self) {
        self.after_save = None;
        self.pick(PickKind::SaveSettings, How::Save);
    }
    pub fn has_unsaved_work(&self) -> bool {
        self.dirty || self.skin_ed.unsaved_count() > 0
    }
    pub(super) fn save_to(&mut self, p: PathBuf) {
        match save_settings_file(&p, &self.settings) {
            Ok(()) => {
                self.path = Some(p.clone());
                self.dirty = false;
                self.cfg.settings = p.to_string_lossy().to_string();
                if let Some(d) = paths::config_dir() {
                    state::history_add(&d, &self.settings, None);
                }
                self.reload_history();
                self.status = format!("Saved {}", p.display());
                if let Some(next) = self.after_save.take() {
                    match next {
                        PendingConfirm::Quit => {
                            if self.has_unsaved_work() {
                                self.confirm = Some(PendingConfirm::Quit);
                            } else {
                                self.quit_confirmed = true;
                            }
                        }
                        PendingConfirm::NewSettings => self.new_settings(),
                        PendingConfirm::OpenSettings => self.pick(PickKind::OpenSettings, How::File),
                        _ => {}
                    }
                }
            }
            Err(e) => {
                self.after_save = None;
                self.status = format!("Could not save the settings: {e}. Choose another place to save them.");
                self.pick(PickKind::SaveSettings, How::Save);
            }
        }
    }

    /// Play a different, random map.
    pub fn new_map(&mut self) {
        self.cfg.map = "random".into();
        self.request_reload(Reload::NewMap);
    }

    pub fn new_settings(&mut self) {
        self.motion.remember(&self.settings);
        self.settings = presets::startup();
        self.path = None;
        self.bufs.clear();
        self.edited();
        self.status = "Reset to new settings (Ctrl+Z to undo)".into();
    }

    /// Opens the export window.
    pub fn export(&mut self) {
        let open = self.skin_ed.dir.clone().map(|d| {
            let name = Some(self.skin_ed.ini.name.trim().to_string())
                .filter(|n| !n.is_empty())
                .or_else(|| d.file_name().map(|n| n.to_string_lossy().to_string()))
                .unwrap_or_else(|| "Open skin".into());
            (name, d)
        });
        self.export.show(&self.cfg.export_recent, &self.skins, open);
    }

    /// Exports the frames into `dir` with the options of the export window, on a worker; the window closes.
    pub fn export_to(&mut self, dir: PathBuf) {
        let pack_after = self.export.pack_after && self.skin_ed.dir.as_ref() == Some(&dir);
        let s = dir.to_string_lossy().to_string();
        self.cfg.export_recent.retain(|r| r != &s);
        self.cfg.export_recent.insert(0, s);
        self.cfg.export_recent.truncate(4);
        self.export.open = false;
        if pack_after {
            self.export_skin();
        }
        let (clean, open) = (self.cfg.export_clean, self.cfg.export_open);
        let set_fps = self.cfg.export_set_fps && dir.join("skin.ini").is_file();
        let settings = self.settings.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let fps = state::fmt_num(settings.fps as f64);
            let msg = match export(&settings, &dir, clean) {
                Ok((n, removed)) => {
                    if let Some(d) = paths::config_dir() {
                        state::history_add(&d, &settings, None);
                    }
                    let _ = tx.send(Msg::HistoryChanged);
                    let mut msg = format!("Exported {n} images to {}.", dir.display());
                    if removed > 0 {
                        msg += &format!(" Removed {removed} old frames.");
                    }
                    if set_fps {
                        match crate::export::set_ini_framerate(&dir, &fps) {
                            Ok(()) => msg += &format!(" skin.ini now has AnimationFramerate: {fps}."),
                            Err(e) => msg += &format!(" {e}"),
                        }
                    } else {
                        msg += &format!(" Set AnimationFramerate: {fps} in skin.ini.");
                    }
                    if open {
                        crate::export::open_path(&dir);
                    }
                    msg
                }
                Err(e) => e,
            };
            let _ = tx.send(Msg::Status(msg));
        });
    }

    /// Opens the export window for the skin open in the skin editor.
    pub fn export_skin(&mut self) {
        let Some(dir) = self.skin_ed.dir.clone() else { return };
        let name = Some(self.skin_ed.ini.name.trim().to_string()).filter(|n| !n.is_empty()).or_else(|| self.skin_ed.packed_from.as_deref().or(Some(dir.as_path())).and_then(|p| p.file_stem()).map(|n| n.to_string_lossy().to_string())).unwrap_or_default();
        let ed = &self.skin_ed;
        let unsaved = ed.unsaved_count() > 0;
        self.export.show_skin(&self.cfg.osk_recent, name, ed.pack_size(), unsaved);
    }

    /// Packs the skin open in the skin editor into an .osk in `dir` with the options of the export window, on a worker.
    pub fn export_skin_to(&mut self, dir: PathBuf) {
        let Some(skin) = self.skin_ed.dir.clone() else { return };
        let s = dir.to_string_lossy().to_string();
        self.cfg.osk_recent.retain(|r| r != &s);
        self.cfg.osk_recent.insert(0, s);
        self.cfg.osk_recent.truncate(4);
        self.export.open = false;
        let dest = dir.join(self.export.osk_name());
        let (open, import) = (self.cfg.export_open, self.cfg.osk_import);
        let tx = self.tx.clone();
        self.status = format!("Packing {}…", dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        let filling = self.skin_ed.filling();
        std::thread::spawn(move || {
            // (a skin still being filled is finished first)
            let finished = filling.map(|f| f.finish()).unwrap_or(Ok(()));
            let msg = match finished.and_then(|_| crate::skin_editor::SkinEditor::pack_osk(&skin, &dest)) {
                Ok(n) => {
                    if open {
                        crate::export::open_path(&dir);
                    }
                    if import {
                        crate::export::open_path(&dest);
                    }
                    format!("Packed {n} files into {}.", dest.display())
                }
                Err(e) => format!("Could not pack the skin: {e}"),
            };
            let _ = tx.send(Msg::Status(msg));
        });
    }

    pub fn run_import(&mut self) {
        let folder = self.import.folder.clone();
        let fps = self.import.fps.trim().parse::<f32>().ok();
        self.import.running = true;
        self.import.report = "Analyzing…".into();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let sprite = paths::config_dir().unwrap_or_else(std::env::temp_dir).join("imported-sprite.png");
            if let Some(d) = sprite.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let r = engine::analyze::analyze(Path::new(&folder), fps, &sprite);
            let _ = tx.send(Msg::ImportDone(r));
        });
    }

    pub fn use_import(&mut self) {
        if let Some(v) = self.import.result.clone() {
            self.motion.remember(&self.settings);
            self.settings = Settings::from_json(&v);
            self.path = None;
            self.bufs.clear();
            self.edited();
            self.tab = Tab::Animation;
        }
    }

    pub fn load_history(&mut self, id: &str) {
        if let Some(h) = self.history.iter().find(|h| h.id == id).cloned() {
            self.motion.remember(&self.settings);
            self.settings = h.settings;
            self.path = None;
            self.bufs.clear();
            self.edited();
            self.tab = Tab::Animation;
        }
    }

    pub fn delete_history(&mut self, id: &str) {
        if let Some(d) = paths::config_dir() {
            state::history_delete(&d, id);
        }
        self.reload_history();
    }

    pub fn add_history(&mut self) {
        if let Some(d) = paths::config_dir() {
            state::history_add(&d, &self.settings, None);
        }
        self.reload_history();
    }
}

pub fn label(p: &str) -> String {
    Path::new(p).file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string())
}

fn write_png(path: &Path, w: usize, h: usize, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().map_err(|e| e.to_string())?.write_image_data(rgba).map_err(|e| e.to_string())
}

/// Writes the frames into `dir` in the sizes the settings ask for; with `clean`, the followpoint frames already there that this did
/// not write again (those of an earlier, longer animation, or of a size not exported now) are removed. Gives (written, removed).
pub fn export(settings: &Settings, dir: &Path, clean: bool) -> Result<(usize, usize), String> {
    let sizes: &[(usize, &str)] = match settings.export.as_str() {
        "2x" => &[(2, "@2x")],
        "both" => &[(1, ""), (2, "@2x")],
        _ => &[(1, "")],
    };
    let mut written = std::collections::HashSet::new();
    for (scale, suffix) in sizes {
        let frames = engine::gen::build_frames(settings, *scale, &Default::default());
        for (i, f) in frames.iter().enumerate() {
            let name = format!("followpoint-{i}{suffix}.png");
            let path = dir.join(&name);
            if path.exists() {
                let _ = crate::skin_editor::back_up_once(&path);
            }
            match f {
                Some(img) => write_png(&path, img.w, img.h, &img.to_straight_u8())?,
                None => write_png(&path, 1, 1, &[0, 0, 0, 0])?,
            }
            written.insert(name);
        }
    }
    let mut removed = 0;
    if clean {
        for p in crate::export::frame_files(dir) {
            let name = p.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if !written.contains(&name) {
                let _ = crate::skin_editor::back_up_once(&p);
                if std::fs::remove_file(&p).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    Ok((written.len(), removed))
}

pub fn load_settings_file(path: &Path) -> Result<Settings, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Settings::from_json(&v))
}

pub fn save_settings_file(path: &Path, s: &Settings) -> Result<(), String> {
    std::fs::write(path, serde_json::to_string_pretty(&s.to_json()).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", path.display()))
}
