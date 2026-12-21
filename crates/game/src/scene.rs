//! The gameplay scene: what an autoplayed osu!standard map looks like at map time `t`, with lazer's timings for
//! fade-in, hit animations, slider body snaking, ticks, ball, follow circle, repeat arrows.
//! Output is a flat draw list (sprites and slider bodies, in z order) that any renderer can consume.
use std::ops::Range;
use std::sync::Arc;

use engine::lazer;

use crate::beatmap::{Beatmap, HitObject, Kind, SliderData};
use crate::path::P;
use crate::skin::{Rect, Sheet, Skin};

/// View coordinates: the 512x384 playfield sits inside a 640x420 view (see `lazer::FIELD_OFF`).
#[derive(Clone, Copy, Debug, Default)]
pub struct SpriteDraw {
    pub pos: [f32; 2],
    /// Half the displayed size in view units.
    pub half: [f32; 2],
    pub rot: f32,
    pub alpha: f32,
    pub rect: [f32; 4], // x0, y0, x1, y1 in sheet pixels
    pub tint: Option<[f32; 3]>,
    pub additive: bool,
}

#[derive(Clone, Debug)]
pub struct SliderDraw {
    pub geom: usize,
    /// Segment range of the body to draw (snaking).
    pub from: usize,
    pub to: usize,
    /// The body's growing end: the last whole path point and the exact point the body reaches (a partial segment and a round
    /// cap are drawn there, so snaking is smooth however long the segments are).
    pub head: Option<(P, P, P)>,
    /// The same for the shrinking end behind the ball: the first whole path point and the exact point.
    pub tail: Option<(P, P, P)>,
    pub alpha: f32,
    pub border: [f32; 3],
    pub outer: [f32; 3],
    pub inner: [f32; 3],
    pub body_alpha: f32,
    pub border_portion: f32,
    pub shadow_portion: f32,
    /// Depth slot: smaller is in front.
    pub z: f32,
    pub z_range: f32,
}

#[derive(Clone, Debug)]
pub enum Op {
    Sprites(Range<usize>, bool),
    Slider(usize),
}

#[derive(Default)]
pub struct Frame {
    pub sprites: Vec<SpriteDraw>,
    pub sliders: Vec<SliderDraw>,
    pub ops: Vec<Op>,
    /// Scratch buffers reused across frames so `Scene::build` does zero heap allocations at 480 Hz.
    visible: Vec<usize>,
    approaches: Vec<usize>,
    fp_scratch: Vec<lazer::PointSprite>,
}

impl Frame {
    fn clear(&mut self) {
        self.sprites.clear();
        self.sliders.clear();
        self.ops.clear();
    }
    pub(crate) fn flush(&mut self, start: usize, _additive: bool) {
        // one run per stretch of equal blending
        let mut i = start;
        while i < self.sprites.len() {
            let add = self.sprites[i].additive;
            let mut j = i;
            while j < self.sprites.len() && self.sprites[j].additive == add {
                j += 1;
            }
            self.ops.push(Op::Sprites(i..j, add));
            i = j;
        }
    }
}

/// Static mesh of one slider's body: a triangle strip per path segment plus round caps, as a flat vertex list of
/// `(x, y, ox, oy)`: the position in view units and the offset from the path over the radius, whose length (taken per
/// pixel) is 0 on the path and 1 at the border, so strips and caps agree exactly where they meet.
pub struct SliderGeom {
    pub verts: Vec<[f32; 4]>,
    /// Per segment: vertex range of the quad.
    pub quads: Vec<Range<u32>>,
    /// Per path point: vertex range of its round cap (empty for the extra points on straight stretches).
    pub caps: Vec<Range<u32>>,
    /// The same ranges into a copy without the caps and strips that repeat an earlier one (`caps_first`) or a later one
    /// (`caps_last`); empty when that saves little. A body shown from its start (snaking in, or out from the far end) only
    /// needs the first of each, one shown to its end (snaking out from the start) only the last, so either draws the same
    /// body with far less overdraw. (A path that runs over itself thousands of times, as some Aspire maps do, otherwise
    /// fills the same pixels thousands of times a frame.)
    pub caps_first: Vec<Range<u32>>,
    pub caps_last: Vec<Range<u32>>,
    /// Per kept path point: how far along the slider's path it is (0 to 1, by the path's own distances, the ones the ball moves
    /// by), so the trimmed and growing ends stay on the ball.
    pub cum: Vec<f32>,
    /// The kept path points, as placed in the view.
    pub pts: Vec<P>,
    /// What is added to a point of the slider's path to place it in the view.
    pub origin: P,
    /// Per segment: its unit normal. Every segment of a straight stretch shares one, so the strips meet edge to edge with
    /// identical vertices (no cracks between them).
    pub norms: Vec<P>,
    pub radius: f32,
}

const CAP: usize = 48;

impl SliderGeom {
    /// The strip between two points: a double-sided quad whose third coordinate is the distance from the centre line.
    pub fn quad_verts(a: P, b: P, n: P, radius: f32, out: &mut Vec<[f32; 4]>) {
        let (nx, ny) = (n[0] * radius, n[1] * radius);
        let v = |p: P, off: f32| [p[0] + nx * off, p[1] + ny * off, off, 0.0];
        let tri = [(a, 1.0), (a, 0.0), (b, 1.0), (a, 0.0), (b, 0.0), (b, 1.0), (a, 0.0), (a, -1.0), (b, 0.0), (a, -1.0), (b, -1.0), (b, 0.0)];
        for (p, off) in tri {
            out.push(v(p, off));
        }
    }

    /// A round cap: a circumscribed polygon, so its flat sides sit exactly on the circle and meet the strips without notches.
    pub fn cap_verts(c: P, radius: f32, out: &mut Vec<[f32; 4]>) {
        let rim = radius / (std::f32::consts::PI / CAP as f32).cos();
        let half = std::f32::consts::PI / CAP as f32;
        for k in 0..CAP {
            let (a0, a1) = (k as f32 / CAP as f32 * std::f32::consts::TAU + half, (k + 1) as f32 / CAP as f32 * std::f32::consts::TAU + half);
            out.push([c[0], c[1], 0.0, 0.0]);
            // the offset is interpolated as a vector, so its length is the true distance from the centre everywhere in the
            // fan (a single interpolated distance reads too far along each flat side and leaves seams against the strips)
            for a in [a0, a1] {
                let (cs, sn) = (a.cos(), a.sin());
                out.push([c[0] + rim * cs, c[1] + rim * sn, rim / radius * cs, rim / radius * sn]);
            }
        }
    }

    /// The last kept point at or before `f` (0 to 1 along the path) and the exact point of the path there, found on the slider's
    /// own path the way the ball is (`len` is the slider's length), so the end of the body is where the ball is.
    pub fn point_at(&self, path: &crate::path::Path, len: f32, f: f32) -> (usize, P) {
        let n = self.pts.len();
        let i = self.cum.partition_point(|&c| c <= f).saturating_sub(1).min(n.saturating_sub(1));
        let p = path.at(f * len).0;
        (i, [p[0] + self.origin[0], p[1] + self.origin[1]])
    }
}

fn build_geom(path: &crate::path::Path, origin: P, radius: f32) -> SliderGeom {
    // a slider of one point (no length, no control points) is a body of one point
    // Every point of the path goes into the mesh. (Leaving points out, by their spacing or by how far they are off a straight
    // line, moved the drawn border by up to a tenth of a pixel or, on paths that zig-zag in short steps, lost turns and length.)
    let (orig, dist) = if path.pts.len() < 2 { (vec![path.pts[0], path.pts[0]], vec![0.0, 0.0]) } else { (path.pts.clone(), path.dist.clone()) };
    // one strip per straight stretch, as in the game: the exact ends of a growing or shrinking body are drawn separately, so no
    // extra points (and no seams between many small strips) are needed
    let keep: Vec<(P, bool)> = orig.iter().map(|p| (*p, true)).collect();
    let norms: Vec<P> = orig
        .windows(2)
        .map(|w2| {
            let (dx, dy) = (w2[1][0] - w2[0][0], w2[1][1] - w2[0][1]);
            let l = dx.hypot(dy);
            if l > 1e-6 { [-dy / l, dx / l] } else { [0.0, 1.0] }
        })
        .collect();
    // where each point is along the path, by the path's own distances (what the ball goes by)
    let total = dist.last().copied().unwrap_or(1.0).max(1e-6);
    let cum: Vec<f32> = dist.iter().map(|d| d / total).collect();
    let w = |p: P| [p[0] + origin[0], p[1] + origin[1]];
    let placed: Vec<P> = keep.iter().map(|(p, _)| w(*p)).collect();
    let mut g = SliderGeom { verts: vec![], quads: vec![], caps: vec![], caps_first: vec![], caps_last: vec![], cum, pts: placed.clone(), origin, norms: norms.clone(), radius };
    let all = vec![true; keep.len()];
    g.caps = emit_body(&mut g, &placed, &keep, &all, &all, true);
    // (the copies only pay off for long paths)
    if keep.len() > 64 {
        let full = g.verts.len();
        for first in [true, false] {
            let (cap_on, quad_on) = unrepeated(&placed, first);
            if cap_on.iter().chain(&quad_on).filter(|k| !**k).count() * 4 < keep.len() * 2 {
                continue;
            }
            let before = g.verts.len();
            let ranges = emit_body(&mut g, &placed, &keep, &cap_on, &quad_on, false);
            if (g.verts.len() - before) * 4 < full * 3 {
                if first { g.caps_first = ranges } else { g.caps_last = ranges }
            } else {
                g.verts.truncate(before);
            }
        }
    }
    g
}

