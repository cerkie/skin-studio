//! The map browser: the osu!standard maps of osu!lazer or osu!stable, read-only from the games' own databases (lazer's
//! `client.realm`, stable's `osu!.db`), grouped by mapset with the set's background as its picture, and searchable, so a map is
//! picked by what it looks like and what it is called rather than through a file dialog.
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2};

use crate::studio::{How, Msg, PickKind, Studio};
use crate::theme::{self as th, pal::*, Kind};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Lib {
    Lazer,
    Stable,
}

impl Lib {
    fn name(self) -> &'static str {
        match self {
            Lib::Lazer => "osu!lazer",
            Lib::Stable => "osu!stable",
        }
    }
}

/// Where a difficulty is: a file of the Songs folder, or a file of a set in lazer's database (copied out when it is picked).
enum Src {
    File(PathBuf),
    Lazer { set: usize, name: String },
}

/// Where a set's background comes from: a file of lazer's database, or the picture a difficulty of the Songs folder names.
#[derive(Clone)]
enum Bg {
    File(PathBuf),
    FromOsu(PathBuf),
    None,
}

struct Diff {
    version: String,
    stars: f32,
    ar: f32,
    cs: f32,
    bpm: f64,
    length: f64,
    last_played: Option<i64>,
    /// The difficulty name in lower case, for the search.
    hay: String,
    src: Src,
}

struct Set {
    artist: String,
    title: String,
    creator: String,
    /// Stable identifier for favorites (`artist|title|creator` lowercase).
    fav_key: String,
    /// Artist, title and mapper in lower case, for the search.
    hay: String,
    bg: Bg,
    /// What the thumbnail is known by (the same picture is shared).
    bg_key: String,
    /// Easiest first, as in the game.
    diffs: Vec<Diff>,
    source: String,
    /// Unix seconds.
    date_added: i64,
    date_ranked: Option<i64>,
    date_submitted: Option<i64>,
}

/// The orders of osu!lazer's song select (`SortMode`), with the same names.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    Artist,
    Author,
    Bpm,
    DateAdded,
    DateRanked,
    DateSubmitted,
    Difficulty,
    LastPlayed,
    Length,
    Source,
    Title,
}

impl Sort {
    const ALL: [Sort; 11] = [Sort::Artist, Sort::Author, Sort::Bpm, Sort::DateAdded, Sort::DateRanked, Sort::DateSubmitted, Sort::Difficulty, Sort::LastPlayed, Sort::Length, Sort::Source, Sort::Title];

    fn name(self) -> &'static str {
        match self {
            Sort::Artist => "Artist",
            Sort::Author => "Author",
            Sort::Bpm => "BPM",
            Sort::DateAdded => "Date Added",
            Sort::DateRanked => "Date Ranked",
            Sort::DateSubmitted => "Date Submitted",
            Sort::Difficulty => "Difficulty",
            Sort::LastPlayed => "Last Played",
            Sort::Length => "Length",
            Sort::Source => "Source",
            Sort::Title => "Title",
        }
    }

    /// Which way the order goes, in words: as the game orders it, or turned round.
    fn direction(self, reverse: bool) -> &'static str {
        let first = match self {
            Sort::Artist | Sort::Author | Sort::Source | Sort::Title => ["A to Z", "Z to A"],
            Sort::DateAdded | Sort::DateRanked | Sort::DateSubmitted | Sort::LastPlayed => ["Newest first", "Oldest first"],
            Sort::Bpm | Sort::Length | Sort::Difficulty => ["Lowest first", "Highest first"],
        };
        first[reverse as usize]
    }

    /// osu!.db has no ranked or submitted dates.
    fn available(self, lib: Lib) -> bool {
        lib == Lib::Lazer || !matches!(self, Sort::DateRanked | Sort::DateSubmitted)
    }
}

