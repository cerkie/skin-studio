//! The files of a skin: 1x and @2x pairs, frames, backups and undo records, listing and sorting pictures, and filling a folder from an .osk.
use super::*;

/// Whether two pictures are the 1x and the @2x of one element (`name.png` and `name@2x.png` in one folder).
pub(super) fn is_pair(a: &Path, b: &Path) -> bool {
    let base = |p: &Path| {
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        match stem.strip_suffix("@2x") {
            Some(s) => (s.to_string(), true),
            None => (stem, false),
        }
    };
    let ((sa, a2), (sb, b2)) = (base(a), base(b));
    a.parent() == b.parent() && sa == sb && a2 != b2
}

/// Whether two pictures are frames of one animation at one resolution (`hitcircleoverlay-0.png` and `hitcircleoverlay-3.png`).
pub(super) fn is_frame_sibling(a: &Path, b: &Path) -> bool {
    let part = |p: &Path| engine::elements::split_name(&p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
    let ((ba, fa, ha), (bb, fb, hb)) = (part(a), part(b));
    a.parent() == b.parent() && ba == bb && ha == hb && fa.is_some() && fb.is_some() && fa != fb
}

/// How many pixels of a picture one of `from`'s is (2 from a 1x picture to an @2x one, 0.5 back, 1 between two of one resolution).
pub(super) fn resolution_ratio(from: &Path, to: &Path) -> f32 {
    let hd = |p: &Path| p.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase().ends_with("@2x"));
    match (hd(from), hd(to)) {
        (false, true) => 2.0,
        (true, false) => 0.5,
        _ => 1.0,
    }
}

/// The path of the 1x of an @2x picture (`None` for a picture that is not an @2x).
pub(super) fn one_x_of(path: &Path) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_string_lossy().to_string();
    let base = stem.strip_suffix("@2x").or_else(|| stem.strip_suffix("@2X"))?;
    Some(path.with_file_name(format!("{base}.png")))
}

/// Writes the 1x of an @2x picture next to it, area-averaged down to half the size (the first original of a 1x it replaces is kept in
/// `.skin-studio-backup`). Returns where it went.
pub(super) fn write_1x(path_2x: &Path, img: &Img, output: edit::Output) -> Result<PathBuf, String> {
    let dest = one_x_of(path_2x).ok_or("not an @2x picture")?;
    back_up_once(&dest)?;
    let small = edit::resize(img, img.w.div_ceil(2).max(1), img.h.div_ceil(2).max(1), Resample::Smooth);
    edit::save_png_with(&dest, &small, output)?;
    Ok(dest)
}

