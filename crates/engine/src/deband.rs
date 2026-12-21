//! Debanding on all four channels including alpha (f3kdb / libplacebo style), ported from the Python tool.
//! Random reference offsets and the dither pattern are fixed per pixel position, so identical frames give identical
//! output and moving shapes never shimmer.
use rayon::prelude::*;

use crate::img::Img;

/// What the grain that fills the steps in is like ([`grain`]; its strength is the spread of the noise in 8-bit levels).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Grain {
    /// Nothing but the dither that rounding to 8 bits needs.
    None,
    /// Bell-shaped: mostly small, sometimes larger. (Edits saved with the old uniform grain load as this.)
    #[serde(alias = "Uniform")]
    Gaussian,
    /// Shot noise, as a sensor or film records light: photons are counted, so the noise is Poisson-distributed in linear light, its
    /// spread the square root of the count. Turned back into the stored (sRGB) values it is nearly even from the shadows up and
    /// falls to nothing at black. The strength is the spread at mid-gray, as for Gaussian grain.
    Poisson,
    /// Noise without the clumps of white noise: neighbouring pixels differ, so it has less of a visible texture (what vsdeband makes).
    Blue,
}

impl Grain {
    pub const ALL: [Grain; 4] = [Grain::None, Grain::Gaussian, Grain::Poisson, Grain::Blue];
    pub fn name(self) -> &'static str {
        match self {
            Grain::None => "None",
            Grain::Gaussian => "Gaussian",
            Grain::Poisson => "Poisson (film)",
            Grain::Blue => "Blue",
        }
    }
}

/// How the bands are taken out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    /// Rebuilds the smooth picture that was rounded into bands. Every band is a plateau of one 8-bit level; at its border with the
    /// level above the true value was half a level up, at the border with the level below half a level down. A smooth curve
    /// (monotone cubic, its slope at each border shared with the band on the other side, so there is no crease) goes from one border
    /// to the other. A plateau with a border on one side only is the top or bottom of a slope: a closed one (the middle of a glow)
    /// becomes a gentle dome, an open one (it runs off the picture, or the empty part around a glow) carries the slope on until it
    /// is half a level away. Nothing ever moves by more than half a step, and a step larger than the threshold is a wall.
    Curve,
    /// As `Curve`, then relaxed: an edge-aware blur, held after every pass inside the half-level box each pixel's stored value allows
    /// (the smoothest picture that rounds back to the same file). Takes out what is left: kinks where bands meet at an angle, the
    /// steps of a distance map. `iterations` sets how many passes (x 8).
    Relax,
    /// As `Curve` with straight lines from border to border (the first version: creases where the slope changes).
    Rebuild,
    /// vszip's mode 6: averages random references when three tests pass (their average, the largest difference to one of them, and
    /// how far the pixel is from the line between two opposite ones). For pictures that are no longer on whole levels (resized,
    /// blurred). Edits saved with the removed pair and gradient-aware methods load as this.
    #[serde(alias = "Pairs", alias = "Angle")]
    Smooth,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Relax, Mode::Curve, Mode::Rebuild, Mode::Smooth];
    pub fn name(self) -> &'static str {
        match self {
            Mode::Curve => "Rebuild, smooth curves",
            Mode::Relax => "Rebuild and relax",
            Mode::Rebuild => "Rebuild, straight lines",
            Mode::Smooth => "Average (vszip mode 6)",
        }
    }
    /// The methods that work on the stored 8-bit levels.
    pub fn rebuilds(self) -> bool {
        self != Mode::Smooth
    }
}

/// The settings of the averaging method (vszip's Deband beyond neo_f3kdb's), and which method.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Advanced {
    pub mode: Mode,
    /// `thr1`: how different a reference may be from the pixel (levels; 0 = the same as the threshold). `Smooth` only.
    pub thr1: f32,
    /// `thr2`: how far the pixel may be from the line between two opposite references (levels; 0 = the same as the threshold). This is the
    /// test that tells banding (a step on a slope) from a detail, and it works on steep slopes however far the references are.
    pub thr2: f32,
}

impl Default for Advanced {
    fn default() -> Advanced {
        Advanced { mode: Mode::Relax, thr1: 0.0, thr2: 0.0 }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub radius: f32,
    pub thr_rgb: f32,
    pub thr_a: f32,
    pub iterations: usize,
    /// Round the result to whole 8-bit levels, with the dither that needs (true), or give it as it is, in floating point, for the caller to
    /// round when the picture is saved (false: keeps the precision for the edits that follow).
    pub quantize: bool,
    /// vsdeband's `LimitFilter`: the change to a pixel is limited to this many 8-bit levels (0: no limit). Beyond `limit` the change is taken
    /// back softly, and from `limit * elast` on altogether (such a change is no banding, it is a detail).
    pub limit: f32,
    pub elast: f32,
    pub adv: Advanced,
}

/// `LimitFilter` of vszip for one value: `flt` limited against `src`.
fn limit_value(flt: f32, src: f32, thr: f32, elast: f32) -> f32 {
    let d = flt - src;
    let a = d.abs();
    let elast = elast.max(1.01);
    if a <= thr {
        flt
    } else if a >= thr * elast {
        src
    } else {
        src + d * (thr * elast - a) / (thr * (elast - 1.0))
    }
}

/// Precomputed 4096-entry (cos, sin) table and exact unit-normal quantile table (mean 0, variance 1).
const LUT_BITS: u32 = 12;
const LUT_SIZE: usize = 1 << LUT_BITS;
const LUT_SHIFT: u32 = 64 - LUT_BITS;

fn trig_lut() -> &'static [(f32, f32); LUT_SIZE] {
    static LUT: std::sync::OnceLock<Box<[(f32, f32); LUT_SIZE]>> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = vec![(0.0f32, 0.0f32); LUT_SIZE].into_boxed_slice();
        for (i, slot) in t.iter_mut().enumerate() {
            let a = (i as f32) * (std::f32::consts::TAU / LUT_SIZE as f32);
            *slot = (a.cos(), a.sin());
        }
        t.try_into().unwrap()
    })
}

/// Acklam's rational approximation to the inverse standard normal CDF (accurate to ~1e-7).
fn inv_norm_cdf(p: f64) -> f64 {
    const A: [f64; 6] = [
        -3.969683028665376e1,
        2.209460984245205e2,
        -2.759285104469687e2,
        1.383577518672690e2,
        -3.066479806614716e1,
        2.506628277459239e0,
    ];
    const B: [f64; 5] = [
        -5.447609879822406e1,
        1.615858368580409e2,
        -1.556989798598866e2,
        6.680131188771972e1,
        -1.328068155288572e1,
    ];
    const C: [f64; 6] = [
        -7.784894002430293e-3,
        -3.223964580411365e-1,
        -2.400758277161838e0,
        -2.549732539343734e0,
        4.374664141464968e0,
        2.938163982698783e0,
    ];
    const D: [f64; 4] = [7.784695709041462e-3, 3.224671290700398e-1, 2.445134137142996e0, 3.754408661907416e0];
    const PLOW: f64 = 0.02425;
    const PHIGH: f64 = 1.0 - PLOW;
    if p < PLOW {
        let q = (-2.0 * p.ln()).sqrt();
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if p <= PHIGH {
        let q = p - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - p).ln()).sqrt();
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    }
}

fn gauss_lut() -> &'static [f32; LUT_SIZE] {
    static LUT: std::sync::OnceLock<Box<[f32; LUT_SIZE]>> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        let mut raw = vec![0.0f64; LUT_SIZE];
        for (i, slot) in raw.iter_mut().enumerate() {
            *slot = inv_norm_cdf((i as f64 + 0.5) / LUT_SIZE as f64);
        }
        let mean = raw.iter().sum::<f64>() / LUT_SIZE as f64;
        let var = raw.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / LUT_SIZE as f64;
        let inv_sd = 1.0 / var.sqrt();
        let t: Box<[f32]> = raw.into_iter().map(|v| ((v - mean) * inv_sd) as f32).collect();
        t.try_into().unwrap()
    })
}

/// A white noise value for a pixel and channel with an average of 0 and a spread of 1, the same every time.
#[inline(always)]
fn white_with_lut(x: i64, y: i64, ch: u64, g_lut: &[f32; LUT_SIZE]) -> f32 {
    g_lut[(pixel_hash(x, y, ch) >> LUT_SHIFT) as usize]
}

#[inline(always)]
fn pixel_hash(x: i64, y: i64, ch: u64) -> u64 {
    hash(((y as u64) << 32) ^ (x as u64 & 0xffff_ffff) ^ (ch.wrapping_mul(0x9e3779b97f4a7c15)) ^ 0x5851f42d4c957f2d)
}

fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(l: f32) -> f32 {
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

/// Photons that white stands for when Poisson grain of `strength` levels is wanted: the shot noise of mid-gray (sRGB 0.5), turned
/// back into sRGB levels, then has a spread of `strength`. (Spread of a count N is sqrt(N); in linear light L = N / photons that is
/// sqrt(L / photons), times the slope of the sRGB curve there.)
fn photons_for(strength: f32) -> f32 {
    let lm = srgb_to_linear(0.5);
    let slope = (1.055 / 2.4) * lm.powf(1.0 / 2.4 - 1.0);
    lm * (255.0 * slope / strength.max(1e-3)).powi(2)
}

/// Shot noise on a stored (sRGB) level, in levels: the light is counted in photons, the count drawn from a Poisson distribution (an
/// exact draw for small counts, the normal approximation from 30 on, where the two agree), and the result turned back into sRGB.
fn poisson_noise(level: f32, strength: f32, x: i64, y: i64, ch: u64, g_lut: &[f32; LUT_SIZE]) -> f32 {
    let v = (level / 255.0).clamp(0.0, 1.0);
    let photons = photons_for(strength);
    let lambda = srgb_to_linear(v) * photons;
    if lambda <= 0.0 {
        return 0.0;
    }
    let h = pixel_hash(x, y, ch);
    let count = if lambda < 30.0 {
        // inverse of the cumulative distribution, walked from 0
        let u = unit(h);
        let mut p = (-lambda).exp();
        let (mut f, mut k) = (p, 0u32);
        while u > f && k < 200 {
            k += 1;
            p *= lambda / k as f32;
            f += p;
        }
        k as f32
    } else {
        (lambda + lambda.sqrt() * g_lut[(h >> LUT_SHIFT) as usize]).max(0.0)
    };
    (linear_to_srgb((count / photons).min(1.0)) - v) * 255.0
}

/// The grain at a pixel, in levels, for a strength (the spread, in levels; for Poisson the spread at mid-gray). `level` is how bright
/// the pixel is, 0 to 255, for the kind that depends on it.
#[inline(always)]
fn grain_at_with_lut(kind: Grain, x: usize, y: usize, ch: u64, level: f32, strength: f32, g_lut: &[f32; LUT_SIZE]) -> f32 {
    let (xi, yi) = (x as i64, y as i64);
    match kind {
        Grain::None => 0.0,
        Grain::Gaussian => strength * white_with_lut(xi, yi, ch, g_lut),
        Grain::Poisson => poisson_noise(level, strength, xi, yi, ch, g_lut),
        Grain::Blue => {
            // 8-neighbor high-pass blue-noise kernel: crisp high-frequency spectrum with minimal low-frequency clumping.
            const INV_NORM: f32 = 0.940_720_86; // 1 / sqrt(1.13)
            let g = |dx: i64, dy: i64| white_with_lut(xi + dx, yi + dy, ch, g_lut);
            let nbr = 0.15 * (g(-1, 0) + g(1, 0) + g(0, -1) + g(0, 1))
                + 0.10 * (g(-1, -1) + g(1, -1) + g(-1, 1) + g(1, 1));
            strength * (g(0, 0) - nbr) * INV_NORM
        }
    }
}

#[cfg(test)]
fn grain_at(kind: Grain, x: usize, y: usize, ch: u64, level: f32) -> f32 {
    grain_at_with_lut(kind, x, y, ch, level, 1.0, gauss_lut())
}

#[inline(always)]
fn hash(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

#[inline(always)]
fn unit(h: u64) -> f32 {
    (h >> 40) as f32 * (1.0 / (1u64 << 24) as f32)
}

/// Interleaved-gradient noise in [0, 1) without libm `truncf` calls (arguments are always >= 0).
#[inline(always)]
fn fast_fract_pos(v: f32) -> f32 {
    v - (v as u32) as f32
}

#[inline(always)]
fn ign(x: usize, y: usize, ox: f32, oy: f32) -> f32 {
    let t = fast_fract_pos(0.06711056 * (x as f32 + ox) + 0.00583715 * (y as f32 + oy));
    fast_fract_pos(52.9829189 * t)
}

/// Fast round-to-nearest integer using pure SSE2 conversion (avoids libm `rintf` calls).
#[inline(always)]
fn fast_round_isize(v: f32) -> isize {
    (v + 0.5f32.copysign(v)) as isize
}

#[inline(always)]
fn fast_floor_0_255(v: f32) -> f32 {
    if v <= 0.0 {
        0.0
    } else if v >= 255.0 {
        255.0
    } else {
        (v as u32) as f32
    }
}

/// One evaluation of vszip's mode 6 on four references (`p[0]`, `p[2]` opposite each other, `p[1]`, `p[3]` too): how far the pixel moves towards
/// their average. `cur` and the references hold `n` channels that share one weight. `inv_t` = reciprocals of (average, largest, line) limits.
#[inline(always)]
fn soft_delta<const N: usize>(cur: [f32; N], p: [[f32; N]; 4], inv_t: [f32; 3]) -> [f32; N] {
    let comp = |d: f32, inv: f32| (3.0 * (1.0 - d * inv)).clamp(0.0, 1.0);
    let mut avg = [0.0f32; N];
    let (mut avg_dif, mut max_dif, mut mid_v, mut mid_h) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for k in 0..N {
        avg[k] = (p[0][k] + p[1][k] + p[2][k] + p[3][k]) * 0.25 - cur[k];
        avg_dif = avg_dif.max(avg[k].abs());
        for q in &p {
            max_dif = max_dif.max((q[k] - cur[k]).abs());
        }
        mid_v = mid_v.max((p[0][k] + p[2][k] - 2.0 * cur[k]).abs());
        mid_h = mid_h.max((p[1][k] + p[3][k] - 2.0 * cur[k]).abs());
    }
    let product = comp(avg_dif, inv_t[0]) * comp(max_dif, inv_t[1]) * comp(mid_v, inv_t[2]) * comp(mid_h, inv_t[2]);
    if product <= 0.0 {
        return [0.0f32; N];
    }
    if product >= 1.0 {
        return avg;
    }
    let factor = product.powf(0.1);
    let mut out = [0.0f32; N];
    for k in 0..N {
        out[k] = avg[k] * factor;
    }
    out
}

// ---------------------------------------------------------------------------------------------- rebuilding the gradient
/// The nearest border of a plateau (a connected run of pixels on one level) with a level above it (or below it), seen from a pixel
/// of the plateau: where the border is (half way between the last pixel of the plateau and the first one across), how far, the
/// level across, and the pixel across (whose band is the next one along the slope).
#[derive(Clone, Copy)]
struct Seed {
    d: f32,
    sx: f32,
    sy: f32,
    lvl: i32,
    across: u32,
}

const NO_SEED: Seed = Seed { d: f32::INFINITY, sx: 0.0, sy: 0.0, lvl: 0, across: u32::MAX };

const NB8: [(i64, i64); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];

/// Whether the step from pixel `i` to its neighbor `j` (at `dx`, `dy`) is a wall (an edge, not a band border): more than `thr` levels,
/// and more than the slope it lies on explains. On a steep part of a glow the levels go up two or three per pixel, and treating each
/// such step as an edge left kinks that the dither showed as rings ("Largest band step" 1 to 3 on a cursor trail); a lone step in a
/// flat stretch stays an edge. The slope is that of the two steps before and the two after along the same line, the way this one goes.
#[allow(clippy::too_many_arguments)]
fn is_wall(lvl: &[u8], ok: &[bool], w: usize, h: usize, i: usize, j: usize, dx: i64, dy: i64, thr: i32) -> bool {
    let d = lvl[j] as i32 - lvl[i] as i32;
    if d.abs() <= thr {
        return false;
    }
    let (wi, hi) = (w as i64, h as i64);
    let at = |k: i64| -> Option<usize> {
        let (x, y) = ((i % w) as i64 + dx * k, (i / w) as i64 + dy * k);
        (x >= 0 && y >= 0 && x < wi && y < hi).then_some((y * wi + x) as usize).filter(|&q| ok[q])
    };
    let (mut sum, mut count) = (0i32, 0i32);
    for (a, b) in [(-1, 0), (-2, -1), (1, 2), (2, 3)] {
        if let (Some(a), Some(b)) = (at(a), at(b)) {
            sum += ((lvl[b] as i32 - lvl[a] as i32) * d.signum()).max(0);
            count += 1;
        }
    }
    count == 0 || d.abs() as f32 > thr as f32 + 2.0 * sum as f32 / count as f32
}

/// The nearest border up (`up`) or down for every pixel of a plateau, in true (Euclidean) distance: the borders are found, then handed
/// on through the plateau by raster sweeps that pass the border point itself along (as 8SSEDT does), so long and curved bands get the
/// right distance. A step that `is_wall` is no border.
fn border_seeds(lvl: &[u8], ok: &[bool], w: usize, h: usize, thr: i32, up: bool) -> Vec<Seed> {
    let n = w * h;
    let (wi, hi) = (w as i64, h as i64);
    let near = |i: usize, j: usize, dx: i64, dy: i64| {
        let d = lvl[j] as i32 - lvl[i] as i32;
        (if up { d > 0 } else { d < 0 }) && !is_wall(lvl, ok, w, h, i, j, dx, dy, thr)
    };
    // Store squared Euclidean distance in `Seed.d` throughout the raster sweeps, then take a single `sqrt` at the end.
    let mut s: Vec<Seed> = (0..n)
        .into_par_iter()
        .map(|i| {
            let mut best = NO_SEED;
            if !ok[i] {
                return best;
            }
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            for (dx, dy) in NB8 {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= wi || ny >= hi {
                    continue;
                }
                let j = (ny * wi + nx) as usize;
                let d2 = (dx * dx + dy * dy) as f32 * 0.25;
                if ok[j] && near(i, j, dx, dy) && d2 < best.d {
                    best = Seed { d: d2, sx: x as f32 + dx as f32 * 0.5, sy: y as f32 + dy as f32 * 0.5, lvl: lvl[j] as i32, across: j as u32 };
                }
            }
            best
        })
        .collect();
    let take = |s: &mut [Seed], i: usize, j: usize, x: i64, y: i64| {
        let c = s[j];
        if c.d.is_finite() {
            let dx = x as f32 - c.sx;
            let dy = y as f32 - c.sy;
            let d2 = dx * dx + dy * dy;
            if d2 < s[i].d - 1e-5 {
                s[i] = Seed { d: d2, ..c };
            }
        }
    };
    for _ in 0..2 {
        // down the picture: from the row above, then along the row both ways
        for y in 0..hi {
            for x in 0..wi {
                let i = (y * wi + x) as usize;
                if !ok[i] {
                    continue;
                }
                for (dx, dy) in [(-1i64, 0i64), (-1, -1), (0, -1), (1, -1)] {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx >= 0 && ny >= 0 && nx < wi {
                        let j = (ny * wi + nx) as usize;
                        if ok[j] && lvl[j] == lvl[i] {
                            take(&mut s, i, j, x, y);
                        }
                    }
                }
            }
            for x in (0..wi - 1).rev() {
                let (i, j) = ((y * wi + x) as usize, (y * wi + x + 1) as usize);
                if ok[i] && ok[j] && lvl[j] == lvl[i] {
                    take(&mut s, i, j, x, y);
                }
            }
        }
        // and back up
        for y in (0..hi).rev() {
            for x in (0..wi).rev() {
                let i = (y * wi + x) as usize;
                if !ok[i] {
                    continue;
                }
                for (dx, dy) in [(1i64, 0i64), (1, 1), (0, 1), (-1, 1)] {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx >= 0 && ny < hi && nx < wi {
                        let j = (ny * wi + nx) as usize;
                        if ok[j] && lvl[j] == lvl[i] {
                            take(&mut s, i, j, x, y);
                        }
                    }
                }
            }
            for x in 1..wi {
                let (i, j) = ((y * wi + x) as usize, (y * wi + x - 1) as usize);
                if ok[i] && ok[j] && lvl[j] == lvl[i] {
                    take(&mut s, i, j, x, y);
                }
            }
        }
    }
    s.par_iter_mut().for_each(|c| {
        if c.d.is_finite() {
            c.d = c.d.sqrt();
        }
    });
    s
}

/// Plateaus that have a border on one side only (the top or the bottom of a slope): for each, whether it is closed (every pixel
/// around it is a border: the middle of a glow) and how far its farthest pixel is from the border. Indexed by a label per pixel.
#[allow(clippy::too_many_arguments)]
fn one_sided_plateaus(lvl: &[u8], ok: &[bool], w: usize, h: usize, thr: i32, side: &[Seed], other: &[Seed], up: bool) -> (Vec<u32>, Vec<(bool, f32)>) {
    let n = w * h;
    let (wi, hi) = (w as i64, h as i64);
    let mut label = vec![u32::MAX; n];
    let mut info: Vec<(bool, f32)> = Vec::new();
    let mut stack = Vec::new();
    for start in 0..n {
        if !ok[start] || label[start] != u32::MAX || !side[start].d.is_finite() || other[start].d.is_finite() {
            continue;
        }
        let id = info.len() as u32;
        let (mut closed, mut far) = (true, 0.0f32);
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            far = far.max(side[i].d);
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            for (dx, dy) in NB8 {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= wi || ny >= hi {
                    closed = false;
                    continue;
                }
                let j = (ny * wi + nx) as usize;
                if !ok[j] {
                    closed = false;
                } else if lvl[j] == lvl[i] {
                    if label[j] == u32::MAX {
                        label[j] = id;
                        stack.push(j);
                    }
                } else {
                    let d = lvl[j] as i32 - lvl[i] as i32;
                    let border = (if up { d > 0 } else { d < 0 }) && !is_wall(lvl, ok, w, h, i, j, dx, dy, thr);
                    closed &= border;
                }
            }
        }
        info.push((closed, far));
    }
    (label, info)
}

/// One plane (0..255) rebuilt, by `mode` (see `Mode`), from the picture as it would be saved: a plane that earlier edits moved off
/// whole levels (a color change, a 16-bit file) is rounded to them first, so its bands are found where the saved file would have them
/// (before, such a picture was left as it was, and the method did nothing). `reach`: half the widest band that is rebuilt (wider ones
/// fade back to flat).
#[allow(clippy::too_many_arguments)]
fn rebuild_plane(v: &[f32], valid: &[bool], w: usize, h: usize, thr: f32, reach: f32, mode: Mode, passes: usize) -> Vec<f32> {
    let n = w * h;
    let lvl: Vec<u8> = v.iter().map(|x| x.round().clamp(0.0, 255.0) as u8).collect();
    let ok = valid;
    let thr = (thr.round() as i32).max(1);
    let (up, dn) = rayon::join(|| border_seeds(&lvl, ok, w, h, thr, true), || border_seeds(&lvl, ok, w, h, thr, false));
    // the slope of a band (levels per pixel) and its width, at each of its pixels, where it has both borders
    let secant = |j: usize| -> Option<f32> {
        let (u, d) = (up[j], dn[j]);
        (u.d.is_finite() && d.d.is_finite()).then(|| (u.lvl - d.lvl) as f32 * 0.5 / (u.d + d.d))
    };
    let width = |j: usize| up[j].d + dn[j].d;
    let pix = |s: Seed| (s.across != u32::MAX).then_some(s.across as usize);
    // The slope of the band of pixel `b` where it meets the next band up (`toward_up`) or down: the harmonic mean of the two bands'
    // slopes (Fritsch-Carlson: monotone, no overshoot), or, where the band across has no slope of its own (it is the top or the
    // bottom of the slope), the slope carried on from the band on the other side, as a parabola would (exact on a curve that bends
    // evenly). Both bands at a border get the same value from here, so the curve has no crease.
    let tangent = |b: usize, toward_up: bool| -> Option<f32> {
        let m = secant(b)?;
        let (near, far_side) = if toward_up { (up[b], dn[b]) } else { (dn[b], up[b]) };
        if let Some(ma) = pix(near).and_then(secant) {
            return Some(2.0 * m * ma / (m + ma));
        }
        Some(match pix(far_side).and_then(|c| secant(c).map(|mc| (mc, width(c)))) {
            Some((mc, wc)) => (m - (mc - m) * width(b) / (width(b) + wc)).clamp(0.25 * m, 1.75 * m),
            None => m,
        })
    };
    // How fast the slope dies away into a one-sided plateau next to band `b`: from b's slope and that of the band beyond it (0: it
    // does not get flatter that way, the slope is carried on straight).
    let flattening = |b: usize, toward_up: bool| -> f32 {
        let beyond = if toward_up { dn[b] } else { up[b] };
        match (secant(b), pix(beyond).and_then(|c| secant(c).map(|mc| (mc, width(c))))) {
            (Some(mb), Some((mc, wc))) => ((mc - mb) / ((width(b) + wc) * 0.5)).max(0.0),
            _ => 0.0,
        }
    };
    // a one-sided plateau: how far from its border value it gets at `dist`: the slope `s0` easing off by `k` per pixel, never more
    // than `room`, and in a closed plateau flat by its farthest pixel `far`
    let ease = |s0: f32, k: f32, room: f32, closed: bool, far: f32, dist: f32| -> f32 {
        let mut k = k.max(s0 * s0 / (2.0 * room.max(1e-3)));
        if closed && far > 0.0 {
            k = k.max(s0 / far);
        }
        let d = dist.min(s0 / k.max(1e-6));
        (s0 * d - k * d * d * 0.5).min(room)
    };
    let smooth = mode != Mode::Rebuild;
    // (every method eases the top and the bottom of a slope off; `Rebuild` once left them as they were, and on a glow, which is
    // mostly such a run-out, it then changed next to nothing)
    let ((up_label, up_info), (dn_label, dn_info)) =
        rayon::join(|| one_sided_plateaus(&lvl, ok, w, h, thr, &up, &dn, true), || one_sided_plateaus(&lvl, ok, w, h, thr, &dn, &up, false));
    // the values a pixel can have had before it was rounded: from half way to the level below to half way to the level above (half a
    // level for 8-bit rounding, more where the steps are larger), never below 0 or above 255
    let bounds = |i: usize| -> (f32, f32) {
        let l = lvl[i] as f32;
        let (u, d) = (up[i], dn[i]);
        let up_half = if u.d.is_finite() { (u.lvl as f32 - l) * 0.5 } else if d.d.is_finite() { (l - d.lvl as f32) * 0.5 } else { 0.5 };
        let dn_half = if d.d.is_finite() { (l - d.lvl as f32) * 0.5 } else { up_half };
        ((l - dn_half.max(0.5)).max(0.0), (l + up_half.max(0.5)).min(255.0))
    };
    let fade = |dist: f32| ((dist - 2.0 * reach) / (0.5 * reach)).clamp(0.0, 1.0);
    let mut out: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| {
            if !ok[i] {
                return v[i];
            }
            let l = lvl[i] as f32;
            let (floor, cap) = bounds(i);
            let (u, d) = (up[i], dn[i]);
            match (u.d.is_finite(), d.d.is_finite()) {
                (true, true) => {
                    let wd = u.d + d.d;
                    let (v0, v1) = (l + (d.lvl as f32 - l) * 0.5, l + (u.lvl as f32 - l) * 0.5);
                    let t = d.d / wd;
                    let val = if smooth {
                        // monotone cubic Hermite from border to border
                        let m = (v1 - v0) / wd;
                        let (t0, t1) = (tangent(i, false).unwrap_or(m), tangent(i, true).unwrap_or(m));
                        let (t2, t3) = (t * t, t * t * t);
                        (2.0 * t3 - 3.0 * t2 + 1.0) * v0 + (t3 - 2.0 * t2 + t) * wd * t0 + (-2.0 * t3 + 3.0 * t2) * v1 + (t3 - t2) * wd * t1
                    } else {
                        v0 + (v1 - v0) * t
                    };
                    val + (l - val) * fade(wd)
                }
                (false, true) => {
                    // the top of a slope: up from the border below
                    let Some(b) = pix(d) else { return l };
                    let Some(s0) = tangent(b, true) else { return l };
                    let v0 = l + (d.lvl as f32 - l) * 0.5;
                    let (closed, far) = dn_info[dn_label[i] as usize];
                    let val = v0 + ease(s0, flattening(b, true), cap - v0, closed, far, d.d);
                    val + (l - val) * fade(d.d)
                }
                (true, false) => {
                    // the bottom of a slope: down from the border above
                    let Some(b) = pix(u) else { return l };
                    let Some(s0) = tangent(b, false) else { return l };
                    let v1 = l + (u.lvl as f32 - l) * 0.5;
                    let (closed, far) = up_info[up_label[i] as usize];
                    let val = v1 - ease(s0, flattening(b, false), v1 - floor, closed, far, u.d);
                    val + (l - val) * fade(u.d)
                }
                _ => l,
            }
        })
        .collect();
    if mode == Mode::Relax {
        // the smoothest picture that still rounds to the stored levels: each pass takes a step against the bending energy (the
        // biharmonic: the Laplacian of the Laplacian, so straight slopes are left exactly as they are and curves nearly so), then
        // holds every pixel inside the half-level box of its level. Only pixels of the same slope count as neighbors; across a wall
        // the picture is taken to go on flat. What the passes need is worked out first and the rest let go (the borders found and the
        // plateaus took most of the memory, and a pass needs none of it).
        let (wi, hi) = (w as i64, h as i64);
        let links: Vec<u8> = (0..n)
            .into_par_iter()
            .map(|i| {
                let (x, y) = ((i % w) as i64, (i / w) as i64);
                let mut m = 0u8;
                for (k, (dx, dy)) in NB4.into_iter().enumerate() {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx >= 0 && ny >= 0 && nx < wi && ny < hi {
                        let j = (ny * wi + nx) as usize;
                        if ok[j] && !is_wall(&lvl, ok, w, h, i, j, dx, dy, thr) {
                            m |= 1 << k;
                        }
                    }
                }
                m
            })
            .collect();
        let lohi: Vec<[f32; 2]> = (0..n).into_par_iter().map(|i| bounds(i).into()).collect();
        drop((up, dn, up_label, up_info, dn_label, dn_info, lvl));
        relax(&mut out, ok, &links, &lohi, w, passes);
    }
    out
}

