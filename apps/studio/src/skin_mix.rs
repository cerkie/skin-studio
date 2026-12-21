//! The skin mixer, the skin editor's Mix page: parts of another skin (the pictures of an element, a number font, the hitsounds, the
//! skin.ini settings that belong with them) brought into the open skin, or made into a new skin of their own.
//!
//! A part brought in replaces the open skin's part as a whole: the open skin's files of it (every frame, 1x and @2x) are taken out
//! and the other skin's put in, so no frame or resolution of the old one is left to mix with the new one (osu! takes an animation's
//! frames, and an @2x, before a still or 1x picture). A part the other skin does not have is taken out, so osu! falls back to its
//! default, as it does in that skin. Everything a mix changes is kept first (`UndoRecord`, "Undo the last mix"), and the first
//! original of every file in `.skin-studio-backup`, as the editor's saves do.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use egui::{Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, Ui, Vec2};
use engine::elements;

use crate::skin_editor::{Filling, UndoRecord};
use crate::skin_ini::SkinIniDoc;
use crate::skin_editor::SkinEditor;
use crate::studio::{Host, Msg};
use crate::theme::pal::*;
use crate::theme::{self as th, Kind};

/// What one part of a skin is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// The pictures of an element of `engine::elements::STANDARD` (by its name).
    Pictures(&'static str),
    /// The hit circle numbers (`HitCirclePrefix`, `HitCircleOverlap`).
    HitFont,
    /// The score and combo numbers (`ScorePrefix`, `ComboPrefix` and their overlaps).
    ScoreFont,
    /// The hitsounds (`normal-hitclap.wav`, ...) and `LayeredHitSounds`.
    Sounds,
    /// skin.ini settings only: the combo colors, the slider body colors, the spinner settings.
    ComboColors,
    SliderColors,
    SpinnerSettings,
}

pub struct Part {
    pub label: &'static str,
    pub group: &'static str,
    pub what: What,
}

/// Every part, grouped as the element table is, with what the table does not have after it.
pub static PARTS: LazyLock<Vec<Part>> = LazyLock::new(|| {
    let mut v: Vec<Part> = elements::STANDARD.iter().filter(|e| e.group != "Numbers").map(|e| Part { label: e.label, group: e.group, what: What::Pictures(e.name) }).collect();
    v.push(Part { label: "Hit circle numbers", group: "Numbers", what: What::HitFont });
    v.push(Part { label: "Score and combo numbers", group: "Numbers", what: What::ScoreFont });
    v.push(Part { label: "Slider colors", group: "Sliders", what: What::SliderColors });
    v.push(Part { label: "Spinner settings", group: "Spinner", what: What::SpinnerSettings });
    v.push(Part { label: "Hitsounds", group: "Sounds", what: What::Sounds });
    v.push(Part { label: "Combo colors", group: "Colors", what: What::ComboColors });
    v
});

/// The groups, in the order of the element table, then the sounds and the colors.
fn groups() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for e in elements::STANDARD.iter().map(|e| e.group).chain(["Sounds", "Colors"]) {
        if !out.contains(&e) {
            out.push(e);
        }
    }
    out
}

const SOUND_EXT: [&str; 3] = ["wav", "ogg", "mp3"];

/// Whether a file stem (lower case) is one of the hitsounds a skin can have.
fn is_hit_sound(stem: &str) -> bool {
    const KINDS: [&str; 7] = ["hitnormal", "hitwhistle", "hitfinish", "hitclap", "slidertick", "sliderslide", "sliderwhistle"];
    if ["spinnerspin", "spinnerbonus", "combobreak"].contains(&stem) {
        return true;
    }
    stem.split_once('-').is_some_and(|(set, kind)| ["normal", "soft", "drum"].contains(&set) && KINDS.contains(&kind))
}

/// The files of a skin folder (and of its folders, a few levels down, without the hidden ones such as `.skin-studio-backup`), each
/// with its path from the folder in lower case and `/` between folders.
struct Listing {
    files: Vec<(String, PathBuf)>,
}

impl Listing {
    fn read(dir: &Path) -> Listing {
        let mut files = Vec::new();
        let mut stack = vec![(dir.to_path_buf(), String::new(), 0)];
        while let Some((d, prefix, depth)) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let rel = format!("{prefix}{}", name.to_lowercase());
                match e.file_type() {
                    Ok(t) if t.is_dir() && depth < 3 => stack.push((e.path(), format!("{rel}/"), depth + 1)),
                    Ok(t) if t.is_file() => files.push((rel, e.path())),
                    _ => {}
                }
            }
        }
        files.sort();
        Listing { files }
    }

    /// The files of a part (by the skin's own skin.ini, for where its number fonts are).
    fn of(&self, what: What, ini: &SkinIniDoc) -> Vec<PathBuf> {
        let split = |rel: &str| -> Option<(String, String)> {
            let (stem, ext) = rel.rsplit_once('.')?;
            Some((stem.to_string(), ext.to_string()))
        };
        let font = |prefix: &str, suffixes: &[&str]| -> Vec<PathBuf> {
            let p = prefix.trim().replace('\\', "/").to_lowercase();
            self.files
                .iter()
                .filter(|(rel, _)| {
                    split(rel).is_some_and(|(stem, ext)| {
                        let stem = stem.strip_suffix("@2x").unwrap_or(&stem);
                        ext == "png" && stem.strip_prefix(&p).and_then(|s| s.strip_prefix('-')).is_some_and(|s| suffixes.contains(&s))
                    })
                })
                .map(|(_, p)| p.clone())
                .collect()
        };
        const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
        match what {
            What::Pictures(name) => self
                .files
                .iter()
                .filter(|(rel, _)| !rel.contains('/') && split(rel).is_some_and(|(stem, ext)| ext == "png" && elements::split_name(&stem).0 == name))
                .map(|(_, p)| p.clone())
                .collect(),
            What::HitFont => font(&ini.hit_circle_prefix, &DIGITS),
            What::ScoreFont => {
                let score: Vec<&str> = DIGITS.iter().copied().chain(["comma", "dot", "percent", "x"]).collect();
                let combo: Vec<&str> = DIGITS.iter().copied().chain(["x"]).collect();
                let mut v = font(&ini.score_prefix, &score);
                for p in font(&ini.combo_prefix, &combo) {
                    if !v.contains(&p) {
                        v.push(p);
                    }
                }
                v
            }
            What::Sounds => self
                .files
                .iter()
                .filter(|(rel, _)| !rel.contains('/') && split(rel).is_some_and(|(stem, ext)| SOUND_EXT.contains(&ext.as_str()) && is_hit_sound(&stem)))
                .map(|(_, p)| p.clone())
                .collect(),
            What::ComboColors | What::SliderColors | What::SpinnerSettings => Vec::new(),
        }
    }
}

