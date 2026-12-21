//! Asking for files and folders and what is chosen, and what the skin editor may reach of the rest of the app (`Host`).
use super::*;

impl Studio {
    pub(super) fn picked(&mut self, kind: PickKind, p: PathBuf) {
        let ps = p.to_string_lossy().to_string();
        match kind {
            PickKind::SkinEditSkin if p.is_dir() && !crate::skin_editor::skins_inside(&p).is_empty() => {
                // a folder of skins (osu!stable's Skins folder): offer them in the Skin list rather than opening thousands of pictures as one skin
                let inside = crate::skin_editor::skins_inside(&p);
                let n = inside.len();
                for q in inside.into_iter().rev() {
                    let qs = q.to_string_lossy().to_string();
                    if !self.skins.iter().any(|(_, s)| *s == qs) {
                        let name = q.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                        self.skins.insert(0, (name, qs));
                    }
                }
                self.skin_ed.page = crate::skin_editor::SkinPage::Elements;
                self.status = format!("That folder holds {n} skins: choose one from the Skin list");
            }
            PickKind::SkinEditSkin => {
                if self.skin_ed.unsaved_count() > 0 {
                    self.confirm = Some(PendingConfirm::OpenSkin(p));
                } else {
                    match self.skin_ed.open_skin(&p) {
                        Ok(()) => {
                            let tx = self.tx.clone();
                            self.skin_ed.load_thumbs(&tx);
                        }
                        Err(e) => self.status = e,
                    }
                }
            }
            PickKind::SkinEditPicture => {
                let tx = self.tx.clone();
                if let Err(e) = self.skin_ed.open_picture(&p, Some(&tx)) {
                    self.status = e;
                }
            }
            PickKind::SkinEditSaveAs => match self.skin_ed.save_as(&p) {
                Ok(()) => self.status = format!("Saved {}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                Err(e) => {
                    self.status = format!("Could not save the skin: {e}. Choose another place to save it.");
                    self.pick(PickKind::SkinEditSaveAs, How::Save);
                }
            },
            PickKind::OpenSettings => match load_settings_file(&p) {
                Ok(v) => {
                    // Switching documents: clear undo/redo so Ctrl+Z cannot restore a previous file's JSON under the new path.
                    self.motion.clear_history();
                    self.settings = v;
                    self.path = Some(p.clone());
                    self.cfg.settings = ps;
                    self.bufs.clear();
                    self.regen_pending = true;
                    self.dirty = false;
                }
                Err(e) => self.status = format!("Could not open these settings: {e}. Open another file from File > Open."),
            },
            PickKind::SaveSettings => self.save_to(p),
            PickKind::CustomImage => {
                self.motion.remember(&self.settings);
                self.settings.image = ps;
                // the canvas follows the picture: room to slide across and for blur or outline around it
                if let Ok(sp) = engine::sources::load_png(&p) {
                    self.settings.width = (sp.w * 3).max(100);
                    self.settings.height = (sp.h * 2).max(50);
                }
                self.settings.sanitize();
                self.bufs.clear();
                self.edited();
            }
            PickKind::Skin => {
                if !self.skins.iter().any(|(_, q)| *q == ps) {
                    self.skins.insert(0, (label(&ps), ps.clone()));
                }
                self.cfg.skin = ps;
                self.request_reload(Reload::SameMap);
            }
            PickKind::SoundSkin => {
                self.cfg.sound_skin = ps;
                self.request_reload(Reload::SameMap);
            }
            PickKind::Map => {
                self.maps.open = false;
                self.cfg.map = ps;
                self.request_reload(Reload::NewMap);
            }
            PickKind::Songs => {
                self.cfg.songs = ps;
                self.maps.forget_stable();
                // the osu!stable install above it may have skins of its own
                self.skins = paths::detect_skins(&self.cfg.songs).into_iter().map(|(l, p)| (l, p.to_string_lossy().to_string())).collect();
                self.request_reload(Reload::NewMap);
            }
            PickKind::ImportDir => self.import.folder = ps,
            PickKind::CreatorImage(i) | PickKind::CreatorFont(i) => {
                let cr = &mut self.skin_ed.creator;
                let before = cr.doc.clone();
                if let Some(l) = cr.doc.layers.get_mut(i) {
                    match &mut l.shape {
                        engine::create::Shape::Image { path, .. } if matches!(kind, PickKind::CreatorImage(_)) => *path = ps,
                        engine::create::Shape::Text { font, .. } if matches!(kind, PickKind::CreatorFont(_)) => *font = engine::create::TextFont::File(ps),
                        _ => {}
                    }
                }
                if cr.doc != before {
                    cr.push_undo(before, false);
                    cr.dirty = true;
                    cr.invalidate();
                }
            }
            PickKind::ExportDir => self.export.picked(p),
            PickKind::Screenshot => self.pending_screenshot = Some(p),
        }
    }

    pub fn pick(&self, kind: PickKind, how: How) {
        pick(&self.tx, &self.cfg, kind, how);
    }