/// Copies a file into `.skin-studio-backup` next to it, unless the first original is there already.
pub fn back_up_once(path: &Path) -> Result<(), String> {
    if let (Some(dir), Some(name)) = (path.parent(), path.file_name()) {
        let kept = dir.join(".skin-studio-backup").join(name);
        if path.is_file() && !kept.exists() {
            std::fs::create_dir_all(dir.join(".skin-studio-backup")).map_err(|e| e.to_string())?;
            std::fs::copy(path, &kept).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// What a change to many files at once (a batch of edits, a mix) changes, kept in `.skin-studio-backup/last-batch` so that it can be
/// undone: each file as it was before (`keep`, called before a file is changed, written over or removed) and the files it made
/// (`.made`). `.kind` says which change it was ("batch" or "mix"), for the button that undoes it.
pub struct UndoRecord {
    dir: PathBuf,
    undo: PathBuf,
    made: Vec<String>,
}

impl UndoRecord {
    pub fn start(dir: &Path, kind: &str) -> UndoRecord {
        let undo = dir.join(".skin-studio-backup").join("last-batch");
        let _ = std::fs::remove_dir_all(&undo);
        let _ = std::fs::create_dir_all(&undo);
        let _ = std::fs::write(undo.join(".kind"), kind);
        UndoRecord { dir: dir.to_path_buf(), undo, made: Vec::new() }
    }

    /// `p` is about to change: keep it as it is (once: what counts is how it was before the change began).
    pub fn keep(&mut self, p: &Path) {
        let Ok(rel) = p.strip_prefix(&self.dir) else { return };
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        let to = self.undo.join(rel);
        if to.exists() || self.made.contains(&rel_s) {
            return;
        }
        if p.is_file() {
            if let Some(par) = to.parent() {
                let _ = std::fs::create_dir_all(par);
            }
            let _ = std::fs::copy(p, &to);
        } else {
            self.made.push(rel_s);
        }
    }

    pub fn finish(self) {
        if !self.made.is_empty() {
            let _ = std::fs::write(self.undo.join(".made"), self.made.join("\n"));
        }
    }
}

/// The folder of a skin from the skin lists, with all its files in it: one of osu!lazer's is copied out of its store first, an .osk
/// is unpacked (both only when that was not done before). Slow for a skin not copied out yet: run it on a worker.
pub fn ready_folder(path: &Path) -> Result<PathBuf, String> {
    if let Some(dest) = game::realm::skin_copy_dir(path) {
        if let Some(jobs) = crate::paths::skin_copy_plan(path) {
            use rayon::prelude::*;
            jobs.par_iter().try_for_each(|(s, t)| game::realm::copy_file(s, t))?;
            game::realm::mark_skin_copied(&dest)?;
        }
        return Ok(dest);
    }
    if path.is_dir() {
        return Ok(path.to_path_buf());
    }
    let (dir, filling) = osk_folder(path)?;
    if let Some(f) = filling {
        f.finish()?;
    }
    Ok(dir)
}

/// The thumbnails being made are those of this list (`SkinEditor::thumb_gen`); older workers stop.
pub(super) static THUMB_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Every picture of a skin folder (the folder itself and one level of folders below it), by name. Only the folder is read: the sizes
/// come with the thumbnails (`got_thumb`).
/// Whether a filename is an editable skin picture (PNG or JPEG).
pub(super) fn is_picture_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.ends_with(".png") || low.ends_with(".jpg") || low.ends_with(".jpeg")
}

/// Load a PNG (using the fast parallel engine decoder) or JPEG (via `image`, premultiplied RGBA32F).
pub(super) fn load_picture(path: &Path) -> Result<Img, String> {
    let is_jpg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    if !is_jpg {
        return edit::load_png(path);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let rgba = image::load_from_memory(&bytes).map_err(|e| format!("{}: {e}", path.display()))?.to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    const INV: f32 = 1.0 / 255.0;
    let px: Vec<[f32; 4]> = rgba.as_raw().as_chunks::<4>().0.iter().map(|c| {
        let a = c[3] as f32 * INV;
        [c[0] as f32 * INV * a, c[1] as f32 * INV * a, c[2] as f32 * INV * a, a]
    }).collect();
    Ok(Img { w, h, px })
}

/// Save a PNG (with engine dithering/8-bit rules) or JPEG (quality 92, flattened on black).
pub(super) fn save_picture(path: &Path, img: &Img, output: edit::Output) -> Result<(), String> {
    let is_jpg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    if !is_jpg {
        return edit::save_png_with(path, img, output);
    }
    let mut rgb = Vec::with_capacity(img.w * img.h * 3);
    for p in &img.px {
        rgb.push((p[0].clamp(0.0, 1.0) * 255.0).round() as u8);
        rgb.push((p[1].clamp(0.0, 1.0) * 255.0).round() as u8);
        rgb.push((p[2].clamp(0.0, 1.0) * 255.0).round() as u8);
    }
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(f), 92);
    enc.encode(&rgb, img.w as u32, img.h as u32, image::ExtendedColorType::Rgb8).map_err(|e| format!("{}: {e}", path.display()))
}

pub(super) fn list_pngs(dir: &Path) -> Vec<AssetFile> {
    let mut out = vec![];
    let mut visit = |d: &Path, prefix: &str| {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if e.file_type().is_ok_and(|t| t.is_file()) && is_picture_name(&name) {
                    out.push(AssetFile { name: format!("{prefix}{name}"), size: None, path: e.path() });
                }
            }
        }
    };
    visit(dir, "");
    if let Ok(rd) = std::fs::read_dir(dir) {
        let subs: Vec<PathBuf> = rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && !e.file_name().to_string_lossy().starts_with('.')).map(|e| e.path()).collect();
        for s in subs {
            let prefix = format!("{}/", s.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            visit(&s, &prefix);
        }
    }
    sort_files(&mut out);
    out
}

/// The pictures of the skin itself first, then those of each sub folder (fonts, numbers...) together.
fn sort_files(out: &mut [AssetFile]) {
    out.sort_by_key(|a| {
        let n = a.name.to_lowercase();
        match n.rsplit_once('/') {
            Some((folder, file)) => (1, folder.to_string(), file.to_string()),
            None => (0, String::new(), n),
        }
    });
}

/// The same list as `list_pngs` gives once they are there, from the files that are going to be put in `dir` (`Filling`).
pub(super) fn planned_pngs<'a>(dir: &Path, dests: impl Iterator<Item = &'a PathBuf>) -> Vec<AssetFile> {
    let mut out: Vec<AssetFile> = dests
        .filter_map(|to| {
            let rel: Vec<String> = to.strip_prefix(dir).ok()?.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
            let name = match rel.as_slice() {
                [file] => file.clone(),
                [sub, file] if !sub.starts_with('.') => format!("{sub}/{file}"),
                _ => return None,
            };
            is_picture_name(&name).then(|| AssetFile { name, size: None, path: to.clone() })
        })
        .collect();
    sort_files(&mut out);
    out
}

/// Where a file of a skin that is still being put in its folder comes from: a file of osu!lazer's store, or an entry of an .osk
/// (its index and size).
pub(super) enum Src {
    File(PathBuf),
    Zip(usize, u64),
}

