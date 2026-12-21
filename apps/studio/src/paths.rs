//! Where things live on each platform, and the saved choices.
use std::path::{Path, PathBuf};

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

fn home() -> Option<PathBuf> {
    env_path("HOME").or_else(|| env_path("USERPROFILE"))
}

/// Where osu!stable is installed, as osu!stable itself records it: the program its `.osz` files open with (it can be installed
/// anywhere, not only in the default folder).
#[cfg(windows)]
fn registry_stable_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CLASSES_ROOT, RRF_RT_REG_SZ};
    for key in ["osustable.File.osz\\Shell\\Open\\Command", "osustable.File.osk\\Shell\\Open\\Command"] {
        let k: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
        let mut buf = vec![0u16; 2048];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: the key is NUL terminated and `len` is the size of `buf` in bytes
        let r = unsafe { RegGetValueW(HKEY_CLASSES_ROOT, k.as_ptr(), std::ptr::null(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        if r != 0 {
            continue;
        }
        let cmd = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
        // "C:\\osu!\\osu!.exe" "%1"
        let exe = match cmd.strip_prefix('"') {
            Some(rest) => rest.split('"').next().unwrap_or(""),
            None => cmd.split_whitespace().next().unwrap_or(""),
        };
        if let Some(dir) = std::path::Path::new(exe).parent().filter(|d| d.is_dir()) {
            return Some(dir.to_path_buf());
        }
    }
    None
}

/// osu!stable's install folders that exist, most likely first: OSU_STABLE_DIR, the one osu!stable registered, the folder above the
/// chosen Songs folder, and the usual places (Windows, Wine).
pub fn stable_dirs(songs: &str) -> Vec<PathBuf> {
    let mut c: Vec<PathBuf> = Vec::new();
    if let Some(p) = env_path("OSU_STABLE_DIR") {
        c.push(p);
    }
    #[cfg(windows)]
    c.extend(registry_stable_dir());
    if !songs.is_empty() {
        c.extend(std::path::Path::new(songs).parent().map(|p| p.to_path_buf()));
    }
    if cfg!(windows) {
        if let Some(l) = env_path("LOCALAPPDATA") {
            c.push(l.join("osu!"));
        }
    }
    if let Some(h) = home() {
        for rel in [".local/share/osu-wine/osu!", ".local/share/osu-wine/OSU", "osu!", ".osu"] {
            c.push(h.join(rel));
        }
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for d in c {
        let is_stable = d.join("osu!.exe").is_file() || d.join("Skins").is_dir() || d.join("Songs").is_dir();
        if is_stable && !out.iter().any(|o| o == &d) {
            out.push(d);
        }
    }
    out
}

/// The Songs folder of an osu!stable install: the `BeatmapDirectory` of its `osu!.<user>.cfg` when it was moved, else `Songs`.
pub fn stable_songs(dir: &std::path::Path) -> PathBuf {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !(name.starts_with("osu!.") && name.ends_with(".cfg")) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
            for line in text.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    if k.trim().eq_ignore_ascii_case("BeatmapDirectory") && !v.trim().is_empty() {
                        let p = PathBuf::from(v.trim());
                        return if p.is_absolute() { p } else { dir.join(p) };
                    }
                }
            }
        }
    }
    dir.join("Songs")
}

/// osu!stable's Songs folder, if it can be found.
pub fn default_songs() -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = Vec::new();
    if let Some(p) = env_path("OSU_SONGS") {
        c.push(p);
    }
    c.extend(stable_dirs("").iter().map(|d| stable_songs(d)));
    if let Some(h) = home() {
        c.push(h.join(".local/share/osu/Songs"));
    }
    c.into_iter().find(|p| p.is_dir())
}

