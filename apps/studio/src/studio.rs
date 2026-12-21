//! Editor state and everything that happens to it that is not drawing: settings edits, background jobs (frame
//! generation, loading maps, rasterizing skins, import, export) and their results.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use engine::atlas::Atlas;
use engine::gen::Frame;
use engine::presets;
use engine::settings::Settings;
use preview_window::session::{self, Session, SessionConfig};
use serde_json::Value;

use crate::paths::{self, Config};
use crate::skin_editor::SkinEditor;
use crate::state::{self, HistoryEntry};

mod host;
mod files;

pub use host::*;
pub use files::*;


/// A new gameplay session asked for: on the same map (a new skin, a changed setting) or on another one. Another map wins when both
/// are asked for before it loads.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Reload {
    SameMap,
    NewMap,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Animation,
    Timing,
    Look,
    Gameplay,
}

pub const TABS: [(Tab, &str); 4] = [
    (Tab::Animation, "Animation"),
    (Tab::Timing, "Timing"),
    (Tab::Look, "Look"),
    (Tab::Gameplay, "Gameplay"),
];

/// What a file dialog asks for (`How` says whether it is a file, a folder or where to save; `dialog` has the title and the files
/// offered).
#[derive(Clone, Copy, Debug)]
pub enum PickKind {
    SkinEditSkin,
    SkinEditPicture,
    SkinEditSaveAs,
    OpenSettings,
    SaveSettings,
    CustomImage,
    Skin,
    SoundSkin,
    Map,
    Songs,
    ExportDir,
    ImportDir,
    /// The picture of layer `n` of the element creator, and the font file of a text layer.
    CreatorImage(usize),
    CreatorFont(usize),
    Screenshot,
}

/// How a file dialog asks: for a file, a folder, or where to save one.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum How {
    File,
    Folder,
    Save,
}

pub enum Msg {
    SkinResult(u64, Arc<engine::img::Img>, Vec<(usize, usize)>, Arc<crate::skin_editor::Display>),
    /// A thumbnail of a picture of the skin: the list it belongs to, the file, the picture's size, the thumbnail's size and premultiplied RGBA.
    SkinThumb(u64, PathBuf, (u32, u32), [usize; 2], Vec<u8>),
    SkinScanDone(engine::scan::ScanReport),
    SkinReloadFiles { msg: String, modified: Vec<PathBuf>, resolved_downscale: Option<PathBuf> },
    /// The hitsound of the picked skin, found and decoded in the background: (the skin and the sound skin it is for, where it is, the sound).
    LogoSound((String, String), Option<PathBuf>, Option<preview_window::sfx::Clip>),
    /// The skins found at the start (in the background: lazer's are read from its database).
    Skins(Vec<(String, String)>),
    Frames { frames: Vec<Frame>, atlas: Arc<Atlas>, fps: f32 },
    /// A map session, built (GPU parts and all) on a worker: the frame only has to show it.
    Loaded(Result<Box<Session>, String>),
    Picked(PickKind, PathBuf),
    /// The list of maps of a library, read in the background for the map browser.
    MapIndex(crate::maps::Lib, Result<Arc<crate::maps::Index>, String>),
    /// A map's background made into a thumbnail for the map browser (size and RGBA), or nothing when it has none that can be read.
    MapThumb(String, Option<([usize; 2], Vec<u8>)>),
    Status(String),
    ImportDone(Result<engine::analyze::Analysis, String>),
    HistoryChanged,
    /// The skin mixer read one side (0: the open skin, 1: the skin parts are taken from), a thumbnail of one of its parts, and a
    /// finished mix.
    MixSide { gen: u64, side: usize, result: Result<crate::skin_mix::Survey, String> },
    MixThumb { gen: u64, side: usize, part: usize, size: [usize; 2], rgba: Vec<u8> },
    MixDone(Result<crate::skin_mix::Done, String>),
}

#[derive(Default)]
pub struct ImportState {
    pub folder: String,
    pub fps: String,
    pub result: Option<Value>,
    pub report: String,
    pub running: bool,
}

/// The text in the settings search box; the box is shown (it is a button until it is wanted), and wants the keyboard.
#[derive(Default)]
pub struct Search {
    pub text: String,
    pub open: bool,
    pub focus: bool,
}