/// The four neighbors a relaxing pass looks at, in this order (the bits of `relax`'s links).
const NB4: [(i64, i64); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// `passes` steps of `Mode::Relax` on `out` (a plane `w` wide): `links` says which of the four neighbors (`NB4`, a bit each) is of the
/// same slope (one that is not counts as the pixel itself), `lohi` the values each pixel may take. On the graphics card when there is
/// one (`gpu::relax`), the same steps on the processor otherwise.
pub fn relax(out: &mut [f32], ok: &[bool], links: &[u8], lohi: &[[f32; 2]], w: usize, passes: usize) {
    if passes == 0 || crate::gpu::relax(out, ok, links, lohi, w, passes) {
        return;
    }
    let nb = |i: usize, m: u8, k: usize| -> usize {
        if m >> k & 1 == 0 {
            return i;
        }
        match k {
            0 => i - 1,
            1 => i + 1,
            2 => i - w,
            _ => i + w,
        }
    };
    let mut lap = vec![0.0f32; out.len()];
    for _ in 0..passes {
        let cur: &[f32] = out;
        lap.par_iter_mut().enumerate().for_each(|(i, d)| {
            let m = links[i];
            *d = if ok[i] { cur[nb(i, m, 0)] + cur[nb(i, m, 1)] + cur[nb(i, m, 2)] + cur[nb(i, m, 3)] - 4.0 * cur[i] } else { 0.0 };
        });
        out.par_iter_mut().enumerate().for_each(|(i, o)| {
            if !ok[i] {
                return;
            }
            let m = links[i];
            let bi = lap[nb(i, m, 0)] + lap[nb(i, m, 1)] + lap[nb(i, m, 2)] + lap[nb(i, m, 3)] - 4.0 * lap[i];
            // (the largest eigenvalue of the biharmonic on this grid is 64: a step under 2/64 keeps it stable)
            *o = (*o - bi * (0.9 / 32.0)).clamp(lohi[i][0], lohi[i][1]);
        });
    }
}

/// Pixels above which `rebuild` does two planes at a time instead of four (a million: 1280 x 800).
const BIG_PLANE: usize = 1 << 20;

/// The picture with its banded gradients rebuilt (a `Mode` that `rebuilds`), in the straight color and alpha that were stored as
/// 8-bit levels. `reach`: half the widest band that is rebuilt. A threshold of 0 leaves that part alone.
pub fn rebuild(src: &Img, reach: f32, thr_rgb: f32, thr_a: f32, mode: Mode, passes: usize) -> Img {
    let (w, h) = (src.w, src.h);
    let alpha: Vec<f32> = src.px.iter().map(|p| p[3] * 255.0).collect();
    let all = vec![true; w * h];
    // the color is only known where something is there (and is unsure where the alpha is very low)
    let seen: Vec<bool> = alpha.iter().map(|a| *a >= 2.5).collect();
    let straight = |k: usize| -> Vec<f32> { src.px.iter().map(|p| if p[3] > 1e-6 { (p[k] / p[3]).clamp(0.0, 1.0) * 255.0 } else { 0.0 }).collect() };
    let plane = |k: usize| -> Vec<f32> {
        if k == 3 {
            if thr_a > 0.0 { rebuild_plane(&alpha, &all, w, h, thr_a, reach, mode, passes) } else { alpha.clone() }
        } else {
            let s = straight(k);
            if thr_rgb > 0.0 { rebuild_plane(&s, &seen, w, h, thr_rgb, reach, mode, passes) } else { s }
        }
    };
    // the four planes at once (most of the work, the border sweeps, goes along each plane in order); a large picture two at a time,
    // as each plane needs some 60 bytes a pixel while it is rebuilt (a 2048 x 1152 picture: 486 MB at once, 4 by 4)
    let mut planes: Vec<Vec<f32>> = if w * h > BIG_PLANE {
        let ((r, g), (b, a)) = (rayon::join(|| plane(0), || plane(1)), rayon::join(|| plane(2), || plane(3)));
        vec![r, g, b, a]
    } else {
        (0..4).into_par_iter().map(plane).collect()
    };
    let (a2, rgb) = (planes.pop().unwrap(), planes);
    let px = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let a = (a2[i] / 255.0).clamp(0.0, 1.0);
            let c = |k: usize| (rgb[k][i] / 255.0).clamp(0.0, 1.0) * a;
            [c(0), c(1), c(2), a]
        })
        .collect();
    Img { w, h, px }
}