/// The picture that shows a part: its @2x before its 1x, a still picture or the first frame of an animation.
fn representative(files: &[PathBuf]) -> Option<PathBuf> {
    let key = |p: &PathBuf| {
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let (_, frame, hd) = elements::split_name(&stem);
        (!hd, frame.unwrap_or(0), stem)
    };
    files.iter().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))).min_by_key(|p| key(p)).cloned()
}

/// Copies the skin.ini settings that belong to a part from `from`; whether the part has any.
fn apply_ini(to: &mut SkinIniDoc, from: &SkinIniDoc, what: What) -> bool {
    match what {
        What::Pictures("sliderb") => {
            to.allow_slider_ball_tint = from.allow_slider_ball_tint;
            to.slider_ball_flip = from.slider_ball_flip;
            to.slider_ball = from.slider_ball;
        }
        What::Pictures("cursor") => {
            to.cursor_rotate = from.cursor_rotate;
            to.cursor_expand = from.cursor_expand;
            to.cursor_centre = from.cursor_centre;
        }
        What::Pictures("cursortrail") => to.cursor_trail_rotate = from.cursor_trail_rotate,
        What::Pictures(_) => return false,
        What::HitFont => {
            to.hit_circle_prefix = from.hit_circle_prefix.clone();
            to.hit_circle_overlap = from.hit_circle_overlap.clone();
            to.hit_circle_overlay_above_number = from.hit_circle_overlay_above_number;
        }
        What::ScoreFont => {
            to.score_prefix = from.score_prefix.clone();
            to.score_overlap = from.score_overlap.clone();
            to.combo_prefix = from.combo_prefix.clone();
            to.combo_overlap = from.combo_overlap.clone();
        }
        What::Sounds => to.layered_hit_sounds = from.layered_hit_sounds,
        What::ComboColors => to.combos = from.combos.clone(),
        What::SliderColors => {
            to.slider_border = from.slider_border;
            to.slider_track_override = from.slider_track_override;
        }
        What::SpinnerSettings => {
            to.spinner_frequency_modulate = from.spinner_frequency_modulate;
            to.spinner_no_blink = from.spinner_no_blink;
            to.spinner_fade_playfield = from.spinner_fade_playfield;
            to.spinner_background = from.spinner_background;
        }
    }
    to.bufs.clear();
    true
}

/// What a mix does to the folder it goes into: the files it takes out, the files it puts in (from, to), and whether it changes
/// skin.ini.
#[derive(Debug, Default)]
pub struct Plan {
    pub remove: Vec<PathBuf>,
    pub copy: Vec<(PathBuf, PathBuf)>,
    pub ini: bool,
}

/// The plan for bringing `parts` of the skin in `source` into the one in `target`.
fn plan(source: &Path, target: &Path, parts: &[usize]) -> Plan {
    let (src, dst) = (Listing::read(source), Listing::read(target));
    let (src_ini, dst_ini) = (SkinIniDoc::load_from_dir(source), SkinIniDoc::load_from_dir(target));
    let mut out = Plan::default();
    for &i in parts {
        let what = PARTS[i].what;
        out.remove.extend(dst.of(what, &dst_ini));
        for p in src.of(what, &src_ini) {
            if let Ok(rel) = p.strip_prefix(source) {
                out.copy.push((p.clone(), target.join(rel)));
            }
        }
        out.ini |= apply_ini(&mut dst_ini.clone(), &src_ini, what);
    }
    // a number font of the open skin that is kept may share its files with one that is replaced (both prefixes "score"): those stay
    let kept: HashSet<PathBuf> = PARTS.iter().enumerate().filter(|(i, p)| !parts.contains(i) && matches!(p.what, What::HitFont | What::ScoreFont)).flat_map(|(_, p)| dst.of(p.what, &dst_ini)).collect();
    out.remove.retain(|p| !kept.contains(p));
    out.remove.sort();
    out.remove.dedup();
    out
}

/// What a finished mix tells the editor: what it said, the files it changed, the skin it made (to open), and for a mix into the open
/// skin the other skin's skin.ini with the parts, for an ini page with changes not saved yet.
pub struct Done {
    pub msg: String,
    pub modified: Vec<PathBuf>,
    pub made: Option<PathBuf>,
    pub ini_from: Option<(Box<SkinIniDoc>, Vec<usize>)>,
}

