//! A playing map: the scene, its skin sheet, the music and hitsounds, and the clock. It owns no window: the studio draws it.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use engine::atlas::Atlas;
use game::beatmap::Beatmap;
use game::scene::{FollowFrames, Frame, Scene};
use game::skin::{self, Rect, Sheet, Skin};
use preview::game_renderer::GameRenderer;

pub struct Sample {
    /// Shared by every play (a clone is a reference to the same samples, not a copy of them).
    buf: rodio::buffer::SamplesBuffer,
}

/// Positional stereo panner for hitsounds (osu!lazer `PositionalHitsoundsLevel` = 0.2). Converts mono or stereo sources to stereo.
struct PanSource<S> {
    inner: S,
    src_ch: u16,
    gains: [f32; 2],
    phase: u8,
    held: f32,
}

impl<S: rodio::Source<Item = f32>> PanSource<S> {
    fn new(inner: S, x: f32, gain: f32) -> Self {
        let src_ch = inner.channels().get();
        let pan = ((x / 512.0) * 2.0 - 1.0).clamp(-1.0, 1.0) * 0.2;
        let gains = [gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0)];
        PanSource { inner, src_ch, gains, phase: 0, held: 0.0 }
    }
}

impl<S: rodio::Source<Item = f32>> Iterator for PanSource<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.src_ch <= 1 {
            if self.phase == 0 {
                let s = self.inner.next()?;
                self.held = s;
                self.phase = 1;
                Some(s * self.gains[0])
            } else {
                self.phase = 0;
                Some(self.held * self.gains[1])
            }
        } else {
            let ch = self.phase as usize;
            let s = self.inner.next()?;
            self.phase = if self.phase + 1 >= self.src_ch as u8 { 0 } else { self.phase + 1 };
            Some(s * self.gains[ch.min(1)])
        }
    }
}

impl<S: rodio::Source<Item = f32>> rodio::Source for PanSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> rodio::ChannelCount {
        if self.src_ch <= 1 { std::num::NonZero::new(2).unwrap() } else { self.inner.channels() }
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}
/// Counts the samples the output has pulled from the music, which is its position in the song whatever the speed (the
/// player's own `get_pos` is output time and cannot be trusted across speed changes and seeks).
struct CountSrc<S> {
    inner: S,
    n: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl<S: rodio::Source<Item = f32>> Iterator for CountSrc<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        self.n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.next()
    }
}

impl<S: rodio::Source<Item = f32>> rodio::Source for CountSrc<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.inner.try_seek(pos)?;
        let per_sec = self.inner.sample_rate().get() as f64 * self.inner.channels().get() as f64;
        self.n.store((pos.as_secs_f64() * per_sec) as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}

/// How long the music eases in after a map starts, and out when another one replaces it, in seconds.
const FADE_IN: f32 = 0.45;
const FADE_OUT: f32 = 0.3;

/// The fixed offset osu!lazer adds to its clock on this platform (`FramedBeatmapClock.updatePlatformOffset`): on Windows its base
/// offset (15 ms, "audio timings with newer BASS versions don't match stable") and that of its WASAPI audio mode, the default since
/// May 2026 (-25 ms); nothing elsewhere. With it (and the automatic offset off), the music offset here means what lazer's Audio
/// offset means.
pub const LAZER_PLATFORM_OFFSET: f32 = if cfg!(windows) { 15.0 - 25.0 } else { 0.0 };

/// How loud the music and the hitsounds are, each against the volume (0 to 1), and whether the map's own hitsound volumes (from
/// its timing points and objects) are followed or every hitsound plays at full volume.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mix {
    pub music: f32,
    pub hits: f32,
    pub map_volumes: bool,
}

impl Default for Mix {
    fn default() -> Mix {
        Mix { music: 1.0, hits: 1.0, map_volumes: true }
    }
}

impl Mix {
    /// The level of a hitsound the map asks for at `v` (0 to 1).
    fn of(&self, v: f32) -> f32 {
        if self.map_volumes { v.clamp(0.05, 1.0) } else { 1.0 }
    }
}

struct Audio {
    /// The player's speed. A seek is requested in output time (the player multiplies it by the speed), the song position is not.
    speed: f32,
    /// Eases the sound in after a map starts, so there is no click.
    born: std::time::Instant,
    /// Eases it out when another map is on its way (see `Session::fade_out`).
    fade_out: Option<std::time::Instant>,
    gain: f32,
    /// Seek generation requested vs completed by the seeker thread; audio position is ignored while a seek is in flight
    /// plus a brief settle window once it completes.
    seek_req: u64,
    seek_done: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ignore_until: std::time::Instant,
    count: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Samples per second of the music (rate x channels).
    per_sec: f64,
    sink: rodio::MixerDeviceSink,
    player: std::sync::Arc<rodio::Player>,
    /// Seeks (and song-end reopens) run on a dedicated thread so neither `try_seek` nor file open/probe ever stalls a frame.
    seek_tx: std::sync::mpsc::Sender<(u64, Duration)>,
    samples: std::collections::HashMap<String, Sample>,
    volume: f32,
    mix: Mix,
    events: Vec<game::hitsound::HitEvent>,
    next_event: usize,
    loops: Vec<game::hitsound::LoopEvent>,
    /// The slider or spinner loop playing right now: its index and the players of its samples.
    active: Option<(usize, Vec<rodio::Player>)>,
}

fn decode(path: &std::path::Path) -> Option<Sample> {
    use rodio::Source;
    type Stamp = (PathBuf, Option<std::time::SystemTime>, u64);
    static CACHE: std::sync::Mutex<Vec<(Stamp, rodio::buffer::SamplesBuffer)>> = std::sync::Mutex::new(Vec::new());
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (path.to_path_buf(), meta.modified().ok(), meta.len());
    if let Some((_, buf)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == stamp) {
        return Some(Sample { buf: buf.clone() });
    }
    let file = std::fs::File::open(path).ok()?;
    let dec = rodio::Decoder::try_from(file).ok()?;
    let (channels, rate) = (dec.channels(), dec.sample_rate());
    let buf = rodio::buffer::SamplesBuffer::new(channels, rate, dec.collect::<Vec<f32>>());
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.retain(|((p, ..), _)| p != path);
    if c.len() >= 128 {
        c.remove(0);
    }
    c.push((stamp, buf.clone()));
    Some(Sample { buf })
}

impl Drop for Audio {
    /// Replacing a map goes through `Fading`, so the sound is already silent here; nothing may wait on the frame's thread.
    fn drop(&mut self) {
        self.stop_loops();
    }
}