/// The newest skin export (`.osk`) from lazer or folder in stable's Skins directory, used as a starting point for
/// the hitsounds.
pub fn detect_skin() -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for d in skin_dirs("") {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let ok = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("osk")) || (p.is_dir() && p.join("skin.ini").exists());
            if !ok {
                continue;
            }
            let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(bt, _)| t > *bt) {
                best = Some((t, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

pub fn config_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        Some(env_path("APPDATA")?.join("skin-studio"))
    } else {
        Some(env_path("XDG_CONFIG_HOME").or_else(|| home().map(|h| h.join(".config")))?.join("skin-studio"))
    }
}

fn config_file() -> Option<PathBuf> {
    Some(config_dir()?.join("config.json"))
}

/// The skins of osu!lazer's own database, by their names (`realm::skin_path`: a skin is read where lazer keeps its files, and only
/// copied out, to `realm::skin_copy_dir`, when the skin editor or the mixer opens it).
static LAZER_SKINS: std::sync::Mutex<Vec<(PathBuf, PathBuf, game::realm::LazerSkin)>> = std::sync::Mutex::new(Vec::new());

fn lazer_skins() -> Vec<(String, PathBuf)> {
    let Some(dir) = game::realm::lazer_dir() else { return Vec::new() };
    let Ok(lib) = game::realm::library(&dir) else { return Vec::new() };
    let mut skins = lib.skins.clone();
    skins.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let mut reg = LAZER_SKINS.lock().unwrap();
    reg.clear();
    let mut out = Vec::new();
    for s in skins {
        let name = game::realm::skin_path(&s);
        out.push((format!("{} (osu!lazer)", s.name), name.clone()));
        reg.push((name, dir.clone(), s));
    }
    out
}

/// A skin of osu!lazer's database (`realm::skin_path`) that has not been copied out yet: what has to be copied (file in lazer's store,
/// where it goes), so it can be opened in the skin editor at once and copied in the background. `None` for any other skin, or one
/// copied before.
pub fn skin_copy_plan(path: &std::path::Path) -> Option<Vec<(PathBuf, PathBuf)>> {
    let reg = LAZER_SKINS.lock().unwrap();
    let (_, dir, s) = reg.iter().find(|(n, _, _)| n == path)?;
    let dest = game::realm::skin_copy_dir(path)?;
    (!game::realm::skin_copied(dir, s, &dest)).then(|| game::realm::skin_copy_jobs(dir, s, &dest))
}

/// The folders skins are kept in: lazer's exports, the Skins folder of every osu!stable install found, and the skins made here.
fn skin_dirs(songs: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(a) = env_path("APPDATA") {
        dirs.push(a.join("osu").join("exports"));
    }
    if let Some(h) = home() {
        dirs.push(h.join(".local/share/osu/exports"));
    }
    dirs.extend(stable_dirs(songs).into_iter().map(|d| d.join("Skins")));
    dirs.extend(new_skins_dir());
    dirs
}

/// Where the skin mixer makes new skins (next to the settings).
pub fn new_skins_dir() -> Option<PathBuf> {
    Some(config_dir()?.join("new-skins"))
}

/// Where an .osk is usually saved, those of them that exist: osu!lazer's exports folder, the desktop, downloads.
pub fn osk_places() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for d in [env_path("APPDATA").map(|a| a.join("osu").join("exports")), home().map(|h| h.join(".local/share/osu/exports"))].into_iter().flatten() {
        out.push(("osu!lazer exports".to_string(), d));
    }
    if let Some(h) = home() {
        out.push(("Desktop".into(), h.join("Desktop")));
        out.push(("Downloads".into(), h.join("Downloads")));
    }
    out.retain(|(_, p)| p.is_dir());
    out
}

/// Where a skin of the list comes from, in a word, from where it is (no disk access): one of osu!lazer's own (copied out of its
/// database), an export of lazer's, one of an osu!stable Skins folder, or one opened from anywhere else.
pub fn skin_source(path: &str) -> &'static str {
    let p = std::path::Path::new(path);
    let name = |p: Option<&std::path::Path>| p.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let parent = p.parent();
    if game::realm::skin_copy_dir(p).is_some() {
        "lazer"
    } else if name(parent) == "exports" && name(parent.and_then(|q| q.parent())) == "osu" {
        "lazer export"
    } else if name(parent) == "new-skins" && new_skins_dir().is_some_and(|d| parent == Some(d.as_path())) {
        "made here"
    } else if name(parent) == "skins" {
        "stable"
    } else {
        "imported"
    }
}

