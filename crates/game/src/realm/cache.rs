//! The library in a file of this program's own: the stamp of the database it was read from, then the sets, the maps and the skins,
//! as lengths and bytes (little-endian). Anything that does not fit (another version, another database) is read again.
use super::{LazerMap, LazerSet, LazerSkin, Library, Stamp};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"SSLIB\x00\x00\x02";

fn file() -> PathBuf {
    crate::work_dir().join("lazer-library.bin")
}

#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.u64(v as u64);
    }
    fn f64(&mut self, v: f64) {
        self.u64(v.to_bits());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn opt_i64(&mut self, v: Option<i64>) {
        self.0.push(v.is_some() as u8);
        self.i64(v.unwrap_or(0));
    }
    fn opt_str(&mut self, v: &Option<String>) {
        self.0.push(v.is_some() as u8);
        self.str(v.as_deref().unwrap_or(""));
    }
    fn files(&mut self, files: &[(String, String)]) {
        self.u64(files.len() as u64);
        for (n, h) in files {
            self.str(n);
            self.str(h);
        }
    }
}

struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl Rd<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let s = self.b.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn len(&mut self) -> Option<usize> {
        // (no list or string is longer than what is left of the file)
        let n = self.u64()? as usize;
        (n <= self.b.len()).then_some(n)
    }
    fn i64(&mut self) -> Option<i64> {
        Some(self.u64()? as i64)
    }
    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_bits(self.u64()?))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_bits(u32::from_le_bytes(self.take(4)?.try_into().ok()?)))
    }
    fn str(&mut self) -> Option<String> {
        let n = self.len()?;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn flag(&mut self) -> Option<bool> {
        Some(self.take(1)?[0] != 0)
    }
    fn opt_i64(&mut self) -> Option<Option<i64>> {
        let some = self.flag()?;
        let v = self.i64()?;
        Some(some.then_some(v))
    }
    fn opt_str(&mut self) -> Option<Option<String>> {
        let some = self.flag()?;
        let v = self.str()?;
        Some(some.then_some(v))
    }
    fn files(&mut self) -> Option<Vec<(String, String)>> {
        (0..self.len()?).map(|_| Some((self.str()?, self.str()?))).collect()
    }
}

pub(super) fn save(dir: &Path, stamp: Stamp, lib: &Library) {
    let mut w = W::default();
    w.0.extend_from_slice(MAGIC);
    w.str(&dir.to_string_lossy());
    w.u64(stamp.0 as u64);
    w.u64((stamp.0 >> 64) as u64);
    w.u64(stamp.1);
    w.u64(lib.sets.len() as u64);
    for s in &lib.sets {
        w.files(&s.files);
    }
    w.u64(lib.maps.len() as u64);
    for m in &lib.maps {
        w.u64(m.set as u64);
        for s in [&m.file, &m.artist, &m.title, &m.creator, &m.version, &m.source] {
            w.str(s);
        }
        w.f32(m.stars);
        w.opt_str(&m.background);
        w.f64(m.bpm);
        w.f64(m.length);
        w.opt_i64(m.last_played);
        w.i64(m.date_added);
        w.opt_i64(m.date_ranked);
        w.opt_i64(m.date_submitted);
        w.f32(m.online_offset);
        w.f32(m.user_offset);
        w.f32(m.ar);
        w.f32(m.cs);
    }
    w.u64(lib.skins.len() as u64);
    for s in &lib.skins {
        w.str(&s.name);
        w.files(&s.files);
    }
    // written under another name and renamed, so a cache cut short is never read
    let to = file();
    let part = super::partial_name(&to);
    if let Some(p) = to.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if std::fs::write(&part, &w.0).is_ok() && std::fs::rename(&part, &to).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

pub(super) fn load(dir: &Path, stamp: Stamp) -> Option<Library> {
    let b = std::fs::read(file()).ok()?;
    let mut r = Rd { b: &b, p: 0 };
    if r.take(8)? != MAGIC || r.str()? != dir.to_string_lossy() {
        return None;
    }
    let (lo, hi, size) = (r.u64()?, r.u64()?, r.u64()?);
    if ((hi as u128) << 64 | lo as u128, size) != stamp {
        return None;
    }
    let sets: Vec<LazerSet> = (0..r.len()?).map(|_| Some(LazerSet { files: r.files()? })).collect::<Option<_>>()?;
    let maps: Vec<LazerMap> = (0..r.len()?)
        .map(|_| {
            let set = r.u64()? as usize;
            (set < sets.len()).then_some(())?;
            Some(LazerMap {
                set,
                file: r.str()?,
                artist: r.str()?,
                title: r.str()?,
                creator: r.str()?,
                version: r.str()?,
                source: r.str()?,
                stars: r.f32()?,
                background: r.opt_str()?,
                bpm: r.f64()?,
                length: r.f64()?,
                last_played: r.opt_i64()?,
                date_added: r.i64()?,
                date_ranked: r.opt_i64()?,
                date_submitted: r.opt_i64()?,
                online_offset: r.f32()?,
                user_offset: r.f32()?,
                ar: r.f32()?,
                cs: r.f32()?,
            })
        })
        .collect::<Option<_>>()?;
    let skins: Vec<LazerSkin> = (0..r.len()?).map(|_| Some(LazerSkin { name: r.str()?, files: r.files()? })).collect::<Option<_>>()?;
    (r.p == b.len()).then(|| Library::new(sets, maps, skins))
}