/// Which caps and strips are not an exact repeat (the same coordinates, bit for bit) of one before them (`first`) or after them.
/// Only exact repeats are left out, so the body covers exactly the same pixels; a path that runs over itself does repeat exactly,
/// because its pieces come from the same control points.
fn unrepeated(placed: &[P], first: bool) -> (Vec<bool>, Vec<bool>) {
    let q = |p: P| (p[0].to_bits(), p[1].to_bits());
    let n = placed.len();
    let (mut cap_on, mut quad_on) = (vec![false; n], vec![false; n.saturating_sub(1)]);
    let (mut caps, mut quads) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    let order: Vec<usize> = if first { (0..n).collect() } else { (0..n).rev().collect() };
    for i in order {
        cap_on[i] = caps.insert(q(placed[i]));
        if i + 1 < n {
            let (a, b) = (q(placed[i]), q(placed[i + 1]));
            quad_on[i] = quads.insert(if a <= b { (a, b) } else { (b, a) });
        }
    }
    (cap_on, quad_on)
}

/// Appends the body's caps and strips (those switched on) to `g.verts`; returns each point's cap range. With `record` the strips'
/// ranges go into `g.quads` too.
fn emit_body(g: &mut SliderGeom, placed: &[P], keep: &[(P, bool)], cap_on: &[bool], quad_on: &[bool], record: bool) -> Vec<Range<u32>> {
    let mut caps = Vec::with_capacity(keep.len());
    for (i, (_, is_orig)) in keep.iter().enumerate() {
        let s = g.verts.len() as u32;
        if *is_orig && cap_on[i] {
            SliderGeom::cap_verts(placed[i], g.radius, &mut g.verts);
        }
        caps.push(s..g.verts.len() as u32);
        if i + 1 < keep.len() {
            let s = g.verts.len() as u32;
            if quad_on[i] {
                SliderGeom::quad_verts(placed[i], placed[i + 1], g.norms[i], g.radius, &mut g.verts);
            }
            if record {
                g.quads.push(s..g.verts.len() as u32);
            }
        }
    }
    caps
}

pub(crate) fn ease_out_quad(t: f32) -> f32 {
    1.0 - (1.0 - t) * (1.0 - t)
}
pub(crate) fn ease_out_quint(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(5)
}
pub(crate) fn elastic_half(t: f32) -> f32 {
    if t <= 0.0 || t >= 1.0 {
        return t.clamp(0.0, 1.0);
    }
    2f32.powf(-10.0 * t) * ((0.5 * t - 0.075) * std::f32::consts::TAU / 0.3).sin() + 1.0
}
pub(crate) fn frac(t: f32, a: f32, b: f32) -> f32 {
    ((t - a) / (b - a).max(1e-6)).clamp(0.0, 1.0)
}

/// What the follow-point layer needs from the animation frames.
pub struct FollowFrames {
    pub rects: Vec<Option<Rect>>,
    pub fps: f32,
    pub ratio: f32,
    pub ini_set: bool,
    pub additive: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JudgeKind {
    Hit300,
    Hit100,
    Hit50,
    Miss,
}

#[derive(Clone, Copy)]
struct JudgeEvent {
    time: f32,
    pos: P,
    kind: JudgeKind,
    combo: u32,
    score: u64,
    acc_x100: u32, // accuracy in hundredths of a percent (10000 = 100.00%)
    hp: f32,
}

pub struct Scene {
    pub argon: bool,
    /// Size of the cursor and its trail, 1 = the skin's own size.
    pub cursor_scale: f32,
    /// The cursor and its trail are drawn (they can be hidden to watch the followpoints alone).
    pub show_cursor: bool,
    /// Draw judgements (300/100/50/miss) and HUD (combo, score, accuracy, health bar).
    pub show_hud: bool,
    /// Visible viewport edges in 640x480 view units `[left, top, right, bottom]` so HUD anchors flush to the screen edges on any aspect ratio.
    pub view_bounds: [f32; 4],
    /// Simulate periodic 100s, 50s, and misses with combo breaks and HP drops so all judgement sprites can be inspected.
    pub imperfect: bool,
    /// The glow that flashes around a hit circle (off unless asked for).
    pub hit_lighting: bool,
    /// lazer's "snaking in" and "snaking out" slider settings (both on by default).
    pub snake_in: bool,
    pub snake_out: bool,
    /// Hidden mod preview: hides approach circles (after object 0) and fades hit circles out early.
    pub hidden: bool,
    pub map: Arc<Beatmap>,
    pub skin: Arc<Skin>,
    pub sheet: Arc<Sheet>,
    pub geoms: Vec<Option<SliderGeom>>,
    pub colors: Vec<[f32; 3]>,
    /// How the cursor grows while the autoplay holds a key (see `press_timeline`), as (start, from, to) of a 100 ms ease-out.
    pub presses: Vec<(f32, f32, f32)>,
    /// Whether the colours are the map's own (picked with the combo offsets) rather than the skin's.
    pub map_colours: bool,
    pub follow: Option<FollowFrames>,
    pub(crate) scale: f32,
    pub(crate) preempt: f32,
    pub(crate) fade_in: f32,
    pub(crate) overlap: f32,
    pub(crate) overlay_above: bool,
    pub(crate) ball_tint: bool,
    /// The reverse arrow is the legacy default skin's (LegacyReverseArrow then turns it black on a light combo color).
    arrow_default: bool,
    /// Cached skin.ini values so `Scene::build` never re-parses strings or hashes keys at 480 Hz.
    anim_fps: f32,
    skin_version: f32,
    cursor_rotate: bool,
    /// Running maximum of `objects[0..=i].end_time`, so `partition_point` never skips overlapping 2B/Aspire objects.
    prefix_max_end: Vec<f32>,
    /// (time, position, linear_hold, cumulative_distance) keyframes of osu!lazer's `OsuAutoGenerator` cursor movement.
    cursor_keys: Vec<(f32, P, bool, f32)>,
    /// Precomputed judgement + HUD timeline (rebuilt only on map load or `imperfect` toggle; zero per-frame allocations).
    judges: Vec<JudgeEvent>,
    score_overlap: f32,
    combo_overlap: f32,
}
const OFF: P = lazer::FIELD_OFF;
pub(crate) const OFF_X: f32 = lazer::FIELD_OFF[0];
pub(crate) const OFF_Y: f32 = lazer::FIELD_OFF[1];

fn dark(c: [f32; 3], a: f32) -> [f32; 3] {
    [c[0] / (1.0 + a), c[1] / (1.0 + a), c[2] / (1.0 + a)]
}
fn lighten(c: [f32; 3], a: f32) -> [f32; 3] {
    let a = a * 0.5;
    [(c[0] * (1.0 + 0.5 * a) + a).min(1.0), (c[1] * (1.0 + 0.5 * a) + a).min(1.0), (c[2] * (1.0 + 0.5 * a) + a).min(1.0)]
}

impl Scene {
    pub fn new(map: Arc<Beatmap>, skin: Arc<Skin>, sheet: Arc<Sheet>, follow: Option<FollowFrames>) -> Scene {
        let scale = lazer::circle_scale(map.cs);
        let preempt = lazer::time_preempt(map.ar);
        let argon = matches!(skin.style, crate::skin::Style::Argon { .. });
        let mut colors: Vec<[f32; 3]> = if !map.combo_colors.is_empty() { map.combo_colors.clone() } else { skin.combo_colors() };
        if colors.is_empty() {
            colors = if argon { crate::argon::COMBO.to_vec() } else { vec![[255.0, 192.0, 0.0], [0.0, 202.0, 0.0], [18.0, 124.0, 255.0], [242.0, 24.0, 57.0]] };
        }
        let map_colours = !map.combo_colors.is_empty();
        let presses = press_timeline(&map);
        let colors = colors.iter().map(|c| [c[0] / 255.0, c[1] / 255.0, c[2] / 255.0]).collect();
        let radius = if argon { crate::argon::OUTER_GRADIENT * 0.5 * scale } else { 64.0 * scale };
        let geoms = map
            .objects
            .iter()
            .map(|o| match &o.kind {
                Kind::Slider(s) => {
                    let p = map.stacked(o);
                    Some(build_geom(&s.path, [p[0] + OFF[0], p[1] + OFF[1]], radius))
                }
                _ => None,
            })
            .collect();
        let overlap = crate::skin::hitcircle_overlap(&skin);
        let overlay_above = skin.flag("hitcircleoverlayabovenumber", "hitcircleoverlayabovenumer", true);
        let ball_tint = skin.flag("allowsliderballtint", "allowsliderballtint", false);
        let anim_fps = skin.ini.get("general", "animationframerate").and_then(|s| s.parse().ok()).unwrap_or(60.0);
        let skin_version = skin.version();
        let cursor_rotate = skin.flag("cursorrotate", "cursorrotate", true);
        let arrow_default = match (skin.find("reversearrow"), crate::lazer_legacy::legacy_default_skin_dir()) {
            (Some((p, _)), Some(d)) => p.starts_with(d),
            _ => false,
        };
        let mut max_end = f32::NEG_INFINITY;
        let prefix_max_end: Vec<f32> = map
            .objects
            .iter()
            .map(|o| {
                max_end = max_end.max(o.end_time);
                max_end
            })
            .collect();
        let score_overlap = skin.ini.get("fonts", "scoreoverlap").and_then(|s| s.parse().ok()).unwrap_or(0.0);
        let combo_overlap = skin.ini.get("fonts", "combooverlap").and_then(|s| s.parse().ok()).unwrap_or(0.0);
        let judges = build_judges(&map, false);
        let mut s = Scene {
            argon,
            cursor_scale: 1.0,
            show_cursor: true,
            show_hud: true,
            view_bounds: [0.0, 0.0, 640.0, 480.0],
            imperfect: false,
            hit_lighting: false,
            snake_in: true,
            snake_out: true,
            hidden: false,
            map,
            skin,
            sheet,
            geoms,
            colors,
            presses,
            map_colours,
            follow,
            scale,
            preempt,
            fade_in: 400.0 * (preempt / 450.0).min(1.0),
            overlap,
            overlay_above,
            ball_tint,
            arrow_default,
            anim_fps,
            skin_version,
            cursor_rotate,
            prefix_max_end,
            cursor_keys: Vec::new(),
            judges,
            score_overlap,
            combo_overlap,
        };
        s.cursor_keys = s.build_cursor_keys();
        s
    }
    /// Refresh skin.ini-derived state (combo colors, flags, overlap, anim fps) and sheet in place for live overlay updates.
    pub fn refresh_skin(&mut self, skin: Arc<Skin>, sheet: Arc<Sheet>) {
        let argon = matches!(skin.style, crate::skin::Style::Argon { .. });
        let mut colors: Vec<[f32; 3]> = if self.map_colours && !self.map.combo_colors.is_empty() { self.map.combo_colors.clone() } else { skin.combo_colors() };
        if colors.is_empty() {
            colors = if argon { crate::argon::COMBO.to_vec() } else { vec![[255.0, 192.0, 0.0], [0.0, 202.0, 0.0], [18.0, 124.0, 255.0], [242.0, 24.0, 57.0]] };
        }
        self.argon = argon;
        self.colors = colors.iter().map(|c| [c[0] / 255.0, c[1] / 255.0, c[2] / 255.0]).collect();
        self.overlap = crate::skin::hitcircle_overlap(&skin);
        self.overlay_above = skin.flag("hitcircleoverlayabovenumber", "hitcircleoverlayabovenumer", true);
        self.ball_tint = skin.flag("allowsliderballtint", "allowsliderballtint", false);
        self.anim_fps = skin.ini.get("general", "animationframerate").and_then(|s| s.parse().ok()).unwrap_or(60.0);
        self.skin_version = skin.version();
        self.cursor_rotate = skin.flag("cursorrotate", "cursorrotate", true);
        self.score_overlap = skin.ini.get("fonts", "scoreoverlap").and_then(|s| s.parse().ok()).unwrap_or(0.0);
        self.combo_overlap = skin.ini.get("fonts", "combooverlap").and_then(|s| s.parse().ok()).unwrap_or(0.0);
        self.skin = skin;
        self.sheet = sheet;
    }