/// The status text the toast last showed, and when it appeared.
pub struct Toast {
    pub shown: String,
    pub at: Instant,
}

/// The animation card: where it is in its loop (ms), how fast it plays, the last time it moved, whether it is being scrubbed or
/// plays, and the frame its texture shows.
pub struct AnimPreview {
    pub pos: f32,
    pub speed: f32,
    /// How many screen pixels each pixel of the animation gets (1 = real size). It is kept to what fits.
    pub zoom: f32,
    /// The most room the dock leaves the preview (width, height in points); the dock sets it every frame.
    pub limit: (f32, f32),
    pub last: Instant,
    pub scrub: bool,
    pub playing: bool,
    pub tex: Option<egui::TextureHandle>,
    pub idx: usize,
    pub gen: u64,
}

/// The logo in the toolbar: its picture, when it was last pressed (it bounces), the sound player, and the hitsound of the picked skin
/// (found once per skin and kept).
pub struct Logo {
    pub tex: Option<egui::TextureHandle>,
    /// The size in pixels the logo texture was made for.
    pub px: usize,
    pub pressed: Option<Instant>,
    pub sfx: preview_window::sfx::Sfx,
    sound: Option<((String, String), Option<PathBuf>)>,
    /// The skins whose hitsound is being found in the background.
    warm: Option<(String, String)>,
}

/// The gameplay session: the one to load when the frame is next drawn (`request_reload`), the map time and play state to carry on
/// from (set by the app), the .osu file it plays, and whether it is loading or failed to.
#[derive(Default)]
pub struct SessionLoad {
    pub pending: Option<Reload>,
    pub resume: Option<(f32, bool)>,
    pub map: Option<PathBuf>,
    pub loading: bool,
    pub error: String,
}

/// The two halves of the application: making followpoint animations (with the gameplay preview) and editing the pictures of a skin.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Followpoints,
    Skin,
}

/// Pending confirmation modal for unsaved work or destructive actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingConfirm {
    Quit,
    NewSettings,
    OpenSettings,
    CloseSkin,
    OpenSkin(PathBuf),
    RestoreAllBackups,
    DeletePreset(usize, String),
}
pub struct Studio {
    pub mode: Mode,
    pub skin_ed: crate::skin_editor::SkinEditor,
    pub cfg: Config,
    /// The settings as they were last written (`save_config`).
    cfg_saved: Config,
    pub settings: Settings,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    pub search: Search,
    pub frames: Vec<Frame>,
    pub fps: f32,
    pub atlas: Option<Arc<Atlas>>,
    /// Bumped whenever `atlas` changes, so the running session can pick it up.
    pub atlas_gen: u64,
    pub skins: Vec<(String, String)>,
    pub tab: Tab,
    /// Text being edited, by field id; refreshed from the settings whenever a box is not focused.
    pub bufs: HashMap<String, String>,
    pub status: String,
    /// Which graphics the app draws with (and whether the edits run on them), for the Settings menu.
    pub gpu_info: String,
    /// Open the Settings menu (a search result for one of its settings, or SKIN_STUDIO_OPEN=settings).
    pub open_settings: bool,
    pub toast: Toast,
    pub regen_pending: bool,
    pub regen_busy: bool,
    last_regen: Instant,
    pub map_cs_ar: Option<(f32, f32)>,
    pub history: Vec<HistoryEntry>,
    pub hist_confirm: Option<(String, Instant)>,
    pub import: ImportState,
    pub anim: AnimPreview,
    pub logo: Logo,
    skin_folder: std::cell::RefCell<Option<(String, Option<PathBuf>)>>,
    /// The motion editor's selection, zoom and undo history.
    pub motion: crate::motion::MotionState,
    /// The interface size in use now (a factor of the system's scaling), and the size a slider is being
    /// dragged to (only applied when it is let go: the slider itself grows and shrinks with the interface).
    pub ui_now: f32,
    pub ui_pending: Option<f32>,
    pub load: SessionLoad,
    /// The welcome card, opened again from the Guide button.
    pub show_guide: bool,
    /// The hotkey guide modal (opened from the Hotkeys button, Settings menu, or F1 / ?).
    pub show_hotkeys: bool,
    /// The tour being shown and its step (`tour.rs`).
    pub tour: Option<(crate::tour::Which, usize)>,
    /// The gameplay preview plays a copy of the skin with an element of the creator in it (`skin_editor::preview_element`): the
    pub element_preview: Option<(PathBuf, String)>,
    /// The map browser.
    pub maps: crate::maps::Picker,
    /// The export window.
    pub export: crate::export::ExportWin,
    /// Pending confirmation dialog (unsaved changes on quit/close/new/open, or destructive backup/preset actions).
    pub confirm: Option<PendingConfirm>,
    /// Follow-up action to run once an async Followpoints Save picker completes (e.g. Save & Quit / Save & New / Save & Open).
    pub after_save: Option<PendingConfirm>,
    /// Set once the user confirms exiting with unsaved work (or saves and exits).
    pub quit_confirmed: bool,
    pub pending_screenshot: Option<PathBuf>,
    pub tx: Sender<Msg>,
    pub rx: Receiver<Msg>,
    pub ctx: egui::Context,
}

