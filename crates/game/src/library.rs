//! Finding maps in an osu! Songs folder.
use std::path::{Path, PathBuf};

use crate::beatmap::Beatmap;

pub(crate) fn xorshift(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

/// The folders of a Songs folder, listed once and kept until the folder changes (a set added or removed changes its time).
fn song_dirs(songs: &Path) -> Option<std::sync::Arc<Vec<PathBuf>>> {
    use std::sync::{Arc, Mutex};
    type Cached = (PathBuf, std::time::SystemTime, Arc<Vec<PathBuf>>);
    static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
    let stamp = std::fs::metadata(songs).ok()?.modified().ok()?;
    if let Some((d, s, dirs)) = CACHE.lock().unwrap().as_ref() {
        if d == songs && *s == stamp {
            return Some(dirs.clone());
        }
    }
    let dirs: Arc<Vec<PathBuf>> = Arc::new(std::fs::read_dir(songs).ok()?.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir()))).map(|e| e.path()).collect());
    *CACHE.lock().unwrap() = Some((songs.to_path_buf(), stamp, dirs.clone()));
    Some(dirs)
}

/// How a star rating range reads in a message: "between 5.0★ and 12.0★", "of 5.0★ or more", "of up to 12.0★".
pub fn star_range_text(lo: f32, hi: f32) -> String {
    match (lo > 0.0, hi.is_finite()) {
        (true, true) => format!("between {lo:.1}★ and {hi:.1}★"),
        (true, false) => format!("of {lo:.1}★ or more"),
        _ => format!("of up to {hi:.1}★"),
    }
}

/// Every difficulty of an `osu!.db`, read once and kept until the file changes.
fn osu_db_cached(db: &Path) -> Result<std::sync::Arc<Vec<StableMap>>, String> {
    use std::sync::{Arc, Mutex};
    type Cached = (PathBuf, Option<(std::time::SystemTime, u64)>, Arc<Vec<StableMap>>);
    static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
    let stamp = std::fs::metadata(db).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
    if let Some((d, s, maps)) = CACHE.lock().unwrap().as_ref() {
        if d == db && *s == stamp && stamp.is_some() {
            return Ok(maps.clone());
        }
    }
    let maps = Arc::new(read_osu_db(db)?);
    *CACHE.lock().unwrap() = Some((db.to_path_buf(), stamp, maps.clone()));
    Ok(maps)
}

/// A random osu!standard difficulty with an existing audio file, a few hundred objects and sliders. With `stars`, one whose star
/// rating is in that range, as osu!stable worked it out in its `osu!.db` (the path given with the range).
pub fn random_map(songs: &Path, seed: u64, stars: Option<((f32, f32), &Path)>) -> Result<(PathBuf, Beatmap), String> {
    let mut s = seed | 1;
    let suitable = |f: &Path| -> Option<Beatmap> {
        let bm = Beatmap::parse_file(f).ok()?;
        (bm.mode == 0 && bm.objects.len() >= 150 && bm.objects.iter().any(|o| matches!(o.kind, crate::beatmap::Kind::Slider(_))) && bm.audio_path().is_file()).then_some(bm)
    };
    if let Some(((lo, hi), db)) = stars {
        let maps = osu_db_cached(db)?;
        let fit: Vec<&StableMap> = maps.iter().filter(|m| m.mode == 0 && m.stars > 0.0 && m.stars >= lo && m.stars <= hi).collect();
        if fit.is_empty() {
            return Err(format!("osu!stable has no map {}.", star_range_text(lo, hi)));
        }
        for _ in 0..400 {
            let m = fit[(xorshift(&mut s) % fit.len() as u64) as usize];
            let f = songs.join(&m.folder).join(&m.file);
            if let Some(bm) = suitable(&f) {
                return Ok((f, bm));
            }
        }
        return Err(format!("No playable map {} was found in the Songs folder.", star_range_text(lo, hi)));
    }
    let dirs = song_dirs(songs).filter(|d| !d.is_empty()).ok_or("No suitable map found in that folder.")?;
    for _ in 0..400 {
        let d = &dirs[(xorshift(&mut s) % dirs.len() as u64) as usize];
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("osu"))).collect();
        if files.is_empty() {
            continue;
        }
        files.sort();
        let f = &files[(xorshift(&mut s) % files.len() as u64) as usize];
        if let Some(bm) = suitable(f) {
            return Ok((f.clone(), bm));
        }
    }
    Err("No suitable map found in that folder.".into())
}