/// A skin opened before its files are all in its folder: one of osu!lazer's (copied out of its store) or an .osk (unpacked). It
/// opens at once from its list of files; the thumbnail workers put the files in place, a picture opened first is put there when
/// it is opened, and packing or scanning the skin puts the rest there first. A stamp marks the folder done.
pub struct Filling {
    pub(super) archive: Option<PathBuf>,
    pub(super) jobs: Vec<(Src, PathBuf)>,
    pub(super) stamp: PathBuf,
}

pub(super) type Zip = zip::ZipArchive<std::fs::File>;

impl Filling {
    /// One file. `zip` is the archive open on this thread (opened the first time it is needed). A file already there stays (it is
    /// done, or an edit of it); a file is written under another name and renamed, so a file cut short never looks done.
    pub(super) fn put(&self, zip: &mut Option<Zip>, src: &Src, to: &Path) -> Result<(), String> {
        match src {
            Src::File(s) => game::realm::copy_file(s, to),
            Src::Zip(i, _) => {
                if to.exists() {
                    return Ok(());
                }
                if zip.is_none() {
                    let osk = self.archive.as_deref().ok_or("no archive")?;
                    let f = std::fs::File::open(osk).map_err(|e| format!("{}: {e}", osk.display()))?;
                    *zip = Some(zip::ZipArchive::new(f).map_err(|e| format!("{}: {e}", osk.display()))?);
                }
                let mut entry = zip.as_mut().unwrap().by_index(*i).map_err(|e| e.to_string())?;
                if let Some(p) = to.parent() {
                    std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
                }
                let part = game::realm::partial_name(to);
                let mut out = std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
                std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                drop(out);
                std::fs::rename(&part, to).map_err(|e| format!("{}: {e}", to.display()))
            }
        }
    }

    /// Every file still missing, on a few threads, and the stamp.
    pub fn finish(&self) -> Result<(), String> {
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            let workers: Vec<_> = (0..worker_count())
                .map(|_| {
                    s.spawn(|| -> Result<(), String> {
                        let mut zip = None;
                        while let Some((src, to)) = self.jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                            self.put(&mut zip, src, to)?;
                        }
                        Ok(())
                    })
                })
                .collect();
            workers.into_iter().try_for_each(|w| w.join().unwrap_or_else(|_| Err("stopped".into())))
        })?;
        std::fs::write(&self.stamp, b"").map_err(|e| e.to_string())
    }
}

pub(super) fn worker_count() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8)
}

/// The skins inside a folder that is not a skin itself but holds several (osu!stable's Skins folder): its sub folders that have a
/// skin.ini or pictures. Empty for a skin folder.
pub fn skins_inside(dir: &Path) -> Vec<PathBuf> {
    let is_png = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    let own = entries.iter().any(|p| p.is_file() && (is_png(p) || p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("skin.ini"))));
    if own {
        return vec![];
    }
    let mut skins: Vec<PathBuf> = entries
        .into_iter()
        .filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .filter(|p| std::fs::read_dir(p).is_ok_and(|rd| rd.flatten().any(|e| {
            let q = e.path();
            q.is_file() && (is_png(&q) || e.file_name().to_string_lossy().eq_ignore_ascii_case("skin.ini"))
        })))
        .collect();
    skins.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default());
    // a skin with one sub folder of pictures (fonts/) is still one skin
    if skins.len() < 2 {
        return vec![];
    }
    skins
}

/// An .osk (or .zip) is unpacked next to the other temporary files, into a folder of its own that is kept between runs: while the
/// .osk has not changed since it was unpacked (a stamp in the folder says when), that folder is used as it is. Else the folder is
/// emptied and what the archive holds becomes a `Filling`.
pub(super) fn osk_folder(osk: &Path) -> Result<(PathBuf, Option<Filling>), String> {
    let stem = osk.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "skin".into());
    let dir = game::work_dir().join("edit").join(stem);
    let stamp = dir.join(".skin-studio-unpacked");
    let time = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if time(&stamp).zip(time(osk)).is_some_and(|(s, o)| s >= o) {
        return Ok((dir, None));
    }
    let _ = std::fs::remove_dir_all(&dir);
    let f = std::fs::File::open(osk).map_err(|e| format!("{}: {e}", osk.display()))?;
    let mut zip = zip::ZipArchive::new(f).map_err(|e| format!("{}: {e}", osk.display()))?;
    let mut jobs = Vec::new();
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i).map_err(|e| e.to_string())?;
        // (a name that would leave the folder is left out)
        if let Some(rel) = e.enclosed_name().filter(|_| !e.is_dir()) {
            jobs.push((Src::Zip(i, e.size()), dir.join(rel)));
        }
    }
    Ok((dir, Some(Filling { archive: Some(osk.to_path_buf()), jobs, stamp })))
}
