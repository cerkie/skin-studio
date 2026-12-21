//! A sound that is played on its own, outside of a map: what the logo in the toolbar plays (the hitsound of the picked skin).
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rodio::Source;

/// A decoded recording, shared by every play (a clone is a reference to the same samples).
#[derive(Clone)]
pub struct Clip(rodio::buffer::SamplesBuffer);

/// Decodes a sound file (meant for a thread of its own: it takes a while).
pub fn decode_file(path: &Path) -> Option<Clip> {
    let file = std::fs::File::open(path).ok()?;
    let dec = rodio::Decoder::try_from(file).ok()?;
    let (channels, rate) = (dec.channels(), dec.sample_rate());
    Some(Clip(rodio::buffer::SamplesBuffer::new(channels, rate, dec.collect::<Vec<f32>>())))
}

/// Decoded interleaved f32 PCM audio for inspection, waveform display, silence trimming, normalization, and WAV export.
#[derive(Clone, Debug)]
pub struct SoundData {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl SoundData {
    /// Decode a WAV, OGG, or MP3 file into interleaved `f32` PCM.
    pub fn decode(path: &Path) -> Result<SoundData, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let dec = rodio::Decoder::try_from(file).map_err(|e| format!("{}: {e}", path.display()))?;
        let channels = dec.channels().get();
        let rate = dec.sample_rate().get();
        let samples: Vec<f32> = dec.collect();
        Ok(SoundData { rate, channels, samples })
    }

    pub fn frame_count(&self) -> usize {
        if self.channels == 0 { 0 } else { self.samples.len() / self.channels as usize }
    }

    pub fn duration_ms(&self) -> f32 {
        if self.rate == 0 { 0.0 } else { self.frame_count() as f32 * 1000.0 / self.rate as f32 }
    }

