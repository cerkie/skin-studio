//! Legacy-format skins (folders or .osk/.zip): skin.ini, element lookup with @2x and animation frames, and packing
//! of the gameplay elements into one texture sheet.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct Ini {
    /// section (lowercase) -> key (lowercase) -> value
    pub sections: HashMap<String, HashMap<String, String>>,
}

impl Ini {
    pub fn parse(text: &str) -> Ini {
        let mut ini = Ini::default();
        let mut sec = String::new();
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                sec = line[1..line.len() - 1].to_lowercase();
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let v = v.split("//").next().unwrap_or("").trim();
                ini.sections.entry(sec.clone()).or_default().insert(k.trim().to_lowercase(), v.to_string());
            }
        }
        ini
    }

    pub fn get(&self, sec: &str, key: &str) -> Option<&str> {
        self.sections.get(sec)?.get(&key.to_lowercase()).map(|s| s.as_str())
    }

    pub fn color(&self, key: &str) -> Option<[f32; 3]> {
        let v: Vec<f32> = self.get("colours", key)?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        (v.len() >= 3).then(|| [v[0], v[1], v[2]])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Legacy,
    Argon { pro: bool },
}
/// In-memory unsaved overrides applied on top of a `Skin` without writing to disk.
#[derive(Clone, Debug, Default)]
pub struct SkinOverlay {
    /// Element image overrides keyed by lowercase relative path (e.g. `"hitcircle@2x.png"`, `"cursor.png"`):
    /// `(premultiplied RGBA8, width, height)`.
    pub images: HashMap<String, (Vec<u8>, u32, u32)>,
    /// Optional unsaved `skin.ini` override text.
    pub ini: Option<String>,
    /// Monotonic revision counter so caches know when the overlay changed.
    pub rev: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Skin {
    pub style: Style,
    pub name: String,
    pub root: PathBuf,
    pub ini: Ini,
    /// Fallback skins, searched after this one.
    pub fallbacks: Vec<Skin>,
    files: HashMap<String, PathBuf>,
    /// Optional live in-memory overlay (unsaved edits, skin.ini changes, element creator, mix preview).
    pub overlay: Option<std::sync::Arc<SkinOverlay>>,
}
fn index(dir: &Path, base: &Path, out: &mut HashMap<String, PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        // (the entry's own type: asking the path would read the file system again for every file)
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            index(&p, base, out);
        } else if let Ok(rel) = p.strip_prefix(base) {
            out.insert(rel.to_string_lossy().replace('\\', "/").to_lowercase(), p.clone());
        }
    }
}

impl Skin {
    /// A skin folder, or an .osk/.zip (extracted once into the cache directory).
    /// lazer's built-in Argon skin (drawn procedurally, see `argon.rs`); `pro` hides the Great judgement.
    pub fn argon(pro: bool) -> Skin {
        Skin { style: Style::Argon { pro }, name: if pro { "Argon Pro".into() } else { "Argon".into() }, ..Default::default() }
    }