/// A character in upper case when that is one character (as .NET's invariant upper case of one UTF-16 unit).
fn upper(c: char) -> char {
    let mut u = c.to_uppercase();
    match (u.next(), u.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// osu!'s order of names (`OrdinalSortByCaseStringComparer`): ignoring case, then lower case before upper case.
fn cmp_name(a: &str, b: &str) -> Ordering {
    a.chars().map(upper).cmp(b.chars().map(upper)).then_with(|| b.cmp(a))
}

/// What lazer falls back to when the order cannot tell two sets apart: the title, the newest added, then the set itself.
fn tie_break(ix: &Index, a: usize, b: usize) -> Ordering {
    let (sa, sb) = (&ix.sets[a], &ix.sets[b]);
    cmp_name(&sa.title, &sb.title).then_with(|| sb.date_added.cmp(&sa.date_added)).then_with(|| b.cmp(&a))
}

/// Two sets in `sort`'s order, as lazer's `BeatmapCarouselFilterSorting` orders sets (the numbers of a set are the largest of its
/// difficulties), or that order turned round (`reverse`; the sets without a date stay last either way, and ties are broken as in
/// the game).
fn cmp_sets(ix: &Index, a: usize, b: usize, sort: Sort, reverse: bool) -> Ordering {
    let (sa, sb) = (&ix.sets[a], &ix.sets[b]);
    let turn = |o: Ordering| if reverse { o.reverse() } else { o };
    let max = |s: &Set, f: &dyn Fn(&Diff) -> f64| s.diffs.iter().map(f).fold(f64::MIN, f64::max);
    let played = |s: &Set| s.diffs.iter().filter_map(|d| d.last_played).max();
    // newest first; the ones without a date last
    let newest = |x: Option<i64>, y: Option<i64>| match (x, y) {
        (Some(x), Some(y)) => turn(y.cmp(&x)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    let c = match sort {
        Sort::Artist => turn(cmp_name(&sa.artist, &sb.artist).then_with(|| cmp_name(&sa.title, &sb.title))),
        Sort::Title => turn(cmp_name(&sa.title, &sb.title)),
        Sort::Author => turn(cmp_name(&sa.creator, &sb.creator)),
        Sort::Source => turn(cmp_name(&sa.source, &sb.source)),
        Sort::DateAdded => turn(sb.date_added.cmp(&sa.date_added)),
        Sort::DateRanked => newest(sa.date_ranked, sb.date_ranked),
        Sort::DateSubmitted => newest(sa.date_submitted, sb.date_submitted),
        Sort::LastPlayed => newest(played(sa), played(sb)),
        Sort::Bpm => turn(max(sa, &|d| d.bpm).total_cmp(&max(sb, &|d| d.bpm))),
        Sort::Length => turn(max(sa, &|d| d.length).total_cmp(&max(sb, &|d| d.length))),
        Sort::Difficulty => Ordering::Equal,
    };
    c.then_with(|| tie_break(ix, a, b))
}

pub struct Index {
    sets: Vec<Set>,
    lazer: Option<std::sync::Arc<game::realm::Library>>,
    total: usize,
    /// Every set (by difficulty: every difficulty) in each sort's order, forwards and turned round: sorted once, so a search only
    /// keeps what matches.
    orders: [[std::sync::OnceLock<Vec<(u32, u32)>>; 2]; 11],
    /// Every name the search looks in, one after the other (`Flat`).
    flat: std::sync::OnceLock<Flat>,
}

/// The search's names in one buffer, so a term is looked for in one pass: each set's `hay`, then its difficulties', each ended by
/// a line break (which no term has, so a term is never found across two names).
struct Flat {
    buf: Vec<u8>,
    /// Where each name ends (after its line break).
    ends: Vec<u32>,
    /// The number of each set's own name; its difficulties' follow it.
    first: Vec<u32>,
}

impl Index {
    fn flat(&self) -> &Flat {
        self.flat.get_or_init(|| {
            let mut f = Flat { buf: Vec::new(), ends: Vec::new(), first: Vec::with_capacity(self.sets.len()) };
            for s in &self.sets {
                f.first.push(f.ends.len() as u32);
                for hay in std::iter::once(&s.hay).chain(s.diffs.iter().map(|d| &d.hay)) {
                    f.buf.extend_from_slice(hay.as_bytes());
                    f.buf.push(b'\n');
                    f.ends.push(f.buf.len() as u32);
                }
            }
            f
        })
    }

    /// The order of `sort`: (set, difficulty) pairs, the difficulty 0 for the sorts of whole sets.
    fn order(&self, sort: Sort, reverse: bool) -> &[(u32, u32)] {
        self.orders[sort as usize][reverse as usize].get_or_init(|| {
            if sort == Sort::Difficulty {
                // easiest first (then as sets are told apart)
                let mut flat: Vec<(u32, u32)> = self.sets.iter().enumerate().flat_map(|(si, s)| (0..s.diffs.len() as u32).map(move |d| (si as u32, d))).collect();
                flat.sort_by(|&(sa, da), &(sb, db)| {
                    let (sa, sb) = (sa as usize, sb as usize);
                    let c = self.sets[sa].diffs[da as usize].stars.total_cmp(&self.sets[sb].diffs[db as usize].stars);
                    if reverse { c.reverse() } else { c }.then_with(|| tie_break(self, sa, sb))
                });
                flat
            } else {
                let mut all: Vec<(u32, u32)> = (0..self.sets.len() as u32).map(|si| (si, 0)).collect();
                all.sort_by(|a, b| cmp_sets(self, a.0 as usize, b.0 as usize, sort, reverse));
                all
            }
        })
    }

    /// The .osu file to play: as it is for osu!stable; for osu!lazer, its name in lazer's library (`realm::map_path`).
    fn resolve(&self, set: usize, diff: usize) -> Result<PathBuf, String> {
        match &self.sets[set].diffs[diff].src {
            Src::File(p) => Ok(p.clone()),
            Src::Lazer { set: ls, name } => {
                let lib = self.lazer.as_ref().ok_or("osu!lazer's data folder was not found.")?;
                Ok(game::realm::map_path(&lib.sets[*ls], name))
            }
        }
    }
}

/// Backgrounds waiting to be made into thumbnails, newest first (what is on screen now), and the threads that make them.
#[derive(Default)]
struct ThumbQueue {
    jobs: Mutex<Vec<(String, Bg)>>,
    wake: Condvar,
}

const THUMB: (u32, u32) = (160, 90);
const THUMBS_KEPT: usize = 900;

#[derive(Default)]
pub struct Picker {
    pub open: bool,
    lib: Option<Lib>,
    query: String,
    fav_only: bool,
    focus: bool,
    index: HashMap<Lib, Arc<Index>>,
    loading: HashSet<Lib>,
    error: HashMap<Lib, String>,
    /// The rows of the list for the search, in order; worked out again only when the search, the order, the open set or the list
    /// changes. Sorted by difficulty, each difficulty is on its own, as in the game.
    filtered: Option<(FilterKey, Filtered)>,
    /// The set whose difficulties are shown when nothing is searched.
    expanded: Option<(Lib, usize)>,
    thumbs: HashMap<String, Option<egui::TextureHandle>>,
    thumb_order: VecDeque<String>,
    thumb_pending: HashSet<String>,
    queue: Option<Arc<ThumbQueue>>,
}

impl Picker {
    pub fn show(&mut self) {
        self.open = true;
        self.focus = true;
    }

    /// The Songs folder changed: its list is read again when it is next shown.
    pub fn forget_stable(&mut self) {
        self.index.remove(&Lib::Stable);
        self.error.remove(&Lib::Stable);
        self.filtered = None;
    }

    pub fn built(&mut self, lib: Lib, r: Result<Arc<Index>, String>) {
        self.loading.remove(&lib);
        self.filtered = None;
        match r {
            Ok(ix) => {
                self.error.remove(&lib);
                self.index.insert(lib, ix);
            }
            Err(e) => {
                self.error.insert(lib, e);
            }
        }
    }

    /// A thumbnail made in the background: kept as a texture (the oldest go when there are many).
    pub fn got_thumb(&mut self, ctx: &egui::Context, key: String, img: Option<([usize; 2], Vec<u8>)>) {
        self.thumb_pending.remove(&key);
        let tex = img.map(|(size, rgba)| ctx.load_texture(format!("map-bg:{key}"), egui::ColorImage::from_rgba_unmultiplied(size, &rgba), egui::TextureOptions::LINEAR));
        self.thumbs.insert(key.clone(), tex);
        self.thumb_order.push_back(key);
        while self.thumb_order.len() > THUMBS_KEPT {
            if let Some(old) = self.thumb_order.pop_front() {
                self.thumbs.remove(&old);
            }
        }
    }

    /// Ask for the thumbnail of a set that is on screen.
    fn want_thumb(&mut self, tx: &std::sync::mpsc::Sender<Msg>, key: &str, bg: &Bg) {
        if matches!(bg, Bg::None) || self.thumbs.contains_key(key) || self.thumb_pending.contains(key) {
            return;
        }
        let q = self.queue.get_or_insert_with(|| start_thumb_workers(tx.clone())).clone();
        let mut jobs = q.jobs.lock().unwrap();
        jobs.push((key.to_string(), bg.clone()));
        // only what was asked for last is still worth making: older requests (scrolled past) are dropped and asked again if they come back
        if jobs.len() > 48 {
            let n = jobs.len() - 48;
            for (k, _) in jobs.drain(..n) {
                self.thumb_pending.remove(&k);
            }
        }
        self.thumb_pending.insert(key.to_string());
        q.wake.notify_one();
    }
}

/// A background cropped to 16:9 from its middle and shrunk to a thumbnail.
fn make_thumb(bg: &Bg) -> Option<([usize; 2], Vec<u8>)> {
    let path = match bg {
        Bg::File(p) => p.clone(),
        Bg::FromOsu(osu) => osu.parent()?.join(game::library::background_file(osu)?),
        Bg::None => return None,
    };
    let img = image::load_from_memory(&std::fs::read(path).ok()?).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let (cw, ch) = if w * THUMB.1 > h * THUMB.0 { (h * THUMB.0 / THUMB.1, h) } else { (w, w * THUMB.1 / THUMB.0) };
    let crop = image::imageops::crop_imm(&img, (w - cw) / 2, (h - ch) / 2, cw.max(1), ch.max(1)).to_image();
    let small = image::imageops::thumbnail(&crop, THUMB.0, THUMB.1);
    Some(([small.width() as usize, small.height() as usize], small.into_raw()))
}

fn start_thumb_workers(tx: std::sync::mpsc::Sender<Msg>) -> Arc<ThumbQueue> {
    let q = Arc::new(ThumbQueue::default());
    for _ in 0..3 {
        let (q, tx) = (q.clone(), tx.clone());
        std::thread::spawn(move || loop {
            let job = {
                let mut jobs = q.jobs.lock().unwrap();
                while jobs.is_empty() {
                    jobs = q.wake.wait(jobs).unwrap();
                }
                jobs.pop()
            };
            let Some((key, bg)) = job else { continue };
            let img = make_thumb(&bg);
            if tx.send(Msg::MapThumb(key, img)).is_err() {
                return;
            }
        });
    }
    q
}

fn lower3(a: &str, b: &str, c: &str) -> String {
    format!("{a} {b} {c}").to_lowercase()
}

/// What osu! names a difficulty's file, "Artist - Title (Creator) [Version].osu", read back: the list of a Songs folder without an
/// osu!.db.
fn from_file_name(stem: &str) -> (String, String, String, String) {
    let mut rest = stem;
    let mut version = String::new();
    let mut creator = String::new();
    if let (Some(a), Some(b)) = (rest.rfind('['), rest.rfind(']')) {
        if a < b {
            version = rest[a + 1..b].to_string();
            rest = rest[..a].trim_end();
        }
    }
    if let (Some(a), Some(b)) = (rest.rfind('('), rest.rfind(')')) {
        if a < b && b + 1 == rest.len() {
            creator = rest[a + 1..b].to_string();
            rest = rest[..a].trim_end();
        }
    }
    let (artist, title) = rest.split_once(" - ").map(|(a, t)| (a.to_string(), t.to_string())).unwrap_or((String::new(), rest.to_string()));
    (artist, title, creator, version)
}

/// Reads `lib`'s own database (or, for a Songs folder that has no osu!.db, the names of its files) into sets of osu!standard maps.
fn build(lib: Lib, songs: &str) -> Result<Index, String> {
    // what the browser kept before it read the games' databases
    if let Some(d) = crate::paths::config_dir().filter(|_| !cfg!(test)) {
        let _ = std::fs::remove_file(d.join("map-index-lazer.tsv"));
        let _ = std::fs::remove_file(d.join("map-index-stable.tsv"));
    }
    let mut sets: Vec<Set> = Vec::new();
    let mut lazer = None;
    match lib {
        Lib::Lazer => {
            let dir = game::realm::lazer_dir().ok_or("osu!lazer's data folder was not found (set OSU_LAZER_DIR to it).")?;
            let lib = game::realm::library(&dir)?;
            let mut of_set: HashMap<usize, usize> = HashMap::new();
            for m in &lib.maps {
                let si = *of_set.entry(m.set).or_insert_with(|| {
                    let (bg, bg_key) = match &m.background {
                        Some(h) => (Bg::File(game::realm::file_path(&dir, h)), h.clone()),
                        None => (Bg::None, String::new()),
                    };
                    sets.push(Set {
                        fav_key: lower3(&m.artist, &m.title, &m.creator),
                        hay: lower3(&m.artist, &m.title, &m.creator),
                        artist: m.artist.clone(),
                        title: m.title.clone(),
                        creator: m.creator.clone(),
                        bg,
                        bg_key,
                        diffs: vec![],
                        source: m.source.clone(),
                        date_added: m.date_added,
                        date_ranked: m.date_ranked,
                        date_submitted: m.date_submitted,
                    });
                    sets.len() - 1
                });
                sets[si].diffs.push(Diff { hay: m.version.to_lowercase(), version: m.version.clone(), stars: m.stars, ar: m.ar, cs: m.cs, bpm: m.bpm, length: m.length, last_played: m.last_played, src: Src::Lazer { set: m.set, name: m.file.clone() } });
            }
            lazer = Some(lib.clone());
        }
        Lib::Stable => {
            let dirs = crate::paths::stable_dirs(songs);
            let db = dirs.iter().map(|d| d.join("osu!.db")).find(|p| p.is_file());
            let songs_dir = if !songs.is_empty() {
                PathBuf::from(songs)
            } else {
                dirs.first().map(|d| crate::paths::stable_songs(d)).or_else(crate::paths::default_songs).ok_or("No Songs folder was found: choose it in the Map menu over the view.")?
            };
            let mut of_folder: HashMap<String, usize> = HashMap::new();
            let mut add = |folder: &str, file: &str, (artist, title, creator, version): (String, String, String, String), m: Option<&game::library::StableMap>| {
                let path = songs_dir.join(folder).join(file);
                let si = *of_folder.entry(folder.to_lowercase()).or_insert_with(|| {
                    sets.push(Set {
                        fav_key: lower3(&artist, &title, &creator),
                        hay: lower3(&artist, &title, &creator),
                        artist: artist.clone(),
                        title: title.clone(),
                        creator: creator.clone(),
                        bg: Bg::FromOsu(path.clone()),
                        bg_key: folder.to_lowercase(),
                        diffs: vec![],
                        source: m.map(|m| m.source.clone()).unwrap_or_default(),
                        date_added: 0,
                        date_ranked: None,
                        date_submitted: None,
                    });
                    sets.len() - 1
                });
                // osu!stable keeps no set: a set was added when its newest difficulty was
                let s = &mut sets[si];
                s.date_added = s.date_added.max(m.map_or(0, |m| m.date_added));
                s.diffs.push(Diff {
                    hay: version.to_lowercase(),
                    version,
                    stars: m.map_or(0.0, |m| m.stars),
                    ar: m.map_or(0.0, |m| m.ar),
                    cs: m.map_or(0.0, |m| m.cs),
                    bpm: m.map_or(0.0, |m| m.bpm),
                    length: m.map_or(0.0, |m| m.length),
                    last_played: m.and_then(|m| m.last_played),
                    src: Src::File(path),
                });
            };
            match db {
                Some(db) => {
                    for m in game::library::read_osu_db(&db)? {
                        if m.mode == 0 && !m.folder.is_empty() {
                            add(&m.folder, &m.file, (m.artist.clone(), m.title.clone(), m.creator.clone(), m.version.clone()), Some(&m));
                        }
                    }
                }
                None => {
                    let rd = std::fs::read_dir(&songs_dir).map_err(|e| format!("{}: {e}", songs_dir.display()))?;
                    for d in rd.flatten().filter(|d| d.file_type().is_ok_and(|t| t.is_dir())) {
                        let folder = d.file_name().to_string_lossy().to_string();
                        let Ok(inner) = std::fs::read_dir(d.path()) else { continue };
                        for e in inner.flatten() {
                            let name = e.file_name().to_string_lossy().to_string();
                            if let Some(stem) = name.strip_suffix(".osu") {
                                add(&folder, &name, from_file_name(stem), None);
                            }
                        }
                    }
                }
            }
        }
    }
    for s in &mut sets {
        s.diffs.sort_by(|a, b| a.stars.total_cmp(&b.stars).then_with(|| a.version.to_lowercase().cmp(&b.version.to_lowercase())));
    }
    let total = sets.iter().map(|s| s.diffs.len()).sum();
    Ok(Index { sets, lazer, total, orders: Default::default(), flat: Default::default() })
}

/// The library the browser opens on: the one chosen for random maps, lazer when it is automatic and installed.
fn default_lib(library: &str) -> Lib {
    match library {
        "stable" => Lib::Stable,
        "lazer" => Lib::Lazer,
        _ if game::realm::lazer_dir().is_some() => Lib::Lazer,
        _ => Lib::Stable,
    }
}

fn start_build(st: &mut Studio, lib: Lib) {
    if st.maps.index.contains_key(&lib) || st.maps.loading.contains(&lib) || st.maps.error.contains_key(&lib) {
        return;
    }
    st.maps.loading.insert(lib);
    let (tx, songs) = (st.tx.clone(), st.cfg.songs.clone());
    let (sort, reverse) = (st.cfg.map_sort, st.cfg.map_sort_reverse);
    std::thread::spawn(move || {
        let r = build(lib, &songs).map(Arc::new);
        // what the list needs first is made here, and the other orders after it is sent, so the browser never sorts while it draws
        let warm = r.as_ref().ok().cloned();
        if let Some(ix) = &warm {
            ix.flat();
            ix.order(if sort.available(lib) { sort } else { Sort::Title }, reverse);
        }
        let _ = tx.send(Msg::MapIndex(lib, r));
        if let Some(ix) = warm {
            for sort in Sort::ALL {
                for reverse in [false, true] {
                    ix.order(sort, reverse);
                }
            }
        }
    });
}

/// Play a difficulty.
fn pick(st: &mut Studio, ix: &Index, set: usize, diff: usize) {
    match ix.resolve(set, diff) {
        Ok(p) => {
            let _ = st.tx.send(Msg::Picked(PickKind::Map, p));
        }
        Err(e) => st.status = format!("Could not open that map: {e}"),
    }
}

/// The colour of a star rating, from easy (blue) through green, yellow and red to purple, roughly as osu! shows it.
fn star_colour(s: f32) -> Color32 {
    let stops: [(f32, [u8; 3]); 7] = [(0.0, [0x4f, 0xc0, 0xff]), (2.0, [0x4f, 0xff, 0xd5]), (2.7, [0x7c, 0xff, 0x4f]), (3.5, [0xf6, 0xf0, 0x5c]), (4.5, [0xff, 0x80, 0x68]), (6.0, [0xff, 0x4e, 0x6f]), (7.0, [0x65, 0x63, 0xde])];
    let mut c = stops[stops.len() - 1].1;
    for w in stops.windows(2) {
        if s < w[1].0 {
            let t = ((s - w[0].0) / (w[1].0 - w[0].0)).clamp(0.0, 1.0);
            c = [0, 1, 2].map(|k| (w[0].1[k] as f32 + (w[1].1[k] as f32 - w[0].1[k] as f32) * t) as u8);
            break;
        }
    }
    Color32::from_rgb(c[0], c[1], c[2])
}

const SET_H: f32 = 74.0;
const DIFF_H: f32 = 34.0;
/// The browser's margin all round, and the gap between its parts.
const PAD: f32 = 16.0;
const GAP: f32 = 12.0;
/// Where a set card's text starts: after its picture (16:9, as tall as the card less 6 above and below), and a gap.
const TITLE_X: f32 = 6.0 + (SET_H - 6.0 - 12.0) * 16.0 / 9.0 + 14.0;

/// One line of the list.
enum Row {
    Set(usize),
    /// A difficulty on its own, as a card (sorted by difficulty).
    Single(usize, usize),
    Diff(usize, usize),
}

/// The browser, over everything while it is open.
pub fn window(root: &mut Ui, st: &mut Studio) {
    if !st.maps.open {
        return;
    }
    let lib = *st.maps.lib.get_or_insert_with(|| default_lib(&st.cfg.library));
    start_build(st, lib);
    crate::ui::blur_behind(root.ctx());
    let screen = root.ctx().content_rect();
    let w = (screen.width() - 80.0).clamp(320.0, 780.0);
    let h = (screen.height() - 120.0).clamp(300.0, 800.0);
    let mut close = false;
    let frame = egui::Frame::new().fill(BACKGROUND4).stroke(Stroke::new(1.0, Color32::from_white_alpha(24))).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::same(PAD as i8));
    // the dimming behind it is the blur's (blur.rs), so it is dithered with it
    let resp = egui::Modal::new(root.scope_id().with("map-browser")).frame(frame).backdrop_color(Color32::TRANSPARENT).show(root.ctx(), |ui| {
        ui.set_width(w);
        ui.set_height(h);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        // the title, and the two libraries to choose between
        let (head, _) = ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::hover());
        ui.painter().text(Pos2::new(head.left(), head.center().y), Align2::LEFT_CENTER, "Choose a map", FontId::new(22.0, th::semibold()), CONTENT1);
        let has_lazer = game::realm::lazer_dir().is_some();
        let pw = 104.0;
        for (k, l) in [Lib::Stable, Lib::Lazer].into_iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(head.right() - pw * (k + 1) as f32 - 6.0 * k as f32, head.center().y - 14.0), Vec2::new(pw, 28.0));
            let enabled = l == Lib::Stable || has_lazer;
            if th::pill(ui, r, &format!("maps-lib-{k}"), l.name(), lib == l, enabled, if l == Lib::Lazer { "The maps of osu!lazer's library" } else { "The maps of the osu!stable Songs folder" }) && enabled {
                st.maps.lib = Some(l);
                st.maps.focus = true;
            }
        }
        ui.add_space(GAP);
        let (sr, _) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::hover());
        let fav_w = 108.0;
        let search_r = Rect::from_min_max(sr.min, Pos2::new((sr.right() - fav_w - 8.0).max(sr.left() + 80.0), sr.max.y));
        let fav_r = Rect::from_min_size(Pos2::new(search_r.right() + 8.0, sr.center().y - 14.0), Vec2::new(fav_w, 28.0));
        let search = th::search_field(ui, search_r, &mut st.maps.query, "Search title, artist, mapper, or filters: ar>9 stars>6 bpm>=180 length<90 fav");
        if th::pill(ui, fav_r, "maps-fav-only", "★ Favorites", st.maps.fav_only, true, "Show only favorited maps") {
            st.maps.fav_only = !st.maps.fav_only;
        }
        ui.add_space(GAP);
        if st.maps.focus {
            search.request_focus();
            st.maps.focus = false;
        }
        let lib = st.maps.lib.unwrap_or(lib);
        let line = |ui: &mut Ui, s: &str, col: Color32| {
            let (r, _) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::hover());
            let f = FontId::new(13.5, th::light());
            let s = th::fit_text(ui.painter(), s, &f, w);
            ui.painter().text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, s, f, col);
        };
        let footer_h = GAP + 32.0;
        match st.maps.index.get(&lib).cloned() {
            Some(ix) => list(ui, st, lib, ix, w, footer_h),
            None => {
                match st.maps.error.get(&lib).cloned() {
                    Some(e) => line(ui, &e, th::lighten(PINK3, 0.3)),
                    None => line(ui, &format!("Reading {}'s list of maps...", lib.name()), LIGHT3),
                }
                let (_, _) = ui.allocate_exact_size(Vec2::new(w, (ui.available_height() - footer_h).max(0.0)), Sense::hover());
            }
        }
        ui.add_space(GAP);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if th::button(ui, "Open a file instead...", Kind::Dark, true).on_hover_text("A .osu file, or a .osz / .olz archive").clicked() {
                st.pick(PickKind::Map, How::File);
                close = true;
            }
            if th::button(ui, "Close", Kind::Ghost, true).clicked() {
                close = true;
            }
        });
    });
    if close || resp.should_close() {
        st.maps.open = false;
    }
}