impl Audio {
    /// Where the music is, in ms of the song.
    fn pos_ms(&self) -> f32 {
        (self.count.load(std::sync::atomic::Ordering::Relaxed) as f64 / self.per_sec * 1000.0) as f32
    }

    fn sample(&self, names: &[String]) -> Option<&Sample> {
        names.iter().find_map(|n| self.samples.get(n))
    }

    /// Play every hitsound due between the previous and the current map time.
    fn fire(&mut self, from: f32, to: f32) {
        while self.next_event < self.events.len() && self.events[self.next_event].time <= to {
            let e = self.events[self.next_event].clone();
            self.next_event += 1;
            if e.time <= from {
                continue;
            }
            for layer in game::hitsound::sample_names(&e) {
                if let Some(s) = self.sample(&layer) {
                    let gain = 0.8 * self.volume * self.mix.hits * self.gain * self.mix.of(e.volume);
                    self.sink.mixer().add(PanSource::new(s.buf.clone(), e.x, gain));
                }
            }
        }
    }

    fn stop_loops(&mut self) {
        if let Some((_, players)) = self.active.take() {
            for p in players {
                p.stop();
            }
        }
    }

    /// Keep the slider-slide / spinner-spin loop in step with the map time.
    fn update_loops(&mut self, t: f32, playing: bool) {
        use rodio::Source;
        let idx = (0..self.loops.len()).rev().find(|&i| self.loops[i].start <= t && t < self.loops[i].end);
        if idx != self.active.as_ref().map(|a| a.0) {
            self.stop_loops();
            if let Some(i) = idx {
                let l = self.loops[i].clone();
                let mut players = Vec::new();
                for name in &l.names {
                    let plain = name.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
                    let Some(s) = self.sample(&[name.clone(), plain]) else { continue };
                    let player = rodio::Player::connect_new(self.sink.mixer());
                    player.append(s.buf.clone().repeat_infinite());
                    players.push(player);
                }
                self.active = Some((i, players));
            }
        }
        if let Some((i, players)) = &self.active {
            let l = &self.loops[*i];
            let speed = match &l.spinner {
                // lazer: frequency 0.5 + progress * 2, at most 2.5
                Some(sp) => (0.5 + sp.progress_unclamped(t) * 2.0).min(2.5),
                None => 1.0,
            };
            for p in players {
                p.set_volume(0.8 * self.volume * self.mix.hits * self.gain * self.mix.of(l.volume));
                p.set_speed(speed);
                if playing {
                    p.play();
                } else {
                    p.pause();
                }
            }
        }
    }

    fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        self.player.set_volume(self.volume * self.mix.music * self.gain);
    }

    /// Ease in over FADE_IN after the start and out over FADE_OUT once a fade-out began (both ease in and out).
    fn update_gain(&mut self) {
        let smooth = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        let mut g = smooth(self.born.elapsed().as_secs_f32() / FADE_IN);
        if let Some(t) = self.fade_out {
            g *= 1.0 - smooth(t.elapsed().as_secs_f32() / FADE_OUT);
        }
        if (g - self.gain).abs() > 1e-4 {
            self.gain = g;
            self.player.set_volume(self.volume * self.mix.music * g);
        }
    }

    /// Put the music at `ms` right away; audio sync waits until the seeker thread completes this generation.
    fn seek_music(&mut self, ms: f32) {
        let ms = ms.max(0.0);
        self.seek_req = self.seek_req.wrapping_add(1);
        self.count.store((ms as f64 / 1000.0 * self.per_sec) as u64, std::sync::atomic::Ordering::Relaxed);
        self.ignore_until = std::time::Instant::now() + Duration::from_millis(80);
        let _ = self.seek_tx.send((self.seek_req, Duration::from_secs_f32(ms / 1000.0 / self.speed.max(0.05))));
    }
    fn seek_events(&mut self, t: f32) {
        self.next_event = self.events.partition_point(|e| e.time <= t);
        self.stop_loops();
    }
}

/// Decode every sample the map can use. With `map` (the map's own hitsounds turned on) the samples in the beatmap folder win over
/// the skin, as in the game; without it only the skins are used.
pub fn load_samples(map: Option<&Beatmap>, skins: &[&Skin], events: &[game::hitsound::HitEvent], loops: &[game::hitsound::LoopEvent]) -> std::collections::HashMap<String, Sample> {
    let mut in_map: std::collections::HashMap<String, PathBuf> = Default::default();
    for (name, p) in map.map(Beatmap::top_files).unwrap_or_default() {
        let n = std::path::Path::new(&name);
        let ext = n.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if matches!(ext.as_str(), "wav" | "ogg" | "mp3") {
            if let Some(stem) = n.file_stem() {
                in_map.insert(stem.to_string_lossy().to_lowercase(), p);
            }
        }
    }
    let mut out = std::collections::HashMap::new();
    for name in game::hitsound::all_names(events, loops) {
        let path = in_map.get(&name.to_lowercase()).cloned().or_else(|| skins.iter().find_map(|s| s.find_sound(&name)));
        if let Some(s) = path.and_then(|p| decode(&p)) {
            out.insert(name, s);
        }
    }
    out
}

/// The song, ready to play. An Ogg Vorbis song is read by `ogg::Ogg`, whose seeks land on the sample (rodio's are late in these).
/// Checks both the file extension and the `OggS` header, because osu!lazer stores audio under extensionless SHA-256 hashes.
fn music(path: &std::path::Path) -> Option<Box<dyn rodio::Source + Send>> {
    let is_ogg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ogg")) || {
        use std::io::Read;
        let mut hdr = [0u8; 4];
        std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut hdr)).is_ok() && &hdr == b"OggS"
    };
    if is_ogg {
        if let Some(o) = crate::ogg::Ogg::open(path) {
            return Some(Box::new(o));
        }
    }
    let file = std::fs::File::open(path).map_err(|e| eprintln!("audio: {}: {e}", path.display())).ok()?;
    let dec = rodio::Decoder::try_from(file).map_err(|e| eprintln!("audio: cannot decode {}: {e}", path.display())).ok()?;
    Some(Box::new(dec))
}

