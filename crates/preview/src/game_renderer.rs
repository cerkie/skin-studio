//! Renders a `game::scene::Frame`: skin sprites in one instanced draw per run, slider bodies with a depth buffer
//! (depth pre-pass, then color at the nearest depth, written once per pixel, so overlapping parts of one slider never blend twice).
use bytemuck::{Pod, Zeroable};
use game::scene::{Frame, Op, SliderGeom};

use crate::Instance;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    viewport: [f32; 2],
    sheet: [f32; 2],
    scale: [f32; 4],
    vp: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct SliderInst {
    border: [f32; 4],
    outer: [f32; 4],
    inner: [f32; 4],
    misc: [f32; 4],
}

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth24PlusStencil8;
const SAMPLES: u32 = 4;

pub struct GameRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    bg_pipe: wgpu::RenderPipeline,
    bg_blur_pipe: wgpu::RenderPipeline,
    ui_blit_pipe: wgpu::RenderPipeline,
    sprite_pipe: wgpu::RenderPipeline,
    add_pipe: wgpu::RenderPipeline,
    prepass_pipe: wgpu::RenderPipeline,
    body_pipe: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    ui_bind_group: Option<(u64, wgpu::BindGroup)>,
    bg_bind_group: Option<wgpu::BindGroup>,
    bg_tex: Option<wgpu::Texture>,
    bg_dims: (u32, u32),
    /// 16-bit float ping-pong textures and bind groups for instant, band-free GPU Gaussian background blur.
    bg_blur_gpu: Option<BgBlurGpu>,
    pub bg_dim: f32,
    pub bg_blur: f32,
    bg_blur_built: f32,
    vp: [f32; 4],
    globals: wgpu::Buffer,
    last_globals: Option<[u8; std::mem::size_of::<Globals>()]>,
    instances: wgpu::Buffer,
    inst_cap: usize,
    slider_insts: wgpu::Buffer,
    slider_cap: usize,
    verts: wgpu::Buffer,
    /// The exact growing and shrinking ends of the slider bodies, rebuilt every frame.
    dyn_verts: wgpu::Buffer,
    dyn_cap: usize,
    dyn_scratch: Vec<[f32; 4]>,
    /// Per slider of the frame: the ranges of `dyn_scratch` to draw (at most head and tail: zero heap allocations per frame).
    dyn_ranges: Vec<[Option<std::ops::Range<u32>>; 2]>,
    /// First vertex of each slider's geometry in `verts`.
    base: Vec<u32>,
    depth: wgpu::TextureView,
    msaa: wgpu::TextureView,
    format: wgpu::TextureFormat,
    scratch: Vec<Instance>,
    sinst: Vec<SliderInst>,
    sheet_tex: wgpu::Texture,
    sheet_size: (u32, u32),
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pub size: (u32, u32),
    pub scale: f32,
    /// Pixel position of the view's top-left corner.
    pub origin: [f32; 2],
}

fn blend() -> wgpu::BlendState {
    let c = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add };
    wgpu::BlendState { color: c, alpha: c }
}