    /// Peak absolute amplitude across all channels (0..1+).
    pub fn peak(&self) -> f32 {
        self.samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()))
    }

    /// First frame index whose max channel amplitude exceeds `threshold` (default 0.005 = -46 dB).
    pub fn onset_frame(&self, threshold: f32) -> usize {
        let ch = self.channels.max(1) as usize;
        for (i, frame) in self.samples.chunks_exact(ch).enumerate() {
            if frame.iter().any(|s| s.abs() > threshold) {
                return i;
            }
        }
        self.frame_count()
    }

    /// Leading silence duration in milliseconds (below -46 dB).
    pub fn leading_silence_ms(&self) -> f32 {
        if self.rate == 0 || self.samples.is_empty() {
            return 0.0;
        }
        self.onset_frame(0.005) as f32 * 1000.0 / self.rate as f32
    }

    /// RMS level in dBFS across the whole sample.
    pub fn rms_db(&self) -> f32 {
        if self.samples.is_empty() {
            return -120.0;
        }
        let mean_sq = self.samples.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / self.samples.len() as f64;
        let rms = mean_sq.sqrt() as f32;
        if rms < 1e-6 { -120.0 } else { 20.0 * rms.log10() }
    }

    /// Trim leading silence below -46 dB cleanly at the exact onset frame (no forced fade-in).
    /// Idempotent: once trimmed, the first sample is at/above threshold so repeated clicks are no-ops.
    pub fn trim_leading_silence(&mut self) -> f32 {
        let ch = self.channels.max(1) as usize;
        let onset = self.onset_frame(0.005);
        let total = self.frame_count();
        if onset == 0 || onset >= total {
            return 0.0;
        }
        let ms = onset as f32 * 1000.0 / self.rate.max(1) as f32;
        self.samples.drain(..onset * ch);
        ms
    }

    /// Trim trailing silence below -54 dB (leaving a short 3 ms tail fade). Returns ms removed.
    pub fn trim_trailing_silence(&mut self) -> f32 {
        let ch = self.channels.max(1) as usize;
        let total = self.frame_count();
        if total == 0 {
            return 0.0;
        }
        let mut last = 0usize;
        for (i, frame) in self.samples.chunks_exact(ch).enumerate().rev() {
            if frame.iter().any(|s| s.abs() > 0.002) {
                last = i + 1;
                break;
            }
        }
        let pad = ((self.rate as f32 * 0.003).round() as usize).min(total.saturating_sub(last));
        let keep = (last + pad).min(total);
        let removed = total.saturating_sub(keep);
        if removed == 0 {
            return 0.0;
        }
        self.samples.truncate(keep * ch);
        self.fade_out(3.0);
        removed as f32 * 1000.0 / self.rate.max(1) as f32
    }

    /// Keep only frames in `[start_frame, end_frame)` cleanly (exact sample slice, no forced fades).
    pub fn crop_frames(&mut self, start_frame: usize, end_frame: usize) -> bool {
        let ch = self.channels.max(1) as usize;
        let total = self.frame_count();
        let a = start_frame.min(total);
        let b = end_frame.min(total);
        if b <= a || (a == 0 && b == total) {
            return false;
        }
        self.samples = self.samples[a * ch..b * ch].to_vec();
        true
    }

    /// Remove frames in `[start_frame, end_frame)` cleanly (exact sample edit, no forced fades).
    pub fn delete_frames(&mut self, start_frame: usize, end_frame: usize) -> bool {
        let ch = self.channels.max(1) as usize;
        let total = self.frame_count();
        let a = start_frame.min(total);
        let b = end_frame.min(total);
        if b <= a || (a == 0 && b == total) {
            return false;
        }
        self.samples.drain(a * ch..b * ch);
        true
    }

    /// Extract a sub-slice `[start_frame, end_frame)` for auditioning a selection.
    pub fn slice_samples(&self, start_frame: usize, end_frame: usize) -> Vec<f32> {
        let ch = self.channels.max(1) as usize;
        let total = self.frame_count();
        let a = start_frame.min(total);
        let b = end_frame.min(total);
        if b <= a {
            self.samples.clone()
        } else {
            self.samples[a * ch..b * ch].to_vec()
        }
    }

    /// Scale all samples so peak equals `target_peak` (e.g. 0.891 for -1 dBFS). Returns true if modified.
    pub fn normalize(&mut self, target_peak: f32) -> bool {
        let p = self.peak();
        if p < 1e-6 || (p - target_peak).abs() < 1e-4 {
            return false;
        }
        let g = target_peak / p;
        for s in &mut self.samples {
            *s = (*s * g).clamp(-1.0, 1.0);
        }
        true
    }

    /// Apply gain in dB (clamped cleanly to [-1, 1]).
    pub fn apply_gain_db(&mut self, db: f32) {
        if db.abs() < 0.01 {
            return;
        }
        let g = 10.0f32.powf(db / 20.0);
        for s in &mut self.samples {
            *s = (*s * g).clamp(-1.0, 1.0);
        }
    }

    /// Remove DC offset per channel.
    pub fn remove_dc_offset(&mut self) {
        let ch = self.channels.max(1) as usize;
        let frames = self.frame_count();
        if frames == 0 {
            return;
        }
        for c in 0..ch {
            let sum: f64 = (0..frames).map(|f| self.samples[f * ch + c] as f64).sum();
            let mean = (sum / frames as f64) as f32;
            for f in 0..frames {
                self.samples[f * ch + c] = (self.samples[f * ch + c] - mean).clamp(-1.0, 1.0);
            }
        }
    }

    /// Mix multi-channel (e.g. stereo) audio down to single-channel mono by averaging channels per frame.
    /// Returns `true` if converted, `false` if already mono.
    pub fn to_mono(&mut self) -> bool {
        let ch = self.channels as usize;
        if ch <= 1 {
            return false;
        }
        let frames = self.frame_count();
        let inv = 1.0 / ch as f32;
        let mut mono = Vec::with_capacity(frames);
        for f in 0..frames {
            let mut sum = 0.0f32;
            for c in 0..ch {
                sum += self.samples[f * ch + c];
            }
            mono.push((sum * inv).clamp(-1.0, 1.0));
        }
        self.samples = mono;
        self.channels = 1;
        true
    }
    /// Apply a smooth quadratic fade-in over the first `ms` milliseconds.
    pub fn fade_in(&mut self, ms: f32) {
        let ch = self.channels.max(1) as usize;
        let total = self.frame_count();
        let n = ((self.rate as f32 * ms / 1000.0).round() as usize).min(total);
        if n == 0 {
            return;
        }
        for i in 0..n {
            let k = i as f32 / n as f32;
            let g = k * k;
            for c in 0..ch {
                self.samples[i * ch + c] *= g;
            }
        }
    }

    /// Apply a smooth quadratic fade-out over the last `ms` milliseconds.
    pub fn fade_out(&mut self, ms: f32) {
        let ch = self.channels.max(1) as usize;
        let total = self.frame_count();
        let n = ((self.rate as f32 * ms / 1000.0).round() as usize).min(total);
        if n == 0 {
            return;
        }
        let start = total - n;
        for i in 0..n {
            let k = 1.0 - (i as f32 / n as f32);
            let g = k * k;
            for c in 0..ch {
                self.samples[(start + i) * ch + c] *= g;
            }
        }
    }

    /// Pitch/speed shift (`ratio > 1.0` = higher pitch & faster, `< 1.0` = lower pitch & slower) with cubic Catmull-Rom interpolation.
    pub fn resample_pitch(&mut self, ratio: f32) {
        let r = ratio.clamp(0.25, 4.0);
        if (r - 1.0).abs() < 1e-3 {
            return;
        }
        let src_frames = self.frame_count();
        if src_frames < 2 {
            return;
        }
        let dst_frames = ((src_frames as f32 / r).round() as usize).max(1);
        self.resample_to_frames(dst_frames);
    }

    fn resample_to_frames(&mut self, dst_frames: usize) {
        let ch = self.channels.max(1) as usize;
        let src_frames = self.frame_count();
        if src_frames < 2 || dst_frames == 0 || dst_frames == src_frames {
            return;
        }
        let r = src_frames as f32 / dst_frames as f32;
        let mut out = vec![0.0f32; dst_frames * ch];
        let at = |f: isize, c: usize| -> f32 {
            let fi = f.clamp(0, src_frames as isize - 1) as usize;
            self.samples[fi * ch + c]
        };
        for i in 0..dst_frames {
            let pos = i as f32 * r;
            let f0 = pos.floor() as isize;
            let t = pos - f0 as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            for c in 0..ch {
                let y0 = at(f0 - 1, c);
                let y1 = at(f0, c);
                let y2 = at(f0 + 1, c);
                let y3 = at(f0 + 2, c);
                let v = 0.5
                    * ((2.0 * y1)
                        + (-y0 + y2) * t
                        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
                        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3);
                out[i * ch + c] = v.clamp(-1.0, 1.0);
            }
        }
        self.samples = out;
    }

    /// Length-preserving pitch shift (`ratio > 1.0` = higher pitch, `< 1.0` = lower pitch, same duration).
    /// Uses WSOLA overlap-add time-stretching to preserve phase coherence, then cubic Catmull-Rom resampling back to original frame count.
    pub fn pitch_shift_keep_length(&mut self, ratio: f32) {
        let r = ratio.clamp(0.25, 4.0);
        if (r - 1.0).abs() < 1e-3 {
            return;
        }
        let ch = self.channels.max(1) as usize;
        let orig_frames = self.frame_count();
        if orig_frames < 64 {
            self.resample_pitch(r);
            return;
        }
        // Target length before resampling back to `orig_frames` is `orig_frames * r`.
        let stretched_frames = ((orig_frames as f32 * r).round() as usize).max(16);
        let win = ((self.rate as f32 * 0.024).round() as usize).clamp(64, (orig_frames / 2).max(64)) & !1;
        let ha = (win / 2).max(16); // synthesis hop (50% Hann overlap sums to 1.0 cleanly)
        let search = ((self.rate as f32 * 0.006).round() as usize).min(ha / 2);
        let hann: Vec<f32> = (0..win)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / win as f32).cos())
            .collect();
        let mut out = vec![0.0f32; (stretched_frames + win) * ch];
        let mut wsum = vec![0.0f32; stretched_frames + win];
        let mono_at = |f: usize| -> f32 {
            let f = f.min(orig_frames - 1);
            let mut s = 0.0f32;
            for c in 0..ch {
                s += self.samples[f * ch + c];
            }
            s / ch as f32
        };
        let mut out_pos = 0usize;
        let mut prev_src = 0usize;
        while out_pos < stretched_frames {
            let ideal_src = ((out_pos as f64 / r as f64).round() as usize).min(orig_frames.saturating_sub(win));
            let best_src = if out_pos == 0 || search == 0 {
                ideal_src
            } else {
                let natural = (prev_src + ha).min(orig_frames.saturating_sub(win));
                let lo = ideal_src.saturating_sub(search);
                let hi = (ideal_src + search).min(orig_frames.saturating_sub(win));
                let mut best = ideal_src;
                let mut best_score = f32::NEG_INFINITY;
                let cmp_len = ha.min(orig_frames.saturating_sub(natural)).min(128);
                let step = (cmp_len / 32).max(1);
                for cand in lo..=hi {
                    let mut dot = 0.0f32;
                    let mut e1 = 0.0f32;
                    let mut e2 = 0.0f32;
                    let mut k = 0;
                    while k < cmp_len {
                        let a = mono_at(natural + k);
                        let b = mono_at(cand + k);
                        dot += a * b;
                        e1 += a * a;
                        e2 += b * b;
                        k += step;
                    }
                    let score = dot / ((e1 * e2).sqrt() + 1e-6);
                    if score > best_score {
                        best_score = score;
                        best = cand;
                    }
                }
                best
            };
            prev_src = best_src;
            let copy_n = win.min(orig_frames.saturating_sub(best_src));
            for i in 0..copy_n {
                let w = hann[i];
                let di = out_pos + i;
                wsum[di] += w;
                for c in 0..ch {
                    out[di * ch + c] += self.samples[(best_src + i) * ch + c] * w;
                }
            }
            out_pos += ha;
        }
        let mut stretched = vec![0.0f32; stretched_frames * ch];
        for f in 0..stretched_frames {
            let inv = if wsum[f] > 1e-4 { 1.0 / wsum[f] } else { 1.0 };
            for c in 0..ch {
                stretched[f * ch + c] = (out[f * ch + c] * inv).clamp(-1.0, 1.0);
            }
        }
        self.samples = stretched;
        self.resample_to_frames(orig_frames);
    }

    /// Smooth exponential tail tightness (`amount` in 0..1): tightens ringing tails after onset without hard cuts.
    pub fn apply_decay(&mut self, amount: f32) {
        let a = amount.clamp(0.0, 1.0);
        if a < 0.01 {
            return;
        }
        let ch = self.channels.max(1) as usize;
        let frames = self.frame_count();
        let onset = self.onset_frame(0.005);
        let hold = ((self.rate as f32 * 0.006).round() as usize).max(1);
        let start = (onset + hold).min(frames);
        let sr = self.rate.max(8000) as f32;
        let rate_k = a * a * 42.0;
        for f in start..frames {
            let t_sec = (f - start) as f32 / sr;
            let g = (-t_sec * rate_k).exp();
            for c in 0..ch {
                self.samples[f * ch + c] *= g;
            }
        }
    }
    /// 2-band tone shaper: low-shelf around 250 Hz (`bass_db`) and high-shelf around 4 kHz (`treble_db`).
    pub fn apply_tone(&mut self, bass_db: f32, treble_db: f32) {
        if bass_db.abs() < 0.05 && treble_db.abs() < 0.05 {
            return;
        }
        let ch = self.channels.max(1) as usize;
        let frames = self.frame_count();
        let sr = self.rate.max(8000) as f32;
        let a_lo = 1.0 - (-2.0 * std::f32::consts::PI * 250.0 / sr).exp();
        let a_hi = 1.0 - (-2.0 * std::f32::consts::PI * 4000.0 / sr).exp();
        let g_lo = 10.0f32.powf(bass_db / 20.0) - 1.0;
        let g_hi = 10.0f32.powf(treble_db / 20.0) - 1.0;
        for c in 0..ch {
            let (mut lp_lo, mut lp_hi) = (0.0f32, 0.0f32);
            for f in 0..frames {
                let x = self.samples[f * ch + c];
                lp_lo += a_lo * (x - lp_lo);
                lp_hi += a_hi * (x - lp_hi);
                let hp = x - lp_hi;
                self.samples[f * ch + c] = (x + g_lo * lp_lo + g_hi * hp).clamp(-1.0, 1.0);
            }
        }
    }

    /// Transient shaper: boosts attack energy in the first ~12 ms after onset (`amount` in 0..1) for snappier hitsounds.
    pub fn apply_punch(&mut self, amount: f32) {
        let a = amount.clamp(0.0, 1.0);
        if a < 0.01 {
            return;
        }
        let ch = self.channels.max(1) as usize;
        let frames = self.frame_count();
        let onset = self.onset_frame(0.005);
        let attack = ((self.rate as f32 * 0.012).round() as usize).max(1);
        let boost = 1.0 + a * 0.9;
        for f in onset..frames {
            let rel = f - onset;
            let env = if rel < attack {
                let u = rel as f32 / attack as f32;
                1.0 + (boost - 1.0) * (1.0 - u) * (1.0 - u)
            } else {
                1.0 - a * 0.18
            };
            for c in 0..ch {
                let v = self.samples[f * ch + c] * env;
                self.samples[f * ch + c] = v.tanh();
            }
        }
    }

    /// Warm soft-clipping limiter (`drive_db` in 0..18 dB) so hitsounds sound loud and punchy without harsh clipping.
    pub fn apply_soft_clip(&mut self, drive_db: f32) {
        let d = drive_db.clamp(0.0, 18.0);
        if d < 0.1 {
            return;
        }
        let drive = 10.0f32.powf(d / 20.0);
        let norm = 1.0 / drive.tanh().max(1e-4);
        for s in &mut self.samples {
            *s = (*s * drive).tanh() * norm * 0.95;
        }
    }

    /// Reverse the audio waveform (keeping stereo channels intact).
    pub fn reverse(&mut self) {
        let ch = self.channels.max(1) as usize;
        let frames = self.frame_count();
        for f in 0..frames / 2 {
            let other = frames - 1 - f;
            for c in 0..ch {
                self.samples.swap(f * ch + c, other * ch + c);
            }
        }
    }

    /// Blend another sound (`other`) on top of `self` with `mix` (0..1) starting at frame 0 (resampling rate/channels to match `self`).
    pub fn mix_layer(&mut self, other: &SoundData, mix: f32) {
        let m = mix.clamp(0.0, 1.0);
        if m < 1e-3 || other.samples.is_empty() {
            return;
        }
        let ch = self.channels.max(1) as usize;
        let och = other.channels.max(1) as usize;
        let rate_ratio = other.rate.max(1) as f32 / self.rate.max(1) as f32;
        let other_dst_frames = ((other.frame_count() as f32 / rate_ratio).round() as usize).max(1);
        let total = self.frame_count().max(other_dst_frames);
        self.samples.resize(total * ch, 0.0);
        let o_frames = other.frame_count();
        for f in 0..other_dst_frames {
            let pos = f as f32 * rate_ratio;
            let i0 = (pos.floor() as usize).min(o_frames - 1);
            let i1 = (i0 + 1).min(o_frames - 1);
            let frac = pos - pos.floor();
            for c in 0..ch {
                let oc = c.min(och - 1);
                let ov = other.samples[i0 * och + oc] * (1.0 - frac) + other.samples[i1 * och + oc] * frac;
                self.samples[f * ch + c] = (self.samples[f * ch + c] * (1.0 - m * 0.35) + ov * m).clamp(-1.0, 1.0);
            }
        }
    }

    /// 3-band EQ: Low shelf (200 Hz), Mid band (200 Hz..4.5 kHz), High shelf (4.5 kHz), plus optional high-pass rumble cut (`hp_hz > 0`).
    pub fn apply_eq3(&mut self, low_db: f32, mid_db: f32, high_db: f32, hp_hz: f32) {
        let ch = self.channels.max(1) as usize;
        let frames = self.frame_count();
        let sr = self.rate.max(8000) as f32;
        if hp_hz > 5.0 {
            let rc = 1.0 / (2.0 * std::f32::consts::PI * hp_hz);
            let dt = 1.0 / sr;
            let a = rc / (rc + dt);
            for c in 0..ch {
                let (mut y_prev, mut x_prev) = (0.0f32, 0.0f32);
                for f in 0..frames {
                    let x = self.samples[f * ch + c];
                    let y = a * (y_prev + x - x_prev);
                    x_prev = x;
                    y_prev = y;
                    self.samples[f * ch + c] = y.clamp(-1.0, 1.0);
                }
            }
        }
        if low_db.abs() < 0.05 && mid_db.abs() < 0.05 && high_db.abs() < 0.05 {
            return;
        }
        let a_lo = 1.0 - (-2.0 * std::f32::consts::PI * 200.0 / sr).exp();
        let a_hi = 1.0 - (-2.0 * std::f32::consts::PI * 4500.0 / sr).exp();
        let g_lo = 10.0f32.powf(low_db / 20.0);
        let g_mid = 10.0f32.powf(mid_db / 20.0);
        let g_hi = 10.0f32.powf(high_db / 20.0);
        for c in 0..ch {
            let (mut lp_lo, mut lp_hi) = (0.0f32, 0.0f32);
            for f in 0..frames {
                let x = self.samples[f * ch + c];
                lp_lo += a_lo * (x - lp_lo);
                lp_hi += a_hi * (x - lp_hi);
                let low = lp_lo;
                let mid = lp_hi - lp_lo;
                let high = x - lp_hi;
                self.samples[f * ch + c] = (low * g_lo + mid * g_mid + high * g_hi).clamp(-1.0, 1.0);
            }
        }
    }

    /// Apply a multi-band RBJ biquad parametric EQ (High-Pass, Low Shelf, Bells, High Shelf, Low-Pass).
    pub fn apply_parametric_eq(&mut self, bands: &[EqBand]) {
        let ch = self.channels.max(1) as usize;
        let frames = self.frame_count();
        let sr = self.rate.max(8000) as f64;
        let filters: Vec<Biquad> = bands.iter().filter_map(|&b| Biquad::from_band(b, sr)).collect();
        if filters.is_empty() || frames == 0 {
            return;
        }
        for bq in filters {
            for c in 0..ch {
                let (mut z1, mut z2) = (0.0f64, 0.0f64);
                for f in 0..frames {
                    let x = self.samples[f * ch + c] as f64;
                    let y = bq.b0 * x + z1;
                    z1 = bq.b1 * x - bq.a1 * y + z2;
                    z2 = bq.b2 * x - bq.a2 * y;
                    self.samples[f * ch + c] = (y as f32).clamp(-1.0, 1.0);
                }
            }
        }
    }

    /// Blend `other` onto `self` with `mix` (0..1), millisecond offset `delay_ms` (-50..+50 ms), and `pitch_ratio`.
    pub fn mix_layer_ex(&mut self, other: &SoundData, mix: f32, delay_ms: f32, pitch_ratio: f32) {
        let m = mix.clamp(0.0, 1.0);
        if m < 1e-3 || other.samples.is_empty() {
            return;
        }
        let mut layer = other.clone();
        if (pitch_ratio - 1.0).abs() > 1e-3 {
            layer.resample_pitch(pitch_ratio);
        }
        let ch = self.channels.max(1) as usize;
        let och = layer.channels.max(1) as usize;
        let rate_ratio = layer.rate.max(1) as f32 / self.rate.max(1) as f32;
        let layer_frames = ((layer.frame_count() as f32 / rate_ratio).round() as usize).max(1);
        let offset_frames = (delay_ms * self.rate.max(1) as f32 / 1000.0).round() as isize;
        let lead_pad = if offset_frames < 0 { (-offset_frames) as usize } else { 0 };
        if lead_pad > 0 {
            let mut shifted = vec![0.0f32; lead_pad * ch];
            shifted.extend_from_slice(&self.samples);
            self.samples = shifted;
        }
        let layer_start = if offset_frames > 0 { offset_frames as usize } else { 0 };
        let total = self.frame_count().max(layer_start + layer_frames);
        self.samples.resize(total * ch, 0.0);
        let o_frames = layer.frame_count();
        for f in 0..layer_frames {
            let pos = f as f32 * rate_ratio;
            let i0 = (pos.floor() as usize).min(o_frames - 1);
            let i1 = (i0 + 1).min(o_frames - 1);
            let frac = pos - pos.floor();
            let dst = layer_start + f;
            for c in 0..ch {
                let oc = c.min(och - 1);
                let ov = layer.samples[i0 * och + oc] * (1.0 - frac) + layer.samples[i1 * och + oc] * frac;
                self.samples[dst * ch + c] = (self.samples[dst * ch + c] * (1.0 - m * 0.35) + ov * m).clamp(-1.0, 1.0);
            }
        }
    }

    pub fn save_wav(&self, path: &Path) -> Result<(), String> {
        let ch = self.channels.max(1);
        let data_bytes = (self.samples.len() * 2) as u32;
        let byte_rate = self.rate * ch as u32 * 2;
        let block_align = ch * 2;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36u32.saturating_add(data_bytes)).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&ch.to_le_bytes());
        out.extend_from_slice(&self.rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in &self.samples {
            let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
        let part = game::realm::partial_name(path);
        std::fs::write(&part, &out).map_err(|e| format!("{}: {e}", path.display()))?;
        std::fs::rename(&part, path).map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("{}: {e}", path.display())
        })
    }
}
/// Plays sound files. The audio device is opened the first time something is played, and a file is decoded only once.
#[derive(Default)]
pub struct Sfx {
    sink: Option<rodio::MixerDeviceSink>,
    tried: bool,
    /// The device being opened on another thread (`warm`): opening it took tens of ms.
    opening: Option<std::sync::mpsc::Receiver<Option<rodio::MixerDeviceSink>>>,
    cache: HashMap<PathBuf, Option<Clip>>,
}

