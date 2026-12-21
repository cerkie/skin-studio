//! A small read-only reader for osu!lazer's `client.realm`.
//!
//! lazer keeps its beatmap sets in a Realm database and the files themselves in a content-addressed `files` folder
//! (`files/a/ab/abcdef...` named by SHA-256). The database is what says which hashes belong to which set and what each
//! is called. This reads just enough of the Realm file format (core 13, file format 24) to list those: the arrays, the
//! cluster trees of tables, string, link and link-list columns of `BeatmapSet`, `RealmNamedFileUsage` and `File`.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::library::xorshift;

mod cache;
mod format;
mod read;
mod copies;

use format::*;
use read::*;
pub use copies::*;

#[cfg(test)]
mod tests;

type R<T> = Result<T, String>;

/// One beatmap set of the lazer database: its files as (name, SHA-256).
pub struct LazerSet {
    pub files: Vec<(String, String)>,
}

/// Where lazer keeps its data (the folder holding `client.realm` and `files`).
pub fn lazer_dir() -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("OSU_LAZER_DIR") {
        c.push(PathBuf::from(p));
    }
    if let Some(a) = std::env::var_os("APPDATA") {
        c.push(PathBuf::from(a).join("osu"));
    }
    if let Some(h) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let h = PathBuf::from(h);
        c.push(h.join(".local/share/osu"));
        c.push(h.join("Library/Application Support/osu"));
        c.push(h.join(".var/app/sh.ppy.osu/data/osu"));
    }
    c.into_iter().find(|p| p.join("client.realm").is_file() && p.join("files").is_dir())
}

/// One difficulty of the lazer library, as lazer itself lists it.
pub struct LazerMap {
    /// Its set, as an index into `Library::sets`.
    pub set: usize,
    /// The .osu file's name in the set.
    pub file: String,
    pub artist: String,
    pub title: String,
    pub creator: String,
    pub version: String,
    pub stars: f32,
    /// The hash of the set's background picture, when it has one.
    pub background: Option<String>,
    pub bpm: f64,
    /// From the first to the last object, in milliseconds.
    pub length: f64,
    pub source: String,
    /// Unix seconds.
    pub last_played: Option<i64>,
    /// The set's dates, in Unix seconds.
    pub date_added: i64,
    pub date_ranked: Option<i64>,
    pub date_submitted: Option<i64>,
    /// The set's online offset (`BeatmapSetInfo.OnlineOffset`, set on the website) and the player's own offset for this difficulty
    /// (`BeatmapUserSettings.Offset`), in ms, as lazer adds them to its clock (the online one with a minus sign).
    pub online_offset: f32,
    pub user_offset: f32,
    pub ar: f32,
    pub cs: f32,
}

/// One skin of the lazer database: its name and files as (name, SHA-256).
#[derive(Clone)]
pub struct LazerSkin {
    pub name: String,
    pub files: Vec<(String, String)>,
}

/// What is read of lazer's database: the beatmap sets, their osu!standard difficulties and the skins.
pub struct Library {
    pub sets: Vec<LazerSet>,
    pub maps: Vec<LazerMap>,
    pub skins: Vec<LazerSkin>,
    /// The sets and the skins by the names they go by (`map_path`, `skin_path`); made when first asked.
    set_by_key: std::sync::OnceLock<HashMap<String, usize>>,
    skin_by_key: std::sync::OnceLock<HashMap<String, usize>>,
}

impl Library {
    fn new(sets: Vec<LazerSet>, maps: Vec<LazerMap>, skins: Vec<LazerSkin>) -> Library {
        Library { sets, maps, skins, set_by_key: Default::default(), skin_by_key: Default::default() }
    }

    /// The set named `key` (`set_key`).
    fn set_in(&self, key: &str) -> Option<&LazerSet> {
        let by = self.set_by_key.get_or_init(|| self.sets.iter().enumerate().map(|(i, s)| (set_key(s), i)).collect());
        by.get(key).map(|&i| &self.sets[i])
    }