/// What osu!stable knows of a difficulty in its Songs folder `songs`, from its `osu!.db` at `db`: its star rating (when worked out)
/// and minus its online offset, in ms (what osu!lazer adds to its clock for the set once it has the map).
pub fn stable_map_of(db: &Path, songs: &Path, osu: &Path) -> Option<(Option<f32>, f32)> {
    let rel = osu.strip_prefix(songs).ok()?;
    let mut parts = rel.components();
    let folder = parts.next()?.as_os_str().to_str()?;
    let file = parts.as_path().to_str()?;
    let maps = osu_db_cached(db).ok()?;
    let m = maps.iter().find(|m| m.folder.eq_ignore_ascii_case(folder) && m.file == file)?;
    Some(((m.stars > 0.0).then_some(m.stars), -(m.online_offset as f32)))
}

/// One difficulty as osu!stable lists it in its `osu!.db`.
pub struct StableMap {
    pub artist: String,
    pub title: String,
    pub creator: String,
    pub version: String,
    /// The .osu file's name, and its folder in the Songs folder.
    pub file: String,
    pub folder: String,
    /// osu!standard star rating without mods (0 when osu! has not worked it out).
    pub stars: f32,
    pub ar: f32,
    pub cs: f32,
    /// 0 = osu!standard, 1 = taiko, 2 = catch, 3 = mania.
    pub mode: u8,
    /// Worked out from the timing points as lazer does (the beat length that lasts longest).
    pub bpm: f64,
    /// osu!'s total time, in milliseconds.
    pub length: f64,
    pub source: String,
    /// The online offset of the set, in ms (set on the website).
    pub online_offset: i16,
    /// Unix seconds.
    pub last_played: Option<i64>,
    /// When the difficulty's file last changed (when it was added, unless it was updated since), in Unix seconds.
    pub date_added: i64,
}

/// Windows ticks (100 ns since the year 1) as Unix seconds.
fn ticks_to_unix(t: i64) -> i64 {
    (t - 621_355_968_000_000_000) / 10_000_000
}

/// The BPM of a difficulty as lazer works it out (`Beatmap.GetMostCommonBeatLength`): the beat length of the uninherited timing
/// points that covers the most time up to `last_time` (the first point counting from 0), 60 BPM without any.
fn most_common_bpm(points: &[(f64, f64)], last_time: f64) -> f64 {
    let mut groups: Vec<(f64, f64)> = Vec::new();
    for (i, &(beat, time)) in points.iter().enumerate() {
        let dur = if time > last_time {
            0.0
        } else {
            let start = if i == 0 { 0.0 } else { time };
            let end = if i == points.len() - 1 { last_time } else { points[i + 1].1 };
            end - start
        };
        let key = (beat * 1000.0).round() / 1000.0;
        match groups.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.1 += dur,
            None => groups.push((key, dur)),
        }
    }
    // the first of the longest (a stable sort, as LINQ's OrderByDescending)
    let mut best: Option<(f64, f64)> = None;
    for g in groups {
        if best.is_none_or(|b| g.1 > b.1) {
            best = Some(g);
        }
    }
    let beat = match best {
        Some((b, _)) if b != 0.0 => {
            let (lo, hi) = points.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p.0), hi.max(p.0)));
            b.clamp(lo, hi)
        }
        _ => 1000.0,
    };
    60000.0 / beat
}

/// A little-endian reader over `osu!.db` (the types of the legacy database file structure: ULEB128-prefixed strings and so on).
struct Db<'a> {
    b: &'a [u8],
    i: usize,
}

