//! The edits that run on the graphics card when there is one: the separable blurs (`blur`), the relaxing passes of the deband
//! (`relax`), the non-local means and the bilateral filter of the denoise (`nl_means`, `bilateral`) and the edge smoothing of the
//! anti-alias (`smooth_along_edges`). Each does the same steps as the processor's version, in the same order, in 32-bit floating
//! point; what can differ is the last bit of a sum (a graphics card may fuse a multiply and an add) and of a square root, which is
//! far below what an 8-bit file keeps (`tests` measures it).
//!
//! Every function returns `None` (or `false`) when it cannot run there: no graphics card with compute shaders (`card`), turned off
//! (`set_allowed`, `SKIN_STUDIO_NO_GPU`), a picture too large for its buffers, too small to be worth the trip, or any error of the
//! card's. The caller then does the work on the processor, so an edit never fails for want of a card.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use wgpu::util::DeviceExt;

static ALLOWED: AtomicBool = AtomicBool::new(true);
static HIGH_PERFORMANCE: AtomicBool = AtomicBool::new(true);
/// Set when the card was lost (a driver reset) or failed: everything is done on the processor from then on.
static BROKEN: AtomicBool = AtomicBool::new(false);
/// How many runs on the card have finished (the tests see from it that the card did the work).
static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether edits may run on the graphics card (the Settings menu).
pub fn set_allowed(on: bool) {
    ALLOWED.store(on, Relaxed);
}

/// Which of two graphics the edits use, before the first one runs (the same choice the window draws with).
pub fn set_high_performance(on: bool) {
    HIGH_PERFORMANCE.store(on, Relaxed);
}

/// The graphics card the edits run on, once it is known (`warm` looks for it): `None` before it was looked for, `Some(None)` when
/// there is none that can.
pub fn found() -> Option<Option<String>> {
    CARD.get().map(|c| c.as_ref().map(|c| c.name.clone()))
}

/// Finds the card now (in the background at start), so the first edit does not wait for it.
pub fn warm() {
    let _ = card();
}

struct Card {
    device: wgpu::Device,
    queue: wgpu::Queue,
    name: String,
    /// The largest storage buffer the card binds, in bytes.
    max_binding: u64,
    /// Compiled once for all compute entry points (recompiling the WGSL per entry point wasted tens of ms on first use).
    shader: wgpu::ShaderModule,
    pipelines: Mutex<std::collections::HashMap<&'static str, wgpu::ComputePipeline>>,
    /// Reusable storage and readback buffers, kept across edits so big calls avoid repeated GPU heap allocations.
    storage_pool: Mutex<Vec<wgpu::Buffer>>,
    read_pool: Mutex<Option<wgpu::Buffer>>,
    /// One edit on the card at a time (its memory is not shared out; another edit waits).
    busy: Mutex<()>,
}

static CARD: OnceLock<Option<Card>> = OnceLock::new();

fn card() -> Option<&'static Card> {
    static OFF_BY_ENV: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("SKIN_STUDIO_NO_GPU").is_some());
    if !ALLOWED.load(Relaxed) || BROKEN.load(Relaxed) || *OFF_BY_ENV || ON_PROCESSOR.with(|c| c.get()) {
        return None;
    }
    CARD.get_or_init(open).as_ref()
}

thread_local! {
    /// This thread does its edits on the processor (`on_processor`).
    static ON_PROCESSOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `f`, with the edits this thread does (not those it hands to other threads) done on the processor: to compare the two.
pub fn on_processor<T>(f: impl FnOnce() -> T) -> T {
    let before = ON_PROCESSOR.with(|c| c.replace(true));
    let out = f();
    ON_PROCESSOR.with(|c| c.set(before));
    out
}

fn open() -> Option<Card> {
    // (DirectX 12 alone on Windows: starting Vulkan as well holds up the window's thread while it loads)
    let backends = if cfg!(windows) { wgpu::Backends::DX12 } else { wgpu::Backends::all() };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_without_display_handle() });
    let power = if HIGH_PERFORMANCE.load(Relaxed) { wgpu::PowerPreference::HighPerformance } else { wgpu::PowerPreference::LowPower };
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: power, ..Default::default() })).ok()?;
    // (a software renderer is no faster than the processor's own code, and an OpenGL one may lack compute shaders)
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu || !adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS) {
        return None;
    }
    let limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("edits"), required_limits: limits.clone(), ..Default::default() })).ok()?;
    // an error the scopes did not catch, or a lost card: the processor does the rest (wgpu would otherwise end the program)
    device.on_uncaptured_error(std::sync::Arc::new(|e: wgpu::Error| {
        eprintln!("gpu edits: {e}");
        BROKEN.store(true, Relaxed);
    }));
    device.set_device_lost_callback(|_, msg| {
        eprintln!("gpu edits: the card was lost ({msg})");
        BROKEN.store(true, Relaxed);
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("edits"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    Some(Card {
        device,
        queue,
        name: info.name.trim().to_string(),
        max_binding: (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size),
        shader,
        pipelines: Mutex::new(Default::default()),
        storage_pool: Mutex::new(Vec::new()),
        read_pool: Mutex::new(None),
        busy: Mutex::new(()),
    })
}

/// One dispatch: a pipeline (by its entry point in `SHADER`), its uniform parameters and its storage buffers (binding 1 on), over
/// `threads` invocations.
struct Pass<'a> {
    entry: &'static str,
    params: Vec<u32>,
    buffers: Vec<&'a wgpu::Buffer>,
    threads: u32,
}

/// Threads per workgroup, and the most workgroups along one axis of a dispatch (more go along the second).
const GROUP: u32 = 256;
const MAX_GROUPS: u32 = 65535;

/// Guard that returns a pooled storage buffer to `Card::storage_pool` when dropped.
struct PooledBuf<'a> {
    card: &'a Card,
    buf: Option<wgpu::Buffer>,
}