#[allow(clippy::too_many_arguments)]
fn open_audio(map: &Beatmap, samples: std::collections::HashMap<String, Sample>, events: Vec<game::hitsound::HitEvent>, loops: Vec<game::hitsound::LoopEvent>, start_ms: f32, volume: f32, mix: Mix) -> Option<Audio> {
    let path = map.audio_path();
    let sink = match rodio::DeviceSinkBuilder::open_default_sink() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("audio: no output device ({e})");
            return None;
        }
    };
    let dec = music(&path)?;
    let player = rodio::Player::connect_new(sink.mixer());
    // silent while it seeks, so any burst of the song's first samples is not heard; the gain then fades in
    player.set_volume(0.0);
    let count = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    use rodio::Source as _;
    let per_sec = dec.sample_rate().get() as f64 * dec.channels().get() as f64;
    player.append(CountSrc { inner: dec, n: count.clone() });
    if start_ms > 0.0 {
        if let Err(e) = player.try_seek(Duration::from_secs_f32(start_ms / 1000.0)) {
            eprintln!("audio: seek failed ({e:?})");
        }
    }
    let player = std::sync::Arc::new(player);
    let seek_done = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (seek_tx, seek_rx) = std::sync::mpsc::channel::<(u64, Duration)>();
    let (p, sd, spath, scount) = (player.clone(), seek_done.clone(), path.clone(), count.clone());
    // the seeker: executes the newest seek (and reopens the decoder ONLY if `p.empty()` here, avoiding any double-append race)
    std::thread::spawn(move || {
        while let Ok(mut req) = seek_rx.recv() {
            while let Ok(newer) = seek_rx.try_recv() {
                req = newer;
            }
            let (gen, to) = req;
            if p.empty() {
                if let Some(dec) = music(&spath) {
                    p.append(CountSrc { inner: dec, n: scount.clone() });
                }
            }
            let _ = p.try_seek(to);
            sd.store(gen, std::sync::atomic::Ordering::Release);
        }
    });
    let mut a = Audio { speed: 1.0, born: std::time::Instant::now(), fade_out: None, gain: 0.0, seek_req: 0, seek_done, ignore_until: std::time::Instant::now(), count, per_sec, sink, player, seek_tx, samples, volume, mix, events, next_event: 0, loops, active: None };
    a.set_volume(volume);
    a.seek_events(start_ms);
    // held until the session is shown (`Session::start`)
    a.player.pause();
    Some(a)
}

type SheetKey = (String, PathBuf, Option<std::time::SystemTime>, Option<std::time::SystemTime>, i32, i32, u64);
static SHEET_CACHE: std::sync::Mutex<Vec<(SheetKey, Sheet)>> = std::sync::Mutex::new(Vec::new());
static SKIN_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Call after the skin editor modifies files on disk so the cached rasterized sheet is rebuilt on the next reload.
pub fn invalidate_skin_cache() {
    SKIN_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    SHEET_CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Cached rasterized skin sheets (without follow points), keyed by skin/CS/scale so F2 map switches skip re-decoding ~100 PNGs.
fn base_sheet(skin: &Skin, map: &Beatmap, ss: f32) -> Sheet {
    if skin.overlay.is_some() {
        return skin::base_sheet(skin, map.cs, ss);
    }
    let time = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let key: SheetKey = (
        skin.name.clone(),
        skin.root.clone(),
        time(&skin.root),
        time(&skin.root.join("skin.ini")),
        (map.cs * 100.0).round() as i32,
        (ss * 1000.0).round() as i32,
        SKIN_EPOCH.load(std::sync::atomic::Ordering::Relaxed),
    );
    if let Some((_, sheet)) = SHEET_CACHE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key) {
        return sheet.clone();
    }
    let sheet = skin::base_sheet(skin, map.cs, ss);
    let mut c = SHEET_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= 4 {
        c.remove(0);
    }
    c.push((key, sheet.clone()));
    sheet
}

/// The skin sheet with the follow-point animation appended below it.
fn with_follow(base: &Sheet, skin: &Skin, follow: Option<&Atlas>) -> (Sheet, Option<FollowFrames>) {
    let mut sheet = base.clone();
    let mut ff = None;
    if let Some(atlas) = follow {
        let y0 = sheet.h;
        let w = sheet.w.max(atlas.width);
        let mut rgba = vec![0u8; (w * (y0 + atlas.height) * 4) as usize];
        for row in 0..sheet.h {
            let n = (sheet.w * 4) as usize;
            rgba[(row * w * 4) as usize..][..n].copy_from_slice(&sheet.rgba[(row * sheet.w * 4) as usize..][..n]);
        }
        for row in 0..atlas.height {
            let n = (atlas.width * 4) as usize;
            rgba[((y0 + row) * w * 4) as usize..][..n].copy_from_slice(&atlas.rgba[(row * atlas.width * 4) as usize..][..n]);
        }
        let rects = atlas.frames.iter().map(|f| f.origin.map(|(ox, oy)| Rect { x: ox, y: y0 + oy, w: f.w, h: f.h })).collect();
        ff = Some(FollowFrames { rects, fps: atlas.fps, ratio: 1.0, ini_set: true, additive: false });
        sheet.rgba = rgba;
        sheet.w = w;
        sheet.h += atlas.height;
    }
    if ff.is_none() && matches!(skin.style, skin::Style::Argon { .. }) {
        // no animation to preview: show Argon's own follow points
        if let Some(e) = sheet.get("ar_followpoint") {
            ff = Some(FollowFrames { rects: vec![Some(e.frames[0])], fps: 60.0, ratio: e.ratio, ini_set: false, additive: true });
        }
    }
    (sheet, ff)
}


pub struct SessionConfig {
    pub map: PathBuf,
    pub skin: PathBuf,
    /// A legacy skin whose sounds are used when the visual skin has none (Argon).
    pub sound_skin: Option<PathBuf>,
    pub follow: Option<Arc<Atlas>>,
    pub audio: bool,
    pub volume: f32,
    /// Moves the music against the map, in ms (positive = the music comes later). Hitsounds are not affected.
    pub offset_ms: f32,
    pub cursor_scale: f32,
    pub show_cursor: bool,
    pub hit_lighting: bool,
    pub snake_in: bool,
    pub snake_out: bool,
    /// Playback speed, 1.0 = as played.
    pub speed: f32,
    /// Optional preview overrides for Circle Size (0..10), Approach Rate (0..11), Hard Rock, and Hidden.
    pub override_cs: Option<f32>,
    pub override_ar: Option<f32>,
    pub hard_rock: bool,
    pub hidden: bool,
    /// Carry on from this map time (and play or pause state) instead of the start, as after a skin change.
    pub resume: Option<(f32, bool)>,
    /// Of the map's own beatmap skin: its colors (combo colors, SliderBorder, SliderTrackOverride), and the hitsounds in its folder.
    pub map_colors: bool,
    pub map_hitsounds: bool,
    /// Experimental: line the song up with the map from the music itself, with `offset_ms` as a nudge on top (see `sync`).
    pub auto_offset: bool,
    /// The map's star rating (no mods), when the library knows it; shown in the info line.
    pub stars: Option<f32>,
    /// What osu!lazer adds to its clock for this map (minus the set's online offset, plus the player's own offset of it in lazer), when
    /// the library knows the map; see `Session::offset_at`.
    pub map_offset_ms: f32,
    /// How loud the music and the hitsounds are against the volume, and whether the map's own hitsound volumes are followed.
    pub mix: Mix,
    /// Optional map background image (straight RGBA8, width, height) and dim level (0 = full brightness, 1 = pure black; lazer default 0.70).
    pub bg: Option<Arc<(Vec<u8>, u32, u32)>>,
    pub bg_dim: f32,
    pub bg_blur: f32,
    pub show_hud: bool,
    pub imperfect_play: bool,
    /// Optional live in-memory skin overlay (unsaved edits, skin.ini, creator, mix preview).
    pub overlay: Option<Arc<game::skin::SkinOverlay>>,
}
/// Everything about a session that needs no GPU or audio device, so it can be built on a worker thread.
pub struct Prepared {
    raw_map: Beatmap,
    map: Arc<Beatmap>,
    skin: Arc<Skin>,
    base: Sheet,
    ss: f32,
    samples: std::collections::HashMap<String, Sample>,
    events: Vec<game::hitsound::HitEvent>,
    loops: Vec<game::hitsound::LoopEvent>,
    cfg: SessionConfig,
    load_ms: f64,
}

