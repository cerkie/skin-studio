//! Editing a picture: resize without ringing, flips and turns, crop and trim, colour, blur and sharpen, debanding.
//!
//! Pictures are the engine's [`Img`]: floating point, premultiplied. Every operation works on those and gives a new one, so an edit is a
//! list of [`Op`]s applied in order to the picture that was loaded ([`apply_all`]) and nothing is lost along the way until it is saved.
use std::path::Path;

use rayon::prelude::*;

use crate::deband;
use crate::restore;
use crate::img::{self, Img};

const PAR_THRESHOLD: usize = 8192;

/// How a picture is resampled when it is resized. Making a picture smaller always averages the area each new pixel covers (nothing
/// can ring or leave a halo that way); the choice matters when it is made larger.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Resample {
    /// Bilinear: smooth, never overshoots.
    Smooth,
    /// Catmull-Rom, kept inside the range of the four pixels around each new one: sharper than smooth, and still without ringing.
    Crisp,
    /// The nearest pixel: for pixel art.
    Pixels,
}

impl Resample {
    pub const ALL: [Resample; 3] = [Resample::Smooth, Resample::Crisp, Resample::Pixels];
    pub fn name(self) -> &'static str {
        match self {
            Resample::Smooth => "Smooth",
            Resample::Crisp => "Crisp",
            Resample::Pixels => "Pixels",
        }
    }
}

fn default_deband_target() -> restore::Target {
    restore::Target::Both
}

fn default_grain_size() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Op {
    Resize { w: usize, h: usize, mode: Resample },
    Flip { horizontal: bool },
    /// Turn clockwise by this many quarter turns.
    Rotate { quarter_turns: u8 },
    Crop { x: usize, y: usize, w: usize, h: usize },
    /// Cut away the empty border: every pixel with an alpha of at most `threshold` (0 to 1) counts as empty. `keep_center`: evenly
    /// from opposite sides, so a centered element stays centered (older edits load without it).
    Trim { threshold: f32, #[serde(default)] keep_center: bool },
    /// Brightness and contrast (-1 to 1), saturation (-1 grey to 1 doubled) and hue (degrees).
    Adjust { brightness: f32, contrast: f32, saturation: f32, hue: f32 },
    /// Mix the colour towards `rgb` (0 to 1 each) by `strength`.
    Tint { rgb: [f32; 3], strength: f32 },
    Opacity { factor: f32 },
    Invert,
    Blur { sigma: f32 },
    /// Unsharp mask, kept inside the range of the pixels around each one so that it leaves no halos.
    Sharpen { amount: f32, sigma: f32 },
    /// Halo removal (`dehalo_alpha` / `fine_dehalo` of vs-jetpack).
    Dehalo(restore::Dehalo),
    /// Noise removal (non-local means or bilateral).
    Denoise(restore::Denoise),
    /// Anti-aliasing of edges.
    AntiAlias(restore::AntiAlias),
    /// Add an empty (or filled) border: `amount` pixels on every side.
    Expand { amount: usize, fill: Fill },
    /// Remove banding from gradients, by `adv.mode` (see `deband::Mode`). `radius`: half the widest band rebuilt (or how far the averaging
    /// looks); `threshold`: the largest step (in 8-bit levels) that still counts as banding; `iterations`: relaxing or averaging passes;
    /// `grain`: the spread of the noise added (8-bit levels), of the given `kind`, grey when `mono`, Gaussian grain in clumps of
    /// `grain_size` pixels; `room`: give a glow that the picture cuts off the room to fade out. (Edits saved with the removed
    /// `narrowing` and `prefilter` settings load without them.)
    Deband { radius: f32, threshold: f32, iterations: usize, grain: f32, #[serde(default = "default_grain_size")] grain_size: f32, kind: Grain, mono: bool, room: bool, luma: restore::LumaScale, limit: f32, elast: f32, protect: restore::Mask, adv: deband::Advanced, #[serde(default = "default_deband_target")] target: restore::Target },
}

/// What a border that is added is filled with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Fill {
    /// Empty (transparent).
    Clear,
    /// The pixel at the edge, repeated.
    Edge,
    /// The pixel at the edge, fading out smoothly to nothing over the border.
    Fade,
}

impl Fill {
    pub const ALL: [Fill; 3] = [Fill::Clear, Fill::Edge, Fill::Fade];
    pub fn name(self) -> &'static str {
        match self {
            Fill::Clear => "Empty",
            Fill::Edge => "Repeat edge",
            Fill::Fade => "Fade out",
        }
    }
}

pub use crate::deband::{Advanced, Grain, Mode as DebandMode};

impl Op {
    /// A deband made from the single slider of the first version: from a light touch (0) to a heavy one (1), with `grain` levels of noise.
    pub fn deband(strength: f32, grain: f32) -> Op {
        let s = strength.clamp(0.0, 1.0);
        Op::Deband { radius: 8.0 + 80.0 * s, threshold: 2.0 + 8.0 * s, iterations: 1 + (5.0 * s).round() as usize, grain, grain_size: 1.0, kind: if grain > 0.0 { Grain::Gaussian } else { Grain::None }, mono: false, room: true, luma: restore::LumaScale::off(), limit: 0.0, elast: 3.0, protect: restore::Mask { invert: true, ..restore::Mask::off() }, adv: deband::Advanced::default(), target: restore::Target::Both }
    }

    /// A plain deband by one method: no grain, limit, mask or padding.
    pub fn deband_method(mode: deband::Mode, radius: f32, threshold: f32, iterations: usize) -> Op {
        Op::Deband { radius, threshold, iterations, grain: 0.0, grain_size: 1.0, kind: Grain::None, mono: true, room: false, luma: restore::LumaScale::off(), limit: 0.0, elast: 3.0, protect: restore::Mask::off(), adv: deband::Advanced { mode, ..deband::Advanced::default() }, target: restore::Target::Both }
    }