impl std::ops::Deref for PooledBuf<'_> {
    type Target = wgpu::Buffer;
    fn deref(&self) -> &wgpu::Buffer {
        self.buf.as_ref().unwrap()
    }
}

impl Drop for PooledBuf<'_> {
    fn drop(&mut self) {
        if let Some(b) = self.buf.take() {
            let mut pool = self.card.storage_pool.lock().unwrap_or_else(|e| e.into_inner());
            if pool.len() < 16 {
                pool.push(b);
            }
        }
    }
}

impl Card {
    fn pipeline(&self, entry: &'static str) -> wgpu::ComputePipeline {
        let mut p = self.pipelines.lock().unwrap();
        p.entry(entry)
            .or_insert_with(|| {
                self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(entry), layout: None, module: &self.shader, entry_point: Some(entry), compilation_options: Default::default(), cache: None })
            })
            .clone()
    }

    fn take_storage(&self, bytes: u64) -> PooledBuf<'_> {
        let need = bytes.max(4).next_multiple_of(4);
        // Round allocations above 64 KB up to 64 KB multiples so pooled buffers fit nearby image sizes without fragmentation.
        let alloc = if need > 65_536 { need.next_multiple_of(65_536).min(self.max_binding) } else { need };
        let mut pool = self.storage_pool.lock().unwrap_or_else(|e| e.into_inner());
        // Pick the smallest pooled buffer that fits (and isn't more than 2x oversized, to avoid hoarding VRAM).
        let best = pool
            .iter()
            .enumerate()
            .filter(|(_, b)| b.size() >= need && b.size() <= alloc.saturating_mul(2).max(262_144))
            .min_by_key(|(_, b)| b.size())
            .map(|(i, _)| i);
        let buf = match best {
            Some(i) => pool.swap_remove(i),
            None => self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: alloc,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        };
        PooledBuf { card: self, buf: Some(buf) }
    }

    fn storage(&self, data: &[u8]) -> PooledBuf<'_> {
        let buf = self.take_storage(data.len() as u64);
        if !data.is_empty() {
            if data.len().is_multiple_of(4) {
                // Zero-copy upload straight from the caller's slice (avoids a 38 MB CPU Vec clone on 2048x1152 RGBA).
                self.queue.write_buffer(&buf, 0, data);
            } else {
                let full = data.len() & !3;
                if full > 0 {
                    self.queue.write_buffer(&buf, 0, &data[..full]);
                }
                let mut tail = [0u8; 4];
                tail[..data.len() - full].copy_from_slice(&data[full..]);
                self.queue.write_buffer(&buf, full as u64, &tail);
            }
        }
        buf
    }

    fn scratch(&self, bytes: u64) -> PooledBuf<'_> {
        self.take_storage(bytes)
    }

    /// Records the passes, runs them, and reads `out` back into `into` (as many bytes as it holds). `None` on any error of the card's.
    fn run(&self, passes: &[Pass], out: &wgpu::Buffer, into: &mut [u8]) -> Option<()> {
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let mut enc = self.device.create_command_encoder(&Default::default());
        // Deduplicate identical (entry, params, buffer-pointer) bind groups within one submission: e.g. `relax` repeats the exact
        // same 2 passes 24 to 96 times, so it creates 2 bind groups + uniform buffers instead of 96.
        let mut cache: std::collections::HashMap<(&'static str, Vec<u32>, Vec<usize>), usize> = std::collections::HashMap::new();
        let mut unique: Vec<(wgpu::ComputePipeline, wgpu::BindGroup, wgpu::Buffer)> = Vec::new();
        let mut order: Vec<(usize, u32)> = Vec::with_capacity(passes.len());
        for p in passes {
            let ptrs: Vec<usize> = p.buffers.iter().map(|b| (*b as *const wgpu::Buffer) as usize).collect();
            let key = (p.entry, p.params.clone(), ptrs);
            let id = match cache.get(&key) {
                Some(&id) => id,
                None => {
                    let pipe = self.pipeline(p.entry);
                    let mut params = p.params.clone();
                    // (the shader's parameter block is sixteen words)
                    params.resize(16, 0);
                    let ubuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&params), usage: wgpu::BufferUsages::UNIFORM });
                    let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() }];
                    for (k, b) in p.buffers.iter().enumerate() {
                        entries.push(wgpu::BindGroupEntry { binding: k as u32 + 1, resource: b.as_entire_binding() });
                    }
                    let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipe.get_bind_group_layout(0), entries: &entries });
                    let id = unique.len();
                    unique.push((pipe, group, ubuf));
                    cache.insert(key, id);
                    id
                }
            };
            order.push((id, p.threads));
        }
        {
            let mut cp = enc.begin_compute_pass(&Default::default());
            for &(id, threads) in &order {
                let (pipe, group, _) = &unique[id];
                let n = threads.div_ceil(GROUP);
                cp.set_pipeline(pipe);
                cp.set_bind_group(0, group, &[]);
                cp.dispatch_workgroups(n.min(MAX_GROUPS), n.div_ceil(MAX_GROUPS), 1);
            }
        }
        let size = (into.len() as u64).max(4).next_multiple_of(4);
        let read = {
            let mut rp = self.read_pool.lock().unwrap_or_else(|e| e.into_inner());
            match rp.take() {
                Some(b) if b.size() >= size => b,
                _ => self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: size.next_multiple_of(65_536), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
            }
        };
        enc.copy_buffer_to_buffer(out, 0, &read, 0, Some(size));
        self.queue.submit(Some(enc.finish()));
        let errors = (pollster::block_on(memory.pop()), pollster::block_on(scope.pop()));
        if errors.0.is_some() || errors.1.is_some() {
            eprintln!("gpu edits: {:?}", errors.0.or(errors.1));
            return None;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        read.map_async(wgpu::MapMode::Read, ..size, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).ok()?;
        rx.recv().ok()?.ok()?;
        {
            let view = read.get_mapped_range(..size).ok()?;
            into.copy_from_slice(&view[..into.len()]);
        }
        read.unmap();
        *self.read_pool.lock().unwrap_or_else(|e| e.into_inner()) = Some(read);
        RUNS.fetch_add(1, Relaxed);
        Some(())
    }

    /// Whether `bytes` fit in one buffer of the card.
    fn fits(&self, bytes: usize) -> bool {
        (bytes as u64) <= self.max_binding
    }
}