pub fn deband(src: &Img, p: &Params) -> Img {
    let (w, h) = (src.w, src.h);
    if w == 0 || h == 0 {
        return src.clone();
    }
    // Premultiplied color and alpha in Q8.8 fixed point (0..=65280, where 256 = 1.0 of an 8-bit level).
    // Half the size of [f32; 4] (8 bytes/pixel vs 16), doubling L2/L3 cache residency for scattered taps while
    // retaining 16-bit (1/256th level) precision.
    const SCALE_U16: f32 = 255.0 * 256.0;
    const INV_Q8: f32 = 1.0 / 256.0;
    // (the rebuilding mode does its work here; what follows (the limit, the grain) is the same for every mode)
    let rebuilt = (p.adv.mode.rebuilds() && (p.thr_rgb > 0.0 || p.thr_a > 0.0)).then(|| rebuild(src, p.radius.max(1.0), p.thr_rgb, p.thr_a, p.adv.mode, p.iterations.max(1) * 8));
    let mut c: Vec<[u16; 4]> = rebuilt.as_ref().unwrap_or(src)
        .px
        .par_iter()
        .map(|q| {
            [
                (q[0].clamp(0.0, 1.0) * SCALE_U16 + 0.5) as u16,
                (q[1].clamp(0.0, 1.0) * SCALE_U16 + 0.5) as u16,
                (q[2].clamp(0.0, 1.0) * SCALE_U16 + 0.5) as u16,
                (q[3].clamp(0.0, 1.0) * SCALE_U16 + 0.5) as u16,
            ]
        })
        .collect();
    let trig = trig_lut();
    let (wi, hi) = (w as isize, h as isize);
    let run_passes = (p.thr_rgb > 0.0 || p.thr_a > 0.0) && p.adv.mode == Mode::Smooth;
    if run_passes {
        let mut next: Vec<[u16; 4]> = vec![[0; 4]; w * h];
        let r_f = p.radius.round().max(1.0);
        // vszip's two extra limits (thr1: how far a reference may be, thr2: how far from the line between two opposite ones)
        let (t1_rgb, t2_rgb) = (if p.adv.thr1 > 0.0 { p.adv.thr1 } else { p.thr_rgb }, if p.adv.thr2 > 0.0 { p.adv.thr2 } else { p.thr_rgb });
        let (t1_a, t2_a) = (if p.adv.thr1 > 0.0 { p.adv.thr1 } else { p.thr_a }, if p.adv.thr2 > 0.0 { p.adv.thr2 } else { p.thr_a });
        let inv_rgb = [1.0 / p.thr_rgb.max(1e-5), 1.0 / t1_rgb.max(1e-5), 1.0 / t2_rgb.max(1e-5)];
        let inv_a = [1.0 / p.thr_a.max(1e-5), 1.0 / t1_a.max(1e-5), 1.0 / t2_a.max(1e-5)];
        for it in 0..p.iterations.max(1) {
            let it_seed = (it as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x517c_c1b7_2722_0a95;
            let src_c = &c;
            // vszip's mode 6 on two sets of four references (opposite ones are 0 and 1, 2 and 3), the results averaged
            next.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
                let yi = y as isize;
                let row_base = y * w;
                let to_f = |q: [u16; 4]| [q[0] as f32 * INV_Q8, q[1] as f32 * INV_Q8, q[2] as f32 * INV_Q8, q[3] as f32 * INV_Q8];
                for (x, dst) in out_row.iter_mut().enumerate() {
                    let i = row_base + x;
                    let xi = x as isize;
                    let cur = to_f(src_c[i]);
                    let hs = hash(((i as u64) << 8) ^ it_seed);
                    let dist = 1.0 + (unit(hs) * r_f).floor();
                    let (c1, s1) = trig[(hash(hs) >> LUT_SHIFT) as usize];
                    let (dx, dy) = (fast_round_isize(dist * c1), fast_round_isize(dist * s1));
                    let hs2 = hash(hs ^ 0xa5a5a5a5);
                    let dist2 = 1.0 + (unit(hs2) * r_f).floor();
                    let (c2, s2) = trig[(hash(hs2) >> LUT_SHIFT) as usize];
                    let (dx2, dy2) = (fast_round_isize(dist2 * c2), fast_round_isize(dist2 * s2));
                    let offs = [(dx, dy), (-dx, -dy), (-dy, dx), (dy, -dx), (dx2, dy2), (-dx2, -dy2), (-dy2, dx2), (dy2, -dx2)];
                    let refs: [[f32; 4]; 8] = std::array::from_fn(|k| to_f(src_c[(yi + offs[k].1).clamp(0, hi - 1) as usize * w + (xi + offs[k].0).clamp(0, wi - 1) as usize]));
                    let rgb = |q: &[f32; 4]| [q[0], q[1], q[2]];
                    let cur_rgb = rgb(&cur);
                    let set = |s: usize| -> ([f32; 3], [f32; 1]) {
                        let pr = [rgb(&refs[s]), rgb(&refs[s + 2]), rgb(&refs[s + 1]), rgb(&refs[s + 3])];
                        let pa = [[refs[s][3]], [refs[s + 2][3]], [refs[s + 1][3]], [refs[s + 3][3]]];
                        (soft_delta(cur_rgb, pr, inv_rgb), soft_delta([cur[3]], pa, inv_a))
                    };
                    let (d1, a1) = set(0);
                    let (d2, a2) = set(4);
                    *dst = [
                        ((cur[0] + (d1[0] + d2[0]) * 0.5).clamp(0.0, 255.0) * 256.0 + 0.5) as u16,
                        ((cur[1] + (d1[1] + d2[1]) * 0.5).clamp(0.0, 255.0) * 256.0 + 0.5) as u16,
                        ((cur[2] + (d1[2] + d2[2]) * 0.5).clamp(0.0, 255.0) * 256.0 + 0.5) as u16,
                        ((cur[3] + (a1[0] + a2[0]) * 0.5).clamp(0.0, 255.0) * 256.0 + 0.5) as u16,
                    ];
                }
            });
            std::mem::swap(&mut c, &mut next);
        }
    }

    let do_rgb = p.thr_rgb > 0.0 || p.thr_a <= 0.0;
    let do_a = p.thr_a > 0.0 || p.thr_rgb <= 0.0;
    let do_limit = p.limit > 0.0;
    // Fast path when no quantization is needed (the typical Op::Deband pipeline): avoids computing pixel coordinates or IGN.
    let px: Vec<[f32; 4]> = if !p.quantize && do_rgb && do_a {
        c.par_iter()
            .zip(src.px.par_iter())
            .map(|(cq, orig)| {
                let mut q = [cq[0] as f32 * INV_Q8, cq[1] as f32 * INV_Q8, cq[2] as f32 * INV_Q8, cq[3] as f32 * INV_Q8];
                if do_limit {
                    for k in 0..4 {
                        q[k] = limit_value(q[k], orig[k] * 255.0, p.limit, p.elast);
                    }
                }
                let a = q[3].clamp(0.0, 255.0) * (1.0 / 255.0);
                if q[3] > 0.5 {
                    let s = a / q[3];
                    [(q[0] * s).clamp(0.0, a), (q[1] * s).clamp(0.0, a), (q[2] * s).clamp(0.0, a), a]
                } else {
                    [0.0, 0.0, 0.0, a]
                }
            })
            .collect()
    } else {
        c.par_iter()
            .zip(src.px.par_iter())
            .enumerate()
            .map(|(i, (cq, orig))| {
                let (x, y) = (i % w, i / w);
                let mut q = [cq[0] as f32 * INV_Q8, cq[1] as f32 * INV_Q8, cq[2] as f32 * INV_Q8, cq[3] as f32 * INV_Q8];
                if do_limit {
                    for k in 0..4 {
                        q[k] = limit_value(q[k], orig[k] * 255.0, p.limit, p.elast);
                    }
                }
                let al = if do_a { q[3] } else { orig[3] * 255.0 };
                let out_a = if !do_a || !p.quantize {
                    al.clamp(0.0, 255.0)
                } else if al < 0.25 {
                    0.0
                } else if al > 254.75 {
                    255.0
                } else {
                    fast_floor_0_255(al + ign(x, y, 0.0, 0.0))
                };
                if !do_rgb {
                    // Alpha-only deband: preserve original straight RGB untouched.
                    let oa = orig[3];
                    let a = out_a * (1.0 / 255.0);
                    return if oa > 1e-4 {
                        let inv_oa = 1.0 / oa;
                        [(orig[0] * inv_oa).clamp(0.0, 1.0) * a, (orig[1] * inv_oa).clamp(0.0, 1.0) * a, (orig[2] * inv_oa).clamp(0.0, 1.0) * a, a]
                    } else {
                        [0.0, 0.0, 0.0, a]
                    };
                }
                let mut rgb = [0.0f32; 3];
                let inv_q3 = if q[3] > 0.5 { 255.0 / q[3] } else { 0.0 };
                for k in 0..3 {
                    let straight = q[k] * inv_q3;
                    rgb[k] = if p.quantize { fast_floor_0_255(straight + ign(x, y, 41.0 * k as f32 + 5.0, 13.0 * k as f32 + 3.0)) } else { straight.clamp(0.0, 255.0) };
                }
                let a = out_a * (1.0 / 255.0);
                let a_div = a * (1.0 / 255.0);
                [rgb[0] * a_div, rgb[1] * a_div, rgb[2] * a_div, a]
            })
            .collect()
    };
    Img { w, h, px }
}