    /// This edit as it is to be done on another picture of a batch. `from` is the size of the picture it was set up on and `to` that of
    /// the other one; `k` how many of the other's pixels one of the first one's is (2 from a 1x picture to an @2x one, 0.5 the other
    /// way, 1 between pictures of the same resolution). Measures in pixels follow `k`; a resize keeps its proportions to the picture
    /// (half as wide stays half as wide); a crop only fits a picture of the same size (scaled by `k`) and is `None` for any other.
    pub fn for_picture(&self, from: (usize, usize), to: (usize, usize), k: f32) -> Option<Op> {
        let px = |v: f32| v * k;
        let px_u8 = |v: u8| ((v as f32 * k).round() as u8).max(if v > 0 { 1 } else { 0 });
        let mask = |m: restore::Mask| restore::Mask { grow: px_u8(m.grow), ..m };
        let (fw, fh) = (from.0.max(1) as f32, from.1.max(1) as f32);
        Some(match self.clone() {
            Op::Resize { w, h, mode } => Op::Resize { w: ((to.0 as f32 * w as f32 / fw).round() as usize).max(1), h: ((to.1 as f32 * h as f32 / fh).round() as usize).max(1), mode },
            Op::Crop { x, y, w, h } => {
                if (to.0 as f32 - fw * k).abs() > 1.0 || (to.1 as f32 - fh * k).abs() > 1.0 {
                    return None;
                }
                let s = |v: usize| (v as f32 * k).round() as usize;
                Op::Crop { x: s(x), y: s(y), w: s(w).max(1), h: s(h).max(1) }
            }
            Op::Expand { amount, fill } => Op::Expand { amount: (amount as f32 * k).round() as usize, fill },
            Op::Blur { sigma } => Op::Blur { sigma: px(sigma) },
            Op::Sharpen { amount, sigma } => Op::Sharpen { amount, sigma: px(sigma) },
            Op::Dehalo(o) => Op::Dehalo(restore::Dehalo { blur: px(o.blur), rx: px_u8(o.rx), ry: px_u8(o.ry), mask: mask(o.mask), ..o }),
            Op::Denoise(o) => Op::Denoise(restore::Denoise { search: px_u8(o.search), patch: px_u8(o.patch), sigma_s: px(o.sigma_s), mask: mask(o.mask), ..o }),
            Op::AntiAlias(o) => Op::AntiAlias(restore::AntiAlias { reach: px(o.reach), mask: mask(o.mask), ..o }),
            Op::Deband { radius, threshold, iterations, grain, grain_size, kind, mono, room, luma, limit, elast, protect, adv, target } => {
                Op::Deband { radius: px(radius), threshold, iterations, grain, grain_size: px(grain_size).max(1.0), kind, mono, room, luma, limit, elast, protect: mask(protect), adv, target }
            }
            other => other,
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Op::Resize { .. } => "Resize",
            Op::Flip { .. } => "Flip",
            Op::Rotate { .. } => "Rotate",
            Op::Crop { .. } => "Crop",
            Op::Trim { .. } => "Trim empty border",
            Op::Adjust { .. } => "Color",
            Op::Tint { .. } => "Tint",
            Op::Opacity { .. } => "Opacity",
            Op::Invert => "Invert",
            Op::Blur { .. } => "Blur",
            Op::Sharpen { .. } => "Sharpen",
            Op::Deband { .. } => "Deband",
            Op::Expand { .. } => "Expand border",
            Op::Dehalo(_) => "Dehalo",
            Op::Denoise(_) => "Denoise",
            Op::AntiAlias(_) => "Anti-alias",
        }
    }
}

/// The picture with every edit applied in order.
pub fn apply_all(src: &Img, ops: &[Op]) -> Img {
    ops.iter().fold(src.clone(), |im, op| apply(&im, op))
}

pub fn apply(src: &Img, op: &Op) -> Img {
    match op {
        Op::Resize { w, h, mode } => resize(src, *w, *h, *mode),
        Op::Flip { horizontal } => flip(src, *horizontal),
        Op::Rotate { quarter_turns } => rotate(src, *quarter_turns),
        Op::Crop { x, y, w, h } => crop(src, *x, *y, *w, *h),
        Op::Trim { threshold, keep_center } => trim(src, *threshold, *keep_center),
        Op::Adjust { brightness, contrast, saturation, hue } => adjust(src, *brightness, *contrast, *saturation, *hue),
        Op::Tint { rgb, strength } => map_straight(src, |c, a| (std::array::from_fn(|k| c[k] + (rgb[k] - c[k]) * strength.clamp(0.0, 1.0)), a)),
        Op::Opacity { factor } => {
            let mut out = src.clone();
            out.scale_alpha(factor.clamp(0.0, 1.0));
            out
        }
        Op::Invert => map_straight(src, |c, a| ([1.0 - c[0], 1.0 - c[1], 1.0 - c[2]], a)),
        Op::Blur { sigma } => img::blur(src, *sigma),
        Op::Sharpen { amount, sigma } => sharpen(src, *amount, *sigma),
        Op::Expand { amount, fill } => expand(src, *amount, *fill),
        Op::Dehalo(o) => restore::dehalo(src, o),
        Op::Denoise(o) => restore::denoise(src, o),
        Op::AntiAlias(o) => restore::antialias(src, o),
        Op::Deband { radius, threshold, iterations, grain, grain_size, kind, mono, room, luma, limit, elast, protect, adv, target } => {
            let thr_rgb = if *target != restore::Target::Alpha { *threshold } else { 0.0 };
            let thr_a = if *target != restore::Target::Colour { *threshold } else { 0.0 };
            let p = deband::Params { radius: *radius, thr_rgb, thr_a, iterations: (*iterations).clamp(1, 12), quantize: false, limit: *limit, elast: *elast, adv: *adv };
            let padded: Option<Img> = if *room { room_for_the_fade(src) } else { None };
            let base: &Img = padded.as_ref().unwrap_or(src);
            if protect.show {
                return restore::mask_image(base, protect);
            }
            let out = deband::deband(base, &p);
            // the mask keeps it off edges and details
            let out = if protect.enabled { restore::merge_weighted(base, &out, &restore::mask_weights(base, protect)) } else { out };
            // then the grain over all of it, as vsdeband's Grainer puts it on a debanded clip, with its luma scaling
            deband::grain(&out, *kind, *grain, *grain_size, *mono, *target != restore::Target::Alpha, *target != restore::Target::Colour, luma)
        }
    }
}

/// `amount` pixels added on every side.
fn expand(src: &Img, amount: usize, fill: Fill) -> Img {
    let (w, h) = (src.w, src.h);
    if amount == 0 || w == 0 || h == 0 {
        return src.clone();
    }
    let (nw, nh) = (w + 2 * amount, h + 2 * amount);
    let mut out = Img::new(nw, nh);
    for y in 0..nh {
        for x in 0..nw {
            let (ix, iy) = (x as i64 - amount as i64, y as i64 - amount as i64);
            let inside = ix >= 0 && iy >= 0 && ix < w as i64 && iy < h as i64;
            if inside {
                out.px[y * nw + x] = src.px[iy as usize * w + ix as usize];
                continue;
            }
            if fill == Fill::Clear {
                continue;
            }
            let (cx, cy) = (ix.clamp(0, w as i64 - 1), iy.clamp(0, h as i64 - 1));
            let q = src.px[cy as usize * w + cx as usize];
            let k = if fill == Fill::Edge {
                1.0
            } else {
                let d = (((ix - cx) * (ix - cx) + (iy - cy) * (iy - cy)) as f32).sqrt();
                0.5 * (1.0 + (std::f32::consts::PI * (d / (amount as f32 + 1.0)).min(1.0)).cos())
            };
            out.px[y * nw + x] = [q[0] * k, q[1] * k, q[2] * k, q[3] * k];
        }
    }
    out
}

/// A soft glow that is cut off by the edge of its picture (something is still visible at the border) cannot be smoothed to nothing: the
/// cut stays as a hard square. Such a picture is given room on all four sides (so it stays centred) and what is at the border fades out over it.
/// Returns `None` when no padding is needed so the caller can borrow `src` without cloning.
fn room_for_the_fade(src: &Img) -> Option<Img> {
    let (w, h) = (src.w, src.h);
    if w == 0 || h == 0 {
        return None;
    }
    let (mut edge, mut sum, mut n) = (0.0f32, 0.0f32, 0usize);
    let mut see = |a: f32| {
        edge = edge.max(a);
        sum += a;
        n += 1;
    };
    for x in 0..w {
        see(src.px[x][3]);
        see(src.px[(h - 1) * w + x][3]);
    }
    for y in 0..h {
        see(src.px[y * w][3]);
        see(src.px[y * w + w - 1][3]);
    }
    // a picture that is solid at its border (a photo, a panel) is not a glow and keeps its size
    if edge * 255.0 < 1.5 || sum / n as f32 > 0.9 {
        return None;
    }
    let pad = ((w.max(h) as f32 * 0.15).round() as usize).clamp(16, 96);
    let (nw, nh) = (w + 2 * pad, h + 2 * pad);
    let mut out = Img::new(nw, nh);
    let pad_i = pad as i64;
    let inv_pad = 1.0 / pad as f32;
    out.px.par_chunks_mut(nw).enumerate().for_each(|(y, row_out)| {
        let iy = y as i64 - pad_i;
        let cy = iy.clamp(0, h as i64 - 1) as usize;
        let dy = iy - cy as i64;
        if dy == 0 {
            row_out[pad..pad + w].copy_from_slice(&src.px[cy * w..(cy + 1) * w]);
        }
        for (x, dst) in row_out.iter_mut().enumerate() {
            let ix = x as i64 - pad_i;
            if dy == 0 && ix >= 0 && (ix as usize) < w {
                continue;
            }
            let cx = ix.clamp(0, w as i64 - 1) as usize;
            let q = src.px[cy * w + cx];
            let dx = ix - cx as i64;
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            let k = if d == 0.0 { 1.0 } else { 0.5 * (1.0 + (std::f32::consts::PI * (d * inv_pad).min(1.0)).cos()) };
            *dst = [q[0] * k, q[1] * k, q[2] * k, q[3] * k];
        }
    });
    Some(out)
}

// ---------------------------------------------------------------------------------------------------------------- geometry
/// Resample to `w` x `h` pixels (see [`Resample`]).
pub fn resize(src: &Img, w: usize, h: usize, mode: Resample) -> Img {
    let (w, h) = (w.clamp(1, 16384), h.clamp(1, 16384));
    if (w, h) == (src.w, src.h) || src.w == 0 || src.h == 0 {
        return src.clone();
    }
    if mode == Resample::Pixels {
        let mut out = Img::new(w, h);
        let sx_lut: Vec<usize> = (0..w).map(|x| (x * src.w / w).min(src.w - 1)).collect();
        let row_fn = |(y, row_out): (usize, &mut [[f32; 4]])| {
            let sy = (y * src.h / h).min(src.h - 1);
            let row_in = &src.px[sy * src.w..(sy + 1) * src.w];
            for (dst, &sx) in row_out.iter_mut().zip(&sx_lut) {
                *dst = row_in[sx];
            }
        };
        if w * h >= PAR_THRESHOLD {
            out.px.par_chunks_mut(w).enumerate().for_each(row_fn);
        } else {
            out.px.chunks_mut(w).enumerate().for_each(row_fn);
        }
        return out;
    }
    // an axis that gets smaller is averaged exactly, then an axis that gets larger is interpolated
    let (dw, dh) = (w.min(src.w), h.min(src.h));
    if (dw, dh) == (w, h) {
        return img::resize_area(src, dw, dh);
    }
    if (dw, dh) != (src.w, src.h) {
        let shrunk = img::resize_area(src, dw, dh);
        return upscale(&shrunk, w, h, mode);
    }
    upscale(src, w, h, mode)
}

/// Interpolate onto a larger grid (an axis that does not grow is passed through). Edges repeat the outermost pixel.
fn upscale(src: &Img, w: usize, h: usize, mode: Resample) -> Img {
    let (kx, ky) = (src.w as f32 / w as f32, src.h as f32 / h as f32);
    let (sw_i, sh_i) = (src.w as i64 - 1, src.h as i64 - 1);
    let mut out = Img::new(w, h);
    let par = w * h >= PAR_THRESHOLD;

    if mode == Resample::Crisp {
        let x_taps: Vec<([usize; 4], [f32; 4])> = (0..w)
            .map(|x| {
                let u = (x as f32 + 0.5) * kx - 0.5;
                let ix = u.floor();
                let tx = u - ix;
                let ix = ix as i64;
                let cols = [
                    (ix - 1).clamp(0, sw_i) as usize,
                    ix.clamp(0, sw_i) as usize,
                    (ix + 1).clamp(0, sw_i) as usize,
                    (ix + 2).clamp(0, sw_i) as usize,
                ];
                (cols, catmull(tx))
            })
            .collect();
        let row_fn = |(y, row_out): (usize, &mut [[f32; 4]])| {
            let v = (y as f32 + 0.5) * ky - 0.5;
            let iy = v.floor();
            let ty = v - iy;
            let iy = iy as i64;
            let wy = catmull(ty);
            let r0 = &src.px[(iy - 1).clamp(0, sh_i) as usize * src.w..((iy - 1).clamp(0, sh_i) as usize + 1) * src.w];
            let r1 = &src.px[iy.clamp(0, sh_i) as usize * src.w..(iy.clamp(0, sh_i) as usize + 1) * src.w];
            let r2 = &src.px[(iy + 1).clamp(0, sh_i) as usize * src.w..((iy + 1).clamp(0, sh_i) as usize + 1) * src.w];
            let r3 = &src.px[(iy + 2).clamp(0, sh_i) as usize * src.w..((iy + 2).clamp(0, sh_i) as usize + 1) * src.w];
            for (dst, &(cols, wx)) in row_out.iter_mut().zip(&x_taps) {
                let p00 = r0[cols[0]]; let p01 = r0[cols[1]]; let p02 = r0[cols[2]]; let p03 = r0[cols[3]];
                let p10 = r1[cols[0]]; let p11 = r1[cols[1]]; let p12 = r1[cols[2]]; let p13 = r1[cols[3]];
                let p20 = r2[cols[0]]; let p21 = r2[cols[1]]; let p22 = r2[cols[2]]; let p23 = r2[cols[3]];
                let p30 = r3[cols[0]]; let p31 = r3[cols[1]]; let p32 = r3[cols[2]]; let p33 = r3[cols[3]];
                let mut acc = [0.0f32; 4];
                for c in 0..4 {
                    let s0 = p00[c] * wx[0] + p01[c] * wx[1] + p02[c] * wx[2] + p03[c] * wx[3];
                    let s1 = p10[c] * wx[0] + p11[c] * wx[1] + p12[c] * wx[2] + p13[c] * wx[3];
                    let s2 = p20[c] * wx[0] + p21[c] * wx[1] + p22[c] * wx[2] + p23[c] * wx[3];
                    let s3 = p30[c] * wx[0] + p31[c] * wx[1] + p32[c] * wx[2] + p33[c] * wx[3];
                    let val = s0 * wy[0] + s1 * wy[1] + s2 * wy[2] + s3 * wy[3];
                    // never beyond the four pixels the new one lies between: that is what rings are made of
                    let lo = p11[c].min(p12[c]).min(p21[c]).min(p22[c]);
                    let hi = p11[c].max(p12[c]).max(p21[c]).max(p22[c]);
                    acc[c] = val.clamp(lo, hi);
                }
                *dst = acc;
            }
        };
        if par {
            out.px.par_chunks_mut(w).enumerate().for_each(row_fn);
        } else {
            out.px.chunks_mut(w).enumerate().for_each(row_fn);
        }
    } else {
        let x_taps: Vec<(usize, usize, f32)> = (0..w)
            .map(|x| {
                let u = (x as f32 + 0.5) * kx - 0.5;
                let ix = u.floor();
                let tx = u - ix;
                let ix = ix as i64;
                (ix.clamp(0, sw_i) as usize, (ix + 1).clamp(0, sw_i) as usize, tx)
            })
            .collect();
        let row_fn = |(y, row_out): (usize, &mut [[f32; 4]])| {
            let v = (y as f32 + 0.5) * ky - 0.5;
            let iy = v.floor();
            let ty = v - iy;
            let iy = iy as i64;
            let y0 = iy.clamp(0, sh_i) as usize;
            let y1 = (iy + 1).clamp(0, sh_i) as usize;
            let r0 = &src.px[y0 * src.w..(y0 + 1) * src.w];
            let r1 = &src.px[y1 * src.w..(y1 + 1) * src.w];
            let ity = 1.0 - ty;
            for (dst, &(x0, x1, tx)) in row_out.iter_mut().zip(&x_taps) {
                let a = r0[x0];
                let b = r0[x1];
                let c = r1[x0];
                let d = r1[x1];
                let itx = 1.0 - tx;
                *dst = [
                    (a[0] * itx + b[0] * tx) * ity + (c[0] * itx + d[0] * tx) * ty,
                    (a[1] * itx + b[1] * tx) * ity + (c[1] * itx + d[1] * tx) * ty,
                    (a[2] * itx + b[2] * tx) * ity + (c[2] * itx + d[2] * tx) * ty,
                    (a[3] * itx + b[3] * tx) * ity + (c[3] * itx + d[3] * tx) * ty,
                ];
            }
        };
        if par {
            out.px.par_chunks_mut(w).enumerate().for_each(row_fn);
        } else {
            out.px.chunks_mut(w).enumerate().for_each(row_fn);
        }
    }
    out
}

fn catmull(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [0.5 * (-t3 + 2.0 * t2 - t), 0.5 * (3.0 * t3 - 5.0 * t2 + 2.0), 0.5 * (-3.0 * t3 + 4.0 * t2 + t), 0.5 * (t3 - t2)]
}

pub fn flip(src: &Img, horizontal: bool) -> Img {
    if src.w == 0 || src.h == 0 {
        return src.clone();
    }
    let (w, h) = (src.w, src.h);
    let mut out = Img::new(w, h);
    let row_fn = |(y, row_out): (usize, &mut [[f32; 4]])| {
        if horizontal {
            let row_in = &src.px[y * w..(y + 1) * w];
            for (dst, &p) in row_out.iter_mut().zip(row_in.iter().rev()) {
                *dst = p;
            }
        } else {
            let sy = h - 1 - y;
            row_out.copy_from_slice(&src.px[sy * w..(sy + 1) * w]);
        }
    };
    if w * h >= PAR_THRESHOLD {
        out.px.par_chunks_mut(w).enumerate().for_each(row_fn);
    } else {
        out.px.chunks_mut(w).enumerate().for_each(row_fn);
    }
    out
}

pub fn rotate(src: &Img, quarter_turns: u8) -> Img {
    if src.w == 0 || src.h == 0 {
        return src.clone();
    }
    let (w, h) = (src.w, src.h);
    let par = w * h >= PAR_THRESHOLD;
    match quarter_turns % 4 {
        0 => src.clone(),
        1 => {
            // clockwise: destination row `dy` (0..w) reads source column `x = dy` from bottom to top
            let mut out = Img::new(h, w);
            let row_fn = |(dy, row_out): (usize, &mut [[f32; 4]])| {
                for (dx, dst) in row_out.iter_mut().enumerate() {
                    let sy = h - 1 - dx;
                    *dst = src.px[sy * w + dy];
                }
            };
            if par {
                out.px.par_chunks_mut(h).enumerate().for_each(row_fn);
            } else {
                out.px.chunks_mut(h).enumerate().for_each(row_fn);
            }
            out
        }
        2 => {
            let mut out = Img::new(w, h);
            let row_fn = |(y, row_out): (usize, &mut [[f32; 4]])| {
                let sy = h - 1 - y;
                let row_in = &src.px[sy * w..(sy + 1) * w];
                for (dst, &p) in row_out.iter_mut().zip(row_in.iter().rev()) {
                    *dst = p;
                }
            };
            if par {
                out.px.par_chunks_mut(w).enumerate().for_each(row_fn);
            } else {
                out.px.chunks_mut(w).enumerate().for_each(row_fn);
            }
            out
        }
        _ => {
            // counter-clockwise: destination row `dy` (0..w) reads source column `x = w - 1 - dy` from top to bottom
            let mut out = Img::new(h, w);
            let row_fn = |(dy, row_out): (usize, &mut [[f32; 4]])| {
                let sx = w - 1 - dy;
                for (dx, dst) in row_out.iter_mut().enumerate() {
                    *dst = src.px[dx * w + sx];
                }
            };
            if par {
                out.px.par_chunks_mut(h).enumerate().for_each(row_fn);
            } else {
                out.px.chunks_mut(h).enumerate().for_each(row_fn);
            }
            out
        }
    }
}

pub fn crop(src: &Img, x: usize, y: usize, w: usize, h: usize) -> Img {
    let x = x.min(src.w.saturating_sub(1));
    let y = y.min(src.h.saturating_sub(1));
    let w = w.clamp(1, src.w - x);
    let h = h.clamp(1, src.h - y);
    let mut out = Img::new(w, h);
    for row in 0..h {
        out.px[row * w..(row + 1) * w].copy_from_slice(&src.px[(y + row) * src.w + x..(y + row) * src.w + x + w]);
    }
    out
}

/// The box around everything that is not empty: `(x, y, w, h)`, or `None` for a picture with nothing in it.
pub fn content_box(src: &Img, threshold: f32) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
    for y in 0..src.h {
        for x in 0..src.w {
            if src.px[y * src.w + x][3] > threshold {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    (x0 != usize::MAX).then_some((x0, y0, x1 - x0 + 1, y1 - y0 + 1))
}

/// Cut away the empty border. `keep_center`: take the same from the left as from the right and from the top as from the bottom, so
/// the middle of the picture stays where it is (osu! draws most elements by their middle; an uneven trim moves them on screen).
pub fn trim(src: &Img, threshold: f32, keep_center: bool) -> Img {
    match content_box(src, threshold) {
        Some((x, y, w, h)) if keep_center => {
            let mx = x.min(src.w - (x + w));
            let my = y.min(src.h - (y + h));
            crop(src, mx, my, src.w - 2 * mx, src.h - 2 * my)
        }
        Some((x, y, w, h)) => crop(src, x, y, w, h),
        None => Img::new(1, 1),
    }
}

// ---------------------------------------------------------------------------------------------------------------- colour
/// Change the colour of every pixel on its straight (not premultiplied) colour; `f` gets the colour and the alpha.
fn map_straight(src: &Img, f: impl Fn([f32; 3], f32) -> ([f32; 3], f32) + Sync) -> Img {
    let map_px = |p: &[f32; 4]| {
        let a = p[3];
        let c = if a > 1e-6 {
            let inv = 1.0 / a;
            [p[0] * inv, p[1] * inv, p[2] * inv]
        } else {
            [0.0; 3]
        };
        let (c, a) = f(c, a);
        let a = a.clamp(0.0, 1.0);
        [c[0].clamp(0.0, 1.0) * a, c[1].clamp(0.0, 1.0) * a, c[2].clamp(0.0, 1.0) * a, a]
    };
    let px = if src.px.len() >= PAR_THRESHOLD {
        src.px.par_iter().map(map_px).collect()
    } else {
        src.px.iter().map(map_px).collect()
    };
    Img { w: src.w, h: src.h, px }
}

pub fn adjust(src: &Img, brightness: f32, contrast: f32, saturation: f32, hue: f32) -> Img {
    if brightness == 0.0 && contrast == 0.0 && saturation == 0.0 && hue.rem_euclid(360.0) == 0.0 {
        return src.clone();
    }
    // a rotation of the colour around the grey axis (1, 1, 1): turns of 120 degrees swap the channels, and turns add up exactly
    let (s, c) = hue.to_radians().sin_cos();
    let (k, r3) = ((1.0 - c) / 3.0, s / 3.0f32.sqrt());
    let (a, b, d) = (c + k, k - r3, k + r3);
    let m = [[a, b, d], [d, a, b], [b, d, a]];
    map_straight(src, |col, a| {
        let rot: [f32; 3] = std::array::from_fn(|i| m[i][0] * col[0] + m[i][1] * col[1] + m[i][2] * col[2]);
        let luma = 0.2126 * rot[0] + 0.7152 * rot[1] + 0.0722 * rot[2];
        let out: [f32; 3] = std::array::from_fn(|i| {
            let v = luma + (rot[i] - luma) * (1.0 + saturation);
            (v - 0.5) * (1.0 + contrast) + 0.5 + brightness
        });
        (out, a)
    })
}

/// Unsharp mask with the result held between the smallest and the largest value of the 3x3 pixels around each one.
pub fn sharpen(src: &Img, amount: f32, sigma: f32) -> Img {
    if amount == 0.0 || src.w == 0 || src.h == 0 {
        return src.clone();
    }
    let soft = img::blur(src, sigma.max(0.1));
    let (w, h) = (src.w, src.h);
    let mut out = Img::new(w, h);
    let row_fn = |(y, row_out): (usize, &mut [[f32; 4]])| {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        let r_up = &src.px[ym * w..(ym + 1) * w];
        let r_mid = &src.px[y * w..(y + 1) * w];
        let r_dn = &src.px[yp * w..(yp + 1) * w];
        let r_soft = &soft.px[y * w..(y + 1) * w];
        for (x, dst) in row_out.iter_mut().enumerate() {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let ps = [r_up[xm], r_up[x], r_up[xp], r_mid[xm], r_mid[x], r_mid[xp], r_dn[xm], r_dn[x], r_dn[xp]];
            let s = r_mid[x];
            let b = r_soft[x];
            let mut v = [0.0f32; 4];
            for c in 0..4 {
                let mut lo = ps[0][c];
                let mut hi = ps[0][c];
                for p in &ps[1..] {
                    lo = lo.min(p[c]);
                    hi = hi.max(p[c]);
                }
                v[c] = (s[c] + amount * (s[c] - b[c])).clamp(lo, hi);
            }
            // a premultiplied colour never exceeds its alpha
            v[0] = v[0].min(v[3]);
            v[1] = v[1].min(v[3]);
            v[2] = v[2].min(v[3]);
            *dst = v;
        }
    };
    if w * h >= PAR_THRESHOLD {
        out.px.par_chunks_mut(w).enumerate().for_each(row_fn);
    } else {
        out.px.chunks_mut(w).enumerate().for_each(row_fn);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------- files
/// Load a PNG (any colour type) as a picture.
pub fn load_png(path: &Path) -> Result<Img, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    // palettes and short grey levels are expanded; 16-bit pictures are read as they are, so none of their precision is lost
    dec.set_transformations(png::Transformations::EXPAND);
    let mut r = dec.read_info().map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("the picture is too large")?];
    let info = r.next_frame(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
    let (w, h) = (info.width as usize, info.height as usize);
    let n = w * h;
    let wide = info.bit_depth == png::BitDepth::Sixteen;
    let channels = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Indexed => return Err("indexed pictures could not be expanded".into()),
    };
    let mut px = vec![[0.0f32; 4]; n];
    // Specialize the common (bit_depth, channels) cases with multiply-by-reciprocal and rayon row chunks.
    if !wide {
        const INV8: f32 = 1.0 / 255.0;
        let fill = |row_px: &mut [[f32; 4]], row_buf: &[u8]| match channels {
            4 => {
                for (dst, s) in row_px.iter_mut().zip(row_buf.chunks_exact(4)) {
                    let a = s[3] as f32 * INV8;
                    let ka = a * INV8;
                    *dst = [s[0] as f32 * ka, s[1] as f32 * ka, s[2] as f32 * ka, a];
                }
            }
            3 => {
                for (dst, s) in row_px.iter_mut().zip(row_buf.chunks_exact(3)) {
                    *dst = [s[0] as f32 * INV8, s[1] as f32 * INV8, s[2] as f32 * INV8, 1.0];
                }
            }
            2 => {
                for (dst, s) in row_px.iter_mut().zip(row_buf.chunks_exact(2)) {
                    let a = s[1] as f32 * INV8;
                    let g = s[0] as f32 * INV8 * a;
                    *dst = [g, g, g, a];
                }
            }
            _ => {
                for (dst, &s) in row_px.iter_mut().zip(row_buf) {
                    let g = s as f32 * INV8;
                    *dst = [g, g, g, 1.0];
                }
            }
        };
        if n >= PAR_THRESHOLD {
            px.par_chunks_mut(w).zip(buf.par_chunks(w * channels)).for_each(|(r, b)| fill(r, b));
        } else {
            fill(&mut px, &buf[..n * channels]);
        }
    } else {
        const INV16: f32 = 1.0 / 65535.0;
        let s16 = |b: &[u8], i: usize| u16::from_be_bytes([b[i * 2], b[i * 2 + 1]]) as f32 * INV16;
        px.par_chunks_mut(w).zip(buf.par_chunks(w * channels * 2)).for_each(|(row_px, row_buf)| {
            for (x, dst) in row_px.iter_mut().enumerate() {
                let base = x * channels;
                let (r, g, b, a) = match channels {
                    4 => (s16(row_buf, base), s16(row_buf, base + 1), s16(row_buf, base + 2), s16(row_buf, base + 3)),
                    3 => (s16(row_buf, base), s16(row_buf, base + 1), s16(row_buf, base + 2), 1.0),
                    2 => {
                        let v = s16(row_buf, base);
                        (v, v, v, s16(row_buf, base + 1))
                    }
                    _ => {
                        let v = s16(row_buf, base);
                        (v, v, v, 1.0)
                    }
                };
                *dst = [r * a, g * a, b * a, a];
            }
        });
    }
    Ok(Img { w, h, px })
}

/// How a picture is stored when it is saved: always 8 bit (the game rounds a 16-bit file to 8 bits, without dither, so 16 bits would
/// bring the bands back). Everything before that is done in 32-bit floating point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    /// Dither when rounding to 8 bit (a fixed pattern, so the same picture always gives the same file). Values that are already whole levels
    /// (an untouched picture) are not changed by it.
    pub dither: bool,
}

impl Default for Output {
    fn default() -> Output {
        Output { dither: true }
    }
}

/// Straight 8-bit RGBA of a picture (parallelized per row with rayon). Rounded, or with dither if asked (`img::screen_u8`: dithered as
/// the game shows it, color times alpha); a pixel already on whole levels is kept, so an untouched picture comes back exactly.
pub fn to_rgba8_with(img: &Img, dither: bool) -> Vec<u8> {
    let w = img.w.max(1);
    let mut out = vec![0u8; img.px.len() * 4];
    out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row_out)| {
        let row_px = &img.px[y * w..(y * w + row_out.len() / 4)];
        for (x, p) in row_px.iter().enumerate() {
            row_out[x * 4..x * 4 + 4].copy_from_slice(&crate::img::screen_u8(*p, x, y, dither, true));
        }
    });
    out
}