    pub fn open(path: &Path) -> Result<Skin, String> {
        match path.to_string_lossy().to_lowercase().as_str() {
            "argon" => return Ok(Skin::argon(true)),
            "argon-pro" | "argon pro" | "argonpro" => return Ok(Skin::argon(true)),
            _ => {}
        }
        // a skin of osu!lazer's database (`realm::skin_path`) is read where lazer keeps its files, or from its copy once it is copied out
        let lazer = crate::realm::skin_files(path);
        let root = if let Some(f) = &lazer {
            f.root().to_path_buf()
        } else if path.is_dir() {
            path.to_path_buf()
        } else {
            let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "skin".into());
            let dest = crate::work_dir().join("skins").join(stem);
            let stamp = dest.join(".extracted");
            let src_time = std::fs::metadata(path).and_then(|m| m.modified()).ok();
            let fresh = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok().zip(src_time).is_some_and(|(a, b)| a >= b);
            if !fresh {
                let _ = std::fs::remove_dir_all(&dest);
                let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
                let mut zip = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
                zip.extract(&dest).map_err(|e| e.to_string())?;
                let _ = std::fs::write(&stamp, b"");
            }
            // some archives wrap everything in one folder
            let mut root = dest.clone();
            if !dest.join("skin.ini").exists() {
                if let Ok(rd) = std::fs::read_dir(&dest) {
                    for e in rd.flatten() {
                        if e.path().join("skin.ini").exists() {
                            root = e.path();
                        }
                    }
                }
            }
            root
        };
        let files = match lazer {
            Some(crate::realm::Files::Lazer(_, f)) => (*f).clone(),
            _ => {
                let mut files = HashMap::new();
                index(&root, &root, &mut files);
                files
            }
        };
        let ini = files.get("skin.ini").and_then(|p| std::fs::read(p).ok()).map(|b| Ini::parse(&String::from_utf8_lossy(&b))).unwrap_or_default();
        let name = ini.get("general", "name").map(|s| s.to_string()).unwrap_or_else(|| root.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        let mut fallbacks = Vec::new();
        if let Some(def_dir) = crate::lazer_legacy::legacy_default_skin_dir() {
            if def_dir != root {
                let mut df = HashMap::new();
                index(&def_dir, &def_dir, &mut df);
                if !df.is_empty() {
                    fallbacks.push(Skin { style: Style::Legacy, name: "osu! Legacy Default".into(), root: def_dir, ini: Ini::default(), fallbacks: vec![], files: df, overlay: None });
                }
            }
        }
        Ok(Skin { style: Style::Legacy, name, root, ini, fallbacks, files, overlay: None })
    }

    /// Return a copy of this skin with an in-memory `SkinOverlay` (zero disk writes).
    pub fn with_overlay(&self, overlay: Option<std::sync::Arc<SkinOverlay>>) -> Skin {
        let mut s = self.clone();
        if let Some(ov) = &overlay {
            if let Some(text) = &ov.ini {
                s.ini = Ini::parse(text);
            }
        }
        s.overlay = overlay;
        s
    }

    pub fn flag(&self, key: &str, alt: &str, default: bool) -> bool {
        let v = self.ini.get("general", key).or_else(|| self.ini.get("general", alt));
        v.map(|s| s.trim() != "0").unwrap_or(default)
    }

    pub fn version(&self) -> f32 {
        match self.ini.get("general", "version") {
            Some("latest") => 2.7,
            Some(v) => v.parse().unwrap_or(1.0),
            None => 1.0,
        }
    }

    fn find_own(&self, name: &str) -> Option<(PathBuf, f32)> {
        let n = name.to_lowercase().replace('\\', "/");
        if let Some(ov) = &self.overlay {
            for (suffix, ratio) in [("@2x.png", 2.0), (".png", 1.0)] {
                let k = format!("{n}{suffix}");
                if ov.images.contains_key(&k) {
                    return Some((PathBuf::from(format!("__overlay__/{k}")), ratio));
                }
            }
        }
        for (suffix, ratio) in [("@2x.png", 2.0), (".png", 1.0)] {
            if let Some(p) = self.files.get(&format!("{n}{suffix}")) {
                return Some((p.clone(), ratio));
            }
        }
        None
    }
    /// Path and image ratio (2 for @2x) of an element, searching fallbacks.
    pub fn find(&self, name: &str) -> Option<(PathBuf, f32)> {
        self.find_own(name).or_else(|| self.fallbacks.iter().find_map(|f| f.find(name)))
    }

    pub fn find_sound(&self, name: &str) -> Option<PathBuf> {
        let n = name.to_lowercase();
        for ext in ["wav", "ogg", "mp3"] {
            if let Some(p) = self.files.get(&format!("{n}.{ext}")) {
                return Some(p.clone());
            }
        }
        self.fallbacks.iter().find_map(|f| f.find_sound(name))
    }

    fn own_frames(&self, name: &str, sep: &str) -> Vec<(PathBuf, f32)> {
        let mut v = Vec::new();
        while let Some(f) = self.find_own(&format!("{name}{sep}{}", v.len())) {
            v.push(f);
        }
        if v.is_empty() {
            if let Some(f) = self.find_own(name) {
                v.push(f);
            }
        }
        v
    }