/// What `filter` was asked: the library, the search (lowercase), favorites-only flag, favorites count/hash, the order, turned round or not, and the open set.
type FilterKey = (Lib, String, bool, u64, Sort, bool, Option<usize>);

/// The list for a search: its rows (each with where it starts) and its height, and how many sets and difficulties match.
struct Filtered {
    rows: Arc<Vec<(Row, f32)>>,
    height: f32,
    sets: usize,
    diffs: usize,
}

#[derive(Clone, Copy)]
enum NumField {
    Stars,
    Ar,
    Cs,
    Bpm,
    Length,
}

#[derive(Clone, Copy)]
enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

fn parse_num_filter(token: &str) -> Option<(NumField, Cmp, f64)> {
    for (prefix, field) in [("stars", NumField::Stars), ("sr", NumField::Stars), ("ar", NumField::Ar), ("cs", NumField::Cs), ("bpm", NumField::Bpm), ("length", NumField::Length), ("len", NumField::Length)] {
        let Some(rest) = token.strip_prefix(prefix) else { continue };
        let (cmp, num_s) = if let Some(s) = rest.strip_prefix("<=") {
            (Cmp::Le, s)
        } else if let Some(s) = rest.strip_prefix(">=") {
            (Cmp::Ge, s)
        } else if let Some(s) = rest.strip_prefix('<') {
            (Cmp::Lt, s)
        } else if let Some(s) = rest.strip_prefix('>') {
            (Cmp::Gt, s)
        } else if let Some(s) = rest.strip_prefix('=') {
            (Cmp::Eq, s)
        } else {
            continue;
        };
        if let Ok(v) = num_s.parse::<f64>() {
            return Some((field, cmp, v));
        }
    }
    None
}