/// Every skin we can find: lazer's own, then lazer exports and stable Skins folders, newest first. `songs` is the chosen Songs folder
/// (the osu!stable install above it is searched too).
pub fn detect_skins(songs: &str) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for d in skin_dirs(songs) {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let is_osk = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("osk"));
            let is_dir = p.is_dir() && p.join("skin.ini").exists();
            if !(is_osk || is_dir) {
                continue;
            }
            let label = if is_osk { p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default() } else { p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default() };
            let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            found.push((t, label, p));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    // the skins of the game itself first: they are the ones in use
    let mut all = lazer_skins();
    all.extend(found.into_iter().map(|(_, l, p)| (l, p)));
    all
}

/// The top of the star rating range a random map is picked from; a maximum this high means no upper limit.
pub const STARS_NO_MAX: f32 = 15.0;

/// The range of star ratings a random map may have, as the library pickers take it (`None`: any map).
pub fn star_range(min: f32, max: f32) -> Option<(f32, f32)> {
    let max = if max >= STARS_NO_MAX { f32::INFINITY } else { max };
    (min > 0.0 || max.is_finite()).then_some((min, max))
}

/// `random` / `random:SEED` picks a map from the library (with a star rating in `stars`, when given), anything else is a path to an
/// .osu file.
pub fn resolve_map(spec: &str, songs: Option<&str>, library: &str, stars: Option<(f32, f32)>) -> Result<PathBuf, String> {
    if let Some(rest) = spec.strip_prefix("random") {
        let seed = rest.trim_start_matches(':').parse().unwrap_or_else(|_| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1));
        // lazer's own library (read from its Realm database) unless stable was asked for
        if library != "stable" {
            if let Some(dir) = game::realm::lazer_dir() {
                match game::realm::random_map(&dir, seed, stars) {
                    Ok(p) => return Ok(p),
                    Err(e) if library == "lazer" => return Err(e),
                    Err(_) => {} // automatic: fall back to the stable Songs folder
                }
            }
            if library == "lazer" {
                return Err("osu!lazer's data folder was not found (set OSU_LAZER_DIR to it).".into());
            }
        }
        let songs: PathBuf = songs.map(PathBuf::from).or_else(default_songs).ok_or("No Songs folder found: choose it, or pick a .osu, .osz or .olz file, in the Map menu over the view.")?;
        match stars {
            None => game::library::random_map(&songs, seed, None).map(|(p, _)| p),
            Some(range) => {
                // the star ratings come from osu!stable's own list of its maps
                let db = stable_dirs(&songs.to_string_lossy()).into_iter().map(|d| d.join("osu!.db")).find(|p| p.is_file());
                let db = db.ok_or("Picking random maps by star rating needs osu!stable's osu!.db, which was not found.")?;
                game::library::random_map(&songs, seed, Some((range, &db))).map(|(p, _)| p)
            }
        }
    } else {
        let p = PathBuf::from(spec);
        let is_archive = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("osz") || e.eq_ignore_ascii_case("olz"));
        if is_archive {
            game::library::open_archive(&p)
        } else {
            Ok(p)
        }
    }
}

/// What osu!lazer or osu!stable knows of a map, when either library has it: its star rating (no mods) and the offset osu!lazer adds to
/// its clock for it (minus the set's online offset, plus the player's own offset of the difficulty in lazer), in ms.
pub fn map_facts(osu: &Path, songs: &str) -> Option<(Option<f32>, f32)> {
    if let Some(f) = game::realm::lazer_dir().and_then(|dir| game::realm::lazer_map_of(&dir, osu)) {
        return Some(f);
    }
    let songs_dir = if songs.is_empty() { default_songs()? } else { PathBuf::from(songs) };
    let db = stable_dirs(&songs_dir.to_string_lossy()).into_iter().map(|d| d.join("osu!.db")).find(|p| p.is_file())?;
    game::library::stable_map_of(&db, &songs_dir, osu)
}