    /// Toggle simulated imperfect play (periodic 100s, 50s, and misses with combo breaks and HP drops).
    pub fn set_imperfect(&mut self, imperfect: bool) {
        if self.imperfect != imperfect {
            self.imperfect = imperfect;
            self.judges = build_judges(&self.map, imperfect);
        }
    }
    /// Port of osu!lazer's `OsuAutoGenerator` cursor path:
    /// starts at (256, 500), waits until `start_time - max(0, preempt - 100)` (100 ms reaction time),
    /// then moves to the next object with `Easing.Out` (fast snap-out, settling on the target).
    fn build_cursor_keys(&self) -> Vec<(f32, P, bool, f32)> {
        let mut k: Vec<(f32, P, bool, f32)> = Vec::new();
        let Some(first) = self.map.objects.first() else { return k };
        let reaction = 100.0f32;
        let move_window = (self.preempt - reaction).max(0.0);
        let mut last_t = first.time - 1500.0;
        let mut last_p: P = [256.0, 500.0];
        let mut cum = 0.0f32;
        k.push((last_t, last_p, true, cum));

        for o in &self.map.objects {
            let target_p = if matches!(o.kind, Kind::Spinner) {
                let a = self.spinner_info(o).cursor_angle(o.time);
                [256.0 + 50.0 * a.cos(), 192.0 + 50.0 * a.sin()]
            } else {
                self.map.stacked(o)
            };
            let wait_t = o.time - move_window;
            if wait_t > last_t {
                k.push((wait_t, last_p, true, cum));
                last_t = wait_t;
            }
            if o.time >= last_t {
                cum += ((target_p[0] - last_p[0]).powi(2) + (target_p[1] - last_p[1]).powi(2)).sqrt();
                k.push((o.time, target_p, false, cum));
                last_t = o.time;
                last_p = target_p;
            }
            match &o.kind {
                Kind::Slider(s) => {
                    let e = o.end_pos();
                    let p = self.map.stacked(o);
                    let off = [p[0] - o.pos[0], p[1] - o.pos[1]];
                    last_p = [e[0] + off[0], e[1] + off[1]];
                    last_t = o.end_time;
                    cum += s.length * s.slides as f32;
                    k.push((last_t, last_p, true, cum));
                }
                Kind::Spinner => {
                    let sp = self.spinner_info(o);
                    let a0 = sp.cursor_angle(o.time);
                    let a1 = sp.cursor_angle(o.end_time);
                    last_p = [256.0 + 50.0 * a1.cos(), 192.0 + 50.0 * a1.sin()];
                    last_t = o.end_time;
                    cum += 50.0 * (a1 - a0).abs();
                    k.push((last_t, last_p, true, cum));
                }
                Kind::Circle => {}
            }
        }
        k
    }

    /// Cumulative distance the autoplay cursor has traveled up to `t`, used to anchor continuous trail dots in world space so they
    /// stay fixed while fading instead of crawling forward with the cursor on every frame.
    fn cursor_dist_at(&self, t: f32) -> f32 {
        let k = &self.cursor_keys;
        if k.is_empty() {
            return 0.0;
        }
        let i = k.partition_point(|&(kt, ..)| kt <= t);
        if i == 0 {
            return k[0].3;
        }
        if i >= k.len() {
            return k[k.len() - 1].3;
        }
        let ((t0, _, _, d0), (t1, _, hold, d1)) = (k[i - 1], k[i]);
        let u = frac(t, t0, t1);
        let u = if hold { u } else { ease_out_quad(u) };
        d0 + (d1 - d0) * u
    }

    /// lazer's CursorTrail: dots laid along the path the cursor took, one every `interval` units of distance, each fading
    /// for `life` ms as (1 - age / life)^exponent. With `avoid_near` nothing is drawn within one interval of the cursor.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn trail(&self, out: &mut Frame, t: f32, name: &str, additive: bool, tint: Option<[f32; 3]>, scale: f32, alpha: f32, exponent: f32, life: f32, interval: f32, avoid_near: bool, legacy: bool) {
        if self.sheet.get(name).is_none() {
            return;
        }
        let interval = interval.max(0.2);
        let rot_now = if legacy { self.cursor_rotation(t) } else { 0.0 };
        let mut prev = self.cursor_at(t);
        // Seed `acc` from cumulative world path distance so dots stay locked to fixed world positions instead of sliding with `t`.
        let mut acc = interval - (self.cursor_dist_at(t).rem_euclid(interval));
        let mut from_cursor = 0.0f32;
        let mut emitted = 0;
        let mut age = 1.0f32;
        while age <= life && emitted < 6000 {
            let p = self.cursor_at(t - age);
            let step = ((p[0] - prev[0]).powi(2) + (p[1] - prev[1]).powi(2)).sqrt();
            let mut need = interval - acc;
            let mut walked = 0.0;
            let mut placed = false;
            while step - walked >= need && emitted < 6000 {
                placed = true;
                walked += need;
                need = interval;
                let u = if step > 0.0 { walked / step } else { 1.0 };
                let q = [prev[0] + (p[0] - prev[0]) * u, prev[1] + (p[1] - prev[1]) * u];
                if !avoid_near || from_cursor + walked >= interval {
                    emitted += 1;
                    let a = alpha * (1.0 - (age - 1.0 + u) / life).max(0.0).powf(exponent);
                    // a part is made at the size the cursor has then (NewPartScale), and all of them turn with the cursor now (PartRotation)
                    let (sc, rot) = if legacy { (scale * self.cursor_expand(t - age), rot_now) } else { (scale, 0.0) };
                    if additive {
                        self.sprite_add(out, name, q, sc, rot, a, tint);
                    } else {
                        self.sprite(out, name, 0, q, sc, rot, a, tint);
                    }
                }
            }
            // the distance since the last part: what is left of this step after the last one, or, when none fell in it, all of it so far
            acc = if placed { step - walked } else { acc + step };
            from_cursor += step;
            prev = p;
            age += 1.0;
        }
    }

    fn cursor_at(&self, t: f32) -> P {
        // objects are sorted by time: only the last few starting before `t` can still be active
        let objs = &self.map.objects;
        let hi = objs.partition_point(|o| o.time <= t);
        for o in &objs[hi.saturating_sub(4)..hi] {
            if t > o.end_time {
                continue;
            }
            match &o.kind {
                // spinning: a circle of radius 50 around the playfield center
                Kind::Spinner => {
                    let a = self.spinner_info(o).cursor_angle(t);
                    return [256.0 + 50.0 * a.cos(), 192.0 + 50.0 * a.sin()];
                }
                // while a slider is being followed the cursor rides the ball
                Kind::Slider(s) => return self.slider_ball(o, s, t).0,
                Kind::Circle => {}
            }
        }
        let k = &self.cursor_keys;
        if k.is_empty() {
            return [256.0, 192.0];
        }
        let i = k.partition_point(|&(kt, ..)| kt <= t);
        if i == 0 {
            return k[0].1;
        }
        if i >= k.len() {
            return k[k.len() - 1].1;
        }
        let ((t0, a, _, _), (t1, b, hold, _)) = (k[i - 1], k[i]);
        let u = frac(t, t0, t1);
        // osu!lazer `Easing.Out` (OutQuad): fast initial snap towards the next hit object
        let u = if hold { u } else { ease_out_quad(u) };
        [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u]
    }