/// Straight 8-bit RGBA of a picture, rounded (no dither: an untouched picture comes back exactly as it was loaded).
pub fn to_rgba8(img: &Img) -> Vec<u8> {
    to_rgba8_with(img, false)
}

/// Same quantization and dither as [`to_rgba8_with`], premultiplied in-place in the same parallel pass for screen display (rounded as
/// the game's blending rounds it).
pub fn to_display_rgba8_with(img: &Img, dither: bool) -> Vec<u8> {
    let w = img.w.max(1);
    let mut out = vec![0u8; img.px.len() * 4];
    out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row_out)| {
        let row_px = &img.px[y * w..(y * w + row_out.len() / 4)];
        for (x, p) in row_px.iter().enumerate() {
            let q8 = crate::img::screen_u8(*p, x, y, dither, true);
            let a_u = q8[3] as u32;
            let o = x * 4;
            row_out[o] = ((q8[0] as u32 * a_u + 127) / 255) as u8;
            row_out[o + 1] = ((q8[1] as u32 * a_u + 127) / 255) as u8;
            row_out[o + 2] = ((q8[2] as u32 * a_u + 127) / 255) as u8;
            row_out[o + 3] = q8[3];
        }
    });
    out
}

pub fn save_png(path: &Path, img: &Img) -> Result<(), String> {
    save_png_with(path, img, Output::default())
}