/// The app's own settings, kept in `config.json` (`load`, `save`). A key missing from the file takes its default.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub settings: String,
    /// "argon", "argon-pro" or a skin path
    pub skin: String,
    pub sound_skin: String,
    /// "random" or an .osu path
    pub map: String,
    pub songs: String,
    pub volume: f32,
    /// Audio is off until the user turns it on.
    pub muted: bool,
    /// Music offset in ms (positive = the song comes later than the map).
    pub offset_ms: f32,
    pub cursor_scale: f32,
    pub hit_lighting: bool,
    /// Map background dim in the gameplay preview (0 = full brightness, 1 = pure black; default 1.0).
    #[serde(default = "default_bg_dim")]
    pub bg_dim: f32,
    /// Map background blur in the gameplay preview (0 = sharp, 1 = full blur, matching osu!lazer).
    #[serde(default)]
    pub bg_blur: f32,
    #[serde(default = "yes")]
    pub show_hud: bool,
    /// Simulate periodic 100s, 50s, and misses (with combo breaks and HP drops) so all judgement sprites and HUD states can be inspected.
    #[serde(default)]
    pub imperfect_play: bool,
    /// The cursor (and its trail) of the gameplay preview is drawn.
    pub show_cursor: bool,
    /// The skin editor keeps the picture where it is on the screen when going between a picture's 1x and @2x (the zoom doubles or
    /// halves with it), so the two can be compared.
    pub pair_zoom: bool,
    /// Saving an @2x picture in the skin editor also writes its 1x (area-averaged to half the size), so the two never drift apart.
    pub save_1x: bool,
    pub snake_in: bool,
    pub snake_out: bool,
    pub speed: f32,
    /// Where random maps come from: "auto", "lazer" or "stable".
    pub library: String,
    /// The motion dock: open or folded, and how tall.
    pub dock_open: bool,
    pub dock_height: f32,
    /// How big the interface is, as a factor of the system's scaling (1 = 100%).
    pub ui_scale: f32,
    /// Optional CS/AR overrides and HR/HD mod previews for the live gameplay preview.
    pub cs_override_on: bool,
    pub cs_override: f32,
    pub ar_override_on: bool,
    pub ar_override: f32,
    pub mod_hr: bool,
    pub mod_hd: bool,
    /// The star ratings a random map (F2) is picked from: `stars_min` up (0 = any), up to `stars_max` (`STARS_NO_MAX` and up = no
    /// upper limit).
    pub stars_min: f32,
    pub stars_max: f32,
    /// Add the offset worked out from each map's music to the music offset (`preview_window::sync`; on by default).
    pub auto_offset: bool,
    /// Draw with the more powerful of two graphics cards (a laptop's own, not the processor's; on by default). Read when the app starts.
    pub high_performance_gpu: bool,
    /// Run the heavy edits (blur, deband, denoise, anti-alias) on the graphics card when there is one (on by default).
    pub gpu_edits: bool,
    /// Less motion in the interface: panels appear without sliding and the logo does not hop (off by default, whatever the system says).
    pub reduce_motion: bool,
    /// The page of the Followpoints panel that was open last (an index into `TABS`), opened again at the next start.
    pub page: usize,
    /// The panel on the left (the settings of the Followpoints tab and the pages of the skin editor): shown or folded away.
    pub panel_open: bool,
    /// The welcome card has been read and closed (it shows on the first start). A configuration from before the card existed belongs
    /// to someone who already knows their way around.
    #[serde(default = "yes")]
    pub welcomed: bool,
    /// Of a map's beatmap skin, the preview uses its own colors (combo colors, slider border and slider body; on by default) and its
    /// own hitsounds (off by default).
    pub map_colors: bool,
    pub map_hitsounds: bool,
    /// How loud the music and the hitsounds are, each against the volume (0 to 1), and whether the map's own hitsound volumes
    /// count (off: every hitsound at full volume).
    pub music_volume: f32,
    pub hit_volume: f32,
    pub map_hit_volumes: bool,
    /// The size of the animation preview in the motion editor (screen pixels per pixel of the animation).
    pub anim_zoom: f32,
    /// How the map browser is sorted.
    pub map_sort: crate::maps::Sort,
    /// The map browser's order turned round.
    pub map_sort_reverse: bool,
    /// Favorited map keys (lazer set id or stable folder name) shown with a star in the map browser and filterable with `fav`.
    #[serde(default)]
    pub favorite_maps: Vec<String>,
    /// animation left behind; write the frame rate into skin.ini; open the folder afterwards).
    pub export_recent: Vec<String>,
    pub export_clean: bool,
    pub export_set_fps: bool,
    pub export_open: bool,
    /// The same for packing a skin into an .osk: the folders packed into last, and whether the .osk is then opened in osu!.
    pub osk_recent: Vec<String>,
    pub osk_import: bool,
    /// Keep advanced folds expanded by default across all panels.
    #[serde(default)]
    pub show_advanced: bool,
    /// When a map reaches its end: true advances to another random map, false loops the current map.
    #[serde(default)]
    pub map_end_random: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            settings: String::new(),
            skin: "argon".into(),
            sound_skin: detect_skin().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
            map: "random".into(),
            songs: default_songs().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
            volume: 0.10,
            muted: true,
            offset_ms: 0.0,
            cursor_scale: 1.0,
            hit_lighting: false,
            bg_dim: default_bg_dim(),
            bg_blur: 0.0,
            show_hud: true,
            imperfect_play: false,
            show_cursor: true,
            pair_zoom: true,
            save_1x: true,
            snake_in: true,
            snake_out: true,
            speed: 1.0,
            library: "auto".into(),
            // a first start shows the gameplay and the settings; the motion editor is one click away
            dock_open: false,
            dock_height: 360.0,
            ui_scale: 1.0,
            cs_override_on: false,
            cs_override: 4.0,
            ar_override_on: false,
            ar_override: 9.0,
            mod_hr: false,
            mod_hd: false,
            stars_min: 0.0,
            stars_max: STARS_NO_MAX,
            auto_offset: true,
            high_performance_gpu: true,
            gpu_edits: true,
            reduce_motion: false,
            page: 0,
            panel_open: true,
            welcomed: false,
            map_colors: true,
            map_hitsounds: false,
            music_volume: 1.0,
            hit_volume: 1.0,
            map_hit_volumes: true,
            anim_zoom: 1.0,
            map_sort: crate::maps::Sort::Title,
            map_sort_reverse: false,
            favorite_maps: Vec::new(),
            export_recent: Vec::new(),
            export_clean: true,
            export_set_fps: false,
            export_open: false,
            osk_recent: Vec::new(),
            osk_import: false,
            show_advanced: false,
            map_end_random: false,
        }
    }
}
fn yes() -> bool {
    true
}