    /// Ball position (playfield coordinates) and heading at time `t`.
    fn slider_ball(&self, o: &HitObject, s: &SliderData, t: f32) -> (P, P, u32) {
        let progress = ((t - o.time) / (s.span_duration * s.slides as f32)).clamp(0.0, 1.0) * s.slides as f32;
        let span = (progress.floor() as u32).min(s.slides - 1);
        let mut f = progress - span as f32;
        if span % 2 == 1 {
            f = 1.0 - f;
        }
        let (p, dir) = s.path.at(f * s.length);
        let dir = if span % 2 == 1 { [-dir[0], -dir[1]] } else { dir };
        let base = self.map.stacked(o);
        let p0 = s.path.pts[0];
        ([base[0] + p[0] - p0[0], base[1] + p[1] - p0[1]], dir, span)
    }

    pub(crate) fn slider_ball_pub(&self, o: &HitObject, s: &SliderData, t: f32) -> (P, P, u32) {
        self.slider_ball(o, s, t)
    }

    pub(crate) fn sprite_add(&self, out: &mut Frame, name: &str, pos: P, scale: f32, rot: f32, alpha: f32, tint: Option<[f32; 3]>) {
        let n = out.sprites.len();
        self.sprite(out, name, 0, pos, scale, rot, alpha, tint);
        if out.sprites.len() > n {
            out.sprites[n].additive = true;
        }
    }

    pub(crate) fn sprite(&self, out: &mut Frame, name: &str, frame: usize, pos: P, scale: f32, rot: f32, alpha: f32, tint: Option<[f32; 3]>) {
        let Some(e) = self.sheet.get(name) else { return };
        let r = e.frames[frame.min(e.frames.len() - 1)];
        let (hw, hh) = (r.w as f32 / e.ratio * scale * 0.5, r.h as f32 / e.ratio * scale * 0.5);
        out.sprites.push(SpriteDraw { pos: [pos[0] + OFF[0], pos[1] + OFF[1]], half: [hw, hh], rot, alpha, rect: [r.x as f32, r.y as f32, (r.x + r.w) as f32, (r.y + r.h) as f32], tint, additive: false });
    }

    /// Like `sprite`, but `pos` is already in 640x480 view coordinates (does not add playfield `OFF`).
    fn sprite_view(&self, out: &mut Frame, name: &str, frame: usize, pos: P, scale: f32, rot: f32, alpha: f32, tint: Option<[f32; 3]>) {
        let Some(e) = self.sheet.get(name) else { return };
        let r = e.frames[frame.min(e.frames.len() - 1)];
        let (hw, hh) = (r.w as f32 / e.ratio * scale * 0.5, r.h as f32 / e.ratio * scale * 0.5);
        out.sprites.push(SpriteDraw { pos, half: [hw, hh], rot, alpha, rect: [r.x as f32, r.y as f32, (r.x + r.w) as f32, (r.y + r.h) as f32], tint, additive: false });
    }

    /// The colour of an object's combo, as osu!lazer picks it: the colours of the map itself go by `ComboIndexWithOffsets` (the map's
    /// beatmap skin), those of the skin by `ComboIndex`, which counts the first combo as 1 (so the first combo is the skin's second colour).
    pub(crate) fn combo_colour(&self, o: &HitObject) -> [f32; 3] {
        let i = if self.map_colours { o.combo_index_offsets } else { o.combo_index };
        self.colors[i % self.colors.len()]
    }

    /// The expansion of the legacy cursor at `t`.
    pub(crate) fn cursor_expand(&self, t: f32) -> f32 {
        expand_at(&self.presses, t)
    }

    /// The rotation of the legacy cursor at `t`, in radians: it turns once every 10 s (LegacyCursor.REVOLUTION_DURATION) unless
    /// the skin says CursorRotate: 0.
    pub(crate) fn cursor_rotation(&self, t: f32) -> f32 {
        if self.cursor_rotate {
            (t / 10000.0).rem_euclid(1.0) * std::f32::consts::TAU
        } else {
            0.0
        }
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.sheet.get(name).is_some()
    }