fn matches_num(d: &Diff, field: NumField, cmp: Cmp, val: f64) -> bool {
    let x = match field {
        NumField::Stars => d.stars as f64,
        NumField::Ar => d.ar as f64,
        NumField::Cs => d.cs as f64,
        NumField::Bpm => d.bpm,
        // length is stored in ms; users type seconds (e.g. length<90)
        NumField::Length => d.length / 1000.0,
    };
    if x <= 0.0 && matches!(field, NumField::Stars | NumField::Ar | NumField::Cs | NumField::Bpm) {
        return false;
    }
    match cmp {
        Cmp::Lt => x < val,
        Cmp::Le => x <= val,
        Cmp::Gt => x > val,
        Cmp::Ge => x >= val,
        Cmp::Eq => (x - val).abs() < 0.05,
    }
}

/// The sets that match the search `q` (lowercase), in `sort`'s order, as rows: with a search, each set with its difficulties that
/// match; without one, only the `expanded` set's. Sorted by difficulty, each difficulty is a row of its own.
fn filter(ix: &Index, q: &str, fav_only: bool, favs: &HashSet<&str>, sort: Sort, reverse: bool, expanded: Option<usize>) -> Filtered {
    let flat = ix.flat();
    let mut text_terms: Vec<&str> = Vec::new();
    let mut num_filters: Vec<(NumField, Cmp, f64)> = Vec::new();
    let mut want_fav = fav_only;
    for t in q.split_whitespace() {
        if matches!(t, "fav" | "favorite" | "favorites" | "star" | "starred") {
            want_fav = true;
        } else if let Some(nf) = parse_num_filter(t) {
            num_filters.push(nf);
        } else {
            text_terms.push(t);
        }
    }
    let terms: Vec<Vec<bool>> = text_terms
        .into_iter()
        .map(|t| {
            let finder = memchr::memmem::Finder::new(t);
            let mut hit = vec![false; flat.ends.len()];
            let (mut pos, mut k) = (0, 0);
            while let Some(i) = finder.find(&flat.buf[pos..]) {
                while flat.ends[k] as usize <= pos + i {
                    k += 1;
                }
                hit[k] = true;
                pos = flat.ends[k] as usize;
            }
            hit
        })
        .collect();
    let filtering = !terms.is_empty() || !num_filters.is_empty() || want_fav;
    let mut rows = Vec::new();
    let mut f = Filtered { rows: Arc::default(), height: 0.0, sets: 0, diffs: 0 };
    let mut rest: Vec<&Vec<bool>> = Vec::with_capacity(terms.len());
    let mut seen = vec![false; if sort == Sort::Difficulty { ix.sets.len() } else { 0 }];
    for &(si, d) in ix.order(sort, reverse) {
        let si = si as usize;
        let s = &ix.sets[si];
        if want_fav && !favs.contains(s.fav_key.as_str()) {
            continue;
        }
        // the terms the set itself does not have must each be in the difficulty's name
        let first = flat.first[si] as usize;
        rest.clear();
        rest.extend(terms.iter().filter(|t| !t[first]));
        let fits = |d: usize| rest.iter().all(|t| t[first + 1 + d]) && num_filters.iter().all(|&(nf, c, v)| matches_num(&s.diffs[d], nf, c, v));
        if sort == Sort::Difficulty {
            if fits(d as usize) {
                rows.push((Row::Single(si, d as usize), f.height));
                f.height += SET_H;
                f.diffs += 1;
                if !std::mem::replace(&mut seen[si], true) {
                    f.sets += 1;
                }
            }
            continue;
        }
        let at = rows.len();
        let open = filtering || expanded == Some(si);
        let mut n = 0;
        for d in (0..s.diffs.len()).filter(|&d| fits(d)) {
            if n == 0 {
                rows.push((Row::Set(si), f.height));
                f.height += SET_H;
            }
            n += 1;
            if open {
                rows.push((Row::Diff(si, d), f.height));
                f.height += DIFF_H;
            }
        }
        debug_assert!(n == 0 || matches!(rows[at].0, Row::Set(_)));
        if n > 0 {
            f.sets += 1;
            f.diffs += n;
        }
    }
    f.rows = Arc::new(rows);
    f
}