impl Studio {
    pub fn new(ctx: egui::Context) -> Studio {
        let (tx, rx) = channel();
        let cfg = Config::load();
        let (tx_skins, songs) = (tx.clone(), cfg.songs.clone());
        std::thread::spawn(move || {
            let _ = tx_skins.send(Msg::Skins(paths::detect_skins(&songs).into_iter().map(|(l, p)| (l, p.to_string_lossy().to_string())).collect()));
        });
        let cfg_dock = (cfg.dock_open, cfg.dock_height);
        let cfg_zoom = cfg.anim_zoom;
        let mut s = Studio {
            mode: if std::env::var("SKIN_STUDIO_TAB").is_ok_and(|v| v == "skin") { Mode::Skin } else { Mode::Followpoints },
            skin_ed: Default::default(),
            cfg_saved: cfg.clone(),
            cfg,
            settings: presets::startup(),
            path: None,
            dirty: false,
            search: Search::default(),
            frames: vec![],
            fps: 60.0,
            atlas: None,
            atlas_gen: 0,
            skins: vec![],
            // SKIN_STUDIO_TAB opens a page directly (for checking the UI without clicking through it)
            tab: match std::env::var("SKIN_STUDIO_TAB").unwrap_or_default().as_str() {
                "timing" => Tab::Timing,
                "look" => Tab::Look,
                "gameplay" => Tab::Gameplay,
                _ => Tab::Animation,
            },
            bufs: HashMap::new(),
            status: String::new(),
            gpu_info: String::new(),
            open_settings: std::env::var("SKIN_STUDIO_OPEN").is_ok_and(|v| v == "settings"),
            toast: Toast { shown: String::new(), at: Instant::now() },
            regen_pending: true,
            regen_busy: false,
            last_regen: Instant::now() - std::time::Duration::from_secs(1),
            map_cs_ar: None,
            history: vec![],
            hist_confirm: None,
            import: ImportState::default(),
            anim: AnimPreview {
                pos: 0.0,
                speed: 1.0,
                zoom: cfg_zoom,
                limit: (900.0, 900.0),
                last: Instant::now(),
                scrub: false,
                playing: true,
                tex: None,
                idx: usize::MAX,
                gen: 0,
            },
            logo: Logo { tex: None, px: 0, pressed: None, sfx: preview_window::sfx::Sfx::new(), sound: None, warm: None },
            skin_folder: Default::default(),
            motion: crate::motion::MotionState::from_config(&cfg_dock),
            ui_now: 1.0,
            ui_pending: None,
            load: SessionLoad { pending: Some(Reload::NewMap), ..Default::default() },
            show_guide: false,
            show_hotkeys: false,
            tour: None,
            element_preview: None,
            maps: Default::default(),
            export: Default::default(),
            confirm: None,
            after_save: None,
            quit_confirmed: false,
            pending_screenshot: None,
            tx,
            rx,
            ctx,
        };
        s.skin_ed.pair_zoom = s.cfg.pair_zoom;
        // a settings file on the command line, or the last one used, opens right away
        let first = std::env::args().nth(1).filter(|a| !a.starts_with("--")).or_else(|| {
            let c = s.cfg.settings.clone();
            (!c.is_empty() && Path::new(&c).is_file()).then_some(c)
        });
        if let Some(p) = first {
            match load_settings_file(Path::new(&p)) {
                Ok(v) => {
                    s.settings = v;
                    s.path = Some(PathBuf::from(&p));
                }
                Err(e) => s.status = format!("Could not open the last settings: {e}. The default animation is open instead; open another file from File > Open."),
            }
        }
        s.reload_history();
        if let Ok(m) = std::env::var("STUDIO_MAP") {
            s.cfg.map = m;
        }
        // the page that was open last time, unless one is asked for
        if std::env::var("SKIN_STUDIO_TAB").is_err() {
            s.tab = TABS[s.cfg.page.min(TABS.len() - 1)].0;
        }
        if let Some(i) = std::env::var("STUDIO_TAB").ok().and_then(|v| v.parse::<usize>().ok()) {
            s.tab = TABS[i.min(TABS.len() - 1)].0;
        }
        // for looking at the skin editor without clicking through it: SKIN_STUDIO_EDIT is a skin folder, SKIN_STUDIO_EDIT_PIC part of a name
        if let Ok(dir) = std::env::var("SKIN_STUDIO_EDIT") {
            if s.skin_ed.open_skin(std::path::Path::new(&dir)).is_ok() {
                let tx0 = s.tx.clone();
                s.skin_ed.load_thumbs(&tx0);
                let pic = std::env::var("SKIN_STUDIO_EDIT_PIC").unwrap_or_default().to_lowercase();
                if let Some(f) = s.skin_ed.files.iter().find(|f| !pic.is_empty() && f.name.to_lowercase().contains(&pic)).map(|f| f.path.clone()) {
                    let tx = s.tx.clone();
                    let _ = s.skin_ed.open_picture(&f, Some(&tx));
                    if let Ok(v) = std::env::var("SKIN_STUDIO_EDIT_DEBAND") {
                        // "strength,grain"
                        let mut it = v.split(',').map(|x| x.trim().parse::<f32>().unwrap_or(0.0));
                        s.skin_ed.set_ops(vec![engine::edit::Op::deband(it.next().unwrap_or(0.8), it.next().unwrap_or(0.0))]);
                        s.skin_ed.recompute(&tx);
                    }
                    if std::env::var("SKIN_STUDIO_EDIT_OPS").is_ok() {
                        use engine::edit::{Op, Resample};
                        s.skin_ed.set_ops(vec![Op::Resize { w: 256, h: 256, mode: Resample::Crisp }, Op::Adjust { brightness: 0.0, contrast: 0.1, saturation: 0.2, hue: 20.0 }, Op::deband(0.6, 0.0)]);
                        s.skin_ed.recompute(&tx);
                    }
                }
                // SKIN_STUDIO_EDIT_PAGE=pictures|edits|scan|ini|output|create opens that page, SKIN_STUDIO_SCAN=1 scans the skin first, and
                // SKIN_STUDIO_CREATE=n starts the creator on template n of `ElementKind::ALL`
                if std::env::var("SKIN_STUDIO_SCAN").is_ok() {
                    s.skin_ed.scan_report = Some(engine::scan::scan_skin(std::path::Path::new(&dir)));
                    s.skin_ed.folded.insert("missing-open:Hit circles".into());
                }
                if let Some(k) = std::env::var("SKIN_STUDIO_CREATE").ok().and_then(|v| v.parse::<usize>().ok()) {
                    s.skin_ed.creator.select_kind(engine::create::ElementKind::ALL[k.min(engine::create::ElementKind::ALL.len() - 1)], Some(std::path::Path::new(&dir)));
                }
                use crate::skin_editor::SkinPage as P;
                match std::env::var("SKIN_STUDIO_EDIT_PAGE").unwrap_or_default().as_str() {
                    "elements" => s.skin_ed.page = P::Elements,
                    "edits" => s.skin_ed.page = P::Edits,
                    "scan" => s.skin_ed.page = P::Scan,
                    "ini" => s.skin_ed.page = P::Ini,
                    "output" => s.skin_ed.page = P::Output,
                    "mix" => s.skin_ed.page = P::Mix,
                    "create" => s.skin_ed.page = P::Create,
                    _ => {}
                }
                // SKIN_STUDIO_MIX=skin folder|group,group: the Mix page takes parts from that skin, with those groups open and chosen
                if let Ok(v) = std::env::var("SKIN_STUDIO_MIX") {
                    let (src, groups) = v.split_once('|').unwrap_or((v.as_str(), ""));
                    s.with_editor(|ed, h| crate::skin_mix::take_from(ed, h, std::path::PathBuf::from(src), groups));
                }
            }
        }
        // SKIN_STUDIO_LANE=lane,key picks a lane of the motion editor and one of its keys (for checking it without clicking)
        if let Ok(v) = std::env::var("SKIN_STUDIO_LANE") {
            let mut it = v.split(',').map(|x| x.trim().parse::<usize>().unwrap_or(0));
            let (lane, key) = (it.next().unwrap_or(0), it.next());
            s.motion.prop = lane;
            s.motion.curves = std::env::var("SKIN_STUDIO_KEYFRAMES").is_err();
            if let Some(k) = key {
                s.motion.sel = vec![(lane, k)];
            }
        }
        // SKIN_STUDIO_OPEN=guide|maps|export|osk|tour:<timing|motion>[:step] opens that window (for checking it without clicking; osk
        // with SKIN_STUDIO_EDIT)
        let open = std::env::var("SKIN_STUDIO_OPEN").unwrap_or_default();
        match open.as_str() {
            "guide" => s.show_guide = true,
            "maps" => s.maps.open = true,
            "export" => s.export(),
            "osk" => s.export_skin(),
            // tour:timing[:step] or tour:motion[:step]
            t if t.starts_with("tour") => {
                let mut it = t.split(':').skip(1);
                let w = if it.next() == Some("motion") { crate::tour::Which::Motion } else { crate::tour::Which::Timing };
                crate::tour::start(&mut s, w);
                crate::tour::go(&mut s, it.next().and_then(|n| n.parse().ok()).unwrap_or(0));
            }
            _ => {}
        }
        s.warm_logo_sound();
        s
    }

