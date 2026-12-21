//! The window: one winit + wgpu surface. The map is drawn into it at the display's refresh rate (one new frame per
//! refresh, paced to the compositor), the interface is egui drawn over it, and both share the same frame.
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::ViewportId;
use preview_window::session::{Fading, Session};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use egui_winit::accesskit_winit;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::studio::Studio;
use crate::theme;
use crate::ui::{self, SessionView, UiOut, PANEL_W};

/// Scroll acceleration for the mouse wheel: a notch or two scrolls as usual, a fast run of notches scrolls faster and faster.
#[derive(Default)]
struct Wheel {
    last: Option<Instant>,
    streak: u32,
    /// The direction of the last notch (-1, 0, 1): turning the wheel back starts again.
    dir: i32,
}

impl Wheel {
    /// The factor for the next notch, `gap` seconds after the previous one (`None`: the first), turned in direction `dir`.
    fn next(&mut self, gap: Option<f32>, dir: i32) -> f32 {
        if gap.is_none_or(|g| g > 0.16) || dir != self.dir {
            self.streak = 0;
        } else {
            self.streak = (self.streak + 1).min(60);
        }
        self.dir = dir;
        wheel_factor(self.streak)
    }
}

/// 1 for the first three notches of a run, then more and more, up to 10 times as fast.
fn wheel_factor(streak: u32) -> f32 {
    (1.0 + 0.4 * streak.saturating_sub(2) as f32).min(10.0)
}

struct Live {
    wheel: Wheel,
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    ctx: egui::Context,
    egui_state: egui_winit::State,
    egui_renderer: egui_wgpu::Renderer,
    blur: crate::blur::Blur,
    studio: Studio,
    session: Option<Session>,
    /// A skin sheet being rasterized for the current window size.
    rescale: Option<std::sync::mpsc::Receiver<preview_window::session::Rescaled>>,
    last_resize: Instant,
    /// The view's place last frame: while it changes (a panel sliding), the skin is not rasterized again.
    last_vp: [f32; 4],
    last: Instant,
    atlas_seen: u64,
    cs_ar_seen: (f32, f32),
    fps_count: u32,
    fps_since: Instant,
    /// The usual length of a frame (an average that follows the display's refresh), for telling a hitch from a normal frame.
    frame_avg_ms: f32,
    /// The skin editor was open on the last frame, and the gameplay was playing when it was opened.
    was_in_skin: bool,
    resume_after_skin: bool,
    /// The music of sessions that were replaced, easing out.
    fading: Vec<Fading>,
    /// Exact refresh period of the window's monitor in ms, cached on startup/move/resize so we never query Win32 per frame.
    refresh_ms: Option<f32>,
    /// Last skin-editor live overlay fingerprint applied to the gameplay session (0 = none).
    live_overlay_sig: u64,
    /// Pending background rebuild of a live skin-editor overlay sheet.
    live_overlay_rx: Option<std::sync::mpsc::Receiver<preview_window::session::Rescaled>>,
    /// Whether the previous frame was rendering live gameplay inside the skin editor.
    was_live_in_skin: bool,
    /// Scheduled future repaint deadline when sleeping via `ControlFlow::WaitUntil`.
    next_repaint: Option<Instant>,
    /// True while gameplay or UI animation needs back-to-back frames (`about_to_wait` keeps requesting redraws so Win32 never drops WM_PAINT).
    continuous: bool,
    /// Retained GPU-uploaded egui primitives so steady gameplay frames skip egui layout, tessellation, and buffer upload (enabling 5000+ FPS).
    /// Retained pre-rendered egui layer texture + 1-draw-call blit pipeline so steady gameplay frames skip egui layout,
    /// tessellation, vertex upload, and 50+ UI draw calls (enabling 5000+ FPS uncapped).
    ui_blit: UiBlit,
    ui_cache: Option<UiCache>,
    /// Set on any non-redraw window/input/state event so UI rebuilds immediately on the next frame with zero input lag.
    ui_dirty: bool,
    /// Target wake time for precision frame pacing (avoids DwmFlush 17 ms cross-window stalls and unbound 1500+ fps GPU spin).
    frame_deadline: Instant,
    step_key_down: (bool, bool),
    /// Active hold of `,` (false) or `.` (true): `(forward, pressed_at, hold_active)`.
    step_hold: Option<(bool, Instant, bool)>,
}

struct UiCache {
    size: [u32; 2],
    built_at: Instant,
    next_rebuild: Duration,
}

/// Offscreen cached UI layer texture composited directly inside `GameRenderer`'s single render pass (zero extra pass or barrier).
struct UiBlit {
    gen: u64,
    tex: Option<(wgpu::Texture, wgpu::TextureView, [u32; 2], u64)>,
}

impl UiBlit {
    fn new() -> Self {
        UiBlit { gen: 0, tex: None }
    }

    fn ensure(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, size: [u32; 2]) -> (wgpu::TextureView, u64) {
        let recreate = self.tex.as_ref().is_none_or(|(_, _, sz, _)| *sz != size);
        if recreate {
            self.gen = self.gen.wrapping_add(1);
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ui-layer"),
                size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            self.tex = Some((t, v, size, self.gen));
        }
        let (_, v, _, g) = self.tex.as_ref().unwrap();
        (v.clone(), *g)
    }
}
pub struct App {
    live: Option<Live>,
    /// Where screen readers' requests (through AccessKit) come back to the event loop.
    proxy: EventLoopProxy<accesskit_winit::Event>,
    /// The graphics device, being opened from the start of the program while the window is made (`early_gpu`).
    early: Option<std::thread::JoinHandle<Option<EarlyGpu>>>,
}

impl App {
    pub fn new(proxy: EventLoopProxy<accesskit_winit::Event>, early: std::thread::JoinHandle<Option<EarlyGpu>>) -> App {
        App { live: None, proxy, early: Some(early) }
    }
}

/// When the app started, for the times in the slow-frame log.
static APP_START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

type Gpu = (wgpu::Surface<'static>, wgpu::Adapter, wgpu::Device, wgpu::Queue);
type EarlyGpu = (wgpu::Instance, wgpu::Adapter, wgpu::Device, wgpu::Queue);

/// The device asks for all the card has and, when that is refused, for the least that is enough.
fn open_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    let ask = |limits: wgpu::Limits| pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() }));
    ask(adapter.limits()).or_else(|_| ask(wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits())))
}

