//! The library read out of the database: the files, beatmap sets, difficulties and skins.
use super::*;

/// The file hashes by object key, and the named file usages (name, key of the file) by object key: what the sets and the skins list
/// their files through.
type FileTables = (HashMap<i64, String>, HashMap<i64, (String, i64)>);

fn file_tables(rl: &Realm) -> R<FileTables> {
    let file_t = rl.table("File")?;
    let mut hashes: HashMap<i64, String> = HashMap::new();
    for (a, keys) in rl.rows(&file_t)? {
        let h = rl.strings(file_t.col(&a, "Hash")?)?;
        for (k, s) in keys.into_iter().zip(h) {
            hashes.insert(k, s);
        }
    }
    let nfu_t = rl.table("RealmNamedFileUsage")?;
    let mut usage: HashMap<i64, (String, i64)> = HashMap::new();
    for (a, keys) in rl.rows(&nfu_t)? {
        let names = rl.strings(nfu_t.col(&a, "Filename")?)?;
        let links = rl.arr(nfu_t.col(&a, "File")?)?;
        for ((k, n), l) in keys.into_iter().zip(names).zip(links) {
            usage.insert(k, (n, l - 1));
        }
    }
    Ok((hashes, usage))
}

/// Every set in the database that is not waiting to be deleted, and where each object key of the set table is among them.
fn sets_keyed(rl: &Realm, (hashes, usage): &FileTables) -> R<(Vec<LazerSet>, HashMap<i64, usize>)> {
    let set_t = rl.table("BeatmapSet")?;
    let mut sets = Vec::new();
    let mut by_key = HashMap::new();
    for (a, keys) in rl.rows(&set_t)? {
        let lists = rl.arr(set_t.col(&a, "Files")?)?;
        let pending = rl.arr(set_t.col(&a, "DeletePending")?)?;
        for i in 0..keys.len() {
            if pending.get(i).copied().unwrap_or(0) != 0 || lists[i] == 0 {
                continue;
            }
            let files = rl.flat_list(lists[i] as usize)?.into_iter().filter_map(|k| {
                let (name, f) = usage.get(&k)?;
                Some((name.clone(), hashes.get(f)?.clone()))
            }).collect();
            by_key.insert(keys[i], sets.len());
            sets.push(LazerSet { files });
        }
    }
    Ok((sets, by_key))
}