/// The settings of a skin.ini as `SkinIniDoc::serialize` writes them: (section, key, value).
fn entries(doc: &SkinIniDoc) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut section = String::new();
    for line in doc.serialize().lines() {
        let t = line.trim();
        if let Some(s) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = s.to_string();
        } else if let Some((k, v)) = t.split_once(':') {
            out.push((section.clone(), k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

/// `text` (a skin.ini, read as `before`) with only the settings that differ in `after` changed: a changed key's line is written
/// again in place, a new one goes at the end of its section (or a new section), and one `after` leaves out is taken out. Every
/// other line (comments, order, sections it does not know, the mania ones) stays as it was.
fn edit_ini(text: &str, before: &SkinIniDoc, after: &SkinIniDoc) -> String {
    let (old, new) = (entries(before), entries(after));
    let same_key = |a: &(String, String, String), s: &str, k: &str| a.0.eq_ignore_ascii_case(s) && a.1.eq_ignore_ascii_case(k);
    // (section, key, the new value or None to take it out)
    let mut changes: Vec<(String, String, Option<String>)> = Vec::new();
    for e in &new {
        if !old.iter().any(|o| same_key(o, &e.0, &e.1) && o.2 == e.2) {
            changes.push((e.0.clone(), e.1.clone(), Some(e.2.clone())));
        }
    }
    for o in &old {
        if !new.iter().any(|e| same_key(e, &o.0, &o.1)) {
            changes.push((o.0.clone(), o.1.clone(), None));
        }
    }
    if changes.is_empty() {
        return text.to_string();
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let section_of = |lines: &[String], at: usize| -> String {
        lines[..=at].iter().rev().find_map(|l| l.trim().trim_start_matches('\u{feff}').strip_prefix('[').and_then(|s| s.strip_suffix(']')).map(str::to_string)).unwrap_or_default()
    };
    let key_of = |l: &str| -> Option<String> {
        let t = l.trim().trim_start_matches('\u{feff}');
        if t.starts_with("//") || t.starts_with('[') {
            return None;
        }
        t.split_once(':').map(|(k, _)| k.trim().to_string())
    };
    for (section, key, value) in changes {
        let found: Vec<usize> = (0..lines.len()).filter(|&i| key_of(&lines[i]).is_some_and(|k| k.eq_ignore_ascii_case(&key)) && section_of(&lines, i).eq_ignore_ascii_case(&section)).collect();
        match (value, found.first()) {
            (Some(v), Some(&i)) => {
                lines[i] = format!("{key}: {v}");
                for &j in found[1..].iter().rev() {
                    lines.remove(j);
                }
            }
            (Some(v), None) => {
                // after the last setting of its section, or in a new section at the end
                let header = (0..lines.len()).find(|&i| lines[i].trim().trim_start_matches('\u{feff}').strip_prefix('[').and_then(|s| s.strip_suffix(']')).is_some_and(|s| s.eq_ignore_ascii_case(&section)));
                match header {
                    Some(h) => {
                        let mut at = h + 1;
                        let mut i = h + 1;
                        while i < lines.len() && !lines[i].trim().starts_with('[') {
                            if !lines[i].trim().is_empty() {
                                at = i + 1;
                            }
                            i += 1;
                        }
                        lines.insert(at, format!("{key}: {v}"));
                    }
                    None => {
                        if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                            lines.push(String::new());
                        }
                        lines.push(format!("[{section}]"));
                        lines.push(format!("{key}: {v}"));
                    }
                }
            }
            (None, _) => {
                for &j in found.iter().rev() {
                    lines.remove(j);
                }
            }
        }
    }
    let mut out = lines.join(nl);
    out.push_str(nl);
    out
}

/// Brings `parts` of the skin in `source` into the open skin in `target` (whose files `filling` may still be putting in place).
fn mix_into(source: &Path, target: &Path, parts: &[usize], filling: Option<Arc<Filling>>) -> Result<Done, String> {
    if let Some(f) = filling {
        f.finish()?;
    }
    let plan = plan(source, target, parts);
    // (skin.ini is read before anything changes: one that is not text is left as it is, and the mix not done)
    let ini_path = target.join("skin.ini");
    let ini_text = match std::fs::read(&ini_path) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| "This skin's skin.ini is not UTF-8 text, so the mix leaves it alone: nothing was changed.".to_string())?,
        Err(_) => String::new(),
    };
    let mut record = UndoRecord::start(target, "mix");
    let mut modified = Vec::new();
    for p in &plan.remove {
        record.keep(p);
        crate::skin_editor::back_up_once(p)?;
        std::fs::remove_file(p).map_err(|e| format!("{}: {e}", p.display()))?;
        modified.push(p.clone());
    }
    for (from, to) in &plan.copy {
        record.keep(to);
        crate::skin_editor::back_up_once(to)?;
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::copy(from, to).map_err(|e| format!("{}: {e}", from.display()))?;
        modified.push(to.clone());
    }
    let src_ini = SkinIniDoc::load_from_dir(source);
    if plan.ini {
        record.keep(&ini_path);
        crate::skin_editor::back_up_once(&ini_path)?;
        let before = SkinIniDoc::parse(&ini_text);
        let mut after = SkinIniDoc::parse(&ini_text);
        for &i in parts {
            apply_ini(&mut after, &src_ini, PARTS[i].what);
        }
        std::fs::write(&ini_path, edit_ini(&ini_text, &before, &after)).map_err(|e| format!("{}: {e}", ini_path.display()))?;
    }
    record.finish();
    let n = parts.len();
    Ok(Done { msg: format!("Brought {n} part{} in ({} files)", if n == 1 { "" } else { "s" }, plan.copy.len()), modified, made: None, ini_from: plan.ini.then(|| (Box::new(src_ini), parts.to_vec())) })
}

/// A folder name from what was typed: what Windows does not allow in one left out.
fn folder_name(name: &str) -> String {
    let s: String = name.chars().filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control()).collect();
    s.trim().trim_end_matches('.').trim().to_string()
}