impl Sfx {
    pub fn new() -> Sfx {
        Sfx::default()
    }

    /// Opens the audio device now, on another thread, instead of at the first sound (that is what made the first click on the logo late).
    pub fn warm(&mut self) {
        if self.sink.is_none() && !self.tried {
            self.tried = true;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(rodio::DeviceSinkBuilder::open_default_sink().ok());
            });
            self.opening = Some(rx);
        }
    }

    /// Gives a file that was decoded elsewhere, so that playing it does not have to.
    pub fn insert(&mut self, path: &Path, clip: Option<Clip>) {
        self.cache.insert(path.to_path_buf(), clip);
    }

    /// Play the sound in `path` at `volume` (0 to 1). False when there is no audio output or the file cannot be played.
    pub fn play_file(&mut self, path: &Path, volume: f32) -> bool {
        if self.sink.is_none() && !self.tried {
            self.tried = true;
            self.sink = rodio::DeviceSinkBuilder::open_default_sink().ok();
        }
        // (a sound asked for while the device is still opening waits for it)
        if let Some(rx) = self.opening.take() {
            self.sink = rx.recv().ok().flatten();
        }
        let Some(sink) = &self.sink else { return false };
        let clip = self.cache.entry(path.to_path_buf()).or_insert_with(|| decode_file(path)).clone();
        let Some(c) = clip else { return false };
        sink.mixer().add(c.0.amplify(volume.clamp(0.0, 1.0)));
        true
    }

    /// Play an in-memory interleaved `f32` PCM buffer at `volume` (0 to 1).
    pub fn play_pcm(&mut self, rate: u32, channels: u16, samples: Vec<f32>, volume: f32) -> bool {
        if self.sink.is_none() && !self.tried {
            self.tried = true;
            self.sink = rodio::DeviceSinkBuilder::open_default_sink().ok();
        }
        if let Some(rx) = self.opening.take() {
            self.sink = rx.recv().ok().flatten();
        }
        let Some(sink) = &self.sink else { return false };
        let Some(ch) = std::num::NonZero::new(channels) else { return false };
        let Some(sr) = std::num::NonZero::new(rate) else { return false };
        let buf = rodio::buffer::SamplesBuffer::new(ch, sr, samples);
        sink.mixer().add(buf.amplify(volume.clamp(0.0, 1.0)));
        true
    }
}
/// Filter type for a band in the interactive parametric EQ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqKind {
    HighPass,
    LowShelf,
    Bell,
    HighShelf,
    LowPass,
}