impl Prepared {
    /// Where the loaded map's background image lives on disk, when the .osu names one.
    pub fn background_path(&self) -> Option<PathBuf> {
        self.raw_map.background_path()
    }
    /// Attach a decoded background image (straight RGBA8, width, height) before `Session::finish`.
    pub fn set_background(&mut self, bg: Arc<(Vec<u8>, u32, u32)>) {
        self.cfg.bg = Some(bg);
    }
}

impl Prepared {
    /// The .osu file this session was loaded from.
    pub fn map_path(&self) -> &std::path::Path {
        &self.cfg.map
    }
}

/// Load the map and skin, rasterize the sheet at the given pixels-per-view-unit and decode the hitsounds.
pub fn prepare(cfg: SessionConfig, ss: f32) -> Result<Prepared, String> {
    let t = std::time::Instant::now();
    let mut raw_map = Beatmap::parse_file(&cfg.map)?;
    if !cfg.map_colors {
        // the skin's own colors take their place
        raw_map.combo_colors.clear();
        raw_map.slider_border = None;
        raw_map.slider_track = None;
    }
    let mut mod_map = raw_map.clone();
    mod_map.override_difficulty(cfg.override_cs, cfg.override_ar, cfg.hard_rock);
    let map = Arc::new(mod_map);
    let base_sk = open_skin(&cfg.skin)?;
    let skin = match &cfg.overlay {
        Some(ov) => Arc::new(base_sk.with_overlay(Some(ov.clone()))),
        None => base_sk,
    };
    let base = base_sheet(&skin, &map, ss);
    let events = game::hitsound::events(&map);
    let loops = game::hitsound::loops(&map);
    let samples = if cfg.audio {
        let sound_skin = cfg.sound_skin.as_ref().and_then(|p| open_skin(p).ok());
        let mut sound_skins: Vec<&Skin> = Vec::new();
        if skin.style == skin::Style::Legacy {
            sound_skins.push(&skin);
        }
        if let Some(s) = sound_skin.as_deref() {
            sound_skins.push(s);
        }
        load_samples(cfg.map_hitsounds.then_some(&map), &sound_skins, &events, &loops)
    } else {
        Default::default()
    };
    Ok(Prepared { raw_map, map, skin, base, ss, samples, events, loops, cfg, load_ms: t.elapsed().as_secs_f64() * 1000.0 })
}

/// A skin opened for an earlier map, so the next map does not list its folder again. It is opened again when it changed: a file
/// added or removed (the folder's time), its skin.ini, or its .osk. (The pictures themselves are read for every map anyway.)
fn open_skin(path: &std::path::Path) -> Result<Arc<Skin>, String> {
    type Entry = (PathBuf, Option<std::time::SystemTime>, Option<std::time::SystemTime>, Arc<Skin>);
    static CACHE: std::sync::Mutex<Vec<Entry>> = std::sync::Mutex::new(Vec::new());
    let time = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let stamp = (time(path), time(&path.join("skin.ini")));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, _, s)) = cache.iter().find(|(p, a, b, _)| p == path && (*a, *b) == stamp) {
        return Ok(s.clone());
    }
    let skin = Arc::new(Skin::open(path)?);
    cache.retain(|(p, ..)| p != path);
    if cache.len() >= 4 {
        cache.remove(0);
    }
    cache.push((path.to_path_buf(), stamp.0, stamp.1, skin.clone()));
    Ok(skin)
}

/// A skin sheet made again for another size, ready to be swapped in (`Session::rescale_job`).
pub struct Rescaled {
    base: Sheet,
    sheet: Arc<Sheet>,
    follow: Option<FollowFrames>,
    tex: preview::game_renderer::SheetTexture,
    /// Updated skin when rebuilt with a live overlay (`Session::overlay_job`).
    skin: Option<Arc<Skin>>,
    /// The follow points it was made with.
    with: Option<Arc<Atlas>>,
    pub ss: f32,
}
pub struct Session {
    raw_map: Beatmap,
    /// The .osu file it plays.
    pub map_path: PathBuf,
    pub map: Arc<Beatmap>,
    pub skin: Arc<Skin>,
    scene: Scene,
    base: Sheet,
    renderer: GameRenderer,
    frame: Frame,
    audio: Option<Audio>,
    follow: Option<Arc<Atlas>>,
    /// The pixels-per-view-unit the skin sheet was rasterized for.
    pub built_ss: f32,
    pub clock_ms: f32,
    pub start_ms: f32,
    pub end_ms: f32,
    /// The map has played to its end; whoever owns the session decides what comes next (see `restart`).
    pub ended: bool,
    pub playing: bool,
    offset_ms: f32,
    /// Low-pass filtered drift between the audio buffer position and `clock_ms`: averages out the 10 ms WASAPI buffer staircase so
    /// high-refresh displays (e.g. 480 Hz) advance with steady per-frame steps instead of a 100 Hz velocity ripple.
    audio_err: f32,
    /// Most recent large (>500 ms) audio clock snap, drained by the frame logger for diagnostics.
    last_snap: Option<f32>,
    /// The automatic offset, when it is on: empty while the music is being read, then what was found (`None`: the music could not
    /// be read).
    auto: Option<Arc<std::sync::OnceLock<Option<crate::sync::Offsets>>>>,
    /// Cached formatted text for `auto_offset_text()` once `auto` resolves (zero per-frame allocations at 1000 Hz).
    auto_text: std::sync::OnceLock<String>,
    /// Cached osu.ppy.sh link and spinner presence (avoid scanning thousands of objects or formatting strings per frame).
    cached_link: Option<String>,
    cached_has_spinner: bool,
    speed: f32,
    stars: Option<f32>,
    /// osu!lazer's offset for the map (`SessionConfig::map_offset_ms`), shown in the Gameplay tab.
    pub map_offset_ms: f32,
    /// Decoded map background (retained so 1920x1080 offscreen screenshots render the exact background).
    bg: Option<Arc<(Vec<u8>, u32, u32)>>,
    pub info: String,
    pub sprites: usize,
    pub sliders: usize,
}