    pub fn reload_history(&mut self) {
        self.history = paths::config_dir().map(|d| state::history_list(&d)).unwrap_or_default();
    }

    pub fn skin_label(&self) -> String {
        if self.cfg.skin == "argon" || self.cfg.skin.is_empty() {
            "Argon Pro".to_string()
        } else {
            self.skins.iter().find(|(_, p)| *p == self.cfg.skin).map(|(l, _)| l.clone()).unwrap_or_else(|| label(&self.cfg.skin))
        }
    }

    /// The hitsound of the skin that is picked: the skin's own `normal-hitnormal` when it has one, else the one of the skin the hitsounds
    /// fall back to (the same order the preview uses). `None` when neither has it.
    pub fn skin_hitsound(&mut self) -> Option<PathBuf> {
        let key = (self.cfg.skin.clone(), self.cfg.sound_skin.clone());
        if let Some((k, found)) = &self.logo.sound {
            if *k == key {
                return found.clone();
            }
        }
        let found = find_hitsound(&key.0, &key.1);
        self.logo.sound = Some((key, found.clone()));
        found
    }

    /// Finds and decodes the hitsound of the picked skin in the background, and opens the audio device, so that the first click on the logo
    /// does not have to (it is cheap to call every frame).
    pub fn warm_logo_sound(&mut self) {
        let same = |k: &(String, String)| k.0 == self.cfg.skin && k.1 == self.cfg.sound_skin;
        if self.logo.sound.as_ref().is_some_and(|(k, _)| same(k)) || self.logo.warm.as_ref().is_some_and(same) {
            return;
        }
        let key = (self.cfg.skin.clone(), self.cfg.sound_skin.clone());
        self.logo.warm = Some(key.clone());
        self.logo.sfx.warm();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let found = find_hitsound(&key.0, &key.1);
            let clip = found.as_deref().and_then(preview_window::sfx::decode_file);
            let _ = tx.send(Msg::LogoSound(key, found, clip));
        });
    }

    /// The folder of the skin picked for the followpoint preview, if it is one (not Argon).
    /// Writes the app's settings when they changed. Called once a frame, so no change waits on a save that was forgotten.
    pub fn save_config(&mut self) {
        if self.cfg != self.cfg_saved {
            self.cfg.save();
            self.cfg_saved = self.cfg.clone();
        }
    }

    /// Flush config synchronously on exit so the last edit always reaches disk.
    pub fn save_config_sync(&mut self) {
        self.cfg.save_sync();
        self.cfg_saved = self.cfg.clone();
    }

    pub fn request_reload(&mut self, r: Reload) {
        self.load.pending = self.load.pending.max(Some(r));
    }

    /// The skin open in the skin editor changed on disk: when the preview plays it, it is loaded again (on the same map).
    pub fn editor_skin_changed(&mut self) {
        preview_window::session::invalidate_skin_cache();
        if self.skin_ed.dir.is_some() && self.skin_ed.dir == self.current_skin_folder() {
            self.request_reload(Reload::SameMap);
        }
    }

    pub fn current_skin_folder(&self) -> Option<PathBuf> {
        if self.cfg.skin.is_empty() || self.cfg.skin == "argon" {
            return None;
        }
        // (worked out once per picked skin: this is asked every frame)
        if let Some((k, v)) = &*self.skin_folder.borrow() {
            if *k == self.cfg.skin {
                return v.clone();
            }
        }
        let p = PathBuf::from(&self.cfg.skin);
        // (a skin of osu!lazer's database is edited in the folder it is copied out to)
        let found = game::realm::skin_copy_dir(&p).or_else(|| p.is_dir().then_some(p));
        *self.skin_folder.borrow_mut() = Some((self.cfg.skin.clone(), found.clone()));
        found
    }

    /// The volume the session should have: nothing while muted.
    pub fn effective_volume(&self) -> f32 {
        if self.cfg.muted { 0.0 } else { self.cfg.volume }
    }

    /// How loud the music and the hitsounds are against the volume, as the session takes it.
    pub fn mix(&self) -> preview_window::session::Mix {
        preview_window::session::Mix { music: self.cfg.music_volume, hits: self.cfg.hit_volume, map_volumes: self.cfg.map_hit_volumes }
    }

    fn session_config(&self, map: PathBuf) -> SessionConfig {
        SessionConfig {
            map,
            skin: match &self.element_preview {
                Some((dir, _)) => dir.clone(),
                None if self.mode == Mode::Skin && self.skin_ed.live_preview && self.skin_ed.dir.is_some() => self.skin_ed.dir.clone().unwrap(),
                None => PathBuf::from(if self.cfg.skin.is_empty() { "argon" } else { &self.cfg.skin }),
            },
            sound_skin: (!self.cfg.sound_skin.is_empty()).then(|| PathBuf::from(&self.cfg.sound_skin)),
            follow: self.atlas.clone(),
            audio: true,
            volume: self.effective_volume(),
            offset_ms: self.cfg.offset_ms,
            cursor_scale: self.cfg.cursor_scale,
            show_cursor: self.cfg.show_cursor,
            hit_lighting: self.cfg.hit_lighting,
            snake_in: self.cfg.snake_in,
            snake_out: self.cfg.snake_out,
            speed: self.cfg.speed,
            override_cs: self.cfg.cs_override_on.then_some(self.cfg.cs_override),
            override_ar: self.cfg.ar_override_on.then_some(self.cfg.ar_override),
            hard_rock: self.cfg.mod_hr,
            hidden: self.cfg.mod_hd,
            resume: None,
            map_colors: self.cfg.map_colors,
            map_hitsounds: self.cfg.map_hitsounds,
            auto_offset: self.cfg.auto_offset,
            mix: self.mix(),
            // (looked up on the worker once the map is known)
            stars: None,
            map_offset_ms: 0.0,
            bg: None,
            bg_dim: self.cfg.bg_dim,
            bg_blur: self.cfg.bg_blur,
            show_hud: self.cfg.show_hud,
            imperfect_play: self.cfg.imperfect_play,
            overlay: if self.mode == Mode::Skin && self.skin_ed.live_preview {
                let sig = self.skin_ed.live_overlay_sig();
                self.skin_ed.build_live_overlay(sig)
            } else {
                None
            },
        }
    }

    /// Start loading the map and skin on a worker thread; `ss` is the pixels per view unit it should be rasterized for, `gpu` where
    /// it is drawn (device, queue, surface format and size). True when another map is coming (not the same one with a new skin).
    pub fn start_session_load(&mut self, ss: f32, gpu: (wgpu::Device, wgpu::Queue, wgpu::TextureFormat, (u32, u32))) -> bool {
        let reload = self.load.pending.take();
        self.load.error.clear();
        self.load.loading = true;
        // a skin change keeps the map that is playing; only a request for another map picks one
        let keep = (reload != Some(Reload::NewMap)).then(|| self.load.map.clone()).flatten();
        let keep_same = keep.is_some();
        let spec = keep.map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| self.cfg.map.clone());
        let songs = self.cfg.songs.clone();
        let library = self.cfg.library.clone();
        let stars = paths::star_range(self.cfg.stars_min, self.cfg.stars_max);
        let mut template = self.session_config(PathBuf::new());
        // only when the same map is kept; a new map starts from its beginning
        template.resume = if keep_same { self.load.resume } else { None };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = paths::resolve_map(&spec, if songs.is_empty() { None } else { Some(&songs) }, &library, stars)
                .and_then(|map| {
                    let mut cfg = template;
                    let (stars, offset) = paths::map_facts(&map, &songs).unwrap_or((None, 0.0));
                    cfg.stars = stars;
                    cfg.map_offset_ms = offset;
                    cfg.map = map;
                    let mut prep = session::prepare(cfg, ss)?;
                    if let Some(bg) = prep.background_path().and_then(|p| decode_background(&p)) {
                        prep.set_background(bg);
                    }
                    Ok(prep)
                })
                .map(|p| Box::new(Session::finish(p, gpu.0, gpu.1, gpu.2, gpu.3)));
            let _ = tx.send(Msg::Loaded(r));
        });
        !keep_same
    }

    /// Settings changed: regenerate soon. Generation runs on a worker so typing never stalls.
    pub fn edited(&mut self) {
        self.dirty = true;
        self.regen_pending = true;
    }

    pub fn pump_regen(&mut self) {
        if !self.regen_pending || self.regen_busy {
            return;
        }
        // Throttle full 240 fps frame regeneration during an active motion-key drag so rayon doesn't starve the UI thread.
        if self.motion.is_dragging() && self.last_regen.elapsed() < std::time::Duration::from_millis(65) {
            return;
        }
        self.regen_pending = false;
        self.regen_busy = true;
        self.last_regen = Instant::now();
        let settings = self.settings.clone();
        let cs_ar = self.map_cs_ar;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let frames = engine::gen::build_frames(&settings, 1, &Default::default());
            // the live views show the line as it would look on the map being played: CS and AR decide the spacing
            let atlas = match (settings.is_seamless(), cs_ar) {
                (true, Some((cs, ar))) => {
                    let matched = Settings { sl_cs: cs, sl_ar: ar, ..settings.clone() };
                    let f = engine::gen::build_frames(&matched, 1, &Default::default());
                    Atlas::from_frames(&f, settings.fps)
                }
                _ => Atlas::from_frames(&frames, settings.fps),
            };
            let _ = tx.send(Msg::Frames { frames, atlas: Arc::new(atlas), fps: settings.fps });
        });
    }

    /// Handle every message that arrived from workers and dialogs. Returns a prepared session when one is ready.
    pub fn drain(&mut self) -> Option<Box<Session>> {
        let mut loaded = None;
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Frames { frames, atlas, fps } => {
                    self.regen_busy = false;
                    self.frames = frames;
                    self.fps = fps;
                    self.atlas = Some(atlas);
                    self.atlas_gen += 1;
                }
                Msg::Loaded(Ok(s)) => {
                    self.load.map = Some(s.map_path.clone());
                    loaded = Some(s);
                }
                Msg::Loaded(Err(e)) => {
                    self.load.loading = false;
                    self.load.error = e;
                }
                Msg::Status(s) => self.status = s,
                Msg::MapIndex(lib, r) => self.maps.built(lib, r),
                Msg::MapThumb(key, img) => self.maps.got_thumb(&self.ctx, key, img),
                Msg::SkinResult(gen, img, dims, display) => self.skin_ed.got_result(gen, img, dims, Some(display)),
                Msg::Skins(found) => {
                    // (a skin picked before the list came stays in it)
                    let picked: Vec<_> = self.skins.drain(..).filter(|(_, p)| !found.iter().any(|(_, q)| q == p)).collect();
                    self.skins = picked.into_iter().chain(found).collect();
                }
                Msg::LogoSound(key, path, clip) => {
                    if let Some(p) = &path {
                        self.logo.sfx.insert(p, clip);
                    }
                    self.logo.sound = Some((key, path));
                    self.logo.warm = None;
                }
                Msg::SkinThumb(gen, path, dims, size, rgba) => self.skin_ed.got_thumb(&self.ctx, gen, path, dims, size, rgba),
                Msg::SkinScanDone(report) => {
                    let msg = format!("Scanned {} files · {} flagged", report.total_files, report.flagged.len());
                    self.skin_ed.scan_running = false;
                    self.skin_ed.scan_report = Some(report);
                    self.status = msg;
                }
                Msg::SkinReloadFiles { msg, modified, resolved_downscale } => {
                    self.skin_ed.after_disk_mutation(&modified, resolved_downscale.as_deref(), &self.tx);
                    self.editor_skin_changed();
                    self.status = msg;
                }
                Msg::HistoryChanged => self.reload_history(),
                Msg::MixSide { gen, side, result } => crate::skin_mix::got_side(&mut self.skin_ed, gen, side, result),
                Msg::MixThumb { gen, side, part, size, rgba } => self.with_editor(|ed, h| crate::skin_mix::got_thumb(ed, h, gen, side, part, size, rgba)),
                Msg::MixDone(r) => self.with_editor(|ed, h| crate::skin_mix::got_done(ed, h, r)),
                Msg::ImportDone(r) => {
                    self.import.running = false;
                    match r {
                        Ok(a) => {
                            let mut report = a.notes.join("\n");
                            if let Some(m) = a.matched {
                                report.push_str(&format!("\n\nMatch: {:.0}%", m * 100.0));
                            }
                            self.import.report = report;
                            self.import.result = Some(a.settings);
                        }
                        Err(e) => {
                            self.import.report = e;
                            self.import.result = None;
                        }
                    }
                }
                Msg::Picked(kind, p) => self.picked(kind, p),
            }
        }
        loaded
    }

    pub fn apply_effect(&mut self, name: &str) {
        self.motion.remember(&self.settings);
        let mut v = self.settings.to_json();
        presets::apply_effect(&mut v, name);
        self.settings = Settings::from_json(&v);
        self.bufs.clear();
        self.edited();
    }

    pub fn set_source(&mut self, name: &str) {
        self.motion.remember(&self.settings);
        state::set_source(&mut self.settings, name);
        self.bufs.clear();
        self.edited();
    }

    /// Changes the settings with `f` (kept in range, and undone in one step with the changes just before it).
    pub fn edit(&mut self, f: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        f(&mut self.settings);
        self.settings.sanitize();
        if self.settings != before {
            self.motion.remember_coalesced(&before);
            self.edited();
        }
    }
}