/// Makes a new skin called `name` in `parent` of `parts` of the skin in `source` (its skin.ini: the name, the source's author and
/// version, so its pictures are drawn as there, and the settings of the parts).
fn make_skin(source: &Path, parent: &Path, name: &str, parts: &[usize]) -> Result<Done, String> {
    let folder = folder_name(name);
    if folder.is_empty() {
        return Err("Give the new skin a name.".into());
    }
    let dir = parent.join(&folder);
    if dir.exists() {
        return Err(format!("There is a skin called {folder} already."));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let plan = plan(source, &dir, parts);
    for (from, to) in &plan.copy {
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::copy(from, to).map_err(|e| format!("{}: {e}", from.display()))?;
    }
    let src_ini = SkinIniDoc::load_from_dir(source);
    let mut doc = SkinIniDoc::defaults();
    doc.name = name.trim().to_string();
    doc.author = src_ini.author.clone();
    doc.version = src_ini.version.clone();
    for &i in parts {
        apply_ini(&mut doc, &src_ini, PARTS[i].what);
    }
    doc.save_to_dir(&dir)?;
    Ok(Done { msg: format!("Made {folder} of {} parts ({} files)", parts.len(), plan.copy.len()), modified: vec![], made: Some(dir), ini_from: None })
}

// ---------------------------------------------------------------------------------------------------------------- state

/// What the page knows of one side: 0 is the open skin, 1 the skin parts are taken from.
pub struct Survey {
    pub dir: PathBuf,
    /// How many files each part has there.
    pub counts: Vec<usize>,
    pub ini: SkinIniDoc,
}

struct Side {
    survey: Survey,
    /// The thumbnail of each part's picture (`None`: the picture is fully transparent, a "blank" one that hides the element).
    thumbs: HashMap<usize, Option<(TextureHandle, [usize; 2])>>,
}

#[derive(Default)]
pub struct MixState {
    /// The skin parts are taken from, as the skin lists have it (a folder or an .osk).
    pub source: Option<PathBuf>,
    pub chosen: HashSet<usize>,
    open: HashSet<&'static str>,
    sides: [Option<Side>; 2],
    /// The newest request for each side (older answers are dropped), and whether it is still being read.
    gen: [u64; 2],
    reading: [bool; 2],
    error: Option<String>,
    /// The open skin the first side was read for.
    target_for: Option<PathBuf>,
    pub name: String,
    pub busy: bool,
}

static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Reads one side on a worker: makes the skin's folder ready (`ready` false: it is the open skin's, or `filling` puts its files in
/// place), counts the files of every part and sends the thumbnails of their pictures.
fn read_side(ed: &mut SkinEditor, h: &mut Host, side: usize, path: PathBuf, own: Option<(PathBuf, Option<Arc<Filling>>)>) {
    let gen = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let m = &mut ed.mix;
    m.gen[side] = gen;
    m.reading[side] = true;
    m.sides[side] = None;
    if side == 1 {
        m.error = None;
    }
    let tx = h.tx.clone();
    std::thread::spawn(move || {
        let dir = match own {
            Some((dir, filling)) => filling.map_or(Ok(()), |f| f.finish()).map(|_| dir),
            None => crate::skin_editor::ready_folder(&path),
        };
        let dir = match dir {
            Ok(d) => d,
            Err(e) => {
                let _ = tx.send(Msg::MixSide { gen, side, result: Err(e) });
                return;
            }
        };
        let listing = Listing::read(&dir);
        let ini = SkinIniDoc::load_from_dir(&dir);
        let files: Vec<Vec<PathBuf>> = PARTS.iter().map(|p| listing.of(p.what, &ini)).collect();
        let counts = files.iter().map(|f| f.len()).collect();
        let _ = tx.send(Msg::MixSide { gen, side, result: Ok(Survey { dir, counts, ini }) });
        for (part, f) in files.iter().enumerate() {
            let Some(p) = representative(f) else { continue };
            let Ok(img) = engine::edit::load_png(&p) else { continue };
            let (size, rgba) = crate::skin_editor::thumbnail(&img, 64);
            let _ = tx.send(Msg::MixThumb { gen, side, part, size, rgba });
        }
    });
}

pub fn got_side(ed: &mut SkinEditor, gen: u64, side: usize, result: Result<Survey, String>) {
    let m = &mut ed.mix;
    if m.gen[side] != gen {
        return;
    }
    m.reading[side] = false;
    match result {
        Ok(s) => m.sides[side] = Some(Side { survey: s, thumbs: HashMap::new() }),
        Err(e) => m.error = Some(e),
    }
}

pub fn got_thumb(ed: &mut SkinEditor, h: &mut Host, gen: u64, side: usize, part: usize, size: [usize; 2], rgba: Vec<u8>) {
    let ctx = h.ctx.clone();
    let m = &mut ed.mix;
    if m.gen[side] != gen || rgba.len() != size[0] * size[1] * 4 {
        return;
    }
    if let Some(s) = &mut m.sides[side] {
        let blank = rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 0);
        let t = (!blank).then(|| (ctx.load_texture("mix-thumb", egui::ColorImage::from_rgba_premultiplied(size, &rgba), egui::TextureOptions::LINEAR), size));
        s.thumbs.insert(part, t);
    }
}

pub fn got_done(ed: &mut SkinEditor, h: &mut Host, r: Result<Done, String>) {
    ed.mix.busy = false;
    let d = match r {
        Ok(d) => d,
        Err(e) => {
            *h.status = e;
            return;
        }
    };
    if let Some(dir) = d.made {
        // the new skin is in the skin lists, and open
        *h.skins = crate::paths::detect_skins(&h.cfg.songs).into_iter().map(|(l, p)| (l, p.to_string_lossy().to_string())).collect();
        crate::skin_editor::open_preview_skin(ed, h, &dir);
        ed.page = crate::skin_editor::SkinPage::Mix;
        ed.mix.name.clear();
    } else {
        let tx = h.tx.clone();
        ed.after_disk_mutation(&d.modified, None, &tx);
        if let (Some((from, parts)), Some(dir)) = (d.ini_from, ed.dir.clone()) {
            // skin.ini changed on disk; an ini page with changes of its own keeps them and gets the parts' settings on top
            if ed.ini.dirty {
                for i in parts {
                    apply_ini(&mut ed.ini, &from, PARTS[i].what);
                }
            } else {
                ed.ini = SkinIniDoc::load_from_dir(&dir);
            }
        }
        h.skin_changed();
    }
    // the open skin is read again for the page
    ed.mix.target_for = None;
    *h.status = d.msg;
}

// ---------------------------------------------------------------------------------------------------------------- page