impl Db<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let s = self.b.get(self.i..self.i + n).ok_or("osu!.db ends early")?;
        self.i += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn skip(&mut self, n: usize) -> Result<(), String> {
        self.take(n).map(|_| ())
    }
    fn string(&mut self) -> Result<String, String> {
        match self.u8()? {
            0x00 => Ok(String::new()),
            0x0b => {
                let (mut len, mut shift) = (0usize, 0);
                loop {
                    let b = self.u8()?;
                    len |= ((b & 0x7f) as usize) << shift;
                    if b & 0x80 == 0 {
                        break;
                    }
                    shift += 7;
                }
                Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
            }
            x => Err(format!("osu!.db: unexpected string marker {x:#x} at {}", self.i - 1)),
        }
    }
}

/// Every difficulty osu!stable knows, read-only from its `osu!.db` (no beatmap file is opened).
pub fn read_osu_db(path: &Path) -> Result<Vec<StableMap>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut d = Db { b: &bytes, i: 0 };
    let version = d.i32()?;
    d.skip(4 + 1 + 8)?; // folder count, account unlocked, unlock date
    d.string()?; // player name
    let n = d.i32()?.max(0) as usize;
    let floats = version >= 20140609;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        if version < 20191106 {
            d.skip(4)?; // the entry's size
        }
        let artist = d.string()?;
        d.string()?;
        let title = d.string()?;
        d.string()?;
        let creator = d.string()?;
        let version_name = d.string()?;
        d.string()?; // audio file
        d.string()?; // MD5
        let file = d.string()?;
        d.skip(1 + 2 * 3)?; // ranked status, object counts
        let modified = d.i64()?;
        let (ar, cs) = if floats {
            let ar = d.f32()?;
            let cs = d.f32()?;
            d.skip(8)?; // HP, OD
            (ar, cs)
        } else {
            let ar = d.u8()? as f32;
            let cs = d.u8()? as f32;
            d.skip(2)?; // HP, OD
            (ar, cs)
        };
        d.skip(8)?; // slider velocity
        let mut stars = 0.0f32;
        if floats {
            for mode in 0..4 {
                let pairs = d.i32()?.max(0);
                for _ in 0..pairs {
                    d.skip(1)?; // 0x08
                    let mods = d.i32()?;
                    // a Float since 20250107, a Double before
                    let v = match d.u8()? {
                        0x0c => d.f32()? as f64,
                        _ => d.f64()?,
                    };
                    // (stable keeps a rating it still has to work out again as its negative: it is shown as it is until then)
                    if mode == 0 && mods == 0 {
                        stars = (v as f32).abs();
                    }
                }
            }
        }
        d.skip(4)?; // drain time
        let total = d.i32()? as f64;
        d.skip(4)?; // preview time
        let tps = d.i32()?.max(0) as usize;
        // (milliseconds per beat, offset, uninherited) each: lazer's timing points are the uninherited ones, their beat length
        // kept between 6 and 60000
        let mut points = Vec::new();
        for _ in 0..tps {
            let (beat, time, uninherited) = (d.f64()?, d.f64()?, d.u8()? != 0);
            if uninherited {
                points.push((beat.clamp(6.0, 60000.0), time));
            }
        }
        d.skip(4 * 3 + 4 + 2 + 4)?; // ids, grades, local offset, stack leniency
        let mode = d.u8()?;
        let source = d.string()?;
        d.string()?; // tags
        let online_offset = d.i16()?;
        d.string()?; // title font
        let unplayed = d.u8()? != 0;
        let played = d.i64()?;
        d.skip(1)?; // osz2
        let folder = d.string()?;
        d.skip(8 + 5)?; // last checked, the five overrides
        if !floats {
            d.skip(2)?;
        }
        d.skip(4 + 1)?; // last modification, mania scroll speed
        let last_time = if total > 0.0 { total } else { points.last().map(|p| p.1).unwrap_or(0.0) };
        out.push(StableMap {
            artist,
            title,
            creator,
            version: version_name,
            file,
            folder,
            stars,
            ar,
            cs,
            mode,
            bpm: most_common_bpm(&points, last_time),
            length: total,
            source,
            online_offset,
            last_played: (!unplayed && played > 0).then(|| ticks_to_unix(played)),
            date_added: ticks_to_unix(modified),
        });
    }
    // only the user permissions are left: anything else means the layout was misread
    if bytes.len() - d.i != 4 {
        return Err(format!("osu!.db (version {version}) could not be read: {} bytes left over", bytes.len() - d.i));
    }
    Ok(out)
}

