//! Experimental: how far a map's timing is off from its music, worked out from the music itself.
//!
//! Many maps are timed a few milliseconds early or late, and not always by the same amount: each red line (uninherited timing point)
//! was placed by hand. So the music is decoded with the same decoder that plays it, turned into an onset curve (how sharply the
//! sound gets louder, millisecond by millisecond, in three frequency bands, so kicks, snares and hi-hats all count), and the hit
//! objects are slid against it: the shift that puts the most objects on onsets is the offset. That is done for the whole map, then
//! for each red line's stretch of the map within a short distance of the whole map's result (so a stream cannot be matched a
//! quarter beat off). A result that does not stand out is not used. The hitsounds go on the onsets: by the owner's ear that is
//! right to within about a millisecond (Rasen Zetsubou (Frey) -13.8 found, -14 to -16 heard; Taketori Hishou (Heilia) -30.3
//! found, about -30 heard). Putting them later, where the music has swelled to half its energy, was tried and was late by up to 8 ms.
use game::beatmap::{Beatmap, Kind};

/// How far from the map's own timing the whole map is searched, in ms.
const RANGE: i32 = 60;
/// How far a red line's stretch may differ from the whole map, in ms.
const SECTION_RANGE: i32 = 30;
/// The fewest objects a stretch needs to be timed on its own (fewer join the stretch before).
const MIN_OBJECTS: usize = 40;
/// How much the best shift has to stand out from the others (in standard deviations of all the shifts' scores).
const SURE: f32 = 2.0;
/// How close each half of the objects (every other one) has to come to the whole map's result, in ms. (On real maps 0 to 5.3 ms;
/// music that has nothing to do with the map: tens of ms.)
const AGREE: f32 = 8.0;
/// Some songs have two onsets a few ms apart (Eu Li Na Biblia (Sped Up): -25 and -35 ms in every difficulty), and a half may pick
/// the other one. That still agrees when it is no further than `NEAR` and the whole map scores nearly as well there (at most `TIE`
/// standard deviations below its best). Over 60 maps put on another map's song, this let one more through.
const NEAR: f32 = 20.0;
const TIE: f32 = 0.75;
/// What most maps come to (the median over 60 lazer maps; nearly all are -40 to -12): where the music's beats are against the
/// objects as this program plays them (its samples match ffmpeg's, which trims an mp3 as BASS does, to the sample on 24 songs; the
/// onset curve is about 1 ms off on real drum samples). A map that cannot be told gets it, as it is the likeliest.
pub const TYPICAL: f32 = -23.0;

/// What the interface says when a map could not be told.
pub fn untold() -> String {
    format!("Could not tell from this song; uses the usual {TYPICAL:+.0} ms.")
}

/// The music offset that puts a map's objects on the beats of its song, by map time: each stretch from `from_ms` on.
#[derive(Clone, Debug, PartialEq)]
pub struct Offsets {
    pub sections: Vec<Section>,
    /// The whole map's result, when it stood out.
    pub overall: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Section {
    pub from_ms: f32,
    pub offset_ms: f32,
    /// This stretch was timed on its own (otherwise it has the whole map's offset).
    pub own: bool,
}

impl Offsets {
    /// The offset at map time `t`, as found.
    pub fn at(&self, t: f32) -> f32 {
        self.sections.iter().rev().find(|s| s.from_ms <= t).or(self.sections.first()).map(|s| s.offset_ms).unwrap_or(0.0)
    }