pub fn mix_page(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    th::section_header(ui, "Mix");
    // the open skin, read again when it changes
    if ed.dir != ed.mix.target_for {
        ed.mix.target_for = ed.dir.clone();
        match ed.dir.clone() {
            Some(dir) => {
                let filling = ed.filling();
                read_side(ed, h, 0, dir.clone(), Some((dir, filling)));
            }
            None => ed.mix.sides[0] = None,
        }
    }
    source_dropdown(ui, ed, h);
    let m = &ed.mix;
    if m.source.is_none() {
        th::status_line(ui, "Pick the skin to take parts from. They can go into the open skin, or make a new skin.");
        return;
    }
    if let Some(e) = &m.error {
        th::status_line(ui, e);
        return;
    }
    if m.reading[1] || m.sides[1].is_none() {
        th::status_line(ui, "Reading the skin...");
        return;
    }
    parts_list(ui, ed);
    actions(ui, ed, h);
}

fn source_dropdown(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    if h.skins.is_empty() {
        th::note(ui, "No skins were found. Open one from File, and it can be mixed with others found later.");
        return;
    }
    let names: Vec<String> = h.skins.iter().map(|(l, _)| l.strip_suffix(" (osu!lazer)").unwrap_or(l).to_string()).collect();
    let tags: Vec<&str> = h.skins.iter().map(|(_, p)| crate::paths::skin_source(p)).collect();
    let cur = ed.mix.source.as_ref().and_then(|s| h.skins.iter().position(|(_, p)| Path::new(p) == s.as_path()));
    let (label, tag) = match (cur, &ed.mix.source) {
        (Some(i), _) => (names[i].clone(), tags[i]),
        (None, Some(s)) => (s.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), "imported"),
        (None, None) => ("Choose a skin...".to_string(), ""),
    };
    if let Some(th::Picked::Item(i)) = th::dropdown_row_tagged(ui, "mix-source", "Take parts from", &label, tag, &names, &tags, None) {
        let path = PathBuf::from(&h.skins[i].1);
        // the open skin itself: its own folder (an .osk of it is not unpacked again over its edits)
        let dir = game::realm::skin_copy_dir(&path).unwrap_or_else(|| path.clone());
        let own = (ed.dir.as_deref() == Some(dir.as_path()) || ed.packed_from.as_deref() == Some(path.as_path())).then(|| (ed.dir.clone().unwrap_or_default(), ed.filling()));
        ed.mix.source = Some(path.clone());
        ed.mix.chosen.clear();
        read_side(ed, h, 1, path, own);
    }
}

/// The parts, by group: a group folds open from its row, whose switch takes all of it.
fn parts_list(ui: &mut Ui, ed: &mut SkinEditor) {
    let mut toggle_group: Option<&'static str> = None;
    let mut fold: Option<&'static str> = None;
    let mut toggle_part: Option<usize> = None;
    let m = &ed.mix;
    for g in groups() {
        let idx: Vec<usize> = (0..PARTS.len()).filter(|&i| PARTS[i].group == g).collect();
        let n_on = idx.iter().filter(|i| m.chosen.contains(i)).count();
        let open = m.open.contains(g);
        let (fold_clicked, switch_clicked) = group_row(ui, g, n_on, idx.len(), open);
        if fold_clicked {
            fold = Some(g);
        }
        if switch_clicked {
            toggle_group = Some(g);
        }
        if open {
            for &i in &idx {
                if part_row(ui, m, i) {
                    toggle_part = Some(i);
                }
            }
        }
    }
    let m = &mut ed.mix;
    if let Some(g) = fold {
        if !m.open.remove(g) {
            m.open.insert(g);
        }
    }
    if let Some(g) = toggle_group {
        let idx: Vec<usize> = (0..PARTS.len()).filter(|&i| PARTS[i].group == g).collect();
        let all = idx.iter().all(|i| m.chosen.contains(i));
        for i in idx {
            if all {
                m.chosen.remove(&i);
            } else {
                m.chosen.insert(i);
            }
        }
    }
    if let Some(i) = toggle_part {
        if !m.chosen.remove(&i) {
            m.chosen.insert(i);
        }
    }
}

const ROW_H: f32 = 40.0;
const BOX: f32 = 30.0;

/// A group's row: the chevron and name (a click folds it open or shut), how many of its parts are chosen, and a switch for all of
/// them. Returns (folded, switched).
fn group_row(ui: &mut Ui, name: &str, on: usize, total: usize, open: bool) -> (bool, bool) {
    let width = ui.available_width() - 22.0;
    let (r, _) = ui.allocate_exact_size(Vec2::new(width + 22.0, ROW_H + 4.0), Sense::hover());
    let r = Rect::from_min_size(r.min + Vec2::new(12.0, 2.0), Vec2::new(width, ROW_H));
    let id = ui.scope_id().with(("mix-group", name));
    let sw = Rect::from_min_max(Pos2::new(r.right() - 9.0 - 64.0, r.top()), r.max);
    let fold_r = Rect::from_min_max(r.min, Pos2::new(sw.left(), r.bottom()));
    let fresp = ui.interact(fold_r, id.with("fold"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let sresp = ui.interact(sw, id.with("all"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if on == total { "Take none of these" } else { "Take all of these" });
    let hov = th::ease(ui, id.with("h"), fresp.hovered());
    if hov > 0.01 {
        ui.painter().rect_filled(r, CornerRadius::same(5), Color32::from_rgba_unmultiplied(DARK2.r(), DARK2.g(), DARK2.b(), (hov * 255.0) as u8));
    }
    let c = Pos2::new(r.left() + 16.0, r.center().y);
    let pts = if open { vec![c + Vec2::new(-5.0, -2.5), c + Vec2::new(0.0, 2.5), c + Vec2::new(5.0, -2.5)] } else { vec![c + Vec2::new(-2.5, -5.0), c + Vec2::new(2.5, 0.0), c + Vec2::new(-2.5, 5.0)] };
    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.8, CONTENT2)));
    ui.painter().text(Pos2::new(r.left() + 34.0, r.center().y), Align2::LEFT_CENTER, name, FontId::new(15.0, th::semibold()), CONTENT1);
    if on > 0 {
        let count = if total == 1 { "taken".to_string() } else { format!("{on} of {total}") };
        ui.painter().text(Pos2::new(sw.left() - 4.0, r.center().y), Align2::RIGHT_CENTER, count, FontId::new(12.5, FontFamily::Proportional), LIGHT3);
    }
    th::draw_switch(ui, id, Pos2::new(r.right() - 9.0, r.center().y), on == total, sresp.hovered());
    (fresp.clicked(), sresp.clicked())
}