impl Session {
    /// Builds the session; it needs no particular thread (a worker can do it, all of it is `Send`). Its music waits for `start`.
    pub fn finish(p: Prepared, device: wgpu::Device, queue: wgpu::Queue, format: wgpu::TextureFormat, size: (u32, u32)) -> Session {
        let Prepared { raw_map, map, skin, base, ss, samples, events, loops, cfg, load_ms } = p;
        let (sheet, follow) = with_follow(&base, &skin, cfg.follow.as_deref());
        let sheet = Arc::new(sheet);
        let mut scene = Scene::new(map.clone(), skin.clone(), sheet.clone(), follow);
        scene.cursor_scale = cfg.cursor_scale;
        scene.show_cursor = cfg.show_cursor;
        scene.hit_lighting = cfg.hit_lighting;
        scene.snake_in = cfg.snake_in;
        scene.snake_out = cfg.snake_out;
        scene.hidden = cfg.hidden;
        scene.show_hud = cfg.show_hud;
        scene.set_imperfect(cfg.imperfect_play);
        let mut renderer = GameRenderer::new(device, queue, format, size, &sheet.rgba, (sheet.w, sheet.h), &scene.geoms, ss);
        renderer.bg_dim = cfg.bg_dim.clamp(0.0, 1.0);
        renderer.bg_blur = cfg.bg_blur.clamp(0.0, 1.0);
        if let Some(bg) = &cfg.bg {
            renderer.set_background(Some(bg.clone()));
        }
        let first = map.objects.first().map(|o| o.time).unwrap_or(0.0);
        let last = map.objects.last().map(|o| o.end_time).unwrap_or(first + 1000.0);
        let start_ms = (first - 2500.0).max(0.0);
        let end_ms = last + 2500.0;
        let n_samples = samples.len();
        let (n_events, n_loops) = (events.len(), loops.len());
        let clock0 = cfg.resume.map(|(c, _)| c.clamp(start_ms, end_ms)).unwrap_or(start_ms);
        let fixed = if cfg.auto_offset && cfg.audio { cfg.offset_ms + crate::sync::TYPICAL } else { LAZER_PLATFORM_OFFSET + cfg.map_offset_ms + cfg.offset_ms };
        let audio = if cfg.audio { open_audio(&map, samples, events, loops, (clock0 - fixed).max(0.0), cfg.volume, cfg.mix) } else { None };
        let mut audio = audio;
        if let Some(a) = &mut audio {
            a.player.set_speed(cfg.speed.clamp(0.05, 4.0));
            a.speed = cfg.speed.clamp(0.05, 4.0);
        }
        let _ = (load_ms, n_samples, n_events, n_loops);
        let info = format_info(&map, &skin, cfg.stars);
        // the automatic offset is worked out beside the session; until it is there, only the music offset applies
        let auto = (cfg.auto_offset && cfg.audio).then(|| {
            let cell = Arc::new(std::sync::OnceLock::new());
            let (out, timing) = (cell.clone(), raw_map.clone());
            std::thread::spawn(move || {
                let _ = out.set(crate::sync::estimate(&timing));
            });
            cell
        });
        let cached_link = if raw_map.online_id > 0 {
            Some(format!("https://osu.ppy.sh/b/{}", raw_map.online_id))
        } else {
            (raw_map.online_set_id > 0).then(|| format!("https://osu.ppy.sh/beatmapsets/{}", raw_map.online_set_id))
        };
        let cached_has_spinner = map.objects.iter().any(|o| matches!(o.kind, game::beatmap::Kind::Spinner));
        Session { map_path: cfg.map.clone(), raw_map, map, skin, scene, base, renderer, frame: Frame::default(), audio, follow: cfg.follow.clone(), built_ss: ss, clock_ms: clock0, start_ms, end_ms, ended: false, playing: cfg.resume.map(|(_, p)| p).unwrap_or(true), offset_ms: cfg.offset_ms, audio_err: 0.0, last_snap: None, auto, auto_text: std::sync::OnceLock::new(), cached_link, cached_has_spinner, speed: cfg.speed.clamp(0.05, 4.0), stars: cfg.stars, map_offset_ms: cfg.map_offset_ms, bg: cfg.bg, info, sprites: 0, sliders: 0 }
    }

    /// The session is on screen: its music starts (easing in) if it is playing.
    pub fn start(&mut self) {
        if let Some(a) = &mut self.audio {
            a.born = std::time::Instant::now();
            a.gain = 0.0;
            a.player.set_volume(0.0);
            if self.playing {
                a.player.play();
            }
        }
    }

    /// Another map is being loaded to replace this one: its music starts easing out now.
    pub fn fade_out(&mut self) {
        if let Some(a) = self.audio.as_mut().filter(|a| a.fade_out.is_none()) {
            a.fade_out = Some(std::time::Instant::now());
        }
    }

    /// The replacement did not come (loading failed): the music eases back in.
    pub fn cancel_fade(&mut self) {
        if let Some(a) = self.audio.as_mut().filter(|a| a.fade_out.is_some()) {
            a.fade_out = None;
            a.born = std::time::Instant::now();
        }
    }

    /// The music of a session that is being replaced, to ease out (keep calling `Fading::tick` until it says it is done); what is
    /// left of the session can then be dropped anywhere.
    pub fn take_fading(&mut self) -> Option<Fading> {
        self.fade_out();
        let mut a = self.audio.take()?;
        a.stop_loops();
        Some(Fading(a))
    }