    pub(crate) fn number(&self, out: &mut Frame, n: u32, pos: P, scale: f32, alpha: f32) {
        const NUM_KEYS: [&str; 10] = ["num0", "num1", "num2", "num3", "num4", "num5", "num6", "num7", "num8", "num9"];
        let mut buf = [0usize; 10];
        let mut len = 0usize;
        let mut v = n;
        loop {
            buf[len] = (v % 10) as usize;
            len += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        buf[..len].reverse();
        let size = |d: usize| self.sheet.get(NUM_KEYS[d]).map(|e| (e.frames[0].w as f32 / e.ratio, e.frames[0].h as f32 / e.ratio));
        let sc = if self.argon { scale } else { scale * 0.8 };
        let mut total = 0.0;
        for &d in &buf[..len] {
            if let Some((w, _)) = size(d) {
                total += w - self.overlap;
            }
        }
        total += self.overlap;
        let mut x = -total * 0.5 * sc;
        for &d in &buf[..len] {
            let Some((w, _)) = size(d) else { continue };
            let cx = x + w * 0.5 * sc;
            self.sprite(out, NUM_KEYS[d], 0, [pos[0] + cx, pos[1]], sc, 0.0, alpha, None);
            x += (w - self.overlap) * sc;
        }
    }

    /// A circle (head of a circle or slider): body, number, overlay.
    #[allow(clippy::too_many_arguments)]
    fn circle(&self, out: &mut Frame, o: &HitObject, base: &str, pos: P, t: f32, appear: f32, hit_at: Option<f32>, show_number: bool) {
        self.circle_with(out, o, base, pos, t, appear, hit_at, show_number, |_| {});
    }

    /// `circle`, with `between` drawn over the circle's body and under its overlay layer (the overlay and the number): lazer's
    /// LegacySliderHeadHitCircle lifts that layer into the slider's OverlayElementContainer, on top of the reverse arrows there.
    #[allow(clippy::too_many_arguments)]
    fn circle_with(&self, out: &mut Frame, o: &HitObject, base: &str, pos: P, t: f32, appear: f32, hit_at: Option<f32>, show_number: bool, between: impl FnOnce(&mut Frame)) {
        let col = self.combo_colour(o);
        let name = if self.has(base) { base } else { "hitcircle" };
        let own_overlay = match name {
            "sliderstartcircle" => "sliderstartcircleoverlay",
            "sliderendcircle" => "sliderendcircleoverlay",
            _ => "hitcircleoverlay",
        };
        let overlay = if self.has(own_overlay) { own_overlay } else if name == base { "hitcircleoverlay" } else { own_overlay };
        let mut alpha = if self.hidden {
            let fi = self.preempt * 0.4;
            let fo = self.preempt * 0.3;
            frac(t, appear, appear + fi) * (1.0 - frac(t, appear + fi, appear + fi + fo))
        } else {
            frac(t, appear, appear + self.fade_in)
        };
        let mut sc = self.scale;
        let mut num_alpha = 1.0;
        let mut num_scale = 1.0;
        if let Some(h) = hit_at {
            if t >= h {
                if self.hidden {
                    between(out);
                    return;
                }
                let u = frac(t, h, h + 240.0);
                alpha = 1.0 - u;
                sc *= 1.0 + 0.4 * ease_out_quad(u);
                if self.skin_version > 1.0 {
                    num_alpha = 1.0 - frac(t, h, h + 60.0);
                } else {
                    num_alpha = 1.0 - u;
                    num_scale = 1.0 + 0.4 * ease_out_quad(u);
                }
            }
        }
        if alpha <= 0.0 {
            between(out);
            return;
        }
        self.sprite(out, name, 0, pos, sc, 0.0, alpha, Some(col));
        between(out);
        if !self.overlay_above {
            self.sprite(out, overlay, 0, pos, sc, 0.0, alpha, None);
        }
        if show_number {
            self.number(out, o.number, pos, self.scale * num_scale, alpha.min(num_alpha));
        }
        if self.overlay_above {
            self.sprite(out, overlay, 0, pos, sc, 0.0, alpha, None);
        }
    }

    /// How long ago the last slider tick or repeat was hit, if that was within `within` ms (they drive the follow circle's pulse).
    pub(crate) fn last_pulse(&self, o: &HitObject, s: &SliderData, t: f32, within: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        let mut consider = |tt: f32| {
            let dt = t - tt;
            if dt >= 0.0 && dt < within && best.is_none_or(|b| dt < b) {
                best = Some(dt);
            }
        };
        for span in 0..s.slides {
            let span_start = o.time + span as f32 * s.span_duration;
            for &tick in &s.ticks {
                consider(span_start + tick * s.span_duration);
            }
            if span >= 1 {
                consider(span_start);
            }
        }
        best
    }

    fn approach(&self, out: &mut Frame, o: &HitObject, pos: P, t: f32, appear: f32) {
        if t >= o.time + 50.0 || t < appear || !self.has("approachcircle") {
            return;
        }
        let col = self.combo_colour(o);
        let mut a = 0.9 * frac(t, appear, appear + (self.fade_in * 2.0).min(self.preempt));
        if t > o.time {
            a *= 1.0 - frac(t, o.time, o.time + 50.0);
        }
        let k = 1.0 + 3.0 * (1.0 - frac(t, appear, o.time));
        self.sprite(out, "approachcircle", 0, pos, self.scale * k, 0.0, a, Some(col));
    }


    fn anim_fps(&self) -> f32 {
        self.anim_fps
    }

    pub fn build(&self, t: f32, out: &mut Frame) {
        out.clear();
        let map = &*self.map;
        let first_visible = self.prefix_max_end.partition_point(|&e| e + 1000.0 < t);
        let mut visible = std::mem::take(&mut out.visible);
        visible.clear();
        for i in first_visible..map.objects.len() {
            let o = &map.objects[i];
            if o.time - self.preempt > t {
                break;
            }
            if o.end_time + 1000.0 >= t {
                visible.push(i);
            }
        }

        // follow points under everything
        if let Some(f) = &self.follow {
            let start = out.sprites.len();
            let mut scratch = std::mem::take(&mut out.fp_scratch);
            for i in first_visible.saturating_sub(1)..map.objects.len().saturating_sub(1) {
                let (a, b) = (&map.objects[i], &map.objects[i + 1]);
                if b.time - 2000.0 > t {
                    break;
                }
                if b.new_combo || matches!(a.kind, Kind::Spinner) || matches!(b.kind, Kind::Spinner) || t > b.time + lazer::FADE + 50.0 {
                    continue;
                }
                let (pa, pb) = (a.end_pos(), map.stacked(b));
                let sa = map.stacked(a);
                let ea = [pa[0] + sa[0] - a.pos[0], pa[1] + sa[1] - a.pos[1]];
                scratch.clear();
                lazer::follow_points([ea[0] + OFF[0], ea[1] + OFF[1]], [pb[0] + OFF[0], pb[1] + OFF[1]], a.end_time, b.time, t, map.ar, map.cs, true, &mut scratch);
                for q in &scratch {
                    let n = f.rects.len();
                    if n == 0 {
                        continue;
                    }
                    let fi = lazer::frame_index(n, f.fps, f.ini_set, q.tt);
                    let Some(r) = f.rects[fi] else { continue };
                    let k = q.sc / f.ratio;
                    out.sprites.push(SpriteDraw {
                        pos: q.pos,
                        half: [r.w as f32 * k * 0.5, r.h as f32 * k * 0.5],
                        rot: q.rot_deg.to_radians(),
                        alpha: q.alpha,
                        rect: [r.x as f32, r.y as f32, (r.x + r.w) as f32, (r.y + r.h) as f32],
                        tint: None,
                        additive: f.additive,
                    });
                }
            }
            out.fp_scratch = scratch;
            out.flush(start, false);
        }

        let slot_step = 1.0 / (visible.len() as f32 + 2.0);
        let mut approaches = std::mem::take(&mut out.approaches);
        approaches.clear();
        for (rank, &i) in visible.iter().enumerate().rev() {
            let o = &map.objects[i];
            let appear = o.time - self.preempt;
            let p = map.stacked(o);
            match &o.kind {
                Kind::Circle => {
                    if t > o.time + 900.0 {
                        continue;
                    }
                    let start = out.sprites.len();
                    if self.argon {
                        self.argon_circle(out, o, p, t, appear, o.time, true);
                    } else {
                        self.circle(out, o, "hitcircle", p, t, appear, Some(o.time), true);
                    }
                    out.flush(start, false);
                    approaches.push(i);
                }
                Kind::Slider(s) => {
                    let end = o.end_time;
                    if t > end + 900.0 {
                        continue;
                    }
                    let mut a = if self.hidden {
                        let fi = self.preempt * 0.4;
                        let fade_in = frac(t, appear, appear + fi);
                        let fade_out = 1.0 - frac(t, appear + fi, end.max(appear + fi + 1.0));
                        fade_in * fade_out
                    } else {
                        let mut v = frac(t, appear, appear + self.fade_in);
                        if t > end {
                            v *= 1.0 - frac(t, end, end + 240.0);
                        }
                        v
                    };
                    // body, snaking in then out on the final span
                    if let Some(g) = &self.geoms[i] {
                        let nseg = g.quads.len();
                        let snake_in = if self.snake_in { frac(t, appear, appear + self.preempt / 3.0) } else { 1.0 };
                        let mut from = 0usize;
                        let mut to = nseg;
                        let mut head = None;
                        let mut tail = None;
                        if snake_in < 1.0 {
                            let (i, exact) = g.point_at(&s.path, s.length, snake_in);
                            to = i;
                            head = Some((g.pts[i], exact, g.norms[i.min(g.norms.len() - 1)]));
                        }
                        if t >= o.time {
                            to = nseg;
                            let total = s.span_duration * s.slides as f32;
                            let prog = ((t - o.time) / total).clamp(0.0, 1.0) * s.slides as f32;
                            if self.snake_out && prog >= (s.slides - 1) as f32 {
                                // the last span: the body shrinks away behind the ball (from the start when it runs forwards,
                                // from the far end when it runs back)
                                let along = (prog - (s.slides - 1) as f32).clamp(0.0, 1.0);
                                if s.slides % 2 == 1 {
                                    let (j, exact) = g.point_at(&s.path, s.length, along);
                                    from = (j + 1).min(nseg);
                                    tail = Some((g.pts[from], exact, g.norms[j.min(g.norms.len() - 1)]));
                                } else {
                                    let (j, exact) = g.point_at(&s.path, s.length, 1.0 - along);
                                    to = j;
                                    head = Some((g.pts[j], exact, g.norms[j.min(g.norms.len() - 1)]));
                                }
                            }
                        }
                        // After the end: a body that has been snaking out fades over 40 ms (lazer: Body.FadeOut(40), measured linear)
                        // on top of the slider's own 240 ms fade; otherwise the full body fades over 240 ms.
                        if !self.hidden && t > end {
                            let whole = frac(t, appear, appear + self.fade_in) * (1.0 - frac(t, end, end + 240.0));
                            a = if self.snake_out { whole * (1.0 - frac(t, end, end + 40.0)) } else { whole };
                        }
                        // the map's slider body colour is left out by the session when it is turned off
                        let track = map.slider_track.or_else(|| self.skin.ini.color("slidertrackoverride")).map(|c| [c[0] / 255.0, c[1] / 255.0, c[2] / 255.0]);
                        let col = track.unwrap_or(self.combo_colour(o));
                        let border = map.slider_border.or_else(|| self.skin.ini.color("sliderborder")).map(|c| [c[0] / 255.0, c[1] / 255.0, c[2] / 255.0]).unwrap_or([1.0; 3]);
                        // Argon: accent border, accent/5 body at 0.98 (0.92 for Pro) alpha, no shadow, border 0.2 of the radius
                        let (border, outer, inner, body_alpha, border_portion, shadow_portion) = if self.argon {
                            let ac = self.combo_colour(o);
                            let pro = matches!(self.skin.style, crate::skin::Style::Argon { pro: true });
                            let body = crate::argon::darken(ac, 4.0);
                            (ac, body, body, if pro { 0.92 } else { 0.98 }, crate::argon::GRADIENT / (crate::argon::OUTER_GRADIENT * 0.5), 0.0)
                        } else {
                            (border, dark(col, 0.1), lighten(col, 0.5), 0.7, 0.1875, 0.078125)
                        };
                        out.sliders.push(SliderDraw {
                            geom: i,
                            from,
                            to: to.max(from),
                            head,
                            tail,
                            alpha: a,
                            border,
                            outer,
                            inner,
                            body_alpha,
                            border_portion,
                            shadow_portion,
                            z: (rank as f32 + 1.0) * slot_step,
                            z_range: slot_step * 0.5,
                        });
                        out.ops.push(Op::Slider(out.sliders.len() - 1));
                    }
                    let start = out.sprites.len();
                    let base = map.stacked(o);
                    let to_view = |q: P| [base[0] + q[0] - s.path.pts[0][0], base[1] + q[1] - s.path.pts[0][1]];
                    let alpha_whole = if t > end { 1.0 - frac(t, end, end + 240.0) } else { 1.0 };
                    if self.argon {
                        self.argon_slider_parts(out, o, s, p, t, appear, alpha_whole);
                        out.flush(start, false);
                        approaches.push(i);
                        continue;
                    }
                    // tail circle (only skins that have one) and repeat arrows on a circle each
                    let end_pos = to_view(s.path.at(s.length).0);
                    let start_pos = to_view(s.path.at(0.0).0);
                    let ccol = self.combo_colour(o);
                    // DrawableOsuHitObject.ApplyRepeatFadeIn: the first end circle fades in with the slider (after a third of the pre-empt
                    // when the body snakes in); later ones appear two spans before they are due and fade in over at most a span.
                    let fade = |t: f32, from: f32, dur: f32| if dur <= 0.0 { (t >= from) as u8 as f32 } else { frac(t, from, from + dur) };
                    let delay = if self.snake_in { self.preempt / 3.0 } else { 0.0 };
                    let circle_name = if self.has("sliderendcircle") { ("sliderendcircle", "sliderendcircleoverlay") } else { ("hitcircle", "hitcircleoverlay") };
                    if self.has("sliderendcircle") {
                        // the tail (SliderTailCircle, repeat index slides - 1); hit tails stay until the slider is gone
                        let r = s.slides - 1;
                        let (from, dur) = if r == 0 { (appear + delay, self.fade_in) } else { (o.time + s.slides as f32 * s.span_duration - 2.0 * s.span_duration, 0.0) };
                        let ta = fade(t, from, dur) * alpha_whole;
                        self.sprite(out, "sliderendcircle", 0, end_pos, self.scale, 0.0, ta, Some(ccol));
                        self.sprite(out, "sliderendcircleoverlay", 0, end_pos, self.scale, 0.0, ta, None);
                    }
                    // ticks
                    if self.has("sliderscorepoint") {
                        for span in 0..s.slides {
                            for &tick in &s.ticks {
                                let f = if span % 2 == 1 { 1.0 - tick } else { tick };
                                let span_start = o.time + span as f32 * s.span_duration;
                                let tt = span_start + tick * s.span_duration;
                                // SliderTick: pre-empt = half the time since the span began + 200 ms (66% of the slider's pre-empt in the first span)
                                let ap = (span_start + (tt - span_start) * 0.5 - if span > 0 { 200.0 } else { self.preempt * 0.66 }).max(appear);
                                if t < ap || t > tt + 150.0 {
                                    continue;
                                }
                                let pos = to_view(s.path.at(f * s.length).0);
                                let (mut al, mut sc) = (frac(t, ap, ap + 150.0), 0.5 + 0.5 * elastic_half(frac(t, ap, ap + 600.0)));
                                if t >= tt {
                                    let u = frac(t, tt, tt + 150.0);
                                    al = 1.0 - ease_out_quint(u);
                                    sc = 1.0 + 0.5 * ease_out_quad(u);
                                }
                                self.sprite(out, "sliderscorepoint", 0, pos, self.scale * sc, 0.0, al * alpha_whole, None);
                            }
                        }
                    }
                    // the repeats' circles (in order), and their arrows kept for later: LegacyReverseArrow lifts the arrow into the
                    // slider's OverlayElementContainer, over every repeat circle and the head circle, under only the head's overlay layer
                    let mut arrows: Vec<(P, f32, f32, f32)> = Vec::new();
                    for k in 1..s.slides {
                        let pass = o.time + k as f32 * s.span_duration;
                        let r = k - 1;
                        let (from, cdur, adur) = if r == 0 { (appear + delay, self.fade_in, 150.0) } else { (pass - 2.0 * s.span_duration, 0.0, s.span_duration.min(150.0)) };
                        let anim = s.span_duration.min(300.0);
                        let hit_u = frac(t, pass, pass + anim);
                        // the whole repeat fades out (Easing.Out) once it is hit
                        let whole = alpha_whole * (1.0 - ease_out_quad(hit_u));
                        if whole <= 0.0 {
                            continue;
                        }
                        let (pos, toward) = if k % 2 == 1 { (end_pos, s.path.at((s.length - 8.0).max(0.0)).0) } else { (start_pos, s.path.at(8.0f32.min(s.length)).0) };
                        let toward = to_view(toward);
                        let ca = fade(t, from, cdur) * whole;
                        self.sprite(out, circle_name.0, 0, pos, self.scale, 0.0, ca, Some(ccol));
                        self.sprite(out, circle_name.1, 0, pos, self.scale, 0.0, ca, None);
                        let aim = (toward[1] - pos[1]).atan2(toward[0] - pos[0]);
                        // LegacyReverseArrow: a 300 ms loop from the repeat's animation start, or a 1 -> 1.4 pop once hit
                        let (rot, sc) = if t >= pass {
                            (aim, 1.0 + 0.4 * ease_out_quad(hit_u))
                        } else {
                            let u = (t - from).rem_euclid(300.0) / 300.0;
                            if self.skin.version() <= 1.0 {
                                (aim + (5.625 - 11.25 * u).to_radians(), 1.3 - 0.3 * u)
                            } else {
                                (aim, 1.3 - 0.3 * ease_out_quad(u))
                            }
                        };
                        arrows.push((pos, self.scale * sc, rot, fade(t, from, adur) * whole));
                    }
                    // head circle, the reverse arrows over its body and under its overlay and number; the default skin's arrow is
                    // black on a light combo color (LegacyReverseArrow: R + G + B > 600 / 255)
                    let arrow_tint = (self.arrow_default && ccol[0] + ccol[1] + ccol[2] > 600.0 / 255.0).then_some([0.0; 3]);
                    self.circle_with(out, o, "sliderstartcircle", p, t, appear, Some(o.time), true, |out| {
                        for &(pos, sc, rot, a) in &arrows {
                            self.sprite(out, "reversearrow", 0, pos, sc, rot, a, arrow_tint);
                        }
                    });
                    // ball and follow circle while sliding
                    if t >= o.time && t <= end + 200.0 {
                        let tb = t.min(end);
                        let (bp, dir, _) = self.slider_ball(o, s, tb);
                        let col = self.combo_colour(o);
                        let sliding = t <= end;
                        if self.has("sliderfollowcircle") {
                            let (sc, al) = if sliding {
                                // LegacyFollowCircle: grows 1 -> 2 over 180 ms (Easing.Out) while fading in over 60 ms, and every tick or
                                // repeat that is hit pops it to 2.2 and back to 2 over 200 ms
                                let mut sc = 1.0 + ease_out_quad(frac(t, o.time, o.time + 180.0));
                                if t >= o.time + 180.0 {
                                    if let Some(dt) = self.last_pulse(o, s, t, 200.0) {
                                        sc = 2.2 - 0.2 * dt / 200.0;
                                    }
                                }
                                (sc, frac(t, o.time, o.time + 60.0))
                            } else {
                                let u = frac(t, end, end + 200.0);
                                (2.0 - 0.4 * ease_out_quad(u), 1.0 - u * u)
                            };
                            let frames = self.sheet.get("sliderfollowcircle").map(|e| e.frames.len()).unwrap_or(1);
                            let fi = ((t / (1000.0 / self.anim_fps())) as usize) % frames;
                            self.sprite(out, "sliderfollowcircle", fi, bp, self.scale * sc * 0.5, 0.0, al * alpha_whole, None);
                        }
                        if sliding {
                            // LegacySliderBall: the combo colour when the skin allows it, else the skin's SliderBall colour (white by default);
                            // the "-nd" layer is always near black, and the "-spec" glint is added on top, neither of them turning with the ball
                            let tint = if self.ball_tint { Some(col) } else { self.skin.ini.color("sliderball").map(|c| [c[0] / 255.0, c[1] / 255.0, c[2] / 255.0]) };
                            if self.has("sliderb-nd") {
                                self.sprite(out, "sliderb-nd", 0, bp, self.scale, 0.0, 1.0, Some([5.0 / 255.0; 3]));
                            }
                            if let Some(e) = self.sheet.get("sliderb") {
                                let delay = (0.15 / s.velocity * 16.667).max(16.667);
                                let fi = ((t - o.time) / delay) as usize % e.frames.len();
                                self.sprite(out, "sliderb", fi, bp, self.scale, dir[1].atan2(dir[0]), 1.0, tint);
                            }
                            if self.has("sliderb-spec") {
                                self.sprite_add(out, "sliderb-spec", bp, self.scale, 0.0, 1.0, None);
                            }
                        }
                    }
                    out.flush(start, false);
                    approaches.push(i);
                }
                Kind::Spinner => {
                    if t > o.end_time + 400.0 {
                        continue;
                    }
                    let start = out.sprites.len();
                    self.spinner(out, o, t);
                    out.flush(start, false);
                }
            }
        }
        // approach circles above all objects
        let start = out.sprites.len();
        for &i in approaches.iter().rev() {
            if self.hidden && i > 0 {
                continue;
            }
            let o = &map.objects[i];
            if self.argon {
                self.argon_approach(out, o, map.stacked(o), t, o.time - self.preempt);
            } else {
                self.approach(out, o, map.stacked(o), t, o.time - self.preempt);
            }
        }
        if self.show_hud {
            self.draw_judgements_and_hud(out, t);
        }
        // cursor trail then cursor
        if !self.show_cursor {
            out.flush(start, false);
            out.visible = visible;
            out.approaches = approaches;
            return;
        }
        let cs = self.cursor_scale;
        if self.argon {
            // ArgonCursorTrail, as in lazer's source: the soft dot texture is 5 units across (10 px, ScaleAdjust 2) and the trail
            // drawable is scaled by 0.8 / ScaleAdjust = 0.4; additive, alpha 0.8, parts fade as (1 - age / 300 ms) ^ 4, and a part is
            // laid every `texture width x cursor scale / 2.5 x 0.4` units (in the trail's own, unscaled space).
            let w = self.sheet.get("ar_trail").map(|e| e.frames[0].w as f32 / e.ratio).unwrap_or(5.0);
            self.trail(out, t, "ar_trail", true, None, 0.4 * cs, 0.8, 4.0, 300.0, w * cs / 2.5 * 0.4 * 0.4, false, false);
        } else if let Some(e) = self.sheet.get("cursortrail") {
            // LegacyCursorTrail: a skin with a cursormiddle gets a long continuous trail that stops short of the
            // cursor; without one the trail is short and disjoint
            let disjoint = !self.has("cursormiddle");
            // LegacyCursorTrail multiplies the texture's ScaleAdjust by STABLE_MAGIC_SCALE_FACTOR (1.6): the parts are that much smaller
            const MAGIC: f32 = 1.6;
            let w = e.frames[0].w as f32 / e.ratio / MAGIC;
            if disjoint {
                // lazer's LegacyCursorTrail without a cursormiddle: a part at the cursor every 1/60 s, anchored to fixed 60 Hz
                // timestamps so dots stay in world space while fading smoothly at 480 Hz
                const STEP: f32 = 1000.0 / 60.0;
                let mut spawn = (t / STEP).floor() * STEP;
                let rot_now = self.cursor_rotation(t);
                while t - spawn < 150.0 {
                    let age = t - spawn;
                    if age >= 0.5 {
                        let a = 1.0 - age / 150.0;
                        self.sprite(out, "cursortrail", 0, self.cursor_at(spawn), cs / MAGIC * self.cursor_expand(spawn), rot_now, a, None);
                    }
                    spawn -= STEP;
                }
            } else {
                // with a cursormiddle: additive, interpolated along the path, linear fade over 500 ms, nothing drawn near the cursor
                self.trail(out, t, "cursortrail", true, None, cs / MAGIC, 1.0, 1.0, 500.0, w * cs / 2.5 / cs.max(1.0), true, true);
            }
        }
        let cp = self.cursor_at(t);
        if self.argon {
            self.sprite(out, "ar_cursor", 0, cp, cs, 0.0, 1.0, None);
        } else {
            // only the cursor image grows and turns; the cursormiddle stays as it is (LegacyCursor's ExpandTarget)
            self.sprite(out, "cursor", 0, cp, cs * self.cursor_expand(t), self.cursor_rotation(t), 1.0, None);
            self.sprite(out, "cursormiddle", 0, cp, cs, 0.0, 1.0, None);
        }
        out.flush(start, false);
        out.visible = visible;
        out.approaches = approaches;
    }

    /// Draw animated hit judgements (`hit300`/`hit100`/`hit50`/`hit0`) and HUD (health bar, score, accuracy, combo)
    /// using zero-allocation stack digit buffers.
    fn draw_judgements_and_hud(&self, out: &mut Frame, t: f32) {
        if self.judges.is_empty() {
            return;
        }
        let argon_pro = matches!(self.skin.style, crate::skin::Style::Argon { pro: true });
        // 1. Active judgements within [t - 600ms, t]
        let lo = self.judges.partition_point(|e| e.time < t - 620.0);
        let hi = self.judges.partition_point(|e| e.time <= t);
        for ev in &self.judges[lo..hi] {
            let age = t - ev.time;
            if !(0.0..=600.0).contains(&age) {
                continue;
            }
            if ev.kind == JudgeKind::Hit300 && argon_pro {
                continue;
            }
            let key = match ev.kind {
                JudgeKind::Hit300 => "hit300",
                JudgeKind::Hit100 => "hit100",
                JudgeKind::Hit50 => "hit50",
                JudgeKind::Miss => "hit0",
            };
            let Some(e) = self.sheet.get(key) else { continue };
            let fi = ((age * self.anim_fps / 1000.0) as usize).min(e.frames.len().saturating_sub(1));
            let alpha = if age < 350.0 { 1.0 } else { 1.0 - frac(age, 350.0, 600.0) };
            let (sc, dy, rot) = if ev.kind == JudgeKind::Miss {
                let s = 1.6 - 0.6 * ease_out_quad(frac(age, 0.0, 120.0));
                (s, 26.0 * (age / 600.0).powi(2), 0.14 * (age / 600.0))
            } else {
                let s = if age < 100.0 {
                    0.6 + 0.5 * ease_out_quad(age / 100.0)
                } else if age < 150.0 {
                    1.1 - 0.2 * ((age - 100.0) / 50.0)
                } else if age < 200.0 {
                    0.9 + 0.1 * ((age - 150.0) / 50.0)
                } else {
                    1.0
                };
                (s, 0.0, 0.0)
            };
            // Note: `self.sprite` adds playfield `OFF`, so pass raw playfield `ev.pos`.
            self.sprite(out, key, fi, [ev.pos[0], ev.pos[1] + dy], self.scale * 0.72 * sc, rot, alpha, None);
        }
        // 2. HUD state at `t`, anchored to the actual visible viewport edges (`self.view_bounds`) in view units.
        let [vl, vt, vr, vb] = self.view_bounds;
        let (combo, score, acc_x100, hp, last_t) = if hi > 0 {
            let e = &self.judges[hi - 1];
            (e.combo, e.score, e.acc_x100, e.hp, e.time)
        } else {
            (0, 0, 10000, 1.0, -1000.0)
        };
        const HUD: f32 = 0.625;
        // Health bar (top-left, exact osu! legacy coordinates: scorebar-bg at (0,0), scorebar-colour at (3,10) in 640x480 space)
        if let Some(bg) = self.sheet.get("scorebar-bg") {
            let bw = bg.frames[0].w as f32 / bg.ratio * HUD;
            let bh = bg.frames[0].h as f32 / bg.ratio * HUD;
            self.sprite_view(out, "scorebar-bg", 0, [vl + bw * 0.5, vt + bh * 0.5], HUD, 0.0, 1.0, None);
        }
        if let Some(bar) = self.sheet.get("scorebar-colour") {
            let f0 = bar.frames[0];
            let frac_hp = hp.clamp(0.02, 1.0);
            let cw = f0.w as f32 * frac_hp;
            let disp_w = cw / bar.ratio * HUD;
            let disp_h = f0.h as f32 / bar.ratio * HUD;
            let x0 = vl + 3.0;
            let y0 = vt + 10.0;
            out.sprites.push(SpriteDraw {
                pos: [x0 + disp_w * 0.5, y0 + disp_h * 0.5],
                half: [disp_w * 0.5, disp_h * 0.5],
                rot: 0.0,
                alpha: 1.0,
                rect: [f0.x as f32, f0.y as f32, f0.x as f32 + cw, (f0.y + f0.h) as f32],
                tint: None,
                additive: false,
            });
        }
        // Score (top-right, 8 zero-padded digits, flush inside right edge)
        let sc_keys = ["sc0", "sc1", "sc2", "sc3", "sc4", "sc5", "sc6", "sc7", "sc8", "sc9"];
        if let Some(e0) = self.sheet.get("sc0") {
            let mut digs = [0u8; 8];
            let mut v = score.min(99_999_999);
            for i in (0..8).rev() {
                digs[i] = (v % 10) as u8;
                v /= 10;
            }
            let sc = HUD * 0.86;
            let score_h = e0.frames[0].h as f32 / e0.ratio * sc;
            let mut x = vr - 8.0;
            let sy = vt + 6.0 + score_h * 0.5;
            for &d in digs.iter().rev() {
                if let Some(e) = self.sheet.get(sc_keys[d as usize]) {
                    let w = e.frames[0].w as f32 / e.ratio * sc;
                    x -= w * 0.5;
                    self.sprite_view(out, sc_keys[d as usize], 0, [x, sy], sc, 0.0, 1.0, None);
                    x -= w * 0.5 - self.score_overlap * sc;
                }
            }
            // Accuracy directly below score (e.g. "98.42%")
            let acc_sc = HUD * 0.52;
            let acc_h = e0.frames[0].h as f32 / e0.ratio * acc_sc;
            let mut ax = vr - 8.0;
            let ay = vt + 6.0 + score_h + 4.0 + acc_h * 0.5;
            let draw_glyph = |ax: &mut f32, key: &str, out: &mut Frame| {
                if let Some(e) = self.sheet.get(key) {
                    let w = e.frames[0].w as f32 / e.ratio * acc_sc;
                    *ax -= w * 0.5;
                    self.sprite_view(out, key, 0, [*ax, ay], acc_sc, 0.0, 1.0, None);
                    *ax -= w * 0.5 - self.score_overlap * acc_sc;
                }
            };
            draw_glyph(&mut ax, "sc_pct", out);
            let frac_part = acc_x100 % 100;
            let whole_part = acc_x100 / 100;
            draw_glyph(&mut ax, sc_keys[(frac_part % 10) as usize], out);
            draw_glyph(&mut ax, sc_keys[((frac_part / 10) % 10) as usize], out);
            draw_glyph(&mut ax, "sc_dot", out);
            let mut wv = whole_part;
            if wv == 0 {
                draw_glyph(&mut ax, sc_keys[0], out);
            } else {
                while wv > 0 {
                    draw_glyph(&mut ax, sc_keys[(wv % 10) as usize], out);
                    wv /= 10;
                }
            }
        }
        // Combo (bottom-left, e.g. "124x") with pop-in scale on increment
        if combo > 0 {
            let cb_keys = ["cb0", "cb1", "cb2", "cb3", "cb4", "cb5", "cb6", "cb7", "cb8", "cb9"];
            let use_cb = self.sheet.get("cb0").is_some();
            let keys = if use_cb { &cb_keys } else { &sc_keys };
            let x_key = if self.sheet.get("cb_x").is_some() { "cb_x" } else { "sc_x" };
            if let Some(e0) = self.sheet.get(keys[0]) {
                let pop = 1.0 + 0.16 * (1.0 - ease_out_quad(frac(t - last_t, 0.0, 130.0)));
                let cs = HUD * 0.96 * pop;
                let ch = e0.frames[0].h as f32 / e0.ratio * cs;
                let mut buf = [0u8; 10];
                let mut n = 0usize;
                let mut v = combo;
                while v > 0 && n < 10 {
                    buf[n] = (v % 10) as u8;
                    v /= 10;
                    n += 1;
                }
                let mut cx = vl + 10.0;
                let cy = vb - 10.0 - ch * 0.5;
                for &d in buf[..n].iter().rev() {
                    if let Some(e) = self.sheet.get(keys[d as usize]) {
                        let w = e.frames[0].w as f32 / e.ratio * cs;
                        cx += w * 0.5;
                        self.sprite_view(out, keys[d as usize], 0, [cx, cy], cs, 0.0, 1.0, None);
                        cx += w * 0.5 - self.combo_overlap * cs;
                    }
                }
                if let Some(e) = self.sheet.get(x_key) {
                    let w = e.frames[0].w as f32 / e.ratio * cs;
                    cx += w * 0.5;
                    self.sprite_view(out, x_key, 0, [cx, cy], cs, 0.0, 1.0, None);
                }
            }
        }
    }
}

fn build_judges(map: &Beatmap, imperfect: bool) -> Vec<JudgeEvent> {
    let mut out = Vec::with_capacity(map.objects.len());
    let mut combo = 0u32;
    let mut score = 0u64;
    let mut sum_w = 0u64;
    let mut count = 0u64;
    let mut hp = 1.0f32;
    for (idx, o) in map.objects.iter().enumerate() {
        let kind = if !imperfect {
            JudgeKind::Hit300
        } else if idx > 0 && idx % 19 == 18 {
            JudgeKind::Miss
        } else if idx > 0 && idx % 13 == 12 {
            JudgeKind::Hit50
        } else if idx > 0 && idx % 7 == 6 {
            JudgeKind::Hit100
        } else {
            JudgeKind::Hit300
        };
        let extra_combo = match &o.kind {
            Kind::Slider(s) => (s.slides * (1 + s.ticks.len() as u32)).max(1),
            _ => 0,
        };
        let (base, w) = match kind {
            JudgeKind::Hit300 => {
                combo = combo.saturating_add(1 + extra_combo);
                hp = (hp + 0.05).min(1.0);
                (300u64, 300u64)
            }
            JudgeKind::Hit100 => {
                combo = combo.saturating_add(1 + extra_combo);
                hp = (hp + 0.02).min(1.0);
                (100, 100)
            }
            JudgeKind::Hit50 => {
                combo = combo.saturating_add(1);
                hp = (hp - 0.03).max(0.15);
                (50, 50)
            }
            JudgeKind::Miss => {
                combo = 0;
                hp = (hp - 0.18).max(0.12);
                (0, 0)
            }
        };
        score = score.saturating_add(base * (1 + (combo.saturating_sub(1) as u64) / 25));
        sum_w += w;
        count += 1;
        let acc_x100 = ((sum_w * 10000) / (count * 300)).min(10000) as u32;
        let pos = match &o.kind {
            Kind::Slider(s) => {
                // Exact same formula as `Scene::slider_ball` at the slider's final span end
                let end_dist = if s.slides % 2 == 1 { s.length } else { 0.0 };
                let p = s.path.at(end_dist).0;
                let base = map.stacked(o);
                let p0 = s.path.pts[0];
                [base[0] + p[0] - p0[0], base[1] + p[1] - p0[1]]
            }
            Kind::Spinner => [256.0, 192.0],
            Kind::Circle => map.stacked(o),
        };
        out.push(JudgeEvent { time: o.end_time, pos, kind, combo, score, acc_x100, hp });
    }
    out
}

/// When the autoplay holds a key down, as osu!lazer's OsuAutoGenerator plays it: a key goes down at the start of every object and up
/// KEY_UP_DELAY (50 ms) after its end. The legacy cursor grows to 1.3 over 100 ms (out-quad) from 1 on every press and eases back to 1
/// over 100 ms when the last key is released (OsuCursorContainer + LegacyCursor). Returned as segments (start, from, to).
fn press_timeline(map: &Beatmap) -> Vec<(f32, f32, f32)> {
    const KEY_UP_DELAY: f32 = 50.0;
    // (time, is_press); a press at the same time as a release comes first
    let mut ev: Vec<(f32, bool)> = Vec::with_capacity(map.objects.len() * 2);
    for o in &map.objects {
        ev.push((o.time, true));
        ev.push((o.end_time + KEY_UP_DELAY + if matches!(o.kind, Kind::Spinner) { 1.0 } else { 0.0 }, false));
    }
    ev.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut segs: Vec<(f32, f32, f32)> = Vec::new();
    let mut down = 0i32;
    for (time, press) in ev {
        if press {
            down += 1;
            segs.push((time, 1.0, 1.3));
        } else {
            down = (down - 1).max(0);
            if down == 0 {
                let from = expand_at(&segs, time);
                segs.push((time, from, 1.0));
            }
        }
    }
    segs
}

fn expand_at(segs: &[(f32, f32, f32)], t: f32) -> f32 {
    let i = segs.partition_point(|s| s.0 <= t);
    if i == 0 {
        return 1.0;
    }
    let (start, from, to) = segs[i - 1];
    let x = ((t - start) / 100.0).clamp(0.0, 1.0);
    from + (to - from) * (1.0 - (1.0 - x) * (1.0 - x))
}

#[cfg(test)]
mod cursor_tests {
    use super::expand_at;