    /// The skin named `key` (`skin_key`).
    fn skin_in(&self, key: &str) -> Option<&LazerSkin> {
        let by = self.skin_by_key.get_or_init(|| self.skins.iter().enumerate().map(|(i, s)| (skin_key(s), i)).collect());
        by.get(key).map(|&i| &self.skins[i])
    }
}

/// lazer's database (read-only: no file of lazer's is opened but `client.realm`), read once and kept until the database changes. What
/// was read is also kept in a file of this program's (`cache`), so a start with the database as it was does not read it again
/// (reading it is most of a second on a fast machine for a library of 30 000 sets; the cache, a small part of that).
pub fn library(dir: &Path) -> R<std::sync::Arc<Library>> {
    use std::sync::{Arc, Mutex};
    type Cached = (PathBuf, Stamp, Arc<Library>);
    static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
    let stamp = db_stamp(dir).ok_or("client.realm was not found")?;
    // (kept locked while it is read: another thread that asks meanwhile waits for this read instead of making its own)
    let mut kept = CACHE.lock().unwrap();
    if let Some((d, s, lib)) = kept.as_ref() {
        if d == dir && *s == stamp {
            return Ok(lib.clone());
        }
    }
    let lib = match cache::load(dir, stamp) {
        Some(lib) => lib,
        None => {
            let lib = parse(dir)?;
            cache::save(dir, stamp, &lib);
            lib
        }
    };
    let lib = Arc::new(lib);
    *kept = Some((dir.to_path_buf(), stamp, lib.clone()));
    Ok(lib)
}

/// When the database file last changed (as Unix nanoseconds) and its size: what the library is kept by.
type Stamp = (u128, u64);

fn db_stamp(dir: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(dir.join("client.realm")).ok()?;
    Some((m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos(), m.len()))
}

/// Whether a difficulty can be played in the preview: osu!standard, with sliders and a few hundred objects.
fn suitable(bm: &crate::beatmap::Beatmap) -> bool {
    bm.mode == 0 && bm.objects.len() >= 150 && bm.objects.iter().any(|o| matches!(o.kind, crate::beatmap::Kind::Slider(_)))
}

/// A random osu!standard difficulty from the lazer library (by its `map_path`); with `stars`, one whose star rating (as
/// lazer worked it out) is in that range.
pub fn random_map(dir: &Path, seed: u64, stars: Option<(f32, f32)>) -> R<PathBuf> {
    let mut s = seed | 1;
    let lib = library(dir)?;
    let playable = |set: &LazerSet, name: &str| -> Option<PathBuf> {
        let f = map_path(set, name);
        let bm = crate::beatmap::Beatmap::parse_file(&f).ok()?;
        (suitable(&bm) && bm.audio_path().is_file()).then_some(f)
    };
    if let Some((lo, hi)) = stars {
        let fit: Vec<&LazerMap> = lib.maps.iter().filter(|m| m.stars > 0.0 && m.stars >= lo && m.stars <= hi).collect();
        if fit.is_empty() {
            return Err(format!("The osu!lazer library has no map {}.", crate::library::star_range_text(lo, hi)));
        }
        for _ in 0..300 {
            let m = fit[(xorshift(&mut s) % fit.len() as u64) as usize];
            if let Some(f) = playable(&lib.sets[m.set], &m.file) {
                return Ok(f);
            }
        }
        return Err(format!("No playable map {} was found in the osu!lazer library.", crate::library::star_range_text(lo, hi)));
    }
    let sets: Vec<&LazerSet> = lib.sets.iter().filter(|s| s.files.iter().any(|(n, _)| n.to_lowercase().ends_with(".osu"))).collect();
    if sets.is_empty() {
        return Err("The lazer library has no beatmaps.".into());
    }
    for _ in 0..300 {
        let set = sets[(xorshift(&mut s) % sets.len() as u64) as usize];
        let osus: Vec<&(String, String)> = set.files.iter().filter(|(n, _)| n.to_lowercase().ends_with(".osu")).collect();
        let (name, _) = osus[(xorshift(&mut s) % osus.len() as u64) as usize];
        if let Some(f) = playable(set, name) {
            return Ok(f);
        }
    }
    Err("No suitable map found in the lazer library.".into())
}