fn f32s(v: f32) -> u32 {
    v.to_bits()
}

/// How the blur reads past the picture's edge: as nothing (a premultiplied picture: transparent), or as the edge pixel repeated.
#[derive(Clone, Copy, PartialEq)]
pub enum Edge {
    Zero,
    Clamp,
}

/// Separable blur of `src` (`ch` interleaved channels of `w` x `h`) with the taps `k` (centred, `k.len()` odd), into `out`: each pass
/// sums its taps in order, as `img::blur`, `img::blur_plane` and `restore::gauss_blur` do. `false` when not done here.
pub fn blur(src: &[f32], out: &mut [f32], w: usize, h: usize, ch: usize, k: &[f32], edge: Edge) -> bool {
    // (less than some 50 million multiplications is quicker on the processor than the way to the card and back)
    if src.len() * k.len() * 2 < 50_000_000 {
        return false;
    }
    let Some(c) = card() else { return false };
    if !c.fits(src.len() * 4) {
        return false;
    }
    let _one = c.busy.lock().unwrap();
    let (a, tmp, kb) = (c.storage(bytemuck::cast_slice(src)), c.scratch(src.len() as u64 * 4), c.storage(bytemuck::cast_slice(k)));
    let b = c.scratch(src.len() as u64 * 4);
    let params = vec![w as u32, h as u32, ch as u32, (k.len() / 2) as u32, k.len() as u32, (edge == Edge::Clamp) as u32];
    let (eh, ev, n) = if ch == 4 { ("blur_h4", "blur_v4", (w * h) as u32) } else { ("blur_h", "blur_v", src.len() as u32) };
    let passes = [Pass { entry: eh, params: params.clone(), buffers: vec![&a, &tmp, &kb], threads: n }, Pass { entry: ev, params, buffers: vec![&tmp, &b, &kb], threads: n }];
    c.run(&passes, &b, bytemuck::cast_slice_mut(out)).is_some()
}

/// `deband::relax` here: `passes` steps on `out` (a plane `w` wide), with `ok`, the neighbor `links` and the bounds `lohi`. `false`
/// when not done here.
pub fn relax(out: &mut [f32], ok: &[bool], links: &[u8], lohi: &[[f32; 2]], w: usize, passes: usize) -> bool {
    if out.len() * passes < 4_000_000 {
        return false;
    }
    let Some(c) = card() else { return false };
    if !c.fits(out.len() * 8) {
        return false;
    }
    let _one = c.busy.lock().unwrap();
    // the links and whether the pixel counts, four pixels to a word
    let packed: Vec<u8> = links.iter().zip(ok).map(|(&m, &o)| m | if o { 16 } else { 0 }).collect();
    let (v, lap, mask, bounds) = (c.storage(bytemuck::cast_slice(out)), c.scratch(out.len() as u64 * 4), c.storage(&packed), c.storage(bytemuck::cast_slice(lohi)));
    let params = vec![w as u32, out.len() as u32, f32s(0.9 / 32.0)];
    let n = out.len() as u32;
    let mut list = Vec::with_capacity(passes * 2);
    for _ in 0..passes {
        list.push(Pass { entry: "relax_lap", params: params.clone(), buffers: vec![&v, &lap, &mask], threads: n });
        list.push(Pass { entry: "relax_step", params: params.clone(), buffers: vec![&v, &lap, &mask, &bounds], threads: n });
    }
    c.run(&list, &v, bytemuck::cast_slice_mut(out)).is_some()
}