    #[test]
    fn the_cursor_grows_on_a_press_and_eases_back() {
        // a press at 1000 ms, released at 1200: 1 -> 1.3 over 100 ms (out-quad), then back to 1 over 100 ms
        let segs = vec![(1000.0, 1.0, 1.3), (1200.0, 1.3, 1.0)];
        assert_eq!(expand_at(&segs, 900.0), 1.0);
        assert!((expand_at(&segs, 1000.0) - 1.0).abs() < 1e-6);
        assert!((expand_at(&segs, 1050.0) - 1.225).abs() < 1e-3); // out-quad at half: 0.75 of the way
        assert!((expand_at(&segs, 1150.0) - 1.3).abs() < 1e-6);
        assert!((expand_at(&segs, 1250.0) - 1.075).abs() < 1e-3);
        assert!((expand_at(&segs, 1400.0) - 1.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod body_tests {
    use super::*;
    use crate::path::{CurveKind, Path};

    /// A path that zig-zags in 1 px steps (shorter than the old 1.5 px thinning distance) and back over itself, as Aspire maps do.
    fn zigzag() -> Path {
        let mut ctrl = vec![[0.0, 0.0]];
        for k in 0..200 {
            let x = (k % 20) as f32 * 1.0;
            ctrl.push([x, if k % 2 == 0 { 0.8 } else { 0.0 }]);
        }
        Path::build(CurveKind::Linear, &ctrl, 0.0)
    }

    #[test]
    fn the_body_keeps_every_point_of_the_path_and_its_ends_follow_the_path_by_distance() {
        let path = zigzag();
        let g = build_geom(&path, [10.0, 20.0], 30.0);
        // nothing of the path is left out (any thinning changes the drawn body)
        let placed: Vec<P> = path.pts.iter().map(|p| [p[0] + 10.0, p[1] + 20.0]).collect();
        assert_eq!(g.pts, placed, "the body's points are the path's points");
        // the point before a trim is never past the exact end, measured along the path
        let len = path.length();
        for k in 0..=100 {
            let f = k as f32 / 100.0;
            let (i, exact) = g.point_at(&path, len, f);
            let ball = path.at(f * len).0;
            assert_eq!(exact, [ball[0] + 10.0, ball[1] + 20.0]);
            assert!(g.cum[i] <= f + 1e-6 && g.cum.get(i + 1).is_none_or(|c| *c > f - 1e-6), "f {f}: kept point {i} at {}", g.cum[i]);
        }
    }

    #[test]
    fn the_copies_without_repeats_cover_what_the_whole_mesh_covers() {
        let path = zigzag();
        let g = build_geom(&path, [0.0, 0.0], 30.0);
        assert!(!g.caps_first.is_empty() && !g.caps_last.is_empty(), "this path repeats itself: the copies should be made");
        // the caps and strips a vertex range draws, as their vertices (the length of the offset is what is drawn, so a strip drawn
        // the other way round, whose offsets point the other way, is the same strip)
        let shapes = |r: std::ops::Range<u32>| {
            let mut s: Vec<[u32; 4]> = g.verts[r.start as usize..r.end as usize].iter().map(|v| [v[0].to_bits(), v[1].to_bits(), v[2].abs().to_bits(), v[3].abs().to_bits()]).collect();
            s.sort_unstable();
            s.dedup();
            s
        };
        let n = g.caps.len();
        for to in [1, n / 3, n / 2, n - 1] {
            assert_eq!(shapes(g.caps_first[0].start..g.caps_first[to].end), shapes(g.caps[0].start..g.caps[to].end), "from the start to {to}");
        }
        for from in [0, n / 3, n / 2, n - 2] {
            assert_eq!(shapes(g.caps_last[from].start..g.caps_last[n - 1].end), shapes(g.caps[from].start..g.caps[n - 1].end), "from {from} to the end");
        }
    }
}

/// A development check against osu!lazer: what the scene draws for the slider that starts at `SS_SLIDER` ms around its end, to be set
/// beside the alphas the lazer reference reports (dev/lazer-reference, the "slider" command).
/// SS_MAP and SS_SKIN name the map and the skin; run with `cargo test -p game dump_slider_end -- --ignored --nocapture`.
#[cfg(test)]
mod slider_end_probe {
    use super::*;

    #[test]
    #[ignore]
    fn dump_slider_end() {
        let map = Arc::new(Beatmap::parse_file(std::path::Path::new(&std::env::var("SS_MAP").unwrap())).unwrap());
        let skin = Arc::new(Skin::open(std::path::Path::new(&std::env::var("SS_SKIN").unwrap_or_else(|_| "argon".into()))).unwrap());
        let start: f32 = std::env::var("SS_SLIDER").unwrap().parse().unwrap();
        let sheet = Arc::new(crate::skin::base_sheet(&skin, map.cs, 2.0));
        let scene = Scene::new(map.clone(), skin, sheet.clone(), None);
        let o = map.objects.iter().find(|o| (o.time - start).abs() < 1.0).unwrap();
        println!("slider {}..{}", o.time, o.end_time);
        for dt in [-30.0f32, 0.0, 22.0, 47.0, 72.0, 97.0, 122.0, 172.0, 222.0] {
            let t = o.end_time + dt;
            let mut f = Frame::default();
            scene.build(t, &mut f);
            let name_of = |r: [f32; 4]| sheet.elems.iter().find(|(_, e)| e.frames.iter().any(|fr| (fr.x as f32, fr.y as f32) == (r[0], r[1]))).map(|(n, _)| n.clone()).unwrap_or_default();
            let head = map.stacked(o);
            let head = [head[0] + OFF[0], head[1] + OFF[1]];
            let (tail_pos, _, _) = match &o.kind { Kind::Slider(s) => scene.slider_ball(o, s, o.end_time), _ => unreachable!() };
            let tail = [tail_pos[0] + OFF[0], tail_pos[1] + OFF[1]];
            print!("end{dt:+}:");
            for s in &f.sprites {
                let n = name_of(s.rect);
                let d = |p: [f32; 2]| ((s.pos[0] - p[0]).powi(2) + (s.pos[1] - p[1]).powi(2)).sqrt();
                let where_ = if d(head) < 2.0 { "head" } else if d(tail) < 2.0 { "tail" } else { continue };
                print!(" {where_}:{n}={:.2}@{:.1}", s.alpha, s.half[0]);
            }
            for s in f.sliders.iter().filter(|s| s.geom == map.objects.iter().position(|q| (q.time - o.time).abs() < 1.0).unwrap()) {
                print!(" body={:.2}", s.alpha);
            }
            println!();
        }
    }
}
