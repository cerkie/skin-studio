//! The skin editor: open a skin (a folder or an .osk) or a single picture, pick an asset, edit it with a list of edits (resize without
//! ringing, flip, rotate, crop, colour, blur, sharpen, deband...), see it before and after, and save it back.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use egui::{Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, Ui, Vec2};
use engine::edit::{self, Fill, Grain, Op, Resample};
use engine::restore::{AntiAlias, Dehalo, Denoise, DenoiseKind, LumaScale, Mask, Target};
use engine::img::Img;

use crate::studio::{Host, How, Msg, PickKind};
use crate::theme::pal::*;
use crate::theme::{self as th, Kind};

mod files;
mod toolbar;
mod panel;
mod edits;
mod pages;
mod op_controls;
mod canvas;

pub use files::*;
pub use toolbar::*;
pub use panel::*;
pub use edits::*;
use pages::*;
use op_controls::*;
use canvas::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod frame_timing;

/// One picture of a skin.
pub struct AssetFile {
    pub name: String,
    pub path: PathBuf,
    pub size: Option<(u32, u32)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Bg {
    Grey,
    Dark,
    Light,
    Check,
}

/// The pages of the panel on the left (as the Followpoints tab has its own), so that nothing needs a long scroll.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SkinPage {
    Elements,
    Create,
    Edits,
    Sounds,
    Scan,
    Ini,
    Output,
    Mix,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Show {
    After,
    Before,
    Split,
}

/// A thumbnail: the picture shrunk to fit a square of `side` pixels (area averaging), as premultiplied RGBA bytes.
pub fn thumbnail(img: &Img, side: usize) -> ([usize; 2], Vec<u8>) {
    let k = (side as f32 / img.w.max(img.h) as f32).min(1.0);
    let (w, h) = (((img.w as f32 * k).round() as usize).max(1), ((img.h as f32 * k).round() as usize).max(1));
    let small = edit::resize(img, w, h, Resample::Smooth);
    ([w, h], small.to_premult_u8())
}

fn boost_rgba(raw_rgba: &[u8]) -> Vec<u8> {
    let lut: [u8; 256] = std::array::from_fn(|i| ((i as f32 / 255.0).powf(0.32) * 255.0).round() as u8);
    let mut out = vec![0u8; raw_rgba.len()];
    for (dst, c) in out.chunks_exact_mut(4).zip(raw_rgba.chunks_exact(4)) {
        let a = lut[c[3] as usize];
        dst[0] = lut[c[0] as usize].min(a);
        dst[1] = lut[c[1] as usize].min(a);
        dst[2] = lut[c[2] as usize].min(a);
        dst[3] = a;
    }
    out
}
pub struct Display {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

pub fn make_display(img: &Img, output: edit::Output) -> Display {
    let shown;
    let src = if img.w.max(img.h) > 4096 {
        let k = 4096.0 / img.w.max(img.h) as f32;
        shown = edit::resize(img, ((img.w as f32 * k).round() as usize).max(1), ((img.h as f32 * k).round() as usize).max(1), Resample::Smooth);
        &shown
    } else {
        img
    };
    // rounded as the saved file is (with the same dither), so that what is seen is what is saved; premultiplied for the screen
    let rgba = edit::to_display_rgba8_with(src, output.dither);
    Display { size: [src.w, src.h], rgba }
}

/// One edit of the stack: the edit, whether it is on (the eye on its card; an edit that is off is passed over), and whether its card
/// is folded to its title line.
#[derive(Clone)]
pub struct Step {
    pub op: Op,
    pub on: bool,
    pub folded: bool,
}

impl Step {
    pub fn new(op: Op) -> Step {
        Step { op, on: true, folded: false }
    }
}

/// What the worker is asked to make: the newest request replaces one that has not been started yet.
struct Job {
    gen: u64,
    src: Arc<Img>,
    steps: Vec<Step>,
    output: edit::Output,
}

/// Action requested from the live in-game preview toolbar inside the skin editor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LiveAction {
    TogglePlay,
    NewMap,
    NextSpinner,
    ToggleHud,
}
pub struct SkinEditor {
    pub dir: Option<PathBuf>,
    pub packed_from: Option<PathBuf>,
    pub files: Vec<AssetFile>,
    pub filter: String,
    /// The sub folders of the skin whose pictures are folded away in the list.
    pub folded: std::collections::HashSet<String>,
    /// The picture being edited, as loaded, the edits, and what they make of it.
    pub current: Option<PathBuf>,
    pub source: Option<Arc<Img>>,
    pub steps: Vec<Step>,
    pub result: Option<Arc<Img>>,
    result_display: Option<Arc<Display>>,
    pub page: SkinPage,
    /// The list of ways to add an edit is open.
    pub add_open: bool,
    /// How the picture is stored when it is saved (everything before that is in 32-bit floating point).
    pub output: edit::Output,
    slot: Arc<std::sync::Mutex<Option<Job>>>,
    running: Arc<std::sync::atomic::AtomicBool>,
    latest: Arc<std::sync::atomic::AtomicU64>,
    /// The size after each edit (the edit's own input is the one before).
    pub dims: Vec<(usize, usize)>,
    pub gen: u64,
    pub busy: bool,
    pub dirty: bool,
    tex: [Option<(usize, TextureHandle)>; 2],
    /// How the picture is shown: screen points per pixel of the picture (0 = fit the window), where it is, what is behind it.
    pub zoom: f32,
    pub pan: Vec2,
    pub bg: Bg,
    pub show: Show,
    pub split: f32,
    pub keep_aspect: bool,
    bufs: HashMap<String, String>,
    /// The edits as they were before each change: Ctrl+Z and Ctrl+Y.
    undo: Vec<Vec<Step>>,
    redo: Vec<Vec<Step>>,
    last_edit: Option<std::time::Instant>,
    /// Small pictures of the files in the list, and which list they are for (a thumbnail of an older list is thrown away).
    thumbs: HashMap<PathBuf, (TextureHandle, [usize; 2])>,
    thumb_gen: u64,
    /// Cached 2×2 repeating checkerboard texture for `Bg::Check` (drawn as 1 quad instead of thousands of rects).
    check_tex: Option<TextureHandle>,
    /// Cached list of backed-up originals `(display_name, backup_path, dest_path)` refreshed on disk events (never per-frame).
    pub backups: Vec<(String, PathBuf, PathBuf)>,
    /// When true, opening a clean picture carries over the current edit stack instead of clearing it.
    pub keep_edits: bool,
    /// Display-only dark-tone / banding amplifier on the canvas (never affects saved files).
    pub boost: bool,
    /// Resample mode used when generating missing `@2x` files from `1x` across a skin.
    pub scale_up_mode: Resample,
    /// Skin-wide artifact scanner state.
    pub scan_running: bool,
    pub scan_report: Option<engine::scan::ScanReport>,
    /// Loaded `skin.ini` editor document for the open skin folder.
    pub ini: crate::skin_ini::SkinIniDoc,
    /// Procedural SDF element creator (`Create` page) and its cached canvas texture.
    pub creator: crate::element_creator::CreatorState,
    creator_tex: Option<(u64, bool, bool, [u8; 3], TextureHandle)>,
    /// Saved reusable filter stacks persisted in `filter-presets.json`.
    pub preset_name: String,
    pub presets: Vec<(String, Vec<Op>)>,
    presets_loaded: bool,
    /// The unsaved edits of the pictures left for another (with their undo, redo, and last rendered preview), so switching pictures never drops work.
    stash: HashMap<PathBuf, (Vec<Step>, Vec<Vec<Step>>, Vec<Vec<Step>>, Option<Arc<Img>>)>,
    /// The files of the skin still being put in its folder (see `Filling`).
    copying: Option<Arc<Filling>>,
    /// Asked for while a page was being drawn (the Skin list: close the skin, or open another): done at the start of the next frame.
    pub close_requested: bool,
    pub open_requested: Option<PathBuf>,
    /// Going between a picture's 1x and @2x keeps it the same size on the screen (`Config::pair_zoom`).
    pub pair_zoom: bool,
    /// Before (and the left of Split) shows the first original of the file, from `.skin-studio-backup`, instead of the file as it
    /// was opened; `original` is that picture, for the file it belongs to.
    pub compare_original: bool,
    original: Option<(PathBuf, Option<Arc<Img>>)>,
    /// There is a last batch, or a last mix, to undo (`.skin-studio-backup/last-batch` and its `.kind`; checked with the backups,
    /// not every frame).
    pub last_batch: bool,
    pub last_mix: bool,
    /// The Mix page: parts of another skin brought into this one, or made into a new skin.
    pub mix: crate::skin_mix::MixState,
    /// The Sounds page: hitsound auditioning, waveform inspection, leading-silence trimming, normalization, WAV export.
    pub sounds: crate::skin_sounds::SoundsState,
    /// The rail's search (of the pages, their settings and the edits): what is typed, whether its box is open, and whether the box
    /// is to take the keyboard.
    pub search: String,
    pub search_open: bool,
    search_focus: bool,
    /// In-game live preview inside the skin editor canvas (shows unsaved edits, skin.ini, Create, Mix live).
    pub live_preview: bool,
    /// Screen-point rect of the live gameplay canvas inside the skin editor when `live_preview` is active.
    pub live_viewport: Option<Rect>,
    /// One-shot transport action triggered from the live preview bar.
    pub live_action: Option<LiveAction>,
}

impl Default for SkinEditor {
    fn default() -> Self {
        SkinEditor { dir: None, packed_from: None, files: vec![], filter: String::new(), folded: Default::default(), current: None, source: None, steps: vec![], result: None, result_display: None, output: edit::Output::default(), page: SkinPage::Elements, add_open: false, slot: Arc::new(std::sync::Mutex::new(None)), running: Arc::new(std::sync::atomic::AtomicBool::new(false)), latest: Arc::new(std::sync::atomic::AtomicU64::new(0)), dims: vec![], gen: 0, busy: false, dirty: false, tex: [None, None], zoom: 0.0, pan: Vec2::ZERO, bg: Bg::Dark, show: Show::After, split: 0.5, keep_aspect: true, bufs: HashMap::new(), undo: vec![], redo: vec![], last_edit: None, thumbs: HashMap::new(), thumb_gen: 0, check_tex: None, backups: vec![], keep_edits: false, boost: false, scale_up_mode: Resample::Crisp, scan_running: false, scan_report: None, ini: Default::default(), creator: Default::default(), creator_tex: None, preset_name: String::new(), presets: vec![], presets_loaded: false, stash: HashMap::new(), copying: None, close_requested: false, open_requested: None, pair_zoom: true, compare_original: false, original: None, last_batch: false, last_mix: false, mix: Default::default(), sounds: Default::default(), search: String::new(), search_open: false, search_focus: false, live_preview: false, live_viewport: None, live_action: None }
    }
}

/// What a list of edits makes of a picture, and the size after each edit.
#[cfg(test)]
pub fn compute(source: &Img, ops: &[Op]) -> (Img, Vec<(usize, usize)>) {
    let src = Arc::new(source.clone());
    let steps: Vec<Step> = ops.iter().cloned().map(Step::new).collect();
    compute_until(&src, &steps, &|| false).unwrap_or_else(|| (source.clone(), vec![]))
}

/// Bounded LRU of intermediate edit-stack results so tweaking a late edit (e.g. Opacity/Tint after Deband) skips rerunning earlier
/// heavy filters. Capped at 150 MB so long stacks on large backgrounds never bloat RAM on low-end machines.
struct PrefixCache {
    src_key: (usize, usize, usize),
    entries: Vec<(Vec<u8>, Arc<Img>, usize)>,
    bytes: usize,
}

const PREFIX_BUDGET: usize = 150 * 1024 * 1024;

static PREFIX_CACHE: std::sync::LazyLock<std::sync::Mutex<PrefixCache>> = std::sync::LazyLock::new(|| {
    std::sync::Mutex::new(PrefixCache { src_key: (0, 0, 0), entries: Vec::new(), bytes: 0 })
});

/// The same, but given up (`None`) between two edits as soon as `stale` says that a newer list of edits is waiting.
fn compute_until(source: &Arc<Img>, steps: &[Step], stale: &dyn Fn() -> bool) -> Option<(Img, Vec<(usize, usize)>)> {
    let src_key = (Arc::as_ptr(source) as usize, source.w, source.h);
    let mut sigs: Vec<Vec<u8>> = Vec::with_capacity(steps.len());
    let mut acc = Vec::new();
    for step in steps {
        if step.on {
            if let Ok(b) = serde_json::to_vec(&step.op) {
                acc.extend_from_slice(&b);
            }
            acc.push(0xff);
        }
        sigs.push(acc.clone());
    }
    // Find the deepest step whose cumulative active-op signature is already cached for this exact source image.
    let mut start_idx = 0usize;
    let mut cur: Option<Img> = None;
    let mut dims = Vec::with_capacity(steps.len());
    {
        let mut cache = PREFIX_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.src_key != src_key {
            cache.src_key = src_key;
            cache.entries.clear();
            cache.bytes = 0;
        }
        for i in (0..steps.len()).rev() {
            if let Some((_, im, _)) = cache.entries.iter().find(|(k, _, _)| *k == sigs[i]) {
                cur = Some((**im).clone());
                start_idx = i + 1;
                break;
            }
        }
        // Recover intermediate dims for cached prefix steps (falling back to source size if any earlier step was evicted).
        for sig in sigs.iter().take(start_idx) {
            let d = cache.entries.iter().find(|(k, _, _)| k == sig).map(|(_, im, _)| (im.w, im.h)).unwrap_or((source.w, source.h));
            dims.push(d);
        }
    }
    let mut cur = cur.unwrap_or_else(|| (**source).clone());
    for i in start_idx..steps.len() {
        if stale() {
            return None;
        }
        if steps[i].on {
            cur = edit::apply(&cur, &steps[i].op);
            // Cache intermediate outputs (skip the final step when there's only 1 step, since nothing follows it).
            let bytes = cur.px.len() * std::mem::size_of::<[f32; 4]>();
            if steps.len() > 1 && bytes <= PREFIX_BUDGET / 2 {
                let mut cache = PREFIX_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                if cache.src_key == src_key && !cache.entries.iter().any(|(k, _, _)| *k == sigs[i]) {
                    while cache.bytes + bytes > PREFIX_BUDGET && !cache.entries.is_empty() {
                        let (_, _, b) = cache.entries.remove(0);
                        cache.bytes = cache.bytes.saturating_sub(b);
                    }
                    cache.bytes += bytes;
                    cache.entries.push((sigs[i].clone(), Arc::new(cur.clone()), bytes));
                }
            }
        }
        dims.push((cur.w, cur.h));
    }
    Some((cur, dims))
}

impl SkinEditor {
    // ------------------------------------------------------------------------------------------------------------ opening
    /// Open a skin: a folder, or an .osk that is unpacked first. A skin whose files are not in its folder yet (one of osu!lazer's
    /// not copied out before, an .osk not unpacked before) opens at once from its list of files (see `Filling`).
    pub fn open_skin(&mut self, path: &Path) -> Result<(), String> {
        let copy = game::realm::skin_copy_dir(path);
        let (dir, packed, filling) = if let (Some(jobs), Some(dest)) = (crate::paths::skin_copy_plan(path), &copy) {
            let jobs = jobs.into_iter().map(|(s, t)| (Src::File(s), t)).collect();
            (dest.clone(), None, Some(Filling { archive: None, jobs, stamp: game::realm::skin_copied_stamp(dest) }))
        } else if let Some(dest) = copy {
            (dest, None, None)
        } else if path.is_dir() {
            (path.to_path_buf(), None, None)
        } else {
            let (dir, filling) = osk_folder(path)?;
            (dir, Some(path.to_path_buf()), filling)
        };
        self.files = match &filling {
            Some(f) => {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                // skin.ini is read right away, so it comes first
                let mut zip = None;
                for (src, to) in f.jobs.iter().filter(|(_, to)| to.file_name().is_some_and(|n| n.eq_ignore_ascii_case("skin.ini"))) {
                    f.put(&mut zip, src, to)?;
                }
                planned_pngs(&dir, f.jobs.iter().map(|(_, to)| to))
            }
            None => list_pngs(&dir),
        };
        self.copying = filling.map(Arc::new);
        self.ini = crate::skin_ini::SkinIniDoc::load_from_dir(&dir);
        self.creator.select_kind(self.creator.doc.kind, Some(&dir));
        self.sounds = crate::skin_sounds::SoundsState::default();
        self.scan_report = None;
        self.dir = Some(dir);
        self.packed_from = packed;
        self.filter.clear();
        self.folded.clear();
        self.page = SkinPage::Elements;
        self.stash.clear();
        self.clear_picture();
        self.refresh_backups();
        Ok(())
    }