/// The osu!standard difficulties of the database, by their sets.
fn maps_of(rl: &Realm, sets: &[LazerSet], set_of: &HashMap<i64, usize>) -> R<Vec<LazerMap>> {
    // rulesets by key ("osu" is osu!standard), mappers by key, then the metadata (title, artist, mapper, background) by key
    let rs_t = rl.table("Ruleset")?;
    let mut ruleset: HashMap<i64, String> = HashMap::new();
    for (a, keys) in rl.rows(&rs_t)? {
        ruleset.extend(keys.into_iter().zip(rl.strings(rs_t.col(&a, "ShortName")?)?));
    }
    let user_t = rl.table("RealmUser")?;
    let mut users: HashMap<i64, String> = HashMap::new();
    for (a, keys) in rl.rows(&user_t)? {
        users.extend(keys.into_iter().zip(rl.strings(user_t.col(&a, "Username")?)?));
    }
    let meta_t = rl.table("BeatmapMetadata")?;
    let mut meta: HashMap<i64, (String, String, String, String, String)> = HashMap::new();
    for (a, keys) in rl.rows(&meta_t)? {
        let title = rl.strings(meta_t.col(&a, "Title")?)?;
        let artist = rl.strings(meta_t.col(&a, "Artist")?)?;
        let author = rl.arr(meta_t.col(&a, "Author")?)?;
        let bg = rl.strings(meta_t.col(&a, "BackgroundFile")?)?;
        let source = rl.strings(meta_t.col(&a, "Source")?)?;
        for (i, k) in keys.into_iter().enumerate() {
            let who = author.get(i).and_then(|l| users.get(&(l - 1))).cloned().unwrap_or_default();
            meta.insert(k, (artist[i].clone(), title[i].clone(), who, bg[i].clone(), source[i].clone()));
        }
    }
    // the dates and the online offset of the sets, by set
    let set_t = rl.table("BeatmapSet")?;
    let mut dates: HashMap<usize, (i64, Option<i64>, Option<i64>, f32)> = HashMap::new();
    for (a, keys) in rl.rows(&set_t)? {
        let added = rl.timestamps(set_t.col(&a, "DateAdded")?)?;
        let ranked = rl.timestamps(set_t.col(&a, "DateRanked")?)?;
        let submitted = rl.timestamps(set_t.col(&a, "DateSubmitted")?)?;
        // (an older database has no such column: no offset)
        let online = set_t.col(&a, "OnlineOffset").and_then(|c| rl.arr(c)).unwrap_or_default();
        for (i, k) in keys.into_iter().enumerate() {
            if let Some(&si) = set_of.get(&k) {
                dates.insert(si, (added.get(i).copied().flatten().unwrap_or(0), ranked.get(i).copied().flatten(), submitted.get(i).copied().flatten(), online.get(i).copied().unwrap_or(0) as f32));
            }
        }
    }
    // the player's own offset of each difficulty, by the key of its settings (an object of their own, linked from the difficulty)
    let mut user_offsets: HashMap<i64, f32> = HashMap::new();
    if let Ok(us_t) = rl.table("BeatmapUserSettings") {
        for (a, keys) in rl.rows(&us_t)? {
            let off = us_t.col(&a, "Offset").and_then(|c| rl.doubles(c)).unwrap_or_default();
            user_offsets.extend(keys.into_iter().zip(off.into_iter().map(|v| if v.is_finite() { v as f32 } else { 0.0 })));
        }
    }
    let mut diffs: HashMap<i64, (f32, f32)> = HashMap::new();
    if let Ok(dt) = rl.table("BeatmapDifficulty") {
        for (a, keys) in rl.rows(&dt)? {
            let ar = dt.col(&a, "ApproachRate").and_then(|c| rl.floats(c)).unwrap_or_default();
            let cs = dt.col(&a, "CircleSize").and_then(|c| rl.floats(c)).unwrap_or_default();
            for (i, k) in keys.into_iter().enumerate() {
                let a_v = ar.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                let c_v = cs.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                diffs.insert(k, (a_v, c_v));
            }
        }
    }
    let map_t = rl.table("Beatmap")?;
    let mut maps = Vec::new();
    for (a, keys) in rl.rows(&map_t)? {
        let version = rl.strings(map_t.col(&a, "DifficultyName")?)?;
        let rs = rl.arr(map_t.col(&a, "Ruleset")?)?;
        let md = rl.arr(map_t.col(&a, "Metadata")?)?;
        let set = rl.arr(map_t.col(&a, "BeatmapSet")?)?;
        let hash = rl.strings(map_t.col(&a, "Hash")?)?;
        let hidden = rl.arr(map_t.col(&a, "Hidden")?)?;
        let stars = rl.doubles(map_t.col(&a, "StarRating")?)?;
        let bpm = rl.doubles(map_t.col(&a, "BPM")?)?;
        let length = rl.doubles(map_t.col(&a, "Length")?)?;
        let played = rl.timestamps(map_t.col(&a, "LastPlayed")?)?;
        let settings = map_t.col(&a, "UserSettings").and_then(|c| rl.arr(c)).unwrap_or_default();
        let diff_links = map_t.col(&a, "Difficulty").and_then(|c| rl.arr(c)).unwrap_or_default();
        for i in 0..keys.len() {
            if hidden.get(i).copied().unwrap_or(0) != 0 || ruleset.get(&(rs[i] - 1)).map(|s| s.as_str()) != Some("osu") {
                continue;
            }
            let Some(&si) = set_of.get(&(set[i] - 1)) else { continue };
            let files = &sets[si].files;
            let Some((file, _)) = files.iter().find(|(n, h)| *h == hash[i] && n.to_lowercase().ends_with(".osu")) else { continue };
            let (artist, title, creator, bg, source) = meta.get(&(md[i] - 1)).cloned().unwrap_or_default();
            let background = (!bg.is_empty()).then(|| files.iter().find(|(n, _)| n.eq_ignore_ascii_case(&bg)).map(|(_, h)| h.clone())).flatten();
            let s = stars.get(i).copied().unwrap_or(0.0);
            let (date_added, date_ranked, date_submitted, online_offset) = dates.get(&si).copied().unwrap_or_default();
            let user_offset = settings.get(i).filter(|l| **l > 0).and_then(|l| user_offsets.get(&(l - 1))).copied().unwrap_or(0.0);
            let (ar, cs) = diff_links.get(i).filter(|l| **l > 0).and_then(|l| diffs.get(&(l - 1))).copied().unwrap_or((0.0, 0.0));
            let finite = |v: Option<&f64>| v.copied().filter(|v| v.is_finite()).unwrap_or(0.0);
            maps.push(LazerMap {
                set: si,
                file: file.clone(),
                artist,
                title,
                creator,
                version: version[i].clone(),
                stars: if s.is_finite() { s as f32 } else { 0.0 },
                background,
                bpm: finite(bpm.get(i)),
                length: finite(length.get(i)),
                source,
                last_played: played.get(i).copied().flatten(),
                date_added,
                date_ranked,
                date_submitted,
                online_offset,
                user_offset,
                ar,
                cs,
            });
        }
    }
    Ok(maps)
}

/// Every skin of the lazer database that has files of its own (the skins that come with the game have none).
fn skins_of(rl: &Realm, (hashes, usage): &FileTables) -> R<Vec<LazerSkin>> {
    let skin_t = rl.table("Skin")?;
    let mut skins = Vec::new();
    for (a, keys) in rl.rows(&skin_t)? {
        let names = rl.strings(skin_t.col(&a, "Name")?)?;
        let lists = rl.arr(skin_t.col(&a, "Files")?)?;
        let pending = rl.arr(skin_t.col(&a, "DeletePending")?)?;
        for i in 0..keys.len() {
            if pending.get(i).copied().unwrap_or(0) != 0 || lists[i] == 0 {
                continue;
            }
            let files: Vec<(String, String)> = rl.flat_list(lists[i] as usize)?.into_iter().filter_map(|k| {
                let (name, f) = usage.get(&k)?;
                Some((name.trim_end_matches('\0').to_string(), hashes.get(f)?.trim_end_matches('\0').to_string()))
            }).collect();
            if !files.is_empty() {
                skins.push(LazerSkin { name: names.get(i).cloned().unwrap_or_default(), files });
            }
        }
    }
    Ok(skins)
}

pub(super) fn folder_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Reads the whole database (each table once).
pub(super) fn parse(dir: &Path) -> R<Library> {
    let rl = open(dir)?;
    let files = file_tables(&rl)?;
    let (sets, set_of) = sets_keyed(&rl, &files)?;
    let maps = maps_of(&rl, &sets, &set_of)?;
    let skins = skins_of(&rl, &files)?;
    Ok(Library::new(sets, maps, skins))
}