/// A Gaussian of `sigma` over 2 `r` + 1 taps, adding up to 1.
fn gaussian_kernel(sigma: f32, r: usize) -> Vec<f32> {
    let k: Vec<f32> = (0..=2 * r).map(|i| (-(i as f32 - r as f32).powi(2) / (2.0 * sigma * sigma)).exp()).collect();
    let s: f32 = k.iter().sum();
    k.iter().map(|v| v / s).collect()
}

/// The white noise of channel `ch` (spread 1) for a `w` x `h` picture, blurred by the kernel `k` along both axes (2 r + 1 taps).
fn blurred_white(w: usize, h: usize, ch: u64, k: &[f32], g_lut: &[f32; LUT_SIZE]) -> Vec<f32> {
    let r = k.len() / 2;
    let ph = h + 2 * r;
    let rows: Vec<f32> = (0..ph)
        .into_par_iter()
        .flat_map_iter(|y| {
            let yy = y as i64 - r as i64;
            (0..w).map(move |x| k.iter().enumerate().map(|(j, kj)| kj * white_with_lut(x as i64 + j as i64 - r as i64, yy, ch, g_lut)).sum::<f32>())
        })
        .collect();
    let rows = &rows;
    (0..h).into_par_iter().flat_map_iter(|y| (0..w).map(move |x| k.iter().enumerate().map(|(j, kj)| kj * rows[(y + j) * w + x]).sum::<f32>())).collect()
}