fn default_bg_dim() -> f32 {
    1.0
}

impl Config {
    pub fn load() -> Config {
        // tests start from the defaults, whatever the real configuration holds
        if cfg!(test) {
            return Config::default();
        }
        let Some(text) = config_file().and_then(|f| std::fs::read_to_string(f).ok()) else { return Config::default() };
        let Ok(mut c) = serde_json::from_str::<Config>(&text) else { return Config::default() };
        c.sanitize();
        c
    }

    /// Keeps what was read in range, points a path into the working copies of an older version (in the temporary folder) to where
    /// they are now (`game::work_dir`), and names a map or a skin of lazer's database as it is named now (`realm::migrate_path`).
    fn sanitize(&mut self) {
        let old = std::env::temp_dir().join("skinstudio").to_string_lossy().to_string();
        let new = game::work_dir().to_string_lossy().to_string();
        if old != new {
            for p in [&mut self.settings, &mut self.skin, &mut self.sound_skin, &mut self.map, &mut self.songs, &mut self.library] {
                if let Some(rest) = p.strip_prefix(&old) {
                    *p = format!("{new}{rest}");
                }
            }
        }
        for p in [&mut self.skin, &mut self.sound_skin, &mut self.map] {
            if let Some(name) = game::realm::migrate_path(p) {
                *p = name;
            }
        }
        self.volume = self.volume.clamp(0.0, 1.0);
        self.music_volume = self.music_volume.clamp(0.0, 1.0);
        self.hit_volume = self.hit_volume.clamp(0.0, 1.0);
        self.offset_ms = self.offset_ms.clamp(-1000.0, 1000.0);
        self.cursor_scale = self.cursor_scale.clamp(0.3, 3.0);
        self.speed = self.speed.clamp(0.1, 2.0);
        self.anim_zoom = self.anim_zoom.clamp(0.25, 16.0);
        self.dock_height = self.dock_height.clamp(300.0, 900.0);
        // (below 0.5 is the automatic size of older versions)
        self.ui_scale = if self.ui_scale >= 0.5 { (self.ui_scale.clamp(0.5, 2.0) * 10.0).round() / 10.0 } else { 1.0 };
        self.cs_override = self.cs_override.clamp(0.0, 10.0);
        self.ar_override = self.ar_override.clamp(0.0, 11.0);
        self.stars_min = self.stars_min.clamp(0.0, STARS_NO_MAX);
        self.stars_max = self.stars_max.clamp(self.stars_min, STARS_NO_MAX);
    }