/// The table the processor takes `exp(-t)` from (`restore::neg_exp_lut`): its entries, how many there are per unit of `t`, and the `t`
/// from which it is 0. The card reads the same table, so the weights are the same.
#[derive(Clone, Copy)]
pub struct ExpTable<'a> {
    pub table: &'a [f32],
    pub scale: f32,
    pub max: f32,
}

/// `restore::nl_means` here (its weights from the same `ExpTable`), into `out`: `false` when not done here.
#[allow(clippy::too_many_arguments)]
pub fn nl_means(p: &[f32], out: &mut [f32], w: usize, h: usize, inv_h2: f32, a: usize, s: usize, exp: ExpTable) -> bool {
    let ExpTable { table: lut, scale, max: max_t } = exp;
    let n = w * h;
    if n < 65_536 {
        return false;
    }
    let Some(c) = card() else { return false };
    if !c.fits(n * 4) {
        return false;
    }
    let _one = c.busy.lock().unwrap();
    let src = c.storage(bytemuck::cast_slice(p));
    let (diff, tmp, dist, acc, wsum, wmax) = (c.scratch(n as u64 * 4), c.scratch(n as u64 * 4), c.scratch(n as u64 * 4), c.scratch(n as u64 * 4), c.scratch(n as u64 * 4), c.scratch(n as u64 * 4));
    let lutb = c.storage(bytemuck::cast_slice(lut));
    let res = c.scratch(n as u64 * 4);
    let ai = a as i32;
    let mut list = vec![Pass { entry: "zero3", params: vec![w as u32, h as u32], buffers: vec![&acc, &wsum, &wmax], threads: n as u32 }];
    for dy in -ai..=ai {
        for dx in -ai..=ai {
            if dx == 0 && dy == 0 {
                continue;
            }
            // params: w, h, dx, dy, r, inv_h2, lut scale, lut max
            let params = vec![w as u32, h as u32, dx as u32, dy as u32, s as u32, f32s(inv_h2), f32s(scale), f32s(max_t), lut.len() as u32];
            list.push(Pass { entry: "nlm_diff", params: params.clone(), buffers: vec![&src, &diff], threads: n as u32 });
            let d = if s == 0 {
                &diff
            } else {
                list.push(Pass { entry: "box_rows", params: params.clone(), buffers: vec![&diff, &tmp], threads: n as u32 });
                list.push(Pass { entry: "box_cols", params: params.clone(), buffers: vec![&tmp, &dist], threads: n as u32 });
                &dist
            };
            list.push(Pass { entry: "nlm_add", params, buffers: vec![&src, d, &acc, &wsum, &wmax, &lutb], threads: n as u32 });
        }
    }
    list.push(Pass { entry: "nlm_end", params: vec![w as u32, h as u32], buffers: vec![&src, &acc, &wsum, &wmax, &res], threads: n as u32 });
    c.run(&list, &res, bytemuck::cast_slice_mut(out)).is_some()
}

/// `restore::bilateral` here, into `out`: `taps` are (dx, dy, spatial weight) in the processor's order. `false` when not done here.
#[allow(clippy::too_many_arguments)]
pub fn bilateral(p: &[f32], reference: &[f32], out: &mut [f32], w: usize, h: usize, taps: &[(i32, i32, f32)], inv_r2: f32, exp: ExpTable) -> bool {
    let ExpTable { table: lut, scale, max: max_t } = exp;
    let n = w * h;
    if n * taps.len() < 4_000_000 {
        return false;
    }
    let Some(c) = card() else { return false };
    if !c.fits(n * 4) {
        return false;
    }
    let _one = c.busy.lock().unwrap();
    let t: Vec<u32> = taps.iter().flat_map(|&(dx, dy, sw)| [dx as u32, dy as u32, sw.to_bits()]).collect();
    let (src, refb, tb, lutb, res) = (c.storage(bytemuck::cast_slice(p)), c.storage(bytemuck::cast_slice(reference)), c.storage(bytemuck::cast_slice(&t)), c.storage(bytemuck::cast_slice(lut)), c.scratch(n as u64 * 4));
    let params = vec![w as u32, h as u32, taps.len() as u32, f32s(inv_r2), f32s(scale), f32s(max_t), lut.len() as u32];
    c.run(&[Pass { entry: "bilateral", params, buffers: vec![&src, &refb, &tb, &lutb, &res], threads: n as u32 }], &res, bytemuck::cast_slice_mut(out)).is_some()
}