/// Noise of spread 1 for channel `ch` of a `w` x `h` picture in grains about `size` pixels across (the grain `size` of vodesfunc's
/// adaptive_grain and vsdeband's Grainer): soft clumps as film grain has, rather than one speck per pixel; clumps that size cover a
/// band border better than single pixels, at a lower strength. Gaussian (and Poisson, which draws its counts from it) is white noise
/// blurred to that size; Blue keeps what makes it blue, no mottling larger than its grains: the noise blurred at the grain's size
/// less the same noise blurred at twice it.
fn soft_noise(w: usize, h: usize, ch: u64, size: f32, kind: Grain, g_lut: &[f32; LUT_SIZE]) -> Vec<f32> {
    let sigma = 0.4 * size;
    let dot = |p: &[f32], q: &[f32]| p.iter().zip(q).map(|(x, y)| x * y).sum::<f32>();
    if kind == Grain::Blue {
        let r = (6.0 * sigma).ceil() as usize;
        let (a, b) = (gaussian_kernel(sigma, r), gaussian_kernel(2.0 * sigma, r));
        // the spread of (a x a - b x b) applied to white noise
        let var = dot(&a, &a).powi(2) - 2.0 * dot(&a, &b).powi(2) + dot(&b, &b).powi(2);
        let s = 1.0 / var.sqrt();
        let (fa, fb) = rayon::join(|| blurred_white(w, h, ch, &a, g_lut), || blurred_white(w, h, ch, &b, g_lut));
        return fa.iter().zip(&fb).map(|(x, y)| (x - y) * s).collect();
    }
    let k = gaussian_kernel(sigma, (3.0 * sigma).ceil() as usize);
    // a kernel of unit energy on each axis keeps the spread at 1
    let e = dot(&k, &k).sqrt();
    let k: Vec<f32> = k.iter().map(|v| v / e).collect();
    blurred_white(w, h, ch, &k, g_lut)
}

/// Poisson grain on a stored level from a normal value `z` (the normal approximation of the count, for grain made in clumps).
fn poisson_from_normal(level: f32, strength: f32, z: f32) -> f32 {
    let v = (level / 255.0).clamp(0.0, 1.0);
    let photons = photons_for(strength);
    let lambda = srgb_to_linear(v) * photons;
    if lambda <= 0.0 {
        return 0.0;
    }
    let count = (lambda + lambda.sqrt() * z).max(0.0);
    (linear_to_srgb((count / photons).min(1.0)) - v) * 255.0
}

