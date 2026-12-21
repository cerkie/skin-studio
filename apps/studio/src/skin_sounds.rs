//! Hitsound manager & pro audio editor (`Sounds` page of the skin editor):
//! - Lists every WAV/OGG/MP3 in the open skin (gameplay hitsounds first), showing duration, peak dB, and leading silence.
//! - Stereo L/R waveform viewport with dB grid, millisecond ruler, hover crosshair, notch-accurate wheel zoom (up to 64x),
//!   mini-overview scrollbar, draggable selection edge handles, peak meter, and idempotent Trim start / Trim tail.
//! - Clean 3-tab processing dock (Dynamics & Trim | EQ & Pitch | Layer & Mix) with non-destructive live Preview before Apply,
//!   40-step Undo/Redo, and atomic 16-bit PCM WAV save with backup.
use std::path::{Path, PathBuf};

use egui::{Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use preview_window::sfx::{default_eq_bands, eq_response_db, EqBand, EqKind, Sfx, SoundData};

use crate::skin_editor::{self, SkinEditor};
use crate::studio::Host;
use crate::theme::pal::*;
use crate::theme::{self as th, Kind};
/// Leading silence above this threshold (ms) is flagged as an audible hit-timing delay.
pub const DELAY_WARN_MS: f32 = 3.0;
/// Default processing dock height: fits all sliders and buttons without needing to scroll.
const DEFAULT_DOCK_HEIGHT: f32 = 328.0;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum FxTab {
    #[default]
    Dynamics,
    EqPitch,
    Layer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragMode {
    NewSelection(u32), // unused tag; anchor stored in `drag_anchor`
    LeftEdge,
    RightEdge,
    MoveSelection,
}

#[derive(Clone)]
pub struct SoundEntry {
    pub name: String,
    pub path: PathBuf,
    pub duration_ms: f32,
    pub silence_ms: f32,
    pub peak: f32,
}

pub struct SoundsState {
    pub dir: Option<PathBuf>,
    pub filter: String,
    pub list: Vec<SoundEntry>,
    pub selected: Option<PathBuf>,
    pub data: Option<SoundData>,
    pub dirty: bool,
    undo_truncated: bool,
    undo: Vec<SoundData>,
    redo: Vec<SoundData>,
    /// Unsaved edits of sounds left for another so switching sounds never drops work.
    pub stash: std::collections::HashMap<PathBuf, (SoundData, Vec<SoundData>, Vec<SoundData>, bool)>,
    view_start: f32,
    view_end: f32,
    /// Selection range in normalized `[0, 1]` time coordinates (`a < b`).
    sel: Option<(f32, f32)>,
    drag_mode: Option<DragMode>,
    drag_anchor: f32,
    drag_init_sel: (f32, f32),
    /// Active tab in the bottom processing dock, and resizable dock height (drag the splitter below the waveform).
    fx_tab: FxTab,
    dock_height: f32,
    fx_norm_db: f32,
    fx_gain_db: f32,
    fx_punch: f32,
    fx_decay: f32,
    fx_clip_db: f32,
    fx_fade_in_ms: f32,
    fx_fade_out_ms: f32,
    // Parametric EQ (Elgato-style 6-band interactive curve) & Pitch tab
    fx_eq: [EqBand; 6],
    fx_eq_sel: usize,
    fx_semitones: f32,
    fx_keep_length: bool,
    layer_idx: usize,
    layer_mix: f32,
    layer_delay_ms: f32,
    layer_semitones: f32,
    wave_cache: WaveCache,
    eq_curve_cache: Option<([EqBand; 6], u32, Vec<f32>)>,
    scan_rx: Option<std::sync::mpsc::Receiver<(PathBuf, Vec<SoundEntry>)>>,
    batch_rx: Option<std::sync::mpsc::Receiver<(PathBuf, usize)>>,
    sfx: Sfx,
}

/// Per-sound cached waveform statistics and zoomed-out envelope so 480-1000 Hz frames never re-scan 100k+ audio samples.
#[derive(Default)]
struct WaveCache {
    stats_sig: (usize, usize, u32, u16, u64),
    onset: usize,
    sil_ms: f32,
    peak: f32,
    rms_db: f32,
    env_key: ((usize, usize, u32, u16, u64), u32, u32, usize, usize),
    /// Per-lane cached `(lo, hi, rms)` arrays of length `cols`.
    lanes: Vec<(Vec<f32>, Vec<f32>, Vec<f32>)>,
}

fn sound_sig(d: &SoundData, undo_len: usize, dirty: bool) -> (usize, usize, u32, u16, u64) {
    let n = d.samples.len();
    let head = d.samples.first().map_or(0, |v| v.to_bits() as u64);
    let mid = d.samples.get(n / 2).map_or(0, |v| v.to_bits() as u64);
    let tail = d.samples.last().map_or(0, |v| v.to_bits() as u64);
    let mix = head ^ mid.rotate_left(21) ^ tail.rotate_left(42) ^ ((undo_len as u64) << 1) ^ (dirty as u64);
    (d.samples.as_ptr() as usize, n, d.rate, d.channels, mix)
}
impl Default for SoundsState {
    fn default() -> Self {
        SoundsState {
            dir: None,
            filter: String::new(),
            list: Vec::new(),
            selected: None,
            data: None,
            dirty: false,
            undo: Vec::new(),
            redo: Vec::new(),
            view_start: 0.0,
            view_end: 1.0,
            sel: None,
            drag_mode: None,
            drag_anchor: 0.0,
            drag_init_sel: (0.0, 0.0),
            fx_tab: FxTab::Dynamics,
            dock_height: DEFAULT_DOCK_HEIGHT,
            fx_norm_db: -1.0,
            fx_gain_db: 0.0,
            fx_punch: 0.0,
            fx_decay: 0.0,
            fx_clip_db: 0.0,
            fx_fade_in_ms: 5.0,
            fx_fade_out_ms: 15.0,
            fx_eq: default_eq_bands(),
            fx_eq_sel: 3,
            fx_semitones: 0.0,
            fx_keep_length: false,
            layer_idx: 0,
            layer_mix: 0.5,
            layer_delay_ms: 0.0,
            layer_semitones: 0.0,
            wave_cache: WaveCache::default(),
            eq_curve_cache: None,
            undo_truncated: false,
            stash: Default::default(),
            scan_rx: None,
            batch_rx: None,
            sfx: Sfx::default(),
        }
    }
}

impl SoundsState {
    pub fn ensure_loaded(&mut self, dir: &Path, ctx: &egui::Context) {
        if let Some(rx) = &self.scan_rx {
            if let Ok((done_dir, entries)) = rx.try_recv() {
                self.scan_rx = None;
                if self.dir.as_deref() == Some(done_dir.as_path()) {
                    self.list = entries;
                    if self.layer_idx >= self.list.len() {
                        self.layer_idx = 0;
                    }
                    if let Some(sel) = &self.selected {
                        if !self.list.iter().any(|e| &e.path == sel) {
                            self.selected = None;
                            self.data = None;
                            self.dirty = false;
                            self.undo.clear();
                            self.redo.clear();
                            self.sel = None;
                        }
                    }
                }
            }
        }
        if self.dir.as_deref() == Some(dir) {
            return;
        }
        self.refresh_async(dir, ctx);
    }

    fn refresh_async(&mut self, dir: &Path, ctx: &egui::Context) {
        self.dir = Some(dir.to_path_buf());
        let d = dir.to_path_buf();
        let c = ctx.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.scan_rx = Some(rx);
        std::thread::spawn(move || {
            let entries = scan_sounds(&d);
            let _ = tx.send((d, entries));
            c.request_repaint();
        });
    }

    pub fn has_unsaved(&self) -> bool {
        self.dirty || !self.stash.is_empty()
    }

    pub fn unsaved_count(&self) -> usize {
        (self.dirty as usize) + self.stash.len()
    }

    pub fn select(&mut self, path: &Path, play: bool, volume: f32) -> Result<(), String> {
        if self.selected.as_deref() == Some(path) && self.data.is_some() {
            if play && volume > 0.0 {
                self.play_current(volume, false);
            }
            return Ok(());
        }
        // Stash current unsaved sound edits before switching so work is never silently discarded.
        if let Some(prev) = self.selected.clone() {
            if self.dirty {
                if let Some(d) = self.data.clone() {
                    self.stash.insert(prev, (d, std::mem::take(&mut self.undo), std::mem::take(&mut self.redo), self.undo_truncated));
                }
            } else {
                self.stash.remove(&prev);
            }
        }
        let (data, undo, redo, dirty, trunc) = if let Some((d, u, r, tr)) = self.stash.remove(path) {
            (d, u, r, true, tr)
        } else {
            (SoundData::decode(path)?, Vec::new(), Vec::new(), false, false)
        };
        self.selected = Some(path.to_path_buf());
        if play && volume > 0.0 {
            self.sfx.play_pcm(data.rate, data.channels, data.samples.clone(), volume);
        }
        self.data = Some(data);
        self.dirty = dirty;
        self.undo_truncated = trunc;
        self.undo = undo;
        self.redo = redo;
        self.view_start = 0.0;
        self.view_end = 1.0;
        self.sel = None;
        self.drag_mode = None;
        Ok(())
    }

    /// Reload the currently selected sound from disk (dropping its unsaved edits).
    pub fn reload_selected(&mut self) -> Result<(), String> {
        let Some(p) = self.selected.clone() else { return Ok(()) };
        self.stash.remove(&p);
        let data = SoundData::decode(&p)?;
        self.data = Some(data);
        self.dirty = false;
        self.undo_truncated = false;
        self.undo.clear();
        self.redo.clear();
        self.sel = None;
        Ok(())
    }

    /// Save the currently selected sound to 16-bit PCM WAV (backing up the original first).
    pub fn save_current(&mut self, dir: &Path, ctx: &egui::Context) -> Result<Option<String>, String> {
        let (Some(p), Some(d)) = (self.selected.clone(), self.data.clone()) else {
            return Ok(None);
        };
        let out_p = p.with_extension("wav");
        let _ = skin_editor::back_up_once(&p);
        d.save_wav(&out_p)?;
        if out_p != p {
            let _ = std::fs::remove_file(&p);
        }
        self.stash.remove(&p);
        self.stash.remove(&out_p);
        self.selected = Some(out_p.clone());
        self.dirty = false;
        self.undo_truncated = false;
        self.undo.clear();
        self.redo.clear();
        self.refresh_async(dir, ctx);
        Ok(Some(out_p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()))
    }

    /// Save all unsaved sounds (current + stashed) as 16-bit PCM WAV. Removes each stashed entry only after it writes cleanly.
    pub fn save_all(&mut self, dir: &Path, ctx: &egui::Context) -> Result<usize, String> {
        let mut saved = 0usize;
        if self.dirty {
            if self.save_current(dir, ctx)?.is_some() {
                saved += 1;
            }
        }
        let keys: Vec<PathBuf> = self.stash.keys().cloned().collect();
        for p in keys {
            let Some((d, _, _, _)) = self.stash.get(&p) else { continue };
            let out_p = p.with_extension("wav");
            let _ = skin_editor::back_up_once(&p);
            if let Err(e) = d.save_wav(&out_p) {
                if saved > 0 {
                    self.refresh_async(dir, ctx);
                }
                return Err(e);
            }
            if out_p != p {
                let _ = std::fs::remove_file(&p);
            }
            self.stash.remove(&p);
            saved += 1;
        }
        if saved > 0 {
            self.refresh_async(dir, ctx);
        }
        Ok(saved)
    }

    fn push_undo(&mut self) {
        if let Some(d) = &self.data {
            self.undo.push(d.clone());
            if self.undo.len() > 40 {
                self.undo.remove(0);
                self.undo_truncated = true;
            }
            self.redo.clear();
        }
    }

    pub fn do_undo(&mut self) -> bool {
        if let Some(prev) = self.undo.pop() {
            if let Some(cur) = self.data.replace(prev) {
                self.redo.push(cur);
            }
            self.dirty = self.undo_truncated || !self.undo.is_empty();
            self.sel = None;
            true
        } else {
            false
        }
    }

    pub fn do_redo(&mut self) -> bool {
        if let Some(next) = self.redo.pop() {
            if let Some(cur) = self.data.replace(next) {
                self.undo.push(cur);
            }
            self.dirty = true;
            self.sel = None;
            true
        } else {
            false
        }
    }

    fn play_data(&mut self, d: &SoundData, volume: f32, use_selection: bool) {
        if volume <= 0.0 {
            return;
        }
        let frames = d.frame_count();
        let samples = if use_selection {
            if let Some((a, b)) = self.sel {
                let fa = (a * frames as f32).round() as usize;
                let fb = (b * frames as f32).round() as usize;
                d.slice_samples(fa, fb)
            } else {
                d.samples.clone()
            }
        } else {
            d.samples.clone()
        };
        self.sfx.play_pcm(d.rate, d.channels, samples, volume);
    }

    pub fn play_current(&mut self, volume: f32, use_selection: bool) {
        if let Some(d) = self.data.clone() {
            self.play_data(&d, volume, use_selection);
        }
    }
    fn zoom_at(&mut self, factor: f32, anchor_t: f32) {
        let span = (self.view_end - self.view_start).clamp(1.0 / 64.0, 1.0);
        let new_span = (span / factor).clamp(1.0 / 64.0, 1.0);
        let rel = ((anchor_t - self.view_start) / span).clamp(0.0, 1.0);
        let mut s = anchor_t - rel * new_span;
        let mut e = s + new_span;
        if s < 0.0 {
            e -= s;
            s = 0.0;
        }
        if e > 1.0 {
            s -= e - 1.0;
            e = 1.0;
        }
        self.view_start = s.clamp(0.0, 1.0);
        self.view_end = e.clamp(self.view_start + 1.0 / 128.0, 1.0);
    }

    fn pan_by(&mut self, delta_t: f32) {
        let span = self.view_end - self.view_start;
        let s = (self.view_start + delta_t).clamp(0.0, (1.0 - span).max(0.0));
        self.view_start = s;
        self.view_end = (s + span).min(1.0);
    }

    fn apply_dynamics_to(&self, d: &mut SoundData) {
        if self.fx_gain_db.abs() > 0.05 {
            d.apply_gain_db(self.fx_gain_db);
        }
        if self.fx_punch > 0.01 {
            d.apply_punch(self.fx_punch);
        }
        if self.fx_decay > 0.01 {
            d.apply_decay(self.fx_decay);
        }
        if self.fx_clip_db > 0.1 {
            d.apply_soft_clip(self.fx_clip_db);
        }
    }

    fn eq_active(&self) -> bool {
        self.fx_eq.iter().any(|b| match b.kind {
            EqKind::HighPass | EqKind::LowPass => b.enabled,
            _ => b.enabled && b.gain_db.abs() > 0.05,
        })
    }

    fn apply_eq_pitch_to(&self, d: &mut SoundData) {
        if self.eq_active() {
            d.apply_parametric_eq(&self.fx_eq);
        }
        if self.fx_semitones.abs() > 0.02 {
            let ratio = 2.0f32.powf(self.fx_semitones / 12.0);
            if self.fx_keep_length {
                d.pitch_shift_keep_length(ratio);
            } else {
                d.resample_pitch(ratio);
            }
        }
    }
}

fn is_audio(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.ends_with(".wav") || low.ends_with(".ogg") || low.ends_with(".mp3")
}

fn sound_bucket(name: &str) -> u8 {
    let low = name.to_ascii_lowercase();
    if low.starts_with("normal-") || low.starts_with("soft-") || low.starts_with("drum-") {
        0
    } else if low.starts_with("combo") || low.starts_with("spinner") || low.starts_with("section") || low.starts_with("count") {
        1
    } else {
        2
    }
}

fn scan_sounds(dir: &Path) -> Vec<SoundEntry> {
    let mut paths: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if e.file_type().is_ok_and(|t| t.is_file()) && !name.starts_with('.') && is_audio(&name) {
                paths.push((name, e.path()));
            }
        }
    }
    use rayon::prelude::*;
    let mut entries: Vec<SoundEntry> = paths
        .into_par_iter()
        .filter_map(|(name, path)| {
            let d = SoundData::decode(&path).ok()?;
            Some(SoundEntry {
                name,
                path,
                duration_ms: d.duration_ms(),
                silence_ms: d.leading_silence_ms(),
                peak: d.peak(),
            })
        })
        .collect();
    entries.sort_by(|a, b| sound_bucket(&a.name).cmp(&sound_bucket(&b.name)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    entries
}

fn peak_db(peak: f32) -> String {
    if peak < 1e-6 {
        "-inf dB".into()
    } else {
        format!("{:.1} dB", 20.0 * peak.log10())
    }
}

/// Read raw mouse-wheel scroll notches (immune to 480 Hz `smooth_scroll_delta` frame multiplication).
fn wheel_notches(ui: &Ui) -> (f32, f32) {
    ui.input(|i| {
        let (mut dx, mut dy) = (0.0f32, 0.0f32);
        for e in &i.raw.events {
            if let egui::Event::MouseWheel { unit, delta, .. } = e {
                match unit {
                    egui::MouseWheelUnit::Line => {
                        dx += delta.x;
                        dy += delta.y;
                    }
                    egui::MouseWheelUnit::Point => {
                        dx += delta.x / 40.0;
                        dy += delta.y / 40.0;
                    }
                    egui::MouseWheelUnit::Page => {
                        dx += delta.x * 3.0;
                        dy += delta.y * 3.0;
                    }
                }
            }
        }
        (dx, dy)
    })
}

/// Left panel of the `Sounds` page: search, leading-silence summary, batch trim, and scrollable sound list.
pub fn sounds_page(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host, body: Rect) {
    let Some(dir) = ed.dir.clone() else {
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            th::section_header(ui, "Sounds");
            th::note(ui, "Open a skin folder or .osk on the Elements page to inspect and edit its hitsounds.");
        });
        return;
    };
    ed.sounds.ensure_loaded(&dir, ui.ctx());
    if let Some(rx) = &ed.sounds.batch_rx {
        if let Ok((done_dir, trimmed)) = rx.try_recv() {
            ed.sounds.batch_rx = None;
            if ed.dir.as_deref() == Some(done_dir.as_path()) {
                ed.sounds.refresh_async(&done_dir, ui.ctx());
                ed.refresh_backups();
                h.skin_changed();
                *h.status = format!("Trimmed leading silence on {trimmed} hitsounds (saved as 16-bit WAV; originals backed up).");
            }
        }
    }
    let vol = if h.cfg.muted || h.cfg.volume <= 0.0 { 0.0 } else { h.cfg.volume.max(0.25) };
    let delayed: Vec<PathBuf> = ed.sounds.list.iter().filter(|e| e.silence_ms > DELAY_WARN_MS && e.peak > 0.005).map(|e| e.path.clone()).collect();
    let total = ed.sounds.list.len();

    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        th::section_header(ui, "Sounds");
        let (sr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
        let sr = Rect::from_min_max(sr.min + Vec2::new(12.0, 2.0), sr.max - Vec2::new(12.0, 2.0));
        th::search_field(ui, sr, &mut ed.sounds.filter, "Filter sounds (hitnormal, whistle, combo...)");
        ui.add_space(4.0);
        let batch_busy = ed.sounds.batch_rx.is_some();
        let summary = if batch_busy {
            "Trimming delayed sounds in background…".into()
        } else if ed.sounds.scan_rx.is_some() && total == 0 {
            "Scanning sounds…".into()
        } else if delayed.is_empty() {
            format!("{total} sounds · none with >{DELAY_WARN_MS:.0} ms leading silence")
        } else {
            format!("{total} sounds · {} with >{DELAY_WARN_MS:.0} ms leading silence", delayed.len())
        };
        let (tr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
        ui.painter().text(Pos2::new(tr.left() + 14.0, tr.center().y), Align2::LEFT_CENTER, summary, FontId::new(12.5, th::light()), if delayed.is_empty() && !batch_busy { LIGHT3 } else { Color32::from_rgb(0xff, 0xad, 0x4d) });
        let has_unsaved = ed.sounds.has_unsaved();
        let trim_tip = if has_unsaved {
            "Save or reset unsaved sound edits before running batch trim."
        } else {
            "Removes leading silence from every delayed sound in the background and saves as 16-bit WAV (converting any .ogg/.mp3). Originals are backed up first."
        };
        if !delayed.is_empty() && th::button_wide(ui, &format!("Trim leading silence on all {} delayed (→ WAV)", delayed.len()), Kind::Purple, !batch_busy && !has_unsaved).on_hover_text(trim_tip).clicked() {
            let (tx, rx) = std::sync::mpsc::channel();
            ed.sounds.batch_rx = Some(rx);
            let d_clone = dir.clone();
            let ctx = ui.ctx().clone();
            *h.status = format!("Trimming leading silence on {} hitsounds…", delayed.len());
            std::thread::spawn(move || {
                let mut undo = skin_editor::UndoRecord::start(&d_clone, "sounds");
                let mut trimmed = 0usize;
                for p in &delayed {
                    if let Ok(mut d) = SoundData::decode(p) {
                        if d.trim_leading_silence() > 0.5 {
                            let out_p = p.with_extension("wav");
                            undo.keep(p);
                            if out_p != *p {
                                undo.keep(&out_p);
                            }
                            let _ = skin_editor::back_up_once(p);
                            if d.save_wav(&out_p).is_ok() {
                                if out_p != *p {
                                    let _ = std::fs::remove_file(p);
                                }
                                trimmed += 1;
                            }
                        }
                    }
                }
                undo.finish();
                let _ = tx.send((d_clone, trimmed));
                ctx.request_repaint();
            });
        }
        ui.add_space(4.0);
        let q = ed.sounds.filter.trim().to_lowercase();
        let filtered: Vec<usize> = ed.sounds.list.iter().enumerate().filter(|(_, e)| q.is_empty() || e.name.to_lowercase().contains(&q)).map(|(i, _)| i).collect();
        let list_h = ui.available_height().max(60.0);
        let mut pick: Option<PathBuf> = None;
        egui::ScrollArea::vertical().id_salt("sk-sounds-list").auto_shrink([false, false]).max_height(list_h).show(ui, |ui| {
            let row_w = (ui.available_width() - 24.0).max(80.0);
            for idx in filtered {
                let e = &ed.sounds.list[idx];
                let sel = ed.sounds.selected.as_deref() == Some(e.path.as_path());
                let (r, resp) = ui.allocate_exact_size(Vec2::new(row_w + 24.0, 48.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let card = Rect::from_min_size(r.min + Vec2::new(12.0, 2.0), Vec2::new(row_w, 44.0));
                let fill = if sel {
                    Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 65)
                } else if resp.hovered() {
                    DARK3
                } else {
                    CONTROL
                };
                ui.painter().rect_filled(card, CornerRadius::same(5), fill);
                let is_dirty = (sel && ed.sounds.dirty) || ed.sounds.stash.contains_key(&e.path);
                let nf = FontId::new(14.0, if sel { th::semibold() } else { FontFamily::Proportional });
                let name_fit = th::fit_text(ui.painter(), &e.name, &nf, (card.width() - 96.0).max(40.0));
                ui.painter().text(Pos2::new(card.left() + 10.0, card.top() + 14.0), Align2::LEFT_CENTER, name_fit, nf, CONTENT1);
                if is_dirty {
                    ui.painter().circle_filled(Pos2::new(card.right() - 10.0, card.top() + 12.0), 3.0, Color32::from_rgb(0xff, 0xad, 0x4d));
                }
                let sub = format!("{:.0} ms · {}", e.duration_ms, peak_db(e.peak));
                ui.painter().text(Pos2::new(card.left() + 10.0, card.top() + 31.0), Align2::LEFT_CENTER, &sub, FontId::new(12.0, th::light()), LIGHT3);
                th::control(ui, &resp, card, 5, egui::WidgetInfo::selected(egui::Role::Button, true, sel, format!("{}, {sub}", e.name)));
                if e.silence_ms > DELAY_WARN_MS && e.peak > 0.005 {
                    let badge = format!("+{:.1} ms", e.silence_ms);
                    ui.painter().text(Pos2::new(card.right() - 10.0, card.center().y), Align2::RIGHT_CENTER, badge, FontId::new(12.0, th::semibold()), Color32::from_rgb(0xff, 0xad, 0x4d));
                }
                if resp.clicked() {
                    pick = Some(e.path.clone());
                }
            }
        });
        if let Some(p) = pick {
            if let Err(err) = ed.sounds.select(&p, true, vol) {
                *h.status = format!("Could not decode sound: {err}");
            }
        }
    });
}

/// Right-hand pro audio editor canvas: stereo waveform + dB grid + mini-overview + peak meter + 3-tab processing dock with live Preview.
pub fn sounds_canvas(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    let full = ui.max_rect();
    let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), 44.0));
    let area = Rect::from_min_max(Pos2::new(full.left(), bar.bottom()), full.max);
    ui.painter().rect_filled(bar, 0.0, BACKGROUND5);
    let vol = if h.cfg.muted || h.cfg.volume <= 0.0 { 0.0 } else { h.cfg.volume.max(0.25) };

    // Keyboard shortcuts when not typing
    let mut play_sel = false;
    let mut play_all = false;
    let mut cut_sel_key = false;
    if !ui.ctx().memory(|m| m.focused().is_some()) {
        let (sp, un, re, del, esc) = ui.input_mut(|i| {
            let cmd = egui::Modifiers::COMMAND;
            let cmd_sh = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::Space),
                i.consume_key(cmd, egui::Key::Z),
                i.consume_key(cmd_sh, egui::Key::Z) || i.consume_key(cmd, egui::Key::Y),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete) || i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
            )
        });
        if sp {
            play_sel = true;
        }
        if re {
            ed.sounds.do_redo();
        } else if un {
            ed.sounds.do_undo();
        }
        if del && ed.sounds.sel.is_some() {
            cut_sel_key = true;
        }
        if esc && ed.sounds.sel.is_some() {
            ed.sounds.sel = None;
        }
    }

    // --- Compact top bar
    let x = std::cell::Cell::new(bar.left() + 12.0);
    let place = |w: f32| {
        let r = Rect::from_min_size(Pos2::new(x.get(), bar.top() + 7.0), Vec2::new(w, 30.0));
        x.set(x.get() + w + 6.0);
        r
    };
    let has = ed.sounds.data.is_some();
    let has_sel = ed.sounds.sel.is_some();
    let play_lbl = if has_sel { "Play sel" } else { "Play" };
    if th::pill(ui, place(if has_sel { 72.0 } else { 58.0 }), "snd-play", play_lbl, true, has, "Play selection or full sound (Space)") && has {
        play_sel = true;
    }
    if has_sel && th::pill(ui, place(64.0), "snd-play-all", "Play all", false, has, "Play the entire sound") {
        play_all = true;
    }
    if has_sel && th::pill(ui, place(56.0), "snd-crop", "Crop", false, has, "Keep only the selected range") {
        if let Some((a, b)) = ed.sounds.sel {
            ed.sounds.push_undo();
            if let Some(d) = &mut ed.sounds.data {
                let n = d.frame_count();
                if d.crop_frames((a * n as f32).round() as usize, (b * n as f32).round() as usize) {
                    ed.sounds.dirty = true;
                    ed.sounds.sel = None;
                    ed.sounds.view_start = 0.0;
                    ed.sounds.view_end = 1.0;
                }
            }
            play_all = true;
        }
    }
    if (has_sel && th::pill(ui, place(48.0), "snd-cut", "Cut", false, has, "Delete the selected range (Delete)")) || cut_sel_key {
        if let Some((a, b)) = ed.sounds.sel {
            ed.sounds.push_undo();
            if let Some(d) = &mut ed.sounds.data {
                let n = d.frame_count();
                if d.delete_frames((a * n as f32).round() as usize, (b * n as f32).round() as usize) {
                    ed.sounds.dirty = true;
                    ed.sounds.sel = None;
                }
            }
            play_all = true;
        }
    }
    x.set(x.get() + 4.0);
    if th::pill(ui, place(80.0), "snd-trim-start", "Trim start", false, has, "Remove leading silence below -46 dB") && has {
        let can_cut = ed.sounds.data.as_ref().is_some_and(|d| d.leading_silence_ms() > 0.5);
        if can_cut {
            ed.sounds.push_undo();
            let cut = ed.sounds.data.as_mut().map(|d| d.trim_leading_silence()).unwrap_or(0.0);
            if cut > 0.01 {
                ed.sounds.dirty = true;
                ed.sounds.sel = None;
            } else {
                ed.sounds.undo.pop();
            }
        }
        play_all = true;
    }
    if th::pill(ui, place(70.0), "snd-trim-tail", "Trim tail", false, has, "Remove trailing silence below -54 dB with a 3 ms tail fade") && has {
        ed.sounds.push_undo();
        let cut = ed.sounds.data.as_mut().map(|d| d.trim_trailing_silence()).unwrap_or(0.0);
        if cut > 0.1 {
            ed.sounds.dirty = true;
            ed.sounds.sel = None;
        } else {
            ed.sounds.undo.pop();
        }
        play_all = true;
    }

    // Zoom + Undo/Redo when room allows
    let zoom_f = 1.0 / (ed.sounds.view_end - ed.sounds.view_start).max(1e-3);
    if x.get() + 120.0 <= bar.right() - 250.0 {
        x.set(x.get() + 4.0);
        if th::pill(ui, place(28.0), "snd-zout", "-", false, has && zoom_f > 1.05, "Zoom out") && has {
            let mid = 0.5 * (ed.sounds.view_start + ed.sounds.view_end);
            ed.sounds.zoom_at(1.0 / 1.5, mid);
        }
        let zlbl = if zoom_f <= 1.05 { "Fit".to_string() } else if zoom_f < 10.0 { format!("{zoom_f:.1}x") } else { format!("{zoom_f:.0}x") };
        if th::pill(ui, place(44.0), "snd-zfit", &zlbl, false, has, "Reset zoom to full waveform") && has {
            ed.sounds.view_start = 0.0;
            ed.sounds.view_end = 1.0;
        }
        if th::pill(ui, place(28.0), "snd-zin", "+", false, has && zoom_f < 63.0, "Zoom in (mouse wheel over waveform zooms per notch)") && has {
            let mid = 0.5 * (ed.sounds.view_start + ed.sounds.view_end);
            ed.sounds.zoom_at(1.5, mid);
        }
    }
    if x.get() + 114.0 <= bar.right() - 250.0 {
        x.set(x.get() + 4.0);
        if th::pill(ui, place(52.0), "snd-undo", "Undo", false, !ed.sounds.undo.is_empty(), "Undo (Ctrl+Z)") {
            ed.sounds.do_undo();
        }
        if th::pill(ui, place(52.0), "snd-redo", "Redo", false, !ed.sounds.redo.is_empty(), "Redo (Ctrl+Y)") {
            ed.sounds.do_redo();
        }
    }

    // Right side of bar: Reset (if dirty), Save WAV, In-game
    let mut rx = bar.right() - 12.0;
    if ed.dir.is_some() {
        let live_r = Rect::from_min_size(Pos2::new(rx - 76.0, bar.top() + 7.0), Vec2::new(76.0, 30.0));
        if live_r.left() > x.get() + 6.0 {
            if th::pill(ui, live_r, "snd-live-btn", "In-game", false, true, "Preview this skin live in gameplay") {
                ed.live_preview = true;
            }
            rx = live_r.left() - 6.0;
        }
    }
    let save_r = Rect::from_min_size(Pos2::new(rx - 84.0, bar.top() + 7.0), Vec2::new(84.0, 30.0));
    if save_r.left() > x.get() + 6.0 {
        if th::pill(ui, save_r, "snd-save", "Save WAV", ed.sounds.dirty, has, "Back up the original and write 16-bit PCM WAV (Ctrl+S)") && has {
            if let Some(dir) = ed.dir.clone() {
                match ed.sounds.save_current(&dir, ui.ctx()) {
                    Ok(Some(name)) => {
                        ed.refresh_backups();
                        h.skin_changed();
                        *h.status = format!("Saved {name}");
                    }
                    Ok(None) => {}
                    Err(e) => *h.status = format!("Could not save WAV: {e}"),
                }
            }
        }
        rx = save_r.left() - 6.0;
    }
    if ed.sounds.dirty {
        let rst_r = Rect::from_min_size(Pos2::new(rx - 58.0, bar.top() + 7.0), Vec2::new(58.0, 30.0));
        if rst_r.left() > x.get() + 6.0 && th::pill(ui, rst_r, "snd-reset", "Reset", false, true, "Reload original from disk") {
            let _ = ed.sounds.reload_selected();
        }
    }

    if ed.sounds.data.is_none() {
        ui.painter().rect_filled(area, 0.0, BACKGROUND6);
        ui.painter().text(area.center(), Align2::CENTER_CENTER, "Pick a hitsound on the left to inspect its waveform, trim, or apply effects.", FontId::new(15.0, FontFamily::Proportional), LIGHT3);
        return;
    }

    // Layout: Resizable waveform | sleek Motion-dock-style resize edge | 3-tab processing dock | 30 px status bar
    let status_h = 30.0;
    let avail_h = (area.height() - status_h).max(200.0);
    let max_dock = (avail_h - 120.0).max(120.0);
    let dock_h = ed.sounds.dock_height.clamp(100.0, max_dock);
    let wf_bottom = (area.bottom() - status_h - dock_h).max(area.top() + 120.0);
    let wf_stage = Rect::from_min_max(area.min, Pos2::new(area.right(), wf_bottom));
    let fx_stage = Rect::from_min_max(Pos2::new(area.left(), wf_stage.bottom()), Pos2::new(area.right(), area.bottom() - status_h));
    let status_bar = Rect::from_min_max(Pos2::new(area.left(), fx_stage.bottom()), area.max);
    ui.painter().rect_filled(wf_stage, 0.0, BACKGROUND6);
    ui.painter().rect_filled(fx_stage, 0.0, BACKGROUND5);
    // Clean 1 px divider + invisible 7 px drag edge that eases into a 2 px highlight line on hover (matches Motion dock)
    ui.painter().line_segment([fx_stage.left_top(), fx_stage.right_top()], Stroke::new(1.0, Color32::from_white_alpha(14)));
    let handle = Rect::from_min_size(Pos2::new(fx_stage.left(), fx_stage.top() - 3.0), Vec2::new(fx_stage.width(), 7.0));
    let sresp = ui.interact(handle, ui.scope_id().with("snd-wf-split"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeVertical);
    if sresp.double_clicked() {
        ed.sounds.dock_height = DEFAULT_DOCK_HEIGHT;
    } else if sresp.dragged() {
        ed.sounds.dock_height = (dock_h - sresp.drag_delta().y).clamp(100.0, max_dock);
    }
    let sh = th::ease(ui, sresp.id.with("h"), sresp.hovered() || sresp.dragged());
    if sh > 0.01 {
        ui.painter().line_segment(
            [fx_stage.left_top() + Vec2::new(0.0, 1.0), fx_stage.right_top() + Vec2::new(0.0, 1.0)],
            Stroke::new(2.0, Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, (sh * 200.0) as u8)),
        );
    }
    let zoomed = (ed.sounds.view_end - ed.sounds.view_start) < 0.995;
    let overview_h = if zoomed { 22.0 } else { 0.0 };
    let db_gutter_w = 40.0;
    let meter_w = 24.0;
    let wf = Rect::from_min_max(
        Pos2::new(wf_stage.left() + 14.0 + db_gutter_w, wf_stage.top() + 26.0),
        Pos2::new(wf_stage.right() - 14.0 - meter_w - 10.0, wf_stage.bottom() - 12.0 - overview_h - if zoomed { 6.0 } else { 0.0 }),
    );
    let ruler = Rect::from_min_max(Pos2::new(wf.left(), wf_stage.top() + 6.0), Pos2::new(wf.right(), wf.top()));
    let meter_r = Rect::from_min_max(Pos2::new(wf.right() + 10.0, wf.top()), Pos2::new(wf.right() + 10.0 + meter_w, wf.bottom()));

    if wf.width() > 30.0 && wf.height() > 30.0 {
        let resp = ui.interact(wf, ui.scope_id().with("snd-wf"), Sense::click_and_drag());
        let (v0, v1) = (ed.sounds.view_start, ed.sounds.view_end);
        let span = (v1 - v0).max(1e-4);

        // Notch-accurate wheel zoom (never runs away to 64x on 480 Hz!) + horizontal pan
        if resp.hovered() {
            let (dx, dy) = wheel_notches(ui);
            if dy.abs() > 0.01 {
                let mx = ui.input(|i| i.pointer.hover_pos()).map(|p| ((p.x - wf.left()) / wf.width()).clamp(0.0, 1.0)).unwrap_or(0.5);
                let anchor = v0 + mx * span;
                let shift = ui.input(|i| i.modifiers.shift);
                if shift {
                    ed.sounds.pan_by(-dy * 0.15 * span);
                } else {
                    ed.sounds.zoom_at(1.35f32.powf(dy), anchor);
                }
            }
            if dx.abs() > 0.01 {
                ed.sounds.pan_by(-dx * 0.15 * span);
            }
        }
        if resp.dragged_by(egui::PointerButton::Secondary) || resp.dragged_by(egui::PointerButton::Middle) {
            ed.sounds.pan_by(-resp.drag_delta().x / wf.width() * span);
        }

        // Smart cursor & draggable selection handles (left edge, right edge, move selection, or new selection)
        let hover_pos = ui.input(|i| i.pointer.hover_pos());
        let near_edge = |px: f32| -> Option<DragMode> {
            let (sa, sb) = ed.sounds.sel?;
            let xa = wf.left() + ((sa - v0) / span) * wf.width();
            let xb = wf.left() + ((sb - v0) / span) * wf.width();
            if (px - xa).abs() <= 7.0 {
                Some(DragMode::LeftEdge)
            } else if (px - xb).abs() <= 7.0 {
                Some(DragMode::RightEdge)
            } else if px > xa + 7.0 && px < xb - 7.0 {
                Some(DragMode::MoveSelection)
            } else {
                None
            }
        };
        if resp.hovered() {
            let icon = match hover_pos.and_then(|p| near_edge(p.x)) {
                Some(DragMode::LeftEdge | DragMode::RightEdge) => egui::CursorIcon::ResizeHorizontal,
                Some(DragMode::MoveSelection) => egui::CursorIcon::Grab,
                _ => egui::CursorIcon::Text,
            };
            ui.ctx().set_cursor_icon(icon);
        }

        if resp.double_clicked() {
            ed.sounds.sel = None;
            ed.sounds.drag_mode = None;
        } else if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                let t = (ed.sounds.view_start + ((p.x - wf.left()) / wf.width()).clamp(0.0, 1.0) * (ed.sounds.view_end - ed.sounds.view_start)).clamp(0.0, 1.0);
                let mode = near_edge(p.x).unwrap_or(DragMode::NewSelection(0));
                ed.sounds.drag_mode = Some(mode);
                ed.sounds.drag_anchor = t;
                ed.sounds.drag_init_sel = ed.sounds.sel.unwrap_or((t, t));
                if matches!(mode, DragMode::NewSelection(_)) {
                    ed.sounds.sel = None;
                }
            }
        } else if resp.dragged_by(egui::PointerButton::Primary) {
            if let (Some(mode), Some(p)) = (ed.sounds.drag_mode, resp.interact_pointer_pos()) {
                let (v0, v1) = (ed.sounds.view_start, ed.sounds.view_end);
                let span = (v1 - v0).max(1e-4);
                let t = (v0 + ((p.x - wf.left()) / wf.width()).clamp(0.0, 1.0) * span).clamp(0.0, 1.0);
                match mode {
                    DragMode::NewSelection(_) => {
                        let (a, b) = if ed.sounds.drag_anchor <= t { (ed.sounds.drag_anchor, t) } else { (t, ed.sounds.drag_anchor) };
                        if (b - a) > 0.002 * span {
                            ed.sounds.sel = Some((a, b));
                        }
                    }
                    DragMode::LeftEdge => {
                        let b = ed.sounds.drag_init_sel.1;
                        let (a, b) = if t <= b { (t, b) } else { (b, t) };
                        ed.sounds.sel = Some((a, b.max(a + 0.001 * span)));
                    }
                    DragMode::RightEdge => {
                        let a = ed.sounds.drag_init_sel.0;
                        let (a, b) = if a <= t { (a, t) } else { (t, a) };
                        ed.sounds.sel = Some((a, b.max(a + 0.001 * span)));
                    }
                    DragMode::MoveSelection => {
                        let dt = t - ed.sounds.drag_anchor;
                        let (a0, b0) = ed.sounds.drag_init_sel;
                        let w = b0 - a0;
                        let a = (a0 + dt).clamp(0.0, (1.0 - w).max(0.0));
                        ed.sounds.sel = Some((a, (a + w).min(1.0)));
                    }
                }
            }
        } else if resp.drag_stopped() {
            ed.sounds.drag_mode = None;
        } else if resp.clicked_by(egui::PointerButton::Primary) {
            play_sel = true;
        }

        let (v0, v1) = (ed.sounds.view_start, ed.sounds.view_end);
        let span = (v1 - v0).max(1e-4);
        let SoundsState { data: data_opt, wave_cache, undo, dirty, sel: cur_sel, .. } = &mut ed.sounds;
        let data = data_opt.as_ref().unwrap();
        let dur_ms = data.duration_ms().max(0.01);
        let ch = data.channels.max(1) as usize;
        let frames = data.frame_count();

        // Millisecond ruler
        let vis_ms = dur_ms * span;
        let step_ms = [0.2f32, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2000.0]
            .into_iter()
            .find(|&s| vis_ms / s <= 11.0)
            .unwrap_or(5000.0);
        let start_ms = dur_ms * v0;
        let end_ms = dur_ms * v1;
        let first_tick = (start_ms / step_ms).ceil() * step_ms;
        let mut tm = first_tick;
        let rf = FontId::new(12.0, th::light());
        while tm <= end_ms + 1e-3 {
            let u = (tm - start_ms) / vis_ms.max(1e-4);
            let tx = wf.left() + u * wf.width();
            ui.painter().line_segment([Pos2::new(tx, ruler.bottom() - 4.0), Pos2::new(tx, ruler.bottom())], Stroke::new(1.0, Color32::from_white_alpha(50)));
            let lbl = if step_ms < 1.0 { format!("{tm:.1} ms") } else { format!("{tm:.0} ms") };
            ui.painter().text(Pos2::new(tx + 3.0, ruler.center().y), Align2::LEFT_CENTER, lbl, rf.clone(), LIGHT3);
            tm += step_ms;
        }

        // Waveform frame
        ui.painter().rect_filled(wf, CornerRadius::same(8), Color32::from_rgb(0x13, 0x11, 0x19));
        ui.painter().rect_stroke(wf, CornerRadius::same(8), Stroke::new(1.0, Color32::from_white_alpha(18)), StrokeKind::Inside);

        // Stereo (2 lanes) vs Mono (1 lane) drawing
        let lanes = if ch >= 2 { 2 } else { 1 };
        let lane_h = wf.height() / lanes as f32;
        let db_font = FontId::new(12.0, th::light());
        for lane in 0..lanes {
            let top = wf.top() + lane as f32 * lane_h;
            let mid_y = (top + lane_h * 0.5).round();
            let half_h = lane_h * 0.43;
            if lane > 0 {
                ui.painter().line_segment([Pos2::new(wf.left(), top.round()), Pos2::new(wf.right(), top.round())], Stroke::new(1.0, Color32::from_white_alpha(20)));
            }
            // Center 0 line + -6 dB (0.5) & -12 dB (0.25) guides
            ui.painter().line_segment([Pos2::new(wf.left(), mid_y), Pos2::new(wf.right(), mid_y)], Stroke::new(1.0, Color32::from_white_alpha(30)));
            for &(amp, lbl) in &[(1.0f32, "0 dB"), (0.5, "-6"), (0.25, "-12")] {
                let y_hi = mid_y - amp * half_h;
                let y_lo = mid_y + amp * half_h;
                if amp < 0.99 {
                    ui.painter().line_segment([Pos2::new(wf.left(), y_hi), Pos2::new(wf.right(), y_hi)], Stroke::new(1.0, Color32::from_white_alpha(8)));
                    ui.painter().line_segment([Pos2::new(wf.left(), y_lo), Pos2::new(wf.right(), y_lo)], Stroke::new(1.0, Color32::from_white_alpha(8)));
                }
                if lane == 0 || amp > 0.4 {
                    ui.painter().text(Pos2::new(wf.left() - 6.0, y_hi), Align2::RIGHT_CENTER, lbl, db_font.clone(), LIGHT3);
                }
            }
            if lanes == 2 {
                let tag = if lane == 0 { "L" } else { "R" };
                ui.painter().text(Pos2::new(wf.left() + 8.0, top + 12.0), Align2::LEFT_CENTER, tag, FontId::new(12.0, th::semibold()), LIGHT1);
            }
        }

        // Waveform ribbons + onset highlight + selection overlay (cached so 480-1000 Hz frames never rescan raw PCM)
        if frames > 0 {
            let sig = sound_sig(data, undo.len(), *dirty);
            if wave_cache.stats_sig != sig {
                wave_cache.stats_sig = sig;
                wave_cache.onset = data.onset_frame(0.005);
                wave_cache.sil_ms = data.leading_silence_ms();
                wave_cache.peak = data.peak();
                wave_cache.rms_db = data.rms_db();
            }
            let onset = wave_cache.onset;
            let sil_ms = wave_cache.sil_ms;
            let onset_t = onset as f32 / frames as f32;
            if onset > 0 && onset < frames && onset_t > v0 {
                let ox = wf.left() + ((onset_t - v0) / span).clamp(0.0, 1.0) * wf.width();
                let sil_rect = Rect::from_min_max(wf.min, Pos2::new(ox, wf.max.y));
                let sil_col = if sil_ms > DELAY_WARN_MS { Color32::from_rgba_unmultiplied(0xff, 0x88, 0x33, 30) } else { Color32::from_rgba_unmultiplied(0x66, 0xcc, 0xff, 14) };
                ui.painter().rect_filled(sil_rect, 0.0, sil_col);
                if onset_t <= v1 {
                    let line_c = if sil_ms > DELAY_WARN_MS { Color32::from_rgb(0xff, 0xad, 0x4d) } else { Color32::from_rgb(0x66, 0xee, 0x99) };
                    ui.painter().line_segment([Pos2::new(ox, wf.top()), Pos2::new(ox, wf.bottom())], Stroke::new(1.2, line_c));
                    ui.painter().text(Pos2::new((ox + 6.0).min(wf.right() - 110.0), wf.top() + 12.0), Align2::LEFT_CENTER, format!("Onset {sil_ms:.1} ms"), FontId::new(12.0, th::semibold()), line_c);
                }
            }

            let cols = (wf.width().floor() as usize).clamp(2, 1600);
            let f_start = (v0 * frames as f32).floor() as usize;
            let f_end = ((v1 * frames as f32).ceil() as usize).clamp(f_start + 1, frames);
            let vis_frames = f_end - f_start;
            let peak_fill = Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), 155);
            let peak_edge = Color32::from_rgba_unmultiplied(0xb4, 0x98, 0xff, 225);
            let rms_fill = Color32::from_rgba_unmultiplied(0xd2, 0xc0, 0xff, 190);
            let flat_c = Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), 120);
            // Snap sub-audible numerical dust (-70 dB) cleanly to 0 so silent regions stay a crisp flat line at any panel height.
            const NOISE_FLOOR: f32 = 0.0003;
            if vis_frames <= cols * 2 {
                for lane in 0..lanes {
                    let top = wf.top() + lane as f32 * lane_h;
                    let mid_y = (top + lane_h * 0.5).round();
                    let half_h = lane_h * 0.43;
                    let c_idx = lane.min(ch - 1);
                    // Zoomed in: draw a smooth anti-aliased continuous sample polyline.
                    let mut pts = Vec::with_capacity(vis_frames);
                    let denom = (vis_frames.saturating_sub(1)).max(1) as f32;
                    for i in 0..vis_frames {
                        let v = data.samples[(f_start + i) * ch + c_idx];
                        let v = if v.abs() < NOISE_FLOOR { 0.0 } else { v.clamp(-1.0, 1.0) };
                        let x = wf.left() + (i as f32 / denom) * wf.width();
                        pts.push(Pos2::new(x, mid_y - v * half_h));
                    }
                    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.5, peak_edge)));
                }
            } else {
                let env_key = (sig, v0.to_bits(), v1.to_bits(), cols, lanes);
                if wave_cache.env_key != env_key || wave_cache.lanes.len() != lanes {
                    wave_cache.env_key = env_key;
                    wave_cache.lanes.clear();
                    for lane in 0..lanes {
                        let c_idx = lane.min(ch - 1);
                        let mut lo_v = Vec::with_capacity(cols);
                        let mut hi_v = Vec::with_capacity(cols);
                        let mut rms_v = Vec::with_capacity(cols);
                        for c in 0..cols {
                            let f0 = f_start + c * vis_frames / cols;
                            let f1 = (f_start + (c + 1) * vis_frames / cols).max(f0 + 1).min(frames);
                            let (mut lo, mut hi, mut sq) = (f32::INFINITY, f32::NEG_INFINITY, 0.0f32);
                            for f in f0..f1 {
                                let v = data.samples[f * ch + c_idx];
                                lo = lo.min(v);
                                hi = hi.max(v);
                                sq += v * v;
                            }
                            let rms = (sq / (f1 - f0) as f32).sqrt();
                            if lo.abs() < NOISE_FLOOR { lo = 0.0; }
                            if hi.abs() < NOISE_FLOOR { hi = 0.0; }
                            lo_v.push(lo.clamp(-1.0, 1.0));
                            hi_v.push(hi.clamp(-1.0, 1.0));
                            rms_v.push(if rms < NOISE_FLOOR { 0.0 } else { rms.min(1.0) });
                        }
                        wave_cache.lanes.push((lo_v, hi_v, rms_v));
                    }
                }
                for lane in 0..lanes {
                    let top = wf.top() + lane as f32 * lane_h;
                    let mid_y = (top + lane_h * 0.5).round();
                    let half_h = lane_h * 0.43;
                    let (lo_v, hi_v, rms_v) = &wave_cache.lanes[lane];
                    let mut hi_pts = Vec::with_capacity(cols);
                    let mut lo_pts = Vec::with_capacity(cols);
                    let mut rms_hi = Vec::with_capacity(cols);
                    let mut rms_lo = Vec::with_capacity(cols);
                    let mut any_signal = false;
                    let inv_c = wf.width() / (cols - 1) as f32;
                    for c in 0..cols {
                        let (lo, hi, rms) = (lo_v[c], hi_v[c], rms_v[c]);
                        if (hi - lo) * half_h >= 0.45 {
                            any_signal = true;
                        }
                        let x = wf.left() + c as f32 * inv_c;
                        hi_pts.push(Pos2::new(x, mid_y - hi * half_h));
                        lo_pts.push(Pos2::new(x, mid_y - lo * half_h));
                        rms_hi.push(Pos2::new(x, mid_y - rms * half_h));
                        rms_lo.push(Pos2::new(x, mid_y + rms * half_h));
                    }
                    if !any_signal {
                        ui.painter().line_segment([Pos2::new(wf.left(), mid_y), Pos2::new(wf.right(), mid_y)], Stroke::new(1.0, flat_c));
                    } else {
                        let mut mesh = egui::Mesh::default();
                        for c in 0..cols {
                            mesh.colored_vertex(hi_pts[c], peak_fill);
                            mesh.colored_vertex(lo_pts[c], peak_fill);
                        }
                        for c in 0..cols - 1 {
                            let i = (c * 2) as u32;
                            mesh.add_triangle(i, i + 1, i + 2);
                            mesh.add_triangle(i + 1, i + 3, i + 2);
                        }
                        ui.painter().add(egui::Shape::mesh(mesh));

                        let mut rmesh = egui::Mesh::default();
                        for c in 0..cols {
                            rmesh.colored_vertex(rms_hi[c], rms_fill);
                            rmesh.colored_vertex(rms_lo[c], rms_fill);
                        }
                        for c in 0..cols - 1 {
                            let i = (c * 2) as u32;
                            rmesh.add_triangle(i, i + 1, i + 2);
                            rmesh.add_triangle(i + 1, i + 3, i + 2);
                        }
                        ui.painter().add(egui::Shape::mesh(rmesh));

                        ui.painter().add(egui::Shape::line(hi_pts, Stroke::new(1.0, peak_edge)));
                        ui.painter().add(egui::Shape::line(lo_pts, Stroke::new(1.0, peak_edge)));
                    }
                }
            }

            // Selection region + draggable handles
            if let Some((sa, sb)) = *cur_sel {
                if sb > v0 && sa < v1 {
                    let xa = wf.left() + ((sa - v0) / span).clamp(0.0, 1.0) * wf.width();
                    let xb = wf.left() + ((sb - v0) / span).clamp(0.0, 1.0) * wf.width();
                    let srect = Rect::from_min_max(Pos2::new(xa, wf.top()), Pos2::new(xb, wf.bottom()));
                    ui.painter().rect_filled(srect, 0.0, Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 52));
                    for hx in [xa, xb] {
                        ui.painter().line_segment([Pos2::new(hx, wf.top()), Pos2::new(hx, wf.bottom())], Stroke::new(1.8, HIGHLIGHT1));
                        let tab = Rect::from_center_size(Pos2::new(hx, wf.top() + 8.0), Vec2::new(8.0, 14.0));
                        ui.painter().rect_filled(tab, CornerRadius::same(2), HIGHLIGHT1);
                    }
                    let sel_ms = (sb - sa) * dur_ms;
                    let slbl = format!("{:.1} to {:.1} ms ({:.1} ms)", sa * dur_ms, sb * dur_ms, sel_ms);
                    ui.painter().text(Pos2::new((xa + 8.0).min(wf.right() - 180.0), wf.bottom() - 13.0), Align2::LEFT_CENTER, slbl, FontId::new(11.5, th::semibold()), CONTENT1);
                }
            }

            // Live hover crosshair + ms readout
            if resp.hovered() {
                if let Some(p) = hover_pos {
                    if wf.contains(p) {
                        ui.painter().line_segment([Pos2::new(p.x, wf.top()), Pos2::new(p.x, wf.bottom())], Stroke::new(1.0, Color32::from_white_alpha(65)));
                        let t = v0 + ((p.x - wf.left()) / wf.width()) * span;
                        let fi = ((t * frames as f32).floor() as usize).min(frames - 1);
                        let amp = (0..ch).map(|c| data.samples[fi * ch + c].abs()).fold(0.0f32, f32::max);
                        let lbl = format!("{:.1} ms · {}", t * dur_ms, peak_db(amp));
                        let tx = if p.x + 125.0 < wf.right() { p.x + 6.0 } else { p.x - 122.0 };
                        ui.painter().text(Pos2::new(tx, wf.top() + 12.0), Align2::LEFT_CENTER, lbl, FontId::new(11.0, th::light()), CONTENT2);
                    }
                }
            }
        }

        // Right-side peak meter
        ui.painter().rect_filled(meter_r, CornerRadius::same(4), Color32::from_rgb(0x13, 0x11, 0x19));
        ui.painter().rect_stroke(meter_r, CornerRadius::same(4), Stroke::new(1.0, Color32::from_white_alpha(16)), StrokeKind::Inside);
        let pk = wave_cache.peak.clamp(0.0, 1.0);
        let rms = 10.0f32.powf((wave_cache.rms_db / 20.0).clamp(-3.0, 0.0));
        let inner_m = meter_r.shrink(3.0);
        let pk_h = inner_m.height() * pk;
        let pk_col = if pk > 0.98 { Color32::from_rgb(0xff, 0x55, 0x66) } else if pk > 0.78 { Color32::from_rgb(0xff, 0xbb, 0x44) } else { Color32::from_rgb(0x55, 0xd6, 0x8a) };
        if pk_h > 1.0 {
            ui.painter().rect_filled(Rect::from_min_max(Pos2::new(inner_m.left(), inner_m.bottom() - pk_h), inner_m.max), CornerRadius::same(2), pk_col.gamma_multiply(0.55));
        }
        let rms_h = inner_m.height() * rms.min(1.0);
        if rms_h > 1.0 {
            ui.painter().rect_filled(Rect::from_min_max(Pos2::new(inner_m.left(), inner_m.bottom() - rms_h), inner_m.max), CornerRadius::same(2), pk_col);
        }
        ui.interact(meter_r, ui.scope_id().with("snd-meter"), Sense::hover()).on_hover_text(format!("Peak: {}\nRMS: {:.1} dB", peak_db(pk), data.rms_db()));

        // Mini overview scrollbar when zoomed in
        if zoomed {
            let ov = Rect::from_min_size(Pos2::new(wf.left(), wf.bottom() + 6.0), Vec2::new(wf.width(), overview_h));
            ui.painter().rect_filled(ov, CornerRadius::same(4), Color32::from_rgb(0x13, 0x11, 0x19));
            ui.painter().rect_stroke(ov, CornerRadius::same(4), Stroke::new(1.0, Color32::from_white_alpha(16)), StrokeKind::Inside);
            if frames > 0 {
                let cols = (ov.width().floor() as usize).clamp(1, 400);
                let my = ov.center().y;
                let hh = ov.height() * 0.4;
                for c in 0..cols {
                    let f0 = c * frames / cols;
                    let f1 = ((c + 1) * frames / cols).max(f0 + 1).min(frames);
                    let mut pkc = 0.0f32;
                    for f in f0..f1 {
                        pkc = pkc.max(data.samples[f * ch].abs());
                    }
                    let x = ov.left() + (c as f32 + 0.5) * (ov.width() / cols as f32);
                    ui.painter().line_segment([Pos2::new(x, my - pkc * hh), Pos2::new(x, my + pkc * hh)], Stroke::new(1.0, Color32::from_white_alpha(65)));
                }
            }
            let win_r = Rect::from_min_max(Pos2::new(ov.left() + v0 * ov.width(), ov.top() + 1.0), Pos2::new(ov.left() + v1 * ov.width(), ov.bottom() - 1.0));
            ui.painter().rect_filled(win_r, CornerRadius::same(3), Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 65));
            ui.painter().rect_stroke(win_r, CornerRadius::same(3), Stroke::new(1.0, HIGHLIGHT1), StrokeKind::Inside);
            let oresp = ui.interact(ov, ui.scope_id().with("snd-ov"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Grab);
            if oresp.dragged() {
                ed.sounds.pan_by(oresp.drag_delta().x / ov.width());
            } else if oresp.clicked() {
                if let Some(p) = oresp.interact_pointer_pos() {
                    let center = ((p.x - ov.left()) / ov.width()).clamp(0.0, 1.0);
                    let half = 0.5 * (ed.sounds.view_end - ed.sounds.view_start);
                    let s = (center - half).clamp(0.0, (1.0 - 2.0 * half).max(0.0));
                    ed.sounds.view_start = s;
                    ed.sounds.view_end = (s + 2.0 * half).min(1.0);
                }
            }
        }
    }

    // --- Clean 3-tab Processing Dock (Dynamics & Trim | EQ & Pitch | Layer & Mix)
    let tab_bar = Rect::from_min_size(fx_stage.min, Vec2::new(fx_stage.width(), 36.0));
    ui.painter().line_segment([tab_bar.left_bottom(), tab_bar.right_bottom()], Stroke::new(1.0, Color32::from_white_alpha(12)));
    let mut tx = tab_bar.left() + 16.0;
    for (tab, label, w) in [(FxTab::Dynamics, "Dynamics & Trim", 128.0), (FxTab::EqPitch, "EQ & Pitch", 94.0), (FxTab::Layer, "Layer & Mix", 98.0)] {
        let r = Rect::from_min_size(Pos2::new(tx, tab_bar.top() + 5.0), Vec2::new(w, 26.0));
        if th::pill(ui, r, &format!("snd-tab-{label}"), label, ed.sounds.fx_tab == tab, true, "") {
            ed.sounds.fx_tab = tab;
        }
        tx += w + 6.0;
    }

    let dock_body = Rect::from_min_max(Pos2::new(fx_stage.left() + 14.0, tab_bar.bottom() + 6.0), Pos2::new(fx_stage.right() - 14.0, fx_stage.bottom() - 4.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(dock_body), |ui| {
        egui::ScrollArea::vertical().id_salt(("snd-fx-scroll", ed.sounds.fx_tab as u8)).auto_shrink([false, false]).show(ui, |ui| {
        let col_w = ((ui.available_width() - 28.0) * 0.5).max(200.0);
        match ed.sounds.fx_tab {
            FxTab::Dynamics => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(20.0, 0.0);
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                        let g_txt = format!("{:+.1} dB", ed.sounds.fx_gain_db);
                        th::value_slider_def(ui, "snd-gain", "Gain", &g_txt, &mut ed.sounds.fx_gain_db, (-18.0, 18.0), (-24.0, 24.0), 0.5, 1.0, Some(0.0));
                        let p_txt = format!("{:.0}%", ed.sounds.fx_punch * 100.0);
                        th::value_slider_def(ui, "snd-punch", "Attack punch", &p_txt, &mut ed.sounds.fx_punch, (0.0, 1.0), (0.0, 1.0), 0.05, 100.0, Some(0.0));
                        let d_txt = format!("{:.0}%", ed.sounds.fx_decay * 100.0);
                        th::tipped(ui, "Smooth exponential decay envelope that tightens ringing tails without hard cuts.", |ui| {
                            th::value_slider_def(ui, "snd-decay", "Tail tightness", &d_txt, &mut ed.sounds.fx_decay, (0.0, 1.0), (0.0, 1.0), 0.02, 100.0, Some(0.0))
                        });
                        let c_txt = format!("{:.1} dB", ed.sounds.fx_clip_db);
                        th::value_slider_def(ui, "snd-clip", "Soft limiter", &c_txt, &mut ed.sounds.fx_clip_db, (0.0, 18.0), (0.0, 18.0), 0.5, 1.0, Some(0.0));
                        let any_dyn = ed.sounds.fx_gain_db.abs() > 0.05 || ed.sounds.fx_punch > 0.01 || ed.sounds.fx_decay > 0.01 || ed.sounds.fx_clip_db > 0.1;
                        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
                        let bw = (row.width() - 24.0 - 12.0) / 3.0;
                        let b1 = Rect::from_min_size(Pos2::new(row.left() + 12.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        let b2 = Rect::from_min_size(Pos2::new(b1.right() + 6.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        let b3 = Rect::from_min_size(Pos2::new(b2.right() + 6.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        if th::pill(ui, b1, "snd-prev-dyn", "Preview", false, any_dyn, "Hear Gain, Punch, Tail tightness, and Limiter without modifying the buffer") && any_dyn {
                            if let Some(mut tmp) = ed.sounds.data.clone() {
                                ed.sounds.apply_dynamics_to(&mut tmp);
                                ed.sounds.play_data(&tmp, vol, true);
                            }
                        }
                        if th::pill(ui, b2, "snd-app-dyn", "Apply", any_dyn, any_dyn, "Commit Gain, Punch, Tail tightness, and Limiter (Undoable)") && any_dyn {
                            ed.sounds.push_undo();
                            if let Some(mut d) = ed.sounds.data.take() {
                                ed.sounds.apply_dynamics_to(&mut d);
                                ed.sounds.data = Some(d);
                                ed.sounds.dirty = true;
                            }
                            ed.sounds.fx_gain_db = 0.0;
                            ed.sounds.fx_punch = 0.0;
                            ed.sounds.fx_decay = 0.0;
                            ed.sounds.fx_clip_db = 0.0;
                            play_all = true;
                        }
                        if th::pill(ui, b3, "snd-clr-dyn", "Clear", false, any_dyn, "Reset sliders to 0") && any_dyn {
                            ed.sounds.fx_gain_db = 0.0;
                            ed.sounds.fx_punch = 0.0;
                            ed.sounds.fx_decay = 0.0;
                            ed.sounds.fx_clip_db = 0.0;
                        }
                    });
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                        let n_txt = format!("{:.1} dB", ed.sounds.fx_norm_db);
                        th::value_slider_def(ui, "snd-norm-t", "Normalize target", &n_txt, &mut ed.sounds.fx_norm_db, (-12.0, 0.0), (-24.0, 0.0), 0.5, 1.0, Some(-1.0));
                        let fi_txt = format!("{:.0} ms", ed.sounds.fx_fade_in_ms);
                        th::value_slider_def(ui, "snd-fin-ms", "Fade in", &fi_txt, &mut ed.sounds.fx_fade_in_ms, (1.0, 50.0), (0.5, 250.0), 1.0, 1.0, Some(5.0));
                        let fo_txt = format!("{:.0} ms", ed.sounds.fx_fade_out_ms);
                        th::value_slider_def(ui, "snd-fout-ms", "Fade out", &fo_txt, &mut ed.sounds.fx_fade_out_ms, (1.0, 100.0), (0.5, 500.0), 1.0, 1.0, Some(15.0));
                        let is_stereo = ed.sounds.data.as_ref().is_some_and(|d| d.channels > 1);
                        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
                        let bw = (row.width() - 24.0 - 30.0) / 6.0;
                        let r1 = Rect::from_min_size(Pos2::new(row.left() + 12.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        let r2 = Rect::from_min_size(Pos2::new(r1.right() + 6.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        let r3 = Rect::from_min_size(Pos2::new(r2.right() + 6.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        let r4 = Rect::from_min_size(Pos2::new(r3.right() + 6.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        let r5 = Rect::from_min_size(Pos2::new(r4.right() + 6.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        let r6 = Rect::from_min_size(Pos2::new(r5.right() + 6.0, row.top() + 3.0), Vec2::new(bw, 26.0));
                        if th::pill(ui, r1, "snd-do-norm", "Norm", false, true, "Normalize peak to target dBFS") {
                            let target = 10.0f32.powf(ed.sounds.fx_norm_db / 20.0);
                            ed.sounds.push_undo();
                            if ed.sounds.data.as_mut().is_some_and(|d| d.normalize(target)) {
                                ed.sounds.dirty = true;
                            } else {
                                ed.sounds.undo.pop();
                            }
                            play_all = true;
                        }
                        if th::pill(ui, r2, "snd-do-fin", "Fade in", false, true, "Apply fade-in at start") {
                            let ms = ed.sounds.fx_fade_in_ms;
                            ed.sounds.push_undo();
                            if let Some(d) = &mut ed.sounds.data { d.fade_in(ms); ed.sounds.dirty = true; }
                            play_all = true;
                        }
                        if th::pill(ui, r3, "snd-do-fout", "Fade out", false, true, "Apply fade-out at end") {
                            let ms = ed.sounds.fx_fade_out_ms;
                            ed.sounds.push_undo();
                            if let Some(d) = &mut ed.sounds.data { d.fade_out(ms); ed.sounds.dirty = true; }
                            play_all = true;
                        }
                        if th::pill(ui, r4, "snd-dc", "DC fix", false, true, "Remove DC offset") {
                            ed.sounds.push_undo();
                            if let Some(d) = &mut ed.sounds.data { d.remove_dc_offset(); ed.sounds.dirty = true; }
                            play_all = true;
                        }
                        if th::pill(ui, r5, "snd-rev", "Reverse", false, true, "Reverse waveform") {
                            ed.sounds.push_undo();
                            if let Some(d) = &mut ed.sounds.data { d.reverse(); ed.sounds.dirty = true; }
                            play_all = true;
                        }
                        if th::pill(ui, r6, "snd-mono", "Mono", false, is_stereo, if is_stereo { "Convert stereo sample to mono (smaller WAV, clean positional panning)" } else { "Already mono" }) && is_stereo {
                            ed.sounds.push_undo();
                            if ed.sounds.data.as_mut().is_some_and(|d| d.to_mono()) {
                                ed.sounds.dirty = true;
                            } else {
                                ed.sounds.undo.pop();
                            }
                            play_all = true;
                        }
                    });
                });
            }
            FxTab::EqPitch => {
                let total_w = ui.available_width().max(420.0);
                let eq_w = ((total_w - 20.0) * 0.60).max(260.0);
                let side_w = (total_w - eq_w - 20.0).max(180.0);
                let sr = ed.sounds.data.as_ref().map_or(44100, |d| d.rate);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(16.0, 0.0);
                    // Left: Elgato-style interactive 6-band parametric EQ graph + 1-click presets
                    ui.vertical(|ui| {
                        ui.set_width(eq_w);
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, 4.0);
                        // Compact preset row
                        let (prow, _) = ui.allocate_exact_size(Vec2::new(eq_w, 24.0), Sense::hover());
                        let presets: [(&str, &str); 5] = [
                            ("Flat", "Reset all EQ bands flat"),
                            ("Crisp", "Tighten lows and add crisp 3.5 kHz + air sparkle"),
                            ("Warm", "Boost low body and soften harsh highs"),
                            ("Soft", "Smooth tap with rolled-off highs"),
                            ("De-harsh", "Tame 3 to 6 kHz bite while keeping clarity"),
                        ];
                        let mut px = prow.left();
                        for (idx, (lbl, tip)) in presets.iter().enumerate() {
                            let pw = (lbl.len() as f32 * 7.5 + 16.0).max(46.0);
                            if px + pw <= prow.right() {
                                let pr = Rect::from_min_size(Pos2::new(px, prow.top()), Vec2::new(pw, 22.0));
                                if th::pill(ui, pr, &format!("snd-eq-p-{idx}"), lbl, false, true, tip) {
                                    ed.sounds.fx_eq = eq_preset(idx);
                                }
                                px += pw + 5.0;
                            }
                        }
                        draw_eq_graph(ui, &mut ed.sounds.fx_eq, &mut ed.sounds.fx_eq_sel, &mut ed.sounds.eq_curve_cache, sr, eq_w, 168.0);
                        // Selected band readout + quick Q / On-Off controls
                        let sel = ed.sounds.fx_eq_sel.min(ed.sounds.fx_eq.len() - 1);
                        let b = ed.sounds.fx_eq[sel];
                        let bname = ["High-Pass", "Low Shelf", "Low-Mid", "High-Mid", "High Shelf", "Low-Pass"][sel];
                        let ftxt = if b.freq >= 1000.0 { format!("{:.2} kHz", b.freq / 1000.0) } else { format!("{:.0} Hz", b.freq) };
                        let info = match b.kind {
                            EqKind::HighPass | EqKind::LowPass => format!("{bname} · {ftxt} · {}", if b.enabled { "On" } else { "Off" }),
                            _ => format!("{bname} · {ftxt} · {:+.1} dB · Q {:.2} (wheel: Q, dbl-click: reset)", b.gain_db, b.q),
                        };
                        let (ir, _) = ui.allocate_exact_size(Vec2::new(eq_w, 24.0), Sense::hover());
                        let is_cut = matches!(b.kind, EqKind::HighPass | EqKind::LowPass);
                        let text_w = if is_cut { ir.width() - 64.0 } else { ir.width() };
                        let shown = th::fit_text(ui.painter(), &info, &FontId::new(12.0, th::light()), text_w.max(40.0));
                        ui.painter().text(Pos2::new(ir.left() + 2.0, ir.center().y), Align2::LEFT_CENTER, shown, FontId::new(12.0, th::light()), LIGHT3);
                        if is_cut {
                            let tr = Rect::from_min_size(Pos2::new(ir.right() - 56.0, ir.top() + 1.0), Vec2::new(56.0, 22.0));
                            if th::pill(ui, tr, "snd-eq-cut-on", if b.enabled { "On" } else { "Off" }, b.enabled, true, "Enable or bypass this filter band") {
                                ed.sounds.fx_eq[sel].enabled = !ed.sounds.fx_eq[sel].enabled;
                            }
                        }
                    });
                    // Right: Pitch / speed + Keep length + High-Pass / Low-Pass quick toggles + Preview / Apply / Clear
                    ui.vertical(|ui| {
                        ui.set_width(side_w);
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                        let st = ed.sounds.fx_semitones;
                        let st_txt = format!("{st:+.1} st · {:.2}x", 2.0f32.powf(st / 12.0));
                        th::tipped(ui, "Shift pitch in semitones (0.1 st = 10 cents; 12 st = 1 octave). Hold Shift while dragging for fine tuning.", |ui| {
                            th::value_slider_def(ui, "snd-st", "Pitch", &st_txt, &mut ed.sounds.fx_semitones, (-12.0, 12.0), (-24.0, 24.0), 0.1, 1.0, Some(0.0))
                        });
                        th::tipped(ui, "Keep original sample duration using WSOLA time-stretching (best for tonal sounds like spinnerbonus or combobreak). Off uses pure varispeed for sharpest drum attacks.", |ui| {
                            th::switch_row(ui, "snd-keep-len", "Keep length", &mut ed.sounds.fx_keep_length)
                        });
                        // Quick HP / LP cut toggles synced with bands 0 and 5
                        let (crow, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
                        let cw = (crow.width() - 24.0 - 6.0) * 0.5;
                        let hp_r = Rect::from_min_size(Pos2::new(crow.left() + 12.0, crow.top() + 2.0), Vec2::new(cw, 26.0));
                        let lp_r = Rect::from_min_size(Pos2::new(hp_r.right() + 6.0, crow.top() + 2.0), Vec2::new(cw, 26.0));
                        let hp_lbl = if ed.sounds.fx_eq[0].enabled { format!("HP {:.0} Hz", ed.sounds.fx_eq[0].freq) } else { "High-pass".into() };
                        let lp_lbl = if ed.sounds.fx_eq[5].enabled { format!("LP {:.1}k", ed.sounds.fx_eq[5].freq / 1000.0) } else { "Low-pass".into() };
                        if th::pill(ui, hp_r, "snd-hp-tog", &hp_lbl, ed.sounds.fx_eq[0].enabled, true, "Toggle High-Pass cut (drag blue node on curve to move cutoff)") {
                            ed.sounds.fx_eq[0].enabled = !ed.sounds.fx_eq[0].enabled;
                            ed.sounds.fx_eq_sel = 0;
                        }
                        if th::pill(ui, lp_r, "snd-lp-tog", &lp_lbl, ed.sounds.fx_eq[5].enabled, true, "Toggle Low-Pass cut (drag pink node on curve to tame harsh highs)") {
                            ed.sounds.fx_eq[5].enabled = !ed.sounds.fx_eq[5].enabled;
                            ed.sounds.fx_eq_sel = 5;
                        }
                        let any_eq = ed.sounds.eq_active() || ed.sounds.fx_semitones.abs() > 0.02;
                        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
                        let bw = (row.width() - 24.0 - 12.0) / 3.0;
                        let b1 = Rect::from_min_size(Pos2::new(row.left() + 12.0, row.top() + 4.0), Vec2::new(bw, 26.0));
                        let b2 = Rect::from_min_size(Pos2::new(b1.right() + 6.0, row.top() + 4.0), Vec2::new(bw, 26.0));
                        let b3 = Rect::from_min_size(Pos2::new(b2.right() + 6.0, row.top() + 4.0), Vec2::new(bw, 26.0));
                        if th::pill(ui, b1, "snd-prev-eq", "Preview", false, any_eq, "Hear EQ and Pitch without modifying the buffer") && any_eq {
                            if let Some(mut tmp) = ed.sounds.data.clone() {
                                ed.sounds.apply_eq_pitch_to(&mut tmp);
                                ed.sounds.play_data(&tmp, vol, true);
                            }
                        }
                        if th::pill(ui, b2, "snd-app-eq", "Apply", any_eq, any_eq, "Commit EQ and Pitch (Undoable)") && any_eq {
                            ed.sounds.push_undo();
                            if let Some(mut d) = ed.sounds.data.take() {
                                ed.sounds.apply_eq_pitch_to(&mut d);
                                ed.sounds.data = Some(d);
                                ed.sounds.dirty = true;
                            }
                            ed.sounds.fx_eq = default_eq_bands();
                            ed.sounds.fx_semitones = 0.0;
                            play_all = true;
                        }
                        if th::pill(ui, b3, "snd-clr-eq", "Clear", false, any_eq, "Reset EQ curve and Pitch") && any_eq {
                            ed.sounds.fx_eq = default_eq_bands();
                            ed.sounds.fx_semitones = 0.0;
                        }
                    });
                });
            }
            FxTab::Layer => {
                if ed.sounds.list.len() <= 1 {
                    th::note(ui, "Open a skin with multiple sounds to layer one sound onto another.");
                } else {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(20.0, 0.0);
                        ui.vertical(|ui| {
                            ui.set_width(col_w);
                            ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                            let names: Vec<String> = ed.sounds.list.iter().map(|e| e.name.clone()).collect();
                            let cur_name = names.get(ed.sounds.layer_idx).cloned().unwrap_or_default();
                            if let Some(i) = th::dropdown_row(ui, "snd-layer-pick", "Layer sound", &cur_name, &names) {
                                ed.sounds.layer_idx = i;
                            }
                            let m_txt = format!("{:.0}%", ed.sounds.layer_mix * 100.0);
                            th::value_slider_def(ui, "snd-layer-mix", "Layer mix", &m_txt, &mut ed.sounds.layer_mix, (0.05, 1.0), (0.05, 1.0), 0.05, 100.0, Some(0.5));
                        });
                        ui.vertical(|ui| {
                            ui.set_width(col_w);
                            ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                            let d_txt = format!("{:+.1} ms", ed.sounds.layer_delay_ms);
                            th::value_slider_def(ui, "snd-layer-delay", "Layer timing", &d_txt, &mut ed.sounds.layer_delay_ms, (-20.0, 20.0), (-50.0, 50.0), 0.5, 1.0, Some(0.0));
                            let p_st = ed.sounds.layer_semitones;
                            let p_txt = format!("{p_st:+.1} st · {:.2}x", 2.0f32.powf(p_st / 12.0));
                            th::value_slider_def(ui, "snd-layer-st", "Layer pitch", &p_txt, &mut ed.sounds.layer_semitones, (-12.0, 12.0), (-24.0, 24.0), 0.1, 1.0, Some(0.0));
                            let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
                            let bw = (row.width() - 24.0 - 6.0) * 0.5;
                            let b1 = Rect::from_min_size(Pos2::new(row.left() + 12.0, row.top() + 4.0), Vec2::new(bw, 26.0));
                            let b2 = Rect::from_min_size(Pos2::new(b1.right() + 6.0, row.top() + 4.0), Vec2::new(bw, 26.0));
                            if th::pill(ui, b1, "snd-prev-lay", "Preview mix", false, true, "Hear the layered sound before committing") {
                                if let (Some(other_p), Some(mut tmp)) = (ed.sounds.list.get(ed.sounds.layer_idx).map(|e| e.path.clone()), ed.sounds.data.clone()) {
                                    if let Ok(other) = SoundData::decode(&other_p) {
                                        let ratio = 2.0f32.powf(ed.sounds.layer_semitones / 12.0);
                                        tmp.mix_layer_ex(&other, ed.sounds.layer_mix, ed.sounds.layer_delay_ms, ratio);
                                        ed.sounds.play_data(&tmp, vol, false);
                                    }
                                }
                            }
                            if th::pill(ui, b2, "snd-app-lay", "Commit layer", true, true, "Blend the chosen sound onto the current buffer (Undoable)") {
                                if let Some(other_p) = ed.sounds.list.get(ed.sounds.layer_idx).map(|e| e.path.clone()) {
                                    match SoundData::decode(&other_p) {
                                        Ok(other) => {
                                            let (mix, dms, ratio) = (ed.sounds.layer_mix, ed.sounds.layer_delay_ms, 2.0f32.powf(ed.sounds.layer_semitones / 12.0));
                                            ed.sounds.push_undo();
                                            if let Some(d) = &mut ed.sounds.data {
                                                d.mix_layer_ex(&other, mix, dms, ratio);
                                                ed.sounds.dirty = true;
                                            }
                                            play_all = true;
                                        }
                                        Err(e) => *h.status = format!("Could not decode layer sound: {e}"),
                                    }
                                }
                            }
                        });
                    });
                }
            }
        }
        ui.add_space(6.0);
        });
    });

    // Bottom status strip
    let data = ed.sounds.data.as_ref().unwrap();
    ui.painter().rect_filled(status_bar, 0.0, BACKGROUND5);
    ui.painter().line_segment([status_bar.left_top(), status_bar.right_top()], Stroke::new(1.0, Color32::from_white_alpha(12)));
    let name = ed.sounds.selected.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let ch_lbl = if data.channels == 1 { "mono" } else if data.channels == 2 { "stereo" } else { "multi" };
    let info = format!(
        "{name}{}   {} Hz · {ch_lbl} · {:.1} ms · Peak {} · RMS {:.1} dB · Leading silence {:.1} ms",
        if ed.sounds.dirty { " *" } else { "" },
        data.rate,
        data.duration_ms(),
        peak_db(data.peak()),
        data.rms_db(),
        data.leading_silence_ms()
    );
    ui.painter().text(Pos2::new(status_bar.left() + 14.0, status_bar.center().y), Align2::LEFT_CENTER, info, FontId::new(12.5, FontFamily::Proportional), CONTENT2);
    ui.painter().text(Pos2::new(status_bar.right() - 14.0, status_bar.center().y), Align2::RIGHT_CENTER, "Drag: select · Wheel: zoom · Right-drag: pan · Space: play", FontId::new(11.5, th::light()), Color32::from_white_alpha(90));

    if play_all {
        ed.sounds.play_current(vol, false);
    } else if play_sel {
        ed.sounds.play_current(vol, true);
    }
}

/// Quick hitsound-tailored parametric EQ presets (Elgato-style starting points).
fn eq_preset(idx: usize) -> [EqBand; 6] {
    let mut b = default_eq_bands();
    match idx {
        1 => {
            // Crisp click: high-pass rumble, tighten mud, lift click attack & air
            b[0].enabled = true;
            b[0].freq = 90.0;
            b[2].freq = 420.0;
            b[2].gain_db = -3.0;
            b[3].freq = 3400.0;
            b[3].gain_db = 4.5;
            b[4].freq = 8000.0;
            b[4].gain_db = 3.0;
        }
        2 => {
            // Warm thump: low shelf warmth, gentle upper-mid dip
            b[1].freq = 150.0;
            b[1].gain_db = 4.5;
            b[3].freq = 3200.0;
            b[3].gain_db = -2.5;
            b[4].freq = 7500.0;
            b[4].gain_db = -2.0;
        }
        3 => {
            // Soft tap: rolled-off top end, smooth body
            b[1].freq = 180.0;
            b[1].gain_db = 2.0;
            b[4].freq = 5000.0;
            b[4].gain_db = -5.0;
            b[5].enabled = true;
            b[5].freq = 8500.0;
        }
        4 => {
            // De-harsh: scoop harsh 3.8 kHz resonance without dulling air
            b[3].freq = 3800.0;
            b[3].gain_db = -5.5;
            b[3].q = 2.2;
            b[4].freq = 9000.0;
            b[4].gain_db = 1.5;
        }
        _ => {}
    }
    b
}

/// Interactive Elgato Wave Link-style parametric EQ curve graph on a logarithmic 20 Hz..20 kHz axis.
fn draw_eq_graph(ui: &mut Ui, bands: &mut [EqBand; 6], selected: &mut usize, curve_cache: &mut Option<([EqBand; 6], u32, Vec<f32>)>, sr: u32, width: f32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(0x13, 0x11, 0x19));
    p.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, Color32::from_white_alpha(20)), StrokeKind::Inside);

    let plot = Rect::from_min_max(rect.min + Vec2::new(34.0, 10.0), rect.max - Vec2::new(10.0, 20.0));
    if plot.width() < 40.0 || plot.height() < 40.0 {
        return;
    }
    const F_MIN: f32 = 20.0;
    const F_MAX: f32 = 20000.0;
    const DB_MAX: f32 = 15.0;
    let log_min = F_MIN.ln();
    let log_span = F_MAX.ln() - log_min;
    let freq_to_x = |hz: f32| plot.left() + ((hz.clamp(F_MIN, F_MAX).ln() - log_min) / log_span) * plot.width();
    let x_to_freq = |x: f32| (log_min + ((x - plot.left()) / plot.width()).clamp(0.0, 1.0) * log_span).exp();
    let db_to_y = |db: f32| plot.center().y - (db.clamp(-DB_MAX, DB_MAX) / DB_MAX) * (plot.height() * 0.5);
    let y_to_db = |y: f32| (((plot.center().y - y) / (plot.height() * 0.5)) * DB_MAX).clamp(-DB_MAX, DB_MAX);

    // Frequency grid lines + labels
    let grid_f = FontId::new(11.0, th::light());
    for &(hz, lbl) in &[(50.0, "50"), (100.0, "100"), (250.0, "250"), (500.0, "500"), (1000.0, "1k"), (2000.0, "2k"), (4000.0, "4k"), (8000.0, "8k"), (16000.0, "16k")] {
        let x = freq_to_x(hz);
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0, Color32::from_white_alpha(12)));
        p.text(Pos2::new(x, plot.bottom() + 9.0), Align2::CENTER_CENTER, lbl, grid_f.clone(), LIGHT3);
    }
    // dB grid lines + labels
    for &db in &[-12.0f32, -6.0, 0.0, 6.0, 12.0] {
        let y = db_to_y(db);
        let alpha = if db.abs() < 0.1 { 38 } else { 12 };
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(alpha)));
        let lbl = if db > 0.0 { format!("+{db:.0}") } else { format!("{db:.0}") };
        p.text(Pos2::new(plot.left() - 6.0, y), Align2::RIGHT_CENTER, lbl, grid_f.clone(), LIGHT3);
    }

    // Cached composite magnitude curve + single batched Mesh fill (zero trig or 96-mesh churn at 480-1000 Hz)
    let steps = 96usize;
    let y0 = db_to_y(0.0);
    let need_recalc = curve_cache.as_ref().is_none_or(|(cb, csr, _)| cb != bands || *csr != sr);
    if need_recalc {
        let mut dbs = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let u = i as f32 / steps as f32;
            let hz = (log_min + u * log_span).exp();
            dbs.push(eq_response_db(bands, hz, sr));
        }
        *curve_cache = Some((*bands, sr, dbs));
    }
    let dbs = &curve_cache.as_ref().unwrap().2;
    let mut curve_pts = Vec::with_capacity(steps + 1);
    for (i, &db) in dbs.iter().enumerate() {
        let u = i as f32 / steps as f32;
        curve_pts.push(Pos2::new(plot.left() + u * plot.width(), db_to_y(db)));
    }
    let fill_col = Color32::from_rgba_unmultiplied(HIGHLIGHT1.r(), HIGHLIGHT1.g(), HIGHLIGHT1.b(), 36);
    let mut mesh = egui::Mesh::default();
    for pt in &curve_pts {
        mesh.colored_vertex(*pt, fill_col);
        mesh.colored_vertex(Pos2::new(pt.x, y0), Color32::TRANSPARENT);
    }
    for i in 0..steps {
        let k = (i * 2) as u32;
        mesh.add_triangle(k, k + 2, k + 1);
        mesh.add_triangle(k + 1, k + 2, k + 3);
    }
    p.add(egui::Shape::mesh(mesh));
    p.add(egui::Shape::line(curve_pts, Stroke::new(2.0, HIGHLIGHT1)));

    // 6 draggable band handles
    const COLORS: [Color32; 6] = [
        Color32::from_rgb(0x55, 0xbb, 0xff), // HP
        Color32::from_rgb(0xff, 0x8a, 0x55), // Low Shelf
        Color32::from_rgb(0xff, 0xd1, 0x55), // Low-Mid Bell
        Color32::from_rgb(0x55, 0xe6, 0xa5), // High-Mid Bell
        Color32::from_rgb(0xb4, 0x88, 0xff), // High Shelf
        Color32::from_rgb(0xff, 0x6b, 0xa8), // LP
    ];
    const TAGS: [&str; 6] = ["HP", "1", "2", "3", "4", "LP"];
    const FREQ_BOUNDS: [(f32, f32); 6] = [
        (25.0, 1200.0),
        (40.0, 600.0),
        (120.0, 2500.0),
        (600.0, 9000.0),
        (2000.0, 18000.0),
        (1500.0, 18000.0),
    ];

    for i in 0..6 {
        let b = bands[i];
        let is_cut = matches!(b.kind, EqKind::HighPass | EqKind::LowPass);
        let hx = freq_to_x(b.freq);
        let hy = if is_cut { y0 } else { db_to_y(b.gain_db) };
        let center = Pos2::new(hx, hy);
        let hit = Rect::from_center_size(center, Vec2::splat(24.0));
        let resp = ui.interact(hit, ui.scope_id().with(("eq-node", i)), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Grab);
        if resp.clicked() || resp.drag_started() {
            *selected = i;
        }
        if resp.double_clicked() {
            if is_cut {
                bands[i].enabled = !bands[i].enabled;
            } else {
                bands[i].gain_db = 0.0;
            }
        }
        if resp.dragged() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let (f_lo, f_hi) = FREQ_BOUNDS[i];
                bands[i].freq = x_to_freq(pos.x).clamp(f_lo, f_hi);
                if is_cut {
                    bands[i].enabled = true;
                } else {
                    bands[i].gain_db = (y_to_db(pos.y) * 2.0).round() / 2.0;
                    bands[i].enabled = true;
                }
            }
        }
        if resp.hovered() && !is_cut {
            let (_, dy) = wheel_notches(ui);
            if dy.abs() > 0.01 {
                bands[i].q = (bands[i].q * 1.12f32.powf(dy)).clamp(0.4, 6.0);
            }
        }
        let active = bands[i].enabled;
        let col = if active { COLORS[i] } else { LIGHT3.gamma_multiply(0.55) };
        let is_sel = *selected == i;
        let rad = if resp.hovered() || resp.dragged() || is_sel { 11.0 } else { 9.5 };
        if is_sel {
            p.circle_stroke(center, rad + 2.5, Stroke::new(1.5, CONTENT1.gamma_multiply(0.75)));
        }
        p.circle_filled(center, rad, BACKGROUND6);
        p.circle_stroke(center, rad, Stroke::new(2.0, col));
        p.text(center, Align2::CENTER_CENTER, TAGS[i], FontId::new(10.5, th::semibold()), if active { CONTENT1 } else { LIGHT3 });
        let f_label = if bands[i].freq >= 1000.0 { format!("{:.2} kHz", bands[i].freq / 1000.0) } else { format!("{:.0} Hz", bands[i].freq) };
        let tip = if is_cut {
            format!("{} ({}) · drag horizontally, double-click to toggle", TAGS[i], f_label)
        } else {
            format!("Band {} ({f_label}, {:+.1} dB, Q {:.2}) · drag to tune, wheel for Q, double-click to reset", TAGS[i], bands[i].gain_db, bands[i].q)
        };
        let resp = resp.on_hover_text(tip);
        th::control(ui, &resp, hit, 12, th::named(egui::Role::Slider, true, format!("EQ band {}", TAGS[i])));
    }
}