    /// Animation frames `name-0`, `name-1`... (separator `-`), or `name0`... (empty separator), else the single
    /// still image `name`. Checks this skin's own files first so a single still image is never overridden by fallback frames.
    pub fn frames(&self, name: &str, sep: &str) -> Vec<(PathBuf, f32)> {
        let own = self.own_frames(name, sep);
        if !own.is_empty() {
            return own;
        }
        for fb in &self.fallbacks {
            let f = fb.frames(name, sep);
            if !f.is_empty() {
                return f;
            }
        }
        Vec::new()
    }

    pub fn combo_colors(&self) -> Vec<[f32; 3]> {
        (1..=8).filter_map(|i| self.ini.color(&format!("combo{i}"))).collect()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug)]
pub struct Elem {
    pub frames: Vec<Rect>,
    /// Image ratio: displayed size is pixel size / ratio.
    pub ratio: f32,
}

/// All gameplay elements in one premultiplied RGBA8 sheet.
#[derive(Default, Clone)]
pub struct Sheet {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    pub elems: HashMap<String, Elem>,
    cur: (u32, u32, u32),
}

/// Decode a PNG directly to premultiplied RGBA8 (used by `Sheet::pack` when no downscaling is needed, skipping f32 buffers).
fn decode_premult_u8(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let file = std::fs::File::open(path).ok()?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().ok()?;
    let mut buf = vec![0u8; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let n = (w as usize) * (h as usize);
    let mut px = Vec::with_capacity(n * 4);
    match info.color_type {
        png::ColorType::Rgba => {
            for c in buf[..n * 4].chunks_exact(4) {
                let a = c[3] as u16;
                px.extend_from_slice(&[((c[0] as u16 * a + 127) / 255) as u8, ((c[1] as u16 * a + 127) / 255) as u8, ((c[2] as u16 * a + 127) / 255) as u8, c[3]]);
            }
        }
        png::ColorType::Rgb => {
            for c in buf[..n * 3].chunks_exact(3) {
                px.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for c in buf[..n * 2].chunks_exact(2) {
                let a = c[1] as u16;
                let g = ((c[0] as u16 * a + 127) / 255) as u8;
                px.extend_from_slice(&[g, g, g, c[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in &buf[..n] {
                px.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::Indexed => return None,
    }
    Some((w, h, px))
}

impl Sheet {
    pub const WIDTH: u32 = 8192;

    /// Adds one premultiplied RGBA8 image (`ratio` = pixels per display unit) after what is already packed.
    pub fn add_image(&mut self, key: &str, w: u32, h: u32, px: &[u8], ratio: f32) {
        if self.w == 0 {
            self.w = Self::WIDTH;
        }
        let (mut x, mut y, mut sh) = self.cur;
        if x + w + 1 > Self::WIDTH {
            x = 0;
            y += sh + 1;
            sh = 0;
        }
        sh = sh.max(h);
        let need = (y + sh + 1).max(self.h);
        self.rgba.resize((Self::WIDTH * need * 4) as usize, 0);
        self.h = need;
        for row in 0..h {
            let dst = (((y + row) * Self::WIDTH + x) * 4) as usize;
            let src = (row * w * 4) as usize;
            self.rgba[dst..dst + (w * 4) as usize].copy_from_slice(&px[src..src + (w * 4) as usize]);
        }
        self.elems.entry(key.to_string()).or_insert_with(|| Elem { frames: vec![], ratio }).frames.push(Rect { x, y, w, h });
        self.cur = (x + w + 1, y, sh);
    }

    pub fn get(&self, name: &str) -> Option<&Elem> {
        self.elems.get(name)
    }

    /// Packs `(key, frames)` entries, where each frame is an image file and its ratio, with a shelf packer.
    pub fn pack(entries: &[(String, Vec<(PathBuf, f32)>, Option<f32>)]) -> Sheet {
        Self::pack_with_overlay(entries, None)
    }

    /// Packs `(key, frames)` entries, resolving any `"__overlay__/<key>"` virtual paths from `overlay`.
    pub fn pack_with_overlay(entries: &[(String, Vec<(PathBuf, f32)>, Option<f32>)], overlay: Option<&SkinOverlay>) -> Sheet {
        struct Item {
            key: usize,
            w: u32,
            h: u32,
            px: Vec<u8>,
        }
        let mut ratios: Vec<f32> = Vec::new();
        let mut jobs: Vec<(usize, &PathBuf, f32, f32)> = Vec::new();
        for (k, (_, frames, target)) in entries.iter().enumerate() {
            let src_ratio = frames.first().map(|f| f.1).unwrap_or(1.0);
            // never upscale: only shrink textures that are denser than the screen can show
            let ratio = match target {
                Some(tr) if *tr < src_ratio => *tr,
                _ => src_ratio,
            };
            ratios.push(ratio);
            jobs.extend(frames.iter().map(|(path, fr)| (k, path, *fr, ratio)));
        }
        // the pictures are read and shrunk on every core (this is most of the time a new map takes to load)
        use rayon::prelude::*;
        let items: Vec<Item> = jobs
            .par_iter()
            .filter_map(|&(k, path, fr, ratio)| {
                if let Some(ov_key) = path.to_str().and_then(|s| s.strip_prefix("__overlay__/")) {
                    let (src_px, sw, sh) = overlay?.images.get(ov_key)?;
                    if ratio >= fr {
                        return Some(Item { key: k, w: *sw, h: *sh, px: src_px.clone() });
                    }
                    const INV: f32 = 1.0 / 255.0;
                    let img = engine::img::Img {
                        w: *sw as usize,
                        h: *sh as usize,
                        px: src_px.chunks_exact(4).map(|c| [c[0] as f32 * INV, c[1] as f32 * INV, c[2] as f32 * INV, c[3] as f32 * INV]).collect(),
                    };
                    let f = ratio / fr;
                    let (nw, nh) = (((img.w as f32 * f).round() as usize).max(1), ((img.h as f32 * f).round() as usize).max(1));
                    let img = engine::img::resize_area(&img, nw, nh);
                    let mut px = Vec::with_capacity(img.w * img.h * 4);
                    for p in &img.px {
                        px.extend_from_slice(&[(p[0] * 255.0 + 0.5) as u8, (p[1] * 255.0 + 0.5) as u8, (p[2] * 255.0 + 0.5) as u8, (p[3] * 255.0 + 0.5) as u8]);
                    }
                    return Some(Item { key: k, w: img.w as u32, h: img.h as u32, px });
                }
                if ratio >= fr {
                    // Fast path: no shrink needed -> decode straight to premultiplied RGBA8 without allocating f32 buffers.
                    let (w, h, px) = decode_premult_u8(path)?;
                    return Some(Item { key: k, w, h, px });
                }
                let mut sp = engine::sources::load_png(path).ok()?;
                // Premultiply in-place instead of allocating a second Vec<[f32; 4]>.
                for p in &mut sp.px {
                    let a = p[3];
                    p[0] *= a;
                    p[1] *= a;
                    p[2] *= a;
                }
                let img = engine::img::Img { w: sp.w, h: sp.h, px: sp.px };
                let f = ratio / fr;
                let (nw, nh) = (((img.w as f32 * f).round() as usize).max(1), ((img.h as f32 * f).round() as usize).max(1));
                let img = engine::img::resize_area(&img, nw, nh);
                let mut px = Vec::with_capacity(img.w * img.h * 4);
                for p in &img.px {
                    px.extend_from_slice(&[(p[0] * 255.0 + 0.5) as u8, (p[1] * 255.0 + 0.5) as u8, (p[2] * 255.0 + 0.5) as u8, (p[3] * 255.0 + 0.5) as u8]);
                }
                Some(Item { key: k, w: img.w as u32, h: img.h as u32, px })
            })
            .collect();
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(items[i].h));
        let (mut x, mut y, mut shelf_h) = (0u32, 0u32, 0u32);
        let mut placed: Vec<(usize, Rect)> = Vec::new();
        for &i in &order {
            let it = &items[i];
            if x + it.w + 1 > Self::WIDTH {
                x = 0;
                y += shelf_h + 1;
                shelf_h = 0;
            }
            placed.push((i, Rect { x, y, w: it.w, h: it.h }));
            x += it.w + 1;
            shelf_h = shelf_h.max(it.h);
        }
        let h = y + shelf_h + 1;
        let mut rgba = vec![0u8; (Self::WIDTH * h * 4) as usize];
        let mut sheet = Sheet { w: Self::WIDTH, h, rgba: vec![], elems: HashMap::new(), cur: (x, y, shelf_h) };
        placed.sort_by_key(|(i, _)| *i);
        for (i, r) in &placed {
            let it = &items[*i];
            for row in 0..it.h {
                let dst = (((r.y + row) * Self::WIDTH + r.x) * 4) as usize;
                let src = (row * it.w * 4) as usize;
                rgba[dst..dst + (it.w * 4) as usize].copy_from_slice(&it.px[src..src + (it.w * 4) as usize]);
            }
            sheet.elems.entry(entries[it.key].0.clone()).or_insert_with(|| Elem { frames: vec![], ratio: ratios[it.key] }).frames.push(*r);
        }
        sheet.rgba = rgba;
        sheet
    }
}

/// Every element the gameplay scene can draw, resolved against the skin. `object_scale` is the circle scale and
/// `ss` the view-to-pixel factor; textures are shrunk (area average, no ringing) to 1.5x what the screen can show.
pub fn gameplay_entries(skin: &Skin, object_scale: f32, ss: f32) -> Vec<(String, Vec<(PathBuf, f32)>, Option<f32>)> {
    let mut e: Vec<(String, Vec<(PathBuf, f32)>, Option<f32>)> = Vec::new();
    let obj = Some(object_scale * ss * 1.5);
    let one = Some(ss * 1.5);
    let mut add = |key: &str, frames: Vec<(PathBuf, f32)>, target: Option<f32>| {
        if !frames.is_empty() {
            e.push((key.to_string(), frames, target));
        }
    };
    for n in ["hitcircle", "hitcircleoverlay", "sliderstartcircle", "sliderstartcircleoverlay", "sliderendcircle", "sliderendcircleoverlay", "reversearrow", "sliderscorepoint"] {
        add(n, skin.frames(n, "-").into_iter().take(1).collect(), obj);
    }
    // osu! rule: fallback sliderb-nd / sliderb-spec are ignored when the skin provides its own sliderb.
    let custom_ball = !skin.own_frames("sliderb", "").is_empty();
    for n in ["sliderb-nd", "sliderb-spec"] {
        let frames = if custom_ball { skin.own_frames(n, "-") } else { skin.frames(n, "-") };
        add(n, frames.into_iter().take(1).collect(), obj);
    }
    // the approach circle closes in from 4 times the circle's size (lazer: ApproachCircle.ScaleTo(4) then to 1 over the preempt), so
    // it keeps what it needs at its largest; any less and it is blurry while it is big
    add("approachcircle", skin.frames("approachcircle", "-").into_iter().take(1).collect(), Some(object_scale * ss * 4.0));
    for n in ["cursor", "cursortrail"] {
        add(n, skin.frames(n, "-").into_iter().take(1).collect(), one);
    }
    // osu! rule: never pull cursormiddle from fallback (its presence changes cursortrail to continuous smooth trail).
    add("cursormiddle", skin.own_frames("cursormiddle", "-").into_iter().take(1).collect(), one);
    add("sliderb", skin.frames("sliderb", ""), obj);
    for n in ["spinner-background", "spinner-circle", "spinner-metre", "spinner-approachcircle", "spinner-spin", "spinner-clear", "spinner-rpm", "spinner-glow", "spinner-bottom", "spinner-top", "spinner-middle", "spinner-middle2"] {
        add(n, skin.frames(n, "-").into_iter().take(1).collect(), one);
    }
    let score = skin.ini.get("fonts", "scoreprefix").unwrap_or("score").to_string();
    for d in 0..10 {
        add(&format!("sc{d}"), skin.frames(&format!("{score}-{d}"), "").into_iter().take(1).collect(), one);
    }
    for (key, glyph) in [("sc_comma", "comma"), ("sc_dot", "dot"), ("sc_pct", "percent"), ("sc_x", "x")] {
        add(key, skin.frames(&format!("{score}-{glyph}"), "").into_iter().take(1).collect(), one);
    }
    let combo_p = skin.ini.get("fonts", "comboprefix").unwrap_or(&score).to_string();
    for d in 0..10 {
        add(&format!("cb{d}"), skin.frames(&format!("{combo_p}-{d}"), "").into_iter().take(1).collect(), one);
    }
    add("cb_x", skin.frames(&format!("{combo_p}-x"), "").into_iter().take(1).collect(), one);
    for n in ["scorebar-bg", "scorebar-colour", "scorebar-marker"] {
        add(n, skin.frames(n, "-").into_iter().take(1).collect(), one);
    }
    add("sliderfollowcircle", skin.frames("sliderfollowcircle", "-"), Some(object_scale * ss * 1.5 * 2.0));
    for n in ["hit300", "hit300g", "hit300k", "hit100", "hit100k", "hit50", "hit0"] {
        add(n, skin.frames(n, "-"), Some(object_scale * ss * 1.5));
    }
    let prefix = skin.ini.get("fonts", "hitcircleprefix").unwrap_or("default").to_string();
    for d in 0..10 {
        add(&format!("num{d}"), skin.frames(&format!("{prefix}-{d}"), "").into_iter().take(1).collect(), Some(object_scale * ss * 0.8 * 1.5));
    }
    e
}

pub fn hitcircle_overlap(skin: &Skin) -> f32 {
    skin.ini.get("fonts", "hitcircleoverlap").and_then(|s| s.parse().ok()).unwrap_or(0.0)
}

/// lazer falls back to a plain approach ring (128 units across) when the skin has none.
pub fn add_default_approach(sheet: &mut Sheet, object_scale: f32, ss: f32) {
    crate::argon::add_approach_ring(sheet, "approachcircle", object_scale * ss * 4.0);
}

/// Fill in procedural default osu! sprites for any standard gameplay elements missing from a legacy skin
/// (e.g. "not quite default" skins that rely on osu!'s built-in hitcircles, overlays, numbers, sliderball, cursor, etc.).
/// Intentional 1×1 blank PNGs in the skin folder are already present in `sheet` and are never overwritten.
fn add_legacy_defaults(sheet: &mut Sheet, object_scale: f32, ss: f32) {
    use engine::create::{ElementDoc, ElementKind};
    let obj_target = object_scale * ss * 1.5;
    let one_target = ss * 1.5;
    let mut put_elem = |key: &str, kind: ElementKind, target: f32| {
        if sheet.get(key).is_some() {
            return;
        }
        let img = ElementDoc::template(kind).render(); // native @2x (ratio = 2.0)
        let ratio = if target < 2.0 { target.max(0.25) } else { 2.0 };
        let img = if ratio < 2.0 {
            let f = ratio / 2.0;
            let nw = ((img.w as f32 * f).round() as usize).max(1);
            let nh = ((img.h as f32 * f).round() as usize).max(1);
            engine::img::resize_area(&img, nw, nh)
        } else {
            img
        };
        let mut px = Vec::with_capacity(img.w * img.h * 4);
        for p in &img.px {
            px.extend_from_slice(&[(p[0] * 255.0 + 0.5) as u8, (p[1] * 255.0 + 0.5) as u8, (p[2] * 255.0 + 0.5) as u8, (p[3] * 255.0 + 0.5) as u8]);
        }
        sheet.add_image(key, img.w as u32, img.h as u32, &px, ratio);
    };

    put_elem("hitcircle", ElementKind::HitCircle, obj_target);
    put_elem("hitcircleoverlay", ElementKind::HitCircleOverlay, obj_target);
    put_elem("sliderb", ElementKind::SliderBall, obj_target);
    put_elem("sliderfollowcircle", ElementKind::SliderFollowCircle, object_scale * ss * 3.0);
    put_elem("reversearrow", ElementKind::ReverseArrow, obj_target);
    put_elem("sliderscorepoint", ElementKind::SliderTick, obj_target);
    put_elem("cursor", ElementKind::Cursor, one_target);
    put_elem("cursortrail", ElementKind::CursorTrail, one_target);
    drop(put_elem);

    if sheet.get("approachcircle").is_none() {
        add_default_approach(sheet, object_scale, ss);
    }

    if (0..10).any(|d| sheet.get(&format!("num{d}")).is_none()) {
        crate::argon::add_default_digits(sheet, (object_scale * ss * 1.5).max(0.5), 62.0);
    }
}

/// The sheet of everything the gameplay draws from a skin: the Argon set drawn in code, or the skin's own images packed,
/// falling back to clean procedural defaults for any standard gameplay pieces omitted by a partial/minimal legacy skin.
pub fn base_sheet(skin: &Skin, cs: f32, ss: f32) -> Sheet {
    let scale = engine::lazer::circle_scale(cs);
    if matches!(skin.style, Style::Argon { .. }) {
        let mut s = Sheet::default();
        crate::argon::add_to_sheet(&mut s, scale, ss);
        s
    } else {
        let mut sheet = Sheet::pack_with_overlay(&gameplay_entries(skin, scale, ss), skin.overlay.as_deref());
        add_legacy_defaults(&mut sheet, scale, ss);
        sheet
    }
}

#[cfg(test)]
mod overlay_tests {
    use super::*;

    #[test]
    fn skin_overlay_overrides_image_and_ini_without_disk_writes() {
        let dir = std::env::temp_dir().join(format!("ss-ov-skin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("skin.ini"), "[General]\nName: Base\nVersion: 2.5\n[Colours]\nCombo1: 10,20,30\n").unwrap();
        let skin = Skin::open(&dir).unwrap();
        let mut ov = SkinOverlay { rev: 1, ..Default::default() };
        ov.ini = Some("[General]\nName: Live\nVersion: 2.7\n[Colours]\nCombo1: 200,100,50\n".into());
        ov.images.insert("cursor@2x.png".into(), (vec![255u8; 8 * 8 * 4], 8, 8));
        let live = skin.with_overlay(Some(std::sync::Arc::new(ov)));
        assert_eq!(live.combo_colors(), vec![[200.0, 100.0, 50.0]]);
        let sheet = base_sheet(&live, 4.0, 2.0);
        let cur = sheet.get("cursor").expect("overlay cursor packed");
        assert_eq!((cur.frames[0].w, cur.frames[0].h), (8, 8));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod default_fallback_tests {
    use super::*;

    #[test]
    fn partial_legacy_skin_gets_missing_defaults_and_preserves_blank_overrides() {
        let dir = std::env::temp_dir().join(format!("ss-partial-skin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("skin.ini"), "[General]\nName: Partial\nVersion: 2.5\n").unwrap();
        // Intentional 1x1 blank hitcircleoverlay.png must be respected (not replaced by default overlay)
        engine::edit::save_png(&dir.join("hitcircleoverlay.png"), &engine::img::Img::new(1, 1)).unwrap();

        let skin = Skin::open(&dir).unwrap();
        let sheet = base_sheet(&skin, 4.0, 1.5);
        assert!(sheet.get("hitcircle").is_some(), "missing hitcircle gets default");
        assert!(sheet.get("approachcircle").is_some(), "missing approachcircle gets default");
        assert!(sheet.get("sliderb").is_some(), "missing sliderb gets default");
        assert!(sheet.get("cursor").is_some(), "missing cursor gets default");
        assert!(sheet.get("cursormiddle").is_none(), "missing cursormiddle must not fall back");
        for d in 0..10 {
            assert!(sheet.get(&format!("num{d}")).is_some(), "missing num{d} gets default");
        }
        let ov = sheet.get("hitcircleoverlay").expect("blank overlay kept");
        assert_eq!((ov.frames[0].w, ov.frames[0].h), (1, 1), "intentional 1x1 blank PNG must not be overwritten");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