pub fn save_png_with(path: &Path, img: &Img, output: Output) -> Result<(), String> {
    let rgba = to_rgba8_with(img, output.dither);
    let opaque = rgba.chunks_exact(4).all(|p| p[3] == 255);
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.w as u32, img.h as u32);
    enc.set_depth(png::BitDepth::Eight);
    if opaque {
        // Opaque images (backgrounds, ranking panels) save 25% raw bytes and compress faster as RGB with zero pixel difference.
        enc.set_color(png::ColorType::Rgb);
        let mut rgb = Vec::with_capacity(img.px.len() * 3);
        for p in rgba.chunks_exact(4) {
            rgb.extend_from_slice(&p[..3]);
        }
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&rgb).map_err(|e| e.to_string())
    } else {
        enc.set_color(png::ColorType::Rgba);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&rgba).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step_image(w: usize, h: usize) -> Img {
        // a hard edge between dark and bright, and a hard edge in alpha
        let mut im = Img::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let bright = x >= w / 2;
                let a = if y >= h / 2 { 1.0 } else { 0.6 };
                let v = if bright { 0.9 } else { 0.1 };
                im.px[y * w + x] = [v * a, v * a, v * a, a];
            }
        }
        im
    }

    fn range(im: &Img) -> ([f32; 4], [f32; 4]) {
        let (mut lo, mut hi) = ([f32::MAX; 4], [f32::MIN; 4]);
        for p in &im.px {
            for c in 0..4 {
                lo[c] = lo[c].min(p[c]);
                hi[c] = hi[c].max(p[c]);
            }
        }
        (lo, hi)
    }

    #[test]
    fn no_mode_rings_when_resizing_a_hard_edge() {
        let src = step_image(24, 20);
        let (lo, hi) = range(&src);
        for mode in Resample::ALL {
            for (w, h) in [(7, 5), (48, 40), (100, 19), (13, 61), (24, 20), (240, 200)] {
                let out = resize(&src, w, h, mode);
                assert_eq!((out.w, out.h), (w, h));
                let (olo, ohi) = range(&out);
                for c in 0..4 {
                    assert!(olo[c] >= lo[c] - 1e-5 && ohi[c] <= hi[c] + 1e-5, "{mode:?} {w}x{h}: channel {c} left [{}, {}] -> [{}, {}]", lo[c], hi[c], olo[c], ohi[c]);
                }
            }
        }
    }

    #[test]
    fn a_flat_picture_stays_flat_and_the_average_survives_shrinking() {
        let mut flat = Img::new(10, 10);
        flat.px.iter_mut().for_each(|p| *p = [0.2, 0.3, 0.4, 0.5]);
        for mode in Resample::ALL {
            let out = resize(&flat, 33, 7, mode);
            assert!(out.px.iter().all(|p| (0..4).all(|c| (p[c] - flat.px[0][c]).abs() < 1e-5)), "{mode:?}");
        }
        let src = step_image(32, 32);
        let mean = |im: &Img| im.px.iter().map(|p| p[3] as f64).sum::<f64>() / im.px.len() as f64;
        assert!((mean(&src) - mean(&resize(&src, 8, 8, Resample::Smooth))).abs() < 1e-3);
    }

    #[test]
    fn crisp_is_sharper_than_smooth_on_an_edge() {
        let src = step_image(16, 16);
        // the steepest step between neighbouring pixels along a row of the result
        let steepest = |im: &Img| {
            let row = im.h / 2 + 1;
            (1..im.w).map(|x| (im.px[row * im.w + x][0] - im.px[row * im.w + x - 1][0]).abs()).fold(0.0f32, f32::max)
        };
        let (smooth, crisp) = (resize(&src, 128, 128, Resample::Smooth), resize(&src, 128, 128, Resample::Crisp));
        assert!(steepest(&crisp) > steepest(&smooth) * 1.2, "crisp {} smooth {}", steepest(&crisp), steepest(&smooth));
    }

    #[test]
    fn flips_turns_crops_and_trims_move_the_right_pixels() {
        let mut im = Img::new(3, 2);
        for (i, p) in im.px.iter_mut().enumerate() {
            *p = [i as f32 / 10.0, 0.0, 0.0, 1.0];
        }
        // row 0: 0 1 2 / row 1: 3 4 5
        let v = |im: &Img| im.px.iter().map(|p| (p[0] * 10.0).round() as i32).collect::<Vec<_>>();
        assert_eq!(v(&flip(&im, true)), vec![2, 1, 0, 5, 4, 3]);
        assert_eq!(v(&flip(&im, false)), vec![3, 4, 5, 0, 1, 2]);
        let r1 = rotate(&im, 1);
        assert_eq!((r1.w, r1.h), (2, 3));
        assert_eq!(v(&r1), vec![3, 0, 4, 1, 5, 2], "clockwise");
        assert_eq!(v(&rotate(&im, 3)), vec![2, 5, 1, 4, 0, 3], "counter-clockwise");
        assert_eq!(v(&rotate(&im, 2)), vec![5, 4, 3, 2, 1, 0]);
        assert_eq!(v(&rotate(&rotate(&im, 1), 3)), v(&im));
        assert_eq!(v(&crop(&im, 1, 0, 2, 1)), vec![1, 2]);
        // trim
        let mut t = Img::new(6, 5);
        t.px[2 * 6 + 3] = [1.0, 1.0, 1.0, 1.0];
        t.px[3 * 6 + 4] = [1.0, 1.0, 1.0, 0.5];
        assert_eq!(content_box(&t, 0.0), Some((3, 2, 2, 2)));
        let tr = trim(&t, 0.0, false);
        assert_eq!((tr.w, tr.h), (2, 2));
        assert_eq!(trim(&Img::new(4, 4), 0.0, true).w, 1);
    }

    #[test]
    fn a_batch_edit_follows_the_resolution_and_the_size_of_each_picture() {
        // set up on a 1x picture of 100 x 50, done on its @2x (200 x 100) and on a different 1x picture (64 x 64)
        let resize = Op::Resize { w: 50, h: 25, mode: Resample::Smooth };
        assert_eq!(resize.for_picture((100, 50), (200, 100), 2.0), Some(Op::Resize { w: 100, h: 50, mode: Resample::Smooth }));
        assert_eq!(resize.for_picture((100, 50), (64, 64), 1.0), Some(Op::Resize { w: 32, h: 32, mode: Resample::Smooth }), "half the size stays half");
        assert_eq!(Op::Blur { sigma: 1.5 }.for_picture((100, 50), (200, 100), 2.0), Some(Op::Blur { sigma: 3.0 }));
        assert_eq!(Op::Blur { sigma: 1.5 }.for_picture((200, 100), (100, 50), 0.5), Some(Op::Blur { sigma: 0.75 }));
        let crop = Op::Crop { x: 10, y: 5, w: 20, h: 10 };
        assert_eq!(crop.for_picture((100, 50), (200, 100), 2.0), Some(Op::Crop { x: 20, y: 10, w: 40, h: 20 }));
        assert_eq!(crop.for_picture((100, 50), (64, 64), 1.0), None, "a crop does not fit another picture");
        assert_eq!(Op::Invert.for_picture((1, 1), (5, 5), 2.0), Some(Op::Invert));
    }

    #[test]
    fn colour_edits() {
        let mut im = Img::new(2, 1);
        im.px[0] = [0.8 * 0.5, 0.2 * 0.5, 0.1 * 0.5, 0.5];
        im.px[1] = [0.0, 0.0, 0.0, 0.0];
        // nothing set: the same picture
        assert_eq!(adjust(&im, 0.0, 0.0, 0.0, 0.0).px, im.px);
        assert_eq!(adjust(&im, 0.0, 0.0, 0.0, 360.0).px, im.px);
        // no saturation: grey, with the alpha untouched
        let g = adjust(&im, 0.0, 0.0, -1.0, 0.0);
        assert!((g.px[0][0] - g.px[0][1]).abs() < 1e-5 && (g.px[0][1] - g.px[0][2]).abs() < 1e-5 && (g.px[0][3] - 0.5).abs() < 1e-6);
        // a turn of the hue and back
        let there = adjust(&im, 0.0, 0.0, 0.0, 120.0);
        let back = adjust(&there, 0.0, 0.0, 0.0, 240.0);
        assert!((0..3).all(|c| (back.px[0][c] - im.px[0][c]).abs() < 0.01), "{:?} vs {:?}", back.px[0], im.px[0]);
        // brightness lifts the colour, not the alpha, and invert twice is the picture again
        let b = adjust(&im, 0.2, 0.0, 0.0, 0.0);
        assert!(b.px[0][0] > im.px[0][0] && (b.px[0][3] - 0.5).abs() < 1e-6);
        let inv2 = apply(&apply(&im, &Op::Invert), &Op::Invert);
        assert!((0..4).all(|c| (inv2.px[0][c] - im.px[0][c]).abs() < 1e-5));
        // opacity and tint
        let half = apply(&im, &Op::Opacity { factor: 0.5 });
        assert!((half.px[0][3] - 0.25).abs() < 1e-6);
        let tinted = apply(&im, &Op::Tint { rgb: [0.0, 0.0, 1.0], strength: 1.0 });
        assert!((tinted.px[0][2] - 0.5).abs() < 1e-5 && tinted.px[0][0].abs() < 1e-5);
    }

    #[test]
    fn sharpen_adds_no_halos() {
        let src = step_image(32, 16);
        let (lo, hi) = range(&src);
        let out = sharpen(&src, 2.0, 1.5);
        let (olo, ohi) = range(&out);
        for c in 0..4 {
            assert!(olo[c] >= lo[c] - 1e-5 && ohi[c] <= hi[c] + 1e-5, "channel {c}");
        }
        // and it did change the picture where it is soft
        let soft = img::blur(&src, 1.2);
        let sharper = sharpen(&soft, 1.5, 1.2);
        let edge = |im: &Img| (im.px[8 * 32 + 17][0] - im.px[8 * 32 + 14][0]).abs();
        assert!(edge(&sharper) > edge(&soft));
    }

    #[test]
    fn debanding_works_on_the_bands_of_a_gradient_and_keeps_the_picture() {
        // a slow gradient stored in 8 bits: a band of 5 pixels for every level, which is what banding is
        let (w, h) = (700usize, 32usize);
        let mut im = Img::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = (40.0 + (x / 5) as f32) / 255.0;
                im.px[y * w + x] = [v, v, v, 1.0];
            }
        }
        let out = apply(&im, &Op::deband(1.0, 0.0));
        // (the rebuilt slope lies between the stored levels: nothing moves by more than half a level, but most pixels move)
        let moved = (0..w * h).filter(|&i| (out.px[i][0] - im.px[i][0]).abs() * 255.0 > 0.1).count();
        assert!(moved > w * h / 2, "only {moved} pixels changed");
        let level = |i: &Img, x: usize, y: usize| (i.px[y * w + x][0] * 255.0).round() as i32;
        // (towards the sides of a picture there is only a neighbour on one side, which tilts the average of a slope)
        let worst = (0..w * h).filter(|i| (300..400).contains(&(i % w))).map(|i| (level(&out, i % w, i / w) - level(&im, i % w, i / w)).abs()).max().unwrap();
        assert!(worst <= 3, "a pixel moved by {worst} levels");
        assert!(out.px.iter().all(|p| (p[3] - 1.0).abs() < 1e-6), "opaque stays opaque");
        // a hard edge is not banding and stays
        let mut edge = Img::new(32, 8);
        for y in 0..8 {
            for x in 0..32 {
                let v = if x < 16 { 0.2 } else { 0.8 };
                edge.px[y * 32 + x] = [v, v, v, 1.0];
            }
        }
        let e = apply(&edge, &Op::deband(1.0, 0.0));
        assert!((e.px[4 * 32 + 15][0] - 0.2).abs() < 0.02 && (e.px[4 * 32 + 16][0] - 0.8).abs() < 0.02);
    }

    /// How much of a band edge is left: the jump of the 3 pixel average across the places where the original had a step (1 level over 10
    /// pixels), less the same jump anywhere else, which is the dither's own noise. 1.0 is a full step, 0.0 is a smooth ramp.
    fn edge_jump(im: &Img, band: usize) -> f32 {
        let (w, y) = (im.w, im.h / 2);
        let v = |x: usize| im.px[y * w + x][0] * 255.0;
        let jump = |x: usize| ((x..x + 3).map(v).sum::<f32>() - (x - 3..x).map(v).sum::<f32>()).abs() / 3.0;
        let (mut on, mut non, mut off, mut noff) = (0.0, 0, 0.0, 0);
        for x in 40..w - 40 {
            if x % band == 0 {
                on += jump(x);
                non += 1;
            } else if x % band == band / 2 {
                off += jump(x);
                noff += 1;
            }
        }
        on / non as f32 - off / noff as f32
    }

    #[test]
    fn stronger_debanding_takes_more_of_the_steps_out_of_a_gradient() {
        // a ramp of 40 levels over 400 pixels, stored in 8 bits: a band of 10 pixels for every level
        let (w, h) = (400usize, 24usize);
        let ramp = |x: usize| 100.0 + x as f32 * 40.0 / w as f32;
        let mut im = Img::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = ramp(x).floor() / 255.0;
                im.px[y * w + x] = [v, v, v, 1.0];
            }
        }
        let before = edge_jump(&im, 10);
        let mut last = before;
        let mut report = vec![format!("none {before:.2}")];
        for strength in [0.2f32, 0.5, 1.0] {
            let out = apply(&im, &Op::deband(strength, 0.0));
            let now = edge_jump(&out, 10);
            report.push(format!("{strength} {now:.2}"));
            // (what is left at these strengths is the dither's noise: the step is gone)
            assert!(now < before * 0.4, "{report:?}");
            last = now;
        }
        eprintln!("band edge left after deband: {report:?}");
        // the full strength takes most of the step out of every band edge
        assert!(last < before * 0.4, "{report:?}");
        // wide bands (60 pixels for every level, as in a slow fade) need the long reach
        let (w2, h2) = (992usize, 12usize);
        let ramp2 = |x: usize| 100.0 + x as f32 * 16.0 / w2 as f32;
        let mut wide = Img::new(w2, h2);
        for y in 0..h2 {
            for x in 0..w2 {
                let v = ramp2(x).floor() / 255.0;
                wide.px[y * w2 + x] = [v, v, v, 1.0];
            }
        }
        let (b0, b1) = (edge_jump(&wide, 62), edge_jump(&apply(&wide, &Op::deband(1.0, 0.0)), 62));
        eprintln!("wide bands: {b0:.2} -> {b1:.2}");
        assert!(b1 < b0 * 0.5, "{b0} -> {b1}");
        // and a hard edge is still a hard edge at full strength
        let mut edge = Img::new(32, 8);
        for y in 0..8 {
            for x in 0..32 {
                let v = if x < 16 { 0.2 } else { 0.8 };
                edge.px[y * 32 + x] = [v, v, v, 1.0];
            }
        }
        let e = apply(&edge, &Op::deband(1.0, 0.0));
        assert!((e.px[4 * 32 + 15][0] - 0.2).abs() < 0.02 && (e.px[4 * 32 + 16][0] - 0.8).abs() < 0.02);
    }

    #[test]
    fn png_files_round_trip_exactly() {
        let dir = std::env::temp_dir().join(format!("ss-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut rgba = Vec::new();
        for i in 0..(7 * 5) {
            rgba.extend([(i * 7) as u8, (i * 13) as u8, (255 - i * 5) as u8, 20 + (i * 6) as u8]);
        }
        let im = Img::from_straight_u8(7, 5, &rgba);
        let file = dir.join("t.png");
        save_png(&file, &im).unwrap();
        let back = load_png(&file).unwrap();
        assert_eq!((back.w, back.h), (7, 5));
        assert_eq!(to_rgba8(&back), rgba);
        assert!(load_png(&dir.join("nothing.png")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edit_list_applies_in_order() {
        let src = step_image(20, 10);
        let ops = vec![Op::Resize { w: 40, h: 20, mode: Resample::Smooth }, Op::Flip { horizontal: true }, Op::Crop { x: 0, y: 0, w: 10, h: 10 }];
        let out = apply_all(&src, &ops);
        assert_eq!((out.w, out.h), (10, 10));
        // flipped: the left of the result is what was the right (bright) side
        assert!(out.px[5 * 10][0] > 0.4);
        assert_eq!(apply_all(&src, &[]).px, src.px);
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// `cargo test --release -p engine edit::timing -- --ignored --nocapture`: how long each edit takes on a 2048 x 2048 picture.
    #[test]
    #[ignore]
    fn how_long_each_edit_takes() {
        let (w, h) = (2048usize, 2048usize);
        let mut rgba = vec![];
        for y in 0..h {
            for x in 0..w {
                rgba.extend([(x * 255 / w) as u8, (y * 255 / h) as u8, ((x + y) * 255 / (w + h)) as u8, 255]);
            }
        }
        let im = Img::from_straight_u8(w, h, &rgba);
        let ops = [
            Op::Resize { w: 1024, h: 1024, mode: Resample::Smooth },
            Op::Resize { w: 4096, h: 4096, mode: Resample::Smooth },
            Op::Resize { w: 4096, h: 4096, mode: Resample::Crisp },
            Op::Flip { horizontal: true },
            Op::Rotate { quarter_turns: 1 },
            Op::Crop { x: 10, y: 10, w: 1500, h: 1500 },
            Op::Trim { threshold: 0.0, keep_center: false },
            Op::Adjust { brightness: 0.1, contrast: 0.1, saturation: 0.1, hue: 20.0 },
            Op::Tint { rgb: [1.0, 0.0, 0.0], strength: 0.3 },
            Op::Blur { sigma: 3.0 },
            Op::Sharpen { amount: 1.0, sigma: 1.5 },
            Op::deband(0.6, 0.0),
        ];
        for op in &ops {
            let t = std::time::Instant::now();
            let out = apply(&im, op);
            eprintln!("{:<22} {:>7.0} ms  ({}x{})", format!("{op:?}").chars().take(22).collect::<String>(), t.elapsed().as_secs_f64() * 1000.0, out.w, out.h);
        }
        let t = std::time::Instant::now();
        let _ = im.to_premult_u8();
        eprintln!("to_premult_u8 (dithered) {:>7.0} ms", t.elapsed().as_secs_f64() * 1000.0);
        let t = std::time::Instant::now();
        let _ = to_rgba8(&im);
        eprintln!("to_rgba8                 {:>7.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    }
}

#[cfg(test)]
mod deband_pictures {
    use super::*;
    /// Writes a banded glow before and after debanding: `DEBAND_OUT=dir cargo test --release -p engine deband_pictures -- --ignored`
    #[test]
    #[ignore]
    fn write_pictures() {
        let Some(dir) = std::env::var_os("DEBAND_OUT") else { return };
        let dir = std::path::PathBuf::from(dir);
        if let Some(p) = std::env::var_os("DEBAND_IN") {
            let im = load_png(std::path::Path::new(&p)).unwrap();
            save_png(&dir.join("src.png"), &im).unwrap();
            for s in [0.5f32, 1.0] {
                save_png(&dir.join(format!("out{}.png", (s * 10.0) as i32)), &apply(&im, &Op::deband(s, 0.0))).unwrap();
            }
            for mode in deband::Mode::ALL {
                let t = std::time::Instant::now();
                let name = format!("m_{mode:?}.png").to_lowercase();
                save_png(&dir.join(&name), &apply(&im, &Op::deband_method(mode, 64.0, 3.0, 4))).unwrap();
                eprintln!("{name}: {:?}", t.elapsed());
            }
            return;
        }
        let n = 512usize;
        let mut im = Img::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let d = ((x as f32 - 256.0).powi(2) + (y as f32 - 256.0).powi(2)).sqrt() / 250.0;
                let a = (1.0 - d).clamp(0.0, 1.0).powf(1.6) * 0.9;
                // quantised to 8 bits like a saved picture: a smooth glow with steps
                let q = |v: f32| (v * 255.0).round() / 255.0;
                let (r, g, b) = (q(0.55 * a), q(0.4 * a), q(a));
                let al = q(a);
                im.px[y * n + x] = [r.min(al), g.min(al), b.min(al), al];
            }
        }
        save_png(&dir.join("src.png"), &im).unwrap();
        for s in [0.5f32, 1.0] {
            save_png(&dir.join(format!("out{}.png", (s * 10.0) as i32)), &apply(&im, &Op::deband(s, 0.0))).unwrap();
        }
        for mode in deband::Mode::ALL {
            save_png(&dir.join(format!("m_{mode:?}.png").to_lowercase()), &apply(&im, &Op::deband_method(mode, 64.0, 3.0, 4))).unwrap();
        }
    }
}

#[cfg(test)]
mod glow_room {
    use super::*;

    #[test]
    fn a_glow_cut_by_the_border_gets_room_and_fades_out_while_a_clean_picture_keeps_its_size() {
        let n = 64;
        let mut glow = Img::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let d = (((x as f32 - 31.5).powi(2) + (y as f32 - 31.5).powi(2)).sqrt() / 31.5).min(1.5);
                let a = ((1.0 - d * 0.5).max(0.0) * 0.8).min(0.8); // still 0.4 at the border
                glow.px[y * n + x] = [0.0, a, 0.0, a];
            }
        }
        let out = apply(&glow, &Op::deband(0.5, 0.0));
        assert!(out.w > n && out.h > n && out.w == out.h, "grown: {}x{}", out.w, out.h);
        let pad = (out.w - n) / 2;
        // the new outer edge is empty, the middle is where it was
        assert!(out.px[0][3] < 0.004, "{}", out.px[0][3]);
        assert!(out.px[(out.h / 2) * out.w][3] < 0.02);
        assert!(out.px[(out.h / 2) * out.w + out.w / 2][3] > 0.6);
        assert!(pad >= 16);
        let mut clean = Img::new(n, n);
        clean.px[32 * n + 32] = [1.0, 1.0, 1.0, 1.0];
        let same = apply(&clean, &Op::deband(0.5, 0.0));
        assert_eq!((same.w, same.h), (n, n));
    }
}

#[cfg(test)]
mod expand_tests {
    use super::*;

    #[test]
    fn expanding_adds_the_border_on_every_side_and_fills_it_as_asked() {
        let mut im = Img::new(4, 3);
        for p in im.px.iter_mut() {
            *p = [0.5, 0.25, 0.0, 0.5];
        }
        let clear = apply(&im, &Op::Expand { amount: 5, fill: Fill::Clear });
        assert_eq!((clear.w, clear.h), (14, 13));
        assert_eq!(clear.px[0], [0.0; 4]);
        assert_eq!(clear.px[5 * 14 + 5], [0.5, 0.25, 0.0, 0.5]);
        let edge = apply(&im, &Op::Expand { amount: 5, fill: Fill::Edge });
        assert_eq!(edge.px[0], [0.5, 0.25, 0.0, 0.5]);
        let fade = apply(&im, &Op::Expand { amount: 5, fill: Fill::Fade });
        assert!(fade.px[0][3] < 0.01 && fade.px[5 * 14 + 4][3] > 0.4, "{:?} {:?}", fade.px[0], fade.px[5 * 14 + 4]);
        assert_eq!(apply(&im, &Op::Expand { amount: 0, fill: Fill::Clear }).w, 4);
        // trimming it away again gives the picture back
        let back = apply(&clear, &Op::Trim { threshold: 0.0, keep_center: false });
        assert_eq!((back.w, back.h), (4, 3));
        // a picture off its middle: trimmed evenly it keeps its middle (and the larger margin is partly kept)
        let mut off = Img::new(20, 10);
        off.px[2 * 20 + 3] = [1.0; 4];
        off.px[5 * 20 + 6] = [1.0; 4];
        let even = apply(&off, &Op::Trim { threshold: 0.0, keep_center: true });
        assert_eq!((even.w, even.h), (14, 6), "3 from each side and 2 from the top and the bottom");
        let tight = apply(&off, &Op::Trim { threshold: 0.0, keep_center: false });
        assert_eq!((tight.w, tight.h), (4, 4));
    }

    #[test]
    fn the_work_is_done_in_floating_point_and_only_the_saving_rounds() {
        // a ramp of 0.3 levels per pixel, stored as it would be in 8 bits (steps of one level every 3 or 4 pixels)
        let (w, h) = (600usize, 8usize);
        let truth = |x: usize| (20.0 + x as f32 * 0.3) / 255.0;
        let mut im = Img::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = (truth(x) * 255.0).round() / 255.0;
                im.px[y * w + x] = [v, v, v, 1.0];
            }
        }
        let out = apply(&im, &Op::deband_method(deband::Mode::Curve, 24.0, 4.0, 3));
        // the result is not rounded: it holds the ramp between the levels
        let off_grid = out.px.iter().filter(|p| ((p[0] * 255.0).fract() - 0.0).abs() > 0.1 && (p[0] * 255.0).fract() < 0.9).count();
        assert!(off_grid > w * h / 3, "{off_grid} values between levels");
        // saving with dither keeps the average of the ramp closer to the truth than plain rounding does
        let err = |bytes: &[u8]| (150..450).map(|x| (0..h).map(|y| bytes[(y * w + x) * 4] as f32).sum::<f32>() / h as f32 - truth(x) * 255.0).map(|d| d.abs()).sum::<f32>() / 300.0;
        let (plain, dithered) = (err(&to_rgba8_with(&out, false)), err(&to_rgba8_with(&out, true)));
        assert!(dithered < plain * 0.8 || dithered < 0.2, "plain {plain} dithered {dithered}");
        // and an untouched 8-bit picture is not changed by the dither
        let mut flat = Img::new(64, 64);
        for (i, p) in flat.px.iter_mut().enumerate() {
            let v = (i % 251) as f32 / 255.0;
            *p = [v * 0.6, v * 0.4, v * 0.2, 0.6];
        }
        let rgba = to_rgba8_with(&flat, false);
        let again = Img::from_straight_u8(64, 64, &rgba);
        assert_eq!(to_rgba8_with(&again, true), rgba);
    }

    #[test]
    fn a_dithered_slow_gradient_has_no_rings_of_clean_single_level_pixels() {
        // 4 levels over 400 px: plain dither leaves the pixels where the value is about whole all one level (a ring per level, the
        // band seen again); with triangular dither the spread around the true value is the same at every phase of a level
        let (w, h) = (400usize, 64usize);
        let truth = |x: usize| 20.0 + 4.0 * x as f32 / w as f32;
        let mut im = Img::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = truth(x) / 255.0;
                im.px[y * w + x] = [v, v, v, 1.0];
            }
        }
        let rgba = to_rgba8_with(&im, true);
        let (mut near_whole, mut near_half) = (vec![], vec![]);
        for x in 0..w {
            let f = truth(x).fract();
            let spread = ((0..h).map(|y| (rgba[(y * w + x) * 4] as f32 - truth(x)).powi(2)).sum::<f32>() / h as f32).sqrt();
            if !(0.08..=0.92).contains(&f) {
                near_whole.push(spread);
            } else if (0.42..=0.58).contains(&f) {
                near_half.push(spread);
            }
        }
        let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
        let (whole, half) = (mean(&near_whole), mean(&near_half));
        assert!(whole > 0.75 * half, "the spread where the value is whole ({whole}) against half way ({half})");
    }

    #[test]
    fn the_saved_file_shows_a_dark_soft_glow_without_bands_in_the_game() {
        // a grey that darkens toward the middle while it fades out (like a slider ball's shading): color and alpha are both smooth,
        // but what the game draws is their product, only 0 to 3 levels here, and rounding each one on its own leaves rings there
        let (w, h) = (400usize, 6usize);
        let mut im = Img::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let t = x as f32 / w as f32;
                let (c, a) = (0.02 + 0.2 * t, 0.01 + 0.05 * t);
                im.px[y * w + x] = [c * a, c * a, c * a, a];
            }
        }
        let rgba = to_rgba8_with(&im, true);
        // as the game blends it over black (straight alpha, rounded to the 8-bit screen)
        let shown = |x: usize, y: usize| ((rgba[(y * w + x) * 4] as u32 * rgba[(y * w + x) * 4 + 3] as u32 + 127) / 255) as f32;
        let mut worst = 0.0f32;
        for x0 in (0..w - 16).step_by(4) {
            let (mut got, mut want) = (0.0, 0.0);
            for x in x0..x0 + 16 {
                for y in 0..h {
                    got += shown(x, y);
                    want += im.px[y * w + x][0] * 255.0;
                }
            }
            worst = worst.max((got - want).abs() / (16 * h) as f32);
        }
        assert!(worst < 0.15, "the average of what is shown is {worst} levels off");
        // and a grey stays grey: no colored dither
        assert!(rgba.chunks_exact(4).all(|p| p[0] == p[1] && p[1] == p[2]));
    }
}
