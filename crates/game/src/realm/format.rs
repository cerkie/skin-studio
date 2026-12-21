//! The Realm file format: node headers, arrays, cluster trees and the columns of a table.
use super::*;

struct Hdr {
    inner: bool,
    has_refs: bool,
    ctx: bool,
    wtype: u8,
    width: usize,
    size: usize,
}

pub(super) struct Realm {
    /// The file, mapped (not read): only the parts that are looked at are loaded, and they are the system's file cache, not memory
    /// of this program's own. (Held only while the library is read: lazer cannot shrink the file while it is mapped.)
    d: memmap2::Mmap,
}

impl Realm {
    fn hdr(&self, r: usize) -> R<Hdr> {
        let h = self.d.get(r..r + 8).ok_or("bad ref")?;
        if &h[..4] != b"AAAA" {
            return Err(format!("not an array at {r}"));
        }
        let b = h[4];
        let wndx = (b & 7) as usize;
        Ok(Hdr { inner: b >> 7 & 1 == 1, has_refs: b >> 6 & 1 == 1, ctx: b >> 5 & 1 == 1, wtype: b >> 3 & 3, width: if wndx == 0 { 0 } else { 1 << (wndx - 1) }, size: (h[5] as usize) << 16 | (h[6] as usize) << 8 | h[7] as usize })
    }

    fn at(&self, r: usize, h: &Hdr, i: usize, signed: bool) -> R<i64> {
        let base = r + 8;
        let w = h.width;
        if w == 0 {
            return Ok(0);
        }
        if w < 8 {
            let per = 8 / w;
            let byte = *self.d.get(base + i / per).ok_or("short array")?;
            return Ok(((byte >> ((i % per) * w)) & ((1u16 << w) - 1) as u8) as i64);
        }
        let n = w / 8;
        let s = self.d.get(base + i * n..base + (i + 1) * n).ok_or("short array")?;
        let mut v = 0u64;
        for (k, b) in s.iter().enumerate() {
            v |= (*b as u64) << (8 * k);
        }
        Ok(if signed && n < 8 && v >> (n * 8 - 1) & 1 == 1 { (v | (u64::MAX << (n * 8))) as i64 } else { v as i64 })
    }

    pub(super) fn arr(&self, r: usize) -> R<Vec<i64>> {
        let h = self.hdr(r)?;
        if h.wtype != 0 {
            return Err("unexpected array type".into());
        }
        (0..h.size).map(|i| self.at(r, &h, i, true)).collect()
    }

    fn uarr(&self, r: usize) -> R<Vec<i64>> {
        let h = self.hdr(r)?;
        (0..h.size).map(|i| self.at(r, &h, i, false)).collect()
    }