    /// Runs `f` with the skin editor and what it may reach of the rest of the app, then does what it asked of it.
    pub fn with_editor<R>(&mut self, f: impl FnOnce(&mut SkinEditor, &mut Host) -> R) -> R {
        let preview_skin = self.current_skin_folder();
        let mut h = Host { tx: &self.tx, ctx: &self.ctx, status: &mut self.status, skins: &mut self.skins, cfg: &mut self.cfg, preview_skin, asks: vec![] };
        let r = f(&mut self.skin_ed, &mut h);
        for ask in h.asks {
            match ask {
                Ask::SkinChanged => self.editor_skin_changed(),
                Ask::PreviewElement(skin, name) => {
                    self.element_preview = Some((skin, name));
                    self.mode = Mode::Followpoints;
                    self.request_reload(Reload::SameMap);
                }
                Ask::Confirm(c) => self.confirm = Some(c),
            }
        }
        r
    }
}

/// What the skin editor and the skin mixer reach outside themselves: the message channel, the status line, the skins found, the
/// settings, the skin folder the gameplay preview plays, and what they ask of the rest of the app (done once they return, `with_editor`).
pub struct Host<'a> {
    pub tx: &'a Sender<Msg>,
    pub ctx: &'a egui::Context,
    pub status: &'a mut String,
    pub skins: &'a mut Vec<(String, String)>,
    pub cfg: &'a mut Config,
    pub preview_skin: Option<PathBuf>,
    asks: Vec<Ask>,
}

enum Ask {
    SkinChanged,
    PreviewElement(PathBuf, String),
    Confirm(PendingConfirm),
}

impl Host<'_> {
    pub fn pick(&self, kind: PickKind, how: How) {
        pick(self.tx, self.cfg, kind, how);
    }

    /// The open skin changed on disk (`Studio::editor_skin_changed`).
    pub fn skin_changed(&mut self) {
        self.asks.push(Ask::SkinChanged);
    }

    /// Plays `skin`, a copy of the open skin with the element `name` in it, in the gameplay preview.
    pub fn preview_element(&mut self, skin: PathBuf, name: String) {
        self.asks.push(Ask::PreviewElement(skin, name));
    }

    pub fn confirm(&mut self, c: PendingConfirm) {
        self.asks.push(Ask::Confirm(c));
    }
}

/// The title of each dialog, the files it offers (a name and their extensions), and the name a file to save starts with.
type Filter = Option<(&'static str, &'static [&'static str])>;

fn dialog(kind: PickKind, how: How) -> (&'static str, Filter, Option<&'static str>) {
    use PickKind as K;
    const PNG: Filter = Some(("PNG image", &["png"]));
    const SKIN: Filter = Some(("skin", &["osk", "zip"]));
    const SETTINGS: Filter = Some(("settings", &["json"]));
    match (kind, how) {
        (K::SkinEditSkin, How::Folder) => ("Open a skin folder", None, None),
        (K::SkinEditSkin, _) => ("Open a skin (.osk or .zip)", SKIN, None),
        (K::SkinEditPicture, _) => ("Open a picture", PNG, None),
        (K::SkinEditSaveAs, _) => ("Save the picture as", PNG, None),
        (K::OpenSettings, _) => ("Open settings", SETTINGS, None),
        (K::SaveSettings, _) => ("Save settings", SETTINGS, Some("followpoint-settings.json")),
        (K::CustomImage, _) => ("Choose the image", PNG, None),
        (K::Skin, How::Folder) => ("Choose a skin folder", None, None),
        (K::Skin, _) => ("Choose a skin (.osk or .zip)", SKIN, None),
        (K::SoundSkin, How::Folder) => ("Skin folder to take hitsounds from", None, None),
        (K::SoundSkin, _) => ("Skin to take hitsounds from", SKIN, None),
        (K::Map, _) => ("Choose a beatmap", Some(("osu! beatmap or archive", &["osu", "osz", "olz"])), None),
        (K::Songs, _) => ("Choose your osu! Songs folder", None, None),
        (K::ExportDir, _) => ("Export followpoint images to", None, None),
        (K::ImportDir, _) => ("Folder with followpoint-N.png files", None, None),
        (K::CreatorImage(_), _) => ("Choose a picture for the layer", PNG, None),
        (K::CreatorFont(_), _) => ("Choose a font", Some(("font", &["ttf", "otf"])), None),
        (K::Screenshot, _) => ("Save 4K gameplay screenshot", PNG, Some("skin-studio-4k.png")),
    }
}

/// Asks for a file or folder on a thread of its own; what is chosen comes back as `Msg::Picked`.
pub fn pick(tx: &Sender<Msg>, cfg: &Config, kind: PickKind, how: How) {
    let tx = tx.clone();
    let songs = (!cfg.songs.is_empty()).then(|| PathBuf::from(&cfg.songs));
    let (title, filter, name) = dialog(kind, how);
    std::thread::spawn(move || {
        let mut d = rfd::FileDialog::new().set_title(title);
        if let Some((what, ext)) = filter {
            d = d.add_filter(what, ext);
        }
        if let Some(n) = name {
            d = d.set_file_name(n);
        }
        if let (PickKind::Map, Some(p)) = (kind, songs) {
            d = d.set_directory(p);
        }
        let r = match how {
            How::File => d.pick_file(),
            How::Folder => d.pick_folder(),
            How::Save => d.save_file(),
        };
        if let Some(p) = r {
            let _ = tx.send(Msg::Picked(kind, p));
        }
    });
}