/// `restore::smooth_along_edges` here, into `out`: `taps` are (offset along the edge, weight), `inv_ws` one over their sum. `false`
/// when not done here.
pub fn smooth_along_edges(p: &[f32], out: &mut [f32], w: usize, h: usize, taps: &[(f32, f32)], inv_ws: f32, passes: usize) -> bool {
    let n = w * h;
    if n * passes < 1_000_000 {
        return false;
    }
    let Some(c) = card() else { return false };
    if !c.fits(n * 4) {
        return false;
    }
    let _one = c.busy.lock().unwrap();
    let t: Vec<f32> = taps.iter().flat_map(|&(o, wt)| [o, wt]).collect();
    let (a, b, tb) = (c.storage(bytemuck::cast_slice(p)), c.scratch(n as u64 * 4), c.storage(bytemuck::cast_slice(&t)));
    let params = vec![w as u32, h as u32, taps.len() as u32, f32s(inv_ws)];
    let list: Vec<Pass> = (0..passes).map(|i| Pass { entry: "edge_smooth", params: params.clone(), buffers: if i % 2 == 0 { vec![&a, &b, &tb] } else { vec![&b, &a, &tb] }, threads: n as u32 }).collect();
    let last = if passes % 2 == 1 { &b } else { &a };
    c.run(&list, last, bytemuck::cast_slice_mut(out)).is_some()
}

/// The kernels. Every entry point reads its parameters from binding 0 (sixteen words, as `Pass::params`) and its buffers from 1 on;
/// the index of the invocation is `idx()`.
const SHADER: &str = r#"
struct P { u: array<vec4<u32>, 4> }
@group(0) @binding(0) var<uniform> prm: P;
fn pu(i: u32) -> u32 { return prm.u[i / 4u][i % 4u]; }
fn pi(i: u32) -> i32 { return bitcast<i32>(pu(i)); }
fn pf(i: u32) -> f32 { return bitcast<f32>(pu(i)); }
fn idx(g: vec3<u32>, n: vec3<u32>) -> u32 { return g.x + g.y * n.x * 256u; }

// ---------------------------------------------------------------- blur: w, h, ch, r, taps, clamp
@group(0) @binding(1) var<storage, read> b_in: array<f32>;
@group(0) @binding(2) var<storage, read_write> b_out: array<f32>;
@group(0) @binding(3) var<storage, read> b_k: array<f32>;
@group(0) @binding(1) var<storage, read> b4_in: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> b4_out: array<vec4<f32>>;

@compute @workgroup_size(256)
fn blur_h(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u); let ch = pu(2u); let r = pi(3u); let taps = pu(4u); let cl = pu(5u);
    if (i >= w * h * ch) { return; }
    let c = select(i % ch, 0u, ch == 1u); let px = select(i / ch, i, ch == 1u);
    let x = i32(px % w); let y = px / w; let row = y * w;
    var acc = 0.0;
    for (var k = 0u; k < taps; k = k + 1u) {
        var xx = x + i32(k) - r;
        if (cl == 1u) { xx = clamp(xx, 0, i32(w) - 1); } else if (xx < 0 || xx >= i32(w)) { continue; }
        acc = acc + b_in[(row + u32(xx)) * ch + c] * b_k[k];
    }
    b_out[i] = acc;
}

@compute @workgroup_size(256)
fn blur_v(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u); let ch = pu(2u); let r = pi(3u); let taps = pu(4u); let cl = pu(5u);
    if (i >= w * h * ch) { return; }
    let c = select(i % ch, 0u, ch == 1u); let px = select(i / ch, i, ch == 1u);
    let x = px % w; let y = i32(px / w);
    var acc = 0.0;
    for (var k = 0u; k < taps; k = k + 1u) {
        var yy = y + i32(k) - r;
        if (cl == 1u) { yy = clamp(yy, 0, i32(h) - 1); } else if (yy < 0 || yy >= i32(h)) { continue; }
        acc = acc + b_in[(u32(yy) * w + x) * ch + c] * b_k[k];
    }
    b_out[i] = acc;
}

// Vectorized RGBA blur: 4x fewer invocations and coalesced 128-bit loads/stores (no integer division by 4 per thread).
@compute @workgroup_size(256)
fn blur_h4(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u); let r = pi(3u); let taps = pu(4u); let cl = pu(5u);
    if (i >= w * h) { return; }
    let x = i32(i % w); let row = (i / w) * w;
    var acc = vec4<f32>(0.0);
    for (var k = 0u; k < taps; k = k + 1u) {
        var xx = x + i32(k) - r;
        if (cl == 1u) { xx = clamp(xx, 0, i32(w) - 1); } else if (xx < 0 || xx >= i32(w)) { continue; }
        acc = acc + b4_in[row + u32(xx)] * b_k[k];
    }
    b4_out[i] = acc;
}