/// The hitsound of a skin: its own `normal-hitnormal` when it has one, else the one of the skin the hitsounds fall back to.
fn find_hitsound(skin: &str, sound_skin: &str) -> Option<PathBuf> {
    let skin_path = PathBuf::from(if skin.is_empty() { "argon" } else { skin });
    let mut skins: Vec<game::skin::Skin> = vec![];
    if let Ok(s) = game::skin::Skin::open(&skin_path) {
        if s.style == game::skin::Style::Legacy {
            skins.push(s);
        }
    }
    if !sound_skin.is_empty() {
        if let Ok(s) = game::skin::Skin::open(std::path::Path::new(sound_skin)) {
            skins.push(s);
        }
    }
    skins.iter().find_map(|s| s.find_sound("normal-hitnormal"))
}

/// Decode a map background image (JPEG/PNG/WebP) into RGBA8, capped at 1920x1080, with a 1-entry cache so skin reloads skip re-decoding.
fn decode_background(path: &std::path::Path) -> Option<Arc<(Vec<u8>, u32, u32)>> {
    static CACHE: std::sync::Mutex<Option<(PathBuf, Arc<(Vec<u8>, u32, u32)>)>> = std::sync::Mutex::new(None);
    if let Some((p, img)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if p == path {
            return Some(img.clone());
        }
    }
    let bytes = std::fs::read(path).ok()?;
    let mut img = image::load_from_memory(&bytes).ok()?;
    if img.width() > 1920 || img.height() > 1080 {
        img = img.resize(1920, 1080, image::imageops::FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let out = Arc::new((rgba.into_raw(), w, h));
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((path.to_path_buf(), out.clone()));
    Some(out)
}