/// The usual device opened on another thread at startup, without the window: `resumed` checks that it can draw to the window,
/// and falls back to `open_gpu`. On Windows, prefers Vulkan for lowest driver submit/present latency (5000+ FPS capable),
/// falling back automatically to DirectX 12 if Vulkan is unavailable (or overridden via `STUDIO_BACKEND=dx12|vulkan`).
fn early_gpu(prefer: wgpu::PowerPreference) -> Option<EarlyGpu> {
    let order: &[wgpu::Backends] = match std::env::var("STUDIO_BACKEND").ok().as_deref() {
        Some("dx12") => &[wgpu::Backends::DX12],
        Some("vulkan") => &[wgpu::Backends::VULKAN],
        _ if cfg!(windows) => &[wgpu::Backends::VULKAN, wgpu::Backends::DX12],
        _ => &[wgpu::Backends::PRIMARY],
    };
    for &backends in order {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: prefer, ..Default::default() })) else {
            continue;
        };
        if let Ok((device, queue)) = open_device(&adapter) {
            return Some((instance, adapter, device, queue));
        }
    }
    None
}
/// The graphics to draw with: the card `prefer`red (the more powerful one, unless the Settings menu says otherwise), else the
/// other, else OpenGL (an older driver), else the system's software renderer (WARP on Windows: slow, but it draws).
fn open_gpu(window: &Arc<Window>, prefer: wgpu::PowerPreference) -> Result<Gpu, String> {
    let other = if prefer == wgpu::PowerPreference::HighPerformance { wgpu::PowerPreference::LowPower } else { wgpu::PowerPreference::HighPerformance };
    let tries = [(wgpu::Backends::PRIMARY, prefer, false), (wgpu::Backends::PRIMARY, other, false), (wgpu::Backends::GL, prefer, false), (wgpu::Backends::all(), prefer, true)];
    let mut last = String::from("no graphics adapter was found");
    for (backends, power, software) in tries {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_without_display_handle() });
        let Ok(surface) = instance.create_surface(window.clone()) else { continue };
        let opts = wgpu::RequestAdapterOptions { power_preference: power, compatible_surface: Some(&surface), force_fallback_adapter: software, ..Default::default() };
        let adapter = match pollster::block_on(instance.request_adapter(&opts)) {
            Ok(a) => a,
            Err(e) => {
                last = e.to_string();
                continue;
            }
        };
        match open_device(&adapter) {
            Ok((device, queue)) => return Ok((surface, adapter, device, queue)),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

/// The card the Settings menu prefers: the more powerful one, unless it says otherwise.
fn power_preference() -> wgpu::PowerPreference {
    if crate::paths::Config::load().high_performance_gpu { wgpu::PowerPreference::HighPerformance } else { wgpu::PowerPreference::LowPower }
}

/// Precision hybrid frame pacer locked to the monitor's native refresh period (capped at 1000 Hz): uses a Windows
/// high-resolution waitable timer (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) when >0.7 ms remain, then
/// spin-waits the sub-millisecond tail for microsecond-accurate frame pacing without OS `Sleep(1)` jitter.
fn pace_frame(deadline: &mut Instant, refresh_ms: Option<f32>) {
    static OVERRIDE_MS: std::sync::LazyLock<Option<f64>> = std::sync::LazyLock::new(|| {
        std::env::var("STUDIO_HZ").ok().and_then(|v| v.parse::<f64>().ok()).filter(|&hz| hz >= 30.0).map(|hz| (1000.0 / hz).max(1.0))
    });
    let target_ms = OVERRIDE_MS.unwrap_or_else(|| (refresh_ms.unwrap_or(16.6667) as f64).max(1.0));
    let period = Duration::from_secs_f64(target_ms / 1000.0);
    let now = Instant::now();
    let mut target = *deadline + period;
    if target < now {
        target = now + period;
    }
    *deadline = target;
    let rem = target.saturating_duration_since(now);
    if rem > Duration::from_micros(700) {
        sleep_high_res(rem - Duration::from_micros(550));
    }
    while Instant::now() < target {
        std::hint::spin_loop();
    }
}

#[cfg(windows)]
fn sleep_high_res(dur: Duration) {
    use std::cell::Cell;
    thread_local! {
        static TIMER: Cell<isize> = const { Cell::new(0) };
    }
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateWaitableTimerExW(attr: *const std::ffi::c_void, name: *const u16, flags: u32, access: u32) -> isize;
            fn SetWaitableTimerEx(timer: isize, due: *const i64, period: i32, comp: *const std::ffi::c_void, arg: *const std::ffi::c_void, wake: *const std::ffi::c_void, tol: u32) -> i32;
            fn WaitForSingleObject(handle: isize, ms: u32) -> u32;
        }
        const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x00000002;
        const TIMER_ALL_ACCESS: u32 = 0x001F0003;
        let mut h = TIMER.with(|c| c.get());
        if h == 0 {
            h = CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
            if h != 0 {
                TIMER.with(|c| c.set(h));
            }
        }
        if h != 0 {
            // Negative 100 ns intervals = relative wait time
            let due: i64 = -((dur.as_nanos() / 100).max(1) as i64);
            if SetWaitableTimerEx(h, &due, 0, std::ptr::null(), std::ptr::null(), std::ptr::null(), 0) != 0 {
                WaitForSingleObject(h, 50);
                return;
            }
        }
    }
    std::thread::sleep(dur);
}

#[cfg(not(windows))]
fn sleep_high_res(dur: Duration) {
    std::thread::sleep(dur);
}
fn monitor_refresh_ms(window: &Window) -> Option<f32> {
    let mhz = window.current_monitor().and_then(|m| m.refresh_rate_millihertz())?;
    (mhz >= 30_000).then(|| 1_000_000.0 / mhz as f32)
}

/// Background rotating logger (5 MB cap) for slow frames, inter-frame gaps, and audio clock snaps so disk I/O never stalls rendering.
fn log_slow_frame(line: String) {
    static TX: std::sync::LazyLock<Option<std::sync::mpsc::Sender<String>>> = std::sync::LazyLock::new(|| {
        let dir = std::env::var_os("APPDATA")?;
        let path = std::path::Path::new(&dir).join("skin-studio").join("slow-frames.log");
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let _ = std::thread::Builder::new().name("slow-frame-log".into()).spawn(move || {
            use std::io::Write;
            const MAX_BYTES: u64 = 5 * 1024 * 1024;
            while let Ok(msg) = rx.recv() {
                if let Some(p) = path.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > MAX_BYTES {
                    let old = path.with_extension("old.log");
                    let _ = std::fs::remove_file(&old);
                    let _ = std::fs::rename(&path, &old);
                }
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                    let _ = writeln!(f, "{msg}");
                }
            }
        });
        Some(tx)
    });
    if let Some(tx) = TX.as_ref() {
        let _ = tx.send(line);
    }
}

/// The interface is laid out in points; this is how many pixels one point is, so the settings panel (570 points wide
/// in lazer's own proportions) keeps a sensible size on a 1080p screen and on a 4K one.
/// The application icon (the title bar, the taskbar and Alt-Tab); the same picture is built into the Windows executable.
fn app_icon() -> Option<winit::window::Icon> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(&include_bytes!("../assets/icon-256.png")[..]));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    winit::window::Icon::from_rgba(buf[..(info.width * info.height * 4) as usize].to_vec(), info.width, info.height).ok()
}

/// Points per pixel of the interface: the system's scaling times the chosen size.
fn ui_scale(window: &Window, chosen: f32) -> f32 {
    window.scale_factor() as f32 * chosen.clamp(0.5, 2.0)
}

/// The interface sizes to step through with the keyboard (as factors, 10% apart).
pub const UI_SIZES: [f32; 16] = [0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.1, 1.2, 1.3, 1.4, 1.5, 1.6, 1.7, 1.8, 1.9, 2.0];

/// The next size up or down from `current` (the factor in use now).
pub fn next_ui_size(current: f32, up: bool) -> f32 {
    if up {
        UI_SIZES.iter().copied().find(|s| *s > current + 0.01).unwrap_or(UI_SIZES[UI_SIZES.len() - 1])
    } else {
        UI_SIZES.iter().rev().copied().find(|s| *s < current - 0.01).unwrap_or(UI_SIZES[0])
    }
}