@compute @workgroup_size(256)
fn blur_v4(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u); let r = pi(3u); let taps = pu(4u); let cl = pu(5u);
    if (i >= w * h) { return; }
    let x = i % w; let y = i32(i / w);
    var acc = vec4<f32>(0.0);
    for (var k = 0u; k < taps; k = k + 1u) {
        var yy = y + i32(k) - r;
        if (cl == 1u) { yy = clamp(yy, 0, i32(h) - 1); } else if (yy < 0 || yy >= i32(h)) { continue; }
        acc = acc + b4_in[u32(yy) * w + x] * b_k[k];
    }
    b4_out[i] = acc;
}
// ---------------------------------------------------------------- relax: w, n, step
@group(0) @binding(1) var<storage, read_write> r_v: array<f32>;
@group(0) @binding(2) var<storage, read_write> r_lap: array<f32>;
@group(0) @binding(3) var<storage, read> r_mask: array<u32>;
@group(0) @binding(4) var<storage, read> r_lohi: array<f32>;

fn mask_of(i: u32) -> u32 { return (r_mask[i / 4u] >> ((i % 4u) * 8u)) & 255u; }
fn nb(i: u32, m: u32, k: u32, w: u32) -> u32 {
    if (((m >> k) & 1u) == 0u) { return i; }
    if (k == 0u) { return i - 1u; }
    if (k == 1u) { return i + 1u; }
    if (k == 2u) { return i - w; }
    return i + w;
}

@compute @workgroup_size(256)
fn relax_lap(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let n = pu(1u);
    if (i >= n) { return; }
    let m = mask_of(i);
    if ((m & 16u) == 0u) { r_lap[i] = 0.0; return; }
    r_lap[i] = r_v[nb(i, m, 0u, w)] + r_v[nb(i, m, 1u, w)] + r_v[nb(i, m, 2u, w)] + r_v[nb(i, m, 3u, w)] - 4.0 * r_v[i];
}

@compute @workgroup_size(256)
fn relax_step(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let n = pu(1u); let step = pf(2u);
    if (i >= n) { return; }
    let m = mask_of(i);
    if ((m & 16u) == 0u) { return; }
    let bi = r_lap[nb(i, m, 0u, w)] + r_lap[nb(i, m, 1u, w)] + r_lap[nb(i, m, 2u, w)] + r_lap[nb(i, m, 3u, w)] - 4.0 * r_lap[i];
    r_v[i] = clamp(r_v[i] - bi * step, r_lohi[2u * i], r_lohi[2u * i + 1u]);
}

// ---------------------------------------------------------------- non-local means: w, h, dx, dy, r, inv_h2, lut scale, lut max, lut len
@group(0) @binding(1) var<storage, read> n_src: array<f32>;
@group(0) @binding(2) var<storage, read_write> n_out: array<f32>;

@compute @workgroup_size(256)
fn nlm_diff(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u);
    if (i >= w * h) { return; }
    let x = i32(i % w); let y = i32(i / w);
    let sx = clamp(x + pi(2u), 0, i32(w) - 1); let sy = clamp(y + pi(3u), 0, i32(h) - 1);
    let d = n_src[i] - n_src[u32(sy) * w + u32(sx)];
    n_out[i] = d * d;
}

// Coalesced per-pixel horizontal box sum (all w*h threads active; far faster than 1-thread-per-row serial loops on GPU).
@compute @workgroup_size(256)
fn box_rows(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u); let r = pi(4u);
    if (i >= w * h) { return; }
    let x = i32(i % w); let base = (i / w) * w; let wi = i32(w) - 1;
    let inv = 1.0 / f32(2 * r + 1);
    var s = n_src[base + u32(clamp(x - r, 0, wi))];
    for (var k = -r + 1; k <= r; k = k + 1) { s = s + n_src[base + u32(clamp(x + k, 0, wi))]; }
    n_out[i] = s * inv;
}

@compute @workgroup_size(256)
fn box_cols(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u); let r = pi(4u);
    if (i >= w * h) { return; }
    let x = i % w; let y = i32(i / w); let hi = i32(h) - 1;
    let inv = 1.0 / f32(2 * r + 1);
    var s = n_src[u32(clamp(y - r, 0, hi)) * w + x];
    for (var k = -r + 1; k <= r; k = k + 1) { s = s + n_src[u32(clamp(y + k, 0, hi)) * w + x]; }
    n_out[i] = s * inv;
}

@group(0) @binding(1) var<storage, read_write> z_a: array<f32>;
@group(0) @binding(2) var<storage, read_write> z_b: array<f32>;
@group(0) @binding(3) var<storage, read_write> z_c: array<f32>;

@compute @workgroup_size(256)
fn zero3(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    if (i >= pu(0u) * pu(1u)) { return; }
    z_a[i] = 0.0; z_b[i] = 0.0; z_c[i] = 0.0;
}

@group(0) @binding(1) var<storage, read> a_src: array<f32>;
@group(0) @binding(2) var<storage, read> a_dist: array<f32>;
@group(0) @binding(3) var<storage, read_write> a_acc: array<f32>;
@group(0) @binding(4) var<storage, read_write> a_ws: array<f32>;
@group(0) @binding(5) var<storage, read_write> a_wm: array<f32>;
@group(0) @binding(6) var<storage, read> a_lut: array<f32>;