/// A part's row: its name, what the open skin has of it and what the other skin has, and its switch. Returns whether it was clicked.
fn part_row(ui: &mut Ui, m: &MixState, i: usize) -> bool {
    let part = &PARTS[i];
    let width = ui.available_width() - 22.0;
    let (r, resp) = ui.allocate_exact_size(Vec2::new(width + 22.0, ROW_H), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let r = Rect::from_min_size(r.min + Vec2::new(12.0, 1.0), Vec2::new(width, ROW_H - 2.0));
    let id = ui.scope_id().with(("mix-part", i));
    let hov = th::ease(ui, id.with("h"), resp.hovered());
    if hov > 0.01 {
        ui.painter().rect_filled(r, CornerRadius::same(5), Color32::from_rgba_unmultiplied(DARK2.r(), DARK2.g(), DARK2.b(), (hov * 160.0) as u8));
    }
    // from the right: the switch, the other skin's part, an arrow, the open skin's part
    let sw_right = r.right() - 9.0;
    let src_box = Rect::from_center_size(Pos2::new(sw_right - 56.0 - 14.0 - BOX / 2.0, r.center().y), Vec2::splat(BOX));
    let arrow_x = src_box.left() - 11.0;
    let dst_box = Rect::from_center_size(Pos2::new(arrow_x - 11.0 - BOX / 2.0, r.center().y), Vec2::splat(BOX));
    let has_target = m.sides[0].is_some();
    if has_target {
        draw_box(ui, m.sides[0].as_ref(), i, dst_box);
        let a = Pos2::new(arrow_x, r.center().y);
        ui.painter().line_segment([a - Vec2::new(4.0, 0.0), a + Vec2::new(4.0, 0.0)], Stroke::new(1.4, LIGHT3));
        ui.painter().add(egui::Shape::line(vec![a + Vec2::new(1.0, -3.0), a + Vec2::new(4.0, 0.0), a + Vec2::new(1.0, 3.0)], Stroke::new(1.4, LIGHT3)));
    }
    draw_box(ui, m.sides[1].as_ref(), i, src_box);
    let name_left = r.left() + 34.0;
    let name_right = if has_target { dst_box.left() } else { src_box.left() } - 10.0;
    let budget = (name_right - name_left).max(24.0);
    // a long name goes on two lines (smaller) rather than being cut
    let font = FontId::new(14.0, FontFamily::Proportional);
    if ui.painter().layout_no_wrap(part.label.to_string(), font.clone(), CONTENT2).size().x <= budget {
        ui.painter().text(Pos2::new(name_left, r.center().y), Align2::LEFT_CENTER, part.label, font, CONTENT2);
    } else {
        let small = FontId::new(13.0, FontFamily::Proportional);
        let g = ui.painter().layout(part.label.to_string(), small.clone(), CONTENT2, budget);
        if g.rows.len() <= 2 {
            ui.painter().galley(Pos2::new(name_left, r.center().y - g.size().y / 2.0), g, CONTENT2);
        } else {
            let shown = th::fit_text(ui.painter(), part.label, &small, budget);
            ui.painter().text(Pos2::new(name_left, r.center().y), Align2::LEFT_CENTER, shown, small, CONTENT2);
        }
    }
    th::draw_switch(ui, id, Pos2::new(sw_right, r.center().y), m.chosen.contains(&i), resp.hovered());
    let n = m.sides[1].as_ref().map_or(0, |s| s.survey.counts[i]);
    let tip = match part.what {
        What::Pictures(name) if n == 0 => format!("{name}: the other skin has none, so osu! uses its default."),
        What::Pictures(name) => format!("{name}: {n} file{}", if n == 1 { "" } else { "s" }),
        What::HitFont | What::ScoreFont if n == 0 => "The other skin has none of its own: osu!'s default numbers.".into(),
        What::HitFont => "The numbers on the hit circles, with HitCirclePrefix and HitCircleOverlap.".into(),
        What::ScoreFont => "The numbers of the score and the combo, with their prefixes and overlaps.".into(),
        What::Sounds if n == 0 => "The other skin has no hitsounds of its own: osu!'s default ones.".into(),
        What::Sounds => format!("{n} hitsound files, and LayeredHitSounds."),
        What::ComboColors => "The combo colors in skin.ini.".into(),
        What::SliderColors => "SliderBorder and SliderTrackOverride in skin.ini.".into(),
        What::SpinnerSettings => "SpinnerFrequencyModulate, SpinnerNoBlink, SpinnerFadePlayfield and SpinnerBackground in skin.ini.".into(),
    };
    let clicked = resp.clicked();
    resp.on_hover_text(tip);
    clicked
}

/// One side's part in a small box: its picture, its colors, how many sounds it has, or a dash when there is none.
fn draw_box(ui: &Ui, side: Option<&Side>, i: usize, b: Rect) {
    let p = ui.painter();
    p.rect_filled(b, CornerRadius::same(3), Color32::from_gray(0x2a));
    let Some(side) = side else { return };
    let ini = &side.survey.ini;
    let swatches = |cols: &[[u8; 3]]| {
        let n = cols.len().clamp(1, 4);
        let cell = (b.width() - 6.0) / n as f32;
        for (k, c) in cols.iter().take(4).enumerate() {
            let s = Rect::from_min_size(Pos2::new(b.left() + 3.0 + cell * k as f32, b.top() + 8.0), Vec2::new(cell - 2.0, b.height() - 16.0));
            p.rect_filled(s, CornerRadius::same(2), Color32::from_rgb(c[0], c[1], c[2]));
        }
    };
    let dash = || {
        p.line_segment([b.center() - Vec2::new(5.0, 0.0), b.center() + Vec2::new(5.0, 0.0)], Stroke::new(1.5, LIGHT4));
    };
    match PARTS[i].what {
        What::ComboColors => swatches(&ini.combos),
        What::SliderColors => {
            let cols: Vec<[u8; 3]> = [ini.slider_border, ini.slider_track_override].into_iter().flatten().collect();
            if cols.is_empty() {
                dash();
            } else {
                swatches(&cols);
            }
        }
        What::SpinnerSettings => {
            p.text(b.center(), Align2::CENTER_CENTER, "ini", FontId::new(11.0, FontFamily::Proportional), LIGHT3);
        }
        What::Sounds => match side.survey.counts[i] {
            0 => dash(),
            n => {
                p.text(b.center(), Align2::CENTER_CENTER, n.to_string(), FontId::new(12.0, th::semibold()), CONTENT2);
            }
        },
        _ => match side.thumbs.get(&i) {
            Some(Some((t, sz))) => {
                let fit = (BOX / sz[0].max(1) as f32).min(BOX / sz[1].max(1) as f32);
                let size = Vec2::new(sz[0] as f32 * fit, sz[1] as f32 * fit).min(Vec2::splat(BOX));
                p.image(t.id(), Rect::from_center_size(b.center(), size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            Some(None) => {
                p.text(b.center(), Align2::CENTER_CENTER, "blank", FontId::new(12.0, FontFamily::Proportional), LIGHT3);
            }
            None if side.survey.counts[i] == 0 => dash(),
            None => {}
        },
    }
}

fn actions(ui: &mut Ui, ed: &mut SkinEditor, h: &mut Host) {
    let m = &ed.mix;
    let parts: Vec<usize> = {
        let mut v: Vec<usize> = m.chosen.iter().copied().collect();
        v.sort();
        v
    };
    let source_dir = m.sides[1].as_ref().map(|s| s.survey.dir.clone());
    let target = ed.dir.clone();
    let same = source_dir.is_some() && source_dir == target;
    th::subsection_header(ui, "Into this skin");
    let can_bring = !parts.is_empty() && target.is_some() && !same && !m.busy;
    let tip = if target.is_none() {
        "Open a skin on the Elements page to bring parts into it."
    } else if same {
        "These are the parts of the skin that is open."
    } else {
        "This skin's files of these parts are replaced by the other skin's (a part it does not have is taken out, so osu! uses its default). Undo the last mix puts them back."
    };
    if th::button_wide(ui, "Bring them into this skin", Kind::Purple, can_bring).on_hover_text(tip).clicked() {
        if let (Some(source), Some(target)) = (source_dir.clone(), target.clone()) {
            // a picture with edits not saved yet that the mix would replace is not lost
            let plan = plan(&source, &target, &parts);
            let touched: HashSet<&Path> = plan.remove.iter().map(|p| p.as_path()).chain(plan.copy.iter().map(|(_, to)| to.as_path())).collect();
            match ed.unsaved_pictures().into_iter().find(|p| touched.contains(p.as_path())) {
                Some(p) => *h.status = format!("Save or undo the edits of {} first: the mix replaces it.", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                None => {
                    let (filling, parts) = (ed.filling(), parts.clone());
                    ed.mix.busy = true;
                    *h.status = "Mixing...".into();
                    let tx = h.tx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(Msg::MixDone(mix_into(&source, &target, &parts, filling)));
                    });
                }
            }
        }
    }
    if ed.last_mix {
        if let Some(dir) = ed.dir.clone() {
            if th::button_wide(ui, "Undo the last mix", Kind::Dark, !ed.mix.busy).on_hover_text("Put back every file the last mix took out, changed or made").clicked() {
                crate::skin_editor::undo_batch(ed, h, &dir);
                if ed.ini.dirty {
                    *h.status += " (skin.ini has changes of its own that are not saved: they are kept)";
                } else {
                    ed.ini = SkinIniDoc::load_from_dir(&dir);
                }
                ed.mix.target_for = None;
            }
        }
    }
    th::subsection_header(ui, "A new skin");
    let mut name = std::mem::take(&mut ed.mix.name);
    th::text_row(ui, "mix-new-name", "Name", &mut name);
    ed.mix.name = name;
    let can_make = !parts.is_empty() && !folder_name(&ed.mix.name).is_empty() && !ed.mix.busy;
    let make_tip = "A skin of just these parts (and the other skin's author and version), made in Skin Studio's own skins folder and opened here. Bring parts of more skins into it from here, and use Export .osk to put it in osu!.";
    if th::button_wide(ui, "Make a new skin of them", Kind::Dark, can_make).on_hover_text(make_tip).clicked() {
        match (source_dir, crate::paths::new_skins_dir()) {
            (Some(source), Some(parent)) => {
                let name = ed.mix.name.clone();
                ed.mix.busy = true;
                let tx = h.tx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(Msg::MixDone(make_skin(&source, &parent, &name, &parts)));
                });
            }
            _ => *h.status = "There is nowhere to make the skin (no settings folder).".into(),
        }
    }
}

/// Takes parts from the skin at `path` (for looking at the page without clicking: `SKIN_STUDIO_MIX`), with the groups named in
/// `open` (by name, `,` between them) open and chosen.
pub fn take_from(ed: &mut SkinEditor, h: &mut Host, path: PathBuf, open: &str) {
    ed.mix.source = Some(path.clone());
    for g in open.split(',').map(str::trim).filter(|g| !g.is_empty()) {
        if let Some(g) = groups().into_iter().find(|x| x.eq_ignore_ascii_case(g)) {
            ed.mix.open.insert(g);
            ed.mix.chosen.extend((0..PARTS.len()).filter(|&i| PARTS[i].group == g));
        }
    }
    read_side(ed, h, 1, path, None);
}

/// For the layout audit: the page with both sides read at once (no thumbnails), every group open and every part chosen.
#[cfg(test)]
pub fn fill_for_audit(ed: &mut SkinEditor, source: &Path) {
    let survey = |dir: &Path| {
        let (listing, ini) = (Listing::read(dir), SkinIniDoc::load_from_dir(dir));
        let counts = PARTS.iter().map(|p| listing.of(p.what, &ini).len()).collect();
        Survey { dir: dir.to_path_buf(), counts, ini }
    };
    let m = &mut ed.mix;
    m.source = Some(source.to_path_buf());
    m.sides[1] = Some(Side { survey: survey(source), thumbs: HashMap::new() });
    m.target_for = ed.dir.clone();
    m.sides[0] = ed.dir.as_deref().map(|d| Side { survey: survey(d), thumbs: HashMap::new() });
    m.open = groups().into_iter().collect();
    m.chosen = (0..PARTS.len()).collect();
    m.name = "A new skin with a name far too long for the row it is typed in".into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::Studio;

    fn png(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        engine::edit::save_png(p, &engine::img::Img::new(4, 4)).unwrap();
    }

    fn part(what: What) -> usize {
        PARTS.iter().position(|p| p.what == what).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = Listing::read(dir).files.into_iter().map(|(rel, _)| rel).collect();
        v.sort();
        v
    }

    #[test]
    fn a_part_replaces_every_frame_and_resolution_and_comes_back_with_undo() {
        let root = std::env::temp_dir().join(format!("ss-mix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b) = (root.join("a"), root.join("b"));
        // the open skin: an animated @2x overlay and a still 1x one, a hit circle font in a folder, its own cursor
        for f in ["hitcircleoverlay-0@2x.png", "hitcircleoverlay-1@2x.png", "hitcircleoverlay.png", "nums/n-0.png", "nums/n-1@2x.png", "cursor.png"] {
            png(&a.join(f));
        }
        let a_ini = "[General]\r\nName: A\r\n// keep this\r\nSomethingElse: 7\r\n\r\n[Fonts]\r\nHitCirclePrefix: nums/n\r\n";
        std::fs::write(a.join("skin.ini"), a_ini).unwrap();
        // the other skin: a still overlay, numbers at the default prefix, a hitsound, no cursor
        for f in ["hitcircleoverlay@2x.png", "default-0.png", "default-1.png"] {
            png(&b.join(f));
        }
        std::fs::write(b.join("normal-hitclap.wav"), b"RIFF").unwrap();
        std::fs::write(b.join("skin.ini"), "[General]\nName: B\nCursorRotate: 0\n[Colours]\nCombo1: 1,2,3\n").unwrap();
        let before = names(&a);
        let parts = [part(What::Pictures("hitcircleoverlay")), part(What::HitFont), part(What::Sounds), part(What::Pictures("cursor")), part(What::ComboColors)];
        let done = mix_into(&b, &a, &parts, None).unwrap();
        assert!(done.ini_from.is_some());
        assert_eq!(names(&a), ["default-0.png", "default-1.png", "hitcircleoverlay@2x.png", "normal-hitclap.wav", "skin.ini"]);
        let ini = SkinIniDoc::load_from_dir(&a);
        assert_eq!((ini.name.as_str(), ini.hit_circle_prefix.as_str(), ini.cursor_rotate, ini.combos.clone()), ("A", "default", false, vec![[1, 2, 3]]));
        // only the lines of the settings that changed are touched: the comment, the unknown key and the line endings stay
        let text = std::fs::read_to_string(a.join("skin.ini")).unwrap();
        assert!(text.starts_with("[General]\r\nName: A\r\n// keep this\r\nSomethingElse: 7\r\nCursorRotate: 0\r\n"), "{text:?}");
        assert!(text.contains("[Fonts]\r\nHitCirclePrefix: default\r\n") && text.contains("[Colours]\r\nCombo1: 1,2,3\r\n"), "{text:?}");
        // undo puts the open skin back as it was
        let mut st = Studio::new(egui::Context::default());
        st.skin_ed.dir = Some(a.clone());
        st.with_editor(|ed, h| crate::skin_editor::undo_batch(ed, h, &a));
        assert_eq!(names(&a), before);
        assert_eq!(SkinIniDoc::load_from_dir(&a).hit_circle_prefix, "nums/n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_skin_has_just_the_parts_and_a_font_shared_with_a_kept_one_stays() {
        let root = std::env::temp_dir().join(format!("ss-mix-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b) = (root.join("a"), root.join("b"));
        for f in ["sliderb0@2x.png", "sliderb1@2x.png", "reversearrow.png", "score-0.png", "score-x.png"] {
            png(&b.join(f));
        }
        std::fs::write(b.join("skin.ini"), "[General]\nName: B\nAuthor: someone\nVersion: 2.5\nSliderBallFlip: 0\n").unwrap();
        let done = make_skin(&b, &root, "New: one?", &[part(What::Pictures("sliderb"))]).unwrap();
        let made = done.made.unwrap();
        assert_eq!(made, root.join("New one"));
        assert_eq!(names(&made), ["skin.ini", "sliderb0@2x.png", "sliderb1@2x.png"]);
        let ini = SkinIniDoc::load_from_dir(&made);
        assert_eq!((ini.name.as_str(), ini.author.as_str(), ini.version.as_str(), ini.slider_ball_flip), ("New: one?", "someone", "2.5", false));
        assert!(make_skin(&b, &root, "New one", &[]).is_err(), "a skin of that name is there already");
        // a hit circle font at the score font's prefix is not taken out when only the score font is replaced
        for f in ["score-0.png", "score-1.png"] {
            png(&a.join(f));
        }
        std::fs::write(a.join("skin.ini"), "[Fonts]\nHitCirclePrefix: score\n").unwrap();
        let p = plan(&b, &a, &[part(What::ScoreFont)]);
        assert!(p.remove.is_empty(), "{:?}", p.remove);
        let _ = std::fs::remove_dir_all(&root);
    }
}