    /// A skin whose files are still being put in its folder (packing or scanning it finishes that first, on its worker).
    pub fn filling(&self) -> Option<Arc<Filling>> {
        self.copying.clone()
    }

    /// A picture of a skin still being filled: put in place now, if the workers have not got to it.
    fn copy_now(&self, path: &Path) -> Result<(), String> {
        if let Some(f) = &self.copying {
            if let Some((src, to)) = f.jobs.iter().find(|(_, to)| to == path) {
                f.put(&mut None, src, to)?;
            }
        }
        Ok(())
    }

    /// How many files, and how many bytes, an .osk of the skin holds (its hidden files and folders stay out, as in `pack_osk`). A
    /// skin still being filled is counted from what is put in it.
    pub fn pack_size(&self) -> (usize, u64) {
        if let Some(f) = &self.copying {
            let size = |src: &Src| match src {
                Src::File(p) => std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
                Src::Zip(_, n) => *n,
            };
            return (f.jobs.len(), f.jobs.iter().map(|(s, _)| size(s)).sum());
        }
        let (mut n, mut bytes) = (0, 0);
        let mut stack: Vec<PathBuf> = self.dir.iter().cloned().collect();
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                if e.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                match e.metadata() {
                    Ok(m) if m.is_dir() => stack.push(e.path()),
                    Ok(m) => {
                        n += 1;
                        bytes += m.len();
                    }
                    Err(_) => {}
                }
            }
        }
        (n, bytes)
    }


    pub fn focus_search(&mut self) {
        self.search_focus = true;
    }
    /// Total count of unsaved items across pictures (open + stashed), skin.ini, Create, and Sounds.
    pub fn unsaved_count(&self) -> usize {
        (self.dirty as usize) + self.stash.len() + (self.ini.dirty as usize) + (self.creator.dirty as usize) + self.sounds.unsaved_count()
    }

    /// The pictures with edits not saved yet: the open one and those stashed.
    pub fn unsaved_pictures(&self) -> Vec<PathBuf> {
        let open = self.current.clone().filter(|_| self.dirty);
        open.into_iter().chain(self.stash.keys().cloned()).collect()
    }

    /// Save every unsaved item in the skin editor (open picture, stashed pictures, skin.ini, Create element, and Sounds).
    pub fn save_all(&mut self, h: &mut Host) -> Result<usize, String> {
        let mut saved = 0usize;
        let mut modified = Vec::new();
        if self.dirty && self.current.is_some() {
            let p = self.save()?;
            saved += 1;
            modified.push(p.clone());
            if h.cfg.save_1x && files::one_x_of(&p).is_some() {
                if let Some(im) = self.result.clone().or_else(|| self.source.clone()) {
                    if let Ok(one) = files::write_1x(&p, &im, self.output) {
                        modified.push(one);
                    }
                }
            }
        }
        let stashed: Vec<_> = std::mem::take(&mut self.stash).into_iter().collect();
        for (p, (steps, _, _, cached)) in stashed {
            let img = if let Some(im) = cached {
                im
            } else {
                let src = Arc::new(files::load_picture(&p)?);
                let (im, _) = compute_until(&src, &steps, &|| false).unwrap_or_else(|| ((*src).clone(), vec![]));
                Arc::new(im)
            };
            let _ = files::back_up_once(&p);
            files::save_picture(&p, &img, self.output)?;
            saved += 1;
            modified.push(p.clone());
            if h.cfg.save_1x && files::one_x_of(&p).is_some() {
                if let Ok(one) = files::write_1x(&p, &img, self.output) {
                    modified.push(one);
                }
            }
        }
        if let Some(dir) = self.dir.clone() {
            if self.ini.dirty {
                self.ini.save_to_dir(&dir)?;
                saved += 1;
            }
            if self.creator.dirty {
                let (p2, p1) = self.creator.save_to_skin(&dir, self.output)?;
                modified.push(p2);
                modified.push(p1);
                saved += 1;
            }
            if self.sounds.has_unsaved() {
                saved += self.sounds.save_all(&dir, h.ctx)?;
            }
        }
        if saved > 0 {
            let tx = h.tx.clone();
            if !modified.is_empty() {
                self.after_disk_mutation(&modified, None, &tx);
            } else {
                self.refresh_backups();
            }
            h.skin_changed();
        }
        Ok(saved)
    }

    /// Restore every original file from `.skin-studio-backup` back into the skin folder.
    pub fn restore_all_backups(&mut self, h: &mut Host) {
        let Some(dir) = self.dir.clone() else { return };
        let backups = self.backups.clone();
        let mut n = 0usize;
        let mut restored = Vec::new();
        for (_, bp, dest) in &backups {
            if std::fs::copy(bp, dest).is_ok() {
                n += 1;
                self.stash.remove(dest);
                restored.push(dest.clone());
            }
        }
        let tx = h.tx.clone();
        self.ini = crate::skin_ini::SkinIniDoc::load_from_dir(&dir);
        self.after_disk_mutation(&restored, None, &tx);
        h.skin_changed();
        *h.status = format!("Restored {n} original files from backup");
    }

    /// Close the skin (or the picture opened on its own): the editor is back to "No skin open".
    pub fn close_skin(&mut self) {
        self.dir = None;
        self.packed_from = None;
        self.copying = None;
        self.files.clear();
        self.ini = crate::skin_ini::SkinIniDoc::defaults();
        self.creator.select_kind(self.creator.doc.kind, None);
        self.sounds = crate::skin_sounds::SoundsState::default();
        self.scan_report = None;
        self.filter.clear();
        self.folded.clear();
        self.page = SkinPage::Elements;
        self.stash.clear();
        self.clear_picture();
        self.backups.clear();
        self.live_preview = false;
        // thumbnails still on their way are of the skin that was closed
        self.thumb_gen += 1;
        THUMB_GEN.store(self.thumb_gen, std::sync::atomic::Ordering::Relaxed);
        self.thumbs.clear();
    }
    /// The first original of the open picture, from `.skin-studio-backup` (`None` when it has none: it was never saved over). Read
    /// once per picture; `refresh_backups` forgets it, as a save may have just made it.
    fn original_picture(&mut self) -> Option<Arc<Img>> {
        let cur = self.current.clone()?;
        if self.original.as_ref().is_none_or(|(p, _)| *p != cur) {
            let kept = cur.parent()?.join(".skin-studio-backup").join(cur.file_name()?);
            self.original = Some((cur, files::load_picture(&kept).ok().map(Arc::new)));
        }
        self.original.as_ref().and_then(|(_, im)| im.clone())
    }

    /// Cheap fingerprint of all live unsaved state (current picture edits, skin.ini, Create element) so the live
    /// gameplay overlay only rebuilds when something actually changed.
    pub fn live_overlay_sig(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.dir.hash(&mut h);
        if self.dirty {
            self.current.hash(&mut h);
            self.gen.hash(&mut h);
            self.result.as_ref().map(|r| (r.w, r.h, Arc::as_ptr(r) as usize)).hash(&mut h);
        }
        self.stash.len().hash(&mut h);
        for (p, (_, _, _, img)) in &self.stash {
            p.hash(&mut h);
            img.as_ref().map(|r| (r.w, r.h, Arc::as_ptr(r) as usize)).hash(&mut h);
        }
        self.ini.dirty.hash(&mut h);
        if self.ini.dirty {
            self.ini.serialize().hash(&mut h);
        }
        (self.page == SkinPage::Create).hash(&mut h);
        if self.page == SkinPage::Create {
            self.creator.doc.kind.file_stem().hash(&mut h);
            self.creator.rendered_gen.hash(&mut h);
        }
        h.finish().max(1)
    }

    /// Build an in-memory `SkinOverlay` reflecting unsaved Edits (active + stashed), unsaved `skin.ini`, and the active `Create` element.
    pub fn build_live_overlay(&self, rev: u64) -> Option<Arc<game::skin::SkinOverlay>> {
        let dir = self.dir.as_ref()?;
        let mut ov = game::skin::SkinOverlay { images: HashMap::new(), ini: None, rev };
        let to_premult = |img: &Img| -> (Vec<u8>, u32, u32) {
            let mut px = Vec::with_capacity(img.w * img.h * 4);
            for p in &img.px {
                px.push((p[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                px.push((p[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                px.push((p[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                px.push((p[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
            (px, img.w as u32, img.h as u32)
        };
        for (p, (_, _, _, cached)) in &self.stash {
            if let (Ok(rel), Some(img)) = (p.strip_prefix(dir), cached) {
                let key = rel.to_string_lossy().replace('\\', "/").to_lowercase();
                ov.images.insert(key, to_premult(img));
            }
        }
        if self.dirty {
            if let (Some(cur), Some(img)) = (&self.current, &self.result) {
                if let Ok(rel) = cur.strip_prefix(dir) {
                    let key = rel.to_string_lossy().replace('\\', "/").to_lowercase();
                    ov.images.insert(key, to_premult(img));
                }
            }
        }
        if self.ini.dirty {
            ov.ini = Some(self.ini.serialize());
        }
        if self.page == SkinPage::Create {
            if let Some(img) = &self.creator.rendered {
                let stem = self.creator.doc.kind.file_stem().to_lowercase();
                ov.images.insert(format!("{stem}@2x.png"), to_premult(img));
            }
        }
        if ov.images.is_empty() && ov.ini.is_none() {
            None
        } else {
            Some(Arc::new(ov))
        }
    }
    pub fn refresh_backups(&mut self) {
        self.backups.clear();
        self.original = None;
        let kind = self.dir.as_ref().and_then(|d| {
            let undo = d.join(".skin-studio-backup").join("last-batch");
            undo.is_dir().then(|| std::fs::read_to_string(undo.join(".kind")).unwrap_or_else(|_| "batch".into()))
        });
        self.last_batch = kind.as_deref().is_some_and(|k| k.trim() != "mix");
        self.last_mix = kind.as_deref().is_some_and(|k| k.trim() == "mix");
        let Some(dir) = self.dir.clone() else { return };
        let mut scan_dir = |parent: &Path, prefix: &str| {
            let bdir = parent.join(".skin-studio-backup");
            if let Ok(rd) = std::fs::read_dir(&bdir) {
                for e in rd.flatten() {
                    let bp = e.path();
                    if e.file_type().is_ok_and(|t| t.is_file()) {
                        let fname = e.file_name().to_string_lossy().to_string();
                        let shown = if prefix.is_empty() { fname.clone() } else { format!("{prefix}/{fname}") };
                        self.backups.push((shown, bp, parent.join(&fname)));
                    }
                }
            }
        };
        scan_dir(&dir, "");
        if let Ok(rd) = std::fs::read_dir(&dir) {
            // (the entry's own type: asking the path reads the disk again for every file)
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if e.file_type().is_ok_and(|t| t.is_dir()) && !name.starts_with('.') {
                    scan_dir(&e.path(), &name);
                }
            }
        }
        self.backups.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    }

    pub fn refresh_files(&mut self, tx: &Sender<Msg>) {
        if let Some(dir) = self.dir.clone() {
            self.files = list_pngs(&dir);
            self.load_thumbs(tx);
        }
        self.refresh_backups();
    }

    /// Reconcile in-memory state after a background disk mutation (batch apply, Redo 1x, or full-skin scale).
    pub fn after_disk_mutation(&mut self, modified: &[PathBuf], resolved_downscale: Option<&Path>, tx: &Sender<Msg>) {
        for p in modified {
            self.stash.remove(p);
        }
        if let Some(res_p) = resolved_downscale {
            if let Some(rep) = &mut self.scan_report {
                for item in &mut rep.flagged {
                    if item.path == res_p {
                        item.issues.retain(|i| !matches!(i.kind, engine::scan::IssueKind::PoorDownscale));
                    }
                }
                rep.flagged.retain(|item| !item.issues.is_empty());
            }
        }
        self.refresh_files(tx);
        self.refresh_backups();
        if let Some(cur) = self.current.clone() {
            if modified.iter().any(|p| p == &cur) {
                self.current = None;
                self.steps.clear();
                self.dirty = false;
                let _ = self.open_picture(&cur, Some(tx));
            }
        }
    }

    fn ensure_presets(&mut self) {
        if self.presets_loaded {
            return;
        }
        self.presets_loaded = true;
        if cfg!(test) {
            return;
        }
        if let Some(p) = crate::paths::config_dir().map(|d| d.join("filter-presets.json")) {
            if let Ok(text) = std::fs::read_to_string(p) {
                if let Ok(list) = serde_json::from_str::<Vec<(String, Vec<Op>)>>(&text) {
                    self.presets = list;
                }
            }
        }
    }

    pub fn save_presets(&self) {
        if cfg!(test) {
            return;
        }
        if let Some(d) = crate::paths::config_dir() {
            let _ = std::fs::create_dir_all(&d);
            if let Ok(json) = serde_json::to_string_pretty(&self.presets) {
                let _ = std::fs::write(d.join("filter-presets.json"), json);
            }
        }
    }

    /// Open a single picture (its folder becomes the list when no skin is open).
    pub fn open_picture(&mut self, path: &Path, tx: Option<&Sender<Msg>>) -> Result<(), String> {
        if self.current.as_deref() == Some(path) && self.source.is_some() {
            self.page = SkinPage::Edits;
            return Ok(());
        }
        self.copy_now(path)?;
        let img = files::load_picture(path)?;
        let carried = if self.keep_edits { self.steps.clone() } else { vec![] };
        // the picture open until now and its width, to keep the view of a 1x / @2x pair
        let prev_pic = self.current.clone().zip(self.source.as_ref().map(|s| s.w));
        // Stash outgoing picture's unsaved edits only when dirty (saved edits are already baked into disk).
        if let Some(prev) = self.current.clone() {
            if self.dirty {
                self.stash.insert(prev, (self.steps.clone(), self.undo.clone(), self.redo.clone(), self.result.clone()));
            } else {
                self.stash.remove(&prev);
            }
        }
        self.page = SkinPage::Edits;
        if self.dir.is_none() {
            if let Some(d) = path.parent() {
                self.files = list_pngs(d);
                self.ini = crate::skin_ini::SkinIniDoc::load_from_dir(d);
                self.dir = Some(d.to_path_buf());
                self.refresh_backups();
            }
        }
        self.current = Some(path.to_path_buf());
        self.source = Some(Arc::new(img));
        self.last_edit = None;
        self.dims.clear();
        if let Some((steps, undo, redo, _)) = self.stash.remove(path) {
            self.steps = steps;
            self.undo = undo;
            self.redo = redo;
            self.dirty = true;
        } else {
            self.undo.clear();
            self.redo.clear();
            self.dirty = !carried.is_empty();
            self.steps = carried;
        }
        for step in &mut self.steps {
            step.folded = false;
        }
        // going between a picture's 1x and @2x, or between the frames of an animation, keeps it where it was on the screen (the zoom
        // doubles or halves); else it is fit anew
        let paired = self.pair_zoom && prev_pic.as_ref().is_some_and(|(p, _)| is_pair(p, path) || is_frame_sibling(p, path));
        if paired && self.zoom != 0.0 {
            let (_, prev_w) = prev_pic.unwrap();
            self.zoom *= prev_w as f32 / self.source.as_ref().map_or(1, |s| s.w).max(1) as f32;
        } else if !paired {
            self.zoom = 0.0;
            self.pan = Vec2::ZERO;
        }
        self.bufs.clear();
        match tx {
            Some(tx) => self.recompute(tx),
            None => {
                self.result = self.source.clone();
                self.busy = false;
            }
        }
        Ok(())
    }

    fn clear_picture(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.current = None;
        self.source = None;
        self.result = None;
        self.steps.clear();
        self.dims.clear();
        self.dirty = false;
        self.tex = [None, None];
    }

    // ------------------------------------------------------------------------------------------------------------ editing
    // ------------------------------------------------------------------------------------------------------------ thumbnails
    /// Make small pictures of every file of the list, in the background on a few threads, roughly in the order of the list. Each
    /// brings the picture's size with it. A skin still being filled (`Filling`) is filled by the same workers: each picture just
    /// before its thumbnail, the other files (sounds, skin.ini...) after, and the stamp when all of it is there.
    pub fn load_thumbs(&mut self, tx: &Sender<Msg>) {
        self.thumb_gen += 1;
        self.thumbs.clear();
        let gen = self.thumb_gen;
        THUMB_GEN.store(gen, std::sync::atomic::Ordering::Relaxed);
        // (what it is, where it goes, whether it is a picture of the list): the pictures in the order of the list, then the rest
        let copying = self.copying.clone();
        let mut work: Vec<(Option<usize>, PathBuf, bool)> = Vec::new();
        match &copying {
            Some(f) => {
                let job_of: HashMap<&Path, usize> = f.jobs.iter().enumerate().map(|(i, (_, t))| (t.as_path(), i)).collect();
                work.extend(self.files.iter().map(|x| (job_of.get(x.path.as_path()).copied(), x.path.clone(), true)));
                let listed: std::collections::HashSet<&Path> = self.files.iter().map(|x| x.path.as_path()).collect();
                work.extend(f.jobs.iter().enumerate().filter(|(_, (_, t))| !listed.contains(t.as_path())).map(|(i, (_, t))| (Some(i), t.clone(), false)));
            }
            None => work.extend(self.files.iter().map(|x| (None, x.path.clone(), true))),
        }
        let tx = tx.clone();
        std::thread::spawn(move || {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let failed = std::sync::atomic::AtomicBool::new(false);
            std::thread::scope(|s| {
                for _ in 0..worker_count() {
                    s.spawn(|| {
                        let mut zip = None;
                        loop {
                            // a list of another skin (or none) replaced this one: stop
                            if THUMB_GEN.load(std::sync::atomic::Ordering::Relaxed) != gen {
                                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                                return;
                            }
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some((job, p, picture)) = work.get(i) else { return };
                            if let (Some(f), Some(j)) = (&copying, job) {
                                let (src, to) = &f.jobs[*j];
                                if f.put(&mut zip, src, to).is_err() {
                                    failed.store(true, std::sync::atomic::Ordering::Relaxed);
                                    continue;
                                }
                            }
                            if !picture {
                                continue;
                            }
                            if let Ok(img) = files::load_picture(p) {
                                let (size, rgba) = thumbnail(&img, 48);
                                if tx.send(Msg::SkinThumb(gen, p.clone(), (img.w as u32, img.h as u32), size, rgba)).is_err() {
                                    return;
                                }
                            }
                        }
                    });
                }
            });
            if let Some(f) = copying.filter(|_| !failed.load(std::sync::atomic::Ordering::Relaxed)) {
                let _ = std::fs::write(&f.stamp, b"");
            }
        });
    }

    pub fn got_thumb(&mut self, ctx: &egui::Context, gen: u64, path: PathBuf, dims: (u32, u32), size: [usize; 2], rgba: Vec<u8>) {
        if gen == self.thumb_gen && rgba.len() == size[0] * size[1] * 4 {
            if let Some(f) = self.files.iter_mut().find(|f| f.path == path) {
                f.size = Some(dims);
            }
            let t = ctx.load_texture("skin-thumb", egui::ColorImage::from_rgba_premultiplied(size, &rgba), egui::TextureOptions::LINEAR);
            self.thumbs.insert(path, (t, size));
        }
    }

    // ------------------------------------------------------------------------------------------------------------ undo
    /// The edits are about to change from `before`: keep it. With `coalesce`, quick changes in a row (a slider dragged) make one step.
    pub fn push_undo(&mut self, before: Vec<Step>, coalesce: bool) {
        let quick = coalesce && self.last_edit.is_some_and(|t| t.elapsed().as_millis() < 700);
        if !quick || self.undo.is_empty() {
            self.undo.push(before);
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit = if coalesce { Some(std::time::Instant::now()) } else { None };
    }

    pub fn undo(&mut self, tx: &Sender<Msg>) {
        if let Some(prev) = self.undo.pop() {
            let cur = std::mem::replace(&mut self.steps, prev);
            self.redo.push(cur);
            self.after_history(tx);
        }
    }

    pub fn redo(&mut self, tx: &Sender<Msg>) {
        if let Some(next) = self.redo.pop() {
            let cur = std::mem::replace(&mut self.steps, next);
            self.undo.push(cur);
            self.after_history(tx);
        }
    }

    /// Puts `ops` in place of the edits (all on and open).
    pub fn set_ops(&mut self, ops: Vec<Op>) {
        self.steps = ops.into_iter().map(Step::new).collect();
    }

    /// The edits that are on, in order.
    pub fn active_ops(&self) -> Vec<Op> {
        self.steps.iter().filter(|s| s.on).map(|s| s.op.clone()).collect()
    }

    fn after_history(&mut self, tx: &Sender<Msg>) {
        self.bufs.clear();
        self.dirty = true;
        self.last_edit = None;
        self.recompute(tx);
    }

    /// The edits changed: make the picture again on a worker. There is one worker at a time and it always goes for the newest list of
    /// edits: dragging a slider asks for dozens, and only the last of those that has not been started is made.
    pub fn recompute(&mut self, tx: &Sender<Msg>) {
        use std::sync::atomic::Ordering;
        let Some(src) = self.source.clone() else { return };
        self.gen += 1;
        self.busy = true;
        self.latest.store(self.gen, Ordering::SeqCst);
        *self.slot.lock().unwrap() = Some(Job { gen: self.gen, src, steps: self.steps.clone(), output: self.output });
        if self.running.swap(true, Ordering::SeqCst) {
            return; // the worker that is running picks the new request up when it is done
        }
        let (slot, running, latest, tx) = (self.slot.clone(), self.running.clone(), self.latest.clone(), tx.clone());
        std::thread::spawn(move || loop {
            let job = slot.lock().unwrap().take();
            match job {
                Some(j) => {
                    let stale = || latest.load(Ordering::SeqCst) != j.gen;
                    if let Some((img, dims)) = compute_until(&j.src, &j.steps, &stale) {
                        if !stale() {
                            let display = make_display(&img, j.output);
                            let _ = tx.send(Msg::SkinResult(j.gen, Arc::new(img), dims, Arc::new(display)));
                        }
                    }
                }
                None => {
                    running.store(false, Ordering::SeqCst);
                    // a request that came in just now: take it up again unless another worker already has
                    if slot.lock().unwrap().is_some() && !running.swap(true, Ordering::SeqCst) {
                        continue;
                    }
                    break;
                }
            }
        });
    }

    pub fn got_result(&mut self, gen: u64, img: Arc<Img>, dims: Vec<(usize, usize)>, display: Option<Arc<Display>>) {
        if gen == self.gen {
            self.result = Some(img);
            self.result_display = display;
            self.dims = dims;
            self.busy = false;
        }
    }

    /// The size of the picture that goes into edit `i`.
    fn input_dims(&self, i: usize) -> (usize, usize) {
        if i == 0 {
            self.source.as_ref().map(|s| (s.w, s.h)).unwrap_or((1, 1))
        } else {
            self.dims.get(i - 1).copied().or_else(|| self.result.as_ref().map(|r| (r.w, r.h))).unwrap_or((1, 1))
        }
    }

    pub fn out_dims(&self) -> (usize, usize) {
        self.result.as_ref().map(|r| (r.w, r.h)).or_else(|| self.source.as_ref().map(|s| (s.w, s.h))).unwrap_or((1, 1))
    }

    // ------------------------------------------------------------------------------------------------------------ saving
    /// Write the picture as it is now over the file it came from, keeping the first original in `.skin-studio-backup` next to it.
    pub fn save(&mut self) -> Result<PathBuf, String> {
        let path = self.current.clone().ok_or("There is no picture open")?;
        back_up_once(&path)?;
        self.save_as(&path)?;
        self.refresh_backups();
        Ok(path)
    }

    pub fn save_as(&mut self, path: &Path) -> Result<(), String> {
        let img = self.result.clone().or_else(|| self.source.clone()).ok_or("There is no picture open")?;
        files::save_picture(path, &img, self.output)?;
        self.dirty = false;
        if self.dir.as_deref().is_some_and(|d| path.parent() == Some(d)) {
            self.files = list_pngs(self.dir.as_deref().unwrap_or(path));
        }
        Ok(())
    }

    /// Pack a skin folder into an .osk (its hidden files and folders, the backups among them, stay out). It can run on a worker.
    pub fn pack_osk(dir: &Path, dest: &Path) -> Result<usize, String> {
        use std::io::Write;
        // Write to a sibling `.part` file and rename so a failed or interrupted export never leaves a corrupt .osk.
        let part = game::realm::partial_name(dest);
        let res = (|| -> Result<usize, String> {
            let f = std::fs::File::create(&part).map_err(|e| format!("{}: {e}", dest.display()))?;
            let mut zip = zip::ZipWriter::new(f);
            let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            let mut count = 0;
            let mut stack = vec![dir.to_path_buf()];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).map_err(|e| e.to_string())?.flatten() {
                    let p = e.path();
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') || name.ends_with(".part") {
                        continue; // the backup folder and other hidden things stay out, and a file being written (see `Filling::put`)
                    }
                    if p.is_dir() {
                        stack.push(p);
                    } else {
                        let rel = p.strip_prefix(dir).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                        // PNG, JPEG, OGG and MP3 are already compressed: storing them skips useless CPU work with nearly identical .osk size.
                        let ext = p.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                        let opts = if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "ogg" | "mp3") { stored } else { deflated };
                        zip.start_file(rel, opts).map_err(|e| e.to_string())?;
                        zip.write_all(&std::fs::read(&p).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                        count += 1;
                    }
                }
            }
            zip.finish().map_err(|e| e.to_string())?;
            Ok(count)
        })();
        match res {
            Ok(n) => {
                std::fs::rename(&part, dest).map_err(|e| {
                    let _ = std::fs::remove_file(&part);
                    format!("{}: {e}", dest.display())
                })?;
                Ok(n)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                Err(e)
            }
        }
    }

    /// A texture for the picture: shrunk first when it is larger than a graphics card takes.
    fn texture(&mut self, ctx: &egui::Context, which: usize, img: &Arc<Img>) -> TextureHandle {
        let key = Arc::as_ptr(img) as usize;
        if let Some((k, t)) = &self.tex[which] {
            if *k == key {
                return t.clone();
            }
        }
        let ready = if which == 1 && self.result.as_ref().is_some_and(|r| Arc::as_ptr(r) as usize == key) { self.result_display.clone() } else { None };
        let (size, raw_rgba) = match ready {
            Some(d) => (d.size, d.rgba.clone()),
            None => {
                let d = make_display(img, self.output);
                (d.size, d.rgba)
            }
        };
        let rgba = if self.boost { boost_rgba(&raw_rgba) } else { raw_rgba };
        let ci = egui::ColorImage::from_rgba_premultiplied(size, &rgba);
        let t = ctx.load_texture(if which == 0 { "skin-before" } else { "skin-after" }, ci, egui::TextureOptions::NEAREST);
        self.tex[which] = Some((key, t.clone()));
        t
    }
}