impl ApplicationHandler<accesskit_winit::Event> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.live.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes().with_title("skin studio").with_inner_size(LogicalSize::new(1600.0, 940.0)).with_min_inner_size(LogicalSize::new(960.0, 540.0)).with_visible(false);
        #[cfg(windows)]
        {
            use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
            let small = winit::window::Icon::from_resource(1, Some(winit::dpi::PhysicalSize::new(32, 32))).ok().or_else(app_icon);
            let big = winit::window::Icon::from_resource(1, None).ok().or_else(|| small.clone());
            if let Some(ic) = small {
                attrs = attrs.with_window_icon(Some(ic));
            }
            if let Some(ic) = big {
                attrs = attrs.with_taskbar_icon(Some(ic));
            }
        }
        #[cfg(not(windows))]
        if let Some(icon) = app_icon() {
            attrs = attrs.with_window_icon(Some(icon));
        }
        let window = Arc::new(el.create_window(attrs).expect("window"));
        let early = self.early.take().and_then(|h| h.join().ok().flatten()).and_then(|(instance, adapter, device, queue)| {
            let surface = instance.create_surface(window.clone()).ok()?;
            adapter.is_surface_supported(&surface).then_some((surface, adapter, device, queue))
        });
        let gpu = early.map(Ok).unwrap_or_else(|| open_gpu(&window, power_preference()));
        let (surface, adapter, device, queue) = match gpu {
            Ok(g) => g,
            Err(e) => {
                let text = format!("skin studio could not start its graphics: {e}\n\nIt needs a graphics card (or the graphics built into the processor) with DirectX 12, Vulkan or OpenGL 3.3, and its newest driver.");
                eprintln!("{text}");
                rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("skin studio").set_description(text).show();
                el.exit();
                return;
            }
        };
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
        let size = window.inner_size();
        let mut config = surface.get_default_config(&adapter, size.width.max(1), size.height.max(1)).expect("config");
        config.format = format;
        // Prefer Immediate when benchmarking uncapped, else triple-buffered tear-free Mailbox (or Fifo fallback).
        let uncap = std::env::var_os("STUDIO_UNCAP").is_some();
        config.present_mode = if uncap && caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
            wgpu::PresentMode::Immediate
        } else if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        config.desired_maximum_frame_latency = 3;
        surface.configure(&device, &config);
        let (d, q, size) = (device.clone(), queue.clone(), (config.width, config.height));
        std::thread::spawn(move || preview::game_renderer::warm(&d, &q, format, size));
        let d = device.clone();
        let blur = std::thread::spawn(move || crate::blur::Blur::new(&d, format));

        let ctx = egui::Context::default();
        // the interface size is ours (config, Ctrl + and Ctrl -): egui must not zoom on its own as well
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        // Wake the event loop when any background worker or animation asks egui to repaint while the window is idle (`ControlFlow::Wait`).
        let wake = window.clone();
        ctx.set_request_repaint_callback(move |_| wake.request_redraw());
        let mut studio = Studio::new(ctx.clone());
        let info = adapter.get_info();
        studio.gpu_info = format!("Drawing with {} ({:?}).", info.name.trim(), info.backend);
        theme::install(&ctx);
        let mut egui_state = egui_winit::State::new(ctx.clone(), ViewportId::ROOT, &*window, Some(window.scale_factor() as f32), window.theme(), Some(device.limits().max_texture_dimension_2d as usize));
        // screen readers: AccessKit has to be set up while the window is still hidden
        egui_state.init_accesskit(el, &window, self.proxy.clone());
        let egui_renderer = egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());
        let ui_blit = UiBlit::new();
        let blur = blur.join().expect("blur");
        let refresh_ms = monitor_refresh_ms(&window);
        self.live = Some(Live { window, surface, config, device, queue, format, ctx, egui_state, egui_renderer, blur, studio, session: None, rescale: None, last_resize: Instant::now(), last_vp: [0.0; 4], last: Instant::now(), atlas_seen: 0, cs_ar_seen: (0.0, 0.0), wheel: Wheel::default(), fps_count: 0, fps_since: Instant::now(), frame_avg_ms: refresh_ms.unwrap_or(16.7), was_in_skin: false, resume_after_skin: false, fading: Vec::new(), refresh_ms, live_overlay_sig: 0, live_overlay_rx: None, was_live_in_skin: false, next_repaint: None, continuous: true, ui_blit, ui_cache: None, ui_dirty: true, frame_deadline: Instant::now(), step_key_down: (false, false), step_hold: None });
        el.set_control_flow(ControlFlow::Poll);
        // shown only now that the slow GPU setup is done: the taskbar asks the window for its icon when it appears, and gives
        // up (showing the generic program icon for good) when the window does not answer in time
        self.live.as_ref().unwrap().window.set_visible(true);
        self.live.as_ref().unwrap().window.request_redraw();
        // the graphics card for the edits, found in the background so the first edit does not wait for it (only now: opening a second
        // device alongside the window's made both slower)
        std::thread::spawn(engine::gpu::warm);
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, ev: WindowEvent) {
        let Some(l) = self.live.as_mut() else { return };
        let resp = l.egui_state.on_window_event(&l.window, &ev);
        match &ev {
            WindowEvent::KeyboardInput { event, .. } => {
                if let winit::keyboard::PhysicalKey::Code(code) = event.physical_key {
                    let down = event.state == winit::event::ElementState::Pressed;
                    if code == winit::keyboard::KeyCode::Comma {
                        l.step_key_down.0 = down;
                    } else if code == winit::keyboard::KeyCode::Period {
                        l.step_key_down.1 = down;
                    }
                }
            }
            WindowEvent::Focused(false) => {
                l.step_key_down = (false, false);
            }
            _ => {}
        }
        if !matches!(ev, WindowEvent::RedrawRequested) {
            l.ui_dirty = true;
        }
        if (resp.repaint || matches!(ev, WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::KeyboardInput { .. } | WindowEvent::Focused(_) | WindowEvent::Moved(_))) && !matches!(ev, WindowEvent::RedrawRequested) {
            l.window.request_redraw();
        }
        match ev {
            WindowEvent::CloseRequested => {
                if l.studio.has_unsaved_work() && !l.studio.quit_confirmed {
                    l.studio.confirm = Some(crate::studio::PendingConfirm::Quit);
                    l.window.request_redraw();
                } else {
                    l.studio.save_config_sync();
                    l.session = None;
                    el.exit();
                }
            }
            WindowEvent::Resized(sz) if sz.width > 0 && sz.height > 0 => {
                l.config.width = sz.width;
                l.config.height = sz.height;
                l.ui_cache = None;
                l.surface.configure(&l.device, &l.config);
                if let Some(s) = &mut l.session {
                    s.resize((sz.width, sz.height));
                }
                l.last_resize = Instant::now();
                l.refresh_ms = monitor_refresh_ms(&l.window);
                l.window.request_redraw();
            }
            WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => {
                l.refresh_ms = monitor_refresh_ms(&l.window);
            }
            WindowEvent::RedrawRequested => self.frame(el),
            _ => {}
        }
    }

    /// A screen reader started or stopped reading the window, or asked for an action (press this button, focus that one).
    fn user_event(&mut self, _el: &ActiveEventLoop, ev: accesskit_winit::Event) {
        let Some(l) = self.live.as_mut() else { return };
        match ev.window_event {
            accesskit_winit::WindowEvent::InitialTreeRequested => l.ctx.enable_accesskit(),
            accesskit_winit::WindowEvent::ActionRequested(req) => l.egui_state.on_accesskit_action_request(req),
            accesskit_winit::WindowEvent::AccessibilityDeactivated => l.ctx.disable_accesskit(),
        }
        l.window.request_redraw();
    }

    fn about_to_wait(&mut self, _el: &ActiveEventLoop) {
        let Some(l) = self.live.as_mut() else { return };
        if l.continuous {
            l.window.request_redraw();
        } else if let Some(at) = l.next_repaint {
            if Instant::now() >= at {
                l.next_repaint = None;
                l.window.request_redraw();
            }
        }
    }
}