/// vsdeband's `Grainer`: grain of `kind` with the spread `strength` (8-bit levels) on the straight color (`color`) and the alpha
/// (`alpha`), in clumps of `size` pixels (1: per pixel; `soft_noise`). As there (`protect_edges`, on by default), a value is not
/// grained where the grain would push it past black or white: clipped grain would shift the brightness, and fully see-through or
/// solid parts stay so. And, as there (`luma_scaling`), only as much of it as vsmasktools' adaptive grain mask of the picture gives
/// ([`restore::luma_weights`]). Grain goes on the straight color (Poisson needs the brightness of the light itself), so how much of it
/// shows follows the alpha, as on a see-through film.
#[allow(clippy::too_many_arguments)]
pub fn grain(src: &Img, kind: Grain, strength: f32, size: f32, mono: bool, color: bool, alpha: bool, luma: &crate::restore::LumaScale) -> Img {
    if strength <= 0.0 || kind == Grain::None || !(color || alpha) {
        return src.clone();
    }
    let weights = crate::restore::luma_weights(src, luma);
    let g_lut = gauss_lut();
    let w = src.w.max(1);
    // the soft noise of each channel that gets grain (mono: red, green and blue share channel 0)
    let planes: [Option<Vec<f32>>; 4] = std::array::from_fn(|ch| {
        let used = if ch == 3 { alpha } else { color && (!mono || ch == 0) };
        (used && size > 1.0).then(|| soft_noise(src.w, src.h, ch as u64, size, kind, g_lut))
    });
    let noise = |ch: usize, x: usize, y: usize, i: usize, level: f32| match &planes[ch] {
        Some(p) if kind == Grain::Poisson => poisson_from_normal(level, strength, p[i]),
        Some(p) => strength * p[i],
        None => grain_at_with_lut(kind, x, y, ch as u64, level, strength, g_lut),
    };
    let px = src
        .px
        .par_iter()
        .zip(weights.par_iter())
        .enumerate()
        .map(|(i, (p, &wt))| {
            let (x, y) = (i % w, i / w);
            let add = |v: f32, n: f32| {
                let n = n * wt;
                if v - n.abs() < 0.0 || v + n.abs() > 255.0 { v } else { v + n }
            };
            let a = p[3].clamp(0.0, 1.0) * 255.0;
            let out_a = (if alpha { add(a, noise(3, x, y, i, a)) } else { a }) / 255.0;
            if p[3] <= 1e-6 {
                return [0.0, 0.0, 0.0, out_a];
            }
            let mono_n = (mono && kind != Grain::Poisson).then(|| noise(0, x, y, i, 0.0));
            let mut rgb = [0.0f32; 3];
            for k in 0..3 {
                let s = (p[k] / p[3]).clamp(0.0, 1.0) * 255.0;
                rgb[k] = if color { add(s, mono_n.unwrap_or_else(|| noise(if mono { 0 } else { k }, x, y, i, s))) } else { s };
            }
            [rgb[0] / 255.0 * out_a, rgb[1] / 255.0 * out_a, rgb[2] / 255.0 * out_a, out_a]
        })
        .collect();
    Img { w: src.w, h: src.h, px }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A smooth alpha ramp quantised to 8 bits has visible steps; debanding must reduce the step height without
    /// moving the average, leave empty/solid areas alone and be deterministic.
    #[test]
    fn smooths_alpha_ramp() {
        let (w, h) = (256, 16);
        let px = (0..w * h).map(|i| {
            let a = ((i % w) as f32 / 8.0).floor() * 8.0 / 255.0; // coarse 32-step staircase
            [a, a, a, a]
        });
        let src = Img { w, h, px: px.collect() };
        let p = Params { radius: 12.0, thr_rgb: 9.0, thr_a: 9.0, iterations: 3, quantize: true, limit: 0.0, elast: 3.0, adv: Advanced::default() };
        let out = deband(&src, &p);
        let again = deband(&src, &p);
        assert_eq!(out.px, again.px);
        let row = |im: &Img| (0..w).map(|x| im.px[8 * w + x][3] * 255.0).collect::<Vec<f32>>();
        let (a, b) = (row(&src), row(&out));
        let max_step = |v: &[f32]| v.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f32::max);
        assert!(max_step(&b) < max_step(&a), "steps {} -> {}", max_step(&a), max_step(&b));
        let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
        assert!((mean(&a) - mean(&b)).abs() < 2.0);
        assert!(b[0] <= 1.0, "an empty start stays empty: {}", b[0]);
    }

    #[test]
    fn keeps_hard_edges() {
        let (w, h) = (64, 8);
        let px = (0..w * h).map(|i| if i % w < 32 { [0.0; 4] } else { [1.0; 4] });
        let src = Img { w, h, px: px.collect() };
        let out = deband(&src, &Params { radius: 8.0, thr_rgb: 3.0, thr_a: 3.0, iterations: 2, quantize: true, limit: 0.0, elast: 3.0, adv: Advanced::default() });
        assert_eq!(out.px[31], [0.0; 4]);
        assert_eq!(out.px[32], [1.0; 4]);
    }

    fn stats(kind: Grain, level: f32) -> (f32, f32, f32) {
        let v: Vec<f32> = (0..200 * 200).map(|i| grain_at(kind, i % 200, i / 200, 0, level)).collect();
        let mean = v.iter().sum::<f32>() / v.len() as f32;
        let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / v.len() as f32).sqrt();
        // how much a pixel looks like its right-hand neighbour
        let corr = (0..200 * 200).filter(|i| i % 200 < 199).map(|i| (v[i] - mean) * (v[i + 1] - mean)).sum::<f32>() / (v.len() as f32 * sd * sd);
        (mean, sd, corr)
    }

    #[test]
    fn the_kinds_of_grain_have_the_spread_and_the_texture_they_are_named_for() {
        for kind in [Grain::Gaussian, Grain::Blue] {
            let (m, sd, _) = stats(kind, 200.0);
            assert!(m.abs() < 0.03 && (sd - 1.0).abs() < 0.05, "{kind:?}: mean {m} spread {sd}");
        }
        assert_eq!(stats(Grain::None, 200.0).1, 0.0);
        // white noise has no pattern from pixel to pixel; blue noise pushes neighbours apart
        assert!(stats(Grain::Gaussian, 200.0).2.abs() < 0.03);
        assert!(stats(Grain::Blue, 200.0).2 < -0.2, "blue: {}", stats(Grain::Blue, 200.0).2);
        // shot noise is Poisson in linear light: the spread there is sqrt(L / photons); seen in sRGB levels that is times the slope of
        // the sRGB curve. So it is the strength at mid-gray, a little more in the shadows (the curve is steeper there), a little less
        // in the highlights, and it falls away towards black, where there is no light to count.
        let photons = photons_for(1.0);
        let expect = |level: f32| {
            let v = level / 255.0;
            let l = srgb_to_linear(v);
            let slope = (linear_to_srgb(l * 1.001) - linear_to_srgb(l * 0.999)) / (l * 0.002);
            (l / photons).sqrt() * slope * 255.0
        };
        for level in [64.0, 127.5, 191.0] {
            let (m, sd, corr) = stats(Grain::Poisson, level);
            let want = expect(level);
            assert!((sd - want).abs() < want * 0.05 && m.abs() < 0.03 && corr.abs() < 0.03, "Poisson at {level}: spread {sd}, expected {want}, mean {m}");
        }
        assert!((stats(Grain::Poisson, 127.5).1 - 1.0).abs() < 0.05);
        assert!(stats(Grain::Poisson, 64.0).1 > stats(Grain::Poisson, 191.0).1);
        let (dark, black) = (stats(Grain::Poisson, 2.0).1, stats(Grain::Poisson, 0.0).1);
        assert!(dark < stats(Grain::Poisson, 64.0).1 * 0.8 && dark > 0.0 && black == 0.0, "dark {dark}, black {black}");
    }

    #[test]
    fn grey_grain_moves_red_green_and_blue_together_and_coloured_grain_does_not() {
        let (w, h) = (64, 64);
        let src = Img { w, h, px: vec![[0.2, 0.2, 0.2, 1.0]; w * h] };
        let go = |mono| grain(&src, Grain::Gaussian, 3.0, 1.0, mono, true, false, &crate::restore::LumaScale::off());
        let spread = |im: &Img| im.px.iter().map(|p| ((p[0] - p[1]).abs() + (p[1] - p[2]).abs()) * 255.0).sum::<f32>() / im.px.len() as f32;
        let (grey, colour) = (spread(&go(true)), spread(&go(false)));
        assert!(grey < 1e-3 && colour > 1.0, "grey {grey} colour {colour}");
        assert_eq!(go(true).px, go(true).px);
    }

    #[test]
    fn grain_is_kept_off_what_it_would_clip_and_follows_the_adaptive_grain_mask() {
        // black, white, see-through and solid stay exactly so (vsdeband's protect_edges)
        let (w, h) = (64, 64);
        let ends = Img { w, h, px: (0..w * h).map(|i| match i % 3 { 0 => [0.0, 0.0, 0.0, 1.0], 1 => [1.0; 4], _ => [0.0; 4] }).collect() };
        assert_eq!(grain(&ends, Grain::Gaussian, 3.0, 1.0, false, true, true, &crate::restore::LumaScale::off()).px, ends.px);
        // with luma scaling, the dark half gets the grain and the light half hardly any
        let half = Img { w, h, px: (0..w * h).map(|i| if i % w < w / 2 { [0.08, 0.08, 0.08, 1.0] } else { [0.75, 0.75, 0.75, 1.0] }).collect() };
        let out = grain(&half, Grain::Gaussian, 2.0, 1.0, true, true, false, &crate::restore::LumaScale { scaling: 20.0 });
        let moved = |left: bool| out.px.iter().zip(&half.px).enumerate().filter(|(i, _)| (i % w < w / 2) == left).map(|(_, (a, b))| (a[0] - b[0]).abs() * 255.0).sum::<f32>() / (w * h / 2) as f32;
        let (dark, light) = (moved(true), moved(false));
        assert!(dark > 1.0 && light < dark * 0.01, "dark {dark} light {light}");
    }

    #[test]
    fn sized_grain_keeps_its_strength_and_comes_in_soft_clumps() {
        // a mid grey: what the grain does, with no protection or alpha in the way
        let (w, h) = (256, 256);
        let src = Img { w, h, px: vec![[0.5, 0.5, 0.5, 1.0]; w * h] };
        let stats = |kind: Grain, size: f32| {
            let out = grain(&src, kind, 1.5, size, true, true, false, &crate::restore::LumaScale::off());
            let n: Vec<f32> = out.px.iter().map(|p| (p[0] - 0.5) * 255.0).collect();
            let sd = (n.iter().map(|v| v * v).sum::<f32>() / n.len() as f32).sqrt();
            // how alike pixels `d` apart are (1: the same, 0: unrelated, below 0: they tend to differ)
            let lag = |d: usize| (0..h).flat_map(|y| (0..w - d).map(move |x| (y, x))).map(|(y, x)| n[y * w + x] * n[y * w + x + d]).sum::<f32>() / (h * (w - d)) as f32 / (sd * sd);
            (sd, lag(1), lag(6))
        };
        for kind in [Grain::Gaussian, Grain::Poisson, Grain::Blue] {
            let ((sd1, c1, _), (sd4, c4, far4)) = (stats(kind, 1.0), stats(kind, 4.0));
            assert!((sd1 - 1.5).abs() < 0.2 && (sd4 - 1.5).abs() < 0.2, "{kind:?} spread {sd1} / {sd4}");
            assert!(c1 < 0.1 && c4 > 0.5, "{kind:?} neighbors alike {c1} / {c4}");
            // blue keeps no mottling larger than its grains: pixels a couple of grains apart tend to differ rather than match
            if kind == Grain::Blue {
                assert!(far4 < 0.0, "blue at 6 px {far4}");
            }
        }
    }

    #[test]
    fn the_limit_takes_back_changes_that_are_no_banding() {
        // inside the limit the filter result stands, between limit and limit * elast it fades out, beyond that the source stays
        assert_eq!(limit_value(101.0, 100.0, 2.0, 3.0), 101.0);
        assert_eq!(limit_value(110.0, 100.0, 2.0, 3.0), 100.0);
        let mid = limit_value(103.0, 100.0, 2.0, 3.0);
        assert!(mid > 100.0 && mid < 103.0, "{mid}");
        // so a limited debanding does not move a pixel by (much) more than the limit
        let (w, h) = (256, 8);
        let src = Img { w, h, px: (0..w * h).map(|i| { let v = ((i % w) / 8) as f32 * 4.0 / 255.0; [v, v, v, 1.0] }).collect() };
        let go = |limit| deband(&src, &Params { radius: 24.0, thr_rgb: 20.0, thr_a: 20.0, iterations: 3, quantize: false, limit, elast: 3.0, adv: Advanced { mode: Mode::Smooth, ..Advanced::default() } });
        let far = |im: &Img| im.px.iter().zip(&src.px).map(|(a, b)| (a[0] - b[0]).abs() * 255.0).fold(0.0f32, f32::max);
        assert!(far(&go(0.0)) > 1.5, "unlimited it moves things: {}", far(&go(0.0)));
        // (the soft edge of the limit lets a change reach 9/8 of it at most, with an elasticity of 3)
        assert!(far(&go(1.0)) <= 1.125 + 1e-3, "limited: {}", far(&go(1.0)));
    }

    fn steep_ramp() -> Img {
        // a slope of 1 level every 4 pixels, stored in 8 bits: banding on a steep gradient
        let (w, h) = (640, 8);
        Img { w, h, px: (0..w * h).map(|i| { let v = (20.0 + ((i % w) / 4) as f32) / 255.0; [v, v, v, 1.0] }).collect() }
    }

    fn step_left(im: &Img) -> f32 {
        // the average size of the jumps between neighbouring pixels in the middle, in levels, less the true slope (0.25 a pixel)
        let w = im.w;
        (100..540).map(|x| (im.px[4 * w + x][0] - im.px[4 * w + x - 1][0]).abs() * 255.0).map(|d| (d - 0.25).abs()).sum::<f32>() / 440.0
    }

    #[test]
    fn every_method_takes_the_steps_out_of_a_steep_slope() {
        let src = steep_ramp();
        let base = Params { radius: 40.0, thr_rgb: 3.0, thr_a: 3.0, iterations: 3, quantize: false, limit: 0.0, elast: 3.0, adv: Advanced { thr1: 40.0, thr2: 3.0, ..Advanced::default() } };
        for mode in Mode::ALL {
            let p = Params { adv: Advanced { mode, ..base.adv }, ..base };
            let out = deband(&src, &p);
            let (a, b) = (step_left(&src), step_left(&out));
            assert!(b < a * 0.6, "{mode:?}: {a} -> {b}");
            assert_eq!(out.px, deband(&src, &p).px, "{mode:?} is deterministic");
        }
    }

    #[test]
    fn every_method_keeps_a_hard_edge() {
        let (w, h) = (64, 8);
        let edge = Img { w, h, px: (0..w * h).map(|i| if i % w < 32 { [0.0; 4] } else { [1.0; 4] }).collect() };
        for mode in Mode::ALL {
            let out = deband(&edge, &Params { radius: 8.0, thr_rgb: 3.0, thr_a: 3.0, iterations: 2, quantize: true, limit: 0.0, elast: 3.0, adv: Advanced { mode, ..Advanced::default() } });
            assert_eq!(out.px[31], [0.0; 4], "{mode:?}");
            assert_eq!(out.px[32], [1.0; 4], "{mode:?}");
        }
    }

    /// A smooth picture and the same rounded to 8 bits (straight color and alpha, as a PNG stores it): a slow straight gradient next
    /// to a hard edge (rows 0-79), a slow curved one (rows 80-159), and a soft round glow that fades out (below).
    fn banded_pair() -> (Img, Img) {
        let (w, h) = (480usize, 480usize);
        let truth: Vec<[f32; 4]> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                if y < 80.0 {
                    // 20 levels over 400 px, then a step of 60 levels
                    let v = if x < 400.0 { 40.0 + 20.0 * x / 400.0 } else { 120.0 };
                    [v, v * 0.8, v * 0.5, 255.0]
                } else if y < 160.0 {
                    let u = x / 480.0;
                    let v = 60.0 + 30.0 * u * u;
                    [v, v * 0.8, v * 0.5, 255.0]
                } else {
                    let r2 = (x - 240.0).powi(2) + (y - 320.0).powi(2);
                    let a = 100.0 * (-r2 / (2.0 * 70.0f32.powi(2))).exp();
                    [255.0, 150.0, 60.0, a]
                }
            })
            .collect();
        let to_img = |round: bool| Img {
            w,
            h,
            px: truth
                .iter()
                .map(|t| {
                    let q = |v: f32| (if round { v.round() } else { v }) / 255.0;
                    let a = q(t[3]);
                    [q(t[0]) * a, q(t[1]) * a, q(t[2]) * a, a]
                })
                .collect(),
        };
        (to_img(false), to_img(true))
    }

    /// How much banding is left, in levels, for a part of the picture: the difference to the smooth picture averaged over 7 x 7 pixels
    /// (the rounding error of a steep slope changes from pixel to pixel and averages out; a band is the same over its whole width and
    /// stays), as a root mean square (`.0`), and how much that difference changes from pixel to pixel, times 10 (`.1`: a step or a
    /// crease where the slope bends shows here even when it is small). Only where the truth is from 1 to 254 levels: below half a
    /// level it is stored as nothing, and nothing can tell how it fades out from there.
    fn error(out: &Img, truth: &Img, rows: std::ops::Range<usize>, cols: std::ops::Range<usize>, f: &dyn Fn(&[f32; 4]) -> f32) -> (f32, f32) {
        let w = out.w;
        let d = |x: usize, y: usize| f(&out.px[y * w + x]) - f(&truth.px[y * w + x]);
        let m = |x: usize, y: usize| (y - 3..=y + 3).flat_map(|yy| (x - 3..=x + 3).map(move |xx| (xx, yy))).map(|(xx, yy)| d(xx, yy)).sum::<f32>() / 49.0;
        let (mut s, mut g, mut n) = (0.0, 0.0, 0.0);
        for y in rows {
            for x in cols.clone() {
                let t = f(&truth.px[y * w + x]) * 255.0;
                if !(1.0..=254.0).contains(&t) {
                    continue;
                }
                let here = m(x, y);
                s += here * here;
                g += (m(x + 1, y) - here).powi(2) + (m(x, y + 1) - here).powi(2);
                n += 1.0;
            }
        }
        ((s / n).sqrt() * 255.0, (g / n).sqrt() * 2550.0)
    }

    fn errors(out: &Img, truth: &Img) -> [(f32, f32); 3] {
        let red = |p: &[f32; 4]| if p[3] > 0.0 { p[0] / p[3] } else { 0.0 };
        [error(out, truth, 8..72, 30..380, &red), error(out, truth, 88..152, 10..460, &red), error(out, truth, 170..470, 10..470, &|p| p[3])]
    }

    #[test]
    fn rebuilding_the_gradient_takes_the_bands_out_and_leaves_the_edge() {
        let (truth, banded) = banded_pair();
        let base = Params { radius: 64.0, thr_rgb: 3.0, thr_a: 3.0, iterations: 4, quantize: false, limit: 0.0, elast: 3.0, adv: Advanced::default() };
        let run = |mode: Mode| deband(&banded, &Params { adv: Advanced { mode, thr1: if mode == Mode::Smooth { 40.0 } else { 0.0 }, thr2: 3.0 }, ..base });
        let e0 = errors(&banded, &truth);
        eprintln!("banded : {e0:.3?}");
        let all: Vec<(Mode, [(f32, f32); 3])> = Mode::ALL.iter().map(|&m| (m, errors(&run(m), &truth))).collect();
        for (m, e) in &all {
            eprintln!("{m:?}: {e:.3?}");
        }
        let get = |m: Mode| all.iter().find(|(k, _)| *k == m).unwrap().1;
        let (curve, relax, straight, avg) = (get(Mode::Curve), get(Mode::Relax), get(Mode::Rebuild), get(Mode::Smooth));
        for k in 0..3 {
            // every rebuilding method has less banding than the input; the smooth ones also less than averaging
            for e in [curve, relax, straight] {
                assert!(e[k].0 < e0[k].0 && e[k].1 < e0[k].1, "part {k}: {e:?} vs banded {e0:?}");
            }
            for e in [curve, relax] {
                assert!(e[k].0 < avg[k].0 && e[k].1 < avg[k].1, "part {k}: {e:?} vs average {avg:?}");
            }
            // relaxing leaves the fewest creases
            assert!(relax[k].1 <= curve[k].1.min(straight[k].1) * 1.05, "part {k}: straight {straight:?}, curve {curve:?}, relax {relax:?}");
        }
        // on a curve, smooth curves stay closer to it than straight lines do
        assert!(curve[1].0 < straight[1].0, "curve {curve:?}, straight {straight:?}");
        // the 60-level step stays where it is, as hard as it was
        let w = banded.w;
        for m in [Mode::Curve, Mode::Relax, Mode::Rebuild] {
            let out = run(m);
            assert!((0..4).all(|k| (out.px[40 * w + 400][k] - banded.px[40 * w + 400][k]).abs() < 1e-4), "{m:?} {:?}", out.px[40 * w + 400]);
            assert!((out.px[40 * w + 399][0] - banded.px[40 * w + 399][0]).abs() * 255.0 <= 0.5 + 1e-3, "{m:?}");
        }
    }
}