    /// What was found, in a few words for the interface.
    pub fn describe(&self) -> String {
        if self.overall.is_none() && !self.sections.iter().any(|s| s.own) {
            return untold();
        }
        let (lo, hi) = self.sections.iter().fold((f32::MAX, f32::MIN), |(lo, hi), s| (lo.min(s.offset_ms), hi.max(s.offset_ms)));
        if hi - lo < 1.5 {
            format!("Lines this song up with the map at {:+.0} ms.", self.at(0.0))
        } else {
            format!("Lines this song up with the map at {lo:+.0} to {hi:+.0} ms over {} timing sections.", self.sections.len())
        }
    }
}

/// The offsets for a map, from its audio file (`None` when the music cannot be read or the map has too few objects).
pub fn estimate(map: &Beatmap) -> Option<Offsets> {
    use rodio::Source;
    let file = std::fs::File::open(map.audio_path()).ok()?;
    let dec = rodio::Decoder::try_from(file).ok()?;
    let (channels, rate) = (dec.channels().get() as usize, dec.sample_rate().get() as usize);
    // mixed down while it is decoded: the song is never held in memory with all its channels (a third of the memory for a stereo song)
    let ch = channels.max(1);
    let mut mono: Vec<f32> = Vec::with_capacity(dec.total_duration().map_or(0, |d| (d.as_secs_f64() * rate as f64) as usize + rate));
    let (mut acc, mut k) = (0.0f32, 0);
    for s in dec {
        acc += s;
        k += 1;
        if k == ch {
            mono.push(acc / ch as f32);
            (acc, k) = (0.0, 0);
        }
    }
    let onset = onset_curve(&mono, rate);
    let hits: Vec<f32> = map.objects.iter().filter(|o| !matches!(o.kind, Kind::Spinner)).map(|o| o.time).collect();
    let reds: Vec<f32> = map.timing.iter().filter(|t| t.uninherited).map(|t| t.time).collect();
    from_onsets(&onset, &hits, &reds)
}

/// The onset curve of a mono signal, one value per millisecond: the rise of the energy, in three bands (below 200 Hz, 200 Hz to
/// 2 kHz, above), each band weighed so that its typical rise counts the same.
pub fn onset_curve(mono: &[f32], rate: usize) -> Vec<f32> {
    // millisecond k is the samples from k * rate / 1000 on (exactly, so the curve keeps time over a whole song)
    let edge = |k: usize| k * rate / 1000;
    let n = mono.len() * 1000 / rate.max(1);
    // one-pole low-passes split the bands
    let a = |hz: f32| 1.0 - (-2.0 * std::f32::consts::PI * hz / rate as f32).exp();
    let (a1, a2) = (a(200.0), a(2000.0));
    let (mut l1, mut l2) = (0.0f32, 0.0f32);
    let mut energy = vec![[0.0f32; 3]; n];
    for (k, e) in energy.iter_mut().enumerate() {
        for &x in &mono[edge(k)..edge(k + 1).min(mono.len())] {
            l1 += a1 * (x - l1);
            l2 += a2 * (x - l2);
            let bands = [l1, l2 - l1, x - l2];
            for b in 0..3 {
                e[b] += bands[b] * bands[b];
            }
        }
    }
    // the rise over 4 ms, of the energy summed over 4 ms on each side of it, in decibel-like steps (a quiet hi-hat counts as much
    // as a loud kick)
    let sum = |k: usize, b: usize, from: isize, to: isize| (from..to).map(|d| (k as isize + d).clamp(0, n as isize - 1) as usize).map(|j| energy[j][b]).sum::<f32>();
    let mut rise = vec![[0.0f32; 3]; n];
    for (k, r) in rise.iter_mut().enumerate() {
        for (b, v) in r.iter_mut().enumerate() {
            let (before, after) = (sum(k, b, -4, 0), sum(k, b, 0, 4));
            *v = ((after + 1e-7).ln() - (before + 1e-7).ln()).max(0.0);
        }
    }
    let mut weight = [1.0f32; 3];
    for (b, w) in weight.iter_mut().enumerate() {
        let mut v: Vec<f32> = rise.iter().map(|r| r[b]).filter(|v| *v > 0.0).collect();
        if !v.is_empty() {
            let mid = v.len() / 2;
            let (_, m, _) = v.select_nth_unstable_by(mid, f32::total_cmp);
            *w = 1.0 / m.max(1e-4);
        }
    }
    rise.iter().map(|r| (0..3).map(|b| r[b] * weight[b]).sum()).collect()
}

/// The score of every shift from `lo` to `hi` ms: the onset curve summed under the objects moved by it (an object at map time `t`
/// with the music offset `d` sounds at `t - d`).
fn scores(onset: &[f32], hits: &[f32], lo: i32, hi: i32) -> Vec<f32> {
    let at = |t: f32| -> f32 {
        if t < 0.0 || t >= (onset.len() - 1) as f32 {
            return 0.0;
        }
        let (k, f) = (t.floor() as usize, t.fract());
        onset[k] * (1.0 - f) + onset[k + 1] * f
    };
    (lo..=hi).map(|d| hits.iter().map(|&t| at(t - d as f32)).sum()).collect()
}

/// The mean and the standard deviation of the scores.
fn spread(s: &[f32]) -> (f32, f32) {
    let mean = s.iter().sum::<f32>() / s.len() as f32;
    (mean, (s.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / s.len() as f32).sqrt())
}

/// The best shift in `lo..=hi` (to a fraction of a millisecond), with how far it stands out from the other shifts (in standard
/// deviations of their scores); `None` when it is at the edge of the range.
fn peak(onset: &[f32], hits: &[f32], lo: i32, hi: i32) -> Option<(f32, f32)> {
    let s = scores(onset, hits, lo, hi);
    let (i, top) = s.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
    let (mean, sd) = spread(&s);
    if sd <= 0.0 || i == 0 || i == s.len() - 1 {
        return None;
    }
    // between whole milliseconds: the top of the parabola through the best and its neighbors
    let (a, b, c) = (s[i - 1], s[i], s[i + 1]);
    let den = a - 2.0 * b + c;
    let frac = if den.abs() > 1e-9 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
    Some((lo as f32 + i as f32 + frac, (top - mean) / sd))
}

/// The best shift in `lo..=hi`, when it can be trusted: it stands out from the others, and each half of the objects (every other
/// one) finds it too (see `AGREE`, `NEAR`, `TIE`). A shift that only happens to line up with the music is not found by both halves.
fn best(onset: &[f32], hits: &[f32], lo: i32, hi: i32) -> Option<f32> {
    let (d, z) = peak(onset, hits, lo, hi)?;
    if z < SURE {
        return None;
    }
    let s = scores(onset, hits, lo, hi);
    let (mean, sd) = spread(&s);
    let agrees = |k: usize| -> bool {
        let half: Vec<f32> = hits.iter().copied().skip(k).step_by(2).collect();
        let Some((p, _)) = peak(onset, &half, lo, hi) else { return false };
        let off = (p - d).abs();
        let i = (p.round() as i32 - lo).clamp(0, s.len() as i32 - 1) as usize;
        off <= AGREE || (off <= NEAR && z - (s[i] - mean) / sd <= TIE)
    };
    (agrees(0) && agrees(1)).then_some(d)
}

/// The offsets from an onset curve (one value per ms of the music), the times of the objects and those of the red lines.
pub fn from_onsets(onset: &[f32], hits: &[f32], reds: &[f32]) -> Option<Offsets> {
    if hits.len() < MIN_OBJECTS || onset.len() < 2 {
        return None;
    }
    let overall = best(onset, hits, -RANGE, RANGE);
    // the red lines' stretches, small ones joined to the one before
    let mut starts: Vec<f32> = vec![f32::MIN];
    for &r in reds.iter().skip(1) {
        starts.push(r);
    }
    let mut stretches: Vec<(f32, Vec<f32>)> = Vec::new();
    for (i, &from) in starts.iter().enumerate() {
        let to = starts.get(i + 1).copied().unwrap_or(f32::MAX);
        let mine: Vec<f32> = hits.iter().copied().filter(|&t| t >= from && t < to).collect();
        match stretches.last_mut() {
            Some((_, last)) if mine.len() < MIN_OBJECTS || last.len() < MIN_OBJECTS => last.extend(mine),
            _ => stretches.push((from, mine)),
        }
    }
    let base = overall.unwrap_or(0.0).round() as i32;
    let (lo, hi) = if overall.is_some() { (base - SECTION_RANGE, base + SECTION_RANGE) } else { (-RANGE, RANGE) };
    let sections = stretches
        .iter()
        .map(|(from, mine)| {
            // with one stretch, it is the whole map
            let own = if stretches.len() > 1 { best(onset, mine, lo, hi) } else { None };
            Section { from_ms: *from, offset_ms: own.or(overall).unwrap_or(TYPICAL), own: own.is_some() }
        })
        .collect();
    Some(Offsets { sections, overall })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A song made of drum-like hits (a decaying noise burst each) at `beats` ms, over a quiet hum.
    fn song(beats: &[f32], len_ms: f32, rate: usize) -> Vec<f32> {
        let n = (len_ms / 1000.0 * rate as f32) as usize;
        let mut s: Vec<f32> = (0..n).map(|i| 0.02 * (i as f32 * 220.0 * std::f32::consts::TAU / rate as f32).sin()).collect();
        let mut h = 0x2545_f491_4f6c_dd1du64;
        for &b in beats {
            let start = (b / 1000.0 * rate as f32) as usize;
            for j in 0..(rate / 20) {
                h ^= h << 13;
                h ^= h >> 7;
                h ^= h << 17;
                let noise = (h >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0;
                if let Some(v) = s.get_mut(start + j) {
                    *v += 0.6 * noise * (-(j as f32) / (rate as f32 * 0.015)).exp();
                }
            }
        }
        s
    }

    /// Objects on a 1/2 grid at 180 BPM with gaps, the way a map leaves some beats out.
    fn objects(from: f32, to: f32) -> Vec<f32> {
        let step = 60_000.0 / 180.0 / 2.0;
        (0..).map(|i| from + i as f32 * step).take_while(|&t| t < to).enumerate().filter(|(i, _)| i % 5 != 3).map(|(_, t)| t).collect()
    }

    #[test]
    fn finds_how_late_the_objects_are_against_the_music() {
        let rate = 44_100;
        let hits = objects(1000.0, 40_000.0);
        // the music has its hits 23 ms before the objects (and some hits no object is on)
        let mut beats: Vec<f32> = hits.iter().map(|t| t - 23.0).collect();
        beats.extend((0..60).map(|i| 1500.0 + i as f32 * 617.0));
        let onset = onset_curve(&song(&beats, 41_000.0, rate), rate);
        let o = from_onsets(&onset, &hits, &[0.0]).unwrap();
        let got = o.at(10_000.0);
        assert!((got - 23.0).abs() <= 1.5, "found {got:+.1} ms");
        assert!(o.overall.is_some());
    }

    #[test]
    fn each_red_line_gets_its_own_offset() {
        let rate = 44_100;
        let (a, b) = (objects(1000.0, 30_000.0), objects(30_000.0, 60_000.0));
        let mut beats: Vec<f32> = a.iter().map(|t| t - 8.0).collect();
        beats.extend(b.iter().map(|t| t + 12.0));
        let hits: Vec<f32> = a.iter().chain(&b).copied().collect();
        let onset = onset_curve(&song(&beats, 61_000.0, rate), rate);
        let o = from_onsets(&onset, &hits, &[0.0, 30_000.0]).unwrap();
        let (first, second) = (o.at(10_000.0), o.at(45_000.0));
        assert!((first - 8.0).abs() <= 1.5 && (second + 12.0).abs() <= 1.5, "found {first:+.1} / {second:+.1} ms");
        assert_eq!(o.sections.len(), 2);
    }

    #[test]
    fn music_that_does_not_match_the_objects_gets_the_usual_offset() {
        let rate = 44_100;
        let hits = objects(1000.0, 30_000.0);
        // hits at random times, nothing to do with the map
        let mut h = 7u64;
        let beats: Vec<f32> = (0..150).map(|_| {
            h ^= h << 13;
            h ^= h >> 7;
            h ^= h << 17;
            1000.0 + (h % 29_000) as f32
        }).collect();
        let onset = onset_curve(&song(&beats, 31_000.0, rate), rate);
        let o = from_onsets(&onset, &hits, &[0.0]).unwrap();
        assert_eq!(o.at(5000.0), TYPICAL, "{o:?}");
    }

    /// What the estimate says on real maps of the local osu!lazer library (development only).
    #[test]
    #[ignore]
    fn on_the_local_library() {
        let Some(dir) = game::realm::lazer_dir() else { return };
        for seed in 1..=16u64 {
            let Ok(p) = game::realm::random_map(&dir, seed * 7919, None) else { continue };
            let Ok(map) = Beatmap::parse_file(&p) else { continue };
            let t = std::time::Instant::now();
            let o = estimate(&map);
            eprintln!("{} [{}] ({}) {:?}: {:?}", map.title, map.version, map.audio, t.elapsed(), o.map(|o| o.describe()));
        }
    }
}