/// The sets that match the search, each with its picture, and the difficulties of the open set (or all that match a search).
fn list(ui: &mut Ui, st: &mut Studio, lib: Lib, ix: Arc<Index>, w: f32, footer_h: f32) {
    let q = st.maps.query.trim().to_lowercase();
    let fav_only = st.maps.fav_only;
    let sort = if st.cfg.map_sort.available(lib) { st.cfg.map_sort } else { Sort::Title };
    let reverse = st.cfg.map_sort_reverse;
    let searching = !q.is_empty() || fav_only;
    let expanded = st.maps.expanded.filter(|(l, _)| *l == lib).map(|(_, s)| s);
    let mut fav_hash = st.cfg.favorite_maps.len() as u64;
    for k in &st.cfg.favorite_maps {
        for b in k.bytes() {
            fav_hash = fav_hash.wrapping_mul(1099511628211).wrapping_add(b as u64);
        }
    }
    let key = (lib, q, fav_only, fav_hash, sort, reverse, expanded);
    if st.maps.filtered.as_ref().is_none_or(|(k, _)| *k != key) {
        let favs: HashSet<&str> = st.cfg.favorite_maps.iter().map(|s| s.as_str()).collect();
        let f = filter(&ix, &key.1, fav_only, &favs, sort, reverse, expanded);
        st.maps.filtered = Some((key, f));
    }
    let (n_sets, n_diffs) = st.maps.filtered.as_ref().map_or((0, 0), |(_, f)| (f.sets, f.diffs));
    let count = if searching { format!("{n_sets} sets, {n_diffs} difficulties match") } else { format!("{} sets, {} difficulties in {}", ix.sets.len(), ix.total, lib.name()) };
    // the count, and the order on the right (as the game's "Sort" dropdown)
    let (row, _) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::hover());
    let chip_font = FontId::new(13.0, th::semibold());
    // the direction on the far right, the order before it
    let dir_label = sort.direction(reverse);
    let dw = ui.painter().layout_no_wrap(dir_label.to_string(), chip_font.clone(), CONTENT1).size().x + 34.0;
    let dchip = Rect::from_min_size(Pos2::new(row.right() - dw, row.center().y - 13.0), Vec2::new(dw, 26.0));
    let dresp = ui.interact(dchip, ui.scope_id().with("maps-dir"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Turn the order round");
    let dhov = th::ease(ui, dresp.id.with("h"), dresp.hovered());
    ui.painter().rect_filled(dchip, CornerRadius::same(6), th::lerp_c(Color32::from_white_alpha(8), Color32::from_white_alpha(18), dhov));
    {
        // an arrow down for the game's own direction, up when turned round
        let c = Pos2::new(dchip.left() + 13.0, dchip.center().y);
        let s = if reverse { -1.0 } else { 1.0 };
        ui.painter().line_segment([c + Vec2::new(0.0, -5.0 * s), c + Vec2::new(0.0, 5.0 * s)], Stroke::new(1.6, CONTENT1));
        ui.painter().add(egui::Shape::line(vec![c + Vec2::new(-3.5, 1.5 * s), c + Vec2::new(0.0, 5.0 * s), c + Vec2::new(3.5, 1.5 * s)], Stroke::new(1.6, CONTENT1)));
    }
    ui.painter().text(Pos2::new(dchip.left() + 24.0, dchip.center().y), Align2::LEFT_CENTER, dir_label, chip_font.clone(), CONTENT1);
    if dresp.clicked() {
        st.cfg.map_sort_reverse = !reverse;
    }
    let chip_label = format!("Sort: {}", sort.name());
    let cw = ui.painter().layout_no_wrap(chip_label.clone(), chip_font.clone(), CONTENT1).size().x + 34.0;
    let chip = Rect::from_min_size(Pos2::new(dchip.left() - 6.0 - cw, row.center().y - 13.0), Vec2::new(cw, 26.0));
    {
        let f = FontId::new(13.5, th::light());
        let s = th::fit_text(ui.painter(), &count, &f, chip.left() - row.left() - 12.0);
        ui.painter().text(Pos2::new(row.left(), row.center().y), Align2::LEFT_CENTER, s, f, LIGHT3);
    }
    let cresp = ui.interact(chip, ui.scope_id().with("maps-sort"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let chov = th::ease(ui, cresp.id.with("h"), cresp.hovered());
    ui.painter().rect_filled(chip, CornerRadius::same(6), th::lerp_c(Color32::from_white_alpha(8), Color32::from_white_alpha(18), chov));
    ui.painter().text(Pos2::new(chip.left() + 10.0, chip.center().y), Align2::LEFT_CENTER, chip_label, chip_font, CONTENT1);
    let c = Pos2::new(chip.right() - 12.0, chip.center().y + 0.5);
    ui.painter().add(egui::Shape::line(vec![c + Vec2::new(-3.5, -2.0), c + Vec2::new(0.0, 2.0), c + Vec2::new(3.5, -2.0)], Stroke::new(1.6, CONTENT1)));
    egui::Popup::menu(&cresp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).gap(4.0).show(|ui| {
        ui.set_width(170.0);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        for s in Sort::ALL.into_iter().filter(|s| s.available(lib)) {
            let (r, ir) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
            if ir.hovered() {
                ui.painter().rect_filled(r, CornerRadius::same(4), DARK3);
            }
            ui.painter().text(r.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, s.name(), FontId::new(14.5, egui::FontFamily::Proportional), if s == sort { HIGHLIGHT1 } else { CONTENT1 });
            if ir.clicked() {
                st.cfg.map_sort = s;
                ui.close();
            }
        }
    });
    ui.add_space(8.0);
    let Some((_, Filtered { rows, height: total_h, .. })) = &st.maps.filtered else { return };
    let (rows, total_h) = (rows.clone(), *total_h);
    let current = st.load.map.clone();
    let is_current = |s: &Src| match s {
        Src::File(p) => current.as_deref() == Some(p.as_path()),
        Src::Lazer { name, .. } => current.as_ref().is_some_and(|c| c.ends_with(name) && c.to_string_lossy().contains("skinstudio")),
    };
    let mut toggle: Option<usize> = None;
    let mut picked: Option<(usize, usize)> = None;
    let mut toggle_fav: Option<String> = None;
    let mut want: Vec<usize> = Vec::new();
    let fav_set: HashSet<&str> = st.cfg.favorite_maps.iter().map(|s| s.as_str()).collect();
    let list_h = (ui.available_height() - footer_h).max(80.0);
    ui.allocate_ui(Vec2::new(w, list_h), |ui| {
        egui::ScrollArea::vertical().id_salt(("maps-list", lib as u8)).auto_shrink([false, false]).max_height(list_h).show_viewport(ui, |ui, view| {
            ui.set_height(total_h);
            let origin = ui.min_rect().min;
            let width = ui.available_width();
            let first = rows.partition_point(|(_, y)| *y + SET_H < view.min.y);
            for (row, y) in rows[first..].iter() {
                if *y > view.max.y {
                    break;
                }
                let rh = if matches!(row, Row::Diff(..)) { DIFF_H } else { SET_H };
                let r = Rect::from_min_size(origin + Vec2::new(0.0, *y), Vec2::new(width, rh));
                let id = ui.scope_id().with(match row {
                    Row::Set(s) => ("set", *s, 0),
                    Row::Single(s, d) => ("single", *s, *d),
                    Row::Diff(s, d) => ("diff", *s, *d),
                });
                let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                let hov = th::ease(ui, id.with("h"), resp.hovered());
                match row {
                    Row::Set(si) | Row::Single(si, _) => {
                        let s = &ix.sets[*si];
                        let one = if let Row::Single(_, d) = row { Some(*d) } else { None };
                        let card = r.shrink2(Vec2::new(0.0, 3.0));
                        let open = searching || expanded == Some(*si);
                        let on = match one {
                            Some(d) => is_current(&s.diffs[d].src),
                            None => s.diffs.iter().any(|d| is_current(&d.src)),
                        };
                        let fill = if on { Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 60) } else { th::lerp_c(Color32::from_white_alpha(6), Color32::from_white_alpha(16), hov) };
                        ui.painter().rect_filled(card, CornerRadius::same(8), fill);
                        // the background, as in song select: what most people remember a set by
                        let pic = Rect::from_min_size(card.min + Vec2::new(6.0, 6.0), Vec2::new((card.height() - 12.0) * 16.0 / 9.0, card.height() - 12.0));
                        match st.maps.thumbs.get(&s.bg_key) {
                            Some(Some(t)) => {
                                ui.painter().add(egui::epaint::RectShape::filled(pic, CornerRadius::same(5), Color32::WHITE).with_texture(t.id(), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))));
                            }
                            _ => {
                                ui.painter().rect_filled(pic, CornerRadius::same(5), Color32::from_white_alpha(10));
                                want.push(*si);
                            }
                        }
                        let x = pic.right() + 14.0;
                        let tw = card.right() - x - 56.0;
                        let tf = FontId::new(16.0, th::semibold());
                        ui.painter().text(Pos2::new(x, card.top() + 18.0), Align2::LEFT_CENTER, th::fit_text(ui.painter(), &s.title, &tf, tw), tf, CONTENT1);
                        let af = FontId::new(13.5, egui::FontFamily::Proportional);
                        ui.painter().text(Pos2::new(x, card.top() + 37.0), Align2::LEFT_CENTER, th::fit_text(ui.painter(), &s.artist, &af, tw), af, CONTENT2);
                        // Favorite star button on the right
                        let is_fav = fav_set.contains(s.fav_key.as_str());
                        let fav_btn = Rect::from_center_size(Pos2::new(card.right() - if !searching && s.diffs.len() > 1 && one.is_none() { 42.0 } else { 20.0 }, card.center().y), Vec2::splat(26.0));
                        let fav_resp = ui.interact(fav_btn, id.with("fav"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if is_fav { "Remove from favorites" } else { "Add to favorites" });
                        let fav_col = if is_fav { Color32::from_rgb(0xff, 0xcc, 0x33) } else if fav_resp.hovered() { CONTENT1 } else { Color32::from_white_alpha(65) };
                        ui.painter().text(fav_btn.center(), Align2::CENTER_CENTER, if is_fav { "★" } else { "☆" }, FontId::new(16.0, egui::FontFamily::Proportional), fav_col);
                        if fav_resp.clicked() {
                            toggle_fav = Some(s.fav_key.clone());
                        }
                        let mf = FontId::new(12.5, th::light());
                        let n = s.diffs.len();
                        if let Some(di) = one {
                            // one difficulty of the set: its rating and name
                            let d = &s.diffs[di];
                            let star = Rect::from_min_size(Pos2::new(x, card.top() + 46.0), Vec2::new(50.0, 17.0));
                            ui.painter().rect_filled(star, CornerRadius::same(8), star_colour(d.stars));
                            let txt = if d.stars > 0.0 { format!("★ {:.2}", d.stars) } else { "★ ?".to_string() };
                            ui.painter().text(star.center(), Align2::CENTER_CENTER, txt, FontId::new(11.0, th::semibold()), if d.stars < 6.5 { Color32::from_rgb(0x18, 0x16, 0x20) } else { CONTENT1 });
                            let meta = if d.version.is_empty() { format!("mapped by {}", s.creator) } else { format!("{}  ·  mapped by {}", d.version, s.creator) };
                            let mx = star.right() + 8.0;
                            ui.painter().text(Pos2::new(mx, star.center().y), Align2::LEFT_CENTER, th::fit_text(ui.painter(), &meta, &mf, card.right() - mx - 42.0), mf, LIGHT3);
                            if resp.clicked() && !fav_resp.clicked() {
                                picked = Some((*si, di));
                            }
                            continue;
                        }
                        let meta = format!("mapped by {}  ·  {n} {}", s.creator, if n == 1 { "difficulty" } else { "difficulties" });
                        ui.painter().text(Pos2::new(x, card.top() + 54.0), Align2::LEFT_CENTER, th::fit_text(ui.painter(), &meta, &mf, tw), mf, LIGHT3);
                        if !searching && n > 1 {
                            let c = Pos2::new(card.right() - 18.0, card.center().y);
                            let pts = if open { vec![c + Vec2::new(-5.0, -2.5), c + Vec2::new(0.0, 2.5), c + Vec2::new(5.0, -2.5)] } else { vec![c + Vec2::new(-2.5, -5.0), c + Vec2::new(2.5, 0.0), c + Vec2::new(-2.5, 5.0)] };
                            ui.painter().add(egui::Shape::line(pts, Stroke::new(1.8, CONTENT2)));
                        }
                        if resp.clicked() && !fav_resp.clicked() {
                            // a set with one difficulty plays it at once; otherwise it opens to show them
                            if n == 1 {
                                picked = Some((*si, 0));
                            } else if !searching {
                                toggle = Some(*si);
                            }
                        }
                    }
                    Row::Diff(si, di) => {
                        let d = &ix.sets[*si].diffs[*di];
                        // under the set's title
                        let line_r = Rect::from_min_max(Pos2::new(r.left() + TITLE_X - 8.0, r.top() + 2.0), Pos2::new(r.right(), r.bottom() - 2.0));
                        let on = is_current(&d.src);
                        if on {
                            ui.painter().rect_filled(line_r, CornerRadius::same(6), Color32::from_rgba_unmultiplied(0x8c, 0x66, 0xff, 54));
                        } else if hov > 0.01 {
                            ui.painter().rect_filled(line_r, CornerRadius::same(6), Color32::from_rgba_unmultiplied(DARK2.r(), DARK2.g(), DARK2.b(), (hov * 255.0) as u8));
                        }
                        let star = Rect::from_min_size(Pos2::new(line_r.left() + 8.0, line_r.center().y - 10.0), Vec2::new(58.0, 20.0));
                        ui.painter().rect_filled(star, CornerRadius::same(10), star_colour(d.stars));
                        let txt = if d.stars > 0.0 { format!("★ {:.2}", d.stars) } else { "★ ?".to_string() };
                        ui.painter().text(star.center(), Align2::CENTER_CENTER, txt, FontId::new(12.0, th::semibold()), if d.stars < 6.5 { Color32::from_rgb(0x18, 0x16, 0x20) } else { CONTENT1 });
                        let vf = FontId::new(14.5, egui::FontFamily::Proportional);
                        let vx = star.right() + 12.0;
                        ui.painter().text(Pos2::new(vx, line_r.center().y), Align2::LEFT_CENTER, th::fit_text(ui.painter(), &d.version, &vf, line_r.right() - vx - 10.0), vf, if on { CONTENT1 } else { CONTENT2 });
                        if resp.clicked() {
                            picked = Some((*si, *di));
                        }
                    }
                }
            }
        });
    });
    for si in want {
        let s = &ix.sets[si];
        let tx = st.tx.clone();
        st.maps.want_thumb(&tx, &s.bg_key, &s.bg);
    }
    if let Some(fk) = toggle_fav {
        if let Some(i) = st.cfg.favorite_maps.iter().position(|x| x == &fk) {
            st.cfg.favorite_maps.remove(i);
        } else {
            st.cfg.favorite_maps.push(fk);
        }
    }
    if let Some(si) = toggle {
        st.maps.expanded = if expanded == Some(si) { None } else { Some((lib, si)) };
    }
    if let Some((si, di)) = picked {
        pick(st, &ix, si, di);
    }
}