    /// Whether this session was built with (or last given) these follow point frames.
    pub fn follows(&self, atlas: &Option<Arc<Atlas>>) -> bool {
        match (&self.follow, atlas) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// Whether both sessions play the same difficulty.
    pub fn map_path_eq(&self, other: &Session) -> bool {
        self.map.files.root() == other.map.files.root() && self.map.title == other.map.title && self.map.version == other.map.version
    }

    pub fn queue(&self) -> &wgpu::Queue {
        self.renderer.queue()
    }

    /// Show a new follow-point animation (or the skin's own when `None`).
    /// Fast path uploads ONLY the followpoint atlas rows directly into the existing GPU sheet (~1 ms vs ~110 ms).
    pub fn set_follow(&mut self, atlas: Option<Arc<Atlas>>) {
        self.follow = atlas;
        if let Some(a) = &self.follow {
            let y0 = self.base.h;
            if self.renderer.update_sheet_region(y0, &a.rgba, (a.width, a.height)) {
                let rects = a.frames.iter().map(|f| f.origin.map(|(ox, oy)| Rect { x: ox, y: y0 + oy, w: f.w, h: f.h })).collect();
                self.scene.follow = Some(FollowFrames { rects, fps: a.fps, ratio: 1.0, ini_set: true, additive: false });
                return;
            }
        }
        self.upload_sheet();
    }

    /// The skin sheet with the follow points, uploaded whole (after the skin part changed).
    fn upload_sheet(&mut self) {
        let (sheet, ff) = with_follow(&self.base, &self.skin, self.follow.as_deref());
        let sheet = Arc::new(sheet);
        self.renderer.set_sheet(&sheet.rgba, (sheet.w, sheet.h));
        self.scene.sheet = sheet;
        self.scene.follow = ff;
    }

    /// A job that rasterizes the skin sheet for a new pixels-per-view-unit, adds the follow points and uploads it; run it on a
    /// worker, then `apply_base` (which then only swaps the texture, so a resize does not hold up a frame).
    pub fn rescale_job(&self, ss: f32) -> impl FnOnce() -> Rescaled + Send + 'static {
        let (skin, map, with) = (self.skin.clone(), self.map.clone(), self.follow.clone());
        let (device, queue) = (self.renderer.device().clone(), self.renderer.queue().clone());
        move || {
            let base = base_sheet(&skin, &map, ss);
            let (sheet, follow) = with_follow(&base, &skin, with.as_deref());
            let tex = preview::game_renderer::sheet_texture(&device, &queue, &sheet.rgba, (sheet.w, sheet.h));
            Rescaled { base, sheet: Arc::new(sheet), follow, tex, skin: None, with, ss }
        }
    }
    /// The loaded skin folder (for checking whether live skin-editor overlay targets the same folder).
    pub fn skin_root(&self) -> &std::path::Path {
        &self.skin.root
    }