fn neg_exp(t: f32, scale: f32, max_t: f32, len: u32) -> f32 {
    if (t >= max_t) { return 0.0; }
    return a_lut[min(u32(t * scale), len - 1u)];
}

@compute @workgroup_size(256)
fn nlm_add(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u);
    if (i >= w * h) { return; }
    let x = i32(i % w); let y = i32(i / w);
    let sx = clamp(x + pi(2u), 0, i32(w) - 1); let sy = clamp(y + pi(3u), 0, i32(h) - 1);
    let wgt = neg_exp(a_dist[i] * pf(5u), pf(6u), pf(7u), pu(8u));
    a_acc[i] = a_acc[i] + wgt * a_src[u32(sy) * w + u32(sx)];
    a_ws[i] = a_ws[i] + wgt;
    a_wm[i] = max(a_wm[i], wgt);
}

@group(0) @binding(1) var<storage, read> e_src: array<f32>;
@group(0) @binding(2) var<storage, read> e_acc: array<f32>;
@group(0) @binding(3) var<storage, read> e_ws: array<f32>;
@group(0) @binding(4) var<storage, read> e_wm: array<f32>;
@group(0) @binding(5) var<storage, read_write> e_out: array<f32>;

@compute @workgroup_size(256)
fn nlm_end(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    if (i >= pu(0u) * pu(1u)) { return; }
    let m = max(e_wm[i], 1e-3);
    e_out[i] = (e_acc[i] + m * e_src[i]) / (e_ws[i] + m);
}

// ---------------------------------------------------------------- bilateral: w, h, taps, inv_r2, lut scale, lut max, lut len
@group(0) @binding(1) var<storage, read> l_src: array<f32>;
@group(0) @binding(2) var<storage, read> l_ref: array<f32>;
@group(0) @binding(3) var<storage, read> l_taps: array<u32>;
@group(0) @binding(4) var<storage, read> l_lut: array<f32>;
@group(0) @binding(5) var<storage, read_write> l_out: array<f32>;

@compute @workgroup_size(256)
fn bilateral(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u);
    if (i >= w * h) { return; }
    let x = i32(i % w); let y = i32(i / w);
    let c = l_ref[i];
    let inv_r2 = pf(3u); let scale = pf(4u); let max_t = pf(5u); let len = pu(6u);
    var sum = 0.0; var ws = 0.0;
    for (var k = 0u; k < pu(2u); k = k + 1u) {
        let dx = bitcast<i32>(l_taps[3u * k]); let dy = bitcast<i32>(l_taps[3u * k + 1u]); let sw = bitcast<f32>(l_taps[3u * k + 2u]);
        let j = u32(clamp(y + dy, 0, i32(h) - 1)) * w + u32(clamp(x + dx, 0, i32(w) - 1));
        let d = l_ref[j] - c;
        let t = d * d * inv_r2;
        var rw = 0.0;
        if (t < max_t) { rw = l_lut[min(u32(t * scale), len - 1u)]; }
        let wgt = sw * rw;
        sum = sum + wgt * l_src[j];
        ws = ws + wgt;
    }
    l_out[i] = sum / ws;
}

// ---------------------------------------------------------------- smoothing along edges: w, h, taps, inv_ws
@group(0) @binding(1) var<storage, read> s_in: array<f32>;
@group(0) @binding(2) var<storage, read_write> s_out: array<f32>;
@group(0) @binding(3) var<storage, read> s_taps: array<f32>;

fn s_at(x: i32, y: i32, w: u32, h: u32) -> f32 {
    return s_in[u32(clamp(y, 0, i32(h) - 1)) * w + u32(clamp(x, 0, i32(w) - 1))];
}

@compute @workgroup_size(256)
fn edge_smooth(@builtin(global_invocation_id) g: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = idx(g, nw);
    let w = pu(0u); let h = pu(1u);
    if (i >= w * h) { return; }
    let x = i32(i % w); let y = i32(i / w);
    let centre = s_in[i];
    let gx = (s_at(x + 1, y - 1, w, h) + 2.0 * s_at(x + 1, y, w, h) + s_at(x + 1, y + 1, w, h)) - (s_at(x - 1, y - 1, w, h) + 2.0 * s_at(x - 1, y, w, h) + s_at(x - 1, y + 1, w, h));
    let gy = (s_at(x - 1, y + 1, w, h) + 2.0 * s_at(x, y + 1, w, h) + s_at(x + 1, y + 1, w, h)) - (s_at(x - 1, y - 1, w, h) + 2.0 * s_at(x, y - 1, w, h) + s_at(x + 1, y - 1, w, h));
    let mag2 = gx * gx + gy * gy;
    if (mag2 < 64.0) { s_out[i] = centre; return; }
    let mag = sqrt(mag2);
    let inv_mag = 1.0 / mag;
    let tx = -gy * inv_mag; let ty = gx * inv_mag;
    var sum = 0.0;
    for (var k = 0u; k < pu(2u); k = k + 1u) {
        let tf = s_taps[2u * k]; let wgt = s_taps[2u * k + 1u];
        let sx = f32(x) + tx * tf; let sy = f32(y) + ty * tf;
        let x0 = floor(sx); let y0 = floor(sy);
        let fx = sx - x0; let fy = sy - y0;
        let xi = i32(x0); let yi = i32(y0);
        let a = s_at(xi, yi, w, h) + (s_at(xi + 1, yi, w, h) - s_at(xi, yi, w, h)) * fx;
        let b = s_at(xi, yi + 1, w, h) + (s_at(xi + 1, yi + 1, w, h) - s_at(xi, yi + 1, w, h)) * fx;
        sum = sum + wgt * (a + (b - a) * fy);
    }
    let k = min(mag * (1.0 / 48.0), 1.0);
    s_out[i] = centre + (sum * pf(3u) - centre) * k;
}
"#;