/// One band of the interactive parametric EQ (Elgato Wave Link-style).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqBand {
    pub enabled: bool,
    pub kind: EqKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
}

/// Standard 6-band default parametric EQ (High-Pass + Low Shelf + Low-Mid Bell + High-Mid Bell + High Shelf + Low-Pass).
pub fn default_eq_bands() -> [EqBand; 6] {
    [
        EqBand { enabled: false, kind: EqKind::HighPass, freq: 80.0, gain_db: 0.0, q: 0.707 },
        EqBand { enabled: true, kind: EqKind::LowShelf, freq: 140.0, gain_db: 0.0, q: 0.75 },
        EqBand { enabled: true, kind: EqKind::Bell, freq: 500.0, gain_db: 0.0, q: 1.2 },
        EqBand { enabled: true, kind: EqKind::Bell, freq: 2400.0, gain_db: 0.0, q: 1.2 },
        EqBand { enabled: true, kind: EqKind::HighShelf, freq: 6500.0, gain_db: 0.0, q: 0.75 },
        EqBand { enabled: false, kind: EqKind::LowPass, freq: 14000.0, gain_db: 0.0, q: 0.707 },
    ]
}

/// Exact RBJ Audio EQ Cookbook biquad coefficients (normalized so a0 = 1).
#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    fn from_band(b: EqBand, sr: f64) -> Option<Self> {
        if !b.enabled {
            return None;
        }
        let f0 = (b.freq as f64).clamp(15.0, sr * 0.48);
        let q = (b.q as f64).clamp(0.3, 12.0);
        let w0 = 2.0 * std::f64::consts::PI * f0 / sr;
        let cos_w = w0.cos();
        let sin_w = w0.sin();
        let alpha = sin_w / (2.0 * q);
        let (b0, b1, b2, a0, a1, a2) = match b.kind {
            EqKind::HighPass => (
                (1.0 + cos_w) * 0.5,
                -(1.0 + cos_w),
                (1.0 + cos_w) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
            EqKind::LowPass => (
                (1.0 - cos_w) * 0.5,
                1.0 - cos_w,
                (1.0 - cos_w) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
            EqKind::Bell => {
                if b.gain_db.abs() < 0.02 {
                    return None;
                }
                let a = 10.0f64.powf(b.gain_db as f64 / 40.0);
                (1.0 + alpha * a, -2.0 * cos_w, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos_w, 1.0 - alpha / a)
            }
            EqKind::LowShelf => {
                if b.gain_db.abs() < 0.02 {
                    return None;
                }
                let a = 10.0f64.powf(b.gain_db as f64 / 40.0);
                let two_sa = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w + two_sa),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w),
                    a * ((a + 1.0) - (a - 1.0) * cos_w - two_sa),
                    (a + 1.0) + (a - 1.0) * cos_w + two_sa,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w),
                    (a + 1.0) + (a - 1.0) * cos_w - two_sa,
                )
            }
            EqKind::HighShelf => {
                if b.gain_db.abs() < 0.02 {
                    return None;
                }
                let a = 10.0f64.powf(b.gain_db as f64 / 40.0);
                let two_sa = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w + two_sa),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w),
                    a * ((a + 1.0) + (a - 1.0) * cos_w - two_sa),
                    (a + 1.0) - (a - 1.0) * cos_w + two_sa,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w),
                    (a + 1.0) - (a - 1.0) * cos_w - two_sa,
                )
            }
        };
        Some(Biquad { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 })
    }

    /// Analytical magnitude response in dB at `freq_hz`.
    fn magnitude_db(&self, freq_hz: f64, sr: f64) -> f32 {
        let w = 2.0 * std::f64::consts::PI * freq_hz / sr;
        let (cw, sw) = (w.cos(), w.sin());
        let (c2w, s2w) = ((2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b0 + self.b1 * cw + self.b2 * c2w;
        let ni = -(self.b1 * sw + self.b2 * s2w);
        let dr = 1.0 + self.a1 * cw + self.a2 * c2w;
        let di = -(self.a1 * sw + self.a2 * s2w);
        let mag2 = (nr * nr + ni * ni) / (dr * dr + di * di).max(1e-24);
        (10.0 * mag2.max(1e-12).log10()) as f32
    }
}

/// Exact composite magnitude response (in dB) of all enabled parametric EQ bands at `freq_hz`.
pub fn eq_response_db(bands: &[EqBand], freq_hz: f32, sr: u32) -> f32 {
    let sr_f = sr.max(8000) as f64;
    let mut db = 0.0f32;
    for &b in bands {
        if let Some(bq) = Biquad::from_band(b, sr_f) {
            db += bq.magnitude_db(freq_hz as f64, sr_f);
        }
    }
    db
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_data_trims_silence_idempotently_normalizes_and_roundtrips_wav() {
        let rate = 44100u32;
        let mut samples = vec![0.0f32; (rate as usize * 20) / 1000];
        samples.extend(std::iter::repeat_n(0.25f32, (rate as usize * 10) / 1000));
        let mut sd = SoundData { rate, channels: 1, samples };
        assert!((sd.leading_silence_ms() - 20.0).abs() < 0.5);
        let cut1 = sd.trim_leading_silence();
        assert!((cut1 - 20.0).abs() < 0.5);
        // Exact onset cut with zero forced fade-in
        assert!((sd.samples[0] - 0.25).abs() < 1e-6);
        let len_after_first = sd.samples.len();
        // Second and third clicks must be complete no-ops
        assert_eq!(sd.trim_leading_silence(), 0.0);
        assert_eq!(sd.trim_leading_silence(), 0.0);
        assert_eq!(sd.samples.len(), len_after_first);
        assert_eq!(sd.leading_silence_ms(), 0.0);
        // Delete and crop at start must not apply any forced fade-in
        let mut del = sd.clone();
        assert!(del.delete_frames(0, 100));
        assert!((del.samples[0] - 0.25).abs() < 1e-6);
        let mut crp = sd.clone();
        assert!(crp.crop_frames(100, crp.frame_count()));
        assert!((crp.samples[0] - 0.25).abs() < 1e-6);
        assert!(sd.normalize(0.9));
        assert!((sd.peak() - 0.9).abs() < 0.01);
        let p = std::env::temp_dir().join(format!("ss-wav-rt-{}.wav", std::process::id()));
        sd.save_wav(&p).unwrap();
        let back = SoundData::decode(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(back.rate, rate);
        assert_eq!(back.channels, 1);
        assert!((back.peak() - 0.9).abs() < 0.02);
        let mut st = SoundData { rate, channels: 2, samples: vec![0.8, 0.2, -0.6, 0.2] };
        assert!(st.to_mono());
        assert_eq!(st.channels, 1);
        assert!((st.samples[0] - 0.5).abs() < 1e-5);
        assert!((st.samples[1] - (-0.2)).abs() < 1e-5);
        assert!(!st.to_mono());

        // Parametric EQ response, length-preserving pitch shift, and decay tightening
        let mut bands = default_eq_bands();
        bands[3].gain_db = 6.0;
        let boost = eq_response_db(&bands, 2400.0, 44100);
        assert!((boost - 6.0).abs() < 0.25, "expected ~6 dB at bell center, got {boost}");
        let mut tone = SoundData {
            rate: 44100,
            channels: 1,
            samples: (0..4410).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44100.0).sin() * 0.5).collect(),
        };
        tone.pitch_shift_keep_length(1.25);
        assert_eq!(tone.frame_count(), 4410);
        assert!(tone.peak() > 0.2);
        tone.apply_parametric_eq(&bands);
        assert_eq!(tone.frame_count(), 4410);
        tone.apply_decay(0.5);
        let head_rms: f32 = tone.samples[..400].iter().map(|s| s * s).sum();
        let tail_rms: f32 = tone.samples[4000..4400].iter().map(|s| s * s).sum();
        assert!(tail_rms < head_rms * 0.5, "expected decay to attenuate tail: head={head_rms}, tail={tail_rms}");
    }

    #[test]
    fn a_wav_file_decodes_to_its_samples() {
        let dir = std::env::temp_dir().join(format!("ss-sfx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rate = 22_050u32;
        let pcm: Vec<i16> = (0..rate as usize / 10).map(|i| ((i as f32 * 0.2).sin() * 12000.0) as i16).collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + pcm.len() as u32 * 2).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((pcm.len() as u32 * 2).to_le_bytes());
        for v in &pcm {
            wav.extend(v.to_le_bytes());
        }
        let file = dir.join("hit.wav");
        std::fs::write(&file, &wav).unwrap();
        let c = decode_file(&file).expect("decodes");
        assert_eq!((c.0.channels().get(), c.0.sample_rate().get(), c.0.clone().count()), (1, rate, pcm.len()));
        assert!(decode_file(&dir.join("missing.wav")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