/// Encode egui shapes into `enc`, returning the tessellated primitives, screen descriptor, and any extra texture-upload command buffers.
fn encode_ui_into(l: &mut Live, enc: &mut wgpu::CommandEncoder, shapes: Vec<egui::epaint::ClippedShape>, ppp: f32, target: &wgpu::TextureView, clear: Option<wgpu::Color>) -> Vec<wgpu::CommandBuffer> {
    let prims = l.ctx.tessellate(shapes, ppp);
    let desc = egui_wgpu::ScreenDescriptor { size_in_pixels: [l.config.width, l.config.height], pixels_per_point: ppp };
    let extra = l.egui_renderer.update_buffers(&l.device, &l.queue, enc, &prims, &desc);
    let load = match clear {
        Some(c) => wgpu::LoadOp::Clear(c),
        None => wgpu::LoadOp::Load,
    };
    let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("egui"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let mut pass = pass.forget_lifetime();
    l.egui_renderer.render(&mut pass, &prims, &desc);
    extra
}

impl App {
    fn frame(&mut self, el: &ActiveEventLoop) {
        let Some(l) = self.live.as_mut() else { return };
        let t0 = Instant::now();
        let dt = t0.duration_since(l.last).as_secs_f32() * 1000.0;
        l.last = t0;

        // worker results
        let mut state_changed = false;
        if let Some(s) = l.studio.drain() {
            install_session(l, s);
            l.ui_cache = None;
            state_changed = true;
        }
        let t_drain = t0.elapsed();
        // a map that was to replace this one failed to load: its music comes back
        if !l.studio.load.loading {
            if let Some(s) = &mut l.session {
                s.cancel_fade();
            }
        }
        // a song that has faded out is let go on another thread: closing its audio stream took about 10 ms
        if !l.fading.is_empty() {
            for mut f in std::mem::take(&mut l.fading) {
                if f.tick() {
                    l.fading.push(f);
                } else {
                    std::thread::spawn(move || drop(f));
                }
            }
        }
        l.studio.pump_regen();
        let t_regen = t0.elapsed();
        if l.studio.atlas_gen != l.atlas_seen {
            l.atlas_seen = l.studio.atlas_gen;
            if let Some(s) = &mut l.session {
                s.set_follow(l.studio.atlas.clone());
            }
            state_changed = true;
        }
        // a rescaled skin sheet that finished rasterizing
        if let Some(rx) = &l.rescale {
            if let Ok(r) = rx.try_recv() {
                if let Some(s) = &mut l.session {
                    s.apply_base(r);
                }
                l.rescale = None;
                state_changed = true;
            }
        }
        let t_sheet = t0.elapsed();

        // Retained-UI fast path: when gameplay is playing with no pending input/state changes and the UI was just built (<8 ms ago),
        // skip egui layout, tessellation, and buffer upload and redraw the already-uploaded UI GPU buffers on top of the fresh gameplay frame.
        let in_skin_now = l.studio.mode == crate::studio::Mode::Skin;
        let live_in_skin_now = in_skin_now && l.studio.skin_ed.live_preview && l.studio.skin_ed.dir.is_some();
        let pause_for_skin_now = in_skin_now && !live_in_skin_now;
        let can_fast_path = !l.ui_dirty
            && !state_changed
            && !pause_for_skin_now
            && l.session.as_ref().is_some_and(|s| s.playing)
            && l.step_hold.is_none()
            && !l.studio.load.loading
            && l.studio.load.pending.is_none()
            && !l.studio.regen_busy
            && !l.studio.skin_ed.busy
            && !l.studio.skin_ed.scan_running
            && l.live_overlay_rx.is_none()
            && l.studio.confirm.is_none()
            && !l.studio.quit_confirmed
            && l.ui_cache.as_ref().is_some_and(|c| {
                c.size == [l.config.width, l.config.height]
                    && !c.next_rebuild.is_zero()
                    && c.built_at.elapsed() < c.next_rebuild
            });
        if can_fast_path {
            let frame = match l.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                _ => {
                    l.surface.configure(&l.device, &l.config);
                    l.ui_cache = None;
                    l.window.request_redraw();
                    return;
                }
            };
            let t_acq = t0.elapsed();
            let view = frame.texture.create_view(&Default::default());
            let step_dt = match l.refresh_ms {
                Some(period) if (dt - period).abs() < period * 0.2 => period,
                _ => dt,
            };
            let mut enc = l.device.create_command_encoder(&Default::default());
            if let Some(s) = l.session.as_mut() {
                s.advance(step_dt);
                if s.ended {
                    if l.studio.cfg.map_end_random {
                        if l.studio.load.pending.is_none() && !l.studio.load.loading {
                            l.studio.new_map();
                            l.ui_dirty = true;
                        }
                    } else {
                        s.restart();
                    }
                }
                s.render_into(&mut enc, &view);
            }
            let t_scene = t0.elapsed();
            l.queue.submit(Some(enc.finish()));
            let t_render = t0.elapsed();
            l.queue.present(frame);
            let t_present = t0.elapsed();
            let work_ms = t_present.as_secs_f64() * 1000.0;
            static UNCAP: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("STUDIO_UNCAP").is_some());
            if !*UNCAP {
                pace_frame(&mut l.frame_deadline, l.refresh_ms);
            }
            static SLOW_MS: std::sync::LazyLock<Option<f32>> = std::sync::LazyLock::new(|| std::env::var("STUDIO_SLOW_MS").ok().and_then(|v| v.parse().ok()));
            let total_ms = t0.elapsed().as_secs_f32() * 1000.0;
            let limit = SLOW_MS.unwrap_or((2.5 * l.frame_avg_ms).max(6.0));
            l.frame_avg_ms += (total_ms.min(l.frame_avg_ms * 1.5) - l.frame_avg_ms) * 0.02;
            let audio_snap = l.session.as_mut().and_then(|s| s.take_last_snap());
            if total_ms > limit || dt > limit || audio_snap.is_some() {
                let ms = |d: Duration| d.as_secs_f64() * 1000.0;
                let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                let snap_note = audio_snap.map(|s| format!(" audio_snap={s:+.1} ms")).unwrap_or_default();
                log_slow_frame(format!(
                    "unix {unix:.2}, at {:.1} s, skin={in_skin_now} fast=true dt {:.1} ms, total {:.1} ms (usual {:.1}): acq {:.1}, gameplay {:.1}, ui_cached {:.1}, present {:.1}, wait {:.1}{snap_note}",
                    APP_START.elapsed().as_secs_f64(), dt, total_ms, l.frame_avg_ms,
                    ms(t_acq), ms(t_scene - t_acq), ms(t_render - t_scene), ms(t_present - t_render), ms(t0.elapsed() - t_present),
                ));
            }
            static PRINT_FPS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("STUDIO_FPS").is_some());
            l.fps_count += 1;
            if l.fps_since.elapsed() >= Duration::from_secs(2) {
                if *PRINT_FPS {
                    let us = |d: Duration| d.as_secs_f64() * 1_000_000.0;
                    eprintln!(
                        "{:.0} fps [fast] | dt {:.0}us work {:.0}us: acq {:.0} scene {:.0} egui_draw+sub {:.0} pres {:.0}",
                        l.fps_count as f64 / l.fps_since.elapsed().as_secs_f64(),
                        dt * 1000.0,
                        work_ms * 1000.0,
                        us(t_acq),
                        us(t_scene - t_acq),
                        us(t_render - t_scene),
                        us(t_present - t_render),
                    );
                }
                l.fps_count = 0;
                l.fps_since = Instant::now();
            }
            l.continuous = true;
            l.next_repaint = None;
            el.set_control_flow(ControlFlow::Poll);
            return;
        }
        l.ui_dirty = false;

        // the interface
        // Ctrl + and Ctrl - make the interface bigger and smaller, Ctrl 0 goes back to 100%
        {
            let sf = l.window.scale_factor() as f32;
            let now = ui_scale(&l.window, l.studio.cfg.ui_scale) / sf;
            let (up, down, reset) = l.ctx.input_mut(|i| {
                let m = egui::Modifiers::COMMAND;
                (i.consume_key(m, egui::Key::Plus) || i.consume_key(m, egui::Key::Equals), i.consume_key(m, egui::Key::Minus), i.consume_key(m, egui::Key::Num0))
            });
            let new = if up { Some(next_ui_size(now, true)) } else if down { Some(next_ui_size(now, false)) } else if reset { Some(1.0) } else { None };
            if let Some(v) = new {
                l.studio.cfg.ui_scale = v;
            }
        }
        let ppp = ui_scale(&l.window, l.studio.cfg.ui_scale);
        l.studio.ui_now = ppp / l.window.scale_factor() as f32;
        l.ctx.set_pixels_per_point(ppp);
        let mut raw = l.egui_state.take_egui_input(&l.window);
        // acceleration for the wheel over the scrollable panel on the left and in the map browser (not the sidebar, not a touchpad, and not for zooming)
        let over_panel = l.studio.maps.open || l.studio.cfg.panel_open && l.ctx.input(|i| i.pointer.latest_pos()).is_some_and(|p| p.x >= 152.0 && p.x < PANEL_W && p.y > 56.0);
        for ev in raw.events.iter_mut() {
            if let egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, modifiers, .. } = ev {
                if over_panel && !modifiers.any() && delta.y != 0.0 {
                    let now = Instant::now();
                    let gap = l.wheel.last.map(|t| now.duration_since(t).as_secs_f32());
                    l.wheel.last = Some(now);
                    let k = l.wheel.next(gap, delta.y.signum() as i32);
                    delta.y *= k;
                }
            }
        }
        let sv = match &l.session {
            Some(s) => SessionView { loaded: true, clock: s.clock_ms, start: s.start_ms, end: s.end_ms, playing: s.playing, info: s.info.clone(), auto_offset: s.auto_offset_text(), link: s.map_link(), map_offset: Some(s.map_offset_ms), has_spinner: s.has_spinner() },
            None => SessionView::default(),
        };
        let t_prep = t0.elapsed();
        let mut out = UiOut::default();
        let studio = &mut l.studio;
        let mut step_press: Option<(bool, bool)> = None; // (forward, shift)
        let step_key_held = l.step_key_down;
        let full = l.ctx.run_ui(raw, |ui| {
            ui::draw(ui, studio, &sv, &mut out);
            // Save shortcuts work even while a text field or search box has focus.
            let (save_as_any, save_any) = ui.input_mut(|i| {
                let cmd = egui::Modifiers::COMMAND;
                let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
                (i.consume_key(cmd_shift, egui::Key::S), i.consume_key(cmd, egui::Key::S))
            });
            if studio.mode == crate::studio::Mode::Skin {
                if save_as_any && studio.skin_ed.current.is_some() {
                    studio.pick(crate::studio::PickKind::SkinEditSaveAs, crate::studio::How::Save);
                } else if save_any {
                    studio.with_editor(crate::skin_editor::save_page);
                }
            } else if save_as_any {
                studio.save_as();
            } else if save_any {
                studio.save();
            }
            // Other global shortcuts run AFTER ui::draw so focused text boxes, sliders, and the motion dock win automatically.
            if !ui.ctx().memory(|m| m.focused().is_some()) {
                let (toggle_hk, redo, undo, find_k, page_k) = ui.input_mut(|i| {
                    let cmd = egui::Modifiers::COMMAND;
                    let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
                    let hk = i.consume_key(egui::Modifiers::NONE, egui::Key::F1)
                        || i.consume_key(egui::Modifiers::SHIFT, egui::Key::Questionmark)
                        || i.consume_key(egui::Modifiers::NONE, egui::Key::Questionmark)
                        || i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "?"));
                    let nums = [
                        egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4,
                        egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8,
                    ];
                    let pk = nums.iter().position(|k| i.consume_key(cmd, *k));
                    // Check Shift combinations first: egui's consume_key ignores extra Shift on plain Command shortcuts.
                    (
                        hk,
                        i.consume_key(cmd_shift, egui::Key::Z) || i.consume_key(cmd, egui::Key::Y),
                        i.consume_key(cmd, egui::Key::Z),
                        i.consume_key(cmd, egui::Key::F),
                        pk,
                    )
                });
                if toggle_hk {
                    studio.show_hotkeys = !studio.show_hotkeys;
                }
                // Ctrl+F and Ctrl+1..N work even when the left panel is collapsed (auto-opening it).
                if find_k {
                    studio.cfg.panel_open = true;
                    if studio.mode == crate::studio::Mode::Skin {
                        studio.skin_ed.search_open = true;
                        studio.skin_ed.focus_search();
                    } else {
                        studio.search.open = true;
                        studio.search.focus = true;
                    }
                } else if let Some(n) = page_k {
                    if studio.mode == crate::studio::Mode::Skin {
                        const SKIN_PAGES: [crate::skin_editor::SkinPage; 8] = [
                            crate::skin_editor::SkinPage::Elements,
                            crate::skin_editor::SkinPage::Edits,
                            crate::skin_editor::SkinPage::Sounds,
                            crate::skin_editor::SkinPage::Mix,
                            crate::skin_editor::SkinPage::Scan,
                            crate::skin_editor::SkinPage::Ini,
                            crate::skin_editor::SkinPage::Output,
                            crate::skin_editor::SkinPage::Create,
                        ];
                        if let Some(&pg) = SKIN_PAGES.get(n) {
                            studio.cfg.panel_open = true;
                            studio.skin_ed.page = pg;
                            studio.skin_ed.search.clear();
                            studio.skin_ed.search_open = false;
                        }
                    } else if let Some(&(tab, _)) = crate::studio::TABS.get(n) {
                        studio.cfg.panel_open = true;
                        studio.tab = tab;
                        studio.search.text.clear();
                    }
                }
                let skin_live = studio.mode == crate::studio::Mode::Skin && studio.skin_ed.live_preview && studio.skin_ed.dir.is_some();
                if studio.mode != crate::studio::Mode::Skin {
                    if undo {
                        crate::motion::undo(studio);
                    } else if redo {
                        crate::motion::redo(studio);
                    }
                }
                if studio.mode != crate::studio::Mode::Skin || skin_live {
                    let (space, up, down, left, right, f2, f12, next_spin) = ui.input_mut(|i| {
                        let none = egui::Modifiers::NONE;
                        // Detect initial physical press via `physical_key` (so Shift+, and Shift+. work as `<` / `>`)
                        // and ignore OS key repeats so holding plays smoothly at full refresh rate.
                        for ev in &i.events {
                            if let egui::Event::Key { key, physical_key, pressed: true, repeat: false, modifiers } = ev {
                                if !modifiers.command && !modifiers.alt {
                                    let is_period = *physical_key == Some(egui::Key::Period) || *key == egui::Key::Period;
                                    let is_comma = *physical_key == Some(egui::Key::Comma) || *key == egui::Key::Comma;
                                    if is_period {
                                        step_press = Some((true, modifiers.shift));
                                    } else if is_comma {
                                        step_press = Some((false, modifiers.shift));
                                    }
                                }
                            }
                        }
                        (
                            i.consume_key(none, egui::Key::Space),
                            i.consume_key(none, egui::Key::ArrowUp),
                            i.consume_key(none, egui::Key::ArrowDown),
                            i.consume_key(none, egui::Key::ArrowLeft),
                            i.consume_key(none, egui::Key::ArrowRight),
                            // F2 is "random" in osu!'s song select
                            i.consume_key(none, egui::Key::F2),
                            i.consume_key(none, egui::Key::F12),
                            i.consume_key(none, egui::Key::N),
                        )
                    });
                    if space {
                        out.toggle_play = true;
                    }
                    if f2 && !studio.load.loading {
                        studio.new_map();
                    }
                    if f12 {
                        out.screenshot = true;
                    }
                    if next_spin {
                        out.next_spinner = true;
                    }
                    if let Some((fwd, sh)) = step_press {
                        // High-precision step on press: 5 ms normally, 1 ms with Shift (fine control)
                        let step_ms = if sh { 1.0 } else { 5.0 };
                        out.step_by = Some(if fwd { step_ms } else { -step_ms });
                    }
                    if up || down {
                        let v = (studio.cfg.volume + if up { 0.05 } else { -0.05 }).clamp(0.0, 1.0);
                        studio.cfg.volume = v;
                        studio.cfg.muted = v <= 0.0;
                        out.volume = Some(studio.effective_volume());
                    }
                    if left {
                        out.seek_by = Some(-5000.0);
                    } else if right {
                        out.seek_by = Some(5000.0);
                    }
                }
            }
        });
        let t_ui = t0.elapsed();
        l.egui_state.handle_platform_output(&l.window, full.platform_output);

        // what the interface asked of the session
        if let Some(s) = &mut l.session {
            if out.toggle_play {
                s.toggle_play();
            }
            if let Some(f) = out.seek {
                s.seek_to(s.start_ms + (s.end_ms - s.start_ms) * f);
            }
            if let Some(ms) = out.seek_by {
                s.seek_by(ms);
            }
            if let Some(ms) = out.step_by {
                s.step_by(ms);
            }
            if out.next_spinner && !s.next_spinner() {
                l.studio.status = "This map has no spinner.".into();
            }
            if out.screenshot {
                l.studio.pick(crate::studio::PickKind::Screenshot, crate::studio::How::Save);
            }
            if let Some(path) = l.studio.pending_screenshot.take() {
                match s.screenshot_4k() {
                    Ok((rgba, w, h)) => {
                        let tx = l.studio.tx.clone();
                        std::thread::spawn(move || {
                            let msg = match save_rgba_png(&path, &rgba, w, h) {
                                Ok(()) => format!("Saved 4K screenshot (3840x2160) to {}.", path.display()),
                                Err(e) => format!("Could not save screenshot: {e}"),
                            };
                            let _ = tx.send(crate::studio::Msg::Status(msg));
                        });
                    }
                    Err(e) => l.studio.status = format!("Screenshot failed: {e}"),
                }
            }
            if let Some(v) = out.volume {
                s.set_volume(v);
            }
            if let Some(m) = out.mix {
                s.set_mix(m);
            }
            if let Some(v) = out.offset {
                s.set_offset(v);
            }
            if let Some(v) = out.cursor {
                s.set_cursor_scale(v);
            }
            if let Some(v) = out.cursor_visible {
                s.set_cursor_visible(v);
            }
            if let Some(v) = out.speed {
                s.set_speed(v);
            }
            if let Some(v) = out.hit_lighting {
                s.set_hit_lighting(v);
            }
            if let Some(v) = out.bg_dim {
                s.set_bg_dim(v);
            }
            if let Some(v) = out.bg_blur {
                s.set_bg_blur(v);
            }
            if let Some((hud, imp)) = out.hud {
                s.set_hud(hud, imp);
            }
            if let Some((a, b)) = out.snaking {
                s.set_snaking(a, b);
            }
            if let Some(hd) = out.hidden {
                s.set_hidden(hd);
            }
            if let Some((cs, ar, hr)) = out.difficulty {
                s.set_difficulty(cs, ar, hr);
                l.cs_ar_seen = (0.0, 0.0);
            }
        }
        let t_cmd = t0.elapsed();
        let size_px = (l.config.width as f32, l.config.height as f32);
        let mut vp_px = out.viewport.map(|r| [r.min.x * ppp, r.min.y * ppp, r.width() * ppp, r.height() * ppp]).unwrap_or([0.0, 0.0, size_px.0, size_px.1]);
        // what the view needs, from the window and the settings panel (the first frame has no layout yet)
        let from_window = ((size_px.0 - if l.studio.cfg.panel_open { PANEL_W * ppp } else { 0.0 }) / 640.0).min((size_px.1 - (46.0 + 360.0) * ppp) / 480.0);
        let from_layout = (vp_px[2] / 640.0).min(vp_px[3] / 480.0);
        if vp_px != l.last_vp {
            l.last_vp = vp_px;
            l.last_resize = Instant::now();
        }
        let mut want_ss = (if from_layout.is_finite() && from_layout > 0.2 && from_layout < 8.0 { from_layout } else { from_window }).clamp(0.4, 4.0);
        // the skin editor has no gameplay view, so there is no size to follow: without this the whole window counted as the view and the
        // skin sheet of the gameplay was rasterized again and again in the background
        let live_in_skin = l.studio.mode == crate::studio::Mode::Skin && l.studio.skin_ed.live_preview && l.studio.skin_ed.live_viewport.is_some();
        if live_in_skin {
            if let Some(vp) = l.studio.skin_ed.live_viewport {
                vp_px = [vp.min.x * ppp, vp.min.y * ppp, vp.width() * ppp, vp.height() * ppp];
                want_ss = ((vp_px[2] / 640.0).min(vp_px[3] / 480.0)).max(0.5);
            }
        } else if l.studio.mode == crate::studio::Mode::Skin {
            want_ss = l.session.as_ref().map(|s| s.built_ss).unwrap_or(want_ss);
        }
        // Live in-game skin editor actions & zero-disk overlay sync
        if let Some(act) = l.studio.skin_ed.live_action.take() {
            match act {
                crate::skin_editor::LiveAction::TogglePlay => {
                    if let Some(s) = &mut l.session { s.toggle_play(); }
                }
                crate::skin_editor::LiveAction::NewMap => {
                    if !l.studio.load.loading { l.studio.new_map(); }
                }
                crate::skin_editor::LiveAction::NextSpinner => {
                    if let Some(s) = &mut l.session {
                        if !s.next_spinner() { l.studio.status = "This map has no spinner.".into(); }
                    }
                }
                crate::skin_editor::LiveAction::ToggleHud => {
                    l.studio.cfg.show_hud = !l.studio.cfg.show_hud;
                    if let Some(s) = &mut l.session { s.set_hud(l.studio.cfg.show_hud, l.studio.cfg.imperfect_play); }
                }
            }
        }
        if let Some(rx) = &l.live_overlay_rx {
            if let Ok(r) = rx.try_recv() {
                if let Some(s) = &mut l.session { s.apply_base(r); }
                l.live_overlay_rx = None;
            }
        }
        if live_in_skin != l.was_live_in_skin {
            l.was_live_in_skin = live_in_skin;
            l.live_overlay_sig = 0;
            l.studio.request_reload(crate::studio::Reload::SameMap);
        } else if live_in_skin && !l.studio.load.loading && l.studio.load.pending.is_none() {
            if let Some(ed_dir) = &l.studio.skin_ed.dir {
                let same_skin = l.session.as_ref().is_some_and(|s| s.skin_root() == ed_dir.as_path());
                if !same_skin {
                    l.live_overlay_sig = 0;
                    l.studio.request_reload(crate::studio::Reload::SameMap);
                } else if l.live_overlay_rx.is_none() {
                    let sig = l.studio.skin_ed.live_overlay_sig();
                    if sig != l.live_overlay_sig {
                        l.live_overlay_sig = sig;
                        if let Some(s) = &l.session {
                            let job = s.overlay_job(l.studio.skin_ed.build_live_overlay(sig));
                            let (tx, rx) = std::sync::mpsc::channel();
                            std::thread::spawn(move || { let _ = tx.send(job()); });
                            l.live_overlay_rx = Some(rx);
                        }
                    }
                }
            }
        }
        if l.studio.load.pending.is_some() && l.rescale.is_none() {
            // a skin change carries on from the moment being played
            l.studio.load.resume = l.session.as_ref().map(|s| (s.clock_ms, s.playing));
            let gpu = (l.device.clone(), l.queue.clone(), l.format, (l.config.width, l.config.height));
            if l.studio.start_session_load(want_ss, gpu) {
                // another map is coming: this one's music eases out while it loads
                if let Some(s) = &mut l.session {
                    s.fade_out();
                }
            }
        }
        // keep the skin sharp when the window is resized: rasterize again once the size has settled
        if let Some(s) = &l.session {
            let off = (want_ss / s.built_ss - 1.0).abs();
            if off > 0.08 && l.rescale.is_none() && l.last_resize.elapsed() > Duration::from_millis(350) && !l.studio.load.loading {
                let job = s.rescale_job(want_ss);
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let r = job();
                    let _ = tx.send(r);
                });
                l.rescale = Some(rx);
            }
        }
        // the seamless line follows the CS and AR of the map being played
        if let Some(s) = &l.session {
            let cs_ar = (s.map.cs, s.map.ar);
            if cs_ar != l.cs_ar_seen {
                l.cs_ar_seen = cs_ar;
                l.studio.map_cs_ar = Some(cs_ar);
                if l.studio.settings.is_seamless() {
                    l.studio.regen_pending = true;
                }
            }
        }

        // draw
        let t_a = t0.elapsed();
        let frame = match l.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                l.surface.configure(&l.device, &l.config);
                l.window.request_redraw();
                return;
            }
        };
        let t_acq = t0.elapsed();
        let view = frame.texture.create_view(&Default::default());
        // the interface, split where a window over everything starts (ui.rs marks the place): what is under it is drawn into a
        // texture of its own and shown blurred
        let mut below = full.shapes;
        let above = below.iter().position(|c| matches!(&c.shape, egui::Shape::Rect(r) if r.rect == crate::ui::BLUR_MARK)).map(|i| {
            let mut rest = below.split_off(i);
            let amount = match rest.remove(0).shape {
                egui::Shape::Rect(r) => r.fill.r() as f32 / 255.0,
                _ => 1.0,
            };
            (rest, amount)
        });
        let scene_view = if above.is_some() { l.blur.target(&l.device, (l.config.width, l.config.height)) } else { view.clone() };
        // the skin editor pauses gameplay unless its live In-game preview toggle is active
        let in_skin = l.studio.mode == crate::studio::Mode::Skin;
        let pause_for_skin = in_skin && !live_in_skin;
        if pause_for_skin != l.was_in_skin {
            l.was_in_skin = pause_for_skin;
            if let Some(s) = &mut l.session {
                if pause_for_skin {
                    l.resume_after_skin = s.playing;
                    s.set_playing(false);
                } else if l.resume_after_skin {
                    s.set_playing(true);
                }
            }
        }
        let mut drew_scene = false;
        if let Some(s) = l.session.as_mut().filter(|_| !pause_for_skin) {
            // does not become frame-to-frame speed jitter on a 480 Hz display; missed vblanks still use the real elapsed `dt`.
            let step_dt = match l.refresh_ms {
                Some(period) if (dt - period).abs() < period * 0.2 => period,
                _ => dt,
            };
            // Precision press vs smooth real-time hold for `,` and `.`
            if let Some((fwd, _)) = step_press {
                l.step_hold = Some((fwd, Instant::now(), false));
            }
            if let Some((fwd, pressed_at, active)) = l.step_hold.as_mut() {
                let still_down = if *fwd { step_key_held.1 } else { step_key_held.0 };
                if still_down {
                    if pressed_at.elapsed() >= Duration::from_millis(220) {
                        *active = true;
                        if *fwd {
                            if !s.playing {
                                s.set_playing(true);
                            }
                        } else {
                            s.step_silent(-step_dt * s.speed());
                        }
                    }
                } else {
                    if *active {
                        if *fwd {
                            s.set_playing(false);
                        } else {
                            s.sync_audio();
                        }
                    }
                    l.step_hold = None;
                }
            }
            s.advance(step_dt);
            if s.ended {
                // Explicit map-end behavior: loop current map or advance to next random map (F2 never silently changes this).
                if l.studio.cfg.map_end_random {
                    if l.studio.load.pending.is_none() && !l.studio.load.loading {
                        l.studio.new_map();
                    }
                } else {
                    s.restart();
                }
            }
            s.set_viewport(vp_px[0], vp_px[1], vp_px[2], vp_px[3]);
            drew_scene = true;
        }
        let mut enc = l.device.create_command_encoder(&Default::default());
        for (id, deltas) in &full.textures_delta.set {
            for d in deltas.iter() {
                l.egui_renderer.update_texture(&l.device, &l.queue, *id, d);
            }
        }
        let had_above = above.is_some();
        let repaint_delay_now = full.viewport_output.get(&ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(Duration::MAX);
        let anim_playing_now = l.studio.mode == crate::studio::Mode::Followpoints && l.studio.motion.open && l.studio.anim.playing;
        let cacheable = !had_above && drew_scene;
        let extra1 = if cacheable {
            // Render egui once into the cached UI layer texture, then composite it inside `GameRenderer`'s single pass.
            let (ui_view, ui_gen) = l.ui_blit.ensure(&l.device, l.format, [l.config.width, l.config.height]);
            let extra = encode_ui_into(l, &mut enc, below, full.pixels_per_point, &ui_view, Some(wgpu::Color::TRANSPARENT));
            if let Some(s) = l.session.as_mut() {
                s.set_ui_overlay(Some(&ui_view), ui_gen);
                s.render_into(&mut enc, &scene_view);
            }
            extra
        } else {
            if drew_scene {
                if let Some(s) = l.session.as_mut() {
                    s.set_ui_overlay(None, 0);
                    s.render_into(&mut enc, &scene_view);
                }
            }
            encode_ui_into(l, &mut enc, below, full.pixels_per_point, &scene_view, (!drew_scene).then_some(wgpu::Color::BLACK))
        };
        let t_scene = t0.elapsed();
        if let Some((above, amount)) = above {
            l.queue.submit(extra1.into_iter().chain(Some(enc.finish())));
            l.blur.draw(&l.device, &l.queue, &view, amount);
            let mut enc2 = l.device.create_command_encoder(&Default::default());
            let extra2 = encode_ui_into(l, &mut enc2, above, full.pixels_per_point, &view, None);
            l.queue.submit(extra2.into_iter().chain(Some(enc2.finish())));
        } else {
            l.queue.submit(extra1.into_iter().chain(Some(enc.finish())));
        }
        for id in &full.textures_delta.free {
            l.egui_renderer.free_texture(id);
        }
        if cacheable {
            // Run all UI animations and the Motion playhead/preview at the monitor's exact native refresh rate
            // (capped at 1000 Hz = 1 ms), and rebuild immediately on any input (`ui_dirty` / pointer down).
            let native_ms = (l.refresh_ms.unwrap_or(16.6667) as f64).max(1.0);
            let native_period = Duration::from_secs_f64(native_ms / 1000.0);
            let next_rebuild = if l.ctx.input(|i| i.pointer.any_down()) {
                Duration::ZERO
            } else if anim_playing_now {
                let anim_ms = (1000.0 / (l.studio.fps.max(1.0) as f64)).max(1.0);
                Duration::from_secs_f64(native_ms.min(anim_ms) / 1000.0).saturating_sub(Duration::from_micros(150))
            } else if repaint_delay_now <= Duration::from_millis(3) {
                native_period.saturating_sub(Duration::from_micros(150))
            } else {
                Duration::from_millis(33)
            };
            l.ui_cache = Some(UiCache { size: [l.config.width, l.config.height], built_at: t0, next_rebuild });
        } else {
            l.ui_cache = None;
        }
        let t_render = t0.elapsed();
        l.window.pre_present_notify();
        l.queue.present(frame);
        let t_present = t0.elapsed();
        let _ = l.format;
        let work_ms = t_present.as_secs_f64() * 1000.0;
        static UNCAP: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("STUDIO_UNCAP").is_some());
        if !*UNCAP {
            pace_frame(&mut l.frame_deadline, l.refresh_ms);
        }
        // stutter that was seen can be found. STUDIO_SLOW_MS sets the limit by hand.
        static SLOW_MS: std::sync::LazyLock<Option<f32>> = std::sync::LazyLock::new(|| std::env::var("STUDIO_SLOW_MS").ok().and_then(|v| v.parse().ok()));
        let total_ms = t0.elapsed().as_secs_f32() * 1000.0;
        let limit = SLOW_MS.unwrap_or((2.5 * l.frame_avg_ms).max(6.0));
        // (a hitch counts for little in the average, so one long frame does not hide the next)
        l.frame_avg_ms += (total_ms.min(l.frame_avg_ms * 1.5) - l.frame_avg_ms) * 0.02;
        let audio_snap = l.session.as_mut().and_then(|s| s.take_last_snap());
        // Log slow frames, large inter-frame gaps while actively playing, or large audio clock snaps via a background 5 MB rotating logger.
        let active_gap = dt > limit && !pause_for_skin && l.session.as_ref().is_some_and(|s| s.playing);
        if total_ms > limit || active_gap || audio_snap.is_some() {
            let ms = |d: Duration| d.as_secs_f64() * 1000.0;
            let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            let snap_note = audio_snap.map(|s| format!(" audio_snap={s:+.1} ms")).unwrap_or_default();
            let line = format!(
                "unix {unix:.2}, at {:.1} s, skin={} dt {:.1} ms, total {:.1} ms (usual {:.1}): prepare {:.1} (new map {:.1}, regen {:.1}, sheet {:.1}), ui {:.1}, commands {:.1}, post_cmd {:.1}, render {:.1} (acquire {:.1}, gameplay {:.1}, interface {:.1}), present {:.1}, display wait {:.1}{snap_note}",
                APP_START.elapsed().as_secs_f64(), in_skin, dt, total_ms, l.frame_avg_ms,
                ms(t_prep), ms(t_drain), ms(t_regen - t_drain), ms(t_sheet - t_regen),
                ms(t_ui - t_prep), ms(t_cmd - t_ui), ms(t_a.saturating_sub(t_cmd)),
                ms(t_render.saturating_sub(t_a)), ms(t_acq.saturating_sub(t_a)),
                ms(t_scene - t_acq), ms(t_render - t_scene),
                ms(t_present - t_render), ms(t0.elapsed() - t_present),
            );
            log_slow_frame(line);
        }
        // (not while a slider is held: the file is written asynchronously when it is let go)
        if !l.ctx.input(|i| i.pointer.any_down()) {
            l.studio.save_config();
        }
        if l.studio.quit_confirmed {
            l.studio.save_config_sync();
            l.session = None;
            el.exit();
            return;
        }
        static PRINT_FPS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("STUDIO_FPS").is_some());
        l.fps_count += 1;
        if l.fps_since.elapsed() >= Duration::from_secs(2) {
            if *PRINT_FPS {
                let us = |d: Duration| d.as_secs_f64() * 1_000_000.0;
                eprintln!(
                    "{:.0} fps [full delay={:.0}ms dirty={} cache={}] | dt {:.0}us work {:.0}us: prep {:.0} ui {:.0} acq {:.0} scene {:.0} egui_gpu {:.0} pres {:.0}",
                    l.fps_count as f64 / l.fps_since.elapsed().as_secs_f64(),
                    repaint_delay_now.as_secs_f64() * 1000.0,
                    l.ui_dirty,
                    l.ui_cache.is_some(),
                    dt * 1000.0,
                    work_ms * 1000.0,
                    us(t_prep),
                    us(t_ui - t_prep),
                    us(t_acq.saturating_sub(t_a)),
                    us(t_scene - t_acq),
                    us(t_render - t_scene),
                    us(t_present - t_render),
                );
            }
            l.fps_count = 0;
            l.fps_since = Instant::now();
        }
        // Continuous vblank-paced redraw while gameplay is playing or any UI animation/worker is active; sleep on `ControlFlow::Wait`
        // when completely idle (e.g. staring at a static PNG in Skin editor or paused gameplay) so we do not burn 480 fps on nothing.
        let gameplay_playing = !pause_for_skin && l.session.as_ref().is_some_and(|s| s.playing);
        let anim_playing = l.studio.mode == crate::studio::Mode::Followpoints && l.studio.motion.open && l.studio.anim.playing;
        let repaint_delay = full.viewport_output.get(&ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(Duration::MAX);
        let busy = gameplay_playing
            || anim_playing
            || l.step_hold.is_some()
            || repaint_delay <= Duration::from_millis(20)
            || l.ctx.input(|i| i.pointer.any_down())
            || l.studio.load.loading
            || l.studio.load.pending.is_some()
            || l.rescale.is_some()
            || l.live_overlay_rx.is_some()
            || l.studio.regen_busy
            || l.studio.skin_ed.busy
            || l.studio.skin_ed.scan_running;
        l.continuous = busy;
        if busy {
            l.next_repaint = None;
            el.set_control_flow(ControlFlow::Poll);
            l.window.request_redraw();
        } else if repaint_delay < Duration::from_secs(60) {
            let at = Instant::now() + repaint_delay;
            l.next_repaint = Some(at);
            el.set_control_flow(ControlFlow::WaitUntil(at));
        } else {
            l.next_repaint = None;
            el.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn install_session(l: &mut Live, s: Box<Session>) {
    let mut s = *s;
    // the window may have changed size while it was built
    let size = (l.config.width, l.config.height);
    s.resize(size);
    // the map the worker picked decides how the seamless line is spaced
    l.cs_ar_seen = (0.0, 0.0);
    // (the worker built it with the frames of when it started; only newer ones are uploaded here)
    if !s.follows(&l.studio.atlas) {
        s.set_follow(l.studio.atlas.clone());
    }
    // after a skin change the same map carries on from where the old session has got to, not from where it was when loading began
    if let (Some(old), Some(_)) = (&l.session, l.studio.load.resume) {
        if old.map_path_eq(&s) {
            s.seek_to(old.clock_ms);
            s.set_playing(old.playing);
        }
    }
    s.start();
    // the old music eases out under the new one; the rest of the old session (its textures and buffers) is freed on another thread
    if let Some(mut old) = l.session.replace(s) {
        if let Some(f) = old.take_fading() {
            l.fading.push(f);
        }
        std::thread::spawn(move || drop(old));
    }
    l.studio.load.loading = false;
    l.studio.load.error.clear();
}

pub fn run() {
    std::sync::LazyLock::force(&APP_START);
    share_the_cpu();
    // (before anything looks for a copy there)
    game::move_old_work_dir();
    let early = std::thread::spawn(|| early_gpu(power_preference()));
    // lazer's library, read while the window is made: the first map and the list of skins come from it
    std::thread::spawn(|| game::realm::lazer_dir().map(|d| game::realm::library(&d)));
    // the copies of lazer's maps and skins that earlier versions made (they are read where lazer keeps them now), once
    let started = std::time::SystemTime::now();
    std::thread::spawn(move || game::realm::drop_old_copies(started));
    let cfg = crate::paths::Config::load();
    engine::gpu::set_high_performance(cfg.high_performance_gpu);
    engine::gpu::set_allowed(cfg.gpu_edits);
    crate::theme::set_reduce_motion(cfg.reduce_motion);
    let mut builder = EventLoop::<accesskit_winit::Event>::with_user_event();
    #[cfg(windows)]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    let event_loop = builder.build().expect("event loop");
    let mut app = App::new(event_loop.create_proxy(), early);
    event_loop.run_app(&mut app).expect("run");
}

/// The window's thread draws every frame, so it must not wait for the edits, the skin loading and the scans (rayon's pool): those
/// get one core fewer than the machine has (left to the window, the music and the rest of the system) and a lower priority, and the
/// window's thread a higher one, so on a busy machine a frame is drawn first and the work done in the time between.
fn share_the_cpu() {
    let n = std::thread::available_parallelism().map_or(2, |n| n.get());
    let _ = rayon::ThreadPoolBuilder::new().num_threads(n.saturating_sub(1).max(1)).start_handler(|_| set_thread_priority(false)).build_global();
    boost_process_scheduling();
    set_thread_priority(true);
}

/// Prevent Windows 11 EcoQoS from throttling Skin Studio when unfocused (e.g. while chatting in another window)
/// and keep the process above normal priority with 1 ms OS timer resolution so background apps/compilers do not preempt frames.
fn boost_process_scheduling() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
            HIGH_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
        };
        SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        // 0x4 = PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION (keeps 1 ms timer resolution while unfocused on Win11)
        const IGNORE_TIMER_RESOLUTION: u32 = 0x4;
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | IGNORE_TIMER_RESOLUTION,
            StateMask: 0,
        };
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        #[link(name = "winmm")]
        extern "system" {
            fn timeBeginPeriod(uPeriod: u32) -> u32;
        }
        timeBeginPeriod(1);
    }
}