    fn write_atomic(path: &Path, body: &str) {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, body.as_bytes()).is_ok() {
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::write(path, body.as_bytes());
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }

    /// Write config synchronously and atomically (used on app exit so the last change is never dropped).
    pub fn save_sync(&self) {
        if cfg!(test) {
            return;
        }
        let Some(f) = config_file() else { return };
        let Ok(json) = serde_json::to_string_pretty(self) else { return };
        Self::write_atomic(&f, &json);
    }

    pub fn save(&self) {
        // tests must never touch the real configuration
        if cfg!(test) {
            return;
        }
        let Some(f) = config_file() else { return };
        let Ok(json) = serde_json::to_string_pretty(self) else { return };
        static TX: std::sync::LazyLock<std::sync::mpsc::Sender<(PathBuf, String)>> = std::sync::LazyLock::new(|| {
            let (tx, rx) = std::sync::mpsc::channel::<(PathBuf, String)>();
            let _ = std::thread::Builder::new().name("config-writer".into()).spawn(move || {
                while let Ok(mut latest) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        latest = newer;
                    }
                    Config::write_atomic(&latest.0, &latest.1);
                }
            });
            tx
        });
        let _ = TX.send((f, json));
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    /// A config of an earlier version, which named lazer's maps and skins by folders that stood for them, names them as they are
    /// named now; other paths are left as they are.
    #[test]
    fn old_lazer_paths_in_a_config_are_renamed() {
        let work = game::work_dir();
        let mut c: Config = serde_json::from_value(serde_json::json!({
            "map": work.join("lazer").join("0123456789abcdef").join("Artist - Title [Hard].osu"),
            "skin": work.join("lazer-skins").join("My Skin-0a1b2c3d"),
            "sound_skin": "C:/osu/Skins/Other",
        }))
        .unwrap();
        c.sanitize();
        assert_eq!(c.map, "lazer:0123456789abcdef/Artist - Title [Hard].osu");
        assert_eq!(c.skin, "lazer-skin:My Skin-0a1b2c3d");
        assert_eq!(c.sound_skin, "C:/osu/Skins/Other");
    }
}

#[cfg(test)]
mod lazer_skin_tests {
    /// A skin of lazer's database is listed, and plays without being copied out.
    #[test]
    #[ignore]
    fn lists_and_reads_the_cerkie_skin() {
        let skins = super::detect_skins("");
        let (label, path) = skins.iter().find(|(l, _)| l.starts_with("Cerkie lazer (may 2026) (osu!lazer)")).expect("skin in the list").clone();
        println!("{label} -> {}", path.display());
        let skin = game::skin::Skin::open(&path).expect("opens");
        println!("{} cursor: {:?}", skin.name, skin.find("cursor"));
        assert!(skin.find("cursor").is_some_and(|(p, _)| p.is_file()));
    }
}