/// The background picture a difficulty names in its `[Events]` section (`0,0,"bg.jpg",0,0`), if any.
pub fn background_file(osu: &Path) -> Option<String> {
    use std::io::BufRead;
    let r = std::io::BufReader::new(std::fs::File::open(osu).ok()?);
    let mut events = false;
    for line in r.split(b'\n') {
        let line = line.ok()?;
        let t = String::from_utf8_lossy(&line);
        let t = t.trim();
        if t.starts_with('[') {
            if events {
                return None;
            }
            events = t == "[Events]";
            continue;
        }
        if events && (t.starts_with("0,0,") || t.starts_with("0, 0,")) {
            let name = t.split(',').nth(2)?.trim().trim_matches('"').to_string();
            return (!name.is_empty()).then_some(name);
        }
    }
    None
}

/// Unpack a beatmap archive (.osz from stable, .olz exported by lazer) into the temp folder and pick one osu!standard
/// difficulty from it: the one with the most objects.
pub fn open_archive(path: &Path) -> Result<PathBuf, String> {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "map".into());
    let dir = crate::work_dir().join("maps").join(stem);
    let stamp = dir.join(".extracted");
    let src_time = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let fresh = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok().zip(src_time).is_some_and(|(a, b)| a >= b);
    if !fresh {
        let _ = std::fs::remove_dir_all(&dir);
        let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut zip = zip::ZipArchive::new(f).map_err(|e| format!("{}: {e}", path.display()))?;
        zip.extract(&dir).map_err(|e| e.to_string())?;
        let _ = std::fs::write(&stamp, b"");
    }
    let mut best: Option<(usize, PathBuf)> = None;
    let mut stack = vec![dir.clone()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("osu")) {
                if let Ok(bm) = Beatmap::parse_file(&p) {
                    if bm.mode == 0 && !bm.objects.is_empty() && best.as_ref().is_none_or(|(n, _)| bm.objects.len() > *n) {
                        best = Some((bm.objects.len(), p));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p).ok_or_else(|| format!("{} has no osu!standard difficulty", path.display()))
}

#[cfg(test)]
mod tests {
    /// Reads the real osu!.db when osu!stable is installed on the machine running the tests.
    #[test]
    fn reads_the_local_osu_db() {
        let Some(db) = std::env::var_os("LOCALAPPDATA").map(|l| std::path::PathBuf::from(l).join("osu!").join("osu!.db")).filter(|p| p.is_file()) else { return };
        let t = std::time::Instant::now();
        let maps = super::read_osu_db(&db).unwrap();
        eprintln!("{} difficulties ({} osu!standard) in {:?}", maps.len(), maps.iter().filter(|m| m.mode == 0).count(), t.elapsed());
        assert!(maps.iter().any(|m| m.mode == 0 && !m.title.is_empty() && m.file.ends_with(".osu") && !m.folder.is_empty() && m.stars > 0.5 && m.stars < 20.0));
        let n = maps.len();
        assert!(maps.iter().filter(|m| m.date_added > 1_167_609_600 && m.date_added < 4_102_444_800).count() * 100 > n * 99);
        assert!(maps.iter().filter(|m| m.bpm > 20.0 && m.bpm < 1000.0 && m.length > 1000.0).count() * 10 > n * 9);
        eprintln!("played {}, with source {}, e.g. {} bpm {:.1} length {} added {}", maps.iter().filter(|m| m.last_played.is_some()).count(), maps.iter().filter(|m| !m.source.is_empty()).count(), maps[0].title, maps[0].bpm, maps[0].length, maps[0].date_added);
    }
}