/// Game-class MMCSS scheduling for the window's render thread (`ui`), below normal for workers.
/// Registers with Windows Multimedia Class Scheduler Service ("Games") so background file reads, Defender scans,
/// or other desktop apps cannot preempt the 480 Hz render loop.
fn set_thread_priority(ui: bool) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_HIGHEST};
        if ui {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            #[link(name = "avrt")]
            extern "system" {
                fn AvSetMmThreadCharacteristicsW(task_name: *const u16, task_index: *mut u32) -> isize;
                fn AvSetMmThreadPriority(avrt_handle: isize, priority: i32) -> i32;
            }
            const GAMES: [u16; 6] = [b'G' as u16, b'a' as u16, b'm' as u16, b'e' as u16, b's' as u16, 0];
            let mut idx: u32 = 0;
            let h = AvSetMmThreadCharacteristicsW(GAMES.as_ptr(), &mut idx);
            if h != 0 {
                // 1 = AVRT_PRIORITY_HIGH (reserved multimedia budget without starving audio drivers)
                AvSetMmThreadPriority(h, 1);
            }
        } else {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
    #[cfg(not(windows))]
    let _ = ui;
}

#[cfg(test)]
mod scale_tests {
    use super::*;

    #[test]
    fn the_wheel_speeds_up_in_a_run_of_notches_and_starts_again_after_a_pause_or_a_turn() {
        let mut w = Wheel::default();
        // a notch or two: normal
        assert_eq!(w.next(None, -1), 1.0);
        assert_eq!(w.next(Some(0.3), -1), 1.0, "after a pause it starts again");
        assert_eq!(w.next(Some(0.05), -1), 1.0);
        // a fast run: faster and faster, up to a limit
        let run: Vec<f32> = (0..30).map(|_| w.next(Some(0.03), -1)).collect();
        assert!(run.windows(2).all(|p| p[1] >= p[0]) && run[5] > 1.5 && run[29] == 10.0, "{run:?}");
        // turning the wheel back, or a pause, ends it
        assert_eq!(w.next(Some(0.03), 1), 1.0);
        for _ in 0..10 {
            w.next(Some(0.03), 1);
        }
        assert_eq!(w.next(Some(0.5), 1), 1.0);
    }

    #[test]
    fn the_interface_size_steps_up_and_down_through_the_list() {
        assert_eq!(next_ui_size(1.0, true), 1.1);
        assert_eq!(next_ui_size(1.0, false), 0.9);
        assert_eq!(next_ui_size(1.37, true), 1.4, "from an in-between size to the next one");
        assert_eq!(next_ui_size(1.37, false), 1.3);
        assert_eq!(next_ui_size(2.0, true), 2.0);
        assert_eq!(next_ui_size(0.5, false), 0.5);
        assert_eq!(next_ui_size(0.7, false), 0.6);
        assert!(UI_SIZES.windows(2).all(|w| w[0] < w[1]));
    }
}

/// Save an opaque 1920x1080 RGBA8 screenshot as a compressed RGB PNG (smaller and faster to encode).
fn save_rgba_png(path: &std::path::Path, rgba: &[u8], w: u32, h: u32) -> Result<(), String> {
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for c in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&c[..3]);
    }
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgb).map_err(|e| e.to_string())
}