    /// The values of a float column leaf (four bytes each, little-endian).
    pub(super) fn floats(&self, r: usize) -> R<Vec<f32>> {
        let h = self.hdr(r)?;
        let b = self.d.get(r + 8..r + 8 + h.size * 4).ok_or("short floats")?;
        Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect())
    }

    /// The values of a double column leaf (eight bytes each, little-endian).
    pub(super) fn doubles(&self, r: usize) -> R<Vec<f64>> {
        let h = self.hdr(r)?;
        let b = self.d.get(r + 8..r + 8 + h.size * 8).ok_or("short doubles")?;
        Ok(b.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect())
    }
    /// The values of a timestamp column leaf, as Unix seconds: an array of the seconds (whose first entry is the value that
    /// stands for null) and one of the nanoseconds.
    pub(super) fn timestamps(&self, r: usize) -> R<Vec<Option<i64>>> {
        let a = self.arr(r)?;
        let secs = self.arr(*a.first().ok_or("short timestamps")? as usize)?;
        let null = *secs.first().ok_or("short timestamps")?;
        Ok(secs[1..].iter().map(|&v| (v != null).then_some(v)).collect())
    }

    fn blob(&self, r: usize) -> R<&[u8]> {
        let h = self.hdr(r)?;
        self.d.get(r + 8..r + 8 + h.size).ok_or_else(|| "short blob".to_string())
    }

    fn utf8(b: &[u8]) -> String {
        String::from_utf8_lossy(b).into_owned()
    }

    /// The strings of one column leaf: short strings, medium (offsets + blob) or big (one blob each).
    pub(super) fn strings(&self, r: usize) -> R<Vec<String>> {
        let h = self.hdr(r)?;
        if !h.has_refs {
            if h.width == 0 {
                return Ok(vec![String::new(); h.size]);
            }
            return (0..h.size)
                .map(|i| {
                    let raw = self.d.get(r + 8 + i * h.width..r + 8 + (i + 1) * h.width).ok_or("short strings")?;
                    let pad = *raw.last().unwrap() as usize;
                    Ok(Self::utf8(&raw[..h.width.saturating_sub(1 + pad)]))
                })
                .collect();
        }
        if h.ctx {
            return self.arr(r)?.into_iter().map(|b| if b == 0 { Ok(String::new()) } else { Ok(Self::utf8(self.blob(b as usize)?).trim_end_matches('\0').to_string()) }).collect();
        }
        let a = self.arr(r)?;
        let offs = self.arr(a[0] as usize)?;
        let bl = self.blob(a[1] as usize)?;
        let mut prev = 0usize;
        let mut out = Vec::new();
        for o in offs {
            let o = (o as usize).min(bl.len());
            // each string of a medium leaf is stored with a zero byte after it
            out.push(Self::utf8(&bl[prev.min(o)..o]).trim_end_matches('\0').to_string());
            prev = o;
        }
        Ok(out)
    }

    pub(super) fn table(&self, name: &str) -> R<Table> {
        let flags = *self.d.get(23).ok_or("short file")?;
        let top = u64::from_le_bytes(self.d[(flags & 1) as usize * 8..(flags & 1) as usize * 8 + 8].try_into().unwrap()) as usize;
        let t = self.arr(top)?;
        let names = self.strings(t[0] as usize)?;
        let tabs = self.arr(t[1] as usize)?;
        let want = format!("class_{name}");
        let i = names.iter().position(|n| *n == want).ok_or_else(|| format!("no table {name}"))?;
        let tt = self.arr(tabs[i] as usize)?;
        let spec = self.arr(tt[0] as usize)?;
        let cols = self.strings(spec[1] as usize)?;
        let idx = self.arr(spec[5] as usize)?.into_iter().map(|k| (k & 0xFFFF) as usize).collect();
        Ok(Table { root: tt[2] as usize, cols, idx })
    }

    /// The values of a list column: one array, or, for a long list, the leaves of a B+tree of arrays (an inner node holds a
    /// tagged size or an offsets array first, the children, and a tagged total last).
    pub(super) fn flat_list(&self, r: usize) -> R<Vec<i64>> {
        let h = self.hdr(r)?;
        let a = self.arr(r)?;
        if !h.inner {
            return Ok(a);
        }
        let mut out = Vec::new();
        for c in a.iter().skip(1).take(a.len().saturating_sub(2)) {
            out.extend(self.flat_list(*c as usize)?);
        }
        Ok(out)
    }

    /// Every leaf of a cluster tree with the first object key it holds.
    pub(super) fn leaves(&self, r: usize, base: i64, out: &mut Vec<(usize, i64)>) -> R<()> {
        let h = self.hdr(r)?;
        if h.inner {
            let a = self.arr(r)?;
            let children = &a[3..];
            // without an array of keys, child i starts at i << (8 * depth): 256 keys a leaf, 256 children an inner node, and the
            // second entry is the (tagged) depth of the tree under this node
            let depth = (a[1] >> 1).max(1);
            let keys = if a[0] != 0 { self.uarr(a[0] as usize)? } else { (0..children.len() as i64).map(|i| i << (8 * depth)).collect() };
            for (k, c) in keys.iter().zip(children) {
                self.leaves(*c as usize, base + k, out)?;
            }
        } else {
            out.push((r, base));
        }
        Ok(())
    }

    /// The object keys of a leaf.
    pub(super) fn keys(&self, leaf: &[i64], base: i64) -> R<Vec<i64>> {
        let k = leaf[0];
        if k & 1 == 1 {
            Ok((0..k >> 1).map(|i| base + i).collect())
        } else {
            Ok(self.uarr(k as usize)?.into_iter().map(|x| base + x).collect())
        }
    }
}

pub(super) struct Table {
    root: usize,
    cols: Vec<String>,
    idx: Vec<usize>,
}

impl Table {
    pub(super) fn col(&self, leaf: &[i64], name: &str) -> R<usize> {
        let i = self.cols.iter().position(|c| c == name).ok_or_else(|| format!("no column {name}"))?;
        leaf.get(1 + self.idx[i]).map(|v| *v as usize).ok_or_else(|| "short cluster".to_string())
    }
}

pub(super) fn open(dir: &Path) -> R<Realm> {
    let path = dir.join("client.realm");
    let f = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Safety: the map is only read, through bounds-checked slices (a ref past the end is an error, not a crash). lazer may write
    // the file meanwhile (Realm appends and then moves its top ref), which at worst gives a read that fails and is tried again later.
    let d = unsafe { memmap2::Mmap::map(&f) }.map_err(|e| format!("{}: {e}", path.display()))?;
    if d.get(16..20) != Some(b"T-DB") {
        return Err("client.realm is not a Realm file".into());
    }
    Ok(Realm { d })
}

impl Realm {
    /// The leaves of a table, each with its object keys.
    pub(super) fn rows(&self, t: &Table) -> R<Vec<(Vec<i64>, Vec<i64>)>> {
        let mut ls = Vec::new();
        self.leaves(t.root, 0, &mut ls)?;
        ls.into_iter()
            .map(|(l, base)| {
                let a = self.arr(l)?;
                let keys = self.keys(&a, base)?;
                Ok((a, keys))
            })
            .collect()
    }
}