fn msaa_tex(device: &wgpu::Device, size: (u32, u32), format: wgpu::TextureFormat) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("msaa"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn depth_tex(device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl GameRenderer {
    /// `sheet` is premultiplied RGBA8 of `sheet_size`; `geoms` the slider meshes; `scale` the view-to-pixel factor.
    #[allow(clippy::too_many_arguments)]
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, format: wgpu::TextureFormat, size: (u32, u32), sheet: &[u8], sheet_size: (u32, u32), geoms: &[Option<SliderGeom>], scale: f32) -> Self {
        let spare = take(&SPARE, |s| s.device == device && s.format == format);
        let SheetTexture { tex, alloc: alloc_size } = sheet_texture(&device, &queue, sheet, sheet_size);
        let view = tex.create_view(&Default::default());
        let sampler = spare.as_ref().map(|s| s.sampler.clone()).unwrap_or_else(|| device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() }));
        let globals = spare.as_ref().map(|s| s.globals.clone()).unwrap_or_else(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("globals"),
                size: std::mem::size_of::<Globals>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let Pipes { bg_pipe, bg_blur_pipe, ui_blit_pipe, sprite_pipe, add_pipe, prepass_pipe, body_pipe, bgl } = pipes(&device, format);
        let bind_group = bind(&device, &bgl, &globals, &view, &sampler);
        // all slider meshes in one static buffer
        let mut all: Vec<[f32; 4]> = Vec::new();
        let mut base = Vec::new();
        for g in geoms {
            base.push(all.len() as u32);
            if let Some(g) = g {
                all.extend_from_slice(&g.verts);
            }
        }
        // filled while mapped: `Queue::write_buffer` would copy the meshes while it holds the queue (see `sheet_texture`)
        let verts = device.create_buffer(&wgpu::BufferDescriptor { label: Some("slider verts"), size: (all.len().max(1) * 16) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: true });
        if !all.is_empty() {
            verts.slice(..).get_mapped_range_mut().expect("mapped at creation").slice(..all.len() * 16).copy_from_slice(bytemuck::cast_slice(&all));
        }
        verts.unmap();
        let mut dyn_cap = 1 << 16;
        let mut inst_cap = 65536;
        let mut slider_cap = 256;
        let (dyn_verts, instances, slider_insts, depth, msaa) = match spare {
            Some(s) => {
                dyn_cap = (s.dyn_verts.size() as usize) / 16;
                inst_cap = (s.instances.size() as usize) / std::mem::size_of::<Instance>();
                slider_cap = (s.slider_insts.size() as usize) / std::mem::size_of::<SliderInst>();
                let (depth, msaa) = if s.size == size { (s.depth, s.msaa) } else { (depth_tex(&device, size), msaa_tex(&device, size, format)) };
                (s.dyn_verts, s.instances, s.slider_insts, depth, msaa)
            }
            None => (
                device.create_buffer(&wgpu::BufferDescriptor { label: Some("slider ends"), size: (dyn_cap * 16) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
                device.create_buffer(&wgpu::BufferDescriptor { label: Some("instances"), size: (inst_cap * std::mem::size_of::<Instance>()) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
                device.create_buffer(&wgpu::BufferDescriptor { label: Some("slider instances"), size: (slider_cap * std::mem::size_of::<SliderInst>()) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
                depth_tex(&device, size),
                msaa_tex(&device, size, format),
            ),
        };
        GameRenderer { device, queue, bg_pipe, bg_blur_pipe, ui_blit_pipe, sprite_pipe, add_pipe, prepass_pipe, body_pipe, bind_group, ui_bind_group: None, bg_bind_group: None, bg_tex: None, bg_dims: (0, 0), bg_blur_gpu: None, bg_dim: 1.0, bg_blur: 0.0, bg_blur_built: -1.0, vp: [0.0, 0.0, size.0 as f32, size.1 as f32], globals, last_globals: None, instances, inst_cap, slider_insts, slider_cap, verts, dyn_verts, dyn_cap, dyn_scratch: Vec::new(), dyn_ranges: Vec::new(), base, depth, msaa, format, scratch: Vec::new(), sinst: Vec::new(), sheet_tex: tex, sheet_size: alloc_size, bgl, sampler, size, scale, origin: [0.0, 0.0] }
    }

    /// Replace the static slider mesh buffer in-place (e.g. after live CS/AR/HR changes without reloading audio).
    pub fn set_geoms(&mut self, geoms: &[Option<SliderGeom>]) {
        let mut all: Vec<[f32; 4]> = Vec::new();
        self.base.clear();
        for g in geoms {
            self.base.push(all.len() as u32);
            if let Some(g) = g {
                all.extend_from_slice(&g.verts);
            }
        }
        let need = (all.len().max(1) * 16) as u64;
        if need > self.verts.size() {
            self.verts = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("slider verts"),
                size: need,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if !all.is_empty() {
            self.queue.write_buffer(&self.verts, 0, bytemuck::cast_slice(&all));
        }
    }

    /// Fast-path GPU sub-upload for followpoint atlas refreshes at row `y0`: zero base-sheet copy and zero texture reallocation.
    /// Returns `false` if the region exceeds the current texture capacity (caller falls back to `set_sheet`).
    pub fn update_sheet_region(&mut self, y0: u32, rgba: &[u8], size: (u32, u32)) -> bool {
        if size.0 == 0 || size.1 == 0 {
            return true;
        }
        if size.0 > self.sheet_size.0 || y0 + size.1 > self.sheet_size.1 {
            return false;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.sheet_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.0 * 4), rows_per_image: Some(size.1) },
            wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        );
        true
    }

    /// Replace the skin sheet (allocating vertical headroom so subsequent follow-point refreshes hit `update_sheet_region`).
    pub fn set_sheet(&mut self, sheet: &[u8], sheet_size: (u32, u32)) {
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if sheet_size.0.max(2048).min(max_dim) > self.sheet_size.0 || sheet_size.1 > self.sheet_size.1 {
            self.use_sheet(sheet_texture(&self.device, &self.queue, sheet, sheet_size));
            return;
        }
        self.queue.write_texture(
            self.sheet_tex.as_image_copy(),
            sheet,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(sheet_size.0 * 4), rows_per_image: Some(sheet_size.1) },
            wgpu::Extent3d { width: sheet_size.0, height: sheet_size.1, depth_or_array_layers: 1 },
        );
    }

    /// Draws with a sheet made by `sheet_texture` from now on (nothing is copied here).
    pub fn use_sheet(&mut self, t: SheetTexture) {
        let view = t.tex.create_view(&Default::default());
        self.bind_group = bind(&self.device, &self.bgl, &self.globals, &view, &self.sampler);
        let old = SheetTexture { tex: std::mem::replace(&mut self.sheet_tex, t.tex), alloc: std::mem::replace(&mut self.sheet_size, t.alloc) };
        keep(&SHEET, (self.device.clone(), old));
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Upload or clear the map background image (straight RGBA8) drawn dimmed/blurred behind the playfield.
    pub fn set_background(&mut self, bg: Option<std::sync::Arc<(Vec<u8>, u32, u32)>>) {
        let Some(src) = bg.filter(|b| b.1 > 0 && b.2 > 0) else {
            self.bg_bind_group = None;
            self.bg_tex = None;
            self.bg_dims = (0, 0);
            self.bg_blur_gpu = None;
            self.bg_blur_built = -1.0;
            return;
        };
        let (w, h) = (src.1, src.2);
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("map background"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            tex.as_image_copy(),
            &src.0,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        let view = tex.create_view(&Default::default());
        self.bg_bind_group = Some(bind(&self.device, &self.bgl, &self.globals, &view, &self.sampler));
        self.bg_tex = Some(tex);
        self.bg_dims = (w, h);
        self.bg_blur_gpu = None;
        self.bg_blur_built = -1.0;
    }

    /// Set background blur amount (0 = sharp, 1 = strong lazer-style GPU Gaussian blur in 16-bit float).
    pub fn set_bg_blur(&mut self, blur: f32) {
        self.bg_blur = blur.clamp(0.0, 1.0);
    }

    /// Lazily create the two `Rgba16Float` ping-pong targets for instant band-free GPU blur.
    fn ensure_bg_blur_gpu(&mut self) {
        if self.bg_blur_gpu.is_some() {
            return;
        }
        let Some(src_tex) = &self.bg_tex else { return };
        let (sw, sh) = self.bg_dims;
        let scale = (sw.max(sh) as f32 / 1280.0).max(1.0);
        let bw = ((sw as f32 / scale).round() as u32).max(1);
        let bh = ((sh as f32 / scale).round() as u32).max(1);
        let mk_tex = |label| {
            let t = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: bw, height: bh, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            (t, v)
        };
        let mk_buf = |label| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: std::mem::size_of::<Globals>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let (tex_a, view_a) = mk_tex("bg blur a");
        let (tex_b, view_b) = mk_tex("bg blur b");
        let buf_h = mk_buf("bg blur h");
        let buf_v = mk_buf("bg blur v");
        let src_view = src_tex.create_view(&Default::default());
        let bg_h = bind(&self.device, &self.bgl, &buf_h, &src_view, &self.sampler);
        let bg_v = bind(&self.device, &self.bgl, &buf_v, &view_a, &self.sampler);
        let draw_bg = bind(&self.device, &self.bgl, &self.globals, &view_b, &self.sampler);
        self.bg_blur_gpu = Some(BgBlurGpu { _tex_a: tex_a, view_a, _tex_b: tex_b, view_b, size: (bw, bh), buf_h, buf_v, bg_h, bg_v, draw_bg });
    }
    /// Place the 640x480 playfield inside the target, centered in `(x, y, w, h)` in pixels.
    /// The background and scissor fill the entire viewport (no pillarboxes).
    pub fn set_viewport(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.vp = [x, y, w.max(1.0), h.max(1.0)];
        self.scale = (w / 640.0).min(h / 480.0).max(0.01);
        self.origin = [x + (w - 640.0 * self.scale) / 2.0, y + (h - 480.0 * self.scale) / 2.0];
    }

    /// HUD anchor bounds `[left, top, right, bottom]` in 640x480 view units: tracks the viewport edges,
    /// clamped horizontally to a centered 16:9 safe zone when the strip is wider than 16:9 (e.g. with the Motion dock open)
    /// so HUD elements keep natural osu! proportions without pillarboxing the background.
    pub fn view_bounds(&self) -> [f32; 4] {
        let inv = 1.0 / self.scale.max(0.01);
        let max_w = self.vp[3] * (16.0 / 9.0);
        let (hx, hw) = if self.vp[2] > max_w {
            (self.vp[0] + (self.vp[2] - max_w) * 0.5, max_w)
        } else {
            (self.vp[0], self.vp[2])
        };
        [
            (hx - self.origin[0]) * inv,
            (self.vp[1] - self.origin[1]) * inv,
            (hx + hw - self.origin[0]) * inv,
            (self.vp[1] + self.vp[3] - self.origin[1]) * inv,
        ]
    }

    pub fn resize(&mut self, size: (u32, u32)) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.depth = depth_tex(&self.device, size);
        self.msaa = msaa_tex(&self.device, size, self.format);
    }

    /// Bind (or clear) a pre-rendered premultiplied-alpha UI layer texture to composite at the end of the single gameplay render pass.
    pub fn set_ui_overlay(&mut self, view: Option<&wgpu::TextureView>, id: u64) {
        match view {
            Some(v) => {
                if self.ui_bind_group.as_ref().is_none_or(|(k, _)| *k != id) {
                    let bg = bind(&self.device, &self.bgl, &self.globals, v, &self.sampler);
                    self.ui_bind_group = Some((id, bg));
                }
            }
            None => self.ui_bind_group = None,
        }
    }

    /// Draw `frame` into `view` on its own command encoder (used by standalone/offscreen callers).
    pub fn render(&mut self, view: &wgpu::TextureView, frame: &Frame, geoms: &[Option<SliderGeom>], clear: [f64; 4]) {
        let mut enc = self.device.create_command_encoder(&Default::default());
        self.render_into(&mut enc, view, frame, geoms, clear);
        self.queue.submit(Some(enc.finish()));
    }

    /// Encode `frame` into an existing `CommandEncoder` so gameplay and UI share a single render pass and `queue.submit`.
    pub fn render_into(&mut self, enc: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, frame: &Frame, geoms: &[Option<SliderGeom>], clear: [f64; 4]) {
        let ss = self.scale;
        let bg_bright = (1.0 - self.bg_dim).clamp(0.0, 1.0);
        let g = Globals { viewport: [self.size.0 as f32, self.size.1 as f32], sheet: [self.sheet_size.0 as f32, self.sheet_size.1 as f32], scale: [ss, self.origin[0], self.origin[1], bg_bright], vp: self.vp };
        let gbytes: [u8; std::mem::size_of::<Globals>()] = *bytemuck::cast_ref(&g);
        if self.last_globals != Some(gbytes) {
            self.queue.write_buffer(&self.globals, 0, &gbytes);
            self.last_globals = Some(gbytes);
        }
        let need_blur = bg_bright > 0.001 && self.bg_blur > 0.001 && self.bg_tex.is_some();
        let mut run_blur_pass = false;
        if need_blur {
            self.ensure_bg_blur_gpu();
            if (self.bg_blur_built - self.bg_blur).abs() > 1e-4 {
                if let Some(bgpu) = &self.bg_blur_gpu {
                    let sigma = (self.bg_blur * 42.0).max(0.25);
                    let (bw, bh) = (bgpu.size.0 as f32, bgpu.size.1 as f32);
                    let gh = Globals { viewport: [bw, bh], sheet: [bw, bh], scale: [1.0, 0.0, 0.0, 1.0], vp: [1.0 / bw, 0.0, sigma, 0.0] };
                    let gv = Globals { viewport: [bw, bh], sheet: [bw, bh], scale: [1.0, 0.0, 0.0, 1.0], vp: [0.0, 1.0 / bh, sigma, 0.0] };
                    self.queue.write_buffer(&bgpu.buf_h, 0, bytemuck::bytes_of(&gh));
                    self.queue.write_buffer(&bgpu.buf_v, 0, bytemuck::bytes_of(&gv));
                    self.bg_blur_built = self.bg_blur;
                    run_blur_pass = true;
                }
            }
        }
        self.scratch.clear();
        for s in &frame.sprites {
            let (tint, c) = match s.tint {
                Some(c) => (1.0, [c[0], c[1], c[2], 1.0]),
                None => (0.0, [0.0; 4]),
            };
            self.scratch.push(Instance {
                pos: [s.pos[0] * ss + self.origin[0], s.pos[1] * ss + self.origin[1]],
                half_size: [s.half[0] * ss, s.half[1] * ss],
                rot_alpha: [s.rot, s.alpha],
                uv: s.rect,
                color: c,
                params: [tint, 0.0, 0.0, 0.0],
                ..Default::default()
            });
        }
        let n = self.scratch.len();
        if n > self.inst_cap {
            self.inst_cap = n.next_power_of_two();
            self.instances = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instances"),
                size: (self.inst_cap * std::mem::size_of::<Instance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if n > 0 {
            self.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.scratch));
        }
        self.sinst.clear();
        for s in &frame.sliders {
            self.sinst.push(SliderInst {
                border: [s.border[0], s.border[1], s.border[2], s.border_portion],
                outer: [s.outer[0], s.outer[1], s.outer[2], s.shadow_portion],
                inner: [s.inner[0], s.inner[1], s.inner[2], 1.0],
                misc: [s.alpha, s.body_alpha, s.z, s.z_range],
            });
        }
        let ns = self.sinst.len();
        if ns > self.slider_cap {
            self.slider_cap = ns.next_power_of_two();
            self.slider_insts = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("slider instances"),
                size: (self.slider_cap * std::mem::size_of::<SliderInst>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if ns > 0 {
            self.queue.write_buffer(&self.slider_insts, 0, bytemuck::cast_slice(&self.sinst));
        }
        // the exact ends of the bodies that are snaking in or being trimmed behind the ball
        self.dyn_scratch.clear();
        self.dyn_ranges.clear();
        for s in frame.sliders.iter() {
            let mut ranges: [Option<std::ops::Range<u32>>; 2] = [None, None];
            let mut ri = 0;
            if let Some(g) = geoms.get(s.geom).and_then(|g| g.as_ref()) {
                for end in [s.head, s.tail].into_iter().flatten() {
                    let start = self.dyn_scratch.len() as u32;
                    game::scene::SliderGeom::quad_verts(end.0, end.1, end.2, g.radius, &mut self.dyn_scratch);
                    game::scene::SliderGeom::cap_verts(end.1, g.radius, &mut self.dyn_scratch);
                    ranges[ri] = Some(start..self.dyn_scratch.len() as u32);
                    ri += 1;
                }
            }
            self.dyn_ranges.push(ranges);
        }
        if self.dyn_scratch.len() > self.dyn_cap {
            self.dyn_cap = self.dyn_scratch.len().next_power_of_two();
            self.dyn_verts = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("slider ends"),
                size: (self.dyn_cap * 16) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if !self.dyn_scratch.is_empty() {
            self.queue.write_buffer(&self.dyn_verts, 0, bytemuck::cast_slice(&self.dyn_scratch));
        }
        if run_blur_pass {
            if let Some(bgpu) = &self.bg_blur_gpu {
                for (target, bg) in [(&bgpu.view_a, &bgpu.bg_h), (&bgpu.view_b, &bgpu.bg_v)] {
                    let mut bp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("bg blur"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: target,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    bp.set_pipeline(&self.bg_blur_pipe);
                    bp.set_bind_group(0, bg, &[]);
                    bp.draw(0..3, 0..1);
                }
            }
        }
        let has_sliders = !frame.sliders.is_empty();
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.msaa,
                    depth_slice: None,
                    resolve_target: Some(view),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: clear[0], g: clear[1], b: clear[2], a: clear[3] }), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations { load: if has_sliders { wgpu::LoadOp::Clear(1.0) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Discard }),
                    stencil_ops: Some(wgpu::Operations { load: if has_sliders { wgpu::LoadOp::Clear(0) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Discard }),
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // Clip everything cleanly to the gameplay viewport rectangle so sprites/HUD never bleed over adjacent UI panels.
            let sx = (self.vp[0].floor().max(0.0) as u32).min(self.size.0);
            let sy = (self.vp[1].floor().max(0.0) as u32).min(self.size.1);
            let sw = (self.vp[2].ceil().max(0.0) as u32).min(self.size.0.saturating_sub(sx));
            let sh = (self.vp[3].ceil().max(0.0) as u32).min(self.size.1.saturating_sub(sy));
            if sw == 0 || sh == 0 {
                return;
            }
            pass.set_scissor_rect(sx, sy, sw, sh);
            if bg_bright > 0.001 {
                let bg_src = if need_blur { self.bg_blur_gpu.as_ref().map(|b| &b.draw_bg) } else { self.bg_bind_group.as_ref() };
                if let Some(bg) = bg_src {
                    pass.set_pipeline(&self.bg_pipe);
                    pass.set_bind_group(0, bg, &[]);
                    pass.draw(0..6, 0..1);
                }
            }
            pass.set_bind_group(0, &self.bind_group, &[]);
            for op in &frame.ops {
                match op {
                    Op::Sprites(r, additive) => {
                        let (a, b) = (r.start.min(n), r.end.min(n));
                        if b > a {
                            pass.set_pipeline(if *additive { &self.add_pipe } else { &self.sprite_pipe });
                            pass.set_vertex_buffer(0, self.instances.slice(..));
                            pass.draw(0..6, a as u32..b as u32);
                        }
                    }
                    Op::Slider(si) => {
                        if *si >= ns {
                            continue;
                        }
                        let s = &frame.sliders[*si];
                        let Some(g) = geoms.get(s.geom).and_then(|g| g.as_ref()) else { continue };
                        if s.alpha <= 0.0 || s.to < s.from || g.caps.is_empty() {
                            continue;
                        }
                        let last = s.to.min(g.caps.len() - 1);
                        let first = s.from.min(last);
                        // a body drawn from its start or to its end can use the copy without the repeated parts
                        let caps = if first == 0 && !g.caps_first.is_empty() {
                            &g.caps_first
                        } else if last == g.caps.len() - 1 && !g.caps_last.is_empty() {
                            &g.caps_last
                        } else {
                            &g.caps
                        };
                        let v0 = self.base[s.geom] + caps[first].start;
                        let v1 = self.base[s.geom] + caps[last].end;
                        pass.set_vertex_buffer(0, self.verts.slice(..));
                        pass.set_vertex_buffer(1, self.slider_insts.slice(..));
                        pass.set_stencil_reference(*si as u32 % 255 + 1);
                        for pipe in [&self.prepass_pipe, &self.body_pipe] {
                            pass.set_pipeline(pipe);
                            pass.set_vertex_buffer(0, self.verts.slice(..));
                            pass.draw(v0..v1, *si as u32..*si as u32 + 1);
                            if let Some(ranges) = self.dyn_ranges.get(*si) {
                                if ranges[0].is_some() {
                                    pass.set_vertex_buffer(0, self.dyn_verts.slice(..));
                                    for r in ranges.iter().flatten() {
                                        pass.draw(r.clone(), *si as u32..*si as u32 + 1);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some((_, ui_bg)) = &self.ui_bind_group {
                pass.set_scissor_rect(0, 0, self.size.0, self.size.1);
                pass.set_pipeline(&self.ui_blit_pipe);
                pass.set_bind_group(0, ui_bg, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }
}

/// What a dropped renderer leaves for the next one. Making GPU memory on the loading thread stalled a frame being submitted
/// meanwhile on the interface's thread (up to 40 ms on a new map), so a map after the first makes almost none.
/// (Two are kept: a map is loaded while another plays.)
struct Spare {
    device: wgpu::Device,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    sampler: wgpu::Sampler,
    globals: wgpu::Buffer,
    instances: wgpu::Buffer,
    slider_insts: wgpu::Buffer,
    dyn_verts: wgpu::Buffer,
    depth: wgpu::TextureView,
    msaa: wgpu::TextureView,
}

static SPARE: std::sync::Mutex<Vec<Spare>> = std::sync::Mutex::new(Vec::new());

fn take<T>(pool: &std::sync::Mutex<Vec<T>>, fits: impl Fn(&T) -> bool) -> Option<T> {
    let mut p = pool.lock().unwrap_or_else(|e| e.into_inner());
    let i = p.iter().position(fits)?;
    Some(p.swap_remove(i))
}

/// Keeps `v` in `pool`, which holds two at most (the oldest goes; it is freed after the lock is let go).
fn keep<T>(pool: &std::sync::Mutex<Vec<T>>, v: T) {
    let old = {
        let mut p = pool.lock().unwrap_or_else(|e| e.into_inner());
        p.push(v);
        (p.len() > 2).then(|| p.remove(0))
    };
    drop(old);
}

impl Drop for GameRenderer {
    fn drop(&mut self) {
        let s = Spare {
            device: self.device.clone(),
            format: self.format,
            size: self.size,
            sampler: self.sampler.clone(),
            globals: self.globals.clone(),
            instances: self.instances.clone(),
            slider_insts: self.slider_insts.clone(),
            dyn_verts: self.dyn_verts.clone(),
            depth: self.depth.clone(),
            msaa: self.msaa.clone(),
        };
        keep(&SPARE, s);
        keep(&SHEET, (self.device.clone(), SheetTexture { tex: self.sheet_tex.clone(), alloc: self.sheet_size }));
    }
}

/// A sheet texture no longer drawn with, for the next sheet (a new map's or the same one's at another size) to go into.
static SHEET: std::sync::Mutex<Vec<(wgpu::Device, SheetTexture)>> = std::sync::Mutex::new(Vec::new());

/// Makes what the first two maps' renderers will need (their buffers and textures, the pipelines, and sheet textures and the
/// upload buffer for sheets up to 1536 rows tall) before the window is shown: made while the first frames were drawn, the GPU
/// memory stalled one of them by 20 to 35 ms.
pub fn warm(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat, size: (u32, u32)) {
    let sheet = (game::skin::Sheet::WIDTH.min(device.limits().max_texture_dimension_2d), 1536);
    // (no pixels: the textures are written over by the sheets anyway)
    let a = GameRenderer::new(device.clone(), queue.clone(), format, size, &[], sheet, &[], 1.0);
    let b = GameRenderer::new(device.clone(), queue.clone(), format, size, &[], sheet, &[], 1.0);
    drop((a, b));
}

/// A skin sheet in a texture of its own, for `GameRenderer::use_sheet`.
pub struct SheetTexture {
    tex: wgpu::Texture,
    alloc: (u32, u32),
}

/// Uploads `sheet` (premultiplied RGBA8 of `sheet_size`) to a texture of its own, on any thread. It has 1024 rows of headroom below the
/// sheet, so the follow points can be written there by `update_sheet_region` without making the texture again.
/// The texture is one a sheet was drawn from before when it fits there (what lies past the sheet is left, as `set_sheet` does), so
/// its height goes up in steps of 256 rows.
pub fn sheet_texture(device: &wgpu::Device, queue: &wgpu::Queue, sheet: &[u8], sheet_size: (u32, u32)) -> SheetTexture {
    let max_dim = device.limits().max_texture_dimension_2d;
    let alloc = (sheet_size.0.max(2048).min(max_dim), (sheet_size.1 + 1024).next_multiple_of(256).min(max_dim));
    let kept = take(&SHEET, |(d, t)| d == device && t.alloc.0 >= alloc.0 && t.alloc.1 >= alloc.1);
    if let Some((_, t)) = kept {
        upload_sheet(device, queue, &t.tex, sheet, sheet_size);
        return t;
    }
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("skin sheet"),
        size: wgpu::Extent3d { width: alloc.0, height: alloc.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    upload_sheet(device, queue, &tex, sheet, sheet_size);
    SheetTexture { tex, alloc }
}

/// The buffer sheets go up through, kept mapped for the next one. Making one of tens of MB for every sheet made GPU memory each
/// time, and the interface's thread waited for the same allocator meanwhile (10 to 40 ms on a new map).
type Upload = (wgpu::Device, wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicBool>);
static UPLOAD: std::sync::Mutex<Option<Upload>> = std::sync::Mutex::new(None);

fn upload_sheet(device: &wgpu::Device, queue: &wgpu::Queue, tex: &wgpu::Texture, sheet: &[u8], sheet_size: (u32, u32)) {
    // through a buffer, mapped while it is filled: `Queue::write_texture` copies the tens of MB while it holds the queue, and a
    // frame being submitted meanwhile on the interface's thread waited for it (25 to 35 ms on every new map)
    let (w, h) = sheet_size;
    if w > 0 && h > 0 {
        let row = (w * 4) as usize;
        let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let need = (padded * h as usize) as u64;
        let kept = UPLOAD.lock().unwrap_or_else(|e| e.into_inner()).take();
        let buf = match kept {
            Some((d, b, ready)) if d == *device && b.size() >= need && ready.load(std::sync::atomic::Ordering::Acquire) => b,
            // in steps of 16 MB, so a sheet a little larger than the last one does not make another
            _ => device.create_buffer(&wgpu::BufferDescriptor { label: Some("skin sheet upload"), size: need.next_multiple_of(16 << 20), usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: true }),
        };
        {
            let mut m = buf.slice(..).get_mapped_range_mut().expect("mapped");
            if padded == row {
                m.slice(..sheet.len()).copy_from_slice(sheet);
            } else {
                for (k, src) in sheet.chunks_exact(row).enumerate() {
                    m.slice(k * padded..k * padded + row).copy_from_slice(src);
                }
            }
        }
        buf.unmap();
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded as u32), rows_per_image: Some(h) } },
            tex.as_image_copy(),
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        queue.submit(Some(enc.finish()));
        // mapped again once the copy is done (a frame's submit sees to it, long before the next sheet)
        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let r = ready.clone();
        buf.slice(..).map_async(wgpu::MapMode::Write, move |res| r.store(res.is_ok(), std::sync::atomic::Ordering::Release));
        let old = UPLOAD.lock().unwrap_or_else(|e| e.into_inner()).replace((device.clone(), buf, ready));
        drop(old);
    }
}

fn bind(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, globals: &wgpu::Buffer, view: &wgpu::TextureView, sampler: &wgpu::Sampler) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

/// The renderer's pipelines for `format`. They are the same for every map, and making them (compiling the shader) took tens of ms
/// on the loading thread while holding the device, which held up the interface's frame: they are made once.
struct BgBlurGpu {
    _tex_a: wgpu::Texture,
    view_a: wgpu::TextureView,
    _tex_b: wgpu::Texture,
    view_b: wgpu::TextureView,
    size: (u32, u32),
    buf_h: wgpu::Buffer,
    buf_v: wgpu::Buffer,
    bg_h: wgpu::BindGroup,
    bg_v: wgpu::BindGroup,
    draw_bg: wgpu::BindGroup,
}

#[derive(Clone)]
struct Pipes {
    bg_pipe: wgpu::RenderPipeline,
    bg_blur_pipe: wgpu::RenderPipeline,
    ui_blit_pipe: wgpu::RenderPipeline,
    sprite_pipe: wgpu::RenderPipeline,
    add_pipe: wgpu::RenderPipeline,
    prepass_pipe: wgpu::RenderPipeline,
    body_pipe: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
}
fn pipes(device: &wgpu::Device, format: wgpu::TextureFormat) -> Pipes {
    static MADE: std::sync::Mutex<Vec<(wgpu::Device, wgpu::TextureFormat, Pipes)>> = std::sync::Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap();
    if let Some((_, _, p)) = made.iter().find(|(d, f, _)| d == device && *f == format) {
        return p.clone();
    }
    let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
            entry(1, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
            entry(2, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
        ],
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("game"), source: wgpu::ShaderSource::Wgsl(include_str!("game.wgsl").into()) });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });

    let sprite_attrs = [
        wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
        wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 8, shader_location: 1 },
        wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 16, shader_location: 2 },
        wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 32, shader_location: 3 },
        wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 48, shader_location: 4 },
        wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 64, shader_location: 5 },
    ];
    let vert_attrs = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 0, shader_location: 0 }];
    let inst_attrs: Vec<_> = (0..4u64).map(|i| wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: i * 16, shader_location: 1 + i as u32 }).collect();
    let color_target = |write: wgpu::ColorWrites| Some(wgpu::ColorTargetState { format, blend: Some(blend()), write_mask: write });
    let ds = |compare, write| Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(write), depth_compare: Some(compare), stencil: Default::default(), bias: Default::default() });

    // the sprites, blended over what is there or added to it (`additive`)
    let sprites = |label, blend| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_sprite"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Instance>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &sprite_attrs })],
            },
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_sprite"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })] }),
            primitive: Default::default(),
            depth_stencil: ds(wgpu::CompareFunction::Always, false),
            multisample: wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false },
            multiview_mask: None,
            cache: None,
        })
    };
    let bg_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("map background"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_bg"), compilation_options: Default::default(), buffers: &[] },
        fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_bg"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
        primitive: Default::default(),
        depth_stencil: ds(wgpu::CompareFunction::Always, false),
        multisample: wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false },
        multiview_mask: None,
        cache: None,
    });
    let bg_blur_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("map background blur"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
        fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_bg_blur"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba16Float, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let ui_blit_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ui overlay blit"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
        fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_ui_blit"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend()), write_mask: wgpu::ColorWrites::ALL })] }),
        primitive: Default::default(),
        depth_stencil: ds(wgpu::CompareFunction::Always, false),
        multisample: wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false },
        multiview_mask: None,
        cache: None,
    });
    let sprite_pipe = sprites("sprites", blend());
    let add_pipe = sprites("sprites additive", {
        let c = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        wgpu::BlendState { color: c, alpha: c }
    });
    let slider_buffers = [
        Some(wgpu::VertexBufferLayout { array_stride: 16, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vert_attrs }),
        Some(wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<SliderInst>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &inst_attrs }),
    ];
    let slider_vertex = || wgpu::VertexState { module: &shader, entry_point: Some("vs_slider"), compilation_options: Default::default(), buffers: &slider_buffers };
    let prepass_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("slider depth"),
        layout: Some(&layout),
        vertex: slider_vertex(),
        fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_slider"), compilation_options: Default::default(), targets: &[color_target(wgpu::ColorWrites::empty())] }),
        primitive: Default::default(),
        depth_stencil: ds(wgpu::CompareFunction::Less, true),
        multisample: wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false },
        multiview_mask: None,
        cache: None,
    });
    let body_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("slider body"),
        layout: Some(&layout),
        vertex: slider_vertex(),
        fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_slider"), compilation_options: Default::default(), targets: &[color_target(wgpu::ColorWrites::ALL)] }),
        primitive: Default::default(),
        // only where the pre-pass left this body's own depth, and once per sample: the stencil is marked with the slider's
        // reference as it is drawn, so a second piece of the body exactly as near is turned away
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Equal),
            stencil: {
                let face = wgpu::StencilFaceState { compare: wgpu::CompareFunction::NotEqual, fail_op: wgpu::StencilOperation::Keep, depth_fail_op: wgpu::StencilOperation::Keep, pass_op: wgpu::StencilOperation::Replace };
                wgpu::StencilState { front: face, back: face, read_mask: 0xff, write_mask: 0xff }
            },
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false },
        multiview_mask: None,
        cache: None,
    });
    let p = Pipes { bg_pipe, bg_blur_pipe, ui_blit_pipe, sprite_pipe, add_pipe, prepass_pipe, body_pipe, bgl };
    made.push((device.clone(), format, p.clone()));
    p
}