#[cfg(test)]
mod tests {
    use crate::img::Img;
    use crate::restore::{self, Plane};

    /// A picture with something of everything: gradients, edges and noise.
    fn picture(w: usize, h: usize) -> Img {
        let mut s = 0x9e37_79b9u32;
        let mut im = Img::new(w, h);
        for (i, p) in im.px.iter_mut().enumerate() {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let n = (s >> 8) as f32 / (1u32 << 24) as f32 * 0.05;
            let edge = if (x - 0.5).abs() + (y - 0.4).abs() < 0.25 { 0.6 } else { 0.0 };
            let a = (0.3 + 0.7 * y).min(1.0);
            *p = [((x + edge + n).min(1.0)) * a, ((y + n).min(1.0)) * a, (0.5 * (1.0 - x) + n) * a, a];
        }
        im
    }

    fn max_diff(a: &[f32], b: &[f32]) -> f32 {
        assert_eq!(a.len(), b.len());
        a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
    }

    /// What the graphics card makes of every edit it does is what the processor makes of it, to far less than a level of an 8-bit
    /// file. (Without a card with compute shaders there is nothing to compare: the test says so and passes.)
    #[test]
    fn the_card_gives_what_the_processor_gives() {
        super::warm();
        if !matches!(super::found(), Some(Some(_))) {
            eprintln!("no graphics card for the edits here: nothing to compare");
            return;
        }
        let im = picture(1024, 768);
        let both = |f: &dyn Fn() -> Vec<f32>| {
            let before = super::RUNS.load(super::Relaxed);
            let on_card = f();
            assert!(super::RUNS.load(super::Relaxed) > before, "the card did not do it");
            (on_card, super::on_processor(f))
        };
        // the blurs (in 0..1)
        let (g, c) = both(&|| crate::img::blur(&im, 2.5).px.into_iter().flatten().collect());
        assert!(max_diff(&g, &c) < 1e-5, "blur: {}", max_diff(&g, &c));
        let plane = Plane { w: im.w, h: im.h, v: im.px.iter().map(|p| p[1] * 255.0).collect() };
        let (g, c) = both(&|| restore::gauss_blur(&plane, 6.0).v);
        assert!(max_diff(&g, &c) < 1e-3, "gauss blur: {}", max_diff(&g, &c));
        // the relaxing passes of the deband (in levels): links to every neighbor but at the borders, bounds of half a level
        let (w, h) = (im.w, im.h);
        let start: Vec<f32> = plane.v.iter().map(|v| v.round()).collect();
        let ok = vec![true; w * h];
        let links: Vec<u8> = (0..w * h).map(|i| (if i % w > 0 { 1 } else { 0 }) | (if i % w + 1 < w { 2 } else { 0 }) | (if i >= w { 4 } else { 0 }) | (if i + w < w * h { 8 } else { 0 })).collect();
        let lohi: Vec<[f32; 2]> = start.iter().map(|&v| [v - 0.5, v + 0.5]).collect();
        let relaxed = || {
            let mut v = start.clone();
            crate::deband::relax(&mut v, &ok, &links, &lohi, w, 24);
            v
        };
        let (g, c) = both(&relaxed);
        assert!(max_diff(&g, &c) < 0.01, "relax: {}", max_diff(&g, &c));
        // the denoise (both kinds) and the anti-alias, through the whole edit (in 0..1)
        let nl = restore::Denoise { mask: restore::Mask::off(), ..Default::default() };
        let (g, c) = both(&|| restore::denoise(&im, &nl).px.into_iter().flatten().collect());
        assert!(max_diff(&g, &c) < 1e-4, "non-local means: {}", max_diff(&g, &c));
        let bi = restore::Denoise { kind: restore::DenoiseKind::Bilateral, ..nl };
        let (g, c) = both(&|| restore::denoise(&im, &bi).px.into_iter().flatten().collect());
        assert!(max_diff(&g, &c) < 1e-4, "bilateral: {}", max_diff(&g, &c));
        let aa = restore::AntiAlias { mask: restore::Mask::off(), ..Default::default() };
        let (g, c) = both(&|| restore::antialias(&im, &aa).px.into_iter().flatten().collect());
        assert!(max_diff(&g, &c) < 1e-4, "anti-alias: {}", max_diff(&g, &c));
    }
}