    /// Rebuild the skin sheet on a worker thread with an in-memory `SkinOverlay` (zero disk writes, zero audio reset).
    pub fn overlay_job(&self, overlay: Option<Arc<game::skin::SkinOverlay>>) -> impl FnOnce() -> Rescaled + Send + 'static {
        let skin = Arc::new(self.skin.with_overlay(overlay));
        let (map, with, ss) = (self.map.clone(), self.follow.clone(), self.built_ss);
        let (device, queue) = (self.renderer.device().clone(), self.renderer.queue().clone());
        move || {
            let base = base_sheet(&skin, &map, ss);
            let (sheet, follow) = with_follow(&base, &skin, with.as_deref());
            let tex = preview::game_renderer::sheet_texture(&device, &queue, &sheet.rgba, (sheet.w, sheet.h));
            Rescaled { base, sheet: Arc::new(sheet), follow, tex, skin: Some(skin), with, ss }
        }
    }

    /// The map's page on osu.ppy.sh, when it was uploaded (cached at session creation).
    pub fn map_link(&self) -> Option<String> {
        self.cached_link.clone()
    }
    pub fn apply_base(&mut self, r: Rescaled) {
        let old_base = std::mem::replace(&mut self.base, r.base);
        let old_sheet = self.scene.sheet.clone();
        self.built_ss = r.ss;
        if let Some(sk) = r.skin {
            self.skin = sk.clone();
            self.scene.refresh_skin(sk, r.sheet.clone());
        }
        let same = match (&self.follow, &r.with) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if same {
            self.renderer.use_sheet(r.tex);
            self.scene.sheet = r.sheet;
            self.scene.follow = r.follow;
        } else {
            // the follow points changed while it was made: the whole sheet again (the fast path of `set_follow` only writes the
            // follow-point rows, so after a resize to a smaller sheet it would put them over the old skin pictures)
            self.upload_sheet();
        }
        // the old sheets are let go on another thread: freeing their tens of MB took about 3 ms
        std::thread::spawn(move || drop((old_base, old_sheet)));
    }
    pub fn resize(&mut self, size: (u32, u32)) {
        self.renderer.resize(size);
    }

    /// Where the 640x480 view goes in the target, in pixels. Everything scales with it.
    pub fn set_viewport(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.renderer.set_viewport(x, y, w, h);
        self.scene.view_bounds = self.renderer.view_bounds();
    }

    /// Pixels per view unit right now.
    pub fn scale(&self) -> f32 {
        self.renderer.scale
    }
    /// The offset of the music at map time `t`. With the automatic offset on, it lines the song up with the map by itself (the hitsounds
    /// on its beats, `sync::Offsets::at`), and the music offset only nudges that: lazer's offsets are for
    /// playing (input and display latency), and here the hitsounds and the song come out of the same speakers. With it off, as
    /// osu!lazer puts its clock together (`FramedBeatmapClock`): its fixed offset for the platform (`LAZER_PLATFORM_OFFSET`), the
    /// map's (minus the online offset, plus the player's own of it in lazer), and the music offset as lazer's Audio offset.
    fn offset_at(&self, t: f32) -> f32 {
        match &self.auto {
            // (while the song is still being listened to, or when it cannot be told, the usual)
            Some(a) => self.offset_ms + a.get().and_then(|o| o.as_ref()).map_or(crate::sync::TYPICAL, |o| o.at(t)),
            None => LAZER_PLATFORM_OFFSET + self.map_offset_ms + self.offset_ms,
        }
    }

    /// What the automatic offset found, for the interface (`None` when it is off). Cached once resolved.
    pub fn auto_offset_text(&self) -> Option<String> {
        let a = self.auto.as_ref()?;
        if let Some(s) = self.auto_text.get() {
            return Some(s.clone());
        }
        match a.get() {
            None => Some("Listening to the song...".into()),
            Some(None) => Some(self.auto_text.get_or_init(crate::sync::untold).clone()),
            Some(Some(o)) => Some(self.auto_text.get_or_init(|| o.describe()).clone()),
        }
    }

    fn seek_audio(&mut self) {
        self.audio_err = 0.0;
        let off = self.offset_at(self.clock_ms);
        if let Some(a) = &mut self.audio {
            a.seek_music(self.clock_ms - off);
            a.seek_events(self.clock_ms);
        }
    }

    pub fn seek_to(&mut self, ms: f32) {
        self.clock_ms = ms.clamp(self.start_ms, self.end_ms);
        self.ended = false;
        self.seek_audio();
        if self.playing {
            if let Some(a) = &self.audio {
                a.player.play();
            }
        }
    }

    /// Play the same map again from the start.
    pub fn restart(&mut self) {
        self.seek_to(self.start_ms);
        self.set_playing(true);
    }

    pub fn seek_by(&mut self, ms: f32) {
        self.seek_to(self.clock_ms + ms);
    }

    /// Current playback speed multiplier.
    pub fn speed(&self) -> f32 {
        self.speed
    }

    /// Pause (if playing) and step by `ms` (for high-precision inspection with `,` and `.`).
    pub fn step_by(&mut self, ms: f32) {
        if self.playing {
            self.set_playing(false);
        }
        self.clock_ms = (self.clock_ms + ms).clamp(self.start_ms, self.end_ms);
        self.ended = false;
        self.seek_audio();
    }

    /// Smoothly advance or rewind `clock_ms` at full refresh rate without seeking the audio device every frame.
    /// Call `sync_audio()` once the hold ends.
    pub fn step_silent(&mut self, ms: f32) {
        if self.playing {
            self.set_playing(false);
        }
        self.clock_ms = (self.clock_ms + ms).clamp(self.start_ms, self.end_ms);
        self.ended = false;
    }

    /// Re-sync audio playback position to `self.clock_ms` after silent scrubbing.
    pub fn sync_audio(&mut self) {
        self.seek_audio();
    }
    /// Whether this map has at least one spinner (cached at session creation).
    pub fn has_spinner(&self) -> bool {
        self.cached_has_spinner
    }
    /// Jump just before the next spinner (wrapping to the first spinner if past the last).
    pub fn next_spinner(&mut self) -> bool {
        let mut spinners = self.map.objects.iter().filter(|o| matches!(o.kind, game::beatmap::Kind::Spinner));
        let first = spinners.clone().next();
        let target = spinners.find(|o| o.time > self.clock_ms + 50.0).or(first);
        let Some(o) = target else { return false };
        let preempt = engine::lazer::time_preempt(self.map.ar);
        self.seek_to((o.time - preempt).max(self.start_ms));
        true
    }

    pub fn set_bg_dim(&mut self, dim: f32) {
        self.renderer.bg_dim = dim.clamp(0.0, 1.0);
    }
    pub fn set_bg_blur(&mut self, blur: f32) {
        self.renderer.set_bg_blur(blur);
    }

    pub fn set_hud(&mut self, show: bool, imperfect: bool) {
        self.scene.show_hud = show;
        self.scene.set_imperfect(imperfect);
    }

    /// Render the exact current frame (`self.clock_ms`) offscreen at 4K (3840x2160) with no UI chrome,
    /// including map background, blur/dim, HUD, judgements, and cursor. Returns straight RGBA8 bytes.
    pub fn screenshot_4k(&mut self) -> Result<(Vec<u8>, u32, u32), String> {
        const W: u32 = 3840;
        const H: u32 = 2160;
        const SS: f32 = 2160.0 / 480.0; // 4.5
        let device = self.renderer.device().clone();
        let queue = self.renderer.queue().clone();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let base_hi = base_sheet(&self.skin, &self.map, SS);
        let (sheet_hi, follow_hi) = with_follow(&base_hi, &self.skin, self.follow.as_deref());
        let sheet_hi = Arc::new(sheet_hi);
        let mut off = GameRenderer::new(device.clone(), queue.clone(), format, (W, H), &sheet_hi.rgba, (sheet_hi.w, sheet_hi.h), &self.scene.geoms, SS);
        off.bg_dim = self.renderer.bg_dim;
        off.bg_blur = self.renderer.bg_blur;
        if let Some(bg) = &self.bg {
            off.set_background(Some(bg.clone()));
        }
        off.set_viewport(0.0, 0.0, W as f32, H as f32);

        let old_sheet = std::mem::replace(&mut self.scene.sheet, sheet_hi.clone());
        let old_follow = std::mem::replace(&mut self.scene.follow, follow_hi);
        let old_bounds = std::mem::replace(&mut self.scene.view_bounds, off.view_bounds());
        let mut frame = Frame::default();
        self.scene.build(self.clock_ms, &mut frame);
        self.scene.sheet = old_sheet;
        self.scene.follow = old_follow;
        self.scene.view_bounds = old_bounds;
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screenshot-4k"),
            size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        off.render(&view, &frame, &self.scene.geoms, [0.0, 0.0, 0.0, 1.0]);

        let bpr = W * 4;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot-readback"),
            size: (bpr * H) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: Some(H) },
            },
            wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        );
        queue.submit(Some(enc.finish()));
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| { let _ = tx.send(r); });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| format!("{e:?}"))?;
        let mut rgba = slice.get_mapped_range().map_err(|e| format!("{e:?}"))?.to_vec();
        buf.unmap();
        for c in rgba.chunks_exact_mut(4) {
            c[3] = 255;
        }
        Ok((rgba, W, H))
    }
    pub fn set_playing(&mut self, p: bool) {
        self.playing = p;
        if let Some(a) = &mut self.audio {
            if p {
                a.player.play();
            } else {
                a.player.pause();
                a.stop_loops();
            }
        }
    }

    pub fn toggle_play(&mut self) {
        self.set_playing(!self.playing);
    }

    pub fn volume(&self) -> f32 {
        self.audio.as_ref().map(|a| a.volume).unwrap_or(0.0)
    }

    pub fn set_volume(&mut self, v: f32) {
        if let Some(a) = &mut self.audio {
            a.set_volume(v);
        }
    }

    /// Change how loud the music and the hitsounds are against each other, and whether the map's own hitsound volumes count.
    pub fn set_mix(&mut self, mix: Mix) {
        if let Some(a) = &mut self.audio {
            a.mix = mix;
            let v = a.volume;
            a.set_volume(v);
        }
    }

    pub fn set_offset(&mut self, ms: f32) {
        if (ms - self.offset_ms).abs() > f32::EPSILON {
            self.offset_ms = ms;
            self.seek_audio();
        }
    }

    /// Play slower or faster; the music follows (and changes pitch with it, as it does with half or double time).
    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed.clamp(0.05, 4.0);
        if let Some(a) = &mut self.audio {
            a.player.set_speed(self.speed);
            a.speed = self.speed;
        }
        self.seek_audio();
    }

    pub fn set_snaking(&mut self, snake_in: bool, snake_out: bool) {
        self.scene.snake_in = snake_in;
        self.scene.snake_out = snake_out;
    }

    pub fn set_hidden(&mut self, on: bool) {
        self.scene.hidden = on;
    }

    /// Update CS/AR/HR live in-memory without re-reading disk or restarting audio.
    pub fn set_difficulty(&mut self, cs: Option<f32>, ar: Option<f32>, hard_rock: bool) {
        let old_cs = self.map.cs;
        let mut mod_map = self.raw_map.clone();
        mod_map.override_difficulty(cs, ar, hard_rock);
        let new_cs = mod_map.cs;
        self.map = Arc::new(mod_map);
        if matches!(self.skin.style, game::skin::Style::Argon { .. }) && (new_cs - old_cs).abs() > 1e-4 {
            self.base = base_sheet(&self.skin, &self.map, self.built_ss);
            self.upload_sheet();
        }
        let mut scene = Scene::new(self.map.clone(), self.skin.clone(), self.scene.sheet.clone(), self.scene.follow.take());
        scene.cursor_scale = self.scene.cursor_scale;
        scene.show_cursor = self.scene.show_cursor;
        scene.show_hud = self.scene.show_hud;
        scene.view_bounds = self.scene.view_bounds;
        scene.set_imperfect(self.scene.imperfect);
        scene.hit_lighting = self.scene.hit_lighting;
        scene.snake_in = self.scene.snake_in;
        scene.snake_out = self.scene.snake_out;
        scene.hidden = self.scene.hidden;
        self.renderer.set_geoms(&scene.geoms);
        self.scene = scene;
        self.info = format_info(&self.map, &self.skin, self.stars);
    }

    pub fn set_hit_lighting(&mut self, on: bool) {
        self.scene.hit_lighting = on;
    }

    pub fn set_cursor_scale(&mut self, s: f32) {
        self.scene.cursor_scale = s;
    }

    pub fn set_cursor_visible(&mut self, on: bool) {
        self.scene.show_cursor = on;
    }

    /// Advance the clock by `dt` ms, following the music, and play the hitsounds that came due.
    pub fn advance(&mut self, dt: f32) {
        if !self.playing || self.ended {
            return;
        }
        if let Some(a) = &mut self.audio {
            a.update_gain();
        }
        let prev = self.clock_ms;
        let step = dt.min(50.0);
        self.clock_ms += step * self.speed;
        // the audio device is the master clock while there is music left to play; once it has ended the clock runs on its own
        if let Some(a) = self.audio.as_ref().filter(|a| !a.player.empty()) {
            let seek_pending = a.seek_done.load(std::sync::atomic::Ordering::Acquire) != a.seek_req;
            if seek_pending || std::time::Instant::now() < a.ignore_until {
                self.audio_err = 0.0;
            } else {
                let ap = a.pos_ms() + self.offset_at(self.clock_ms);
                let err = ap - self.clock_ms;
                if err.abs() > 500.0 {
                    self.clock_ms = ap;
                    self.audio_err = 0.0;
                    self.last_snap = Some(err);
                } else if err.abs() > 120.0 {
                    // Smoothly slew medium drifts (e.g. MP3 seek inaccuracy or brief device hiccup) instead of jarring visual snaps.
                    self.clock_ms += err * (step / 120.0).min(0.25);
                    self.audio_err = 0.0;
                } else {
                    // Filter the 10 ms audio buffer staircase with a 300 ms time constant, then pull gently (framerate-independent) so
                    // offset changes ease in smoothly while steady-state frame steps stay flat to < 0.002 ms at 480 Hz.
                    let alpha = (step / 300.0).min(1.0);
                    self.audio_err += (err - self.audio_err) * alpha;
                    self.clock_ms += self.audio_err * (step / 250.0).min(0.2);
                }
            }
        }
        if self.clock_ms >= self.end_ms {
            self.clock_ms = self.end_ms;
            self.ended = true;
        } else if let Some(a) = &mut self.audio {
            a.update_loops(self.clock_ms, true);
            // a hitsound belongs to the moment it is hit, so a jump must not replay old ones
            if self.clock_ms - prev < 100.0 {
                a.fire(prev, self.clock_ms);
            } else {
                a.seek_events(self.clock_ms);
            }
        }
    }

    /// Drain any >500 ms audio clock snap that occurred during `advance()` (for stutter diagnostics).
    pub fn take_last_snap(&mut self) -> Option<f32> {
        self.last_snap.take()
    }

    pub fn render(&mut self, view: &wgpu::TextureView) {
        self.scene.build(self.clock_ms, &mut self.frame);
        self.sprites = self.frame.sprites.len();
        self.sliders = self.frame.sliders.len();
        self.renderer.render(view, &self.frame, &self.scene.geoms, [0.0, 0.0, 0.0, 1.0]);
    }

    /// Bind (or clear) a pre-rendered UI layer texture to composite in the same render pass as gameplay.
    pub fn set_ui_overlay(&mut self, view: Option<&wgpu::TextureView>, id: u64) {
        self.renderer.set_ui_overlay(view, id);
    }

    /// Encode gameplay rendering (plus optional UI overlay) into an existing `CommandEncoder` in one render pass.
    pub fn render_into(&mut self, enc: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        self.scene.build(self.clock_ms, &mut self.frame);
        self.sprites = self.frame.sprites.len();
        self.sliders = self.frame.sliders.len();
        self.renderer.render_into(enc, view, &self.frame, &self.scene.geoms, [0.0, 0.0, 0.0, 1.0]);
    }
}

/// The music of a replaced session while it eases out.
pub struct Fading(Audio);

impl Fading {
    /// Turns it down a little more; false once it is silent (then drop it).
    pub fn tick(&mut self) -> bool {
        self.0.update_gain();
        self.0.fade_out.is_some_and(|t| t.elapsed().as_secs_f32() < FADE_OUT)
    }
}

fn format_info(map: &Beatmap, skin: &Skin, stars: Option<f32>) -> String {
    let cs = format!("{:.1}", map.cs);
    let cs = cs.trim_end_matches(".0");
    let ar = format!("{:.1}", map.ar);
    let ar = ar.trim_end_matches(".0");
    let stars = stars.filter(|s| *s > 0.0).map(|s| format!("{s:.2}★ · ")).unwrap_or_default();
    format!("{} [{}]\n{stars}CS {} · AR {} · {}", map.title, map.version, cs, ar, skin.name)
}
